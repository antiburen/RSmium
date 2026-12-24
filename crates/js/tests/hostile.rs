//! Scripts hostiles: ni panicos, ni desbordes de la pila nativa, ni bucles sin fin.
//! Los hilos de prueba tienen 2 MiB de pila.
#![forbid(unsafe_code)]

mod common;
use common::{ev, ev_in, runtime};
use rsm_js::{ErrorKind, Limits, Runtime};
use std::time::Duration;

/// CPU gastada por este hilo: los topes de estas pruebas miden lo que cuesta, no cuanto se espera
/// turno en un equipo cargado (RULES, regla 9).
fn cpu() -> Duration {
    rsm_sys::process::current_thread_cpu_time().unwrap()
}

/// Para `src`: en estres, con cientos de miles de objetos vivos cada caso tardaria horas y no
/// probaria nada que no prueben los demas; la recoleccion sobre esas estructuras se pide aparte.
fn sized(src: &str) -> Runtime {
    let mut rt = runtime();
    if src.contains("e5") {
        rt.set_gc_stress(false);
    }
    rt
}

#[test]
fn recursion_infinita() {
    for src in [
        "function f() { return f() } f()",
        "var f = () => f(); f()",
        "class A { constructor() { new A } } new A",
        "var o = {get x() { return this.x }}; o.x",
        "var o = {toString() { return '' + this }}; '' + o",
        "function f() { [1].forEach(f) } f()",
        "function f() { [2, 1].sort(f) } f()",
        "function f() { 'a'.replace(/a/, f) } f()",
        "function f() { JSON.stringify({toJSON: f}) } f()",
        "function f() { eval('f()') } f()",
        "function f() { Reflect.apply(f, null, []) } f()",
        "function f() { new Function('f()')() } f()",
        "var p = new Proxy({}, {}); for (var i = 0; i < 1e5; i++) p = new Proxy(p, {}); p.x",
        "var p = new Proxy(function () {}, {}); for (var i = 0; i < 1e5; i++) p = new Proxy(p, {}); p()",
        "var p = {}; p = new Proxy(p, {get(t, k, r) { return r[k] }}); p.x",
        "var f = function () {}; for (var i = 0; i < 1e5; i++) f = f.bind(); f()",
        "var f = function () {}; for (var i = 0; i < 1e5; i++) f = f.bind(); ({}) instanceof f",
        "function* g() { yield* g() } [...g()]",
        "var it = {[Symbol.iterator]() { return [...it] }}; [...it]",
        "class A { static [Symbol.hasInstance](x) { return x instanceof A } } 1 instanceof A",
        "var a = []; for (var i = 0; i < 1e5; i++) a = [a]; a.flat(Infinity)",
    ] {
        let r = ev_in(&mut sized(src), src);
        assert!(r.starts_with("RangeError"), "{src}: {r}");
    }
    // El error es capturable y la maquina sigue funcionando.
    assert_eq!(ev("function f() { f() } try { f() } catch (e) { e instanceof RangeError }"), "true");
    assert_eq!(ev("var n = 0; function f() { n++; f() } try { f() } catch (e) {} n > 5000"), "true");
}

#[test]
fn estructuras_anidadas() {
    // Estructuras profundas que no deben recurrir al recolectar ni al serializar.
    for src in [
        "var a = []; for (var i = 0; i < 3e5; i++) a = [a]; typeof a",
        "var s = 'x'; for (var i = 0; i < 3e5; i++) s = s + 'abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyz'.slice(i % 9); s.length > 1e6",
        "var o = null; for (var i = 0; i < 3e5; i++) o = Object.create(o); typeof o",
        "var f = null; for (var i = 0; i < 3e5; i++) { let g = f; f = () => g } typeof f",
    ] {
        let mut rt = sized(src);
        let r = ev_in(&mut rt, src);
        assert!(!r.contains("Error"), "{src}: {r}");
        rt.collect_garbage();
    }
    for src in [
        "var a = []; for (var i = 0; i < 1e5; i++) a = [a]; JSON.stringify(a)",
        "JSON.parse('['.repeat(1e5))",
        "var a = []; for (var i = 0; i < 1e5; i++) a = [a]; try { String(a); 'RangeError' } catch (e) { e.name }",
        "JSON.parse('['.repeat(1500) + ']'.repeat(1500), (k, v) => v)",
    ] {
        let r = ev_in(&mut sized(src), src);
        assert!(r.starts_with("RangeError"), "{src}: {r}");
    }
}

#[test]
fn fuentes_anidadas() {
    let mut rt = runtime();
    for (a, m, b) in [
        ("(", "1", ")"),
        ("[", "", "]"),
        ("{", "", "}"),
        ("f(", "", ")"),
        ("a=>", "1", ""),
        ("!", "1", ""),
        ("(function(){", "", "})()"),
        ("`${", "1", "}`"),
        ("a=", "1", ""),
        ("({a:", "1", "})"),
        ("new ", "a", ""),
    ] {
        let s = format!("{}{m}{}", a.repeat(100_000), b.repeat(100_000));
        let e = rt.eval(&s, "t.js").unwrap_err();
        assert!(e.name == "RangeError" || e.name == "SyntaxError", "{a}: {e}");
    }
    // Cadenas largas pero planas o de asociacion izquierda: deben funcionar.
    for (s, want) in [
        (format!("{}1", "1+".repeat(50_000)), "50001"),
        (format!("{}1", "0||".repeat(50_000)), "1"),
        (format!("{}7", "0?1:".repeat(50_000)), "7"),
        (format!("var o = {{}}; o.o = o; o{}.o === o", ".o".repeat(10_000)), "true"),
        (format!("var f = () => f; f{} === f", "()".repeat(10_000)), "true"),
        (format!("{} 5", "if (0) 1; else ".repeat(20_000)), "5"),
        (format!("[{}].length", "1,".repeat(100_000)), "100000"),
        (format!("({}1)", "1,".repeat(100_000)), "1"),
    ] {
        assert_eq!(ev_in(&mut rt, &s), want, "{}", &s[..30]);
    }
    // Profundidad razonable de codigo real.
    let s = format!("{}42{}", "(".repeat(600), ")".repeat(600));
    assert_eq!(ev_in(&mut rt, &s), "42");
    let s = format!("{}7{}", "(function(){return ".repeat(200), "})()".repeat(200));
    assert_eq!(ev_in(&mut rt, &s), "7");
}

/// El `pattern` de un campo se busca fuera de los guiones, con su mismo tope de pasos.
#[test]
fn un_pattern_catastrofico_se_corta() {
    assert_eq!(rsm_js::pattern_matches("(a+)+$", &("a".repeat(40) + "b")), None);
    assert_eq!(rsm_js::pattern_matches("(a+)+$", &"a".repeat(40)), Some(true));
    assert_eq!(rsm_js::pattern_matches("[0-9]+", "12x"), Some(false));
    assert_eq!(rsm_js::pattern_matches("(", "x"), Some(true));
}

#[test]
fn expresiones_regulares_catastroficas() {
    for src in [
        "/^(a+)+$/.test('a'.repeat(40) + 'b')",
        "/(x+x+)+y/.test('x'.repeat(60))",
        "/(a|aa)+$/.test('a'.repeat(60) + 'b')",
        "/(.*)*b/.test('a'.repeat(5000))",
        "/(a*)*c/.test('a'.repeat(50))",
        "/(?:(?:(?:a{0,1000}){0,1000}){0,1000})b/.test('a'.repeat(500))",
        "/((a{1,9}){1,9}){1,9}$/.test('a'.repeat(300) + 'b')",
    ] {
        let t = cpu();
        let r = ev(src);
        assert!(r == "false" || r.contains("too complex") || r == "true", "{src}: {r}");
        assert!(cpu() - t < Duration::from_secs(5), "{src}: {:?}", cpu() - t);
    }
    let deep = format!("new RegExp('{}a{}')", "(".repeat(50_000), ")".repeat(50_000));
    assert!(ev(&deep).starts_with("SyntaxError"));
}

#[test]
fn interrupcion() {
    let mut rt = Runtime::new(Limits::default());
    rt.set_time_budget(Some(Duration::from_millis(100)));
    for src in [
        "for (;;) {}",
        "while (true) { try { throw 1 } catch (e) { continue } finally { } }",
        "try { for (;;) {} } catch (e) { 'capturado' } finally { for (;;) {} }",
        "function f() { for (;;) f.call() } f()",
        "[].indexOf.call({length: 2 ** 53 - 1}, 1)",
        "Array.prototype.forEach.call({length: 2 ** 53 - 1}, () => {})",
        "[].join.call({length: 2 ** 53 - 1})",
        "[].reverse.call({length: 2 ** 52})",
        "var it = {[Symbol.iterator]: () => ({next: () => ({})})}; new Set(it); for (;;) {}",
        "for (var x of {[Symbol.iterator]: () => ({next: () => ({value: 1})})});",
        "var b = 3n; for (;;) b = b * b % (2n ** 100000n)",
        "[...function* () { for (;;) yield }()].length",
        "var a = Array(1e5).fill(1); for (;;) a.sort(() => 0)",
        "for (;;) 'a'.repeat(1e6).indexOf('b')",
        "for (;;) /(a+)+b/.test('a'.repeat(30))",
        "[].lastIndexOf.call({length: 2 ** 53 - 1}, 1)",
        "[].includes.call({length: 2 ** 53 - 1}, 1)",
        "[].fill.call({length: 2 ** 53 - 1, set 0(v) {}}, 1)",
    ] {
        let t = cpu();
        let e = rt.eval(src, "t.js").unwrap_err();
        assert!(e.kind == ErrorKind::Timeout || e.name == "RangeError" || e.message.contains("too complex"), "{src}: {e}");
        assert!(cpu() - t < Duration::from_secs(6), "{src}: {:?}", cpu() - t);
        rt.eval("a = b = undefined", "t.js").unwrap();
    }
    // Microtareas que se reencolan sin fin.
    rt.eval("function m() { Promise.resolve().then(m) } m()", "t.js").unwrap();
    assert_eq!(rt.run_microtasks().unwrap_err().kind, ErrorKind::Timeout);
}

#[test]
fn presupuesto_con_recolecciones_lentas() {
    // Con estres cada punto seguro recolecta, y un montón grande vivo hace lenta cada
    // recoleccion: el presupuesto se mira tras cada una, no solo cada tantos pasos.
    let mut rt = Runtime::new(Limits { heap_bytes: 256 << 20, ..Limits::default() });
    rt.eval("var grande = new Array(4e6).fill(0)", "a.js").unwrap();
    rt.set_gc_stress(true);
    rt.set_time_budget(Some(Duration::from_millis(50)));
    let t = cpu();
    let e = rt.eval("for (;;) { [].concat([1]) }", "b.js").unwrap_err();
    assert_eq!(e.kind, ErrorKind::Timeout);
    assert!(cpu() - t < Duration::from_secs(2), "{:?}", cpu() - t);
}

#[test]
fn presupuesto_en_array_from_async() {
    // Cada elemento es una microtarea nativa: el presupuesto se mira tambien ahi.
    let mut rt = runtime();
    rt.set_time_budget(Some(Duration::from_millis(50)));
    rt.eval("Array.fromAsync({ length: 1e8 })", "a.js").unwrap();
    let t = cpu();
    let e = rt.run_microtasks().unwrap_err();
    assert_eq!(e.kind, ErrorKind::Timeout);
    assert!(cpu() - t < Duration::from_secs(2), "{:?}", cpu() - t);
}

#[test]
fn interrupcion_desde_otro_hilo() {
    let mut rt = Runtime::new(Limits::default());
    let h = rt.interrupt_handle();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        h.interrupt();
    });
    let e = rt.eval("for (;;) {}", "t.js").unwrap_err();
    assert_eq!(e.kind, ErrorKind::Interrupted);
    t.join().unwrap();
    assert!(rt.eval("1 + 1", "t.js").is_ok());
}

#[test]
fn tamanos_declarados() {
    for (src, want) in [
        ("var a = []; a[4294967294] = 1; a.length", "4294967295"),
        ("var a = new Array(4294967295); a.length + a.indexOf(1, -1)", "4294967294"),
        ("var a = []; a.length = 4294967295; try { a.push(1) } catch (e) { e.name }", "RangeError"),
        ("try { Array(4294967296) } catch (e) { e.name }", "RangeError"),
        ("try { new ArrayBuffer(2 ** 53) } catch (e) { e.name }", "RangeError"),
        ("try { (1n << 2n ** 64n) } catch (e) { e.name }", "RangeError"),
        ("try { 2n ** 10000000n } catch (e) { e.name }", "RangeError"),
        ("try { Math.max.apply(null, {length: 1e9}) } catch (e) { e.name }", "RangeError"),
        ("try { Math.max(...Array(2e6)) } catch (e) { e.name }", "RangeError"),
        ("try { String.fromCharCode.apply(null, Array(3e6).fill(65)) } catch (e) { e.name }", "RangeError"),
        ("/a{4294967295}/.test('a')", "false"),
        ("(1.5).toFixed(100).length", "102"),
    ] {
        assert_eq!(ev(src), want, "{src}");
    }
}

/// Programas aleatorios hechos de fragmentos validos: solo se exige no entrar en panico.
#[test]
fn fuzz_de_fragmentos() {
    const F: &[&str] = &[
        "a",
        "b",
        "0",
        "1.5",
        "'s'",
        "null",
        "(",
        ")",
        "[",
        "]",
        "{",
        "}",
        "=>",
        "=",
        "+",
        "-",
        "*",
        "...",
        ".",
        "?.",
        ",",
        ";",
        "\n",
        "function",
        "class",
        "extends",
        "super",
        "this",
        "new",
        "yield",
        "await",
        "async",
        "return",
        "try",
        "catch",
        "finally",
        "for",
        "of",
        "in",
        "let",
        "const",
        "var",
        "if",
        "else",
        "while",
        "do",
        "break",
        "continue",
        "switch",
        "case",
        "default",
        ":",
        "`",
        "${",
        "/x/g",
        "#p",
        "static",
        "get",
        "set",
        "typeof",
        "delete",
        "arguments",
        "eval",
        "'use strict'",
        "with",
        "a:",
        "x=>x",
        "{a}",
        "[b]",
        "()",
        "{}",
        "&&=",
        "??",
        "**",
        "instanceof",
        "throw",
        "new.target",
        "f(){}",
        "(a,b)",
    ];
    let mut seed = 0x2545_F491u32;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize % n
    };
    let mut rt = Runtime::new(Limits { heap_bytes: 16 << 20, ..Limits::default() });
    rt.set_time_budget(Some(Duration::from_millis(50)));
    let mut ok = 0;
    for _ in 0..60_000 {
        let n = 2 + next(12);
        let src: Vec<&str> = (0..n).map(|_| F[next(F.len())]).collect();
        if rt.eval(&src.join(" "), "f.js").is_ok() {
            ok += 1;
        }
        let _ = rt.run_microtasks();
    }
    assert!(ok > 100, "demasiado pocos programas validos: {ok}");
}

/// Llama a cada funcion integrada alcanzable con receptores y argumentos absurdos.
/// Solo se exige que no haya panicos ni bloqueos.
#[test]
fn fuzz_de_integrados() {
    const SRC: &str = r#"
    var fns = [], seen = new Set();
    (function walk(o, path, d) {
        if ((typeof o !== 'object' && typeof o !== 'function') || o === null || seen.has(o) || d > 6) return;
        seen.add(o);
        for (const k of Reflect.ownKeys(o)) {
            const p = Object.getOwnPropertyDescriptor(o, k);
            for (const v of [p.value, p.get, p.set]) {
                if (typeof v === 'function' && !seen.has(v)) fns.push(v);
                walk(v, path + '.' + String(k), d + 1);
            }
        }
        walk(Object.getPrototypeOf(o), path + '.__proto__', d + 1);
    })(globalThis, '', 0);
    for (const o of [[][Symbol.iterator](), ''[Symbol.iterator](), new Map().keys(), new Set().keys(), 'a'.matchAll(/a/g), function* () {}(), async function* () {}(), async () => {}]) {
        for (let p = o; p; p = Object.getPrototypeOf(p)) for (const k of Reflect.ownKeys(p)) { const v = Object.getOwnPropertyDescriptor(p, k).value; if (typeof v === 'function' && !fns.includes(v)) fns.push(v) }
    }
    fns.length;
    "#;
    const CALL: &str = r#"
    (function (seed) {
        const rnd = n => (seed = (seed * 16807) % 2147483647) % n;
        const buf = new ArrayBuffer(16);
        const mk = [
            () => undefined, () => null, () => true, () => -1, () => 0, () => -0, () => 1.5, () => NaN, () => Infinity, () => -Infinity, () => 2 ** 31, () => 2 ** 32 - 1, () => 2 ** 53, () => 1e300,
            () => '', () => 'abc', () => '\ud800', () => 'a\u{1F600}é', () => '123', () => '(', () => 'gimsuyd', () => 'x'.repeat(300), () => 5n, () => -(2n ** 70n), () => Symbol.iterator, () => Symbol('s'),
            () => [], () => [1, , 3], () => [3, 1, 2], () => Object.freeze([1, 2]), () => { const a = [1]; a[5000000] = 2; return a }, () => ({}), () => ({length: 3, 0: 1}), () => ({length: -1}), () => ({length: 2 ** 53}),
            () => ({valueOf() { throw 1 }}), () => ({toString: () => 'k', valueOf: () => 7}), () => ({[Symbol.toPrimitive]: () => ({})}), () => ({get length() { return 2 }, get 0() { return this }}), () => Object.create(null),
            () => (x, y) => x, () => function () { return arguments }, () => class A {}, () => function* () { yield 1 }, () => () => { throw new Error('cb') }, () => (a, b) => a < b ? 1 : -1,
            () => /a|(b)/g, () => /(?<n>.)\k<n>/uy, () => new Date(0), () => new Date(NaN), () => new Map([[1, 2]]), () => new Set([1]), () => new WeakMap(), () => Promise.resolve(1), () => Promise.reject(1),
            () => buf, () => new Uint8Array(buf, 4, 8), () => new Float64Array(2), () => new BigInt64Array(1), () => new DataView(buf), () => new Proxy({}, {}), () => new Proxy([1, 2], {get: (t, k) => t[k]}), () => { const r = Proxy.revocable({}, {}); r.revoke(); return r.proxy },
            () => [1][Symbol.iterator](), () => new Map([[1, 2]]).entries(), () => 'ab'.matchAll(/./g), () => (function* () { yield 1 })(), () => (async function* () { yield 1 })(), () => new Error('e'), () => Object(1n), () => Object('str'), () => Object(Symbol()),
            () => ({next: 1, [Symbol.iterator]() { return this }}), () => ({then(r) { r(1) }}), () => ({value: 1, get: () => 1}), () => ({get: () => 1, set() {}, enumerable: true}), () => Array, () => Uint8Array, () => Promise, () => RegExp, () => Function.prototype,
        ];
        const val = () => mk[rnd(mk.length)]();
        for (let i = 0; i < 400; i++) {
            const f = fns[rnd(fns.length)], args = Array.from({length: rnd(5)}, val), self = val();
            try { const r = rnd(5) === 0 ? Reflect.construct(f, args) : Reflect.apply(f, self, args); if (rnd(4) === 0) String(r); if (rnd(8) === 0) JSON.stringify(r) } catch (e) { }
        }
    })
    "#;
    let mut seed = 1;
    for round in 0..60 {
        // Cada ronda parte de un runtime limpio: las llamadas pueden destrozar los integrados.
        let mut rt = Runtime::new(Limits { heap_bytes: 24 << 20, ..Limits::default() });
        rt.set_time_budget(Some(Duration::from_millis(1000)));
        let n = rt.eval(SRC, "fns.js").unwrap().as_number().unwrap();
        assert!(n > 400.0, "{n}");
        let f = rt.eval(CALL, "call.js").unwrap();
        let f = rt.root(f);
        rt.set_gc_stress(round % 3 == 0);
        rt.set_time_budget(Some(Duration::from_millis(60)));
        for _ in 0..6 {
            seed += 7919;
            let t = cpu();
            let _ = rt.call_function(f.get(&rt), rsm_js::Value::UNDEFINED, &[seed.into()]);
            let _ = rt.run_microtasks();
            // El presupuesto se respeta tambien dentro del codigo nativo.
            assert!(cpu() - t < Duration::from_secs(3), "semilla {seed}: {:?}", cpu() - t);
        }
        rt.set_gc_stress(false);
        rt.collect_garbage();
    }
}

/// Con reloj de presupuesto (el anfitrion da el tiempo de CPU del hilo), lo que el hilo pasa
/// esperando no cuenta: un script que espera mas que su presupuesto (sin turno en un equipo
/// cargado, o a una respuesta sincrona) no se corta; uno que trabaja de mas, si.
#[test]
fn presupuesto_con_reloj_cuenta_trabajo_y_no_espera() {
    use std::sync::atomic::{AtomicU64, Ordering};
    static CPU_MS: AtomicU64 = AtomicU64::new(0);
    let mut rt = Runtime::new(Limits::default());
    rt.set_time_budget(Some(Duration::from_millis(100)));
    rt.set_budget_clock(|| Some(Duration::from_millis(CPU_MS.load(Ordering::Relaxed))));
    // Espera 300 ms de pared sin gastar del reloj del presupuesto.
    rt.register_function("espera", 0, |_, _| {
        std::thread::sleep(Duration::from_millis(300));
        Ok(rsm_js::Value::UNDEFINED)
    });
    let r = rt.eval("espera(); let n = 0; for (let i = 0; i < 200000; i++) n++; n", "t.js");
    assert!(r.is_ok(), "la espera conto como trabajo: {:?}", r.err().map(|e| e.to_string()));
    // El reloj avanza (trabajo): el mismo bucle sin fin se corta.
    rt.register_function("gasta", 0, |_, _| {
        CPU_MS.fetch_add(1000, Ordering::Relaxed);
        Ok(rsm_js::Value::UNDEFINED)
    });
    let e = rt.eval("gasta(); for (;;) {}", "t.js").unwrap_err();
    assert_eq!(e.kind, ErrorKind::Timeout);
    // Un reloj que no se puede leer no deja el script sin limite: manda el de pared.
    let mut rt = Runtime::new(Limits::default());
    rt.set_time_budget(Some(Duration::from_millis(100)));
    rt.set_budget_clock(|| None);
    let e = rt.eval("for (;;) {}", "t.js").unwrap_err();
    assert_eq!(e.kind, ErrorKind::Timeout);
}

/// Agotado el presupuesto (o interrumpido) dentro de codigo que llamo un anfitrion, que este se
/// trague el error no salva al script que lo llamo: se corta en su siguiente comprobacion. Antes,
/// si cada comprobacion caia dentro, el de fuera seguia sin limite.
#[test]
fn presupuesto_agotado_no_se_salva_tragandose_el_error() {
    use std::sync::atomic::{AtomicU64, Ordering};
    static CPU_MS: AtomicU64 = AtomicU64::new(0);
    let mut rt = Runtime::new(Limits::default());
    rt.set_time_budget(Some(Duration::from_millis(100)));
    rt.set_budget_clock(|| Some(Duration::from_millis(CPU_MS.load(Ordering::Relaxed))));
    // Como quien crea el documento de un marco: ejecuta codigo y sigue si falla.
    rt.register_function("traga", 0, |rt, _| {
        CPU_MS.fetch_add(1000, Ordering::Relaxed);
        let _ = rt.eval("for (;;) {}", "dentro.js");
        Ok(rsm_js::Value::UNDEFINED)
    });
    // Lo mismo llamando a una funcion del script sin convertir el error.
    rt.register_function("tragaFuncion", 1, |rt, call| {
        CPU_MS.fetch_add(1000, Ordering::Relaxed);
        let _ = rt.call_raw(call.arg(0), rsm_js::Value::UNDEFINED, &[]);
        Ok(rsm_js::Value::UNDEFINED)
    });
    for call in ["traga()", "tragaFuncion(() => { for (;;) {} })"] {
        let src = format!("var fin = false; for (let i = 0; i < 500; i++) {call}; fin = true");
        let e = rt.eval(&src, "t.js").expect_err(call);
        assert_eq!(e.kind, ErrorKind::Timeout, "{call}");
        let fin = rt.eval("String(fin)", "t.js").unwrap();
        assert_eq!(rt.value_to_string(fin).unwrap(), "false", "{call}");
    }
    let stop = rt.interrupt_handle();
    rt.register_function("corta", 0, move |rt, _| {
        stop.interrupt();
        let _ = rt.eval("for (;;) {}", "dentro.js");
        Ok(rsm_js::Value::UNDEFINED)
    });
    let e = rt.eval("for (let i = 0; i < 500; i++) corta()", "t.js").unwrap_err();
    assert_eq!(e.kind, ErrorKind::Interrupted);
}
