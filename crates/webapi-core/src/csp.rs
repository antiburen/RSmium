//! Lo de la Content Security Policy que toca la ventana: comprobar lo que pide la pagina con sus
//! politicas y avisar de lo que niegan (consola y `securitypolicyviolation`). Las de solo aviso
//! (`Content-Security-Policy-Report-Only`) avisan y nunca bloquean. Las politicas y su
//! comparacion estan en `rsm-webapi-host` (`csp.rs`).

use crate::cx::Cx;
use rsm_url::Url;
pub use rsm_webapi_host::csp::{Disposition, Kind, Policy};

pub use rsm_webapi_host::csp::{CONNECT, SCRIPT};

/// Comprueba algo con las politicas de la pagina (`ok` dice si una politica lo admite) y avisa
/// de cada una que lo niega. `directive`: la que se nombra en el aviso; `blocked`: lo negado
/// (`blockedURI`). Devuelve si se permite: solo bloquean las politicas que no son de solo aviso.
#[doc(hidden)] // interno de rsm-webapi
pub fn check(cx: &Cx, directive: &'static str, blocked: &str, ok: impl FnMut(&Policy) -> bool) -> bool {
    check_sample(cx, directive, blocked, "", ok)
}

/// Comprueba `url` con `media-src` (archivos de `<track>`).
#[doc(hidden)] // interno de rsm-webapi
pub fn check_media(cx: &Cx, url: &str) -> bool {
    let Ok(u) = Url::parse(url) else { return true };
    let doc = crate::page::policy_url(cx);
    check(cx, "media-src", url, |p| p.allows_media(&u, &doc))
}

/// Las listas de `media-src` para las redirecciones de una peticion.
#[doc(hidden)] // interno de rsm-webapi
pub fn media_lists(cx: &Cx) -> Vec<Vec<String>> {
    source_lists(cx, rsm_webapi_host::csp::MEDIA)
}

/// Como [`check`], con la muestra (`sample`) que lleva el aviso: p. ej. el nombre de la politica de
/// Trusted Types negada.
#[doc(hidden)] // interno de rsm-webapi
pub fn check_sample(cx: &Cx, directive: &'static str, blocked: &str, sample: &str, ok: impl FnMut(&Policy) -> bool) -> bool {
    let policies = cx.page.borrow().scripts.policies.clone();
    let verdict = rsm_webapi_host::csp::evaluate(&policies, ok);
    for p in &verdict.violated {
        report_sample(cx, directive, blocked.to_string(), sample, p);
    }
    verdict.allowed
}

/// Compilar la cadena `code` (`eval`, `Function` y los temporizadores con cadena): avisa de cada
/// politica que lo niega, con muestra si la pide, y devuelve la directiva de la primera que bloquea.
#[doc(hidden)] // interno de rsm-webapi
pub fn check_eval(cx: &Cx, code: impl FnOnce() -> String) -> Option<String> {
    if cx.page.borrow().scripts.policies.is_empty() {
        return None;
    }
    let policies = cx.page.borrow().scripts.policies.clone();
    let mut violated = policies.iter().filter_map(|p| Some((p, p.eval_violation()?))).peekable();
    violated.peek()?;
    let code = code();
    let mut refused = None;
    for (p, (directive, wants_sample)) in violated {
        report_sample(cx, "script-src", "eval".to_string(), if wants_sample { &code } else { "" }, p);
        if p.disposition() == Disposition::Enforce && refused.is_none() {
            refused = Some(directive);
        }
    }
    refused
}

/// Fuentes de la directiva `names` de las politicas que bloquean, para que el integrador
/// compruebe cada redireccion de una peticion (ver [`crate::host::FetchRequest::csp_src`]).
pub(crate) fn source_lists(cx: &Cx, names: &[&str]) -> Vec<Vec<String>> {
    rsm_webapi_host::csp::enforced_lists(&cx.page.borrow().scripts.policies, |p| p.effective(names))
}

/// `script-src` de un script externo con `nonce`, para sus redirecciones (las politicas que lo
/// admiten por su nonce o con `'strict-dynamic'` no lo juzgan por la URL).
pub(crate) fn script_lists(cx: &Cx, nonce: &str) -> Vec<Vec<String>> {
    rsm_webapi_host::csp::enforced_lists(&cx.page.borrow().scripts.policies, |p| p.script_url_list(nonce))
}

/// Comprueba `url` con `connect-src` (`fetch`, XHR, `EventSource`, `sendBeacon`, `WebSocket`,
/// tambien en los workers, que heredan las politicas): si la niega, lo avisa y devuelve `false`.
#[doc(hidden)] // para los crates de las areas
pub fn check_connect(cx: &Cx, url: &Url) -> bool {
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

/// Como [`check_script_redirect`] para el grafo de un worker de modulo (`worker-src`).
pub(crate) fn check_worker_redirect(cx: &Cx, u: &Url) -> bool {
    let doc = crate::page::policy_url(cx);
    check(cx, "worker-src", &u.origin().serialize(), |p| p.worker_list().is_none_or(|l| rsm_webapi_host::csp::redirect_allowed(&[l.to_vec()], u, &doc)))
}

/// Aviso de una redireccion que el integrador no siguio por `connect-src`. `blocked` llega del
/// navegador y solo puede ser un origen: si trae mas (camino, consulta), se queda en su origen.
pub(crate) fn report_redirect_blocked(cx: &Cx, blocked: &str) {
    report_blocked_as(cx, blocked, "connect-src", CONNECT);
}

/// Como [`report_redirect_blocked`] con otra directiva (`names`, la efectiva y sus respaldos).
pub(crate) fn report_blocked_as(cx: &Cx, blocked: &str, directive: &'static str, names: &[&str]) {
    let Some(url) = rsm_webapi_host::csp::blocked_origin(blocked) else { return };
    let policies = cx.page.borrow().scripts.policies.clone();
    let p = rsm_webapi_host::csp::blocking_policy(&policies, names, &url, &crate::page::policy_url(cx));
    report(cx, directive, url.origin().serialize(), &p.cloned().unwrap_or_default());
}

/// Aviso de lo que niega una politica: en la consola y, en una tarea, el evento
/// `securitypolicyviolation` en el documento (o en el global de un worker).
pub(crate) fn report(cx: &Cx, directive: &'static str, blocked: String, policy: &Policy) {
    report_sample(cx, directive, blocked, "", policy);
}

fn report_sample(cx: &Cx, directive: &'static str, blocked: String, sample: &str, policy: &Policy) {
    let report_only = policy.disposition() == Disposition::Report;
    // La muestra se queda en sus primeras 40 unidades UTF-16, como en Chrome, sin partir un par
    // sustituto.
    let mut units = 0;
    let sample = sample
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 40
        })
        .collect();
    report_with(cx, directive.to_string(), blocked, policy.text().to_string(), sample, report_only);
}

/// Como [`report`], con los datos sueltos (lo que comprueba el motor con sus propias copias de
/// las politicas).
#[doc(hidden)] // interno de rsm-webapi
pub fn report_raw(cx: &Cx, directive: String, blocked: String, original: String, report_only: bool) {
    report_with(cx, directive, blocked, original, String::new(), report_only);
}

fn report_with(cx: &Cx, directive: String, blocked: String, original: String, sample: String, report_only: bool) {
    cx.console(crate::host::ConsoleLevel::Error, &rsm_webapi_host::csp::violation_message(&directive, &blocked, report_only));
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| (crate::areas::areas().csp_violation)(cx, rt, &directive, &blocked, &original, &sample, report_only)),
    );
}
