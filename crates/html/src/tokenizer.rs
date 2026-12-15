//! Tokenizador del HTML Standard (13.2.5), con todos los estados.
//!
//! Es una maquina de estados que consume un caracter cada vez y puede detenerse en cualquier
//! punto por falta de entrada: el resultado no depende de como llegue troceado el texto. Los
//! estados que necesitan mirar por delante (declaraciones, `PUBLIC`/`SYSTEM`, referencias con
//! nombre) esperan sin consumir hasta tener caracteres suficientes o el fin del fichero.

use std::collections::{HashSet, VecDeque};

use crate::entities;
use crate::input::Input;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attr {
    pub name: String,
    pub value: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tag {
    pub name: String,
    pub attrs: Vec<Attr>,
    pub self_closing: bool,
}

impl Tag {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|a| a.name == name).map(|a| a.value.as_str())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Doctype {
    pub name: Option<String>,
    pub public_id: Option<String>,
    pub system_id: Option<String>,
    pub force_quirks: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    Doctype(Doctype),
    StartTag(Tag),
    EndTag(Tag),
    Comment(String),
    ProcessingInstruction { target: String, data: String },
    /// Tirada de caracteres sin U+0000.
    Chars(String),
    /// Un U+0000 del estado de datos o de una seccion CDATA.
    Null,
    Eof,
}

/// Estados del tokenizador.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Data,
    Rcdata,
    Rawtext,
    ScriptData,
    Plaintext,
    TagOpen,
    EndTagOpen,
    TagName,
    RcdataLessThan,
    RcdataEndTagOpen,
    RcdataEndTagName,
    RawtextLessThan,
    RawtextEndTagOpen,
    RawtextEndTagName,
    ScriptDataLessThan,
    ScriptDataEndTagOpen,
    ScriptDataEndTagName,
    ScriptDataEscapeStart,
    ScriptDataEscapeStartDash,
    ScriptDataEscaped,
    ScriptDataEscapedDash,
    ScriptDataEscapedDashDash,
    ScriptDataEscapedLessThan,
    ScriptDataEscapedEndTagOpen,
    ScriptDataEscapedEndTagName,
    ScriptDataDoubleEscapeStart,
    ScriptDataDoubleEscaped,
    ScriptDataDoubleEscapedDash,
    ScriptDataDoubleEscapedDashDash,
    ScriptDataDoubleEscapedLessThan,
    ScriptDataDoubleEscapeEnd,
    BeforeAttributeName,
    AttributeName,
    AfterAttributeName,
    BeforeAttributeValue,
    AttributeValueDoubleQuoted,
    AttributeValueSingleQuoted,
    AttributeValueUnquoted,
    AfterAttributeValueQuoted,
    SelfClosingStartTag,
    BogusComment,
    MarkupDeclarationOpen,
    CommentStart,
    CommentStartDash,
    Comment,
    CommentLessThan,
    CommentLessThanBang,
    CommentLessThanBangDash,
    CommentLessThanBangDashDash,
    CommentEndDash,
    CommentEnd,
    CommentEndBang,
    Doctype,
    BeforeDoctypeName,
    DoctypeName,
    AfterDoctypeName,
    AfterDoctypePublicKeyword,
    BeforeDoctypePublicIdentifier,
    DoctypePublicIdentifierDoubleQuoted,
    DoctypePublicIdentifierSingleQuoted,
    AfterDoctypePublicIdentifier,
    BetweenDoctypePublicAndSystemIdentifiers,
    AfterDoctypeSystemKeyword,
    BeforeDoctypeSystemIdentifier,
    DoctypeSystemIdentifierDoubleQuoted,
    DoctypeSystemIdentifierSingleQuoted,
    AfterDoctypeSystemIdentifier,
    BogusDoctype,
    CdataSection,
    CdataSectionBracket,
    CdataSectionEnd,
    ProcessingInstructionOpen,
    ProcessingInstructionTarget,
    AfterProcessingInstructionTarget,
    ProcessingInstructionData,
    ProcessingInstructionQuestionable,
    CharacterReference,
    NamedCharacterReference,
    AmbiguousAmpersand,
    NumericCharacterReference,
    HexadecimalCharacterReferenceStart,
    HexadecimalCharacterReference,
    DecimalCharacterReference,
    NumericCharacterReferenceEnd,
}

/// Resultado de hacer avanzar el tokenizador.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Run {
    /// Hay al menos un token en la cola.
    Token,
    /// No hay caracteres disponibles (falta entrada o se llego al punto de insercion).
    Starved,
}

/// A partir de este numero de atributos la busqueda de duplicados usa un conjunto.
const ATTR_SET_THRESHOLD: usize = 16;

pub struct Tokenizer {
    state: State,
    return_state: State,
    queue: VecDeque<Token>,
    chars: String,
    tag: Tag,
    tag_is_end: bool,
    attr_name: String,
    attr_value: String,
    attr_active: bool,
    attr_dup: bool,
    attr_set: Option<HashSet<String>>,
    comment: String,
    doctype: Doctype,
    temp: String,
    pi_target: String,
    pi_data: String,
    char_ref_code: u32,
    last_start_tag: Option<String>,
    eof_emitted: bool,
    /// El nodo actual ajustado no esta en el espacio de nombres HTML (permite CDATA).
    pub(crate) allow_cdata: bool,
    look: Vec<char>,
}

impl Default for Tokenizer {
    fn default() -> Self {
        Self::new()
    }
}

fn is_ws(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0C' | ' ')
}

impl Tokenizer {
    pub fn new() -> Self {
        Self {
            state: State::Data,
            return_state: State::Data,
            queue: VecDeque::new(),
            chars: String::new(),
            tag: Tag::default(),
            tag_is_end: false,
            attr_name: String::new(),
            attr_value: String::new(),
            attr_active: false,
            attr_dup: false,
            attr_set: None,
            comment: String::new(),
            doctype: Doctype::default(),
            temp: String::new(),
            pi_target: String::new(),
            pi_data: String::new(),
            char_ref_code: 0,
            last_start_tag: None,
            eof_emitted: false,
            allow_cdata: false,
            look: Vec::new(),
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn set_state(&mut self, s: State) {
        self.state = s;
    }

    pub fn set_last_start_tag(&mut self, name: Option<&str>) {
        self.last_start_tag = name.map(str::to_owned);
    }

    pub(crate) fn pop_token(&mut self) -> Option<Token> {
        self.queue.pop_front()
    }

    pub(crate) fn has_tokens(&self) -> bool {
        !self.queue.is_empty()
    }

    pub(crate) fn eof_emitted(&self) -> bool {
        self.eof_emitted
    }

    // ---- Emision ----

    fn flush_chars(&mut self) {
        if !self.chars.is_empty() {
            self.queue.push_back(Token::Chars(std::mem::take(&mut self.chars)));
        }
    }

    fn emit(&mut self, t: Token) {
        self.flush_chars();
        self.queue.push_back(t);
    }

    fn emit_char(&mut self, c: char) {
        if c == '\0' {
            self.emit(Token::Null);
        } else {
            self.chars.push(c);
        }
    }

    fn emit_str(&mut self, s: &str) {
        self.chars.push_str(s);
    }

    fn emit_eof(&mut self) {
        self.emit(Token::Eof);
        self.eof_emitted = true;
    }

    fn new_tag(&mut self, end: bool) {
        self.tag = Tag::default();
        self.tag_is_end = end;
        self.attr_active = false;
        self.attr_set = None;
    }

    fn finish_attr(&mut self) {
        if !self.attr_active {
            return;
        }
        self.attr_active = false;
        let name = std::mem::take(&mut self.attr_name);
        let value = std::mem::take(&mut self.attr_value);
        if self.attr_dup {
            return;
        }
        if let Some(set) = &mut self.attr_set {
            set.insert(name.clone());
        }
        self.tag.attrs.push(Attr { name, value });
    }

    fn start_attr(&mut self) {
        self.finish_attr();
        self.attr_active = true;
        self.attr_dup = false;
        self.attr_name.clear();
        self.attr_value.clear();
    }

    /// Al salir del estado de nombre de atributo se comprueba si esta repetido.
    fn check_dup(&mut self) {
        if !self.attr_active {
            return;
        }
        if self.attr_set.is_none() && self.tag.attrs.len() >= ATTR_SET_THRESHOLD {
            self.attr_set = Some(self.tag.attrs.iter().map(|a| a.name.clone()).collect());
        }
        self.attr_dup = match &self.attr_set {
            Some(set) => set.contains(&self.attr_name),
            None => self.tag.attrs.iter().any(|a| a.name == self.attr_name),
        };
    }

    fn emit_tag(&mut self) {
        self.finish_attr();
        let tag = std::mem::take(&mut self.tag);
        self.attr_set = None;
        if self.tag_is_end {
            self.emit(Token::EndTag(Tag { name: tag.name, attrs: Vec::new(), self_closing: tag.self_closing }));
        } else {
            self.last_start_tag = Some(tag.name.clone());
            self.emit(Token::StartTag(tag));
        }
    }

    fn emit_comment(&mut self) {
        let c = std::mem::take(&mut self.comment);
        self.emit(Token::Comment(c));
    }

    fn emit_doctype(&mut self) {
        let d = std::mem::take(&mut self.doctype);
        self.emit(Token::Doctype(d));
    }

    fn appropriate(&self) -> bool {
        self.last_start_tag.as_deref() == Some(self.tag.name.as_str())
    }

    fn in_attribute(&self) -> bool {
        matches!(
            self.return_state,
            State::AttributeValueDoubleQuoted
                | State::AttributeValueSingleQuoted
                | State::AttributeValueUnquoted
        )
    }

    fn flush_char_ref(&mut self) {
        let temp = std::mem::take(&mut self.temp);
        if self.in_attribute() {
            self.attr_value.push_str(&temp);
        } else {
            for c in temp.chars() {
                self.emit_char(c);
            }
        }
    }

    // ---- Bucle principal ----

    /// Avanza hasta tener algun token en la cola o quedarse sin caracteres.
    pub(crate) fn run(&mut self, input: &mut Input) -> Run {
        loop {
            if !self.queue.is_empty() {
                return Run::Token;
            }
            if self.eof_emitted {
                return Run::Starved;
            }
            if self.fast_path(input) {
                continue;
            }
            match self.state {
                State::MarkupDeclarationOpen => {
                    if self.markup_declaration_open(input) {
                        continue;
                    }
                    return self.starve();
                }
                State::AfterDoctypeName => {
                    if self.after_doctype_name(input) {
                        continue;
                    }
                    return self.starve();
                }
                State::NamedCharacterReference => {
                    if self.named_char_ref(input) {
                        continue;
                    }
                    return self.starve();
                }
                _ => {}
            }
            let c = match input.peek() {
                Some(c) => Some(c),
                None if input.at_eof() => None,
                None => return self.starve(),
            };
            if self.step(c) && c.is_some() {
                input.advance();
            }
        }
    }

    fn starve(&mut self) -> Run {
        self.flush_chars();
        if self.queue.is_empty() { Run::Starved } else { Run::Token }
    }

    fn fast_path(&mut self, input: &mut Input) -> bool {
        match self.state {
            State::Data | State::Rcdata => input.take_run(b"<&", &mut self.chars),
            State::Rawtext | State::ScriptData => input.take_run(b"<", &mut self.chars),
            State::Plaintext => input.take_run(b"", &mut self.chars),
            State::AttributeValueDoubleQuoted => input.take_run(b"\"&", &mut self.attr_value),
            State::AttributeValueSingleQuoted => input.take_run(b"'&", &mut self.attr_value),
            State::Comment => input.take_run(b"<-", &mut self.comment),
            State::ScriptDataEscaped | State::ScriptDataDoubleEscaped => {
                input.take_run(b"<-", &mut self.chars)
            }
            _ => false,
        }
    }

    /// No llegara mas texto visible: se puede decidir sin esperar.
    fn eof_ready(input: &mut Input) -> bool {
        input.is_finished() && !input.has_marker()
    }

    fn markup_declaration_open(&mut self, input: &mut Input) -> bool {
        let mut look = std::mem::take(&mut self.look);
        let starved = input.lookahead(7, &mut look);
        let s: String = look.iter().collect();
        let eof = starved && Self::eof_ready(input);
        let could_be = |full: &str, ci: bool| {
            s.len() < full.len()
                && if ci {
                    full[..s.len()].eq_ignore_ascii_case(&s)
                } else {
                    full.starts_with(s.as_str())
                }
        };
        self.look = look;
        if s.starts_with("--") {
            input.skip(2);
            self.comment.clear();
            self.state = State::CommentStart;
            return true;
        }
        if starved && !eof && (could_be("--", false) || could_be("DOCTYPE", true) || could_be("[CDATA[", false)) {
            return false;
        }
        if s.len() >= 7 && s[..7].eq_ignore_ascii_case("doctype") {
            input.skip(7);
            self.state = State::Doctype;
        } else if s == "[CDATA[" {
            input.skip(7);
            if self.allow_cdata {
                self.state = State::CdataSection;
            } else {
                self.comment = "[CDATA[".to_owned();
                self.state = State::BogusComment;
            }
        } else {
            self.comment.clear();
            self.state = State::BogusComment;
        }
        true
    }

    fn after_doctype_name(&mut self, input: &mut Input) -> bool {
        let mut look = std::mem::take(&mut self.look);
        let starved = input.lookahead(6, &mut look);
        let s: String = look.iter().collect();
        self.look = look;
        let eof = starved && Self::eof_ready(input);
        match look_first(&s) {
            None if eof => {
                self.doctype.force_quirks = true;
                self.emit_doctype();
                self.emit_eof();
                return true;
            }
            None => return false,
            Some(c) if is_ws(c) => {
                input.skip(1);
                return true;
            }
            Some('>') => {
                input.skip(1);
                self.state = State::Data;
                self.emit_doctype();
                return true;
            }
            _ => {}
        }
        let could = |kw: &str| s.len() < 6 && kw[..s.len()].eq_ignore_ascii_case(&s);
        if starved && !eof && (could("PUBLIC") || could("SYSTEM")) {
            return false;
        }
        if s.len() >= 6 && s[..6].eq_ignore_ascii_case("public") {
            input.skip(6);
            self.state = State::AfterDoctypePublicKeyword;
        } else if s.len() >= 6 && s[..6].eq_ignore_ascii_case("system") {
            input.skip(6);
            self.state = State::AfterDoctypeSystemKeyword;
        } else {
            self.doctype.force_quirks = true;
            self.state = State::BogusDoctype;
        }
        true
    }

    fn named_char_ref(&mut self, input: &mut Input) -> bool {
        let max = entities::MAX_NAME_LEN + 2;
        let mut look = std::mem::take(&mut self.look);
        let starved = input.lookahead(max, &mut look);
        let run = look.iter().position(|c| !c.is_ascii_alphanumeric()).unwrap_or(look.len());
        if run == look.len() && starved && run <= entities::MAX_NAME_LEN && !Self::eof_ready(input) {
            self.look = look;
            return false;
        }
        let mut bytes: Vec<u8> = look[..run].iter().map(|&c| c as u8).collect();
        if look.get(run) == Some(&';') {
            bytes.push(b';');
        }
        match entities::longest_match(&bytes) {
            Some((len, c1, c2)) => {
                let last_semicolon = bytes[len - 1] == b';';
                let next = look.get(len).copied();
                input.skip(len);
                if self.in_attribute()
                    && !last_semicolon
                    && next.is_some_and(|n| n == '=' || n.is_ascii_alphanumeric())
                {
                    for &b in &bytes[..len] {
                        self.temp.push(b as char);
                    }
                } else {
                    self.temp.clear();
                    self.temp.push(c1);
                    if let Some(c2) = c2 {
                        self.temp.push(c2);
                    }
                }
                self.flush_char_ref();
                self.state = self.return_state;
            }
            None => {
                self.flush_char_ref();
                self.state = State::AmbiguousAmpersand;
            }
        }
        self.look = look;
        true
    }

    /// Procesa un caracter (`None` es fin de fichero). Devuelve si lo consume; si no, el
    /// estado ha cambiado y el mismo caracter se vuelve a procesar.
    fn step(&mut self, c: Option<char>) -> bool {
        use State as S;
        match self.state {
            S::Data => match c {
                Some('&') => {
                    self.return_state = S::Data;
                    self.state = S::CharacterReference;
                }
                Some('<') => self.state = S::TagOpen,
                Some(c) => self.emit_char(c),
                None => self.emit_eof(),
            },
            S::Rcdata | S::Rawtext | S::ScriptData | S::Plaintext => match c {
                Some('&') if self.state == S::Rcdata => {
                    self.return_state = S::Rcdata;
                    self.state = S::CharacterReference;
                }
                Some('<') if self.state != S::Plaintext => {
                    self.state = match self.state {
                        S::Rcdata => S::RcdataLessThan,
                        S::Rawtext => S::RawtextLessThan,
                        _ => S::ScriptDataLessThan,
                    }
                }
                Some('\0') => self.emit_char('\u{FFFD}'),
                Some(c) => self.emit_char(c),
                None => self.emit_eof(),
            },
            S::TagOpen => match c {
                Some('!') => self.state = S::MarkupDeclarationOpen,
                Some('/') => self.state = S::EndTagOpen,
                Some(c) if c.is_ascii_alphabetic() => {
                    self.new_tag(false);
                    self.state = S::TagName;
                    return false;
                }
                Some('?') => {
                    self.temp.clear();
                    self.state = S::ProcessingInstructionOpen;
                }
                None => {
                    self.emit_char('<');
                    self.emit_eof();
                }
                Some(_) => {
                    self.emit_char('<');
                    self.state = S::Data;
                    return false;
                }
            },
            S::EndTagOpen => match c {
                Some(c) if c.is_ascii_alphabetic() => {
                    self.new_tag(true);
                    self.state = S::TagName;
                    return false;
                }
                Some('>') => self.state = S::Data,
                None => {
                    self.emit_str("</");
                    self.emit_eof();
                }
                Some(_) => {
                    self.comment.clear();
                    self.state = S::BogusComment;
                    return false;
                }
            },
            S::TagName => match c {
                Some(c) if is_ws(c) => self.state = S::BeforeAttributeName,
                Some('/') => self.state = S::SelfClosingStartTag,
                Some('>') => {
                    self.state = S::Data;
                    self.emit_tag();
                }
                Some('\0') => self.tag.name.push('\u{FFFD}'),
                Some(c) => self.tag.name.push(c.to_ascii_lowercase()),
                None => self.emit_eof(),
            },
            S::RcdataLessThan | S::RawtextLessThan => {
                let (open, back) = if self.state == S::RcdataLessThan {
                    (S::RcdataEndTagOpen, S::Rcdata)
                } else {
                    (S::RawtextEndTagOpen, S::Rawtext)
                };
                if c == Some('/') {
                    self.temp.clear();
                    self.state = open;
                } else {
                    self.emit_char('<');
                    self.state = back;
                    return false;
                }
            }
            S::RcdataEndTagOpen | S::RawtextEndTagOpen | S::ScriptDataEndTagOpen
            | S::ScriptDataEscapedEndTagOpen => {
                let (name, back) = match self.state {
                    S::RcdataEndTagOpen => (S::RcdataEndTagName, S::Rcdata),
                    S::RawtextEndTagOpen => (S::RawtextEndTagName, S::Rawtext),
                    S::ScriptDataEndTagOpen => (S::ScriptDataEndTagName, S::ScriptData),
                    _ => (S::ScriptDataEscapedEndTagName, S::ScriptDataEscaped),
                };
                if c.is_some_and(|c| c.is_ascii_alphabetic()) {
                    self.new_tag(true);
                    self.state = name;
                } else {
                    self.emit_str("</");
                    self.state = back;
                }
                return false;
            }
            S::RcdataEndTagName | S::RawtextEndTagName | S::ScriptDataEndTagName
            | S::ScriptDataEscapedEndTagName => {
                let back = match self.state {
                    S::RcdataEndTagName => S::Rcdata,
                    S::RawtextEndTagName => S::Rawtext,
                    S::ScriptDataEndTagName => S::ScriptData,
                    _ => S::ScriptDataEscaped,
                };
                match c {
                    Some(c) if is_ws(c) && self.appropriate() => {
                        self.state = S::BeforeAttributeName
                    }
                    Some('/') if self.appropriate() => self.state = S::SelfClosingStartTag,
                    Some('>') if self.appropriate() => {
                        self.state = S::Data;
                        self.emit_tag();
                    }
                    Some(c) if c.is_ascii_alphabetic() => {
                        self.tag.name.push(c.to_ascii_lowercase());
                        self.temp.push(c);
                    }
                    _ => {
                        self.emit_str("</");
                        let t = std::mem::take(&mut self.temp);
                        self.emit_str(&t);
                        self.state = back;
                        return false;
                    }
                }
            }
            S::ScriptDataLessThan => match c {
                Some('/') => {
                    self.temp.clear();
                    self.state = S::ScriptDataEndTagOpen;
                }
                Some('!') => {
                    self.state = S::ScriptDataEscapeStart;
                    self.emit_str("<!");
                }
                _ => {
                    self.emit_char('<');
                    self.state = S::ScriptData;
                    return false;
                }
            },
            S::ScriptDataEscapeStart | S::ScriptDataEscapeStartDash => {
                if c == Some('-') {
                    self.state = if self.state == S::ScriptDataEscapeStart {
                        S::ScriptDataEscapeStartDash
                    } else {
                        S::ScriptDataEscapedDashDash
                    };
                    self.emit_char('-');
                } else {
                    self.state = S::ScriptData;
                    return false;
                }
            }
            S::ScriptDataEscaped | S::ScriptDataEscapedDash | S::ScriptDataEscapedDashDash => {
                match c {
                    Some('-') => {
                        self.state = match self.state {
                            S::ScriptDataEscaped => S::ScriptDataEscapedDash,
                            _ => S::ScriptDataEscapedDashDash,
                        };
                        self.emit_char('-');
                    }
                    Some('<') => self.state = S::ScriptDataEscapedLessThan,
                    Some('>') if self.state == S::ScriptDataEscapedDashDash => {
                        self.state = S::ScriptData;
                        self.emit_char('>');
                    }
                    Some('\0') => {
                        self.state = S::ScriptDataEscaped;
                        self.emit_char('\u{FFFD}');
                    }
                    Some(c) => {
                        self.state = S::ScriptDataEscaped;
                        self.emit_char(c);
                    }
                    None => self.emit_eof(),
                }
            }
            S::ScriptDataEscapedLessThan => match c {
                Some('/') => {
                    self.temp.clear();
                    self.state = S::ScriptDataEscapedEndTagOpen;
                }
                Some(c) if c.is_ascii_alphabetic() => {
                    self.temp.clear();
                    self.emit_char('<');
                    self.state = S::ScriptDataDoubleEscapeStart;
                    return false;
                }
                _ => {
                    self.emit_char('<');
                    self.state = S::ScriptDataEscaped;
                    return false;
                }
            },
            S::ScriptDataDoubleEscapeStart | S::ScriptDataDoubleEscapeEnd => {
                let starting = self.state == S::ScriptDataDoubleEscapeStart;
                match c {
                    Some(c) if is_ws(c) || c == '/' || c == '>' => {
                        let is_script = self.temp == "script";
                        self.state = match (starting, is_script) {
                            (true, true) | (false, false) => S::ScriptDataDoubleEscaped,
                            _ => S::ScriptDataEscaped,
                        };
                        self.emit_char(c);
                    }
                    Some(c) if c.is_ascii_alphabetic() => {
                        self.temp.push(c.to_ascii_lowercase());
                        self.emit_char(c);
                    }
                    _ => {
                        self.state =
                            if starting { S::ScriptDataEscaped } else { S::ScriptDataDoubleEscaped };
                        return false;
                    }
                }
            }
            S::ScriptDataDoubleEscaped
            | S::ScriptDataDoubleEscapedDash
            | S::ScriptDataDoubleEscapedDashDash => match c {
                Some('-') => {
                    self.state = match self.state {
                        S::ScriptDataDoubleEscaped => S::ScriptDataDoubleEscapedDash,
                        _ => S::ScriptDataDoubleEscapedDashDash,
                    };
                    self.emit_char('-');
                }
                Some('<') => {
                    self.state = S::ScriptDataDoubleEscapedLessThan;
                    self.emit_char('<');
                }
                Some('>') if self.state == S::ScriptDataDoubleEscapedDashDash => {
                    self.state = S::ScriptData;
                    self.emit_char('>');
                }
                Some('\0') => {
                    self.state = S::ScriptDataDoubleEscaped;
                    self.emit_char('\u{FFFD}');
                }
                Some(c) => {
                    self.state = S::ScriptDataDoubleEscaped;
                    self.emit_char(c);
                }
                None => self.emit_eof(),
            },
            S::ScriptDataDoubleEscapedLessThan => {
                if c == Some('/') {
                    self.temp.clear();
                    self.state = S::ScriptDataDoubleEscapeEnd;
                    self.emit_char('/');
                } else {
                    self.state = S::ScriptDataDoubleEscaped;
                    return false;
                }
            }
            S::BeforeAttributeName => match c {
                Some(c) if is_ws(c) => {}
                Some('/') | Some('>') | None => {
                    self.state = S::AfterAttributeName;
                    return false;
                }
                Some('=') => {
                    self.start_attr();
                    self.attr_name.push('=');
                    self.state = S::AttributeName;
                }
                Some(_) => {
                    self.start_attr();
                    self.state = S::AttributeName;
                    return false;
                }
            },
            S::AttributeName => match c {
                Some(c) if is_ws(c) || c == '/' || c == '>' => {
                    self.check_dup();
                    self.state = S::AfterAttributeName;
                    return false;
                }
                None => {
                    self.check_dup();
                    self.state = S::AfterAttributeName;
                    return false;
                }
                Some('=') => {
                    self.check_dup();
                    self.state = S::BeforeAttributeValue;
                }
                Some('\0') => self.attr_name.push('\u{FFFD}'),
                Some(c) => self.attr_name.push(c.to_ascii_lowercase()),
            },
            S::AfterAttributeName => match c {
                Some(c) if is_ws(c) => {}
                Some('/') => self.state = S::SelfClosingStartTag,
                Some('=') => self.state = S::BeforeAttributeValue,
                Some('>') => {
                    self.state = S::Data;
                    self.emit_tag();
                }
                None => self.emit_eof(),
                Some(_) => {
                    self.start_attr();
                    self.state = S::AttributeName;
                    return false;
                }
            },
            S::BeforeAttributeValue => match c {
                Some(c) if is_ws(c) => {}
                Some('"') => self.state = S::AttributeValueDoubleQuoted,
                Some('\'') => self.state = S::AttributeValueSingleQuoted,
                Some('>') => {
                    self.state = S::Data;
                    self.emit_tag();
                }
                _ => {
                    self.state = S::AttributeValueUnquoted;
                    return false;
                }
            },
            S::AttributeValueDoubleQuoted | S::AttributeValueSingleQuoted => {
                let quote = if self.state == S::AttributeValueDoubleQuoted { '"' } else { '\'' };
                match c {
                    Some(q) if q == quote => self.state = S::AfterAttributeValueQuoted,
                    Some('&') => {
                        self.return_state = self.state;
                        self.state = S::CharacterReference;
                    }
                    Some('\0') => self.attr_value.push('\u{FFFD}'),
                    Some(c) => self.attr_value.push(c),
                    None => self.emit_eof(),
                }
            }
            S::AttributeValueUnquoted => match c {
                Some(c) if is_ws(c) => self.state = S::BeforeAttributeName,
                Some('&') => {
                    self.return_state = S::AttributeValueUnquoted;
                    self.state = S::CharacterReference;
                }
                Some('>') => {
                    self.state = S::Data;
                    self.emit_tag();
                }
                Some('\0') => self.attr_value.push('\u{FFFD}'),
                Some(c) => self.attr_value.push(c),
                None => self.emit_eof(),
            },
            S::AfterAttributeValueQuoted => match c {
                Some(c) if is_ws(c) => self.state = S::BeforeAttributeName,
                Some('/') => self.state = S::SelfClosingStartTag,
                Some('>') => {
                    self.state = S::Data;
                    self.emit_tag();
                }
                None => self.emit_eof(),
                Some(_) => {
                    self.state = S::BeforeAttributeName;
                    return false;
                }
            },
            S::SelfClosingStartTag => match c {
                Some('>') => {
                    self.tag.self_closing = true;
                    self.state = S::Data;
                    self.emit_tag();
                }
                None => self.emit_eof(),
                Some(_) => {
                    self.state = S::BeforeAttributeName;
                    return false;
                }
            },
            S::BogusComment => match c {
                Some('>') => {
                    self.state = S::Data;
                    self.emit_comment();
                }
                None => {
                    self.emit_comment();
                    self.emit_eof();
                }
                Some('\0') => self.comment.push('\u{FFFD}'),
                Some(c) => self.comment.push(c),
            },
            // Se resuelven en `run` porque necesitan mirar por delante.
            S::MarkupDeclarationOpen | S::AfterDoctypeName | S::NamedCharacterReference => {
                return false;
            }
            S::CommentStart => match c {
                Some('-') => self.state = S::CommentStartDash,
                Some('>') => {
                    self.state = S::Data;
                    self.emit_comment();
                }
                _ => {
                    self.state = S::Comment;
                    return false;
                }
            },
            S::CommentStartDash => match c {
                Some('-') => self.state = S::CommentEnd,
                Some('>') => {
                    self.state = S::Data;
                    self.emit_comment();
                }
                None => {
                    self.emit_comment();
                    self.emit_eof();
                }
                Some(_) => {
                    self.comment.push('-');
                    self.state = S::Comment;
                    return false;
                }
            },
            S::Comment => match c {
                Some('<') => {
                    self.comment.push('<');
                    self.state = S::CommentLessThan;
                }
                Some('-') => self.state = S::CommentEndDash,
                Some('\0') => self.comment.push('\u{FFFD}'),
                Some(c) => self.comment.push(c),
                None => {
                    self.emit_comment();
                    self.emit_eof();
                }
            },
            S::CommentLessThan => match c {
                Some('!') => {
                    self.comment.push('!');
                    self.state = S::CommentLessThanBang;
                }
                Some('<') => self.comment.push('<'),
                _ => {
                    self.state = S::Comment;
                    return false;
                }
            },
            S::CommentLessThanBang => {
                if c == Some('-') {
                    self.state = S::CommentLessThanBangDash;
                } else {
                    self.state = S::Comment;
                    return false;
                }
            }
            S::CommentLessThanBangDash => {
                if c == Some('-') {
                    self.state = S::CommentLessThanBangDashDash;
                } else {
                    self.state = S::CommentEndDash;
                    return false;
                }
            }
            S::CommentLessThanBangDashDash => {
                self.state = S::CommentEnd;
                return false;
            }
            S::CommentEndDash => match c {
                Some('-') => self.state = S::CommentEnd,
                None => {
                    self.emit_comment();
                    self.emit_eof();
                }
                Some(_) => {
                    self.comment.push('-');
                    self.state = S::Comment;
                    return false;
                }
            },
            S::CommentEnd => match c {
                Some('>') => {
                    self.state = S::Data;
                    self.emit_comment();
                }
                Some('!') => self.state = S::CommentEndBang,
                Some('-') => self.comment.push('-'),
                None => {
                    self.emit_comment();
                    self.emit_eof();
                }
                Some(_) => {
                    self.comment.push_str("--");
                    self.state = S::Comment;
                    return false;
                }
            },
            S::CommentEndBang => match c {
                Some('-') => {
                    self.comment.push_str("--!");
                    self.state = S::CommentEndDash;
                }
                Some('>') => {
                    self.state = S::Data;
                    self.emit_comment();
                }
                None => {
                    self.emit_comment();
                    self.emit_eof();
                }
                Some(_) => {
                    self.comment.push_str("--!");
                    self.state = S::Comment;
                    return false;
                }
            },
            S::Doctype => match c {
                Some(c) if is_ws(c) => self.state = S::BeforeDoctypeName,
                None => {
                    self.doctype = Doctype { force_quirks: true, ..Doctype::default() };
                    self.emit_doctype();
                    self.emit_eof();
                }
                Some(_) => {
                    self.state = S::BeforeDoctypeName;
                    return false;
                }
            },
            S::BeforeDoctypeName => match c {
                Some(c) if is_ws(c) => {}
                Some('>') => {
                    self.doctype = Doctype { force_quirks: true, ..Doctype::default() };
                    self.state = S::Data;
                    self.emit_doctype();
                }
                None => {
                    self.doctype = Doctype { force_quirks: true, ..Doctype::default() };
                    self.emit_doctype();
                    self.emit_eof();
                }
                Some(c) => {
                    let c = if c == '\0' { '\u{FFFD}' } else { c.to_ascii_lowercase() };
                    self.doctype = Doctype { name: Some(c.to_string()), ..Doctype::default() };
                    self.state = S::DoctypeName;
                }
            },
            S::DoctypeName => match c {
                Some(c) if is_ws(c) => self.state = S::AfterDoctypeName,
                Some('>') => {
                    self.state = S::Data;
                    self.emit_doctype();
                }
                None => {
                    self.doctype.force_quirks = true;
                    self.emit_doctype();
                    self.emit_eof();
                }
                Some(c) => {
                    let c = if c == '\0' { '\u{FFFD}' } else { c.to_ascii_lowercase() };
                    self.doctype.name.get_or_insert_with(String::new).push(c);
                }
            },
            S::AfterDoctypePublicKeyword | S::AfterDoctypeSystemKeyword => {
                let public = self.state == S::AfterDoctypePublicKeyword;
                match c {
                    Some(c) if is_ws(c) => {
                        self.state = if public {
                            S::BeforeDoctypePublicIdentifier
                        } else {
                            S::BeforeDoctypeSystemIdentifier
                        }
                    }
                    Some(q @ ('"' | '\'')) => self.open_doctype_id(public, q),
                    _ => return self.doctype_bad(c),
                }
            }
            S::BeforeDoctypePublicIdentifier | S::BeforeDoctypeSystemIdentifier => {
                let public = self.state == S::BeforeDoctypePublicIdentifier;
                match c {
                    Some(c) if is_ws(c) => {}
                    Some(q @ ('"' | '\'')) => self.open_doctype_id(public, q),
                    _ => return self.doctype_bad(c),
                }
            }
            S::DoctypePublicIdentifierDoubleQuoted
            | S::DoctypePublicIdentifierSingleQuoted
            | S::DoctypeSystemIdentifierDoubleQuoted
            | S::DoctypeSystemIdentifierSingleQuoted => {
                let (public, quote) = match self.state {
                    S::DoctypePublicIdentifierDoubleQuoted => (true, '"'),
                    S::DoctypePublicIdentifierSingleQuoted => (true, '\''),
                    S::DoctypeSystemIdentifierDoubleQuoted => (false, '"'),
                    _ => (false, '\''),
                };
                match c {
                    Some(q) if q == quote => {
                        self.state = if public {
                            S::AfterDoctypePublicIdentifier
                        } else {
                            S::AfterDoctypeSystemIdentifier
                        }
                    }
                    Some('>') | None => return self.doctype_bad(c),
                    Some(c) => {
                        let c = if c == '\0' { '\u{FFFD}' } else { c };
                        let id = if public {
                            &mut self.doctype.public_id
                        } else {
                            &mut self.doctype.system_id
                        };
                        id.get_or_insert_with(String::new).push(c);
                    }
                }
            }
            S::AfterDoctypePublicIdentifier | S::BetweenDoctypePublicAndSystemIdentifiers => {
                match c {
                    Some(c) if is_ws(c) => self.state = S::BetweenDoctypePublicAndSystemIdentifiers,
                    Some('>') => {
                        self.state = S::Data;
                        self.emit_doctype();
                    }
                    Some(q @ ('"' | '\'')) => self.open_doctype_id(false, q),
                    _ => return self.doctype_bad(c),
                }
            }
            S::AfterDoctypeSystemIdentifier => match c {
                Some(c) if is_ws(c) => {}
                Some('>') => {
                    self.state = S::Data;
                    self.emit_doctype();
                }
                None => return self.doctype_bad(None),
                Some(_) => {
                    self.state = S::BogusDoctype;
                    return false;
                }
            },
            S::BogusDoctype => match c {
                Some('>') => {
                    self.state = S::Data;
                    self.emit_doctype();
                }
                None => {
                    self.emit_doctype();
                    self.emit_eof();
                }
                Some(_) => {}
            },
            S::CdataSection => match c {
                Some(']') => self.state = S::CdataSectionBracket,
                Some(c) => self.emit_char(c),
                None => self.emit_eof(),
            },
            S::CdataSectionBracket => {
                if c == Some(']') {
                    self.state = S::CdataSectionEnd;
                } else {
                    self.emit_char(']');
                    self.state = S::CdataSection;
                    return false;
                }
            }
            S::CdataSectionEnd => match c {
                Some(']') => self.emit_char(']'),
                Some('>') => self.state = S::Data,
                _ => {
                    self.emit_str("]]");
                    self.state = S::CdataSection;
                    return false;
                }
            },
            S::ProcessingInstructionOpen => match c {
                Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                    self.state = S::ProcessingInstructionTarget;
                    return false;
                }
                None => self.emit_eof(),
                Some(_) => {
                    self.temp_to_comment();
                    return false;
                }
            },
            S::ProcessingInstructionTarget => match c {
                Some(c) if is_ws(c) || c == '?' || c == '>' => {
                    if self.temp.eq_ignore_ascii_case("xml")
                        || self.temp.eq_ignore_ascii_case("xml-stylesheet")
                    {
                        self.temp_to_comment();
                    } else {
                        self.pi_target = std::mem::take(&mut self.temp);
                        self.pi_data.clear();
                        self.state = S::AfterProcessingInstructionTarget;
                    }
                    return false;
                }
                Some(c) if c.is_ascii_alphanumeric() || c == '-' || c == '_' => self.temp.push(c),
                None => self.emit_eof(),
                Some(_) => {
                    self.temp_to_comment();
                    return false;
                }
            },
            S::AfterProcessingInstructionTarget => match c {
                Some(c) if is_ws(c) => {}
                _ => {
                    self.state = S::ProcessingInstructionData;
                    return false;
                }
            },
            S::ProcessingInstructionData | S::ProcessingInstructionQuestionable => {
                let questionable = self.state == S::ProcessingInstructionQuestionable;
                match c {
                    Some('>') => {
                        self.state = S::Data;
                        let target = std::mem::take(&mut self.pi_target);
                        let data = std::mem::take(&mut self.pi_data);
                        self.emit(Token::ProcessingInstruction { target, data });
                    }
                    None => self.emit_eof(),
                    Some('?') if !questionable => self.state = S::ProcessingInstructionQuestionable,
                    Some(_) if questionable => {
                        self.pi_data.push('?');
                        self.state = S::ProcessingInstructionData;
                        return false;
                    }
                    Some(c) => self.pi_data.push(c),
                }
            }
            S::CharacterReference => {
                self.temp.clear();
                self.temp.push('&');
                match c {
                    Some(c) if c.is_ascii_alphanumeric() => {
                        self.state = S::NamedCharacterReference;
                        return false;
                    }
                    Some('#') => {
                        self.temp.push('#');
                        self.state = S::NumericCharacterReference;
                    }
                    _ => {
                        self.flush_char_ref();
                        self.state = self.return_state;
                        return false;
                    }
                }
            }
            S::AmbiguousAmpersand => match c {
                Some(c) if c.is_ascii_alphanumeric() => {
                    if self.in_attribute() {
                        self.attr_value.push(c);
                    } else {
                        self.emit_char(c);
                    }
                }
                _ => {
                    self.state = self.return_state;
                    return false;
                }
            },
            S::NumericCharacterReference => {
                self.char_ref_code = 0;
                match c {
                    Some(x @ ('x' | 'X')) => {
                        self.temp.push(x);
                        self.state = S::HexadecimalCharacterReferenceStart;
                    }
                    Some(c) if c.is_ascii_digit() => {
                        self.state = S::DecimalCharacterReference;
                        return false;
                    }
                    _ => {
                        self.flush_char_ref();
                        self.state = self.return_state;
                        return false;
                    }
                }
            }
            S::HexadecimalCharacterReferenceStart => {
                if c.is_some_and(|c| c.is_ascii_hexdigit()) {
                    self.state = S::HexadecimalCharacterReference;
                } else {
                    self.flush_char_ref();
                    self.state = self.return_state;
                }
                return false;
            }
            S::HexadecimalCharacterReference | S::DecimalCharacterReference => {
                let radix = if self.state == S::HexadecimalCharacterReference { 16 } else { 10 };
                match c {
                    Some(d) if d.is_digit(radix) => {
                        let v = d.to_digit(radix).unwrap_or(0);
                        // Se satura por encima del rango Unicode para no desbordar.
                        self.char_ref_code =
                            (self.char_ref_code.saturating_mul(radix)).saturating_add(v).min(0x11_0000);
                    }
                    Some(';') => self.state = S::NumericCharacterReferenceEnd,
                    _ => {
                        self.state = S::NumericCharacterReferenceEnd;
                        return false;
                    }
                }
            }
            S::NumericCharacterReferenceEnd => {
                let c = numeric_ref_char(self.char_ref_code);
                self.temp.clear();
                self.temp.push(c);
                self.flush_char_ref();
                self.state = self.return_state;
                return false;
            }
        }
        true
    }

    fn temp_to_comment(&mut self) {
        self.comment.clear();
        self.comment.push('?');
        self.comment.push_str(&self.temp);
        self.state = State::BogusComment;
    }

    fn open_doctype_id(&mut self, public: bool, quote: char) {
        use State as S;
        let dq = quote == '"';
        if public {
            self.doctype.public_id = Some(String::new());
            self.state = if dq {
                S::DoctypePublicIdentifierDoubleQuoted
            } else {
                S::DoctypePublicIdentifierSingleQuoted
            };
        } else {
            self.doctype.system_id = Some(String::new());
            self.state = if dq {
                S::DoctypeSystemIdentifierDoubleQuoted
            } else {
                S::DoctypeSystemIdentifierSingleQuoted
            };
        }
    }

    /// Caso comun de error en DOCTYPE: `>` cierra, EOF cierra y termina, el resto va al
    /// estado bogus. Siempre activa force-quirks.
    fn doctype_bad(&mut self, c: Option<char>) -> bool {
        self.doctype.force_quirks = true;
        match c {
            Some('>') => {
                self.state = State::Data;
                self.emit_doctype();
                true
            }
            None => {
                self.emit_doctype();
                self.emit_eof();
                true
            }
            Some(_) => {
                self.state = State::BogusDoctype;
                false
            }
        }
    }
}

fn look_first(s: &str) -> Option<char> {
    s.chars().next()
}

fn numeric_ref_char(code: u32) -> char {
    const C1: [u32; 32] = [
        0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160,
        0x2039, 0x0152, 0x8D, 0x017D, 0x8F, 0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013,
        0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x9D, 0x017E, 0x0178,
    ];
    let code = match code {
        0 => 0xFFFD,
        c if c > 0x10_FFFF => 0xFFFD,
        0xD800..=0xDFFF => 0xFFFD,
        0x80..=0x9F => C1[(code - 0x80) as usize],
        c => c,
    };
    char::from_u32(code).unwrap_or('\u{FFFD}')
}

/// Tokeniza un texto completo empezando en `state`, sin constructor de arbol (para pruebas y
/// herramientas). Los U+0000 del estado de datos aparecen como [`Token::Null`].
pub fn tokenize(text: &str, state: State, last_start_tag: Option<&str>) -> Vec<Token> {
    let mut input = Input::new();
    input.push_main(text);
    input.finish();
    let mut t = Tokenizer::new();
    t.set_state(state);
    t.set_last_start_tag(last_start_tag);
    t.allow_cdata = state == State::CdataSection;
    let mut out = Vec::new();
    loop {
        while let Some(tok) = t.pop_token() {
            let eof = tok == Token::Eof;
            out.push(tok);
            if eof {
                return out;
            }
        }
        if t.run(&mut input) == Run::Starved && t.queue.is_empty() {
            return out;
        }
    }
}
