"""Checks which comments `scripts/status.py ISSUE --handoff TITLE` prints."""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from status import handoffs, waiting  # noqa: E402

COMMENTS = [
    {"body": "**8.17h rivista**\n\nR59-R65", "createdAt": "1"},
    {"body": "**8.17h R59 fatta**\n\nPR #667", "createdAt": "2"},
    {"body": "Vedi **8.17h rivista**", "createdAt": "3"},
    {"body": "**8.17h rivista** (seguito)", "createdAt": "4"},
]

assert [c["createdAt"] for c in handoffs(COMMENTS, "8.17h rivista")] == ["1", "4"]
assert [c["createdAt"] for c in handoffs(COMMENTS, "8.17h R59")] == []
assert [c["createdAt"] for c in handoffs(COMMENTS, "8.17h R59 fatta")] == ["2"]
QUESTIONS = """## 8.18 R11
Domanda: `--delete` o `--delete-after`?
Branch: `gruppo/8.18-r11`
Risposta:

## 8.18 R17
Domanda: le costanti senza `_`?
Branch: nessuno
Risposta: la prima
"""

assert waiting(QUESTIONS) == {"gruppo/8.18-r11"}
assert waiting("") == set()
print("ok")
