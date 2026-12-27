"""The encrypted files of cellstream as LibreOffice reads them (#827 11.11 R30).

`"C:/Program Files/LibreOffice/program/python.exe" scripts/encrypted_fixtures.py`
writes into tests/files/libreoffice/written-encrypted/ an xlsx and an ods of
cellstream with a password (the `encrypted` example), and what LibreOffice
saves of them in the other format, without one. Through UNO: a headless
conversion takes no password.
"""

import subprocess
import time
from pathlib import Path

PASSWORD = "p\u00e0ss\u20ac1"
# The file of cellstream, the conversion and its filter.
CONVERSIONS = [
    ("written.xlsx", "from-xlsx.ods", "calc8"),
    ("written.ods", "from-ods.xlsx", "Calc MS Excel 2007 XML"),
]


def main():
    import uno
    from com.sun.star.beans import PropertyValue

    repo = Path(__file__).resolve().parents[1]
    out = repo / "crates/cellstream/tests/files/libreoffice/written-encrypted"
    out.mkdir(exist_ok=True)
    cargo = ["cargo", "run", "--quiet", "--example", "encrypted", "--", str(out)]
    subprocess.run(cargo, cwd=repo, check=True)
    profile = repo / "target/encrypted-profile"
    pipe = "cellstream-encrypted"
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
        for source, target, filter_name in CONVERSIONS:
            book = desktop.loadComponentFromURL(
                (out / source).as_uri(),
                "_blank",
                0,
                (
                    PropertyValue(Name="Hidden", Value=True),
                    PropertyValue(Name="Password", Value=PASSWORD),
                ),
            )
            saved = PropertyValue(Name="FilterName", Value=filter_name)
            book.storeToURL((out / target).as_uri(), (saved,))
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
    main()
