//! Lo que un `<svg>` en linea toma de la pagina que lo muestra.

use crate::SvgSize;
use crate::sprites::Sprites;
use rsm_dom::NodeId;
use rsm_url::Url;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

pub trait Resources {
    /// URL base del documento.
    fn base(&self) -> Url;

    /// La imagen que la pagina pidio para un `<image>`: su clave, si ya esta y su tamano natural.
    fn node_image(&self, n: NodeId) -> Option<(Rc<str>, bool, Option<SvgSize>)>;

    /// La imagen `url`, si la pagina la conoce: si ya esta y su tamano natural.
    fn image(&self, url: &str) -> Option<(bool, Option<SvgSize>)>;

    /// Pixeles para dibujar la imagen `url` con `w` x `h` pixeles fisicos.
    fn bitmap(&self, url: &str, w: f32, h: f32) -> Option<Arc<rsm_gfx::Image>>;

    /// Si la pagina puede pedir la imagen `url` que cita un archivo SVG.
    fn allowed(&self, url: &Url) -> bool;

    /// Los archivos SVG que citan los `<use>`, y las imagenes que citan estos.
    fn sprites(&self) -> &RefCell<Sprites>;
}
