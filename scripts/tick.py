"""Tick the box of a sub-part in a tracking issue, link its PR and post
its handoff comment.

    python scripts/tick.py ISSUE SUBPART PR [HANDOFF]
    python scripts/tick.py ISSUE SUBPART --commit SHA [HANDOFF]
    python scripts/tick.py 178 4.19 206 handoff.md

Finds the one line `- [ ] **SUBPART ...` of the issue body, ticks it and
appends ` ([PR #N](url))`, or with --commit the link to the commit: a box
of a group of boxes is one commit on the branch of the group, which has
one PR for the whole group (merged with --rebase, so the commit stays in
the history). With HANDOFF, posts that file as a comment,
which starts with `**SUBPART fatta**`, and deletes the file if it is in
.ralph/: the issue has it. Adds SUBPART to .ralph/fatte.txt, from which
scripts/ralph.py notifies the boxes a session has done.
Fails without editing when the line is missing, already ticked or ambiguous,
or when a comment of the issue already starts with `**SUBPART fatta**`:
another session may have done it.
Fails too when the box, without the boxes nested under it, names Excel,
LibreOffice or .ralph/prove and its commit or PR touches no file of
crates/cellstream/tests/files/, unless HANDOFF has a line `Fixture: `: the
fixture that already proves the fact, or why none is needed.
Warns about each issue the box, or a box nested under it, cites and that is
still open: the PR that completes it has `Closes #N` in its body.
A fix of the phase review is a sub-part too: `7.16 R2`, nested under 7.16.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

STATE = Path(__file__).resolve().parent.parent / ".ralph"
DONE = STATE / "fatte.txt"
FIXTURES = "crates/cellstream/tests/files/"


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


def commit_link(repo_url, sha):
    return f" ([{sha[:7]}]({repo_url}/commit/{sha}))"


def box_pattern(subpart):
    # A nested sub-part (4.26a, 7.16 R2) is indented under its parent, and
    # the line of 7.16 is not the line of its review fix 7.16 R2.
    return re.compile(
        rf"^[ \t]*- \[( |x)\] \*\*{re.escape(subpart)}(?=[\s*])(?! R\d).*$", re.M
    )


def box_lines(body, line):
    """The box that starts at `line` (a match of box_pattern) and the lines
    nested under it."""
    indent = len(line.group(0)) - len(line.group(0).lstrip())
    text = [line.group(0)]
    for below in body[line.end() :].splitlines()[1:]:
        if not below.strip():
            continue
        if len(below) - len(below.lstrip()) <= indent:
            break
        text.append(below)
    return text


def lacks_fixture(box, files, handoff):
    """Whether `box`, the lines of box_lines, states a fact on Excel or
    LibreOffice that neither `files`, the paths of its commit or PR, nor a
    `Fixture: ` line of `handoff` proves. A nested box answers for itself."""
    own = [box[0]]
    for line in box[1:]:
        if re.match(r"\s*- \[[ x]\] ", line):
            break
        own.append(line)
    return (
        re.search(r"\bExcel\b|\bLibreOffice\b|\.ralph/prove", "\n".join(own)) is not None
        and not any(path.startswith(FIXTURES) for path in files)
        and not re.search(r"^[-* ]*Fixture:[* ]*[^\s*]", handoff or "", re.M)
    )


def cited_issues(body, line, tracking):
    """The issues cited by the lines of the box at `line`, without `tracking`."""
    # Not `[PR #5](…)`, the link of an earlier tick.
    found = re.findall(r"(?<!PR )#(\d+)\b", "\n".join(box_lines(body, line)))
    return sorted(set(found) - {tracking}, key=int)


def warn_open(numbers):
    for number in numbers:
        # A number can be a PR: `gh issue view` shows it too, with its state.
        issue = json.loads(gh("issue", "view", number, "--json", "state,title"))
        if issue["state"] == "OPEN":
            print(
                f"tick: the box cites #{number}, still open ({issue['title']}). If the"
                f" box completes it: `Closes #{number}` in the body of the PR, or"
                f" `gh issue close {number}` with the link if it is already merged"
            )


def main(args):
    commit = len(args) > 2 and args[2] == "--commit"
    if len(args) - commit not in (3, 4):
        sys.exit(__doc__)
    issue, subpart, pr = args[0], args[1], args[2 + commit]
    handoff = None
    if len(args) - commit == 4:
        with open(args[-1], encoding="utf8") as file:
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
    if commit:
        sha = subprocess.run(
            ["git", "rev-parse", "--verify", pr + "^{commit}"],
            capture_output=True, text=True, check=True,
        ).stdout.strip()
        repo = gh("repo", "view", "--json", "url", "-q", ".url").strip()
        link = commit_link(repo, sha)
        files = subprocess.run(
            ["git", "show", "--name-only", "--format=", sha],
            capture_output=True, text=True, encoding="utf8", check=True,
        ).stdout
    else:
        url = gh("pr", "view", pr, "--json", "url", "-q", ".url").strip()
        link = f" ([PR #{pr}]({url}))"
        pages = f"repos/{{owner}}/{{repo}}/pulls/{pr}/files?per_page=100"
        files = gh("api", "--paginate", pages, "-q", ".[].filename")
    if lacks_fixture(box_lines(body, line), files.splitlines(), handoff):
        sys.exit(
            f"tick: {subpart} names Excel, LibreOffice or .ralph/prove, and {pr} touches no"
            f" file of {FIXTURES}: add the fixture and its test, or a line `Fixture: ` to the"
            " handoff with the one that already proves the fact, or why none is needed"
        )
    ticked = line.group(0).replace("- [ ]", "- [x]", 1) + link
    cited = cited_issues(body, line, issue)
    body = body[: line.start()] + ticked + body[line.end() :]
    gh("issue", "edit", issue, "--body-file", "-", stdin=body)
    sys.stdout.reconfigure(encoding="utf8")
    print(ticked)
    if handoff is not None:
        print(gh("issue", "comment", issue, "--body-file", "-", stdin=handoff).strip())
        if STATE in Path(args[-1]).resolve().parents:
            Path(args[-1]).unlink()
    if STATE.exists():
        with DONE.open("a", encoding="utf8") as file:
            file.write(subpart + "\n")
    warn_open(cited)


if __name__ == "__main__":
    main(sys.argv[1:])
