//! Deteccion de la codificacion por el contenido, para documentos sin BOM, sin `charset` en la
//! cabecera y sin `<meta>`: lo que Chrome hace con su detector antes de caer en la codificacion
//! por defecto de la configuracion regional.
//!
//! Detector propio y sencillo. Cada candidata de varios bytes (Shift_JIS, EUC-JP, gb18030, Big5 y
//! EUC-KR) se descarta si los bytes no son validos en ella; a las que quedan se les
//! da una puntuacion segun los caracteres que salen (kana para el japones, hangul para el coreano,
//! ideogramas comunes y signos de puntuacion de anchura completa para el chino, y penalizaciones
//! por uso privado, formas de compatibilidad y letras que no pegan con la lengua). Despues se
//! prueba el cirilico (windows-1251 y KOI8-R, por la proporcion de minusculas). Como Chrome, UTF-8
//! solo se detecta si quien llama lo permite (en Chrome, solo en `file:`): las paginas web deben
//! declararlo. Sin pruebas suficientes devuelve `None` y manda la codificacion por defecto.
//!
//! Seguridad: cambiar la codificacion de una pagina que solo tiene unos pocos bytes de un
//! atacante es un ataque conocido (en Shift_JIS, GBK, Big5 o EUC-KR un byte alto se come el `\`
//! que le sigue; en ISO-2022-JP `ESC ( J` convierte `\` en `¥`). Por eso ISO-2022-JP nunca se
//! detecta (Chrome tambien lo quito). En documentos de red, una codificacion CJK solo se detecta si
//! es la del dominio de nivel superior (`.jp`, `.cn`...) y con [`MIN_CHARS_WITH_HINT`] caracteres;
//! sin pista que coincida, nunca (la codificacion por defecto). En `file:` tambien sin pista, con
//! [`MIN_CHARS`] caracteres.

use crate::decode::Bom;
use crate::{Decoder, Encoding};

/// Caracteres no ASCII que hacen falta para detectar sin pista del dominio (solo en `file:`).
pub const MIN_CHARS: usize = 512;
/// Caracteres no ASCII que hacen falta cuando la codificacion es la que sugiere el dominio.
pub const MIN_CHARS_WITH_HINT: usize = 128;

/// Opciones de la deteccion.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Detection {
    /// Documento local (`file:`): se puede detectar UTF-8 (Chrome solo lo hace con estos) y las
    /// codificaciones CJK sin pista del dominio. En los de red, una codificacion CJK solo se
    /// detecta si es la del dominio: sin pista que coincida, la codificacion por defecto.
    pub local: bool,
    /// Preferencia por el dominio de nivel superior, para desempatar (Shift_JIS en `.jp`...).
    pub tld_hint: Option<Encoding>,
}

impl Detection {
    /// Opciones para un documento de `scheme://host`.
    pub fn for_url(scheme: &str, host: &str) -> Detection {
        let tld = host.trim_end_matches('.').rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        let tld_hint = match tld.as_str() {
            "jp" => Some(Encoding::ShiftJis),
            "cn" => Some(Encoding::Gbk),
            "tw" | "hk" | "mo" => Some(Encoding::Big5),
            "kr" => Some(Encoding::EucKr),
            "ru" | "by" | "ua" | "bg" | "rs" | "kz" => Some(Encoding::Windows1251),
            _ => None,
        };
        Detection { local: scheme == "file", tld_hint }
    }
}

/// Clases de caracteres que puntuan.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Kana,
    HalfwidthKana,
    Hangul,
    Han,
    HanRare,
    CjkPunct,
    PrivateUse,
    Compat,
    Bopomofo,
    Letter,
    Other,
}

fn class(c: char) -> Class {
    match u32::from(c) {
        0x3041..=0x30FF => Class::Kana,
        0xFF61..=0xFF9F => Class::HalfwidthKana,
        0xAC00..=0xD7A3 => Class::Hangul,
        0x4E00..=0x9FFF => Class::Han,
        0x3400..=0x4DBF | 0x20000..=0x3FFFF | 0xF900..=0xFAFF => Class::HanRare,
        0x3000..=0x303F | 0xFF01..=0xFF60 | 0x2010..=0x2027 => Class::CjkPunct,
        0xE000..=0xF8FF => Class::PrivateUse,
        0xFE30..=0xFE4F | 0x2460..=0x24FF | 0x2500..=0x257F | 0x3200..=0x33FF => Class::Compat,
        0x3100..=0x312F | 0x31A0..=0x31BF => Class::Bopomofo,
        0x00C0..=0x024F | 0x0370..=0x03FF | 0x0400..=0x04FF => Class::Letter,
        _ => Class::Other,
    }
}

/// Puntuacion (en decimas) de un caracter para cada familia.
fn weight(e: Encoding, c: Class) -> i32 {
    use Class::*;
    match e {
        Encoding::ShiftJis | Encoding::EucJp | Encoding::Iso2022Jp => match c {
            Kana => 30,
            Han | CjkPunct => 10,
            HalfwidthKana => -5,
            HanRare | Compat => -10,
            Hangul | PrivateUse | Bopomofo => -50,
            Letter => -10,
            Other => 0,
        },
        Encoding::Gbk | Encoding::Gb18030 | Encoding::Big5 => match c {
            Han | CjkPunct => 10,
            Kana => -20,
            HanRare | Bopomofo | Compat => -10,
            Hangul | HalfwidthKana | PrivateUse => -50,
            Letter => -20,
            Other => 0,
        },
        _ => match c {
            Hangul => 20,
            Han => 2,
            CjkPunct => 10,
            Kana | HanRare | Compat | Bopomofo => -20,
            HalfwidthKana | PrivateUse => -50,
            Letter => -20,
            Other => 0,
        },
    }
}

/// Lengua de una codificacion, para comparar con la pista del dominio.
fn family(e: Encoding) -> u8 {
    match e {
        Encoding::ShiftJis | Encoding::EucJp => 1,
        Encoding::Gbk | Encoding::Gb18030 => 2,
        Encoding::Big5 => 3,
        Encoding::EucKr => 4,
        _ => 0,
    }
}

/// Decodifica en modo `fatal`; una secuencia cortada al final no cuenta como error si la
/// entrada no esta completa.
fn decode_fatal(e: Encoding, bytes: &[u8], complete: bool) -> Option<String> {
    let mut out = String::with_capacity(bytes.len());
    Decoder::with_options(e, true, Bom::Keep).try_decode(bytes, complete, &mut out).ok()?;
    Some(out)
}

/// Codificacion probable de `bytes` (los primeros del documento), o `None` si no hay pruebas
/// suficientes. `complete`: no llegaran mas bytes.
pub fn detect(bytes: &[u8], complete: bool, opts: Detection) -> Option<Encoding> {
    let high = bytes.iter().filter(|&&b| b >= 0x80).count();
    // Sin bytes altos no hay nada que detectar (ni ISO-2022-JP, que es ASCII de 7 bits: nunca).
    if high == 0 {
        return None;
    }
    // Texto UTF-8 valido: como Chrome, o se detecta como tal (si se permite) o no se detecta nada
    // (la pagina debe declararlo); nunca se lee como otra codificacion.
    if decode_fatal(Encoding::Utf8, bytes, complete).is_some() {
        return opts.local.then_some(Encoding::Utf8);
    }
    let candidates = [Encoding::ShiftJis, Encoding::EucJp, Encoding::Gbk, Encoding::Big5, Encoding::EucKr];
    let mut best: Option<(i64, Encoding)> = None;
    for e in candidates {
        let Some(text) = decode_fatal(e, bytes, complete) else { continue };
        let (mut score, mut chars, mut kana, mut han, mut hangul) = (0i64, 0i64, 0i64, 0i64, 0i64);
        for c in text.chars().filter(|c| !c.is_ascii()) {
            let k = class(c);
            score += i64::from(weight(e, k));
            chars += 1;
            kana += i64::from(k == Class::Kana);
            han += i64::from(k == Class::Han);
            hangul += i64::from(k == Class::Hangul);
        }
        // Un texto japones lleva kana: sin ella, el japones es poco probable.
        if matches!(e, Encoding::ShiftJis | Encoding::EucJp) && kana * 20 < chars {
            score /= 2;
        }
        // El coreano de hoy casi no usa hanja; un chino leido como EUC-KR da mitad y mitad.
        if e == Encoding::EucKr && han * 4 > hangul {
            score /= 4;
        }
        // Hace falta mucho texto (menos si el dominio sugiere esta lengua) y que pinte bien.
        let hinted = opts.tld_hint.is_some_and(|h| family(h) == family(e));
        // En la red, sin la pista del dominio no se detecta CJK: con unos cientos de bytes
        // reflejados un atacante podria forzarla.
        if !hinted && !opts.local {
            continue;
        }
        let needed = if hinted { MIN_CHARS_WITH_HINT } else { MIN_CHARS };
        if (chars as usize) < needed || score < chars * 5 {
            continue;
        }
        if hinted {
            score += score / 10;
        }
        if best.is_none_or(|(s, _)| score > s) {
            best = Some((score, e));
        }
    }
    if let Some((_, e)) = best {
        return Some(e);
    }
    cyrillic(bytes, high, opts)
}

/// windows-1251 o KOI8-R: los bytes altos forman palabras enteras (no letras sueltas entre letras
/// latinas, como en windows-1252) y, en la buena, la mayoria son minusculas.
fn cyrillic(bytes: &[u8], high: usize, opts: Detection) -> Option<Encoding> {
    let letters = bytes.iter().filter(|&&b| b >= 0xC0).count();
    let needed = if opts.tld_hint == Some(Encoding::Windows1251) { MIN_CHARS_WITH_HINT } else { MIN_CHARS };
    if letters < needed || letters * 10 < high * 8 {
        return None;
    }
    // Bytes altos dentro de tramos de al menos tres.
    let (mut in_runs, mut run) = (0, 0);
    for &b in bytes.iter().chain(std::iter::once(&0)) {
        if b >= 0xC0 {
            run += 1;
        } else {
            if run >= 3 {
                in_runs += run;
            }
            run = 0;
        }
    }
    if in_runs * 10 < letters * 6 {
        return None;
    }
    // En windows-1251 las minusculas son 0xE0..=0xFF; en KOI8-R, 0xC0..=0xDF.
    let upper_half = bytes.iter().filter(|&&b| b >= 0xE0).count();
    let lower_half = letters - upper_half;
    match (upper_half * 10 >= letters * 6, lower_half * 10 >= letters * 6) {
        (true, _) => Some(Encoding::Windows1251),
        (_, true) => Some(Encoding::Koi8R),
        _ => opts.tld_hint.filter(|&e| e == Encoding::Windows1251),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode;

    const JA: &str = "日本語のテキストです。これは文字コードの判定をためすための文章で、ひらがなとカタカナと漢字がまざっています。";
    const ZH_S: &str = "这是一个用于测试字符编码检测的中文句子，其中包含常用的汉字和标点符号。我们希望检测器能够正确地识别它。";
    const ZH_T: &str = "這是一個用於測試字元編碼偵測的中文句子，其中包含常用的漢字和標點符號。我們希望偵測器能夠正確地識別它。";
    const KO: &str = "이것은 문자 인코딩 감지를 시험하기 위한 한국어 문장입니다. 한글이 대부분이고 가끔 공백이 있습니다.";
    const RU: &str = "Это предложение на русском языке для проверки определения кодировки текста в документе без метки.";

    /// Pagina con `body` en el titulo y en `n` parrafos.
    fn page(body: &str, e: Encoding, n: usize) -> Vec<u8> {
        let mut b = b"<!doctype html><html><head><title>".to_vec();
        b.extend_from_slice(&encode(e, body));
        b.extend_from_slice(b"</title></head><body>");
        for _ in 0..n {
            b.extend_from_slice(b"<p>");
            b.extend_from_slice(&encode(e, body));
            b.extend_from_slice(b"</p>\n");
        }
        b.extend_from_slice(b"</body></html>");
        b
    }

    /// Pagina con texto de sobra para detectar sin pista del dominio (en `file:`).
    fn html(body: &str, e: Encoding) -> Vec<u8> {
        page(body, e, 12)
    }

    #[test]
    fn detects_legacy_cjk() {
        // Sin pista del dominio solo en documentos locales.
        let o = Detection { local: true, tld_hint: None };
        let net = Detection::default();
        for (text, e) in [
            (JA, Encoding::ShiftJis),
            (JA, Encoding::EucJp),
            (ZH_S, Encoding::Gbk),
            (ZH_T, Encoding::Big5),
            (KO, Encoding::EucKr),
            (RU, Encoding::Windows1251),
            (RU, Encoding::Koi8R),
        ] {
            assert_eq!(detect(&html(text, e), true, o), Some(e), "{e:?}");
            // En la red, sin la pista del dominio, nunca CJK aunque haya mucho texto (520 y mas
            // caracteres): la codificacion por defecto.
            if !matches!(e, Encoding::Windows1251 | Encoding::Koi8R) {
                assert_eq!(detect(&html(text, e), true, net), None, "{e:?} en la red sin pista");
                let other = if e == Encoding::Gbk { Encoding::ShiftJis } else { Encoding::Gbk };
                // Con la pista de otra lengua solo puede salir la de la pista (o nada).
                let got = detect(&html(text, e), true, Detection { local: false, tld_hint: Some(other) });
                assert!(got.is_none_or(|g| family(g) == family(other)), "{e:?} con otra pista: {got:?}");
            }
            // Con poco texto solo si el dominio sugiere esa lengua.
            let short = page(text, e, 3);
            assert_eq!(detect(&short, true, o), None, "{e:?} corto sin pista");
            let hint = if e == Encoding::Koi8R { Encoding::Windows1251 } else { e };
            let hinted = Detection { local: false, tld_hint: Some(hint) };
            let expect = if e == Encoding::Koi8R || e == Encoding::Windows1251 { None } else { Some(e) };
            if expect.is_some() {
                assert_eq!(detect(&short, true, hinted), expect, "{e:?} corto con pista");
            }
        }
        // ISO-2022-JP nunca se detecta, ni con un documento entero en ella.
        assert_eq!(detect(&html(JA, Encoding::Iso2022Jp), true, o), None);
        assert_eq!(detect(&html(JA, Encoding::Iso2022Jp), true, Detection { local: true, tld_hint: Some(Encoding::ShiftJis) }), None);
    }

    /// Un atacante que controla unos pocos bytes de una pagina ASCII no puede cambiar su
    /// codificacion (diferencial de codificacion para saltarse el escapado de `\`).
    #[test]
    fn injected_bytes_cannot_force_an_encoding() {
        let hints = [None, Some(Encoding::ShiftJis), Some(Encoding::Gbk), Some(Encoding::Big5), Some(Encoding::EucKr), Some(Encoding::Windows1251)];
        let reviewer: &[u8] = b"<!doctype html><p>texto normal \x1b(J y nada mas</p>";
        let mut pages: Vec<Vec<u8>> = vec![reviewer.to_vec()];
        let ascii = b"<!doctype html><script>var s = \"dato\\\"; alert(s)</script><p>texto normal de una pagina en ASCII</p>".repeat(40);
        for inject in [&b"\x81"[..], b"\x82\xa0", b"\x93\xfa\x96\x7b", b"\xb0\xa1\xb0\xa1\xb0\xa1\xb0\xa1", b"\xc7\xd1\xb1\xb9", b"\xe0\xe1\xe2\xe3\xe4"] {
            for copies in [1, 4, 8] {
                let mut p = ascii.clone();
                for i in 0..copies {
                    let at = (p.len() / (copies + 1)) * (i + 1);
                    p.splice(at..at, inject.iter().copied());
                }
                pages.push(p);
            }
        }
        for p in &pages {
            for hint in hints {
                for complete in [true, false] {
                    let o = Detection { local: false, tld_hint: hint };
                    assert_eq!(detect(p, complete, o), None, "{:?} con pista {hint:?}", String::from_utf8_lossy(&p[..p.len().min(60)]));
                }
            }
        }
    }

    #[test]
    fn truncated_input_still_detects() {
        let b = html(JA, Encoding::ShiftJis);
        // Cortado a mitad de un caracter de dos bytes.
        let cut = b.iter().rposition(|&x| x >= 0x81).unwrap();
        assert_eq!(detect(&b[..cut], false, Detection { local: false, tld_hint: Some(Encoding::ShiftJis) }), Some(Encoding::ShiftJis));
    }

    #[test]
    fn utf8_only_when_allowed() {
        let b = html(JA, Encoding::Utf8);
        assert_eq!(detect(&b, true, Detection { local: true, tld_hint: None }), Some(Encoding::Utf8));
        assert_eq!(detect(&b, true, Detection::default()), None);
        // Tampoco con poco texto que en GBK tambien seria valido (WPT encoding/sniffing.html).
        assert_eq!(detect("\u{20ac}\u{20ac} Hello World! \u{20ac}\u{20ac}".as_bytes(), true, Detection::default()), None);
        assert!(Detection::for_url("file", "").local);
        assert_eq!(Detection::for_url("https", "www.example.co.jp").tld_hint, Some(Encoding::ShiftJis));
    }

    #[test]
    fn no_evidence() {
        let o = Detection::default();
        assert_eq!(detect(b"<html><body>hola</body></html>", true, o), None);
        assert_eq!(detect(&html("Caf\u{e9} cr\u{e8}me br\u{fb}l\u{e9}e, \u{e0} la carte", Encoding::Windows1252), true, o), None);
        assert_eq!(detect(&[0xFF; 3], true, o), None);
        assert_eq!(detect(b"", true, o), None);
    }

    #[test]
    fn never_picks_dangerous_encodings() {
        // Solo puede salir una de estas: nunca UTF-16 sin BOM, `replacement` ni `x-user-defined`
        // (UTF-7 y demas no existen en el Encoding Standard ni en `Encoding`).
        let allowed =
            [Encoding::Utf8, Encoding::ShiftJis, Encoding::EucJp, Encoding::Gbk, Encoding::Big5, Encoding::EucKr, Encoding::Windows1251, Encoding::Koi8R];
        let utf16: Vec<u8> = "<html><body>日本語のテキスト、ひらがな。</body></html>".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let utf16be: Vec<u8> = "<p>Привет мир, это текст</p>".encode_utf16().flat_map(u16::to_be_bytes).collect();
        let utf7 = b"<p>+ZeVnLIqe-+MG4wxjCtMLkwyA-</p>".to_vec();
        let mut x: u32 = 7;
        let mut random = || -> Vec<u8> {
            (0..4096)
                .map(|_| {
                    x = x.wrapping_mul(1103515245).wrapping_add(12345);
                    (x >> 16) as u8
                })
                .collect()
        };
        let mut inputs = vec![utf16.clone(), utf16be, utf7, vec![0; 100]];
        for _ in 0..50 {
            inputs.push(random());
        }
        for b in &inputs {
            for opts in [Detection::default(), Detection { local: true, tld_hint: Some(Encoding::ShiftJis) }] {
                for complete in [true, false] {
                    if let Some(e) = detect(b, complete, opts) {
                        assert!(allowed.contains(&e), "{e:?}");
                    }
                }
            }
        }
        assert_eq!(detect(&utf16, true, Detection { local: true, tld_hint: None }).map(|e| e.name()), None);
    }

    #[test]
    fn hostile_input_is_linear() {
        // Datos al azar (generador lineal congruente): sin panicos.
        let mut x: u32 = 12345;
        let data: Vec<u8> = (0..200_000)
            .map(|_| {
                x = x.wrapping_mul(1103515245).wrapping_add(12345);
                (x >> 16) as u8
            })
            .collect();
        let _ = detect(&data, true, Detection::default());
        let _ = detect(&data, false, Detection { local: true, tld_hint: Some(Encoding::Big5) });
    }
}
