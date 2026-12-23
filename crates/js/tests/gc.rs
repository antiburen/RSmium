//! Recolector: estres en cada punto seguro, ciclos, debilidad, raices y limites.
#![forbid(unsafe_code)]

mod common;
use common::{ev_in, runtime};
use rsm_js::{ClassBuilder, Limits, Runtime, Value};
use std::cell::RefCell;
use std::rc::Rc;

fn stress(src: &str) -> String {
    let mut rt = runtime();
    rt.set_gc_stress(true);
    let r = ev_in(&mut rt, src);
    assert!(rt.gc_count() > 2, "no se ha estresado el GC: {}", rt.gc_count());
    r
}

#[test]
fn estres_por_areas() {
    let cases = [
        ("var o = {}; for (var i = 0; i < 50; i++) o['k' + i] = {v: [i, 'x' + i]}; var s = 0; for (var k in o) s += o[k].v[0]; s", "1225"),
        (
            "class A { #p = {a: 1}; get p() { return this.#p.a } static make() { return new A } } var r = 0; for (var i = 0; i < 20; i++) r += A.make().p; r",
            "20",
        ),
        ("function* g(n) { for (let i = 0; i < n; i++) yield {i} } var s = 0; for (const {i} of g(30)) s += i; s", "435"),
        (
            "var fs = []; for (let i = 0; i < 20; i++) { let o = {i}; fs.push(() => o.i) } fs.map(f => f()).join()",
            "0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19",
        ),
        ("var s = ''; for (var i = 0; i < 200; i++) s += 'abc' + i; s.length", "1090"),
        ("[5, 3, 8, 1, 9, 2, 7].map(x => ({x})).sort((a, b) => a.x - b.x).map(o => o.x).join('')", "1235789"),
        ("'a1b2c3'.replace(/\\d/g, m => ({v: m + m}).v)", "a11b22c33"),
        ("JSON.stringify(JSON.parse('{\"a\":[1,{\"b\":\"c\"}],\"d\":{\"e\":[]}}', (k, v) => v))", "{\"a\":[1,{\"b\":\"c\"}],\"d\":{\"e\":[]}}"),
        ("var m = new Map(); for (var i = 0; i < 60; i++) m.set('k' + i, {i}); var t = 0; for (var [k, v] of m) t += v.i; t", "1770"),
        ("var p = new Proxy({}, {get: (t, k) => ({k}).k + '!'}); var r = ''; for (var i = 0; i < 10; i++) r += p['a' + i]; r.length", "30"),
        ("var t = (s, ...v) => s.raw.concat(v).join(); var r; for (var i = 0; i < 5; i++) r = t`a${{toString: () => 'z' + i}}b`; r", "a,b,z4"),
        ("var r = 0; for (var i = 0; i < 15; i++) { try { throw {v: i} } catch ({v}) { r += v } finally { r += ({o: 1}).o } } r", "120"),
        ("Array.from(new Set([1, 2, 3].map(String)), x => x + x).join()", "11,22,33"),
        ("(2n ** 200n).toString().length + [1n, 2n, 3n].reduce((a, b) => a * 10n + b).toString()", "61123"),
        ("eval('var q = {a: [1, 2]}; q.a.map(x => eval(\"x * 2\")).join()')", "2,4"),
    ];
    for (src, want) in cases {
        assert_eq!(stress(src), want, "{src}");
    }
}

#[test]
fn estres_promesas() {
    let mut rt = runtime();
    rt.set_gc_stress(true);
    rt.eval(
        "var log = []; async function* ag() { for (let i = 0; i < 5; i++) { await {then(r) { r({i}) }}; yield {v: 'v' + i} } }
         (async () => { for await (const {v} of ag()) log.push(v); log.push((await Promise.all([1, 2].map(async x => ({x})))).map(o => o.x).join('+')) })()",
        "t.js",
    )
    .unwrap();
    rt.run_microtasks().unwrap();
    assert_eq!(ev_in(&mut rt, "log.join()"), "v0,v1,v2,v3,v4,1+2");
}

#[test]
fn ciclos_y_memoria_estable() {
    let mut rt = runtime();
    rt.eval("function ciclo() { var a = {}, b = {a}; a.b = b; a.f = () => b; return a }", "t.js").unwrap();
    rt.collect_garbage();
    let base = rt.memory_usage();
    rt.eval("for (var i = 0; i < 200000; i++) ciclo()", "t.js").unwrap();
    rt.collect_garbage();
    let after = rt.memory_usage();
    assert!(rt.gc_count() > 3);
    assert!(after < base + 64 * 1024, "fuga: {base} -> {after}");
}

#[test]
fn colecciones_debiles() {
    let mut rt = runtime();
    rt.eval("var w = new WeakMap(), viva = {}; w.set(viva, {v: 1}); var r; (function () { var k = {}; w.set(k, k); r = new WeakRef(k) })(); var c = {}; (function () { var k2 = {}; w.set(c, k2); w.set(k2, 'fin') })()", "t.js").unwrap();
    rt.collect_garbage();
    assert_eq!(ev_in(&mut rt, "typeof r.deref() + w.get(viva).v + w.get(w.get(c))"), "undefined1fin");
}

#[test]
fn raices_y_finalizadores() {
    let mut rt = Runtime::new(Limits::default());
    let dead: Rc<RefCell<Vec<u64>>> = Rc::default();
    let d = dead.clone();
    let c = rt.register_class(ClassBuilder::new("Nodo").finalizer(move |x| d.borrow_mut().push(x)));
    let a = rt.new_host_object(c, 1);
    let ra = rt.root(a);
    rt.new_host_object(c, 2);
    rt.collect_garbage();
    assert_eq!(*dead.borrow(), [2]);
    assert_eq!(rt.host_data(ra.get(&rt)).map(|x| x.1), Some(1));
    drop(ra);
    rt.collect_garbage();
    assert_eq!(*dead.borrow(), [2, 1]);
    rt.new_host_object(c, 3);
    // Muchas raices: los huecos se reutilizan y los valores no se mezclan.
    let rs: Vec<_> = (0..1000)
        .map(|i| {
            let s = rt.string(&format!("valor {i}")).unwrap();
            rt.root(s)
        })
        .collect();
    rt.collect_garbage();
    for (i, r) in rs.iter().enumerate() {
        let v = r.get(&rt);
        assert_eq!(rt.value_to_string(v).unwrap(), format!("valor {i}"));
    }
    drop(rt);
    assert_eq!(*dead.borrow(), [2, 1, 3]);
}

#[test]
fn valores_del_anfitrion_bajo_estres() {
    let mut rt = runtime();
    rt.set_gc_stress(true);
    rt.register_function("crea", 1, |rt, c| {
        let o = rt.object();
        let s = rt.string("texto largo que no cabe en la celda").unwrap();
        let r = rt.call_raw(c.arg(0), Value::UNDEFINED, &[])?;
        rt.set_property(o, "s", s).map_err(|e| e.value)?;
        rt.set_property(o, "r", r).map_err(|e| e.value)?;
        Ok(o)
    });
    assert_eq!(
        ev_in(
            &mut rt,
            "var r = ''; for (var i = 0; i < 20; i++) { var o = crea(() => { var x = []; for (var j = 0; j < 5; j++) x.push({j}); return x }); r += o.s.length + o.r.length } r"
        ),
        "40".repeat(20)
    );
}

/// Cada script agota la memoria antes de terminar. Sin presupuesto de tiempo: con la maquina
/// cargada, el tiempo se acabaria antes que la memoria. Solo un vigilante muy holgado corta si un
/// script se cuelga sin llegar al limite (eso ya es un fallo, no un caso lento).
#[test]
fn limite_de_memoria() {
    let mut rt = Runtime::new(Limits { heap_bytes: 8 << 20, ..Limits::default() });
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let guard = rt.interrupt_handle();
    let watchdog = std::thread::spawn(move || {
        if wait.recv_timeout(std::time::Duration::from_secs(600)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            guard.interrupt();
        }
    });
    for src in [
        "var a = []; for (;;) a.push({})",
        "var s = 'x'; for (;;) s += s + 'y'",
        "var a = []; for (;;) a.push('abc'.repeat(1000))",
        "var m = new Map(); for (var i = 0;; i++) m.set(i, i)",
        "new Uint8Array(1 << 30)",
        "new Array(1e9).fill(0)",
        "var o = {}; for (var i = 0;; i++) o['k' + i] = i",
        "Array.from({length: 1e9})",
        "'a'.padStart(2 ** 28)",
        "var f = []; for (;;) f.push(() => f)",
        "JSON.stringify(Array(1e8))",
        "var a = [1]; for (;;) a = a.concat(a)",
    ] {
        let e = rt.eval(src, "m.js").unwrap_err();
        assert_eq!(e.name, "RangeError", "{src}: {e}");
        // Tras soltar los datos el runtime sigue siendo util.
        if let Err(e) = rt.eval("a = s = m = o = f = undefined", "m.js") {
            panic!("{src}: {e}; {} bytes", rt.memory_usage());
        }
        rt.collect_garbage();
        assert!(rt.memory_usage() < 2 << 20, "{src}: {}", rt.memory_usage());
        let v = rt.eval("[1, 2, 3].map(x => x * 2).join()", "m.js").unwrap();
        assert_eq!(rt.value_to_string(v).unwrap(), "2,4,6");
    }
    drop(done);
    watchdog.join().unwrap();
}

/// El texto de `JSON.stringify` cuenta para el limite mientras se escribe: falla al llenarlo, no
/// tras escribir cientos de MB hasta el tope de longitud de las cadenas.
#[test]
fn json_stringify_cuenta_lo_escrito() {
    let mut rt = Runtime::new(Limits { heap_bytes: 8 << 20, ..Limits::default() });
    let e = rt.eval("JSON.stringify(Array(1e8))", "m.js").unwrap_err();
    assert_eq!((e.name.as_str(), e.message.as_str()), ("RangeError", "Out of memory"));
    let v = rt.eval("JSON.stringify(Array(1e5)).length", "m.js").unwrap();
    assert_eq!(rt.value_to_string(v).unwrap(), "500001");
}

/// Compactar a peticion no mueve nada vivo: ni objetos, ni cadenas, ni formas, ni codigo.
#[test]
fn compactar_conserva_lo_vivo() {
    let mut rt = Runtime::new(Limits::default());
    rt.eval(
        "var vivos = [], s = Symbol('x'), grande = {}; \
         for (let i = 0; i < 40; i++) grande['campo' + i] = i; \
         function perezosa(a) { return () => a + '\u{f1}\u{20ac}' } \
         (() => { for (let i = 0; i < 100000; i++) { const o = { i, t: 'texto' + i, [s]: i, f: () => i }; if (i % 997 == 0) vivos.push(o) } })()",
        "a.js",
    )
    .unwrap();
    let before = rt.memory_usage();
    for round in 0..3 {
        rt.collect_garbage();
        // Lo nuevo ocupa los huecos que quedaron.
        let src = format!(
            "(() => {{ for (let i = 0; i < 20000; i++) ({{ a: i, b: 'n' + i + '{round}' }}); \
              if (grande.campo39 !== 39 || 'campo40' in grande) return 'forma'; \
              if (perezosa('a')() !== 'a\\u00f1\\u20ac') return 'codigo'; \
              return vivos.length + ':' + vivos.every((o, k) => o.i === k * 997 && o.t === 'texto' + o.i && o[s] === o.i && o.f() === o.i) }})()"
        );
        let v = rt.eval(&src, "b.js").unwrap();
        assert_eq!(rt.value_to_string(v).unwrap(), "101:true");
    }
    rt.collect_garbage();
    assert!(rt.memory_usage() < before / 2, "{before} -> {}", rt.memory_usage());
}

/// El fuente se guarda por bloques: `toString` y la compilacion perezosa cruzan sus limites.
#[test]
fn fuente_por_bloques() {
    let mut rt = Runtime::new(Limits::default());
    for pad in [0, 4070, 4080, 4090, 4095, 8180] {
        let src = format!(
            "/*{}*/function f(a) {{ return a + 'ñandú €{}' }} var t = f.toString(); t.length + '|' + f('x').length + '|' + eval('(' + t + ')')('x').slice(0, 8)",
            "x".repeat(pad),
            "y".repeat(9000)
        );
        let v = rt.eval(&src, "c.js").unwrap();
        assert_eq!(rt.value_to_string(v).unwrap(), format!("{}|{}|xñandú €", 9000 + 38, 9000 + 8), "{pad}");
    }
}

#[test]
fn finalization_registry_limpia_tras_recoger() {
    // Lo usan aplicaciones de Angular (la portada de Ryanair no arrancaba sin el).
    let mut rt = runtime();
    rt.eval(
        "var log = [], viva = {}; var fr = new FinalizationRegistry(v => log.push(v));
         (function () { fr.register({}, 'uno'); fr.register({}, 'dos', viva); fr.register(viva, 'viva', viva); const t = {}; fr.register({}, 'tres', t); fr.unregister(t); })();",
        "t.js",
    )
    .unwrap();
    rt.collect_garbage();
    rt.run_microtasks().unwrap();
    assert_eq!(ev_in(&mut rt, "log.sort().join()"), "dos,uno");
    // El testigo sigue vivo: se puede retirar lo que queda; el objetivo vivo nunca se limpia.
    assert_eq!(ev_in(&mut rt, "fr.unregister(viva) + ',' + fr.unregister(viva)"), "true,false");
    rt.collect_garbage();
    rt.run_microtasks().unwrap();
    assert_eq!(ev_in(&mut rt, "log.length"), "2");
    assert_eq!(ev_in(&mut rt, "try { fr.register(viva, viva) } catch (e) { e.name }"), "TypeError");
}

/// Recolector generacional: objetos viejos que pasan a guardar valores nuevos por cada via de
/// escritura. En estres cada menor se comprueba con un marcado completo (un fallo de la
/// barrera de escritura hace que la verificacion pare la prueba).
#[test]
fn generaciones_y_barreras() {
    // `viejo` sobrevive a varias recolecciones antes de recibir valores nuevos.
    let pre = "var viejo = { a: null, arr: [], m: new Map(), s: new Set(), w: new WeakMap() }; for (var i = 0; i < 30; i++) ({ basura: [i] });\n";
    let cases = [
        // Propiedades: existente, nueva (transicion) y en diccionario.
        ("for (var i = 0; i < 30; i++) viejo.a = { i }; viejo.a.i", "29"),
        ("for (var i = 0; i < 30; i++) viejo['n' + i] = { i }; viejo.n7.i + viejo.n29.i", "36"),
        ("for (var i = 0; i < 120; i++) viejo['d' + i] = 0; delete viejo.d0; for (var i = 0; i < 20; i++) viejo['e' + i] = [i]; viejo.e19[0]", "19"),
        // Elementos: push, escritura y relleno.
        ("for (var i = 0; i < 40; i++) viejo.arr.push({ i }); viejo.arr[3] = { i: 'x' }; viejo.arr.map(o => o.i).join('').length", "70"),
        ("var a = new Array(10); for (var i = 0; i < 10; i++) { ({ g: i }); a[i] = 'v' + i } a.join('')", "v0v1v2v3v4v5v6v7v8v9"),
        // Celdas de clausuras.
        ("var get = (() => { var c = null; return { set: v => { c = v }, get: () => c } })(); for (var i = 0; i < 30; i++) get.set({ i }); get.get().i", "29"),
        // Colecciones.
        (
            "for (var i = 0; i < 30; i++) { viejo.m.set('k' + i, { i }); viejo.s.add({ i }) } var t = 0; viejo.m.forEach(v => t += v.i); viejo.s.forEach(v => t += v.i); t",
            "870",
        ),
        // Efemerones: clave vieja con valor nuevo; clave nueva viva.
        (
            "var k = viejo.arr; for (var i = 0; i < 30; i++) viejo.w.set(k, { i }); var ks = []; for (var i = 0; i < 10; i++) { var o = {}; ks.push(o); viejo.w.set(o, [i]) } viejo.w.get(k).i + ks.map(o => viejo.w.get(o)[0]).join('')",
            "290123456789",
        ),
        // Generadores suspendidos que guardan registros nuevos.
        ("function* g() { var x; while (true) x = yield x } var it = g(); it.next(); var r; for (var i = 0; i < 30; i++) r = it.next({ i }).value; r.i", "29"),
        // Metodos, campos y metodos privados de clases (sin objeto intermedio).
        (
            "var C; for (var i = 0; i < 5; i++) { C = class { #m() { return 'p' + i } f = [i]; m() { return super.toString !== undefined } q() { return this.#m() } } } var c = new C; [c.f[0], c.m(), c.q()].join()",
            "5,true,p5",
        ),
        // Objetos de plantillas cacheados en el codigo.
        ("var t = s => s; var a = []; for (var i = 0; i < 20; i++) { ({ g: i }); a.push(t`x${i}y`) } a[0] === a[19] && a[0].raw.join('-')", "x-y"),
        // Cadenas nuevas guardadas en objetos viejos (y ropes).
        ("for (var i = 0; i < 30; i++) viejo.str = viejo.str ? viejo.str + i : 's'; viejo.str.length", "50"),
        // WeakRef y FinalizationRegistry con objetivos nuevos.
        (
            "var keep = []; var refs = []; for (var i = 0; i < 20; i++) { var o = { i }; keep.push(o); refs.push(new WeakRef(o)) } refs.every((r, i) => r.deref() && r.deref().i === i)",
            "true",
        ),
    ];
    for (src, want) in cases {
        assert_eq!(stress(&format!("{pre}{src}")), want, "{src}");
    }
}

/// Fuera del estres: las menores liberan lo nuevo y el heap no crece con basura de vida corta.
#[test]
fn menores_liberan_lo_nuevo() {
    let mut rt = runtime();
    ev_in(&mut rt, "var vivo = []; for (var i = 0; i < 2000; i++) vivo.push({ i, s: 'v' + i })");
    rt.collect_garbage();
    let base = rt.memory_usage();
    let gcs = rt.gc_count();
    // En estres global (`RSM_JS_ESTRES`), menos vueltas: siguen siendo varias recolecciones.
    let n = if std::env::var_os("RSM_JS_ESTRES").is_some() { 20_000 } else { 300_000 };
    let r = ev_in(
        &mut rt,
        &format!("var t = 0; for (var i = 0; i < {n}; i++) {{ var o = {{ i, a: [i, i + 1], s: 'x' + i }}; t += o.a[1] - o.i }} t + vivo.length + vivo[1999].i"),
    );
    assert_eq!(r, (n + 3999).to_string());
    assert!(rt.gc_count() > gcs + 2, "no hubo recolecciones: {}", rt.gc_count() - gcs);
    assert!(rt.memory_usage() < base + (16 << 20), "el heap crecio: {} -> {}", base, rt.memory_usage());
    assert_eq!(ev_in(&mut rt, "vivo.map(o => o.i).reduce((a, b) => a + b) + vivo[5].s"), "1999000v5");
}

/// Un error de memoria no rebaja la cuenta del heap por debajo de lo que de verdad se usa.
#[test]
fn sin_memoria_conserva_la_cuenta() {
    let mut rt = Runtime::new(Limits { heap_bytes: 8 << 20, ..Limits::default() });
    let e = rt.eval("var a = []; for (;;) a.push({ x: [1, 2, 3] })", "m.js").unwrap_err();
    assert_eq!(e.name, "RangeError");
    let used = rt.memory_usage();
    rt.collect_garbage();
    // `a` sigue vivo: tras recolectar, la cuenta exacta no baja de la que habia al fallar.
    assert!(rt.memory_usage() + (1 << 20) >= used, "{} -> {}", used, rt.memory_usage());
    assert!(used > 8 << 20, "la cuenta quedo recortada al limite: {used}");
}

/// Los vectores de ranuras y elementos de lo liberado se guardan para reutilizarlos: los
/// objetos y arrays nuevos que los reciben empiezan vacios, y lo vivo (ciclos, cierres,
/// referencias debiles) no se toca. Muchos a la vez (mas que la reserva) y con estres.
#[test]
fn vectores_reutilizados_entre_recolecciones() {
    for (n, stress, want) in [(60000, false, "0:8572:257147142:51"), (6000, true, "0:858:2573571:5")] {
        let mut rt = runtime();
        rt.set_gc_stress(stress);
        let crear = format!(
            "var keep = [], weaks = [], reg = new FinalizationRegistry(() => {{}}); (function () {{ for (let i = 0; i < {n}; i++) {{ \
             const o = {{ a: i, b: [i, i + 1], c: {{ d: i }} }}; o.self = o; o.c.up = o; const f = () => o.a + o.b[1] - o.c.d - 1; \
             if (i % 1000 === 0) {{ weaks.push(new WeakRef(o)); reg.register(o, i) }} if (i % 7 === 0) keep.push(f) }} }})(); keep.length"
        );
        let mut want_n = want.split(':');
        assert_eq!(ev_in(&mut rt, &crear), want_n.nth(1).unwrap());
        rt.collect_garbage();
        let usar = format!(
            "var bad = 0; for (let i = 0; i < {n}; i++) {{ const o = {{ x: i }}, a = [i], e = []; if (Object.keys(o).length !== 1 || a.length !== 1 || a[0] !== i || e.length || 0 in e) bad++ }} \
             bad + ':' + keep.length + ':' + keep.reduce((s, f) => s + f(), 0) + ':' + weaks.filter(w => w.deref() === undefined).length"
        );
        assert_eq!(ev_in(&mut rt, &usar), want, "estres: {stress}");
    }
}

#[test]
fn enlaces_y_conjuntos_del_anfitrion() {
    let mut rt = runtime();
    let dead: Rc<RefCell<Vec<u64>>> = Rc::default();
    let d = dead.clone();
    let class = rt.register_class(ClassBuilder::new("Nodo").finalizer(move |x| d.borrow_mut().push(x)));
    let owner = rt.new_host_object(class, 1);
    let owner_root = rt.root(owner);
    let set = rt.new_host_set(owner);
    // El enlace del guardian es el conjunto; el de cada miembro, el guardian.
    assert!(rt.set_host_link(owner, set));
    assert_eq!(rt.host_link(owner), set);
    for data in 2..5 {
        let m = rt.new_host_object(class, data);
        assert!(rt.set_host_link(m, owner));
        assert!(rt.host_set_insert(set, m));
    }
    let plain = rt.object();
    assert!(!rt.set_host_link(plain, set), "solo objetos del anfitrion");
    assert!(!rt.host_set_insert(plain, owner), "no es un conjunto");
    assert_eq!(rt.host_link(plain), Value::UNDEFINED);
    // Un miembro nuevo en un conjunto ya viejo lo ve tambien una recoleccion menor.
    rt.collect_garbage();
    let young = rt.new_host_object(class, 5);
    rt.host_set_insert(set, young);
    rt.set_gc_stress(true);
    ev_in(&mut rt, "for (var i = 0; i < 20; i++) ({i});");
    rt.set_gc_stress(false);
    rt.collect_garbage();
    assert!(dead.borrow().is_empty(), "miembros recogidos: {:?}", dead.borrow());
    // El que sale del conjunto muere; los demas salen juntos al vaciarlo.
    assert!(rt.host_set_remove(set, young));
    assert!(!rt.host_set_remove(set, young));
    ev_in(&mut rt, "1");
    rt.collect_garbage();
    assert_eq!(*dead.borrow(), [5]);
    assert_eq!(rt.host_set_take(set).len(), 3);
    assert_eq!(rt.host_set_take(set).len(), 0);
    ev_in(&mut rt, "1");
    rt.collect_garbage();
    let mut gone = dead.borrow().clone();
    gone.sort_unstable();
    assert_eq!(gone, [2, 3, 4, 5]);
    // Sin raiz, el guardian y lo que enlaza se van.
    drop(owner_root);
    ev_in(&mut rt, "1");
    rt.collect_garbage();
    assert!(dead.borrow().contains(&1));
}

#[test]
fn with_pinned_sujeta_lo_suyo_y_vuelve_a_su_altura() {
    let mut rt = runtime();
    let dead: Rc<RefCell<Vec<u64>>> = Rc::default();
    let d = dead.clone();
    let class = rt.register_class(ClassBuilder::new("Nodo").finalizer(move |x| d.borrow_mut().push(x)));
    // Ejecutar algo suelta lo entregado; despues solo la pila sujeta los objetos.
    let collect = |rt: &mut Runtime| {
        rt.set_gc_stress(true);
        ev_in(rt, "for (var i = 0; i < 20; i++) ({i});");
        rt.set_gc_stress(false);
        rt.collect_garbage();
    };
    let outer = rt.new_host_object(class, 1);
    let got: Result<(), ()> = rt.with_pinned([outer, Value::UNDEFINED], |rt| {
        collect(rt);
        assert_eq!(rt.pinned_usage().0, 2);
        // Dentro de otra llamada, que sale antes de tiempo y con un pico grande.
        let inner = rt.new_host_object(class, 2);
        let r: Result<(), ()> = rt.with_pinned(std::iter::repeat_n(inner, 100_000), |rt| {
            collect(rt);
            assert_eq!(rt.pinned_usage().0, 100_002);
            assert!(dead.borrow().is_empty(), "recogidos: {:?}", dead.borrow());
            Err(())
        });
        assert_eq!(r, Err(()));
        // Solo ha soltado lo suyo, y el sitio del pico se devuelve.
        assert_eq!(rt.pinned_usage().0, 2);
        assert!(rt.pinned_usage().1 <= 2048, "sitio: {}", rt.pinned_usage().1);
        collect(rt);
        assert_eq!(*dead.borrow(), [2]);
        Err(())
    });
    assert_eq!(got, Err(()));
    assert_eq!(rt.pinned_usage().0, 0);
    collect(&mut rt);
    assert_eq!(*dead.borrow(), [2, 1]);
}
