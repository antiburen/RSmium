//! Cursor sobre una secuencia de tokens.

use crate::limits::MAX_VALUE_DEPTH;
use crate::token::{Tok, Token};

/// Vista de un tramo de tokens. Clonarlo es barato, y asi se retrocede tras un intento fallido.
#[derive(Clone)]
pub struct Parser<'t> {
    src: &'t str,
    toks: &'t [Tok<'t>],
    pos: usize,
    end: usize,
    depth: u8,
}

impl<'t> Parser<'t> {
    pub fn new(src: &'t str, toks: &'t [Tok<'t>]) -> Self {
        Self { src, toks, pos: 0, end: toks.len(), depth: 0 }
    }

    pub fn pos(&self) -> usize {
        self.pos
    }

    pub fn depth(&self) -> u8 {
        self.depth
    }

    pub fn source(&self) -> &'t str {
        self.src
    }

    pub fn skip_ws(&mut self) {
        while self.pos < self.end && self.toks[self.pos].token == Token::Whitespace {
            self.pos += 1;
        }
    }

    /// Siguiente token, incluido el espacio en blanco, sin avanzar.
    pub fn peek_raw(&self) -> Option<&'t Token<'t>> {
        (self.pos < self.end).then(|| &self.toks[self.pos].token)
    }

    pub fn next_raw(&mut self) -> Option<&'t Token<'t>> {
        let t = self.peek_raw()?;
        self.pos += 1;
        Some(t)
    }

    pub fn peek(&mut self) -> Option<&'t Token<'t>> {
        self.skip_ws();
        self.peek_raw()
    }

    /// Siguiente token que no sea espacio. Si abre un bloque, hay que llamar despues a
    /// [`Parser::nested`] para entrar en el y saltarlo.
    pub fn next(&mut self) -> Option<&'t Token<'t>> {
        self.skip_ws();
        self.next_raw()
    }

    /// Contenido del bloque cuya apertura se acaba de consumir; el cursor queda tras su cierre.
    /// A partir del limite de anidamiento el contenido se entrega vacio.
    pub fn nested(&mut self) -> Parser<'t> {
        let open = self.pos - 1;
        let close = (self.toks[open].close as usize).min(self.end);
        let mut inner = Parser { end: close, depth: self.depth + 1, ..self.clone() };
        if inner.depth > MAX_VALUE_DEPTH {
            inner.pos = close;
            inner.depth = MAX_VALUE_DEPTH;
        }
        self.pos = (close + 1).min(self.end);
        inner
    }

    /// Avanza un valor componente, saltando el espacio previo. `false` si no queda ninguno.
    pub fn skip_component_ws(&mut self) -> bool {
        self.skip_ws();
        self.skip_component().is_some()
    }

    /// Avanza un valor componente completo (un token o un bloque entero).
    pub fn skip_component(&mut self) -> Option<&'t Token<'t>> {
        let t = self.next_raw()?;
        if t.is_open() {
            let close = self.toks[self.pos - 1].close as usize;
            self.pos = (close + 1).min(self.end);
        }
        Some(t)
    }

    pub fn at_end(&mut self) -> bool {
        self.skip_ws();
        self.pos >= self.end
    }

    /// `Some(())` si no queda nada por leer.
    pub fn finish(&mut self) -> Option<()> {
        self.at_end().then_some(())
    }

    /// Tramo desde el cursor hasta el siguiente token de nivel superior que cumpla `stop`
    /// (excluido); el cursor queda sobre el.
    pub fn until(&mut self, stop: impl Fn(&Token) -> bool) -> Parser<'t> {
        let start = self.pos;
        while let Some(t) = self.peek_raw() {
            if stop(t) {
                break;
            }
            self.skip_component();
        }
        Parser { pos: start, end: self.pos, ..self.clone() }
    }

    pub fn attempt<T>(&mut self, f: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        let saved = self.pos;
        let r = f(self);
        if r.is_none() {
            self.pos = saved;
        }
        r
    }

    fn accept(&mut self, token: &Token) -> bool {
        let saved = self.pos;
        if self.next() == Some(token) {
            return true;
        }
        self.pos = saved;
        false
    }

    pub fn comma(&mut self) -> bool {
        self.accept(&Token::Comma)
    }

    pub fn colon(&mut self) -> bool {
        self.accept(&Token::Colon)
    }

    pub fn delim(&mut self, c: char) -> bool {
        self.accept(&Token::Delim(c))
    }

    /// Consume un identificador cualquiera.
    pub fn ident(&mut self) -> Option<&'t str> {
        self.attempt(|p| match p.next()? {
            Token::Ident(s) => Some(&**s),
            _ => None,
        })
    }

    pub fn peek_ident(&mut self) -> Option<&'t str> {
        match self.peek()? {
            Token::Ident(s) => Some(s),
            _ => None,
        }
    }

    /// Consume la palabra clave indicada, sin distinguir mayusculas.
    pub fn keyword(&mut self, kw: &str) -> bool {
        self.attempt(|p| p.ident().filter(|i| i.eq_ignore_ascii_case(kw))).is_some()
    }

    pub fn string(&mut self) -> Option<&'t str> {
        self.attempt(|p| match p.next()? {
            Token::Str(s) => Some(&**s),
            _ => None,
        })
    }

    /// Consume una funcion con ese nombre y devuelve sus argumentos.
    pub fn function(&mut self, name: &str) -> Option<Parser<'t>> {
        match self.peek()? {
            Token::Function(f) if f.eq_ignore_ascii_case(name) => {
                self.next();
                Some(self.nested())
            }
            _ => None,
        }
    }

    pub fn any_function(&mut self) -> Option<(&'t str, Parser<'t>)> {
        match self.peek()? {
            Token::Function(f) => {
                self.next();
                Some((f, self.nested()))
            }
            _ => None,
        }
    }

    pub fn parens(&mut self) -> Option<Parser<'t>> {
        self.accept(&Token::ParenOpen).then(|| self.nested())
    }

    /// Lista separada por comas con al menos un elemento.
    pub fn comma_list<T>(&mut self, mut f: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let mut v = vec![f(self)?];
        while self.comma() {
            v.push(f(self)?);
        }
        Some(v)
    }

    /// Posicion en bytes del siguiente token no vacio.
    pub fn offset(&mut self) -> usize {
        self.skip_ws();
        match self.toks.get(self.pos) {
            Some(t) if self.pos < self.end => t.start as usize,
            _ => self.end_offset(),
        }
    }

    /// Posicion en bytes del final del ultimo token consumido.
    pub fn end_offset(&self) -> usize {
        let mut i = self.pos;
        while i > 0 && self.toks[i - 1].token == Token::Whitespace {
            i -= 1;
        }
        if i == 0 { 0 } else { self.toks[i - 1].end as usize }
    }

    /// Posicion en bytes del ultimo token consumido.
    pub fn last_start(&self) -> usize {
        self.pos.checked_sub(1).map_or(0, |i| self.toks[i].start as usize)
    }

    /// Texto original que queda por leer, sin espacios en los extremos.
    pub fn rest(&self) -> &'t str {
        let (mut a, mut b) = (self.pos, self.end);
        while a < b && self.toks[a].token == Token::Whitespace {
            a += 1;
        }
        while b > a && self.toks[b - 1].token == Token::Whitespace {
            b -= 1;
        }
        if a == b {
            return "";
        }
        &self.src[self.toks[a].start as usize..self.toks[b - 1].end as usize]
    }

    /// Posicion en bytes del tramo pendiente, para guardar referencias al texto original.
    pub fn rest_range(&self) -> (usize, usize) {
        let r = self.rest();
        if r.is_empty() {
            return (0, 0);
        }
        let start = r.as_ptr() as usize - self.src.as_ptr() as usize;
        (start, start + r.len())
    }

    /// Salta al final del tramo.
    pub fn exhaust(&mut self) {
        self.pos = self.end;
    }

    /// Recorta el final del tramo a un indice de token anterior.
    pub fn truncate(&mut self, end: usize) {
        self.end = self.end.min(end).max(self.pos);
    }

    pub fn tokens(&self) -> &'t [Tok<'t>] {
        &self.toks[self.pos..self.end]
    }
}
