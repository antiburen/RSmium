//! SVG basico: formas, trazados, grupos, `use`, gradientes, recortes y texto simple, traducido
//! a ordenes de dibujo. Sirve para `<svg>` en el documento y para SVG cargado como imagen.
//!
//! Las propiedades de SVG (`fill`, `stroke`, `cx`...) son propiedades CSS de `rsm-css`; los
//! atributos de presentacion entran en la cascada con especificidad cero.
//!
//! No soportado: filtros, mascaras, patrones, marcadores, `<image>`, `<foreignObject>`,
//! `textPath` y animaciones.

mod geometry;
pub(crate) mod hit;
mod path;
mod props;
pub(crate) mod sprites;

pub(crate) use geometry::geometry;
pub(crate) use props::parse_color;
use props::parse_color_in;

use crate::limits::{MAX_SVG_BYTES, MAX_SVG_ITEMS};
use crate::util;
use crate::view::Shared;
use path::{Numbers, parse_path, parse_transform, transformed};
use props::{inline_value, length, opacity, reference_id};
use rsm_css::values::{Display, DominantBaseline, PathData, PointerEvents, TransformBox, Visibility};
use rsm_css::{ComputedStyle, Device, ElementState, LonghandId, NoState, Origin, ParseOptions, PropertyId, PropertyValue, StyleEngine, StyleSheet};
use rsm_dom::{Document, Namespace, NodeId};
use rsm_gfx::list::{GradientKind, Spread};
use rsm_gfx::{BlendMode, Builder, Color, DisplayList, FillRule, Gradient, LineCap, LineJoin, Paint, Path, Point, Radii, Rect, Stroke, Transform};
use rsm_text::{FamilyName, TextShaper, TextStyle};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// Anidamiento maximo, contando las referencias de `use`.
const MAX_DEPTH: usize = 48;
/// Elementos sin caja a los que se calcula estilo para que un `use` los muestre.
const MAX_HIDDEN: usize = 4096;
/// Con mas `<use>` apuntados que estos, se vuelven a buscar en el documento.
pub(crate) const MAX_TRACKED_USES: usize = 65_536;

/// Estilos de elementos sin caja (dentro de `<symbol>`, `<defs>` o un `<svg>` oculto) que un
/// `<use>` muestra: los demas navegadores aplican las hojas a la copia.
pub(crate) type Hidden = HashMap<NodeId, Rc<ComputedStyle>>;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(crate) struct SvgSize {
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub ratio: Option<f32>,
}

impl SvgSize {
    /// Medidas con las que se dibuja: las suyas o las que se deducen de la proporcion.
    pub fn concrete(&self) -> (f32, f32) {
        match (self.width, self.height, self.ratio) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some(r)) => (w, w / r),
            (None, Some(h), Some(r)) => (h * r, h),
            (None, None, Some(r)) if r >= 2.0 => (300.0, 300.0 / r),
            (None, None, Some(r)) => (150.0 * r, 150.0),
            (w, h, _) => (w.unwrap_or(300.0), h.unwrap_or(150.0)),
        }
    }
}

fn view_box(doc: &Document, n: NodeId) -> Option<Rect> {
    let mut v = Numbers::new(doc.attr(n, "viewBox")?);
    let r = Rect::new(v.number()?, v.number()?, v.number()?, v.number()?);
    (r.w > 0.0 && r.h > 0.0).then_some(r)
}

/// Tamano natural de un elemento `<svg>`.
pub(crate) fn natural_size(doc: &Document, n: NodeId) -> SvgSize {
    let dim = |a: &str| doc.attr(n, a).filter(|v| !v.trim_end().ends_with('%')).and_then(|v| length(v, 0.0, 16.0)).filter(|v| *v > 0.0);
    let (width, height) = (dim("width"), dim("height"));
    let own = match (width, height) {
        (Some(w), Some(h)) => Some(w / h),
        _ => None,
    };
    SvgSize { width, height, ratio: own.or_else(|| view_box(doc, n).map(|v| v.w / v.h)) }
}

/// Transformacion del `viewBox` a un hueco de `w` x `h` segun `preserveAspectRatio`.
fn fit(vb: Rect, w: f32, h: f32, par: Option<&str>) -> Transform {
    let par = par.unwrap_or("xMidYMid meet");
    let (mut sx, mut sy) = (w / vb.w, h / vb.h);
    let align = par.split_ascii_whitespace().find(|t| *t != "defer").unwrap_or("xMidYMid");
    if align == "none" {
        return Transform::scale(sx, sy).pre(&Transform::translate(-vb.x, -vb.y));
    }
    let s = if par.contains("slice") { sx.max(sy) } else { sx.min(sy) };
    (sx, sy) = (s, s);
    let pos = |free: f32, min: &str, max: &str| {
        if align.contains(min) {
            0.0
        } else if align.contains(max) {
            free
        } else {
            free / 2.0
        }
    };
    let dx = pos(w - vb.w * sx, "xMin", "xMax");
    let dy = pos(h - vb.h * sy, "YMin", "YMax");
    Transform::translate(dx, dy).pre(&Transform::scale(sx, sy)).pre(&Transform::translate(-vb.x, -vb.y))
}

/// Pintura de relleno o trazo.
#[derive(Clone, Debug)]
enum Ink {
    None,
    Color(Color),
    /// Referencia a un gradiente, con su alternativa.
    Ref(Rc<str>, Option<Color>),
}

fn parse_ink(s: &str, current: Color, dark: bool) -> Option<Ink> {
    let s = util::trim(s);
    if s == "none" {
        return Some(Ink::None);
    }
    // No pinta nada, pero cuenta como pintura para la punteria (`pointer-events`).
    if s == "transparent" {
        return Some(Ink::Color(Color::TRANSPARENT));
    }
    if let Some(id) = reference_id(s) {
        let rest = s.split_once(')').map_or("", |p| p.1);
        return Some(Ink::Ref(id, parse_color_in(rest, current, dark)));
    }
    parse_color_in(s, current, dark).map(Ink::Color)
}

/// Propiedades heredadas.
#[derive(Clone, Debug)]
struct State {
    color: Color,
    fill: Ink,
    fill_opacity: f32,
    even_odd: bool,
    clip_even_odd: bool,
    stroke: Ink,
    stroke_opacity: f32,
    width: f32,
    cap: LineCap,
    join: LineJoin,
    miter: f32,
    dashes: Rc<[f32]>,
    dash_offset: f32,
    visible: bool,
    font_size: f32,
    weight: f32,
    italic: bool,
    families: Rc<[FamilyName]>,
    /// 0 inicio, 1 centro, 2 final.
    anchor: u8,
    /// Esquema de color oscuro, para `light-dark()`.
    dark: bool,
    /// `pointer-events`, para la punteria.
    pointer: PointerEvents,
    /// Relleno y trazo del `<use>` en curso, para `context-fill` y `context-stroke`.
    context: Option<Rc<(Ink, Ink)>>,
    /// `paint-order` pone el trazo debajo del relleno.
    stroke_first: bool,
    baseline: DominantBaseline,
}

impl State {
    fn new(color: Color) -> Self {
        Self {
            color,
            fill: Ink::Color(Color::BLACK),
            fill_opacity: 1.0,
            even_odd: false,
            clip_even_odd: false,
            stroke: Ink::None,
            stroke_opacity: 1.0,
            width: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter: 4.0,
            dashes: Rc::new([]),
            dash_offset: 0.0,
            visible: true,
            font_size: 16.0,
            weight: 400.0,
            italic: false,
            families: Rc::new([FamilyName::Serif]),
            anchor: 0,
            dark: false,
            pointer: PointerEvents::Auto,
            context: None,
            stroke_first: false,
            baseline: DominantBaseline::Auto,
        }
    }
}

struct Renderer<'a> {
    doc: &'a Document,
    styles: Option<&'a StyleEngine>,
    hidden: Option<&'a Hidden>,
    shaper: &'a TextShaper,
    out: Builder,
    items: usize,
    ids: Ids<'a>,
    /// Tamano del viewport mas cercano, para los porcentajes.
    view: (f32, f32),
    /// Pagina a la que pedir los archivos que se citen. `None` dentro de un archivo.
    shared: Option<&'a Shared>,
}

/// Dibuja el elemento `<svg>` `node` en una caja de `w` x `h` px con el origen en (0, 0).
pub(crate) fn render(
    doc: &Document,
    styles: Option<(&StyleEngine, &Hidden)>,
    shaper: &TextShaper,
    node: NodeId,
    w: f32,
    h: f32,
    shared: Option<&Shared>,
) -> DisplayList {
    let (styles, hidden) = (styles.map(|s| s.0), styles.map(|s| s.1));
    // Las referencias pueden salir del propio SVG: los iconos se definen a menudo en otro.
    let refers = doc.descendants(node).any(|n| doc.element(n).is_some_and(|e| e.name == *"use" || e.attributes.iter().any(|a| a.value.contains("url("))));
    let ids = if refers { Ids::Doc(doc) } else { Ids::None };
    let color = styles.and_then(|s| s.style(node)).map_or(Color::BLACK, |s| util::color(s.resolve_color(&s.text.color)));
    let mut r = Renderer { doc, styles, hidden, shaper, out: Builder::new(), items: 0, ids, view: (w, h), shared };
    // El `<svg>` exterior hereda tambien de lo que lo rodea en la pagina.
    let st = r.state_from(node, &State::new(color), true);
    r.viewport(node, &st, w, h, 0);
    r.out.finish()
}

/// SVG suelto ya analizado y convertido.
pub(crate) struct Standalone {
    pub size: SvgSize,
    pub list: DisplayList,
}

/// Analiza un archivo SVG y localiza su raiz.
fn document(bytes: &[u8]) -> Option<(Document, NodeId)> {
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(MAX_SVG_BYTES)]);
    let opts = rsm_html::ParserOptions { scripting: false, ..Default::default() };
    let doc = rsm_html::parse_document(&text, opts);
    let root = doc.descendants(doc.root()).find(|n| doc.element(*n).is_some_and(|e| e.namespace == Namespace::Svg && e.name == *"svg"))?;
    Some((doc, root))
}

/// Estilos de los `<style>` de un archivo SVG, si tiene, con los de lo que no tiene caja.
fn stylesheet(doc: &Document, root: NodeId) -> Option<(StyleEngine, Hidden)> {
    let css: Vec<String> = doc
        .descendants(root)
        .filter(|n| doc.element(*n).is_some_and(|e| e.name == *"style"))
        .map(|n| doc.text_content(n))
        .filter(|s| !s.trim().is_empty())
        .collect();
    (!css.is_empty()).then(|| {
        let mut e = StyleEngine::new(Device { scripting: false, ..Device::default() });
        for c in &css {
            e.add_sheet(Rc::new(StyleSheet::parse(c, ParseOptions::default())), Origin::Author);
        }
        e.restyle(doc, &NoState);
        let mut hidden = Hidden::new();
        hidden_styles(doc, &mut e, &NoState, [root], &mut hidden);
        (e, hidden)
    })
}

/// Calcula en `out` el estilo de los elementos sin caja de los subarboles `roots`.
pub(crate) fn hidden_styles(doc: &Document, styles: &mut StyleEngine, state: &dyn ElementState, roots: impl IntoIterator<Item = NodeId>, out: &mut Hidden) {
    for root in roots {
        for n in doc.descendants(root) {
            if out.len() >= MAX_HIDDEN {
                return;
            }
            if doc.element(n).is_some_and(|e| e.namespace == Namespace::Svg)
                && styles.style(n).is_none()
                && !out.contains_key(&n)
                && let Some(st) = styles.computed_style(doc, state, n, None)
            {
                out.insert(n, st);
            }
        }
    }
}

/// Lo que muestran los `<use>` del documento que apuntan a algo sin caja. `uses` son los `<use>`
/// del documento que lleva la vista (los que salieron se descartan aqui); `None` si no se sabe y
/// hay que buscarlos. Antes se recorria el documento entero tras cada cambio del DOM.
pub(crate) fn page_hidden_styles(doc: &Document, styles: &mut StyleEngine, state: &dyn ElementState, uses: &mut Option<Vec<NodeId>>, out: &mut Hidden) {
    out.clear();
    let list = uses.get_or_insert_with(|| doc.descendants(doc.root()).filter(|n| is_use(doc, *n)).collect());
    list.retain(|n| is_use(doc, *n) && doc.is_connected(*n));
    // Uno que se movio se aviso dos veces.
    list.sort_unstable();
    list.dedup();
    if list.is_empty() {
        return;
    }
    // Un elemento HTML con el mismo id va antes en el indice: el SVG, si lo hay, esta mas
    // adelante. Se buscan todos esos en un solo recorrido, no uno por `<use>`.
    let mut targets: Vec<NodeId> = Vec::new();
    let mut shadowed: HashSet<&str> = HashSet::new();
    for n in list.iter() {
        let href = doc.element(*n).and_then(|e| e.attributes.iter().find(|a| a.name == *"href"));
        let Some(id) = href.and_then(|a| a.value.trim().strip_prefix('#')) else { continue };
        match doc.element_by_id(id) {
            Some(t) if is_svg(doc, t) => targets.push(t),
            Some(_) => _ = shadowed.insert(id),
            None => {}
        }
    }
    if !shadowed.is_empty() {
        targets.extend(doc.descendants(doc.root()).filter(|n| is_svg(doc, *n) && doc.element(*n).and_then(|e| e.id()).is_some_and(|id| shadowed.remove(id))));
    }
    targets.retain(|t| styles.style(*t).is_none());
    targets.sort_unstable();
    targets.dedup();
    hidden_styles(doc, styles, state, targets, out);
}

fn is_svg(doc: &Document, n: NodeId) -> bool {
    doc.element(n).is_some_and(|e| e.namespace == Namespace::Svg)
}

/// Un `<use>` de SVG.
pub(crate) fn is_use(doc: &Document, n: NodeId) -> bool {
    doc.element(n).is_some_and(|e| e.namespace == Namespace::Svg && e.name == *"use")
}

/// Analiza y convierte un archivo SVG.
pub(crate) fn load(bytes: &[u8], shaper: &TextShaper) -> Option<Standalone> {
    let (doc, root) = document(bytes)?;
    let size = natural_size(&doc, root);
    let engine = stylesheet(&doc, root);
    let (w, h) = size.concrete();
    let list = render(&doc, engine.as_ref().map(|e| (&e.0, &e.1)), shaper, root, w, h, None);
    Some(Standalone { size, list })
}

/// Elementos SVG del documento por su `id`: el primero en orden de documento.
pub(crate) enum Ids<'a> {
    None,
    /// Se buscan en el indice de ids del documento cuando hacen falta. Antes se recorria el
    /// documento entero por cada `<svg>` que se pintaba con referencias: en YouTube, decenas de
    /// iconos con `<use>` en un documento de miles de nodos, en cada fotograma.
    Doc(&'a Document),
}

impl Ids<'_> {
    pub(crate) fn get(&self, id: &str) -> Option<NodeId> {
        let Ids::Doc(doc) = self else { return None };
        let svg = |n: NodeId| doc.element(n).is_some_and(|e| e.namespace == Namespace::Svg);
        match doc.element_by_id(id) {
            Some(n) if svg(n) => Some(n),
            // Un elemento HTML con el mismo id va antes: el SVG, si lo hay, esta mas adelante.
            Some(_) => doc.descendants(doc.root()).find(|n| svg(*n) && doc.element(*n).and_then(|e| e.id()) == Some(id)),
            None => None,
        }
    }
}

impl<'a> Renderer<'a> {
    fn computed(&self, n: NodeId) -> Option<Rc<ComputedStyle>> {
        self.styles?.style(n).or_else(|| self.hidden?.get(&n).cloned())
    }

    /// Valor propio de una propiedad: el que la cascada le dio al elemento (hojas, atributo
    /// `style` y atributos de presentacion) o, si no, el atributo.
    fn prop(&self, n: NodeId, name: &str) -> Option<String> {
        self.prop_in(n, name, false)
    }

    /// Como [`Self::prop`]; con `inherited`, las de SVG valen aunque sean heredadas.
    fn prop_in(&self, n: NodeId, name: &str, inherited: bool) -> Option<String> {
        let e = self.doc.element(n)?;
        if let Some(PropertyId::Longhand(id)) = PropertyId::parse(name)
            && ComputedStyle::svg_bit(id) != 0
            && let Some(st) = self.computed(n)
            && (st.declares(id) || inherited && id.is_inherited())
        {
            return Some(st.get(id).to_css());
        }
        if let Some(s) = e.attr("style")
            && s.contains(name)
            && let Some(v) = inline_value(s, name)
        {
            return Some(v);
        }
        e.attr(name).map(str::to_string)
    }

    fn state(&self, n: NodeId, up: &State) -> State {
        self.state_from(n, up, false)
    }

    fn state_from(&self, n: NodeId, up: &State, inherited: bool) -> State {
        let mut s = up.clone();
        let computed = self.styles.and_then(|e| e.style(n));
        let get = |name: &str| self.prop_in(n, name, inherited).filter(|v| v.trim() != "inherit");
        if let Some(st) = &computed {
            // Dentro de un `<use>`, un `color` que solo se hereda del padre del original no vale:
            // se hereda del `<use>`.
            let copied =
                s.context.is_some() && self.doc.get(n).and_then(|x| x.parent()).and_then(|p| self.computed(p)).is_some_and(|p| p.text.color == st.text.color);
            if !copied {
                s.color = util::color(st.resolve_color(&st.text.color));
            }
            s.dark = st.inherited.color_scheme.use_dark(self.styles.is_some_and(|e| e.device().prefers_dark));
            s.visible = st.inherited.visibility == Visibility::Visible;
            s.pointer = st.inherited.pointer_events;
            s.font_size = st.font.font_size.0;
            let t = rsm_layout::text_style(&st.font, None);
            s.weight = t.query.weight;
            s.italic = t.query.style != rsm_text::FontStyle::Normal;
            s.families = t.families.into();
        }
        if let Some(c) = get("color").and_then(|v| parse_color_in(&v, up.color, s.dark)) {
            s.color = c;
        }
        let context = s.context.clone();
        let ink = |v: String| match v.trim() {
            "context-fill" => context.as_ref().map(|c| c.0.clone()),
            "context-stroke" => context.as_ref().map(|c| c.1.clone()),
            _ => parse_ink(&v, s.color, s.dark),
        };
        if let Some(v) = get("fill").and_then(ink) {
            s.fill = v;
        }
        if let Some(v) = get("stroke").and_then(ink) {
            s.stroke = v;
        }
        let alpha = |name: &str| get(name).and_then(|v| opacity(&v));
        s.fill_opacity = alpha("fill-opacity").unwrap_or(s.fill_opacity);
        s.stroke_opacity = alpha("stroke-opacity").unwrap_or(s.stroke_opacity);
        if let Some(v) = get("fill-rule") {
            s.even_odd = v.trim() == "evenodd";
        }
        if let Some(v) = get("clip-rule") {
            s.clip_even_odd = v.trim() == "evenodd";
        }
        let diag = self.diagonal();
        if let Some(v) = get("stroke-width").and_then(|v| length(&v, diag, s.font_size)) {
            s.width = v.max(0.0);
        }
        if let Some(v) = get("stroke-linecap") {
            s.cap = match v.trim() {
                "round" => LineCap::Round,
                "square" => LineCap::Square,
                _ => LineCap::Butt,
            };
        }
        if let Some(v) = get("stroke-linejoin") {
            s.join = match v.trim() {
                "round" => LineJoin::Round,
                "bevel" => LineJoin::Bevel,
                _ => LineJoin::Miter,
            };
        }
        if let Some(v) = get("stroke-miterlimit").and_then(|v| v.trim().parse().ok()) {
            s.miter = v;
        }
        if let Some(v) = get("stroke-dasharray") {
            let parts = v.split(|c: char| c == ',' || c.is_ascii_whitespace()).filter(|x| !x.is_empty()).take(32);
            let list: Option<Vec<f32>> = parts.map(|x| length(x, diag, s.font_size).filter(|v| *v >= 0.0)).collect();
            let list = list.filter(|l| l.iter().sum::<f32>() > 0.0).unwrap_or_default();
            s.dashes = if list.len() % 2 == 1 { [list.clone(), list].concat().into() } else { list.into() };
        }
        if let Some(v) = get("stroke-dashoffset").and_then(|v| length(&v, diag, s.font_size)) {
            s.dash_offset = v;
        }
        if let Some(v) = get("visibility") {
            s.visible = v.trim() == "visible";
        }
        // El atributo de presentacion cuenta si las hojas no dicen otra cosa.
        if computed.as_ref().is_none_or(|c| c.inherited.pointer_events == PointerEvents::Auto)
            && let Some(v) = get("pointer-events").and_then(|v| PointerEvents::from_keyword(&v.trim().to_ascii_lowercase()))
        {
            s.pointer = v;
        }
        if let Some(v) = get("font-size").and_then(|v| length(&v, up.font_size, up.font_size)) {
            s.font_size = v.max(0.0);
        }
        if let Some(v) = get("font-weight") {
            s.weight = match v.trim() {
                "bold" => 700.0,
                "normal" => 400.0,
                v => v.parse().unwrap_or(s.weight),
            };
        }
        if let Some(v) = get("font-style") {
            s.italic = v.trim() != "normal";
        }
        if let Some(v) = get("font-family") {
            s.families = v.split(',').take(16).map(FamilyName::parse).collect();
        }
        if let Some(v) = get("paint-order") {
            let mut words = v.split_ascii_whitespace().filter(|w| *w != "markers");
            s.stroke_first = words.next() == Some("stroke");
        }
        if let Some(v) = get("dominant-baseline") {
            s.baseline = DominantBaseline::from_keyword(v.trim()).unwrap_or(DominantBaseline::Auto);
        }
        if let Some(v) = get("text-anchor") {
            s.anchor = match v.trim() {
                "middle" => 1,
                "end" => 2,
                _ => 0,
            };
        }
        s
    }

    fn diagonal(&self) -> f32 {
        let (w, h) = self.view;
        (w * w + h * h).sqrt() / std::f32::consts::SQRT_2
    }

    fn len(&self, n: NodeId, name: &str, base: f32, em: f32) -> f32 {
        self.prop(n, name).and_then(|v| length(&v, base, em)).unwrap_or(0.0)
    }

    fn own_transform(&self, n: NodeId) -> Transform {
        self.prop(n, "transform").map_or(Transform::IDENTITY, |v| parse_transform(&v))
    }

    /// Contenido de un `<svg>` o `<symbol>` ajustado a su caja.
    fn viewport(&mut self, n: NodeId, st: &State, w: f32, h: f32, depth: usize) {
        if !(w > 0.0 && h > 0.0) {
            return;
        }
        let vb = view_box(self.doc, n);
        let old = self.view;
        self.out.push_clip_rect(Rect::new(0.0, 0.0, w, h));
        if let Some(vb) = vb {
            self.out.push_transform(fit(vb, w, h, self.doc.attr(n, "preserveAspectRatio")));
            self.view = (vb.w, vb.h);
        } else {
            self.view = (w, h);
        }
        self.children(n, st, depth);
        if vb.is_some() {
            self.out.pop_transform();
        }
        self.out.pop_clip();
        self.view = old;
    }

    fn children(&mut self, n: NodeId, st: &State, depth: usize) {
        let doc = self.doc;
        for c in doc.children(n) {
            if self.items > MAX_SVG_ITEMS {
                return;
            }
            self.element(c, st, depth + 1);
        }
    }

    fn href_text(&self, n: NodeId) -> Option<&'a str> {
        let doc: &'a Document = self.doc;
        // `xlink:href` conserva el nombre local `href`.
        doc.element(n)?.attributes.iter().find(|a| a.name == *"href").map(|a| a.value.trim())
    }

    fn href(&self, n: NodeId) -> Option<NodeId> {
        self.ids.get(self.href_text(n)?.strip_prefix('#')?)
    }

    fn element(&mut self, n: NodeId, up: &State, depth: usize) {
        let doc = self.doc;
        let Some(e) = doc.element(n).filter(|e| e.namespace == Namespace::Svg) else { return };
        if depth > MAX_DEPTH || self.items > MAX_SVG_ITEMS {
            return;
        }
        self.items += 1;
        let name = e.name.as_str();
        let drawn = matches!(&*name, "g" | "a" | "svg" | "switch" | "use" | "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" | "text");
        if !drawn || self.prop(n, "display").is_some_and(|v| v.trim() == "none") {
            return;
        }
        // Lo que hay dentro de `defs` no tiene estilo calculado: no es lo mismo que `none`.
        let computed = self.styles.and_then(|s| s.style(n));
        if computed.as_ref().is_some_and(|s| s.layout.display == Display::None) {
            return;
        }
        let st = self.state(n, up);
        let t = self.transform(n, computed.as_deref(), &st);
        let moved = !t.is_identity();
        if moved {
            self.out.push_transform(t);
        }
        let clip = self.prop(n, "clip-path").and_then(|v| self.clip(&v, n, &st, depth));
        if let Some((p, rule)) = &clip {
            self.out.push_clip_path(p.clone(), *rule);
        }
        let own = self.prop(n, "opacity").and_then(|v| opacity(&v));
        let alpha = own.or(computed.as_ref().map(|s| s.effects.opacity.0)).unwrap_or(1.0);
        if alpha < 1.0 {
            self.out.push_layer(alpha, BlendMode::Normal, Vec::new());
        }
        match &*name {
            "g" | "a" | "switch" => self.children(n, &st, depth),
            "svg" => {
                let dim = |a: &str, base: f32| self.prop(n, a).and_then(|v| length(&v, base, st.font_size)).unwrap_or(base);
                let (w, h) = (dim("width", self.view.0), dim("height", self.view.1));
                let (x, y) = (self.len(n, "x", self.view.0, st.font_size), self.len(n, "y", self.view.1, st.font_size));
                self.out.push_transform(Transform::translate(x, y));
                self.viewport(n, &st, w, h, depth);
                self.out.pop_transform();
            }
            "use" => self.reference(n, &st, depth),
            "text" => self.text(n, &st),
            _ => {
                if st.visible
                    && let Some(p) = self.shape(n, &st)
                {
                    self.paint_path(p, &st);
                }
            }
        }
        if alpha < 1.0 {
            self.out.pop_layer();
        }
        if clip.is_some() {
            self.out.pop_clip();
        }
        if moved {
            self.out.pop_transform();
        }
    }

    /// Transformacion propia: la de las hojas (con su origen) o, si no hay, el atributo.
    fn transform(&self, n: NodeId, computed: Option<&ComputedStyle>, st: &State) -> Transform {
        let Some(s) = computed.filter(|s| !s.effects.transform.is_none()) else {
            return self.own_transform(n);
        };
        let m = s.effects.transform.to_matrix(self.view.0, self.view.1);
        let o = &s.effects.transform_origin;
        let (x, y) = if s.effects.transform_box == TransformBox::FillBox {
            let b = self.shape(n, st).map(|p| p.bounds()).unwrap_or_default();
            (b.x + o.x.resolve(b.w), b.y + o.y.resolve(b.h))
        } else {
            (o.x.as_px().unwrap_or(0.0), o.y.as_px().unwrap_or(0.0))
        };
        let m = Transform::new(m[0], m[1], m[4], m[5], m[12], m[13]);
        Transform::translate(x, y).pre(&m).pre(&Transform::translate(-x, -y))
    }

    fn reference(&mut self, n: NodeId, st: &State, depth: usize) {
        let dim = |s: &Self, a: &str, base: f32| s.prop(n, a).and_then(|v| length(&v, base, st.font_size));
        let size = (dim(self, "width", self.view.0), dim(self, "height", self.view.1));
        let (x, y) = (self.len(n, "x", self.view.0, st.font_size), self.len(n, "y", self.view.1, st.font_size));
        self.out.push_transform(Transform::translate(x, y));
        let st = &State { context: Some(Rc::new((st.fill.clone(), st.stroke.clone()))), ..st.clone() };
        if let Some(target) = self.href(n) {
            self.instance(target, st, size, depth);
        } else if let Some((sprite, id)) = self.external(n) {
            let mut r = Renderer {
                doc: &sprite.doc,
                styles: sprite.styles.as_ref().map(|s| &s.0),
                hidden: sprite.styles.as_ref().map(|s| &s.1),
                shaper: self.shaper,
                out: std::mem::take(&mut self.out),
                items: self.items,
                ids: Ids::Doc(&sprite.doc),
                view: self.view,
                shared: None,
            };
            if let Some(target) = r.ids.get(id) {
                r.instance(target, st, size, depth);
            }
            (self.out, self.items) = (r.out, r.items);
        }
        self.out.pop_transform();
    }

    /// Archivo ya cargado e identificador de un `href` a otro documento.
    fn external(&self, n: NodeId) -> Option<(Rc<sprites::Sprite>, &'a str)> {
        let (shared, href) = (self.shared?, self.href_text(n)?);
        let (file, id) = href.split_once('#').filter(|(f, i)| !f.is_empty() && !i.is_empty())?;
        let url = shared.base().join(file).ok()?;
        Some((shared.sprites.borrow_mut().get(url.as_str())?, id))
    }

    fn instance(&mut self, target: NodeId, st: &State, size: (Option<f32>, Option<f32>), depth: usize) {
        let sized = self.doc.element(target).is_some_and(|e| e.name == *"symbol" || e.name == *"svg");
        if sized && depth < MAX_DEPTH {
            let s = self.state(target, st);
            let dim = |own: Option<f32>, a: &str, base: f32| own.or_else(|| self.prop(target, a).and_then(|v| length(&v, base, st.font_size))).unwrap_or(base);
            let (w, h) = (dim(size.0, "width", self.view.0), dim(size.1, "height", self.view.1));
            self.viewport(target, &s, w, h, depth + 1);
        } else {
            self.element(target, st, depth + 1);
        }
    }

    /// Contorno de una forma basica o un trazado, sin su transformacion.
    fn shape(&self, n: NodeId, st: &State) -> Option<Path> {
        let e = self.doc.element(n)?;
        let (vw, vh) = self.view;
        let l = |a: &str, base: f32| self.len(n, a, base, st.font_size);
        let mut p = Path::new();
        match &*e.name.as_str() {
            "path" => {
                let declared = self.computed(n).filter(|s| s.declares(LonghandId::svg_d));
                p = match declared.as_ref().map(|s| s.get(LonghandId::svg_d)) {
                    Some(PropertyValue::svg_d(data @ PathData::Path(_))) => {
                        let mut text = String::new();
                        data.write_data(&mut text);
                        parse_path(&text)
                    }
                    Some(_) => return None,
                    None => parse_path(e.attr("d")?),
                };
            }
            "rect" => {
                let r = Rect::new(l("x", vw), l("y", vh), l("width", vw), l("height", vh));
                if !(r.w > 0.0 && r.h > 0.0) {
                    return None;
                }
                let get = |a: &str, b: f32| self.prop(n, a).and_then(|v| length(&v, b, st.font_size)).filter(|v| *v >= 0.0);
                let (rx, ry) = (get("rx", vw), get("ry", vh));
                let (rx, ry) = (rx.or(ry).unwrap_or(0.0).min(r.w / 2.0), ry.or(rx).unwrap_or(0.0).min(r.h / 2.0));
                p = Path::rounded_rect(r, Radii([(rx, ry); 4]));
            }
            "circle" => {
                let r = l("r", self.diagonal());
                if r <= 0.0 {
                    return None;
                }
                p = Path::ellipse(Point::new(l("cx", vw), l("cy", vh)), r, r);
            }
            "ellipse" => {
                let (rx, ry) = (l("rx", vw), l("ry", vh));
                if rx <= 0.0 || ry <= 0.0 {
                    return None;
                }
                p = Path::ellipse(Point::new(l("cx", vw), l("cy", vh)), rx, ry);
            }
            "line" => {
                p.move_to(l("x1", vw), l("y1", vh)).line_to(l("x2", vw), l("y2", vh));
            }
            k @ ("polyline" | "polygon") => {
                let mut v = Numbers::new(e.attr("points")?);
                while let (Some(x), Some(y)) = (v.number(), v.number()) {
                    if p.is_empty() {
                        p.move_to(x, y);
                    } else {
                        p.line_to(x, y);
                    }
                }
                if k == "polygon" && !p.is_empty() {
                    p.close();
                }
            }
            _ => return None,
        }
        (!p.is_empty()).then_some(p)
    }

    fn paint_path(&mut self, p: Path, st: &State) {
        let bounds = p.bounds();
        let rule = if st.even_odd { FillRule::EvenOdd } else { FillRule::NonZero };
        let stroke = (st.width > 0.0).then(|| self.ink(&st.stroke, st.stroke_opacity, bounds)).flatten();
        let fill = self.ink(&st.fill, st.fill_opacity, bounds);
        let style = Stroke { width: st.width, cap: st.cap, join: st.join, miter_limit: st.miter, dashes: st.dashes.to_vec(), dash_offset: st.dash_offset };
        if st.stroke_first {
            if let Some(c) = stroke {
                self.out.stroke_path(p.clone(), style, c);
            }
            if let Some(f) = fill {
                self.out.fill_path(p, rule, f);
            }
        } else {
            if let Some(f) = fill {
                self.out.fill_path(p.clone(), rule, f);
            }
            if let Some(c) = stroke {
                self.out.stroke_path(p, style, c);
            }
        }
    }

    fn ink(&self, i: &Ink, alpha: f32, bounds: Rect) -> Option<Paint> {
        let solid = |c: Color| (c.a > 0 && alpha > 0.0).then(|| Paint::Solid(c.with_alpha_f(alpha)));
        match i {
            Ink::None => None,
            Ink::Color(c) => solid(*c),
            Ink::Ref(id, other) => match self.ids.get(id) {
                Some(n) => self.gradient(n, alpha, bounds),
                None => other.and_then(solid),
            },
        }
    }

    /// Atributo de un gradiente o del primero de los que referencia.
    fn gradient_attr(&self, n: NodeId, name: &str) -> Option<String> {
        let mut n = n;
        for _ in 0..8 {
            if let Some(v) = self.doc.attr(n, name) {
                return Some(v.to_string());
            }
            n = self.href(n)?;
        }
        None
    }

    fn stops(&self, n: NodeId, alpha: f32) -> Vec<(f32, Color)> {
        let mut n = n;
        for _ in 0..8 {
            let mut v: Vec<(f32, Color)> = Vec::new();
            for s in self.doc.children(n).filter(|c| self.doc.element(*c).is_some_and(|e| e.name == *"stop")).take(256) {
                let at = self.doc.attr(s, "offset").and_then(opacity).unwrap_or(0.0);
                let current = self.prop(s, "color").and_then(|c| parse_color(&c, Color::BLACK)).unwrap_or(Color::BLACK);
                let c = self.prop(s, "stop-color").and_then(|c| parse_color(&c, current)).unwrap_or(Color::BLACK);
                let a = self.prop(s, "stop-opacity").and_then(|v| opacity(&v)).unwrap_or(1.0);
                let at = at.max(v.last().map_or(0.0, |l| l.0));
                v.push((at, c.with_alpha_f(a * alpha)));
            }
            if !v.is_empty() {
                return v;
            }
            match self.href(n) {
                Some(next) => n = next,
                None => break,
            }
        }
        Vec::new()
    }

    fn gradient(&self, n: NodeId, alpha: f32, b: Rect) -> Option<Paint> {
        let name = self.doc.element(n)?.name.as_str();
        let stops = self.stops(n, alpha);
        let last = stops.last()?.1;
        if stops.len() == 1 {
            return Some(Paint::Solid(last));
        }
        let user = self.gradient_attr(n, "gradientUnits").is_some_and(|u| u == "userSpaceOnUse");
        let (w, h) = if user { self.view } else { (1.0, 1.0) };
        let num = |a: &str, base: f32, d: &str| {
            let v = self.gradient_attr(n, a);
            length(v.as_deref().unwrap_or(d), base, 16.0).unwrap_or(0.0)
        };
        let diag = (w * w + h * h).sqrt() / std::f32::consts::SQRT_2;
        let kind = match &*name {
            "linearGradient" => {
                GradientKind::Linear { start: Point::new(num("x1", w, "0%"), num("y1", h, "0%")), end: Point::new(num("x2", w, "100%"), num("y2", h, "0%")) }
            }
            "radialGradient" => {
                let c = Point::new(num("cx", w, "50%"), num("cy", h, "50%"));
                let r = num("r", diag, "50%");
                if r <= 0.0 {
                    return Some(Paint::Solid(last));
                }
                let f = |a: &str, base: f32, d: f32| self.gradient_attr(n, a).and_then(|v| length(&v, base, 16.0)).unwrap_or(d);
                GradientKind::Radial { c0: Point::new(f("fx", w, c.x), f("fy", h, c.y)), r0: num("fr", diag, "0%").max(0.0), c1: c, r1: r }
            }
            _ => return None,
        };
        let spread = match self.gradient_attr(n, "spreadMethod").as_deref() {
            Some("repeat") => Spread::Repeat,
            Some("reflect") => Spread::Reflect,
            _ => Spread::Pad,
        };
        let mut t = self.gradient_attr(n, "gradientTransform").map_or(Transform::IDENTITY, |v| parse_transform(&v));
        if !user {
            if b.w <= 0.0 || b.h <= 0.0 {
                return None;
            }
            t = Transform::new(b.w, 0.0, 0.0, b.h, b.x, b.y).pre(&t);
        }
        Some(Paint::Gradient(Arc::new(Gradient { kind, stops, spread, transform: t })))
    }

    /// Recorte `url(#id)`, como un solo trazado.
    fn clip(&self, v: &str, target: NodeId, st: &State, depth: usize) -> Option<(Path, FillRule)> {
        let c = self.ids.get(&reference_id(v)?)?;
        self.doc.element(c).filter(|e| e.name == *"clipPath")?;
        let mut t = self.own_transform(c);
        if self.doc.attr(c, "clipPathUnits") == Some("objectBoundingBox") {
            let b = self.shape(target, st).map(|p| p.bounds())?;
            t = Transform::new(b.w, 0.0, 0.0, b.h, b.x, b.y).pre(&t);
        }
        let mut out = Path::new();
        let mut rule = FillRule::NonZero;
        let up = self.state(c, &State::new(Color::BLACK));
        for k in self.doc.children(c).take(1024) {
            let mut n = k;
            let mut m = t.pre(&self.own_transform(k));
            if depth < MAX_DEPTH && self.doc.element(k).is_some_and(|e| e.name == *"use") {
                let Some(r) = self.href(k) else { continue };
                m = m.pre(&Transform::translate(self.len(k, "x", self.view.0, 16.0), self.len(k, "y", self.view.1, 16.0)));
                m = m.pre(&self.own_transform(r));
                n = r;
            }
            let s = self.state(n, &up);
            if let Some(p) = self.shape(n, &s) {
                if s.clip_even_odd {
                    rule = FillRule::EvenOdd;
                }
                let p = transformed(&p, &m);
                out.verbs.extend(p.verbs);
                out.points.extend(p.points);
            }
        }
        Some((out, rule))
    }

    /// Texto en una linea; cada `tspan` puede fijar su posicion.
    fn text(&mut self, n: NodeId, st: &State) {
        for c in self.text_chunks(n, st) {
            let shift = c.shift();
            for (r, at, s) in &c.runs {
                let b = c.rect(s);
                let color = match self.ink(&s.fill, s.fill_opacity, b) {
                    Some(Paint::Solid(c)) => c,
                    Some(Paint::Gradient(g)) => g.stops.first().map_or(Color::BLACK, |s| s.1),
                    None => continue,
                };
                if s.visible {
                    self.out.shaped_run(r, Point::new(c.x - shift + at, c.y + baseline_offset(s.baseline, &r.metrics)), color);
                }
            }
        }
    }

    /// Tramos del texto ya colocados.
    fn text_chunks(&self, n: NodeId, st: &State) -> Vec<Chunk> {
        let first = |r: &Self, n: NodeId, a: &str, base: f32, em: f32| {
            let v = r.doc.attr(n, a)?;
            length(v.split(|c: char| c == ',' || c.is_ascii_whitespace()).find(|s| !s.is_empty())?, base, em)
        };
        let mut chunks: Vec<Chunk> = Vec::new();
        let mut stack = vec![(n, st.clone())];
        let (mut x, mut y) = (0.0, 0.0);
        let mut space = true;
        while let Some((c, s)) = stack.pop() {
            let Some(node) = self.doc.get(c) else { continue };
            if let Some(t) = node.as_text() {
                let mut text = util::collapse(t);
                if text.is_empty() {
                    continue;
                }
                if !space && t.starts_with(|c: char| c.is_ascii_whitespace()) {
                    text.insert(0, ' ');
                }
                space = t.ends_with(|c: char| c.is_ascii_whitespace());
                let style = TextStyle {
                    families: s.families.to_vec(),
                    size: s.font_size,
                    query: rsm_text::FontQuery {
                        weight: s.weight,
                        style: if s.italic { rsm_text::FontStyle::Italic } else { rsm_text::FontStyle::Normal },
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let (_, runs) = self.shaper.shape_paragraph(&text, &style, None);
                if let Some(k) = chunks.last_mut() {
                    for r in runs {
                        let at = k.width;
                        k.width += r.width;
                        k.runs.push((r, at, s.clone()));
                    }
                    x = k.x + k.width;
                }
                continue;
            }
            let ok = node.as_element().is_some_and(|e| e.name == *"text" || e.name == *"tspan" || e.name == *"a");
            if !ok || stack.len() > 4096 {
                continue;
            }
            let s = if c == n { s } else { self.state(c, &s) };
            let (vw, vh) = self.view;
            let (nx, ny) = (first(self, c, "x", vw, s.font_size), first(self, c, "y", vh, s.font_size));
            let (dx, dy) = (first(self, c, "dx", vw, s.font_size), first(self, c, "dy", vh, s.font_size));
            if c == n || nx.is_some() || ny.is_some() || dx.is_some() || dy.is_some() {
                x = nx.unwrap_or(x) + dx.unwrap_or(0.0);
                y = ny.unwrap_or(y) + dy.unwrap_or(0.0);
                chunks.push(Chunk { x, y, anchor: s.anchor, width: 0.0, runs: Vec::new() });
            }
            let from = stack.len();
            stack.extend(self.doc.children(c).map(|k| (k, s.clone())));
            stack[from..].reverse();
        }
        chunks
    }
}

/// Tramo de texto que empieza en una posicion propia.
struct Chunk {
    x: f32,
    y: f32,
    anchor: u8,
    width: f32,
    runs: Vec<(rsm_text::ShapedRun, f32, State)>,
}

impl Chunk {
    /// Desplazamiento por `text-anchor`.
    fn shift(&self) -> f32 {
        self.width * f32::from(self.anchor) / 2.0
    }

    /// Caja aproximada del tramo con el estilo `s`.
    fn rect(&self, s: &State) -> Rect {
        Rect::new(self.x - self.shift(), self.y - s.font_size, self.width, s.font_size * 1.2)
    }
}

/// Cuanto baja la linea base alfabetica para que la que pide `dominant-baseline` quede en `y`.
fn baseline_offset(baseline: DominantBaseline, m: &rsm_text::VMetrics) -> f32 {
    use DominantBaseline as B;
    match baseline {
        B::Auto | B::Alphabetic | B::UseScript | B::NoChange | B::ResetSize => 0.0,
        B::Middle => m.x_height / 2.0,
        B::Central => (m.ascent - m.descent) / 2.0,
        B::Mathematical => m.ascent / 2.0,
        B::Hanging => m.ascent * 0.8,
        B::TextBeforeEdge => m.ascent,
        B::TextAfterEdge | B::Ideographic => -m.descent,
    }
}
