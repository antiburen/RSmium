//! Lo que hace el servidor de WPT (wptserve), dentro del arnes y sin red: archivos de la copia
//! local con su tipo y sus `.headers`, sustitucion de `.sub.`, los manejadores en Python mas
//! usados reescritos aqui y WebSocket de eco.
//!
//! El arnes del motor no tiene red: el anfitrion de pruebas recibe cada peticion y la contesta
//! en el mismo proceso, sin puertos. Este modulo hace de servidor y, a la vez, de la parte de red
//! del navegador que el motor no tiene (`Origin`, consulta previa de CORS, redirecciones,
//! respuestas opacas), con las reglas de Fetch. Un manejador que no esta aqui responde 404.

pub mod files;
pub mod service_workers;

use rsm_engine::host::{Credentials, Destination, FetchRequest, RedirectMode, ReferrerPolicy, RequestMode, ResponseHead};
use rsm_url::Url;
use rsm_webapi::WsNotice;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Nombre de las maquinas de WPT: todas son esta copia.
pub const HOST: &str = "web-platform.test";
/// El otro sitio de WPT (`{{hosts[alt][]}}`): las mismas pruebas, pero de otro sitio.
pub const ALT_HOST: &str = "not-web-platform.test";
/// Redirecciones como mucho (Fetch: 20).
const MAX_REDIRECTS: usize = 20;
/// Repeticiones como mucho de `trickle.py`.
const MAX_TRICKLE: usize = 1 << 16;

/// Respuesta del servidor, antes de la parte de red.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// El cuerpo sigue sin fin tras `body`.
    pub endless: Option<Endless>,
}

impl Reply {
    fn new(status: u16, text: &str) -> Reply {
        Reply { status, text: text.into(), headers: Vec::new(), body: Vec::new(), endless: None }
    }

    fn ok(body: impl Into<Vec<u8>>) -> Reply {
        Reply { body: body.into(), ..Reply::new(200, "OK") }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|h| h.0.eq_ignore_ascii_case(name)).map(|h| h.1.as_str())
    }

    /// `response.headers.set`: quita las que hubiera con ese nombre.
    fn set(&mut self, name: &str, value: impl Into<String>) {
        self.headers.retain(|h| !h.0.eq_ignore_ascii_case(name));
        self.headers.push((name.into(), value.into()));
    }

    fn add(&mut self, name: &str, value: impl Into<String>) {
        self.headers.push((name.into(), value.into()));
    }
}

/// Peticion tal como la ve el servidor.
pub struct Request<'a> {
    pub method: &'a str,
    pub url: &'a Url,
    pub headers: Vec<(String, String)>,
    pub body: &'a [u8],
}

impl Request<'_> {
    pub fn get_url(url: &Url) -> Request<'_> {
        Request { method: "GET", url, headers: Vec::new(), body: &[] }
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|h| h.0.eq_ignore_ascii_case(name)).map(|h| h.1.as_str())
    }

    fn get(&self, name: &str) -> Option<String> {
        self.url.search_params().get(name).map(str::to_string)
    }

    fn has(&self, name: &str) -> bool {
        self.url.search_params().get(name).is_some()
    }
}

/// Resultado de la parte de red para una peticion de la pagina.
pub enum Outcome {
    Response(ResponseHead, Vec<u8>),
    /// Error de red: CORS denegado, redireccion prohibida, maquina que no es de WPT...
    NetworkError,
    /// No se siguio una redireccion porque `connect-src` niega su destino (su origen).
    CspBlocked(String),
    /// Respuesta que no acaba nunca (`infinite-slow-response.py`): cabecera, primeros bytes y
    /// claves del almacen para avisar de que se cerro y para pedir que se cierre.
    Endless(ResponseHead, Vec<u8>, Endless),
}

/// Estado de una respuesta sin fin.
#[derive(Clone, Debug, Default)]
pub struct Endless {
    pub state_key: Option<String>,
    pub abort_key: Option<String>,
}

#[derive(Default)]
struct Preflight {
    preflight: bool,
    referrer: String,
    control_request_headers: Option<String>,
    options_count: u32,
    fail_next: bool,
}

struct Socket {
    path: String,
    closed: bool,
}

pub struct Server {
    root: PathBuf,
    /// `request.server.stash` de wptserve.
    stash: RefCell<HashMap<String, String>>,
    /// Estado de `fetch/api/resources/preflight.py` por `token`.
    preflights: RefCell<HashMap<String, Preflight>>,
    sockets: RefCell<HashMap<u32, Socket>>,
    uuids: RefCell<u64>,
}

/// Puerto de cada servidor de WPT. Todos son el de su esquema por defecto (80 y 443): asi
/// `http://{{host}}:{{ports[http][0]}}` es el mismo origen que la pagina del arnes.
fn port(kind: &str, index: &str) -> String {
    let secure = kind.starts_with("https") || kind.starts_with("wss") || kind == "h2" || kind.contains("https");
    match (secure, index == "1") {
        (false, false) => "80",
        (false, true) => "81",
        (true, false) => "443",
        (true, true) => "444",
    }
    .into()
}

/// Subdominio de `domains[...]` y `hosts[...][...]` en `base`; los no ASCII, en punycode como los
/// da wptserve.
fn subdomain(base: &str, name: &str) -> String {
    match name {
        "" => base.into(),
        "天気の良い日" => format!("xn--n8j6ds53lwwkrqhv28a.{base}"),
        "élève" => format!("xn--lve-6lad.{base}"),
        n => format!("{n}.{base}"),
    }
}

/// Sitio (dominio registrable) de una maquina de WPT.
fn site_of(host: &str) -> &'static str {
    if host == ALT_HOST || host.ends_with(&format!(".{ALT_HOST}")) { ALT_HOST } else { HOST }
}

fn content_type(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html",
        "xhtml" | "xht" => "application/xhtml+xml",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" => "application/json",
        "txt" => "text/plain",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "oga" | "ogg" => "audio/ogg",
        "ogv" => "video/ogg",
        "mp4" | "m4v" => "video/mp4",
        "m4a" => "audio/mp4",
        "webm" => "video/webm",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        "vtt" => "text/vtt",
        _ => "application/octet-stream",
    }
}

/// Lineas `Nombre: valor` de un archivo `.headers`.
fn header_file(path: &Path, out: &mut Vec<(String, String)>) {
    let Ok(t) = std::fs::read_to_string(path) else { return };
    header_lines(&t, out);
}

fn header_lines(t: &str, out: &mut Vec<(String, String)>) {
    out.extend(t.lines().filter_map(|l| l.split_once(':')).map(|(n, v)| (n.trim().to_string(), v.trim().to_string())));
}

/// `urlencode` de Python: espacio como `+`.
fn form_encode(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => o.push(b as char),
            b' ' => o.push('+'),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

fn is_wpt_host(h: &str) -> bool {
    [HOST, ALT_HOST].iter().any(|b| h == *b || h.ends_with(&format!(".{b}")))
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(data: &[u8]) -> String {
    let mut o = String::new();
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            o.push(if i <= c.len() { B64[((n >> (18 - 6 * i)) & 63) as usize] as char } else { '=' });
        }
    }
    o
}

fn unbase64(s: &str) -> Option<Vec<u8>> {
    let mut bits = 0u32;
    let mut n = 0;
    let mut out = Vec::new();
    for c in s.trim().bytes().take_while(|c| *c != b'=') {
        bits = (bits << 6) | B64.iter().position(|x| *x == c)? as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    Some(out)
}

/// `usuario:clave` de una URL (sin decodificar los `%`, como los manda el navegador).
fn url_credentials(url: &Url) -> Option<String> {
    let rest = url.as_str().split_once("://")?.1;
    let auth = rest.split(['/', '?', '#']).next()?.rsplit_once('@')?.0;
    Some(if auth.contains(':') { auth.to_string() } else { format!("{auth}:") })
}

/// `request.auth` de wptserve: usuario y clave de `Authorization: Basic`.
fn basic_auth(req: &Request) -> Option<(String, String)> {
    let v = req.header("Authorization")?;
    let raw = unbase64(v.strip_prefix("Basic ")?)?;
    let t = String::from_utf8_lossy(&raw).into_owned();
    let (u, p) = t.split_once(':')?;
    Some((u.to_string(), p.to_string()))
}

impl Server {
    pub fn new(root: &Path) -> Server {
        Server { root: root.to_path_buf(), stash: RefCell::default(), preflights: RefCell::default(), sockets: RefCell::default(), uuids: RefCell::new(0) }
    }

    // --- Sustitucion de `.sub.` ---

    /// Sustituye las expresiones `{{...}}` de wptserve que usan las pruebas; las que no conoce
    /// se quedan como estan.
    pub fn substitute(&self, text: &str, req: &Request) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(i) = rest.find("{{") {
            out.push_str(&rest[..i]);
            let Some(j) = rest[i..].find("}}") else { break };
            match self.expression(rest[i + 2..i + j].trim(), req) {
                Some(v) => out.push_str(&v),
                None => out.push_str(&rest[i..i + j + 2]),
            }
            rest = &rest[i + j + 2..];
        }
        out.push_str(rest);
        out
    }

    fn expression(&self, expr: &str, req: &Request) -> Option<String> {
        // `$nombre:expresion` guarda el valor en una variable: aqui solo cuenta el valor.
        let expr = match expr.split_once(':') {
            Some((var, e)) if var.starts_with('$') => e,
            _ => expr,
        };
        let head = expr.split('[').next().unwrap_or("");
        let a: Vec<&str> = expr.split('[').skip(1).map(|p| p.trim_end_matches(']')).collect();
        let u = req.url;
        Some(match head {
            "host" => HOST.into(),
            "domains" => subdomain(HOST, a.first()?),
            "hosts" => subdomain(if *a.first()? == "alt" { ALT_HOST } else { HOST }, a.get(1)?),
            "ports" => port(a.first()?, a.get(1).copied().unwrap_or("0")),
            "location" => match *a.first()? {
                "host" => u.host_port(),
                "hostname" => u.hostname().to_string(),
                "port" => u.port_or_default().map_or(String::new(), |p| p.to_string()),
                "scheme" => u.scheme().to_string(),
                "path" | "pathname" => u.path().to_string(),
                "query" => u.search().to_string(),
                "server" => format!("{}://{}", u.scheme(), u.host_port()),
                _ => return None,
            },
            "GET" => req.get(a.first()?).unwrap_or_default(),
            "headers" => req.header(a.first()?).unwrap_or("").to_string(),
            _ if expr == "uuid()" => self.uuid(),
            _ if expr.starts_with("header_or_default(") => {
                let inner = expr.trim_start_matches("header_or_default(").trim_end_matches(')');
                let (n, d) = inner.split_once(',')?;
                let unq = |s: &str| s.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
                req.header(&unq(n)).map_or_else(|| unq(d), str::to_string)
            }
            _ => return None,
        })
    }

    fn uuid(&self) -> String {
        let mut n = self.uuids.borrow_mut();
        *n += 1;
        format!("00000000-0000-4000-8000-{:012x}", *n)
    }

    // --- Archivos y manejadores ---

    /// Lo que contesta el servidor (sin CORS ni redirecciones: eso es de la parte de red).
    pub fn respond(&self, req: &Request) -> Reply {
        let path = req.url.path().to_string();
        let rel = path.trim_start_matches('/');
        if rel.contains("..") {
            return Reply::new(404, "Not Found");
        }
        if let Some(r) = self.handler(&path, req) {
            return r;
        }
        // La reescritura de wptserve que pide `idlharness`: sin ella no hay `WebIDL2`.
        let rel = if rel == "resources/WebIDLParser.js" { "resources/webidl2/lib/webidl2.js" } else { rel };
        let file = self.root.join(rel);
        let Ok(body) = std::fs::read(&file) else { return Reply::new(404, "Not Found") };
        let mut r = Reply::ok(body);
        r.set("Content-Type", content_type(&path));
        let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        if name.contains(".sub.") {
            let t = String::from_utf8_lossy(&r.body).into_owned();
            r.body = self.substitute(&t, req).into_bytes();
        }
        let mut extra = Vec::new();
        if let Some(dir) = file.parent() {
            header_file(&dir.join("__dir__.headers"), &mut extra);
        }
        // Como wptserve: `.sub.headers`, con sus sustituciones, en vez de `.headers`.
        match std::fs::read_to_string(file.with_file_name(format!("{name}.sub.headers"))) {
            Ok(t) => header_lines(&self.substitute(&t, req), &mut extra),
            Err(_) => header_file(&file.with_file_name(format!("{name}.headers")), &mut extra),
        }
        for (n, v) in extra {
            if n.eq_ignore_ascii_case("content-type") {
                r.set(&n, v);
            } else {
                r.add(&n, v);
            }
        }
        if let Some(pipe) = req.get("pipe") {
            self.pipes(&pipe, req, &mut r);
        }
        r
    }

    /// `?pipe=` de wptserve: `status(n)`, `header(nombre,valor[,True])` y `sub`, separados por `|`.
    fn pipes(&self, pipe: &str, req: &Request, r: &mut Reply) {
        for step in pipe.split('|') {
            let (name, args) = match step.split_once('(') {
                Some((n, a)) => (n.trim(), a.trim_end_matches(')')),
                None => (step.trim(), ""),
            };
            let args: Vec<&str> = args.split(',').map(str::trim).collect();
            match name {
                "status" => {
                    if let Some(s) = args.first().and_then(|s| s.parse().ok()) {
                        r.status = s;
                    }
                }
                "header" if args.len() >= 2 => {
                    if args.get(2).is_some_and(|a| a.eq_ignore_ascii_case("true")) {
                        r.add(args[0], args[1]);
                    } else {
                        r.set(args[0], args[1]);
                    }
                }
                "sub" => {
                    let t = String::from_utf8_lossy(&r.body).into_owned();
                    r.body = self.substitute(&t, req).into_bytes();
                }
                _ => {}
            }
        }
    }

    fn handler(&self, path: &str, req: &Request) -> Option<Reply> {
        let name = path.rsplit('/').next().unwrap_or("");
        if !name.ends_with(".py") {
            return None;
        }
        if let Some(r) = self.service_worker_handler(path, req) {
            return Some(r);
        }
        let dir = &path[..path.len() - name.len()];
        let q = |n: &str| req.get(n);
        let method = req.method;
        let content_len = req.header("Content-Length").unwrap_or("NO").to_string();
        let content_type = req.header("Content-Type").unwrap_or("NO").to_string();
        let query = req.url.query().filter(|q| !q.is_empty()).map_or_else(|| "NO".to_string(), str::to_string);
        let mut r = Reply::ok(Vec::new());
        match (dir, name) {
            ("/service-workers/cache-storage/resources/", "fetch-status.py") => {
                r = Reply::new(q("status").and_then(|c| c.parse().ok()).unwrap_or(200), "");
            }
            // Sin la cookie que sustituye la cabecera (este servidor no guarda cookies).
            ("/service-workers/cache-storage/resources/", "vary.py") => {
                if let Some(v) = q("vary").filter(|v| !v.is_empty()) {
                    r.add("Vary", v);
                }
                r.body = b"vary response".to_vec();
            }
            ("/fetch/api/resources/" | "/xhr/resources/", "status.py") => {
                let code = q("code").and_then(|c| c.parse().ok()).unwrap_or(200);
                r = Reply::new(code, &q("text").unwrap_or_else(|| "OMG".into()));
                r.add("Content-Type", q("type").unwrap_or_default());
                r.add("X-Request-Method", method);
                r.body = q("content").unwrap_or_default().into_bytes();
            }
            ("/xhr/resources/", "content.py") => {
                let ct = q("response_charset_label").map_or(String::new(), |c| format!(";charset={c}"));
                r.add("Content-type", format!("text/plain{ct}"));
                r.add("X-Request-Method", method);
                r.add("X-Request-Query", query);
                r.add("X-Request-Content-Length", content_len);
                r.add("X-Request-Content-Type", content_type);
                r.body = q("content").map_or_else(|| req.body.to_vec(), String::into_bytes);
            }
            ("/xhr/resources/", "inspect-headers.py") => {
                if req.has("cors") {
                    r.add("Access-Control-Allow-Origin", "*");
                    r.add("Access-Control-Allow-Credentials", "true");
                    r.add("Access-Control-Allow-Methods", "GET, POST, PUT, FOO");
                    r.add("Access-Control-Allow-Headers", "x-test, x-foo");
                    r.add("Access-Control-Expose-Headers", "x-request-method, x-request-content-type, x-request-query, x-request-content-length");
                }
                r.add("content-type", "text/plain");
                let value = q("filter_value").unwrap_or_default();
                let wanted = q("filter_name").unwrap_or_default().to_ascii_lowercase();
                let mut out = String::new();
                for (n, v) in &req.headers {
                    if !value.is_empty() {
                        if *v == value {
                            out.push_str(&format!("{n},"));
                        }
                    } else if n.to_ascii_lowercase() == wanted {
                        out.push_str(&format!("{n}: {v}\n"));
                    }
                }
                r.body = out.into_bytes();
            }
            ("/fetch/api/resources/", "inspect-headers.py") => {
                let checked: Vec<String> = q("headers").map(|h| h.split('|').map(str::to_string).collect()).unwrap_or_default();
                for h in &checked {
                    if let Some(v) = req.header(h) {
                        r.add(&format!("x-request-{h}"), v);
                    }
                }
                if req.has("cors") {
                    r.add("Access-Control-Allow-Origin", req.header("Origin").unwrap_or("*"));
                    r.add("Access-Control-Allow-Credentials", "true");
                    r.add("Access-Control-Allow-Methods", "GET, POST, HEAD");
                    r.add("Access-Control-Expose-Headers", checked.iter().map(|h| format!("x-request-{h}")).collect::<Vec<_>>().join(", "));
                    let allow = q("allow_headers").unwrap_or_else(|| req.headers.iter().map(|h| h.0.clone()).collect::<Vec<_>>().join(", "));
                    r.add("Access-Control-Allow-Headers", allow);
                }
                r.add("content-type", "text/plain");
            }
            ("/fetch/api/resources/", "echo-content.py") => {
                r.add("X-Request-Method", method);
                r.add("X-Request-Content-Length", content_len);
                r.add("X-Request-Content-Type", content_type);
                r.add("Content-Type", "text/plain");
                r.body = req.body.to_vec();
            }
            ("/fetch/api/resources/", "method.py") => {
                if req.has("cors") {
                    r.add("Access-Control-Allow-Origin", "*");
                    r.add("Access-Control-Allow-Credentials", "true");
                    r.add("Access-Control-Allow-Methods", "GET, POST, PUT, FOO");
                    r.add("Access-Control-Allow-Headers", "x-test, x-foo");
                    r.add("Access-Control-Expose-Headers", "x-request-method");
                }
                r.add("x-request-method", method);
                for (h, n) in [
                    ("x-request-content-type", "Content-Type"),
                    ("x-request-content-length", "Content-Length"),
                    ("x-request-content-encoding", "Content-Encoding"),
                    ("x-request-content-language", "Content-Language"),
                    ("x-request-content-location", "Content-Location"),
                ] {
                    r.add(h, req.header(n).unwrap_or("NO"));
                }
                r.body = req.body.to_vec();
            }
            ("/xhr/resources/", "redirect.py") => {
                let code = q("code").and_then(|c| c.parse().ok()).unwrap_or(302);
                let mut location = q("location").unwrap_or_else(|| format!("{}?followed", req.url.path()));
                if location.starts_with("redirect.py") {
                    location += &format!("&code={code}");
                }
                if req.has("followed") {
                    r.add("Content:Type", "text/plain");
                    r.body = b"MAGIC HAPPENED".to_vec();
                } else {
                    r = Reply::new(code, "WEBSRT MARKETING");
                    r.add("Location", location);
                    r.body = b"TEST".to_vec();
                }
            }
            ("/common/", "redirect.py") => {
                r = Reply::new(q("status").and_then(|s| s.parse().ok()).unwrap_or(302), "Found");
                r.set("Location", q("location").unwrap_or_default());
                if req.has("enable-cors")
                    && let Some(o) = req.header("Origin")
                {
                    r.set("Content-Type", "text/plain");
                    r.set("Access-Control-Allow-Origin", o);
                    r.set("Access-Control-Allow-Credentials", "true");
                }
            }
            ("/html/browsers/browsing-the-web/navigating-across-documents/resources/", "redirect.py") => {
                r = Reply::new(302, "Found");
                r.set("Location", q("location").unwrap_or_default());
            }
            ("/common/", "refresh.py") => {
                r.set("Content-Type", "text/html");
                r.set("Refresh", format!("0; URL={}", q("location").unwrap_or_default()));
            }
            ("/html/browsers/browsing-the-web/navigating-across-documents/resources/", "no-cache-single-redirect.py") => {
                let key = q("uuid").unwrap_or_default();
                // Una vez redirige y la siguiente contesta, por turnos.
                if self.stash.borrow_mut().remove(&key).is_none() {
                    self.stash.borrow_mut().insert(key, String::new());
                    r = Reply::new(302, "Found");
                    r.set("Location", q("location").unwrap_or_default());
                } else {
                    r.set("Content-Type", "text/html");
                    r.body = b"No redirect".to_vec();
                }
                r.set("Cache-Control", "no-store");
            }
            ("/html/browsers/browsing-the-web/history-traversal/resources/", "unset_context_name_stash.py")
            | ("/html/browsers/windows/resources/", "window-name-stash.py") => {
                let key = q("id").unwrap_or_default();
                r.body = if method == "POST" {
                    self.stash.borrow_mut().insert(key, q("value").unwrap_or_default());
                    b"OK".to_vec()
                } else {
                    self.stash.borrow_mut().remove(&key).unwrap_or_else(|| "NONE".into()).into_bytes()
                };
            }
            ("/navigation-api/navigation-methods/return-value/resources/", "204-205-download-on-second-visit.py") => {
                let key = q("id").unwrap_or_default();
                if method == "POST" {
                    self.stash.borrow_mut().insert(key, q("action").unwrap_or_default());
                    r = Reply::new(204, "No Content");
                } else {
                    match self.stash.borrow_mut().remove(&key).as_deref() {
                        Some("204") => r = Reply::new(204, "No Content"),
                        Some("205") => r = Reply::new(205, "Reset Content"),
                        Some("download") => {
                            r.set("Content-Type", "text/plain");
                            r.set("Content-Disposition", "attachment");
                            r.body = b"some text to download".to_vec();
                        }
                        _ => {
                            r.set("Content-Type", "text/html");
                            r.set("Cache-Control", "no-store");
                            r.body = b"initial page".to_vec();
                        }
                    }
                }
            }
            // La primera visita contesta; las siguientes redirigen.
            ("/navigation-api/navigation-history-entry/resources/", "redirect-on-second-visit.py")
            | ("/navigation-api/navigate-event/resources/", "cross-origin-redirect-on-second-visit.py") => {
                let key = q("key").unwrap_or_default();
                if self.stash.borrow().contains_key(&key) {
                    let (status, location) = match q("remote_origin") {
                        Some(origin) => (301, format!("{origin}/common/blank.html")),
                        None => (302, q("location").unwrap_or_default()),
                    };
                    r = Reply::new(status, "Found");
                    r.set("Location", location);
                    r.body = b"redirect_body".to_vec();
                } else {
                    self.stash.borrow_mut().insert(key, String::new());
                    r.body = b"<!doctype html><body>first visit</body>".to_vec();
                }
                r.set("Content-Type", "text/html");
                r.set("Cache-Control", "no-cache, no-store, must-revalidate");
                r.set("Pragma", "no-cache");
            }
            ("/html/browsers/history/the-location-interface/resources/", "reload_post_1-1.py") => {
                r.set("Content-Type", "text/html");
                r.body = b"<script>onload = function() {opener.next()}\ndocument.write(Math.random());</script><form method=\"POST\" action=\"\"><input type=hidden name=test value=test><input type=submit></form><button onclick=\"location.reload()\">Reload</button>".to_vec();
            }
            ("/fetch/api/resources/", "redirect.py") => return Some(self.fetch_redirect(req)),
            ("/common/security-features/subresource/", "script.py" | "worker.py" | "shared-worker.py" | "static-import.py" | "xhr.py") => {
                return Some(self.security_subresource(name, req));
            }
            ("/fetch/api/resources/", "clean-stash.py") => {
                let taken = q("token").and_then(|t| self.stash.borrow_mut().remove(&t));
                r.body = if taken.is_some() { b"1".to_vec() } else { b"0".to_vec() };
            }
            ("/fetch/api/resources/", "stash-take.py") => {
                let key = format!("{dir}{}", q("key").unwrap_or_default());
                r.set("Access-Control-Allow-Origin", "*");
                r.set("Content-Type", "application/json");
                r.body = self.stash.borrow_mut().remove(&key).unwrap_or_else(|| "null".into()).into_bytes();
            }
            ("/fetch/api/resources/", "stash-put.py") => {
                if method == "OPTIONS" {
                    for h in ["Access-Control-Allow-Origin", "Access-Control-Allow-Methods", "Access-Control-Allow-Headers"] {
                        r.set(h, "*");
                    }
                    r.body = b"done".to_vec();
                    return Some(r);
                }
                if !req.has("disallow_cross_origin") {
                    r.set("Access-Control-Allow-Origin", "*");
                }
                let key = format!("{dir}{}", q("key").unwrap_or_default());
                // Se guarda en JSON: `stash-take.py` lo devuelve asi.
                self.stash.borrow_mut().insert(key, json_string(&q("value").unwrap_or_default()));
                r.body = b"done".to_vec();
            }
            ("/xhr/resources/", "access-control-basic-allow.py") => {
                r.set("Content-Type", "text/plain");
                r.set("Access-Control-Allow-Credentials", "true");
                r.set("Access-Control-Allow-Origin", req.header("origin").unwrap_or(""));
                r.body = b"PASS: Cross-domain access allowed.".to_vec();
            }
            ("/xhr/resources/", "access-control-basic-allow-star.py") => {
                r.set("Content-Type", "text/plain");
                r.set("Access-Control-Allow-Origin", "*");
                r.body = b"PASS: Cross-domain access allowed.".to_vec();
            }
            ("/xhr/resources/", "delay.py") => {
                r.add("Access-Control-Allow-Origin", "*");
                r.add("Access-Control-Allow-Methods", "YO");
                r.add("Content-type", "text/plain");
                r.body = b"TEST_DELAY".to_vec();
            }
            ("/xhr/resources/", "corsenabled.py") => {
                r.add("Access-Control-Allow-Origin", "*");
                r.add("Access-Control-Allow-Credentials", "true");
                r.add("Access-Control-Allow-Methods", "GET, POST, PUT, FOO");
                r.add("Access-Control-Allow-Headers", "x-test, x-foo");
                r.add("Access-Control-Expose-Headers", "x-request-method, x-request-content-type, x-request-query, x-request-content-length, x-request-data");
                if req.has("safelist_content_type") {
                    r.add("Access-Control-Allow-Headers", "content-type");
                }
                r.add("X-Request-Method", method);
                r.add("X-Request-Query", query);
                r.add("X-Request-Content-Length", content_len);
                r.add("X-Request-Content-Type", content_type);
                r.add("X-Request-Data", String::from_utf8_lossy(req.body).into_owned());
                r.body = b"Test".to_vec();
            }
            ("/xhr/resources/", "headers.py") => {
                r.set("Content-Type", "text/plain");
                r.set("X-Custom-Header", "test");
                r.set("Set-Cookie", "test");
                r.set("Set-Cookie2", "test");
                r.set("X-Custom-Header-Empty", "");
                r.set("X-Custom-Header-Comma", "1");
                r.add("X-Custom-Header-Comma", "2");
                // `…` en UTF-8, byte a byte (cabecera isomorfica).
                r.set("X-Custom-Header-Bytes", "\u{e2}\u{80}\u{a6}");
                r.body = b"TEST".to_vec();
            }
            ("/xhr/resources/", "echo-method.py") => {
                r.set("Content-type", "text/plain");
                r.body = method.as_bytes().to_vec();
            }
            ("/xhr/resources/", "requri.py") => {
                r.body = if req.has("full") { req.url.as_str() } else { req.url.path_and_query() }.as_bytes().to_vec();
            }
            ("/fetch/api/resources/" | "/xhr/resources/", "trickle.py") => {
                if !req.has("notype") {
                    r.set("Content-type", "text/plain");
                }
                let n: usize = q("count").and_then(|c| c.parse().ok()).unwrap_or(50);
                r.body = b"TEST_TRICKLE\n".repeat(n.min(MAX_TRICKLE));
            }
            ("/fetch/api/resources/", "dump-authorization-header.py") => {
                r.set("Access-Control-Allow-Origin", req.header("origin").unwrap_or("*"));
                r.set("Access-Control-Allow-Credentials", "true");
                r.set("Cache-Control", "no-cache");
                r.body = req.header("Authorization").unwrap_or("none").as_bytes().to_vec();
            }
            ("/fetch/api/resources/", "preflight.py") => return Some(self.fetch_preflight(req)),
            ("/encoding/resources/", "text-plain-charset.py") => {
                r.set("Content-Type", format!("text/plain;charset={}", q("label").unwrap_or_default()));
                r.body = b"hello encoding".to_vec();
            }
            ("/encoding/resources/", "text-html-meta-charset.py") => {
                r.set("Content-Type", "text/html");
                r.body = format!("<meta charset=\"{}\">hello encoding", q("label").unwrap_or_default()).into_bytes();
            }
            ("/fetch/cross-origin-resource-policy/resources/", "hello.py") => {
                r.add("Cross-Origin-Resource-Policy", q("corp").unwrap_or_default());
                if let Some(o) = req.header("origin") {
                    r.add("Access-Control-Allow-Origin", o);
                }
                r.body = b"hello".to_vec();
            }
            ("/xhr/resources/", "parse-headers.py") => {
                if let Some(v) = q("my-custom-header") {
                    r.set("My-Custom-Header", v);
                }
            }
            ("/FileAPI/file/resources/", "echo-content-escaped.py") => {
                r.add("X-Request-Method", method);
                r.add("X-Request-Content-Length", content_len);
                r.add("X-Request-Content-Type", content_type);
                r.add("Content-Type", "text/plain; charset=UTF-8");
                let mut out = Vec::new();
                for &b in req.body {
                    match b {
                        0..=0x1f | 0x7f.. => out.extend_from_slice(format!("\\x{b:02x}").as_bytes()),
                        b'\\' => out.extend_from_slice(b"\\\\"),
                        b => out.push(b),
                    }
                }
                r.body = String::from_utf8_lossy(&out).replace("\\x0d\\x0a", "\r\n").into_bytes();
            }
            ("/fetch/content-type/resources/", "content-type.py") => {
                // Varias `Content-Type` (o una con los valores separados por comas) y `nosniff`.
                let values = req.url.search_params().get_all("value").into_iter().map(str::to_string).collect::<Vec<_>>();
                r.add("X-Content-Type-Options", "nosniff");
                if req.has("single_header") {
                    r.add("Content-Type", values.join(","));
                } else {
                    for v in values {
                        r.add("Content-Type", v);
                    }
                }
                r.body = q("content").unwrap_or_else(|| "<b>hi</b>\n".into()).into_bytes();
            }
            ("/fetch/metadata/resources/", "echo-as-json.py") => {
                r.add("Content-Type", "application/json");
                r.add("Access-Control-Allow-Credentials", "true");
                if let Some(o) = req.header("origin") {
                    r.add("Access-Control-Allow-Origin", o);
                }
                if method == "OPTIONS" {
                    if req.header("sec-fetch-mode") != Some("cors") {
                        return Some(Reply::new(403, "Failed"));
                    }
                    r.add("Access-Control-Allow-Methods", "*");
                    r.add("Access-Control-Allow-Headers", "*");
                } else {
                    r.body = metadata_json(req).into_bytes();
                }
            }
            ("/fetch/metadata/resources/", "record-headers.py") => {
                if req.has("requireOPTIONS") && method != "OPTIONS" {
                    return Some(r);
                }
                let key = format!("record-headers:{}", q("key").unwrap_or_default());
                if req.has("retrieve") {
                    return Some(match self.stash.borrow_mut().remove(&key) {
                        Some(v) => Reply::ok(v),
                        None => Reply::new(204, "No Content"),
                    });
                }
                // Como `request.headers` de wptserve en JSON: nombre en minusculas y lista de valores.
                let mut names: Vec<String> = Vec::new();
                for (n, _) in &req.headers {
                    let n = n.to_ascii_lowercase();
                    if !names.contains(&n) {
                        names.push(n);
                    }
                }
                let fields: Vec<String> = names
                    .iter()
                    .map(|n| {
                        let values: Vec<String> = req.headers.iter().filter(|h| h.0.eq_ignore_ascii_case(n)).map(|h| json_string(&h.1)).collect();
                        format!("{}: [{}]", json_string(n), values.join(", "))
                    })
                    .collect();
                self.stash.borrow_mut().insert(key, format!("{{{}}}", fields.join(", ")));
                r.set("Access-Control-Allow-Origin", "*");
                r.set("Cache-Control", "no-cache, no-store, must-revalidate");
                if let Some(m) = q("mime") {
                    r.set("Content-Type", m);
                }
                r.body = q("body").unwrap_or_default().into_bytes();
            }
            ("/fetch/metadata/resources/", "record-header.py") => {
                let key = format!("record-header:{}", q("file").unwrap_or_default());
                if req.has("retrieve") {
                    let v = self.stash.borrow_mut().remove(&key);
                    r.body = v.unwrap_or_else(|| "No header has been recorded".into()).into_bytes();
                    return Some(r);
                }
                self.stash.borrow_mut().insert(key.clone(), metadata_json(req));
                r.set("Access-Control-Allow-Origin", "*");
                r.set("Cache-Control", "no-cache, no-store, must-revalidate");
                let file = q("file").unwrap_or_default();
                let read = |p: &str| std::fs::read(self.root.join(p)).unwrap_or_default();
                if file.starts_with("image") {
                    r.set("Content-Type", "image/png");
                    r.body = read("media/1x1-green.png");
                } else if file.starts_with("track") {
                    r.body = b"WEBVTT".to_vec();
                } else if file.starts_with("font") {
                    r.set("Content-Type", "application/x-font-ttf");
                    r.body = read("fonts/Ahem.ttf");
                } else if file.starts_with("script") || file.starts_with("worker") {
                    r.set("Content-Type", "application/javascript");
                } else if file.starts_with("style") {
                    r.set("Content-Type", "text/css");
                }
            }
            ("/fetch/api/resources/", "authentication.py") => match basic_auth(req) {
                Some((u, p)) if u == "user" && p == "password" => r.body = b"Authentication done".to_vec(),
                _ => {
                    r = Reply::new(401, "Unauthorized");
                    r.add("WWW-Authenticate", format!("Basic realm=\"{}\"", q("realm").unwrap_or_else(|| "test".into())));
                    r.body = b"Please login with credentials 'user' and 'password'".to_vec();
                }
            },
            ("/xhr/resources/", "authentication.py") => {
                let token = req.header("X-User").map(str::to_string);
                match basic_auth(req) {
                    None => {
                        if token.as_ref().is_some_and(|t| self.stash.borrow_mut().remove(t).is_some()) {
                            r.body = b"FAIL (did not authorize)".to_vec();
                        } else {
                            if let Some(t) = &token {
                                self.stash.borrow_mut().insert(t.clone(), "1".into());
                            }
                            r = Reply::new(401, "Unauthorized");
                            r.add("WWW-Authenticate", "Basic realm=\"test\"");
                            r.body = b"FAIL (should be transparent)".to_vec();
                        }
                    }
                    Some((u, p)) => {
                        let challenged = token.as_ref().and_then(|t| self.stash.borrow_mut().remove(t)).is_some_and(|v| v == "1");
                        r.add("XHR-USER", token.unwrap_or_default());
                        r.add("SES-USER", u.clone());
                        r.add("X-challenge", if challenged { "DID" } else { "DID-NOT" });
                        r.body = format!("{u}\n{p}").into_bytes();
                    }
                }
            }
            ("/fetch/api/resources/", "infinite-slow-response.py") => {
                let key = |k: Option<String>| k.filter(|k| !k.is_empty()).map(|k| format!("{dir}{k}"));
                let state_key = key(q("stateKey"));
                if let Some(k) = &state_key {
                    self.stash.borrow_mut().insert(k.clone(), json_string("open"));
                }
                r.set("Content-type", "text/plain");
                r.body = b".".repeat(2048);
                r.endless = Some(Endless { state_key, abort_key: key(q("abortKey")) });
            }
            ("/resource-timing/resources/", "status-code.py") => {
                r.status = q("status").and_then(|s| s.parse().ok()).unwrap_or(200);
                r.text = String::new();
                if let Some(v) = q("tao_value") {
                    r.set("timing-allow-origin", v);
                }
                if let Some(v) = q("allow_origin") {
                    r.set("access-control-allow-origin", v);
                }
            }
            ("/resource-timing/resources/", "content-type.py") => {
                if let Some(s) = q("status").and_then(|s| s.parse().ok()) {
                    r.status = s;
                }
                for (param, header) in [("content_type", "content-type"), ("allow_origin", "access-control-allow-origin"), ("tao_value", "timing-allow-origin")]
                {
                    if let Some(v) = q(param) {
                        r.set(header, v);
                    }
                }
            }
            ("/resource-timing/resources/", "empty.py") => r.set("Content-Type", "text/plain"),
            ("/resource-timing/", "sleep.py") => {}
            ("/resource-timing/resources/", "redirect-cors.py") => {
                if let Some(v) = q("allow_origin") {
                    r.set("Access-Control-Allow-Origin", v);
                }
                if let Some(v) = q("timing_allow_origin") {
                    r.set("Timing-Allow-Origin", v);
                }
                if method == "OPTIONS" {
                    r.status = 204;
                    if let Some(m) = req.header("Access-Control-Request-Method") {
                        r.set("Access-Control-Allow-Methods", m);
                    }
                    if let Some(h) = req.header("Access-Control-Request-Headers") {
                        r.set("Access-Control-Allow-Headers", h);
                    }
                } else {
                    r.status = 302;
                    r.set("Location", q("location").unwrap_or_default());
                }
            }
            ("/resource-timing/resources/", "multi_redirect.py") => {
                let step: u32 = q("step").and_then(|s| s.parse().ok()).unwrap_or(1);
                let page = q("page_origin").unwrap_or_default();
                let cross = q("cross_origin").unwrap_or_default();
                let fin = q("final_resource").unwrap_or_default();
                let tao = q("tao_value").unwrap_or_else(|| "*".into());
                let steps: i32 = q("tao_steps").and_then(|s| s.parse().ok()).unwrap_or(0);
                let path = format!(
                    "/resource-timing/resources/multi_redirect.py?page_origin={page}&cross_origin={cross}&final_resource={}&tao_value={tao}&tao_steps={}&step=",
                    form_encode(&fin).replace("%2F", "/").replace('+', "%20"),
                    steps - 1
                );
                if steps > 0 {
                    r.set("timing-allow-origin", tao);
                }
                let location = match step {
                    1 => format!("{cross}{path}2"),
                    2 => format!("{page}{path}3"),
                    _ => format!("{page}{fin}"),
                };
                r.status = 302;
                r.set("Location", location);
            }
            ("/resource-timing/resources/", "TAOResponse.py") => {
                let origin = req.header("origin").map(str::to_string);
                if let Some(o) = &origin {
                    r.set("Access-Control-Allow-Origin", o.clone());
                }
                let o = origin.unwrap_or_default();
                match q("tao").unwrap_or_default().as_str() {
                    "wildcard" => r.set("Timing-Allow-Origin", "*"),
                    "null" => r.set("Timing-Allow-Origin", "null"),
                    "Null" => r.set("Timing-Allow-Origin", "Null"),
                    "origin" => r.set("Timing-Allow-Origin", o),
                    "space" => r.set("Timing-Allow-Origin", format!("{o} *")),
                    "multi" => {
                        r.set("Timing-Allow-Origin", o);
                        r.add("Timing-Allow-Origin", "*");
                    }
                    "multi_wildcard" => {
                        r.set("Timing-Allow-Origin", "*");
                        r.add("Timing-Allow-Origin", "*");
                    }
                    "match_origin" => {
                        r.set("Timing-Allow-Origin", o);
                        r.add("Timing-Allow-Origin", "fake");
                    }
                    "match_wildcard" => {
                        r.set("Timing-Allow-Origin", "fake");
                        r.add("Timing-Allow-Origin", "*");
                    }
                    "uppercase" => r.set("Timing-Allow-Origin", o.to_ascii_uppercase()),
                    t if t.starts_with("origin_port_") => {
                        let host = o.rsplitn(2, ':').last().unwrap_or("").to_string();
                        let host = if o.matches(':').count() >= 2 { host } else { o.clone() };
                        r.set("Timing-Allow-Origin", format!("{host}:{}", &t["origin_port_".len()..]));
                    }
                    _ => {}
                }
                if req.has("img") {
                    r.set("Content-Type", "image/png");
                    r.body = std::fs::read(self.root.join("resource-timing/resources/blue.png")).unwrap_or_default();
                } else {
                    r.set("Content-Type", "text/plain");
                    r.body = b"TEST".to_vec();
                }
            }
            ("/resource-timing/resources/", "fake_responses.py") => {
                if method == "OPTIONS" {
                    r = Reply::new(204, "No Content");
                    r.set("Access-Control-Allow-Headers", "*");
                    r.set("Access-Control-Allow-Origin", "*");
                    return Some(r);
                }
                let tag = q("tag");
                let date = q("date").unwrap_or_default();
                r.set("Access-Control-Allow-Origin", "*");
                r.set("Timing-Allow-Origin", "*");
                if let Some(t) = &tag {
                    r.set("ETag", format!("\"{t}\""));
                } else if !date.is_empty() {
                    r.set("Last-Modified", date.clone());
                }
                if let Some(loc) = q("redirect") {
                    (r.status, r.text) = (302, "Moved".into());
                    r.set("Location", loc);
                    return Some(r);
                }
                if let Some(u) = q("url") {
                    let name = u.split('?').next().unwrap_or("");
                    if name.contains("..") {
                        return Some(Reply::new(404, "Not Found"));
                    }
                    r.set("Content-Type", "text/javascript");
                    r.body = std::fs::read(self.root.join("resource-timing/resources").join(name)).unwrap_or_default();
                    return Some(r);
                }
                let matched = tag.as_ref().is_some_and(|t| req.header("If-None-Match") == Some(t.as_str()))
                    || (!date.is_empty() && req.header("If-Modified-Since") == Some(date.as_str()));
                if matched {
                    (r.status, r.text) = (304, "SUPERCOOL".into());
                } else {
                    r.set("Content-Type", "text/plain");
                    r.body = b"MAYBE NOT".to_vec();
                }
            }
            ("/resource-timing/resources/", "compressed-js.py") => {
                // El navegador entrega el cuerpo ya descomprimido: aqui se da el original.
                r.set("Content-Type", "text/javascript");
                if let Some(v) = q("allow_origin") {
                    r.set("access-control-allow-origin", v);
                }
                if let Some(e) = q("content_encoding") {
                    r.set("Content-Encoding", e);
                    r.body = std::fs::read(self.root.join("resource-timing/resources/dummy.js")).unwrap_or_default();
                }
            }
            ("/resource-timing/", "SyntheticResponse.py") => {
                // Argumentos en orden: `redirect:`, `mime:`, `send:`, `status:` (las esperas no cuentan).
                let query = req.url.query().unwrap_or("").to_string();
                let unq = |v: &str| percent_decode(v);
                for arg in query.split('&') {
                    if arg.starts_with("ignored") || arg.ends_with("ms") {
                        continue;
                    } else if let Some(v) = arg.strip_prefix("redirect:") {
                        let mut x = Reply::new(302, "WEBPERF MARKETING");
                        x.add("Location", unq(v));
                        x.body = b"TEST".to_vec();
                        return Some(x);
                    } else if let Some(v) = arg.strip_prefix("mime:") {
                        r.add("Content-Type", unq(v));
                    } else if let Some(v) = arg.strip_prefix("send:") {
                        r.body.extend_from_slice(unq(v).as_bytes());
                    } else if let Some(v) = arg.strip_prefix("status:") {
                        r.status = unq(v).parse().unwrap_or(200);
                    }
                }
            }
            _ => return Some(Reply::new(404, "Not Found")),
        }
        Some(r)
    }

    /// `common/security-features/subresource/*.py`, los recursos de las pruebas generadas de CSP:
    /// redirigen, apuntan en el almacen que la peticion llego al servidor (con lo que la prueba
    /// sabe si la politica la paro) y contestan con el guion de su plantilla.
    fn security_subresource(&self, name: &str, req: &Request) -> Reply {
        let q = |n: &str| req.get(n);
        let u = req.url;
        if let Some(kind) = q("redirection").filter(|k| k != "no-redirect") {
            let host = u.host_port();
            let host = match kind.as_str() {
                "keep-origin" => host,
                "swap-origin" => host.strip_prefix("www1.").map_or_else(|| format!("www1.{host}"), str::to_string),
                _ => return Reply::new(404, "Not Found"),
            };
            let query: Vec<&str> = u.query().unwrap_or("").split('&').filter(|p| !p.starts_with("redirection=")).collect();
            let mut r = Reply::new(301, "Moved Permanently");
            r.add("Access-Control-Allow-Origin", "*");
            r.add("Location", format!("{}://{host}{}?{}", u.scheme(), u.path(), query.join("&")));
            return r;
        }
        let mut r = Reply::ok(Vec::new());
        r.add("Access-Control-Allow-Origin", "*");
        r.add("Cache-Control", "no-cache; must-revalidate");
        let key = format!("subresource:{}", q("key").unwrap_or_default());
        match q("action").as_deref() {
            Some("put") => {
                self.stash.borrow_mut().insert(key, q("value").unwrap_or_default());
                r.add("Content-Type", "text/javascript");
                r.body = b"{\"status\": \"success\"}".to_vec();
                return r;
            }
            Some("take") => {
                let taken = self.stash.borrow_mut().remove(&key);
                let status = if taken.is_some() { "blocked" } else { "allowed" };
                r.add("Content-Type", "text/javascript");
                r.body = format!("{{\"status\": \"{status}\"}}").into_bytes();
                return r;
            }
            // Llego la peticion: se borra lo que puso la prueba.
            Some("purge") => {
                self.stash.borrow_mut().remove(&key);
            }
            _ => {}
        }
        let fields: Vec<String> = req.headers.iter().map(|(n, v)| format!("{}: {}", json_string(&n.to_ascii_lowercase()), json_string(v))).collect();
        let headers = format!("{{{}}}", fields.join(", "));
        if name == "xhr.py" {
            r.add("Content-Type", "application/json");
            r.body = format!("{{\"headers\": {headers}}}").into_bytes();
            return r;
        }
        let template = name.replace(".py", ".js.template");
        let template = std::fs::read_to_string(self.root.join("common/security-features/subresource/template").join(template)).unwrap_or_default();
        r.add("Content-Type", "application/javascript");
        if name == "static-import.py" {
            let policy = match q("contentSecurityPolicy").as_deref() {
                Some("script-src-wildcard") => Some("script-src * 'unsafe-inline'"),
                Some("script-src-self") => Some("script-src 'self' 'unsafe-inline'"),
                Some("script-src-none") => Some("script-src 'none'"),
                Some("worker-src-wildcard") => Some("worker-src *"),
                Some("worker-src-self") => Some("worker-src 'self'"),
                Some("worker-src-none") => Some("worker-src 'none'"),
                _ => None,
            };
            if let Some(p) = policy {
                r.add("Content-Security-Policy", p);
            }
        }
        r.body = template.replace("%(headers)s", &headers).replace("%(import_url)s", &q("import_url").unwrap_or_default()).into_bytes();
        r
    }

    /// `fetch/api/resources/redirect.py`: cuenta las redirecciones en el almacen, con consulta
    /// previa opcional y parametros que pasan a la siguiente URL.
    fn fetch_redirect(&self, req: &Request) -> Reply {
        let mut r = Reply::new(302, "Found");
        r.add("Content-Type", "text/plain");
        r.add("Cache-Control", "no-cache");
        r.add("Pragma", "no-cache");
        match req.header("Origin") {
            Some(o) => {
                r.add("Access-Control-Allow-Origin", o);
                r.add("Access-Control-Allow-Credentials", "true");
            }
            None => r.add("Access-Control-Allow-Origin", "*"),
        }
        let token = req.get("token");
        // Estado del manejador original: cuenta de redirecciones y si hubo consulta previa.
        let stored = token.as_ref().and_then(|t| self.stash.borrow_mut().remove(t));
        let (mut count, mut preflight) =
            stored.and_then(|s| s.split_once(',').map(|(a, b)| (a.parse().unwrap_or(0u32), b.to_string()))).unwrap_or((0, "0".into()));
        let save = |count: u32, preflight: &str| {
            if let Some(t) = &token {
                self.stash.borrow_mut().insert(t.clone(), format!("{count},{preflight}"));
            }
        };
        if req.method == "OPTIONS" {
            if let Some(h) = req.get("allow_headers") {
                r.add("Access-Control-Allow-Headers", h);
            }
            preflight = "1".into();
            if !req.has("redirect_preflight") {
                save(count, &preflight);
                (r.status, r.text) = (200, "OK".into());
                return r;
            }
        }
        if let Some(s) = req.get("redirect_status").and_then(|s| s.parse().ok()) {
            r.status = s;
        }
        count += 1;
        if let Some(mut url) = req.get("location") {
            if !req.has("simple") {
                let scheme = url
                    .split_once(':')
                    .map(|s| s.0.to_ascii_lowercase())
                    .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)));
                if scheme.as_deref().is_none_or(|s| s == "http" || s == "https") {
                    url.push(if url.contains('?') { '&' } else { '?' });
                    // Como el diccionario de Python: en orden y sin repetir clave (vale la primera).
                    let mut seen: Vec<String> = Vec::new();
                    let mut parts = Vec::new();
                    for (k, v) in req.url.search_params().iter() {
                        if !seen.iter().any(|s| s == k) {
                            seen.push(k.to_string());
                            parts.push(format!("{}={}", form_encode(k), form_encode(v)));
                        }
                    }
                    url.push_str(&parts.join("&"));
                    url.push_str(&format!("&count={count}"));
                }
            }
            r.add("Location", url);
        }
        if let Some(p) = req.get("redirect_referrerpolicy") {
            r.add("Referrer-Policy", p);
        }
        save(count, &preflight);
        if let Some(max) = req.get("max_count").and_then(|m| m.parse::<u32>().ok())
            && token.is_some()
            && count > max
        {
            return Reply::ok((count - 1).to_string());
        }
        r
    }

    /// `fetch/api/resources/preflight.py`: cuenta y recuerda las consultas previas por `token`.
    fn fetch_preflight(&self, req: &Request) -> Reply {
        let q = |n: &str| req.get(n);
        let mut r = Reply::ok(Vec::new());
        r.add("Content-Type", "text/plain");
        let token = q("token");
        let mut st = token.as_ref().and_then(|t| self.preflights.borrow_mut().remove(t)).unwrap_or_default();
        let save = |st: Preflight| {
            if let Some(t) = &token {
                self.preflights.borrow_mut().insert(t.clone(), st);
            }
        };
        let should_fail = req.method != "OPTIONS" && st.fail_next;
        if should_fail {
            st.fail_next = false;
        } else if let Some(origins) = q("origin") {
            for o in origins.split(", ") {
                r.add("Access-Control-Allow-Origin", o);
            }
        } else {
            r.add("Access-Control-Allow-Origin", "*");
        }
        if req.has("clear-stash") {
            r.body = if st.preflight { b"1".to_vec() } else { b"0".to_vec() };
            return r;
        }
        if req.has("options-count") {
            r.body = st.options_count.to_string().into_bytes();
            save(st);
            return r;
        }
        if req.has("fail-next") {
            st.fail_next = true;
            save(st);
            r.body = b"1".to_vec();
            return r;
        }
        if req.has("credentials") {
            r.add("Access-Control-Allow-Credentials", "true");
        }
        if req.method == "OPTIONS" {
            if req.header("Access-Control-Request-Method").is_none() {
                return Reply { body: b"ERROR: No access-control-request-method in preflight!".to_vec(), ..Reply::new(400, "Bad Request") };
            }
            if req.header("Accept") != Some("*/*") {
                return Reply { body: b"ERROR: Invalid access in preflight!".to_vec(), ..Reply::new(400, "Bad Request") };
            }
            if req.has("control_request_headers") {
                st.control_request_headers = req.header("Access-Control-Request-Headers").map(str::to_string);
            }
            for (param, header) in
                [("max_age", "Access-Control-Max-Age"), ("allow_headers", "Access-Control-Allow-Headers"), ("allow_methods", "Access-Control-Allow-Methods")]
            {
                if let Some(v) = q(param) {
                    r.add(header, v);
                }
            }
            r.status = q("preflight_status").and_then(|s| s.parse().ok()).unwrap_or(200);
            st.preflight = true;
            st.referrer = req.header("Referer").unwrap_or("").to_string();
            st.options_count += 1;
            save(st);
            return r;
        }
        r.add("Access-Control-Expose-Headers", "x-did-preflight, x-control-request-headers, x-referrer, x-preflight-referrer, x-origin");
        r.add("x-did-preflight", if st.preflight { "1" } else { "0" });
        if let Some(h) = &st.control_request_headers {
            r.add("x-control-request-headers", h.clone());
        }
        r.add("x-preflight-referrer", st.referrer.clone());
        r.add("x-referrer", req.header("Referer").unwrap_or(""));
        r.add("x-origin", req.header("Origin").unwrap_or(""));
        save(st);
        r
    }

    /// La pagina corto una respuesta sin fin, o se pidio cerrarla: queda `closed` en el almacen.
    pub fn endless_closed(&self, e: &Endless) {
        if let Some(k) = &e.state_key {
            self.stash.borrow_mut().insert(k.clone(), json_string("closed"));
        }
    }

    /// Si alguien pidio cerrar la respuesta sin fin (`abortKey` en el almacen).
    pub fn endless_should_close(&self, e: &Endless) -> bool {
        e.abort_key.as_ref().is_some_and(|k| self.stash.borrow_mut().remove(k).is_some())
    }

    // --- La parte de red del navegador ---

    /// La peticion de la pagina `page` (su URL), como la haria el navegador: anade `Origin` y
    /// `Referer`, hace la consulta previa si CORS la exige, sigue redirecciones segun `redirect` y
    /// filtra segun el tipo.
    /// `csp_src`: las fuentes de `connect-src` del documento, que cada redireccion tiene que
    /// cumplir antes de pedir su destino (como hace el navegador).
    pub fn fetch(&self, page: &str, req: &FetchRequest, csp_src: &[Vec<String>]) -> Outcome {
        let Ok(doc) = Url::parse(page) else { return Outcome::NetworkError };
        let doc_origin = doc.origin().serialize();
        let page_origin = doc_origin.as_str();
        let mut policy = req.referrer_policy.unwrap_or(ReferrerPolicy::StrictOriginWhenCrossOrigin);
        let Ok(mut url) = Url::parse(&req.url) else { return Outcome::NetworkError };
        let mut method = req.method.clone();
        let mut body = req.body.as_ref().map(|b| b.to_vec()).unwrap_or_default();
        let mut headers = req.headers.clone();
        let mut redirected = false;
        // Fetch: una vez que una redireccion pasa por otro origen, la respuesta es de otro origen.
        let mut tainted = false;
        // Fetch, "tainted origin flag": una redireccion entre dos origenes que no son el de la
        // pagina hace que `Origin` pase a ser "null" (y con el, la comprobacion CORS).
        let mut origin_tainted = false;
        let document = page_origin.to_string();
        // Fetch Metadata: el peor `Sec-Fetch-Site` de todas las URL de la cadena.
        let mut site_rank = 0usize;
        let mut authorized = false;
        for _ in 0..=MAX_REDIRECTS {
            if !matches!(url.scheme(), "http" | "https") || !url.host_str().is_some_and(is_wpt_host) {
                return Outcome::NetworkError;
            }
            let cross = url.origin().serialize() != document;
            tainted |= cross;
            if req.mode == RequestMode::SameOrigin && tainted {
                return Outcome::NetworkError;
            }
            let cors = req.mode == RequestMode::Cors && tainted;
            let origin = if origin_tainted { "null".to_string() } else { page_origin.to_string() };
            let page_origin = origin.as_str();
            let mut sent = headers.clone();
            if (cors || !matches!(method.as_str(), "GET" | "HEAD")) && !sent.iter().any(|h| h.0.eq_ignore_ascii_case("Origin")) {
                sent.push(("Origin".into(), origin.clone()));
            }
            if !body.is_empty() || matches!(method.as_str(), "POST" | "PUT") {
                sent.push(("Content-Length".into(), body.len().to_string()));
            }
            if let Some(r) = referrer(policy, &doc, &url) {
                sent.push(("Referer".into(), r));
            }
            // Fetch Metadata: solo a URL de confianza (https).
            let rank = if !cross {
                0
            } else if site_of(url.hostname()) == site_of(doc.hostname()) && url.scheme() == doc.scheme() {
                1
            } else {
                2
            };
            site_rank = site_rank.max(rank);
            if url.scheme() == "https" {
                let dest = match req.destination {
                    Destination::Style => "style",
                    Destination::Image => "image",
                    Destination::Font => "font",
                    Destination::Script => "script",
                    Destination::Empty => "empty",
                    Destination::Media => "video",
                    Destination::Worker => "worker",
                };
                let mode = match req.mode {
                    RequestMode::Cors => "cors",
                    RequestMode::NoCors => "no-cors",
                    RequestMode::SameOrigin => "same-origin",
                    RequestMode::Navigate => "navigate",
                };
                let site = ["same-origin", "same-site", "cross-site"][site_rank];
                sent.extend([("Sec-Fetch-Dest".into(), dest.into()), ("Sec-Fetch-Mode".into(), mode.into()), ("Sec-Fetch-Site".into(), site.into())]);
            }
            // Autenticacion HTTP: si la URL lleva usuario y clave y ya hubo un 401, se repite con ellos.
            if authorized && let Some(a) = url_credentials(&url) {
                sent.push(("Authorization".into(), format!("Basic {}", base64(a.as_bytes()))));
            }
            // La consulta previa la deciden las cabeceras del autor: con las que pone la red
            // (`Referer`, `Sec-Fetch-*`) toda peticion a otro origen la pediria.
            if cors && needs_preflight(&method, &headers) {
                // Fetch, "CORS-preflight fetch": `Accept: */*`, el metodo, las cabeceras no seguras (si
                // hay) y el mismo `Referer`.
                let mut pre_headers =
                    vec![("Accept".into(), "*/*".into()), ("Origin".into(), page_origin.to_string()), ("Access-Control-Request-Method".into(), method.clone())];
                let names = unsafe_names(&headers);
                if !names.is_empty() {
                    pre_headers.push(("Access-Control-Request-Headers".into(), names.join(",")));
                }
                if let Some(r) = sent.iter().find(|h| h.0 == "Referer") {
                    pre_headers.push(r.clone());
                }
                let pre = Request { method: "OPTIONS", url: &url, headers: pre_headers, body: &[] };
                let p = self.respond(&pre);
                if !(200..300).contains(&p.status) || !cors_allowed(&p, page_origin, req) || !preflight_allows(&p, &method, &headers, req) {
                    return Outcome::NetworkError;
                }
            }
            let r = self.respond(&Request { method: &method, url: &url, headers: sent, body: &body });
            if r.status == 401
                && !authorized
                && req.credentials != Credentials::Omit
                && url_credentials(&url).is_some()
                && r.header("WWW-Authenticate").is_some_and(|v| v.to_ascii_lowercase().starts_with("basic"))
            {
                authorized = true;
                continue;
            }
            if let Some(e) = r.endless.clone() {
                let ct = r.header("Content-Type").unwrap_or("").to_string();
                let head = ResponseHead {
                    url: url.as_str().to_string(),
                    status: r.status,
                    content_type: ct,
                    headers: r.headers.clone(),
                    status_text: r.text.clone(),
                    redirected,
                    cors,
                    ..ResponseHead::default()
                };
                return Outcome::Endless(head, r.body, e);
            }
            if matches!(r.status, 301 | 302 | 303 | 307 | 308)
                && let Some(loc) = r.header("Location")
            {
                match req.redirect {
                    RedirectMode::Error => return Outcome::NetworkError,
                    RedirectMode::Manual => {
                        return Outcome::Response(ResponseHead { opaque: true, ..ResponseHead::default() }, Vec::new());
                    }
                    RedirectMode::Follow => {}
                }
                if cors && !cors_allowed(&r, page_origin, req) {
                    return Outcome::NetworkError;
                }
                let Ok(next) = url.join(loc) else { return Outcome::NetworkError };
                // Fetch: en modo CORS no se sigue a una URL con usuario hacia otro origen.
                if req.mode == RequestMode::Cors && url_credentials(&next).is_some() && (cors || next.origin().serialize() != document) {
                    return Outcome::NetworkError;
                }
                if !rsm_webapi::csp_redirect_allowed(csp_src, &next, &doc) {
                    return Outcome::CspBlocked(next.origin().serialize());
                }
                // Fetch: la politica que diga la redireccion vale para lo que sigue.
                if let Some(p) = r.header("Referrer-Policy").and_then(ReferrerPolicy::parse) {
                    policy = p;
                }
                if next.origin().serialize() != url.origin().serialize() && url.origin().serialize() != document {
                    origin_tainted = true;
                }
                // 303 (salvo HEAD), y 301/302 con POST: pasan a GET sin cuerpo.
                if (r.status == 303 && method != "HEAD") || (matches!(r.status, 301 | 302) && method == "POST") {
                    method = "GET".into();
                    body.clear();
                    let gone = ["content-type", "content-length", "content-encoding", "content-language", "content-location"];
                    headers.retain(|h| !gone.contains(&h.0.to_ascii_lowercase().as_str()));
                }
                url = next;
                redirected = true;
                continue;
            }
            if cors && !cors_allowed(&r, page_origin, req) {
                return Outcome::NetworkError;
            }
            // Con varias `Content-Type`, el valor combinado de la lista de cabeceras (Fetch, "get").
            let ct = r.headers.iter().filter(|h| h.0.eq_ignore_ascii_case("Content-Type")).map(|h| h.1.as_str()).collect::<Vec<_>>().join(", ");
            if req.mode == RequestMode::NoCors && tainted {
                return Outcome::Response(ResponseHead { content_type: ct, opaque: true, ..ResponseHead::default() }, r.body);
            }
            let headers = r.headers.into_iter().filter(|h| !h.0.eq_ignore_ascii_case("set-cookie") && !h.0.eq_ignore_ascii_case("set-cookie2")).collect();
            let head = ResponseHead {
                url: url.as_str().to_string(),
                status: r.status,
                content_type: ct,
                headers,
                opaque: false,
                status_text: r.text,
                redirected,
                cors,
                constructed: false,
                opaque_redirect: false,
            };
            return Outcome::Response(head, r.body);
        }
        Outcome::NetworkError
    }

    // --- WebSocket (los manejadores `_wsh.py` de `websockets/handlers`) ---

    /// La pagina abre un WebSocket: lo que le llega en respuesta.
    pub fn ws_open(&self, socket: u32, url: &str, protocols: &[String]) -> Vec<WsNotice> {
        let fail = vec![WsNotice::Error, WsNotice::Closed { code: 1006, reason: String::new(), clean: false }];
        let Ok(u) = Url::parse(url) else { return fail };
        if !matches!(u.scheme(), "ws" | "wss") || !u.host_str().is_some_and(is_wpt_host) {
            return fail;
        }
        let path = u.path().trim_start_matches('/').to_string();
        let protocol = match path.as_str() {
            "echo" | "echo_raw" => protocols.iter().find(|p| *p == "echo").cloned().unwrap_or_default(),
            "protocol" | "handshake_protocol" => protocols.first().cloned().unwrap_or_default(),
            "echo-query" | "remote-close" | "empty-message" | "handshake_no_protocol" | "simple_handshake" => String::new(),
            _ => return fail,
        };
        let mut out = vec![WsNotice::Opened { protocol, extensions: String::new() }];
        match path.as_str() {
            "protocol" => out.push(WsNotice::Text(protocols.join(", "))),
            "echo-query" => out.push(WsNotice::Text(u.query().unwrap_or("").to_string())),
            "empty-message" => out.push(WsNotice::Text(String::new())),
            "remote-close" => {
                let params = u.search_params();
                if params.get("abrupt").is_some() {
                    out.push(WsNotice::Closed { code: 1006, reason: String::new(), clean: false });
                } else {
                    let code = params.get("code").and_then(|c| c.parse().ok());
                    let reason = if code.is_some() { params.get("reason").unwrap_or("").to_string() } else { String::new() };
                    out.push(WsNotice::Closed { code: code.unwrap_or(1005), reason, clean: true });
                }
                return out;
            }
            _ => {}
        }
        self.sockets.borrow_mut().insert(socket, Socket { path, closed: false });
        out
    }

    /// La pagina manda un mensaje: el eco lo devuelve, y tras `Goodbye` cierra.
    pub fn ws_send(&self, socket: u32, binary: bool, data: Vec<u8>) -> Vec<WsNotice> {
        let mut out = vec![WsNotice::Sent(data.len())];
        let mut g = self.sockets.borrow_mut();
        let Some(s) = g.get_mut(&socket).filter(|s| !s.closed && matches!(s.path.as_str(), "echo" | "echo_raw")) else { return out };
        if binary {
            out.push(WsNotice::Binary(data));
        } else {
            let t = String::from_utf8_lossy(&data).into_owned();
            let bye = t == "Goodbye";
            out.push(WsNotice::Text(t));
            if bye {
                s.closed = true;
                out.push(WsNotice::Closed { code: 1000, reason: String::new(), clean: true });
            }
        }
        out
    }

    /// La pagina cierra: el servidor devuelve el mismo codigo (cierre pasivo de pywebsocket).
    pub fn ws_close(&self, socket: u32, code: Option<u16>, reason: &str) -> Vec<WsNotice> {
        match self.sockets.borrow_mut().get_mut(&socket) {
            Some(s) if !s.closed => {
                s.closed = true;
                vec![WsNotice::Closed { code: code.unwrap_or(1005), reason: reason.to_string(), clean: true }]
            }
            _ => Vec::new(),
        }
    }

    pub fn ws_abort(&self, socket: u32) {
        self.sockets.borrow_mut().remove(&socket);
    }
}

/// `Referer` que manda el navegador desde `doc` hacia `target` con `policy` (Referrer Policy).
fn referrer(policy: ReferrerPolicy, doc: &Url, target: &Url) -> Option<String> {
    use ReferrerPolicy as P;
    if !matches!(doc.scheme(), "http" | "https") {
        return None;
    }
    let full = {
        let s = doc.as_str();
        let s = s.split('#').next().unwrap_or(s);
        match doc.has_credentials() {
            true => format!("{}://{}{}", doc.scheme(), doc.host_port(), doc.path_and_query()),
            false => s.to_string(),
        }
    };
    let origin = format!("{}/", doc.origin().serialize());
    let same = doc.origin().serialize() == target.origin().serialize();
    let downgrade = doc.scheme() == "https" && target.scheme() != "https";
    match policy {
        P::NoReferrer => None,
        P::UnsafeUrl => Some(full),
        P::Origin => Some(origin),
        P::SameOrigin => same.then_some(full),
        P::StrictOrigin => (!downgrade).then_some(origin),
        P::NoReferrerWhenDowngrade => (!downgrade).then_some(full),
        P::OriginWhenCrossOrigin => Some(if same { full } else { origin }),
        P::StrictOriginWhenCrossOrigin => {
            if same {
                Some(full)
            } else {
                (!downgrade).then_some(origin)
            }
        }
    }
}

/// Lo que ven de una peticion `echo-as-json.py` y `record-header.py`: sus `Sec-Fetch-*`.
fn metadata_json(req: &Request) -> String {
    let h = |n: &str| json_string(req.header(n).unwrap_or(""));
    format!("{{\"dest\": {}, \"mode\": {}, \"site\": {}, \"user\": {}}}", h("sec-fetch-dest"), h("sec-fetch-mode"), h("sec-fetch-site"), h("sec-fetch-user"))
}

/// `%XX` a bytes (y despues a texto, UTF-8 con sustitucion).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("x"), 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Cadena JSON con su escapado minimo.
fn json_string(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Nombres de las cabeceras de la peticion que no son "CORS-safelisted" (Fetch), en minusculas,
/// ordenados y sin repetir. `Origin` y `Content-Length` las pone el navegador: no cuentan.
fn unsafe_names(headers: &[(String, String)]) -> Vec<String> {
    let safelisted = |n: &str, v: &str| match n {
        "accept" | "accept-language" | "content-language" => v.len() <= 128,
        "content-type" => {
            let m = v.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
            v.len() <= 128 && matches!(m.as_str(), "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain")
        }
        "origin" | "content-length" => true,
        _ => false,
    };
    let mut v: Vec<String> = headers.iter().map(|(n, v)| (n.to_ascii_lowercase(), v)).filter(|(n, v)| !safelisted(n, v)).map(|(n, _)| n).collect();
    v.sort();
    v.dedup();
    v
}

fn needs_preflight(method: &str, headers: &[(String, String)]) -> bool {
    !matches!(method, "GET" | "HEAD" | "POST") || !unsafe_names(headers).is_empty()
}

/// Comprobacion CORS de una respuesta (Fetch, "CORS check").
fn cors_allowed(r: &Reply, origin: &str, req: &FetchRequest) -> bool {
    // Repetida no vale.
    let mut all = r.headers.iter().filter(|h| h.0.eq_ignore_ascii_case("Access-Control-Allow-Origin"));
    let (Some((_, acao)), None) = (all.next(), all.next()) else { return false };
    let include = req.credentials == Credentials::Include;
    if acao == "*" {
        return !include;
    }
    acao == origin && (!include || r.header("Access-Control-Allow-Credentials") == Some("true"))
}

/// Lo que permite la respuesta a la consulta previa: metodo y cabeceras.
fn preflight_allows(r: &Reply, method: &str, sent: &[(String, String)], req: &FetchRequest) -> bool {
    let include = req.credentials == Credentials::Include;
    let list = |name: &str| -> Vec<String> {
        r.headers
            .iter()
            .filter(|h| h.0.eq_ignore_ascii_case(name))
            .flat_map(|h| h.1.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect::<Vec<_>>())
            .collect()
    };
    let methods = list("Access-Control-Allow-Methods");
    let allowed = list("Access-Control-Allow-Headers");
    let star = |l: &[String]| !include && l.iter().any(|x| x == "*");
    let method_ok = matches!(method, "GET" | "HEAD" | "POST") || methods.iter().any(|m| m == method) || star(&methods);
    let headers_ok = unsafe_names(sent).iter().all(|h| allowed.iter().any(|a| a.eq_ignore_ascii_case(h)) || (star(&allowed) && h != "authorization"));
    method_ok && headers_ok
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn server() -> Server {
        Server::new(Path::new("."))
    }

    #[test]
    fn sustituye_lo_que_conoce() {
        let s = server();
        let u = Url::parse("http://web-platform.test/a/b.sub.html?x=1").unwrap();
        let r = Request { method: "GET", url: &u, headers: vec![("Referer".into(), "r".into())], body: &[] };
        let t = s.substitute(
            "{{host}}:{{ports[http][0]}} {{hosts[alt][www]}} {{hosts[][www]}} {{domains[www1]}} {{location[path]}} {{GET[x]}} {{headers[referer]}} {{nada}}",
            &r,
        );
        assert_eq!(t, "web-platform.test:80 www.not-web-platform.test www.web-platform.test www1.web-platform.test /a/b.sub.html 1 r {{nada}}");
    }

    #[test]
    fn cabeceras_no_seguras() {
        let h = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
        assert!(unsafe_names(&h(&[("Content-Type", "text/plain;charset=utf-8"), ("Accept", "x"), ("Origin", "o")])).is_empty());
        assert_eq!(unsafe_names(&h(&[("X-Test", "1"), ("content-type", "application/json"), ("x-test", "2")])), ["content-type", "x-test"]);
        assert!(needs_preflight("PUT", &[]) && !needs_preflight("POST", &[]));
    }

    #[test]
    fn una_peticion_simple_a_otro_origen_no_pide_permiso_antes() {
        // Este archivo no contesta a `OPTIONS` con las cabeceras que permite.
        let req = FetchRequest {
            files: Vec::new(),
            url: "http://www1.web-platform.test/Cargo.toml?pipe=header(Access-Control-Allow-Origin,*)".into(),
            mode: RequestMode::Cors,
            destination: Destination::Empty,
            credentials: Credentials::SameOrigin,
            referrer_policy: None,
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            cache: rsm_engine::host::CacheMode::Default,
            redirect: RedirectMode::Follow,
            keepalive: false,
            worker: 0,
            paced: false,
            priority: rsm_engine::host::Priority::Auto,
            progress: false,
        };
        assert!(matches!(server().fetch("http://web-platform.test/a.html", &req, &[]), Outcome::Response(..)));
    }

    #[test]
    fn websocket_de_eco() {
        let s = server();
        let open = s.ws_open(1, "ws://web-platform.test:80/echo", &["echo".into()]);
        assert!(matches!(&open[0], WsNotice::Opened { protocol, .. } if protocol == "echo"));
        let back = s.ws_send(1, false, b"Goodbye".to_vec());
        assert!(matches!(back.as_slice(), [WsNotice::Sent(7), WsNotice::Text(t), WsNotice::Closed { code: 1000, .. }] if t == "Goodbye"));
        assert!(matches!(s.ws_open(2, "ws://otra.example/echo", &[]).as_slice(), [WsNotice::Error, WsNotice::Closed { code: 1006, .. }]));
    }
}
