"""The files of the Editing fixtures that no program saves (#889 12.0b).

`python -I scripts/editing_probes.py DIRECTORY SOFFICE` starts from the files
that Excel saved in DIRECTORY and writes there: the xlsx, xls and ods that
LibreOffice saves of `recalc.xlsx`; the files changed by hand as an Editor
would, or as it must not; and `libreoffice.json`, what LibreOffice with its
default settings shows of each file. `make-fixtures.ps1 -Only editing` calls it.
"""

import csv
import json
import re
import struct
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

# A1 of `recalc`: exact in the text of xlsx and ods, not an RK number in xls.
OLD, NEW = 1234567.0078125, 5234567.0078125


def rezip(source, target, parts, drop=()):
    """Copies `source` to `target`; `parts` maps a name suffix to a change."""
    with zipfile.ZipFile(source) as a, zipfile.ZipFile(target, "w") as b:
        done = set()
        for info in a.infolist():
            if info.filename in drop:
                continue
            data = a.read(info)
            for suffix, change in parts.items():
                if info.filename.endswith(suffix):
                    data = change(data.decode()).encode()
                    done.add(suffix)
            out = zipfile.ZipInfo(info.filename)
            out.compress_type = 0 if info.filename == "mimetype" else 8
            b.writestr(out, data)
        assert done == set(parts), (source.name, set(parts) - done)


def replace(old, new):
    def change(text):
        assert old in text, old
        return text.replace(old, new)

    return change


def sub(pattern, new):
    def change(text):
        text, count = re.subn(pattern, new, text)
        assert count, pattern
        return text

    return change


def chain(*changes):
    def change(text):
        for each in changes:
            text = each(text)
        return text

    return change


FULL = sub(r"<calcPr ", '<calcPr fullCalcOnLoad="1" ')


def no_results(text):
    return re.sub(r"(</f>|<f [^>]*/>)<v>[^<]*</v>", r"\1", text)


def no_ods_results(text):
    def cell(match):
        if "table:formula=" not in match[1]:
            return match[0]
        # The type goes with the value: our Reader refuses a `float` without
        # its `office:value`.
        start = re.sub(r' (office|calcext):(value|value-type)="[^"]*"', "", match[1])
        return start + re.sub(r"<text:p>[^<]*</text:p>", "", match[2])

    return re.sub(
        r"(<table:table-cell[^>]*[^/]>)(.*?</table:table-cell>)", cell, text
    )


def edited(source, target, changes, drop_chain=True):
    """An edit as §9.6 has it: no Cached Result, `fullCalcOnLoad`, no
    `calcChain`, with `changes` to the parts they name."""
    parts = dict(changes)
    sheet = "xl/worksheets/sheet1.xml"
    parts[sheet] = chain(parts.get(sheet, str), no_results)
    parts["xl/workbook.xml"] = FULL
    drop = ()
    if drop_chain and "xl/calcChain.xml" in zipfile.ZipFile(source).namelist():
        drop = ("xl/calcChain.xml",)
        parts["[Content_Types].xml"] = sub(
            r'<Override PartName="/xl/calcChain.xml"[^>]*/>', ""
        )
        parts["xl/_rels/workbook.xml.rels"] = sub(
            r"<Relationship [^>]*calcChain[^>]*/>", ""
        )
    rezip(source, target, parts, drop)


def cell(ref, value=None):
    """Replaces the Cell `ref` with `value`, or empties it."""
    new = f'<c r="{ref}"/>' if value is None else f'<c r="{ref}"><v>{value}</v></c>'
    return sub(rf'<c r="{ref}"(?: [^>]*?)?(?:/>|>.*?</c>)', new)


def xls(source, stale, recalc0):
    """A1 changed in place, and the same with `RecalcId` at 0."""
    data = source.read_bytes()
    old, new = struct.pack("<d", OLD), struct.pack("<d", NEW)
    assert data.count(old) == 1, source.name
    data = bytearray(data.replace(old, new))
    stale.write_bytes(data)
    # RecalcId: type 0x01C1, length 8, the record type again, two reserved
    # bytes, then dwBuild ([MS-XLS] 2.4.215).
    at = data.find(struct.pack("<HHH", 0x01C1, 8, 0x01C1))
    assert at > 0, source.name
    data[at + 8 : at + 12] = bytes(4)
    recalc0.write_bytes(data)


def recalc(directory):
    value = replace(str(OLD), str(NEW))
    sheet = "xl/worksheets/sheet1.xml"
    for who, source in (("excel", "recalc"), ("lo", "recalc-libreoffice")):
        x = directory / f"{source}.xlsx"

        def out(name, x=x):
            return directory / f"recalc-{who}-{name}"

        rezip(x, out("stale.xlsx"), {sheet: value})
        rezip(x, out("full.xlsx"), {sheet: value, "xl/workbook.xml": FULL})
        rezip(x, out("novalue.xlsx"), {sheet: chain(value, no_results)})
        if who == "excel":
            rezip(
                x,
                out("nocalcpr.xlsx"),
                {sheet: value, "xl/workbook.xml": sub(r"<calcPr[^>]*/>", "")},
            )
        edited(x, out("edited.xlsx"), {sheet: value})
        ods = directory / f"{source}.ods"
        rezip(ods, out("stale.ods"), {"content.xml": value})
        rezip(ods, out("novalue.ods"), {"content.xml": chain(value, no_ods_results)})
        xls(directory / f"{source}.xls", out("stale.xls"), out("recalc0.xls"))


def tables(directory):
    base = directory / "table.xlsx"
    table = "xl/tables/table1.xml"
    rezip(
        base,
        directory / "table-header.xlsx",
        {"xl/sharedStrings.xml": replace(">Totale<", ">Somma<")},
    )
    # Entries without text that no Cell uses, as the Editor leaves them.
    rezip(
        base,
        directory / "sst-empty.xlsx",
        {"xl/sharedStrings.xml": replace("</sst>", "<si><t></t></si><si/></sst>")},
    )
    wide = sub(r' ref="A1:B2"', ' ref="A1:B3"')
    # Row 3 is already there, under the table.
    for name, change in (
        ("grow", wide),
        (
            "grow-old-filter",
            sub(r'(<table [^>]*?) ref="A1:B2"', r'\1 ref="A1:B3"'),
        ),
        ("grow-no-filter", chain(sub(r"<autoFilter [^>]*/>", ""), wide)),
    ):
        rezip(base, directory / f"table-{name}.xlsx", {table: change})
    # With a totals row (row 3) the new row is the one after it.
    rezip(
        directory / "table-totals.xlsx",
        directory / "table-totals-grow.xlsx",
        {table: sub(r'(<table [^>]*?) ref="A1:B3"', r'\1 ref="A1:B4"')},
    )


def others(directory):
    sheet = "xl/worksheets/sheet1.xml"
    arrays = directory / "arrays.xlsx"
    for name, first, rest in (
        ("classic", "C1", ("C2", "C3")),
        ("dynamic", "E1", ("E2", "E3")),
        ("data-table", "H2", ("H3", "H4")),
    ):
        changes = chain(cell(first, 99), *(cell(ref) for ref in rest))
        edited(arrays, directory / f"arrays-{name}.xlsx", {sheet: changes})
    external = directory / "external.xlsx"
    rezip(external, directory / "external-novalue.xlsx", {sheet: no_results})
    edited(external, directory / "external-full.xlsx", {})
    edited(
        directory / "strict.xlsx",
        directory / "strict-changed.xlsx",
        {sheet: replace(str(OLD), str(NEW))},
    )


def extensions(directory):
    """Extensions against the content (spec §9.6): Excel refuses each but
    `plain-as.dat`."""
    fixtures = directory.parent
    plain = directory / "recalc.xlsx"
    for source, name in (
        (fixtures / "macro.xlsm", "macro-as.xlsx"),
        (plain, "plain-as.xlsm"),
        (plain, "plain-as.dat"),
        (plain, "plain-as-template.xltx"),
    ):
        (directory / name).write_bytes(source.read_bytes())
    rezip(
        plain,
        directory / "template-as.xlsx",
        {"[Content_Types].xml": replace("sheet.main+xml", "template.main+xml")},
    )


def manual(directory):
    """Manual calculation, and what an Editor may leave behind (#889 12.0c)."""
    sheet, workbook = "xl/worksheets/sheet1.xml", "xl/workbook.xml"
    edit = directory / "recalc-excel-edited.xlsx"
    rezip(
        edit,
        directory / "manual.xlsx",
        {workbook: replace("<calcPr ", '<calcPr calcMode="manual" ')},
    )
    auto = '<calcPr calcId="191029" fullCalcOnLoad="1" calcMode="auto"/>'
    rezip(edit, directory / "m3-auto.xlsx", {workbook: sub(r"<calcPr[^>]*>", auto)})
    # CalcMode, type 0x000D: 1 automatic, 0 manual ([MS-XLS] 2.4.34).
    data = (directory / "recalc-excel-recalc0.xls").read_bytes()
    record = struct.pack("<HHH", 0x000D, 2, 1)
    assert data.count(record) == 1
    changed = data.replace(record, struct.pack("<HHH", 0x000D, 2, 0))
    (directory / "manual.xls").write_bytes(changed)
    rezip(
        directory / "recalc-lo-novalue.ods",
        directory / "manual.ods",
        {"settings.xml": sub(r'(config:name="AutoCalculate"[^>]*>)true', r"\1false")},
    )
    # The other Cells of the arrays keep their old results, or not.
    new = chain(cell("A1", 100), cell("A2", 200), cell("J1", 7), no_results)
    for name, gone in (
        ("arr-left", ()),
        ("arr-removed", ("C2", "C3", "E2", "E3", "H3", "H4")),
    ):
        changes = chain(new, *(cell(ref) for ref in gone))
        rezip(
            directory / "arrays.xlsx",
            directory / f"{name}.xlsx",
            {sheet: changes, workbook: FULL},
        )
    # A Value changed in a Table with a totals row, `calcChain` left.
    rezip(
        directory / "table-totals.xlsx",
        directory / "tot-value.xlsx",
        {sheet: cell("B3", 42)},
    )


def soffice_convert(soffice, profile, source, kind, out):
    subprocess.run(
        [
            soffice,
            "--headless",
            f"-env:UserInstallation={profile.as_uri()}",
            "--convert-to",
            kind,
            "--outdir",
            out,
            source,
        ],
        check=True,
        capture_output=True,
        timeout=180,
    )
    return out / f"{source.stem}.{kind}"


def main():
    directory = Path(sys.argv[1]).resolve()
    soffice = sys.argv[2]
    with tempfile.TemporaryDirectory() as temp:
        temp = Path(temp)
        # A new profile: the default settings.
        profile = temp / "profile"
        for kind in ("xlsx", "xls", "ods"):
            saved = soffice_convert(
                soffice, profile, directory / "recalc.xlsx", kind, temp
            )
            (directory / f"recalc-libreoffice.{kind}").write_bytes(saved.read_bytes())
        recalc(directory)
        tables(directory)
        others(directory)
        extensions(directory)
        manual(directory)
        shown = {}
        for source in sorted(directory.iterdir()):
            if source.suffix not in (".xlsx", ".xls", ".ods"):
                continue
            out = temp / f"csv-{source.name}"
            try:
                saved = soffice_convert(soffice, profile, source, "csv", out)
                with open(saved, encoding="utf-8", errors="replace", newline="") as f:
                    shown[source.name] = list(csv.reader(f))[:5]
            except (subprocess.CalledProcessError, FileNotFoundError):
                shown[source.name] = "not opened"
    text = json.dumps(shown, indent=1, ensure_ascii=False) + "\n"
    (directory / "libreoffice.json").write_text(text, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
