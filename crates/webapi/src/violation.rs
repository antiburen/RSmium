//! El evento `securitypolicyviolation` de la CSP (el nucleo lo llama por `areas`: el aviso en la
//! consola y la decision de bloquear siguen en `rsm-webapi-core`).

use crate::cx::{Cx, Res};
use rsm_js::Runtime;

/// `SecurityPolicyViolationEvent` (que sube y atraviesa sombras) en el documento o, en un worker,
/// en su global.
pub(crate) fn fire(cx: &Cx, rt: &mut Runtime, directive: &str, blocked: &str, original: &str, sample: &str, report_only: bool) -> Res<()> {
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
        e.set_str("sample", s(sample));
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
