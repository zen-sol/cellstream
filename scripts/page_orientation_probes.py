"""The PDF that LibreOffice prints of a landscape ods (#827 11.11 R26).

`python -I scripts/page_orientation_probes.py` writes into
tests/files/libreoffice/page-orientation/ an ods of cellstream (the
`page_orientation` example), a copy without the size of the page, the PDF that
LibreOffice prints of each and, in `log.json`, the size of their pages in
points. `CELLSTREAM_SOFFICE` names another LibreOffice.
"""

import json
import os
import re
import subprocess
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
OUT = REPO / "crates/cellstream/tests/files/libreoffice/page-orientation"
SOFFICE = os.environ.get(
    "CELLSTREAM_SOFFICE", "C:/Program Files/LibreOffice/program/soffice.exe"
)


def without_size(source, target):
    with zipfile.ZipFile(source) as book, zipfile.ZipFile(target, "w") as copy:
        for info in book.infolist():
            part = book.read(info)
            if info.filename == "styles.xml":
                part, count = re.subn(rb' fo:page-(width|height)="[^"]*"', b"", part)
                assert count == 2, "no size to remove"
            copy.writestr(info, part)


def main():
    OUT.mkdir(exist_ok=True)
    cargo = ["cargo", "run", "--quiet", "--example", "page_orientation", "--", str(OUT)]
    subprocess.run(cargo, cwd=REPO, check=True)
    without_size(OUT / "written.ods", OUT / "without-size.ods")
    profile = (REPO / "target/page-orientation-profile").as_uri()
    convert = [SOFFICE, "--headless", "--norestore", f"-env:UserInstallation={profile}"]
    convert += ["--convert-to", "pdf", "--outdir", str(OUT)]
    books = ["written", "without-size"]
    for name in books:
        (OUT / f"{name}.pdf").unlink(missing_ok=True)
    subprocess.run(convert + [str(OUT / f"{n}.ods") for n in books], check=True)
    log = {}
    for name in books:
        boxes = re.findall(
            rb"/MediaBox\s*\[\s*0 0 ([\d.]+) ([\d.]+)\s*\]",
            (OUT / f"{name}.pdf").read_bytes(),
        )
        assert boxes, f"no page in {name}.pdf"
        log[name] = [[float(width), float(height)] for width, height in boxes]
    text = json.dumps(log, indent=2) + "\n"
    (OUT / "log.json").write_text(text, encoding="utf-8", newline="\n")
    print(text)


if __name__ == "__main__":
    main()
