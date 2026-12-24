//! Tiempos y tamanos de una peticion para Resource Timing (Fetch, "timing info" y "response body
//! info"), medidos aqui, en el proceso navegador.
//!
//! La comprobacion `Timing-Allow-Origin` se hace en cada salto de la peticion (redirecciones
//! incluidas) contra el origen de quien la pide. Si falla, lo que sale es opaco: solo el inicio
//! y el fin, y los tamanos a 0. Asi el detalle nunca llega a un renderer que no deba verlo.
//!
//! Los tiempos son desplazamientos en microsegundos desde que empezo la peticion (el integrador
//! los ancla en su propio reloj); [`Timing::marks`] los da redondeados a 100 us, la misma
//! resolucion que `performance.now()`.

use crate::headers::Headers;
use crate::response::HttpVersion;
use std::cell::Cell;
use std::time::Instant;

/// Bytes de cabecera que se suman a `transferSize` (constante del estandar: no revela el tamano
/// real de las cabeceras).
pub const HEADER_ESTIMATE: u64 = 300;

/// Tiempos de la respuesta, en microsegundos desde el inicio de la peticion. Un campo a 0 es "no
/// hubo" (sin redireccion, sin TLS...) o, si `timing_allow_passed` es falso, "no se puede saber".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    pub redirect_start: u64,
    pub redirect_end: u64,
    /// Inicio del ultimo salto (tras las redirecciones).
    pub fetch_start: u64,
    pub domain_lookup_start: u64,
    pub domain_lookup_end: u64,
    pub connect_start: u64,
    pub connect_end: u64,
    pub secure_connection_start: u64,
    pub request_start: u64,
    pub first_interim_response_start: u64,
    pub response_start: u64,
    /// `http/1.1` o `h2`; vacio sin red o si no pasa `Timing-Allow-Origin`.
    pub next_hop_protocol: String,
    /// Servida de la cache sin ir a la red. Siempre falso si la respuesta es opaca o no paso
    /// `Timing-Allow-Origin`: el estado de la cache de otro sitio no se cuenta (Fetch), o seria un
    /// oraculo de visitas.
    pub from_cache: bool,
    /// Paso `Timing-Allow-Origin` (o no hacia falta) en todos los saltos.
    pub timing_allow_passed: bool,
}

/// Numero de marcas de [`Timing::marks`].
pub const MARKS: usize = 11;

impl Timing {
    /// Las marcas en decimas de milisegundo (100 us), en el orden de la interfaz:
    /// redirectStart, redirectEnd, fetchStart, domainLookupStart, domainLookupEnd, connectStart,
    /// connectEnd, secureConnectionStart, requestStart, firstInterimResponseStart, responseStart.
    pub fn marks(&self) -> [u32; MARKS] {
        [
            self.redirect_start,
            self.redirect_end,
            self.fetch_start,
            self.domain_lookup_start,
            self.domain_lookup_end,
            self.connect_start,
            self.connect_end,
            self.secure_connection_start,
            self.request_start,
            self.first_interim_response_start,
            self.response_start,
        ]
        .map(tenths)
    }
}

/// Fin y tamanos del cuerpo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BodyTiming {
    /// Microsegundos desde el inicio de la peticion hasta el ultimo byte.
    pub response_end: u64,
    pub transfer_size: u64,
    pub encoded_body_size: u64,
    pub decoded_body_size: u64,
}

impl BodyTiming {
    /// `response_end` en decimas de milisegundo.
    pub fn response_end_tenths(&self) -> u32 {
        tenths(self.response_end)
    }
}

/// Microsegundos a decimas de milisegundo, redondeando.
fn tenths(us: u64) -> u32 {
    ((us + 50) / 100).min(u32::MAX as u64) as u32
}

/// Lo que se va midiendo durante la peticion (los metodos solo necesitan `&self`: las marcas
/// de conexion se toman donde no hay acceso mutable).
pub(crate) struct Recorder {
    start: Instant,
    hop_start: Cell<Instant>,
    redirect: Cell<Option<(Instant, Instant)>>,
    dns: Cell<Option<(Instant, Instant)>>,
    connect: Cell<Option<(Instant, Instant)>>,
    tls: Cell<Option<Instant>>,
    request: Cell<Option<Instant>>,
    response: Cell<Option<Instant>>,
    /// Algun salto no paso `Timing-Allow-Origin`: ya no se puede recuperar.
    failed: Cell<bool>,
    /// La respuesta es el documento de una navegacion, que recibe todos sus tiempos aunque no
    /// pasen `Timing-Allow-Origin` (HTML, "extract full timing info").
    document: Cell<bool>,
    /// La respuesta de la cache se revalido con un 304 (fue a la red, sin cuerpo).
    revalidated: Cell<bool>,
}

impl Recorder {
    pub(crate) fn new() -> Recorder {
        let now = Instant::now();
        Recorder {
            start: now,
            hop_start: Cell::new(now),
            redirect: Cell::new(None),
            dns: Cell::new(None),
            connect: Cell::new(None),
            tls: Cell::new(None),
            request: Cell::new(None),
            response: Cell::new(None),
            failed: Cell::new(false),
            document: Cell::new(false),
            revalidated: Cell::new(false),
        }
    }

    /// Para el salto que sigue a otra peticion, que empezo en `started`.
    pub(crate) fn resumed(started: Instant) -> Recorder {
        let now = Instant::now();
        let r = Recorder { start: started, ..Recorder::new() };
        r.redirect.set(Some((started, now)));
        r
    }

    pub(crate) fn started(&self) -> Instant {
        self.start
    }

    /// Cuenta la primera resolucion del salto: la de una conexion que se repite (un reintento de
    /// TLS en otra conexion) cae dentro de la conexion.
    pub(crate) fn dns(&self, start: Instant) {
        if self.dns.get().is_none() {
            self.dns.set(Some((start, Instant::now())));
        }
    }
    pub(crate) fn connect_start(&self) -> Instant {
        Instant::now()
    }
    /// `start` es anterior a abrir el socket, y el nombre se resuelve al abrirlo: la conexion
    /// empieza cuando acaba la resolucion. Con los tiempos desordenados el renderer rechaza la
    /// respuesta.
    pub(crate) fn connected(&self, start: Instant) {
        let start = self.dns.get().map_or(start, |(_, end)| start.max(end));
        self.connect.set(Some((start, Instant::now())));
    }
    pub(crate) fn tls_start(&self) {
        self.tls.set(Some(Instant::now()));
    }
    pub(crate) fn request_start(&self) {
        self.request.set(Some(Instant::now()));
    }
    pub(crate) fn response_start(&self) {
        self.response.set(Some(Instant::now()));
    }
    pub(crate) fn for_document(&self) {
        self.document.set(true);
    }
    pub(crate) fn revalidated(&self) {
        self.revalidated.set(true);
    }

    /// Termino un salto de redireccion: empieza otro.
    pub(crate) fn redirected(&self) {
        let now = Instant::now();
        let first = self.redirect.get().map_or(self.start, |r| r.0);
        self.redirect.set(Some((first, now)));
        self.hop_start.set(now);
        for c in [&self.dns, &self.connect] {
            c.set(None);
        }
        self.tls.set(None);
        self.request.set(None);
        self.response.set(None);
    }

    /// `Timing-Allow-Origin` de un salto (Fetch, "TAO check"). `origin`: el de quien pide (`None`
    /// si la pide el navegador: no hay nada que ocultar). `navigate_cross`: navegacion a otro
    /// origen. `basic`: hasta aqui la respuesta es del mismo origen.
    pub(crate) fn check(&self, origin: Option<&str>, headers: &Headers, navigate_cross: bool, basic: bool) {
        let Some(origin) = origin else { return };
        if self.failed.get() {
            return;
        }
        let values: Vec<String> = headers.get_all("timing-allow-origin").flat_map(|v| v.split(',')).map(|v| v.trim().to_string()).collect();
        let pass = values.iter().any(|v| v == "*" || v == origin) || (!navigate_cross && basic);
        if !pass {
            self.failed.set(true);
        }
    }

    fn us(&self, t: Instant) -> u64 {
        t.saturating_duration_since(self.start).as_micros().min(u64::MAX as u128) as u64
    }

    /// Tiempos de la respuesta final. Sin `Timing-Allow-Origin`, opacos; si la respuesta es
    /// opaca, sin el estado de la cache.
    pub(crate) fn timing(&self, version: HttpVersion, from_cache: bool, opaque: bool) -> Timing {
        let fetch_start = self.us(self.hop_start.get());
        if self.failed.get() && !self.document.get() {
            return Timing::default();
        }
        let from_cache = from_cache && !opaque;
        // Sin DNS ni conexion propia (conexion reutilizada, cache): valen fetchStart.
        let (dns_start, dns_end) = self.dns.get().map_or((fetch_start, fetch_start), |(a, b)| (self.us(a), self.us(b)));
        let (connect_start, connect_end) = self.connect.get().map_or((dns_end, dns_end), |(a, b)| (self.us(a), self.us(b)));
        let request_start = self.request.get().map_or(connect_end, |t| self.us(t));
        let response_start = self.response.get().map_or(request_start, |t| self.us(t));
        let (redirect_start, redirect_end) = self.redirect.get().map_or((0, 0), |(a, b)| (self.us(a), self.us(b)));
        Timing {
            redirect_start,
            redirect_end,
            fetch_start,
            domain_lookup_start: dns_start,
            domain_lookup_end: dns_end,
            connect_start,
            connect_end,
            secure_connection_start: self.tls.get().map_or(0, |t| self.us(t)),
            request_start,
            first_interim_response_start: 0,
            response_start,
            next_hop_protocol: match version {
                HttpVersion::Http11 => "http/1.1".into(),
                HttpVersion::Http2 => "h2".into(),
                HttpVersion::None => String::new(),
            },
            from_cache,
            timing_allow_passed: !self.failed.get(),
        }
    }

    /// Fin y tamanos del cuerpo. `opaque`: respuesta opaca (sin CORS de otro origen), cuyo cuerpo
    /// no se mide (Fetch). Sin `Timing-Allow-Origin`, tampoco.
    pub(crate) fn body(&self, encoded: u64, decoded: u64, from_cache: bool, opaque: bool) -> BodyTiming {
        let response_end = self.us(Instant::now());
        if self.failed.get() && !self.document.get() || opaque {
            return BodyTiming { response_end, ..BodyTiming::default() };
        }
        let transfer_size = if from_cache {
            0
        } else if self.revalidated.get() {
            HEADER_ESTIMATE
        } else {
            encoded + HEADER_ESTIMATE
        };
        BodyTiming { response_end, transfer_size, encoded_body_size: encoded, decoded_body_size: decoded }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(tao: &[&str]) -> Headers {
        let mut x = Headers::new();
        for v in tao {
            x.append("timing-allow-origin", v);
        }
        x
    }

    /// La resolucion del nombre cae entre pedir la conexion y tenerla: `connectStart` no puede
    /// quedar antes de `domainLookupEnd`.
    #[test]
    fn connect_starts_after_the_name_lookup() {
        let r = Recorder::new();
        let start = r.connect_start();
        // `sleep` espera al menos eso: la resolucion acaba despues de `start` con cualquier carga.
        std::thread::sleep(std::time::Duration::from_millis(2));
        r.dns(start);
        r.connected(start);
        let t = r.timing(HttpVersion::Http11, false, false);
        assert!(t.domain_lookup_end >= 2000, "{t:?}");
        assert!(t.domain_lookup_end <= t.connect_start && t.connect_start <= t.connect_end, "{t:?}");
    }

    #[test]
    fn tao_rules() {
        let o = Some("https://a.example");
        // Mismo origen: no hace falta.
        let r = Recorder::new();
        r.check(o, &h(&[]), false, true);
        assert!(r.timing(HttpVersion::Http11, false, false).timing_allow_passed);
        // Otro origen sin cabecera: opaco, y ya no se recupera aunque el salto siguiente la traiga.
        let r = Recorder::new();
        r.check(o, &h(&[]), false, false);
        r.check(o, &h(&["*"]), false, false);
        let t = r.timing(HttpVersion::Http2, false, false);
        assert!(!t.timing_allow_passed);
        assert_eq!(t.next_hop_protocol, "");
        assert_eq!(t.marks(), [0; MARKS]);
        // `*`, el origen exacto (en una lista), pero no otro.
        for (v, pass) in [("*", true), ("https://b.example, https://a.example", true), ("https://b.example", false), ("null", false)] {
            let r = Recorder::new();
            r.check(o, &h(&[v]), false, false);
            assert_eq!(r.timing(HttpVersion::Http11, false, false).timing_allow_passed, pass, "{v}");
        }
        // Navegacion a otro origen (un marco): mismo trato aunque el salto sea "basico".
        let r = Recorder::new();
        r.check(o, &h(&[]), true, true);
        assert!(!r.timing(HttpVersion::Http11, false, false).timing_allow_passed);
        assert_eq!(r.timing(HttpVersion::Http11, false, false).next_hop_protocol, "");
        // Su documento si recibe los tiempos; quien lo pidio sigue sin poder verlos.
        r.for_document();
        let t = r.timing(HttpVersion::Http11, false, false);
        assert_eq!((t.next_hop_protocol.as_str(), t.timing_allow_passed), ("http/1.1", false));
        // Sin origen (la pide el navegador): siempre.
        let r = Recorder::new();
        r.check(None, &h(&[]), true, false);
        assert!(r.timing(HttpVersion::Http11, false, false).timing_allow_passed);
    }

    /// Regresion: el estado de la cache salia aunque la respuesta fuera opaca o no pasara TAO.
    #[test]
    fn cache_state_is_hidden_when_opaque() {
        let r = Recorder::new();
        assert!(r.timing(HttpVersion::None, true, false).from_cache);
        assert!(!r.timing(HttpVersion::None, true, true).from_cache, "opaca");
        r.check(Some("https://a.example"), &h(&[]), false, false);
        assert!(!r.timing(HttpVersion::None, true, false).from_cache, "sin TAO");
    }

    #[test]
    fn sizes_follow_the_standard() {
        let r = Recorder::new();
        let b = r.body(1000, 4000, false, false);
        assert_eq!((b.transfer_size, b.encoded_body_size, b.decoded_body_size), (1300, 1000, 4000));
        assert_eq!(r.body(1000, 4000, true, false).transfer_size, 0, "de la cache");
        let b = r.body(1000, 4000, false, true);
        assert_eq!((b.transfer_size, b.encoded_body_size, b.decoded_body_size), (0, 0, 0), "opaca");
        r.revalidated();
        assert_eq!(r.body(1000, 4000, false, false).transfer_size, HEADER_ESTIMATE, "304");
        let r = Recorder::new();
        r.check(Some("https://a.example"), &h(&[]), false, false);
        let b = r.body(1000, 4000, false, false);
        assert_eq!((b.transfer_size, b.encoded_body_size, b.decoded_body_size), (0, 0, 0), "sin TAO");
    }

    #[test]
    fn marks_are_ordered_and_coarse() {
        let r = Recorder::new();
        let s = r.connect_start();
        r.dns(s);
        r.connected(s);
        r.request_start();
        r.response_start();
        let m = r.timing(HttpVersion::Http11, false, false).marks();
        // fetchStart..responseStart sin bajar (salvo secureConnectionStart y la intermedia, 0).
        let seq = [m[2], m[3], m[4], m[5], m[6], m[8], m[10]];
        assert!(seq.windows(2).all(|w| w[0] <= w[1]), "{m:?}");
        assert_eq!(tenths(149), 1);
        assert_eq!(tenths(150), 2);
    }
}
