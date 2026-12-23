//! Los recursos de los documentos en blanco de los marcos. Quien tiene red es la ventana de
//! verdad, pero cada recurso se elige, se juzga con la CSP y se avisa en el documento que lo
//! pide, con las politicas que ese documento tiene.
//!
//! No soportado: `srcset`, `sizes` y `<picture>` (se pide `src` o, sin el, el primero de
//! `srcset`), el contenido de las hojas (sin layout no se aplica) y las fuentes.

use rsm_dom::NodeId;
use rsm_js::Runtime;
use rsm_webapi_core::blank::{self, Child, descendants, in_realm, is_retired};
use rsm_webapi_core::cx::Cx;
use rsm_webapi_core::events::Tgt;
use rsm_webapi_core::{csp, eventloop, page};
use rsm_webapi_host::csp::{IMG, STYLE, enforced_lists};
use rsm_webapi_host::host::{BlankLoad, ImageState};

/// Lo que piden ahora los documentos en blanco que cuelgan de `cx`.
#[doc(hidden)] // para rsm-webapi
pub fn take(cx: &Cx, rt: &mut Runtime) -> Vec<BlankLoad> {
    let mut out = Vec::new();
    for k in descendants(cx) {
        // Una vez por elemento, aunque cambiara varias veces.
        let mut wanted: Vec<(NodeId, bool)> = Vec::new();
        for (n, forced) in blank::take_resources(&k.cx) {
            match wanted.iter_mut().find(|w| w.0 == n) {
                Some(w) => w.1 |= forced,
                None => wanted.push((n, forced)),
            }
        }
        if wanted.is_empty() || is_retired(&k.cx) {
            continue;
        }
        in_realm(rt, k.realm, |rt| out.extend(wanted.iter().filter_map(|&(n, forced)| request(cx, &k, rt, n, forced))));
    }
    out
}

/// Lo que dice de su recurso un elemento: hoja o imagen, direccion, `crossorigin`,
/// `referrerpolicy` y `nonce`.
struct Wanted {
    style: bool,
    src: String,
    cors: Option<String>,
    policy: Option<String>,
    nonce: String,
}

fn wanted(cx: &Cx, n: NodeId) -> Option<Wanted> {
    let d = cx.doc();
    let e = d.element(n)?;
    let attr = |name: &str| e.attr(name).map(str::to_string);
    let (style, src) = if e.is_html("img") {
        let first = || e.attr("srcset").and_then(|s| s.split([',', ' ', '\t', '\n', '\r']).find(|x| !x.is_empty()));
        (false, e.attr("src").or_else(first)?)
    } else {
        let sheet = e.attr("rel").is_some_and(|r| r.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case("stylesheet")));
        if !e.is_html("link") || !sheet || e.attr("disabled").is_some() || !d.is_connected(n) {
            return None;
        }
        (true, e.attr("href")?)
    };
    Some(Wanted { style, src: src.trim().to_string(), cors: attr("crossorigin"), policy: attr("referrerpolicy"), nonce: attr("nonce").unwrap_or_default() })
}

fn request(root: &Cx, k: &Child, rt: &mut Runtime, n: NodeId, forced: bool) -> Option<BlankLoad> {
    let cx = &k.cx;
    let w = wanted(cx, n)?;
    let url = Some(&w.src).filter(|s| !s.is_empty()).and_then(|s| page::base_url(cx).join(s).ok());
    let shown = url.as_ref().map_or(w.src.as_str(), |u| u.as_str());
    if !forced && blank::resource(cx, n).is_some_and(|s| s.current_src == shown) {
        return None;
    }
    let Some(url) = url else {
        finish(cx, rt, n, &w.src, false, None);
        return None;
    };
    blank::set_resource(cx, n, ImageState { natural: None, current_src: url.as_str().to_string(), complete: false });
    let (names, directive) = if w.style { (STYLE, "style-src-elem") } else { (IMG, "img-src") };
    let doc = page::policy_url(cx);
    if !csp::check(cx, directive, url.as_str(), |p| p.allows_nonced(names, &url, &doc, &w.nonce)) {
        finish(cx, rt, n, url.as_str(), false, None);
        return None;
    }
    let lists = enforced_lists(&cx.page.borrow().scripts.policies, |p| p.url_list(names, &w.nonce));
    let id = blank::track_load(root, k.realm, n, url.as_str());
    Some(BlankLoad { id, url: url.as_str().to_string(), style: w.style, cors: w.cors, referrer_policy: w.policy, csp: lists })
}

/// Deja el elemento terminado y avisa con `load` o `error` en una tarea. Con su realm activo.
fn finish(cx: &Cx, rt: &mut Runtime, n: NodeId, url: &str, ok: bool, natural: Option<(u32, u32)>) {
    blank::set_resource(cx, n, ImageState { natural, current_src: url.to_string(), complete: true });
    eventloop::settle_decodes(cx, rt, n, ok);
    // Solo falla sin memoria, y entonces no hay aviso que dar.
    let _ = eventloop::queue_fire(cx, rt, Tgt::Node(n), if ok { "load" } else { "error" }, false, false);
}

/// Termino la peticion `id` de un documento en blanco de los que cuelgan de `cx`.
#[doc(hidden)] // para rsm-webapi
pub fn done(cx: &Cx, rt: &mut Runtime, id: u32, ok: bool, natural: Option<(u32, u32)>) {
    let Some((realm, n, url)) = blank::take_load(cx, id) else { return };
    let Some(k) = descendants(cx).into_iter().find(|k| k.realm == realm && !is_retired(&k.cx)) else { return };
    // El elemento pidio entretanto otra cosa: este aviso ya no es suyo.
    if blank::resource(&k.cx, n).is_none_or(|s| s.current_src != url) {
        return;
    }
    in_realm(rt, realm, |rt| finish(&k.cx, rt, n, &url, ok, natural));
}
