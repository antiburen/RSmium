//! `document.open()`, `write()` y `close()` sobre el documento en blanco de un marco (HTML, "document
//! open steps"): se vacia y un parser creado por script escribe en el. Los scripts escritos corren
//! en la ventana del marco; los externos los pide quien lo contiene (ver `blank.rs`). Al cerrar,
//! `DOMContentLoaded` y `load` en el marco y `load` en su elemento.
//!
//! No soportado: los demas documentos (`write` se ignora una vez cargados); un `on...` puesto antes
//! de abrir deja de dispararse pero se sigue leyendo; el marco no se pinta.

use rsm_dom::{Document, NodeId};
use rsm_js::{Runtime, Value};
use rsm_webapi_core::blank::{in_realm, is_blank_frame, is_retired, up};
use rsm_webapi_core::cx::{Cx, DocSlot, Res};
use rsm_webapi_core::events::{self, Tgt};
use rsm_webapi_core::frames::hosts_frame;
use rsm_webapi_core::{eventloop, scripts};

/// Abre el documento para escribir en el. `false` si este documento no lo admite.
#[doc(hidden)] // para rsm-webapi
pub fn open(cx: &Cx, rt: &mut Runtime) -> Res<bool> {
    if !is_blank_frame(cx) || is_retired(cx) {
        return Ok(false);
    }
    if matches!(&*cx.doc.borrow(), DocSlot::Parsing(p) if !p.is_done()) {
        return Ok(true);
    }
    events::erase_listeners(cx);
    rsm_webapi_core::domcore::clear_document(cx, rt)?;
    cx.page.borrow_mut().frame.loaded.clear();
    // La URL pasa a ser la de quien escribe, que aqui es quien contiene el marco.
    let url = up(cx).map(|(p, _)| p.page.borrow().url.clone());
    {
        let mut page = cx.page.borrow_mut();
        if let Some(u) = url {
            page.url = u;
        }
        page.ready_state = "loading";
        page.scripts.parsing = true;
        page.scripts.dcl_fired = false;
        page.scripts.no_frame_load = false;
    }
    let mut slot = cx.doc.borrow_mut();
    let doc = match std::mem::replace(&mut *slot, DocSlot::Owned(Box::new(Document::new()))) {
        DocSlot::Owned(d) => *d,
        DocSlot::Parsing(p) => p.into_document(),
    };
    let options = rsm_html::ParserOptions { scripting: true, ..Default::default() };
    *slot = DocSlot::Parsing(Box::new(rsm_html::Parser::script_created(doc, options)));
    Ok(true)
}

/// `document.close()`.
#[doc(hidden)] // para rsm-webapi
pub fn close(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    match &mut *cx.doc.borrow_mut() {
        DocSlot::Parsing(p) if !p.is_done() => p.close_written(),
        _ => return Ok(()),
    }
    scripts::pump_written(cx, rt)?;
    finish_when_done(cx);
    Ok(())
}

/// Llego un script externo de un documento escrito (o de uno en blanco): ejecuta lo que ya este
/// listo y sigue con lo escrito detras.
#[doc(hidden)] // para rsm-webapi
pub fn resume(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    if scripts::blocking_ready(cx) {
        scripts::run_blocking(cx, rt)?;
        if scripts::has_blocking(cx) {
            return Ok(());
        }
        if let DocSlot::Parsing(p) = &mut *cx.doc.borrow_mut() {
            while p.insertion_depth() > 1 {
                p.script_finished();
            }
        }
        scripts::pump_written(cx, rt)?;
        finish_when_done(cx);
    }
    Ok(())
}

fn done(cx: &Cx) -> bool {
    matches!(&*cx.doc.borrow(), DocSlot::Parsing(p) if p.is_done()) && !scripts::has_blocking(cx)
}

/// El fin del documento llega en una tarea, como en los demas navegadores.
fn finish_when_done(cx: &Cx) {
    if done(cx) {
        eventloop::queue_task(cx, Box::new(finish));
    }
}

fn finish(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    // Si entretanto se volvio a abrir, este fin ya no es el suyo.
    if !done(cx) || is_retired(cx) {
        return Ok(());
    }
    {
        let mut slot = cx.doc.borrow_mut();
        if let DocSlot::Parsing(p) = std::mem::replace(&mut *slot, DocSlot::Owned(Box::new(Document::new()))) {
            *slot = DocSlot::Owned(Box::new(p.into_document()));
        }
    }
    let element_load = {
        let mut page = cx.page.borrow_mut();
        page.scripts.parsing = false;
        !std::mem::take(&mut page.scripts.no_frame_load)
    };
    ready_state(cx, rt, "interactive")?;
    scripts::try_finish_defer(cx, rt)?;
    ready_state(cx, rt, "complete")?;
    // `load` se despacha en la ventana con el documento como objetivo.
    let g = rt.global_object();
    let root = cx.doc().root();
    let document: Value = cx.wrap(rt, root)?;
    let (ev, d) = events::new_event(cx, rt, "Event", "load", false, false)?;
    events::with_event(cx, d, |e| e.trusted = true);
    cx.slot_set(rt, ev, "target", document)?;
    events::dispatch(cx, rt, Tgt::Window, g, ev, d)?;
    if element_load
        && let Some((parent, n)) = up(cx)
        && let Some(realm) = parent.realm.get()
    {
        in_realm(rt, realm, |rt| eventloop::queue_fire(&parent, rt, Tgt::Node(n), "load", false, false))?;
    }
    Ok(())
}

fn ready_state(cx: &Cx, rt: &mut Runtime, s: &'static str) -> Res<()> {
    cx.page.borrow_mut().ready_state = s;
    let root = cx.doc().root();
    events::fire(cx, rt, Tgt::Node(root), "readystatechange", false, false, true)?;
    Ok(())
}

/// El `load` de un marco de un documento en blanco, que no tiene quien lo cargue (no hay motor
/// detras): llega igual, en una tarea, para que quien lo espera no se quede parado. `None`: los que
/// escribio `document.write`, que no pasan por los pasos de insercion.
#[doc(hidden)] // para rsm-webapi
pub fn inner_frame(cx: &Cx, rt: &mut Runtime, el: Option<NodeId>) -> Res<()> {
    if !is_blank_frame(cx) || is_retired(cx) {
        return Ok(());
    }
    let frames: Vec<NodeId> = {
        let d = cx.doc();
        let page = cx.page.borrow();
        let frame = |n: &NodeId| d.element(*n).is_some_and(hosts_frame);
        match el {
            Some(n) => Some(n).filter(frame).into_iter().collect(),
            None => d.descendants(d.root()).filter(|n| frame(n) && !page.frame.loaded.contains(n)).collect(),
        }
    };
    for n in frames {
        cx.page.borrow_mut().frame.loaded.insert(n);
        let w = cx.wrap(rt, n)?;
        let element = rt.root(w);
        eventloop::queue_task(
            cx,
            Box::new(move |cx, rt| {
                let w = element.get(rt);
                if let Some(n) = cx.node_of(rt, w).filter(|&n| cx.doc().is_connected(n)) {
                    events::fire(cx, rt, Tgt::Node(n), "load", false, false, true)?;
                }
                Ok(())
            }),
        );
    }
    Ok(())
}
