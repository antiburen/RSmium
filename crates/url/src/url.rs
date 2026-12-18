//! Tipo `Url`: serializacion unica mas desplazamientos de cada componente.

use std::fmt;
use std::hash::{Hash, Hasher};
use std::str::FromStr;

use crate::host::Host;
use crate::origin::Origin;
use crate::parser::{self, Path, Record, State};
use crate::percent::{self, USERINFO};
use crate::search_params::UrlSearchParams;
use crate::{MAX_INPUT_LEN, MAX_SERIALIZED_LEN, ParseError};

type Span = (u32, u32);

/// URL analizada segun el URL Standard de WHATWG.
#[derive(Clone)]
pub struct Url {
    serialization: String,
    scheme_end: u32,
    username: Span,
    password: Span,
    host_span: Span,
    host: Option<Host>,
    port: Option<u16>,
    path: Span,
    query: Option<Span>,
    fragment: Option<Span>,
    opaque_path: bool,
}

fn pos(s: &str) -> u32 {
    // La longitud total se comprueba antes de construir la URL.
    s.len() as u32
}

impl Url {
    /// Analiza una URL absoluta.
    pub fn parse(input: &str) -> Result<Url, ParseError> {
        Url::parse_with_base(input, None)
    }

    /// Analiza `input` relativa a `base`.
    pub fn parse_with_base(input: &str, base: Option<&Url>) -> Result<Url, ParseError> {
        if input.len() > MAX_INPUT_LEN {
            return Err(ParseError::TooLong);
        }
        let base_rec = base.map(Url::to_record);
        let mut rec = Record::default();
        parser::basic_parse(input, base_rec.as_ref(), &mut rec, None)?;
        Url::from_record(&rec)
    }

    /// Analiza `input` relativa a `base` con la codificacion de un documento ("encoding-parse a
    /// URL"): la consulta de las URL especiales (salvo `ws:` y `wss:`) se codifica con `encode`.
    pub fn parse_with_base_encoded(input: &str, base: Option<&Url>, encode: crate::QueryEncoder<'_>) -> Result<Url, ParseError> {
        if input.len() > MAX_INPUT_LEN {
            return Err(ParseError::TooLong);
        }
        let base_rec = base.map(Url::to_record);
        let mut rec = Record::default();
        parser::basic_parse_encoded(input, base_rec.as_ref(), &mut rec, None, Some(encode))?;
        Url::from_record(&rec)
    }

    /// Resuelve `input` relativa a esta URL.
    pub fn join(&self, input: &str) -> Result<Url, ParseError> {
        Url::parse_with_base(input, Some(self))
    }

    pub(crate) fn from_record(r: &Record) -> Result<Url, ParseError> {
        let mut s = String::with_capacity(r.scheme.len() + 16);
        s.push_str(&r.scheme);
        let scheme_end = pos(&s);
        s.push(':');
        let mut username = (pos(&s), pos(&s));
        let mut password = (pos(&s), pos(&s));
        let mut host_span = (pos(&s), pos(&s));
        if let Some(host) = &r.host {
            s.push_str("//");
            if r.includes_credentials() {
                username.0 = pos(&s);
                s.push_str(&r.username);
                username.1 = pos(&s);
                if !r.password.is_empty() {
                    s.push(':');
                    password.0 = pos(&s);
                    s.push_str(&r.password);
                    password.1 = pos(&s);
                } else {
                    password = (pos(&s), pos(&s));
                }
                s.push('@');
            } else {
                username = (pos(&s), pos(&s));
                password = username;
            }
            host_span.0 = pos(&s);
            use std::fmt::Write;
            let _ = write!(s, "{host}");
            host_span.1 = pos(&s);
            if let Some(p) = r.port {
                let _ = write!(s, ":{p}");
            }
        }
        let opaque_path;
        let path_start;
        match &r.path {
            Path::Opaque(p) => {
                opaque_path = true;
                path_start = pos(&s);
                s.push_str(p);
            }
            Path::List(list) => {
                opaque_path = false;
                if r.host.is_none() && list.len() > 1 && list[0].is_empty() {
                    s.push_str("/.");
                }
                path_start = pos(&s);
                for seg in list {
                    s.push('/');
                    s.push_str(seg);
                }
            }
        }
        let path = (path_start, pos(&s));
        let query = r.query.as_ref().map(|q| {
            s.push('?');
            let start = pos(&s);
            s.push_str(q);
            (start, pos(&s))
        });
        let fragment = r.fragment.as_ref().map(|f| {
            s.push('#');
            let start = pos(&s);
            s.push_str(f);
            (start, pos(&s))
        });
        if s.len() > MAX_SERIALIZED_LEN {
            return Err(ParseError::TooLong);
        }
        Ok(Url { serialization: s, scheme_end, username, password, host_span, host: r.host.clone(), port: r.port, path, query, fragment, opaque_path })
    }

    pub(crate) fn to_record(&self) -> Record {
        let path = if self.opaque_path {
            Path::Opaque(self.path().to_string())
        } else {
            let p = self.path();
            if p.is_empty() { Path::List(Vec::new()) } else { Path::List(p[1..].split('/').map(str::to_string).collect()) }
        };
        Record {
            scheme: self.scheme().to_string(),
            username: self.username().to_string(),
            password: self.password().to_string(),
            host: self.host.clone(),
            port: self.port,
            path,
            query: self.query().map(str::to_string),
            fragment: self.fragment().map(str::to_string),
        }
    }

    fn span(&self, s: Span) -> &str {
        &self.serialization[s.0 as usize..s.1 as usize]
    }

    /// Aplica un cambio al registro; si la URL resultante excede los limites, no cambia nada.
    fn update(&mut self, f: impl FnOnce(&mut Record)) {
        let mut rec = self.to_record();
        f(&mut rec);
        if let Ok(u) = Url::from_record(&rec) {
            *self = u;
        }
    }

    fn override_parse(&mut self, input: &str, state: State) {
        if input.len() > MAX_INPUT_LEN {
            return;
        }
        self.update(|rec| {
            let _ = parser::basic_parse(input, None, rec, Some(state));
        });
    }

    // ------------------------------------------------------------------ getters

    /// Serializacion completa (href).
    pub fn as_str(&self) -> &str {
        &self.serialization
    }

    /// Consume la URL y devuelve su serializacion.
    pub fn into_string(self) -> String {
        self.serialization
    }

    /// Esquema sin `:`.
    pub fn scheme(&self) -> &str {
        &self.serialization[..self.scheme_end as usize]
    }

    /// Indica si el esquema es especial (http, https, ws, wss, ftp, file).
    pub fn is_special(&self) -> bool {
        parser::is_special_scheme(self.scheme())
    }

    pub fn username(&self) -> &str {
        self.span(self.username)
    }

    pub fn password(&self) -> &str {
        self.span(self.password)
    }

    /// Indica si la URL lleva usuario o contrasena.
    pub fn has_credentials(&self) -> bool {
        self.username.0 != self.username.1 || self.password.0 != self.password.1
    }

    pub fn host(&self) -> Option<&Host> {
        self.host.as_ref()
    }

    /// Host serializado (IPv6 entre corchetes).
    pub fn host_str(&self) -> Option<&str> {
        self.host.as_ref().map(|_| self.span(self.host_span))
    }

    pub fn port(&self) -> Option<u16> {
        self.port
    }

    /// Puerto explicito o el del esquema.
    pub fn port_or_default(&self) -> Option<u16> {
        self.port.or_else(|| parser::default_port(self.scheme()))
    }

    /// Ruta serializada (pathname).
    pub fn path(&self) -> &str {
        self.span(self.path)
    }

    /// Indica si la ruta es opaca (por ejemplo `mailto:` o `data:`).
    pub fn has_opaque_path(&self) -> bool {
        self.opaque_path
    }

    /// Segmentos de la ruta, si no es opaca.
    pub fn path_segments(&self) -> Option<std::str::Split<'_, char>> {
        if self.opaque_path {
            return None;
        }
        let p = self.path();
        Some(p.strip_prefix('/').unwrap_or(p).split('/'))
    }

    /// Consulta sin `?`.
    pub fn query(&self) -> Option<&str> {
        self.query.map(|s| self.span(s))
    }

    /// Fragmento sin `#`.
    pub fn fragment(&self) -> Option<&str> {
        self.fragment.map(|s| self.span(s))
    }

    /// Destino de peticion HTTP: ruta y consulta opcional.
    pub fn path_and_query(&self) -> &str {
        let end = match (self.query, self.fragment) {
            (Some(q), _) => q.1,
            (None, Some(f)) => f.0 - 1,
            (None, None) => pos(&self.serialization),
        };
        &self.serialization[self.path.0 as usize..end as usize]
    }

    /// Origen de la URL.
    pub fn origin(&self) -> Origin {
        match self.scheme() {
            "blob" => match Url::parse(self.path()) {
                Ok(inner) if matches!(inner.scheme(), "http" | "https") => inner.origin(),
                _ => Origin::new_opaque(),
            },
            "ftp" | "http" | "https" | "ws" | "wss" => match &self.host {
                Some(h) => Origin::Tuple { scheme: self.scheme().to_string(), host: h.clone(), port: self.port },
                None => Origin::new_opaque(),
            },
            _ => Origin::new_opaque(),
        }
    }

    /// "Potentially trustworthy URL" (Secure Contexts).
    pub fn is_potentially_trustworthy(&self) -> bool {
        if matches!(self.as_str(), "about:blank" | "about:srcdoc") {
            return true;
        }
        match self.scheme() {
            "data" | "file" => true,
            _ => self.origin().is_potentially_trustworthy(),
        }
    }

    /// La URL sin fragmento.
    pub fn without_fragment(&self) -> Url {
        let mut u = self.clone();
        u.set_fragment(None);
        u
    }

    // ------------------------------------------------------------------ setters

    /// Cambia el fragmento. `Some("")` deja un `#` vacio.
    pub fn set_fragment(&mut self, f: Option<&str>) {
        match f {
            None => {
                if let Some((start, _)) = self.fragment {
                    self.serialization.truncate(start as usize - 1);
                    self.fragment = None;
                }
            }
            Some(v) => {
                if v.len() > MAX_INPUT_LEN {
                    return;
                }
                self.update(|rec| {
                    rec.fragment = Some(String::new());
                    let _ = parser::basic_parse(v, None, rec, Some(State::Fragment));
                });
            }
        }
    }

    /// Cambia el esquema con las reglas del setter `protocol`. Falla si no cambia.
    #[allow(clippy::result_unit_err)]
    pub fn set_scheme(&mut self, s: &str) -> Result<(), ()> {
        self.set_protocol(s);
        if self.scheme().eq_ignore_ascii_case(s.trim_end_matches(':')) { Ok(()) } else { Err(()) }
    }

    /// Cambia el puerto; `None` lo elimina. Falla si la URL no admite puerto.
    #[allow(clippy::result_unit_err)]
    pub fn set_port(&mut self, p: Option<u16>) -> Result<(), ()> {
        if self.to_record().cannot_have_credentials_or_port() {
            return Err(());
        }
        let default = parser::default_port(self.scheme());
        self.update(|rec| rec.port = if p == default { None } else { p });
        Ok(())
    }

    /// Elimina usuario y contrasena.
    pub fn strip_credentials(&mut self) {
        if self.has_credentials() {
            self.update(|rec| {
                rec.username.clear();
                rec.password.clear();
            });
        }
    }

    // --------------------------------------------- interfaz URL de WHATWG

    pub fn href(&self) -> &str {
        self.as_str()
    }

    /// Setter `href`: reanaliza la URL completa.
    pub fn set_href(&mut self, v: &str) -> Result<(), ParseError> {
        *self = Url::parse(v)?;
        Ok(())
    }

    /// Getter `protocol`: esquema con `:`.
    pub fn protocol(&self) -> &str {
        &self.serialization[..self.scheme_end as usize + 1]
    }

    pub fn set_protocol(&mut self, v: &str) {
        let mut input = String::with_capacity(v.len() + 1);
        input.push_str(v);
        input.push(':');
        self.override_parse(&input, State::SchemeStart);
    }

    pub fn set_username(&mut self, v: &str) {
        if v.len() > MAX_INPUT_LEN || self.to_record().cannot_have_credentials_or_port() {
            return;
        }
        self.update(|rec| rec.username = percent::utf8_percent_encode(v, USERINFO));
    }

    pub fn set_password(&mut self, v: &str) {
        if v.len() > MAX_INPUT_LEN || self.to_record().cannot_have_credentials_or_port() {
            return;
        }
        self.update(|rec| rec.password = percent::utf8_percent_encode(v, USERINFO));
    }

    /// Getter `host`: host y puerto.
    pub fn host_port(&self) -> String {
        match (&self.host, self.port) {
            (None, _) => String::new(),
            (Some(_), None) => self.span(self.host_span).to_string(),
            (Some(_), Some(p)) => format!("{}:{p}", self.span(self.host_span)),
        }
    }

    pub fn set_host(&mut self, v: &str) {
        if self.opaque_path {
            return;
        }
        self.override_parse(v, State::Host);
    }

    /// Getter `hostname`.
    pub fn hostname(&self) -> &str {
        self.host_str().unwrap_or("")
    }

    pub fn set_hostname(&mut self, v: &str) {
        if self.opaque_path {
            return;
        }
        self.override_parse(v, State::Hostname);
    }

    /// Getter `port`.
    pub fn port_str(&self) -> String {
        self.port.map(|p| p.to_string()).unwrap_or_default()
    }

    pub fn set_port_str(&mut self, v: &str) {
        if self.to_record().cannot_have_credentials_or_port() {
            return;
        }
        if v.is_empty() {
            self.update(|rec| rec.port = None);
        } else {
            self.override_parse(v, State::Port);
        }
    }

    /// Getter `pathname`.
    pub fn pathname(&self) -> &str {
        self.path()
    }

    pub fn set_pathname(&mut self, v: &str) {
        if self.opaque_path || v.len() > MAX_INPUT_LEN {
            return;
        }
        self.update(|rec| {
            rec.path = Path::List(Vec::new());
            let _ = parser::basic_parse(v, None, rec, Some(State::PathStart));
        });
    }

    /// Getter `search`.
    pub fn search(&self) -> &str {
        match self.query {
            Some((s, e)) if s != e => &self.serialization[s as usize - 1..e as usize],
            _ => "",
        }
    }

    pub fn set_search(&mut self, v: &str) {
        if v.len() > MAX_INPUT_LEN {
            return;
        }
        if v.is_empty() {
            self.update(|rec| rec.query = None);
            return;
        }
        let input = v.strip_prefix('?').unwrap_or(v);
        self.update(|rec| {
            rec.query = Some(String::new());
            let _ = parser::basic_parse(input, None, rec, Some(State::Query));
        });
    }

    /// Getter `hash`.
    pub fn hash(&self) -> &str {
        match self.fragment {
            Some((s, e)) if s != e => &self.serialization[s as usize - 1..e as usize],
            _ => "",
        }
    }

    pub fn set_hash(&mut self, v: &str) {
        if v.is_empty() {
            self.set_fragment(None);
            return;
        }
        self.set_fragment(Some(v.strip_prefix('#').unwrap_or(v)));
    }

    /// Copia de los parametros de la consulta.
    pub fn search_params(&self) -> UrlSearchParams {
        UrlSearchParams::parse(self.query().unwrap_or(""))
    }

    /// Escribe `params` como consulta (pasos de actualizacion de URLSearchParams).
    pub fn set_search_params(&mut self, params: &UrlSearchParams) {
        let s = params.serialize();
        self.update(|rec| rec.query = if s.is_empty() { None } else { Some(s) });
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.serialization)
    }
}

impl fmt::Debug for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Url({:?})", self.serialization)
    }
}

impl PartialEq for Url {
    fn eq(&self, other: &Url) -> bool {
        self.serialization == other.serialization
    }
}

impl Eq for Url {}

impl Hash for Url {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.serialization.hash(state);
    }
}

impl FromStr for Url {
    type Err = ParseError;
    fn from_str(s: &str) -> Result<Url, ParseError> {
        Url::parse(s)
    }
}

impl AsRef<str> for Url {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}
