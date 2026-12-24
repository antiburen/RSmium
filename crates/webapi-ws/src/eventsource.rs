//! La instalacion de `EventSource`, que esta escrito en `eventsource.js` sobre `fetch`: las
//! funciones que el guion toma del global al arrancar y el guion mismo. Sus eventos son de
//! confianza: solo llegan a un objeto creado por `new EventSource`, con el origen que aqui se lee
//! de la respuesta.

use rsm_js::{Runtime, Value};
use rsm_webapi_core::bind::{arg_str, call, sv};
use rsm_webapi_core::cx::{Cx, Res, UNDEF};
use rsm_webapi_core::events;
use rsm_webapi_core::net::CSP_FETCH_ERROR;
use std::rc::Rc;

/// Ranura de un `EventSource`, y la del origen de sus mensajes.
const SOURCE: &str = "eventSource";
const ORIGIN: &str = "eventSourceOrigin";

fn is_source(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<bool> {
    if !v.is_object() {
        return Ok(false);
    }
    let mark = cx.slot_get(rt, v, SOURCE)?;
    Ok(rt.to_boolean(mark))
}

#[doc(hidden)] // interno de rsm-webapi
pub fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    // `EventSource` crea sus eventos de confianza con estas funciones, que el propio guion retira
    // del global al arrancar. El objeto que da `new EventSource` se apunta aqui...
    let c1 = cx.clone();
    rt.register_function("__rsm_source", 1, move |rt, args| {
        c1.slot_set(rt, args.arg(0), SOURCE, Value::TRUE)?;
        UNDEF
    });
    // ...el origen de sus mensajes es el de la URL de la respuesta, leido con el captador de antes
    // de que corra la pagina. Falso si no viene de la red (una `Response` hecha por un guion, que
    // la pagina puede colar en la promesa de `fetch` con `Object.prototype.then`).
    let getter = rt.eval_internal("Object.getOwnPropertyDescriptor(Response.prototype, 'url').get", "rsm:eventsource").map_err(|e| cx.jerr(e))?;
    cx.set_misc(rt, "responseUrl", getter);
    let c2 = cx.clone();
    rt.register_function("__rsm_open", 2, move |rt, args| {
        let (cx, source) = (&*c2, args.arg(0));
        if !is_source(cx, rt, source)? {
            return Ok(Value::FALSE);
        }
        let getter = cx.misc(rt, "responseUrl");
        let url = call(cx, rt, getter, args.arg(1), &[])?;
        let url = rt.value_to_string(url).map_err(|e| cx.jerr(e))?;
        let Some(url) = rsm_webapi_core::page::resolve(cx, &url).filter(|_| !url.is_empty()) else { return Ok(Value::FALSE) };
        let origin = sv(rt, &url.origin().serialize())?;
        cx.slot_set(rt, source, ORIGIN, origin)?;
        Ok(Value::TRUE)
    });
    // ...y despacha en el: (objeto, "event" | "message", tipo, datos, ultimo identificador).
    let c6 = cx.clone();
    rt.register_function("__rsm_fire", 5, move |rt, args| {
        let (cx, source) = (&*c6, args.arg(0));
        let kind = arg_str(cx, rt, args, 1)?;
        let ty = arg_str(cx, rt, args, 2)?;
        if !is_source(cx, rt, source)? {
            return UNDEF;
        }
        if kind == "message" {
            let origin = cx.slot_get(rt, source, ORIGIN)?;
            if origin.is_string() {
                let origin = rt.value_to_string(origin).map_err(|e| cx.jerr(e))?;
                let last = arg_str(cx, rt, args, 4)?;
                crate::websocket::fire_message(cx, rt, source, &ty, args.arg(3), &origin, &last)?;
            }
        } else {
            events::fire_at(cx, rt, source, &ty, false, false)?;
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
