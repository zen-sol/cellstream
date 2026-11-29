"""Print, for each row of the fixture number-formats, the Number Format and
the data style Excel wrote for it in the ods: the oracle of the writer's
translator Number Format → data style (spec §5.3.1, phase 6, 6.7).

Usage: python -I scripts/number_formats_dump.py > crates/cellstream/tests/files/excel/number-formats-dump.txt

One line per row, tab separated: the row's identifier, the Number Format
and the data styles. The Number Format is the `formatCode` of
number-formats.xlsx, the canonical form Excel keeps (`mmmm\\ d\\,\\ yyyy`),
or, for a built-in identifier, the string of the log, which is the one of
[ECMA-376] Part 1 18.8.30. The data styles are those of the cell in column C
of number-formats.ods: the styles its `style:map` elements apply, in the
order of their names, then the style itself; the style is renamed `N` and
each mapped style `NP0`, `NP1`..., as the writer names them.
"""
import json
import re
import sys
import zipfile
from pathlib import Path

FIXTURES = Path(__file__).resolve().parent.parent / "crates/cellstream/tests/files/excel"
DATA_STYLE = re.compile(
    r'<(number:[a-z-]+-style) [^>]*?style:name="([^"]+)"[^>]*?(?:/>|>.*?</\1>)', re.S
)


def xlsx_formats(log):
    """{row: Number Format} of column C of number-formats.xlsx."""
    with zipfile.ZipFile(FIXTURES / "number-formats.xlsx") as package:
        styles = package.read("xl/styles.xml").decode()
        sheet = package.read("xl/worksheets/sheet1.xml").decode()
    custom = {
        int(id): code.replace("&quot;", '"').replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">")
        for id, code in re.findall(r'<numFmt numFmtId="(\d+)" formatCode="([^"]*)"', styles)
    }
    xfs = re.search(r"<cellXfs[^>]*>(.*?)</cellXfs>", styles, re.S).group(1)
    xf_formats = [int(id) for id in re.findall(r'<xf [^>]*?numFmtId="(\d+)"', xfs)]
    cells = {int(row): int(s) for row, s in re.findall(r'<c r="C(\d+)"[^>]*?s="(\d+)"', sheet)}
    formats = {}
    for entry in log:
        id = xf_formats[cells[entry["row"]]]
        formats[entry["row"]] = custom[id] if id >= 164 else entry["numberFormat"]
    return formats


def ods_styles():
    """{identifier in column A: data styles of column C} of number-formats.ods."""
    with zipfile.ZipFile(FIXTURES / "number-formats.ods") as package:
        styles = package.read("styles.xml").decode()
        content = package.read("content.xml").decode()
    data_styles = {m.group(2): m.group(0) for m in DATA_STYLE.finditer(styles + content)}
    data_styles = {name: re.sub(r' xmlns:[a-z]+="[^"]*"', "", xml) for name, xml in data_styles.items()}
    cell_styles = dict(
        re.findall(r'<style:style style:name="([^"]+)"[^>]*?style:data-style-name="([^"]+)"', content)
    )
    result = {}
    for row in re.findall(r"<table:table-row[^>]*>(.*?)</table:table-row>", content, re.S):
        cells = re.findall(r"<table:table-cell([^>]*)>(?:<text:p>([^<]*)</text:p>)?", row)
        if len(cells) < 3:
            continue
        name = cell_styles[re.search(r'table:style-name="([^"]+)"', cells[2][0]).group(1)]
        base = data_styles[name]
        mapped = re.findall(r'style:apply-style-name="([^"]+)"', base)
        xml = "".join(data_styles[n] for n in sorted(mapped)) + base
        xml = re.sub(rf'"{name}(P\d+)?"', lambda m: f'"N{m.group(1) or ""}"', xml)
        result[cells[0][1]] = xml
    return result


def main():
    with open(FIXTURES / "generation-log-function-names-number-formats.json", encoding="utf-8-sig") as text:
        log = json.load(text)["numberFormats"]
    formats = xlsx_formats(log)
    styles = ods_styles()
    # A row Excel refused (out-condition-3, in the notes of the log) is not
    # in `numberFormats`.
    if not {entry["id"] for entry in log} <= set(styles):
        sys.exit("a row of the log is not in the ods")
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")
    for entry in log:
        xml = styles[entry["id"]]
        if "\t" in formats[entry["row"]] + xml or "\n" in xml:
            sys.exit(f"row {entry['row']}: a tab or a line feed")
        print(f"{entry['id']}\t{formats[entry['row']]}\t{xml}")


if __name__ == "__main__":
    main()
