//! CSSOM de las declaraciones: `element.style`, `style` de las reglas, `getComputedStyle` y
//! `CSS`. Las hojas y las reglas estan en `rules`.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::exc::dom_err;
use crate::obj::ObjData;
use crate::rules::{ItemMut, ItemRef, RuleNode};
use rsm_css::{CssRule, DeclarationBlock, FontFaceRule, LonghandId, ParseOptions, PropertyId, ShorthandId};
use rsm_dom::NodeId;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::borrow::Cow;
use std::rc::{Rc, Weak};
use std::sync::OnceLock;

#[derive(Clone)]
#[doc(hidden)] // interno de rsm-webapi
pub enum StyleData {
    Inline(NodeId),
    Computed {
        node: NodeId,
        pseudo: Option<String>,
        /// La ventana del elemento, si no es la que llamo: otro documento del mismo origen.
        window: Option<Weak<Cx>>,
    },
    /// `style` de una regla o de un fotograma.
    Rule(Rc<RuleNode>),
    /// `style` de `@font-face`: descriptores, no propiedades.
    Descriptors(Rc<RuleNode>),
}

/// Descriptores de `@font-face`.
const DESCRIPTORS: [&str; 14] = [
    "ascent-override",
    "descent-override",
    "font-display",
    "font-family",
    "font-feature-settings",
    "font-language-override",
    "font-named-instance",
    "font-stretch",
    "font-style",
    "font-variation-settings",
    "font-weight",
    "line-gap-override",
    "src",
    "unicode-range",
];

/// Nombres antiguos sin prefijo que Chrome enumera en `style`.
const ENUMERATED_ALIASES: [&str; 7] =
    ["grid-column-gap", "grid-gap", "grid-row-gap", "page-break-after", "page-break-before", "page-break-inside", "word-wrap"];

/// Los que Chrome no da en `getComputedStyle`.
const NOT_COMPUTED: [&str; 3] = ["background-position-x", "background-position-y", "border-spacing"];

/// Nombres `-webkit-` que Chrome enumera en `style`; se ofrecen los que se entienden.
const WEBKIT_ENUMERATED: [&str; 151] = [
    "-webkit-align-content",
    "-webkit-align-items",
    "-webkit-align-self",
    "-webkit-animation",
    "-webkit-animation-delay",
    "-webkit-animation-direction",
    "-webkit-animation-duration",
    "-webkit-animation-fill-mode",
    "-webkit-animation-iteration-count",
    "-webkit-animation-name",
    "-webkit-animation-play-state",
    "-webkit-animation-timing-function",
    "-webkit-app-region",
    "-webkit-appearance",
    "-webkit-backface-visibility",
    "-webkit-background-clip",
    "-webkit-background-origin",
    "-webkit-background-size",
    "-webkit-border-after",
    "-webkit-border-after-color",
    "-webkit-border-after-style",
    "-webkit-border-after-width",
    "-webkit-border-before",
    "-webkit-border-before-color",
    "-webkit-border-before-style",
    "-webkit-border-before-width",
    "-webkit-border-bottom-left-radius",
    "-webkit-border-bottom-right-radius",
    "-webkit-border-end",
    "-webkit-border-end-color",
    "-webkit-border-end-style",
    "-webkit-border-end-width",
    "-webkit-border-horizontal-spacing",
    "-webkit-border-image",
    "-webkit-border-radius",
    "-webkit-border-start",
    "-webkit-border-start-color",
    "-webkit-border-start-style",
    "-webkit-border-start-width",
    "-webkit-border-top-left-radius",
    "-webkit-border-top-right-radius",
    "-webkit-border-vertical-spacing",
    "-webkit-box-align",
    "-webkit-box-decoration-break",
    "-webkit-box-direction",
    "-webkit-box-flex",
    "-webkit-box-ordinal-group",
    "-webkit-box-orient",
    "-webkit-box-pack",
    "-webkit-box-reflect",
    "-webkit-box-shadow",
    "-webkit-box-sizing",
    "-webkit-clip-path",
    "-webkit-column-break-after",
    "-webkit-column-break-before",
    "-webkit-column-break-inside",
    "-webkit-column-count",
    "-webkit-column-gap",
    "-webkit-column-rule",
    "-webkit-column-rule-color",
    "-webkit-column-rule-style",
    "-webkit-column-rule-width",
    "-webkit-column-span",
    "-webkit-column-width",
    "-webkit-columns",
    "-webkit-filter",
    "-webkit-flex",
    "-webkit-flex-basis",
    "-webkit-flex-direction",
    "-webkit-flex-flow",
    "-webkit-flex-grow",
    "-webkit-flex-shrink",
    "-webkit-flex-wrap",
    "-webkit-font-feature-settings",
    "-webkit-font-smoothing",
    "-webkit-hyphenate-character",
    "-webkit-justify-content",
    "-webkit-line-break",
    "-webkit-line-clamp",
    "-webkit-locale",
    "-webkit-logical-height",
    "-webkit-logical-width",
    "-webkit-margin-after",
    "-webkit-margin-before",
    "-webkit-margin-end",
    "-webkit-margin-start",
    "-webkit-mask",
    "-webkit-mask-box-image",
    "-webkit-mask-box-image-outset",
    "-webkit-mask-box-image-repeat",
    "-webkit-mask-box-image-slice",
    "-webkit-mask-box-image-source",
    "-webkit-mask-box-image-width",
    "-webkit-mask-clip",
    "-webkit-mask-composite",
    "-webkit-mask-image",
    "-webkit-mask-origin",
    "-webkit-mask-position",
    "-webkit-mask-position-x",
    "-webkit-mask-position-y",
    "-webkit-mask-repeat",
    "-webkit-mask-size",
    "-webkit-max-logical-height",
    "-webkit-max-logical-width",
    "-webkit-min-logical-height",
    "-webkit-min-logical-width",
    "-webkit-opacity",
    "-webkit-order",
    "-webkit-padding-after",
    "-webkit-padding-before",
    "-webkit-padding-end",
    "-webkit-padding-start",
    "-webkit-perspective",
    "-webkit-perspective-origin",
    "-webkit-perspective-origin-x",
    "-webkit-perspective-origin-y",
    "-webkit-print-color-adjust",
    "-webkit-rtl-ordering",
    "-webkit-ruby-position",
    "-webkit-shape-image-threshold",
    "-webkit-shape-margin",
    "-webkit-shape-outside",
    "-webkit-tap-highlight-color",
    "-webkit-text-combine",
    "-webkit-text-decorations-in-effect",
    "-webkit-text-emphasis",
    "-webkit-text-emphasis-color",
    "-webkit-text-emphasis-position",
    "-webkit-text-emphasis-style",
    "-webkit-text-fill-color",
    "-webkit-text-orientation",
    "-webkit-text-security",
    "-webkit-text-size-adjust",
    "-webkit-text-stroke",
    "-webkit-text-stroke-color",
    "-webkit-text-stroke-width",
    "-webkit-transform",
    "-webkit-transform-origin",
    "-webkit-transform-origin-x",
    "-webkit-transform-origin-y",
    "-webkit-transform-origin-z",
    "-webkit-transform-style",
    "-webkit-transition",
    "-webkit-transition-delay",
    "-webkit-transition-duration",
    "-webkit-transition-property",
    "-webkit-transition-timing-function",
    "-webkit-user-drag",
    "-webkit-user-modify",
    "-webkit-user-select",
    "-webkit-writing-mode",
];

/// `for (nombre in elemento.style)`: lo que se entiende de lo que enumera Chrome, en camelCase y
/// en su orden.
fn style_names() -> &'static [String] {
    static NAMES: OnceLock<Vec<String>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let longhands = LonghandId::ALL.iter().map(|l| l.name()).filter(|n| !n.starts_with("-webkit-"));
        let shorthands = ShorthandId::ALL.iter().map(|s| s.name()).filter(|n| !n.starts_with("-webkit-"));
        let webkit = WEBKIT_ENUMERATED.iter().copied().filter(|n| PropertyId::parse(n).is_some());
        let names = longhands.chain(shorthands).chain(ENUMERATED_ALIASES).chain(webkit);
        let mut all: Vec<String> = names.map(kebab_to_camel).collect();
        all.sort_unstable();
        all.dedup();
        all
    })
}

/// Las propiedades de `getComputedStyle`, en el orden de Chrome: las propias y luego las
/// `-webkit-`, cada grupo ordenado.
fn computed_names() -> &'static [&'static str] {
    static NAMES: OnceLock<Vec<&'static str>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let longhands = LonghandId::ALL.iter().map(|l| l.name()).filter(|n| !NOT_COMPUTED.contains(n));
        let mut all: Vec<&'static str> = longhands.collect();
        all.sort_unstable_by_key(|n| (n.starts_with('-'), *n));
        all.dedup();
        all
    })
}

/// `margin-top` -> `marginTop`; `-webkit-mask` -> `webkitMask`.
fn kebab_to_camel(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut upper = false;
    for c in name.trim_start_matches('-').chars() {
        match c {
            '-' => upper = true,
            c => {
                out.push(if upper { c.to_ascii_uppercase() } else { c });
                upper = false;
            }
        }
    }
    out
}

/// `fontSize` -> `font-size`.
fn camel_to_kebab(name: &str) -> String {
    if name.starts_with("--") {
        return name.to_string();
    }
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    if out.starts_with("webkit-") {
        out.insert(0, '-');
    }
    if out == "css-float" {
        return "float".into();
    }
    out
}

fn style_data(cx: &Cx, rt: &Runtime, v: Value) -> Option<StyleData> {
    let d = cx.obj_data(rt, v)?;
    cx.s.borrow().objs.get(d)?.area::<StyleData>().cloned()
}
fn this_style(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<StyleData> {
    match style_data(cx, rt, call.this) {
        Some(s) => Ok(s),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

fn opts(cx: &Cx) -> ParseOptions {
    ParseOptions { quirks: cx.doc().quirks_mode == rsm_dom::QuirksMode::Quirks, base: Some(crate::page::base_url(cx).as_str().into()) }
}

/// Bloques `style` guardados como maximo, y el tamaño maximo de cada uno: el texto y las
/// declaraciones (`all` son mas de trescientas en diez bytes).
const MAX_CACHED_INLINE: usize = 64;
const MAX_CACHED_INLINE_BYTES: usize = 1024;
const MAX_CACHED_DECLARATIONS: usize = 64;

/// Sin comillas, escapes ni `url` no se puede citar otro recurso: el texto se analiza igual con
/// cualquier URL base, que entonces no hace falta calcular.
fn base_free(text: &str) -> bool {
    !text.bytes().any(|b| matches!(b, b'"' | b'\'' | b'\\')) && !text.as_bytes().windows(3).any(|w| w.eq_ignore_ascii_case(b"url"))
}

fn quirks(cx: &Cx) -> bool {
    cx.doc().quirks_mode == rsm_dom::QuirksMode::Quirks
}

/// Como [`opts`] para analizar `text`.
fn opts_for(cx: &Cx, text: &str) -> ParseOptions {
    if base_free(text) { ParseOptions { quirks: quirks(cx), base: None } } else { opts(cx) }
}

fn keep_block(cx: &Cx, n: NodeId, text: String, block: Rc<DeclarationBlock>) {
    if text.len() > MAX_CACHED_INLINE_BYTES || block.len() > MAX_CACHED_DECLARATIONS || !base_free(&text) {
        return;
    }
    let entry = (text, quirks(cx), block);
    let mut cache = cx.ex.inline_styles.borrow_mut();
    if cache.len() >= MAX_CACHED_INLINE && !cache.contains_key(&n) {
        cache.clear();
    }
    cache.insert(n, entry);
}

fn inline_block(cx: &Cx, n: NodeId) -> Rc<DeclarationBlock> {
    let applied = cx.with_host(|h, d| h.style_attr_applied(d, n));
    if applied && let Some((text, mode, block)) = cx.ex.inline_styles.borrow().get(&n) {
        let d = cx.doc();
        let now = d.element(n).and_then(|e| e.attributes.iter().find(|a| a.namespace.is_none() && a.name == *"style"));
        if now.map_or("", |a| &a.value) == text && *mode == quirks(cx) {
            return block.clone();
        }
    }
    let text = if applied { crate::domcore::get_attr(&cx.doc(), n, "style") } else { None };
    let text = text.unwrap_or_default();
    let block = Rc::new(DeclarationBlock::parse(&text, &opts_for(cx, &text)));
    if applied {
        keep_block(cx, n, text, block.clone());
    }
    block
}

/// El bloque de una regla o de un fotograma.
fn rule_block(cx: &Cx, node: &Rc<RuleNode>) -> Option<DeclarationBlock> {
    node.read(cx, |i| match i {
        ItemRef::Rule(CssRule::Style(r)) => Some((*r.block).clone()),
        ItemRef::Rule(CssRule::NestedDeclarations(b) | CssRule::Page { block: b, .. }) => Some((**b).clone()),
        ItemRef::Frame(f) => Some((*f.block).clone()),
        ItemRef::Rule(_) => None,
    })
    .flatten()
}

fn set_rule_block(cx: &Cx, node: &Rc<RuleNode>, new: DeclarationBlock) {
    node.write(cx, |i| match i {
        ItemMut::Rule(CssRule::Style(r)) => *r.block_mut() = new,
        ItemMut::Rule(CssRule::NestedDeclarations(b) | CssRule::Page { block: b, .. }) => *b = Rc::new(new),
        ItemMut::Frame(f) => {
            // `!important` no vale dentro de un fotograma.
            let kept = new.declarations().iter().filter(|d| !d.important).cloned().collect();
            f.block = Rc::new(DeclarationBlock::from_declarations(kept));
        }
        ItemMut::Rule(_) => {}
    });
}

fn descriptors(cx: &Cx, node: &Rc<RuleNode>) -> Vec<(Box<str>, Box<str>)> {
    node.read(cx, |i| match i {
        ItemRef::Rule(CssRule::FontFace(f)) => Some(f.descriptors.clone()),
        _ => None,
    })
    .flatten()
    .unwrap_or_default()
}

fn descriptors_text(list: &[(Box<str>, Box<str>)]) -> String {
    let mut out = String::new();
    for (name, value) in list {
        out.push_str(if out.is_empty() { "" } else { " " });
        out.push_str(&format!("{name}: {};", value.trim()));
    }
    out
}

/// Sustituye los descriptores de la regla por los escritos en `text`.
fn set_descriptors(cx: &Cx, node: &Rc<RuleNode>, text: &str) {
    let face = FontFaceRule::parse_descriptors(text, &node.options(cx));
    node.write(cx, |i| {
        if let ItemMut::Rule(rule @ CssRule::FontFace(_)) = i {
            *rule = CssRule::FontFace(face.into());
        }
    });
}

/// Cambia un descriptor (vacio: lo quita); uno que no vale no cambia nada.
fn set_descriptor(cx: &Cx, node: &Rc<RuleNode>, name: &str, value: &str) {
    let value = value.trim();
    let mut list = descriptors(cx, node);
    list.retain(|d| *d.0 != *name);
    if !value.is_empty() {
        list.push((name.into(), value.into()));
    }
    let text = descriptors_text(&list);
    let face = FontFaceRule::parse_descriptors(&text, &node.options(cx));
    let kept = value.is_empty() || (face.descriptors.len() == list.len() && face.descriptors.iter().any(|d| *d.0 == *name && d.1.trim() == value));
    if kept {
        set_descriptors(cx, node, &text);
    }
}

/// Bloque de declaraciones actual del objeto (computado y descriptores: `None`).
fn block_of(cx: &Cx, s: &StyleData) -> Option<Rc<DeclarationBlock>> {
    match s {
        StyleData::Inline(n) => Some(inline_block(cx, *n)),
        StyleData::Rule(node) => rule_block(cx, node).map(Rc::new),
        StyleData::Computed { .. } | StyleData::Descriptors(_) => None,
    }
}
/// El bloque de `s` para cambiarlo, vacio si no tiene. El de un `style` guardado sale de la cache en
/// vez de copiarse, porque escribirlo lo invalida igual, y viene con su texto: quien al final no lo
/// cambie lo devuelve con [`put_back`].
fn block_to_edit(cx: &Cx, s: &StyleData) -> (DeclarationBlock, Option<String>) {
    let block = block_of(cx, s);
    let text = match (s, &block) {
        (StyleData::Inline(n), Some(block)) => {
            cx.ex.inline_styles.borrow_mut().remove(n).filter(|(_, _, kept)| Rc::ptr_eq(kept, block)).map(|(text, _, _)| text)
        }
        _ => None,
    };
    let block = block.map(Rc::unwrap_or_clone).unwrap_or_else(|| DeclarationBlock::parse("", &opts(cx)));
    (block, text)
}
/// Guarda otra vez un bloque de [`block_to_edit`] que no se ha cambiado.
fn put_back(cx: &Cx, s: &StyleData, b: DeclarationBlock, text: Option<String>) {
    if let (StyleData::Inline(n), Some(text)) = (s, text) {
        keep_block(cx, *n, text, Rc::new(b));
    }
}
fn write_block(cx: &Cx, rt: &mut Runtime, s: &StyleData, b: DeclarationBlock) -> Res<()> {
    match s {
        StyleData::Inline(n) => {
            let (text, same) = b.css_text_checked();
            cx.with_host(|h, _| h.cssom_style(*n, &text));
            crate::domcore::set_attribute(cx, rt, *n, None, None, "style", &text)?;
            // Si analizar el atributo daria este mismo bloque, no hace falta volver a hacerlo.
            if same {
                keep_block(cx, *n, text, Rc::new(b));
            }
            Ok(())
        }
        StyleData::Rule(node) => {
            set_rule_block(cx, node, b);
            Ok(())
        }
        StyleData::Descriptors(_) => Ok(()),
        StyleData::Computed { .. } => Err(dom_err(
            cx,
            rt,
            "NoModificationAllowedError",
            "Failed to set a property on 'CSSStyleDeclaration': These styles are computed, and therefore read-only.",
        )),
    }
}

fn css_text(cx: &Cx, s: &StyleData) -> String {
    match s {
        StyleData::Descriptors(node) => descriptors_text(&descriptors(cx, node)),
        _ => block_of(cx, s).map(|b| b.css_text()).unwrap_or_default(),
    }
}

fn computed_value(cx: &Cx, node: NodeId, pseudo: Option<&str>, name: &str) -> String {
    if name == "d"
        && pseudo.is_none()
        && let Some(v) = path_attribute(cx, node)
    {
        return v;
    }
    if let Some(v) = cx.with_host(|h, d| h.used_value(d, node, pseudo, name)) {
        return v;
    }
    let Some(st) = cx.with_host(|h, d| h.resolved_style(d, node, pseudo)) else { return String::new() };
    if name == "content"
        && let Some(v) = st.content_value(&|a| cx.doc().attr(node, a).map(str::to_string))
    {
        return v;
    }
    st.resolved_value(name)
}

/// El `d` calculado de un `<path>` que solo lo lleva en el atributo, que no pasa por la cascada.
fn path_attribute(cx: &Cx, node: NodeId) -> Option<String> {
    let st = cx.with_host(|h, d| h.resolved_style(d, node, None))?;
    if st.declares(LonghandId::svg_d) {
        return None;
    }
    let doc = cx.doc();
    let e = doc.element(node).filter(|e| e.namespace == rsm_dom::Namespace::Svg && e.name == *"path")?;
    let path = rsm_css::values::PathData::from_data(e.attr("d")?)?;
    Some(rsm_css::PropertyValue::svg_d(path.absolute()).to_css())
}

/// Las propiedades se nombran sin distinguir mayusculas; las variables, si.
fn lower_name(name: &str) -> Cow<'_, str> {
    if name.starts_with("--") || !name.bytes().any(|b| b.is_ascii_uppercase()) { name.into() } else { name.to_ascii_lowercase().into() }
}

fn get_value(cx: &Cx, s: &StyleData, name: &str) -> String {
    let name = lower_name(name);
    match s {
        StyleData::Computed { node, pseudo, window } => in_window(cx, window, |cx| computed_value(cx, *node, pseudo.as_deref(), &name)).unwrap_or_default(),
        StyleData::Descriptors(node) => descriptors(cx, node).iter().find(|d| *d.0 == *name).map(|d| d.1.trim().to_string()).unwrap_or_default(),
        _ => block_of(cx, s).map(|b| b.property_value(&name)).unwrap_or_default(),
    }
}

fn set_value(cx: &Cx, rt: &mut Runtime, s: &StyleData, name: &str, value: &str, priority: &str) -> Res<()> {
    if matches!(s, StyleData::Computed { .. }) {
        return write_block(cx, rt, s, DeclarationBlock::parse("", &opts(cx)));
    }
    if let StyleData::Descriptors(node) = s {
        if priority.is_empty() {
            set_descriptor(cx, node, &name.to_ascii_lowercase(), value);
        }
        return Ok(());
    }
    let name = lower_name(name);
    if !name.starts_with("--") && PropertyId::parse(&name).is_none() {
        return Ok(());
    }
    let important = priority.eq_ignore_ascii_case("important");
    if !priority.is_empty() && !important {
        return Ok(());
    }
    let (mut b, text) = block_to_edit(cx, s);
    let changed = b.set_property(&name, value, important, &opts_for(cx, value));
    if changed || value.trim().is_empty() {
        write_block(cx, rt, s, b)?;
    } else {
        put_back(cx, s, b, text);
    }
    Ok(())
}

/// Objeto `CSSStyleDeclaration` (con la misma identidad en cada acceso si `cache`).
pub(crate) fn style_object(cx: &Cx, rt: &mut Runtime, data: StyleData, owner: Value, cache: Option<&str>) -> HostResult {
    if let Some(k) = cache {
        let v = cx.slot_get(rt, owner, k)?;
        if v.is_object() {
            return Ok(v);
        }
    }
    let c = cx.c().get("CSSStyleDeclaration");
    let v = cx.new_obj(rt, c, ObjData::area_new(data))?;
    cx.slot_set(rt, v, "owner", owner)?;
    if let Some(k) = cache {
        cx.slot_set(rt, owner, k, v)?;
    }
    Ok(v)
}

pub fn style_mixin(c: Cls) -> Cls {
    c.accessor(
        "style",
        |cx, rt, call| {
            let n = crate::element::this_element(cx, rt, call)?;
            style_object(cx, rt, StyleData::Inline(n), call.this, Some("style"))
        },
        |cx, rt, call| {
            let n = crate::element::this_element(cx, rt, call)?;
            let v = arg_str(cx, rt, call, 0)?;
            cx.with_host(|h, _| h.cssom_style(n, &v));
            crate::domcore::set_attribute(cx, rt, n, None, None, "style", &v)?;
            UNDEF
        },
    )
}

pub fn get_computed_style(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    need(cx, rt, call, 1, "getComputedStyle")?;
    let arg = call.arg(0);
    // Un elemento de otra ventana del mismo origen: mandan sus hojas, sus medios y su viewport,
    // y el objeto es de la que llama.
    let found = match cx.node_of(rt, arg) {
        Some(n) => cx.doc().element(n).map(|_| (None, n)),
        None => rsm_webapi_core::blank::owner_of(cx, rt, arg).and_then(|(other, _)| {
            let n = other.node_of(rt, arg)?;
            other.doc().element(n)?;
            Some((Some(Rc::downgrade(&other)), n))
        }),
    };
    let Some((window, n)) = found else {
        return Err(cx.type_error(rt, "Failed to execute 'getComputedStyle' on 'Window': parameter 1 is not of type 'Element'."));
    };
    let second = if call.arg(1).is_null() { None } else { opt_str(cx, rt, call.arg(1))? };
    let pseudo = second.filter(|p| !p.is_empty()).map(|p| if p.starts_with(":::") { &p[..] } else { p.trim_start_matches(':') }.to_ascii_lowercase());
    style_object(cx, rt, StyleData::Computed { node: n, pseudo, window }, call.arg(0), None)
}

/// Corre `f` con la ventana del elemento de un estilo computado. `None` si ya no existe.
fn in_window<R>(cx: &Cx, window: &Option<Weak<Cx>>, f: impl FnOnce(&Cx) -> R) -> Option<R> {
    match window {
        None => Some(f(cx)),
        Some(w) => w.upgrade().map(|w| f(&w)),
    }
}

fn decl_len(cx: &Cx, s: &StyleData) -> usize {
    match s {
        StyleData::Computed { node, pseudo, window } => {
            let style = in_window(cx, window, |cx| cx.with_host(|h, d| h.resolved_style(d, *node, pseudo.as_deref()))).flatten();
            style.map_or(0, |st| computed_names().len() + st.custom.names().len())
        }
        StyleData::Descriptors(node) => descriptors(cx, node).len(),
        _ => block_of(cx, s).map_or(0, |b| b.len()),
    }
}
fn decl_item(cx: &Cx, s: &StyleData, i: usize) -> Option<String> {
    match s {
        StyleData::Computed { node, pseudo, window } => {
            let known = computed_names();
            if let Some(name) = known.get(i) {
                return Some((*name).to_string());
            }
            // Las variables van detras, ordenadas.
            let style = in_window(cx, window, |cx| cx.with_host(|h, d| h.resolved_style(d, *node, pseudo.as_deref()))).flatten()?;
            let mut custom: Vec<_> = style.custom.names().into_iter().collect();
            custom.sort_unstable();
            custom.get(i - known.len()).map(|n| n.to_string())
        }
        StyleData::Descriptors(node) => descriptors(cx, node).get(i).map(|d| d.0.to_string()),
        _ => block_of(cx, s).and_then(|b| b.item(i).map(|x| x.to_string())),
    }
}

/// El nombre de propiedad (o descriptor) al que se refiere `style.nombre`.
fn named_property(cx: &Cx, d: u64, name: &str) -> Option<(StyleData, String)> {
    let kebab = camel_to_kebab(name);
    if kebab.starts_with("--") {
        return None;
    }
    let s = data_of(cx, d)?;
    let known = match s {
        StyleData::Descriptors(_) => DESCRIPTORS.contains(&kebab.as_str()),
        _ => PropertyId::parse(&kebab).is_some(),
    };
    known.then_some((s, kebab))
}

fn data_of(cx: &Cx, d: u64) -> Option<StyleData> {
    cx.s.borrow().objs.get(d)?.area::<StyleData>().cloned()
}

/// `CSS.escape`: serializa un identificador.
pub(crate) fn escape_ident(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    let first = s.chars().next();
    for (i, c) in s.chars().enumerate() {
        let digit_start = c.is_ascii_digit() && (i == 0 || (i == 1 && first == Some('-')));
        match c {
            '\0' => out.push('\u{fffd}'),
            '\u{1}'..='\u{1f}' | '\u{7f}' => out.push_str(&format!("\\{:x} ", c as u32)),
            _ if digit_start => out.push_str(&format!("\\{:x} ", c as u32)),
            '-' if i == 0 && s.len() == 1 => out.push_str("\\-"),
            c if c as u32 >= 0x80 || c == '-' || c == '_' || c.is_ascii_alphanumeric() => out.push(c),
            c => {
                out.push('\\');
                out.push(c);
            }
        }
    }
    out
}

/// `CSS.registerProperty(definition)`: los miembros se leen en orden alfabetico, como en WebIDL.
fn register_property(cx: &Cx, rt: &mut Runtime, definition: Value) -> Res<Value> {
    const WHERE: &str = "Failed to execute 'registerProperty' on 'CSS'";
    if !definition.is_object() {
        return Err(cx.type_error(rt, &format!("{WHERE}: The provided value is not of type 'PropertyDefinition'.")));
    }
    let inherits = dict_get(cx, rt, definition, "inherits")?;
    if inherits.is_undefined() {
        return Err(cx.type_error(rt, &format!("{WHERE}: Failed to read the 'inherits' property from 'PropertyDefinition': Required member is undefined.")));
    }
    let inherits = to_bool(rt, inherits);
    let initial = dict_str(cx, rt, definition, "initialValue")?;
    let Some(name) = dict_str(cx, rt, definition, "name")? else {
        return Err(cx.type_error(rt, &format!("{WHERE}: Failed to read the 'name' property from 'PropertyDefinition': Required member is undefined.")));
    };
    let syntax = dict_str(cx, rt, definition, "syntax")?.unwrap_or_else(|| "*".into());
    let base: Rc<str> = crate::page::base_url(cx).as_str().into();
    let registration = rsm_css::Registration::new(&name, &syntax, inherits, initial.as_deref(), Some(&base));
    let registration = match registration {
        Ok(r) => r,
        Err(e) => {
            let what = match e {
                rsm_css::RegisterError::Name => "Custom property names must start with '--'.",
                rsm_css::RegisterError::Syntax => "The syntax provided is invalid.",
                rsm_css::RegisterError::Initial => "The initial value provided does not parse for the syntax, or is not computationally independent.",
            };
            return Err(dom_err(cx, rt, "SyntaxError", &format!("{WHERE}: {what}")));
        }
    };
    if !cx.with_host(|h, _| h.register_property(registration)) {
        return Err(dom_err(cx, rt, "InvalidModificationError", &format!("{WHERE}: The name provided has already been registered.")));
    }
    UNDEF
}

pub fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    // `install` la convierte en un espacio de nombres.
    Cls::new(cx, "CSS")
        .static_method("supports", 1, |cx, rt, call| {
            need(cx, rt, call, 1, "CSS.supports")?;
            let a = arg_str(cx, rt, call, 0)?;
            if call.args.len() >= 2 {
                let v = arg_str(cx, rt, call, 1)?;
                return boolean(rsm_css::supports_declaration(&a, &v));
            }
            boolean(rsm_css::supports_condition(&a))
        })
        .static_method("registerProperty", 1, |cx, rt, call| {
            need(cx, rt, call, 1, "CSS.registerProperty")?;
            register_property(cx, rt, call.arg(0))
        })
        .static_method("escape", 1, |cx, rt, call| {
            need(cx, rt, call, 1, "CSS.escape")?;
            let s = arg_str(cx, rt, call, 0)?;
            sv(rt, &escape_ident(&s))
        })
        .plain(rt, reg);
    register_declaration(cx, rt, reg);
    crate::rules::register(cx, rt, reg)
}

fn register_declaration(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) {
    Cls::new(cx, "CSSStyleDeclaration")
        .movable()
        .accessor(
            "cssText",
            |cx, rt, call| {
                let s = this_style(cx, rt, call)?;
                let t = css_text(cx, &s);
                sv(rt, &t)
            },
            |cx, rt, call| {
                let s = this_style(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                if let StyleData::Descriptors(node) = &s {
                    set_descriptors(cx, node, &v);
                } else {
                    let b = DeclarationBlock::parse(&v, &opts(cx));
                    write_block(cx, rt, &s, b)?;
                }
                UNDEF
            },
        )
        .getter("length", |cx, rt, call| {
            let s = this_style(cx, rt, call)?;
            num(decl_len(cx, &s) as f64)
        })
        .method("item", 1, |cx, rt, call| {
            let s = this_style(cx, rt, call)?;
            let i = to_u32(cx, rt, call.arg(0))?;
            let v = decl_item(cx, &s, i as usize).unwrap_or_default();
            sv(rt, &v)
        })
        .method("getPropertyValue", 1, |cx, rt, call| {
            let s = this_style(cx, rt, call)?;
            let name = arg_str(cx, rt, call, 0)?;
            let v = get_value(cx, &s, &name);
            sv(rt, &v)
        })
        .method("getPropertyPriority", 1, |cx, rt, call| {
            let s = this_style(cx, rt, call)?;
            let name = arg_str(cx, rt, call, 0)?;
            let imp = block_of(cx, &s).is_some_and(|b| b.property_is_important(&lower_name(&name)));
            sv(rt, if imp { "important" } else { "" })
        })
        .method("setProperty", 2, |cx, rt, call| {
            let s = this_style(cx, rt, call)?;
            let name = arg_str(cx, rt, call, 0)?;
            let value = if call.arg(1).is_null() { String::new() } else { arg_str(cx, rt, call, 1)? };
            let pri = opt_str(cx, rt, call.arg(2))?.unwrap_or_default();
            set_value(cx, rt, &s, &name, &value, &pri)?;
            UNDEF
        })
        .method("removeProperty", 1, |cx, rt, call| {
            let s = this_style(cx, rt, call)?;
            let name = arg_str(cx, rt, call, 0)?;
            let name = lower_name(&name);
            if matches!(s, StyleData::Computed { .. }) {
                return Err(dom_err(cx, rt, "NoModificationAllowedError", "These styles are computed, and therefore read-only."));
            }
            if let StyleData::Descriptors(node) = &s {
                let old = get_value(cx, &s, &name);
                set_descriptor(cx, node, &name, "");
                return sv(rt, &old);
            }
            let (mut b, text) = block_to_edit(cx, &s);
            let old = b.remove_property(&name);
            if old.is_some() {
                write_block(cx, rt, &s, b)?;
            } else {
                put_back(cx, &s, b, text);
            }
            sv(rt, &old.unwrap_or_default())
        })
        .getter("parentRule", |cx, rt, call| {
            let s = this_style(cx, rt, call)?;
            match s {
                StyleData::Rule(_) | StyleData::Descriptors(_) => cx.slot_get(rt, call.this, "owner"),
                _ => Ok(Value::NULL),
            }
        })
        .accessor(
            "cssFloat",
            |cx, rt, call| {
                let s = this_style(cx, rt, call)?;
                let v = get_value(cx, &s, "float");
                sv(rt, &v)
            },
            |cx, rt, call| {
                let s = this_style(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                set_value(cx, rt, &s, "float", &v, "")?;
                UNDEF
            },
        )
        .indexed(
            |cx, rt, d, i| {
                let Some(s) = data_of(cx, d) else { return Ok(None) };
                Ok(decl_item(cx, &s, i as usize).map(|v| rt.string(&v)).transpose()?)
            },
            |cx, _, d| data_of(cx, d).map_or(0, |s| decl_len(cx, &s) as u32),
        )
        .named_getter(|cx, rt, d, name| {
            let Some((s, property)) = named_property(cx, d, name) else { return Ok(None) };
            let v = get_value(cx, &s, &property);
            Ok(Some(rt.string(&v)?))
        })
        .named_setter(|cx, rt, d, name, v| {
            let Some((s, property)) = named_property(cx, d, name) else { return Ok(false) };
            let val = if v.is_null() { String::new() } else { to_str(cx, rt, v)? };
            set_value(cx, rt, &s, &property, &val, "")?;
            Ok(true)
        })
        .named_enum(|cx, _, d| match data_of(cx, d) {
            Some(StyleData::Descriptors(_)) => DESCRIPTORS.iter().map(|n| kebab_to_camel(n)).collect(),
            Some(_) => style_names().to_vec(),
            None => Vec::new(),
        })
        .obj(rt, reg);
}

/// `CSS` como espacio de nombres e iteradores de las listas del CSSOM.
pub fn install(rt: &mut Runtime) -> Result<(), rsm_js::JsError> {
    rt.eval_internal(
        "(() => { const d = (o, k, v) => Object.defineProperty(o, k, { value: v, writable: true, configurable: true });\
         for (const C of [StyleSheetList, CSSRuleList, MediaList]) d(C.prototype, Symbol.iterator, Array.prototype.values);\
         d(CSSStyleDeclaration.prototype, Symbol.iterator, Array.prototype.values);\
         const natives = CSS, ns = {};\
         for (const k of ['escape', 'registerProperty', 'supports']) Object.defineProperty(ns, k, { value: natives[k], writable: true, enumerable: true, configurable: true });\
         Object.defineProperty(ns, Symbol.toStringTag, { value: 'CSS', configurable: true });\
         d(globalThis, 'CSS', ns); })()",
        "rsm:cssom",
    )?;
    Ok(())
}
