"""Writes by hand the sources of the fixtures `default-width*` (#827 11.3d,
#175): one form of the default column width per Sheet, named after it, with
column B 64 px wide where the File Format allows both. Excel opens them and
saves them again: the width it gives to the other columns decides how the
Readers read them.

Usage: python -I scripts/default_width_probes.py DIRECTORY [BASE.xls]

BASE.xls is `base.xlsx`, a Sheet per xls form, saved by Excel: the xls forms
patch it.
"""

import struct
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from indent_probes import HEAD, MAIN, MIME, ODF, OFFICE, PACKAGE, TYPES, save  # noqa: E402
from xf_ext_probes import build, compound_file, records, workbook_stream  # noqa: E402

BASE_WIDTHS = ("0", "1", "8", "9", "10", "20", "254", "255", "-1", "8.5", "text")
DEFAULT_WIDTHS = ("0", "0.5", "1.7109375", "9.140625", "10.7109375", "16.28515625", "255.7109375", "", "text", "NaN", "INF", " 12 ")
XLSX = {"none": ""}
XLSX |= {f"base {width}": f'baseColWidth="{width}"' for width in BASE_WIDTHS}
XLSX |= {f"default {width.strip() or 'empty'}": f'defaultColWidth="{width}"' for width in DEFAULT_WIDTHS}
XLSX |= {
    f"default {width}, base 10": f'defaultColWidth="{width}" baseColWidth="10"' for width in ("9.140625", "20", "text", "NaN")
}

# The records of [MS-XLS] 2.4.89 DefColWidth and 2.4.98 DxGCol, where they go:
# with the ColInfo, or after the Cells.
DEF_COL_WIDTH, DX_GCOL, COL_INFO, BOF, SELECTION = 0x55, 0x99, 0x7D, 0x809, 0x1D


def def_width(width):
    return (DEF_COL_WIDTH, width)


def dx(width):
    return (DX_GCOL, width)


XLS = {"none": ((), ())}
XLS |= {f"def {width}": ((def_width(width),), ()) for width in (0, 1, 8, 10, 20, 255, 300)}
XLS |= {f"def 8, dx {width}": ((def_width(8),), (dx(width),)) for width in (0, 2, 109, 2340, 2742, 65462, 65535)}
XLS |= {
    "def 20, dx 2742": ((def_width(20),), (dx(2742),)),
    "dx 2742": ((), (dx(2742),)),
    "dx before the Cells": ((def_width(8), dx(2742)), ()),
    "dx before def 20": ((dx(2742), def_width(20)), ()),
    "def after the Cells": ((), (def_width(20),)),
    "two def": ((def_width(10), def_width(20)), ()),
    "two dx": ((def_width(8),), (dx(2742), dx(5120))),
}


def columns(*runs):
    """`table:table-column` elements: the width of each, or `none` or
    `hidden`, and how many columns it repeats."""
    forms = {"none": "", "hidden": ' table:visibility="collapse"'}
    return "".join(
        "<table:table-column" + forms.get(width, f' table:style-name="w{width}"') + f' table:number-columns-repeated="{count}"/>'
        for width, count in runs
    )


ODS = {
    "all": columns(("2cm", 16384)),
    "after a column": columns(("3cm", 1), ("2cm", 16383)),
    "8193 columns": columns(("2cm", 8191), ("3cm", 8193)),
    "8192 columns": columns(("2cm", 8192), ("3cm", 8192)),
    "two elements": columns(("3cm", 384), ("2cm", 8000), ("2cm", 8000)),
    "another at the end": columns(("2cm", 16383), ("3cm", 1)),
    "one column short": columns(("3cm", 1), ("2cm", 16382)),
    "past the grid": columns(("3cm", 4), ("2cm", 20000)),
    "no width at the end": columns(("2cm", 3), ("none", 16381)),
    "hidden at the end": columns(("2cm", 3), ("hidden", 16381)),
    "1024 columns": columns(("3cm", 1), ("2cm", 1023)),
}


def xlsx_parts(forms):
    count = range(1, len(forms) + 1)
    relationship = '<Relationship Id="r{0}" Type="' + OFFICE + '/{1}" Target="{2}"/>'
    relationships = f'{HEAD}<Relationships xmlns="{PACKAGE}/relationships">{{}}</Relationships>'
    parts = {
        "[Content_Types].xml": f'{HEAD}<Types xmlns="{PACKAGE}/content-types">'
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        f'<Override PartName="/xl/workbook.xml" ContentType="{TYPES}.sheet.main+xml"/>'
        f'<Override PartName="/xl/styles.xml" ContentType="{TYPES}.styles+xml"/>'
        + "".join(f'<Override PartName="/xl/worksheets/sheet{at}.xml" ContentType="{TYPES}.worksheet+xml"/>' for at in count)
        + "</Types>",
        "_rels/.rels": relationships.format(relationship.format(1, "officeDocument", "xl/workbook.xml")),
        "xl/workbook.xml": f'{HEAD}<workbook xmlns="{MAIN}" xmlns:r="{OFFICE}"><sheets>'
        + "".join(f'<sheet name="{name}" sheetId="{at}" r:id="r{at}"/>' for at, name in enumerate(forms, 1))
        + "</sheets></workbook>",
        "xl/_rels/workbook.xml.rels": relationships.format(
            "".join(relationship.format(at, "worksheet", f"worksheets/sheet{at}.xml") for at in count)
            + relationship.format(0, "styles", "styles.xml")
        ),
        "xl/styles.xml": f'{HEAD}<styleSheet xmlns="{MAIN}"><fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts>'
        '<fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>'
        '<borders count="1"><border/></borders><cellStyleXfs count="1"><xf/></cellStyleXfs><cellXfs count="1"><xf/></cellXfs>'
        '<cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>',
    }
    for at, form in enumerate(forms.values(), 1):
        parts[f"xl/worksheets/sheet{at}.xml"] = (
            f'{HEAD}<worksheet xmlns="{MAIN}"><sheetFormatPr {form} defaultRowHeight="15"/>'
            '<cols><col min="2" max="2" width="9.140625" customWidth="1"/></cols>'
            '<sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>'
        )
    return parts


def xlsx(path, forms):
    save(path, xlsx_parts(forms))


def xls(base, path):
    """The Sheets of `base`, each with the records of its form."""
    found, at = [], -1
    forms = list(XLS.values())
    for kind, data, source in records(workbook_stream(base.read_bytes())):
        if kind == BOF and struct.unpack_from("<H", data, 2)[0] == 0x10:
            at += 1
        first, last = forms[at] if at >= 0 else ((), ())
        if at >= 0 and kind in (DX_GCOL, COL_INFO):
            continue
        if at >= 0 and kind == DEF_COL_WIDTH:
            found += [[kind, struct.pack("<H", width), -1] for kind, width in first]
            found.append([COL_INFO, struct.pack("<6H", 1, 1, 2340, 15, 2, 0), -1])
            continue
        found.append([kind, data, source])
        if at >= 0 and kind == SELECTION:
            found += [[kind, struct.pack("<H", width), -1] for kind, width in last]
    path.write_bytes(compound_file(build(found)))


def ods(path):
    styles = "".join(
        f'<style:style style:name="w{width}" style:family="table-column"><style:table-column-properties style:column-width="{width}"/></style:style>'
        for width in ("2cm", "3cm")
    )
    row = '<table:table-row><table:table-cell office:value-type="float" office:value="1"><text:p>1</text:p></table:table-cell></table:table-row>'
    tables = "".join(f'<table:table table:name="{name}">{form}{row}</table:table>' for name, form in ODS.items())
    names = " ".join(f'xmlns:{name}="{ODF}:{name}:1.0"' for name in ("office", "table", "text", "style"))
    save(path, {
        "mimetype": MIME,
        "META-INF/manifest.xml": f'{HEAD}<manifest:manifest xmlns:manifest="{ODF}:manifest:1.0" manifest:version="1.4">'
        f'<manifest:file-entry manifest:full-path="/" manifest:version="1.4" manifest:media-type="{MIME}"/>'
        '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>',
        "content.xml": f'{HEAD}<office:document-content {names} office:version="1.4">'
        f"<office:automatic-styles>{styles}</office:automatic-styles><office:body><office:spreadsheet>{tables}"
        "</office:spreadsheet></office:body></office:document-content>",
    })  # fmt: skip


if __name__ == "__main__":
    directory = Path(sys.argv[1])
    if len(sys.argv) > 2:
        xls(Path(sys.argv[2]), directory / "default-width-xls.xls")
    else:
        xlsx(directory / "default-width.xlsx", XLSX)
        xlsx(directory / "base.xlsx", dict.fromkeys(XLS, ""))
        ods(directory / "default-width-ods.ods")
