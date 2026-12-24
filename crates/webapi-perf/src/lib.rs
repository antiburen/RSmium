//! Linea de tiempo de rendimiento para scripts: `performance` (marcas, medidas y sus entradas,
//! `performance.timing`), `PerformanceObserver`, las entradas de navegacion y de recursos
//! (Resource Timing), y las de tareas largas, pintura, elementos, mayor contenido pintado,
//! saltos de maquetacion, eventos del usuario y visibilidad.
//!
//! Interno de rsm-webapi: el nucleo lo llama por sus enganches (`areas`), la fachada lo registra
//! y es quien mide (tareas, eventos, pintura) y pasa lo medido.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]
#![allow(clippy::too_many_arguments)]

// Modulos del nucleo con sus rutas de siempre (`crate::cx`...).
use rsm_webapi_core::{bind, classes, cx, eventloop, events, exc, obj};

mod entry;
#[doc(hidden)]
pub mod input;
#[doc(hidden)]
pub mod kinds;
#[doc(hidden)]
pub mod navigation;
#[doc(hidden)]
pub mod observer;
#[doc(hidden)]
pub mod resource;
mod server;
#[doc(hidden)]
pub mod timeline;

use rsm_js::Runtime;
use std::rc::Rc;

/// `PerformanceObserver` y las entradas (en el punto del registro donde estaban en el nucleo).
pub fn register_observers(cx: &Rc<cx::Cx>, rt: &mut Runtime, reg: &mut bind::Reg) -> cx::Res<()> {
    observer::register(cx, rt, reg)?;
    navigation::register(cx, rt, reg)?;
    server::register(cx, rt, reg)?;
    kinds::register(cx, rt, reg)?;
    input::register(cx, rt, reg)
}

/// Lo que se instala en la ventana despues de registrar las clases.
pub fn install(cx: &Rc<cx::Cx>, rt: &mut Runtime) -> cx::Res<()> {
    rt.eval_internal(
        "if (typeof EventCounts === 'function') Object.defineProperty(EventCounts.prototype, Symbol.iterator, { value: EventCounts.prototype.entries, writable: true, configurable: true })",
        "rsm:rendimiento",
    )
    .map_err(|e| cx.jerr(e))?;
    Ok(())
}
