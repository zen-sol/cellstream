# Writes crates/cellstream/tests/files/libreoffice/rename-sheets/ (#889 12.8m):
# `before.ods`, the xlsx of Excel `rename-sheets` as LibreOffice converts it,
# with links and a field added, and `after.ods`, the same after the renames of
# `rename-sheets-excel` made in LibreOffice. Driven through UNO, with the
# Python of LibreOffice:
#
#   "C:/Program Files/LibreOffice/program/python.exe" scripts/rename_sheets_probes.py
import pathlib
import subprocess
import time

import uno
from com.sun.star.beans import PropertyValue

repo = pathlib.Path(__file__).resolve().parents[1]
files = repo / "crates/cellstream/tests/files"
out = files / "libreoffice/rename-sheets"
profile = repo / "target/active-sheet-profile"
soffice = pathlib.Path(uno.__file__).parent / "soffice.exe"
PIPE = "cellstream-rename-sheets"
LINKS = ["#data", "#data.B2", "#$'data'.B2", "#total", "#use.A1"]
RENAMES = [
    ("data", "Dati 2027"),
    ("end", "Fine"),
    ("pivots", "it's"),
    ("graph", "Graph 1"),
]


def connect():
    local = uno.getComponentContext()
    resolver = local.ServiceManager.createInstanceWithContext(
        "com.sun.star.bridge.UnoUrlResolver", local
    )
    for _ in range(120):
        try:
            context = resolver.resolve(
                f"uno:pipe,name={PIPE};urp;StarOffice.ComponentContext"
            )
            return context.ServiceManager.createInstanceWithContext(
                "com.sun.star.frame.Desktop", context
            )
        except Exception:
            time.sleep(0.5)
    raise SystemExit("soffice did not answer")


def add_field(book, column, row, kind, **values):
    field = book.createInstance(f"com.sun.star.text.TextField.{kind}")
    for name, value in values.items():
        setattr(field, name, value)
    cell = book.getSheets().getByName("data").getCellByPosition(column, row)
    cell.insertTextContent(cell.createTextCursor(), field, False)


out.mkdir(exist_ok=True)
server = subprocess.Popen(
    [
        str(soffice),
        "--headless",
        "--norestore",
        f"-env:UserInstallation={profile.as_uri()}",
        f"--accept=pipe,name={PIPE};urp;",
    ]
)
try:
    desktop = connect()

    def load(path):
        # Not `Hidden`: a hidden component saves no view in `settings.xml`.
        return desktop.loadComponentFromURL(path.as_uri(), "_blank", 0, ())

    def save(book, path):
        ods = PropertyValue(Name="FilterName", Value="calc8")
        book.storeToURL(path.as_uri(), (ods,))
        book.close(True)

    book = load(files / "excel/rename-sheets.xlsx")
    for row, link in enumerate(LINKS):
        add_field(book, 30, row, "URL", URL=link, Representation="link")
    add_field(book, 31, 0, "SheetName")
    save(book, out / "before.ods")
    book = load(out / "before.ods")
    for old, new in RENAMES:
        book.getSheets().getByName(old).setName(new)
    save(book, out / "after.ods")
    try:
        desktop.terminate()
    except Exception:
        pass  # the bridge closes with LibreOffice
    server.wait(60)
finally:
    if server.poll() is None:
        server.kill()
