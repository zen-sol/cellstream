"""Writes by hand the ods of the fixture `ods-probes` (#792 10.2a): one form
per row, column A the label, column B the cell. Excel and LibreOffice open it
and save it again: what they keep decides what the ods Writer writes.

Usage: python -I scripts/ods_probes.py FILE.ods

The values and the borders are built from lists, so that a label always says
what its cell has. The README of the Excel fixtures explains each group.
"""

import sys
import zipfile
from datetime import datetime
from xml.sax.saxutils import escape, quoteattr

NAMESPACES = {
    "office": "urn:oasis:names:tc:opendocument:xmlns:office:1.0",
    "table": "urn:oasis:names:tc:opendocument:xmlns:table:1.0",
    "text": "urn:oasis:names:tc:opendocument:xmlns:text:1.0",
    "style": "urn:oasis:names:tc:opendocument:xmlns:style:1.0",
    "number": "urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0",
    "fo": "urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0",
    "of": "urn:oasis:names:tc:opendocument:xmlns:of:1.2",
}
MIME = "application/vnd.oasis.opendocument.spreadsheet"

DIGITS = '<number:number number:decimal-places="{}" number:min-decimal-places="{}" number:min-integer-digits="1"/>'
CLOCK = (
    '<number:text>:</number:text><number:minutes number:style="long"/>'
    '<number:text>:</number:text><number:seconds number:style="long"/>'
)
DAY = '<number:year number:style="long"/><number:text>-</number:text><number:month number:style="long"/><number:text>-</number:text><number:day number:style="long"/>'
# Number Format: element of its data style, attributes, content.
FORMATS = {
    "0.00": ("number-style", "", DIGITS.format(2, 2)),
    "General": ("number-style", "", '<number:number number:min-integer-digits="1"/>'),
    "0%": ("percentage-style", "", DIGITS.format(0, 0) + "<number:text>%</number:text>"),
    "@": ("text-style", "", "<number:text-content/>"),
    "yyyy-mm-dd": ("date-style", "", DAY),
    "h:mm:ss": ("time-style", "", "<number:hours/>" + CLOCK),
    "[h]:mm:ss": ("time-style", ' number:truncate-on-overflow="false"', "<number:hours/>" + CLOCK),
}
NOT_DATES = ("0.00", "General", "0%", "@")

DATES = (
    "2024-03-01", "2024-03-01T13:05:09", "1900-03-01", "1900-02-28", "1900-01-15", "1900-01-01",
    "1899-12-31", "1899-12-31T13:05:09", "1899-12-30", "1899-12-30T13:05:09", "1850-01-01", "1850-01-01T13:05:09",
)  # fmt: skip
# Duration: the value of office:time-value and its days.
DURATIONS = {"PT01H00M00S": 1 / 24, "PT36H00M00S": 1.5, "-PT01H00M00S": -1 / 24, "-PT36H00M00S": -1.5}

# Every form that spec §5.3 writes or will write from 10.2d, then the lengths
# around the thresholds of the two programs.
BORDERS = {
    "solid": (
        "thin", "medium", "thick", "0.06pt", "0.5pt", "0.51pt", "0.6pt", "0.72pt", "0.73pt", "0.74pt", "1pt",
        "1.5pt", "1.76pt", "2pt", "2.25pt", "2.49pt", "3pt",
    ),
    "dashed": ("thin", "medium", "0.74pt", "1.76pt", "2pt", "2.49pt"),
    "dotted": ("thin", "0.74pt", "1.76pt"),
    "double": ("thin", "0.74pt", "2pt", "2.49pt", "3pt", "thick"),
}  # fmt: skip
ERRORS = ("#NULL!", "#DIV/0!", "#VALUE!", "#REF!", "#NAME?", "#NUM!", "#N/A")

styles = []
rows = []


def cell(label, attributes, style=None, text="x"):
    name = f' table:style-name="{style}"' if style else ""
    rows.append(
        f'<table:table-row><table:table-cell office:value-type="string"><text:p>{escape(label)}</text:p></table:table-cell>'
        f"<table:table-cell{name} {attributes}><text:p>{escape(text)}</text:p></table:table-cell></table:table-row>"
    )


def serial(value):
    """The serial of Excel: 1 is 1900-01-01, and 1900-02-29 exists."""
    span = datetime.fromisoformat(value) - datetime(1899, 12, 30)
    days = span.days + span.seconds / 86400
    return days if days >= 61 else days - 1


def add_formats():
    for at, (element, attributes, content) in enumerate(FORMATS.values()):
        styles.append(f'<number:{element} style:name="N{at}"{attributes}>{content}</number:{element}>')
    for at in range(len(FORMATS)):
        styles.append(f'<style:style style:name="f{at}" style:family="table-cell" style:data-style-name="N{at}"/>')
    return {name: f"f{at}" for at, name in enumerate(FORMATS)}


def add_values(style):
    for value in DATES:
        for name in (*NOT_DATES, "yyyy-mm-dd", "[h]:mm:ss"):
            cell(f"date {value} {name}", f'office:value-type="date" office:date-value="{value}"', style[name])
    for value in DATES:
        # Excel has no serial for an earlier day.
        if value >= "1900":
            for name in NOT_DATES:
                cell(f"float of {value} {name}", f'office:value-type="float" office:value="{serial(value)!r}"', style[name])
    for value, days in DURATIONS.items():
        for name in FORMATS:
            cell(f"time {value} {name}", f'office:value-type="time" office:time-value="{value}"', style[name])
            cell(f"float of {value} {name}", f'office:value-type="float" office:value="{days!r}"', style[name])


def add_borders():
    lines = [(f"{width} {kind}", " #000000") for kind, widths in BORDERS.items() for width in widths]
    # A border without a color, as the Writer writes it (spec §5.3).
    lines += [(line, "") for line in ("thin solid", "0.74pt solid", "0.74pt dashed", "2.49pt double")]
    for at, (line, color) in enumerate(lines):
        # On one side: the rows are adjacent, and would share the others.
        styles.append(
            f'<style:style style:name="b{at}" style:family="table-cell"><style:table-cell-properties fo:border-left="{line}{color}"/></style:style>'
        )
        cell(f"border {line}{'' if color else ' no color'}", 'office:value-type="string"', f"b{at}")


def add_errors():
    def error(code):
        return f'office:value-type="error" office:string-value="{code}"'

    for code in ERRORS:
        cell(f"error {code}", f'table:formula="of:={code}" {error(code)}', text=code)
    cell("error #N/A without a formula", error("#N/A"), text="#N/A")
    cell("error formula NA()", f'table:formula="of:=NA()" {error("#N/A")}', text="#N/A")
    cell("error formula 1/0", f'table:formula="of:=1/0" {error("#DIV/0!")}', text="#DIV/0!")
    cell("error formula (#N/A)", f'table:formula="of:=(#N/A)" {error("#N/A")}', text="#N/A")


def columns_sheet():
    """Hidden columns, each with its name in row 1."""
    widths = {"w0": ' style:column-width="0cm"', "w2": ' style:column-width="2cm"', "none": ""}
    for name, width in widths.items():
        styles.append(f'<style:style style:name="{name}" style:family="table-column"><style:table-column-properties{width}/></style:style>')
    hidden = ' table:visibility="collapse"'
    forms = (
        ("visible", ""), ("collapse, no style", hidden), ("visible", ""),
        ("collapse, 0cm", f' table:style-name="w0"{hidden}'), ("visible", ""),
        ("collapse, 2cm", f' table:style-name="w2"{hidden}'), ("visible", ""),
        ("collapse, style without a width", f' table:style-name="none"{hidden}'), ("visible", ""),
    )  # fmt: skip
    columns = "".join(f"<table:table-column{attributes}/>" for _, attributes in forms)
    cells = "".join(f'<table:table-cell office:value-type="string"><text:p>{label}</text:p></table:table-cell>' for label, _ in forms)
    return f'<table:table table:name="columns">{columns}<table:table-row>{cells}</table:table-row></table:table>'


def main(path):
    add_values(add_formats())
    add_borders()
    add_errors()
    columns = columns_sheet()
    names = " ".join(f"xmlns:{prefix}={quoteattr(uri)}" for prefix, uri in NAMESPACES.items())
    head = '<?xml version="1.0" encoding="UTF-8"?>'
    content = (
        f'{head}<office:document-content {names} office:version="1.4"><office:automatic-styles>{"".join(styles)}</office:automatic-styles>'
        '<office:body><office:spreadsheet><table:table table:name="probes"><table:table-column table:number-columns-repeated="2"/>'
        f"{''.join(rows)}</table:table>{columns}</office:spreadsheet></office:body></office:document-content>"
    )
    manifest = (
        f'{head}<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.4">'
        f'<manifest:file-entry manifest:full-path="/" manifest:version="1.4" manifest:media-type="{MIME}"/>'
        '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>'
    )
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("mimetype", MIME, zipfile.ZIP_STORED)
        z.writestr("META-INF/manifest.xml", manifest)
        z.writestr("content.xml", content)


if __name__ == "__main__":
    main(sys.argv[1])
