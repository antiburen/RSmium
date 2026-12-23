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
