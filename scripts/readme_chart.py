"""Draws assets/benchmark-light.svg and assets/benchmark-dark.svg, the chart
of the two READMEs, from the table of the times in docs/performance.md.

    python -I scripts/readme_chart.py [--check]

--check writes nothing and fails when a chart is not that of the table.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ROW = re.compile(
    r"^\| (\w+ (?:read|write)) \| \*\*([\d.]+)\*\* \| (.+?) ([\d.]+) \| ([\d.]+)× faster \|$", re.M
)
# Ink, secondary ink, axis, the bars of cellstream (the red of the logo) and of the others.
THEMES = {
    "light": ("#16202e", "#59636e", "#c2c8cf", "#f0475a", "#b4bcc6"),
    "dark": ("#f4f6f8", "#9aa4af", "#464d56", "#f0475a", "#59636e"),
}
LEFT, WIDTH, TOP, STEP, BAR = 96, 470, 48, 44, 13


def chart(rows, theme):
    ink, second, axis, accent, other = THEMES[theme]
    longest = max(max(ours, theirs) for _, ours, _, theirs, _ in rows)
    height = TOP + STEP * len(rows) + 8

    def text(x, y, content, fill=ink, extra=""):
        return f'<text x="{x}" y="{y}" fill="{fill}"{extra}>{content}</text>'

    def bar(y, value, fill):
        # Square at the axis, rounded at the end.
        end = max(value / longest * WIDTH, 5)
        return (
            f'<path d="M{LEFT} {y}h{end - 4:.1f}q4 0 4 4v{BAR - 8}q0 4-4 4H{LEFT}z" fill="{fill}"/>'
        )

    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 800 {height}" width="800"'
        f' height="{height}" role="img" aria-label="Times of cellstream and of the other libraries"'
        " font-family=\"system-ui,-apple-system,'Segoe UI',Helvetica,Arial,sans-serif\""
        ' font-size="13">',
        text(LEFT, 20, "Seconds for 100,000 rows (65,536 in xls) of 20 columns, from PHP: less is better",
             second),
        text(788, 20, "times faster", second, ' text-anchor="end"'),
    ]
    for at, (name, ours, library, theirs, times) in enumerate(rows):
        y = TOP + STEP * at
        parts += [
            text(LEFT - 12, y + 18, name, ink, ' text-anchor="end"'),
            bar(y, ours, accent),
            bar(y + BAR + 2, theirs, other),
            text(f"{LEFT + max(ours / longest * WIDTH, 5) + 8:.1f}", y + 11,
                 f"cellstream {ours:.2f}", ink, ' font-weight="600"'),
            text(f"{LEFT + max(theirs / longest * WIDTH, 5) + 8:.1f}", y + BAR + 13,
                 f"{library.strip('`')} {theirs:.2f}", second),
            text(788, y + 20, f"{times}×", ink, ' font-size="17" font-weight="600" text-anchor="end"'),
        ]
    parts.append(
        f'<path d="M{LEFT} {TOP - 6}V{height - 8}" stroke="{axis}"/></svg>'
    )
    return "\n".join(parts) + "\n"


def main():
    table = (ROOT / "docs" / "performance.md").read_text(encoding="utf8")
    rows = [
        (name, float(ours), library, float(theirs), times)
        for name, ours, library, theirs, times in ROW.findall(table)
    ]
    if len(rows) != 8:
        sys.exit(f"readme_chart: {len(rows)} rows in docs/performance.md, not 8")
    for theme in THEMES:
        path = ROOT / "assets" / f"benchmark-{theme}.svg"
        svg = chart(rows, theme)
        if "--check" not in sys.argv:
            path.write_text(svg, encoding="utf8", newline="\n")
        elif not path.exists() or path.read_text(encoding="utf8") != svg:
            sys.exit(f"readme_chart: {path.name} is old: python -I scripts/readme_chart.py")


main()
