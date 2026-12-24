//! Orden de pintado segun los contextos de apilamiento (CSS 2.1, apendice E, mas `opacity`,
//! transformaciones y demas propiedades que crean contextos).
//!
//! El resultado es una lista plana de [`PaintItem`] en orden, con recortes y transformaciones
//! como pares de apertura y cierre. La geometria va en el espacio de coordenadas abierto en
//! cada momento; al principio, el del viewport, con el desplazamiento ya aplicado.

use crate::Layout;
use crate::classify::has_transform;
use crate::fragment::{Frag, ItemKind, frag_flag};
use crate::geom::{Affine, Rect};
use crate::motion::Motion;
use crate::tree::{Kind, NONE, Part, flag::*};
use rsm_css::ComputedStyle;
use rsm_css::values::*;
use rsm_dom::NodeId;

fn flat(m: &Matrix) -> Affine {
    Affine { a: m[0], b: m[1], c: m[4], d: m[5], e: m[12], f: m[13] }
}

/// La caja a la que se refieren `transform` y `transform-origin` (`transform-box`), en las
/// coordenadas de la de borde: la de contenido con `content-box` o `fill-box`, y si no la de
/// borde (una caja CSS no tiene trazo ni vista).
pub(crate) fn reference_box(st: &ComputedStyle, f: &Frag) -> Rect {
    match st.effects.transform_box {
        TransformBox::ContentBox | TransformBox::FillBox => f.content_box(),
        TransformBox::BorderBox | TransformBox::StrokeBox | TransformBox::ViewBox => Rect::new(0.0, 0.0, f.w, f.h),
    }
}

/// Las transformaciones de una caja cuya caja de referencia es `r`, respecto a su origen.
/// `motion` es su sitio en `offset-path`, que va despues de `scale` y antes de `transform`.
pub(crate) fn local_matrix(st: &ComputedStyle, r: Rect, motion: Option<Motion>) -> Matrix {
    let e = &st.effects;
    let mut m = IDENTITY;
    for op in [&e.translate.0, &e.rotate.0, &e.scale.0].into_iter().flatten() {
        m = multiply(&m, &op.to_matrix(r.w, r.h));
    }
    if let Some(motion) = motion {
        let origin = (r.x + e.transform_origin.x.resolve(r.w), r.y + e.transform_origin.y.resolve(r.h));
        m = multiply(&m, &e.offset_anchor.on_path(motion, (r.x, r.y, r.w, r.h), origin));
    }
    multiply(&m, &e.transform.to_matrix(r.w, r.h))
}

/// Transformacion de una caja cuya caja de referencia es `r`, en las coordenadas de `r`.
pub(crate) fn transform_of(st: &ComputedStyle, r: Rect, motion: Option<Motion>) -> Affine {
    let e = &st.effects;
    let (ox, oy) = (r.x + e.transform_origin.x.resolve(r.w), r.y + e.transform_origin.y.resolve(r.h));
    Affine::translate(ox, oy).then_outer(flat(&local_matrix(st, r, motion))).then_outer(Affine::translate(-ox, -oy))
}

/// A que sigue lo que se pinta cuando se desplaza el documento.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Anchor {
    /// Fijo respecto al viewport.
    Fixed,
    /// `position: sticky` respecto al documento.
    Sticky(crate::query::Sticky),
    /// Sigue una regla que no se puede expresar como una traslacion sencilla.
    Complex,
}

/// Que hay que pintar.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum PaintKind {
    /// Cambia el espacio de coordenadas hasta su `PopTransform`.
    PushTransform(Affine),
    PopTransform,
    /// Recorta a `rect` (la caja de relleno, con los radios interiores de la caja). Un eje sin
    /// recorte llega a [`crate::MAX_LEN`].
    PushClip,
    PopClip,
    /// Grupo con `opacity`, `filter`, `clip-path`, `mix-blend-mode`... de su estilo.
    PushLayer,
    PopLayer,
    /// Hasta su `PopAnchor`, el contenido no se mueve con el documento al desplazarlo. La
    /// geometria ya esta en su sitio: solo hace falta para moverla despues.
    PushAnchor(Anchor),
    PopAnchor,
    /// Fondo del lienzo, tomado de la raiz o del `<body>`. `rect` es el viewport.
    Canvas,
    /// Sombras, fondo y bordes de una caja; `rect` es su caja de borde. Con `on_canvas` el
    /// fondo ya se pinto en el lienzo.
    Box {
        on_canvas: bool,
    },
    /// Trozo de una caja en linea; `open` y `close` indican si tiene sus bordes laterales.
    InlineBox {
        open: bool,
        close: bool,
    },
    /// Tramo de texto: ver [`Layout::glyph_run`].
    Text,
    /// Contenido reemplazado en la caja de contenido.
    Replaced,
    /// Vineta `disc`, `circle` o `square`.
    Symbol,
    /// Puntos suspensivos, o guion si `hyphen`, al final de una linea.
    Extra {
        hyphen: bool,
    },
    /// Bordes colapsados de una tabla: ver [`Layout::collapsed_borders`].
    CollapsedBorders,
    /// Lineas entre columnas de texto: ver [`Layout::column_rules`].
    ColumnRules,
    /// Barras de desplazamiento; `rect` es la caja de relleno con ellas incluidas.
    Scrollbars,
    /// Contorno (`outline`) alrededor de la caja de borde.
    Outline,
}

/// Pinta algo de una caja: no abre ni cierra un grupo.
fn draws(kind: &PaintKind) -> bool {
    use PaintKind::*;
    !matches!(kind, PushTransform(_) | PopTransform | PushClip | PopClip | PushLayer | PopLayer | PushAnchor(_) | PopAnchor | Canvas)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct PaintItem {
    pub kind: PaintKind,
    pub rect: Rect,
    /// Caja de la que sale, para consultar nodo y estilo.
    pub(crate) bx: u32,
    pub(crate) placed: u32,
    /// Elemento de linea, en el texto.
    pub(crate) item: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Blocks,
    Floats,
    Inline,
    Outline,
}

/// Descendiente que se apila por separado: un fragmento o una caja en linea de sus lineas.
#[derive(Clone, Copy)]
struct Entry {
    z: i64,
    /// Orden en el documento: un absoluto esta en el arbol de fragmentos bajo su contenedor.
    order: u32,
    placed: u32,
    /// Posicion en la lista de elementos de linea, o `NONE`.
    item: u32,
}

/// La caja crea un contexto de apilamiento.
fn stacks(st: &ComputedStyle, flags: u32, kind: Kind) -> bool {
    let e = &st.effects;
    let z = st.layout.z_index != AutoInteger::Auto;
    let atomic = kind != Kind::Inline;
    st.top_layer > 0
        || (z && (st.layout.position != Position::Static || flags & ITEM != 0))
        || matches!(st.layout.position, Position::Fixed | Position::Sticky)
        || e.opacity.0 < 1.0
        || !e.filter.is_empty()
        || !e.backdrop_filter.is_empty()
        || e.mix_blend_mode != BlendMode::Normal
        || e.isolation == Isolation::Isolate
        || e.clip_path != ClipPath::None
        || clips(st)
        || masked(st)
        || (atomic && (has_transform(st) || e.perspective != AutoLength::Auto))
        || (atomic && crate::engine::containment(st).any(Contain::LAYOUT | Contain::PAINT))
        || e.will_change.0.iter().any(|w| {
            matches!(
                &*w.0,
                "opacity"
                    | "transform"
                    | "filter"
                    | "z-index"
                    | "position"
                    | "isolation"
                    | "translate"
                    | "rotate"
                    | "scale"
                    | "perspective"
                    | "mix-blend-mode"
                    | "clip-path"
                    | "backdrop-filter"
            ) && (atomic || &*w.0 != "transform")
        })
}

/// `clip` solo recorta a una caja posicionada fuera de flujo.
fn clips(st: &ComputedStyle) -> bool {
    st.effects.clip != Clip::Auto && matches!(st.layout.position, Position::Absolute | Position::Fixed)
}

/// El trozo que `clip` deja ver de una caja cuya caja de borde es `r`, si la recorta.
pub fn clip_rect(st: &ComputedStyle, r: Rect) -> Option<Rect> {
    let Clip::Rect(sides) = &st.effects.clip else { return None };
    if !clips(st) {
        return None;
    }
    let [top, right, bottom, left] = &**sides;
    let (top, left) = (top.resolve(0.0).unwrap_or(0.0), left.resolve(0.0).unwrap_or(0.0));
    let (right, bottom) = (right.resolve(0.0).unwrap_or(r.w), bottom.resolve(0.0).unwrap_or(r.h));
    Some(Rect::new(r.x + left, r.y + top, (right - left).max(0.0), (bottom - top).max(0.0)))
}

/// Tiene alguna mascara.
pub fn masked(st: &ComputedStyle) -> bool {
    st.mask.mask_image.iter().any(|i| *i != Image::None)
}

fn layered(st: &ComputedStyle) -> bool {
    st.effects.isolation == Isolation::Isolate || effects(st)
}

/// Lo que obliga a pintar el elemento en un grupo aparte, sin contar `isolation`: aislar solo
/// cambia algo si dentro hay mezclas.
fn effects(st: &ComputedStyle) -> bool {
    let e = &st.effects;
    e.opacity.0 < 1.0
        || !e.filter.is_empty()
        || !e.backdrop_filter.is_empty()
        || e.mix_blend_mode != BlendMode::Normal
        || e.clip_path != ClipPath::None
        || clips(st)
        || masked(st)
}

struct Painter<'a> {
    l: &'a Layout,
    out: Vec<PaintItem>,
    /// Esquina de cada fragmento en el espacio de su ancestro transformado mas cercano.
    origin: Vec<(f32, f32)>,
    /// Posicion de cada caja en el documento.
    order: Vec<u32>,
    /// Caja cuyo fondo se pinto en el lienzo.
    canvas: u32,
    /// Transformaciones abiertas.
    transforms: usize,
    /// Fragmentos posicionados cuyo bloque contenedor queda fuera de su contexto de
    /// apilamiento (un `fixed` dentro de una caja con `z-index`, un absoluto dentro de una
    /// con `opacity`): por la caja que crea ese contexto.
    escaped: std::collections::HashMap<u32, Vec<u32>>,
    /// Los mismos, por fragmento.
    strays: Vec<bool>,
}

impl<'a> Painter<'a> {
    fn frag(&self, i: u32) -> &'a Frag {
        self.l.frag(i)
    }

    fn push(&mut self, kind: PaintKind, rect: Rect, bx: u32, placed: u32) {
        self.out.push(PaintItem { kind, rect, bx, placed, item: NONE });
    }

    /// Cierra un par; si no contiene nada, desaparece entero.
    fn pop(&mut self, kind: PaintKind) {
        let opens = |k: PaintKind| {
            matches!(
                (k, kind),
                (PaintKind::PushTransform(_), PaintKind::PopTransform)
                    | (PaintKind::PushClip, PaintKind::PopClip)
                    | (PaintKind::PushLayer, PaintKind::PopLayer)
                    | (PaintKind::PushAnchor(_), PaintKind::PopAnchor)
            )
        };
        if self.out.last().is_some_and(|i| opens(i.kind)) {
            self.out.pop();
        } else {
            self.push(kind, Rect::default(), NONE, NONE);
        }
    }

    fn border_box(&self, i: u32) -> Rect {
        let (f, o) = (self.frag(i), self.origin[i as usize]);
        Rect::new(o.0, o.1, f.w, f.h)
    }

    /// Zona a la que recorta su contenido, si lo hace.
    fn clip(&self, i: u32) -> Option<Rect> {
        let f = self.frag(i);
        if f.flags & (frag_flag::VIEWPORT | frag_flag::TABLE_GRID) != 0 {
            return None;
        }
        let o = self.l.overflow_of(f.bx);
        let (cx, cy) = (o.0 != Overflow::Visible, o.1 != Overflow::Visible);
        if !cx && !cy {
            return None;
        }
        let at = self.origin[i as usize];
        let mut r = f.padding_box().shift(at.0, at.1);
        if !cx {
            (r.x, r.w) = (-crate::MAX_LEN, 2.0 * crate::MAX_LEN);
        }
        if !cy {
            (r.y, r.h) = (-crate::MAX_LEN, 2.0 * crate::MAX_LEN);
        }
        Some(r)
    }

    /// El fragmento se pinta en la lista del contexto de apilamiento y no con su padre.
    fn detached(&self, i: u32) -> bool {
        let f = self.frag(i);
        if f.flags & (frag_flag::VIEWPORT | frag_flag::TABLE_GRID) != 0 {
            return false;
        }
        let b = self.l.tree.b(f.bx);
        b.part != Part::Anonymous && (b.style.layout.position != Position::Static || stacks(&b.style, b.flags, b.kind))
    }

    fn real(&self, i: u32) -> bool {
        let f = self.frag(i);
        let b = self.l.tree.b(f.bx);
        f.flags & frag_flag::VIEWPORT != 0 || stacks(&b.style, b.flags, b.kind)
    }

    /// Localiza los fragmentos que se apilan en un contexto que no es el de sus ancestros en
    /// el arbol de fragmentos.
    fn find_strays(&mut self) {
        let g = self.l.geo();
        self.strays = vec![false; g.placed.len()];
        for i in 1..g.placed.len() as u32 {
            // La capa superior se apila en el contexto raiz, que es el suyo en el arbol de
            // fragmentos (su bloque contenedor es el inicial).
            if !self.detached(i) || self.l.tree.b(self.frag(i).bx).style.top_layer > 0 {
                continue;
            }
            // Contexto segun el arbol de fragmentos.
            let mut p = g.placed[i as usize].parent;
            while p != NONE && !self.real(p) {
                p = g.placed[p as usize].parent;
            }
            let near = match p {
                NONE => NONE,
                p if self.frag(p).flags & frag_flag::VIEWPORT != 0 => NONE,
                p => self.frag(p).bx,
            };
            // Y segun el arbol de cajas, que es el que manda.
            let mut b = self.l.tree.b(self.frag(i).bx).parent;
            while b != NONE {
                let x = self.l.tree.b(b);
                if x.kind != Kind::Inline && x.part != Part::Anonymous && stacks(&x.style, x.flags, x.kind) {
                    break;
                }
                b = x.parent;
            }
            if b != near && b != NONE && g.fragments(b).next().is_some() {
                self.strays[i as usize] = true;
                self.escaped.entry(b).or_default().push(i);
            }
        }
    }

    /// Reune los descendientes que se apilan en el contexto de `top`.
    fn collect(&self, top: u32, from_item: u32) -> Vec<Entry> {
        let mut v = Vec::new();
        self.gather(top, from_item, &mut v);
        // Los que viven en otra parte del arbol de fragmentos, con el primer fragmento.
        let bx = self.frag(top).bx;
        let first = from_item == NONE && self.frag(top).flags & frag_flag::VIEWPORT == 0 && self.l.geo().fragments(bx).next() == Some(top);
        for &s in self.escaped.get(&bx).filter(|_| first).into_iter().flatten() {
            let b = self.l.tree.b(self.frag(s).bx);
            let z = match b.style.layout.z_index {
                AutoInteger::Value(v) => i64::from(v),
                AutoInteger::Auto => 0,
            };
            v.push(Entry { z, order: self.order[self.frag(s).bx as usize], placed: s, item: NONE });
            if !self.real(s) {
                self.gather(s, NONE, &mut v);
            }
        }
        v.sort_by_key(|e| (e.z, e.order));
        v
    }

    fn gather(&self, top: u32, from_item: u32, v: &mut Vec<Entry>) {
        let g = self.l.geo();
        // La capa superior va encima de cualquier `z-index`, en el orden en que se entro en ella.
        let z = |st: &ComputedStyle| match st.layout.z_index {
            _ if st.top_layer > 0 => i64::from(i32::MAX) + i64::from(st.top_layer),
            AutoInteger::Value(v) => i64::from(v),
            AutoInteger::Auto => 0,
        };
        let range = match from_item {
            NONE => None,
            i => self.item_range(top, i),
        };
        // El preorden de `placed` es el orden del arbol: los hijos de `i` van detras de `i`.
        let end = g.subtree_end(top);
        let mut i = top;
        while i < end {
            let f = self.frag(i);
            if i != top && range.is_some() && !self.inside(i, top, range) {
                i = g.subtree_end(i);
                continue;
            }
            if i != top && self.strays[i as usize] {
                i = g.subtree_end(i);
                continue;
            }
            if i != top && self.detached(i) {
                let order = self.order[f.bx as usize];
                v.push(Entry { z: z(&self.l.tree.b(f.bx).style), order, placed: i, item: NONE });
                if self.real(i) {
                    i = g.subtree_end(i);
                    continue;
                }
            }
            if let Some(l) = &f.lines {
                let mut k = 0;
                while k < l.items.len() {
                    let it = &l.items[k];
                    k += 1;
                    let at = (k - 1) as u32;
                    if i == top && range.is_some_and(|r| at <= from_item || at >= r.1) {
                        continue;
                    }
                    let ItemKind::Box { items, .. } = it.kind else {
                        continue;
                    };
                    let b = self.l.tree.b(it.bx);
                    let real = stacks(&b.style, b.flags, b.kind);
                    if real || b.style.layout.position != Position::Static {
                        let order = self.order[it.bx as usize];
                        v.push(Entry { z: z(&b.style), order, placed: i, item: at });
                        if real {
                            k += items as usize;
                        }
                    }
                }
            }
            i += 1;
        }
    }

    /// Elementos que abarca la caja en linea `item`: (primero, final).
    fn item_range(&self, placed: u32, item: u32) -> Option<(u32, u32)> {
        let l = self.frag(placed).lines.as_ref()?;
        match l.items.get(item as usize)?.kind {
            ItemKind::Box { items, .. } => Some((item, item + 1 + items)),
            _ => None,
        }
    }

    /// El fragmento `i` esta dentro de una caja atomica de ese tramo de linea.
    fn inside(&self, i: u32, top: u32, range: Option<(u32, u32)>) -> bool {
        let Some((a, z)) = range else { return true };
        let g = self.l.geo();
        if g.placed[i as usize].parent != top {
            return true;
        }
        let f = self.frag(top);
        let Some(l) = &f.lines else { return false };
        let frag = g.placed[i as usize].frag;
        l.items[a as usize..z as usize].iter().any(|k| matches!(k.kind, ItemKind::Atomic { kid } if f.kids[kid as usize].frag == frag))
    }

    /// Recortes de los ancestros de `i` por debajo de `top`, del mas externo al mas interno.
    fn clips_between(&self, i: u32, top: u32) -> Vec<(u32, Rect)> {
        let g = self.l.geo();
        let mut v = Vec::new();
        let mut p = g.placed[i as usize].parent;
        // Un fragmento de otra parte del arbol no esta bajo `top`: le recortan sus contenedores.
        while p != NONE && p != top {
            if let Some(r) = self.clip(p) {
                v.push((p, r));
            }
            p = g.placed[p as usize].parent;
        }
        v.reverse();
        v
    }

    fn entry(&mut self, e: Entry, top: u32) {
        let mut clips = self.clips_between(e.placed, top);
        if e.item != NONE
            && e.placed != top
            && let Some(r) = self.clip(e.placed)
        {
            clips.push((e.placed, r));
        }
        for (p, r) in &clips {
            let bx = self.frag(*p).bx;
            self.push(PaintKind::PushClip, *r, bx, *p);
        }
        if e.item == NONE {
            let real = self.real(e.placed);
            self.layer(e.placed, real);
        } else {
            self.inline_layer(e);
        }
        for _ in &clips {
            self.pop(PaintKind::PopClip);
        }
    }

    /// Caja en linea posicionada o con efectos: se pinta su trozo de la linea.
    fn inline_layer(&mut self, e: Entry) {
        let Some(range) = self.item_range(e.placed, e.item) else {
            return;
        };
        let Some(it) = self.frag(e.placed).lines.as_ref().map(|l| l.items[e.item as usize]) else {
            return;
        };
        let b = self.l.tree.b(it.bx);
        let (real, grouped) = (stacks(&b.style, b.flags, b.kind), layered(&b.style));
        let o = self.origin[e.placed as usize];
        if grouped {
            self.push(PaintKind::PushLayer, it.rect.shift(o.0, o.1), it.bx, e.placed);
        }
        let list = if real { self.collect(e.placed, e.item) } else { Vec::new() };
        for s in list.iter().filter(|s| s.z < 0) {
            self.entry(*s, e.placed);
        }
        self.items(e.placed, range, true);
        for s in list.iter().filter(|s| s.z >= 0) {
            self.entry(*s, e.placed);
        }
        if grouped {
            self.pop(PaintKind::PopLayer);
        }
    }

    /// Entrada del contexto de apilamiento `top`, que recorta con `clip`. Al que no tiene a
    /// `top` entre sus contenedores (un fijo, o un absoluto que sale por encima) no le recorta.
    fn clipped_entry(&mut self, e: Entry, top: u32, clip: Option<Rect>) {
        let Some(r) = clip else { return self.entry(e, top) };
        let g = self.l.geo();
        let mut p = g.placed[e.placed as usize].parent;
        while p != NONE && p != top {
            p = g.placed[p as usize].parent;
        }
        if p == top {
            return self.entry(e, top);
        }
        self.pop(PaintKind::PopClip);
        self.entry(e, top);
        let bx = self.frag(top).bx;
        self.push(PaintKind::PushClip, r, bx, top);
    }

    /// Pinta un fragmento de forma atomica. Con `real` es un contexto de apilamiento.
    fn layer(&mut self, i: u32, real: bool) {
        let (bx, flags) = {
            let f = self.frag(i);
            (f.bx, f.flags)
        };
        let viewport = flags & frag_flag::VIEWPORT != 0;
        let st = self.l.tree.b(bx).style.clone();
        let moved = !viewport && has_transform(&st);
        let anchor = self.anchor(i, flags);
        if let Some(a) = anchor {
            self.push(PaintKind::PushAnchor(a), Rect::default(), bx, i);
        }
        if moved {
            self.transforms += 1;
            let p = self.l.geo().placed[i as usize];
            let at = self.l.offset(self.l.geo(), i);
            let up = if p.parent == NONE { (0.0, 0.0) } else { self.origin[p.parent as usize] };
            let m = Affine::translate(up.0 + at.0, up.1 + at.1).then_outer(transform_of(&st, reference_box(&st, self.frag(i)), self.l.motion(self.l.geo(), i)));
            self.push(PaintKind::PushTransform(m), Rect::default(), bx, i);
        }
        let list = if real { self.collect(i, NONE) } else { Vec::new() };
        // Todo contexto de apilamiento es un grupo aislado: lo que se mezcla dentro
        // (`mix-blend-mode`) lo hace con el, no con lo que hay detras. Sin mezclas dentro,
        // `isolation: isolate` no necesita grupo (asi un video dentro sigue componiendose
        // debajo de la pagina, como en las tarjetas de apple.com).
        let blends = |e: &Entry| self.l.tree.b(self.frag(e.placed).bx).style.effects.mix_blend_mode != BlendMode::Normal;
        let group = !viewport && real && (effects(&st) || list.iter().any(blends));
        if group {
            let r = self.border_box(i);
            self.push(PaintKind::PushLayer, r, bx, i);
        }
        if !viewport {
            self.decorate(i);
        }
        let clip = self.clip(i);
        if let Some(r) = clip {
            self.push(PaintKind::PushClip, r, bx, i);
        }
        for e in list.iter().filter(|e| e.z < 0) {
            self.clipped_entry(*e, i, clip);
        }
        for phase in [Phase::Blocks, Phase::Floats, Phase::Inline, Phase::Outline] {
            self.walk(i, phase);
        }
        for e in list.iter().filter(|e| e.z >= 0) {
            self.clipped_entry(*e, i, clip);
        }
        if clip.is_some() {
            self.pop(PaintKind::PopClip);
        }
        self.finish(i);
        if group {
            self.pop(PaintKind::PopLayer);
        }
        if moved {
            self.transforms -= 1;
            self.pop(PaintKind::PopTransform);
        }
        if anchor.is_some() {
            self.pop(PaintKind::PopAnchor);
        }
    }

    /// Si el fragmento no se mueve con el documento, a que sigue.
    fn anchor(&self, i: u32, flags: u8) -> Option<Anchor> {
        if flags & frag_flag::VIEWPORT != 0 {
            return None;
        }
        let a = if flags & frag_flag::FIXED != 0 {
            Anchor::Fixed
        } else {
            let (rule, _, root) = self.l.sticky_rule(self.l.geo(), i)?;
            if !root {
                return None;
            }
            Anchor::Sticky(rule)
        };
        Some(if self.transforms > 0 { Anchor::Complex } else { a })
    }

    /// Barras de desplazamiento y contorno, que van sobre el contenido.
    fn finish(&mut self, i: u32) {
        let f = self.frag(i);
        let (bx, gutter, border) = (f.bx, f.gutter, f.border);
        let viewport = f.flags & frag_flag::VIEWPORT != 0;
        let r = self.border_box(i);
        let lbox = self.l.tree.b(bx);
        // El `<summary>` del navegador no es un elemento: el contorno de su `<details>` lo rodea a el.
        let summary = lbox.part == Part::Summary;
        let owner = if summary { lbox.parent } else { bx };
        let st = &self.l.tree.b(owner).style;
        let visible = viewport || st.inherited.visibility == Visibility::Visible;
        let outline =
            !viewport && st.surround.outline_style != OutlineStyle::None && (summary || !lbox.raw.iter().any(|&c| self.l.tree.b(c).part == Part::Summary));
        if visible && (gutter.0 > 0.0 || gutter.1 > 0.0) {
            let r = Rect::new(r.x + border.l, r.y + border.t, r.w - border.hor(), r.h - border.ver());
            self.push(PaintKind::Scrollbars, r, bx, i);
        }
        if visible && outline {
            self.push(PaintKind::Outline, r, owner, i);
        }
    }

    /// Fondo y bordes de una caja, y su contenido si es reemplazada.
    fn decorate(&mut self, i: u32) {
        let f = self.frag(i);
        let (bx, flags) = (f.bx, f.flags);
        let b = self.l.tree.b(bx);
        // El envoltorio de una tabla no pinta nada: lo hace su rejilla.
        let wrapper = b.kind == Kind::Table && flags & frag_flag::TABLE_GRID == 0;
        let hide = b.is(CELL)
            && b.style.inherited.empty_cells == EmptyCells::Hide
            && b.style.inherited.border_collapse == BorderCollapse::Separate
            && f.kids.is_empty()
            && f.lines.is_none();
        let plain = b.part == Part::Anonymous && b.kind != Kind::Replaced;
        if wrapper || hide || plain || b.style.inherited.visibility != Visibility::Visible {
            return;
        }
        let (kind, content) = (b.kind, f.content_box());
        let mut r = self.border_box(i);
        if b.is(FIELDSET) {
            // El borde superior pasa por el centro del titulo.
            let first = f.kids.first().map(|k| (self.l.store.get(k.frag), k));
            if let Some((l, _)) = first.filter(|(l, _)| self.l.tree.b(l.bx).is(LEGEND)) {
                let d = ((l.h - f.border.t) / 2.0).max(0.0);
                (r.y, r.h) = (r.y + d, r.h - d);
            }
        }
        if kind == Kind::Symbol {
            return self.push(PaintKind::Symbol, r, bx, i);
        }
        self.push(PaintKind::Box { on_canvas: bx == self.canvas }, r, bx, i);
        if kind == Kind::Replaced {
            let o = self.origin[i as usize];
            self.push(PaintKind::Replaced, content.shift(o.0, o.1), bx, i);
        }
    }

    /// Recorre, con pila propia, lo que se pinta junto con `top` en una fase.
    fn walk(&mut self, top: u32, phase: Phase) {
        enum Step {
            Enter(u32),
            Leave(u32),
        }
        let mut stack = vec![Step::Enter(top)];
        while let Some(s) = stack.pop() {
            let i = match s {
                Step::Enter(i) => i,
                Step::Leave(i) => {
                    if self.clip(i).is_some() {
                        self.pop(PaintKind::PopClip);
                    }
                    if phase == Phase::Outline {
                        self.finish(i);
                    }
                    self.table_borders(i, phase);
                    continue;
                }
            };
            if i != top {
                if phase == Phase::Blocks {
                    self.decorate(i);
                }
                if let Some(r) = self.clip(i) {
                    let bx = self.frag(i).bx;
                    self.push(PaintKind::PushClip, r, bx, i);
                }
                stack.push(Step::Leave(i));
            } else if self.frag(i).flags & frag_flag::TABLE_GRID != 0 {
                stack.push(Step::Leave(i));
            }
            if phase == Phase::Inline {
                let n = self.frag(i).lines.as_ref().map_or(0, |l| l.items.len() as u32);
                self.items(i, (0, n), false);
                self.rules(i);
            }
            let kids = self.l.geo().children(i);
            let first = stack.len();
            for &k in kids {
                if self.detached(k) {
                    continue;
                }
                let f = self.frag(k);
                let b = self.l.tree.b(f.bx);
                if f.flags & frag_flag::TABLE_GRID != 0 {
                    stack.push(Step::Enter(k));
                } else if b.is(FLOAT) {
                    if phase == Phase::Floats {
                        self.layer(k, false);
                    }
                } else if b.is(ITEM | MARKER_OUT) {
                    if phase == Phase::Inline {
                        self.layer(k, false);
                    }
                } else if !b.is(INLINE_LEVEL) {
                    stack.push(Step::Enter(k));
                }
            }
            stack[first..].reverse();
        }
    }

    fn table_borders(&mut self, i: u32, phase: Phase) {
        let f = self.frag(i);
        let some = f.extra.as_ref().is_some_and(|e| !e.edges.is_empty());
        if phase == Phase::Blocks && some {
            let (bx, r) = (f.bx, self.border_box(i));
            self.push(PaintKind::CollapsedBorders, r, bx, i);
        }
    }

    fn rules(&mut self, i: u32) {
        let f = self.frag(i);
        if f.extra.as_ref().is_some_and(|e| !e.rules.is_empty()) {
            let (bx, r) = (f.bx, self.border_box(i));
            self.push(PaintKind::ColumnRules, r, bx, i);
        }
    }

    /// Pinta los elementos de linea `range`. Con `own`, el primero es la caja que se pinta
    /// aparte y no se salta.
    fn items(&mut self, i: u32, range: (u32, u32), own: bool) {
        let o = self.origin[i as usize];
        let mut k = range.0;
        while k < range.1 {
            let at = k;
            k += 1;
            let Some(it) = self.frag(i).lines.as_ref().map(|l| l.items[at as usize]) else {
                return;
            };
            let b = self.l.tree.b(it.bx);
            let visible = b.style.inherited.visibility == Visibility::Visible;
            let kind = match it.kind {
                ItemKind::Box { items, open, close } => {
                    let apart = b.style.layout.position != Position::Static || stacks(&b.style, b.flags, b.kind);
                    if apart && !(own && at == range.0) {
                        k += items;
                        continue;
                    }
                    PaintKind::InlineBox { open, close }
                }
                ItemKind::Text { start, end, .. } if start < end => PaintKind::Text,
                ItemKind::Text { .. } => continue,
                ItemKind::Extra { hyphen } => PaintKind::Extra { hyphen },
                ItemKind::Atomic { kid } => {
                    let c = self.l.geo().child(i, kid);
                    if let Some(c) = c.filter(|&c| !self.detached(c)) {
                        self.layer(c, false);
                    }
                    continue;
                }
            };
            if visible {
                let rect = it.rect.shift(o.0, o.1);
                self.out.push(PaintItem { kind, rect, bx: it.bx, placed: i, item: at });
            }
        }
    }
}

/// Glifo de un tramo: indice en la fuente y posicion de su origen sobre la linea base.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct GlyphPos {
    pub id: u16,
    pub x: f32,
    pub y: f32,
}

/// Tramo de glifos listo para dibujar.
#[derive(Clone)]
pub struct GlyphRun<'a> {
    pub font: &'a crate::FontRef,
    pub glyphs: Vec<GlyphPos>,
    /// Linea base en las coordenadas del elemento de pintura.
    pub baseline: f32,
}

impl Layout {
    /// Lista de pintado con los desplazamientos actuales.
    pub fn paint(&self) -> &[PaintItem] {
        self.painted.get_or_init(|| self.build_paint())
    }

    fn build_paint(&self) -> Vec<PaintItem> {
        let g = self.geo();
        if g.placed.is_empty() {
            return Vec::new();
        }
        let mut origin = Vec::with_capacity(g.placed.len());
        for (i, p) in g.placed.iter().enumerate() {
            let f = self.store.get(p.frag);
            let root = f.flags & (frag_flag::VIEWPORT | frag_flag::TABLE_GRID) != 0;
            if p.parent == NONE || (!root && has_transform(&self.tree.b(f.bx).style)) {
                origin.push((0.0, 0.0));
                continue;
            }
            let (up, d): ((f32, f32), _) = (origin[p.parent as usize], self.offset(g, i as u32));
            origin.push((up.0 + d.0, up.1 + d.1));
        }
        let mut order = vec![0; self.tree.boxes.len()];
        let mut stack: Vec<u32> = (self.tree.root != NONE).then_some(self.tree.root).into_iter().collect();
        let mut n = 0;
        while let Some(b) = stack.pop() {
            order[b as usize] = n;
            n += 1;
            stack.extend(self.tree.b(b).raw.iter().rev());
        }
        // Las cajas de una primera letra no estan entre las hijas de nadie: van con su texto.
        for (&text, l) in &self.tree.letters {
            order[l.bx as usize] = order[text as usize];
            order[l.piece as usize] = order[text as usize];
        }
        let mut p = Painter { l: self, out: Vec::new(), origin, order, canvas: NONE, transforms: 0, escaped: Default::default(), strays: Vec::new() };
        p.find_strays();
        if self.tree.root != NONE {
            p.canvas = self.canvas_source();
            let r = Rect::new(0.0, 0.0, self.viewport.0, self.viewport.1);
            let source = if p.canvas == NONE { self.tree.root } else { p.canvas };
            p.push(PaintKind::Canvas, r, source, NONE);
            p.layer(0, true);
        }
        let turned = self.back_faces();
        if !turned.is_empty() {
            // Sin pintarse tampoco se le puede apuntar.
            p.out.retain(|i| !draws(&i.kind) || !turned.get(i.placed as usize).copied().unwrap_or(false));
        }
        p.out
    }

    /// Caja cuyo fondo cubre el lienzo: la raiz, o el `<body>` si la raiz no tiene.
    fn canvas_source(&self) -> u32 {
        let empty = |b: u32| {
            let bg = &self.tree.b(b).style.background;
            bg.background_image.iter().all(|i| *i == Image::None) && self.tree.b(b).style.resolve_color(&bg.background_color).alpha == 0.0
        };
        if !empty(self.tree.root) {
            return self.tree.root;
        }
        let raw = &self.tree.b(self.tree.root).raw;
        let body = raw.iter().copied().find(|&c| self.tree.body == Some(c));
        body.unwrap_or(self.tree.root)
    }

    pub(crate) fn overflow_of(&self, b: u32) -> (Overflow, Overflow) {
        let x = self.tree.b(b);
        if x.is(OVERFLOW_TO_VIEWPORT) || x.kind == Kind::Inline {
            return (Overflow::Visible, Overflow::Visible);
        }
        let l = &x.style.layout;
        let paint = crate::engine::containment(&x.style).any(Contain::PAINT);
        if x.kind == Kind::Table && !paint {
            // Una tabla solo puede recortar, no desplazar su contenido.
            let cut = |o| matches!(o, Overflow::Hidden | Overflow::Clip);
            let o = if cut(l.overflow_x) && cut(l.overflow_y) { Overflow::Clip } else { Overflow::Visible };
            return (o, o);
        }
        // La contencion de pintura recorta a la caja de relleno, aunque no desplace.
        let cut = |o| if paint && o == Overflow::Visible { Overflow::Clip } else { o };
        (cut(l.overflow_x), cut(l.overflow_y))
    }

    /// Nodo del que sale un elemento de pintura y que parte de el.
    pub fn paint_source(&self, i: &PaintItem) -> Option<(NodeId, Part)> {
        if i.bx == NONE {
            return None;
        }
        let b = self.tree.b(i.bx);
        b.node.map(|n| (n, b.part))
    }

    /// Estilo con el que se pinta. Los colores de enlaces visitados los da
    /// `StyleEngine::visited_colors`.
    pub fn paint_style(&self, i: &PaintItem) -> Option<&ComputedStyle> {
        (i.bx != NONE).then(|| &*self.tree.b(i.bx).style)
    }

    /// Glifos de un elemento [`PaintKind::Text`].
    pub fn glyph_run(&self, i: &PaintItem) -> Option<GlyphRun<'_>> {
        let f = self.frag_at(i.placed)?;
        let l = f.lines.as_ref()?;
        let it = l.items.get(i.item as usize)?;
        let ItemKind::Text { run, start, end } = it.kind else {
            return None;
        };
        let c = self.tree.b(f.bx).inline.as_ref()?;
        let line = l.lines.iter().find(|l| l.items.contains(&i.item))?;
        let r = c.runs.get(run as usize)?;
        let baseline = i.rect.y + it.ascent;
        let mut x = i.rect.x;
        // Con puntos suspensivos el tramo puede empezar despues del principio del rectangulo.
        if r.rtl() {
            let w: f32 = self.advances(c, r, (start, end), line.justify);
            x = i.rect.right() - w;
        }
        let first = c.offsets.partition_point(|o| o.0 < start);
        let mut offs = c.offsets[first..].iter().peekable();
        let mut glyphs = Vec::with_capacity((end - start) as usize);
        for k in start..end {
            let g = c.glyphs[k as usize];
            let (mut dx, mut dy) = (0.0, 0.0);
            if let Some(o) = offs.next_if(|o| o.0 == k) {
                (dx, dy) = (o.1, o.2);
            }
            glyphs.push(GlyphPos { id: g.id, x: x + dx, y: baseline + dy });
            x += g.advance + if c.is_space(r, &g) { line.justify } else { 0.0 };
        }
        Some(GlyphRun { font: self.text.fonts.get(r.font as usize)?, glyphs, baseline })
    }

    /// Centros horizontales de los caracteres de un tramo que llevan marca de `text-emphasis`:
    /// todos menos los espacios y la puntuacion.
    pub fn emphasis_centers(&self, i: &PaintItem) -> Vec<f32> {
        let Some(run) = self.glyph_run(i) else { return Vec::new() };
        let Some((c, r, start, end)) = self.frag_at(i.placed).and_then(|f| {
            let it = f.lines.as_ref()?.items.get(i.item as usize)?;
            let ItemKind::Text { run, start, end } = it.kind else { return None };
            let c = self.tree.b(f.bx).inline.as_ref()?;
            Some((c, c.runs.get(run as usize)?, start, end))
        }) else {
            return Vec::new();
        };
        // Los glifos de un mismo grupo de caracteres comparten marca.
        let mut groups: Vec<(u16, f32, f32)> = Vec::new();
        for (k, at) in (start..end).zip(&run.glyphs) {
            let g = c.glyphs[k as usize];
            match groups.last_mut() {
                Some(last) if last.0 == g.cluster => last.2 += g.advance,
                _ => groups.push((g.cluster, at.x, g.advance)),
            }
        }
        let marked = |cluster: u16| {
            let text = c.text.get((r.start + u32::from(cluster)) as usize..);
            text.and_then(|t| t.chars().next()).is_some_and(takes_emphasis)
        };
        groups.into_iter().filter(|g| marked(g.0)).map(|g| g.1 + g.2 / 2.0).collect()
    }

    /// Bordes colapsados de una tabla: rectangulo, estilo del que se toman color y trazo, y
    /// lado (0 arriba, 1 derecha, 2 abajo, 3 izquierda).
    pub fn collapsed_borders(&self, i: &PaintItem) -> Vec<(Rect, &ComputedStyle, u8)> {
        let Some(e) = self.frag_at(i.placed).and_then(|f| f.extra.as_ref()) else {
            return Vec::new();
        };
        e.edges
            .iter()
            .map(|e| {
                let r = crate::table::edge_rect(e).shift(i.rect.x, i.rect.y);
                (r, &*self.tree.b(e.bx).style, e.side)
            })
            .collect()
    }

    /// Centro y alto de cada linea entre columnas.
    pub fn column_rules(&self, i: &PaintItem) -> Vec<Rect> {
        let Some(f) = self.frag_at(i.placed) else {
            return Vec::new();
        };
        let w = self.tree.b(f.bx).style.misc.column_rule_width.0;
        let c = f.content_box();
        let rules = f.extra.iter().flat_map(|e| &e.rules);
        rules.map(|(x, h)| Rect::new(x - w / 2.0, c.y, w, *h).shift(i.rect.x, i.rect.y)).collect()
    }
}

/// Ni los espacios, ni los controles, ni la puntuacion llevan marca de enfasis (CSS Text
/// Decoration 3, 3.1); los signos que son letras de hecho (`#`, `%`, `&`, `@`) si.
fn takes_emphasis(c: char) -> bool {
    let punct = matches!(c, '\u{2010}'..='\u{2027}' | '\u{2030}'..='\u{205E}' | '\u{3001}'..='\u{3003}' | '\u{3008}'..='\u{3011}'
        | '\u{FF01}'..='\u{FF0F}' | '\u{FF1A}'..='\u{FF1F}' | '\u{00A1}' | '\u{00BF}' | '\u{00AB}' | '\u{00BB}' | '\u{00B7}')
        || (c.is_ascii_punctuation() && !matches!(c, '#' | '%' | '&' | '@'));
    // Los no-caracteres no estan asignados (categoria Cn).
    let unassigned = u32::from(c) & 0xFFFE == 0xFFFE || matches!(c, '\u{FDD0}'..='\u{FDEF}');
    !(c.is_whitespace() || c.is_control() || punct || unassigned)
}
