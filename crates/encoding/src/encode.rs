//! Codificadores del Encoding Standard. Siempre a la codificacion de salida (UTF-16 y
//! `replacement` codifican en UTF-8). Lo que no se puede codificar es un error (modo `fatal`) o
//! una referencia `&#NNNN;` (modo `html`, el de los formularios y las URL).

use crate::Encoding;
use crate::index::{self, Index};
use std::borrow::Cow;

/// Un caracter que la codificacion no puede representar (modo `fatal`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct EncodeError {
    pub code_point: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Iso {
    Ascii,
    Roman,
    Jis0208,
}

/// Codificador incremental. Solo ISO-2022-JP guarda estado entre llamadas.
#[derive(Clone, Debug)]
pub struct Encoder {
    encoding: Encoding,
    iso: Iso,
}

/// Bytes de gb18030 de los puntos de uso privado que GB18030-2022 movio (tabla del estandar).
const GB18030_PUA: [(u32, [u8; 2]); 18] = [
    (0xE78D, [0xA6, 0xD9]),
    (0xE78E, [0xA6, 0xDA]),
    (0xE78F, [0xA6, 0xDB]),
    (0xE790, [0xA6, 0xDC]),
    (0xE791, [0xA6, 0xDD]),
    (0xE792, [0xA6, 0xDE]),
    (0xE793, [0xA6, 0xDF]),
    (0xE794, [0xA6, 0xEC]),
    (0xE795, [0xA6, 0xED]),
    (0xE796, [0xA6, 0xF3]),
    (0xE81E, [0xFE, 0x59]),
    (0xE826, [0xFE, 0x61]),
    (0xE82B, [0xFE, 0x66]),
    (0xE82C, [0xFE, 0x67]),
    (0xE832, [0xFE, 0x6D]),
    (0xE843, [0xFE, 0x7E]),
    (0xE854, [0xFE, 0x90]),
    (0xE864, [0xFE, 0xA0]),
];

impl Encoder {
    /// Codificador de la codificacion de salida de `encoding`.
    pub fn new(encoding: Encoding) -> Encoder {
        Encoder { encoding: encoding.output_encoding(), iso: Iso::Ascii }
    }

    /// Codificacion a la que se codifica.
    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// Modo `fatal`: se detiene en el primer caracter que no se puede codificar (lo anterior
    /// queda en `out`). Con `last` se cierra el estado (ISO-2022-JP vuelve a ASCII).
    pub fn encode(&mut self, input: &str, last: bool, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.run(input, last, out, false)
    }

    /// Modo `html`: lo que no se puede codificar sale como `&#NNNN;`.
    pub fn encode_html(&mut self, input: &str, last: bool, out: &mut Vec<u8>) {
        let _ = self.run(input, last, out, true);
    }

    /// "Encode or fail" repetido hasta el final, como lo usan las URL y los formularios: `sink`
    /// recibe cada tramo de bytes y, tras el, el punto de codigo que no se pudo codificar (que quien
    /// llama escribe a su manera, sin pasarlo por el codificador). La ultima llamada lleva `None`.
    pub fn encode_parts(&mut self, input: &str, last: bool, sink: &mut dyn FnMut(&[u8], Option<u32>)) {
        if self.encoding == Encoding::Utf8 {
            sink(input.as_bytes(), None);
            return;
        }
        let mut out = Vec::with_capacity(input.len());
        for c in input.chars() {
            if let Err(cp) = self.code_point(u32::from(c), &mut out) {
                sink(&out, Some(cp));
                out.clear();
            }
        }
        if last && self.iso != Iso::Ascii {
            self.iso = Iso::Ascii;
            out.extend_from_slice(b"\x1B(B");
        }
        sink(&out, None);
    }

    fn run(&mut self, input: &str, last: bool, out: &mut Vec<u8>, html: bool) -> Result<(), EncodeError> {
        if self.encoding == Encoding::Utf8 {
            out.extend_from_slice(input.as_bytes());
            return Ok(());
        }
        out.reserve(input.len());
        let mut rest = input;
        while !rest.is_empty() {
            // Los tramos ASCII salen tal cual en todas salvo ISO-2022-JP fuera del estado ASCII.
            let ascii = rest
                .bytes()
                .position(|b| b >= 0x80 || (self.encoding == Encoding::Iso2022Jp && (self.iso != Iso::Ascii || matches!(b, 0x0E | 0x0F | 0x1B))))
                .unwrap_or(rest.len());
            out.extend_from_slice(&rest.as_bytes()[..ascii]);
            rest = &rest[ascii..];
            let Some(c) = rest.chars().next() else { break };
            rest = &rest[c.len_utf8()..];
            if let Err(cp) = self.code_point(u32::from(c), out) {
                if !html {
                    return Err(EncodeError { code_point: cp });
                }
                let reference = format!("&#{cp};");
                for b in reference.bytes() {
                    // Son ASCII: siempre se pueden codificar.
                    let _ = self.code_point(u32::from(b), out);
                }
            }
        }
        if last && self.iso != Iso::Ascii {
            self.iso = Iso::Ascii;
            out.extend_from_slice(b"\x1B(B");
        }
        Ok(())
    }

    /// Codifica un punto de codigo. `Err` lleva el que hay que notificar.
    fn code_point(&mut self, cp: u32, out: &mut Vec<u8>) -> Result<(), u32> {
        let enc = self.encoding;
        if enc == Encoding::Iso2022Jp {
            return self.iso_2022_jp(cp, out);
        }
        if cp < 0x80 {
            out.push(cp as u8);
            return Ok(());
        }
        match enc {
            Encoding::XUserDefined => match cp {
                0xF780..=0xF7FF => out.push((cp - 0xF780 + 0x80) as u8),
                _ => return Err(cp),
            },
            Encoding::Gbk | Encoding::Gb18030 => gb18030(cp, enc == Encoding::Gbk, out)?,
            Encoding::Big5 => {
                let last = matches!(cp, 0x2550 | 0x255E | 0x2561 | 0x256A | 0x5341 | 0x5345);
                let p = index::pointer(Index::Big5, cp, last, |p| p >= (0xA1 - 0x81) * 157).ok_or(cp)?;
                let trail = p % 157;
                out.push((p / 157 + 0x81) as u8);
                out.push((trail + if trail < 0x3F { 0x40 } else { 0x62 }) as u8);
            }
            Encoding::EucJp => match cp {
                0xA5 => out.push(0x5C),
                0x203E => out.push(0x7E),
                0xFF61..=0xFF9F => out.extend_from_slice(&[0x8E, (cp - 0xFF61 + 0xA1) as u8]),
                _ => {
                    let cp = if cp == 0x2212 { 0xFF0D } else { cp };
                    let p = index::pointer(Index::Jis0208, cp, false, |_| true).ok_or(cp)?;
                    out.extend_from_slice(&[(p / 94 + 0xA1) as u8, (p % 94 + 0xA1) as u8]);
                }
            },
            Encoding::ShiftJis => match cp {
                0x80 => out.push(0x80),
                0xA5 => out.push(0x5C),
                0x203E => out.push(0x7E),
                0xFF61..=0xFF9F => out.push((cp - 0xFF61 + 0xA1) as u8),
                _ => {
                    let cp = if cp == 0x2212 { 0xFF0D } else { cp };
                    let p = index::pointer(Index::Jis0208, cp, false, |p| !(8272..=8835).contains(&p)).ok_or(cp)?;
                    let (lead, trail) = (p / 188, p % 188);
                    out.push((lead + if lead < 0x1F { 0x81 } else { 0xC1 }) as u8);
                    out.push((trail + if trail < 0x3F { 0x40 } else { 0x41 }) as u8);
                }
            },
            Encoding::EucKr => {
                let p = index::pointer(Index::EucKr, cp, false, |_| true).ok_or(cp)?;
                out.extend_from_slice(&[(p / 190 + 0x81) as u8, (p % 190 + 0x41) as u8]);
            }
            e => {
                let table = e.single_byte_table().ok_or(cp)?;
                let i = table.iter().position(|&x| x != 0 && u32::from(x) == cp).ok_or(cp)?;
                out.push(i as u8 + 0x80);
            }
        }
        Ok(())
    }

    fn iso_2022_jp(&mut self, mut cp: u32, out: &mut Vec<u8>) -> Result<(), u32> {
        // Cada vuelta cambia de estado hacia uno que acepta el caracter: como mucho tres.
        for _ in 0..4 {
            if self.iso != Iso::Jis0208 && matches!(cp, 0x0E | 0x0F | 0x1B) {
                return Err(0xFFFD);
            }
            if self.iso == Iso::Ascii && cp < 0x80 {
                out.push(cp as u8);
                return Ok(());
            }
            if self.iso == Iso::Roman && ((cp < 0x80 && cp != 0x5C && cp != 0x7E) || cp == 0xA5 || cp == 0x203E) {
                out.push(match cp {
                    0xA5 => 0x5C,
                    0x203E => 0x7E,
                    c => c as u8,
                });
                return Ok(());
            }
            if cp < 0x80 {
                self.iso = Iso::Ascii;
                out.extend_from_slice(b"\x1B(B");
                continue;
            }
            if cp == 0xA5 || cp == 0x203E {
                self.iso = Iso::Roman;
                out.extend_from_slice(b"\x1B(J");
                continue;
            }
            if cp == 0x2212 {
                cp = 0xFF0D;
            }
            if (0xFF61..=0xFF9F).contains(&cp) {
                cp = index::code_point(Index::Katakana, cp - 0xFF61).unwrap_or(cp);
            }
            let Some(p) = index::pointer(Index::Jis0208, cp, false, |_| true) else {
                if self.iso == Iso::Jis0208 {
                    self.iso = Iso::Ascii;
                    out.extend_from_slice(b"\x1B(B");
                    continue;
                }
                return Err(cp);
            };
            if self.iso != Iso::Jis0208 {
                self.iso = Iso::Jis0208;
                out.extend_from_slice(b"\x1B$B");
                continue;
            }
            out.extend_from_slice(&[(p / 94 + 0x21) as u8, (p % 94 + 0x21) as u8]);
            return Ok(());
        }
        Err(cp)
    }
}

fn gb18030(cp: u32, gbk: bool, out: &mut Vec<u8>) -> Result<(), u32> {
    if cp == 0xE5E5 {
        return Err(cp);
    }
    if gbk && cp == 0x20AC {
        out.push(0x80);
        return Ok(());
    }
    if let Some((_, b)) = GB18030_PUA.iter().find(|(c, _)| *c == cp) {
        out.extend_from_slice(b);
        return Ok(());
    }
    if let Some(p) = index::pointer(Index::Gb18030, cp, false, |_| true) {
        let trail = p % 190;
        out.push((p / 190 + 0x81) as u8);
        out.push((trail + if trail < 0x3F { 0x40 } else { 0x41 }) as u8);
        return Ok(());
    }
    if gbk {
        return Err(cp);
    }
    let mut p = index::gb18030_ranges_pointer(cp);
    let b1 = p / (10 * 126 * 10);
    p %= 10 * 126 * 10;
    let b2 = p / (10 * 126);
    p %= 10 * 126;
    out.extend_from_slice(&[(b1 + 0x81) as u8, (b2 + 0x30) as u8, (p / 10 + 0x81) as u8, (p % 10 + 0x30) as u8]);
    Ok(())
}

/// Codifica todo `input` en la codificacion de salida de `encoding`, en modo `html`. Sin copia
/// cuando el resultado es el mismo que en UTF-8 (UTF-8 o texto ASCII en las compatibles).
pub fn encode(encoding: Encoding, input: &str) -> Cow<'_, [u8]> {
    let enc = encoding.output_encoding();
    if enc == Encoding::Utf8 || (enc != Encoding::Iso2022Jp && input.is_ascii()) {
        return Cow::Borrowed(input.as_bytes());
    }
    let mut out = Vec::with_capacity(input.len());
    Encoder::new(enc).encode_html(input, true, &mut out);
    Cow::Owned(out)
}

/// [`Encoder::encode_parts`] de una vez con un codificador nuevo de la codificacion de salida de
/// `encoding`: la forma que piden `rsm_url::QueryEncoder` y los formularios.
pub fn encode_or_fail(encoding: Encoding, input: &str, sink: &mut dyn FnMut(&[u8], Option<u32>)) {
    Encoder::new(encoding).encode_parts(input, true, sink);
}

/// Como [`encode_or_fail`], para la consulta de una URL (`rsm_url::QueryEncoder`). Mas estricto
/// que el estandar en ISO-2022-JP: sus pares JIS y sus escapes usan bytes 0x21..=0x7E (`&`, `=`,
/// `#`...) que el conjunto de la consulta no escapa y cambiarian la estructura de la URL; aqui
/// salen ya como `%XX` (el `%` no se vuelve a escapar en la consulta). Solo los caracteres ASCII
/// del texto quedan tal cual. No vale para formularios, cuyo conjunto escapa tambien el `%`.
pub fn encode_or_fail_for_url(encoding: Encoding, input: &str, sink: &mut dyn FnMut(&[u8], Option<u32>)) {
    let mut e = Encoder::new(encoding);
    if e.encoding != Encoding::Iso2022Jp {
        return e.encode_parts(input, true, sink);
    }
    let escape = |bytes: &[u8], out: &mut Vec<u8>| {
        for b in bytes {
            out.extend_from_slice(format!("%{b:02X}").as_bytes());
        }
    };
    let mut out = Vec::with_capacity(input.len() * 3);
    let mut tmp = Vec::new();
    for c in input.chars() {
        tmp.clear();
        let r = e.code_point(u32::from(c), &mut tmp);
        match (r, tmp.split_last()) {
            // Un caracter ASCII del texto que sale como el mismo (en ASCII o en Roman, donde solo
            // `\` y `~` cambian): tal cual; lo que lo precede (un escape), escapado.
            (Ok(()), Some((&last, before))) if c.is_ascii() && last == c as u8 && (e.iso == Iso::Ascii || !matches!(c, '\\' | '~')) => {
                escape(before, &mut out);
                out.push(last);
            }
            (Ok(()), _) => escape(&tmp, &mut out),
            (Err(cp), _) => {
                escape(&tmp, &mut out);
                sink(&out, Some(cp));
                out.clear();
            }
        }
    }
    if e.iso != Iso::Ascii {
        escape(b"\x1B(B", &mut out);
    }
    sink(&out, None);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Decoder;

    fn enc(e: Encoding, s: &str) -> Vec<u8> {
        encode(e, s).into_owned()
    }

    fn dec(e: Encoding, b: &[u8]) -> String {
        let mut s = String::new();
        Decoder::new(e).decode(b, true, &mut s);
        s
    }

    #[test]
    fn known_sequences() {
        assert_eq!(enc(Encoding::ShiftJis, "日本語"), b"\x93\xFA\x96\x7B\x8C\xEA");
        assert_eq!(enc(Encoding::ShiftJis, "\u{a5}\u{203e}\u{ff71}\u{80}"), b"\x5C\x7E\xB1\x80");
        assert_eq!(enc(Encoding::EucJp, "日本語\u{ff71}"), b"\xC6\xFC\xCB\xDC\xB8\xEC\x8E\xB1");
        assert_eq!(enc(Encoding::Iso2022Jp, "a日本語b"), b"a\x1B$BF|K\\8l\x1B(Bb");
        assert_eq!(enc(Encoding::Iso2022Jp, "\u{a5}"), b"\x1B(J\x5C\x1B(B");
        // Katakana de media anchura: a la de anchura completa.
        assert_eq!(enc(Encoding::Iso2022Jp, "\u{ff71}"), enc(Encoding::Iso2022Jp, "\u{30a2}"));
        assert_eq!(enc(Encoding::Gbk, "中文\u{20ac}"), b"\xD6\xD0\xCE\xC4\x80");
        assert_eq!(enc(Encoding::Gb18030, "\u{20ac}"), b"\xA2\xE3");
        assert_eq!(enc(Encoding::Gb18030, "\u{80}\u{ffff}\u{10000}\u{10ffff}"), b"\x81\x30\x81\x30\x84\x31\xA4\x39\x90\x30\x81\x30\xE3\x32\x9A\x35");
        assert_eq!(enc(Encoding::Gb18030, "\u{e7c7}"), b"\x81\x35\xF4\x37");
        assert_eq!(enc(Encoding::Gb18030, "\u{e78d}"), b"\xA6\xD9");
        assert_eq!(enc(Encoding::Gb18030, "\u{e5e5}"), b"&#58853;");
        assert_eq!(enc(Encoding::Gbk, "\u{10000}"), b"&#65536;");
        // Las extensiones de Hong Kong (punteros < 5024) no se codifican: 0x87 0x45 es U+27267.
        assert_eq!(enc(Encoding::Big5, "中文\u{27267}"), b"\xA4\xA4\xA4\xE5&#160359;");
        // Ultimo puntero para estos.
        assert_eq!(enc(Encoding::Big5, "\u{2550}\u{5341}"), b"\xF9\xF9\xA4\x51");
        assert_eq!(enc(Encoding::Big5, "\u{43f0}"), b"&#17392;");
        assert_eq!(enc(Encoding::EucKr, "한국어"), b"\xC7\xD1\xB1\xB9\xBE\xEE");
        assert_eq!(enc(Encoding::Windows1252, "\u{20ac}é\u{3b1}"), b"\x80\xE9&#945;");
        assert_eq!(enc(Encoding::XUserDefined, "\u{f780}\u{f7ff}\u{f800}"), b"\x80\xFF&#63488;");
        assert_eq!(enc(Encoding::Utf16Le, "é"), "é".as_bytes());
        assert_eq!(enc(Encoding::Replacement, "é"), "é".as_bytes());
    }

    #[test]
    fn fatal_and_html_modes() {
        let mut out = Vec::new();
        let e = Encoder::new(Encoding::ShiftJis).encode("a\u{1F600}b", true, &mut out);
        assert_eq!(e, Err(EncodeError { code_point: 0x1F600 }));
        assert_eq!(out, b"a");
        // ISO-2022-JP: la referencia sale en ASCII y los caracteres de control de escape no.
        assert_eq!(enc(Encoding::Iso2022Jp, "日\u{1F600}"), b"\x1B$BF|\x1B(B&#128512;");
        assert_eq!(enc(Encoding::Iso2022Jp, "\x1B"), b"&#65533;");
        assert_eq!(enc(Encoding::Iso2022Jp, "\u{a5}\x0E"), b"\x1B(J\\&#65533;\x1B(B");
        // El estado se cierra solo al final.
        let mut e = Encoder::new(Encoding::Iso2022Jp);
        let mut out = Vec::new();
        e.encode_html("日", false, &mut out);
        e.encode_html("本", false, &mut out);
        assert_eq!(out, b"\x1B$BF|K\\");
        e.encode_html("", true, &mut out);
        assert_eq!(out, b"\x1B$BF|K\\\x1B(B");
    }

    #[test]
    fn encode_or_fail_parts() {
        let parts = |e: Encoding, s: &str| {
            let mut v: Vec<(Vec<u8>, Option<u32>)> = Vec::new();
            encode_or_fail(e, s, &mut |b, err| v.push((b.to_vec(), err)));
            v
        };
        assert_eq!(parts(Encoding::Utf8, "é"), [("é".as_bytes().to_vec(), None)]);
        assert_eq!(parts(Encoding::ShiftJis, "a\u{1F600}日"), [(b"a".to_vec(), Some(0x1F600)), (b"\x93\xFA".to_vec(), None)]);
        // ISO-2022-JP: lo que no esta en jis0208 vuelve antes a ASCII (el error llega en ASCII).
        assert_eq!(parts(Encoding::Iso2022Jp, "日\u{1F600}本"), [(b"\x1B$BF|\x1B(B".to_vec(), Some(0x1F600)), (b"\x1B$BK\\\x1B(B".to_vec(), None)]);
        // En Roman, un error no cambia de estado.
        assert_eq!(parts(Encoding::Iso2022Jp, "\u{a5}\u{1F600}\u{a5}"), [(b"\x1B(J\\".to_vec(), Some(0x1F600)), (b"\\\x1B(B".to_vec(), None)]);
    }

    #[test]
    fn url_query_iso_2022_jp_is_fully_escaped() {
        let parts = |s: &str| {
            let mut v: Vec<(String, Option<u32>)> = Vec::new();
            encode_or_fail_for_url(Encoding::Iso2022Jp, s, &mut |b, err| v.push((String::from_utf8(b.to_vec()).unwrap(), err)));
            v
        };
        // "α" y "襲" caben en jis0208 y sus bytes incluyen `&` (0x26) y `=` (0x3D).
        let mut raw = Vec::new();
        Encoder::new(Encoding::Iso2022Jp).encode_html("xα襲", true, &mut raw);
        assert!(raw.contains(&b'&') && raw.contains(&b'='), "{raw:?}");
        let p = parts("q=xα襲&y");
        assert_eq!(p.len(), 1);
        assert!(!p[0].0.contains(['\x1B', '$', '(']) && p[0].0.matches('&').count() == 1 && p[0].0.matches('=').count() == 1, "{p:?}");
        assert!(p[0].0 == "q=x%1B%24%42%26%41%3D%31%1B%28%42&y", "{p:?}");
        // Tras `¥` o `‾` (estado Roman) los `&` y `=` del autor siguen siendo literales.
        for s in ["/b?a=\u{a5}&b=1", "/b?a=\u{203e}&b=1", "/b?a=\u{a5}\\~&b=1"] {
            let p = parts(s);
            assert!(p[0].0.ends_with("&b=1") || p[0].0.contains("&b=1"), "{s}: {p:?}");
            assert_eq!(p[0].0.matches('&').count(), 1, "{s}: {p:?}");
            assert_eq!(p[0].0.matches('=').count(), 2, "{s}: {p:?}");
        }
        assert_eq!(parts("a=\u{a5}&b=1")[0].0, "a=%1B%28%4A%5C&b=1%1B%28%42");
        // Lo que no cabe se notifica, y otras codificaciones van como `encode_or_fail`.
        assert_eq!(parts("\u{1F600}"), [(String::new(), Some(0x1F600)), (String::new(), None)]);
        let mut v = Vec::new();
        encode_or_fail_for_url(Encoding::ShiftJis, "日", &mut |b, e| v.push((b.to_vec(), e)));
        assert_eq!(v, [(b"\x93\xFA".to_vec(), None)]);
    }

    #[test]
    fn roundtrip_bmp() {
        // Todo lo que se codifica se decodifica igual (salvo los casos asimetricos del estandar).
        let asym: &[(Encoding, u32)] = &[];
        for &e in &[Encoding::ShiftJis, Encoding::EucJp, Encoding::Iso2022Jp, Encoding::Gbk, Encoding::Gb18030, Encoding::Big5, Encoding::EucKr] {
            let mut ok = 0;
            for cp in (0x80..0x10000).step_by(7).chain(0x10000..0x10100) {
                let Some(c) = char::from_u32(cp) else { continue };
                let mut out = Vec::new();
                if Encoder::new(e).encode(c.encode_utf8(&mut [0; 4]), true, &mut out).is_err() {
                    continue;
                }
                ok += 1;
                if asym.contains(&(e, cp)) || (matches!(e, Encoding::Gbk | Encoding::Gb18030) && (0xE78D..=0xE864).contains(&cp)) {
                    continue;
                }
                let back = dec(e, &out);
                let expect = match (e, cp) {
                    // Se codifican como sus equivalentes y vuelven como ellos.
                    (Encoding::EucJp | Encoding::ShiftJis | Encoding::Iso2022Jp, 0x2212) => "\u{ff0d}".to_string(),
                    (Encoding::Iso2022Jp, 0xFF61..=0xFF9F) => continue,
                    _ => c.to_string(),
                };
                assert_eq!(back, expect, "{e:?} U+{cp:04X} -> {out:02X?}");
            }
            assert!(ok > 1000, "{e:?}: {ok}");
        }
    }
}
