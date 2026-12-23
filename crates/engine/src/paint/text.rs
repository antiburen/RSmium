//! Texto: glifos, sombras, lineas de decoracion y resaltados.
//!
//! No soportado: `text-decoration-skip-ink` (las lineas cruzan los trazos descendentes),
//! `text-emphasis` y el trazo del texto.

use super::Painter;
use crate::display::Recorder;
use crate::util;
use rsm_css::ComputedStyle;
use rsm_css::values::*;
use rsm_dom::NodeId;
use rsm_gfx::{BlendMode, Color, Filter, GlyphInstance, Path, Point, Rect, Stroke, Transform};
use rsm_layout::{PaintItem, Part};
use rsm_text::font::OutlineSink;
use rsm_text::{Font, ShapedRun, Synthesis};
use std::rc::Rc;

/// Linea de decoracion que llega a un texto desde un ancestro.
#[derive(Clone)]
pub(crate) struct Decoration {
    line: TextDecorationLine,
    style: TextDecorationStyle,
    color: Color,
    thickness: Option<f32>,
    offset: Option<f32>,
}

/// Dibuja un tramo ya formado a tamano CSS, con el origen de su linea base en px CSS.
pub(crate) fn draw_run(rec: &mut Recorder, font: &Font, run: &ShapedRun, x: f32, baseline: f32, s: f32, color: Color) {
    let (mut pen, by) = (x * s, (baseline * s).round());
    let mut v = Vec::with_capacity(run.glyphs.len());
    for g in &run.glyphs {
        v.push(GlyphInstance { id: g.id, x: pen + g.x_offset * s, y: by + g.y_offset * s });
        pen += g.x_advance * s;
    }
    let m = &run.metrics;
    let area = Rect::new(x * s, by - m.ascent * s, pen - x * s, (m.ascent + m.descent) * s);
    rec.glyphs(font, run.size * s, run.synthesis, color, v, area);
}

struct PathSink<'a> {
    out: &'a mut Path,
    m: Transform,
}

impl OutlineSink for PathSink<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.m.apply_xy(x, y);
        self.out.move_to(p.0, p.1);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.m.apply_xy(x, y);
        self.out.line_to(p.0, p.1);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (a, p) = (self.m.apply_xy(x1, y1), self.m.apply_xy(x, y));
        self.out.quad_to(a.0, a.1, p.0, p.1);
    }
    fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (a, b, p) = (self.m.apply_xy(x1, y1), self.m.apply_xy(x2, y2), self.m.apply_xy(x, y));
        self.out.cubic_to(a.0, a.1, b.0, b.1, p.0, p.1);
    }
    fn close(&mut self) {
        self.out.close();
    }
}

impl Painter<'_> {
    /// El texto con esta fuente espera a una fuente web que aun puede llegar a tiempo.
    fn waiting(&mut self, st: &ComputedStyle) -> bool {
        if self.v.fonts.is_empty() {
            return false;
        }
        let (v, now) = (self.v, self.now);
        *self.hidden_fonts.entry(Rc::as_ptr(&st.font)).or_insert_with(|| v.fonts.hides(&st.font, now))
    }

    /// Decoraciones que recibe el contenido de un elemento, de fuera adentro.
    fn decorations(&mut self, n: NodeId) -> Rc<[Decoration]> {
        if let Some(d) = self.decorations.get(&n) {
            return d.clone();
        }
        let mut out = Vec::new();
        for a in std::iter::once(n).chain(self.doc.ancestors(n)).take(256) {
            let Some(st) = self.v.styles.style(a) else { break };
            let line = st.misc.text_decoration_line;
            if line.underline || line.overline || line.line_through {
                let visited = self.visited(a).map(|v| util::color(v.text_decoration_color));
                out.push(Decoration {
                    line,
                    style: st.misc.text_decoration_style,
                    color: visited.unwrap_or_else(|| util::color(st.resolve_color(&st.misc.text_decoration_color))),
                    thickness: st.misc.text_decoration_thickness.resolve(st.font.font_size.0),
                    offset: st.text.text_underline_offset.resolve(st.font.font_size.0),
                });
            }
            // Las decoraciones no entran en cajas atomicas ni fuera de flujo.
            let l = &st.layout;
            let atomic = matches!(l.display, Display::InlineBlock | Display::InlineFlex | Display::InlineGrid | Display::InlineTable);
            if atomic || l.float != Float::None || matches!(l.position, Position::Absolute | Position::Fixed) {
                break;
            }
        }
        out.reverse();
        let d: Rc<[Decoration]> = out.into();
        self.decorations.insert(n, d.clone());
        d
    }

    pub(super) fn text(&mut self, i: &PaintItem, st: &ComputedStyle) {
        let area = self.scaled(i.rect);
        let source = self.v.layout.paint_source(i);
        let node = source.map(|n| n.0);
        let is_text = source.is_some_and(|n| n.1 == Part::Text);
        // Los resaltados de un nodo se pintan enteros con su primer tramo.
        if let Some(n) = node.filter(|_| is_text && self.rec.plain())
            && let Some(list) = self.highlights.remove(&n)
        {
            for (r, c) in list {
                let q = self.snap(r);
                self.rec.rect(q, c);
            }
        }
        if !self.rec.visible(&area.inflate(st.font.font_size.0 * self.s, st.font.font_size.0 * self.s)) || self.waiting(st) {
            return;
        }
        let Some(run) = self.v.layout.glyph_run(i) else { return };
        let s = self.s;
        let element = node.and_then(|n| if is_text { self.doc.get(n)?.parent() } else { Some(n) });
        let visited = element.and_then(|n| self.visited(n));
        let fill = &st.text.webkit_text_fill_color;
        let mut color = util::color(st.resolve_color(fill));
        if let Some(v) = visited.filter(|_| *fill == rsm_css::Color::Current) {
            color = util::color(v.color);
        }
        let font = &run.font.font;
        // La linea base cae en un pixel entero para que las letras de una linea queden alineadas.
        let base = (run.baseline * s).round();
        let dy = base - run.baseline * s;
        let glyphs: Vec<GlyphInstance> = run.glyphs.iter().map(|g| GlyphInstance { id: g.id, x: g.x * s, y: g.y * s + dy }).collect();
        let size = run.font.size * s;
        let synth = run.font.synthesis;
        let (ascent, descent) = (run.font.ascent, run.font.descent);
        let m = run.font.font.metrics();
        let em = run.font.size / f32::from(m.units_per_em.max(1));
        let decorations = if is_text || source.is_some_and(|n| n.1 != Part::Marker) { element.map(|n| self.decorations(n)) } else { None };
        let ink = Rect::new(area.x, base - ascent * s, area.w, (ascent + descent) * s);
        let lines = |p: &mut Self, over_text: bool, dx: f32, dy: f32, only: Option<Color>| {
            for d in decorations.iter().flat_map(|d| d.iter()) {
                let c = only.unwrap_or(d.color);
                let auto = (m.underline_thickness * em).max(run.font.size / 16.0);
                let t = p.line(d.thickness.unwrap_or(auto).max(0.5)).max(1.0);
                let mut one = |y: f32| p.decoration_line(Rect::new(area.x + dx, (y + dy).round(), area.w, t), d.style, c);
                if !over_text {
                    if d.line.underline {
                        let below = if m.underline_position < 0.0 { -m.underline_position * em } else { run.font.size * 0.1 };
                        one(base + (d.offset.unwrap_or(0.0) + below.max(1.0)) * s - t / 2.0);
                    }
                    if d.line.overline {
                        one(base - ascent * s);
                    }
                } else if d.line.line_through {
                    let x = if m.x_height > 0.0 { m.x_height * em } else { run.font.size * 0.5 };
                    one(base - (x * s / 2.0) - t / 2.0);
                }
            }
        };
        for sh in st.text.text_shadow.iter().rev().take(16) {
            let c = util::color(st.resolve_color(&sh.color));
            if c.a == 0 {
                continue;
            }
            let (dx, dy) = (sh.x * s, sh.y * s);
            let blurred = sh.blur > 0.0;
            if blurred {
                self.rec.push_layer(1.0, BlendMode::Normal, vec![Filter::Blur(sh.blur * s / 2.0)]);
            }
            let moved: Vec<GlyphInstance> = glyphs.iter().map(|g| GlyphInstance { x: g.x + dx, y: g.y + dy, ..*g }).collect();
            self.rec.glyphs(font, size, synth, c, moved, ink.translate(dx, dy));
            lines(self, false, dx, dy, Some(c));
            lines(self, true, dx, dy, Some(c));
            if blurred {
                self.rec.pop();
            }
        }
        lines(self, false, 0.0, 0.0, None);
        let stroke = st.rare.webkit_text_stroke_width.0 * s;
        let outline = (stroke > 0.0).then(|| util::color(st.resolve_color(&st.rare.webkit_text_stroke_color))).filter(|c| c.a > 0);
        let traced = outline.map(|c| (glyph_outlines(run.font, &glyphs, size), c));
        self.rec.glyphs(font, size, synth, color, glyphs, ink);
        // El trazo va encima del relleno, centrado en el contorno.
        if let Some((path, c)) = traced {
            self.rec.stroke_path(path, Stroke { width: stroke, ..Default::default() }, c);
        }
        if let Some(mark) = st.rare.text_emphasis_style.mark().filter(|_| is_text) {
            let centers = self.v.layout.emphasis_centers(i);
            self.emphasis(mark, st, &centers, (run.baseline, ascent, descent));
        }
        lines(self, true, 0.0, 0.0, None);
    }

    /// Las marcas de `text-emphasis`, a media altura de la letra, sobre o bajo cada centro.
    fn emphasis(&mut self, mark: char, st: &ComputedStyle, centers: &[f32], (baseline, ascent, descent): (f32, f32, f32)) {
        let mut style = rsm_layout::text_style(&st.font, None);
        style.size /= 2.0;
        let shaper = self.v.shared.shaper();
        let (_, runs) = shaper.shape_paragraph(mark.encode_utf8(&mut [0; 4]), &style, None);
        let width: f32 = runs.iter().map(|r| r.width).sum();
        let m = shaper.metrics(&style);
        let under = st.rare.text_emphasis_position.under;
        let at = if under { baseline + descent + m.ascent } else { baseline - ascent - m.descent };
        let color = util::color(st.resolve_color(&st.rare.text_emphasis_color));
        for c in centers.iter().take(4096) {
            let mut x = c - width / 2.0;
            for r in &runs {
                draw_run(&mut self.rec, &r.font, r, x, at, self.s, color);
                x += r.width;
            }
        }
    }

    fn decoration_line(&mut self, r: Rect, style: TextDecorationStyle, c: Color) {
        let mid = r.y + r.h / 2.0;
        match style {
            TextDecorationStyle::Solid => self.rec.rect(r, c),
            TextDecorationStyle::Double => {
                self.rec.rect(r, c);
                self.rec.rect(r.translate(0.0, r.h * 2.0), c);
            }
            TextDecorationStyle::Dotted | TextDecorationStyle::Dashed => {
                let mut p = Path::new();
                p.move_to(r.x, mid).line_to(r.right(), mid);
                let dash = if style == TextDecorationStyle::Dotted { r.h } else { r.h * 3.0 };
                self.rec.stroke_path(p, Stroke { width: r.h, dashes: vec![dash, dash], ..Default::default() }, c);
            }
            TextDecorationStyle::Wavy => {
                let (step, amp) = (r.h * 2.0 + 1.0, r.h + 1.0);
                let mut p = Path::new();
                p.move_to(r.x, mid + amp);
                let (mut x, mut up) = (r.x, true);
                while x < r.right() && p.points.len() < 4096 {
                    p.quad_to(x + step / 2.0, mid + if up { -amp } else { amp * 3.0 }, x + step, mid + amp);
                    (x, up) = (x + step, !up);
                }
                self.rec.push_clip(r.inflate(0.0, amp * 3.0), rsm_gfx::Radii::default());
                self.rec.stroke_path(p, Stroke { width: r.h, ..Default::default() }, c);
                self.rec.pop();
            }
        }
    }

    /// Puntos suspensivos o guion anadidos por el layout.
    pub(super) fn extra(&mut self, i: &PaintItem, st: &ComputedStyle, hyphen: bool) {
        if !self.rec.visible(&self.scaled(i.rect)) || self.waiting(st) {
            return;
        }
        let shaper = self.v.shared.shaper();
        let style = rsm_layout::text_style(&st.font, None);
        let ascent = shaper.metrics(&style).ascent.round();
        let color = util::color(st.resolve_color(&st.text.color));
        let text = if hyphen { shaper.hyphen(&style) } else { "\u{2026}" };
        let (_, runs) = shaper.shape_paragraph(text, &style, None);
        let mut x = i.rect.x;
        for r in &runs {
            draw_run(&mut self.rec, &r.font, r, x, i.rect.y + ascent, self.s, color);
            x += r.width;
        }
    }

    /// Anade a `out` el contorno de las letras de un tramo, en pixeles fisicos.
    pub(super) fn outline_run(&self, i: &PaintItem, out: &mut Path) {
        let Some(run) = self.v.layout.glyph_run(i) else { return };
        let f = &run.font.font;
        let k = run.font.size * self.s / f32::from(f.units_per_em().max(1));
        let skew = if run.font.synthesis.italic { 0.2 } else { 0.0 };
        for g in &run.glyphs {
            let m = Transform::new(k, 0.0, skew * k, -k, g.x * self.s, g.y * self.s);
            f.outline(g.id, &mut PathSink { out, m });
        }
    }
}

/// Los contornos de unas letras ya colocadas en pixeles fisicos.
fn glyph_outlines(font: &rsm_layout::FontRef, glyphs: &[GlyphInstance], size: f32) -> Path {
    let mut out = Path::new();
    let f = &font.font;
    let k = size / f32::from(f.units_per_em().max(1));
    let skew = if font.synthesis.italic { 0.2 } else { 0.0 };
    for g in glyphs {
        f.outline(g.id, &mut PathSink { out: &mut out, m: Transform::new(k, 0.0, skew * k, -k, g.x, g.y) });
    }
    out
}

const _: fn(Synthesis, Point) = |_, _| {};
