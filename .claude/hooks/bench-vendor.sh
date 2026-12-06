#!/usr/bin/env bash
# PreToolUse hook (Read, Grep, Glob): bench/vendor holds the source of
# OpenSpout and PhpSpreadsheet, which the clean-room rule forbids opening
# (ADR 0001, §15 Q3). Its cases are in bench-vendor.test.sh, run by
# scripts/check. Grep and Glob without a path skip it through .gitignore.
#
# Reads the tool call as JSON on stdin; exit 2 blocks it and shows stderr
# to the agent.
input=$(cat)

# The value of a string field, with / for the escaped \ of Windows.
field() {
  sed -n "s/.*\"$1\": *\"\([^\"]*\)\".*/\1/p" <<<"$input" | sed 's#\\\\#/#g'
}

path=$(field path)
targets=("$(field file_path)" "$path/$(field glob)")
# The pattern of Glob is a path; that of Grep is a regex on the content.
[ "$(field tool_name)" = Glob ] && targets+=("$path/$(field pattern)")

for target in "${targets[@]}"; do
  if grep -qE '(^|/)bench/+vendor(/|$)' <<<"$target"; then
    echo "bench/vendor holds the source of OpenSpout and PhpSpreadsheet: the clean-room rule (ADR 0001) forbids reading it. Use their documentation." >&2
    exit 2
  fi
done
exit 0
