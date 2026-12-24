//! Consultas de geometria sobre el ultimo layout: las que necesitan los scripts, el
//! desplazamiento y la punteria.

use crate::Layout;
use crate::classify::{has_transform, is_scroller};
use crate::engine::margins;
use crate::fragment::{Frag, ItemKind, frag_flag};
use crate::geom::{Affine, Rect};
use crate::motion::Motion;
use crate::paint::{Anchor, PaintItem, PaintKind, clip_rect, reference_box, transform_of};
use crate::positioned::relative_offset;
use crate::tree::{Kind, NONE, Part, flag::*};
use rsm_css::values::*;
use rsm_dom::{Document, NodeId};

/// Fragmento colocado: posicion respecto a su padre.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Placed {
    pub frag: u32,
    pub parent: u32,
    pub x: f32,
    pub y: f32,
    /// Siguiente fragmento de la misma caja.
    next: u32,
    /// Final de su subarbol en el preorden.
    end: u32,
    /// Primer hijo en `kids`.
    kids: u32,
}

/// Arbol de fragmentos aplanado en preorden. Se construye con la primera consulta.
pub(crate) struct Geometry {
    pub placed: Vec<Placed>,
    kids: Vec<u32>,
    /// Primer fragmento de cada caja.
    of_box: Vec<u32>,
    /// Si es parcial, lo que se miro de cada caja: [`SKIPPED`], [`ON_PATH`] o [`WHOLE`].
    within: Vec<u8>,
}

/// Caja en cuyos fragmentos no se entra.
const SKIPPED: u8 = 0;
/// Caja que contiene a una de las buscadas, o que lo es.
const ON_PATH: u8 = 1;
/// Caja de la que se quiere todo lo de dentro.
const WHOLE: u8 = 2;

impl Geometry {
    /// Coloca el arbol de fragmentos. Con `targets`, solo lo que lleva a los fragmentos de esas
    /// cajas: se entra en los fragmentos de ellas y de las cajas que las contienen, y lo demas
    /// (que no puede contenerlos) se salta. De las que ademas estan en `whole` se coloca todo lo
    /// que tienen dentro.
    pub(crate) fn build(l: &Layout, targets: Option<&[u32]>, whole: &[u32]) -> Self {
        let mut within = Vec::new();
        if let Some(targets) = targets {
            within = vec![SKIPPED; l.tree.boxes.len()];
            let mut up: Vec<u32> = targets.to_vec();
            while let Some(b) = up.pop() {
                if b != NONE && std::mem::replace(&mut within[b as usize], ON_PATH) == SKIPPED {
                    let x = l.tree.b(b);
                    up.extend([x.parent, x.host]);
                }
            }
            for &b in whole {
                within[b as usize] = WHOLE;
            }
        }
        let mut g = Self { placed: Vec::new(), kids: Vec::new(), of_box: vec![NONE; l.tree.boxes.len()], within };
        if l.root == NONE {
            return g;
        }
        let mut last: Vec<u32> = vec![NONE; l.tree.boxes.len()];
        let whole = |g: &Self, frag: u32| g.within.get(l.store.get(frag).bx as usize) == Some(&WHOLE);
        // (fragmento, padre, x, y, hueco en `kids`, si se quiere todo lo de dentro)
        let mut stack = vec![(l.root, NONE, 0.0, 0.0, usize::MAX, whole(&g, l.root))];
        while let Some((frag, parent, x, y, slot, inside)) = stack.pop() {
            let me = g.placed.len() as u32;
            let f = l.store.get(frag);
            let kids = g.kids.len();
            g.placed.push(Placed { frag, parent, x, y, next: NONE, end: me + 1, kids: kids as u32 });
            if slot != usize::MAX {
                g.kids[slot] = me;
            }
            if f.flags & (frag_flag::VIEWPORT | frag_flag::TABLE_GRID) == 0 {
                let b = f.bx as usize;
                match last[b] {
                    NONE => g.of_box[b] = me,
                    p => g.placed[p as usize].next = me,
                }
                last[b] = me;
            }
            g.kids.resize(kids + f.kids.len(), NONE);
            let each = f.kids.iter().enumerate().rev();
            if g.within.is_empty() {
                stack.extend(each.map(|(i, k)| (k.frag, me, k.x, k.y, kids + i, false)));
            } else {
                for (i, k) in each {
                    if inside || g.within[l.store.get(k.frag).bx as usize] != SKIPPED {
                        stack.push((k.frag, me, k.x, k.y, kids + i, inside || whole(&g, k.frag)));
                    }
                }
            }
        }
        // El ultimo descendiente esta en el subarbol del ultimo hijo.
        for i in (1..g.placed.len()).rev() {
            let (end, p) = (g.placed[i].end, g.placed[i].parent as usize);
            g.placed[p].end = g.placed[p].end.max(end);
        }
        g
    }

    /// Tiene todos los fragmentos de esas cajas y sus antecesores.
    fn covers(&self, targets: &[u32]) -> bool {
        targets.iter().all(|&b| self.within.get(b as usize).is_some_and(|&w| w != SKIPPED))
    }

    pub fn fragments(&self, b: u32) -> impl Iterator<Item = u32> {
        let mut i = self.of_box.get(b as usize).copied().unwrap_or(NONE);
        std::iter::from_fn(move || {
            let r = (i != NONE).then_some(i)?;
            i = self.placed[i as usize].next;
            Some(r)
        })
    }

    pub fn subtree_end(&self, i: u32) -> u32 {
        self.placed[i as usize].end
    }

    pub fn children(&self, i: u32) -> &[u32] {
        let a = self.placed[i as usize].kids as usize;
        let b = self.placed.get(i as usize + 1).map_or(self.kids.len(), |p| p.kids as usize);
        // Los hijos de un fragmento se reservan justo al visitarlo, antes que los de nadie mas.
        &self.kids[a..b]
    }

    pub fn child(&self, i: u32, kid: u32) -> Option<u32> {
        self.children(i).get(kid as usize).copied()
    }
}

/// Metricas de desplazamiento de un elemento (`scrollWidth`, `scrollLeft`...).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollMetrics {
    pub width: f32,
    pub height: f32,
    pub left: f32,
    pub top: f32,
    /// Posicion maxima y minima alcanzable en cada eje.
    pub max_left: f32,
    pub max_top: f32,
    pub min_left: f32,
}

/// Lo que hay bajo un punto del viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    /// Nodo de texto si el punto cae sobre un texto; si no, el elemento.
    pub node: NodeId,
    /// Elemento al que va el evento.
    pub element: NodeId,
    pub part: Part,
    /// Punto respecto a la caja de borde del elemento, deshechas las transformaciones.
    pub x: f32,
    pub y: f32,
    /// Esta sobre una barra de desplazamiento de `element`.
    pub scrollbar: bool,
}

impl Layout {
    /// La geometria entera.
    pub(crate) fn geo(&self) -> &Geometry {
        self.geometry.get_or_init(|| Geometry::build(self, None, &[]))
    }

    /// La geometria con la que responder a una consulta sobre esas cajas. La primera tras un
    /// cambio solo coloca lo que lleva a ellas: recorrer el documento entero en cada una costaba
    /// mas que el resto de la pasada. Si despues se pregunta por otras, se coloca todo.
    pub(crate) fn geo_for(&self, targets: &[u32]) -> &Geometry {
        if let Some(g) = self.geometry.get() {
            return g;
        }
        let first = self.partial.get_or_init(|| Geometry::build(self, Some(targets), &[]));
        if first.covers(targets) { first } else { self.geo() }
    }

    pub(crate) fn frag(&self, placed: u32) -> &Frag {
        self.store.get(self.geo().placed[placed as usize].frag)
    }

    pub(crate) fn frag_at(&self, placed: u32) -> Option<&Frag> {
        self.geo().placed.get(placed as usize).map(|p| self.store.get(p.frag))
    }

    /// Desplazamiento actual de un fragmento con scroll propio.
    fn scroll_of(&self, f: &Frag) -> (f32, f32) {
        if f.flags & frag_flag::VIEWPORT != 0 {
            return self.root_scroll;
        }
        if self.scroll.is_empty() {
            return (0.0, 0.0);
        }
        let b = self.tree.b(f.bx);
        if b.part != Part::Element || b.is(OVERFLOW_TO_VIEWPORT) {
            return (0.0, 0.0);
        }
        b.node.and_then(|n| self.scroll.get(&n)).copied().unwrap_or((0.0, 0.0))
    }

    pub(crate) fn frag_in(&self, g: &Geometry, placed: u32) -> &Frag {
        self.store.get(g.placed[placed as usize].frag)
    }

    /// Posicion de un fragmento respecto a su padre, con desplazamientos y `sticky`.
    pub(crate) fn offset(&self, g: &Geometry, i: u32) -> (f32, f32) {
        let p = g.placed[i as usize];
        if p.parent == NONE {
            return (p.x, p.y);
        }
        let f = self.store.get(p.frag);
        let s = self.sticky(g, i);
        let (mut x, mut y) = (p.x + s.0, p.y + s.1);
        if f.flags & frag_flag::FIXED == 0 {
            let d = self.scroll_of(self.store.get(g.placed[p.parent as usize].frag));
            (x, y) = (x - d.0, y - d.1);
        }
        (x, y)
    }

    /// Transformacion de las coordenadas de un fragmento a las del viewport.
    pub(crate) fn to_viewport(&self, g: &Geometry, placed: u32) -> Affine {
        let mut m = Affine::IDENTITY;
        let mut i = placed;
        while i != NONE {
            let p = g.placed[i as usize];
            let f = self.store.get(p.frag);
            if f.flags & (frag_flag::VIEWPORT | frag_flag::TABLE_GRID) == 0 {
                let st = &self.tree.b(f.bx).style;
                if has_transform(st) {
                    m = transform_of(st, reference_box(st, f), self.motion(g, i)).then_outer(m);
                }
            }
            let (dx, dy) = self.offset(g, i);
            m = Affine::translate(dx, dy).then_outer(m);
            i = p.parent;
        }
        m
    }

    /// El sitio en su `offset-path` del fragmento colocado `i`. Su bloque contenedor es el de su
    /// padre, saltando las cajas anonimas.
    pub(crate) fn motion(&self, g: &Geometry, i: u32) -> Option<Motion> {
        let p = g.placed[i as usize];
        let f = self.store.get(p.frag);
        if self.tree.b(f.bx).style.effects.offset_path.is_none() || p.parent == NONE {
            return None;
        }
        let (mut at, mut up) = ((p.x, p.y), p.parent);
        loop {
            let u = g.placed[up as usize];
            let cb = self.store.get(u.frag);
            if u.parent == NONE || self.tree.b(cb.bx).part != Part::Anonymous {
                return self.tree.motion(f, at, cb);
            }
            (at, up) = ((at.0 + u.x, at.1 + u.y), u.parent);
        }
    }

    /// Desplazamiento de una caja `position: sticky` con el scroll actual.
    fn sticky(&self, g: &Geometry, placed: u32) -> (f32, f32) {
        let Some((s, at, _)) = self.sticky_rule(g, placed) else {
            return (0.0, 0.0);
        };
        (s.x.at(at.0), s.y.at(at.1))
    }

    /// Como sigue al scroll una caja `position: sticky`: su regla, el desplazamiento actual
    /// del contenedor y si ese contenedor es el documento.
    pub(crate) fn sticky_rule(&self, g: &Geometry, placed: u32) -> Option<(Sticky, (f32, f32), bool)> {
        let p = g.placed[placed as usize];
        let f = self.store.get(p.frag);
        let b = self.tree.b(f.bx);
        let l = &b.style.layout;
        if l.position != Position::Sticky || f.flags & frag_flag::TABLE_GRID != 0 {
            return None;
        }
        // Posicion dentro del contenido del contenedor con scroll.
        let (mut x, mut y) = (p.x, p.y);
        let mut i = p.parent;
        let mut limit: Option<Rect> = None;
        while i != NONE {
            let q = g.placed[i as usize];
            let c = self.store.get(q.frag);
            let root = c.flags & frag_flag::VIEWPORT != 0;
            let host = self.tree.b(c.bx);
            let part = matches!(host.kind, Kind::Row | Kind::RowGroup);
            if limit.is_none() && !root && !part {
                // Bloque contenedor, visto desde la caja.
                limit = Some(c.content_box().shift(-x, -y));
            }
            if root || (is_scroller(&host.style) && !host.is(OVERFLOW_TO_VIEWPORT)) {
                let (port, s) = (c.padding_box(), self.scroll_of(c));
                let m = margins(&b.style, port.w).used();
                let lim = limit.unwrap_or(Rect::new(-x, -y, c.overflow.w, c.overflow.h));
                let x = StickyAxis {
                    pos: (x, f.w),
                    inset: (l.left.resolve(port.w), l.right.resolve(port.w)),
                    port: (port.x, port.right()),
                    limit: (lim.x + m.l, lim.right() - m.r),
                };
                let y = StickyAxis {
                    pos: (y, f.h),
                    inset: (l.top.resolve(port.h), l.bottom.resolve(port.h)),
                    port: (port.y, port.bottom()),
                    limit: (lim.y + m.t, lim.bottom() - m.b),
                };
                return Some((Sticky { x, y }, s, root));
            }
            (x, y) = (x + q.x, y + q.y);
            i = q.parent;
        }
        None
    }

    /// Desplazamiento `relative` que un bloque recibe de las cajas en linea que parte.
    fn inline_shift(&self, b: u32, cb_w: f32) -> f32 {
        let mut dx = 0.0;
        let mut p = self.tree.b(b).parent;
        while p != NONE && self.tree.b(p).kind == Kind::Inline {
            dx += relative_offset(&self.tree.b(p).style, cb_w, None).0;
            p = self.tree.b(p).parent;
        }
        dx
    }

    /// Cajas de linea que reparten una caja en linea o de texto.
    fn line_hosts(&self, b: u32) -> (u32, Vec<u32>) {
        let host = self.tree.b(b).host;
        if host == NONE {
            return (NONE, Vec::new());
        }
        let h = self.tree.b(host);
        // Con bloques dentro de una caja en linea, sus trozos estan en varias anonimas.
        let split = h.part == Part::Anonymous && h.host != NONE && self.tree.b(h.host).kind == Kind::Block && self.tree.b(b).kind == Kind::Inline;
        let hosts: Vec<u32> = if split {
            self.tree.b(h.host).flow.to_vec()
        } else if !h.is(IFC) {
            h.flow.to_vec()
        } else {
            vec![host]
        };
        (host, hosts)
    }

    /// Rectangulos de una caja en linea o de texto: (fragmento, rectangulo local).
    fn line_rects(&self, g: &Geometry, b: u32, host: u32, hosts: &[u32]) -> Vec<(u32, Rect)> {
        let many = hosts[..] != [host];
        let mut out = Vec::new();
        for &h in hosts {
            let x = self.tree.b(h);
            if many && (x.part != Part::Anonymous || !x.is(IFC)) {
                // Bloque dentro de la caja en linea.
                let mut p = x.parent;
                while p != NONE && p != b && self.tree.b(p).kind == Kind::Inline {
                    p = self.tree.b(p).parent;
                }
                if p == b && !x.is(OOF | FLOAT) {
                    for i in g.fragments(h) {
                        // Cuenta como una linea de todo el ancho del contenedor.
                        let p = g.placed[i as usize];
                        let c = self.frag_in(g, p.parent).content_box();
                        let x = c.x + self.inline_shift(h, c.w) - p.x;
                        let own = relative_offset(&self.tree.b(h).style, c.w, None).1;
                        out.push((i, Rect::new(x, -own, c.w, self.frag_in(g, i).h)));
                    }
                }
                continue;
            }
            for i in g.fragments(h) {
                let Some(l) = &self.frag_in(g, i).lines else {
                    continue;
                };
                let own = l.items.iter().filter(|k| k.bx == b && !matches!(k.kind, ItemKind::Extra { .. } | ItemKind::Atomic { .. }));
                out.extend(own.map(|k| (i, k.rect)));
            }
        }
        out
    }

    /// Rectangulos de un nodo con su fragmento, antes de transformar, y la geometria en la que se
    /// numeran.
    fn local_rects(&self, node: NodeId) -> Option<(&Geometry, Vec<(u32, Rect)>)> {
        let b = self.tree.box_of(node)?;
        if matches!(self.tree.b(b).kind, Kind::Inline | Kind::Text | Kind::Br | Kind::Wbr) && !self.tree.b(b).is(FLOAT | OOF) {
            // Un texto cuya primera letra esta aparte son dos cajas.
            let boxes = self.tree.letters.get(&b).map(|l| l.piece).into_iter().chain([b]);
            let lines: Vec<_> = boxes.map(|b| (b, self.line_hosts(b))).collect();
            let targets: Vec<u32> = lines.iter().flat_map(|(b, (_, hosts))| hosts.iter().chain([b])).copied().collect();
            let g = self.geo_for(&targets);
            return Some((g, lines.iter().flat_map(|(b, (host, hosts))| self.line_rects(g, *b, *host, hosts)).collect()));
        }
        let g = self.geo_for(&[b]);
        let own = |i: u32| {
            let f = self.frag_in(g, i);
            (i, Rect::new(0.0, 0.0, f.w, f.h))
        };
        Some((g, g.fragments(b).map(own).collect()))
    }

    /// `getClientRects()`: un rectangulo por fragmento, en coordenadas del viewport. Tambien
    /// sirve para nodos de texto.
    pub fn client_rects(&self, node: NodeId) -> Vec<Rect> {
        let Some((g, rects)) = self.local_rects(node) else { return Vec::new() };
        rects.into_iter().map(|(i, r)| self.to_viewport(g, i).bounds(r)).collect()
    }

    /// El nodo genero una caja.
    pub fn has_box(&self, node: NodeId) -> bool {
        self.tree.box_of(node).is_some()
    }

    /// Margen usado del lado `side` (0 arriba, 1 derecha, 2 abajo, 3 izquierda), para
    /// `getComputedStyle` cuando el computado es `auto` o un porcentaje: como Chrome, el
    /// porcentaje resuelto y lo que acabo valiendo `auto` junto al contenido de su bloque.
    /// `None` si queda el computado: sin caja, en linea, posicionada o elemento flexible con
    /// `auto`, o con porcentaje en una rejilla.
    pub fn used_margin(&self, node: NodeId, side: usize) -> Option<f32> {
        let b = self.tree.box_of(node)?;
        let x = self.tree.b(b);
        let float = x.is(FLOAT);
        if x.is(OOF) || (!float && matches!(x.kind, Kind::Inline | Kind::Text | Kind::Br | Kind::Wbr)) {
            return None;
        }
        let g = self.geo_for(&[b]);
        let i = g.fragments(b).next()?;
        let p = g.placed[i as usize];
        if p.parent == NONE {
            return None;
        }
        let parent = self.frag_in(g, p.parent);
        let kind = self.tree.b(parent.bx).kind;
        let cb = parent.content_box();
        let m = margins(&x.style, cb.w);
        let set = [m.t, m.r, m.b, m.l][side];
        match (kind, set) {
            (Kind::Block | Kind::Flex, Some(v)) => Some(v),
            (Kind::Block, None) if !float && !x.style.layout.display.is_inline_level() => {
                let left = p.x - cb.x - relative_offset(&x.style, cb.w, None).0;
                Some(match side {
                    1 => cb.w - self.frag_in(g, i).w - left,
                    3 => left,
                    _ => 0.0,
                })
            }
            (Kind::Block | Kind::Grid, None) => Some(0.0),
            _ => None,
        }
    }

    /// Transformacion de las coordenadas de la caja de borde de un nodo a las del viewport, como
    /// [a, b, c, d, e, f].
    pub fn client_transform(&self, node: NodeId) -> Option<[f32; 6]> {
        let (g, rects) = self.local_rects(node)?;
        let (i, r) = *rects.first()?;
        let m = Affine::translate(r.x, r.y).then_outer(self.to_viewport(g, i));
        Some([m.a, m.b, m.c, m.d, m.e, m.f])
    }

    /// Ancho y alto de la caja de borde de un nodo, sin transformaciones: los de todos sus
    /// trozos si va partido. `None` si no tiene caja.
    pub fn border_size(&self, node: NodeId) -> Option<(f32, f32)> {
        let (_, rects) = self.local_rects(node)?;
        rects.iter().map(|(_, r)| *r).reduce(Rect::union).map(|r| (r.w, r.h))
    }

    /// `getBoundingClientRect()`. `None` si el nodo no tiene caja.
    pub fn bounding_client_rect(&self, node: NodeId) -> Option<Rect> {
        let v = self.client_rects(node);
        let full = v.iter().copied().filter(|r| r.w > 0.0 && r.h > 0.0).reduce(Rect::union);
        full.or_else(|| v.first().copied())
    }

    // --- Geometria para `IntersectionObserver` ---

    /// Que ejes recorta la caja del fragmento `f` a su contenido (horizontal, vertical).
    fn clips_axes(&self, f: &Frag) -> (bool, bool) {
        if f.flags & (frag_flag::VIEWPORT | frag_flag::TABLE_GRID) != 0 {
            return (false, false);
        }
        let o = self.overflow_of(f.bx);
        (o.0 != Overflow::Visible, o.1 != Overflow::Visible)
    }

    /// El rectangulo de `node` como raiz (`root`) de un observador, en coordenadas del viewport:
    /// si recorta su contenido, la caja de relleno sin barras; si no, la de borde. `None` si no
    /// tiene caja.
    pub fn intersection_root_rect(&self, node: NodeId) -> Option<Rect> {
        let b = self.tree.box_of(node)?;
        let g = self.geo_for(&[b]);
        if let Some(i) = g.fragments(b).next()
            && self.clips_axes(self.frag_in(g, i)) != (false, false)
        {
            return Some(self.to_viewport(g, i).bounds(self.frag_in(g, i).padding_box()));
        }
        self.bounding_client_rect(node)
    }

    /// Recorta `r`, en coordenadas del viewport, con las cajas que recortan a `node` por debajo de
    /// `root` (`None`: el viewport), subiendo por sus bloques contenedores: un absoluto escapa de
    /// las que no lo contienen. Tocarse por un borde cuenta. `None` si `root` no es uno de esos
    /// bloques; `Some(None)` si no queda nada. Con `inside`, `r` es de algo sin caja que esta dentro
    /// de la de `node` (una forma de su `<svg>`): esa tambien recorta, y puede ser la raiz.
    /// `grow(ancho, alto)` da lo que crece por cada lado (arriba, derecha, abajo, izquierda) la
    /// caja de cada contenedor con desplazamiento que recorta (`scrollMargin`).
    pub fn clip_to_root(&self, node: NodeId, inside: bool, root: Option<NodeId>, mut r: Rect, grow: &dyn Fn(f32, f32) -> [f32; 4]) -> Option<Option<Rect>> {
        let b = self.tree.box_of(node)?;
        // Una caja en linea no tiene fragmento propio: la recorta tambien el bloque de sus lineas.
        let (g, rects) = self.local_rects(node)?;
        let Some(&(i, _)) = rects.first() else {
            return Some(Some(r));
        };
        let mut p = if !inside && self.frag_in(g, i).bx == b { g.placed[i as usize].parent } else { i };
        // Una raiz en linea no aparece en la cadena de bloques: se da por contenido.
        let inline_root = root.and_then(|n| self.tree.box_of(n)).is_some_and(|b| self.tree.b(b).kind == Kind::Inline);
        let mut kept = Some(r);
        while p != NONE {
            let f = self.frag_in(g, p);
            if root.is_some() && self.tree.b(f.bx).node == root {
                return Some(kept);
            }
            let (cx, cy) = self.clips_axes(f);
            if (cx || cy) && kept.is_some() {
                let mut c = self.to_viewport(g, p).bounds(f.padding_box());
                let o = self.overflow_of(f.bx);
                if [o.0, o.1].iter().any(|o| !matches!(o, Overflow::Visible | Overflow::Clip)) {
                    let m = grow(c.w, c.h);
                    c = Rect::new(c.x - m[3], c.y - m[0], (c.w + m[1] + m[3]).max(0.0), (c.h + m[0] + m[2]).max(0.0));
                }
                let (x0, x1) = if cx { (r.x.max(c.x), r.right().min(c.right())) } else { (r.x, r.right()) };
                let (y0, y1) = if cy { (r.y.max(c.y), r.bottom().min(c.bottom())) } else { (r.y, r.bottom()) };
                if x1 >= x0 && y1 >= y0 {
                    r = Rect::new(x0, y0, x1 - x0, y1 - y0);
                    kept = Some(r);
                } else {
                    kept = None;
                }
            }
            p = g.placed[p as usize].parent;
        }
        (root.is_none() || inline_root).then_some(kept)
    }

    // --- offset*, client*, scroll* ---

    /// Posicion en el documento sin transformaciones ni desplazamientos.
    fn page_position(&self, g: &Geometry, i: u32, r: Rect) -> (f32, f32) {
        let (mut x, mut y) = (r.x, r.y);
        let mut i = i;
        while i != NONE {
            let p = g.placed[i as usize];
            (x, y) = (x + p.x, y + p.y);
            i = p.parent;
        }
        (x, y)
    }

    /// `offsetParent`.
    pub fn offset_parent(&self, doc: &Document, node: NodeId) -> Option<NodeId> {
        let b = self.tree.b(self.tree.box_of(node)?);
        let is = |n: NodeId, names: &[&str]| doc.element(n).is_some_and(|e| names.iter().any(|t| e.is_html(t)));
        if is(node, &["html", "body"]) || b.style.layout.position == Position::Fixed {
            return None;
        }
        let fixed = b.style.layout.position != Position::Static;
        doc.ancestors(node).find(|&a| {
            let Some(p) = self.tree.box_of(a) else {
                return false;
            };
            is(a, &["body"]) || self.tree.b(p).is(CB_ABS) || (!fixed && is(a, &["td", "th", "table"]))
        })
    }

    /// `offsetLeft`, `offsetTop`, `offsetWidth` y `offsetHeight`, sin redondear.
    pub fn offset_rect(&self, doc: &Document, node: NodeId) -> Option<Rect> {
        let (g, rects) = self.local_rects(node)?;
        let (first, r) = *rects.first()?;
        let all = rects.iter().map(|(i, r)| {
            let (x, y) = self.page_position(g, *i, *r);
            Rect::new(x, y, r.w, r.h)
        });
        let all = all.reduce(Rect::union)?;
        let (mut x, mut y) = self.page_position(g, first, r);
        let parent = self.offset_parent(doc, node);
        if let Some(p) = parent
            && !doc.element(p).is_some_and(|e| e.is_html("body"))
            && let Some((g, rects)) = self.local_rects(p)
            && let Some((i, r)) = rects.first()
        {
            let o = self.page_position(g, *i, *r);
            let border = self.frag_in(g, *i).border;
            (x, y) = (x - o.0 - border.l, y - o.1 - border.t);
        }
        Some(Rect::new(x, y, all.w, all.h))
    }

    /// Fragmento principal de la caja de bloque de un elemento.
    fn block_frag(&self, node: NodeId) -> Option<&Frag> {
        let b = self.tree.box_of(node)?;
        if self.tree.b(b).kind == Kind::Inline {
            return None;
        }
        let g = self.geo_for(&[b]);
        let i = g.fragments(b).next()?;
        Some(self.frag_in(g, i))
    }

    fn is_root(&self, node: NodeId) -> bool {
        self.tree.root != NONE && self.tree.b(self.tree.root).node == Some(node)
    }

    /// `clientLeft`, `clientTop`, `clientWidth` y `clientHeight`. Para la raiz, el viewport sin
    /// sus barras. Cero en las cajas en linea.
    pub fn client_rect(&self, node: NodeId) -> Rect {
        if self.is_root(node) && self.root != NONE {
            return self.store.get(self.root).padding_box();
        }
        self.block_frag(node).map_or(Rect::default(), Frag::padding_box)
    }

    fn scroll_metrics_of(&self, f: &Frag, at: (f32, f32), rtl: bool) -> ScrollMetrics {
        let p = f.padding_box();
        // Lo de un elemento reemplazado no se desborda: sin esto contaba su borde.
        let o = if self.tree.b(f.bx).kind == Kind::Replaced { p } else { f.overflow };
        // Hacia el principio de la escritura no se puede desplazar.
        let (left, right) = if rtl { (o.x.min(p.x), p.right()) } else { (p.x, o.right().max(p.right())) };
        let (width, height) = (right - left, (o.bottom() - p.y).max(p.h));
        let range = (width - p.w).max(0.0);
        ScrollMetrics {
            width,
            height,
            left: at.0,
            top: at.1,
            max_left: if rtl { 0.0 } else { range },
            max_top: (height - p.h).max(0.0),
            min_left: if rtl { -range } else { 0.0 },
        }
    }

    /// `scrollWidth`, `scrollHeight`, `scrollLeft`, `scrollTop` y sus limites. Para la raiz,
    /// los del documento.
    pub fn scroll_metrics(&self, node: NodeId) -> ScrollMetrics {
        if self.is_root(node) && self.root != NONE {
            let f = self.store.get(self.root);
            let mut m = self.scroll_metrics_of(f, self.root_scroll, false);
            // La direccion del documento sale del `<body>` si lo hay, como en Chrome (Writing
            // Modes 3, 8): `<html dir=rtl>` con `<body dir=ltr>` se desplaza hacia la derecha.
            if crate::engine::rtl(&self.tree.b(self.tree.body.unwrap_or(self.tree.root)).style) {
                // De derecha a izquierda, lo que sobresale por la derecha (el principio) no se
                // alcanza desplazando. Lo que sobresale por la izquierda tampoco, de momento: el
                // documento solo se desplaza hacia valores positivos (ver docs/estado).
                m.width = f.padding_box().w;
                m.max_left = 0.0;
            }
            return m;
        }
        let Some(f) = self.block_frag(node) else {
            return ScrollMetrics::default();
        };
        let at = self.scroll.get(&node).copied().unwrap_or_default();
        self.scroll_metrics_of(f, at, crate::engine::rtl(&self.tree.b(f.bx).style))
    }

    /// Elementos que muestran solo una parte de su contenido y pueden desplazarla, sin contar
    /// el documento.
    pub fn scroll_boxes(&self) -> Vec<NodeId> {
        let boxes = self.tree.boxes.iter().filter(|b| {
            b.part == Part::Element
                && !b.is(OVERFLOW_TO_VIEWPORT)
                && (matches!(b.style.layout.overflow_x, Overflow::Auto | Overflow::Scroll)
                    || matches!(b.style.layout.overflow_y, Overflow::Auto | Overflow::Scroll))
        });
        let moves = |n: &NodeId| {
            let m = self.scroll_metrics(*n);
            m.max_top > 0.5 || m.max_left - m.min_left > 0.5
        };
        boxes.filter_map(|b| b.node).filter(|n| !self.is_root(*n)).filter(moves).collect()
    }

    /// A que sigue un elemento cuando se desplaza el documento; `None` si se mueve con el.
    pub fn anchor_of(&self, node: NodeId) -> Option<Anchor> {
        let (g, rects) = self.local_rects(node)?;
        let mut i = rects.first()?.0;
        while i != NONE {
            let p = g.placed[i as usize];
            if p.parent != NONE {
                if self.store.get(p.frag).flags & frag_flag::FIXED != 0 {
                    return Some(Anchor::Fixed);
                }
                if let Some((rule, _, true)) = self.sticky_rule(g, i) {
                    return Some(Anchor::Sticky(rule));
                }
            }
            i = p.parent;
        }
        None
    }

    /// Desplaza un elemento (o el documento, si es la raiz) y devuelve la posicion final, ya
    /// acotada. No exige volver a colocar nada.
    pub fn set_scroll(&mut self, node: NodeId, left: f32, top: f32) -> (f32, f32) {
        let m = self.scroll_metrics(node);
        let fix = |v: f32| if v.is_finite() { v } else { 0.0 };
        let at = (fix(left).clamp(m.min_left, m.max_left), fix(top).clamp(0.0, m.max_top));
        if self.is_root(node) {
            self.put_scroll(node, at);
        } else {
            let scrolls = self.block_frag(node).map(|f| {
                let b = self.tree.b(f.bx);
                is_scroller(&b.style) && !b.is(OVERFLOW_TO_VIEWPORT)
            });
            if scrolls != Some(true) {
                // Con caja y sin desplazar pierde el que tuviera, como en Chrome.
                if scrolls == Some(false) && self.scroll.remove(&node).is_some() {
                    self.painted.take();
                }
                return (0.0, 0.0);
            }
            self.put_scroll(node, at);
        }
        self.painted.take();
        at
    }

    /// Guarda un desplazamiento que ya esta en su rango, de la raiz o de un contenedor.
    pub(crate) fn put_scroll(&mut self, node: NodeId, at: (f32, f32)) {
        if self.is_root(node) {
            self.root_scroll = at;
        } else if at == (0.0, 0.0) {
            self.scroll.remove(&node);
        } else {
            self.scroll.insert(node, at);
        }
        self.painted.take();
    }

    /// Como [`Layout::scroll_metrics`], con una geometria ya construida que tiene la caja.
    pub(crate) fn scroll_metrics_in(&self, g: &Geometry, node: NodeId) -> ScrollMetrics {
        if self.is_root(node) {
            return self.scroll_metrics(node);
        }
        let Some(i) = self.tree.box_of(node).and_then(|b| g.fragments(b).next()) else {
            return ScrollMetrics::default();
        };
        let f = self.frag_in(g, i);
        let at = self.scroll.get(&node).copied().unwrap_or_default();
        self.scroll_metrics_of(f, at, crate::engine::rtl(&self.tree.b(f.bx).style))
    }

    /// Devuelve a su rango los desplazamientos tras un cambio de tamano del contenido.
    pub(crate) fn clamp_scrolls(&mut self) {
        let root = self.tree.root;
        if root != NONE && self.root_scroll != (0.0, 0.0) {
            let m = self.scroll_metrics_of(self.store.get(self.root), (0.0, 0.0), false);
            let s = self.root_scroll;
            self.root_scroll = (s.0.clamp(0.0, m.max_left), s.1.clamp(0.0, m.max_top));
        }
        if !self.scroll.is_empty() {
            // Una geometria de usar y tirar, solo con lo que lleva a las cajas desplazadas: la de
            // las consultas queda para quien pregunte despues.
            let boxes: Vec<u32> = self.scroll.keys().filter_map(|&n| self.tree.box_of(n)).collect();
            let g = Geometry::build(self, Some(&boxes), &[]);
            let now: Vec<(NodeId, (f32, f32))> = self.scroll.iter().map(|(n, s)| (*n, *s)).collect();
            for (n, (x, y)) in now {
                // Sin caja que medir conserva el que tenia.
                let frag = self.tree.box_of(n).filter(|&b| self.tree.b(b).kind != Kind::Inline).and_then(|b| g.fragments(b).next());
                let Some(f) = frag.map(|i| self.frag_in(&g, i)) else {
                    continue;
                };
                let b = self.tree.b(f.bx);
                let at = (is_scroller(&b.style) && !b.is(OVERFLOW_TO_VIEWPORT)).then(|| {
                    let m = self.scroll_metrics_of(f, (x, y), crate::engine::rtl(&b.style));
                    (x.clamp(m.min_left, m.max_left), y.clamp(0.0, m.max_top))
                });
                match at.filter(|&at| at != (0.0, 0.0)) {
                    Some(at) => _ = self.scroll.insert(n, at),
                    None => _ = self.scroll.remove(&n),
                }
            }
        }
        self.resnap();
    }

    // --- Punteria ---

    /// Elemento bajo un punto del viewport. Respeta apilamiento, recortes, transformaciones,
    /// `pointer-events` y `visibility`.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<Hit> {
        let mut found: Option<(&PaintItem, (f32, f32))> = None;
        self.hits(x, y, |i, p| found = Some((i, p)));
        let Some((i, p)) = found else {
            // Fuera de toda caja, el evento es de la raiz.
            let node = self.root_at(x, y)?;
            return Some(Hit { node, element: node, part: Part::Element, x, y, scrollbar: false });
        };
        let b = self.tree.b(i.bx);
        let node = b.node?;
        let element = self.item_element(i)?;
        let part = match b.part {
            Part::Anonymous if b.parent != NONE => self.tree.b(b.parent).part,
            // La primera letra de un texto es parte de el.
            Part::FirstLetter if b.kind == Kind::Text => Part::Text,
            p => p,
        };
        Some(Hit { node, element, part, x: p.0 - i.rect.x, y: p.1 - i.rect.y, scrollbar: i.kind == PaintKind::Scrollbars })
    }

    /// Los elementos con una caja bajo un punto del viewport, el de encima primero y la raiz al
    /// final (`elementsFromPoint`).
    pub fn elements_at(&self, x: f32, y: f32) -> Vec<NodeId> {
        let mut all = Vec::new();
        self.hits(x, y, |i, _| all.extend(self.tree.b(i.bx).node.and(self.item_element(i))));
        all.reverse();
        all.extend(self.root_at(x, y));
        let mut seen = std::collections::HashSet::new();
        all.retain(|&n| seen.insert(n));
        all
    }

    /// El elemento raiz, si el punto cae en el viewport.
    fn root_at(&self, x: f32, y: f32) -> Option<NodeId> {
        let r = (self.tree.root != NONE).then(|| self.tree.b(self.tree.root))?;
        let inside = x >= 0.0 && y >= 0.0 && x < self.viewport.0 && y < self.viewport.1;
        r.node.filter(|_| inside)
    }

    /// El elemento de lo pintado: el de un texto es el que lo contiene.
    fn item_element(&self, i: &PaintItem) -> Option<NodeId> {
        let b = self.tree.b(i.bx);
        match b.part {
            Part::Text if b.parent != NONE => self.element_of(b.parent),
            _ => self.element_of(i.bx),
        }
    }

    /// Lo pintado que recibe el puntero en un punto, de abajo arriba.
    fn hits<'a>(&'a self, x: f32, y: f32, mut found: impl FnMut(&'a PaintItem, (f32, f32))) {
        // Punto en cada espacio de coordenadas abierto; `None` si la transformacion lo anula.
        let mut spaces = vec![Some((x, y))];
        // Recortes abiertos que dejan fuera el punto.
        let mut outside = 0usize;
        let mut clips: Vec<bool> = Vec::new();
        // Y lo mismo con los grupos, que recortan si su caja tiene `clip`.
        let mut groups: Vec<bool> = Vec::new();
        for i in self.paint() {
            let at = spaces.last().copied().flatten();
            match i.kind {
                PaintKind::PushTransform(m) => {
                    spaces.push(at.and_then(|p| m.inverse().map(|m| m.apply(p.0, p.1))));
                    continue;
                }
                PaintKind::PopTransform => {
                    spaces.pop();
                    continue;
                }
                PaintKind::PushClip => {
                    let out = !at.is_some_and(|p| self.in_rounded(i, i.rect, p, true));
                    clips.push(out);
                    outside += usize::from(out);
                    continue;
                }
                PaintKind::PopClip => {
                    outside -= usize::from(clips.pop().unwrap_or(false));
                    continue;
                }
                PaintKind::PushLayer => {
                    let shown = (i.bx != NONE).then(|| clip_rect(&self.tree.b(i.bx).style, i.rect)).flatten();
                    let out = shown.is_some_and(|r| !at.is_some_and(|p| r.contains(p.0, p.1)));
                    groups.push(out);
                    outside += usize::from(out);
                    continue;
                }
                PaintKind::PopLayer => {
                    outside -= usize::from(groups.pop().unwrap_or(false));
                    continue;
                }
                _ => {}
            }
            let Some(p) = at.filter(|_| outside == 0) else {
                continue;
            };
            let target = match i.kind {
                // Como en Chrome, entre las celdas se apunta a la tabla y no a la fila.
                PaintKind::Box { .. } if matches!(self.tree.b(i.bx).kind, Kind::Row | Kind::RowGroup | Kind::Col | Kind::ColGroup) => false,
                PaintKind::Box { .. } | PaintKind::InlineBox { .. } => self.in_rounded(i, i.rect, p, false),
                PaintKind::Text | PaintKind::Symbol | PaintKind::Scrollbars => i.rect.contains(p.0, p.1),
                _ => false,
            };
            if !target || i.bx == NONE {
                continue;
            }
            let st = &self.tree.b(i.bx).style;
            let bar = i.kind == PaintKind::Scrollbars;
            if bar {
                let f = self.frag_at(i.placed);
                let g = f.map_or((0.0, 0.0), |f| f.gutter);
                if p.0 < i.rect.right() - g.0 && p.1 < i.rect.bottom() - g.1 {
                    continue;
                }
            }
            if st.inherited.pointer_events != PointerEvents::None {
                found(i, p);
            }
        }
    }

    fn element_of(&self, b: u32) -> Option<NodeId> {
        let mut b = b;
        while b != NONE {
            let x = self.tree.b(b);
            if !matches!(x.part, Part::Text | Part::FirstLetter) {
                return x.node;
            }
            b = x.parent;
        }
        None
    }

    /// El punto esta dentro del rectangulo con las esquinas redondeadas de la caja.
    fn in_rounded(&self, i: &PaintItem, r: Rect, p: (f32, f32), inner: bool) -> bool {
        if !r.contains(p.0, p.1) {
            return false;
        }
        if i.bx == NONE || r.w > crate::MAX_LEN || r.h > crate::MAX_LEN {
            return true;
        }
        let s = &self.tree.b(i.bx).style.surround;
        let radii = [&s.border_top_left_radius, &s.border_top_right_radius, &s.border_bottom_right_radius, &s.border_bottom_left_radius];
        if radii.iter().all(|r| r.x.is_zero() || r.y.is_zero()) {
            return true;
        }
        let f = self.frag_at(i.placed).filter(|_| inner);
        let b = f.map(|f| f.border).unwrap_or_default();
        let insets = [(b.l, b.t), (b.r, b.t), (b.r, b.b), (b.l, b.b)];
        let (w, h) = (r.w + b.hor(), r.h + b.ver());
        let mut v = [(0.0f32, 0.0f32); 4];
        for (o, q) in v.iter_mut().zip(radii) {
            *o = (q.x.resolve_non_negative(w), q.y.resolve_non_negative(h));
        }
        // Los radios que no caben se reducen todos en la misma proporcion.
        let k = [w / (v[0].0 + v[1].0), w / (v[2].0 + v[3].0), h / (v[0].1 + v[3].1), h / (v[1].1 + v[2].1)].into_iter().fold(1.0f32, f32::min);
        (0..4).all(|c| {
            let (rx, ry) = ((v[c].0 * k - insets[c].0).max(0.0), (v[c].1 * k - insets[c].1).max(0.0));
            let dx = if c == 0 || c == 3 { r.x + rx - p.0 } else { p.0 - (r.right() - rx) };
            let dy = if c < 2 { r.y + ry - p.1 } else { p.1 - (r.bottom() - ry) };
            dx <= 0.0 || dy <= 0.0 || (dx / rx).powi(2) + (dy / ry).powi(2) <= 1.0
        })
    }

    // --- Contenedores de consultas ---

    /// Contenedores `@container` cuyo tamano cambio desde la ultima llamada, con el ancho y el
    /// alto de su caja de contenido. Hay que pasarlos a `StyleEngine::set_container_size`,
    /// recalcular estilos y volver a llamar a [`Layout::update`] hasta que no haya ninguno.
    pub fn take_container_changes(&mut self) -> Vec<(NodeId, (f32, f32))> {
        let mut out = Vec::new();
        for &b in &self.tree.containers {
            let Some(n) = self.tree.b(b).node else {
                continue;
            };
            if let Some(f) = self.block_frag(n) {
                let c = f.content_box();
                out.push((n, (c.w, c.h)));
            }
        }
        out.retain(|(n, s)| self.container_sizes.insert(*n, *s) != Some(*s));
        let live = &self.tree;
        self.container_sizes.retain(|n, _| live.box_of(*n).is_some());
        out.sort_unstable_by_key(|e| e.0);
        out
    }

    /// Tamanos usados de las pistas de una rejilla: (columnas, filas).
    pub fn grid_tracks(&self, node: NodeId) -> Option<(&[f32], &[f32])> {
        let t = self.block_frag(node)?.extra.as_ref()?.tracks.as_ref()?;
        Some((&t.0, &t.1))
    }
}

/// Regla `position: sticky` de un eje. `pos` es (posicion, longitud); `inset`, las distancias
/// pedidas a cada borde; `port`, la zona visible sin desplazar; `limit`, el contenedor visto
/// desde la caja.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct StickyAxis {
    pos: (f32, f32),
    inset: (Option<f32>, Option<f32>),
    port: (f32, f32),
    limit: (f32, f32),
}

impl StickyAxis {
    /// Cuanto se aparta la caja de su sitio con ese scroll.
    pub fn at(&self, scroll: f32) -> f32 {
        let port = (self.port.0 + scroll, self.port.1 + scroll);
        stick(self.pos, self.inset, port, self.limit)
    }
}

/// Regla completa de una caja `position: sticky`.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Sticky {
    pub x: StickyAxis,
    pub y: StickyAxis,
}

/// Desplazamiento `sticky` en un eje. `pos` es (posicion, longitud); `inset`, las distancias
/// pedidas a cada borde; `port`, la zona visible; `limit`, el contenedor visto desde la caja.
fn stick(pos: (f32, f32), inset: (Option<f32>, Option<f32>), port: (f32, f32), limit: (f32, f32)) -> f32 {
    let mut d = 0.0f32;
    if let Some(z) = inset.1 {
        let want = port.1 - z - pos.1 - pos.0;
        d = want.max(limit.0.min(0.0)).min(0.0);
    }
    if let Some(a) = inset.0 {
        let want = port.0 + a - pos.0;
        d = d.max(want.min((limit.1 - pos.1).max(0.0)));
    }
    d
}
