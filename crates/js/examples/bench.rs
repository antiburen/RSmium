//! Microbenchmark del motor: `cargo run --release -p rsm-js --example bench [filtro]`.
//! Cada caso se repite y se informa del mejor tiempo.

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
    ("array densos (1e6)", "(() => { const a = []; for (let i = 0; i < 1e6; i++) a.push(i); let s = 0; for (let i = 0; i < a.length; i++) s += a[i]; return s })()", "499999500000"),
    ("map/filter/reduce (3e5)", "Array.from({length: 3e5}, (_, i) => i).map(x => x * 2).filter(x => x % 3 == 0).reduce((a, b) => a + b, 0)", "29999700000"),
    ("sort con comparador (1e5)", "(() => { let x = 1; const a = []; for (let i = 0; i < 1e5; i++) { x = (x * 16807) % 2147483647; a.push(x) } a.sort((p, q) => p - q); return a[0] < a[1] && a.length })()", "100000"),
    ("concatenacion (1e6)", "(() => { let s = ''; for (let i = 0; i < 1e6; i++) s += 'ab'; return s.length })()", "2000000"),
    ("split/join (1e5)", "'lorem ipsum dolor '.repeat(1e5).split(' ').join('-').length", "1800000"),
    ("JSON ida y vuelta", "(() => { const o = []; for (let i = 0; i < 2e4; i++) o.push({id: i, nombre: 'n' + i, t: [1, 2.5, null, true]}); let r; for (let k = 0; k < 3; k++) r = JSON.parse(JSON.stringify(o)); return r.length })()", "20000"),
    ("regex (5e4 lineas)", "(() => { const s = 'usuario42@ejemplo.com texto 2026-12-16\\n'.repeat(5e4); return s.match(/[\\w.]+@[\\w.]+/g).length + s.replace(/(\\d+)-(\\d+)-(\\d+)/g, '$3/$2/$1').length })()", "2000000"),
    ("Map (3e5)", "(() => { const m = new Map(); for (let i = 0; i < 3e5; i++) m.set('k' + i, i); let s = 0; for (const [, v] of m) s += v; return s })()", "44999850000"),
    ("closures (1e6)", "(() => { const mk = n => () => n; let s = 0; for (let i = 0; i < 1e6; i++) s += mk(i)(); return s })()", "499999500000"),
    ("generador (3e5)", "(() => { function* g(n) { for (let i = 0; i < n; i++) yield i } let s = 0; for (const x of g(3e5)) s += x; return s })()", "44999850000"),
    ("try/catch (2e5)", "(() => { let n = 0; for (let i = 0; i < 2e5; i++) { try { throw i } catch (e) { n += e & 1 } } return n })()", "100000"),
];

fn best(rt: &mut Runtime, src: &str, want: &str) -> Duration {
    let mut best = Duration::MAX;
    let begin = Instant::now();
    for _ in 0..5 {
        let t = Instant::now();
        let r = rt.eval(src, "bench.js").and_then(|v| rt.value_to_string(v));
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
    let mut b = Duration::MAX;
    let mut used = 0;
    for _ in 0..5 {
        let mut rt = Runtime::new(Limits::default());
        let before = rt.memory_usage();
        let t = Instant::now();
        if let Err(e) = rt.eval(&src, "grande.js") {
            println!("    error: {e}");
        }
        b = b.min(t.elapsed());
        rt.collect_garbage();
        used = rt.memory_usage() - before;
    }
    let mib = src.len() as f64 / (1 << 20) as f64;
    println!("{:32} {:9.3} ms   ({:.1} MiB/s; {:.2} MiB de fuente -> {:.2} MiB de heap)", "analizar y compilar", b.as_secs_f64() * 1e3, mib / b.as_secs_f64(), mib, used as f64 / (1 << 20) as f64);
    for (name, src, want) in CASES {
        if !name.contains(&filter) {
            continue;
        }
        let mut rt = Runtime::new(Limits::default());
        let d = best(&mut rt, src, want);
        println!("{name:32} {:9.3} ms   ({} GC)", d.as_secs_f64() * 1e3, rt.gc_count());
    }
}
