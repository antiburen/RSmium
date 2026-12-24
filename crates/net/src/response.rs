//! Respuesta por eventos y datos de seguridad de la conexion.

use crate::client::Abort;
use crate::error::NetError;
use crate::fed::Source;
use crate::headers::Headers;
use crate::request::AddressSpace;
use rsm_sys::tls::ConnectionInfo;
use rsm_url::Url;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpVersion {
    Http11,
    Http2,
    /// Respuestas sin red: `data:`, `file:` o cache sin revalidar.
    None,
}

/// Tipo de respuesta segun Fetch. El integrador no debe exponer el cuerpo de una opaca a scripts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseType {
    Basic,
    Cors,
    /// La construyo un script (la respuesta de un service worker): no viene de la red.
    Default,
    Opaque,
    OpaqueRedirect,
}

/// Seguridad de la conexion que sirvio la respuesta.
#[derive(Debug, Clone, Default)]
pub struct SecurityInfo {
    /// Datos TLS (version, cifrado, ALPN y cadena de certificados). `None` si no hubo TLS.
    pub tls: Option<ConnectionInfo>,
    /// La URL se paso a HTTPS por HSTS.
    pub hsts_upgraded: bool,
    /// La URL se paso a HTTPS por la politica de HTTPS primero.
    pub https_first_upgraded: bool,
    /// Se volvio a HTTP con autorizacion del integrador tras fallar HTTPS.
    pub http_fallback: bool,
}

/// Cabecera de la respuesta final.
#[derive(Debug, Clone)]
pub struct ResponseHead {
    /// URL final tras redirecciones.
    pub url: Url,
    /// Todas las URL recorridas, la primera es la pedida.
    pub url_list: Vec<Url>,
    /// La peticion que la trajo fue un POST (tras las redirecciones: 301, 302 y 303 lo dejan en GET).
    pub posted: bool,
    pub status: u16,
    pub status_text: String,
    /// Cabeceras tal como llegaron (filtrar para scripts es cosa del integrador segun `response_type`).
    pub headers: Headers,
    pub version: HttpVersion,
    pub response_type: ResponseType,
    /// Su `Cross-Origin-Resource-Policy` deja que quien la pidio la incruste aunque exija
    /// `Cross-Origin-Embedder-Policy: require-corp`.
    pub embeddable: bool,
    /// La peticion que la trajo (la ultima, si hubo redirecciones) iba con credenciales.
    pub credentials: bool,
    pub from_cache: bool,
    /// Numero al azar de la respuesta de la red, el mismo al servirla despues de la cache HTTP (tambien
    /// tras un 304); 0 si no vino de la red.
    pub identity: u64,
    pub remote_addr: Option<SocketAddr>,
    /// Espacio de direcciones del servidor; los documentos lo pasan a sus subrecursos.
    pub address_space: AddressSpace,
    pub security: SecurityInfo,
    /// Longitud del cuerpo codificado si se conoce.
    pub content_length: Option<u64>,
    /// `Referrer-Policy` de la respuesta, si la hay.
    pub referrer_policy: Option<crate::request::ReferrerPolicy>,
    /// `Referer` de la ultima peticion, tras la politica de cada salto: lo que un documento
    /// cargado con esta respuesta ve en `document.referrer`.
    pub referrer: Option<String>,
    /// Tiempos para Resource Timing (opacos si no pasa `Timing-Allow-Origin`).
    pub timing: crate::timing::Timing,
    /// En una redireccion de una peticion `stepwise`, la que la sigue.
    pub next: Option<Box<crate::request::Request>>,
}

/// `Content-Range` de una respuesta 206: bytes `start..=end` de un total de `total`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentRange {
    pub start: u64,
    pub end: u64,
    /// `None` si el servidor no conoce el tamano (`*`).
    pub total: Option<u64>,
}

impl ContentRange {
    /// Analiza `bytes start-end/total`. `None` si no es valido o es `bytes */total`.
    pub fn parse(v: &str) -> Option<ContentRange> {
        let rest = v.trim().strip_prefix("bytes")?.trim_start();
        let (range, total) = rest.split_once('/')?;
        let (a, b) = range.trim().split_once('-')?;
        let num = |s: &str| {
            let s = s.trim();
            (!s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())).then(|| s.parse::<u64>().ok()).flatten()
        };
        let (start, end) = (num(a)?, num(b)?);
        let total = match total.trim() {
            "*" => None,
            t => Some(num(t)?),
        };
        if end < start || total.is_some_and(|t| end >= t) {
            return None;
        }
        Some(ContentRange { start, end, total })
    }
}

impl ResponseHead {
    /// Rango servido en una respuesta 206; `None` en cualquier otra.
    pub fn content_range(&self) -> Option<ContentRange> {
        if self.status != 206 {
            return None;
        }
        self.headers.get("content-range").and_then(ContentRange::parse)
    }
}

/// Evento de una peticion en curso.
#[derive(Debug)]
pub enum Event {
    /// Siempre el primero en una respuesta correcta.
    Head(Box<ResponseHead>),
    /// Trozo del cuerpo ya descomprimido.
    Data(Vec<u8>),
    /// Progreso en bytes recibidos de la red (comprimidos) y total si se conoce.
    Progress { received: u64, total: Option<u64> },
    /// Fin correcto; trailers si los hubo, y el fin y los tamanos para Resource Timing.
    Done { trailers: Headers, timing: crate::timing::BodyTiming },
    /// Fin con error. Puede llegar antes o despues de `Head`.
    Error(NetError),
}

/// Peticion en curso. Soltarla la cancela.
pub struct Fetch {
    pub(crate) rx: Receiver<Event>,
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) finished: bool,
    /// Solo en las que alimenta otro (ver `Fetch::fed`).
    pub(crate) source: Option<Arc<Source>>,
    /// Solo en las que salen a la red: con que cerrar su conexion si se abandonan a medio enviar.
    pub(crate) abort: Option<Arc<Abort>>,
}

impl Fetch {
    /// Una respuesta ya recibida y guardada, para volver a entregarla como si llegara: su cabecera,
    /// el cuerpo (descomprimido) y el fin. No sale nada a la red.
    pub fn stored(head: ResponseHead, body: &[u8]) -> Fetch {
        let (tx, rx) = std::sync::mpsc::channel();
        let size = body.len() as u64;
        let timing = crate::timing::BodyTiming { encoded_body_size: size, decoded_body_size: size, ..Default::default() };
        let _ = tx.send(Event::Head(Box::new(head)));
        for chunk in body.chunks(64 << 10) {
            let _ = tx.send(Event::Data(chunk.to_vec()));
        }
        let _ = tx.send(Event::Done { trailers: Headers::new(), timing });
        Fetch { rx, cancel: Arc::default(), finished: false, source: None, abort: None }
    }

    /// Siguiente evento, bloqueando. `None` cuando ya no hay mas.
    pub fn recv(&mut self) -> Option<Event> {
        loop {
            if self.finished {
                return None;
            }
            match self.rx.recv() {
                Ok(ev) => return Some(self.track(ev)),
                Err(_) if self.take_over() => {}
                Err(_) => self.finished = true,
            }
        }
    }

    /// Como `recv` con plazo; `Err(())` si vence sin eventos.
    #[allow(clippy::result_unit_err)]
    pub fn recv_timeout(&mut self, d: Duration) -> Result<Option<Event>, ()> {
        loop {
            if self.finished {
                return Ok(None);
            }
            match self.rx.recv_timeout(d) {
                Ok(ev) => return Ok(Some(self.track(ev))),
                Err(RecvTimeoutError::Timeout) => return Err(()),
                Err(RecvTimeoutError::Disconnected) if self.take_over() => {}
                Err(RecvTimeoutError::Disconnected) => self.finished = true,
            }
        }
    }

    /// Evento disponible sin bloquear.
    pub fn try_recv(&mut self) -> Option<Event> {
        loop {
            if self.finished {
                return None;
            }
            match self.rx.try_recv() {
                Ok(ev) => return Some(self.track(ev)),
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) if self.take_over() => {}
                Err(TryRecvError::Disconnected) => self.finished = true,
            }
        }
    }

    fn track(&mut self, ev: Event) -> Event {
        if matches!(ev, Event::Done { .. } | Event::Error(_)) {
            self.finished = true;
        }
        if let (Event::Data(d), Some(source)) = (&ev, &self.source) {
            source.read(d.len());
        }
        ev
    }

    /// Cancela la peticion. Los eventos pendientes se descartan.
    pub fn cancel(&self) {
        self.canceller().cancel();
    }

    /// Manejador para cancelar desde otro hilo.
    pub fn canceller(&self) -> Canceller {
        Canceller(self.cancel.clone(), self.source.clone(), self.abort.clone())
    }

    /// Consume todos los eventos y devuelve la respuesta completa (comodidad para pruebas).
    pub fn collect(mut self) -> Result<(ResponseHead, Vec<u8>, Headers), NetError> {
        let mut head = None;
        let mut body = Vec::new();
        while let Some(ev) = self.recv() {
            match ev {
                Event::Head(h) => head = Some(*h),
                Event::Data(d) => body.extend_from_slice(&d),
                Event::Progress { .. } => {}
                Event::Done { trailers, .. } => {
                    return head.map(|h| (h, body, trailers)).ok_or(NetError::ConnectionClosed);
                }
                Event::Error(e) => return Err(e),
            }
        }
        Err(NetError::Cancelled)
    }
}

impl Drop for Fetch {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Iterator for Fetch {
    type Item = Event;
    fn next(&mut self) -> Option<Event> {
        self.recv()
    }
}

/// Permite cancelar una peticion desde otro hilo.
#[derive(Clone)]
pub struct Canceller(Arc<AtomicBool>, Option<Arc<Source>>, Option<Arc<Abort>>);

impl Canceller {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
        if let Some(abort) = &self.2 {
            abort.cancel();
        }
        if let Some(source) = &self.1 {
            source.close();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}
