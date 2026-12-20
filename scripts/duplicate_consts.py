"""Fail when the same constant is defined in two files.

Usage: python -I scripts/duplicate_consts.py

A `const NAME: Type = value;` (on one line) of crates/*/src or xtask/src
with the same name and value as one in another file is a copy: the phase 6
review found MAX_ROW in 5 places and the ODF namespaces in 3 (R3). The
constant goes in one module and the others use it. A pair that only looks
the same (two estimates of different structures that happen to agree) goes
in ALLOWED, with the reason.
"""
import re
import sys
from collections import defaultdict
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
CONST = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?const\s+([A-Z][A-Z0-9_]*)\s*:\s*[^=]+=\s*(.+);\s*$")

# Constant names whose copies are meant to be independent.
ALLOWED = {
    # The Memory Budget estimates and overheads of each structure: equal by
    # chance, tuned one by one (spec §10.1).
    "ENTRY_ESTIMATE", "ENTRY_OVERHEAD", "SHEET_ESTIMATE", "MASTER_ESTIMATE",
    "RANGE_ESTIMATE", "CACHE_ENTRY_OVERHEAD",
    # The associated constants that IntoZval and FromZval of ext-php-rs
    # require of each type, without a default.
    "NULLABLE", "TYPE",
}


def main():
    found = defaultdict(set)
    roots = list((REPO / "crates").glob("*/src")) + [REPO / "xtask/src"]
    for root in roots:
        for path in root.rglob("*.rs"):
            for line in path.read_text(encoding="utf-8").splitlines():
                match = CONST.match(line)
                if match and match.group(1) not in ALLOWED:
                    found[match.groups()].add(path.relative_to(REPO).as_posix())
    copies = sorted((key, paths) for key, paths in found.items() if len(paths) > 1)
    for (name, value), paths in copies:
        print(f"{name} = {value}: {', '.join(sorted(paths))}")
    if copies:
        sys.exit("the same constant in several files: keep one and use it")


if __name__ == "__main__":
    main()
