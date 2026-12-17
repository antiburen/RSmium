//! Estado de la pagina que no es del DOM: URL, foco, observadores, colas.

use crate::cx::Cx;
use rsm_dom::NodeId;
use rsm_url::Url;

pub(crate) struct PageState {
    pub url: Url,
    pub focused: Option<NodeId>,
    pub focus_visible: bool,
    pub mo: crate::mutation::MoState,
    /// (version del documento, URL base) calculada.
    pub base_cache: Option<(u64, Url)>,
    pub ev: crate::eventloop::LoopState,
    pub scripts: crate::scripts::ScriptState,
    pub referrer: String,
    pub ready_state: &'static str,
    pub hidden: bool,
    pub last_modified: String,
    pub content_type: String,
    pub charset: String,
    pub user_activation: bool,
    pub languages: Vec<String>,
    pub time_origin: f64,
    pub cookies_allowed: bool,
    pub window_name: String,
    pub console_group: u32,
    pub console_counts: std::collections::HashMap<String, u32>,
    pub console_timers: std::collections::HashMap<String, f64>,
    pub scroll_restoration_manual: bool,
    /// Entrada del historial de este documento en la que esta (0, la que lo cargo) y cuantas tiene.
    pub history_pos: u32,
    pub history_len: u32,
    pub net: crate::net::NetState,
    pub media: crate::media::Pending,
    pub blob_urls: std::collections::HashMap<String, (String, std::rc::Rc<[u8]>)>,
}

impl PageState {
    pub fn new(url: Url) -> PageState {
        PageState {
            url,
            focused: None,
            focus_visible: false,
            mo: Default::default(),
            base_cache: None,
            ev: Default::default(),
            scripts: Default::default(),
            referrer: String::new(),
            ready_state: "loading",
            hidden: false,
            last_modified: String::new(),
            content_type: "text/html".into(),
            charset: "UTF-8".into(),
            user_activation: false,
            languages: vec!["en-US".into(), "en".into()],
            time_origin: 0.0,
            cookies_allowed: true,
            window_name: String::new(),
            console_group: 0,
            console_counts: Default::default(),
            console_timers: Default::default(),
            scroll_restoration_manual: false,
            history_pos: 0,
            history_len: 1,
            net: Default::default(),
            media: Default::default(),
            blob_urls: Default::default(),
        }
    }
}

/// URL del documento.
pub(crate) fn doc_url(cx: &Cx) -> Url {
    cx.page.borrow().url.clone()
}

/// URL base del documento: el primer `<base href>` o la URL del documento.
pub(crate) fn base_url(cx: &Cx) -> Url {
    let version = cx.doc().version();
    if let Some((v, u)) = &cx.page.borrow().base_cache
        && *v == version
    {
        return u.clone();
    }
    let url = doc_url(cx);
    let href = {
        let d = cx.doc();
        d.descendants(d.root()).find_map(|n| d.element(n).filter(|e| e.is_html("base")).and_then(|e| e.attr("href")).map(str::to_string))
    };
    let base = match href {
        Some(h) => Url::parse_with_base(&h, Some(&url)).ok().filter(|u| !matches!(u.scheme(), "data" | "javascript")).unwrap_or(url),
        None => url,
    };
    cx.page.borrow_mut().base_cache = Some((version, base.clone()));
    base
}

/// Resuelve una URL contra la base del documento.
pub(crate) fn resolve(cx: &Cx, s: &str) -> Option<Url> {
    let b = base_url(cx);
    Url::parse_with_base(s.trim_matches(|c: char| c.is_ascii_whitespace()), Some(&b)).ok()
}

/// `document.cookie` es accesible (origen no opaco y cookies permitidas).
pub(crate) fn cookie_allowed(cx: &Cx) -> bool {
    let p = cx.page.borrow();
    p.cookies_allowed && !p.url.origin().is_opaque() && matches!(p.url.scheme(), "http" | "https")
}
/// Contexto seguro (HTTPS, localhost...).
pub(crate) fn secure_context(cx: &Cx) -> bool {
    cx.page.borrow().url.is_potentially_trustworthy()
}