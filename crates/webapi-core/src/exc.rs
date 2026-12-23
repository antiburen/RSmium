//! `DOMException` y `QuotaExceededError`, que hereda de el.

use crate::bind::{Cls, Reg, dict_num, opt_str, sv};
use crate::cx::{Cx, Res};
use crate::obj::ObjData;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::rc::Rc;

const QUOTA: &str = "QuotaExceededError";

const CODES: &[(&str, u16)] = &[
    ("IndexSizeError", 1),
    ("HierarchyRequestError", 3),
    ("WrongDocumentError", 4),
    ("InvalidCharacterError", 5),
    ("NoModificationAllowedError", 7),
    ("NotFoundError", 8),
    ("NotSupportedError", 9),
    ("InUseAttributeError", 10),
    ("InvalidStateError", 11),
    ("SyntaxError", 12),
    ("InvalidModificationError", 13),
    ("NamespaceError", 14),
    ("InvalidAccessError", 15),
    ("TypeMismatchError", 17),
    ("SecurityError", 18),
    ("NetworkError", 19),
    ("AbortError", 20),
    ("URLMismatchError", 21),
    ("QuotaExceededError", 22),
    ("TimeoutError", 23),
    ("InvalidNodeTypeError", 24),
    ("DataCloneError", 25),
];

fn code_of(name: &str) -> u16 {
    CODES.iter().find(|c| c.0 == name).map_or(0, |c| c.1)
}

/// Crea un `DOMException` listo para lanzarse; con el nombre `QuotaExceededError`, el de esa
/// interfaz, sin `quota` ni `requested`.
#[doc(hidden)] // interno de rsm-webapi
pub fn dom_err(cx: &Cx, rt: &mut Runtime, name: &str, msg: &str) -> Value {
    let quota = (name == QUOTA).then(|| Box::new([None; 2]));
    let c = cx.c().get(if quota.is_some() { QUOTA } else { "DOMException" });
    match cx.new_obj(rt, c, ObjData::DomException { name: name.into(), message: msg.to_string(), quota }) {
        Ok(v) => with_stack(rt, v, name, msg),
        Err(e) => e,
    }
}

/// `stack` propia, como la de los errores de JS y las `DOMException` de Chrome: la consola la
/// muestra y las paginas la registran.
fn with_stack(rt: &mut Runtime, v: Value, name: &str, msg: &str) -> Value {
    let head = if msg.is_empty() { name.to_string() } else { format!("{name}: {}", msg.chars().take(4096).collect::<String>()) };
    let trace = rt.stack_trace();
    let s = format!("{head}\n{trace}");
    if let Ok(s) = rt.string(s.trim_end()) {
        let _ = rt.define_property(v, "stack", s, false);
    }
    v
}

fn data(cx: &Cx, rt: &Runtime, v: Value) -> Option<(Rc<str>, String)> {
    let d = cx.obj_data(rt, v)?;
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::DomException { name, message, .. }) => Some((name.clone(), message.clone())),
        _ => None,
    }
}

/// `quota` (`which` 0) o `requested` (1) de un `QuotaExceededError`.
fn quota_member(cx: &Cx, rt: &mut Runtime, this: Value, which: usize) -> HostResult {
    let found = cx.obj_data(rt, this).and_then(|d| match cx.s.borrow().objs.get(d) {
        Some(ObjData::DomException { quota: Some(q), .. }) => Some(q[which]),
        _ => None,
    });
    match found {
        Some(v) => Ok(v.map_or(Value::NULL, Value::number)),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

/// `new QuotaExceededError(message, {quota, requested})`, como Chrome 159: los numeros tienen que
/// ser finitos, y no se rechazan los negativos ni un `requested` menor que `quota`.
fn quota_ctor(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let message = opt_str(cx, rt, call.arg(0))?.unwrap_or_default();
    let options = call.arg(1);
    if !options.is_nullish() && !options.is_object() {
        return Err(cx.type_error(rt, "Failed to construct 'QuotaExceededError': The provided value is not of type 'QuotaExceededErrorOptions'."));
    }
    let mut quota = [None; 2];
    for (slot, key) in quota.iter_mut().zip(["quota", "requested"]) {
        *slot = dict_num(cx, rt, options, key)?;
        if slot.is_some_and(|n| !n.is_finite()) {
            let m = format!(
                "Failed to construct 'QuotaExceededError': Failed to read the '{key}' property from 'QuotaExceededErrorOptions': The provided double value is non-finite."
            );
            return Err(cx.type_error(rt, &m));
        }
    }
    let c = cx.c().get(QUOTA);
    cx.new_obj_for(rt, call, c, ObjData::DomException { name: QUOTA.into(), message, quota: Some(Box::new(quota)) })
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let mut cls = Cls::new(cx, "DOMException")
        .ctor(|cx, rt, call| {
            let message = opt_str(cx, rt, call.arg(0))?.unwrap_or_default();
            let name = opt_str(cx, rt, call.arg(1))?.unwrap_or_else(|| "Error".into());
            let c = cx.c().get("DOMException");
            let head = (name.clone(), message.clone());
            let v = cx.new_obj_for(rt, call, c, ObjData::DomException { name: name.into(), message, quota: None })?;
            Ok(with_stack(rt, v, &head.0, &head.1))
        })
        .getter("name", |cx, rt, call| {
            let n = data(cx, rt, call.this).map(|x| x.0).unwrap_or_else(|| "Error".into());
            sv(rt, &n)
        })
        .getter("message", |cx, rt, call| {
            let m = data(cx, rt, call.this).map(|x| x.1).unwrap_or_default();
            sv(rt, &m)
        })
        .getter("code", |cx, rt, call| Ok(Value::number(data(cx, rt, call.this).map_or(0, |x| code_of(&x.0)) as f64)));
    cls = cls.method("toString", 0, |cx, rt, call| {
        let (n, m) = data(cx, rt, call.this).unwrap_or_else(|| ("Error".into(), String::new()));
        sv(rt, &if m.is_empty() { n.to_string() } else { format!("{n}: {m}") })
    });
    cls.b = cls.b.error_data();
    let id = cls.obj(rt, reg);
    let ctor = rt.class_constructor(id);
    let proto = rt.class_prototype(id);
    for (name, code) in CODES {
        let cname = constant_name(name);
        rt.define_constant(ctor, &cname, Value::number(*code as f64)).map_err(|e| e.value)?;
        rt.define_constant(proto, &cname, Value::number(*code as f64)).map_err(|e| e.value)?;
    }
    // WebIDL: `DOMException.prototype` hereda de `Error.prototype`.
    let global = rt.global_object();
    let get = |rt: &mut Runtime, o: Value, name: &str| rt.get_property(o, name).map_err(|e| cx.jerr(e));
    let error = get(rt, global, "Error")?;
    let error = get(rt, error, "prototype")?;
    let object = get(rt, global, "Object")?;
    let set = get(rt, object, "setPrototypeOf")?;
    crate::bind::call(cx, rt, set, object, &[proto, error])?;
    let mut cls = Cls::new(cx, QUOTA)
        .parent(id)
        .ctor(quota_ctor)
        .getter("quota", |cx, rt, call| quota_member(cx, rt, call.this, 0))
        .getter("requested", |cx, rt, call| quota_member(cx, rt, call.this, 1));
    cls.b = cls.b.error_data();
    cls.obj(rt, reg);
    Ok(())
}

/// `HierarchyRequestError` -> `HIERARCHY_REQUEST_ERR`.
fn constant_name(name: &str) -> String {
    let base = name.trim_end_matches("Error");
    let mut out = String::new();
    for (i, c) in base.chars().enumerate() {
        if c.is_ascii_uppercase() && i > 0 {
            out.push('_');
        }
        out.push(c.to_ascii_uppercase());
    }
    match name {
        "IndexSizeError" => "INDEX_SIZE_ERR".into(),
        "QuotaExceededError" => "QUOTA_EXCEEDED_ERR".into(),
        "URLMismatchError" => "URL_MISMATCH_ERR".into(),
        _ => out + "_ERR",
    }
}
