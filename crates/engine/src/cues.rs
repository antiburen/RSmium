//! Subtitulos sobre el video: donde va cada entrada activa segun sus ajustes (WebVTT, "rendering")
//! y como se pinta. Sin `vertical` (se pinta en horizontal), `::cue` ni ruby encima del texto.

use crate::paint::{Painter, draw_run};
use rsm_css::ComputedStyle;
use rsm_css::values::Length;
use rsm_gfx::Color;
use rsm_layout::Rect as LRect;
use rsm_media::vtt::{self, Align};
use rsm_text::{FontStyle, TextStyle};
use rsm_webapi::ShownCue;

/// Letra: el 5 % del alto de la imagen, como Chrome.
const SIZE: f32 = 0.05;
/// Fondo detras del texto.
const BACK: (u8, u8, u8, u8) = (0, 0, 0, 204);
/// Lineas de una entrada que se pintan, como mucho.
const MAX_LINES: usize = 24;

/// Un trozo de texto con un mismo aspecto.
#[derive(Clone, Debug, PartialEq)]
struct Span {
    text: String,
    bold: bool,
    italic: bool,
    underline: bool,
}

/// El texto de una entrada en lineas (las que separa el propio texto) de trozos.
fn spans(nodes: &[vtt::Node], look: (bool, bool, bool), lines: &mut Vec<Vec<Span>>) {
    for n in nodes {
        match n {
            vtt::Node::Text(t) => {
                for (i, part) in t.split('\n').enumerate() {
                    if i > 0 {
                        lines.push(Vec::new());
                    }
                    if !part.is_empty()
                        && let Some(line) = lines.last_mut()
                    {
                        line.push(Span { text: part.to_string(), bold: look.0, italic: look.1, underline: look.2 });
                    }
                }
            }
            vtt::Node::Time(_) => {}
            vtt::Node::Element { tag, children, .. } => {
                let look = (look.0 || *tag == vtt::Tag::Bold, look.1 || *tag == vtt::Tag::Italic, look.2 || *tag == vtt::Tag::Underline);
                spans(children, look, lines);
            }
        }
    }
}

/// Posicion horizontal de la caja de una entrada, en tantos por ciento: borde izquierdo y ancho.
fn horizontal(s: &vtt::Settings) -> (f64, f64) {
    let position = s.position.unwrap_or(match s.align {
        Align::Left => 0.0,
        Align::Right => 100.0,
        _ => 50.0,
    });
    match s.align {
        Align::Left | Align::Start => (position, s.size.min(100.0 - position)),
        Align::Right | Align::End => {
            let size = s.size.min(position);
            (position - size, size)
        }
        Align::Center => {
            let size = s.size.min(if position <= 50.0 { position * 2.0 } else { (100.0 - position) * 2.0 });
            (position - size / 2.0, size)
        }
    }
}

/// Alto de la caja superior de una entrada de `rows` lineas de alto `step`, dentro de `height`,
/// sin pisar las cajas `taken` (en la misma horizontal). `None` si no cabe.
fn vertical(s: &vtt::Settings, rows: usize, step: f32, height: f32, taken: &[(f32, f32)]) -> Option<f32> {
    let tall = rows as f32 * step;
    let free = |y: f32| y >= -0.5 && y + tall <= height + 0.5 && !taken.iter().any(|(a, b)| y < *b - 0.5 && y + tall > *a + 0.5);
    let (start, up) = if s.snap_to_lines {
        let line = s.line.map_or(-1.0, f64::floor) as f32;
        if line < 0.0 {
            // Desde abajo; una entrada de varias lineas sube hasta que quepa entera.
            ((height + line * step).min(height - tall), true)
        } else {
            ((line * step).min(height - tall).max(0.0), false)
        }
    } else {
        ((height * s.line.unwrap_or(0.0) as f32 / 100.0).min(height - tall).max(0.0), true)
    };
    let tries = (height / step).ceil() as usize + 1;
    for direction in [up, !up] {
        let sign = if direction { -1.0 } else { 1.0 };
        for i in 0..tries {
            let y = start + sign * i as f32 * step;
            if free(y) {
                return Some(y);
            }
        }
    }
    None
}

fn style(base: &ComputedStyle, size: f32, span: &Span) -> (ComputedStyle, TextStyle) {
    let mut st = base.clone();
    st.set(rsm_css::PropertyValue::font_size(Length(size)));
    let mut text = rsm_layout::text_style(&st.font, None);
    text.query.weight = if span.bold { 700.0 } else { 400.0 };
    text.query.style = if span.italic { FontStyle::Italic } else { FontStyle::Normal };
    (st, text)
}

/// Parte las lineas de `source` para que quepan en `width`, sin cortar palabras.
fn wrap(source: &[Vec<Span>], width: f32, mut measure: impl FnMut(&Span) -> f32) -> Vec<Vec<Span>> {
    let mut out: Vec<Vec<Span>> = Vec::new();
    for line in source {
        let (mut row, mut used): (Vec<Span>, f32) = (Vec::new(), 0.0);
        for span in line {
            for word in span.text.split_inclusive(' ') {
                let piece = Span { text: word.to_string(), ..span.clone() };
                let w = measure(&piece);
                if used + w > width && !row.is_empty() && out.len() < MAX_LINES {
                    out.push(std::mem::take(&mut row));
                    used = 0.0;
                }
                used += w;
                match row.last_mut() {
                    Some(last) if (last.bold, last.italic, last.underline) == (piece.bold, piece.italic, piece.underline) => last.text.push_str(&piece.text),
                    _ => row.push(piece),
                }
            }
        }
        if out.len() < MAX_LINES {
            out.push(row);
        }
    }
    out
}

/// Pinta `cues` sobre la zona `area` (px CSS) que ocupa la imagen del video.
pub(crate) fn paint(p: &mut Painter, st: &ComputedStyle, area: LRect, cues: &[ShownCue]) {
    let size = (area.h * SIZE).clamp(1.0, 200.0);
    let step = (size * 1.25).round().max(1.0);
    if area.w < 1.0 || area.h < step {
        return;
    }
    let shaper = p.v.shared.shaper();
    // Cajas ya puestas: (izquierda, derecha, arriba, abajo).
    let mut placed: Vec<(f32, f32, f32, f32)> = Vec::new();
    for cue in cues {
        let mut lines = vec![Vec::new()];
        spans(&vtt::cue_tree(&cue.text), (false, false, false), &mut lines);
        let (left, width) = horizontal(&cue.settings);
        let (x, w) = (area.x + area.w * left as f32 / 100.0, area.w * width as f32 / 100.0);
        let lines = wrap(&lines, w, |s| shaper.measure(&s.text, &style(st, size, s).1));
        if lines.is_empty() || w < 1.0 {
            continue;
        }
        let taken: Vec<(f32, f32)> = placed.iter().filter(|b| x < b.1 && x + w > b.0).map(|b| (b.2, b.3)).collect();
        let Some(y) = vertical(&cue.settings, lines.len(), step, area.h, &taken) else { continue };
        placed.push((x, x + w, y, y + lines.len() as f32 * step));
        for (i, row) in lines.iter().enumerate() {
            let shaped: Vec<_> = row
                .iter()
                .map(|s| {
                    let text = if s.text.ends_with(' ') && std::ptr::eq(s, &row[row.len() - 1]) { s.text.trim_end() } else { &s.text };
                    let (_, runs) = shaper.shape_paragraph(text, &style(st, size, s).1, None);
                    (s.underline, runs)
                })
                .collect();
            let total: f32 = shaped.iter().flat_map(|x| &x.1).map(|r| r.width).sum();
            if total <= 0.0 {
                continue;
            }
            let start = match cue.settings.align {
                Align::Left | Align::Start => x,
                Align::Right | Align::End => x + w - total,
                Align::Center => x + (w - total) / 2.0,
            };
            let top = area.y + y + i as f32 * step;
            let back = p.snap(LRect::new(start - 2.0, top, total + 4.0, step));
            p.rec.rect(back, Color::rgba(BACK.0, BACK.1, BACK.2, BACK.3));
            let baseline = top + (step - size) / 2.0 + size * 0.8;
            let mut at = start;
            for (underline, runs) in &shaped {
                let from = at;
                for r in runs {
                    draw_run(&mut p.rec, &r.font, r, at, baseline, p.s, Color::WHITE);
                    at += r.width;
                }
                if *underline {
                    let line = p.snap(LRect::new(from, baseline + size * 0.1, at - from, (size / 16.0).max(1.0)));
                    p.rec.rect(line, Color::WHITE);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_follow_the_settings() {
        let s = vtt::Settings::default();
        assert_eq!(horizontal(&s), (0.0, 100.0));
        assert_eq!(horizontal(&vtt::Settings { position: Some(20.0), ..s }), (0.0, 40.0));
        assert_eq!(horizontal(&vtt::Settings { position: Some(80.0), size: 20.0, ..s }), (70.0, 20.0));
        assert_eq!(horizontal(&vtt::Settings { align: Align::Start, position: Some(10.0), size: 50.0, ..s }), (10.0, 50.0));
        assert_eq!(horizontal(&vtt::Settings { align: Align::End, position: Some(30.0), ..s }), (0.0, 30.0));
        assert_eq!(horizontal(&vtt::Settings { align: Align::Right, ..s }), (0.0, 100.0));
        // Por omision, abajo; la siguiente, encima; una de dos lineas entra entera.
        assert_eq!(vertical(&s, 1, 10.0, 100.0, &[]), Some(90.0));
        assert_eq!(vertical(&s, 1, 10.0, 100.0, &[(90.0, 100.0)]), Some(80.0));
        assert_eq!(vertical(&s, 2, 10.0, 100.0, &[]), Some(80.0));
        // `line` entero: desde arriba o desde abajo; en tanto por ciento, sin salirse.
        assert_eq!(vertical(&vtt::Settings { line: Some(0.0), ..s }, 1, 10.0, 100.0, &[]), Some(0.0));
        assert_eq!(vertical(&vtt::Settings { line: Some(2.0), ..s }, 1, 10.0, 100.0, &[(20.0, 30.0)]), Some(30.0));
        assert_eq!(vertical(&vtt::Settings { line: Some(-3.0), ..s }, 1, 10.0, 100.0, &[]), Some(70.0));
        assert_eq!(vertical(&vtt::Settings { line: Some(100.0), snap_to_lines: false, ..s }, 1, 10.0, 100.0, &[]), Some(90.0));
        // Sin sitio, no se pinta.
        assert_eq!(vertical(&s, 3, 10.0, 25.0, &[]), None);
        assert_eq!(vertical(&s, 1, 10.0, 20.0, &[(0.0, 20.0)]), None);
    }

    #[test]
    fn lines_and_looks() {
        let mut lines = vec![Vec::new()];
        spans(&vtt::cue_tree("uno <i>dos tres</i>\n<b><u>cuatro</u></b>"), (false, false, false), &mut lines);
        assert_eq!(lines.len(), 2);
        assert!(lines[0][1].italic && lines[1][0].bold && lines[1][0].underline);
        // Cada letra mide 1: se parte por palabras y una palabra sola no se corta.
        let out = wrap(&lines, 8.0, |s| s.text.chars().count() as f32);
        let text: Vec<String> = out.iter().map(|l| l.iter().map(|s| s.text.as_str()).collect()).collect();
        assert_eq!(text, ["uno dos ", "tres", "cuatro"]);
        assert_eq!(wrap(&lines, 1.0, |s| s.text.chars().count() as f32).len(), 4);
    }
}
