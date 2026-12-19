//! Registro de red para diagnostico, solo en modo de prueba (`--registro-red=<archivo>`).
//!
//! Sin esa opcion no existe: no hay registro en memoria ni se escribe nada. Con ella, cada
//! peticion que pasa por el intermediario deja una linea JSON en el archivo indicado al
//! terminar. Nunca se escriben cuerpos (solo su tamano) ni cookies: las cabeceras `Cookie`,
//! `Authorization`, `Proxy-Authorization` y `Set-Cookie` aparecen con el valor redactado.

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
const REDACTED: &str = "<redactada>";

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
            url: clip(url),
            initiator,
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
        self.status = Some(head.status);
        if head.url_list.len() > 1 {
            self.final_url = Some(clip(head.url.as_str()));
        }
        self.content_type = clip(head.headers.get("content-type").unwrap_or(""));
        self.response_headers = redact(head.headers.iter());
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

fn sensitive(name: &str) -> bool {
    ["cookie", "cookie2", "set-cookie", "set-cookie2", "authorization", "proxy-authorization"].iter().any(|n| name.eq_ignore_ascii_case(n))
}

fn redact<'a>(it: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<(String, String)> {
    it.take(MAX_HEADERS).map(|(n, v)| (clip(n), if sensitive(n) { REDACTED.to_string() } else { clip(v) })).collect()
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
}
