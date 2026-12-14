"""Where the work of a tracking issue stands, to resume it in a new session.

    python scripts/status.py ISSUE
    python scripts/status.py 311

Prints the sub-parts still open, the last handoff comment, the open PRs,
the local branches with commits that are not on origin/main, the
worktrees and the state of the current checkout. Another session may be
working on the same issue: an open PR or a branch ahead of main says so.
"""

import json
import subprocess
import sys


def run(*args):
    return subprocess.run(
        list(args), capture_output=True, text=True, encoding="utf8", check=True
    ).stdout


def section(title, lines):
    print(f"\n== {title}")
    print("\n".join(lines) if lines else "(none)")


def main(args):
    if len(args) != 1:
        sys.exit(__doc__)
    sys.stdout.reconfigure(encoding="utf8")
    issue = json.loads(
        run("gh", "issue", "view", args[0], "--json", "title,state,body,comments")
    )
    print(f"#{args[0]} {issue['title']} ({issue['state']})")
    open_boxes = [
        line.strip()
        for line in issue["body"].splitlines()
        if line.lstrip().startswith("- [ ]")
    ]
    section("Open sub-parts", open_boxes)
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
    run("git", "fetch", "-q", "--prune", "origin")
    # A squash merge leaves the commits of a branch off main for good: the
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
    ahead, seen = [], set()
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
            ahead.append(f"{branch}: {count} commits not on origin/main")
    section("Branches ahead of origin/main, without a merged PR", ahead)
    section("Worktrees", run("git", "worktree", "list").splitlines())
    head = run("git", "status", "-sb").splitlines()
    section("This checkout", head[:15])


if __name__ == "__main__":
    main(sys.argv[1:])
