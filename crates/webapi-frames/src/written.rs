//! `document.open()`, `write()` y `close()` sobre el documento ya analizado de una ventana, sea la
//! de la pagina o el documento en blanco de un marco (HTML, "document open steps"): se borran los
//! oyentes, se vacia y un parser creado por script escribe en el. Los scripts escritos corren en la
//! ventana; los externos se piden como los demas (ver `blank.rs` para los marcos). `close()` da en
//! el acto `DOMContentLoaded`, `load` y `pageshow`, como Chrome.
//!
//! No soportado: con el analisis de red en marcha y fuera de sus scripts, `open` no hace nada
//! (Chrome lo aborta); un marco con documento propio no vuelve a dar `load` en su elemento; el
//! documento en blanco de un marco no se pinta.

use rsm_dom::{Document, NodeId};
use rsm_html::Notification;
use rsm_js::{Runtime, Value};
use rsm_webapi_core::blank::{in_realm, is_blank_frame, is_retired, up};
use rsm_webapi_core::cx::{Cx, DocSlot, Res};
use rsm_webapi_core::events::{self, Tgt};
use rsm_webapi_core::frames::hosts_frame;
use rsm_webapi_core::{agent, eventloop, scripts};
use std::rc::Rc;

/// Abre el documento para escribir en el. `false` si este documento no lo admite: su ventana ya no
/// esta activa o se esta yendo (`beforeunload`, `pagehide`, `unload`).
#[doc(hidden)] // para rsm-webapi
pub fn open(cx: &Cx, rt: &mut Runtime) -> Res<bool> {
    if is_retired(cx) || cx.page.borrow().leaving.is_some() {
        return Ok(false);
    }
    if matches!(&*cx.doc.borrow(), DocSlot::Parsing(p) if !p.is_done()) {
        // El analisis de red, o un script de lo escrito en marcha: no hace nada. Fuera de ellos,
        // abrir lo ya abierto vuelve a empezar.
        let s = &cx.page.borrow().scripts;
        if !s.reopened || s.write_depth > 0 {
            return Ok(true);
        }
    }
    events::erase_listeners(cx, rt)?;
    rsm_webapi_core::domcore::clear_document(cx, rt)?;
    cx.page.borrow_mut().frame.loaded.clear();
    // La URL pasa a ser la del documento que lo abre, sin fragmento si es otro. La CSP y el
    // `sandbox` siguen siendo los de este.
    let url = caller(cx, rt).map(|p| {
        let mut u = p.page.borrow().url.clone();
        u.set_fragment(None);
        u
    });
    let srcdoc = {
        let mut page = cx.page.borrow_mut();
        let srcdoc = page.url.as_str() == "about:srcdoc";
        if let Some(u) = url {
            page.url = u;
        }
        page.ready_state = "loading";
        page.scripts.parsing = true;
        page.scripts.reopened = true;
        page.scripts.dcl_fired = false;
        page.scripts.no_frame_load = false;
        page.scripts.blocking = None;
        srcdoc
    };
    let mut slot = cx.doc.borrow_mut();
    let mut doc = match std::mem::replace(&mut *slot, DocSlot::Owned(Box::new(Document::new()))) {
        DocSlot::Owned(d) => *d,
        DocSlot::Parsing(p) => p.into_document(),
    };
    // El modo lo decide de nuevo lo que se escriba.
    doc.quirks_mode = rsm_dom::QuirksMode::NoQuirks;
    let options = rsm_html::ParserOptions { scripting: true, iframe_srcdoc: srcdoc, ..Default::default() };
    *slot = DocSlot::Parsing(Box::new(rsm_html::Parser::script_created(doc, options)));
    Ok(true)
}

/// El documento de quien llama, si es otro: uno que contiene a este o cualquiera del agente.
fn caller(cx: &Cx, rt: &Runtime) -> Option<Rc<Cx>> {
    let r = rt.caller_realm();
    if Some(r) == cx.realm.get() {
        return None;
    }
    let mut root = cx.self_rc();
    while let Some((p, _)) = up(&root) {
        if p.realm.get() == Some(r) {
            return Some(p);
        }
        root = p;
    }
    agent::of(&root)?.0.window(r).map(|x| x.1)
}

/// `document.close()`: solo cierra lo que abrio [`open`].
#[doc(hidden)] // para rsm-webapi
pub fn close(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    if !cx.page.borrow().scripts.reopened {
        return Ok(());
    }
    match &mut *cx.doc.borrow_mut() {
        DocSlot::Parsing(p) if !p.is_done() => p.close_written(),
        _ => return Ok(()),
    }
    pump(cx, rt)?;
    if done(cx) {
        // Desde un script de lo escrito el fin espera a que el parser vuelva; si no, es en el acto.
        if cx.page.borrow().scripts.write_depth > 0 {
            eventloop::queue_task(cx, Box::new(finish));
        } else {
            finish(cx, rt)?;
        }
    }
    Ok(())
}

/// Cuenta al anfitrion lo que escribio un documento abierto por script (lo del analisis de red lo
/// recoge el motor).
#[doc(hidden)] // para rsm-webapi
pub fn nodes(cx: &Cx, notes: Vec<Notification>) {
    let mut metas = Vec::new();
    cx.with_host(|h, d| {
        for note in notes {
            match note {
                Notification::ElementInserted(n) => {
                    if d.element(n).is_some_and(|e| e.is_html("meta")) {
                        metas.push(n);
                    }
                    h.node_inserted(d, n);
                }
                Notification::ElementClosed(n) => h.text_changed(d, n),
            }
        }
        // El texto anadido a lo que sigue abierto no avisa: esta todo en la rama del final.
        let mut n = d.root();
        while let Some(c) = d.get(n).and_then(|x| x.last_child()) {
            if d.element(n).is_some() {
                h.text_changed(d, n);
            }
            n = c;
        }
    });
    // Antes de que corra el script que siga.
    for n in metas {
        rsm_webapi_core::insertion::meta_policy(cx, n);
    }
}

/// [`scripts::pump_written`] contando que hay un script de lo escrito en marcha.
fn pump(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    cx.page.borrow_mut().scripts.write_depth += 1;
    let r = scripts::pump_written(cx, rt);
    cx.page.borrow_mut().scripts.write_depth -= 1;
    r
}

/// Llego un script externo de un documento escrito (o de uno en blanco): ejecuta lo que ya este
/// listo y sigue con lo escrito detras.
#[doc(hidden)] // para rsm-webapi
pub fn resume(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    // El bloqueante de un analisis de red lo ejecuta el motor.
    if cx.page.borrow().scripts.reopened && scripts::blocking_ready(cx) {
        scripts::run_blocking(cx, rt)?;
        if scripts::has_blocking(cx) {
            return Ok(());
        }
        if let DocSlot::Parsing(p) = &mut *cx.doc.borrow_mut() {
            while p.insertion_depth() > 1 {
                p.script_finished();
            }
        }
        pump(cx, rt)?;
        if done(cx) {
            finish(cx, rt)?;
        }
    }
    Ok(())
}

fn done(cx: &Cx) -> bool {
    matches!(&*cx.doc.borrow(), DocSlot::Parsing(p) if p.is_done()) && !scripts::has_blocking(cx)
}

fn finish(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    // Si entretanto se volvio a abrir, este fin ya no es el suyo.
    if !done(cx) || is_retired(cx) {
        return Ok(());
    }
    {
        let mut slot = cx.doc.borrow_mut();
        if let DocSlot::Parsing(_) = &*slot
            && let DocSlot::Parsing(p) = std::mem::replace(&mut *slot, DocSlot::Owned(Box::new(Document::new())))
        {
            *slot = DocSlot::Owned(Box::new(p.into_document()));
        }
    }
    let element_load = {
        let mut page = cx.page.borrow_mut();
        page.scripts.parsing = false;
        page.scripts.reopened = false;
        !std::mem::take(&mut page.scripts.no_frame_load)
    };
    ready_state(cx, rt, "interactive")?;
    scripts::try_finish_defer(cx, rt)?;
    // Un manejador puede haberlo abierto otra vez: el resto ya no es de este documento.
    if cx.page.borrow().scripts.reopened {
        return Ok(());
    }
    ready_state(cx, rt, "complete")?;
    // `load` se despacha en la ventana con el documento como objetivo.
    let g = rt.global_object();
    let root = cx.doc().root();
    let document: Value = cx.wrap(rt, root)?;
    let (ev, d) = events::new_event(cx, rt, "Event", "load", false, false)?;
    events::with_event(cx, d, |e| e.trusted = true);
    events::set_event_target(cx, rt, ev, document);
    events::dispatch(cx, rt, Tgt::Window, g, ev, d)?;
    if element_load
        && let Some((parent, n)) = up(cx)
        && let Some(realm) = parent.realm.get()
    {
        in_realm(rt, realm, |rt| events::fire(&parent, rt, Tgt::Node(n), "load", false, false, true))?;
    }
    if cx.page.borrow().scripts.reopened {
        return Ok(());
    }
    let (ev, d) = events::new_event(cx, rt, "PageTransitionEvent", "pageshow", false, false)?;
    events::with_event(cx, d, |e| e.trusted = true);
    events::dispatch(cx, rt, Tgt::Window, g, ev, d)?;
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
