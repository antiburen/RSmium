//! CSSOM basico: `element.style`, `getComputedStyle`, `document.styleSheets`,
//! `CSSStyleSheet` (`cssRules`, `insertRule`, `deleteRule`, `disabled`) y
//! `CSSStyleRule`. Las hojas las guarda el integrador; aqui solo se piden.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::exc::dom_err;
use crate::obj::ObjData;
use rsm_css::{CssRule, DeclarationBlock, LonghandId, ParseOptions, PropertyId};
use rsm_dom::NodeId;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::rc::Rc;

#[derive(Clone)]
#[doc(hidden)] // interno de rsm-webapi
pub enum StyleData {
    Inline(NodeId),
    Computed {
        node: NodeId,
        pseudo: Option<String>,
    },
    /// Regla de estilo: hoja y ruta de indices.
    Rule {
        sheet: u64,
        path: Vec<usize>,
    },
}

#[doc(hidden)] // interno de rsm-webapi
pub struct SheetData {
    pub id: u64,
    pub href: Option<String>,
    pub title: Option<String>,
    pub media: String,
}

/// `font-size` -> `fontSize` y viceversa.
fn camel_to_kebab(name: &str) -> String {
    if name.starts_with("--") {
        return name.to_string();
    }
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
        let _ = i;
    }
    if let Some(rest) = out.strip_prefix("webkit-") {
        return format!("-webkit-{rest}");
    }
    if out == "css-float" {
        return "float".into();
    }
    out
}

fn style_data(cx: &Cx, rt: &Runtime, v: Value) -> Option<StyleData> {
    let d = cx.obj_data(rt, v)?;
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::Style(s)) => Some((**s).clone()),
        _ => None,
    }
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

fn inline_block(cx: &Cx, n: NodeId) -> DeclarationBlock {
    let text = if cx.with_host(|h, d| h.style_attr_applied(d, n)) { crate::domcore::get_attr(&cx.doc(), n, "style") } else { None };
    DeclarationBlock::parse(&rsm_css::svg::preprocess(&text.unwrap_or_default()), &opts(cx))
}

/// Texto de un bloque como lo ven los scripts: las propiedades de SVG con su nombre.
fn public_css_text(b: &DeclarationBlock) -> String {
    public_names(b.css_text())
}

/// Cambia los nombres internos de las propiedades de SVG por los suyos.
fn public_names(t: String) -> String {
    if !t.contains(rsm_css::svg::PREFIX) {
        return t;
    }
    rsm_css::svg::PROPS.iter().fold(t, |t, p| t.replace(&format!("{}{p}:", rsm_css::svg::PREFIX), &format!("{p}:")))
}

/// Valor calculado de una propiedad de SVG: su valor propio o heredado, o el inicial. Los
/// colores se dan como `rgb()`, como en los demas navegadores.
fn svg_computed(cx: &Cx, node: NodeId, pseudo: Option<&str>, name: &str) -> String {
    let st = cx.with_host(|h, d| h.computed_style(d, node, pseudo));
    let raw = st.as_ref().map(|s| s.resolved_value(&rsm_css::svg::storage_name(name))).unwrap_or_default();
    let raw = raw.trim();
    let inherited = !matches!(name, "stop-color" | "stop-opacity");
    let v = if raw.is_empty() || (!inherited && raw.is_empty()) {
        match name {
            "fill" | "stop-color" => "rgb(0, 0, 0)".to_string(),
            "stroke" => "none".into(),
            "stroke-width" => "1px".into(),
            "fill-opacity" | "stroke-opacity" | "stop-opacity" => "1".into(),
            "fill-rule" | "clip-rule" => "nonzero".into(),
            "stroke-linecap" => "butt".into(),
            "stroke-linejoin" => "miter".into(),
            "stroke-miterlimit" => "4".into(),
            "stroke-dasharray" => "none".into(),
            "stroke-dashoffset" => "0px".into(),
            "text-anchor" => "start".into(),
            _ => String::new(),
        }
    } else {
        raw.to_string()
    };
    if !matches!(name, "fill" | "stroke" | "stop-color") {
        return v;
    }
    // Un color suelto se normaliza; `none`, `url(...)` y demas quedan como estan.
    let block = DeclarationBlock::parse(&format!("color:{v}"), &opts(cx));
    match block.declarations().first().map(|d| &d.value) {
        Some(rsm_css::Value::Parsed(rsm_css::PropertyValue::color(c))) => {
            let current = st.map_or(rsm_css::AbsColor::BLACK, |s| s.resolve_color(&s.text.color));
            let mut out = String::new();
            c.resolve(current).write(&mut out);
            out
        }
        _ => v,
    }
}

fn rule_block(cx: &Cx, sheet: u64, path: &[usize]) -> Option<DeclarationBlock> {
    let s = crate::shadow::style_sheet(cx, sheet)?;
    let rule = rule_at(&s.rules, path)?;
    match rule {
        CssRule::Style(r) => Some((*r.block).clone()),
        _ => None,
    }
}
fn rule_at<'a>(rules: &'a [CssRule], path: &[usize]) -> Option<&'a CssRule> {
    let (first, rest) = path.split_first()?;
    let r = rules.get(*first)?;
    if rest.is_empty() { Some(r) } else { rule_at(r.child_rules(), rest) }
}
fn rule_at_mut<'a>(rules: &'a mut [CssRule], path: &[usize]) -> Option<&'a mut CssRule> {
    let (first, rest) = path.split_first()?;
    let r = rules.get_mut(*first)?;
    if rest.is_empty() {
        return Some(r);
    }
    match r {
        CssRule::Style(s) => rule_at_mut(&mut s.rules, rest),
        CssRule::Media { rules, .. } | CssRule::Supports { rules, .. } | CssRule::Layer { rules, .. } => rule_at_mut(rules, rest),
        _ => None,
    }
}

/// Bloque de declaraciones actual del objeto (computado: `None`).
fn block_of(cx: &Cx, s: &StyleData) -> Option<DeclarationBlock> {
    match s {
        StyleData::Inline(n) => Some(inline_block(cx, *n)),
        StyleData::Rule { sheet, path } => rule_block(cx, *sheet, path),
        StyleData::Computed { .. } => None,
    }
}
fn write_block(cx: &Cx, rt: &mut Runtime, s: &StyleData, b: &DeclarationBlock) -> Res<()> {
    match s {
        StyleData::Inline(n) => {
            let text = b.css_text();
            cx.with_host(|h, _| h.cssom_style(*n, &text));
            crate::domcore::set_attribute(cx, rt, *n, None, None, "style", &text)
        }
        StyleData::Rule { sheet, path } => {
            let p = path.clone();
            let nb = b.clone();
            crate::shadow::modify_style_sheet(cx, *sheet, &mut |sh| {
                if let Some(CssRule::Style(r)) = rule_at_mut(&mut sh.rules, &p) {
                    *r.block_mut() = nb.clone();
                }
            });
            Ok(())
        }
        StyleData::Computed { .. } => Err(dom_err(
            cx,
            rt,
            "NoModificationAllowedError",
            "Failed to set a property on 'CSSStyleDeclaration': These styles are computed, and therefore read-only.",
        )),
    }
}

fn computed_value(cx: &Cx, node: NodeId, pseudo: Option<&str>, name: &str) -> String {
    if rsm_css::svg::PROPS.contains(&name) {
        return svg_computed(cx, node, pseudo, name);
    }
    if let Some(v) = cx.with_host(|h, d| h.used_value(d, node, pseudo, name)) {
        return v;
    }
    match cx.with_host(|h, d| h.computed_style(d, node, pseudo)) {
        Some(st) => st.resolved_value(name),
        None => String::new(),
    }
}

fn get_value(cx: &Cx, s: &StyleData, name: &str) -> String {
    let name = if name.starts_with("--") { name.to_string() } else { name.to_ascii_lowercase() };
    match s {
        StyleData::Computed { node, pseudo } => computed_value(cx, *node, pseudo.as_deref(), &name),
        _ => block_of(cx, s).map(|b| b.property_value(&rsm_css::svg::storage_name(&name))).unwrap_or_default(),
    }
}
fn set_value(cx: &Cx, rt: &mut Runtime, s: &StyleData, name: &str, value: &str, priority: &str) -> Res<()> {
    if matches!(s, StyleData::Computed { .. }) {
        return write_block(cx, rt, s, &DeclarationBlock::parse("", &opts(cx)));
    }
    let name = if name.starts_with("--") { name.to_string() } else { rsm_css::svg::storage_name(&name.to_ascii_lowercase()).into_owned() };
    if !name.starts_with("--") && PropertyId::parse(&name).is_none() {
        return Ok(());
    }
    let important = priority.eq_ignore_ascii_case("important");
    if !priority.is_empty() && !important {
        return Ok(());
    }
    let mut b = block_of(cx, s).unwrap_or_else(|| DeclarationBlock::parse("", &opts(cx)));
    let changed = b.set_property(&name, value, important, &opts(cx));
    if changed || value.trim().is_empty() {
        write_block(cx, rt, s, &b)?;
    }
    Ok(())
}

/// Objeto `CSSStyleDeclaration` (con la misma identidad en cada acceso si `cache`).
fn style_object(cx: &Cx, rt: &mut Runtime, data: StyleData, owner: Value, cache: Option<&str>) -> HostResult {
    if let Some(k) = cache {
        let v = cx.slot_get(rt, owner, k)?;
        if v.is_object() {
            return Ok(v);
        }
    }
    let c = cx.c().get("CSSStyleDeclaration");
    let v = cx.new_obj(rt, c, ObjData::Style(Box::new(data)))?;
    cx.slot_set(rt, v, "owner", owner)?;
    if let Some(k) = cache {
        cx.slot_set(rt, owner, k, v)?;
    }
    Ok(v)
}

pub(crate) fn style_mixin(c: Cls) -> Cls {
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

pub(crate) fn get_computed_style(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    need(cx, rt, call, 1, "getComputedStyle")?;
    let Some(n) = cx.node_of(rt, call.arg(0)).filter(|&n| cx.doc().element(n).is_some()) else {
        return Err(cx.type_error(rt, "Failed to execute 'getComputedStyle' on 'Window': parameter 1 is not of type 'Element'."));
    };
    let second = if call.arg(1).is_null() { None } else { opt_str(cx, rt, call.arg(1))? };
    let pseudo = second.filter(|p| !p.is_empty()).map(|p| p.trim_start_matches(':').to_ascii_lowercase());
    style_object(cx, rt, StyleData::Computed { node: n, pseudo }, call.arg(0), None)
}

fn decl_len(cx: &Cx, s: &StyleData) -> usize {
    match s {
        StyleData::Computed { node, pseudo } => {
            if cx.with_host(|h, d| h.computed_style(d, *node, pseudo.as_deref())).is_some() {
                LonghandId::ALL.len()
            } else {
                0
            }
        }
        _ => block_of(cx, s).map_or(0, |b| b.len()),
    }
}
fn decl_item(cx: &Cx, s: &StyleData, i: usize) -> Option<String> {
    match s {
        StyleData::Computed { .. } => LonghandId::ALL.get(i).map(|l| l.name().to_string()),
        _ => block_of(cx, s).and_then(|b| b.item(i).map(|x| rsm_css::svg::public_name(&x).to_string())),
    }
}

// ---- hojas ----

fn sheet_object(cx: &Cx, rt: &mut Runtime, info: &crate::host::SheetInfo) -> HostResult {
    let g = rt.global_object();
    let cache = cx.slot_obj(rt, g, "sheets")?;
    let key = info.id.to_string();
    let v = get(cx, rt, cache, &key)?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("CSSStyleSheet");
    let v =
        cx.new_obj(rt, c, ObjData::Sheet(Box::new(SheetData { id: info.id, href: info.href.clone(), title: info.title.clone(), media: info.media.clone() })))?;
    if let Some(o) = info.owner {
        let w = cx.wrap(rt, o)?;
        cx.slot_set(rt, v, "owner", w)?;
    }
    define(cx, rt, cache, &key, v)?;
    Ok(v)
}
pub(crate) fn sheet_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::Sheet(s)) => Some(s.id),
        _ => None,
    }
}
pub(crate) fn this_sheet(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    match sheet_of(cx, rt, call.this) {
        Some(s) => Ok(s),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}
fn sheet_field(cx: &Cx, rt: &Runtime, v: Value, f: impl FnOnce(&SheetData) -> Option<String>) -> Option<String> {
    let d = cx.obj_data(rt, v)?;
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::Sheet(s)) => f(s),
        _ => None,
    }
}

pub(crate) fn style_sheets(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = crate::node::this_node(cx, rt, call)?;
    if doc != cx.doc().root() {
        return array(rt, &[]);
    }
    let infos = cx.with_host(|h, d| h.style_sheets(d));
    let mut items = Vec::new();
    for i in &infos {
        items.push(sheet_object(cx, rt, i)?);
    }
    let a = array(rt, &items)?;
    let c = cx.c().get("StyleSheetList");
    let l = cx.new_obj(rt, c, ObjData::Plain)?;
    expose_items(cx, rt, l, &items)?;
    cx.slot_set(rt, l, "a", a)?;
    Ok(l)
}

/// Acceso `lista[i]`: las listas son una foto del momento en que se piden.
fn expose_items(cx: &Cx, rt: &mut Runtime, list: Value, items: &[Value]) -> Res<()> {
    for (i, v) in items.iter().enumerate() {
        rt.set_index(list, i as u32, *v).map_err(|e| cx.jerr(e))?;
    }
    Ok(())
}

/// `sheet` de `<style>` y `<link>`.
pub(crate) fn sheet_owner_mixin(c: Cls) -> Cls {
    c.getter("sheet", |cx, rt, call| {
        let n = crate::element::this_element(cx, rt, call)?;
        let infos = cx.with_host(|h, d| h.style_sheets(d));
        match infos.iter().find(|i| i.owner == Some(n)) {
            Some(i) => sheet_object(cx, rt, i),
            None => Ok(Value::NULL),
        }
    })
}

fn rule_type(r: &CssRule) -> u16 {
    match r {
        CssRule::Style(_) => 1,
        CssRule::Media { .. } => 4,
        CssRule::Supports { .. } => 12,
        _ => 0,
    }
}
fn rule_object(cx: &Cx, rt: &mut Runtime, sheet_v: Value, sheet: u64, path: Vec<usize>, r: &CssRule) -> HostResult {
    let class = match r {
        CssRule::Style(_) => "CSSStyleRule",
        CssRule::Media { .. } => "CSSMediaRule",
        _ => "CSSRule",
    };
    let c = cx.c().get(class);
    let v = cx.new_obj(rt, c, ObjData::Style(Box::new(StyleData::Rule { sheet, path })))?;
    cx.slot_set(rt, v, "sheet", sheet_v)?;
    Ok(v)
}
fn rules_list(cx: &Cx, rt: &mut Runtime, sheet_v: Value, sheet: u64, prefix: &[usize]) -> HostResult {
    let Some(s) = crate::shadow::style_sheet(cx, sheet) else { return array(rt, &[]) };
    let rules: &[CssRule] = if prefix.is_empty() { &s.rules } else { rule_at(&s.rules, prefix).map_or(&[], |r| r.child_rules()) };
    let mut items = Vec::new();
    for (i, r) in rules.iter().enumerate() {
        let mut p = prefix.to_vec();
        p.push(i);
        items.push(rule_object(cx, rt, sheet_v, sheet, p, r)?);
    }
    let a = array(rt, &items)?;
    let c = cx.c().get("CSSRuleList");
    let l = cx.new_obj(rt, c, ObjData::Plain)?;
    expose_items(cx, rt, l, &items)?;
    cx.slot_set(rt, l, "a", a)?;
    Ok(l)
}
fn rule_path(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<(u64, Vec<usize>)> {
    match style_data(cx, rt, call.this) {
        Some(StyleData::Rule { sheet, path }) => Ok((sheet, path)),
        _ => Err(cx.type_error(rt, "Illegal invocation")),
    }
}
fn with_rule<R>(cx: &Cx, sheet: u64, path: &[usize], f: impl FnOnce(&CssRule) -> R) -> Option<R> {
    let s = crate::shadow::style_sheet(cx, sheet)?;
    rule_at(&s.rules, path).map(f)
}

fn list_get(cx: &Cx, rt: &mut Runtime, v: Value, i: u32) -> Res<Value> {
    let a = cx.slot_get(rt, v, "a")?;
    if !a.is_object() {
        return Ok(Value::NULL);
    }
    let x = rt.get_index(a, i).map_err(|e| cx.jerr(e))?;
    Ok(if x.is_undefined() { Value::NULL } else { x })
}
fn list_len(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<f64> {
    let a = cx.slot_get(rt, v, "a")?;
    if !a.is_object() {
        return Ok(0.0);
    }
    Ok(get(cx, rt, a, "length")?.as_number().unwrap_or(0.0))
}

/// `prop: value` es una declaracion que el motor de estilos entiende.
fn supports_declaration(text: &str) -> bool {
    let text = text.trim().trim_end_matches(';');
    if text.contains([';', '{', '}']) || !text.contains(':') {
        return false;
    }
    // Las propiedades personalizadas admiten cualquier valor.
    text.starts_with("--") || !DeclarationBlock::parse(text, &ParseOptions::default()).declarations().is_empty()
}

/// Trozos de `s` separados por la palabra `word` fuera de parentesis.
fn split_keyword<'a>(s: &'a str, word: &str) -> Vec<&'a str> {
    let (mut out, mut depth, mut start, b) = (Vec::new(), 0i32, 0, s.as_bytes());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b' ' if depth == 0 && s[i + 1..].len() > word.len() && s[i + 1..i + 1 + word.len()].eq_ignore_ascii_case(word) && b[i + 1 + word.len()] == b' ' => {
                out.push(&s[start..i]);
                start = i + 2 + word.len();
                i = start;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&s[start..]);
    out
}

/// Evalua una condicion de `@supports`: declaraciones entre parentesis con `not`, `and` y
/// `or`. Lo que no se reconoce (`selector()`, `font-tech()`...) es falso.
pub(crate) fn supports_condition(text: &str, depth: u32) -> bool {
    let t = text.trim();
    if depth > 32 || t.is_empty() || t.len() > 4096 {
        return false;
    }
    if t.len() > 4 && t[..4].eq_ignore_ascii_case("not ") {
        return !supports_condition(&t[4..], depth + 1);
    }
    let any = split_keyword(t, "or");
    if any.len() > 1 {
        return any.iter().any(|p| supports_condition(p, depth + 1));
    }
    let all = split_keyword(t, "and");
    if all.len() > 1 {
        return all.iter().all(|p| supports_condition(p, depth + 1));
    }
    let Some(inner) = t.strip_prefix('(').and_then(|x| x.strip_suffix(')')) else {
        return supports_declaration(t) && !t.contains('(') || (depth == 0 && supports_declaration(t));
    };
    // Los parentesis deben ser el mismo par: `(a) and (b)` ya se partio arriba.
    let mut level = 0i32;
    for c in inner.chars() {
        match c {
            '(' => level += 1,
            ')' => level -= 1,
            _ => {}
        }
        if level < 0 {
            return false;
        }
    }
    if inner.trim_start().starts_with('(') || inner.trim_start().get(..4).is_some_and(|p| p.eq_ignore_ascii_case("not ")) {
        return supports_condition(inner, depth + 1);
    }
    supports_declaration(inner)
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

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "CSS")
        .static_method("supports", 1, |cx, rt, call| {
            need(cx, rt, call, 1, "CSS.supports")?;
            let a = arg_str(cx, rt, call, 0)?;
            if call.args.len() >= 2 {
                let v = arg_str(cx, rt, call, 1)?;
                return boolean(!a.contains([':', ';', '(', '{']) && supports_declaration(&format!("{a}:{v}")));
            }
            boolean(supports_condition(&a, 0))
        })
        .static_method("escape", 1, |cx, rt, call| {
            need(cx, rt, call, 1, "CSS.escape")?;
            let s = arg_str(cx, rt, call, 0)?;
            sv(rt, &escape_ident(&s))
        })
        .plain(rt, reg);
    Cls::new(cx, "CSSStyleDeclaration")
        .accessor(
            "cssText",
            |cx, rt, call| {
                let s = this_style(cx, rt, call)?;
                let t = block_of(cx, &s).map(|b| public_css_text(&b)).unwrap_or_default();
                sv(rt, &t)
            },
            |cx, rt, call| {
                let s = this_style(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                let b = DeclarationBlock::parse(&rsm_css::svg::preprocess(&v), &opts(cx));
                write_block(cx, rt, &s, &b)?;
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
            let imp = block_of(cx, &s).is_some_and(|b| b.property_is_important(&rsm_css::svg::storage_name(&name.to_ascii_lowercase())));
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
            let name = arg_str(cx, rt, call, 0)?.to_ascii_lowercase();
            if matches!(s, StyleData::Computed { .. }) {
                return Err(dom_err(cx, rt, "NoModificationAllowedError", "These styles are computed, and therefore read-only."));
            }
            let mut b = block_of(cx, &s).unwrap_or_else(|| DeclarationBlock::parse("", &opts(cx)));
            let old = b.remove_property(&rsm_css::svg::storage_name(&name));
            if old.is_some() {
                write_block(cx, rt, &s, &b)?;
            }
            sv(rt, &old.unwrap_or_default())
        })
        .getter("parentRule", |_, _, _| Ok(Value::NULL))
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
                let s = match cx.s.borrow().objs.get(d) {
                    Some(ObjData::Style(s)) => (**s).clone(),
                    _ => return Ok(None),
                };
                Ok(decl_item(cx, &s, i as usize).map(|v| rt.string(&v)).transpose()?)
            },
            |cx, _, d| {
                let s = match cx.s.borrow().objs.get(d) {
                    Some(ObjData::Style(s)) => (**s).clone(),
                    _ => return 0,
                };
                decl_len(cx, &s) as u32
            },
        )
        .named_getter(|cx, rt, d, name| {
            let kebab = camel_to_kebab(name);
            if kebab.starts_with("--") || (PropertyId::parse(&kebab).is_none() && !rsm_css::svg::PROPS.contains(&kebab.as_str())) {
                return Ok(None);
            }
            let s = match cx.s.borrow().objs.get(d) {
                Some(ObjData::Style(s)) => (**s).clone(),
                _ => return Ok(None),
            };
            let v = get_value(cx, &s, &kebab);
            Ok(Some(rt.string(&v)?))
        })
        .named_setter(|cx, rt, d, name, v| {
            let kebab = camel_to_kebab(name);
            if kebab.starts_with("--") || (PropertyId::parse(&kebab).is_none() && !rsm_css::svg::PROPS.contains(&kebab.as_str())) {
                return Ok(false);
            }
            let s = match cx.s.borrow().objs.get(d) {
                Some(ObjData::Style(s)) => (**s).clone(),
                _ => return Ok(false),
            };
            let val = if v.is_null() { String::new() } else { to_str(cx, rt, v)? };
            set_value(cx, rt, &s, &kebab, &val, "")?;
            Ok(true)
        })
        .obj(rt, reg);
    Cls::new(cx, "StyleSheetList")
        .getter("length", |cx, rt, call| num(list_len(cx, rt, call.this)?))
        .method("item", 1, |cx, rt, call| {
            let i = to_u32(cx, rt, call.arg(0))?;
            list_get(cx, rt, call.this, i)
        })
        .obj(rt, reg);
    Cls::new(cx, "CSSRuleList")
        .getter("length", |cx, rt, call| num(list_len(cx, rt, call.this)?))
        .method("item", 1, |cx, rt, call| {
            let i = to_u32(cx, rt, call.arg(0))?;
            list_get(cx, rt, call.this, i)
        })
        .obj(rt, reg);
    let ss = Cls::new(cx, "StyleSheet")
        .getter("type", |_, rt, _| sv(rt, "text/css"))
        .getter("href", |cx, rt, call| match sheet_field(cx, rt, call.this, |s| s.href.clone()) {
            Some(h) => sv(rt, &h),
            None => Ok(Value::NULL),
        })
        .getter("title", |cx, rt, call| match sheet_field(cx, rt, call.this, |s| s.title.clone()) {
            Some(h) => sv(rt, &h),
            None => Ok(Value::NULL),
        })
        .getter("ownerNode", |cx, rt, call| {
            let v = cx.slot_get(rt, call.this, "owner")?;
            Ok(if v.is_undefined() { Value::NULL } else { v })
        })
        .getter("parentStyleSheet", |_, _, _| Ok(Value::NULL))
        .getter("media", |cx, rt, call| {
            let m = sheet_field(cx, rt, call.this, |s| Some(s.media.clone())).unwrap_or_default();
            sv(rt, &m)
        })
        .accessor(
            "disabled",
            |cx, rt, call| {
                let id = this_sheet(cx, rt, call)?;
                boolean(crate::shadow::style_sheet(cx, id).is_some_and(|s| s.disabled))
            },
            |cx, rt, call| {
                let id = this_sheet(cx, rt, call)?;
                let v = to_bool(rt, call.arg(0));
                crate::shadow::modify_style_sheet(cx, id, &mut |s| s.disabled = v);
                UNDEF
            },
        )
        .plain(rt, reg);
    Cls::new(cx, "CSSStyleSheet")
        .parent(ss)
        .ctor(crate::shadow::sheet_ctor)
        .method("replaceSync", 1, |cx, rt, call| crate::shadow::sheet_replace(cx, rt, call, false))
        .method("replace", 1, |cx, rt, call| crate::shadow::sheet_replace(cx, rt, call, true))
        .getter("cssRules", |cx, rt, call| {
            let id = this_sheet(cx, rt, call)?;
            rules_list(cx, rt, call.this, id, &[])
        })
        .getter("rules", |cx, rt, call| {
            let id = this_sheet(cx, rt, call)?;
            rules_list(cx, rt, call.this, id, &[])
        })
        .getter("ownerRule", |_, _, _| Ok(Value::NULL))
        .method("insertRule", 1, |cx, rt, call| {
            let id = this_sheet(cx, rt, call)?;
            let text = arg_str(cx, rt, call, 0)?;
            let idx = if call.arg(1).is_undefined() { 0 } else { to_u32(cx, rt, call.arg(1))? as usize };
            let mut res = Err(rsm_css::CssError::IndexSize);
            // Como en las hojas: `fill`, `stroke`... se guardan con su nombre interno (lo usan
            // styled-components y Emotion, que insertan casi todas sus reglas asi).
            let text = rsm_css::svg::preprocess(&text).into_owned();
            let found = crate::shadow::modify_style_sheet(cx, id, &mut |s| res = s.insert_rule(&text, idx));
            match (found, res) {
                (true, Ok(i)) => num(i as f64),
                (_, Err(rsm_css::CssError::IndexSize)) => Err(dom_err(cx, rt, "IndexSizeError", "The index provided is larger than the number of rules.")),
                _ => Err(dom_err(cx, rt, "SyntaxError", &format!("Failed to parse the rule '{text}'."))),
            }
        })
        .method("deleteRule", 1, |cx, rt, call| {
            let id = this_sheet(cx, rt, call)?;
            let idx = to_u32(cx, rt, call.arg(0))? as usize;
            let mut res = Err(rsm_css::CssError::IndexSize);
            crate::shadow::modify_style_sheet(cx, id, &mut |s| res = s.delete_rule(idx));
            match res {
                Ok(()) => UNDEF,
                Err(_) => Err(dom_err(cx, rt, "IndexSizeError", "The index provided is larger than the number of rules.")),
            }
        })
        .obj(rt, reg);
    let rule = Cls::new(cx, "CSSRule")
        .getter("type", |cx, rt, call| {
            let (s, p) = rule_path(cx, rt, call)?;
            num(with_rule(cx, s, &p, rule_type).unwrap_or(0) as f64)
        })
        .getter("cssText", |cx, rt, call| {
            let (s, p) = rule_path(cx, rt, call)?;
            let t = with_rule(cx, s, &p, |r| public_names(r.css_text())).unwrap_or_default();
            sv(rt, &t)
        })
        .getter("parentStyleSheet", |cx, rt, call| cx.slot_get(rt, call.this, "sheet"))
        .getter("parentRule", |_, _, _| Ok(Value::NULL))
        .obj(rt, reg);
    crate::classes::constants(
        rt,
        rule,
        &[
            ("STYLE_RULE", 1),
            ("CHARSET_RULE", 2),
            ("IMPORT_RULE", 3),
            ("MEDIA_RULE", 4),
            ("FONT_FACE_RULE", 5),
            ("PAGE_RULE", 6),
            ("KEYFRAMES_RULE", 7),
            ("KEYFRAME_RULE", 8),
            ("NAMESPACE_RULE", 10),
            ("SUPPORTS_RULE", 12),
        ],
    )?;
    Cls::new(cx, "CSSStyleRule")
        .parent(rule)
        .accessor(
            "selectorText",
            |cx, rt, call| {
                let (s, p) = rule_path(cx, rt, call)?;
                let t = with_rule(cx, s, &p, |r| {
                    let full = r.css_text();
                    full.split_once('{').map(|x| x.0.trim().to_string()).unwrap_or_default()
                })
                .unwrap_or_default();
                sv(rt, &t)
            },
            |cx, rt, call| {
                let (s, p) = rule_path(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                crate::shadow::modify_style_sheet(cx, s, &mut |sh| {
                    if let Some(CssRule::Style(r)) = rule_at_mut(&mut sh.rules, &p) {
                        r.set_selector_text(&v);
                    }
                });
                UNDEF
            },
        )
        .getter("style", |cx, rt, call| {
            let (s, p) = rule_path(cx, rt, call)?;
            style_object(cx, rt, StyleData::Rule { sheet: s, path: p }, call.this, Some("style"))
        })
        .getter("cssRules", |cx, rt, call| {
            let (s, p) = rule_path(cx, rt, call)?;
            let sheet = cx.slot_get(rt, call.this, "sheet")?;
            rules_list(cx, rt, sheet, s, &p)
        })
        .obj(rt, reg);
    Cls::new(cx, "CSSMediaRule")
        .parent(rule)
        .getter("cssRules", |cx, rt, call| {
            let (s, p) = rule_path(cx, rt, call)?;
            let sheet = cx.slot_get(rt, call.this, "sheet")?;
            rules_list(cx, rt, sheet, s, &p)
        })
        .getter("conditionText", |cx, rt, call| {
            let (s, p) = rule_path(cx, rt, call)?;
            let t = with_rule(cx, s, &p, |r| {
                let full = r.css_text();
                full.trim_start_matches("@media").split_once('{').map(|x| x.0.trim().to_string()).unwrap_or_default()
            })
            .unwrap_or_default();
            sv(rt, &t)
        })
        .obj(rt, reg);
    Ok(())
}

/// Iteradores de las listas del CSSOM.
pub(crate) fn install(rt: &mut Runtime) -> Result<(), rsm_js::JsError> {
    rt.eval(
        "(() => { const d = (o, k, v) => Object.defineProperty(o, k, { value: v, writable: true, configurable: true });\
         for (const C of [StyleSheetList, CSSRuleList]) d(C.prototype, Symbol.iterator, function* () { for (let i = 0; i < this.length; i++) yield this.item(i); });\
         d(CSSStyleDeclaration.prototype, Symbol.iterator, Array.prototype.values);\
         const M = new WeakMap(), TE = TypeError;\
         const split = t => { const out = []; let depth = 0, cur = ''; for (const c of String(t)) { if (c === '(') depth++; if (c === ')') depth--; if (c === ',' && depth === 0) { if (cur.trim()) out.push(cur.trim()); cur = ''; } else cur += c; } if (cur.trim()) out.push(cur.trim()); return out; };\
         class MediaList { constructor() { throw new TE('Illegal constructor'); }\
           get mediaText() { const s = M.get(this); if (!s) throw new TE('Illegal invocation'); return split(s()).join(', '); }\
           get length() { const s = M.get(this); if (!s) throw new TE('Illegal invocation'); return split(s()).length; }\
           item(i) { const s = M.get(this); if (!s) throw new TE('Illegal invocation'); const l = split(s()); return l[i >>> 0] ?? null; }\
           toString() { return this.mediaText; } }\
         d(MediaList.prototype, Symbol.iterator, function* () { for (let i = 0; i < this.length; i++) yield this.item(i); });\
         Object.defineProperty(MediaList.prototype, Symbol.toStringTag, { value: 'MediaList', configurable: true });\
         d(globalThis, 'MediaList', MediaList);\
         const lists = new WeakMap();\
         const media = (P, read) => { const g = Object.getOwnPropertyDescriptor(P, read).get; Object.defineProperty(P, 'media', { get() { let l = lists.get(this); if (!l) { const me = this; l = Object.create(MediaList.prototype); M.set(l, () => g.call(me)); lists.set(this, l); } return l; }, enumerable: true, configurable: true }); };\
         media(StyleSheet.prototype, 'media'); media(CSSMediaRule.prototype, 'conditionText'); })()",
        "cssom",
    )?;
    Ok(())
}
