//! XPath para scripts: `document.evaluate`, `XPathEvaluator`, `XPathExpression` y `XPathResult`.
//! El analisis (`parser`) y la evaluacion (`eval`) no saben de scripts.

mod eval;
mod parser;

use eval::{Tree, XNode, XValue};
use rsm_dom::{NodeData, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::attrs::{attr_object, attr_of, attr_place};
use rsm_webapi_core::bind::{Cls, Reg, is_callable, num, to_i32, to_str};
use rsm_webapi_core::classes::constants;
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::element::foreign_names;
use rsm_webapi_core::events::report_exception;
use rsm_webapi_core::exc::dom_err;
use rsm_webapi_core::obj::ObjData;
use std::rc::Rc;

const ANY: u16 = 0;
const NUMBER: u16 = 1;
const STRING: u16 = 2;
const BOOLEAN: u16 = 3;
const UNORDERED_ITERATOR: u16 = 4;
const ORDERED_ITERATOR: u16 = 5;
const UNORDERED_SNAPSHOT: u16 = 6;
const ORDERED_SNAPSHOT: u16 = 7;
const ANY_UNORDERED_NODE: u16 = 8;
const FIRST_ORDERED_NODE: u16 = 9;

const TYPES: [(&str, u16); 10] = [
    ("ANY_TYPE", ANY),
    ("NUMBER_TYPE", NUMBER),
    ("STRING_TYPE", STRING),
    ("BOOLEAN_TYPE", BOOLEAN),
    ("UNORDERED_NODE_ITERATOR_TYPE", UNORDERED_ITERATOR),
    ("ORDERED_NODE_ITERATOR_TYPE", ORDERED_ITERATOR),
    ("UNORDERED_NODE_SNAPSHOT_TYPE", UNORDERED_SNAPSHOT),
    ("ORDERED_NODE_SNAPSHOT_TYPE", ORDERED_SNAPSHOT),
    ("ANY_UNORDERED_NODE_TYPE", ANY_UNORDERED_NODE),
    ("FIRST_ORDERED_NODE_TYPE", FIRST_ORDERED_NODE),
];

/// El metodo que se esta llamando, para sus errores: `'metodo' on 'Interfaz'`.
#[derive(Clone, Copy)]
struct Method(&'static str, &'static str);

impl Method {
    fn message(self, text: &str) -> String {
        format!("Failed to execute '{}' on '{}': {text}", self.0, self.1)
    }
}

/// Un nodo admitido como contexto.
fn context_node(cx: &Cx, rt: &mut Runtime, v: Value, m: Method, at: usize) -> Res<XNode> {
    if let Some(a) = attr_of(cx, rt, v)
        && let Some((el, ns, local)) = attr_place(cx, a)
        && let Some(i) = cx.doc().element(el).and_then(|e| e.attributes.iter().position(|x| x.name == local && x.namespace == ns))
    {
        return Ok(XNode::Attr(el, i as u32));
    }
    let Some(n) = cx.node_of(rt, v) else {
        return Err(cx.type_error(rt, &m.message(&format!("parameter {at} is not of type 'Node'."))));
    };
    let bad = match cx.doc().get(n).map(|x| &x.data) {
        Some(NodeData::DocumentFragment) => Some("#document-fragment".to_string()),
        Some(NodeData::Doctype { name, .. }) => Some(name.to_string()),
        _ => None,
    };
    match bad {
        Some(name) => Err(dom_err(cx, rt, "NotSupportedError", &m.message(&format!("The node provided is '{name}', which is not a valid context node type.")))),
        None => Ok(XNode::Tree(n)),
    }
}

/// Analiza `source` preguntando los prefijos a `resolver` (funcion u objeto con
/// `lookupNamespaceURI`).
fn parse(cx: &Cx, rt: &mut Runtime, source: &str, resolver: Value, m: Method) -> Res<parser::Expr> {
    let mut thrown = None;
    let parsed = parser::parse(source, &mut |prefix| {
        if thrown.is_some() || !resolver.is_object() {
            return None;
        }
        resolve(cx, rt, resolver, prefix).unwrap_or_else(|e| {
            thrown = Some(e);
            None
        })
    });
    if let Some(e) = thrown {
        return Err(e);
    }
    parsed.map_err(|e| {
        let shown: String = source.chars().take(1000).collect();
        match e {
            parser::Error::Syntax => dom_err(cx, rt, "SyntaxError", &m.message(&format!("The string '{shown}' is not a valid XPath expression."))),
            parser::Error::Namespace => dom_err(cx, rt, "NamespaceError", &m.message(&format!("The string '{shown}' contains unresolvable namespaces."))),
        }
    })
}

/// El espacio de nombres de `prefix`. Como en Chrome, lo que lance el resolutor se informa como
/// excepcion no capturada y el prefijo queda sin resolver; una cadena vacia es "sin espacio".
fn resolve(cx: &Cx, rt: &mut Runtime, resolver: Value, prefix: &str) -> Res<Option<String>> {
    let ask = |rt: &mut Runtime| -> Res<Option<String>> {
        let (f, this) = if is_callable(rt, resolver) {
            (resolver, Value::UNDEFINED)
        } else {
            (rt.get_property(resolver, "lookupNamespaceURI").map_err(|e| cx.jerr(e))?, resolver)
        };
        let prefix = rt.string(prefix).map_err(|e| cx.jerr(e))?;
        let uri = rt.call_function(f, this, &[prefix]).map_err(|e| cx.jerr(e))?;
        if uri.is_nullish() { Ok(None) } else { to_str(cx, rt, uri).map(Some) }
    };
    match ask(rt) {
        Ok(uri) => Ok(uri),
        Err(e) => report_exception(cx, rt, e).map(|()| None),
    }
}

/// Evalua y crea el `XPathResult` del tipo pedido.
fn run(cx: &Cx, rt: &mut Runtime, e: &parser::Expr, context: XNode, kind: Value, m: Method) -> HostResult {
    let kind = if kind.is_undefined() { ANY } else { (to_i32(cx, rt, kind)? & 0xFFFF) as u16 };
    let kind = if kind > FIRST_ORDERED_NODE { ANY } else { kind };
    let start = match context {
        XNode::Tree(n) | XNode::Attr(n, _) => n,
    };
    let mut interrupted = None;
    let (result, version) = {
        let d = cx.doc();
        let html = rsm_webapi_core::document::is_html_document(cx, &d, start);
        let foreign = |n: NodeId| foreign_names(cx, &d, n);
        let mut stopped = || {
            if let Err(v) = rt.poll_interrupt() {
                interrupted = Some(v);
            }
            interrupted.is_some()
        };
        let tree = Tree { doc: &d, html, foreign: &foreign, stopped: &mut stopped };
        (eval::evaluate(tree, context, e), d.version())
    };
    let value = match result {
        Ok(v) => v,
        Err(eval::Error::Stopped) => return Err(interrupted.unwrap_or(Value::UNDEFINED)),
        Err(eval::Error::TooBig) => return Err(dom_err(cx, rt, "NotSupportedError", &m.message("The result is too large."))),
        Err(eval::Error::Type) => return Err(dom_err(cx, rt, "SyntaxError", &m.message("Type conversion failed while evaluating the expression."))),
    };
    let kind = match (kind, &value) {
        (ANY, XValue::Num(_)) => NUMBER,
        (ANY, XValue::Str(_)) => STRING,
        (ANY, XValue::Bool(_)) => BOOLEAN,
        (ANY, XValue::Nodes(..)) => UNORDERED_ITERATOR,
        _ => kind,
    };
    let stored = match kind {
        NUMBER | STRING | BOOLEAN => {
            // La conversion de XPath, no la del lenguaje.
            let d = cx.doc();
            let foreign = |n: NodeId| foreign_names(cx, &d, n);
            let mut stopped = || false;
            let tree = Tree { doc: &d, html: false, foreign: &foreign, stopped: &mut stopped };
            let converted = eval::convert(tree, value, kind == NUMBER, kind == BOOLEAN);
            drop(d);
            match converted {
                Ok(XValue::Num(n)) => Value::number(n),
                Ok(XValue::Bool(b)) => Value::boolean(b),
                Ok(XValue::Str(s)) => rt.string(&s).map_err(|e| cx.jerr(e))?,
                _ => return Err(dom_err(cx, rt, "NotSupportedError", &m.message("The result is too large."))),
            }
        }
        _ => {
            let XValue::Nodes(mut nodes, sorted) = value else {
                return Err(cx.type_error(rt, &m.message("The result is not a node set, and therefore cannot be converted to the desired type.")));
            };
            if !sorted && matches!(kind, ORDERED_ITERATOR | ORDERED_SNAPSHOT | FIRST_ORDERED_NODE) {
                let d = cx.doc();
                let foreign = |n: NodeId| foreign_names(cx, &d, n);
                let mut stopped = || false;
                let ordered = eval::order(Tree { doc: &d, html: false, foreign: &foreign, stopped: &mut stopped }, &mut nodes);
                drop(d);
                if ordered.is_err() {
                    return Err(dom_err(cx, rt, "NotSupportedError", &m.message("The result is too large.")));
                }
            }
            if matches!(kind, ANY_UNORDERED_NODE | FIRST_ORDERED_NODE) {
                nodes.truncate(1);
            }
            let mut values = Vec::with_capacity(nodes.len());
            for n in nodes {
                values.push(node_value(cx, rt, n)?);
            }
            rt.array(&values).map_err(|e| cx.jerr(e))?
        }
    };
    let o = cx.new_obj(rt, cx.c().get("XPathResult"), ObjData::Plain)?;
    cx.slot_set(rt, o, "type", Value::number(f64::from(kind)))?;
    cx.slot_set(rt, o, "value", stored)?;
    cx.slot_set(rt, o, "version", Value::number(version as f64))?;
    cx.slot_set(rt, o, "next", Value::number(0.0))?;
    Ok(o)
}

fn node_value(cx: &Cx, rt: &mut Runtime, n: XNode) -> HostResult {
    match n {
        XNode::Tree(n) => cx.wrap(rt, n),
        XNode::Attr(el, i) => {
            let found = cx.doc().element(el).and_then(|e| e.attributes.get(i as usize)).map(|a| (a.namespace, a.prefix, a.name));
            match found {
                Some((ns, prefix, local)) => attr_object(cx, rt, el, ns, prefix, local),
                None => Ok(Value::NULL),
            }
        }
    }
}

/// `evaluate(expresion, contexto, resolutor, tipo)` de `Document` y `XPathEvaluator`.
fn evaluate(cx: &Cx, rt: &mut Runtime, call: &CallInfo, interface: &'static str) -> HostResult {
    let m = Method("evaluate", interface);
    if call.args.len() < 2 {
        return Err(cx.type_error(rt, &m.message(&format!("2 arguments required, but only {} present.", call.args.len()))));
    }
    let source = to_str(cx, rt, call.arg(0))?;
    let context = context_node(cx, rt, call.arg(1), m, 2)?;
    let e = parse(cx, rt, &source, call.arg(2), m)?;
    run(cx, rt, &e, context, call.arg(3), m)
}

/// `createExpression(expresion, resolutor)`: se guarda el texto y los prefijos ya resueltos.
fn create_expression(cx: &Cx, rt: &mut Runtime, call: &CallInfo, interface: &'static str) -> HostResult {
    let m = Method("createExpression", interface);
    if call.args.is_empty() {
        return Err(cx.type_error(rt, &m.message("1 argument required, but only 0 present.")));
    }
    let source = to_str(cx, rt, call.arg(0))?;
    let resolver = call.arg(1);
    parse(cx, rt, &source, resolver, m)?;
    let mut found = Vec::new();
    if resolver.is_object() {
        // Los prefijos que usa, para no volver a preguntarlos.
        let mut names = Vec::new();
        let _ = parser::parse(&source, &mut |p| {
            names.push(p.to_string());
            Some(String::new())
        });
        for name in names {
            if let Some(uri) = resolve(cx, rt, resolver, &name)? {
                found.push((name, uri));
            }
        }
    }
    let map = rt.object();
    for (name, uri) in found {
        let uri = rt.string(&uri).map_err(|e| cx.jerr(e))?;
        rt.define_property(map, &name, uri, true).map_err(|e| cx.jerr(e))?;
    }
    let o = cx.new_obj(rt, cx.c().get("XPathExpression"), ObjData::Plain)?;
    let source = rt.string(&source).map_err(|e| cx.jerr(e))?;
    cx.slot_set(rt, o, "source", source)?;
    cx.slot_set(rt, o, "namespaces", map)?;
    Ok(o)
}

fn is_a(cx: &Cx, rt: &Runtime, v: Value, class: &str) -> bool {
    cx.own_data(rt, v).is_some_and(|(c, _)| c == cx.c().get(class))
}

fn expression_evaluate(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let m = Method("evaluate", "XPathExpression");
    if !is_a(cx, rt, call.this, "XPathExpression") {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    let context = context_node(cx, rt, call.arg(0), m, 1)?;
    let source = cx.slot_get(rt, call.this, "source")?;
    let source = to_str(cx, rt, source)?;
    let map = cx.slot_get(rt, call.this, "namespaces")?;
    let mut spaces = Vec::new();
    for name in rt.own_property_names(map).map_err(|e| cx.jerr(e))? {
        let uri = rt.get_property(map, &name).map_err(|e| cx.jerr(e))?;
        spaces.push((name, to_str(cx, rt, uri)?));
    }
    let e = parser::parse(&source, &mut |p| spaces.iter().find(|x| x.0 == p).map(|x| x.1.clone()));
    let Ok(e) = e else {
        return Err(dom_err(cx, rt, "SyntaxError", &m.message("The expression is no longer valid.")));
    };
    run(cx, rt, &e, context, call.arg(1), m)
}

/// Metodos que comparten `Document` y `XPathEvaluator`.
fn evaluator_members(c: Cls, interface: &'static str) -> Cls {
    c.method("createExpression", 1, move |cx, rt, call| create_expression(cx, rt, call, interface))
        .method("createNSResolver", 1, move |cx, rt, call| {
            if cx.node_of(rt, call.arg(0)).is_none() && attr_of(cx, rt, call.arg(0)).is_none() {
                return Err(cx.type_error(rt, &Method("createNSResolver", interface).message("parameter 1 is not of type 'Node'.")));
            }
            Ok(call.arg(0))
        })
        .method("evaluate", 2, move |cx, rt, call| evaluate(cx, rt, call, interface))
}

pub(crate) fn document_members(c: Cls) -> Cls {
    evaluator_members(c, "Document")
}

/// Tipo del resultado `this`.
fn result_type(cx: &Cx, rt: &mut Runtime, this: Value) -> Res<u16> {
    if !is_a(cx, rt, this, "XPathResult") {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    Ok(cx.slot_get(rt, this, "type")?.as_number().unwrap_or(0.0) as u16)
}

/// Un atributo de `XPathResult` que solo tienen algunos tipos.
fn read(c: Cls, name: &'static str, types: &'static [u16], not: &'static str) -> Cls {
    c.getter(name, move |cx, rt, call| {
        let kind = result_type(cx, rt, call.this)?;
        if !types.contains(&kind) {
            return Err(cx.type_error(rt, &format!("Failed to read the '{name}' property from 'XPathResult': The result type is not {not}.")));
        }
        let value = cx.slot_get(rt, call.this, "value")?;
        match name {
            "singleNodeValue" => {
                let first = rt.get_index(value, 0).map_err(|e| cx.jerr(e))?;
                Ok(if first.is_undefined() { Value::NULL } else { first })
            }
            "snapshotLength" => Ok(rt.get_property(value, "length").map_err(|e| cx.jerr(e))?),
            _ => Ok(value),
        }
    })
}

/// El documento cambio desde que se obtuvo el iterador.
fn mutated(cx: &Cx, rt: &mut Runtime, this: Value) -> Res<bool> {
    let version = cx.slot_get(rt, this, "version")?.as_number().unwrap_or(0.0);
    Ok(cx.doc().version() as f64 != version)
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let mut result = Cls::new(cx, "XPathResult").getter("resultType", |cx, rt, call| num(f64::from(result_type(cx, rt, call.this)?)));
    result = read(result, "numberValue", &[NUMBER], "a number");
    result = read(result, "stringValue", &[STRING], "a string");
    result = read(result, "booleanValue", &[BOOLEAN], "a boolean");
    result = read(result, "singleNodeValue", &[ANY_UNORDERED_NODE, FIRST_ORDERED_NODE], "a single node");
    result = result.getter("invalidIteratorState", |cx, rt, call| {
        let kind = result_type(cx, rt, call.this)?;
        Ok(Value::boolean(matches!(kind, UNORDERED_ITERATOR | ORDERED_ITERATOR) && mutated(cx, rt, call.this)?))
    });
    result = read(result, "snapshotLength", &[UNORDERED_SNAPSHOT, ORDERED_SNAPSHOT], "a snapshot");
    result = result
        .method("iterateNext", 0, |cx, rt, call| {
            let m = Method("iterateNext", "XPathResult");
            if !matches!(result_type(cx, rt, call.this)?, UNORDERED_ITERATOR | ORDERED_ITERATOR) {
                return Err(cx.type_error(rt, &m.message("The result type is not an iterator.")));
            }
            if mutated(cx, rt, call.this)? {
                return Err(dom_err(cx, rt, "InvalidStateError", &m.message("The document has mutated since the result was returned.")));
            }
            let next = cx.slot_get(rt, call.this, "next")?.as_number().unwrap_or(0.0);
            let value = cx.slot_get(rt, call.this, "value")?;
            let node = rt.get_index(value, next as u32).map_err(|e| cx.jerr(e))?;
            if node.is_undefined() {
                return Ok(Value::NULL);
            }
            cx.slot_set(rt, call.this, "next", Value::number(next + 1.0))?;
            Ok(node)
        })
        .method("snapshotItem", 1, |cx, rt, call| {
            let m = Method("snapshotItem", "XPathResult");
            if !matches!(result_type(cx, rt, call.this)?, UNORDERED_SNAPSHOT | ORDERED_SNAPSHOT) {
                return Err(cx.type_error(rt, &m.message("The result type is not a snapshot.")));
            }
            if call.args.is_empty() {
                return Err(cx.type_error(rt, &m.message("1 argument required, but only 0 present.")));
            }
            let i = to_i32(cx, rt, call.arg(0))? as u32;
            let value = cx.slot_get(rt, call.this, "value")?;
            let node = rt.get_index(value, i).map_err(|e| cx.jerr(e))?;
            Ok(if node.is_undefined() { Value::NULL } else { node })
        });
    let result = result.obj(rt, reg);
    constants(rt, result, &TYPES)?;
    Cls::new(cx, "XPathExpression").method("evaluate", 1, expression_evaluate).obj(rt, reg);
    let evaluator = Cls::new(cx, "XPathEvaluator").ctor(|cx, rt, call| {
        if call.new_target.is_none() {
            return Err(cx.type_error(rt, "Failed to construct 'XPathEvaluator': Please use the 'new' operator."));
        }
        cx.new_obj_for(rt, call, cx.c().get("XPathEvaluator"), ObjData::Plain)
    });
    evaluator_members(evaluator, "XPathEvaluator").obj(rt, reg);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use eval::Error;

    /// Trozos con los que se arman expresiones: validas unas pocas, casi todas rotas.
    const PIECES: [&str; 44] = [
        "/",
        "//",
        ".",
        "..",
        "@",
        "*",
        "::",
        "[",
        "]",
        "(",
        ")",
        ",",
        "|",
        "+",
        "-",
        "=",
        "!=",
        "<",
        ">=",
        " and ",
        " or ",
        " div ",
        " mod ",
        "a",
        "b",
        "id",
        "ancestor",
        "preceding",
        "following",
        "self",
        "node()",
        "text()",
        "count",
        "string",
        "position()",
        "last()",
        "concat",
        "substring",
        "1",
        "0",
        ".5",
        "'x'",
        "$v",
        "x:y",
    ];

    /// Generador determinista: las mismas expresiones en cada ejecucion.
    fn next(state: &mut u64) -> usize {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        (*state >> 3) as usize
    }

    #[test]
    fn random_expressions_neither_panic_nor_run_away() {
        let html = "<!DOCTYPE html><title>t</title><div id=a class=b><p>1<b>2</b><!--c--></p><p id=b>3</p></div><svg><a/></svg>";
        let doc = rsm_html::parse_document(html, rsm_html::ParserOptions::default());
        let nodes: Vec<NodeId> = doc.descendants(doc.root()).collect();
        let foreign = |_: NodeId| None;
        let (mut state, mut parsed, mut ran) = (0x2545_F491_4F6C_DD1D_u64, 0, 0);
        for _ in 0..200_000 {
            let source: String = (0..next(&mut state) % 14).map(|_| PIECES[next(&mut state) % PIECES.len()]).collect();
            let Ok(e) = parser::parse(&source, &mut |_| Some("urn:x".into())) else { continue };
            parsed += 1;
            // El presupuesto se corta tras unas pocas consultas, como el de un script.
            let mut polls = 0;
            let mut stopped = || {
                polls += 1;
                polls > 64
            };
            let tree = Tree { doc: &doc, html: true, foreign: &foreign, stopped: &mut stopped };
            let context = XNode::Tree(nodes[next(&mut state) % nodes.len()]);
            match eval::evaluate(tree, context, &e) {
                Ok(_) => ran += 1,
                Err(Error::Type | Error::Stopped | Error::TooBig) => {}
            }
        }
        assert!(parsed > 1000 && ran > 500, "{parsed} {ran}");
    }

    #[test]
    fn expensive_expressions_are_stopped() {
        let html = format!("<!DOCTYPE html>{}", "<i>x</i>".repeat(3000));
        let doc = rsm_html::parse_document(&html, rsm_html::ParserOptions::default());
        let foreign = |_: NodeId| None;
        for source in ["//i/preceding::i/following::i", "//i[count(//i[count(//i) > 1]) > 1]", "//i[. = //i and position() = 0]"] {
            let e = parser::parse(source, &mut |_| None).unwrap();
            let mut polls = 0;
            let mut stopped = || {
                polls += 1;
                polls > 100
            };
            let tree = Tree { doc: &doc, html: true, foreign: &foreign, stopped: &mut stopped };
            assert!(matches!(eval::evaluate(tree, XNode::Tree(doc.root()), &e), Err(Error::Stopped | Error::TooBig)), "{source}");
        }
    }
}
