//! Estado de la pagina que no es del DOM: URL, foco, observadores, colas.

use crate::cx::Cx;
use rsm_dom::NodeId;
use rsm_html::encoding::Encoding;
use rsm_url::Url;

/// Cuanto dura la activacion transitoria tras un gesto del usuario (la de Chrome).
pub const ACTIVATION_EXPIRY: std::time::Duration = std::time::Duration::from_secs(5);

/// Lo que la ventana sabe del `MediaSource` de un worker que alimenta a un elemento.
#[doc(hidden)] // interno de rsm-webapi
pub struct RemoteMedia {
    pub node: NodeId,
    pub duration: Option<f64>,
    pub buffered: Vec<(f64, f64)>,
    pub live: Option<(f64, f64)>,
}

#[doc(hidden)] // interno de rsm-webapi
pub struct PageState {
    pub url: Url,
    pub focused: Option<NodeId>,
    pub focus_visible: bool,
    /// Popovers abiertos, en el orden en que se abrieron.
    pub popovers: Vec<NodeId>,
    pub mo: crate::mutation::MoState,
    /// (version del documento, URL base) calculada.
    pub base_cache: Option<(u64, Url)>,
    pub ev: crate::eventloop::LoopState,
    pub scripts: crate::scripts::ScriptState,
    pub referrer: String,
    pub ready_state: &'static str,
    pub hidden: bool,
    /// Los sucesos de salida que se estan atendiendo (`beforeunload`, `pagehide`, `unload`):
    /// mientras, como en Chrome, no se abre ningun dialogo.
    pub leaving: Option<&'static str>,
    pub last_modified: String,
    pub content_type: String,
    pub charset: String,
    /// Se esta atendiendo un gesto de verdad del usuario (tecla o clic).
    pub user_activation: bool,
    /// Ordenes de edicion en curso (`execCommand`, o lo que escribe el usuario): solo dentro de
    /// una despachan las nativas de `editing.js` sus eventos de confianza.
    pub editing: u32,
    /// Activacion transitoria: cuando empezo el ultimo gesto, mientras no se haya consumido (ver
    /// [`transient_activation`]).
    pub last_activation: Option<std::time::Instant>,
    /// Activacion persistente: hubo algun gesto (`navigator.userActivation.hasBeenActive`).
    pub has_been_active: bool,
    pub languages: Vec<String>,
    /// El navegador abre los PDF: `navigator.pdfViewerEnabled` y la lista fija de plugins.
    pub pdf_viewer: bool,
    pub time_origin: f64,
    pub navigation: crate::host::NavigationTiming,
    /// `crossOriginIsolated` (lo decide el navegador).
    pub cross_origin_isolated: bool,
    /// Ver `WindowOptions::sandboxed_origin`.
    pub sandboxed_origin: bool,
    /// Ver `WindowOptions::sandbox_navigation`.
    pub sandbox_navigation: Option<(bool, bool)>,
    /// Ver `WindowOptions::sandboxed_forms`.
    pub sandboxed_forms: bool,
    pub cookies_allowed: bool,
    pub data_blocked: bool,
    pub window_name: String,
    /// `window.status`: se guarda y no hace nada, como en los demas navegadores.
    pub window_status: String,
    pub console_group: u32,
    pub console_counts: std::collections::HashMap<String, u32>,
    pub console_timers: std::collections::HashMap<String, f64>,
    pub scroll_restoration_manual: bool,
    /// Las entradas del historial que ve el documento, y si ya se pidieron al integrador.
    pub history: rsm_webapi_host::history::SessionHistory,
    pub history_loaded: bool,
    /// El documento termino de cargar (tras `load` y `pageshow`) o se paro con `stop()`.
    pub completely_loaded: bool,
    pub net: crate::net::NetState,
    pub ws: crate::websocket::WsState,
    pub media: crate::areas::Pending,
    pub blob_urls: std::collections::HashMap<String, (String, rsm_webapi_host::files::BlobBytes)>,
    /// URL `blob:` de cada `MediaSource` (la URL lo mantiene vivo hasta revocarla).
    pub media_sources: std::collections::HashMap<String, rsm_js::Rooted>,
    /// Lo que hace sonar cada elemento con un `MediaStream` en `srcObject` (ver `webapi-media`).
    pub stream_playbacks: std::collections::HashMap<rsm_dom::NodeId, rsm_js::Rooted>,
    /// En la ventana: los `MediaSourceHandle` recibidos de workers, por su numero.
    pub media_handles: std::collections::HashMap<u64, RemoteMedia>,
    /// En un worker: el `MediaSource` de cada `handle` que ha dado.
    pub handle_sources: std::collections::HashMap<u64, rsm_js::Rooted>,
    /// El ultimo numero de handle dado (en un worker).
    pub handle_seq: u32,
    /// Algun elemento uso alguna vez el `MediaSource` de un worker.
    pub remote_media: bool,
    /// Lugar de la ventana en el arbol de marcos y las otras ventanas que conoce.
    pub frame: crate::frames::FrameState,
    /// Promesas de `document.requestStorageAccess()` que esperan al navegador, y el ultimo numero.
    pub storage_access: (u32, std::collections::HashMap<u32, rsm_js::Rooted>),
    /// Pantalla completa: la capa superior y lo que espera al navegador.
    pub fullscreen: crate::fullscreen::FullscreenState,
    /// Bloqueo del puntero.
    pub pointer_lock: crate::pointerlock::PointerLockState,
    /// Selectores de archivos que esperan al navegador.
    pub choosing: std::collections::HashMap<u32, crate::files::Choosing>,
    /// Lecturas de archivos elegidos que esperan al navegador.
    pub reads: std::collections::HashMap<u32, crate::files::Reading>,
}

impl PageState {
    pub fn new(url: Url) -> PageState {
        PageState {
            url,
            popovers: Vec::new(),
            focused: None,
            focus_visible: false,
            mo: Default::default(),
            base_cache: None,
            ev: Default::default(),
            scripts: Default::default(),
            referrer: String::new(),
            ready_state: "loading",
            hidden: false,
            leaving: None,
            last_modified: String::new(),
            content_type: "text/html".into(),
            charset: "UTF-8".into(),
            user_activation: false,
            editing: 0,
            last_activation: None,
            has_been_active: false,
            languages: vec!["en-US".into(), "en".into()],
            pdf_viewer: false,
            time_origin: 0.0,
            navigation: Default::default(),
            cross_origin_isolated: false,
            sandboxed_origin: false,
            sandbox_navigation: None,
            sandboxed_forms: false,
            cookies_allowed: true,
            data_blocked: false,
            window_name: String::new(),
            window_status: String::new(),
            console_group: 0,
            console_counts: Default::default(),
            console_timers: Default::default(),
            scroll_restoration_manual: false,
            history: Default::default(),
            history_loaded: false,
            completely_loaded: false,
            net: Default::default(),
            ws: Default::default(),
            media: Default::default(),
            blob_urls: Default::default(),
            media_sources: Default::default(),
            stream_playbacks: Default::default(),
            media_handles: Default::default(),
            handle_sources: Default::default(),
            handle_seq: 0,
            remote_media: false,
            frame: Default::default(),
            storage_access: Default::default(),
            fullscreen: Default::default(),
            pointer_lock: Default::default(),
            choosing: Default::default(),
            reads: Default::default(),
        }
    }

    /// Origen del documento: el que fijo el navegador o, si no dijo nada, el de su URL.
    pub fn origin(&self) -> rsm_url::Origin {
        self.frame.origin.clone().unwrap_or_else(|| self.url.origin())
    }
}

/// Activacion transitoria del HTML, como Chrome: durante un gesto del usuario y hasta
/// [`ACTIVATION_EXPIRY`] despues, mientras nada la consuma. La miran `isActive` y lo que exige un
/// gesto (abrir ventanas, navegar a otra ventana, enviar formularios a otra).
#[doc(hidden)] // interno de rsm-webapi
pub fn transient_activation(cx: &Cx) -> bool {
    let pg = cx.page.borrow();
    pg.user_activation || pg.last_activation.is_some_and(|t| t.elapsed() < ACTIVATION_EXPIRY)
}

/// Antes de que el documento termine de cargar, lo que navega sin que lo pida el usuario sustituye
/// su entrada del historial (HTML, como Chrome): asi "atras" no vuelve a una pagina que redirige.
#[doc(hidden)] // interno de rsm-webapi
pub fn replaces_entry(cx: &Cx) -> bool {
    !cx.page.borrow().completely_loaded && !transient_activation(cx)
}

/// Consume la activacion transitoria (`window.open`) de toda la familia (ver `blank::family`): un
/// gesto no vale una vez por documento. La persistente sigue.
#[doc(hidden)] // interno de rsm-webapi
pub fn consume_activation(cx: &Cx) {
    for c in crate::blank::family(cx) {
        let mut pg = c.page.borrow_mut();
        (pg.user_activation, pg.last_activation) = (false, None);
    }
}

/// URL del documento.
#[doc(hidden)] // interno de rsm-webapi
pub fn doc_url(cx: &Cx) -> Url {
    cx.page.borrow().url.clone()
}

/// URL del documento para su politica de contenido: en uno `about:`, la del origen heredado.
#[doc(hidden)] // para los crates de las areas
pub fn policy_url(cx: &Cx) -> Url {
    let p = cx.page.borrow();
    let inherited = p.frame.origin.as_ref().filter(|o| p.url.scheme() == "about" && !o.is_opaque());
    inherited.and_then(|o| Url::parse(&o.serialize()).ok()).unwrap_or_else(|| p.url.clone())
}

/// URL base del documento: el primer `<base href>` o la URL del documento.
#[doc(hidden)] // interno de rsm-webapi
pub fn base_url(cx: &Cx) -> Url {
    let version = cx.doc().version();
    if let Some((v, u)) = &cx.page.borrow().base_cache
        && *v == version
    {
        return u.clone();
    }
    let url = cx.page.borrow().frame.base.clone().unwrap_or_else(|| doc_url(cx));
    let href = {
        let d = cx.doc();
        // Sin ningun `<base>` creado no hay que recorrer el documento (YouTube lo pide tras cada cambio de estilo).
        if !d.may_have_base() {
            None
        } else {
            d.descendants(d.root()).find_map(|n| d.element(n).filter(|e| e.is_html("base")).and_then(|e| e.attr("href")).map(str::to_string))
        }
    };
    // CSP `base-uri` (sin respaldo de `default-src`): negada, vale la URL del documento. El aviso
    // lo da el integrador al ver el `<base>`.
    let base = match href {
        Some(h) => Url::parse_with_base(&h, Some(&url))
            .ok()
            .filter(|u| !matches!(u.scheme(), "data" | "javascript"))
            .filter(|u| {
                let doc = policy_url(cx);
                cx.page.borrow().scripts.policies.iter().all(|p| p.disposition() == crate::csp::Disposition::Report || p.allows(&["base-uri"], u, &doc))
            })
            .unwrap_or(url),
        None => url,
    };
    cx.page.borrow_mut().base_cache = Some((version, base.clone()));
    base
}

/// Codificacion del documento: la que decidio el parser (se guarda para cuando termine) o, si aun
/// no ha decidido, la de la cabecera.
pub(crate) fn doc_encoding(cx: &Cx) -> Encoding {
    let decided = cx.doc.try_borrow().ok().and_then(|d| match &*d {
        crate::cx::DocSlot::Parsing(p) => p.encoding(),
        crate::cx::DocSlot::Owned(_) => None,
    });
    if let Some(e) = decided {
        if let Ok(mut p) = cx.page.try_borrow_mut()
            && p.charset != e.name()
        {
            p.charset = e.name().into();
        }
        return e;
    }
    Encoding::for_label(cx.page.borrow().charset.as_bytes()).unwrap_or(Encoding::Utf8)
}

/// Resuelve una URL contra la base del documento, con la consulta en la codificacion del
/// documento ("encoding-parse a URL").
#[doc(hidden)] // interno de rsm-webapi
pub fn resolve(cx: &Cx, s: &str) -> Option<Url> {
    let b = base_url(cx);
    let s = s.trim_matches(|c: char| c.is_ascii_whitespace());
    match doc_encoding(cx).output_encoding() {
        Encoding::Utf8 => Url::parse_with_base(s, Some(&b)).ok(),
        e => Url::parse_with_base_encoded(s, Some(&b), &|q, sink| rsm_html::encoding::encode_or_fail_for_url(e, q, sink)).ok(),
    }
}

/// Resuelve una URL siempre en UTF-8 ("parse a URL"), como `fetch` y `Response.redirect`.
#[doc(hidden)] // para los crates de las areas
pub fn resolve_utf8(cx: &Cx, s: &str) -> Option<Url> {
    let b = base_url(cx);
    Url::parse_with_base(s.trim_matches(|c: char| c.is_ascii_whitespace()), Some(&b)).ok()
}

/// `document.cookie` es accesible (origen no opaco y cookies permitidas).
pub(crate) fn cookie_allowed(cx: &Cx) -> bool {
    let p = cx.page.borrow();
    p.cookies_allowed && !p.origin().is_opaque() && (p.frame.origin.is_some() || matches!(p.url.scheme(), "http" | "https"))
}
/// Contexto seguro (HTTPS, localhost...).
#[doc(hidden)] // interno de rsm-webapi
pub fn secure_context(cx: &Cx) -> bool {
    policy_url(cx).is_potentially_trustworthy()
}
