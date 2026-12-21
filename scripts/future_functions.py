"""Compare the future functions of the latest [MS-XLSX] with the Core's table.

    python scripts/future_functions.py

Downloads the newest revision of [MS-XLSX] (as scripts/fetch_specs.py does,
without touching .specs/), takes the table of section 2.2.3 and compares it
with `FUTURE` in crates/cellstream/src/formula/functions.rs. Prints the
functions the specification has more or less than the Core and exits 1 if
there are any: then `python scripts/fetch_specs.py --refresh MS-XLSX` and
`python -I scripts/generate.py` bring the table up to date. A step of the
checklist of every release (spec §13).
"""

import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from fetch_specs import docx_text, fetch, latest_ms_docx  # noqa: E402
from formula_functions import future_table  # noqa: E402

CORE = Path(__file__).resolve().parent.parent / "crates/cellstream/src/formula/functions.rs"
PREFIXES = {"XlfnXlws": "_xlfn._xlws.", "Xlfn": "_xlfn.", "None": ""}


def differences(spec_text, core_rs):
    """The functions only in the specification and those only in the Core."""
    spec = set(future_table(spec_text))
    core = {
        PREFIXES[prefix] + name
        for name, prefix in re.findall(r'\("([^"]+)", FunctionPrefix::(\w+)\)', core_rs)
    }
    return sorted(spec - core), sorted(core - spec)


def main():
    revision, url = latest_ms_docx("MS-XLSX")
    print(f"[MS-XLSX] revision {revision}, {url}")
    extra, missing = differences(docx_text(fetch(url)), CORE.read_text(encoding="utf8"))
    for name in extra:
        print(f"+ {name} (in [MS-XLSX], not in the Core)")
    for name in missing:
        print(f"- {name} (in the Core, not in [MS-XLSX])")
    if extra or missing:
        sys.exit(1)
    print("the Core has the future functions of [MS-XLSX] 2.2.3")


if __name__ == "__main__":
    main()
