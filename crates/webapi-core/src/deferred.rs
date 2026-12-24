//! Guiones internos cuyo cuerpo no corre hasta que la pagina usa algo suyo: una ventana vacia no
//! paga sus clases. Toman lo de fabrica al instalarse, antes de la pagina, y lo que dejan para
//! despues no pasa por nada que ella pueda cambiar.

use crate::bind::to_str;
use crate::cx::Cx;
use rsm_js::{ClassId, Runtime, Value};
use std::rc::Rc;

/// Lo que recibe un guion interno para completar clases del anfitrion sin construirlas:
/// `[classOf, member, constants, capture]`.
///
/// - `classOf(nombre)`: el constructor de la clase, que se construye si hace falta. No mira el
///   global, asi que da el de siempre aunque la pagina haya cambiado el nombre.
/// - `member(clase, nombre, esMetodo, a, b)`: al construirse la clase, pone en su prototipo el
///   metodo `a`, o el accesor con `a` de `get` y `b` de `set`.
/// - `constants(clase, objeto)`: sus propiedades son constantes del constructor y del prototipo.
/// - `capture(clase, metodo, donde, nombre)`: al construirse, antes de que la pagina pueda verla,
///   deja en `donde.nombre` ese metodo de su prototipo.
#[doc(hidden)] // interno de rsm-webapi
pub fn completers(cx: &Rc<Cx>, rt: &mut Runtime) -> [Value; 4] {
    fn class(cx: &Cx, rt: &mut Runtime, name: Value) -> Result<Option<ClassId>, Value> {
        let name = to_str(cx, rt, name)?;
        Ok(cx.c().by_name.get(name.as_str()).copied())
    }
    let c = cx.clone();
    let class_of = rt.new_function("classOf", 1, move |rt, call| Ok(class(&c, rt, call.arg(0))?.map_or(Value::UNDEFINED, |id| rt.class_constructor(id))));
    let c = cx.clone();
    let member = rt.new_function("member", 5, move |rt, call| {
        let Some(id) = class(&c, rt, call.arg(0))? else { return Ok(Value::UNDEFINED) };
        let name = to_str(&c, rt, call.arg(1))?;
        let method = call.arg(2) == Value::TRUE;
        let (a, b) = (rt.root(call.arg(3)), rt.root(call.arg(4)));
        rt.when_built(id, move |rt, _, proto| {
            let (a, b) = (a.get(rt), b.get(rt));
            // En un prototipo recien hecho no puede fallar.
            let _ = if method { rt.define_property(proto, &name, a, true) } else { rt.define_accessor(proto, &name, a, b) };
        });
        Ok(Value::UNDEFINED)
    });
    let c = cx.clone();
    let constants = rt.new_function("constants", 2, move |rt, call| {
        let Some(id) = class(&c, rt, call.arg(0))? else { return Ok(Value::UNDEFINED) };
        let values = call.arg(1);
        let mut list = Vec::new();
        for name in rt.own_property_names(values).map_err(|e| e.value)? {
            let v = rt.get_property(values, &name).map_err(|e| e.value)?;
            list.push((name, v.as_number().unwrap_or_default()));
        }
        rt.when_built(id, move |rt, ctor, proto| {
            for (name, v) in list {
                for o in [ctor, proto] {
                    let _ = rt.define_constant(o, &name, Value::number(v));
                }
            }
        });
        Ok(Value::UNDEFINED)
    });
    let c = cx.clone();
    let capture = rt.new_function("capture", 4, move |rt, call| {
        let Some(id) = class(&c, rt, call.arg(0))? else { return Ok(Value::UNDEFINED) };
        let method = to_str(&c, rt, call.arg(1))?;
        let into = rt.root(call.arg(2));
        let key = to_str(&c, rt, call.arg(3))?;
        rt.when_built(id, move |rt, _, proto| {
            if let Some(f) = rt.own_data_property(proto, &method) {
                let into = into.get(rt);
                let _ = rt.define_property(into, &key, f, false);
            }
        });
        Ok(Value::UNDEFINED)
    });
    [class_of, member, constants, capture]
}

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
