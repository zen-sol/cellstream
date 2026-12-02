"""Tick the box of a sub-part in a tracking issue, link its PR and post
its handoff comment.

    python scripts/tick.py ISSUE SUBPART PR [HANDOFF]
    python scripts/tick.py 178 4.19 206 handoff.md

Finds the one line `- [ ] **SUBPART ...` of the issue body, ticks it and
appends ` ([PR #N](url))`; with HANDOFF, posts that file as a comment,
which starts with `**SUBPART fatta**`. Fails without editing when the line
is missing, already ticked or ambiguous, or when a comment of the issue
already starts with `**SUBPART fatta**`: another session may have done it.
A fix of the phase review is a sub-part too: `7.16 R2`, nested under 7.16.
"""

import json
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


def done_mark(subpart):
    return f"**{subpart} fatta**"


def box_pattern(subpart):
    # A nested sub-part (4.26a, 7.16 R2) is indented under its parent, and
    # the line of 7.16 is not the line of its review fix 7.16 R2.
    return re.compile(
        rf"^[ \t]*- \[( |x)\] \*\*{re.escape(subpart)}(?=[\s*])(?! R\d).*$", re.M
    )


def main(args):
    if len(args) not in (3, 4):
        sys.exit(__doc__)
    issue, subpart, pr = args[:3]
    handoff = None
    if len(args) == 4:
        with open(args[3], encoding="utf8") as file:
            handoff = file.read()
        if not handoff.startswith(done_mark(subpart)):
            sys.exit(f"tick: the handoff must start with {done_mark(subpart)}")
    view = json.loads(gh("issue", "view", issue, "--json", "body,comments"))
    # Without \r: the text-mode stdin of Windows turns each \n into \r\n, so
    # a kept \r\n grew at every tick, and `.*$` below kept its \r.
    body = view["body"].replace("\r\n", "\n")
    if any(c["body"].startswith(done_mark(subpart)) for c in view["comments"]):
        sys.exit(f"tick: #{issue} already has a handoff for {subpart}")
    box = box_pattern(subpart)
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
    if handoff is not None:
        print(gh("issue", "comment", issue, "--body-file", "-", stdin=handoff).strip())


if __name__ == "__main__":
    main(sys.argv[1:])
