"""Checks which line of a tracking issue scripts/tick.py ticks."""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from tick import box_lines, box_pattern, cited_issues, commit_link, done_mark  # noqa: E402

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
GROUP = """- [ ] **10.1 Formule** (#615, #792 10.1)
  - [x] **10.1a** (#366) ([PR #794](https://github.com/zen-sol/cellstream/pull/794))

- [ ] **10.2 Date** (#435)
"""
PARAGRAPHS = "- [ ] **1.1 A**\n\n  Una decisione\n\n- [ ] **1.2 B**\n"
assert box_lines(PARAGRAPHS, box_pattern("1.1").search(PARAGRAPHS))[1:] == ["  Una decisione"]
assert len(box_lines(GROUP, box_pattern("10.1").search(GROUP))) == 2
assert cited_issues(GROUP, box_pattern("10.1").search(GROUP), "792") == ["366", "615"]
assert cited_issues(GROUP, box_pattern("10.2").search(GROUP), "792") == ["435"]
print("ok")
