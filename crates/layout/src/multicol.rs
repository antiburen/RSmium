//! Texto en columnas, en su forma basica: el contenido se coloca en una sola columna y despues
//! se reparte, cortando entre lineas y entre bloques.

use crate::engine::{Engine, padding};
use crate::fragment::*;
use crate::geom::{Rect, snap};
use crate::limits::MAX_COLUMNS;
use crate::tree::{Kind, flag::*};
use rsm_css::ComputedStyle;
use rsm_css::values::*;

fn gap_of(st: &ComputedStyle, w: f32) -> f32 {
    st.flex.column_gap.resolve(st.font.font_size.0, w)
}

/// Numero y ancho de las columnas para un ancho disponible.
fn columns(st: &ComputedStyle, w: f32) -> (usize, f32) {
    let gap = gap_of(st, w);
    let count = match st.misc.column_count {
        AutoInteger::Value(n) => Some((n.max(1) as usize).min(MAX_COLUMNS)),
        AutoInteger::Auto => None,
    };
    let fit = match &st.misc.column_width {
        AutoLength::Length(l) => {
            let c = l.resolve(w).max(1.0);
            Some((((w + gap) / (c + gap)).floor().max(1.0) as usize).min(MAX_COLUMNS))
        }
        AutoLength::Auto => None,
    };
    let n = match (count, fit) {
        (Some(c), Some(f)) => c.min(f),
        (c, f) => c.or(f).unwrap_or(1),
    };
    (n, snap(((w - gap * (n - 1) as f32) / n as f32).max(0.0)))
}

/// Donde empieza cada columna si caben `h` px en cada una.
fn fill(atoms: &[(f32, f32)], h: f32) -> Vec<f32> {
    let mut starts = Vec::new();
    for &(top, bottom) in atoms {
        match starts.last() {
            Some(s) if bottom - s <= h + 0.05 || top <= *s => {}
            _ => starts.push(if starts.is_empty() {
                atoms[0].0.min(0.0)
            } else {
                top
            }),
        }
    }
    starts
}

impl Engine<'_> {
    pub fn multicol_min_max(&mut self, st: &ComputedStyle, m: (f32, f32)) -> (f32, f32) {
        let gap = gap_of(st, 0.0);
        let n = match st.misc.column_count {
            AutoInteger::Value(n) => (n.max(1) as usize).min(MAX_COLUMNS) as f32,
            AutoInteger::Auto => 1.0,
        };
        let want = match &st.misc.column_width {
            AutoLength::Length(l) => l.resolve(0.0),
            AutoLength::Auto => 0.0,
        };
        let all = |c: f32| c * n + gap * (n - 1.0);
        let min = if want > 0.0 { m.0.min(want) } else { all(m.0) };
        (min, all(m.1.max(want)).max(min))
    }

    pub fn multicol(&mut self, b: u32, cs: &Constraint) -> Frag {
        let st = self.st(b);
        let (bd, pd) = (self.border(b), padding(&st, cs.cb_w));
        let e = bd + pd;
        let w = cs.w.max(e.hor());
        let iw = (w - e.hor()).max(0.0);
        let (n, cw) = columns(&st, iw);
        let gap = gap_of(&st, iw);
        let inner = Constraint {
            w: cw + e.hor(),
            h: None,
            ..*cs
        };
        let one = self.block_in(b, &inner, None, (0.0, 0.0));

        let mut atoms = Vec::new();
        self.atoms(&one, -e.t, &mut atoms);
        atoms.sort_by(|a, b| a.0.total_cmp(&b.0));
        let total = atoms.iter().map(|a| a.1).fold(0.0, f32::max);
        let spec = self.spec_height(b, cs);
        let limit = spec.or_else(|| {
            let m = self.clamp_height(b, f32::MAX, cs.cb_w, cs.cb_h);
            (m < f32::MAX).then_some(m)
        });
        let limit = limit.map(|h| (h - e.ver()).max(1.0));
        let sequential = st.misc.column_fill == ColumnFill::Auto && limit.is_some();
        let mut height = limit.unwrap_or(total);
        if !sequential {
            // Menor alto con el que el contenido cabe en las columnas.
            let tallest = atoms.iter().map(|a| a.1 - a.0).fold(0.0, f32::max);
            let (mut lo, mut hi) = ((total / n as f32).max(tallest).floor(), total.ceil());
            while hi - lo > 0.5 {
                let mid = ((lo + hi) / 2.0).floor();
                if fill(&atoms, mid).len() <= n {
                    hi = mid
                } else {
                    lo = mid + 1.0
                }
            }
            height = if fill(&atoms, lo).len() <= n { lo } else { hi };
            height = limit.map_or(height, |l| height.min(l));
        }
        let mut starts = fill(&atoms, height);
        if starts.is_empty() {
            starts.push(0.0);
        }
        let bottom = |i: usize| starts.get(i + 1).copied().unwrap_or(f32::MAX);
        let used = (0..starts.len())
            .map(|i| {
                let z = bottom(i);
                atoms
                    .iter()
                    .filter(|a| a.0 >= starts[i] && a.0 < z)
                    .map(|a| a.1)
                    .fold(0.0, f32::max)
                    - starts[i]
            })
            .fold(0.0, f32::max);
        let col_h = if sequential {
            height
        } else {
            used.min(height.max(used))
        };

        let h = spec.unwrap_or_else(|| self.clamp_height(b, col_h + e.ver(), cs.cb_w, cs.cb_h));
        let mut f = Frag::new(b, w, h);
        (f.border, f.padding, f.first, f.last) = (bd, pd, one.first, one.last);
        let flip = crate::engine::rtl(&st);
        let shift = |i: usize| {
            let k = if flip {
                n as f32 - 1.0 - i as f32
            } else {
                i as f32
            };
            (k * (cw + gap), -starts[i])
        };
        // Los hijos que atraviesan un corte se parten en un fragmento por columna.
        let column_of = |y: f32| starts.partition_point(|s| *s <= y + 0.01).max(1) - 1;
        let mut kids = Vec::new();
        let mut moved = vec![0u32; one.kids.len()];
        for (j, k) in one.kids.iter().enumerate() {
            let (top, kh) = (k.y - e.t, self.f.get(k.frag).h);
            moved[j] = kids.len() as u32;
            let (first, last) = (column_of(top), column_of((top + kh - 0.02).max(top)));
            if first == last || !self.breakable(k.frag) {
                let d = shift(first);
                kids.push(Link {
                    x: k.x + d.0,
                    y: k.y + d.1,
                    ..*k
                });
                continue;
            }
            for (i, start) in starts.iter().enumerate().take(last + 1).skip(first) {
                let part = self.cut(k.frag, start - top, bottom(i) - top);
                let d = shift(i);
                let y = (top - start).max(0.0) + e.t;
                kids.push(Link {
                    frag: part,
                    x: k.x + d.0,
                    y,
                });
            }
        }
        if let Some(mut l) = one.lines {
            for line in &mut l.lines {
                let d = shift(column_of(line.rect.y - e.t));
                line.rect = line.rect.shift(d.0, d.1);
                for i in line.items.clone() {
                    let it = &mut l.items[i as usize];
                    it.rect = it.rect.shift(d.0, d.1);
                    if let ItemKind::Atomic { kid } = &mut it.kind {
                        *kid = moved[*kid as usize];
                    }
                }
            }
            f.lines = Some(l);
        }
        f.kids = kids.into();
        if st.misc.column_rule_width.0 > 0.0 && starts.len() > 1 {
            let rule = |i: usize| (e.l + (i as f32 + 1.0) * (cw + gap) - gap / 2.0, col_h);
            f.extra.get_or_insert_with(Default::default).rules =
                (0..starts.len() - 1).map(rule).collect();
        }
        self.finish_overflow(&mut f);
        let oofs = one.extra.map(|e| e.oofs).unwrap_or_default();
        f.overflow = f.overflow.union(Rect::new(0.0, 0.0, w, h));
        self.settle_oofs(b, f, oofs)
    }

    /// Un bloque corriente se puede cortar entre sus lineas y entre sus hijos.
    fn breakable(&self, f: u32) -> bool {
        let x = self.t.b(self.f.get(f).bx);
        x.kind == Kind::Block
            && !x.is(BFC | FLOAT | OOF)
            && x.style.misc.break_inside == BreakInside::Auto
    }

    /// Intervalos verticales que no se pueden cortar.
    fn atoms(&self, f: &Frag, y: f32, out: &mut Vec<(f32, f32)>) {
        if let Some(l) = &f.lines {
            // `orphans` y `widows`: las primeras y las ultimas lineas van juntas.
            let st = &self.t.b(f.bx).style.inherited;
            let (head, tail) = (st.orphans.0.max(1) as usize, st.widows.0.max(1) as usize);
            let n = l.lines.len();
            let mut i = 0;
            while i < n {
                let mut end = if i == 0 { head } else { i + 1 };
                if end + tail > n {
                    end = n;
                }
                let bottom = l.lines[end.min(n) - 1].rect.bottom();
                out.push((y + l.lines[i].rect.y, y + bottom));
                i = end;
            }
        }
        for k in &f.kids {
            let c = self.f.get(k.frag);
            let x = self.t.b(c.bx);
            if x.is(OOF | MARKER_OUT) || x.is(INLINE_LEVEL) {
                continue;
            }
            let has = !c.kids.is_empty() || c.lines.is_some();
            if self.breakable(k.frag) && has {
                self.atoms(c, y + k.y, out);
            } else {
                out.push((y + k.y, y + k.y + c.h));
            }
        }
    }

    /// Parte de un fragmento entre dos alturas suyas.
    fn cut(&mut self, id: u32, from: f32, to: f32) -> u32 {
        let f = self.f.get(id);
        let (a, z) = (from.max(0.0), to.min(f.h));
        let mut n = Frag::new(f.bx, f.w, (z - a).max(0.0));
        (n.border, n.padding) = (f.border, f.padding);
        if from > 0.0 {
            (n.border.t, n.padding.t) = (0.0, 0.0);
        } else {
            (n.first, n.last) = (f.first, f.last);
        }
        if to < f.h {
            (n.border.b, n.padding.b) = (0.0, 0.0);
        }
        let mut moved = vec![u32::MAX; f.kids.len()];
        let links = f.kids.clone();
        let mut kids = Vec::new();
        let mut lines = Vec::new();
        let mut items: Vec<LineItem> = Vec::new();
        let source = f.lines.as_ref().map(|l| (l.lines.clone(), l.items.clone()));
        for (j, k) in links.iter().enumerate() {
            let (top, h) = (k.y, self.f.get(k.frag).h);
            let inside = top >= from - 0.01 && top < to;
            if top < to
                && top + h > from + 0.01
                && self.breakable(k.frag)
                && (!inside || top + h > to)
            {
                let part = self.cut(k.frag, from - top, to - top);
                kids.push(Link {
                    frag: part,
                    x: k.x,
                    y: (top - a).max(0.0),
                });
            } else if inside {
                moved[j] = kids.len() as u32;
                kids.push(Link { y: top - a, ..*k });
            }
        }
        if let Some((all, old)) = source {
            for l in all
                .iter()
                .filter(|l| l.rect.y >= from - 0.01 && l.rect.y < to)
            {
                let start = items.len() as u32;
                for it in &old[l.items.start as usize..l.items.end as usize] {
                    let mut it = *it;
                    it.rect = it.rect.shift(0.0, -a);
                    if let ItemKind::Atomic { kid } = &mut it.kind {
                        *kid = moved[*kid as usize];
                    }
                    items.push(it);
                }
                let rect = l.rect.shift(0.0, -a);
                lines.push(Line {
                    rect,
                    items: start..items.len() as u32,
                    ..l.clone()
                });
            }
        }
        n.kids = kids.into();
        if !lines.is_empty() {
            n.lines = Some(Box::new(Lines {
                lines: lines.into(),
                items: items.into(),
            }));
        }
        self.finish_overflow(&mut n);
        self.f.add(n)
    }
}
