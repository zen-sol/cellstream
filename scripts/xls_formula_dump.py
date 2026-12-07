"""Dump the formula records of an xls file saved by Excel.

Usage: python -I scripts/xls_formula_dump.py formula-probes.xls > formula-probes-dump.txt

Prints the SupBook, ExternName, ExternSheet and Lbl records, then each
Formula record with its fields and Rgce, followed by its String and Continue
records (spec §9.2, issue #106), and by its ShrFmla, Array or Table
record. Line N of the Formula records is probe N of
Build-FormulaProbes (or Build-FormulaNames) in make-fixtures.ps1 (row rN).

The container is read with a minimal reader of [MS-CFB] 2.2–2.6 (header,
DIFAT in the header, FAT, directory, a stream of at least 4,096 bytes), the
records with [MS-XLS] 2.1.4 and 2.4.127 Formula. Written from the
specifications only.
"""
import struct
import sys

FREE = 0xFFFFFFFF
END = 0xFFFFFFFE


def workbook_stream(data):
    """The bytes of the Workbook stream of a CFB file."""
    sector_shift = struct.unpack_from("<H", data, 0x1E)[0]
    size = 1 << sector_shift
    first_dir = struct.unpack_from("<I", data, 0x30)[0]
    first_difat = struct.unpack_from("<I", data, 0x44)[0]
    if first_difat not in (FREE, END):
        sys.exit("DIFAT sectors beyond the header are not supported")
    difat = [s for s in struct.unpack_from("<109I", data, 0x4C) if s != FREE]

    def sector(n):
        return data[(n + 1) * size:(n + 2) * size]

    fat = []
    for n in difat:
        fat.extend(struct.unpack("<%dI" % (size // 4), sector(n)))

    def chain(start):
        out = bytearray()
        n = start
        while n != END:
            # A chain longer than the FAT has a cycle (a damaged file).
            if len(out) > len(fat) * size:
                sys.exit("a cycle in the FAT")
            out += sector(n)
            n = fat[n]
        return bytes(out)

    directory = chain(first_dir)
    for at in range(0, len(directory), 128):
        entry = directory[at:at + 128]
        name_len = struct.unpack_from("<H", entry, 0x40)[0]
        name = entry[:max(name_len - 2, 0)].decode("utf-16-le")
        if name in ("Workbook", "WORKBOOK", "Book", "BOOK"):
            start, length = struct.unpack_from("<IQ", entry, 0x74)
            if length < 4096:
                sys.exit("a Workbook stream in the mini-stream is not supported")
            return chain(start)[:length]
    sys.exit("no Workbook stream")


def records(stream):
    at = 0
    while at + 4 <= len(stream):
        kind, length = struct.unpack_from("<HH", stream, at)
        yield kind, stream[at + 4:at + 4 + length]
        at += 4 + length


def hexa(raw):
    return raw.hex().upper()


def main(path):
    sys.stdout.reconfigure(newline="\n")
    stream = workbook_stream(open(path, "rb").read())
    after_string = False
    for kind, body in records(stream):
        if kind == 0x01AE:
            print("SupBook", hexa(body))
        elif kind == 0x0017:
            print("ExternSheet", hexa(body))
        elif kind == 0x0023:
            print("ExternName", hexa(body))
        elif kind == 0x0018:
            print("Lbl", hexa(body))
        elif kind == 0x0006:
            row, col = struct.unpack_from("<HH", body, 0)
            val, flags, chn, cce = body[6:14], *struct.unpack_from("<H", body, 14), body[16:20], *struct.unpack_from("<H", body, 20)
            rgce = body[22:22 + cce]
            extra = body[22 + cce:]
            print(f"F r{row} c{col} val={hexa(val)} flags=0x{flags:04X} chn={hexa(chn)} rgce={hexa(rgce)} extra={hexa(extra)}")
            after_string = False
            continue
        elif kind == 0x04BC:
            first_row, last_row, first_col, last_col, _, use, cce = struct.unpack_from("<HHBBBBH", body, 0)
            rgce = body[10:10 + cce]
            extra = body[10 + cce:]
            print(f"  ShrFmla r{first_row}:r{last_row} c{first_col}:c{last_col} cUse={use} rgce={hexa(rgce)} extra={hexa(extra)}")
            continue
        elif kind in (0x0221, 0x0236):
            print(f"  {'Array' if kind == 0x0221 else 'Table'} {hexa(body)}")
            continue
        elif kind == 0x0207:
            print(f"  String len={len(body)} head={hexa(body[:8])}")
            after_string = True
            continue
        elif kind == 0x003C and after_string:
            print(f"  Continue len={len(body)} head={hexa(body[:4])}")
            continue
        after_string = False


if __name__ == "__main__":
    main(sys.argv[1])
