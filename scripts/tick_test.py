"""Checks which line of a tracking issue scripts/tick.py ticks."""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from tick import box_pattern, commit_link, done_mark  # noqa: E402

BODY = """- [x] **7.15 Verifica di #460**
- [ ] **7.16 Fine fase**: check --linux e code review
  - [x] **7.16 R1** P2, P12: lo stato del Writer prima degli argomenti
  - [ ] **7.16 R10** solo spec
- [ ] **7.4a `Reader`**
"""

for subpart, line in [
    ("7.16", "- [ ] **7.16 Fine fase**: check --linux e code review"),
    ("7.16 R1", "  - [x] **7.16 R1** P2, P12: lo stato del Writer prima degli argomenti"),
    ("7.16 R10", "  - [ ] **7.16 R10** solo spec"),
    ("7.4a", "- [ ] **7.4a `Reader`**"),
]:
    found = [m.group(0) for m in box_pattern(subpart).finditer(BODY)]
    assert found == [line], (subpart, found)
assert not box_pattern("7.4").search(BODY)
assert not "**7.16 R1 fatta** (PR #505)".startswith(done_mark("7.16"))
URL = "https://github.com/zen-sol/cellstream"
SHA = "455b8aa0c1d2e3f4a5b6c7d8e9f0a1b2c3d4e5f6"
assert commit_link(URL, SHA) == f" ([455b8aa]({URL}/commit/{SHA}))"
print("ok")
