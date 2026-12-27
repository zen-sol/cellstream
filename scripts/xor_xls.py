"""An xls saved in clear by Excel, obfuscated with XOR in place (#827 11.11 R31).

`python -I scripts/xor_xls.py CLEAR.xls OUT.xls PASSWORD`

Excel 16 writes the XOR obfuscation ([MS-OFFCRYPTO] 2.3.7) only when it saves
in place a file that already has it: this is that file, which
`make-fixtures.ps1 -Only ciphers` opens and saves. The `FilePass` takes the
room of the records after the `BOF`, so that nothing moves.
"""

import re
import struct
import sys
from pathlib import Path

# The tables of [MS-OFFCRYPTO] 2.3.7.2, as the Core has them.
CORE = Path(__file__).parents[1] / "crates/cellstream/src/xls/decrypt.rs"

# BOF, FilePass and InterfaceHdr stay in clear ([MS-XLS] 2.2.10), and the
# first 4 bytes of a BoundSheet8.
CLEAR = {0x0809, 0x002F, 0x00E1}
BOUND_SHEET = 0x0085


def table(name):
    text = CORE.read_text(encoding="utf-8")
    body = re.search(rf"const {name}:[^=]*= \[(.*?)\];", text, re.S)[1]
    return [int(number, 16) for number in re.findall(r"0x[0-9A-F]+", body)]


def verifier(password):
    value = 0
    for byte in reversed(bytes([len(password)]) + password):
        value = ((value >> 14) & 1 | (value << 1) & 0x7FFF) ^ byte
    return value ^ 0xCE4B


def key(password):
    matrix = table("MATRIX")
    value = table("INITIAL_CODE")[len(password) - 1]
    element = len(matrix) - 1
    for byte in reversed(password):
        for bit in range(6, -1, -1):
            if byte >> bit & 1:
                value ^= matrix[element]
            element -= 1
    return value


def array(password):
    pair = struct.pack("<H", key(password))
    padded = (password + bytes(table("PAD")))[:16]
    mixed = [byte ^ pair[at % 2] for at, byte in enumerate(padded)]
    return [(byte >> 1 | byte << 7) & 0xFF for byte in mixed]


def records(data):
    """The position, the type and the data of each record."""
    at = 0
    while at + 4 <= len(data):
        kind, size = struct.unpack_from("<HH", data, at)
        if kind == 0:
            return
        yield at, kind, data[at + 4 : at + 4 + size]
        at += 4 + size


def main():
    source, target, password = sys.argv[1:]
    password = password.encode("cp1252")
    file = bytearray(Path(source).read_bytes())
    # shortcut: the Workbook stream is taken to be in contiguous sectors, as
    # Excel writes a new file.
    start = file.index(bytes.fromhex("0908100000060500"))
    stream = bytearray(file[start:])
    head = list(records(bytes(stream[:152])))
    kinds = [kind for _, kind, _ in head]
    if kinds != [0x0809, 0x00E1, 0x00C1, 0x00E2, 0x005C]:
        sys.exit(f"not the records of Excel after the BOF: {kinds}")
    (_, _, mms), (_, _, access) = head[2], head[4]
    file_pass = struct.pack("<HHHHH", 0x2F, 6, 0, key(password), verifier(password))
    # InterfaceHdr goes away with its InterfaceEnd: Excel refuses it alone.
    stream[20:152] = (
        file_pass
        + struct.pack("<HH", 0x5C, 112)
        + access
        + struct.pack("<HH", 0xC1, 2)
        + mms
    )
    cipher = array(password)
    end = 0
    # The globals and the Sheets, each from its BOF to its EOF.
    for at, kind, data in list(records(bytes(stream))):
        if kind not in CLEAR:
            for offset in range(4 if kind == BOUND_SHEET else 0, len(data)):
                position = at + 4 + offset
                rotated = data[offset] << 5 | data[offset] >> 3
                stream[position] = (rotated & 0xFF) ^ cipher[(position + len(data)) % 16]
        end = at + 4 + len(data)
    file[start : start + end] = stream[:end]
    Path(target).write_bytes(file)


if __name__ == "__main__":
    main()
