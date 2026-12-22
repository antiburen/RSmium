//! Analizador de objetos (ISO 32000-1, 7.3 y 7.3.10): objetos directos, objetos indirectos y
//! streams. Tolerante con lo que los lectores reales aceptan (claves que no son nombres, cierres
//! que faltan) y siempre acotado: anidado por `max_nesting`, elementos por `max_parsed_items` y cada
//! token se cobra al presupuesto.

use crate::lexer::{Lexer, Token, is_white};
use crate::object::{Dict, Object, Ref, Stream};
use crate::{Budget, Error, Limits};
use std::collections::{HashSet, VecDeque};

/// Claves de un diccionario hasta las que las repetidas se buscan recorriendolo.
const LINEAR_KEYS: usize = 32;

pub struct Parser<'a> {
    lx: Lexer<'a>,
    ahead: VecDeque<(usize, Token<'a>)>,
    max_nesting: usize,
    max_items: usize,
    items: usize,
    /// Pasos que cuesta cada token, ademas de uno por cada 16 bytes leidos.
    token_steps: u64,
}

/// Palabras clave que no pueden estar dentro de un objeto: si aparecen, el objeto se cierra ahi
/// (archivos truncados o mal escritos).
fn ends_object(k: &[u8]) -> bool {
    matches!(k, b"endobj" | b"obj" | b"stream" | b"endstream" | b"xref" | b"trailer" | b"startxref")
}

impl<'a> Parser<'a> {
    pub fn new(data: &'a [u8], limits: &Limits) -> Parser<'a> {
        Parser {
            lx: Lexer::new(data, limits),
            ahead: VecDeque::new(),
            max_nesting: limits.max_nesting,
            max_items: limits.max_parsed_items,
            items: 0,
            token_steps: 1,
        }
    }

    /// Cambia lo que cuesta cada token (los de contenido cuestan mas: crean operandos).
    pub fn set_token_steps(&mut self, n: u64) {
        self.token_steps = n;
    }

    pub fn data(&self) -> &'a [u8] {
        self.lx.data()
    }

    /// Coloca el analizador en `pos`.
    pub fn seek(&mut self, pos: usize) {
        self.ahead.clear();
        self.lx.set_pos(pos);
    }

    /// Posicion del siguiente token sin consumir.
    pub fn pos(&self) -> usize {
        self.ahead.front().map_or(self.lx.pos(), |t| t.0)
    }

    fn fill(&mut self, n: usize, budget: &mut Budget) -> Result<(), Error> {
        while self.ahead.len() < n {
            let before = self.lx.pos();
            let t = self.lx.next_token();
            // Cada token cuesta `token_steps` (un paso salvo en el contenido) mas uno por cada 16
            // bytes leidos (blancos y comentarios incluidos): con `max_steps` acota los bytes que
            // el lexico puede recorrer.
            budget.steps(self.token_steps + (self.lx.pos().saturating_sub(before) / 16) as u64)?;
            match t? {
                Some(t) => self.ahead.push_back(t),
                None => break,
            }
        }
        Ok(())
    }

    pub fn peek(&mut self, budget: &mut Budget) -> Result<Option<&Token<'a>>, Error> {
        self.fill(1, budget)?;
        Ok(self.ahead.front().map(|t| &t.1))
    }

    pub fn next(&mut self, budget: &mut Budget) -> Result<Option<(usize, Token<'a>)>, Error> {
        self.fill(1, budget)?;
        Ok(self.ahead.pop_front())
    }

    /// Siguiente token si es la palabra clave `k`.
    pub fn eat_keyword(&mut self, k: &[u8], budget: &mut Budget) -> Result<bool, Error> {
        if matches!(self.peek(budget)?, Some(Token::Keyword(x)) if *x == k) {
            self.ahead.pop_front();
            return Ok(true);
        }
        Ok(false)
    }

    /// Un objeto directo completo.
    pub fn object(&mut self, budget: &mut Budget) -> Result<Object, Error> {
        self.items = 0;
        let Some((at, tok)) = self.next(budget)? else { return Err(Error::Truncated(self.lx.pos())) };
        self.value(at, tok, 0, budget)
    }

    fn count(&mut self) -> Result<(), Error> {
        self.items += 1;
        if self.items > self.max_items { Err(Error::Limit("elementos de un objeto")) } else { Ok(()) }
    }

    fn value(&mut self, at: usize, tok: Token<'a>, depth: usize, budget: &mut Budget) -> Result<Object, Error> {
        self.count()?;
        // La memoria de lo que se crea se cobra como bytes del documento.
        let payload = match &tok {
            Token::Str(s) | Token::Name(s) => s.len(),
            _ => 0,
        };
        budget.decoded(std::mem::size_of::<Object>() + payload)?;
        Ok(match tok {
            Token::Int(a) => {
                // `num gen R`: dos enteros seguidos de `R`.
                self.fill(2, budget)?;
                match (self.ahead.front(), self.ahead.get(1)) {
                    (Some((_, Token::Int(g))), Some((_, Token::Keyword(b"R")))) if (0..=u32::MAX as i64).contains(&a) && (0..=u16::MAX as i64).contains(g) => {
                        let r = Ref::new(a as u32, *g as u16);
                        self.ahead.drain(..2);
                        Object::Ref(r)
                    }
                    _ => Object::Int(a),
                }
            }
            Token::Real(v) => Object::Real(v),
            Token::Str(s) => Object::Str(s),
            Token::Name(n) => Object::Name(n),
            Token::ArrayOpen => self.array(depth + 1, budget)?,
            Token::DictOpen => Object::Dict(self.dict(depth + 1, budget)?),
            Token::Keyword(b"true") => Object::Bool(true),
            Token::Keyword(b"false") => Object::Bool(false),
            Token::Keyword(b"null") => Object::Null,
            _ => return Err(Error::Syntax("objeto esperado", at)),
        })
    }

    fn array(&mut self, depth: usize, budget: &mut Budget) -> Result<Object, Error> {
        if depth > self.max_nesting {
            return Err(Error::Limit("anidado de objetos"));
        }
        let mut v = Vec::new();
        loop {
            let Some((at, tok)) = self.next(budget)? else { return Err(Error::Truncated(self.lx.pos())) };
            match tok {
                Token::ArrayClose => return Ok(Object::Array(v)),
                Token::Keyword(k) if ends_object(k) => {
                    self.ahead.push_front((at, Token::Keyword(k)));
                    return Ok(Object::Array(v));
                }
                // Cierres ajenos, sueltos o palabras clave dentro de un array (`[26 R]`): se ignoran.
                Token::DictClose | Token::BraceOpen | Token::BraceClose => {}
                Token::Keyword(k) if !matches!(k, b"true" | b"false" | b"null") => {}
                t => v.push(self.value(at, t, depth, budget)?),
            }
        }
    }

    fn dict(&mut self, depth: usize, budget: &mut Budget) -> Result<Dict, Error> {
        if depth > self.max_nesting {
            return Err(Error::Limit("anidado de objetos"));
        }
        let mut d = Dict::default();
        // Claves ya vistas (se queda la primera): buscarlas en el diccionario es lineal, y con
        // muchas claves el analisis seria cuadratico.
        let mut seen: Option<HashSet<Vec<u8>>> = None;
        loop {
            let Some((at, tok)) = self.next(budget)? else { return Err(Error::Truncated(self.lx.pos())) };
            match tok {
                Token::DictClose => return Ok(d),
                Token::Keyword(k) if ends_object(k) => {
                    self.ahead.push_front((at, Token::Keyword(k)));
                    return Ok(d);
                }
                Token::Name(key) => {
                    let Some((vat, vtok)) = self.next(budget)? else { return Err(Error::Truncated(self.lx.pos())) };
                    match vtok {
                        // Clave sin valor justo antes del cierre: se ignora.
                        Token::DictClose => return Ok(d),
                        Token::Keyword(k) if ends_object(k) => {
                            self.ahead.push_front((vat, Token::Keyword(k)));
                            return Ok(d);
                        }
                        // Palabra clave como valor: la pareja no vale.
                        Token::Keyword(k) if !matches!(k, b"true" | b"false" | b"null") => {}
                        t => {
                            let v = self.value(vat, t, depth, budget)?;
                            // `/Clave null` equivale a no tenerla (7.3.7).
                            if !v.is_null() {
                                if d.0.len() < LINEAR_KEYS {
                                    d.insert(&key, v);
                                } else {
                                    let seen = seen.get_or_insert_with(|| d.0.iter().map(|(k, _)| k.clone()).collect());
                                    if seen.insert(key.to_vec()) {
                                        d.0.push((key.to_vec(), v));
                                    }
                                }
                            }
                        }
                    }
                }
                // Lo que no es una clave se salta, como los lectores reales.
                _ => {}
            }
        }
    }

    /// Objeto indirecto en la posicion actual: `num gen obj ... endobj`, quiza con stream.
    /// `length` resuelve un `/Length` indirecto (o `None` si no se puede).
    pub fn indirect(&mut self, budget: &mut Budget, length: &mut dyn FnMut(Ref, &mut Budget) -> Option<i64>) -> Result<(Ref, Object), Error> {
        let start = self.pos();
        let (Some((_, Token::Int(n))), Some((_, Token::Int(g))), Some((_, Token::Keyword(b"obj")))) =
            (self.next(budget)?, self.next(budget)?, self.next(budget)?)
        else {
            return Err(Error::Syntax("cabecera de objeto", start));
        };
        if !(0..=u32::MAX as i64).contains(&n) || !(0..=u16::MAX as i64).contains(&g) {
            return Err(Error::Syntax("numero de objeto", start));
        }
        let id = Ref::new(n as u32, g as u16);
        // Objeto vacio (`1 0 obj endobj`): null. Basura antes del objeto (archivos danados): se
        // saltan unas pocas palabras clave sueltas.
        for _ in 0..8 {
            match self.peek(budget)? {
                Some(Token::Keyword(b"endobj")) => {
                    self.ahead.pop_front();
                    return Ok((id, Object::Null));
                }
                Some(Token::Keyword(k)) if !matches!(*k, b"true" | b"false" | b"null" | b"stream") => {
                    self.ahead.pop_front();
                }
                _ => break,
            }
        }
        let obj = self.object(budget)?;
        if let Object::Dict(dict) = &obj
            && matches!(self.peek(budget)?, Some(Token::Keyword(b"stream")))
        {
            // Los datos empiezan tras el fin de linea que sigue a `stream` (7.3.8.1).
            let kw = self.ahead.pop_front().map_or(self.lx.pos(), |t| t.0);
            let data = self.lx.data();
            let mut s = kw + b"stream".len();
            if data.get(s) == Some(&b'\r') {
                s += 1;
            }
            if data.get(s) == Some(&b'\n') {
                s += 1;
            }
            let declared = match dict.get("Length") {
                Some(Object::Ref(r)) => length(*r, budget),
                Some(o) => o.as_int(),
                None => None,
            };
            let len = stream_len(data, s, declared, budget)?;
            let stream = Stream { dict: dict.clone(), start: s, len, id: Some(id) };
            // Tras los datos: `endstream` y `endobj`, que pueden faltar.
            self.seek(s + len);
            self.eat_keyword(b"endstream", budget)?;
            self.eat_keyword(b"endobj", budget)?;
            return Ok((id, Object::Stream(stream)));
        }
        self.eat_keyword(b"endobj", budget)?;
        Ok((id, obj))
    }
}

/// Busca `needle` desde `from`; cobra al presupuesto los bytes recorridos.
pub fn find(data: &[u8], from: usize, needle: &[u8], budget: &mut Budget) -> Result<Option<usize>, Error> {
    let Some(&first) = needle.first() else { return Ok(Some(from)) };
    let mut i = from;
    while i + needle.len() <= data.len() {
        match data[i..data.len() - needle.len() + 1].iter().position(|&b| b == first) {
            Some(p) => {
                budget.steps((p as u64 / 64) + 1)?;
                i += p;
                if &data[i..i + needle.len()] == needle {
                    return Ok(Some(i));
                }
                i += 1;
            }
            None => {
                budget.steps((data.len() - i) as u64 / 64 + 1)?;
                return Ok(None);
            }
        }
    }
    Ok(None)
}

/// Longitud de los datos de un stream que empieza en `s`. Se fia de `/Length` solo si tras esos
/// bytes viene `endstream`; si no, busca `endstream` y descuenta el fin de linea previo.
fn stream_len(data: &[u8], s: usize, declared: Option<i64>, budget: &mut Budget) -> Result<usize, Error> {
    if let Some(l) = declared
        && l >= 0
        && let Some(end) = s.checked_add(l as usize)
        && end <= data.len()
    {
        let mut e = end;
        while e < data.len() && is_white(data[e]) && e < end + 4 {
            e += 1;
        }
        if data[e..].starts_with(b"endstream") {
            return Ok(l as usize);
        }
    }
    let Some(end) = find(data, s, b"endstream", budget)? else { return Ok(data.len().saturating_sub(s)) };
    let mut e = end;
    if e > s && data[e - 1] == b'\n' {
        e -= 1;
    }
    if e > s && data[e - 1] == b'\r' {
        e -= 1;
    }
    Ok(e - s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(src: &[u8]) -> Result<Object, Error> {
        let l = Limits::default();
        let mut b = Budget::for_document(&l);
        Parser::new(src, &l).object(&mut b)
    }

    fn name(s: &str) -> Object {
        Object::Name(s.as_bytes().to_vec())
    }

    #[test]
    fn direct_objects() {
        assert_eq!(
            parse(b"[1 2 0 R 3 /N (s) true null 1.5]").unwrap(),
            Object::Array(vec![
                Object::Int(1),
                Object::Ref(Ref::new(2, 0)),
                Object::Int(3),
                name("N"),
                Object::Str(b"s".to_vec()),
                Object::Bool(true),
                Object::Null,
                Object::Real(1.5)
            ])
        );
        let d = parse(b"<< /A 1 /B << /C [/D] >> /A 2 /N null 7 /E 1 >>").unwrap();
        let d = d.as_dict().unwrap();
        assert_eq!(d.int("A"), Some(1));
        assert!(!d.contains("N"));
        assert_eq!(d.int("E"), Some(1));
        assert_eq!(d.get("B").unwrap().as_dict().unwrap().get("C").unwrap().as_array().unwrap()[0], name("D"));
    }

    #[test]
    fn broken_containers_close_where_the_object_ends() {
        let l = Limits::default();
        let mut b = Budget::for_document(&l);
        let mut p = Parser::new(b"<< /A [1 2 endobj", &l);
        let d = p.object(&mut b).unwrap();
        assert_eq!(d.as_dict().unwrap().get("A").unwrap().as_array().unwrap().len(), 2);
        assert!(p.eat_keyword(b"endobj", &mut b).unwrap());
        assert_eq!(parse(b"[1 2"), Err(Error::Truncated(4)));
        assert!(matches!(parse(b"endobj"), Err(Error::Syntax(..))));
    }

    #[test]
    fn nesting_and_size_are_bounded() {
        let deep = "[".repeat(100);
        assert_eq!(parse(deep.as_bytes()), Err(Error::Limit("anidado de objetos")));
        let l = Limits { max_parsed_items: 10, ..Limits::default() };
        let mut b = Budget::for_document(&l);
        let r = Parser::new(b"[1 2 3 4 5 6 7 8 9 10 11]", &l).object(&mut b);
        // Palabras clave sueltas en arrays y diccionarios se ignoran (`[26 R]`).
        let l2 = Limits::default();
        let mut b2 = Budget::for_document(&l2);
        assert_eq!(Parser::new(b"[26 R /F]", &l2).object(&mut b2).unwrap(), Object::Array(vec![Object::Int(26), name("F")]));
        let d = Parser::new(b"<< /A x /B 2 >>", &l2).object(&mut b2).unwrap();
        assert!(!d.as_dict().unwrap().contains("A") && d.as_dict().unwrap().contains("B"));
        assert_eq!(r, Err(Error::Limit("elementos de un objeto")));
        let l = Limits::default();
        let mut b = Budget::new(&l, 5);
        assert_eq!(Parser::new(b"[1 2 3 4 5 6 7 8]", &l).object(&mut b), Err(Error::Limit("trabajo del documento")));
    }

    #[test]
    fn streams_trust_length_only_when_endstream_follows() {
        let l = Limits::default();
        let mut b = Budget::for_document(&l);
        let src = b"4 0 obj << /Length 5 >> stream\r\nhello\nendstream endobj";
        let (id, o) = Parser::new(src, &l).indirect(&mut b, &mut |_, _| None).unwrap();
        assert_eq!(id, Ref::new(4, 0));
        let s = o.as_stream().unwrap();
        assert_eq!(&src[s.start..s.start + s.len], b"hello");
        // Longitud falsa: se busca `endstream`.
        let src = b"4 0 obj << /Length 999 >> stream\nhello world\nendstream endobj";
        let (_, o) = Parser::new(src, &l).indirect(&mut b, &mut |_, _| None).unwrap();
        let s = o.as_stream().unwrap();
        assert_eq!(&src[s.start..s.start + s.len], b"hello world");
        // Longitud indirecta resuelta por quien llama; y stream sin `endstream`.
        let src = b"4 0 obj << /Length 9 0 R >> stream\nabc";
        let (_, o) = Parser::new(src, &l).indirect(&mut b, &mut |r, _| (r.num == 9).then_some(3)).unwrap();
        assert_eq!(o.as_stream().unwrap().len, 3);
        assert_eq!(Parser::new(b"1 0 obj endobj", &l).indirect(&mut b, &mut |_, _| None).unwrap().1, Object::Null);
    }
}
