"""Dump the formula records of an xls file saved by Excel.

Usage: python -I scripts/xls_formula_dump.py formula-probes.xls > formula-probes-dump.txt

Prints the SupBook, ExternName, ExternSheet and Lbl records, then each
Formula record with its fields and Rgce, followed by its String and Continue
records (spec §9.2, issue #106), and by its ShrFmla, Array or Table
record. Line N of the Formula records is probe N of
Build-FormulaProbes (or Build-FormulaNames) in make-fixtures.ps1 (row rN).

With the log of formula-spaces as a second argument it prints, for each Formula
and for each defined name, the text typed, the text that Excel shows when it
opens the xls again and the Ptgs in words, where `space 4 x3` is a
PtgAttrSpace of type 4 with 3 characters:

python -I scripts/xls_formula_dump.py formula-spaces.xls generation-log-formula-spaces.json > formula-spaces-dump.txt

The container is read with a minimal reader of [MS-CFB] 2.2–2.6 (header,
DIFAT in the header, FAT, directory, a stream of at least 4,096 bytes), the
records with [MS-XLS] 2.1.4 and 2.4.127 Formula. Written from the
specifications only.
"""
import json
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
    after_string = after_ptgs = False
    for kind, body in records(stream):
        if kind == 0x003C and after_ptgs:
            # An RgbExtra that goes on past its record.
            print(f"  Continue {hexa(body)}")
            continue
        after_ptgs = kind in (0x0006, 0x0221)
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


# Name and size of each Ptg of [MS-XLS] 2.5.198.25 that Excel saves in a cell,
# by its number without the class bits. PtgStr and PtgAttr have their own code.
PTGS = {
    0x01: ("Exp", 5), 0x02: ("Tbl", 5), 0x03: ("Add", 1), 0x04: ("Sub", 1),
    0x05: ("Mul", 1), 0x06: ("Div", 1), 0x07: ("Power", 1), 0x08: ("Concat", 1),
    0x09: ("Lt", 1), 0x0A: ("Le", 1), 0x0B: ("Eq", 1), 0x0C: ("Ge", 1),
    0x0D: ("Gt", 1), 0x0E: ("Ne", 1), 0x0F: ("Isect", 1), 0x10: ("Union", 1),
    0x11: ("Range", 1), 0x12: ("Uplus", 1), 0x13: ("Uminus", 1),
    0x14: ("Percent", 1), 0x15: ("Paren", 1), 0x16: ("MissArg", 1),
    0x1C: ("Err", 2), 0x1D: ("Bool", 2), 0x1E: ("Int", 3), 0x1F: ("Num", 9),
    0x20: ("Array", 8), 0x21: ("Func", 3), 0x22: ("FuncVar", 4),
    0x23: ("Name", 5), 0x24: ("Ref", 5), 0x25: ("Area", 9),
    0x26: ("MemArea", 7), 0x27: ("MemErr", 7), 0x28: ("MemNoMem", 7),
    0x29: ("MemFunc", 3), 0x2A: ("RefErr", 5), 0x2B: ("AreaErr", 9),
    0x2C: ("RefN", 5), 0x2D: ("AreaN", 9), 0x39: ("NameX", 7),
    0x3A: ("Ref3d", 7), 0x3B: ("Area3d", 11), 0x3C: ("RefErr3d", 7),
    0x3D: ("AreaErr3d", 11),
}
ATTRS = {0x01: "semi", 0x02: "if", 0x08: "goto", 0x10: "sum", 0x40: "space", 0x41: "space-semi"}


def ptgs(rgce):
    """The Ptgs of an Rgce in words, the PtgAttrSpace with type and count."""
    out = []
    at = 0
    while at < len(rgce):
        ptg = rgce[at]
        if ptg == 0x17:
            wide = rgce[at + 2] & 1
            out.append("Str")
            at += 3 + rgce[at + 1] * (1 + wide)
        elif ptg == 0x19:
            kind = rgce[at + 1]
            if kind == 0x04:
                out.append("choose")
                at += 4 + 2 * (struct.unpack_from("<H", rgce, at + 2)[0] + 1)
                continue
            name = ATTRS[kind]
            if kind in (0x40, 0x41):
                name = f"[{name} {rgce[at + 2]} x{rgce[at + 3]}]"
            out.append(name)
            at += 4
        else:
            name, size = PTGS[ptg if ptg < 0x20 else 0x20 | ptg & 0x1F]
            # The number of arguments tells where a call begins.
            out.append(f"{name}/{rgce[at + 1]}" if name == "FuncVar" else name)
            at += size
    if at != len(rgce):
        sys.exit(f"the Ptgs do not end with the Rgce: {hexa(rgce)}")
    return " ".join(out)


def spaces(path, log_path):
    sys.stdout.reconfigure(newline="\n")
    with open(log_path, encoding="utf-8-sig") as log:
        cells = json.load(log)["formulaSpaces"]["cells"]
    sheets = []
    sheet = -1
    for kind, body in records(workbook_stream(open(path, "rb").read())):
        if kind == 0x0085:
            sheets.append(body[8:8 + body[6]].decode("latin-1"))
        elif kind == 0x0809 and body[2] == 0x10:
            sheet += 1
        elif kind == 0x0018:
            length, cce = body[3], struct.unpack_from("<H", body, 4)[0]
            start = 15 + length * (1 + (body[14] & 1))
            print("Lbl", body[15:start].decode("latin-1"), "|", ptgs(body[start:start + cce]))
        elif kind == 0x0006:
            row, col, cce = *struct.unpack_from("<HH", body, 0), struct.unpack_from("<H", body, 20)[0]
            cell = f"{sheets[sheet]}!{chr(65 + col)}{row + 1}"
            entry = cells.get(cell)
            print(f"{cell} {entry['id']}" if entry else cell)
            if entry:
                print("  typed ", json.dumps(entry["typed"]))
                print("  shown ", json.dumps(entry["reopened"]))
            print("  ptgs  ", ptgs(body[22:22 + cce]))
            print("  rgce  ", hexa(body[22:22 + cce]))
        elif kind == 0x04BC:
            print("  ShrFmla", ptgs(body[10:10 + struct.unpack_from("<H", body, 8)[0]]))
        elif kind == 0x0221:
            print("  Array", ptgs(body[14:14 + struct.unpack_from("<H", body, 12)[0]]))


if __name__ == "__main__":
    if len(sys.argv) > 2:
        spaces(sys.argv[1], sys.argv[2])
    else:
        main(sys.argv[1])
