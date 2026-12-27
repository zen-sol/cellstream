"""Runs one Claude Code session after another, each with a fresh context,
as a person would with /clear and the prompt the last session gave.

    python scripts/ralph.py [--max N] [--limit 0.9] [--model MODEL] [--detach]
    python scripts/ralph.py --quota
    python scripts/ralph.py --status

Each session reads its prompt from .ralph/next.md and, by the rules of
scripts/ralph-prompt.md, writes there the prompt of the next one, or a line
starting with `STOP:` when it needs the user. A question goes first to the
queue .ralph/domande.md and the loop goes on with an independent sub-part;
the STOP comes when only blocked ones are left, and the loop prints the
queue. A `STOP fine fase: /skill …` is handled here: the loop pulls main,
runs `scripts/check --linux` (red: a `STOP rosso:`) and then the session
of the prompt after it, the code review or the retro of docs/chiusura.md.
The loop stops on any other STOP, on a
missing next prompt, on a failed session, after N sessions (default 5)
and when the weekly window of the plan is at LIMIT or more.

Before each session it reads the usage of the plan from the
`rate_limit_event` of a tiny probe session: when the 5-hour window is at
LIMIT or more (LIMIT - 0.25 before a code review or a retro, which cost
4-6 times a fix), it waits until that window resets, then asks again. A
session already running is never stopped, but the plan can cut it off at
100%: then its prompt runs again in a new session after the reset. Each
session's events go to .ralph/log/. --model picks the model of the sessions
(none: the default of Claude Code); --strong-model the one of the sessions
that judge or design: see `model_for`. --weekly-limit is the LIMIT of the
weekly window alone.

On Windows a session and all it starts share MEMORY_CAP: past it their
allocations fail, instead of freezing the PC. What runs in WSL, and an Excel
that COM opens, are not children of the session and stay out of it.

One loop at a time: a second one exits while .ralph/ralph.lock is locked.
--detach starts the loop as a process of its own, with its output in
.ralph/ralph.log, since a background command of Claude Code dies after
2 hours. When the loop stops, and after a session for each PR it merged
into main, it notifies through ntfy.sh the topic in the environment
variable NTFY_TOPIC (none: no notification), with a button to the URL in
RALPH_SESSION_URL; the text says only why it stopped, or the PR number,
and the last usage seen. After a session that ticked a box with
scripts/tick.py, a notification of low priority, without sound, names the
box and the next one. A wait for the 5-hour window notifies too.
"""

import argparse
import datetime
import json
import os
import re
import shutil
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
STATE = ROOT / ".ralph"
NEXT = STATE / "next.md"
LOG = STATE / "log"
RULES = ROOT / "scripts" / "ralph-prompt.md"
LOCK = STATE / "ralph.lock"
QUESTIONS = STATE / "domande.md"
DONE = STATE / "fatte.txt"  # written by scripts/tick.py
WINDOWS = ("five_hour", "seven_day")
MEMORY_CAP = 12 << 30  # bytes, of a session and all its children
# The last `rate_limit_info` seen, from the probe or a session, for the notifications.
LAST_USAGE = {}
# Why the loop stopped: the ntfy tag and the text, with no name of the project.
EVENTS = {
    "domanda": ("question", "Il ciclo si è fermato: serve una risposta"),
    "fine fase": ("checkered_flag", "La fase è finita: tocca alla chiusura"),
    "rosso": ("rotating_light", "Il ciclo si è fermato: un check resta rosso"),
    "retro": ("tada", "La retrospettiva è pronta"),
    "fallita": ("rotating_light", "Il ciclo si è fermato: una sessione è fallita"),
    "max": ("pause_button", "Il ciclo ha fatto tutte le sessioni di --max"),
    "settimanale": ("pause_button", "Il ciclo si è fermato: la quota settimanale è al limite"),
    "merge": ("white_check_mark", "Una PR è stata fusa su main"),
    "casella": ("ballot_box_with_check", "Una casella è fatta"),
    "pausa": ("hourglass_flowing_sand", "Il ciclo è in pausa fino al reset della sessione"),
}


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
    """The time (epoch seconds) to wait for when the 5-hour window of
    `info`, the `rate_limit_info` of a `rate_limit_event`, is at `limit` or
    more, or the plan rejected the request; None to go on."""
    window = (info.get("unifiedWindows") or {}).get("five_hour")
    over = [window["resetsAt"]] if window and window.get("utilization", 0) >= limit else []
    if info.get("status") == "rejected" and info.get("resetsAt"):
        over.append(info["resetsAt"])
    return max(over) if over else None


def weekly_full(info, limit):
    """Whether the weekly window of `info` is at `limit` or more."""
    window = (info.get("unifiedWindows") or {}).get("seven_day")
    return bool(window) and window.get("utilization", 0) >= limit


def five_hour_limit(prompt, limit):
    """The usage of the 5-hour window that waits before `prompt`: lower for a
    code review or a retro, so that the plan does not cut them off at 100%."""
    return limit - 0.25 if re.match(r"/\S*:(code-review|retro)\b", prompt) else limit


def first_box(prompt):
    """The issue and the box `prompt` starts from, or None."""
    match = re.search(r"#(\d+) (\d+\.\d+\w*(?: R\d+)?)", prompt)
    return match.groups() if match else None


def box_text(prompt):
    """The text of the first box of `prompt` in its issue; "" without it."""
    box = first_box(prompt)
    if box is None:
        return ""
    run = subprocess.run(
        [sys.executable, "scripts/status.py", box[0], "--box", box[1]],
        capture_output=True, text=True, encoding="utf8", errors="replace", cwd=ROOT,
    )
    return run.stdout if run.returncode == 0 else ""


def model_for(prompt, model, strong, box=""):
    """The model of the session of `prompt`: `strong` for a skill that judges
    or designs, and when "(modello forte)" stands in `box`, the text of its
    box, or beside the box in the prompt, else `model`. The rest of the prompt
    is about other boxes: it does not count."""
    judges = re.match(r"/\S*:(code-review|retro|grilling|diagnosing-bugs)\b", prompt)
    # Up to the box and what is in brackets after it.
    head = re.match(
        r"(?:/\S+ ?)?(?:\([^)]*\) ?)?(?:#\d+:? ?)?(?:\d+\.\d+\w*(?: R\d+)?)?(?: ?\([^)]*\))*",
        prompt,
    )
    marked = "(modello forte)" in head.group() or "(modello forte)" in box
    return strong if strong and (judges or marked) else model


def lock(path):
    """The open file of `path` with an exclusive lock, or None when another
    process holds it. The system drops the lock when the process dies; a PID
    in a file could not say as much, and on Windows `os.kill(pid, 0)` ends
    the process instead of checking it."""
    file = open(path, "a+")
    try:
        if os.name == "nt":
            import msvcrt

            file.seek(0)
            msvcrt.locking(file.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl

            fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        file.close()
        return None
    return file


def cap_memory(process, limit):
    """Caps at `limit` bytes the memory that `process` and the children it
    starts from now on commit together, with a Windows job object.
    shortcut: Windows only, a cgroup when the loop runs elsewhere."""
    if os.name != "nt":
        return
    import ctypes
    from ctypes import wintypes

    class ExtendedLimits(ctypes.Structure):  # JOBOBJECT_EXTENDED_LIMIT_INFORMATION
        _fields_ = [
            ("times", ctypes.c_int64 * 2),
            ("flags", wintypes.DWORD),
            ("working_set", ctypes.c_size_t * 2),
            ("active_processes", wintypes.DWORD),
            ("affinity", ctypes.c_size_t),
            ("classes", wintypes.DWORD * 2),
            ("io", ctypes.c_uint64 * 6),
            ("process_memory", ctypes.c_size_t),
            ("job_memory", ctypes.c_size_t),
            ("peaks", ctypes.c_size_t * 2),
        ]

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.CreateJobObjectW.restype = wintypes.HANDLE
    kernel32.CreateJobObjectW.argtypes = [ctypes.c_void_p, wintypes.LPCWSTR]
    kernel32.SetInformationJobObject.argtypes = [
        wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD
    ]
    kernel32.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
    kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    limits = ExtendedLimits(flags=0x200, job_memory=limit)  # JOB_OBJECT_LIMIT_JOB_MEMORY
    job = kernel32.CreateJobObjectW(None, None)
    done = (
        job
        and kernel32.SetInformationJobObject(job, 9, ctypes.byref(limits), ctypes.sizeof(limits))
        and kernel32.AssignProcessToJobObject(job, int(process._handle))
    )
    error = ctypes.get_last_error()
    if job:
        kernel32.CloseHandle(job)  # the job lives as long as its processes
    if not done:
        process.kill()
        raise ctypes.WinError(error)


def stop_kind(prompt):
    """The event of a STOP prompt from its type, `STOP domanda:` and the like;
    a plain `STOP:` asks the user."""
    match = re.match(r"STOP (domanda|fine fase|rosso|retro):", prompt)
    return match.group(1) if match else "domanda"


def phase_end(prompt):
    """The prompt after `STOP fine fase:`, the session of docs/chiusura.md
    that follows the check on Linux, when it starts with a skill; None for
    any other prompt, and for a phase end that leaves the closing to the user."""
    match = re.match(r"STOP fine fase:\s*(/\S.*)", prompt.strip(), re.DOTALL)
    return match.group(1) if match else None


def git_bash(git):
    """The bash of the Git for Windows installation that `git` (its path) is
    in, or None. The first `bash` of the PATH can be the one of WSL, in
    WindowsApps, where scripts/check does not work."""
    for folder in Path(git).parents:
        bash = folder / "bin" / "bash.exe"
        if bash.exists():
            return str(bash)
    return None


def linux_check():
    """Pulls main and runs `scripts/check --linux` on it; whether it passed.
    Its lock in WSL makes a second check wait for the first."""
    bash = git_bash(shutil.which("git") or "") if os.name == "nt" else shutil.which("bash")
    if bash is None:
        sys.exit("ralph: no bash: on Windows the one of Git, with git on PATH")
    steps = [["git", "switch", "-q", "main"], ["git", "pull", "-q", "--ff-only"]]
    steps.append([bash, "scripts/check", "--linux"])
    for step in steps:
        print(f"ralph: {' '.join(step[-3:])}", flush=True)
        if subprocess.run(step, cwd=ROOT).returncode != 0:
            return False
    return True


def usage_text(info):
    """The usage of `info`, a `rate_limit_info`, as the notification says it."""
    windows = info.get("unifiedWindows") or {}
    names = {"five_hour": "sessione", "seven_day": "settimana"}
    return ", ".join(
        f"{names[name]} {windows[name]['utilization']:.0%}" for name in WINDOWS if name in windows
    )


def notification(kind, topic, url, message=None, usage=None):
    """The JSON body of the ntfy.sh message for the event `kind`; `message`
    replaces its text, and `usage`, a `rate_limit_info`, adds a line."""
    tag, text = EVENTS[kind]
    message = message or text
    if usage and usage_text(usage):
        message += f"\nUso: {usage_text(usage)}"
    body = {
        "topic": topic,
        "title": "Ciclo automatico",
        "message": message,
        "tags": [tag],
        # 2: no sound and no vibration.
        "priority": 2 if kind == "casella" else 3,
    }
    if url:
        body["actions"] = [{"action": "view", "label": "Apri la sessione", "url": url}]
    return body


def notify(kind, message=None):
    """Sends the notification of `kind`; a failure never stops the loop."""
    topic = os.environ.get("NTFY_TOPIC")
    if not topic:
        return
    body = notification(kind, topic, os.environ.get("RALPH_SESSION_URL"), message, LAST_USAGE)
    request = urllib.request.Request(
        "https://ntfy.sh/",
        data=json.dumps(body, ensure_ascii=True).encode("ascii"),
        headers={"Content-Type": "application/json"},
    )
    try:
        urllib.request.urlopen(request, timeout=10).close()
    except (OSError, ValueError) as error:
        print(f"ralph: no notification: {error}", flush=True)


def boxes_done(done, next_prompt):
    """What the notification says of the boxes `done`, a line each, and of the
    box `next_prompt` starts from; None without boxes."""
    names = done.splitlines()
    if not names:
        return None
    text = f"{', '.join(names)} {'fatta' if len(names) == 1 else 'fatte'}"
    follows = re.match(r"(?:/\S+ )?#\d+ (\d+\.\w+(?: R\d+)?)", next_prompt)
    return f"{text}, segue {follows.group(1)}" if follows else text


def merged_into_main(pulls, since):
    """The numbers of the PRs of `pulls` (the GitHub API's) merged into main
    at `since` or later, an ISO time in UTC; closed unmerged ones do not count."""
    return sorted(
        pull["number"]
        for pull in pulls
        if pull["base"]["ref"] == "main" and (pull.get("merged_at") or "") >= since
    )


def merged_since(since):
    """The PRs merged into main on GitHub since `since`; none when gh fails."""
    run = subprocess.run(
        ["gh", "api", "repos/{owner}/{repo}/pulls?state=closed&base=main&sort=updated"
         "&direction=desc&per_page=30"],
        capture_output=True,
        text=True,
        encoding="utf8",
        cwd=ROOT,
    )
    try:
        return merged_into_main(json.loads(run.stdout), since)
    except (json.JSONDecodeError, KeyError, TypeError):
        print(f"ralph: cannot list the merged PRs: {run.stderr.strip()}", flush=True)
        return []


def usage():
    """The `rate_limit_info` of a one-word probe session."""
    run = subprocess.run(
        claude("Reply only: ok", "--model", "haiku", "--tools", ""),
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
    LAST_USAGE.update(infos[-1])
    return infos[-1]


def describe(info):
    windows = info.get("unifiedWindows") or {}
    return ", ".join(
        f"{name} {windows[name]['utilization']:.0%}" for name in WINDOWS if name in windows
    )


def wait_for_quota(weekly, five_hour):
    """Waits until the 5-hour window is under `five_hour`; False when the
    weekly window is at `weekly` or more, and the loop ends."""
    while True:
        info = usage()
        if weekly_full(info, weekly):
            print(f"ralph: usage {describe(info)}, the weekly window is full", flush=True)
            return False
        until = wait_until(info, five_hour)
        if until is None:
            print(f"ralph: usage {describe(info)}", flush=True)
            return True
        # One minute after the reset, so the probe sees the new window.
        resume = until + 60
        at = datetime.datetime.fromtimestamp(resume).strftime("%a %H:%M")
        print(f"ralph: usage {describe(info)}, waiting until {at}", flush=True)
        notify("pausa", f"Il ciclo è in pausa fino a {at}")
        time.sleep(max(resume - time.time(), 60))


def session(prompt, number, model=None):
    """Runs one session on `prompt`; (ended without error, hit the usage limit)."""
    LOG.mkdir(parents=True, exist_ok=True)
    stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    log = LOG / f"{stamp}-{number}.jsonl"
    with log.open("w", encoding="utf8") as file:
        file.write(json.dumps({"type": "ralph_prompt", "prompt": prompt}) + "\n")
        process = subprocess.Popen(
            claude(
                prompt,
                "--permission-mode",
                "auto",
                "--permission-prompts",
                "none",
                "--append-system-prompt-file",
                str(RULES),
                *(["--model", model] if model else []),
            ),
            stdout=subprocess.PIPE,
            text=True,
            encoding="utf8",
            cwd=ROOT,
        )
        cap_memory(process, MEMORY_CAP)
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
        LAST_USAGE.update(event["rate_limit_info"])
        print(f"ralph: usage {describe(event['rate_limit_info'])}", flush=True)
    elif kind == "result":
        ok = event.get("subtype") == "success" and not event.get("is_error")
        cost = event.get("total_cost_usd")
        print(f"ralph: session {event.get('subtype')}, cost ${cost}", flush=True)
    return ok


def print_questions(kind):
    """Prints the queue of questions on a STOP that asks the user."""
    if kind == "domanda" and QUESTIONS.exists():
        print(QUESTIONS.read_text(encoding="utf8"), flush=True)


def stop(kind, message):
    print_questions(kind)
    notify(kind)
    sys.exit(message)


def status_lines(running, log, next_prompt, quota):
    """The answer of --status: whether a loop runs, its last `ralph:` line
    (the session or the wait), the first line of the next prompt, the usage."""
    last = next((line for line in reversed(log.splitlines()) if line.startswith("ralph:")), None)
    first = next_prompt.strip().splitlines()[0] if next_prompt.strip() else None
    return [
        "loop: running" if running else "loop: not running",
        f"last: {last or '(no ralph: line in .ralph/ralph.log)'}",
        f"next: {first or '(no .ralph/next.md)'}",
        f"usage: {quota}",
    ]


def detach():
    """Starts this loop again, without --detach, as a process of its own."""
    args = [sys.executable, *(arg for arg in sys.argv if arg != "--detach")]
    if os.name == "nt":
        # A hidden console, which every child inherits: with DETACHED_PROCESS there
        # is none, and each child would open a window of its own.
        flags = subprocess.CREATE_NO_WINDOW | subprocess.CREATE_NEW_PROCESS_GROUP
        options = {"creationflags": flags}
    else:
        options = {"start_new_session": True}
    with (STATE / "ralph.log").open("a", encoding="utf8") as log:
        process = subprocess.Popen(
            args, stdin=subprocess.DEVNULL, stdout=log, stderr=log, cwd=ROOT, **options
        )
    print(f"ralph: started as process {process.pid}, output in .ralph/ralph.log")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--max", type=int, default=5, help="sessions at most")
    parser.add_argument("--limit", type=float, default=0.9, help="usage that waits")
    parser.add_argument("--model", help="model of the sessions")
    parser.add_argument("--strong-model", help="model of the sessions that judge or design")
    parser.add_argument("--weekly-limit", type=float, help="weekly usage that ends the loop")
    parser.add_argument("--quota", action="store_true", help="print the usage and exit")
    parser.add_argument("--detach", action="store_true", help="run as a process of its own")
    parser.add_argument("--status", action="store_true", help="print the loop's state and exit")
    args = parser.parse_args()
    # -I ignores PYTHONUTF8: on Windows a "→" in a prompt would stop the loop in cp1252
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    STATE.mkdir(exist_ok=True)
    if args.quota:
        print(describe(usage()))
        return
    if args.status:
        free = lock(LOCK)
        if free is not None:
            free.close()

        def read(path):
            return path.read_text(encoding="utf8", errors="replace") if path.exists() else ""

        lines = status_lines(
            free is None, read(STATE / "ralph.log"), read(NEXT), describe(usage())
        )
        print("\n".join(lines))
        return
    held = lock(LOCK)
    if held is None:
        sys.exit("ralph: another loop is running")
    if args.detach:
        held.close()
        detach()
        return
    for number in range(1, args.max + 1):
        if not NEXT.exists():
            sys.exit("ralph: no .ralph/next.md: write the first prompt there")
        prompt = NEXT.read_text(encoding="utf8").strip()
        after = phase_end(prompt)
        if after is not None:
            if not linux_check():
                NEXT.write_text(
                    "STOP rosso: scripts/check --linux è rosso su main; correggilo in una PR"
                    " dedicata (docs/chiusura.md, passo 1), poi rimetti in .ralph/next.md"
                    f" questa riga:\n\n{prompt}\n",
                    encoding="utf8",
                )
                stop("rosso", "ralph: scripts/check --linux failed on main")
            NEXT.write_text(after + "\n", encoding="utf8")
            prompt = after
        if prompt.startswith("STOP"):
            # A STOP left from before the launch is no news to the user.
            print_questions(stop_kind(prompt))
            if number > 1:
                notify(stop_kind(prompt))
            sys.exit(f"ralph: {prompt}")
        if not wait_for_quota(args.weekly_limit or args.limit, five_hour_limit(prompt, args.limit)):
            stop("settimanale", "ralph: the weekly window is full")
        NEXT.unlink()
        print(f"ralph: session {number} of {args.max}: {prompt.splitlines()[0]}", flush=True)
        since = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
        DONE.unlink(missing_ok=True)
        ok, limited = session(prompt, number, model_for(prompt, args.model, args.strong_model, box_text(prompt)))
        if DONE.exists():
            following = NEXT.read_text(encoding="utf8") if NEXT.exists() else ""
            notify("casella", boxes_done(DONE.read_text(encoding="utf8"), following))
        # A merge into main, not a commit on a branch, closes a point.
        for pull in merged_since(since):
            notify("merge", f"PR #{pull} fusa su main")
        if limited and not NEXT.exists():
            # Cut off by the plan, not failed: the same prompt runs again after the
            # reset, and its status.py shows a branch the session left half done.
            NEXT.write_text(prompt + "\n", encoding="utf8")
            print("ralph: the session hit the usage limit, its prompt runs again", flush=True)
            continue
        if not ok:
            # A STOP the session wrote says more than this one.
            if not NEXT.exists():
                NEXT.write_text(
                    f"STOP: the session failed; its prompt was\n\n{prompt}\n", encoding="utf8"
                )
                stop("fallita", "ralph: the session failed, see its log")
            written = NEXT.read_text(encoding="utf8")
            kind = stop_kind(written) if written.startswith("STOP") else "fallita"
            stop(kind, "ralph: the session failed, see its log")
        if not NEXT.exists():
            stop("fallita", "ralph: the session wrote no .ralph/next.md")
    prompt = NEXT.read_text(encoding="utf8").strip() if NEXT.exists() else ""
    # A phase end runs on the next launch: no news for the user yet.
    if prompt.startswith("STOP") and phase_end(prompt) is None:
        stop(stop_kind(prompt), f"ralph: {prompt}")
    print(f"ralph: {args.max} sessions done")
    notify("max")


if __name__ == "__main__":
    main()
