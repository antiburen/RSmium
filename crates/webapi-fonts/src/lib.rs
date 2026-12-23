//! `document.fonts` (`FontFaceSet` como conjunto) y `FontFace`: las caras `@font-face` del
//! documento y las que crean sus scripts.
//!
//! Contra la huella digital: solo enumera las caras del propio documento y las de sus scripts,
//! nunca fuentes del sistema. Las que solo tienen origenes `local()` se quedan en `unloaded`;
//! con `local()` y `url()` juntos, el estado si deja ver si la fuente local esta instalada (pasa a
//! `loaded` sin descargar nada), como en Chrome. Las claves de cada cara son un contador opaco,
//! nunca direcciones, y la cola usa los intrinsecos que guarda al instalarse.
//!
//! Interno de rsm-webapi: el nucleo lo llama por su enganche (`areas`) y la fachada lo registra.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::obj::ObjData;
use std::rc::Rc;

/// Pone `document.fonts` y `FontFace` en la ventana.
#[doc(hidden)] // interno de rsm-webapi
pub fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let def = rt
        .eval("(function(){const d=Object.defineProperty;return(o,n,g)=>d(o,n,{__proto__:null,get:g,enumerable:true,configurable:true});})()", "rsm:fonts-def")
        .map_err(|e| cx.jerr(e))?;
    let docp = rt.class_prototype(cx.c().get("Document"));
    let c3 = cx.clone();
    let g = rt.new_function("get fonts", 0, move |rt, _| fonts_obj(&c3, rt));
    let k = rt.string("fonts")?;
    call(cx, rt, def, Value::UNDEFINED, &[docp, k, g])?;
    let c6 = cx.clone();
    let data = rt.new_function("faces", 0, move |rt, _| face_data(&c6, rt));
    let c7 = cx.clone();
    let op = rt.new_function("op", 3, move |rt, call| face_op(&c7, rt, call));
    let glue = rt.eval(FONT_FACES, "rsm:fonts").map_err(|e| cx.jerr(e))?;
    let [later, ran] = rsm_webapi_core::deferred::helpers(cx, rt);
    call(cx, rt, glue, Value::UNDEFINED, &[data, op, later, ran])?;
    Ok(())
}

fn fonts_obj(cx: &Cx, rt: &mut Runtime) -> HostResult {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, "fontSet")?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("FontFaceSet");
    let v = cx.new_obj(rt, c, ObjData::Plain)?;
    let p = rt.create_promise();
    if cx.page.borrow().ready_state == "complete" {
        rt.fulfill_promise(p, v).map_err(|e| cx.jerr(e))?;
    }
    cx.slot_set(rt, v, "ready", p)?;
    cx.slot_set(rt, g, "fontSet", v)?;
    Ok(v)
}

/// Las caras `@font-face` del documento: `[clave, familia, estilo, peso, anchura, rango, display,
/// rasgos, estado]` por cara.
fn face_data(cx: &Cx, rt: &mut Runtime) -> HostResult {
    let faces = cx.with_host(|h, d| h.font_faces(d));
    let mut out = Vec::with_capacity(faces.len());
    for f in faces {
        let mut row = vec![num(f.key as f64)?];
        for s in [&f.family, &f.style, &f.weight, &f.stretch, &f.unicode_range, &f.display, &f.feature_settings, f.status] {
            row.push(sv(rt, s)?);
        }
        out.push(rt.array(&row).map_err(|e| cx.jerr(e))?);
    }
    rt.array(&out).map_err(|e| cx.jerr(e))
}

/// Operaciones de las caras creadas por scripts: `op(0, css)` crea (clave o -1), `op(1, clave)`
/// da el estado, `op(2, clave)` y `op(3, clave)` la meten y la sacan de `document.fonts` y
/// `op(4, clave)` la descarga.
fn face_op(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let which = c.arg(0).as_number().unwrap_or(-1.0);
    if which == 0.0 {
        let css = arg_str(cx, rt, c, 1)?;
        let key = cx.with_host(|h, d| h.font_face_create(d, &css));
        return num(key.map_or(-1.0, |k| k as f64));
    }
    let key = c.arg(1).as_number().filter(|k| *k >= 0.0).map_or(0, |k| k as usize);
    match which {
        1.0 => {
            let st = cx.with_host(|h, _| h.font_face_status(key));
            sv(rt, st)
        }
        2.0 | 3.0 => boolean(cx.with_host(|h, _| h.font_face_add(key, which == 2.0))),
        4.0 => {
            cx.with_host(|h, d| h.font_face_load(d, key));
            Ok(Value::UNDEFINED)
        }
        _ => Ok(Value::UNDEFINED),
    }
}

/// `FontFace` y `document.fonts` como conjunto (setlike) de caras: la misma regla da siempre el
/// mismo objeto. Estan las de las hojas del documento y, detras, las que los scripts crean con
/// `new FontFace(familia, 'url(...)', descriptores)` y anaden. Los origenes binarios
/// (`ArrayBuffer`) no se cargan: la cara queda en `error`. `loaded` de una cara creada por un
/// script se resuelve mirando su estado cada poco mientras se descarga.
const FONT_FACES: &str = r#"((faces, op, lazy, ran) => { const TE = TypeError, R = Reflect.apply, DP = Object.defineProperty, OC = Object.create, Str = String, Prom = Promise, DOMEx = DOMException;
  const MG = Map.prototype.get, MS = Map.prototype.set, MD = Map.prototype.delete, WG = WeakMap.prototype.get, WS = WeakMap.prototype.set, WH = WeakMap.prototype.has;
  const MapC = Map, ObjectC = Object, PThen = Promise.prototype.then, isView = ArrayBuffer.isView, AB = ArrayBuffer, later = globalThis.setTimeout;
  const setProto = ObjectC.setPrototypeOf, toStringTag = Symbol.toStringTag, iterator = Symbol.iterator, FFS = FontFaceSet;
  const Iter = ObjectC.getPrototypeOf([][iterator]());
  // La clase corre despues que la pagina: sus descriptores no heredan lo que ella haya puesto.
  const dp = (o, k, desc) => DP(o, k, setProto(desc, null));
  const mget = (m, k) => R(MG, m, [k]), mset = (m, k, v) => R(MS, m, [k, v]), mdel = (m, k) => R(MD, m, [k]);
  const wget = (m, k) => R(WG, m, [k]), wset = (m, k, v) => R(WS, m, [k, v]), whas = (m, k) => R(WH, m, [k]);
  const S = new WeakMap(), mine = new WeakMap(), loaded = new WeakMap(), added = new MapC(); let sheet = new MapC();
  const d = (o, k, v) => DP(o, k, { __proto__: null, value: v, writable: true, configurable: true });
  // `FontFace` y lo que hace `document.fonts`, al primer uso de cualquiera de ellos.
  const build = () => {
    const quote = s => { let out = '"'; for (let i = 0; i < s.length; i++) { const c = s[i]; out += c === '\\' || c === '"' ? '\\' + c : c === '\n' ? '\\a ' : c; } return out + '"'; };
    const DESC = [['style', 'font-style'], ['weight', 'font-weight'], ['stretch', 'font-stretch'], ['unicodeRange', 'unicode-range'], ['display', 'font-display'], ['featureSettings', 'font-feature-settings']];
    const netErr = () => new DOMEx('A network error occurred.', 'NetworkError');
    function FontFace(family, source) { const descriptors = arguments.length > 2 ? arguments[2] : undefined;
      if (!new.target) throw new TE("Failed to construct 'FontFace': Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
      if (arguments.length < 2) throw new TE(`Failed to construct 'FontFace': 2 arguments required, but only ${arguments.length} present.`);
      family = Str(family); const ds = descriptors == null ? { __proto__: null } : ObjectC(descriptors);
      const r = [-1, family, 'normal', 'normal', 'normal', 'U+0-10FFFF', 'auto', 'normal', 'error'];
      let css = '@font-face{font-family:' + quote(family) + ';';
      for (let i = 0; i < DESC.length; i++) { const v = ds[DESC[i][0]]; if (v !== undefined) { r[i + 2] = Str(v); css += DESC[i][1] + ':' + Str(v) + ';'; } }
      const binary = source instanceof AB || isView(source);
      if (!binary) { r[0] = op(0, css + 'src:' + Str(source) + '}'); if (r[0] >= 0) r[8] = 'unloaded'; }
      wset(S, this, r);
      let ok, ko; const p = new Prom((a, b) => { ok = a; ko = b; });
      // Que el rechazo no se informe, sin que `then` consulte la especie de la pagina.
      dp(p, 'constructor', { __proto__: null, value: undefined, configurable: true }); R(PThen, p, [undefined, () => {}]); delete p.constructor;
      wset(mine, this, { p, ok, ko, polling: false, settled: r[0] < 0 });
      if (r[0] < 0) ko(binary ? netErr() : new DOMEx(`Failed to construct 'FontFace': The source provided ('${source}') could not be parsed as a value list.`, 'SyntaxError'));
    }
    const P = FontFace.prototype;
    // Lo de `document.fonts`, para los miembros que ya estan en su prototipo.
    const M = { __proto__: null };
    dp(FontFace, 'prototype', { writable: false });
    const row = f => { const r = wget(S, f); if (!r) throw new TE('Illegal invocation'); return r; };
    const settle = (f, st) => { const m = wget(mine, f); if (!m || m.settled) return; if (st === 'loaded') { m.settled = true; m.ok(f); }
      else if (st === 'error') { m.settled = true; m.ko(netErr()); } };
    const statusOf = f => { const r = row(f); if (!whas(mine, f)) return r[8]; const st = r[0] < 0 ? 'error' : op(1, r[0]); r[8] = st; settle(f, st); return st; };
    // Mira el estado cada 50 ms mientras se descarga, como mucho un minuto; sin descarga en marcha,
    // `patience` vueltas.
    const watch = (f, patience) => { const m = wget(mine, f); if (!m || m.polling || m.settled || !later) return; m.polling = true; let n = 0, total = 0;
      const tick = () => { const st = statusOf(f); if (m.settled || ++total > 1200 || (st === 'unloaded' && ++n > patience)) { m.polling = false; return; } later(tick, 50); };
      later(tick, 0); };
    const NAMES = ['family', 'style', 'weight', 'stretch', 'unicodeRange', 'display', 'featureSettings'];
    for (let i = 0; i < NAMES.length; i++) dp(P, NAMES[i], { get() { return row(this)[i + 1]; }, enumerable: true, configurable: true });
    dp(P, 'status', { get() { return statusOf(this); }, enumerable: true, configurable: true });
    const NORMAL = ['variant', 'variationSettings', 'ascentOverride', 'descentOverride', 'lineGapOverride'];
    for (let i = 0; i < NORMAL.length; i++) dp(P, NORMAL[i], { get() { row(this); return 'normal'; }, enumerable: true, configurable: true });
    const loadedOf = f => { const r = row(f); const m = wget(mine, f); if (m) { statusOf(f); return m.p; } let p = wget(loaded, f);
      if (!p) { p = R(PThen, document.fonts.ready, [() => { if (r[8] === 'error') throw netErr(); return f; }]); wset(loaded, f, p); } return p; };
    dp(P, 'loaded', { get() { return loadedOf(this); }, enumerable: true, configurable: true });
    d(P, 'load', function load() { const r = row(this); if (r[0] >= 0) op(4, r[0]); if (whas(mine, this)) watch(this, 40); return loadedOf(this); });
    dp(P, toStringTag, { value: 'FontFace', configurable: true });
    // Las caras de las hojas se guardan solo mientras siguen en ellas; las de los scripts, mientras
    // estan en el conjunto.
    const list = () => { const rows = faces(), out = [], next = new MapC();
      for (let i = 0; i < rows.length; i++) { const r = rows[i]; let f = mget(added, r[0]);
        if (!f) { f = mget(sheet, r[0]) || OC(P); mset(next, r[0], f); wset(S, f, r); }
        dp(out, i, { __proto__: null, value: f, writable: true, enumerable: true, configurable: true }); }
      sheet = next; return out; };
    const self = s => { if (!(s instanceof FFS)) throw new TE('Illegal invocation'); };
    const face = (f, m) => { if (!whas(S, f)) throw new TE(`Failed to execute '${m}' on 'FontFaceSet': parameter 1 is not of type 'FontFace'.`); };
    const IP = OC(Iter); d(IP, 'next', function () { return this.n(); });
    dp(IP, toStringTag, { value: 'FontFaceSet Iterator', configurable: true });
    const iter = (s, pair) => { self(s); const a = list(); let i = 0; const it = OC(IP);
      dp(it, 'n', { __proto__: null, value: () => i < a.length ? { value: pair ? [a[i], a[i++]] : a[i++], done: false } : { value: undefined, done: true } }); return it; };
    d(M, 'size', function () { self(this); return faces().length; });
    d(M, 'has', function has(f) { self(this); face(f, 'has'); const a = list(); for (let i = 0; i < a.length; i++) if (a[i] === f) return true; return false; });
    d(M, 'forEach', function forEach(cb, thisArg) { self(this); if (typeof cb !== 'function') throw new TE("Failed to execute 'forEach' on 'FontFaceSet': The callback provided as parameter 1 is not a function.");
      const a = list(); for (let i = 0; i < a.length; i++) R(cb, thisArg, [a[i], a[i], this]); });
    d(M, 'values', function values() { return iter(this, false); });
    d(M, 'keys', function keys() { return iter(this, false); });
    d(M, 'entries', function entries() { return iter(this, true); });
    d(M, 'add', function add(f) { self(this); face(f, 'add'); const r = wget(S, f); if (whas(mine, f) && r[0] >= 0 && op(2, r[0])) { mset(added, r[0], f); watch(f, 40); } return this; });
    d(M, 'delete', ({ delete(f) { self(this); face(f, 'delete'); const r = wget(S, f); if (!whas(mine, f) || r[0] < 0 || !op(3, r[0])) return false; mdel(added, r[0]); return true; } }).delete);
    d(M, 'clear', function clear() { self(this); const a = list(); for (let i = 0; i < a.length; i++) { const r = wget(S, a[i]); if (whas(mine, a[i]) && op(3, r[0])) mdel(added, r[0]); } });
    ran('fonts', { __proto__: null, FontFace });
    return { __proto__: null, FontFace, M };
  };
  const FP = FFS.prototype;
  let built;
  const made = () => built || (built = build());
  lazy(globalThis, 'FontFace', () => made().FontFace);
  const via = (name, self, args) => R(made().M[name], self, args);
  dp(FP, 'size', { get() { return via('size', this, []); }, enumerable: true, configurable: true });
  d(FP, 'has', function has(f) { return via('has', this, [f]); });
  d(FP, 'forEach', function forEach(cb, thisArg) { return via('forEach', this, [cb, thisArg]); });
  d(FP, 'values', function values() { return via('values', this, []); });
  d(FP, 'keys', function keys() { return via('keys', this, []); });
  d(FP, 'entries', function entries() { return via('entries', this, []); });
  d(FP, iterator, FP.values);
  d(FP, 'add', function add(f) { return via('add', this, [f]); });
  d(FP, 'delete', ({ delete(f) { return via('delete', this, [f]); } }).delete);
  d(FP, 'clear', function clear() { return via('clear', this, []); });
})"#;
