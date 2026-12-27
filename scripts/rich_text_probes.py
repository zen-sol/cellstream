"""Writes the xlsx whose Rich Texts Excel does not write itself.

For the fixture `rich-text-written` (#827 11.9c): one form of the runs per
row, the same string in A, B and C with the three fonts of FONTS, and its name
in D. `make-fixtures.ps1 -Only rich-text` opens it in Excel and saves what
Excel reads in it. Only the parts Excel needs, no library (ADR 0001).

    python -I scripts/rich_text_probes.py FOLDER
"""

import sys
import zipfile
from pathlib import Path

MAIN = "http://schemas.openxmlformats.org/spreadsheetml/2006/main"
OFFICE = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
PACKAGE = "http://schemas.openxmlformats.org/package/2006"
TYPE = "application/vnd.openxmlformats-officedocument.spreadsheetml"

# The Normal font, which gives a run the name and the size it does not say.
FONTS = [
    '<sz val="11"/><color theme="1"/><name val="Calibri"/>',
    '<b/><strike/><u/><sz val="20"/><color rgb="FFFF0000"/><name val="Arial"/>',
    '<i/><vertAlign val="superscript"/><sz val="16"/><name val="Courier New"/>',
]
GREEN = '<b/><sz val="14"/><color rgb="FF00FF00"/><rFont val="Verdana"/>'


def run(text: str, font: str | None = None) -> str:
    font = "" if font is None else f"<rPr>{font}</rPr>"
    return f"<r>{font}<t>{text}</t></r>"


CASES = [
    ("no rPr after a font", run("ab", GREEN) + run("cd")),
    ("only bold, only italic", run("ab", "<b/>") + run("cd", "<i/>")),
    ("empty rPr", run("ab", "") + run("cd", "")),
    ("no rPr, then only bold", run("ab") + run("cd", "<b/>")),
    (
        "automatic colours",
        run("ab", '<sz val="20"/><color auto="1"/><rFont val="Arial"/>')
        + run("cd", '<sz val="20"/><color indexed="64"/><rFont val="Arial"/>'),
    ),
    (
        "no size, no name",
        run("ab", '<color rgb="FF00FF00"/><rFont val="Verdana"/>')
        + run("cd", '<sz val="9"/><color rgb="FF00FF00"/>'),
    ),
    (
        "none and baseline",
        run("ab", f'<u val="none"/><vertAlign val="baseline"/>{GREEN}')
        + run("cd", f"<u/>{GREEN}"),
    ),
    ("one run", run("abcd", GREEN)),
    ("t, then r", f"<t>ab</t>{run('cd', GREEN)}"),
    ("an escape in two runs", run("_x00", GREEN) + run("41_", "<i/>")),
    ("two runs alike", run("ab", GREEN) + run("cd", GREEN)),
    ("an empty last run", run("abcd") + run("", GREEN)),
]

# A run without text, in its three forms: Excel refuses the file unless the run
# is the last. One file each, so that a refused one hides nothing else.
EMPTY = [f"<r><rPr>{GREEN}</rPr>{t}</r>" for t in ("", "<t></t>", "<t/>")]


def sheet(cases: list[tuple[str, str]]) -> str:
    rows = []
    for row, (name, _) in enumerate(cases, 1):
        cells = "".join(
            f'<c r="{column}{row}" s="{style}" t="s"><v>{row - 1}</v></c>'
            for style, column in enumerate("ABC")
        )
        name = f'<c r="D{row}" t="inlineStr"><is><t>{name}</t></is></c>'
        rows.append(f'<row r="{row}">{cells}{name}</row>')
    return f'<worksheet xmlns="{MAIN}"><sheetData>{"".join(rows)}</sheetData></worksheet>'


def styles() -> str:
    fonts = "".join(f"<font>{font}</font>" for font in FONTS)
    formats = "".join(
        f'<xf numFmtId="0" fontId="{font}" fillId="0" borderId="0" xfId="0" applyFont="1"/>'
        for font in range(len(FONTS))
    )
    return (
        f'<styleSheet xmlns="{MAIN}"><fonts count="{len(FONTS)}">{fonts}</fonts>'
        '<fills count="2"><fill><patternFill patternType="none"/></fill>'
        '<fill><patternFill patternType="gray125"/></fill></fills>'
        '<borders count="1"><border/></borders><cellStyleXfs count="1"><xf/></cellStyleXfs>'
        f'<cellXfs count="{len(FONTS)}">{formats}</cellXfs></styleSheet>'
    )


def parts(cases: list[tuple[str, str]]) -> dict[str, str]:
    strings = "".join(f"<si>{item}</si>" for _, item in cases)
    overrides = "".join(
        f'<Override PartName="/xl/{name}.xml" ContentType="{TYPE}.{kind}+xml"/>'
        for name, kind in [
            ("workbook", "sheet.main"),
            ("worksheets/sheet1", "worksheet"),
            ("styles", "styles"),
            ("sharedStrings", "sharedStrings"),
        ]
    )
    related = "".join(
        f'<Relationship Id="r{at}" Type="{OFFICE}/{kind}" Target="{target}.xml"/>'
        for at, (kind, target) in enumerate(
            [("worksheet", "worksheets/sheet1"), ("styles", "styles"), ("sharedStrings", "sharedStrings")], 1
        )
    )
    return {
        "[Content_Types].xml": f'<Types xmlns="{PACKAGE}/content-types">'
        f'<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        f'<Default Extension="xml" ContentType="application/xml"/>{overrides}</Types>',
        "_rels/.rels": f'<Relationships xmlns="{PACKAGE}/relationships"><Relationship Id="r1" '
        f'Type="{OFFICE}/officeDocument" Target="xl/workbook.xml"/></Relationships>',
        "xl/workbook.xml": f'<workbook xmlns="{MAIN}" xmlns:r="{OFFICE}"><sheets>'
        '<sheet name="runs" sheetId="1" r:id="r1"/></sheets></workbook>',
        "xl/_rels/workbook.xml.rels": f'<Relationships xmlns="{PACKAGE}/relationships">{related}</Relationships>',
        "xl/worksheets/sheet1.xml": sheet(cases),
        "xl/styles.xml": styles(),
        "xl/sharedStrings.xml": f'<sst xmlns="{MAIN}">{strings}</sst>',
    }


def save(path: Path, cases: list[tuple[str, str]]) -> None:
    with zipfile.ZipFile(path, "w") as archive:
        for name, xml in parts(cases).items():
            entry = zipfile.ZipInfo(name, (1980, 1, 1, 0, 0, 0))
            entry.compress_type = zipfile.ZIP_DEFLATED
            archive.writestr(entry, f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n{xml}')


def main() -> None:
    folder = Path(sys.argv[1])
    save(folder / "rich-text-written.xlsx", CASES)
    for at, empty in enumerate(EMPTY):
        for place, item in [("middle", run("ab") + empty + run("cd")), ("end", run("abcd") + empty)]:
            save(folder / f"empty-run-{place}-{at}.xlsx", [(place, item)])


if __name__ == "__main__":
    main()
