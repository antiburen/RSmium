//! Edicion de texto del motor: el editor de un campo (`edit`), su disposicion en lineas
//! (`fieldtext`), el estado y el envio de los formularios (`forms`) y la seleccion, la busqueda y la
//! copia (`selection`). No conoce JavaScript ni la red.
//!
//! Interno del motor: `rsm-engine` lo usa con sus rutas de siempre (`crate::forms`...) y reexporta sus
//! limites en `rsm_engine::limits`.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

#[doc(hidden)]
pub mod caret;
#[doc(hidden)]
pub mod edit;
#[doc(hidden)]
pub mod fieldtext;
#[doc(hidden)]
pub mod form_memory;
#[doc(hidden)]
pub mod forms;
pub mod limits;
#[doc(hidden)]
pub mod point;
#[doc(hidden)]
pub mod selection;
#[doc(hidden)]
pub mod util;
