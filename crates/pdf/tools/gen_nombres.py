"""Genera crates/pdf/src/names.rs: codificaciones de fuentes simples, cadenas estandar de CFF y
nombres de glifo a Unicode.

Las tablas son de normas: ISO 32000-2 anexo D (StandardEncoding, WinAnsiEncoding, MacRomanEncoding,
codificaciones de Symbol y ZapfDingbats), Adobe TN 5176 apendice A (cadenas estandar de CFF) y la
Adobe Glyph List y su lista de ZapfDingbats (licencia BSD de Adobe). Se leen de la copia que lleva
pdf.js (Apache 2.0) en src/core, en la version fijada en pruebas/suites.txt:

    python -I crates/pdf/tools/gen_nombres.py <pdf.js>/src/core > crates/pdf/src/names.rs

De la lista de glifos solo entran los nombres que usan esas tablas; el resto (uniXXXX, uXXXX...) se
calcula en codigo.
"""
import re
import sys


def array(src, name):
    m = re.search(r"const " + name + r" = \[(.*?)\];", src, re.S)
    return re.findall(r'"([^"]*)"', m.group(1))


def table(src, fn):
    m = re.search(r"const " + fn + r" = getLookupTableFactory\(function \(t\) \{(.*?)\n\}\);", src, re.S)
    out = {}
    for line in m.group(1).splitlines():
        mm = re.match(r'\s*t(?:\.([A-Za-z0-9_]+)|\["([^"]+)"\]) = (0x[0-9a-fA-F]+);', line)
        if mm:
            out[mm.group(1) or mm.group(2)] = int(mm.group(3), 16)
    return out


def rs_names(name, v, n):
    assert len(v) == n, (name, len(v))
    body = ", ".join('"%s"' % x for x in v)
    return "pub(crate) static %s: [&str; %d] = [%s];\n" % (name, n, body)


core = sys.argv[1]
enc = open(core + "/encodings.js", encoding="utf8").read()
cff = open(core + "/cff_parser.js", encoding="utf8").read()
gl = open(core + "/glyphlist.js", encoding="utf8").read()
encs = {
    "STANDARD": array(enc, "StandardEncoding"),
    "WIN_ANSI": array(enc, "WinAnsiEncoding"),
    "MAC_ROMAN": array(enc, "MacRomanEncoding"),
    "MAC_EXPERT": array(enc, "MacExpertEncoding"),
    "SYMBOL": array(enc, "SymbolSetEncoding"),
    "ZAPF_DINGBATS": array(enc, "ZapfDingbatsEncoding"),
}
strings = array(cff, "CFFStandardStrings")
agl = table(gl, "getGlyphsUnicode")
ding = table(gl, "getDingbatsGlyphsUnicode")
used = set(strings)
for k, v in encs.items():
    if k != "ZAPF_DINGBATS":
        used.update(v)
used.discard("")
pairs = sorted((n, agl[n]) for n in used if n in agl)
dpairs = sorted((n, u) for n, u in ding.items() if n != ".notdef")
out = ["// Generado por crates/pdf/tools/gen_nombres.py; no editar a mano.\n",
       "// Procedencia y licencias de los datos: ver ese script (ISO 32000-2 anexo D, Adobe TN 5176 y\n",
       "// Adobe Glyph List, licencia BSD de Adobe).\n\n"]
for k, v in encs.items():
    out.append(rs_names(k, v, 256))
out.append(rs_names("CFF_STRINGS", strings, 391))
out.append("/// Nombre de glifo a Unicode, ordenado por nombre.\n")
out.append("pub(crate) static GLYPH_UNICODE: [(&str, u32); %d] = [%s];\n" % (len(pairs), ", ".join('("%s", 0x%04X)' % p for p in pairs)))
out.append("/// Nombres de ZapfDingbats (`a1`...) a Unicode, ordenado por nombre.\n")
out.append("pub(crate) static DINGBATS_UNICODE: [(&str, u32); %d] = [%s];\n" % (len(dpairs), ", ".join('("%s", 0x%04X)' % p for p in dpairs)))
sys.stdout.reconfigure(encoding="utf8", newline="\n")
sys.stdout.write("".join(out))
