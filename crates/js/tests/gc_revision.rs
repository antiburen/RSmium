//! Regresiones del recolector generacional halladas en revision: realms retirados, KeepDuringJob,
//! barreras de escritura de los builtins y locales de funciones nativas, todo en estres.
#![forbid(unsafe_code)]

mod common;
use common::{ev_in, runtime};
use rsm_js::{RealmId, Runtime};

fn in_realm(rt: &mut Runtime, r: RealmId, src: &str) -> String {
    let prev = rt.enter_realm(r).unwrap();
    let out = ev_in(rt, src);
    rt.enter_realm(prev).unwrap();
    out
}

/// Realm retirado cuyo estado (global, intrinsecos) es nuevo: la primera menor no lo marca.
#[test]
fn realm_retirado_joven_en_menor() {
    for warm in 0..3 {
        let mut rt = runtime();
        for _ in 0..warm {
            rt.collect_garbage();
        }
        let before = rt.gc_count();
        let other = rt.create_realm().unwrap();
        let g = rt.realm_global(other).unwrap();
        let mg = rt.global_object();
        rt.set_property(mg, "otro", g).unwrap();
        in_realm(&mut rt, other, "var datos = { n: 7 }; function f() { return datos.n + [].length + typeof Array }");
        ev_in(&mut rt, "var f = otro.f; otro = undefined");
        // Con todo el conjunto en estres (`RSM_JS_ESTRES`) ya hay recolecciones antes.
        if std::env::var_os("RSM_JS_ESTRES").is_none() {
            assert_eq!(rt.gc_count(), before, "hubo recolecciones antes de tiempo");
        }
        rt.remove_realm(other);
        rt.set_gc_stress(true);
        let r = ev_in(&mut rt, "var junk = []; for (var i = 0; i < 3000; i++) junk.push({ n: 1000 + i, datos: { n: -1 } }); f()");
        assert_eq!(r, "7function", "warm={warm}");
    }
}

/// Lo mismo sin estres: menores naturales por volumen de lo nuevo.
#[test]
fn realm_retirado_joven_sin_estres() {
    let mut rt = runtime();
    rt.collect_garbage();
    let other = rt.create_realm().unwrap();
    let g = rt.realm_global(other).unwrap();
    let mg = rt.global_object();
    rt.set_property(mg, "otro", g).unwrap();
    in_realm(&mut rt, other, "var datos = { n: 7 }; function f() { return datos.n + [].length + typeof Array }");
    ev_in(&mut rt, "var f = otro.f; otro = undefined");
    rt.remove_realm(other);
    let r = ev_in(
        &mut rt,
        "var t = 0; for (var i = 0; i < 200000; i++) { var o = { i, a: [i] }; t += o.a[0] } var junk = []; for (var i = 0; i < 3000; i++) junk.push({ n: 1000 + i }); f()",
    );
    assert_eq!(r, "7function");
}

fn stress(src: &str) -> String {
    let mut rt = runtime();
    rt.set_gc_stress(true);
    let r = ev_in(&mut rt, src);
    assert!(rt.gc_count() > 2);
    r
}

/// Vias de escritura de valores nuevos en objetos viejos (la verificacion del estres para la
/// prueba si la menor fuese a liberar algo vivo).
#[test]
fn barreras_por_builtins() {
    let pre = "var V = { o: {}, a: [1, 2, 3], m: new Map(), s: new Set(), w: new WeakMap(), ws: new WeakSet(), p: Promise.resolve(1), pp: new Promise(() => {}), fr: new FinalizationRegistry(() => {}), px: Proxy.revocable({}, {}), args: (function (a, b) { return arguments })(1, 2), re: /x/g, d: new Date(0), sym: Symbol('s') }; for (var i = 0; i < 30; i++) ({ basura: [i] });\n";
    let cases: &[(&str, &str)] = &[
        (
            "for (var i = 0; i < 20; i++) Object.defineProperty(V.o, 'g' + i, { get: (function (x) { return () => x })({ i }), configurable: true }); V.o.g19.i",
            "19",
        ),
        ("for (var i = 0; i < 20; i++) Object.setPrototypeOf(V.o, { i }); Object.getPrototypeOf(V.o).i", "19"),
        ("for (var i = 0; i < 20; i++) Reflect.set(V.o, 'r', { i }); V.o.r.i", "19"),
        ("for (var i = 0; i < 20; i++) V.a.splice(1, 1, { i }); V.a[1].i", "19"),
        ("for (var i = 0; i < 20; i++) V.a.unshift({ i }); V.a[0].i", "19"),
        ("for (var i = 0; i < 20; i++) V.a.fill({ i }, 0, 2); V.a[1].i", "19"),
        ("V.a.push({ z: 1 }); for (var i = 0; i < 20; i++) { V.a.push({ i }); V.a.reverse(); } V.a.length", "24"),
        ("for (var i = 0; i < 20; i++) { V.a.push({ i }); V.a.sort((x, y) => (y && y.i || 0) - (x && x.i || 0)) } V.a[0].i", "19"),
        ("for (var i = 0; i < 20; i++) V.a.copyWithin(0, V.a.push({ i }) - 1); V.a[0].i", "19"),
        ("Object.assign(V.o, { x: { i: 1 } }); for (var i = 0; i < 20; i++) Object.assign(V.o, { ['k' + i]: { i } }); V.o.k19.i", "19"),
        ("for (var i = 0; i < 20; i++) V.args[0] = { i }; V.args[0].i", "19"),
        ("for (var i = 0; i < 20; i++) V.args[5 + i] = { i }; V.args[24].i", "19"),
        ("for (var i = 0; i < 20; i++) V.ws.add({ i }); 1", "1"),
        ("var keep = []; for (var i = 0; i < 20; i++) { var k = { i }; keep.push(k); V.ws.add(k) } keep.every(k => V.ws.has(k))", "true"),
        ("var out = []; for (var i = 0; i < 20; i++) V.p.then((x => () => out.push(x))({ i })); out.length", "0"),
        (
            "var out = []; for (var i = 0; i < 20; i++) V.pp.then((x => () => out.push(x))({ i })); for (var j = 0; j < 30; j++) ({ g: j }); typeof V.pp",
            "object",
        ),
        (
            "for (var i = 0; i < 20; i++) V.fr.register({ t: i }, { held: i }, { tok: i }); var keep = []; for (var i = 0; i < 20; i++) { var t = {}; keep.push(t); V.fr.register(t, { held: i }, t) } V.fr.unregister(keep[3])",
            "true",
        ),
        ("for (var i = 0; i < 20; i++) V.re.lastIndex = { valueOf() { return 0 }, i }; V.re.lastIndex.i", "19"),
        ("for (var i = 0; i < 20; i++) V.d['x' + i] = [i]; V.d.x19[0]", "19"),
        ("for (var i = 0; i < 20; i++) V.px.proxy['q' + i] = { i }; V.px.proxy.q19.i", "19"),
        ("var b = V.m; for (var i = 0; i < 40; i++) { b.set({ i }, { j: i }); if (i % 3 == 0) b.delete([...b.keys()][0]) } [...b.values()].pop().j", "39"),
        ("var it = V.m.entries(); V.m.set('a', 1); for (var i = 0; i < 40; i++) { V.m.set('k' + i, { i }); V.m.delete('k' + (i - 1)) } [...it].length", "2"),
        ("async function* ag() { while (true) yield (yield) } var g = ag(); var ps = []; for (var i = 0; i < 20; i++) ps.push(g.next({ i })); ps.length", "20"),
        ("var C = class { static s = null }; for (var i = 0; i < 20; i++) C.s = { i }; C.s.i", "19"),
        ("var f = function () { return this }; for (var i = 0; i < 20; i++) V.b = f.bind({ i }); V.b().i", "19"),
        ("for (var i = 0; i < 20; i++) V.e = new Error('m' + i, { cause: { i } }); V.e.cause.i", "19"),
        ("for (var i = 0; i < 20; i++) V.o.str = 'abc'.repeat(30) + i; V.o.str.length", "92"),
        ("for (var i = 0; i < 20; i++) V.o[Symbol('s' + i)] = { i }; Object.getOwnPropertySymbols(V.o).length", "20"),
        ("var big; for (var i = 0; i < 20; i++) V.o.big = 2n ** BigInt(100 + i); String(V.o.big).length", "36"),
        (
            "var t = []; for (var i = 0; i < 20; i++) t.push(JSON.parse('{\"a\":{\"b\":' + i + '}}', function (k, v) { if (k === 'a') V.o.rev = v; return v })); V.o.rev.b",
            "19",
        ),
        ("var r; for (var i = 0; i < 20; i++) r = 'x1y2z3'.replace(/\\d/g, m => (V.o['m' + m] = { m }).m); V.o.m3.m", "3"),
        ("var ta = new Uint8Array(4); for (var i = 0; i < 20; i++) V.o.ta = new Uint8Array(ta.buffer, 1); V.o.ta.length", "3"),
        (
            "V.gen = (function* () { var x = { a: 0 }; while (true) { var y = yield x; x = { a: y } } })(); V.gen.next(); for (var i = 0; i < 20; i++) V.gen.next(i); V.gen.next(99).value.a",
            "99",
        ),
        ("var res = ''; (async () => { for (var i = 0; i < 10; i++) { V.o.aw = await { i }; } res = V.o.aw.i })(); res", ""),
    ];
    for (src, want) in cases {
        assert_eq!(stress(&format!("{pre}{src}")), *want, "{src}");
    }
}

/// WeakRef sobre un objeto nuevo sin mas referencias: dentro del mismo trabajo debe seguir vivo
/// (KeepDuringJob).
#[test]
fn weakref_mismo_trabajo() {
    assert_eq!(stress("var r = new WeakRef({ a: 1 }); for (var i = 0; i < 100; i++) ({ i }); typeof r.deref()"), "object");
}

/// Microtareas que se ejecutan mientras la cola y las promesas se recogen en menores.
#[test]
fn microtareas_en_estres() {
    let mut rt = runtime();
    rt.set_gc_stress(true);
    ev_in(
        &mut rt,
        "var log = []; var old = Promise.resolve(0); for (var i = 0; i < 30; i++) ({ i }); for (var i = 0; i < 20; i++) old.then((o => () => log.push(o.i))({ i })); async function a(n) { var o = { n }; await null; await null; return o } for (var i = 0; i < 10; i++) a(i).then(o => log.push(o.n))",
    );
    rt.run_microtasks().unwrap();
    let r = ev_in(&mut rt, "log.join()");
    assert_eq!(r, "0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,0,1,2,3,4,5,6,7,8,9");
}

/// Sin estres: una menor natural dentro del mismo trabajo vacia el WeakRef.
#[test]
fn weakref_mismo_trabajo_sin_estres() {
    let mut rt = runtime();
    let r =
        ev_in(&mut rt, "var r = new WeakRef({ a: 1 }); var t = 0; for (var i = 0; i < 100000; i++) { var o = { i, a: [i] }; t += o.a[0] } typeof r.deref()");
    assert_eq!(r, "object");
}

/// Valores que solo guarda una variable Rust de una funcion nativa mientras se ejecuta JS.
#[test]
fn locales_de_nativas() {
    let cases: &[(&str, &str)] = &[
        (
            "var a = []; for (var i = 0; i < 30; i++) a.push({ i }); var n = 0; a.sort((x, y) => { if (n++ === 0) a.length = 0; for (var j = 0; j < 5; j++) ({ j }); return y.i - x.i }); a.map(o => o.i).slice(0, 3).join()",
            "29,28,27",
        ),
        (
            "var m = new Map(); for (var i = 0; i < 20; i++) m.set(i, { i }); var s = 0; m.forEach((v, k) => { m.delete(k + 1); for (var j = 0; j < 5; j++) ({ j }); s += v.i }); s",
            "90",
        ),
        (
            "var o = {}; for (var i = 0; i < 20; i++) o['k' + i] = { i }; JSON.stringify(o, function (k, v) { if (k === 'k0') { for (var x in o) delete o[x]; for (var j = 0; j < 50; j++) ({ j }) } return v }).length",
            "14",
        ),
        (
            "var arr = []; for (var i = 0; i < 20; i++) arr.push({ i }); var r = Array.from(arr, (x, i) => { if (i === 0) arr.length = 0; for (var j = 0; j < 5; j++) ({ j }); return x }); r.length",
            "1",
        ),
        (
            "var src = { get a() { delete this.b; for (var j = 0; j < 50; j++) ({ j }); return 1 }, b: { v: 2 } }; var c = Object.assign({}, src); typeof c.b",
            "undefined",
        ),
        (
            "function f() { return [...arguments].map(o => o.i).join() } var args = []; for (var i = 0; i < 10; i++) args.push({ i }); var r = f.apply(null, args); r",
            "0,1,2,3,4,5,6,7,8,9",
        ),
        (
            "var it = { [Symbol.iterator]() { var i = 0; return { next() { for (var j = 0; j < 10; j++) ({ j }); return i < 10 ? { value: { i: i++ }, done: false } : { done: true } } } } }; Array.from(it).map(o => o.i).join('')",
            "0123456789",
        ),
        (
            "var log = []; Promise.all([1, 2, 3].map(i => ({ then(r) { for (var j = 0; j < 20; j++) ({ j }); r({ i }) } }))).then(v => log.push(v.map(o => o.i).join())); 'ok'",
            "ok",
        ),
        (
            "var a = []; for (var i = 0; i < 20; i++) a.push({ i }); var r = a.reduce((acc, x, idx) => { if (idx === 1) a.length = 2; for (var j = 0; j < 5; j++) ({ j }); acc.push(x); return acc }, []); r.map(o => o.i).join()",
            "0,1",
        ),
        (
            "var a = []; for (var i = 0; i < 40; i++) a.push({ i, s: 'v' + i }); var r = a.filter((x, idx) => { if (idx === 0) a.splice(0, 40); for (var j = 0; j < 5; j++) ({ j }); return true }); r.length",
            "1",
        ),
        ("var s = 'abc'.repeat(10); var out = s.replace(/b/g, () => { for (var j = 0; j < 20; j++) ({ j, s: 'q' + j }); return {} + '' }); out.length", "170"),
        (
            "var p = new Proxy({}, { ownKeys() { var r = []; for (var i = 0; i < 20; i++) r.push('k' + i); return r }, getOwnPropertyDescriptor(t, k) { for (var j = 0; j < 5; j++) ({ j }); return { value: { k }, enumerable: true, configurable: true } }, get(t, k) { return { k } } }); Object.entries(p).map(e => e[1].k).join('').length",
            "50",
        ),
        (
            "var o = {}; for (var i = 0; i < 30; i++) o['x' + i] = { i }; var ks = []; for (var k in o) { if (k === 'x0') for (var q in o) delete o[q]; for (var j = 0; j < 5; j++) ({ j }); ks.push(k) } ks.length",
            "1",
        ),
        (
            "var t = []; for (var i = 0; i < 10; i++) t.push(Symbol('d' + i)); var o = {}; t.forEach(s => o[s] = 1); t = null; for (var j = 0; j < 100; j++) ({ j }); Object.getOwnPropertySymbols(o).map(s => s.description).join('')",
            "d0d1d2d3d4d5d6d7d8d9",
        ),
        (
            "var root = { a: { b: { toJSON() { delete root.a; completa(); return 2 } }, ['c' + 'c']: { d: 3 } } }; JSON.stringify(root)",
            "{\"a\":{\"b\":2,\"cc\":{\"d\":3}}}",
        ),
        // Las claves de estos casos se calculan: un nombre escrito en el codigo ya las sujetaria.
        (
            "var z = 'z'; var o = {}; o[z + 1] = 1; o[z + 2] = 2; o[z + 3] = 3; JSON.stringify(o, function (key, v) { if (v === 1) { delete this[z + 2]; delete this[z + 3]; completa() } key.length; return v })",
            "{\"z1\":1}",
        ),
        (
            "var s = 'y'; var h = {}; h[s + 'a'] = 1; var rep = [s + 'a']; var o = { toJSON() { h = null; rep.length = 0; completa(); var r = {}; r[s + 'a'] = 1; return r } }; JSON.stringify(o, rep)",
            "{\"ya\":1}",
        ),
        (
            "var z = 'z'; var seen = []; JSON.parse('{\"a\":1,\"b\":2}', function (k, v) { if (v === 1) { this.b = (function () { var t = {}; t[z + 1] = 10; t[z + 2] = 20; return t })() } if (v === 10) { delete this[z + 2]; completa() } seen.push(k.length); return v }); seen.join()",
            "1,2,2,1,0",
        ),
        (
            "var p = 'w'; var src = (function () { var src = {}; src[p + 1] = { value: { n: 1 } }; Object.defineProperty(src, p + 2, { enumerable: true, configurable: true, get() { delete src[p + 1]; delete src[p + 3]; completa(); return { value: 2 } } }); src[p + 3] = { value: 3 }; return src })(); var o = Object.defineProperties({}, src); completa(); [o[p + 1].n, o[p + 2], Object.keys(src).length].join()",
            "1,2,1",
        ),
        (
            "var r = 'v'; var o = Object.create(new Proxy({}, { ownKeys() { delete o[r + 1]; delete o[r + 2]; completa(); return [] }, getPrototypeOf() { return null } })); o[r + 1] = 1; o[r + 2] = 2; o.w = 3; var ks = []; for (var k in o) { completa(); ks.push(k) } ks.join()",
            "w",
        ),
    ];
    for (src, want) in cases {
        let mut rt = runtime();
        rt.set_gc_stress(true);
        // Las formas y las claves que ya nadie usa solo se sueltan en una completa.
        rt.register_function("completa", 0, |rt, _| {
            rt.collect_garbage();
            Ok(rsm_js::Value::UNDEFINED)
        });
        let r = ev_in(&mut rt, src);
        rt.run_microtasks().unwrap();
        assert_eq!(r, *want, "{src}");
    }
}

/// Valores leidos de un objeto que el codigo que corre despues puede soltar antes de que la
/// funcion nativa termine con ellos. Cada caso guarda al final lo obtenido donde el recolector lo
/// ve: en estres, marcar o usar algo ya barrido hace fallar la prueba.
#[test]
fn leidos_y_soltados_a_mitad() {
    // (codigo, comprobacion tras las microtareas, resultado)
    let cases: &[(&str, &str, &str)] = &[
        // Array.prototype
        ("var a = [{ toString() { a.length = 0; completa(); return 'b' } }, { toString() { return 'a' } }]; a.sort(); completa()", "'ok'", "ok"),
        (
            "var a = [{ n: 1 }]; a.length = 3; Object.defineProperty(Array.prototype, 1, { configurable: true, get() { a[0] = null; completa() } }); a.sort((x, y) => 0); delete Array.prototype[1]; completa()",
            "a[0].n",
            "1",
        ),
        (
            "var a = [{ n: 1 }]; a.length = 2; Object.defineProperty(Array.prototype, 1, { configurable: true, get() { a[0] = null; completa() } }); var r = a.toSpliced(0, 0); completa()",
            "r[0].n",
            "1",
        ),
        ("var r = [{ n: 1 }].find(function (x, i, a) { a[0] = 0; x = null; completa(); return true }); completa()", "r.n", "1"),
        ("var r = [{ n: 1 }].findLast(function (x, i, a) { a[0] = 0; x = null; completa(); return true }); completa()", "r.n", "1"),
        ("var r = [{ n: 1 }].filter(function (x, i, a) { a[0] = 0; x = null; completa(); return true }); completa()", "r[0].n", "1"),
        (
            "var a = [{ n: 1 }, ,]; Object.defineProperty(Array.prototype, 1, { configurable: true, get() { a[0] = null; completa() } }); var r = a.reduce((x, y) => x.n)",
            "r",
            "1",
        ),
        (
            "var a = [, { n: 1 }]; Object.defineProperty(Array.prototype, 0, { configurable: true, get() { a[1] = null; completa() } }); var r = a.reduceRight((x, y) => x.n)",
            "r",
            "1",
        ),
        (
            "var a = [{ n: 1 }]; a.length = 2; Object.defineProperty(Array.prototype, 1, { configurable: true, get() { a[0] = null; completa() } }); var r = a.shift(); completa()",
            "r.n",
            "1",
        ),
        (
            "var a = [{ n: 1 }]; a.length = 2; var got; Object.defineProperty(Array.prototype, 1, { configurable: true, get() { a[0] = null; completa() }, set(v) { got = v } }); a.reverse(); completa()",
            "got.n",
            "1",
        ),
        (
            "var inner = [0]; var a = [[inner, 2]]; Object.defineProperty(inner, 0, { get() { a[0] = null; inner = null; completa(); return 1 } }); var r = a.flat(2); completa()",
            "r.join()",
            "1,2",
        ),
        (
            "var a = [new Proxy({}, { get(t, k, r) { if (k === Symbol.toPrimitive) { a[0] = null; r = null; completa(); return } return () => 'x' } })]; var s = a.join()",
            "s",
            "x",
        ),
        (
            "var a = [{ n: 1 }]; var p = new Proxy([], { get defineProperty() { a[0] = null; completa(); return undefined } }); a.constructor = { [Symbol.species]: function () { return p } }; a.slice(); completa()",
            "p[0].n",
            "1",
        ),
        ("var a = [{ n: 1 }]; var g = Object.groupBy(a, function (x) { a[0] = null; x = null; completa(); return 'k' }); completa()", "g.k[0].n", "1"),
        // Colecciones
        (
            "var e = [{ n: 1 }]; e.length = 2; Object.defineProperty(Array.prototype, 1, { configurable: true, get() { e[0] = null; completa() } }); var m = new Map([e]); completa()",
            "m.keys().next().value.n",
            "1",
        ),
        (
            "var log = []; var fr = new FinalizationRegistry(h => { completa(); log.push(h.n) }); (() => { fr.register({}, { n: 1 }); fr.register({}, { n: 2 }) })(); completa()",
            "completa(); log.join()",
            "1,2",
        ),
        // Arrays con tipo
        ("var s = [{ valueOf() { s[1] = null; completa(); return 1 } }, { valueOf() { return 2 } }]; var t = new Int32Array(s)", "t.join()", "1,2"),
        ("var a = [{ n: 1 }, { n: 2 }]; var got = []; Uint8Array.from(a, x => { a[1] = null; completa(); got.push(x.n); return 1 })", "got.join()", "1,2"),
        // Prototipo leido de `newTarget` antes de ejecutar mas codigo
        (
            "function F() {} (function () { F.prototype = {} })(); var s = { [Symbol.iterator]() { F.prototype = null; completa(); return [][Symbol.iterator]() } }; var t = Reflect.construct(Int8Array, [s], F); completa()",
            "typeof Object.getPrototypeOf(t)",
            "object",
        ),
        (
            "function F() {} (function () { F.prototype = {} })(); var t = Reflect.construct(Intl.ListFormat, ['en', { get type() { F.prototype = null; completa(); return 'unit' } }], F); completa()",
            "typeof Object.getPrototypeOf(t)",
            "object",
        ),
        // Proxies
        (
            "var r = (function () { return Proxy.revocable({ n: 1 }, { get get() { r.revoke(); completa(); return t => t.n } }) })(); var got = r.proxy.x",
            "got",
            "1",
        ),
        (
            "var z = 'z'; var base = {}; base[z + 1] = 1; base[z + 2] = 2; var inner = new Proxy(base, { getOwnPropertyDescriptor(t, k) { delete base[z + 2]; completa(); k.length; return Reflect.getOwnPropertyDescriptor(t, k) } }); var n = Reflect.ownKeys(new Proxy(inner, { ownKeys() { return [] } })).length",
            "n",
            "0",
        ),
        (
            "var o = (function () { return Object.create(new Proxy({}, { ownKeys() { Object.setPrototypeOf(o, null); completa(); return ['q'] }, getOwnPropertyDescriptor() { return { value: 1, enumerable: true, configurable: true } } })) })(); var ks = []; for (var k in o) ks.push(k)",
            "ks.join()",
            "",
        ),
        // Generadores asincronos, iteradores, RegExp
        (
            "var log = []; async function* g() { await 0 } var it = g(); it.next(); var q = Promise.resolve(1); Object.defineProperty(q, 'constructor', { get() { completa(); return Promise } }); it.return(q).then(v => log.push(v.value + ',' + v.done))",
            "completa(); log.join()",
            "1,true",
        ),
        (
            "var a, r, n = 0; [a = String(1), ...r] = { [Symbol.iterator]: function () { return { next: function () { n++; if (n == 1) return { value: undefined, done: false }; return { get done() { completa(); return n > 3 }, value: n } } } } }; completa()",
            "a + '|' + r.join()",
            "1|2,3",
        ),
        (
            "var p = 'cap'; var re = /x/, x = ['x', p + 15, { toString() { x[1] = 0; completa(); return 'y' } }]; re.exec = function () { return x }; var out = re[Symbol.replace]('x', (m, a, b) => a + b)",
            "out",
            "cap15y",
        ),
        (
            "var k = 'a'; var re = new RegExp(k + 'b'); var n = new RegExp(re, { toString() { re.compile('c'); completa(); return 'g' } }); completa()",
            "n.source + ' ' + n.flags",
            "ab g",
        ),
        // `for-in` con `await` dentro: las claves viven en el iterador de una vuelta a otra.
        (
            "var r = 'v'; var asked = []; var o = Object.create(new Proxy({}, { ownKeys() { delete o[r + 1]; delete o[r + 2]; completa(); return [] }, getPrototypeOf() { return null }, has(t, k) { asked.push(k); return false } })); o[r + 1] = 1; o[r + 2] = 2; o.w = 3; var out = []; (async () => { for (var k in o) { await 0; completa(); var fill = []; for (var i = 0; i < 100; i++) fill.push('x' + i); out.push(k) } out.push('fin') })()",
            "completa(); out.join() + ' ' + asked.join()",
            "w,fin v1,v2",
        ),
    ];
    let mut failed = Vec::new();
    for (src, check, want) in cases {
        let r = std::panic::catch_unwind(|| {
            let mut rt = runtime();
            rt.set_gc_stress(true);
            rt.register_function("completa", 0, |rt, _| {
                rt.collect_garbage();
                Ok(rsm_js::Value::UNDEFINED)
            });
            let first = ev_in(&mut rt, src);
            rt.run_microtasks().unwrap();
            let r = ev_in(&mut rt, check);
            (first, r)
        });
        match r {
            Ok((_, r)) if r == *want => {}
            r => failed.push(format!("{:?}: {}", r.ok(), &src[..src.len().min(100)])),
        }
    }
    assert!(failed.is_empty(), "{} fallan:\n{}", failed.len(), failed.join("\n"));
}

/// Un anfitrion que solo hace llamadas sin codigo no retiene todo lo que crea ni se queda
/// recolectando sin fin.
#[test]
fn api_sin_codigo_no_retiene() {
    let mut rt = runtime();
    let base = rt.memory_usage();
    for i in 0..400_000 {
        let items: Vec<rsm_js::Value> = (0..64).map(|j| rsm_js::Value::from((i + j) as f64)).collect();
        let a = rt.array(&items).unwrap();
        let o = rt.object();
        rt.set_property(o, "a", a).unwrap();
    }
    assert!(rt.memory_usage() < base + (64 << 20), "retiene {} bytes", rt.memory_usage() - base);
    // Lo devuelto por la ultima llamada sigue valido.
    let o = rt.object();
    let a = rt.array(&[rsm_js::Value::from(5.0)]).unwrap();
    rt.set_property(o, "a", a).unwrap();
    let back = rt.get_property(o, "a").unwrap();
    assert_eq!(rt.get_index(back, 0).unwrap().as_number(), Some(5.0));
}

/// `deref` repetido sobre el mismo objetivo no hace crecer la lista de KeepDuringJob.
#[test]
fn deref_repetido() {
    let mut rt = runtime();
    let before = rt.memory_usage();
    // En estres global, menos vueltas: lo que se comprueba es que no crezca.
    let n = if std::env::var_os("RSM_JS_ESTRES").is_some() { "2e4" } else { "1e6" };
    let r = ev_in(&mut rt, &format!("var r = new WeakRef({{}}); for (var i = 0; i < {n}; i++) r.deref(); 'ok'"));
    assert_eq!(r, "ok");
    assert!(rt.memory_usage() < before + (1 << 20), "crece: {} -> {}", before, rt.memory_usage());
}

/// Bucle de microtareas que nunca vacia la cola, con WeakRef nuevos: se conservan (como pide el
/// estandar) pero el bucle acaba por tiempo o por falta de memoria (que corta la cadena) sin
/// colgarse ni pasarse del limite.
#[test]
fn kept_en_bucle_de_microtareas() {
    let mut rt = runtime();
    rt.set_time_budget(Some(std::time::Duration::from_secs(8)));
    ev_in(&mut rt, "var n = 0; function f() { new WeakRef({ big: new Array(1000).fill(n) }); n++; Promise.resolve().then(f) } f()");
    let _ = rt.run_microtasks();
    assert!(!rt.has_pending_microtasks());
    assert!(rt.memory_usage() <= rsm_js::Limits::default().heap_bytes * 2);
}

/// Cadenas grandes creadas por la API sin ejecutar codigo (escenario de la revision): lo
/// entregado sigue valido, y cuando no cabe mas la reserva da un error de memoria en vez de
/// hacer crecer el heap sin tope.
#[test]
fn api_cadenas_grandes_sin_codigo() {
    let mut rt = rsm_js::Runtime::new(rsm_js::Limits { heap_bytes: 32 << 20, ..rsm_js::Limits::default() });
    let o = rt.object();
    let o = rt.root(o);
    let big = "x".repeat(1 << 20);
    let (mut ok, mut err) = (0, 0);
    for _ in 0..2000 {
        match rt.string(&big) {
            Ok(s) => {
                let ov = o.get(&rt);
                rt.set_property(ov, "s", s).unwrap();
                ok += 1;
            }
            Err(e) => {
                assert_eq!(e.name, "RangeError");
                err += 1;
            }
        }
    }
    assert!(ok > 0 && err > 0, "ok {ok} err {err}");
    assert!(rt.memory_usage() < 64 << 20, "{}", rt.memory_usage());
    let ov = o.get(&rt);
    let s = rt.get_property(ov, "s").unwrap();
    assert_eq!(rt.value_to_utf16(s).unwrap().len(), 1 << 20);
}

/// Muchas llamadas sin codigo ni reservas: la lista de temporales tiene tope y lo devuelto por
/// la ultima llamada sigue valido.
#[test]
fn api_tmp_sin_reservar() {
    let mut rt = runtime();
    let o = rt.object();
    let o = rt.root(o);
    let v = rt.object();
    let v = rt.root(v);
    let n = if std::env::var_os("RSM_JS_ESTRES").is_some() { 50_000 } else { 3_000_000 };
    for _ in 0..n {
        let (ov, vv) = (o.get(&rt), v.get(&rt));
        rt.set_property(ov, "a", vv).unwrap();
    }
    let ov = o.get(&rt);
    let a = rt.get_property(ov, "a").unwrap();
    assert_eq!(a, v.get(&rt));
}

fn small_rt() -> rsm_js::Runtime {
    let mut rt = rsm_js::Runtime::new(rsm_js::Limits { heap_bytes: 32 << 20, ..rsm_js::Limits::default() });
    rt.set_time_budget(Some(std::time::Duration::from_secs(60)));
    rt
}

/// Lo vivo de verdad pasa del limite: las reservas de la API no repiten una completa inutil cada
/// vez (antes, miles de completas): sin sitio dan error de memoria.
#[test]
fn api_alloc_con_vivo_en_el_limite() {
    let mut rt = small_rt();
    ev_in(&mut rt, "var keep = []; try { for (;;) keep.push({ a: [1, 2, 3, 4], s: 'x' + keep.length }) } catch (e) { e.name }");
    let g0 = rt.gc_count();
    let chunk = "z".repeat(16 << 10);
    let mut held = Vec::new();
    // Sin sitio, error de memoria; lo que si se creo sigue enraizado y valido.
    for _ in 0..3000 {
        if let Ok(s) = rt.string(&chunk) {
            held.push(rt.root(s));
        }
    }
    assert!(rt.gc_count() - g0 < 100, "completas: {}", rt.gc_count() - g0);
    if let Some(h) = held.first() {
        assert_eq!(rt.value_to_utf16(h.get(&rt)).unwrap().len(), 16 << 10);
    }
}

/// Un valor entregado dos llamadas antes, sin codigo por medio, sigue valido aunque el heap pase
/// del limite.
#[test]
fn api_alloc_suelta_valor_reciente() {
    let mut rt = small_rt();
    ev_in(&mut rt, "var keep = []; try { for (;;) keep.push({ a: [1, 2, 3, 4] }) } catch (e) {} keep.length = keep.length - 2000; 0");
    let a = rt.object();
    rt.set_property(a, "marca", rsm_js::Value::from(42.0)).unwrap();
    let big = "y".repeat(4 << 20);
    for _ in 0..3 {
        let _ = rt.string(&big);
    }
    let m = rt.get_property(a, "marca").unwrap();
    assert_eq!(m.as_number(), Some(42.0));
}

/// Lo que devuelve `host_slot` sigue valido sin codigo por medio aunque el objeto que lo guardaba
/// deje de ser alcanzable, como lo de `get_property`.
#[test]
fn host_slot_conserva_lo_devuelto() {
    let mut rt = small_rt();
    let k = rt.new_host_slot_key();
    let k = rt.root(k);
    let o = rt.eval("var holder = { o: {} }; holder.o", "a.js").unwrap();
    let a = rt.array(&[rsm_js::Value::from(7.0)]).unwrap();
    assert!(rt.set_host_slot(o, k.get(&rt), a));
    // Ejecutar codigo suelta los temporales anteriores: `o` y `a` viven solo por `holder`.
    let holder = rt.eval("let g = []; for (let i = 0; i < 1e5; i++) g.push({ a: [1, 2, 3, 4] }); g = null; holder", "a.js").unwrap();
    let v = rt.host_slot(o, k.get(&rt));
    rt.set_property(holder, "o", rsm_js::Value::NULL).unwrap();
    // Una reserva sin sitio recolecta (y falla: no cabe ni tras recolectar).
    let g0 = rt.gc_count();
    let _ = rt.string(&"z".repeat(48 << 20));
    assert!(rt.gc_count() > g0);
    for i in 0..2000 {
        let _ = rt.array(&[rsm_js::Value::from(i as f64)]);
    }
    assert_eq!(rt.get_index(v, 0).unwrap().as_number(), Some(7.0));
}

/// El anfitrion corre algo en un realm ya retirado (un getter de la ventana de un marco quitado)
/// y se recoge: el activo no se puede soltar, asi que sus raices siguen siendo validas.
#[test]
fn realm_retirado_activo_conserva_sus_raices() {
    let mut rt = runtime();
    let other = rt.create_realm().unwrap();
    let prev = rt.enter_realm(other).unwrap();
    // Solo la raiz del anfitrion alcanza la funcion.
    let f = rt.eval("(function () { return 'sigue' })", "test.js").unwrap();
    let kept = rt.root(f);
    assert!(rt.remove_realm(other));
    rt.collect_garbage();
    // Lo nuevo ocuparia el hueco de la funcion si se hubiera soltado.
    ev_in(&mut rt, "var junk = []; for (var i = 0; i < 3000; i++) junk.push(function () { return 'otro' }); 1");
    let f = kept.get(&rt);
    let r = rt.call_function(f, rsm_js::Value::UNDEFINED, &[]).map(|v| common::show(&mut rt, v));
    assert_eq!(r.ok().as_deref(), Some("sigue"));
    rt.enter_realm(prev).unwrap();
}
