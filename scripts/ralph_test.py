"""Checks when scripts/ralph.py waits for the plan's usage to reset, its
lock, and the notifications it would send."""

import json
import os
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ralph import (  # noqa: E402
    boxes_done,
    cap_memory,
    first_box,
    five_hour_limit,
    git_bash,
    lock,
    merged_into_main,
    model_for,
    notification,
    phase_end,
    status_lines,
    stop_kind,
    wait_until,
    weekly_full,
)


def info(five_hour, seven_day, status="allowed"):
    return {
        "status": status,
        "resetsAt": 300,
        "unifiedWindows": {
            "five_hour": {"utilization": five_hour, "resetsAt": 100},
            "seven_day": {"utilization": seven_day, "resetsAt": 200},
        },
    }


# The 5-hour window waits for its reset; the weekly one ends the loop.
assert wait_until(info(0.87, 0.62), 0.9) is None
assert wait_until(info(0.9, 0.62), 0.9) == 100
assert wait_until(info(0.5, 0.95), 0.9) is None
assert wait_until(info(0.5, 0.5, "rejected"), 0.9) == 300
assert wait_until({"status": "allowed"}, 0.9) is None
assert not weekly_full(info(0.95, 0.62), 0.9)
assert weekly_full(info(0.5, 0.9), 0.9)
assert not weekly_full({"status": "allowed"}, 0.9)

# A code review or a retro starts with a quarter of the window to spare.
assert five_hour_limit("/mattpocock-skills:code-review Code review della Fase 9", 0.9) == 0.65
assert five_hour_limit("/mattpocock-skills:retro Retrospettiva della Fase 9", 0.9) == 0.65
assert five_hour_limit("/mattpocock-skills:tdd #523 8.18 R21. retrospettiva, code-review", 0.9) == 0.9

# The bash of the installation of git, from cmd/ or ucrt64/bin/; None without it.
with tempfile.TemporaryDirectory() as directory:
    bash = os.path.join(directory, "Git", "bin", "bash.exe")
    gits = [
        os.path.join(directory, "Git", "cmd", "git.exe"),
        os.path.join(directory, "Git", "ucrt64", "bin", "git.exe"),
    ]
    assert [git_bash(git) for git in gits] == [None, None]
    os.makedirs(os.path.dirname(bash))
    open(bash, "w").close()
    assert [git_bash(git) for git in gits] == [bash, bash]

# A second loop does not get the lock while the first holds it.
with tempfile.TemporaryDirectory() as directory:
    path = os.path.join(directory, "ralph.lock")
    first = lock(path)
    assert first is not None
    assert lock(path) is None
    first.close()
    again = lock(path)
    assert again is not None
    again.close()

assert stop_kind("STOP domanda: R10, quale nome?") == "domanda"
assert stop_kind("STOP fine fase: i prompt di docs/chiusura.md") == "fine fase"
assert stop_kind("STOP rosso: fmt") == "rosso"
# The strong model judges and designs; without one, every session has the same.
assert model_for("/mattpocock-skills:tdd #792 10.6a", "m", "s") == "m"
assert model_for("/mattpocock-skills:code-review Fase 10", "m", "s") == "s"
assert model_for("(modello forte) Pre-volo della Fase 10", "m", "s") == "s"
assert model_for("/mattpocock-skills:retro Fase 10", "m", None) == "m"
# Only the box of the session counts, from its issue or beside it in the
# prompt: the context that follows names other boxes.
later = " (`StyleId`, #55): dopo, 11.8b (modello forte)"
assert model_for("/x:tdd #827 11.4e" + later, "m", "s") == "m"
assert model_for("/x:tdd #827 11.4e" + later, "m", "s", "- [ ] **11.4e** (#55)") == "m"
assert model_for("/x:tdd #827 11.8c. Le risposte", "m", "s", "**11.8c xls** (modello forte)") == "s"
assert model_for("/x:tdd #827 11.9b (modello forte) (Rich Text): testo", "m", "s") == "s"
assert model_for("/x:tdd (modello forte) #827: la prima casella", "m", "s") == "s"
assert first_box("/x:tdd #827 11.4e" + later) == ("827", "11.4e")
assert first_box("/x:tdd (modello forte) #827: la prima casella") is None
assert stop_kind("STOP retro: le proposte") == "retro"
assert stop_kind("STOP: the session failed") == "domanda"

assert notification("domanda", "topic-x", "https://claude.ai/code/s") == {
    "topic": "topic-x",
    "title": "Ciclo automatico",
    "message": "Il ciclo si è fermato: serve una risposta",
    "tags": ["question"],
    "priority": 3,
    "actions": [{"action": "view", "label": "Apri la sessione", "url": "https://claude.ai/code/s"}],
}
assert "actions" not in notification("max", "topic-x", None)
for kind, tag in [
    ("fine fase", "checkered_flag"),
    ("rosso", "rotating_light"),
    ("retro", "tada"),
    ("fallita", "rotating_light"),
    ("max", "pause_button"),
    ("settimanale", "pause_button"),
    ("merge", "white_check_mark"),
]:
    body = notification(kind, "t", None)
    assert body["tags"] == [tag], kind
    json.dumps(body, ensure_ascii=True).encode("ascii")
assert notification("merge", "t", None, "PR #7 fusa su main")["message"] == "PR #7 fusa su main"
# The last usage seen is a line of every notification; none seen, no line.
assert (
    notification("merge", "t", None, "PR #7 fusa su main", info(0.42, 0.07))["message"]
    == "PR #7 fusa su main\nUso: sessione 42%, settimana 7%"
)
assert notification("pausa", "t", None, None, {})["message"] == (
    "Il ciclo è in pausa fino al reset della sessione"
)
assert notification("pausa", "t", None)["tags"] == ["hourglass_flowing_sand"]
# A box done makes no sound; the next one is the one of the next prompt.
assert notification("casella", "t", None, "x")["priority"] == 2
following = "/mattpocock-skills:tdd #757 24.19 R6. Contesto di #792 10.1"
assert boxes_done("24.19 R5\n", following) == "24.19 R5 fatta, segue 24.19 R6"
assert boxes_done("10.1h\n10.1\n", "#757 24.21a, poi il resto") == "10.1h, 10.1 fatte, segue 24.21a"
assert boxes_done("24.19 R5\n", "STOP domanda: #757 24.19 R6") == "24.19 R5 fatta"
assert boxes_done("", following) is None
# Only a merge into main during the session counts: not a PR closed unmerged,
# merged before, or merged into another branch.
since = "2026-12-16T01:00:00Z"
pulls = [
    {"number": 9, "base": {"ref": "main"}, "merged_at": "2026-12-16T01:20:00Z"},
    {"number": 8, "base": {"ref": "main"}, "merged_at": None},
    {"number": 7, "base": {"ref": "main"}, "merged_at": "2026-12-16T00:59:59Z"},
    {"number": 6, "base": {"ref": "gruppo/8.18"}, "merged_at": "2026-12-16T01:10:00Z"},
    {"number": 5, "base": {"ref": "main"}, "merged_at": "2026-12-16T01:00:00Z"},
]
assert merged_into_main(pulls, since) == [5, 9]
# A phase end names the session that follows the check on Linux; with no
# skill after it, it asks the user as before.
review = "/mattpocock-skills:code-review Code review della Fase 9 (xlsx), issue #600, 9.9."
assert phase_end(f"STOP fine fase: {review}") == review
assert phase_end(f"STOP fine fase:   {review}\n") == review
assert phase_end("STOP fine fase: i prompt di docs/chiusura.md") is None
assert phase_end(f"STOP retro: {review}") is None
assert phase_end(review) is None
# --status: the last `ralph:` line of the log and the first line of next.md.
log = "ralph: session 1 of 5: #738 9.1\nsome output\nralph: usage five_hour 91%, waiting until 19:01\n"
assert status_lines(True, log, "/x:tdd #738 9.2. ctx\nmore\n", "five_hour 91%") == [
    "loop: running",
    "last: ralph: usage five_hour 91%, waiting until 19:01",
    "next: /x:tdd #738 9.2. ctx",
    "usage: five_hour 91%",
]
assert status_lines(False, "", "", "")[:3] == [
    "loop: not running",
    "last: (no ralph: line in .ralph/ralph.log)",
    "next: (no .ralph/next.md)",
]
# The cap holds for a child of the capped process, and lets a smaller one be.
if os.name == "nt":
    grandchild = "import sys; bytearray(int(sys.argv[1]) << 20)"
    child = (
        "import subprocess, sys; input(); print([subprocess.run([sys.executable, '-c',"
        f" {grandchild!r}, size], stderr=subprocess.DEVNULL).returncode for size in ('50', '600')])"
    )
    process = subprocess.Popen(
        [sys.executable, "-c", child], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
    )
    cap_memory(process, 300 << 20)
    assert process.communicate("\n")[0].strip() == "[0, 1]"
print("ok")
