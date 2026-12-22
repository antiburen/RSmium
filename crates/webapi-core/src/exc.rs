//! `DOMException`.

use crate::bind::{Cls, Reg, opt_str, sv};
use crate::cx::{Cx, Res};
use crate::obj::ObjData;
use rsm_js::{Runtime, Value};
use std::rc::Rc;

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

/// Crea un `DOMException` listo para lanzarse.
#[doc(hidden)] // interno de rsm-webapi
pub fn dom_err(cx: &Cx, rt: &mut Runtime, name: &str, msg: &str) -> Value {
    let c = cx.c().get("DOMException");
    match cx.new_obj(rt, c, ObjData::DomException { name: name.into(), message: msg.to_string() }) {
        Ok(v) => v,
        Err(e) => e,
    }
}

fn data(cx: &Cx, rt: &Runtime, v: Value) -> Option<(Rc<str>, String)> {
    let d = cx.obj_data(rt, v)?;
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::DomException { name, message }) => Some((name.clone(), message.clone())),
        _ => None,
    }
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let mut cls = Cls::new(cx, "DOMException")
        .ctor(|cx, rt, call| {
            let message = opt_str(cx, rt, call.arg(0))?.unwrap_or_default();
            let name = opt_str(cx, rt, call.arg(1))?.unwrap_or_else(|| "Error".into());
            let c = cx.c().get("DOMException");
            cx.new_obj_for(rt, call, c, ObjData::DomException { name: name.into(), message })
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
        rt.define_property(ctor, &cname, Value::number(*code as f64), true).map_err(|e| e.value)?;
        rt.define_property(proto, &cname, Value::number(*code as f64), true).map_err(|e| e.value)?;
    }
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
