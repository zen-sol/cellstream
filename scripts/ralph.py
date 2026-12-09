"""Runs one Claude Code session after another, each with a fresh context,
as a person would with /clear and the prompt the last session gave.

    python scripts/ralph.py [--max N] [--limit 0.9]
    python scripts/ralph.py --quota

Each session reads its prompt from .ralph/next.md and, by the rules of
scripts/ralph-prompt.md, writes there the prompt of the next one, or a line
starting with `STOP:` when it needs the user. The loop stops on STOP, on a
missing next prompt, on a failed session and after N sessions (default 5).

Before each session it reads the usage of the plan from the
`rate_limit_event` of a tiny probe session: when the 5-hour or the weekly
window is at LIMIT or more, it waits until that window resets, then asks
again. A session already running is never stopped, but the plan can cut
it off at 100%: then its prompt runs again in a new session after the
reset. Each session's events go to .ralph/log/.
"""

import argparse
import datetime
import json
import os
import shutil
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
STATE = os.path.join(ROOT, ".ralph")
NEXT = os.path.join(STATE, "next.md")
LOG = os.path.join(STATE, "log")
RULES = os.path.join(ROOT, "scripts", "ralph-prompt.md")
WINDOWS = ("five_hour", "seven_day")


def claude(*args):
    exe = shutil.which("claude")
    if exe is None:
        sys.exit("ralph: claude is not on PATH")
    return [exe, "-p", *args, "--output-format", "stream-json", "--verbose"]


def events(lines):
    for line in lines:
        try:
            yield json.loads(line)
        except json.JSONDecodeError:
            continue


def wait_until(info, limit):
    """The time (epoch seconds) to wait for when a window of `info`, the
    `rate_limit_info` of a `rate_limit_event`, is at `limit` or more; None
    to go on. The latest reset of the windows over the limit."""
    windows = info.get("unifiedWindows") or {}
    over = [
        window["resetsAt"]
        for name in WINDOWS
        if (window := windows.get(name)) and window.get("utilization", 0) >= limit
    ]
    if info.get("status") == "rejected" and info.get("resetsAt"):
        over.append(info["resetsAt"])
    return max(over) if over else None


def usage():
    """The `rate_limit_info` of a one-word probe session."""
    run = subprocess.run(
        claude("Rispondi solo: ok", "--model", "haiku", "--tools", ""),
        capture_output=True,
        text=True,
        encoding="utf8",
        cwd=STATE,
    )
    infos = [
        event["rate_limit_info"]
        for event in events(run.stdout.splitlines())
        if event.get("type") == "rate_limit_event"
    ]
    if not infos:
        sys.exit(f"ralph: no rate_limit_event from the probe\n{run.stderr[-2000:]}")
    return infos[-1]


def describe(info):
    windows = info.get("unifiedWindows") or {}
    return ", ".join(
        f"{name} {windows[name]['utilization']:.0%}" for name in WINDOWS if name in windows
    )


def wait_for_quota(limit):
    while True:
        info = usage()
        until = wait_until(info, limit)
        if until is None:
            print(f"ralph: usage {describe(info)}", flush=True)
            return
        # One minute after the reset, so the probe sees the new window.
        resume = until + 60
        at = datetime.datetime.fromtimestamp(resume).strftime("%a %H:%M")
        print(f"ralph: usage {describe(info)}, waiting until {at}", flush=True)
        time.sleep(max(resume - time.time(), 60))


def session(prompt, number):
    """Runs one session on `prompt`; (ended without error, hit the usage limit)."""
    os.makedirs(LOG, exist_ok=True)
    stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    log = os.path.join(LOG, f"{stamp}-{number}.jsonl")
    with open(log, "w", encoding="utf8") as file:
        file.write(json.dumps({"type": "ralph_prompt", "prompt": prompt}) + "\n")
        process = subprocess.Popen(
            claude(
                prompt,
                "--permission-mode",
                "auto",
                "--permission-prompts",
                "none",
                "--append-system-prompt-file",
                RULES,
            ),
            stdout=subprocess.PIPE,
            text=True,
            encoding="utf8",
            cwd=ROOT,
        )
        ok = False
        limited = False
        for line in process.stdout:
            file.write(line)
            file.flush()
            for event in events([line]):
                ok = show(event, ok)
                if event.get("type") == "rate_limit_event":
                    limited |= event["rate_limit_info"].get("status") == "rejected"
        process.wait()
    print(f"ralph: log {log}", flush=True)
    return ok and process.returncode == 0, limited


def show(event, ok):
    """Prints what a person would follow of `event`; the new value of ok."""
    kind = event.get("type")
    if kind == "assistant":
        for content in event["message"]["content"]:
            if content.get("type") == "text":
                print(content["text"], flush=True)
            elif content.get("type") == "tool_use":
                detail = content["input"].get("description") or ""
                print(f"  [{content['name']}] {detail}", flush=True)
    elif kind == "rate_limit_event":
        print(f"ralph: usage {describe(event['rate_limit_info'])}", flush=True)
    elif kind == "result":
        ok = event.get("subtype") == "success" and not event.get("is_error")
        cost = event.get("total_cost_usd")
        print(f"ralph: session {event.get('subtype')}, cost ${cost}", flush=True)
    return ok


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--max", type=int, default=5, help="sessions at most")
    parser.add_argument("--limit", type=float, default=0.9, help="usage that waits")
    parser.add_argument("--quota", action="store_true", help="print the usage and exit")
    args = parser.parse_args()
    # -I ignores PYTHONUTF8: on Windows a "→" in a prompt would stop the loop in cp1252
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    os.makedirs(STATE, exist_ok=True)
    if args.quota:
        print(describe(usage()))
        return
    for number in range(1, args.max + 1):
        if not os.path.exists(NEXT):
            sys.exit("ralph: no .ralph/next.md: write the first prompt there")
        with open(NEXT, encoding="utf8") as file:
            prompt = file.read().strip()
        if prompt.startswith("STOP"):
            sys.exit(f"ralph: {prompt}")
        wait_for_quota(args.limit)
        os.remove(NEXT)
        print(f"ralph: session {number} of {args.max}: {prompt.splitlines()[0]}", flush=True)
        ok, limited = session(prompt, number)
        if limited and not os.path.exists(NEXT):
            # Cut off by the plan, not failed: the same prompt runs again after the
            # reset, and its status.py shows a branch the session left half done.
            with open(NEXT, "w", encoding="utf8") as file:
                file.write(prompt + "\n")
            print("ralph: the session hit the usage limit, its prompt runs again", flush=True)
            continue
        if not ok:
            # A STOP the session wrote says more than this one.
            if not os.path.exists(NEXT):
                with open(NEXT, "w", encoding="utf8") as file:
                    file.write(f"STOP: the session failed; its prompt was\n\n{prompt}\n")
            sys.exit("ralph: the session failed, see its log")
        if not os.path.exists(NEXT):
            sys.exit("ralph: the session wrote no .ralph/next.md")
    print(f"ralph: {args.max} sessions done")


if __name__ == "__main__":
    main()
