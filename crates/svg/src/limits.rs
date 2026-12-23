//! Limites frente a contenido hostil. `rsm_engine::limits` los reexporta.

/// Bytes de un documento SVG.
pub const MAX_SVG_BYTES: usize = 4 << 20;
/// Ordenes de dibujo por SVG.
pub const MAX_SVG_ITEMS: usize = 50_000;
