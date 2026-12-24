//! Motor de paginas: une HTML, CSS, layout, texto, imagenes y pintura.
//!
//! [`Page`] recibe los bytes de un documento segun llegan, pide sus recursos a traves de
//! [`host::Host`], atiende la entrada del usuario y entrega una display list de lo visible.
//! No conoce procesos, IPC ni red: todo eso es del anfitrion.
//!
//! - `page`: ciclo de vida del documento, hojas de estilo, recursos y temporizadores.
//! - `view`: estilos, layout y estado de interaccion.
//! - `paint`: de la lista de pintado del layout a la display list, con zonas danadas minimas.
//! - `compose`: presenta lo grabado con cualquier desplazamiento, sin la pagina.
//! - `images`, `fonts`, `svg`: recursos, con sus presupuestos de memoria.
//! - `input`, `forms`, `edit`, `controls`: interaccion y formularios nativos.
//! - `media`, `mediaui`: `<audio>` y `<video>`, y sus controles nativos.
//! - `anim`: transiciones y animaciones CSS.
//! - `dom`, `script`, `scripted`: propiedad del documento, puente con `rsm-webapi` y ciclo de
//!   vida de los scripts.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

// Animaciones con su ruta de siempre (`crate::anim`).
use rsm_anim::anim;
// Edicion de texto con sus rutas de siempre (`crate::forms`...).
use rsm_editing::{edit, fieldtext, forms, selection};
pub mod autofill;
mod editable;
// Rasterizador del lienzo 2D con su ruta de siempre (`crate::canvas2d`).
use rsm_canvas::canvas2d;
mod clipboard;
pub use rsm_compose as compose;
mod controls;
mod cues;
use rsm_compose::display;
mod dom;
mod focus;
mod fonts;
mod form_memory;
mod frames;
mod frameset;
mod hooks;
pub mod host;
mod images;
mod input;
pub mod limits;
mod media;
mod mediaui;
mod modify;
mod page;
mod paint;
mod perfwatch;
mod pictures;
mod pool;
mod preload;
mod script;
mod scripted;
mod shadow;
mod svg;
mod util;
mod view;
mod webaudio;

pub use compose::{GlPlace, VideoLayer};
pub use media::MediaUpdate;
pub use page::{Commit, Page};
pub use rsm_editing::form_memory::SavedControl;
/// Para bajar la prioridad de los hilos que compilan scripts (vease `rsm_js`).
pub use rsm_js::set_compile_thread_init;
