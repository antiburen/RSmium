#!/usr/bin/env python3
"""Genera las tablas de datos de rsm-url.

Uso: python gen_tables.py <dir_descargas> <dir_crate>

<dir_descargas> debe contener, descargados de sus fuentes oficiales:
  IdnaMappingTable.txt        https://www.unicode.org/Public/idna/latest/
  UnicodeData.txt             https://www.unicode.org/Public/UCD/latest/ucd/
  DerivedNormalizationProps.txt  (misma ruta)
  DerivedBidiClass.txt        https://www.unicode.org/Public/UCD/latest/ucd/extracted/
  DerivedJoiningType.txt      (misma ruta)
  license.txt                 https://www.unicode.org/license.txt
  public_suffix_list.dat      https://publicsuffix.org/list/public_suffix_list.dat

Escribe <dir_crate>/src/idna/tables.rs y <dir_crate>/data/public_suffix_list.txt.
"""
import os
import re
import sys

MAX = 0x110000


def read_lines(path):
    with open(path, encoding="utf-8") as f:
        return f.read().splitlines()


def parse_range(s):
    s = s.strip()
    if ".." in s:
        a, b = s.split("..")
        return int(a, 16), int(b, 16)
    v = int(s, 16)
    return v, v


def header_value(lines, key):
    for line in lines:
        if key in line:
            return line.lstrip("# ").strip()
    return ""


# ---------------------------------------------------------------- IDNA mapping

def gen_mapping(src):
    lines = read_lines(os.path.join(src, "IdnaMappingTable.txt"))
    version = header_value(lines[:20], "Version:")
    entries = []  # (start, end, status, mapping-list)
    for line in lines:
        line = line.split("#", 1)[0].strip()
        if not line:
            continue
        fields = [f.strip() for f in line.split(";")]
        a, b = parse_range(fields[0])
        status = fields[1]
        mapping = []
        if status in ("mapped", "disallowed_STD3_mapped") and len(fields) > 2 and fields[2]:
            mapping = [int(x, 16) for x in fields[2].split()]
        if status == "disallowed_STD3_valid":
            status = "valid"
        elif status == "disallowed_STD3_mapped":
            status = "mapped"
        entries.append((a, b, status, mapping))
    entries.sort()
    # Comprueba cobertura contigua.
    nxt = 0
    for a, b, _, _ in entries:
        assert a == nxt, hex(a)
        nxt = b + 1
    assert nxt == MAX

    pool = []
    pool_index = {}
    out = []  # (start, data)

    def pool_ref(mapping):
        s = "".join(chr(c) for c in mapping)
        if s not in pool_index:
            off = sum(len(p.encode("utf-8")) for p in pool)
            pool_index[s] = (off, len(s.encode("utf-8")))
            pool.append(s)
        off, ln = pool_index[s]
        assert off < (1 << 21) and ln < 256
        return (5 << 29) | (off << 8) | ln

    for a, b, status, mapping in entries:
        if status in ("valid", "deviation"):
            data = 0 << 29
        elif status == "ignored":
            data = 2 << 29
        elif status == "disallowed":
            data = 3 << 29
        elif status == "mapped":
            if len(mapping) == 1:
                delta = mapping[0] - a
                if a == b and -(1 << 28) <= delta < (1 << 28):
                    data = (4 << 29) | (delta & ((1 << 29) - 1))
                else:
                    # Rango con una sola cadena destino para todos.
                    data = pool_ref(mapping)
            else:
                data = pool_ref(mapping)
        else:
            raise SystemExit("estado desconocido " + status)
        # Para rangos con delta (un solo cp) intenta fusionar con el anterior.
        if out and out[-1][1] == data and (data >> 29) != 4:
            continue
        if out and (data >> 29) == 4 and out[-1][1] == data:
            continue
        out.append((a, data))
    # La fusion de deltas iguales consecutivos es valida: cp -> cp + delta.
    return version, out, "".join(pool)


# ---------------------------------------------------------- UnicodeData-based

def load_unicode_data(src):
    rows = {}
    first = None
    for line in read_lines(os.path.join(src, "UnicodeData.txt")):
        f = line.split(";")
        cp = int(f[0], 16)
        if f[1].endswith(", First>"):
            first = cp
            continue
        if f[1].endswith(", Last>"):
            for c in range(first, cp + 1):
                rows[c] = f
            continue
        rows[cp] = f
    return rows


def ranges_from_array(arr, keep):
    out = []
    start = None
    cur = None
    for cp in range(MAX):
        v = arr[cp]
        if v != cur:
            if cur is not None and keep(cur):
                out.append((start, cp - 1, cur))
            start, cur = cp, v
    if keep(cur):
        out.append((start, MAX - 1, cur))
    return out


def gen_normalization(src, ud):
    ccc = [0] * MAX
    decomp = {}
    for cp, f in ud.items():
        ccc[cp] = int(f[3])
        d = f[5]
        if d and not d.startswith("<"):
            decomp[cp] = [int(x, 16) for x in d.split()]
    excl = set()
    for line in read_lines(os.path.join(src, "DerivedNormalizationProps.txt")):
        line = line.split("#", 1)[0]
        if ";" not in line:
            continue
        r, prop = [x.strip() for x in line.split(";")[:2]]
        if prop == "Full_Composition_Exclusion":
            a, b = parse_range(r)
            excl.update(range(a, b + 1))

    def full(cp):
        if cp not in decomp:
            return [cp]
        res = []
        for c in decomp[cp]:
            res.extend(full(c))
        return res

    full_decomp = sorted((cp, full(cp)) for cp in decomp)
    compose = sorted(
        (d[0], d[1], cp)
        for cp, d in decomp.items()
        if len(d) == 2 and cp not in excl
    )
    ccc_ranges = ranges_from_array(ccc, lambda v: v != 0)
    return ccc_ranges, full_decomp, compose


def gen_marks(ud):
    arr = [0] * MAX
    for cp, f in ud.items():
        if f[2] in ("Mn", "Mc", "Me"):
            arr[cp] = 1
    return [(a, b) for a, b, _ in ranges_from_array(arr, lambda v: v == 1)]


BIDI_LONG = {
    "Left_To_Right": "L", "Right_To_Left": "R", "Arabic_Letter": "AL",
    "European_Terminator": "ET", "Boundary_Neutral": "BN",
}
BIDI_CLASSES = ["L", "R", "AL", "AN", "EN", "ES", "CS", "ET", "ON", "BN", "NSM", "OTHER"]


def gen_bidi(src):
    lines = read_lines(os.path.join(src, "DerivedBidiClass.txt"))
    arr = ["L"] * MAX
    for line in lines:
        m = re.match(r"#\s*@missing:\s*([0-9A-F.]+)\s*;\s*(\w+)", line)
        if m:
            a, b = parse_range(m.group(1))
            v = BIDI_LONG[m.group(2)]
            for c in range(a, b + 1):
                arr[c] = v
    for line in lines:
        line = line.split("#", 1)[0]
        if ";" not in line:
            continue
        r, v = [x.strip() for x in line.split(";")[:2]]
        a, b = parse_range(r)
        for c in range(a, b + 1):
            arr[c] = v
    idx = [BIDI_CLASSES.index(v) if v in BIDI_CLASSES else BIDI_CLASSES.index("OTHER") for v in arr]
    # Guarda solo los inicios de rango: (inicio, clase)
    out = []
    cur = None
    for cp in range(MAX):
        if idx[cp] != cur:
            cur = idx[cp]
            out.append((cp, cur))
    return out


JOIN = {"L": 1, "D": 2, "R": 3, "T": 4}


def gen_joining(src):
    arr = [0] * MAX
    for line in read_lines(os.path.join(src, "DerivedJoiningType.txt")):
        line = line.split("#", 1)[0]
        if ";" not in line:
            continue
        r, v = [x.strip() for x in line.split(";")[:2]]
        if v in JOIN:
            a, b = parse_range(r)
            for c in range(a, b + 1):
                arr[c] = JOIN[v]
    return ranges_from_array(arr, lambda v: v != 0)


def rust_str(s):
    out = []
    for ch in s:
        o = ord(ch)
        if 0x20 <= o < 0x7F and ch not in '"\\':
            out.append(ch)
        else:
            out.append("\\u{%x}" % o)
    return '"' + "".join(out) + '"'


def chunked(items, per_line):
    for i in range(0, len(items), per_line):
        yield " ".join(items[i:i + per_line])


def write_tables(src, crate):
    ud = load_unicode_data(src)
    version, mapping, pool = gen_mapping(src)
    ccc, decomp, compose = gen_normalization(src, ud)
    marks = gen_marks(ud)
    bidi = gen_bidi(src)
    joining = gen_joining(src)
    lic = read_lines(os.path.join(src, "license.txt"))
    o = []
    o.append("// Tablas generadas por tools/gen_tables.py. No editar a mano.")
    o.append("//")
    o.append("// Derivadas de los datos de Unicode: IdnaMappingTable.txt (%s)," % version)
    o.append("// UnicodeData.txt, DerivedNormalizationProps.txt, DerivedBidiClass.txt y")
    o.append("// DerivedJoiningType.txt, distribuidos bajo la siguiente licencia:")
    o.append("//")
    for line in lic:
        o.append(("// " + line).rstrip())
    o.append("")
    o.append("#![allow(clippy::unreadable_literal)]")
    o.append("")
    o.append("/// Tabla UTS #46: (inicio, dato). El rango termina donde empieza el siguiente.")
    o.append("/// dato >> 29: 0 valido, 2 ignorado, 3 prohibido, 4 delta en los 29 bits bajos,")
    o.append("/// 5 cadena en MAPPING_POOL con desplazamiento (bits 8..29) y longitud (bits 0..8).")
    o.append("pub(crate) static MAPPING: &[(u32, u32)] = &[")
    o.extend("    " + l for l in chunked(["(0x%X, 0x%X)," % e for e in mapping], 6))
    o.append("];")
    o.append("")
    o.append("pub(crate) static MAPPING_POOL: &str = " + rust_str(pool) + ";")
    o.append("")
    o.append("/// Clase combinatoria canonica distinta de cero: (inicio, fin, ccc).")
    o.append("pub(crate) static CCC: &[(u32, u32, u8)] = &[")
    o.extend("    " + l for l in chunked(["(0x%X, 0x%X, %d)," % e for e in ccc], 5))
    o.append("];")
    o.append("")
    dpool = []
    drows = []
    for cp, d in decomp:
        drows.append("(0x%X, %d, %d)," % (cp, len(dpool), len(d)))
        dpool.extend(d)
    o.append("/// Descomposicion canonica completa: (cp, desplazamiento, longitud) en DECOMP_POOL.")
    o.append("pub(crate) static DECOMP: &[(u32, u16, u8)] = &[")
    o.extend("    " + l for l in chunked(drows, 6))
    o.append("];")
    o.append("")
    o.append("pub(crate) static DECOMP_POOL: &[u32] = &[")
    o.extend("    " + l for l in chunked(["0x%X," % c for c in dpool], 10))
    o.append("];")
    o.append("")
    o.append("/// Composiciones primarias: (primero, segundo, compuesto), ordenadas.")
    o.append("pub(crate) static COMPOSE: &[(u32, u32, u32)] = &[")
    o.extend("    " + l for l in chunked(["(0x%X, 0x%X, 0x%X)," % e for e in compose], 4))
    o.append("];")
    o.append("")
    o.append("/// General_Category=Mark: (inicio, fin).")
    o.append("pub(crate) static MARKS: &[(u32, u32)] = &[")
    o.extend("    " + l for l in chunked(["(0x%X, 0x%X)," % e for e in marks], 6))
    o.append("];")
    o.append("")
    o.append("/// Bidi_Class: (inicio, clase). Clases: " + ", ".join(BIDI_CLASSES) + ".")
    o.append("pub(crate) static BIDI: &[(u32, u8)] = &[")
    o.extend("    " + l for l in chunked(["(0x%X, %d)," % e for e in bidi], 8))
    o.append("];")
    o.append("")
    o.append("/// Joining_Type: (inicio, fin, tipo). 1 L, 2 D, 3 R, 4 T.")
    o.append("pub(crate) static JOINING: &[(u32, u32, u8)] = &[")
    o.extend("    " + l for l in chunked(["(0x%X, 0x%X, %d)," % e for e in joining], 5))
    o.append("];")
    o.append("")
    with open(os.path.join(crate, "src", "idna", "tables.rs"), "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(o))


# ------------------------------------------------------------------------ PSL

def punycode_label(label):
    if all(ord(c) < 0x80 for c in label):
        return label
    return "xn--" + label.encode("punycode").decode("ascii")


def write_psl(src, crate):
    lines = read_lines(os.path.join(src, "public_suffix_list.dat"))
    version = header_value(lines[:20], "VERSION:").lstrip("/ ")
    commit = header_value(lines[:20], "COMMIT:").lstrip("/ ")
    rules = {}
    max_labels = 0
    private = None
    for line in lines:
        line = line.strip()
        if line == "// ===BEGIN ICANN DOMAINS===":
            private = False
        elif line == "// ===BEGIN PRIVATE DOMAINS===":
            private = True
        if not line or line.startswith("//"):
            continue
        if private is None:
            raise SystemExit("PSL: regla fuera de las secciones ICANN y PRIVATE")
        rule = line.split()[0].lower()
        prefix = ""
        if rule.startswith("!"):
            prefix, rule = "!", rule[1:]
        labels = [punycode_label(l) for l in rule.split(".")]
        max_labels = max(max_labels, len(labels))
        key = prefix + ".".join(labels)
        # Una regla repetida en las dos secciones cuenta como ICANN.
        rules[key] = rules.get(key, True) and private
    order = sorted(rules, key=lambda s: s.encode("ascii"))
    rules = [r + (" p" if rules[r] else "") for r in order]
    out = [
        "// This Source Code Form is subject to the terms of the Mozilla Public",
        "// License, v. 2.0. If a copy of the MPL was not distributed with this",
        "// file, You can obtain one at https://mozilla.org/MPL/2.0/.",
        "//",
        "// Public Suffix List, https://publicsuffix.org/list/public_suffix_list.dat",
        "// " + version,
        "// " + commit,
        "//",
        "// Same rules as the original file (ICANN and PRIVATE sections), converted by",
        "// tools/gen_tables.py: comments removed, IDN labels in punycode, one rule",
        "// per line sorted by bytes, rules of the PRIVATE section followed by \" p\".",
        "// The original Source Code Form is available at the address above.",
        "// MAX_LABELS %d" % max_labels,
    ]
    with open(os.path.join(crate, "data", "public_suffix_list.txt"), "w", encoding="ascii", newline="\n") as f:
        f.write("\n".join(out + rules) + "\n")


def main():
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    src, crate = sys.argv[1], sys.argv[2]
    write_tables(src, crate)
    write_psl(src, crate)


if __name__ == "__main__":
    main()
