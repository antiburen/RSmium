//! API del integrador: funciones, clases e interceptores del anfitrion, errores,
//! promesas, limites y datos binarios.
#![forbid(unsafe_code)]

mod common;
use common::{ev_in, runtime, show};
use rsm_js::{ClassBuilder, ErrorKind, ErrorType, Limits, Runtime, Value, ValueType};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[test]
fn funciones_con_estado() {
    let mut rt = runtime();
    let n = Rc::new(RefCell::new(0));
    let c = n.clone();
    rt.register_function("cuenta", 2, move |_, info| {
        *c.borrow_mut() += info.args.len();
        Ok(Value::from(*c.borrow() as u32))
    });
    assert_eq!(ev_in(&mut rt, "cuenta(1, 2); cuenta(3) + cuenta.name + cuenta.length"), "3cuenta2");
    assert_eq!(*n.borrow(), 3);
    rt.register_function("falla", 0, |rt, _| Err(rt.new_error(ErrorType::TypeError, "del anfitrion")));
    assert_eq!(ev_in(&mut rt, "try { falla() } catch (e) { e instanceof TypeError && e.message }"), "del anfitrion");
    // No es constructor.
    assert!(ev_in(&mut rt, "new cuenta()").starts_with("TypeError"));
}

#[test]
fn clases_del_anfitrion() {
    let mut rt = runtime();
    let names: Rc<RefCell<BTreeMap<u64, String>>> = Rc::default();
    let base = rt.register_class(ClassBuilder::new("Base").method("tipo", 0, |rt, _| rt.string("base").map_err(Value::from)));
    let (g, s, k) = (names.clone(), names.clone(), names.clone());
    let id = Rc::new(RefCell::new(None));
    let id2 = id.clone();
    let class = rt.register_class(
        ClassBuilder::new("Elemento")
            .parent(base)
            .constructor(move |rt, call| {
                if call.new_target.is_none() {
                    return Err(rt.new_error(ErrorType::TypeError, "falta new"));
                }
                let name = rt.value_to_string(call.arg(0)).map_err(|e| e.value)?;
                let n = k.borrow().len() as u64 + 1;
                k.borrow_mut().insert(n, name);
                let class = id2.borrow().ok_or(Value::UNDEFINED)?;
                rt.new_host_object_for(call, class, n)
            })
            .accessor(
                "nombre",
                move |rt, call| {
                    let Some((_, d)) = rt.host_data(call.this) else { return Err(rt.new_error(ErrorType::TypeError, "receptor invalido")) };
                    let s = g.borrow().get(&d).cloned().unwrap_or_default();
                    rt.string(&s).map_err(Value::from)
                },
                move |rt, call| {
                    let v = rt.value_to_string(call.arg(0)).map_err(|e| e.value)?;
                    if let Some((_, d)) = rt.host_data(call.this) {
                        s.borrow_mut().insert(d, v);
                    }
                    Ok(Value::UNDEFINED)
                },
            )
            .static_method("crear", 0, |rt, _| rt.string("estatico").map_err(Value::from)),
    );
    *id.borrow_mut() = Some(class);
    assert_eq!(ev_in(&mut rt, "var e = new Elemento('div'); e.nombre += '!'; e.nombre + e.tipo() + Elemento.crear()"), "div!baseestatico");
    assert_eq!(ev_in(&mut rt, "(e instanceof Base) + String(e) + (e.constructor === Elemento)"), "true[object Elemento]true");
    assert_eq!(ev_in(&mut rt, "class Mio extends Elemento { doble() { return this.nombre + this.nombre } } new Mio('x').doble()"), "xx");
    assert!(ev_in(&mut rt, "Elemento('a')").contains("falta new"));
    assert!(ev_in(&mut rt, "new Base()").contains("Illegal constructor"));
    assert!(ev_in(&mut rt, "Object.getOwnPropertyDescriptor(Elemento.prototype, 'nombre').get.call({})").contains("receptor invalido"));
    assert_eq!(names.borrow().get(&1).map(String::as_str), Some("div!"));
    // Los expandos del script conviven con el objeto del anfitrion.
    assert_eq!(ev_in(&mut rt, "e.extra = {a: 1}; e.extra.a + Object.keys(e).join()"), "1extra");
}

#[test]
fn interceptores() {
    let mut rt = runtime();
    let data: Rc<RefCell<BTreeMap<String, String>>> = Rc::default();
    let (g, s, d, e) = (data.clone(), data.clone(), data.clone(), data.clone());
    let class = rt.register_class(
        ClassBuilder::new("Almacen")
            .named_getter(move |rt, _, k| g.borrow().get(k).cloned().map(|v| rt.string(&v).map_err(Value::from)).transpose())
            .named_setter(move |rt, _, k, v| {
                if k == "prohibido" {
                    return Err(rt.new_error(ErrorType::RangeError, "no"));
                }
                let v = rt.value_to_string(v).map_err(|e| e.value)?;
                s.borrow_mut().insert(k.into(), v);
                Ok(true)
            })
            .named_deleter(move |_, _, k| Ok(d.borrow_mut().remove(k).is_some()))
            .named_enumerator(move |_, _| e.borrow().keys().cloned().collect())
            .indexed_getter(|_, d, i| Ok((i < 3).then(|| Value::from(i * 10 + d as u32))))
            .indexed_length(|_, _| 3)
            .method("metodo", 0, |rt, _| rt.string("m").map_err(Value::from)),
    );
    let o = rt.new_host_object(class, 5);
    let global = rt.global_object();
    rt.set_property(global, "a", o).unwrap();
    assert_eq!(ev_in(&mut rt, "a.x = 1; a['y'] = {toString: () => 'dos'}; a.x + a.y + a.z + a.metodo()"), "1dosundefinedm");
    assert_eq!(ev_in(&mut rt, "a[0] + ',' + a[2] + ',' + a[3] + ('x' in a) + ('q' in a) + (1 in a)"), "5,25,undefinedtruefalsetrue");
    assert_eq!(ev_in(&mut rt, "Object.keys(a).join() + JSON.stringify(a)"), "0,1,2,x,y{\"0\":5,\"1\":15,\"2\":25,\"x\":\"1\",\"y\":\"dos\"}");
    assert_eq!(ev_in(&mut rt, "delete a.x; var r = []; for (var k in a) r.push(k); r.join()"), "0,1,2,y,metodo");
    assert_eq!(ev_in(&mut rt, "try { a.prohibido = 1 } catch (e) { e.name }"), "RangeError");
    assert!(!data.borrow().contains_key("x"));
}

/// Lo que es de la interfaz de un objeto del anfitrion el script no lo crea, cambia ni borra, sin
/// que la clase declare nada; los valores, los de Chrome 159 para sus colecciones. El anfitrion si.
#[test]
fn propiedades_de_interfaz_de_solo_lectura() {
    let mut rt = runtime();
    let items = rt.register_class(
        ClassBuilder::new("Lista")
            .indexed_getter(|_, _, i| Ok((i < 2).then(|| Value::from(i + 1))))
            .indexed_length(|_, _| 2)
            .named_getter(|_, _, k| Ok((k == "uno").then(|| Value::from(1u32)))),
    );
    let fixed = rt.register_class(ClassBuilder::new("Fija").own_indices());
    let (a, b) = (rt.new_host_object(items, 0), rt.new_host_object(fixed, 0));
    let global = rt.global_object();
    rt.set_property(global, "a", a).unwrap();
    rt.set_property(global, "b", b).unwrap();
    // El anfitrion pone, cambia y quita los indices de los suyos.
    rt.define_property(b, "0", Value::from(1u32), true).unwrap();
    rt.define_property(b, "0", Value::from(1u32), true).unwrap();
    rt.define_property(b, "1", Value::from(2u32), true).unwrap();
    let probe = "function probe(o, k) {
            const before = o[k], name = f => { try { return String(f()); } catch (e) { return e.name; } };
            const d = Object.getOwnPropertyDescriptor(o, k);
            const out = [d ? [d.writable, d.enumerable, d.configurable].map(Number).join('') : 'no', k in o,
                name(() => { o[k] = 'zz'; return o[k] === before; }),
                name(() => { (function () { 'use strict'; o[k] = 'zz'; })(); }),
                name(() => Reflect.set(o, k, 'zz')),
                name(() => { Object.defineProperty(o, k, { value: 'yy' }); }),
                name(() => delete o[k]),
                name(() => { (function () { 'use strict'; delete o[k]; })(); }),
                o[k] === before];
            return out.join();
        }
        function whole(o) {
            const name = f => { try { f(); return 'ok'; } catch (e) { return e.name; } };
            o.extra = 1;
            return [Reflect.preventExtensions(o), name(() => Object.freeze(o)), name(() => Object.seal(o)), o.extra, Object.keys(o).join(' ')].join();
        }";
    ev_in(&mut rt, probe);
    // En rango: se ignora, en estricto lanza, y no se borra.
    let inside = "011,true,true,TypeError,false,TypeError,false,TypeError,true";
    assert_eq!(ev_in(&mut rt, "probe(a, 0)"), inside);
    assert_eq!(ev_in(&mut rt, "probe(b, 1)"), inside);
    // Fuera de rango no se puede crear.
    for k in ["a, 5", "b, 5", "a, 4294967294"] {
        assert_eq!(ev_in(&mut rt, &format!("probe({k})")), "no,false,true,TypeError,false,TypeError,true,undefined,true", "{k}");
    }
    // Un nombre sin quien lo escriba: ni se enumera, ni se escribe, ni se borra.
    assert_eq!(ev_in(&mut rt, "probe(a, 'uno')"), "001,true,true,TypeError,false,TypeError,false,TypeError,true");
    assert_eq!(ev_in(&mut rt, "whole(a)"), "false,TypeError,TypeError,1,0 1 extra");
    assert_eq!(ev_in(&mut rt, "whole(b)"), "false,TypeError,TypeError,1,0 1 extra");
    // Ni a traves de quien hereda de ella, aunque el prototipo tenga un setter para el indice.
    assert_eq!(
        ev_in(
            &mut rt,
            "Object.defineProperty(Object.prototype, 0, { set() { throw new Error('no') }, configurable: true }); var c = Object.create(a); c[0] = 9; var r = [c[0], a[0]].join(); delete Object.prototype[0]; r"
        ),
        "1,1"
    );
    assert!(rt.delete_property(b, "1").unwrap());
    assert_eq!(ev_in(&mut rt, "b[1] + ',' + (1 in b)"), "undefined,false");
}

/// Sin propiedades indexadas, un indice es un nombre mas (`localStorage[0]`, `dataset[0]`), y
/// `defineProperty` pasa por quien escribe.
#[test]
fn indices_que_son_nombres() {
    let mut rt = runtime();
    let data: Rc<RefCell<BTreeMap<String, String>>> = Rc::default();
    let (g, s, d) = (data.clone(), data.clone(), data.clone());
    let class = rt.register_class(
        ClassBuilder::new("Almacen")
            .named_getter(move |rt, _, k| g.borrow().get(k).cloned().map(|v| rt.string(&v).map_err(Value::from)).transpose())
            .named_setter(move |rt, _, k, v| {
                let v = rt.value_to_string(v).map_err(|e| e.value)?;
                s.borrow_mut().insert(k.into(), v);
                Ok(true)
            })
            .named_deleter(move |_, _, k| Ok(d.borrow_mut().remove(k).is_some())),
    );
    let o = rt.new_host_object(class, 0);
    let global = rt.global_object();
    rt.set_property(global, "a", o).unwrap();
    assert_eq!(
        ev_in(
            &mut rt,
            "a[0] = 'cero'; Object.defineProperty(a, 'x', { value: 'equis' }); Object.defineProperty(a, 7, { value: 'siete' }); [a[0], a.x, a[7], 0 in a].join()"
        ),
        "cero,equis,siete,true"
    );
    assert_eq!(data.borrow().iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(","), "0=cero,7=siete,x=equis");
    assert_eq!(ev_in(&mut rt, "delete a[0]; String(a[0])"), "undefined");
    assert!(!data.borrow().contains_key("0"));
}

/// Coleccion de prueba: tiene `dato` elementos (el numero de su dato opaco) y un nombre,
/// `propio`, que solo aparece si el dato es impar.
fn coleccion(rt: &mut Runtime, name: &str, first: bool, asked: Rc<RefCell<Vec<String>>>) -> rsm_js::ClassId {
    let b = ClassBuilder::new(name)
        .named_getter(move |rt, d, k| {
            asked.borrow_mut().push(k.to_string());
            let found = matches!(k, "length" | "item" | "toString") || (k == "propio" && d % 2 == 1);
            found.then(|| rt.string(&format!("nombre:{k}:{d}")).map_err(Value::from)).transpose()
        })
        .indexed_getter(|_, d, i| Ok((u64::from(i) < d).then(|| Value::from(i * 10))))
        .getter("length", |rt, call| Ok(Value::from(rt.host_data(call.this).map_or(0, |x| x.1 as u32))))
        .method("item", 1, |_, _| Ok(Value::from(7u32)));
    rt.register_class(if first { b.named_properties_first() } else { b })
}

#[test]
fn nombres_del_anfitrion_y_prototipo() {
    let mut rt = runtime();
    let asked: Rc<RefCell<Vec<String>>> = Rc::default();
    let normal = coleccion(&mut rt, "Coleccion", false, asked.clone());
    let delante = coleccion(&mut rt, "Formulario", true, asked.clone());
    let global = rt.global_object();
    for (name, class, data) in [("a", normal, 2), ("b", normal, 3), ("f", delante, 2)] {
        let o = rt.new_host_object(class, data);
        rt.set_property(global, name, o).unwrap();
    }
    // Lo heredado tapa al nombre, que ni se pregunta; repetido, para pasar por los caches.
    let src = "var r; for (let i = 0; i < 50; i++) r = [a.length, b.length, a.item(), typeof a.toString, 'length' in a].join(); r";
    assert_eq!(ev_in(&mut rt, src), "2,3,7,function,true");
    assert!(asked.borrow().is_empty(), "{:?}", asked.borrow());
    assert_eq!(ev_in(&mut rt, "Object.getOwnPropertyDescriptor(a, 'length') + ',' + a.hasOwnProperty('item')"), "undefined,false");
    // Lo que no se hereda se sigue preguntando cada vez, con objetos de la misma forma.
    let src = "var r; for (let i = 0; i < 50; i++) r = [a, b, a, b].map(o => o.propio).join(); r";
    assert_eq!(ev_in(&mut rt, src), ",nombre:propio:3,,nombre:propio:3");
    // Una propiedad nueva en el prototipo pasa a taparlo, y al borrarla vuelve.
    let src = "var P = Object.getPrototypeOf(a), leer = o => o.propio, r = [];
        for (let i = 0; i < 50; i++) leer(b);
        P.propio = 'proto'; for (let i = 0; i < 50; i++) r[0] = leer(b) + leer(a);
        delete P.propio; r[1] = leer(b) + leer(a); r.join()";
    assert_eq!(ev_in(&mut rt, src), "protoproto,nombre:propio:3undefined");
    // Con los nombres por delante manda el getter, aunque lo mismo ya se haya leido heredado
    // en otro objeto con ese prototipo.
    assert_eq!(ev_in(&mut rt, "var r; for (let i = 0; i < 50; i++) r = [f.length, f.item, f.propio].join(); r"), "nombre:length:2,nombre:item:2,");
    let src = "Object.setPrototypeOf(f, P); var leer = o => o.length, r; for (let i = 0; i < 50; i++) r = leer(a) + ',' + leer(f) + ',' + leer(a); r";
    assert_eq!(ev_in(&mut rt, src), "2,nombre:length:2,2");
    // Un proxy en la cadena no ejecuta sus trampas al mirar si el nombre se hereda.
    let src = "var vistas = []; Object.setPrototypeOf(b, new Proxy({}, { getOwnPropertyDescriptor(t, k) { vistas.push(k) } })); b.propio + '|' + vistas.join()";
    assert_eq!(ev_in(&mut rt, src), "nombre:propio:3|");
}

#[test]
fn iteracion_de_colecciones_del_anfitrion() {
    let mut rt = runtime();
    let class = coleccion(&mut rt, "Coleccion", false, Rc::default());
    let global = rt.global_object();
    let o = rt.new_host_object(class, 3);
    rt.set_property(global, "c", o).unwrap();
    assert_eq!(ev_in(&mut rt, "Coleccion.prototype[Symbol.iterator] = Array.prototype[Symbol.iterator]"), "function values() { [native code] }");
    assert_eq!(ev_in(&mut rt, "var r = []; for (const x of c) r.push(x); r.join() + '|' + Array.from(c) + '|' + [...c]"), "0,10,20|0,10,20|0,10,20");
    let src = "var it = Array.prototype.entries.call(c), r = []; for (const [i, x] of it) r.push(i + ':' + x); r.join() + '|' + it.next().done";
    assert_eq!(ev_in(&mut rt, src), "0:0,1:10,2:20|true");
    // La longitud se relee en cada paso.
    let src = "var n = 3, o = { get length() { return n }, 0: 'a', 1: 'b', 2: 'c', [Symbol.iterator]: Array.prototype.values };
        var r = []; for (const x of o) { r.push(x); n = 2 } r.join()";
    assert_eq!(ev_in(&mut rt, src), "a,b");
    // Lo que lanza un paso llega al que itera, y la pila nombra el `next` que no se llamo.
    let src = "var o = { get length() { throw new Error('largo') }, [Symbol.iterator]: Array.prototype.values };
        try { Array.from(o) } catch (e) { e.message + ':' + /at .*next/.test(e.stack) }";
    assert_eq!(ev_in(&mut rt, src), "largo:true");
    // Un `next` sustituido se sigue llamando.
    let src = "var P = Object.getPrototypeOf([][Symbol.iterator]()), next = P.next, k = 0;
        P.next = function () { k++; return next.call(this) }; var r = Array.from(c).join(); P.next = next; r + '|' + k";
    assert_eq!(ev_in(&mut rt, src), "0,10,20|4");
}

#[test]
fn errores_con_posicion() {
    let mut rt = runtime();
    let e = rt.eval("var a = 1;\nvar b = ;\n", "s.js").unwrap_err();
    assert_eq!((e.name.as_str(), e.line, e.column, e.source.as_str()), ("SyntaxError", 2, 9, "s.js"));
    let e = rt.eval("function f() {\n  throw new Error('x');\n}\n\nf();", "t.js").unwrap_err();
    assert_eq!((e.message.as_str(), e.line, e.column), ("x", 2, 9));
    assert!(e.stack.contains("at f (t.js:2:") && e.stack.contains("t.js:5:"), "{}", e.stack);
    assert_eq!(e.kind, ErrorKind::Thrown);
    let e = rt.eval("var a = {}; a.\u{f1}().b", "u.js").unwrap_err();
    assert_eq!((e.name.as_str(), e.line), ("TypeError", 1));
    let e = rt.eval("throw {codigo: 3}", "v.js").unwrap_err();
    let c = rt.get_property(e.value, "codigo").unwrap();
    assert_eq!(c.as_number(), Some(3.0));
    // Convertir un error a texto no ejecuta codigo del script.
    let e = rt.eval("throw {get message() { pwned = 1 }, toString() { pwned = 1 }}", "w.js").unwrap_err();
    assert!(!e.message.is_empty());
    assert_eq!(ev_in(&mut rt, "typeof pwned"), "undefined");
}

#[test]
fn valores() {
    let mut rt = runtime();
    let arr = rt.array(&[Value::from(1), Value::TRUE, Value::NULL]).unwrap();
    let o = rt.object();
    rt.set_property(o, "lista", arr).unwrap();
    rt.set_index(o, 7, Value::from(2.5)).unwrap();
    rt.define_property(o, "oculta", Value::FALSE, false).unwrap();
    assert_eq!(rt.own_property_names(o).unwrap(), ["7", "lista"]);
    assert!(rt.has_property(o, "oculta").unwrap());
    assert!(rt.delete_property(o, "7").unwrap());
    assert!(rt.get_index(o, 7).unwrap().is_undefined());
    assert_eq!(rt.type_of(arr), ValueType::Object);
    assert!(rt.is_array_value(arr) && !rt.is_array_value(o));
    let lone = rt.string_utf16(&[0xD800, 0x61]).unwrap();
    assert_eq!(rt.value_to_utf16(lone).unwrap(), [0xD800, 0x61]);
    assert_eq!(rt.value_to_string(lone).unwrap(), "\u{FFFD}a");
    let big = rt.eval("10n ** 30n", "b.js").unwrap();
    assert_eq!(rt.type_of(big), ValueType::BigInt);
    assert_eq!(show(&mut rt, big), format!("1{}", "0".repeat(30)));
    assert!(rt.value_to_number(big).is_err());
    let f = rt.eval("(class { constructor(a) { this.a = a } })", "c.js").unwrap();
    assert_eq!(rt.type_of(f), ValueType::Function);
    let i = rt.construct_object(f, &[Value::from(9)]).unwrap();
    assert_eq!(rt.get_property(i, "a").unwrap().as_number(), Some(9.0));
    let b = rt.array_buffer(&[1, 2, 3, 4]).unwrap();
    let g = rt.global_object();
    rt.set_property(g, "buf", b).unwrap();
    let v = rt.eval("new Uint8Array(buf, 1, 2)[0] = 9; new Uint8Array(buf, 1, 2)", "d.js").unwrap();
    assert_eq!(rt.buffer_bytes(v), Some(&[9, 3][..]));
    assert_eq!(rt.detach_array_buffer(b), Some(vec![1, 9, 3, 4]));
    assert_eq!(ev_in(&mut rt, "buf.byteLength"), "0");
}

#[test]
fn promesas_del_anfitrion() {
    let mut rt = runtime();
    let g = rt.global_object();
    for (n, ok) in [("bien", true), ("mal", false)] {
        let p = rt.create_promise();
        assert!(rt.promise_state(p).is_none());
        rt.set_property(g, n, p).unwrap();
        rt.eval(&format!("var r_{n}; {n}.then(v => r_{n} = 'ok' + v, e => r_{n} = 'no' + e)"), "p.js").unwrap();
        let p = rt.get_property(g, n).unwrap();
        if ok {
            rt.fulfill_promise(p, Value::from(1)).unwrap();
        } else {
            rt.reject_promise_with(p, Value::from(2)).unwrap();
        }
        assert!(rt.has_pending_microtasks());
        rt.run_microtasks().unwrap();
    }
    assert_eq!(ev_in(&mut rt, "r_bien + r_mal"), "ok1no2");
    assert!(rt.take_unhandled_rejections().is_empty());
    rt.eval("Promise.reject(new Error('suelta')); Promise.reject(1).catch(() => {})", "p.js").unwrap();
    rt.run_microtasks().unwrap();
    let u = rt.take_unhandled_rejections();
    assert_eq!(u.len(), 1);
    let Some(Err(reason)) = rt.promise_state(u[0]) else { panic!("deberia estar rechazada") };
    assert_eq!(rt.to_js_error(reason).message, "suelta");
    let f = rt.eval("(() => { micro = 'hecha' })", "q.js").unwrap();
    rt.enqueue_microtask(f);
    rt.run_microtasks().unwrap();
    assert_eq!(ev_in(&mut rt, "micro"), "hecha");
}

#[test]
fn react_no_consulta_constructor_ni_species() {
    let mut rt = runtime();
    rt.eval(
        "var mira = 0, r = '';
         var p = Promise.resolve(1), mala = Promise.reject(2);
         mala.catch(() => {});
         Object.defineProperty(Promise.prototype, 'constructor', { get() { mira++; return Promise; } });
         Object.defineProperty(Promise, Symbol.species, { get() { mira++; return Promise; } });
         var ok = v => { r += 'ok' + v; return 3; }, no = e => { r += 'no' + e; };",
        "r.js",
    )
    .unwrap();
    let get = |rt: &mut Runtime, n: &str| {
        let g = rt.global_object();
        rt.get_property(g, n).unwrap()
    };
    let (p, mala, ok, no) = (get(&mut rt, "p"), get(&mut rt, "mala"), get(&mut rt, "ok"), get(&mut rt, "no"));
    let derivada = rt.react(p, ok, no).unwrap();
    rt.react(derivada, ok, no).unwrap();
    rt.react(mala, Value::UNDEFINED, no).unwrap();
    assert!(rt.react(Value::from(1), ok, no).is_err(), "solo promesas nativas");
    rt.run_microtasks().unwrap();
    assert_eq!(ev_in(&mut rt, "mira + ' ' + r"), "0 ok1no2ok3");
    assert!(rt.take_unhandled_rejections().is_empty());
}

#[test]
fn modulos_solo_analisis() {
    let mut rt = runtime();
    assert!(rt.check_syntax_of("import a from 'b'; export default a; await 1;", "m.js", true).is_ok());
    assert_eq!(rt.check_syntax_of("export {x}", "m.js", true).unwrap_err().name, "SyntaxError");
    assert!(rt.check_syntax_of("import a from 'b'", "m.js", false).is_err());
    rt.eval("var e; import('x').catch(x => e = x.message)", "m.js").unwrap();
    rt.run_microtasks().unwrap();
    assert_eq!(ev_in(&mut rt, "e"), "Dynamic import is not supported");
}

#[test]
fn memoria_y_zona_horaria() {
    let mut rt = Runtime::new(Limits { heap_bytes: 4 << 20, ..Limits::default() });
    // Recolectar a peticion suelta ademas las tablas de consulta creadas al arrancar.
    rt.collect_garbage();
    let base = rt.memory_usage();
    assert!(base < 1 << 20, "un runtime vacio ocupa {base} bytes");
    rt.eval("var x = 'a'.repeat(1 << 20)", "m.js").unwrap();
    assert!(rt.memory_usage() >= base + (1 << 20));
    rt.eval("x = null", "m.js").unwrap();
    rt.collect_garbage();
    assert!(rt.memory_usage() < base + (256 << 10));
    rt.set_timezone_offset(120);
    assert_eq!(ev_in(&mut rt, "new Date(0).getHours() + '|' + new Date(2000, 0, 1).getTime() + '|' + new Date(0).getTimezoneOffset()"), "2|946677600000|-120");
}

/// Con una tabla de cambios de hora, `Date` aplica el desplazamiento de cada fecha.
#[test]
fn zona_horaria_con_cambios_de_hora() {
    let mut rt = Runtime::new(Limits::default());
    // Europa central en 2024: +60 en invierno, +120 desde el 31 de marzo a la 01:00 UTC
    // hasta el 27 de octubre a la 01:00 UTC.
    rt.set_timezone(&[(0, 60), (1_711_846_800_000, 120), (1_729_990_800_000, 60)]);
    let src = "[new Date(Date.UTC(2024, 0, 15, 12)).getHours(), new Date(Date.UTC(2024, 6, 15, 12)).getHours(), new Date(2024, 6, 15, 14).getTime() === Date.UTC(2024, 6, 15, 12), \
        new Date(2024, 0, 15, 13).getTime() === Date.UTC(2024, 0, 15, 12), new Date(Date.UTC(2024, 6, 1)).getTimezoneOffset(), new Date(Date.UTC(2024, 11, 1)).getTimezoneOffset(), \
        new Date('2024-07-15T14:00:00').getTime() === Date.UTC(2024, 6, 15, 12), new Date('2024-07-15T14:00:00Z').getUTCHours(), \
        new Date(2024, 2, 31, 1, 59).getTime() === Date.UTC(2024, 2, 31, 0, 59), new Date(2024, 2, 31, 3, 0).getTime() === Date.UTC(2024, 2, 31, 1, 0), \
        /GMT\\+0200/.test(new Date(Date.UTC(2024, 6, 15)).toString())].join()";
    assert_eq!(ev_in(&mut rt, src), "13,14,true,true,-120,-60,true,14,true,true,true");
    rt.set_timezone(&[]);
    assert_eq!(ev_in(&mut rt, "new Date(Date.UTC(2024, 6, 15, 12)).getHours()"), "12");
}

/// El runtime es independiente: varios conviven en hilos distintos.
#[test]
fn runtimes_en_paralelo() {
    let hs: Vec<_> = (0..4)
        .map(|i| {
            std::thread::spawn(move || {
                let mut rt = runtime();
                ev_in(&mut rt, &format!("var s = 0; for (var i = 0; i < 1e4; i++) s += {i}; s"))
            })
        })
        .collect();
    for (i, h) in hs.into_iter().enumerate() {
        assert_eq!(h.join().unwrap(), (i * 10_000).to_string());
    }
}

/// Perfil por funcion: el tiempo va a las funciones que corren, con su lugar en el fuente.
#[test]
fn perfil_por_funcion() {
    let mut rt = runtime();
    assert_eq!(rt.js_profile_report(10), "");
    rt.set_js_profiling(true);
    rt.eval(
        "function caliente(n) { let s = 0; for (let i = 0; i < n; i++) s += i % 7; return s }\nfunction fuera() { return caliente(3e6) }\nfuera()",
        "perfil.js",
    )
    .unwrap();
    let r = rt.js_profile_report(10);
    let linea = r.lines().find(|l| l.contains("\tcaliente\t")).unwrap_or_else(|| panic!("{r}"));
    assert!(linea.ends_with("perfil.js:1:1"), "{linea}");
    assert!(r.lines().any(|l| l.contains("\tfuera\tperfil.js:2:1")), "{r}");
    // El informe vacia lo acumulado.
    assert!(!rt.js_profile_report(10).contains("caliente"));
}

/// JS que llama a una funcion nativa que vuelve a llamar a JS (`sort` con comparador) dentro de
/// una funcion del anfitrion: el tiempo de esas llamadas es del JS, no del anfitrion. Asi se
/// atribuia al trampolin de tareas de la ventana el JS de AliExpress (unos 3 s).
#[test]
fn perfil_de_llamadas_nativas_desde_el_anfitrion() {
    let mut rt = runtime();
    rt.set_js_profiling(true);
    rt.register_function("tarea", 1, |rt, call| rt.call_function(call.arg(0), Value::UNDEFINED, &[]).map_err(Value::from));
    let job = rt
        .eval(
            "function ordenar() { const a = []; for (let i = 0; i < 3e5; i++) a.push((i * 7919) % 100003); a.sort((x, y) => x - y); return a[0] }\nordenar",
            "nativas.js",
        )
        .unwrap();
    let t = rt.eval("tarea", "nativas.js").unwrap();
    rt.call_function(t, Value::UNDEFINED, &[job]).unwrap();
    let r = rt.js_profile_report(20);
    let ms = |name: &str| -> f64 { r.lines().find(|l| l.split('\t').nth(3) == Some(name)).and_then(|l| l.split('\t').next()?.parse().ok()).unwrap_or(0.0) };
    assert!(ms("tarea") < ms("ordenar") + ms("<anonima>"), "{r}");
}

/// Compilar cada fuente tiene su entrada: un script grande no carga su coste a quien lo evalua.
#[test]
fn perfil_cuenta_lo_que_cuesta_compilar() {
    let mut rt = runtime();
    rt.set_js_profiling(true);
    let big = "function f(a) { return a + 1 }\n".repeat(20_000);
    rt.eval(&big, "grande.js").unwrap();
    let r = rt.js_profile_report(10);
    let linea = r.lines().find(|l| l.ends_with("\t(compilar)\tgrande.js")).unwrap_or_else(|| panic!("{r}"));
    let ms: f64 = linea.split('\t').next().unwrap().parse().unwrap();
    assert!(ms > 0.0, "{linea}");
}

/// Almacen oculto del anfitrion: no se ve desde JS, no atraviesa un Proxy y no se pone dos veces.
#[test]
fn almacen_oculto() {
    let mut rt = runtime();
    let k = rt.new_host_slot_key();
    let k = rt.root(k);
    let o = rt.eval("var o = {}; var p = new Proxy(o, {}); o", "a.js").unwrap();
    let store = rt.object();
    assert!(rt.set_host_slot(o, k.get(&rt), store));
    assert!(!rt.set_host_slot(o, k.get(&rt), Value::NULL));
    assert_eq!(rt.host_slot(o, k.get(&rt)), store);
    let p = rt.eval("p", "a.js").unwrap();
    assert!(rt.host_slot(p, k.get(&rt)).is_undefined());
    assert!(rt.host_slot(Value::from(1), k.get(&rt)).is_undefined());
    let other = rt.new_host_slot_key();
    assert!(rt.host_slot(o, other).is_undefined());
    assert_eq!(
        ev_in(
            &mut rt,
            "[Object.getOwnPropertySymbols(o).length, Reflect.ownKeys(o).length, JSON.stringify(o), Object.keys(Object.assign({}, o)).length].join()"
        ),
        "0,0,{},0"
    );
}

/// Perfil con funciones del anfitrion que vuelven a entrar en JS: el tiempo de Rust va a la
/// funcion del anfitrion y el del JS que llama, a ese JS.
#[test]
fn perfil_con_anfitrion_anidado() {
    let mut rt = runtime();
    rt.set_js_profiling(true);
    rt.register_function("lento", 1, |rt, call| {
        let t = std::time::Instant::now();
        while t.elapsed() < std::time::Duration::from_millis(30) {}
        rt.call_function(call.arg(0), Value::UNDEFINED, &[]).map_err(Value::from)
    });
    // Llamada desde Rust, sin JS debajo: como el trampolin de tareas de una ventana.
    let f = rt.eval("function devuelta() { let s = 0; for (let i = 0; i < 2e6; i++) s += i; return s }\nlento", "anid.js").unwrap();
    let d = rt.eval("devuelta", "anid.js").unwrap();
    rt.call_function(f, Value::UNDEFINED, &[d]).unwrap();
    let r = rt.js_profile_report(20);
    let ms = |name: &str| -> f64 {
        r.lines().find(|l| l.split('\t').nth(3) == Some(name)).and_then(|l| l.split('\t').next()?.parse().ok()).unwrap_or_else(|| panic!("{name}: {r}"))
    };
    assert!(ms("lento") >= 25.0, "{r}");
    assert!(ms("devuelta") > 0.0, "{r}");
    assert!(ms("lento") < 1000.0, "{r}");
}

/// El perfil no confunde una funcion liberada con otra nueva que reutilice su memoria.
#[test]
fn perfil_sin_confundir_funciones_liberadas() {
    let mut rt = runtime();
    rt.set_js_profiling(true);
    for i in 0..40 {
        rt.eval(&format!("(function f{i}() {{ let s = 0; for (let j = 0; j < 2e5; j++) s += j; return s }})()"), "f.js").unwrap();
        rt.collect_garbage();
    }
    let r = rt.js_profile_report(1000);
    for i in 0..40 {
        assert!(r.lines().any(|l| l.split('\t').nth(3) == Some(format!("f{i}").as_str())), "f{i}: {r}");
    }
}

/// Lo que un objeto del anfitrion declara fuera del heap cuenta en el heap: llena el limite (con
/// cifras que sumadas pasarian de u32) y se descuenta al recogerlo o al rebajarla.
#[test]
fn bytes_de_fuera_de_objetos_del_anfitrion() {
    let mut rt = Runtime::new(Limits { heap_bytes: 64 << 20, ..Limits::default() });
    let class = rt.register_class(ClassBuilder::new("Lienzo"));
    rt.register_function("lienzo", 1, move |rt, call| {
        let o = rt.new_host_object(class, 0);
        let n = call.arg(0).as_number().unwrap_or(0.0);
        rt.set_host_extra_bytes(o, n as u32);
        Ok(o)
    });
    let global = rt.global_object();
    rt.collect_garbage();
    let base = rt.memory_usage();

    // De 1 MiB en 1 MiB, el script se queda sin memoria hacia los 64 MiB del limite.
    assert_eq!(ev_in(&mut rt, "var ls; try { ls = []; for (let i = 0; i < 1000; i++) ls.push(lienzo(1 << 20)) } catch (e) { e.message }"), "Out of memory");
    let n: usize = ev_in(&mut rt, "ls.length").parse().unwrap();
    assert!((40..64).contains(&n), "{n} lienzos de 1 MiB");
    assert!(rt.memory_usage() >= base + (n << 20));
    // Soltados, la recoleccion los descuenta y el script vuelve a tener sitio.
    ev_in(&mut rt, "ls = undefined");
    rt.collect_garbage();
    assert!(rt.memory_usage() < base + (1 << 20), "{} sobre {base}", rt.memory_usage());
    assert_eq!(ev_in(&mut rt, "var ls2 = []; for (let i = 0; i < 20; i++) ls2.push(lienzo(1 << 20)); ls2.length"), "20");
    ev_in(&mut rt, "ls2 = undefined");
    rt.collect_garbage();

    // Cifras de 4 GiB - 1: varias ya no caben en un u32 y la cuenta no se desborda.
    let a = rt.new_host_object(class, 0);
    let b = rt.new_host_object(class, 0);
    rt.set_property(global, "a", a).unwrap();
    rt.set_property(global, "b", b).unwrap();
    rt.collect_garbage();
    let before = rt.memory_usage();
    assert!(!rt.set_host_extra_bytes(a, u32::MAX));
    assert!(!rt.set_host_extra_bytes(b, u32::MAX));
    assert_eq!(rt.memory_usage(), before + 2 * u32::MAX as usize);
    rt.collect_garbage();
    assert_eq!(rt.memory_usage(), before + 2 * u32::MAX as usize);
    // Rebajar la cifra la descuenta; un valor que no es del anfitrion no cambia nada.
    assert!(!rt.set_host_extra_bytes(a, 1 << 10));
    assert!(rt.set_host_extra_bytes(b, 1 << 20));
    assert_eq!(rt.memory_usage(), before + (1 << 10) + (1 << 20));
    let plain = rt.eval("({})", "t.js").unwrap();
    assert!(!rt.set_host_extra_bytes(plain, 1 << 20));
    assert!(!rt.set_host_extra_bytes(Value::from(1), 1 << 20));
    // La recoleccion completa cuenta lo mismo que se cargo; al soltarlos, se van.
    rt.collect_garbage();
    let after = rt.memory_usage();
    ev_in(&mut rt, "a = b = undefined");
    rt.collect_garbage();
    assert!(after - rt.memory_usage() >= (1 << 10) + (1 << 20));
    assert!(rt.memory_usage() < before);
}

#[test]
fn array_buffer_sin_copia() {
    let mut rt = Runtime::new(Limits { heap_bytes: 8 << 20, ..Limits::default() });
    let mut data = Vec::with_capacity(1 << 20);
    data.extend((0..1000u32).map(|i| i as u8));
    let ptr = data.as_ptr();
    let before = rt.memory_usage();
    let b = rt.array_buffer_from_vec(data).unwrap();
    // Se queda con el vector (sin copia) y cuenta su capacidad, como al recolectarlo.
    assert_eq!(rt.buffer_bytes(b).map(|s| s.as_ptr()), Some(ptr));
    assert!(rt.memory_usage() - before >= 1 << 20);
    let g = rt.global_object();
    rt.set_property(g, "buf", b).unwrap();
    assert_eq!(ev_in(&mut rt, "[buf.byteLength, new Uint8Array(buf)[999], buf instanceof ArrayBuffer]"), "1000,231,true");
    // Al transferirlo (separarlo) devuelve el mismo vector, y en JS queda vacio.
    let back = rt.detach_array_buffer(b).unwrap();
    assert_eq!((back.as_ptr(), back.len(), back[999]), (ptr, 1000, 231));
    assert_eq!(ev_in(&mut rt, "buf.byteLength"), "0");
    // Lo que no cabe en el heap da el mismo error que `array_buffer`.
    let e = rt.array_buffer_from_vec(vec![0; 16 << 20]).unwrap_err();
    let e2 = rt.array_buffer(&vec![0; 16 << 20]).unwrap_err();
    assert_eq!((e.name.as_str(), e.message.as_str()), ("RangeError", "Array buffer allocation failed"));
    assert_eq!((e.name, e.message), (e2.name, e2.message));
    // Tambien cuando la capacidad, no la longitud, es lo que no cabe.
    assert!(rt.array_buffer_from_vec(Vec::with_capacity(16 << 20)).is_err());
}

#[test]
fn reparto_del_heap() {
    let mut rt = Runtime::new(Limits { heap_bytes: 64 << 20, ..Limits::default() });
    let parts = |s: &rsm_js::HeapStats| {
        [s.small_plain, s.plain, s.arrays, s.functions, s.buffers, s.host, s.other, s.strings, s.shapes, s.code, s.cells, s.symbols, s.bigints]
            .iter()
            .map(|p| p.1)
            .sum::<usize>()
            + s.slot_vectors.1
            + s.pool
    };
    rt.collect_garbage();
    let a = rt.heap_stats();
    // Tras una completa, las partes suman lo que el heap cuenta.
    assert_eq!(parts(&a), a.total, "{a}");
    ev_in(
        &mut rt,
        "globalThis.keep = { small: [], big: [], arr: [], fns: [], bufs: [], s: [] };
         for (let i = 0; i < 1000; i++) {
           keep.small.push({ a: i, b: i });
           keep.big.push({ a: i, b: i, c: i, d: i, e: i });
           keep.arr.push([i, i, i]);
           keep.fns.push(() => i);
           keep.s.push('cadena-' + i);
         }
         for (let i = 0; i < 10; i++) keep.bufs.push(new ArrayBuffer(10000));
         keep.big.push(10n ** 50n, Symbol('x'));",
    );
    rt.collect_garbage();
    let b = rt.heap_stats();
    assert_eq!(parts(&b), b.total, "{b}");
    assert_eq!(b.total, rt.memory_usage());
    let d = |x: (usize, usize), y: (usize, usize)| x.0 - y.0;
    assert!((1000..1010).contains(&d(b.small_plain, a.small_plain)), "{b}");
    assert!((1000..1010).contains(&d(b.plain, a.plain)), "{b}");
    assert!((1006..1020).contains(&d(b.arrays, a.arrays)), "{b}");
    assert!((1000..1010).contains(&d(b.functions, a.functions)), "{b}");
    assert!((10..12).contains(&d(b.buffers, a.buffers)) && b.buffers.1 - a.buffers.1 >= 100_000, "{b}");
    assert!(d(b.strings, a.strings) >= 1000 && d(b.bigints, a.bigints) >= 1 && d(b.symbols, a.symbols) >= 1, "{b}");
    // Las ranuras: 5 en cada grande y un vector por objeto con alguna.
    assert!(b.slot_counts[5] - a.slot_counts[5] >= 1000 && b.slot_counts[2] - a.slot_counts[2] >= 1000, "{b}");
    assert!(b.small_vectors - a.small_vectors >= 1000 * 32, "{b}");
    assert!(b.slot_vectors.1 - a.slot_vectors.1 >= 1000 * (32 + 40), "{b}");
    // Lo que se suelta deja de contar.
    ev_in(&mut rt, "keep = null");
    rt.collect_garbage();
    let c = rt.heap_stats();
    assert_eq!(parts(&c), c.total, "{c}");
    assert!(c.small_plain.0 < a.small_plain.0 + 10 && c.arrays.0 < a.arrays.0 + 10 && c.buffers.1 < a.buffers.1 + 1000, "{c}");
    assert!(c.to_string().starts_with("heap JS: "));
}

/// Una funcion aplazada guarda poco mas que su cabecera, y al compilarse conserva sus hijas,
/// `try` y plantillas (tambien tras recolectar).
#[test]
fn funciones_aplazadas_ligeras() {
    let mut rt = Runtime::new(Limits { heap_bytes: 64 << 20, ..Limits::default() });
    let fill = "x".repeat(150);
    let n = 500;
    let mut src = String::new();
    for i in 0..n {
        src.push_str(&format!("function f{i}(a) {{ /*{fill}*/ const t = s => s; try {{ null.x }} catch {{ return [() => a + {i}, t`p{i}`] }} }}\n"));
    }
    rt.collect_garbage();
    let a = rt.heap_stats().code;
    ev_in(&mut rt, &src);
    rt.collect_garbage();
    let b = rt.heap_stats().code;
    assert_eq!(b.0 - a.0, n);
    // Sin el texto fuente ni su tabla de lineas.
    let each = (b.1 - a.1 - src.len() - 4 * n) / n;
    assert!(each < 160, "{each}");
    ev_in(&mut rt, "globalThis.r = [f7(1), f499(2)]");
    rt.collect_garbage();
    assert_eq!(ev_in(&mut rt, "const s = r.map(([g, t]) => g() + t[0] + t.raw[0]).join(); s + (f7(0)[1] === r[0][1])"), "8p7p7,501p499p499true");
    // La plantilla ya creada se conserva aunque nada mas la retenga.
    ev_in(&mut rt, "globalThis.w = new WeakSet([f8(0)[1]])");
    rt.collect_garbage();
    assert_eq!(ev_in(&mut rt, "w.has(f8(0)[1])"), "true");
}

/// Un tramo de una vista, sin copiar el resto: fuera de rango, separado y sumas que desbordarian.
#[test]
fn allow_shared_range_reads_only_what_it_is_asked() {
    let mut rt = runtime();
    rt.expose_shared_array_buffer();
    let view = |rt: &mut Runtime, src: &str| rt.eval(src, "v.js").unwrap();
    let range = |rt: &Runtime, v: Value, at: usize, len: usize| rt.allow_shared_range(v, at, len).map(|b| b.into_owned());
    let plain = view(&mut rt, "globalThis.a = new Uint8Array([0, 1, 2, 3, 4, 5, 6, 7]).subarray(2, 7); a");
    assert_eq!(range(&rt, plain, 1, 2), Some(vec![3, 4]));
    assert_eq!(range(&rt, plain, 3, 99), Some(vec![5, 6]));
    assert_eq!(range(&rt, plain, 5, 1), Some(vec![]));
    assert_eq!(range(&rt, plain, 99, 1), Some(vec![]));
    assert_eq!(range(&rt, plain, usize::MAX, usize::MAX), Some(vec![]));
    assert_eq!(range(&rt, plain, 1, usize::MAX), Some(vec![3, 4, 5, 6]));

    let gone = view(&mut rt, "globalThis.g = new ArrayBuffer(8); globalThis.gv = new Uint8Array(g); g");
    let gone_view = view(&mut rt, "gv");
    rt.detach_array_buffer(gone).unwrap();
    assert_eq!(range(&rt, gone, 0, 1), None);
    assert_eq!(range(&rt, gone_view, 0, 1), None);

    let shared = view(&mut rt, "globalThis.s = new Uint8Array(new SharedArrayBuffer(1 << 20), 8); s[100] = 9; s");
    let before = rsm_shmem::copied_bytes();
    assert_eq!(range(&rt, shared, 100, 32).map(|b| (b.len(), b[0])), Some((32, 9)));
    assert_eq!(rsm_shmem::copied_bytes() - before, 32);
    assert_eq!(range(&rt, shared, 1 << 30, 4), Some(vec![]));
}

/// Aplazar no se nota: `name`, `length`, `toString` y la pila son los mismos que al compilar al
/// cargar, tambien en funciones cortas.
#[test]
fn aplazar_no_se_nota() {
    let body = "function lanza(a, b = 2) { const o = null; return o.campo_que_no_existe + a + b }\n\
        var flecha = (x, ...r) => { return lanza(x) + r.length /* relleno para pasar del minimo */ };\n\
        var obj = { metodo(a) { return flecha(a, 1) + 'una cadena larga para que el metodo se aplace' },\n\
          get g() { return obj.metodo(this) + 'otra cadena larga para aplazar tambien el accesor' } };\n\
        async function asinc(x) { await x; return obj.g + 'cadena larga de relleno de la asincrona' }\n\
        function* gen(x) { yield x; return obj.g + 'cadena larga de relleno para el generador' }\n";
    let probe = "JSON.stringify([lanza, flecha, obj.metodo, asinc, gen].map(f => [f.name, f.length, String(f)]))\
        + (() => { try { obj.g } catch (e) { return e.stack } })()";
    let run = |src: &str| {
        let mut rt = Runtime::new(Limits::default());
        let before = rt.heap_stats().code.1;
        ev_in(&mut rt, src);
        rt.collect_garbage();
        let bytes = rt.heap_stats().code.1 - before - src.len();
        (ev_in(&mut rt, probe), bytes)
    };
    // Solo los fuentes grandes aplazan.
    let (eager, lazy) = (run(body), run(&format!("{body}//{}", "x".repeat(5000))));
    assert!(eager.0.contains("at lanza"), "{}", eager.0);
    assert_eq!(eager.0, lazy.0);
    assert!(lazy.1 < eager.1, "{} {}", lazy.1, eager.1);
}

/// Un fondo comun de memoria: el monton toma lo que usa, no pasa de lo que queda ni de su limite,
/// el script puede atender el error y todo se devuelve al soltar.
#[test]
fn monton_con_fondo_comun() {
    struct Pool(AtomicU64, u64);
    impl rsm_shmem::Budget for Pool {
        fn try_charge(&self, n: u64) -> bool {
            self.0.try_update(Ordering::SeqCst, Ordering::SeqCst, |u| Some(u + n).filter(|t| *t <= self.1)).is_ok()
        }
        fn release(&self, n: u64) {
            self.0.fetch_sub(n, Ordering::SeqCst);
        }
    }
    const MIB: u64 = 1 << 20;
    const FILL: &str = "var keep = []; try { for (;;) keep.push(new Uint8Array(1 << 20)); } catch (e) { e.name + ' ' + keep.length }";
    let filled = |rt: &mut Runtime| ev_in(rt, FILL).strip_prefix("RangeError ").and_then(|n| n.parse::<u64>().ok()).expect("RangeError");
    let with = |pool: &Arc<Pool>, heap: u64| {
        let mut rt = Runtime::new(Limits { heap_bytes: heap as usize, ..Limits::default() });
        assert!(rt.set_heap_pool(pool.clone()));
        rt
    };

    // Manda el fondo.
    let pool = Arc::new(Pool(AtomicU64::new(0), 16 * MIB));
    let mut rt = with(&pool, 64 * MIB);
    let used = || pool.0.load(Ordering::SeqCst);
    assert!(used() > 0 && used() <= 4 * MIB, "{}", used());
    let n = filled(&mut rt);
    assert!((8..16).contains(&n), "{n}");
    assert!(used() <= 16 * MIB, "{}", used());
    // Agotado el fondo, el script sigue pudiendo responder.
    assert_eq!(ev_in(&mut rt, "'quedan ' + [keep.length > 0, 2].join()"), "quedan true,2");
    // Lo soltado vuelve al fondo y se puede volver a usar.
    ev_in(&mut rt, "keep = null");
    rt.collect_garbage();
    assert!(used() <= 6 * MIB, "{}", used());
    assert_eq!(ev_in(&mut rt, "new Uint8Array(8 << 20).length"), (8 * MIB).to_string());
    // Otro monton solo tiene lo que queda.
    let mut other = with(&pool, 64 * MIB);
    ev_in(&mut rt, "var big = new Uint8Array(6 << 20)");
    let m = filled(&mut other);
    assert!(m < 8, "{m}");
    drop(other);
    drop(rt);
    assert_eq!(used(), 0);

    // Manda el limite propio.
    let pool = Arc::new(Pool(AtomicU64::new(0), 1 << 30));
    let mut rt = with(&pool, 8 * MIB);
    let n = filled(&mut rt);
    assert!(n < 8, "{n}");
    assert!(pool.0.load(Ordering::SeqCst) <= 10 * MIB);
    drop(rt);
    assert_eq!(pool.0.load(Ordering::SeqCst), 0);
}

/// Una cadena grande pedida al anfitrion con codigo en marcha: la basura se recoge antes de
/// fallar, y si aun asi no cabe es un `RangeError` y el script sigue.
#[test]
fn una_cadena_grande_desde_el_anfitrion_recoge_antes_de_fallar() {
    for stress in [false, true] {
        let mut rt = Runtime::new(Limits { heap_bytes: 32 << 20, ..Limits::default() });
        rt.set_gc_stress(stress);
        rt.register_function("grande", 1, |rt, call| {
            let mib = rt.value_to_number(call.arg(0)).map_err(Value::from)? as usize;
            rt.string(&"x".repeat(mib << 20)).map_err(Value::from)
        });
        // La primera sigue viva durante una recoleccion y despues se suelta: con la segunda no
        // caben las dos.
        let src = "(function () { globalThis.a = grande(12); })(); for (var i = 0; i < 20000; i++) ({});
            a = null; grande(12).length";
        assert_eq!(ev_in(&mut rt, src), (12 << 20).to_string(), "estres {stress}");
        // Lo que de verdad no cabe falla, y despues se puede seguir pidiendo.
        let src = "var e; try { grande(64) } catch (x) { e = x.name } e + ' ' + grande(2).length";
        assert_eq!(ev_in(&mut rt, src), format!("RangeError {}", 2 << 20), "estres {stress}");
    }
}
