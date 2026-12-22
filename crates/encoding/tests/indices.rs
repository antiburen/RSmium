//! Comprobacion exhaustiva contra los `index-*.txt` del Encoding Standard: cada puntero de cada
//! indice se decodifica con su codificacion, y cada punto de codigo se codifica con las reglas del
//! estandar (primer puntero, exclusiones de Shift_JIS y Big5, ultimo puntero en Big5).
//!
//! Necesita `RSM_ENCODING_INDICES_DIR` con los archivos descargados (los mismos que lee
//! `cargo x codificaciones`); sin la variable no hace nada.
#![forbid(unsafe_code)]

use rsm_encoding::{Decoder, Encoder, Encoding};
use std::collections::BTreeMap;

fn dir() -> Option<std::path::PathBuf> {
    std::env::var_os("RSM_ENCODING_INDICES_DIR").map(Into::into)
}

fn load(name: &str) -> BTreeMap<u32, u32> {
    let path = dir().unwrap().join(format!("index-{name}.txt"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let mut p = l.split('\t');
            let ptr = p.next().unwrap().trim().parse().unwrap();
            let cp = u32::from_str_radix(p.next().unwrap().trim().trim_start_matches("0x"), 16).unwrap();
            (ptr, cp)
        })
        .collect()
}

fn decode(e: Encoding, b: &[u8]) -> String {
    let mut s = String::new();
    Decoder::new(e).decode(b, true, &mut s);
    s
}

fn encode(e: Encoding, cp: u32) -> Option<Vec<u8>> {
    let c = char::from_u32(cp)?;
    let mut out = Vec::new();
    Encoder::new(e).encode(c.encode_utf8(&mut [0; 4]), true, &mut out).ok()?;
    Some(out)
}

fn ch(cp: u32) -> String {
    char::from_u32(cp).unwrap().to_string()
}

/// Primer (o ultimo) puntero de cada punto de codigo entre los que cumplen `keep`.
fn reverse(index: &BTreeMap<u32, u32>, keep: impl Fn(u32) -> bool, last: impl Fn(u32) -> bool) -> BTreeMap<u32, u32> {
    let mut r = BTreeMap::new();
    for (&p, &c) in index.iter().filter(|(p, _)| keep(**p)) {
        if last(c) {
            r.insert(c, p);
        } else {
            r.entry(c).or_insert(p);
        }
    }
    r
}

#[test]
fn jis0208_shift_jis_euc_jp_iso_2022_jp() {
    if dir().is_none() {
        return;
    }
    let idx = load("jis0208");
    for p in 0..60 * 188u32 {
        let (lead, trail) = (p / 188, p % 188);
        let b = [(lead + if lead < 0x1F { 0x81 } else { 0xC1 }) as u8, (trail + if trail < 0x3F { 0x40 } else { 0x41 }) as u8];
        let want = match idx.get(&p) {
            _ if (8836..=10715).contains(&p) => ch(0xE000 - 8836 + p),
            Some(&c) => ch(c),
            None if b[1] < 0x80 => format!("\u{FFFD}{}", b[1] as char),
            None => "\u{FFFD}".into(),
        };
        assert_eq!(decode(Encoding::ShiftJis, &b), want, "Shift_JIS puntero {p}");
    }
    for p in 0..94 * 94u32 {
        let b = [(p / 94 + 0xA1) as u8, (p % 94 + 0xA1) as u8];
        let want = idx.get(&p).map_or("\u{FFFD}".into(), |&c| ch(c));
        assert_eq!(decode(Encoding::EucJp, &b), want, "EUC-JP puntero {p}");
        let iso = [0x1B, b'$', b'B', (p / 94 + 0x21) as u8, (p % 94 + 0x21) as u8, 0x1B, b'(', b'B'];
        assert_eq!(decode(Encoding::Iso2022Jp, &iso), want, "ISO-2022-JP puntero {p}");
    }
    let sjis = reverse(&idx, |p| !(8272..=8835).contains(&p), |_| false);
    let first = reverse(&idx, |_| true, |_| false);
    for cp in 0x80..0x10000u32 {
        let special = matches!(cp, 0x80 | 0xA5 | 0x203E | 0x2212 | 0xFF61..=0xFF9F);
        if special {
            continue;
        }
        let want = sjis.get(&cp).map(|&p| {
            let (lead, trail) = (p / 188, p % 188);
            vec![(lead + if lead < 0x1F { 0x81 } else { 0xC1 }) as u8, (trail + if trail < 0x3F { 0x40 } else { 0x41 }) as u8]
        });
        assert_eq!(encode(Encoding::ShiftJis, cp), want, "Shift_JIS U+{cp:04X}");
        let want = first.get(&cp).map(|&p| vec![(p / 94 + 0xA1) as u8, (p % 94 + 0xA1) as u8]);
        assert_eq!(encode(Encoding::EucJp, cp), want, "EUC-JP U+{cp:04X}");
        let want = first.get(&cp).map(|&p| vec![0x1B, b'$', b'B', (p / 94 + 0x21) as u8, (p % 94 + 0x21) as u8, 0x1B, b'(', b'B']);
        assert_eq!(encode(Encoding::Iso2022Jp, cp), want, "ISO-2022-JP U+{cp:04X}");
    }
}

#[test]
fn jis0212_euc_jp() {
    if dir().is_none() {
        return;
    }
    let idx = load("jis0212");
    for p in 0..94 * 94u32 {
        let b = [0x8F, (p / 94 + 0xA1) as u8, (p % 94 + 0xA1) as u8];
        let want = idx.get(&p).map_or("\u{FFFD}".into(), |&c| ch(c));
        assert_eq!(decode(Encoding::EucJp, &b), want, "EUC-JP jis0212 puntero {p}");
    }
}

#[test]
fn gb18030_and_gbk() {
    if dir().is_none() {
        return;
    }
    let idx = load("gb18030");
    for p in 0..126 * 190u32 {
        let trail = p % 190;
        let b = [(p / 190 + 0x81) as u8, (trail + if trail < 0x3F { 0x40 } else { 0x41 }) as u8];
        let want = idx.get(&p).map_or("\u{FFFD}".into(), |&c| ch(c));
        assert_eq!(decode(Encoding::Gb18030, &b), want, "gb18030 puntero {p}");
        assert_eq!(decode(Encoding::Gbk, &b), want, "GBK puntero {p}");
    }
    let first = reverse(&idx, |_| true, |_| false);
    let pua = [0xE78D, 0xE78E, 0xE78F, 0xE790, 0xE791, 0xE792, 0xE793, 0xE794, 0xE795, 0xE796, 0xE81E, 0xE826, 0xE82B, 0xE82C, 0xE832, 0xE843, 0xE854, 0xE864];
    let ranges = load("gb18030-ranges");
    let range_ptr = |cp: u32| -> u32 {
        if cp == 0xE7C7 {
            return 7457;
        }
        let (&p, &c) = ranges.iter().rfind(|(_, c)| **c <= cp).unwrap();
        p + cp - c
    };
    for cp in 0x80..0x10000u32 {
        if (0xD800..0xE000).contains(&cp) || cp == 0xE5E5 || pua.contains(&cp) {
            continue;
        }
        let two = first.get(&cp).map(|&p| {
            let trail = p % 190;
            vec![(p / 190 + 0x81) as u8, (trail + if trail < 0x3F { 0x40 } else { 0x41 }) as u8]
        });
        let gbk_want = if cp == 0x20AC { Some(vec![0x80]) } else { two.clone() };
        assert_eq!(encode(Encoding::Gbk, cp), gbk_want, "GBK U+{cp:04X}");
        let want = two.unwrap_or_else(|| {
            let mut p = range_ptr(cp);
            let b1 = p / 12600;
            p %= 12600;
            let b2 = p / 1260;
            p %= 1260;
            vec![(b1 + 0x81) as u8, (b2 + 0x30) as u8, (p / 10 + 0x81) as u8, (p % 10 + 0x30) as u8]
        });
        assert_eq!(encode(Encoding::Gb18030, cp), Some(want.clone()), "gb18030 U+{cp:04X}");
        // Y de vuelta.
        if first.contains_key(&cp) || want.len() == 4 {
            assert_eq!(decode(Encoding::Gb18030, &want), ch(cp), "gb18030 vuelta U+{cp:04X}");
        }
    }
}

#[test]
fn big5() {
    if dir().is_none() {
        return;
    }
    let idx = load("big5");
    for p in 0..(0xFE - 0x81 + 1) * 157u32 {
        let trail = p % 157;
        let b = [(p / 157 + 0x81) as u8, (trail + if trail < 0x3F { 0x40 } else { 0x62 }) as u8];
        let want = match (p, idx.get(&p)) {
            (1133, _) => "\u{ca}\u{304}".to_string(),
            (1135, _) => "\u{ca}\u{30c}".to_string(),
            (1164, _) => "\u{ea}\u{304}".to_string(),
            (1166, _) => "\u{ea}\u{30c}".to_string(),
            (_, Some(&c)) => ch(c),
            (_, None) if b[1] < 0x80 => format!("\u{FFFD}{}", b[1] as char),
            (_, None) => "\u{FFFD}".into(),
        };
        assert_eq!(decode(Encoding::Big5, &b), want, "Big5 puntero {p}");
    }
    let lasts = [0x2550, 0x255E, 0x2561, 0x256A, 0x5341, 0x5345];
    let rev = reverse(&idx, |p| p >= (0xA1 - 0x81) * 157, |c| lasts.contains(&c));
    for cp in (0x80..0x10000u32).chain(0x20000..0x30000) {
        let want = rev.get(&cp).map(|&p| {
            let trail = p % 157;
            vec![(p / 157 + 0x81) as u8, (trail + if trail < 0x3F { 0x40 } else { 0x62 }) as u8]
        });
        assert_eq!(encode(Encoding::Big5, cp), want, "Big5 U+{cp:04X}");
    }
}

#[test]
fn euc_kr() {
    if dir().is_none() {
        return;
    }
    let idx = load("euc-kr");
    for lead in 0x81..=0xFEu32 {
        for t in 0x41..=0xFEu32 {
            let p = (lead - 0x81) * 190 + (t - 0x41);
            let b = [lead as u8, t as u8];
            let want = match idx.get(&p) {
                Some(&c) => ch(c),
                None if t < 0x80 => format!("\u{FFFD}{}", t as u8 as char),
                None => "\u{FFFD}".into(),
            };
            assert_eq!(decode(Encoding::EucKr, &b), want, "EUC-KR puntero {p}");
        }
    }
    let first = reverse(&idx, |_| true, |_| false);
    for cp in 0x80..0x10000u32 {
        let want = first.get(&cp).map(|&p| vec![(p / 190 + 0x81) as u8, (p % 190 + 0x41) as u8]);
        assert_eq!(encode(Encoding::EucKr, cp), want, "EUC-KR U+{cp:04X}");
    }
}

#[test]
fn iso_2022_jp_katakana() {
    if dir().is_none() {
        return;
    }
    let kata = load("iso-2022-jp-katakana");
    for (&p, &c) in &kata {
        assert_eq!(encode(Encoding::Iso2022Jp, 0xFF61 + p), encode(Encoding::Iso2022Jp, c), "U+{:04X}", 0xFF61 + p);
    }
}
