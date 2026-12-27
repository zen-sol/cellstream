"""What LibreOffice does with the colour of a text style whose parent asks for
the colour of the window (#827 11.9, 11.11 R35).

`python -I scripts/window_color_probes.py` writes into
tests/files/libreoffice/window-color/ an ods by hand, three red Cells each
with `ab` and a span `cd`, and the xlsx that LibreOffice makes of it. The
span of A1 has a `fo:color` and a parent with
`style:use-window-font-color="true"`, that of B1 has both in one style, that
of C1 only the parent. `CELLSTREAM_SOFFICE` names another LibreOffice.
"""

import os
import subprocess
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
OUT = REPO / "crates/cellstream/tests/files/libreoffice/window-color"
SOFFICE = os.environ.get(
    "CELLSTREAM_SOFFICE", "C:/Program Files/LibreOffice/program/soffice.exe"
)
ODF = "urn:oasis:names:tc:opendocument:xmlns"
MIME = "application/vnd.oasis.opendocument.spreadsheet"
NS = (
    f'xmlns:office="{ODF}:office:1.0" xmlns:table="{ODF}:table:1.0" '
    f'xmlns:text="{ODF}:text:1.0" xmlns:style="{ODF}:style:1.0" '
    f'xmlns:fo="{ODF}:xsl-fo-compatible:1.0" office:version="1.4"'
)
WINDOW = 'style:use-window-font-color="true"'
GREEN = 'fo:color="#00ff00"'


def text_style(name, properties, parent=""):
    parent = parent and f' style:parent-style-name="{parent}"'
    return (
        f'<style:style style:name="{name}" style:family="text"{parent}>'
        f"<style:text-properties {properties}/></style:style>"
    )


def write(path):
    xml = '<?xml version="1.0" encoding="UTF-8"?>'
    styles = (
        f"{xml}<office:document-styles {NS}><office:styles>"
        f'{text_style("Window", WINDOW)}</office:styles></office:document-styles>'
    )
    automatic = (
        '<style:style style:name="ce1" style:family="table-cell">'
        '<style:text-properties fo:color="#ff0000"/></style:style>'
        + text_style("Child", GREEN, "Window")
        + text_style("Both", f"{WINDOW} {GREEN}")
        + text_style("Heir", 'fo:font-style="italic"', "Window")
    )
    cells = "".join(
        '<table:table-cell table:style-name="ce1" office:value-type="string">'
        f'<text:p>ab<text:span text:style-name="{name}">cd</text:span></text:p>'
        "</table:table-cell>"
        for name in ("Child", "Both", "Heir")
    )
    content = (
        f"{xml}<office:document-content {NS}>"
        f"<office:automatic-styles>{automatic}</office:automatic-styles>"
        '<office:body><office:spreadsheet><table:table table:name="colour">'
        f"<table:table-row>{cells}</table:table-row>"
        "</table:table></office:spreadsheet></office:body></office:document-content>"
    )
    manifest = (
        f'{xml}<manifest:manifest xmlns:manifest="{ODF}:manifest:1.0" manifest:version="1.4">'
        f'<manifest:file-entry manifest:full-path="/" manifest:media-type="{MIME}"/>'
        '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>'
        '<manifest:file-entry manifest:full-path="styles.xml" manifest:media-type="text/xml"/>'
        "</manifest:manifest>"
    )
    with zipfile.ZipFile(path, "w") as book:
        for name, data in [
            ("mimetype", MIME),
            ("content.xml", content),
            ("styles.xml", styles),
            ("META-INF/manifest.xml", manifest),
        ]:
            # A fixed date, so a new run writes the same bytes.
            book.writestr(zipfile.ZipInfo(name), data)


def main():
    OUT.mkdir(exist_ok=True)
    write(OUT / "source.ods")
    profile = REPO / "target/window-color-profile"
    (OUT / "source.xlsx").unlink(missing_ok=True)
    convert = [SOFFICE, "--headless", "--norestore", f"-env:UserInstallation={profile.as_uri()}"]
    convert += ["--convert-to", "xlsx:Calc Office Open XML", "--outdir", str(OUT)]
    subprocess.run(convert + [str(OUT / "source.ods")], check=True)


if __name__ == "__main__":
    main()
