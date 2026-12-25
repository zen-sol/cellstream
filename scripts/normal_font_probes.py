"""Writes by hand the sources of the fixtures `normal-font-*` (#827 11.3c,
#39): Workbooks whose Styles name more than one font, column B 10.7109375
characters wide in xlsx and xls. The pixels that Excel shows tell which font is
the Normal one: 75 with Calibri 11, 86 with Verdana 10, 150 with Calibri 20.
`no-row-height` has no `sheetFormatPr`: the height of its empty rows tells what
Excel does without.

Usage: python -I scripts/normal_font_probes.py DIRECTORY [BASE.xls]

BASE.xls is `base.xlsx` saved by Excel: the xls forms patch it.
"""

import struct
import sys
import zipfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import default_width_probes  # noqa: E402
from default_width_probes import columns, ods, xlsx  # noqa: E402
from indent_probes import HEAD, MAIN, ODF, save  # noqa: E402
from xf_ext_probes import build, compound_file, records, workbook_stream  # noqa: E402

FONTS = [("Calibri", 11), ("Verdana", 10), ("Calibri", 20)]
CALIBRI, VERDANA, LARGE = range(3)
NORMAL = '<cellStyles count="1"><cellStyle name="Normal" xfId="{}" builtinId="0"/></cellStyles>'


def font(name, size):
    size = "" if size is None else f'<sz val="{size}"/>'
    return f'<font>{size}<name val="{name}"/></font>'


def xfs(name, fonts):
    return f'<{name} count="{len(fonts)}">' + "".join(f'<xf fontId="{at}"/>' for at in fonts) + f"</{name}>"


def style_sheet(style_xfs, cell_xfs, styles, fonts=FONTS):
    """`styles.xml` with the fonts that the two lists of `xf` name."""
    return (
        f'{HEAD}<styleSheet xmlns="{MAIN}"><fonts count="{len(fonts)}">'
        + "".join(font(*each) for each in fonts)
        + '</fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>'
        '<borders count="1"><border/></borders>'
        + xfs("cellStyleXfs", style_xfs)
        + xfs("cellXfs", cell_xfs)
        + styles
        + "</styleSheet>"
    )


XLSX = {
    "style": style_sheet([VERDANA], [LARGE], NORMAL.format(0)),
    "first-font": style_sheet([1], [2], NORMAL.format(0), [("Verdana", 10), ("Calibri", 11), ("Calibri", 20)]),
    "upper-case": style_sheet([0], [0], NORMAL.format(0), [("VERDANA", 10)]),
    "no-size": style_sheet([0], [0], NORMAL.format(0), [("Verdana", None)]),
    "no-row-height": style_sheet([0], [0], NORMAL.format(0), [("Verdana", 10)]),
}
# The font of XF 0, of the Style Normal, and that of XF 15, of a Cell without
# a Style, and whether the first Font record is Verdana 10, not Calibri 11.
XLS = {"style-xf": ("Verdana", "Calibri20", False), "first-font": (None, "Calibri20", True), "cell-xf": (None, "Verdana", False)}
ODS = {"default-style": (("Verdana", 10), None), "named-default": (("Calibri", 20), ("Verdana", 10)), "no-font": (None, None)}


def repack(path, name, text):
    """The archive `path` with the part `name` replaced or added."""
    with zipfile.ZipFile(path) as archive:
        parts = {info.filename: archive.read(info).decode() for info in archive.infolist()}
    parts[name] = text
    if name == "styles.xml":
        parts["META-INF/manifest.xml"] = parts["META-INF/manifest.xml"].replace(
            "</manifest:manifest>",
            '<manifest:file-entry manifest:full-path="styles.xml" manifest:media-type="text/xml"/></manifest:manifest>',
        )
    save(path, parts)


def all_xlsx(directory):
    for name, styles in XLSX.items():
        path = directory / f"normal-font-{name}.xlsx"
        xlsx(path, {"S": 'baseColWidth="10"'})
        repack(path, "xl/styles.xml", styles)
        with zipfile.ZipFile(path) as archive:
            sheet = archive.read("xl/worksheets/sheet1.xml").decode()
        sheet = sheet.replace("9.140625", "10.7109375")
        if name == "no-row-height":
            sheet = sheet.replace('<sheetFormatPr baseColWidth="10" defaultRowHeight="15"/>', "")
        repack(path, "xl/worksheets/sheet1.xml", sheet)


def all_xls(base, directory):
    """`base` has a Cell in Verdana 10 and one in Calibri 20."""
    source = records(workbook_stream(base.read_bytes()))
    named = {}
    ifnt = -1
    for kind, data, _ in source:
        if kind == 0x31:  # Font: 0 to 3, then from 5
            ifnt += 2 if ifnt == 3 else 1
            size = struct.unpack_from("<H", data)[0] // 20
            face = bytes(data[16:]).decode("utf-16-le" if data[15] else "latin-1")
            named.setdefault(f"{face}{'' if (face, size) == ('Verdana', 10) else size}", ifnt)
    for name, (style, cell, first) in XLS.items():
        found, xf, fonts = [], -1, 0
        for kind, data, at in source:
            data = bytearray(data)
            if kind == 0x31:
                if fonts == 0 and first:
                    data = bytearray(next(d for k, d, _ in source if k == 0x31 and b"Verdana" in bytes(d).replace(b"\0", b"")))
                fonts += 1
            elif kind == 0xE0:
                xf += 1
                if xf == 0 and style:
                    struct.pack_into("<H", data, 0, named[style])
                if xf == 15:
                    struct.pack_into("<H", data, 0, named[cell])
            elif kind == 0x7D:
                struct.pack_into("<H", data, 4, 2742)
            elif kind in (0x87C, 0x87D):  # XFCRC, XFExt: of the XF before
                continue
            found.append([kind, data, at])
        (directory / f"normal-font-{name}.xls").write_bytes(compound_file(build(found)))


def all_ods(directory):
    names = " ".join(f'xmlns:{name}="{ODF}:{name}:1.0"' for name in ("office", "style"))
    names += f' xmlns:fo="{ODF}:xsl-fo-compatible:1.0" xmlns:svg="{ODF}:svg-compatible:1.0"'
    face = '<style:font-face style:name="{0}" svg:font-family="{0}"/>'
    text = '<style:text-properties style:font-name="{}" fo:font-size="{}pt"/>'
    default_width_probes.ODS = {"S": columns(("none", 1), ("2cm", 1), ("none", 16382))}
    for name, (default, named) in ODS.items():
        path = directory / f"normal-font-{name}.ods"
        ods(path)
        styles = f"{HEAD}<office:document-styles {names} office:version=\"1.4\"><office:font-face-decls>"
        styles += face.format("Verdana") + face.format("Calibri") + "</office:font-face-decls><office:styles>"
        if default:
            styles += f'<style:default-style style:family="table-cell">{text.format(*default)}</style:default-style>'
        if named:
            styles += f'<style:style style:name="Default" style:family="table-cell">{text.format(*named)}</style:style>'
        repack(path, "styles.xml", styles + "</office:styles></office:document-styles>")


if __name__ == "__main__":
    directory = Path(sys.argv[1])
    if len(sys.argv) > 2:
        all_xls(Path(sys.argv[2]), directory)
    else:
        all_xlsx(directory)
        all_ods(directory)
