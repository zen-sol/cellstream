"""Writes by hand the sources of the fixtures `indent`, `indent-limits` and
`indent-ods` (#827 11.3b) and `script-ods` (#827 11.9a): one form of indent,
of diagonal lines or of text position per row, in the Style of the Cell in
column A, which says the form. Excel opens them and saves them again: what it
keeps decides how the Readers read them.

Usage: python -I scripts/indent_probes.py DIRECTORY
"""

import sys
import zipfile
from pathlib import Path
from xml.sax.saxutils import escape

HEAD = '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
MAIN = "http://schemas.openxmlformats.org/spreadsheetml/2006/main"
PACKAGE = "http://schemas.openxmlformats.org/package/2006"
OFFICE = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
TYPES = "application/vnd.openxmlformats-officedocument.spreadsheetml"
ODF = "urn:oasis:names:tc:opendocument:xmlns"
MIME = "application/vnd.oasis.opendocument.spreadsheet"

ALIGNMENTS = ("general", "left", "center", "right", "fill", "justify", "centerContinuous", "distributed")
XLSX = {f"{align} 2": f'<alignment horizontal="{align}" indent="2"/>' for align in ALIGNMENTS}
XLSX |= {f"left {level}": f'<alignment horizontal="left" indent="{level}"/>' for level in (1, 15, 16, 250)}
XLSX["left 2, 45 degrees"] = '<alignment horizontal="left" indent="2" textRotation="45"/>'
LIMITS = {level: f'<alignment horizontal="left" indent="{level}"/>' for level in ("251", "255", "256", "-1", "big", "1.5")}

LINE = '<diagonal style="{}"><color rgb="FFFF0000"/></diagonal>'
UP, DOWN = 'diagonalUp="1"', 'diagonalDown="1"'
DIAGONALS = {
    "up": (UP, LINE.format("medium")),
    "down": (DOWN, LINE.format("thin")),
    "both": (f"{UP} {DOWN}", LINE.format("double")),
    "no direction": ("", LINE.format("medium")),
    "no line": (UP, "<diagonal/>"),
    "automatic colour": (UP, '<diagonal style="hair"/>'),
}

FIX = 'style:text-align-source="fix"'


def margins(attributes, cell=FIX):
    return f"<style:table-cell-properties {cell}/><style:paragraph-properties {attributes}/>"


START, END = 'fo:text-align="start"', 'fo:text-align="end"'
ODS = {
    f"start {margin}": margins(f'{START} fo:margin-left="{margin}"')
    for margin in ("0.17cm", "0.18cm", "0.529cm", "0.53cm", "20pt", "100cm", "-0.1cm", "-1cm", "5%", "0%")
}
ODS |= {
    "start, right margin": margins(f'{START} fo:margin-right="0.706cm"'),
    "start, both margins": margins(f'{START} fo:margin-left="0.353cm" fo:margin-right="0.706cm"'),
    "end, left margin": margins(f'{END} fo:margin-left="0.706cm"'),
    "end, right margin": margins(f'{END} fo:margin-right="0.706cm"'),
    "end, both margins": margins(f'{END} fo:margin-left="0.353cm" fo:margin-right="0.706cm"'),
    "no alignment": margins('fo:margin-left="0.706cm"', ""),
    "center": margins('fo:text-align="center" fo:margin-left="0.706cm"'),
    "justify": margins('fo:text-align="justify" fo:margin-left="0.706cm"'),
    "fill": margins(f'{START} fo:margin-left="0.706cm"', f'{FIX} style:repeat-content="true"'),
}
BL, TL = "style:diagonal-bl-tr", "style:diagonal-tl-br"
ODS |= {
    label: f"<style:table-cell-properties {attributes}/>"
    for label, attributes in {
        "bl-tr": f'{BL}="0.74pt solid #FF0000"',
        "tl-br": f'{TL}="2pt solid #FF0000"',
        "two lines": f'{BL}="0.74pt solid #FF0000" {TL}="2.49pt double #0000FF"',
        "bl-tr none": f'{BL}="none" {TL}="0.74pt solid #FF0000"',
    }.items()
}
TEXT_POSITIONS = {
    f"position [{position}]": f'<style:text-properties style:text-position="{position}"/>'
    for position in (
        "super", "sub", "super 58%", "sub 58%", "33%", "-33%", "33% 58%", "-33% 58%", "0.4% 100%", "150%",
        " super  58%", "0%", "0% 100%", "-0%", "", "33", "big",
    )
}  # fmt: skip


def save(path, parts):
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for name, text in parts.items():
            z.writestr(name, text, zipfile.ZIP_STORED if name == "mimetype" else None)


def xlsx(path, alignments, diagonals):
    borders = "".join(f"<border {flags}><left/><right/><top/><bottom/>{line}</border>" for flags, line in diagonals.values())
    xfs = [f'<xf applyAlignment="1">{alignment}</xf>' for alignment in alignments.values()]
    xfs += [f'<xf borderId="{at}" applyBorder="1"/>' for at in range(1, len(diagonals) + 1)]
    rows = "".join(
        f'<row r="{at}"><c r="A{at}" s="{at}" t="inlineStr"><is><t>{escape(label)}</t></is></c></row>'
        for at, label in enumerate([*alignments, *diagonals], 1)
    )
    relationship = '<Relationship Id="{0}" Type="' + OFFICE + '/{1}" Target="{2}"/>'
    relationships = f'{HEAD}<Relationships xmlns="{PACKAGE}/relationships">{{}}</Relationships>'
    save(path, {
        "[Content_Types].xml": f'{HEAD}<Types xmlns="{PACKAGE}/content-types">'
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        f'<Override PartName="/xl/workbook.xml" ContentType="{TYPES}.sheet.main+xml"/>'
        f'<Override PartName="/xl/worksheets/sheet1.xml" ContentType="{TYPES}.worksheet+xml"/>'
        f'<Override PartName="/xl/styles.xml" ContentType="{TYPES}.styles+xml"/></Types>',
        "_rels/.rels": relationships.format(relationship.format("r1", "officeDocument", "xl/workbook.xml")),
        "xl/workbook.xml": f'{HEAD}<workbook xmlns="{MAIN}" xmlns:r="{OFFICE}"><sheets><sheet name="probes" sheetId="1" r:id="r1"/></sheets></workbook>',
        "xl/_rels/workbook.xml.rels": relationships.format(
            relationship.format("r1", "worksheet", "worksheets/sheet1.xml") + relationship.format("r2", "styles", "styles.xml")
        ),
        "xl/worksheets/sheet1.xml": f'{HEAD}<worksheet xmlns="{MAIN}"><sheetData>{rows}</sheetData></worksheet>',
        "xl/styles.xml": f'{HEAD}<styleSheet xmlns="{MAIN}"><fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts>'
        '<fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>'
        f'<borders count="{len(diagonals) + 1}"><border/>{borders}</borders><cellStyleXfs count="1"><xf/></cellStyleXfs>'
        f'<cellXfs count="{len(xfs) + 1}"><xf/>{"".join(xfs)}</cellXfs>'
        '<cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>',
    })  # fmt: skip


def ods(path, forms):
    styles = "".join(f'<style:style style:name="p{at}" style:family="table-cell">{form}</style:style>' for at, form in enumerate(forms.values()))
    rows = "".join(
        f'<table:table-row><table:table-cell table:style-name="p{at}" office:value-type="string"><text:p>{escape(label)}</text:p></table:table-cell></table:table-row>'
        for at, label in enumerate(forms)
    )
    names = " ".join(f'xmlns:{name}="{ODF}:{name}:1.0"' for name in ("office", "table", "text", "style"))
    save(path, {
        "mimetype": MIME,
        "META-INF/manifest.xml": f'{HEAD}<manifest:manifest xmlns:manifest="{ODF}:manifest:1.0" manifest:version="1.4">'
        f'<manifest:file-entry manifest:full-path="/" manifest:version="1.4" manifest:media-type="{MIME}"/>'
        '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>',
        "content.xml": f'{HEAD}<office:document-content {names} xmlns:fo="{ODF}:xsl-fo-compatible:1.0" office:version="1.4">'
        f"<office:automatic-styles>{styles}</office:automatic-styles><office:body><office:spreadsheet>"
        f'<table:table table:name="probes"><table:table-column/>{rows}</table:table></office:spreadsheet></office:body></office:document-content>',
    })  # fmt: skip


if __name__ == "__main__":
    directory = Path(sys.argv[1])
    xlsx(directory / "indent.xlsx", XLSX, DIAGONALS)
    xlsx(directory / "indent-limits.xlsx", LIMITS, {})
    ods(directory / "indent-ods.ods", ODS)
    ods(directory / "script-ods.ods", TEXT_POSITIONS)
