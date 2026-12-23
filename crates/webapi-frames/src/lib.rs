//! Lo que la pagina ve de otras ventanas: `parent`, `top`, `contentWindow`, `postMessage`,
//! `window.open`, `opener` y el documento inicial en blanco de los marcos. El nucleo lo llama por
//! sus enganches (`rsm_webapi_core::areas`) y el estado de cada ventana cuelga de `Cx::frames`.
//! El registro de las ventanas de un mismo runtime (a cual pertenece cada objeto) sigue en el
//! nucleo (`rsm_webapi_core::blank`), porque lo consulta cada metodo de la plataforma.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod blank;
pub mod frames;
pub mod javascript;
pub mod loads;
pub mod windows;
pub mod written;

use rsm_js::Rooted;
use rsm_webapi_core::cx::Cx;
use rsm_webapi_host::host::WindowRef;

/// Lo que esta area guarda de cada ventana.
#[derive(Default)]
struct State {
    /// Objetos ya creados para otras ventanas: siempre el mismo para la misma ventana.
    remotes: Vec<(WindowRef, Rooted)>,
    /// `opener`, `closed` y las ventanas abiertas.
    windows: windows::WindowsState,
    /// Las dos funciones de los intermediarios: crear un objeto y reconocerlo.
    maker: Option<(Rooted, Rooted)>,
}

fn with<R>(cx: &Cx, f: impl FnOnce(&mut State) -> R) -> R {
    let mut slot = cx.frames.borrow_mut();
    if slot.as_ref().is_none_or(|b| !b.is::<State>()) {
        *slot = Some(Box::new(State::default()));
    }
    let mut fallback = State::default();
    let s = slot.as_mut().and_then(|b| b.downcast_mut::<State>()).unwrap_or(&mut fallback);
    f(s)
}
