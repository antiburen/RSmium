//! Semantica del lenguaje: expresiones, ambitos, funciones, clases, control de flujo.
#![forbid(unsafe_code)]

mod common;
use common::check;

#[test]
fn expresiones() {
    check(&[
        ("1 + 2 * 3", "7"),
        ("'a' + 1 + 2", "a12"),
        ("1 + 2 + 'a'", "3a"),
        ("7 % 3 + 2 ** 10", "1025"),
        ("-7 % 3", "-1"),
        ("5 / 2 | 0", "2"),
        ("1 << 31", "-2147483648"),
        ("-1 >>> 0", "4294967295"),
        ("0.1 + 0.2", "0.30000000000000004"),
        ("1 / 0", "Infinity"),
        ("typeof null + typeof undefined + typeof 1 + typeof 'a' + typeof {} + typeof (() => 1)", "objectundefinednumberstringobjectfunction"),
        ("null ?? 'x'", "x"),
        ("0 || 'y'", "y"),
        ("0 ?? 'y'", "0"),
        ("1 && 2", "2"),
        ("var a = 1; a += 2; a *= 3; a", "9"),
        ("var a = null; a ??= 5; a ||= 6; a &&= 7; a", "7"),
        ("var i = 1; i++ + ++i", "4"),
        ("1 < 2 == true", "true"),
        ("'2' > '12'", "true"),
        ("2 > '12'", "false"),
        ("null == undefined", "true"),
        ("null === undefined", "false"),
        ("NaN == NaN", "false"),
        ("'1' == 1", "true"),
        ("[1,2] + ''", "1,2"),
        ("({}) + ''", "[object Object]"),
        ("void 0", "undefined"),
        ("(1, 2, 3)", "3"),
        ("true ? 'a' : 'b'", "a"),
        ("var o = {a: {b: 1}}; o?.a?.b + '' + o?.x?.y", "1undefined"),
        ("var o = null; o?.[1]", "undefined"),
        ("var f; f?.()", "undefined"),
        ("`a${1 + 1}b${'c'}`", "a2bc"),
        ("var t = (s, ...v) => s.raw.join('|') + v.join(','); t`x${1}y\\n${2}`", "x|y\\n|1,2"),
        ("10n ** 20n + ''", "100000000000000000000"),
        ("typeof 1n", "bigint"),
        ("5n / 2n + ''", "2"),
        ("delete ({a: 1}).a", "true"),
        ("'b' in {b: 1}", "true"),
        ("[] instanceof Array", "true"),
    ]);
}

/// Caminos rapidos de numeros: resto entero (signo del dividendo, -0, limites de 2^53),
/// `toString` de enteros en otra base y digitos minimos de un double sin reservas.
#[test]
fn numeros_por_el_camino_rapido() {
    check(&[
        ("Object.is(-6 % 3, -0) && Object.is(-0 % 5, -0) && Object.is(6 % -3, 0)", "true"),
        ("[-7 % 2, 7 % -2, 5.5 % 2, 9007199254740992 % 3, -9007199254740992 % 7]", "-1,1,1.5,2,-4"),
        // Resto con divisor constante sobre variables (el camino rapido de enteros y sus bordes).
        (
            "function m(x) { return [x % 3, x % -3, x % 1, x % 0].map(r => Object.is(r, -0) ? '-0' : String(r)).join(' ') } [0, -0, 7, -7, 2 ** 31 - 1, 2 ** 31, 7.5, NaN, Infinity].map(m).join('|')",
            "0 0 0 NaN|-0 -0 -0 NaN|1 1 0 NaN|-1 -1 -0 NaN|1 1 0 NaN|2 2 0 NaN|1.5 1.5 0.5 NaN|NaN NaN NaN NaN|NaN NaN NaN NaN",
        ),
        ("[5 % 0, Infinity % 2, 2 % Infinity, -2 % -Infinity, 1e300 % 7]", "NaN,NaN,2,-2,1"),
        ("let s = 0; for (let i = -50; i < 50; i++) s += i % 7 + (i * 3) % -4; s", "-3"),
        ("[(255).toString(16), (-255).toString(2), (35).toString(36), (-0).toString(2), (0.5).toString(2)]", "ff,-11111111,z,0,0.1"),
        ("[(9007199254740991).toString(36), (-9007199254740991).toString(2).length, (2 ** 60).toString(16)]", "2gosa7pa2gv,54,1000000000000000"),
        (
            "[1 / 3, 1e21, 123e-20, -1.5e-7, 5e-324, 1.7976931348623157e308, -0.000001].join()",
            "0.3333333333333333,1e+21,1.23e-18,-1.5e-7,5e-324,1.7976931348623157e+308,-0.000001",
        ),
        ("(1 / 3).toExponential() + ' ' + JSON.stringify([0.1, -2.5e30, 1e-7])", "3.333333333333333e-1 [0.1,-2.5e+30,1e-7]"),
    ]);
}

/// Objetos nuevos por el cache (escritura que anade, campo de clase) tras muchas recolecciones
/// menores, y `prototype` del constructor por el camino rapido y el general.
#[test]
fn objetos_nuevos_por_el_cache() {
    check(&[
        ("let s = 0; for (let i = 0; i < 200000; i++) { const o = {}; o.a = i; o.b = i + 1; s += o.b - o.a } s", "200000"),
        ("class C { x = 1; y = 2 } let s = 0; for (let i = 0; i < 100000; i++) { const c = new C(); c.z = i; s += c.x + c.y + (c.z === i) } s", "400000"),
        ("function F() {} F.prototype = 5; Object.getPrototypeOf(new F()) === Object.prototype", "true"),
        ("function G() { this.w = 2 } G.prototype = { z: 1 }; const g = new G(); g.z + g.w", "3"),
        ("class A {} const B = A.bind(); Object.getPrototypeOf(new B()) === A.prototype", "true"),
    ]);
}

/// Un double justo en medio de dos candidatos igual de cortos se escribe con el par, como Chrome
/// (comprobado en Chrome 159: 1658206780088562.2 por String, JSON y toString); la biblioteca
/// estandar de Rust da ...562.3.
#[test]
fn empate_de_digitos_al_par_como_chrome() {
    check(&[(
        "const x = new Float64Array(new BigUint64Array([0x43179085685d83c9n]).buffer)[0]; [String(x), JSON.stringify([x]), x.toString(), '' + -x].join('|')",
        "1658206780088562.2|[1658206780088562.2]|1658206780088562.2|-1658206780088562.2",
    )]);
}

/// Texto de los numeros (escrito en la pila) en sus formas mas largas, por String, por la
/// concatenacion y por JSON.
#[test]
fn texto_de_numeros_en_sus_formas_largas() {
    let nums = "[0.1 + 0.2, -1.2345678901234567e-308, -0.0000012345678901234567, 1.2345678901234568e20, -1e21, 5e-324, -0, 2 ** 53, -(2 ** 60), 1 / 3, -Infinity, NaN, 1e-7, 123.456]";
    let want = "0.30000000000000004|-1.2345678901234567e-308|-0.0000012345678901234567|123456789012345680000|-1e+21|5e-324|0|9007199254740992|-1152921504606847000|0.3333333333333333|-Infinity|NaN|1e-7|123.456";
    check(&[
        (&format!("{nums}.map(String).join('|')"), want),
        (&format!("{nums}.map(x => '' + x).join('|')"), want),
        (
            &format!("JSON.stringify({nums})"),
            "[0.30000000000000004,-1.2345678901234567e-308,-0.0000012345678901234567,123456789012345680000,-1e+21,5e-324,0,9007199254740992,-1152921504606847000,0.3333333333333333,null,null,1e-7,123.456]",
        ),
    ]);
}

/// Callbacks llamados desde codigo nativo por el camino preparado (map, filter, reduce, find,
/// sort, typed arrays, Array.from): funciones que no lo admiten, excepciones, recursion sin
/// fin, una funcion de compilacion aplazada, y todo tambien con el recolector en estres.
/// Las funciones sin capturas comparten sus datos internos: cada closure sigue siendo un objeto
/// propio, y un `home` (metodos con `super`) o una clase no se comparten.
#[test]
fn closures_sin_capturas_independientes() {
    let src = "var out = [];
        function mk() { return x => x + 1; }
        const f1 = mk(), f2 = mk();
        f1.extra = 5;
        out.push([f1 === f2, f2.extra, f1(1), f2(2), f1.name, f2.length].join());
        function mkf() { return function (a, b) { return 7; }; }
        const g1 = mkf(), g2 = mkf();
        out.push([g1.prototype === g2.prototype, g1(), g2(), g1.length].join());
        function obj(p) { return { __proto__: p, m() { return super.v; } }; }
        const os = [];
        for (let i = 0; i < 70; i++) os.push(obj({ v: i }));
        out.push(os.map(o => o.m()).join().length + ':' + os[3].m() + ':' + os[69].m());
        const a = obj({ v: 'a' }), b = obj({ v: 'b' });
        out.push(a.m() + b.m() + a.m());
        function cls(base) { return class extends base { m() { return super.m() + '!'; } }; }
        const C1 = cls(class { m() { return 1; } }), C2 = cls(class { m() { return 2; } });
        out.push(new C1().m() + new C2().m() + new C1().m());
        out.push(String(C1 === C2));
        const vs = [];
        for (let i = 0; i < 200; i++) { const h = mk(); h.i = i; vs.push(h); }
        out.push(vs.reduce((s, h) => s + h.i + h(0), 0));
        out.join('|')";
    for stress in [false, true] {
        let mut rt = common::runtime();
        rt.set_gc_stress(stress);
        assert_eq!(common::ev_in(&mut rt, src), "false,,2,3,,1|false,7,7,2|199:3:69|aba|1!2!1!|false|20100", "estres: {stress}");
    }
}

/// Recursion a traves de callbacks nativos (`map` que llama a JS que vuelve a llamar a `map`):
/// corta el limite de reentradas nativas con un RangeError, mucho antes que el de marcos JS. En
/// un hilo con pila amplia: sin ese limite, el de marcos lo pararia igual y el fallo se lee.
#[test]
fn recursion_por_callbacks_nativos() {
    let h = std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(|| {
            let mut rt = rsm_js::Runtime::new(rsm_js::Limits { native_depth: 40, call_depth: 3000, ..rsm_js::Limits::default() });
            common::ev_in(&mut rt, "var d = 0; function r(n) { d = n; return [n].map(x => r(x + 1)) } try { r(0) } catch (e) { e.name + ':' + d }")
        })
        .unwrap();
    let out = h.join().unwrap();
    let (name, depth) = out.split_once(':').unwrap();
    assert_eq!(name, "RangeError");
    let depth: u32 = depth.parse().unwrap();
    assert!((30..=40).contains(&depth), "profundidad {depth}: no la ha cortado el limite nativo");
}

/// Un bucle nativo que solo llama a callbacks cortos (sin llamadas ni bucles dentro) tambien
/// atiende una interrupcion.
#[test]
fn callbacks_nativos_atienden_la_interrupcion() {
    let mut rt = rsm_js::Runtime::new(rsm_js::Limits::default());
    rt.register_function("corta", 0, |rt, _| {
        rt.interrupt_handle().interrupt();
        Ok(rsm_js::Value::UNDEFINED)
    });
    let e = rt.eval("var n = 0; const a = new Array(200000).fill(1); a[10] = 0; a.forEach(x => { n++; if (x === 0) corta() })", "t.js").unwrap_err();
    assert_eq!(e.kind, rsm_js::ErrorKind::Interrupted);
    rt.interrupt_handle().clear();
    let n: f64 = common::ev_in(&mut rt, "n").parse().unwrap();
    assert!(n < 20_000.0, "{n} callbacks despues de pedir la interrupcion");
}

/// Los argumentos de cada callback se quitan de la pila al volver: muchas llamadas seguidas no
/// la agotan.
#[test]
fn callbacks_nativos_no_dejan_restos_en_la_pila() {
    let mut rt = rsm_js::Runtime::new(rsm_js::Limits { stack_values: 20_000, ..rsm_js::Limits::default() });
    assert_eq!(
        common::ev_in(
            &mut rt,
            "let s = 0; const a = new Array(50000).fill(2); a.forEach(x => { s += x }); a.map(x => x + 1).filter(x => x > 2).length + ':' + s"
        ),
        "50000:100000"
    );
}

/// `new` toma el `prototype` de cada constructor aunque se alternen constructores de formas
/// distintas, de la misma forma con otro prototipo, de diccionario o con `prototype` accesor.
/// Llamadas anidadas por todos los caminos (corriente, `new`, accesor, resto de argumentos,
/// excepcion capturada a media pila): cada marco vuelve con su propio codigo y sus variables.
#[test]
fn cada_marco_vuelve_a_su_codigo() {
    let src = "class P { constructor(n) { this.n = n; this.v = n > 0 ? hoja(n - 1) : 0 } get doble() { return medio(this.n) * 2 } }
        function hoja(n) { const a = 'h' + n; return n % 4 == 0 ? new P(n).v + a.length : n % 4 == 1 ? { get g() { return medio(n) } }.g : n % 4 == 2 ? resto(n, 1, 2) : salta(n) }
        function medio(n) { let m = n * 3; return n > 0 ? hoja(n - 1) + m : m }
        function resto(n, ...xs) { const r = xs.length; return hoja(n - 1) + r }
        function salta(n) { try { if (n > 2) throw n; return hoja(n - 1) } catch (e) { return hoja(e - 1) + 100 } }
        let out = []; for (let i = 0; i < 12; i++) out.push(hoja(i) + new P(i % 3).doble); out.join()";
    for stress in [false, true] {
        let mut rt = common::runtime();
        rt.set_gc_stress(stress);
        assert_eq!(common::ev_in(&mut rt, src), "2,15,29,107,119,146,126,236,250,255,267,379", "estres: {stress}");
    }
}

#[test]
fn new_usa_el_prototype_de_cada_constructor() {
    let src = "function F() {} F.prototype = { k: 'f' };
        function G() {} G.otra = 1; G.prototype = { k: 'g' };
        function H() {} H.prototype = { k: 'h' };
        function D() {} for (let i = 0; i < 50; i++) D['p' + i] = i; for (let i = 0; i < 50; i++) delete D['p' + i];
        D.prototype = { k: 'd1' };
        // Sin `length` ni `name`: su `prototype` va en otra ranura.
        function K() {} delete K.name; delete K.length; K.prototype = { k: 'k' };
        // Diccionario con objetos en otras ranuras ademas de la del `prototype`.
        function Q() {} delete Q.name; delete Q.length; Q.prototype = { k: 'q' }; Q.a = 1; Q.b = { k: 'mal' };
        const B = function () {}.bind(); class C { get k() { return 'c'; } }
        let out = '';
        for (let i = 0; i < 3; i++) {
            out += new F().k + new Q().k + new K().k + new G().k + new H().k + new D().k + new C().k + (new B() instanceof B ? '' : 'x');
            // El diccionario cambia sin cambiar de forma: su `prototype` se mueve de ranura.
            if (i == 1) { delete D.length; delete D.name; }
            D.prototype = { k: 'd' + (i + 2) };
            H.prototype = i == 1 ? 5 : { k: 'h' + i };
            out += Object.getPrototypeOf(new H()) === Object.prototype ? 'O' : '';
            out += '|';
        }
        out";
    for stress in [false, true] {
        let mut rt = common::runtime();
        rt.set_gc_stress(stress);
        assert_eq!(common::ev_in(&mut rt, src), "fqkghd1c|fqkgh0d2cO|fqkgundefinedd3c|", "estres: {stress}");
    }
}

#[test]
fn callbacks_desde_codigo_nativo() {
    let relleno =
        "function relleno_N(a, b) { var t = a + b; for (var i = 0; i < 3; i++) { t += i * 2 } if (t > 100) { return t - 1 } return { t, lista: [a, b, t] } }\n";
    let mut src: String = (0..200).map(|i| relleno.replace("_N", &format!("_{i}"))).collect();
    src.push_str("var out = []; out.push([1, 2, 3].map(x => x * 2).join() + ';' + [5, 1, 4].sort((a, b) => a - b).join() + ';' + [1, 2, 3, 4].filter(x => x & 1).join() + ';' + [1, 2, 3].reduce((p, x) => p + x, 10) + ';' + [1, 2, 3].findLastIndex(x => x < 3)); out.push(['1', '2', '3'].map(Number).join() + ';' + ['10', '10', '10'].map(parseInt).join() + ';' + [1, 2].map(function () { return arguments.length }).join() + ';' + [1, 2].map((...r) => r.length).join()); out.push([1].map(function () { return typeof this }, 5) + ';' + [1].map(function () { 'use strict'; return typeof this }, 5) + ';' + [1].map(Math.max.bind(null, 7))); try { [1, 2, 3].forEach(x => { if (x === 2) throw new Error('corte' + x) }) } catch (e) { out.push(e.message) } try { [1].map(class C {}) } catch (e) { out.push(e.name) } out.push([1, 2, 3].map(x => [x].map(y => [y, y].reduce((a, b) => a + b))).join()); var g = []; [3, 1, 2].sort((a, b) => { g.push(a + b); return a - b }); out.push(g.length > 0); var arr = [1, 2, 3, 4]; out.push(arr.map((x, i, a) => { if (i === 0) a.pop(); return x }).length + ':' + arr.length); out.push(new Int8Array([1, 2, 3]).map(x => x * 3).join() + ';' + new Int8Array([1, 2, 3]).filter(x => x > 1).join() + ';' + Array.from([1, 2], x => x + 1).join()); let k = 0; const objs = []; for (let i = 0; i < 2000; i++) objs.push({ v: i }); out.push(objs.map(o => ({ w: o.v * 2 })).filter(o => o.w % 4 === 0).reduce((s, o) => s + o.w, 0));");
    src.push_str("; [1, 2, 3].map(relleno_5).map(o => o.t).join() + '/' + [1, 2, 3].map(relleno_6).map(o => o.t).join() + '/' + out.join('|')");
    for stress in [false, true] {
        let mut rt = common::runtime();
        rt.set_gc_stress(stress);
        assert_eq!(
            common::ev_in(&mut rt, &src),
            "7,9,11/7,9,11/2,4,6;1,4,5;1,3;16;1|1,2,3;10,NaN,2;3,3;3,3|object;number;7|corte2|TypeError|2,4,6|true|4:3|3,6,9;2,3;2,3|1998000",
            "estres: {stress}"
        );
    }
}

/// Cadena mas numero por el camino rapido (sin ToPrimitive) y metodos de los numeros por el
/// cache de primitivos, que se invalida al cambiar `Number.prototype`.
#[test]
fn cadenas_con_numeros_y_metodos_de_numeros() {
    check(&[
        (
            "[1 + 'a', 'a' + 1.5, 'x' + -0, NaN + 's', 's' + 1e21, 's' + -1e-7, 0 + '' + 0, 'n' + 2 ** 53].join('|')",
            "1a|a1.5|x0|NaNs|s1e+21|s-1e-7|00|n9007199254740992",
        ),
        ("let s = ''; for (let i = 0; i < 2000; i++) s = 'k' + i; s", "k1999"),
        (
            "[true + 1, 1 + false, null + 2, 3 + undefined, true + true, null + null, undefined + null, 1 + { valueOf() { return 5 } }, 's' + true, true + 's'].join()",
            "2,1,2,NaN,2,0,NaN,6,strue,trues",
        ),
        ("let s = 0; for (let i = 0; i < 3000; i++) s += i % 3 > 0; s", "2000"),
        (
            "const P = Number.prototype; let r = new Set(); for (let i = 0; i < 3000; i++) { if (i === 1000) P.toString = function () { return 'P' }; if (i === 2000) delete P.toString; r.add(i % 2 ? (5).toString(2) : i.toString().length) } [...r].join()",
            "1,101,2,3,P,15,[object Number]",
        ),
        (
            "let r = new Set(); for (let i = 0; i < 3000; i++) { if (i === 1000) Number.prototype.toFixed = () => 'F'; if (i === 2000) Object.defineProperty(Number.prototype, 'toFixed', { get() { return () => 'G' } }); r.add((2).toFixed(1) + 'ab'.at(0)) } [...r].join()",
            "2.0a,Fa,Ga",
        ),
        (
            "String.prototype.big = function () { return 'S' }; Number.prototype.big = function () { return 'N' }; const xs = [1, 'a', 2.5, 'b']; let r = new Set(); for (let i = 0; i < 4000; i++) { const x = xs[i & 3]; r.add(x.big() + x.toString() + x.valueOf()) } [...r].join()",
            "N11,Saa,N2.52.5,Sbb",
        ),
    ]);
}

/// Cierres con cero, uno, dos y mas valores capturados (los pocos van dentro de la funcion)
/// que sobreviven a muchas recolecciones con lo capturado como unica referencia.
#[test]
fn cierres_con_pocos_y_muchos_capturados() {
    check(&[(
        "const fs = []; for (let i = 0; i < 3000; i++) { const o = { v: i }, s = 'k' + i, t = [i, i], u = { w: -i }; \
         if (i % 4 === 0) fs.push(() => 1); else if (i % 4 === 1) fs.push(() => o.v); else if (i % 4 === 2) fs.push(() => o.v + s.length); \
         else fs.push(() => o.v + s.length + t[1] + u.w); for (let j = 0; j < 30; j++) ({ a: j, b: [j] }) } \
         let sum = 0; for (const f of fs) sum += f(); let c = 0; const inc = () => ++c, get = () => c; for (let i = 0; i < 1000; i++) inc(); sum + ':' + get()",
        "3382696:1000",
    )]);
}

/// `new` por el marco sencillo y llamadas desde codigo nativo por el suyo: `new.target`, valor
/// devuelto, clases derivadas, y lo que necesita el marco completo (`arguments`, resto, clases
/// llamadas sin `new`).
#[test]
fn marcos_sencillos_de_new_y_de_callbacks() {
    check(&[
        ("function F(a, b) { this.s = a + b; this.t = new.target === F } const f = new F(1, 2); f.s + ':' + f.t", "3:true"),
        ("function G() { this.x = 1; return { y: 2 } } function H() { this.x = 1; return 5 } JSON.stringify([new G(), new H()])", "[{\"y\":2},{\"x\":1}]"),
        (
            "class A { constructor(v) { this.v = v } } class B extends A { constructor() { super(7); this.w = 1 } } const b = new B(); b.v + b.w + (b instanceof A)",
            "9",
        ),
        ("function K() { this.n = arguments.length } function L(...r) { this.n = r.length } new K(1, 2, 3).n + new L(4, 5).n", "5"),
        ("let n = 0; function M() { n++; if (n < 50) new M() } new M(); n", "50"),
        ("[3, 1, 2].sort(function () { return arguments[0] - arguments[1] }).join() + [1, 2].map((...r) => r.length).join()", "1,2,33,3"),
        ("try { [1].map(class C {}) } catch (e) { e instanceof TypeError }", "true"),
        (
            "const o = { k: 2, f(x) { return x * this.k } }; [1, 2, 3].map(o.f, o).join() + [1, 2].map(function (x) { return this === undefined }).join()",
            "2,4,6false,false",
        ),
        ("'use strict'; [1].map(function () { return this === undefined }).join()", "true"),
    ]);
}

#[test]
fn ambitos_y_closures() {
    check(&[
        ("var x = 1; { let x = 2; } x", "1"),
        ("let a = 1; { let a = 2; { let a = 3; } } a", "1"),
        ("function f() { return g(); function g() { return 5 } } f()", "5"),
        ("var fs = []; for (let i = 0; i < 3; i++) fs.push(() => i); fs.map(f => f()).join()", "0,1,2"),
        ("var fs = []; for (var i = 0; i < 3; i++) fs.push(() => i); fs.map(f => f()).join()", "3,3,3"),
        ("function c() { var n = 0; return () => ++n } var k = c(); k(); k(); k()", "3"),
        ("try { x; let x = 1 } catch (e) { e.name }", "ReferenceError"),
        ("try { undefinedVar } catch (e) { e.message }", "undefinedVar is not defined"),
        ("typeof undefinedVar", "undefined"),
        ("const c = 1; try { c = 2 } catch (e) { e.name }", "TypeError"),
        ("var r = (function () { return typeof inner; function inner() {} })(); r", "function"),
        ("var f = function fact(n) { return n < 2 ? 1 : n * fact(n - 1) }; f(5)", "120"),
        ("(function () { 'use strict'; return this })()", "undefined"),
        ("(function () { return this === globalThis })()", "true"),
        ("var o = { m() { return this.v }, v: 3 }; o.m()", "3"),
        ("var o = { v: 4, m() { return (() => this.v)() } }; o.m()", "4"),
        ("function f(a, b = a + 1, ...r) { return a + b + r.length } f(1) + f(1, 1, 1, 1)", "7"),
        ("function f() { return arguments.length + arguments[1] } f(1, 2, 3)", "5"),
        ("function f(a) { arguments[0] = 9; return a } f(1)", "9"),
        ("function f(a) { 'use strict'; arguments[0] = 9; return a } f(1)", "1"),
        ("var [a, , b = 3, ...c] = [1, 2, undefined, 4, 5]; a + b + c.join('')", "445"),
        ("var {p, q: {r = 2} = {}, ...s} = {p: 1, x: 3, y: 4}; p + r + Object.keys(s).join('')", "3xy"),
        ("var a = 1, b = 2; [a, b] = [b, a]; a + '' + b", "21"),
        ("globalThis.zz = 5; zz", "5"),
        ("var v = 1; globalThis.v", "1"),
        ("let l = 1; globalThis.l", "undefined"),
        ("eval('1 + 1')", "2"),
        ("var q = 1; (function () { var q = 2; return eval('q') })()", "2"),
        ("(function () { eval('var w = 3'); return w })()", "3"),
        ("var q = 1; (function () { var q = 2; return (0, eval)('q') })()", "1"),
        ("with ({a: 5}) { a }", "5"),
        ("new Function('a', 'b', 'return a * b')(3, 4)", "12"),
    ]);
}

#[test]
fn control_de_flujo() {
    check(&[
        ("var s = 0; for (var i = 0; i < 10; i++) { if (i % 2) continue; if (i > 6) break; s += i } s", "12"),
        ("var s = ''; for (var k in {a: 1, b: 2}) s += k; s", "ab"),
        ("var s = 0; for (var v of [1, 2, 3]) s += v; s", "6"),
        ("var s = ''; for (var c of 'héllo') s += c + '.'; s", "h.é.l.l.o."),
        ("var i = 0; while (i < 5) i++; do i++; while (i < 3); i", "6"),
        ("a: for (var i = 0; i < 3; i++) for (var j = 0; j < 3; j++) { if (j == 1) continue a; if (i == 2) break a } i + '' + j", "20"),
        ("switch (2) { case 1: 'a'; break; case 2: 'b'; case 3: 'c'; break; default: 'd' }", "c"),
        ("var r = ''; switch (9) { default: r += 'd'; case 1: r += '1' } r", "d1"),
        ("try { throw new Error('x') } catch (e) { e.message } finally { }", "x"),
        ("function f() { try { return 1 } finally { g = 2 } } var g; f() + g", "3"),
        ("function f() { try { throw 1 } catch (e) { return 'c' } finally { return 'f' } } f()", "f"),
        ("function f() { for (var i = 0; i < 3; i++) { try { continue } finally { n++ } } } var n = 0; f(); n", "3"),
        ("var log = ''; try { try { throw 1 } finally { log += 'a' } } catch (e) { log += 'b' + e } log", "ab1"),
        (
            "var it = { [Symbol.iterator]() { return { i: 0, next() { return { done: this.i > 2, value: this.i++ } }, return() { closed = true; return {} } } } }; var closed = false; for (var x of it) { if (x == 1) break } closed",
            "true",
        ),
        ("if (0) 1; else if (1) 2; else 3", "2"),
        ("1; if (false) 2", "undefined"),
        ("label: { break label; }", "undefined"),
        ("throw 5", "Uncaught 5"),
        ("null.x", "TypeError: Cannot read properties of null (reading 'x')"),
        // Como V8: la clave entre comillas simples, tambien un indice.
        ("var n = null; n[0]", "TypeError: Cannot read properties of null (reading '0')"),
        ("var u; u.y = 1", "TypeError: Cannot set properties of undefined (setting 'y')"),
        ("null[Symbol('s')]", "TypeError: Cannot read properties of null (reading 'Symbol(s)')"),
        ("null[Symbol()]", "TypeError: Cannot read properties of null (reading 'Symbol()')"),
        ("null[{}]", "TypeError: Cannot read properties of null (reading '[object Object]')"),
        ("undefined[true]", "TypeError: Cannot read properties of undefined (reading 'true')"),
        ("(void 0)()", "TypeError: (void 0) is not a function"),
        // Lo llamado se nombra con su texto, como en los demas navegadores.
        ("var o = { a: {} }; o.a.metodo(1)", "TypeError: o.a.metodo is not a function"),
        ("var l = [1]; l[0]()", "TypeError: l[0] is not a function"),
        ("var f = 3; f()", "TypeError: f is not a function"),
        ("[1].map(3)", "TypeError: 3 is not a function"),
    ]);
}

#[test]
fn clases() {
    check(&[
        ("class A { constructor(x) { this.x = x } get d() { return this.x * 2 } static s() { return 's' } } new A(2).d + A.s()", "4s"),
        ("class A { m() { return 'a' } } class B extends A { m() { return super.m() + 'b' } } new B().m()", "ab"),
        ("class A { constructor() { this.v = 1 } } class B extends A { constructor() { super(); this.w = 2 } } var b = new B(); b.v + b.w", "3"),
        (
            "class A { #p = 1; #m() { return this.#p } get v() { return this.#m() + 1 } static has(o) { return #p in o } } new A().v + '' + A.has(new A()) + A.has({})",
            "2truefalse",
        ),
        ("class A { static x = 1; static { A.y = A.x + 1 } y = 5 } A.y + new A().y", "7"),
        ("class A { static #c = 3; static get c() { return A.#c } } A.c", "3"),
        ("class A {} try { A() } catch (e) { e.name }", "TypeError"),
        ("class B extends Object { constructor() { try { this.x } catch (e) { globalThis.err = e.name } super() } } new B(); err", "ReferenceError"),
        ("class A { ['a' + 'b']() { return 1 } } new A().ab()", "1"),
        ("class A extends Array {} var a = new A(); a.push(1, 2); a.length + '' + (a instanceof A) + Array.isArray(a)", "2truetrue"),
        ("var C = class Named { who() { return Named.name } }; new C().who()", "Named"),
        ("class A { static name2 = 'x' } typeof A + A.name", "functionA"),
        ("class A { x = this.constructor.name } new A().x", "A"),
        ("class E extends Error { constructor(m) { super(m); this.name = 'E' } } var e = new E('boom'); e instanceof Error && e.message + e.name", "boomE"),
        ("var o = { __proto__: { hi() { return 'hi' } }, hi() { return super.hi() + '!' } }; o.hi()", "hi!"),
        ("class A { get x() { return 1 } set x(v) { this._x = v } } var a = new A(); a.x = 5; a.x + a._x", "6"),
        ("new.target", "SyntaxError: Unexpected identifier 'target'"),
        ("function F() { return new.target === F } new F() + '' + F()", "[object Object]false"),
        ("function F() { this.a = 1 } F.prototype.b = 2; var f = new F(); '' + f.a + f.b + (f.constructor === F)", "12true"),
    ]);
}

#[test]
fn generadores_y_async() {
    check(&[
        ("function* g() { yield 1; yield 2; return 3 } [...g()].join()", "1,2"),
        ("function* g() { var x = yield 1; yield x * 2 } var i = g(); i.next(); i.next(5).value", "10"),
        ("function* g() { try { yield 1 } finally { yield 9 } } var i = g(); i.next(); i.return(5).value", "9"),
        ("function* a() { yield 1; yield 2 } function* b() { yield 0; yield* a(); yield 3 } [...b()].join('')", "0123"),
        ("function* g() { try { yield 1 } catch (e) { yield 'c' + e } } var i = g(); i.next(); i.throw('x').value", "cx"),
        ("var r = ''; async function f() { r += 'a'; await null; r += 'c' } f(); r += 'b'; r", "ab"),
        ("var o = { *[Symbol.iterator]() { yield* [1, 2, 3] } }; Math.max(...o)", "3"),
        // El `await` o el `yield` del cuerpo de una funcion que esta en los parametros de una
        // flecha no es de esos parametros (Duolingo: `(e, t, r = async e => (await fetch(e)).json()) => ...`).
        ("var f = (a, r = (async e => await e)) => typeof r; f(1)", "function"),
        ("var f = (r = async function () { await 1 }, s = function* () { yield 1 }) => typeof s; f()", "function"),
        ("var f = async (r = async x => await x) => r; typeof f", "function"),
        ("function* g() { var f = (x = yield) => x }", "SyntaxError: Yield or await expression not allowed in formal parameter"),
    ]);
}

/// El texto de lo construido se da entero o no se da: nunca un principio de el.
#[test]
fn new_de_un_nombre_muy_largo() {
    let msg = |path: String| {
        let mut rt = common::runtime();
        common::ev_in(&mut rt, &format!("var o = {{}}; try {{ new o.{path}() }} catch (e) {{ e.message }}"))
    };
    for n in [200, 1022] {
        let name = "a".repeat(n);
        assert_eq!(msg(name.clone()), format!("o.{name} is not a constructor"));
    }
    for n in [1023, 1025, 100_000] {
        assert_eq!(msg("a".repeat(n)), "undefined is not a constructor", "{n}");
    }
}
