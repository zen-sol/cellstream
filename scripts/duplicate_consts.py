"""Fail when the same constant is defined in two files, or a pin differs.

Usage: python -I scripts/duplicate_consts.py

A `const NAME: Type = value;` (on one line) of crates/*/src or xtask/src
with the same name and value as one in another file is a copy: the phase 6
review found MAX_ROW in 5 places and the ODF namespaces in 3 (R3). The
constant goes in one module and the others use it. A pair that only looks
the same (two estimates of different structures that happen to agree) goes
in ALLOWED, with the reason.

The versions of PINS are written in two files that cannot share them: they
must be equal.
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

# What is pinned in two files: where, and the pattern that finds it there.
PINS = {
    "nightly": {
        "rust-toolchain-windows": r"\A(\S+)\s*\Z",
        "fuzz/rust-toolchain.toml": r'(?m)^channel = "([^"]+)"',
    },
    "Composer version": {
        ".github/workflows/build.yml": r"getcomposer\.org/download/([\d.]+)/composer\.phar",
        "scripts/windows-php.ps1": r"\$composer = @\{[^}]*\bVersion\s*=\s*'([^']+)'",
    },
    "Composer SHA256": {
        ".github/workflows/build.yml": r"\b([0-9a-f]{64})  /usr/local/bin/composer\b",
        "scripts/windows-php.ps1": r"\$composer = @\{[^}]*\bSha\s*=\s*'([^']+)'",
    },
}


def different_pins(read):
    """A message for each of PINS that is not equal in its files, or not found
    in one; `read` gives the text of a path of the repo."""
    messages = []
    for what, places in PINS.items():
        found = {path: re.search(pattern, read(path)) for path, pattern in places.items()}
        if None in found.values() or len({match.group(1) for match in found.values()}) > 1:
            where = (f"{m.group(1)} in {path}" if m else f"not found in {path}" for path, m in found.items())
            messages.append(f"{what}: {', '.join(where)}")
    return messages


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
    pins = different_pins(lambda path: (REPO / path).read_text(encoding="utf-8"))
    for message in pins:
        print(message)
    if copies:
        sys.exit("the same constant in several files: keep one and use it")
    if pins:
        sys.exit("a version pinned in two files differs: move both")


if __name__ == "__main__":
    main()
