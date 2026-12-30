# Writes crates/cellstream/tests/files/libreoffice/remove-sheets/ (#889 12.8n):
# `before.ods`, the xlsx of Excel `remove-sheets` as LibreOffice converts it,
# with two data validations added, and `after.ods`, the same without the Sheets
# of GONE, removed in LibreOffice. Driven through UNO, with the Python of
# LibreOffice:
#
#   "C:/Program Files/LibreOffice/program/python.exe" scripts/remove_sheets_probes.py
import pathlib
import subprocess
import time

import uno
from com.sun.star.beans import PropertyValue
from com.sun.star.sheet.ValidationType import CUSTOM
from com.sun.star.table import CellAddress

repo = pathlib.Path(__file__).resolve().parents[1]
files = repo / "crates/cellstream/tests/files"
out = files / "libreoffice/remove-sheets"
profile = repo / "target/active-sheet-profile"
soffice = pathlib.Path(uno.__file__).parent / "soffice.exe"
PIPE = "cellstream-remove-sheets"
GONE = ["tre", "uno"]
# The Sheet of each validation and its condition, which starts from `uno`.
RULES = [("tre", "$uno.$A$1>0"), ("cinque", "$due.$A$1>F6")]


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


def add_rule(book, sheet, condition):
    cell = book.getSheets().getByName(sheet).getCellByPosition(5, 5)
    rule = cell.Validation
    rule.Type = CUSTOM
    rule.setFormula1(condition)
    rule.setSourcePosition(CellAddress(Sheet=0, Column=5, Row=5))
    cell.Validation = rule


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

    book = load(files / "excel/remove-sheets.xlsx")
    for sheet, condition in RULES:
        add_rule(book, sheet, condition)
    save(book, out / "before.ods")
    book = load(out / "before.ods")
    for sheet in GONE:
        book.getSheets().removeByName(sheet)
    save(book, out / "after.ods")
    try:
        desktop.terminate()
    except Exception:
        pass  # the bridge closes with LibreOffice
    server.wait(60)
finally:
    if server.poll() is None:
        server.kill()
