"""Download the public specifications cellstream cites and keep their text.

    python scripts/fetch_specs.py            every missing specification
    python scripts/fetch_specs.py MS-XLS     only the named ones
    python scripts/fetch_specs.py --refresh  download again, even if present

Writes .specs/<NAME>.txt in the main clone (ignored by git, shared by the
worktrees). The first line names the
revision and the source; numbered headings start their line with the
section number, so `grep -n "^2\\.4\\.265 " .specs/MS-XLS.txt` finds a
section. The ECMA-376 parts need pypdf (`python -m pip install --user pypdf`).
"""

import html
import io
import re
import subprocess
import sys
import urllib.request
import zipfile
from pathlib import Path

def specs_dir():
    """.specs/ in the main clone, shared by every worktree of it."""
    common = subprocess.run(
        ["git", "rev-parse", "--path-format=absolute", "--git-common-dir"],
        cwd=Path(__file__).resolve().parent,
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()
    return Path(common).parent / ".specs"

OFFICE = "https://officeprotocoldocs-f5hpbjgea6b8gneq.b02.azurefd.net/files"
WINDOWS = "https://winprotocoldocs-bhdugrdyduf5h2e4.b02.azurefd.net"
# The [MS-*] documents cited in the code and the spec, by publisher site.
MS_DOCS = {
    "MS-XLS": OFFICE,
    "MS-XLSX": OFFICE,
    "MS-CFB": WINDOWS,
    "MS-OI29500": OFFICE,
    "MS-OLEPS": WINDOWS,
    "MS-OFFCRYPTO": OFFICE,
    "MS-OSHARED": OFFICE,
    "MS-DTYP": WINDOWS,
    "MS-UCODEREF": WINDOWS,
}
ECMA_BASE = "https://ecma-international.org/wp-content/uploads"
ECMA_DOCS = {
    "ECMA-376-1": "ECMA-376-1_5th_edition_december_2016.zip",
    "ECMA-376-2": "ECMA-376-2_5th_edition_december_2021.zip",
}


def fetch(url):
    request = urllib.request.Request(url, headers={"User-Agent": "spec-fetch"})
    with urllib.request.urlopen(request, timeout=300) as response:
        return response.read()


def latest_ms_docx(name):
    """The revision and DOCX URL of the newest item of the document's feed."""
    feed = fetch(f"{MS_DOCS[name]}/{name}/%5b{name}%5d.rss").decode("utf-8-sig")
    item = feed.split("<item>", 1)[1]
    revision = re.search(r"Revision:&lt;/b&gt; ([\d.]+)", item).group(1)
    docx = re.search(r'href="([^"]+\.docx)"', item).group(1)
    # Older feeds still link a retired host that answers 409.
    docx = docx.replace(
        "https://winprotocoldoc.blob.core.windows.net/productionwindowsarchives", WINDOWS
    )
    return revision, docx.replace("[", "%5b").replace("]", "%5d")


PARAGRAPH = re.compile(r"<w:p[ >].*?</w:p>", re.S)
TEXT = re.compile(r"<w:t(?: [^>]*)?>(.*?)</w:t>|<w:(tab|br)/>", re.S)
INSTRUCTION = re.compile(r"<w:instrText[^>]*>(.*?)</w:instrText>", re.S)
BOOKMARK = re.compile(r'<w:bookmarkStart [^>]*w:name="(_Toc\d+)"')
SECTION = re.compile(r"^(\d+(?:\.\d+)*)")


def docx_text(data):
    """The text of a DOCX, one paragraph per line, with section numbers.

    The [MS-*] DOCX number their headings automatically: the number is
    only in the table of contents, whose entries point (PAGEREF _Toc...) at
    a bookmark on the heading. The numbers go back onto the headings.
    """
    xml = zipfile.ZipFile(io.BytesIO(data)).read("word/document.xml").decode("utf8")
    paragraphs = []
    numbers = {}
    for match in PARAGRAPH.finditer(xml):
        p = match.group(0)
        text = "".join(t if t else "\t" for t, _ in TEXT.findall(p))
        text = html.unescape(text)
        refs = re.findall(r"PAGEREF (_Toc\d+)", " ".join(INSTRUCTION.findall(p)))
        number = SECTION.match(text)
        if refs and number:
            numbers[refs[0]] = number.group(1)
            continue  # a table of contents entry
        paragraphs.append((BOOKMARK.findall(p), text))
    lines = []
    for bookmarks, text in paragraphs:
        number = next((numbers[b] for b in bookmarks if b in numbers), None)
        lines.append(f"{number} {text}" if number else text)
    return "\n".join(lines) + "\n"


def pdf_text(data):
    try:
        from pypdf import PdfReader
    except ImportError:
        raise RuntimeError("pypdf is missing: python -m pip install --user pypdf") from None
    archive = zipfile.ZipFile(io.BytesIO(data))
    pdf = next(n for n in archive.namelist() if n.lower().endswith(".pdf"))
    reader = PdfReader(io.BytesIO(archive.read(pdf)))
    return "\n".join(page.extract_text() or "" for page in reader.pages) + "\n"


def main(args):
    refresh = "--refresh" in args
    known = list(MS_DOCS) + list(ECMA_DOCS)
    names = [a for a in args if not a.startswith("--")] or known
    unknown = [n for n in names if n not in known]
    if unknown:
        sys.exit(f"unknown: {', '.join(unknown)}; known: {', '.join(known)}")
    directory = specs_dir()
    directory.mkdir(exist_ok=True)
    failed = False
    for name in names:
        target = directory / f"{name}.txt"
        if target.exists() and not refresh:
            print(f"have {name}")
            continue
        try:
            if name in MS_DOCS:
                revision, url = latest_ms_docx(name)
                head = f"[{name}] revision {revision}, {url}"
                text = docx_text(fetch(url))
            else:
                url = f"{ECMA_BASE}/{ECMA_DOCS[name]}"
                head = f"[{name}] {ECMA_DOCS[name].removesuffix('.zip')}, {url}"
                text = pdf_text(fetch(url))
        except Exception as error:  # report and go on with the others
            print(f"FAIL {name}: {error}")
            failed = True
            continue
        target.write_text(f"{head}\n{text}", encoding="utf8", newline="\n")
        print(f"got  {name}: {head}")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main(sys.argv[1:])
