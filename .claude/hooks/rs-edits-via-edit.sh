#!/usr/bin/env bash
# PreToolUse hook (Bash, PowerShell): Rust sources change through the Edit
# and Write tools. Shell rewrites (sed -i, perl -i, a script that writes the
# file, a redirection) broke escapes and braces in past sessions and leave
# the file state stale for Edit.
#
# Reads the tool call as JSON on stdin; exit 2 blocks it and shows stderr
# to the agent. Matches the raw JSON: no parser needed.
input=$(cat)

patterns=(
  # sed -i / --in-place, then a .rs file
  '\bsed\s+(-[A-Za-z]+\s+)*(-[A-Za-z]*i\b|--in-place).*\.rs\b'
  # perl -i, then a .rs file
  '\bperl\s+(-[A-Za-z]+\s+)*-[A-Za-z]*i.*\.rs\b'
  # a script that names a quoted .rs path, then writes (quotes may be
  # escaped in the JSON)
  "\.rs\\\\?[\"'].*(open\([^)]*\\\\?[\"'][wa]|\.write\(|write_text\(|WriteAllText)"
  # shell or PowerShell output to a .rs file
  '>>? *[^ &|<>"]*\.rs\b'
  '(Set-Content|Out-File|Add-Content)[^|;]*\.rs\b'
)

for pattern in "${patterns[@]}"; do
  if grep -qE -- "$pattern" <<<"$input"; then
    echo "Change .rs files with Edit (or Write for a new file), one Edit per change; read the file first if needed. Shell rewrites of Rust sources are blocked in this repo." >&2
    exit 2
  fi
done
exit 0
