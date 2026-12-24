//! SVG basico: formas, trazados, grupos, `use`, gradientes, recortes y texto simple, traducido
//! a ordenes de dibujo. Sirve para `<svg>` en el documento y para SVG cargado como imagen.
//!
//! Las propiedades de SVG (`fill`, `stroke`, `cx`...) son propiedades CSS de `rsm-css`; los
//! atributos de presentacion entran en la cascada con especificidad cero.
//!
//! No soportado: `<foreignObject>`, `textPath` y animaciones; de `filter`, lo que dice el modulo `filter`.
//!
//! No conoce el motor: lo que un `<svg>` en linea toma de su pagina lo da [`Resources`].
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

mod filter;
mod geometry;
mod hit;
mod image;
pub mod limits;
mod marker;
mod mask;
mod path;
pub mod pixels;
mod props;
mod resources;
mod server;
pub mod sprites;
mod text;
mod util;

pub use filter::{Reference, Stage, html_filter, stages};
pub use geometry::{Geometry, ctm, geometry, text_chars, viewport_of};
pub use hit::hit_test;
pub use image::Pictures;
pub use mask::html_mask;
pub use props::parse_color;
use props::parse_color_in;
pub use resources::Resources;
pub use text::CharBox;

use crate::limits::{MAX_SVG_BYTES, MAX_SVG_ITEMS};
use path::{Numbers, parse_path, parse_transform, transformed};
use props::{inline_value, length, opacity, reference_id};
use rsm_css::motion::{Placement, Track};
use rsm_css::values::{Display, DominantBaseline, IDENTITY, PathData, PointerEvents, TransformBox, Visibility, multiply};
use rsm_css::{ComputedStyle, Device, ElementState, LonghandId, NoState, Origin, ParseOptions, PropertyId, PropertyValue, StyleEngine, StyleSheet};
use rsm_dom::{Document, Namespace, NodeId};
use rsm_gfx::{BlendMode, Builder, Color, DisplayList, FillRule, LineCap, LineJoin, Path, Point, Radii, Rect, Transform};
use rsm_text::{FamilyName, TextShaper, TextStyle};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// Anidamiento maximo, contando las referencias de `use`.
const MAX_DEPTH: usize = 48;
/// Elementos sin caja a los que se calcula estilo para que un `use` los muestre.
const MAX_HIDDEN: usize = 4096;
/// Con mas `<use>` apuntados que estos, se vuelven a buscar en el documento.
pub const MAX_TRACKED_USES: usize = 65_536;

/// Estilos de elementos sin caja (dentro de `<symbol>`, `<defs>` o un `<svg>` oculto) que un
/// `<use>` muestra: los demas navegadores aplican las hojas a la copia.
pub type Hidden = HashMap<NodeId, Rc<ComputedStyle>>;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct SvgSize {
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

fn empty_view_box(doc: &Document, n: NodeId) -> bool {
    let Some(v) = doc.attr(n, "viewBox") else { return false };
    let mut v = Numbers::new(v);
    matches!((v.number(), v.number(), v.number(), v.number()), (Some(_), Some(_), Some(w), Some(h)) if w == 0.0 || h == 0.0)
}

/// Tamano natural de un elemento `<svg>`.
pub fn natural_size(doc: &Document, n: NodeId) -> SvgSize {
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
    /// Rasgos de fuente que vienen de las hojas.
    font: Option<Rc<TextStyle>>,
    letter_spacing: f32,
    word_spacing: f32,
    /// 0 inicio, 1 centro, 2 final.
    anchor: u8,
    /// Esquema de color oscuro, para `light-dark()`.
    dark: bool,
    /// `pointer-events`, para la punteria.
    pointer: PointerEvents,
    /// Relleno y trazo del `<use>` en curso, para `context-fill` y `context-stroke`.
    context: Option<Rc<(Ink, Ink)>>,
    /// El orden de `paint-order`: 0 relleno, 1 trazo, 2 marcadores.
    order: [u8; 3],
    /// Los `id` de `marker-start`, `marker-mid` y `marker-end`.
    markers: [Option<Rc<str>>; 3],
    baseline: DominantBaseline,
    /// `vector-effect: non-scaling-stroke`.
    non_scaling: bool,
}

impl State {
    fn new(color: Color) -> Self {
        Self {
            non_scaling: false,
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
            font: None,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            anchor: 0,
            dark: false,
            pointer: PointerEvents::Auto,
            context: None,
            order: [0, 1, 2],
            markers: [None, None, None],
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
    shared: Option<&'a dyn Resources>,
    /// Dentro de un archivo que cita la pagina: ella y la URL del archivo, para sus `<image>`.
    file: Option<(&'a dyn Resources, Rc<str>)>,
    pics: Pictures,
    /// De las coordenadas en curso a las del `<svg>` exterior.
    host: Transform,
}

/// El punto de un atributo `transform-origin` en una vista de `w` por `h`.
fn origin_attribute(value: &str, (w, h): (f32, f32)) -> (f32, f32) {
    let at = |part: &str, base: f32| match part {
        "left" | "top" => Some(0.0),
        "center" => Some(base / 2.0),
        "right" | "bottom" => Some(base),
        part => length(part, base, 16.0),
    };
    let mut parts = value.split_ascii_whitespace();
    let (mut a, mut b) = (parts.next().unwrap_or("0"), parts.next().unwrap_or("center"));
    // Las palabras pueden ir en cualquier orden.
    if matches!(a, "top" | "bottom") || matches!(b, "left" | "right") {
        (a, b) = (b, a);
    }
    (at(a, w).unwrap_or(0.0), at(b, h).unwrap_or(0.0))
}

/// Dibuja el elemento `<svg>` `node` en una caja de `size` px con el origen en (0, 0).
pub fn render(
    doc: &Document,
    styles: Option<(&StyleEngine, &Hidden)>,
    shaper: &TextShaper,
    node: NodeId,
    (w, h): (f32, f32),
    shared: Option<&dyn Resources>,
    pics: &mut Pictures,
) -> DisplayList {
    let (styles, hidden) = (styles.map(|s| s.0), styles.map(|s| s.1));
    // Las referencias pueden salir del propio SVG: los iconos, filtros y demas se definen a
    // menudo en otro.
    let ids = Ids::around(doc, node);
    let color = styles.and_then(|s| s.style(node)).map_or(Color::BLACK, |s| util::color(s.resolve_color(&s.text.color)));
    let pics_in = std::mem::take(pics);
    let mut r = Renderer {
        doc,
        styles,
        hidden,
        shaper,
        out: Builder::new(),
        items: 0,
        ids,
        view: (w, h),
        shared,
        file: None,
        pics: pics_in,
        host: Transform::IDENTITY,
    };
    // El `<svg>` exterior hereda tambien de lo que lo rodea en la pagina.
    let st = r.state_from(node, &State::new(color), true);
    r.viewport(node, &st, w, h, 0);
    *pics = r.pics;
    r.out.finish()
}

/// SVG suelto ya analizado y convertido.
pub struct Standalone {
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
        // La raiz tambien: la clase que da el trazo suele ir en el `<symbol>` o el `<svg>` que
        // apunta el `<use>`.
        for n in std::iter::once(root).chain(doc.descendants(root)) {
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

/// Lo que muestran los `<use>` del documento que apuntan a algo sin caja, y el contenido de sus
/// marcadores y mascaras. `uses` son esos elementos, los que lleva la vista (los que salieron se descartan aqui); `None` si no se sabe y
/// hay que buscarlos. Antes se recorria el documento entero tras cada cambio del DOM.
pub fn page_hidden_styles(doc: &Document, styles: &mut StyleEngine, state: &dyn ElementState, uses: &mut Option<Vec<NodeId>>, out: &mut Hidden) {
    out.clear();
    let list = uses.get_or_insert_with(|| doc.descendants(doc.root()).filter(|n| needs_hidden_styles(doc, *n)).collect());
    list.retain(|n| needs_hidden_styles(doc, *n) && doc.is_connected(*n));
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
    // Los marcadores y las mascaras tienen estilo (`display: none`), pero su contenido no.
    targets.extend(list.iter().copied().filter(|n| doc.element(*n).is_some_and(|e| e.name != *"use")));
    targets.sort_unstable();
    targets.dedup();
    hidden_styles(doc, styles, state, targets, out);
}

fn is_svg(doc: &Document, n: NodeId) -> bool {
    doc.element(n).is_some_and(|e| e.namespace == Namespace::Svg)
}

/// Un `<use>`, `<marker>`, `<mask>` o `<filter>` de SVG: lo que dibujan o dicen no tiene caja y
/// necesita estilo.
pub fn needs_hidden_styles(doc: &Document, n: NodeId) -> bool {
    doc.element(n).is_some_and(|e| e.namespace == Namespace::Svg && matches!(&*e.name.as_str(), "use" | "marker" | "mask" | "filter"))
}

/// Analiza y convierte un archivo SVG.
pub fn load(bytes: &[u8], shaper: &TextShaper) -> Option<Standalone> {
    load_nested(bytes, shaper, 0)
}

/// Un archivo SVG con `nesting` archivos SVG alrededor.
fn load_nested(bytes: &[u8], shaper: &TextShaper, nesting: u8) -> Option<Standalone> {
    let (doc, root) = document(bytes)?;
    let size = natural_size(&doc, root);
    let engine = stylesheet(&doc, root);
    let (w, h) = size.concrete();
    let list = render(&doc, engine.as_ref().map(|e| (&e.0, &e.1)), shaper, root, (w, h), None, &mut Pictures { nesting, ..Pictures::default() });
    Some(Standalone { size, list })
}

/// Elementos SVG del documento por su `id`: el primero en orden de documento.
pub(crate) enum Ids<'a> {
    None,
    /// Se buscan en el indice de ids del documento cuando hacen falta. Antes se recorria el
    /// documento entero por cada `<svg>` que se pintaba con referencias: en YouTube, decenas de
    /// iconos con `<use>` en un documento de miles de nodos, en cada fotograma.
    Doc(&'a Document),
    /// Un `<svg>` de un arbol de sombra: solo se ve lo que esta en su arbol.
    Shadow(&'a Document, NodeId),
}

impl<'a> Ids<'a> {
    /// Los que ve el elemento `node`.
    pub(crate) fn around(doc: &'a Document, node: NodeId) -> Self {
        doc.containing_shadow_root(node).map_or(Ids::Doc(doc), |root| Ids::Shadow(doc, root))
    }

    /// Un fragmento se busca tal cual y, si no esta, descodificado (`url(#%66oo)` es `#foo`).
    pub(crate) fn get(&self, id: &str) -> Option<NodeId> {
        self.find(id).or_else(|| self.find(&percent_decoded(id)?))
    }

    fn find(&self, id: &str) -> Option<NodeId> {
        let (doc, shadow) = match *self {
            Ids::None => return None,
            Ids::Doc(doc) => (doc, None),
            Ids::Shadow(doc, root) => (doc, Some(root)),
        };
        let svg = |n: NodeId| doc.element(n).is_some_and(|e| e.namespace == Namespace::Svg);
        let search = |root: NodeId| doc.descendants(root).find(|n| svg(*n) && doc.element(*n).and_then(|e| e.id()) == Some(id));
        match shadow {
            // El indice del documento no cuenta los arboles de sombra.
            Some(root) => search(root),
            None => match doc.element_by_id(id) {
                Some(n) if svg(n) => Some(n),
                // Un elemento HTML con el mismo id va antes: el SVG, si lo hay, esta mas adelante.
                Some(_) => search(doc.root()),
                None => None,
            },
        }
    }
}

/// `None` si no hay nada que descodificar.
fn percent_decoded(s: &str) -> Option<String> {
    let mut out = Vec::with_capacity(s.len());
    let mut rest = s.as_bytes();
    let mut changed = false;
    while let Some((&first, tail)) = rest.split_first() {
        let code = (first == b'%').then(|| tail.get(..2)).flatten();
        let byte =
            code.and_then(|h| std::str::from_utf8(h).ok()).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit())).and_then(|h| u8::from_str_radix(h, 16).ok());
        match byte {
            Some(b) => {
                out.push(b);
                rest = &tail[2..];
                changed = true;
            }
            None => {
                out.push(first);
                rest = tail;
            }
        }
    }
    changed.then(|| String::from_utf8(out).ok()).flatten()
}

impl<'a> Renderer<'a> {
    /// Uno que no pinta, para leer elementos del documento desde fuera de un `<svg>`.
    fn detached(doc: &'a Document, styles: Option<(&'a StyleEngine, &'a Hidden)>, shaper: &'a TextShaper, view: (f32, f32)) -> Self {
        let (styles, hidden) = (styles.map(|s| s.0), styles.map(|s| s.1));
        let pics = Pictures::default();
        Renderer {
            doc,
            styles,
            hidden,
            shaper,
            out: Builder::new(),
            items: 0,
            ids: Ids::Doc(doc),
            view,
            shared: None,
            file: None,
            pics,
            host: Transform::IDENTITY,
        }
    }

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
        // En `<rect>` y `<image>`, `width` y `height` son propiedades CSS: manda la cascada, que
        // ya cuenta los atributos.
        let sized = matches!(name, "width" | "height") && matches!(&*e.name.as_str(), "rect" | "image");
        if let Some(PropertyId::Longhand(id)) = PropertyId::parse(name)
            && (sized || ComputedStyle::svg_bit(id) != 0)
            && let Some(st) = self.computed(n)
        {
            if sized {
                return Some(st.get(id).to_css()).filter(|v| v != "auto");
            }
            if st.declares(id) || inherited && id.is_inherited() {
                return Some(st.get(id).to_css());
            }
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
            s.families = t.families.clone().into();
            (s.letter_spacing, s.word_spacing) = (t.letter_spacing, t.word_spacing);
            s.font = Some(Rc::new(t));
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
        for (name, slot) in [("letter-spacing", &mut s.letter_spacing), ("word-spacing", &mut s.word_spacing)] {
            if let Some(v) = get(name).and_then(|v| length(&v, 0.0, s.font_size)) {
                *slot = v;
            }
        }
        if let Some(v) = get("paint-order") {
            s.order = paint_order(&v);
        }
        // No se hereda.
        s.non_scaling = get("vector-effect").is_some_and(|v| v.trim() == "non-scaling-stroke");
        // Sin hojas, la abreviatura de `style` no la ha desplegado nadie.
        if computed.is_none()
            && let Some(v) = self.doc.attr(n, "style").and_then(|a| inline_value(a, "marker"))
        {
            s.markers = [(); 3].map(|_| reference_id(&v));
        }
        for (slot, name) in s.markers.iter_mut().zip(["marker-start", "marker-mid", "marker-end"]) {
            if let Some(v) = get(name) {
                *slot = reference_id(&v);
            }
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

    /// Entra en una transformacion de lo que se dibuja; [`Self::pop`] recibe lo que devuelve.
    fn push(&mut self, t: Transform) -> Transform {
        let old = self.host;
        self.host = old.pre(&t);
        self.out.push_transform(t);
        old
    }

    fn pop(&mut self, old: Transform) {
        self.out.pop_transform();
        self.host = old;
    }

    fn diagonal(&self) -> f32 {
        let (w, h) = self.view;
        (w * w + h * h).sqrt() / std::f32::consts::SQRT_2
    }

    fn len(&self, n: NodeId, name: &str, base: f32, em: f32) -> f32 {
        self.prop(n, name).and_then(|v| length(&v, base, em)).unwrap_or(0.0)
    }

    /// Contenido de un `<svg>` o `<symbol>` ajustado a su caja.
    fn viewport(&mut self, n: NodeId, st: &State, w: f32, h: f32, depth: usize) {
        if !(w > 0.0 && h > 0.0) {
            return;
        }
        let vb = view_box(self.doc, n);
        // Un `viewBox` sin ancho o sin alto apaga el dibujo.
        if vb.is_none() && empty_view_box(self.doc, n) {
            return;
        }
        let old = self.view;
        self.out.push_clip_rect(Rect::new(0.0, 0.0, w, h));
        let zoom = self.pics.zoom;
        let host = self.host;
        if let Some(vb) = vb {
            let t = fit(vb, w, h, self.doc.attr(n, "preserveAspectRatio"));
            self.pics.enter(&t);
            self.push(t);
            self.view = (vb.w, vb.h);
        } else {
            self.view = (w, h);
        }
        self.children(n, st, depth);
        self.pics.zoom = zoom;
        if vb.is_some() {
            self.pop(host);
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
        let drawn = matches!(
            &*name,
            "g" | "a" | "svg" | "switch" | "use" | "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" | "text" | "image"
        );
        if !drawn || self.prop(n, "display").is_some_and(|v| v.trim() == "none") {
            return;
        }
        // Lo que hay dentro de `defs` no tiene estilo calculado: no es lo mismo que `none`.
        let computed = self.styles.and_then(|s| s.style(n));
        if computed.as_ref().is_some_and(|s| s.layout.display == Display::None) {
            return;
        }
        let st = self.state(n, up);
        let Some(filters) = self.filter_stages(n, computed.as_deref(), &st, depth) else { return };
        // Sin geometria no se pinta nada, tampoco lo que un filtro pondria en su lugar.
        if !filters.is_empty() && self.without_geometry(n, &st) {
            return;
        }
        let t = self.own_transform(n);
        let moved = !t.is_identity();
        let zoom = self.pics.enter(&t);
        let host = self.host;
        if moved {
            self.push(t);
        }
        let clip = self.prop(n, "clip-path").and_then(|v| self.clip(&v, n, &st, depth));
        if let Some((p, rule)) = &clip {
            self.out.push_clip_path(p.clone(), *rule);
        }
        let mask = self.mask_of(n);
        if mask.is_some() {
            self.out.push_layer(1.0, BlendMode::Normal, Vec::new());
        }
        let own = self.prop(n, "opacity").and_then(|v| opacity(&v));
        let alpha = own.or(computed.as_ref().map(|s| s.effects.opacity.0)).unwrap_or(1.0);
        if alpha < 1.0 {
            self.out.push_layer(alpha, BlendMode::Normal, Vec::new());
        }
        let layers = filters.len();
        // La capa de fuera es la del ultimo filtro que se aplica.
        for stage in filters.into_iter().rev() {
            match stage {
                Stage::Graph(g) => self.out.push_filter(Arc::new(g)),
                Stage::Functions(f) => self.out.push_layer(1.0, BlendMode::Normal, f),
            };
        }
        match &*name {
            "g" | "a" | "switch" => self.children(n, &st, depth),
            "svg" => {
                let dim = |a: &str, base: f32| self.prop(n, a).and_then(|v| length(&v, base, st.font_size)).unwrap_or(base);
                let (w, h) = (dim("width", self.view.0), dim("height", self.view.1));
                let (x, y) = (self.len(n, "x", self.view.0, st.font_size), self.len(n, "y", self.view.1, st.font_size));
                let host = self.push(Transform::translate(x, y));
                self.viewport(n, &st, w, h, depth);
                self.pop(host);
            }
            "use" => self.reference(n, &st, depth),
            "text" => self.text(n, &st),
            "image" => self.image(n, &st),
            _ => {
                if st.visible
                    && let Some(p) = self.shape(n, &st)
                {
                    self.paint_path(n, p, &st, depth);
                }
            }
        }
        for _ in 0..layers {
            self.out.pop_layer();
        }
        if alpha < 1.0 {
            self.out.pop_layer();
        }
        if let Some(mask) = mask {
            self.apply_mask(mask, n, &st, depth);
            self.out.pop_layer();
        }
        if clip.is_some() {
            self.out.pop_clip();
        }
        if moved {
            self.pop(host);
        }
        self.pics.zoom = zoom;
    }

    /// Una forma o una imagen de medida nula, que no se pinta.
    fn without_geometry(&self, n: NodeId, st: &State) -> bool {
        match self.doc.element(n).map(|e| e.name.as_str().to_string()).as_deref() {
            Some("path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon") => self.shape(n, st).is_none_or(|p| p.verbs.is_empty()),
            Some("image") => self.own_box(n, st).is_none_or(|b| !(b.w > 0.0 && b.h > 0.0)),
            _ => false,
        }
    }

    /// Transformacion propia: `translate`, `rotate`, `scale` y `transform`, alrededor de su
    /// origen. Sin `transform` en las hojas vale la del atributo.
    fn own_transform(&self, n: NodeId) -> Transform {
        let mut budget = MAX_SVG_ITEMS;
        // Los valores heredados salen del estilo computado, sin pasar por los antecesores.
        self.transform_in(n, &mut |stroked| self.local_box(n, &self.state_from(n, &State::new(Color::BLACK), true), stroked, 0, &mut budget))
    }

    /// Como [`Self::own_transform`], con la caja del propio elemento (la de `fill-box` o, con
    /// `true`, la de `stroke-box`) a cargo de quien llama.
    fn transform_in(&self, n: NodeId, object: &mut dyn FnMut(bool) -> Option<Rect>) -> Transform {
        let computed = self.computed(n);
        let css = computed.as_deref().map(|s| &s.effects);
        let attribute = match css {
            Some(e) if !e.transform.is_none() => None,
            _ => self.prop(n, "transform").map(|v| parse_transform(&v)).filter(|m| !m.is_identity()),
        };
        let moves = |e: &rsm_css::Effects| {
            !(e.transform.is_none() && e.translate.0.is_none() && e.rotate.0.is_none() && e.scale.0.is_none() && e.offset_path.is_none())
        };
        if attribute.is_none() && !css.is_some_and(|e| moves(e)) {
            return Transform::IDENTITY;
        }
        // La caja a la que se refieren el origen y los porcentajes (`transform-box`): la de la
        // geometria del elemento, con o sin su trazo, o la de la vista. Sin caja CSS,
        // `content-box` es `fill-box` y `border-box` es `stroke-box`.
        let reference = match css.map(|e| e.transform_box) {
            Some(TransformBox::FillBox | TransformBox::ContentBox) => object(false).unwrap_or_default(),
            Some(TransformBox::StrokeBox | TransformBox::BorderBox) => object(true).unwrap_or_default(),
            _ => Rect::new(0.0, 0.0, self.view.0, self.view.1),
        };
        let origin = css.map(|e| (reference.x + e.transform_origin.x.resolve(reference.w), reference.y + e.transform_origin.y.resolve(reference.h)));
        let mut m = IDENTITY;
        if let (Some(e), Some(origin)) = (css, origin) {
            for op in [&e.translate.0, &e.rotate.0, &e.scale.0].into_iter().flatten() {
                m = multiply(&m, &op.to_matrix(reference.w, reference.h));
            }
            if let Some(motion) = self.motion(e, (reference.w, reference.h)) {
                m = multiply(&m, &e.offset_anchor.on_path(motion, (reference.x, reference.y, reference.w, reference.h), origin));
            }
            m = multiply(&m, &e.transform.to_matrix(reference.w, reference.h));
        }
        let mut m = Transform::new(m[0], m[1], m[4], m[5], m[12], m[13]);
        if let Some(a) = attribute {
            m = m.pre(&a);
        }
        // Un desplazamiento es el mismo se gire donde se gire.
        if (m.a, m.b, m.c, m.d) == (1.0, 0.0, 0.0, 1.0) {
            return m;
        }
        // Un SVG sin hojas solo tiene el atributo.
        let (x, y) = origin.unwrap_or_else(|| self.prop(n, "transform-origin").map_or((0.0, 0.0), |v| origin_attribute(&v, self.view)));
        Transform::translate(x, y).pre(&m).pre(&Transform::translate(-x, -y))
    }

    /// El sitio de un elemento en su `offset-path`, en las coordenadas de la vista.
    fn motion(&self, e: &rsm_css::Effects, element: (f32, f32)) -> Option<((f32, f32), f32)> {
        if e.offset_path.is_none() {
            return None;
        }
        let track = e.offset_path.url().and_then(|u| u.strip_prefix('#')).and_then(|id| {
            let shape = self.doc.element(self.ids.get(id)?)?;
            Track::from_svg_shape(&shape.name.to_string(), |a| shape.attr(a))
        });
        let frame = Placement { size: self.view, radii: [(0.0, 0.0); 4], at: (0.0, 0.0), element };
        e.offset_path.locate(&e.offset_distance, e.offset_rotate, &e.offset_position, &frame, track.as_ref())
    }

    fn reference(&mut self, n: NodeId, st: &State, depth: usize) {
        let dim = |s: &Self, a: &str, base: f32| s.prop(n, a).and_then(|v| length(&v, base, st.font_size));
        let size = (dim(self, "width", self.view.0), dim(self, "height", self.view.1));
        let (x, y) = (self.len(n, "x", self.view.0, st.font_size), self.len(n, "y", self.view.1, st.font_size));
        let host = self.push(Transform::translate(x, y));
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
                file: self.shared.map(|s| (s, sprite.url.clone())),
                pics: std::mem::take(&mut self.pics),
                host: self.host,
            };
            if let Some(target) = r.ids.get(id) {
                r.instance(target, st, size, depth);
            }
            (self.out, self.items, self.pics) = (r.out, r.items, r.pics);
        }
        self.pop(host);
    }

    /// Archivo ya cargado e identificador de un `href` a otro documento.
    fn external(&self, n: NodeId) -> Option<(Rc<sprites::Sprite>, &'a str)> {
        let (shared, href) = (self.shared?, self.href_text(n)?);
        let (file, id) = href.split_once('#').filter(|(f, i)| !f.is_empty() && !i.is_empty())?;
        let url = shared.base().join(file).ok()?;
        Some((shared.sprites().borrow_mut().get(url.as_str())?, id))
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
            "path" => p = parse_path(&self.path_data(n)?),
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

    /// El texto de la propiedad `d` de un `<path>`, o el de su atributo.
    fn path_data(&self, n: NodeId) -> Option<String> {
        let declared = self.computed(n).filter(|s| s.declares(LonghandId::svg_d));
        match declared.as_ref().map(|s| s.get(LonghandId::svg_d)) {
            Some(PropertyValue::svg_d(data @ PathData::Path(_))) => {
                let mut text = String::new();
                data.write_data(&mut text);
                Some(text)
            }
            Some(_) => None,
            None => self.doc.attr(n, "d").map(str::to_string),
        }
    }

    fn paint_path(&mut self, n: NodeId, p: Path, st: &State, depth: usize) {
        let rule = if st.even_odd { FillRule::EvenOdd } else { FillRule::NonZero };
        for step in st.order {
            match step {
                0 => self.fill(&p, st, rule, depth),
                1 => self.stroke(&p, st, depth),
                _ => self.markers(n, &p, st, depth),
            }
        }
    }

    /// Recorte `url(#id)`, como un solo trazado.
    fn clip(&self, v: &str, target: NodeId, st: &State, depth: usize) -> Option<(Path, FillRule)> {
        let c = self.ids.get(&reference_id(v)?)?;
        self.doc.element(c).filter(|e| e.name == *"clipPath")?;
        let mut t = self.own_transform(c);
        if self.doc.attr(c, "clipPathUnits") == Some("objectBoundingBox") {
            let b = self.own_box(target, st)?;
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
}

/// `paint-order`: lo que nombra va primero, en ese orden; lo demas, detras en el de siempre.
fn paint_order(v: &str) -> [u8; 3] {
    let named = v.split_ascii_whitespace().filter_map(|w| match w {
        "fill" => Some(0),
        "stroke" => Some(1),
        "markers" => Some(2),
        _ => None,
    });
    let mut order = Vec::with_capacity(3);
    for step in named.chain([0, 1, 2]) {
        if !order.contains(&step) {
            order.push(step);
        }
    }
    [order[0], order[1], order[2]]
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
