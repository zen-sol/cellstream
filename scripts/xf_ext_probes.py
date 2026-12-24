"""Writes the xls of the fixtures `xf-ext` (#792 10.9 R17): variants of a
workbook that Excel saved, each with the `XFCRC`, `XFExt` or `Theme` records of
one rule of spec §9.2. Excel opens each and saves it as xlsx.

Usage: python -I scripts/xf_ext_probes.py BASE.xls OUT_DIR

BASE.xls is what `make-fixtures.ps1 -Only xf-ext` types into Excel: column B a
fill, C a font colour, D a left border, E1 a theme fill, one row per case of a
Cell. The rules of the whole workbook have one file each, those of a Cell are
all in `cells.xls`.
"""

import copy
import struct
import sys
from pathlib import Path

END_OF_CHAIN, FAT_SECTOR, FREE = 0xFFFFFFFE, 0xFFFFFFFD, 0xFFFFFFFF
BOUND_SHEET, XF, XF_CRC, XF_EXT, THEME, LABEL_SST = 0x85, 0xE0, 0x87C, 0x87D, 0x896, 0xFD
# Offsets into the data of XFCRC and XFExt ([MS-XLS] 2.4.354, 2.4.355).
CXFS, CRC, IXFE, CEXTS, RG_EXT = 14, 16, 14, 18, 20
FILL, LEFT, FONT = 0x04, 0x09, 0x0D
# Of columns B, C and D: the property of the XFExt of the cell.
PROPERTIES = {1: FILL, 2: FONT, 3: LEFT}


def workbook_stream(data):
    """The `Workbook` stream of a compound file as Excel writes it: 512-byte
    sectors, a FAT the header lists, a stream too long for the mini stream."""

    def sector(at):
        return data[(at + 1) * 512 : (at + 2) * 512]

    fat_count, directory = struct.unpack_from("<II", data, 44)
    assert fat_count <= 109
    fat = []
    for at in struct.unpack_from(f"<{fat_count}I", data, 76):
        fat += struct.unpack("<128I", sector(at))

    def chain(at):
        parts = []
        while at != END_OF_CHAIN:
            # A chain longer than the FAT has a cycle (a damaged file).
            if len(parts) > len(fat):
                raise SystemExit("a cycle in the FAT")
            parts.append(sector(at))
            at = fat[at]
        return b"".join(parts)

    entries = chain(directory)
    for at in range(0, len(entries), 128):
        length = struct.unpack_from("<H", entries, at + 64)[0]
        if entries[at : at + max(length - 2, 0)].decode("utf-16le") == "Workbook":
            start, size = struct.unpack_from("<II", entries, at + 116)
            assert size >= 4096
            return chain(start)[:size]
    raise SystemExit("no Workbook stream")


def compound_file(stream):
    """A compound file with `Workbook` as its only stream."""
    stream = stream.ljust(max(4096, len(stream)), b"\0")
    sectors = (len(stream) + 511) // 512
    fats = 1
    while fats * 128 < sectors + 1 + fats:
        fats += 1
    assert fats <= 109
    fat = [*range(1, sectors), END_OF_CHAIN, END_OF_CHAIN, *[FAT_SECTOR] * fats]
    fat += [FREE] * (fats * 128 - len(fat))

    def entry(name, kind, child, start, size):
        utf16 = (name + "\0").encode("utf-16le") if name else b""
        head = struct.pack("<HBBIII", len(utf16), kind, 1, FREE, FREE, child)
        return utf16.ljust(64, b"\0") + head + b"\0" * 36 + struct.pack("<IQ", start, size)

    directory = (
        entry("Root Entry", 5, 1, END_OF_CHAIN, 0)
        + entry("Workbook", 2, FREE, 0, len(stream))
        + entry("", 0, FREE, 0, 0) * 2
    )
    header = bytes.fromhex("d0cf11e0a1b11ae1") + b"\0" * 16
    header += struct.pack("<HHHHH6x9I", 0x3E, 3, 0xFFFE, 9, 6, 0, fats, sectors, 0, 4096, END_OF_CHAIN, 0, END_OF_CHAIN, 0)
    header += struct.pack("<109I", *range(sectors + 1, sectors + 1 + fats), *[FREE] * (109 - fats))
    return header + stream.ljust(sectors * 512, b"\0") + directory + struct.pack(f"<{len(fat)}I", *fat)


def records(stream):
    """`[type, data, offset in the source]` of each record."""
    found, at = [], 0
    while at + 4 <= len(stream):
        kind, size = struct.unpack_from("<HH", stream, at)
        if kind == 0 and size == 0:
            break
        found.append([kind, bytearray(stream[at + 4 : at + 4 + size]), at])
        at += 4 + size
    return found


def build(found):
    """The stream again, without INDEX and DBCELL, which hold offsets that no
    one would update, and with the offsets of the BoundSheet8 records."""
    found = [record for record in found if record[0] not in (0x20B, 0xD7)]
    moved, at = {}, 0
    for _, data, source in found:
        moved[source] = at
        at += 4 + len(data)
    parts = []
    for kind, data, _ in found:
        if kind == BOUND_SHEET:
            data = struct.pack("<I", moved[struct.unpack_from("<I", data)[0]]) + data[4:]
        parts.append(struct.pack("<HH", kind, len(data)) + bytes(data))
    return b"".join(parts)


def only(found, kind):
    return next(record for record in found if record[0] == kind)


def xf_index(found, row, column):
    """The XF of the text cell at `row`, `column`, from 0."""
    for kind, data, _ in found:
        if kind == LABEL_SST and struct.unpack_from("<HH", data) == (row, column):
            return struct.unpack_from("<H", data, 4)[0]
    raise SystemExit(f"no text in row {row} column {column}")


def xf_ext(found, row, column):
    index = xf_index(found, row, column)
    return next(r for r in found if r[0] == XF_EXT and struct.unpack_from("<H", r[1], IXFE)[0] == index)


def color(kind, value=0):
    """A FullColorExt ([MS-XLS] 2.5.155) without a tint."""
    return struct.pack("<HhI8x", kind, 0, value)


def with_property(record, kind, value):
    """A copy of the XFExt `record` with the one property `kind`."""
    data = record[1][:CEXTS] + struct.pack("<HHH", 1, kind, 4 + len(value)) + value
    return [XF_EXT, data, None]


def wrong_crc(found):
    only(found, XF_CRC)[1][CRC] ^= 1


def wrong_count(found):
    only(found, XF_CRC)[1][CXFS] ^= 1


def no_crc(found):
    found.remove(only(found, XF_CRC))


def ext_first(found):
    # Only the XFExt of B1 comes before the XF records and the XFCRC.
    record = xf_ext(found, 0, 1)
    found.remove(record)
    found.insert(found.index(only(found, XF)), record)


def two_crc(found, bad_first):
    at = found.index(only(found, XF_CRC))
    bad = [XF_CRC, bytearray(found[at][1]), None]
    bad[1][CRC] ^= 1
    found.insert(at if bad_first else at + 1, bad)


def empty_theme(found, version):
    record = only(found, THEME)
    record[1] = record[1][:12] + struct.pack("<I", version)


def cells(found):
    green = color(2, 0xFF00FF00)

    def add_after(row, column, kind, value):
        record = xf_ext(found, row, column)
        found.insert(found.index(record) + 1, with_property(record, kind, value))

    def replace(row, column, value):
        record = xf_ext(found, row, column)
        record[1] = with_property(record, PROPERTIES[column], value)[1]

    for column, kind in PROPERTIES.items():
        # Row 2: a second XFExt with the same property.
        add_after(1, column, kind, green)
        # Row 3: a second XFExt with another property only. Excel shows it
        # in B, which keeps its fill; C and D have no fill to give it to.
        add_after(2, column, FONT if kind == FILL else FILL, green)
        # Rows 4 and 5: automatic, as xclrType 0 and 4.
        replace(3, column, color(0))
        replace(4, column, color(4))
    # B2 has the first Font, that of Normal: Excel ignores the font colour
    # of its XFExt.
    add_after(1, 1, FONT, green)


CASES = {
    "crc": wrong_crc,
    "count": wrong_count,
    "no-crc": no_crc,
    "ext-first": ext_first,
    "two-crc-bad-first": lambda found: two_crc(found, True),
    "two-crc-bad-last": lambda found: two_crc(found, False),
    "theme-124226": lambda found: empty_theme(found, 124226),
    "theme-123820": lambda found: empty_theme(found, 123820),
    "cells": cells,
}


def main(base, out):
    source = records(workbook_stream(Path(base).read_bytes()))
    for name, change in CASES.items():
        found = copy.deepcopy(source)
        # A record that `change` adds has no source offset: no BoundSheet8
        # points at it.
        change(found)
        for at, record in enumerate(found):
            if record[2] is None:
                record[2] = -1 - at
        (Path(out) / f"{name}.xls").write_bytes(compound_file(build(found)))


if __name__ == "__main__":
    main(*sys.argv[1:])
