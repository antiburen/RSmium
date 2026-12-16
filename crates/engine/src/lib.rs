//! Motor de paginas: une HTML, CSS, layout, texto, imagenes y pintura.
//!
//! [`Page`] recibe los bytes de un documento segun llegan, pide sus recursos a traves de
//! [`host::Host`], atiende la entrada del usuario y entrega una display list de lo visible.
//! No conoce procesos, IPC ni red: todo eso es del anfitrion.
//!
//! - `page`: ciclo de vida del documento, hojas de estilo, recursos y temporizadores.
//! - `view`: estilos, layout y estado de interaccion.
//! - `paint`: de la lista de pintado del layout a la display list, con zonas danadas minimas.
//! - `images`, `fonts`, `svg`: recursos, con sus presupuestos de memoria.
//! - `input`, `forms`, `edit`, `controls`: interaccion y formularios nativos.
//! - `anim`: transiciones y animaciones CSS.
//! - [`hooks`]: puntos de enganche para los scripts.

mod anim;
mod controls;
mod display;
mod edit;
mod fieldtext;
mod fonts;
mod forms;
pub mod hooks;
pub mod host;
mod images;
mod input;
pub mod limits;
mod page;
mod paint;
mod pool;
mod selection;
mod svg;
mod util;
mod view;

pub use page::Page;
