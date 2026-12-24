//! Colocacion del texto dentro de un control de formulario.
//!
//! El texto se coloca en orden logico: la mezcla de direcciones en un mismo campo no se
//! reordena.

use rsm_text::unicode::linebreak::line_breaks;
use rsm_text::unicode::segment::grapheme_boundaries;
use rsm_text::{ShapedRun, TextShaper, TextStyle};
use std::ops::Range;

#[doc(hidden)] // interno de rsm-engine
pub struct Line {
    pub text: Range<usize>,
    pub width: f32,
    /// Tramos con su posicion horizontal.
    pub runs: Vec<(f32, ShapedRun)>,
    /// Posicion horizontal de cada limite de grafema.
    stops: Vec<(usize, f32)>,
}

#[doc(hidden)] // interno de rsm-engine
pub struct FieldText {
    pub lines: Vec<Line>,
    pub line_height: f32,
    /// Linea base desde el borde superior de la linea.
    pub baseline: f32,
}

impl FieldText {
    /// `wrap` es el ancho disponible de un area de texto con ajuste de linea.
    pub fn new(shaper: &TextShaper, style: &TextStyle, line_height: f32, text: &str, wrap: Option<f32>) -> Self {
        let m = shaper.metrics(style);
        let (asc, desc) = (m.ascent.round(), m.descent.round());
        let baseline = ((line_height - asc - desc) / 2.0).floor() + asc;
        let mut lines = Vec::new();
        let mut start = 0;
        for p in text.split('\n') {
            let end = start + p.len();
            paragraph(shaper, style, text, start..end, wrap, &mut lines);
            start = end + 1;
        }
        Self { lines, line_height, baseline }
    }

    /// Como [`FieldText::new`] para un texto que cambio: los parrafos iguales del principio y
    /// del final salen de `old` (de `old_text`, con lo demas igual) sin volver a darles forma.
    pub fn update(shaper: &TextShaper, style: &TextStyle, text: &str, wrap: Option<f32>, old_text: &str, mut old: FieldText) -> Self {
        let count = |t: &str| t.matches('\n').count() + 1;
        let paragraphs = count(text).min(count(old_text));
        let head = text.split('\n').zip(old_text.split('\n')).take_while(|(a, b)| a == b).count();
        let tail = text.rsplit('\n').zip(old_text.rsplit('\n')).take(paragraphs - head).take_while(|(a, b)| a == b).count();
        // Donde empiezan los primeros `head` parrafos que faltan y donde los `tail` ultimos.
        let start = text.split('\n').take(head).map(|p| p.len() + 1).sum::<usize>();
        let bytes = |t: &str| t.rsplit('\n').take(tail).map(|p| p.len() + 1).sum::<usize>();
        let end = (text.len() + 1) - bytes(text);
        let old_end = (old_text.len() + 1) - bytes(old_text);
        let mut kept = old.lines.split_off(old.lines.partition_point(|l| l.text.start < old_end));
        old.lines.truncate(old.lines.partition_point(|l| l.text.start < start));
        let mut lines = old.lines;
        let mut at = start;
        if start < end {
            for p in text[start..end - 1].split('\n') {
                paragraph(shaper, style, text, at..at + p.len(), wrap, &mut lines);
                at += p.len() + 1;
            }
        }
        for l in &mut kept {
            let moved = |v: usize| v - old_end + end;
            l.text = moved(l.text.start)..moved(l.text.end);
            l.stops.iter_mut().for_each(|s| s.0 = moved(s.0));
        }
        lines.append(&mut kept);
        Self { lines, line_height: old.line_height, baseline: old.baseline }
    }

    pub fn width(&self) -> f32 {
        self.lines.iter().map(|l| l.width).fold(0.0, f32::max)
    }
    pub fn height(&self) -> f32 {
        self.lines.len() as f32 * self.line_height
    }

    /// Linea que contiene una posicion.
    pub fn line_of(&self, at: usize) -> usize {
        self.lines.partition_point(|l| l.text.start <= at).saturating_sub(1)
    }

    /// Esquina superior del cursor en una posicion.
    pub fn caret(&self, at: usize) -> (f32, f32) {
        let i = self.line_of(at);
        (self.lines.get(i).map_or(0.0, |l| l.x(at)), i as f32 * self.line_height)
    }

    /// Posicion mas cercana a un punto.
    pub fn hit(&self, x: f32, y: f32) -> usize {
        let i = ((y / self.line_height.max(1.0)).floor().max(0.0) as usize).min(self.lines.len().saturating_sub(1));
        self.lines.get(i).map_or(0, |l| l.hit(x))
    }

    /// Rectangulos (x, y, ancho) que cubre un intervalo.
    pub fn spans(&self, r: &Range<usize>) -> Vec<(f32, f32, f32)> {
        let mut out = Vec::new();
        for (i, l) in self.lines.iter().enumerate() {
            let (a, b) = (r.start.max(l.text.start), r.end.min(l.text.end));
            if a < b || (r.contains(&l.text.end) && a == b) {
                let (x0, x1) = (l.x(a), l.x(b));
                // Un salto de linea incluido se ve como un espacio estrecho.
                let extra = if r.contains(&l.text.end) { self.line_height * 0.25 } else { 0.0 };
                out.push((x0.min(x1), i as f32 * self.line_height, (x1 - x0).abs() + extra));
            }
        }
        out
    }
}

impl Line {
    pub fn x(&self, at: usize) -> f32 {
        let i = self.stops.partition_point(|s| s.0 < at);
        self.stops.get(i).or(self.stops.last()).map_or(0.0, |s| s.1)
    }
    fn hit(&self, x: f32) -> usize {
        let best = self.stops.iter().min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs()));
        best.map_or(self.text.start, |s| s.0)
    }
}

fn shape(shaper: &TextShaper, style: &TextStyle, text: &str, r: Range<usize>) -> Line {
    let s = &text[r.clone()];
    let (_, runs) = shaper.shape_paragraph(s, style, None);
    let mut line = Line { text: r.clone(), width: 0.0, runs: Vec::with_capacity(runs.len()), stops: Vec::new() };
    let bounds = grapheme_boundaries(s);
    let mut k = 0;
    for run in runs {
        // Avance acumulado por grupo de caracteres, en orden logico.
        let mut acc: Vec<(u32, f32)> = Vec::new();
        let mut sum = 0.0;
        let mut add = |c: u32, w: f32| {
            match acc.last_mut() {
                Some(l) if l.0 == c => {}
                _ => acc.push((c, sum)),
            }
            sum += w;
        };
        if run.is_rtl() {
            run.glyphs.iter().rev().for_each(|g| add(g.cluster, g.x_advance));
        } else {
            run.glyphs.iter().for_each(|g| add(g.cluster, g.x_advance));
        }
        while let Some(&b) = bounds.get(k).filter(|b| **b < run.range.end) {
            let i = acc.partition_point(|a| a.0 as usize <= b);
            let before = acc.get(i.wrapping_sub(1)).map_or(0.0, |a| a.1);
            let x = if run.is_rtl() { run.width - before } else { before };
            line.stops.push((r.start + b, line.width + x));
            k += 1;
        }
        let at = line.width;
        line.width += run.width;
        line.runs.push((at, run));
    }
    line.stops.push((r.end, line.width));
    line
}

fn paragraph(shaper: &TextShaper, style: &TextStyle, text: &str, r: Range<usize>, wrap: Option<f32>, out: &mut Vec<Line>) {
    let whole = shape(shaper, style, text, r.clone());
    let Some(max) = wrap.filter(|w| whole.width > *w) else {
        out.push(whole);
        return;
    };
    let s = &text[r.clone()];
    let allowed: Vec<usize> = line_breaks(s).into_iter().map(|b| r.start + b.pos).collect();
    let mut start = r.start;
    while start < r.end {
        let x0 = whole.x(start);
        // Los espacios del final pueden colgar.
        let fits = |at: usize| {
            let t = text[start..at].trim_end_matches(' ').len();
            whole.x(start + t) - x0 <= max
        };
        let next = allowed.partition_point(|b| *b <= start);
        let mut end = allowed[next..].iter().copied().take_while(|b| fits(*b)).last().unwrap_or(start);
        if end <= start {
            // Una palabra mas ancha que el campo se parte por donde haga falta.
            let i = whole.stops.partition_point(|s| s.0 <= start);
            end = whole.stops[i..].iter().map(|s| s.0).take_while(|b| fits(*b)).last().or(whole.stops.get(i).map(|s| s.0)).unwrap_or(r.end);
        }
        out.push(shape(shaper, style, text, start..end));
        start = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dar forma solo a lo que cambio da lo mismo que darsela a todo.
    #[test]
    fn an_update_lays_out_like_a_fresh_text() {
        let shaper = TextShaper::new(std::sync::Arc::new(rsm_text::FontDb::system(16 << 20)), 1 << 20);
        let style = TextStyle::default();
        let texts =
            ["", "a", "a\nbb\nccc", "a\nbb bb bb bb bb bb\nccc", "a\n\nccc", "x\na\n\nccc", "x\na\n\nccc\n", "ccc", "ccc\nccc\nccc", "ccc\nccc", "d\nccc", ""];
        let seen = |t: &FieldText| {
            let stops = |l: &Line| l.stops.iter().map(|s| (s.0, s.1.to_bits())).collect::<Vec<_>>();
            t.lines.iter().map(|l| (l.text.clone(), l.width.to_bits(), stops(l))).collect::<Vec<_>>()
        };
        for wrap in [None, Some(40.0)] {
            let mut old_text = "";
            let mut old = FieldText::new(&shaper, &style, 20.0, "", wrap);
            for text in texts {
                let new = FieldText::update(&shaper, &style, text, wrap, old_text, old);
                assert_eq!(seen(&new), seen(&FieldText::new(&shaper, &style, 20.0, text, wrap)), "{old_text:?} -> {text:?}");
                (old, old_text) = (new, text);
            }
        }
    }
}
