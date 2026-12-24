//! Lo antiguo que Chrome conserva en la ventana (`webkitURL`, `styleMedia`, `external`,
//! `initTextEvent`...) y `location.ancestorOrigins` con su `DOMStringList`, con las formas y los
//! valores de Chrome 159.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::WindowOptions;

/// Forma de un descriptor, como se escribe en las pruebas de abajo.
const DESCRIBE: &str = r#"
    const d = (o, k) => {
        const x = Object.getOwnPropertyDescriptor(o, k);
        if (!x) return 'no';
        return (x.get ? 'acc' : 'data') + (x.enumerable ? ' e' : '') + (x.configurable ? ' c' : '') + (x.set ? ' set' : '') + (x.writable ? ' w' : '');
    };
"#;

#[test]
fn webkit_aliases_are_the_same_interfaces() {
    let (mut w, _) = window();
    check(
        &mut w,
        &[
            DESCRIBE,
            r#"
        eq(webkitURL, URL); eq(webkitURL.name, 'URL'); eq(d(window, 'webkitURL'), 'data c w');
        eq(WebKitMutationObserver, MutationObserver); eq(d(window, 'WebKitMutationObserver'), 'data c w');
        const o = new WebKitMutationObserver(() => {});
        o.observe(document.body, { childList: true });
        document.body.append('x');
        eq(o.takeRecords().length, 1);
        "#,
        ]
        .concat(),
    );
}

#[test]
fn style_media_asks_the_host_like_match_media() {
    let (mut w, shared) = window();
    // El anfitrion de prueba solo cumple las consultas de esta lista.
    shared.media.borrow_mut().extend(["screen".to_string(), "undefined".to_string()]);
    check(
        &mut w,
        &[
            DESCRIBE,
            r#"
        eq(d(window, 'styleMedia'), 'acc e c'); eq(styleMedia, styleMedia);
        eq(Object.prototype.toString.call(styleMedia), '[object StyleMedia]'); eq(typeof StyleMedia, 'undefined');
        eq(styleMedia.type, 'screen'); eq(styleMedia.matchMedium.length, 0);
        // Sin argumento y con `undefined` la consulta es "undefined"; `null`, "null".
        eq([[], [undefined], [null], ['screen'], ['print']].map(a => styleMedia.matchMedium(...a)).join(), 'true,true,false,true,false');
        const p = Object.getPrototypeOf(styleMedia);
        throws(() => p.matchMedium.call({}), 'TypeError');
        throws(() => Object.getOwnPropertyDescriptor(p, 'type').get.call({}), 'TypeError');
        throws(() => Object.getOwnPropertyDescriptor(window, 'styleMedia').get.call({}), 'TypeError');
        "#,
        ]
        .concat(),
    );
}

#[test]
fn external_and_offscreen_buffering_are_replaceable() {
    let (mut w, _) = window();
    check(
        &mut w,
        &[
            DESCRIBE,
            r#"
        eq(d(window, 'external'), 'acc e c set'); eq(d(window, 'External'), 'data c w'); eq(external, window.external);
        eq(String(external), '[object External]'); eq(external.constructor, External);
        eq(external.AddSearchProvider.length, 0); eq(external.IsSearchProviderInstalled.length, 0);
        eq(external.AddSearchProvider('x'), undefined); eq(external.IsSearchProviderInstalled('x', 1), undefined);
        throws(() => new External(), 'TypeError');
        throws(() => External.prototype.AddSearchProvider.call({}), 'TypeError');
        eq(d(window, 'offscreenBuffering'), 'acc c set'); eq(offscreenBuffering, true);
        eq(Object.getOwnPropertyDescriptor(window, 'external').set.name, 'set external');
        external = 7; eq(external, 7); eq(d(window, 'external'), 'data e c w');
        offscreenBuffering = 8; eq(offscreenBuffering, 8); eq(d(window, 'offscreenBuffering'), 'data e c w');
        "#,
        ]
        .concat(),
    );
}

#[test]
fn text_event_and_its_init() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        for (const n of ['TextEvent', 'textevent', 'TEXTEVENT']) assert(document.createEvent(n) instanceof TextEvent, n);
        throws(() => document.createEvent('TextEvents'), 'NotSupportedError');
        throws(() => new TextEvent('x'), 'TypeError');
        eq(Object.getPrototypeOf(TextEvent.prototype), UIEvent.prototype);
        const e = document.createEvent('TextEvent');
        const shot = () => JSON.stringify([e.type, e.data, e.bubbles, e.cancelable, e.view === null ? null : e.view === window, e.detail, e.which]);
        eq(shot(), '["","",false,false,null,0,0]');
        eq(e.initTextEvent.length, 1);
        throws(() => e.initTextEvent(), 'TypeError');
        e.initTextEvent('x', 1, '', undefined); eq(shot(), '["x","undefined",true,false,null,0,0]');
        e.initUIEvent('p', false, false, window, 5);
        e.initTextEvent('y', false, true, window, null); eq(shot(), '["y","null",false,true,true,0,0]');
        throws(() => e.initTextEvent('z', false, false, {}, 'u'), 'TypeError'); eq(e.type, 'y');
        let seen;
        addEventListener('a', ev => { ev.initTextEvent('b', false, false, null, 'dos'); seen = ev.type + ' ' + ev.data; });
        e.initTextEvent('a', true, true, null, 'uno'); dispatchEvent(e); eq(seen, 'a uno');
        throws(() => TextEvent.prototype.initTextEvent.call(new Event('x'), 'y'), 'TypeError');
        throws(() => Object.getOwnPropertyDescriptor(TextEvent.prototype, 'data').get.call(new Event('x')), 'TypeError');
        "#,
    );
}

#[test]
fn nombres_y_funciones_de_antes() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        eq(webkitRequestAnimationFrame.name, 'webkitRequestAnimationFrame');
        eq(webkitRequestAnimationFrame.length, 1);
        eq(webkitCancelAnimationFrame.name, 'webkitCancelAnimationFrame');
        assert(webkitRequestAnimationFrame !== requestAnimationFrame);
        eq(typeof webkitRequestAnimationFrame(() => {}), 'number');
        throws(() => webkitRequestAnimationFrame(), 'TypeError');
        eq(captureEvents(), undefined); eq(releaseEvents(), undefined);
        eq(captureEvents.length, 0); eq(captureEvents.name, 'captureEvents');
        // En un evento creado por la pagina, `which` es `keyCode`, sin mirar `charCode`.
        eq(new KeyboardEvent('keypress', { keyCode: 13, charCode: 1 }).which, 13);
        eq(new KeyboardEvent('keypress', { charCode: 97 }).which, 0);
        for (const n of ['PopStateEvent', 'ErrorEvent', 'PageTransitionEvent', 'ProgressEvent']) throws(() => document.createEvent(n), 'NotSupportedError');
        "#,
    );
}

/// Los origenes los da el integrador; la lista es siempre la misma y es la `DOMStringList` de la
/// plataforma. Un marco en blanco ve ademas el de quien lo contiene, y al quitarlo su `location`
/// da una lista vacia.
#[test]
fn location_ancestor_origins() {
    let ancestors = vec!["null".to_string(), "https://a.test".to_string()];
    let opts = WindowOptions { url: "https://example.test/".into(), ancestor_origins: ancestors, frame_depth: 2, ..Default::default() };
    let (mut w, _) = window_with("<!DOCTYPE html><body></body>", opts);
    check(
        &mut w,
        &[
            DESCRIBE,
            r#"
        const l = location.ancestorOrigins;
        eq(Object.prototype.toString.call(l), '[object DOMStringList]'); assert(l instanceof DOMStringList);
        eq(location.ancestorOrigins, l);
        eq([...l].join(), 'null,https://a.test'); eq(l.length, 2); eq(Object.keys(l).join(), '0,1');
        eq(l[1], 'https://a.test'); eq(l.item(0), 'null'); eq(l.item(2), null); eq(l.item(-1), null); eq(l.item('1'), 'https://a.test');
        eq(l.contains('https://a.test'), true); eq(l.contains('https://b.test'), false);
        throws(() => l.item(), 'TypeError'); throws(() => l.contains(), 'TypeError');
        l[0] = 'x'; eq(l[0], 'null');
        const p = DOMStringList.prototype;
        eq(d(window, 'DOMStringList'), 'data c w'); eq(d(p, 'length'), 'acc e c'); eq(d(p, 'item'), 'data e c w'); eq(d(p, 'contains'), 'data e c w');
        eq(p[Symbol.iterator], Array.prototype[Symbol.iterator]); eq(d(p, Symbol.iterator), 'data c w');
        assert(String(p.item).includes('[native code]'));
        throws(() => new DOMStringList(), 'TypeError'); throws(() => p.item.call({}, 0), 'TypeError');

        const f = document.createElement('iframe'); document.body.append(f);
        const inner = f.contentWindow.location, seen = inner.ancestorOrigins;
        eq([...seen].join(), 'https://example.test,null,https://a.test');
        f.remove();
        eq(seen.length, 3); eq(inner.ancestorOrigins.length, 0);
        "#,
        ]
        .concat(),
    );
}

#[test]
fn a_top_window_has_no_ancestors() {
    let (mut w, _) = window();
    check(&mut w, "eq(location.ancestorOrigins.length, 0); eq(location.ancestorOrigins.item(0), null);");
}
