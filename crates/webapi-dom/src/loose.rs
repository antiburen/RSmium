//! Miembros sueltos del DOM: `moveBefore`, `getHTML`, `setHTMLUnsafe`, `parseHTMLUnsafe` y
//! `caretPositionFromPoint` / `caretRangeFromPoint`, `Selection.modify` y los miembros antiguos.

use rsm_dom::{Namespace, NodeData, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::csp::{Trusted, trusted_text};
use rsm_webapi_core::cx::{Cx, Res, UNDEF};
use rsm_webapi_core::domcore;
use rsm_webapi_core::element::{set_html_unsafe, this_element};
use rsm_webapi_core::exc::dom_err;
use rsm_webapi_core::geometry::dom_rect;
use rsm_webapi_core::node::{arg_node, is_foreign_node, this_node};
use rsm_webapi_core::obj::ObjData;
use rsm_webapi_core::range::new_range;
use rsm_webapi_core::{Granularity, Rect, ScrollBehavior};
use std::rc::Rc;

/// Raices de sombra que se admiten en `getHTML({shadowRoots})`.
const MAX_ROOTS: usize = 1 << 16;

fn move_before(cx: &Cx, rt: &mut Runtime, call: &CallInfo, interface: &str) -> HostResult {
    let parent = this_node(cx, rt, call)?;
    if call.args.len() < 2 {
        let message = format!("Failed to execute 'moveBefore' on '{interface}': 2 arguments required, but only {} present.", call.args.len());
        return Err(cx.type_error(rt, &message));
    }
    // Entre documentos no hay movimiento posible.
    if cx.node_of(rt, call.arg(0)).is_none() && is_foreign_node(cx, rt, call.arg(0)) {
        return Err(dom_err(
            cx,
            rt,
            "HierarchyRequestError",
            "State-preserving atomic move cannot be performed on nodes participating in an invalid hierarchy.",
        ));
    }
    let node = arg_node(cx, rt, call, 0, "moveBefore")?;
    let child = if call.arg(1).is_nullish() { None } else { Some(arg_node(cx, rt, call, 1, "moveBefore")?) };
    domcore::move_before(cx, rt, node, parent, child)?;
    UNDEF
}

/// `moveBefore` en quien puede tener hijos (`ParentNode`).
pub(crate) fn parent_members(c: Cls, interface: &'static str) -> Cls {
    c.method("moveBefore", 2, move |cx, rt, call| move_before(cx, rt, call, interface))
}

/// `getHTML(options)` sobre `node`.
fn get_html(cx: &Cx, rt: &mut Runtime, node: NodeId, options: Value, interface: &str) -> HostResult {
    let fail = |message: &str| format!("Failed to execute 'getHTML' on '{interface}': {message}");
    let (mut serializable, mut chosen) = (false, Vec::new());
    if !options.is_nullish() {
        if !options.is_object() {
            return Err(cx.type_error(rt, &fail("The provided value is not of type 'GetHTMLOptions'.")));
        }
        serializable = dict_bool(cx, rt, options, "serializableShadowRoots", false)?;
        let list = dict_get(cx, rt, options, "shadowRoots")?;
        if !list.is_undefined() {
            for value in list_from(cx, rt, list, MAX_ROOTS)? {
                match cx.node_of(rt, value).filter(|&n| cx.doc().is_shadow_root(n)) {
                    Some(root) => chosen.push(root),
                    None => {
                        let message = fail("Failed to read the 'shadowRoots' property from 'GetHTMLOptions': Failed to convert value to 'ShadowRoot'.");
                        return Err(cx.type_error(rt, &message));
                    }
                }
            }
        }
    }
    chosen.sort_unstable();
    let html = {
        let d = cx.doc();
        rsm_html::serialize_shadows(&d, node, &|root| {
            chosen.binary_search(&root).is_ok() || serializable && d.shadow_info(root).is_some_and(|i| i.serializable)
        })
    };
    sv(rt, &html)
}

/// `setHTMLUnsafe(html)`: los hijos de `target`, analizados como hijos de `context`.
fn set_unsafe(cx: &Cx, rt: &mut Runtime, call: &CallInfo, context: NodeId, target: NodeId, interface: &str) -> HostResult {
    if call.args.is_empty() {
        let message = format!("Failed to execute 'setHTMLUnsafe' on '{interface}': 1 argument required, but only 0 present.");
        return Err(cx.type_error(rt, &message));
    }
    let sink = format!("{interface} setHTMLUnsafe");
    let markup = trusted_text(cx, rt, call.arg(0), Trusted::Html, &sink)?;
    set_html_unsafe(cx, rt, context, target, &markup)?;
    UNDEF
}

pub(crate) fn element_members(c: Cls) -> Cls {
    parent_members(c, "Element")
        // Los nombres con los que `::part()` llega al elemento desde fuera de su arbol de sombra.
        .accessor(
            "part",
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                rsm_webapi_core::attrs::token_list(cx, rt, n, "part", "partList")
            },
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                domcore::set_attribute(cx, rt, n, None, None, "part", &v)?;
                UNDEF
            },
        )
        .method("scrollIntoViewIfNeeded", 0, |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            let center = call.arg(0).is_undefined() || rt.to_boolean(call.arg(0));
            let block = if center { "center-if-needed" } else { "nearest" };
            cx.with_host(|h, d| h.scroll_into_view(d, n, block, "nearest", ScrollBehavior::Auto));
            UNDEF
        })
        .method("getHTML", 0, |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            get_html(cx, rt, n, call.arg(0), "Element")
        })
        .method("setHTMLUnsafe", 1, |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            let target = cx.doc().element(n).and_then(|e| e.template_contents).unwrap_or(n);
            set_unsafe(cx, rt, call, n, target, "Element")
        })
}

fn this_shadow(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<(NodeId, NodeId)> {
    let root = this_node(cx, rt, call)?;
    let host = cx.doc().shadow_host(root);
    match host {
        Some(host) => Ok((root, host)),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

pub(crate) fn shadow_members(c: Cls) -> Cls {
    c.method("getHTML", 0, |cx, rt, call| {
        let (root, _) = this_shadow(cx, rt, call)?;
        get_html(cx, rt, root, call.arg(0), "ShadowRoot")
    })
    .method("setHTMLUnsafe", 1, |cx, rt, call| {
        let (root, host) = this_shadow(cx, rt, call)?;
        set_unsafe(cx, rt, call, host, root, "ShadowRoot")
    })
}

/// Las raices de sombra de `shadowRoots` en unas opciones.
fn shadow_roots(cx: &Cx, rt: &mut Runtime, options: Value, failed: &str) -> Res<Vec<NodeId>> {
    let mut chosen = Vec::new();
    let list = dict_get(cx, rt, options, "shadowRoots")?;
    if !list.is_undefined() {
        for value in list_from(cx, rt, list, MAX_ROOTS)? {
            match cx.node_of(rt, value).filter(|&n| cx.doc().is_shadow_root(n)) {
                Some(root) => chosen.push(root),
                None => return Err(cx.type_error(rt, failed)),
            }
        }
    }
    chosen.sort_unstable();
    Ok(chosen)
}

/// El cursor bajo un punto, visto desde fuera de los arboles de sombra que no esten en `roots`.
fn caret_at(cx: &Cx, x: f64, y: f64, roots: &[NodeId]) -> Option<(NodeId, u32, Option<Rect>)> {
    let (mut node, mut offset, rect) = cx.with_host(|h, d| h.caret_from_point(d, x, y))?;
    let d = cx.doc();
    loop {
        let root = d.root_of(node);
        let Some(host) = d.shadow_host(root).filter(|_| roots.binary_search(&root).is_err()) else { break };
        let parent = d.get(host).and_then(|n| n.parent())?;
        offset = d.children(parent).position(|c| c == host)? as u32;
        node = parent;
    }
    Some((node, offset, rect))
}

fn caret_position_from_point(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let fail = |message: &str| format!("Failed to execute 'caretPositionFromPoint' on 'Document': {message}");
    if call.args.len() < 2 {
        let message = fail(&format!("2 arguments required, but only {} present.", call.args.len()));
        return Err(cx.type_error(rt, &message));
    }
    let x = to_num(cx, rt, call.arg(0))?;
    let y = to_num(cx, rt, call.arg(1))?;
    if !x.is_finite() || !y.is_finite() {
        return Err(cx.type_error(rt, &fail("The provided float value is non-finite.")));
    }
    let options = call.arg(2);
    let roots = if options.is_nullish() {
        Vec::new()
    } else if !options.is_object() {
        return Err(cx.type_error(rt, &fail("The provided value is not of type 'CaretPositionFromPointOptions'.")));
    } else {
        shadow_roots(
            cx,
            rt,
            options,
            &fail("Failed to read the 'shadowRoots' property from 'CaretPositionFromPointOptions': Failed to convert value to 'ShadowRoot'."),
        )?
    };
    let Some((node, offset, rect)) = caret_at(cx, x, y, &roots) else { return Ok(Value::NULL) };
    let position = cx.new_obj(rt, cx.c().get("CaretPosition"), ObjData::Plain)?;
    let node = cx.wrap(rt, node)?;
    cx.slot_set(rt, position, "node", node)?;
    cx.slot_set(rt, position, "offset", Value::number(f64::from(offset)))?;
    if let Some(r) = rect {
        let r = dom_rect(cx, rt, r)?;
        cx.slot_set(rt, position, "rect", r)?;
    }
    Ok(position)
}

fn caret_range_from_point(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let mut at = [0.0; 2];
    for (i, value) in at.iter_mut().enumerate() {
        if !call.arg(i).is_undefined() {
            *value = f64::from(to_i32(cx, rt, call.arg(i))?);
        }
    }
    let Some((mut node, mut offset, _)) = caret_at(cx, at[0], at[1], &[]) else { return Ok(Value::NULL) };
    // El interior de un campo de texto no se puede senalar con un rango: queda delante de el.
    let before = {
        let d = cx.doc();
        let field = d.element(node).is_some_and(|e| e.is_html("input") || e.is_html("textarea"));
        let parent = d.get(node).and_then(|n| n.parent()).filter(|_| field);
        parent.and_then(|p| d.children(p).position(|c| c == node).map(|i| (p, i as u32)))
    };
    if let Some((parent, index)) = before {
        (node, offset) = (parent, index);
    }
    new_range(cx, rt, (node, offset), (node, offset))
}

/// El valor guardado en `name` de un `CaretPosition`.
fn caret_slot(cx: &Cx, rt: &mut Runtime, this: Value, name: &str) -> Res<Value> {
    if cx.own_data(rt, this).is_none_or(|(class, _)| class != cx.c().get("CaretPosition")) {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    cx.slot_get(rt, this, name)
}

fn selection_point(cx: &Cx, rt: &mut Runtime, this: Value, node: &str, offset: &str) -> Res<Option<(NodeId, u32)>> {
    let node = rt.get_property(this, node).map_err(|e| cx.jerr(e))?;
    let offset = rt.get_property(this, offset).map_err(|e| cx.jerr(e))?;
    let offset = to_i32(cx, rt, offset)?.max(0) as u32;
    Ok(cx.node_of(rt, node).map(|n| (n, offset)))
}

/// `Selection.modify(alter, direction, granularity)`. Como Chrome, sin mayusculas ni minusculas
/// y sin hacer nada con lo que no entiende.
fn selection_modify(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let this = call.this;
    if cx.own_data(rt, this).is_none_or(|(class, _)| class != cx.c().get("Selection")) {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    let mut words = [String::new(), String::new(), String::new()];
    for (i, word) in words.iter_mut().enumerate() {
        if !call.arg(i).is_undefined() {
            *word = arg_str(cx, rt, call, i)?.to_ascii_lowercase();
        }
    }
    let [alter, direction, granularity] = words;
    let extend = match alter.as_str() {
        "extend" => true,
        "move" => false,
        _ => return UNDEF,
    };
    let forward = match direction.as_str() {
        "forward" | "right" => true,
        "backward" | "left" => false,
        _ => return UNDEF,
    };
    let unit = match granularity.as_str() {
        "character" => Granularity::Character,
        "word" => Granularity::Word,
        "sentence" => Granularity::Sentence,
        "line" => Granularity::Line,
        "paragraph" => Granularity::Paragraph,
        "lineboundary" => Granularity::LineBoundary,
        "sentenceboundary" => Granularity::SentenceBoundary,
        "paragraphboundary" => Granularity::ParagraphBoundary,
        "documentboundary" => Granularity::DocumentBoundary,
        _ => return UNDEF,
    };
    let Some(anchor) = selection_point(cx, rt, this, "anchorNode", "anchorOffset")? else { return UNDEF };
    let Some(focus) = selection_point(cx, rt, this, "focusNode", "focusOffset")? else { return UNDEF };
    let Some((node, offset)) = cx.with_host(|h, d| h.modify_selection(d, [anchor, focus], extend, forward, unit)) else { return UNDEF };
    let node = cx.wrap(rt, node)?;
    let method = rt.get_property(this, if extend { "extend" } else { "collapse" }).map_err(|e| cx.jerr(e))?;
    rt.call_function(method, this, &[node, Value::number(f64::from(offset))]).map_err(|e| cx.jerr(e))?;
    UNDEF
}

/// Los nombres antiguos de `anchorNode` y compania.
fn alias(c: Cls, name: &'static str, of: &'static str) -> Cls {
    c.getter(name, move |cx, rt, call| rt.get_property(call.this, of).map_err(|e| cx.jerr(e)))
}

pub(crate) fn selection_members(c: Cls) -> Cls {
    let c = alias(alias(c, "baseNode", "anchorNode"), "baseOffset", "anchorOffset");
    alias(alias(c, "extentNode", "focusNode"), "extentOffset", "focusOffset").method("modify", 0, selection_modify)
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "CaretPosition")
        .getter("offsetNode", |cx, rt, call| caret_slot(cx, rt, call.this, "node"))
        .getter("offset", |cx, rt, call| caret_slot(cx, rt, call.this, "offset"))
        .method("getClientRect", 0, |cx, rt, call| {
            let rect = caret_slot(cx, rt, call.this, "rect")?;
            Ok(if rect.is_object() { rect } else { Value::NULL })
        })
        .obj(rt, reg);
    Ok(())
}

fn this_document(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<NodeId> {
    let n = this_node(cx, rt, call)?;
    if !matches!(cx.doc().get(n).map(|x| &x.data), Some(NodeData::Document)) {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    Ok(n)
}

/// El `<body>` del documento, si lo que tiene es un `<body>`.
fn body_of(cx: &Cx, n: NodeId) -> Option<NodeId> {
    let d = cx.doc();
    let root = d.children(n).find(|&c| d.element(c).is_some()).filter(|&r| d.element(r).is_some_and(|e| e.is_html("html")))?;
    d.children(root)
        .find(|&c| d.element(c).is_some_and(|e| e.is_html("body") || e.is_html("frameset")))
        .filter(|&b| d.element(b).is_some_and(|e| e.is_html("body")))
}

/// Los colores de `<body>` vistos desde el documento.
fn body_color(c: Cls, name: &'static str, attribute: &'static str) -> Cls {
    let get = move |cx: &Cx, rt: &mut Runtime, call: &CallInfo| {
        let n = this_document(cx, rt, call)?;
        let value = body_of(cx, n).and_then(|b| domcore::get_attr(&cx.doc(), b, attribute));
        sv(rt, &value.unwrap_or_default())
    };
    let set = move |cx: &Cx, rt: &mut Runtime, call: &CallInfo| {
        let n = this_document(cx, rt, call)?;
        let value = if call.arg(0).is_null() { String::new() } else { arg_str(cx, rt, call, 0)? };
        if let Some(body) = body_of(cx, n) {
            domcore::set_attribute(cx, rt, body, None, None, attribute, &value)?;
        }
        UNDEF
    };
    c.accessor(name, get, set)
}

/// `xmlVersion` y `xmlStandalone`: se recuerdan, pero nada los usa (tampoco en Chrome al escribir).
fn xml_declaration(c: Cls) -> Cls {
    let version = |cx: &Cx, rt: &mut Runtime, call: &CallInfo| {
        let n = this_document(cx, rt, call)?;
        let html = rsm_webapi_core::document::is_html_document(cx, &cx.doc(), n);
        if html { Ok(Value::NULL) } else { sv(rt, "1.0") }
    };
    let set_version = |cx: &Cx, rt: &mut Runtime, call: &CallInfo| {
        this_document(cx, rt, call)?;
        let value = arg_str(cx, rt, call, 0)?;
        if value != "1.0" {
            let message = format!("Failed to set the 'xmlVersion' property on 'Document': This document does not support the XML version '{value}'.");
            return Err(dom_err(cx, rt, "NotSupportedError", &message));
        }
        UNDEF
    };
    let standalone = |cx: &Cx, rt: &mut Runtime, call: &CallInfo| {
        this_document(cx, rt, call)?;
        let value = cx.slot_get(rt, call.this, "standalone")?;
        boolean(rt.to_boolean(value))
    };
    let set_standalone = |cx: &Cx, rt: &mut Runtime, call: &CallInfo| {
        this_document(cx, rt, call)?;
        let value = Value::boolean(rt.to_boolean(call.arg(0)));
        cx.slot_set(rt, call.this, "standalone", value)?;
        UNDEF
    };
    c.getter("xmlEncoding", |cx, rt, call| this_document(cx, rt, call).map(|_| Value::NULL)).accessor("xmlVersion", version, set_version).accessor(
        "xmlStandalone",
        standalone,
        set_standalone,
    )
}

/// Lo que solo queda por compatibilidad.
fn legacy_members(c: Cls) -> Cls {
    let c = body_color(body_color(body_color(c, "fgColor", "text"), "linkColor", "link"), "vlinkColor", "vlink");
    let c = body_color(body_color(c, "alinkColor", "alink"), "bgColor", "bgcolor");
    let nothing = |cx: &Cx, rt: &mut Runtime, call: &CallInfo| this_document(cx, rt, call).map(|_| Value::UNDEFINED);
    let never = |cx: &Cx, rt: &mut Runtime, call: &CallInfo| {
        this_document(cx, rt, call)?;
        boolean(false)
    };
    let c = xml_declaration(c).method("captureEvents", 0, nothing).method("releaseEvents", 0, nothing).method("clear", 0, nothing);
    let c = alias(alias(c, "webkitVisibilityState", "visibilityState"), "webkitHidden", "hidden");
    c.getter("wasDiscarded", never)
        .getter("prerendering", never)
        .getter("rootElement", |cx, rt, call| {
            let n = this_document(cx, rt, call)?;
            let svg = {
                let d = cx.doc();
                let root = d.children(n).find(|&c| d.element(c).is_some());
                root.filter(|&r| d.element(r).is_some_and(|e| e.namespace == Namespace::Svg && *e.name.as_str() == *"svg"))
            };
            cx.wrap_opt(rt, svg)
        })
        // Siempre vacia: ya no hay applets.
        .getter("applets", |cx, rt, call| {
            this_document(cx, rt, call)?;
            let kept = cx.slot_get(rt, call.this, "applets")?;
            if kept.is_object() {
                return Ok(kept);
            }
            let by_class = rt.get_property(call.this, "getElementsByClassName").map_err(|e| cx.jerr(e))?;
            let none = rt.string("").map_err(|e| cx.jerr(e))?;
            let empty = rt.call_function(by_class, call.this, &[none]).map_err(|e| cx.jerr(e))?;
            cx.slot_set(rt, call.this, "applets", empty)?;
            Ok(empty)
        })
}

pub(crate) fn document_members(c: Cls) -> Cls {
    let c = c.method("caretPositionFromPoint", 2, caret_position_from_point).method("caretRangeFromPoint", 0, caret_range_from_point);
    let c = legacy_members(c);
    parent_members(c, "Document").static_method("parseHTMLUnsafe", 1, |cx, rt, call| {
        if call.args.is_empty() {
            return Err(cx.type_error(rt, "Failed to execute 'parseHTMLUnsafe' on 'Document': 1 argument required, but only 0 present."));
        }
        let markup = trusted_text(cx, rt, call.arg(0), Trusted::Html, "Document parseHTMLUnsafe")?;
        if markup.len() > rsm_webapi_core::limits::MAX_MARKUP_BYTES {
            return Err(dom_err(cx, rt, "QuotaExceededError", "Markup too large."));
        }
        domcore::check_capacity(cx, rt, markup.len() / 2 + 8)?;
        let doc = crate::markup::parse_html(cx, &markup, "about:blank".into(), true);
        cx.wrap(rt, doc)
    })
}
