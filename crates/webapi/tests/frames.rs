//! Documento inicial `about:blank` de los marcos: acceso sincrono desde quien lo contiene y
//! desde dentro, ciclo de vida y aislamiento entre las ventanas de un mismo runtime.

mod common;
use common::*;
use rsm_webapi::{FetchRequest, RequestId, ResponseHead};

#[test]
fn blank_frames_are_reachable_synchronously() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe');
        document.body.appendChild(f);
        const cw = f.contentWindow, cd = f.contentDocument;
        assert(cw && cd, 'ventana y documento');
        eq(cw.document, cd);
        eq(cd.readyState, 'complete');
        eq(cd.URL, 'about:blank');
        eq(cd.documentElement.outerHTML, '<html><head></head><body></body></html>');
        // La misma ventana cada vez; sus globales son suyos.
        eq(f.contentWindow, cw);
        assert(cw.Array !== Array && cw.Object !== Object, 'intrinsecos propios');
        assert(!(new cw.Array() instanceof Array) && Array.isArray(new cw.Array()), 'Array de otro realm');
        eq(cw.eval('1 + 1'), 2);
        // Desde dentro.
        eq(cw.parent, window);
        eq(cw.top, window);
        eq(cw.frameElement, f);
        eq(cw.location.href, 'about:blank');
        eq(cw.origin, origin);
        // El DOM del marco se usa como cualquier otro.
        const p = cd.createElement('p');
        p.textContent = 'hola';
        cd.body.appendChild(p);
        eq(cd.body.innerHTML, '<p>hola</p>');
        assert(p instanceof cw.HTMLParagraphElement && !(p instanceof HTMLParagraphElement), 'clases del marco');
        eq(p.ownerDocument, cd);
        // Un nodo de una ventana no entra en el documento de otra.
        throws(() => document.body.appendChild(p), 'TypeError');
        eq(document.body.lastChild, f);
        // Lo que se escribe en su global se lee desde fuera y al reves.
        cw.eval('var dentro = 1; function llama(g) { return g() + dentro }');
        eq(cw.dentro, 1);
        eq(cw.llama(() => 41), 42);
        "#,
    );
}

#[test]
fn blank_frame_scripts_events_and_timers() {
    let (mut w, s) = window();
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe');
        document.body.appendChild(f);
        const cw = f.contentWindow, cd = cw.document;
        window.vistos = [];
        cd.addEventListener('ping', e => vistos.push('ping ' + (e.target === cd)));
        cd.dispatchEvent(new cw.Event('ping'));
        // Un script insertado en el marco corre alli.
        const sc = cd.createElement('script');
        sc.textContent = 'var desdeScript = typeof document.body; parent.vistos.push("script " + (window === parent.frames0))';
        window.frames0 = cw;
        cd.body.appendChild(sc);
        eq(cw.desdeScript, 'object');
        // Temporizador y mensaje del marco, que corren desde el bucle de esta ventana.
        cw.setTimeout(() => vistos.push('timeout'), 0);
        cw.postMessage('m', '*');
        cw.addEventListener('message', e => vistos.push('message ' + e.data + ' ' + (e.source === window)));
        // Del marco a quien lo contiene: la fuente es la ventana del marco.
        addEventListener('message', e => vistos.push('arriba ' + e.data + ' ' + (e.source === cw) + ' ' + e.origin));
        cw.eval('parent.postMessage("p", "*")');
        "#,
    );
    for _ in 0..5 {
        w.run_tasks(100);
    }
    // El orden entre el temporizador y el mensaje no esta fijado.
    assert_eq!(js(&mut w, "vistos.slice(0, 2).join() + '|' + vistos.slice(2).sort().join()"), "ping true,script true|arriba p true https://example.test,message m true,timeout");
    assert!(errors(&s).is_empty(), "{:?}", errors(&s));
}

#[test]
fn blank_windows_go_away_with_their_frame() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe');
        eq(f.contentWindow, null);
        eq(f.contentDocument, null);
        document.body.appendChild(f);
        window.viejo = f.contentWindow;
        viejo.eval('function g() { return 1 }');
        window.g = viejo.g;
        f.remove();
        eq(f.contentWindow, null);
        eq(f.contentDocument, null);
        "#,
    );
    w.run_tasks(10);
    check(
        &mut w,
        r#"
        // Lo que se tomo del marco antes de quitarlo sigue funcionando, como en los navegadores
        // (hay scripts que lo usan para conseguir funciones sin tocar).
        eq(g(), 1);
        eq(viejo.Function('return 2')(), 2);
        eq(viejo.document.createElement('b').outerHTML, '<b></b>');
        // Con `src` o `srcdoc`, o aislado, el marco es de otra ventana.
        const a = document.createElement('iframe'); a.src = 'https://otro.test/'; document.body.appendChild(a);
        eq(a.contentDocument, null);
        assert(a.contentWindow && a.contentWindow.postMessage, 'ventana remota');
        // De otro origen solo se tocan unas pocas cosas; el resto lanza SecurityError.
        const rw = a.contentWindow;
        throws(() => rw.eval('1'), 'SecurityError');
        throws(() => rw.document, 'SecurityError');
        throws(() => { rw.x = 1; }, 'SecurityError');
        eq(typeof rw.postMessage, 'function');
        eq(rw.then, undefined);
        eq(rw.window, rw);
        const b = document.createElement('iframe'); b.srcdoc = '<p>x</p>'; document.body.appendChild(b);
        eq(b.contentDocument, null);
        const c = document.createElement('iframe'); c.sandbox = 'allow-scripts'; document.body.appendChild(c);
        eq(c.contentDocument, null);
        const d = document.createElement('iframe'); d.sandbox = 'allow-same-origin'; document.body.appendChild(d);
        assert(d.contentDocument !== null, 'aislado pero del mismo origen');
        // Un marco en blanco que pasa a cargar otra cosa deja de ser accesible.
        const e = document.createElement('iframe'); document.body.appendChild(e);
        assert(e.contentDocument, 'antes');
        e.src = 'https://otro.test/';
        eq(e.contentDocument, null);
        "#,
    );
}

#[test]
fn nested_blank_frames_and_limits() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        let win = window, docs = [];
        for (let i = 0; i < 14; i++) {
            const f = win.document.createElement('iframe');
            win.document.body.appendChild(f);
            if (!f.contentWindow || !f.contentDocument) break;
            docs.push(f.contentDocument);
            win = f.contentWindow;
        }
        // Hasta la profundidad maxima de marcos.
        eq(docs.length, 12);
        eq(win.top, window);
        eq(win.parent.parent.frameElement.ownerDocument, docs[docs.length - 4]);
        "#,
    );
}

#[test]
fn many_blank_frames_free_their_memory() {
    let (mut w, _) = window();
    w.collect_garbage();
    let base = w.js_heap_bytes();
    js(&mut w, "for (let i = 0; i < 20; i++) { const f = document.createElement('iframe'); document.body.appendChild(f); f.contentWindow.eval('var x = []; for (let i = 0; i < 1000; i++) x.push({i})'); }");
    w.run_tasks(10);
    w.collect_garbage();
    let with = w.js_heap_bytes();
    js(&mut w, "for (const f of [...document.querySelectorAll('iframe')]) f.remove()");
    w.run_tasks(10);
    js(&mut w, "0");
    w.collect_garbage();
    let without = w.js_heap_bytes();
    // Cada documento en blanco ocupa lo suyo y al retirarlo se recupera casi todo.
    eprintln!("base {base}, con 20 marcos {with}, sin ellos {without}");
    assert!(without < base + (with - base) / 10, "{base}: {with} -> {without}");
}

#[test]
fn frames_by_index_and_name() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const a = document.createElement('iframe'); a.name = 'uno'; document.body.appendChild(a);
        const b = document.createElement('iframe'); b.name = 'dos'; b.src = 'https://otro.test/'; document.body.appendChild(b);
        const div = document.createElement('div'); div.id = 'uno'; document.body.appendChild(div);
        eq(length, 2);
        eq(frames[0], a.contentWindow);
        eq(window[1], b.contentWindow);
        eq(frames[2], undefined);
        // El nombre de un marco va antes que el id de un elemento.
        eq(window.uno, a.contentWindow);
        eq(frames.dos, b.contentWindow);
        // De una ventana de otro origen: sus marcos por nombre o posicion, pero no su API.
        const rw = b.contentWindow;
        const hijo = rw.frames.ctl;
        assert(hijo && typeof hijo.postMessage === 'function', 'marco por nombre');
        eq(rw.frames.ctl, hijo);
        eq(rw[0], rw.frames[0]);
        assert(rw[0] !== hijo, 'por posicion es otra referencia');
        throws(() => rw.document, 'SecurityError');
        throws(() => rw.alert, 'SecurityError');
        throws(() => hijo.document, 'SecurityError');
        "#,
    );
}

/// YouTube toma `pushState` y `replaceState` del `history` de un marco en blanco y los enlaza al
/// de la pagina: actuan sobre la pagina (su URL, su estado y su historial), como en Chrome.
#[test]
fn history_methods_from_a_blank_frame_act_on_their_this() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe');
        document.body.appendChild(f);
        const fh = f.contentWindow.history;
        const push = fh.pushState.bind(window.history), replace = fh.replaceState.bind(window.history);
        push({ n: 1 }, '', '/resultados?q=zoo');
        eq(location.href, 'https://example.test/resultados?q=zoo');
        eq(history.state.n, 1);
        eq(f.contentWindow.location.href, 'about:blank');
        eq(fh.state, null);
        replace({ n: 2 }, '', '/ver?v=1');
        eq(location.pathname + location.search, '/ver?v=1');
        eq(Object.getOwnPropertyDescriptor(f.contentWindow.History.prototype, 'state').get.call(history).n, 2);
        throws(() => push(null, '', 'https://otro.test/'), 'SecurityError');
        // En su propio documento siguen siendo del marco.
        throws(() => fh.pushState(null, '', '/x'), 'SecurityError');
        "#,
    );
    assert_eq!(sh.history.borrow().len(), 2);
}

#[test]
fn un_marco_en_blanco_no_roba_las_importaciones_de_la_pagina() {
    // El documento en blanco comparte runtime con la pagina: crearlo no debe cambiar quien
    // atiende `import()` (antes los modulos fallaban con "Failed to fetch module").
    let (mut w, sh) = window();
    js(&mut w, "const f = document.createElement('iframe'); document.body.append(f); f.contentWindow.document; import('./m.js').then(m => { window.v = m.v; }, e => { window.v = 'error ' + e.message; }); 1");
    let reqs: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow().clone();
    let (id, r) = reqs.iter().find(|r| r.1.url.ends_with("/m.js")).cloned().expect("la peticion del modulo llega al Host de la pagina");
    let head = ResponseHead { url: r.url, status: 200, status_text: "OK".into(), headers: vec![("content-type".into(), "text/javascript".into())], response_type: "basic".into(), redirected: false };
    w.fetch_response(id, &head);
    w.fetch_data(id, b"export const v = 7;");
    w.fetch_finished(id, true);
    w.run_tasks(100);
    assert_eq!(js(&mut w, "String(window.v)"), "7");
    assert!(errors(&sh).is_empty(), "{:?}", errors(&sh));
}

#[test]
fn metodos_de_otro_realm_aceptan_objetos_de_su_interfaz() {
    // Hay bibliotecas que toman los metodos limpios de un marco en blanco y los llaman sobre la
    // propia ventana (`window.INDaddEventListener = marco.contentWindow.addEventListener`).
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe'); document.body.append(f);
        const cw = f.contentWindow;
        window.otroAdd = cw.addEventListener;
        let n = 0; window.otroAdd('ping', () => n++); window.dispatchEvent(new Event('ping')); eq(n, 1);
        const ga = cw.Element.prototype.getAttribute, sa = cw.Element.prototype.setAttribute;
        sa.call(document.body, 'data-x', '7'); eq(ga.call(document.body, 'data-x'), '7'); eq(document.body.dataset.x, '7');
        eq(Object.getOwnPropertyDescriptor(cw.Node.prototype, 'nodeName').get.call(document.body), 'BODY');
        // Otra interfaz sigue siendo un error.
        throws(() => ga.call(window, 'a'), 'TypeError');
        throws(() => cw.Node.prototype.appendChild.call({}, document.createElement('p')), 'TypeError');
        // Y al reves: los de la pagina sobre los nodos del marco.
        const p = cw.document.createElement('p'); Element.prototype.setAttribute.call(p, 'id', 'q'); eq(p.id, 'q');
        "#,
    );
}
