//! Invalidacion de los caches de propiedades: cada caso calienta un acceso en un
//! bucle, cambia algo de lo que depende y comprueba que el acceso lo refleja.
//! Todo se ejecuta tambien con el recolector en modo de estres.
#![forbid(unsafe_code)]

mod common;
use common::{ev_in, runtime};
use rsm_js::{ClassBuilder, Value};

/// `calentar(f)` llama a `f` las veces suficientes para que tenga caches.
const PRE: &str = "function calentar(f, ...a) { let r; for (let i = 0; i < 200; i++) r = f(...a); return r }\n";

fn check(cases: &[(&str, &str)]) {
    let mut bad = Vec::new();
    for stress in [false, true] {
        for (src, want) in cases {
            let mut rt = runtime();
            rt.set_gc_stress(stress);
            let got = ev_in(&mut rt, &format!("{PRE}{src}"));
            if got != *want {
                bad.push(format!("  [estres: {stress}] {src}\n    esperado: {want}\n    obtenido: {got}"));
            }
        }
    }
    assert!(bad.is_empty(), "{} casos fallidos:\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn prototipos() {
    check(&[
        // Propiedad heredada que cambia de valor, se oculta y se borra.
        (
            "var p = { x: 1 }, o = Object.create(p), f = o => o.x; var a = calentar(f, o); p.x = 2; var b = f(o); o.x = 3; var c = f(o); delete o.x; delete p.x; [a, b, c, f(o)].join()",
            "1,2,3,",
        ),
        // Cambio de prototipo del receptor.
        (
            "var o = Object.create({ x: 1 }), f = o => o.x; var a = calentar(f, o); Object.setPrototypeOf(o, { x: 2 }); var b = f(o); o.__proto__ = null; [a, b, f(o)].join()",
            "1,2,",
        ),
        // Cambio de prototipo en mitad de la cadena.
        (
            "var a = { x: 1 }, b = Object.create(a), o = Object.create(b), f = o => o.x; var r = calentar(f, o); Object.setPrototypeOf(b, { x: 5 }); [r, f(o)].join()",
            "1,5",
        ),
        // Una propiedad ausente aparece en el prototipo y luego en Object.prototype.
        (
            "var p = {}, o = Object.create(p), f = o => o.zz; var a = calentar(f, o); Object.prototype.zz = 1; var b = f(o); p.zz = 2; var c = f(o); delete Object.prototype.zz; [a, b, c].join()",
            ",1,2",
        ),
        // Metodos: sustitucion en la clase y en la instancia.
        (
            "class A { m() { return 1 } } var o = new A, f = o => o.m(); var a = calentar(f, o); A.prototype.m = () => 2; var b = f(o); o.m = () => 3; [a, b, f(o)].join()",
            "1,2,3",
        ),
        // Metodo heredado de una clase base que la derivada pasa a redefinir.
        (
            "class A { m() { return 1 } } class B extends A {} var o = new B, f = o => o.m(); var a = calentar(f, o); B.prototype.m = function () { return 2 }; [a, f(o)].join()",
            "1,2",
        ),
        // Metodos de cadenas y de arrays sustituidos.
        ("var f = s => s.trim(); var a = calentar(f, ' x '); String.prototype.trim = () => 'T'; [a, f(' x ')].join()", "x,T"),
        ("var f = a => a.join(); var a = calentar(f, [1, 2]); Array.prototype.join = () => 'J'; a + '|' + f([1, 2])", "1,2|J"),
        // El mismo sitio con dos formas que comparten prototipo y luego divergen.
        (
            "var p = { v: 1 }, a = Object.create(p), b = Object.create(p); b.k = 0; var f = o => o.v; calentar(f, a); calentar(f, b); a.v = 7; [f(a), f(b)].join()",
            "7,1",
        ),
    ]);
}

#[test]
fn propiedades_propias() {
    check(&[
        // delete pasa el objeto a diccionario.
        (
            "var o = { a: 1, b: 2 }, f = o => o.a + '/' + o.b; var r = calentar(f, o); delete o.a; var s = f(o); o.a = 9; [r, s, f(o)].join()",
            "1/2,undefined/2,9/2",
        ),
        // defineProperty: de dato a accesor y vuelta.
        (
            "var o = { a: 1 }, f = o => o.a; var r = calentar(f, o); Object.defineProperty(o, 'a', { get() { return 5 }, configurable: true }); var s = f(o); Object.defineProperty(o, 'a', { value: 6 }); [r, s, f(o)].join()",
            "1,5,6",
        ),
        // Escritura sobre una propiedad que deja de ser escribible.
        (
            "var o = { a: 1 }, g = (o, v) => { 'use strict'; o.a = v }; calentar(g, o, 2); Object.defineProperty(o, 'a', { writable: false }); var e = ''; try { g(o, 3) } catch (x) { e = x.name } [o.a, e].join()",
            "2,TypeError",
        ),
        ("var o = { a: 1 }, g = (o, v) => { o.a = v }; calentar(g, o, 2); Object.freeze(o); g(o, 3); o.a", "2"),
        // Escritura que crea la propiedad: aparece un setter en el prototipo.
        (
            "var log = 0, p = {}, g = v => { var o = Object.create(p); o.n = v; return o }; calentar(g, 1); Object.defineProperty(p, 'n', { set(v) { log += v }, configurable: true }); var o = g(4); [log, Object.keys(o).length].join()",
            "4,0",
        ),
        (
            "var g = v => { var o = {}; o.n = v; return o }; calentar(g, 1); Object.defineProperty(Object.prototype, 'n', { set(v) { this.m = v + 1 }, configurable: true }); var o = g(4); delete Object.prototype.n; [o.m, 'n' in o].join()",
            "5,false",
        ),
        // ... o una propiedad de solo lectura heredada.
        (
            "var p = {}, g = v => { var o = Object.create(p); o.n = v; return o.n }; var a = calentar(g, 1); Object.defineProperty(p, 'n', { value: 9, writable: false }); [a, g(4)].join()",
            "1,9",
        ),
        // Escritura sobre un objeto que deja de ser extensible.
        ("var g = (o, v) => { o.n = v; return o.n }; calentar(() => g({}, 1)); var o = Object.preventExtensions({}); String(g(o, 2))", "undefined"),
        // Literales: la misma forma inicial con claves que luego se definen distinto.
        (
            "var mk = v => ({ a: v, b: v + 1 }); calentar(mk, 1); Object.defineProperty(Object.prototype, 'a', { set() { throw 1 }, configurable: true }); var o = mk(5); delete Object.prototype.a; [o.a, o.b, Object.keys(o)].join()",
            "5,6,a,b",
        ),
        // Campos de clase tras cambiar el prototipo de la instancia en el constructor base.
        (
            "class A { constructor() { return Object.create({ get x() { return 'h' } }) } } class B extends A { x = 1 } calentar(() => new B); var o = new B; Object.getOwnPropertyDescriptor(o, 'x').value",
            "1",
        ),
        // length de arrays y de cadenas en el mismo sitio.
        (
            "var f = x => x.length; calentar(f, [1, 2]); calentar(f, 'abc'); calentar(f, { length: 7 }); var a = [1]; a.length = 5; [f(a), f('xy'), f({}), f({ length: 0 })].join()",
            "5,2,,0",
        ),
        // Array con una propiedad `length` de solo lectura.
        (
            "var a = [1], g = (a, v) => { 'use strict'; a[a.length] = v }; calentar(() => g([], 1)); Object.defineProperty(a, 'length', { writable: false }); var e = ''; try { g(a, 2) } catch (x) { e = x.name } [a.length, e].join()",
            "1,TypeError",
        ),
        // Escritura indexada al final: aparece un setter de indice en Array.prototype.
        (
            "var g = v => { var a = []; a[0] = v; return a }; calentar(g, 1); var log = 0; Object.defineProperty(Array.prototype, 0, { set(v) { log = v }, configurable: true }); var a = g(8); delete Array.prototype[0]; [log, a.length].join()",
            "8,0",
        ),
        (
            "var g = v => { var a = []; a[0] = v; return a }; calentar(g, 1); var a = []; Object.setPrototypeOf(a, { set 0(v) { this.z = v } }); a[0] = 3; var h = (a, v) => { a[0] = v }; var b = []; Object.setPrototypeOf(b, { set 0(v) { this.z = v } }); calentar(h, [], 1); h(b, 4); [a.z, b.z, b.length].join()",
            "3,4,0",
        ),
        // Typed arrays: fuera de rango, buffer separado y claves numericas canonicas.
        (
            "var t = new Uint8Array(2), f = (t, i) => t[i], g = (t, i, v) => { t[i] = v }; calentar(g, t, 0, 300); calentar(f, t, 0); g(t, 5, 1); [f(t, 0), f(t, 5), '5' in t, t['-0'], t['1.5']].join()",
            "44,,false,,",
        ),
        (
            "var t = new Float64Array(1), g = (t, v) => { t[0] = v }; calentar(g, t, 1.5); g(t, { valueOf() { return 7 } }); g(t, undefined); isNaN(t[0])",
            "true",
        ),
    ]);
}

#[test]
fn accesores_y_exoticos() {
    check(&[
        // Getter heredado que se sustituye; getter que cambia el objeto mientras se lee.
        (
            "class A { get v() { return 1 } } var o = new A, f = o => o.v; var a = calentar(f, o); Object.defineProperty(A.prototype, 'v', { get() { return 2 } }); var b = f(o); Object.defineProperty(A.prototype, 'v', { value: 3 }); [a, b, f(o)].join()",
            "1,2,3",
        ),
        ("var n = 0, o = { get v() { n++; delete this.w; return n }, w: 1 }, f = o => o.v + ':' + o.w; calentar(f, o); f(o)", "201:undefined"),
        // El getter recibe el receptor correcto, tambien con primitivos.
        (
            "Object.defineProperty(Number.prototype, 'yo', { get() { 'use strict'; return typeof this }, configurable: true }); var f = x => x.yo; calentar(f, 1); [f(2), f(new Number(2))].join()",
            "number,object",
        ),
        // Proxy en el receptor y en la cadena de prototipos, en un sitio ya caliente.
        (
            "var f = o => o.x; calentar(f, { x: 1 }); var p = new Proxy({ x: 1 }, { get: (t, k) => k == 'x' ? 42 : t[k] }); [f(p), f(Object.create(p)), f({ x: 2 })].join()",
            "42,42,2",
        ),
        (
            "var log = [], g = (o, v) => { o.x = v }; calentar(g, { x: 1 }, 2); var p = new Proxy({}, { set(t, k, v) { log.push(k + v); return true } }); g(p, 3); g(Object.create(p), 4); log.join()",
            "x3,x4",
        ),
        (
            "var f = o => o.x; var p = new Proxy({}, { get: () => 1 }); var o = Object.create(p); calentar(f, o); var q = { x: 5 }; Object.setPrototypeOf(o, q); f(o)",
            "5",
        ),
        // Proxy revocado.
        ("var r = Proxy.revocable({ x: 1 }, {}), f = o => o.x; calentar(f, r.proxy); r.revoke(); try { f(r.proxy) } catch (e) { e.name }", "TypeError"),
        // Objeto `arguments` mapeado.
        ("function f(a) { arguments[0] = a + 1; return a } calentar(f, 1)", "2"),
        // Globales: var, let que oculta una propiedad, borrado y redefinicion.
        (
            "globalThis.g = 1; function f() { return g } var a = calentar(f); g = 2; var b = f(); globalThis.g = 3; var c = f(); Object.defineProperty(globalThis, 'g', { get: () => 4 }); [a, b, c, f()].join()",
            "1,2,3,4",
        ),
        ("globalThis.h = 1; function f() { return h } var a = calentar(f); delete globalThis.h; try { f() } catch (e) { a + e.name }", "1ReferenceError"),
        ("function f() { return typeof noexiste } var a = calentar(f); globalThis.noexiste = 1; [a, f()].join()", "undefined,number"),
        (
            "let x = 1; function s(v) { x = v } calentar(s, 2); const y = 1; function t() { y = 2 } var e = ''; try { t() } catch (z) { e = z.name } [x, e].join()",
            "2,TypeError",
        ),
        // super y metodos privados no comparten cache con los accesos normales.
        (
            "class A { m() { return 'a' } } class B extends A { m() { return 'b' + super.m() } } var o = new B, f = o => o.m(); calentar(f, o); A.prototype.m = () => 'z'; f(o)",
            "bz",
        ),
        ("class A { #p = 1; static leer(o) { return o.#p } } calentar(A.leer, new A); try { A.leer({}) } catch (e) { e.name }", "TypeError"),
    ]);
}

#[test]
fn recoleccion_entre_accesos() {
    // Formas y objetos liberados cuyos identificadores se reutilizan.
    check(&[(
        "var f = o => o.v, r = []; for (var k = 0; k < 40; k++) { var p = { ['v' + (k % 3 ? '' : k)]: k }; var o = Object.create(p); o['q' + k] = 1; r.push(calentar(f, o)); p = o = null; for (var j = 0; j < 300; j++) ({ ['t' + j % 7]: [j] }) } r.filter(x => x !== undefined).length",
        "26",
    )]);
    let mut rt = runtime();
    let src = format!("{PRE}var f = o => o.v; function ronda(k) {{ var p = {{}}; p['w' + k] = 0; p.v = k; return calentar(f, Object.create(p)) }}");
    rt.eval(&src, "t.js").unwrap();
    for k in 0..30 {
        assert_eq!(ev_in(&mut rt, &format!("ronda({k})")), k.to_string());
        rt.collect_garbage();
    }
}

#[test]
fn objetos_del_anfitrion() {
    // Con los nombres por delante ([LegacyOverrideBuiltIns]) el getter manda sobre el
    // prototipo; sin ello, lo que el prototipo gane despues pasa a tapar al nombre.
    for (first, leidos) in [(false, "4,proto,proto,7,1"), (true, "4,4,proto,7,1")] {
        let mut rt = runtime();
        let class = ClassBuilder::new("Caja")
            .named_getter(|rt, data, name| Ok((name == "dato" && data % 2 == 0).then(|| Value::number(rt.memory_usage().min(1) as f64 * data as f64))))
            .getter("fijo", |_, _| Ok(Value::number(7.0)));
        let class = rt.register_class(if first { class.named_properties_first() } else { class });
        let global = rt.global_object();
        for (name, data) in [("par", 4), ("impar", 5)] {
            let o = rt.new_host_object(class, data);
            rt.set_property(global, name, o).unwrap();
        }
        rt.eval(PRE, "t.js").unwrap();
        // El interceptor decide en cada lectura: no puede quedar fijado por el cache.
        let src = "var f = o => o.dato, g = o => o.fijo; var a = calentar(f, par); Caja.prototype.dato = 'proto'; [a, f(par), f(impar), calentar(g, par), f({ dato: 1 })].join()";
        assert_eq!(ev_in(&mut rt, src), leidos);
        assert_eq!(ev_in(&mut rt, "delete Caja.prototype.dato; [f(par), f(impar)].join()"), "4,");
        assert_eq!(ev_in(&mut rt, "Object.defineProperty(Caja.prototype, 'fijo', { value: 8 }); g(par) + g(impar)"), "16");
    }
}

#[test]
fn compilacion_aplazada() {
    // Un fuente grande aplaza la compilacion de sus funciones; el resultado no cambia.
    let relleno = "function relleno_N(a, b) { var t = a + b; for (var i = 0; i < 3; i++) { t += i * 2 } if (t > 100) { return t - 1 } return { t, lista: [a, b, t], texto: `v${t}` } }\n";
    let mut src: String = (0..200).map(|i| relleno.replace("_N", &format!("_{i}"))).collect();
    src.push_str(
        "var cuenta = 0; let lexica = 10; const fija = 5;
         function externa(n) { let local = n * 2; function interna(m) { return function () { cuenta++; return local + m + lexica + fija } } var r = interna(1)(); local++; return r + interna(2)() }
         class Punto { #x; constructor(x) { this.#x = x } get doble() { return this.#x * 2 } static de(x) { return new Punto(x) } suma(o) { return Punto.de(this.#x + o.#x) } valores(...extra) { return [this.#x, ...extra, arguments.length].join('-') } }
         class Punto3 extends Punto { constructor(x) { super(x); this.z = 1 } suma(o) { return super.suma(o).doble + this.z } }
         var objeto = { base: 3, metodo(a, b = this.base) { return a + b }, get g() { return this.base + 1 }, flecha: (a) => { var interior = () => a * 2; return interior() + relleno_7(1, 2).t }, *gen(n) { for (var i = 0; i < n; i++) { yield i * this.base } }, async asinc(v) { var r = await v; return r + this.base } };
         function antes() { return despues() + 1 } function despues() { return typeof nunca_definida + typeof relleno_199 }
         function tdz() { try { return tardia } catch (e) { return e.name } } var t1 = tdz(); let tardia = 'lista';
         function recursiva(n) { return n <= 1 ? 1 : n * recursiva(n - 1) }
         var asincrono = ''; objeto.asinc(Promise.resolve(4)).then(v => { asincrono = 'a' + v });
         var salida = [externa(1), cuenta, new Punto3(2).suma(Punto.de(5)), new Punto(1).valores('a', 'b'), objeto.metodo(1), objeto.g, objeto.flecha(4), [...objeto.gen(3)].join(''), antes(), t1, tdz(), recursiva(5), relleno_3(60, 50), /^function externa\\(n\\) \\{ let local.*interna\\(2\\)\\(\\) \\}$/.test(externa.toString()), objeto.metodo.name + objeto.metodo.length].join()",
    );
    for stress in [false, true] {
        let mut rt = runtime();
        rt.set_gc_stress(stress);
        rt.eval(&src, "grande.js").unwrap();
        rt.run_microtasks().unwrap();
        assert_eq!(ev_in(&mut rt, "salida + ',' + asincrono"), "38,2,15,1-a-b-2,4,4,17,036,undefinedfunction1,ReferenceError,lista,120,115,true,metodo1,a7");
    }
    // Errores de sintaxis dentro de funciones que no llegan a ejecutarse, y posiciones.
    let pad = "var relleno = 0;\n".repeat(400);
    let mut rt = runtime();
    let e = rt.eval(&format!("{pad}function mala() {{ var a = 1; var b = 2; var c = 3; var d = 4; var e = 5; var f = 6; var g = 7; var h = 8; var i = 9; var j = 10; var k = 11; var l = 12; let a = 13; return a + b + c }}"), "e.js").unwrap_err();
    assert_eq!((e.name.as_str(), e.line), ("SyntaxError", 401));
    let e = rt.eval(&format!("{pad}function lanza() {{\n  var algo = 1; var mas = 2; var todavia = 3; var relleno_para_superar_el_umbral = 4; var otra_variable_larga = 5; var y_otra_mas = 6;\n  return algo.b.c\n}}\nlanza()"), "p.js").unwrap_err();
    // Columna del nombre leido, como V8 (comprobado en Chrome 159).
    assert_eq!((e.name.as_str(), e.line, e.column), ("TypeError", 403, 17));
    // `eval` directo y `with` ven las variables de las funciones contenedoras.
    let src = format!(
        "{pad}function con_eval(a) {{ var local = a + 1; var otra = 'relleno relleno relleno relleno relleno relleno relleno relleno relleno relleno relleno'; return (function () {{ return eval('local + otra.length') }})() }}\nfunction con_with(o) {{ var fuera = 2; var cadena_de_relleno = 'relleno relleno relleno relleno relleno relleno relleno relleno relleno'; with (o) {{ return (function () {{ return dentro + fuera }})() }} }}\n[con_eval(1), con_with({{ dentro: 5 }})].join()"
    );
    assert_eq!(ev_in(&mut rt, &src), "89,7");
}

#[test]
fn diccionarios() {
    // Objeto con mas de 96 propiedades (diccionario): lectura y escritura por cache tras
    // borrar una clave y reutilizar su hueco con otra.
    let grande = "var g = {}; for (var i = 0; i < 120; i++) g['p' + i] = i;";
    check(&[
        (
            &format!(
                "{grande} var f = o => o.p5 + ',' + o.p7; var a = calentar(f, g); delete g.p5; g.nueva = 'n'; var b = f(g); g.p5 = 'x'; [a, b, f(g), g.nueva].join('|')"
            ),
            "5,7|undefined,7|x,7|n",
        ),
        (
            &format!(
                "{grande} var w = (o, v) => {{ o.p3 = v }}; calentar(w, g, 1); delete g.p3; g.otra = 2; w(g, 3); [g.p3, g.otra, Object.keys(g).slice(-2).join()].join('|')"
            ),
            "3|2|otra,p3",
        ),
        (
            &format!(
                "{grande} var w = (o, v) => {{ 'use strict'; o.p9 = v }}; calentar(w, g, 1); Object.defineProperty(g, 'p9', {{ writable: false }}); var e = ''; try {{ w(g, 2) }} catch (x) {{ e = x.name }} [g.p9, e].join()"
            ),
            "1,TypeError",
        ),
        // Metodo del prototipo leido a traves de un diccionario que luego lo tapa.
        (
            &format!(
                "{grande} Object.setPrototypeOf(g, {{ m() {{ return 'proto' }} }}); var f = o => o.m(); var a = calentar(f, g); g.m = () => 'propio'; var b = f(g); delete g.m; [a, b, f(g)].join()"
            ),
            "proto,propio,proto",
        ),
        // Ausencia en un diccionario que despues gana la clave.
        (&format!("{grande} var f = o => o.zz; var a = calentar(f, g); g.zz = 1; [a, f(g)].join()"), ",1"),
        // Accesor definido sobre un diccionario ya cacheado.
        (
            &format!("{grande} var f = o => o.p1; var a = calentar(f, g); Object.defineProperty(g, 'p1', {{ get() {{ return 'get' }} }}); [a, f(g)].join()"),
            "1,get",
        ),
        // Dos diccionarios en el mismo sitio.
        (
            &format!(
                "{grande} var h = {{}}; for (var i = 0; i < 120; i++) h['p' + i] = -i; var f = o => o.p2; var a = calentar(f, g), b = calentar(f, h); delete h.p2; h.p2 = 'h'; [a, b, f(g), f(h)].join()"
            ),
            "2,-2,2,h",
        ),
    ]);
}

#[test]
fn sitios_con_muchas_formas() {
    check(&[
        // Mas formas que entradas propias: el cache comun no confunde formas ni prototipos.
        (
            "var ps = [], os = []; for (var i = 0; i < 12; i++) { var p = { v: 'p' + i }; ps.push(p); var o = Object.create(p); o['k' + i] = i; os.push(o) } var f = o => o.v; for (var r = 0; r < 50; r++) os.forEach(f); var a = os.map(f).join(''); ps[3].v = 'X'; delete ps[5].v; os[7].v = 'propio'; [a, os.map(f).join('')].join('|')",
            "p0p1p2p3p4p5p6p7p8p9p10p11|p0p1p2Xp4p6propiop8p9p10p11",
        ),
        // Getters del prototipo en un sitio megamorfico.
        (
            "class A { get v() { return this.n * 2 } } var os = []; for (var i = 0; i < 10; i++) { var o = new A; o['x' + i] = 0; o.n = i; os.push(o) } var f = o => o.v; for (var r = 0; r < 50; r++) os.forEach(f); var a = os.map(f).join(); Object.defineProperty(A.prototype, 'v', { get() { return -this.n } }); [a, os.map(f).join()].join('|')",
            "0,2,4,6,8,10,12,14,16,18|0,-1,-2,-3,-4,-5,-6,-7,-8,-9",
        ),
        // Escritura que tapa una propiedad heredada de datos, en un sitio con muchas formas;
        // despues la heredada pasa a ser de solo lectura o un accesor.
        (
            "class B { } B.prototype.v = 0; var cs = []; for (var i = 0; i < 10; i++) { var C = class extends B {}; C.prototype['m' + i] = i; cs.push(C) } var w = o => { o.v = 7; return o }; var os = []; for (var r = 0; r < 30; r++) cs.forEach(C => os.push(w(new C))); var a = os.every(o => o.hasOwnProperty('v') && o.v === 7); Object.defineProperty(B.prototype, 'v', { writable: false }); var o1 = w(new cs[3]), v1 = o1.v; var log = []; Object.defineProperty(B.prototype, 'v', { set(x) { log.push(x) }, configurable: true }); var o2 = w(new cs[4]); [a, o1.hasOwnProperty('v'), v1, o2.hasOwnProperty('v'), log.join()].join()",
            "true,false,0,false,7",
        ),
        // Escrituras de propiedades propias con muchas formas y paso a diccionario.
        (
            "var os = []; for (var i = 0; i < 12; i++) { var o = { v: 0 }; o['k' + i] = i; os.push(o) } var w = (o, x) => { o.v = x }; for (var r = 0; r < 30; r++) os.forEach(o => w(o, r)); delete os[2].v; Object.defineProperty(os[3], 'v', { writable: false }); os.forEach(o => w(o, 'z')); os.map(o => o.v).join()",
            "z,z,z,29,z,z,z,z,z,z,z,z",
        ),
        // Claves distintas que comparten grupo de version: cambiar una no altera la otra.
        (
            "var p = {}, o = Object.create(p); for (var i = 0; i < 3000; i++) p['c' + i] = i; var f = o => o.c10 + o.c1034 + o.c2058; var a = calentar(f, o); p.c1034 = 0; var b = f(o); delete p.c10; [a, b, f(o)].join()",
            "3102,2068,NaN",
        ),
    ]);
}

#[test]
fn operadores_en_el_camino_rapido() {
    check(&[
        // instanceof: Symbol.hasInstance propio, heredado y en Function.prototype.
        (
            "class A {} class B extends A {} var b = new B, f = (x, C) => x instanceof C; var r = [calentar(f, b, A), calentar(f, {}, A), calentar(f, 1, A)]; Object.defineProperty(B, Symbol.hasInstance, { value: () => 'si' }); r.push(f({}, B)); class C extends B {} r.push(f(null, C)); r.join()",
            "true,false,false,true,true",
        ),
        // La ausencia de `Symbol.hasInstance` en la cadena del constructor se recuerda y
        // caduca si aparece en un antecesor, si la cadena cambia o si esta en otro constructor
        // con la misma forma.
        (
            "class A {} class B extends A {} class C extends B {} var c = new C, f = (x, K) => x instanceof K; var r = [calentar(f, c, C)]; Object.defineProperty(A, Symbol.hasInstance, { value: () => false, configurable: true }); r.push(f(c, C)); delete A[Symbol.hasInstance]; r.push(f(c, C)); r.join()",
            "true,false,true",
        ),
        (
            "class A {} class B extends A {} var b = new B, f = x => x instanceof B; var r = [calentar(f, b)]; Object.setPrototypeOf(B, { [Symbol.hasInstance]: () => 0 }); r.push(f(b)); Object.setPrototypeOf(B, null); r.push(f(b)); r.join()",
            "true,false,true",
        ),
        (
            "function F() {} function G() {} var o = new F, f = K => o instanceof K; var r = [calentar(f, F), calentar(f, G)]; Object.defineProperty(G, Symbol.hasInstance, { value: () => true }); r.push(f(F), f(G)); r.join()",
            "true,false,true,true",
        ),
        (
            "function F() {} var o = new F, f = x => x instanceof F; var a = calentar(f, o); F.prototype = {}; var b = f(o); Object.setPrototypeOf(o, F.prototype); [a, b, f(o)].join()",
            "true,false,true",
        ),
        ("function F() {} var B = F.bind(null), f = x => x instanceof B; [calentar(f, new F), f({})].join()", "true,false"),
        (
            "function F() {} var p = new Proxy(new F, {}), f = x => x instanceof F; [calentar(f, p), f(new Proxy({}, { getPrototypeOf: () => F.prototype }))].join()",
            "true,true",
        ),
        ("var f = x => x instanceof 1; var e; try { calentar(f, {}) } catch (x) { e = x.name } e", "TypeError"),
        ("var F = () => 1, f = x => x instanceof F; var e; try { calentar(f, {}) } catch (x) { e = x.name } e", "TypeError"),
        // in con claves de cadena, numero y simbolo.
        (
            "var s = Symbol(), o = { a: 1, [s]: 2, 3: 0 }, f = (k, o) => k in o; [calentar(f, 'a', o), f('b', o), f(3, o), f(s, o), f('toString', o)].join()",
            "true,false,true,true,true",
        ),
        ("var f = (k, o) => k in o; var e; try { calentar(f, 'a', 1) } catch (x) { e = x.name } e", "TypeError"),
        // #x in o.
        (
            "class A { #x = 1; static tiene(o) { return #x in o } } var f = o => A.tiene(o); [calentar(f, new A), f({}), f(new Proxy(new A, {}))].join()",
            "true,false,false",
        ),
        ("class A { #x; static tiene(o) { return #x in o } } var e; try { calentar(A.tiene, 1) } catch (x) { e = x.name } e", "TypeError"),
        // with: variables del objeto, de fuera y Symbol.unscopables.
        (
            "var o = { a: 1 }, b = 2; function f(o) { with (o) { return a + b } } var r = [calentar(f, o)]; o.b = 10; r.push(f(o)); o[Symbol.unscopables] = { b: true }; r.push(f(o)); r.join()",
            "3,11,3",
        ),
        (
            "var b = 'fuera'; function f(o) { with (o) { return b } } [calentar(f, {}), f({ b: 'dentro' }), f(Object.create({ b: 'proto' }))].join()",
            "fuera,dentro,proto",
        ),
        // Accesores nativos leidos por cache: receptor valido y no valido.
        ("var m = new Map([[1, 2]]), f = o => o.size; [calentar(f, m), (m.set(3, 4), f(m))].join()", "1,2"),
        (
            "var f = o => o.size; var a = calentar(f, new Set([1])); var e; try { f(Object.create(Set.prototype)) } catch (x) { e = x.name } [a, e].join()",
            "1,TypeError",
        ),
        ("var f = o => o.__proto__ === Array.prototype; [calentar(f, []), f({}), f(Object.create(null))].join()", "true,false,false"),
        (
            "var f = o => o.byteLength; var a = calentar(f, new Uint8Array(3)); [a, f(new Float64Array(2)), f(new Uint8Array(new ArrayBuffer(8), 2))].join()",
            "3,16,6",
        ),
        // typeof de globales que aparecen y desaparecen.
        (
            "var f = () => typeof gx; var a = calentar(f); globalThis.gx = 1; var b = f(); delete globalThis.gx; [a, b, f()].join()",
            "undefined,number,undefined",
        ),
        // Iteracion y desestructuracion de arrays.
        (
            "var f = a => { var [x, y = 9, ...z] = a; return [x, y, z.length].join('') }; [calentar(f, [1, 2, 3, 4]), f([5]), f(new Set([7, 8]))].join()",
            "122,590,780",
        ),
        (
            "var it = { [Symbol.iterator]() { var n = 0; return { next: () => ({ done: n > 2, value: n++ }), return() { cerrado++; return {} } } } }, cerrado = 0; var f = () => { var [a] = it; return a }; [calentar(f), cerrado].join()",
            "0,200",
        ),
    ]);
}

/// Metodos de numeros y cadenas por el cache de primitivos: borrar el metodo cacheado, que
/// aparezca en `Object.prototype` y que otra propiedad ocupe su sitio no deja leer la vieja ranura.
#[test]
fn metodos_de_primitivos() {
    check(&[
        (
            "Number.prototype.m = function () { return 1 }; String.prototype.m = function () { return 2 }; var f = x => x.m(), h = x => x.m(); calentar(f, 5); calentar(h, 's'); \
             delete Number.prototype.m; delete String.prototype.m; Object.prototype.m = function () { 'use strict'; return typeof this === 'number' ? 3 : 4 }; \
             Number.prototype.z = function () { return 'Z' }; String.prototype.z = function () { return 'Z' }; f(5) + '/' + h('s') + '/' + calentar(f, 7) + '/' + calentar(h, 't')",
            "3/4/3/4",
        ),
        (
            "var g = x => x.toFixed(1); calentar(g, 2.25); delete Number.prototype.toFixed; Number.prototype.otra = 1; try { g(2.25) } catch (e) { e.name }",
            "TypeError",
        ),
    ]);
}

/// Un accesor del global (`document` en el navegador) cuya cache ya esta caliente: se llama al
/// getter sin volver a resolver el nombre, y ningun cambio de la propiedad puede quedarse sin ver.
#[test]
fn accesores_del_global() {
    const HOT: &str = "var n = 0; Object.defineProperty(globalThis, 'acc', { get() { return ++n; }, configurable: true });\
        function lee() { return acc; } calentar(lee);";
    let after = |change: &str| {
        format!("{HOT} {change}; var r = []; for (var i = 0; i < 3; i++) {{ try {{ r.push(String(lee())); }} catch (e) {{ r.push(e.name); }} }} r.join()")
    };
    check(&[
        (&after("0"), "201,202,203"),
        ("Object.defineProperty(globalThis, 'yo', { get() { 'use strict'; return this === globalThis; } }); calentar(() => yo)", "true"),
        (&after("Object.defineProperty(globalThis, 'acc', { get() { return 'otro'; } })"), "otro,otro,otro"),
        (&after("Object.defineProperty(globalThis, 'acc', { get: undefined })"), "undefined,undefined,undefined"),
        (&after("Object.defineProperty(globalThis, 'acc', { get() { throw new TypeError(); } })"), "TypeError,TypeError,TypeError"),
        (&after("Object.defineProperty(globalThis, 'acc', { value: 'dato', writable: true })"), "dato,dato,dato"),
        (&after("delete globalThis.acc"), "ReferenceError,ReferenceError,ReferenceError"),
        (&after("delete globalThis.acc; globalThis.otra = 1; Object.defineProperty(globalThis, 'acc', { get() { return 'nuevo'; } })"), "nuevo,nuevo,nuevo"),
    ]);
    // Una declaracion lexica de otro guion oculta la propiedad del global.
    let mut rt = runtime();
    assert_eq!(ev_in(&mut rt, &format!("{PRE}{HOT} lee()")), "201");
    assert_eq!(ev_in(&mut rt, "let acc = 'lexica'; lee()"), "lexica");
    assert_eq!(ev_in(&mut rt, "lee()"), "lexica");
}
