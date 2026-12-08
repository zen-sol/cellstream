"""Generate the table of the function names that differ between Excel and
OpenFormula, from what Excel desktop writes when it saves a Workbook as ods.

Usage: python -I scripts/ods_function_names.py <ODF-1.4-4.txt>
       python -I scripts/ods_function_names.py --dump | --reopened | --libreoffice

Each form prints one file; `python -I scripts/generate.py` writes them all
(crates/cellstream/src/formula/ods_functions.rs and three dumps).

No public source gives this table ([MS-OODF14] does not), so it comes from
the fixture `function-names`, one call per function of [MS-XLSX] saved by
Excel in xlsx and in ods (spec §9.3, phase 6 grilling Q21): the names of the
xlsx call and of the ods call at the same Cell are paired. Each OpenFormula
name must be a function of ODF 1.4 Part 4 §6 or a `COM.MICROSOFT.` name
(Part 4 §5.7), and at most two Excel names share one, only one of them a
future function, or the script stops.

`--dump` prints, for every Formula of the fixtures `function-names` and
`formulas`, the Sheet index, the Cell, the text of the xlsx `<f>` and the
ods `table:formula`, tab separated: the oracle of the ods emitter.

`--reopened` prints, for every Formula of the ods of the fixtures
`function-names`, `formulas` and `ods-formulas`, the Sheet index, the Cell,
the `table:formula` and the text of the `<f>` Excel wrote when it opened that
ods and saved it in xlsx (`*-reopened.xlsx`): the oracle of the OpenFormula
parser (phase 6, 6.6). A backslash in a field is `\\`, a LF `\n`.
"""
import re
import sys
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path

FIXTURES = Path(__file__).resolve().parent.parent / "crates/cellstream/tests/files/excel"
WRITTEN = FIXTURES.parent / "libreoffice/written"

MAIN = "{http://schemas.openxmlformats.org/spreadsheetml/2006/main}"
TABLE = "urn:oasis:names:tc:opendocument:xmlns:table:1.0"
CALL = re.compile(r"([A-Za-z_][A-Za-z0-9._]*)\(")
# The prefixes of the future functions in xlsx ([MS-XLSX] 2.2.3).
XLSX_PREFIX = re.compile(r"^_xlfn\.(_xlws\.)?")

# User decision, 6.5: Excel writes BETA.DIST(x,α,β,cum) as
# BETADIST(x;α;β;0;1;cum), the only call whose arguments change; cellstream
# changes only the name, as LibreOffice does.
OVERRIDES = {"BETA.DIST": "COM.MICROSOFT.BETA.DIST"}


def column_index(letters):
    index = 0
    for letter in letters:
        index = index * 26 + ord(letter) - ord("A") + 1
    return index - 1


def xlsx_formulas(path):
    """{(sheet index, (row, column)): text of <f>}, for each <f> with text."""
    formulas = {}
    with zipfile.ZipFile(path) as package:
        sheets = sorted(
            (name for name in package.namelist() if re.fullmatch(r"xl/worksheets/sheet\d+\.xml", name)),
            key=lambda name: int(re.search(r"(\d+)\.xml$", name).group(1)),
        )
        for index, name in enumerate(sheets):
            root = ET.fromstring(package.read(name))
            for cell in root.iter(MAIN + "c"):
                formula = cell.find(MAIN + "f")
                if formula is None or not formula.text:
                    continue
                match = re.fullmatch(r"([A-Z]+)(\d+)", cell.get("r"))
                at = (int(match.group(2)) - 1, column_index(match.group(1)))
                formulas[(index, at)] = formula.text
    return formulas


def ods_formulas(path):
    """{(sheet index, (row, column)): table:formula}, walking the repeats."""
    formulas = {}
    with zipfile.ZipFile(path) as package:
        root = ET.fromstring(package.read("content.xml"))
    tables = list(root.iter(f"{{{TABLE}}}table"))
    for index, table in enumerate(tables):
        row = 0
        for element in table.iter():
            if element.tag != f"{{{TABLE}}}table-row":
                continue
            column = 0
            for cell in element:
                if cell.tag not in (f"{{{TABLE}}}table-cell", f"{{{TABLE}}}covered-table-cell"):
                    continue
                repeat = int(cell.get(f"{{{TABLE}}}number-columns-repeated", "1"))
                formula = cell.get(f"{{{TABLE}}}formula")
                if formula is not None:
                    formulas[(index, (row, column))] = formula
                column += repeat
            row += int(element.get(f"{{{TABLE}}}number-rows-repeated", "1"))
    return formulas


def pairs(stem):
    """The (key, xlsx, ods) triples of a fixture, in Cell order."""
    xlsx = xlsx_formulas(FIXTURES / f"{stem}.xlsx")
    ods = ods_formulas(FIXTURES / f"{stem}.ods")
    missing = sorted(set(xlsx) - set(ods))
    if missing:
        sys.exit(f"{stem}: no ods formula at {missing[:5]}")
    return [(key, xlsx[key], ods[key]) for key in sorted(xlsx)]


def part4_functions(path):
    names = set()
    for line in open(path, encoding="utf-8", errors="replace"):
        match = re.match(r"^6\.\d+\.\d+ ([A-Z][A-Z0-9.]*)\s*$", line)
        if match:
            names.add(match.group(1))
    return names


def table(part4):
    renames = {}
    future = set()
    for _, xlsx, ods in pairs("function-names"):
        excel_calls = CALL.findall(xlsx)
        ods_calls = CALL.findall(ods.removeprefix("of:="))
        if len(excel_calls) != len(ods_calls):
            sys.exit(f"the calls of {xlsx!r} and {ods!r} differ")
        for excel, open_formula in zip(excel_calls, ods_calls):
            if XLSX_PREFIX.match(excel):
                future.add(XLSX_PREFIX.sub("", excel).upper())
            excel = XLSX_PREFIX.sub("", excel).upper()
            open_formula = OVERRIDES.get(excel, open_formula).upper()
            if excel == open_formula:
                continue
            if renames.setdefault(excel, open_formula) != open_formula:
                sys.exit(f"{excel} is both {renames[excel]} and {open_formula}")
    for open_formula in renames.values():
        if open_formula not in part4 and not open_formula.startswith("COM.MICROSOFT."):
            sys.exit(f"{open_formula} is neither in ODF 1.4 Part 4 §6 nor a COM.MICROSOFT. name")
    # excel_function_name reads back such a name as its one future function.
    for open_formula in set(renames.values()):
        excel = sorted(name for name, to in renames.items() if to == open_formula)
        if len(excel) > 2 or len(excel) == 2 and len(future.intersection(excel)) != 1:
            sys.exit(f"{open_formula} is {excel}: at most two Excel names, one of them future")
    return renames


def main():
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")
    if sys.argv[1:] == ["--dump"]:
        print("# Generated by scripts/ods_function_names.py --dump. Do not edit.")
        print("# fixture, Sheet index, row, column (0-based), xlsx <f>, ods table:formula")
        for stem in ("function-names", "formulas"):
            for (sheet, (row, column)), xlsx, ods in pairs(stem):
                print(f"{stem}\t{sheet}\t{row}\t{column}\t{xlsx}\t{ods}")
        return
    if sys.argv[1:] == ["--reopened"]:
        print("# Generated by scripts/ods_function_names.py --reopened. Do not edit.")
        print("# fixture, Sheet index, row, column (0-based), ods table:formula, xlsx <f> of the ods reopened by Excel")
        for stem in ("function-names", "formulas", "ods-formulas"):
            ods = ods_formulas(FIXTURES / f"{stem}.ods")
            reopened = xlsx_formulas(FIXTURES / f"{stem}-reopened.xlsx")
            if set(ods) != set(reopened):
                sys.exit(f"{stem}: the Formulas of the ods and of the reopened xlsx are in different Cells")
            for (sheet, (row, column)), formula in sorted(ods.items()):
                fields = (formula, reopened[(sheet, (row, column))])
                ods_text, xlsx_text = (field.replace("\\", "\\\\").replace("\n", "\\n") for field in fields)
                print(f"{stem}\t{sheet}\t{row}\t{column}\t{ods_text}\t{xlsx_text}")
        return
    if sys.argv[1:] == ["--libreoffice"]:
        print("# Generated by scripts/ods_function_names.py --libreoffice. Do not edit.")
        print("# fixture, Sheet index, row, column (0-based), xlsx <f> of Excel, ods table:formula of cellstream, xlsx <f> of LibreOffice")
        for stem in ("function-names", "formulas"):
            excel = xlsx_formulas(FIXTURES / f"{stem}.xlsx")
            ours = ods_formulas(WRITTEN / f"written-{stem}.ods")
            libreoffice = xlsx_formulas(WRITTEN / f"written-{stem}.xlsx")
            # A shared formula of Excel has its text in one Cell only.
            if set(ours) != set(libreoffice) or not set(excel) <= set(ours):
                sys.exit(f"{stem}: the Formulas are in different Cells")
            for key, formula in sorted(excel.items()):
                (sheet, (row, column)) = key
                fields = (formula, ours[key], libreoffice[key])
                fields = (field.replace("\\", "\\\\").replace("\n", "\\n") for field in fields)
                print(f"{stem}\t{sheet}\t{row}\t{column}\t" + "\t".join(fields))
        return
    renames = table(part4_functions(sys.argv[1]))
    print("// Generated by scripts/ods_function_names.py from the fixture function-names. Do not edit.")
    print()
    print("/// The functions Excel writes in OpenFormula under another name (spec")
    print("/// §9.3): the Excel name, without prefix, and the OpenFormula name, sorted")
    print("/// by Excel name.")
    print("pub(super) const RENAMED: &[(&str, &str)] = &[")
    for excel in sorted(renames):
        print(f'    ("{excel}", "{renames[excel]}"),')
    print("];")


if __name__ == "__main__":
    main()
