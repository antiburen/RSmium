//! Lo que anade WebGL 2 al estado de GL: ordenes ([`cmd2`]), constantes ([`consts2`]),
//! formatos con tamano ([`formats2`]) y estado con su validacion (`state2`). Se usa a traves de
//! [`crate::gl`], que lo reexporta con las mismas rutas.

pub mod cmd2;
pub mod consts2;
pub mod formats2;
pub(crate) mod state2;
