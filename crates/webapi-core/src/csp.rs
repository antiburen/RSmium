//! Lo de la Content Security Policy que toca la ventana: comprobar lo que pide la pagina con sus
//! politicas y avisar de lo que niegan (consola y `securitypolicyviolation`). Las de solo aviso
//! (`Content-Security-Policy-Report-Only`) avisan y nunca bloquean. Las politicas y su
//! comparacion estan en `rsm-webapi-host` (`csp.rs`).

use crate::cx::Cx;
use rsm_url::Url;
pub use rsm_webapi_host::csp::{Disposition, Kind, Policy};

/// Politicas, fuentes por politica y longitud de fuente que se mandan al integrador (los topes
/// del mensaje). Quitar fuentes solo hace la lista mas estricta.
const MAX_LISTS: usize = 8;
const MAX_SOURCES: usize = 64;
const MAX_SOURCE: usize = 256;

/// `connect-src`, con `default-src` de respaldo.
pub(crate) const CONNECT: &[&str] = &["connect-src", "default-src"];

/// Comprueba algo con las politicas de la pagina (`ok` dice si una politica lo admite) y avisa
/// de cada una que lo niega. `directive`: la que se nombra en el aviso; `blocked`: lo negado
/// (`blockedURI`). Devuelve si se permite: solo bloquean las politicas que no son de solo aviso.
pub(crate) fn check(cx: &Cx, directive: &'static str, blocked: &str, ok: impl FnMut(&Policy) -> bool) -> bool {
    let policies = cx.page.borrow().scripts.policies.clone();
    let verdict = rsm_webapi_host::csp::evaluate(&policies, ok);
    for p in &verdict.violated {
        report(cx, directive, blocked.to_string(), p);
    }
    verdict.allowed
}

/// Fuentes de la directiva `names` de las politicas que bloquean, para que el integrador
/// compruebe cada redireccion de una peticion (ver [`crate::host::FetchRequest::csp_src`]). Las
/// de solo aviso no se mandan: el integrador no debe bloquear con ellas.
pub(crate) fn source_lists(cx: &Cx, names: &[&str]) -> Vec<Vec<String>> {
    let p = cx.page.borrow();
    limit(p.scripts.policies.iter().filter(|p| p.disposition() == Disposition::Enforce).filter_map(|p| p.effective(names)).collect())
}

/// Dentro de los topes del mensaje. Quitar fuentes (o las demasiado largas) solo hace una lista
/// mas estricta; con mas politicas de las que caben se manda una lista vacia, que lo niega todo
/// (recortar politicas quitaria restricciones).
fn limit(lists: Vec<&[String]>) -> Vec<Vec<String>> {
    if lists.len() > MAX_LISTS {
        return vec![Vec::new()];
    }
    lists.into_iter().map(|l| l.iter().filter(|s| !s.is_empty() && s.len() <= MAX_SOURCE).take(MAX_SOURCES).cloned().collect()).collect()
}

/// Como [`source_lists`] con unas politicas sueltas (las que hereda un worker).
#[doc(hidden)] // interno de rsm-webapi
pub fn policy_lists(policies: &[Policy], names: &[&str]) -> Vec<Vec<String>> {
    limit(policies.iter().filter(|p| p.disposition() == Disposition::Enforce).filter_map(|p| p.effective(names)).collect())
}

/// `worker-src` (con sus respaldos), para el script principal de un worker.
pub const WORKER: &[&str] = &["worker-src", "child-src", "script-src", "default-src"];

/// `script-src` de un script externo con `nonce`, para sus redirecciones (las politicas que lo
/// admiten por su nonce o con `'strict-dynamic'` no lo juzgan por la URL).
pub(crate) fn script_lists(cx: &Cx, nonce: &str) -> Vec<Vec<String>> {
    let p = cx.page.borrow();
    limit(p.scripts.policies.iter().filter(|p| p.disposition() == Disposition::Enforce).filter_map(|p| p.script_url_list(nonce)).collect())
}

/// `connect-src` para las redirecciones de una peticion.
pub(crate) fn connect_lists(cx: &Cx) -> Vec<Vec<String>> {
    source_lists(cx, CONNECT)
}

/// Comprueba `url` con `connect-src` (`fetch`, XHR, `EventSource`, `sendBeacon`, `WebSocket`,
/// tambien en los workers, que heredan las politicas): si la niega, lo avisa y devuelve `false`.
pub(crate) fn check_connect(cx: &Cx, url: &Url) -> bool {
    let doc = crate::page::policy_url(cx);
    check(cx, "connect-src", url.as_str(), |p| p.allows_connect(url, &doc))
}

/// Como [`check_connect`] para el destino de una redireccion desde `requested`: si cambia de
/// origen, el aviso solo lleva el origen del destino (`blockedURI`), como el estandar.
pub(crate) fn check_redirect(cx: &Cx, url: &Url, requested: &str) -> bool {
    let doc = crate::page::policy_url(cx);
    let same = Url::parse(requested).is_ok_and(|r| r.origin().same_origin(&url.origin()));
    let blocked = if same { url.as_str().to_string() } else { url.origin().serialize() };
    check(cx, "connect-src", &blocked, |p| p.allows_connect(url, &doc))
}

/// La URL final de un script externo (o modulo) redirigido cumple `script-src` con el nonce de
/// su elemento: las politicas que lo admiten por nonce o con `'strict-dynamic'` no miran la URL;
/// las demas la comparan sin camino, como tras cualquier redireccion. Si no, avisa (con el
/// origen del destino) y devuelve `false`.
pub(crate) fn check_script_redirect(cx: &Cx, url: &str, nonce: &str) -> bool {
    let Ok(u) = Url::parse(url) else { return true };
    let doc = crate::page::policy_url(cx);
    check(cx, "script-src-elem", &u.origin().serialize(), |p| {
        p.script_url_list(nonce).is_none_or(|l| rsm_webapi_host::csp::redirect_allowed(&[l.to_vec()], &u, &doc))
    })
}

/// Aviso de una redireccion que el integrador no siguio por `connect-src`. `blocked` llega del
/// navegador y solo puede ser un origen: si trae mas (camino, consulta), se queda en su origen.
pub(crate) fn report_redirect_blocked(cx: &Cx, blocked: &str) {
    report_blocked_as(cx, blocked, "connect-src", CONNECT);
}

/// `script-src` de un script externo, para los avisos de sus redirecciones negadas.
pub(crate) const SCRIPT: &[&str] = &["script-src-elem", "script-src", "default-src"];

/// Como [`report_redirect_blocked`] con otra directiva (`names`, la efectiva y sus respaldos).
pub(crate) fn report_blocked_as(cx: &Cx, blocked: &str, directive: &'static str, names: &[&str]) {
    let origin = match Url::parse(blocked) {
        Ok(u) if matches!(u.scheme(), "http" | "https" | "ws" | "wss") => u.origin().serialize(),
        _ => return,
    };
    let Ok(url) = Url::parse(&origin) else { return };
    let doc = crate::page::policy_url(cx);
    // La que lo nego (el integrador solo bloquea con las que bloquean): la primera que lo niega
    // o, sin camino que comparar, la primera que restringe.
    let policies = cx.page.borrow().scripts.policies.clone();
    let enforcing = || policies.iter().filter(|p| p.disposition() == Disposition::Enforce);
    let p = enforcing().find(|p| !p.allows(names, &url, &doc)).or_else(|| enforcing().find(|p| p.effective(names).is_some()));
    report(cx, directive, origin, &p.cloned().unwrap_or_default());
}

/// Aviso de lo que niega una politica: en la consola y, en una tarea, el evento
/// `securitypolicyviolation` en el documento (o en el global de un worker).
pub(crate) fn report(cx: &Cx, directive: &'static str, blocked: String, policy: &Policy) {
    report_raw(cx, directive.to_string(), blocked, policy.text().to_string(), policy.disposition() == Disposition::Report);
}

/// Como [`report`], con los datos sueltos (lo que comprueba el motor con sus propias copias de
/// las politicas).
#[doc(hidden)] // interno de rsm-webapi
pub fn report_raw(cx: &Cx, directive: String, blocked: String, original: String, report_only: bool) {
    let prefix = if report_only { "[Report Only] " } else { "" };
    let what = match (directive.as_str(), blocked.as_str()) {
        ("script-src-attr", "inline") => "execute inline event handler".to_string(),
        (_, "inline") => "execute inline script".to_string(),
        (_, "eval") => "evaluate a string as JavaScript".to_string(),
        ("connect-src", b) => format!("connect to '{b}'"),
        ("worker-src", b) => format!("create a worker from '{b}'"),
        (d, b) if d.starts_with("script-src") => format!("load the script '{b}'"),
        (_, b) => format!("load '{b}'"),
    };
    cx.console(
        crate::host::ConsoleLevel::Error,
        &format!("{prefix}Refused to {what} because it violates the following Content Security Policy directive: \"{directive}\"."),
    );
    crate::eventloop::queue_task(cx, Box::new(move |cx, rt| fire_violation(cx, rt, &directive, &blocked, &original, report_only)));
}

/// `SecurityPolicyViolationEvent` (que sube y atraviesa sombras) en el documento o, en un worker,
/// en su global.
fn fire_violation(cx: &Cx, rt: &mut rsm_js::Runtime, directive: &str, blocked: &str, original: &str, report_only: bool) -> crate::cx::Res<()> {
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
        e.set_str("disposition", s(if report_only { "report" } else { "enforce" }));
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
