# Writes crates/cellstream/tests/files/libreoffice/active-sheet/ (#827 11.11 R24):
# `active.ods`, three Sheets with the second one active, and `hidden-2.ods` and
# `hidden-3.ods`, its copies with the active Sheet hidden, each with the xlsx
# that LibreOffice converts it to. LibreOffice cannot save such an ods itself:
# it makes another Sheet active. A headless conversion does not save the view,
# so it is driven through UNO, with its own Python:
#
#   "C:/Program Files/LibreOffice/program/python.exe" scripts/active_sheet_probes.py
import pathlib
import subprocess
import time
import zipfile

import uno
from com.sun.star.beans import PropertyValue

repo = pathlib.Path(__file__).resolve().parents[1]
out = repo / "crates/cellstream/tests/files/libreoffice/active-sheet"
profile = repo / "target/active-sheet-profile"
soffice = pathlib.Path(uno.__file__).parent / "soffice.exe"
PIPE = "cellstream-active-sheet"


def args(**values):
    return tuple(PropertyValue(Name=k, Value=v) for k, v in values.items())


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


def hide(name, sheet):
    """`active.ods` with `sheet` hidden and active."""
    hidden = (
        '<style:style style:name="hidden" style:family="table">'
        '<style:table-properties table:display="false"/></style:style>'
    )
    with zipfile.ZipFile(out / "active.ods") as source:
        with zipfile.ZipFile(out / name, "w", zipfile.ZIP_DEFLATED) as target:
            for info in source.infolist():
                data = source.read(info)
                if info.filename == "content.xml":
                    text = data.decode()
                    old = f'table:name="{sheet}" table:style-name="ta1"'
                    assert old in text
                    text = text.replace(old, old.replace("ta1", "hidden"))
                    end = "</office:automatic-styles>"
                    data = text.replace(end, hidden + end).encode()
                elif info.filename == "settings.xml":
                    text = data.decode()
                    active = '"ActiveTable" config:type="string">'
                    assert active + "S2<" in text
                    data = text.replace(active + "S2<", active + sheet + "<").encode()
                target.writestr(info, data)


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

    def load(url):
        # Not `Hidden`: a hidden component saves no view in `settings.xml`.
        return desktop.loadComponentFromURL(url, "_blank", 0, ())

    book = load("private:factory/scalc")
    sheets = book.getSheets()
    sheets.getByIndex(0).setName("S1")
    for at, name in ((1, "S2"), (2, "S3")):
        sheets.insertNewByName(name, at)
    for at in range(3):
        sheets.getByIndex(at).getCellByPosition(0, 0).setValue(at + 1)
    book.getCurrentController().setActiveSheet(sheets.getByName("S2"))
    book.storeToURL((out / "active.ods").as_uri(), args(FilterName="calc8"))
    book.close(True)
    for sheet in ("S2", "S3"):
        name = f"hidden-{sheet[1]}"
        hide(f"{name}.ods", sheet)
        book = load((out / f"{name}.ods").as_uri())
        shown = book.getCurrentController().getActiveSheet().getName()
        print(f"{name}.ods: {sheet} hidden and active, LibreOffice opens {shown}")
        book.storeToURL(
            (out / f"{name}.xlsx").as_uri(), args(FilterName="Calc MS Excel 2007 XML")
        )
        book.close(True)
    try:
        desktop.terminate()
    except Exception:
        pass  # the bridge closes with LibreOffice
    server.wait(60)
finally:
    if server.poll() is None:
        server.kill()
