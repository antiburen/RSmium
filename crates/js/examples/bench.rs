//! Microbenchmark del motor: `cargo run --release -p rsm-js --example bench [filtro]`.
//! Cada caso se repite y se informa del mejor tiempo, de las recolecciones y del heap
//! estimado al terminar.
#![forbid(unsafe_code)]

use rsm_js::{Limits, Runtime};
use std::time::{Duration, Instant};

const CASES: &[(&str, &str, &str)] = &[
    ("fib recursivo (30)", "function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2) } fib(30)", "832040"),
    ("bucle entero (1e7)", "(() => { let s = 0; for (let i = 0; i < 1e7; i++) s = (s + i) | 0; return s })()", "-2014260032"),
    (
        "propiedades (3e6)",
        "(() => { class P { constructor(x, y) { this.x = x; this.y = y } sum() { return this.x + this.y } } const p = new P(1, 2); let s = 0; for (let i = 0; i < 3e6; i++) { p.x = i & 7; s += p.sum() } return s })()",
        "16500000",
    ),
    ("objetos y GC (1e6)", "(() => { let o = null; for (let i = 0; i < 1e6; i++) o = {i, a: [i], n: i & 1 ? null : o && o.i}; return o.i })()", "999999"),
    (
        "criba (2e6)",
        "(() => { const n = 2e6, a = new Uint8Array(n + 1); let c = 0; for (let i = 2; i <= n; i++) { if (a[i]) continue; c++; for (let j = i * i; j <= n; j += i) a[j] = 1 } return c })()",
        "148933",
    ),
    (
        "array densos (1e6)",
        "(() => { const a = []; for (let i = 0; i < 1e6; i++) a.push(i); let s = 0; for (let i = 0; i < a.length; i++) s += a[i]; return s })()",
        "499999500000",
    ),
    ("map/filter/reduce (3e5)", "Array.from({length: 3e5}, (_, i) => i).map(x => x * 2).filter(x => x % 3 == 0).reduce((a, b) => a + b, 0)", "29999700000"),
    (
        "sort con comparador (1e5)",
        "(() => { let x = 1; const a = []; for (let i = 0; i < 1e5; i++) { x = (x * 16807) % 2147483647; a.push(x) } a.sort((p, q) => p - q); return a[0] < a[1] && a.length })()",
        "100000",
    ),
    ("concatenacion (1e6)", "(() => { let s = ''; for (let i = 0; i < 1e6; i++) s += 'ab'; return s.length })()", "2000000"),
    ("split/join (1e5)", "'lorem ipsum dolor '.repeat(1e5).split(' ').join('-').length", "1800000"),
    (
        "JSON ida y vuelta",
        "(() => { const o = []; for (let i = 0; i < 2e4; i++) o.push({id: i, nombre: 'n' + i, t: [1, 2.5, null, true]}); let r; for (let k = 0; k < 3; k++) r = JSON.parse(JSON.stringify(o)); return r.length })()",
        "20000",
    ),
    (
        "regex (5e4 lineas)",
        "(() => { const s = 'usuario42@ejemplo.com texto 2026-12-16\\n'.repeat(5e4); return s.match(/[\\w.]+@[\\w.]+/g).length + s.replace(/(\\d+)-(\\d+)-(\\d+)/g, '$3/$2/$1').length })()",
        "2000000",
    ),
    (
        "Map (3e5)",
        "(() => { const m = new Map(); for (let i = 0; i < 3e5; i++) m.set('k' + i, i); let s = 0; for (const [, v] of m) s += v; return s })()",
        "44999850000",
    ),
    ("closures (1e6)", "(() => { const mk = n => () => n; let s = 0; for (let i = 0; i < 1e6; i++) s += mk(i)(); return s })()", "499999500000"),
    (
        "generador (3e5)",
        "(() => { function* g(n) { for (let i = 0; i < n; i++) yield i } let s = 0; for (const x of g(3e5)) s += x; return s })()",
        "44999850000",
    ),
    ("try/catch (2e5)", "(() => { let n = 0; for (let i = 0; i < 2e5; i++) { try { throw i } catch (e) { n += e & 1 } } return n })()", "100000"),
    (
        "componentes (framework)",
        r#"(() => {
            const h = (type, props, ...children) => ({ type, props: props || {}, children: children.flat(), key: props && props.key });
            class Component { constructor(props) { this.props = props; this.state = {}; this.dirty = false } setState(p) { this.state = { ...this.state, ...p }; this.dirty = true } }
            class Row extends Component { render() { const { item, sel } = this.props; return h('li', { key: item.id, class: sel ? 'fila activa' : 'fila' }, h('b', null, item.name), ' ', String(item.price)) } }
            class List extends Component { constructor(p) { super(p); this.state = { sel: 0 } } render() { return h('ul', { class: 'lista' }, this.props.items.map(item => h(Row, { key: item.id, item, sel: item.id === this.state.sel }))) } }
            const expand = v => { if (typeof v === 'string') return v; if (typeof v.type === 'function') return expand(new v.type(v.props).render()); return { type: v.type, props: v.props, children: v.children.map(expand) } };
            let ops = 0;
            const diff = (a, b) => { if (typeof a === 'string' || typeof b === 'string') { if (a !== b) ops++; return } if (a.type !== b.type) { ops++; return } for (const k in b.props) if (a.props[k] !== b.props[k]) ops++; for (const k in a.props) if (!(k in b.props)) ops++; const n = Math.max(a.children.length, b.children.length); for (let i = 0; i < n; i++) { if (!a.children[i] || !b.children[i]) ops++; else diff(a.children[i], b.children[i]) } };
            const items = Array.from({ length: 200 }, (_, i) => ({ id: i, name: 'articulo ' + i, price: i * 1.5 }));
            const root = new List({ items });
            let prev = expand(root.render());
            for (let f = 1; f <= 40; f++) { root.setState({ sel: f }); const next = expand(root.render()); diff(prev, next); prev = next }
            return ops })()"#,
        "80",
    ),
    (
        "plantillas de texto (3e4)",
        r#"(() => {
            const esc = s => s.replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
            const tpl = (x, i) => `<article id="a${i}" class="${i % 2 ? 'par' : 'impar'}"><h2>${esc(x.t)}</h2><p>${x.tags.map(t => `<a href="/t/${encodeURIComponent(t)}">${t.toUpperCase()}</a>`).join(', ')}</p></article>`;
            let n = 0;
            for (let i = 0; i < 3e4; i++) n += tpl({ t: 'Titulo <' + i + '> & "mas"', tags: ['uno', 'dos tres'] }, i).trim().length;
            return n })()"#,
        "4897780",
    ),
    (
        "colecciones (2e5)",
        r#"(() => {
            const m = new Map(), s = new Set(), by = {};
            for (let i = 0; i < 2e5; i++) { const k = i % 5000; m.set(k, (m.get(k) || 0) + 1); s.add('id' + k); const g = 'g' + (i % 97); (by[g] || (by[g] = [])).push(i) }
            let t = 0;
            for (const [k, v] of m) t += k * v;
            for (const k of Object.keys(by)) t += by[k].length;
            s.forEach(x => { if (s.has(x)) t++ });
            return t })()"#,
        "500105000",
    ),
    (
        "clases y eventos (3e5)",
        r#"(() => {
            class Emitter { #h = new Map(); on(t, f) { const l = this.#h.get(t); l ? l.push(f) : this.#h.set(t, [f]); return this } emit(t, ...a) { const l = this.#h.get(t); if (l) for (const f of l) f.apply(this, a) } }
            class Store extends Emitter { constructor() { super(); this.n = 0; this.log = 0 } get total() { return this.n } set total(v) { this.n = v; this.emit('change', v) } add(x) { this.total += x; return this } }
            const st = new Store(); st.on('change', v => { st.log += v & 1 });
            for (let i = 0; i < 3e5; i++) st.add(i & 3);
            return st.n + ':' + st.log })()"#,
        "450000:150000",
    ),
    (
        "acceso polimorfico (2e6)",
        r#"(() => {
            const a = [{ t: 1, v: 1 }, { v: 2, t: 2 }, { z: 0, t: 3, v: 3 }, { y: 0, v: 4, t: 4 }, Object.create({ v: 5 })];
            let s = 0;
            for (let i = 0; i < 2e6; i++) s += a[i % 5].v;
            return s })()"#,
        "6000000",
    ),
    (
        "modulos y cierres (2e6)",
        r#"(() => {
            const mod = (() => { let n = 0; const inc = d => { n += d }; const get = () => n; return { inc, get } })();
            const clamp = (x, a, b) => Math.min(Math.max(x, a), b);
            for (let i = 0; i < 2e6; i++) mod.inc(clamp(i, 0, 3));
            return mod.get() })()"#,
        "5999994",
    ),
    (
        "analizador de texto",
        r#"(() => {
            const src = 'let total = 10.5 * (precio + iva_2) / 3; // nota\nif (total >= 100) { avisar("caro") }\n'.repeat(1500);
            let i = 0, ids = 0, nums = 0, ops = 0, strs = 0;
            const isId = c => c >= 97 && c <= 122 || c >= 65 && c <= 90 || c === 95 || c >= 48 && c <= 57;
            while (i < src.length) {
                const c = src.charCodeAt(i);
                if (c === 32 || c === 10) { i++; continue }
                if (c === 47 && src[i + 1] === '/') { while (src[i] !== '\n') i++; continue }
                if (c === 34) { i++; while (src[i] !== '"') i++; i++; strs++; continue }
                if (c >= 48 && c <= 57) { while (c === 46 || isId(src.charCodeAt(i)) || src[i] === '.') i++; nums++; continue }
                if (isId(c)) { const b = i; while (isId(src.charCodeAt(i))) i++; if (src.slice(b, i).length) ids++; continue }
                ops++; i++ }
            return [ids, nums, ops, strs].join() })()"#,
        "10500,4500,22500,1500",
    ),
    (
        "promesas y async (5e4)",
        r#"var salida = 0; (() => {
            const paso = v => Promise.resolve(v).then(x => x + 1);
            const tarea = async n => { let s = 0; for (let i = 0; i < n; i++) s += await paso(i); return s };
            Promise.all(Array.from({ length: 50 }, () => tarea(1000))).then(r => { salida = r.reduce((a, b) => a + b, 0) }) })()"#,
        "25025000",
    ),
    (
        "coma flotante y matrices",
        r#"(() => {
            const n = 90, mk = f => { const m = []; for (let i = 0; i < n; i++) { const r = new Float64Array(n); for (let j = 0; j < n; j++) r[j] = f(i, j); m.push(r) } return m };
            const a = mk((i, j) => i + j), b = mk((i, j) => i - j), c = mk(() => 0);
            for (let i = 0; i < n; i++) for (let j = 0; j < n; j++) { let s = 0; for (let k = 0; k < n; k++) s += a[i][k] * b[k][j]; c[i][j] = s }
            return c[3][4] + c[89][89] })()"#,
        "-240045",
    ),
];

fn best(rt: &mut Runtime, src: &str, want: &str) -> Duration {
    let mut best = Duration::MAX;
    let begin = Instant::now();
    for _ in 0..5 {
        let t = Instant::now();
        // Las cadenas de promesas dejan su resultado en `salida`.
        let r = rt.eval(src, "bench.js").and_then(|v| rt.run_microtasks().map(|()| v));
        let r = r.and_then(|v| if v.is_undefined() { rt.eval("salida", "bench.js") } else { Ok(v) });
        let r = r.and_then(|v| rt.value_to_string(v));
        let d = t.elapsed();
        match r {
            Ok(s) if s == want => best = best.min(d),
            Ok(s) => println!("    resultado inesperado: {s} (se esperaba {want})"),
            Err(e) => println!("    error: {e}"),
        }
        if begin.elapsed() > Duration::from_secs(5) {
            break;
        }
    }
    best
}

/// Paquete de modulos al estilo de un empaquetador: casi nada llega a ejecutarse.
fn bundle(modules: usize) -> String {
    let unit = r#"
MOD: function (module, exports, require) {
    "use strict";
    var base = require(DEP), cache = {}, opts = { delay: 250, retries: 3, labels: ["alta", "baja"] };
    function normalize(value, fallback) {
        if (value === null || value === undefined) { return fallback }
        if (typeof value === "string") { value = value.trim().toLowerCase() }
        for (var i = 0; i < opts.labels.length; i++) { if (opts.labels[i] === value) { return { index: i, label: value } } }
        return cache[value] || (cache[value] = { index: -1, label: String(value) });
    }
    class Widget extends (base.Widget || Object) {
        constructor(node, options) { super(node, options); this.node = node; this.options = Object.assign({}, opts, options); this.items = [] }
        update(list) {
            const next = list.filter(x => x && x.visible).map((x, i) => ({ ...x, order: i, key: `${x.id}-${i}` }));
            for (const it of next) { try { this.render(it) } catch (e) { this.fail(e, it) } }
            this.items = next; return this;
        }
        render({ id, order = 0, key }) { var el = this.node.ownerDocument.createElement("div"); el.setAttribute("data-key", key); el.textContent = `${id}:${order}`; this.node.appendChild(el); return el }
        fail(error, item) { switch (error && error.name) { case "TypeError": this.items.length = 0; break; case "RangeError": this.options.retries--; break; default: throw error } }
    }
    exports.Widget = Widget;
    exports.normalize = normalize;
    exports.install = function (target) { return target.use(function (ctx, next) { ctx.state = normalize(ctx.state, "baja"); return next().then(function (r) { return r ? ctx.done(r) : null }) }) };
},"#;
    let mut s = String::from(
        "var app = (function (modules) { var loaded = {}; function require(id) { if (loaded[id]) return loaded[id].exports; var m = loaded[id] = { exports: {} }; modules[id].call(m.exports, m, m.exports, require); return m.exports } require(0); return require })({",
    );
    for i in 0..modules {
        s.push_str(&unit.replace("MOD", &i.to_string()).replace("DEP", &(i + 1).min(if i < 8 { 8 } else { i }).to_string()));
    }
    s.push_str("})");
    s
}

/// Tiempo y heap retenido al cargar un fuente grande.
fn startup(name: &str, src: &str) {
    let mut b = Duration::MAX;
    let mut used = 0;
    for _ in 0..5 {
        let mut rt = Runtime::new(Limits::default());
        let before = rt.memory_usage();
        let t = Instant::now();
        if let Err(e) = rt.eval(src, "grande.js") {
            println!("    error: {e}");
        }
        b = b.min(t.elapsed());
        rt.collect_garbage();
        used = rt.memory_usage() - before;
    }
    let mib = src.len() as f64 / (1 << 20) as f64;
    println!(
        "{name:32} {:9.3} ms   ({:.1} MiB/s; {:.2} MiB de fuente -> {:.2} MiB de heap)",
        b.as_secs_f64() * 1e3,
        mib / b.as_secs_f64(),
        mib,
        used as f64 / (1 << 20) as f64
    );
}

fn main() {
    let filter = std::env::args().nth(1).unwrap_or_default();
    let t = Instant::now();
    const N: u32 = 50;
    let mut mem = 0;
    for _ in 0..N {
        mem = Runtime::new(Limits::default()).memory_usage();
    }
    println!("{:32} {:9.3} ms   ({} KiB de heap)", "crear runtime", t.elapsed().as_secs_f64() * 1e3 / N as f64, mem >> 10);
    // Analisis y compilacion de un fuente grande y realista.
    let unit = "function mod_N(e, t, n) { 'use strict'; var r = n(1), o = { a: 1, 'b-c': [1, 2, 3], get d() { return this.a } }; if (e.x && t.y !== null || !r) { for (var i = 0; i < t.length; i++) { o.a += t[i] * 2 - r(i) } } else { return e ? t : n } class K extends r.Base { m({ p, q = 5 }) { return `${p}:${q}` } } return (x) => x.map((y) => y + o.a) }\n";
    let src: String = (0..3000).map(|i| unit.replace("_N", &i.to_string())).collect();
    for (name, src) in [("analizar y compilar", src), ("arranque de paquete grande", bundle(600))] {
        if name.contains(&filter) {
            startup(name, &src);
        }
    }
    if "pausa del recolector".contains(&filter) {
        // Coste de un ciclo con muchos objetos vivos, que es lo que nota una pagina.
        let mut rt = Runtime::new(Limits::default());
        let src = "var vivo = []; for (let i = 0; i < 2e5; i++) vivo.push({ id: i, nombre: 'n' + i, hijos: [i, i + 1], f() { return i } })";
        if let Err(e) = rt.eval(src, "vivo.js") {
            println!("    error: {e}");
        }
        rt.collect_garbage();
        let mut d = Duration::MAX;
        for _ in 0..8 {
            let t = Instant::now();
            rt.collect_garbage();
            d = d.min(t.elapsed());
        }
        println!("{:32} {:9.3} ms   ({:.1} MiB de heap)", "pausa del recolector", d.as_secs_f64() * 1e3, rt.memory_usage() as f64 / (1 << 20) as f64);
    }
    for (name, src, want) in CASES {
        if !name.contains(&filter) {
            continue;
        }
        let mut rt = Runtime::new(Limits::default());
        let d = best(&mut rt, src, want);
        // Heap al terminar, sin recoger: lo que el caso deja ocupado entre recolecciones.
        let mib = rt.memory_usage() as f64 / (1 << 20) as f64;
        println!("{name:32} {:9.3} ms   ({} GC; {mib:.1} MiB)", d.as_secs_f64() * 1e3, rt.gc_count());
    }
}
