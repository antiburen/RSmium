//! API pequenas: elementos con nombre en la ventana, rendimiento, fuentes, balizas y viewport.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::{RequestId, WindowOptions};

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
        eq(typeof window.addEventListener, 'function', 'lo heredado tapa al id (WebIDL; comprobado en Chrome 159)');
        eq(Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Window.prototype), 'addEventListener'), undefined);
        assert('caja' in window);
        assert(!Object.keys(window).includes('caja'));
        const d = document.createElement('div'); d.id = 'nueva'; document.body.appendChild(d);
        eq(window.nueva, d);
        d.remove();
        eq(window.nueva, undefined);
        window.caja = 5; eq(caja, 5, 'una asignacion la tapa');
        eq(typeof noexiste, 'undefined');
        // Lo que la pagina pone en un prototipo de la cadena tambien tapa al id, mientras esta.
        document.body.appendChild(document.createElement('div')).id = 'puesta';
        for (const p of [Object.prototype, EventTarget.prototype, Window.prototype]) {
            p.puesta = 'del prototipo';
            eq([window.puesta, puesta, 'puesta' in window].join(), 'del prototipo,del prototipo,true');
            // El objeto de los nombres deja de tenerlo si esta en su propia cadena (`Window.prototype` no lo esta).
            eq(!!Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Window.prototype), 'puesta'), p === Window.prototype);
            delete p.puesta;
            eq(puesta.localName, 'div');
        }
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
        eq(got.length, 0, 'se entrega en otra tarea');
        "#,
    );
    w.run_tasks(10);
    assert_eq!(js(&mut w, "got.join()"), "mark:a");
}

/// `keepalive`: el cuerpo y su tipo como en `fetch`, preflight para un tipo fuera de la lista
/// segura y 64 KiB en vuelo por documento entre balizas y `fetch`, como Chrome.
#[test]
fn keepalive_bodies_and_the_in_flight_limit() {
    let (mut w, s) = window();
    check(
        &mut w,
        r#"
        eq(navigator.sendBeacon('/json', new Blob(['{}'], { type: 'application/json' })), true);
        eq(navigator.sendBeacon('/form', new URLSearchParams({ a: '1' })), true);
        throws(() => navigator.sendBeacon('/flujo', new ReadableStream()), 'TypeError');
        eq(navigator.sendBeacon('/grande', 'x'.repeat(65000)), true);
        eq(navigator.sendBeacon('/mas', 'x'.repeat(1000)), false);
        globalThis.seen = '';
        fetch('/f', { method: 'POST', body: 'x'.repeat(1000), keepalive: true }).catch(e => { seen = e.name; });
        "#,
    );
    w.run_tasks(10);
    assert_eq!(js(&mut w, "seen"), "TypeError");
    let sent: Vec<(RequestId, String, String, Vec<u8>)> = s
        .fetches
        .borrow()
        .iter()
        .map(|(id, r)| {
            let ctype = r.headers.iter().find(|h| h.0 == "content-type").map_or(String::new(), |h| h.1.clone());
            (*id, format!("{} {ctype}", r.mode), r.url.rsplit('/').next().unwrap_or_default().to_string(), r.body.as_deref().unwrap_or_default().to_vec())
        })
        .collect();
    assert_eq!(sent.len(), 3, "{:?}", sent.iter().map(|x| &x.2).collect::<Vec<_>>());
    assert_eq!((sent[0].1.as_str(), sent[0].3.as_slice()), ("cors application/json", &b"{}"[..]));
    assert_eq!((sent[1].1.as_str(), sent[1].3.as_slice()), ("no-cors application/x-www-form-urlencoded;charset=UTF-8", &b"a=1"[..]));
    // Al terminar la grande, sus bytes vuelven a estar libres.
    w.fetch_finished(sent[2].0, true);
    assert_eq!(js(&mut w, "navigator.sendBeacon('/mas', 'x'.repeat(1000))"), "true");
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

/// Como Chrome: quien escucha `addtrack` en un script que se ejecuta mientras el documento se lee
/// recibe las pistas que puso el analizador; despues de cargar ya no llegan.
#[test]
fn addtrack_de_las_pistas_del_analizador() {
    let (mut w, _) = window_with(
        "<!DOCTYPE html><body><video id=v preload=none><track kind=captions label='Es' default><track kind=raro></video>
         <script>window.log = []; v.textTracks.onaddtrack = e => log.push(e.track.label + ':' + e.track.mode);</script>
         <video id=w preload=none><track label=tarde></video>",
        WindowOptions { url: "https://example.test/".into(), ..Default::default() },
    );
    w.run_tasks(100);
    check(&mut w, "const w_ = document.getElementById('w'); w_.textTracks.onaddtrack = e => log.push(e.track.label); eq(w_.textTracks.length, 1);");
    w.run_tasks(100);
    check(&mut w, "eq(log.join('|'), 'Es:showing|:disabled');");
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

/// `document.queryCommandSupported` admite las ordenes que `execCommand` ejecuta y solo esas.
#[test]
fn query_command_supported() {
    let (mut w, _) = window();
    let r = js(&mut w, "['copy', 'insertText', 'paste', 'indent', 'undo', 'redo'].map(c => document.queryCommandSupported(c)).join()");
    assert_eq!(r, "true,true,false,true,true,true");
}

/// `performance.memory` como Chrome sin `--enable-precise-memory-info`: `MemoryInfo` no es un
/// global, cada lectura da un objeto nuevo, los tamanos caen en los cubos de Blink (multiplos de
/// 10 000 desde unos 10 MB) y la lectura se guarda 20 minutos: lo que se reserve mientras tanto
/// no se ve, y pasado el plazo si.
#[test]
fn memoria_de_performance_como_chrome() {
    let (mut w, s) = window();
    check(
        &mut w,
        r#"
        eq(typeof MemoryInfo, 'undefined'); eq('memory' in performance, true);
        const m = performance.memory; assert(m !== performance.memory, 'objeto nuevo en cada lectura');
        eq(Object.prototype.toString.call(m), '[object MemoryInfo]');
        eq(Object.keys(Object.getPrototypeOf(m)).join(), 'totalJSHeapSize,usedJSHeapSize,jsHeapSizeLimit');
        for (const k of ['totalJSHeapSize', 'usedJSHeapSize', 'jsHeapSizeLimit']) {
          const v = m[k]; assert(Number.isInteger(v) && v >= 10000000 && v % 10000 === 0, k + ' ' + v);
        }
        assert(m.usedJSHeapSize <= m.totalJSHeapSize && m.totalJSHeapSize <= m.jsHeapSizeLimit);
        // El limite de V8 (4 294 705 152) cae por encima del ultimo cubo: Chrome dice 3 760 000 000.
        eq(m.jsHeapSizeLimit, 3760000000);
        const d = Object.getOwnPropertyDescriptor(Performance.prototype, 'memory');
        eq(typeof d.get, 'function'); eq(d.set, undefined); eq(d.enumerable, true);
        throws(() => d.get.call({}), 'TypeError');
        globalThis.antes = m.usedJSHeapSize;
        globalThis.lastre = []; for (let i = 0; i < 40; i++) lastre.push(new Array(100000).fill(i + 0.5));
        eq(performance.memory.usedJSHeapSize, antes, 'lo reservado no se ve hasta que caduca la lectura');
        "#,
    );
    s.now.set(s.now.get() + 20.0 * 60.0 * 1000.0 + 1.0);
    check(
        &mut w,
        "assert(performance.memory.usedJSHeapSize > antes, 'pasado el plazo, la lectura nueva: ' + performance.memory.usedJSHeapSize + ' ' + antes);",
    );
}

/// `Notification`: "default" mientras no se pregunte (y "denied" sin contexto seguro, sin
/// preguntar), `requestPermission()` pasa por el navegador una sola vez aunque se llame varias, y
/// la respuesta cumple todas las promesas y llama a las funciones de la forma antigua; despues ya
/// no se pregunta.
#[test]
fn notificaciones_por_el_flujo_de_permisos() {
    let (mut w, s) = window();
    check(
        &mut w,
        r#"
        eq(Notification.permission, 'default'); eq(Notification.maxActions, 2);
        globalThis.r = [];
        Notification.requestPermission().then(v => r.push('p1:' + v));
        Notification.requestPermission(v => r.push('f:' + v)).then(v => r.push('p2:' + v));
        throws(() => Notification.requestPermission(5), 'TypeError');
        "#,
    );
    w.run_tasks(100);
    assert_eq!(js(&mut w, "r.join()"), "", "nadie contesto aun");
    let asked = s.permissions.borrow().clone();
    assert_eq!(asked.len(), 1, "una sola pregunta al navegador: {asked:?}");
    assert_eq!(asked[0].0, rsm_webapi::Permission::Notifications);
    w.permission_reply(asked[0].1, Some(true));
    w.run_tasks(100);
    // La funcion se llama al llegar la respuesta; las promesas, en sus microtareas.
    assert_eq!(js(&mut w, "r.join()"), "f:granted,p1:granted,p2:granted");
    check(&mut w, "eq(Notification.permission, 'granted'); Notification.requestPermission().then(v => r.push('otra:' + v));");
    w.run_tasks(100);
    assert_eq!(js(&mut w, "r.join()"), "f:granted,p1:granted,p2:granted,otra:granted");
    assert_eq!(s.permissions.borrow().len(), 1, "lo contestado no se vuelve a preguntar");
    // Una respuesta que llega sin nadie esperando no cambia nada.
    w.permission_reply(asked[0].1, Some(false));
    w.run_tasks(100);
    check(&mut w, "eq(Notification.permission, 'granted');");

    // Sin contexto seguro: "denied" sin preguntar.
    let (mut w, s) = window_with("<!DOCTYPE html>", WindowOptions { url: "http://example.test/".into(), ..Default::default() });
    check(&mut w, "eq(Notification.permission, 'denied'); globalThis.r = []; Notification.requestPermission().then(v => r.push(v));");
    w.run_tasks(100);
    assert_eq!(js(&mut w, "r.join()"), "denied");
    assert!(s.permissions.borrow().is_empty());

    // Respuesta que el navegador ya sabe (lo contestado antes para el origen).
    let (mut w, s) = window();
    s.permission_answer.set(Some(false));
    check(&mut w, "globalThis.r = []; Notification.requestPermission().then(v => r.push(v));");
    w.run_tasks(100);
    assert_eq!(js(&mut w, "r.join() + ' ' + Notification.permission"), "denied denied");
}

/// Muchas peticiones a la vez: una pregunta al navegador; mas de 16 esperando se quedan en
/// "default" sin acumular nada.
#[test]
fn notificaciones_acotadas() {
    let (mut w, s) = window();
    check(&mut w, "globalThis.r = []; for (let i = 0; i < 40; i++) Notification.requestPermission().then(v => r.push(v));");
    w.run_tasks(200);
    assert_eq!(s.permissions.borrow().len(), 1);
    assert_eq!(js(&mut w, "r.length + ' ' + r.every(v => v === 'default')"), "24 true");
    let id = s.permissions.borrow()[0].1;
    w.permission_reply(id, Some(false));
    w.run_tasks(200);
    assert_eq!(js(&mut w, "r.length + ' ' + r.filter(v => v === 'denied').length"), "40 16");
}

/// `new Notification()` valida sus opciones como Chrome, se queda con sus valores y, como aun no
/// se muestran notificaciones del sistema, lanza `error`.
#[test]
fn notificacion_nueva() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        throws(() => new Notification(), 'TypeError', 'sin titulo');
        throws(() => Notification('x'), 'TypeError', 'sin new');
        throws(() => new Notification('x', { dir: 'arriba' }), 'TypeError', 'dir');
        throws(() => new Notification('x', { silent: true, vibrate: [100] }), 'TypeError', 'silent');
        throws(() => new Notification('x', { renotify: true }), 'TypeError', 'renotify');
        throws(() => new Notification('x', { actions: [{ action: 'a', title: 'A' }] }), 'TypeError', 'actions');
        const n = new Notification('hola', { body: 'b', icon: 'i.png', vibrate: [1, 2, 3, 4], data: { a: 1 } });
        assert(n instanceof EventTarget);
        eq(n.title, 'hola'); eq(n.body, 'b'); eq(n.dir, 'auto'); eq(n.lang, ''); eq(n.tag, '');
        eq(n.icon, 'https://example.test/dir/i.png'); eq(n.badge, ''); eq(n.image, '');
        eq(n.vibrate.join(), '1,2,3'); assert(Object.isFrozen(n.vibrate)); eq(n.actions.length, 0);
        eq(n.data.a, 1); eq(n.renotify, false); eq(n.silent, false); eq(n.requireInteraction, false);
        eq(new Notification('x').data, null);
        assert(Number.isInteger(n.timestamp));
        globalThis.ev = []; n.onerror = e => ev.push(e.type); n.addEventListener('show', () => ev.push('show'));
        "#,
    );
    w.run_tasks(100);
    assert_eq!(js(&mut w, "ev.join()"), "error");
}

/// `navigator.permissions.query` de notificaciones (y de `push`) dice siempre lo mismo que
/// `Notification.permission`: lo que el usuario ya habia decidido para el origen, lo contestado
/// despues (tambien en un `PermissionStatus` anterior) y "denied" en un marco o sin contexto
/// seguro, aunque haya una concesion guardada.
#[test]
fn notificaciones_igual_en_permissions_query() {
    const ASK: &str = "globalThis.r = []; globalThis.st = null;
        navigator.permissions.query({name: 'notifications'}).then(s => { st = s; r.push(s.state); });
        navigator.permissions.query({name: 'push', userVisibleOnly: true}).then(s => r.push(s.state));";
    const SEEN: &str = "Notification.permission + ' ' + r.join()";
    let cases = [(None, "default prompt,prompt"), (Some(true), "granted granted,granted"), (Some(false), "denied denied,denied")];
    for (saved, want) in cases {
        let (mut w, s) = window();
        s.permission_saved.set(saved);
        js(&mut w, ASK);
        w.run_tasks(20);
        assert_eq!(js(&mut w, SEEN), want, "guardado: {saved:?}");
    }
    let frame = WindowOptions { url: "https://otro.test/fr.html".into(), frame_depth: 1, ..Default::default() };
    let insecure = WindowOptions { url: "http://example.test/".into(), ..Default::default() };
    for opts in [frame, insecure] {
        let (mut w, s) = window_with("<!DOCTYPE html>", opts);
        s.permission_saved.set(Some(true));
        js(&mut w, ASK);
        w.run_tasks(20);
        assert_eq!(js(&mut w, SEEN), "denied denied,denied");
    }

    let (mut w, s) = window();
    js(&mut w, ASK);
    w.run_tasks(20);
    js(&mut w, "Notification.requestPermission()");
    let id = s.permissions.borrow()[0].1;
    w.permission_reply(id, Some(true));
    w.run_tasks(20);
    assert_eq!(js(&mut w, "Notification.permission + ' ' + st.state"), "granted granted");
    js(&mut w, ASK);
    w.run_tasks(20);
    assert_eq!(js(&mut w, SEEN), "granted granted,granted");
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
