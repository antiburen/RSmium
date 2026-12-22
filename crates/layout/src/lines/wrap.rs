//! `text-wrap-style: balance` y `pretty`: antes de colocar un parrafo (hasta un salto forzado) se
//! prueba a cortarlo sin colocar nada y se decide, para cada linea, un ancho maximo menor que el
//! disponible. La alineacion y el justificado siguen usando el ancho completo.
//!
//! Como Chrome, se elige el reparto con menos hueco al cuadrado entre los que usan las mismas
//! lineas que el corte normal:
//!
//! - `balance`: solo el primer parrafo del bloque, de 2 a `BALANCE_LINES` lineas; cuentan todas,
//!   tambien la ultima.
//! - `pretty`: en cualquier parrafo cuya ultima linea quede con una sola palabra se reparten de
//!   nuevo sus ultimas `PRETTY_LINES` lineas, sin contar el hueco de la ultima.
//!
//! Sin efecto si hay flotados en medio del parrafo, palabras que desbordan o `line-clamp` lo corta.

use super::*;
use std::collections::HashMap;
use std::rc::Rc;

/// Lineas que `balance` llega a equilibrar.
const BALANCE_LINES: usize = 6;
/// Lineas finales que `pretty` vuelve a repartir.
const PRETTY_LINES: usize = 4;
/// Coste de dejar una sola palabra en la ultima linea; mayor que cualquier suma de huecos.
const ORPHAN: f64 = 1e18;

/// El parrafo que se prueba: sus segmentos (una copia para deshacer lo que anota cada prueba) y
/// donde se colocaria.
struct Trial<'a> {
    start: usize,
    end: usize,
    orig: Vec<Seg>,
    area: &'a LineArea,
    y: f32,
    line_height: f32,
    /// Sangria, que solo lleva la primera linea del bloque.
    indent: f32,
}

/// Finales posibles de una linea: donde acaba, ancho maximo que lo produce y hueco que deja.
type Breaks = Rc<Vec<(usize, f32, f64)>>;
/// Coste y anchos maximos del mejor reparto de lo que queda, si lo hay.
type Best = Option<(f64, Vec<f32>)>;

/// Busqueda del mejor reparto, con lo ya calculado.
struct Search<'a> {
    t: Trial<'a>,
    /// Lineas del parrafo.
    lines: usize,
    balance: bool,
    /// Finales posibles por principio y numero de linea.
    breaks: HashMap<(usize, usize), Breaks>,
    /// Mejor reparto por principio y lineas que quedan.
    best: HashMap<(usize, usize), Best>,
}

impl Trial<'_> {
    fn indent_at(&self, pos: usize) -> f32 {
        if pos == 0 { self.indent } else { 0.0 }
    }
}

impl Engine<'_> {
    /// Anchos maximos de las lineas del parrafo que empieza en `pos` (vacio: sin cambios).
    pub(super) fn wrap_caps(&mut self, k: &mut Breaker, pos: usize, at: (&LineArea, f32, f32, &ComputedStyle), bfc: &mut Bfc, out: &mut LineOut) -> Vec<f32> {
        let (area, y, indent, st) = at;
        let balance = match st.text.text_wrap_style {
            TextWrapStyle::Balance if pos == 0 => true,
            TextWrapStyle::Pretty if bfc.clamp.is_none() => false,
            _ => return Vec::new(),
        };
        if !wraps(st) {
            return Vec::new();
        }
        // Los flotados del principio se colocan ya, como haria la primera linea.
        let end = k.segs[pos..].iter().position(|s| s.ty == ItemType::Newline).map_or(k.segs.len(), |i| pos + i + 1);
        for i in pos..end {
            let s = k.segs[i];
            match s.ty {
                ItemType::Float if !s.done => {
                    let bx = k.item(&s).bx;
                    k.segs[i].done = true;
                    self.line_float(bx, (area, y), bfc, out);
                }
                ItemType::Float | ItemType::Open | ItemType::Close | ItemType::Oof => {}
                ItemType::Text if s.collapse && s.w == 0.0 => {}
                _ => break,
            }
        }
        if k.segs[pos..end].iter().any(|s| s.ty == ItemType::Float && !s.done) {
            return Vec::new();
        }
        let line_height = self.font(st).line_height();
        let t = Trial { start: pos, end, orig: k.segs[pos..end].to_vec(), area, y, line_height, indent };
        let most = if balance { BALANCE_LINES.min(bfc.clamp.map_or(usize::MAX, |c| c as usize)) } else { usize::MAX };
        let Some(full) = self.full_lines(k, &t, most, bfc, out) else { return Vec::new() };
        let n = full.len();
        if n < 2 || (!balance && !orphan(k, full[n - 2].end, t.end)) {
            return Vec::new();
        }
        // `balance` reparte el parrafo entero; `pretty`, solo su final.
        let first = if balance { 0 } else { n.saturating_sub(PRETTY_LINES) };
        let from = if first == 0 { pos } else { full[first - 1].end };
        let mut search = Search { t, lines: n, balance, breaks: HashMap::new(), best: HashMap::new() };
        let Some((cost, widths)) = self.best(k, &mut search, from, n - first, bfc, out) else { return Vec::new() };
        if cost >= ORPHAN {
            return Vec::new();
        }
        let mut caps = vec![f32::INFINITY; first];
        caps.extend(widths);
        caps
    }

    /// Una linea desde `from` con ancho maximo `cap`, sin colocar nada, y el ancho que tenia
    /// disponible. `None` si desborda, parte una palabra o tendria que bajar junto a un flotado.
    fn probe(&mut self, k: &mut Breaker, t: &Trial, from: usize, (y, cap): (f32, f32), bfc: &mut Bfc, out: &mut LineOut) -> Option<(Break, f32)> {
        let indent = t.indent_at(from);
        let mut later = Vec::new();
        let fit = self.fit_line(k, from, (t.area, y, indent, 1.0, cap), bfc, out, &mut later);
        let (ox, oy) = t.area.origin;
        let (l, r) = bfc.band(oy + y, 1.0, ox + t.area.x, ox + t.area.x + t.area.w);
        let room = r - l - indent;
        // Se deshace lo anotado en los segmentos de la linea probada.
        let touched = match &fit {
            Fit::Line(b) => (b.end + 1).min(t.end),
            _ => t.end,
        };
        k.segs[from..touched].copy_from_slice(&t.orig[from - t.start..touched - t.start]);
        match fit {
            Fit::Line(b) if b.part.is_none() && b.w <= room.min(cap - indent) + EPS && b.end > from => Some((b, room)),
            _ => None,
        }
    }

    /// Las lineas del corte normal del parrafo, si no son mas de `most`.
    fn full_lines(&mut self, k: &mut Breaker, t: &Trial, most: usize, bfc: &mut Bfc, out: &mut LineOut) -> Option<Vec<Break>> {
        let mut lines: Vec<Break> = Vec::new();
        let (mut pos, mut y) = (t.start, t.y);
        while pos < t.end {
            if lines.len() >= most {
                return None;
            }
            let (b, _) = self.probe(k, t, pos, (y, f32::INFINITY), bfc, out)?;
            pos = b.end;
            y += t.line_height;
            lines.push(b);
        }
        Some(lines)
    }

    /// Los posibles finales de la linea `line` que empieza en `from`, del mas largo al mas corto:
    /// final, ancho maximo que lo produce y hueco que deja.
    fn breaks(&mut self, k: &mut Breaker, s: &mut Search, from: usize, line: usize, bfc: &mut Bfc, out: &mut LineOut) -> Breaks {
        if let Some(x) = s.breaks.get(&(from, line)) {
            return x.clone();
        }
        let mut found = Vec::new();
        let y = s.t.y + line as f32 * s.t.line_height;
        let mut cap = f32::INFINITY;
        while let Some((b, room)) = self.probe(k, &s.t, from, (y, cap), bfc, out) {
            let width = b.w + s.t.indent_at(from);
            let slack = f64::from((room - b.w).max(0.0));
            found.push((b.end, width + EPS, slack * slack));
            // Una linea a menos de la mitad ya no compensa.
            if b.w < room / 2.0 || width - 0.5 >= cap {
                break;
            }
            cap = width - 0.5;
        }
        let found = Rc::new(found);
        s.breaks.insert((from, line), found.clone());
        found
    }

    /// Reparto de `from` al final del parrafo en `left` lineas con menos hueco: coste y anchos.
    fn best(&mut self, k: &mut Breaker, s: &mut Search, from: usize, left: usize, bfc: &mut Bfc, out: &mut LineOut) -> Best {
        if let Some(x) = s.best.get(&(from, left)) {
            return x.clone();
        }
        let mut best: Best = None;
        for &(end, cap, slack) in self.breaks(k, s, from, s.lines - left, bfc, out).iter() {
            if left == 1 {
                // La ultima linea tiene que llegar al final; solo vale el primer corte, el mas largo.
                if end >= s.t.end {
                    let cost = if s.balance {
                        slack
                    } else if orphan(k, from, s.t.end) {
                        ORPHAN
                    } else {
                        0.0
                    };
                    best = Some((cost, vec![f32::INFINITY]));
                }
                break;
            }
            if end >= s.t.end {
                continue;
            }
            if let Some((rest, tail)) = self.best(k, s, end, left - 1, bfc, out)
                && best.as_ref().is_none_or(|x| slack + rest < x.0)
            {
                let mut widths = vec![cap];
                widths.extend(tail);
                best = Some((slack + rest, widths));
            }
        }
        s.best.insert((from, left), best.clone());
        best
    }
}

/// La linea que va de `from` a `end` es una sola palabra: no tiene donde cortarse por dentro.
fn orphan(k: &Breaker, from: usize, end: usize) -> bool {
    let inner = &k.segs[from..end.saturating_sub(1)];
    !inner.iter().any(|s| s.can_break && (s.w > 0.0 || s.hang > 0.0))
}
