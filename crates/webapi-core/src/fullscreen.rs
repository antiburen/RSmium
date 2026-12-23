//! Fullscreen API: `requestFullscreen`, `exitFullscreen`, `fullscreenElement` y sus eventos, con
//! los nombres `webkit` que Chrome conserva. Los elementos a pantalla completa estan en la capa
//! superior, en el orden en que entraron; el ultimo es `fullscreenElement`.
//!
//! La ventana la tiene el navegador: la peticion va por el anfitrion y la pagina cambia cuando
//! llega su respuesta ([`reply`]), igual que la salida del ultimo elemento. El navegador puede
//! sacar al documento en cualquier momento. Los eventos se disparan en "actualizar el
//! renderizado", antes de los `requestAnimationFrame` ([`run_events`]).

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::element::{HTML_NS, MATHML_NS, SVG_NS, namespace_uri, this_element};
use crate::events::{self, Tgt};
use rsm_dom::{Document, NodeId};
use rsm_js::{CallInfo, HostResult, Rooted, Runtime, Value};

/// Peticiones y salidas que esperan a la vez, y eventos pendientes.
const MAX_WAITING: usize = 16;

/// Estado de pantalla completa del documento.
#[derive(Default)]
pub struct FullscreenState {
    /// Elementos a pantalla completa, en orden de entrada.
    stack: Vec<NodeId>,
    /// Peticiones que esperan al navegador: (numero, elemento, promesa).
    requests: Vec<(u32, NodeId, Option<Rooted>)>,
    /// Salidas del ultimo elemento que esperan al navegador: (numero, promesa).
    exits: Vec<(u32, Option<Rooted>)>,
    /// Eventos por disparar: (es de error, elemento).
    events: Vec<(bool, NodeId)>,
    /// Promesas que se cumplen en el siguiente fotograma, antes que los eventos: el tamano nuevo
    /// de la ventana llega despues de la respuesta.
    done: Vec<Rooted>,
    /// Se quito del documento el ultimo elemento: antes del evento salen tambien los demas.
    collapse: bool,
    next: u32,
}

impl FullscreenState {
    pub fn contains(&self, n: NodeId) -> bool {
        self.stack.contains(&n)
    }
    pub fn has_events(&self) -> bool {
        !self.events.is_empty() || !self.done.is_empty()
    }
    fn number(&mut self) -> u32 {
        self.next = self.next.wrapping_add(1).max(1);
        self.next
    }
}

fn is_frame_element(d: &Document, n: NodeId) -> bool {
    d.element(n).is_some_and(|e| ["iframe", "frame", "embed", "object"].iter().any(|t| e.is_html(t)))
}

/// El documento es el que se muestra (los creados por script no lo estan).
fn is_main(cx: &Cx, doc: NodeId) -> bool {
    doc == cx.doc().root()
}

fn enabled(cx: &Cx, doc: NodeId) -> bool {
    is_main(cx, doc) && cx.host().fullscreen_allowed()
}

/// Los elementos de `stack` cambiaron: el estilo, el pintado y los marcos tienen que saberlo.
fn publish(cx: &Cx) {
    let stack = cx.page.borrow().fullscreen.stack.clone();
    cx.with_host(|h, d| h.fullscreen_stack(d, &stack));
}

fn push_event(cx: &Cx, error: bool, n: NodeId) {
    let mut p = cx.page.borrow_mut();
    if p.fullscreen.events.len() < MAX_WAITING * 4 {
        p.fullscreen.events.push((error, n));
    }
}

fn fulfill(cx: &Cx, rt: &mut Runtime, promise: Option<Rooted>) -> Res<()> {
    let Some(p) = promise else { return Ok(()) };
    let p = p.get(rt);
    rt.fulfill_promise(p, Value::UNDEFINED).map_err(|e| cx.jerr(e))
}

/// `promise` se cumplira en el siguiente fotograma.
fn later(cx: &Cx, promise: Option<Rooted>) {
    cx.page.borrow_mut().fullscreen.done.extend(promise);
}

fn reject(cx: &Cx, rt: &mut Runtime, promise: Option<Rooted>, why: &str) -> Res<()> {
    let Some(p) = promise else { return Ok(()) };
    let p = p.get(rt);
    let e = cx.type_error(rt, why);
    rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))
}

/// "element ready check": por que no puede ponerse a pantalla completa, si no puede.
fn not_ready(cx: &Cx, n: NodeId) -> Option<&'static str> {
    let root = cx.doc().root();
    {
        let d = cx.doc();
        let e = d.element(n)?;
        // Un espacio de nombres ajeno (o nulo) se guarda como HTML: hay que mirar el de verdad.
        let supported = match namespace_uri(cx, &d, n).as_deref() {
            Some(HTML_NS) => !e.is_html("dialog"),
            Some(SVG_NS) => &*e.name.as_str() == "svg",
            Some(MATHML_NS) => &*e.name.as_str() == "math",
            _ => false,
        };
        if !supported {
            return Some("Element type is not supported.");
        }
        // Conectado al documento que se muestra, tambien desde un arbol de sombra.
        let mut top = d.root_of(n);
        while let Some(host) = d.shadow_host(top) {
            top = d.root_of(host);
        }
        if top != root {
            return Some("Element is not connected.");
        }
    }
    if crate::popover::is_open(cx, n) {
        return Some("Element is an open popover.");
    }
    (!enabled(cx, root)).then_some("Permissions check failed.")
}

/// Pide al navegador poner `n` a pantalla completa. `promise` se resuelve o rechaza despues; las
/// comprobaciones que fallan ahora disparan `fullscreenerror` y la rechazan ya.
fn request(cx: &Cx, rt: &mut Runtime, n: NodeId, promise: Option<Rooted>) -> Res<()> {
    let why = not_ready(cx, n).or_else(|| {
        if !crate::page::transient_activation(cx) {
            Some("API can only be initiated by a user gesture.")
        } else {
            (cx.page.borrow().fullscreen.requests.len() >= MAX_WAITING).then_some("Too many requests.")
        }
    });
    if let Some(why) = why {
        push_event(cx, true, n);
        return reject(cx, rt, promise, why);
    }
    // El gesto se gasta aqui: una segunda peticion necesita otro.
    crate::page::consume_activation(cx);
    let id = {
        let mut p = cx.page.borrow_mut();
        let id = p.fullscreen.number();
        p.fullscreen.requests.push((id, n, promise));
        id
    };
    cx.host().fullscreen(id, true);
    Ok(())
}

/// Pone `n` encima de la capa superior ("fullscreen an element").
fn enter(cx: &Cx, rt: &mut Runtime, n: NodeId) -> Res<()> {
    if cx.page.borrow().fullscreen.stack.last() == Some(&n) {
        return Ok(());
    }
    crate::popover::hide_for_fullscreen(cx, rt, n)?;
    // Un oyente de `beforetoggle` pudo sacarlo del documento: no entra, y la ventana vuelve.
    if !cx.doc().is_connected(n) {
        push_event(cx, false, n);
        if cx.page.borrow().fullscreen.stack.is_empty() {
            cx.host().fullscreen(0, false);
        }
        return Ok(());
    }
    {
        let mut p = cx.page.borrow_mut();
        p.fullscreen.stack.retain(|&x| x != n);
        p.fullscreen.stack.push(n);
    }
    push_event(cx, false, n);
    publish(cx);
    Ok(())
}

/// Quita de la capa superior los elementos de `gone`; los de marco avisan al anfitrion.
fn removed_from_stack(cx: &Cx, gone: &[NodeId]) {
    let frames: Vec<NodeId> = {
        let d = cx.doc();
        gone.iter().copied().filter(|&n| is_frame_element(&d, n)).collect()
    };
    for n in frames {
        cx.host().frame_fullscreen_exit(crate::frames::frame_key(n));
    }
}

/// Saca el ultimo elemento; si el anterior sigue, el documento sigue a pantalla completa.
fn pop(cx: &Cx) {
    let Some(n) = cx.page.borrow_mut().fullscreen.stack.pop() else { return };
    removed_from_stack(cx, &[n]);
    push_event(cx, false, n);
    publish(cx);
}

/// Vacia la capa superior de elementos a pantalla completa ("fully exit").
fn clear(cx: &Cx) {
    let gone = std::mem::take(&mut cx.page.borrow_mut().fullscreen.stack);
    let Some(&last) = gone.last() else { return };
    removed_from_stack(cx, &gone);
    push_event(cx, false, last);
    publish(cx);
}

/// `exitFullscreen`: saca el ultimo elemento. `false` si no habia ninguno.
fn exit(cx: &Cx, rt: &mut Runtime, promise: Option<Rooted>) -> Res<bool> {
    let depth = cx.page.borrow().fullscreen.stack.len();
    match depth {
        0 => return Ok(false),
        // El ultimo: el navegador devuelve antes la ventana a su sitio.
        1 => {
            let id = {
                let mut p = cx.page.borrow_mut();
                if p.fullscreen.exits.len() >= MAX_WAITING {
                    return Ok(true);
                }
                let id = p.fullscreen.number();
                p.fullscreen.exits.push((id, promise));
                id
            };
            cx.host().fullscreen(id, false);
        }
        _ => {
            crate::eventloop::queue_task(
                cx,
                Box::new(move |cx, rt| {
                    if cx.page.borrow().fullscreen.stack.len() > 1 {
                        pop(cx);
                    }
                    fulfill(cx, rt, promise)
                }),
            );
        }
    }
    let _ = rt;
    Ok(true)
}

/// Respuesta del navegador. `id` distinto de cero: a una peticion (`on`, concedida) o a una
/// salida. Cero: el navegador saca el documento de la pantalla completa.
#[doc(hidden)] // interno de rsm-webapi
pub fn reply(cx: &Cx, rt: &mut Runtime, id: u32, on: bool) -> Res<()> {
    // Cada prestamo de la pagina acaba antes de tocar nada.
    let (request, leaving) = {
        let p = cx.page.borrow();
        (p.fullscreen.requests.iter().position(|r| r.0 == id), p.fullscreen.exits.iter().position(|r| r.0 == id))
    };
    if id == 0 {
        let (requests, exits) = {
            let mut p = cx.page.borrow_mut();
            (std::mem::take(&mut p.fullscreen.requests), std::mem::take(&mut p.fullscreen.exits))
        };
        clear(cx);
        for (_, n, promise) in requests {
            push_event(cx, true, n);
            reject(cx, rt, promise, "Permissions check failed.")?;
        }
        for (_, promise) in exits {
            later(cx, promise);
        }
    } else if let Some(i) = request {
        let (_, n, promise) = cx.page.borrow_mut().fullscreen.requests.remove(i);
        let why = if on { not_ready(cx, n) } else { Some("Permissions check failed.") };
        match why {
            None => {
                enter(cx, rt, n)?;
                later(cx, promise);
            }
            Some(why) => {
                push_event(cx, true, n);
                reject(cx, rt, promise, why)?;
                // El navegador la concedio a un elemento que ya no sirve: que la retire.
                if on && cx.page.borrow().fullscreen.stack.is_empty() {
                    cx.host().fullscreen(0, false);
                }
            }
        }
    } else if let Some(i) = leaving {
        let (_, promise) = cx.page.borrow_mut().fullscreen.exits.remove(i);
        clear(cx);
        later(cx, promise);
    }
    // Sin fotogramas (documento que no se ve), los eventos salen como una tarea.
    if cx.page.borrow().hidden {
        crate::eventloop::queue_task(cx, Box::new(run_events));
    }
    Ok(())
}

/// El elemento del marco `n` entra o sale porque su documento lo pide: el navegador ya comprobo
/// que puede.
#[doc(hidden)] // interno de rsm-webapi
pub fn frame_element(cx: &Cx, rt: &mut Runtime, n: NodeId, on: bool) -> Res<()> {
    if on {
        if cx.doc().is_connected(n) {
            enter(cx, rt, n)?;
        }
    } else if cx.page.borrow().fullscreen.stack.contains(&n) {
        // Lo que se puso encima del marco sale con el.
        let at = cx.page.borrow().fullscreen.stack.iter().position(|&x| x == n).unwrap_or(0);
        let gone = cx.page.borrow_mut().fullscreen.stack.split_off(at);
        if let Some(&last) = gone.last() {
            push_event(cx, false, last);
        }
        publish(cx);
        if cx.page.borrow().fullscreen.stack.is_empty() {
            cx.host().fullscreen(0, false);
        }
    }
    Ok(())
}

/// El boton de pantalla completa de los controles de un video (con el clic como gesto).
#[doc(hidden)] // interno de rsm-webapi
pub fn from_controls(cx: &Cx, rt: &mut Runtime, n: NodeId) -> Res<()> {
    if cx.page.borrow().fullscreen.stack.last() == Some(&n) {
        exit(cx, rt, None).map(|_| ())
    } else {
        // El boton es el gesto, aunque un oyente de la pagina ya lo haya gastado.
        cx.page.borrow_mut().last_activation = Some(std::time::Instant::now());
        request(cx, rt, n, None)
    }
}

/// Pasos de eliminacion del DOM: lo que sale del documento sale de la capa superior.
pub(crate) fn after_remove(cx: &Cx) {
    if cx.page.borrow().fullscreen.stack.is_empty() {
        return;
    }
    let gone: Vec<NodeId> = {
        let d = cx.doc();
        cx.page.borrow().fullscreen.stack.iter().copied().filter(|&n| !d.is_connected(n)).collect()
    };
    if gone.is_empty() {
        return;
    }
    // Quitar el que llena la pantalla la termina del todo; los de debajo que se quiten salen de
    // la capa superior sin mas.
    let top = cx.page.borrow().fullscreen.stack.last().copied().filter(|n| gone.contains(n));
    {
        let mut p = cx.page.borrow_mut();
        p.fullscreen.stack.retain(|n| !gone.contains(n));
        p.fullscreen.collapse |= top.is_some() && !p.fullscreen.stack.is_empty();
    }
    removed_from_stack(cx, &gone);
    publish(cx);
    if let Some(top) = top {
        push_event(cx, false, top);
        cx.host().fullscreen(0, false);
    }
}

/// "Run the fullscreen steps": dispara los eventos pendientes.
#[doc(hidden)] // interno de rsm-webapi
pub fn run_events(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let done = std::mem::take(&mut cx.page.borrow_mut().fullscreen.done);
    if !done.is_empty() {
        for promise in done {
            fulfill(cx, rt, Some(promise))?;
        }
        crate::scripts::checkpoint(cx, rt)?;
    }
    if std::mem::take(&mut cx.page.borrow_mut().fullscreen.collapse) {
        let rest = std::mem::take(&mut cx.page.borrow_mut().fullscreen.stack);
        removed_from_stack(cx, &rest);
        publish(cx);
    }
    let list = std::mem::take(&mut cx.page.borrow_mut().fullscreen.events);
    for (error, n) in list {
        let connected = cx.doc().get(n).is_some() && cx.doc().is_connected(n);
        let (target, value) = if connected {
            (Tgt::Node(n), cx.wrap(rt, n)?)
        } else {
            let root = cx.doc().root();
            (Tgt::Node(root), cx.wrap(rt, root)?)
        };
        let (name, legacy) = if error { ("fullscreenerror", "webkitfullscreenerror") } else { ("fullscreenchange", "webkitfullscreenchange") };
        // Como Blink, el nombre antiguo solo si nadie escucha el nuevo.
        let listened = cx.s.borrow().listeners.values().flatten().any(|l| &*l.ty == name);
        let (ev, d) = events::new_event(cx, rt, "Event", if listened { name } else { legacy }, true, false)?;
        events::with_event(cx, d, |e| {
            e.trusted = true;
            e.composed = true;
        });
        events::dispatch(cx, rt, target, value, ev, d)?;
    }
    Ok(())
}

/// `fullscreenElement` de `root` (el documento o un arbol de sombra).
fn element_in(cx: &Cx, root: NodeId) -> Option<NodeId> {
    let top = cx.page.borrow().fullscreen.stack.last().copied()?;
    let d = cx.doc();
    if !d.is_connected(top) {
        return None;
    }
    let seen = crate::shadow::retarget(&d, top, root);
    (d.root_of(seen) == root).then_some(seen)
}

/// `[LegacyLenientSetter]`: asignar no hace nada.
pub(crate) fn lenient(_: &Cx, _: &mut Runtime, _: &CallInfo) -> HostResult {
    UNDEF
}

fn element_getter(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = crate::document::this_doc(cx, rt, call)?;
    let n = if is_main(cx, doc) { element_in(cx, doc) } else { None };
    cx.wrap_opt(rt, n)
}

/// `ShadowRoot.fullscreenElement`.
pub(crate) fn shadow_element(cx: &Cx, rt: &mut Runtime, root: NodeId) -> HostResult {
    cx.wrap_opt(rt, element_in(cx, root))
}

/// Valida `FullscreenOptions`: un diccionario cuyo `navigationUI`, que aqui no cambia nada (en un
/// escritorio no hay interfaz de navegacion que ensenar), es uno de sus tres valores.
fn check_options(cx: &Cx, rt: &mut Runtime, options: Value) -> Res<()> {
    if options.is_undefined() || options.is_null() {
        return Ok(());
    }
    if !options.is_object() {
        return Err(cx.type_error(rt, "Failed to execute 'requestFullscreen' on 'Element': The provided value is not of type 'FullscreenOptions'."));
    }
    let v = rt.get_property(options, "navigationUI").map_err(|e| cx.jerr(e))?;
    if v.is_undefined() {
        return Ok(());
    }
    let s = crate::bind::to_str(cx, rt, v)?;
    if !["auto", "show", "hide"].contains(&s.as_str()) {
        return Err(cx.type_error(
            rt,
            "Failed to read the 'navigationUI' property from 'FullscreenOptions': The provided value is not a valid enum value of type FullscreenNavigationUI.",
        ));
    }
    Ok(())
}

fn request_fullscreen(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let p = rt.create_promise();
    let root = rt.root(p);
    match check_options(cx, rt, call.arg(0)) {
        Ok(()) => request(cx, rt, n, Some(root))?,
        Err(e) if cx.is_term(e) => return Err(e),
        Err(e) => rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?,
    }
    Ok(p)
}

fn webkit_request(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    request(cx, rt, n, None)?;
    UNDEF
}

/// Metodos y atributos de `Element`.
pub(crate) fn element_extras(c: Cls) -> Cls {
    let c = c.method("requestFullscreen", 0, request_fullscreen).method("webkitRequestFullscreen", 0, webkit_request).method(
        "webkitRequestFullScreen",
        0,
        webkit_request,
    );
    events::handler_props(c, &["fullscreenchange", "fullscreenerror", "webkitfullscreenchange", "webkitfullscreenerror"])
}

fn exit_fullscreen(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = crate::document::this_doc(cx, rt, call)?;
    let p = rt.create_promise();
    let root = rt.root(p);
    if !is_main(cx, doc) || !exit(cx, rt, Some(root))? {
        let e = cx.type_error(rt, "Failed to execute 'exitFullscreen' on 'Document': Document not active");
        rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
    }
    Ok(p)
}

fn webkit_exit(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = crate::document::this_doc(cx, rt, call)?;
    if is_main(cx, doc) {
        exit(cx, rt, None)?;
    }
    UNDEF
}

fn is_full(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = crate::document::this_doc(cx, rt, call)?;
    Ok(Value::boolean(is_main(cx, doc) && !cx.page.borrow().fullscreen.stack.is_empty()))
}

fn enabled_getter(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = crate::document::this_doc(cx, rt, call)?;
    Ok(Value::boolean(enabled(cx, doc)))
}

/// Los nombres antiguos de `HTMLVideoElement`, que Chrome conserva y los reproductores usan.
pub(crate) fn video_extras(c: Cls) -> Cls {
    let exit = |cx: &Cx, rt: &mut Runtime, call: &CallInfo| {
        let n = this_element(cx, rt, call)?;
        if cx.page.borrow().fullscreen.stack.last() == Some(&n) {
            exit(cx, rt, None)?;
        }
        UNDEF
    };
    let showing = |cx: &Cx, rt: &mut Runtime, call: &CallInfo| {
        let n = this_element(cx, rt, call)?;
        Ok(Value::boolean(cx.page.borrow().fullscreen.stack.last() == Some(&n)))
    };
    c.method("webkitEnterFullscreen", 0, webkit_request)
        .method("webkitEnterFullScreen", 0, webkit_request)
        .method("webkitExitFullscreen", 0, exit)
        .method("webkitExitFullScreen", 0, exit)
        .getter("webkitSupportsFullscreen", |cx, rt, call| {
            this_element(cx, rt, call)?;
            let root = cx.doc().root();
            Ok(Value::boolean(enabled(cx, root)))
        })
        .getter("webkitDisplayingFullscreen", showing)
}

/// Metodos y atributos de `Document`.
pub(crate) fn document_extras(c: Cls) -> Cls {
    let c = c
        .method("exitFullscreen", 0, exit_fullscreen)
        .method("webkitExitFullscreen", 0, webkit_exit)
        .method("webkitCancelFullScreen", 0, webkit_exit)
        .accessor("fullscreenElement", element_getter, lenient)
        .getter("webkitFullscreenElement", element_getter)
        .getter("webkitCurrentFullScreenElement", element_getter)
        .accessor("fullscreen", is_full, lenient)
        .getter("webkitIsFullScreen", is_full)
        .accessor("fullscreenEnabled", enabled_getter, lenient)
        .getter("webkitFullscreenEnabled", enabled_getter);
    events::handler_props(c, &["fullscreenchange", "fullscreenerror", "webkitfullscreenchange", "webkitfullscreenerror"])
}
