//! API pequenas: elementos con nombre en la ventana, rendimiento, fuentes, balizas y viewport.

mod common;
use common::*;
use rsm_webapi::WindowOptions;

#[test]
fn elementos_con_nombre_en_la_ventana() {
    let (mut w, _) = window_with(
        r#"<!DOCTYPE html><body><div id=caja></div><img name=foto><div id=alert></div><div id=addEventListener></div><form name=f></form></body>"#,
        WindowOptions { url: "https://example.test/".into(), ..Default::default() },
    );
    check(
        &mut w,
        r#"
        eq(caja, document.getElementById('caja'));
        eq(window.foto.localName, 'img');
        eq(typeof alert, 'function', 'los globales reales ganan');
        eq(window.addEventListener.localName, 'div', 'antes que EventTarget.prototype, como el estandar');
        assert('caja' in window);
        assert(!Object.keys(window).includes('caja'));
        const d = document.createElement('div'); d.id = 'nueva'; document.body.appendChild(d);
        eq(window.nueva, d);
        d.remove();
        eq(window.nueva, undefined);
        window.caja = 5; eq(caja, 5, 'una asignacion la tapa');
        eq(typeof noexiste, 'undefined');
        "#,
    );
}

#[test]
fn observador_de_rendimiento() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        assert(PerformanceObserver.supportedEntryTypes.includes('mark'));
        window.got = [];
        const o = new PerformanceObserver((list, obs) => { got.push(...list.getEntries().map(e => e.entryType + ':' + e.name)); eq(obs, o); });
        o.observe({ type: 'mark' });
        performance.mark('a');
        performance.measure('m');
        const nav = performance.getEntriesByType('navigation');
        eq(nav.length, 1); eq(nav[0].type, 'navigate');
        const o2 = new PerformanceObserver(() => {});
        o2.observe({ type: 'navigation', buffered: true });
        eq(o2.takeRecords().length, 1);
        o2.disconnect();
        throws(() => o.observe({}), 'TypeError');
        "#,
    );
    assert_eq!(js(&mut w, "got.join()"), "mark:a");
}

#[test]
fn fuentes_balizas_y_viewport() {
    let (mut w, s) = window();
    check(
        &mut w,
        r#"
        assert(document.fonts instanceof EventTarget);
        eq(document.fonts, document.fonts);
        assert(document.fonts.ready instanceof Promise);
        eq(navigator.sendBeacon('/log', 'datos'), true);
        throws(() => navigator.sendBeacon('ftp://x/'), 'TypeError');
        eq(navigator.sendBeacon('/grande', 'x'.repeat(70000)), false);
        eq(visualViewport.scale, 1);
        eq(visualViewport.width, innerWidth);
        eq(visualViewport.offsetTop, 0);
        "#,
    );
    let n = s.fetches.borrow().iter().filter(|r| r.1.method == "POST" && r.1.url.ends_with("/log") && r.1.keepalive).count();
    assert_eq!(n, 1);
    w.fire_load();
    assert_eq!(js(&mut w, "document.fonts.status"), "loaded");
    assert_eq!(js(&mut w, "let r; document.fonts.ready.then(f => window.r = f === document.fonts); 1"), "1");
    assert_eq!(js(&mut w, "String(window.r)"), "true");
}
