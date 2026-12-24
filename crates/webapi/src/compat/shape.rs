//! La forma que Chrome da a lo que ya existe: `console` como objeto con sus metodos propios (y
//! `context` y `createTask`), `@@iterator` en las colecciones que les faltaba, `@@unscopables`
//! (lo que un manejador en atributo no toma del elemento) y lo que solo hay en contexto seguro.

use rsm_js::{Runtime, Value};
use rsm_webapi_core::bind::call;
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::page::secure_context;
use std::rc::Rc;

pub(super) fn install(cx: &Rc<Cx>, rt: &mut Runtime, worker: bool) -> Res<()> {
    let f = rt.eval_internal(include_str!("shape.js"), "rsm:shape").map_err(|e| cx.jerr(e))?;
    let keep = rt.root(f);
    let secure = secure_context(cx);
    call(cx, rt, f, Value::UNDEFINED, &[flag(!worker), flag(secure)])?;
    drop(keep);
    Ok(())
}

fn flag(on: bool) -> Value {
    if on { Value::TRUE } else { Value::FALSE }
}
