"""The names LibreOffice gives the Analysis ToolPak functions and the Error
Values in each interface language (#827 11.11 R33).

`python -I scripts/language_probes.py SOFFICE` writes into
tests/files/libreoffice/ `add-in-names-by-language.txt` (language, English
name, localized name) and `error-codes-by-language.txt` (language, English
code, localized code), tab separated. SOFFICE is the `soffice.com` of an MSI
extracted whole with `msiexec /a`: an installation without the language packs
writes the language of the system.
"""

import html
import re
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

OUT = Path(__file__).resolve().parents[1] / "crates/cellstream/tests/files/libreoffice"
LANGUAGES = (
    "en-US it de fr es pt-BR pt nl pl cs hu ru tr sv da nb fi ja ko zh-CN zh-TW "
    "uk ro el sk bg th vi id"
).split()
# The functions of the Analysis ToolPak, each with a number of arguments it takes.
FUNCTIONS = """
ACCRINT:6 ACCRINTM:4 AMORDEGRC:6 AMORLINC:6 BESSELI:2 BESSELJ:2 BESSELK:2
BESSELY:2 BIN2DEC:1 BIN2HEX:1 BIN2OCT:1 COMPLEX:2 CONVERT:3 COUPDAYBS:3
COUPDAYS:3 COUPDAYSNC:3 COUPNCD:3 COUPNUM:3 COUPPCD:3 CUMIPMT:6 CUMPRINC:6
DEC2BIN:1 DEC2HEX:1 DEC2OCT:1 DELTA:1 DISC:4 DOLLARDE:2 DOLLARFR:2 DURATION:5
EDATE:2 EFFECT:2 EOMONTH:2 ERF:1 ERFC:1 FACTDOUBLE:1 FVSCHEDULE:2 GCD:1
GESTEP:1 HEX2BIN:1 HEX2DEC:1 HEX2OCT:1 IMABS:1 IMAGINARY:1 IMARGUMENT:1
IMCONJUGATE:1 IMCOS:1 IMDIV:2 IMEXP:1 IMLN:1 IMLOG10:1 IMLOG2:1 IMPOWER:2
IMPRODUCT:1 IMREAL:1 IMSIN:1 IMSQRT:1 IMSUB:2 IMSUM:1 INTRATE:4 ISEVEN:1
ISODD:1 LCM:1 MDURATION:5 MROUND:2 MULTINOMIAL:1 NETWORKDAYS:2 NOMINAL:2
OCT2BIN:1 OCT2DEC:1 OCT2HEX:1 ODDFPRICE:8 ODDFYIELD:8 ODDLPRICE:7
ODDLYIELD:7 PRICE:6 PRICEDISC:4 PRICEMAT:5 QUOTIENT:2 RANDBETWEEN:2
RECEIVED:4 SERIESSUM:4 SQRTPI:1 TBILLEQ:3 TBILLPRICE:3 TBILLYIELD:3
WEEKNUM:1 WORKDAY:2 XIRR:2 XNPV:3 YEARFRAC:2 YIELD:6 YIELDDISC:4 YIELDMAT:5
""".split()
# The Error Values that LibreOffice translates; to it the others are `#NAME?`.
ERRORS = "#NULL! #DIV/0! #VALUE! #REF! #NAME? #NUM! #N/A #SPILL!".split()
ODF = "urn:oasis:names:tc:opendocument:xmlns"


def source():
    """A fods: a function with its FORMULA() per row, then an error per row."""
    names, rows = [], []
    for row, function in enumerate(FUNCTIONS, 1):
        name, count = function.split(":")
        names.append(name)
        rows.append([f"of:={name}({';'.join('1' * int(count))})", f"of:=FORMULA([.A{row}])"])
    rows += [[f"of:={code}"] for code in ERRORS]
    table = "".join(
        "<table:table-row>"
        + "".join(f'<table:table-cell table:formula="{html.escape(f)}"/>' for f in row)
        + "</table:table-row>"
        for row in rows
    )
    return names, (
        f'<?xml version="1.0" encoding="UTF-8"?><office:document xmlns:office="{ODF}:office:1.0" '
        f'xmlns:table="{ODF}:table:1.0" xmlns:of="{ODF}:of:1.2" office:version="1.3" '
        'office:mimetype="application/vnd.oasis.opendocument.spreadsheet">'
        f'<office:body><office:spreadsheet><table:table table:name="S">{table}'
        "</table:table></office:spreadsheet></office:body></office:document>"
    )


def converted(soffice, work, language):
    """The text of each Cell of the source, row by row, in `language`."""
    profile = work / language
    (profile / "user").mkdir(parents=True)
    (profile / "user/registrymodifications.xcu").write_text(
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<oor:items xmlns:oor="http://openoffice.org/2001/registry">'
        '<item oor:path="/org.openoffice.Office.Linguistic/General">'
        f'<prop oor:name="UILocale" oor:op="fuse"><value>{language}</value></prop></item></oor:items>',
        encoding="utf-8",
    )
    command = [soffice, f"-env:UserInstallation={profile.as_uri()}", "--headless"]
    command += ["--convert-to", "ods", "--outdir", str(profile), str(work / "in.fods")]
    subprocess.run(command, check=True, capture_output=True, timeout=120)
    content = zipfile.ZipFile(profile / "in.ods").read("content.xml").decode()
    return [
        [html.unescape(text) for text in re.findall(r"<text:p>(.*?)</text:p>", row)]
        for row in re.findall(r"<table:table-row[^>]*>.*?</table:table-row>", content)
    ]


def main():
    soffice = str(Path(sys.argv[1]).resolve())
    names, document = source()
    functions, errors = [], []
    with tempfile.TemporaryDirectory() as work:
        work = Path(work)
        (work / "in.fods").write_text(document, encoding="utf-8")
        for language in LANGUAGES:
            rows = converted(soffice, work, language)
            for name, texts in zip(names, rows, strict=False):
                localized = re.match(r"=([^(]+)\(", texts[-1])[1]
                functions.append(f"{language}\t{name}\t{localized}\n")
            for code, texts in zip(ERRORS, rows[len(names) :], strict=True):
                errors.append(f"{language}\t{code}\t{texts[0]}\n")
            print(language, flush=True)
    for file, lines in [("add-in-names", functions), ("error-codes", errors)]:
        (OUT / f"{file}-by-language.txt").write_text("".join(lines), encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
