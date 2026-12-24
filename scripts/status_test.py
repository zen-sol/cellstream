"""Checks what scripts/status.py prints of the comments, the boxes and the queue."""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from status import group, handoffs, open_boxes, waiting  # noqa: E402

COMMENTS = [
    {"body": "**8.17h rivista**\n\nR59-R65", "createdAt": "1"},
    {"body": "**8.17h R59 fatta**\n\nPR #667", "createdAt": "2"},
    {"body": "Vedi **8.17h rivista**", "createdAt": "3"},
    {"body": "**8.17h rivista** (seguito)", "createdAt": "4"},
]

assert [c["createdAt"] for c in handoffs(COMMENTS, "8.17h rivista")] == ["1", "4"]
assert [c["createdAt"] for c in handoffs(COMMENTS, "8.17h R59")] == ["2"]
assert [c["createdAt"] for c in handoffs(COMMENTS, "8.17h R59 fatta")] == ["2"]
assert [c["createdAt"] for c in handoffs(COMMENTS, "8.17h")] == []  # not a box name
BOXES = [
    {"body": "**10.9 R5 fatta**", "createdAt": "1"},
    {"body": "**10.9 R5, seguito fatto**", "createdAt": "2"},
    {"body": "**10.9 R50 fatta**", "createdAt": "3"},
]
assert [c["createdAt"] for c in handoffs(BOXES, "10.9 R5")] == ["1", "2"]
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
BODY = """- [x] **8.17h Review**
  - [x] **8.17h R59** fatta
- [ ] **8.18 Chiusura**: code review
  - [x] **8.18 R1** fatta
  - [ ] **8.18 R25** proposta 0
"""

assert group("gruppo/8.18", BODY)
assert group("gruppo/8.18-2", BODY)  # the second PR of the group
assert not group("gruppo/8.17h", BODY)  # every box of the group is ticked
assert not group("gruppo/8.1", BODY)
assert not group("gruppo/8.18-r11", BODY)  # a side branch
assert not group("8.18", BODY)
LONG = """- [ ] **24.19 Correzioni**
  - [x] **24.19 R4** fatta
  - [ ] **24.19 R5** due parole
  - [ ] **24.19 R6** più di venti caratteri
- [ ] **24.21a CI**
  Decisione dell'utente
"""
assert open_boxes(LONG, 30) == [
    "- [ ] **24.19 Correzioni**",
    "- [ ] **24.19 R5** due parole",
    '- [ ] **24.19 R6** più di vent [… cut: --box "24.19 R6"]',
    '- [ ] **24.21a CI** [… cut: --box "24.21a"]',
]
print("ok")
