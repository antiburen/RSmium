//! Navegaciones del navegador: peticion del documento en un hilo, decision tras la cabecera
//! (mostrar, descargar o cancelar), clasificacion de lo escrito en el omnibox y errores.

use crate::inbox::Inbox;
use rsm_net::{CertErrorKind, CertificateInfo, Event, Fetch, NetError, ResponseHead};
use rsm_url::Url;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// Bytes de documento en transito hacia el hilo de interfaz antes de frenar la red.
const MAX_IN_FLIGHT: usize = 8 << 20;
/// Tamano maximo de un documento entregado a un renderer.
pub const MAX_DOCUMENT: u64 = 256 << 20;

pub enum AppMsg {
    NavHead { tab: u64, nav: u64, head: Box<ResponseHead> },
    NavData { tab: u64, nav: u64, data: Vec<u8> },
    NavDone { tab: u64, nav: u64 },
    NavError { tab: u64, nav: u64, error: NetError },
    DlProgress { id: u64, received: u64, total: Option<u64> },
    DlDone { id: u64, result: Result<PathBuf, String> },
}

pub enum Decision {
    Render,
    Download { id: u64, path: PathBuf },
    Cancel,
}

/// Contador compartido de bytes pendientes de procesar por la interfaz.
pub type InFlight = Arc<AtomicUsize>;

/// Lanza el hilo que bombea una navegacion.
pub fn spawn(fetch: Fetch, inbox: Arc<Inbox<AppMsg>>, in_flight: InFlight, tab: u64, nav: u64) -> mpsc::Sender<Decision> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new().name("rsm-nav".into()).stack_size(256 << 10).spawn(move || run(fetch, inbox, in_flight, rx, tab, nav));
    tx
}

fn run(mut fetch: Fetch, inbox: Arc<Inbox<AppMsg>>, in_flight: InFlight, rx: mpsc::Receiver<Decision>, tab: u64, nav: u64) {
    let mut sent: u64 = 0;
    loop {
        let Some(ev) = fetch.recv() else { return };
        match ev {
            Event::Head(head) => {
                inbox.push(AppMsg::NavHead { tab, nav, head });
                match rx.recv() {
                    Ok(Decision::Render) => {}
                    Ok(Decision::Download { id, path }) => return download(fetch, inbox, id, path),
                    Ok(Decision::Cancel) | Err(_) => return,
                }
            }
            Event::Data(d) => {
                sent += d.len() as u64;
                if sent > MAX_DOCUMENT {
                    inbox.push(AppMsg::NavError { tab, nav, error: NetError::TooLarge("documento") });
                    return;
                }
                while in_flight.load(Ordering::Acquire) > MAX_IN_FLIGHT {
                    std::thread::sleep(Duration::from_millis(5));
                }
                in_flight.fetch_add(d.len(), Ordering::AcqRel);
                inbox.push(AppMsg::NavData { tab, nav, data: d });
            }
            Event::Progress { .. } => {}
            Event::Done { .. } => {
                inbox.push(AppMsg::NavDone { tab, nav });
                return;
            }
            Event::Error(error) => {
                inbox.push(AppMsg::NavError { tab, nav, error });
                return;
            }
        }
    }
}

fn download(fetch: Fetch, inbox: Arc<Inbox<AppMsg>>, id: u64, path: PathBuf) {
    let part = crate::downloads::partial(&path);
    let result = (|| -> Result<PathBuf, String> {
        let mut f = std::fs::File::create(&part).map_err(|e| e.to_string())?;
        let mut received = 0u64;
        let mut total = None;
        let mut last = Instant::now();
        for ev in fetch {
            match ev {
                Event::Data(d) => {
                    f.write_all(&d).map_err(|e| e.to_string())?;
                    received += d.len() as u64;
                    if last.elapsed() > Duration::from_millis(200) {
                        last = Instant::now();
                        inbox.push(AppMsg::DlProgress { id, received, total });
                    }
                }
                Event::Progress { total: t, .. } => total = t,
                Event::Done { .. } => {
                    f.flush().map_err(|e| e.to_string())?;
                    drop(f);
                    let dest = if path.exists() { crate::downloads::unique_path(path.parent().unwrap_or(&path), &path.file_name().unwrap_or_default().to_string_lossy()) } else { path.clone() };
                    std::fs::rename(&part, &dest).map_err(|e| e.to_string())?;
                    let _ = crate::downloads::mark_of_the_web(&dest);
                    inbox.push(AppMsg::DlProgress { id, received, total: Some(received) });
                    return Ok(dest);
                }
                Event::Error(e) => return Err(e.to_string()),
                Event::Head(_) => {}
            }
        }
        Err(crate::strings::DL_CANCELLED.into())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    inbox.push(AppMsg::DlDone { id, result });
}

/// Lo escrito en el omnibox: URL o busqueda.
pub enum Input {
    Url(Url),
    Search(String),
}

const KNOWN_SCHEMES: &[&str] = &["http", "https", "file", "data", "rsm"];

/// Clasifica lo escrito como URL o busqueda (sin salir de la maquina).
pub fn classify(text: &str) -> Option<Input> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(q) = t.strip_prefix('?') {
        return Some(Input::Search(q.trim().to_string()));
    }
    if let Ok(u) = Url::parse(t)
        && KNOWN_SCHEMES.contains(&u.scheme())
        && (u.scheme() != "http" && u.scheme() != "https" || t.contains("://"))
    {
        return Some(Input::Url(u));
    }
    if t.chars().any(char::is_whitespace) {
        return Some(Input::Search(t.to_string()));
    }
    // Parece un servidor: dominio con punto, localhost, IP o con puerto.
    let host_part = t.split(['/', '?', '#']).next().unwrap_or("");
    let host_only = host_part.rsplit_once(':').filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty()).map_or(host_part, |(h, _)| h);
    let looks_host = host_only.eq_ignore_ascii_case("localhost")
        || host_only.starts_with('[')
        || host_only.parse::<std::net::Ipv4Addr>().is_ok()
        || (host_only.contains('.')
            && !host_only.ends_with('.')
            && host_only.rsplit('.').next().is_some_and(|tld| tld.len() >= 2 && tld.chars().all(|c| c.is_alphabetic() || c == '-')));
    if looks_host && let Ok(u) = Url::parse(&format!("http://{t}")) {
        return Some(Input::Url(u));
    }
    Some(Input::Search(t.to_string()))
}

/// Pagina de error que corresponde a un fallo de navegacion.
#[derive(Clone, Debug)]
pub enum ErrorKind {
    Net { code: &'static str, message: String },
    Cert { kind: CertErrorKind, cert: Option<Box<CertificateInfo>>, hsts: bool },
    /// HTTPS no disponible: aviso con opcion explicita de continuar por HTTP.
    HttpWarning,
    Crashed(crate::host::GoneReason),
    Unsupported(String),
}

pub fn error_kind(e: &NetError, url: &Url, hsts: bool) -> ErrorKind {
    use crate::strings as s;
    let host = url.host_str().unwrap_or("").to_string();
    let net = |code: &'static str, message: String| ErrorKind::Net { code, message };
    match e {
        NetError::Certificate { kind, cert } => ErrorKind::Cert { kind: *kind, cert: cert.clone(), hsts },
        NetError::HttpsUpgradeFailed(inner) if inner.is_certificate_error() && hsts => error_kind(inner, url, hsts),
        NetError::HttpsUpgradeFailed(_) => ErrorKind::HttpWarning,
        NetError::Dns(_) => net("ERR_NAME_NOT_RESOLVED", s::err_dns(&host)),
        NetError::Connect(k) if *k == std::io::ErrorKind::ConnectionRefused => net("ERR_CONNECTION_REFUSED", s::err_refused(&host)),
        NetError::Connect(_) => net("ERR_CONNECTION_FAILED", s::err_connect(&host)),
        NetError::Timeout(_) => net("ERR_TIMED_OUT", s::err_timeout(&host)),
        NetError::ConnectionClosed => net("ERR_CONNECTION_CLOSED", s::err_closed(&host)),
        NetError::Tls(code) => net("ERR_SSL_PROTOCOL_ERROR", s::err_tls(&host, *code)),
        NetError::TooManyRedirects => net("ERR_TOO_MANY_REDIRECTS", s::err_redirects(&host)),
        NetError::Blocked(r) => net("ERR_BLOCKED_BY_CLIENT", s::err_blocked(&format!("{r:?}"))),
        NetError::UnsupportedScheme(sch) => ErrorKind::Unsupported(sch.clone()),
        NetError::InvalidUrl => net("ERR_INVALID_URL", s::ERR_INVALID_URL.into()),
        NetError::Protocol(_) | NetError::Decode(_) => net("ERR_INVALID_RESPONSE", s::err_invalid(&host)),
        NetError::TooLarge(_) => net("ERR_RESPONSE_TOO_LARGE", s::err_invalid(&host)),
        NetError::Io(k) => net("ERR_FILE_NOT_FOUND", format!("{} ({k:?})", s::ERR_FILE)),
        other => net("ERR_FAILED", other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(t: &str) -> Option<String> {
        match classify(t) {
            Some(Input::Url(u)) => Some(u.as_str().to_string()),
            _ => None,
        }
    }

    #[test]
    fn classifies_input() {
        assert_eq!(url("example.org"), Some("http://example.org/".into()));
        assert_eq!(url("https://example.org/a b"), Some("https://example.org/a%20b".into()));
        assert_eq!(url("localhost:8080/x"), Some("http://localhost:8080/x".into()));
        assert_eq!(url("127.0.0.1"), Some("http://127.0.0.1/".into()));
        assert_eq!(url("rsm://ajustes"), Some("rsm://ajustes".into()));
        assert!(url("rust lang").is_none());
        assert!(url("rust").is_none());
        assert!(url("hola.").is_none());
        assert!(url("javascript:alert(1)").is_none());
        assert!(matches!(classify("? example.org"), Some(Input::Search(q)) if q == "example.org"));
        assert!(classify("   ").is_none());
    }
}
