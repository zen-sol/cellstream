"""Extract the function name lists of the formula grammar from [MS-XLSX].

Usage: python -I scripts/formula_functions.py <MS-XLSX.txt>

It prints crates/cellstream/src/formula/functions.rs, which
`python -I scripts/generate.py` writes.

<MS-XLSX.txt> is the text of the [MS-XLSX] PDF (pdftotext -layout). The lists
come from section 2.2.2 (function-list, command-list, future-function-list,
worksheet-only-function-list) and section 2.2.3 (the future function table).
"""

import re
import sys

PAGE_NOISE = re.compile(
    r"^\s*(\[MS-XLSX\] - v\d+|Excel \(\.xlsx\) Extensions.*|Copyright .*|Release: .*|\d+ / \d+)\s*$"
)

# The variants of FunctionPrefix with the prefix a file writes, the longest
# first: "None" matches every name.
PREFIXES = {"XlfnXlws": "_xlfn._xlws.", "Xlfn": "_xlfn.", "None": ""}


def clean(lines):
    return "\n".join(line for line in lines if not PAGE_NOISE.match(line))


def rule(text, start, end):
    """The text of the ABNF rule `start` up to the rule `end`."""
    begin = text.index("\n" + start + " =")
    stop = text.index("\n" + end + " =", begin)
    return text[begin:stop]


def quoted(text):
    return re.findall(r'"([^"]*)"', text)


def future_table(text):
    """Section 2.2.3: one future function per line, after the heading."""
    table_start = text.index("\n2.2.3 Functions")
    table_end = text.index("\n2.3 ", table_start)
    table = []
    for line in text[table_start:table_end].splitlines():
        entry = line.strip()
        if re.fullmatch(r"(_xlfn\.(_xlws\.)?)?[A-Z][A-Z0-9._]*", entry):
            table.append(entry)
    return table


def prefix_of(entry):
    """The variant of FunctionPrefix of a future function, and its bare name."""
    for variant, prefix in PREFIXES.items():
        if entry.startswith(prefix):
            return variant, entry[len(prefix):]


ABNF_TOKEN = re.compile(r'"[^"]*"|\d*\*\d*|\d+|[A-Za-z][\w.-]*|[()\[\]/]')
UNBOUNDED = 10**6


def argument_range(body):
    """The fewest and the most arguments a `…-params` rule matches: each
    `argument…` and `…expression` is one argument, anything quoted none."""
    tokens = ABNF_TOKEN.findall(body)
    at = 0

    def take():
        nonlocal at
        at += 1
        return tokens[at - 1]

    def alternatives():
        low, high = concatenation()
        while at < len(tokens) and tokens[at] == "/":
            take()
            other = concatenation()
            low, high = min(low, other[0]), max(high, other[1])
        return low, high

    def concatenation():
        low = high = 0
        while at < len(tokens) and tokens[at] not in (")", "]", "/"):
            fewest = most = 1
            repeat = re.fullmatch(r"(\d*)\*(\d*)", tokens[at])
            if repeat:
                take()
                fewest = int(repeat[1] or 0)
                most = int(repeat[2]) if repeat[2] else UNBOUNDED
            elif tokens[at].isdigit():
                fewest = most = int(take())
            item = element()
            low += fewest * item[0]
            high += most * item[1]
        return low, high

    def element():
        token = take()
        if token in ("(", "["):
            low, high = alternatives()
            take()
            return (low if token == "(" else 0), high
        if token.startswith('"') or token in ("space", "emptyparams"):
            return 0, 0
        return 1, 1

    return alternatives()


# Excel differs from the grammar (spec §5.2, #113): name -> (fewest, most,
# step), where `None` keeps the grammar's.
EXCEL_ARGUMENTS = {
    "AVERAGEIFS": (None, None, 2),
    "CEILING.PRECISE": (1, None, 1),
    "COUNTIFS": (None, None, 2),
    "FILTER": (2, 3, 1),
    "FLOOR.PRECISE": (1, None, 1),
    "IF": (2, None, 1),
    "IFS": (None, None, 2),
    "MAP": (2, 255, 1),
    "MAXIFS": (None, None, 2),
    "MINIFS": (None, None, 2),
    "QUERYSTRING": (0, None, 1),
    "SHEET": (0, None, 1),
    "SHEETS": (0, None, 1),
    "SUMIFS": (None, None, 2),
    "SWITCH": (3, None, 1),
    "WEBSERVICE": (None, 1, 1),
}

# The macro functions that Excel does not open in an xlsx, and drops in an
# ods, with any number of arguments (spec §5.2, #827 11.11 R37;
# `argument-counts.txt`, `argument-counts-ods.txt`).
MACRO_FUNCTIONS = (
    "ABSREF ACTIVE.CELL ADD.BAR ADD.COMMAND ADD.MENU ADD.TOOLBAR "
    "APP.TITLE ARGUMENT BREAK CALL CALLER CANCEL.KEY CHECK.COMMAND "
    "CREATE.OBJECT CUSTOM.REPEAT CUSTOM.UNDO DELETE.BAR DELETE.COMMAND "
    "DELETE.MENU DELETE.TOOLBAR DEREF DIALOG.BOX DIRECTORY DOCUMENTS ECHO "
    "ELSE ELSE.IF ENABLE.COMMAND ENABLE.TOOL END.IF ERROR EVALUATE EXEC "
    "EXECUTE FCLOSE FILES FOPEN FOR FOR.CELL FORMULA.CONVERT FPOS FREAD "
    "FREADLN FSIZE FWRITE FWRITELN GET.BAR GET.CELL GET.CHART.ITEM "
    "GET.DEF GET.DOCUMENT GET.FORMULA GET.LINK.INFO GET.MOVIE GET.NAME "
    "GET.NOTE GET.OBJECT GET.TOOL GET.TOOLBAR GET.WINDOW GET.WORKBOOK "
    "GET.WORKSPACE GOTO GROUP HALT HELP INITIATE INPUT LAST.ERROR LINKS "
    "MOVIE.COMMAND NAMES NEXT NOTE OPEN.DIALOG OPTIONS.LISTS.GET PAUSE "
    "POKE PRESS.TOOL REFTEXT REGISTER REGISTER.ID RELREF RENAME.COMMAND "
    "REQUEST RESET.TOOLBAR RESTART RESULT RESUME RETURN SAVE.DIALOG "
    "SAVE.TOOLBAR SCENARIO.GET SELECTION SERIES SET.NAME SET.VALUE "
    "SHOW.BAR SPELLING.CHECK STEP TERMINATE TEXT.BOX TEXTREF UNREGISTER "
    "VIEW.GET VOLATILE WHILE WINDOW.TITLE WINDOWS"
).split()

# Any number of arguments passes: `LET` and `LAMBDA` are the parser's, the
# others are in doubt or cannot be typed in Excel (most of those are in
# MACRO_FUNCTIONS, refused before).
ANY_ARGUMENTS = set(
    "LAMBDA LET PY COPILOT PYTHON_STR PYTHON_TYPE PYTHON_TYPENAME _XLFN._LONGTEXT LONGTEXT "
    "ABSREF ACTIVE.CELL CALL CALLER EVALUATE GET.DOCUMENT INPUT LAST.ERROR SCENARIO.GET "
    "SELECTION SERIES TEXTREF VIEW.GET".split()
)


def argument_counts(text):
    """Each function of the grammar with the numbers of arguments it takes:
    from the fewest to the most, one every `step`."""
    lines = text.split("\n")
    rules = {}
    name = None
    for line in lines:
        head = re.match(r"^\s*([A-Za-z][\w.-]*)\s*=(?!/)\s*(.*)$", line)
        if head:
            name = head[1]
            if name.endswith("-params") or name == "emptyparams":
                rules.setdefault(name, head[2])
            else:
                name = None
        elif name and line.startswith(" ") and line.strip():
            rules[name] += " " + line.strip()
        elif line.strip():
            name = None
    calls = "\n".join(
        line for line in lines if not line.startswith(("command-function-call", "macro-"))
    )
    # The last rule of a name wins: `IF` also has a worksheet one, narrower.
    functions = dict(
        re.findall(r'"([A-Z][A-Z0-9._]*)"\s+([a-z][a-z0-9._-]*-params|emptyparams)', calls)
    )
    counts = []
    for function, params in sorted(functions.items()):
        if function in ANY_ARGUMENTS or params not in rules:
            continue
        low, high = argument_range(rules[params])
        fewest, most, step = EXCEL_ARGUMENTS.get(function, (None, None, 1))
        low = low if fewest is None else fewest
        high = min(high if most is None else most, 255)
        counts.append((function, low, high, step))
    return counts


def main():
    revision = None
    with open(sys.argv[1], encoding="utf-8", errors="replace") as file:
        lines = file.read().splitlines()
    for line in lines:
        # The page header of pdftotext, or the first line of .specs/MS-XLSX.txt
        # (fetch_specs.py), which names the docx: ...%5d-261118.docx.
        match = re.match(r"^\[MS-XLSX\] - (v\d+)", line.strip()) or re.match(
            r"^\[MS-XLSX\] revision .*-(\d{6})\.docx$", line.strip()
        )
        if match:
            revision = match.group(1)
            if not revision.startswith("v"):
                revision = "v20" + revision
            break
    text = clean(lines)

    functions = quoted(rule(text, "function-list", "command-list"))
    commands = quoted(rule(text, "command-list", "future-function-list"))

    future_rule = rule(text, "future-function-list", "ref-function-call")
    prefixed_part, _, bare_part = future_rule.partition("))")
    future = [("_xlfn.", name) for name in quoted(prefixed_part) if name != "_xlfn."]
    future += [("", name) for name in quoted(bare_part)]

    worksheet_rule = rule(text, "worksheet-only-function-list", "worksheet-only-function-call")
    worksheet_only = [name for name in quoted(worksheet_rule) if name != "_xlfn._xlws."]

    table = future_table(text)

    def rust_list(name, doc, items):
        out = [f"/// {doc}", f"pub(super) const {name}: &[&str] = &["]
        out += [f'    "{item}",' for item in sorted({item.upper() for item in items})]
        out.append("];")
        return "\n".join(out)

    prefixed = sorted(prefix_of(entry) for entry in set(table))

    print(f"// Generated by scripts/formula_functions.py from [MS-XLSX] {revision}. Do not edit.")
    print()
    print("use super::FunctionPrefix;")
    print()
    print(rust_list("FUNCTIONS", "[MS-XLSX] 2.2.2 `function-list`, uppercase and sorted.", functions))
    print()
    print(rust_list(
        "COMMANDS",
        "[MS-XLSX] 2.2.2 `command-list`, without the optional `?`, uppercase and sorted.",
        commands,
    ))
    print()
    print(rust_list(
        "FUTURE_GRAMMAR",
        "[MS-XLSX] 2.2.2 `future-function-list` with its prefixes, uppercase and sorted.",
        [prefix + name for prefix, name in future],
    ))
    print()
    print(rust_list(
        "WORKSHEET_ONLY",
        "[MS-XLSX] 2.2.2 `worksheet-only-function-list` without `_xlfn._xlws.`, sorted.",
        worksheet_only,
    ))
    print()
    print(rust_list(
        "MACRO_FUNCTIONS",
        "The functions that Excel does not take in xlsx and ods (spec 5.2, #827), sorted.",
        MACRO_FUNCTIONS,
    ))
    print()
    print("/// The arguments Excel takes, from the `...-params` rules of [MS-XLSX] 2.2.2")
    print("/// and Excel where it differs (spec 5.2, #113): name, fewest, most and step,")
    print("/// sorted by name. A function not here takes any number.")
    print("pub(super) const ARGUMENTS: &[(&str, u8, u8, u8)] = &[")
    for function, low, high, step in argument_counts(text):
        print(f'    ("{function}", {low}, {high}, {step}),')
    print("];")
    print()
    print("/// [MS-XLSX] 2.2.3: each future function with the prefix a file gives it,")
    print("/// sorted by name.")
    print("pub(super) const FUTURE: &[(&str, FunctionPrefix)] = &[")
    for prefix, name in sorted(prefixed, key=lambda item: item[1]):
        print(f'    ("{name}", FunctionPrefix::{prefix}),')
    print("];")


if __name__ == "__main__":
    main()
