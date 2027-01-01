// Drives the built extension the way the editor does, and checks the things that
// only the editor layer can get wrong.
//
// Run against `dist/extension.js` and the bundled engine, with `scripts/vscode-stub.js`
// standing in for the editor. No VS Code, no network, no wasm loader differences:
// the same artefact the VSIX ships.
//
//   node scripts/check-extension.js [path-to-extension-root]
const Module = require('module')
const path = require('path')

const root = process.argv[2] || path.join(__dirname, '..')
const stubPath = require.resolve('./vscode-stub.js')

// Route `require('vscode')` to the stub, exactly as the extension host would
// provide the real module.
const resolve = Module._resolveFilename
Module._resolveFilename = function (request, ...rest) {
  return request === 'vscode' ? stubPath : resolve.call(this, request, ...rest)
}

const vscode = require('vscode')
const state = vscode.__state

const checks = []
function check (name, fn) { checks.push({name, fn}) }
function assert (condition, message) { if (!condition) throw new Error(message) }

function makeEditor (lines, languageId, column) {
  const document = {
    lines: [...lines], languageId, version: 1,
    uri: {fsPath: `/tmp/x.${languageId}`, toString: () => `file:///tmp/x.${languageId}`},
    get lineCount () { return document.lines.length },
    lineAt: i => ({text: document.lines[i]}),
  }
  const editor = {
    document, options: {tabSize: 4}, selectionSetters: 0, _sel: null,
    get selection () { return (editor._sel || [new vscode.Selection(0, 0, 0, 0)])[0] },
    /** Apply one whole-line replacement the way the editor does: the text
     *  changes, the version moves, the change event fires *in flight* (which
     *  is where a re-entrancy bug shows), and a caret left alone is moved
     *  down by the lines the edit added. */
    async edit (build, options) {
      const edits = []
      build({replace: (range, newText) => edits.push({range, newText})})
      if (!edits.length) return false
      const {range, newText} = edits[0]
      const count = range.end.line - range.start.line + 1
      const added = newText.split('\n').length - count
      document.lines = [...document.lines.slice(0, range.start.line),
                        ...newText.split('\n'),
                        ...document.lines.slice(range.end.line + 1)]
      document.version += 1
      state.edits.push({options, count: edits.length})
      const caret = editor.selection.active
      if (added !== 0 && caret.line > range.end.line) {
        editor._sel = [new vscode.Selection(caret.line + added, caret.character, caret.line + added, caret.character)]
      }
      // The real editor fires the change event while the edit is in flight,
      // which is what a re-entrancy bug shows up against.
      for (const handler of state.changeHandlers) {
        await handler({document, contentChanges: [{text: newText, rangeLength: 1,
          range: {start: {line: range.start.line, character: 0}}}]})
      }
      return true
    },
  }
  Object.defineProperty(editor, 'selections', {
    get () { return editor._sel || [new vscode.Selection(0, 0, 0, 0)] },
    set (value) { editor._sel = value; editor.selectionSetters += 1 },
  })
  Object.defineProperty(editor, 'selection', {get () { return editor.selections[0] }})
  vscode.workspace.getConfiguration = () => ({
    get: (key, fallback) => key === 'editor.rulers' ? [column] : fallback,
  })
  return editor
}

/** Type into `editor` as the editor would: a string one character at a
 *  time, a `{text}` piece as one insertion (Enter with its continuation).
 *  Each keystroke is reported to the extension the way onDidChangeTextDocument
 *  does, and the handlers are awaited before the next one -- as they are at
 *  any human typing speed. */
async function type (editor, pieces) {
  for (const piece of [].concat(pieces)) {
    const steps = typeof piece === 'object' ? [piece.text] : [...piece]
    for (const insertion of steps) {
      const at = editor.selection.active
      const line = editor.document.lines[at.line]
      let caret
      if (insertion.startsWith('\n')) {
        editor.document.lines.splice(at.line, 1, line.slice(0, at.character), insertion.slice(1) + line.slice(at.character))
        caret = new vscode.Selection(at.line + 1, insertion.length - 1, at.line + 1, insertion.length - 1)
      } else {
        editor.document.lines[at.line] = line.slice(0, at.character) + insertion + line.slice(at.character)
        caret = new vscode.Selection(at.line, at.character + insertion.length, at.line, at.character + insertion.length)
      }
      editor._sel = [caret]
      editor.document.version += 1
      const change = {text: insertion, rangeLength: 0,
        range: {start: {line: at.line, character: at.character}}}
      await Promise.all(state.changeHandlers.map(h => h({document: editor.document, contentChanges: [change]})))
    }
  }
}

function activate () {
  require(path.join(root, 'dist', 'extension.js'))
    .activate({extensionPath: root, subscriptions: [],
               workspaceState: {get: () => undefined, update: async () => {}}})
}

check('auto-wrap applies one atomic edit', async () => {
  const lines = ['// alpha beta gamma delta epsilon ']
  const editor = makeEditor(lines, 'rust', 30)
  vscode.window.activeTextEditor = editor
  state.edits.length = 0
  await state.changeHandlers[0]({document: editor.document, contentChanges: [
    {text: ' ', rangeLength: 0, range: {start: {line: 0, character: lines[0].length - 1}}}]})
  assert(state.edits.length === 1, `expected one edit, got ${state.edits.length}`)
  assert(state.edits[0].options.undoStopBefore === false,
    'auto-wrap must join the undo step of the keystroke that caused it')
  assert(editor.selectionSetters === 1, 'the cursor was not set exactly once')
  assert(editor.document.lines.length === 2, `expected two lines, got ${JSON.stringify(editor.document.lines)}`)
  const at = editor.selections[0].active
  assert(at.line === 1, `cursor should be on the second line, was ${at.line}`)
})

check('the wrap command is its own undo step', async () => {
  const editor = makeEditor(['// alpha beta gamma delta epsilon zeta'], 'rust', 30)
  vscode.window.activeTextEditor = editor
  state.edits.length = 0
  await state.commands['rewraps.wrap']()
  assert(state.edits.length === 1, `expected one edit, got ${state.edits.length}`)
  assert(state.edits[0].options.undoStopBefore === true, 'an explicit wrap must be its own undo step')
  assert(editor.selectionSetters === 1, 'the command did not set the cursor exactly once')
})

check('a cursor in a comment wraps the whole comment', async () => {
  const lines = ['fn main() {', '    // alpha beta gamma', '    // delta epsilon zeta', '}']
  const editor = makeEditor(lines, 'rust', 30)
  editor._sel = [new vscode.Selection(2, 4, 2, 4)]
  vscode.window.activeTextEditor = editor
  state.edits.length = 0
  await state.commands['rewraps.wrap']()
  assert(state.edits.length === 1, 'the command did nothing')
  const code = editor.document.lines[0]
  const comment = editor.document.lines.slice(1, -1)
  assert(code === 'fn main() {', `code above was touched: ${JSON.stringify(code)}`)
  assert(editor.document.lines.at(-1) === '}', 'code below the comment was touched')
  assert(comment.every(line => line.startsWith('    // ')),
    `the comment lines lost their marker: ${JSON.stringify(comment)}`)
  const words = comment.map(line => line.replace(/^\s*\/\/\s?/, '')).join(' ')
  assert(words === 'alpha beta gamma delta epsilon zeta',
    `words were changed: ${JSON.stringify(words)}`)
})

check('a line of code is never wrapped', async () => {
  const editor = makeEditor(['let alpha = beta_gamma_delta_epsilon_zeta_eta = 1;'], 'rust', 20)
  editor._sel = [new vscode.Selection(0, 3, 0, 3)]
  vscode.window.activeTextEditor = editor
  state.edits.length = 0
  await state.commands['rewraps.wrap']()
  assert(state.edits.length === 0, 'a line of code was rewritten')
})

check('typing a long comment wraps on the space and keeps the caret after it', async () => {
  const editor = makeEditor(['// '], 'rust', 30)
  editor._sel = [new vscode.Selection(0, 3, 0, 3)]
  vscode.window.activeTextEditor = editor
  state.edits.length = 0
  await type(editor, ['alpha beta gamma delta epsilon zeta '])
  assert(state.edits.length === 1, `expected one wrap, got ${state.edits.length}`)
  assert(JSON.stringify(editor.document.lines) === JSON.stringify(['// alpha beta gamma delta', '// epsilon zeta ']),
    `unexpected lines ${JSON.stringify(editor.document.lines)}`)
  const at = editor.selection.active
  assert(at.line === 1 && at.character === '// epsilon zeta '.length,
    `caret should follow the space onto the wrapped line: ${JSON.stringify(at)}`)
})

check('Enter past the column wraps the line and the caret lands on the new line', async () => {
  const line = '// alpha beta gamma delta epsilon zeta eta theta'
  const editor = makeEditor([line], 'rust', 30)
  editor._sel = [new vscode.Selection(0, line.length, 0, line.length)]
  vscode.window.activeTextEditor = editor
  state.edits.length = 0
  await type(editor, ['\n'])
  assert(state.edits.length === 1, `expected one wrap, got ${state.edits.length}`)
  assert(JSON.stringify(editor.document.lines) === JSON.stringify(['// alpha beta gamma delta', '// epsilon zeta eta theta', '']),
    `unexpected lines ${JSON.stringify(editor.document.lines)}`)
  const at = editor.selection.active
  assert(at.line === 2 && at.character === 0, `caret should be on the new line: ${JSON.stringify(at)}`)
  // And the next thing typed lands there.
  await type(editor, ['iota '])
  assert(editor.document.lines[2] === 'iota ', `typed onto the wrong line: ${JSON.stringify(editor.document.lines)}`)
})

check('Enter with the editor\'s comment continuation is Enter, not a paste', async () => {
  const line = '// alpha beta gamma delta epsilon zeta eta theta'
  const editor = makeEditor([line], 'rust', 30)
  editor._sel = [new vscode.Selection(0, line.length, 0, line.length)]
  vscode.window.activeTextEditor = editor
  state.edits.length = 0
  await type(editor, [{text: '\n// '}])
  assert(state.edits.length === 1, `expected one wrap, got ${state.edits.length}`)
  assert(JSON.stringify(editor.document.lines) === JSON.stringify(['// alpha beta gamma delta', '// epsilon zeta eta theta', '// ']),
    `unexpected lines ${JSON.stringify(editor.document.lines)}`)
  const at = editor.selection.active
  assert(at.line === 2 && at.character === 3, `caret should follow the continuation: ${JSON.stringify(at)}`)
})

check('a space on a short line is not an edit', async () => {
  const editor = makeEditor(['// '], 'rust', 30)
  editor._sel = [new vscode.Selection(0, 3, 0, 3)]
  vscode.window.activeTextEditor = editor
  state.edits.length = 0
  await type(editor, ['alpha beta '])
  assert(state.edits.length === 0, `a short line was edited ${state.edits.length} time(s)`)
  assert(editor.selectionSetters === 0, 'the caret was moved without an edit')
})

check('the line above the caret is never re-flowed', async () => {
  const lines = ['// alpha beta gamma delta epsilon zeta eta theta', '// iota kappa lambda mu']
  const editor = makeEditor(lines, 'rust', 40)
  editor._sel = [new vscode.Selection(1, lines[1].length, 1, lines[1].length)]
  vscode.window.activeTextEditor = editor
  state.edits.length = 0
  await type(editor, [' nu xi omicron pi rho '])
  assert(state.edits.length === 1, `expected one wrap, got ${state.edits.length}`)
  assert(editor.document.lines[0] === lines[0], `the line above changed: ${JSON.stringify(editor.document.lines)}`)
  const typed = editor.document.lines.slice(1).map(line => line.replace(/^\/\/ /, '')).join(' ')
  assert(typed.includes('iota kappa lambda mu nu xi omicron pi rho'), JSON.stringify(editor.document.lines))
})

check('an undo or a redo is not typing', async () => {
  const line = '// alpha beta gamma delta epsilon zeta eta theta'
  const editor = makeEditor([line + ' '], 'rust', 30)
  vscode.window.activeTextEditor = editor
  state.edits.length = 0
  // What a redo of the keystroke looks like: a space inserted at a caret,
  // with the editor marking the change as a redo.
  const change = {text: ' ', rangeLength: 0, range: {start: {line: 0, character: line.length}}, reason: 2}
  for (const handler of state.changeHandlers) await handler({document: editor.document, contentChanges: [change], reason: 2})
  assert(state.edits.length === 0, 'a redo triggered an edit')
})

check('a keystroke that lands while a wrap is being applied is still typed', async () => {
  const editor = makeEditor(['// alpha beta gamma delta epsilon'], 'rust', 30)
  editor._sel = [new vscode.Selection(0, 34, 0, 34)]
  vscode.window.activeTextEditor = editor
  // The first keystroke's wrap is held in flight -- its edit has not
  // resolved -- while a second space arrives on the line the wrap made, past
  // the column again. The second event must not be mistaken for the wrap.
  let release
  const gate = new Promise(resolve => { release = resolve })
  const realEdit = editor.edit.bind(editor)
  let held = false
  editor.edit = async (build, options) => {
    const applied = await realEdit(build, options)
    if (!held) { held = true; await gate }
    return applied
  }
  editor.document.lines[0] += ' '
  editor.document.version += 1
  state.edits.length = 0
  const first = Promise.all(state.changeHandlers.map(h => h({document: editor.document,
    contentChanges: [{text: ' ', rangeLength: 0, range: {start: {line: 0, character: 33}}}]})))
  await new Promise(r => setTimeout(r, 0))
  // The stub applies the text before it fires, so the wrap is in the document
  // and the caret is still where the keystroke left it: the edit is in flight.
  assert(state.edits.length === 1, `the wrap did not happen: ${state.edits.length}`)
  assert(editor.selection.active.line === 0, 'the wrap should still be in flight')
  // The second keystroke, on the line the first wrap made.
  editor.document.lines[1] = '// epsilon zeta eta theta iota kappa '
  editor.document.version += 1
  editor._sel = [new vscode.Selection(1, 36, 1, 36)]
  const second = Promise.all(state.changeHandlers.map(h => h({document: editor.document,
    contentChanges: [{text: ' ', rangeLength: 0, range: {start: {line: 1, character: 35}}}]})))
  release()
  await Promise.all([first, second])
  assert(state.edits.length === 2, `the second keystroke was swallowed: ${state.edits.length}`)
  assert(editor.document.lines.join(' / ') === '// alpha beta gamma delta / // epsilon zeta eta theta iota / // kappa ',
    JSON.stringify(editor.document.lines))
  // The caret is where the second keystroke left it: after its space, on the
  // line its wrap made -- not dragged back by the first wrap's cursor move.
  assert(editor.selection.active.line === 2 && editor.selection.active.character === '// kappa '.length,
    JSON.stringify(editor.selection.active))
})

check('typing wraps in a document line many lines down, at the line typed', async () => {
  // Far enough down that the extension asks the engine about a window of the
  // document rather than all of it: the answer must still name the document's
  // own line, not the window's.
  const filler = Array.from({length: 400}, (_, i) => `let x${i} = ${i};`)
  const lines = [...filler, '', '// ', '', 'let done = true;']
  const editor = makeEditor(lines, 'rust', 30)
  const at = 401
  editor._sel = [new vscode.Selection(at, 3, at, 3)]
  vscode.window.activeTextEditor = editor
  state.edits.length = 0
  await type(editor, ['alpha beta gamma delta epsilon zeta '])
  assert(state.edits.length === 1, `expected one wrap, got ${state.edits.length}`)
  assert(JSON.stringify(editor.document.lines.slice(at - 1)) === JSON.stringify(
    ['', '// alpha beta gamma delta', '// epsilon zeta ', '', 'let done = true;']),
    `unexpected lines ${JSON.stringify(editor.document.lines.slice(at - 1))}`)
  assert(editor.document.lines[0] === filler[0], 'the top of the document changed')
  const caret = editor.selection.active
  assert(caret.line === at + 1 && caret.character === '// epsilon zeta '.length,
    `caret should be on the wrapped line: ${JSON.stringify(caret)}`)
})

check('a comment paragraph running past the window edge is wrapped from the whole document', async () => {
  // One paragraph from line 0 to 999, with a deeper indent far below the
  // window the extension asks about (0..351 around a cursor at line 50). The
  // engine must see the whole block: wrapping from the window alone loses the
  // indent the rest of the paragraph carries.
  const lines = Array.from({length: 1000}, (_, i) => `// line ${i} alpha beta`)
  lines[900] = '//   indented continuation'
  lines[50] = '// '
  const editor = makeEditor(lines, 'rust', 30)
  editor._sel = [new vscode.Selection(50, 3, 50, 3)]
  vscode.window.activeTextEditor = editor
  state.edits.length = 0
  await type(editor, ['alpha beta gamma delta epsilon zeta '])
  assert(state.edits.length === 1, `expected one wrap, got ${state.edits.length}`)
  // The answer is the whole paragraph's, not the truncated window's: the
  // paragraph's continuation indent is the deepest one it uses, which lives
  // at line 900 -- outside the window.
  assert(editor.document.lines[50] === '//   alpha beta gamma delta',
    JSON.stringify(editor.document.lines.slice(50, 53)))
  assert(editor.document.lines[51] === '//   epsilon zeta ',
    JSON.stringify(editor.document.lines.slice(50, 53)))
})

;(async () => {
  activate()
  let failures = 0
  for (const {name, fn} of checks) {
    try {
      await fn()
      console.log(`  ok    ${name}`)
    } catch (error) {
      failures += 1
      console.log(`  FAIL  ${name}\n        ${error.message}`)
    }
  }
  if (failures) {
    console.log(`\n${failures} of ${checks.length} extension checks failed`)
    process.exit(1)
  }
  console.log(`\n${checks.length} extension checks passed`)
})()
