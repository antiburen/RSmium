//! Fase 5: Window y CSSOM.

mod common;
use common::*;
use rsm_webapi::*;

#[test]
fn location_e_historial() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        eq(location.href, 'https://example.test/dir/page.html'); eq(location.origin, 'https://example.test'); eq(location.pathname, '/dir/page.html');
        eq(String(location), location.href);
        window.hc = 0; addEventListener('hashchange', e => { hc++; window.hcNew = e.newURL; });
        location.hash = 'sec'; eq(location.hash, '#sec');
        history.pushState({ a: 1 }, '', '?p=1'); eq(location.search, '?p=1'); eq(history.state.a, 1);
        history.replaceState(null, '', 'otra.html'); eq(location.pathname, '/dir/otra.html');
        throws(() => history.pushState(null, '', 'https://otro.test/'), 'SecurityError');
        location.assign('/fuera');
        "#,
    );
    w.run_tasks(10);
    assert_eq!(js(&mut w, "hc + ':' + hcNew"), "1:https://example.test/dir/page.html#sec");
    let nav = sh.navigations.borrow();
    assert_eq!(nav.last().map(|n| n.url.as_str()), Some("https://example.test/fuera"));
    assert_eq!(sh.history.borrow().len(), 3);
}

#[test]
fn antihuellas() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        eq(navigator.userAgent.indexOf('Windows NT 10.0') > 0, true); eq(navigator.hardwareConcurrency, 4); eq(navigator.platform, 'Win32');
        eq(navigator.plugins.length, 0); eq(navigator.mimeTypes.length, 0); eq(navigator.webdriver, false); eq(navigator.language, 'en-US');
        eq('deviceMemory' in navigator, false); eq('getBattery' in navigator, false); eq('connection' in navigator, false);
        eq('mediaDevices' in navigator, false); eq('geolocation' in navigator, false); eq('clipboard' in navigator, false); eq('serviceWorker' in navigator, false);
        eq('userAgentData' in navigator, false); eq('sendBeacon' in navigator, false);
        eq(screen.width % 100, 0); eq(screen.colorDepth, 24); eq(devicePixelRatio, 1);
        const t = performance.now(); eq(Math.round(t * 10) / 10, t, 'resolucion reducida');
        eq('WebSocket' in window, false); eq('Worker' in window, false); eq('indexedDB' in window, false); eq('caches' in window, false);
        eq('customElements' in window, false); eq('ShadowRoot' in window, false); eq('Audio' in window, false); eq('RTCPeerConnection' in window, false);
        eq('CanvasRenderingContext2D' in window, false); eq('WebGLRenderingContext' in window, false); eq('Notification' in window, false);
        "#,
    );
}

#[test]
fn utilidades_globales() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        eq(btoa('hola'), 'aG9sYQ=='); eq(atob('aG9s YQ=='), 'hola'); throws(() => btoa('ñ€'), 'InvalidCharacterError'); throws(() => atob('*'), 'InvalidCharacterError');
        const a = new Uint8Array(16); crypto.getRandomValues(a); assert(a.some(x => x !== 0));
        throws(() => crypto.getRandomValues(new Float32Array(2)), 'TypeMismatchError');
        throws(() => crypto.getRandomValues(new Uint8Array(70000)), 'QuotaExceededError');
        assert(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(crypto.randomUUID()));
        alert('aviso'); eq(confirm('?'), true); eq(prompt('n', 'x'), 'x!');
        console.log('valor %d y %s', 42, 'texto', { a: [1, 2] });
        performance.mark('m1'); const m = performance.measure('med', 'm1'); eq(m.entryType, 'measure'); eq(performance.getEntriesByType('mark').length, 1);
        window.dig = crypto.subtle.digest('SHA-256', new Uint8Array([1])).then(b => b.byteLength);
        "#,
    );
    assert_eq!(sh.alerts.borrow().as_slice(), ["aviso"]);
    let logs: Vec<String> = sh.console.borrow().iter().map(|c| c.1.clone()).collect();
    assert!(logs.iter().any(|l| l == "valor 42 y texto {a: [1, 2]}"), "{logs:?}");
    check(&mut w, "dig.then(n => window.digLen = n);");
    assert_eq!(js(&mut w, "digLen"), "32");
}

#[test]
fn estilos_y_geometria() {
    let (mut w, sh) = window();
    sh.rects.borrow_mut().push(("caja".into(), Rect { x: 10.0, y: 20.0, width: 100.0, height: 50.0 }));
    sh.media.borrow_mut().push("(min-width: 600px)".into());
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<div id=caja style="color: red; margin-top: 3px">x</div>';
        const d = document.getElementById('caja');
        eq(d.style.color, 'rgb(255, 0, 0)'); eq(d.style.marginTop, '3px'); d.style.backgroundColor = 'blue';
        assert(d.getAttribute('style').indexOf('background-color') >= 0);
        d.style.setProperty('--var', '5'); eq(d.style.getPropertyValue('--var'), '5');
        d.style.removeProperty('color'); eq(d.style.color, '');
        d.style.cssText = 'width: 10px'; eq(d.style.length, 1); eq(d.style[0], 'width');
        const r = d.getBoundingClientRect(); eq(r.x, 10); eq(r.bottom, 70); eq(r.width, 100);
        eq(d.getClientRects().length, 1); eq(d.getClientRects()[0].top, 20);
        const mq = matchMedia('(min-width: 600px)'); eq(mq.matches, true); eq(matchMedia('print').matches, false);
        eq(getComputedStyle(d).getPropertyValue('color'), '');
        eq(document.styleSheets.length, 0);
        window.ro = []; new ResizeObserver(es => es.forEach(e => ro.push(e.target.id + ':' + e.contentRect.width + ':' + e.borderBoxSize[0].inlineSize))).observe(d);
        window.io = []; const obs = new IntersectionObserver(es => es.forEach(e => io.push(e.isIntersecting + ':' + e.intersectionRatio)), { threshold: [0, 1] }); obs.observe(d);
        throws(() => new IntersectionObserver(() => {}, { threshold: 2 }), 'RangeError');
        "#,
    );
    w.run_resize_observers();
    w.run_resize_observers();
    w.run_intersection_observers();
    w.run_intersection_observers();
    assert_eq!(js(&mut w, "ro.join() + '|' + io.join()"), "caja:100:100|true:1");
    sh.rects.borrow_mut()[0].1.y = 2000.0;
    w.run_intersection_observers();
    assert_eq!(js(&mut w, "io.join()"), "true:1,false:0");
}

#[test]
fn foco() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<input id=a><input id=b><span id=s>x</span>';
        window.log = [];
        const a = document.getElementById('a'), b = document.getElementById('b');
        a.addEventListener('focus', () => log.push('fa')); a.addEventListener('blur', e => log.push('ba:' + e.relatedTarget.id));
        document.body.addEventListener('focusin', e => log.push('in:' + e.target.id));
        a.focus(); eq(document.activeElement, a); b.focus(); eq(document.activeElement, b);
        document.getElementById('s').focus(); eq(document.activeElement, b, 'span no enfocable');
        b.remove(); eq(document.activeElement, document.body);
        eq(log.join(), 'fa,in:a,ba:b,in:b');
        "#,
    );
    assert!(sh.focus.borrow().is_none());
}
