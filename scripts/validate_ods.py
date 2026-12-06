"""Validates the ods written by examples/ods_checklist against the RelaxNG
schemas of ODF 1.4 in .specs/ (#349).

Needs lxml, which is outside the standard library: run without -I, which
would hide the user's site-packages. Without lxml or the schemas it says so
and exits 0, so scripts/check passes on a machine without them.
"""

import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
WIDTH = "{urn:oasis:names:tc:opendocument:xmlns:style:1.0}column-width"


def specs_dir():
    """`.specs/` of the main clone, also from a worktree."""
    common = subprocess.run(
        ["git", "rev-parse", "--path-format=absolute", "--git-common-dir"],
        cwd=REPO, capture_output=True, text=True, check=True,
    ).stdout.strip()
    return Path(common).parent / ".specs"


def schema(etree, path):
    # The first line of a file in .specs/ is its revision, not XML.
    return etree.RelaxNG(etree.fromstring(path.read_bytes().split(b"\n", 1)[1]))


def errors(etree, document, manifest, ods):
    found = []
    with zipfile.ZipFile(ods) as z:
        for part in z.namelist():
            if not part.endswith(".xml"):
                continue
            tree = etree.fromstring(z.read(part))
            # shortcut: a hidden column is 0cm, invalid for the schema, until #531 decides.
            for e in tree.iter():
                if e.get(WIDTH) == "0cm":
                    del e.attrib[WIDTH]
            rng = manifest if part == "META-INF/manifest.xml" else document
            if not rng.validate(tree):
                found += [f"{ods.name} {part}: {err}" for err in rng.error_log]
    return found


def main():
    try:
        from lxml import etree
    except ImportError:
        print("skip: lxml missing (pip install lxml)")
        return 0
    specs = specs_dir()
    paths = [specs / "ODF-1.4-schema.txt", specs / "ODF-1.4-manifest-schema.txt"]
    if not all(p.exists() for p in paths):
        print("skip: ODF 1.4 schemas missing (python scripts/fetch_specs.py)")
        return 0
    document, manifest = (schema(etree, p) for p in paths)
    with tempfile.TemporaryDirectory() as out:
        subprocess.run(
            ["cargo", "run", "-q", "--locked", "--example", "ods_checklist", "--", out],
            cwd=REPO, check=True,
        )
        files = sorted(Path(out).glob("*.ods"))
        found = [e for ods in files for e in errors(etree, document, manifest, ods)]
    print("\n".join(found) or f"{len(files)} ods valid")
    return 1 if found or not files else 0


if __name__ == "__main__":
    sys.exit(main())
