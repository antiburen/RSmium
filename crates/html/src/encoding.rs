//! Codificaciones de caracteres (Encoding Standard) y deteccion previa al parseo (HTML Standard).
//!
//! Soporta UTF-8, UTF-16LE/BE, `replacement`, `x-user-defined` y todas las codificaciones de un
//! byte. Las codificaciones CJK heredadas (gbk, gb18030, big5, euc-jp, iso-2022-jp, shift_jis,
//! euc-kr) no estan soportadas: sus etiquetas no se reconocen.

mod tables;

/// Codificacion soportada.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    Replacement,
    XUserDefined,
    Ibm866,
    Iso8859_2,
    Iso8859_3,
    Iso8859_4,
    Iso8859_5,
    Iso8859_6,
    Iso8859_7,
    Iso8859_8,
    Iso8859_8I,
    Iso8859_10,
    Iso8859_13,
    Iso8859_14,
    Iso8859_15,
    Iso8859_16,
    Koi8R,
    Koi8U,
    Macintosh,
    Windows874,
    Windows1250,
    Windows1251,
    Windows1252,
    Windows1253,
    Windows1254,
    Windows1255,
    Windows1256,
    Windows1257,
    Windows1258,
    XMacCyrillic,
}

/// Longitud maxima de una etiqueta valida (con margen); las mas largas no pueden coincidir.
const MAX_LABEL_LEN: usize = 32;

impl Encoding {
    /// "Get an encoding": recorta espacios ASCII y compara sin distinguir mayusculas ASCII.
    pub fn for_label(label: &[u8]) -> Option<Encoding> {
        let start = label.iter().position(|&b| !is_ascii_ws(b))?;
        let end = label.iter().rposition(|&b| !is_ascii_ws(b))? + 1;
        let label = &label[start..end];
        if label.len() > MAX_LABEL_LEN {
            return None;
        }
        let mut buf = [0u8; MAX_LABEL_LEN];
        for (d, s) in buf.iter_mut().zip(label) {
            *d = s.to_ascii_lowercase();
        }
        let key = std::str::from_utf8(&buf[..label.len()]).ok()?;
        tables::LABELS
            .binary_search_by(|(l, _)| (*l).cmp(key))
            .ok()
            .map(|i| tables::LABELS[i].1)
    }

    /// Nombre canonico segun el Encoding Standard.
    pub fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf16Le => "UTF-16LE",
            Encoding::Utf16Be => "UTF-16BE",
            Encoding::Replacement => "replacement",
            Encoding::XUserDefined => "x-user-defined",
            Encoding::Ibm866 => "IBM866",
            Encoding::Iso8859_2 => "ISO-8859-2",
            Encoding::Iso8859_3 => "ISO-8859-3",
            Encoding::Iso8859_4 => "ISO-8859-4",
            Encoding::Iso8859_5 => "ISO-8859-5",
            Encoding::Iso8859_6 => "ISO-8859-6",
            Encoding::Iso8859_7 => "ISO-8859-7",
            Encoding::Iso8859_8 => "ISO-8859-8",
            Encoding::Iso8859_8I => "ISO-8859-8-I",
            Encoding::Iso8859_10 => "ISO-8859-10",
            Encoding::Iso8859_13 => "ISO-8859-13",
            Encoding::Iso8859_14 => "ISO-8859-14",
            Encoding::Iso8859_15 => "ISO-8859-15",
            Encoding::Iso8859_16 => "ISO-8859-16",
            Encoding::Koi8R => "KOI8-R",
            Encoding::Koi8U => "KOI8-U",
            Encoding::Macintosh => "macintosh",
            Encoding::Windows874 => "windows-874",
            Encoding::Windows1250 => "windows-1250",
            Encoding::Windows1251 => "windows-1251",
            Encoding::Windows1252 => "windows-1252",
            Encoding::Windows1253 => "windows-1253",
            Encoding::Windows1254 => "windows-1254",
            Encoding::Windows1255 => "windows-1255",
            Encoding::Windows1256 => "windows-1256",
            Encoding::Windows1257 => "windows-1257",
            Encoding::Windows1258 => "windows-1258",
            Encoding::XMacCyrillic => "x-mac-cyrillic",
        }
    }

    /// Tabla de los bytes 0x80..=0xFF para las codificaciones de un byte.
    fn single_byte_table(self) -> Option<&'static [u16; 128]> {
        use tables as t;
        Some(match self {
            Encoding::Ibm866 => &t::IBM866,
            Encoding::Iso8859_2 => &t::ISO8859_2,
            Encoding::Iso8859_3 => &t::ISO8859_3,
            Encoding::Iso8859_4 => &t::ISO8859_4,
            Encoding::Iso8859_5 => &t::ISO8859_5,
            Encoding::Iso8859_6 => &t::ISO8859_6,
            Encoding::Iso8859_7 => &t::ISO8859_7,
            Encoding::Iso8859_8 | Encoding::Iso8859_8I => &t::ISO8859_8,
            Encoding::Iso8859_10 => &t::ISO8859_10,
            Encoding::Iso8859_13 => &t::ISO8859_13,
            Encoding::Iso8859_14 => &t::ISO8859_14,
            Encoding::Iso8859_15 => &t::ISO8859_15,
            Encoding::Iso8859_16 => &t::ISO8859_16,
            Encoding::Koi8R => &t::KOI8R,
            Encoding::Koi8U => &t::KOI8U,
            Encoding::Macintosh => &t::MACINTOSH,
            Encoding::Windows874 => &t::WINDOWS874,
            Encoding::Windows1250 => &t::WINDOWS1250,
            Encoding::Windows1251 => &t::WINDOWS1251,
            Encoding::Windows1252 => &t::WINDOWS1252,
            Encoding::Windows1253 => &t::WINDOWS1253,
            Encoding::Windows1254 => &t::WINDOWS1254,
            Encoding::Windows1255 => &t::WINDOWS1255,
            Encoding::Windows1256 => &t::WINDOWS1256,
            Encoding::Windows1257 => &t::WINDOWS1257,
            Encoding::Windows1258 => &t::WINDOWS1258,
            Encoding::XMacCyrillic => &t::XMACCYRILLIC,
            _ => return None,
        })
    }
}

fn is_ascii_ws(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | 0x0C | b'\r' | b' ')
}

/// Detecta una marca de orden de bytes. Devuelve la codificacion y la longitud de la marca.
pub fn sniff_bom(bytes: &[u8]) -> Option<(Encoding, usize)> {
    match bytes {
        [0xEF, 0xBB, 0xBF, ..] => Some((Encoding::Utf8, 3)),
        [0xFE, 0xFF, ..] => Some((Encoding::Utf16Be, 2)),
        [0xFF, 0xFE, ..] => Some((Encoding::Utf16Le, 2)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Prescan (HTML Standard, "prescan a byte stream to determine its encoding")
// ---------------------------------------------------------------------------------------------

/// Busca una declaracion `<meta>` de codificacion en los bytes dados (quien llama pasa como
/// mucho los primeros 1024). Coste lineal.
pub fn prescan(bytes: &[u8]) -> Option<Encoding> {
    let mut p = Prescan { b: bytes, pos: 0 };
    p.run().map(|e| match e {
        Encoding::Utf16Le | Encoding::Utf16Be => Encoding::Utf8,
        Encoding::XUserDefined => Encoding::Windows1252,
        e => e,
    })
}

struct Prescan<'a> {
    b: &'a [u8],
    pos: usize,
}

/// Estado del charset durante el analisis de un `<meta>`.
enum Charset {
    Unset,
    Failure,
    Found(Encoding),
}

impl Prescan<'_> {
    fn at(&self, i: usize) -> Option<u8> {
        self.b.get(i).copied()
    }

    fn starts_with_ci(&self, pat: &[u8]) -> bool {
        self.b.len() >= self.pos + pat.len()
            && self.b[self.pos..self.pos + pat.len()].eq_ignore_ascii_case(pat)
    }

    fn run(&mut self) -> Option<Encoding> {
        while self.pos < self.b.len() {
            if self.starts_with_ci(b"<!--") {
                // El final es un '>' precedido de "--", que puede solaparse con "<!--".
                let mut i = self.pos + 2;
                loop {
                    let c = self.at(i + 2)?;
                    if c == b'>' && self.b[i] == b'-' && self.b[i + 1] == b'-' {
                        self.pos = i + 2;
                        break;
                    }
                    i += 1;
                }
            } else if self.starts_with_ci(b"<meta")
                && matches!(self.at(self.pos + 5), Some(b'\t' | b'\n' | 0x0C | b'\r' | b' ' | b'/'))
            {
                self.pos += 6;
                if let Some(enc) = self.meta()? {
                    return Some(enc);
                }
            } else if self.at(self.pos) == Some(b'<')
                && (self.at(self.pos + 1).is_some_and(|c| c.is_ascii_alphabetic())
                    || (self.at(self.pos + 1) == Some(b'/')
                        && self.at(self.pos + 2).is_some_and(|c| c.is_ascii_alphabetic())))
            {
                while !matches!(self.at(self.pos)?, b'\t' | b'\n' | 0x0C | b'\r' | b' ' | b'>') {
                    self.pos += 1;
                }
                while self.attribute()?.is_some() {}
            } else if self.at(self.pos) == Some(b'<')
                && matches!(self.at(self.pos + 1), Some(b'!' | b'/' | b'?'))
            {
                while self.at(self.pos)? != b'>' {
                    self.pos += 1;
                }
            }
            self.pos += 1;
        }
        None
    }

    /// Atributos de un `<meta>`. `None` = fin de la entrada (aborta); `Some(None)` = seguir.
    fn meta(&mut self) -> Option<Option<Encoding>> {
        let mut seen: Vec<Vec<u8>> = Vec::new();
        let mut got_pragma = false;
        let mut need_pragma: Option<bool> = None;
        let mut charset = Charset::Unset;
        while let Some((name, value)) = self.attribute()? {
            if seen.contains(&name) {
                continue;
            }
            match name.as_slice() {
                b"http-equiv" => {
                    if value == b"content-type" {
                        got_pragma = true;
                    }
                }
                b"content" => {
                    if matches!(charset, Charset::Unset)
                        && let Some(e) = charset_from_content(&value)
                    {
                        charset = Charset::Found(e);
                        need_pragma = Some(true);
                    }
                }
                b"charset" => {
                    charset = match Encoding::for_label(&value) {
                        Some(e) => Charset::Found(e),
                        None => Charset::Failure,
                    };
                    need_pragma = Some(false);
                }
                _ => {}
            }
            seen.push(name);
        }
        let Some(need) = need_pragma else { return Some(None) };
        if need && !got_pragma {
            return Some(None);
        }
        match charset {
            Charset::Found(e) => Some(Some(e)),
            _ => Some(None),
        }
    }

    /// "Get an attribute". `None` = fin de la entrada; `Some(None)` = no hay mas atributos.
    #[allow(clippy::type_complexity)]
    fn attribute(&mut self) -> Option<Option<(Vec<u8>, Vec<u8>)>> {
        while matches!(self.at(self.pos)?, b'\t' | b'\n' | 0x0C | b'\r' | b' ' | b'/') {
            self.pos += 1;
        }
        if self.at(self.pos)? == b'>' {
            return Some(None);
        }
        let mut name = Vec::new();
        let mut value = Vec::new();
        // Nombre.
        loop {
            let c = self.at(self.pos)?;
            match c {
                b'=' if !name.is_empty() => {
                    self.pos += 1;
                    break;
                }
                b'\t' | b'\n' | 0x0C | b'\r' | b' ' => {
                    while is_ascii_ws(self.at(self.pos)?) {
                        self.pos += 1;
                    }
                    if self.at(self.pos)? != b'=' {
                        return Some(Some((name, value)));
                    }
                    self.pos += 1;
                    break;
                }
                b'/' | b'>' => return Some(Some((name, value))),
                _ => name.push(c.to_ascii_lowercase()),
            }
            self.pos += 1;
        }
        // Valor.
        while is_ascii_ws(self.at(self.pos)?) {
            self.pos += 1;
        }
        let c = self.at(self.pos)?;
        if c == b'"' || c == b'\'' {
            loop {
                self.pos += 1;
                let d = self.at(self.pos)?;
                if d == c {
                    self.pos += 1;
                    return Some(Some((name, value)));
                }
                value.push(d.to_ascii_lowercase());
            }
        }
        if c == b'>' {
            return Some(Some((name, value)));
        }
        value.push(c.to_ascii_lowercase());
        self.pos += 1;
        loop {
            let d = self.at(self.pos)?;
            if is_ascii_ws(d) || d == b'>' {
                return Some(Some((name, value)));
            }
            value.push(d.to_ascii_lowercase());
            self.pos += 1;
        }
    }
}

/// "Extracting a character encoding from a meta element" sobre el valor de `content`.
fn charset_from_content(s: &[u8]) -> Option<Encoding> {
    let mut pos = 0;
    loop {
        let rel = s[pos..].windows(7).position(|w| w.eq_ignore_ascii_case(b"charset"))?;
        pos += rel + 7;
        while s.get(pos).is_some_and(|&b| is_ascii_ws(b)) {
            pos += 1;
        }
        if s.get(pos) != Some(&b'=') {
            continue;
        }
        pos += 1;
        while s.get(pos).is_some_and(|&b| is_ascii_ws(b)) {
            pos += 1;
        }
        let c = *s.get(pos)?;
        if c == b'"' || c == b'\'' {
            let rest = &s[pos + 1..];
            let end = rest.iter().position(|&b| b == c)?;
            return Encoding::for_label(&rest[..end]);
        }
        let rest = &s[pos..];
        let end = rest.iter().position(|&b| is_ascii_ws(b) || b == b';').unwrap_or(rest.len());
        return Encoding::for_label(&rest[..end]);
    }
}

// ---------------------------------------------------------------------------------------------
// Decodificacion incremental
// ---------------------------------------------------------------------------------------------

const REPLACEMENT: char = '\u{FFFD}';

/// Decodificador incremental: el resultado no depende de como se trocee la entrada.
pub struct Decoder {
    encoding: Encoding,
    /// Bytes de una secuencia UTF-8 incompleta (como mucho 3).
    pending: [u8; 4],
    pending_len: usize,
    /// UTF-16: byte inicial pendiente de una unidad de codigo.
    lead_byte: Option<u8>,
    /// UTF-16: sustituto alto pendiente de su pareja.
    lead_surrogate: Option<u16>,
    /// `replacement`: ya se emitio el U+FFFD.
    done: bool,
}

impl Decoder {
    pub fn new(encoding: Encoding) -> Decoder {
        Decoder {
            encoding,
            pending: [0; 4],
            pending_len: 0,
            lead_byte: None,
            lead_surrogate: None,
            done: false,
        }
    }

    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// Decodifica `bytes` y anade el texto a `out`. Con `last` se vacia lo pendiente.
    pub fn decode(&mut self, bytes: &[u8], last: bool, out: &mut String) {
        match self.encoding {
            Encoding::Utf8 => self.utf8(bytes, last, out),
            Encoding::Utf16Le => self.utf16(bytes, last, out, false),
            Encoding::Utf16Be => self.utf16(bytes, last, out, true),
            Encoding::Replacement => {
                if !self.done && !bytes.is_empty() {
                    out.push(REPLACEMENT);
                    self.done = true;
                }
            }
            Encoding::XUserDefined => {
                out.reserve(bytes.len());
                for &b in bytes {
                    if b < 0x80 {
                        out.push(b as char);
                    } else {
                        out.push(char::from_u32(0xF780 + u32::from(b) - 0x80).unwrap_or(REPLACEMENT));
                    }
                }
            }
            e => {
                if let Some(table) = e.single_byte_table() {
                    single_byte(table, bytes, out);
                }
            }
        }
    }

    fn utf8(&mut self, mut bytes: &[u8], last: bool, out: &mut String) {
        if self.pending_len > 0 {
            let plen = self.pending_len;
            let take = (4 - plen).min(bytes.len());
            let mut tmp = [0u8; 8];
            tmp[..plen].copy_from_slice(&self.pending[..plen]);
            tmp[plen..plen + take].copy_from_slice(&bytes[..take]);
            let t = &tmp[..plen + take];
            self.pending_len = 0;
            match std::str::from_utf8(t) {
                Ok(s) => {
                    out.push_str(s);
                    bytes = &bytes[take..];
                }
                Err(e) => {
                    let v = e.valid_up_to();
                    out.push_str(std::str::from_utf8(&t[..v]).unwrap_or_default());
                    let consumed = match e.error_len() {
                        Some(n) => {
                            out.push(REPLACEMENT);
                            v + n
                        }
                        None if v > 0 => v,
                        None => {
                            // Toda la entrada disponible sigue siendo una secuencia incompleta.
                            if last {
                                out.push(REPLACEMENT);
                            } else {
                                self.pending[..t.len()].copy_from_slice(t);
                                self.pending_len = t.len();
                            }
                            return;
                        }
                    };
                    bytes = &bytes[consumed.saturating_sub(plen).min(bytes.len())..];
                }
            }
        }
        out.reserve(bytes.len());
        while !bytes.is_empty() {
            match std::str::from_utf8(bytes) {
                Ok(s) => {
                    out.push_str(s);
                    break;
                }
                Err(e) => {
                    let v = e.valid_up_to();
                    out.push_str(std::str::from_utf8(&bytes[..v]).unwrap_or_default());
                    match e.error_len() {
                        Some(n) => {
                            out.push(REPLACEMENT);
                            bytes = &bytes[v + n..];
                        }
                        None => {
                            let tail = &bytes[v..];
                            if last {
                                out.push(REPLACEMENT);
                            } else {
                                let n = tail.len().min(3);
                                self.pending[..n].copy_from_slice(&tail[..n]);
                                self.pending_len = n;
                            }
                            break;
                        }
                    }
                }
            }
        }
        if last && self.pending_len > 0 {
            self.pending_len = 0;
            out.push(REPLACEMENT);
        }
    }

    fn utf16(&mut self, bytes: &[u8], last: bool, out: &mut String, be: bool) {
        out.reserve(bytes.len() / 2);
        for &b in bytes {
            let Some(lead) = self.lead_byte.take() else {
                self.lead_byte = Some(b);
                continue;
            };
            let unit = if be {
                u16::from_be_bytes([lead, b])
            } else {
                u16::from_le_bytes([lead, b])
            };
            if let Some(hi) = self.lead_surrogate.take() {
                if (0xDC00..=0xDFFF).contains(&unit) {
                    let cp = 0x10000 + ((u32::from(hi) - 0xD800) << 10) + (u32::from(unit) - 0xDC00);
                    out.push(char::from_u32(cp).unwrap_or(REPLACEMENT));
                    continue;
                }
                // Sustituto alto sin pareja: se emite error y la unidad se procesa de nuevo.
                out.push(REPLACEMENT);
            }
            match unit {
                0xD800..=0xDBFF => self.lead_surrogate = Some(unit),
                0xDC00..=0xDFFF => out.push(REPLACEMENT),
                _ => out.push(char::from_u32(u32::from(unit)).unwrap_or(REPLACEMENT)),
            }
        }
        if last && (self.lead_byte.is_some() || self.lead_surrogate.is_some()) {
            self.lead_byte = None;
            self.lead_surrogate = None;
            out.push(REPLACEMENT);
        }
    }
}

fn single_byte(table: &[u16; 128], mut bytes: &[u8], out: &mut String) {
    out.reserve(bytes.len());
    while !bytes.is_empty() {
        let ascii = bytes.iter().position(|&b| b >= 0x80).unwrap_or(bytes.len());
        if ascii > 0 {
            // Un tramo ASCII es UTF-8 valido.
            out.push_str(std::str::from_utf8(&bytes[..ascii]).unwrap_or_default());
            bytes = &bytes[ascii..];
            continue;
        }
        let cp = table[usize::from(bytes[0] - 0x80)];
        out.push(if cp == 0 { REPLACEMENT } else { char::from_u32(u32::from(cp)).unwrap_or(REPLACEMENT) });
        bytes = &bytes[1..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_all(enc: Encoding, bytes: &[u8]) -> String {
        let mut out = String::new();
        Decoder::new(enc).decode(bytes, true, &mut out);
        out
    }

    fn decode_split(enc: Encoding, bytes: &[u8], at: &[usize]) -> String {
        let mut out = String::new();
        let mut d = Decoder::new(enc);
        let mut prev = 0;
        for &i in at {
            d.decode(&bytes[prev..i], false, &mut out);
            prev = i;
        }
        d.decode(&bytes[prev..], true, &mut out);
        out
    }

    #[test]
    fn labels() {
        assert_eq!(Encoding::for_label(b"utf-8"), Some(Encoding::Utf8));
        assert_eq!(Encoding::for_label(b"  UTF8\t"), Some(Encoding::Utf8));
        assert_eq!(Encoding::for_label(b"latin1"), Some(Encoding::Windows1252));
        assert_eq!(Encoding::for_label(b"ISO-8859-1"), Some(Encoding::Windows1252));
        assert_eq!(Encoding::for_label(b"ascii"), Some(Encoding::Windows1252));
        assert_eq!(Encoding::for_label(b"iso-8859-8-i"), Some(Encoding::Iso8859_8I));
        assert_eq!(Encoding::for_label(b"utf-16"), Some(Encoding::Utf16Le));
        assert_eq!(Encoding::for_label(b"iso-2022-kr"), Some(Encoding::Replacement));
        assert_eq!(Encoding::for_label(b"koi8-ru"), Some(Encoding::Koi8U));
        assert_eq!(Encoding::for_label(b"shift_jis"), None);
        assert_eq!(Encoding::for_label(b"gbk"), None);
        assert_eq!(Encoding::for_label(b"utf-7"), None);
        assert_eq!(Encoding::for_label(b""), None);
        assert_eq!(Encoding::for_label(b"   "), None);
        assert_eq!(Encoding::for_label(&[b'a'; 1000]), None);
        assert_eq!(Encoding::for_label("utf-8\u{e9}".as_bytes()), None);
        assert_eq!(Encoding::Windows1252.name(), "windows-1252");
        // La tabla esta ordenada (requisito de la busqueda binaria).
        assert!(tables::LABELS.windows(2).all(|w| w[0].0 < w[1].0));
        for (l, e) in tables::LABELS {
            assert_eq!(Encoding::for_label(l.as_bytes()), Some(*e));
        }
    }

    #[test]
    fn bom() {
        assert_eq!(sniff_bom(b"\xEF\xBB\xBFx"), Some((Encoding::Utf8, 3)));
        assert_eq!(sniff_bom(b"\xFE\xFF"), Some((Encoding::Utf16Be, 2)));
        assert_eq!(sniff_bom(b"\xFF\xFE\x00"), Some((Encoding::Utf16Le, 2)));
        assert_eq!(sniff_bom(b"\xEF\xBB"), None);
        assert_eq!(sniff_bom(b""), None);
    }

    #[test]
    fn prescan_meta() {
        assert_eq!(prescan(b"<meta charset=utf-8>"), Some(Encoding::Utf8));
        assert_eq!(prescan(b"<META CHARSET='ISO-8859-2'>"), Some(Encoding::Iso8859_2));
        assert_eq!(prescan(b"<meta charset=\"koi8-r\">"), Some(Encoding::Koi8R));
        assert_eq!(prescan(b"<meta/charset=latin1>"), Some(Encoding::Windows1252));
        assert_eq!(
            prescan(b"<meta http-equiv=\"Content-Type\" content=\"text/html; charset=windows-1251\">"),
            Some(Encoding::Windows1251)
        );
        assert_eq!(
            prescan(b"<meta content='text/html; charset=\"iso-8859-7\"' http-equiv=content-type>"),
            Some(Encoding::Iso8859_7)
        );
        // content sin http-equiv no cuenta.
        assert_eq!(prescan(b"<meta content=\"text/html; charset=koi8-r\">"), None);
        // Comentarios y otras etiquetas se saltan.
        assert_eq!(prescan(b"<!-- <meta charset=koi8-r> --><meta charset=utf-8>"), Some(Encoding::Utf8));
        assert_eq!(prescan(b"<!--><meta charset=koi8-r>"), Some(Encoding::Koi8R));
        assert_eq!(
            prescan(b"<div title='<meta charset=koi8-r>'><meta charset=iso-8859-5>"),
            Some(Encoding::Iso8859_5)
        );
        assert_eq!(prescan(b"<!doctype html><?x <meta charset=koi8-r>?><meta charset=utf8>"), Some(Encoding::Utf8));
        assert_eq!(prescan(b"<!doctype html><title>x</title><meta charset=utf8>"), Some(Encoding::Utf8));
        // Correcciones del estandar.
        assert_eq!(prescan(b"<meta charset=utf-16le>"), Some(Encoding::Utf8));
        assert_eq!(prescan(b"<meta charset=x-user-defined>"), Some(Encoding::Windows1252));
        // Etiqueta desconocida: fallo, y el content posterior se ignora.
        assert_eq!(
            prescan(b"<meta charset=bogus content='text/html;charset=koi8-r' http-equiv=content-type>"),
            None
        );
        // Atributo duplicado: gana el primero.
        assert_eq!(prescan(b"<meta charset=koi8-r charset=utf-8>"), Some(Encoding::Koi8R));
        // Entrada truncada.
        assert_eq!(prescan(b"<meta charset=\"utf-8"), None);
        assert_eq!(prescan(b"<!-- <meta charset=utf-8>"), None);
        assert_eq!(prescan(b""), None);
        assert_eq!(prescan(b"<"), None);
        // El limite de 1024 lo aplica quien llama.
        let mut long = vec![b' '; 2000];
        long.extend_from_slice(b"<meta charset=koi8-r>");
        assert_eq!(prescan(&long[..1024]), None);
        assert_eq!(prescan(&long), Some(Encoding::Koi8R));
    }

    #[test]
    fn prescan_hostile_is_linear() {
        let input: Vec<u8> = b"<meta content=charsetcharsetcharset".repeat(30_000);
        let t = std::time::Instant::now();
        let _ = prescan(&input);
        let junk = b"<a <b <!x <meta a=b ".repeat(50_000);
        let _ = prescan(&junk);
        assert!(t.elapsed().as_secs() < 5);
    }

    #[test]
    fn utf8_split_everywhere() {
        let text = "a\u{e9}\u{20ac}\u{1F600}z \u{ff}";
        let mut bytes = text.as_bytes().to_vec();
        bytes.extend_from_slice(b"\xE2\x82\xF0\x9F\x98\xED\xA0\x80\xC0\xAF\x80");
        bytes.extend_from_slice("fin\u{1F600}".as_bytes());
        let whole = decode_all(Encoding::Utf8, &bytes);
        for i in 0..=bytes.len() {
            assert_eq!(decode_split(Encoding::Utf8, &bytes, &[i]), whole, "corte en {i}");
            for j in i..=bytes.len() {
                assert_eq!(decode_split(Encoding::Utf8, &bytes, &[i, j]), whole);
            }
        }
        // Byte a byte.
        let every: Vec<usize> = (1..bytes.len()).collect();
        assert_eq!(decode_split(Encoding::Utf8, &bytes, &every), whole);
    }

    #[test]
    fn utf8_replacement_counts() {
        let r = |b: &[u8]| decode_all(Encoding::Utf8, b).chars().filter(|&c| c == REPLACEMENT).count();
        assert_eq!(r(b"\x80"), 1);
        assert_eq!(r(b"\xE2\x82"), 1);
        assert_eq!(r(b"\xE2\x82A"), 1);
        assert_eq!(r(b"\xF0\x9F\x98"), 1);
        assert_eq!(r(b"\xED\xA0\x80"), 3);
        assert_eq!(r(b"\xC0\xAF"), 2);
        assert_eq!(r(b"\xF4\x90\x80\x80"), 4);
        assert_eq!(r(b"\xE0\x80"), 2);
        assert_eq!(r(b"\xFF\xFE"), 2);
        assert_eq!(decode_all(Encoding::Utf8, b"\xE2\x82A"), "\u{FFFD}A");
        // Secuencia incompleta al final de un trozo no final: se guarda.
        let mut out = String::new();
        let mut d = Decoder::new(Encoding::Utf8);
        d.decode(b"\xE2", false, &mut out);
        assert_eq!(out, "");
        d.decode(b"", false, &mut out);
        d.decode(b"\x82", false, &mut out);
        d.decode(b"\xAC", true, &mut out);
        assert_eq!(out, "\u{20AC}");
        let mut out = String::new();
        let mut d = Decoder::new(Encoding::Utf8);
        d.decode(b"\xE2\x82", false, &mut out);
        d.decode(b"", true, &mut out);
        assert_eq!(out, "\u{FFFD}");
    }

    #[test]
    fn utf16() {
        let s = "a\u{e9}\u{1F600}z";
        let le: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be: Vec<u8> = s.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for i in 0..=le.len() {
            assert_eq!(decode_split(Encoding::Utf16Le, &le, &[i]), s);
            assert_eq!(decode_split(Encoding::Utf16Be, &be, &[i]), s);
        }
        let every: Vec<usize> = (1..le.len()).collect();
        assert_eq!(decode_split(Encoding::Utf16Le, &le, &every), s);
        // Sustitutos sin pareja.
        assert_eq!(decode_all(Encoding::Utf16Le, b"\x00\xD8A\x00"), "\u{FFFD}A");
        assert_eq!(decode_all(Encoding::Utf16Le, b"\x00\xDCA\x00"), "\u{FFFD}A");
        assert_eq!(decode_all(Encoding::Utf16Le, b"\x00\xD8\x00\xD8\x00\xDC"), "\u{FFFD}\u{10000}");
        assert_eq!(decode_all(Encoding::Utf16Le, b"\x00\xD8"), "\u{FFFD}");
        assert_eq!(decode_all(Encoding::Utf16Le, b"A\x00B"), "A\u{FFFD}");
        assert_eq!(decode_split(Encoding::Utf16Be, b"\xD8\x00\xDC\x00", &[1, 2, 3]), "\u{10000}");
    }

    #[test]
    fn single_byte_encodings() {
        assert_eq!(decode_all(Encoding::Windows1252, b"\x80"), "\u{20AC}");
        assert_eq!(decode_all(Encoding::Windows1252, b"a\xE9b\x81"), "a\u{e9}b\u{81}");
        assert_eq!(decode_all(Encoding::Iso8859_5, b"\xB0"), "\u{410}");
        assert_eq!(decode_all(Encoding::Koi8R, b"\xC1"), "\u{430}");
        assert_eq!(decode_all(Encoding::Iso8859_8I, b"\xE0"), "\u{5D0}");
        // Byte sin asignar.
        assert_eq!(decode_all(Encoding::Windows874, b"\xDB"), "\u{FFFD}");
        assert_eq!(decode_all(Encoding::XUserDefined, b"a\x80\xFF"), "a\u{F780}\u{F7FF}");
        let mut out = String::new();
        let mut d = Decoder::new(Encoding::Replacement);
        d.decode(b"", false, &mut out);
        d.decode(b"abc", false, &mut out);
        d.decode(b"def", true, &mut out);
        assert_eq!(out, "\u{FFFD}");
        // Todas las tablas cubren los 256 bytes sin fallar.
        let all: Vec<u8> = (0..=255).collect();
        for (_, e) in tables::LABELS {
            let _ = decode_all(*e, &all);
        }
    }
}
