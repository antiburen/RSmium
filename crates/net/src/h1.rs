//! HTTP/1.1 (RFC 9112): peticion, cabecera de respuesta y cuerpo (longitud, chunked, cierre).

use crate::connect::Stream;
use crate::error::{NetError, TimeoutPhase};
use crate::headers::{Headers, is_token, isomorphic_decode};
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Bytes maximos de la cabecera de respuesta (linea de estado incluida). Igual que Chromium.
pub const MAX_HEADER_BYTES: usize = 256 * 1024;
/// Campos maximos en una cabecera de respuesta.
pub const MAX_HEADER_FIELDS: usize = 512;
/// Respuestas 1xx que se toleran antes de la final.
pub const MAX_INFORMATIONAL: usize = 16;
/// Longitud maxima de una linea de tamano de trozo (extensiones incluidas).
pub const MAX_CHUNK_LINE: usize = 4096;
/// Bytes maximos de trailers.
pub const MAX_TRAILER_BYTES: usize = 64 * 1024;
/// Tamano del bufer de lectura.
const READ_BUF: usize = 32 * 1024;

/// Contexto de lectura: cancelacion y plazos.
#[derive(Clone)]
pub(crate) struct Ctx {
    pub cancel: Arc<AtomicBool>,
    /// Plazo maximo sin recibir bytes.
    pub idle: Duration,
    /// Fin del plazo total.
    pub deadline: Instant,
}

impl Ctx {
    pub(crate) fn check(&self) -> Result<(), NetError> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(NetError::Cancelled);
        }
        if Instant::now() >= self.deadline {
            return Err(NetError::Timeout(TimeoutPhase::Total));
        }
        Ok(())
    }
}

/// Conexion HTTP/1.1 con bufer de lectura propio.
pub(crate) struct Conn {
    pub stream: Stream,
    buf: Vec<u8>,
    pos: usize,
    len: usize,
    pub reused: bool,
    /// Ha llegado algo desde que se puso a falso (al mandar una peticion).
    pub received: bool,
    pub idle_since: Instant,
    /// Abierta de antemano (`preconnect`) y sin ninguna peticion todavia.
    pub unused: bool,
}

impl Conn {
    pub(crate) fn new(stream: Stream) -> Conn {
        // Lecturas cortas para poder comprobar la cancelacion.
        stream.set_read_timeout(Some(crate::connect::POLL));
        Conn { stream, buf: vec![0; READ_BUF], pos: 0, len: 0, reused: false, received: false, idle_since: Instant::now(), unused: false }
    }

    /// Ya no sirve estando en reposo. Una con TLS que aun no llevo nada puede tener sin leer lo
    /// que el servidor manda tras negociar (los tickets de TLS 1.3): solo se da por perdida si se
    /// cerro.
    pub(crate) fn is_stale(&self) -> bool {
        if self.unused && self.stream.tls_info().is_some() { self.stream.is_closed() } else { self.stream.is_stale() }
    }

    fn available(&self) -> &[u8] {
        &self.buf[self.pos..self.len]
    }

    fn consume(&mut self, n: usize) {
        self.pos += n;
        if self.pos == self.len {
            self.pos = 0;
            self.len = 0;
        }
    }

    /// Lee mas datos. `Ok(false)` en fin de flujo.
    fn fill(&mut self, ctx: &Ctx, phase: TimeoutPhase) -> Result<bool, NetError> {
        if self.pos > 0 && self.len == self.buf.len() {
            self.buf.copy_within(self.pos..self.len, 0);
            self.len -= self.pos;
            self.pos = 0;
        }
        if self.len == self.buf.len() {
            return Err(NetError::TooLarge("bufer de lectura"));
        }
        let start = Instant::now();
        loop {
            ctx.check()?;
            match self.stream.read(&mut self.buf[self.len..]) {
                Ok(0) => return Ok(false),
                Ok(n) => {
                    self.len += n;
                    self.received = true;
                    return Ok(true);
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                    if start.elapsed() >= ctx.idle {
                        return Err(NetError::Timeout(phase));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(NetError::from_io(&e, phase)),
            }
        }
    }

    pub(crate) fn write_all(&mut self, data: &[u8]) -> Result<(), NetError> {
        self.stream.write_all(data).and_then(|_| self.stream.flush()).map_err(|e| NetError::from_io(&e, TimeoutPhase::Response))
    }

    /// El servidor ya contesto (un 413, un 401) o cerro, sin esperar a que acabe el envio: no tiene
    /// sentido seguir. Las respuestas 1xx se descartan aqui, porque el servidor aun espera el cuerpo.
    pub(crate) fn answered(&mut self, ctx: &Ctx) -> bool {
        if self.available().is_empty() {
            if !self.stream.has_input() {
                return false;
            }
            let brief = Ctx { idle: Duration::ZERO, ..ctx.clone() };
            match self.fill(&brief, TimeoutPhase::Response) {
                Ok(true) => {}
                Err(NetError::Timeout(_)) => return false,
                Ok(false) | Err(_) => return true,
            }
        }
        loop {
            let head = self.available();
            // `HTTP/1.1 1xx`: sin entera, se mirara en la siguiente vuelta.
            if head.len() < 12 || head[9] == b'1' {
                let Some(end) = find_head_end(head).filter(|_| head.len() >= 12) else { return false };
                self.consume(end);
                continue;
            }
            return true;
        }
    }
}

/// Serializa una peticion HTTP/1.1. `target` es la ruta (o la URL absoluta via proxy).
pub(crate) fn serialize_request(method: &str, target: &str, headers: &[(String, String)], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(256 + body.len());
    out.extend_from_slice(method.as_bytes());
    out.push(b' ');
    out.extend_from_slice(target.as_bytes());
    out.extend_from_slice(b" HTTP/1.1\r\n");
    for (n, v) in headers {
        out.extend_from_slice(n.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(&crate::headers::isomorphic_encode(v));
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(body);
    out
}

#[derive(Debug, Clone)]
pub(crate) struct RawHead {
    pub status: u16,
    pub reason: String,
    pub headers: Headers,
    pub http10: bool,
}

/// Lee la cabecera de la respuesta final, saltando las 1xx.
pub(crate) fn read_head(conn: &mut Conn, ctx: &Ctx, response_timeout: Duration) -> Result<RawHead, NetError> {
    let mut informational = 0;
    loop {
        let head = read_one_head(conn, ctx, response_timeout)?;
        match head.status {
            101 => return Err(NetError::Protocol("101 sin haberlo pedido".into())),
            100..=199 => {
                informational += 1;
                if informational > MAX_INFORMATIONAL {
                    return Err(NetError::TooLarge("respuestas 1xx"));
                }
            }
            _ => return Ok(head),
        }
    }
}

fn find_head_end(b: &[u8]) -> Option<usize> {
    // Acepta CRLF CRLF y tambien LF LF (servidores laxos).
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\n' {
            if b.get(i + 1) == Some(&b'\n') {
                return Some(i + 2);
            }
            if b.get(i + 1) == Some(&b'\r') && b.get(i + 2) == Some(&b'\n') {
                return Some(i + 3);
            }
        }
        i += 1;
    }
    None
}

fn read_one_head(conn: &mut Conn, ctx: &Ctx, response_timeout: Duration) -> Result<RawHead, NetError> {
    let mut acc: Vec<u8> = Vec::new();
    let ctx2 = Ctx { idle: response_timeout, ..ctx.clone() };
    loop {
        let avail = conn.available();
        let scan_from = acc.len().saturating_sub(3);
        let before = acc.len();
        let take = avail.len().min(MAX_HEADER_BYTES + 1 - acc.len().min(MAX_HEADER_BYTES));
        acc.extend_from_slice(&avail[..take]);
        if let Some(end) = find_head_end(&acc[scan_from..]) {
            let end = scan_from + end;
            conn.consume(end - before);
            acc.truncate(end);
            return parse_head(&acc);
        }
        conn.consume(take);
        if acc.len() > MAX_HEADER_BYTES {
            return Err(NetError::TooLarge("cabecera de respuesta"));
        }
        if !conn.fill(&ctx2, TimeoutPhase::Response)? {
            return Err(NetError::ConnectionClosed);
        }
    }
}

fn split_lines(b: &[u8]) -> Vec<&[u8]> {
    b.split(|&c| c == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l)).collect()
}

pub(crate) fn parse_head(b: &[u8]) -> Result<RawHead, NetError> {
    let lines = split_lines(b);
    let status_line = lines.first().ok_or_else(|| NetError::Protocol("respuesta vacia".into()))?;
    let (http10, rest) = if let Some(r) = status_line.strip_prefix(b"HTTP/1.1") {
        (false, r)
    } else if let Some(r) = status_line.strip_prefix(b"HTTP/1.0") {
        (true, r)
    } else {
        return Err(NetError::Protocol("linea de estado no valida".into()));
    };
    let rest = rest.strip_prefix(b" ").ok_or_else(|| NetError::Protocol("linea de estado".into()))?;
    if rest.len() < 3 || !rest[..3].iter().all(u8::is_ascii_digit) || (rest.len() > 3 && rest[3] != b' ') {
        return Err(NetError::Protocol("codigo de estado".into()));
    }
    let status = (rest[0] - b'0') as u16 * 100 + (rest[1] - b'0') as u16 * 10 + (rest[2] - b'0') as u16;
    if status < 100 {
        return Err(NetError::Protocol("codigo de estado".into()));
    }
    let reason = if rest.len() > 4 { isomorphic_decode(&rest[4..]) } else { String::new() };
    let headers = parse_fields(&lines[1..], MAX_HEADER_FIELDS)?;
    Ok(RawHead { status, reason, headers, http10 })
}

fn parse_fields(lines: &[&[u8]], max: usize) -> Result<Headers, NetError> {
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if line[0] == b' ' || line[0] == b'\t' {
            // obs-fold: se une al valor anterior con un espacio (RFC 9112, seccion 5.2).
            if let Some(last) = fields.last_mut() {
                let extra = isomorphic_decode(line);
                last.1.push(' ');
                last.1.push_str(extra.trim_matches([' ', '\t']));
                continue;
            }
            return Err(NetError::Protocol("plegado al inicio".into()));
        }
        if line.contains(&0) {
            return Err(NetError::Protocol("NUL en cabecera".into()));
        }
        let Some(colon) = line.iter().position(|&c| c == b':') else { continue };
        let name = isomorphic_decode(&line[..colon]);
        if !is_token(&name) {
            // Nombre invalido (incluye espacio antes de ':'): se ignora la linea.
            continue;
        }
        let value = isomorphic_decode(&line[colon + 1..]);
        fields.push((name.to_ascii_lowercase(), value.trim_matches([' ', '\t']).to_string()));
        if fields.len() > max {
            return Err(NetError::TooLarge("demasiadas cabeceras"));
        }
    }
    let mut h = Headers::new();
    for (n, v) in fields {
        h.push_raw(n, v);
    }
    Ok(h)
}

/// Como se delimita el cuerpo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Framing {
    None,
    Length(u64),
    Chunked,
    Close,
}

/// Decide la delimitacion y si la conexion se puede reutilizar (RFC 9112, seccion 6.3).
pub(crate) fn framing(head: &RawHead, is_head_request: bool) -> Result<(Framing, bool), NetError> {
    let mut keep_alive = !head.http10;
    for v in head.headers.get_list("connection") {
        if v.eq_ignore_ascii_case("close") {
            keep_alive = false;
        } else if v.eq_ignore_ascii_case("keep-alive") && head.http10 {
            keep_alive = true;
        }
    }
    if is_head_request || head.status == 204 || head.status == 304 || head.status < 200 {
        return Ok((Framing::None, keep_alive));
    }
    if head.headers.contains("transfer-encoding") {
        let codings = head.headers.get_list("transfer-encoding");
        let chunked_last = codings.last().map(|c| c.eq_ignore_ascii_case("chunked")).unwrap_or(false);
        let others = codings.iter().filter(|c| c.eq_ignore_ascii_case("chunked")).count();
        if head.http10 {
            return Err(NetError::Protocol("Transfer-Encoding en HTTP/1.0".into()));
        }
        if chunked_last && others == 1 {
            // Con Content-Length a la vez, gana chunked pero no se reutiliza (posible contrabando).
            let reuse = keep_alive && !head.headers.contains("content-length");
            return Ok((Framing::Chunked, reuse));
        }
        if chunked_last {
            return Err(NetError::Protocol("chunked repetido".into()));
        }
        return Ok((Framing::Close, false));
    }
    let lens: Vec<String> = head.headers.get_list("content-length");
    if !lens.is_empty() {
        let first = &lens[0];
        if lens.iter().any(|l| l != first) {
            return Err(NetError::Protocol("Content-Length contradictorio".into()));
        }
        if first.is_empty() || first.len() > 19 || !first.bytes().all(|b| b.is_ascii_digit()) {
            return Err(NetError::Protocol("Content-Length no valido".into()));
        }
        let n: u64 = first.parse().map_err(|_| NetError::Protocol("Content-Length".into()))?;
        return Ok((Framing::Length(n), keep_alive));
    }
    Ok((Framing::Close, false))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChunkState {
    Size,
    Data(u64),
    DataCrlf,
    Trailers,
    Done,
}

/// Lector del cuerpo HTTP/1.1. Al terminar deja la conexion lista para reutilizar.
pub(crate) struct BodyReader {
    pub conn: Option<Conn>,
    framing: Framing,
    remaining: u64,
    chunk: ChunkState,
    pub trailers: Headers,
    pub done: bool,
    pub reusable: bool,
}

impl BodyReader {
    pub(crate) fn new(conn: Conn, framing: Framing, reusable: bool) -> BodyReader {
        let remaining = if let Framing::Length(n) = framing { n } else { 0 };
        let done = matches!(framing, Framing::None | Framing::Length(0));
        BodyReader { conn: Some(conn), framing, remaining, chunk: ChunkState::Size, trailers: Headers::new(), done, reusable }
    }

    /// Devuelve la conexion si se puede reutilizar (cuerpo leido entero y keep-alive).
    pub(crate) fn take_reusable(&mut self) -> Option<Conn> {
        if self.done && self.reusable { self.conn.take() } else { None }
    }

    /// Siguiente trozo del cuerpo (codificado). `Ok(None)` al terminar.
    pub(crate) fn next_chunk(&mut self, ctx: &Ctx) -> Result<Option<Vec<u8>>, NetError> {
        loop {
            if self.done {
                return Ok(None);
            }
            let conn = self.conn.as_mut().ok_or(NetError::ConnectionClosed)?;
            match self.framing {
                Framing::None => {
                    self.done = true;
                }
                Framing::Length(_) => {
                    if conn.available().is_empty() && !conn.fill(ctx, TimeoutPhase::Body)? {
                        return Err(NetError::ConnectionClosed);
                    }
                    let a = conn.available();
                    let n = (a.len() as u64).min(self.remaining) as usize;
                    let out = a[..n].to_vec();
                    conn.consume(n);
                    self.remaining -= n as u64;
                    if self.remaining == 0 {
                        self.done = true;
                    }
                    return Ok(Some(out));
                }
                Framing::Close => {
                    if conn.available().is_empty() && !conn.fill(ctx, TimeoutPhase::Body)? {
                        self.done = true;
                        self.reusable = false;
                        return Ok(None);
                    }
                    let out = conn.available().to_vec();
                    let n = out.len();
                    conn.consume(n);
                    return Ok(Some(out));
                }
                Framing::Chunked => {
                    if let Some(out) = self.step_chunked(ctx)? {
                        return Ok(Some(out));
                    }
                }
            }
        }
    }

    /// Avanza la maquina de chunked; devuelve datos si los hay.
    fn step_chunked(&mut self, ctx: &Ctx) -> Result<Option<Vec<u8>>, NetError> {
        let conn = self.conn.as_mut().ok_or(NetError::ConnectionClosed)?;
        match self.chunk {
            ChunkState::Size => {
                let line = read_line(conn, ctx, MAX_CHUNK_LINE)?;
                let size_part = line.split(|&c| c == b';').next().unwrap_or(&[]);
                let size_str = std::str::from_utf8(size_part).map_err(|_| NetError::Protocol("chunk".into()))?;
                let size_str = size_str.trim_matches([' ', '\t']);
                if size_str.is_empty() || size_str.len() > 16 || !size_str.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(NetError::Protocol("tamano de chunk".into()));
                }
                let size = u64::from_str_radix(size_str, 16).map_err(|_| NetError::Protocol("chunk".into()))?;
                self.chunk = if size == 0 { ChunkState::Trailers } else { ChunkState::Data(size) };
                Ok(None)
            }
            ChunkState::Data(left) => {
                if conn.available().is_empty() && !conn.fill(ctx, TimeoutPhase::Body)? {
                    return Err(NetError::ConnectionClosed);
                }
                let a = conn.available();
                let n = (a.len() as u64).min(left) as usize;
                let out = a[..n].to_vec();
                conn.consume(n);
                let left = left - n as u64;
                self.chunk = if left == 0 { ChunkState::DataCrlf } else { ChunkState::Data(left) };
                Ok(Some(out))
            }
            ChunkState::DataCrlf => {
                let line = read_line(conn, ctx, 2)?;
                if !line.is_empty() {
                    return Err(NetError::Protocol("falta CRLF tras chunk".into()));
                }
                self.chunk = ChunkState::Size;
                Ok(None)
            }
            ChunkState::Trailers => {
                let mut lines: Vec<Vec<u8>> = Vec::new();
                let mut total = 0usize;
                loop {
                    let line = read_line(conn, ctx, MAX_TRAILER_BYTES)?;
                    if line.is_empty() {
                        break;
                    }
                    total += line.len() + 2;
                    if total > MAX_TRAILER_BYTES {
                        return Err(NetError::TooLarge("trailers"));
                    }
                    lines.push(line);
                }
                let refs: Vec<&[u8]> = lines.iter().map(|l| l.as_slice()).collect();
                self.trailers = parse_fields(&refs, MAX_HEADER_FIELDS)?;
                self.chunk = ChunkState::Done;
                self.done = true;
                Ok(None)
            }
            ChunkState::Done => {
                self.done = true;
                Ok(None)
            }
        }
    }
}

/// Lee una linea terminada en LF (CR opcional) de como mucho `max` bytes.
fn read_line(conn: &mut Conn, ctx: &Ctx, max: usize) -> Result<Vec<u8>, NetError> {
    let mut line = Vec::new();
    loop {
        let a = conn.available();
        if let Some(i) = a.iter().position(|&c| c == b'\n') {
            if line.len() + i > max + 1 {
                return Err(NetError::TooLarge("linea"));
            }
            line.extend_from_slice(&a[..i]);
            conn.consume(i + 1);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(line);
        }
        let n = a.len();
        line.extend_from_slice(a);
        conn.consume(n);
        if line.len() > max + 1 {
            return Err(NetError::TooLarge("linea"));
        }
        if !conn.fill(ctx, TimeoutPhase::Body)? {
            return Err(NetError::ConnectionClosed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_status_and_fields() {
        let h = parse_head(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nX-A:  b \r\n folded\r\nbad name: x\r\n\r\n").unwrap();
        assert_eq!(h.status, 200);
        assert_eq!(h.reason, "OK");
        assert_eq!(h.headers.get("x-a"), Some("b folded"));
        assert!(!h.headers.contains("bad name"));
        assert!(parse_head(b"HTTP/1.1 20 OK\r\n\r\n").is_err());
        assert!(parse_head(b"HTTP/2 200\r\n\r\n").is_err());
        assert!(parse_head(b"HTTP/1.1 200\r\n\r\n").is_ok());
    }

    fn head(s: &str) -> RawHead {
        parse_head(s.as_bytes()).unwrap()
    }

    #[test]
    fn framing_rules() {
        let f = |s: &str| framing(&head(s), false);
        assert_eq!(f("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n").unwrap(), (Framing::Length(5), true));
        assert_eq!(f("HTTP/1.1 200 OK\r\nContent-Length: 5, 5\r\n\r\n").unwrap(), (Framing::Length(5), true));
        assert!(f("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\n").is_err());
        assert!(f("HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n").is_err());
        assert_eq!(f("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\n\r\n").unwrap(), (Framing::Chunked, false));
        assert_eq!(f("HTTP/1.1 200 OK\r\n\r\n").unwrap(), (Framing::Close, false));
        assert_eq!(f("HTTP/1.1 204 No\r\n\r\n").unwrap(), (Framing::None, true));
        assert_eq!(f("HTTP/1.0 200 OK\r\nContent-Length: 1\r\n\r\n").unwrap(), (Framing::Length(1), false));
        assert_eq!(f("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 1\r\n\r\n").unwrap(), (Framing::Length(1), false));
        assert_eq!(framing(&head("HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n"), true).unwrap().0, Framing::None);
    }

    #[test]
    fn head_end() {
        assert_eq!(find_head_end(b"a\r\n\r\nb"), Some(5));
        assert_eq!(find_head_end(b"a\n\nb"), Some(3));
        assert_eq!(find_head_end(b"a\r\nb"), None);
    }
}
