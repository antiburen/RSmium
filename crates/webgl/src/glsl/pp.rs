//! Preprocesador de GLSL ES: comentarios, juego de caracteres de WebGL, directivas, macros
//! (con conjuntos de ocultacion, como C) y expresiones de `#if`. Entrega los tokens ya
//! expandidos con su linea.

use super::{Error, Version, limits};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokKind {
    Ident,
    /// pp-number: se valida como literal entero o real al pasar al analizador.
    Number,
    Punct,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: TokKind,
    pub text: Rc<str>,
    pub line: u32,
    /// Hay espacio antes (distingue `#define F(x)` de `#define F (x)`).
    space: bool,
    /// Macros que no se vuelven a expandir en este token.
    hide: Rc<[Rc<str>]>,
}

impl Token {
    pub fn is(&self, p: &str) -> bool {
        self.kind == TokKind::Punct && &*self.text == p
    }
}

/// Comportamiento pedido en `#extension`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Behavior {
    Require,
    Enable,
    Warn,
    Disable,
}

pub struct Output {
    pub version: Version,
    pub tokens: Vec<Token>,
    /// Extensiones activadas (`enable`, `require` o `warn`) y admitidas.
    pub extensions: Vec<String>,
    pub warnings: Vec<String>,
    /// `#pragma STDGL invariant(all)`.
    pub invariant_all: bool,
    /// Contexto WebGL 2 (tokens de hasta 1024 caracteres tambien en GLSL ES 1.00).
    pub webgl2: bool,
}

const PUNCTS: [&str; 49] = [
    "<<=", ">>=", "++", "--", "<=", ">=", "==", "!=", "&&", "||", "^^", "+=", "-=", "*=", "/=", "%=", "&=", "^=", "|=", "<<", ">>", "##", "+", "-", "*", "/",
    "%", "<", ">", "!", "~", "=", "&", "|", "^", "?", ":", ";", ",", ".", "(", ")", "[", "]", "{", "}", "#", "\\", "@",
];

#[derive(Clone)]
struct Macro {
    /// Parametros; `None` si es de tipo objeto.
    params: Option<Vec<Rc<str>>>,
    body: Vec<Token>,
    predefined: bool,
}

impl Macro {
    fn same(&self, o: &Macro) -> bool {
        self.params == o.params
            && self.body.len() == o.body.len()
            && self.body.iter().zip(&o.body).all(|(a, b)| a.text == b.text && a.kind == b.kind && (a.space == b.space || std::ptr::eq(a, &self.body[0])))
    }
}

struct Line {
    tokens: Vec<Token>,
}

/// Quita comentarios y continuaciones de linea, y valida el juego de caracteres fuera de los
/// comentarios. Devuelve las lineas logicas con la linea fisica en que empiezan.
fn clean(src: &str) -> Result<Vec<(String, u32)>, Error> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut start = 1u32;
    let mut line = 1u32;
    let b: Vec<char> = src.chars().collect();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == '/' && b.get(i + 1) == Some(&'/') {
            while i < b.len() && b[i] != '\n' && b[i] != '\r' {
                // Barra al final de la linea: el comentario sigue en la siguiente (como en C).
                if b[i] == '\\' {
                    let mut j = i + 1;
                    if b.get(j) == Some(&'\r') {
                        j += 1;
                    }
                    if b.get(j) == Some(&'\n') {
                        i = j + 1;
                        line += 1;
                        continue;
                    }
                }
                i += 1;
            }
            cur.push(' ');
            continue;
        }
        if c == '/' && b.get(i + 1) == Some(&'*') {
            i += 2;
            let mut closed = false;
            while i < b.len() {
                if b[i] == '*' && b.get(i + 1) == Some(&'/') {
                    i += 2;
                    closed = true;
                    break;
                }
                if b[i] == '\n' || (b[i] == '\r' && b.get(i + 1) != Some(&'\n')) {
                    line += 1;
                }
                i += 1;
            }
            if !closed {
                return Err(Error::at(line, "", "EOF while in a comment"));
            }
            cur.push(' ');
            continue;
        }
        if c == '\\' {
            // Continuacion de linea: barra seguida de fin de linea.
            let mut j = i + 1;
            if b.get(j) == Some(&'\r') {
                j += 1;
            }
            if b.get(j) == Some(&'\n') || (j > i + 1) {
                if b.get(j) == Some(&'\n') {
                    j += 1;
                }
                line += 1;
                i = j;
                continue;
            }
            return Err(Error::at(line, "\\", "invalid character"));
        }
        if c == '\n' || c == '\r' {
            if c == '\r' && b.get(i + 1) == Some(&'\n') {
                i += 1;
            }
            lines.push((std::mem::take(&mut cur), start));
            line += 1;
            start = line;
            i += 1;
            continue;
        }
        let ok = c.is_ascii_alphanumeric()
            || matches!(
                c,
                '_' | '.'
                    | '+'
                    | '-'
                    | '/'
                    | '*'
                    | '%'
                    | '<'
                    | '>'
                    | '['
                    | ']'
                    | '('
                    | ')'
                    | '{'
                    | '}'
                    | '^'
                    | '|'
                    | '&'
                    | '~'
                    | '='
                    | '!'
                    | ':'
                    | ';'
                    | ','
                    | '?'
                    | '#'
                    | ' '
                    | '\t'
                    | '\x0b'
                    | '\x0c'
            );
        if !ok {
            return Err(Error::at(line, &c.to_string(), "invalid character"));
        }
        cur.push(c);
        if cur.len() > limits::MAX_SOURCE {
            return Err(Error::at(line, "", "shader source too long"));
        }
        i += 1;
    }
    lines.push((cur, start));
    Ok(lines)
}

fn tokenize(text: &str, line: u32) -> Result<Vec<Token>, Error> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut space = true;
    let empty: Rc<[Rc<str>]> = Rc::from(Vec::new());
    while i < b.len() {
        let c = b[i];
        if c == b' ' || c == b'\t' || c == 0x0b || c == 0x0c {
            space = true;
            i += 1;
            continue;
        }
        let start = i;
        let kind = if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            TokKind::Ident
        } else if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            i += 1;
            while i < b.len() {
                let sign =
                    (b[i] == b'+' || b[i] == b'-') && matches!(b[i - 1], b'e' | b'E') && !text[start..i].starts_with("0x") && !text[start..i].starts_with("0X");
                if sign || b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.' {
                    i += 1;
                } else {
                    break;
                }
            }
            TokKind::Number
        } else {
            let p = PUNCTS.iter().find(|p| text[i..].starts_with(**p)).ok_or_else(|| Error::at(line, &(c as char).to_string(), "invalid character"))?;
            i += p.len();
            TokKind::Punct
        };
        let s = &text[start..i];
        if s.len() > limits::MAX_TOKEN_LEN {
            return Err(Error::at(line, "", "Token too long"));
        }
        out.push(Token { kind, text: Rc::from(s), line, space, hide: empty.clone() });
        space = false;
    }
    Ok(out)
}

struct Cond {
    /// Esta rama esta activa.
    active: bool,
    /// Alguna rama anterior del grupo ya se tomo.
    taken: bool,
    /// Ya hubo `#else`.
    seen_else: bool,
    /// El grupo entero esta dentro de una rama inactiva.
    outer_skip: bool,
}

struct Pp<'a> {
    macros: HashMap<Rc<str>, Macro>,
    conds: Vec<Cond>,
    out: Vec<Token>,
    pending: Vec<Token>,
    version: Version,
    supported: &'a [&'a str],
    fragment: bool,
    extensions: Vec<String>,
    warnings: Vec<String>,
    invariant_all: bool,
    work: usize,
    /// Desplazamiento de `#line`: linea logica = fisica + delta.
    line_delta: i64,
    seen_code: bool,
}

/// Preprocesa. `supported` son las extensiones de GLSL que la pagina activo en el contexto.
pub fn run(src: &str, fragment: bool, webgl2: bool, supported: &[&str]) -> Result<Output, Error> {
    if src.len() > limits::MAX_SOURCE {
        return Err(Error::msg("shader source too long"));
    }
    let lines = clean(src)?;
    let mut pp = Pp {
        macros: HashMap::new(),
        conds: Vec::new(),
        out: Vec::new(),
        pending: Vec::new(),
        version: Version::Es100,
        supported,
        fragment,
        extensions: Vec::new(),
        warnings: Vec::new(),
        invariant_all: false,
        work: 0,
        line_delta: 0,
        seen_code: false,
    };
    let mut first = true;
    let mut tokenized = Vec::with_capacity(lines.len());
    for (text, line) in &lines {
        tokenized.push(Line { tokens: tokenize(text, *line)? });
    }
    // #version: debe ser lo primero.
    for l in &tokenized {
        if l.tokens.is_empty() {
            continue;
        }
        if l.tokens[0].is("#") && l.tokens.get(1).is_some_and(|t| &*t.text == "version") {
            let t = &l.tokens;
            let ln = t[0].line;
            match (t.get(2).map(|t| &*t.text), t.get(3).map(|t| &*t.text), t.len()) {
                (Some("100"), None, 3) => pp.version = Version::Es100,
                (Some("300"), Some("es"), 4) if webgl2 => pp.version = Version::Es300,
                (Some(v), ..) => return Err(Error::at(ln, v, "version number not supported")),
                _ => return Err(Error::at(ln, "", "invalid version directive")),
            }
        }
        break;
    }
    if pp.version == Version::Es100 && !webgl2 {
        // WebGL 1: ningun token de mas de 256 caracteres.
        for l in &tokenized {
            if let Some(t) = l.tokens.iter().find(|t| t.text.len() > limits::MAX_IDENT_ES1) {
                return Err(Error::at(t.line, "", "Token too long"));
            }
        }
    }
    pp.predefine();
    for l in tokenized {
        let Some(t0) = l.tokens.first() else { continue };
        if t0.is("#") {
            let was_first = first;
            first = false;
            pp.flush()?;
            pp.directive(l.tokens, was_first)?;
        } else {
            first = false;
            if pp.skipping() {
                continue;
            }
            pp.seen_code = true;
            let delta = pp.line_delta;
            pp.pending.extend(l.tokens.into_iter().map(|mut t| {
                t.line = (t.line as i64 + delta).clamp(0, u32::MAX as i64) as u32;
                t
            }));
            if pp.pending.len() > limits::MAX_TOKENS {
                return Err(Error::msg("too many tokens"));
            }
        }
    }
    pp.flush()?;
    if !pp.conds.is_empty() {
        return Err(Error::msg("unexpected end of file found in conditional block"));
    }
    Ok(Output { version: pp.version, tokens: pp.out, extensions: pp.extensions, warnings: pp.warnings, invariant_all: pp.invariant_all, webgl2 })
}

fn number_token(text: &str, line: u32) -> Token {
    Token { kind: TokKind::Number, text: Rc::from(text), line, space: true, hide: Rc::from(Vec::new()) }
}

impl Pp<'_> {
    fn predefine(&mut self) {
        let v = if self.version == Version::Es300 { "300" } else { "100" };
        let mut defs: Vec<(&str, &str)> = vec![("GL_ES", "1"), ("__VERSION__", v), ("GL_FRAGMENT_PRECISION_HIGH", "1")];
        for e in super::EXTENSIONS {
            if self.supported.contains(e) && super::extension_in_version(e, self.version) {
                defs.push((e, "1"));
            }
        }
        for (n, val) in defs {
            self.macros.insert(Rc::from(n), Macro { params: None, body: vec![number_token(val, 0)], predefined: true });
        }
        for n in ["__LINE__", "__FILE__"] {
            self.macros.insert(Rc::from(n), Macro { params: None, body: Vec::new(), predefined: true });
        }
    }

    fn skipping(&self) -> bool {
        self.conds.last().is_some_and(|c| !c.active || c.outer_skip)
    }

    fn flush(&mut self) -> Result<(), Error> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let toks = std::mem::take(&mut self.pending);
        let expanded = self.expand(toks, 0)?;
        if self.out.len() + expanded.len() > limits::MAX_TOKENS {
            return Err(Error::msg("too many tokens"));
        }
        self.out.extend(expanded);
        Ok(())
    }

    fn directive(&mut self, t: Vec<Token>, first: bool) -> Result<(), Error> {
        let line = (t[0].line as i64 + self.line_delta).clamp(0, u32::MAX as i64) as u32;
        let Some(name) = t.get(1) else { return Ok(()) };
        let name_s = name.text.clone();
        let rest = &t[2..];
        let skipping = self.skipping();
        match &*name_s {
            "if" | "ifdef" | "ifndef" => {
                if self.conds.len() >= limits::MAX_COND_DEPTH {
                    return Err(Error::at(line, "", "conditional nesting too deep"));
                }
                let active = if skipping {
                    false
                } else if &*name_s == "if" {
                    self.eval_if(rest, line)? != 0
                } else {
                    let [id] = rest else { return Err(Error::at(line, &name_s, "unexpected token after conditional expression")) };
                    if id.kind != TokKind::Ident {
                        return Err(Error::at(line, &id.text, "unexpected token"));
                    }
                    self.macros.contains_key(&id.text) == (&*name_s == "ifdef")
                };
                self.conds.push(Cond { active, taken: active, seen_else: false, outer_skip: skipping });
            }
            "elif" => {
                let Some(c) = self.conds.last() else { return Err(Error::at(line, "elif", "unexpected #elif found without #if")) };
                if c.seen_else {
                    return Err(Error::at(line, "elif", "#elif after #else"));
                }
                let (outer, taken) = (c.outer_skip, c.taken);
                let active = if outer || taken { false } else { self.eval_if(rest, line)? != 0 };
                let c = self.conds.last_mut().expect("hay grupo");
                c.active = active;
                c.taken |= active;
            }
            "else" => {
                let Some(c) = self.conds.last_mut() else { return Err(Error::at(line, "else", "unexpected #else found without #if")) };
                if c.seen_else {
                    return Err(Error::at(line, "else", "#else after #else"));
                }
                if !rest.is_empty() && !c.outer_skip {
                    return Err(Error::at(line, "else", "unexpected token after conditional expression"));
                }
                c.seen_else = true;
                c.active = !c.taken;
                c.taken = true;
            }
            "endif" => {
                if self.conds.pop().is_none() {
                    return Err(Error::at(line, "endif", "unexpected #endif found without #if"));
                }
                if !rest.is_empty() && !skipping {
                    return Err(Error::at(line, "endif", "unexpected token after conditional expression"));
                }
            }
            _ if skipping => {}
            "define" => self.define(rest, line)?,
            "undef" => {
                let [id] = rest else { return Err(Error::at(line, "undef", "invalid #undef")) };
                if id.kind != TokKind::Ident {
                    return Err(Error::at(line, &id.text, "invalid macro name"));
                }
                if let Some(m) = self.macros.get(&id.text)
                    && m.predefined
                {
                    return Err(Error::at(line, &id.text, "predefined macro undefined"));
                }
                self.macros.remove(&id.text);
            }
            "error" => {
                let msg: Vec<&str> = rest.iter().map(|t| &*t.text).collect();
                return Err(Error::at(line, "#error", &msg.join(" ")));
            }
            "pragma" => {
                let s: String = rest.iter().map(|t| &*t.text).collect();
                if s == "STDGLinvariant(all)" {
                    if self.version == Version::Es300 && self.fragment {
                        return Err(Error::at(line, "invariant", "#pragma STDGL invariant(all) can not be used in fragment shader"));
                    }
                    self.invariant_all = true;
                }
            }
            "extension" => self.extension(rest, line)?,
            "version" => {
                if !first {
                    return Err(Error::at(line, "version", "#version directive must occur before anything else, except for comments and white space"));
                }
            }
            "line" => {
                let toks = self.expand(rest.to_vec(), 0)?;
                let num = |t: &Token| -> Result<i64, Error> {
                    if t.kind != TokKind::Number {
                        return Err(Error::at(line, &t.text, "invalid line number"));
                    }
                    parse_pp_int(&t.text).ok_or_else(|| Error::at(line, &t.text, "invalid line number"))
                };
                match toks.as_slice() {
                    [n] | [n, _] => {
                        let n = num(n)?;
                        if toks.len() == 2 {
                            num(&toks[1])?;
                        }
                        // La linea siguiente pasa a ser `n`.
                        self.line_delta = n - (t[0].line as i64 + 1);
                    }
                    _ => return Err(Error::at(line, "line", "invalid line directive")),
                }
            }
            _ => return Err(Error::at(line, &name_s, "invalid directive name")),
        }
        Ok(())
    }

    fn extension(&mut self, rest: &[Token], line: u32) -> Result<(), Error> {
        let [name, colon, beh] = rest else { return Err(Error::at(line, "extension", "invalid extension directive")) };
        if name.kind != TokKind::Ident || !colon.is(":") {
            return Err(Error::at(line, &name.text, "invalid extension directive"));
        }
        let b = match &*beh.text {
            "require" => Behavior::Require,
            "enable" => Behavior::Enable,
            "warn" => Behavior::Warn,
            "disable" => Behavior::Disable,
            other => return Err(Error::at(line, other, "invalid extension behavior")),
        };
        if self.seen_code && self.version == Version::Es300 {
            return Err(Error::at(line, "extension", "#extension directive must occur before any non-preprocessor tokens in ESSL3"));
        }
        if &*name.text == "all" {
            if matches!(b, Behavior::Require | Behavior::Enable) {
                return Err(Error::at(line, "all", "extension 'all' cannot have 'require' or 'enable' behavior"));
            }
            if b == Behavior::Disable {
                self.extensions.clear();
            }
            return Ok(());
        }
        let ok = super::EXTENSIONS.contains(&&*name.text) && self.supported.contains(&&*name.text) && super::extension_in_version(&name.text, self.version);
        if !ok {
            if b == Behavior::Require {
                return Err(Error::at(line, &name.text, "extension is not supported"));
            }
            self.warnings.push(format!("WARNING: 0:{line}: '{}' : extension is not supported", name.text));
            return Ok(());
        }
        let n = name.text.to_string();
        self.extensions.retain(|e| *e != n);
        if b != Behavior::Disable {
            self.extensions.push(n);
        }
        Ok(())
    }

    fn define(&mut self, rest: &[Token], line: u32) -> Result<(), Error> {
        let Some(name) = rest.first() else { return Err(Error::at(line, "define", "invalid macro name")) };
        if name.kind != TokKind::Ident {
            return Err(Error::at(line, &name.text, "invalid macro name"));
        }
        if name.text.starts_with("GL_") {
            return Err(Error::at(line, &name.text, "macro names beginning with \"GL_\" are reserved"));
        }
        if name.text.contains("__") {
            if self.version == Version::Es300 || &*name.text == "__LINE__" || &*name.text == "__FILE__" || &*name.text == "__VERSION__" {
                return Err(Error::at(line, &name.text, "macro names containing \"__\" are reserved"));
            }
            self.warnings
                .push(format!("WARNING: 0:{line}: '{}' : macro name with a double underscore is reserved - unintented behavior is possible", name.text));
        }
        if &*name.text == "defined" {
            return Err(Error::at(line, "defined", "invalid macro name"));
        }
        let mut i = 1;
        let mut params = None;
        if rest.get(1).is_some_and(|t| t.is("(") && !t.space) {
            let mut ps: Vec<Rc<str>> = Vec::new();
            i = 2;
            if rest.get(i).is_some_and(|t| t.is(")")) {
                i += 1;
            } else {
                loop {
                    let Some(p) = rest.get(i) else { return Err(Error::at(line, "define", "unexpected end of macro parameters")) };
                    if p.kind != TokKind::Ident {
                        return Err(Error::at(line, &p.text, "invalid macro parameter"));
                    }
                    if ps.contains(&p.text) {
                        return Err(Error::at(line, &p.text, "macro redefinition: duplicate parameter"));
                    }
                    if ps.len() >= limits::MAX_MACRO_PARAMS {
                        return Err(Error::at(line, &p.text, "too many macro parameters"));
                    }
                    ps.push(p.text.clone());
                    i += 1;
                    match rest.get(i) {
                        Some(t) if t.is(",") => i += 1,
                        Some(t) if t.is(")") => {
                            i += 1;
                            break;
                        }
                        _ => return Err(Error::at(line, "define", "invalid macro parameter list")),
                    }
                }
            }
            params = Some(ps);
        }
        let body: Vec<Token> = rest[i..].to_vec();
        if body.iter().any(|t| t.is("#") || t.is("##")) {
            return Err(Error::at(line, "#", "unexpected token in macro body"));
        }
        let m = Macro { params, body, predefined: false };
        if let Some(old) = self.macros.get(&name.text) {
            if old.predefined {
                return Err(Error::at(line, &name.text, "predefined macro redefined"));
            }
            if !old.same(&m) {
                return Err(Error::at(line, &name.text, "macro redefined"));
            }
        }
        if self.macros.len() >= limits::MAX_MACROS {
            return Err(Error::at(line, &name.text, "too many macros"));
        }
        self.macros.insert(name.text.clone(), m);
        Ok(())
    }

    /// Expande macros (algoritmo de Prosser: conjuntos de ocultacion por token).
    fn expand(&mut self, toks: Vec<Token>, depth: usize) -> Result<Vec<Token>, Error> {
        if depth > limits::MAX_MACRO_DEPTH {
            return Err(Error::msg("macro expansion too deep"));
        }
        let mut q: VecDeque<Token> = toks.into();
        let mut out = Vec::new();
        while let Some(t) = q.pop_front() {
            self.work += 1;
            if self.work > limits::MAX_PP_WORK || out.len() + q.len() > limits::MAX_TOKENS {
                return Err(Error::at(t.line, "", "macro expansion too complex"));
            }
            if t.kind != TokKind::Ident || t.hide.contains(&t.text) {
                out.push(t);
                continue;
            }
            if &*t.text == "__LINE__" {
                out.push(Token { kind: TokKind::Number, text: Rc::from(t.line.to_string()), line: t.line, space: t.space, hide: t.hide.clone() });
                continue;
            }
            if &*t.text == "__FILE__" {
                out.push(Token { kind: TokKind::Number, text: Rc::from("0"), line: t.line, space: t.space, hide: t.hide.clone() });
                continue;
            }
            let Some(m) = self.macros.get(&t.text).cloned() else {
                out.push(t);
                continue;
            };
            let line = t.line;
            match &m.params {
                None => {
                    let hide = with(&t.hide, &t.text);
                    for (k, b) in m.body.iter().enumerate().rev() {
                        let mut b = b.clone();
                        b.line = line;
                        b.hide = union(&b.hide, &hide);
                        if k == 0 {
                            b.space = t.space;
                        }
                        q.push_front(b);
                    }
                }
                Some(params) => {
                    if !q.front().is_some_and(|n| n.is("(")) {
                        out.push(t);
                        continue;
                    }
                    q.pop_front();
                    let mut args: Vec<Vec<Token>> = vec![Vec::new()];
                    let mut level = 0usize;
                    let rparen;
                    loop {
                        let Some(a) = q.pop_front() else { return Err(Error::at(line, &t.text, "unexpected end of input in macro invocation")) };
                        if a.is("(") {
                            level += 1;
                        } else if a.is(")") {
                            if level == 0 {
                                rparen = a;
                                break;
                            }
                            level -= 1;
                        } else if a.is(",") && level == 0 {
                            args.push(Vec::new());
                            continue;
                        }
                        args.last_mut().expect("hay argumento").push(a);
                    }
                    if params.is_empty() && args.len() == 1 && args[0].is_empty() {
                        args.clear();
                    }
                    if args.len() != params.len() {
                        let msg = if args.len() < params.len() { "macro has too few arguments" } else { "macro has too many arguments" };
                        return Err(Error::at(line, &t.text, msg));
                    }
                    let hide = with(&inter(&t.hide, &rparen.hide), &t.text);
                    let mut expanded: Vec<Option<Vec<Token>>> = vec![None; args.len()];
                    let mut subst: Vec<Token> = Vec::new();
                    for b in &m.body {
                        if b.kind == TokKind::Ident
                            && let Some(pi) = params.iter().position(|p| *p == b.text)
                        {
                            if expanded[pi].is_none() {
                                let a = std::mem::take(&mut args[pi]);
                                expanded[pi] = Some(self.expand(a, depth + 1)?);
                            }
                            let e = expanded[pi].as_ref().expect("expandido");
                            for (k, x) in e.iter().enumerate() {
                                let mut x = x.clone();
                                if k == 0 {
                                    x.space = b.space;
                                }
                                subst.push(x);
                            }
                            continue;
                        }
                        subst.push(b.clone());
                    }
                    if subst.len() > limits::MAX_TOKENS {
                        return Err(Error::at(line, &t.text, "macro expansion too complex"));
                    }
                    for (k, mut s) in subst.into_iter().enumerate().rev() {
                        s.line = line;
                        s.hide = union(&s.hide, &hide);
                        if k == 0 {
                            s.space = t.space;
                        }
                        q.push_front(s);
                    }
                }
            }
        }
        Ok(out)
    }

    fn eval_if(&mut self, rest: &[Token], line: u32) -> Result<i64, Error> {
        // `defined` antes de expandir.
        let mut pre = Vec::new();
        let mut i = 0;
        while i < rest.len() {
            let t = &rest[i];
            if t.kind == TokKind::Ident && &*t.text == "defined" {
                let (name, adv) = match (rest.get(i + 1), rest.get(i + 2), rest.get(i + 3)) {
                    (Some(p), Some(n), Some(c)) if p.is("(") && c.is(")") && n.kind == TokKind::Ident => (n, 4),
                    (Some(n), ..) if n.kind == TokKind::Ident => (n, 2),
                    _ => return Err(Error::at(line, "defined", "unexpected token after defined")),
                };
                let v = if self.macros.contains_key(&name.text) { "1" } else { "0" };
                pre.push(number_token(v, line));
                i += adv;
                continue;
            }
            pre.push(t.clone());
            i += 1;
        }
        let toks = self.expand(pre, 0)?;
        if toks.is_empty() {
            return Err(Error::at(line, "if", "no expression in #if"));
        }
        let mut p = IfExpr { t: &toks, i: 0, line, depth: 0 };
        let v = p.ternary()?;
        if p.i != toks.len() {
            return Err(Error::at(line, &toks[p.i].text, "unexpected token after conditional expression"));
        }
        Ok(v)
    }
}

fn with(h: &Rc<[Rc<str>]>, n: &Rc<str>) -> Rc<[Rc<str>]> {
    if h.contains(n) {
        return h.clone();
    }
    let mut v = h.to_vec();
    v.push(n.clone());
    Rc::from(v)
}
fn union(a: &Rc<[Rc<str>]>, b: &Rc<[Rc<str>]>) -> Rc<[Rc<str>]> {
    if a.is_empty() {
        return b.clone();
    }
    let mut v = a.to_vec();
    for x in b.iter() {
        if !v.contains(x) {
            v.push(x.clone());
        }
    }
    Rc::from(v)
}
fn inter(a: &Rc<[Rc<str>]>, b: &Rc<[Rc<str>]>) -> Rc<[Rc<str>]> {
    Rc::from(a.iter().filter(|x| b.contains(x)).cloned().collect::<Vec<_>>())
}

/// Entero de una directiva: decimal, octal o hexadecimal, sin sufijo.
fn parse_pp_int(s: &str) -> Option<i64> {
    let v = if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(h, 16).ok()?
    } else if s.len() > 1 && s.starts_with('0') {
        u64::from_str_radix(&s[1..], 8).ok()?
    } else {
        s.parse::<u64>().ok()?
    };
    if v > i32::MAX as u64 + 1 { None } else { Some(v as i64) }
}

struct IfExpr<'a> {
    t: &'a [Token],
    i: usize,
    line: u32,
    depth: usize,
}

impl IfExpr<'_> {
    fn err<T>(&self, msg: &str) -> Result<T, Error> {
        let tok = self.t.get(self.i).map_or("", |t| &t.text);
        Err(Error::at(self.line, tok, msg))
    }
    fn peek(&self, p: &str) -> bool {
        self.t.get(self.i).is_some_and(|t| t.is(p))
    }
    fn ternary(&mut self) -> Result<i64, Error> {
        self.depth += 1;
        if self.depth > 64 {
            return self.err("expression too complex");
        }
        let c = self.binary(0)?;
        let r = if self.peek("?") {
            self.i += 1;
            let a = self.ternary()?;
            if !self.peek(":") {
                return self.err("expected ':'");
            }
            self.i += 1;
            let b = self.ternary()?;
            if c != 0 { a } else { b }
        } else {
            c
        };
        self.depth -= 1;
        Ok(r)
    }
    fn binary(&mut self, min: u8) -> Result<i64, Error> {
        let mut l = self.unary()?;
        while let Some(t) = self.t.get(self.i) {
            if t.kind != TokKind::Punct {
                break;
            }
            let prec = match &*t.text {
                "||" => 1,
                "&&" => 2,
                "|" => 3,
                "^" => 4,
                "&" => 5,
                "==" | "!=" => 6,
                "<" | ">" | "<=" | ">=" => 7,
                "<<" | ">>" => 8,
                "+" | "-" => 9,
                "*" | "/" | "%" => 10,
                _ => break,
            };
            if prec <= min {
                break;
            }
            let op = t.text.clone();
            self.i += 1;
            let r = self.binary(prec)?;
            let wrap = |v: i64| v as i32 as i64;
            l = match &*op {
                "||" => (l != 0 || r != 0) as i64,
                "&&" => (l != 0 && r != 0) as i64,
                "|" => l | r,
                "^" => l ^ r,
                "&" => l & r,
                "==" => (l == r) as i64,
                "!=" => (l != r) as i64,
                "<" => (l < r) as i64,
                ">" => (l > r) as i64,
                "<=" => (l <= r) as i64,
                ">=" => (l >= r) as i64,
                "<<" => {
                    if !(0..32).contains(&r) {
                        return self.err("invalid shift");
                    }
                    wrap(l << r)
                }
                ">>" => {
                    if !(0..32).contains(&r) {
                        return self.err("invalid shift");
                    }
                    l >> r
                }
                "+" => wrap(l.wrapping_add(r)),
                "-" => wrap(l.wrapping_sub(r)),
                "*" => wrap(l.wrapping_mul(r)),
                "/" | "%" => {
                    if r == 0 {
                        return self.err("division by zero");
                    }
                    if &*op == "/" { wrap(l.wrapping_div(r)) } else { wrap(l.wrapping_rem(r)) }
                }
                _ => unreachable!(),
            };
        }
        Ok(l)
    }
    fn unary(&mut self) -> Result<i64, Error> {
        let Some(t) = self.t.get(self.i) else { return self.err("unexpected end of expression") };
        self.depth += 1;
        if self.depth > 128 {
            return self.err("expression too complex");
        }
        let r = match (t.kind, &*t.text) {
            (TokKind::Punct, "+") => {
                self.i += 1;
                self.unary()?
            }
            (TokKind::Punct, "-") => {
                self.i += 1;
                (self.unary()?.wrapping_neg()) as i32 as i64
            }
            (TokKind::Punct, "~") => {
                self.i += 1;
                !self.unary()?
            }
            (TokKind::Punct, "!") => {
                self.i += 1;
                (self.unary()? == 0) as i64
            }
            (TokKind::Punct, "(") => {
                self.i += 1;
                let v = self.ternary()?;
                if !self.peek(")") {
                    return self.err("expected ')'");
                }
                self.i += 1;
                v
            }
            (TokKind::Number, s) => {
                let Some(v) = parse_pp_int(s) else { return self.err("invalid integer constant expression") };
                self.i += 1;
                v
            }
            (TokKind::Ident, _) => return self.err("unexpected token in preprocessor conditional"),
            _ => return self.err("unexpected token in preprocessor conditional"),
        };
        self.depth -= 1;
        Ok(r)
    }
}
