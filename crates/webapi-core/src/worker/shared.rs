//! `SharedWorker`: el objeto en la ventana y la conexion en el hilo.
//!
//! El navegador guarda los workers compartidos y aloja cada uno en una pagina oculta. Aqui cada
//! `new SharedWorker` crea un canal: un extremo se queda en el documento (`port`) y el navegador
//! lleva el otro a esa pagina, que se lo pasa a su hilo con `connect`. Desde ahi es un puerto
//! como cualquier otro entre ventanas.

use super::*;
use crate::eventloop::PortData;
use crate::host::SharedWorkerRequest;

/// Como los topes del navegador: pasarlos en su mensaje cerraria el renderer.
const MAX_URL: usize = 2 << 20;
const MAX_NAME: usize = 64 << 10;

fn new_port(cx: &Cx, rt: &mut Runtime, id: u64, peer: u64) -> Res<Value> {
    let class = cx.c().get("MessagePort");
    let data = PortData { started: false, closed: false, queue: Vec::new(), remote: Some(peer), id };
    let port = cx.new_obj(rt, class, ObjData::Port(Box::new(data)))?;
    let root = rt.root(port);
    cx.wk.ports.borrow_mut().insert(id, root);
    Ok(port)
}

/// El nombre, o las opciones.
fn options(cx: &Cx, rt: &mut Runtime, o: Value) -> Res<(bool, String, String)> {
    if o.is_object() || o.is_undefined() || o == Value::NULL {
        return parse_options(cx, rt, o, "SharedWorker");
    }
    Ok((false, rt.value_to_string(o).map_err(|e| cx.jerr(e))?, "same-origin".into()))
}

pub(super) fn ctor(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    need(cx, rt, call, 1, "SharedWorker")?;
    let spec = crate::csp::trusted_text(cx, rt, call.arg(0), crate::csp::Trusted::ScriptUrl, "SharedWorker constructor")?;
    let (module, name, credentials) = options(cx, rt, call.arg(1))?;
    let Some(url) = crate::page::resolve(cx, &spec) else {
        return Err(dom_err(cx, rt, "SyntaxError", &format!("Failed to construct 'SharedWorker': The URL '{spec}' is invalid.")));
    };
    let origin = cx.page.borrow().origin();
    if origin.is_opaque() {
        return Err(dom_err(cx, rt, "SecurityError", "Failed to construct 'SharedWorker': Access to shared workers is denied to origin 'null'."));
    }
    // Un `blob:` es del origen de quien lo creo; uno `data:` vale en cualquiera (su worker tiene
    // origen opaco).
    if url.scheme() != "data" && !url.origin().same_origin(&origin) {
        let text = format!("Failed to construct 'SharedWorker': Script at '{}' cannot be accessed from origin '{}'.", url.as_str(), origin.serialize());
        return Err(dom_err(cx, rt, "SecurityError", &text));
    }
    let doc = crate::page::policy_url(cx);
    let mark = crate::csp::mark(cx);
    let allowed = crate::csp::check(cx, "worker-src", url.as_str(), |p| p.allows_worker(&url, &doc));
    crate::csp::locate(cx, rt, mark);
    if !allowed {
        let text =
            format!("Failed to construct 'SharedWorker': Access to the script at '{}' is denied by the document's Content Security Policy.", url.as_str());
        return Err(dom_err(cx, rt, "SecurityError", &text));
    }
    // Los `blob:` viven en la ventana: sus bytes van con la peticion, leidos ahora (despues se
    // puede revocar). Revocado, o de otra familia de ventanas, va sin ellos: el navegador solo
    // lo conecta a un worker vivo.
    let source = match url.scheme() {
        "blob" => crate::net::local_response(cx, rt, &url)?.map(|(bytes, _)| bytes),
        _ => None,
    };
    let class = cx.c().get("SharedWorker");
    let obj = cx.new_obj_for(rt, call, class, ObjData::Plain)?;
    let (port, peer) = (new_port_id(cx), new_port_id(cx));
    let end = new_port(cx, rt, peer, port)?;
    cx.slot_set(rt, obj, "port", end)?;
    cx.wk.outside.borrow_mut().insert(port);
    let id = cx.wk.next_client.get().wrapping_add(1);
    cx.wk.next_client.set(id);
    let root = rt.root(obj);
    cx.wk.clients.borrow_mut().insert(id, root);
    let why = if source.as_ref().is_some_and(|s| s.len() > crate::limits::MAX_WORKER_SOURCE) {
        "The SharedWorker script is too large."
    } else if url.as_str().len() > MAX_URL || name.len() > MAX_NAME {
        "The SharedWorker URL or name is too long."
    } else {
        let csp_src = crate::csp::source_lists(cx, &["worker-src", "child-src", "script-src", "default-src"]);
        let request = SharedWorkerRequest { id, url: url.as_str().to_string(), name, module, credentials, port, peer, csp_src, source };
        if cx.host().shared_worker(request) {
            return Ok(obj);
        }
        "Shared workers are not available in this context."
    };
    error(cx, id, why);
    Ok(obj)
}

/// El objeto `id` no se conecta: `why` a la consola y `error` en una tarea.
pub(super) fn error(cx: &Cx, id: u32, why: &str) {
    let Some(obj) = cx.wk.clients.borrow_mut().remove(&id) else { return };
    cx.console(ConsoleLevel::Error, why);
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let o = obj.get(rt);
            crate::events::fire_at(cx, rt, o, "error", false, false)?;
            Ok(())
        }),
    );
}

/// En el hilo: otro documento se conecta por el puerto `id` (su par, `peer`).
#[doc(hidden)] // interno de rsm-webapi
pub fn fire_connect(cx: &Cx, rt: &mut Runtime, id: u64, peer: u64) -> Res<()> {
    let port = new_port(cx, rt, id, peer)?;
    let data = sv(rt, "")?;
    let global = rt.global_object();
    crate::eventloop::deliver_event_ports(cx, rt, global, ("connect", data), "", port, &[port])
}
