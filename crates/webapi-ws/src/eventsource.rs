//! La instalacion de `EventSource`, que esta escrito en `eventsource.js` sobre `fetch`: las tres
//! funciones que el guion toma del global al arrancar y el guion mismo.

use rsm_js::{Runtime, Value};
use rsm_webapi_core::bind::{arg_str, sv};
use rsm_webapi_core::cx::{Cx, Res, UNDEF};
use rsm_webapi_core::events;
use rsm_webapi_core::net::CSP_FETCH_ERROR;
use std::rc::Rc;

#[doc(hidden)] // interno de rsm-webapi
pub fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    // `EventSource` crea sus eventos de confianza con esta funcion, que el propio guion retira
    // del global al arrancar.
    let c2 = cx.clone();
    rt.register_function("__rsm_fire", 6, move |rt, call| {
        let (cx, target) = (&*c2, call.arg(0));
        let kind = arg_str(cx, rt, call, 1)?;
        let ty = arg_str(cx, rt, call, 2)?;
        if !events::own_object(cx, rt, target) {
            return UNDEF;
        }
        if kind == "message" {
            let (origin, last) = (arg_str(cx, rt, call, 4)?, arg_str(cx, rt, call, 5)?);
            crate::websocket::fire_message(cx, rt, target, &ty, call.arg(3), &origin, &last)?;
        } else {
            events::fire_at(cx, rt, target, &ty, false, false)?;
        }
        UNDEF
    });
    // Y resuelve su URL con la codificacion del documento ("encoding-parse a URL"), como pide HTML.
    let c3 = cx.clone();
    rt.register_function("__rsm_resolve", 1, move |rt, call| {
        let cx = &*c3;
        let s = arg_str(cx, rt, call, 0)?;
        match rsm_webapi_core::page::resolve(cx, &s) {
            Some(u) => sv(rt, u.as_str()),
            None => Ok(Value::NULL),
        }
    });
    // Cuantas peticiones se han abandonado con `window.stop()`: la conexion que cae asi no se
    // restablece.
    let c5 = cx.clone();
    rt.register_function("__rsm_stops", 0, move |_, _| Ok(Value::number(f64::from(c5.page.borrow().net.stops))));
    // Lee su cuerpo con un lector de dentro de los flujos (ver `hostReader`).
    let c4 = cx.clone();
    rt.register_function("__rsm_reader", 1, move |rt, call| rsm_webapi_core::data::stream_hook(&c4, rt, "hostReader", &[call.arg(0)]));
    let setup = rt.eval_internal(include_str!("eventsource.js"), "rsm:eventsource").map_err(|e| cx.jerr(e))?;
    let [later, ran] = rsm_webapi_core::deferred::helpers(cx, rt);
    let args = [later, ran, sv(rt, CSP_FETCH_ERROR)?];
    rt.call_raw(setup, Value::UNDEFINED, &args)?;
    Ok(())
}
