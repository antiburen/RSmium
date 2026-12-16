//! Tablas: rejilla de celdas, reparto de anchos automatico y fijo, altos y posiciones.

use crate::borders::{Grid, collapse};
use crate::engine::{Engine, margins, padding, rtl};
use crate::fragment::*;
use crate::geom::{Rect, Sides, snap};
use crate::limits::{MAX_COLSPAN, MAX_ROWSPAN, MAX_TABLE_COLUMNS};
use crate::positioned::relative_offset;
use crate::tree::{Cache, Kind, flag::*};
use rsm_css::ComputedStyle;
use rsm_css::values::*;
use std::rc::Rc;

pub(crate) struct Cell {
    pub bx: u32,
    pub row: usize,
    pub col: usize,
    pub rows: usize,
    pub cols: usize,
}

pub(crate) struct Row {
    pub bx: u32,
    pub cells: std::ops::Range<usize>,
    pub collapsed: bool,
}

/// Columna declarada con `<col>` o `<colgroup>`.
#[derive(Clone, Copy)]
pub(crate) struct Col {
    pub bx: u32,
    pub group: u32,
}

/// Estructura de una tabla, que no depende del ancho disponible.
pub(crate) struct Model {
    pub rows: Vec<Row>,
    pub cells: Vec<Cell>,
    pub cols: Vec<Option<Col>>,
    /// (grupo, primera fila, filas).
    pub groups: Vec<(u32, usize, usize)>,
    pub captions: Vec<u32>,
    pub oofs: Vec<u32>,
    pub columns: usize,
    pub spacing: (f32, f32),
    pub edges: Vec<CollapsedLine>,
}

/// Borde colapsado en unidades de rejilla: se convierte en px al conocer las pistas.
#[derive(Clone, Copy)]
pub(crate) struct CollapsedLine {
    pub row: usize,
    pub col: usize,
    pub vertical: bool,
    pub width: f32,
    pub bx: u32,
    pub side: u8,
}

#[derive(Clone, Copy, Default, Debug)]
struct Track {
    min: f32,
    max: f32,
    pct: Option<f32>,
    fixed: bool,
}

pub(crate) use crate::tree::NONE;

impl Engine<'_> {
    fn span(&self, c: u32, name: &str, max: usize) -> usize {
        let x = self.t.b(c);
        if x.part != crate::tree::Part::Element {
            return 1;
        }
        let v = x
            .node
            .and_then(|n| self.doc.attr(n, name))
            .and_then(|v| v.trim().parse().ok());
        match v {
            Some(0) if name == "rowspan" => max,
            Some(0) | None => 1,
            Some(n) => usize::min(n, max),
        }
    }

    /// Estructura de la tabla, calculada ahora o recordada.
    pub fn table_model(&mut self, b: u32) -> Rc<Model> {
        if let Some(m) = self.t.b(b).cache.as_ref().and_then(|c| c.table.clone()) {
            return m;
        }
        let m = Rc::new(self.build_model(b));
        self.t
            .bm(b)
            .cache
            .get_or_insert_with(Box::<Cache>::default)
            .table = Some(m.clone());
        m
    }

    fn build_model(&mut self, b: u32) -> Model {
        let st = self.st(b);
        let collapsed = st.inherited.border_collapse == BorderCollapse::Collapse;
        let sp = &st.inherited.border_spacing;
        let spacing = if collapsed {
            (0.0, 0.0)
        } else {
            (snap(sp.x.resolve(0.0)), snap(sp.y.resolve(0.0)))
        };
        let mut m = Model {
            rows: Vec::new(),
            cells: Vec::new(),
            cols: Vec::new(),
            groups: Vec::new(),
            captions: Vec::new(),
            oofs: Vec::new(),
            columns: 0,
            spacing,
            edges: Vec::new(),
        };
        let (mut head, mut body, mut foot) = (Vec::new(), Vec::new(), Vec::new());
        for &c in &self.t.b(b).flow {
            let x = self.t.b(c);
            match x.kind {
                _ if x.is(OOF) => m.oofs.push(c),
                _ if x.is(CAPTION) => m.captions.push(c),
                Kind::RowGroup if x.is(HEADER) && head.is_empty() => head.push(c),
                Kind::RowGroup if x.is(FOOTER) && foot.is_empty() => foot.push(c),
                Kind::RowGroup | Kind::Row => body.push(c),
                Kind::Col => {
                    let n = self.span(c, "span", MAX_COLSPAN);
                    m.cols
                        .extend((0..n).map(|_| Some(Col { bx: c, group: NONE })));
                }
                Kind::ColGroup => {
                    let kids = x.flow.clone();
                    if kids.is_empty() {
                        let n = self.span(c, "span", MAX_COLSPAN);
                        m.cols
                            .extend((0..n).map(|_| Some(Col { bx: c, group: NONE })));
                    }
                    for &k in &kids {
                        let n = self.span(k, "span", MAX_COLSPAN);
                        m.cols.extend((0..n).map(|_| Some(Col { bx: k, group: c })));
                    }
                }
                _ => {}
            }
        }
        m.cols.truncate(MAX_TABLE_COLUMNS);
        for s in head.into_iter().chain(body).chain(foot) {
            let first = m.rows.len();
            if self.t.b(s).kind == Kind::Row {
                // Las filas sueltas seguidas forman un grupo implicito.
                match m.groups.last_mut() {
                    Some(g) if g.0 == NONE => g.2 += 1,
                    _ => m.groups.push((NONE, first, 1)),
                }
                m.rows.push(self.new_row(s, NONE));
                continue;
            }
            let rows: Vec<u32> = self.t.b(s).flow.to_vec();
            for r in rows {
                if self.t.b(r).is(OOF) {
                    m.oofs.push(r);
                } else {
                    m.rows.push(self.new_row(r, s));
                }
            }
            m.groups.push((s, first, m.rows.len() - first));
        }
        for g in 0..m.groups.len() {
            self.place_cells(&mut m, g);
        }
        m.columns = m.columns.max(m.cols.len());
        m.cols.resize(m.columns, None);
        if collapsed {
            let (grid, outer) = collapse(self, b, &m);
            self.store_borders(b, &m, &grid, outer);
            m.edges = grid.lines(&m);
        }
        m
    }

    fn new_row(&self, bx: u32, group: u32) -> Row {
        let hidden =
            |b: u32| b != NONE && self.t.b(b).style.inherited.visibility == Visibility::Collapse;
        Row {
            bx,
            cells: 0..0,
            collapsed: hidden(bx) || hidden(group),
        }
    }

    fn place_cells(&self, m: &mut Model, g: usize) {
        let (_, first, n) = m.groups[g];
        // Filas que aun ocupa cada columna por un `rowspan` anterior.
        let mut busy: Vec<usize> = Vec::new();
        for r in first..first + n {
            let start = m.cells.len();
            let mut col = 0;
            let kids: Vec<u32> = self.t.b(m.rows[r].bx).flow.to_vec();
            for c in kids {
                if self.t.b(c).is(OOF) {
                    m.oofs.push(c);
                    continue;
                }
                while busy.get(col).is_some_and(|v| *v > 0) {
                    col += 1;
                }
                if col >= MAX_TABLE_COLUMNS {
                    break;
                }
                let cols = self
                    .span(c, "colspan", MAX_COLSPAN)
                    .min(MAX_TABLE_COLUMNS - col);
                let rows = self.span(c, "rowspan", MAX_ROWSPAN).min(first + n - r);
                m.cells.push(Cell {
                    bx: c,
                    row: r,
                    col,
                    rows,
                    cols,
                });
                if busy.len() < col + cols {
                    busy.resize(col + cols, 0);
                }
                busy[col..col + cols].iter_mut().for_each(|v| *v = rows);
                col += cols;
                m.columns = m.columns.max(col);
            }
            m.rows[r].cells = start..m.cells.len();
            busy.iter_mut().for_each(|v| *v = v.saturating_sub(1));
        }
    }

    /// Guarda los bordes que decide el colapso. Una celda cuyo borde cambia se vuelve a medir.
    fn store_borders(&mut self, b: u32, m: &Model, g: &Grid, outer: Sides) {
        for (i, c) in m.cells.iter().enumerate() {
            let s = g.cell(i);
            if self.t.borders.insert(c.bx, s) != Some(s) {
                self.t.bm(c.bx).cache = None;
            }
        }
        self.t.borders.insert(b, outer);
    }

    // --- Anchos ---

    /// Restricciones de una celda o columna segun su estilo: (min, max, porcentaje, fijo).
    fn cell_track(&mut self, c: u32) -> Track {
        let st = self.st(c);
        let l = &st.layout;
        let (mut min, mut max) = self.min_max(c);
        let extra = self.edges(c, 0.0).hor();
        let px = |e: &Self, s: &Size| match s {
            Size::Length(rsm_css::LengthPercentage::Px(v)) => Some(e.to_border_box(&st, *v, extra)),
            _ => None,
        };
        if let Some(v) = px(self, &l.min_width) {
            (min, max) = (min.max(v), max.max(v));
        }
        let pct = match &l.width {
            Size::Length(p) if p.has_percent() => Some(p.resolve(100.0).clamp(0.0, 100.0)),
            _ => None,
        };
        let mut fixed = false;
        if let Some(v) = px(self, &l.width).filter(|v| *v > 0.0) {
            (max, fixed) = (min.max(v), true);
        }
        if let Some(v) = px(self, &l.max_width) {
            max = max.min(v).max(min);
        }
        Track {
            min,
            max,
            pct,
            fixed,
        }
    }

    fn tracks(&mut self, m: &Model) -> Vec<Track> {
        let mut t = vec![Track::default(); m.columns];
        for (i, c) in m.cols.iter().enumerate() {
            let Some(c) = c else { continue };
            let w = match &self.t.b(c.bx).style.layout.width {
                Size::Auto if c.group != NONE => &self.t.b(c.group).style.layout.width,
                w => w,
            };
            match w {
                Size::Length(rsm_css::LengthPercentage::Px(v)) if *v > 0.0 => {
                    t[i].max = snap(*v);
                    t[i].fixed = true;
                }
                Size::Length(p) if p.has_percent() => {
                    t[i].pct = Some(p.resolve(100.0).clamp(0.0, 100.0));
                }
                _ => {}
            }
        }
        let mut wide: Vec<(usize, Track)> = Vec::new();
        for (i, c) in m.cells.iter().enumerate() {
            let k = self.cell_track(c.bx);
            if c.cols > 1 {
                wide.push((i, k));
                continue;
            }
            let d = &mut t[c.col];
            // Un ancho fijo manda sobre los automaticos, pero nunca por debajo del minimo.
            d.max = match (d.fixed, k.fixed) {
                (true, false) => d.max.max(k.min),
                (false, true) => k.max.max(d.min),
                _ => d.max.max(k.max),
            };
            d.fixed |= k.fixed;
            d.min = d.min.max(k.min);
            d.max = d.max.max(d.min);
            if let Some(p) = k.pct {
                d.pct = Some(d.pct.map_or(p, |q: f32| q.max(p)));
            }
        }
        t.iter_mut().for_each(|d| d.max = d.max.max(d.min));
        wide.sort_by_key(|w| m.cells[w.0].cols);
        for (i, k) in wide {
            let c = &m.cells[i];
            spread_cell(&mut t[c.col..c.col + c.cols], k, m.spacing.0);
        }
        // Los porcentajes no pasan de 100 en total.
        let mut left = 100.0f32;
        for d in &mut t {
            if let Some(p) = &mut d.pct {
                *p = p.min(left);
                left -= *p;
            }
        }
        t
    }

    /// Huecos entre columnas y en los extremos.
    fn gaps(m: &Model) -> f32 {
        if m.columns == 0 {
            0.0
        } else {
            m.spacing.0 * (m.columns + 1) as f32
        }
    }

    /// Anchos que la tabla aporta a su contenedor. Dentro de otra tabla, de un flex o de un
    /// grid los porcentajes de sus columnas no la ensanchan, como en Chrome.
    pub fn table_contribution(&mut self, b: u32) -> (f32, f32) {
        let mut up = self.t.b(b).host;
        while up != NONE && !self.t.b(up).is(CELL) {
            up = self.t.b(up).host;
        }
        let m = self.min_max(b);
        if up == NONE && !self.t.b(b).is(ITEM) {
            return m;
        }
        let (mn, mx) = self.table_min_max(b, false);
        let extra = self.edges(b, 0.0).hor();
        (mn + extra, mx.max(mn) + extra)
    }

    /// `scaled`: las columnas porcentuales piden una tabla en la que quepan con su proporcion.
    pub fn table_min_max(&mut self, b: u32, scaled: bool) -> (f32, f32) {
        let m = self.table_model(b);
        let gaps = Self::gaps(&m);
        let st = self.st(b);
        let mut t = self.tracks(&m);
        if !scaled {
            t.iter_mut().for_each(|d| d.pct = None);
        }
        let mut min: f32 = t.iter().map(|d| d.min).sum();
        let mut max: f32 = t.iter().map(|d| d.max).sum();
        let pct: f32 = t.iter().filter_map(|d| d.pct).sum();
        let others: f32 = t.iter().filter(|d| d.pct.is_none()).map(|d| d.max).sum();
        if pct > 0.0 {
            for d in &t {
                if let Some(p) = d.pct.filter(|p| *p > 0.0) {
                    max = max.max(d.max * 100.0 / p);
                }
            }
            if others > 0.0 {
                max = if pct < 100.0 {
                    max.max(others * 100.0 / (100.0 - pct))
                } else {
                    1e6
                };
            }
        }
        if st.layout.table_layout == TableLayout::Fixed && st.layout.width != Size::Auto {
            let fixed = self.fixed_columns(&m, 0.0);
            min = fixed.iter().sum();
            max = max.max(min);
        }
        let extra = self.edges(b, 0.0).hor();
        for &c in &m.captions {
            let c = self.outer_contribution(c).0 - extra - gaps;
            (min, max) = (min.max(c), max.max(c));
        }
        (min + gaps, max + gaps)
    }

    /// Anchos del algoritmo fijo para un total de `total` px.
    fn fixed_columns(&mut self, m: &Model, total: f32) -> Vec<f32> {
        let mut t = vec![Track::default(); m.columns];
        let mut set = vec![false; m.columns];
        let mut apply =
            |t: &mut Vec<Track>, col: usize, n: usize, w: Option<f32>, p: Option<f32>| {
                for d in col..(col + n).min(m.columns) {
                    if set[d] || (w.is_none() && p.is_none()) {
                        continue;
                    }
                    set[d] = true;
                    (t[d].max, t[d].fixed) = (w.unwrap_or(0.0) / n as f32, w.is_some());
                    t[d].pct = p.map(|p| p / n as f32);
                }
            };
        let value = |e: &Self, st: &ComputedStyle, extra: f32| match &st.layout.width {
            Size::Length(rsm_css::LengthPercentage::Px(v)) => {
                (Some(e.to_border_box(st, *v, extra)), None)
            }
            Size::Length(p) => (None, Some(p.resolve(100.0).max(0.0))),
            _ => (None, None),
        };
        // Lo que una celda porcentual suma a su parte con `content-box`.
        let mut plus = vec![0.0; m.columns];
        for (i, c) in m.cols.iter().enumerate() {
            if let Some(c) = c {
                let (w, p) = value(self, &self.st(c.bx), 0.0);
                apply(&mut t, i, 1, w, p);
            }
        }
        for c in m
            .rows
            .first()
            .map_or(&[][..], |r| &m.cells[r.cells.clone()])
        {
            let (w, p) = value(self, &self.st(c.bx), self.edges(c.bx, 0.0).hor());
            let w = w.map(|w| (w - m.spacing.0 * (c.cols - 1) as f32).max(0.0));
            if p.is_some() && self.t.b(c.bx).style.layout.box_sizing == BoxSizing::ContentBox {
                plus[c.col] = self.edges(c.bx, 0.0).hor();
            }
            apply(&mut t, c.col, c.cols, w, p);
        }
        let mut out: Vec<f32> = t
            .iter()
            .zip(&plus)
            .map(|(d, e)| d.pct.map_or(d.max, |p| total * p / 100.0 + e))
            .collect();
        let used: f32 = out.iter().sum();
        let free = total - used;
        let autos = set.iter().filter(|s| !**s).count();
        if free > 0.0 && autos > 0 {
            for (o, s) in out.iter_mut().zip(&set) {
                if !s {
                    *o = free / autos as f32;
                }
            }
        } else if free > 0.0 && used > 0.0 {
            let any_fixed = t.iter().any(|d| d.fixed && d.max > 0.0);
            let grow = |d: &Track| !any_fixed || d.fixed;
            let base: f32 = out
                .iter()
                .zip(&t)
                .filter(|(_, d)| grow(d))
                .map(|(o, _)| *o)
                .sum();
            for (o, d) in out.iter_mut().zip(&t) {
                if grow(d) && base > 0.0 {
                    *o += free * *o / base;
                }
            }
        }
        out
    }

    // --- Colocacion ---

    pub fn table(&mut self, b: u32, cs: &Constraint) -> Frag {
        let st = self.st(b);
        let m = self.table_model(b);
        let e = self.edges(b, cs.cb_w);
        let collapsed = st.inherited.border_collapse == BorderCollapse::Collapse;
        let (sx, sy) = m.spacing;
        let gaps = Self::gaps(&m);
        let min = self.min_max(b).0 + e.hor() - self.edges(b, 0.0).hor();
        let w = cs.w.max(min);
        let total = (w - e.hor() - gaps).max(0.0);
        let fixed = st.layout.table_layout == TableLayout::Fixed && st.layout.width != Size::Auto;
        let cols = if fixed {
            self.fixed_columns(&m, total)
        } else {
            let t = self.tracks(&m);
            spread(&t, total)
        };
        let cols: Vec<f32> = cols.into_iter().map(snap).collect();

        // Posicion de cada columna dentro de la rejilla.
        let mut xs = Vec::with_capacity(cols.len() + 1);
        let mut x = e.l + sx;
        for c in &cols {
            xs.push(x);
            x += c + sx;
        }
        xs.push(x);
        let inner_w = (w - e.hor() - if cols.is_empty() { 0.0 } else { 2.0 * sx }).max(0.0);
        let width = |c: &Cell| xs[c.col + c.cols - 1] + cols[c.col + c.cols - 1] - xs[c.col];

        let want =
            cs.h.or_else(|| self.definite_height(b, cs.cb_w, cs.cb_h))
                .or_else(|| {
                    let v = self.clamp_height(b, 0.0, cs.cb_w, cs.cb_h);
                    (v > e.ver()).then_some(v)
                });
        let inner_h = want.map(|h| (h - e.ver()).max(0.0));
        let (heights, baselines, fixed) = self.row_heights(&m, &width, w, inner_h);
        let mut ys = Vec::with_capacity(heights.len() + 1);
        let mut y = e.t;
        let mut any = false;
        for (r, h) in heights.iter().enumerate() {
            if !m.rows[r].collapsed {
                y += sy;
                any = true;
            }
            ys.push(y);
            y += h;
        }
        ys.push(y + sy);
        let content_h = if any || !m.rows.is_empty() {
            y + sy - e.t
        } else {
            0.0
        };
        let grid_h = content_h.max(inner_h.unwrap_or(0.0)) + e.ver();

        // Fragmentos: rejilla, grupos, filas y celdas.
        let right = rtl(&st);
        let flip = |x: f32, len: f32| if right { w - x - len } else { x };
        let mut kids = Vec::new();
        self.column_frags(
            &m,
            (&xs, &cols),
            (e.t + sy, (content_h - 2.0 * sy).max(0.0)),
            &flip,
            &mut kids,
        );
        let mut first = f32::NAN;
        for &(g, from, n) in &m.groups {
            let mut rows = Vec::new();
            let top = ys.get(from).copied().unwrap_or(e.t + sy);
            let last = from + n;
            let bottom = if n > 0 {
                ys[last - 1] + heights[last - 1]
            } else {
                top
            };
            let gx = flip(e.l + sx, inner_w);
            for r in from..last {
                let row = &m.rows[r];
                let mut cells = Vec::new();
                for c in &m.cells[row.cells.clone()] {
                    let z = (c.row + c.rows - 1).min(m.rows.len() - 1);
                    let h = if row.collapsed {
                        0.0
                    } else {
                        ys[z] + heights[z] - ys[r]
                    };
                    let cw = width(c);
                    let con = Constraint {
                        soft: !(self.t.b(c.bx).is(PCT_KIDS) && (want.is_some() || fixed[r])),
                        shift: self.baseline_shift(c, baselines[r], cw, w),
                        ..Constraint::new(cw, w, None).height(Some(h))
                    };
                    let frag = self.layout(c.bx, &con);
                    let rel = relative_offset(&self.t.b(c.bx).style, w, None);
                    cells.push(Link {
                        frag,
                        x: flip(xs[c.col], cw) - gx + rel.0,
                        y: rel.1,
                    });
                }
                let mut f = Frag::new(row.bx, inner_w, heights[r]);
                if !baselines[r].is_nan() {
                    (f.first, f.last) = (baselines[r], baselines[r]);
                }
                if first.is_nan() {
                    first = ys[r]
                        + if f.first.is_nan() {
                            heights[r]
                        } else {
                            f.first
                        };
                }
                f.kids = cells.into();
                let link = self.finish_part(
                    f,
                    if g == NONE {
                        (gx, ys[r])
                    } else {
                        (0.0, ys[r] - top)
                    },
                );
                if g == NONE {
                    kids.push(link)
                } else {
                    rows.push(link)
                }
            }
            if g != NONE {
                let mut f = Frag::new(g, inner_w, bottom - top);
                f.kids = rows.into();
                kids.push(self.finish_part(f, (gx, top)));
            }
        }
        let mut grid = Frag::new(b, w, grid_h);
        grid.flags = frag_flag::TABLE_GRID;
        grid.border = self.border(b);
        grid.padding = if collapsed {
            Sides::default()
        } else {
            padding(&st, cs.cb_w)
        };
        grid.kids = kids.into();
        self.finish_overflow(&mut grid);
        if !m.edges.is_empty() {
            let line = |l: &CollapsedLine| {
                let x = xs[l.col.min(xs.len() - 1)];
                let y = ys[l.row.min(ys.len() - 1)];
                let length = if l.vertical {
                    heights.get(l.row).copied().unwrap_or(0.0)
                } else {
                    cols.get(l.col).copied().unwrap_or(0.0)
                };
                CollapsedEdge {
                    x: if l.vertical {
                        flip(x, 0.0)
                    } else {
                        flip(x, length)
                    },
                    y,
                    length,
                    width: l.width,
                    vertical: l.vertical,
                    bx: l.bx,
                    side: l.side,
                }
            };
            grid.extra.get_or_insert_with(Default::default).edges =
                m.edges.iter().map(line).collect();
        }
        self.wrap_table(b, &m, grid, first)
    }

    /// Envoltorio con los titulos, que es la caja que ve el resto del layout.
    fn wrap_table(&mut self, b: u32, m: &Model, grid: Frag, first: f32) -> Frag {
        let (w, h) = (grid.w, grid.h);
        let pending = self.inherited_oofs(&grid);
        let mut oofs = Vec::new();
        let id = self.f.add(grid);
        let mut kids = Vec::new();
        let mut y = 0.0;
        let (below, above): (Vec<u32>, Vec<u32>) = m
            .captions
            .iter()
            .partition(|&&c| self.t.b(c).style.inherited.caption_side == CaptionSide::Bottom);
        let mut caption = |e: &mut Self, c: u32, y: &mut f32, kids: &mut Vec<Link>| {
            let st = e.st(c);
            let mg = margins(&st, w).used();
            let cw = e.used_width(c, (w - mg.hor()).max(0.0), false, (w, None));
            let frag = e.layout(c, &Constraint::new(cw, w, None));
            let free = (w - cw - mg.hor()).max(0.0);
            let auto = margins(&st, w);
            let x = mg.l
                + match (auto.l, auto.r) {
                    (None, None) => free / 2.0,
                    (None, _) => free,
                    _ => 0.0,
                };
            let f = e.f.get(frag);
            kids.push(Link {
                frag,
                x,
                y: *y + mg.t,
            });
            oofs.extend(f.oofs().iter().map(|o| Oof {
                x: o.x + x,
                y: o.y + *y + mg.t,
                ..*o
            }));
            *y += mg.ver() + f.h;
        };
        for c in above {
            caption(self, c, &mut y, &mut kids);
        }
        let top = y;
        kids.push(Link {
            frag: id,
            x: 0.0,
            y,
        });
        y += h;
        for c in below {
            caption(self, c, &mut y, &mut kids);
        }
        oofs.extend(pending.into_iter().map(|o| Oof { y: o.y + top, ..o }));
        let mut f = Frag::new(b, w, y);
        if !first.is_nan() {
            (f.first, f.last) = (top + first, top + first);
        }
        f.kids = kids.into();
        self.finish_overflow(&mut f);
        for &c in &m.oofs {
            oofs.push(Oof {
                bx: c,
                x: 0.0,
                y: top,
                ax: Edge::Start,
                ay: Edge::Start,
            });
        }
        self.settle_oofs(b, f, oofs)
    }

    /// Cierra una fila o un grupo: desbordamiento, absolutos propios y pendientes.
    fn finish_part(&mut self, mut f: Frag, at: (f32, f32)) -> Link {
        let b = f.bx;
        self.finish_overflow(&mut f);
        let oofs = self.inherited_oofs(&f);
        let f = self.settle_oofs(b, f, oofs);
        let rel = relative_offset(&self.t.b(b).style, f.w, None);
        Link {
            frag: self.f.add(f),
            x: at.0 + rel.0,
            y: at.1 + rel.1,
        }
    }

    /// Fragmentos de las columnas declaradas, para sus fondos.
    fn column_frags(
        &mut self,
        m: &Model,
        tracks: (&[f32], &[f32]),
        span: (f32, f32),
        flip: &dyn Fn(f32, f32) -> f32,
        kids: &mut Vec<Link>,
    ) {
        let (xs, cols) = tracks;
        let mut i = 0;
        while i < m.cols.len() {
            let Some(c) = m.cols[i] else {
                i += 1;
                continue;
            };
            let same = |k: &Option<Col>, by: fn(&Col) -> u32| k.is_some_and(|k| by(&k) == by(&c));
            let n = m.cols[i..].iter().take_while(|k| same(k, |k| k.bx)).count();
            let mut push = |e: &mut Self, bx: u32, n: usize| {
                let w = xs[i + n - 1] + cols[i + n - 1] - xs[i];
                let frag = e.f.add(Frag::new(bx, w, span.1));
                kids.push(Link {
                    frag,
                    x: flip(xs[i], w),
                    y: span.0,
                });
            };
            let starts = c.group != NONE && (i == 0 || !same(&m.cols[i - 1], |k| k.group));
            if starts {
                let g = m.cols[i..]
                    .iter()
                    .take_while(|k| same(k, |k| k.group))
                    .count();
                push(self, c.group, g);
            }
            push(self, c.bx, n);
            i += n;
        }
    }

    fn cell_baseline(&self, c: u32) -> bool {
        !matches!(
            self.t.b(c).style.layout.vertical_align,
            VerticalAlign::Top | VerticalAlign::Middle | VerticalAlign::Bottom
        )
    }

    /// Cuanto hay que bajar una celda para alinear su linea base con la de la fila.
    fn baseline_shift(&mut self, c: &Cell, row: f32, w: f32, cb: f32) -> f32 {
        if row.is_nan() || !self.cell_baseline(c.bx) {
            return 0.0;
        }
        let f = self.layout(c.bx, &Constraint::new(w, cb, None));
        let f = self.f.get(f);
        let own = if f.first.is_nan() {
            f.h - f.border.b - f.padding.b
        } else {
            f.first
        };
        (row - own).max(0.0)
    }

    /// Altos de las filas y linea base de cada una.
    fn row_heights(
        &mut self,
        m: &Model,
        width: &dyn Fn(&Cell) -> f32,
        table_w: f32,
        inner_h: Option<f32>,
    ) -> (Vec<f32>, Vec<f32>, Vec<bool>) {
        let sy = m.spacing.1;
        let n = m.rows.len();
        let (mut heights, mut bases) = (vec![0.0f32; n], vec![f32::NAN; n]);
        // Alto especificado: px, porcentaje o ninguno.
        let mut fixed = vec![false; n];
        let mut pct: Vec<Option<f32>> = vec![None; n];
        let mut spanning = Vec::new();
        for (r, row) in m.rows.iter().enumerate() {
            match &self.t.b(row.bx).style.layout.height {
                Size::Length(rsm_css::LengthPercentage::Px(v)) if *v > 0.0 => {
                    heights[r] = snap(*v);
                    fixed[r] = true;
                }
                Size::Length(p) if p.has_percent() => pct[r] = Some(p.resolve(100.0)),
                _ => {}
            }
            let (mut up, mut down, mut plain) = (0.0f32, 0.0f32, 0.0f32);
            let mut has_base = false;
            for c in &m.cells[row.cells.clone()] {
                let w = width(c);
                let id = self.layout(c.bx, &Constraint::new(w, table_w, None));
                let f = self.f.get(id);
                let h = f.h;
                if c.rows > 1 {
                    spanning.push((c.rows, r, h));
                }
                if self.cell_baseline(c.bx) {
                    let base = if f.first.is_nan() {
                        h - f.border.b - f.padding.b
                    } else {
                        f.first
                    };
                    up = up.max(base);
                    has_base = true;
                    if c.rows == 1 {
                        down = down.max(h - base);
                    }
                } else if c.rows == 1 {
                    plain = plain.max(h);
                }
                match &self.t.b(c.bx).style.layout.height {
                    Size::Length(p) if p.has_percent() && c.rows == 1 => {
                        pct[r] = Some(pct[r].unwrap_or(0.0).max(p.resolve(100.0)));
                    }
                    Size::Length(p) if !p.is_zero() && c.rows == 1 => fixed[r] = true,
                    _ => {}
                }
            }
            heights[r] = heights[r].max(up + down).max(plain);
            if has_base {
                bases[r] = up;
            }
            if row.collapsed {
                heights[r] = 0.0;
            }
        }
        // Las celdas que ocupan varias filas reparten lo que les falta.
        spanning.sort_by_key(|s| s.0);
        for (k, r, h) in spanning {
            let z = (r + k).min(n);
            let have: f32 = heights[r..z].iter().sum::<f32>() + sy * (z - r - 1) as f32;
            if h > have {
                let free: Vec<usize> = (r..z).filter(|&i| !m.rows[i].collapsed).collect();
                let auto: Vec<usize> = free
                    .iter()
                    .copied()
                    .filter(|&i| !fixed[i] && pct[i].is_none())
                    .collect();
                grow_rows(
                    &mut heights,
                    if auto.is_empty() { &free } else { &auto },
                    h - have,
                );
            }
        }
        // Alto que sobra en la tabla: primero los porcentajes, despues las filas automaticas.
        if let Some(total) = inner_h {
            let live: Vec<usize> = (0..n).filter(|&r| !m.rows[r].collapsed).collect();
            let room = (total - sy * (live.len() + 1) as f32).max(0.0);
            let sum = |h: &[f32]| h.iter().sum::<f32>();
            for &r in &live {
                if let Some(p) = pct[r] {
                    let want = snap(room * p / 100.0);
                    let limit = room - sum(&heights) + heights[r];
                    heights[r] = heights[r].max(want.min(limit));
                }
            }
            let free = room - sum(&heights);
            if free > 0.0 && !live.is_empty() {
                let auto: Vec<usize> = live
                    .iter()
                    .copied()
                    .filter(|&r| !fixed[r] && pct[r].is_none())
                    .collect();
                let pick: Vec<usize> = live.iter().copied().filter(|&r| pct[r].is_none()).collect();
                let to = if !auto.is_empty() {
                    &auto
                } else if !pick.is_empty() {
                    &pick
                } else {
                    &live
                };
                grow_rows(&mut heights, to, free);
            }
        }
        (heights, bases, fixed)
    }
}

/// Anade `extra` a esas filas en proporcion a su alto, o a partes iguales si no tienen.
fn grow_rows(heights: &mut [f32], rows: &[usize], extra: f32) {
    let sum: f32 = rows.iter().map(|&r| heights[r]).sum();
    for &r in rows {
        heights[r] += if sum > 0.0 {
            extra * heights[r] / sum
        } else {
            extra / rows.len().max(1) as f32
        };
    }
}

/// Reparte lo que exige una celda que ocupa varias columnas.
fn spread_cell(t: &mut [Track], k: Track, gap: f32) {
    let gaps = gap * (t.len() - 1) as f32;
    let (min, max) = ((k.min - gaps).max(0.0), (k.max - gaps).max(0.0));
    if let Some(p) = k.pct {
        let have: f32 = t.iter().filter_map(|d| d.pct).sum();
        let free: Vec<usize> = (0..t.len()).filter(|&i| t[i].pct.is_none()).collect();
        let sum: f32 = free.iter().map(|&i| t[i].max).sum();
        if p > have {
            for &i in &free {
                let share = if sum > 0.0 {
                    t[i].max / sum
                } else {
                    1.0 / free.len() as f32
                };
                t[i].pct = Some((p - have) * share);
            }
        }
    }
    let add = |t: &mut [Track], want: f32, get: fn(&mut Track) -> &mut f32| {
        let have: f32 = t.iter_mut().map(|d| *get(d)).sum();
        let extra = want - have;
        if extra <= 0.0 {
            return;
        }
        let auto = t.iter().any(|d| !d.fixed && d.pct.is_none());
        let pick = |d: &Track| !auto || (!d.fixed && d.pct.is_none());
        let sum: f32 = t.iter().filter(|d| pick(d)).map(|d| d.max).sum();
        let n = t.iter().filter(|d| pick(d)).count().max(1) as f32;
        for d in t.iter_mut() {
            if pick(d) {
                let share = if sum > 0.0 { d.max / sum } else { 1.0 / n };
                *get(d) += extra * share;
            }
        }
    };
    add(t, min, |d| &mut d.min);
    t.iter_mut().for_each(|d| d.max = d.max.max(d.min));
    add(t, max, |d| &mut d.max);
}

/// Reparte `total` px entre las columnas, interpolando entre los anchos minimos, los
/// porcentuales, los fijos y los maximos.
fn spread(t: &[Track], total: f32) -> Vec<f32> {
    let of_pct = |d: &Track| d.pct.map(|p| (total * p / 100.0).max(d.min));
    let min: Vec<f32> = t.iter().map(|d| d.min).collect();
    let pct: Vec<f32> = t.iter().map(|d| of_pct(d).unwrap_or(d.min)).collect();
    let fix: Vec<f32> = t
        .iter()
        .map(|d| of_pct(d).unwrap_or(if d.fixed { d.max } else { d.min }))
        .collect();
    let max: Vec<f32> = t.iter().map(|d| of_pct(d).unwrap_or(d.max)).collect();
    let sum = |v: &[f32]| v.iter().sum::<f32>();
    if total <= sum(&min) {
        return min;
    }
    for (a, b) in [(&min, &pct), (&pct, &fix), (&fix, &max)] {
        let (sa, sb) = (sum(a), sum(b));
        if total <= sb && sb > sa {
            let k = (total - sa) / (sb - sa);
            return a.iter().zip(b).map(|(a, b)| a + (b - a) * k).collect();
        }
    }
    let extra = total - sum(&max);
    let mut out = max;
    let auto = |d: &Track| !d.fixed && d.pct.is_none();
    let weight: Vec<f32> = if t.iter().any(|d| auto(d) && d.max > 0.0) {
        t.iter()
            .map(|d| if auto(d) { d.max } else { 0.0 })
            .collect()
    } else if t.iter().any(auto) {
        t.iter().map(|d| if auto(d) { 1.0 } else { 0.0 }).collect()
    } else if t.iter().any(|d| d.fixed && d.pct.is_none() && d.max > 0.0) {
        t.iter()
            .map(|d| {
                if d.fixed && d.pct.is_none() {
                    d.max
                } else {
                    0.0
                }
            })
            .collect()
    } else {
        t.iter().map(|d| d.pct.unwrap_or(0.0)).collect()
    };
    let w = sum(&weight);
    let n = out.len().max(1) as f32;
    for (o, k) in out.iter_mut().zip(&weight) {
        *o += if w > 0.0 { extra * k / w } else { extra / n };
    }
    out
}

/// Zona que ocupan las lineas de borde colapsado de una rejilla, para pintarlas.
pub(crate) fn edge_rect(e: &CollapsedEdge) -> Rect {
    if e.vertical {
        Rect::new(e.x - e.width / 2.0, e.y, e.width, e.length)
    } else {
        Rect::new(e.x, e.y - e.width / 2.0, e.length, e.width)
    }
}
