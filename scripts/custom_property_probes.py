"""Writes one xlsx or ods per form of custom Document Property, between two
plain ones, `Before` and `After` (#827 11.4a): Excel opens each, and the log of
`make-fixtures.ps1 -Only custom-properties` says what it reads.

Usage: python -I scripts/custom_property_probes.py DIRECTORY
"""

import json
import sys
import zipfile
from pathlib import Path

HEAD = '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
PACKAGE = "http://schemas.openxmlformats.org/package/2006"
OFFICE = "http://schemas.openxmlformats.org/officeDocument/2006"
MAIN = "http://schemas.openxmlformats.org/spreadsheetml/2006/main"
TYPES = "application/vnd.openxmlformats-officedocument"
FMTID = "{D5CDD505-2E9C-101B-9397-08002B2CF9AE}"
ODF = "urn:oasis:names:tc:opendocument:xmlns"
MIME = "application/vnd.oasis.opendocument.spreadsheet"


def property_(pid, name, value, fmtid=FMTID, extra=""):
    pid = "" if pid is None else f' pid="{pid}"'
    name = "" if name is None else f' name="{name}"'
    return f'<property fmtid="{fmtid}"{pid}{name}{extra}>{value}</property>'


def typed(kind, text):
    return f"<vt:{kind}>{text}</vt:{kind}>"


def text(value):
    return typed("lpwstr", value)


# The value of the property `X`, by type.
VALUES = {
    "lpwstr escape": text("a_x0001_b"), "lpwstr CRLF": text("a&#13;\nb"), "lpwstr 40000": text("x" * 40000),
    "lpstr": typed("lpstr", "a"), "bstr": typed("bstr", "a"),
    "i1": typed("i1", "5"), "i2": typed("i2", "5"), "int": typed("int", "5"), "i8": typed("i8", "5000000000"),
    "ui4": typed("ui4", "5"), "ui8": typed("ui8", "5"), "r4": typed("r4", "1.5"),
    "decimal": typed("decimal", "1.5"), "cy": typed("cy", "1.5"), "date": typed("date", "2026-12-24T09:30:00Z"),
    "i4": typed("i4", "-5"), "i4 spaces": typed("i4", " 5 "), "i4 1.5": typed("i4", "1.5"),
    "i4 abc": typed("i4", "abc"), "i4 empty": typed("i4", ""), "i4 3000000000": typed("i4", "3000000000"),
    "r8": typed("r8", "1.5"), "r8 NaN": typed("r8", "NaN"), "r8 INF": typed("r8", "INF"), "r8 abc": typed("r8", "abc"),
    "bool 1": typed("bool", "1"), "bool TRUE": typed("bool", "TRUE"), "bool abc": typed("bool", "abc"),
    "filetime offset": typed("filetime", "2026-12-24T09:30:00+02:00"),
    "filetime no zone": typed("filetime", "2026-12-24T09:30:00"),
    "filetime day": typed("filetime", "2026-12-24"),
    "filetime 1600": typed("filetime", "1600-01-01T00:00:00Z"),
    "filetime abc": typed("filetime", "abc"),
    "empty": "<vt:empty/>", "null": "<vt:null/>", "no value": "",
    "vector": '<vt:vector size="1" baseType="lpwstr"><vt:lpwstr>a</vt:lpwstr></vt:vector>',
}  # fmt: skip
XLSX = {label: property_(3, "X", value) for label, value in VALUES.items()}
XLSX |= {
    "name empty": property_(3, "", text("v")),
    "name missing": property_(3, None, text("v")),
    "name 255": property_(3, "n" * 255, text("v")),
    "name 256": property_(3, "n" * 256, text("v")),
    "name escape": property_(3, "a_x0041_b", text("v")),
    "name twice": property_(3, "X", text("1")) + property_(4, "X", text("2")),
    "name twice, other case": property_(3, "è", text("1")) + property_(4, "È", text("2")),
    "pid twice": property_(3, "X", text("1")) + property_(3, "Y", text("2")),
    "pid 1": property_(1, "X", text("v")),
    "pid missing": property_(None, "X", text("v")),
    "other fmtid": property_(3, "X", text("v"), "{00000000-0000-0000-0000-000000000001}"),
    "link": property_(3, "X", text("v"), extra=' linkTarget="Name"'),
}


def user_defined(name, kind, value):
    name = "" if name is None else f' meta:name="{name}"'
    kind = "" if kind is None else f' meta:value-type="{kind}"'
    return f"<meta:user-defined{name}{kind}>{value}</meta:user-defined>"


ODS = {
    f"{kind} {value}": user_defined("X", kind, value)
    for kind, value in (
        ("string", "a"), (None, "a_x0041_b"), (None, "a<text:s/>b"),
        ("float", "42"), ("float", "1E3"), ("float", " 5 "), ("float", "abc"), ("float", "NaN"), ("float", ""),
        ("boolean", "true"), ("boolean", "1"), ("boolean", "TRUE"), ("boolean", "abc"),
        ("date", "2026-12-24"), ("date", "2026-12-24T09:30:00"), ("date", "2026-12-24T09:30:00.750000000"),
        ("date", "2026-12-24T09:30:00+02:00"), ("date", "abc"), ("time", "PT1H15M"), ("percentage", "0.5"),
    )
}  # fmt: skip
ODS |= {
    "name empty": user_defined("", None, "v"),
    "name missing": user_defined(None, None, "v"),
    "name 256": user_defined("n" * 256, None, "v"),
    "name twice, other case": user_defined("X", None, "1") + user_defined("x", None, "2"),
}


def save(path, parts):
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for name, part in parts.items():
            z.writestr(name, part, zipfile.ZIP_STORED if name == "mimetype" else None)


def relationships(*targets):
    items = "".join(f'<Relationship Id="r{at}" Type="{OFFICE}/relationships/{kind}" Target="{target}"/>' for at, (kind, target) in enumerate(targets, 1))
    return f'{HEAD}<Relationships xmlns="{PACKAGE}/relationships">{items}</Relationships>'


def xlsx(path, form):
    save(path, {
        "[Content_Types].xml": f'{HEAD}<Types xmlns="{PACKAGE}/content-types">'
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        f'<Override PartName="/xl/workbook.xml" ContentType="{TYPES}.spreadsheetml.sheet.main+xml"/>'
        f'<Override PartName="/xl/worksheets/sheet1.xml" ContentType="{TYPES}.spreadsheetml.worksheet+xml"/>'
        f'<Override PartName="/docProps/custom.xml" ContentType="{TYPES}.custom-properties+xml"/></Types>',
        "_rels/.rels": relationships(("officeDocument", "xl/workbook.xml"), ("custom-properties", "docProps/custom.xml")),
        "xl/workbook.xml": f'{HEAD}<workbook xmlns="{MAIN}" xmlns:r="{OFFICE}/relationships"><sheets><sheet name="s" sheetId="1" r:id="r1"/></sheets></workbook>',
        "xl/_rels/workbook.xml.rels": relationships(("worksheet", "worksheets/sheet1.xml")),
        "xl/worksheets/sheet1.xml": f'{HEAD}<worksheet xmlns="{MAIN}"><sheetData/></worksheet>',
        "docProps/custom.xml": f'{HEAD}<Properties xmlns="{OFFICE}/custom-properties" xmlns:vt="{OFFICE}/docPropsVTypes">'
        f'{property_(2, "Before", text("b"))}{form}{property_(9, "After", text("a"))}</Properties>',
    })  # fmt: skip


def ods(path, form):
    names = " ".join(f'xmlns:{name}="{ODF}:{name}:1.0"' for name in ("office", "table", "text", "meta"))
    entries = "".join(f'<manifest:file-entry manifest:full-path="{name}" manifest:media-type="text/xml"/>' for name in ("content.xml", "meta.xml"))
    save(path, {
        "mimetype": MIME,
        "META-INF/manifest.xml": f'{HEAD}<manifest:manifest xmlns:manifest="{ODF}:manifest:1.0" manifest:version="1.4">'
        f'<manifest:file-entry manifest:full-path="/" manifest:version="1.4" manifest:media-type="{MIME}"/>{entries}</manifest:manifest>',
        "content.xml": f'{HEAD}<office:document-content {names} office:version="1.4"><office:body><office:spreadsheet><table:table table:name="s">'
        "<table:table-column/><table:table-row><table:table-cell/></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>",
        "meta.xml": f'{HEAD}<office:document-meta {names} office:version="1.4"><office:meta>'
        f'{user_defined("Before", None, "b")}{form}{user_defined("After", None, "a")}</office:meta></office:document-meta>',
    })  # fmt: skip


if __name__ == "__main__":
    directory = Path(sys.argv[1])
    labels = []
    # For the tests of cellstream: the XML of each form, under the key of the log.
    written = {}
    for write, extension, forms in ((xlsx, "xlsx", XLSX), (ods, "ods", ODS)):
        for at, (label, form) in enumerate(forms.items()):
            write(directory / f"{at:02}.{extension}", form)
            labels.append(f"{at:02}.{extension}\t{label}")
            written[f"{extension}, {label}"] = form
    (directory / "labels.txt").write_text("\n".join(labels), encoding="utf-8")
    (directory / "forms.json").write_text(json.dumps(written, indent=1) + "\n", encoding="utf-8", newline="\n")
