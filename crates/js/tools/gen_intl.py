#!/usr/bin/env python3
"""Genera data/intl.bin, los datos de `Intl` de rsm-js, a partir de CLDR y de la UCD.

Uso: python gen_intl.py <dir_cldr> <dir_ucd> <dir_crate>

<dir_cldr> contiene, descomprimidos de sus paquetes oficiales (npm `cldr-*`, misma version; hoy la 48.1.0):
  core/  numbers-full/  dates-full/  localenames-full/  units-full/  misc-full/
  allkeys_CLDR.txt      common/uca/ del repositorio de CLDR
  unicode-license.txt   https://www.unicode.org/license.txt
<dir_ucd> contiene GraphemeBreakProperty.txt, WordBreakProperty.txt, SentenceBreakProperty.txt,
emoji-data.txt y DerivedCoreProperties.txt.

Formato (todo little-endian, sin alineacion): "RSMI", desplazamiento del mapa raiz y nodos.
  cadena: u16 longitud + UTF-8          lista: u32 n + n valores u32
  mapa:   u32 n + n pares (clave, valor) ordenados por los bytes de la clave
  bytes:  u32 longitud + datos
Un valor es el desplazamiento de otro nodo. Los nodos iguales se escriben una sola vez, asi
que las variantes regionales solo ocupan lo que cambian.
"""
import json
import os
import struct
import sys

LOCALES = ["es", "es-419", "es-MX", "en", "en-GB", "fr", "de", "it", "pt", "pt-PT", "ca", "gl", "eu"]
# Tailoring de la colacion (common/collation/*.xml de CLDR): &N<ñ<<<Ñ.
ENYE = {"es", "es-419", "es-MX", "gl", "eu"}

UNITS = ("acre bit byte celsius centimeter day degree fahrenheit fluid-ounce foot gallon gigabit gigabyte gram hectare "
         "hour inch kilobit kilobyte kilogram kilometer liter megabit megabyte meter microsecond mile mile-scandinavian "
         "milliliter millimeter millisecond minute month nanosecond ounce percent petabyte pound second stone terabit "
         "terabyte week yard year").split()

# Zonas reconocibles por su tabla de cambios: minutos estandar, minutos en verano, regla; la
# primera de cada grupo es la que se anuncia.
ZONES = [
    (0, 0, "-", "UTC Etc/UTC Etc/GMT GMT Etc/UCT Etc/Zulu Etc/Greenwich Etc/Universal UCT Zulu Universal Greenwich Etc/GMT0 GMT0 Etc/GMT+0 Etc/GMT-0 GMT+0 GMT-0"),
    (0, 60, "EU", "Europe/London Europe/Lisbon Atlantic/Canary Europe/Dublin"),
    (60, 120, "EU", "Europe/Madrid Europe/Paris Europe/Berlin Europe/Rome Europe/Amsterdam Europe/Brussels Europe/Vienna Europe/Zurich "
                    "Europe/Stockholm Europe/Oslo Europe/Copenhagen Europe/Warsaw Europe/Prague Europe/Budapest Europe/Andorra Europe/Luxembourg"),
    (120, 180, "EU", "Europe/Athens Europe/Helsinki Europe/Bucharest Europe/Sofia Europe/Kyiv Europe/Riga Europe/Vilnius Europe/Tallinn"),
    (180, 180, "-", "Europe/Moscow Europe/Istanbul Asia/Riyadh"),
    (240, 240, "-", "Asia/Dubai"),
    (330, 330, "-", "Asia/Kolkata Asia/Calcutta"),
    (480, 480, "-", "Asia/Shanghai Asia/Singapore Asia/Hong_Kong Asia/Taipei Australia/Perth"),
    (540, 540, "-", "Asia/Tokyo Asia/Seoul"),
    (-180, -180, "-", "America/Sao_Paulo America/Argentina/Buenos_Aires America/Montevideo"),
    (-240, -240, "-", "America/Caracas America/La_Paz America/Puerto_Rico"),
    (-300, -300, "-", "America/Bogota America/Lima America/Panama"),
    (-360, -360, "-", "America/Mexico_City America/Guatemala America/Costa_Rica"),
    (-420, -420, "-", "America/Phoenix"),
    (-600, -600, "-", "Pacific/Honolulu"),
    (-240, -180, "US", "America/Halifax"),
    (-300, -240, "US", "America/New_York America/Toronto"),
    (-360, -300, "US", "America/Chicago"),
    (-420, -360, "US", "America/Denver"),
    (-480, -420, "US", "America/Los_Angeles America/Vancouver"),
    (-540, -480, "US", "America/Anchorage"),
]

# Bloques con pesos de colacion (el resto se ordena por punto de codigo tras ellos).
COLLATION_RANGES = [(0x0000, 0x052F), (0x1E00, 0x214F)]

GCB = ["XX", "CR", "LF", "Control", "Extend", "ZWJ", "Regional_Indicator", "Prepend", "SpacingMark", "L", "V", "T", "LV", "LVT"]
WB = ["XX", "CR", "LF", "Newline", "Extend", "ZWJ", "Regional_Indicator", "Format", "Katakana", "Hebrew_Letter", "ALetter",
      "Single_Quote", "Double_Quote", "MidNumLet", "MidLetter", "MidNum", "Numeric", "ExtendNumLet", "WSegSpace"]
SB = ["XX", "CR", "LF", "Extend", "Sep", "Format", "Sp", "Lower", "Upper", "OLetter", "Numeric", "ATerm", "SContinue", "STerm", "Close"]
INCB = ["None", "Linker", "Consonant", "Extend"]


class Blob:
    def __init__(self):
        self.out = bytearray(b"RSMI\0\0\0\0")
        self.seen = {}

    def _put(self, kind, body):
        key = (kind, bytes(body))
        if key not in self.seen:
            self.seen[key] = len(self.out)
            self.out += body
        return self.seen[key]

    def s(self, text):
        b = text.encode("utf-8")
        if len(b) > 0xFFFF:
            raise ValueError("cadena demasiado larga")
        return self._put("s", struct.pack("<H", len(b)) + b)

    def lst(self, values):
        return self._put("l", struct.pack("<I%dI" % len(values), len(values), *values))

    def sl(self, strings):
        return self.lst([self.s(x) for x in strings])

    def map(self, d):
        items = sorted(((k.encode("utf-8"), v) for k, v in d.items()), key=lambda kv: kv[0])
        body = bytearray(struct.pack("<I", len(items)))
        for k, v in items:
            body += struct.pack("<II", self.s(k.decode("utf-8")), v)
        return self._put("m", body)

    def sm(self, d):
        return self.map({k: self.s(v) for k, v in d.items()})

    def raw(self, data):
        return self._put("b", struct.pack("<I", len(data)) + bytes(data))

    def finish(self, root):
        struct.pack_into("<I", self.out, 4, root)
        return bytes(self.out)


def load(*parts):
    with open(os.path.join(*parts), encoding="utf-8") as f:
        return json.load(f)


def counts(d, prefix):
    """{'<prefix>-count-one': x} -> {'one': x}"""
    p = prefix + "-count-"
    return {k[len(p):]: v for k, v in d.items() if k.startswith(p)}


def strip_samples(rule):
    return rule.split("@")[0].strip()


def build_locale(b, cldr, loc, current, lang_keep):
    m = {}
    num = load(cldr, "numbers-full", "main", loc, "numbers.json")["main"][loc]["numbers"]
    sy = num["symbols-numberSystem-latn"]
    m["n.sym"] = b.sl([sy["decimal"], sy["group"], sy["percentSign"], sy["plusSign"], sy["minusSign"], sy["exponential"],
                       sy["superscriptingExponent"], sy["perMille"], sy["infinity"], sy["nan"], sy.get("approximatelySign", "~")])
    cf = num["currencyFormats-numberSystem-latn"]
    dec = num["decimalFormats-numberSystem-latn"]
    m["n.pat"] = b.sl([dec["standard"], num["percentFormats-numberSystem-latn"]["standard"], cf["standard"], cf["accounting"],
                       num["scientificFormats-numberSystem-latn"]["standard"]])
    m["n.mgd"] = b.s(str(num.get("minimumGroupingDigits", "1")))

    def compact(d):
        out = {}
        for k, v in d.items():
            base, _, cnt = k.partition("-count-")
            out["%d-%s" % (len(base) - 1, cnt)] = v
        return b.sm(out)
    m["n.cs"] = compact(dec["short"]["decimalFormat"])
    m["n.cl"] = compact(dec["long"]["decimalFormat"])
    m["n.ccs"] = compact(cf["short"]["standard"])
    misc = num["miscPatterns-numberSystem-latn"]
    m["n.misc"] = b.sl([misc["range"], misc["approximately"]])
    m["n.cup"] = b.sm(counts(cf, "unitPattern"))

    cur = load(cldr, "numbers-full", "main", loc, "currencies.json")["main"][loc]["numbers"]["currencies"]
    sym, nar, name, pl = {}, {}, {}, {}
    for code in current:
        c = cur.get(code)
        if not c:
            continue
        if c.get("symbol", code) != code:
            sym[code] = c["symbol"]
        if c.get("symbol-alt-narrow", c.get("symbol", code)) != c.get("symbol", code):
            nar[code] = c["symbol-alt-narrow"]
        if "displayName" in c:
            name[code] = c["displayName"]
        for k, v in counts(c, "displayName").items():
            if v != c.get("displayName"):
                pl[code + "-" + k] = v
    m["c.sym"], m["c.nar"], m["c.name"], m["c.pl"] = b.sm(sym), b.sm(nar), b.sm(name), b.sm(pl)

    units = load(cldr, "units-full", "main", loc, "units.json")["main"][loc]["units"]
    for width in ("long", "short", "narrow"):
        u, out = units[width], {}
        for key, v in u.items():
            if "-" not in key or not isinstance(v, dict):
                continue
            unit = key.split("-", 1)[1]
            parts = unit.split("-per-")
            if not all(p in UNITS for p in parts):
                continue
            for k, pat in counts(v, "unitPattern").items():
                out[unit + "-" + k] = pat
            if "displayName" in v:
                out[unit + "-name"] = v["displayName"]
            if "perUnitPattern" in v:
                out[unit + "-per"] = v["perUnitPattern"]
        out["per"] = u["per"]["compoundUnitPattern"]
        m["u." + width] = b.sm(out)

    g = load(cldr, "dates-full", "main", loc, "ca-gregorian.json")["main"][loc]["dates"]["calendars"]["gregorian"]

    def names(src, widths, n):
        out = []
        for ctx in ("format", "stand-alone"):
            for w in widths:
                d = src[ctx][w]
                out.append(b.sl([d[k] for k in n]))
        return b.lst(out)
    m["d.mon"] = names(g["months"], ("abbreviated", "wide", "narrow"), [str(i) for i in range(1, 13)])
    m["d.day"] = names(g["days"], ("abbreviated", "wide", "narrow", "short"), ["sun", "mon", "tue", "wed", "thu", "fri", "sat"])
    dp = g["dayPeriods"]["format"]
    m["d.ampm"] = b.sl([dp[w][k] for w in ("abbreviated", "wide", "narrow") for k in ("am", "pm")])
    flex = {}
    for w, tag in (("abbreviated", "a"), ("wide", "w"), ("narrow", "n")):
        for k, v in dp[w].items():
            if "-alt" not in k and k not in ("am", "pm"):
                flex[k + "-" + tag] = v
    m["d.dp"] = b.sm(flex)
    e = g["eras"]
    m["d.era"] = b.sl([e[w][k] for w in ("eraAbbr", "eraNames", "eraNarrow") for k in ("0", "1")])
    four = ("full", "long", "medium", "short")

    def pat(v):
        return v if isinstance(v, str) else v.get("_value", "")
    m["d.df"] = b.sl([pat(g["dateFormats"][k]) for k in four])
    m["d.tf"] = b.sl([pat(g["timeFormats"][k]) for k in four])
    dtf = g["dateTimeFormats"]
    m["d.dtf"] = b.sl([pat(dtf[k]) for k in four])
    at = g.get("dateTimeFormats-atTime", {}).get("standard", {})
    m["d.dtfat"] = b.sl([pat(at.get(k, dtf[k])) for k in four])
    m["d.avail"] = b.sm({k: v for k, v in dtf["availableFormats"].items() if "-" not in k})
    iv = {}
    for sk, d in dtf["intervalFormats"].items():
        if isinstance(d, dict):
            for field, p in d.items():
                if "-alt" not in field:
                    iv[sk + "/" + field] = p
    m["d.int"] = b.sm(iv)
    m["d.intfb"] = b.s(dtf["intervalFormats"]["intervalFormatFallback"])

    tz = load(cldr, "dates-full", "main", loc, "timeZoneNames.json")["main"][loc]["dates"]["timeZoneNames"]
    m["tz.fmt"] = b.sl([tz.get("hourFormat", "+HH:mm;-HH:mm"), tz.get("gmtFormat", "GMT{0}"), tz.get("gmtZeroFormat", "GMT"),
                        tz.get("regionFormat", "{0}")])
    mz = {}
    for name_, d in tz.get("metazone", {}).items():
        if name_ not in current["__metazones"]:
            continue
        for w in ("long", "short"):
            for t in ("generic", "standard", "daylight"):
                if t in d.get(w, {}):
                    mz["%s/%s%s" % (name_, w[0], t[0])] = d[w][t]
    for z in current["__zones"]:
        node = tz.get("zone", {})
        for part in z.split("/"):
            node = node.get(part, {}) if isinstance(node, dict) else {}
        for w in ("long", "short"):
            for t in ("generic", "standard", "daylight"):
                if t in node.get(w, {}) and z != "Etc/UTC":
                    mz["%s/%s%s" % (z, w[0], t[0])] = node[w][t]
    utc = tz.get("zone", {}).get("Etc", {}).get("UTC", {})
    for w in ("long", "short"):
        if "standard" in utc.get(w, {}):
            mz["UTC/%ss" % w[0]] = utc[w]["standard"]
    m["tz.meta"] = b.sm(mz)

    fields = load(cldr, "dates-full", "main", loc, "dateFields.json")["main"][loc]["dates"]["fields"]
    rel, fn = {}, {}
    for unit in ("year", "quarter", "month", "week", "day", "hour", "minute", "second"):
        for suffix, tag in (("", "l"), ("-short", "s"), ("-narrow", "n")):
            f = fields.get(unit + suffix, {})
            for k, v in f.items():
                if k.startswith("relative-type-"):
                    rel["%s-%s/%s" % (unit, tag, k[len("relative-type-"):])] = v
                elif k.startswith("relativeTime-type-"):
                    d = "f" if k.endswith("future") else "p"
                    for c, p in counts(v, "relativeTimePattern").items():
                        rel["%s-%s/%s-%s" % (unit, tag, d, c)] = p
    m["r"] = b.sm(rel)
    for js, cl in (("era", "era"), ("year", "year"), ("quarter", "quarter"), ("month", "month"), ("weekOfYear", "week"),
                   ("weekday", "weekday"), ("day", "day"), ("dayPeriod", "dayperiod"), ("hour", "hour"), ("minute", "minute"),
                   ("second", "second"), ("timeZoneName", "zone")):
        for suffix, tag in (("", "long"), ("-short", "short"), ("-narrow", "narrow")):
            v = fields.get(cl + suffix, {}).get("displayName")
            if v:
                fn["%s-%s" % (js, tag)] = v
    m["dn.field"] = b.sm(fn)

    ln = os.path.join(cldr, "localenames-full", "main", loc)
    langs = load(ln, "languages.json")["main"][loc]["localeDisplayNames"]["languages"]
    m["dn.lang"] = b.sm({k: v for k, v in langs.items() if "-alt-" not in k and k.split("-")[0] in lang_keep})
    scripts = load(ln, "scripts.json")["main"][loc]["localeDisplayNames"]["scripts"]
    m["dn.script"] = b.sm({k: v for k, v in scripts.items() if "-alt-" not in k})
    terr = load(ln, "territories.json")["main"][loc]["localeDisplayNames"]["territories"]
    reg = {k: v for k, v in terr.items() if "-alt-" not in k}
    reg.update({k.replace("-alt-short", "-short"): v for k, v in terr.items() if k.endswith("-alt-short")})
    m["dn.region"] = b.sm(reg)
    ldn = load(ln, "localeDisplayNames.json")["main"][loc]["localeDisplayNames"]
    cal = {k: v for k, v in ldn["types"]["calendar"].items() if isinstance(v, str)}
    for cldr_name, bcp in (("gregorian", "gregory"), ("ethiopic-amete-alem", "ethioaa"), ("islamic-civil", "islamic-civil")):
        if cldr_name in cal:
            cal[bcp] = cal[cldr_name]
    m["dn.cal"] = b.sm({k: v for k, v in cal.items() if "-alt-" not in k})
    lp = ldn["localeDisplayPattern"]
    m["dn.pat"] = b.sl([lp["localePattern"], lp["localeSeparator"]])

    lists = load(cldr, "misc-full", "main", loc, "listPatterns.json")["main"][loc]["listPatterns"]
    lm = {}
    for cl, t in (("standard", "c"), ("or", "d"), ("unit", "u")):
        for suffix, st in (("", "long"), ("-short", "short"), ("-narrow", "narrow")):
            d = lists["listPattern-type-" + cl + suffix]
            lm["%s-%s" % (t, st)] = b.sl([d["start"], d["middle"], d["end"], d["2"]])
    m["l"] = b.map(lm)
    m["col.t"] = b.s("n" if loc in ENYE else "")
    return b.map(m)


def collation(path):
    """Tabla de colacion: u32 n, n puntos u16, n (desplazamiento<<3 | cuantos) u32, y elementos u32
    con primario (16 bits, rango x2), secundario (8), terciario (5) y variable (1)."""
    entries = {}
    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.split("#")[0].strip()
            if not line or line.startswith("@") or ";" not in line:
                continue
            cps, ces = line.split(";")
            cps = cps.split()
            if len(cps) != 1:
                continue
            cp = int(cps[0], 16)
            if not any(a <= cp <= z for a, z in COLLATION_RANGES):
                continue
            out = []
            for ce in ces.strip().strip("[]").split("]["):
                var = ce[0] == "*"
                p, s, t = (int(x, 16) for x in ce[1:].split("."))
                out.append((p, s, t, var))
            entries[cp] = out[:7]
    prim = sorted({ce[0] for v in entries.values() for ce in v if ce[0]})
    sec = sorted({ce[1] for v in entries.values() for ce in v})
    pr = {p: (i + 1) * 2 for i, p in enumerate(prim)}
    pr[0] = 0
    sr = {s: i for i, s in enumerate(sec)}
    if len(prim) * 2 + 2 > 0xFFFF or len(sec) > 0xFF:
        raise ValueError("pesos de colacion fuera de rango")
    pool, index, where = [], [], {}
    for cp in sorted(entries):
        packed = tuple(pr[p] << 16 | sr[s] << 8 | (t & 0x1F) << 1 | int(var) for p, s, t, var in entries[cp])
        if packed not in where:
            where[packed] = len(pool)
            pool.extend(packed)
        index.append(where[packed] << 3 | len(packed))
    cps = sorted(entries)
    return struct.pack("<I", len(cps)) + struct.pack("<%dH" % len(cps), *cps) + struct.pack("<%dI" % len(index), *index) + \
        struct.pack("<%dI" % len(pool), *pool)


def prop_file(path, wanted=None):
    out = {}
    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.split("#")[0].strip()
            if not line:
                continue
            parts = [p.strip() for p in line.split(";")]
            name = parts[1] if len(parts) == 2 else parts[1] + "=" + parts[2]
            if wanted is not None and name not in wanted:
                continue
            a, _, z = parts[0].partition("..")
            for cp in range(int(a, 16), int(z or a, 16) + 1):
                out[cp] = name
    return out


def runs(values):
    """Tramos (inicio << 8 | valor) de una tabla por punto de codigo."""
    out, last = [], None
    for cp in range(0x110000):
        v = values.get(cp, 0)
        if v != last:
            out.append(cp << 8 | v)
            last = v
    return struct.pack("<%dI" % len(out), *out)


def segmentation(ucd):
    pict = prop_file(os.path.join(ucd, "emoji-data.txt"), {"Extended_Pictographic"})
    incb = prop_file(os.path.join(ucd, "DerivedCoreProperties.txt"), {"InCB=Linker", "InCB=Consonant", "InCB=Extend"})
    g = {cp: GCB.index(v) for cp, v in prop_file(os.path.join(ucd, "GraphemeBreakProperty.txt")).items()}
    for cp in pict:
        g[cp] = g.get(cp, 0) | 0x10
    for cp, v in incb.items():
        g[cp] = g.get(cp, 0) | INCB.index(v.split("=")[1]) << 5
    w = {cp: WB.index(v) for cp, v in prop_file(os.path.join(ucd, "WordBreakProperty.txt")).items()}
    for cp in pict:
        w[cp] = w.get(cp, 0) | 0x20
    s = {cp: SB.index(v) for cp, v in prop_file(os.path.join(ucd, "SentenceBreakProperty.txt")).items()}
    return runs(g), runs(w), runs(s)


def main():
    cldr, ucd, crate = sys.argv[1:4]
    b = Blob()
    sup = os.path.join(cldr, "core", "supplemental")
    root = {}

    cd = load(sup, "currencyData.json")["supplemental"]["currencyData"]
    current = {}
    for region in cd["region"].values():
        for entry in region:
            for code, info in entry.items():
                if "_to" not in info and info.get("_tender") != "false":
                    current[code] = True
    root["curfrac"] = b.sm({k: v["_digits"] for k, v in cd["fractions"].items() if v["_digits"] != "2" and (k in current or k == "DEFAULT")})
    root["currencies"] = b.sl(sorted(current))

    mzinfo = load(sup, "metaZones.json")["supplemental"]["metaZones"]["metazoneInfo"]["timezone"]
    zones, tzmeta, metazones = [], {}, set()
    for std, dst, rule, names in ZONES:
        zones.append("%d,%d,%s;%s" % (std, dst, rule, names))
        for z in names.split():
            node = mzinfo
            for part in z.split("/"):
                node = node.get(part, {}) if isinstance(node, dict) else {}
            if isinstance(node, list) and node:
                mzname = node[-1]["usesMetazone"]["_mzone"]
                if mzname == "GMT":  # se escribe como desplazamiento, igual que en otros navegadores
                    continue
                tzmeta[z] = mzname
                metazones.add(mzname)
    current["__metazones"] = metazones
    current["__zones"] = [z for group in ZONES[1:] for z in group[3].split()]
    # Pais de cada zona, solo si la zona basta para identificarlo.
    territory, per_territory = {}, {}
    for entry in load(sup, "windowsZones.json")["supplemental"]["windowsZones"]["mapTimezones"]:
        e = entry["mapZone"]
        if e["_territory"] not in ("001", "ZZ"):
            for z in e["_type"].split():
                territory[z] = e["_territory"]
                per_territory.setdefault(e["_territory"], set()).add(z)
    primary = load(sup, "primaryZones.json")["supplemental"]["primaryZones"]
    old_names = {"Asia/Kolkata": "Asia/Calcutta", "Europe/Kyiv": "Europe/Kiev", "America/Argentina/Buenos_Aires": "America/Buenos_Aires"}
    countries = {}
    for z in current["__zones"]:
        old = old_names.get(z, z)
        c = territory.get(old)
        if c and (len(per_territory[c]) == 1 or primary.get(c) == old):
            countries[z] = c
    root["tzcountry"] = b.sm(countries)
    root["zones"] = b.sl(zones)
    root["tzmeta"] = b.sm(tzmeta)

    cov = load(cldr, "core", "coverageLevels.json")["effectiveCoverageLevels"]
    lang_keep = {k.split("-")[0] for k in cov} | {"und", "mul", "zxx"}
    for name in load(cldr, "localenames-full", "main", "en", "languages.json")["main"]["en"]["localeDisplayNames"]["languages"]:
        if len(name.split("-")[0]) == 2:
            lang_keep.add(name.split("-")[0])

    root["locales"] = b.map({loc: build_locale(b, cldr, loc, current, lang_keep) for loc in LOCALES})

    parents = {}
    for child, parent in load(sup, "parentLocales.json")["supplemental"]["parentLocales"]["parentLocale"].items():
        if child in LOCALES:
            continue
        target = {"es-419": "es-419", "pt-PT": "pt-PT", "en-001": "en-GB", "en-150": "en-GB"}.get(parent)
        if target:
            parents[child] = target
    root["parents"] = b.sm(parents)

    likely = load(sup, "likelySubtags.json")["supplemental"]["likelySubtags"]
    root["likely"] = b.sm({k: v for k, v in likely.items() if len(k.split("-")[0]) == 2 or k.startswith("und")})

    alias = load(sup, "aliases.json")["supplemental"]["metadata"]["alias"]
    for key, name in (("languageAlias", "lalias"), ("territoryAlias", "ralias"), ("scriptAlias", "salias"), ("variantAlias", "valias")):
        root[name] = b.sm({k.lower(): v["_replacement"] for k, v in alias[key].items()})

    langs = {loc.split("-")[0] for loc in LOCALES} | {"pt-PT"}

    def rules(d):
        out = {}
        for lang in langs:
            if lang in d:
                out[lang] = ";".join("%s:%s" % (k[len("pluralRule-count-"):], strip_samples(v)) for k, v in d[lang].items()
                                     if not k.endswith("-other"))
        return b.sm(out)
    root["plc"] = rules(load(sup, "plurals.json")["supplemental"]["plurals-type-cardinal"])
    root["plo"] = rules(load(sup, "ordinals.json")["supplemental"]["plurals-type-ordinal"])
    pr = load(sup, "pluralRanges.json")["supplemental"]["plurals"]
    out = {}
    for lang in langs:
        if lang in pr:
            out[lang] = ";".join("%s+%s=%s" % (k.split("-")[2], k.split("-")[4], v) for k, v in pr[lang].items())
    root["plr"] = b.sm(out)

    dps = load(sup, "dayPeriods.json")["supplemental"]["dayPeriodRuleSet"]
    out = {}
    for lang in langs:
        if lang in dps:
            parts = []
            for name, r in dps[lang].items():
                if "_at" in r:
                    parts.append("%s=%s-%s" % (name, r["_at"], r["_at"]))
                else:
                    parts.append("%s=%s-%s" % (name, r["_from"], r["_before"]))
            out[lang] = ";".join(parts)
    root["dayperiods"] = b.sm(out)

    td = load(sup, "timeData.json")["supplemental"]["timeData"]
    root["timedata"] = b.sm({k.replace("_", "-"): v["_preferred"] for k, v in td.items()})
    wd = load(sup, "weekData.json")["supplemental"]["weekData"]
    root["week.first"] = b.sm({k: v for k, v in wd["firstDay"].items() if "-alt-" not in k})
    root["week.min"] = b.sm(wd["minDays"])
    root["week.start"] = b.sm({k: v for k, v in wd["weekendStart"].items() if "-alt-" not in k})
    root["week.end"] = b.sm({k: v for k, v in wd["weekendEnd"].items() if "-alt-" not in k})

    root["col"] = b.raw(collation(os.path.join(cldr, "allkeys_CLDR.txt")))
    g, w, s = segmentation(ucd)
    root["seg.g"], root["seg.w"], root["seg.s"] = b.raw(g), b.raw(w), b.raw(s)
    root["version"] = b.s(load(cldr, "core", "package.json")["version"])

    data = b.finish(b.map(root))
    os.makedirs(os.path.join(crate, "data"), exist_ok=True)
    with open(os.path.join(crate, "data", "intl.bin"), "wb") as f:
        f.write(data)
    with open(os.path.join(cldr, "unicode-license.txt"), encoding="utf-8") as f:
        lic = f.read()
    with open(os.path.join(crate, "data", "LICENSE-unicode.txt"), "w", encoding="utf-8", newline="\n") as f:
        f.write("data/intl.bin se genera con tools/gen_intl.py a partir de Unicode CLDR y de la base de datos de\n"
                "caracteres Unicode, que se distribuyen con esta licencia:\n\n" + lic)
    print("intl.bin: %d bytes" % len(data))
    sizes = {}
    for (kind, body), off in b.seen.items():
        sizes[kind] = sizes.get(kind, 0) + len(body)
    print(sizes)


if __name__ == "__main__":
    main()
