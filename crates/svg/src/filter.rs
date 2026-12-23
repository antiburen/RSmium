//! `filter`: las funciones de CSS y los `<filter>` que cita, que pasan a ser grafos de rsm-gfx en
//! las coordenadas del elemento. Con una primitiva que no se sabe hacer (`feImage`, `feTile`,
//! `feTurbulence`, `feDisplacementMap`, `feConvolveMatrix` y las de luz) el `<filter>` no se
//! aplica: el elemento se pinta sin el.

use crate::props::{length, parse_color_in, reference_id};
use crate::{Hidden, Renderer, State, util};
use rsm_css::values::FilterOp;
use rsm_css::{ComputedStyle, DeclarationBlock, ParseOptions, PropertyValue, StyleEngine, Value};
use rsm_dom::{Document, Namespace, NodeId};
use rsm_gfx::filter::{Graph, Input, MAX_STEPS, Porter, Primitive, Step};
use rsm_gfx::{BlendMode, Color, Filter, Point, Rect};
use rsm_text::TextShaper;

/// Cuantos `href` de un `<filter>` a otro se siguen.
const MAX_CHAIN: usize = 8;
/// Funciones de una lista `filter` que cuentan.
const MAX_FUNCTIONS: usize = 32;

/// Las cifras de un `<filter>` se acotan: la lista de dibujo no admite otras.
fn bounded(v: f32) -> f32 {
    if v.is_finite() { v.clamp(-1.0e6, 1.0e6) } else { 0.0 }
}

/// Una capa de un `filter`.
pub enum Stage {
    Graph(Graph),
    Functions(Vec<Filter>),
}

/// Lo que da un `url()` de `filter`.
pub enum Reference {
    Graph(Graph),
    /// El filtro no deja ver nada.
    Nothing,
    /// No apunta a un `<filter>` que se sepa aplicar: como si no estuviera.
    Ignored,
}

/// El `<filter>` `id` para un elemento HTML cuya caja de borde mide `size`, en px desde su
/// esquina. Es su caja de referencia, como dice la norma: lo que se sale de ella no la agranda.
pub fn html_filter(doc: &Document, styles: Option<(&StyleEngine, &Hidden)>, shaper: &TextShaper, id: &str, (w, h): (f32, f32)) -> Reference {
    let r = Renderer::detached(doc, styles, shaper, (w, h));
    let Some(node) = r.ids.get(id).filter(|n| r.is_filter(*n)) else { return Reference::Ignored };
    let state = r.inherited_state(node);
    r.graph(node, Some(Rect::new(0.0, 0.0, w, h)), &state)
}

/// Reune en capas una lista de `filter`: `function` traduce las funciones de CSS y `reference`
/// da lo de cada `url(#id)`. `None` si no se ve nada.
pub fn stages(list: &[FilterOp], function: impl Fn(&FilterOp) -> Option<Filter>, mut reference: impl FnMut(&str) -> Reference) -> Option<Vec<Stage>> {
    let mut out = Vec::new();
    for op in list.iter().take(MAX_FUNCTIONS) {
        if let FilterOp::Url(u) = op {
            // Solo los del propio documento.
            let Some(id) = reference_id(&format!("url({})", u.url)) else { continue };
            match reference(&id) {
                Reference::Graph(g) => out.push(Stage::Graph(g)),
                Reference::Nothing => return None,
                Reference::Ignored => {}
            }
        } else if let Some(f) = function(op) {
            match out.last_mut() {
                Some(Stage::Functions(v)) => v.push(f),
                _ => out.push(Stage::Functions(vec![f])),
            }
        }
    }
    Some(out)
}

/// La lista de `filter` de un valor suelto (atributo de un elemento sin estilo calculado).
fn parse_list(value: &str) -> Vec<FilterOp> {
    if value.contains([';', '}']) {
        return Vec::new();
    }
    let block = DeclarationBlock::parse(&format!("filter:{value}"), &ParseOptions::default());
    match block.declarations().first().map(|d| &d.value) {
        Some(Value::Parsed(PropertyValue::filter(list))) => list.iter().take(MAX_FUNCTIONS).cloned().collect(),
        _ => Vec::new(),
    }
}

/// Las funciones que no citan un `<filter>`; `current` es el `currentColor` del elemento.
fn function(op: &FilterOp, computed: Option<&ComputedStyle>, current: Color) -> Option<Filter> {
    Some(match op {
        FilterOp::Blur(v) => Filter::Blur(*v),
        FilterOp::Brightness(v) => Filter::Brightness(*v),
        FilterOp::Contrast(v) => Filter::Contrast(*v),
        FilterOp::Grayscale(v) => Filter::Grayscale(*v),
        FilterOp::HueRotate(v) => Filter::HueRotate(*v),
        FilterOp::Invert(v) => Filter::Invert(*v),
        FilterOp::Opacity(v) => Filter::Opacity(*v),
        FilterOp::Saturate(v) => Filter::Saturate(*v),
        FilterOp::Sepia(v) => Filter::Sepia(*v),
        FilterOp::DropShadow(d) => Filter::DropShadow {
            offset: Point::new(d.x, d.y),
            blur: d.blur / 2.0,
            color: match computed {
                Some(c) => util::color(c.resolve_color(&d.color)),
                None if matches!(d.color, rsm_css::Color::Current) => current,
                None => util::color(d.color.resolve(rsm_css::AbsColor::BLACK)),
            },
        },
        FilterOp::Url(_) => return None,
    })
}

fn numbers(text: &str) -> Vec<f32> {
    text.split(|c: char| c == ',' || c.is_ascii_whitespace()).filter(|x| !x.is_empty()).take(256).map_while(|x| x.parse().ok().map(bounded)).collect()
}

/// Matriz de `feColorMatrix`; con valores que no valen, la identidad.
fn color_matrix(kind: &str, values: Option<&str>) -> Box<[f32; 20]> {
    let mut m = Box::new([0.0; 20]);
    (m[0], m[6], m[12], m[18]) = (1.0, 1.0, 1.0, 1.0);
    let values = values.map(numbers);
    let mut colors = |c: [f32; 9]| {
        for row in 0..3 {
            m[row * 5..row * 5 + 3].copy_from_slice(&c[row * 3..row * 3 + 3]);
        }
    };
    match kind {
        "saturate" => {
            let s = values.and_then(|v| v.first().copied()).unwrap_or(1.0);
            colors([
                0.213 + 0.787 * s,
                0.715 - 0.715 * s,
                0.072 - 0.072 * s,
                0.213 - 0.213 * s,
                0.715 + 0.285 * s,
                0.072 - 0.072 * s,
                0.213 - 0.213 * s,
                0.715 - 0.715 * s,
                0.072 + 0.928 * s,
            ]);
        }
        "hueRotate" => {
            let (s, c) = values.and_then(|v| v.first().copied()).unwrap_or(0.0).to_radians().sin_cos();
            colors([
                0.213 + 0.787 * c - 0.213 * s,
                0.715 - 0.715 * c - 0.715 * s,
                0.072 - 0.072 * c + 0.928 * s,
                0.213 - 0.213 * c + 0.143 * s,
                0.715 + 0.285 * c + 0.140 * s,
                0.072 - 0.072 * c - 0.283 * s,
                0.213 - 0.213 * c - 0.787 * s,
                0.715 - 0.715 * c + 0.715 * s,
                0.072 + 0.928 * c + 0.072 * s,
            ]);
        }
        "luminanceToAlpha" => {
            *m = [0.0; 20];
            m[15..18].copy_from_slice(&[0.2125, 0.7154, 0.0721]);
        }
        _ => {
            if let Some(v) = values.filter(|v| v.len() == 20) {
                m.copy_from_slice(&v);
            }
        }
    }
    m
}

impl Renderer<'_> {
    /// Las capas del `filter` del elemento `n`, en el orden en que se aplican. `None` si no
    /// dejan ver nada.
    pub(super) fn filter_stages(&mut self, n: NodeId, computed: Option<&ComputedStyle>, st: &State, depth: usize) -> Option<Vec<Stage>> {
        let list = match computed {
            Some(c) => c.effects.filter.iter().take(MAX_FUNCTIONS).cloned().collect(),
            None => self.prop(n, "filter").map_or_else(Vec::new, |v| parse_list(&v)),
        };
        stages(
            &list,
            |op| function(op, computed, st.color),
            |id| {
                let Some(target) = self.ids.get(id).filter(|f| self.is_filter(*f)) else { return Reference::Ignored };
                let bbox = self.object_box(n, st, depth);
                let state = self.inherited_state(target);
                self.graph(target, bbox, &state)
            },
        )
    }

    fn is_filter(&self, n: NodeId) -> bool {
        self.doc.element(n).is_some_and(|e| e.namespace == Namespace::Svg && e.name == *"filter")
    }

    /// El grafo del elemento `<filter>` sobre algo con la caja `bbox`.
    fn graph(&self, filter: NodeId, bbox: Option<Rect>, st: &State) -> Reference {
        // Lo que un `<filter>` no dice lo toma del que cite con `href`.
        let mut chain = vec![filter];
        while chain.len() < MAX_CHAIN
            && let Some(next) = chain.last().and_then(|n| self.href(*n))
            && self.is_filter(next)
            && !chain.contains(&next)
        {
            chain.push(next);
        }
        let attr = |name: &str| chain.iter().find_map(|n| self.doc.attr(*n, name)).map(str::trim);
        let region_by_box = attr("filterUnits") != Some("userSpaceOnUse");
        let by_box = attr("primitiveUnits") == Some("objectBoundingBox");
        let sized = bbox.filter(|b| b.w > 0.0 && b.h > 0.0);
        if (region_by_box || by_box) && sized.is_none() {
            return Reference::Nothing;
        }
        let bbox = sized.unwrap_or_default();
        let (vw, vh) = self.view;
        // Posicion (con `from`) o medida en un eje.
        let along = |text: Option<&str>, obb: bool, (from, size, view): (f32, f32, f32)| -> Option<f32> {
            let text = text?;
            let v = if obb { length(text, 1.0, 1.0).map(|v| from + v * size) } else { length(text, view, st.font_size) };
            v.map(bounded)
        };
        // De partida, un 10 % mas que la caja o que el viewport por cada lado.
        let edge = |name: &str, fraction: f32, axis: (f32, f32, f32)| {
            along(attr(name), region_by_box, axis).unwrap_or(if region_by_box { axis.0 + fraction * axis.1 } else { fraction * axis.2 })
        };
        let region = Rect::new(
            edge("x", -0.1, (bbox.x, bbox.w, vw)),
            edge("y", -0.1, (bbox.y, bbox.h, vh)),
            edge("width", 1.2, (0.0, bbox.w, vw)),
            edge("height", 1.2, (0.0, bbox.h, vh)),
        );
        if !(region.w > 0.0 && region.h > 0.0) {
            return Reference::Nothing;
        }
        let primitive = |c: &NodeId| self.doc.element(*c).is_some_and(|e| e.namespace == Namespace::Svg && e.name.as_str().starts_with("fe"));
        // Sin primitivas no se ve nada.
        let Some(content) = chain.iter().find(|n| self.doc.children(**n).any(|c| primitive(&c))) else { return Reference::Nothing };
        let unit = if by_box { (bbox.w, bbox.h) } else { (1.0, 1.0) };
        let mut steps: Vec<Step> = Vec::new();
        let mut names: Vec<(&str, u16)> = Vec::new();
        for c in self.doc.children(*content).filter(primitive) {
            if steps.len() >= MAX_STEPS {
                return Reference::Ignored;
            }
            let previous = steps.len().checked_sub(1).map_or(Input::Source, |i| Input::Step(i as u16));
            let input = |n: NodeId, name: &str| match self.doc.attr(n, name).map(str::trim) {
                Some("SourceGraphic") => Input::Source,
                Some("SourceAlpha") => Input::SourceAlpha,
                Some(v) => names.iter().rev().find(|x| x.0 == v).map_or(previous, |x| Input::Step(x.1)),
                None => previous,
            };
            let Some(primitive) = self.primitive(c, &input, unit, st) else { return Reference::Ignored };
            // Sin decir otra cosa, un resultado ocupa lo que ocupan sus entradas.
            let inputs = primitive.inputs();
            let of = |i: &Input| match i {
                Input::Step(s) => steps.get(usize::from(*s)).map_or(region, |s| s.area),
                _ => region,
            };
            let mut area = inputs.iter().map(of).reduce(union).unwrap_or(region);
            let own = |name: &str, axis: (f32, f32, f32)| along(self.doc.attr(c, name).map(str::trim), by_box, axis);
            area.x = own("x", (bbox.x, bbox.w, vw)).unwrap_or(area.x);
            area.y = own("y", (bbox.y, bbox.h, vh)).unwrap_or(area.y);
            area.w = own("width", (0.0, bbox.w, vw)).unwrap_or(area.w).max(0.0);
            area.h = own("height", (0.0, bbox.h, vh)).unwrap_or(area.h).max(0.0);
            if let Some(name) = self.doc.attr(c, "result").map(str::trim).filter(|v| !v.is_empty()) {
                names.push((name, steps.len() as u16));
            }
            steps.push(Step { primitive, area, linear: self.linear(c) });
        }
        Reference::Graph(Graph { region, steps })
    }

    /// `color-interpolation-filters`, que se hereda; de partida, lineal.
    fn linear(&self, n: NodeId) -> bool {
        let mut node = Some(n);
        for _ in 0..64 {
            let Some(m) = node else { break };
            if let Some(v) = self.prop_in(m, "color-interpolation-filters", true).filter(|v| v.trim() != "inherit") {
                return v.trim().eq_ignore_ascii_case("linearrgb");
            }
            node = self.doc.get(m).and_then(|x| x.parent());
        }
        true
    }

    fn flood(&self, n: NodeId, st: &State) -> Color {
        let color = self.prop(n, "flood-color").and_then(|v| parse_color_in(&v, st.color, st.dark)).unwrap_or(Color::BLACK);
        let alpha = self.prop(n, "flood-opacity").and_then(|v| crate::props::opacity(&v)).unwrap_or(1.0);
        Color::rgba(color.r, color.g, color.b, (f32::from(color.a) * alpha + 0.5) as u8)
    }

    /// Una primitiva, o `None` si no se sabe hacer. `unit` multiplica sus medidas.
    fn primitive(&self, n: NodeId, input: &dyn Fn(NodeId, &str) -> Input, unit: (f32, f32), st: &State) -> Option<Primitive> {
        let text = |name: &str| self.doc.attr(n, name).map(str::trim);
        let number = |name: &str, default: f32| text(name).and_then(|v| v.parse().ok()).map(bounded).unwrap_or(default);
        // `x [y]`: con uno, vale para los dos ejes.
        let pair = |name: &str, default: f32| {
            let v = text(name).map(numbers).unwrap_or_default();
            let x = v.first().copied().unwrap_or(default);
            (x, v.get(1).copied().unwrap_or(x))
        };
        let children =
            |tag: &'static str| self.doc.children(n).filter(move |c| self.doc.element(*c).is_some_and(|e| e.namespace == Namespace::Svg && e.name == *tag));
        let first = || input(n, "in");
        let both = || (input(n, "in"), input(n, "in2"));
        let name = self.doc.element(n)?.name.as_str().to_string();
        Some(match name.as_str() {
            "feFlood" => Primitive::Flood(self.flood(n, st)),
            "feGaussianBlur" => {
                let (x, y) = pair("stdDeviation", 0.0);
                Primitive::Blur { input: first(), x: (x * unit.0).max(0.0), y: (y * unit.1).max(0.0) }
            }
            "feOffset" => Primitive::Offset { input: first(), dx: number("dx", 0.0) * unit.0, dy: number("dy", 0.0) * unit.1 },
            "feDropShadow" => {
                let (x, y) = pair("stdDeviation", 2.0);
                Primitive::DropShadow {
                    input: first(),
                    offset: Point::new(number("dx", 2.0) * unit.0, number("dy", 2.0) * unit.1),
                    x: (x * unit.0).max(0.0),
                    y: (y * unit.1).max(0.0),
                    color: self.flood(n, st),
                }
            }
            "feColorMatrix" => Primitive::Matrix { input: first(), m: color_matrix(text("type").unwrap_or("matrix"), text("values")) },
            "feComponentTransfer" => {
                let mut tables = Box::new([[0u8; 256]; 4]);
                for (table, tag) in tables.iter_mut().zip(["feFuncR", "feFuncG", "feFuncB", "feFuncA"]) {
                    let function = children(tag).last();
                    *table = self.transfer_table(function);
                }
                Primitive::Transfer { input: first(), tables }
            }
            "feMorphology" => {
                let (x, y) = pair("radius", 0.0);
                Primitive::Morphology { input: first(), dilate: text("operator") == Some("dilate"), x: x * unit.0, y: y * unit.1 }
            }
            "feMerge" => Primitive::Merge(children("feMergeNode").take(MAX_STEPS).map(|c| input(c, "in")).collect()),
            "feBlend" => {
                let (top, bottom) = both();
                let mode = text("mode").and_then(blend_mode).unwrap_or(BlendMode::Normal);
                Primitive::Blend { top, bottom, mode }
            }
            "feComposite" => {
                let (top, bottom) = both();
                let operator = match text("operator") {
                    Some("arithmetic") => {
                        let k = [number("k1", 0.0), number("k2", 0.0), number("k3", 0.0), number("k4", 0.0)];
                        return Some(Primitive::Arithmetic { top, bottom, k });
                    }
                    Some("in") => Porter::In,
                    Some("out") => Porter::Out,
                    Some("atop") => Porter::Atop,
                    Some("xor") => Porter::Xor,
                    Some("lighter") => Porter::Lighter,
                    _ => Porter::Over,
                };
                Primitive::Composite { top, bottom, operator }
            }
            _ => return None,
        })
    }

    /// Tabla de una `feFunc*`; sin ella, la identidad.
    fn transfer_table(&self, function: Option<NodeId>) -> [u8; 256] {
        let text = |name: &str| function.and_then(|f| self.doc.attr(f, name)).map(str::trim);
        let number = |name: &str, default: f32| text(name).and_then(|v| v.parse().ok()).map(bounded).unwrap_or(default);
        let kind = text("type").unwrap_or("identity");
        let values = text("tableValues").map(numbers).unwrap_or_default();
        let (slope, intercept) = (number("slope", 1.0), number("intercept", 0.0));
        let (amplitude, exponent, offset) = (number("amplitude", 1.0), number("exponent", 1.0), number("offset", 0.0));
        std::array::from_fn(|i| {
            let c = i as f32 / 255.0;
            let v = match (kind, values.as_slice()) {
                ("table", [only]) => *only,
                ("table", [.., last]) => {
                    let n = values.len() - 1;
                    let k = ((c * n as f32) as usize).min(n - 1);
                    if i == 255 { *last } else { values[k] + (c * n as f32 - k as f32) * (values[k + 1] - values[k]) }
                }
                ("discrete", [_, ..]) => values[((c * values.len() as f32) as usize).min(values.len() - 1)],
                ("linear", _) => slope * c + intercept,
                ("gamma", _) => amplitude * c.powf(exponent) + offset,
                _ => c,
            };
            (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
        })
    }
}

fn blend_mode(name: &str) -> Option<BlendMode> {
    use BlendMode as M;
    Some(match name {
        "normal" => M::Normal,
        "multiply" => M::Multiply,
        "screen" => M::Screen,
        "overlay" => M::Overlay,
        "darken" => M::Darken,
        "lighten" => M::Lighten,
        "color-dodge" => M::ColorDodge,
        "color-burn" => M::ColorBurn,
        "hard-light" => M::HardLight,
        "soft-light" => M::SoftLight,
        "difference" => M::Difference,
        "exclusion" => M::Exclusion,
        "hue" => M::Hue,
        "saturation" => M::Saturation,
        "color" => M::Color,
        "luminosity" => M::Luminosity,
        _ => return None,
    })
}

fn union(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect::new(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_matrices() {
        let identity = color_matrix("matrix", Some("1 2 3"));
        assert_eq!((identity[0], identity[1], identity[18]), (1.0, 0.0, 1.0));
        let gray = color_matrix("saturate", Some("0"));
        assert_eq!((gray[0], gray[5], gray[10]), (0.213, 0.213, 0.213));
        let alpha = color_matrix("luminanceToAlpha", None);
        assert_eq!((alpha[0], alpha[15], alpha[18]), (0.0, 0.2125, 0.0));
    }

    #[test]
    fn a_list_of_functions_from_an_attribute() {
        let list = parse_list("url(#a) blur(2px)");
        assert!(matches!(list.as_slice(), [FilterOp::Url(_), FilterOp::Blur(_)]), "{list:?}");
        assert!(parse_list("nonsense").is_empty());
        assert!(parse_list("blur(1px); fill: red").is_empty());
    }
}
