"""What LibreOffice does with a Cached Result beside an empty paragraph
(#827 11.4g, 11.11 R29).

`python -I scripts/empty_paragraph_probes.py` writes into
tests/files/libreoffice/empty-paragraph/ an ods by hand, the Formula `="a"`
with `zz` in cache three times in one row (its text in `<text:p>`, no
paragraph, an empty `<text:p/>`), and the xlsx that LibreOffice makes of it
while told never to recalculate. It recalculates a numeric, Bool or Duration
Formula of an ods anyway, so only a String one shows the difference.
`CELLSTREAM_SOFFICE` names another LibreOffice.
"""

import os
import subprocess
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
OUT = REPO / "crates/cellstream/tests/files/libreoffice/empty-paragraph"
SOFFICE = os.environ.get(
    "CELLSTREAM_SOFFICE", "C:/Program Files/LibreOffice/program/soffice.exe"
)
ODF = "urn:oasis:names:tc:opendocument:xmlns"
MIME = "application/vnd.oasis.opendocument.spreadsheet"
# Never recalculate an ods when it opens.
PROFILE = """<?xml version="1.0" encoding="UTF-8"?>
<oor:items xmlns:oor="http://openoffice.org/2001/registry" xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<item oor:path="/org.openoffice.Office.Calc/Formula/Load"><prop oor:name="ODFRecalcMode" oor:op="fuse"><value>1</value></prop></item>
</oor:items>
"""


def write(path):
    cells = "".join(
        '<table:table-cell table:formula="of:=&quot;a&quot;" office:value-type="string" '
        f'office:string-value="zz">{paragraph}</table:table-cell>'
        for paragraph in ("<text:p>zz</text:p>", "", "<text:p/>")
    )
    content = (
        f'<?xml version="1.0" encoding="UTF-8"?><office:document-content xmlns:office="{ODF}:office:1.0" '
        f'xmlns:table="{ODF}:table:1.0" xmlns:text="{ODF}:text:1.0" xmlns:of="{ODF}:of:1.2" office:version="1.4">'
        '<office:body><office:spreadsheet><table:table table:name="empty">'
        f"<table:table-row>{cells}</table:table-row>"
        "</table:table></office:spreadsheet></office:body></office:document-content>"
    )
    manifest = (
        f'<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="{ODF}:manifest:1.0" manifest:version="1.4">'
        f'<manifest:file-entry manifest:full-path="/" manifest:media-type="{MIME}"/>'
        '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>'
        "</manifest:manifest>"
    )
    with zipfile.ZipFile(path, "w") as book:
        for name, data in [
            ("mimetype", MIME),
            ("content.xml", content),
            ("META-INF/manifest.xml", manifest),
        ]:
            # A fixed date, so a new run writes the same bytes.
            book.writestr(zipfile.ZipInfo(name), data)


def main():
    OUT.mkdir(exist_ok=True)
    write(OUT / "source.ods")
    profile = REPO / "target/empty-paragraph-profile"
    (profile / "user").mkdir(parents=True, exist_ok=True)
    (profile / "user/registrymodifications.xcu").write_text(PROFILE, encoding="utf-8")
    (OUT / "source.xlsx").unlink(missing_ok=True)
    convert = [SOFFICE, "--headless", "--norestore", f"-env:UserInstallation={profile.as_uri()}"]
    convert += ["--convert-to", "xlsx:Calc Office Open XML", "--outdir", str(OUT)]
    subprocess.run(convert + [str(OUT / "source.ods")], check=True)


if __name__ == "__main__":
    main()
