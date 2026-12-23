//! Fase 5: Window y CSSOM.
#![forbid(unsafe_code)]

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
fn window_status_se_guarda_como_texto() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        eq(status, ''); eq('status' in window, true);
        window.status = 'cargando'; eq(status, 'cargando');
        status = 5; eq(status, '5');
        const d = Object.getOwnPropertyDescriptor(window, 'status');
        eq(typeof d.get, 'function'); eq(typeof d.set, 'function'); eq(d.enumerable, true);
        const f = document.createElement('iframe'); document.body.appendChild(f);
        eq(f.contentWindow.status, '', 'cada ventana la suya');
        "#,
    );
}

/// El `vendor` vacio (RSmium no dice ser de Google, aunque anuncie el agente de Chrome), las
/// barras de la ventana y `navigator.userActivation`, que sigue a los gestos de verdad del usuario.
#[test]
fn vendor_barras_y_activacion() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        eq(navigator.vendor, '');
        for (const b of ['locationbar', 'menubar', 'personalbar', 'scrollbars', 'statusbar', 'toolbar']) {
          eq(window[b] instanceof BarProp, true, b); eq(window[b].visible, true, b); eq(window[b] === window[b], true, b);
        }
        const ua = navigator.userActivation;
        eq(ua instanceof UserActivation, true); eq(ua === navigator.userActivation, true);
        eq(ua.hasBeenActive, false); eq(ua.isActive, false);
        document.body.click();
        eq(ua.hasBeenActive, false, 'un clic del script no activa');
        window.durante = null;
        addEventListener('click', () => { durante = navigator.userActivation.isActive; });
        "#,
    );
    let click = TrustedEvent::Mouse { kind: "click".into(), data: MouseData { client_x: 1.0, client_y: 1.0, detail: 1, ..Default::default() } };
    w.dispatch_event(None, click);
    assert_eq!(js(&mut w, "[durante, navigator.userActivation.hasBeenActive, navigator.userActivation.isActive].join('|')"), "true|true|true");
}

/// Activacion transitoria como Chrome: tras un gesto de verdad dura un rato (tambien fuera del
/// evento) y la mira lo que exige un gesto; `window.open` la gasta, la persistente sigue.
#[test]
fn activacion_transitoria_y_window_open() {
    let (mut w, sh) = window();
    js(&mut w, "window.open('/sin-gesto')");
    let click = TrustedEvent::Mouse { kind: "click".into(), data: MouseData { client_x: 1.0, client_y: 1.0, detail: 1, ..Default::default() } };
    w.dispatch_event(None, click);
    // Ya fuera del evento: la activacion sigue y la primera ventana cuenta como gesto.
    js(&mut w, "window.open('/primera'); window.open('/segunda')");
    let estado = js(&mut w, "[navigator.userActivation.isActive, navigator.userActivation.hasBeenActive].join('|')");
    assert_eq!(estado, "false|true", "window.open gasta la transitoria, no la persistente");
    let gestos: Vec<(String, bool)> = sh.navigations.borrow().iter().map(|n| (n.url.rsplit('/').next().unwrap().to_string(), n.user_gesture)).collect();
    assert_eq!(gestos, [("sin-gesto".into(), false), ("primera".into(), true), ("segunda".into(), false)]);
}

/// La activacion transitoria caduca a los 5 s del gesto, como en Chrome; la persistente sigue.
#[test]
fn activacion_transitoria_caduca() {
    let (mut w, sh) = window();
    let click = TrustedEvent::Mouse { kind: "click".into(), data: MouseData { client_x: 1.0, client_y: 1.0, detail: 1, ..Default::default() } };
    w.dispatch_event(None, click);
    w.age_user_activation(std::time::Duration::from_millis(4900));
    assert_eq!(js(&mut w, "navigator.userActivation.isActive"), "true");
    w.age_user_activation(std::time::Duration::from_millis(200));
    assert_eq!(js(&mut w, "[navigator.userActivation.isActive, navigator.userActivation.hasBeenActive].join('|')"), "false|true");
    js(&mut w, "window.open('/tarde')");
    assert_eq!(sh.navigations.borrow().iter().map(|n| n.user_gesture).collect::<Vec<_>>(), [false]);
}

/// Con el visor de PDF, `navigator` anuncia la lista fija de HTML: cinco `Plugin` y dos
/// `MimeType`, siempre los mismos objetos; sin el, listas vacias.
#[test]
fn pdf_viewer_plugins() {
    let opts = WindowOptions { url: "https://example.test/".into(), pdf_viewer: true, ..Default::default() };
    let (mut w, _) = window_with("<!DOCTYPE html><body>", opts);
    check(
        &mut w,
        r#"
        eq(navigator.pdfViewerEnabled, true);
        const p = navigator.plugins, m = navigator.mimeTypes;
        eq(p.length, 5); eq(m.length, 2);
        eq(Array.from(p, x => x.name).join('|'), 'PDF Viewer|Chrome PDF Viewer|Chromium PDF Viewer|Microsoft Edge PDF Viewer|WebKit built-in PDF');
        eq(p[0], p.item(0)); eq(p[4], p.namedItem('WebKit built-in PDF')); eq(p['Chrome PDF Viewer'], p[1]); eq(p[5], undefined); eq(p.item(5), null);
        eq(p.namedItem('Flash'), null); eq(p === navigator.plugins, true);
        eq([...p].length, 5); eq([...m].map(x => x.type).join(), 'application/pdf,text/pdf'); eq([...p[0]].length, 2);
        for (const C of [PluginArray, MimeTypeArray, Plugin]) eq(C.prototype[Symbol.iterator], Array.prototype.values);
        eq(p[0] instanceof Plugin, true); eq(m[0] instanceof MimeType, true); eq(p instanceof PluginArray, true);
        eq(p[2].description, 'Portable Document Format'); eq(p[2].filename, 'internal-pdf-viewer'); eq(p[2].length, 2);
        eq(p[3][0], m[0]); eq(p[3].namedItem('text/pdf'), m[1]); eq(p[3]['application/pdf'], m[0]);
        eq(m[0].type, 'application/pdf'); eq(m[1].type, 'text/pdf'); eq(m[1].suffixes, 'pdf'); eq(m[1].description, 'Portable Document Format');
        eq(m[0].enabledPlugin, p[0]); eq(m.namedItem('text/pdf'), m[1]); eq(m['application/pdf'], m[0]);
        eq(Object.keys(p).join(), '0,1,2,3,4');
        throws(() => Object.getOwnPropertyDescriptor(Plugin.prototype, 'name').get.call({}), 'TypeError');
        "#,
    );
    let (mut w, _) = window();
    check(
        &mut w,
        "eq(navigator.pdfViewerEnabled, false); eq(navigator.plugins.length, 0); eq(navigator.mimeTypes[0], undefined); eq(navigator.plugins.namedItem('PDF Viewer'), null);",
    );
}

#[test]
fn antihuellas() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        eq(navigator.userAgent.indexOf('Windows NT 10.0') > 0, true); eq(navigator.hardwareConcurrency, 4); eq(navigator.platform, 'Win32');
        eq(navigator.plugins.length, 0); eq(navigator.mimeTypes.length, 0); eq(navigator.webdriver, false); eq(navigator.language, 'en-US');
        eq('deviceMemory' in navigator, false); eq('getBattery' in navigator, false); eq('connection' in navigator, true);
        eq('mediaDevices' in navigator, false); eq('geolocation' in navigator, false); eq('clipboard' in navigator, true); eq('serviceWorker' in navigator, false);
        eq('userAgentData' in navigator, false); eq('sendBeacon' in navigator, true);
        eq(screen.width % 100, 0); eq(screen.colorDepth, 24); eq(devicePixelRatio, 1);
        const t = performance.now(); eq(Math.round(t * 10) / 10, t, 'resolucion reducida');
        eq('WebSocket' in window, true); eq('EventSource' in window, true); eq('SharedWorker' in window, false); eq('indexedDB' in window, true); eq('caches' in window, true);
        eq('customElements' in window, true); eq('Audio' in window, true); eq('RTCPeerConnection' in window, false);
        eq('CanvasRenderingContext2D' in window, false); eq('WebGLRenderingContext' in window, true); eq(document.createElement('canvas').getContext('webgl'), null); eq('Notification' in window, true);
        "#,
    );
    // Sin que el proceso diga otra cosa: el agente generico y `window.chrome` segun su valor por defecto.
    assert_eq!(js(&mut w, "navigator.userAgent"), USER_AGENT);
    assert_eq!(js(&mut w, "'chrome' in window"), WINDOW_CHROME_DEFAULT.to_string());
}

/// `navigator.connection` como Chrome de escritorio: el mismo objeto, un `EventTarget` con
/// `effectiveType`, `rtt` (multiplo de 50 ms, hasta 3000), `downlink` (multiplo de 50 kbit/s, en
/// Mbit/s, hasta 10) y `saveData`, sin `type` ni `downlinkMax`. YouTube arranca su estimador de ancho de banda
/// con `downlink`: sin el no manda su estimacion al servidor de video y este no da video tras un
/// salto.
#[test]
fn network_information_like_chrome() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const c = navigator.connection;
        eq(c === navigator.connection, true); eq(c instanceof NetworkInformation, true); eq(c instanceof EventTarget, true);
        eq(['slow-2g', '2g', '3g', '4g'].includes(c.effectiveType), true);
        eq(typeof c.rtt, 'number'); eq(c.rtt % 50, 0); eq(c.rtt >= 0 && c.rtt <= 3000, true);
        eq(typeof c.downlink, 'number'); eq(c.downlink > 0 && c.downlink <= 10, true); eq(Math.abs(c.downlink * 20 - Math.round(c.downlink * 20)) < 1e-9, true);
        eq(c.saveData, false); eq('type' in c, false); eq('downlinkMax' in c, false); eq(c.onchange, null);
        eq(Object.getOwnPropertyNames(NetworkInformation.prototype).sort().join(), 'constructor,downlink,effectiveType,onchange,rtt,saveData');
        let t = ''; try { new NetworkInformation(); } catch (e) { t = e.name; } eq(t, 'TypeError');
        "#,
    );
}

/// apple.com/iphone se quedaba en blanco: sus scripts escuchan `screen.orientation`.
#[test]
fn orientacion_de_pantalla() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const o = screen.orientation; eq(o, screen.orientation); eq(o instanceof ScreenOrientation, true); eq(o instanceof EventTarget, true);
        eq(o.type, screen.width >= screen.height ? 'landscape-primary' : 'portrait-primary'); eq(o.angle, 0);
        o.addEventListener('change', () => {}); eq(o.onchange, null); eq(typeof o.unlock(), 'undefined'); eq(o.lock('portrait') instanceof Promise, true);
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
        eq(d.style.color, 'red'); eq(d.style.marginTop, '3px'); d.style.backgroundColor = 'blue';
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

#[test]
fn estado_de_controles_para_el_integrador() {
    let (mut w, _) =
        window_with("<input id=t value=a><input id=c type=checkbox><select id=s><option>x<option id=o>y</select><p id=p>", WindowOptions::default());
    let id = |w: &Window, id: &str| w.document().element_by_id(id).unwrap();
    assert_eq!(w.control_state(id(&w, "t")).unwrap().value, "a");
    assert!(w.control_state(id(&w, "p")).is_none());
    check(&mut w, "document.getElementById('t').value = 'b'; document.getElementById('c').checked = true; document.getElementById('s').value = 'y';");
    assert_eq!(w.control_state(id(&w, "t")).unwrap().value, "b");
    assert!(w.control_state(id(&w, "c")).unwrap().checked);
    let s = w.control_state(id(&w, "s")).unwrap();
    assert_eq!((s.value.as_str(), s.selected), ("y", vec![id(&w, "o")]));
}

#[test]
fn arbol_prestado_por_el_integrador() {
    let (mut w, _) = window_with("<p id=a>uno</p>", WindowOptions::default());
    // El integrador se queda con el arbol y lo lee sin pasar por la ventana.
    let mut tree = Tree::empty();
    w.swap_tree(&mut tree);
    let a = tree.get().element_by_id("a").unwrap();
    assert_eq!(tree.get().text_content(a), "uno");
    assert!(tree.parser().is_none());
    // Lo presta para una llamada y ve despues lo que cambio el script.
    w.swap_tree(&mut tree);
    check(&mut w, "document.getElementById('a').textContent = 'dos'; document.body.appendChild(document.createElement('b')).id = 'n';");
    w.swap_tree(&mut tree);
    assert_eq!(tree.get().text_content(a), "dos");
    assert!(tree.get().element_by_id("n").is_some());
    // Soltar la ventana sin el arbol no rompe nada: sus envoltorios apuntan a nodos ajenos.
    w.collect_garbage();
    drop(w);
    assert_eq!(tree.get().text_content(a), "dos");
}

#[test]
fn css_supports_escape_y_report_error() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        assert(CSS.supports('display', 'grid')); assert(!CSS.supports('display', 'rejilla')); assert(!CSS.supports('no-existe', '1px'));
        assert(CSS.supports('(display: flex)')); assert(CSS.supports('display: flex')); assert(!CSS.supports('(display: nada)'));
        assert(CSS.supports('(display: flex) and (color: red)')); assert(!CSS.supports('(display: flex) and (color: nada)'));
        assert(CSS.supports('(display: nada) or (color: red)')); assert(CSS.supports('not (display: nada)')); assert(CSS.supports('((display: flex))'));
        assert(CSS.supports('--mi-variable', 'lo que sea'));
        // Como en Chrome: `selector()`, y lo que queda sin cerrar al final se cierra solo.
        assert(CSS.supports('selector(:has(a))')); assert(CSS.supports('(display: flex')); assert(!CSS.supports('selector(::nada)')); assert(!CSS.supports('display: flex)'));
        eq(CSS.escape('a.b#c'), 'a\\.b\\#c'); eq(CSS.escape('1a'), '\\31 a'); eq(CSS.escape('-'), '\\-'); eq(CSS.escape('ñ_-x'), 'ñ_-x');
        window.visto = 0; addEventListener('error', e => { visto++; e.preventDefault(); }); reportError(new Error('avisado')); eq(visto, 1);
        "#,
    );
    assert!(errors(&sh).is_empty(), "{:?}", errors(&sh));
}

/// `load` y `pageshow` se avisan una vez, aunque la pagina vuelva a cargar recursos despues.
#[test]
fn load_se_dispara_una_vez() {
    let (mut w, _) = common::window();
    common::js(
        &mut w,
        "window.n = []; for (const t of ['load', 'pageshow']) addEventListener(t, () => n.push(t)); document.addEventListener('readystatechange', () => n.push(document.readyState)); 1",
    );
    w.fire_load();
    let first = common::js(&mut w, "n.join()");
    assert!(first.ends_with("load,pageshow"), "{first}");
    w.fire_load();
    assert_eq!(common::js(&mut w, "n.join()"), first);
}

/// `Intl` usa el idioma que anuncia `navigator.language` y la zona de `Date`.
#[test]
fn intl_coherente_con_navigator() {
    for (lang, number) in [("es-ES", "1234,5"), ("en-US", "1,234.5"), ("de-DE", "1.234,5"), ("ja-JP", "1,234.5")] {
        let opts = rsm_webapi::WindowOptions { languages: vec![lang.into()], ..Default::default() };
        let (mut w, _) = common::window_with("<!DOCTYPE html><p>x", opts);
        w.runtime().set_timezone_offset(0);
        assert_eq!(common::js(&mut w, "navigator.language"), lang);
        let used = common::js(&mut w, "new Intl.NumberFormat().resolvedOptions().locale");
        assert_eq!(used, if lang == "ja-JP" { "en-US" } else { lang });
        assert_eq!(common::js(&mut w, "(1234.5).toLocaleString()"), number);
        assert_eq!(common::js(&mut w, "new Intl.DateTimeFormat().resolvedOptions().timeZone"), "UTC");
    }
}

/// Con la pantalla y la ventana del navegador, `screen`, `outerWidth`, `screenX` y
/// `device-width` dicen lo mismo, en px CSS (fisicos entre `devicePixelRatio`), como Chrome. Antes
/// la ventana tenia el tamano del viewport (`outerHeight == innerHeight`) y la pantalla era el
/// viewport redondeado.
#[test]
fn pantalla_y_ventana_reales() {
    let (mut w, sh) = window();
    let r = |x, y, width, height| Rect { x, y, width, height };
    sh.viewport.set(Some(Viewport { width: 1280.0, height: 640.0, scroll_x: 0.0, scroll_y: 0.0, device_pixel_ratio: 1.5 }));
    sh.screen.set(Some(ScreenInfo { screen: r(0.0, 0.0, 2880.0, 1620.0), avail: r(0.0, 0.0, 2880.0, 1548.0), window: r(150.0, 75.0, 1950.0, 1200.0) }));
    check(
        &mut w,
        r#"
        eq(screen.width, 1920); eq(screen.height, 1080); eq(screen.availWidth, 1920); eq(screen.availHeight, 1032);
        eq(screen.availLeft, 0); eq(screen.availTop, 0); eq(screen.orientation.type, 'landscape-primary');
        eq(outerWidth, 1300); eq(outerHeight, 800); eq(screenX, 100); eq(screenY, 50); eq(screenLeft, 100); eq(screenTop, 50);
        eq(innerWidth, 1280); eq(innerHeight, 640); eq(outerHeight > innerHeight, true);
        "#,
    );
}

/// `deviceMemory` redondeado como Chrome: potencia de dos de MiB mas cercana, en GiB, entre 0,25 y 8.
#[test]
fn memoria_redondeada() {
    let gb = |mb: u64| approximated_device_memory(mb);
    assert_eq!(gb(16_236), 8.0);
    assert_eq!(gb(8_000), 8.0);
    assert_eq!(gb(5_000), 4.0);
    assert_eq!(gb(6_200), 8.0);
    assert_eq!(gb(3_900), 4.0);
    assert_eq!(gb(2_048), 2.0);
    assert_eq!(gb(1_500), 1.0);
    assert_eq!(gb(700), 0.5);
    assert_eq!(gb(100), 0.25);
    assert_eq!(gb(0), 0.25);
    assert_eq!(gb(u64::MAX), 8.0);
}

/// Registrar un objeto grande lo resume (como la vista previa de Chrome) en vez de recorrerlo
/// entero: `console.log` cuesta lo mismo sea cual sea su tamano. Algunos scripts lo miden para
/// adivinar si las herramientas de desarrollo estan abiertas.
#[test]
fn console_summarizes_large_values() {
    let (mut w, sh) = window();
    let reads = js(
        &mut w,
        r#"
        let reads = 0;
        const o = {}; for (let j = 0; j < 500; j++) o['k' + j] = j;
        const items = []; for (let i = 0; i < 5000; i++) items.push(o);
        // Se cuentan los elementos que se miran.
        const big = new Proxy(items, { getOwnPropertyDescriptor(t, k) { reads++; return Reflect.getOwnPropertyDescriptor(t, k); } });
        console.log(big);
        console.log({ uno: 1, dos: { a: 1, b: 2, c: 3, d: 4, e: 5, f: 6 } });
        reads
        "#,
    );
    let reads: usize = reads.parse().unwrap();
    assert!(reads <= 30, "elementos leidos: {reads}");
    let logs: Vec<String> = sh.console.borrow().iter().map(|c| c.1.clone()).collect();
    assert!(logs[0].len() < 2000 && logs[0].starts_with("[{k0: 0, k1: 1, k2: 2, k3: 3, k4: 4, ...}"), "{}", &logs[0][..200.min(logs[0].len())]);
    assert_eq!(logs[1], "{uno: 1, dos: {a: 1, b: 2, c: 3, d: 4, e: 5, ...}}");
}

/// Asignar `location` navega, como `location.href`, por cualquiera de sus nombres.
#[test]
fn asignar_location_navega() {
    let (mut w, sh) = window();
    js(&mut w, "location = '/a'; window.location = '/b'; self.location = '/c'; document.location = '/d'; new Document().location = '/nada'");
    let pedidas: Vec<String> = sh.navigations.borrow().iter().map(|n| n.url.rsplit('/').next().unwrap().to_string()).collect();
    assert_eq!(pedidas, ["a", "b", "c", "d"]);
    assert_eq!(js(&mut w, "[typeof location, typeof document.location, document.location === location].join()"), "object,object,true");
}
