//! `DataTransfer` y los eventos del portapapeles: `datatransfer.js` y lo que el anfitrion usa de
//! el (crear el objeto, sellarlo y leerlo).

use rsm_js::{Runtime, Value};
use rsm_webapi_core::cx::{Cx, Res};
use std::rc::Rc;

#[doc(hidden)] // interno de rsm-webapi
pub fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let setup = rt.eval_internal(include_str!("datatransfer.js"), "rsm:datatransfer").map_err(|e| cx.jerr(e))?;
    let natives = rsm_webapi_core::deferred::helpers(cx, rt);
    let clip = rt.call_raw(setup, Value::UNDEFINED, &natives)?;
    for (name, key) in [("make", "clipMake"), ("seal", "clipSeal"), ("read", "clipRead"), ("is", "clipIs")] {
        let v = rt.get_property(clip, name).map_err(|e| cx.jerr(e))?;
        cx.set_misc(rt, key, v);
    }
    Ok(())
}
