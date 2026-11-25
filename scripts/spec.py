"""One section of docs/spec/v1.md, or the lines of it that name a word.

    python scripts/spec.py                 the headings, with their lines
    python scripts/spec.py 9.2             section 9.2, up to the next heading
                                           of its level or higher
    python scripts/spec.py 9.2 MulRk       the lines of section 9.2 with
                                           "MulRk", in any case
    python scripts/spec.py "Fase 4"        a heading by the start of its text

A bullet of the spec is one long line: reading a whole section can cost
tens of KB, a word keeps only the lines that matter. Lines are numbered as
in the file, for an Edit or a link.
"""

import pathlib
import re
import sys

SPEC = pathlib.Path(__file__).resolve().parent.parent / "docs" / "spec" / "v1.md"
HEADING = re.compile(r"^(#+) (.*)$")


def main(args):
    if len(args) > 2:
        sys.exit(__doc__)
    sys.stdout.reconfigure(encoding="utf8")
    lines = SPEC.read_text(encoding="utf8").splitlines()
    headings = [
        (number, len(match.group(1)), match.group(2))
        for number, line in enumerate(lines, 1)
        if (match := HEADING.match(line))
    ]
    if not args:
        for number, level, text in headings:
            print(f"{number:5} {'  ' * (level - 2)}{text}")
        return
    wanted = args[0]
    # "9.2" matches "9.2 xls" and "9.2. ..."; any other text, the start.
    found = [
        (number, level)
        for number, level, text in headings
        if re.match(rf"{re.escape(wanted)}\.?(\s|$)", text) or text.startswith(wanted)
    ]
    if not found:
        sys.exit(f"spec: no heading starts with {wanted!r}")
    start, level = found[0]
    end = next(
        (number for number, other, _ in headings if number > start and other <= level),
        len(lines) + 1,
    )
    word = args[1].lower() if len(args) == 2 else None
    for number in range(start, end):
        line = lines[number - 1]
        if word is None or number == start or word in line.lower():
            print(f"{number:5} {line}")


if __name__ == "__main__":
    main(sys.argv[1:])
