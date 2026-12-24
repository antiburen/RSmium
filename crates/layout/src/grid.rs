//! Rejillas (CSS Grid, nivel 1): tamano de las pistas y alineacion.

use crate::engine::{Engine, margins, padding, ratio_of, rtl};
use crate::flex::{distribute, self_align};
use crate::fragment::*;
use crate::geom::{Rect, snap};
use crate::grid_place::{Area, Axis, Place, SubAxis, place};
use crate::positioned::relative_offset;
use crate::tree::{Kind, flag::*};
use rsm_css::ComputedStyle;
use rsm_css::values::*;
use rsm_dom::Namespace;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Debug)]
enum MinFn {
    Px(f32),
    Auto,
    MinContent,
    MaxContent,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum MaxFn {
    Px(f32),
    Auto,
    MinContent,
    MaxContent,
    Fit(f32),
    Flex(f32),
}

#[derive(Clone, Copy, Debug)]
struct Track {
    min: MinFn,
    max: MaxFn,
    base: f32,
    limit: f32,
    /// Pista vacia de `auto-fit`: ni ella ni su hueco ocupan.
    collapsed: bool,
}

/// Espacio con el que se calculan las pistas.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Room {
    Definite(f32),
    MinContent,
    MaxContent,
    /// Alto automatico: el espacio es libre, pero no se mide el contenido.
    Indefinite,
}

#[derive(Clone)]
struct Item {
    bx: u32,
    st: Rc<ComputedStyle>,
    area: Area,
    /// Contribuciones en el eje que se calcula: minima, min-content y max-content.
    min: f32,
    min_c: f32,
    max_c: f32,
}

const INF: f32 = f32::INFINITY;

fn track(s: &TrackSize, base: Option<f32>) -> Track {
    let px = |l: &rsm_css::LengthPercentage| match (l.has_percent(), base) {
        (true, None) => None,
        (_, b) => Some(snap(l.resolve_non_negative(b.unwrap_or(0.0)))),
    };
    let min = |b: &TrackBreadth| match b {
        TrackBreadth::Length(l) => px(l).map_or(MinFn::Auto, MinFn::Px),
        TrackBreadth::MinContent => MinFn::MinContent,
        TrackBreadth::MaxContent => MinFn::MaxContent,
        _ => MinFn::Auto,
    };
    let max = |b: &TrackBreadth| match b {
        TrackBreadth::Length(l) => px(l).map_or(MaxFn::Auto, MaxFn::Px),
        TrackBreadth::MinContent => MaxFn::MinContent,
        TrackBreadth::MaxContent => MaxFn::MaxContent,
        TrackBreadth::Auto => MaxFn::Auto,
        TrackBreadth::Flex(f) => MaxFn::Flex(*f),
    };
    let (min, max) = match s {
        TrackSize::Breadth(b) => (min(b), max(b)),
        TrackSize::MinMax(a, b) => (min(a), max(b)),
        TrackSize::FitContent(l) => (MinFn::Auto, px(l).map_or(MaxFn::Auto, MaxFn::Fit)),
    };
    Track { min, max, base: 0.0, limit: INF, collapsed: false }
}

/// Pistas de un eje con las implicitas de ambos lados. `lo..hi` son las lineas usadas.
fn all_tracks(a: &Axis, auto: &List<TrackSize>, lo: i32, hi: i32, base: Option<f32>) -> Vec<Track> {
    let n = auto.len() as i32;
    (lo..hi)
        .map(|i| {
            let s = if i >= 0 && (i as usize) < a.tracks.len() {
                a.tracks.get(i as usize)
            } else if i < 0 {
                auto.get((i.rem_euclid(n.max(1))) as usize)
            } else {
                auto.cycle((i - a.tracks.len() as i32) as usize)
            };
            track(s.unwrap_or(&TrackSize::AUTO), base)
        })
        .collect()
}

/// Suma de tamanos con sus huecos, sin contar las pistas colapsadas.
fn total(t: &[Track], gap: f32) -> f32 {
    let n = t.iter().filter(|t| !t.collapsed).count();
    t.iter().map(|t| t.base).sum::<f32>() + gap * n.saturating_sub(1) as f32
}

/// Reparte `extra` entre las pistas elegidas, sin pasar de sus topes si `capped`.
fn share(sizes: &mut [(f32, f32)], extra: f32) {
    let mut extra = extra;
    let mut live: Vec<usize> = (0..sizes.len()).collect();
    while extra > 0.004 && !live.is_empty() {
        let part = extra / live.len() as f32;
        let before = live.len();
        live.retain(|&i| {
            let (size, cap) = &mut sizes[i];
            let room = (*cap - *size).max(0.0);
            let add = room.min(part);
            *size += add;
            extra -= add;
            room > part
        });
        if live.len() == before {
            break;
        }
    }
}

/// Aumenta las pistas que abarca un elemento hasta cubrir `want`. `pick` elige cuales
/// crecen; si todas llegan a su tope, siguen creciendo las de `beyond`.
fn cover(t: &mut [Track], want: f32, gap: f32, limits: bool, pick: &dyn Fn(&Track) -> bool, beyond: &dyn Fn(&Track) -> bool) {
    let size = |t: &Track| {
        if limits && t.limit.is_finite() { t.limit } else { t.base }
    };
    let n = t.iter().filter(|t| !t.collapsed).count();
    let have: f32 = t.iter().map(size).sum::<f32>() + gap * n.saturating_sub(1) as f32;
    let extra = want - have;
    let idx: Vec<usize> = (0..t.len()).filter(|&i| pick(&t[i]) && !t[i].collapsed).collect();
    if extra <= 0.0 || idx.is_empty() {
        return;
    }
    let cap = |t: &Track| {
        if limits {
            return INF;
        }
        match t.max {
            MaxFn::Fit(l) => l.max(t.base),
            _ => t.limit,
        }
    };
    let mut v: Vec<(f32, f32)> = idx.iter().map(|&i| (size(&t[i]), cap(&t[i]))).collect();
    let before: f32 = v.iter().map(|s| s.0).sum();
    share(&mut v, extra);
    let left = extra - (v.iter().map(|s| s.0).sum::<f32>() - before);
    if left > 0.004 {
        let some = idx.iter().any(|&i| beyond(&t[i]));
        let mut more: Vec<usize> = (0..idx.len()).filter(|&k| !some || beyond(&t[idx[k]])).collect();
        let part = left / more.len() as f32;
        more.drain(..).for_each(|k| v[k].0 += part);
    }
    for (&i, s) in idx.iter().zip(&v) {
        if limits {
            t[i].limit = s.0;
        } else {
            t[i].base = s.0;
            t[i].limit = t[i].limit.max(s.0);
        }
    }
}

/// Algoritmo de tamano de pistas (apartado 11). `span` da las pistas de cada elemento.
fn size_tracks(t: &mut [Track], items: &[(std::ops::Range<usize>, Item)], room: Room, gap: f32, stretch: bool) {
    for k in t.iter_mut() {
        k.base = if let MinFn::Px(v) = k.min { v } else { 0.0 };
        k.limit = if let MaxFn::Px(v) = k.max { v.max(k.base) } else { INF };
    }
    let flexible = |k: &Track| matches!(k.max, MaxFn::Flex(_));
    let min_of = |k: &Track, i: &Item| match k.min {
        MinFn::Px(_) => 0.0,
        MinFn::Auto if room == Room::MaxContent => i.min.max(i.min_c.min(i.max_c)),
        MinFn::Auto if room == Room::MinContent => i.min.max(i.min_c),
        MinFn::Auto => i.min,
        MinFn::MinContent => i.min_c,
        MinFn::MaxContent => i.max_c,
    };
    // Elementos de una sola pista.
    for (r, i) in items.iter().filter(|i| i.0.len() == 1) {
        let k = &mut t[r.start];
        if k.collapsed {
            continue;
        }
        k.base = k.base.max(min_of(k, i));
        let l = match k.max {
            MaxFn::MinContent => Some(i.min_c),
            MaxFn::Auto | MaxFn::MaxContent => Some(i.max_c),
            MaxFn::Fit(l) => Some(i.max_c.min(l)),
            _ => None,
        };
        if let Some(l) = l {
            k.limit = if k.limit.is_finite() { k.limit.max(l) } else { l };
        }
        k.limit = k.limit.max(k.base);
    }
    // Los que abarcan varias, de menos a mas pistas, y al final los que pisan alguna `fr`.
    let mut wide: Vec<&(std::ops::Range<usize>, Item)> = items.iter().filter(|i| i.0.len() > 1).collect();
    wide.sort_by_key(|i| (t[i.0.clone()].iter().any(flexible), i.0.len()));
    for (r, i) in wide {
        let s = &mut t[r.clone()];
        let flex = s.iter().any(flexible);
        let eligible = |k: &Track| !flex || flexible(k);
        let intrinsic = |k: &Track| eligible(k) && !matches!(k.min, MinFn::Px(_));
        let grows = |k: &Track| !matches!(k.max, MaxFn::Px(_));
        if flex {
            // Entre pistas flexibles se reparte segun su factor.
            let sum: f32 = s.iter().map(|k| if let MaxFn::Flex(f) = k.max { f } else { 0.0 }).sum();
            let have = total(s, gap);
            let need = i.min.max(if room == Room::Definite(0.0) { 0.0 } else { i.min });
            if sum > 0.0 && need > have && s.iter().any(intrinsic) {
                for k in s.iter_mut() {
                    if let MaxFn::Flex(f) = k.max {
                        k.base += (need - have) * f / sum;
                        k.limit = k.limit.max(k.base);
                    }
                }
            }
            continue;
        }
        cover(s, i.min, gap, false, &intrinsic, &grows);
        let content = |k: &Track| matches!(k.min, MinFn::MinContent | MinFn::MaxContent);
        cover(s, i.min_c, gap, false, &content, &grows);
        cover(s, i.max_c, gap, false, &|k| k.min == MinFn::MaxContent, &grows);
        for k in s.iter_mut() {
            k.limit = k.limit.max(k.base);
        }
        cover(s, i.min_c, gap, true, &|k| !matches!(k.max, MaxFn::Px(_) | MaxFn::Flex(_)), &grows);
        let max = |k: &Track| matches!(k.max, MaxFn::Auto | MaxFn::MaxContent | MaxFn::Fit(_));
        cover(s, i.max_c, gap, true, &max, &grows);
        for k in s.iter_mut() {
            if let MaxFn::Fit(l) = k.max {
                k.limit = k.limit.min(l).max(k.base);
            }
        }
    }
    for k in t.iter_mut() {
        if !k.limit.is_finite() {
            k.limit = k.base;
        }
    }
    // Maximizar.
    match room {
        Room::Definite(w) => {
            let free = w - total(t, gap);
            if free > 0.0 {
                let mut v: Vec<(f32, f32)> = t.iter().map(|k| (k.base, if flexible(k) { k.base } else { k.limit })).collect();
                share(&mut v, free);
                t.iter_mut().zip(v).for_each(|(k, s)| k.base = s.0);
            }
        }
        Room::MaxContent | Room::Indefinite => {
            t.iter_mut().filter(|k| !flexible(k)).for_each(|k| k.base = k.base.max(k.limit));
        }
        Room::MinContent => {}
    }
    expand_flexible(t, items, room, gap);
    if let Room::Definite(w) = room {
        let free = w - total(t, gap);
        let auto = |k: &&mut Track| k.max == MaxFn::Auto && !k.collapsed;
        let n = t.iter_mut().filter(|k| auto(k)).count();
        if stretch && free > 0.0 && n > 0 {
            t.iter_mut().filter(|k| auto(k)).for_each(|k| k.base += free / n as f32);
        }
    }
}

fn expand_flexible(t: &mut [Track], items: &[(std::ops::Range<usize>, Item)], room: Room, gap: f32) {
    let factor = |k: &Track| if let MaxFn::Flex(f) = k.max { f } else { 0.0 };
    if !t.iter().any(|k| factor(k) > 0.0) || room == Room::MinContent {
        return;
    }
    let fraction = |t: &[Track], space: f32| {
        // Las pistas cuya base supera su parte dejan de ser flexibles.
        let mut rigid = vec![false; t.len()];
        loop {
            let (mut left, mut sum) = (space, 0.0);
            let n = t.iter().filter(|k| !k.collapsed).count();
            left -= gap * n.saturating_sub(1) as f32;
            for (k, r) in t.iter().zip(&rigid) {
                if factor(k) > 0.0 && !r { sum += factor(k) } else { left -= k.base }
            }
            let f = left.max(0.0) / f32::max(sum, 1.0);
            let mut again = false;
            for (k, r) in t.iter().zip(&mut rigid) {
                if factor(k) > 0.0 && !*r && f * factor(k) < k.base - 0.004 {
                    (*r, again) = (true, true);
                }
            }
            if !again || sum == 0.0 {
                return f;
            }
        }
    };
    let f = match room {
        Room::Definite(w) => fraction(t, w),
        _ => {
            let mut f = 0.0f32;
            for k in t.iter().filter(|k| factor(k) > 0.0) {
                f = f.max(k.base / factor(k).max(1.0));
            }
            for (r, i) in items {
                if t[r.clone()].iter().any(|k| factor(k) > 0.0) {
                    f = f.max(fraction(&t[r.clone()], i.max_c));
                }
            }
            f
        }
    };
    for k in t.iter_mut() {
        if factor(k) > 0.0 {
            k.base = k.base.max(f * factor(k));
        }
    }
}

/// Posicion de cada linea una vez alineadas las pistas en `size` px.
fn line_positions(t: &[Track], gap: f32, size: f32, a: Align) -> Vec<(f32, f32)> {
    let n = t.iter().filter(|k| !k.collapsed).count();
    let free = size - total(t, gap);
    let a = match a.kind {
        AlignKind::Normal | AlignKind::Stretch | AlignKind::Baseline | AlignKind::LastBaseline => Align { kind: AlignKind::Start, ..a },
        _ => a,
    };
    let (mut at, between) = distribute(a, free, n, false);
    let mut v = Vec::with_capacity(t.len());
    for k in t {
        v.push((at, at + k.base));
        if !k.collapsed {
            at += k.base + gap + between;
        }
    }
    v
}

/// Rejilla colocada: elementos, ejes y lineas usadas.
struct Placed {
    items: Vec<Item>,
    cols: Axis,
    rows: Axis,
    lo: (i32, i32),
    hi: (i32, i32),
}

impl Engine<'_> {
    fn grid_place(&mut self, b: u32, st: &ComputedStyle, size: Room2, gaps: (f32, f32)) -> Placed {
        let g = &st.grid;
        let sub = self.subs.get(&b).cloned().unwrap_or_default();
        let areas = &g.grid_template_areas;
        let cols = Axis::new(&g.grid_template_columns, areas, false, size.w, gaps.0, sub.1.as_ref());
        let rows = Axis::new(&g.grid_template_rows, areas, true, size.h, gaps.1, sub.0.as_ref());
        let boxes = self.ordered_items(b);
        let wants: Vec<(Place, Place)> = boxes
            .iter()
            .map(|&c| {
                let g = &self.t.b(c).style.grid;
                // Sin decir cuantas pistas abarca, una subrejilla toma las que nombra.
                let wide = |p: Place, t: &GridTemplate, auto: bool| match (p, t) {
                    (Place::Auto(1), GridTemplate::Subgrid(names)) if auto => Place::Auto((names.len() as i32 - 1).max(1)),
                    (p, _) => p,
                };
                let auto = |a: &GridLine, b: &GridLine| *a == GridLine::Auto && *b == GridLine::Auto;
                (
                    wide(rows.resolve(&g.grid_row_start, &g.grid_row_end), &g.grid_template_rows, auto(&g.grid_row_start, &g.grid_row_end)),
                    wide(cols.resolve(&g.grid_column_start, &g.grid_column_end), &g.grid_template_columns, auto(&g.grid_column_start, &g.grid_column_end)),
                )
            })
            .collect();
        // Una subrejilla no tiene pistas implicitas: lo que se sale va a la ultima.
        let cut = |s: i32, e: i32, n: i32| {
            let s = s.clamp(0, n - 1);
            (s, e.clamp(s + 1, n))
        };
        let within = |p: Place, n: i32, on: bool| match p {
            Place::Fixed(s, e) if on => {
                let (s, e) = cut(s, e, n);
                Place::Fixed(s, e)
            }
            Place::Auto(k) if on => Place::Auto(k.min(n)),
            p => p,
        };
        let wants: Vec<(Place, Place)> =
            wants.into_iter().map(|(r, c)| (within(r, rows.explicit, sub.0.is_some()), within(c, cols.explicit, sub.1.is_some()))).collect();
        let mut found = place(&wants, g.grid_auto_flow, (rows.explicit, cols.explicit));
        for a in &mut found {
            if sub.0.is_some() {
                (a.0, a.1) = cut(a.0, a.1, rows.explicit);
            }
            if sub.1.is_some() {
                (a.2, a.3) = cut(a.2, a.3, cols.explicit);
            }
        }
        let (mut lo, mut hi) = ((0, 0), (rows.explicit, cols.explicit));
        for a in &found {
            lo = (lo.0.min(a.0), lo.1.min(a.2));
            hi = (hi.0.max(a.1), hi.1.max(a.3));
        }
        let items = boxes
            .into_iter()
            .zip(found)
            .map(|(bx, a)| Item {
                bx,
                st: self.t.b(bx).style.clone(),
                area: (a.0 - lo.0, a.1 - lo.0, a.2 - lo.1, a.3 - lo.1),
                min: 0.0,
                min_c: 0.0,
                max_c: 0.0,
            })
            .collect();
        Placed { items, cols, rows, lo, hi }
    }

    /// Calcula las columnas. Devuelve las pistas con su tamano.
    fn grid_columns(&mut self, p: &mut Placed, st: &ComputedStyle, room: Room, gap: f32) -> Vec<Track> {
        let base = if let Room::Definite(w) = room { Some(w) } else { None };
        let mut t = all_tracks(&p.cols, &st.grid.grid_auto_columns, p.lo.1, p.hi.1, base);
        collapse_empty(&mut t, &p.cols, p.lo.1, p.items.iter().map(|i| (i.area.2, i.area.3)));
        let fixed = t.iter().all(|k| matches!((k.min, k.max), (MinFn::Px(_), MaxFn::Px(_))));
        let mut inner: Vec<(std::ops::Range<usize>, Item)> = Vec::new();
        let subs: Vec<bool> = p.items.iter().map(|i| self.is_subgrid(i.bx, false)).collect();
        if !fixed {
            for (n, i) in p.items.iter_mut().enumerate() {
                if subs[n] {
                    let axis = SubAxis::new(&p.cols, i.area.2 + p.lo.1, i.area.3 - i.area.2, gap);
                    inner.extend(self.sub_columns(i, axis));
                    continue;
                }
                let s = &t[i.area.2 as usize..i.area.3 as usize];
                (i.min_c, i.max_c) = self.outer_contribution(i.bx);
                i.min = self.auto_minimum(i, s);
            }
        }
        let spans: Vec<(std::ops::Range<usize>, Item)> =
            p.items.iter().zip(&subs).filter(|(_, sub)| !**sub).map(|(i, _)| (i.area.2 as usize..i.area.3 as usize, i.clone())).chain(inner).collect();
        let a = st.flex.justify_content.kind;
        let stretch = matches!(a, AlignKind::Normal | AlignKind::Stretch);
        size_tracks(&mut t, &spans, room, gap, stretch);
        t
    }

    /// Contribucion minima en el eje de las columnas.
    fn auto_minimum(&mut self, i: &Item, spanned: &[Track]) -> f32 {
        let l = &i.st.layout;
        let edges = self.edges(i.bx, 0.0).hor() + margins(&i.st, 0.0).used().hor();
        if matches!(&l.width, Size::Length(p) if !p.has_percent()) {
            return i.min_c;
        }
        if l.min_width != Size::Auto {
            return match self.used_length(i.bx, &l.min_width, 0.0, 0.0) {
                Some(v) => v + margins(&i.st, 0.0).used().hor(),
                None => edges,
            };
        }
        let auto = spanned.iter().any(|k| k.min == MinFn::Auto);
        let flex = spanned.iter().any(|k| matches!(k.max, MaxFn::Flex(_)));
        if self.scrolls(i.bx) || !auto || (spanned.len() > 1 && flex) {
            return edges;
        }
        // No pasa de lo que admiten las pistas si todas tienen maximo fijo.
        let limit: Option<f32> = spanned.iter().map(|k| if let MaxFn::Px(v) = k.max { Some(v) } else { None }).sum();
        limit.map_or(i.min_c, |l| i.min_c.min(l.max(edges)))
    }

    pub fn grid_min_max(&mut self, b: u32) -> (f32, f32) {
        let st = self.st(b);
        let gap = st.flex.column_gap.resolve(self.sub_gap(b, false), 0.0);
        let size = Room2 { w: (None, None), h: (None, None) };
        let mut p = self.grid_place(b, &st, size, (gap, 0.0));
        if crate::engine::contained(&st).0 {
            p.items.clear();
        }
        let min = self.grid_columns(&mut p, &st, Room::MinContent, gap);
        let max = self.grid_columns(&mut p, &st, Room::MaxContent, gap);
        (total(&min, gap), total(&max, gap))
    }

    pub fn grid(&mut self, b: u32, cs: &Constraint) -> Frag {
        let st = self.st(b);
        let o = self.overflow(b);
        let bar = self.bar_of(&st);
        let mut gutter = Self::initial_gutter(&st, o, bar);
        loop {
            let f = self.grid_in(b, &st, cs, gutter);
            let next = self.scrollbars(&f, o, bar, gutter);
            if next == gutter {
                return f;
            }
            gutter = next;
        }
    }

    fn grid_in(&mut self, b: u32, st: &Rc<ComputedStyle>, cs: &Constraint, gutter: (f32, f32)) -> Frag {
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
        let fill = self.body_fill(b, cs).unwrap_or(0.0);
        let least = self.clamp_height(b, fill, cs.cb_w, cs.cb_h);
        let least = (least > e.ver() && ih.is_none()).then(|| inner(least));
        let normal = (self.sub_gap(b, true), self.sub_gap(b, false));
        let col_gap = st.flex.column_gap.resolve(normal.1, iw);
        let row_gap = st.flex.row_gap.resolve(normal.0, ih.unwrap_or(0.0));
        let taken = self.subs.get(&b).cloned().unwrap_or_default();
        let lines = |a: Option<SubAxis>| a.and_then(|a| a.lines);
        let (row_lines, col_lines) = (lines(taken.0), lines(taken.1));

        let size = Room2 { w: (Some(iw), None), h: (ih, least) };
        let mut p = self.grid_place(b, st, size, (col_gap, row_gap));
        let cols = self.grid_columns(&mut p, st, Room::Definite(iw), col_gap);
        let xs = col_lines.unwrap_or_else(|| line_positions(&cols, col_gap, iw, justify_grid(st)));
        self.adopt_lines(&p, false, &xs, col_gap);

        // Filas: cada elemento se mide con el ancho de su zona.
        let mut rows = all_tracks(&p.rows, &st.grid.grid_auto_rows, p.lo.0, p.hi.0, ih);
        collapse_empty(&mut rows, &p.rows, p.lo.0, p.items.iter().map(|i| (i.area.0, i.area.1)));
        let mut widths = Vec::with_capacity(p.items.len());
        let mut bases = vec![(0.0f32, 0.0f32); rows.len()];
        let fixed = rows.iter().all(|k| matches!((k.min, k.max), (MinFn::Px(_), MaxFn::Px(_))));
        let mut own_base = vec![f32::NAN; p.items.len()];
        let mut asked: Vec<(std::ops::Range<usize>, Item)> = Vec::new();
        let subs: Vec<bool> = p.items.iter().map(|i| self.is_subgrid(i.bx, true)).collect();
        for (n, i) in p.items.iter_mut().enumerate() {
            let area_w = xs[i.area.3 as usize - 1].1 - xs[i.area.2 as usize].0;
            let area_h = match ih {
                _ if !fixed => None,
                _ => Some(total(&px_rows(&rows[i.area.0 as usize..i.area.1 as usize]), row_gap)),
            };
            let iw = self.item_width(i, st, area_w, area_h);
            widths.push((area_w, iw));
            if subs[n] {
                if !fixed {
                    let axis = SubAxis::new(&p.rows, i.area.0 + p.lo.0, i.area.1 - i.area.0, row_gap);
                    asked.extend(self.sub_rows(i, iw, area_w, axis));
                }
                continue;
            }
            let base = matches!(self_align(&i.st, st).kind, AlignKind::Baseline);
            if fixed && !base {
                continue;
            }
            let m = margins(&i.st, area_w).used();
            let own = self.item_height(i.bx, area_w, None);
            let f = self.layout(i.bx, &Constraint::new(iw, area_w, None).height(own));
            let f = self.f.get(f);
            let h = (f.h + m.ver()).max(0.0);
            (i.min, i.min_c, i.max_c) = (h, h, h);
            if self.scrolls(i.bx) && i.st.layout.height == Size::Auto && i.st.layout.min_height == Size::Auto {
                // Una caja con scroll puede encoger mas que su contenido.
                i.min = m.ver() + self.edges(i.bx, area_w).ver();
            }
            if let Size::Length(least) = &i.st.layout.min_height
                && !matches!(&i.st.layout.height, Size::Length(p) if !p.has_percent())
            {
                // Como en las columnas: un `min-height` dicho es su aportacion minima
                // (CSS Grid, 6.6), aunque el contenido sea mas alto.
                let extra = self.edges(i.bx, area_w).ver();
                i.min = m.ver() + self.to_border_box(&i.st, least.resolve_non_negative(0.0), extra);
            }
            let pct = |z: &Size| matches!(z, Size::Length(l) if l.has_percent());
            let svg = self.t.b(i.bx).node.and_then(|n| self.doc.element(n)).is_some_and(|e| e.namespace == Namespace::Svg && e.name == "svg");
            if svg && pct(&i.st.layout.height) {
                // Un `<svg>` con alto porcentual es comprimible: su aportacion minima es cero
                // (CSS Sizing 3, 5.2.2) y la pista crece con el espacio que haya, no con el. Chrome
                // solo lo hace con `<svg>`: `<img>` y `<canvas>` aportan su alto natural. (Con
                // `max-height` porcentual no hace falta: ya se resuelve contra la rejilla al medir.)
                let floor = m.ver() + self.edges(i.bx, area_w).ver();
                (i.min, i.min_c) = (floor, floor);
            }
            if base {
                let v = m.t + if f.first.is_nan() { f.h } else { f.first };
                own_base[n] = v;
                let r = &mut bases[i.area.0 as usize];
                *r = (r.0.max(v), r.1.max(h - v));
            }
        }
        for (i, b) in p.items.iter_mut().zip(&own_base) {
            if !b.is_nan() {
                let shim = bases[i.area.0 as usize].0 - b;
                (i.min, i.min_c, i.max_c) = (i.min + shim, i.min_c + shim, i.max_c + shim);
            }
        }
        let spans: Vec<(std::ops::Range<usize>, Item)> =
            p.items.iter().zip(&subs).filter(|(_, sub)| !**sub).map(|(i, _)| (i.area.0 as usize..i.area.1 as usize, i.clone())).chain(asked).collect();
        let a = st.flex.align_content.kind;
        let stretch = matches!(a, AlignKind::Normal | AlignKind::Stretch);
        let room = ih.map_or(Room::Indefinite, Room::Definite);
        // Con contencion de tamano el alto sale de las pistas sin lo que hay dentro.
        let bare = self.contained_height(b).map(|declared| {
            if st.rare_box.contain_intrinsic_height.size.is_some() {
                return declared;
            }
            let mut empty = rows.clone();
            size_tracks(&mut empty, &[], room, row_gap, stretch);
            total(&empty, row_gap)
        });
        size_tracks(&mut rows, &spans, room, row_gap, stretch);
        if let Some(l) = least
            && total(&rows, row_gap) < l
        {
            size_tracks(&mut rows, &spans, Room::Definite(l), row_gap, stretch);
        }
        let content = bare.unwrap_or_else(|| total(&rows, row_gap));
        let h = match cs.h.or(spec) {
            Some(h) => h.max(e.ver()),
            None => self.clamp_height(b, (content + e.ver() + gutter.1).max(fill), cs.cb_w, cs.cb_h),
        };
        let area_h = inner(h);
        // Si los factores no suman 1, las pistas solo toman su parte del alto que resulta.
        let sum: f32 = rows.iter().map(|k| if let MaxFn::Flex(f) = k.max { f } else { 0.0 }).sum();
        if ih.is_none() && sum > 0.0 && sum < 1.0 {
            size_tracks(&mut rows, &spans, Room::Definite(area_h), row_gap, stretch);
        }
        // Con alto automatico, un hueco porcentual se refiere al alto que resulta.
        let row_gap = if ih.is_none() { st.flex.row_gap.resolve(normal.0, area_h) } else { row_gap };
        let ys = row_lines.unwrap_or_else(|| line_positions(&rows, row_gap, area_h, st.flex.align_content));
        self.adopt_lines(&p, true, &ys, row_gap);

        let right = rtl(st);
        let mut kids = Vec::with_capacity(p.items.len());
        let (mut first, mut last) = (f32::NAN, f32::NAN);
        for (n, i) in p.items.iter().enumerate() {
            let (aw, iw_) = widths[n];
            let (top, bottom) = (ys[i.area.0 as usize].0, ys[i.area.1 as usize - 1].1);
            let mut left = xs[i.area.2 as usize].0;
            if right {
                left = iw - left - aw;
            }
            let base = (!own_base[n].is_nan()).then(|| bases[i.area.0 as usize].0 - own_base[n]);
            // El ancho de un reemplazado puede salir de su alto porcentual, que solo ahora tiene
            // a que referirse: el alto de su zona.
            let iw_ = if self.t.b(i.bx).kind == Kind::Replaced { self.item_width(i, st, aw, Some(bottom - top)) } else { iw_ };
            let link = self.grid_item(i, st, (left, top, aw, bottom - top), iw_, base);
            let f = self.f.get(link.frag);
            let (x, y) = (link.x + e.l, link.y + e.t);
            let fb = if f.first.is_nan() { f.h } else { f.first };
            if i.area.0 == 0 && first.is_nan() {
                first = y + fb;
            }
            if i.area.1 as usize == rows.len() {
                last = y + if f.last.is_nan() { f.h } else { f.last };
            }
            let rel = relative_offset(&i.st, aw, Some(bottom - top));
            kids.push(Link { frag: link.frag, x: x + rel.0, y: y + rel.1 });
        }

        let mut f = Frag::new(b, w, h);
        (f.border, f.padding, f.gutter) = (bd, pd, gutter);
        (f.first, f.last) = (first, if last.is_nan() { first } else { last });
        f.kids = kids.into();
        let mut oofs = self.inherited_oofs(&f);
        self.finish_overflow(&mut f);
        if self.scrolls(b) {
            self.scroll_padding(&mut f, pd);
        }
        let zones = GridZones { placed: &p, xs: &xs, ys: &ys, area: Rect::new(e.l, e.t, iw, area_h), rtl: right };
        self.grid_oofs(b, st, &zones, f.padding_box(), &mut oofs);
        let mut f = self.settle_oofs_in(b, f, oofs, Some(&zones));
        let sizes = |t: &[Track]| t.iter().map(|k| k.base).collect();
        f.extra.get_or_insert_with(Default::default).tracks = Some((sizes(&cols), sizes(&rows)));
        f
    }

    // --- Subrejillas ---

    /// El elemento de rejilla toma las pistas de su contenedor en ese eje.
    fn is_subgrid(&self, b: u32, rows: bool) -> bool {
        let x = self.t.b(b);
        let g = &x.style.grid;
        let t = if rows { &g.grid_template_rows } else { &g.grid_template_columns };
        x.kind == Kind::Grid && matches!(t, GridTemplate::Subgrid(_))
    }

    /// Hueco del contenedor, que es el `normal` de una subrejilla.
    fn sub_gap(&self, b: u32, rows: bool) -> f32 {
        let s = self.subs.get(&b);
        let a = s.and_then(|s| if rows { s.0.as_ref() } else { s.1.as_ref() });
        a.map_or(0.0, |a| a.gap)
    }

    /// Fija un eje heredado. Si cambia, lo medido antes con esa caja no vale.
    fn set_sub(&mut self, b: u32, rows: bool, axis: SubAxis) {
        let s = self.subs.entry(b).or_default();
        let a = if rows { &mut s.0 } else { &mut s.1 };
        *a = Some(axis);
        self.t.bm(b).cache = None;
    }

    /// Margen, borde y relleno al principio y al final de una subrejilla en un eje.
    fn sub_edges(&self, b: u32, st: &ComputedStyle, rows: bool, cb_w: f32) -> (f32, f32, f32, f32) {
        let (m, e) = (margins(st, cb_w).used(), self.border(b) + padding(st, cb_w));
        match (rows, rtl(st)) {
            (true, _) => (m.t, e.t, e.b, m.b),
            (false, false) => (m.l, e.l, e.r, m.r),
            (false, true) => (m.r, e.r, e.l, m.l),
        }
    }

    /// Lo que los elementos de una subrejilla piden a las filas del contenedor. `w` es el ancho
    /// de su caja de borde y `cb_w`, el de su zona.
    fn sub_rows(&mut self, i: &Item, w: f32, cb_w: f32, axis: SubAxis) -> Vec<(std::ops::Range<usize>, Item)> {
        let (b, st) = (i.bx, i.st.clone());
        let (from, count, outer) = (i.area.0 as usize, axis.count, axis.gap);
        self.set_sub(b, true, axis);
        let iw = (w - self.edges(b, cb_w).hor()).max(0.0);
        let col_gap = st.flex.column_gap.resolve(self.sub_gap(b, false), iw);
        let gap = st.flex.row_gap.resolve(outer, 0.0);
        let size = Room2 { w: (Some(iw), None), h: (None, None) };
        let mut p = self.grid_place(b, &st, size, (col_gap, gap));
        let cols = self.grid_columns(&mut p, &st, Room::Definite(iw), col_gap);
        let xs = match self.subs.get(&b).and_then(|s| s.1.as_ref()).and_then(|a| a.lines.clone()) {
            Some(l) => l,
            None => line_positions(&cols, col_gap, iw, justify_grid(&st)),
        };
        self.adopt_lines(&p, false, &xs, col_gap);
        let mut out = Vec::new();
        for c in &p.items {
            let area_w = xs[c.area.3 as usize - 1].1 - xs[c.area.2 as usize].0;
            let cw = self.item_width(c, &st, area_w, None);
            if self.is_subgrid(c.bx, true) {
                let axis = SubAxis::new(&p.rows, c.area.0 + p.lo.0, c.area.1 - c.area.0, gap);
                out.extend(self.sub_rows(c, cw, area_w, axis));
                continue;
            }
            let own = self.item_height(c.bx, area_w, None);
            let f = self.layout(c.bx, &Constraint::new(cw, area_w, None).height(own));
            let h = (self.f.get(f).h + margins(&c.st, area_w).used().ver()).max(0.0);
            let mut k = c.clone();
            (k.min, k.min_c, k.max_c) = (h, h, h);
            out.push((c.area.0 as usize..c.area.1 as usize, k));
        }
        let edges = self.sub_edges(b, &st, true, cb_w);
        outward(i, out, edges, gap - outer, from, count)
    }

    /// Lo mismo, para las columnas.
    fn sub_columns(&mut self, i: &Item, axis: SubAxis) -> Vec<(std::ops::Range<usize>, Item)> {
        let (b, st) = (i.bx, i.st.clone());
        let (from, count, outer) = (i.area.2 as usize, axis.count, axis.gap);
        self.set_sub(b, false, axis);
        let gap = st.flex.column_gap.resolve(outer, 0.0);
        let size = Room2 { w: (None, None), h: (None, None) };
        let p = self.grid_place(b, &st, size, (gap, 0.0));
        let mut out = Vec::new();
        for c in &p.items {
            if self.is_subgrid(c.bx, false) {
                let axis = SubAxis::new(&p.cols, c.area.2 + p.lo.1, c.area.3 - c.area.2, gap);
                out.extend(self.sub_columns(c, axis));
                continue;
            }
            let mut k = c.clone();
            (k.min_c, k.max_c) = self.outer_contribution(c.bx);
            k.min = k.min_c;
            out.push((c.area.2 as usize..c.area.3 as usize, k));
        }
        let edges = self.sub_edges(b, &st, false, 0.0);
        outward(i, out, edges, gap - outer, from, count)
    }

    /// Comunica a las subrejillas donde quedan las pistas que abarcan.
    fn adopt_lines(&mut self, p: &Placed, rows: bool, lines: &[(f32, f32)], gap: f32) {
        for i in &p.items {
            if !self.is_subgrid(i.bx, rows) {
                continue;
            }
            let (a, lo, s, e) = if rows { (&p.rows, p.lo.0, i.area.0, i.area.1) } else { (&p.cols, p.lo.1, i.area.2, i.area.3) };
            let mut axis = SubAxis::new(a, s + lo, e - s, gap);
            let g = &i.st.flex;
            let own = if rows { g.row_gap.resolve(gap, 0.0) } else { g.column_gap.resolve(gap, 0.0) };
            let half = (own - gap) / 2.0;
            // En las filas, los margenes y rellenos porcentuales son del ancho de la zona, que
            // aqui no se conoce: se toman como cero, igual que al medir.
            let (m0, e0, e1, m1) = self.sub_edges(i.bx, &i.st, rows, 0.0);
            let spanned = &lines[s as usize..e as usize];
            let (top, last) = (spanned[0].0 + m0 + e0, spanned.len() - 1);
            let one = |(k, l): (usize, &(f32, f32))| {
                let from = if k == 0 { top } else { l.0 + half };
                let to = if k == last { l.1 - m1 - e1 } else { l.1 - half };
                (from - top, to.max(from) - top)
            };
            axis.lines = Some(spanned.iter().enumerate().map(one).collect());
            self.set_sub(i.bx, rows, axis);
        }
    }

    /// Absolutos hijos directos: su posicion estatica. La zona de los que piden lineas de la
    /// rejilla la da `GridZones`, como la de cualquier otro que contenga.
    fn grid_oofs(&mut self, b: u32, st: &ComputedStyle, zones: &GridZones, padding: Rect, oofs: &mut Vec<Oof>) {
        for i in 0..self.t.b(b).flow.len() {
            let c = self.t.b(b).flow[i];
            if !self.t.b(c).is(OOF) {
                continue;
            }
            let cst = self.st(c);
            let edge = |k: AlignKind, start: f32, len: f32, flip: bool| match k {
                AlignKind::Center => (start + len / 2.0, Edge::Center),
                AlignKind::End | AlignKind::FlexEnd | AlignKind::SelfEnd if !flip => (start + len, Edge::End),
                AlignKind::Right => (start + len, Edge::End),
                AlignKind::End | AlignKind::FlexEnd | AlignKind::SelfEnd | AlignKind::Left => (start, Edge::Start),
                _ if flip => (start + len, Edge::End),
                _ => (start, Edge::Start),
            };
            let own = if self.contains_oof(b, c) { zones.of(&cst, padding) } else { None };
            let zone = own.unwrap_or(zones.area);
            let js = match cst.flex.justify_self.kind {
                AlignKind::Auto => st.flex.justify_items.kind,
                k => k,
            };
            let (x, ax) = edge(js, zone.x, zone.w, rtl(st));
            let (y, ay) = edge(self_align(&cst, st).kind, zone.y, zone.h, false);
            oofs.push(Oof { bx: c, x, y, ax, ay });
        }
    }

    /// Alto especificado de un elemento, si es definido.
    fn item_height(&self, c: u32, area_w: f32, area_h: Option<f32>) -> Option<f32> {
        if self.t.b(c).kind == Kind::Replaced {
            return None;
        }
        self.definite_height(c, area_w, area_h)
    }

    /// Reemplazado que con `normal` conserva su tamano (imagenes, lienzos, marcos); los campos
    /// de formulario no.
    fn keeps_size(&self, b: u32) -> bool {
        self.t.b(b).kind == Kind::Replaced && !self.t.b(b).is(CONTROL)
    }

    /// Alineacion efectiva en el eje de las columnas y si la caja se estira.
    fn justify_self(&self, i: &Item, parent: &ComputedStyle) -> (Align, bool) {
        let a = i.st.flex.justify_self;
        let a = if a.kind == AlignKind::Auto { parent.flex.justify_items } else { a };
        let m = &i.st.surround;
        let auto = m.margin_left == AutoLength::Auto || m.margin_right == AutoLength::Auto;
        let fill = match a.kind {
            AlignKind::Stretch => true,
            AlignKind::Normal | AlignKind::Auto => !self.keeps_size(i.bx),
            _ => false,
        };
        (a, fill && !auto && i.st.layout.width == Size::Auto)
    }

    fn item_width(&mut self, i: &Item, st: &ComputedStyle, aw: f32, ah: Option<f32>) -> f32 {
        let avail = (aw - margins(&i.st, aw).used().hor()).max(0.0);
        let (_, stretch) = self.justify_self(i, st);
        if self.t.b(i.bx).kind == Kind::Replaced && !stretch {
            return self.replaced_size(i.bx, aw, ah, avail).0;
        }
        if stretch {
            return self.clamp_width(i.bx, avail, aw, avail);
        }
        self.used_width(i.bx, avail, true, (aw, ah))
    }

    /// Coloca un elemento en su zona (x, y, ancho, alto). `base` es cuanto baja para alinear
    /// su linea base.
    fn grid_item(&mut self, i: &Item, st: &ComputedStyle, area: (f32, f32, f32, f32), w: f32, base: Option<f32>) -> Link {
        let (x, y, aw, ah) = area;
        let m = margins(&i.st, aw);
        let u = m.used();
        let align = self_align(&i.st, st);
        let replaced = self.keeps_size(i.bx);
        let normal =
            i.st.flex.align_self.kind == AlignKind::Auto && st.flex.align_items.kind == AlignKind::Normal || i.st.flex.align_self.kind == AlignKind::Normal;
        let stretch = align.kind == AlignKind::Stretch
            && m.t.is_some()
            && m.b.is_some()
            && i.st.layout.height == Size::Auto
            && !(normal && (replaced || ratio_of(&i.st).is_some()));
        let h = if stretch { Some(snap(self.clamp_height(i.bx, (ah - u.ver()).max(0.0), aw, Some(ah)))) } else { self.item_height(i.bx, aw, Some(ah)) };
        let frag = self.layout(i.bx, &Constraint::new(w, aw, Some(ah)).height(h));
        let f = self.f.get(frag);
        let (fw, fh) = (f.w, f.h);
        let place = |free: f32, a: Option<f32>, z: Option<f32>, k: AlignKind, safe: bool, flip: bool| {
            let k = if safe && free < 0.0 { AlignKind::Start } else { k };
            match (a, z) {
                (None, None) => (free / 2.0).max(0.0),
                (None, Some(_)) => free.max(0.0),
                (Some(a), None) => a,
                (Some(a), Some(_)) => {
                    a + match k {
                        AlignKind::Center => free / 2.0,
                        AlignKind::End | AlignKind::FlexEnd | AlignKind::SelfEnd => {
                            if flip {
                                0.0
                            } else {
                                free
                            }
                        }
                        AlignKind::Right => free,
                        AlignKind::Left => 0.0,
                        _ if flip => free,
                        _ => 0.0,
                    }
                }
            }
        };
        let (js, _) = self.justify_self(i, st);
        let dx = place(aw - fw - u.hor(), m.l, m.r, js.kind, js.safe, rtl(st));
        let dy = match base {
            Some(b) => b + u.t,
            None => place(ah - fh - u.ver(), m.t, m.b, align.kind, align.safe, false),
        };
        Link { frag, x: x + dx, y: y + dy }
    }
}

/// Pasa las peticiones de los elementos de una subrejilla a las pistas del contenedor, donde
/// empieza en `from`: los de los extremos cargan con sus bordes y los demas, con la diferencia
/// entre los dos huecos.
fn outward(
    i: &Item,
    items: Vec<(std::ops::Range<usize>, Item)>,
    (m0, e0, e1, m1): (f32, f32, f32, f32),
    diff: f32,
    from: usize,
    count: usize,
) -> Vec<(std::ops::Range<usize>, Item)> {
    let mut out: Vec<_> = items
        .into_iter()
        .map(|(r, mut k)| {
            let a = if r.start == 0 { m0 + e0 } else { diff / 2.0 };
            let z = if r.end == count { m1 + e1 } else { diff / 2.0 };
            for v in [&mut k.min, &mut k.min_c, &mut k.max_c] {
                *v = (*v + a + z).max(0.0);
            }
            (r.start + from..r.end + from, k)
        })
        .collect();
    // Aunque este vacia, sus bordes ocupan.
    let own = m0 + e0 + e1 + m1;
    if own > 0.0 {
        let mut k = i.clone();
        (k.min, k.min_c, k.max_c) = (own, own, own);
        out.push((from..from + count, k));
    }
    out
}

/// Principio y final de cada pista.
type TrackLines<'a> = &'a [(f32, f32)];

/// Lineas de una rejilla ya colocada, para los absolutos que contiene, sean hijos o no.
pub(crate) struct GridZones<'a> {
    placed: &'a Placed,
    xs: TrackLines<'a>,
    ys: TrackLines<'a>,
    /// Caja de contenido, donde empiezan las pistas.
    area: Rect,
    rtl: bool,
}

impl GridZones<'_> {
    /// Zona que pide `st`, con el borde de `padding` en los lados que no dice. `None` si no
    /// nombra ninguna linea.
    pub(crate) fn of(&self, st: &ComputedStyle, padding: Rect) -> Option<Rect> {
        let g = &st.grid;
        let (c0, c1) = self.placed.cols.loose(&g.grid_column_start, &g.grid_column_end);
        let (r0, r1) = self.placed.rows.loose(&g.grid_row_start, &g.grid_row_end);
        if [c0, c1, r0, r1].iter().all(Option::is_none) {
            return None;
        }
        // Donde cae una linea, desde el origen de las pistas: tras el hueco si empieza la zona y
        // antes si la acaba. Fuera de la rejilla no hay linea.
        let at = |lines: TrackLines, lo: i32, line: Option<i32>, end: bool| {
            let i = usize::try_from(line? - lo).ok()?;
            let before = i.checked_sub(1).and_then(|i| lines.get(i)).map(|v| v.1);
            let after = lines.get(i).map(|v| v.0);
            if end { before.or(after) } else { after.or(before) }
        };
        let span = |lo: f32, hi: f32| (lo, (hi - lo).max(0.0));
        let (lo_row, lo_col) = self.placed.lo;
        let (left, right) = (at(self.xs, lo_col, c0, false), at(self.xs, lo_col, c1, true));
        let (x, w) = if self.rtl {
            // Las columnas se cuentan desde la derecha.
            let turn = |v: f32| self.area.right() - v;
            span(right.map_or(padding.x, turn), left.map_or(padding.right(), turn))
        } else {
            span(left.map_or(padding.x, |v| self.area.x + v), right.map_or(padding.right(), |v| self.area.x + v))
        };
        let (top, bottom) = (at(self.ys, lo_row, r0, false), at(self.ys, lo_row, r1, true));
        let (y, h) = span(top.map_or(padding.y, |v| self.area.y + v), bottom.map_or(padding.bottom(), |v| self.area.y + v));
        Some(Rect::new(x, y, w, h))
    }
}

/// Espacio definido y minimo en cada eje, para las repeticiones automaticas.
#[derive(Clone, Copy)]
struct Room2 {
    w: (Option<f32>, Option<f32>),
    h: (Option<f32>, Option<f32>),
}

/// `justify-content` con `left` y `right` traducidos a la direccion de la rejilla.
fn justify_grid(st: &ComputedStyle) -> Align {
    let a = st.flex.justify_content;
    let kind = match (a.kind, rtl(st)) {
        (AlignKind::Left, false) | (AlignKind::Right, true) => AlignKind::Start,
        (AlignKind::Left, true) | (AlignKind::Right, false) => AlignKind::End,
        (k, _) => k,
    };
    Align { kind, ..a }
}

/// Filas de tamano fijo con su tamano ya puesto.
fn px_rows(t: &[Track]) -> Vec<Track> {
    let size = |k: &Track| match (k.min, k.max) {
        (MinFn::Px(a), MaxFn::Px(b)) => b.max(a),
        _ => 0.0,
    };
    t.iter().map(|k| Track { base: size(k), ..*k }).collect()
}

/// Marca las pistas de `auto-fit` que no ocupa ningun elemento.
fn collapse_empty(t: &mut [Track], a: &Axis, lo: i32, used: impl Iterator<Item = (i32, i32)>) {
    if a.fit.is_empty() {
        return;
    }
    let mut busy = vec![false; t.len()];
    for (s, e) in used {
        busy[s as usize..e as usize].iter_mut().for_each(|b| *b = true);
    }
    for i in a.fit.clone() {
        let k = (i as i32 - lo) as usize;
        if !busy[k] {
            let zero = Track { min: MinFn::Px(0.0), max: MaxFn::Px(0.0), ..t[k] };
            t[k] = Track { collapsed: true, ..zero };
        }
    }
}
