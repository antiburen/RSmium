//! Lo de la Content Security Policy que toca la ventana: comprobar las conexiones de la pagina
//! (`connect-src`) y avisar de lo que se niega (`securitypolicyviolation`). Las politicas y su
//! comparacion estan en `rsm-webapi-host` (`csp.rs`).

use rsm_url::Url;
pub use rsm_webapi_host::csp::{Kind, Policy};

/// Politicas, fuentes por politica y longitud de fuente que se mandan al integrador (los topes
/// del mensaje). Quitar fuentes solo hace la lista mas estricta.
const MAX_LISTS: usize = 8;
const MAX_SOURCES: usize = 64;
const MAX_SOURCE: usize = 256;

/// `connect-src` de las politicas de la pagina, para que el integrador compruebe cada
/// redireccion de una peticion (ver [`crate::host::FetchRequest::connect_src`]).
pub(crate) fn connect_lists(cx: &crate::cx::Cx) -> Vec<Vec<String>> {
    let p = cx.page.borrow();
    p.scripts
        .policies
        .iter()
        .filter_map(Policy::connect_list)
        .take(MAX_LISTS)
        .map(|l| l.iter().filter(|s| !s.is_empty() && s.len() <= MAX_SOURCE).take(MAX_SOURCES).cloned().collect())
        .collect()
}

/// Primera politica de la pagina cuyo `connect-src` (o `default-src`) niega `url`: `fetch`, XHR,
/// `EventSource`, `sendBeacon` y `WebSocket`, tambien en los workers (que heredan las politicas).
pub(crate) fn connect_blocked(cx: &crate::cx::Cx, url: &Url) -> Option<Policy> {
    let doc = crate::page::policy_url(cx);
    cx.page.borrow().scripts.policies.iter().find(|p| !p.allows_connect(url, &doc)).cloned()
}

/// Comprueba `url` con `connect-src`: si la niega, lo avisa (consola y `securitypolicyviolation`)
/// y devuelve `false`.
pub(crate) fn check_connect(cx: &crate::cx::Cx, url: &Url) -> bool {
    match connect_blocked(cx, url) {
        Some(p) => {
            report_connect(cx, url, &p);
            false
        }
        None => true,
    }
}

/// Aviso de una redireccion que el integrador no siguio por `connect-src`. `blocked` llega del
/// navegador y solo puede ser un origen: si trae mas (camino, consulta), se queda en su origen.
pub(crate) fn report_redirect_blocked(cx: &crate::cx::Cx, blocked: &str) {
    let origin = match Url::parse(blocked) {
        Ok(u) if matches!(u.scheme(), "http" | "https" | "ws" | "wss") => u.origin().serialize(),
        _ => return,
    };
    let Ok(url) = Url::parse(&origin) else { return };
    let policy = connect_blocked(cx, &url).or_else(|| cx.page.borrow().scripts.policies.iter().find(|p| p.connect_list().is_some()).cloned());
    let p = policy.unwrap_or_default();
    cx.console(
        crate::host::ConsoleLevel::Error,
        &format!("Refused to connect to '{origin}' because it violates the following Content Security Policy directive: \"connect-src\"."),
    );
    let original = p.text().to_string();
    crate::eventloop::queue_task(cx, Box::new(move |cx, rt| fire_violation(cx, rt, "connect-src", &origin, &original)));
}

/// Aviso de una conexion negada por `connect-src`: en la consola y, en una tarea, el evento
/// `securitypolicyviolation` en el documento (o en el global de un worker).
pub(crate) fn report_connect(cx: &crate::cx::Cx, url: &Url, policy: &Policy) {
    report_as(cx, url.as_str().to_string(), policy);
}

/// Como [`check_connect`] para el destino de una redireccion desde `requested`: si cambia de
/// origen, el aviso solo lleva el origen del destino (`blockedURI`), como el estandar.
pub(crate) fn check_redirect(cx: &crate::cx::Cx, url: &Url, requested: &str) -> bool {
    let Some(p) = connect_blocked(cx, url) else { return true };
    let same = Url::parse(requested).is_ok_and(|r| r.origin().same_origin(&url.origin()));
    report_as(cx, if same { url.as_str().to_string() } else { url.origin().serialize() }, &p);
    false
}

fn report_as(cx: &crate::cx::Cx, blocked: String, policy: &Policy) {
    cx.console(
        crate::host::ConsoleLevel::Error,
        &format!("Refused to connect to '{blocked}' because it violates the following Content Security Policy directive: \"connect-src\"."),
    );
    let original = policy.text().to_string();
    crate::eventloop::queue_task(cx, Box::new(move |cx, rt| fire_violation(cx, rt, "connect-src", &blocked, &original)));
}

/// `SecurityPolicyViolationEvent` (que sube y atraviesa sombras) en el documento o, en un worker,
/// en su global.
fn fire_violation(cx: &crate::cx::Cx, rt: &mut rsm_js::Runtime, directive: &'static str, blocked: &str, original: &str) -> crate::cx::Res<()> {
    use crate::events::{Tgt, dispatch, new_event, with_event};
    let doc_url = cx.page.borrow().url.as_str().to_string();
    let (ev, d) = new_event(cx, rt, "SecurityPolicyViolationEvent", "securitypolicyviolation", true, false)?;
    with_event(cx, d, |e| {
        e.trusted = true;
        e.composed = true;
        let s = |v: &str| Some(std::rc::Rc::<str>::from(v));
        e.set_str("documentURI", s(&doc_url));
        e.set_str("blockedURI", s(blocked));
        e.set_str("violatedDirective", s(directive));
        e.set_str("effectiveDirective", s(directive));
        e.set_str("originalPolicy", s(original));
        e.set_str("disposition", s("enforce"));
        e.set_num("statusCode", 200.0);
    });
    let (target, tv) = if crate::worker::is_worker(cx) {
        (Tgt::Window, rt.global_object())
    } else {
        let root = cx.doc().root();
        (Tgt::Node(root), cx.wrap(rt, root)?)
    };
    dispatch(cx, rt, target, tv, ev, d)?;
    Ok(())
}
