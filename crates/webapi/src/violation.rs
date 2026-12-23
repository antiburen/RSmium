//! El evento `securitypolicyviolation` de la CSP (el nucleo lo llama por `areas`: el aviso en la
//! consola y la decision de bloquear siguen en `rsm-webapi-core`).

use crate::cx::{Cx, Res};
use rsm_js::Runtime;
use rsm_webapi_core::csp::Violation;

/// La fuente como se avisa (CSP, "strip URL for use in reports"): de una direccion de red, sin
/// usuario, consulta ni fragmento (como Chrome); de otro esquema, solo el esquema; lo que no es una
/// URL, nada.
fn source_file(name: &str) -> String {
    let Ok(mut u) = rsm_url::Url::parse(name) else { return String::new() };
    if !matches!(u.scheme(), "http" | "https" | "ws" | "wss") {
        return u.scheme().to_string();
    }
    u.set_search("");
    u.set_fragment(None);
    // Estos esquemas siempre tienen servidor.
    u.set_username("");
    u.set_password("");
    u.to_string()
}

/// `SecurityPolicyViolationEvent` (que sube y atraviesa sombras) en el documento o, en un worker,
/// en su global.
pub(crate) fn fire(cx: &Cx, rt: &mut Runtime, v: &Violation) -> Res<()> {
    use crate::events::{Tgt, dispatch, new_event, with_event};
    let doc_url = cx.page.borrow().url.as_str().to_string();
    let (ev, d) = new_event(cx, rt, "SecurityPolicyViolationEvent", "securitypolicyviolation", true, false)?;
    with_event(cx, d, |e| {
        e.trusted = true;
        e.composed = true;
        let s = |v: &str| Some(std::rc::Rc::<str>::from(v));
        e.set_str("documentURI", s(&doc_url));
        e.set_str("blockedURI", s(&v.blocked));
        e.set_str("violatedDirective", s(&v.directive));
        e.set_str("effectiveDirective", s(&v.directive));
        e.set_str("originalPolicy", s(&v.original));
        e.set_str("sample", s(&v.sample));
        e.set_str("disposition", s(if v.report_only { "report" } else { "enforce" }));
        e.set_num("statusCode", 200.0);
        if let Some((name, line, column)) = v.site.borrow().as_ref() {
            e.set_str("sourceFile", s(&source_file(name)));
            e.set_num("lineNumber", f64::from(*line));
            e.set_num("columnNumber", f64::from(*column));
        }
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
