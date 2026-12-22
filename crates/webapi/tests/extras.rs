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

#[test]
fn matrices_y_puntos() {
    let (mut w, _) = window_with("<!DOCTYPE html><body></body>", WindowOptions { url: "https://example.test/".into(), ..Default::default() });
    check(
        &mut w,
        r#"
        const near = (a, b) => assert(Math.abs(a - b) < 1e-9, a + ' != ' + b);
        const i = new DOMMatrix();
        assert(i.isIdentity && i.is2D && i instanceof DOMMatrixReadOnly);
        eq(String(i), 'matrix(1, 0, 0, 1, 0, 0)');
        eq(WebKitCSSMatrix, DOMMatrix);
        eq(String(new DOMMatrix('none')), String(i));
        const m = new DOMMatrix('matrix(2, 0, 0, 3, 10, 20)');
        eq([m.a, m.d, m.e, m.f, m.m11, m.m22, m.m41, m.m42, m.m33].join(), '2,3,10,20,2,3,10,20,1');
        const t = new DOMMatrix('translate(10px, 5px) scale(2) rotate(90deg)');
        near(t.e, 10); near(t.f, 5); near(t.a, 0); near(t.b, 2); near(t.c, -2);
        const p = t.transformPoint(new DOMPoint(1, 0));
        near(p.x, 10); near(p.y, 7); eq(p.w, 1);
        const d3 = new DOMMatrix('matrix3d(1,0,0,0, 0,1,0,0, 0,0,1,0, 5,6,7,1)');
        assert(!d3.is2D); eq(d3.m43, 7); eq(d3.toFloat32Array().length, 16);
        const r = new DOMMatrixReadOnly([1, 0, 0, 1, 4, 5]);
        const s = r.translate(1, 1).scale(2);
        eq([s.a, s.e, s.f, r.e].join(), '2,5,6,4', 'los metodos sin Self no modifican');
        const inv = s.inverse(), id = s.multiply(inv);
        near(id.a, 1); near(id.e, 0); near(id.f, 0);
        m.a = 5; eq(m.m11, 5);
        r.a = 9; eq(r.a, 1, 'solo lectura');
        eq(DOMMatrix.fromMatrix({ a: 2, f: 3 }).toString(), 'matrix(2, 0, 0, 1, 0, 3)');
        eq(new DOMMatrix([1, 0, 0, 1, 0, 0]).rotateSelf(180).a.toFixed(3), '-1.000');
        assert(isNaN(new DOMMatrix([0, 0, 0, 0, 0, 0]).invertSelf().a));
        let bad = 0;
        for (const x of ['patata(1)', 'matrix(1,2)', [1, 2, 3]]) { try { new DOMMatrix(x); } catch (e) { bad++; } }
        eq(bad, 3);
        eq(JSON.stringify(new DOMPoint(1, 2)), '{"x":1,"y":2,"z":0,"w":1}');
        eq(Object.prototype.toString.call(i), '[object DOMMatrix]');
        eq([...document.body.getClientRects()].length, document.body.getClientRects().length, 'DOMRectList se puede recorrer');
        eq(typeof DOMRectList.prototype[Symbol.iterator], 'function');
        "#,
    );
}

/// Sin integrador que reproduzca (como aqui), los medios estan vacios y no prometen nada. La
/// reproduccion de verdad se prueba con procesos reales en `rsmium`.
#[test]
fn sin_integrador_los_medios_estan_vacios() {
    let (mut w, _) = window_with(
        "<!DOCTYPE html><body><video id=v muted src=a.mp4></video><audio id=a></audio></body>",
        WindowOptions { url: "https://example.test/".into(), ..Default::default() },
    );
    check(
        &mut w,
        r#"
        const v = document.getElementById('v'), a = document.getElementById('a');
        eq(v.canPlayType('video/mp4'), '');
        eq([v.paused, v.ended, v.seeking, v.readyState, v.networkState, v.videoWidth].join(), 'true,false,false,0,0,0');
        assert(isNaN(v.duration)); eq(v.currentTime, 0); eq(v.error, null); eq(v.buffered.length, 0);
        eq(MediaError.MEDIA_ERR_SRC_NOT_SUPPORTED, 4); eq(HTMLMediaElement.HAVE_ENOUGH_DATA, 4); eq(HTMLMediaElement.NETWORK_NO_SOURCE, 3);
        let malo; try { a.volume = 2; } catch (e) { malo = e.name; } eq(malo, 'IndexSizeError');
        try { a.playbackRate = Infinity; } catch (e) { malo = e.name; } eq(malo, 'TypeError');
        v.pause(); v.load();
        assert(v.play() instanceof Promise);
        assert(new Audio('b.mp3') instanceof HTMLAudioElement);
        "#,
    );
}

/// Pistas de texto: existen con su estado y sus eventos, aunque no se carguen subtitulos.
#[test]
fn pistas_de_texto() {
    let (mut w, _) = window_with(
        "<!DOCTYPE html><body><video id=v preload=none><track id=es kind=captions srclang=es label='Español' default><track kind=raro></video><audio id=a></audio></body>",
        WindowOptions { url: "https://example.test/".into(), ..Default::default() },
    );
    check(
        &mut w,
        r#"
        const v = document.getElementById('v'), a = document.getElementById('a');
        const l = v.textTracks;
        eq(l, v.textTracks, 'siempre la misma lista'); assert(l instanceof TextTrackList); assert(l instanceof EventTarget);
        eq(l.length, 2); eq(a.textTracks.length, 0); eq(l[2], undefined);
        const t = l[0];
        eq(t, document.getElementById('es').track); eq(t, l.getTrackById('es')); eq(l.getTrackById('no'), null);
        eq([t.kind, t.label, t.language, t.id, t.mode].join(), 'captions,Español,es,es,showing');
        eq([l[1].kind, l[1].mode, l[1].cues].join(), 'metadata,disabled,');
        eq(t.cues.length, 0); eq(t.cues, t.cues); eq(t.cues.getCueById('x'), null);
        eq(document.getElementById('es').readyState, HTMLTrackElement.NONE);
        window.log = [];
        l.addEventListener('change', () => log.push('change'));
        l.onaddtrack = e => log.push('addtrack ' + e.track.label);
        t.mode = 'mal'; eq(t.mode, 'showing', 'un valor fuera del enumerado se ignora');
        t.mode = 'hidden'; eq(t.mode, 'hidden');
        const n = v.addTextTrack('subtitles', 'Nueva', 'fr');
        eq([n.kind, n.label, n.language, n.id, n.mode].join(), 'subtitles,Nueva,fr,,hidden');
        eq(l.length, 3); eq(l[2], n);
        throws(() => v.addTextTrack('otro'), 'TypeError');
        "#,
    );
    w.run_tasks(100);
    check(&mut w, "eq(log.join('|'), 'change|addtrack Nueva');");
}

#[test]
fn tiempos_antiguos_y_medidas() {
    let (mut w, _) = window_with("<!DOCTYPE html><body></body>", WindowOptions { url: "https://example.test/".into(), ..Default::default() });
    check(
        &mut w,
        r#"
        const t = performance.timing;
        assert(t.navigationStart > 0 || performance.timeOrigin === 0);
        assert(t.responseEnd >= t.navigationStart);
        eq(performance.navigation.type, 0); eq(PerformanceNavigation.TYPE_BACK_FORWARD, 2); assert(performance.navigation instanceof PerformanceNavigation); eq(performance.navigation.TYPE_RELOAD, 1);
        performance.mark('m');
        const e = performance.measure('x', 'navigationStart', 'm');
        eq(e.startTime, 0);
        let n; try { performance.measure('y', 'redirectStart'); } catch (x) { n = x.name; } eq(n, 'InvalidAccessError');
        // Los de la peticion valen como el principio (AliExpress mide desde `fetchStart`).
        eq(performance.measure('f', 'fetchStart').startTime, 0); eq(performance.measure('g', 'responseEnd', 'm').startTime, 0);
        try { performance.measure('y', 'noexiste'); } catch (x) { n = x.name; } eq(n, 'SyntaxError');
        "#,
    );
}

#[test]
fn interfaces_de_svg_y_data_transfer() {
    // Scripts de seguridad y graficas preguntan por estas interfaces (Vueling se paraba sin ellas).
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<svg><path/><rect/><g><text>t</text></g><linearGradient/><use/><foo/></svg>';
        const q = s => document.querySelector(s);
        eq(q('path') instanceof SVGPathElement && q('path') instanceof SVGGeometryElement && q('path') instanceof SVGGraphicsElement, true);
        eq(q('rect').constructor.name + q('g').constructor.name + q('text').constructor.name, 'SVGRectElementSVGGElementSVGTextElement');
        eq(q('text') instanceof SVGTextContentElement && q('linearGradient') instanceof SVGGradientElement && q('use') instanceof SVGUseElement, true);
        eq(q('foo').constructor.name + ' ' + (q('svg') instanceof SVGSVGElement), 'SVGElement true');
        eq(typeof SVGScriptElement.prototype, 'object'); throws(() => new SVGPathElement(), 'TypeError');
        const dt = new DataTransfer();
        dt.setData('text', 'hola'); dt.items.add('x', 'text/html');
        eq(dt.getData('text/plain') + dt.getData('TEXT/HTML') + dt.types.join(), 'holaxtext/plain,text/html');
        eq(dt.items.length + ':' + dt.items[1].type + ':' + dt.items[0].kind, '2:text/html:string');
        throws(() => dt.items.add('y', 'text/html'), 'NotSupportedError');
        dt.items.add(new File(['abc'], 'a.txt', { type: 'text/plain' }));
        eq(dt.files.length + ' ' + dt.files[0].name + ' ' + dt.types.includes('Files'), '1 a.txt true');
        dt.clearData(); eq(dt.types.join(), 'Files'); dt.dropEffect = 'copy'; dt.dropEffect = 'mal'; eq(dt.dropEffect, 'copy');
        eq(dt.items[0] instanceof DataTransferItem && dt.items instanceof DataTransferItemList, true);
        "#,
    );
}

#[test]
fn la_entrada_de_navegacion_tiene_los_tiempos_de_recurso() {
    // Google redondea `fetchStart`, `requestStart`... y exige que sean enteros (lanzaba `int32`).
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const e = performance.getEntriesByType('navigation')[0];
        eq(e instanceof PerformanceResourceTiming, true);
        for (const k of ['startTime', 'fetchStart', 'domainLookupStart', 'domainLookupEnd', 'connectStart', 'connectEnd', 'requestStart', 'responseStart', 'responseEnd', 'transferSize', 'decodedBodySize'])
            eq(Number.isFinite(e[k]), true, k);
        eq(e.initiatorType, 'navigation'); eq(Array.isArray(e.serverTiming), true);
        eq(typeof e.toJSON === 'function' ? typeof e.toJSON() : 'object', 'object');
        "#,
    );
}

/// `document.queryCommandSupported` existe y no admite ninguna orden (sin `execCommand`).
#[test]
fn query_command_supported() {
    let (mut w, _) = window();
    assert_eq!(js(&mut w, "[typeof document.queryCommandSupported, document.queryCommandSupported('copy')].join()"), "function,false");
}

/// `DOMException` tiene [[ErrorData]]: `Error.isError` la reconoce, creada por el script o
/// lanzada por la plataforma, y no reconoce otros objetos del anfitrion.
#[test]
fn dom_exception_es_un_error() {
    let (mut w, _) = window();
    assert_eq!(
        js(
            &mut w,
            "var thrown; try { document.body.appendChild(document) } catch (e) { thrown = e } [Error.isError(new DOMException()), thrown.name, Error.isError(thrown), Error.isError(document.body)].join()"
        ),
        "true,HierarchyRequestError,true,false"
    );
}
