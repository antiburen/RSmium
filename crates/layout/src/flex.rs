//! Cajas flexibles (CSS Flexbox, nivel 1).

use crate::engine::{Engine, Margins, margins, padding, ratio_of, rtl};
use crate::fragment::*;
use crate::geom::{Rect, snap};
use crate::positioned::relative_offset;
use crate::tree::{Kind, flag::*};
use rsm_css::ComputedStyle;
use rsm_css::values::*;
use std::rc::Rc;

/// Ejes de un contenedor flexible.
#[derive(Clone, Copy)]
struct Axes {
    row: bool,
    /// El inicio del eje principal esta a la derecha o abajo.
    main_reverse: bool,
    /// `row-reverse` o `column-reverse`.
    flow_reverse: bool,
    /// El inicio del eje transversal esta a la derecha o abajo.
    cross_reverse: bool,
    wrap: bool,
}

struct Item {
    bx: u32,
    st: Rc<ComputedStyle>,
    m: Margins,
    /// Margenes no automaticos en el eje principal y en el transversal.
    mm: f32,
    cm: f32,
    base: f32,
    /// Borde y relleno en el eje principal.
    edges: f32,
    min: f32,
    max: f32,
    main: f32,
    cross: f32,
    /// Ancho transversal en columnas.
    width: f32,
    align: AlignKind,
    safe: bool,
    frag: u32,
    /// Posicion en el eje principal desde su inicio.
    pos: f32,
    baseline: f32,
}

impl Item {
    fn hypothetical(&self) -> f32 {
        self.base.min(self.max).max(self.min)
    }
}

/// Espacio antes del primer elemento y entre elementos segun `justify-*` o `align-*`, medido
/// desde el inicio del eje. `reverse`: el eje va al reves que la escritura.
pub(crate) fn distribute(a: Align, free: f32, n: usize, reverse: bool) -> (f32, f32) {
    use AlignKind as K;
    let n = n as f32;
    let kind = if free < 0.0 {
        match a.kind {
            K::SpaceBetween | K::Stretch | K::Normal => K::FlexStart,
            K::SpaceAround | K::SpaceEvenly => K::Start,
            _ if a.safe => K::Start,
            k => k,
        }
    } else {
        a.kind
    };
    match kind {
        K::Center => (free / 2.0, 0.0),
        K::FlexEnd => (free, 0.0),
        K::Start | K::Left => (if reverse { free } else { 0.0 }, 0.0),
        K::End | K::Right => (if reverse { 0.0 } else { free }, 0.0),
        K::SpaceBetween if n > 1.0 => (0.0, free / (n - 1.0)),
        K::SpaceAround if n > 0.0 => (free / n / 2.0, free / n),
        K::SpaceEvenly if n > 0.0 => (free / (n + 1.0), free / (n + 1.0)),
        _ => (0.0, 0.0),
    }
}

/// Resuelve `align-self` contra `align-items` del contenedor.
pub(crate) fn self_align(st: &ComputedStyle, parent: &ComputedStyle) -> Align {
    let a = st.flex.align_self;
    let a = if a.kind == AlignKind::Auto {
        parent.flex.align_items
    } else {
        a
    };
    if a.kind == AlignKind::Normal {
        Align {
            kind: AlignKind::Stretch,
            ..a
        }
    } else {
        a
    }
}

impl Engine<'_> {
    fn axes(&self, st: &ComputedStyle) -> Axes {
        let f = &st.flex;
        let old = matches!(
            st.layout.display,
            Display::WebkitBox | Display::WebkitInlineBox
        );
        let dir = match (old, st.misc.box_orient) {
            (true, BoxOrient::Vertical) => FlexDirection::Column,
            (true, _) => FlexDirection::Row,
            _ => f.flex_direction,
        };
        let row = matches!(dir, FlexDirection::Row | FlexDirection::RowReverse);
        let reverse = matches!(
            dir,
            FlexDirection::RowReverse | FlexDirection::ColumnReverse
        );
        let r = rtl(st);
        Axes {
            row,
            main_reverse: reverse != (row && r),
            flow_reverse: reverse,
            cross_reverse: (f.flex_wrap == FlexWrap::WrapReverse) != (!row && r),
            wrap: f.flex_wrap != FlexWrap::Nowrap && !old,
        }
    }

    /// Elementos en flujo, ordenados por `order`.
    pub fn ordered_items(&self, b: u32) -> Vec<u32> {
        let mut v: Vec<u32> = self
            .t
            .b(b)
            .flow
            .iter()
            .copied()
            .filter(|&c| !self.t.b(c).is(OOF))
            .collect();
        let order = |c: u32| self.t.b(c).style.flex.order.0;
        if v.iter().any(|&c| order(c) != 0) {
            v.sort_by_key(|&c| order(c));
        }
        v
    }

    pub fn flex_min_max(&mut self, b: u32) -> (f32, f32) {
        let st = self.st(b);
        let ax = self.axes(&st);
        let gap = st.flex.column_gap.resolve(0.0, 0.0);
        let (mut min, mut max) = (0.0f32, 0.0f32);
        for (i, c) in self.ordered_items(b).into_iter().enumerate() {
            let (mn, mx) = self.outer_contribution(c);
            if !ax.row {
                (min, max) = (min.max(mn), max.max(mx));
                continue;
            }
            let g = if i > 0 { gap } else { 0.0 };
            min = if ax.wrap { min.max(mn) } else { min + mn + g };
            max += mx + g;
        }
        (min, max)
    }

    pub fn flex(&mut self, b: u32, cs: &Constraint) -> Frag {
        let st = self.st(b);
        let o = self.overflow(b);
        let bar = self.bar_of(&st);
        let mut gutter = (
            if o.1 == Overflow::Scroll { bar } else { 0.0 },
            if o.0 == Overflow::Scroll { bar } else { 0.0 },
        );
        loop {
            let f = self.flex_in(b, &st, cs, gutter);
            let next = self.scrollbars(&f, o, bar, gutter);
            if next == gutter {
                return f;
            }
            gutter = next;
        }
    }

    fn flex_in(
        &mut self,
        b: u32,
        st: &Rc<ComputedStyle>,
        cs: &Constraint,
        gutter: (f32, f32),
    ) -> Frag {
        let ax = self.axes(st);
        let (bd, pd) = (self.border(b), padding(st, cs.cb_w));
        let e = bd + pd;
        let w = cs.w.max(e.hor());
        let iw = (w - e.hor() - gutter.0).max(0.0);
        let mut spec = self.spec_height(b, cs);
        if spec.is_none()
            && let Some(r) = ratio_of(st)
        {
            spec = Some(self.ratio_height(b, st, w, r, cs.cb_w));
        }
        let inner = |h: f32| (h - e.ver() - gutter.1).max(0.0);
        let ih = spec.map(inner);
        let cb_h = if cs.soft {
            self.definite_height(b, cs.cb_w, cs.cb_h).map(inner)
        } else {
            ih
        };
        let gaps = (
            st.flex.column_gap.resolve(0.0, iw),
            st.flex.row_gap.resolve(0.0, ih.unwrap_or(0.0)),
        );
        let (main_gap, cross_gap) = if ax.row { gaps } else { (gaps.1, gaps.0) };
        let main = if ax.row { Some(iw) } else { ih };
        let cross = if ax.row { ih } else { Some(iw) };

        let mut items: Vec<Item> = Vec::new();
        for c in self.ordered_items(b) {
            items.push(self.flex_item(c, st, ax, (iw, cb_h), cross));
        }

        // Reparto en lineas.
        let limit = match (ax.row, main) {
            (_, Some(m)) => Some(m),
            _ => self
                .height_value(b, &st.layout.max_height, cs.cb_w, cs.cb_h)
                .map(inner),
        };
        let mut lines: Vec<std::ops::Range<usize>> = Vec::new();
        let (mut from, mut sum) = (0, 0.0);
        for (i, it) in items.iter().enumerate() {
            let outer = it.hypothetical() + it.mm;
            let next = sum + outer + if i > from { main_gap } else { 0.0 };
            if ax.wrap && i > from && limit.is_some_and(|l| next > l + 0.02) {
                lines.push(from..i);
                (from, sum) = (i, outer);
            } else {
                sum = next;
            }
        }
        if from < items.len() {
            lines.push(from..items.len());
        }

        // Tamano principal del contenedor.
        let main = main.unwrap_or_else(|| {
            let total = |r: &std::ops::Range<usize>| {
                let g = main_gap * (r.len().max(1) - 1) as f32;
                items[r.clone()]
                    .iter()
                    .map(|i| i.hypothetical() + i.mm)
                    .sum::<f32>()
                    + g
            };
            let content = lines.iter().map(total).fold(0.0, f32::max);
            let h = content + e.ver() + gutter.1;
            inner(self.clamp_height(b, h, cs.cb_w, cs.cb_h))
        });
        for l in &lines {
            flexible_lengths(&mut items[l.clone()], main, main_gap);
        }

        // Tamano transversal de cada elemento.
        for it in &mut items {
            let con = if ax.row {
                let own = self.definite_height(it.bx, iw, cb_h);
                Constraint::new(it.main, iw, cb_h).height(own)
            } else {
                let soft = cb_h.is_none() && self.definite_height(it.bx, iw, cb_h).is_none();
                Constraint {
                    soft,
                    ..Constraint::new(it.width, iw, cb_h).height(Some(it.main))
                }
            };
            it.frag = self.layout(it.bx, &con);
            let f = self.f.get(it.frag);
            it.cross = if ax.row { f.h } else { f.w };
            if ax.row {
                it.main = f.w;
                let base = if it.align == AlignKind::LastBaseline {
                    f.last
                } else {
                    f.first
                };
                it.baseline = it.m.t.unwrap_or(0.0) + if base.is_nan() { f.h } else { base };
            }
        }

        // Tamano transversal de cada linea.
        let mut sizes: Vec<f32> = Vec::new();
        let mut above: Vec<f32> = Vec::new();
        for l in &lines {
            let (mut size, mut up, mut down) = (0.0f32, 0.0f32, 0.0f32);
            for it in &items[l.clone()] {
                let outer = it.cross + it.cm;
                if ax.row && is_baseline(it) {
                    up = up.max(it.baseline);
                    down = down.max(outer - it.baseline);
                } else {
                    size = size.max(outer);
                }
            }
            sizes.push(size.max(up + down));
            above.push(up);
        }
        if !ax.wrap && !sizes.is_empty() {
            sizes[0] = match cross {
                Some(c) => c,
                None => {
                    let h = sizes[0] + e.ver() + gutter.1;
                    inner(self.clamp_height(b, h, cs.cb_w, cs.cb_h))
                }
            };
        }
        let gap_sum = cross_gap * (lines.len().max(1) - 1) as f32;
        let used: f32 = sizes.iter().sum::<f32>() + gap_sum;
        let cross_size = cross.unwrap_or_else(|| {
            inner(self.clamp_height(b, used + e.ver() + gutter.1, cs.cb_w, cs.cb_h))
        });
        let mut free = cross_size - used;
        let content = st.flex.align_content;
        let (mut at, mut between) = (0.0, 0.0);
        if ax.wrap {
            let wrap_reverse = st.flex.flex_wrap == FlexWrap::WrapReverse;
            if matches!(content.kind, AlignKind::Normal | AlignKind::Stretch) && free > 0.0 {
                let add = free / sizes.len().max(1) as f32;
                sizes.iter_mut().for_each(|s| *s += add);
                free = 0.0;
            }
            (at, between) = distribute(content, free, lines.len(), wrap_reverse);
        }

        // Alineacion y posiciones finales.
        let mut kids = Vec::with_capacity(items.len());
        let (mut first, mut last) = (f32::NAN, f32::NAN);
        for (n, l) in lines.iter().enumerate() {
            let size = sizes[n];
            let line = &mut items[l.clone()];
            justify(line, main, main_gap, justify_content(st, ax), ax);
            let mut line_first = f32::NAN;
            for (i, it) in line.iter_mut().enumerate() {
                let (cs_m, ce_m) = if ax.row {
                    (it.m.t, it.m.b)
                } else {
                    (it.m.l, it.m.r)
                };
                let stretch = it.align == AlignKind::Stretch
                    && cs_m.is_some()
                    && ce_m.is_some()
                    && self.auto_cross(&it.st, ax.row, cb_h);
                if stretch && ax.row {
                    let h = (size - it.cm).max(0.0);
                    let h = snap(self.clamp_height(it.bx, h, iw, cb_h));
                    if (h - it.cross).abs() > 0.001 || self.t.b(it.bx).is(PCT_KIDS) {
                        let con = Constraint::new(it.main, iw, cb_h).height(Some(h));
                        it.frag = self.layout(it.bx, &con);
                        it.cross = h;
                    }
                }
                if stretch && !ax.row && ax.wrap {
                    let w = (size - it.cm).max(0.0);
                    let w = self.clamp_width(it.bx, w, iw, w);
                    let soft = cb_h.is_none();
                    let con = Constraint {
                        soft,
                        ..Constraint::new(w, iw, cb_h)
                    };
                    it.frag = self.layout(it.bx, &con.height(Some(it.main)));
                    it.cross = w;
                }
                let spare = size - it.cross - it.cm;
                let (m0, m1) = if ax.cross_reverse {
                    (ce_m, cs_m)
                } else {
                    (cs_m, ce_m)
                };
                // Posicion desde el inicio transversal de la linea.
                let off = match (m0, m1) {
                    (None, None) => (spare / 2.0).max(0.0),
                    (None, Some(_)) => spare.max(0.0),
                    (Some(a), None) => a,
                    (Some(a), Some(_)) => a + self.cross_offset(it, ax, spare, above[n], st),
                };
                let cpos = at + off;
                let x_main = if ax.main_reverse {
                    main - it.pos - it.main
                } else {
                    it.pos
                };
                let x_cross = if ax.cross_reverse {
                    cross_size - cpos - it.cross
                } else {
                    cpos
                };
                let (x, y) = if ax.row {
                    (x_main, x_cross)
                } else {
                    (x_cross, x_main)
                };
                let rel = relative_offset(&it.st, iw, cb_h);
                let (x, y) = (x + e.l, y + e.t);
                let f = self.f.get(it.frag);
                let base = if f.first.is_nan() { f.h } else { f.first };
                if i == 0 || (ax.row && is_baseline(it) && n == 0 && first.is_nan()) {
                    line_first = y + base;
                }
                kids.push(Link {
                    frag: it.frag,
                    x: x + rel.0,
                    y: y + rel.1,
                });
            }
            if n == 0 {
                first = line_first;
            }
            last = line_first;
            at += size + cross_gap + between;
        }

        let h = match cs.h.or(spec) {
            Some(h) => h.max(e.ver()),
            None => (if ax.row { cross_size } else { main }) + e.ver() + gutter.1,
        };
        let mut f = Frag::new(b, w, h);
        (f.border, f.padding, f.gutter) = (bd, pd, gutter);
        (f.first, f.last) = (first, last);
        f.kids = kids.into();
        let area = Rect::new(e.l, e.t, iw, if ax.row { cross_size } else { main });
        let oofs = self.flex_oofs(b, st, ax, area, &f);
        self.finish_overflow(&mut f);
        if self.scrolls(b) {
            self.scroll_padding(&mut f, pd);
        }
        self.settle_oofs(b, f, oofs)
    }

    /// Coloca los absolutos que contiene `b` y deja el resto para un ancestro.
    pub fn settle_oofs(&mut self, b: u32, mut f: Frag, oofs: Vec<Oof>) -> Frag {
        let rest = self.resolve_oofs(b, &mut f, oofs);
        if !rest.is_empty() {
            f.extra.get_or_insert_with(Default::default).oofs = rest;
        }
        f
    }

    /// Absolutos hijos directos y los pendientes de los elementos.
    fn flex_oofs(&self, b: u32, st: &ComputedStyle, ax: Axes, area: Rect, f: &Frag) -> Vec<Oof> {
        let mut oofs = self.inherited_oofs(f);
        for &c in self.t.b(b).flow.iter().filter(|&&c| self.t.b(c).is(OOF)) {
            let cst = &self.t.b(c).style;
            let edge = |start: f32, len: f32, (p, _): (f32, f32)| {
                if p < 0.25 {
                    (start, Edge::Start)
                } else if p < 0.75 {
                    (start + len / 2.0, Edge::Center)
                } else {
                    (start + len, Edge::End)
                }
            };
            // Se alinea como si fuera el unico elemento, de tamano nulo en una unidad.
            let main = distribute(justify_content(st, ax), 1.0, 1, ax.flow_reverse);
            let main = if ax.main_reverse {
                (1.0 - main.0, 0.0)
            } else {
                main
            };
            let a = self_align(cst, st).kind;
            let cross = match a {
                AlignKind::Center => 0.5,
                AlignKind::End | AlignKind::SelfEnd | AlignKind::LastBaseline => 1.0,
                AlignKind::FlexEnd => f32::from(u8::from(!ax.cross_reverse)),
                AlignKind::FlexStart => f32::from(u8::from(ax.cross_reverse)),
                AlignKind::Stretch if ax.cross_reverse => 1.0,
                _ => 0.0,
            };
            let (h, v) = if ax.row {
                (main, (cross, 0.0))
            } else {
                ((cross, 0.0), main)
            };
            let (x, axis_x) = edge(area.x, area.w, h);
            let (y, axis_y) = edge(area.y, area.h, v);
            oofs.push(Oof {
                bx: c,
                x,
                y,
                ax: axis_x,
                ay: axis_y,
            });
        }
        oofs
    }

    /// Absolutos pendientes de los hijos ya colocados en `f`.
    pub fn inherited_oofs(&self, f: &Frag) -> Vec<Oof> {
        let mut v = Vec::new();
        f.kids.iter().for_each(|k| v.extend(self.lifted_oofs(k)));
        v
    }

    /// Absolutos pendientes de un hijo, en las coordenadas de su padre.
    pub fn lifted_oofs(&self, k: &Link) -> impl Iterator<Item = Oof> {
        let (x, y) = (k.x, k.y);
        self.f.get(k.frag).oofs().iter().map(move |o| Oof {
            x: o.x + x,
            y: o.y + y,
            ..*o
        })
    }

    /// El tamano transversal del elemento es `auto`.
    fn auto_cross(&self, st: &ComputedStyle, row: bool, cb_h: Option<f32>) -> bool {
        let s = if row {
            &st.layout.height
        } else {
            &st.layout.width
        };
        match s {
            Size::Auto => true,
            Size::Length(l) => row && l.has_percent() && cb_h.is_none(),
            _ => false,
        }
    }

    fn cross_offset(
        &self,
        it: &Item,
        ax: Axes,
        spare: f32,
        above: f32,
        parent: &ComputedStyle,
    ) -> f32 {
        use AlignKind as K;
        let k = if it.safe && spare < 0.0 {
            K::Start
        } else {
            it.align
        };
        // Inicio fisico (izquierda o arriba) en un eje que empieza por el otro lado.
        let physical = |end: bool| {
            let start_is_far = if ax.row { false } else { rtl(parent) };
            if end != (ax.cross_reverse != start_is_far) {
                spare
            } else {
                0.0
            }
        };
        match k {
            K::Center => spare / 2.0,
            K::FlexEnd => spare,
            K::End => physical(true),
            K::Start => physical(false),
            K::SelfEnd | K::SelfStart => {
                let flip = !ax.row && rtl(&it.st) != rtl(parent);
                physical((k == K::SelfEnd) != flip)
            }
            K::Baseline | K::LastBaseline if ax.row => {
                let off = above - it.baseline;
                if ax.cross_reverse { spare - off } else { off }
            }
            _ => 0.0,
        }
    }

    /// Tamanos base y limites de un elemento.
    fn flex_item(
        &mut self,
        c: u32,
        parent: &ComputedStyle,
        ax: Axes,
        cb: (f32, Option<f32>),
        cross: Option<f32>,
    ) -> Item {
        let (iw, ih) = cb;
        let st = self.st(c);
        let m = margins(&st, iw);
        let u = m.used();
        let (mm, cm) = if ax.row {
            (u.hor(), u.ver())
        } else {
            (u.ver(), u.hor())
        };
        let a = self_align(&st, parent);
        let replaced = self.t.b(c).kind == Kind::Replaced;
        let ratio = if replaced {
            self.replaced_ratio(c)
        } else {
            ratio_of(&st)
        };
        let edges = self.edges(c, iw);
        let l = &st.layout;
        let mut it = Item {
            bx: c,
            m,
            mm,
            cm,
            base: 0.0,
            edges: if ax.row { edges.hor() } else { edges.ver() },
            min: 0.0,
            max: f32::MAX,
            main: 0.0,
            cross: 0.0,
            width: 0.0,
            align: a.kind,
            safe: a.safe,
            frag: 0,
            pos: 0.0,
            baseline: 0.0,
            st: st.clone(),
        };
        let avail_w = (iw - u.hor()).max(0.0);
        let auto_margins = if ax.row {
            m.t.is_none() || m.b.is_none()
        } else {
            m.l.is_none() || m.r.is_none()
        };
        let stretch =
            a.kind == AlignKind::Stretch && !auto_margins && self.auto_cross(&st, ax.row, ih);
        let basis = match &st.flex.flex_basis {
            Size::Auto if ax.row => &l.width,
            Size::Auto => &l.height,
            s => s,
        };
        if ax.row {
            // Alto definido del que deducir el ancho por la proporcion.
            let tall = self.definite_height(c, iw, ih).or(match cross {
                Some(h) if stretch && !ax.wrap => {
                    Some(self.clamp_height(c, (h - u.ver()).max(0.0), iw, ih))
                }
                _ => None,
            });
            let by_ratio = match (ratio, tall) {
                (Some(r), Some(h)) => Some(self.ratio_width(c, &st, h, r, iw)),
                _ => None,
            };
            let (mn, mx) = if replaced {
                let w = by_ratio.unwrap_or_else(|| {
                    let w = self.replaced_size(c, iw, ih, f32::MAX).0;
                    if l.width == Size::Auto {
                        w
                    } else {
                        self.min_max(c).1
                    }
                });
                (w, w)
            } else if self.t.b(c).kind == Kind::Table {
                self.table_contribution(c)
            } else {
                self.content_widths(c, iw)
            };
            let specified = self.flex_length(c, basis, (iw, ih), true);
            it.base = specified.or(by_ratio).unwrap_or(mx);
            it.max = self
                .flex_length(c, &l.max_width, (iw, ih), true)
                .unwrap_or(f32::MAX);
            it.min = match self.flex_length(c, &l.min_width, (iw, ih), true) {
                Some(v) => v,
                None if self.scrolls(c) => 0.0,
                None => {
                    let own = self.flex_length(c, &l.width, (iw, ih), true);
                    let content = match (by_ratio, replaced) {
                        (Some(r), true) => r,
                        (Some(r), _) => mn.max(r),
                        _ => mn,
                    };
                    own.map_or(content, |o| o.min(content)).min(it.max)
                }
            };
            it.min = it.min.max(edges.hor());
        } else {
            it.width = if stretch && !ax.wrap {
                self.clamp_width(c, avail_w, iw, avail_w)
            } else if replaced {
                self.replaced_size(c, iw, ih, avail_w).0
            } else {
                self.used_width(c, avail_w, true, (iw, ih))
            };
            let specified = self.flex_length(c, basis, (iw, ih), false);
            it.max = self
                .flex_length(c, &l.max_height, (iw, ih), false)
                .unwrap_or(f32::MAX);
            let min = self.flex_length(c, &l.min_height, (iw, ih), false);
            let auto_min = min.is_none() && !self.scrolls(c);
            let content = if specified.is_none() || auto_min {
                let con = Constraint::new(it.width, iw, ih);
                let h = match (replaced, ratio) {
                    (true, _) => self.replaced_height(c, it.width, iw, ih),
                    _ => {
                        let f = self.layout(c, &con);
                        self.content_height(c, f, iw)
                    }
                };
                Some(h)
            } else {
                None
            };
            it.base = specified.or(content).unwrap_or(0.0);
            it.min = match min {
                Some(v) => v,
                None if !auto_min => 0.0,
                None => {
                    let own = self.flex_length(c, &l.height, (iw, ih), false);
                    let content = content.unwrap_or(0.0);
                    own.map_or(content, |o| o.min(content)).min(it.max)
                }
            };
            it.min = it.min.max(edges.ver());
        }
        it.base = it.base.max(if ax.row { edges.hor() } else { edges.ver() });
        it.max = it.max.max(it.min);
        it
    }

    /// Alto que pide el contenido de un fragmento, sin el `height` de la caja.
    fn content_height(&self, c: u32, f: u32, cb_w: f32) -> f32 {
        let l = &self.t.b(c).style.layout;
        let f = self.f.get(f);
        let free = !matches!(l.height, Size::Length(_))
            && !matches!(l.min_height, Size::Length(_))
            && !matches!(l.max_height, Size::Length(_));
        if free {
            return f.h;
        }
        let bottom = f.kids.iter().map(|k| k.y + self.f.get(k.frag).h);
        let lines = f
            .lines
            .iter()
            .flat_map(|l| &l.lines)
            .map(|l| l.rect.bottom());
        let e = self.edges(c, cb_w);
        bottom.chain(lines).fold(e.t, f32::max) + e.b
    }

    fn flex_length(&mut self, c: u32, s: &Size, cb: (f32, Option<f32>), row: bool) -> Option<f32> {
        if !row {
            return match s {
                Size::Length(_) | Size::Stretch => self.height_value(c, s, cb.0, cb.1),
                _ => None,
            };
        }
        match s {
            Size::Auto | Size::Content | Size::None => None,
            s => {
                let m = margins(&self.t.b(c).style, cb.0).used().hor();
                self.used_length(c, s, cb.0, (cb.0 - m).max(0.0))
            }
        }
    }
}

/// `justify-content` con `left` y `right` traducidos al eje principal.
fn justify_content(st: &ComputedStyle, ax: Axes) -> Align {
    let a = st.flex.justify_content;
    let kind = match a.kind {
        AlignKind::Left | AlignKind::Right if !ax.row => AlignKind::Start,
        AlignKind::Left if rtl(st) => AlignKind::End,
        AlignKind::Right if !rtl(st) => AlignKind::End,
        AlignKind::Left | AlignKind::Right => AlignKind::Start,
        k => k,
    };
    Align { kind, ..a }
}

fn is_baseline(it: &Item) -> bool {
    matches!(it.align, AlignKind::Baseline | AlignKind::LastBaseline)
        && it.m.t.is_some()
        && it.m.b.is_some()
}

/// Reparte el espacio sobrante o el exceso de una linea (apartado 9.7).
fn flexible_lengths(items: &mut [Item], main: f32, gap: f32) {
    let gaps = gap * (items.len().max(1) - 1) as f32;
    let outer: f32 = items.iter().map(|i| i.hypothetical() + i.mm).sum::<f32>() + gaps;
    let grow = outer < main;
    let mut frozen: Vec<bool> = Vec::with_capacity(items.len());
    for i in items.iter_mut() {
        let h = i.hypothetical();
        let f = if grow {
            i.st.flex.flex_grow.0
        } else {
            i.st.flex.flex_shrink.0
        };
        let stop = f == 0.0 || (grow && i.base > h) || (!grow && i.base < h);
        i.main = if stop { h } else { i.base };
        frozen.push(stop);
    }
    let space = |items: &[Item], frozen: &[bool]| {
        let used: f32 = items
            .iter()
            .zip(frozen)
            .map(|(i, f)| i.mm + if *f { i.main } else { i.base })
            .sum();
        main - used - gaps
    };
    let initial = space(items, &frozen);
    // Cada vuelta congela al menos un elemento.
    while frozen.iter().any(|f| !f) {
        let mut free = space(items, &frozen);
        let factor = |i: &Item| {
            if grow {
                i.st.flex.flex_grow.0
            } else {
                i.st.flex.flex_shrink.0
            }
        };
        let live =
            |frozen: &[bool]| -> Vec<usize> { (0..frozen.len()).filter(|&i| !frozen[i]).collect() };
        let idx = live(&frozen);
        let sum: f32 = idx.iter().map(|&i| factor(&items[i])).sum();
        if sum < 1.0 && (initial * sum).abs() < free.abs() {
            free = initial * sum;
        }
        let scaled: f32 = idx
            .iter()
            .map(|&i| factor(&items[i]) * (items[i].base - items[i].edges))
            .sum();
        let mut violation = 0.0;
        let mut clamped = Vec::with_capacity(idx.len());
        for &i in &idx {
            let it = &mut items[i];
            let share = if grow {
                if sum > 0.0 { factor(it) / sum } else { 0.0 }
            } else if scaled > 0.0 {
                factor(it) * (it.base - it.edges) / scaled
            } else {
                0.0
            };
            let want = it.base + if free.is_finite() { free * share } else { 0.0 };
            it.main = want.min(it.max).max(it.min);
            violation += it.main - want;
            clamped.push(it.main - want);
        }
        for (&i, v) in idx.iter().zip(clamped) {
            let stop = if violation.abs() < 1e-3 {
                true
            } else if violation > 0.0 {
                v > 0.0
            } else {
                v < 0.0
            };
            frozen[i] = stop;
        }
        if live(&frozen).len() == idx.len() {
            break;
        }
    }
    for i in items {
        i.main = snap(i.main + 0.004);
    }
}

/// Posiciones en el eje principal.
fn justify(items: &mut [Item], main: f32, gap: f32, a: Align, ax: Axes) {
    let gaps = gap * (items.len().max(1) - 1) as f32;
    let used: f32 = items.iter().map(|i| i.main + i.mm).sum::<f32>() + gaps;
    let free = main - used;
    let ends = |i: &Item| {
        let (s, e) = if ax.row {
            (i.m.l, i.m.r)
        } else {
            (i.m.t, i.m.b)
        };
        if ax.main_reverse { (e, s) } else { (s, e) }
    };
    let autos: usize = items
        .iter()
        .map(|i| {
            [ends(i).0, ends(i).1]
                .iter()
                .filter(|m| m.is_none())
                .count()
        })
        .sum();
    let share = if autos > 0 && free > 0.0 {
        free / autos as f32
    } else {
        0.0
    };
    let (mut at, between) = if autos > 0 && free > 0.0 {
        (0.0, 0.0)
    } else {
        distribute(a, free, items.len(), ax.flow_reverse)
    };
    for i in items {
        let (s, e) = ends(i);
        at += s.unwrap_or(share);
        i.pos = at;
        at += i.main + e.unwrap_or(share) + gap + between;
    }
}
