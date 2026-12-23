//! HostEnsureCanCompileStrings: `eval`, `Function` y sus parientes segun `script-src` (o
//! `default-src`) de cada politica, como Chrome: sin 'unsafe-eval' avisan y, si la politica
//! bloquea, lanzan `EvalError`.

use rsm_js::{Runtime, Value};
use rsm_webapi_core::csp::check_eval;
use rsm_webapi_core::cx::Cx;
use std::rc::{Rc, Weak};

/// El de Chrome, con su comilla suelta al final; detras va la directiva.
const REFUSED: &str =
    "Evaluating a string as JavaScript violates the following Content Security Policy directive because 'unsafe-eval' is not an allowed source of script: ";

/// Pone el guardian del realm activo, que es el de la ventana (o el worker) de `cx`.
pub(crate) fn install(cx: &Rc<Cx>, rt: &mut Runtime) {
    let weak: Weak<Cx> = Rc::downgrade(cx);
    rt.set_compile_guard(Rc::new(move |rt, code| match weak.upgrade() {
        Some(cx) => refusal(&cx, rt, code),
        // Sin su ventana no se sabe que politicas tenia: ante la duda, se bloquea.
        None => Some(REFUSED.to_string()),
    }));
}

/// El mensaje del `EvalError` si alguna politica niega compilar `code`.
fn refusal(cx: &Cx, rt: &mut Runtime, code: Value) -> Option<String> {
    let directive = check_eval(cx, || rt.value_to_string(code).unwrap_or_default())?;
    Some(format!("{REFUSED}{directive}\".\n"))
}
