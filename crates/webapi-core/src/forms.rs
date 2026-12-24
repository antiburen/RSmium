//! Formularios: valores, comprobacion de validez, envio, `select` y `option`,
//! activacion (`click`), `dialog`, `details`, `img`, `meter` y `progress`.

use crate::bind::*;
use crate::cx::{Cx, Res, State, UNDEF};
use crate::data::BlobData;
use crate::domcore::{self, get_attr, has_attr};
use crate::element::this_element;
use crate::elements::{parse_float, parse_int};
use crate::events::{self, Tgt};
use crate::exc::dom_err;
use crate::host::ConsoleLevel;
use crate::obj::ObjData;
use rsm_css::StateFlags;
use rsm_dom::{Document, Namespace, NodeId};
use rsm_html::encoding::Encoding;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_host::files::{BlobBytes, Piece};
use std::rc::Rc;

fn html_is(d: &Document, n: NodeId, name: &str) -> bool {
    d.element(n).is_some_and(|e| e.is_html(name))
}
fn local(d: &Document, n: NodeId) -> String {
    d.element(n).filter(|e| e.namespace == Namespace::Html).map(|e| e.name.as_str().to_string()).unwrap_or_default()
}

/// Como [`local`] sin copiar el nombre: lo que cada `click` pregunta por cada antepasado.
fn tag(d: &Document, n: NodeId) -> Option<Rc<str>> {
    d.element(n).filter(|e| e.namespace == Namespace::Html).map(|e| e.name.as_str())
}

pub(crate) fn is_listed(d: &Document, n: NodeId) -> bool {
    matches!(local(d, n).as_str(), "button" | "fieldset" | "input" | "object" | "output" | "select" | "textarea")
}
fn is_submittable(d: &Document, n: NodeId) -> bool {
    matches!(local(d, n).as_str(), "button" | "input" | "select" | "textarea")
}
fn is_labelable(d: &Document, n: NodeId) -> bool {
    match local(d, n).as_str() {
        "button" | "meter" | "output" | "progress" | "select" | "textarea" => true,
        "input" => input_type(d, n) != "hidden",
        _ => false,
    }
}

/// Formulario propietario de un control.
pub(crate) fn form_owner(_cx: &Cx, d: &Document, n: NodeId) -> Option<NodeId> {
    let e = d.element(n)?;
    if !(is_listed(d, n) || e.is_html("img") || e.is_html("label") || e.is_html("legend") || e.is_html("option")) {
        return None;
    }
    if e.is_html("option") {
        let sel = d.ancestors(n).find(|&a| html_is(d, a, "select") || html_is(d, a, "datalist"))?;
        return form_owner(_cx, d, sel);
    }
    if e.is_html("legend") {
        let p = d.get(n)?.parent().filter(|&p| html_is(d, p, "fieldset"))?;
        return form_owner(_cx, d, p);
    }
    if e.is_html("label") {
        let c = label_control(d, n)?;
        return form_owner(_cx, d, c);
    }
    if is_listed(d, n)
        && let Some(id) = e.attr("form")
    {
        if id.is_empty() {
            return None;
        }
        let root = domcore::root_of(d, n);
        return std::iter::once(root)
            .chain(d.descendants(root))
            .find(|&x| d.element(x).is_some_and(|y| y.attr("id") == Some(id)))
            .filter(|&f| html_is(d, f, "form"));
    }
    if let Some(f) = d.ancestors(n).find(|&a| html_is(d, a, "form")) {
        return Some(f);
    }
    d.parser_form_owner(n).filter(|&f| domcore::root_of(d, f) == domcore::root_of(d, n))
}

pub(crate) fn input_type(d: &Document, n: NodeId) -> String {
    let t = get_attr(d, n, "type").unwrap_or_default().to_ascii_lowercase();
    const KNOWN: &[&str] = &[
        "hidden",
        "text",
        "search",
        "tel",
        "url",
        "email",
        "password",
        "date",
        "month",
        "week",
        "time",
        "datetime-local",
        "number",
        "range",
        "color",
        "checkbox",
        "radio",
        "file",
        "submit",
        "image",
        "reset",
        "button",
    ];
    if KNOWN.contains(&t.as_str()) { t } else { "text".into() }
}

#[derive(PartialEq)]
enum Mode {
    Value,
    Default,
    DefaultOn,
    Filename,
}
fn value_mode(t: &str) -> Mode {
    match t {
        "hidden" | "submit" | "image" | "reset" | "button" => Mode::Default,
        "checkbox" | "radio" => Mode::DefaultOn,
        "file" => Mode::Filename,
        _ => Mode::Value,
    }
}

fn is_valid_date(s: &str) -> Option<(i64, u32, u32)> {
    let mut p = s.splitn(3, '-');
    let (y, m, d) = (p.next()?, p.next()?, p.next()?);
    if y.len() < 4 || m.len() != 2 || d.len() != 2 || !y.bytes().chain(m.bytes()).chain(d.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (y, m, d): (i64, u32, u32) = (y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
    if y < 1 || !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
        return None;
    }
    Some((y, m, d))
}
fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}
fn is_valid_time(s: &str) -> Option<f64> {
    let mut p = s.splitn(3, ':');
    let (h, m) = (p.next()?, p.next()?);
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    if h > 23 || m > 59 {
        return None;
    }
    let mut ms = (h * 3600 + m * 60) as f64 * 1000.0;
    if let Some(sec) = p.next() {
        let (si, frac) = sec.split_once('.').unwrap_or((sec, ""));
        if si.len() != 2 || frac.len() > 3 || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let s: u32 = si.parse().ok()?;
        if s > 59 {
            return None;
        }
        ms += s as f64 * 1000.0 + if frac.is_empty() { 0.0 } else { format!("0.{frac}").parse::<f64>().ok()? * 1000.0 };
    }
    Some(ms)
}
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Saneado del valor segun el tipo.
fn sanitize(t: &str, v: &str, multiple: bool) -> String {
    let strip_nl = |s: &str| s.chars().filter(|c| *c != '\n' && *c != '\r').collect::<String>();
    let trim = |s: &str| s.trim_matches(|c: char| c.is_ascii_whitespace()).to_string();
    match t {
        "text" | "search" | "tel" | "password" => strip_nl(v),
        "url" => trim(&strip_nl(v)),
        "email" => {
            let s = strip_nl(v);
            if multiple { s.split(',').map(trim).collect::<Vec<_>>().join(",") } else { trim(&s) }
        }
        "number" => match parse_float(v) {
            Some(_) if !v.is_empty() && v.trim() == v && !v.ends_with('.') && v.parse::<f64>().is_ok() => v.to_string(),
            _ => String::new(),
        },
        "range" => match v.parse::<f64>().ok().filter(|x| x.is_finite()) {
            Some(x) => crate::window_api::fmt_num(x),
            None => String::new(),
        },
        "color" => {
            let l = v.to_ascii_lowercase();
            if l.len() == 7 && l.starts_with('#') && l[1..].bytes().all(|b| b.is_ascii_hexdigit()) { l } else { "#000000".into() }
        }
        "date" => {
            if is_valid_date(v).is_some() {
                v.to_string()
            } else {
                String::new()
            }
        }
        "time" => {
            if is_valid_time(v).is_some() {
                v.to_string()
            } else {
                String::new()
            }
        }
        "month" => {
            if v.len() >= 7 && is_valid_date(&format!("{v}-01")).is_some() {
                v.to_string()
            } else {
                String::new()
            }
        }
        "week" => {
            let ok = v.split_once("-W").is_some_and(|(y, w)| {
                y.len() >= 4 && y.bytes().all(|b| b.is_ascii_digit()) && w.len() == 2 && w.parse::<u32>().is_ok_and(|w| (1..=53).contains(&w))
            });
            if ok { v.to_string() } else { String::new() }
        }
        "datetime-local" => {
            let v2 = v.replacen(' ', "T", 1);
            match v2.split_once('T') {
                Some((dd, tt)) if is_valid_date(dd).is_some() && is_valid_time(tt).is_some() => v2,
                _ => String::new(),
            }
        }
        _ => v.to_string(),
    }
}

fn range_bounds(d: &Document, n: NodeId) -> (f64, f64) {
    let min = get_attr(d, n, "min").and_then(|s| parse_float(&s)).unwrap_or(0.0);
    let max = get_attr(d, n, "max").and_then(|s| parse_float(&s)).unwrap_or(100.0);
    (min, if max < min { min } else { max })
}

/// Valor actual de un control (`input`, `textarea`, `select`).
pub(crate) fn control_value(cx: &Cx, d: &Document, n: NodeId) -> String {
    let s = cx.s.borrow();
    control_value_in(d, &s, n)
}
/// Lo que se pinta en el control: el valor, salvo en un campo de archivo, donde es el nombre del
/// elegido o cuantos son (vacio sin ninguno).
fn shown_value_in(d: &Document, s: &State, n: NodeId) -> String {
    if local(d, n) != "input" || input_type(d, n) != "file" {
        return control_value_in(d, s, n);
    }
    let files = s.node_extra.get(&n).and_then(|x| x.picked.as_ref()).map(|p| &p.files[..]).unwrap_or_default();
    match files {
        [] => String::new(),
        [one] if one.path.is_none() => one.file.as_ref().map_or(String::new(), |f| f.0.to_string()),
        many => rsm_strings::file_count(many.len()),
    }
}
fn control_value_in(d: &Document, s: &State, n: NodeId) -> String {
    let x = s.node_extra.get(&n);
    match local(d, n).as_str() {
        "input" => {
            let t = input_type(d, n);
            match value_mode(&t) {
                Mode::Value => {
                    let raw = match x.and_then(|x| x.value.clone()) {
                        Some(v) => v,
                        None => sanitize(&t, &get_attr(d, n, "value").unwrap_or_default(), has_attr(d, n, "multiple")),
                    };
                    if t == "range" {
                        let (min, max) = range_bounds(d, n);
                        let v = raw.parse::<f64>().ok().filter(|v| v.is_finite()).unwrap_or(if max < min { min } else { min + (max - min) / 2.0 });
                        let step = get_attr(d, n, "step").and_then(|s| parse_float(&s)).filter(|s| *s > 0.0).unwrap_or(1.0);
                        let base = min;
                        let mut v = v.clamp(min, max);
                        let k = ((v - base) / step).round();
                        v = base + k * step;
                        if v > max {
                            v -= step;
                        }
                        return crate::window_api::fmt_num(v);
                    }
                    raw
                }
                Mode::Default => get_attr(d, n, "value").unwrap_or_default(),
                Mode::DefaultOn => get_attr(d, n, "value").unwrap_or_else(|| "on".into()),
                // Como Chrome: nunca la ruta, solo el nombre del primero.
                Mode::Filename => match x.and_then(|x| x.picked.as_ref()).and_then(|p| p.files.first()) {
                    Some(f) => format!("C:\\fakepath\\{}", f.file.as_ref().map_or("", |f| f.0.as_str())),
                    None => String::new(),
                },
            }
        }
        "textarea" => x.and_then(|x| x.value.clone()).unwrap_or_else(|| textarea_default(d, n)).replace("\r\n", "\n").replace('\r', "\n"),
        "select" => select_options(d, n).into_iter().find(|&o| option_selected_in(d, s, o)).map(|o| option_value(d, o)).unwrap_or_default(),
        "output" => d.text_content(n),
        _ => String::new(),
    }
}
fn textarea_default(d: &Document, n: NodeId) -> String {
    domcore::child_text(d, n)
}

pub(crate) fn checked(cx: &Cx, d: &Document, n: NodeId) -> bool {
    let s = cx.s.borrow();
    checked_in(d, &s, n)
}
fn checked_in(d: &Document, s: &State, n: NodeId) -> bool {
    match s.node_extra.get(&n).and_then(|x| x.checked) {
        Some(c) => c,
        None => has_attr(d, n, "checked"),
    }
}

/// Grupo de radio: misma raiz, mismo formulario y mismo nombre.
fn radio_group(cx: &Cx, d: &Document, n: NodeId) -> Vec<NodeId> {
    let Some(name) = get_attr(d, n, "name").filter(|s| !s.is_empty()) else { return vec![n] };
    let form = form_owner(cx, d, n);
    let root = domcore::root_of(d, n);
    std::iter::once(root)
        .chain(d.descendants(root))
        .filter(|&x| {
            html_is(d, x, "input") && input_type(d, x) == "radio" && get_attr(d, x, "name").as_deref() == Some(name.as_str()) && form_owner(cx, d, x) == form
        })
        .collect()
}

pub(crate) fn set_checked(cx: &Cx, rt: &mut Runtime, n: NodeId, v: bool) -> Res<()> {
    let group = {
        let d = cx.doc();
        if v && html_is(&d, n, "input") && input_type(&d, n) == "radio" { radio_group(cx, &d, n) } else { Vec::new() }
    };
    {
        let mut s = cx.s.borrow_mut();
        for g in group {
            if g != n {
                let x = s.node_extra.entry(g).or_default();
                x.checked = Some(false);
            }
        }
        let x = s.node_extra.entry(n).or_default();
        x.checked = Some(v);
        x.dirty_checked = true;
    }
    state_changed(cx, rt, n);
    Ok(())
}

pub(crate) fn state_changed(cx: &Cx, _rt: &mut Runtime, n: NodeId) {
    // El estilo depende de :checked y compania: se avisa como cambio de atributo vacio.
    // Sin `with_host`, que pondria al dia lo pendiente: escribir solo lo apunta.
    cx.host.borrow_mut().attribute_changed(&cx.doc(), n, "", None);
    cx.doc().note_state_change();
    cx.unsynced.borrow_mut().insert(n);
}

// ---- select y option ----

/// Tras entrar o salir `node` de `parent`, o cambiar su atributo `selected`: si es una opcion (o
/// un grupo) de un `<select>`, la eleccion de este pudo cambiar y quien la pinta debe saberlo.
pub(crate) fn options_changed(cx: &Cx, rt: &mut Runtime, parent: NodeId, node: NodeId) {
    let select = {
        let d = cx.doc();
        let option = html_is(&d, node, "option") || html_is(&d, node, "optgroup");
        match option {
            true if html_is(&d, parent, "select") => Some(parent),
            true if html_is(&d, parent, "optgroup") => d.get(parent).and_then(|x| x.parent()).filter(|&g| html_is(&d, g, "select")),
            _ => None,
        }
    };
    if let Some(select) = select {
        state_changed(cx, rt, select);
    }
}

pub(crate) fn select_options(d: &Document, sel: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    for c in d.children(sel) {
        if html_is(d, c, "option") {
            out.push(c);
        } else if html_is(d, c, "optgroup") {
            out.extend(d.children(c).filter(|&o| html_is(d, o, "option")));
        }
    }
    out
}
fn option_select(d: &Document, o: NodeId) -> Option<NodeId> {
    let p = d.get(o)?.parent()?;
    if html_is(d, p, "select") {
        return Some(p);
    }
    if html_is(d, p, "optgroup") {
        return d.get(p)?.parent().filter(|&g| html_is(d, g, "select"));
    }
    None
}
fn display_size(d: &Document, sel: NodeId) -> u32 {
    get_attr(d, sel, "size").and_then(|s| parse_int(&s)).filter(|&v| v > 0).map_or(if has_attr(d, sel, "multiple") { 4 } else { 1 }, |v| v as u32)
}
fn explicit_selected(d: &Document, s: &State, o: NodeId) -> bool {
    match s.node_extra.get(&o).and_then(|x| x.selected) {
        Some(v) => v,
        None => has_attr(d, o, "selected"),
    }
}
fn option_disabled(d: &Document, o: NodeId) -> bool {
    has_attr(d, o, "disabled") || d.get(o).and_then(|x| x.parent()).is_some_and(|p| html_is(d, p, "optgroup") && has_attr(d, p, "disabled"))
}
fn option_selected_in(d: &Document, s: &State, o: NodeId) -> bool {
    let Some(sel) = option_select(d, o) else { return explicit_selected(d, s, o) };
    if has_attr(d, sel, "multiple") {
        return explicit_selected(d, s, o);
    }
    let opts = select_options(d, sel);
    // Una sola seleccionada: la ultima marcada, o la primera no deshabilitada.
    let chosen = opts
        .iter()
        .rev()
        .find(|&&x| explicit_selected(d, s, x))
        .copied()
        .or_else(|| if display_size(d, sel) == 1 { opts.iter().find(|&&x| !option_disabled(d, x)).copied() } else { None });
    chosen == Some(o)
}
/// Las opciones elegidas de un `<select>`, de una sola pasada (hay listas de miles).
fn selected_options(d: &Document, s: &State, sel: NodeId) -> Vec<NodeId> {
    let opts = select_options(d, sel);
    let mut marked = opts.iter().copied().filter(|&o| explicit_selected(d, s, o));
    if has_attr(d, sel, "multiple") {
        return marked.collect();
    }
    let first = || opts.iter().copied().find(|&o| display_size(d, sel) == 1 && !option_disabled(d, o));
    marked.next_back().or_else(first).into_iter().collect()
}
pub(crate) fn option_selected(cx: &Cx, d: &Document, o: NodeId) -> bool {
    let s = cx.s.borrow();
    option_selected_in(d, &s, o)
}
fn option_text(d: &Document, o: NodeId) -> String {
    let mut t = String::new();
    for x in d.descendants(o) {
        if d.ancestors(x).take_while(|&a| a != o).any(|a| html_is(d, a, "script")) {
            continue;
        }
        if let Some(s) = d.get(x).and_then(|y| y.as_text()) {
            t.push_str(s);
        }
    }
    t.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}
fn option_value(d: &Document, o: NodeId) -> String {
    get_attr(d, o, "value").unwrap_or_else(|| option_text(d, o))
}
fn select_option(cx: &Cx, rt: &mut Runtime, o: NodeId, v: bool) {
    let others = {
        let d = cx.doc();
        match option_select(&d, o) {
            Some(sel) if v && !has_attr(&d, sel, "multiple") => select_options(&d, sel),
            _ => Vec::new(),
        }
    };
    {
        let mut s = cx.s.borrow_mut();
        for x in others {
            if x != o {
                let e = s.node_extra.entry(x).or_default();
                e.selected = Some(false);
            }
        }
        let e = s.node_extra.entry(o).or_default();
        e.selected = Some(v);
        e.dirty_selected = true;
    }
    state_changed(cx, rt, o);
    // Quien muestra la eleccion es el `<select>`: sin avisar de el seguiria la anterior.
    let select = option_select(&cx.doc(), o);
    if let Some(select) = select {
        state_changed(cx, rt, select);
    }
}
fn selected_index(cx: &Cx, sel: NodeId) -> i32 {
    let d = cx.doc();
    let s = cx.s.borrow();
    select_options(&d, sel).iter().position(|&o| option_selected_in(&d, &s, o)).map_or(-1, |i| i as i32)
}
fn set_selected_index(cx: &Cx, rt: &mut Runtime, sel: NodeId, i: i32) {
    let opts = select_options(&cx.doc(), sel);
    {
        let mut s = cx.s.borrow_mut();
        for &o in &opts {
            let e = s.node_extra.entry(o).or_default();
            e.selected = Some(false);
        }
    }
    if i >= 0
        && let Some(&o) = opts.get(i as usize)
    {
        select_option(cx, rt, o, true);
    } else {
        state_changed(cx, rt, sel);
    }
}
/// El `select` de una coleccion `options`.
fn options_root(cx: &Cx, data: u64) -> Option<NodeId> {
    match cx.s.borrow().objs.get(data) {
        Some(ObjData::Collection(c)) if c.kind == crate::collections::CollKind::Options => Some(c.root),
        _ => None,
    }
}
fn coll_root(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<NodeId> {
    match cx.obj_data(rt, v).and_then(|d| options_root(cx, d)) {
        Some(n) => Ok(n),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}
pub(crate) fn options_set_length(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let sel = coll_root(cx, rt, call.this)?;
    set_length(cx, rt, sel, call.arg(0))
}
fn set_length(cx: &Cx, rt: &mut Runtime, sel: NodeId, v: Value) -> HostResult {
    let n = to_u32(cx, rt, v)?.min(100_000);
    let opts = select_options(&cx.doc(), sel);
    if (n as usize) < opts.len() {
        for &o in &opts[n as usize..] {
            domcore::remove(cx, rt, o, false)?;
        }
    } else {
        for _ in opts.len()..n as usize {
            let o = domcore::create_element(cx, rt, Namespace::Html, "option")?;
            domcore::append(cx, rt, o, sel)?;
        }
    }
    UNDEF
}
pub(crate) fn options_selected_index_get(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let sel = coll_root(cx, rt, call.this)?;
    num(selected_index(cx, sel) as f64)
}
pub(crate) fn options_selected_index_set(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let sel = coll_root(cx, rt, call.this)?;
    let i = to_i32(cx, rt, call.arg(0))?;
    set_selected_index(cx, rt, sel, i);
    UNDEF
}
fn add_option(cx: &Cx, rt: &mut Runtime, sel: NodeId, call: &CallInfo) -> HostResult {
    let Some(el) = cx.node_of(rt, call.arg(0)).filter(|&n| {
        let d = cx.doc();
        html_is(&d, n, "option") || html_is(&d, n, "optgroup")
    }) else {
        return Err(cx.type_error(rt, "The provided value is not of type '(HTMLOptionElement or HTMLOptGroupElement)'."));
    };
    if domcore::is_inclusive_ancestor(&cx.doc(), el, sel) {
        return Err(dom_err(cx, rt, "HierarchyRequestError", "The new element contains the select."));
    }
    let before = call.arg(1);
    let reference = if before.is_nullish() {
        None
    } else if let Some(b) = cx.node_of(rt, before) {
        if !domcore::is_inclusive_ancestor(&cx.doc(), sel, b) {
            return Err(dom_err(cx, rt, "NotFoundError", "The node before which the new node is to be inserted is not a descendant of this node."));
        }
        Some(b)
    } else {
        let i = to_i32(cx, rt, before)?;
        select_options(&cx.doc(), sel).get(i.max(0) as usize).copied().filter(|_| i >= 0)
    };
    let parent = reference.and_then(|r| domcore::parent(&cx.doc(), r)).unwrap_or(sel);
    domcore::pre_insert(cx, rt, el, parent, reference)?;
    UNDEF
}
pub(crate) fn options_add(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let sel = coll_root(cx, rt, call.this)?;
    add_option(cx, rt, sel, call)
}
fn remove_index(cx: &Cx, rt: &mut Runtime, sel: NodeId, i: i32) -> HostResult {
    if i < 0 {
        return UNDEF;
    }
    let o = select_options(&cx.doc(), sel).get(i as usize).copied();
    if let Some(o) = o {
        domcore::remove(cx, rt, o, false)?;
    }
    UNDEF
}
pub(crate) fn options_remove(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let sel = coll_root(cx, rt, call.this)?;
    let i = to_i32(cx, rt, call.arg(0))?;
    remove_index(cx, rt, sel, i)
}
fn set_option_at(cx: &Cx, rt: &mut Runtime, sel: NodeId, i: u32, v: Value) -> Res<bool> {
    if v.is_null() {
        remove_index(cx, rt, sel, i as i32)?;
        return Ok(true);
    }
    let Some(o) = cx.node_of(rt, v).filter(|&n| html_is(&cx.doc(), n, "option")) else {
        return Err(cx.type_error(rt, "The provided value is not of type 'HTMLOptionElement'."));
    };
    let opts = select_options(&cx.doc(), sel);
    if (i as usize) < opts.len() {
        let old = opts[i as usize];
        let p = domcore::parent(&cx.doc(), old).unwrap_or(sel);
        domcore::replace(cx, rt, old, o, p)?;
    } else {
        for _ in opts.len()..(i as usize).min(100_000) {
            let e = domcore::create_element(cx, rt, Namespace::Html, "option")?;
            domcore::append(cx, rt, e, sel)?;
        }
        domcore::append(cx, rt, o, sel)?;
    }
    Ok(true)
}
pub(crate) fn options_index_set(cx: &Cx, rt: &mut Runtime, data: u64, i: u32, v: Value) -> Result<bool, Value> {
    match options_root(cx, data) {
        Some(sel) => set_option_at(cx, rt, sel, i, v),
        None => Ok(false),
    }
}

// ---- tablas ----

pub(crate) fn table_rows(d: &Document, t: NodeId) -> Vec<NodeId> {
    let mut head = Vec::new();
    let mut mid = Vec::new();
    let mut foot = Vec::new();
    let rows = |s: NodeId| -> Vec<NodeId> { d.children(s).filter(|&r| html_is(d, r, "tr")).collect() };
    if !html_is(d, t, "table") {
        return rows(t);
    }
    for c in d.children(t) {
        match local(d, c).as_str() {
            "thead" => head.extend(rows(c)),
            "tfoot" => foot.extend(rows(c)),
            "tbody" => mid.extend(rows(c)),
            "tr" => mid.push(c),
            _ => {}
        }
    }
    head.extend(mid);
    head.extend(foot);
    head
}

// ---- etiquetas ----

fn label_control(d: &Document, l: NodeId) -> Option<NodeId> {
    match get_attr(d, l, "for") {
        Some(id) => {
            let root = domcore::root_of(d, l);
            std::iter::once(root)
                .chain(d.descendants(root))
                .find(|&x| d.element(x).is_some_and(|e| e.attr("id") == Some(id.as_str())))
                .filter(|&x| is_labelable(d, x))
        }
        None => d.descendants(l).find(|&x| is_labelable(d, x)),
    }
}
pub(crate) fn labels_of(_cx: &Cx, d: &Document, ctrl: NodeId) -> Vec<NodeId> {
    if !is_labelable(d, ctrl) {
        return Vec::new();
    }
    let root = domcore::root_of(d, ctrl);
    d.descendants(root).filter(|&l| html_is(d, l, "label") && label_control(d, l) == Some(ctrl)).collect()
}

// ---- deshabilitado y validez ----

#[doc(hidden)] // interno de rsm-webapi
pub fn is_disabled(d: &Document, n: NodeId) -> bool {
    let tag = tag(d, n);
    let name = tag.as_deref().unwrap_or_default();
    if matches!(name, "button" | "input" | "select" | "textarea" | "fieldset" | "optgroup") && has_attr(d, n, "disabled") {
        return true;
    }
    if name == "option" {
        return option_disabled(d, n);
    }
    if !matches!(name, "button" | "input" | "select" | "textarea" | "fieldset") {
        return false;
    }
    // Un fieldset deshabilitado deshabilita lo que contiene, salvo su primera leyenda.
    let mut child = n;
    for a in d.ancestors(n) {
        if html_is(d, a, "fieldset") && has_attr(d, a, "disabled") {
            let first_legend = d.children(a).find(|&c| html_is(d, c, "legend"));
            if first_legend != Some(child) {
                return true;
            }
        }
        child = a;
    }
    false
}

fn will_validate(d: &Document, n: NodeId) -> bool {
    let name = local(d, n);
    if !matches!(name.as_str(), "input" | "select" | "textarea" | "button") {
        return false;
    }
    if is_disabled(d, n) || d.ancestors(n).any(|a| html_is(d, a, "datalist")) {
        return false;
    }
    match name.as_str() {
        "input" => {
            let t = input_type(d, n);
            !matches!(t.as_str(), "hidden" | "reset" | "button") && !has_attr(d, n, "readonly")
        }
        "button" => {
            let t = get_attr(d, n, "type").unwrap_or_default().to_ascii_lowercase();
            !(t == "reset" || t == "button")
        }
        "textarea" => !has_attr(d, n, "readonly"),
        _ => true,
    }
}

#[derive(Default, Clone, Copy)]
struct Validity {
    value_missing: bool,
    type_mismatch: bool,
    pattern_mismatch: bool,
    too_long: bool,
    too_short: bool,
    range_underflow: bool,
    range_overflow: bool,
    step_mismatch: bool,
    custom_error: bool,
}
impl Validity {
    fn valid(&self) -> bool {
        !(self.value_missing
            || self.type_mismatch
            || self.pattern_mismatch
            || self.too_long
            || self.too_short
            || self.range_underflow
            || self.range_overflow
            || self.step_mismatch
            || self.custom_error)
    }
}

fn numeric_value(t: &str, v: &str) -> Option<f64> {
    match t {
        "number" | "range" => v.parse::<f64>().ok().filter(|x| x.is_finite()),
        "date" => is_valid_date(v).map(|(y, m, d)| days_from_civil(y, m, d) as f64 * 86_400_000.0),
        "month" => {
            let (y, m) = v.split_once('-')?;
            let (y, m): (i64, i64) = (y.parse().ok()?, m.parse().ok()?);
            Some(((y - 1970) * 12 + m - 1) as f64)
        }
        "time" => is_valid_time(v),
        "datetime-local" => {
            let (dd, tt) = v.split_once('T')?;
            let (y, m, d) = is_valid_date(dd)?;
            Some(days_from_civil(y, m, d) as f64 * 86_400_000.0 + is_valid_time(tt)?)
        }
        "week" => {
            let (y, w) = v.split_once("-W")?;
            let (y, w): (i64, i64) = (y.parse().ok()?, w.parse().ok()?);
            // Lunes de la semana 1 ISO.
            let jan4 = days_from_civil(y, 1, 4);
            let wd = (jan4 + 3).rem_euclid(7);
            Some(((jan4 - wd) + (w - 1) * 7) as f64 * 86_400_000.0)
        }
        _ => None,
    }
}
fn default_step(t: &str) -> Option<(f64, f64)> {
    // (paso por defecto, escala)
    match t {
        "number" | "range" => Some((1.0, 1.0)),
        "date" => Some((1.0, 86_400_000.0)),
        "month" => Some((1.0, 1.0)),
        "week" => Some((1.0, 604_800_000.0)),
        "time" | "datetime-local" => Some((60.0, 1000.0)),
        _ => None,
    }
}

fn validity_of(cx: &Cx, rt: &mut Runtime, n: NodeId) -> Res<Validity> {
    let (mut v, pattern, value) = {
        let d = cx.doc();
        let s = cx.s.borrow();
        let mut v = Validity { custom_error: s.node_extra.get(&n).is_some_and(|x| !x.custom_validity.is_empty()), ..Default::default() };
        if !will_validate(&d, n) {
            return Ok(Validity::default());
        }
        let name = local(&d, n);
        let value = control_value_in(&d, &s, n);
        let required = has_attr(&d, n, "required");
        let mut pattern = None;
        match name.as_str() {
            "input" => {
                let t = input_type(&d, n);
                if required {
                    v.value_missing = match t.as_str() {
                        "checkbox" => !checked_in(&d, &s, n),
                        "radio" => {
                            drop(s);
                            let group = radio_group(cx, &d, n);
                            let s = cx.s.borrow();
                            !group.iter().any(|&g| checked_in(&d, &s, g))
                        }
                        "file" => s.node_extra.get(&n).and_then(|x| x.picked.as_ref()).is_none_or(|p| p.files.is_empty()),
                        _ => value_mode(&t) == Mode::Value && value.is_empty(),
                    };
                }
                let s = cx.s.borrow();
                let dirty = s.node_extra.get(&n).is_some_and(|x| x.dirty_value);
                if !value.is_empty() {
                    match t.as_str() {
                        "email" => {
                            let ok = |e: &str| {
                                e.split_once('@').is_some_and(|(a, b)| {
                                    !a.is_empty() && !b.is_empty() && !b.starts_with('.') && !b.ends_with('.') && !e.contains(char::is_whitespace)
                                })
                            };
                            v.type_mismatch = if has_attr(&d, n, "multiple") { value.split(',').any(|x| !ok(x)) } else { !ok(&value) };
                        }
                        "url" => v.type_mismatch = rsm_url::Url::parse(&value).is_err(),
                        _ => {}
                    }
                    if matches!(t.as_str(), "text" | "search" | "url" | "tel" | "email" | "password")
                        && let Some(p) = get_attr(&d, n, "pattern")
                    {
                        pattern = Some(p);
                    }
                    let len = value.encode_utf16().count() as i64;
                    if dirty {
                        if let Some(max) = get_attr(&d, n, "maxlength").and_then(|x| parse_int(&x)).filter(|x| *x >= 0) {
                            v.too_long = len > max;
                        }
                        if let Some(min) = get_attr(&d, n, "minlength").and_then(|x| parse_int(&x)).filter(|x| *x >= 0) {
                            v.too_short = len < min;
                        }
                    }
                    if let Some(x) = numeric_value(&t, &value) {
                        if let Some(min) = get_attr(&d, n, "min").and_then(|m| numeric_value(&t, &m)) {
                            v.range_underflow = x < min;
                        }
                        if let Some(max) = get_attr(&d, n, "max").and_then(|m| numeric_value(&t, &m)) {
                            v.range_overflow = x > max;
                        }
                        if let Some((def, scale)) = default_step(&t) {
                            let step_attr = get_attr(&d, n, "step");
                            if !step_attr.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("any")) {
                                let step = step_attr.and_then(|s| parse_float(&s)).filter(|s| *s > 0.0).unwrap_or(def) * scale;
                                let base = get_attr(&d, n, "min")
                                    .and_then(|m| numeric_value(&t, &m))
                                    .or_else(|| get_attr(&d, n, "value").and_then(|m| numeric_value(&t, &m)))
                                    .unwrap_or(0.0);
                                let k = (x - base) / step;
                                v.step_mismatch = (k - k.round()).abs() > 1e-9 * k.abs().max(1.0);
                            }
                        }
                    }
                }
            }
            "textarea" => {
                if required && value.is_empty() {
                    v.value_missing = true;
                }
                let s = cx.s.borrow();
                if s.node_extra.get(&n).is_some_and(|x| x.dirty_value) {
                    let len = value.encode_utf16().count() as i64;
                    if let Some(max) = get_attr(&d, n, "maxlength").and_then(|x| parse_int(&x)).filter(|x| *x >= 0) {
                        v.too_long = len > max;
                    }
                    if let Some(min) = get_attr(&d, n, "minlength").and_then(|x| parse_int(&x)).filter(|x| *x >= 0) {
                        v.too_short = len < min && len > 0;
                    }
                }
            }
            "select" if required => {
                let opts = select_options(&d, n);
                let s = cx.s.borrow();
                let sel: Vec<NodeId> = opts.iter().copied().filter(|&o| option_selected_in(&d, &s, o)).collect();
                let placeholder = !has_attr(&d, n, "multiple")
                    && display_size(&d, n) == 1
                    && opts.first().is_some_and(|&o| option_value(&d, o).is_empty() && d.get(o).and_then(|x| x.parent()) == Some(n));
                v.value_missing = sel.is_empty() || (placeholder && sel.len() == 1 && Some(&sel[0]) == opts.first());
            }
            _ => {}
        }
        (v, pattern, value)
    };
    if let Some(p) = pattern {
        let f = cx.misc(rt, "patternTest");
        let pv = rt.string(&p)?;
        let vv = rt.string(&value)?;
        let multiple = has_attr(&cx.doc(), n, "multiple");
        match rt.call_raw(f, Value::UNDEFINED, &[pv, vv, Value::boolean(multiple)]) {
            Ok(r) => v.pattern_mismatch = r == Value::FALSE,
            Err(e) if cx.is_term(e) => return Err(e),
            Err(_) => {}
        }
    }
    Ok(v)
}

fn validation_message(cx: &Cx, rt: &mut Runtime, n: NodeId) -> Res<String> {
    let v = validity_of(cx, rt, n)?;
    let custom = cx.s.borrow().node_extra.get(&n).map(|x| x.custom_validity.clone()).unwrap_or_default();
    if !custom.is_empty() {
        return Ok(custom);
    }
    // Los mismos textos que la burbuja del navegador, en el idioma de la interfaz.
    let d = cx.doc();
    let kind = if local(&d, n) == "input" { input_type(&d, n) } else { local(&d, n) };
    let len = || control_value_in(&d, &cx.s.borrow(), n).encode_utf16().count();
    let limit = |a: &str| get_attr(&d, n, a).and_then(|x| parse_int(&x)).map_or(0, |x| x.max(0) as usize);
    let bound = |a: &str| get_attr(&d, n, a).map(|x| x.trim().to_string()).unwrap_or_default();
    use rsm_strings as t;
    Ok(if v.value_missing {
        match kind.as_str() {
            "checkbox" => t::FORM_CHECKBOX.into(),
            "radio" => t::FORM_RADIO.into(),
            "select" => t::FORM_SELECT.into(),
            "file" => t::FORM_FILE.into(),
            _ => t::FORM_REQUIRED.into(),
        }
    } else if v.type_mismatch {
        match kind.as_str() {
            "email" => t::FORM_EMAIL.into(),
            "url" => t::FORM_URL.into(),
            _ => t::FORM_INVALID.into(),
        }
    } else if v.pattern_mismatch {
        t::FORM_PATTERN.into()
    } else if v.too_long {
        t::form_too_long(limit("maxlength"), len())
    } else if v.too_short {
        t::form_too_short(limit("minlength"), len())
    } else if v.range_underflow {
        t::form_under_min(&bound("min"))
    } else if v.range_overflow {
        t::form_over_max(&bound("max"))
    } else if v.step_mismatch {
        t::FORM_INVALID.into()
    } else {
        String::new()
    })
}

/// `checkValidity` de un control; dispara `invalid` si no es valido.
fn check_control(cx: &Cx, rt: &mut Runtime, n: NodeId) -> Res<bool> {
    let v = validity_of(cx, rt, n)?;
    if v.valid() {
        return Ok(true);
    }
    events::fire(cx, rt, Tgt::Node(n), "invalid", false, true, true)?;
    Ok(false)
}
fn check_form(cx: &Cx, rt: &mut Runtime, f: NodeId) -> Res<bool> {
    let controls = form_controls(cx, f);
    let mut ok = true;
    for c in controls {
        if is_submittable(&cx.doc(), c) && !check_control(cx, rt, c)? {
            ok = false;
        }
    }
    Ok(ok)
}
fn form_controls(cx: &Cx, f: NodeId) -> Vec<NodeId> {
    let d = cx.doc();
    let root = domcore::root_of(&d, f);
    d.descendants(root).filter(|&n| is_listed(&d, n) && form_owner(cx, &d, n) == Some(f)).collect()
}

/// Indicadores de estado para el estilo (`:checked`, `:invalid`, `:modal`...).
pub(crate) fn state_flags(cx: &Cx, d: &Document, s: &State, n: NodeId) -> u32 {
    let Some(e) = d.element(n) else { return 0 };
    if e.namespace != Namespace::Html {
        return 0;
    }
    let mut f = 0;
    let x = s.node_extra.get(&n);
    if x.is_some_and(|x| x.popover_open) {
        f |= StateFlags::POPOVER_OPEN.0;
    }
    match &*e.name.as_str() {
        "input" => {
            let t = input_type(d, n);
            if t == "checkbox" || t == "radio" {
                f |= StateFlags::CHECKED_DIRTY.0;
                if checked_in(d, s, n) {
                    f |= StateFlags::CHECKED.0;
                }
            }
            if x.is_some_and(|x| x.indeterminate) && t == "checkbox" {
                f |= StateFlags::INDETERMINATE.0;
            }
            if x.is_some_and(|x| x.dirty_value) {
                f |= StateFlags::VALUE_DIRTY.0;
            }
            if !control_value_in(d, s, n).is_empty() {
                f |= StateFlags::HAS_VALUE.0;
            }
            if has_attr(d, n, "required") && value_mode(&t) == Mode::Value && control_value_in(d, s, n).is_empty() && will_validate(d, n) {
                f |= StateFlags::INVALID.0;
            }
            if x.is_some_and(|x| !x.custom_validity.is_empty()) && will_validate(d, n) {
                f |= StateFlags::INVALID.0;
            }
            let v = control_value_in(d, s, n);
            if let Some(val) = numeric_value(&t, &v) {
                let lo = get_attr(d, n, "min").and_then(|m| numeric_value(&t, &m));
                let hi = get_attr(d, n, "max").and_then(|m| numeric_value(&t, &m));
                if lo.is_some_and(|l| val < l) || hi.is_some_and(|h| val > h) {
                    f |= StateFlags::OUT_OF_RANGE.0;
                }
            }
        }
        "option" => {
            f |= StateFlags::CHECKED_DIRTY.0;
            if option_selected_in(d, s, n) {
                f |= StateFlags::CHECKED.0;
            }
        }
        "textarea" => {
            if x.is_some_and(|x| x.dirty_value) {
                f |= StateFlags::VALUE_DIRTY.0;
            }
            if has_attr(d, n, "required") && control_value_in(d, s, n).is_empty() && will_validate(d, n) {
                f |= StateFlags::INVALID.0;
            }
        }
        "dialog" if x.is_some_and(|x| x.dialog_modal) && has_attr(d, n, "open") => {
            f |= StateFlags::MODAL.0;
        }
        _ => {}
    }
    let _ = cx;
    f
}

// ---- envio ----

/// Valor de una entrada del conjunto de datos de un formulario.
#[derive(Clone)]
#[doc(hidden)] // interno de rsm-webapi
pub enum Entry {
    Str(String),
    /// Un `Blob` o `File`, con el nombre con el que se envia.
    File(BlobData),
}

/// Los pares de un envio como texto (el `formData` del evento `navigate`).
#[doc(hidden)] // interno de rsm-webapi
pub fn entry_texts(cx: &Cx, form: NodeId, submitter: Option<NodeId>) -> Vec<(String, String)> {
    entry_list(cx, form, submitter, "UTF-8").iter().map(|(k, v)| (k.clone(), entry_str(v).to_string())).collect()
}

/// "constructing the entry list".
/// Lista de entradas de un formulario; `charset` es el valor de un `_charset_` oculto.
pub(crate) fn entry_list(cx: &Cx, form: NodeId, submitter: Option<NodeId>, charset: &str) -> Vec<(String, Entry)> {
    let controls = form_controls(cx, form);
    let d = cx.doc();
    let s = cx.s.borrow();
    let mut out = Vec::new();
    for n in controls {
        if !is_submittable(&d, n) || is_disabled(&d, n) || d.ancestors(n).any(|a| html_is(&d, a, "datalist")) {
            continue;
        }
        let name_s = local(&d, n);
        let is_button = name_s == "button" || (name_s == "input" && matches!(input_type(&d, n).as_str(), "submit" | "image" | "reset" | "button"));
        if is_button && Some(n) != submitter {
            continue;
        }
        let t = if name_s == "input" { input_type(&d, n) } else { String::new() };
        if (t == "checkbox" || t == "radio") && !checked_in(&d, &s, n) {
            continue;
        }
        let name = get_attr(&d, n, "name").unwrap_or_default();
        if t == "image" {
            let p = if name.is_empty() { String::new() } else { format!("{name}.") };
            out.push((format!("{p}x"), Entry::Str("0".into())));
            out.push((format!("{p}y"), Entry::Str("0".into())));
            continue;
        }
        if name.is_empty() {
            continue;
        }
        match name_s.as_str() {
            "select" => {
                for o in select_options(&d, n) {
                    if option_selected_in(&d, &s, o) && !option_disabled(&d, o) {
                        out.push((name.clone(), Entry::Str(option_value(&d, o))));
                    }
                }
            }
            "input" if t == "file" => match s.node_extra.get(&n).and_then(|x| x.picked.as_ref()) {
                Some(p) if !p.files.is_empty() => out.extend(p.files.iter().map(|f| (name.clone(), Entry::File(f.clone())))),
                _ => out.push((name.clone(), Entry::File(BlobData::no_file()))),
            },
            "input" if t == "hidden" && name.eq_ignore_ascii_case("_charset_") => out.push((name.clone(), Entry::Str(charset.into()))),
            "textarea" => out.push((name.clone(), Entry::Str(control_value_in(&d, &s, n).replace('\n', "\r\n")))),
            _ => out.push((name.clone(), Entry::Str(control_value_in(&d, &s, n)))),
        }
        if (name_s == "textarea" || matches!(t.as_str(), "text" | "search"))
            && let Some(dn) = get_attr(&d, n, "dirname").filter(|x| !x.is_empty())
        {
            out.push((dn, Entry::Str("ltr".into())));
        }
    }
    out
}

/// Lo que va de una entrada donde solo cabe texto (`urlencoded`, `text/plain`): de un archivo, su
/// nombre.
fn entry_str(e: &Entry) -> &str {
    match e {
        Entry::Str(s) => s,
        Entry::File(b) => b.file.as_ref().map_or("", |f| f.0.as_str()),
    }
}

/// "construct the entry list": lo reunido de los controles, despues de que el evento `formdata` lo
/// haya podido cambiar. `None` si ya se esta construyendo la de ese formulario.
pub(crate) fn construct_entries(cx: &Cx, rt: &mut Runtime, form: NodeId, submitter: Option<NodeId>, charset: &str) -> Res<Option<Vec<(String, Entry)>>> {
    if cx.s.borrow().node_extra.get(&form).is_some_and(|x| x.flag & BUILDING_ENTRIES != 0) {
        return Ok(None);
    }
    cx.s.borrow_mut().node_extra.entry(form).or_default().flag |= BUILDING_ENTRIES;
    let out = fire_formdata(cx, rt, form, entry_list(cx, form, submitter, charset));
    if let Some(x) = cx.s.borrow_mut().node_extra.get_mut(&form) {
        x.flag &= !BUILDING_ENTRIES;
    }
    out.map(Some)
}

/// Marca de `node_extra.flag` mientras corre `formdata`.
const BUILDING_ENTRIES: u32 = 4;

fn fire_formdata(cx: &Cx, rt: &mut Runtime, form: NodeId, list: Vec<(String, Entry)>) -> Res<Vec<(String, Entry)>> {
    let fd = crate::data::new_form_data(cx, rt, list)?;
    let keep = rt.root(fd);
    let out = (|| {
        let fw = cx.wrap(rt, form)?;
        let (ev, d) = events::new_event(cx, rt, "FormDataEvent", "formdata", true, false)?;
        events::with_event(cx, d, |e| e.trusted = true);
        cx.slot_set(rt, ev, "formData", keep.get(rt))?;
        events::dispatch(cx, rt, Tgt::Node(form), fw, ev, d)?;
        let v = keep.get(rt);
        let entries = crate::data::form_data_entries(cx, rt, v).unwrap_or_default();
        Ok(entries
            .into_iter()
            .map(|(k, v)| match v {
                crate::data::FdValue::Str(s) => (k, Entry::Str(s)),
                crate::data::FdValue::File(b) => (k, Entry::File(b)),
            })
            .collect())
    })();
    drop(keep);
    out
}

/// Cuerpo `multipart/form-data`, con nombres, nombres de archivo y valores en `enc` (`&#NNNN;` lo
/// que no cabe) y los bytes de cada archivo tal cual. `None` si pasaria de lo que puede ocupar un
/// `Blob`: la lista puede repetir uno grande tantas veces como se quiera.
#[doc(hidden)] // interno de rsm-webapi
pub fn multipart(entries: &[(String, Entry)], boundary: &str, enc: Encoding) -> Option<BlobBytes> {
    let crlf = |s: &str| s.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n");
    let esc = |s: &str| s.replace('\n', "%0A").replace('\r', "%0D").replace('"', "%22");
    // Los archivos elegidos quedan como rangos; `held` cuenta lo que ya esta en memoria.
    let (mut pieces, mut out, mut held) = (Vec::new(), Vec::new(), 0usize);
    for (k, v) in entries {
        out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        out.extend_from_slice(b"Content-Disposition: form-data; name=\"");
        out.extend_from_slice(&rsm_html::encoding::encode(enc, &esc(&crlf(k))));
        match v {
            Entry::Str(s) => {
                out.extend_from_slice(b"\"\r\n\r\n");
                out.extend_from_slice(&rsm_html::encoding::encode(enc, &crlf(s)));
            }
            Entry::File(b) => {
                out.extend_from_slice(b"\"; filename=\"");
                // De una carpeta elegida, con su ruta dentro de ella, como Chrome.
                out.extend_from_slice(&rsm_html::encoding::encode(enc, &esc(b.path.as_deref().unwrap_or(entry_str(v)))));
                let ty = if b.ty.is_empty() || b.ty.contains(['\r', '\n']) { "application/octet-stream" } else { &b.ty };
                out.extend_from_slice(format!("\"\r\nContent-Type: {ty}\r\n\r\n").as_bytes());
                for piece in b.bytes.pieces() {
                    match piece {
                        Piece::Mem(m) if held + out.len() + m.len() <= crate::limits::MAX_BLOB_BYTES => out.extend_from_slice(&m),
                        Piece::Mem(_) => return None,
                        file => {
                            held += out.len();
                            pieces.push(Piece::Mem(std::mem::take(&mut out).into()));
                            pieces.push(file);
                        }
                    }
                }
            }
        }
        out.extend_from_slice(b"\r\n");
        if held + out.len() > crate::limits::MAX_BLOB_BYTES {
            return None;
        }
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    if pieces.is_empty() {
        return Some(out.into());
    }
    pieces.push(Piece::Mem(out.into()));
    Some(BlobBytes::from_pieces(pieces))
}

/// El usuario envia el formulario sin pulsar su boton (Intro en un campo).
#[doc(hidden)] // interno de rsm-webapi
pub fn implicit_submission(cx: &Cx, rt: &mut Runtime, form: NodeId, submitter: Option<NodeId>) -> Res<()> {
    submit_form(cx, rt, form, submitter, false)
}

fn submit_form(cx: &Cx, rt: &mut Runtime, form: NodeId, submitter: Option<NodeId>, from_method: bool) -> Res<()> {
    {
        let x = cx.s.borrow().node_extra.get(&form).map_or(0, |x| x.flag);
        if x & 1 != 0 {
            return Ok(());
        }
    }
    // Como Chrome: sin `allow-forms` no pasa nada, ni validacion, ni `submit`, ni `javascript:`.
    if sandboxed(cx) {
        cx.console(ConsoleLevel::Warn, "form submission blocked: the frame is sandboxed without 'allow-forms'");
        return Ok(());
    }
    if !from_method {
        let novalidate = {
            let d = cx.doc();
            has_attr(&d, form, "novalidate") || submitter.is_some_and(|s| has_attr(&d, s, "formnovalidate"))
        };
        if !novalidate && !check_form(cx, rt, form)? {
            return Ok(());
        }
        let fw = cx.wrap(rt, form)?;
        let (ev, d) = events::new_event(cx, rt, "SubmitEvent", "submit", true, true)?;
        events::with_event(cx, d, |e| e.trusted = true);
        let sv_ = cx.wrap_opt(rt, submitter)?;
        cx.slot_set(rt, ev, "submitter", sv_)?;
        if !events::dispatch(cx, rt, Tgt::Node(form), fw, ev, d)? {
            return Ok(());
        }
    }
    let attr = |name: &str, button_attr: &str| -> Option<String> {
        let d = cx.doc();
        submitter.and_then(|s| get_attr(&d, s, button_attr)).or_else(|| get_attr(&d, form, name))
    };
    // "Pick an encoding for the form": la primera etiqueta valida de `accept-charset` o la del documento.
    let enc = match get_attr(&cx.doc(), form, "accept-charset") {
        Some(list) => list.split(|c: char| c.is_ascii_whitespace()).find_map(|l| Encoding::for_label(l.as_bytes())).unwrap_or(Encoding::Utf8),
        None => crate::page::doc_encoding(cx),
    }
    .output_encoding();
    let Some(entries) = construct_entries(cx, rt, form, submitter, enc.name())? else { return Ok(()) };
    // `formdata` pudo quitar el formulario del documento.
    if !cx.doc().is_connected(form) {
        return Ok(());
    }
    let action = attr("action", "formaction").filter(|s| !s.is_empty());
    let url = match action {
        Some(a) => crate::page::resolve(cx, &a),
        None => Some(crate::page::doc_url(cx)),
    };
    let Some(mut url) = url else { return Ok(()) };
    let method = attr("method", "formmethod").unwrap_or_default().to_ascii_lowercase();
    let enctype = attr("enctype", "formenctype").unwrap_or_default().to_ascii_lowercase();
    let target = attr("target", "formtarget").unwrap_or_default();
    if method == "dialog" {
        let dialog = cx.doc().ancestors(form).find(|&a| html_is(&cx.doc(), a, "dialog"));
        if let Some(dl) = dialog {
            let rv = submitter.map(|s| get_attr(&cx.doc(), s, "value").unwrap_or_default());
            close_dialog(cx, rt, dl, rv)?;
        }
        return Ok(());
    }
    let pairs: Vec<(String, String)> = entries.iter().map(|(k, v)| (k.clone(), entry_str(v).to_string())).collect();
    let encoded = rsm_url::form_urlencoded::serialize_encoded(pairs.iter().map(|(a, b)| (a.as_str(), b.as_str())), &|s, sink| {
        rsm_html::encoding::encode_or_fail(enc, s, sink)
    });
    let scheme = url.scheme().to_string();
    let user_gesture = crate::page::transient_activation(cx);
    let req = if method == "post" && (scheme == "http" || scheme == "https") {
        let (body, ct) = match enctype.as_str() {
            "multipart/form-data" => {
                let mut b = [0u8; 12];
                cx.host().random_bytes(&mut b);
                let boundary = format!("----RsmFormBoundary{}", b.iter().map(|x| format!("{:02x}", x)).collect::<String>());
                let Some(body) = multipart(&entries, &boundary, enc) else {
                    cx.console(ConsoleLevel::Warn, "form submission blocked: the files are too large");
                    return Ok(());
                };
                (body, format!("multipart/form-data; boundary={boundary}"))
            }
            "text/plain" => {
                let text: String = pairs.iter().map(|(k, v)| format!("{k}={v}\r\n")).collect();
                (rsm_html::encoding::encode(enc, &text).into_owned().into(), "text/plain".into())
            }
            _ => (encoded.into_bytes().into(), "application/x-www-form-urlencoded".into()),
        };
        let (body, files) = body.body();
        crate::host::NavigationRequest {
            url: url.as_str().to_string(),
            method: "POST".into(),
            body: Some(body.to_vec()),
            files,
            content_type: Some(ct),
            target,
            user_gesture,
            replace: crate::page::replaces_entry(cx),
            form: true,
            source: Some(form),
        }
    } else {
        if scheme == "http" || scheme == "https" || scheme == "file" {
            // Con el `?` aunque no haya campos: la consulta queda vacia, no ausente.
            url.set_search(&format!("?{encoded}"));
        }
        crate::host::NavigationRequest {
            url: url.as_str().to_string(),
            method: "GET".into(),
            body: None,
            files: Vec::new(),
            content_type: None,
            target,
            user_gesture,
            replace: crate::page::replaces_entry(cx),
            form: true,
            source: Some(form),
        }
    };
    // CSP `form-action` (sin respaldo de `default-src`): negada, no se envia.
    let doc = crate::page::policy_url(cx);
    let mark = crate::csp::mark(cx);
    let allowed = crate::csp::check(cx, "form-action", url.as_str(), |p| p.allows(&["form-action"], &url, &doc));
    crate::csp::locate(cx, rt, mark);
    if !allowed {
        return Ok(());
    }
    // Una accion `javascript:` no envia nada.
    if scheme == "javascript" {
        return (crate::areas::areas().javascript_navigation)(cx, rt, url.as_str(), &req.target, None);
    }
    cx.host().form_submitted(form);
    if (req.target.is_empty() || req.target.eq_ignore_ascii_case("_self"))
        && let Ok(u) = rsm_url::Url::parse(&req.url)
        && !(crate::areas::areas().navigation_form)(cx, rt, u, form, (req.method == "POST").then_some(&pairs[..]))?
    {
        return Ok(());
    }
    cx.host().navigate(req);
    Ok(())
}

/// Si el `sandbox` deja a este documento sin formularios: el suyo o el de un marco en blanco que
/// lo contiene.
fn sandboxed(cx: &Cx) -> bool {
    let Some((p, n)) = crate::blank::up(cx) else { return cx.page.borrow().sandboxed_forms };
    let attr = crate::blank::frame_sandbox(&p, n);
    attr.is_some_and(|s| !s.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case("allow-forms"))) || sandboxed(&p)
}

fn reset_form(cx: &Cx, rt: &mut Runtime, form: NodeId) -> Res<()> {
    if !events::fire(cx, rt, Tgt::Node(form), "reset", true, true, true)? {
        return Ok(());
    }
    let controls = form_controls(cx, form);
    let mut s = cx.s.borrow_mut();
    let d = cx.doc();
    let reset = controls.clone();
    d.note_state_change();
    for c in controls {
        if let Some(x) = s.node_extra.get_mut(&c) {
            x.value = None;
            x.dirty_value = false;
            x.checked = None;
            x.dirty_checked = false;
            x.custom_validity.clear();
            x.picked = None;
        }
        if html_is(&d, c, "select") {
            for o in select_options(&d, c) {
                if let Some(x) = s.node_extra.get_mut(&o) {
                    x.selected = None;
                    x.dirty_selected = false;
                }
            }
        }
    }
    drop(d);
    drop(s);
    // Lo que se pinta vuelve tambien a sus valores de partida.
    for c in reset {
        state_changed(cx, rt, c);
    }
    Ok(())
}

// ---- activacion ----

/// `element.click()`.
pub(crate) fn click_method(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    if is_disabled(&cx.doc(), n) {
        return UNDEF;
    }
    // Evita la recursion de click() desde su propio oyente.
    let busy = cx.s.borrow().node_extra.get(&n).is_some_and(|x| x.flag & 2 != 0);
    if busy {
        return UNDEF;
    }
    cx.s.borrow_mut().node_extra.entry(n).or_default().flag |= 2;
    let r = synthetic_click(cx, rt, n, false);
    if let Some(x) = cx.s.borrow_mut().node_extra.get_mut(&n) {
        x.flag &= !2;
    }
    r?;
    UNDEF
}

/// Despacha `click` con la activacion del estandar (casillas que cambian antes
/// del despacho y se restauran si se cancela). Devuelve si no se cancelo.
pub(crate) fn synthetic_click(cx: &Cx, rt: &mut Runtime, n: NodeId, trusted: bool) -> Res<bool> {
    let w = cx.wrap(rt, n)?;
    let (ev, d) = events::new_event(cx, rt, "PointerEvent", "click", true, true)?;
    events::with_event(cx, d, |e| {
        e.trusted = trusted;
        e.composed = true;
        e.set_num("detail", if trusted { 1.0 } else { 0.0 });
        e.set_str("pointerType", Some("".into()));
        e.set_num("pointerId", -1.0);
    });
    let g = rt.global_object();
    cx.slot_set(rt, ev, "view", g)?;
    dispatch_click(cx, rt, n, w, ev, d)
}

/// Despacho de un `click` ya creado (sintetico o del integrador) con su activacion.
pub(crate) fn dispatch_click(cx: &Cx, rt: &mut Runtime, n: NodeId, w: Value, ev: Value, d: u64) -> Res<bool> {
    // Elemento con comportamiento de activacion: el objetivo o el antepasado mas cercano.
    let activation = {
        let doc = cx.doc();
        std::iter::once(n).chain(doc.ancestors(n)).find(|&a| has_activation(&doc, a))
    };
    let pre = match activation {
        Some(a) => legacy_pre_activation(cx, rt, a)?,
        None => None,
    };
    let ok = events::dispatch(cx, rt, Tgt::Node(n), w, ev, d)?;
    if let Some(a) = activation {
        if ok {
            activate(cx, rt, a, n)?;
        } else if let Some(prev) = pre {
            restore_pre_activation(cx, rt, a, prev)?;
        }
    }
    Ok(ok)
}

fn has_activation(d: &Document, n: NodeId) -> bool {
    match tag(d, n).as_deref().unwrap_or_default() {
        // Un enlace en una zona editable no se sigue: ahi se escribe.
        "a" | "area" => has_attr(d, n, "href") && !crate::elements::is_editable(d, n),
        "button" | "label" | "summary" => true,
        "input" => !matches!(
            input_type(d, n).as_str(),
            "hidden"
                | "text"
                | "search"
                | "tel"
                | "url"
                | "email"
                | "password"
                | "number"
                | "range"
                | "color"
                | "date"
                | "month"
                | "week"
                | "time"
                | "datetime-local"
        ),
        _ => false,
    }
}

/// Estado anterior: (checked, indeterminate, radio antes marcado del grupo).
type PreState = (bool, bool, Option<NodeId>);
fn legacy_pre_activation(cx: &Cx, rt: &mut Runtime, n: NodeId) -> Res<Option<PreState>> {
    let (t, is_input) = {
        let d = cx.doc();
        (input_type(&d, n), html_is(&d, n, "input"))
    };
    if !is_input || is_disabled(&cx.doc(), n) {
        return Ok(None);
    }
    let old = checked(cx, &cx.doc(), n);
    let ind = cx.s.borrow().node_extra.get(&n).is_some_and(|x| x.indeterminate);
    match t.as_str() {
        "checkbox" => {
            cx.s.borrow_mut().node_extra.entry(n).or_default().indeterminate = false;
            set_checked(cx, rt, n, !old)?;
            Ok(Some((old, ind, None)))
        }
        "radio" => {
            let prev = {
                let d = cx.doc();
                radio_group(cx, &d, n).into_iter().find(|&g| checked(cx, &d, g))
            };
            set_checked(cx, rt, n, true)?;
            Ok(Some((old, ind, prev)))
        }
        _ => Ok(None),
    }
}
fn restore_pre_activation(cx: &Cx, rt: &mut Runtime, n: NodeId, prev: PreState) -> Res<()> {
    let (old, ind, radio_prev) = prev;
    let t = input_type(&cx.doc(), n);
    if t == "checkbox" {
        cx.s.borrow_mut().node_extra.entry(n).or_default().indeterminate = ind;
        set_checked(cx, rt, n, old)?;
    } else if t == "radio" {
        match radio_prev {
            Some(p) if p != n => set_checked(cx, rt, p, true)?,
            _ => set_checked(cx, rt, n, old)?,
        }
    }
    Ok(())
}

fn activate(cx: &Cx, rt: &mut Runtime, a: NodeId, target: NodeId) -> Res<()> {
    let name = local(&cx.doc(), a);
    match name.as_str() {
        "a" | "area" => {
            let href = get_attr(&cx.doc(), a, "href").unwrap_or_default();
            if let Some(u) = crate::page::resolve(cx, &href) {
                let tgt = get_attr(&cx.doc(), a, "target").unwrap_or_default();
                crate::window_api::navigate_from(cx, rt, u, false, &tgt, Some(a))?;
            }
        }
        "button" => {
            if is_disabled(&cx.doc(), a) {
                return Ok(());
            }
            let t = get_attr(&cx.doc(), a, "type").unwrap_or_default().to_ascii_lowercase();
            let form = form_owner(cx, &cx.doc(), a);
            // Sin formulario que enviar o restablecer, abre o cierra su popover.
            if (t == "button" || form.is_none()) && crate::popover::invoke(cx, rt, a)? {
                return Ok(());
            }
            match (t.as_str(), form) {
                ("reset", Some(f)) => reset_form(cx, rt, f)?,
                ("button", _) => {}
                (_, Some(f)) => submit_form(cx, rt, f, Some(a), false)?,
                _ => {}
            }
        }
        "input" => {
            if is_disabled(&cx.doc(), a) {
                return Ok(());
            }
            let t = input_type(&cx.doc(), a);
            let form = form_owner(cx, &cx.doc(), a);
            match t.as_str() {
                "checkbox" | "radio" => {
                    if cx.doc().is_connected(a) {
                        events::fire(cx, rt, Tgt::Node(a), "input", true, false, true)?;
                        events::fire(cx, rt, Tgt::Node(a), "change", true, false, true)?;
                    }
                }
                "submit" | "image" => {
                    if let Some(f) = form {
                        submit_form(cx, rt, f, Some(a), false)?;
                    }
                }
                "reset" => {
                    if let Some(f) = form {
                        reset_form(cx, rt, f)?;
                    }
                }
                "file" => (crate::areas::areas().files_choose)(cx, rt, a)?,
                "button" => {
                    crate::popover::invoke(cx, rt, a)?;
                }
                _ => {}
            }
        }
        "label" => {
            let ctrl = label_control(&cx.doc(), a);
            if let Some(c) = ctrl
                && c != target
                && !domcore::is_inclusive_ancestor(&cx.doc(), c, target)
            {
                if !is_disabled(&cx.doc(), c) {
                    synthetic_click(cx, rt, c, false)?;
                }
                crate::focus::focus_node(cx, rt, c)?;
            }
        }
        "summary" => {
            let details = domcore::parent(&cx.doc(), a).filter(|&p| html_is(&cx.doc(), p, "details"));
            if let Some(dt) = details
                && cx.doc().children(dt).find(|&c| html_is(&cx.doc(), c, "summary")) == Some(a)
            {
                toggle_details(cx, rt, dt)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Abre un `<details>` cerrado y cierra uno abierto, como al pulsar su `<summary>`.
pub fn toggle_details(cx: &Cx, rt: &mut Runtime, details: NodeId) -> Res<()> {
    if has_attr(&cx.doc(), details, "open") {
        domcore::remove_attribute(cx, rt, details, None, "open").map(drop)
    } else {
        domcore::set_attribute(cx, rt, details, None, None, "open", "")
    }
}

// ---- dialog ----

pub(crate) fn close_dialog(cx: &Cx, rt: &mut Runtime, dl: NodeId, rv: Option<String>) -> Res<()> {
    if !has_attr(&cx.doc(), dl, "open") {
        return Ok(());
    }
    domcore::remove_attribute(cx, rt, dl, None, "open")?;
    {
        let mut s = cx.s.borrow_mut();
        let x = s.node_extra.entry(dl).or_default();
        x.dialog_modal = false;
        if let Some(v) = rv {
            x.return_value = Some(v);
        }
    }
    state_changed(cx, rt, dl);
    crate::eventloop::queue_fire(cx, rt, Tgt::Node(dl), "close", false, false)?;
    Ok(())
}

pub(crate) fn dialog_details_extras(name: &str, c: Cls) -> Cls {
    if name == "HTMLDetailsElement" {
        return c;
    }
    c.accessor(
        "returnValue",
        |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            let v = cx.s.borrow().node_extra.get(&n).and_then(|x| x.return_value.clone()).unwrap_or_default();
            sv(rt, &v)
        },
        |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            let v = arg_str(cx, rt, call, 0)?;
            cx.s.borrow_mut().node_extra.entry(n).or_default().return_value = Some(v);
            UNDEF
        },
    )
    .method("show", 0, |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        if has_attr(&cx.doc(), n, "open") {
            if cx.s.borrow().node_extra.get(&n).is_some_and(|x| x.dialog_modal) {
                return Err(dom_err(cx, rt, "InvalidStateError", "The dialog is already open as a modal dialog."));
            }
            return UNDEF;
        }
        domcore::set_attribute(cx, rt, n, None, None, "open", "")?;
        UNDEF
    })
    .method("showModal", 0, |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        if has_attr(&cx.doc(), n, "open") {
            if cx.s.borrow().node_extra.get(&n).is_some_and(|x| x.dialog_modal) {
                return UNDEF;
            }
            return Err(dom_err(cx, rt, "InvalidStateError", "The dialog is already open as a non-modal dialog."));
        }
        if !cx.doc().is_connected(n) {
            return Err(dom_err(cx, rt, "InvalidStateError", "The element is not in a Document."));
        }
        domcore::set_attribute(cx, rt, n, None, None, "open", "")?;
        let mut s = cx.s.borrow_mut();
        s.enter_layer(n);
        s.node_extra.entry(n).or_default().dialog_modal = true;
        drop(s);
        state_changed(cx, rt, n);
        let target = {
            let d = cx.doc();
            d.descendants(n).find(|&x| has_attr(&d, x, "autofocus")).or_else(|| d.descendants(n).find(|&x| crate::elements::default_focusable(&d, x)))
        };
        crate::focus::focus_node(cx, rt, target.unwrap_or(n))?;
        UNDEF
    })
    .method("close", 0, |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let rv = opt_str(cx, rt, call.arg(0))?;
        close_dialog(cx, rt, n, rv)?;
        UNDEF
    })
    .method("requestClose", 0, |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        if !has_attr(&cx.doc(), n, "open") {
            return UNDEF;
        }
        let rv = opt_str(cx, rt, call.arg(0))?;
        if events::fire(cx, rt, Tgt::Node(n), "cancel", false, true, false)? {
            close_dialog(cx, rt, n, rv)?;
        }
        UNDEF
    })
}

// ---- img ----

/// Un `<img>`, o un `<image>` de SVG, declara alguna imagen.
pub(crate) fn image_source(d: &rsm_dom::Document, n: NodeId) -> bool {
    if let Some(e) = d.element(n).filter(|e| e.namespace == rsm_dom::Namespace::Svg) {
        return e.attributes.iter().any(|a| a.name == *"href" && !a.value.is_empty());
    }
    get_attr(d, n, "src").is_some_and(|s| !s.is_empty()) || has_attr(d, n, "srcset")
}

pub(crate) fn image_extras(c: Cls) -> Cls {
    let size = |which: u8| {
        move |cx: &Cx, rt: &mut Runtime, call: &CallInfo| {
            let n = this_element(cx, rt, call)?;
            let rect = cx.with_host(|h, d| h.client_rects(d, n)).first().copied();
            let attr = if which == 0 { "width" } else { "height" };
            let v = match rect {
                Some(r) if cx.doc().is_connected(n) => {
                    if which == 0 {
                        r.width
                    } else {
                        r.height
                    }
                }
                _ => match get_attr(&cx.doc(), n, attr).and_then(|s| parse_int(&s)).filter(|v| *v >= 0) {
                    Some(v) => v as f64,
                    None => cx.with_host(|h, d| h.image_state(d, n)).natural.map_or(0.0, |s| if which == 0 { s.0 as f64 } else { s.1 as f64 }),
                },
            };
            num(v.floor())
        }
    };
    let natural = |which: u8| {
        move |cx: &Cx, rt: &mut Runtime, call: &CallInfo| {
            let n = this_element(cx, rt, call)?;
            let s = cx.with_host(|h, d| h.image_state(d, n)).natural;
            num(s.map_or(0.0, |s| if which == 0 { s.0 as f64 } else { s.1 as f64 }))
        }
    };
    c.accessor("width", size(0), |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let v = to_u32(cx, rt, call.arg(0))?;
        domcore::set_attribute(cx, rt, n, None, None, "width", &v.to_string())?;
        UNDEF
    })
    .accessor("height", size(1), |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let v = to_u32(cx, rt, call.arg(0))?;
        domcore::set_attribute(cx, rt, n, None, None, "height", &v.to_string())?;
        UNDEF
    })
    .getter("naturalWidth", natural(0))
    .getter("naturalHeight", natural(1))
    .getter("complete", |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        boolean(!image_source(&cx.doc(), n) || cx.with_host(|h, d| h.image_state(d, n)).complete)
    })
    .getter("currentSrc", |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        sv(rt, &cx.with_host(|h, d| h.image_state(d, n)).current_src)
    })
    .getter("x", |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        num(cx.with_host(|h, d| h.client_rects(d, n)).first().map_or(0.0, |r| r.x))
    })
    .getter("y", |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        num(cx.with_host(|h, d| h.client_rects(d, n)).first().map_or(0.0, |r| r.y))
    })
    .method("decode", 0, crate::eventloop::image_decode)
}

// ---- controles ----

fn this_control(cx: &Cx, rt: &mut Runtime, call: &CallInfo, names: &[&str]) -> Res<NodeId> {
    let n = this_element(cx, rt, call)?;
    if !names.contains(&local(&cx.doc(), n).as_str()) {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    Ok(n)
}

fn validity_obj(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let v = cx.slot_get(rt, call.this, "validity")?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("ValidityState");
    let o = cx.new_obj(rt, c, ObjData::Validity(n))?;
    cx.slot_set(rt, o, "el", call.this)?;
    cx.slot_set(rt, call.this, "validity", o)?;
    Ok(o)
}

fn constraint_mixin(c: Cls) -> Cls {
    c.getter("willValidate", |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        boolean(will_validate(&cx.doc(), n))
    })
    .getter("validity", validity_obj)
    .getter("validationMessage", |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        if !will_validate(&cx.doc(), n) {
            return sv(rt, "");
        }
        let m = validation_message(cx, rt, n)?;
        sv(rt, &m)
    })
    .method("checkValidity", 0, |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        boolean(check_control(cx, rt, n)?)
    })
    .method("reportValidity", 0, |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let ok = check_control(cx, rt, n)?;
        if !ok {
            crate::focus::focus_node(cx, rt, n)?;
        }
        boolean(ok)
    })
    .method("setCustomValidity", 1, |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        need(cx, rt, call, 1, "setCustomValidity")?;
        let m = arg_str(cx, rt, call, 0)?;
        cx.s.borrow_mut().node_extra.entry(n).or_default().custom_validity = m;
        state_changed(cx, rt, n);
        UNDEF
    })
    .getter("form", |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let f = form_owner(cx, &cx.doc(), n);
        cx.wrap_opt(rt, f)
    })
    .getter("labels", |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let v = cx.slot_get(rt, call.this, "labels")?;
        if v.is_object() {
            return Ok(v);
        }
        let l = crate::collections::live_list(cx, rt, n, crate::collections::CollKind::Labels)?;
        cx.slot_set(rt, call.this, "labels", l)?;
        Ok(l)
    })
}

fn set_value(cx: &Cx, rt: &mut Runtime, n: NodeId, v: &str) -> Res<()> {
    let (name, t) = {
        let d = cx.doc();
        (local(&d, n), input_type(&d, n))
    };
    match name.as_str() {
        "input" => match value_mode(&t) {
            Mode::Value => {
                let multiple = has_attr(&cx.doc(), n, "multiple");
                let s = sanitize(&t, v, multiple);
                let len = crate::domcore::utf16_len(&s);
                let mut st = cx.s.borrow_mut();
                let x = st.node_extra.entry(n).or_default();
                x.value = Some(s);
                x.dirty_value = true;
                x.sel_start = len;
                x.sel_end = len;
            }
            Mode::Default | Mode::DefaultOn => domcore::set_attribute(cx, rt, n, None, None, "value", v)?,
            Mode::Filename => {
                if !v.is_empty() {
                    return Err(dom_err(
                        cx,
                        rt,
                        "InvalidStateError",
                        "This input element accepts a filename, which may only be programmatically set to the empty string.",
                    ));
                }
                if let Some(x) = cx.s.borrow_mut().node_extra.get_mut(&n) {
                    x.picked = None;
                }
            }
        },
        "textarea" => {
            let s = v.replace("\r\n", "\n").replace('\r', "\n");
            let len = crate::domcore::utf16_len(&s);
            let mut st = cx.s.borrow_mut();
            let x = st.node_extra.entry(n).or_default();
            x.value = Some(s);
            x.dirty_value = true;
            x.sel_start = len;
            x.sel_end = len;
        }
        "select" => {
            let opts = select_options(&cx.doc(), n);
            let target = {
                let d = cx.doc();
                opts.iter().copied().find(|&o| option_value(&d, o) == v)
            };
            {
                let mut st = cx.s.borrow_mut();
                for &o in &opts {
                    st.node_extra.entry(o).or_default().selected = Some(false);
                }
            }
            if let Some(o) = target {
                select_option(cx, rt, o, true);
            }
        }
        "output" => domcore::string_replace_all(cx, rt, n, v)?,
        _ => {}
    }
    state_changed(cx, rt, n);
    Ok(())
}

pub use crate::host::ControlState;

/// El integrador cambia el valor por una accion del usuario (ya validada).
/// Estado de un control tal como lo ven los scripts, para que el integrador lo pinte.
#[doc(hidden)] // interno de rsm-webapi
pub fn control_state(cx: &Cx, n: NodeId) -> Option<crate::ControlState> {
    let d = cx.doc();
    let name = local(&d, n);
    if !d.element(n).is_some_and(|e| e.namespace == rsm_dom::Namespace::Html) || !matches!(name.as_str(), "input" | "textarea" | "select") {
        return None;
    }
    let s = cx.s.borrow();
    let selected = if name == "select" { selected_options(&d, &s, n) } else { Vec::new() };
    let value = shown_value_in(&d, &s, n);
    drop(s);
    let selection =
        cx.s.borrow_mut().node_extra.get_mut(&n).and_then(|x| std::mem::take(&mut x.sel_script).then_some((x.sel_start, x.sel_end, x.sel_backward)));
    let s = cx.s.borrow();
    let flags = script_flags(&d, &s, n);
    Some(crate::ControlState { value, checked: name == "input" && checked_in(&d, &s, n), selected, selection, flags })
}

/// Los estados de `n` que solo se saben aqui (ver [`ControlState::flags`]).
fn script_flags(d: &Document, s: &State, n: NodeId) -> u32 {
    let Some(x) = s.node_extra.get(&n) else { return 0 };
    let mut f = 0;
    if x.indeterminate && html_is(d, n, "input") && input_type(d, n) == "checkbox" {
        f |= StateFlags::INDETERMINATE.0;
    }
    if !x.custom_validity.is_empty() && will_validate(d, n) {
        f |= StateFlags::INVALID.0;
    }
    f
}

/// Pasa al integrador el estado de los controles escritos desde la ultima consulta. Sin
/// prestamos ajenos a medias: si los hay, queda para la siguiente.
pub(crate) fn sync_controls(cx: &Cx) {
    if cx.s.try_borrow_mut().is_err() {
        return;
    }
    let pending = std::mem::take(&mut *cx.unsynced.borrow_mut());
    for n in pending {
        let state = {
            let d = cx.doc();
            let Some(e) = d.element(n).filter(|e| e.namespace == rsm_dom::Namespace::Html) else { continue };
            let s = cx.s.borrow();
            match &*e.name.as_str() {
                name @ ("input" | "textarea" | "select" | "button") => ControlState {
                    value: if name == "button" { String::new() } else { shown_value_in(&d, &s, n) },
                    checked: name == "input" && checked_in(&d, &s, n),
                    selected: if name == "select" { selected_options(&d, &s, n) } else { Vec::new() },
                    // El cursor lo lleva la cola de cambios al acabar el script.
                    selection: None,
                    flags: script_flags(&d, &s, n),
                },
                _ => continue,
            }
        };
        let d = cx.doc();
        cx.host.borrow_mut().control_synced(&d, n, &state);
    }
}

/// El usuario movio el cursor o la seleccion de un campo de texto: lo ven `selectionStart` y
/// compania, con sus eventos.
#[doc(hidden)] // interno de rsm-webapi
pub fn set_selection_from_user(cx: &Cx, rt: &mut Runtime, n: NodeId, start: u32, end: u32, backward: bool) -> Res<()> {
    {
        let mut s = cx.s.borrow_mut();
        let x = s.node_extra.entry(n).or_default();
        let same = x.sel_set && (x.sel_start, x.sel_end, x.sel_backward) == (start, end, backward);
        (x.sel_start, x.sel_end, x.sel_backward, x.sel_set, x.sel_script) = (start, end, backward, true, false);
        if same {
            return Ok(());
        }
    }
    crate::eventloop::queue_fire(cx, rt, Tgt::Node(n), "selectionchange", true, false)?;
    if start != end {
        crate::eventloop::queue_fire(cx, rt, Tgt::Node(n), "select", true, false)?;
    }
    Ok(())
}

/// El navegador devuelve a un control lo que se dejo en el (vuelta atras o sesion restaurada):
/// el valor, la marca o las `<option>` elegidas. Como en Chrome, sin eventos.
#[doc(hidden)] // interno de rsm-webapi
pub fn restore_state(cx: &Cx, rt: &mut Runtime, n: NodeId, value: Option<&str>, checked: Option<bool>, selected: Option<&[NodeId]>) -> Res<()> {
    if let Some(v) = value {
        set_value(cx, rt, n, v)?;
    }
    if let Some(on) = checked {
        set_checked(cx, rt, n, on)?;
    }
    if let Some(picked) = selected {
        let options = select_options(&cx.doc(), n);
        {
            let mut s = cx.s.borrow_mut();
            for o in options {
                s.node_extra.entry(o).or_default().selected = Some(picked.contains(&o));
            }
        }
        state_changed(cx, rt, n);
    }
    Ok(())
}

#[doc(hidden)] // interno de rsm-webapi
pub fn set_value_from_user(cx: &Cx, rt: &mut Runtime, n: NodeId, v: &str) -> Res<()> {
    set_value(cx, rt, n, v)
}

fn selection_mixin(c: Cls) -> Cls {
    fn applies(d: &Document, n: NodeId) -> bool {
        html_is(d, n, "textarea") || (html_is(d, n, "input") && matches!(input_type(d, n).as_str(), "text" | "search" | "url" | "tel" | "password"))
    }
    fn get_sel(cx: &Cx, rt: &mut Runtime, call: &CallInfo, which: u8) -> HostResult {
        let n = this_element(cx, rt, call)?;
        if !applies(&cx.doc(), n) {
            return Ok(Value::NULL);
        }
        let len = crate::domcore::utf16_len(&control_value(cx, &cx.doc(), n));
        let s = cx.s.borrow();
        let x = s.node_extra.get(&n);
        let (a, b, back) = x.map_or((len, len, false), |x| {
            if x.dirty_value || x.sel_set || x.sel_start != 0 || x.sel_end != 0 {
                (x.sel_start.min(len), x.sel_end.min(len), x.sel_backward)
            } else {
                (len, len, false)
            }
        });
        drop(s);
        match which {
            0 => num(a as f64),
            1 => num(b as f64),
            _ => sv(rt, if back { "backward" } else { "forward" }),
        }
    }
    fn set_range(cx: &Cx, rt: &mut Runtime, n: NodeId, a: u32, b: u32, dir: Option<&str>) -> Res<()> {
        let len = crate::domcore::utf16_len(&control_value(cx, &cx.doc(), n));
        let b = b.min(len);
        let a = a.min(b);
        {
            let mut s = cx.s.borrow_mut();
            let x = s.node_extra.entry(n).or_default();
            x.sel_start = a;
            x.sel_end = b;
            x.sel_backward = dir == Some("backward");
            (x.sel_set, x.sel_script) = (true, true);
        }
        state_changed(cx, rt, n);
        crate::eventloop::queue_fire(cx, rt, Tgt::Node(n), "selectionchange", true, false)?;
        crate::eventloop::queue_fire(cx, rt, Tgt::Node(n), "select", true, false)?;
        Ok(())
    }
    c.accessor(
        "selectionStart",
        |cx, rt, call| get_sel(cx, rt, call, 0),
        |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            if !applies(&cx.doc(), n) {
                return Err(dom_err(cx, rt, "InvalidStateError", "The input element's type does not support selection."));
            }
            let a = to_u32(cx, rt, call.arg(0))?;
            let b = cx.s.borrow().node_extra.get(&n).map_or(0, |x| x.sel_end).max(a);
            set_range(cx, rt, n, a, b, None)?;
            UNDEF
        },
    )
    .accessor(
        "selectionEnd",
        |cx, rt, call| get_sel(cx, rt, call, 1),
        |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            if !applies(&cx.doc(), n) {
                return Err(dom_err(cx, rt, "InvalidStateError", "The input element's type does not support selection."));
            }
            let b = to_u32(cx, rt, call.arg(0))?;
            let a = cx.s.borrow().node_extra.get(&n).map_or(0, |x| x.sel_start).min(b);
            set_range(cx, rt, n, a, b, None)?;
            UNDEF
        },
    )
    .accessor(
        "selectionDirection",
        |cx, rt, call| get_sel(cx, rt, call, 2),
        |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            let dir = arg_str(cx, rt, call, 0)?;
            if applies(&cx.doc(), n) {
                cx.s.borrow_mut().node_extra.entry(n).or_default().sel_backward = dir == "backward";
            }
            UNDEF
        },
    )
    .method("select", 0, |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        if applies(&cx.doc(), n) {
            // Como Chrome, `select()` da el foco al control (`execCommand('copy')` copia de ahi).
            crate::focus::focus_node(cx, rt, n)?;
            let len = crate::domcore::utf16_len(&control_value(cx, &cx.doc(), n));
            set_range(cx, rt, n, 0, len, None)?;
        }
        UNDEF
    })
    .method("setSelectionRange", 2, |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        if !applies(&cx.doc(), n) {
            return Err(dom_err(cx, rt, "InvalidStateError", "The input element's type does not support selection."));
        }
        let a = to_u32(cx, rt, call.arg(0))?;
        let b = to_u32(cx, rt, call.arg(1))?;
        let dir = opt_str(cx, rt, call.arg(2))?;
        set_range(cx, rt, n, a, b, dir.as_deref())?;
        UNDEF
    })
    .method("setRangeText", 1, |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        if !applies(&cx.doc(), n) {
            return Err(dom_err(cx, rt, "InvalidStateError", "The input element's type does not support selection."));
        }
        let text = arg_str(cx, rt, call, 0)?;
        let v = control_value(cx, &cx.doc(), n);
        let units: Vec<u16> = v.encode_utf16().collect();
        let (mut a, mut b) = cx.s.borrow().node_extra.get(&n).map_or((0, 0), |x| (x.sel_start, x.sel_end));
        if call.args.len() >= 3 {
            a = to_u32(cx, rt, call.arg(1))?;
            b = to_u32(cx, rt, call.arg(2))?;
            if a > b {
                return Err(dom_err(cx, rt, "IndexSizeError", "The start offset is larger than the end offset."));
            }
        }
        let len = units.len() as u32;
        let (a, b) = (a.min(len), b.min(len));
        let mut out: Vec<u16> = units[..a as usize].to_vec();
        out.extend(text.encode_utf16());
        out.extend_from_slice(&units[b as usize..]);
        let new = String::from_utf16_lossy(&out);
        set_value(cx, rt, n, &new)?;
        let end = a + crate::domcore::utf16_len(&text);
        let mode = opt_str(cx, rt, call.arg(3))?.unwrap_or_else(|| "preserve".into());
        let (s2, e2) = match mode.as_str() {
            "select" => (a, end),
            "start" => (a, a),
            "end" => (end, end),
            _ => (a, end),
        };
        let mut st = cx.s.borrow_mut();
        let x = st.node_extra.entry(n).or_default();
        x.sel_start = s2;
        x.sel_end = e2;
        (x.sel_set, x.sel_script) = (true, true);
        drop(st);
        state_changed(cx, rt, n);
        UNDEF
    })
}

fn value_as_number(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_control(cx, rt, call, &["input"])?;
    let t = input_type(&cx.doc(), n);
    let v = control_value(cx, &cx.doc(), n);
    num(numeric_value(&t, &v).unwrap_or(f64::NAN))
}
fn format_number(t: &str, x: f64) -> Option<String> {
    if !x.is_finite() {
        return None;
    }
    match t {
        "number" | "range" => Some(crate::window_api::fmt_num(x)),
        "date" | "datetime-local" | "time" | "month" | "week" => {
            let ms = x.floor() as i64;
            if t == "month" {
                let m = x.floor() as i64;
                let y = 1970 + m.div_euclid(12);
                return Some(format!("{:04}-{:02}", y, m.rem_euclid(12) + 1));
            }
            let days = ms.div_euclid(86_400_000);
            let rem = ms.rem_euclid(86_400_000);
            let (y, mo, d) = civil_from_days(days);
            let time = format!("{:02}:{:02}", rem / 3_600_000, (rem / 60_000) % 60);
            let secs = (rem / 1000) % 60;
            let ms_part = rem % 1000;
            let time = if ms_part != 0 {
                format!("{time}:{secs:02}.{ms_part:03}")
            } else if secs != 0 {
                format!("{time}:{secs:02}")
            } else {
                time
            };
            match t {
                "date" => Some(format!("{y:04}-{mo:02}-{d:02}")),
                "time" => Some(time),
                "week" => {
                    let wd = (days + 3).rem_euclid(7);
                    let thursday = days - wd + 3;
                    let (ty, _, _) = civil_from_days(thursday);
                    let jan1 = days_from_civil(ty, 1, 1);
                    let w = (thursday - jan1) / 7 + 1;
                    Some(format!("{ty:04}-W{w:02}"))
                }
                _ => Some(format!("{y:04}-{mo:02}-{d:02}T{time}")),
            }
        }
        _ => None,
    }
}
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}
fn step(cx: &Cx, rt: &mut Runtime, call: &CallInfo, dir: f64) -> HostResult {
    let n = this_control(cx, rt, call, &["input"])?;
    let t = input_type(&cx.doc(), n);
    let Some((def, scale)) = default_step(&t) else {
        return Err(dom_err(cx, rt, "InvalidStateError", "This form element is not steppable."));
    };
    let attr = get_attr(&cx.doc(), n, "step");
    if attr.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("any")) {
        return Err(dom_err(cx, rt, "InvalidStateError", "This form element does not have an allowed value step."));
    }
    let k = if call.arg(0).is_undefined() { 1 } else { to_i32(cx, rt, call.arg(0))? };
    let stepv = attr.and_then(|s| parse_float(&s)).filter(|s| *s > 0.0).unwrap_or(def) * scale;
    let v = control_value(cx, &cx.doc(), n);
    let cur = numeric_value(&t, &v).unwrap_or(0.0);
    let mut nv = cur + stepv * k as f64 * dir;
    let min = get_attr(&cx.doc(), n, "min").and_then(|m| numeric_value(&t, &m));
    let max = get_attr(&cx.doc(), n, "max").and_then(|m| numeric_value(&t, &m));
    if let Some(mi) = min {
        nv = nv.max(mi);
    }
    if let Some(ma) = max {
        nv = nv.min(ma);
    }
    if let Some(s) = format_number(&t, nv) {
        set_value(cx, rt, n, &s)?;
    }
    UNDEF
}

/// Miembros propios de cada clase de control.
pub(crate) fn form_extras(name: &str, c: Cls) -> Cls {
    match name {
        "HTMLInputElement" => {
            let c = constraint_mixin(selection_mixin(c));
            c.accessor(
                "type",
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["input"])?;
                    let t = input_type(&cx.doc(), n);
                    sv(rt, &t)
                },
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["input"])?;
                    let v = arg_str(cx, rt, call, 0)?;
                    domcore::set_attribute(cx, rt, n, None, None, "type", &v)?;
                    UNDEF
                },
            )
            .accessor(
                "value",
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["input"])?;
                    let v = control_value(cx, &cx.doc(), n);
                    sv(rt, &v)
                },
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["input"])?;
                    let v = if call.arg(0).is_null() { String::new() } else { arg_str(cx, rt, call, 0)? };
                    set_value(cx, rt, n, &v)?;
                    UNDEF
                },
            )
            .accessor(
                "checked",
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["input"])?;
                    boolean(checked(cx, &cx.doc(), n))
                },
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["input"])?;
                    let v = to_bool(rt, call.arg(0));
                    set_checked(cx, rt, n, v)?;
                    UNDEF
                },
            )
            .accessor(
                "indeterminate",
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["input"])?;
                    boolean(cx.s.borrow().node_extra.get(&n).is_some_and(|x| x.indeterminate))
                },
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["input"])?;
                    let v = to_bool(rt, call.arg(0));
                    cx.s.borrow_mut().node_extra.entry(n).or_default().indeterminate = v;
                    state_changed(cx, rt, n);
                    UNDEF
                },
            )
            .accessor("valueAsNumber", value_as_number, |cx, rt, call| {
                let n = this_control(cx, rt, call, &["input"])?;
                let x = to_num(cx, rt, call.arg(0))?;
                let t = input_type(&cx.doc(), n);
                if default_step(&t).is_none() {
                    return Err(dom_err(cx, rt, "InvalidStateError", "This input element does not support Number values."));
                }
                if x.is_infinite() {
                    return Err(cx.type_error(rt, "The value provided is infinite."));
                }
                let s = format_number(&t, x).unwrap_or_default();
                set_value(cx, rt, n, &s)?;
                UNDEF
            })
            .accessor(
                "valueAsDate",
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["input"])?;
                    let t = input_type(&cx.doc(), n);
                    if !matches!(t.as_str(), "date" | "time" | "month" | "week") {
                        return Ok(Value::NULL);
                    }
                    let v = control_value(cx, &cx.doc(), n);
                    let ms = if t == "month" {
                        v.split_once('-').and_then(|(y, m)| Some(days_from_civil(y.parse().ok()?, m.parse().ok()?, 1) as f64 * 86_400_000.0))
                    } else {
                        numeric_value(&t, &v)
                    };
                    match ms {
                        Some(ms) => {
                            let f = cx.misc(rt, "makeDate");
                            call_raw(cx, rt, f, &[Value::number(ms)])
                        }
                        None => Ok(Value::NULL),
                    }
                },
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["input"])?;
                    let t = input_type(&cx.doc(), n);
                    if !matches!(t.as_str(), "date" | "time" | "month" | "week") {
                        return Err(dom_err(cx, rt, "InvalidStateError", "This input element does not support Date values."));
                    }
                    if call.arg(0).is_null() {
                        set_value(cx, rt, n, "")?;
                        return UNDEF;
                    }
                    let f = cx.misc(rt, "dateValue");
                    let ms = call_raw(cx, rt, f, &[call.arg(0)])?;
                    let Some(ms) = ms.as_number() else { return Err(cx.type_error(rt, "The provided value is not a Date.")) };
                    let s = if t == "month" {
                        let days = (ms / 86_400_000.0).floor() as i64;
                        let (y, m, _) = civil_from_days(days);
                        format!("{y:04}-{m:02}")
                    } else {
                        format_number(&t, ms).unwrap_or_default()
                    };
                    set_value(cx, rt, n, &s)?;
                    UNDEF
                },
            )
            .method("stepUp", 0, |cx, rt, call| step(cx, rt, call, 1.0))
            .method("stepDown", 0, |cx, rt, call| step(cx, rt, call, -1.0))
            .getter("list", |cx, rt, call| {
                let n = this_control(cx, rt, call, &["input"])?;
                let r = {
                    let d = cx.doc();
                    get_attr(&d, n, "list").and_then(|id| {
                        let root = domcore::root_of(&d, n);
                        d.descendants(root).find(|&x| d.element(x).is_some_and(|e| e.attr("id") == Some(id.as_str()))).filter(|&x| html_is(&d, x, "datalist"))
                    })
                };
                cx.wrap_opt(rt, r)
            })
            .accessor(
                "formAction",
                |cx, rt, call| {
                    let n = this_element(cx, rt, call)?;
                    form_action(cx, rt, n)
                },
                |cx, rt, call| {
                    let n = this_element(cx, rt, call)?;
                    let v = arg_str(cx, rt, call, 0)?;
                    domcore::set_attribute(cx, rt, n, None, None, "formaction", &v)?;
                    UNDEF
                },
            )
        }
        "HTMLButtonElement" => constraint_mixin(c).accessor(
            "formAction",
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                form_action(cx, rt, n)
            },
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                domcore::set_attribute(cx, rt, n, None, None, "formaction", &v)?;
                UNDEF
            },
        ),
        "HTMLTextAreaElement" => constraint_mixin(selection_mixin(c))
            .getter("type", |_, rt, _| sv(rt, "textarea"))
            .accessor(
                "value",
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["textarea"])?;
                    let v = control_value(cx, &cx.doc(), n);
                    sv(rt, &v)
                },
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["textarea"])?;
                    let v = if call.arg(0).is_null() { String::new() } else { arg_str(cx, rt, call, 0)? };
                    set_value(cx, rt, n, &v)?;
                    UNDEF
                },
            )
            .accessor(
                "defaultValue",
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["textarea"])?;
                    let v = textarea_default(&cx.doc(), n);
                    sv(rt, &v)
                },
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["textarea"])?;
                    let v = arg_str(cx, rt, call, 0)?;
                    domcore::string_replace_all(cx, rt, n, &v)?;
                    UNDEF
                },
            )
            .getter("textLength", |cx, rt, call| {
                let n = this_control(cx, rt, call, &["textarea"])?;
                num(crate::domcore::utf16_len(&control_value(cx, &cx.doc(), n)) as f64)
            }),
        "HTMLSelectElement" => constraint_mixin(c)
            .getter("type", |cx, rt, call| {
                let n = this_control(cx, rt, call, &["select"])?;
                sv(rt, if has_attr(&cx.doc(), n, "multiple") { "select-multiple" } else { "select-one" })
            })
            .getter("options", |cx, rt, call| {
                let n = this_control(cx, rt, call, &["select"])?;
                crate::collections::cached_collection(cx, rt, n, "options", crate::collections::CollKind::Options)
            })
            .getter("selectedOptions", |cx, rt, call| {
                let n = this_control(cx, rt, call, &["select"])?;
                crate::collections::cached_collection(cx, rt, n, "selectedOptions", crate::collections::CollKind::SelectedOptions)
            })
            .accessor(
                "length",
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["select"])?;
                    let c = option_list(cx, rt, n)?;
                    num(crate::collections::len_of(cx, rt, c) as f64)
                },
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["select"])?;
                    set_length(cx, rt, n, call.arg(0))
                },
            )
            .accessor(
                "selectedIndex",
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["select"])?;
                    num(selected_index(cx, n) as f64)
                },
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["select"])?;
                    let i = to_i32(cx, rt, call.arg(0))?;
                    set_selected_index(cx, rt, n, i);
                    UNDEF
                },
            )
            .accessor(
                "value",
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["select"])?;
                    let v = control_value(cx, &cx.doc(), n);
                    sv(rt, &v)
                },
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["select"])?;
                    let v = arg_str(cx, rt, call, 0)?;
                    set_value(cx, rt, n, &v)?;
                    UNDEF
                },
            )
            .method("item", 1, |cx, rt, call| {
                let n = this_control(cx, rt, call, &["select"])?;
                let i = to_u32(cx, rt, call.arg(0))?;
                let o = select_options(&cx.doc(), n).get(i as usize).copied();
                cx.wrap_opt(rt, o)
            })
            .method("namedItem", 1, |cx, rt, call| {
                let n = this_control(cx, rt, call, &["select"])?;
                let name = arg_str(cx, rt, call, 0)?;
                let o = {
                    let d = cx.doc();
                    select_options(&d, n)
                        .into_iter()
                        .find(|&o| get_attr(&d, o, "id").as_deref() == Some(&*name) || get_attr(&d, o, "name").as_deref() == Some(&*name))
                };
                cx.wrap_opt(rt, o)
            })
            .method("add", 2, |cx, rt, call| {
                let n = this_control(cx, rt, call, &["select"])?;
                add_option(cx, rt, n, call)
            })
            .method("remove", 0, |cx, rt, call| {
                let n = this_control(cx, rt, call, &["select"])?;
                if call.args.is_empty() {
                    domcore::remove(cx, rt, n, false)?;
                    return UNDEF;
                }
                let i = to_i32(cx, rt, call.arg(0))?;
                remove_index(cx, rt, n, i)
            })
            .indexed(
                |cx, rt, d, i| {
                    let Some(n) = node_of_data(cx, rt, d) else { return Ok(None) };
                    let c = option_list(cx, rt, n)?;
                    crate::collections::item_of(cx, rt, c, i).map(|o| cx.wrap(rt, o)).transpose()
                },
                |cx, rt, d| node_of_data(cx, rt, d).and_then(|n| option_list(cx, rt, n).ok()).map_or(0, |c| crate::collections::len_of(cx, rt, c)),
            )
            .indexed_setter(|cx, rt, d, i, v| match node_of_data(cx, rt, d) {
                Some(n) => set_option_at(cx, rt, n, i, v),
                None => Ok(false),
            }),
        "HTMLOptionElement" => c
            .getter("form", |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let f = form_owner(cx, &cx.doc(), n);
                cx.wrap_opt(rt, f)
            })
            .accessor(
                "selected",
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["option"])?;
                    boolean(option_selected(cx, &cx.doc(), n))
                },
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["option"])?;
                    let v = to_bool(rt, call.arg(0));
                    select_option(cx, rt, n, v);
                    UNDEF
                },
            )
            .accessor(
                "value",
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["option"])?;
                    let v = option_value(&cx.doc(), n);
                    sv(rt, &v)
                },
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["option"])?;
                    let v = arg_str(cx, rt, call, 0)?;
                    domcore::set_attribute(cx, rt, n, None, None, "value", &v)?;
                    UNDEF
                },
            )
            .accessor(
                "label",
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["option"])?;
                    let v = get_attr(&cx.doc(), n, "label").unwrap_or_else(|| option_text(&cx.doc(), n));
                    sv(rt, &v)
                },
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["option"])?;
                    let v = arg_str(cx, rt, call, 0)?;
                    domcore::set_attribute(cx, rt, n, None, None, "label", &v)?;
                    UNDEF
                },
            )
            .accessor(
                "text",
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["option"])?;
                    let v = option_text(&cx.doc(), n);
                    sv(rt, &v)
                },
                |cx, rt, call| {
                    let n = this_control(cx, rt, call, &["option"])?;
                    let v = arg_str(cx, rt, call, 0)?;
                    domcore::string_replace_all(cx, rt, n, &v)?;
                    UNDEF
                },
            )
            .getter("index", |cx, rt, call| {
                let n = this_control(cx, rt, call, &["option"])?;
                let d = cx.doc();
                let i = option_select(&d, n).and_then(|s| select_options(&d, s).iter().position(|&o| o == n)).unwrap_or(0);
                num(i as f64)
            }),
        "HTMLFormElement" => c
            .named_properties_first()
            .getter("elements", |cx, rt, call| {
                let n = this_control(cx, rt, call, &["form"])?;
                crate::collections::cached_collection(cx, rt, n, "elements", crate::collections::CollKind::FormElements)
            })
            .getter("length", |cx, rt, call| {
                let n = this_control(cx, rt, call, &["form"])?;
                let c = crate::collections::cached_collection(cx, rt, n, "elements", crate::collections::CollKind::FormElements)?;
                num(crate::collections::len_of(cx, rt, c) as f64)
            })
            .accessor(
                "action",
                |cx, rt, call| {
                    let n = this_element(cx, rt, call)?;
                    let v = get_attr(&cx.doc(), n, "action").filter(|s| !s.is_empty());
                    let out = match v {
                        Some(a) => crate::page::resolve(cx, &a).map(|u| u.as_str().to_string()).unwrap_or(a),
                        None => crate::page::doc_url(cx).as_str().to_string(),
                    };
                    sv(rt, &out)
                },
                |cx, rt, call| {
                    let n = this_element(cx, rt, call)?;
                    let v = arg_str(cx, rt, call, 0)?;
                    domcore::set_attribute(cx, rt, n, None, None, "action", &v)?;
                    UNDEF
                },
            )
            .method("submit", 0, |cx, rt, call| {
                let n = this_control(cx, rt, call, &["form"])?;
                submit_form(cx, rt, n, None, true)?;
                UNDEF
            })
            .method("requestSubmit", 0, |cx, rt, call| {
                let n = this_control(cx, rt, call, &["form"])?;
                let sub = if call.arg(0).is_nullish() { None } else { cx.node_of(rt, call.arg(0)) };
                if let Some(s) = sub {
                    let ok = {
                        let d = cx.doc();
                        let is_submit = (html_is(&d, s, "button")
                            && get_attr(&d, s, "type")
                                .is_none_or(|t| t.eq_ignore_ascii_case("submit") || !["reset", "button"].contains(&t.to_ascii_lowercase().as_str())))
                            || (html_is(&d, s, "input") && matches!(input_type(&d, s).as_str(), "submit" | "image"));
                        if !is_submit { None } else { Some(form_owner(cx, &d, s) == Some(n)) }
                    };
                    match ok {
                        None => return Err(cx.type_error(rt, "The specified element is not a submit button.")),
                        Some(false) => return Err(dom_err(cx, rt, "NotFoundError", "The specified element is not owned by this form element.")),
                        _ => {}
                    }
                } else if !call.arg(0).is_nullish() {
                    return Err(cx.type_error(rt, "The specified element is not a submit button."));
                }
                submit_form(cx, rt, n, sub, false)?;
                UNDEF
            })
            .method("reset", 0, |cx, rt, call| {
                let n = this_control(cx, rt, call, &["form"])?;
                reset_form(cx, rt, n)?;
                UNDEF
            })
            .method("checkValidity", 0, |cx, rt, call| {
                let n = this_control(cx, rt, call, &["form"])?;
                boolean(check_form(cx, rt, n)?)
            })
            .method("reportValidity", 0, |cx, rt, call| {
                let n = this_control(cx, rt, call, &["form"])?;
                boolean(check_form(cx, rt, n)?)
            })
            .indexed(
                |cx, rt, d, i| {
                    let Some(n) = node_of_data(cx, rt, d) else { return Ok(None) };
                    let c = element_list(cx, rt, n)?;
                    crate::collections::item_of(cx, rt, c, i).map(|x| cx.wrap(rt, x)).transpose()
                },
                |cx, rt, d| node_of_data(cx, rt, d).and_then(|n| element_list(cx, rt, n).ok()).map_or(0, |c| crate::collections::len_of(cx, rt, c)),
            )
            .named_getter(|cx, rt, d, name| {
                let Some(n) = node_of_data(cx, rt, d) else { return Ok(None) };
                let list = element_list(cx, rt, n)?;
                let list = crate::collections::items(cx, rt, list).unwrap_or_default();
                let found = {
                    let doc = cx.doc();
                    list.into_iter().find(|&x| get_attr(&doc, x, "id").as_deref() == Some(name) || get_attr(&doc, x, "name").as_deref() == Some(name))
                };
                match found {
                    Some(x) => cx.wrap(rt, x).map(Some),
                    None => Ok(None),
                }
            }),
        "HTMLFieldSetElement" => constraint_mixin(c).getter("type", |_, rt, _| sv(rt, "fieldset")).getter("elements", |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            crate::collections::cached_collection(cx, rt, n, "elements", crate::collections::CollKind::FieldsetElements)
        }),
        "HTMLOutputElement" => constraint_mixin(c)
            .getter("type", |_, rt, _| sv(rt, "output"))
            .accessor(
                "value",
                |cx, rt, call| {
                    let n = this_element(cx, rt, call)?;
                    let v = cx.doc().text_content(n);
                    sv(rt, &v)
                },
                |cx, rt, call| {
                    let n = this_element(cx, rt, call)?;
                    let v = arg_str(cx, rt, call, 0)?;
                    if cx.s.borrow().node_extra.get(&n).and_then(|x| x.return_value.clone()).is_none() {
                        let cur = cx.doc().text_content(n);
                        cx.s.borrow_mut().node_extra.entry(n).or_default().return_value = Some(cur);
                    }
                    domcore::string_replace_all(cx, rt, n, &v)?;
                    UNDEF
                },
            )
            .accessor(
                "defaultValue",
                |cx, rt, call| {
                    let n = this_element(cx, rt, call)?;
                    let v = cx.s.borrow().node_extra.get(&n).and_then(|x| x.return_value.clone());
                    let v = v.unwrap_or_else(|| cx.doc().text_content(n));
                    sv(rt, &v)
                },
                |cx, rt, call| {
                    let n = this_element(cx, rt, call)?;
                    let v = arg_str(cx, rt, call, 0)?;
                    let dirty = cx.s.borrow().node_extra.get(&n).and_then(|x| x.return_value.clone()).is_some();
                    if dirty {
                        cx.s.borrow_mut().node_extra.entry(n).or_default().return_value = Some(v);
                    } else {
                        domcore::string_replace_all(cx, rt, n, &v)?;
                    }
                    UNDEF
                },
            ),
        "HTMLObjectElement" => constraint_mixin(c).getter("contentDocument", |_, _, _| Ok(Value::NULL)),
        "HTMLLabelElement" => c
            .getter("control", |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let r = label_control(&cx.doc(), n);
                cx.wrap_opt(rt, r)
            })
            .getter("form", |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let r = form_owner(cx, &cx.doc(), n);
                cx.wrap_opt(rt, r)
            }),
        "HTMLLegendElement" => c.getter("form", |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            let r = form_owner(cx, &cx.doc(), n);
            cx.wrap_opt(rt, r)
        }),
        "HTMLMeterElement" => meter_progress(c, true),
        "HTMLProgressElement" => meter_progress(c, false),
        "HTMLIFrameElement" | "HTMLFrameElement" => c
            .getter("contentDocument", |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                (crate::areas::areas().content_document)(cx, rt, n)
            })
            .getter("contentWindow", |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                (crate::areas::areas().content_window)(cx, rt, n)
            }),
        _ => c,
    }
}

pub(crate) fn node_of_data(cx: &Cx, _rt: &Runtime, d: u64) -> Option<NodeId> {
    let (tag, _, idx) = crate::cx::unpack(d);
    if tag != crate::cx::TAG_NODE {
        return None;
    }
    let s = cx.s.borrow();
    let w = s.wraps.get(idx as usize)?;
    if w.data == d { w.node } else { None }
}
/// `select.options` y `form.elements`, las colecciones guardadas en el nodo.
fn option_list(cx: &Cx, rt: &mut Runtime, sel: NodeId) -> Res<Value> {
    crate::collections::cached_collection(cx, rt, sel, "options", crate::collections::CollKind::Options)
}
fn element_list(cx: &Cx, rt: &mut Runtime, form: NodeId) -> Res<Value> {
    crate::collections::cached_collection(cx, rt, form, "elements", crate::collections::CollKind::FormElements)
}
fn form_action(cx: &Cx, rt: &mut Runtime, n: NodeId) -> HostResult {
    let v = get_attr(&cx.doc(), n, "formaction").filter(|s| !s.is_empty());
    let out = match v {
        Some(a) => crate::page::resolve(cx, &a).map(|u| u.as_str().to_string()).unwrap_or(a),
        None => crate::page::doc_url(cx).as_str().to_string(),
    };
    sv(rt, &out)
}
fn call_raw(cx: &Cx, rt: &mut Runtime, f: Value, args: &[Value]) -> HostResult {
    crate::bind::call(cx, rt, f, Value::UNDEFINED, args)
}

fn meter_progress(c: Cls, meter: bool) -> Cls {
    fn attr_f(d: &Document, n: NodeId, a: &str) -> Option<f64> {
        get_attr(d, n, a).and_then(|s| parse_float(&s))
    }
    fn setter(a: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
        move |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            let v = to_num(cx, rt, call.arg(0))?;
            if !v.is_finite() {
                return Err(cx.type_error(rt, "The provided double value is non-finite."));
            }
            domcore::set_attribute(cx, rt, n, None, None, a, &crate::window_api::fmt_num(v))?;
            UNDEF
        }
    }
    let c = c.getter("labels", |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        crate::collections::live_list(cx, rt, n, crate::collections::CollKind::Labels)
    });
    if meter {
        let get = |which: u8| {
            move |cx: &Cx, rt: &mut Runtime, call: &CallInfo| {
                let n = this_element(cx, rt, call)?;
                let d = cx.doc();
                let min = attr_f(&d, n, "min").unwrap_or(0.0);
                let max = attr_f(&d, n, "max").unwrap_or(1.0).max(min);
                let value = attr_f(&d, n, "value").unwrap_or(0.0).clamp(min, max);
                let low = attr_f(&d, n, "low").unwrap_or(min).clamp(min, max);
                let high = attr_f(&d, n, "high").unwrap_or(max).clamp(low, max);
                let optimum = attr_f(&d, n, "optimum").unwrap_or((min + max) / 2.0).clamp(min, max);
                num(match which {
                    0 => value,
                    1 => min,
                    2 => max,
                    3 => low,
                    4 => high,
                    _ => optimum,
                })
            }
        };
        c.accessor("value", get(0), setter("value"))
            .accessor("min", get(1), setter("min"))
            .accessor("max", get(2), setter("max"))
            .accessor("low", get(3), setter("low"))
            .accessor("high", get(4), setter("high"))
            .accessor("optimum", get(5), setter("optimum"))
    } else {
        c.accessor(
            "value",
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let d = cx.doc();
                let max = attr_f(&d, n, "max").filter(|m| *m > 0.0).unwrap_or(1.0);
                num(attr_f(&d, n, "value").filter(|v| *v >= 0.0).unwrap_or(0.0).min(max))
            },
            setter("value"),
        )
        .accessor(
            "max",
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                num(attr_f(&cx.doc(), n, "max").filter(|m| *m > 0.0).unwrap_or(1.0))
            },
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = to_num(cx, rt, call.arg(0))?;
                if !v.is_finite() {
                    return Err(cx.type_error(rt, "The provided double value is non-finite."));
                }
                if v > 0.0 {
                    domcore::set_attribute(cx, rt, n, None, None, "max", &crate::window_api::fmt_num(v))?;
                }
                UNDEF
            },
        )
        .getter("position", |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            let d = cx.doc();
            if !has_attr(&d, n, "value") {
                return num(-1.0);
            }
            let max = attr_f(&d, n, "max").filter(|m| *m > 0.0).unwrap_or(1.0);
            let v = attr_f(&d, n, "value").filter(|v| *v >= 0.0).unwrap_or(0.0).min(max);
            num(v / max)
        })
    }
}

/// `new Option(text, value, defaultSelected, selected)`.
fn option_ctor(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let text = opt_str(cx, rt, call.arg(0))?.unwrap_or_default();
    let value = opt_str(cx, rt, call.arg(1))?;
    let o = domcore::create_element(cx, rt, Namespace::Html, "option")?;
    if !text.is_empty() {
        let t = cx.doc_mut().create_text(text);
        domcore::append(cx, rt, t, o)?;
    }
    if let Some(v) = value {
        domcore::set_attribute(cx, rt, o, None, None, "value", &v)?;
    }
    if to_bool(rt, call.arg(2)) {
        domcore::set_attribute(cx, rt, o, None, None, "selected", "")?;
    }
    if to_bool(rt, call.arg(3)) {
        cx.s.borrow_mut().node_extra.entry(o).or_default().selected = Some(true);
    }
    cx.s.borrow_mut().pending_free.push(o);
    cx.wrap(rt, o)
}

/// `Image`, `Option` y `Audio`: constructores cuyo prototipo es el de la interfaz.
pub(crate) fn install_named_constructors(cx: &std::rc::Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let c1 = cx.clone();
    let img = rt.new_function("", 2, move |rt, call| {
        let n = domcore::create_element(&c1, rt, Namespace::Html, "img")?;
        for (i, a) in ["width", "height"].iter().enumerate() {
            if !call.arg(i).is_undefined() {
                let v = to_u32(&c1, rt, call.arg(i))?;
                domcore::set_attribute(&c1, rt, n, None, None, a, &v.to_string())?;
            }
        }
        c1.s.borrow_mut().pending_free.push(n);
        c1.wrap(rt, n)
    });
    let c2 = cx.clone();
    let opt = rt.new_function("", 4, move |rt, call| option_ctor(&c2, rt, call));
    let c3 = cx.clone();
    let audio = rt.new_function("", 1, move |rt, call| (crate::areas::areas().media_audio_ctor)(&c3, rt, call));
    let f = rt.eval_internal(
        "(function (mkImage, mkOption, mkAudio) { 'use strict'; const apply = Reflect.apply, TE = TypeError;\
          const d = (name, mk, proto, len) => { const C = { [name]: function () { if (new.target === undefined) throw new TE(\"Failed to construct '\" + name + \"': Please use the 'new' operator.\"); return apply(mk, undefined, arguments); } }[name];\
            Object.defineProperty(C, 'prototype', { value: proto, writable: false }); Object.defineProperty(C, 'length', { value: len });\
            Object.defineProperty(globalThis, name, { value: C, writable: true, configurable: true }); };\
          d('Image', mkImage, HTMLImageElement.prototype, 0); d('Option', mkOption, HTMLOptionElement.prototype, 0);\
          d('Audio', mkAudio, HTMLAudioElement.prototype, 0); })",
        "rsm:ctors",
    )
    .map_err(|e| cx.jerr(e))?;
    rt.call_raw(f, Value::UNDEFINED, &[img, opt, audio])?;
    Ok(())
}
pub(crate) fn register(cx: &std::rc::Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    fn flag(which: u8) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
        move |cx, rt, call| {
            let Some(d) = cx.obj_data(rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
            let n = match cx.s.borrow().objs.get(d) {
                Some(ObjData::Validity(n)) => *n,
                _ => return Err(cx.type_error(rt, "Illegal invocation")),
            };
            let v = validity_of(cx, rt, n)?;
            boolean(match which {
                0 => v.value_missing,
                1 => v.type_mismatch,
                2 => v.pattern_mismatch,
                3 => v.too_long,
                4 => v.too_short,
                5 => v.range_underflow,
                6 => v.range_overflow,
                7 => v.step_mismatch,
                8 => false,
                9 => v.custom_error,
                _ => v.valid(),
            })
        }
    }
    let mut c = Cls::new(cx, "ValidityState");
    for (i, n) in [
        "valueMissing",
        "typeMismatch",
        "patternMismatch",
        "tooLong",
        "tooShort",
        "rangeUnderflow",
        "rangeOverflow",
        "stepMismatch",
        "badInput",
        "customError",
        "valid",
    ]
    .iter()
    .enumerate()
    {
        c = c.getter(n, flag(i as u8));
    }
    c.obj(rt, reg);
    // `Image` y `Option` como constructores con nombre.
    Ok(())
}
