//! Maquina de estados del analizador basico de URL (URL Standard, seccion 4.4).

use crate::ParseError;
use crate::host::Host;
use crate::percent::{self, AsciiSet, C0_CONTROL, FRAGMENT, PATH, QUERY, SPECIAL_QUERY, USERINFO};

/// Ruta de una URL: opaca o lista de segmentos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Path {
    Opaque(String),
    List(Vec<String>),
}

/// Registro de URL con sus componentes separados.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Record {
    pub scheme: String,
    pub username: String,
    pub password: String,
    pub host: Option<Host>,
    pub port: Option<u16>,
    pub path: Path,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

impl Default for Record {
    fn default() -> Self {
        Record {
            scheme: String::new(),
            username: String::new(),
            password: String::new(),
            host: None,
            port: None,
            path: Path::List(Vec::new()),
            query: None,
            fragment: None,
        }
    }
}

/// Estados del analizador. Los setters usan algunos como "state override".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    SchemeStart,
    Scheme,
    NoScheme,
    SpecialRelativeOrAuthority,
    PathOrAuthority,
    Relative,
    RelativeSlash,
    SpecialAuthoritySlashes,
    SpecialAuthorityIgnoreSlashes,
    Authority,
    Host,
    Hostname,
    Port,
    File,
    FileSlash,
    FileHost,
    PathStart,
    Path,
    OpaquePath,
    Query,
    Fragment,
}

/// Puerto por defecto de un esquema especial.
pub fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

/// Indica si el esquema es especial.
pub fn is_special_scheme(scheme: &str) -> bool {
    matches!(scheme, "ftp" | "file" | "http" | "https" | "ws" | "wss")
}

impl Record {
    pub fn is_special(&self) -> bool {
        is_special_scheme(&self.scheme)
    }

    pub fn includes_credentials(&self) -> bool {
        !self.username.is_empty() || !self.password.is_empty()
    }

    pub fn has_opaque_path(&self) -> bool {
        matches!(self.path, Path::Opaque(_))
    }

    pub fn cannot_have_credentials_or_port(&self) -> bool {
        matches!(self.host, None | Some(Host::Empty)) || self.scheme == "file"
    }

    fn push_segment(&mut self, seg: String) {
        match &mut self.path {
            Path::List(l) => l.push(seg),
            Path::Opaque(_) => self.path = Path::List(vec![seg]),
        }
    }

    fn shorten_path(&mut self) {
        let is_file = self.scheme == "file";
        if let Path::List(list) = &mut self.path {
            if is_file && list.len() == 1 && is_normalized_windows_drive_letter(&list[0]) {
                return;
            }
            list.pop();
        }
    }
}

fn is_windows_drive_letter(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 2 && b[0].is_ascii_alphabetic() && (b[1] == b':' || b[1] == b'|')
}

fn is_normalized_windows_drive_letter(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

fn starts_with_windows_drive_letter(s: &[char]) -> bool {
    s.len() >= 2 && s[0].is_ascii_alphabetic() && (s[1] == ':' || s[1] == '|') && (s.len() == 2 || matches!(s[2], '/' | '\\' | '?' | '#'))
}

fn is_single_dot(s: &str) -> bool {
    s == "." || s.eq_ignore_ascii_case("%2e")
}

fn is_double_dot(s: &str) -> bool {
    matches!(s.to_ascii_lowercase().as_str(), ".." | ".%2e" | "%2e." | "%2e%2e")
}

fn push_encoded(out: &mut String, c: char, set: &AsciiSet) {
    let mut buf = [0u8; 4];
    percent::percent_encode_into(c.encode_utf8(&mut buf).as_bytes(), set, out);
}

/// Analizador basico. Sin `state_override` el registro debe venir vacio.
/// Devuelve `Err` en los casos que el estandar llama "failure"; con `state_override`
/// los cambios hechos antes del fallo se conservan, como exige el estandar.
pub(crate) fn basic_parse(raw: &str, base: Option<&Record>, url: &mut Record, state_override: Option<State>) -> Result<(), ParseError> {
    basic_parse_encoded(raw, base, url, state_override, None)
}

/// Como [`basic_parse`], con la codificacion del documento para la consulta: `encode` pasa el
/// texto a bytes (con `&#NNNN;` para lo que no se puede codificar). Solo se usa en URL especiales
/// que no son `ws:` ni `wss:`; las demas van siempre en UTF-8.
pub(crate) fn basic_parse_encoded(
    raw: &str,
    base: Option<&Record>,
    url: &mut Record,
    state_override: Option<State>,
    encode: Option<crate::QueryEncoder<'_>>,
) -> Result<(), ParseError> {
    let trimmed = if state_override.is_none() { raw.trim_matches(|c: char| c <= ' ') } else { raw };
    let input: Vec<char> = trimmed.chars().filter(|&c| !matches!(c, '\t' | '\n' | '\r')).collect();
    let len = input.len() as isize;
    let mut state = state_override.unwrap_or(State::SchemeStart);
    let mut buffer = String::new();
    let mut at_sign_seen = false;
    let mut inside_brackets = false;
    let mut password_token_seen = false;
    let mut pointer: isize = 0;
    let ov = state_override.is_some();

    loop {
        let c: Option<char> = if pointer >= 0 && pointer < len { Some(input[pointer as usize]) } else { None };
        let inp: &[char] = &input;
        let remaining = move |n: usize| -> Option<char> { inp.get((pointer + 1) as usize + n).copied() };
        let rest = move || -> &[char] {
            let p = (pointer.max(0) as usize).min(inp.len());
            &inp[p..]
        };
        match state {
            State::SchemeStart => {
                if let Some(ch) = c.filter(char::is_ascii_alphabetic) {
                    buffer.push(ch.to_ascii_lowercase());
                    state = State::Scheme;
                } else if !ov {
                    state = State::NoScheme;
                    pointer -= 1;
                } else {
                    return Err(ParseError::InvalidScheme);
                }
            }
            State::Scheme => {
                if let Some(ch) = c.filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.')) {
                    buffer.push(ch.to_ascii_lowercase());
                } else if c == Some(':') {
                    if ov {
                        if url.is_special() != is_special_scheme(&buffer) {
                            return Ok(());
                        }
                        if (url.includes_credentials() || url.port.is_some()) && buffer == "file" {
                            return Ok(());
                        }
                        if url.scheme == "file" && matches!(url.host, Some(Host::Empty)) {
                            return Ok(());
                        }
                    }
                    url.scheme = std::mem::take(&mut buffer);
                    if ov {
                        if url.port.is_some() && url.port == default_port(&url.scheme) {
                            url.port = None;
                        }
                        return Ok(());
                    }
                    if url.scheme == "file" {
                        state = State::File;
                    } else if url.is_special() && base.is_some_and(|b| b.scheme == url.scheme) {
                        state = State::SpecialRelativeOrAuthority;
                    } else if url.is_special() {
                        state = State::SpecialAuthoritySlashes;
                    } else if remaining(0) == Some('/') {
                        state = State::PathOrAuthority;
                        pointer += 1;
                    } else {
                        url.path = Path::Opaque(String::new());
                        state = State::OpaquePath;
                    }
                } else if !ov {
                    buffer.clear();
                    state = State::NoScheme;
                    pointer = -1;
                } else {
                    return Err(ParseError::InvalidScheme);
                }
            }
            State::NoScheme => {
                let Some(b) = base else {
                    return Err(ParseError::RelativeUrlWithoutBase);
                };
                if b.has_opaque_path() && c != Some('#') {
                    return Err(ParseError::RelativeUrlWithoutBase);
                } else if b.has_opaque_path() {
                    url.scheme = b.scheme.clone();
                    url.path = b.path.clone();
                    url.query = b.query.clone();
                    url.fragment = Some(String::new());
                    state = State::Fragment;
                } else if b.scheme != "file" {
                    state = State::Relative;
                    pointer -= 1;
                } else {
                    state = State::File;
                    pointer -= 1;
                }
            }
            State::SpecialRelativeOrAuthority => {
                if c == Some('/') && remaining(0) == Some('/') {
                    state = State::SpecialAuthorityIgnoreSlashes;
                    pointer += 1;
                } else {
                    state = State::Relative;
                    pointer -= 1;
                }
            }
            State::PathOrAuthority => {
                if c == Some('/') {
                    state = State::Authority;
                } else {
                    state = State::Path;
                    pointer -= 1;
                }
            }
            State::Relative => {
                let Some(b) = base else {
                    return Err(ParseError::RelativeUrlWithoutBase);
                };
                url.scheme = b.scheme.clone();
                if c == Some('/') || (url.is_special() && c == Some('\\')) {
                    state = State::RelativeSlash;
                } else {
                    url.username = b.username.clone();
                    url.password = b.password.clone();
                    url.host = b.host.clone();
                    url.port = b.port;
                    url.path = b.path.clone();
                    url.query = b.query.clone();
                    if c == Some('?') {
                        url.query = Some(String::new());
                        state = State::Query;
                    } else if c == Some('#') {
                        url.fragment = Some(String::new());
                        state = State::Fragment;
                    } else if c.is_some() {
                        url.query = None;
                        url.shorten_path();
                        state = State::Path;
                        pointer -= 1;
                    }
                }
            }
            State::RelativeSlash => {
                if url.is_special() && (c == Some('/') || c == Some('\\')) {
                    state = State::SpecialAuthorityIgnoreSlashes;
                } else if c == Some('/') {
                    state = State::Authority;
                } else {
                    if let Some(b) = base {
                        url.username = b.username.clone();
                        url.password = b.password.clone();
                        url.host = b.host.clone();
                        url.port = b.port;
                    }
                    state = State::Path;
                    pointer -= 1;
                }
            }
            State::SpecialAuthoritySlashes => {
                if c == Some('/') && remaining(0) == Some('/') {
                    pointer += 1;
                } else {
                    pointer -= 1;
                }
                state = State::SpecialAuthorityIgnoreSlashes;
            }
            State::SpecialAuthorityIgnoreSlashes => {
                if c != Some('/') && c != Some('\\') {
                    state = State::Authority;
                    pointer -= 1;
                }
            }
            State::Authority => {
                if c == Some('@') {
                    if at_sign_seen {
                        buffer.insert_str(0, "%40");
                    }
                    at_sign_seen = true;
                    for ch in buffer.chars() {
                        if ch == ':' && !password_token_seen {
                            password_token_seen = true;
                            continue;
                        }
                        if password_token_seen {
                            push_encoded(&mut url.password, ch, USERINFO);
                        } else {
                            push_encoded(&mut url.username, ch, USERINFO);
                        }
                    }
                    buffer.clear();
                } else if matches!(c, None | Some('/' | '?' | '#')) || (url.is_special() && c == Some('\\')) {
                    if at_sign_seen && buffer.is_empty() {
                        return Err(ParseError::HostMissing);
                    }
                    pointer -= buffer.chars().count() as isize + 1;
                    buffer.clear();
                    state = State::Host;
                } else if let Some(ch) = c {
                    buffer.push(ch);
                }
            }
            State::Host | State::Hostname => {
                if ov && url.scheme == "file" {
                    pointer -= 1;
                    state = State::FileHost;
                } else if c == Some(':') && !inside_brackets {
                    if buffer.is_empty() {
                        return Err(ParseError::HostMissing);
                    }
                    if state_override == Some(State::Hostname) {
                        return Err(ParseError::InvalidPort);
                    }
                    let host = Host::parse(&buffer, !url.is_special())?;
                    url.host = Some(host);
                    buffer.clear();
                    state = State::Port;
                } else if matches!(c, None | Some('/' | '?' | '#')) || (url.is_special() && c == Some('\\')) {
                    pointer -= 1;
                    if buffer.is_empty() && (url.is_special() || (ov && (url.includes_credentials() || url.port.is_some()))) {
                        return Err(ParseError::HostMissing);
                    }
                    let host = Host::parse(&buffer, !url.is_special())?;
                    url.host = Some(host);
                    buffer.clear();
                    state = State::PathStart;
                    if ov {
                        return Ok(());
                    }
                } else if let Some(ch) = c {
                    if ch == '[' {
                        inside_brackets = true;
                    }
                    if ch == ']' {
                        inside_brackets = false;
                    }
                    buffer.push(ch);
                }
            }
            State::Port => {
                if let Some(ch) = c.filter(char::is_ascii_digit) {
                    buffer.push(ch);
                } else if matches!(c, None | Some('/' | '?' | '#')) || (url.is_special() && c == Some('\\')) || ov {
                    if !buffer.is_empty() {
                        let mut port: u32 = 0;
                        for d in buffer.bytes() {
                            port = port * 10 + u32::from(d - b'0');
                            if port > 65535 {
                                return Err(ParseError::InvalidPort);
                            }
                        }
                        let port = port as u16;
                        url.port = if default_port(&url.scheme) == Some(port) { None } else { Some(port) };
                        buffer.clear();
                    }
                    if ov {
                        return Ok(());
                    }
                    state = State::PathStart;
                    pointer -= 1;
                } else {
                    return Err(ParseError::InvalidPort);
                }
            }
            State::File => {
                url.scheme = "file".to_string();
                url.host = Some(Host::Empty);
                if c == Some('/') || c == Some('\\') {
                    state = State::FileSlash;
                } else if let Some(b) = base.filter(|b| b.scheme == "file") {
                    url.host = b.host.clone();
                    url.path = b.path.clone();
                    url.query = b.query.clone();
                    if c == Some('?') {
                        url.query = Some(String::new());
                        state = State::Query;
                    } else if c == Some('#') {
                        url.fragment = Some(String::new());
                        state = State::Fragment;
                    } else if c.is_some() {
                        url.query = None;
                        if !starts_with_windows_drive_letter(rest()) {
                            url.shorten_path();
                        } else {
                            url.path = Path::List(Vec::new());
                        }
                        state = State::Path;
                        pointer -= 1;
                    }
                } else {
                    state = State::Path;
                    pointer -= 1;
                }
            }
            State::FileSlash => {
                if c == Some('/') || c == Some('\\') {
                    state = State::FileHost;
                } else {
                    if let Some(b) = base.filter(|b| b.scheme == "file") {
                        url.host = b.host.clone();
                        if !starts_with_windows_drive_letter(rest())
                            && let Path::List(bl) = &b.path
                            && let Some(first) = bl.first()
                            && is_normalized_windows_drive_letter(first)
                        {
                            let first = first.clone();
                            url.push_segment(first);
                        }
                    }
                    state = State::Path;
                    pointer -= 1;
                }
            }
            State::FileHost => {
                if matches!(c, None | Some('/' | '\\' | '?' | '#')) {
                    pointer -= 1;
                    if !ov && is_windows_drive_letter(&buffer) {
                        state = State::Path;
                    } else if buffer.is_empty() {
                        url.host = Some(Host::Empty);
                        if ov {
                            return Ok(());
                        }
                        state = State::PathStart;
                    } else {
                        let mut host = Host::parse(&buffer, !url.is_special())?;
                        if host == Host::Domain("localhost".into()) {
                            host = Host::Empty;
                        }
                        url.host = Some(host);
                        if ov {
                            return Ok(());
                        }
                        buffer.clear();
                        state = State::PathStart;
                    }
                } else if let Some(ch) = c {
                    buffer.push(ch);
                }
            }
            State::PathStart => {
                if url.is_special() {
                    state = State::Path;
                    if c != Some('/') && c != Some('\\') {
                        pointer -= 1;
                    }
                } else if !ov && c == Some('?') {
                    url.query = Some(String::new());
                    state = State::Query;
                } else if !ov && c == Some('#') {
                    url.fragment = Some(String::new());
                    state = State::Fragment;
                } else if c.is_some() {
                    state = State::Path;
                    if c != Some('/') {
                        pointer -= 1;
                    }
                } else if ov && url.host.is_none() {
                    url.push_segment(String::new());
                }
            }
            State::Path => {
                let slash = c == Some('/') || (url.is_special() && c == Some('\\'));
                if c.is_none() || slash || (!ov && matches!(c, Some('?' | '#'))) {
                    if is_double_dot(&buffer) {
                        url.shorten_path();
                        if !slash {
                            url.push_segment(String::new());
                        }
                    } else if is_single_dot(&buffer) && !slash {
                        url.push_segment(String::new());
                    } else if !is_single_dot(&buffer) {
                        if url.scheme == "file" && matches!(&url.path, Path::List(l) if l.is_empty()) && is_windows_drive_letter(&buffer) {
                            buffer.replace_range(1..2, ":");
                        }
                        let seg = std::mem::take(&mut buffer);
                        url.push_segment(seg);
                    }
                    buffer.clear();
                    if c == Some('?') {
                        url.query = Some(String::new());
                        state = State::Query;
                    }
                    if c == Some('#') {
                        url.fragment = Some(String::new());
                        state = State::Fragment;
                    }
                } else if let Some(ch) = c {
                    push_encoded(&mut buffer, ch, PATH);
                }
            }
            State::OpaquePath => {
                if c == Some('?') {
                    url.query = Some(String::new());
                    state = State::Query;
                } else if c == Some('#') {
                    url.fragment = Some(String::new());
                    state = State::Fragment;
                } else if let Some(ch) = c
                    && let Path::Opaque(p) = &mut url.path
                {
                    if ch == ' ' {
                        if matches!(remaining(0), Some('?' | '#')) {
                            p.push_str("%20");
                        } else {
                            p.push(' ');
                        }
                    } else {
                        push_encoded(p, ch, C0_CONTROL);
                    }
                }
            }
            State::Query => {
                if (!ov && c == Some('#')) || c.is_none() {
                    let set = if url.is_special() { SPECIAL_QUERY } else { QUERY };
                    let legacy = encode.filter(|_| url.is_special() && !matches!(url.scheme.as_str(), "ws" | "wss"));
                    let q = url.query.get_or_insert_with(String::new);
                    match legacy {
                        Some(f) => crate::percent_encode_after_encoding(&buffer, f, set, false, q),
                        None => percent::percent_encode_into(buffer.as_bytes(), set, q),
                    }
                    buffer.clear();
                    if c == Some('#') {
                        url.fragment = Some(String::new());
                        state = State::Fragment;
                    }
                } else if let Some(ch) = c {
                    buffer.push(ch);
                }
            }
            State::Fragment => {
                if let Some(ch) = c {
                    let f = url.fragment.get_or_insert_with(String::new);
                    push_encoded(f, ch, FRAGMENT);
                }
            }
        }
        if pointer >= len {
            break;
        }
        pointer += 1;
    }
    Ok(())
}
