"""Checks how scripts/duplicate_consts.py compares the versions pinned in two files."""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from duplicate_consts import different_pins  # noqa: E402

SHA = "564e8ef1c09f08d3e3244b652e61379ee5153a8ea014debce0490ac9f81ec8de"
FILES = {
    "rust-toolchain-windows": "nightly-2026-11-12\r\n",
    "fuzz/rust-toolchain.toml": '# the nightly\n[toolchain]\nchannel = "nightly-2026-11-12"\n',
    ".github/workflows/build.yml": f"""
              curl -fsSLo /usr/local/bin/composer https://getcomposer.org/download/2.11.4/composer.phar
              echo "{SHA}  /usr/local/bin/composer" | sha256sum -c -
""",
    "scripts/windows-php.ps1": f"""
# from https://getcomposer.org/download/<version>/composer.phar.sha256sum
$composer = @{{
    Version = '2.11.4'
    Sha     = '{SHA}'
}}
$llvm = @{{
    Version = '23.1.7'
    Sha     = '{"3" * 64}'
}}
""",
}


def pins(path, old, new):
    """The messages when `old` is `new` in the file at `path`."""
    assert old in FILES[path], (path, old)
    return different_pins({**FILES, path: FILES[path].replace(old, new)}.__getitem__)


assert different_pins(FILES.__getitem__) == []
assert pins("rust-toolchain-windows", "11-12", "11-13") == [
    "nightly: nightly-2026-11-13 in rust-toolchain-windows, "
    "nightly-2026-11-12 in fuzz/rust-toolchain.toml"
]
assert pins("scripts/windows-php.ps1", "2.11.4", "2.11.5") == [
    "Composer version: 2.11.4 in .github/workflows/build.yml, 2.11.5 in scripts/windows-php.ps1"
]
[message] = pins(".github/workflows/build.yml", SHA, "0" * 64)
assert message.startswith("Composer SHA256: 0000"), message
# A pin that is no longer where the script looks for it is not an agreement.
assert pins("fuzz/rust-toolchain.toml", "channel", "toolchain") == [
    "nightly: nightly-2026-11-12 in rust-toolchain-windows, not found in fuzz/rust-toolchain.toml"
]
print("ok")
