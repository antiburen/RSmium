//! Red: lo que el nucleo guarda de `fetch`, `Request`, `Response`, `Headers` y `XMLHttpRequest`
//! (los datos de sus objetos y las peticiones en curso) y la lectura de `data:` y `blob:`. El
//! comportamiento es de `rsm-webapi-net`, al que el nucleo llama por sus enganches (`areas`).

use crate::cx::{Cx, Res};
use crate::host::{Priority, RequestId};
use rsm_js::{Rooted, Runtime};
use rsm_url::Url;
use std::collections::HashMap;

// ---- cabeceras ----

#[derive(Clone, Copy, PartialEq, Eq)]
#[doc(hidden)] // interno de rsm-webapi
pub enum Guard {
    None,
    Request,
    NoCors,
    Response,
    Immutable,
}

#[derive(Clone)]
#[doc(hidden)] // interno de rsm-webapi
pub struct HeadersData {
    pub list: Vec<(String, String)>,
    pub guard: Guard,
}

const FORBIDDEN_REQUEST: &[&str] = &[
    "accept-charset",
    "accept-encoding",
    "access-control-request-headers",
    "access-control-request-method",
    "connection",
    "content-length",
    "cookie",
    "cookie2",
    "date",
    "dnt",
    "expect",
    "host",
    "keep-alive",
    "origin",
    "referer",
    "set-cookie",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "via",
];
#[doc(hidden)] // interno de rsm-webapi
pub fn forbidden_request_header(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    FORBIDDEN_REQUEST.contains(&n.as_str()) || n.starts_with("proxy-") || n.starts_with("sec-")
}
#[doc(hidden)] // interno de rsm-webapi
pub fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}
fn normalize_value(v: &str) -> String {
    v.trim_matches(|c| c == ' ' || c == '\t' || c == '\n' || c == '\r').to_string()
}
fn valid_value(v: &str) -> bool {
    !v.contains(['\0', '\n', '\r'])
}
fn no_cors_safe(name: &str, value: &str) -> bool {
    let n = name.to_ascii_lowercase();
    match n.as_str() {
        "accept" | "accept-language" | "content-language" => value.len() <= 128,
        "content-type" => {
            let m = value.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
            matches!(m.as_str(), "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain")
        }
        _ => false,
    }
}

impl HeadersData {
    fn check(&self, name: &str, value: &str) -> Result<bool, &'static str> {
        if !valid_name(name) || !valid_value(value) {
            return Err("Invalid header name or value.");
        }
        match self.guard {
            Guard::Immutable => Err("Headers are immutable."),
            Guard::Request if forbidden_request_header(name) => Ok(false),
            Guard::NoCors if !no_cors_safe(name, value) => Ok(false),
            Guard::Response if name.eq_ignore_ascii_case("set-cookie") || name.eq_ignore_ascii_case("set-cookie2") => Ok(false),
            _ => Ok(true),
        }
    }
    pub fn append(&mut self, name: &str, value: &str) -> Result<(), &'static str> {
        let value = normalize_value(value);
        if self.check(name, &value)? && self.list.len() < 1 << 12 {
            self.list.push((name.to_ascii_lowercase(), value));
        }
        Ok(())
    }
    pub fn set(&mut self, name: &str, value: &str) -> Result<(), &'static str> {
        let value = normalize_value(value);
        if !self.check(name, &value)? {
            return Ok(());
        }
        let n = name.to_ascii_lowercase();
        match self.list.iter().position(|x| x.0 == n) {
            Some(i) => {
                self.list[i].1 = value;
                let mut j = i + 1;
                while j < self.list.len() {
                    if self.list[j].0 == n {
                        self.list.remove(j);
                    } else {
                        j += 1;
                    }
                }
            }
            None => self.list.push((n, value)),
        }
        Ok(())
    }
    pub fn get(&self, name: &str) -> Option<String> {
        let n = name.to_ascii_lowercase();
        let v: Vec<&str> = self.list.iter().filter(|x| x.0 == n).map(|x| x.1.as_str()).collect();
        if v.is_empty() { None } else { Some(v.join(", ")) }
    }
    /// Lista ordenada y combinada (la que ve la iteracion).
    pub fn sorted(&self) -> Vec<(String, String)> {
        let mut names: Vec<&String> = self.list.iter().map(|x| &x.0).collect();
        names.sort();
        names.dedup();
        let mut out = Vec::new();
        for n in names {
            if n == "set-cookie" {
                for x in self.list.iter().filter(|x| x.0 == *n) {
                    out.push((n.clone(), x.1.clone()));
                }
            } else if let Some(v) = self.get(n) {
                out.push((n.clone(), v));
            }
        }
        out
    }
}

// ---- cuerpos ----

#[derive(Clone)]
#[doc(hidden)] // interno de rsm-webapi
pub enum Body {
    None,
    Bytes(rsm_webapi_host::files::BlobBytes),
    /// Llega por la red con este id.
    Pending,
    Failed,
}

#[doc(hidden)] // interno de rsm-webapi
pub struct RequestData {
    pub url: String,
    pub method: String,
    pub mode: String,
    pub credentials: String,
    pub cache: String,
    pub redirect: String,
    pub referrer: String,
    pub referrer_policy: String,
    pub integrity: String,
    /// Solo lo tiene el que llega en un evento `fetch`.
    pub destination: String,
    pub keepalive: bool,
    pub priority: Priority,
    pub body: Body,
    pub used: bool,
}
#[doc(hidden)] // interno de rsm-webapi
pub struct ResponseData {
    pub status: u16,
    pub status_text: String,
    pub ty: String,
    pub url: String,
    pub redirected: bool,
    pub body: Body,
    pub used: bool,
    /// Bytes recibidos mientras el cuerpo llega.
    pub partial: Vec<u8>,
}

/// Ranura oculta de una `Response` opaca: los nombres, separados por comas, de las marcas que le
/// puso el navegador (`rsm_cache_wire::MARK_EMBEDDABLE`). Cache Storage las guarda con ella.
#[doc(hidden)] // interno de rsm-webapi
pub const SLOT_MARKS: &str = "marks";
/// Peticion de red en curso.
#[doc(hidden)] // interno de rsm-webapi
pub struct Inflight {
    pub promise: Option<Rooted>,
    pub response: Option<Rooted>,
    pub xhr: Option<Rooted>,
    pub signal: Option<Rooted>,
    /// Copias de `response` hechas con `clone()` mientras llegaba el cuerpo: reciben lo mismo.
    pub clones: Vec<Rooted>,
    /// URL pedida (para el aviso de una redireccion negada por la CSP).
    pub url: String,
    /// La promesa se cumple con la respuesta en una caja ([`fetch_boxed`]).
    pub boxed: bool,
    /// Pedida con `keepalive`: los bytes de su cuerpo (ver [`NetState::keepalive_fits`]).
    pub keepalive: usize,
    /// Del cuerpo de un `fetch()`: lo que ha llegado y lo que ya se dio por consumido
    /// ([`Host::net_read`]).
    pub received: usize,
    pub acked: usize,
}

#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct NetState {
    pub inflight: HashMap<RequestId, Inflight>,
    /// Lectores de cuerpos pendientes: (respuesta, promesa, forma).
    pub waiters: Vec<(Rooted, Rooted, u8)>,
    /// Ultimas balizas (`sendBeacon`) enviadas: nadie espera su respuesta, pero una redireccion
    /// negada por la CSP se avisa igual.
    pub beacons: std::collections::VecDeque<(RequestId, usize)>,
    /// Peticiones abandonadas con `window.stop()`: un `EventSource` que cae por eso no reintenta.
    pub stops: u32,
    /// Opacas cuyo cuerpo aun esta llegando al navegador.
    pub parking: Vec<Parking>,
}

/// Una opaca que el navegador aun no tiene entera (ver [`NetState::parking`]).
#[doc(hidden)] // interno de rsm-webapi
pub struct Parking {
    pub id: RequestId,
    /// La marca de la respuesta que la numera.
    pub mark: String,
    /// Promesas de quien la quiere guardar: se cumplen con si esta entera.
    pub waiters: Vec<Rooted>,
}

/// Balizas que se recuerdan para avisar de sus redirecciones negadas.
#[doc(hidden)] // interno de rsm-webapi
pub const MAX_BEACONS: usize = 64;
/// Bytes de cuerpo que un documento tiene en vuelo con `keepalive` (Fetch y Chrome).
pub(crate) const MAX_KEEPALIVE_BYTES: usize = 64 << 10;

impl NetState {
    /// Caben `n` bytes mas de cuerpo con `keepalive`, entre `fetch` y `sendBeacon`.
    pub fn keepalive_fits(&self, n: usize) -> bool {
        let fetches: usize = self.inflight.values().map(|i| i.keepalive).sum();
        let beacons: usize = self.beacons.iter().map(|b| b.1).sum();
        fetches + beacons + n <= MAX_KEEPALIVE_BYTES
    }
}

/// Error de red por CSP. El mensaje lo distingue `EventSource`, que entonces cierra en vez de
/// reintentar (como los navegadores).
#[doc(hidden)] // para rsm-webapi-ws
pub const CSP_FETCH_ERROR: &str = "Failed to fetch: refused by the Content Security Policy (connect-src).";
#[doc(hidden)] // interno de rsm-webapi
pub fn local_response(cx: &Cx, rt: &mut Runtime, url: &Url) -> Res<Option<(Vec<u8>, String)>> {
    match url.scheme() {
        "data" => {
            let s = url.as_str()[5..].to_string();
            let Some((meta, data)) = s.split_once(',') else { return Ok(None) };
            let b64 = meta.trim_end().to_ascii_lowercase().ends_with(";base64");
            let mime = meta.trim_end_matches(";base64").trim_end_matches(";BASE64").trim();
            let mime = if mime.is_empty() { "text/plain;charset=US-ASCII".to_string() } else { mime.to_string() };
            let raw = rsm_url::percent::percent_decode(data.as_bytes());
            let bytes = if b64 {
                match crate::window_api::base64_decode(&String::from_utf8_lossy(&raw)) {
                    Some(b) => b,
                    None => return Ok(None),
                }
            } else {
                raw
            };
            Ok(Some((bytes, mime)))
        }
        "blob" => Ok(crate::data::resolve_blob_url(cx, url.as_str()).map(|(t, b)| (b.to_vec(), t))),
        _ => {
            let _ = rt;
            Ok(None)
        }
    }
}

// ---- XMLHttpRequest ----

#[doc(hidden)] // interno de rsm-webapi
pub struct XhrData {
    pub state: u8,
    pub method: String,
    pub url: String,
    pub headers: HeadersData,
    pub send_flag: bool,
    pub status: u16,
    pub status_text: String,
    pub response_url: String,
    pub response_headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub response_type: String,
    pub with_credentials: bool,
    pub timeout: u32,
    pub request: Option<RequestId>,
    pub error: bool,
    pub mime_override: Option<String>,
    /// `open(..., false)`: solo en workers, que esperan bloqueando su propio hilo.
    pub sync: bool,
    /// Subida que alguien escucha y aun no termino: bytes en total y enviados.
    pub upload: Option<(u64, u64)>,
}
