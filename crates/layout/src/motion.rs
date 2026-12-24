//! Motion Path en la disposicion: la caja de referencia de cada elemento con `offset-path`, su
//! sitio en el camino y los caminos que dice un `url()`.

use crate::fragment::Frag;
use crate::geom::Rect;
use crate::tree::{Tree, flag::FREE};
use rsm_css::motion::{CoordBox, Placement, Track, uses_url_paths};
use rsm_dom::{Document, Namespace};
use std::collections::HashMap;
use std::rc::Rc;

/// Donde queda el ancla de un elemento con `offset-path`, en su caja de borde, y su giro en grados.
pub(crate) type Motion = ((f32, f32), f32);

/// Los caminos de los `url()` por caja, con lo que se leyo para hacer cada uno.
pub(crate) type Paths = HashMap<u32, (String, Rc<Track>)>;

/// Los atributos de una forma SVG que dicen su contorno.
const SHAPE_ATTRS: [&str; 15] = ["d", "x", "y", "width", "height", "rx", "ry", "cx", "cy", "r", "x1", "y1", "x2", "y2", "points"];

impl Tree {
    /// El sitio en su camino de la caja del fragmento `f`, que esta en `at` respecto a `cb`, el de
    /// su bloque contenedor.
    pub(crate) fn motion(&self, f: &Frag, at: (f32, f32), cb: &Frag) -> Option<Motion> {
        let e = &self.b(f.bx).style.effects;
        let coord = e.offset_path.0.as_deref()?.coord_box();
        let surround = &self.b(cb.bx).style.surround;
        let corners =
            [&surround.border_top_left_radius, &surround.border_top_right_radius, &surround.border_bottom_right_radius, &surround.border_bottom_left_radius];
        let mut radii = corners.map(|c| (c.x.resolve_non_negative(cb.w), c.y.resolve_non_negative(cb.h)));
        let reference = match coord {
            CoordBox::ContentBox | CoordBox::FillBox => cb.content_box(),
            CoordBox::PaddingBox => cb.padding_box(),
            CoordBox::BorderBox | CoordBox::StrokeBox | CoordBox::ViewBox => Rect::new(0.0, 0.0, cb.w, cb.h),
        };
        // Los radios de una caja interior son los del borde menos lo que hay entre las dos.
        let (left, top) = (reference.x, reference.y);
        let (right, bottom) = (cb.w - reference.right(), cb.h - reference.bottom());
        for (r, (dx, dy)) in radii.iter_mut().zip([(left, top), (right, top), (right, bottom), (left, bottom)]) {
            *r = ((r.0 - dx).max(0.0), (r.1 - dy).max(0.0));
        }
        let frame = Placement { size: (reference.w, reference.h), radii, at: (at.0 - reference.x, at.1 - reference.y), element: (f.w, f.h) };
        e.offset_path.locate(&e.offset_distance, e.offset_rotate, &e.offset_position, &frame, self.paths.get(&f.bx).map(|p| &*p.1))
    }

    /// Lee los caminos de los `url()`, que solo valen dentro del mismo documento o arbol de
    /// sombra. Devuelve si alguno cambio. Sin ninguno en la pagina no mira nada.
    pub(crate) fn read_paths(&mut self, doc: &Document) -> bool {
        if !uses_url_paths() {
            return false;
        }
        let mut paths = Paths::new();
        let mut changed = false;
        for (i, b) in self.boxes.iter().enumerate() {
            let (Some(node), Some(url)) = (b.node, b.style.effects.offset_path.url()) else { continue };
            if b.is(FREE) || doc.get(node).is_none() {
                continue;
            }
            let Some(target) = url.strip_prefix('#').and_then(|id| doc.element_by_id_in(doc.root_of(node), id)) else { continue };
            let Some(e) = doc.element(target).filter(|e| e.namespace == Namespace::Svg) else { continue };
            let mut source = e.name.to_string();
            for a in SHAPE_ATTRS {
                source.push('\u{1}');
                source.push_str(e.attr(a).unwrap_or(""));
            }
            let entry = match self.paths.get(&(i as u32)) {
                Some(old) if old.0 == source => old.clone(),
                _ => {
                    changed = true;
                    let Some(track) = Track::from_svg_shape(&e.name.to_string(), |a| e.attr(a)) else { continue };
                    (source, Rc::new(track))
                }
            };
            paths.insert(i as u32, entry);
        }
        changed |= paths.len() != self.paths.len();
        self.paths = paths;
        changed
    }
}
