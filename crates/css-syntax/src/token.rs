//! Tokenizador de CSS Syntax 3.
//!
//! Produce un vector en el que cada apertura de bloque conoce ya el indice de su cierre. Asi,
//! saltar un bloque es O(1) y ni la recuperacion de errores ni el anidamiento usan recursion.

use std::borrow::Cow;

#[derive(Clone, Debug, PartialEq)]
pub enum Token<'a> {
    Ident(Cow<'a, str>),
    Function(Cow<'a, str>),
    AtKeyword(Cow<'a, str>),
    Hash { value: Cow<'a, str>, id: bool },
    Str(Cow<'a, str>),
    BadString,
    Url(Cow<'a, str>),
    BadUrl,
    Delim(char),
    Number { value: f32, int: bool, signed: bool },
    Percentage(f32),
    Dimension { value: f32, unit: Cow<'a, str> },
    Whitespace,
    Cdo,
    Cdc,
    Colon,
    Semicolon,
    Comma,
    SquareOpen,
    SquareClose,
    ParenOpen,
    ParenClose,
    CurlyOpen,
    CurlyClose,
}

impl Token<'_> {
    pub fn is_open(&self) -> bool {
        matches!(self, Token::Function(_) | Token::ParenOpen | Token::SquareOpen | Token::CurlyOpen)
    }

    fn closer(&self) -> Option<char> {
        Some(match self {
            Token::Function(_) | Token::ParenOpen => ')',
            Token::SquareOpen => ']',
            Token::CurlyOpen => '}',
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Tok<'a> {
    pub token: Token<'a>,
    pub start: u32,
    pub end: u32,
    /// Para aperturas, indice del token de cierre (o el numero de tokens si falta).
    pub close: u32,
}

/// Normaliza saltos de linea y NUL como exige el preprocesado del estandar.
pub fn preprocess(src: &str) -> Cow<'_, str> {
    if !src.bytes().any(|b| matches!(b, 0 | b'\r' | b'\x0c')) {
        return src.into();
    }
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\0' => out.push('\u{FFFD}'),
            '\x0c' => out.push('\n'),
            '\r' => {
                chars.next_if_eq(&'\n');
                out.push('\n');
            }
            c => out.push(c),
        }
    }
    out.into()
}

/// El texto debe haber pasado por [`preprocess`].
pub fn tokenize(src: &str) -> Vec<Tok<'_>> {
    let mut lexer = Lexer { src, b: src.as_bytes(), pos: 0 };
    let mut toks: Vec<Tok> = Vec::with_capacity(src.len() / 4 + 1);
    let mut open: Vec<(usize, char)> = Vec::new();
    loop {
        lexer.skip_comments();
        let start = lexer.pos;
        let Some(token) = lexer.next() else { break };
        let closes = match token {
            Token::ParenClose => ')',
            Token::SquareClose => ']',
            Token::CurlyClose => '}',
            _ => '\0',
        };
        if let Some(&(i, c)) = open.last()
            && c == closes
        {
            toks[i].close = toks.len() as u32;
            open.pop();
        }
        if let Some(c) = token.closer() {
            open.push((toks.len(), c));
        }
        toks.push(Tok { token, start: start as u32, end: lexer.pos as u32, close: 0 });
    }
    let n = toks.len() as u32;
    for (i, _) in open {
        toks[i].close = n;
    }
    toks
}

/// Cierra los bloques, cadenas y comentarios que el texto deje abiertos, para poder incrustarlo.
pub fn close_open_constructs(text: &str) -> Cow<'_, str> {
    let toks = tokenize(text);
    let n = toks.len() as u32;
    let mut tail = String::new();
    let mut lexer = Lexer { src: text, b: text.as_bytes(), pos: 0 };
    if let Some(last) = toks.last() {
        lexer.pos = last.start as usize;
        match last.token {
            Token::Str(_) => {
                let quote = lexer.b[lexer.pos];
                lexer.pos += 1;
                if lexer.string(quote).1 {
                    tail.push(quote as char);
                }
            }
            Token::Url(_) | Token::BadUrl if !text.ends_with(')') => tail.push(')'),
            _ => {}
        }
        lexer.pos = last.end as usize;
    }
    if lexer.skip_comments() {
        tail.push_str("*/");
    } else if tail.is_empty() && text.bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1 {
        // Una barra invertida justo al final escapa lo que se anada detras.
        tail.push('\u{FFFD}');
    }
    for t in toks.iter().rev() {
        if t.close == n
            && let Some(c) = t.token.closer()
        {
            tail.push(c);
        }
    }
    if tail.is_empty() { text.into() } else { format!("{text}{tail}").into() }
}

struct Lexer<'a> {
    src: &'a str,
    b: &'a [u8],
    pos: usize,
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

pub fn is_ident_byte(b: u8) -> bool {
    is_ident_start(b) || b.is_ascii_digit() || b == b'-'
}

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
}

impl<'a> Lexer<'a> {
    fn at(&self, i: usize) -> u8 {
        self.b.get(self.pos + i).copied().unwrap_or(0)
    }

    fn eof(&self) -> bool {
        self.pos >= self.b.len()
    }

    /// Devuelve `true` si el ultimo comentario quedo sin cerrar.
    fn skip_comments(&mut self) -> bool {
        while self.at(0) == b'/' && self.at(1) == b'*' {
            match self.src[self.pos + 2..].find("*/") {
                Some(i) => self.pos += i + 4,
                None => {
                    self.pos = self.b.len();
                    return true;
                }
            }
        }
        false
    }

    fn valid_escape(&self, i: usize) -> bool {
        self.at(i) == b'\\' && self.pos + i + 1 < self.b.len() && self.at(i + 1) != b'\n'
    }

    fn starts_ident(&self, i: usize) -> bool {
        match self.at(i) {
            b'-' => {
                is_ident_start(self.at(i + 1)) || self.at(i + 1) == b'-' || self.valid_escape(i + 1)
            }
            b'\\' => self.valid_escape(i),
            c => is_ident_start(c),
        }
    }

    fn starts_number(&self) -> bool {
        let i = usize::from(matches!(self.at(0), b'+' | b'-'));
        self.at(i).is_ascii_digit() || (self.at(i) == b'.' && self.at(i + 1).is_ascii_digit())
    }

    fn next(&mut self) -> Option<Token<'a>> {
        let c = *self.b.get(self.pos)?;
        if is_ws(c) {
            while is_ws(self.at(0)) {
                self.pos += 1;
            }
            return Some(Token::Whitespace);
        }
        if c.is_ascii_digit() || (matches!(c, b'+' | b'-' | b'.') && self.starts_number()) {
            return Some(self.number());
        }
        if self.starts_ident(0) {
            if c == b'-' && self.src[self.pos..].starts_with("-->") {
                self.pos += 3;
                return Some(Token::Cdc);
            }
            return Some(self.ident_like());
        }
        if c >= 0x80 {
            return Some(self.ident_like());
        }
        self.pos += 1;
        Some(match c {
            b'"' | b'\'' => match self.string(c).0 {
                Some(s) => Token::Str(s),
                None => Token::BadString,
            },
            b'#' if is_ident_byte(self.at(0)) || self.valid_escape(0) => {
                let id = self.starts_ident(0);
                Token::Hash { value: self.name(), id }
            }
            b'@' if self.starts_ident(0) => Token::AtKeyword(self.name()),
            b'<' if self.src[self.pos..].starts_with("!--") => {
                self.pos += 3;
                Token::Cdo
            }
            b'(' => Token::ParenOpen,
            b')' => Token::ParenClose,
            b'[' => Token::SquareOpen,
            b']' => Token::SquareClose,
            b'{' => Token::CurlyOpen,
            b'}' => Token::CurlyClose,
            b',' => Token::Comma,
            b':' => Token::Colon,
            b';' => Token::Semicolon,
            c => Token::Delim(c as char),
        })
    }

    fn escape(&mut self) -> char {
        // self.pos esta tras la barra.
        let mut v = 0u32;
        let mut n = 0;
        while n < 6 && self.at(0).is_ascii_hexdigit() && !self.eof() {
            v = v * 16 + (self.at(0) as char).to_digit(16).unwrap_or(0);
            self.pos += 1;
            n += 1;
        }
        if n > 0 {
            if is_ws(self.at(0)) {
                self.pos += 1;
            }
            return char::from_u32(v).filter(|&c| c != '\0').unwrap_or('\u{FFFD}');
        }
        match self.src[self.pos..].chars().next() {
            Some(c) => {
                self.pos += c.len_utf8();
                c
            }
            None => '\u{FFFD}',
        }
    }

    fn name(&mut self) -> Cow<'a, str> {
        let start = self.pos;
        while is_ident_byte(self.at(0)) {
            self.pos += 1;
        }
        if !self.valid_escape(0) {
            return self.src[start..self.pos].into();
        }
        let mut out = self.src[start..self.pos].to_owned();
        loop {
            if self.valid_escape(0) {
                self.pos += 1;
                out.push(self.escape());
            } else if is_ident_byte(self.at(0)) {
                let from = self.pos;
                while is_ident_byte(self.at(0)) {
                    self.pos += 1;
                }
                out.push_str(&self.src[from..self.pos]);
            } else {
                return out.into();
            }
        }
    }

    /// Contenido (o `None` si se corta en un salto de linea) y si llego al final sin cerrar.
    fn string(&mut self, quote: u8) -> (Option<Cow<'a, str>>, bool) {
        let start = self.pos;
        let mut owned: Option<String> = None;
        let mut from = start;
        loop {
            let Some(&c) = self.b.get(self.pos) else {
                return (Some(self.finish_text(owned, from, self.pos)), true);
            };
            match c {
                b'\n' => return (None, false),
                b'\\' => {
                    let o = owned.get_or_insert_default();
                    o.push_str(&self.src[from..self.pos]);
                    self.pos += 1;
                    if self.at(0) == b'\n' {
                        self.pos += 1;
                    } else if !self.eof() {
                        let ch = self.escape();
                        owned.get_or_insert_default().push(ch);
                    }
                    from = self.pos;
                }
                c if c == quote => {
                    self.pos += 1;
                    return (Some(self.finish_text(owned, from, self.pos - 1)), false);
                }
                _ => self.pos += 1,
            }
        }
    }

    fn finish_text(&self, owned: Option<String>, from: usize, to: usize) -> Cow<'a, str> {
        match owned {
            Some(mut o) => {
                o.push_str(&self.src[from..to]);
                o.into()
            }
            None => self.src[from..to].into(),
        }
    }

    fn number(&mut self) -> Token<'a> {
        let start = self.pos;
        let mut int = true;
        let signed = matches!(self.at(0), b'+' | b'-');
        if signed {
            self.pos += 1;
        }
        while self.at(0).is_ascii_digit() {
            self.pos += 1;
        }
        if self.at(0) == b'.' && self.at(1).is_ascii_digit() {
            int = false;
            self.pos += 1;
            while self.at(0).is_ascii_digit() {
                self.pos += 1;
            }
        }
        if matches!(self.at(0), b'e' | b'E') {
            let i = 1 + usize::from(matches!(self.at(1), b'+' | b'-'));
            if self.at(i).is_ascii_digit() {
                int = false;
                self.pos += i;
                while self.at(0).is_ascii_digit() {
                    self.pos += 1;
                }
            }
        }
        let value = self.src[start..self.pos].parse::<f64>().unwrap_or(0.0);
        let value = value.clamp(f32::MIN.into(), f32::MAX.into()) as f32;
        if self.at(0) == b'%' {
            self.pos += 1;
            return Token::Percentage(value);
        }
        if self.starts_ident(0) {
            return Token::Dimension { value, unit: self.name() };
        }
        Token::Number { value, int, signed }
    }

    fn ident_like(&mut self) -> Token<'a> {
        let name = self.name();
        if self.at(0) != b'(' {
            return Token::Ident(name);
        }
        self.pos += 1;
        if name.eq_ignore_ascii_case("url") {
            let mut i = 0;
            while is_ws(self.at(i)) {
                i += 1;
            }
            if !matches!(self.at(i), b'"' | b'\'') {
                self.pos += i;
                return self.url();
            }
        }
        Token::Function(name)
    }

    fn url(&mut self) -> Token<'a> {
        let mut owned: Option<String> = None;
        let mut from = self.pos;
        loop {
            let Some(&c) = self.b.get(self.pos) else {
                return Token::Url(self.finish_text(owned, from, self.pos));
            };
            match c {
                b')' => {
                    let text = self.finish_text(owned, from, self.pos);
                    self.pos += 1;
                    return Token::Url(text);
                }
                c if is_ws(c) => {
                    let text = self.finish_text(owned, from, self.pos);
                    while is_ws(self.at(0)) {
                        self.pos += 1;
                    }
                    if self.eof() {
                        return Token::Url(text);
                    }
                    if self.at(0) == b')' {
                        self.pos += 1;
                        return Token::Url(text);
                    }
                    return self.bad_url();
                }
                b'\\' if self.valid_escape(0) => {
                    let o = owned.get_or_insert_default();
                    o.push_str(&self.src[from..self.pos]);
                    self.pos += 1;
                    let ch = self.escape();
                    owned.get_or_insert_default().push(ch);
                    from = self.pos;
                }
                b'"' | b'\'' | b'(' | b'\\' | 1..=8 | 0x0b | 0x0e..=0x1f | 0x7f => {
                    return self.bad_url();
                }
                _ => self.pos += 1,
            }
        }
    }

    fn bad_url(&mut self) -> Token<'a> {
        while let Some(&c) = self.b.get(self.pos) {
            if self.valid_escape(0) {
                self.pos += 1;
                self.escape();
                continue;
            }
            self.pos += 1;
            if c == b')' {
                break;
            }
        }
        Token::BadUrl
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<Token<'_>> {
        tokenize(src).into_iter().map(|t| t.token).collect()
    }

    fn num(value: f32, int: bool) -> Token<'static> {
        Token::Number { value, int, signed: false }
    }

    #[test]
    fn idents_functions_and_at_keywords() {
        assert_eq!(
            kinds("a-b --x -moz-y @media foo( #id #1a"),
            [
                Token::Ident("a-b".into()),
                Token::Whitespace,
                Token::Ident("--x".into()),
                Token::Whitespace,
                Token::Ident("-moz-y".into()),
                Token::Whitespace,
                Token::AtKeyword("media".into()),
                Token::Whitespace,
                Token::Function("foo".into()),
                Token::Whitespace,
                Token::Hash { value: "id".into(), id: true },
                Token::Whitespace,
                Token::Hash { value: "1a".into(), id: false },
            ]
        );
    }

    #[test]
    fn numbers() {
        assert_eq!(kinds("12"), [num(12.0, true)]);
        assert_eq!(kinds("1.5e2"), [num(150.0, false)]);
        assert_eq!(kinds("+.5"), [Token::Number { value: 0.5, int: false, signed: true }]);
        assert_eq!(kinds("10px"), [Token::Dimension { value: 10.0, unit: "px".into() }]);
        assert_eq!(kinds("50%"), [Token::Percentage(50.0)]);
        assert_eq!(kinds("1e"), [Token::Dimension { value: 1.0, unit: "e".into() }]);
        assert_eq!(kinds("1.")[0], num(1.0, true));
        // Un exponente gigante no desborda ni produce infinito.
        assert_eq!(kinds("1e999"), [num(f32::MAX, false)]);
        assert_eq!(kinds("-"), [Token::Delim('-')]);
        assert_eq!(kinds("2n+1")[0], Token::Dimension { value: 2.0, unit: "n".into() });
    }

    #[test]
    fn strings_and_escapes() {
        assert_eq!(kinds(r#""a\"b""#), [Token::Str("a\"b".into())]);
        assert_eq!(kinds("'a\\\nb'"), [Token::Str("ab".into())]);
        assert_eq!(kinds("'sin cerrar"), [Token::Str("sin cerrar".into())]);
        assert_eq!(kinds("'a\nb'")[0], Token::BadString);
        assert_eq!(kinds(r"\41 b"), [Token::Ident("Ab".into())]);
        assert_eq!(kinds(r"\0"), [Token::Ident("\u{FFFD}".into())]);
        assert_eq!(kinds(r"\110000"), [Token::Ident("\u{FFFD}".into())]);
        assert_eq!(kinds(r"a\{b"), [Token::Ident("a{b".into())]);
    }

    #[test]
    fn urls() {
        assert_eq!(kinds("url( a.png )"), [Token::Url("a.png".into())]);
        assert_eq!(kinds("url(a b)"), [Token::BadUrl]);
        assert_eq!(kinds("url(a\"b) x")[0], Token::BadUrl);
        assert_eq!(kinds("url('a')")[0], Token::Function("url".into()));
        assert_eq!(kinds("URL(x"), [Token::Url("x".into())]);
    }

    #[test]
    fn comments_and_cdo() {
        assert_eq!(kinds("a/* x */b"), [Token::Ident("a".into()), Token::Ident("b".into())]);
        assert_eq!(kinds("a /* sin fin"), [Token::Ident("a".into()), Token::Whitespace]);
        assert_eq!(kinds("<!-- -->"), [Token::Cdo, Token::Whitespace, Token::Cdc]);
    }

    #[test]
    fn blocks_know_their_end() {
        let t = tokenize("a(b[c]{d}) e) f");
        assert_eq!(t[0].close, 8);
        assert_eq!(t[2].close, 4);
        assert_eq!(t[5].close, 7);
        // Un cierre de otro tipo no cierra el bloque abierto.
        let t = tokenize("( ] x");
        assert_eq!(t[0].close as usize, t.len());
    }

    #[test]
    fn preprocessing() {
        assert_eq!(preprocess("a\r\nb\rc\x0cd\0"), "a\nb\nc\nd\u{FFFD}");
        assert!(matches!(preprocess("abc"), Cow::Borrowed(_)));
    }

    #[test]
    fn closing_open_constructs() {
        assert_eq!(close_open_constructs("a { b: (c"), "a { b: (c)}");
        assert_eq!(close_open_constructs("x: 'abc"), "x: 'abc'");
        assert_eq!(close_open_constructs("x /* y"), "x /* y*/");
        assert_eq!(close_open_constructs("ok"), "ok");
    }
}
