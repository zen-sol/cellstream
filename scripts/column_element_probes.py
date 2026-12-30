"""Writes by hand the sources of the fixtures `column-elements*` (#889 12.8b):
one form of `<cols>` per Sheet, named after it, and the forms that Excel may
refuse in a file each, in DIRECTORY/alone. Excel opens them and gives each
Sheet another default width: what the Editor writes must read the same.

Usage: python -I scripts/column_element_probes.py DIRECTORY
"""

import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from default_width_probes import xlsx_parts  # noqa: E402
from indent_probes import save  # noqa: E402


def col(first, last, attributes=""):
    return f'<col min="{first}" max="{last}" {attributes}/>'


OWN = 'customWidth="1"'
FORMS = {
    # 64 px and 75 px, without and with `customWidth`, hidden, `bestFit`.
    "mixed": col(1, 1, 'width="9.140625" style="1"')
    + col(2, 2, 'width="10.7109375" style="1"')
    + col(3, 3, f'width="10.7109375" {OWN}')
    + col(4, 4, f'width="9.140625" {OWN}')
    + col(5, 5, 'width="9.140625" hidden="1"')
    + col(6, 6, 'width="12.7109375" bestFit="1"')
    + col(7, 7, 'width="12.7109375"'),
    "no width": col(2, 2) + col(3, 3, 'style="1"') + col(4, 4, 'outlineLevel="1"'),
    "group": col(2, 6, f'width="10.7109375" {OWN} style="1" outlineLevel="1"'),
    "hidden": col(2, 2, f'width="0" hidden="1" {OWN} style="1" outlineLevel="1"'),
    "out of order": col(4, 4, f'width="10.7109375" {OWN}') + col(2, 2, f'width="5.7109375" {OWN}'),
    "two cols": col(2, 2, f'width="10.7109375" {OWN}') + "</cols><cols>" + col(4, 4, f'width="10.7109375" {OWN}'),
}
ALONE = {
    "empty": "",
    "overlap": col(1, 3, f'width="10.7109375" {OWN}') + col(2, 2, f'width="5.7109375" {OWN}'),
    "overlap without a width": col(1, 3, 'style="1"') + col(2, 2, f'width="5.7109375" {OWN}'),
}


def write(path, forms):
    parts = xlsx_parts(dict.fromkeys(forms, ""))
    for at, form in enumerate(forms.values(), 1):
        name = f"xl/worksheets/sheet{at}.xml"
        parts[name] = re.sub("<cols>.*</cols>", f"<cols>{form}</cols>", parts[name])
    # The Style 1 of the columns: the Number Format 0.00.
    styles = "xl/styles.xml"
    parts[styles] = parts[styles].replace(
        '<cellXfs count="1"><xf/>', '<cellXfs count="2"><xf/><xf numFmtId="2" applyNumberFormat="1"/>'
    )
    save(path, parts)


if __name__ == "__main__":
    directory = Path(sys.argv[1])
    write(directory / "column-elements.xlsx", FORMS)
    (directory / "alone").mkdir()
    for name, form in ALONE.items():
        write(directory / "alone" / f"{name}.xlsx", {name: form})
