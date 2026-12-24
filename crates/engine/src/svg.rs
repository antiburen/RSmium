//! El enganche del motor con `rsm-svg`: lo que un SVG toma de la pagina y el afinado de lo que
//! encontro el layout.

pub(crate) use rsm_svg::{
    Hidden, MAX_TRACKED_USES, Pictures, Reference, Stage, SvgSize, ctm, geometry, html_filter, html_mask, load, natural_size, needs_hidden_styles,
    page_hidden_styles, parse_color, render, sprites, stages, text_chars, viewport_of,
};

use crate::view::{Shared, allowed};
use rsm_dom::NodeId;
use rsm_url::Url;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

pub(crate) mod hit {
    use crate::view::View;
    use rsm_dom::{Document, Namespace};
    use rsm_layout::{Hit, Part};

    /// Afina lo que encontro el layout: si el punto cae en un `<svg>` en linea, el elemento de SVG
    /// que hay debajo (o el propio `<svg>` si no hay ninguno).
    pub(crate) fn refine(v: &View, doc: &Document, h: Hit) -> Hit {
        if h.scrollbar || h.part != Part::Element || !doc.element(h.element).is_some_and(|e| e.namespace == Namespace::Svg && e.name == *"svg") {
            return h;
        }
        let Some(st) = v.styles.style(h.element) else { return h };
        // El contenido se pinta en la caja de contenido; el punto viene respecto a la de borde.
        // Caja de relleno respecto a la de borde; el relleno (`padding`) sale de la diferencia entre
        // las cajas de relleno y de contenido de una caja cualquiera con ese estilo.
        let pb = v.layout.client_rect(h.element);
        let probe = rsm_layout::Rect::new(0.0, 0.0, pb.w, pb.h);
        let (outer, inner) = (crate::paint::padding_box(&st, probe), crate::paint::content_box(&st, probe));
        let (w, ht) = ((pb.w - (outer.w - inner.w)).max(0.0), (pb.h - (outer.h - inner.h)).max(0.0));
        let (x, y) = (h.x - pb.x - (inner.x - outer.x), h.y - pb.y - (inner.y - outer.y));
        let shaper = v.shared.shaper();
        match rsm_svg::hit_test(doc, Some((&v.styles, &v.svg_hidden.1)), &shaper, h.element, w, ht, x, y, Some(&*v.shared)) {
            Some(n) => Hit { node: n, element: n, ..h },
            None => h,
        }
    }
}

impl rsm_svg::Resources for Shared {
    fn base(&self) -> Url {
        Shared::base(self)
    }

    fn node_image(&self, n: NodeId) -> Option<(Rc<str>, bool, Option<SvgSize>)> {
        let (i, status, natural) = Shared::node_image(self, n)?;
        let natural = natural.map(|s| SvgSize { width: s.width, height: s.height, ratio: s.aspect_ratio });
        Some((i.key, status == crate::images::Status::Ready, natural))
    }

    fn image(&self, url: &str) -> Option<(bool, Option<SvgSize>)> {
        self.images.borrow().info(url).map(|(status, natural)| (status == crate::images::Status::Ready, natural))
    }

    fn bitmap(&self, url: &str, w: f32, h: f32) -> Option<Arc<rsm_gfx::Image>> {
        self.images.borrow_mut().bitmap(url, w, h)
    }

    fn allowed(&self, url: &Url) -> bool {
        allowed(url)
    }

    fn sprites(&self) -> &RefCell<sprites::Sprites> {
        &self.sprites
    }
}
