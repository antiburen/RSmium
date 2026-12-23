//! HostEnsureCanCompileStrings: `eval`, `Function` y sus parientes segun Trusted Types y
//! `script-src` (o `default-src`) de cada politica, como Chrome: sin 'unsafe-eval' avisan y, si la
//! politica bloquea, lanzan `EvalError`.

use rsm_js::{Compile, Runtime, Value};
use rsm_webapi_core::csp::{Trusted, check_eval, requires_trusted, trusted_text};
use rsm_webapi_core::cx::Cx;
use std::rc::{Rc, Weak};

/// El de Chrome, con su comilla suelta al final; detras va la directiva.
const REFUSED: &str =
    "Evaluating a string as JavaScript violates the following Content Security Policy directive because 'unsafe-eval' is not an allowed source of script: ";

/// El de Chrome cuando es Trusted Types quien lo niega.
const UNTRUSTED: &str = "Evaluating a string as JavaScript violates this document's Trusted Type assignment requirements.";

/// Pone el guardian del realm activo, que es el de la ventana (o el worker) de `cx`.
pub(crate) fn install(cx: &Rc<Cx>, rt: &mut Runtime) {
    let weak: Weak<Cx> = Rc::downgrade(cx);
    rt.set_compile_guard(Rc::new(move |rt, code, how| match weak.upgrade() {
        Some(cx) => refusal(&cx, rt, code, how),
        // Sin su ventana no se sabe que politicas tenia: ante la duda, se bloquea.
        None => Some(REFUSED.to_string()),
    }));
}

/// El mensaje del `EvalError` si alguna politica niega compilar `code`.
fn refusal(cx: &Cx, rt: &mut Runtime, code: Value, how: Compile) -> Option<String> {
    // Trusted Types primero: una cadena pasa por la politica `default`, que no puede cambiarla.
    if !how.trusted && requires_trusted(cx) {
        let text = rt.value_to_string(code).unwrap_or_default();
        // De `Function`, a la politica le llega el texto sin los parentesis que anade el motor.
        let source = if how.function { text.strip_prefix('(').and_then(|t| t.strip_suffix(')')).unwrap_or(&text) } else { &text };
        let sink = if how.function { "Function" } else { "eval" };
        let given = rt.string(source).ok();
        if given.and_then(|given| trusted_text(cx, rt, given, Trusted::Script, sink).ok()).as_deref() != Some(source) {
            return Some(UNTRUSTED.to_string());
        }
    }
    let mark = rsm_webapi_core::csp::mark(cx);
    let directive = check_eval(cx, || rt.value_to_string(code).unwrap_or_default());
    rsm_webapi_core::csp::locate(cx, rt, mark);
    let directive = directive?;
    Some(format!("{REFUSED}{directive}\".\n"))
}
