//! Scripts y modulos analizados y compilados en otro hilo ([`Prepared`]): mismo resultado que
//! compilarlos en el runtime, con sus funciones aplazadas compiladas tambien fuera.
#![forbid(unsafe_code)]

use rsm_js::{Limits, Prepared, Runtime};
use std::sync::mpsc;

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// Un fuente grande, con muchas funciones aplazadas anidadas que se llaman despues.
fn big_source() -> String {
    let mut s = String::from("var salida = [];\n");
    for i in 0..300 {
        s.push_str(&format!(
            "function f{i}(a, b) {{\n  // relleno para que la funcion no se compile al cargar el script: {}\n  \
             function g(x) {{ return x * {i} + b + 'interna con algo de texto para pasar del minimo de aplazado' .length; }}\n  \
             const h = (y) => {{ let t = 0; for (let k = 0; k < y; k++) {{ t += k; }} return t + a; }};\n  \
             return g(a) + h(3);\n}}\n",
            "x".repeat(60)
        ));
    }
    s.push_str("for (let i = 0; i < 300; i += 7) salida.push(globalThis['f' + i](i, 2));\nsalida.join(',')");
    s
}

fn prepare_elsewhere(text: String, name: &str, module: bool, lazy: bool) -> Prepared {
    let (tx, rx) = mpsc::channel();
    let name = name.to_string();
    let job = move || {
        let limits = Limits::default();
        let p = if module { Prepared::module(units(&text), &name, &limits) } else { Prepared::script(units(&text), &name, &limits) };
        let work = p.lazy_work();
        if lazy && let Some(w) = work {
            w.run();
        }
        let _ = tx.send(p);
    };
    assert!(rsm_js::spawn_compile(Box::new(job)));
    rx.recv().unwrap()
}

#[test]
fn mismo_resultado_que_sin_preparar() {
    let src = big_source();
    let mut a = Runtime::new(Limits::default());
    let expected = a.eval(&src, "grande.js").unwrap();
    let expected = a.value_to_string(expected).unwrap();
    for lazy in [false, true] {
        let mut b = Runtime::new(Limits::default());
        let p = prepare_elsewhere(src.clone(), "grande.js", false, lazy);
        assert_eq!(p.name(), "grande.js");
        let v = b.run_prepared(p).unwrap();
        assert_eq!(b.value_to_string(v).unwrap(), expected);
        // El texto de las funciones y las llamadas posteriores siguen igual.
        let v = b.eval("f5.toString().length + ':' + f299(1, 1)", "x.js").unwrap();
        let w = a.eval("f5.toString().length + ':' + f299(1, 1)", "x.js").unwrap();
        assert_eq!(b.value_to_string(v).unwrap(), a.value_to_string(w).unwrap());
        // La recoleccion en reposo suelta lo que no se uso y todo sigue funcionando.
        b.collect_garbage();
        let v = b.eval("f298(2, 3)", "y.js").unwrap();
        let w = a.eval("f298(2, 3)", "y.js").unwrap();
        assert_eq!(b.value_to_string(v).unwrap(), a.value_to_string(w).unwrap());
    }
}

#[test]
fn errores_iguales() {
    let mut rt = Runtime::new(Limits::default());
    let p = prepare_elsewhere("var a = 1;\nvar b = ;\n".into(), "s.js", false, true);
    let e = rt.run_prepared(p).unwrap_err();
    assert_eq!((e.name.as_str(), e.line, e.column, e.source.as_str()), ("SyntaxError", 2, 9, "s.js"));
    let p = prepare_elsewhere("function f() {\n  throw new Error('x');\n}\n\nf();".into(), "t.js", false, true);
    let e = rt.run_prepared(p).unwrap_err();
    assert_eq!((e.message.as_str(), e.line, e.column), ("x", 2, 9));
    assert!(e.stack.contains("at f (t.js:2:") && e.stack.contains("t.js:5:"), "{}", e.stack);
}

#[test]
fn limites_distintos_compilan_otra_vez() {
    // Preparado con otra profundidad: el runtime no lo usa tal cual y aplica la suya.
    let deep = format!("{}1{}", "[".repeat(100), "]".repeat(100));
    let p = Prepared::script(units(&deep), "p.js", &Limits { parse_depth: 4000, ..Limits::default() });
    let mut rt = Runtime::new(Limits { parse_depth: 50, ..Limits::default() });
    let e = rt.run_prepared(p).unwrap_err();
    assert_eq!(e.name, "RangeError");
    // Un modulo no se ejecuta como script.
    let p = Prepared::module(units("export const x = 1;"), "m.js", &Limits::default());
    assert_eq!(rt.run_prepared(p).unwrap_err().name, "SyntaxError");
}

#[test]
fn modulos_preparados() {
    let src =
        format!("{}\nexport const r = f7(7, 1) + ':' + import.meta.url;\nglobalThis.hecho = r;", big_source().split("for (let i").next().unwrap_or_default());
    let mut rt = Runtime::new(Limits::default());
    rt.set_import_meta_hook(|rt, _, meta| {
        let v = rt.string("app:m").unwrap();
        rt.set_property(meta, "url", v).unwrap();
    });
    let p = prepare_elsewhere(src.clone(), "m.js", true, true);
    let m = rt.compile_prepared_module(p).unwrap();
    rt.link_module(m).unwrap();
    rt.evaluate_module(m).unwrap();
    rt.run_microtasks().unwrap();
    let v = rt.eval("hecho", "c.js").unwrap();
    let mut other = Runtime::new(Limits::default());
    other.set_import_meta_hook(|rt, _, meta| {
        let v = rt.string("app:m").unwrap();
        rt.set_property(meta, "url", v).unwrap();
    });
    let m = other.compile_module(&src, "m.js").unwrap();
    other.link_module(m).unwrap();
    other.evaluate_module(m).unwrap();
    other.run_microtasks().unwrap();
    let w = other.eval("hecho", "c.js").unwrap();
    assert_eq!(rt.value_to_string(v).unwrap(), other.value_to_string(w).unwrap());
    let p = prepare_elsewhere("export let = ;".into(), "e.js", true, false);
    assert_eq!(rt.compile_prepared_module(p).unwrap_err().name, "SyntaxError");
}
