"""Draws assets/benchmark-light.svg and assets/benchmark-dark.svg, the chart
of the README, from the first two tables of docs/performance.md: the times
and the memory on 100,000 rows.

    python -I scripts/readme_chart.py [--check]

--check writes nothing and fails when a chart is not that of the tables.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LIBRARIES = ["cellstream", "OpenSpout", "PhpSpreadsheet"]
ROW = re.compile(r"^\| ((?:xlsx|xls|ods|csv) (?:read|write)) \|(.+)\|$", re.M)
# Ink, secondary ink, axis, then a bar per library: the red of the logo and two greys.
THEMES = {
    "light": ("#16202e", "#59636e", "#c2c8cf", ["#f0475a", "#7d8794", "#b9c0c9"]),
    "dark": ("#f4f6f8", "#9aa4af", "#464d56", ["#f0475a", "#a3adb8", "#59636e"]),
}
WIDTH, TOP, STEP, BAR = 800, 72, 52, 11
# The left edge of each panel and the length of its longest bar.
PANELS = [(88, 250), (448, 270)]


def tables():
    """The rows of the two tables: a name and a number per library, or None."""
    text = (ROOT / "docs" / "performance.md").read_text(encoding="utf8")
    rows = []
    for name, cells in ROW.findall(text)[:16]:
        values = [cell.strip().strip("*").replace(",", "") for cell in cells.split("|")][:3]
        rows.append((name, [float(v) if re.fullmatch(r"[\d.]+", v) else None for v in values]))
    names = [name for name, _ in rows]
    if len(rows) != 16 or names[:8] != names[8:] or any(r[1][0] is None for r in rows):
        sys.exit("readme_chart: docs/performance.md has not two tables of 8 rows")
    return rows[:8], rows[8:]


def seconds(value):
    return f"{value:.2f} s" if value < 10 else f"{value:.0f} s"


def mebibytes(value):
    if value >= 1000:
        return f"{value / 1024:.1f} GB"
    return f"{value:.1f} MB" if value < 100 else f"{value:.0f} MB"


def chart(times, memory, theme):
    ink, second, axis, colours = THEMES[theme]
    height = TOP + STEP * len(times)

    def text(x, y, content, fill=ink, extra=""):
        return f'<text x="{x:g}" y="{y:g}" fill="{fill}"{extra}>{content}</text>'

    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {height}" width="{WIDTH}"'
        f' height="{height}" role="img" aria-label="Time and memory of cellstream, OpenSpout and'
        " PhpSpreadsheet\" font-family=\"system-ui,-apple-system,'Segoe UI',Helvetica,Arial,sans-serif\""
        ' font-size="12">',
    ]
    x = PANELS[0][0]
    for library, colour in zip(LIBRARIES, colours):
        parts.append(f'<rect x="{x}" y="7" width="11" height="11" rx="2" fill="{colour}"/>')
        parts.append(text(x + 17, 17, library, ink, ' font-size="13"'))
        x += 45 + 7.2 * len(library)
    parts.append(text(WIDTH - 4, 17, "100,000 rows (65,536 in xls), less is better", second,
                      ' text-anchor="end"'))
    for (left, width), title, rows, label in (
        (PANELS[0], "Time", times, seconds),
        (PANELS[1], "Memory", memory, mebibytes),
    ):
        longest = max(v for _, values in rows for v in values if v is not None)
        parts.append(text(left, 52, title, ink, ' font-size="14" font-weight="600"'))
        for at, (name, values) in enumerate(rows):
            y = TOP + STEP * at
            if left == PANELS[0][0]:
                parts.append(text(left - 12, y + 22, name, ink, ' font-size="13" text-anchor="end"'))
            for line, (value, colour) in enumerate(zip(values, colours)):
                top = y + line * (BAR + 2)
                if value is None:
                    parts.append(text(left + 6, top + 10, "not supported", second,
                                      ' font-style="italic"'))
                    continue
                end = max(value / longest * width, 2)
                # Square at the axis, rounded at the end.
                r = min(3, end / 2)
                parts.append(
                    f'<path d="M{left} {top}h{end - r:.1f}q{r:g} 0 {r:g} {r:g}v{BAR - 2 * r:g}'
                    f'q0 {r:g}-{r:g} {r:g}H{left}z" fill="{colour}"/>'
                )
                bold = ' font-weight="600"' if line == 0 else ""
                parts.append(text(round(left + end + 6, 1), top + 10, label(value),
                                  second if line else ink, bold))
        parts.append(f'<path d="M{left} {TOP - 5}V{height - 8}" stroke="{axis}"/>')
    return "\n".join([*parts, "</svg>"]) + "\n"


def main():
    times, memory = tables()
    for theme in THEMES:
        path = ROOT / "assets" / f"benchmark-{theme}.svg"
        svg = chart(times, memory, theme)
        if "--check" not in sys.argv:
            path.write_text(svg, encoding="utf8", newline="\n")
        elif not path.exists() or path.read_text(encoding="utf8") != svg:
            sys.exit(f"readme_chart: {path.name} is old: python -I scripts/readme_chart.py")


main()
