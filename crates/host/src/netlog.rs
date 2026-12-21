//! Registro de red para diagnostico, solo en modo de prueba (`--registro-red=<archivo>`).
//!
//! Sin esa opcion no existe: no hay registro en memoria ni se escribe nada. Con ella, cada
//! peticion que pasa por el intermediario deja una linea JSON en el archivo indicado al
//! terminar. Nunca se escriben cuerpos (solo su tamano) ni secretos: las cabeceras `Cookie`,
//! `Set-Cookie`, `Authorization` y cualquiera cuyo nombre hable de claves, fichas o sesiones
//! (`X-Api-Key`, `X-CSRF-Token`...) aparecen con el valor redactado, y en las URL (la pedida,
//! la final, las del iniciador y las de `Referer` o `Location`) los valores de la consulta
//! tambien (queda el nombre de cada parametro), el fragmento entero y las credenciales.

use rsm_net::{Headers, ResponseHead};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Longitud maxima de una URL o un valor de cabecera en el registro.
const MAX_TEXT: usize = 2048;
/// Cabeceras de una peticion o respuesta que se registran como mucho.
const MAX_HEADERS: usize = 64;
const REDACTED: &str = "<redactado>";

/// Archivo del registro, compartido por los hilos de las peticiones.
pub struct NetLog {
    out: Mutex<BufWriter<File>>,
    start: Instant,
}

impl std::fmt::Debug for NetLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NetLog")
    }
}

impl NetLog {
    /// Crea (o vacia) el archivo del registro.
    pub fn create(path: &Path) -> std::io::Result<Arc<NetLog>> {
        let file = File::create(path)?;
        Ok(Arc::new(NetLog { out: Mutex::new(BufWriter::new(file)), start: Instant::now() }))
    }

    /// Empieza una entrada: se escribe al llamar a [`Entry::finish`].
    pub fn begin(self: &Arc<Self>, method: &str, url: &str, initiator: String, destination: String) -> Entry {
        Entry {
            log: self.clone(),
            at: Instant::now(),
            method: method.to_string(),
            url: clip(&redact_query(url)),
            initiator: clip(&redact_query(&initiator)),
            destination,
            request_headers: Vec::new(),
            request_bytes: 0,
            status: None,
            final_url: None,
            content_type: String::new(),
            response_headers: Vec::new(),
            bytes: 0,
            blocked: None,
            error: None,
        }
    }

    fn write(&self, line: &str) {
        let Ok(mut out) = self.out.lock() else { return };
        let _ = out.write_all(line.as_bytes());
        let _ = out.write_all(b"\n");
        // Cada linea completa en disco: el proceso puede acabar en cualquier momento.
        let _ = out.flush();
    }
}

/// Una peticion en curso.
pub struct Entry {
    log: Arc<NetLog>,
    at: Instant,
    method: String,
    url: String,
    initiator: String,
    destination: String,
    request_headers: Vec<(String, String)>,
    request_bytes: usize,
    status: Option<u16>,
    final_url: Option<String>,
    content_type: String,
    response_headers: Vec<(String, String)>,
    bytes: usize,
    blocked: Option<String>,
    error: Option<String>,
}

impl Entry {
    /// Cabeceras de la peticion (redactadas) y tamano de su cuerpo, nunca su contenido.
    pub fn request(&mut self, headers: &Headers, body_len: usize) {
        self.request_headers = redact(headers.iter());
        self.request_bytes = body_len;
    }

    /// Cabecera de la respuesta.
    pub fn response(&mut self, head: &ResponseHead) {
        self.response_parts(head.status, (head.url_list.len() > 1).then(|| head.url.as_str()), &head.headers);
    }

    /// Estado, URL final (si hubo redirecciones) y cabeceras de la respuesta.
    fn response_parts(&mut self, status: u16, final_url: Option<&str>, headers: &Headers) {
        self.status = Some(status);
        self.final_url = final_url.map(|u| clip(&redact_query(u)));
        self.content_type = clip(headers.get("content-type").unwrap_or(""));
        self.response_headers = redact(headers.iter());
    }

    /// Bytes del cuerpo recibidos (descomprimidos).
    pub fn data(&mut self, len: usize) {
        self.bytes += len;
    }

    /// La peticion no llego a la pagina: CORB/ORB, CSP, contenido mixto, red local...
    pub fn blocked(&mut self, why: impl Into<String>) {
        self.blocked = Some(why.into());
    }

    pub fn error(&mut self, e: impl std::fmt::Display) {
        self.error = Some(clip(&e.to_string()));
    }

    /// Escribe la linea de la peticion.
    pub fn finish(self) {
        let mut s = String::with_capacity(256);
        let started = self.at.duration_since(self.log.start).as_secs_f64() * 1000.0;
        let ms = self.at.elapsed().as_secs_f64() * 1000.0;
        let _ = write!(s, "{{\"t_ms\":{started:.1},\"ms\":{ms:.1},");
        field(&mut s, "metodo", &self.method);
        field(&mut s, "url", &self.url);
        if let Some(u) = &self.final_url {
            field(&mut s, "url_final", u);
        }
        field(&mut s, "iniciador", &self.initiator);
        field(&mut s, "destino", &self.destination);
        match self.status {
            Some(st) => {
                let _ = write!(s, "\"estado\":{st},");
            }
            None => s.push_str("\"estado\":null,"),
        }
        field(&mut s, "tipo", &self.content_type);
        let _ = write!(s, "\"bytes\":{},\"bytes_enviados\":{},", self.bytes, self.request_bytes);
        if let Some(b) = &self.blocked {
            field(&mut s, "bloqueada", b);
        }
        if let Some(e) = &self.error {
            field(&mut s, "error", e);
        }
        headers(&mut s, "cabeceras_peticion", &self.request_headers);
        s.push(',');
        headers(&mut s, "cabeceras_respuesta", &self.response_headers);
        s.push('}');
        self.log.write(&s);
    }
}

fn clip(s: &str) -> String {
    s.chars().take(MAX_TEXT).collect()
}

/// Partes del nombre de una cabecera que delatan un secreto: `X-Api-Key`, `X-CSRF-Token`,
/// `Proxy-Authorization`, `X-Session-Id`, `Set-Cookie`...
const SECRET_WORDS: [&str; 9] = ["cookie", "auth", "token", "key", "secret", "session", "csrf", "xsrf", "password"];

fn sensitive(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    SECRET_WORDS.iter().any(|w| n.contains(w))
}

/// Cabeceras cuyo valor lleva URL (`Refresh: 0; url=...`, `Link: <...>; rel=...`): se
/// registran sin credenciales, fragmento ni valores de su consulta.
fn url_valued(name: &str) -> bool {
    ["referer", "location", "content-location", "refresh", "link"].iter().any(|n| name.eq_ignore_ascii_case(n))
}

fn redact<'a>(it: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<(String, String)> {
    it.take(MAX_HEADERS)
        .map(|(n, v)| {
            let v = if sensitive(n) {
                REDACTED.to_string()
            } else if url_valued(n) {
                clip(&redact_query(v))
            } else {
                clip(v)
            };
            (clip(n), v)
        })
        .collect()
}

/// Quita lo secreto de las URL de un texto (una o varias, separadas por espacios): las
/// credenciales (`usuario:clave@`) desaparecen, todo lo que va tras `#` pasa a ser
/// `#<redactado>` (fichas de OAuth implicito, estado de la pagina) y el valor de cada parametro
/// de la consulta pasa a ser [`REDACTED`], con su nombre.
fn redact_query(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(MAX_TEXT * 2));
    for piece in text.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end_matches(char::is_whitespace);
        redact_word(word, &mut out);
        out.push_str(&piece[word.len()..]);
    }
    out
}

fn redact_word(word: &str, out: &mut String) {
    // Credenciales: entre `//` (con esquema o sin el) y el fin de la autoridad.
    let owned;
    let mut w = word;
    let before_query = w.find(['?', '#']).unwrap_or(w.len());
    if let Some(i) = w[..before_query].find("//") {
        let start = i + 2;
        let end = w[start..].find(['/', '?', '#']).map_or(w.len(), |e| start + e);
        if let Some(at) = w[start..end].rfind('@') {
            owned = format!("{}{}", &w[..start], &w[start + at + 1..]);
            w = &owned;
        }
    }
    let (head, fragment) = match w.find('#') {
        Some(h) => (&w[..h], true),
        None => (w, false),
    };
    match head.find('?') {
        Some(q) => {
            out.push_str(&head[..=q]);
            for (i, pair) in head[q + 1..].split('&').enumerate() {
                if i > 0 {
                    out.push('&');
                }
                match pair.split_once('=') {
                    Some((name, _)) => {
                        out.push_str(name);
                        out.push('=');
                        out.push_str(REDACTED);
                    }
                    None => out.push_str(pair),
                }
            }
        }
        None => out.push_str(head),
    }
    if fragment {
        out.push('#');
        out.push_str(REDACTED);
    }
}

fn field(s: &mut String, name: &str, value: &str) {
    let _ = write!(s, "\"{name}\":");
    quote(s, value);
    s.push(',');
}

fn headers(s: &mut String, name: &str, list: &[(String, String)]) {
    let _ = write!(s, "\"{name}\":[");
    for (i, (n, v)) in list.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push('[');
        quote(s, n);
        s.push(',');
        quote(s, v);
        s.push(']');
    }
    s.push(']');
}

fn quote(s: &mut String, v: &str) {
    s.push('"');
    for c in v.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(s, "\\u{:04x}", c as u32);
            }
            c => s.push(c),
        }
    }
    s.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_one_redacted_line_per_request() {
        let dir = std::env::temp_dir().join(format!("rsm-netlog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("red.jsonl");
        let log = NetLog::create(&path).unwrap();
        let mut e = log.begin("POST", "https://a.example/x?\"q\"", "pagina 1 https://a.example".into(), "Empty".into());
        let mut h = Headers::new();
        h.append("Cookie", "secreta=1");
        h.append("Authorization", "Bearer secreta");
        h.append("Content-Type", "application/x-protobuf");
        e.request(&h, 42);
        e.data(10);
        e.blocked("ORB");
        e.finish();
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(!text.contains("secreta"), "{text}");
        assert!(text.contains("\"bytes_enviados\":42"), "{text}");
        assert!(text.contains("\"bloqueada\":\"ORB\""), "{text}");
        assert!(text.contains("x?\\\"q\\\""), "{text}");
        assert!(text.contains("application/x-protobuf"), "{text}");
    }

    fn line(f: impl FnOnce(&Arc<NetLog>)) -> String {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("rsm-netlog-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("red.jsonl");
        f(&NetLog::create(&path).unwrap());
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        text
    }

    #[test]
    fn response_cookies_and_secret_headers_are_redacted() {
        let text = line(|log| {
            let mut e = log.begin("GET", "https://a.example/", "pagina 1".into(), "Document".into());
            let mut h = Headers::new();
            h.append("X-Api-Key", "secreta-api");
            h.append("X-CSRF-Token", "secreta-csrf");
            h.append("X-Goog-AuthUser", "secreta-auth");
            h.append("Accept", "text/html");
            e.request(&h, 0);
            let mut r = Headers::new();
            r.append("Set-Cookie", "sid=secreta-cookie; Secure");
            r.append("Set-Cookie", "otra=secreta-cookie2");
            r.append("X-Session-Id", "secreta-sesion");
            r.append("Location", "https://b.example/vuelta?code=secreta-code&state=secreto-estado#f");
            r.append("Content-Type", "text/html");
            r.append("Content-Location", "/doc?sid=secreta-ubicacion");
            r.append("Refresh", "0; url=https://c.example/r?t=secreto-refresco");
            r.append("Link", "<//u:secreta-clave@d.example/f.css?v=secreta-version>; rel=preload");
            e.response_parts(302, Some("https://b.example/fin?ticket=secreto-ticket"), &r);
            e.finish();
        });
        assert!(!text.contains("secret"), "{text}");
        assert_eq!(text.matches("[\"set-cookie\",\"<redactado>\"]").count(), 2, "{text}");
        assert!(text.contains("[\"x-api-key\",\"<redactado>\"]"), "{text}");
        assert!(text.contains("[\"x-csrf-token\",\"<redactado>\"]"), "{text}");
        assert!(text.contains("[\"accept\",\"text/html\"]"), "{text}");
        assert!(text.contains("\"estado\":302"), "{text}");
        assert!(text.contains("vuelta?code=<redactado>&state=<redactado>#<redactado>"), "{text}");
        assert!(text.contains("\"url_final\":\"https://b.example/fin?ticket=<redactado>\""), "{text}");
        assert!(text.contains("[\"content-location\",\"/doc?sid=<redactado>\"]"), "{text}");
        assert!(text.contains("url=https://c.example/r?t=<redactado>"), "{text}");
        assert!(text.contains("<//d.example/f.css?v=<redactado>"), "{text}");
    }

    #[test]
    fn query_values_are_redacted_but_names_kept() {
        assert_eq!(redact_query("https://a.example/x?k=1&q&v=&w=a=b#h?z=2"), "https://a.example/x?k=<redactado>&q&v=<redactado>&w=<redactado>#<redactado>");
        // Fragmento (OAuth implicito) y credenciales.
        assert_eq!(redact_query("https://a.example/cb#access_token=SECRETO&x=1"), "https://a.example/cb#<redactado>");
        assert_eq!(redact_query("https://usuario:CLAVE@a.example/x?y=1"), "https://a.example/x?y=<redactado>");
        assert_eq!(redact_query("https://usuario@a.example"), "https://a.example");
        assert_eq!(redact_query("https://a.example/@b"), "https://a.example/@b");
        assert_eq!(redact_query("//usuario:CLAVE@a.example/x"), "//a.example/x");
        assert_eq!(redact_query("<//usuario:CLAVE@a.example/x>;"), "<//a.example/x>;");
        assert_eq!(redact_query("https://a.example/x?r=//u:CLAVE@b"), "https://a.example/x?r=<redactado>");
        // Solo la autoridad: un `//` dentro de la consulta no es una URL (el nombre se queda).
        assert_eq!(redact_query("/p?//u:x@b=1"), "/p?//u:x@b=<redactado>");
        assert_eq!(redact_query("sin consulta"), "sin consulta");
        assert_eq!(
            redact_query("marco 3 pedido por https://a.example/?id=7 https://b.example/?t=9"),
            "marco 3 pedido por https://a.example/?id=<redactado> https://b.example/?t=<redactado>"
        );
        let text = line(|log| {
            let mut e = log.begin(
                "GET",
                "https://usuario:secreta@a.example/api?key=secreta&token=secreto",
                "pagina https://a.example/app#secreto-estado".into(),
                "Empty".into(),
            );
            let mut r = Headers::new();
            r.append("Location", "https://a.example/cb#access_token=secreto-oauth");
            e.response_parts(302, Some("https://b.example/cb#access_token=secreto-final"), &r);
            e.finish();
        });
        assert!(!text.contains("secret"), "{text}");
        assert!(text.contains("\"url\":\"https://a.example/api?key=<redactado>&token=<redactado>\""), "{text}");
        assert!(text.contains("\"iniciador\":\"pagina https://a.example/app#<redactado>\""), "{text}");
        assert!(text.contains("cb#<redactado>"), "{text}");
        assert!(!text.contains("usuario"), "{text}");
    }
}
