//! Los scripts internos (ordenes de edicion, portapapeles, almacenamiento) no usan nada que la
//! pagina pueda cambiar: ni le entregan sus primitivas, ni le ensenan nodos o datos que no sean
//! suyos.
#![forbid(unsafe_code)]

mod common;
use common::*;

fn page(body: &str) -> Test {
    let mut t = Test::scripted();
    t.load(&format!("<!DOCTYPE html><meta charset=utf-8><body style='margin:0;font:20px/30px monospace'>{body}"));
    t
}

/// Lo primero que toca lo que se carga tarde: `indexedDB`, `caches`, `navigator.locks` y
/// `BroadcastChannel`.
const LATE: &str = "indexedDB.open('x'); caches.open('a'); caches.has('a'); caches.keys(); navigator.locks.request('l', () => 1); navigator.locks.query(); new BroadcastChannel('c').postMessage(1);";

/// Sus primitivas internas no llegan a la pagina por un `set` en `Object.prototype`, que se
/// llamaria si se asignaran en vez de definirse.
#[test]
fn las_primitivas_de_lo_que_se_carga_tarde_no_pasan_por_la_pagina() {
    let mut t = page("");
    t.js("var stolen = [];
        for (const k of ['send', 'ser', 'allowed', 'isRequest', 'isResponse', 'respInfo', 'readBody', 'fetch', 'open', 'has', 'del', 'query', 'batch', 'busy', 'request', 'release', 'post', 'd']) {
            Object.defineProperty(Object.prototype, k, { configurable: true, get() { return undefined; },
                set(v) { if (typeof v === 'function') stolen.push(k); Object.defineProperty(this, k, { value: v, writable: true, enumerable: true, configurable: true }); } });
        }
        ''");
    t.js(&format!("{LATE} ''"));
    t.settle();
    assert_eq!(t.js("stolen.join(' ')"), "");
}

/// Toman sus funciones de las capturadas al crear la ventana: la pagina que las cambia antes de
/// usarlos no recibe ninguna llamada.
#[test]
fn lo_que_se_carga_tarde_no_usa_nada_de_la_pagina() {
    let mut t = page("");
    t.js(common::TRAPS);
    t.js(&format!("spy(); {LATE} ''"));
    // Los chivatos siguen puestos mientras se atienden las promesas.
    t.settle();
    assert_eq!(t.js("on = false; seen.join(' ')"), "");
}

/// El HTML que se escribe en el portapapeles sale saneado aunque la pagina cambie lo que usa el
/// saneado y las promesas que lo llevan.
#[test]
fn la_pagina_no_se_salta_el_saneado_del_portapapeles() {
    let mut t = page("<button id=b>x</button>");
    t.js("var out = '';
        const dirty = '<img src=a onerror=alert(1)><script>alert(2)</' + 'script><a href=\"java\\tscript:alert(3)\">y</a>';
        Object.defineProperty(NodeList.prototype, 'length', { get: () => 0 });
        RegExp.prototype[Symbol.replace] = s => s;
        String.prototype.replace = function () { return String(this); };
        const then = Promise.prototype.then;
        Promise.all = () => Promise.resolve([dirty, dirty]);
        // El iterador deja pasar la lista de la pagina y cambia las demas.
        Array.prototype[Symbol.iterator] = function* () { if (this[0] instanceof ClipboardItem) yield this[0]; else { yield dirty; yield dirty; } };
        b.onclick = () => { then.call(navigator.clipboard.write([new ClipboardItem({ 'text/html': dirty })]), () => out = 'ok', e => out = 'no ' + e); }; ''");
    t.click_on("b");
    t.settle();

    let written: Vec<String> = t.host.clipboard_writes.iter().filter_map(|w| w.2.html.clone()).collect();
    assert_eq!(written.len(), 1, "{} {:?}", t.js("out"), t.host.states);
    for bad in ["onerror", "<script", "script:alert"] {
        assert!(!written[0].contains(bad), "{}", written[0]);
    }
}

/// `document.getAnimations()` no ensena las de dentro de una sombra, como Chrome.
#[test]
fn las_animaciones_de_una_sombra_no_salen_del_documento() {
    let mut t = page("<div id=w></div><p id=p>p</p>");
    t.js("var root = w.attachShadow({ mode: 'closed' }); root.innerHTML = '<i>dentro</i>';
        root.firstChild.animate([{ opacity: 0 }, { opacity: 1 }], 10000); p.animate([{ opacity: 0 }, { opacity: 1 }], 10000); ''");
    assert_eq!(t.js("document.getAnimations().map(a => a.effect.target.localName).join()"), "p");
    assert_eq!(t.js("String(root.firstChild.getAnimations().length)"), "1");
}

/// Ni cambiando antes lo que `animations.js` pudiera usar para recorrerlas: sus listas y sus
/// estados no pasan por los iteradores, `Set`, `WeakMap` ni `Array` de la pagina.
#[test]
fn las_listas_de_animaciones_no_pasan_por_la_pagina() {
    let mut t = page("<div id=w></div><p id=p>p</p>");
    t.js("var root = w.attachShadow({ mode: 'closed' }); root.innerHTML = '<i>dentro</i>';
        root.firstChild.animate([{ opacity: 0 }, { opacity: 1 }], 10000); var got = [];
        var keep = x => { if (x !== null && typeof x === 'object') got[got.length] = x; };
        var spy = (o, k) => { var f = o[k]; o[k] = function (...a) { keep(this); for (var i = 0; i < a.length; i++) keep(a[i]); return Reflect.apply(f, this, a); }; };
        for (const k of ['get', 'set']) spy(WeakMap.prototype, k);
        for (const k of ['has', 'add', 'delete', 'forEach']) spy(Set.prototype, k);
        for (const k of ['filter', 'sort', 'map', 'splice', 'push']) spy(Array.prototype, k);
        spy(Set.prototype, Symbol.iterator); spy(Array.prototype, Symbol.iterator);
        var a = p.animate([{ opacity: 0 }, { opacity: 1 }], 10); document.getAnimations(); p.getAnimations(); a.finish(); ''");
    t.tick(50).settle();
    let got = t.js("var leaked = [], n = got.length; for (var i = 0; i < n; i++) { var x = got[i];
            if (x instanceof Animation && x.effect && x.effect.target === root.firstChild) leaked[leaked.length] = 'animacion';
            else if (x === root.firstChild) leaked[leaked.length] = 'elemento'; else if (x && x.self instanceof Animation) leaked[leaked.length] = 'estado'; }
        leaked.join() + '|' + document.getAnimations().length + ' ' + a.playState");
    assert_eq!(got, "|0 finished");
}

/// En la ventana en blanco de un marco las ordenes de edicion tambien corren, en su propio realm,
/// y siguen sin fallar cuando el marco se quita.
#[test]
fn exec_command_en_la_ventana_en_blanco_de_un_marco() {
    let mut t = page("");
    t.js("var f = document.createElement('iframe'); document.body.appendChild(f); var d = f.contentDocument;
        d.body.innerHTML = '<div contenteditable>ab</div>'; var h = d.body.firstChild; h.focus();
        d.getSelection().selectAllChildren(h); ''");
    assert_eq!(t.js("String(d.execCommand('bold')) + ' ' + h.innerHTML"), "true <b>ab</b>");
    assert_eq!(t.js("f.remove(); for (let i = 0; i < 2e5; i++) ({ a: [i] }); typeof d.execCommand('italic')"), "boolean");
    assert_eq!(t.js("h.innerHTML.includes('<i>') + ' ' + typeof d.queryCommandState('bold')"), "true boolean");
}

/// Las listas que guarda el navegador se leen por indice: el iterador que ponga la pagina en
/// `Array.prototype` no las recibe, ni con ellas lo de dentro de una sombra cerrada.
#[test]
fn las_listas_internas_no_pasan_por_el_iterador_de_la_pagina() {
    let mut t = page("<div id=w></div><div id=o style='height:10px'>o</div>");
    t.js("var root = w.attachShadow({ mode: 'closed' }); root.innerHTML = '<i>dentro</i>';
        var inner = root.firstChild, got = [], seen = [];
        var io = new IntersectionObserver(() => {}); io.observe(o);
        performance.mark('m');
        w.addEventListener('x', e => {
            var it = Array.prototype[Symbol.iterator];
            Array.prototype[Symbol.iterator] = function () { seen.push(this); return it.call(this); };
            got.push(e.composedPath().length > 0, performance.getEntries().length > 0, performance.getEntriesByName('m').length);
            new PerformanceObserver(() => {}).observe({ type: 'mark', buffered: true });
            Array.prototype[Symbol.iterator] = it;
        });
        inner.dispatchEvent(new Event('x', { bubbles: true, composed: true })); ''");
    t.settle();
    let got = t.js("var all = []; for (const a of seen) for (let i = 0; i < a.length; i++) all.push(a[i] && a[i].entryType ? a[i].entryType : String(a[i]));
        got.join(' ') + '|' + all.join(' ')");
    assert_eq!(got, "true true 1|");
}

/// Las secuencias que la pagina entrega a lo escrito en guiones internos se recorren con su
/// iterador, como en la plataforma, tambien si son arrays corrientes con el de fabrica cambiado.
#[test]
fn las_secuencias_de_la_pagina_se_recorren_con_su_iterador() {
    let mut t = page("<div id=w></div>");
    t.js("var it = Array.prototype[Symbol.iterator];
        const given = [{ opacity: 0 }, { opacity: 0.5 }, { opacity: 1 }];
        const curve = [1, 2, 3, 4];
        Array.prototype[Symbol.iterator] = function* () {
            if (this === given) { yield given[0]; yield given[2]; }
            else if (this === curve) yield 7;
            else yield* it.call(this);
        };
        var frames = w.animate(given, 1000).effect.getKeyframes().map(f => f.opacity).join();
        var gain = new OfflineAudioContext(1, 128, 44100).createGain().gain, seen;
        // Con un solo valor no hay curva.
        try { gain.setValueCurveAtTime(curve, 0, 1); seen = 'curva'; } catch (e) { seen = e.name; }
        Array.prototype[Symbol.iterator] = it; ''");
    assert_eq!(t.js("frames + ' ' + seen"), "0,1 InvalidStateError");
}

/// Los eventos de confianza que piden los scripts internos solo van a sus objetos: aunque la pagina
/// cambie de que hereda una clase, y con ello lo que devuelve `super()`, la ventana no los recibe.
#[test]
fn los_eventos_de_confianza_de_un_script_no_van_a_la_ventana() {
    let mut t = page("");
    t.js(
        "var got = [], mine = 0; for (const ty of ['error', 'complete', 'statechange']) window.addEventListener(ty, e => got.push(e.type + ' ' + e.isTrusted));
        new EventSource('ftp://x/').onerror = () => mine++;
        Object.setPrototypeOf(EventSource, function () { return window; }); new EventSource('ftp://x/');
        var C = OfflineAudioContext; Object.setPrototypeOf(BaseAudioContext, function () { return window; });
        C.prototype.startRendering.call(new C(1, 128, 44100)); ''",
    );
    for _ in 0..5 {
        t.tick(50).settle();
    }
    assert_eq!(t.js("got.join() + '|' + mine"), "|1");
}

/// Ejecuta `setup`, envuelve todo lo de fabrica y ejecuta `ops` (y lo que dejen pendiente): lo que
/// devuelve es lo que de la pagina llamaron los scripts internos. `ops` usa las funciones que
/// guardo `setup`, con `Ap`, para no anotarse a si misma. `check` comprueba despues que de verdad
/// se hizo algo.
fn trapped(body: &str, setup: &str, ops: &str, check: &str) -> (String, String) {
    let mut t = page(body);
    t.resource("http://test/sse", "text/event-stream", "data: uno\n\nevent: otro\nid: 3\nretry: 10\ndata: dos\n\n");
    t.js(common::TRAPS);
    t.js(&format!("{setup}; ''"));
    t.js(&format!("spy(); {ops}; ''"));
    for _ in 0..8 {
        t.settle();
        t.tick(100);
    }
    (t.js("on = false; seen.join(' ')"), t.js(&format!("String({check})")))
}

/// El `Map` de `performance.eventCounts` es del navegador: ni su tamano ni su recorrido lo entregan
/// a la pagina.
#[test]
fn las_cuentas_de_eventos_no_entregan_su_mapa() {
    let mut t = page("");
    t.js("var seen = [], d = Object.getOwnPropertyDescriptor(Map.prototype, 'size'), third, that, me = {};
        var c = performance.eventCounts;
        Object.defineProperty(Map.prototype, 'size', { configurable: true, get() { seen.push(this); return d.get.call(this); } });
        var n = c.size;
        c.forEach(function (v, k, m) { third = m; that = this; }, me); ''");
    assert_eq!(t.js("[n, seen.length, third === c, that === me].join(' ')"), "36 0 true true");
}

#[test]
fn las_cuentas_de_eventos_no_usan_nada_de_la_pagina() {
    let got = trapped(
        "",
        "var c = performance.eventCounts, P = Object.getPrototypeOf(c), size = Object.getOwnPropertyDescriptor(P, 'size').get, fe = P.forEach, g = P.get, h = P.has",
        "var n = Ap(size, c, []); Ap(g, c, ['click']); Ap(h, c, ['x']); Ap(fe, c, [function () {}])",
        "n",
    );
    assert_eq!(got, ("".into(), "36".into()));
}

#[test]
fn image_option_y_audio_no_usan_nada_de_la_pagina() {
    let got = trapped("", "var I = Image, O = Option, A = Audio", "var made = [new I(), new O(), new A()]", "made.length");
    assert_eq!(got, ("".into(), "3".into()));
}

#[test]
fn las_hojas_adoptadas_no_usan_nada_de_la_pagina() {
    let got = trapped(
        "",
        "var sheet = new CSSStyleSheet(), a = document.adoptedStyleSheets",
        "a[0] = sheet; a.length = 0; a[0] = sheet",
        "a.length === 1 && document.adoptedStyleSheets[0] === sheet",
    );
    assert_eq!(got, ("".into(), "true".into()));
}

#[test]
fn las_animaciones_no_usan_nada_de_la_pagina() {
    let got = trapped(
        "<div id=o style='width:10px;height:10px'>o</div>",
        "var animate = Element.prototype.animate, all = Document.prototype.getAnimations, AP = Animation.prototype, cancel = AP.cancel, finish = AP.finish, commit = AP.commitStyles,
            pause = AP.pause, reverse = AP.reverse, one = { __proto__: null, opacity: '0.5' }, two = { __proto__: null, opacity: ['0', '1'] }, opts = { __proto__: null, duration: 50, fill: 'forwards' }, got = 0",
        "var a = Ap(animate, o, [one, opts]); var b = Ap(animate, o, [two, opts]); Ap(pause, b, []); Ap(reverse, b, []); Ap(finish, a, []); Ap(commit, a, []);
            Ap(finish, b, []); var found = Ap(all, document, []).length; Ap(cancel, b, []); Ap(animate, o, [one, 20])",
        "found > 0 && o.getAttribute('style').indexOf('opacity') >= 0",
    );
    // La promesa `finished` se resuelve con la animacion: el lenguaje consulta su `then`.
    assert_eq!((got.0.replace("Object.prototype.then", "").trim(), got.1.as_str()), ("", "true"));
}

#[test]
fn event_source_no_usa_nada_de_la_pagina() {
    let got = trapped(
        "",
        "var E = EventSource, P = E.prototype, onm = Object.getOwnPropertyDescriptor(P, 'onmessage').set, one = Object.getOwnPropertyDescriptor(P, 'onopen').set, close = P.close, es, n = 0",
        // Los flujos, como si la pagina los hubiera usado y cambiado: nombrarlos carga su modulo.
        "on = false; trap(ReadableStream.prototype, 'ReadableStream'); trap(ReadableStreamDefaultReader.prototype, 'ReadableStreamDefaultReader'); on = true;
         es = new E('http://test/sse'); Ap(onm, es, [function () { n++; }]); Ap(one, es, [function () {}])",
        "n > 0",
    );
    // Resolver una promesa con un objeto consulta su `then`: eso lo manda el lenguaje.
    assert_eq!((got.0.replace("Object.prototype.then", "").trim(), got.1.as_str()), ("", "true"));
}

#[test]
fn los_valores_de_svg_no_usan_nada_de_la_pagina() {
    let got = trapped(
        "<svg id=s width=100 height=100><rect id=r x=1 width=5 transform='translate(1 2)'/><text id=t x='1 2 3'>abc</text><path id=p d='M0 0 L10 10'/></svg>",
        "var D = (o, k) => { for (var p = o; p; p = protoOf(p)) { var d = gopd(p, k); if (d) return d.get ? Ap(d.get, o, []) : d.value; } };
            var set = (o, k, v) => { for (var p = o; p; p = protoOf(p)) { var d = gopd(p, k); if (d) return Ap(d.set, o, [v]); } };
            var call = (o, k, ...a) => Ap(fns[k], o, a), fns = { __proto__: null };
            var rx = D(r, 'x'), rw = D(r, 'width'), tr = D(r, 'transform'), tx = D(t, 'x');
            for (var [o, ks] of [[s, ['createSVGTransform', 'createSVGLength', 'createSVGNumber', 'createSVGPoint', 'createSVGMatrix']], [rx, ['baseVal']], [r, ['getCTM', 'getScreenCTM']], [p, ['getPointAtLength']]]) for (var k of ks) if (k in o && typeof o[k] === 'function') fns[k] = o[k];
            var L = Object.getPrototypeOf(Object.getPrototypeOf(tr).constructor.prototype), list = D(tr, 'baseVal'), LP = Object.getPrototypeOf(list);
            var TL = D(tr, 'baseVal'), xs = D(tx, 'baseVal'), XP = Object.getPrototypeOf(xs);
            for (var k of ['getItem', 'appendItem', 'insertItemBefore', 'replaceItem', 'removeItem', 'consolidate', 'clear', 'createSVGTransformFromMatrix']) if (LP[k]) fns[k] = LP[k];
            var LL = { __proto__: null, getItem: XP.getItem, removeItem: XP.removeItem, appendItem: XP.appendItem }",
        "var l = D(rx, 'baseVal'); D(l, 'value'); set(l, 'value', 3); D(l, 'valueAsString'); set(l, 'valueAsString', '2px'); D(D(rw, 'animVal'), 'unitType');
            var it = call(TL, 'getItem', 0); var m = D(it, 'matrix'); D(m, 'a'); set(m, 'a', 2); D(TL, 'numberOfItems');
            var nt = call(s, 'createSVGTransform'); call(TL, 'appendItem', nt); call(TL, 'insertItemBefore', call(s, 'createSVGTransform'), 0); call(TL, 'replaceItem', call(s, 'createSVGTransform'), 0);
            call(TL, 'removeItem', 0); call(TL, 'consolidate'); Ap(LL.getItem, xs, [0]); Ap(LL.removeItem, xs, [0]); Ap(LL.appendItem, xs, [call(s, 'createSVGLength')]); D(xs, 'length');
            var ctm = call(r, 'getCTM'); call(r, 'getScreenCTM'); var at = call(p, 'getPointAtLength', 1); call(s, 'createSVGPoint'); call(s, 'createSVGMatrix')",
        "D(ctm, 'a') === 2 && D(at, 'x') > 0.7 && s.querySelector('rect').getAttribute('x') === '2px'",
    );
    assert_eq!(got, ("".into(), "true".into()));
}

#[test]
fn las_matrices_no_usan_nada_de_la_pagina() {
    let got = trapped(
        "",
        "var M = DOMMatrix, P = M.prototype, RP = DOMMatrixReadOnly.prototype, mul = P.multiplySelf, tr = P.translateSelf, rot = P.rotateSelf, sc = P.scaleSelf, inv = P.invertSelf,
            multiply = RP.multiply, str = RP.toString, a = Object.getOwnPropertyDescriptor(P, 'a').get, tp = RP.transformPoint, pt = { __proto__: null, x: 1, y: 2 }",
        "var m = new M(); Ap(tr, m, [1, 2]); Ap(rot, m, [45]); Ap(sc, m, [2]); Ap(mul, m, [m]); Ap(multiply, m, [m]); Ap(inv, m, []); Ap(a, m, []); Ap(str, m, []); Ap(tp, m, [pt]); var made = Ap(str, new M('translate(1px)'), [])",
        "made",
    );
    assert_eq!(got, ("".into(), "matrix(1, 0, 0, 1, 1, 0)".into()));
}

#[test]
fn la_consola_no_usa_nada_de_la_pagina() {
    let got = trapped(
        "",
        "var group = console.context, make = console.createTask, log = console.log, f = function () { return 7; }, c, t, out",
        "console.log = function () {}; c = Ap(group, console, ['x']); t = Ap(make, console, ['y']); out = Ap(t.run, t, [f])",
        "out === 7 && c.log === log",
    );
    assert_eq!(got, ("".into(), "true".into()));
}

/// `scheduler`, `TaskController` y `TaskSignal`: su guion se carga con todo ya cambiado.
#[test]
fn el_planificador_no_usa_nada_de_la_pagina() {
    let got = trapped(
        "",
        "var ran = { __proto__: null }, AC = AbortController.prototype, sig = gopd(AC, 'signal').get, abort = AC.abort",
        "var s = scheduler, post = s.postTask, next = s.yield, C = TaskController, c = new C({ __proto__: null, priority: 'background' }),
             set = protoOf(c).setPriority, any = TaskSignal.any;
         var signal = Ap(sig, c, []), on = gopd(protoOf(signal), 'onprioritychange').set; Ap(on, signal, [function () { ran.p = 'p'; }]);
         var follower = Ap(any, TaskSignal, [[], { __proto__: null, priority: signal }]);
         Ap(post, s, [function () { ran.a = 'a'; Ap(next, s, []); }, { __proto__: null, signal, delay: undefined, priority: undefined }]);
         Ap(post, s, [function () { ran.b = 'b'; }, { __proto__: null, delay: 5, priority: 'user-blocking', signal: undefined }]);
         var other = new C(); Ap(post, s, [function () { ran.c = 'no'; }, { __proto__: null, signal: Ap(sig, other, []), delay: undefined, priority: undefined }]); Ap(abort, other, []);
         Ap(set, c, ['user-blocking'])",
        "ran.a + ran.b + ran.c + ran.p",
    );
    // Lo que lee un evento o resuelve una promesa lo manda el lenguaje.
    assert_eq!((got.0.replace("Object.prototype.then", "").trim(), got.1.as_str()), ("", "abundefinedp"));
}

#[test]
fn los_observables_no_usan_nada_de_la_pagina() {
    let got = trapped(
        "<button id=b></button>",
        "var b = document.getElementById('b'), click = HTMLElement.prototype.click, when = b.when, total = 0",
        "var O = Observable, P = O.prototype, sub = P.subscribe, map = P.map, filter = P.filter, take = P.take, arr = P.toArray, first = P.first, from = O.from,
             flat = P.flatMap, inspect = P.inspect, fin = P.finally, until = P.takeUntil, N = null;
         var o = new O(function (s) { s.next(1); s.next(2); s.next(3); s.complete(); });
         var to = function (next) { return { __proto__: null, next, error: undefined, complete: undefined }; };
         Ap(sub, Ap(take, Ap(filter, Ap(map, o, [function (v) { return v * 2; }]), [function (v) { return v > 2; }]), [5]), [function (v) { total += v; }]);
         Ap(sub, Ap(flat, o, [function (v) { return Ap(from, O, [new O(function (s) { s.next(v); s.complete(); })]); }]), [to(function (v) { total += v; })]);
         Ap(sub, Ap(inspect, Ap(fin, o, [function () {}]), [{ __proto__: null, next: function () {}, complete: function () {}, abort: function () {}, error: undefined, subscribe: undefined }]), [function () {}]);
         Ap(sub, Ap(until, o, [new O(function () {})]), []);
         Ap(arr, o, []); Ap(first, o, []);
         Ap(sub, Ap(when, b, ['click']), [function () { total += 100; }]);
         Ap(click, b, [])",
        "total",
    );
    assert_eq!((got.0.replace("Object.prototype.then", "").trim(), got.1.as_str()), ("", "116"));
}

#[test]
fn los_informes_no_usan_nada_de_la_pagina() {
    let got = trapped(
        "",
        // La politica se pone en la cabecera antes de envolver nada.
        "var m = document.createElement('meta'); m.httpEquiv = 'Content-Security-Policy'; m.content = \"img-src 'none'\"; document.head.appendChild(m);
         var n = 0, I = Image, src = gopd(HTMLImageElement.prototype, 'src').set",
        "var R = ReportingObserver, observe = R.prototype.observe;
         var r = new R(function (list) { n += list.length; }, { __proto__: null, buffered: true, types: undefined }); Ap(observe, r, []);
         Ap(src, new I(), ['http://test/x.png'])",
        "n",
    );
    assert_eq!((got.0.replace("Object.prototype.then", "").trim(), got.1.as_str()), ("", "1"));
}

#[test]
fn las_fuentes_no_usan_nada_de_la_pagina() {
    let got = trapped(
        "<style>@font-face { font-family: uno; src: url(a.woff) }</style>",
        "var F = FontFace, fs = document.fonts, P = Object.getPrototypeOf(fs), add = P.add, has = P.has, each = P.forEach, del = P.delete, clear = P.clear, size = gopd(P, 'size').get, fam = gopd(F.prototype, 'family').get, n = 0, f",
        "f = new F('a \"b\"', 'url(x.woff)'); new F('dos', 'url(y.woff)', { weight: 'bold' }); Ap(add, fs, [f]); Ap(has, fs, [f]); Ap(each, fs, [function () { n++; }]); Ap(size, fs, []); Ap(del, fs, [f]); Ap(clear, fs, [])",
        "n === 2 && Ap(fam, f, []) === 'a \"b\"'",
    );
    assert_eq!(got, ("".into(), "true".into()));
}

#[test]
fn los_nombres_de_una_capa_no_pasan_por_la_pagina() {
    let got = trapped(
        "<style>@layer uno, dos;</style>",
        "var rule = document.styleSheets[0].cssRules[0], names = gopd(protoOf(rule), 'nameList').get, frozen = Object.isFrozen, got",
        "got = Ap(names, rule, [])",
        "frozen(got) && got.length === 2",
    );
    assert_eq!(got, ("".into(), "true".into()));
}

#[test]
fn asignar_un_atributo_de_la_ventana_no_usa_nada_de_la_pagina() {
    let got = trapped(
        "",
        "var set = gopd(window, 'self').set, screen = gopd(window, 'screenX').set",
        "Ap(set, window, [7]); Ap(screen, window, [8])",
        "self === 7 && screenX === 8",
    );
    assert_eq!(got, ("".into(), "true".into()));
}

#[test]
fn el_clonado_estructurado_no_usa_nada_de_la_pagina() {
    let got = trapped(
        "",
        "var clone = structuredClone, v = { __proto__: null, n: 1, s: 'a', d: new Date(0), r: /a/g, m: new Map([[1, 2]]), t: new Set([3]), a: [1, [2]], e: new TypeError('x'), u: new Uint8Array([4, 5]), big: 7n }, out",
        "out = Ap(clone, window, [v])",
        "out.s === 'a' && out.a[1][0] === 2 && out.u[1] === 5",
    );
    // Al resolver o al clonar, el lenguaje y la especificacion consultan propiedades del valor.
    assert_eq!(got, ("".into(), "true".into()));
}

#[test]
fn lienzo_elementos_propios_y_sombras_no_usan_nada_de_la_pagina() {
    let got = trapped(
        "<canvas id=c width=4 height=4></canvas><div id=w><span slot=a>x</span></div>",
        "var ctx = c.getContext('2d'), make = ctx.createImageData, read = ctx.getImageData, put = ctx.putImageData, ID = ImageData, define = customElements.define, get = customElements.get, create = document.createElement, attach = Element.prototype.attachShadow, D = document, CE = customElements, a, b, el, n = 0;
         class Uno extends HTMLElement { connectedCallback() { n++; } }; var body = document.body, append = Node.prototype.appendChild, div = document.getElementById('w')",
        "var step = ''; try { a = Ap(make, ctx, [2, 2]); step = 'read'; b = Ap(read, ctx, [0, 0, 2, 2]); step = 'put'; Ap(put, ctx, [a, 0, 0]); step = 'new'; new ID(2, 2); step = 'data'; new ID(b.data, 2); step = 'define';
         Ap(define, CE, ['x-uno', Uno]); step = 'get'; Ap(get, CE, ['x-uno']); step = 'create'; el = Ap(create, D, ['x-uno']); step = 'append'; Ap(append, body, [el]); step = 'attach';
         var root = Ap(attach, div, [{ __proto__: null, mode: 'closed' }]); step = '' } catch (e) { step += ' ' + e }",
        "n === 1 && b.data.length === 16 && step === '' || step + ' ' + n",
    );
    assert_eq!(got, ("".into(), "true".into()));
}

#[test]
fn la_red_los_datos_y_wasm_no_usan_nada_de_la_pagina() {
    let got = trapped(
        "",
        "var R = Response, H = Headers, B = Blob, json = R.prototype.json, text = B.prototype.text, buf = B.prototype.arrayBuffer, set = H.prototype.set, each = H.prototype.forEach, DT = DataTransfer, W = WebAssembly, compile = W.instantiate, n = 0, ok = () => { n++; };
         var bytes = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]), blob = new B(['x', new B(['y'])]), wait = async p => { await p; n++; }",
        "var h = new H(); Ap(set, h, ['a', 'b']); Ap(each, h, [ok]); var r = new R('[1]', { __proto__: null, headers: h }); wait(Ap(json, r, []));
         wait(Ap(text, blob, [])); wait(Ap(buf, blob, []));
         var dt = new DT(); wait(Ap(compile, W, [bytes]))",
        "n",
    );
    // Resolver una promesa con un objeto consulta su `then`: eso lo manda el lenguaje.
    assert_eq!((got.0.replace("Object.prototype.then", "").trim(), got.1.as_str()), ("", "5"));
}

/// Los guiones que no corren hasta que la pagina usa algo suyo: una ventana vacia no ejecuta
/// ninguno, y mirar que sus nombres estan tampoco.
#[test]
fn una_ventana_vacia_no_ejecuta_los_guiones_de_carga_tardia() {
    let mut t = page("<p id=p>p</p><svg id=s></svg>");
    assert_eq!(t.js("Object.getOwnPropertyNames(window).length; Object.keys(window); ['SVGLength', 'Animation', 'WebAssembly', 'Clipboard', 'ClipboardItem', 'DataTransfer', 'EventSource', 'FontFace'].filter(n => n in window).length + ' ' + document.getAnimations().length + p.getAnimations().length"), "8 00");
    // Saber que estan, recorrer la ventana, borrarlos o pisarlos no es usarlos.
    t.js(
        "var o = Object.prototype; o.hasOwnProperty.call(window, 'WebAssembly'); window.propertyIsEnumerable('Clipboard'); Object.hasOwn(window, 'SVGLength');
        for (var k in window) {} Object.entries(window); Object.values(window); Object.assign({}, window); ({ ...window }); Reflect.ownKeys(window);
        o.hasOwnProperty.call(window, 'FontFace'); window.propertyIsEnumerable('EventSource'); document.fonts; delete window.SVGNumber; window.Animation = 7; ''",
    );
    assert_eq!(t.js("%guiones"), "");
    for (use_it, ran) in [
        ("typeof s.createSVGNumber()", "svgdom"),
        ("typeof document.timeline", "svgdom animations"),
        ("typeof WebAssembly", "svgdom animations wasm"),
        ("typeof navigator.clipboard", "svgdom animations wasm clipboard"),
        ("typeof new DataTransfer()", "svgdom animations wasm clipboard datatransfer"),
        ("typeof new EventSource('http://test/sse')", "svgdom animations wasm clipboard datatransfer eventsource"),
        ("typeof new FontFace('a', 'url(a.woff)')", "svgdom animations wasm clipboard datatransfer eventsource fonts"),
    ] {
        assert_eq!(t.js(use_it), "object", "{use_it}");
        assert_eq!(t.js("%guiones"), ran, "{use_it}");
    }
    assert_eq!(t.js("typeof SVGNumber + ' ' + Animation"), "undefined 7");
}

/// Corren despues que la pagina: lo que ella haya cambiado antes del primer uso no les llega.
#[test]
fn los_guiones_de_carga_tardia_corren_sin_nada_de_la_pagina() {
    let mut t = page("<p id=p>p</p><svg id=s></svg>");
    t.js(common::TRAPS);
    t.js("var U8 = Uint8Array, bytes = new U8([0, 97, 115, 109, 1, 0, 0, 0]), number = SVGSVGElement.prototype.createSVGNumber,
        animate = Element.prototype.animate, timeline = gopd(Document.prototype, 'timeline').get, clipboard = gopd(Navigator.prototype, 'clipboard').get,
        fonts = document.fonts, add = Object.getPrototypeOf(fonts).add, has = Object.getPrototypeOf(fonts).has, opts = { __proto__: null, duration: 50 }, frames = { __proto__: null, opacity: ['0', '1'] }, items = { __proto__: null, 'text/plain': 'a' }, got = ''; ''");
    assert_eq!(t.js("%guiones"), "");
    t.js("spy(['Animation', 'KeyframeEffect', 'DataTransfer', 'DataTransferItemList', 'DataTransferItem', 'EventSource', 'FontFace']);
        var n = Ap(number, s, []); var a = Ap(animate, p, [frames, opts]); var tl = Ap(timeline, document, []);
        var ok = WebAssembly.validate(bytes); new WebAssembly.Module(bytes); var cb = Ap(clipboard, navigator, []); var item = new ClipboardItem(items);
        var dt = new DataTransfer(); dt.items.add('b', 'text/plain'); var es = new EventSource('http://test/sse'); var face = new FontFace('z', 'url(z.woff)'); Ap(add, fonts, [face]);
        got = typeof n + ' ' + typeof a + ' ' + typeof tl + ' ' + ok + ' ' + typeof cb + ' ' + typeof item + ' ' + typeof dt + ' ' + typeof es + ' ' + Ap(has, fonts, [face]); ''");
    t.settle();
    // La promesa `finished` de la animacion consulta `then`: eso lo manda el lenguaje.
    assert_eq!(t.js("on = false; seen.join(' ').replace('Object.prototype.then', '').trim()"), "");
    assert_eq!(t.js("got"), "object object object true object object object object true");
    assert_eq!(t.js("%guiones"), "svgdom animations wasm clipboard datatransfer eventsource fonts");
}

/// Todos los globales, sus estaticos, sus prototipos y los objetos que cuelgan de ellos, y lo que
/// solo se alcanza por una llamada. `walk(global, toString)` mira cada funcion, metodo y accesor
/// con el `toString` que se le da (el de este realm o el de un marco).
const WALK: &str = r#"
    var bad = [], checked = 0;
    function walk(w, toStr) {
      // El propio `walk` es de la pagina.
      const seen = new Set([walk]);
      const look = (f, path) => {
        checked++;
        const s = toStr.call(f), name = Object.getOwnPropertyDescriptor(f, 'name');
        const n = name && typeof name.value === 'string' ? name.value : '';
        if (!/^function [^(){}]*(\[[^\]]*\])?\(\) \{ \[native code\] \}$/.test(s)) bad.push(path + ': ' + s.slice(0, 60));
        else if (n !== '' && s !== 'function ' + n + '() { [native code] }' && !/^(get|set) /.test(n)) bad.push(path + ' dice ' + s);
      };
      const own = (o, path, depth) => {
        if (o === null || (typeof o !== 'object' && typeof o !== 'function') || seen.has(o)) return;
        seen.add(o);
        if (typeof o === 'function') look(o, path);
        for (const k of Reflect.ownKeys(o)) {
          const d = Reflect.getOwnPropertyDescriptor(o, k);
          if (!d) continue;
          const at = path + '.' + String(k);
          if (d.get) look(d.get, at + ' get');
          if (d.set) look(d.set, at + ' set');
          const v = d.value;
          if (typeof v === 'function' || (typeof v === 'object' && v !== null && depth > 0)) own(v, at, depth - 1);
        }
        const p = Object.getPrototypeOf(o);
        if (p !== null) own(p, path + '.__proto__', 0);
      };
      own(w, 'window', 3);
      const d = w.document;
      const late = [
        () => w.navigator.clipboard, () => d.timeline, () => d.fonts, () => d.fonts.values(), () => new w.URLSearchParams('a=1').entries(),
        () => new w.Headers().entries(), () => new w.DataTransfer().items, () => new w.ReadableStream().getReader(),
        () => w.indexedDB, () => w.caches, () => w.navigator.locks, () => w.navigator.storage, () => new w.BroadcastChannel('c'),
        () => new w.EventSource('http://test/sse'), () => w.WebAssembly, () => d.createElement('a').animate([], 1),
        () => d.createElementNS('http://www.w3.org/2000/svg', 'svg').createSVGTransform(), () => w.location, () => w.history,
      ];
      for (let i = 0; i < late.length; i++) {
        let v;
        try { v = late[i](); } catch (e) { bad.push('no se alcanza el ' + i + ': ' + e); continue; }
        own(v, 'late' + i, 2);
      }
    }
"#;

/// Ningun global ensena el codigo de un guion interno: su `toString` es el de una funcion nativa,
/// antes y despues de usarlo y visto desde otro realm.
#[test]
fn ninguna_funcion_del_navegador_ensena_su_codigo() {
    let mut t = page("<p id=p>p</p>");
    t.resource("http://test/sse", "text/event-stream", "data: uno\n\n");
    t.js(WALK);
    // Antes de que nada los haya llamado.
    assert_eq!(t.js("walk(window, Function.prototype.toString); bad.slice(0, 40).join('\\n') + (bad.length > 40 ? '\\n... ' + bad.length : '')"), "");
    t.js("p.animate([{ opacity: 0 }, { opacity: 1 }], 10); WebAssembly.validate(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0])); new ClipboardItem({ 'text/plain': 'a' }); ''");
    t.settle();
    t.js("var f = document.createElement('iframe'); document.body.append(f); ''");
    assert_eq!(t.js("bad = []; walk(window, f.contentWindow.Function.prototype.toString); bad.slice(0, 40).join('\\n')"), "");
    assert_eq!(t.js("bad = []; walk(f.contentWindow, Function.prototype.toString); bad.slice(0, 40).join('\\n')"), "");
    assert_eq!(t.js("String(checked > 6000)"), "true", "{}", t.js("String(checked)"));
    // Lo que escribe la pagina si ensena su codigo.
    assert_eq!(t.js("String(function mia(a) { return a; })"), "function mia(a) { return a; }");
}

/// La primera vez la piden varios a la vez, o desde dentro de otra, y aun asi el guion corre una
/// sola vez y da siempre los mismos objetos.
#[test]
fn un_guion_de_carga_tardia_corre_una_sola_vez() {
    let mut t = page("<p id=p>p</p><svg id=s></svg>");
    let got = t.js("var n = s.createSVGNumber(), a = [SVGNumber, SVGLength, SVGTransform];
        var an = p.animate([], 1), tl = document.timeline;
        var cb = navigator.clipboard, item = new ClipboardItem({ 'text/plain': 'a' });
        var wa = WebAssembly, again = [s.createSVGNumber(), p.animate([], 1), navigator.clipboard, document.timeline, WebAssembly];
        [n instanceof a[0], again[0] instanceof SVGNumber, an instanceof Animation, again[1] instanceof Animation, cb === again[2], cb instanceof Clipboard,
         item instanceof ClipboardItem, tl === again[3], wa === again[4]].join(' ')");
    assert_eq!(got, "true true true true true true true true true");
    assert_eq!(t.js("%guiones"), "svgdom animations clipboard wasm");

    // La pila se agota a media carga: se intenta de nuevo y queda entera.
    let mut t = page("");
    let got = t.js("var tried = 0, got;
        (function down() { try { down(); } catch (e) {} if (tried < 200 && got === undefined) { tried++; try { got = WebAssembly; } catch (e) {} } })();
        String(got !== undefined && got === WebAssembly && typeof got.instantiate)");
    assert_eq!(got, "function");
    assert_eq!(t.js("%guiones"), "wasm");

    // Congelar lo de fabrica antes del primer uso tampoco lo estorba.
    let mut t = page("<p id=p>p</p><svg id=s></svg>");
    let got = t.js("Object.freeze(Object.prototype); Object.freeze(Function.prototype); Object.freeze(Array.prototype); Object.freeze(Element.prototype);
        [typeof s.createSVGTransform(), typeof p.animate({ opacity: ['0', '1'] }, 10), typeof navigator.clipboard, typeof WebAssembly].join(' ')");
    assert_eq!(got, "object object object object");
    assert_eq!(t.js("%guiones"), "svgdom animations clipboard wasm");
}

#[test]
fn las_trazas_de_la_pagina_no_llevan_los_guiones_del_navegador() {
    let mut t = page("<p>x</p>");
    // Cada expresion falla dentro de un guion del navegador (o llama a la pagina desde uno): la
    // traza es la de la pagina, como en Chrome.
    for expr in [
        "document.createElementNS('http://www.w3.org/2000/svg', 'svg').createSVGNumber().value = NaN",
        "new ClipboardItem({})",
        "new DataTransferItem()",
        "new EventSource('http://[')",
        "document.fonts.has(1)",
        "document.body.animate(5)",
        "indexedDB.open('x', 0)",
        "new ReadableStream(5)",
        "new BroadcastChannel()",
        "document.fonts.add(new FontFace('a', 'url(a.woff)')).forEach(() => { throw new RangeError('dentro') })",
        "document.fonts.add(new FontFace('b', 'url(b.woff)')).forEach(() => { const o = {}; Error.captureStackTrace(o); throw o })",
    ] {
        let got = t.js(&format!("try {{ {expr}; 'no falla' }} catch (e) {{ String(e.stack) }}"));
        // `rsm:eval` es el propio codigo de la prueba.
        assert!(got.contains("    at rsm:eval:"), "{expr}: {got}");
        assert!(!got.replace("rsm:eval", "").contains("rsm:"), "{expr}: {got}");
    }
    // `window.onerror` recibe el sitio de la pagina; la consola conserva ademas el del guion.
    t.load(
        "<!DOCTYPE html><p>x</p><script>
        window.onerror = (m, file, line, col, e) => console.log([file.includes('rsm:'), file.slice(file.lastIndexOf('/') + 1) !== '', line, e.stack.includes('rsm:')].join(' '));
        document.createElementNS('http://www.w3.org/2000/svg', 'svg').createSVGNumber().value = NaN;
        </script>",
    );
    assert_eq!(t.logs(), ["false true 3 false"]);
    t.load("<!DOCTYPE html><p>x</p><script>\ndocument.createElementNS('http://www.w3.org/2000/svg', 'svg').createSVGNumber().value = NaN;\n</script>");
    let log: Vec<&str> = t.host.console.iter().map(|c| c.1.as_str()).collect();
    assert!(log.iter().any(|l| l.contains("rsm:svgdom") && l.contains("non-finite")), "{log:?}");
}

/// Una pagina con un marco de otro origen en `f`, puesto despues de cargar: se prueba sin
/// `settle`, que con un marco que no llega a cargar no encuentra la pagina en reposo.
fn page_with_remote_frame() -> Test {
    let mut t = page("");
    t.js("var f = document.createElement('iframe'); f.src = 'https://otro.test/'; document.body.appendChild(f); ''");
    t
}

/// La ventana de un marco de otro origen: mensajes, navegacion, indices y nombres, y lo negado.
#[test]
fn las_ventanas_de_otro_origen_no_usan_nada_de_la_pagina() {
    let mut t = page_with_remote_frame();
    t.js(common::TRAPS);
    t.js("var get = gopd(HTMLIFrameElement.prototype, 'contentWindow').get, w, post, out = ''; ''");
    t.js("spy(); w = Ap(get, f, []); post = w.postMessage; Ap(post, w, ['a']); Ap(post, w, ['b', '*']); w.focus(); w.blur(); w.close();
          out += (w.window === w) + ' ' + (w.self === w) + ' ' + w.length + ' ' + w.closed; w.top; w.parent; w.opener; w[0]; w.nombre;
          keys(w); gopd(w, 'location'); 'then' in w; try { w.document } catch (e) { out += ' negado' } try { w.otra = 1 } catch (e) {}
          w.location.replace('about:blank'); w.location = 'about:blank'; ''");
    for _ in 0..8 {
        t.serve();
        t.tick(100);
    }
    assert_eq!(t.js("on = false; seen.join(' ')"), "");
    let done = t.js("out");
    assert!(done.starts_with("true true") && done.ends_with("negado"), "{done}");
    assert_eq!(t.host.messages.len(), 2);
}

/// El `arguments[1]` que falta no sale de `Object.prototype` (una contaminacion de prototipos):
/// un `postMessage` de un solo argumento no llega a otro origen.
#[test]
fn object_prototype_no_elige_el_destino_de_un_mensaje_a_otro_origen() {
    let mut t = page_with_remote_frame();
    t.js("Object.prototype[1] = '*'; Object.prototype[2] = []; f.contentWindow.postMessage('a'); ''");
    assert_eq!(t.host.messages.iter().map(|m| m.1.as_str()).collect::<Vec<_>>(), ["https://example.test"]);
}

/// Un argumento que falta no se busca en `Object.prototype`: ni en `disconnect()` ni en los
/// constructores que la pagina no puede usar.
#[test]
fn un_argumento_que_falta_no_sale_de_object_prototype() {
    let got = trapped(
        "",
        "var node = new AudioContext().createGain(), cut = node.disconnect, D = NavigationDestination, T = NavigationTransition, A = NavigationActivation, n = 0",
        "Ap(cut, node, []); try { new D() } catch (e) { n++ } try { new T() } catch (e) { n++ } try { new A() } catch (e) { n++ }",
        "n",
    );
    assert_eq!(got, ("".into(), "3".into()));
}
