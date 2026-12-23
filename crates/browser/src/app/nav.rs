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
    NavHead {
        tab: u64,
        nav: u64,
        head: Box<ResponseHead>,
    },
    NavData {
        tab: u64,
        nav: u64,
        data: Vec<u8>,
    },
    NavDone {
        tab: u64,
        nav: u64,
        timing: rsm_net::BodyTiming,
    },
    NavError {
        tab: u64,
        nav: u64,
        error: NetError,
    },
    DlProgress {
        id: u64,
        received: u64,
        total: Option<u64>,
    },
    /// Fin de una descarga. Si fallo por la red, `partial` dice cuantos bytes quedaron en el
    /// archivo temporal, desde los que se puede reanudar.
    DlDone {
        id: u64,
        result: Result<PathBuf, String>,
        partial: Option<u64>,
    },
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
            Event::Done { timing, .. } => {
                inbox.push(AppMsg::NavDone { tab, nav, timing });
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
    write_download(fetch, &inbox, id, &path, 0);
}

/// Reanuda una descarga interrumpida con una peticion de rango desde `offset`. Si el servidor
/// manda el archivo entero (no admite rangos o cambio), se empieza de cero.
pub fn spawn_resume(fetch: Fetch, inbox: Arc<Inbox<AppMsg>>, id: u64, path: PathBuf, offset: u64) {
    let run = move || {
        let mut fetch = fetch;
        let start = loop {
            match fetch.recv() {
                Some(Event::Head(h)) => {
                    break match h.status {
                        206 if h.content_range().is_some_and(|r| r.start == offset) => Some(offset),
                        200 => Some(0),
                        _ => None,
                    };
                }
                Some(Event::Error(e)) if !matches!(e, NetError::Cancelled) => {
                    inbox.push(AppMsg::DlDone { id, result: Err(e.to_string()), partial: Some(offset) });
                    return;
                }
                Some(Event::Data(_) | Event::Progress { .. }) => {}
                // Cancelada antes de empezar.
                Some(Event::Done { .. } | Event::Error(_)) | None => break None,
            }
        };
        match start {
            Some(from) => write_download(fetch, &inbox, id, &path, from),
            None => {
                let _ = std::fs::remove_file(crate::downloads::partial(&path));
                inbox.push(AppMsg::DlDone { id, result: Err(crate::strings::DL_FAILED.into()), partial: None });
            }
        }
    };
    let _ = std::thread::Builder::new().name("rsm-descarga".into()).stack_size(256 << 10).spawn(run);
}

/// Elige el nombre de una descarga en `dir` y lo reserva ya, creando su archivo temporal de forma
/// atomica (`create_new`): dos descargas que empiezan a la vez con el mismo nombre no eligen el
/// mismo archivo (antes ninguna lo habia creado aun y las dos escribian en el mismo temporal).
pub fn reserve_download_path(dir: &std::path::Path, name: &str) -> std::io::Result<PathBuf> {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for i in 0..10_000u32 {
        let p = if i == 0 { dir.join(name) } else { dir.join(format!("{stem} ({i}){ext}")) };
        if p.exists() {
            continue;
        }
        match std::fs::OpenOptions::new().write(true).create_new(true).open(crate::downloads::partial(&p)) {
            Ok(_) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists))
}

/// Da a la descarga terminada su nombre final sin sustituir nunca un archivo que ya este ahi
/// (aunque haya aparecido mientras se descargaba): enlace duro, que falla si el destino existe,
/// y despues se borra el temporal. Si el nombre esta ocupado, el siguiente libre.
pub fn finish_download(part: &std::path::Path, path: &std::path::Path) -> std::io::Result<PathBuf> {
    let dir = path.parent().unwrap_or(path);
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name.as_str(), ""),
    };
    for i in 0..10_000u32 {
        let dest = if i == 0 { path.to_path_buf() } else { dir.join(format!("{stem} ({i}){ext}")) };
        // El nombre reservado por otra descarga en curso tampoco se toma.
        if i > 0 && crate::downloads::partial(&dest).exists() {
            continue;
        }
        match std::fs::hard_link(part, &dest) {
            Ok(()) => {
                let _ = std::fs::remove_file(part);
                return Ok(dest);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists || dest.exists() => continue,
            // Sin enlaces duros (FAT): se renombra comprobando antes que no exista.
            Err(_) => {
                std::fs::rename(part, &dest)?;
                return Ok(dest);
            }
        }
    }
    Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists))
}

/// Escribe el cuerpo en el archivo temporal (a partir de `offset`, si se reanuda) y lo pasa a
/// su nombre final al terminar. Si se cancela, el temporal se borra; si falla la red, se
/// conserva para reanudar.
fn write_download(fetch: Fetch, inbox: &Inbox<AppMsg>, id: u64, path: &std::path::Path, offset: u64) {
    let part = crate::downloads::partial(path);
    let mut received = offset;
    let mut keep = false;
    let result = (|| -> Result<PathBuf, String> {
        let mut f = if offset > 0 {
            let f = std::fs::OpenOptions::new().write(true).open(&part).map_err(|e| e.to_string())?;
            // Lo que hubiera de mas tras el punto de reanudacion se descarta.
            f.set_len(offset).map_err(|e| e.to_string())?;
            let mut f = f;
            std::io::Seek::seek(&mut f, std::io::SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
            f
        } else {
            std::fs::File::create(&part).map_err(|e| e.to_string())?
        };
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
                Event::Progress { total: t, .. } => total = t.map(|t| t + offset),
                Event::Done { .. } => {
                    f.flush().map_err(|e| e.to_string())?;
                    drop(f);
                    let dest = finish_download(&part, path).map_err(|e| e.to_string())?;
                    let _ = crate::downloads::mark_of_the_web(&dest);
                    inbox.push(AppMsg::DlProgress { id, received, total: Some(received) });
                    return Ok(dest);
                }
                Event::Error(NetError::Cancelled) => break,
                Event::Error(e) => {
                    let _ = f.flush();
                    keep = received > 0;
                    return Err(e.to_string());
                }
                Event::Head(_) => {}
            }
        }
        Err(crate::strings::DL_CANCELLED.into())
    })();
    if result.is_err() && !keep {
        let _ = std::fs::remove_file(&part);
    }
    let partial = (result.is_err() && keep).then_some(received);
    inbox.push(AppMsg::DlDone { id, result, partial });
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
    Net {
        code: &'static str,
        message: String,
    },
    Cert {
        kind: CertErrorKind,
        cert: Option<Box<CertificateInfo>>,
        hsts: bool,
    },
    /// HTTPS no disponible: aviso con opcion explicita de continuar por HTTP.
    HttpWarning,
    Crashed(crate::host::GoneReason),
    Unsupported(String),
    /// La entrada llego de enviar un formulario: no se vuelve a pedir (ver `repost`).
    Resubmit,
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
        NetError::Protocol(_) => net("ERR_INVALID_RESPONSE", s::err_invalid(&host)),
        // Como Chrome: la ventana zstd demasiado grande tiene su propio codigo.
        e @ NetError::Decode(_) if e.is_zstd_window_too_big() => net("ERR_ZSTD_WINDOW_SIZE_TOO_BIG", s::err_invalid(&host)),
        NetError::Decode(_) => net("ERR_CONTENT_DECODING_FAILED", s::err_invalid(&host)),
        NetError::TooLarge(_) => net("ERR_RESPONSE_TOO_LARGE", s::err_invalid(&host)),
        NetError::Io(k) => net("ERR_FILE_NOT_FOUND", format!("{} ({k:?})", s::ERR_FILE)),
        other => net("ERR_FAILED", other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regresion: un cuerpo mal comprimido daba ERR_INVALID_RESPONSE; Chrome da
    /// ERR_CONTENT_DECODING_FAILED, y ERR_ZSTD_WINDOW_SIZE_TOO_BIG si la ventana zstd pasa de 8 MiB.
    #[test]
    fn decoding_errors_like_chrome() {
        let url = Url::parse("https://example.com/").unwrap();
        let code = |e: NetError| match error_kind(&e, &url, false) {
            ErrorKind::Net { code, .. } => code,
            k => panic!("{k:?}"),
        };
        // Los que produce el decodificador de cuerpos de la red (sus pruebas comprueban que una
        // trama con ventana grande da `zstd_window_too_big`).
        assert_eq!(code(NetError::Decode("error de gzip".into())), "ERR_CONTENT_DECODING_FAILED");
        assert_eq!(code(NetError::zstd_window_too_big()), "ERR_ZSTD_WINDOW_SIZE_TOO_BIG");
        assert_eq!(code(NetError::Protocol("x".into())), "ERR_INVALID_RESPONSE");
    }

    /// Regresion: dos descargas con el mismo nombre que empiezan antes de que ninguna escriba
    /// tenian el mismo archivo (el nombre solo se comprobaba, sin reservarlo). Ahora cada una
    /// reserva el suyo, tambien desde varios hilos a la vez.
    /// Regresion: el nombre final se comprobaba y despues se renombraba, asi que un archivo que
    /// apareciera entre medias quedaba sustituido. Ahora nunca se sustituye: se toma otro nombre.
    #[test]
    fn finished_download_never_replaces_a_file() {
        let dir = std::env::temp_dir().join(format!("rsmium-final-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("doc.txt");
        let part = crate::downloads::partial(&path);
        std::fs::write(&part, b"descargado").unwrap();
        // Aparece un archivo con ese nombre mientras se descargaba.
        std::fs::write(&path, b"del usuario").unwrap();
        let dest = finish_download(&part, &path).unwrap();
        assert_eq!(dest.file_name().unwrap(), "doc (1).txt");
        assert_eq!(std::fs::read(&path).unwrap(), b"del usuario");
        assert_eq!(std::fs::read(&dest).unwrap(), b"descargado");
        assert!(!part.exists());
        // Con el nombre libre, el suyo.
        let other = dir.join("otro.txt");
        std::fs::write(crate::downloads::partial(&other), b"y").unwrap();
        assert_eq!(finish_download(&crate::downloads::partial(&other), &other).unwrap(), other);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_names_are_reserved_atomically() {
        let dir = std::env::temp_dir().join(format!("rsmium-reserva-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = reserve_download_path(&dir, "archivo.bin").unwrap();
        let b = reserve_download_path(&dir, "archivo.bin").unwrap();
        assert_eq!(a.file_name().unwrap(), "archivo.bin");
        assert_eq!(b.file_name().unwrap(), "archivo (1).bin");
        let d2 = dir.clone();
        let got: Vec<PathBuf> = (0..16)
            .map(|_| {
                let d = d2.clone();
                std::thread::spawn(move || reserve_download_path(&d, "x.txt").unwrap())
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect();
        let mut names: Vec<_> = got.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 16, "cada una con su nombre");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn url(t: &str) -> Option<String> {
        match classify(t) {
            Some(Input::Url(u)) => Some(u.as_str().to_string()),
            _ => None,
        }
    }

    /// Servidor que corta la primera descarga a los 40 bytes y atiende rangos despues.
    fn flaky_server(body: Vec<u8>) -> u16 {
        use std::io::{BufRead, BufReader};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let mut range = None;
                let mut r = BufReader::new(s.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        range = v.trim().trim_end_matches('-').parse::<usize>().ok();
                    }
                }
                let len = body.len();
                let _ = match range {
                    Some(from) => {
                        let head = format!(
                            "HTTP/1.1 206 Partial Content\r\nETag: \"v1\"\r\nContent-Range: bytes {from}-{}/{len}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            len - 1,
                            len - from
                        );
                        s.write_all(head.as_bytes()).and_then(|_| s.write_all(&body[from..]))
                    }
                    None => {
                        let head = format!("HTTP/1.1 200 OK\r\nETag: \"v1\"\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n");
                        s.write_all(head.as_bytes()).and_then(|_| s.write_all(&body[..40]))
                    }
                };
            }
        });
        port
    }

    fn done(inbox: &Inbox<AppMsg>) -> (Result<PathBuf, String>, Option<u64>) {
        for _ in 0..200 {
            for m in inbox.drain(64) {
                if let AppMsg::DlDone { result, partial, .. } = m {
                    return (result, partial);
                }
            }
            inbox.wait(Duration::from_millis(50));
        }
        panic!("la descarga no termino");
    }

    #[test]
    fn interrupted_download_resumes_with_a_range() {
        let body: Vec<u8> = (0..100u8).collect();
        let port = flaky_server(body.clone());
        let dir = std::env::temp_dir().join(format!("rsm-reanudar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("datos.bin");
        let part = crate::downloads::partial(&path);
        let client = rsm_net::Client::new(rsm_net::Config::default()).unwrap();
        let inbox: Arc<Inbox<AppMsg>> = Inbox::new(Arc::new(|| {}));
        let url = Url::parse(&format!("http://127.0.0.1:{port}/datos.bin")).unwrap();

        // Primer intento: la conexion se corta y el temporal se conserva.
        let mut fetch = client.fetch(rsm_net::Request::get(url.clone()));
        assert!(matches!(fetch.recv(), Some(Event::Head(_))));
        write_download(fetch, &inbox, 1, &path, 0);
        let (result, partial) = done(&inbox);
        assert!(result.is_err());
        assert_eq!(partial, Some(40));
        assert_eq!(std::fs::read(&part).unwrap(), &body[..40]);

        // Reanudacion desde el byte 40.
        let fetch = client.fetch(rsm_net::Request::get(url).with_range(40, None, Some("\"v1\"")));
        spawn_resume(fetch, inbox.clone(), 1, path.clone(), 40);
        let (result, partial) = done(&inbox);
        assert_eq!(result.unwrap(), path);
        assert_eq!(partial, None);
        assert_eq!(std::fs::read(&path).unwrap(), body);
        assert!(!part.exists());
        let _ = std::fs::remove_dir_all(&dir);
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
