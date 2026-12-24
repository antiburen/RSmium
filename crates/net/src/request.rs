//! Peticiones: metodo, cabeceras, cuerpo y el contexto que necesita la politica de Fetch.

use crate::headers::Headers;
use rsm_url::{Origin, Site, Url};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Method {
    Get,
    Head,
    Post,
    Put,
    Delete,
    Options,
    Patch,
    /// Otro metodo; debe ser un token. CONNECT, TRACE y TRACK se rechazan.
    Other(String),
}

impl Method {
    pub fn as_str(&self) -> &str {
        match self {
            Method::Get => "GET",
            Method::Head => "HEAD",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Delete => "DELETE",
            Method::Options => "OPTIONS",
            Method::Patch => "PATCH",
            Method::Other(s) => s,
        }
    }

    /// Normaliza como Fetch: los metodos conocidos se pasan a mayusculas.
    pub fn parse(s: &str) -> Option<Method> {
        if !crate::headers::is_token(s) {
            return None;
        }
        let up = s.to_ascii_uppercase();
        Some(match up.as_str() {
            "GET" => Method::Get,
            "HEAD" => Method::Head,
            "POST" => Method::Post,
            "PUT" => Method::Put,
            "DELETE" => Method::Delete,
            "OPTIONS" => Method::Options,
            "PATCH" => Method::Patch,
            "CONNECT" | "TRACE" | "TRACK" => return None,
            _ => Method::Other(s.to_string()),
        })
    }

    pub fn is_safe(&self) -> bool {
        matches!(self, Method::Get | Method::Head | Method::Options)
    }

    pub(crate) fn is_cors_safelisted(&self) -> bool {
        matches!(self, Method::Get | Method::Head | Method::Post)
    }
}

/// Modo de la peticion (Fetch).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Navigate,
    SameOrigin,
    NoCors,
    Cors,
}

/// Modo de credenciales (cookies y autenticacion HTTP).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialsMode {
    Omit,
    SameOrigin,
    Include,
}

/// Destino de la peticion; decide `Accept`, `Sec-Fetch-Dest` y `nosniff`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    /// Navegacion de nivel superior.
    Document,
    /// Navegacion de un marco anidado.
    Iframe,
    Script,
    Style,
    Image,
    Font,
    Media,
    Worker,
    /// El script de un `SharedWorker` y sus `import` estaticos.
    SharedWorker,
    Manifest,
    /// `fetch()` o XHR.
    Empty,
}

impl Destination {
    /// Turno en las colas de red (menor, antes), como las prioridades de Chrome y el `u=` de la
    /// cabecera `priority`: documentos, hojas y fuentes; scripts y `fetch`; imagenes y medios al
    /// final. A igual turno vale el orden en que se pidieron.
    pub(crate) fn urgency(self) -> u8 {
        match self {
            Destination::Document | Destination::Iframe | Destination::Style | Destination::Font => 0,
            Destination::Script | Destination::Worker | Destination::SharedWorker | Destination::Empty => 1,
            Destination::Manifest => 4,
            Destination::Image | Destination::Media => 5,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Destination::Document => "document",
            Destination::Iframe => "iframe",
            Destination::Script => "script",
            Destination::Style => "style",
            Destination::Image => "image",
            Destination::Font => "font",
            Destination::Media => "video",
            Destination::Worker => "worker",
            Destination::SharedWorker => "sharedworker",
            Destination::Manifest => "manifest",
            Destination::Empty => "empty",
        }
    }

    /// Cabecera `priority` (RFC 9218) con la que la piden los navegadores: lo que bloquea el
    /// primer pintado (documento, hojas, fuentes) antes que los scripts, y estos antes que las
    /// imagenes. Los servidores HTTP/2 y HTTP/3 que la atienden ordenan asi sus respuestas.
    pub fn priority(self) -> &'static str {
        match self {
            Destination::Document | Destination::Iframe => "u=0, i",
            Destination::Style | Destination::Font => "u=0",
            Destination::Script | Destination::Worker | Destination::SharedWorker | Destination::Empty => "u=1",
            Destination::Manifest => "u=4",
            Destination::Image | Destination::Media => "u=5, i",
        }
    }

    pub fn is_navigation(self) -> bool {
        matches!(self, Destination::Document | Destination::Iframe)
    }

    pub(crate) fn is_script_like(self) -> bool {
        matches!(self, Destination::Script | Destination::Worker | Destination::SharedWorker)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectMode {
    Follow,
    Error,
    /// Devuelve la redireccion al integrador sin seguirla.
    Manual,
}

/// Modo de cache (Fetch).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheMode {
    Default,
    NoStore,
    Reload,
    NoCache,
    ForceCache,
    OnlyIfCached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferrerPolicy {
    NoReferrer,
    NoReferrerWhenDowngrade,
    SameOrigin,
    Origin,
    StrictOrigin,
    OriginWhenCrossOrigin,
    StrictOriginWhenCrossOrigin,
    UnsafeUrl,
}

impl ReferrerPolicy {
    pub fn parse(s: &str) -> Option<ReferrerPolicy> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "no-referrer" => ReferrerPolicy::NoReferrer,
            "no-referrer-when-downgrade" => ReferrerPolicy::NoReferrerWhenDowngrade,
            "same-origin" => ReferrerPolicy::SameOrigin,
            "origin" => ReferrerPolicy::Origin,
            "strict-origin" => ReferrerPolicy::StrictOrigin,
            "origin-when-cross-origin" => ReferrerPolicy::OriginWhenCrossOrigin,
            "strict-origin-when-cross-origin" => ReferrerPolicy::StrictOriginWhenCrossOrigin,
            "unsafe-url" => ReferrerPolicy::UnsafeUrl,
            _ => return None,
        })
    }

    /// Politica de una cabecera `Referrer-Policy`: el ultimo valor reconocido gana.
    pub fn from_header(v: &str) -> Option<ReferrerPolicy> {
        crate::headers::split_list(v).into_iter().filter_map(ReferrerPolicy::parse).next_back()
    }
}

/// Espacio de direcciones (Private Network Access). Orden: `Local` < `Private` < `Public`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AddressSpace {
    /// Loopback.
    Local,
    /// Redes privadas, enlace local, ULA.
    Private,
    Public,
}

/// Cuerpo de la peticion. Se guarda entero (o se puede volver a leer) para repetirlo en 307/308 y
/// reintentos, y se suelta en cuanto ya no puede hacer falta.
#[derive(Debug, Clone, Default)]
pub enum Body {
    #[default]
    Empty,
    Bytes(Arc<[u8]>),
    /// Guardado por quien lo junto, que asi se entera de cuando se suelta.
    Stored(Arc<dyn BodyStore>),
    /// No esta en memoria: se lee mientras sale.
    Stream(Arc<dyn BodySource>),
}

/// Donde esta un cuerpo que no llego entero con la peticion.
pub trait BodyStore: std::fmt::Debug + Send + Sync {
    fn bytes(&self) -> &[u8];
}

/// Un cuerpo que no se tiene en memoria.
pub trait BodySource: std::fmt::Debug + Send + Sync {
    /// Lo que mide: se anuncia en `Content-Length` y no cambia.
    fn len(&self) -> u64;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Lee desde el principio; cada envio (y cada repeticion) pide el suyo. Si ya no puede dar
    /// exactamente lo anunciado, la lectura falla y la peticion con ella.
    fn open(&self) -> std::io::Result<Box<dyn std::io::Read + Send>>;
}

impl Body {
    pub fn len(&self) -> usize {
        match self {
            Body::Empty => 0,
            Body::Bytes(b) => b.len(),
            Body::Stored(s) => s.bytes().len(),
            Body::Stream(s) => usize::try_from(s.len()).unwrap_or(usize::MAX),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Sus bytes; `None` si no esta en memoria.
    pub fn in_memory(&self) -> Option<&[u8]> {
        match self {
            Body::Empty => Some(&[]),
            Body::Bytes(b) => Some(b),
            Body::Stored(s) => Some(s.bytes()),
            Body::Stream(_) => None,
        }
    }
}

impl PartialEq for Body {
    fn eq(&self, other: &Body) -> bool {
        match (self, other) {
            (Body::Stream(a), Body::Stream(b)) => Arc::ptr_eq(a, b),
            _ => self.in_memory().is_some_and(|a| other.in_memory() == Some(a)),
        }
    }
}

impl From<Vec<u8>> for Body {
    fn from(v: Vec<u8>) -> Body {
        Body::Bytes(v.into())
    }
}

impl From<&str> for Body {
    fn from(v: &str) -> Body {
        Body::Bytes(v.as_bytes().into())
    }
}

/// Lo que la pagina dice de la urgencia de una peticion (`fetchpriority`, `async`, `defer`).
/// Solo mueve su turno en las colas: lo que se envia no cambia.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Priority {
    #[default]
    Auto,
    Low,
    High,
}

/// Peticion de red. Los campos son publicos; los constructores fijan valores razonables.
#[derive(Debug, Clone)]
pub struct Request {
    pub method: Method,
    pub url: Url,
    /// Cabeceras del autor. Las prohibidas por Fetch se descartan al enviar.
    pub headers: Headers,
    pub body: Body,
    /// Origen que inicia la peticion. `None` = el usuario (omnibox, marcadores).
    pub initiator: Option<Origin>,
    /// Sitio de nivel superior de la pestana. `None` en navegaciones de nivel superior
    /// (se toma el de la propia URL en cada salto).
    pub top_level_site: Option<Site>,
    /// Origen del documento de nivel superior de la pestana, para las Client Hints de alta
    /// entropia: solo van a ese origen y segun lo que pidio. `None` en navegaciones de nivel
    /// superior (es el de la propia URL); en otra peticion sin el, no van.
    pub top_level_origin: Option<Origin>,
    /// Espacio de direcciones del documento iniciador (lo da `ResponseHead::address_space`).
    pub initiator_address_space: AddressSpace,
    pub mode: Mode,
    pub credentials: CredentialsMode,
    pub destination: Destination,
    pub redirect: RedirectMode,
    pub cache: CacheMode,
    /// URL del documento que hace la peticion; se recorta segun `referrer_policy`.
    pub referrer: Option<Url>,
    /// `None` = `strict-origin-when-cross-origin`.
    pub referrer_policy: Option<ReferrerPolicy>,
    /// Navegacion provocada por un gesto del usuario (habilita `file:` y `Sec-Fetch-User`).
    pub user_activated: bool,
    /// El integrador autoriza volver a HTTP si HTTPS falla en esta peticion.
    pub allow_http_fallback: bool,
    /// El integrador autoriza el acceso a la red local para esta peticion.
    pub allow_local_network: bool,
    /// Plazo total. `None` = el de la configuracion.
    pub timeout: Option<Duration>,
    /// Sitio cuyo documento obtuvo acceso a sus cookies sin particionar (Storage Access API):
    /// las peticiones a ese sitio las usan aunque sean de terceros. Lo pone el navegador.
    pub storage_access: Option<Site>,
    /// Comprobacion de cada redireccion antes de abrir la conexion a su destino (CSP
    /// `connect-src`): si niega, la peticion falla con [`crate::BlockReason::Csp`].
    pub redirect_check: Option<RedirectCheck>,
    /// Se llama desde el hilo de red con los bytes del cuerpo que ya salieron (vuelve a cero si la
    /// peticion se repite).
    pub upload_progress: Option<UploadProgress>,
    /// `Cross-Origin-Embedder-Policy` del documento que pide (ver [`crate::isolation`]). Lo pone
    /// el navegador.
    pub embedder_policy: crate::isolation::Coep,
    pub priority: Priority,
    /// Con `redirect: follow`, cada redireccion se entrega como respuesta (`opaque-redirect`) con
    /// la peticion que la seguiria en [`crate::ResponseHead::next`].
    pub stepwise: bool,
    /// La respuesta a este salto, que no sale a la red: estado y cabeceras. La da quien integra
    /// (un service worker que redirige).
    pub answered: Option<(u16, Headers)>,
    /// Los saltos anteriores de una peticion que se sigue de uno en uno.
    pub chain: Option<Box<crate::follow::Chain>>,
}

/// Aviso de lo enviado del cuerpo.
#[derive(Clone)]
pub struct UploadProgress(pub Arc<dyn Fn(u64) + Send + Sync>);

impl std::fmt::Debug for UploadProgress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UploadProgress")
    }
}

/// Decide si se sigue una redireccion a una URL.
#[derive(Clone)]
pub struct RedirectCheck(pub std::sync::Arc<dyn Fn(&Url) -> bool + Send + Sync>);

impl std::fmt::Debug for RedirectCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RedirectCheck")
    }
}

impl Request {
    /// Peticion generica: GET, `no-cors`, sin iniciador.
    pub fn get(url: Url) -> Request {
        Request {
            method: Method::Get,
            url,
            headers: Headers::new(),
            body: Body::Empty,
            initiator: None,
            top_level_site: None,
            top_level_origin: None,
            initiator_address_space: AddressSpace::Public,
            mode: Mode::NoCors,
            credentials: CredentialsMode::Include,
            destination: Destination::Empty,
            redirect: RedirectMode::Follow,
            cache: CacheMode::Default,
            referrer: None,
            referrer_policy: None,
            user_activated: false,
            allow_http_fallback: false,
            allow_local_network: false,
            timeout: None,
            storage_access: None,
            embedder_policy: crate::isolation::Coep::UnsafeNone,
            redirect_check: None,
            upload_progress: None,
            priority: Priority::Auto,
            stepwise: false,
            answered: None,
            chain: None,
        }
    }

    /// Las URL recorridas hasta esta, incluida.
    pub fn url_list(&self) -> Vec<Url> {
        self.chain.as_ref().map_or_else(|| vec![self.url.clone()], |c| c.url_list.clone())
    }

    /// Turno en las colas de red (menor, antes): el de su destino, corregido por lo que pidio la
    /// pagina. Lo de poca urgencia va con las imagenes; lo urgente, con los scripts que bloquean.
    pub(crate) fn urgency(&self) -> u8 {
        match self.priority {
            Priority::Auto => self.destination.urgency(),
            Priority::Low => Destination::Image.urgency(),
            Priority::High => self.destination.urgency().min(Destination::Script.urgency()),
        }
    }

    /// Navegacion de nivel superior escrita por el usuario.
    pub fn navigate(url: Url) -> Request {
        Request { mode: Mode::Navigate, destination: Destination::Document, user_activated: true, ..Request::get(url) }
    }

    /// Subrecurso pedido por un documento.
    pub fn subresource(url: Url, document: &Url, destination: Destination, top_level_site: Site) -> Request {
        Request {
            initiator: Some(document.origin()),
            top_level_site: Some(top_level_site),
            destination,
            credentials: CredentialsMode::SameOrigin,
            referrer: Some(document.clone()),
            ..Request::get(url)
        }
    }

    /// `fetch()` con modo CORS.
    pub fn cors(method: Method, url: Url, document: &Url, top_level_site: Site) -> Request {
        Request {
            method,
            mode: Mode::Cors,
            credentials: CredentialsMode::SameOrigin,
            ..Request::subresource(url, document, Destination::Empty, top_level_site)
        }
    }

    /// Pide solo los bytes desde `start` (hasta `end` incluido, si se da), por ejemplo para
    /// reanudar una descarga. Con `validator` (el `ETag` o el `Last-Modified` de la respuesta
    /// anterior) el servidor manda el recurso entero si cambio. Una peticion de rango no usa
    /// la cache ni se guarda en ella, y pide el cuerpo sin comprimir.
    pub fn with_range(mut self, start: u64, end: Option<u64>, validator: Option<&str>) -> Request {
        let end = end.filter(|e| *e >= start).map(|e| e.to_string()).unwrap_or_default();
        self.headers.set("range", &format!("bytes={start}-{end}"));
        match validator.map(str::trim).filter(|v| !v.is_empty() && !v.contains(['\r', '\n'])) {
            Some(v) => {
                self.headers.set("if-range", v);
            }
            None => self.headers.remove("if-range"),
        }
        self
    }

    /// Sitio de nivel superior efectivo para `url` (la navegacion de nivel superior usa el suyo).
    pub(crate) fn effective_top_site(&self, url: &Url) -> Site {
        match (&self.top_level_site, self.destination) {
            (_, Destination::Document) => Site::from_url(url),
            (Some(s), _) => s.clone(),
            (None, _) => Site::from_url(url),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lo que pide la pagina mueve el turno en las colas: poca urgencia, con las imagenes; mucha,
    /// como mucho con los scripts que bloquean, sin retrasar lo que ya iba antes.
    #[test]
    fn the_page_hint_moves_the_queue_turn() {
        let turn = |destination, priority| Request { destination, priority, ..Request::get(Url::parse("https://a.test/").unwrap()) }.urgency();
        use Destination::{Image, Script, Style};
        assert!(turn(Style, Priority::Auto) < turn(Script, Priority::Auto));
        assert!(turn(Script, Priority::Auto) < turn(Script, Priority::Low));
        assert_eq!(turn(Script, Priority::Low), turn(Image, Priority::Auto));
        assert_eq!(turn(Image, Priority::High), turn(Script, Priority::Auto));
        assert_eq!(turn(Style, Priority::High), turn(Style, Priority::Auto));
    }
}
