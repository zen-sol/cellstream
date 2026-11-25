#!/usr/bin/env bash
# The cases of rs-edits-via-edit.sh, from the sessions of phase 4 (#311):
# every shell rewrite of a .rs file is blocked, and a command that only
# reads a .rs file next to an edit of another file passes.
set -uo pipefail
hook="$(dirname "$0")/rs-edits-via-edit.sh"
py=$(command -v python || command -v python3)
failures=0

# The JSON of a Bash tool call running $2; $1 is block or allow.
expect() {
  local json
  json=$("$py" -I -c 'import json, sys; print(json.dumps({"tool_name": "Bash", "tool_input": {"command": sys.argv[1]}}))' "$2")
  local got=allow
  bash "$hook" <<<"$json" 2>/dev/null || { [ $? -eq 2 ] && got=block; }
  if [ "$got" != "$1" ]; then
    echo "FAIL hook: expected $1, got $got: $2"
    failures=$((failures + 1))
  fi
}

expect block "sed -i 's/a/b/' src/x.rs"
expect block "sed -i.bak -e 's/a/b/' x.rs"
expect block "cd src && sed -i 's/a/b/' x.rs && cargo test"
expect block "perl -pi -e 's/a/b/' src/x.rs"
expect block "echo x > src/x.rs"
expect block "cat > crates/cellstream/examples/zz.rs <<'EOF'
fn main() {}
EOF"
expect block "python - <<'EOF'
p='src/x.rs'; s=open(p).read()
open(p,'w').write(s)
EOF"
expect block "Set-Content -Path src/x.rs -Value x"

expect allow "cargo test -q"
expect allow "sed -n 1,20p src/x.rs"
expect allow "sed -i 's/^a = \"1\"\$/b/' Cargo.toml && grep -n x tests/budget.rs"
expect allow "sed -i 's/x/y/' \"\$TMP/b178.md\"; grep foo src/a.rs"
expect allow "sed -i 's/a/b/' Cargo.toml
grep -n a src/x.rs"
expect allow "cargo test 2>&1 | grep -E 'x' ; cat src/x.rs"
expect allow "grep -n fn src/a.rs > \"\$TEMP/out.txt\""
expect allow "git commit -q -F - <<'EOF'
fix: a sed -i on Cargo.toml no longer blocks a grep of a .rs file
EOF"

[ "$failures" -eq 0 ] || exit 1
