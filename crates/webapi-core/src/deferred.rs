//! Guiones internos cuyo cuerpo no corre hasta que la pagina usa algo suyo: una ventana vacia no
//! paga sus clases. Toman lo de fabrica al instalarse, antes de la pagina, y lo que dejan para
//! despues no pasa por nada que ella pueda cambiar.

use crate::bind::to_str;
use crate::cx::Cx;
use rsm_js::{Runtime, Value};
use std::rc::Rc;

/// Lo que recibe un guion: `later(objeto, nombre, dar)` publica `nombre` como una propiedad de
/// datos corriente (escribible, configurable y sin enumerar) cuyo valor da `dar()` la primera vez
/// que se lee; `ran(guion, clases)` anota que su cuerpo corrio y da la forma de WebIDL a
/// `clases`, que aun no estaban cuando se repaso la ventana.
#[doc(hidden)] // interno de rsm-webapi
pub fn helpers(cx: &Rc<Cx>, rt: &mut Runtime) -> [Value; 2] {
    let later = rt.new_function("later", 3, |rt, call| {
        let name = rt.value_to_string(call.arg(1)).map_err(|e| e.value)?;
        rt.define_lazy_function(call.arg(0), &name, false, call.arg(2)).map_err(|e| e.value)?;
        Ok(Value::UNDEFINED)
    });
    let c = cx.clone();
    let ran = rt.new_function("ran", 2, move |rt, call| {
        let name = to_str(&c, rt, call.arg(0))?;
        c.s.borrow_mut().ran.push(name);
        if call.arg(1).is_object() {
            (crate::areas::areas().idl_apply)(&c, rt, call.arg(1))?;
        }
        Ok(Value::UNDEFINED)
    });
    [later, ran]
}

/// Los guiones cuyo cuerpo ha corrido en esta ventana (para las pruebas).
#[doc(hidden)] // interno de rsm-webapi
pub fn ran(cx: &Cx) -> Vec<String> {
    cx.s.borrow().ran.clone()
}
