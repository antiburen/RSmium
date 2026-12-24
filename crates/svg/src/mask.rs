//! `<mask>`: del elemento solo queda lo que cubre el contenido de la mascara, segun su luminancia
//! o, con `mask-type: alpha`, su opacidad.

use super::geometry::{collect, flatten};
use super::props::{length, reference_id};
use super::{Hidden, Ids, MAX_DEPTH, Pictures, Renderer, Resources, State};
use rsm_css::StyleEngine;
use rsm_dom::{Document, Namespace, NodeId};
use rsm_gfx::list::Filter;
use rsm_gfx::{BlendMode, DisplayList, Point, Rect, Transform};
use rsm_text::TextShaper;

/// El `<mask>` `id` sobre la caja HTML de `node`, que mide `size`: lo que dibuja, en px desde su
/// esquina, y si vale su luminancia o su opacidad. `None` si `id` no nombra un `<mask>`.
pub fn html_mask(
    doc: &Document,
    styles: Option<(&StyleEngine, &Hidden)>,
    shaper: &TextShaper,
    shared: Option<&dyn Resources>,
    (node, id): (NodeId, &str),
    (w, h): (f32, f32),
    pics: &mut Pictures,
) -> Option<(DisplayList, bool)> {
    let mut r = Renderer::detached(doc, styles, shaper, (w, h));
    r.ids = Ids::around(doc, node);
    r.shared = shared;
    let mask = r.ids.get(id).filter(|m| doc.element(*m).is_some_and(|e| e.namespace == Namespace::Svg && e.name == *"mask"))?;
    r.pics = std::mem::take(pics);
    let state = r.inherited_state(mask);
    r.mask_content(mask, Rect::new(0.0, 0.0, w, h), state.font_size, 0);
    let luminance = r.luminance(mask);
    *pics = r.pics;
    Some((r.out.finish(), luminance))
}

impl Renderer<'_> {
    /// El `<mask>` que se aplica a un elemento, por las hojas o por su atributo.
    pub(super) fn mask_of(&self, n: NodeId) -> Option<NodeId> {
        let from_sheet = self.computed(n).and_then(|s| s.mask.mask_image.first().and_then(|i| reference_id(&format!("url({})", i.url()?.url))));
        let id = from_sheet.or_else(|| reference_id(&self.prop(n, "mask")?))?;
        let m = self.ids.get(&id)?;
        self.doc.element(m).is_some_and(|e| e.namespace == Namespace::Svg && e.name == *"mask").then_some(m)
    }

    /// Recorta con `mask` lo que se ha pintado del elemento `n` en la capa en curso.
    pub(super) fn apply_mask(&mut self, mask: NodeId, n: NodeId, st: &State, depth: usize) {
        let by_box = |name: &str, default: bool| self.doc.attr(mask, name).map_or(default, |v| v.trim() == "objectBoundingBox");
        let (region_by_box, content_by_box) = (by_box("maskUnits", true), by_box("maskContentUnits", false));
        let bbox = (region_by_box || content_by_box).then(|| self.object_box(n, st, depth)).flatten().unwrap_or_default();
        let luminance = self.luminance(mask);
        self.out.push_layer(1.0, BlendMode::DestinationIn, Vec::new());
        if luminance {
            self.out.push_layer(1.0, BlendMode::Normal, vec![Filter::LuminanceToAlpha]);
        }
        self.mask_content(mask, bbox, st.font_size, depth);
        if luminance {
            self.out.pop_layer();
        }
        self.out.pop_layer();
    }

    /// `mask-type`: cuenta la luminancia del contenido salvo que diga que su opacidad.
    fn luminance(&self, mask: NodeId) -> bool {
        self.prop(mask, "mask-type").is_none_or(|v| v.trim() != "alpha")
    }

    /// Lo que un `<mask>` dibuja, recortado a su region, sobre una caja `bbox` en las unidades en
    /// curso.
    fn mask_content(&mut self, mask: NodeId, bbox: Rect, font_size: f32, depth: usize) {
        let by_box = |name: &str, default: bool| self.doc.attr(mask, name).map_or(default, |v| v.trim() == "objectBoundingBox");
        let (region_by_box, content_by_box) = (by_box("maskUnits", true), by_box("maskContentUnits", false));
        let side = |name: &str, default: f32, base: f32| {
            let text = self.doc.attr(mask, name).map(str::trim);
            if region_by_box {
                // Fracciones de la caja del elemento.
                text.and_then(|v| length(v, 1.0, 1.0)).unwrap_or(default)
            } else {
                text.and_then(|v| length(v, base, font_size)).unwrap_or(default * base)
            }
        };
        let (vw, vh) = self.view;
        let (mut x, mut y, mut w, mut h) = (side("x", -0.1, vw), side("y", -0.1, vh), side("width", 1.2, vw), side("height", 1.2, vh));
        if region_by_box {
            (x, y, w, h) = (bbox.x + x * bbox.w, bbox.y + y * bbox.h, w * bbox.w, h * bbox.h);
        }
        if !(w > 0.0 && h > 0.0) || depth >= MAX_DEPTH || content_by_box && !(bbox.w > 0.0 && bbox.h > 0.0) {
            return;
        }
        self.out.push_clip_rect(Rect::new(x, y, w, h));
        let zoom = self.pics.zoom;
        let host = self.host;
        if content_by_box {
            let t = Transform::new(bbox.w, 0.0, 0.0, bbox.h, bbox.x, bbox.y);
            self.pics.enter(&t);
            self.push(t);
        }
        let state = self.inherited_state(mask);
        self.children(mask, &state, depth + 1);
        if content_by_box {
            self.pop(host);
        }
        self.pics.zoom = zoom;
        self.out.pop_clip();
    }

    /// La caja de la geometria de un elemento (`objectBoundingBox`), en sus unidades.
    pub(super) fn object_box(&mut self, n: NodeId, st: &State, depth: usize) -> Option<Rect> {
        if let Some(p) = self.shape(n, st) {
            return around(flatten(&p).into_iter().flatten());
        }
        let name = self.doc.element(n)?.name.as_str().to_string();
        match name.as_str() {
            "text" => around(self.layout_text(n, st).corners(n)),
            "image" => self.own_box(n, st),
            "use" => {
                let target = self.href(n)?;
                let offset = Point::new(self.len(n, "x", self.view.0, st.font_size), self.len(n, "y", self.view.1, st.font_size));
                let own = self.state(target, st);
                let b = if let Some(p) = self.shape(target, &own) {
                    around(flatten(&p).into_iter().flatten())
                } else {
                    let mut out = None;
                    collect(self, target, &own, Transform::IDENTITY, depth + 1, &mut out);
                    out
                }?;
                Some(Rect::new(b.x + offset.x, b.y + offset.y, b.w, b.h))
            }
            _ => {
                let mut out = None;
                collect(self, n, st, Transform::IDENTITY, depth + 1, &mut out);
                out
            }
        }
    }
}

fn around(points: impl Iterator<Item = Point>) -> Option<Rect> {
    let (mut low, mut high) = (Point::new(f32::MAX, f32::MAX), Point::new(f32::MIN, f32::MIN));
    for p in points.filter(|p| p.x.is_finite() && p.y.is_finite()) {
        (low, high) = (Point::new(low.x.min(p.x), low.y.min(p.y)), Point::new(high.x.max(p.x), high.y.max(p.y)));
    }
    (low.x <= high.x).then(|| Rect::new(low.x, low.y, high.x - low.x, high.y - low.y))
}
