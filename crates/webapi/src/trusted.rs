//! Trusted Types: `TrustedHTML`, `TrustedScript`, `TrustedScriptURL`, las politicas
//! (`TrustedTypePolicy`) y la fabrica `window.trustedTypes` (`TrustedTypePolicyFactory`).
//!
//! Los valores guardan su texto en Rust: no se pueden fabricar desde el script ni cambiar despues.
//! `eval` acepta un `TrustedScript` y ejecuta su texto (HostGetCodeForEval, como Chrome). La creacion
//! de politicas cumple la directiva `trusted-types` de la CSP (nombres, `'none'`,
//! `'allow-duplicates'`, `*`), con su aviso. Con `require-trusted-types-for 'script'`, los sumideros
//! piden un valor de su tipo: una cadena pasa por la politica `default` y, sin ella, avisa y (salvo
//! en las de solo aviso) lanza `TypeError`. El nucleo lo llama por sus enganches (`areas`).

use rsm_dom::Namespace;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::{Cls, Reg, boolean, is_callable, sv, to_str};
use rsm_webapi_core::csp::{Trusted, TrustedUse, report_sink, requires_trusted};
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::events::known_handler;
use rsm_webapi_core::obj::ObjData;
use std::rc::{Rc, Weak};

/// Tipo de un valor de confianza.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrustedKind {
    Html,
    Script,
    ScriptUrl,
}

impl From<Trusted> for TrustedKind {
    fn from(t: Trusted) -> TrustedKind {
        match t {
            Trusted::Html => TrustedKind::Html,
            Trusted::Script => TrustedKind::Script,
            Trusted::ScriptUrl => TrustedKind::ScriptUrl,
        }
    }
}

impl TrustedKind {
    fn class(self) -> &'static str {
        match self {
            TrustedKind::Html => "TrustedHTML",
            TrustedKind::Script => "TrustedScript",
            TrustedKind::ScriptUrl => "TrustedScriptURL",
        }
    }
    fn method(self) -> &'static str {
        match self {
            TrustedKind::Html => "createHTML",
            TrustedKind::Script => "createScript",
            TrustedKind::ScriptUrl => "createScriptURL",
        }
    }
}

/// Un valor de confianza: su tipo y su texto.
struct TrustedValue(TrustedKind, Rc<str>);

/// Estado de una politica: su nombre (las funciones del script van en sus ranuras privadas).
struct PolicyData {
    name: String,
}

/// Estado de la fabrica: nombres de las politicas creadas.
#[derive(Default)]
struct FactoryData {
    names: Vec<String>,
}

/// Estado de area de `v`, si es exactamente de tipo `T`.
fn data<T: 'static, R>(cx: &Cx, rt: &Runtime, v: Value, f: impl FnOnce(&T) -> R) -> Option<R> {
    let d = cx.obj_data(rt, v)?;
    cx.s.borrow().objs.get(d).and_then(ObjData::area::<T>).map(f)
}

const FACTORY_SLOT: &str = "trustedTypes";
const DEFAULT_SLOT: &str = "defaultPolicy";

/// Texto y tipo de un valor de confianza de esta ventana.
fn trusted_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<(TrustedKind, Rc<str>)> {
    data(cx, rt, v, |t: &TrustedValue| (t.0, t.1.clone()))
}

fn policy_name(cx: &Cx, rt: &Runtime, v: Value) -> Option<String> {
    data(cx, rt, v, |p: &PolicyData| p.name.clone())
}

fn new_trusted(cx: &Cx, rt: &mut Runtime, kind: TrustedKind, text: &str) -> HostResult {
    let c = cx.c().get(kind.class());
    cx.new_obj(rt, c, ObjData::area_new(TrustedValue(kind, Rc::from(text))))
}

/// El texto de `this`, que debe ser un valor de confianza del tipo `kind`.
fn this_text(cx: &Cx, rt: &mut Runtime, call: &CallInfo, kind: TrustedKind) -> HostResult {
    match trusted_of(cx, rt, call.this) {
        Some((k, s)) if k == kind => sv(rt, &s),
        _ => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

/// Crea un valor con la funcion `kind` de la politica `this` ("create a Trusted Type").
fn policy_create(cx: &Cx, rt: &mut Runtime, call: &CallInfo, kind: TrustedKind) -> HostResult {
    let Some(name) = policy_name(cx, rt, call.this) else {
        return Err(cx.type_error(rt, "Illegal invocation"));
    };
    let input = rsm_webapi_core::bind::arg_str(cx, rt, call, 0)?;
    let f = cx.slot_get(rt, call.this, kind.method())?;
    if !is_callable(rt, f) {
        return Err(cx.type_error(
            rt,
            &format!(
                "Failed to execute '{}' on 'TrustedTypePolicy': Policy {name}'s TrustedTypePolicyOptions did not specify a '{}' member.",
                kind.method(),
                kind.method()
            ),
        ));
    }
    let mut args = vec![rt.string(&input)?];
    args.extend(call.args.iter().skip(1).copied());
    let r = rsm_webapi_core::bind::call(cx, rt, f, Value::UNDEFINED, &args)?;
    let text = if r.is_nullish() { String::new() } else { rsm_webapi_core::bind::to_str(cx, rt, r)? };
    new_trusted(cx, rt, kind, &text)
}

/// La fabrica de esta ventana (se crea al pedirla).
fn factory(cx: &Cx, rt: &mut Runtime) -> HostResult {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, FACTORY_SLOT)?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("TrustedTypePolicyFactory");
    let o = cx.new_obj(rt, c, ObjData::area_new(FactoryData::default()))?;
    cx.slot_set(rt, g, FACTORY_SLOT, o)?;
    Ok(o)
}

/// Nombres de politica que se han creado ya en esta fabrica.
fn factory_names(cx: &Cx, rt: &Runtime, f: Value) -> Option<Vec<String>> {
    data(cx, rt, f, |fd: &FactoryData| fd.names.clone())
}

/// Si la directiva `trusted-types` de una politica deja crear la politica `name` (con las ya
/// creadas `created`): sin la directiva, si.
fn policy_name_allowed(list: Option<&[String]>, name: &str, created: &[String]) -> bool {
    let Some(list) = list else { return true };
    let tokens: Vec<&str> = list.iter().map(String::as_str).collect();
    if tokens.iter().any(|t| t.eq_ignore_ascii_case("'none'")) && tokens.len() == 1 || tokens.is_empty() {
        return false;
    }
    let dup = created.iter().any(|c| c == name);
    if dup && !tokens.iter().any(|t| t.eq_ignore_ascii_case("'allow-duplicates'")) {
        return false;
    }
    tokens.iter().any(|t| *t == name || *t == "*")
}

fn create_policy(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    rsm_webapi_core::bind::need(cx, rt, call, 1, "createPolicy")?;
    let name = rsm_webapi_core::bind::arg_str(cx, rt, call, 0)?;
    let created = factory_names(cx, rt, call.this).ok_or_else(|| cx.type_error(rt, "Illegal invocation"))?;
    let mark = rsm_webapi_core::csp::mark(cx);
    let allowed = rsm_webapi_core::csp::check_sample(cx, "trusted-types", "trusted-types-policy", &name, |p| {
        policy_name_allowed(p.effective(&["trusted-types"]), &name, &created)
    });
    rsm_webapi_core::csp::locate(cx, rt, mark);
    if !allowed {
        return Err(cx.type_error(rt, &format!("Failed to execute 'createPolicy' on 'TrustedTypePolicyFactory': Policy \"{name}\" disallowed.")));
    }
    let g = rt.global_object();
    if name == "default" && cx.slot_get(rt, g, DEFAULT_SLOT)?.is_object() {
        return Err(cx.type_error(rt, "Failed to execute 'createPolicy' on 'TrustedTypePolicyFactory': Policy \"default\" already exists."));
    }
    // TrustedTypePolicyOptions: cada miembro, si esta, debe ser invocable.
    let opts = call.arg(1);
    let mut fns = Vec::new();
    for kind in [TrustedKind::Html, TrustedKind::Script, TrustedKind::ScriptUrl] {
        let f = if opts.is_nullish() { Value::UNDEFINED } else { rsm_webapi_core::bind::dict_get(cx, rt, opts, kind.method())? };
        if !f.is_undefined() && !is_callable(rt, f) {
            return Err(cx.type_error(
                rt,
                &format!("Failed to execute 'createPolicy' on 'TrustedTypePolicyFactory': Failed to read the '{}' property from 'TrustedTypePolicyOptions': The provided value is not a function.", kind.method()),
            ));
        }
        fns.push((kind, f));
    }
    let c = cx.c().get("TrustedTypePolicy");
    let p = cx.new_obj(rt, c, ObjData::area_new(PolicyData { name: name.clone() }))?;
    for (kind, f) in fns {
        cx.slot_set(rt, p, kind.method(), f)?;
    }
    if let Some(d) = cx.obj_data(rt, call.this)
        && let Some(fd) = cx.s.borrow_mut().objs.get_mut(d).and_then(ObjData::area_mut::<FactoryData>)
    {
        fd.names.push(name.clone());
    }
    if name == "default" {
        cx.slot_set(rt, g, DEFAULT_SLOT, p)?;
    }
    Ok(p)
}

fn is_kind(cx: &Cx, rt: &mut Runtime, call: &CallInfo, kind: TrustedKind) -> HostResult {
    boolean(trusted_of(cx, rt, call.arg(0)).is_some_and(|(k, _)| k == kind))
}

const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
const SVG_NS: &str = "http://www.w3.org/2000/svg";
const MATHML_NS: &str = "http://www.w3.org/1998/Math/MathML";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";

/// `getAttributeType`: los nombres pasan a minusculas; el espacio de nombres del elemento es HTML
/// si no se da.
fn attribute_type(tag: &str, attr: &str, el_ns: Option<&str>, attr_ns: Option<&str>) -> Option<&'static str> {
    exact_attribute_type(&tag.to_ascii_lowercase(), &attr.to_ascii_lowercase(), el_ns, attr_ns)
}

/// La tabla del estandar con los nombres tal cual, como se comprueban al escribir en el DOM:
/// `setAttributeNS(null, "SRC", ...)` crea un atributo que no es `src`.
fn exact_attribute_type(tag: &str, attr: &str, el_ns: Option<&str>, attr_ns: Option<&str>) -> Option<&'static str> {
    let el_ns = el_ns.filter(|n| !n.is_empty()).unwrap_or(HTML_NS);
    let attr_ns = attr_ns.filter(|n| !n.is_empty());
    if attr_ns.is_none() && attr.strip_prefix("on").is_some_and(known_handler) && [HTML_NS, SVG_NS, MATHML_NS].contains(&el_ns) {
        return Some("TrustedScript");
    }
    match (el_ns, tag, attr_ns, attr) {
        (HTML_NS, "iframe", None, "srcdoc") => Some("TrustedHTML"),
        (HTML_NS, "script", None, "src") => Some("TrustedScriptURL"),
        (SVG_NS, "script", None, "href") | (SVG_NS, "script", Some(XLINK_NS), "href") => Some("TrustedScriptURL"),
        _ => None,
    }
}

/// `getPropertyType` (tabla del estandar).
fn property_type(tag: &str, prop: &str, el_ns: Option<&str>) -> Option<&'static str> {
    let tag = tag.to_ascii_lowercase();
    let el_ns = el_ns.filter(|n| !n.is_empty()).unwrap_or(HTML_NS);
    if el_ns == HTML_NS {
        match (tag.as_str(), prop) {
            ("iframe", "srcdoc") => return Some("TrustedHTML"),
            ("script", "innerText" | "textContent" | "text") => return Some("TrustedScript"),
            ("script", "src") => return Some("TrustedScriptURL"),
            _ => {}
        }
    }
    matches!(prop, "innerHTML" | "outerHTML").then_some("TrustedHTML")
}

fn type_or_null(rt: &mut Runtime, t: Option<&str>) -> HostResult {
    match t {
        Some(t) => sv(rt, t),
        None => Ok(Value::NULL),
    }
}

fn opt_ns(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<String>> {
    if v.is_nullish() { Ok(None) } else { rsm_webapi_core::bind::to_str(cx, rt, v).map(Some) }
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    for kind in [TrustedKind::Html, TrustedKind::Script, TrustedKind::ScriptUrl] {
        Cls::new(cx, kind.class())
            .method("toString", 0, move |cx, rt, call| this_text(cx, rt, call, kind))
            .method("toJSON", 0, move |cx, rt, call| this_text(cx, rt, call, kind))
            .obj(rt, reg);
    }
    Cls::new(cx, "TrustedTypePolicy")
        .getter("name", |cx, rt, call| match policy_name(cx, rt, call.this) {
            Some(n) => sv(rt, &n),
            None => Err(cx.type_error(rt, "Illegal invocation")),
        })
        .method("createHTML", 1, |cx, rt, call| policy_create(cx, rt, call, TrustedKind::Html))
        .method("createScript", 1, |cx, rt, call| policy_create(cx, rt, call, TrustedKind::Script))
        .method("createScriptURL", 1, |cx, rt, call| policy_create(cx, rt, call, TrustedKind::ScriptUrl))
        .obj(rt, reg);
    Cls::new(cx, "TrustedTypePolicyFactory")
        .method("createPolicy", 1, create_policy)
        .method("isHTML", 1, |cx, rt, call| is_kind(cx, rt, call, TrustedKind::Html))
        .method("isScript", 1, |cx, rt, call| is_kind(cx, rt, call, TrustedKind::Script))
        .method("isScriptURL", 1, |cx, rt, call| is_kind(cx, rt, call, TrustedKind::ScriptUrl))
        .getter("emptyHTML", |cx, rt, _| empty(cx, rt, TrustedKind::Html, "emptyHTML"))
        .getter("emptyScript", |cx, rt, _| empty(cx, rt, TrustedKind::Script, "emptyScript"))
        .getter("defaultPolicy", |cx, rt, _| {
            let g = rt.global_object();
            let p = cx.slot_get(rt, g, DEFAULT_SLOT)?;
            Ok(if p.is_object() { p } else { Value::NULL })
        })
        .method("getAttributeType", 2, |cx, rt, call| {
            rsm_webapi_core::bind::need(cx, rt, call, 2, "getAttributeType")?;
            let tag = rsm_webapi_core::bind::arg_str(cx, rt, call, 0)?;
            let attr = rsm_webapi_core::bind::arg_str(cx, rt, call, 1)?;
            let el_ns = opt_ns(cx, rt, call.arg(2))?;
            let attr_ns = opt_ns(cx, rt, call.arg(3))?;
            type_or_null(rt, attribute_type(&tag, &attr, el_ns.as_deref(), attr_ns.as_deref()))
        })
        .method("getPropertyType", 2, |cx, rt, call| {
            rsm_webapi_core::bind::need(cx, rt, call, 2, "getPropertyType")?;
            let tag = rsm_webapi_core::bind::arg_str(cx, rt, call, 0)?;
            let prop = rsm_webapi_core::bind::arg_str(cx, rt, call, 1)?;
            let el_ns = opt_ns(cx, rt, call.arg(2))?;
            type_or_null(rt, property_type(&tag, &prop, el_ns.as_deref()))
        })
        .obj(rt, reg);
    // Cada ventana y cada worker pasa por aqui al registrar sus clases, con su realm activo.
    crate::eval_csp::install(cx, rt);
    // Un enganche por runtime, puesto por la primera ventana: ver [`code_for_eval`].
    if rt.code_for_eval_hook().is_none() {
        rt.set_code_for_eval(code_for_eval(cx));
    }
    Ok(())
}

/// Texto y tipo de un valor de confianza de cualquier ventana del runtime (documentos en blanco de
/// sus marcos, el resto del agente): se busca en la duena de su realm.
fn any_trusted(cx: &Cx, rt: &mut Runtime, v: Value) -> Option<(TrustedKind, Rc<str>)> {
    trusted_of(cx, rt, v).or_else(|| rsm_webapi_core::blank::owner_of(cx, rt, v).and_then(|(owner, _)| trusted_of(&owner, rt, v)))
}

/// "get trusted type compliant string": el texto con que `v` entra en el sumidero `sink`.
fn compliant(cx: &Cx, rt: &mut Runtime, v: Value, kind: TrustedKind, sink: &str) -> Res<String> {
    if let Some((k, s)) = any_trusted(cx, rt, v)
        && k == kind
    {
        return Ok(s.to_string());
    }
    let input = to_str(cx, rt, v)?;
    if !requires_trusted(cx) {
        return Ok(input);
    }
    let g = rt.global_object();
    let policy = cx.slot_get(rt, g, DEFAULT_SLOT)?;
    let mut failed = "";
    if policy.is_object() {
        let f = cx.slot_get(rt, policy, kind.method())?;
        if is_callable(rt, f) {
            let args = [rt.string(&input)?, rt.string(kind.class())?, rt.string(sink)?];
            let out = rsm_webapi_core::bind::call(cx, rt, f, Value::UNDEFINED, &args)?;
            if !out.is_nullish() {
                return to_str(cx, rt, out);
            }
            failed = " and the 'default' policy failed to execute";
        }
    }
    let mark = rsm_webapi_core::csp::mark(cx);
    let refuse = report_sink(cx, sink, &input);
    rsm_webapi_core::csp::locate(cx, rt, mark);
    if !refuse {
        return Ok(input);
    }
    Err(cx.type_error(rt, &refused(sink, kind, failed)))
}

/// El mensaje del `TypeError` de un sumidero (`Interfaz miembro`), como los de Chrome.
fn refused(sink: &str, kind: TrustedKind, failed: &str) -> String {
    const METHODS: &[&str] = &[
        "createContextualFragment",
        "execCommand",
        "importScripts",
        "insertAdjacentHTML",
        "parseFromString",
        "parseHTMLUnsafe",
        "setHTMLUnsafe",
        "setInterval",
        "setTimeout",
        "write",
        "writeln",
    ];
    let (interface, member) = sink.split_once(' ').unwrap_or(("", sink));
    let what = if member == "constructor" {
        format!("Failed to construct '{interface}'")
    } else if METHODS.contains(&member) {
        format!("Failed to execute '{member}' on '{interface}'")
    } else {
        format!("Failed to set the '{member}' property on '{interface}'")
    };
    format!("{what}: This document requires '{}' assignment{failed}.", kind.class())
}

/// Tipo y nombre del sumidero del atributo, si lo es.
fn attribute_sink(tag: &str, attr: &str, el_ns: &str, attr_ns: Option<&str>) -> Option<(TrustedKind, String)> {
    let kind = match exact_attribute_type(tag, attr, Some(el_ns), attr_ns)? {
        "TrustedHTML" => TrustedKind::Html,
        "TrustedScriptURL" => TrustedKind::ScriptUrl,
        _ => TrustedKind::Script,
    };
    let interface = match kind {
        TrustedKind::Script => "Element",
        TrustedKind::Html => "HTMLIFrameElement",
        TrustedKind::ScriptUrl if el_ns == SVG_NS => "SVGScriptElement",
        TrustedKind::ScriptUrl => "HTMLScriptElement",
    };
    Some((kind, format!("{interface} {attr}")))
}

/// El enganche del nucleo (`Areas::trusted_value`).
pub(crate) fn value(cx: &Cx, rt: &mut Runtime, v: Value, what: TrustedUse) -> Res<Option<String>> {
    match what {
        TrustedUse::Peek(kind) => {
            let kind = TrustedKind::from(kind);
            Ok(any_trusted(cx, rt, v).filter(|t| t.0 == kind).map(|t| t.1.to_string()))
        }
        TrustedUse::Sink(kind, sink) => compliant(cx, rt, v, kind.into(), sink).map(Some),
        TrustedUse::Attribute(n, ns, local) => {
            let found = cx.doc().element(n).and_then(|e| {
                let el_ns = match e.namespace {
                    Namespace::Html => HTML_NS,
                    Namespace::Svg => SVG_NS,
                    Namespace::MathMl => MATHML_NS,
                    _ => return None,
                };
                attribute_sink(&e.name.as_str(), local, el_ns, ns)
            });
            match found {
                Some((kind, sink)) => compliant(cx, rt, v, kind, &sink).map(Some),
                None => Ok(None),
            }
        }
    }
}

/// `eval(trustedScript)` ejecuta su texto, visto desde `cx`: los valores de otras ventanas del
/// runtime (documentos en blanco de sus marcos, el resto del agente) se buscan en la duena de su
/// realm. En un runtime compartido se pone el de la ventana que lo tiene prestado.
pub(crate) fn code_for_eval(cx: &Rc<Cx>) -> rsm_js::CodeForEval {
    let weak: Weak<Cx> = Rc::downgrade(cx);
    Rc::new(move |rt, v| {
        let cx = weak.upgrade()?;
        match any_trusted(&cx, rt, v) {
            Some((TrustedKind::Script, s)) => rt.string(&s).ok(),
            _ => None,
        }
    })
}

/// `emptyHTML` y `emptyScript`: siempre el mismo objeto en cada ventana.
fn empty(cx: &Cx, rt: &mut Runtime, kind: TrustedKind, key: &'static str) -> HostResult {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, key)?;
    if v.is_object() {
        return Ok(v);
    }
    let o = new_trusted(cx, rt, kind, "")?;
    cx.slot_set(rt, g, key, o)?;
    Ok(o)
}

/// Getter de `trustedTypes` en el global.
pub(crate) fn trusted_types(cx: &Cx, rt: &mut Runtime, _: &CallInfo) -> HostResult {
    factory(cx, rt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn csp_policy_names() {
        assert!(policy_name_allowed(None, "x", &[]));
        assert!(policy_name_allowed(Some(&l(&["a", "b"])), "a", &[]));
        assert!(!policy_name_allowed(Some(&l(&["a", "b"])), "c", &[]));
        assert!(policy_name_allowed(Some(&l(&["*"])), "c", &[]));
        assert!(!policy_name_allowed(Some(&l(&["'none'"])), "a", &[]));
        assert!(!policy_name_allowed(Some(&l(&[])), "a", &[]));
        assert!(!policy_name_allowed(Some(&l(&["a"])), "a", &l(&["a"])));
        assert!(policy_name_allowed(Some(&l(&["a", "'allow-duplicates'"])), "a", &l(&["a"])));
    }

    #[test]
    fn attribute_and_property_types() {
        assert_eq!(attribute_type("IFRAME", "SRCDOC", None, None), Some("TrustedHTML"));
        assert_eq!(attribute_type("script", "src", None, None), Some("TrustedScriptURL"));
        assert_eq!(attribute_type("div", "onclick", None, None), Some("TrustedScript"));
        assert_eq!(attribute_type("script", "href", Some(SVG_NS), Some(XLINK_NS)), Some("TrustedScriptURL"));
        assert_eq!(attribute_type("div", "title", None, None), None);
        assert_eq!(property_type("div", "innerHTML", None), Some("TrustedHTML"));
        assert_eq!(property_type("script", "text", None), Some("TrustedScript"));
        assert_eq!(property_type("script", "src", None), Some("TrustedScriptURL"));
        assert_eq!(property_type("div", "textContent", None), None);
    }
}
