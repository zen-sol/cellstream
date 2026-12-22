"""Generate the BIFF8 function tables of the xls formula compiler and decompiler.

Usage: python -I scripts/xls_functions.py <MS-XLS.txt> <ECMA-376-1.txt>
       python -I scripts/xls_functions.py --read <MS-XLS.txt>

They print crates/cellstream/src/xls/formula/functions.rs and ftab.rs,
which `python -I scripts/generate.py` writes.

The inputs are the text of the PDFs (pdftotext -layout) or of the docx, as
.specs/ holds them. The table comes from
[MS-XLS] 2.5.198.17 Ftab: the index of each function, PtgFunc or PtgFuncVar
(the params-fixed and params-variable rules that close the section), the
arity and the ref / val class of each argument position. Only the functions
ECMA-376-1 §18.17.7 defines are kept (spec §9.2): the others are macro sheet
(XLM) and Thai functions, issue #104.

The PDF text separates the two columns of the table: on each page the 0xNNNN
values come first (or beside), then the names with their ABNF rules. Values
and names are paired page by page, and the counts must match.

Written for the research of issue #98, from the specifications only.
"""
import re
import sys

BOILER = re.compile(
    r"Copyright|^\[MS-XLS\]|Excel Binary File Format|^Release:|^\s*\d+ / 1126\s*$"
)
NAME = re.compile(r"^(?:[A-Z][A-Z0-9._]*|User Defined Function)$")
VALUE = re.compile(r"^(0x[0-9A-F]{4})\s*(.*)$")


def load(path):
    lines = open(path, encoding="utf-8", errors="replace").read().split("\n")
    start = next(i for i, l in enumerate(lines) if i > 3000 and l.startswith("2.5.198.17 Ftab"))
    end = next(i for i, l in enumerate(lines) if i > start and l.strip().startswith("2.5.198.18 Ilel"))
    return [l for l in lines[start:end] if not BOILER.search(l)]


def parse_docx(lines):
    """The table in the text of the docx (.specs/): a value, its name, then
    its rule over one or more lines."""
    meaning = next(i for i, l in enumerate(lines) if l.strip() == "Meaning" and lines[i - 1].strip() == "Value")
    grammar = next(i for i, l in enumerate(lines) if l.strip().startswith("The following grammar"))
    entries = []
    for raw in lines[meaning + 1:grammar]:
        s = raw.strip()
        m = re.match(r"^0x([0-9A-F]{4})$", s)
        if m:
            entries.append({"iftab": int(m.group(1), 16), "name": None, "rule": None, "params": ""})
        elif not s or s.startswith("This function takes no parameters"):
            continue
        elif entries[-1]["name"] is None:
            entries[-1]["name"] = s
        elif entries[-1]["rule"] is None and "-params =" in s:
            rule, rhs = s.split("=", 1)
            entries[-1]["rule"] = rule.strip()
            entries[-1]["params"] = rhs.strip()
        else:
            entries[-1]["params"] += " " + s  # continuation of the rule
    return entries, " ".join(l.strip() for l in lines[grammar:])


def parse_table(lines):
    if any(l.strip() == "Meaning" for l in lines):
        return parse_docx(lines)
    fixed_at = next(i for i, l in enumerate(lines) if "params-fixed =" in l)
    body, tail = lines[:fixed_at], lines[fixed_at:]
    body = body[next(i for i, l in enumerate(body) if l.startswith("Value   Meaning")):]
    pages, cur = [], None
    for raw in body:
        s = raw.strip()
        if s.startswith("The following grammar"):
            break
        if s == "Value   Meaning":
            cur = {"values": [], "items": []}
            pages.append(cur)
            continue
        m = VALUE.match(s)
        if m:
            cur["values"].append(int(m.group(1), 16))
            s = m.group(2).strip()
        if s:
            cur["items"].append(s)
    entries, all_values = [], []
    for p in pages:
        names = 0
        for s in p["items"]:
            if NAME.match(s):
                entries.append({"name": s, "rule": None, "params": ""})
                names += 1
            elif s.startswith("This function takes no parameters"):
                entries[-1]["rule"] = None
                entries[-1]["params"] = ""
            elif "-params =" in s:
                rule, rhs = s.split("=", 1)
                entries[-1]["rule"] = rule.strip()
                entries[-1]["params"] = rhs.strip()
            else:
                entries[-1]["params"] += " " + s  # continuation of the rule
        if names != len(p["values"]):
            sys.exit(f"misaligned page: {len(p['values'])} values, {names} names: {p['items'][:3]}")
        all_values.extend(p["values"])
    for e, v in zip(entries, all_values):
        e["iftab"] = v
    return entries, " ".join(l.strip() for l in tail)


def rule_names(tail, which):
    m = re.search(which + r" = (.*?)(?:params-\w+ =|$)", tail)
    return set(x.strip() for x in m.group(1).split("/"))


TOKEN = re.compile(r"\s*(\(ref / val\)|ref / val|ref|val|\*\d+\(|\[|\]|\)|,)")


def tokenize(s):
    s = re.sub(r"\(\s*ref\s*/\s*val\s*\)", "(ref / val)", s)
    s = re.sub(r"\s+", " ", s)
    pos, out = 0, []
    while pos < len(s):
        m = TOKEN.match(s, pos)
        if not m:
            if s[pos:].strip() == "":
                break
            sys.exit(f"unknown token in {s!r} at {pos}")
        out.append(m.group(1))
        pos = m.end()
    return out


def parse_seq(toks, i, optional):
    """Returns (list of (class, required), index)."""
    out = []
    while i < len(toks) and toks[i] not in ("]", ")"):
        t = toks[i]
        if t == ",":
            i += 1
        elif t in ("val", "ref"):
            out.append((t, not optional)); i += 1
        elif t in ("(ref / val)", "ref / val"):
            out.append(("ref/val", not optional)); i += 1
        elif t == "[":
            inner, i = parse_seq(toks, i + 1, True)
            assert toks[i] == "]"; i += 1
            out.extend(inner)
        elif t.startswith("*"):
            n = int(t[1:-1])
            inner, i = parse_seq(toks, i + 1, True)
            assert toks[i] == ")", (toks, i)
            i += 1
            out.extend(inner * n)
        else:
            sys.exit(f"unexpected token {t!r} in {toks}")
    return out, i


def rle(classes):
    short = {"val": "V", "ref": "R", "ref/val": "RV"}
    out, prev, n = [], None, 0
    for c in classes + [None]:
        if c == prev:
            n += 1
            continue
        if prev is not None:
            out.append(short[prev] + (f"x{n}" if n > 1 else ""))
        prev, n = c, 1
    return " ".join(out)


def ecma_sections(path):
    """The subsections of §18.17.7, and the arguments that allow a range (§18.17.2)."""
    sections, ranges = {}, {}
    lines = open(path, encoding="utf-8", errors="replace").read().split("\n")
    # Neither the table of contents nor the headings survive the PDF
    # extraction whole: both are read.
    for l in lines:
        m = re.match(r"^\s*(18\.17\.7\.\d+)\s+([A-Z][A-Z0-9.]*)\s*(?:\.{3,}.*)?$", l)
        if m:
            sections.setdefault(m.group(2).rstrip("."), m.group(1))
    start = next(i for i, l in enumerate(lines) if "function arguments that allow a range" in l)
    for l in lines[start + 1:]:
        if l.strip().startswith("[Example"):
            break
        m = re.match(r"^\s*([A-Z][A-Z0-9.]*) - (.+?)(?:\s{3,}.*)?$", l)
        if m:
            ranges[m.group(1)] = m.group(2).strip()
    return sections, ranges




def read_table(path):
    """The table of the decompiler (spec §9.2, user decision 4.31): every
    function of Ftab by iftab, with the range of its arguments, so a file
    reads back whatever function of Ftab it calls."""
    entries, tail = parse_table(load(path))
    fixed = rule_names(tail, "params-fixed")
    variable = rule_names(tail, "params-variable")
    rows = []
    for e in entries:
        if e["iftab"] == 0x00FF:
            continue  # the user-defined functions: the name is an argument
        params = [] if e["rule"] is None else parse_seq(tokenize(e["params"]), 0, False)[0]
        required = sum(1 for _, req in params if req)
        is_fixed = e["rule"] is None or e["rule"] in fixed
        assert required == len(params) if is_fixed else e["rule"] in variable, e
        assert NAME.match(e["name"]), e
        rows.append((e["iftab"], e["name"], is_fixed, required, len(params)))
    rows.sort()
    assert len({row[0] for row in rows}) == len(rows)
    sys.stdout.reconfigure(encoding="utf-8", newline=chr(10))
    print("// Generated by scripts/xls_functions.py --read from [MS-XLS] 2.5.198.17")
    print("// Ftab. Do not edit.")
    print()
    print("use std::ops::RangeInclusive;")
    print()
    print("/// The functions of Ftab by `iftab`, but the user-defined 0x00FF: the name,")
    print("/// whether it is a `PtgFunc` (else a `PtgFuncVar`), and how many arguments")
    print("/// it takes.")
    print("pub(super) const FTAB: &[(u16, &str, bool, RangeInclusive<u8>)] = &[")
    for iftab, name, is_fixed, required, most in rows:
        print(f'    ({iftab}, "{name}", {str(is_fixed).lower()}, {required}..={most}),')
    print("];")
    print(f"{len(rows)} functions", file=sys.stderr)


def main():
    if sys.argv[1] == "--read":
        read_table(sys.argv[2])
        return
    entries, tail = parse_table(load(sys.argv[1]))
    ecma, _ = ecma_sections(sys.argv[2])
    fixed = rule_names(tail, "params-fixed")
    variable = rule_names(tail, "params-variable")
    rows = []
    for e in entries:
        if e["name"] not in ecma:
            continue
        if e["rule"] is None:
            kind, params = "PtgFunc", []
        else:
            params, _ = parse_seq(tokenize(e["params"]), 0, False)
            in_fixed, in_variable = e["rule"] in fixed, e["rule"] in variable
            assert in_fixed != in_variable, e
            kind = "PtgFunc" if in_fixed else "PtgFuncVar"
            if kind == "PtgFunc":
                assert all(req for _, req in params), e
        required = sum(1 for _, req in params if req)
        rows.append((e["name"], e["iftab"], kind, required, params, ecma[e["name"]]))
    rows.sort()
    rust = {"val": "V", "ref": "R", "ref/val": "RV"}
    sys.stdout.reconfigure(encoding="utf-8", newline=chr(10))
    print("// Generated by scripts/xls_functions.py from [MS-XLS] 2.5.198.17 Ftab,")
    print("// restricted to the functions of ECMA-376-1 §18.17.7. Do not edit.")
    print()
    print("use super::{Function, Param::{R, RV, V}};")
    print()
    print("/// The functions of the xls formula compiler, sorted by name.")
    print("pub(super) const FUNCTIONS: &[Function] = &[")
    for name, index, kind, required, params, section in rows:
        classes = ", ".join(rust[c] for c, _ in params)
        print(f"    // ECMA-376-1 §{section}")
        print(f'    Function {{ name: "{name}", index: {index}, fixed: {str(kind == "PtgFunc").lower()}, '
              f"min: {required}, params: &[{classes}] }},")
    print("];")
    print(f"{len(rows)} functions", file=sys.stderr)


main()
