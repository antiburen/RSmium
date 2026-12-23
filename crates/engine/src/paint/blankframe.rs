//! El hueco de un marco que muestra un documento en blanco: que parte de la caja ocupa, como se
//! pinta su contenido en la lista de quien lo contiene y como se pasa de un punto de este al de
//! dentro.
//!
//! El documento de dentro graba su propia lista (con su vista, ver `script/frameview.rs`) y la
//! pagina la copia bajo el hueco, con los recortes, transformaciones y capas que tenga abiertos
//! el elemento. Solo se vuelve a grabar la pagina cuando lo de dentro se ve distinto.

use super::{Painter, boxes};
use crate::page::Doc;
use crate::view::View;
use rsm_css::ComputedStyle;
use rsm_dom::{Document, NodeId};
use rsm_gfx::{Color, IRect};
use rsm_layout::{PaintItem, PaintKind};
use std::collections::HashSet;
use std::time::Instant;

/// Lo que una vista sabe de pintar los documentos en blanco, suyos o el que es.
#[derive(Default)]
pub(crate) struct Blank {
    /// Alguno cambio desde la ultima vuelta, o alguna vez tuvo contenido.
    pub dirty: bool,
    content: bool,
    /// Pasadas de layout y estilo de la pagina en la ultima vuelta: un hueco pudo cambiar.
    seen: (u64, u64),
    /// Alguno de los pintados se anima.
    pub animating: bool,
    /// Marcos que ya muestran otra cosa que su documento inicial.
    pub elsewhere: HashSet<NodeId>,
    /// En la vista de un documento en blanco: cuantas veces cambio lo que se ve de el, y si su
    /// esquema de color es el oscuro.
    pub picture: u32,
    dark: bool,
}

impl Blank {
    /// Algo en un documento en blanco cambio.
    pub(crate) fn changed(&mut self) {
        (self.dirty, self.content) = (true, true);
    }
}

fn dark(st: Option<&ComputedStyle>, env: bool) -> bool {
    st.is_some_and(|s| s.inherited.color_scheme.use_dark(env))
}

/// El contenido del marco `n`, cuya caja de contenido es la de `i`, debajo de su hueco.
pub(super) fn paint(p: &mut Painter, n: NodeId, i: &PaintItem, st: &ComputedStyle) {
    let v = p.v;
    if v.blank.elsewhere.contains(&n) {
        return;
    }
    let Some((document, child)) = v.frames.get(&n) else { return };
    let r = p.snap(i.rect);
    if r.w <= 0.0 || r.h <= 0.0 || !p.rec.visible(&r) {
        return;
    }
    // Como Chrome: transparente salvo que su esquema de color no sea el del elemento.
    let inner = dark(child.root.and_then(|r| child.styles.style(r)).as_deref(), child.env.dark);
    let backdrop = (inner != dark(Some(st), v.env.dark)).then(|| if inner { Color::rgb(18, 18, 18) } else { Color::WHITE });
    let frame = child.canvas.frame.as_ref().filter(|f| !f.marks.is_empty());
    if backdrop.is_none() && frame.is_none() {
        return;
    }
    p.rec.push_clip(r, boxes::content_radii(st, i.rect, p.s));
    if let Some(color) = backdrop {
        p.rec.rect(r, color);
    }
    if let Some(f) = frame {
        let id = u64::from(*document) << 32 | u64::from(child.blank.picture);
        p.rec.embed(&f.list, r, (1.0, 1.0), id);
    }
    p.rec.pop();
}

/// El punto `(x, y)` de la ventana de `v`, en px CSS, en las coordenadas del documento del marco
/// `n`, si cae en su hueco. Deshace las transformaciones abiertas, como la prueba de impacto, que
/// es la que juzga los recortes y lo que hay encima.
pub(crate) fn frame_point(v: &View, n: NodeId, x: f32, y: f32, inside: bool) -> Option<(f32, f32)> {
    let mut spaces = vec![Some((x, y))];
    for i in v.layout.paint() {
        let at = spaces.last().copied().flatten();
        match i.kind {
            PaintKind::PushTransform(m) => spaces.push(at.and_then(|p| m.inverse().map(|m| m.apply(p.0, p.1)))),
            PaintKind::PopTransform => drop(spaces.pop()),
            PaintKind::Replaced if v.layout.paint_source(i).is_some_and(|s| s.0 == n) => {
                return at.filter(|p| !inside || i.rect.contains(p.0, p.1)).map(|p| (p.0 - i.rect.x, p.1 - i.rect.y));
            }
            _ => {}
        }
    }
    None
}

impl View {
    /// Pone al dia la lista de la vista de un documento en blanco, `doc`.
    pub(crate) fn prepare_picture(&mut self, doc: &Document, now: Instant) {
        self.flush(doc, now);
        if !self.canvas.stale && self.canvas.frame.is_some() {
            return;
        }
        let old = self.canvas.frame.clone();
        self.record(doc, now);
        let inner = dark(self.root.and_then(|r| self.styles.style(r)).as_deref(), self.env.dark);
        let Some(new) = &self.canvas.frame else { return };
        let full = IRect::new(0, 0, new.width as i32, new.height as i32);
        let changed = inner != self.blank.dark
            || match &old {
                None => !new.marks.is_empty(),
                Some(o) => (o.width, o.height) != (new.width, new.height) || !crate::display::damage(&o.marks, &new.marks, (0, 0), full).is_empty(),
            };
        self.blank.dark = inner;
        if changed {
            self.blank.picture = self.blank.picture.wrapping_add(1);
        }
    }
}

impl Doc {
    /// Antes de pintar: los documentos en blanco de los marcos ponen al dia lo que se ve de
    /// ellos. Solo si alguno cambio o se anima, o si la pagina pudo mover sus huecos; mientras
    /// ninguno tenga contenido no cuesta nada.
    pub(crate) fn prepare_blank_frames(&mut self) {
        let v = &mut self.view;
        let passes = (v.layout_passes, v.style_gen);
        if !v.blank.content || !(v.blank.dirty || v.blank.animating || v.blank.seen != passes) {
            return;
        }
        (v.blank.dirty, v.blank.seen) = (false, passes);
        self.js(|w| w.prepare_blank_frames());
        let v = &mut self.view;
        let mut animating = false;
        for f in v.frames.values_mut() {
            animating |= f.1.blank.picture != 0 && f.1.animating();
        }
        v.blank.animating = animating;
    }
}
