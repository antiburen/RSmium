//! Varios realms en un runtime: intrinsecos propios, el realm de cada funcion, errores,
//! corrutinas, retirada y recoleccion.

mod common;
use common::{ev_in, runtime};
use rsm_js::{ClassBuilder, RealmId, Runtime, Value};

/// Runtime con un segundo realm publicado como `otro` en el global del primero.
fn two() -> (Runtime, RealmId, RealmId) {
    let mut rt = runtime();
    let main = rt.current_realm();
    let other = rt.create_realm().unwrap();
    assert_ne!(main, other);
    let g = rt.realm_global(other).unwrap();
    let mg = rt.global_object();
    rt.set_property(mg, "otro", g).unwrap();
    rt.set_property(g, "uno", mg).unwrap();
    (rt, main, other)
}

fn in_realm(rt: &mut Runtime, r: RealmId, src: &str) -> String {
    let prev = rt.enter_realm(r).unwrap();
    let out = ev_in(rt, src);
    rt.enter_realm(prev).unwrap();
    out
}

#[test]
fn each_realm_has_its_own_globals_and_intrinsics() {
    let (mut rt, main, other) = two();
    assert_eq!(rt.current_realm(), main);
    in_realm(&mut rt, other, "var x = 'de otro'; let l = 'lexico'; function quien() { return x + ' ' + l }");
    assert_eq!(ev_in(&mut rt, "var x = 'de uno'; typeof l + ' ' + otro.x + ' ' + otro.quien()"), "undefined de otro de otro lexico");
    assert_eq!(ev_in(&mut rt, "[otro.Array === Array, otro.Object.prototype === Object.prototype, otro.globalThis === otro, otro.uno === globalThis].join()"), "false,false,true,true");
    // Lo creado por codigo de otro realm es de el; Array.isArray no mira el realm.
    assert_eq!(ev_in(&mut rt, "var a = otro.eval('[1, 2]'); [a instanceof Array, a instanceof otro.Array, Array.isArray(a), a.length].join()"), "false,true,true,2");
    // Un intrinseco de otro realm crea sus objetos alli.
    assert_eq!(ev_in(&mut rt, "var b = otro.Array.of(1); [Object.getPrototypeOf(b) === otro.Array.prototype, Object.getPrototypeOf(new otro.Object()) === otro.Object.prototype].join()"), "true,true");
    assert_eq!(rt.realm_of(rt.global_object()), Some(main));
    let g = rt.realm_global(other).unwrap();
    assert_eq!(rt.realm_of(g), Some(other));
}

#[test]
fn functions_run_in_their_realm_and_errors_come_from_it() {
    let (mut rt, _, other) = two();
    in_realm(&mut rt, other, "var Array = Array; function falla() { null.x } function mapea(f) { return [1].map(f) }");
    // El TypeError lo crea el realm de la funcion que falla.
    assert_eq!(ev_in(&mut rt, "try { otro.falla() } catch (e) { [e instanceof TypeError, e instanceof otro.TypeError].join() }"), "false,true");
    assert_eq!(ev_in(&mut rt, "try { otro.JSON.parse('{') } catch (e) { [e instanceof SyntaxError, e instanceof otro.SyntaxError].join() }"), "false,true");
    // Tras la excepcion se vuelve al realm del llamante.
    assert_eq!(ev_in(&mut rt, "try { otro.falla() } catch (e) {} [Object.getPrototypeOf([]) === Array.prototype, typeof x].join()"), "true,undefined");
    // Una funcion de este realm llamada desde un intrinseco de otro corre aqui.
    assert_eq!(ev_in(&mut rt, "otro.mapea(() => Array === globalThis.Array && Object.getPrototypeOf({}) === Object.prototype)[0]"), "true");
    // Llamadas cruzadas en bucle: camino rapido y general.
    assert_eq!(ev_in(&mut rt, "var f = otro.eval('(function (n) { return n + 1 })'); var s = 0; for (var i = 0; i < 20000; i++) s = f(s); s"), "20000");
    assert_eq!(ev_in(&mut rt, "var g = otro.eval('(function (n) { return [n] })'); var t = 0; for (var i = 0; i < 5000; i++) t += g(i) instanceof otro.Array; t"), "5000");
    // Constructores y clases de otro realm.
    assert_eq!(ev_in(&mut rt, "var C = otro.eval('(class { constructor() { this.a = [] } })'); var c = new C(); [c.a instanceof otro.Array, c instanceof C].join()"), "true,true");
    // `new` sobre un intrinseco de otro realm con new.target de este: prototipo de new.target.
    assert_eq!(ev_in(&mut rt, "class M extends otro.Array {} var m = new M(); [m instanceof M, Array.isArray(m)].join()"), "true,true");
}

#[test]
fn coroutines_and_promises_cross_realms() {
    let (mut rt, _, other) = two();
    in_realm(&mut rt, other, "var v = 'otro'; function* gen() { yield v; yield [] } async function tarde(p) { const r = await p; return [r, v] }");
    assert_eq!(ev_in(&mut rt, "var v = 'uno'; var it = otro.gen(); var a = it.next().value; var b = it.next().value; [a, b instanceof otro.Array].join()"), "otro,true");
    ev_in(&mut rt, "var res; otro.tarde(Promise.resolve(1)).then(r => { res = [r[0], r[1], r instanceof otro.Array, v].join() })");
    rt.run_microtasks().unwrap();
    assert_eq!(ev_in(&mut rt, "res"), "1,otro,true,uno");
}

#[test]
fn global_caches_do_not_mix_realms() {
    let (mut rt, _, other) = two();
    // El mismo fuente en los dos realms; cada uno con sus caches calientes.
    let src = "let k = REALM; var w = REALM + 1; function lee() { let s = 0; for (let i = 0; i < 3000; i++) s += k + w; return s }";
    ev_in(&mut rt, &src.replace("REALM", "1"));
    in_realm(&mut rt, other, &src.replace("REALM", "10"));
    for _ in 0..3 {
        assert_eq!(ev_in(&mut rt, "lee() + ':' + otro.lee()"), "9000:63000");
        assert_eq!(in_realm(&mut rt, other, "lee() + ':' + uno.lee()"), "63000:9000");
    }
}

#[test]
fn index_properties_on_another_realms_prototypes_are_seen() {
    let (mut rt, _, _) = two();
    assert_eq!(ev_in(&mut rt, "otro.Array.prototype[1] = 'p'; var a = new otro.Array(3); a[0] = 1; [a[1], [].concat([,])[0]].join()"), "p,");
    assert_eq!(ev_in(&mut rt, "var b = otro.eval('var b = []; b[0] = 0; b[2] = 2; b'); b[1]"), "p");
}

#[test]
fn removed_realms_live_while_reachable_and_are_then_collected() {
    let (mut rt, main, other) = two();
    in_realm(&mut rt, other, "var datos = { n: 7 }; function f() { return datos.n + [].length } var grande = []; for (let i = 0; i < 20000; i++) grande.push({ i });");
    ev_in(&mut rt, "var f = otro.f");
    // Una raiz del anfitrion a un objeto del realm no basta para mantenerlo.
    let held = rt.eval("otro.eval('(function () { return 2 })')", "raiz.js").unwrap();
    let held = rt.root(held);
    rt.collect_garbage();
    let before = rt.memory_usage();
    assert!(rt.remove_realm(other));
    assert!(!rt.realm_is_alive(other) && !rt.remove_realm(other));
    // Mientras algo de fuera lo alcance, su codigo sigue funcionando, con sus globales.
    rt.collect_garbage();
    assert_eq!(ev_in(&mut rt, "f() + ':' + otro.grande.length"), "7:20000");
    assert!(rt.realm_global(other).is_some());
    // Sin nada que lo alcance, se suelta entero.
    ev_in(&mut rt, "otro = undefined; f = undefined");
    rt.collect_garbage();
    assert!(rt.memory_usage() + 500_000 < before, "{} -> {}", before, rt.memory_usage());
    assert!(rt.realm_global(other).is_none() && rt.enter_realm(other).is_none());
    // La funcion que quedo enraizada ya no tiene realm: llamarla lanza.
    let h = held.get(&rt);
    assert!(rt.call_function(h, Value::UNDEFINED, &[]).is_err());
    assert_eq!(rt.current_realm(), main);
    // El realm activo no se suelta aunque se retire.
    let third = rt.create_realm().unwrap();
    rt.enter_realm(third).unwrap();
    rt.remove_realm(third);
    rt.collect_garbage();
    assert_eq!(ev_in(&mut rt, "var t = 1; t + 1"), "2");
    rt.enter_realm(main).unwrap();
    rt.collect_garbage();
    assert!(rt.enter_realm(third).is_none());
}

#[test]
fn realms_created_while_running_and_host_classes() {
    let mut rt = runtime();
    rt.register_function("nuevoRealm", 0, |rt, _| {
        let r = rt.create_realm().unwrap();
        let prev = rt.enter_realm(r).unwrap();
        let v = rt.eval("var marca = 'nuevo'; ({ marca, arr: [1, 2, 3] })", "nuevo.js");
        rt.enter_realm(prev).unwrap();
        v.map_err(|e| e.value)
    });
    // Los temporales del llamante sobreviven a la creacion (con el GC en cada punto seguro).
    rt.set_gc_stress(true);
    assert_eq!(ev_in(&mut rt, "var t = [{ a: 1 }, 'x' + 1]; var o = nuevoRealm(); [t[0].a, t[1], o.marca, o.arr.length, o.arr instanceof Array, typeof marca].join()"), "1,x1,nuevo,3,false,undefined");
    rt.set_gc_stress(false);
    // Una clase del anfitrion registrada en otro realm se publica en su global.
    let r = rt.create_realm().unwrap();
    let prev = rt.enter_realm(r).unwrap();
    rt.register_class(ClassBuilder::new("Cosa").method("hola", 0, |rt, _| Ok(rt.string("hola"))));
    assert_eq!(ev_in(&mut rt, "typeof Cosa"), "function");
    let g = rt.global_object();
    rt.enter_realm(prev).unwrap();
    assert_eq!(ev_in(&mut rt, "typeof Cosa"), "undefined");
    let mg = rt.global_object();
    rt.set_property(mg, "r", g).unwrap();
    rt.register_function("cosa", 0, |rt, _| {
        let g = rt.get_property(rt.global_object(), "r").map_err(|e| e.value)?;
        let c = rt.get_property(g, "Cosa").map_err(|e| e.value)?;
        Ok(c)
    });
    assert_eq!(ev_in(&mut rt, "Object.getPrototypeOf(cosa().prototype) === r.Object.prototype"), "true");
    let _ = Value::UNDEFINED;
}

#[test]
fn many_realms_stay_bounded() {
    let mut rt = runtime();
    let mut ids = Vec::new();
    for _ in 0..40 {
        let r = rt.create_realm().unwrap();
        ids.push(r);
    }
    rt.collect_garbage();
    let with = rt.memory_usage();
    for r in ids {
        rt.remove_realm(r);
    }
    ev_in(&mut rt, "0");
    rt.collect_garbage();
    assert!(rt.memory_usage() * 4 < with, "{} -> {}", with, rt.memory_usage());
}

#[test]
fn detached_realms_survive_collections_while_running() {
    let (mut rt, _, other) = two();
    in_realm(&mut rt, other, "var base = { k: 3 }; function trabaja(n) { let s = 0; for (let i = 0; i < n; i++) { const o = { i, a: [i] }; s += o.a[0] % base.k } return [s, Object.getPrototypeOf([]) === Array.prototype] } function* gen() { yield new Map([[1, base]]) }");
    ev_in(&mut rt, "var t = otro.trabaja, g = otro.gen(); otro = undefined");
    rt.remove_realm(other);
    rt.set_gc_stress(true);
    // El realm solo se alcanza por las funciones que guarda el otro; corre mientras se recolecta.
    assert_eq!(ev_in(&mut rt, "var r = t(300); r[0] + ':' + r[1] + ':' + g.next().value.get(1).k"), "300:true:3");
    rt.set_gc_stress(false);
    ev_in(&mut rt, "t = g = r = undefined");
    rt.collect_garbage();
    assert!(rt.realm_global(other).is_none());
}
