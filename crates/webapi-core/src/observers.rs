//! Lo que el nucleo guarda de `ResizeObserver` e `IntersectionObserver` en sus objetos. La API
//! esta en `rsm-webapi-dom`, a la que el nucleo llama por sus enganches (ver `areas`).

use rsm_dom::NodeId;

#[doc(hidden)] // interno de rsm-webapi
pub struct Target {
    pub node: NodeId,
    /// Ultimo tamano informado (Resize) o (indice de umbral, intersecta) (Intersection).
    pub last: (f64, f64),
    pub box_kind: u8,
}

#[doc(hidden)] // interno de rsm-webapi
pub struct ObsData {
    pub intersection: bool,
    pub targets: Vec<Target>,
    pub root: Option<NodeId>,
    pub margin: [String; 4],
    pub scroll_margin: [String; 4],
    pub thresholds: Vec<f64>,
}
