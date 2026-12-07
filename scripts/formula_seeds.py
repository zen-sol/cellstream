"""Seeds of the Formula fuzz targets (spec §12), one file per distinct seed.

Usage: python3 -I scripts/formula_seeds.py TARGET OUT DIR...

formula: the text of each <f> of the xlsx files and of each table:formula
of the ods files, after its namespace prefix; rgce: the CellParsedFormula
of each Formula and ShrFmla record of the xls files ([MS-XLS] 2.4.127,
2.4.260). The files are searched for in the DIRs; one that cannot be read
is skipped.
"""
import hashlib
import sys
import zipfile
import xml.etree.ElementTree as ET
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from xls_formula_dump import records, workbook_stream  # noqa: E402

TABLE = "{urn:oasis:names:tc:opendocument:xmlns:table:1.0}"


def files(dirs, extension):
    for directory in dirs:
        yield from Path(directory).rglob(f"*.{extension}")


def xlsx(path):
    with zipfile.ZipFile(path) as archive:
        for name in archive.namelist():
            if name.startswith("xl/worksheets/") and name.endswith(".xml"):
                for _, element in ET.iterparse(archive.open(name)):
                    if element.tag.endswith("}f") and element.text:
                        yield element.text.encode()
                    element.clear()


def ods(path):
    with zipfile.ZipFile(path) as archive:
        for _, element in ET.iterparse(archive.open("content.xml")):
            text = element.get(TABLE + "formula")
            if text:
                prefix, colon, rest = text.partition(":")
                yield (rest if colon and "=" not in prefix else text).encode()
            element.clear()


def xls(path):
    for kind, body in records(workbook_stream(path.read_bytes())):
        if kind == 0x0006:
            yield body[20:]
        elif kind == 0x04BC:
            yield body[8:]


def main(target, out, dirs):
    readers = {"formula": [("xlsx", xlsx), ("ods", ods)], "rgce": [("xls", xls)]}[target]
    seeds = set()
    for extension, read in readers:
        for path in files(dirs, extension):
            try:
                seeds.update(read(path))
            except (Exception, SystemExit):
                pass
    for seed in seeds:
        (Path(out) / hashlib.sha1(seed).hexdigest()).write_bytes(seed)
    print(f"{len(seeds)} seeds in {out}")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2], sys.argv[3:])
