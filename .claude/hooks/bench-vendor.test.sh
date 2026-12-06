#!/usr/bin/env bash
# The cases of bench-vendor.sh: Read, Grep and Glob into bench/vendor are
# blocked, the rest of bench/ passes.
set -uo pipefail
hook="$(dirname "$0")/bench-vendor.sh"
py=$(command -v python || command -v python3)
failures=0

# The JSON of a call of tool $2 with the input $3 (JSON); $1 is block or allow.
expect() {
  local json
  json=$("$py" -I -c 'import json, sys; print(json.dumps({"tool_name": sys.argv[1], "tool_input": json.loads(sys.argv[2])}))' "$2" "$3")
  local got=allow
  bash "$hook" <<<"$json" 2>/dev/null || { [ $? -eq 2 ] && got=block; }
  if [ "$got" != "$1" ]; then
    echo "FAIL hook: expected $1, got $got: $2 $3"
    failures=$((failures + 1))
  fi
}

expect block Read '{"file_path": "C:\\Users\\me\\cellstream\\bench\\vendor\\openspout\\openspout\\src\\Reader.php"}'
expect block Read '{"file_path": "/home/me/cellstream/bench/vendor/autoload.php"}'
expect block Grep '{"pattern": "sharedStrings", "path": "bench/vendor"}'
expect block Grep '{"pattern": "x", "path": "bench", "glob": "vendor/**/*.php"}'
expect block Glob '{"pattern": "bench/vendor/**/*.php"}'
expect block Glob '{"pattern": "**/*.php", "path": "C:/Users/me/cellstream/bench/vendor/"}'
expect block Glob '{"pattern": "vendor/**", "path": "bench"}'

expect allow Read '{"file_path": "C:\\Users\\me\\cellstream\\bench\\src\\Rows.php"}'
expect allow Grep '{"pattern": "vendor", "path": "bench/composer.json"}'
expect allow Glob '{"pattern": "**/*.php", "path": "bench"}'
expect allow Read '{"file_path": "crates/cellstream-php/vendor/autoload.php"}'

[ "$failures" -eq 0 ] || exit 1
