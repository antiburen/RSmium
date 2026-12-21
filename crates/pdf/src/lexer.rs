//! Analizador lexico de PDF (ISO 32000-1, 7.2 y 7.3): el mismo para el cuerpo del archivo y
//! para los streams de contenido.
//!
//! Es tolerante como los lectores reales: un caracter suelto que no forma token se entrega como
//! palabra clave de un byte para que el nivel de arriba decida. Nunca entra en recursion; las
//! cadenas y los nombres se cortan en `Limits::max_token_bytes`.

use crate::{Error, Limits};

/// Un token. Las palabras clave apuntan al buffer; cadenas y nombres van ya decodificados.
#[derive(Clone, Debug, PartialEq)]
pub enum Token<'a> {
    Int(i64),
    Real(f64),
    /// Cadena literal `( )` o hexadecimal `< >`, con los escapes resueltos.
    Str(Vec<u8>),
    /// Nombre sin la barra y con las secuencias `#xx` resueltas.
    Name(Vec<u8>),
    /// Cualquier otra secuencia de caracteres regulares: `obj`, `R`, `true`, operadores...
    Keyword(&'a [u8]),
    ArrayOpen,
    ArrayClose,
    DictOpen,
    DictClose,
    /// Llaves de las funciones PostScript (tipo 4).
    BraceOpen,
    BraceClose,
}

/// Espacio en blanco de PDF (tabla 1).
pub fn is_white(b: u8) -> bool {
    matches!(b, 0 | b'\t' | b'\n' | 0x0c | b'\r' | b' ')
}

/// Delimitadores de PDF (tabla 2).
pub fn is_delim(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

pub fn is_regular(b: u8) -> bool {
    !is_white(b) && !is_delim(b)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Lee un numero de PDF de una secuencia de caracteres regulares. `None` si no lo es.
/// Admite lo que aceptan los lectores reales: signos repetidos, `.5`, `4.` y un `-` solo (cero).
pub fn parse_number(s: &[u8]) -> Option<Token<'static>> {
    let mut i = 0;
    let mut neg = false;
    while i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        neg |= s[i] == b'-';
        i += 1;
    }
    let rest = &s[i..];
    if rest.is_empty() {
        // Solo signos: los lectores lo toman como cero.
        return if i > 0 { Some(Token::Int(0)) } else { None };
    }
    let mut int: Option<i64> = Some(0);
    let mut real = 0.0f64;
    let mut frac = 0.0f64;
    let mut scale = 1.0f64;
    let mut dot = false;
    let mut digits = 0usize;
    for &b in rest {
        match b {
            b'0'..=b'9' => {
                let d = (b - b'0') as i64;
                digits += 1;
                if dot {
                    scale /= 10.0;
                    frac += d as f64 * scale;
                } else {
                    int = int.and_then(|v| v.checked_mul(10)).and_then(|v| v.checked_add(d));
                    real = real * 10.0 + d as f64;
                }
            }
            b'.' if !dot => dot = true,
            _ => return None,
        }
    }
    if digits == 0 {
        // `.` o `-.`: cero, como los lectores reales.
        return Some(Token::Int(0));
    }
    match (dot, int) {
        (false, Some(v)) => Some(Token::Int(if neg { -v } else { v })),
        _ => {
            let v = real + frac;
            Some(Token::Real(if neg { -v } else { v }))
        }
    }
}

pub struct Lexer<'a> {
    data: &'a [u8],
    pos: usize,
    max_token: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(data: &'a [u8], limits: &Limits) -> Lexer<'a> {
        Lexer { data, pos: 0, max_token: limits.max_token_bytes }
    }

    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    pub fn pos(&self) -> usize {
        self.pos
    }

    /// Mueve la posicion (acotada al final del buffer).
    pub fn set_pos(&mut self, pos: usize) {
        self.pos = pos.min(self.data.len());
    }

    /// Salta blancos y comentarios.
    pub fn skip_white(&mut self) {
        while self.pos < self.data.len() {
            let b = self.data[self.pos];
            if is_white(b) {
                self.pos += 1;
            } else if b == b'%' {
                while self.pos < self.data.len() && self.data[self.pos] != b'\n' && self.data[self.pos] != b'\r' {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    /// Siguiente token y su posicion; `None` al final.
    pub fn next_token(&mut self) -> Result<Option<(usize, Token<'a>)>, Error> {
        self.skip_white();
        let start = self.pos;
        let Some(&b) = self.data.get(self.pos) else { return Ok(None) };
        let tok = match b {
            b'[' => {
                self.pos += 1;
                Token::ArrayOpen
            }
            b']' => {
                self.pos += 1;
                Token::ArrayClose
            }
            b'{' => {
                self.pos += 1;
                Token::BraceOpen
            }
            b'}' => {
                self.pos += 1;
                Token::BraceClose
            }
            b'<' if self.data.get(self.pos + 1) == Some(&b'<') => {
                self.pos += 2;
                Token::DictOpen
            }
            b'>' if self.data.get(self.pos + 1) == Some(&b'>') => {
                self.pos += 2;
                Token::DictClose
            }
            b'<' => Token::Str(self.hex_string()?),
            b'(' => Token::Str(self.literal_string()?),
            b'/' => Token::Name(self.name()?),
            // `)` o `>` sueltos: palabra clave de un byte; el nivel de arriba la ignora o falla.
            b')' | b'>' => {
                self.pos += 1;
                Token::Keyword(&self.data[start..self.pos])
            }
            _ => {
                // Una palabra clave o un numero no pasa de `max_token_bytes`: lo que sigue es otro token.
                let end = self.pos.saturating_add(self.max_token.max(1)).min(self.data.len());
                while self.pos < end && is_regular(self.data[self.pos]) {
                    self.pos += 1;
                }
                let run = &self.data[start..self.pos];
                match run.first() {
                    Some(b'0'..=b'9' | b'+' | b'-' | b'.') => parse_number(run).unwrap_or(Token::Keyword(run)),
                    _ => Token::Keyword(run),
                }
            }
        };
        Ok(Some((start, tok)))
    }

    fn push(&self, out: &mut Vec<u8>, b: u8) -> Result<(), Error> {
        if out.len() >= self.max_token {
            return Err(Error::Limit("longitud de cadena o nombre"));
        }
        out.push(b);
        Ok(())
    }

    /// `( ... )` con parentesis equilibrados y escapes (7.3.4.2).
    fn literal_string(&mut self) -> Result<Vec<u8>, Error> {
        let start = self.pos;
        self.pos += 1;
        let mut out = Vec::new();
        let mut depth = 1u64;
        loop {
            let Some(&b) = self.data.get(self.pos) else { return Err(Error::Truncated(start)) };
            self.pos += 1;
            match b {
                b'(' => {
                    depth += 1;
                    self.push(&mut out, b)?;
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(out);
                    }
                    self.push(&mut out, b)?;
                }
                b'\\' => {
                    let Some(&e) = self.data.get(self.pos) else { return Err(Error::Truncated(start)) };
                    self.pos += 1;
                    match e {
                        b'n' => self.push(&mut out, b'\n')?,
                        b'r' => self.push(&mut out, b'\r')?,
                        b't' => self.push(&mut out, b'\t')?,
                        b'b' => self.push(&mut out, 0x08)?,
                        b'f' => self.push(&mut out, 0x0c)?,
                        b'0'..=b'7' => {
                            let mut v = (e - b'0') as u32;
                            for _ in 0..2 {
                                match self.data.get(self.pos) {
                                    Some(&d @ b'0'..=b'7') => {
                                        v = v * 8 + (d - b'0') as u32;
                                        self.pos += 1;
                                    }
                                    _ => break,
                                }
                            }
                            // El desbordamiento de alto orden se ignora (7.3.4.2).
                            self.push(&mut out, (v & 0xff) as u8)?;
                        }
                        // Barra invertida y fin de linea: continuacion, no aporta nada.
                        b'\r' => {
                            if self.data.get(self.pos) == Some(&b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'\n' => {}
                        // `\(`, `\)`, `\\` y cualquier otro: el caracter tal cual.
                        other => self.push(&mut out, other)?,
                    }
                }
                // Un fin de linea dentro de la cadena se lee como `\n` (7.3.4.2).
                b'\r' => {
                    if self.data.get(self.pos) == Some(&b'\n') {
                        self.pos += 1;
                    }
                    self.push(&mut out, b'\n')?;
                }
                _ => self.push(&mut out, b)?,
            }
        }
    }

    /// `< ... >`: digitos hexadecimales; blancos ignorados; un digito final impar vale `x0`.
    fn hex_string(&mut self) -> Result<Vec<u8>, Error> {
        let start = self.pos;
        self.pos += 1;
        let mut out = Vec::new();
        let mut hi: Option<u8> = None;
        loop {
            let Some(&b) = self.data.get(self.pos) else { return Err(Error::Truncated(start)) };
            self.pos += 1;
            if b == b'>' {
                if let Some(h) = hi {
                    self.push(&mut out, h << 4)?;
                }
                return Ok(out);
            }
            // Lo que no es hexadecimal (blancos o basura) se salta, como los lectores reales.
            let Some(v) = hex_val(b) else { continue };
            match hi.take() {
                Some(h) => self.push(&mut out, (h << 4) | v)?,
                None => hi = Some(v),
            }
        }
    }

    /// `/Nombre` con `#xx` (7.3.5). Un `#` sin dos digitos hexadecimales se queda tal cual.
    fn name(&mut self) -> Result<Vec<u8>, Error> {
        self.pos += 1;
        let mut out = Vec::new();
        while let Some(&b) = self.data.get(self.pos) {
            if !is_regular(b) {
                break;
            }
            if b == b'#'
                && let (Some(h), Some(l)) = (self.data.get(self.pos + 1).and_then(|&c| hex_val(c)), self.data.get(self.pos + 2).and_then(|&c| hex_val(c)))
            {
                self.push(&mut out, (h << 4) | l)?;
                self.pos += 3;
                continue;
            }
            self.push(&mut out, b)?;
            self.pos += 1;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(src: &[u8]) -> Vec<Token<'_>> {
        let l = Limits::default();
        let mut lx = Lexer::new(src, &l);
        let mut out = Vec::new();
        while let Some((_, t)) = lx.next_token().unwrap() {
            out.push(t);
        }
        out
    }

    #[test]
    fn numbers_as_real_readers_take_them() {
        use Token::*;
        assert_eq!(
            all(b"0 -12 +7 3.5 -.5 4. --3 - . 1.2.3"),
            vec![Int(0), Int(-12), Int(7), Real(3.5), Real(-0.5), Real(4.0), Int(-3), Int(0), Int(0), Keyword(b"1.2.3")]
        );
        // Mas digitos de los que caben en i64: real, sin desbordar.
        match &all(b"99999999999999999999999")[0] {
            Real(v) => assert!(*v > 9.9e22),
            t => panic!("{t:?}"),
        }
        assert_eq!(all(b"12abc"), vec![Keyword(b"12abc")]);
    }

    #[test]
    fn strings_names_and_delimiters() {
        use Token::*;
        assert_eq!(all(b"(a(b)c\\)\\n\\101\\7\\\ncont)"), vec![Str(b"a(b)c)\nA\x07cont".to_vec())]);
        assert_eq!(all(b"(x\r\ny)"), vec![Str(b"x\ny".to_vec())]);
        assert_eq!(all(b"<48 65 6C6c6f7> <>"), vec![Str(b"Hello\x70".to_vec()), Str(vec![])]);
        assert_eq!(all(b"/A#20B /C#zz / /D"), vec![Name(b"A B".to_vec()), Name(b"C#zz".to_vec()), Name(vec![]), Name(b"D".to_vec())]);
        assert_eq!(
            all(b"<</K[1 2]>>{x} % comentario\n obj"),
            vec![DictOpen, Name(b"K".to_vec()), ArrayOpen, Int(1), Int(2), ArrayClose, DictClose, BraceOpen, Keyword(b"x"), BraceClose, Keyword(b"obj")]
        );
        assert_eq!(all(b") >"), vec![Keyword(b")"), Keyword(b">")]);
    }

    #[test]
    fn truncated_and_oversized_input_fails_cleanly() {
        let l = Limits::default();
        for src in [&b"(abc"[..], b"<414", b"(a\\"] {
            let mut lx = Lexer::new(src, &l);
            assert_eq!(lx.next_token(), Err(Error::Truncated(0)), "{src:?}");
        }
        let small = Limits { max_token_bytes: 4, ..Limits::default() };
        let mut lx = Lexer::new(b"(abcdef)", &small);
        assert_eq!(lx.next_token(), Err(Error::Limit("longitud de cadena o nombre")));
        let mut lx = Lexer::new(b"/abcdef", &small);
        assert!(lx.next_token().is_err());
        // Muchos parentesis abiertos: sin recursion ni panico.
        let deep = vec![b'('; 1 << 20];
        let mut lx = Lexer::new(&deep, &l);
        assert_eq!(lx.next_token(), Err(Error::Truncated(0)));
    }
}
