//! Varios realms en un runtime: intrinsecos propios, el realm de cada funcion, errores,
//! corrutinas, retirada y recoleccion.
#![forbid(unsafe_code)]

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
    assert_eq!(
        ev_in(&mut rt, "[otro.Array === Array, otro.Object.prototype === Object.prototype, otro.globalThis === otro, otro.uno === globalThis].join()"),
        "false,false,true,true"
    );
    // Lo creado por codigo de otro realm es de el; Array.isArray no mira el realm.
    assert_eq!(
        ev_in(&mut rt, "var a = otro.eval('[1, 2]'); [a instanceof Array, a instanceof otro.Array, Array.isArray(a), a.length].join()"),
        "false,true,true,2"
    );
    // Un intrinseco de otro realm crea sus objetos alli.
    assert_eq!(
        ev_in(
            &mut rt,
            "var b = otro.Array.of(1); [Object.getPrototypeOf(b) === otro.Array.prototype, Object.getPrototypeOf(new otro.Object()) === otro.Object.prototype].join()"
        ),
        "true,true"
    );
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
    assert_eq!(
        ev_in(&mut rt, "var g = otro.eval('(function (n) { return [n] })'); var t = 0; for (var i = 0; i < 5000; i++) t += g(i) instanceof otro.Array; t"),
        "5000"
    );
    // Constructores y clases de otro realm.
    assert_eq!(
        ev_in(&mut rt, "var C = otro.eval('(class { constructor() { this.a = [] } })'); var c = new C(); [c.a instanceof otro.Array, c instanceof C].join()"),
        "true,true"
    );
    // `new` sobre un intrinseco de otro realm con new.target de este: prototipo de new.target.
    assert_eq!(ev_in(&mut rt, "class M extends otro.Array {} var m = new M(); [m instanceof M, Array.isArray(m)].join()"), "true,true");
}

#[test]
fn coroutines_and_promises_cross_realms() {
    let (mut rt, _, other) = two();
    in_realm(&mut rt, other, "var v = 'otro'; function* gen() { yield v; yield [] } async function tarde(p) { const r = await p; return [r, v] }");
    assert_eq!(
        ev_in(&mut rt, "var v = 'uno'; var it = otro.gen(); var a = it.next().value; var b = it.next().value; [a, b instanceof otro.Array].join()"),
        "otro,true"
    );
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
    in_realm(
        &mut rt,
        other,
        "var datos = { n: 7 }; function f() { return datos.n + [].length } var grande = []; for (let i = 0; i < 20000; i++) grande.push({ i });",
    );
    ev_in(&mut rt, "var f = otro.f");
    // Una raiz propia del realm (creada con el activo) no basta para mantenerlo.
    let held = rt.eval("otro.eval('(function () { return 2 })')", "raiz.js").unwrap();
    rt.enter_realm(other).unwrap();
    let held = rt.root(held);
    rt.enter_realm(main).unwrap();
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
    assert_eq!(
        ev_in(&mut rt, "var t = [{ a: 1 }, 'x' + 1]; var o = nuevoRealm(); [t[0].a, t[1], o.marca, o.arr.length, o.arr instanceof Array, typeof marca].join()"),
        "1,x1,nuevo,3,false,undefined"
    );
    rt.set_gc_stress(false);
    // Una clase del anfitrion registrada en otro realm se publica en su global.
    let r = rt.create_realm().unwrap();
    let prev = rt.enter_realm(r).unwrap();
    rt.register_class(ClassBuilder::new("Cosa").method("hola", 0, |rt, _| rt.string("hola").map_err(Value::from)));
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
    in_realm(
        &mut rt,
        other,
        "var base = { k: 3 }; function trabaja(n) { let s = 0; for (let i = 0; i < n; i++) { const o = { i, a: [i] }; s += o.a[0] % base.k } return [s, Object.getPrototypeOf([]) === Array.prototype] } function* gen() { yield new Map([[1, base]]) }",
    );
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

#[test]
fn los_huecos_de_realms_soltados_se_reutilizan() {
    // Cada marco que se quita retira un realm: sin reutilizar sus huecos, una pagina que
    // crea y quita marcos agotaria `MAX_REALMS`.
    let mut rt = runtime();
    let first = rt.create_realm().unwrap();
    assert!(rt.remove_realm(first));
    rt.collect_garbage();
    for i in 0..rsm_js::MAX_REALMS + 100 {
        let r = rt.create_realm().unwrap_or_else(|| panic!("sin realm en la vuelta {i}"));
        assert!(rt.remove_realm(r));
        if i % 16 == 0 {
            rt.collect_garbage();
        }
    }
    rt.collect_garbage();
    // El identificador viejo no alcanza al realm que ocupa ahora su hueco.
    let now = rt.create_realm().unwrap();
    assert!(!rt.realm_is_alive(first));
    assert!(rt.realm_global(first).is_none());
    assert!(rt.enter_realm(first).is_none());
    assert!(!rt.remove_realm(first));
    assert!(rt.realm_is_alive(now));
}

#[test]
fn solo_los_objetos_de_clases_movibles_cambian_de_clase() {
    let (mut rt, main, other) = two();
    let plain = rt.register_class(ClassBuilder::new("Plano"));
    let a = rt.register_class(ClassBuilder::new("NodoA").movable());
    let va = rt.new_host_object(a, 1);
    let vp = rt.new_host_object(plain, 2);
    rt.enter_realm(other).unwrap();
    let b = rt.register_class(ClassBuilder::new("NodoB").movable());
    let plain_b = rt.register_class(ClassBuilder::new("PlanoB"));
    rt.enter_realm(main).unwrap();
    assert!(rt.set_host_extra_bytes(va, 1 << 20));
    assert!(!rt.rehome_host_object(vp, b, 3, other), "de una clase no movible");
    assert!(!rt.rehome_host_object(va, plain_b, 3, other), "a una clase no movible");
    assert!(!rt.rehome_host_object(va, b, 3, main), "a un realm que no es el de la clase");
    assert!(rt.rehome_host_object(va, b, 3, other));
    assert_eq!(rt.realm_of(va), Some(other));
    assert_eq!(rt.host_data(va).map(|d| d.1), Some(3));
    // Conserva los bytes que declaro fuera del heap: al quitarlos se descuentan.
    let before = rt.memory_usage();
    assert!(rt.set_host_extra_bytes(va, 0));
    assert_eq!(before - rt.memory_usage(), 1 << 20);
    // A un realm retirado, no.
    let c = rt.new_host_object(a, 4);
    rt.remove_realm(other);
    assert!(!rt.rehome_host_object(c, b, 5, other));
}

#[test]
fn las_clases_de_realms_soltados_dejan_su_hueco() {
    // Cada documento en blanco registra todas las clases de la plataforma en su realm: sin
    // reutilizar sus huecos, la tabla creceria con cada marco que se crea y se quita.
    let mut rt = runtime();
    let main = rt.current_realm();
    let mut viejo = None;
    for i in 0..300 {
        let r = rt.create_realm().unwrap();
        rt.enter_realm(r).unwrap();
        for k in 0..20 {
            let c = rt.register_class(ClassBuilder::new(&format!("C{k}")).finalizer(|_| {}));
            let _ = rt.new_host_object(c, 1);
            if i == 0 && k == 0 {
                viejo = Some(c);
            }
        }
        rt.enter_realm(main).unwrap();
        rt.remove_realm(r);
        rt.collect_garbage();
    }
    assert!(rt.host_class_slots() <= 60, "huecos de clases: {}", rt.host_class_slots());
    // El identificador de una clase de un realm soltado no alcanza a la que ocupa su hueco.
    assert!(rt.class_prototype(viejo.unwrap()).is_undefined());
}

#[test]
fn un_objeto_vivo_mantiene_su_clase_y_su_realm() {
    // Un objeto del anfitrion es del realm de su clase (aunque se cree con otro activo), asi
    // que mientras viva ese realm no se suelta y su identificador de clase no se reutiliza.
    let mut rt = runtime();
    let main = rt.current_realm();
    let r = rt.create_realm().unwrap();
    rt.enter_realm(r).unwrap();
    let old = rt.register_class(ClassBuilder::new("Vieja").named_getter(|rt, d, _| rt.string(&format!("vieja:{d}")).map(Some).map_err(Value::from)));
    rt.enter_realm(main).unwrap();
    let x = rt.new_host_object(old, 7);
    assert_eq!(rt.realm_of(x), Some(r));
    let g = rt.global_object();
    rt.set_property(g, "x", x).unwrap();
    rt.eval("Object.setPrototypeOf(x, null)", "a").unwrap();
    rt.remove_realm(r);
    for _ in 0..1100 {
        let r2 = rt.create_realm().unwrap();
        rt.enter_realm(r2).unwrap();
        let c = rt.register_class(ClassBuilder::new("Nueva").named_getter(|rt, _, _| rt.string("nueva").map(Some).map_err(Value::from)));
        rt.enter_realm(main).unwrap();
        assert_ne!(rt.host_data(x).map(|d| d.0), Some(c));
        rt.remove_realm(r2);
        rt.collect_garbage();
    }
    assert_eq!(ev_in(&mut rt, "String(x.algo)"), "vieja:7");
    // Los ganchos corren en el realm de la clase: lo que crean es de ese realm.
    let r3 = rt.create_realm().unwrap();
    rt.enter_realm(r3).unwrap();
    let made = rt.register_class(ClassBuilder::new("Hace").named_getter(|rt, _, _| Ok(Some(rt.global_object()))));
    let g3 = rt.global_object();
    rt.enter_realm(main).unwrap();
    let y = rt.new_host_object(made, 1);
    rt.set_property(g, "y", y).unwrap();
    rt.set_property(g, "g3", g3).unwrap();
    assert_eq!(ev_in(&mut rt, "Object.setPrototypeOf(y, null); [y.global === g3, y.global === globalThis].join()"), "true,false");
}

#[test]
fn los_huecos_que_agotan_generaciones_se_retiran() {
    // Tras dar la vuelta, un identificador viejo volveria a valer: el hueco se deja de usar.
    let mut rt = runtime();
    let main = rt.current_realm();
    let mut first = None;
    for _ in 0..1100 {
        let r = rt.create_realm().unwrap();
        rt.enter_realm(r).unwrap();
        let c = rt.register_class(ClassBuilder::new("C"));
        first.get_or_insert(c);
        rt.enter_realm(main).unwrap();
        rt.remove_realm(r);
        rt.collect_garbage();
        assert!(rt.class_prototype(first.unwrap()).is_undefined() || c == first.unwrap());
    }
    assert!(rt.host_class_slots() >= 2, "el primer hueco se retiro al agotarse");
}

#[test]
fn al_cambiar_de_clase_solo_se_suelta_el_campo_privado_indicado() {
    // El anfitrion suelta su almacen privado (retendria el realm de la ventana de antes); los
    // campos privados que puso la pagina se quedan.
    let (mut rt, main, other) = two();
    let a = rt.register_class(ClassBuilder::new("NodoA").movable());
    let v = rt.new_host_object(a, 1);
    let g = rt.global_object();
    rt.set_property(g, "v", v).unwrap();
    assert_eq!(
        ev_in(
            &mut rt,
            "class B { constructor(o) { return o } } globalThis.almacen = {}; class S extends B { #p = almacen; static has(o) { return #p in o } } class P extends B { #secreto = 1; static has(o) { return #secreto in o } } new S(v); new P(v); v.visible = 2; globalThis.S = S; globalThis.P = P; S.has(v) && P.has(v)"
        ),
        "true"
    );
    let almacen = rt.get_property(g, "almacen").unwrap();
    assert_eq!(rt.drop_private_holding(v, almacen), 1);
    rt.enter_realm(other).unwrap();
    let b = rt.register_class(ClassBuilder::new("NodoB").movable());
    rt.enter_realm(main).unwrap();
    assert!(rt.rehome_host_object(v, b, 2, other));
    assert_eq!(ev_in(&mut rt, "S.has(v) + ' ' + P.has(v) + ' ' + v.visible"), "false true 2");
}

#[test]
fn tipo_del_receptor_en_la_pila() {
    // Como V8: sin tipo cuando el receptor es el global de cualquier realm (el de un iframe, en
    // Chrome), y la clase para los objetos del anfitrion (`HTMLBodyElement.f`).
    let (mut rt, _, _) = two();
    let class = rt.register_class(ClassBuilder::new("Nodo"));
    let n = rt.new_host_object(class, 1);
    let mg = rt.global_object();
    rt.set_property(mg, "nodo", n).unwrap();
    let src = "function F() { return new Error('x').stack.split('\\n')[1].split(' (')[0] } [F.call(otro), F.call(globalThis), F.call(nodo), F.call({})].join()";
    assert_eq!(ev_in(&mut rt, src), "    at F,    at F,    at Nodo.F,    at Object.F");
    // Un constructor sin nombre: `Object` (V8 pone el nombre que infiere del codigo, que aqui
    // no se guarda).
    assert_eq!(ev_in(&mut rt, "F.call(new (0, class {})())"), "    at Object.F");
}

#[test]
fn a_root_keeps_a_removed_realm_only_if_another_realm_made_it() {
    let (mut rt, main, other) = two();
    let f = rt.eval("otro.eval('var n = 7; (function () { return n + [].length })')", "f.js").unwrap();
    // La tiene el realm principal (como un oyente suyo con una funcion del marco).
    let held = rt.root(f);
    ev_in(&mut rt, "otro = undefined");
    assert!(rt.remove_realm(other));
    rt.collect_garbage();
    rt.collect_garbage();
    assert!(rt.realm_global(other).is_some() && rt.take_released_realms().is_empty());
    let f = held.get(&rt);
    let r = rt.call_function(f, Value::UNDEFINED, &[]).unwrap();
    assert_eq!(r.as_number(), Some(7.0));
    drop(held);
    rt.collect_garbage();
    rt.collect_garbage();
    assert!(rt.realm_global(other).is_none());
    assert_eq!(rt.take_released_realms(), [other]);
    assert!(rt.take_released_realms().is_empty());
    assert_eq!(rt.current_realm(), main);
}

#[test]
fn the_roots_of_a_released_realm_let_go_of_what_they_pointed_to() {
    let (mut rt, main, other) = two();
    // Una raiz del marco a un objeto de la pagina y a una cadena: al soltarse el marco no
    // sostienen nada ni quedan apuntando a lo recogido.
    ev_in(&mut rt, "var de_la_pagina = { grande: new Array(20000).fill(1).map((x, i) => ({ i })) }");
    let v = rt.eval("de_la_pagina", "v.js").unwrap();
    rt.enter_realm(other).unwrap();
    let held = rt.root(v);
    let text = rt.string(&"x".repeat(100_000)).unwrap();
    let held_text = rt.root(text);
    rt.enter_realm(main).unwrap();
    ev_in(&mut rt, "de_la_pagina = undefined; otro = undefined");
    rt.collect_garbage();
    let before = rt.memory_usage();
    assert!(rt.remove_realm(other));
    rt.collect_garbage();
    rt.collect_garbage();
    assert_eq!(rt.take_released_realms(), [other]);
    assert!(held.get(&rt).is_undefined() && held_text.get(&rt).is_undefined());
    assert!(rt.memory_usage() + 500_000 < before, "{} -> {}", before, rt.memory_usage());
}

#[test]
fn the_heap_limit_can_grow_and_shrink() {
    let mut rt = runtime();
    rt.set_heap_limit(4 << 20);
    let src = "var a = []; for (let i = 0; i < 200; i++) a.push(new Array(10000).fill(i)); a.length";
    let full = ev_in(&mut rt, src);
    assert!(full.starts_with("RangeError"), "{full}");
    ev_in(&mut rt, "a = undefined");
    rt.set_heap_limit(64 << 20);
    assert_eq!(ev_in(&mut rt, src), "200");
    rt.set_heap_limit(4 << 20);
    let again = ev_in(&mut rt, "var b = []; for (let i = 0; i < 200; i++) b.push(new Array(10000).fill(i)); b.length");
    assert!(again.starts_with("RangeError"), "{again}");
}

/// El guardian de compilacion es de cada realm y manda en el de la funcion llamada; lo que compila
/// el anfitrion y sus compiladores sin guardian no pasan por el.
#[test]
fn the_compile_guard_belongs_to_the_realm_of_the_function_called() {
    let (mut rt, _, other) = two();
    let prev = rt.enter_realm(other).unwrap();
    rt.set_compile_guard(std::rc::Rc::new(|rt, code, _| Some(format!("no: {}", rt.value_to_string(code).unwrap()))));
    rt.enter_realm(prev).unwrap();
    let tried = "const t = f => { try { return f() } catch (e) { return e.constructor.name + ' ' + e.message } };";
    assert_eq!(ev_in(&mut rt, &format!("{tried} [t(() => eval('1')), t(() => Function('return 2')())].join()")), "1,2");
    assert_eq!(
        ev_in(&mut rt, "[t(() => otro.eval('1 + 1')), t(() => otro.Function('a', 'return a')), t(() => otro.eval(7))].join('|')"),
        "EvalError no: 1 + 1|EvalError no: (function anonymous(a\n) {\nreturn a\n})|7"
    );
    assert_eq!(in_realm(&mut rt, other, &format!("{tried} [t(() => eval('1')), t(() => uno.eval('3'))].join()")), "EvalError no: 1,3");
    let prev = rt.enter_realm(other).unwrap();
    // Se usan despues de otras llamadas: hay que enraizarlos.
    let (function, eval) = rt.unguarded_compilers().unwrap();
    let (function, eval) = (rt.root(function), rt.root(eval));
    let body = rt.string("return eval.length + Function.length").unwrap();
    let function = function.get(&mut rt);
    let made = rt.call_function(function, Value::UNDEFINED, &[body]).unwrap();
    let got = rt.call_function(made, Value::UNDEFINED, &[]).unwrap();
    assert_eq!(rt.value_to_string(got).unwrap(), "2");
    let text = rt.string("typeof uno").unwrap();
    let f = eval.get(&mut rt);
    let got = rt.call_function(f, Value::UNDEFINED, &[text]).unwrap();
    assert_eq!(rt.value_to_string(got).unwrap(), "object");
    // El codigo que corren sigue sometido al guardian.
    let nested = rt.string("try { eval('1') } catch (e) { e.constructor.name }").unwrap();
    let f = eval.get(&mut rt);
    let got = rt.call_function(f, Value::UNDEFINED, &[nested]).unwrap();
    assert_eq!(rt.value_to_string(got).unwrap(), "EvalError");
    rt.enter_realm(prev).unwrap();
}

/// El guardian sabe quien compila y si todo el codigo venia de objetos con codigo; de ellos, `new
/// Function` toma su texto sin llamar a `toString`.
#[test]
fn the_compile_guard_learns_whether_the_code_was_trusted() {
    let mut rt = runtime();
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = seen.clone();
    rt.set_compile_guard(std::rc::Rc::new(move |_, _, how| {
        log.borrow_mut().push((how.function, how.trusted));
        None
    }));
    // Con codigo: los objetos con `code`.
    rt.set_code_for_eval(std::rc::Rc::new(|rt, v| rt.get_property(v, "code").ok().filter(|c| c.is_string())));
    let got = ev_in(
        &mut rt,
        "const c = code => ({ code, toString: () => 'return 0' });
         [eval(c('1 + 1')), (0, eval)(c('2')), eval('3'), Function(c('return 4'))(), Function(c('a'), c('return a'))(5),
          Function('a', c('return a'))(6), Function(c('a'), 'return a')(7), Function()()].join()",
    );
    assert_eq!(got, "2,2,3,4,5,6,7,");
    assert_eq!(*seen.borrow(), [(false, true), (false, true), (false, false), (true, true), (true, true), (true, false), (true, false), (true, false)]);
}
