//! Lo de la Content Security Policy que toca la ventana: comprobar lo que pide la pagina con sus
//! politicas y avisar de lo que niegan (consola y `securitypolicyviolation`). Las de solo aviso
//! (`Content-Security-Policy-Report-Only`) avisan y nunca bloquean. Las politicas y su
//! comparacion estan en `rsm-webapi-host` (`csp.rs`).

use crate::cx::{Cx, Res};
use rsm_dom::NodeId;
use rsm_js::{Runtime, Value};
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
    let trusted = policies.iter().any(|p| p.disposition() == Disposition::Enforce && p.requires_trusted_types());
    let mut violated = policies.iter().filter_map(|p| Some((p, p.eval_violation(trusted)?))).peekable();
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

/// El tipo de Trusted Types que pide un sumidero.
#[doc(hidden)] // interno de rsm-webapi
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trusted {
    Html,
    Script,
    ScriptUrl,
}

/// Lo que el nucleo pregunta al area de Trusted Types sobre un valor (`Areas::trusted_value`).
#[doc(hidden)] // interno de rsm-webapi
#[derive(Clone, Copy)]
pub enum TrustedUse<'a> {
    /// Entra en el sumidero con ese nombre (`Element innerHTML`).
    Sink(Trusted, &'a str),
    /// Se va a poner en el atributo `local` (espacio `ns`) del elemento: `None` si no es un sumidero.
    Attribute(NodeId, Option<&'a str>, &'a str),
    /// Solo su texto, si ya es un valor de confianza de ese tipo.
    Peek(Trusted),
}

/// Si alguna politica, tambien de solo aviso, exige Trusted Types en los sumideros.
#[doc(hidden)] // interno de rsm-webapi
pub fn requires_trusted(cx: &Cx) -> bool {
    cx.page.borrow().scripts.policies.iter().any(Policy::requires_trusted_types)
}

/// El texto con que `v` entra en el sumidero `sink`: el de un valor de confianza, el que de la
/// politica `default` o, sin exigencia, su cadena. `TypeError` si se exige y no lo es.
#[doc(hidden)] // interno de rsm-webapi
pub fn trusted_text(cx: &Cx, rt: &mut Runtime, v: Value, kind: Trusted, sink: &str) -> Res<String> {
    if (v.is_object() || requires_trusted(cx))
        && let Some(s) = (crate::areas::areas().trusted_value)(cx, rt, v, TrustedUse::Sink(kind, sink))?
    {
        return Ok(s);
    }
    crate::bind::to_str(cx, rt, v)
}

/// Como [`trusted_text`] para un atributo; `None` si no hay nada que mirar y vale la conversion normal.
#[doc(hidden)] // interno de rsm-webapi
pub fn trusted_attr(cx: &Cx, rt: &mut Runtime, n: NodeId, ns: Option<&str>, local: &str, v: Value) -> Res<Option<String>> {
    if v.is_object() || requires_trusted(cx) {
        return (crate::areas::areas().trusted_value)(cx, rt, v, TrustedUse::Attribute(n, ns, local));
    }
    Ok(None)
}

/// El texto de `v` si es un valor de confianza del tipo `kind`, sin preguntar a nadie.
#[doc(hidden)] // interno de rsm-webapi
pub fn trusted_peek(cx: &Cx, rt: &mut Runtime, v: Value, kind: Trusted) -> Res<Option<String>> {
    if v.is_object() { (crate::areas::areas().trusted_value)(cx, rt, v, TrustedUse::Peek(kind)) } else { Ok(None) }
}

/// Avisa de la cadena `input` en `sink` a cada politica que exige Trusted Types; `true` si alguna
/// la bloquea.
#[doc(hidden)] // para rsm-webapi
pub fn report_sink(cx: &Cx, sink: &str, input: &str) -> bool {
    // La muestra de `Function` no repite la cabecera que anade el motor, como Chrome.
    let input = match sink {
        "Function" => ["function anonymous", "async function anonymous", "function* anonymous", "async function* anonymous"]
            .iter()
            .find_map(|h| input.strip_prefix(h))
            .unwrap_or(input),
        _ => input,
    };
    let sample = format!("{sink}|{}", clip(input));
    let policies = cx.page.borrow().scripts.policies.clone();
    let mut blocked = false;
    for p in policies.iter().filter(|p| p.requires_trusted_types()) {
        let report_only = p.disposition() == Disposition::Report;
        blocked |= !report_only;
        let directive = "require-trusted-types-for".to_string();
        report_with(cx, directive, "trusted-types-sink".to_string(), p.text().to_string(), sample.clone(), report_only);
    }
    blocked
}

/// Las primeras 40 unidades UTF-16 de una muestra, como Chrome, sin partir un par sustituto.
fn clip(s: &str) -> String {
    let mut units = 0;
    s.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 40
        })
        .collect()
}

/// Fuentes de la directiva `names` de las politicas que bloquean, para que el integrador
/// compruebe cada redireccion de una peticion (ver [`crate::host::FetchRequest::csp_src`]).
#[doc(hidden)] // interno de rsm-webapi
pub fn source_lists(cx: &Cx, names: &[&str]) -> Vec<Vec<String>> {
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
#[doc(hidden)] // interno de rsm-webapi
pub fn check_redirect(cx: &Cx, url: &Url, requested: &str) -> bool {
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

/// Una importacion estatica de un worker de modulo (HTML la pide con los ajustes de quien lo
/// creo): el worker solo la decide, y el aviso lo da quien lo creo, con [`report_worker_import`].
pub(crate) fn check_worker_import(cx: &Cx, u: &Url, redirected: bool) -> bool {
    let doc = crate::page::policy_url(cx);
    let policies = cx.page.borrow().scripts.policies.clone();
    let verdict = rsm_webapi_host::csp::evaluate(&policies, |p| worker_import_allowed(p, u, &doc, redirected));
    if !verdict.violated.is_empty() {
        cx.host().refused_import(u.as_str(), redirected);
    }
    verdict.allowed
}

pub(crate) fn report_worker_import(cx: &Cx, u: &Url, redirected: bool) {
    let doc = crate::page::policy_url(cx);
    let blocked = if redirected { u.origin().serialize() } else { u.as_str().to_string() };
    check(cx, "worker-src", &blocked, |p| worker_import_allowed(p, u, &doc, redirected));
}

fn worker_import_allowed(p: &Policy, u: &Url, doc: &Url, redirected: bool) -> bool {
    if redirected { p.worker_list().is_none_or(|l| rsm_webapi_host::csp::redirect_allowed(&[l.to_vec()], u, doc)) } else { p.allows_worker(u, doc) }
}

/// Aviso de una redireccion que el integrador no siguio por `connect-src`. `blocked` llega del
/// navegador y solo puede ser un origen: si trae mas (camino, consulta), se queda en su origen.
#[doc(hidden)] // interno de rsm-webapi
pub fn report_redirect_blocked(cx: &Cx, blocked: &str) {
    report_blocked_as(cx, blocked, "connect-src", CONNECT);
}

/// Como [`report_redirect_blocked`] con otra directiva (`names`, la efectiva y sus respaldos).
#[doc(hidden)] // interno de rsm-webapi
pub fn report_blocked_as(cx: &Cx, blocked: &str, directive: &'static str, names: &[&str]) {
    let Some(url) = rsm_webapi_host::csp::blocked_origin(blocked) else { return };
    let policies = cx.page.borrow().scripts.policies.clone();
    let p = rsm_webapi_host::csp::blocking_policy(&policies, names, &url, &crate::page::policy_url(cx));
    report(cx, directive, url.origin().serialize(), &p.cloned().unwrap_or_default());
}

/// Archivo, linea y columna del guion del que sale un aviso.
pub type Site = (String, u32, u32);

/// Lo que lleva el evento `securitypolicyviolation`.
pub struct Violation {
    pub directive: String,
    pub blocked: String,
    pub original: String,
    pub sample: String,
    pub report_only: bool,
    pub site: std::rc::Rc<std::cell::RefCell<Option<Site>>>,
}

/// Avisos dados y donde apuntar de que guion salen los ultimos: el evento sale despues, en una
/// tarea, y para entonces ya no hay pila.
#[derive(Default)]
pub(crate) struct Reports {
    count: u64,
    /// El numero y el sitio de los [`MAX_PLACED`] ultimos: una comprobacion da uno por politica.
    last: std::collections::VecDeque<(u64, std::rc::Rc<std::cell::RefCell<Option<Site>>>)>,
}

const MAX_PLACED: usize = 32;

/// Antes de comprobar algo que pide un guion; [`locate`] apunta su linea a lo que se avise desde
/// aqui.
#[doc(hidden)] // interno de rsm-webapi
pub fn mark(cx: &Cx) -> u64 {
    cx.reports.borrow().count
}

#[doc(hidden)] // interno de rsm-webapi
pub fn locate(cx: &Cx, rt: &rsm_js::Runtime, mark: u64) {
    // La pila solo se mira si se aviso de algo.
    if self::mark(cx) != mark {
        place(cx, mark, rt.caller_position());
    }
}

/// Como [`locate`], con el sitio tomado antes (lo que corre en una tarea).
#[doc(hidden)] // interno de rsm-webapi
pub fn place(cx: &Cx, mark: u64, site: Option<Site>) {
    for (_, cell) in cx.reports.borrow().last.iter().filter(|r| r.0 > mark) {
        *cell.borrow_mut() = site.clone();
    }
}

/// Aviso de lo que niega una politica: en la consola y, en una tarea, el evento
/// `securitypolicyviolation` en el documento (o en el global de un worker).
pub(crate) fn report(cx: &Cx, directive: &'static str, blocked: String, policy: &Policy) {
    report_sample(cx, directive, blocked, "", policy);
}

fn report_sample(cx: &Cx, directive: &'static str, blocked: String, sample: &str, policy: &Policy) {
    let report_only = policy.disposition() == Disposition::Report;
    report_with(cx, directive.to_string(), blocked, policy.text().to_string(), clip(sample), report_only);
}

/// Como [`report`], con los datos sueltos (lo que comprueba el motor con sus propias copias de
/// las politicas).
#[doc(hidden)] // interno de rsm-webapi
pub fn report_raw(cx: &Cx, directive: String, blocked: String, original: String, report_only: bool) {
    report_with(cx, directive, blocked, original, String::new(), report_only);
}

fn report_with(cx: &Cx, directive: String, blocked: String, original: String, sample: String, report_only: bool) {
    cx.console(crate::host::ConsoleLevel::Error, &rsm_webapi_host::csp::violation_message(&directive, &blocked, report_only));
    let violation = Violation { directive, blocked, original, sample, report_only, site: Default::default() };
    {
        let mut reports = cx.reports.borrow_mut();
        reports.count += 1;
        let entry = (reports.count, violation.site.clone());
        reports.last.push_back(entry);
        if reports.last.len() > MAX_PLACED {
            reports.last.pop_front();
        }
    }
    crate::eventloop::queue_task(cx, Box::new(move |cx, rt| (crate::areas::areas().csp_violation)(cx, rt, &violation)));
}
