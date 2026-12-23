//! Subtitulos sobre el video: donde va cada entrada activa segun sus ajustes (WebVTT, "rendering")
//! y como se pinta, con lo que digan `::cue` y `::cue(...)`. Sin `vertical` (se pinta en
//! horizontal) ni ruby encima del texto.

use crate::paint::{Painter, draw_run};
use crate::util;
use rsm_css::values::{Length, Visibility};
use rsm_css::{ComputedStyle, CueTarget};
use rsm_dom::NodeId;
use rsm_gfx::{BlendMode, Color, Filter};
use rsm_layout::Rect as LRect;
use rsm_media::vtt::{self, Align};
use rsm_text::TextStyle;
use rsm_webapi::ShownCue;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::rc::Rc;

/// Letra: el 5 % del alto de la imagen, como Chrome.
const SIZE: f32 = 0.05;
/// Lineas de una entrada que se pintan, como mucho.
const MAX_LINES: usize = 24;
/// Estilos de trozos que se guardan, como mucho.
const MAX_STYLES: usize = 512;

/// Los estilos ya calculados en la pasada de estilo `generation`, por video, tamano de la letra
/// y sitio del trozo en su entrada.
#[derive(Default)]
pub(crate) struct Styles {
    generation: u64,
    map: HashMap<(NodeId, u32, String), Rc<ComputedStyle>>,
}

/// Un trozo de texto con un mismo aspecto.
#[derive(Clone, Debug)]
struct Span {
    text: String,
    style: Rc<ComputedStyle>,
    /// `text-decoration` no se hereda, pero subraya todo lo de dentro.
    underline: bool,
}

impl Span {
    fn size(&self) -> f32 {
        self.style.font.font_size.0.clamp(1.0, 200.0)
    }

    fn joins(&self, other: &Span) -> bool {
        self.underline == other.underline && Rc::ptr_eq(&self.style, &other.style)
    }
}

/// El estilo de un trozo: lo que casa con `::cue`, sobre el de su padre. El segundo valor es el
/// sitio del trozo, para no calcularlo dos veces.
type Styler<'a> = dyn FnMut(&CueTarget, &str, &Rc<ComputedStyle>) -> Rc<ComputedStyle> + 'a;

fn tag_name(tag: &vtt::Tag) -> &'static str {
    match tag {
        vtt::Tag::Class => "c",
        vtt::Tag::Italic => "i",
        vtt::Tag::Bold => "b",
        vtt::Tag::Underline => "u",
        vtt::Tag::Ruby => "ruby",
        vtt::Tag::RubyText => "rt",
        vtt::Tag::Voice => "v",
        vtt::Tag::Lang => "lang",
    }
}

/// Las marcas de tiempo de una entrada mientras se recorre su arbol. Un trozo es `:past` si hay
/// una marca ya pasada entera detras de el, y `:future` si hay una por llegar entera delante.
struct Marks {
    position: f64,
    /// La menor de las marcas desde cada sitio hasta el final.
    rest: Vec<f64>,
    /// Cuantas quedan atras en el recorrido, y la mayor de ellas.
    at: usize,
    max: f64,
}

impl Marks {
    fn new(nodes: &[vtt::Node], position: f64) -> Self {
        let mut rest = Vec::new();
        vtt::cue_times(nodes, &mut rest);
        rest.push(f64::INFINITY);
        for i in (1..rest.len()).rev() {
            rest[i - 1] = rest[i - 1].min(rest[i]);
        }
        Marks { position, rest, at: 0, max: f64::NEG_INFINITY }
    }

    /// `(past, future)` del elemento con hijos `children` que empieza aqui.
    fn of(&self, children: &[vtt::Node]) -> (bool, bool) {
        let mut inside = Vec::new();
        vtt::cue_times(children, &mut inside);
        let after = self.rest.get(self.at + inside.len()).is_some_and(|t| *t < self.position);
        (after, self.max > self.position)
    }
}

/// El texto de una entrada en lineas (las que separa el propio texto) de trozos.
fn spans(
    nodes: &[vtt::Node],
    style: &Rc<ComputedStyle>,
    underline: bool,
    marks: &mut Marks,
    path: &mut String,
    styler: &mut Styler,
    lines: &mut Vec<Vec<Span>>,
) {
    let underline = underline || style.misc.text_decoration_line.underline;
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
                        line.push(Span { text: part.to_string(), style: style.clone(), underline });
                    }
                }
            }
            vtt::Node::Time(t) => {
                if let Some(t) = vtt::timestamp(t) {
                    marks.at += 1;
                    marks.max = marks.max.max(t);
                }
            }
            vtt::Node::Element { tag, classes, annotation, children } => {
                let (past, future) = marks.of(children);
                let target = CueTarget { tag: tag_name(tag), classes, annotation, id: "", past, future };
                let len = path.len();
                let _ = write!(path, "/{}.{}[{}]", target.tag, classes.join("."), annotation);
                // El sitio tambien dice en que momento esta: con otro, otro estilo.
                path.push_str(if past { "<" } else { "" });
                path.push_str(if future { ">" } else { "" });
                let own = styler(&target, path, style);
                spans(children, &own, underline, marks, path, styler, lines);
                path.truncate(len);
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

fn text_style(span: &Span) -> TextStyle {
    let mut text = rsm_layout::text_style(&span.style.font, None);
    text.size = span.size();
    text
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
                    Some(last) if last.joins(&piece) => last.text.push_str(&piece.text),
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

/// Los trozos de cada entrada de `cues`, con sus estilos, sobre el video `video` de estilo `st`.
fn styled(p: &Painter, video: NodeId, st: &ComputedStyle, size: f32, cues: &[ShownCue]) -> Vec<(Rc<ComputedStyle>, Vec<Vec<Span>>)> {
    let mut base = st.clone();
    base.set(rsm_css::PropertyValue::font_size(Length(size)));
    let base = Rc::new(base);
    let state = crate::view::state(&p.v.ui, &p.v.shared, p.doc);
    let mut cache = p.v.shared.cue_styles.borrow_mut();
    let generation = p.v.styles.restyle_generation();
    if cache.generation != generation || cache.map.len() > MAX_STYLES {
        cache.generation = generation;
        cache.map.clear();
    }
    let mut styler = |target: &CueTarget, path: &str, parent: &Rc<ComputedStyle>| {
        let key = (video, size.to_bits(), path.to_string());
        cache.map.entry(key).or_insert_with(|| p.v.styles.cue_style(p.doc, &state, video, target, parent)).clone()
    };
    cues.iter()
        .map(|cue| {
            let mut path = format!("#{}", cue.id);
            let root = styler(&CueTarget { id: &cue.id, ..CueTarget::default() }, &path, &base);
            let mut lines = vec![Vec::new()];
            let tree = vtt::cue_tree(&cue.text);
            spans(&tree, &root, false, &mut Marks::new(&tree, cue.position), &mut path, &mut styler, &mut lines);
            (root, lines)
        })
        .collect()
}

/// Color de `c` en `style`, o nada si no se ve.
fn seen(style: &ComputedStyle, c: &rsm_css::Color) -> Option<Color> {
    Some(util::color(style.resolve_color(c))).filter(|c| c.a > 0)
}

/// Una linea ya compuesta: cada trozo con su ancho y sus glifos.
fn draw_line(p: &mut Painter, row: &[(&Span, f32, Vec<rsm_text::ShapedRun>)], start: f32, top: f32, step: f32) {
    let s = p.s;
    let mut at = start;
    for (span, width, runs) in row {
        let st = &*span.style;
        let from = at;
        at += width;
        if st.inherited.visibility != Visibility::Visible {
            continue;
        }
        let size = span.size();
        let baseline = top + (step - size) / 2.0 + size * 0.8;
        let opacity = st.effects.opacity.0.clamp(0.0, 1.0);
        if opacity < 1.0 {
            p.rec.push_layer(opacity, BlendMode::Normal, Vec::new());
        }
        let color = util::color(st.resolve_color(&st.text.color));
        let line = span.underline.then(|| LRect::new(from, baseline + size * 0.1, *width, (size / 16.0).max(1.0)));
        let draw = |p: &mut Painter, dx: f32, dy: f32, color: Color| {
            let mut x = from + dx;
            for r in runs {
                draw_run(&mut p.rec, &r.font, r, x, baseline + dy, s, color);
                x += r.width;
            }
            if let Some(line) = line {
                let line = p.snap(LRect::new(line.x + dx, line.y + dy, line.w, line.h));
                p.rec.rect(line, color);
            }
        };
        for shadow in st.text.text_shadow.iter().rev().take(16) {
            let Some(c) = seen(st, &shadow.color) else { continue };
            if shadow.blur > 0.0 {
                p.rec.push_layer(1.0, BlendMode::Normal, vec![Filter::Blur(shadow.blur * s / 2.0)]);
            }
            draw(p, shadow.x, shadow.y, c);
            if shadow.blur > 0.0 {
                p.rec.pop();
            }
        }
        draw(p, 0.0, 0.0, color);
        if opacity < 1.0 {
            p.rec.pop();
        }
    }
}

/// Pinta `cues` sobre la zona `area` (px CSS) que ocupa la imagen del video.
pub(crate) fn paint(p: &mut Painter, video: NodeId, st: &ComputedStyle, area: LRect, cues: &[ShownCue]) {
    let size = (area.h * SIZE).clamp(1.0, 200.0);
    if area.w < 1.0 || area.h < (size * 1.25).round().max(1.0) {
        return;
    }
    let shaper = p.v.shared.shaper();
    let styled = styled(p, video, st, size, cues);
    // Cajas ya puestas: (izquierda, derecha, arriba, abajo).
    let mut placed: Vec<(f32, f32, f32, f32)> = Vec::new();
    for (cue, (root, lines)) in cues.iter().zip(styled) {
        let (left, width) = horizontal(&cue.settings);
        let (x, w) = (area.x + area.w * left as f32 / 100.0, area.w * width as f32 / 100.0);
        let lines = wrap(&lines, w, |s| shaper.measure(&s.text, &text_style(s)));
        if lines.is_empty() || w < 1.0 {
            continue;
        }
        let tallest = lines.iter().flatten().map(Span::size).fold(root.font.font_size.0.clamp(1.0, 200.0), f32::max);
        let step = (tallest * 1.25).round().max(1.0);
        let taken: Vec<(f32, f32)> = placed.iter().filter(|b| x < b.1 && x + w > b.0).map(|b| (b.2, b.3)).collect();
        let Some(y) = vertical(&cue.settings, lines.len(), step, area.h, &taken) else { continue };
        placed.push((x, x + w, y, y + lines.len() as f32 * step));
        for (i, row) in lines.iter().enumerate() {
            let shaped: Vec<_> = row
                .iter()
                .map(|s| {
                    let text = if s.text.ends_with(' ') && std::ptr::eq(s, &row[row.len() - 1]) { s.text.trim_end() } else { &s.text };
                    let (_, runs) = shaper.shape_paragraph(text, &text_style(s), None);
                    let width: f32 = runs.iter().map(|r| r.width).sum();
                    (s, width, runs)
                })
                .collect();
            let total: f32 = shaped.iter().map(|x| x.1).sum();
            if total <= 0.0 {
                continue;
            }
            let start = match cue.settings.align {
                Align::Left | Align::Start => x,
                Align::Right | Align::End => x + w - total,
                Align::Center => x + (w - total) / 2.0,
            };
            let top = area.y + y + i as f32 * step;
            // El fondo de la entrada detras de la linea, y el propio de un trozo detras de el.
            if root.inherited.visibility == Visibility::Visible
                && let Some(c) = seen(&root, &root.background.background_color)
            {
                let back = p.snap(LRect::new(start - 2.0, top, total + 4.0, step));
                p.rec.rect(back, c);
            }
            let mut at = start;
            for (span, width, _) in &shaped {
                if !Rc::ptr_eq(&span.style, &root)
                    && span.style.inherited.visibility == Visibility::Visible
                    && let Some(c) = seen(&span.style, &span.style.background.background_color)
                {
                    let back = p.snap(LRect::new(at, top, *width, step));
                    p.rec.rect(back, c);
                }
                at += width;
            }
            draw_line(p, &shaped, start, top, step);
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
        let base = Rc::new(ComputedStyle::initial());
        // Cada elemento, un estilo propio; la clase `.` del sitio dice cual.
        let mut seen = Vec::new();
        let mut styler = |t: &CueTarget, path: &str, parent: &Rc<ComputedStyle>| {
            seen.push(format!("{} {path}", t.tag));
            Rc::new((**parent).clone())
        };
        let mut lines = vec![Vec::new()];
        let tree = vtt::cue_tree("uno <i>dos tres</i>\n<b><u.a.b>cuatro</u></b>");
        spans(&tree, &base, false, &mut Marks::new(&tree, 0.0), &mut "#x".to_string(), &mut styler, &mut lines);
        assert_eq!(seen, ["i #x/i.[]", "b #x/b.[]", "u #x/b.[]/u.a.b[]"]);
        assert_eq!(lines.len(), 2);
        assert!(!lines[0][0].joins(&lines[0][1]));
        // Cada letra mide 1: se parte por palabras y una palabra sola no se corta.
        let out = wrap(&lines, 8.0, |s| s.text.chars().count() as f32);
        let text: Vec<String> = out.iter().map(|l| l.iter().map(|s| s.text.as_str()).collect()).collect();
        assert_eq!(text, ["uno dos ", "tres", "cuatro"]);
        assert_eq!(wrap(&lines, 1.0, |s| s.text.chars().count() as f32).len(), 4);
    }

    /// `:past` y `:future` segun las marcas de tiempo, como las define WebVTT.
    #[test]
    fn past_and_future_follow_the_timestamps() {
        let base = Rc::new(ComputedStyle::initial());
        let tree = vtt::cue_tree("<c.a>uno</c> <00:02.000><c.b>dos <i>x<00:04.000>y</i></c> <00:06.000><c.d>tres</c>");
        let at = |position: f64| {
            let mut seen = Vec::new();
            let mut styler = |t: &CueTarget, _: &str, parent: &Rc<ComputedStyle>| {
                let name = t.classes.first().map_or(t.tag, String::as_str);
                seen.push(format!("{name}{}{}", if t.past { "<" } else { "" }, if t.future { ">" } else { "" }));
                Rc::new((**parent).clone())
            };
            spans(&tree, &base, false, &mut Marks::new(&tree, position), &mut "#".to_string(), &mut styler, &mut vec![Vec::new()]);
            seen.join(" ")
        };
        // Antes de la primera marca, lo que va detras de ella esta por llegar.
        assert_eq!(at(f64::NEG_INFINITY), "a b> i> d>");
        // Justo en una marca, lo de delante aun no es pasado.
        assert_eq!(at(2.0), "a b i d>");
        assert_eq!(at(2.5), "a< b i d>");
        // La marca de dentro de `b` no lo hace pasado: tiene que venir entera despues.
        assert_eq!(at(5.0), "a< b i d>");
        assert_eq!(at(7.0), "a< b< i< d");
        // Sin marcas, nada es ni lo uno ni lo otro.
        let plain = vtt::cue_tree("<i>uno</i>");
        let marks = Marks::new(&plain, 3.0);
        assert_eq!(marks.of(&plain), (false, false));
    }
}
