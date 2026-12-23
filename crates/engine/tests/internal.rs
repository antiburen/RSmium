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
