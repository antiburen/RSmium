//! Propiedades de datos cuyo valor crea el anfitrion la primera vez que se lee: para el script son
//! datos desde el principio, y solo leerlas (`x.n`, su descriptor) las crea.
#![forbid(unsafe_code)]

mod common;
use common::{ev_in, runtime};
use rsm_js::{Runtime, Value};
use std::cell::Cell;
use std::rc::Rc;

/// Un global `perezosa` (no enumerable) y `lista` (enumerable); devuelve cuantas veces se creo
/// alguno. `perezosa` vale `{n: 1}` y `lista` 5.
fn globals(rt: &mut Runtime) -> Rc<Cell<u32>> {
    let made = Rc::new(Cell::new(0));
    let g = rt.global_object();
    let count = made.clone();
    rt.define_lazy_property(g, "perezosa", false, move |rt, _| {
        count.set(count.get() + 1);
        let o = rt.object();
        rt.set_property(o, "n", Value::from(1)).map_err(Value::from)?;
        Ok(o)
    })
    .unwrap();
    let count = made.clone();
    rt.define_lazy_property(g, "lista", true, move |_, _| {
        count.set(count.get() + 1);
        Ok(Value::from(5))
    })
    .unwrap();
    made
}

fn run(src: &str) -> (String, u32) {
    let mut rt = runtime();
    let made = globals(&mut rt);
    let got = ev_in(&mut rt, src);
    (got, made.get())
}

const DESC: &str = "var d = n => { var x = Object.getOwnPropertyDescriptor(globalThis, n); return x ? [x.value && x.value.n || x.value, x.writable, x.enumerable, x.configurable, 'get' in x].join() : 'no' };";

#[test]
fn saber_que_esta_no_la_crea() {
    let src = "[('perezosa' in globalThis), globalThis.hasOwnProperty('perezosa'), Object.hasOwn(globalThis, 'lista'),\
               Object.getOwnPropertyNames(globalThis).filter(k => k == 'perezosa' || k == 'lista').join(),\
               Object.keys(globalThis).includes('lista'), Object.keys(globalThis).includes('perezosa')].join('|')";
    assert_eq!(run(src), ("true|true|true|perezosa,lista|true|false".into(), 0));
    let src = "var k = []; for (var p in globalThis) if (p == 'lista' || p == 'perezosa') k.push(p); k.join()";
    assert_eq!(run(src), ("lista".into(), 0));
}

#[test]
fn leerla_la_crea_una_vez_y_queda_como_un_dato() {
    assert_eq!(run("[perezosa.n, globalThis.perezosa === perezosa, typeof perezosa].join()"), ("1,true,object".into(), 1));
    assert_eq!(run(&format!("{DESC} [d('perezosa'), d('lista')].join(' ')")), ("1,true,false,true,false 5,true,true,true,false".into(), 2));
}

#[test]
fn asignarla_borrarla_o_definirla_antes_de_leerla_no_la_crea() {
    assert_eq!(
        run(&format!("{DESC} perezosa = 3; lista = 4; [d('perezosa'), d('lista')].join(' ')")),
        ("3,true,false,true,false 4,true,true,true,false".into(), 0)
    );
    assert_eq!(run("[delete globalThis.perezosa, 'perezosa' in globalThis, typeof perezosa].join()"), ("true,false,undefined".into(), 0));
    let src = format!("{DESC} Object.defineProperty(globalThis, 'perezosa', {{value: 9}}); d('perezosa')");
    assert_eq!(run(&src), ("9,true,false,true,false".into(), 0));
    let src = "Object.defineProperty(globalThis, 'lista', {get: () => 'g'}); lista";
    assert_eq!(run(src), ("g".into(), 0));
    // En un objeto corriente, con el receptor de por medio.
    let src = "var o = Object.create(globalThis); o.perezosa = 2; [o.perezosa, o.hasOwnProperty('perezosa')].join()";
    assert_eq!(run(src), ("2,true".into(), 0));
    assert_eq!(run("var o = Object.create(globalThis); [o.lista, 'lista' in o].join()"), ("5,true".into(), 1));
}

#[test]
fn congelar_y_sellar_no_la_crean() {
    let mut rt = runtime();
    let made = Rc::new(Cell::new(0));
    let o = rt.object();
    let g = rt.global_object();
    rt.set_property(g, "o", o).unwrap();
    let count = made.clone();
    rt.define_lazy_property(o, "a", true, move |_, _| {
        count.set(count.get() + 1);
        Ok(Value::from(1))
    })
    .unwrap();
    let got = ev_in(&mut rt, "Object.seal(o); [Object.isSealed(o), Object.isFrozen(o)].join()");
    assert_eq!((got.as_str(), made.get()), ("true,false", 0));
    let got = ev_in(&mut rt, "Object.freeze(o); o.a = 7; [Object.isFrozen(o), delete o.a].join()");
    assert_eq!((got.as_str(), made.get()), ("true,false", 0));
    let got = ev_in(&mut rt, "var d = Object.getOwnPropertyDescriptor(o, 'a'); [d.value, d.writable, d.configurable, o.a].join()");
    assert_eq!((got.as_str(), made.get()), ("1,false,false,1", 1));
}

#[test]
fn si_falla_sigue_pendiente_y_leerse_a_si_misma_da_undefined() {
    let mut rt = runtime();
    let g = rt.global_object();
    let tries = Rc::new(Cell::new(0));
    let count = tries.clone();
    rt.define_lazy_property(g, "frágil", false, move |rt, _| {
        count.set(count.get() + 1);
        if count.get() == 1 {
            return Err(rt.string("no").map_err(Value::from)?);
        }
        Ok(Value::from(count.get()))
    })
    .unwrap();
    assert_eq!(ev_in(&mut rt, "var r; try { frágil; r = 'mal' } catch (e) { r = e } [r, 'frágil' in globalThis, frágil, frágil].join()"), "no,true,2,2");
    rt.define_lazy_property(g, "yo", false, |rt, call| {
        let inner = rt.get_property(call.this, "yo").map_err(Value::from)?;
        Ok(Value::from(i32::from(inner == Value::UNDEFINED) + 40))
    })
    .unwrap();
    assert_eq!(ev_in(&mut rt, "[yo, yo].join()"), "41,41");
}

#[test]
fn el_inicializador_puede_instalar_varias_a_la_vez() {
    let mut rt = runtime();
    let g = rt.global_object();
    let runs = Rc::new(Cell::new(0));
    for name in ["Uno", "Dos"] {
        let runs = runs.clone();
        rt.define_lazy_property(g, name, false, move |rt, call| {
            runs.set(runs.get() + 1);
            for (n, v) in [("Uno", 1), ("Dos", 2)] {
                rt.define_property(call.this, n, Value::from(v), false).map_err(Value::from)?;
            }
            // Lo que se devuelve no cuenta si ya la definio.
            Ok(Value::from(99))
        })
        .unwrap();
    }
    assert_eq!(ev_in(&mut rt, "[Dos, Uno, Dos, Object.keys(globalThis).includes('Uno')].join()"), "2,1,2,false");
    assert_eq!(runs.get(), 1);
}

#[test]
fn las_caches_de_las_funciones_calientes_la_ven_como_un_dato() {
    // Lectura por nombre global, por objeto y por prototipo, antes y despues de crearla.
    let src = "function f(o) { return o.lista } var g = () => lista, child = Object.create(globalThis), s = 0;\
               for (var i = 0; i < 200; i++) s += f(globalThis) + f(child) + g();\
               lista = 1; [s, f(globalThis), f(child), g()].join()";
    assert_eq!(run(src), ("3000,1,1,1".into(), 1));
    let src = "function w(v) { lista = v } for (var i = 0; i < 100; i++) w(i); lista";
    assert_eq!(run(src), ("99".into(), 0));
}

#[test]
fn se_crea_en_su_realm_y_sobrevive_al_recolector() {
    let mut rt = runtime();
    let made = globals(&mut rt);
    let main = rt.global_object();
    let other = rt.create_realm().unwrap();
    let back = rt.enter_realm(other).unwrap();
    let inner = rt.global_object();
    rt.define_lazy_property(inner, "aqui", false, |rt, _| Ok(rt.object())).unwrap();
    rt.enter_realm(back).unwrap();
    rt.set_property(main, "otro", inner).unwrap();
    rt.collect_garbage();
    assert_eq!(ev_in(&mut rt, "[Object.getPrototypeOf(otro.aqui) === otro.Object.prototype, otro.aqui === otro.aqui, perezosa.n].join()"), "true,true,1");
    assert_eq!(made.get(), 1);
}

#[test]
fn una_funcion_como_inicializador_vive_con_la_propiedad() {
    let mut rt = runtime();
    let g = rt.global_object();
    let init = rt.eval("var n = 0; (() => { let held = { a: 1 }; return () => { n++; return held; }; })()", "t").unwrap();
    rt.define_lazy_function(g, "tarde", false, init).unwrap();
    // Nada mas la referencia: el recolector no puede llevarsela.
    rt.collect_garbage();
    assert_eq!(ev_in(&mut rt, "['tarde' in globalThis, Object.keys(globalThis).includes('tarde'), n].join()"), "true,false,0");
    rt.collect_garbage();
    assert_eq!(ev_in(&mut rt, "[tarde.a, tarde === tarde, n].join()"), "1,true,1");
}

#[test]
fn saber_si_es_enumerable_no_la_crea() {
    // `lista` es enumerable: copiar o recorrer los valores si la lee; `perezosa`, que no lo es, no.
    for (src, expected, made) in [
        ("[perezosa_es(), lista_es()].join()", "false,true", 0),
        ("Object.entries(globalThis).filter(e => e[0] === 'perezosa').length + ''", "0", 1),
        ("Object.values(globalThis).includes(5) + ''", "true", 1),
        ("var o = Object.assign({}, globalThis); [o.lista, 'perezosa' in o].join()", "5,false", 1),
        ("var o = { ...globalThis }; [o.lista, 'perezosa' in o].join()", "5,false", 1),
    ] {
        let prelude = "var perezosa_es = () => Object.prototype.propertyIsEnumerable.call(globalThis, 'perezosa'),\
                       lista_es = () => Object.prototype.propertyIsEnumerable.call(globalThis, 'lista');";
        assert_eq!(run(&format!("{prelude}{src}")), (expected.into(), made), "{src}");
    }
}
