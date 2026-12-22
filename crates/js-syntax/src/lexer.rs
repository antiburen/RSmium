//! Analizador lexico bajo demanda sobre unidades UTF-16.

use crate::bigint::Big;
use crate::numconv;
use crate::strings::{View, is_newline, is_space};
use std::collections::HashMap;
use std::sync::Arc;

#[doc(hidden)] // interno de rsm-js
pub type Name = u32;

macro_rules! names {
    ($($id:ident = $s:expr),* $(,)?) => {
        // Las reservadas que el analizador no nombra solo importan por su posicion.
        #[allow(non_camel_case_types, clippy::upper_case_acronyms, dead_code)]
        #[repr(u32)]
        enum Idx { $($id),* }
        $(#[allow(dead_code)] pub const $id: Name = Idx::$id as u32;)*
        const PREDEF: &[&str] = &[$($s),*];
    };
}
// Primero las reservadas siempre; despues las de modo estricto.
names! {
    K_BREAK = "break", K_CASE = "case", K_CATCH = "catch", K_CLASS = "class", K_CONST = "const",
    K_CONTINUE = "continue", K_DEBUGGER = "debugger", K_DEFAULT = "default", K_DELETE = "delete",
    K_DO = "do", K_ELSE = "else", K_ENUM = "enum", K_EXPORT = "export", K_EXTENDS = "extends",
    K_FALSE = "false", K_FINALLY = "finally", K_FOR = "for", K_FUNCTION = "function", K_IF = "if",
    K_IMPORT = "import", K_IN = "in", K_INSTANCEOF = "instanceof", K_NEW = "new", K_NULL = "null",
    K_RETURN = "return", K_SUPER = "super", K_SWITCH = "switch", K_THIS = "this", K_THROW = "throw",
    K_TRUE = "true", K_TRY = "try", K_TYPEOF = "typeof", K_VAR = "var", K_VOID = "void",
    K_WHILE = "while", K_WITH = "with",
    K_YIELD = "yield", K_LET = "let", K_STATIC = "static", K_IMPLEMENTS = "implements",
    K_INTERFACE = "interface", K_PACKAGE = "package", K_PRIVATE = "private",
    K_PROTECTED = "protected", K_PUBLIC = "public",
    K_AWAIT = "await", K_ASYNC = "async", K_OF = "of", K_GET = "get", K_SET = "set", K_AS = "as",
    K_FROM = "from", K_EVAL = "eval", K_ARGUMENTS = "arguments", K_TARGET = "target", K_META = "meta",
    K_CONSTRUCTOR = "constructor", K_PROTOTYPE = "prototype", K_PROTO = "__proto__",
    K_USE_STRICT = "use strict", K_EMPTY = "",
    K_PRIV_CTOR = "#constructor",
    // Pseudovariables: nombres imposibles como identificador.
    K_NEWTARGET = "%newtarget", K_HOME = "%home", K_FUNC = "%func",
    K_STARDEFAULT = "*default*", K_EVALVARS = "%evalvars", K_WITHOBJ = "%with", K_IMPORTMETA = "%meta",
    K_USING = "using",
}
#[doc(hidden)] // interno de rsm-js
pub const RESERVED: Name = K_YIELD;
#[doc(hidden)] // interno de rsm-js
pub const STRICT_RESERVED: Name = K_AWAIT;

#[doc(hidden)] // interno de rsm-js
pub struct Names {
    pub list: Vec<Arc<[u16]>>,
    map: HashMap<Arc<[u16]>, Name>,
}

impl Names {
    pub fn new() -> Names {
        let mut n = Names { list: Vec::new(), map: HashMap::new() };
        for s in PREDEF {
            n.intern_str(s);
        }
        n
    }
    pub fn intern(&mut self, s: &[u16]) -> Name {
        if let Some(&n) = self.map.get(s) {
            return n;
        }
        let a: Arc<[u16]> = s.into();
        let id = self.list.len() as Name;
        self.list.push(a.clone());
        self.map.insert(a, id);
        id
    }
    pub fn intern_str(&mut self, s: &str) -> Name {
        let v: Vec<u16> = s.encode_utf16().collect();
        self.intern(&v)
    }
    pub fn text(&self, n: Name) -> String {
        String::from_utf16_lossy(&self.list[n as usize])
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Exp,
    Shl,
    Shr,
    UShr,
    BitAnd,
    BitOr,
    BitXor,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    SEq,
    SNe,
    In,
    InstanceOf,
    And,
    Or,
    Nullish,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum T {
    Eof,
    Name,
    PrivName,
    Num,
    BigInt,
    Str,
    Template,
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Dot,
    Ellipsis,
    Semi,
    Comma,
    Question,
    QuestionDot,
    Colon,
    Arrow,
    Assign,
    Op(BinOp),
    OpAssign(BinOp),
    Inc,
    Dec,
    Not,
    Tilde,
}

#[derive(Clone, Copy, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct Token {
    pub t: T,
    pub start: u32,
    pub end: u32,
    /// Hay un salto de linea antes.
    pub nl: bool,
    /// Contiene escapes (no puede ser palabra clave ni directiva) o, en plantillas, es la ultima parte.
    pub esc: bool,
    /// Octal o escape heredado: prohibido en modo estricto.
    pub legacy: bool,
    /// Identificador, cadena, texto cocido de plantilla (NO_COOKED si es invalido) o BigInt en hexadecimal.
    pub name: Name,
    /// Texto crudo de plantilla.
    pub raw: Name,
    pub num: f64,
}
#[doc(hidden)] // interno de rsm-js
pub const NO_COOKED: Name = u32::MAX;

#[derive(Clone, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct SynErr {
    pub msg: String,
    pub pos: u32,
    pub too_deep: bool,
}
#[doc(hidden)] // interno de rsm-js
pub type PResult<T> = Result<T, SynErr>;

#[doc(hidden)] // interno de rsm-js
pub fn err<X>(pos: u32, msg: impl Into<String>) -> PResult<X> {
    Err(SynErr { msg: msg.into(), pos, too_deep: false })
}

const BAD: &str = "Invalid or unexpected token";

#[doc(hidden)] // interno de rsm-js
pub struct Lexer<'a> {
    pub src: &'a [u16],
    pub pos: usize,
    pub names: Names,
    pub module: bool,
    /// Solo hay espacios o comentarios desde el inicio de linea (para `-->`).
    line_start: bool,
}

#[doc(hidden)] // interno de rsm-js
pub fn is_id_start(c: u32) -> bool {
    match c {
        0x24 | 0x5F | 0x61..=0x7A | 0x41..=0x5A => true,
        0..=0x7F => false,
        _ => crate::unicode::is_id_start(c),
    }
}
#[doc(hidden)] // interno de rsm-js
pub fn is_id_continue(c: u32) -> bool {
    match c {
        0x24 | 0x5F | 0x61..=0x7A | 0x41..=0x5A | 0x30..=0x39 => true,
        0..=0x7F => false,
        0x200C | 0x200D => true,
        _ => crate::unicode::is_id_continue(c),
    }
}
fn push_cp(out: &mut Vec<u16>, c: u32) {
    if c >= 0x10000 {
        out.push((0xD800 + ((c - 0x10000) >> 10)) as u16);
        out.push((0xDC00 + ((c - 0x10000) & 0x3FF)) as u16);
    } else {
        out.push(c as u16);
    }
}

impl<'a> Lexer<'a> {
    pub fn new(src: &'a [u16], module: bool) -> Lexer<'a> {
        let mut l = Lexer { src, pos: 0, names: Names::new(), module, line_start: true };
        if l.at(0) == 35 && l.at(1) == 33 {
            l.skip_line();
        }
        l
    }
    #[inline]
    fn at(&self, i: usize) -> u32 {
        self.src.get(self.pos + i).map_or(u32::MAX, |&c| c as u32)
    }
    fn cp(&self) -> (u32, usize) {
        View::U16(self.src).code_point(self.pos).unwrap_or((u32::MAX, 0))
    }
    fn skip_line(&mut self) {
        while self.pos < self.src.len() && !is_newline(self.src[self.pos]) {
            self.pos += 1;
        }
    }

    fn skip_space(&mut self) -> PResult<bool> {
        let mut nl = false;
        while let Some(&c) = self.src.get(self.pos) {
            match c {
                10 | 13 | 0x2028 | 0x2029 => {
                    nl = true;
                    self.line_start = true;
                    self.pos += 1;
                }
                32 | 9 => self.pos += 1,
                47 if self.at(1) == 47 => self.skip_line(),
                47 if self.at(1) == 42 => {
                    let st = self.pos as u32;
                    self.pos += 2;
                    loop {
                        match self.src.get(self.pos) {
                            None => return err(st, BAD),
                            Some(42) if self.at(1) == 47 => break,
                            Some(&c) => {
                                if is_newline(c) {
                                    nl = true;
                                    self.line_start = true;
                                }
                                self.pos += 1;
                            }
                        }
                    }
                    self.pos += 2;
                }
                60 if !self.module && self.at(1) == 33 && self.at(2) == 45 && self.at(3) == 45 => self.skip_line(),
                45 if !self.module && self.line_start && self.at(1) == 45 && self.at(2) == 62 => self.skip_line(),
                c if is_space(c) => self.pos += 1,
                _ => break,
            }
        }
        Ok(nl)
    }

    pub fn next(&mut self) -> PResult<Token> {
        let nl = self.skip_space()?;
        self.line_start = false;
        let start = self.pos as u32;
        let mut tok = Token { t: T::Eof, start, end: start, nl, esc: false, legacy: false, name: 0, raw: 0, num: 0.0 };
        let Some(&c) = self.src.get(self.pos) else { return Ok(tok) };
        use BinOp::*;
        let a = self.at(1);
        let eq = |i: usize| self.at(i) == 61;
        // (token, longitud)
        let (t, n) = match c as u8 {
            _ if c > 127 => return self.word(tok),
            b'a'..=b'z' | b'A'..=b'Z' | b'$' | b'_' | b'\\' => return self.word(tok),
            b'0'..=b'9' => return self.number(tok),
            b'.' if (48..58).contains(&a) => return self.number(tok),
            b'"' | b'\'' => return self.string(tok, c),
            b'`' => {
                self.pos += 1;
                return self.template(tok);
            }
            b'#' => {
                self.pos += 1;
                let (c, _) = self.cp();
                if !is_id_start(c) && c != 92 {
                    return err(start, BAD);
                }
                let mut t = self.word(tok)?;
                let mut v = vec![35u16];
                v.extend_from_slice(&self.names.list[t.name as usize]);
                t.name = self.names.intern(&v);
                t.t = T::PrivName;
                return Ok(t);
            }
            b'{' => (T::LBrace, 1),
            b'}' => (T::RBrace, 1),
            b'(' => (T::LParen, 1),
            b')' => (T::RParen, 1),
            b'[' => (T::LBracket, 1),
            b']' => (T::RBracket, 1),
            b';' => (T::Semi, 1),
            b',' => (T::Comma, 1),
            b':' => (T::Colon, 1),
            b'~' => (T::Tilde, 1),
            b'.' if a == 46 && self.at(2) == 46 => (T::Ellipsis, 3),
            b'.' => (T::Dot, 1),
            b'?' if a == 63 && eq(2) => (T::OpAssign(Nullish), 3),
            b'?' if a == 63 => (T::Op(Nullish), 2),
            b'?' if a == 46 && !(48..58).contains(&self.at(2)) => (T::QuestionDot, 2),
            b'?' => (T::Question, 1),
            b'=' if a == 61 && eq(2) => (T::Op(SEq), 3),
            b'=' if a == 61 => (T::Op(Eq), 2),
            b'=' if a == 62 => (T::Arrow, 2),
            b'=' => (T::Assign, 1),
            b'!' if a == 61 && eq(2) => (T::Op(SNe), 3),
            b'!' if a == 61 => (T::Op(Ne), 2),
            b'!' => (T::Not, 1),
            b'+' if a == 43 => (T::Inc, 2),
            b'+' if a == 61 => (T::OpAssign(Add), 2),
            b'+' => (T::Op(Add), 1),
            b'-' if a == 45 => (T::Dec, 2),
            b'-' if a == 61 => (T::OpAssign(Sub), 2),
            b'-' => (T::Op(Sub), 1),
            b'*' if a == 42 && eq(2) => (T::OpAssign(Exp), 3),
            b'*' if a == 42 => (T::Op(Exp), 2),
            b'*' if a == 61 => (T::OpAssign(Mul), 2),
            b'*' => (T::Op(Mul), 1),
            b'/' if a == 61 => (T::OpAssign(Div), 2),
            b'/' => (T::Op(Div), 1),
            b'%' if a == 61 => (T::OpAssign(Mod), 2),
            b'%' => (T::Op(Mod), 1),
            b'<' if a == 60 && eq(2) => (T::OpAssign(Shl), 3),
            b'<' if a == 60 => (T::Op(Shl), 2),
            b'<' if a == 61 => (T::Op(Le), 2),
            b'<' => (T::Op(Lt), 1),
            b'>' if a == 62 && self.at(2) == 62 && eq(3) => (T::OpAssign(UShr), 4),
            b'>' if a == 62 && self.at(2) == 62 => (T::Op(UShr), 3),
            b'>' if a == 62 && eq(2) => (T::OpAssign(Shr), 3),
            b'>' if a == 62 => (T::Op(Shr), 2),
            b'>' if a == 61 => (T::Op(Ge), 2),
            b'>' => (T::Op(Gt), 1),
            b'&' if a == 38 && eq(2) => (T::OpAssign(And), 3),
            b'&' if a == 38 => (T::Op(And), 2),
            b'&' if a == 61 => (T::OpAssign(BitAnd), 2),
            b'&' => (T::Op(BitAnd), 1),
            b'|' if a == 124 && eq(2) => (T::OpAssign(Or), 3),
            b'|' if a == 124 => (T::Op(Or), 2),
            b'|' if a == 61 => (T::OpAssign(BitOr), 2),
            b'|' => (T::Op(BitOr), 1),
            b'^' if a == 61 => (T::OpAssign(BitXor), 2),
            b'^' => (T::Op(BitXor), 1),
            _ => return err(start, BAD),
        };
        self.pos += n;
        tok.t = t;
        tok.end = self.pos as u32;
        Ok(tok)
    }

    fn word(&mut self, mut tok: Token) -> PResult<Token> {
        let st = self.pos;
        while self.src.get(self.pos).is_some_and(|&c| c < 128 && is_id_continue(c as u32)) {
            self.pos += 1;
        }
        tok.t = T::Name;
        if !matches!(self.at(0), 92 | 128..=0xFFFF) {
            tok.name = self.names.intern(&self.src[st..self.pos]);
            tok.end = self.pos as u32;
            return Ok(tok);
        }
        let mut buf = self.src[st..self.pos].to_vec();
        loop {
            let (mut c, mut n) = self.cp();
            let ok = |c: u32| if buf.is_empty() { is_id_start(c) } else { is_id_continue(c) };
            if c == 92 {
                let p = self.pos as u32;
                const MSG: &str = "Invalid Unicode escape sequence";
                if self.at(1) != 117 {
                    return err(p, MSG);
                }
                self.pos += 2;
                let Some(v) = self.unicode_escape() else { return err(p, MSG) };
                c = v;
                n = 0;
                tok.esc = true;
                if !ok(c) {
                    return err(p, MSG);
                }
            } else if c == u32::MAX || !ok(c) {
                break;
            }
            self.pos += n;
            push_cp(&mut buf, c);
        }
        if buf.is_empty() {
            return err(st as u32, BAD);
        }
        tok.name = self.names.intern(&buf);
        tok.end = self.pos as u32;
        Ok(tok)
    }

    fn hex(&self, i: usize) -> Option<u32> {
        char::from_u32(self.at(i)).and_then(|c| c.to_digit(16))
    }

    /// Tras `\u`: XXXX o {X...}.
    fn unicode_escape(&mut self) -> Option<u32> {
        if self.at(0) == 123 {
            self.pos += 1;
            let mut v = 0u32;
            let mut n = 0;
            while let Some(d) = self.hex(0) {
                v = v * 16 + d;
                if v > 0x10FFFF {
                    return None;
                }
                n += 1;
                self.pos += 1;
            }
            if n == 0 || self.at(0) != 125 {
                return None;
            }
            self.pos += 1;
            return Some(v);
        }
        let mut v = 0;
        for i in 0..4 {
            v = v * 16 + self.hex(i)?;
        }
        self.pos += 4;
        Some(v)
    }

    fn digits(&mut self, radix: u32, out: &mut Vec<u8>) -> PResult<()> {
        let mut last_sep = true;
        loop {
            let c = self.at(0);
            if c == 95 {
                if last_sep {
                    return err(self.pos as u32, "Numeric separators are not allowed here");
                }
                last_sep = true;
            } else if char::from_u32(c).is_some_and(|c| c.is_digit(radix)) {
                out.push(c as u8);
                last_sep = false;
            } else {
                break;
            }
            self.pos += 1;
        }
        if last_sep && !out.is_empty() && self.src[self.pos - 1] == 95 {
            return err(self.pos as u32, "Numeric separators are not allowed at the end of numeric literals");
        }
        Ok(())
    }

    fn number(&mut self, mut tok: Token) -> PResult<Token> {
        let mut d: Vec<u8> = Vec::new();
        let st = self.pos as u32;
        tok.t = T::Num;
        let radix = match (self.at(0), self.at(1) | 32) {
            (48, 120) => 16,
            (48, 111) => 8,
            (48, 98) => 2,
            _ => 10,
        };
        let mut big_ok = true;
        if radix != 10 {
            self.pos += 2;
            self.digits(radix, &mut d)?;
            if d.is_empty() {
                return err(self.pos as u32, BAD);
            }
            tok.num = numconv::parse_radix(&d, radix);
        } else if self.at(0) == 48 && (48..58).contains(&self.at(1)) {
            // Octal heredado (o decimal con cero inicial).
            tok.legacy = true;
            big_ok = false;
            while (48..58).contains(&self.at(0)) {
                d.push(self.at(0) as u8);
                self.pos += 1;
            }
            if d.iter().all(|&c| c < b'8') {
                tok.num = numconv::parse_radix(&d, 8);
            } else {
                self.fraction(&mut d)?;
                tok.num = numconv::parse_decimal(&d);
            }
        } else {
            if self.at(0) != 46 {
                self.digits(10, &mut d)?;
                if d.len() > 1 && d[0] == b'0' {
                    return err(self.pos as u32, BAD);
                }
            }
            if matches!(self.at(0), 46 | 101 | 69) {
                big_ok = false;
                self.fraction(&mut d)?;
            }
            tok.num = numconv::parse_decimal(&d);
        }
        if self.at(0) == 110 && big_ok {
            self.pos += 1;
            tok.t = T::BigInt;
            let Some(b) = Big::parse(&d, radix) else { return err(st, "BigInt literal too large") };
            tok.name = self.names.intern_str(&b.to_string_radix(16));
        }
        let (c, _) = self.cp();
        if c != u32::MAX && (is_id_start(c) || (48..58).contains(&c) || c == 92) {
            return err(self.pos as u32, BAD);
        }
        tok.end = self.pos as u32;
        Ok(tok)
    }

    /// Parte fraccionaria y exponente opcionales.
    fn fraction(&mut self, d: &mut Vec<u8>) -> PResult<()> {
        if self.at(0) == 46 {
            self.pos += 1;
            d.push(b'.');
            let mut f = Vec::new();
            self.digits(10, &mut f)?;
            d.extend(f);
        }
        if self.at(0) | 32 == 101 {
            self.pos += 1;
            d.push(b'e');
            if matches!(self.at(0), 43 | 45) {
                d.push(self.at(0) as u8);
                self.pos += 1;
            }
            let mut f = Vec::new();
            self.digits(10, &mut f)?;
            if f.is_empty() {
                return err(self.pos as u32, BAD);
            }
            d.extend(f);
        }
        Ok(())
    }

    /// Escape tras `\`. Err(()) si es invalido; `tpl` prohibe los octales.
    fn escape(&mut self, out: &mut Vec<u16>, tpl: bool, legacy: &mut bool) -> Result<(), ()> {
        let c = self.at(0);
        self.pos += 1;
        let r = match c {
            110 => 10,
            116 => 9,
            114 => 13,
            98 => 8,
            118 => 11,
            102 => 12,
            13 => {
                if self.at(0) == 10 {
                    self.pos += 1;
                }
                return Ok(());
            }
            10 | 0x2028 | 0x2029 => return Ok(()),
            120 => {
                let (Some(a), Some(b)) = (self.hex(0), self.hex(1)) else { return Err(()) };
                self.pos += 2;
                a * 16 + b
            }
            117 => self.unicode_escape().ok_or(())?,
            48 if !(48..58).contains(&self.at(0)) => 0,
            48..=57 if tpl => return Err(()),
            48..=55 => {
                *legacy = true;
                let mut v = c - 48;
                for _ in 0..if v < 4 { 2 } else { 1 } {
                    let d = self.at(0);
                    if !(48..56).contains(&d) {
                        break;
                    }
                    v = v * 8 + d - 48;
                    self.pos += 1;
                }
                v
            }
            56 | 57 => {
                *legacy = true;
                c
            }
            u32::MAX => return Err(()),
            c => c,
        };
        push_cp(out, r);
        Ok(())
    }

    fn string(&mut self, mut tok: Token, q: u16) -> PResult<Token> {
        self.pos += 1;
        let st = self.pos;
        tok.t = T::Str;
        while let Some(&c) = self.src.get(self.pos) {
            if c == q {
                tok.name = self.names.intern(&self.src[st..self.pos]);
                self.pos += 1;
                tok.end = self.pos as u32;
                return Ok(tok);
            }
            if matches!(c, 92 | 10 | 13) {
                break;
            }
            self.pos += 1;
        }
        let mut buf = self.src[st..self.pos].to_vec();
        tok.esc = true;
        loop {
            let c = match self.src.get(self.pos) {
                None | Some(10 | 13) => return err(tok.start, BAD),
                Some(&c) => c,
            };
            self.pos += 1;
            if c == q {
                break;
            }
            if c == 92 {
                let p = self.pos as u32;
                if self.escape(&mut buf, false, &mut tok.legacy).is_err() {
                    return err(p, "Invalid escape sequence");
                }
            } else {
                buf.push(c);
            }
        }
        tok.name = self.names.intern(&buf);
        tok.end = self.pos as u32;
        Ok(tok)
    }

    /// Parte de plantilla a partir de la posicion actual (tras el acento grave o `}`).
    pub fn template(&mut self, mut tok: Token) -> PResult<Token> {
        tok.t = T::Template;
        tok.esc = false;
        let mut cooked: Option<Vec<u16>> = Some(Vec::new());
        let mut raw: Vec<u16> = Vec::new();
        loop {
            let Some(&c) = self.src.get(self.pos) else { return err(tok.start, "Unterminated template literal") };
            match c {
                96 => {
                    self.pos += 1;
                    tok.esc = true;
                    break;
                }
                36 if self.at(1) == 123 => {
                    self.pos += 2;
                    break;
                }
                92 => {
                    let st = self.pos;
                    self.pos += 1;
                    let mut tmp = Vec::new();
                    match self.escape(&mut tmp, true, &mut false) {
                        Ok(()) => {
                            if let Some(v) = &mut cooked {
                                v.extend(tmp);
                            }
                        }
                        Err(()) => cooked = None,
                    }
                    // En el texto crudo los CRLF y CR se normalizan a LF.
                    let end = self.pos.min(self.src.len());
                    let mut i = st;
                    while i < end {
                        let c = self.src[i];
                        raw.push(if c == 13 { 10 } else { c });
                        i += if c == 13 && self.src.get(i + 1) == Some(&10) { 2 } else { 1 };
                    }
                }
                _ => {
                    self.pos += 1;
                    let c = if c == 13 {
                        if self.at(0) == 10 {
                            self.pos += 1;
                        }
                        10
                    } else {
                        c
                    };
                    raw.push(c);
                    if let Some(v) = &mut cooked {
                        v.push(c);
                    }
                }
            }
        }
        tok.name = cooked.map_or(NO_COOKED, |v| self.names.intern(&v));
        tok.raw = self.names.intern(&raw);
        tok.end = self.pos as u32;
        Ok(tok)
    }

    /// Relee como expresion regular un token que empieza por `/`. Devuelve (patron, flags, fin).
    pub fn regex(&mut self, start: u32) -> PResult<(Name, Name, u32)> {
        self.pos = start as usize + 1;
        let st = self.pos;
        const MSG: &str = "Invalid regular expression: missing /";
        let mut class = false;
        loop {
            let Some(&c) = self.src.get(self.pos).filter(|&&c| !is_newline(c)) else { return err(start, MSG) };
            match c {
                92 => {
                    self.pos += 1;
                    if self.src.get(self.pos).is_none_or(|&c| is_newline(c)) {
                        return err(start, MSG);
                    }
                }
                91 => class = true,
                93 => class = false,
                47 if !class => break,
                _ => {}
            }
            self.pos += 1;
        }
        let pat = self.names.intern(&self.src[st..self.pos]);
        self.pos += 1;
        let fs = self.pos;
        loop {
            let (c, n) = self.cp();
            if c == u32::MAX || !is_id_continue(c) {
                break;
            }
            self.pos += n;
        }
        let flags = self.names.intern(&self.src[fs..self.pos]);
        Ok((pat, flags, self.pos as u32))
    }
}
