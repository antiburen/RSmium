//! Bordes colapsados de las tablas: que borde gana en cada linea de la rejilla.

use crate::engine::{Engine, style_border};
use crate::geom::Sides;
use crate::table::{CollapsedLine, Model};
use crate::tree::NONE;
use rsm_css::ComputedStyle;
use rsm_css::values::BorderStyle;

/// Casillas maximas para las que se resuelve el colapso; las tablas mayores quedan sin bordes.
const MAX_CELLS: usize = 1 << 22;

/// Candidato a ocupar un tramo de linea.
#[derive(Clone, Copy)]
struct Edge {
    width: f32,
    rank: u8,
    bx: u32,
    side: u8,
}

const EMPTY: Edge = Edge {
    width: 0.0,
    rank: 0,
    bx: NONE,
    side: 0,
};

/// `hidden` suprime cualquier otro borde.
const HIDDEN: u8 = u8::MAX;

fn rank(s: BorderStyle) -> u8 {
    use BorderStyle as B;
    match s {
        B::None => 0,
        B::Inset => 1,
        B::Groove => 2,
        B::Outset => 3,
        B::Ridge => 4,
        B::Dotted => 5,
        B::Dashed => 6,
        B::Solid => 7,
        B::Double => 8,
        B::Hidden => HIDDEN,
    }
}

impl Edge {
    fn of(bx: u32, st: &ComputedStyle, side: u8) -> Self {
        let (s, w) = (&st.surround, style_border(st));
        let (style, width) = match side {
            0 => (s.border_top_style, w.t),
            1 => (s.border_right_style, w.r),
            2 => (s.border_bottom_style, w.b),
            _ => (s.border_left_style, w.l),
        };
        Self {
            width,
            rank: rank(style),
            bx,
            side,
        }
    }

    /// Gana el oculto, despues el mas ancho y despues el de estilo mas marcado; a igualdad se
    /// queda el que ya estaba, que es el de mayor prioridad de origen.
    fn join(&mut self, o: Edge) {
        if self.rank == HIDDEN || o.rank == 0 {
            return;
        }
        if o.rank == HIDDEN || (o.width, o.rank) > (self.width, self.rank) {
            *self = o;
        }
    }

    fn used(&self) -> f32 {
        if self.rank == HIDDEN { 0.0 } else { self.width }
    }
}

pub(crate) struct Grid {
    rows: usize,
    cols: usize,
    /// Lineas verticales: por fila, `cols + 1`.
    ver: Vec<Edge>,
    /// Lineas horizontales: `rows + 1` por `cols`.
    hor: Vec<Edge>,
    cells: Vec<Sides>,
}

impl Grid {
    pub fn cell(&self, i: usize) -> Sides {
        self.cells.get(i).copied().unwrap_or_default()
    }

    /// Tramos visibles.
    pub fn lines(&self, _: &Model) -> Vec<CollapsedLine> {
        let mut v = Vec::new();
        let mut add = |row, col, vertical, e: &Edge| {
            if e.used() > 0.0 {
                let (width, bx, side) = (e.width, e.bx, e.side);
                v.push(CollapsedLine {
                    row,
                    col,
                    vertical,
                    width,
                    bx,
                    side,
                });
            }
        };
        for (i, e) in self.ver.iter().enumerate() {
            add(i / (self.cols + 1), i % (self.cols + 1), true, e);
        }
        for (i, e) in self.hor.iter().enumerate() {
            add(i / self.cols.max(1), i % self.cols.max(1), false, e);
        }
        v
    }
}

/// Resuelve los conflictos y devuelve la rejilla y el borde exterior de la tabla.
pub(crate) fn collapse(e: &Engine, table: u32, m: &Model) -> (Grid, Sides) {
    let (rows, cols) = (m.rows.len(), m.columns);
    let mut g = Grid {
        rows,
        cols,
        ver: Vec::new(),
        hor: Vec::new(),
        cells: Vec::new(),
    };
    if rows.saturating_mul(cols + 1) > MAX_CELLS {
        return (g, Sides::default());
    }
    g.ver = vec![EMPTY; rows * (cols + 1)];
    g.hor = vec![EMPTY; (rows + 1) * cols];
    let style = |b: u32| &*e.t.b(b).style;
    // De mayor a menor prioridad de origen.
    for c in &m.cells {
        let (st, z, r) = (style(c.bx), c.row + c.rows, c.col + c.cols);
        for row in c.row..z {
            g.ver[row * (cols + 1) + c.col].join(Edge::of(c.bx, st, 3));
            g.ver[row * (cols + 1) + r].join(Edge::of(c.bx, st, 1));
        }
        for col in c.col..r {
            g.hor[c.row * cols + col].join(Edge::of(c.bx, st, 0));
            g.hor[z * cols + col].join(Edge::of(c.bx, st, 2));
        }
    }
    let mut frame = |b: u32, r: std::ops::Range<usize>, c: std::ops::Range<usize>| {
        if b == NONE || r.is_empty() || c.is_empty() {
            return;
        }
        let st = style(b);
        for row in r.clone() {
            g.ver[row * (cols + 1) + c.start].join(Edge::of(b, st, 3));
            g.ver[row * (cols + 1) + c.end].join(Edge::of(b, st, 1));
        }
        for col in c {
            g.hor[r.start * cols + col].join(Edge::of(b, st, 0));
            g.hor[r.end * cols + col].join(Edge::of(b, st, 2));
        }
    };
    for (i, r) in m.rows.iter().enumerate() {
        frame(r.bx, i..i + 1, 0..cols);
    }
    for &(b, first, n) in &m.groups {
        frame(b, first..first + n, 0..cols);
    }
    for (i, c) in m.cols.iter().enumerate() {
        if let Some(c) = c {
            frame(c.bx, 0..rows, i..i + 1);
        }
    }
    frame(table, 0..rows, 0..cols);

    let max = |it: &mut dyn Iterator<Item = &Edge>| it.map(Edge::used).fold(0.0, f32::max) / 2.0;
    g.cells = m
        .cells
        .iter()
        .map(|c| {
            let (z, r) = (c.row + c.rows, c.col + c.cols);
            let side = |col: usize| max(&mut (c.row..z).map(|x| &g.ver[x * (cols + 1) + col]));
            let edge = |row: usize| max(&mut g.hor[row * cols + c.col..row * cols + r].iter());
            Sides {
                t: edge(c.row),
                b: edge(z),
                l: side(c.col),
                r: side(r),
            }
        })
        .collect();
    if rows == 0 || cols == 0 {
        let b = style_border(style(table));
        return (
            g,
            Sides {
                t: b.t / 2.0,
                r: b.r / 2.0,
                b: b.b / 2.0,
                l: b.l / 2.0,
            },
        );
    }
    let outer = Sides {
        t: max(&mut g.hor[..cols].iter()),
        b: max(&mut g.hor[g.rows * cols..].iter()),
        l: max(&mut g.ver.iter().step_by(cols + 1)),
        r: max(&mut g.ver[cols..].iter().step_by(cols + 1)),
    };
    (g, outer)
}
