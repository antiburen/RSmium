//! Aspecto y geometria de los controles nativos: campos de texto, casillas, listas, barras
//! de desplazamiento e imagenes rotas.
//!
//! El texto de un campo se dibuja de izquierda a derecha y alineado al inicio. Los controles
//! de archivo, fecha y color se muestran, pero no abren ningun selector.

use crate::compose::Space;
use crate::fieldtext::FieldText;
use crate::forms::{self, Choice, Forms, Kind};
use crate::paint::{Painter, draw_run};
use crate::util;
use crate::view::View;
use rsm_css::values::{Appearance, AutoColor, BorderStyle as CssBorder, LineHeight, Overflow, TextWrapMode};
use rsm_css::{ComputedStyle, PseudoElement};
use rsm_dom::{Document, NodeId};
use rsm_gfx::{BorderSide, BorderStyle, Color, FillRule, Path, Point, Radii, Rect, Stroke};
use rsm_layout::{NaturalSize, Rect as LRect, WrappedHeight};
use rsm_text::unicode::segment::grapheme_boundaries;
use rsm_text::{TextShaper, TextStyle};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

const ACCENT: Color = Color::rgb(0, 117, 255);
const EDGE: Color = Color::rgb(118, 118, 118);
const TRACK: Color = Color::rgb(241, 241, 241);
const THUMB: Color = Color::rgb(193, 193, 193);
/// Ancho de la barra de un area de texto cuyo contenido desborda.
const BAR: f32 = 15.0;
/// Filas que muestra como mucho una lista desplegada.
const POPUP_ROWS: usize = 20;
use rsm_strings::{FILE_BUTTON, FILE_NONE, FILES_BUTTON};

/// Lista desplegada de un `<select>`.
pub(crate) struct Popup {
    pub node: NodeId,
    pub hover: Option<usize>,
    /// Primera fila visible.
    pub top: usize,
}

pub(crate) fn selection_color(focused: bool) -> Color {
    if focused { Color::rgba(0, 120, 215, 90) } else { Color::rgba(128, 128, 128, 80) }
}

fn style_of(st: &ComputedStyle) -> TextStyle {
    rsm_layout::text_style(&st.font, None)
}

/// Ancho medio de caracter como lo calcula Chrome en Windows: lo que avanza la `x`, redondeado a
/// pixeles en las fuentes que traen anchos por pixel (`hdmx`, como Arial o Times New Roman).
fn average_width(shaper: &TextShaper, st: &ComputedStyle) -> f32 {
    let style = style_of(st);
    let x = shaper.measure("x", &style);
    let hinted = shaper.primary_face(&style).and_then(|f| shaper.db.load(f)).is_some_and(|f| f.table(rsm_text::Tag(*b"hdmx")).is_some());
    if hinted { x.round() } else { x }.max(1.0)
}

/// Lo que sube y baja la fuente, en pixeles enteros.
fn ascent_descent(shaper: &TextShaper, st: &ComputedStyle) -> (f32, f32) {
    let m = shaper.metrics(&style_of(st));
    (m.ascent.round(), m.descent.round())
}

/// Alto de linea y linea base dentro de ella.
fn line(shaper: &TextShaper, st: &ComputedStyle) -> (f32, f32) {
    let m = shaper.metrics(&style_of(st));
    let (a, d) = (m.ascent.round(), m.descent.round());
    let lh = match st.font.line_height {
        LineHeight::Normal => a + d + m.line_gap.round(),
        other => other.resolve(st.font.font_size.0, || a + d),
    };
    (lh.max(1.0), ((lh - a - d) / 2.0).floor() + a)
}

/// Como [`line`]; en un campo de texto de una linea nunca menor que la normal (HTML).
fn field_line(shaper: &TextShaper, st: &ComputedStyle, kind: Kind) -> (f32, f32) {
    let (lh, base) = line(shaper, st);
    if !matches!(kind, Kind::Text | Kind::Password) {
        return (lh, base);
    }
    let m = shaper.metrics(&style_of(st));
    let (a, d) = (m.ascent.round(), m.descent.round());
    let normal = a + d + m.line_gap.round();
    if lh >= normal { (lh, base) } else { (normal, ((normal - a - d) / 2.0).floor() + a) }
}

/// El `line-height` usado de un campo de texto, si no es el que se calculo.
pub(crate) fn raised_line_height(doc: &Document, n: NodeId, st: &ComputedStyle, shaper: &TextShaper, forms: &Forms) -> Option<f32> {
    let kind = forms.kind(n).or_else(|| Kind::of(doc, n))?;
    if st.font.line_height == LineHeight::Normal {
        return None;
    }
    let used = field_line(shaper, st, kind).0;
    (used > line(shaper, st).0).then_some(used)
}

fn measure(shaper: &TextShaper, st: &ComputedStyle, text: &str) -> f32 {
    shaper.measure(text, &style_of(st))
}

/// Tamano de una imagen que no se pudo cargar: el de su texto alternativo.
pub(crate) fn broken_size(shaper: &TextShaper, st: &ComputedStyle, alt: Option<&str>) -> NaturalSize {
    match alt.map(crate::view::alt_text) {
        None => NaturalSize::fixed(16.0, 16.0),
        Some(a) if a.is_empty() => NaturalSize::fixed(0.0, 0.0),
        Some(a) => {
            let (lh, base) = line(shaper, st);
            NaturalSize::control(measure(shaper, st, &a).ceil(), lh, Some(base))
        }
    }
}

/// Tamano natural del contenido de un control.
pub(crate) fn natural_size(doc: &Document, n: NodeId, st: &ComputedStyle, shaper: &TextShaper, forms: &Forms) -> Option<NaturalSize> {
    let e = doc.element(n)?;
    // Como Chrome, en `em`: `meter` es la mitad de ancho que `progress`.
    if e.is_html("meter") || e.is_html("progress") {
        let em = st.font.font_size.0;
        return Some(NaturalSize::control(em * if e.is_html("meter") { 5.0 } else { 10.0 }, em, None));
    }
    let kind = forms.kind(n).or_else(|| Kind::of(doc, n))?;
    let (lh, base) = field_line(shaper, st, kind);
    let num = |a: &str, d: f32| e.attr(a).and_then(|v| v.trim().parse::<u32>().ok()).filter(|v| *v > 0).map_or(d, |v| v.min(10_000) as f32);
    Some(match kind {
        Kind::Text | Kind::Password => {
            // Como Chrome: tantos caracteres de ancho medio mas lo que le saca el caracter mas
            // ancho de la fuente.
            let style = style_of(st);
            let avg = average_width(shaper, st);
            let widest = shaper.primary_face(&style).and_then(|f| shaper.db.load(f)).and_then(|f| {
                let head = f.table(rsm_text::Tag(*b"head"))?;
                let at = |o: usize| Some(f32::from(i16::from_be_bytes([*head.get(o)?, *head.get(o + 1)?])));
                Some((at(40)? - at(36)?) * style.size / f32::from(f.units_per_em().max(1)))
            });
            let extra = widest.map_or(0.0, |w| (w.round() - avg).max(0.0));
            NaturalSize { centered: true, ..NaturalSize::control(((num("size", 20.0) * avg).ceil() + extra).floor(), lh, Some(base)) }
        }
        // Como en Chrome, un area de texto se apoya en la linea por su borde de abajo.
        Kind::Area => {
            // En vertical (aun maquetada en horizontal) no hay hueco que reservar en el ancho.
            let auto = matches!(st.layout.overflow_y, Overflow::Auto | Overflow::Scroll);
            let bar = if auto && !st.text.writing_mode.is_vertical() { BAR } else { 0.0 };
            NaturalSize::control((num("cols", 20.0) * average_width(shaper, st)).ceil() + bar, num("rows", 2.0) * lh, None)
        }
        // Sin aspecto nativo no tienen tamano propio (Chrome).
        Kind::Check | Kind::Radio if st.misc.appearance == Appearance::None => NaturalSize::control(0.0, 0.0, None),
        // Con el miden 13 px de borde a borde, lleven el relleno y el borde que lleven.
        Kind::Check | Kind::Radio => {
            let q = &st.surround;
            let edge = |style: CssBorder, width: f32| if matches!(style, CssBorder::None | CssBorder::Hidden) { 0.0 } else { width };
            let top = q.padding_top.resolve(0.0) + edge(q.border_top_style, q.border_top_width.0);
            let bottom = q.padding_bottom.resolve(0.0) + edge(q.border_bottom_style, q.border_bottom_width.0);
            let left = q.padding_left.resolve(0.0) + edge(q.border_left_style, q.border_left_width.0);
            let right = q.padding_right.resolve(0.0) + edge(q.border_right_style, q.border_right_width.0);
            NaturalSize::control((13.0 - left - right).max(0.0), (13.0 - top - bottom).max(0.0), Some((11.0 - top).max(0.0)))
        }
        Kind::Range => NaturalSize::control(129.0, 16.0, None),
        Kind::Color => NaturalSize::control(44.0, 23.0, None),
        Kind::File => {
            let text = measure(shaper, st, file_button(doc, n)) + measure(shaper, st, FILE_NONE);
            NaturalSize::control(text + 22.0, lh + 6.0, Some(base + 3.0))
        }
        Kind::Select => {
            let list = forms::choices(doc, n);
            let widest = list.iter().take(2000).map(|c| measure(shaper, st, &c.label) + if c.nested { 16.0 } else { 0.0 }).fold(0.0, f32::max);
            let rows = forms::rows(doc, n);
            if rows > 1 {
                NaturalSize::control(widest.ceil() + 8.0 + 15.0, rows as f32 * (lh + 1.0), Some(base))
            } else {
                // Como Chrome, sin el interlineado de la fuente. Con aspecto nativo, ademas, 4 px
                // delante del texto, 16 para la flecha, 2 mas de alto y sin mirar `line-height`.
                let auto = st.misc.appearance != Appearance::None;
                let (a, d) = ascent_descent(shaper, st);
                let h = match st.font.line_height {
                    _ if auto => a + d + 2.0,
                    LineHeight::Normal => a + d,
                    _ => lh,
                };
                let size = NaturalSize::control(widest.ceil() + if auto { 20.0 } else { 0.0 }, h, Some(((h - a - d) / 2.0).floor() + a));
                NaturalSize { centered: true, ..size }
            }
        }
        _ => return None,
    })
}

/// Lo que mide el contenido de un control con `field-sizing: content` (Chrome): el texto que
/// ensena, o su pista si esta vacio, y al menos el cursor. Los desplegables, la opcion elegida; las
/// listas, todas sus filas.
pub(crate) fn content_size(
    doc: &Document,
    n: NodeId,
    st: &ComputedStyle,
    hint: Option<&ComputedStyle>,
    shaper: &Rc<TextShaper>,
    forms: &Forms,
) -> Option<(NaturalSize, Option<WrappedHeight>)> {
    let kind = forms.kind(n).or_else(|| Kind::of(doc, n))?;
    let fixed = || natural_size(doc, n, st, shaper, forms);
    let (lh, base) = field_line(shaper, st, kind);
    match kind {
        Kind::Text | Kind::Password | Kind::Area => {
            let area = kind == Kind::Area;
            // Al insertarlo puede medirse antes de estar anotado: vale lo que trae el documento.
            let value = if area && forms.get(n).is_none() { doc.text_content(n).replace("\r\n", "\n") } else { forms.value(doc, n) };
            let placeholder = doc.attr(n, "placeholder").filter(|h| value.is_empty() && !h.is_empty());
            let look = placeholder.and(hint).unwrap_or(st);
            let shown: String = match placeholder {
                Some(h) if area => h.replace("\r\n", "\n").replace('\r', "\n"),
                Some(h) => h.replace(['\r', '\n'], ""),
                None if kind == Kind::Password => DOT.repeat(grapheme_boundaries(&value).len().saturating_sub(1)),
                None => value,
            };
            // La pista puede tener una letra mayor que la del campo.
            let (look_line, _) = line(shaper, look);
            let height = lh.max(if placeholder.is_some() { look_line } else { 0.0 });
            let width = shown.split('\n').map(|l| measure(shaper, look, l)).fold(1.0, f32::max);
            if area {
                let (shaper, style, step) = (shaper.clone(), style_of(look), look_line);
                let wraps = st.text.text_wrap_mode == TextWrapMode::Wrap && doc.attr(n, "wrap") != Some("off");
                // Nunca menos que una linea del campo: el cursor tiene que caber.
                let lines: WrappedHeight = Rc::new(move |w| FieldText::new(&shaper, &style, step, &shown, wraps.then_some(w.max(1.0))).height().max(lh));
                let h = lines(width.ceil());
                return Some((NaturalSize::control(width.ceil(), h, None), Some(lines)));
            }
            // El numero lleva al lado sus flechas, y la busqueda su aspa.
            let extra = match doc.attr(n, "type") {
                Some(t) if t.eq_ignore_ascii_case("number") => 15.0,
                Some(t) if t.eq_ignore_ascii_case("search") => 13.0,
                _ => 0.0,
            };
            Some((NaturalSize { centered: true, ..NaturalSize::control(width + extra, height, Some(base)) }, None))
        }
        Kind::Select => {
            let list = forms::choices(doc, n);
            let mut size = fixed()?;
            let rows = forms::rows(doc, n);
            if rows > 1 {
                size.height = Some(list.len().min(2000) as f32 * (lh + 1.0));
            } else {
                let picked = forms.selected(doc, n, &list);
                let label = picked.first().and_then(|i| list.get(*i)).map_or(0.0, |c| measure(shaper, st, &c.label));
                let arrow = if st.misc.appearance != Appearance::None { 20.0 } else { 0.0 };
                size.width = Some(label.ceil() + arrow);
                if list.is_empty() {
                    size.height = Some(0.0);
                }
            }
            Some((size, None))
        }
        _ => None,
    }
}

// --- Texto de los campos ---

/// Texto de un campo ya colocado.
pub(crate) struct Field {
    pub text: Rc<FieldText>,
    /// Caja de contenido en px CSS, sin la barra.
    pub content: LRect,
    /// Lo que la barra de desplazamiento le quita al ancho.
    pub gutter: f32,
    pub scroll: (f32, f32),
    /// La pista de un campo vacio.
    hint: Option<FieldText>,
    masked: bool,
    /// Limites de grafema del valor, si se muestra enmascarado.
    stops: Vec<usize>,
    multiline: bool,
}

const DOT: &str = "\u{2022}";

impl Field {
    /// Lo que ocupa lo que se ve. La pista de un area tambien desborda; la de un campo de una
    /// linea, no.
    fn size(&self) -> (f32, f32) {
        let hint = self.hint.as_ref().filter(|_| self.multiline);
        hint.map_or((self.text.width(), self.text.height()), |h| (h.width().max(self.text.width()), h.height().max(self.text.height())))
    }

    /// Posicion del texto mostrado que corresponde a una del valor.
    fn shown(&self, at: usize) -> usize {
        if self.masked { self.stops.partition_point(|s| *s < at) * DOT.len() } else { at }
    }
    fn value(&self, shown: usize) -> usize {
        if self.masked { self.stops.get(shown / DOT.len()).or(self.stops.last()).copied().unwrap_or(0) } else { shown }
    }
    fn origin(&self) -> (f32, f32) {
        let y = if self.multiline { self.content.y } else { self.content.y + ((self.content.h - self.text.line_height) / 2.0).ceil() };
        (self.content.x - self.scroll.0, y - self.scroll.1)
    }
    /// Posicion del valor mas cercana a un punto.
    pub fn hit(&self, x: f32, y: f32) -> usize {
        let o = self.origin();
        self.value(self.text.hit(x - o.0, y - o.1))
    }
    /// Rectangulo del cursor en una posicion del valor.
    pub fn caret(&self, at: usize) -> LRect {
        let (o, c) = (self.origin(), self.text.caret(self.shown(at)));
        LRect::new(o.0 + c.0, o.1 + c.1, 1.0, self.text.line_height)
    }
    /// Posicion en la linea de encima o de debajo, a la altura `x`.
    pub fn vertical(&self, at: usize, x: f32, down: bool) -> Option<usize> {
        let l = self.text.line_of(self.shown(at));
        let to = if down { l + 1 } else { l.checked_sub(1)? };
        (to < self.text.lines.len()).then(|| self.hit(x, self.origin().1 + (to as f32 + 0.5) * self.text.line_height))
    }
    /// Extremos de la linea que contiene una posicion.
    pub fn line_range(&self, at: usize) -> Range<usize> {
        let l = self.text.lines.get(self.text.line_of(self.shown(at)));
        l.map_or(0..0, |l| self.value(l.text.start)..self.value(l.text.end))
    }
    /// Desplazamiento necesario para que el cursor quede a la vista.
    pub fn reveal(&self, at: usize) -> (f32, f32) {
        let c = self.text.caret(self.shown(at));
        let (mut x, mut y) = self.scroll;
        if self.multiline {
            // Sin `clamp`: en una caja mas baja que una linea el minimo pasa del maximo, y manda este.
            y = y.max(c.1 + self.text.line_height - self.content.h).max(0.0).min(c.1.max(0.0));
            y = y.min((self.text.height() - self.content.h).max(0.0));
        } else {
            x = x.max(c.0 + 1.0 - self.content.w).max(0.0).min(c.0.max(0.0));
            x = x.min((self.text.width() + 1.0 - self.content.w).max(0.0));
        }
        (x, y)
    }
}

/// El texto ya colocado de cada campo. Darle forma es lo caro y se pide varias veces por
/// tecla (desplazarse hasta el cursor, pintar, `scrollHeight`): se guarda, y al cambiar solo se
/// rehacen los parrafos distintos.
#[derive(Default)]
pub(crate) struct FieldTexts(HashMap<(NodeId, bool), Shaped>);

struct Shaped {
    shaper: Rc<TextShaper>,
    style: TextStyle,
    line_height: f32,
    wrap: Option<f32>,
    text: String,
    out: Rc<FieldText>,
}

/// Campos cuyo texto se guarda.
const FIELD_TEXTS: usize = 32;

impl FieldTexts {
    /// `narrow` separa el texto con barra del que no la lleva: se miden los dos para decidirla.
    fn get(&mut self, key: (NodeId, bool), shaper: &Rc<TextShaper>, style: TextStyle, line_height: f32, text: &str, wrap: Option<f32>) -> Rc<FieldText> {
        let old = self.0.remove(&key).filter(|o| Rc::ptr_eq(&o.shaper, shaper) && o.style == style && o.line_height == line_height && o.wrap == wrap);
        let out = match old {
            Some(o) if o.text == text => o.out,
            Some(o) => match Rc::try_unwrap(o.out) {
                Ok(out) => Rc::new(FieldText::update(shaper, &style, text, wrap, &o.text, out)),
                Err(_) => Rc::new(FieldText::new(shaper, &style, line_height, text, wrap)),
            },
            None => Rc::new(FieldText::new(shaper, &style, line_height, text, wrap)),
        };
        if self.0.len() >= FIELD_TEXTS {
            self.0.clear();
        }
        self.0.insert(key, Shaped { shaper: shaper.clone(), style, line_height, wrap, text: text.to_string(), out: out.clone() });
        out
    }
}

/// Lo que mide el texto de un campo, con su relleno, y cuanto esta desplazado: lo que dicen
/// `scrollWidth`, `scrollTop`... `client` es su caja de relleno. El primero es `clientWidth`,
/// que la barra estrecha.
pub(crate) fn scroll_extent(v: &View, doc: &Document, n: NodeId, client: (f32, f32)) -> Option<(f32, f32, f32, (f32, f32))> {
    let (content, st) = content_box(v, n)?;
    let f = field(v, doc, n, content, &st)?;
    let client = ((client.0 - f.gutter).max(0.0), client.1);
    let size = f.size();
    let width = size.0 + (client.0 - f.content.w);
    let height = if f.multiline { size.1 + (client.1 - f.content.h) } else { client.1 };
    // Menos de medio pixel no es desbordar: son los redondeos de medir el texto.
    let extent = |text: f32, client: f32| if text < client + 0.5 { client } else { text };
    Some((client.0, extent(width, client.0), extent(height, client.1), f.scroll))
}

/// `scrollTo` de un campo: desplaza su texto. `false` si el nodo no es un campo.
pub(crate) fn scroll_field(v: &mut View, doc: &Document, n: NodeId, to: (f32, f32)) -> bool {
    let client = v.layout.client_rect(n);
    let Some((client_width, width, height, _)) = scroll_extent(v, doc, n, (client.w, client.h)) else { return false };
    let to = (to.0.clamp(0.0, width - client_width), to.1.clamp(0.0, height - client.h));
    let moved = v.shared.forms.borrow_mut().get_mut(n).is_some_and(|c| std::mem::replace(&mut c.scroll, to) != to);
    if moved {
        v.box_scrolled(doc, n);
    }
    true
}

/// La rueda sobre un area de texto. `false` si no tiene a donde ir: es de quien la contiene.
pub(crate) fn wheel_field(v: &mut View, doc: &Document, n: NodeId, dx: f32, dy: f32) -> bool {
    let Some((content, st)) = content_box(v, n) else { return false };
    if matches!(st.layout.overflow_y, Overflow::Hidden | Overflow::Clip) {
        return false;
    }
    let Some(at) = field(v, doc, n, content, &st).map(|f| f.scroll) else { return false };
    scroll_field(v, doc, n, (at.0 + dx, at.1 + dy));
    v.shared.forms.borrow().get(n).is_some_and(|c| c.scroll != at)
}

/// La barra de un area de texto, al borde de su caja de relleno: la pista, y el tirador si
/// hay a donde ir.
pub(crate) fn field_bar(f: &Field, st: &ComputedStyle) -> Option<(LRect, Option<Bar>)> {
    if f.gutter == 0.0 {
        return None;
    }
    let pad = &st.surround;
    let (top, bottom) = (pad.padding_top.resolve(0.0).max(0.0), pad.padding_bottom.resolve(0.0).max(0.0));
    let x = f.content.right() + pad.padding_right.resolve(0.0).max(0.0);
    let track = LRect::new(x, f.content.y - top, f.gutter, f.content.h + top + bottom);
    Some((track, bar(track, true, track.h, f.text.height() + top + bottom, f.scroll.1)))
}

/// El punto cae en la barra de un area de texto.
pub(crate) fn on_field_bar(v: &View, doc: &Document, n: NodeId, x: f32, y: f32) -> bool {
    let Some((content, st)) = content_box(v, n) else { return false };
    field(v, doc, n, content, &st).and_then(|f| field_bar(&f, &st)).is_some_and(|b| b.0.contains(x, y))
}

/// Caja de contenido de un control, a partir de su caja de borde en el viewport.
pub(crate) fn content_box(v: &View, n: NodeId) -> Option<(LRect, std::rc::Rc<ComputedStyle>)> {
    let r = v.layout.bounding_client_rect(n)?;
    let st = v.styles.style(n)?;
    Some((crate::paint::content_box(&st, r), st))
}

/// Texto de un campo colocado en su caja de contenido.
pub(crate) fn field(v: &View, doc: &Document, n: NodeId, content: LRect, st: &ComputedStyle) -> Option<Field> {
    let forms = v.shared.forms.borrow();
    let c = forms.get(n).filter(|c| c.kind.is_text())?;
    let shaper = v.shared.shaper();
    let (lh, _) = field_line(&shaper, st, c.kind);
    let masked = c.kind == Kind::Password;
    let multiline = c.kind == Kind::Area;
    let value = c.edit.text();
    let stops = if masked { grapheme_boundaries(value) } else { Vec::new() };
    let shown = if masked { DOT.repeat(stops.len().saturating_sub(1)) } else { String::new() };
    let wrap = (multiline && st.text.text_wrap_mode == TextWrapMode::Wrap && doc.attr(n, "wrap") != Some("off")).then_some(content.w.max(lh));
    let text = if masked { &shown } else { value };
    let mut texts = v.shared.field_texts.borrow_mut();
    let mut content = content;
    let mut lay = |narrow: bool, width: f32| texts.get((n, narrow), &shaper, style_of(st), lh, text, wrap.map(|_| width.max(lh)));
    // La barra estrecha el texto: con `auto`, solo si a todo el ancho no cabe. Con muchas
    // lineas o muchisimo texto ya se sabe sin probar.
    let gutter = multiline
        && !v.env.no_scrollbars
        && match st.layout.overflow_y {
            Overflow::Scroll => true,
            Overflow::Auto => {
                let room = content.h + 0.5;
                let capacity = (content.h / lh.max(1.0) + 2.0) * (content.w / (st.font.font_size.0 * 0.2).max(1.0) + 1.0);
                (text.matches('\n').count() + 1) as f32 * lh > room || text.len() as f32 > capacity * 4.0 || lay(false, content.w).height() > room
            }
            _ => false,
        };
    let gutter = if gutter { BAR.min(content.w) } else { 0.0 };
    content.w -= gutter;
    let text = lay(gutter > 0.0, content.w);
    let hint = doc.attr(n, "placeholder").filter(|h| value.is_empty() && !h.is_empty()).map(|h| {
        // `::placeholder` puede dar a la pista su propia letra.
        let own = v.styles.pseudo_style(n, PseudoElement::Placeholder);
        let look = own.as_deref().unwrap_or(st);
        let step = if own.is_some() { line(&shaper, look).0 } else { lh };
        let shown = if multiline { util::truncate(h, 4096).replace("\r\n", "\n").replace('\r', "\n") } else { crate::view::alt_text(h) };
        let wrap = (multiline && look.text.text_wrap_mode == TextWrapMode::Wrap).then_some(content.w.max(lh));
        FieldText::new(&shaper, &style_of(look), step, &shown, wrap)
    });
    let mut field = Field { text, content, gutter, scroll: c.scroll, hint, masked, stops, multiline };
    // Si el texto o la caja cambiaron, lo desplazado no pasa de lo que ahora sobra.
    let size = field.size();
    field.scroll = (c.scroll.0.min((size.0 + 1.0 - content.w).max(0.0)), c.scroll.1.min((size.1 - content.h).max(0.0)));
    Some(field)
}

pub(crate) fn label(p: &mut Painter, st: &ComputedStyle, text: &str, x: f32, baseline: f32, color: Color) -> f32 {
    let shaper = p.v.shared.shaper();
    let (_, runs) = shaper.shape_paragraph(text, &style_of(st), None);
    let mut at = x;
    for r in &runs {
        draw_run(&mut p.rec, &r.font, r, at, baseline, p.s, color);
        at += r.width;
    }
    at - x
}

fn accent(st: &ComputedStyle) -> Color {
    match &st.inherited.accent_color {
        AutoColor::Color(c) => util::color(st.resolve_color(c)),
        AutoColor::Auto => ACCENT,
    }
}

/// Dibuja la caja de un control con aspecto nativo. `false` si la pinta el CSS.
pub(crate) fn paint_box(p: &mut Painter, n: NodeId, kind: Kind, st: &ComputedStyle, r: Rect) -> bool {
    if st.misc.appearance == Appearance::None {
        return false;
    }
    if !matches!(kind, Kind::Check | Kind::Radio | Kind::Range) {
        // Con los bordes de la hoja del navegador, el aspecto es el nativo: un filo fino y
        // redondeado. Si la pagina los cambia, mandan los suyos.
        let q = &st.surround;
        let native = matches!(q.border_top_style, CssBorder::Inset | CssBorder::Outset)
            && q.border_top_style == q.border_bottom_style
            && q.border_top_width.0 == 2.0
            && q.border_top_left_radius.x.is_zero()
            && st.effects.box_shadow.is_empty()
            && st.background.background_image.iter().all(|i| *i == rsm_css::values::Image::None);
        if !native {
            return false;
        }
        let radii = Radii::uniform(2.0 * p.s);
        let hover = kind.is_button() && p.v.ui.hover.contains(&n) && !forms::disabled(p.doc, n);
        let mut fill = util::color(st.resolve_color(&st.background.background_color));
        if hover {
            fill = Color::rgb(fill.r.saturating_sub(10), fill.g.saturating_sub(10), fill.b.saturating_sub(10));
        }
        p.rec.rounded_rect(r, radii, fill);
        let edge = if forms::disabled(p.doc, n) {
            EDGE.with_alpha_f(0.4)
        } else if hover {
            Color::rgb(79, 79, 79)
        } else {
            EDGE
        };
        p.rec.border(r, radii, [BorderSide { width: p.line(1.0), color: edge, style: BorderStyle::Solid }; 4]);
        return true;
    }
    let off = forms::disabled(p.doc, n);
    let dim = |c: Color| if off { c.with_alpha_f(0.4) } else { c };
    let forms = p.v.shared.forms.borrow();
    let px = p.s.max(1.0).floor();
    match kind {
        Kind::Check | Kind::Radio => {
            // Estirado por su contenedor, el dibujo sigue cuadrado y centrado.
            let side = r.w.min(r.h);
            let r = Rect::new(r.x + ((r.w - side) / 2.0).floor(), r.y + ((r.h - side) / 2.0).floor(), side, side);
            let on = forms.checked(p.doc, n);
            let round = kind == Kind::Radio;
            let radii = Radii::uniform(if round { r.w / 2.0 } else { 2.0 * p.s });
            let edge = dim(if on { accent(st) } else { EDGE });
            p.rec.rounded_rect(r, radii, if on && !round { edge } else { Color::WHITE });
            if !on || round {
                p.rec.border(r, radii, [BorderSide { width: px, color: edge, style: BorderStyle::Solid }; 4]);
            }
            if on && round {
                let d = (r.w * 0.5).round();
                let q = Rect::new(r.x + (r.w - d) / 2.0, r.y + (r.h - d) / 2.0, d, d);
                p.rec.rounded_rect(q, Radii::uniform(d / 2.0), edge);
            } else if on {
                let mut path = Path::new();
                path.move_to(r.x + r.w * 0.22, r.y + r.h * 0.52).line_to(r.x + r.w * 0.42, r.y + r.h * 0.72).line_to(r.x + r.w * 0.78, r.y + r.h * 0.28);
                p.rec.stroke_path(path, Stroke { width: (r.w * 0.15).max(1.0), ..Default::default() }, Color::WHITE);
            }
        }
        _ => {
            let (min, max) = forms::range_limits(p.doc, n);
            let k = if max > min { ((forms.range_value(p.doc, n) - min) / (max - min)) as f32 } else { 0.0 };
            let th = (r.h.min(16.0 * p.s)).round();
            let bar = Rect::new(r.x, (r.y + r.h / 2.0 - 3.0 * p.s).round(), r.w, (6.0 * p.s).round());
            let at = r.x + (r.w - th) * k;
            p.rec.rounded_rect(bar, Radii::uniform(bar.h / 2.0), dim(Color::rgb(239, 239, 239)));
            p.rec.border(bar, Radii::uniform(bar.h / 2.0), [BorderSide { width: px, color: dim(Color::rgb(178, 178, 178)), style: BorderStyle::Solid }; 4]);
            p.rec.rounded_rect(Rect::new(bar.x, bar.y, at - r.x + th / 2.0, bar.h), Radii::uniform(bar.h / 2.0), dim(accent(st)));
            p.rec.rounded_rect(Rect::new(at.round(), (r.y + (r.h - th) / 2.0).round(), th, th), Radii::uniform(th / 2.0), dim(accent(st)));
        }
    }
    true
}

fn file_button(doc: &Document, n: NodeId) -> &'static str {
    if doc.attr(n, "multiple").is_some() || doc.attr(n, "webkitdirectory").is_some() { FILES_BUTTON } else { FILE_BUTTON }
}

/// `name` sin pasar de `room`: como Chrome, se quita del medio para que se vea la extension.
fn elided(name: &str, room: f32, width: impl Fn(&str) -> f32) -> String {
    // Un nombre llega con 1024 bytes como mucho; lo que no cabe en ningun campo se corta antes de
    // medirlo varias veces.
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= 512 && width(name) <= room {
        return name.to_string();
    }
    let cut = |keep: usize| -> String {
        let tail = keep / 2;
        chars[..keep - tail].iter().chain([&'…']).chain(&chars[chars.len() - tail..]).collect()
    };
    let (mut low, mut high) = (0, chars.len().min(512));
    while low < high {
        let keep = (low + high).div_ceil(2);
        if width(&cut(keep)) <= room {
            low = keep;
        } else {
            high = keep - 1;
        }
    }
    cut(low)
}

/// Dibuja el contenido de un control en su caja de contenido.
pub(crate) fn paint_content(p: &mut Painter, n: NodeId, kind: Kind, st: &ComputedStyle, rect: LRect) {
    let doc = p.doc;
    let color = util::color(st.resolve_color(&st.text.color));
    let shaper = p.v.shared.shaper();
    let (lh, base) = line(&shaper, st);
    let mid = rect.y + ((rect.h - lh) / 2.0).floor();
    match kind {
        Kind::Text | Kind::Password | Kind::Area => paint_field(p, n, st, rect, color),
        Kind::Color => {
            let value = p.v.shared.forms.borrow().value(doc, n);
            let c = crate::svg::parse_color(&value, Color::BLACK).unwrap_or(Color::BLACK);
            let r = p.snap(rect);
            p.rec.rect(r, c);
            p.rec.border(r, Radii::default(), [BorderSide { width: 1.0, color: EDGE, style: BorderStyle::Solid }; 4]);
        }
        Kind::File => {
            let button = file_button(doc, n);
            let w = measure(&shaper, st, button) + 14.0;
            let b = p.snap(LRect::new(rect.x, rect.y, w, rect.h));
            p.rec.rounded_rect(b, Radii::uniform(2.0 * p.s), Color::rgb(239, 239, 239));
            p.rec.border(b, Radii::uniform(2.0 * p.s), [BorderSide { width: 1.0, color: EDGE, style: BorderStyle::Solid }; 4]);
            label(p, st, button, rect.x + 7.0, mid + base, Color::BLACK);
            let chosen = p.v.shared.forms.borrow().value(doc, n);
            let room = (rect.w - w - 5.0).max(0.0);
            let shown = if chosen.is_empty() { FILE_NONE.to_string() } else { elided(&chosen, room, |t| measure(&shaper, st, t)) };
            label(p, st, &shown, rect.x + w + 5.0, mid + base, color);
        }
        Kind::Select => {
            let list = forms::choices(doc, n);
            let picked = p.v.shared.forms.borrow().selected(doc, n, &list);
            let depth = p.rec.depth();
            p.rec.push_clip(p.snap(rect), Radii::default());
            if forms::rows(doc, n) > 1 {
                let top = p.v.shared.forms.borrow().get(n).map_or(0.0, |c| c.scroll.1);
                let row = lh + 1.0;
                for (i, c) in list.iter().enumerate() {
                    let y = rect.y + i as f32 * row - top;
                    if y + row < rect.y || y > rect.bottom() {
                        continue;
                    }
                    let on = picked.contains(&i);
                    if on {
                        let hl = p.snap(LRect::new(rect.x, y, rect.w - 15.0, row));
                        p.rec.rect(hl, if p.v.ui.focus == Some(n) { Color::rgb(25, 103, 210) } else { Color::rgb(200, 200, 200) });
                    }
                    let ink = if on && p.v.ui.focus == Some(n) {
                        Color::WHITE
                    } else if c.disabled && !c.header {
                        EDGE
                    } else {
                        color
                    };
                    label(p, st, &c.label, rect.x + if c.nested { 18.0 } else { 2.0 }, y + base, ink);
                }
                let total = list.len() as f32 * row;
                let track = LRect::new(rect.right() - 15.0, rect.y, 15.0, rect.h);
                paint_bar(p, track, true, rect.h, total, top);
            } else {
                let text = picked.first().and_then(|i| list.get(*i)).map_or("", |c| c.label.as_str());
                let auto = st.misc.appearance != Appearance::None;
                let (up, down) = ascent_descent(&shaper, st);
                let baseline = rect.y + ((rect.h - up - down) / 2.0).ceil() + up;
                label(p, st, text, rect.x + if auto { 4.0 } else { 0.0 }, baseline, color);
                if auto {
                    let (cx, cy) = ((rect.right() - 9.0) * p.s, (rect.y + rect.h / 2.0) * p.s);
                    let a = 4.0 * p.s;
                    let mut path = Path::new();
                    path.move_to(cx - a, cy - a / 2.0).line_to(cx + a, cy - a / 2.0).line_to(cx, cy + a / 2.0).close();
                    p.rec.fill_path(path, FillRule::NonZero, color);
                }
            }
            p.rec.pop_to(depth);
        }
        _ => {}
    }
}

fn paint_field(p: &mut Painter, n: NodeId, st: &ComputedStyle, rect: LRect, color: Color) {
    let Some(f) = field(p.v, p.doc, n, rect, st) else { return };
    let (sel, caret, pre) = {
        let forms = p.v.shared.forms.borrow();
        let Some(c) = forms.get(n) else { return };
        (c.edit.selection(), c.edit.caret, c.edit.preedit())
    };
    let focused = p.v.ui.focus == Some(n);
    let depth = p.rec.depth();
    p.rec.push_clip(p.snap(rect), Radii::default());
    let o = f.origin();
    if let Some(hint) = &f.hint {
        let own = p.v.styles.pseudo_style(n, PseudoElement::Placeholder);
        let c = own.as_ref().map_or(Color::rgb(117, 117, 117), |s| util::color(s.resolve_color(&s.text.color)).with_alpha_f(s.effects.opacity.0));
        draw_lines(p, hint, o, c, rect);
    }
    if focused && !sel.is_empty() {
        for (x, y, w) in f.text.spans(&(f.shown(sel.start)..f.shown(sel.end))) {
            let r = p.snap(LRect::new(o.0 + x, o.1 + y, w, f.text.line_height));
            p.rec.rect(r, selection_color(p.v.ui.window_focus));
        }
    }
    draw_lines(p, &f.text, o, color, rect);
    if let Some(r) = pre {
        for (x, y, w) in f.text.spans(&(f.shown(r.start)..f.shown(r.end))) {
            let q = p.snap(LRect::new(o.0 + x, o.1 + y + f.text.baseline + 2.0, w, 1.0));
            p.rec.rect(Rect::new(q.x, q.y, q.w, p.line(1.0)), color);
        }
    }
    if focused && p.v.ui.caret_on && p.v.ui.window_focus && sel.is_empty() && p.doc.attr(n, "readonly").is_none() {
        let c = p.scaled(f.caret(caret));
        let ink = match &st.inherited.caret_color {
            AutoColor::Color(c) => util::color(st.resolve_color(c)),
            AutoColor::Auto => color,
        };
        p.rec.rect(Rect::new(c.x.round(), c.y.round(), p.line(1.0), c.h.round()), ink);
    }
    p.rec.pop_to(depth);
    if let Some((track, thumb)) = field_bar(&f, st) {
        let t = p.snap(track);
        p.rec.rect(t, TRACK);
        if let Some(b) = thumb {
            paint_thumb(p, b.thumb, true);
        }
    }
}

fn draw_lines(p: &mut Painter, t: &FieldText, o: (f32, f32), color: Color, clip: LRect) {
    for (i, l) in t.lines.iter().enumerate() {
        let y = o.1 + i as f32 * t.line_height;
        if y > clip.bottom() || y + t.line_height < clip.y {
            continue;
        }
        for (x, run) in &l.runs {
            draw_run(&mut p.rec, &run.font, run, o.0 + x, y + t.baseline, p.s, color);
        }
    }
}

/// Imagen que no se pudo cargar: su texto alternativo.
pub(crate) fn paint_broken(p: &mut Painter, rect: LRect, st: &ComputedStyle, alt: Option<&str>) {
    let color = util::color(st.resolve_color(&st.text.color));
    match alt.map(crate::view::alt_text) {
        None => {
            let r = p.snap(rect);
            p.rec.border(r, Radii::default(), [BorderSide { width: 1.0, color: Color::rgb(192, 192, 192), style: BorderStyle::Solid }; 4]);
        }
        Some(a) => {
            let shaper = p.v.shared.shaper();
            let (_, base) = line(&shaper, st);
            let depth = p.rec.depth();
            p.rec.push_clip(p.snap(rect), Radii::default());
            label(p, st, &a, rect.x, rect.y + base, color);
            p.rec.pop_to(depth);
        }
    }
}

pub(crate) fn paint_meter(p: &mut Painter, n: NodeId, rect: LRect, st: &ComputedStyle) {
    let num = |a: &str| p.doc.attr(n, a).and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| v.is_finite());
    let progress = p.doc.element(n).is_some_and(|e| e.is_html("progress"));
    let (min, max) = if progress { (0.0, num("max").filter(|m| *m > 0.0).unwrap_or(1.0)) } else { (num("min").unwrap_or(0.0), num("max").unwrap_or(1.0)) };
    let k = num("value").map(|v| ((v - min) / (max - min).max(1e-6)).clamp(0.0, 1.0));
    let r = p.snap(rect);
    let radii = Radii::uniform(r.h / 2.0);
    p.rec.rounded_rect(r, radii, Color::rgb(239, 239, 239));
    let fill = if progress { accent(st) } else { Color::rgb(16, 124, 16) };
    // Sin valor, una barra de progreso esta indeterminada: se muestra a medias.
    let k = k.unwrap_or(if progress { 0.3 } else { 0.0 });
    p.rec.push_clip(r, radii);
    p.rec.rect(Rect::new(r.x, r.y, (r.w * k).round(), r.h), fill);
    p.rec.pop();
    p.rec.border(r, radii, [BorderSide { width: 1.0, color: EDGE, style: BorderStyle::Solid }; 4]);
}

// --- Barras de desplazamiento ---

#[derive(Clone, Copy, Debug)]
pub(crate) struct Bar {
    pub track: LRect,
    pub thumb: LRect,
    /// Desplazamiento por cada px que recorre el tirador.
    pub ratio: f32,
}

fn bar(track: LRect, vertical: bool, visible: f32, total: f32, at: f32) -> Option<Bar> {
    let len = if vertical { track.h } else { track.w };
    let range = total - visible;
    if range <= 0.5 || len <= 0.0 {
        return None;
    }
    let size = (len * visible / total).clamp(16.0f32.min(len), len);
    let travel = (len - size).max(0.0);
    let pos = travel * (at / range).clamp(0.0, 1.0);
    let thumb = if vertical { LRect::new(track.x, track.y + pos, track.w, size) } else { LRect::new(track.x + pos, track.y, size, track.h) };
    Some(Bar { track, thumb, ratio: if travel > 0.0 { range / travel } else { 0.0 } })
}

/// Barras de un elemento con desplazamiento: (vertical, horizontal). `rect` es su caja de
/// relleno con las barras incluidas.
pub(crate) fn bars(v: &View, n: NodeId, rect: LRect) -> (Option<Bar>, Option<Bar>) {
    let client = v.layout.client_rect(n);
    let (gv, gh) = ((rect.w - client.w).max(0.0), (rect.h - client.h).max(0.0));
    let m = v.layout.scroll_metrics(n);
    let vertical = (gv > 0.5).then(|| bar(LRect::new(rect.right() - gv, rect.y, gv, rect.h - gh), true, client.h, m.height, m.top)).flatten();
    let horizontal = (gh > 0.5).then(|| bar(LRect::new(rect.x, rect.bottom() - gh, rect.w - gv, gh), false, client.w, m.width, m.left - m.min_left)).flatten();
    (vertical, horizontal)
}

fn paint_bar(p: &mut Painter, track: LRect, vertical: bool, visible: f32, total: f32, at: f32) {
    let t = p.snap(track);
    p.rec.rect(t, TRACK);
    if let Some(b) = bar(track, vertical, visible, total, at) {
        paint_thumb(p, b.thumb, vertical);
    }
}

fn paint_thumb(p: &mut Painter, thumb: LRect, vertical: bool) {
    // Su tamano no cambia al avanzar: se redondea aparte de la posicion.
    let at = p.snap(thumb);
    let r = Rect::new(at.x, at.y, (thumb.w * p.s).round(), (thumb.h * p.s).round());
    let pad = (2.0 * p.s).round();
    let r = if vertical { Rect::new(r.x + pad, r.y, r.w - 2.0 * pad, r.h) } else { Rect::new(r.x, r.y + pad, r.w, r.h - 2.0 * pad) };
    p.rec.rounded_rect(r, Radii::uniform(r.w.min(r.h) / 2.0), THUMB);
}

pub(crate) fn paint_scrollbars(p: &mut Painter, n: NodeId, rect: LRect, _st: &ComputedStyle) {
    let client = p.v.layout.client_rect(n);
    let (gv, gh) = ((rect.w - client.w).max(0.0), (rect.h - client.h).max(0.0));
    let m = p.v.layout.scroll_metrics(n);
    // Las barras del documento no se mueven con el, y su pulgar avanza en proporcion.
    let root = p.doc.document_element() == Some(n);
    if root {
        p.rec.push_space(Space::Fixed);
    }
    let mut one = |track: LRect, vertical: bool, (visible, total, at, range): (f32, f32, f32, f32)| {
        let Some(b) = bar(track, vertical, visible, total, at).filter(|_| root && range > 0.0) else {
            return paint_bar(p, track, vertical, visible, total, at);
        };
        let t = p.snap(track);
        p.rec.rect(t, TRACK);
        // Recorrido del pulgar por px CSS desplazado.
        let start = |at: f32| bar(track, vertical, visible, total, at).map_or(0.0, |b| if vertical { b.thumb.y } else { b.thumb.x });
        let k = (start(range) - start(0.0)) / range;
        p.rec.push_space(Space::Thumb(vertical, (if vertical { b.thumb.y } else { b.thumb.x }) * p.s, k));
        paint_thumb(p, b.thumb, vertical);
        p.rec.pop();
    };
    if gv > 0.5 {
        one(LRect::new(rect.right() - gv, rect.y, gv, rect.h - gh), true, (client.h, m.height, m.top, m.max_top));
    }
    if gh > 0.5 {
        one(LRect::new(rect.x, rect.bottom() - gh, rect.w - gv, gh), false, (client.w, m.width, m.left - m.min_left, m.max_left - m.min_left));
    }
    if gv > 0.5 && gh > 0.5 {
        let corner = p.snap(LRect::new(rect.right() - gv, rect.bottom() - gh, gv, gh));
        p.rec.rect(corner, TRACK);
    }
    if root {
        p.rec.pop();
    }
}

// --- Lo que flota sobre la pagina ---

/// Geometria de una lista desplegada: caja, alto de fila y opciones.
pub(crate) fn popup_layout(v: &View, doc: &Document, popup: &Popup) -> Option<(LRect, f32, Vec<Choice>)> {
    let r = v.layout.bounding_client_rect(popup.node)?;
    let st = v.styles.style(popup.node)?;
    let shaper = v.shared.shaper();
    let list = forms::choices(doc, popup.node);
    let row = line(&shaper, &st).0 + 4.0;
    let rows = list.len().clamp(1, POPUP_ROWS);
    let widest = list.iter().take(2000).map(|c| measure(&shaper, &st, &c.label) + if c.nested { 16.0 } else { 0.0 }).fold(0.0, f32::max);
    let (vw, vh) = v.env.css_size();
    let w = r.w.max(widest + 24.0).min(vw);
    let h = rows as f32 * row + 2.0;
    let y = if r.bottom() + h <= vh || r.y < h { r.bottom() } else { r.y - h };
    Some((LRect::new(r.x.min(vw - w).max(0.0), y, w, h), row, list))
}

/// Lista desplegada y aviso de validacion, encima de todo.
/// El cursor de un editable: encima de todo, recortado por los contenedores que lo recortan.
fn paint_edit_caret(p: &mut Painter) {
    let (v, doc) = (p.v, p.doc);
    let Some(s) = v.selection.filter(|s| s.is_empty() && v.ui.edit_host.is_some() && v.ui.caret_on && v.ui.window_focus) else { return };
    if !s.focus.valid(doc) {
        return;
    }
    let Some(c) = rsm_editing::caret::caret_rect(doc, &v.layout, s.focus) else { return };
    let element = if doc.element(s.focus.node).is_some() { Some(s.focus.node) } else { doc.get(s.focus.node).and_then(|n| n.parent()) };
    let Some(element) = element else { return };
    let Some(st) = v.styles.style(element) else { return };
    let mut fixed = false;
    for a in std::iter::successors(Some(element), |a| doc.flat_parent(*a)).take(256) {
        let Some(s) = v.styles.style(a) else { continue };
        fixed |= s.layout.position == rsm_css::values::Position::Fixed;
        let clips = s.layout.overflow_x != rsm_css::values::Overflow::Visible && doc.document_element() != Some(a);
        if clips
            && doc.element(a).is_some_and(|e| !e.is_html("body"))
            && v.layout.bounding_client_rect(a).is_some_and(|b| c.y + c.h <= b.y || c.y >= b.bottom() || c.x < b.x || c.x > b.right())
        {
            return;
        }
    }
    let ink = match &st.inherited.caret_color {
        AutoColor::Color(k) => util::color(st.resolve_color(k)),
        AutoColor::Auto => util::color(st.resolve_color(&rsm_css::Color::Current)),
    };
    if fixed {
        p.rec.push_space(Space::Fixed);
    }
    let c = p.scaled(c);
    p.rec.rect(Rect::new(c.x.round(), c.y.round(), p.line(1.0), c.h.round()), ink);
    if fixed {
        p.rec.pop();
    }
}

pub(crate) fn paint_overlays(p: &mut Painter) {
    paint_edit_caret(p);
    let (v, doc) = (p.v, p.doc);
    if let Some(popup) = &v.popup
        && let Some((r, row, list)) = popup_layout(v, doc, popup)
        && let Some(st) = v.styles.style(popup.node)
    {
        let shaper = v.shared.shaper();
        let base = line(&shaper, &st).1;
        let picked = v.shared.forms.borrow().selected(doc, popup.node, &list);
        let q = p.snap(r);
        p.rec.shadow(q, Radii::default(), Point::new(0.0, 2.0 * p.s), 8.0 * p.s, 0.0, Color::rgba(0, 0, 0, 70), false);
        p.rec.rect(q, Color::WHITE);
        p.rec.border(q, Radii::default(), [BorderSide { width: 1.0, color: EDGE, style: BorderStyle::Solid }; 4]);
        p.rec.push_clip(q.inflate(-1.0, -1.0), Radii::default());
        for (i, c) in list.iter().enumerate().skip(popup.top).take(POPUP_ROWS) {
            let y = r.y + 1.0 + (i - popup.top) as f32 * row;
            let on = popup.hover.map_or(picked.contains(&i), |h| h == i) && !c.disabled;
            if on {
                let hl = p.snap(LRect::new(r.x + 1.0, y, r.w - 2.0, row));
                p.rec.rect(hl, Color::rgb(25, 103, 210));
            }
            let ink = if on {
                Color::WHITE
            } else if c.disabled && !c.header {
                EDGE
            } else {
                Color::BLACK
            };
            label(p, &st, &c.label, r.x + if c.nested { 20.0 } else { 5.0 }, y + 2.0 + base, ink);
        }
        p.rec.pop();
        if list.len() > POPUP_ROWS {
            let track = LRect::new(r.right() - 11.0, r.y + 1.0, 10.0, r.h - 2.0);
            paint_bar(p, track, true, POPUP_ROWS as f32, list.len() as f32, popup.top as f32);
        }
    }
    if let Some((n, text)) = &v.bubble
        && let Some(r) = v.layout.bounding_client_rect(*n)
        && let Some(st) = doc.document_element().and_then(|e| v.styles.style(e))
    {
        let mut st = (*st).clone();
        st.set(rsm_css::PropertyValue::font_size(rsm_css::values::Length(13.0)));
        let shaper = v.shared.shaper();
        let (lh, base) = line(&shaper, &st);
        let w = measure(&shaper, &st, text) + 20.0;
        let (vw, _) = v.env.css_size();
        let b = LRect::new(r.x.min(vw - w).max(0.0), r.bottom() + 4.0, w, lh + 14.0);
        let q = p.snap(b);
        let radii = Radii::uniform(4.0 * p.s);
        p.rec.shadow(q, radii, Point::new(0.0, 2.0 * p.s), 8.0 * p.s, 0.0, Color::rgba(0, 0, 0, 70), false);
        p.rec.rounded_rect(q, radii, Color::WHITE);
        p.rec.border(q, radii, [BorderSide { width: 1.0, color: Color::rgb(190, 190, 190), style: BorderStyle::Solid }; 4]);
        label(p, &st, text, b.x + 10.0, b.y + 7.0 + base, Color::rgb(32, 33, 36));
    }
}

/// Fila de una lista desplegada bajo un punto.
pub(crate) fn popup_row(v: &View, doc: &Document, popup: &Popup, x: f32, y: f32) -> Option<Option<usize>> {
    let (r, row, list) = popup_layout(v, doc, popup)?;
    if !r.contains(x, y) {
        return None;
    }
    let i = popup.top + ((y - r.y - 1.0) / row).floor().max(0.0) as usize;
    Some((i < list.len() && !list[i].disabled).then_some(i))
}

pub(crate) const POPUP_PAGE: usize = POPUP_ROWS;
