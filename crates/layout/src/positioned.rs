//! Posicionamiento relativo, absoluto y fijo, y fragmento raiz del viewport.

use crate::engine::{Engine, margins, ratio_of, rtl};
use crate::fragment::*;
use crate::geom::{Rect, snap};
use crate::grid::GridZones;
use crate::tree::{Kind, NONE, SeqKind, flag::*};
use rsm_css::ComputedStyle;
use rsm_css::values::*;

/// Desplazamiento de una caja `position: relative`.
pub(crate) fn relative_offset(st: &ComputedStyle, cb_w: f32, cb_h: Option<f32>) -> (f32, f32) {
    let l = &st.layout;
    if l.position != Position::Relative {
        return (0.0, 0.0);
    }
    let x = |v: &AutoLength| v.resolve(cb_w).map(snap);
    let y = |v: &AutoLength| match (v, cb_h) {
        (AutoLength::Length(p), None) if p.has_percent() => None,
        (v, h) => v.resolve(h.unwrap_or(0.0)).map(snap),
    };
    let dx = match (x(&l.left), x(&l.right)) {
        (Some(_), Some(r)) if rtl(st) => -r,
        (Some(l), _) => l,
        (None, Some(r)) => -r,
        _ => 0.0,
    };
    let dy = match (y(&l.top), y(&l.bottom)) {
        (Some(t), _) => t,
        (None, Some(b)) => -b,
        _ => 0.0,
    };
    (dx, dy)
}

/// Un eje de una caja absoluta, con los margenes `auto` como `None`.
struct Axis {
    size: f32,
    start: Option<f32>,
    end: Option<f32>,
    m_start: Option<f32>,
    m_end: Option<f32>,
    /// Posicion estatica y borde que se coloca en ella.
    fixed: (f32, Edge),
    /// La direccion del eje va de fin a inicio.
    reverse: bool,
    align: AlignKind,
}

/// Barras del viewport `f` que la pasada siguiente puede poner desde el principio: la vertical
/// si el contenido dobla su alto (y con ella la horizontal, si no cabe ni sin la otra). Con ese
/// margen, lo que sin barra cabria no cambia por quitarle su ancho.
pub(crate) fn bars_to_keep(f: &Frag, (vw, vh): (f32, f32)) -> (f32, f32) {
    if f.gutter.0 == 0.0 || f.overflow.bottom() <= 2.0 * vh {
        return (0.0, 0.0);
    }
    (f.gutter.0, if f.overflow.right() > vw + 0.05 { f.gutter.1 } else { 0.0 })
}

impl Axis {
    fn margins(&self) -> f32 {
        self.m_start.unwrap_or(0.0) + self.m_end.unwrap_or(0.0)
    }

    /// Espacio que tiene la caja de borde.
    fn available(&self) -> f32 {
        let s = match (self.start, self.end) {
            (None, None) => match self.fixed {
                (x, Edge::Start) => self.size - x,
                (x, Edge::End) => x,
                (x, Edge::Center) => 2.0 * x.min(self.size - x),
            },
            (s, e) => self.size - s.unwrap_or(0.0) - e.unwrap_or(0.0),
        };
        (s - self.margins()).max(0.0)
    }

    fn position(&self, len: f32) -> f32 {
        let (ms, me) = (self.m_start.unwrap_or(0.0), self.m_end.unwrap_or(0.0));
        match (self.start, self.end) {
            (Some(s), Some(e)) => {
                let free = self.size - s - e - len - ms - me;
                let half = match (self.m_start, self.m_end) {
                    (None, None) if free >= 0.0 => free / 2.0,
                    (None, None) => {
                        if self.reverse {
                            free
                        } else {
                            0.0
                        }
                    }
                    (None, Some(_)) => free,
                    (Some(_), None) => 0.0,
                    _ => match self.align {
                        AlignKind::Center => free / 2.0,
                        AlignKind::End | AlignKind::FlexEnd | AlignKind::SelfEnd => {
                            if self.reverse {
                                0.0
                            } else {
                                free
                            }
                        }
                        AlignKind::Right => free,
                        AlignKind::Left => 0.0,
                        _ if self.reverse => free,
                        _ => 0.0,
                    },
                };
                s + ms + half
            }
            (Some(s), None) => s + ms,
            (None, Some(e)) => self.size - e - me - len,
            (None, None) => match self.fixed {
                (x, Edge::Start) => x + ms,
                (x, Edge::End) => x - me - len,
                (x, Edge::Center) => x - (len + ms + me) / 2.0 + ms,
            },
        }
    }
}

impl Engine<'_> {
    /// `b` es bloque contenedor de la clase que busca la caja fuera de flujo `bx`.
    pub fn contains_oof(&self, b: u32, bx: u32) -> bool {
        // Lo de la capa superior lo contiene siempre el bloque contenedor inicial.
        if self.t.b(bx).style.top_layer > 0 {
            return false;
        }
        let fixed = self.t.b(bx).style.layout.position == Position::Fixed;
        self.t.b(b).is(if fixed { CB_FIXED } else { CB_ABS })
    }

    /// Caja en linea de `b` que contiene a `bx`, si la hay. Las cajas en linea nunca contienen
    /// a las fijas.
    fn inline_holder(&self, b: u32, bx: u32) -> Option<u32> {
        if self.t.b(bx).style.layout.position == Position::Fixed || self.t.b(bx).style.top_layer > 0 {
            return None;
        }
        let mut p = self.t.b(bx).parent;
        while p != NONE && p != b {
            let x = self.t.b(p);
            if x.is(CB_ABS) {
                return (x.kind == Kind::Inline && x.host == b).then_some(p);
            }
            p = x.parent;
        }
        None
    }

    /// Coloca en `f`, el fragmento de `b`, los pendientes a los que contiene y devuelve el
    /// resto.
    pub fn resolve_oofs(&mut self, b: u32, f: &mut Frag, oofs: Vec<Oof>) -> Vec<Oof> {
        self.resolve_oofs_in(b, f, oofs, None)
    }

    /// Lo mismo; en una rejilla, los que nombran lineas suyas tienen esa zona por contenedor.
    pub fn resolve_oofs_in(&mut self, b: u32, f: &mut Frag, oofs: Vec<Oof>, zones: Option<&GridZones>) -> Vec<Oof> {
        if oofs.is_empty() {
            return oofs;
        }
        let viewport = f.flags & frag_flag::VIEWPORT != 0;
        let mut rest = Vec::new();
        let mut queue = oofs;
        let mut kids = std::mem::take(&mut f.kids).into_vec();
        // Solo se buscan cajas en linea posicionadas si hay alguna.
        let inline = self.t.b(b).seq.iter().any(|s| s.kind == SeqKind::Open && self.t.b(s.bx).is(CB_ABS));
        let mut i = 0;
        while i < queue.len() {
            let o = queue[i];
            i += 1;
            let holder = if inline && !viewport { self.inline_holder(b, o.bx) } else { None };
            let (cb, reverse) = match holder {
                Some(h) => (self.inline_cb(f, h).unwrap_or_else(|| f.padding_box()), rtl(&self.t.b(h).style)),
                None if viewport => (f.padding_box(), false),
                None if self.contains_oof(b, o.bx) => {
                    let own = zones.and_then(|z| z.of(&self.t.b(o.bx).style, f.padding_box()));
                    (own.unwrap_or_else(|| f.padding_box()), rtl(&self.t.b(b).style))
                }
                None => {
                    rest.push(o);
                    continue;
                }
            };
            let mut k = self.place_oof(&o, cb, reverse);
            let fixed = viewport && self.t.b(o.bx).style.layout.position == Position::Fixed;
            if fixed {
                self.f.get_mut(k.frag).flags |= frag_flag::FIXED;
            }
            (k.x, k.y) = (k.x + cb.x, k.y + cb.y);
            let inner = self.f.get(k.frag).oofs();
            queue.extend(inner.iter().map(|n| Oof { x: n.x + k.x, y: n.y + k.y, ..*n }));
            if !fixed {
                f.overflow = self.with_child_overflow(f.overflow, f, &k);
            }
            kids.push(k);
        }
        f.kids = kids.into();
        rest
    }

    /// Caja de relleno que forman los fragmentos de una caja en linea posicionada.
    fn inline_cb(&self, f: &Frag, bx: u32) -> Option<Rect> {
        let l = f.lines.as_ref()?;
        let mut it = l.items.iter().filter(|i| i.bx == bx && matches!(i.kind, ItemKind::Box { .. }));
        let first = it.next()?.rect;
        let last = it.next_back().map_or(first, |i| i.rect);
        let b = crate::engine::style_border(&self.t.b(bx).style);
        let (x, y) = (first.x + b.l, first.y + b.t);
        Some(Rect::new(x, y, (last.right() - b.r - x).max(0.0), (last.bottom() - b.b - y).max(0.0)))
    }

    /// Coloca una caja fuera de flujo en `cb`. `reverse`: su contenedor se escribe de derecha
    /// a izquierda.
    pub fn place_oof(&mut self, o: &Oof, cb: Rect, reverse: bool) -> Link {
        let st = self.st(o.bx);
        let l = &st.layout;
        let m = margins(&st, cb.w);
        let cs = (cb.w, Some(cb.h));
        let kind = self.t.b(o.bx).kind;
        let hor = Axis {
            size: cb.w,
            start: l.left.resolve(cb.w).map(snap),
            end: l.right.resolve(cb.w).map(snap),
            m_start: m.l,
            m_end: m.r,
            fixed: (o.x - cb.x, o.ax),
            reverse,
            align: st.flex.justify_self.kind,
        };
        let ver = Axis {
            size: cb.h,
            start: l.top.resolve(cb.h).map(snap),
            end: l.bottom.resolve(cb.h).map(snap),
            m_start: m.t,
            m_end: m.b,
            fixed: (o.y - cb.y, o.ay),
            reverse: false,
            align: st.flex.align_self.kind,
        };
        let stretches = |a: &Axis| {
            a.start.is_some()
                && a.end.is_some()
                && matches!(a.align, AlignKind::Auto | AlignKind::Normal | AlignKind::Stretch)
                && !matches!(kind, Kind::Replaced | Kind::Table)
        };
        let mut h = self.definite_height(o.bx, cb.w, cs.1);
        if h.is_none() && l.height == Size::Auto && stretches(&ver) {
            let by_ratio = ratio_of(&st).is_some();
            if !by_ratio {
                h = Some(self.clamp_height(o.bx, ver.available(), cb.w, cs.1));
            }
        }
        if kind == Kind::Replaced {
            h = None;
        }
        let avail = hor.available();
        let w = if kind == Kind::Replaced {
            self.replaced_size(o.bx, cb.w, cs.1, avail).0
        } else {
            match (ratio_of(&st), h) {
                (Some(r), Some(h)) if l.width == Size::Auto && !stretches(&hor) => {
                    let w = self.ratio_width(o.bx, &st, h, r, cb.w);
                    self.clamp_width(o.bx, w, cb.w, avail)
                }
                _ => self.used_width(o.bx, avail, !stretches(&hor), cs),
            }
        };
        let frag = self.layout(o.bx, &Constraint::new(w, cb.w, cs.1).height(h));
        let f = self.f.get(frag);
        Link { frag, x: hor.position(f.w), y: ver.position(f.h) }
    }

    /// Fragmento del viewport, con la caja raiz y todo lo que no tiene otro contenedor.
    pub fn viewport(&mut self) -> Frag {
        let root = self.t.root;
        let o = self.t.viewport_overflow;
        let auto = |o| {
            if o == Overflow::Visible { Overflow::Auto } else { o }
        };
        let o = (auto(o.0), auto(o.1));
        // `scrollbar-width` y `scrollbar-gutter` del elemento raiz valen para el viewport.
        let bar = if root != NONE { self.bar_of(&self.t.b(root).style) } else { self.bar };
        let mut gutter = (if o.1 == Overflow::Scroll { bar } else { 0.0 }, if o.0 == Overflow::Scroll { bar } else { 0.0 });
        if root != NONE {
            gutter = Self::initial_gutter(&self.t.b(root).style.clone(), o, bar);
        }
        // Como Blink, que conserva las barras entre pasadas: una pagina larga se coloca ya con las
        // suyas. Empezar sin ellas colocaba dos veces, a dos anchos, todo lo que habia cambiado.
        let fresh = gutter;
        let mut kept = self.kept_bars.0 > 0.0 && o == (Overflow::Auto, Overflow::Auto) && gutter == (0.0, 0.0);
        if kept {
            // Con el ancho de barra de ahora, que el zoom cambia.
            gutter = (bar, if self.kept_bars.1 > 0.0 { bar } else { 0.0 });
        }
        loop {
            let mut f = Frag::new(root, self.vw, self.vh);
            f.flags = frag_flag::VIEWPORT;
            f.gutter = gutter;
            f.overflow = f.padding_box();
            if root != NONE {
                self.place_root(&mut f);
            }
            // Si ya no las pide de sobra se empieza de cero.
            if std::mem::take(&mut kept) && bars_to_keep(&f, (self.vw, self.vh)) != gutter {
                gutter = fresh;
                continue;
            }
            let next = self.scrollbars(&f, o, bar, gutter);
            if next == gutter {
                return f;
            }
            gutter = next;
        }
    }

    fn place_root(&mut self, f: &mut Frag) {
        let root = self.t.root;
        let (vw, vh) = ((self.vw - f.gutter.0).max(0.0), (self.vh - f.gutter.1).max(0.0));
        let st = self.st(root);
        let m = margins(&st, vw);
        let u = m.used();
        let avail = (vw - u.hor()).max(0.0);
        let w = if self.t.b(root).kind == Kind::Replaced {
            self.replaced_size(root, vw, Some(vh), avail).0
        } else {
            self.used_width(root, avail, false, (vw, Some(vh)))
        };
        let mut h = self.definite_height(root, vw, Some(vh));
        if self.quirks {
            self.root_fill = (h.unwrap_or(vh - u.ver()) - self.edges(root, vw).ver()).max(0.0);
        }
        if h.is_none() && self.quirks && self.t.b(root).kind == Kind::Block {
            h = Some((vh - u.ver()).max(0.0));
            let id = self.layout(root, &Constraint::new(w, vw, Some(vh)));
            h = h.map(|h| h.max(self.f.get(id).h));
        }
        let id = self.layout(root, &Constraint::new(w, vw, Some(vh)).height(h));
        let free = vw - w - u.hor();
        let x = match (m.l, m.r) {
            (None, None) => (free / 2.0).max(0.0),
            (None, _) => free.max(0.0),
            _ if rtl(&st) => u.l + free,
            _ => u.l,
        };
        let rel = relative_offset(&st, vw, Some(vh));
        let k = Link { frag: id, x: x + rel.0, y: u.t + rel.1 };
        let mut r = self.visible_overflow(f, &k);
        r.h += u.b.max(0.0);
        f.overflow = f.overflow.union(r);
        f.kids = Box::new([k]);
        let root_frag = self.f.get(id);
        (f.first, f.last) = (root_frag.first, root_frag.last);
        let oofs = root_frag.oofs().iter().map(|o| Oof { x: o.x + k.x, y: o.y + k.y, ..*o }).collect();
        self.resolve_oofs(root, f, oofs);
        // Lo que sobresale por arriba o por la izquierda no es alcanzable.
        let o = f.overflow;
        f.overflow = Rect::new(0.0, 0.0, o.right().max(0.0), o.bottom().max(0.0));
    }
}
