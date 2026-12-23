//! `DOMException` y `QuotaExceededError`, que hereda de el.

use crate::bind::{Cls, Reg, dict_num, opt_str, sv};
use crate::cx::{Cx, Res};
use crate::obj::ObjData;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::rc::Rc;

const QUOTA: &str = "QuotaExceededError";

/// Constantes de `DOMException`, en el orden de sus codigos (1, 2, ...), con el nombre de error al
/// que dan codigo; las que no lo tienen ya no las lanza nadie.
const CODES: &[(&str, Option<&str>)] = &[
    ("INDEX_SIZE_ERR", Some("IndexSizeError")),
    ("DOMSTRING_SIZE_ERR", None),
    ("HIERARCHY_REQUEST_ERR", Some("HierarchyRequestError")),
    ("WRONG_DOCUMENT_ERR", Some("WrongDocumentError")),
    ("INVALID_CHARACTER_ERR", Some("InvalidCharacterError")),
    ("NO_DATA_ALLOWED_ERR", None),
    ("NO_MODIFICATION_ALLOWED_ERR", Some("NoModificationAllowedError")),
    ("NOT_FOUND_ERR", Some("NotFoundError")),
    ("NOT_SUPPORTED_ERR", Some("NotSupportedError")),
    ("INUSE_ATTRIBUTE_ERR", Some("InUseAttributeError")),
    ("INVALID_STATE_ERR", Some("InvalidStateError")),
    ("SYNTAX_ERR", Some("SyntaxError")),
    ("INVALID_MODIFICATION_ERR", Some("InvalidModificationError")),
    ("NAMESPACE_ERR", Some("NamespaceError")),
    ("INVALID_ACCESS_ERR", Some("InvalidAccessError")),
    ("VALIDATION_ERR", None),
    ("TYPE_MISMATCH_ERR", Some("TypeMismatchError")),
    ("SECURITY_ERR", Some("SecurityError")),
    ("NETWORK_ERR", Some("NetworkError")),
    ("ABORT_ERR", Some("AbortError")),
    ("URL_MISMATCH_ERR", Some("URLMismatchError")),
    ("QUOTA_EXCEEDED_ERR", Some(QUOTA)),
    ("TIMEOUT_ERR", Some("TimeoutError")),
    ("INVALID_NODE_TYPE_ERR", Some("InvalidNodeTypeError")),
    ("DATA_CLONE_ERR", Some("DataCloneError")),
];

fn code_of(name: &str) -> u16 {
    CODES.iter().position(|c| c.1 == Some(name)).map_or(0, |i| i as u16 + 1)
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

/// Lo que guarda un `DOMException`: nombre, mensaje y, si es un `QuotaExceededError`, sus numeros.
type Data = (Rc<str>, String, Option<[Option<f64>; 2]>);

fn data(cx: &Cx, rt: &Runtime, v: Value) -> Option<Data> {
    let d = cx.obj_data(rt, v)?;
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::DomException { name, message, quota }) => Some((name.clone(), message.clone(), quota.as_deref().copied())),
        _ => None,
    }
}

/// Como [`data`], tambien de otro realm de la pagina.
fn any_data(cx: &Rc<Cx>, rt: &mut Runtime, v: Value) -> Res<Option<Data>> {
    let mut found = None;
    if rt.host_data(v).is_some() {
        crate::blank::as_owner(cx, rt, v, |cx, rt| {
            found = data(cx, rt, v);
            Ok(Value::UNDEFINED)
        })?;
    }
    Ok(found)
}

/// Si `v` es un `DOMException` (o un `QuotaExceededError`) de verdad, diga lo que diga su
/// etiqueta.
pub(crate) fn is_exception(cx: &Rc<Cx>, rt: &mut Runtime, v: Value) -> bool {
    matches!(any_data(cx, rt, v), Ok(Some(_)))
}

/// Los datos que copian `structuredClone` y los mensajes, los guardados y no lo que digan sus
/// propiedades, que la pagina puede cambiar: `[nombre, mensaje]`, o `[null, mensaje, quota,
/// requested]` de un `QuotaExceededError`; `undefined` si `v` no es ni uno ni otro.
pub(crate) fn clone_record(cx: &Rc<Cx>, rt: &mut Runtime, v: Value) -> HostResult {
    let Some((name, message, quota)) = any_data(cx, rt, v)? else { return Ok(Value::UNDEFINED) };
    let message = rt.string(&message)?;
    let keep = rt.root(message);
    let out = match quota {
        Some(q) => {
            let [quota, requested] = q.map(|n| n.map_or(Value::NULL, Value::number));
            rt.array(&[Value::NULL, message, quota, requested])?
        }
        None => {
            let name = rt.string(&name)?;
            let keep_name = rt.root(name);
            let out = rt.array(&[name, message])?;
            drop(keep_name);
            out
        }
    };
    drop(keep);
    Ok(out)
}

/// El `this` de un atributo de `DOMException`.
fn this_data(cx: &Cx, rt: &mut Runtime, this: Value) -> Res<Data> {
    match data(cx, rt, this) {
        Some(x) => Ok(x),
        None => Err(cx.type_error(rt, "Illegal invocation")),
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
        .getter("code", |cx, rt, call| {
            let x = this_data(cx, rt, call.this)?;
            Ok(Value::number(code_of(&x.0) as f64))
        })
        .getter("name", |cx, rt, call| {
            let x = this_data(cx, rt, call.this)?;
            sv(rt, &x.0)
        })
        .getter("message", |cx, rt, call| {
            let x = this_data(cx, rt, call.this)?;
            sv(rt, &x.1)
        });
    cls.b = cls.b.error_data();
    let id = cls.obj(rt, reg);
    let ctor = rt.class_constructor(id);
    let proto = rt.class_prototype(id);
    for (i, (constant, _)) in CODES.iter().enumerate() {
        let code = Value::number((i + 1) as f64);
        rt.define_constant(ctor, constant, code).map_err(|e| e.value)?;
        rt.define_constant(proto, constant, code).map_err(|e| e.value)?;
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
