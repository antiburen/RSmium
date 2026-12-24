//! Guiones del navegador compilados una vez por proceso ([`Runtime::eval_internal`]).

#![forbid(unsafe_code)]

use rsm_js::{Limits, Runtime, internal_compiles};

fn rt() -> Runtime {
    Runtime::new(Limits::default())
}

/// Evalua `src` en el runtime y devuelve el resultado como texto.
fn text(rt: &mut Runtime, src: &str) -> String {
    let v = rt.eval(src, "prueba").unwrap();
    rt.value_to_string(v).unwrap()
}

/// Instala en el global lo que devuelve el guion interno `src`.
fn install(rt: &mut Runtime, src: &'static str, name: &str) {
    let v = rt.eval_internal(src, "rsm:prueba").unwrap();
    let g = rt.global_object();
    rt.set_property(g, name, v).unwrap();
}

/// Un guion del navegador recorre sus arrays (`for of`, `...`, desestructurar) como de fabrica,
/// aunque la pagina haya cambiado como se recorren; lo de la pagina sigue usando lo suyo.
#[test]
fn sus_arrays_no_pasan_por_el_iterador_de_la_pagina() {
    const SRC: &str = "(function () {
        'use strict';
        const mine = [1, 2];
        return () => {
            let out = '';
            for (const x of mine) out += x;
            const [a, b] = mine, copy = [...mine], set = new Set(mine), sum = ((p, q) => p + q)(...mine);
            for (const [k, v] of [['k', 'v']]) out += k + v;
            return out + a + b + copy.length + set.size + sum;
        };
    })()";
    let mut r = rt();
    install(&mut r, SRC, "f");
    let spoiled = "var seen = 0;
        Array.prototype[Symbol.iterator] = function () { seen++; return { next: () => ({ done: true }) }; };
        Object.getPrototypeOf([].values()).next = () => { seen++; return { done: true }; };";
    assert_eq!(text(&mut r, &format!("{spoiled} f() + ' ' + seen")), "12kv12223 0");
    assert_eq!(text(&mut r, "[...[1, 2]].length + ' ' + seen"), "0 1");
}

#[test]
fn se_compila_una_vez_y_cada_runtime_tiene_su_estado() {
    const SRC: &str = "(function () {
        'use strict';
        let veces = 0;
        const lista = [];
        function anotar(x) { lista[lista.length] = x; return ++veces; }
        return { anotar, ver: () => lista.join(), objeto: { a: 1 } };
    })()";
    assert_eq!(internal_compiles(SRC), None);
    let mut a = rt();
    install(&mut a, SRC, "k");
    assert_eq!(text(&mut a, "k.anotar('x'); k.anotar('y') + ':' + k.ver()"), "2:x,y");
    let after_first = internal_compiles(SRC).unwrap();
    // La pagina del primero cambia todo lo que puede.
    text(&mut a, "Object.prototype.a = 7; Array.prototype.join = () => 'pagina'; k.objeto.a = 9; k.anotar = 0");

    let mut b = rt();
    install(&mut b, SRC, "k");
    assert_eq!(text(&mut b, "k.anotar('z') + ':' + k.ver() + ':' + k.objeto.a + ':' + ({}).a"), "1:z:1:undefined");
    assert_eq!(internal_compiles(SRC).unwrap(), after_first, "el segundo runtime no compila nada");
    // Un guion instalado dos veces en el mismo runtime son dos instalaciones distintas.
    install(&mut b, SRC, "otra");
    assert_eq!(text(&mut b, "otra.objeto !== k.objeto && otra.anotar('w') === 1"), "true");
    assert_eq!(internal_compiles(SRC).unwrap(), after_first);
}

#[test]
fn las_funciones_aplazadas_tambien_se_comparten_y_conservan_fuente_y_posicion() {
    // Las funciones solo se aplazan en los fuentes grandes: el comentario final lo agranda.
    static LAZY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let source = LAZY.get_or_init(|| {
        "(function () {
  function fuera(n) {
    function dentro(m) {
      if (m > 3) throw new Error('tope ' + m + ', que es mas de lo que admite esta funcion');
      return `v${m}`;
    }
    return dentro(n);
  }
  return fuera;
})()
//"
        .to_string()
            + &"-".repeat(5000)
    });
    let src: &'static str = source;
    let run = |r: &mut Runtime| {
        install(r, src, "f");
        let ok = text(r, "f(1) + f(2)");
        let shown = text(r, "String(f)");
        let trace = text(r, "try { f(9) } catch (e) { e.stack }");
        let full = r.eval("f(9)", "prueba").unwrap_err().stack;
        (ok, shown, trace, full)
    };
    let first = run(&mut rt());
    let compiled = internal_compiles(src).unwrap();
    assert_eq!(compiled, 3, "la raiz y las dos funciones llamadas");
    let second = run(&mut rt());
    assert_eq!(internal_compiles(src).unwrap(), compiled);
    assert_eq!(first, second);
    assert_eq!(first.0, "v1v2");
    // La pagina no ve el guion, ni como fuente ni en las trazas; la consola de diagnostico, si.
    assert_eq!(first.1, "function fuera() { [native code] }");
    assert!(first.2.contains("tope 9") && !first.2.contains("rsm:"), "{}", first.2);
    assert!(first.3.contains("rsm:prueba:4:"), "{}", first.3);
}

#[test]
fn el_codigo_de_la_pagina_nunca_entra_en_la_cache() {
    const SRC: &str = "(function () { return 41 + 1 })()";
    let mut a = rt();
    assert_eq!(text(&mut a, SRC), "42");
    a.eval(SRC, "rsm:prueba").unwrap();
    text(&mut a, "eval('1'); new Function('return 2')()");
    assert_eq!(internal_compiles(SRC), None);
}

#[test]
fn un_error_de_sintaxis_no_queda_en_la_cache() {
    const SRC: &str = "(function () { return ( })()";
    for _ in 0..2 {
        let e = rt().eval_internal(SRC, "rsm:prueba").unwrap_err();
        assert_eq!(e.name, "SyntaxError", "{e:?}");
        assert_eq!(internal_compiles(SRC), None);
    }
}

#[test]
fn un_guion_muy_hondo_compila_en_hilos_de_pila_pequena() {
    // 200 niveles: mas de lo que se compila en el hilo que llama.
    static DEEP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let src: &'static str = DEEP.get_or_init(|| {
        let (open, close) = ("[".repeat(200), "]".repeat(200));
        format!("(function () {{ let v = {open}1{close}, n = 0; while (typeof v !== 'number') {{ v = v[0]; n++; }} return n }})()")
    });
    for stack in [512 << 10, 4 << 20] {
        std::thread::Builder::new()
            .stack_size(stack)
            .spawn(move || {
                let mut r = rt();
                let v = r.eval_internal(src, "rsm:hondo").unwrap();
                assert_eq!(r.value_to_string(v).unwrap(), "200");
            })
            .unwrap()
            .join()
            .unwrap();
    }
    assert_eq!(internal_compiles(src), Some(1));
}

/// El texto y las instrucciones de un guion del navegador son del proceso: no se apuntan en la
/// memoria de cada runtime que lo carga, como si lo de la pagina.
#[test]
fn lo_compartido_no_cuenta_en_cada_runtime() {
    static BIG: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let src: &'static str = BIG.get_or_init(|| {
        let body = "let s = 0; for (let i = 0; i < n; i++) { s += i * 2; s ^= s << 3; } return s;";
        let fns: String = (0..50).map(|k| format!("function f{k}(n) {{ {body} }} f{k}(1);\n")).collect();
        format!("(function () {{\n{fns}return f0;\n}})()\n//{}", "-".repeat(100_000))
    });
    let used = |r: &mut Runtime| {
        r.collect_garbage();
        (r.memory_usage(), r.heap_stats().code.1)
    };
    let mut a = rt();
    let before = used(&mut a);
    install(&mut a, src, "f");
    let shared = used(&mut a);
    let mut b = rt();
    let start = used(&mut b);
    let v = b.eval(src, "prueba").unwrap();
    let g = b.global_object();
    b.set_property(g, "f", v).unwrap();
    let own = used(&mut b);
    let (shared, own) = ((shared.0 - before.0, shared.1 - before.1), (own.0 - start.0, own.1 - start.1));
    assert!(shared.0 + 100_000 <= own.0 && shared.1 + 100_000 <= own.1, "interno {shared:?}, propio {own:?}");
}
