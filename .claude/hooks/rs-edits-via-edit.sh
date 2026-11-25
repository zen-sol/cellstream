#!/usr/bin/env bash
# PreToolUse hook (Bash, PowerShell): Rust sources change through the Edit
# and Write tools. Shell rewrites (sed -i, perl -i, a script that writes the
# file, a redirection) broke escapes and braces in past sessions and leave
# the file state stale for Edit.
#
# Reads the tool call as JSON on stdin; exit 2 blocks it and shows stderr
# to the agent. Matches the raw JSON: no parser needed. The cases it must
# block and allow are in rs-edits-via-edit.test.sh, run by scripts/check.
input=$(cat)

# One shell command per line: the JSON escapes of the line ends become
# line ends, and `;`, `&` and `|` end a command, so that a `sed -i` on
# Cargo.toml does not block a later `grep` of a .rs file (#311).
commands=$(sed -e 's/"command": *"/\n/' -e 's/\\n/\n/g' <<<"$input" | tr ';&|' '\n\n\n')

per_command=(
  # sed -i / --in-place at the start of a command (not in prose, such as
  # a commit message), then a .rs file
  '^\s*sed\s+(-[A-Za-z.]+\s+)*(-[A-Za-z]*i\b|-i\.[A-Za-z]+|--in-place).*\.rs\b'
  # perl -i, the same
  '^\s*perl\s+(-[A-Za-z]+\s+)*-[A-Za-z]*i.*\.rs\b'
  # shell or PowerShell output to a .rs file
  '>>? *[^ <>"]*\.rs\b'
  '(Set-Content|Out-File|Add-Content).*\.rs\b'
)

# A script that names a quoted .rs path, then writes: the path and the
# write are on different lines (quotes may be escaped in the JSON).
whole=(
  "\.rs\\\\?[\"'].*(open\([^)]*\\\\?[\"'][wa]|\.write\(|write_text\(|WriteAllText)"
)

block() {
  echo "Change .rs files with Edit (or Write for a new file), one Edit per change; read the file first if needed. Shell rewrites of Rust sources are blocked in this repo." >&2
  exit 2
}

for pattern in "${per_command[@]}"; do
  grep -qE -- "$pattern" <<<"$commands" && block
done
for pattern in "${whole[@]}"; do
  grep -qE -- "$pattern" <<<"$input" && block
done
exit 0
