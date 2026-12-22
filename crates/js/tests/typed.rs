//! Copias de typed arrays y ArrayBuffer: los caminos de bloque dan lo mismo que copiar elemento a
//! elemento, respetan el solapamiento, los buffers separados por el camino y los bits de un NaN.

#![forbid(unsafe_code)]

mod common;

use common::{ev_in, runtime};
use rsm_js::{Runtime, Value};

/// Utilidades comunes: tipos, valores con casos limite, bytes de una vista y error lanzado.
const PRELUDE: &str = r#"
const kinds = [Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array, Uint32Array, Float32Array, Float64Array];
const bigKinds = [BigInt64Array, BigUint64Array];
const edges = [0, -0, 1, -1, 0.5, 1.5, 2.5, -2.5, 126.5, 127, 128, -128, -129, 254.5, 255, 255.5, 256, 32767, 32768, -32769,
    65535, 65536, 2147483647, 2147483648, -2147483649, 4294967295, 4294967297, 1e21, -1e21, 1e-50, 16777217, 3.4e38, 1e39,
    9007199254740993, Infinity, -Infinity, NaN];
// Mas largo que una tanda de la conversion y que un tramo de la copia.
const many = [];
for (let i = 0; i < 1500; i++) many.push(edges[i % edges.length]);
const manyBig = [];
for (let i = 0; i < 700; i++) manyBig.push([0n, 1n, -1n, 2n ** 63n, -(2n ** 63n), 2n ** 64n + 5n, 123456789012345n][i % 7]);
const bytes = a => new Uint8Array(a.buffer, a.byteOffset, a.byteLength).join();
const err = f => { try { f(); return 'ok'; } catch (e) { return e.constructor.name; } };
"#;

fn js(src: &str) -> String {
    js_in(&mut runtime(), src)
}

fn js_in(rt: &mut Runtime, src: &str) -> String {
    ev_in(rt, &format!("{PRELUDE}\n{src}"))
}

/// Con `detach(buffer)`, que separa el buffer como una transferencia.
fn js_detach(src: &str) -> String {
    let mut rt = runtime();
    rt.register_function("detach", 1, |rt, call| {
        rt.detach_array_buffer(call.arg(0));
        Ok(Value::UNDEFINED)
    });
    js_in(&mut rt, src)
}

#[test]
fn cada_par_de_tipos_copia_como_elemento_a_elemento() {
    let r = js(r#"
    const bad = [];
    function run(list, values) {
        for (const S of list) {
            // Vista desplazada: el origen no empieza en el byte 0.
            const base = new S(values.length + 1);
            for (let i = 0; i < values.length; i++) base[i + 1] = values[i];
            const s = base.subarray(1);
            for (const T of list) {
                const name = S.name + '>' + T.name;
                const want = new T(s.length);
                for (let i = 0; i < s.length; i++) want[i] = s[i];
                const a = new T(s.length + 5);
                a.set(s, 3);
                if (bytes(a.subarray(3, -2)) !== bytes(want) || a[0] || a[1] || a[2] || a[a.length - 1]) bad.push('set ' + name);
                if (bytes(new T(s)) !== bytes(want)) bad.push('ctor ' + name);
                const sp = s.slice();
                sp.constructor = { [Symbol.species]: T };
                const out = sp.slice(1);
                if (out.constructor !== T || bytes(out) !== bytes(want.subarray(1))) bad.push('slice ' + name);
            }
            // Desde un array de numeros.
            const w = new S(values.length);
            for (let i = 0; i < values.length; i++) w[i] = values[i];
            const a = new S(values.length + 2);
            a.set(values, 2);
            if (bytes(a.subarray(2)) !== bytes(w)) bad.push('set array ' + S.name);
            if (bytes(new S(values)) !== bytes(w)) bad.push('ctor array ' + S.name);
        }
    }
    run(kinds, many);
    run(bigKinds, manyBig);
    bad.join()
    "#);
    assert_eq!(r, "");
}

#[test]
fn entre_tipos_iguales_se_conservan_los_bits_de_un_nan() {
    let r = js(r#"
    const bad = [];
    for (const [T, raw] of [[Float32Array, [1, 0, 192, 255]], [Float64Array, [7, 0, 0, 0, 0, 0, 248, 255]]]) {
        const s = new T(3);
        new Uint8Array(s.buffer).set(raw, T.BYTES_PER_ELEMENT);
        const want = bytes(s);
        const a = new T(3);
        a.set(s);
        const sp = s.slice();
        if (bytes(a) !== want || bytes(new T(s)) !== want || bytes(sp) !== want) bad.push(T.name);
        if (bytes(new T(s.buffer.slice(0))) !== want) bad.push('buffer ' + T.name);
        s.copyWithin(0, 1);
        if (bytes(s).indexOf(raw.join()) !== 0) bad.push('copyWithin ' + T.name);
    }
    bad.join()
    "#);
    assert_eq!(r, "");
}

#[test]
fn set_en_el_mismo_buffer_lee_todo_antes_de_escribir() {
    let r = js(r#"
    const buf = new ArrayBuffer(4000);
    const u = new Uint8Array(buf);
    const init = () => { for (let i = 0; i < u.length; i++) u[i] = i % 251; };
    const bad = [];
    init(); u.set(u.subarray(0, 3000), 10);
    for (let i = 0; i < 3000; i++) if (u[10 + i] !== i % 251) { bad.push('adelante'); break; }
    init(); u.set(u.subarray(10, 3010));
    for (let i = 0; i < 3000; i++) if (u[i] !== (i + 10) % 251) { bad.push('atras'); break; }
    // Otro tipo sobre los mismos bytes: se encoge.
    init();
    const s16 = new Uint16Array(buf, 0, 1500);
    const w16 = Array.from(s16, x => x & 255);
    u.set(s16, 1);
    if (u.subarray(1, 1501).join() !== w16.join()) bad.push('16>8');
    // Y se ensancha.
    init();
    const s8 = new Uint8Array(buf, 0, 900);
    const w8 = s8.join();
    const t32 = new Uint32Array(buf);
    t32.set(s8);
    if (t32.subarray(0, 900).join() !== w8) bad.push('8>32');
    bad.join()
    "#);
    assert_eq!(r, "");
}

#[test]
fn slice_sobre_el_mismo_buffer_copia_hacia_delante() {
    let r = js(r#"
    function over(T, len, offset, start, end, View = T) {
        const a = new T(len);
        for (let i = 0; i < len; i++) a[i] = i + 1;
        a.constructor = { [Symbol.species]: function (n) { return new View(a.buffer, offset * T.BYTES_PER_ELEMENT, n); } };
        a.slice(start, end);
        return a.join();
    }
    // El mismo tipo repite lo ya copiado; si el destino va antes, es una copia normal; otro tipo de
    // igual contenido va elemento a elemento.
    [over(Uint8Array, 8, 2, 0, 6), over(Int16Array, 8, 2, 0, 6), over(Uint8Array, 8, 0, 2, 8), over(Uint8Array, 6, 1, 0, 5, Int8Array)].join(' ')
    "#);
    assert_eq!(r, "1,2,1,2,1,2,1,2 1,2,1,2,1,2,1,2 3,4,5,6,7,8,7,8 1,1,1,1,1,1");
}

#[test]
fn un_array_que_puede_ejecutar_codigo_va_por_el_camino_general() {
    let r = js(r#"
    const out = [];
    const run = src => { const a = new Uint8Array(3); a.set(src); return a.join() + '/' + new Uint8Array(src).join(); };
    // Un getter y un valueOf ven y cambian lo que aun no se ha leido.
    const g = [1, 2, 3];
    Object.defineProperty(g, 0, { get() { g[1] = 9; return 4; }, configurable: true });
    const a = new Uint8Array(3); a.set(g); out.push(a.join());
    const v = [{ valueOf() { v[2] = 7; return 1; } }, 2, 3];
    const b = new Uint8Array(3); b.set(v); out.push(b.join());
    // Huecos: se leen del prototipo.
    Array.prototype[1] = 5;
    out.push(run([1, , 3]));
    delete Array.prototype[1];
    out.push(run(['4', true, null]));
    out.push(run(new Proxy([1, 2, 3], { get: (t, k) => k === '0' ? 8 : t[k] })));
    // Iteracion cambiada: solo la usa el constructor.
    const own = [1, 2, 3];
    own[Symbol.iterator] = function* () { yield 6; };
    out.push(run(own));
    const it = Array.prototype[Symbol.iterator];
    Array.prototype[Symbol.iterator] = function* () { yield 7; };
    out.push(run([1, 2, 3]));
    Array.prototype[Symbol.iterator] = it;
    out.join(' ')
    "#);
    assert_eq!(r, "4,9,3 1,2,7 1,5,3/1,5,3 4,1,0/4,1,0 8,2,3/8,2,3 1,2,3/6 1,2,3/7");
}

#[test]
fn errores_en_su_orden() {
    let r = js(r#"
    const big = new BigInt64Array(2), num = new Uint8Array(2);
    [
        err(() => num.set(big, 1)),
        err(() => num.set(big)),
        err(() => big.set(num)),
        err(() => new Uint8Array(big)),
        err(() => new BigInt64Array(num)),
        err(() => big.set([1])),
        err(() => num.set([1n])),
        err(() => new Uint8Array([1n])),
        err(() => new BigInt64Array([1])),
        err(() => num.set([1, 2, 3])),
        err(() => num.set([1], -1)),
        err(() => num.set([1], Infinity)),
        err(() => num.set(num, 1)),
    ].join()
    "#);
    assert_eq!(r, "RangeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,RangeError,RangeError,RangeError,RangeError");
}

#[test]
fn un_buffer_separado_a_mitad_de_los_argumentos() {
    let r = js_detach(
        r#"
    const out = [];
    const make = () => new Uint8Array([1, 2, 3, 4]);
    const off = (a, v) => ({ valueOf() { detach(a.buffer); return v; } });
    let a = make(); out.push(err(() => a.set([9], off(a, 0))));
    a = make(); let s = make(); out.push(err(() => a.set(s, off(s, 0))));
    a = make(); out.push(err(() => a.fill(off(a, 1))));
    a = make(); out.push(err(() => a.fill(1, off(a, 0))));
    a = make(); out.push(err(() => a.slice(off(a, 0))));
    a = make(); out.push(err(() => a.copyWithin(0, off(a, 1))));
    // Con longitud 0 no se vuelve a mirar el origen.
    a = make(); out.push(err(() => a.slice(off(a, 4))));
    // Los elementos posteriores se convierten aunque ya no se puedan escribir.
    a = make(); let seen = 0;
    out.push(err(() => a.set([off(a, 1), { valueOf() { seen++; return 2; } }])) + seen);
    // El constructor de especie separa el original o devuelve uno separado.
    a = make(); a.constructor = { [Symbol.species]: function (n) { detach(a.buffer); return new Uint8Array(n); } };
    out.push(err(() => a.slice()));
    let b = make().buffer; b.constructor = { [Symbol.species]: function (n) { detach(b); return new ArrayBuffer(n); } };
    out.push(err(() => b.slice()));
    b = make().buffer; b.constructor = { [Symbol.species]: function (n) { const x = new ArrayBuffer(n); detach(x); return x; } };
    out.push(err(() => b.slice()));
    // Un origen ya separado.
    s = make(); detach(s.buffer);
    out.push(err(() => new Uint8Array(s)), err(() => make().set(s)), err(() => s.fill(0)), err(() => s.slice()));
    out.join()
    "#,
    );
    assert_eq!(r, "TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,ok,ok1,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError");
}

#[test]
fn fill_escribe_lo_mismo_que_asignar_uno_a_uno() {
    let r = js(r#"
    const bad = [];
    // Mas de 64 KiB, para pasar por los tramos de la repeticion.
    const n = 40000;
    for (const T of kinds) for (const v of [0, -1, 1.5, 257, 65537, -2147483649, NaN, Infinity]) {
        const a = new T(n + 2), w = new T(n + 2);
        a.fill(v, 1, -1);
        for (let i = 1; i <= n; i++) w[i] = v;
        if (bytes(a) !== bytes(w)) bad.push(T.name + ' ' + v);
    }
    for (const T of bigKinds) {
        const a = new T(9000), w = new T(9000);
        a.fill(-5n, -8000);
        for (let i = 1000; i < 9000; i++) w[i] = -5n;
        if (bytes(a) !== bytes(w)) bad.push(T.name);
    }
    const e = new Uint8Array(4);
    e.fill(1, 3, 1); e.fill(1, 9);
    bad.join() + e.join()
    "#);
    assert_eq!(r, "0,0,0,0");
}

#[test]
fn array_buffer_slice_copia_el_tramo() {
    let r = js(r#"
    const a = new Uint8Array(10000);
    for (let i = 0; i < a.length; i++) a[i] = i % 253;
    const s = new Uint8Array(a.buffer.slice(3, -5));
    const want = a.subarray(3, -5).join();
    const b = a.buffer.slice(0, 4);
    b.constructor = { [Symbol.species]: function () { return new ArrayBuffer(6); } };
    [s.join() === want, s.length, new Uint8Array(b.slice(1)).join(), a.buffer.slice(5, 2).byteLength].join(' ')
    "#);
    assert_eq!(r, "true 9992 1,2,3,0,0,0 0");
}

#[test]
fn con_memoria_compartida() {
    let mut rt = runtime();
    rt.expose_shared_array_buffer();
    let r = js_in(
        &mut rt,
        r#"
    const bad = [];
    const sab = new SharedArrayBuffer(12000);
    const u = new Uint8Array(sab);
    const init = () => { for (let i = 0; i < u.length; i++) u[i] = i % 251; };
    const plain = new Uint8Array(12000);
    for (let i = 0; i < plain.length; i++) plain[i] = i % 251;
    init();
    if (new Uint8Array(u).join() !== plain.join()) bad.push('ctor');
    if (u.slice(5, 9000).join() !== plain.slice(5, 9000).join()) bad.push('slice');
    if (new Float32Array(new Int16Array(sab, 0, 3000)).join() !== new Float32Array(new Int16Array(plain.buffer, 0, 3000)).join()) bad.push('convertir');
    const dst = new Uint16Array(6000);
    dst.set(u.subarray(0, 5000), 7);
    if (dst.subarray(7, 5007).join() !== plain.subarray(0, 5000).join()) bad.push('set desde compartida');
    u.fill(0); u.set(plain.subarray(0, 8000), 9);
    if (u.subarray(9, 8009).join() !== plain.subarray(0, 8000).join() || u[8] || u[8009]) bad.push('set hacia compartida');
    u.fill(0); u.set([1.5, -1, 300], 4001);
    if (u.subarray(4000, 4005).join() !== '0,1,255,44,0') bad.push('set array');
    // Solapamiento dentro de la compartida, con el mismo tipo y con otro.
    init(); u.set(u.subarray(0, 9000), 3);
    for (let i = 0; i < 9000; i++) if (u[3 + i] !== i % 251) { bad.push('solapado'); break; }
    init();
    const w = Array.from(new Uint16Array(sab, 0, 3000), x => x & 255).join();
    u.set(new Uint16Array(sab, 0, 3000), 1);
    if (u.subarray(1, 3001).join() !== w) bad.push('solapado 16>8');
    const f = new Int16Array(sab, 2, 5000);
    u.fill(0); f.fill(-2);
    if (!f.every(x => x === -2) || u[0] || u[1] || u[10002]) bad.push('fill');
    const c = new Uint8Array(sab, 0, 8);
    init(); c.constructor = { [Symbol.species]: function (n) { return new Uint8Array(sab, 2, n); } };
    c.slice(0, 6);
    if (c.join() !== '0,1,0,1,0,1,0,1') bad.push('slice solapado ' + c.join());
    bad.join()
    "#,
    );
    assert_eq!(r, "");
}
