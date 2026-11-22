"""Tick the box of a sub-part in a tracking issue and link its PR.

    python scripts/tick.py ISSUE SUBPART PR
    python scripts/tick.py 178 4.19 206

Finds the one line `- [ ] **SUBPART ...` of the issue body, ticks it and
appends ` ([PR #N](url))`. Fails without editing when the line is missing,
already ticked or ambiguous. The handoff comment stays a separate step.
"""

import re
import subprocess
import sys


def gh(*args, stdin=None):
    return subprocess.run(
        ["gh", *args],
        input=stdin,
        capture_output=True,
        text=True,
        encoding="utf8",
        check=True,
    ).stdout


def main(args):
    if len(args) != 3:
        sys.exit(__doc__)
    issue, subpart, pr = args
    body = gh("issue", "view", issue, "--json", "body", "-q", ".body")
    # A nested sub-part (4.26a) is indented under its parent.
    box = re.compile(rf"^[ \t]*- \[( |x)\] \*\*{re.escape(subpart)}(?=[\s*]).*$", re.M)
    lines = box.findall(body)
    found = list(box.finditer(body))
    if len(found) != 1:
        sys.exit(f"tick: {len(found)} lines for sub-part {subpart} in #{issue}")
    line = found[0]
    if lines[0] == "x":
        sys.exit(f"tick: {subpart} is already ticked in #{issue}")
    url = gh("pr", "view", pr, "--json", "url", "-q", ".url").strip()
    ticked = line.group(0).replace("- [ ]", "- [x]", 1) + f" ([PR #{pr}]({url}))"
    body = body[: line.start()] + ticked + body[line.end() :]
    gh("issue", "edit", issue, "--body-file", "-", stdin=body)
    sys.stdout.reconfigure(encoding="utf8")
    print(ticked)


if __name__ == "__main__":
    main(sys.argv[1:])
