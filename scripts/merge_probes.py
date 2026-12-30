"""Writes by hand the sources of the fixtures `merge-values*` (#889 12.8c): two
Cells with a Value and their sum, without a merge and with one that covers the
second, and merges to split; the forms of `<mergeCells>` that Excel may refuse
in a file each, in DIRECTORY/alone.

Usage: python -I scripts/merge_probes.py DIRECTORY
"""

import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from default_width_probes import xlsx_parts  # noqa: E402
from indent_probes import save  # noqa: E402

VALUES = (
    '<row r="1"><c r="A1"><f>SUM(D1:D2)</f></c><c r="D1"><v>1</v></c></row>'
    '<row r="2"><c r="D2"><v>2</v></c></row>'
)


def merges(*ranges, count=None):
    count = "" if count is None else f' count="{count}"'
    return f"<mergeCells{count}>" + "".join(f'<mergeCell ref="{r}"/>' for r in ranges) + "</mergeCells>"


# The rows and what follows them. Excel merges D1:D2 of the first by hand, and
# unmerges B2:C2 of the last.
SHEETS = {
    "by hand": (VALUES, ""),
    "kept": (VALUES, merges("D1:D2", count=1)),
    "unmerge": ("", merges("A1:B2", "C1:D2", "F1:G2", count=3)),
}
ALONE = {
    "no count": (VALUES, merges("D1:D2", "F1:G2")),
    "wrong count": (VALUES, merges("D1:D2", "F1:G2", count=5)),
    "empty": (VALUES, merges()),
    "one cell": (VALUES, merges("D1")),
    "overlap": (VALUES, merges("D1:D2", "D2:E2")),
    "one cell in another": (VALUES, merges("F1", "F1:G2")),
}


def write(path, sheets):
    parts = xlsx_parts(dict.fromkeys(sheets, ""))
    for at, (rows, after) in enumerate(sheets.values(), 1):
        name = f"xl/worksheets/sheet{at}.xml"
        data = f"<sheetData>{rows}</sheetData>{after}"
        parts[name] = re.sub("<sheetData>.*</sheetData>", data, parts[name])
    save(path, parts)


if __name__ == "__main__":
    directory = Path(sys.argv[1])
    write(directory / "merge-values.xlsx", SHEETS)
    (directory / "alone").mkdir()
    for name, sheet in ALONE.items():
        write(directory / "alone" / f"{name}.xlsx", {name: sheet})
