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
