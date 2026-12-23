//! Lo que se ve de una ventana de otro origen, `document.domain` y `Origin`.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::{FrameTree, WindowOptions};

fn at(url: &str) -> WindowOptions {
    WindowOptions { url: url.into(), ..Default::default() }
}

/// Un marco de primer nivel: su padre tiene tres marcos, el primero este mismo.
#[test]
fn a_cross_origin_window_shows_only_what_the_standard_allows() {
    let (mut w, _) = window_with("<!DOCTYPE html><html><body></body></html>", WindowOptions { frame_depth: 1, ..at("https://hijo.test/") });
    let names = ["", "caja", "open"].map(String::from).to_vec();
    w.set_frame_tree(FrameTree {
        self_index: 0,
        top: names.clone(),
        parent: names,
        children: Vec::new(),
        same_top: None,
        same_parent: None,
        same_siblings: Vec::new(),
        same_children: Vec::new(),
        same_grandchildren: Vec::new(),
    });
    check(
        &mut w,
        r#"
        const w = parent, l = w.location;
        const symbols = 'then,Symbol(Symbol.toStringTag),Symbol(Symbol.hasInstance),Symbol(Symbol.isConcatSpreadable)';
        const d = (o, n) => Object.getOwnPropertyDescriptor(o, n);
        // Ni lo que la pagina ponga en los prototipos cambia lo que se ve.
        Object.prototype.get = () => { throw new Error('contaminado'); };
        Object.prototype.value = 5;
        for (const o of [w, l]) {
            eq(Object.getPrototypeOf(o), null);
            eq(Object.isExtensible(o), true);
            eq(Reflect.preventExtensions(o), false);
            throws(() => Object.preventExtensions(o), 'TypeError');
            eq(Reflect.setPrototypeOf(o, {}), false);
            eq(Reflect.setPrototypeOf(o, null), true);
            throws(() => o.__proto__, 'SecurityError');
            eq(o.then, undefined);
            eq(o[Symbol.toStringTag], undefined);
            eq(Object.prototype.toString.call(o), '[object Object]');
            throws(() => structuredClone(o), 'DataCloneError');
        }
        const refused = (o, k) => {
            throws(() => o[k], 'SecurityError', 'leer ' + k);
            throws(() => d(o, k), 'SecurityError', 'descriptor ' + k);
            throws(() => k in o, 'SecurityError', 'in ' + k);
            throws(() => Object.prototype.hasOwnProperty.call(o, k), 'SecurityError', 'own ' + k);
            throws(() => { 'use strict'; o[k] = 1; }, 'SecurityError', 'escribir ' + k);
            throws(() => { delete o[k]; }, 'SecurityError', 'borrar ' + k);
            throws(() => Object.defineProperty(o, k, { __proto__: null, value: 1 }), 'SecurityError', 'definir ' + k);
        };
        for (const k of ['document', 'alert', 'name', 'frameElement', 'history', 'localStorage', 'nada', '3', 'addEventListener']) refused(w, k);
        for (const k of ['href', 'assign', 'reload', 'origin', 'host', 'pathname', 'toString', 'nada']) {
            throws(() => l[k], 'SecurityError', 'location.' + k);
        }
        for (const k of ['assign', 'reload', 'origin', 'nada']) refused(l, k);
        for (const k of ['focus', 'closed', 'length', 'postMessage']) throws(() => { w[k] = 1; }, 'SecurityError', k);

        eq(Reflect.ownKeys(w).map(String).join(), '0,1,2,window,self,location,close,closed,focus,blur,frames,length,top,opener,parent,postMessage,' + symbols);
        eq(Reflect.ownKeys(l).map(String).join(), 'href,replace,' + symbols);
        eq(Object.keys(w).join(), '0,1,2');
        eq(w.window, w); eq(w.self, w); eq(w.frames, w); eq(w.top, w); eq(w.parent, w);
        eq(w.closed, false); eq(w.opener, null); eq(w.length, 3);
        eq(w.location, l);
        for (const n of ['close', 'focus', 'blur', 'postMessage']) {
            const x = d(w, n);
            eq([x.writable, x.enumerable, x.configurable].join(), 'false,false,true', n);
            eq(x.value.name, n);
            eq(x.value, w[n]);
        }
        // Lo que se entrega es una copia: tocarla no cambia el objeto.
        d(w, 'close').value = 5;
        eq(typeof w.close, 'function');
        eq(w.postMessage.length, 1);
        throws(() => w.postMessage(), 'TypeError');
        eq(d(w, 'window').get.name, 'get window');
        eq(d(w, 'window').get, d(w, 'window').get);
        eq(d(w, 'location').set.name, 'set location');
        eq(d(l, 'href').get, undefined);
        eq(d(l, 'href').set.name, 'set href');
        eq(d(l, 'replace').value.length, 1);
        // El suyo es el; los demas, por posicion o por nombre, son la misma referencia; un marco
        // llamado como algo de `Window` que no es de la lista tambien se encuentra.
        eq(d(w, '0').value, window);
        eq(d(w, '1').enumerable, true);
        eq(w.caja, w[1]);
        eq(d(w, 'caja').enumerable, false);
        eq(w.open, w[2]);
        eq(w.caja.parent, w);
        eq(w.caja.top, w);
        eq(w.caja.length, 0);
        l.href = '/a'; l.replace('/b'); w.location = '/c';
        throws(() => Origin.from(w), 'TypeError');
        throws(() => Origin.from(l), 'TypeError');
        delete Object.prototype.get;
        delete Object.prototype.value;
        "#,
    );
}

#[test]
fn document_domain_accepts_only_suffixes_of_its_own_and_relaxes_nothing() {
    let (mut w, _) = window_with("<!DOCTYPE html><html><body></body></html>", at("https://a.b.example.com:8443/x"));
    check(
        &mut w,
        r#"
        eq(document.domain, 'a.b.example.com');
        for (const v of ['a.b.example.com', 'b.example.com', 'example.com', 'EXAMPLE.com']) document.domain = v;
        eq(document.domain, 'a.b.example.com');
        eq(origin, 'https://a.b.example.com:8443');
        for (const v of ['com', 'other.com', 'xample.com', 'a.a.b.example.com', '', '.example.com', 'example.com/x', 'example.com:8443']) {
            throws(() => { document.domain = v; }, 'SecurityError', v);
        }
        throws(() => { new DOMParser().parseFromString('', 'text/html').domain = 'example.com'; }, 'SecurityError');
        "#,
    );
    let (mut w, _) = window_with("<!DOCTYPE html><html><body></body></html>", at("http://127.0.0.1/"));
    check(&mut w, "document.domain = '127.0.0.1'; throws(() => { document.domain = '0.0.1'; }, 'SecurityError');");
    let (mut w, _) = window_with("<!DOCTYPE html><html><body></body></html>", WindowOptions { origin: Some("null".into()), ..at("https://example.com/") });
    check(&mut w, "eq(document.domain, ''); throws(() => { document.domain = 'example.com'; }, 'SecurityError');");
}

#[test]
fn origin_compares_origins_without_serializing_them() {
    let (mut w, _) = window_with("<!DOCTYPE html><html><body></body></html>", at("https://www.example.com/dir/"));
    check(
        &mut w,
        r#"
        const from = v => Origin.from(v);
        const own = from('https://www.example.com');
        eq(own.opaque, false);
        eq(Object.prototype.toString.call(own), '[object Origin]');
        for (const v of [window, globalThis, new URL('https://www.example.com/a?b'), 'blob:https://www.example.com/id', from(location.href)]) {
            eq(from(v).isSameOrigin(own), true, String(v));
        }
        const a = document.createElement('a'), area = document.createElement('area');
        const svg = document.createElementNS('http://www.w3.org/2000/svg', 'a');
        for (const e of [a, area, svg]) throws(() => from(e), 'TypeError', 'sin href ' + e.localName);
        a.href = 'relativa'; area.href = '/otra'; svg.setAttributeNS('http://www.w3.org/1999/xlink', 'xlink:href', '#x');
        for (const e of [a, area, svg]) eq(from(e).isSameOrigin(own), true);
        const f = document.createElement('iframe');
        document.body.appendChild(f);
        eq(from(f.contentWindow).isSameOrigin(own), true);
        for (const v of [null, undefined, 1, true, {}, Origin, location, document.body, 'sin-esquema', '', new MessageEvent('message', { origin: 'https://www.example.com' })]) {
            throws(() => from(v), 'TypeError', 'from ' + String(v));
        }
        const sub = from('https://static.example.com'), other = from('https://example.org'), plain = from('http://www.example.com');
        eq([own.isSameOrigin(sub), own.isSameSite(sub), own.isSameSite(other), own.isSameSite(plain)].join(), 'false,true,false,false');
        const x = new Origin(), y = new Origin();
        eq([x.opaque, x.isSameOrigin(x), x.isSameSite(x), x.isSameOrigin(y), x.isSameSite(y)].join(), 'true,true,true,false,false');
        const data = from('data:text/plain,x');
        eq([data.opaque, data.isSameOrigin(data), from(data).isSameOrigin(data), from('data:text/plain,x').isSameOrigin(data)].join(), 'true,true,true,false');
        throws(() => own.isSameOrigin('https://www.example.com'), 'TypeError', 'texto');
        throws(() => Origin(), 'TypeError', 'sin new');
        globalThis.recibidos = [];
        onmessage = e => recibidos.push(from(e).isSameOrigin(own));
        postMessage('hola', '*');
        "#,
    );
    w.run_tasks(10);
    assert_eq!(js(&mut w, "recibidos.join()"), "true");
}

#[test]
fn a_javascript_url_never_reaches_a_cross_origin_window() {
    const ALL: &str = r#"window.log = [];
        document.body.innerHTML = '<a id=a></a><form id=f></form>';
        const url = "javascript:log.push('corre')";
        const go = (w, name) => {
            if (w) { w.location = url; w.location.href = url; w.location.replace(url); }
            const a = document.getElementById('a'); a.target = name; a.href = url; a.click();
            const f = document.getElementById('f'); f.target = name; f.action = url; f.submit();
            window.open(url, name);
        };"#;
    // Un marco de otro origen, y desde un marco, quien lo contiene siendo de otro origen.
    let (mut top, sh) = window();
    js(
        &mut top,
        &format!(
            "{ALL} const m = document.createElement('iframe'); m.name = 'o'; m.src = 'https://other.test/'; document.body.appendChild(m); go(frames[0], 'o'); 1"
        ),
    );
    let (mut child, sh2) = window_with("<!DOCTYPE html><body></body>", WindowOptions { frame_depth: 1, ..at("https://hijo.test/") });
    js(&mut child, &format!("{ALL} go(parent, '_parent'); go(null, '_top'); 1"));
    for (w, sh) in [(&mut top, sh), (&mut child, sh2)] {
        w.run_tasks(100);
        assert_eq!(js(w, "log.join()"), "");
        assert!(sh.navigations.borrow().is_empty() && sh.window_navigations.borrow().is_empty(), "{:?}", sh.window_navigations.borrow());
        // Una direccion normal si sale hacia el navegador.
        js(w, "(frames[0] || parent).location = 'https://other.test/dos'; 1");
        assert_eq!(*sh.window_navigations.borrow(), ["https://other.test/dos"]);
    }
}
