//! Propiedades Unicode y normalizacion sobre las tablas de `unicode_data`.

use crate::unicode_data::*;

#[doc(hidden)] // interno de rsm-js
pub const CATS: [(&str, &str); 30] = [
    ("Lu", "Uppercase_Letter"),
    ("Ll", "Lowercase_Letter"),
    ("Lt", "Titlecase_Letter"),
    ("Lm", "Modifier_Letter"),
    ("Lo", "Other_Letter"),
    ("Mn", "Nonspacing_Mark"),
    ("Mc", "Spacing_Mark"),
    ("Me", "Enclosing_Mark"),
    ("Nd", "Decimal_Number"),
    ("Nl", "Letter_Number"),
    ("No", "Other_Number"),
    ("Pc", "Connector_Punctuation"),
    ("Pd", "Dash_Punctuation"),
    ("Ps", "Open_Punctuation"),
    ("Pe", "Close_Punctuation"),
    ("Pi", "Initial_Punctuation"),
    ("Pf", "Final_Punctuation"),
    ("Po", "Other_Punctuation"),
    ("Sm", "Math_Symbol"),
    ("Sc", "Currency_Symbol"),
    ("Sk", "Modifier_Symbol"),
    ("So", "Other_Symbol"),
    ("Zs", "Space_Separator"),
    ("Zl", "Line_Separator"),
    ("Zp", "Paragraph_Separator"),
    ("Cc", "Control"),
    ("Cf", "Format"),
    ("Cs", "Surrogate"),
    ("Co", "Private_Use"),
    ("Cn", "Unassigned"),
];
const GROUPS: [(&str, &str); 8] = [
    ("L", "Letter"),
    ("M", "Mark"),
    ("N", "Number"),
    ("P", "Punctuation"),
    ("S", "Symbol"),
    ("Z", "Separator"),
    ("C", "Other"),
    ("LC", "Cased_Letter"),
];
fn lookup(t: &[u32], shift: u32, c: u32) -> u32 {
    let i = t.partition_point(|&e| e >> shift <= c);
    if i == 0 { 0 } else { t[i - 1] & ((1 << shift) - 1) }
}
fn category(c: u32) -> u32 {
    lookup(CATEGORIES, 5, c)
}
/// Letra (categoria L*).
#[doc(hidden)] // interno de rsm-js
pub fn is_letter(c: u32) -> bool {
    matches!(category(c), 0..=4)
}
/// L* y Nl, mas Other_ID_Start.
#[doc(hidden)] // interno de rsm-js
pub fn is_id_start(c: u32) -> bool {
    matches!(category(c), 0..=4 | 9) && c != 0x2E2F || matches!(c, 0x2118 | 0x212E | 0x309B | 0x309C | 0x1885 | 0x1886)
}
#[doc(hidden)] // interno de rsm-js
pub fn is_id_continue(c: u32) -> bool {
    is_id_start(c) || matches!(category(c), 5 | 6 | 8 | 11) || matches!(c, 0xB7 | 0x387 | 0x1369..=0x1371 | 0x19DA | 0x30FB | 0xFF65)
}

fn ranges(t: &[u32], shift: u32, f: impl Fn(u32) -> bool) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for (i, &e) in t.iter().enumerate() {
        if f(e & ((1 << shift) - 1)) {
            let end = t.get(i + 1).map_or(0x10FFFF, |&n| (n >> shift) - 1);
            match out.last_mut() {
                Some(l) if l.1 + 1 == e >> shift => l.1 = end,
                _ => out.push((e >> shift, end)),
            }
        }
    }
    out
}
const ALIASES: [(&str, &str); 44] = [
    ("Alpha", "Alphabetic"),
    ("CI", "Case_Ignorable"),
    ("CWCF", "Changes_When_Casefolded"),
    ("CWCM", "Changes_When_Casemapped"),
    ("CWL", "Changes_When_Lowercased"),
    ("CWT", "Changes_When_Titlecased"),
    ("CWU", "Changes_When_Uppercased"),
    ("DI", "Default_Ignorable_Code_Point"),
    ("EComp", "Emoji_Component"),
    ("EMod", "Emoji_Modifier"),
    ("EBase", "Emoji_Modifier_Base"),
    ("EPres", "Emoji_Presentation"),
    ("ExtPict", "Extended_Pictographic"),
    ("Gr_Base", "Grapheme_Base"),
    ("Gr_Ext", "Grapheme_Extend"),
    ("IDC", "ID_Continue"),
    ("IDS", "ID_Start"),
    ("Lower", "Lowercase"),
    ("Upper", "Uppercase"),
    ("XIDC", "XID_Continue"),
    ("XIDS", "XID_Start"),
    ("AHex", "ASCII_Hex_Digit"),
    ("Hex", "Hex_Digit"),
    ("space", "White_Space"),
    ("RI", "Regional_Indicator"),
    ("VS", "Variation_Selector"),
    ("Bidi_C", "Bidi_Control"),
    ("Bidi_M", "Bidi_Mirrored"),
    ("CWKCF", "Changes_When_NFKC_Casefolded"),
    ("Dep", "Deprecated"),
    ("Dia", "Diacritic"),
    ("Ext", "Extender"),
    ("IDSB", "IDS_Binary_Operator"),
    ("IDST", "IDS_Trinary_Operator"),
    ("Ideo", "Ideographic"),
    ("LOE", "Logical_Order_Exception"),
    ("NChar", "Noncharacter_Code_Point"),
    ("Pat_Syn", "Pattern_Syntax"),
    ("Pat_WS", "Pattern_White_Space"),
    ("QMark", "Quotation_Mark"),
    ("SD", "Soft_Dotted"),
    ("STerm", "Sentence_Terminal"),
    ("Term", "Terminal_Punctuation"),
    ("UIdeo", "Unified_Ideograph"),
];

/// Rangos de una propiedad de `\p{...}`; None si no se admite.
#[doc(hidden)] // interno de rsm-js
pub fn property(name: &str, value: Option<&str>) -> Option<Vec<(u32, u32)>> {
    let gc = |v: &str| -> Option<Vec<(u32, u32)>> {
        if let Some(i) = CATS.iter().position(|c| c.0 == v || c.1 == v) {
            return Some(ranges(CATEGORIES, 5, |k| k == i as u32));
        }
        if matches!(v, "punct" | "digit" | "cntrl" | "Combining_Mark") {
            let g = match v {
                "punct" => "P",
                "digit" => "Nd",
                "cntrl" => "Cc",
                _ => "M",
            };
            return Some(ranges(CATEGORIES, 5, |k| CATS[k as usize].0.starts_with(g)));
        }
        let (g, _) = GROUPS.iter().find(|c| c.0 == v || c.1 == v)?;
        if *g == "LC" {
            return Some(ranges(CATEGORIES, 5, |k| k < 3));
        }
        Some(ranges(CATEGORIES, 5, |k| CATS[k as usize].0.starts_with(g)))
    };
    if let Some(v) = value {
        let ext = match name {
            "General_Category" | "gc" => return gc(v),
            "Script" | "sc" => false,
            "Script_Extensions" | "scx" => true,
            _ => return None,
        };
        let v = match v {
            "Qaac" => "Coptic",
            "Qaai" => "Inherited",
            v => v,
        };
        let id = SCRIPT_NAMES.iter().position(|c| c.0 == v || c.1 == v)? as u32;
        let mut out = ranges(SCRIPTS, 8, |k| k == id);
        if ext {
            // La lista explicita sustituye al alfabeto propio del caracter.
            for e in SCRIPT_EXT.chunks(3) {
                let (off, n) = ((e[2] >> 8) as usize, (e[2] & 255) as usize);
                let listed = SCRIPT_EXT_POOL[off..off + n].contains(&(id as u8));
                if listed {
                    out.push((e[0], e[1]));
                } else {
                    out = out
                        .into_iter()
                        .flat_map(|(a, b)| {
                            if b < e[0] || a > e[1] {
                                return [Some((a, b)), None];
                            }
                            [(a < e[0]).then(|| (a, e[0] - 1)), (b > e[1]).then(|| (e[1] + 1, b))]
                        })
                        .flatten()
                        .collect();
                }
            }
        }
        return Some(out);
    }
    let full = ALIASES.iter().find(|a| a.0 == name).map_or(name, |a| a.1);
    if let Some(&(_, a, b)) = BINARY_PROPS.iter().find(|p| p.0 == full) {
        return Some(BINARY[a as usize..b as usize].iter().map(|&e| (e >> 11, (e >> 11) + (e & 2047))).collect());
    }
    Some(match full {
        "Any" => vec![(0, 0x10FFFF)],
        "ASCII" => vec![(0, 127)],
        "Assigned" => ranges(CATEGORIES, 5, |k| k != 29),
        "ASCII_Hex_Digit" => vec![(48, 57), (65, 70), (97, 102)],
        "Hex_Digit" => vec![(48, 57), (65, 70), (97, 102), (0xFF10, 0xFF19), (0xFF21, 0xFF26), (0xFF41, 0xFF46)],
        "White_Space" => vec![
            (9, 13),
            (32, 32),
            (0x85, 0x85),
            (0xA0, 0xA0),
            (0x1680, 0x1680),
            (0x2000, 0x200A),
            (0x2028, 0x2029),
            (0x202F, 0x202F),
            (0x205F, 0x205F),
            (0x3000, 0x3000),
        ],
        "Regional_Indicator" => vec![(0x1F1E6, 0x1F1FF)],
        "Variation_Selector" => vec![(0x180B, 0x180D), (0x180F, 0x180F), (0xFE00, 0xFE0F), (0xE0100, 0xE01EF)],
        "Join_Control" | "Join_C" => vec![(0x200C, 0x200D)],
        _ => return gc(name),
    })
}

fn decomp(c: u32) -> Option<(u32, &'static [u16])> {
    let n = DECOMP.len() / 2;
    let (mut a, mut b) = (0, n);
    while a < b {
        let m = (a + b) / 2;
        if DECOMP[m * 2] < c {
            a = m + 1;
        } else {
            b = m;
        }
    }
    if a < n && DECOMP[a * 2] == c {
        let e = DECOMP[a * 2 + 1];
        let off = (e >> 8) as usize;
        return Some((e & 3, &DECOMP_POOL[off..off + (e >> 2 & 63) as usize]));
    }
    None
}
fn ccc(c: u32) -> u32 {
    if c < 0x300 { 0 } else { lookup(COMBINING, 8, c) }
}

fn push_decomp(c: u32, compat: bool, out: &mut Vec<u32>) {
    if (0xAC00..0xD7A4).contains(&c) {
        let s = c - 0xAC00;
        out.push(0x1100 + s / 588);
        out.push(0x1161 + s % 588 / 28);
        if !s.is_multiple_of(28) {
            out.push(0x11A7 + s % 28);
        }
        return;
    }
    match decomp(c) {
        // Las tablas no tienen ciclos y su profundidad es de 3 como mucho.
        Some((f, u)) if compat || f & 1 == 0 => {
            let v = crate::strings::View::U16(u);
            let mut i = 0;
            while let Some((c, n)) = v.code_point(i) {
                push_decomp(c, compat, out);
                i += n;
            }
        }
        _ => out.push(c),
    }
}

fn compose_pair(a: u32, b: u32, map: &std::collections::HashMap<(u32, u32), u32>) -> Option<u32> {
    if (0x1100..0x1113).contains(&a) && (0x1161..0x1176).contains(&b) {
        return Some(0xAC00 + ((a - 0x1100) * 21 + b - 0x1161) * 28);
    }
    if (0xAC00..0xD7A4).contains(&a) && (a - 0xAC00).is_multiple_of(28) && (0x11A8..0x11C3).contains(&b) {
        return Some(a + b - 0x11A7);
    }
    map.get(&(a, b)).copied()
}

/// Normaliza una secuencia de puntos de codigo.
#[doc(hidden)] // interno de rsm-js
pub fn normalize(cps: impl Iterator<Item = u32>, compose: bool, compat: bool) -> Vec<u32> {
    let mut v = Vec::new();
    for c in cps {
        push_decomp(c, compat, &mut v);
    }
    // Orden canonico: ordenacion estable de cada tramo con clase distinta de cero.
    let mut i = 0;
    while i < v.len() {
        if ccc(v[i]) == 0 {
            i += 1;
            continue;
        }
        let st = i;
        while i < v.len() && ccc(v[i]) != 0 {
            i += 1;
        }
        v[st..i].sort_by_key(|&c| ccc(c));
    }
    if !compose {
        return v;
    }
    let mut map = std::collections::HashMap::new();
    for e in DECOMP.chunks(2) {
        if e[1] & 3 == 0
            && let Some((_, u)) = decomp(e[0])
        {
            let w = crate::strings::View::U16(u);
            if let Some((a, n)) = w.code_point(0)
                && let Some((b, _)) = w.code_point(n)
            {
                map.insert((a, b), e[0]);
            }
        }
    }
    let mut out: Vec<u32> = Vec::with_capacity(v.len());
    let mut starter: Option<usize> = None;
    let mut last = 0;
    for c in v {
        let k = ccc(c);
        if let Some(s) = starter {
            let adjacent = out.len() == s + 1;
            if (adjacent || (last < k && last != 0))
                && let Some(p) = compose_pair(out[s], c, &map)
            {
                out[s] = p;
                continue;
            }
        }
        if k == 0 {
            starter = Some(out.len());
        }
        last = k;
        out.push(c);
    }
    out
}
