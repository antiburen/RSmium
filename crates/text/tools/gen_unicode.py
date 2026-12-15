#!/usr/bin/env python3
"""Genera src/unicode/tables.rs a partir de los archivos UCD.

Uso: python gen_unicode.py <dir_ucd> <salida.rs>

El directorio debe contener (planos, sin subcarpetas):
DerivedBidiClass.txt BidiBrackets.txt BidiMirroring.txt GraphemeBreakProperty.txt
WordBreakProperty.txt LineBreak.txt EastAsianWidth.txt emoji-data.txt
DerivedCoreProperties.txt Scripts.txt DerivedJoiningType.txt DerivedGeneralCategory.txt
DerivedCombiningClass.txt PropertyValueAliases.txt
"""
import os
import sys

N = 0x110000

BIDI = ["L", "R", "AL", "EN", "ES", "ET", "AN", "CS", "NSM", "BN", "B", "S", "WS", "ON",
        "LRE", "LRO", "RLE", "RLO", "PDF", "LRI", "RLI", "FSI", "PDI"]
GCB = ["XX", "CR", "LF", "CN", "EX", "ZWJ", "RI", "PP", "SM", "L", "V", "T", "LV", "LVT"]
WB = ["XX", "CR", "LF", "NL", "Extend", "ZWJ", "RI", "FO", "KA", "HL", "LE", "SQ", "DQ",
      "MN", "ML", "MB", "NU", "EX", "WSegSpace"]
LB = ["XX", "BK", "CR", "LF", "NL", "SP", "ZW", "ZWJ", "CM", "WJ", "GL", "BA", "BB", "B2",
      "HY", "HH", "CB", "CL", "CP", "EX", "IN", "NS", "OP", "QU", "IS", "NU", "PO", "PR",
      "SY", "AI", "AL", "CJ", "EB", "EM", "H2", "H3", "HL", "ID", "JL", "JV", "JT", "RI",
      "SA", "SG", "AK", "AP", "AS", "VF", "VI"]
GC = ["Cn", "Lu", "Ll", "Lt", "Lm", "Lo", "Mn", "Mc", "Me", "Nd", "Nl", "No", "Pc", "Pd",
      "Ps", "Pe", "Pi", "Pf", "Po", "Sm", "Sc", "Sk", "So", "Zs", "Zl", "Zp", "Cc", "Cf",
      "Cs", "Co"]
JT = ["U", "C", "D", "R", "L", "T"]
INCB = ["None", "Linker", "Consonant", "Extend"]


def parse_aliases(path):
    al = {}
    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.split("#")[0].strip()
            if not line:
                continue
            parts = [p.strip() for p in line.split(";")]
            prop = parts[0]
            for p in parts[1:]:
                al.setdefault(prop, {})[p] = parts[1]
    return al


def ranges(path, field=1, want=None):
    """Devuelve lista de (ini, fin, valor) incluidos @missing en orden."""
    out = []
    with open(path, encoding="utf-8") as f:
        for raw in f:
            line = raw.strip()
            if line.startswith("# @missing:"):
                body = line[len("# @missing:"):].strip()
                parts = [p.strip() for p in body.split(";")]
                if want is not None:
                    if len(parts) < 3 or parts[1] != want:
                        continue
                    val = parts[2]
                else:
                    val = parts[field]
                a, b = parts[0].split("..")
                out.append((int(a, 16), int(b, 16), val, True))
                continue
            line = line.split("#")[0].strip()
            if not line:
                continue
            parts = [p.strip() for p in line.split(";")]
            if want is not None:
                if len(parts) < 2 or parts[1] != want:
                    continue
                val = parts[2] if len(parts) > 2 else "Y"
            else:
                val = parts[field]
            r = parts[0]
            if ".." in r:
                a, b = r.split("..")
            else:
                a = b = r
            out.append((int(a, 16), int(b, 16), val, False))
    return out


def fill(arr, rs, conv):
    # Primero los @missing en orden, luego los explicitos.
    for a, b, v, m in rs:
        if m:
            x = conv(v)
            for c in range(a, b + 1):
                arr[c] = x
    for a, b, v, m in rs:
        if not m:
            x = conv(v)
            for c in range(a, b + 1):
                arr[c] = x


def main():
    d, outp = sys.argv[1], sys.argv[2]
    p = lambda n: os.path.join(d, n)
    al = parse_aliases(p("PropertyValueAliases.txt"))

    def short(prop, v):
        return al[prop][v]

    bidi = [0] * N
    fill(bidi, ranges(p("DerivedBidiClass.txt")), lambda v: BIDI.index(short("bc", v)))
    gcb = [0] * N
    fill(gcb, ranges(p("GraphemeBreakProperty.txt")), lambda v: GCB.index(short("GCB", v)))
    wbmap = {"Other": "XX", "CR": "CR", "LF": "LF", "Newline": "NL", "Extend": "Extend",
             "ZWJ": "ZWJ", "Regional_Indicator": "RI", "Format": "FO", "Katakana": "KA",
             "Hebrew_Letter": "HL", "ALetter": "LE", "Single_Quote": "SQ",
             "Double_Quote": "DQ", "MidNumLet": "MB", "MidLetter": "ML", "MidNum": "MN",
             "Numeric": "NU", "ExtendNumLet": "EX", "WSegSpace": "WSegSpace"}
    wb = [0] * N
    fill(wb, ranges(p("WordBreakProperty.txt")), lambda v: WB.index(wbmap[v]))
    lb = [0] * N
    fill(lb, ranges(p("LineBreak.txt")), lambda v: LB.index(short("lb", v)))
    ea = [0] * N
    fill(ea, ranges(p("EastAsianWidth.txt")), lambda v: 1 if short("ea", v) in ("F", "W", "H") else 0)
    ext = [0] * N
    for a, b, v, m in ranges(p("emoji-data.txt")):
        if v == "Extended_Pictographic" and not m:
            for c in range(a, b + 1):
                ext[c] = 1
    incb = [0] * N
    fill(incb, ranges(p("DerivedCoreProperties.txt"), want="InCB"), lambda v: INCB.index(v))
    scr_rs = ranges(p("Scripts.txt"))
    names = sorted(set(al["sc"][v] for v in al["sc"]))
    # Zyyy, Zinh, Zzzz primero para que tengan indices fijos.
    order = ["Zzzz", "Zyyy", "Zinh"] + [n for n in names if n not in ("Zzzz", "Zyyy", "Zinh")]
    scr = [0] * N
    fill(scr, scr_rs, lambda v: order.index(short("sc", v)))
    jt = [0] * N
    fill(jt, ranges(p("DerivedJoiningType.txt")), lambda v: JT.index(short("jt", v)))
    gc = [0] * N
    fill(gc, ranges(p("DerivedGeneralCategory.txt")), lambda v: GC.index(short("gc", v)))
    ccc = [0] * N
    fill(ccc, ranges(p("DerivedCombiningClass.txt")), lambda v: int(v) if v.isdigit() else 0)

    recs = {}
    reclist = []
    vals = [0] * N
    for c in range(N):
        r = (bidi[c] | (gcb[c] << 5) | (wb[c] << 9) | (lb[c] << 14) | (ea[c] << 20)
             | (ext[c] << 21) | (incb[c] << 22) | (scr[c] << 24) | (jt[c] << 32)
             | (gc[c] << 35) | (ccc[c] << 40))
        i = recs.get(r)
        if i is None:
            i = len(reclist)
            recs[r] = i
            reclist.append(r)
        vals[c] = i
    assert len(reclist) < 65536

    B3 = 16
    B2 = 16
    s3 = []
    s3idx = {}
    mid = []
    for c in range(0, N, B3):
        blk = tuple(vals[c:c + B3])
        i = s3idx.get(blk)
        if i is None:
            i = len(s3) // B3
            s3idx[blk] = i
            s3.extend(blk)
        mid.append(i)
    s2 = []
    s2idx = {}
    s1 = []
    for c in range(0, len(mid), B2):
        blk = tuple(mid[c:c + B2])
        i = s2idx.get(blk)
        if i is None:
            i = len(s2) // B2
            s2idx[blk] = i
            s2.extend(blk)
        s1.append(i)
    assert max(s3) < 65536 and max(s2) < 65536

    mirrors = []
    for a, b, v, m in ranges(p("BidiMirroring.txt")):
        if not m:
            mirrors.append((a, int(v, 16)))
    brackets = []
    with open(p("BidiBrackets.txt"), encoding="utf-8") as f:
        for line in f:
            line = line.split("#")[0].strip()
            if not line:
                continue
            a, b, t = [x.strip() for x in line.split(";")]
            brackets.append((int(a, 16), int(b, 16), 1 if t == "o" else 2))

    def arr(name, ty, data, per=24):
        o = [f"pub(crate) static {name}: [{ty}; {len(data)}] = ["]
        for i in range(0, len(data), per):
            o.append("    " + ", ".join(str(x) for x in data[i:i + per]) + ",")
        o.append("];")
        return "\n".join(o)

    out = []
    out.append("// Archivo generado por tools/gen_unicode.py a partir del UCD. No editar a mano.")
    out.append("#![allow(clippy::unreadable_literal)]")
    out.append("")
    out.append(f"pub(crate) const BLOCK3: usize = {B3};")
    out.append(f"pub(crate) const BLOCK2: usize = {B2};")
    out.append(arr("STAGE1", "u16", s1))
    out.append(arr("STAGE2", "u16", s2))
    out.append(arr("STAGE3", "u16", s3))
    out.append(arr("RECORDS", "u64", reclist, 8))
    out.append(arr("MIRRORS", "(u32, u32)", [f"(0x{a:X}, 0x{b:X})" for a, b in mirrors], 6))
    out.append(arr("BRACKETS", "(u32, u32, u8)", [f"(0x{a:X}, 0x{b:X}, {t})" for a, b, t in brackets], 6))
    out.append(arr("SCRIPT_ISO", "[u8; 4]", [f"*b\"{n}\"" for n in order], 8))
    for i, n in enumerate(order):
        out.append(f"pub const SC_{n.upper()}: u8 = {i};")
    with open(outp, "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(out) + "\n")
    tot = len(s1) * 2 + len(s2) * 2 + len(s3) * 2 + len(reclist) * 8
    print(f"records={len(reclist)} s1={len(s1)} s2={len(s2)} s3={len(s3)} bytes={tot}")


if __name__ == "__main__":
    main()
