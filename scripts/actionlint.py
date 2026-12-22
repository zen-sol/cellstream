"""Checks .github/workflows/ with actionlint: YAML, expressions, the names of
jobs and outputs, runners, and the inputs of the actions.

    python -I scripts/actionlint.py

Downloads the pinned release of actionlint once, checked against its SHA-256,
into target/actionlint-VERSION/. actionlint knows the inputs of an action by
its tag, not by the commit the workflows pin, so it reads each workflow with
`@<commit> # v7.0.1` as `@v7`: without this it misses an input that does not
exist, such as `phpts` of setup-php (#757 24.18). It does not read the steps
of the composite actions in .github/actions/, only the inputs given to them.
"""

import hashlib
import io
import platform
import re
import subprocess
import sys
import tarfile
import urllib.request
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VERSION = "1.7.12"
# From actionlint_1.7.12_checksums.txt of the release.
ARCHIVES = {
    "win32": (
        "windows_amd64.zip",
        "6e7241b51e6817ea6a047693d8e6fed13b31819c9a0dd6c5a726e1592d22f6e9",
    ),
    "linux": (
        "linux_amd64.tar.gz",
        "8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8",
    ),
}


def binary():
    """The path of actionlint, downloaded when it is not there yet."""
    if sys.platform not in ARCHIVES or platform.machine() not in ("AMD64", "x86_64"):
        sys.exit("actionlint: only on Windows and Linux x86_64")
    name = "actionlint.exe" if sys.platform == "win32" else "actionlint"
    path = ROOT / "target" / f"actionlint-{VERSION}" / name
    if path.exists():
        return path
    suffix, sha256 = ARCHIVES[sys.platform]
    url = (
        "https://github.com/rhysd/actionlint/releases/download/"
        f"v{VERSION}/actionlint_{VERSION}_{suffix}"
    )
    with urllib.request.urlopen(url, timeout=60) as response:
        archive = response.read()
    if hashlib.sha256(archive).hexdigest() != sha256:
        sys.exit(f"actionlint: wrong SHA-256 of {url}")
    if suffix.endswith(".zip"):
        content = zipfile.ZipFile(io.BytesIO(archive)).read(name)
    else:
        content = tarfile.open(fileobj=io.BytesIO(archive)).extractfile(name).read()
    path.parent.mkdir(parents=True, exist_ok=True)
    # Renamed when whole: a cut write would look like the binary next time.
    partial = path.with_suffix(".part")
    partial.write_bytes(content)
    partial.chmod(0o755)
    partial.replace(path)
    return path


def with_tags(workflow):
    """`workflow` with the major tag of each action in place of its commit."""
    return re.sub(r"@[0-9a-f]{40} # v?(\d+)\.[\d.]+", r"@v\1", workflow)


def lint(name, workflow):
    """The errors of `workflow`, as if it was the file `name` of the repo."""
    run = subprocess.run(
        # No shellcheck nor pyflakes: only some machines have them.
        [binary(), "-no-color", "-oneline", "-shellcheck=", "-pyflakes=",
         "-stdin-filename", f".github/workflows/{name}", "-"],
        input=with_tags(workflow).encode("utf8"),
        capture_output=True,
        cwd=ROOT,
    )
    if run.returncode not in (0, 1):
        sys.exit(f"actionlint: {run.stderr.decode('utf8', 'replace')}")
    return run.stdout.decode("utf8").splitlines()


def self_check():
    """The error of 24.18: an input that setup-php ignores."""
    bad = """on: push
jobs:
  php:
    runs-on: ubuntu-24.04
    steps:
      - uses: shivammathur/setup-php@c91f2a269170e088f7ac26baf75b2ed61772ce8a # 2.41.0
        with:
          phpts: zts
"""
    errors = lint("self-check.yml", bad)
    assert len(errors) == 1 and '"phpts" is not defined' in errors[0], errors


if __name__ == "__main__":
    self_check()
    errors = []
    for path in sorted((ROOT / ".github" / "workflows").glob("*.yml")):
        errors += lint(path.name, path.read_text(encoding="utf8"))
    if errors:
        sys.exit("\n".join(errors))
    print("ok")
