//! Selectores CSS de nivel 4 (analisis, especificidad, serializacion) y su coincidencia con
//! elementos del DOM.
//!
//! Interno de rsm-css: los integradores usan la fachada `rsm-css`, que reexporta lo publico.

// Modulos de rsm-css-syntax con sus rutas de siempre (`crate::limits`...).
use rsm_css_syntax::{limits, parser, token, util};

#[doc(hidden)]
pub mod matching;
#[doc(hidden)]
pub mod selector;
