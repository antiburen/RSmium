//! `Array.fromAsync`: una maquina de estados sobre promesas (sin corrutina), con el estado en
//! un array interno que sostienen las reacciones.

use super::*;

// Huecos del estado.
const RESULT: usize = 0; // promesa devuelta
const TARGET: usize = 1; // array (o instancia de `this`) que se llena
const INDEX: usize = 2;
const ITER: usize = 3;
const NEXT: usize = 4;
const MAP: usize = 5;
const THIS_ARG: usize = 6;
const SOURCE: usize = 7; // objeto tipo array
const LEN: usize = 8;
const MODE: usize = 9;
const SLOTS: usize = 10;

// Modos.
const ASYNC_ITER: f64 = 1.0;
const SYNC_ITER: f64 = 2.0;
const ARRAY_LIKE: f64 = 3.0;

// Reacciones (el `magic` de la funcion nativa).
const ON_NEXT: i32 = 0; // resultado de `next()` de un iterador asincrono
const ON_VALUE: i32 = 1; // valor esperado (iterador sincrono o tipo array)
const ON_MAPPED: i32 = 2; // resultado esperado de la funcion de mapeo
const ON_FAIL: i32 = 3; // rechazo de lo esperado: se cierra el iterador (si lo hay)
const ON_FAIL_OPEN: i32 = 4; // rechazo de `next()`: el iterador ya no se cierra

pub(super) fn array_from_async(rt: &mut Runtime, a: Args) -> Res<Value> {
    let p = rt.new_promise();
    let st = rt.new_array(vec![Value::UNDEFINED; SLOTS]);
    rt.heap.obj_mut(st).elems_mut()[RESULT] = Value::obj(p);
    if let Err(e) = start(rt, st, &a) {
        fail(rt, st, e, false)?;
    }
    Ok(Value::obj(p))
}

fn get(rt: &Runtime, st: ObjId, i: usize) -> Value {
    rt.heap.elem(st, i)
}
fn set(rt: &mut Runtime, st: ObjId, i: usize, v: Value) {
    rt.heap.obj_mut(st).elems_mut()[i] = v;
    rt.heap.remember(v);
}

fn start(rt: &mut Runtime, st: ObjId, a: &Args) -> Res<()> {
    let (items, map_fn, this_arg) = (rt.arg(a, 0), rt.arg(a, 1), rt.arg(a, 2));
    if !map_fn.is_undefined() && !rt.is_callable(map_fn) {
        return Err(rt.not_fn(map_fn));
    }
    set(rt, st, MAP, map_fn);
    set(rt, st, THIS_ARG, this_arg);
    set(rt, st, INDEX, Value::int(0));
    let using_async = rt.get_method(items, sym::ASYNC_ITERATOR)?;
    let using_sync = if using_async.is_undefined() { rt.get_method(items, sym::ITERATOR)? } else { Value::UNDEFINED };
    if !using_async.is_undefined() || !using_sync.is_undefined() {
        let target = create(rt, a.this, None)?;
        set(rt, st, TARGET, Value::obj(target));
        let (m, mode) = if using_async.is_undefined() { (using_sync, SYNC_ITER) } else { (using_async, ASYNC_ITER) };
        let it = rt.call(m, items, &[])?;
        let Some(io) = it.as_obj() else { return Err(rt.type_err("Result of the Symbol.asyncIterator method is not an object")) };
        let next = rt.get_o(io, atom::NEXT)?;
        set(rt, st, ITER, it);
        set(rt, st, NEXT, next);
        set(rt, st, MODE, Value::number(mode));
    } else {
        let src = rt.to_object(items)?;
        let len = rt.length_of(src)?;
        let target = create(rt, a.this, Some(len))?;
        set(rt, st, TARGET, Value::obj(target));
        set(rt, st, SOURCE, Value::obj(src));
        set(rt, st, LEN, Value::number(len as f64));
        set(rt, st, MODE, Value::number(ARRAY_LIKE));
    }
    step(rt, st)
}

fn create(rt: &mut Runtime, c: Value, len: Option<usize>) -> Res<ObjId> {
    if rt.is_ctor(c) {
        let args: Vec<Value> = len.iter().map(|&n| Value::number(n as f64)).collect();
        let r = rt.construct(c, &args, c)?;
        return r.as_obj().ok_or_else(|| rt.type_err("constructor did not return an object"));
    }
    rt.array_with_len(len.unwrap_or(0) as f64)
}

fn mode(rt: &Runtime, st: ObjId) -> f64 {
    get(rt, st, MODE).as_number().unwrap_or(0.0)
}
fn index(rt: &Runtime, st: ObjId) -> usize {
    get(rt, st, INDEX).as_number().unwrap_or(0.0) as usize
}

/// Espera `v` y sigue con la reaccion `ok`; un rechazo va a `err`.
fn wait(rt: &mut Runtime, st: ObjId, v: Value, ok: i32, err: i32) -> Res<()> {
    let p = rt.promise_resolve(v)?;
    let on_ok = Value::obj(rt.native_data("", 1, resume, ok, Value::obj(st)));
    let on_err = Value::obj(rt.native_data("", 1, resume, err, Value::obj(st)));
    let dummy = rt.new_promise();
    rt.promise_then(p, Reaction { on_ok, on_err, cap: Cap::Promise(dummy) });
    Ok(())
}

/// Pide el siguiente elemento.
fn step(rt: &mut Runtime, st: ObjId) -> Res<()> {
    let m = mode(rt, st);
    if m == ARRAY_LIKE {
        let k = index(rt, st);
        let len = get(rt, st, LEN).as_number().unwrap_or(0.0) as usize;
        if k >= len {
            return finish(rt, st);
        }
        let src = get(rt, st, SOURCE).as_obj().unwrap_or(st);
        let key = rt.index_key(k);
        let v = rt.get_o(src, key)?;
        return wait(rt, st, v, ON_VALUE, ON_FAIL_OPEN);
    }
    let (it, next) = (get(rt, st, ITER), get(rt, st, NEXT));
    let r = rt.call(next, it, &[])?;
    if m == ASYNC_ITER {
        return wait(rt, st, r, ON_NEXT, ON_FAIL_OPEN);
    }
    // Iterador sincrono: el resultado ya esta; se espera su valor.
    let Some(ro) = r.as_obj() else { return Err(rt.type_err("Iterator result is not an object")) };
    let done = rt.get_o(ro, atom::DONE)?;
    if rt.truthy(done) {
        return finish(rt, st);
    }
    let v = rt.get_o(ro, atom::VALUE)?;
    wait(rt, st, v, ON_VALUE, ON_FAIL)
}

fn finish(rt: &mut Runtime, st: ObjId) -> Res<()> {
    let target = get(rt, st, TARGET).as_obj().unwrap_or(st);
    let k = index(rt, st);
    rt.set_v(Value::obj(target), atom::LENGTH, Value::number(k as f64), true)?;
    let p = get(rt, st, RESULT).as_obj().unwrap_or(st);
    rt.resolve_promise(p, Value::obj(target))
}

/// Rechaza la promesa devuelta con `e`, cerrando antes el iterador si `close`.
fn fail(rt: &mut Runtime, st: ObjId, e: Value, close: bool) -> Res<()> {
    if e == Value::TERMINATE {
        return Err(e);
    }
    rt.keep(e);
    // Un tipo array no tiene iterador (`ITER` es undefined): su cierre falla, y ese fallo se
    // descarta como cualquier otro del cierre.
    if close {
        let it = get(rt, st, ITER);
        if let Err(x) = rt.iter_close(it)
            && x == Value::TERMINATE
        {
            return Err(x);
        }
    }
    let p = get(rt, st, RESULT).as_obj().unwrap_or(st);
    rt.reject_promise(p, e);
    Ok(())
}

/// Resultado de un paso: un fallo lleva si hay que cerrar el iterador.
type Step = Result<(), (Value, bool)>;

/// Un valor listo: se mapea (y se espera) o se guarda y se pide el siguiente.
fn take(rt: &mut Runtime, st: ObjId, v: Value) -> Step {
    let map_fn = get(rt, st, MAP);
    if map_fn.is_undefined() {
        return store(rt, st, v);
    }
    let k = index(rt, st);
    let this_arg = get(rt, st, THIS_ARG);
    let mapped = rt.call(map_fn, this_arg, &[v, Value::number(k as f64)]).map_err(|e| (e, true))?;
    wait(rt, st, mapped, ON_MAPPED, ON_FAIL).map_err(|e| (e, true))
}

/// Guarda el valor (un fallo cierra el iterador) y pide el siguiente (un fallo, no).
fn store(rt: &mut Runtime, st: ObjId, v: Value) -> Step {
    let target = get(rt, st, TARGET).as_obj().unwrap_or(st);
    let k = index(rt, st);
    let key = rt.index_key(k);
    rt.create_data(target, key, v).map_err(|e| (e, true))?;
    set(rt, st, INDEX, Value::number((k + 1) as f64));
    step(rt, st).map_err(|e| (e, false))
}

/// Resultado de `next()` de un iterador asincrono, ya esperado.
fn on_next(rt: &mut Runtime, st: ObjId, r: Value) -> Step {
    let Some(ro) = r.as_obj() else { return Err((rt.type_err("Iterator result is not an object"), false)) };
    let done = rt.get_o(ro, atom::DONE).map_err(|e| (e, false))?;
    if rt.truthy(done) {
        return finish(rt, st).map_err(|e| (e, false));
    }
    let v = rt.get_o(ro, atom::VALUE).map_err(|e| (e, false))?;
    take(rt, st, v)
}

fn resume(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (what, st) = rt.fn_data(&a);
    let Some(st) = st.as_obj() else { return Ok(Value::UNDEFINED) };
    let v = rt.arg(&a, 0);
    let r = match what {
        ON_NEXT => on_next(rt, st, v),
        ON_VALUE => take(rt, st, v),
        ON_MAPPED => store(rt, st, v),
        ON_FAIL => Err((v, true)),
        _ => Err((v, false)),
    };
    if let Err((e, close)) = r {
        fail(rt, st, e, close)?;
    }
    Ok(Value::UNDEFINED)
}
