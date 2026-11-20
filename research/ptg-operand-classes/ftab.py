"""Estrae la tabella Ftab da [MS-XLS] 2.5.198.17 (testo estratto dal PDF v20250819).

Uso: python -I ftab.py <MS-XLS.txt> [<ECMA-376-1.txt>] > ftab.tsv

Con il secondo argomento aggiunge la colonna ecma376: la sotto-sezione di
ECMA-376 Parte 1 §18.17.7 (funzioni predefinite di SpreadsheetML) che definisce
una funzione con lo stesso nome, vuota se non c'è. Serve a distinguere le
funzioni del foglio di lavoro dalle funzioni dei fogli macro (XLM). Aggiunge
anche la colonna ecma_range_args: gli argomenti che, secondo ECMA-376 Parte 1
§18.17.2 ("The list of function arguments that allow a range"), accettano un
intervallo senza intersezione implicita.

Il testo estratto dal PDF separa le due colonne della tabella: in ogni pagina
compaiono prima (o accanto) i valori 0xNNNN, poi i nomi delle funzioni con le
loro regole ABNF. Lo script accoppia, pagina per pagina, l'n-esimo valore con
l'n-esimo nome e controlla che i conteggi coincidano. Poi legge le regole
params-fixed e params-variable che chiudono la sezione e calcola, per ogni
funzione, l'arità minima e massima e la classe ABNF (ref, val, ref/val) di ogni
posizione. Usa solo la spec: nessun'altra fonte.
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


def parse_table(lines):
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
            else:  # continuazione della regola precedente
                entries[-1]["params"] += " " + s
        if names != len(p["values"]):
            sys.exit(f"pagina disallineata: {len(p['values'])} valori, {names} nomi: {p['items'][:3]}")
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
            sys.exit(f"token sconosciuto in {s!r} a {pos}")
        out.append(m.group(1))
        pos = m.end()
    return out


def parse_seq(toks, i, optional):
    """Restituisce (lista di (classe, obbligatorio), indice)."""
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
            sys.exit(f"token inatteso {t!r} in {toks}")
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
    """Sotto-sezioni di §18.17.7 e argomenti che accettano un intervallo (§18.17.2)."""
    sections, ranges = {}, {}
    lines = open(path, encoding="utf-8", errors="replace").read().split("\n")
    # Né l'indice né i titoli nel corpo sopravvivono interi all'estrazione dal
    # PDF: si uniscono le due fonti.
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


def main():
    entries, tail = parse_table(load(sys.argv[1]))
    ecma, ranges = ecma_sections(sys.argv[2]) if len(sys.argv) > 2 else (None, None)
    fixed = rule_names(tail, "params-fixed")
    variable = rule_names(tail, "params-variable")
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")
    print("iftab_hex\tiftab\tname\tptg\tmin\tmax\tclasses\tabnf"
          + ("\tecma376\tecma_range_args" if ecma is not None else ""))
    for e in entries:
        if e["rule"] is None:
            kind, params = "PtgFunc", []
        else:
            params, _ = parse_seq(tokenize(e["params"]), 0, False)
            inf, inv = e["rule"] in fixed, e["rule"] in variable
            assert inf != inv, e
            kind = "PtgFunc" if inf else "PtgFuncVar"
            if kind == "PtgFunc":
                assert all(req for _, req in params), e  # arità fissa davvero fissa
        mn = sum(1 for _, req in params if req)
        print("\t".join([
            f"0x{e['iftab']:04X}", str(e["iftab"]), e["name"], kind, str(mn), str(len(params)),
            rle([c for c, _ in params]), re.sub(r"\s+", " ", e["params"]),
        ] + ([ecma.get(e["name"], ""), ranges.get(e["name"], "")] if ecma is not None else [])))
    rules = {e["rule"] for e in entries if e["rule"]}
    missing = (fixed | variable) - rules
    if missing:
        print("regole elencate ma non trovate: " + ", ".join(sorted(missing)), file=sys.stderr)
    print(f"{len(entries)} funzioni", file=sys.stderr)


main()
