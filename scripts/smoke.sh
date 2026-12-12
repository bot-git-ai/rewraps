#!/usr/bin/env bash
# The release gate for one packaged CLI binary, run wherever that binary can
# execute natively: the Linux job on its x86_64 build, the macOS job on its
# arm64 build. The point is to catch what only breaks after the build — a
# language table that did not survive, a wrap that no longer converges, a
# --check that disagrees with the wrap it just described.
#
# Usage: scripts/smoke.sh <path-to-binary>
set -euo pipefail

bin=${1:?usage: smoke.sh <path-to-binary>}
if [ ! -x "$bin" ]; then
    echo "the binary is missing or not executable: $bin"
    exit 1
fi

temp="${RUNNER_TEMP:-${TMPDIR:-/tmp}}/rewraps-smoke"
rm -rf "$temp"
mkdir -p "$temp"

# The language list goes through a file rather than a pipe: the CLI dies on a
# broken pipe, and grep -q closes one the moment it has its match, which would
# make this a race between two schedulers. Matched without case because the
# list carries display names.
"$bin" --list-languages > "$temp/languages.txt"
grep -qix rust "$temp/languages.txt"

# Plain wrapping is a fixed point: the second wrap reproduces the first.
printf 'this line runs far past the column and must come back reflowed\n' > "$temp/plain.txt"
"$bin" -c 24 < "$temp/plain.txt" > "$temp/plain.wrapped"
"$bin" -c 24 < "$temp/plain.wrapped" > "$temp/plain.twice"
cmp "$temp/plain.wrapped" "$temp/plain.twice"

# --check agrees with the wrap: clean after wrapping, exit 1 before it.
"$bin" -c 24 --check "$temp/plain.wrapped"
rc=0; "$bin" -c 24 --check "$temp/plain.txt" > /dev/null || rc=$?
[ "$rc" -eq 1 ]

# A comment wrap keeps its marker on every line it produced.
printf '// the comment form is the point: a wrap keeps the marker\n' > "$temp/comment.rs"
"$bin" -c 40 -l rust < "$temp/comment.rs" |
    awk 'NF && $0 !~ /^\/\// {bad=1} END {exit bad}'

echo "smoke OK: $bin"
