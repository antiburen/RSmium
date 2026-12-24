//! `DataTransfer` y los eventos del portapapeles: `datatransfer.js` y lo que el anfitrion usa de
//! el (crear el objeto, sellarlo y leerlo).

use rsm_js::{Runtime, Value};
use rsm_webapi_core::cx::{Cx, Res};
use std::rc::Rc;

#[doc(hidden)] // interno de rsm-webapi
pub fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let setup = rt.eval_internal(include_str!("datatransfer.js"), "rsm:datatransfer").map_err(|e| cx.jerr(e))?;
    let [later, ran] = rsm_webapi_core::deferred::helpers(cx, rt);
    // `files` es un `FileList` de verdad: se puede poner en un `<input type=file>`.
    let c = cx.clone();
    let file_list = rt.new_function("fileList", 1, move |rt, call| {
        let length = rt.get_property(call.arg(0), "length").map_err(|e| e.value)?;
        let length = rsm_webapi_core::bind::to_u32(&c, rt, length)?;
        let mut files = Vec::new();
        for i in 0..length {
            files.push(rt.get_index(call.arg(0), i).map_err(|e| e.value)?);
        }
        rsm_webapi_core::files::list_of_objects(&c, rt, &files)
    });
    let natives = [later, ran, file_list];
    let clip = rt.call_raw(setup, Value::UNDEFINED, &natives)?;
    for (name, key) in [("make", "clipMake"), ("seal", "clipSeal"), ("read", "clipRead"), ("is", "clipIs")] {
        let v = rt.get_property(clip, name).map_err(|e| cx.jerr(e))?;
        cx.set_misc(rt, key, v);
    }
    Ok(())
}
