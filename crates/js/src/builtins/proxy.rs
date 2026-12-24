//! Proxy: metodos internos con sus invariantes.

use super::*;

/// Ejecuta una operacion de proxy contando la profundidad nativa: una cadena
/// de proxies no puede agotar la pila.
macro_rules! guarded {
    ($rt:expr, $body:expr) => {{
        if $rt.native_depth >= $rt.limits.native_depth {
            return Err($rt.range_err("Maximum call stack size exceeded"));
        }
        $rt.native_depth += 1;
        let r = $body;
        $rt.native_depth -= 1;
        r
    }};
}

impl Runtime {
    fn proxy_parts(&mut self, o: ObjId) -> Res<(ObjId, ObjId)> {
        if let Kind::Proxy(t, h) = self.heap.obj(o).kind
            && let (Some(t), Some(h)) = (t.as_obj(), h.as_obj())
        {
            // La propia operacion puede revocarlo (o leer la trampa) antes de usarlos.
            let both = [Value::obj(t), Value::obj(h)];
            if !self.tmp.ends_with(&both) {
                self.tmp.extend(both);
            }
            return Ok((t, h));
        }
        Err(self.type_err("Cannot perform operation on a revoked proxy"))
    }
    fn trap(&mut self, h: ObjId, key: PropKey) -> Res<Value> {
        self.get_method(Value::obj(h), key)
    }

    pub(crate) fn proxy_get(&mut self, o: ObjId, k: PropKey, r: Value) -> Res<Value> {
        guarded!(self, self.proxy_get_inner(o, k, r))
    }
    fn proxy_get_inner(&mut self, o: ObjId, k: PropKey, r: Value) -> Res<Value> {
        let (t, h) = self.proxy_parts(o)?;
        let trap = self.trap(h, atom::GET)?;
        if trap.is_undefined() {
            return self.get(t, k, r);
        }
        let kv = self.key_value(k);
        let v = self.call(trap, Value::obj(h), &[Value::obj(t), kv, r])?;
        if let Some(d) = self.get_own(t, k)?
            && d.attrs & A_C == 0
        {
            if !d.is_accessor() && d.attrs & A_W == 0 && !self.same_value(v, d.value) {
                return Err(self.type_err("'get' on proxy: property is a read-only and non-configurable data property on the proxy target but the proxy did not return its actual value"));
            }
            if d.is_accessor() && d.get.is_undefined() && !v.is_undefined() {
                return Err(self.type_err("'get' on proxy: property is a non-configurable accessor property on the proxy target and does not have a getter function, but the trap did not return 'undefined'"));
            }
        }
        Ok(v)
    }

    pub(crate) fn proxy_set(&mut self, o: ObjId, k: PropKey, v: Value, r: Value) -> Res<bool> {
        guarded!(self, self.proxy_set_inner(o, k, v, r))
    }
    fn proxy_set_inner(&mut self, o: ObjId, k: PropKey, v: Value, r: Value) -> Res<bool> {
        let (t, h) = self.proxy_parts(o)?;
        let trap = self.trap(h, atom::SET)?;
        if trap.is_undefined() {
            return self.set(t, k, v, r);
        }
        let kv = self.key_value(k);
        let ok = self.call(trap, Value::obj(h), &[Value::obj(t), kv, v, r])?;
        if !self.truthy(ok) {
            return Ok(false);
        }
        if let Some(d) = self.get_own(t, k)?
            && d.attrs & A_C == 0
        {
            if !d.is_accessor() && d.attrs & A_W == 0 && !self.same_value(v, d.value) {
                return Err(self.type_err("'set' on proxy: trap returned truish for property which exists in the proxy target as a non-configurable and non-writable data property with a different value"));
            }
            if d.is_accessor() && d.set.is_undefined() {
                return Err(self.type_err("'set' on proxy: trap returned truish for property which exists in the proxy target as a non-configurable and non-writable accessor property without a setter"));
            }
        }
        Ok(true)
    }

    pub(crate) fn proxy_get_own(&mut self, o: ObjId, k: PropKey) -> Res<Option<Desc>> {
        guarded!(self, self.proxy_get_own_inner(o, k))
    }
    fn proxy_get_own_inner(&mut self, o: ObjId, k: PropKey) -> Res<Option<Desc>> {
        let (t, h) = self.proxy_parts(o)?;
        let trap = self.trap(h, atom::GET_OWN_PROPERTY_DESCRIPTOR)?;
        if trap.is_undefined() {
            return self.get_own(t, k);
        }
        let kv = self.key_value(k);
        let r = self.call(trap, Value::obj(h), &[Value::obj(t), kv])?;
        if !r.is_object() && !r.is_undefined() {
            return Err(self.type_err("'getOwnPropertyDescriptor' on proxy: trap returned neither object nor undefined"));
        }
        let target_desc = self.get_own(t, k)?;
        if r.is_undefined() {
            let Some(td) = target_desc else { return Ok(None) };
            if td.attrs & A_C == 0 {
                return Err(
                    self.type_err("'getOwnPropertyDescriptor' on proxy: trap returned undefined for property which is non-configurable in the proxy target")
                );
            }
            if !self.is_extensible(t)? {
                return Err(
                    self.type_err("'getOwnPropertyDescriptor' on proxy: trap returned undefined for property which exists in the non-extensible proxy target")
                );
            }
            return Ok(None);
        }
        let ext = self.is_extensible(t)?;
        let mut d = self.to_desc(r)?;
        Runtime::complete_desc(&mut d);
        if !compatible(self, ext, &d, target_desc.as_ref()) {
            return Err(self.type_err("'getOwnPropertyDescriptor' on proxy: trap returned descriptor for property that is incompatible with the existing property in the proxy target"));
        }
        if d.attrs & A_C == 0 {
            match target_desc {
                Some(td) if td.attrs & A_C == 0 => {
                    if !d.is_accessor() && d.attrs & A_W == 0 && td.attrs & A_W != 0 {
                        return Err(
                            self.type_err("'getOwnPropertyDescriptor' on proxy: trap reported non-configurable and non-writable for a writable property")
                        );
                    }
                }
                _ => {
                    return Err(self.type_err("'getOwnPropertyDescriptor' on proxy: trap reported non-configurability for property which is either non-existent or configurable in the proxy target"));
                }
            }
        }
        Ok(Some(d))
    }

    pub(crate) fn proxy_define(&mut self, o: ObjId, k: PropKey, d: Desc) -> Res<bool> {
        guarded!(self, self.proxy_define_inner(o, k, d))
    }
    fn proxy_define_inner(&mut self, o: ObjId, k: PropKey, d: Desc) -> Res<bool> {
        let (t, h) = self.proxy_parts(o)?;
        let trap = self.trap(h, atom::DEFINE_PROPERTY)?;
        if trap.is_undefined() {
            return self.define(t, k, d);
        }
        let kv = self.key_value(k);
        // Solo los campos presentes del descriptor.
        let dv = self.new_object();
        if d.has & H_VALUE != 0 {
            self.def(dv, atom::VALUE, d.value, A_WEC);
        }
        if d.has & H_W != 0 {
            self.def(dv, atom::WRITABLE, Value::boolean(d.attrs & A_W != 0), A_WEC);
        }
        if d.has & H_GET != 0 {
            self.def(dv, atom::GET, d.get, A_WEC);
        }
        if d.has & H_SET != 0 {
            self.def(dv, atom::SET, d.set, A_WEC);
        }
        if d.has & H_E != 0 {
            self.def(dv, atom::ENUMERABLE, Value::boolean(d.attrs & A_E != 0), A_WEC);
        }
        if d.has & H_C != 0 {
            self.def(dv, atom::CONFIGURABLE, Value::boolean(d.attrs & A_C != 0), A_WEC);
        }
        let ok = self.call(trap, Value::obj(h), &[Value::obj(t), kv, Value::obj(dv)])?;
        if !self.truthy(ok) {
            return Ok(false);
        }
        let td = self.get_own(t, k)?;
        let ext = self.is_extensible(t)?;
        let setting_nc = d.has & H_C != 0 && d.attrs & A_C == 0;
        match td {
            None => {
                if !ext {
                    return Err(self.type_err("'defineProperty' on proxy: trap returned truish for adding property to the non-extensible proxy target"));
                }
                if setting_nc {
                    return Err(self.type_err(
                        "'defineProperty' on proxy: trap returned truish for defining non-configurable property which is non-existent in the proxy target",
                    ));
                }
            }
            Some(td) => {
                if !compatible(self, ext, &d, Some(&td)) {
                    return Err(self.type_err("'defineProperty' on proxy: trap returned truish for adding property that is incompatible with the existing property in the proxy target"));
                }
                if setting_nc && td.attrs & A_C != 0 {
                    return Err(self.type_err(
                        "'defineProperty' on proxy: trap returned truish for defining non-configurable property which is configurable in the proxy target",
                    ));
                }
                if !td.is_accessor() && td.attrs & (A_C | A_W) == A_W && d.has & H_W != 0 && d.attrs & A_W == 0 {
                    return Err(self.type_err("'defineProperty' on proxy: trap returned truish for defining non-configurable, non-writable property which is writable in the proxy target"));
                }
            }
        }
        Ok(true)
    }

    pub(crate) fn proxy_has(&mut self, o: ObjId, k: PropKey) -> Res<bool> {
        guarded!(self, self.proxy_has_inner(o, k))
    }
    fn proxy_has_inner(&mut self, o: ObjId, k: PropKey) -> Res<bool> {
        let (t, h) = self.proxy_parts(o)?;
        let trap = self.trap(h, atom::HAS)?;
        if trap.is_undefined() {
            return self.has(t, k);
        }
        let kv = self.key_value(k);
        let r = self.call(trap, Value::obj(h), &[Value::obj(t), kv])?;
        if !self.truthy(r)
            && let Some(d) = self.get_own(t, k)?
        {
            if d.attrs & A_C == 0 {
                return Err(self.type_err("'has' on proxy: trap returned falsish for property which exists in the proxy target as non-configurable"));
            }
            if !self.is_extensible(t)? {
                return Err(self.type_err("'has' on proxy: trap returned falsish for property but the proxy target is not extensible"));
            }
        }
        Ok(self.truthy(r))
    }

    pub(crate) fn proxy_delete(&mut self, o: ObjId, k: PropKey) -> Res<bool> {
        guarded!(self, self.proxy_delete_inner(o, k))
    }
    fn proxy_delete_inner(&mut self, o: ObjId, k: PropKey) -> Res<bool> {
        let (t, h) = self.proxy_parts(o)?;
        let trap = self.trap(h, atom::DELETE_PROPERTY)?;
        if trap.is_undefined() {
            return self.delete(t, k);
        }
        let kv = self.key_value(k);
        let r = self.call(trap, Value::obj(h), &[Value::obj(t), kv])?;
        if !self.truthy(r) {
            return Ok(false);
        }
        if let Some(d) = self.get_own(t, k)? {
            if d.attrs & A_C == 0 {
                return Err(self.type_err("'deleteProperty' on proxy: trap returned truish for property which is non-configurable in the proxy target"));
            }
            if !self.is_extensible(t)? {
                return Err(self.type_err("'deleteProperty' on proxy: trap returned truish for property but the proxy target is non-extensible"));
            }
        }
        Ok(true)
    }

    pub(crate) fn proxy_own_keys(&mut self, o: ObjId) -> Res<Vec<PropKey>> {
        guarded!(self, self.proxy_own_keys_inner(o))
    }
    fn proxy_own_keys_inner(&mut self, o: ObjId) -> Res<Vec<PropKey>> {
        let (t, h) = self.proxy_parts(o)?;
        let trap = self.trap(h, atom::OWN_KEYS)?;
        if trap.is_undefined() {
            return self.own_keys(t);
        }
        let r = self.call(trap, Value::obj(h), &[Value::obj(t)])?;
        let Some(ro) = r.as_obj() else { return Err(self.type_err("CreateListFromArrayLike called on non-object")) };
        let n = self.length_of(ro)?;
        if n > 1 << 22 {
            return Err(self.range_err("'ownKeys' on proxy: too many keys"));
        }
        let mut keys: Vec<PropKey> = Vec::with_capacity(n);
        let mut seen: std::collections::HashSet<PropKey> = Default::default();
        for i in 0..n {
            let v = self.elem(ro, i)?;
            if !v.is_string() && !v.is_symbol() {
                return Err(self.type_err("'ownKeys' on proxy: trap result elements must be strings or symbols"));
            }
            let k = self.to_key(v)?;
            self.keep_key(k);
            if !seen.insert(k) {
                return Err(self.type_err("'ownKeys' on proxy: trap returned duplicate entries"));
            }
            keys.push(k);
        }
        let ext = self.is_extensible(t)?;
        let target_keys = self.own_keys(t)?;
        for &k in &target_keys {
            self.keep_key(k);
        }
        let mut missing_ok = true;
        let mut nonconfig = 0;
        for &k in &target_keys {
            let nc = self.get_own(t, k)?.is_some_and(|d| d.attrs & A_C == 0);
            if nc {
                nonconfig += 1;
            }
            if !seen.contains(&k) && (nc || !ext) {
                missing_ok = false;
            }
        }
        if !missing_ok {
            return Err(self.type_err("'ownKeys' on proxy: trap result did not include a required key"));
        }
        if !ext {
            let tk: std::collections::HashSet<PropKey> = target_keys.iter().copied().collect();
            if keys.iter().any(|k| !tk.contains(k)) {
                return Err(self.type_err("'ownKeys' on proxy: trap returned extra keys but proxy target is non-extensible"));
            }
        }
        let _ = nonconfig;
        Ok(keys)
    }

    pub(crate) fn proxy_get_proto(&mut self, o: ObjId) -> Res<Value> {
        guarded!(self, self.proxy_get_proto_inner(o))
    }
    fn proxy_get_proto_inner(&mut self, o: ObjId) -> Res<Value> {
        let (t, h) = self.proxy_parts(o)?;
        let trap = self.trap(h, atom::GET_PROTOTYPE_OF)?;
        if trap.is_undefined() {
            return self.get_proto(t);
        }
        let p = self.call(trap, Value::obj(h), &[Value::obj(t)])?;
        if !p.is_object() && !p.is_null() {
            return Err(self.type_err("'getPrototypeOf' on proxy: trap returned neither object nor null"));
        }
        if !self.is_extensible(t)? {
            let tp = self.get_proto(t)?;
            if tp != p {
                return Err(self.type_err("'getPrototypeOf' on proxy: proxy target is non-extensible but the trap did not return its actual prototype"));
            }
        }
        Ok(p)
    }

    pub(crate) fn proxy_set_proto(&mut self, o: ObjId, p: Value) -> Res<bool> {
        guarded!(self, self.proxy_set_proto_inner(o, p))
    }
    fn proxy_set_proto_inner(&mut self, o: ObjId, p: Value) -> Res<bool> {
        let (t, h) = self.proxy_parts(o)?;
        let trap = self.trap(h, atom::SET_PROTOTYPE_OF)?;
        if trap.is_undefined() {
            return self.set_proto(t, p);
        }
        let r = self.call(trap, Value::obj(h), &[Value::obj(t), p])?;
        if !self.truthy(r) {
            return Ok(false);
        }
        if !self.is_extensible(t)? {
            let tp = self.get_proto(t)?;
            if tp != p {
                return Err(self.type_err("'setPrototypeOf' on proxy: trap returned truish for setting a new prototype on the non-extensible proxy target"));
            }
        }
        Ok(true)
    }

    pub(crate) fn proxy_is_extensible(&mut self, o: ObjId) -> Res<bool> {
        guarded!(self, self.proxy_is_extensible_inner(o))
    }
    fn proxy_is_extensible_inner(&mut self, o: ObjId) -> Res<bool> {
        let (t, h) = self.proxy_parts(o)?;
        let trap = self.trap(h, atom::IS_EXTENSIBLE)?;
        if trap.is_undefined() {
            return self.is_extensible(t);
        }
        let r = self.call(trap, Value::obj(h), &[Value::obj(t)])?;
        let r = self.truthy(r);
        if r != self.is_extensible(t)? {
            return Err(self.type_err("'isExtensible' on proxy: trap result does not reflect extensibility of proxy target"));
        }
        Ok(r)
    }

    pub(crate) fn proxy_prevent_extensions(&mut self, o: ObjId) -> Res<bool> {
        guarded!(self, self.proxy_prevent_extensions_inner(o))
    }
    fn proxy_prevent_extensions_inner(&mut self, o: ObjId) -> Res<bool> {
        let (t, h) = self.proxy_parts(o)?;
        let trap = self.trap(h, atom::PREVENT_EXTENSIONS)?;
        if trap.is_undefined() {
            return self.prevent_extensions(t);
        }
        let r = self.call(trap, Value::obj(h), &[Value::obj(t)])?;
        let r = self.truthy(r);
        if r && self.is_extensible(t)? {
            return Err(self.type_err("'preventExtensions' on proxy: trap returned truish but the proxy target is extensible"));
        }
        Ok(r)
    }

    /// [[Call]] o [[Construct]] (si `nt` no esta vacio) de un proxy.
    pub(crate) fn proxy_call(&mut self, o: ObjId, this: Value, args: &[Value], nt: Value) -> Res<Value> {
        let (t, h) = self.proxy_parts(o)?;
        let construct = !nt.is_empty();
        let trap = self.trap(h, if construct { atom::CONSTRUCT } else { atom::APPLY })?;
        if trap.is_undefined() {
            return if construct {
                let nt = if nt == Value::obj(o) { Value::obj(t) } else { nt };
                self.construct(Value::obj(t), args, nt)
            } else {
                self.call(Value::obj(t), this, args)
            };
        }
        let arr = self.new_array(args.to_vec());
        if construct {
            let r = self.call(trap, Value::obj(h), &[Value::obj(t), Value::obj(arr), nt])?;
            if !r.is_object() {
                return Err(self.type_err("proxy [[Construct]] must return an object"));
            }
            return Ok(r);
        }
        self.call(trap, Value::obj(h), &[Value::obj(t), this, Value::obj(arr)])
    }

    pub(crate) fn new_proxy(&mut self, target: Value, handler: Value) -> Res<ObjId> {
        let (Some(t), Some(_)) = (target.as_obj(), handler.as_obj()) else {
            return Err(self.type_err("Cannot create proxy with a non-object as target or handler"));
        };
        let tf = self.heap.obj(t).flags;
        let fl = oflags::EXTENSIBLE | (tf & (oflags::CALLABLE | oflags::CTOR));
        Ok(self.alloc(Object { proto: ProtoRef::NONE, kind: Kind::Proxy(target, handler), flags: fl, ..Object::default() }))
    }
}

/// IsCompatiblePropertyDescriptor.
fn compatible(rt: &mut Runtime, extensible: bool, d: &Desc, cur: Option<&Desc>) -> bool {
    let Some(c) = cur else { return extensible };
    if c.attrs & A_C != 0 {
        return true;
    }
    if d.has & H_C != 0 && d.attrs & A_C != 0 {
        return false;
    }
    if d.has & H_E != 0 && (d.attrs & A_E) != (c.attrs & A_E) {
        return false;
    }
    if !d.is_accessor() && !d.is_data() {
        return true;
    }
    if d.is_accessor() != c.is_accessor() {
        return false;
    }
    if c.is_accessor() {
        return (d.has & H_GET == 0 || rt.same_value(d.get, c.get)) && (d.has & H_SET == 0 || rt.same_value(d.set, c.set));
    }
    if c.attrs & A_W == 0 {
        if d.has & H_W != 0 && d.attrs & A_W != 0 {
            return false;
        }
        if d.has & H_VALUE != 0 && !rt.same_value(d.value, c.value) {
            return false;
        }
    }
    true
}

fn proxy_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.new_target.is_empty() {
        return Err(rt.type_err("Constructor Proxy requires 'new'"));
    }
    Ok(Value::obj(rt.new_proxy(rt.arg(&a, 0), rt.arg(&a, 1))?))
}
fn revoke(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (_, p) = rt.fn_data(&a);
    if let Some(po) = p.as_obj()
        && let Kind::Proxy(t, h) = &mut rt.heap.obj_mut(po).kind
    {
        *t = Value::NULL;
        *h = Value::NULL;
    }
    if let Kind::NativeData(_, d) = &mut rt.heap.obj_mut(a.callee).kind {
        d.1 = Value::UNDEFINED;
    }
    Ok(Value::UNDEFINED)
}
fn revocable(rt: &mut Runtime, a: Args) -> Res<Value> {
    let p = rt.new_proxy(rt.arg(&a, 0), rt.arg(&a, 1))?;
    let r = rt.native_data("", 0, revoke, 0, Value::obj(p));
    let o = rt.new_object();
    rt.def(o, atom::PROXY, Value::obj(p), A_WEC);
    rt.def(o, atom::REVOKE, Value::obj(r), A_WEC);
    Ok(Value::obj(o))
}

pub(super) fn init(rt: &mut Runtime) {
    let c = rt.native_fn("Proxy", 2, proxy_ctor);
    rt.heap.obj_mut(c).flags |= oflags::CTOR;
    rt.method(c, "revocable", 2, revocable);
    let (g, k) = (rt.global, rt.key("Proxy"));
    rt.def(g, k, Value::obj(c), A_WC);
}
