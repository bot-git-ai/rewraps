// The extension: commands, settings and the editor plumbing.
//
// There is deliberately very little here. Everything that decides where a line
// breaks lives in the engine; this file only answers questions the editor is the
// only one that can answer -- which column, which language, whether this edit
// was typing -- and applies the result.

import * as fs from 'fs'
import * as path from 'path'
import * as vscode from 'vscode'

import {auto_wrap_candidate, initSync, maybe_auto_wrap, rewrap} from './pkg/rewrap_wasm.js'

/** What the engine hands back. */
interface Edit {
  startLine: number
  endLine: number
  lines: string[]
  isEmpty: boolean
  selections: number[] | null
}

let wasmRoot: string | undefined
function loadEngine (context: vscode.ExtensionContext): void {
  if (wasmRoot) return
  wasmRoot = context.extensionPath
  const bytes = fs.readFileSync(path.join(context.extensionPath, 'dist', 'rewrap_wasm_bg.wasm'))
  initSync({module: bytes})
}

/** The column to wrap at, resolved the way Rewrap resolves it.
 *
 * `rewraps.wrappingColumn` wins, then the first ruler, then VS Code's
 * `editor.wordWrapColumn`, then 80. The ruler list is read per document, so a
 * language-specific `editor.rulers` wins over the global one without this code
 * knowing that languages exist. Only the first ruler is used: a column is a
 * property of the file, and cycling through several would make the same
 * command produce different results on consecutive invocations.
 */
function columnFor (document: vscode.TextDocument): number {
  const config = vscode.workspace.getConfiguration('', document)
  const setting = config.get<number | undefined>('rewraps.wrappingColumn', undefined)
  if (typeof setting === 'number' && Number.isInteger(setting)) return setting
  const rulers = config.get<unknown[]>('editor.rulers', [])
  for (const ruler of rulers) {
    const column = typeof ruler === 'number' ? ruler
      : (ruler as {column?: number}).column
    if (typeof column === 'number' && column > 0) return column
  }
  const wordWrapColumn = config.get<number | undefined>('editor.wordWrapColumn', undefined)
  if (typeof wordWrapColumn === 'number' && wordWrapColumn > 0) return wordWrapColumn
  return 80
}

/** Lines `from` (inclusive) to `to` (exclusive) of the document. */
function coreLines (document: vscode.TextDocument, from = 0, to = document.lineCount): string[] {
  const lines: string[] = []
  for (let i = from; i < to; i++) lines.push(document.lineAt(i).text)
  return lines
}

function selectionArray (selections: readonly vscode.Selection[]): number[] {
  const flat: number[] = []
  for (const s of selections) {
    flat.push(s.anchor.line, s.anchor.character, s.active.line, s.active.character)
  }
  return flat
}

/** The document version this extension's own edit produces, while it is being
 * applied.
 *
 * The edit fires `onDidChangeTextDocument`, which is the same event that drives
 * auto-wrap: without this, applying a wrap re-enters the handler and can issue a
 * second edit against a document that is mid-change. The event is recognised by
 * the version it lands at rather than by a flag that is up for the whole round
 * trip, so a keystroke that arrives while the wrap is still being applied is
 * still typed.
 */
let applyingVersion: number | undefined

/** Apply an edit and put the cursor where the engine said, as one operation.
 *
 * Two things make this atomic from the user's point of view:
 *
 * * the selection is set in the same turn as the edit result, with nothing
 *   awaited in between, so no other event can land between the text changing and
 *   the cursor moving;
 * * auto-wrap merges its edit into the undo step of the keystroke that caused it
 *   (`undoStopBefore: false`), so one undo takes back both the typed character
 *   and the wrap it produced. An explicit command is its own step, because there
 *   one undo should take back exactly the wrap.
 *
 * The document version is checked before applying: an edit computed from text
 * that has since changed would replace the wrong range.
 */
async function applyAtomically (
  editor: vscode.TextEditor,
  edit: Edit,
  version: number,
  options: {joinPreviousUndo?: boolean} = {}): Promise<boolean>
{
  if (edit.isEmpty || editor.document.version !== version) return false
  const edits = apply(editor.document, edit)
  if (!edits.length) return false
  const selections = edit.selections
  applyingVersion = version + 1
  try {
    const applied = await editor.edit(
      builder => edits.forEach(e => builder.replace(e.range, e.newText)),
      {undoStopBefore: !options.joinPreviousUndo, undoStopAfter: true})
    if (!applied) return false
    // Synchronously after the edit resolves: this is the cursor move that
    // belongs to the same operation. Only while the document is still as the
    // edit left it: if a later change has already landed, the editor has
    // placed the cursor for that one, and ours would be stale.
    if (selections && editor.document.version === version + 1) {
      editor.selections = [new vscode.Selection(selections[0], selections[1], selections[2], selections[3])]
    }
    return true
  } finally {
    applyingVersion = undefined
  }
}

/** Turn the engine's answer into editor edits. */
function apply (document: vscode.TextDocument, edit: Edit): vscode.TextEdit[] {
  if (edit.isEmpty) return []
  const range = new vscode.Range(
    edit.startLine, 0,
    edit.endLine, document.lineAt(Math.min(edit.endLine, document.lineCount - 1)).text.length)
  return [vscode.TextEdit.replace(range, edit.lines.join('\n'))]
}

/** Ask for a column, the way Rewrap's "Wrap at Column..." asks.
 *
 * A blank answer means unwrap: the text is joined into paragraphs with no
 * hard breaks. Escape cancels and nothing happens. Auto-wrap never prompts --
 * a dialog opening itself while someone types would be worse than not
 * wrapping.
 */
async function askColumn (): Promise<number | undefined>
{
  const entered = await vscode.window.showInputBox({
    prompt: 'Wrap at which column? Leave blank to unwrap.',
    placeHolder: '80',
    validateInput: (value) => {
      if (value.trim() === '') return undefined
      const parsed = Number(value)
      return Number.isInteger(parsed) && parsed > 0 ? undefined : 'Enter a whole number above 0, or nothing to unwrap'
    },
  })
  if (entered === undefined) return undefined
  if (entered.trim() === '') return 0
  return Number(entered)
}

/** The wrap command.
 *
 * `alwaysAsk` is what distinguishes the two commands: "Wrap at Column..." exists
 * precisely to override the configured column for one operation, so it must ask
 * even when a ruler is set. "Wrap Selection or Comment" asks only when there is
 * nothing to go on.
 */
function wrapCommand (context: vscode.ExtensionContext, alwaysAsk = false) {
  return async () => {
    const editor = vscode.window.activeTextEditor
    if (!editor) return
    loadEngine(context)
    const document = editor.document
    const column = alwaysAsk ? await askColumn() : columnFor(document)
    if (column === undefined) {
      // Dismissed: do nothing, and say so rather than wrapping at a column the
      // user did not choose.
      vscode.window.setStatusBarMessage('Rewraps: nothing done', 4000)
      return
    }
    const version = document.version
    const edit = rewrap(
      document.languageId, document.uri.fsPath, column,
      Number(editor.options.tabSize) || 4,
      vscode.workspace.getConfiguration('', document).get('rewraps.wholeComment', true),
      coreLines(document), selectionArray(editor.selections)) as unknown as Edit
    await applyAtomically(editor, edit, version)
  }
}

/** Auto-wrap state: a per-file override on top of the setting. */
class AutoWrap {
  private static readonly key = (document: vscode.TextDocument) =>
    `autoWrap:${document.uri.toString()}`

  constructor (
    private readonly context: vscode.ExtensionContext,
    private readonly status: vscode.StatusBarItem) {}

  enabled (document: vscode.TextDocument): boolean {
    const override = this.context.workspaceState.get<boolean>(AutoWrap.key(document))
    if (override !== undefined) return override
    return vscode.workspace.getConfiguration('', document)
      .get<boolean>('rewraps.autoWrap.enabled', true)
  }

  async toggle (): Promise<void> {
    const editor = vscode.window.activeTextEditor
    if (!editor) return
    const document = editor.document
    await this.context.workspaceState.update(AutoWrap.key(document), !this.enabled(document))
    this.refresh(document)
  }

  refresh (document?: vscode.TextDocument): void {
    const target = document ?? vscode.window.activeTextEditor?.document
    if (!target) return this.status.hide()
    const notification = vscode.workspace.getConfiguration('', target)
      .get<string>('rewraps.autoWrap.notification', 'icon')
    if (notification === 'none') return this.status.hide()
    const on = this.enabled(target)
    if (notification === 'icon') {
      this.status.text = '$(word-wrap) Rewraps'
      this.status.color = on ? undefined : new vscode.ThemeColor('disabledForeground')
      this.status.tooltip = `Auto-wrap is ${on ? 'on' : 'off'} for this file`
      this.status.show()
    }
  }
}

export function activate (context: vscode.ExtensionContext): void {
  const status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Right, 100)
  context.subscriptions.push(status)
  const autoWrap = new AutoWrap(context, status)
  autoWrap.refresh()
  context.subscriptions.push(
    vscode.window.onDidChangeActiveTextEditor(() => autoWrap.refresh()),
    vscode.workspace.onDidChangeConfiguration(() => autoWrap.refresh()))

  context.subscriptions.push(
    vscode.commands.registerCommand('rewraps.wrap', wrapCommand(context)),
    vscode.commands.registerCommand('rewraps.wrapAt', wrapCommand(context, true)),
    vscode.commands.registerCommand('rewraps.toggleAutoWrap', () => autoWrap.toggle()))

  context.subscriptions.push(
    vscode.workspace.onDidChangeTextDocument(async (event) => {
      // Our own edit is not typing: it must not trigger another wrap.
      if (applyingVersion === event.document.version) return
      const editor = vscode.window.activeTextEditor
      if (!editor || editor.document !== event.document) return
      if (!autoWrap.enabled(event.document)) return
      // Only a single insertion into a single empty selection is typing.
      // Anything else -- a paste, an undo, a multi-cursor edit, a snippet --
      // must not trigger an automatic rewrite: it would fight the user's undo
      // history. An undo or redo is marked as such by the editor.
      if (event.reason !== undefined) return
      if (editor.selections.length !== 1 || !editor.selection.isEmpty) return
      if (event.contentChanges.length !== 1) return
      const change = event.contentChanges[0]
      if (change.rangeLength > 0) return
      loadEngine(context)
      // A column of 0 (an unwrap configuration) never auto-wraps.
      const column = columnFor(event.document)
      if (column <= 0) return
      const tabSize = Number(editor.options.tabSize) || 4
      const document = event.document
      const at = change.range.start
      // Nearly every keystroke is not a wrap: a letter, a space on a short
      // line. The engine answers that from the one line concerned, so the
      // document is copied only when there is something to compute.
      if (at.line >= document.lineCount) return
      if (!auto_wrap_candidate(
        document.languageId, document.uri.fsPath, column, tabSize,
        change.text, at.character, document.lineAt(at.line).text)) return
      const version = document.version
      // The block a typed line belongs to is nearly always a few lines, so a
      // window around the cursor is tried first; the engine says when the
      // block ran past the window's edge and the whole document is needed.
      const window = 300
      const from = Math.max(0, at.line - window)
      const to = Math.min(document.lineCount, at.line + window + 1)
      const compute = (first: number, last: number): Edit | undefined =>
        maybe_auto_wrap(
          document.languageId, document.uri.fsPath, column, tabSize,
          change.text, at.line - first, at.character, coreLines(document, first, last),
          first, document.lineCount) as unknown as Edit | undefined
      const windowed = compute(from, to)
      const edit = windowed === undefined ? compute(0, document.lineCount) : windowed
      if (!edit) return
      // Joined to the keystroke's undo step: one undo takes back the space and
      // the wrap together, which is what the user did in one action.
      await applyAtomically(editor, edit, version, {joinPreviousUndo: true})
    }))
}

export function deactivate (): void {}
