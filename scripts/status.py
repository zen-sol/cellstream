"""Where the work of a tracking issue stands, to resume it in a new session.

    python scripts/status.py ISSUE
    python scripts/status.py 311
    python scripts/status.py ISSUE --handoff "8.17h rivista"
    python scripts/status.py ISSUE --box "24.19 R5"

Prints the sub-parts still open (the first 200 characters of each, with
the --box that prints the rest), the last handoff comment, the open PRs,
the open issues without a milestone (the map aside), the local branches
with commits that are not on origin/main, the worktrees and the state of
the current checkout. Another session may be
working on the same issue: an open PR or a branch ahead of main says so,
unless the branch is `gruppo/N.M`, the branch of a group of boxes under
the open box N.M, where each box is one commit and the next session goes
on, or .ralph/domande.md, the queue of questions of scripts/ralph.py,
names it on a `Branch:` line: that work waits for an answer. The queue is
printed as it is.

With --handoff TITLE it prints only the comments that start with
**TITLE**, such as the handoff of an earlier sub-part a prompt cites; the
name of a box, such as "10.9 R5", finds **10.9 R5 fatta** too. With
--box SUBPART it prints only that box, whole, with the lines nested under
it: the decisions of the user are there.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tick import box_lines, box_pattern  # noqa: E402

QUESTIONS = Path(__file__).resolve().parent.parent / ".ralph" / "domande.md"


def run(*args):
    return subprocess.run(
        list(args), capture_output=True, text=True, encoding="utf8", check=True
    ).stdout


def section(title, lines):
    print(f"\n== {title}")
    print("\n".join(lines) if lines else "(none)")


def handoffs(comments, title):
    """The comments whose body starts with **title**, or, when `title` is the
    name of a box, with **title fatta or **title, seguito."""
    return [
        c for c in comments
        if c["body"].startswith((f"**{title}**", f"**{title} fatta", f"**{title}, "))
    ]


def open_boxes(body, width=200):
    """The open boxes of `body`, one line each: one with more text, past
    `width` or in plain lines nested under it, says how to read it."""
    lines = []
    for box in re.finditer(r"^[ \t]*- \[ \] .*$", body, re.MULTILINE):
        line = box.group(0).strip()
        nested = [below.lstrip() for below in box_lines(body, box)[1:]]
        hidden = any(below and not below.startswith("- [") for below in nested)
        if len(line) > width or hidden:
            name = re.match(r"- \[ \] \*\*(\d+\.\w+(?: R\d+)?)", line)
            how = f'--box "{name.group(1)}"' if name else "read it in the issue"
            line = f"{line[:width]} [… cut: {how}]"
        lines.append(line)
    return lines


def group(branch, body):
    """Whether `branch` is `gruppo/N.M`, or `gruppo/N.M-2` for its second PR,
    and N.M is an open box of `body`."""
    box = re.sub(r"-\d+$", "", branch.removeprefix("gruppo/"))
    return branch.startswith("gruppo/") and bool(
        re.search(rf"^[ \t]*- \[ \] \*\*{re.escape(box)}[\s*]", body, re.MULTILINE)
    )


def waiting(questions):
    """The side branches the queue `questions` names, as `Branch: `name``."""
    return set(re.findall(r"^Branch: `([^`]+)`", questions, re.MULTILINE))


def main(args):
    if len(args) not in (1, 3) or (len(args) == 3 and args[1] not in ("--handoff", "--box")):
        sys.exit(__doc__)
    sys.stdout.reconfigure(encoding="utf8")
    issue = json.loads(
        run("gh", "issue", "view", args[0], "--json", "title,state,body,comments")
    )
    # As in tick.py: a \r would stay at the end of each line.
    issue["body"] = issue["body"].replace("\r\n", "\n")
    if len(args) == 3 and args[1] == "--box":
        boxes = list(box_pattern(args[2]).finditer(issue["body"]))
        if len(boxes) != 1:
            sys.exit(f"{len(boxes)} boxes {args[2]} in #{args[0]}")
        print("\n".join(box_lines(issue["body"], boxes[0])))
        return
    if len(args) == 3:
        found = handoffs(issue["comments"], args[2])
        if not found:
            sys.exit(f"no comment of #{args[0]} starts with **{args[2]}**")
        for comment in found:
            section(comment["createdAt"], comment["body"].splitlines())
        return
    print(f"#{args[0]} {issue['title']} ({issue['state']})")
    section("Open sub-parts", open_boxes(issue["body"]))
    comments = issue["comments"]
    if comments:
        last = comments[-1]
        section(f"Last comment, {last['createdAt']}", last["body"].splitlines())
    else:
        section("Last comment", [])
    prs = json.loads(
        run("gh", "pr", "list", "--state", "open", "--json", "number,title,headRefName")
    )
    section(
        "Open PRs",
        [f"#{pr['number']} {pr['headRefName']}: {pr['title']}" for pr in prs],
    )
    loose = json.loads(
        run("gh", "issue", "list", "--state", "open", "--limit", "100",
            "--search", "no:milestone -label:wayfinder:map", "--json", "number,title")
    )
    section(
        "Open issues without a milestone: give them one",
        [f"#{issue['number']} {issue['title']}" for issue in loose],
    )
    questions = QUESTIONS.read_text(encoding="utf8") if QUESTIONS.exists() else ""
    section("Questions in .ralph/domande.md", questions.strip().splitlines())
    run("git", "fetch", "-q", "--prune", "origin")
    # A squash or rebase merge leaves the commits of a branch off main: the
    # branches of a merged PR, and local ones whose upstream is gone, are
    # done. Every page, with no limit: an old merged branch past a limit
    # would look like another session's work.
    merged = set(
        run("gh", "api", "--paginate",
            "repos/{owner}/{repo}/pulls?state=closed&per_page=100",
            "--jq", ".[] | select(.merged_at) | .head.ref").split()
    )
    refs = run(
        "git", "for-each-ref",
        "--format=%(refname:short) %(upstream:track)",
        "refs/heads", "refs/remotes/origin",
    ).splitlines()
    ahead, groups, parked, seen = [], [], [], set()
    for ref in refs:
        branch, _, track = ref.partition(" ")
        name = branch.removeprefix("origin/")
        if name in ("main", "HEAD", "origin") or name in merged or name in seen:
            continue
        if track == "[gone]":
            continue
        seen.add(name)
        count = run("git", "rev-list", "--count", f"origin/main..{branch}").strip()
        if count != "0":
            line = f"{branch}: {count} commits not on origin/main"
            if group(name, issue["body"]):
                last = run("git", "log", "--oneline", "-1", branch).strip()
                groups.append(f"{line}, the last {last}")
            else:
                (parked if name in waiting(questions) else ahead).append(line)
    section("Group branches, one commit per box", groups)
    section("Branches ahead of origin/main, without a merged PR", ahead)
    section("Branches waiting for an answer in .ralph/domande.md", parked)
    section("Worktrees", run("git", "worktree", "list").splitlines())
    head = run("git", "status", "-sb").splitlines()
    section("This checkout", head[:15])


if __name__ == "__main__":
    main(sys.argv[1:])
