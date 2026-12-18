//! Decodificadores del Encoding Standard, incrementales: el resultado no depende de como se
//! trocee la entrada. Cada error es un U+FFFD (modo `replacement`) o detiene la decodificacion
//! (modo `fatal`).

use crate::index::{self, Index};
use crate::{Encoding, sniff_bom};

const REPLACEMENT: char = '\u{FFFD}';

/// La entrada no es valida en la codificacion (modo `fatal`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DecodeError;

/// Que hacer con una marca de orden de bytes al principio.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bom {
    /// Se decodifica como cualquier otro caracter.
    Keep,
    /// Se quita el U+FEFF inicial si la codificacion es UTF-8 o UTF-16 (`TextDecoder` sin
    /// `ignoreBOM`, "UTF-8 decode").
    Strip,
    /// Una marca de UTF-8 o UTF-16 manda sobre la codificacion dada y se quita ("decode").
    Sniff,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Iso {
    Ascii,
    Roman,
    Katakana,
    Lead,
    Trail,
    EscStart,
    Esc,
}

/// Resultado de un paso de los decodificadores de varios bytes.
enum Step {
    Continue,
    Cp(u32),
    Two(u32, u32),
    Error,
    Finished,
}

/// Decodificador incremental.
#[derive(Clone, Debug)]
pub struct Decoder {
    encoding: Encoding,
    fatal: bool,
    bom: Bom,
    /// `Bom::Sniff`: bytes iniciales retenidos hasta poder decidir (como mucho 2).
    sniff: Option<([u8; 3], usize)>,
    /// `Bom::Strip`: aun no ha salido ningun caracter.
    strip_pending: bool,
    /// Bytes de una secuencia UTF-8 incompleta (como mucho 3).
    pending: [u8; 4],
    pending_len: usize,
    /// UTF-16: byte inicial pendiente de una unidad de codigo.
    lead_byte: Option<u8>,
    /// UTF-16: sustituto alto pendiente de su pareja.
    lead_surrogate: Option<u16>,
    /// `replacement`: ya se emitio el U+FFFD.
    done: bool,
    /// Varios bytes: primer, segundo y tercer byte pendientes (gb18030 usa los tres).
    m: [u8; 3],
    jis0212: bool,
    iso: Iso,
    iso_out: Iso,
    iso_lead: u8,
    iso_output: bool,
    /// Bytes devueltos a la entrada por el decodificador ("restore"), en orden.
    back: [u8; 8],
    back_len: usize,
}

impl Decoder {
    /// Decodificador en modo `replacement` que no trata la marca de orden de bytes.
    pub fn new(encoding: Encoding) -> Decoder {
        Decoder::with_options(encoding, false, Bom::Keep)
    }

    /// Decodificador con modo de error (`fatal`) y tratamiento de la marca de orden de bytes.
    pub fn with_options(encoding: Encoding, fatal: bool, bom: Bom) -> Decoder {
        Decoder {
            encoding,
            fatal,
            bom,
            sniff: (bom == Bom::Sniff).then_some(([0; 3], 0)),
            strip_pending: bom == Bom::Strip && matches!(encoding, Encoding::Utf8 | Encoding::Utf16Le | Encoding::Utf16Be),
            pending: [0; 4],
            pending_len: 0,
            lead_byte: None,
            lead_surrogate: None,
            done: false,
            m: [0; 3],
            jis0212: false,
            iso: Iso::Ascii,
            iso_out: Iso::Ascii,
            iso_lead: 0,
            iso_output: false,
            back: [0; 8],
            back_len: 0,
        }
    }

    /// Codificacion en uso (con `Bom::Sniff`, la de la marca en cuanto se ha visto).
    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// Vuelve al estado inicial, con las mismas opciones.
    pub fn reset(&mut self) {
        *self = Decoder::with_options(self.encoding, self.fatal, self.bom);
    }

    /// Decodifica `bytes` y anade el texto a `out`. Con `last` se vacia lo pendiente. En modo
    /// `fatal` se detiene en el primer error (lo ya anadido a `out` queda); usar [`Decoder::try_decode`].
    pub fn decode(&mut self, bytes: &[u8], last: bool, out: &mut String) {
        let _ = self.try_decode(bytes, last, out);
    }

    /// Como [`Decoder::decode`], pero dice si hubo un error en modo `fatal`. Tras un error el
    /// decodificador vuelve a su estado inicial.
    pub fn try_decode(&mut self, bytes: &[u8], last: bool, out: &mut String) -> Result<(), DecodeError> {
        let start = out.len();
        let r = self.sniff_then_decode(bytes, last, out);
        if r.is_err() {
            self.reset();
            return r;
        }
        if self.strip_pending && out.len() > start {
            self.strip_pending = false;
            if out[start..].starts_with('\u{FEFF}') {
                out.replace_range(start..start + 3, "");
            }
        }
        if last {
            // Un documento nuevo puede empezar con otra marca.
            let (enc, fatal, bom) = (self.encoding, self.fatal, self.bom);
            if bom != Bom::Keep {
                *self = Decoder::with_options(enc, fatal, bom);
            }
        }
        Ok(())
    }

    fn sniff_then_decode(&mut self, bytes: &[u8], last: bool, out: &mut String) -> Result<(), DecodeError> {
        let Some((mut buf, mut len)) = self.sniff else {
            return self.run(bytes, last, out);
        };
        let take = (3 - len).min(bytes.len());
        buf[len..len + take].copy_from_slice(&bytes[..take]);
        len += take;
        let decided = sniff_bom(&buf[..len]);
        if decided.is_none() && len < 3 && !last {
            // Puede ser el principio de una marca: se espera.
            let could_be = [&b"\xEF\xBB\xBF"[..], b"\xFE\xFF", b"\xFF\xFE"].iter().any(|m| m.starts_with(&buf[..len]));
            if could_be {
                self.sniff = Some((buf, len));
                return Ok(());
            }
        }
        self.sniff = None;
        let skip = match decided {
            Some((e, n)) => {
                self.encoding = e;
                n
            }
            None => 0,
        };
        // Lo retenido de llamadas anteriores va delante de `bytes`.
        let held = len - take;
        if skip >= held {
            self.run(&bytes[skip - held..], last, out)
        } else {
            self.run(&buf[skip..held], false, out)?;
            self.run(bytes, last, out)
        }
    }

    fn run(&mut self, bytes: &[u8], last: bool, out: &mut String) -> Result<(), DecodeError> {
        match self.encoding {
            Encoding::Utf8 => self.utf8(bytes, last, out),
            Encoding::Utf16Le => self.utf16(bytes, last, out, false),
            Encoding::Utf16Be => self.utf16(bytes, last, out, true),
            Encoding::Replacement => {
                if !self.done && !bytes.is_empty() {
                    self.done = true;
                    return self.error(out);
                }
                Ok(())
            }
            Encoding::XUserDefined => {
                out.reserve(bytes.len());
                for &b in bytes {
                    out.push(if b < 0x80 { char::from(b) } else { char::from_u32(0xF780 + u32::from(b) - 0x80).unwrap_or(REPLACEMENT) });
                }
                Ok(())
            }
            Encoding::Gbk | Encoding::Gb18030 | Encoding::Big5 | Encoding::EucJp | Encoding::Iso2022Jp | Encoding::ShiftJis | Encoding::EucKr => {
                self.multibyte(bytes, last, out)
            }
            e => match e.single_byte_table() {
                Some(table) => self.single_byte(table, bytes, out),
                None => Ok(()),
            },
        }
    }

    fn error(&mut self, out: &mut String) -> Result<(), DecodeError> {
        if self.fatal {
            return Err(DecodeError);
        }
        out.push(REPLACEMENT);
        Ok(())
    }

    fn utf8(&mut self, mut bytes: &[u8], last: bool, out: &mut String) -> Result<(), DecodeError> {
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
                            self.error(out)?;
                            v + n
                        }
                        None if v > 0 => v,
                        None => {
                            // Toda la entrada disponible sigue siendo una secuencia incompleta.
                            if last {
                                self.error(out)?;
                            } else {
                                self.pending[..t.len()].copy_from_slice(t);
                                self.pending_len = t.len();
                            }
                            return Ok(());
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
                            self.error(out)?;
                            bytes = &bytes[v + n..];
                        }
                        None => {
                            let tail = &bytes[v..];
                            if last {
                                self.error(out)?;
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
            self.error(out)?;
        }
        Ok(())
    }

    fn utf16(&mut self, bytes: &[u8], last: bool, out: &mut String, be: bool) -> Result<(), DecodeError> {
        out.reserve(bytes.len() / 2);
        for &b in bytes {
            let Some(lead) = self.lead_byte.take() else {
                self.lead_byte = Some(b);
                continue;
            };
            let unit = if be { u16::from_be_bytes([lead, b]) } else { u16::from_le_bytes([lead, b]) };
            if let Some(hi) = self.lead_surrogate.take() {
                if (0xDC00..=0xDFFF).contains(&unit) {
                    let cp = 0x10000 + ((u32::from(hi) - 0xD800) << 10) + (u32::from(unit) - 0xDC00);
                    out.push(char::from_u32(cp).unwrap_or(REPLACEMENT));
                    continue;
                }
                // Sustituto alto sin pareja: se emite error y la unidad se procesa de nuevo.
                self.error(out)?;
            }
            match unit {
                0xD800..=0xDBFF => self.lead_surrogate = Some(unit),
                0xDC00..=0xDFFF => self.error(out)?,
                _ => out.push(char::from_u32(u32::from(unit)).unwrap_or(REPLACEMENT)),
            }
        }
        if last && (self.lead_byte.is_some() || self.lead_surrogate.is_some()) {
            self.lead_byte = None;
            self.lead_surrogate = None;
            self.error(out)?;
        }
        Ok(())
    }

    fn single_byte(&mut self, table: &[u16; 128], mut bytes: &[u8], out: &mut String) -> Result<(), DecodeError> {
        out.reserve(bytes.len());
        while !bytes.is_empty() {
            let ascii = bytes.iter().position(|&b| b >= 0x80).unwrap_or(bytes.len());
            if ascii > 0 {
                // Un tramo ASCII es UTF-8 valido.
                out.push_str(std::str::from_utf8(&bytes[..ascii]).unwrap_or_default());
                bytes = &bytes[ascii..];
                continue;
            }
            match table[usize::from(bytes[0] - 0x80)] {
                0 => self.error(out)?,
                cp => out.push(char::from_u32(u32::from(cp)).unwrap_or(REPLACEMENT)),
            }
            bytes = &bytes[1..];
        }
        Ok(())
    }

    // ---------------------------------------------------------------------------------------
    // Codificaciones de varios bytes
    // ---------------------------------------------------------------------------------------

    /// Devuelve `bytes` a la entrada, delante de lo que quede por devolver.
    fn restore(&mut self, bytes: &[u8]) {
        let n = bytes.len();
        if self.back_len + n > self.back.len() {
            // No puede pasar: como mucho se devuelven tres bytes por cada uno que se lee.
            return;
        }
        self.back.copy_within(0..self.back_len, n);
        self.back[..n].copy_from_slice(bytes);
        self.back_len += n;
    }

    fn pop_back(&mut self) -> Option<u8> {
        if self.back_len == 0 {
            return None;
        }
        let b = self.back[0];
        self.back.copy_within(1..self.back_len, 0);
        self.back_len -= 1;
        Some(b)
    }

    /// Sin nada pendiente, un byte ASCII de la entrada es su propio caracter.
    fn ascii_passthrough(&self) -> bool {
        self.back_len == 0
            && match self.encoding {
                Encoding::Iso2022Jp => self.iso == Iso::Ascii,
                _ => self.m == [0; 3],
            }
    }

    fn multibyte(&mut self, bytes: &[u8], last: bool, out: &mut String) -> Result<(), DecodeError> {
        out.reserve(bytes.len());
        let mut i = 0;
        loop {
            if self.ascii_passthrough() {
                let iso = self.encoding == Encoding::Iso2022Jp;
                let n = bytes[i..].iter().position(|&b| b >= 0x80 || (iso && matches!(b, 0x0E | 0x0F | 0x1B))).unwrap_or(bytes.len() - i);
                if n > 0 {
                    out.push_str(std::str::from_utf8(&bytes[i..i + n]).unwrap_or_default());
                    i += n;
                    if iso {
                        self.iso_output = false;
                    }
                }
            }
            let b = if let Some(b) = self.pop_back() {
                Some(b)
            } else if i < bytes.len() {
                i += 1;
                Some(bytes[i - 1])
            } else if last {
                None
            } else {
                return Ok(());
            };
            let step = match self.encoding {
                Encoding::Gbk | Encoding::Gb18030 => self.gb18030(b),
                Encoding::Big5 => self.big5(b),
                Encoding::EucJp => self.euc_jp(b),
                Encoding::Iso2022Jp => self.iso_2022_jp(b),
                Encoding::ShiftJis => self.shift_jis(b),
                _ => self.euc_kr(b),
            };
            match step {
                Step::Continue => {}
                Step::Cp(c) => out.push(char::from_u32(c).unwrap_or(REPLACEMENT)),
                Step::Two(a, c) => {
                    out.push(char::from_u32(a).unwrap_or(REPLACEMENT));
                    out.push(char::from_u32(c).unwrap_or(REPLACEMENT));
                }
                Step::Error => self.error(out)?,
                Step::Finished => return Ok(()),
            }
        }
    }

    /// Final de la entrada con un byte inicial pendiente.
    fn eof_lead(&mut self) -> Step {
        if self.m[0] != 0 {
            self.m[0] = 0;
            return Step::Error;
        }
        Step::Finished
    }

    fn gb18030(&mut self, byte: Option<u8>) -> Step {
        let [first, second, third] = self.m;
        let Some(b) = byte else {
            if self.m == [0; 3] {
                return Step::Finished;
            }
            self.m = [0; 3];
            return Step::Error;
        };
        if third != 0 {
            self.m = [0; 3];
            if !(0x30..=0x39).contains(&b) {
                self.restore(&[second, third, b]);
                return Step::Error;
            }
            let pointer =
                (u32::from(first) - 0x81) * (10 * 126 * 10) + (u32::from(second) - 0x30) * (10 * 126) + (u32::from(third) - 0x81) * 10 + u32::from(b) - 0x30;
            return match index::gb18030_ranges_code_point(pointer) {
                Some(c) => Step::Cp(c),
                None => Step::Error,
            };
        }
        if second != 0 {
            if (0x81..=0xFE).contains(&b) {
                self.m[2] = b;
                return Step::Continue;
            }
            self.m = [0; 3];
            self.restore(&[second, b]);
            return Step::Error;
        }
        if first != 0 {
            if (0x30..=0x39).contains(&b) {
                self.m[1] = b;
                return Step::Continue;
            }
            self.m[0] = 0;
            let offset = if b < 0x7F { 0x40 } else { 0x41 };
            let pointer = (matches!(b, 0x40..=0x7E | 0x80..=0xFE)).then(|| (u32::from(first) - 0x81) * 190 + (u32::from(b) - offset));
            if let Some(c) = pointer.and_then(|p| index::code_point(Index::Gb18030, p)) {
                return Step::Cp(c);
            }
            if b < 0x80 {
                self.restore(&[b]);
            }
            return Step::Error;
        }
        match b {
            0x00..=0x7F => Step::Cp(u32::from(b)),
            0x80 => Step::Cp(0x20AC),
            0x81..=0xFE => {
                self.m[0] = b;
                Step::Continue
            }
            _ => Step::Error,
        }
    }

    fn big5(&mut self, byte: Option<u8>) -> Step {
        let Some(b) = byte else { return self.eof_lead() };
        let lead = self.m[0];
        if lead != 0 {
            self.m[0] = 0;
            let offset = if b < 0x7F { 0x40 } else { 0x62 };
            let pointer = (matches!(b, 0x40..=0x7E | 0xA1..=0xFE)).then(|| (u32::from(lead) - 0x81) * 157 + (u32::from(b) - offset));
            match pointer {
                Some(1133) => return Step::Two(0x00CA, 0x0304),
                Some(1135) => return Step::Two(0x00CA, 0x030C),
                Some(1164) => return Step::Two(0x00EA, 0x0304),
                Some(1166) => return Step::Two(0x00EA, 0x030C),
                _ => {}
            }
            if let Some(c) = pointer.and_then(|p| index::code_point(Index::Big5, p)) {
                return Step::Cp(c);
            }
            if b < 0x80 {
                self.restore(&[b]);
            }
            return Step::Error;
        }
        match b {
            0x00..=0x7F => Step::Cp(u32::from(b)),
            0x81..=0xFE => {
                self.m[0] = b;
                Step::Continue
            }
            _ => Step::Error,
        }
    }

    fn euc_jp(&mut self, byte: Option<u8>) -> Step {
        let Some(b) = byte else {
            self.jis0212 = false;
            return self.eof_lead();
        };
        let lead = self.m[0];
        if lead == 0x8E && (0xA1..=0xDF).contains(&b) {
            self.m[0] = 0;
            return Step::Cp(0xFF61 - 0xA1 + u32::from(b));
        }
        if lead == 0x8F && (0xA1..=0xFE).contains(&b) {
            self.jis0212 = true;
            self.m[0] = b;
            return Step::Continue;
        }
        if lead != 0 {
            self.m[0] = 0;
            let mut cp = None;
            if (0xA1..=0xFE).contains(&lead) && (0xA1..=0xFE).contains(&b) {
                let pointer = (u32::from(lead) - 0xA1) * 94 + u32::from(b) - 0xA1;
                cp = index::code_point(if self.jis0212 { Index::Jis0212 } else { Index::Jis0208 }, pointer);
            }
            self.jis0212 = false;
            if let Some(c) = cp {
                return Step::Cp(c);
            }
            if b < 0x80 {
                self.restore(&[b]);
            }
            return Step::Error;
        }
        match b {
            0x00..=0x7F => Step::Cp(u32::from(b)),
            0x8E | 0x8F | 0xA1..=0xFE => {
                self.m[0] = b;
                Step::Continue
            }
            _ => Step::Error,
        }
    }

    fn shift_jis(&mut self, byte: Option<u8>) -> Step {
        let Some(b) = byte else { return self.eof_lead() };
        let lead = self.m[0];
        if lead != 0 {
            self.m[0] = 0;
            let offset = if b < 0x7F { 0x40 } else { 0x41 };
            let lead_offset = if lead < 0xA0 { 0x81 } else { 0xC1 };
            let pointer = (matches!(b, 0x40..=0x7E | 0x80..=0xFC)).then(|| (u32::from(lead) - lead_offset) * 188 + u32::from(b) - offset);
            if let Some(p) = pointer.filter(|p| (8836..=10715).contains(p)) {
                return Step::Cp(0xE000 - 8836 + p);
            }
            if let Some(c) = pointer.and_then(|p| index::code_point(Index::Jis0208, p)) {
                return Step::Cp(c);
            }
            if b < 0x80 {
                self.restore(&[b]);
            }
            return Step::Error;
        }
        match b {
            0x00..=0x80 => Step::Cp(u32::from(b)),
            0xA1..=0xDF => Step::Cp(0xFF61 - 0xA1 + u32::from(b)),
            0x81..=0x9F | 0xE0..=0xFC => {
                self.m[0] = b;
                Step::Continue
            }
            _ => Step::Error,
        }
    }

    fn euc_kr(&mut self, byte: Option<u8>) -> Step {
        let Some(b) = byte else { return self.eof_lead() };
        let lead = self.m[0];
        if lead != 0 {
            self.m[0] = 0;
            let pointer = (0x41..=0xFE).contains(&b).then(|| (u32::from(lead) - 0x81) * 190 + (u32::from(b) - 0x41));
            if let Some(c) = pointer.and_then(|p| index::code_point(Index::EucKr, p)) {
                return Step::Cp(c);
            }
            if b < 0x80 {
                self.restore(&[b]);
            }
            return Step::Error;
        }
        match b {
            0x00..=0x7F => Step::Cp(u32::from(b)),
            0x81..=0xFE => {
                self.m[0] = b;
                Step::Continue
            }
            _ => Step::Error,
        }
    }

    fn iso_2022_jp(&mut self, byte: Option<u8>) -> Step {
        let plain = |b: u8| b <= 0x7F && !matches!(b, 0x0E | 0x0F | 0x1B);
        match self.iso {
            Iso::Ascii | Iso::Roman | Iso::Katakana | Iso::Lead => {
                let Some(b) = byte else { return Step::Finished };
                if b == 0x1B {
                    self.iso = Iso::EscStart;
                    return Step::Continue;
                }
                self.iso_output = false;
                match self.iso {
                    Iso::Ascii if plain(b) => Step::Cp(u32::from(b)),
                    Iso::Roman if b == 0x5C => Step::Cp(0xA5),
                    Iso::Roman if b == 0x7E => Step::Cp(0x203E),
                    Iso::Roman if plain(b) => Step::Cp(u32::from(b)),
                    Iso::Katakana if (0x21..=0x5F).contains(&b) => Step::Cp(0xFF61 - 0x21 + u32::from(b)),
                    Iso::Lead if (0x21..=0x7E).contains(&b) => {
                        self.iso_lead = b;
                        self.iso = Iso::Trail;
                        Step::Continue
                    }
                    _ => Step::Error,
                }
            }
            Iso::Trail => match byte {
                Some(0x1B) => {
                    self.iso = Iso::EscStart;
                    Step::Error
                }
                Some(b @ 0x21..=0x7E) => {
                    self.iso = Iso::Lead;
                    let pointer = (u32::from(self.iso_lead) - 0x21) * 94 + u32::from(b) - 0x21;
                    match index::code_point(Index::Jis0208, pointer) {
                        Some(c) => Step::Cp(c),
                        None => Step::Error,
                    }
                }
                _ => {
                    self.iso = Iso::Lead;
                    Step::Error
                }
            },
            Iso::EscStart => {
                if let Some(b @ (0x24 | 0x28)) = byte {
                    self.iso_lead = b;
                    self.iso = Iso::Esc;
                    return Step::Continue;
                }
                if let Some(b) = byte {
                    self.restore(&[b]);
                }
                self.iso_output = false;
                self.iso = self.iso_out;
                Step::Error
            }
            Iso::Esc => {
                let lead = std::mem::take(&mut self.iso_lead);
                let state = match (lead, byte) {
                    (0x28, Some(0x42)) => Some(Iso::Ascii),
                    (0x28, Some(0x4A)) => Some(Iso::Roman),
                    (0x28, Some(0x49)) => Some(Iso::Katakana),
                    (0x24, Some(0x40 | 0x42)) => Some(Iso::Lead),
                    _ => None,
                };
                if let Some(s) = state {
                    self.iso = s;
                    self.iso_out = s;
                    let output = std::mem::replace(&mut self.iso_output, true);
                    return if output { Step::Error } else { Step::Continue };
                }
                match byte {
                    Some(b) => self.restore(&[lead, b]),
                    None => self.restore(&[lead]),
                }
                self.iso_output = false;
                self.iso = self.iso_out;
                Step::Error
            }
        }
    }
}

/// "Decode": una marca de orden de bytes manda sobre `fallback` y se quita. Modo `replacement`.
/// Devuelve el texto y la codificacion usada.
pub fn decode_bytes(bytes: &[u8], fallback: Encoding) -> (String, Encoding) {
    let (enc, skip) = sniff_bom(bytes).unwrap_or((fallback, 0));
    let mut out = String::with_capacity(bytes.len());
    Decoder::new(enc).decode(&bytes[skip..], true, &mut out);
    (out, enc)
}

/// Decodifica todo `bytes` sin tratar la marca de orden de bytes ("UTF-8 decode without BOM" y
/// sus equivalentes). Modo `replacement`.
pub fn decode_without_bom(bytes: &[u8], encoding: Encoding) -> String {
    let mut out = String::with_capacity(bytes.len());
    Decoder::new(encoding).decode(bytes, true, &mut out);
    out
}

#[cfg(test)]
mod tests;
