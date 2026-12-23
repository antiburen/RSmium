//! `<image>`: una imagen (o un SVG) ajustada a su caja segun `preserveAspectRatio`.
//!
//! La del documento la pide la pagina como la de un `<img>` y aqui solo se dibuja. Un archivo SVG
//! no carga nada: de el solo valen las que lleva dentro como URL `data:`.

use super::props::length;
use super::{Renderer, State, SvgSize, fit, load_nested};
use crate::images::{Status, decode, looks_like_svg, rasterize};
use crate::util;
use crate::view::allowed;
use rsm_css::values::ImageRendering;
use rsm_dom::NodeId;
use rsm_gfx::{Image, ImageQuality, Rect, Transform};
use rsm_url::Url;
use std::rc::Rc;
use std::sync::Arc;

/// SVG dentro de SVG, como mucho.
const MAX_NESTING: u8 = 3;
/// Lado maximo en pixeles de un SVG metido en otro.
const MAX_NESTED_SIDE: f32 = 2048.0;

/// Lo que hace falta saber para dibujar las imagenes de un SVG.
pub(crate) struct Pictures {
    /// Pixeles de dispositivo por unidad de usuario, por arriba.
    pub zoom: f32,
    /// Hay algun `<image>`: lo dibujado puede cambiar sin que cambie el documento.
    pub used: bool,
    /// Archivos SVG entre este y el del documento.
    pub nesting: u8,
}

impl Default for Pictures {
    fn default() -> Self {
        Self { zoom: 1.0, used: false, nesting: 0 }
    }
}

impl Pictures {
    /// Entra en una transformacion; devuelve lo que habia para reponerlo al salir.
    pub fn enter(&mut self, t: &Transform) -> f32 {
        let old = self.zoom;
        let k = t.a.hypot(t.b).max(t.c.hypot(t.d));
        if k.is_finite() && k > 0.0 {
            self.zoom = (old * k).clamp(1e-3, 1e4);
        }
        old
    }
}

/// Los pixeles de un `<image>`.
enum Source {
    /// En el almacen de la pagina.
    Page(Rc<str>),
    /// Decodificados al convertir un archivo (URL `data:`).
    Data(Arc<Image>),
    Missing,
}

impl Renderer<'_> {
    /// Tamano natural y pixeles, si ya estan.
    fn source(&self, n: NodeId) -> (Option<SvgSize>, Source) {
        if let Some(shared) = self.shared {
            return match shared.node_image(n) {
                Some((i, status, natural)) => {
                    let natural = natural.map(|s| SvgSize { width: s.width, height: s.height, ratio: s.aspect_ratio });
                    (natural, if status == Status::Ready { Source::Page(i.key) } else { Source::Missing })
                }
                None => (None, Source::Missing),
            };
        }
        let Some(href) = self.href_text(n) else { return (None, Source::Missing) };
        let Some((_, bytes)) = util::data_url(href) else { return self.cited(href) };
        if let Ok(i) = rsm_image::read_info(&bytes) {
            let natural = SvgSize { width: Some(i.width as f32), height: Some(i.height as f32), ratio: None };
            let size = (i.width, i.height);
            return (Some(natural), decode(&bytes, size, size).map_or(Source::Missing, Source::Data));
        }
        if self.pics.nesting >= MAX_NESTING || !looks_like_svg(&bytes) {
            return (None, Source::Missing);
        }
        let Some(svg) = load_nested(&bytes, self.shaper, self.pics.nesting + 1) else { return (None, Source::Missing) };
        let (w, h) = svg.size.concrete();
        let k = (MAX_NESTED_SIDE / w.max(h).max(1.0)).min(self.pics.zoom.max(1.0));
        let size = ((w * k).round().clamp(1.0, MAX_NESTED_SIDE) as u32, (h * k).round().clamp(1.0, MAX_NESTED_SIDE) as u32);
        (Some(svg.size), rasterize(&svg.list, (w, h), size).map_or(Source::Missing, Source::Data))
    }

    /// La imagen que cita un archivo de la pagina, con la ruta relativa a el. La primera vez
    /// queda apuntada para pedirla.
    fn cited(&self, href: &str) -> (Option<SvgSize>, Source) {
        let url = self.file.as_ref().filter(|_| !href.is_empty()).and_then(|(shared, file)| {
            let mut url = Url::parse(file).ok()?.join(href).ok()?;
            url.set_fragment(None);
            (url.scheme() != "data" && allowed(&url)).then(|| (*shared, Rc::<str>::from(url.as_str())))
        });
        let Some((shared, url)) = url else { return (None, Source::Missing) };
        let info = shared.images.borrow().info(&url);
        match info {
            Some((status, natural)) => (natural, if status == Status::Ready { Source::Page(url) } else { Source::Missing }),
            None => {
                shared.sprites.borrow_mut().want_image(&url);
                (None, Source::Missing)
            }
        }
    }

    /// Caja de un `<image>`. Un lado sin declarar sale del tamano natural y la proporcion.
    fn placed(&self, n: NodeId, st: &State) -> (Rect, Option<SvgSize>, Source) {
        let (natural, source) = self.source(n);
        let (vw, vh) = self.view;
        let side = |name: &str, base: f32| self.prop(n, name).and_then(|v| length(&v, base, st.font_size)).filter(|v| *v >= 0.0);
        let (w, h) = match (side("width", vw), side("height", vh)) {
            (Some(w), Some(h)) => (w, h),
            (w, h) => match natural {
                Some(s) => {
                    let (nw, nh) = s.concrete();
                    let ratio = s.ratio.or_else(|| (nh > 0.0).then(|| nw / nh)).filter(|r| *r > 0.0);
                    match (w, h, ratio) {
                        (Some(w), None, Some(r)) => (w, w / r),
                        (None, Some(h), Some(r)) => (h * r, h),
                        (w, h, _) => (w.unwrap_or(nw), h.unwrap_or(nh)),
                    }
                }
                None => (w.unwrap_or(0.0), h.unwrap_or(0.0)),
            },
        };
        (Rect::new(self.len(n, "x", vw, st.font_size), self.len(n, "y", vh, st.font_size), w, h), natural, source)
    }

    /// La caja de la geometria de una forma o de un `<image>`.
    pub(super) fn own_box(&self, n: NodeId, st: &State) -> Option<Rect> {
        if self.doc.element(n).is_some_and(|e| e.name == *"image") {
            return Some(self.placed(n, st).0);
        }
        self.shape(n, st).map(|p| p.bounds())
    }

    pub(super) fn image(&mut self, n: NodeId, st: &State) {
        self.pics.used = true;
        let (r, natural, source) = self.placed(n, st);
        if !st.visible || !(r.w > 0.0 && r.h > 0.0) {
            return;
        }
        let Some((nw, nh)) = natural.map(|s| s.concrete()).filter(|s| s.0 > 0.0 && s.1 > 0.0) else { return };
        let t = fit(Rect::new(0.0, 0.0, nw, nh), r.w, r.h, self.doc.attr(n, "preserveAspectRatio"));
        let pixels = match source {
            Source::Page(key) => {
                let zoom = self.pics.zoom;
                self.shared.or(self.file.as_ref().map(|f| f.0)).and_then(|s| s.images.borrow_mut().bitmap(&key, nw * t.a.abs() * zoom, nh * t.d.abs() * zoom))
            }
            Source::Data(b) => Some(b),
            Source::Missing => None,
        };
        let Some(pixels) = pixels else { return };
        let quality = match self.computed(n).map(|s| s.inherited.image_rendering) {
            Some(ImageRendering::Pixelated | ImageRendering::CrispEdges) => ImageQuality::Pixelated,
            _ => ImageQuality::High,
        };
        self.out.push_transform(Transform::translate(r.x, r.y));
        self.out.push_clip_rect(Rect::new(0.0, 0.0, r.w, r.h));
        self.out.push_transform(t);
        self.out.draw_image(&pixels, Rect::new(0.0, 0.0, nw, nh), quality);
        self.out.pop_transform();
        self.out.pop_clip();
        self.out.pop_transform();
    }
}
