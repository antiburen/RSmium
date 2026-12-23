//! Los accesores de las clases del anfitrion no crean sus funciones hasta que se leen: lo que ve un
//! script es lo mismo que si existieran desde el registro.
#![forbid(unsafe_code)]

mod common;
use common::{ev_in, runtime};
use rsm_js::{ClassBuilder, ClassId, Runtime, Value};
use std::cell::Cell;
use std::rc::Rc;

/// Una clase `Caja` con un accesor completo (`valor`), otro de solo lectura (`fijo`), un metodo y un
/// nombre repetido entre metodo y accesor (`doble`); y una instancia en `caja`.
fn caja(rt: &mut Runtime) -> ClassId {
    let value = Rc::new(Cell::new(1.0));
    let (read, write) = (value.clone(), value.clone());
    let class = rt.register_class(
        ClassBuilder::new("Caja")
            .method("saluda", 0, |rt, _| rt.string("hola").map_err(Value::from))
            .method("doble", 0, |_, _| Ok(Value::from(0)))
            .accessor(
                "valor",
                move |_, _| Ok(Value::from(read.get())),
                move |_, call| {
                    write.set(call.arg(0).as_number().unwrap_or(0.0));
                    Ok(Value::UNDEFINED)
                },
            )
            .getter("fijo", |_, _| Ok(Value::from(7)))
            .getter("doble", |_, _| Ok(Value::from(2))),
    );
    let o = rt.new_host_object(class, 0);
    let g = rt.global_object();
    rt.set_property(g, "caja", o).unwrap();
    class
}

fn run(src: &str) -> String {
    let mut rt = runtime();
    caja(&mut rt);
    ev_in(&mut rt, src)
}

#[test]
fn the_descriptor_is_the_one_of_a_pair_created_at_registration() {
    assert_eq!(
        run("var P = Caja.prototype, d = Object.getOwnPropertyDescriptor(P, 'valor');\
             [d.enumerable, d.configurable, 'value' in d, d.get.name, d.get.length, d.set.name, d.set.length,\
              Object.getPrototypeOf(d.get) === Function.prototype, 'prototype' in d.get,\
              Object.getOwnPropertyDescriptor(P, 'valor').get === d.get, Object.getOwnPropertyDescriptor(P, 'valor').set === d.set].join()"),
        "true,true,false,get valor,0,set valor,1,true,false,true,true"
    );
    assert_eq!(run("var a = Object.getOwnPropertyDescriptor(Caja.prototype, 'fijo'); [a.get.name, a.set, 'set' in a].join()"), "get fijo,,true");
    // El orden de las propiedades no cambia, y enumerarlas no crea nada distinto.
    assert_eq!(
        run("[Object.getOwnPropertyNames(Caja.prototype).join(), Object.keys(Caja.prototype).join()].join(' | ')"),
        "constructor,saluda,doble,valor,fijo | saluda,doble,valor,fijo"
    );
    assert_eq!(run("var k = []; for (var x in caja) k.push(x); k.join()"), "saluda,doble,valor,fijo");
}

#[test]
fn reading_and_writing_go_through_the_functions_also_from_the_caches() {
    assert_eq!(run("var s = 0; for (var i = 0; i < 100; i++) { caja.valor = i; s += caja.valor + caja.fijo } s"), "5650");
    assert_eq!(run("caja.valor = 5; [caja.valor, caja.doble].join()"), "5,2");
    assert_eq!(run("caja.fijo = 9; caja.fijo"), "7");
    assert_eq!(run("(() => { 'use strict'; try { caja.fijo = 9 } catch (e) { return e.constructor.name } })()"), "TypeError");
    // La primera lectura desde un cache ya caliente por otra propiedad de la misma forma.
    assert_eq!(run("var f = o => o.fijo + o.valor; var s = 0; for (var i = 0; i < 50; i++) s += f(caja); s"), "400");
}

#[test]
fn redefining_deleting_and_freezing_see_the_pair() {
    // Redefinir un lado conserva el otro.
    assert_eq!(
        run("Object.defineProperty(Caja.prototype, 'valor', { get() { return 'mio' } });\
             var d = Object.getOwnPropertyDescriptor(Caja.prototype, 'valor'); [caja.valor, d.set.name, d.enumerable, d.configurable].join()"),
        "mio,set valor,true,true"
    );
    assert_eq!(
        run("Object.defineProperty(Caja.prototype, 'valor', { enumerable: false });\
             [Object.keys(Caja.prototype).join(), caja.valor].join('|')"),
        "saluda,doble,fijo|1"
    );
    assert_eq!(run("[delete Caja.prototype.valor, caja.valor, 'valor' in caja].join()"), "true,,false");
    assert_eq!(
        run("Object.freeze(Caja.prototype); var d = Object.getOwnPropertyDescriptor(Caja.prototype, 'valor');\
             [Object.isFrozen(Caja.prototype), d.configurable, d.get.call(caja), delete Caja.prototype.fijo].join()"),
        "true,false,1,false"
    );
    assert_eq!(
        run(
            "var all = Object.getOwnPropertyDescriptors(Caja.prototype); [all.valor.get.name, all.fijo.get.call(caja), Reflect.get(Caja.prototype, 'valor', caja)].join()"
        ),
        "get valor,7,1"
    );
    assert_eq!(
        run(
            "var p = new Proxy(Caja.prototype, {}); [Object.getOwnPropertyDescriptor(p, 'fijo').get.name, Reflect.get(p, 'fijo', caja), Object.create(p).hasOwnProperty('fijo')].join()"
        ),
        "get fijo,7,false"
    );
}

/// Las funciones son del realm de la clase, las lea quien las lea primero.
#[test]
fn the_functions_belong_to_the_realm_of_the_class() {
    let mut rt = runtime();
    let main = rt.current_realm();
    let other = rt.create_realm().unwrap();
    let back = rt.enter_realm(other).unwrap();
    caja(&mut rt);
    rt.enter_realm(back).unwrap();
    assert_eq!(rt.current_realm(), main);
    let g = rt.realm_global(other).unwrap();
    let mg = rt.global_object();
    rt.set_property(mg, "otro", g).unwrap();
    assert_eq!(
        ev_in(
            &mut rt,
            "var d = Object.getOwnPropertyDescriptor(otro.Caja.prototype, 'valor');\
             [Object.getPrototypeOf(d.get) === otro.Function.prototype, Object.getPrototypeOf(d.set) === Function.prototype, otro.caja.fijo,\
              Object.getPrototypeOf(Object.getOwnPropertyDescriptor(otro.Caja.prototype, 'fijo').get) === otro.Function.prototype].join()"
        ),
        "true,false,7,true"
    );
    assert_eq!(rt.current_realm(), main);
}

/// Las funciones recien creadas viven mientras viva su clase, aunque nadie mas las tenga.
#[test]
fn the_functions_survive_collections() {
    let mut rt = runtime();
    caja(&mut rt);
    // Los objetos de la clase ya son viejos cuando se crean sus funciones.
    rt.collect_garbage();
    rt.collect_garbage();
    ev_in(&mut rt, "var antes = caja.valor; Object.getOwnPropertyDescriptor(Caja.prototype, 'fijo').get.marca = 'sigue'; ''");
    ev_in(&mut rt, "for (var i = 0; i < 2e5; i++) ({ i, a: [i] }); ''");
    rt.collect_garbage();
    assert_eq!(
        ev_in(
            &mut rt,
            "[antes, caja.valor, Object.getOwnPropertyDescriptor(Caja.prototype, 'fijo').get.marca, Object.getOwnPropertyDescriptor(Caja.prototype, 'valor').get.call(caja)].join()"
        ),
        "1,1,sigue,1"
    );
}

/// Los metodos se crean igual, al leerlos: para el script son datos desde el registro.
fn pieza(rt: &mut Runtime) {
    let class = rt.register_class(
        ClassBuilder::new("Pieza")
            .method("uno", 2, |_, _| Ok(Value::from(1)))
            .method("dos", 0, |_, _| Ok(Value::from(2)))
            .static_method("tres", 1, |_, _| Ok(Value::from(3))),
    );
    let o = rt.new_host_object(class, 0);
    let g = rt.global_object();
    rt.set_property(g, "pieza", o).unwrap();
}

fn piece(src: &str) -> String {
    let mut rt = runtime();
    pieza(&mut rt);
    ev_in(&mut rt, src)
}

#[test]
fn a_method_is_a_data_property_from_the_start() {
    // Congelada, heredada, asignada y borrada antes de la primera lectura.
    assert_eq!(
        piece(
            "var P = Pieza.prototype; Object.freeze(P); var antes = [Object.keys(P).join(), 'uno' in P, Object.isFrozen(P)].join(); var d = Object.getOwnPropertyDescriptor(P, 'uno');\
             [antes, d.writable, d.enumerable, d.configurable, d.value.name, d.value.length, d.value === pieza.uno, Pieza.tres(), Pieza.tres.length, pieza.dos()].join()"
        ),
        "uno,dos,true,true,false,true,false,uno,2,true,3,1,2"
    );
    assert_eq!(piece("pieza.uno = () => 'mio'; [pieza.uno(), Pieza.prototype.uno.call(pieza), delete Pieza.prototype.dos, pieza.dos].join()"), "mio,1,true,");
    assert_eq!(piece("Pieza.prototype.uno = 7; [pieza.uno, Object.keys(Pieza.prototype).join()].join()"), "7,uno,dos");
    assert_eq!(
        piece("class H extends Pieza { constructor() {} }; var s = 0; for (var i = 0; i < 50; i++) s += pieza.uno() + pieza.dos(); [s, H.tres()].join()"),
        "150,3"
    );
    assert_eq!(
        piece("Object.defineProperty(Pieza.prototype, 'uno', { enumerable: false }); [Object.keys(Pieza.prototype).join(), pieza.uno()].join()"),
        "dos,1"
    );
}

#[test]
fn a_method_belongs_to_the_realm_of_its_class_and_survives_collections() {
    let mut rt = runtime();
    let other = rt.create_realm().unwrap();
    let back = rt.enter_realm(other).unwrap();
    pieza(&mut rt);
    rt.enter_realm(back).unwrap();
    rt.collect_garbage();
    let g = rt.realm_global(other).unwrap();
    let mg = rt.global_object();
    rt.set_property(mg, "otro", g).unwrap();
    assert_eq!(ev_in(&mut rt, "var f = otro.pieza.uno; f.marca = 'sigue'; Object.getPrototypeOf(f) === otro.Function.prototype"), "true");
    rt.collect_garbage();
    assert_eq!(ev_in(&mut rt, "[otro.pieza.uno.marca, otro.pieza.uno()].join()"), "sigue,1");
}

/// El nombre de una funcion pendiente sale de la clave de su propiedad, que sigue viva tras
/// borrar otras y recoger.
#[test]
fn names_survive_collections() {
    let mut rt = runtime();
    caja(&mut rt);
    ev_in(&mut rt, "delete Caja.prototype.fijo; var basura = []; for (let i = 0; i < 1000; i++) basura.push('x' + i); basura = null");
    rt.collect_garbage();
    let src = "var d = Object.getOwnPropertyDescriptor(Caja.prototype, 'valor'); [caja.saluda.name, d.get.name, d.set.name].join()";
    assert_eq!(ev_in(&mut rt, src), "saluda,get valor,set valor");
}
