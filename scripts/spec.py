"""One section of the spec in docs/spec/v1/, or the lines of it that name a word.

    python scripts/spec.py                 the headings, with file and line
    python scripts/spec.py 9.2             section 9.2, up to the next heading
                                           of its level or higher
    python scripts/spec.py 9               chapter 9, all of its files
    python scripts/spec.py 9.2 MulRk       the lines of section 9.2 with
                                           "MulRk", in any case
    python scripts/spec.py "Fase 4"        a heading by the start of its text

The spec is one file per chapter, and one per section in chapters 5 and 9;
the files, in name order, read as a single document. A bullet of the spec is
one long line: reading a whole section can cost tens of KB, a word keeps only
the lines that matter. Each line is printed with its file and line number,
for an Edit or a link.
"""

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
SPEC = ROOT / "docs" / "spec" / "v1"
HEADING = re.compile(r"^(#+) (.*)$")


def main(args):
    if len(args) > 2:
        sys.exit(__doc__)
    sys.stdout.reconfigure(encoding="utf8")
    # (file, line number in the file, text) for every line of every file.
    lines = [
        (path.relative_to(ROOT).as_posix(), number, line)
        for path in sorted(SPEC.glob("*.md"))
        for number, line in enumerate(path.read_text(encoding="utf8").splitlines(), 1)
    ]
    headings = [
        (index, len(match.group(1)), match.group(2))
        for index, (_, _, line) in enumerate(lines)
        if (match := HEADING.match(line))
    ]
    if not args:
        for index, level, text in headings:
            path, number, _ = lines[index]
            print(f"{path}:{number}  {'  ' * (level - 2)}{text}")
        return
    wanted = args[0]
    # "9.2" matches "9.2 xls" and "9.2. ..."; any other text, the start.
    found = [
        (index, level)
        for index, level, text in headings
        if re.match(rf"{re.escape(wanted)}\.?(\s|$)", text) or text.startswith(wanted)
    ]
    if not found:
        sys.exit(f"spec: no heading starts with {wanted!r}")
    start, level = found[0]
    end = next(
        (index for index, other, _ in headings if index > start and other <= level),
        len(lines),
    )
    word = args[1].lower() if len(args) == 2 else None
    for index in range(start, end):
        path, number, line = lines[index]
        if word is None or index == start or word in line.lower():
            print(f"{path}:{number} {line}")


if __name__ == "__main__":
    main(sys.argv[1:])
