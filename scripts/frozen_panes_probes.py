"""The files of the frozen panes that no program saves (#827 11.11 R25).

`python -I scripts/frozen_panes_probes.py DIRECTORY BOOK.xls` writes into
DIRECTORY the forms of `<pane>` that Excel opens or refuses, and copies of
BOOK.xls, whose first Sheet has frozen rows and columns, with its `Pane` and
`Window2` changed: `make-fixtures.ps1 -Only frozen-panes` calls it.

`"C:/Program Files/LibreOffice/program/python.exe" scripts/frozen_panes_probes.py
libreoffice` writes into tests/files/libreoffice/frozen-panes/ an ods of
cellstream (the `frozen_panes` example) and the xlsx that LibreOffice saves of
it, through UNO: a headless conversion does not keep the view.
"""

import struct
import subprocess
import sys
import time
import zipfile
from pathlib import Path

PACKAGE = "http://schemas.openxmlformats.org/package/2006"
OFFICE = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
MAIN = "http://schemas.openxmlformats.org/spreadsheetml/2006/main"
TYPES = "application/vnd.openxmlformats-officedocument.spreadsheetml"

FROZEN = ' state="frozen"'
ROW = 'topLeftCell="A2" activePane="bottomLeft"'
# The attributes of the `<pane>` of each case.
CASES = {
    "min": f'ySplit="1"{FROZEN}',
    "negative": f'ySplit="-1"{FROZEN}',
    "rows-1048576": f'ySplit="1048576"{FROZEN}',
    "rows-1048575": f'ySplit="1048575" topLeftCell="A1048576"{FROZEN}',
    "fraction": f'ySplit="1.5" {ROW}{FROZEN}',
    "frozen-split": f'ySplit="1" {ROW} state="frozenSplit"',
    "unknown-state": f'ySplit="1" {ROW} state="foo"',
    "zero": f'xSplit="0" ySplit="0"{FROZEN}',
}


def xlsx(path, pane):
    sheet = (
        f'<worksheet xmlns="{MAIN}"><sheetViews><sheetView workbookViewId="0">'
        f"<pane {pane}/></sheetView></sheetViews><sheetData>"
        '<row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>'
    )
    relationships = f'<Relationships xmlns="{PACKAGE}/relationships">'
    parts = {
        "[Content_Types].xml": f'<Types xmlns="{PACKAGE}/content-types">'
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        f'<Override PartName="/xl/workbook.xml" ContentType="{TYPES}.sheet.main+xml"/>'
        f'<Override PartName="/xl/worksheets/sheet1.xml" ContentType="{TYPES}.worksheet+xml"/></Types>',
        "_rels/.rels": f'{relationships}<Relationship Id="rId1" Type="{OFFICE}/officeDocument" Target="xl/workbook.xml"/></Relationships>',
        "xl/_rels/workbook.xml.rels": f'{relationships}<Relationship Id="rId1" Type="{OFFICE}/worksheet" Target="worksheets/sheet1.xml"/></Relationships>',
        "xl/workbook.xml": f'<workbook xmlns="{MAIN}" xmlns:r="{OFFICE}"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>',
        "xl/worksheets/sheet1.xml": sheet,
    }
    with zipfile.ZipFile(path, "w") as package:
        for name, part in parts.items():
            # A fixed date: the same bytes at every run.
            package.writestr(zipfile.ZipInfo(name), part, zipfile.ZIP_DEFLATED)


def xls(path, book, x=None, no_split=True):
    """`book` with the `x` of its first `Pane` and `fFrozenNoSplit` changed."""
    data = bytearray(book)
    # The records of the first Sheet, contiguous in what Excel saves.
    window = data.index(b"\x3e\x02\x12\x00")
    pane = data.index(b"\x41\x00\x0a\x00", window)
    flags = struct.unpack_from("<H", data, window + 4)[0]
    assert flags & 0x0008, "not frozen"
    flags = flags | 0x0100 if no_split else flags & ~0x0100
    struct.pack_into("<H", data, window + 4, flags)
    if x is not None:
        struct.pack_into("<H", data, pane + 4, x)
    path.write_bytes(data)


def cases(out, book):
    out.mkdir(exist_ok=True)
    for name, pane in CASES.items():
        xlsx(out / f"{name}.xlsx", pane)
    book = book.read_bytes()
    for no_split in (True, False):
        flag = int(no_split)
        xls(out / f"no-split-{flag}.xls", book, no_split=no_split)
        xls(out / f"x-255-no-split-{flag}.xls", book, 255, no_split)
    xls(out / "x-256.xls", book, 256)


def libreoffice():
    import uno
    from com.sun.star.beans import PropertyValue

    repo = Path(__file__).resolve().parents[1]
    out = repo / "crates/cellstream/tests/files/libreoffice/frozen-panes"
    out.mkdir(exist_ok=True)
    cargo = ["cargo", "run", "--quiet", "--example", "frozen_panes", "--", str(out)]
    subprocess.run(cargo, cwd=repo, check=True)
    profile = repo / "target/frozen-panes-profile"
    pipe = "cellstream-frozen-panes"
    server = subprocess.Popen(
        [
            str(Path(uno.__file__).parent / "soffice.exe"),
            "--headless",
            "--norestore",
            f"-env:UserInstallation={profile.as_uri()}",
            f"--accept=pipe,name={pipe};urp;",
        ]
    )
    try:
        local = uno.getComponentContext()
        resolver = local.ServiceManager.createInstanceWithContext(
            "com.sun.star.bridge.UnoUrlResolver", local
        )
        for attempt in range(120):
            try:
                context = resolver.resolve(
                    f"uno:pipe,name={pipe};urp;StarOffice.ComponentContext"
                )
                break
            except Exception:
                if attempt == 119:
                    raise
                time.sleep(0.5)
        desktop = context.ServiceManager.createInstanceWithContext(
            "com.sun.star.frame.Desktop", context
        )
        # Not `Hidden`: a hidden component saves no view.
        book = desktop.loadComponentFromURL(
            (out / "written.ods").as_uri(), "_blank", 0, ()
        )
        xlsx_filter = PropertyValue(Name="FilterName", Value="Calc MS Excel 2007 XML")
        book.storeToURL((out / "written.xlsx").as_uri(), (xlsx_filter,))
        book.close(True)
        try:
            desktop.terminate()
        except Exception:
            pass  # the bridge closes with LibreOffice
        server.wait(60)
    finally:
        if server.poll() is None:
            server.kill()


if __name__ == "__main__":
    if sys.argv[1:] == ["libreoffice"]:
        libreoffice()
    else:
        directory, book = sys.argv[1:]
        cases(Path(directory), Path(book))
