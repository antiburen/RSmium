//! Lectura de streams de contenido (ISO 32000-1, 7.8.2 y 8.9.7): operandos seguidos de su
//! operador, e imagenes en linea `BI ... ID datos EI`.
//!
//! Un operando que no se entiende se salta y la lectura sigue, como en los lectores reales. Los
//! operandos acumulados se acotan a [`MAX_OPERANDS`] (se quedan los ultimos).

use crate::Error;
use crate::document::Document;
use crate::lexer::{Token, is_delim, is_white};
use crate::object::{Dict, Object};
use crate::parser::Parser;

/// Operandos de un operador; el que mas usa PDF (`d`, `TJ` llevan arrays) son pocos.
pub const MAX_OPERANDS: usize = 64;
/// Pasos que cuesta cada token del contenido (medido en release: unos 100 ns un numero y 160 un
/// nombre, que se convierten en operandos).
pub const TOKEN_STEPS: u64 = 12;
/// Claves del diccionario de una imagen en linea.
pub const MAX_INLINE_KEYS: usize = 64;

/// Algo leido del contenido.
pub enum Op<'a> {
    /// Operador y sus operandos.
    Op(&'a [u8], Vec<Object>),
    /// Imagen en linea: diccionario (con las claves abreviadas ya expandidas) y datos crudos.
    InlineImage(Dict, &'a [u8]),
}

pub struct Content<'a> {
    parser: Parser<'a>,
    data: &'a [u8],
}

/// Clave abreviada de imagen en linea a su nombre completo (8.9.7, tabla 93).
fn long_key(k: &[u8]) -> &[u8] {
    match k {
        b"BPC" => b"BitsPerComponent",
        b"CS" => b"ColorSpace",
        b"D" => b"Decode",
        b"DP" => b"DecodeParms",
        b"F" => b"Filter",
        b"H" => b"Height",
        b"IM" => b"ImageMask",
        b"I" => b"Interpolate",
        b"W" => b"Width",
        b"L" => b"Length",
        k => k,
    }
}

/// Nombres abreviados de valores de imagen en linea (espacios de color y filtros).
fn long_value(o: Object) -> Object {
    let map = |n: &[u8]| -> Option<&'static [u8]> {
        Some(match n {
            b"G" => b"DeviceGray",
            b"RGB" => b"DeviceRGB",
            b"CMYK" => b"DeviceCMYK",
            b"I" => b"Indexed",
            b"AHx" => b"ASCIIHexDecode",
            b"A85" => b"ASCII85Decode",
            b"LZW" => b"LZWDecode",
            b"Fl" => b"FlateDecode",
            b"RL" => b"RunLengthDecode",
            b"CCF" => b"CCITTFaxDecode",
            b"DCT" => b"DCTDecode",
            _ => return None,
        })
    };
    match o {
        Object::Name(n) => Object::Name(map(&n).map(<[u8]>::to_vec).unwrap_or(n)),
        Object::Array(a) => Object::Array(a.into_iter().map(long_value).collect()),
        o => o,
    }
}

impl<'a> Content<'a> {
    pub fn new(data: &'a [u8], doc: &Document) -> Content<'a> {
        let mut parser = Parser::new(data, doc.limits());
        parser.set_token_steps(TOKEN_STEPS);
        Content { parser, data }
    }

    /// Siguiente operador, o `None` al final.
    pub fn next(&mut self, doc: &Document) -> Result<Option<Op<'a>>, Error> {
        let mut args: Vec<Object> = Vec::new();
        loop {
            let tok = {
                let mut b = doc.budget();
                match self.parser.peek(&mut b)? {
                    None => return Ok(None),
                    Some(Token::Keyword(k)) if !matches!(*k, b"true" | b"false" | b"null") => {
                        let k: &'a [u8] = k;
                        self.parser.next(&mut b)?;
                        Some(k)
                    }
                    // Cierres sueltos: se saltan.
                    Some(Token::ArrayClose | Token::DictClose | Token::BraceOpen | Token::BraceClose) => {
                        self.parser.next(&mut b)?;
                        continue;
                    }
                    Some(_) => None,
                }
            };
            match tok {
                Some(b"BI") => return self.inline_image(doc).map(Some),
                Some(op) => return Ok(Some(Op::Op(op, args))),
                None => {
                    let r = {
                        let mut b = doc.budget();
                        self.parser.object(&mut b)
                    };
                    match r {
                        Ok(o) => {
                            if args.len() >= MAX_OPERANDS {
                                args.remove(0);
                            }
                            args.push(o);
                        }
                        Err(Error::Limit(m)) => return Err(Error::Limit(m)),
                        // Operando roto (array sin cerrar al final...): se descarta.
                        Err(_) => {}
                    }
                }
            }
        }
    }

    fn inline_image(&mut self, doc: &Document) -> Result<Op<'a>, Error> {
        let mut dict = Dict::default();
        loop {
            let mut b = doc.budget();
            match self.parser.peek(&mut b)? {
                None => return Err(Error::Truncated(self.data.len())),
                Some(Token::Keyword(b"ID")) => {
                    self.parser.next(&mut b)?;
                    break;
                }
                Some(Token::Keyword(b"EI")) => {
                    // Imagen sin datos.
                    self.parser.next(&mut b)?;
                    return Ok(Op::InlineImage(dict, &[]));
                }
                _ => {}
            }
            let k = self.parser.object(&mut b)?;
            let v = self.parser.object(&mut b)?;
            if let Object::Name(k) = k
                && dict.len() < MAX_INLINE_KEYS
            {
                dict.insert(long_key(&k), long_value(v));
            }
        }
        // Tras `ID` va un blanco y luego los datos.
        let mut start = self.parser.pos();
        if self.data.get(start).is_some_and(|&c| is_white(c)) {
            start += 1;
        }
        let known = known_length(&dict);
        let end = match known {
            Some(n) if start + n <= self.data.len() && ei_follows(self.data, start + n) => start + n,
            _ => find_ei(self.data, start, &mut doc.budget())?,
        };
        let data = &self.data[start.min(end)..end];
        // Seguir tras `EI`.
        let mut p = end;
        while self.data.get(p).is_some_and(|&c| is_white(c)) {
            p += 1;
        }
        self.parser.seek((p + 2).min(self.data.len()));
        Ok(Op::InlineImage(dict, data))
    }
}

/// Bytes de una imagen en linea sin filtros, si se pueden calcular.
fn known_length(d: &Dict) -> Option<usize> {
    if let Some(l) = d.int("Length").filter(|&l| l >= 0) {
        return Some(l as usize);
    }
    if d.contains("Filter") {
        return None;
    }
    let w = d.int("Width")? as u64;
    let h = d.int("Height")? as u64;
    let mask = d.get("ImageMask").and_then(Object::as_bool).unwrap_or(false);
    let (bpc, n) = if mask {
        (1, 1)
    } else {
        let n = match d.get("ColorSpace") {
            Some(Object::Name(c)) => match c.as_slice() {
                b"DeviceGray" | b"CalGray" => 1,
                b"DeviceRGB" | b"CalRGB" => 3,
                b"DeviceCMYK" => 4,
                _ => return None,
            },
            Some(Object::Array(a)) if a.first().is_some_and(|f| f.is_name("Indexed")) => 1,
            _ => return None,
        };
        (d.int("BitsPerComponent")? as u64, n)
    };
    let row = (w.checked_mul(n)?.checked_mul(bpc)?).div_ceil(8);
    usize::try_from(row.checked_mul(h)?).ok()
}

/// `EI` (tras blancos) en `at`, seguido de un blanco, un delimitador o el final.
fn ei_follows(d: &[u8], mut at: usize) -> bool {
    while d.get(at).is_some_and(|&c| is_white(c)) {
        at += 1;
    }
    d.get(at..at + 2) == Some(b"EI") && d.get(at + 2).is_none_or(|&c| is_white(c) || is_delim(c))
}

/// Fin de los datos de una imagen en linea sin longitud conocida: el primer `EI` precedido de un
/// blanco, seguido de un blanco o el final, y tras el que viene texto de contenido (no binario).
fn find_ei(d: &[u8], from: usize, budget: &mut crate::Budget) -> Result<usize, Error> {
    let mut i = from;
    while i + 2 <= d.len() {
        if d[i] == b'E' && d[i + 1] == b'I' && i > from && is_white(d[i - 1]) && d.get(i + 2).is_none_or(|&c| is_white(c)) {
            let tail = &d[i + 2..(i + 2 + 32).min(d.len())];
            if tail.iter().all(|&c| is_white(c) || (0x20..0x7f).contains(&c)) {
                budget.steps(((i - from) / 64) as u64)?;
                return Ok(i - 1);
            }
        }
        i += 1;
    }
    budget.steps(((d.len() - from.min(d.len())) / 64) as u64)?;
    Ok(d.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_lengths() {
        let mut d = Dict::default();
        d.insert(b"Width", Object::Int(3));
        d.insert(b"Height", Object::Int(2));
        d.insert(b"ColorSpace", Object::Name(b"DeviceRGB".to_vec()));
        d.insert(b"BitsPerComponent", Object::Int(8));
        assert_eq!(known_length(&d), Some(18));
        d.insert(b"Filter", Object::Name(b"FlateDecode".to_vec()));
        assert_eq!(known_length(&d), None);
        let mut m = Dict::default();
        m.insert(b"Width", Object::Int(i64::MAX));
        m.insert(b"Height", Object::Int(i64::MAX));
        m.insert(b"ImageMask", Object::Bool(true));
        assert_eq!(known_length(&m), None);
    }

    #[test]
    fn finds_ei() {
        let mut b = crate::Budget::new(&crate::Limits::default(), 1 << 20);
        let d = b"\x00EI\x01 EI Q";
        assert_eq!(find_ei(d, 0, &mut b), Ok(4));
        assert_eq!(find_ei(b"abc", 0, &mut b), Ok(3));
        assert!(ei_follows(b"xx EI ", 2));
        assert!(!ei_follows(b"xx EIx", 2));
    }
}
