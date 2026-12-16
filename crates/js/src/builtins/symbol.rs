//! Symbol.

use super::*;

fn symbol_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if !a.new_target.is_empty() {
        return Err(rt.type_err("Symbol is not a constructor"));
    }
    let d = rt.arg(&a, 0);
    let desc = if d.is_undefined() { None } else { Some(rt.to_str_id(d)?) };
    Ok(rt.new_symbol(desc, false))
}
fn symbol_for(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = rt.to_str(rt.arg(&a, 0))?;
    let key = rt.heap.intern(s);
    if let Some(&s) = rt.sym_registry.get(&key) {
        return Ok(Value::sym(s));
    }
    let v = rt.new_symbol(Some(key), false);
    if let V::Sym(s) = v.v() {
        rt.heap.syms.items[s.0 as usize].registered = true;
        rt.sym_registry.insert(key, s);
    }
    Ok(v)
}
fn symbol_key_for(rt: &mut Runtime, a: Args) -> Res<Value> {
    let V::Sym(s) = rt.arg(&a, 0).v() else { return Err(rt.type_err("Symbol.keyFor requires a symbol")) };
    let d = &rt.heap.syms.items[s.0 as usize];
    Ok(match d.desc {
        Some(k) if d.registered => Value::str(k),
        _ => Value::UNDEFINED,
    })
}
fn this_symbol(rt: &mut Runtime, v: Value) -> Res<SymId> {
    match v.v() {
        V::Sym(s) => Ok(s),
        V::Obj(o) => match rt.heap.obj(o).kind {
            Kind::Prim(p) if p.is_symbol() => this_symbol(rt, p),
            _ => Err(rt.type_err("not a symbol")),
        },
        _ => Err(rt.type_err("not a symbol")),
    }
}
pub(crate) fn symbol_descriptive(rt: &mut Runtime, s: SymId) -> Res<Value> {
    let d = rt.heap.syms.items[s.0 as usize].desc;
    let mut b = StrBuf::new();
    b.push_ascii("Symbol(");
    if let Some(d) = d {
        b.push_str(&rt.s(d));
    }
    b.push_ascii(")");
    rt.finish_buf(b)
}
fn symbol_to_string(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = this_symbol(rt, a.this)?;
    symbol_descriptive(rt, s)
}
fn symbol_value_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    Ok(Value::sym(this_symbol(rt, a.this)?))
}
fn symbol_description(rt: &mut Runtime, a: Args) -> Res<Value> {
    let s = this_symbol(rt, a.this)?;
    Ok(rt.heap.syms.items[s.0 as usize].desc.map_or(Value::UNDEFINED, Value::str))
}

pub(super) fn init(rt: &mut Runtime) {
    let p = rt.proto(P::Symbol);
    let c = rt.make_ctor("Symbol", 0, symbol_ctor, p);
    rt.method(c, "for", 1, symbol_for);
    rt.method(c, "keyFor", 1, symbol_key_for);
    for (i, n) in sym::NAMES.into_iter().enumerate() {
        rt.constant(c, n, Value::sym(SymId(i as u32)));
    }
    rt.method(p, "toString", 0, symbol_to_string);
    rt.method(p, "valueOf", 0, symbol_value_of);
    rt.getter(p, "description", symbol_description);
    let f = rt.native_fn("[Symbol.toPrimitive]", 1, symbol_value_of);
    rt.def(p, sym::TO_PRIMITIVE, Value::obj(f), A_C);
    rt.tag(p, "Symbol");
}
