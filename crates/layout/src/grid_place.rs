//! Rejilla: expansion de las plantillas, nombres de linea y colocacion de los elementos.

use crate::limits::MAX_GRID_TRACKS;
use rsm_css::values::*;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

/// Linea explicita mas alejada que se admite, en cualquier sentido.
const MAX_LINE: i32 = 1000;
/// Tramos ocupados que se recuerdan; los elementos que lo superen pueden solaparse.
const MAX_OCCUPIED: usize = 1 << 21;
/// Comprobaciones de hueco libre que se hacen; agotadas, los elementos van al final.
const MAX_CHECKS: usize = 1 << 24;

/// Lo que una subrejilla toma de su padre en un eje.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SubAxis {
    /// Pistas que abarca.
    pub count: usize,
    names: Vec<(Rc<str>, i32)>,
    /// Hueco del padre, que vale si el propio es `normal`.
    pub gap: f32,
    /// Principio y final de cada pista en su caja de contenido, cuando ya se conocen.
    pub lines: Option<Vec<(f32, f32)>>,
}

impl SubAxis {
    pub fn new(a: &Axis, from: i32, count: i32, gap: f32) -> Self {
        Self { count: count.max(1) as usize, names: a.names_within(from, count), gap, lines: None }
    }
}

/// Un eje de la rejilla explicita.
#[derive(Default)]
pub(crate) struct Axis {
    pub tracks: Vec<TrackSize>,
    names: HashMap<Rc<str>, Vec<i32>>,
    /// Pistas que salen de `auto-fit`.
    pub fit: Range<usize>,
    /// Numero de pistas explicitas, contando las que solo definen las areas.
    pub explicit: i32,
}

impl Axis {
    /// `room` es el espacio definido del contenedor y `least` su minimo, para repetir pistas.
    pub fn new(
        t: &GridTemplate,
        areas: &GridAreas,
        rows: bool,
        room: (Option<f32>, Option<f32>),
        gap: f32,
        sub: Option<&SubAxis>,
    ) -> Self {
        let mut a = Self::default();
        if let (GridTemplate::Subgrid(own), Some(s)) = (t, sub) {
            return a.adopt(own, s);
        }
        let items: &[TrackItem] = match t {
            GridTemplate::None => &[],
            GridTemplate::Tracks(t) => t,
            // `subgrid` fuera de una rejilla equivale a `none`.
            GridTemplate::Subgrid(_) => &[],
        };
        let is_auto = |i: &TrackItem| {
            matches!(
                i,
                TrackItem::Repeat(RepeatCount::AutoFill | RepeatCount::AutoFit, _)
            )
        };
        let count = items
            .iter()
            .find(|i| is_auto(i))
            .map_or(1, |i| repetitions(items, i, room, gap));
        for i in items {
            match i {
                TrackItem::Names(n) => a.name(n),
                TrackItem::Size(s) => a.push(s),
                TrackItem::Repeat(n, inner) => {
                    let times = match n {
                        RepeatCount::Number(n) => *n as usize,
                        _ => count,
                    };
                    let first = a.tracks.len();
                    for _ in 0..times {
                        if a.tracks.len() >= MAX_GRID_TRACKS {
                            break;
                        }
                        for i in inner.iter() {
                            match i {
                                TrackItem::Names(n) => a.name(n),
                                TrackItem::Size(s) => a.push(s),
                                TrackItem::Repeat(..) => {}
                            }
                        }
                    }
                    if *n == RepeatCount::AutoFit {
                        a.fit = first..a.tracks.len();
                    }
                }
            }
        }
        a.explicit = a.tracks.len() as i32;
        if let Some(g) = &areas.0 {
            let n = if rows { g.rows.len() as u32 } else { g.columns };
            a.explicit = a.explicit.max(n.min(MAX_LINE as u32) as i32);
            for area in &g.areas {
                let r = if rows { &area.rows } else { &area.columns };
                for (suffix, line) in [("-start", r.start), ("-end", r.end)] {
                    let name = format!("{}{suffix}", area.name.0);
                    a.names
                        .entry(name.into())
                        .or_default()
                        .push(line.min(MAX_LINE as u32) as i32);
                }
            }
        }
        a.names.values_mut().for_each(|v| v.sort_unstable());
        a
    }

    /// Eje de una subrejilla: las pistas del padre que abarca, con sus nombres y los propios.
    fn adopt(self, own: &[TrackItem], s: &SubAxis) -> Self {
        let mut a = Self::default();
        let count = s.count.clamp(1, MAX_GRID_TRACKS);
        for k in 0..count {
            let size = s.lines.as_ref().and_then(|l| l.get(k)).map(|l| (l.1 - l.0).max(0.0));
            let one = size.map_or(TrackBreadth::Auto, |v| TrackBreadth::Length(rsm_css::LengthPercentage::Px(v)));
            a.tracks.push(TrackSize::Breadth(one));
        }
        a.explicit = count as i32;
        for (n, at) in &s.names {
            a.names.entry(n.clone()).or_default().push(*at);
        }
        // `repeat(auto-fill, ...)` rellena las lineas que dejan los demas.
        let fixed: usize = own.iter().map(|i| match i {
            TrackItem::Names(_) => 1,
            TrackItem::Repeat(RepeatCount::Number(n), v) => *n as usize * v.len(),
            _ => 0,
        }).sum();
        let mut at = 0usize;
        let mut put = |a: &mut Self, names: &[Ident]| {
            if at <= count {
                for n in names {
                    a.names.entry(n.0.clone()).or_default().push(at as i32);
                }
            }
            at += 1;
        };
        for i in own {
            match i {
                TrackItem::Names(n) => put(&mut a, n),
                TrackItem::Repeat(n, v) => {
                    let times = match n {
                        RepeatCount::Number(n) => *n as usize,
                        _ => (count + 1).saturating_sub(fixed) / v.len().max(1),
                    };
                    for _ in 0..times.min(MAX_GRID_TRACKS) {
                        for x in v.iter() {
                            if let TrackItem::Names(n) = x {
                                put(&mut a, n);
                            }
                        }
                    }
                }
                TrackItem::Size(_) => {}
            }
        }
        for v in a.names.values_mut() {
            v.sort_unstable();
            v.dedup();
        }
        a
    }

    /// Nombres de las lineas `from..=from + count`, contadas desde la primera.
    pub fn names_within(&self, from: i32, count: i32) -> Vec<(Rc<str>, i32)> {
        let inside = |(n, v): (&Rc<str>, &Vec<i32>)| -> Vec<(Rc<str>, i32)> {
            v.iter().map(|l| l - from).filter(|l| (0..=count).contains(l)).map(|l| (n.clone(), l)).collect()
        };
        let mut v: Vec<(Rc<str>, i32)> = self.names.iter().flat_map(inside).collect();
        v.sort_unstable();
        v
    }

    fn name(&mut self, names: &[Ident]) {
        let at = self.tracks.len() as i32;
        for n in names {
            let v = self.names.entry(n.0.clone()).or_default();
            if v.last() != Some(&at) {
                v.push(at);
            }
        }
    }

    fn push(&mut self, s: &TrackSize) {
        if self.tracks.len() < MAX_GRID_TRACKS {
            self.tracks.push(s.clone());
        }
    }

    /// Posicion de una linea, desde 0 en el inicio de la rejilla explicita.
    fn line(&self, number: Option<i32>, name: Option<&Ident>, end: bool) -> i32 {
        let Some(name) = name else {
            let n = number.unwrap_or(1);
            return if n > 0 { n - 1 } else { self.explicit + 1 + n };
        };
        if number.is_none() {
            let area = format!("{}{}", name.0, if end { "-end" } else { "-start" });
            if let Some(v) = self.names.get(&*area) {
                return v[0];
            }
        }
        let n = number.unwrap_or(1);
        let v = self.names.get(&*name.0).map_or(&[][..], |v| v);
        let k = n.unsigned_abs() as usize;
        // Las lineas que faltan se suponen fuera de la rejilla explicita.
        if n > 0 {
            v.get(k - 1)
                .copied()
                .unwrap_or(self.explicit + (k - v.len()) as i32)
        } else if k <= v.len() {
            v[v.len() - k]
        } else {
            -((k - v.len()) as i32)
        }
    }

    /// Linea a `count` apariciones de `name` desde `from`, hacia delante o hacia atras.
    fn span_to(&self, from: i32, count: u32, name: Option<&Ident>, forward: bool) -> i32 {
        let step = if forward { 1 } else { -1 };
        let count = count.min(MAX_LINE as u32) as i32;
        let Some(name) = name else {
            return from + step * count;
        };
        let v = self.names.get(&*name.0).map_or(&[][..], |v| v);
        let mut left = count;
        let mut at = from;
        while left > 0 {
            at += step;
            if v.contains(&at) || at > self.explicit || at < 0 {
                left -= 1;
            }
        }
        at
    }

    /// Lineas de un elemento: definidas, o solo cuantas pistas ocupa.
    pub fn resolve(&self, start: &GridLine, end: &GridLine) -> Place {
        let fix = |g: &GridLine, e: bool| match g {
            GridLine::Line { number, name } => Some(self.line(*number, name.as_ref(), e)),
            _ => None,
        };
        let (s, e) = match (fix(start, false), fix(end, true)) {
            (Some(s), Some(e)) if s != e => (s.min(e), s.max(e)),
            (Some(s), Some(_)) => (s, s + 1),
            (Some(s), None) => match end {
                GridLine::Span { count, name } => (s, self.span_to(s, *count, name.as_ref(), true)),
                _ => (s, s + 1),
            },
            (None, Some(e)) => match start {
                GridLine::Span { count, name } => {
                    (self.span_to(e, *count, name.as_ref(), false), e)
                }
                _ => (e - 1, e),
            },
            (None, None) => {
                let n = match (start, end) {
                    (GridLine::Span { count, name: None }, _) => *count,
                    (GridLine::Auto, GridLine::Span { count, name: None }) => *count,
                    _ => 1,
                };
                return Place::Auto(n.clamp(1, MAX_LINE as u32) as i32);
            }
        };
        let s = s.clamp(-MAX_LINE, MAX_LINE);
        Place::Fixed(s, e.clamp(s + 1, s + 2 * MAX_LINE))
    }

    /// Lineas de un absoluto: `None` en el lado que va al borde del contenedor.
    pub fn loose(&self, start: &GridLine, end: &GridLine) -> (Option<i32>, Option<i32>) {
        if *start == GridLine::Auto && *end == GridLine::Auto {
            return (None, None);
        }
        match self.resolve(start, end) {
            Place::Fixed(s, e) => (
                (*start != GridLine::Auto).then_some(s),
                (*end != GridLine::Auto).then_some(e),
            ),
            Place::Auto(_) => (None, None),
        }
    }
}

/// Veces que cabe una repeticion automatica.
fn repetitions(
    items: &[TrackItem],
    auto: &TrackItem,
    room: (Option<f32>, Option<f32>),
    gap: f32,
) -> usize {
    let base = room.0.or(room.1).unwrap_or(0.0);
    let size = |s: &TrackSize| {
        let px = |b: &TrackBreadth| match b {
            TrackBreadth::Length(l) => Some(l.resolve_non_negative(base)),
            _ => None,
        };
        match s {
            TrackSize::Breadth(b) => px(b).unwrap_or(0.0),
            TrackSize::MinMax(a, b) => match (px(a), px(b)) {
                (Some(a), Some(b)) => b.max(a),
                (a, b) => b.or(a).unwrap_or(0.0),
            },
            TrackSize::FitContent(l) => l.resolve_non_negative(base),
        }
        .max(1.0)
    };
    let sum = |v: &[TrackItem]| {
        let sizes = v.iter().filter_map(|i| {
            if let TrackItem::Size(s) = i {
                Some(size(s))
            } else {
                None
            }
        });
        sizes.fold((0.0, 0usize), |a, s| (a.0 + s, a.1 + 1))
    };
    let TrackItem::Repeat(_, inner) = auto else {
        return 1;
    };
    let (one, n) = sum(inner);
    let (mut fixed, mut count) = sum(items);
    for i in items {
        if let TrackItem::Repeat(RepeatCount::Number(k), v) = i {
            let (s, c) = sum(v);
            fixed += s * *k as f32;
            count += c * *k as usize;
        }
    }
    let (Some(space), least) = (room.0.or(room.1), room.0.is_none()) else {
        return 1;
    };
    let step = one + gap * n as f32;
    if n == 0 || step <= 0.0 {
        return 1;
    }
    let free = space - fixed - gap * count as f32 + gap;
    // Con solo un minimo definido se toman las necesarias para cubrirlo.
    let times = if least {
        (free / step).ceil()
    } else {
        ((free + 0.02) / step).floor()
    };
    (times.max(1.0) as usize).min(MAX_GRID_TRACKS / n)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Place {
    Fixed(i32, i32),
    Auto(i32),
}

/// Lineas inicial y final en un eje.
type Span = (i32, i32);

/// Zonas ocupadas, por pista del eje principal de la colocacion.
#[derive(Default)]
struct Occupied {
    lanes: HashMap<i32, Vec<(i32, i32)>>,
    count: usize,
    checks: usize,
    /// Final de lo ocupado en el eje mayor.
    last: i32,
}

impl Occupied {
    fn add(&mut self, major: (i32, i32), minor: (i32, i32)) {
        self.last = self.last.max(major.1);
        for m in major.0..major.1 {
            if self.count >= MAX_OCCUPIED {
                return;
            }
            self.count += 1;
            self.lanes.entry(m).or_default().push(minor);
        }
    }

    fn spent(&self) -> bool {
        self.checks > MAX_CHECKS
    }

    /// Si la zona choca con otra, donde acaba la que molesta en el eje menor.
    fn clash(&mut self, major: (i32, i32), minor: (i32, i32)) -> Option<i32> {
        let mut hit: Option<i32> = None;
        if self.spent() || major.0 >= self.last {
            return None;
        }
        for m in major.0..major.1.min(self.last) {
            self.checks += 1 + self.lanes.get(&m).map_or(0, Vec::len);
            for s in self.lanes.get(&m).into_iter().flatten() {
                if s.0 < minor.1 && minor.0 < s.1 {
                    hit = Some(hit.map_or(s.1, |h| h.max(s.1)));
                }
            }
        }
        hit
    }
}

/// Zona de cada elemento: (fila inicial, final, columna inicial, final).
pub(crate) type Area = (i32, i32, i32, i32);

/// Coloca los elementos. Cada entrada es (filas, columnas); el resultado conserva el orden.
pub(crate) fn place(items: &[(Place, Place)], flow: GridAutoFlow, size: (i32, i32)) -> Vec<Area> {
    // Se trabaja con el eje mayor (filas, salvo flujo por columnas) y el menor.
    let axes: Vec<(Place, Place)> = items
        .iter()
        .map(|&(r, c)| if flow.column { (c, r) } else { (r, c) })
        .collect();
    let explicit = if flow.column { size.0 } else { size.1 };
    let (mut lo, mut hi) = (0, explicit.max(1));
    for &(_, minor) in &axes {
        match minor {
            Place::Fixed(s, e) => (lo, hi) = (lo.min(s), hi.max(e)),
            Place::Auto(n) => hi = hi.max(lo + n),
        }
    }
    let mut occupied = Occupied::default();
    let mut out: Vec<Option<(Span, Span)>> = vec![None; axes.len()];
    let mut first = 0;
    for (o, &(major, minor)) in out.iter_mut().zip(&axes) {
        if let (Place::Fixed(a, b), Place::Fixed(c, d)) = (major, minor) {
            occupied.add((a, b), (c, d));
            *o = Some(((a, b), (c, d)));
            first = first.min(a);
        }
    }
    // Fijos solo en el eje mayor.
    let mut cursors: HashMap<i32, i32> = HashMap::new();
    for (o, &(major, minor)) in out.iter_mut().zip(&axes) {
        if let (Place::Fixed(a, b), Place::Auto(n)) = (major, minor) {
            let from = if flow.dense {
                lo
            } else {
                cursors.get(&a).copied().unwrap_or(lo)
            };
            let mut at = from;
            while let Some(next) = occupied.clash((a, b), (at, at + n)) {
                at = next;
            }
            occupied.add((a, b), (at, at + n));
            cursors.insert(a, at + n);
            *o = Some(((a, b), (at, at + n)));
            hi = hi.max(at + n);
            first = first.min(a);
        }
    }
    // El resto, en orden.
    let (mut row, mut col) = (first, lo);
    // Antes de esta fila no queda sitio para elementos de una pista.
    let mut full = first;
    for (o, &(major, minor)) in out.iter_mut().zip(&axes) {
        let Place::Auto(n) = major else { continue };
        if occupied.spent() {
            (row, col) = (occupied.last.max(row), lo);
        }
        let dense = flow.dense && !occupied.spent();
        let found = match minor {
            Place::Fixed(s, e) => {
                let mut r = if dense {
                    first
                } else {
                    if s < col {
                        row += 1;
                    }
                    col = s;
                    row
                };
                while occupied.clash((r, r + n), (s, e)).is_some() {
                    r += 1;
                }
                if !dense {
                    row = r;
                }
                ((r, r + n), (s, e))
            }
            Place::Auto(k) => {
                let (mut r, mut c) = if dense { (full, lo) } else { (row, col) };
                let single = n == 1 && k == 1;
                loop {
                    if c + k > hi {
                        if flow.dense && single && c >= hi {
                            full = r + 1;
                        }
                        (r, c) = (r + 1, lo);
                        continue;
                    }
                    match occupied.clash((r, r + n), (c, c + k)) {
                        Some(next) => c = next,
                        None => break,
                    }
                }
                (row, col) = (r, c + k);
                ((r, r + n), (c, c + k))
            }
        };
        occupied.add(found.0, found.1);
        *o = Some(found);
    }
    out.into_iter()
        .map(|o| {
            let (major, minor) = o.unwrap_or(((0, 1), (0, 1)));
            let (r, c) = if flow.column {
                (minor, major)
            } else {
                (major, minor)
            };
            (r.0, r.1, c.0, c.1)
        })
        .collect()
}
