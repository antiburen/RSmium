//! Documento inicial `about:blank` de los marcos: acceso sincrono desde quien lo contiene y
//! desde dentro, ciclo de vida y aislamiento entre las ventanas de un mismo runtime.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::{FetchRequest, RequestId, ResponseHead, WindowOptions};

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
        // Un nodo de una ventana pasa al documento de otra (ver `nodos_que_pasan_de_una_ventana_a_otra`).
        document.body.appendChild(p);
        eq(document.body.lastChild, p);
        eq(cd.body.innerHTML, '');
        p.remove();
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
    assert_eq!(
        js(&mut w, "vistos.slice(0, 2).join() + '|' + vistos.slice(2).sort().join()"),
        "ping true,script true|arriba p true https://example.test,message m true,timeout"
    );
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
    // Lo que se comprueba es la memoria, no el tiempo: la tarea que crea los 20 marcos tarda
    // menos de medio segundo a solas, pero con la maquina cargada pasaba de los 10 s del
    // presupuesto por omision. Con uno holgado la prueba no depende de la carga; un cuelgue de
    // verdad lo sigue cortando el presupuesto o el limite del corredor.
    let (mut w, _) = window_with(
        "<!DOCTYPE html><html><head><title>prueba</title></head><body></body></html>",
        WindowOptions { url: "https://example.test/dir/page.html".into(), task_time_limit: std::time::Duration::from_secs(600), ..Default::default() },
    );
    w.collect_garbage();
    let base = w.js_heap_bytes();
    js(
        &mut w,
        "for (let i = 0; i < 20; i++) { const f = document.createElement('iframe'); document.body.appendChild(f); f.contentWindow.eval('var x = []; for (let i = 0; i < 1000; i++) x.push({i})'); }",
    );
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
    js(
        &mut w,
        "const f = document.createElement('iframe'); document.body.append(f); f.contentWindow.document; import('./m.js').then(m => { window.v = m.v; }, e => { window.v = 'error ' + e.message; }); 1",
    );
    let reqs: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow().clone();
    let (id, r) = reqs.iter().find(|r| r.1.url.ends_with("/m.js")).cloned().expect("la peticion del modulo llega al Host de la pagina");
    let head = ResponseHead {
        url: r.url,
        status: 200,
        status_text: "OK".into(),
        headers: vec![("content-type".into(), "text/javascript".into())],
        response_type: "basic".into(),
        redirected: false,
    };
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

#[test]
fn mover_un_marco_le_da_una_ventana_nueva() {
    // Como en los navegadores, sacar un marco del documento descarta su ventana, aunque se
    // vuelva a insertar en la misma operacion (`appendChild` de un nodo ya conectado). Hay
    // scripts que instrumentan la ventana de nuevo tras moverlo (Vueling).
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe');
        document.body.appendChild(f);
        document.body.appendChild(document.createElement('p'));
        const w1 = f.contentWindow;
        Object.defineProperty(w1, 'marca', { get() { return 1 }, enumerable: true });
        document.body.appendChild(f);
        const w2 = f.contentWindow;
        assert(w2 && w2 !== w1, 'ventana nueva');
        eq(w2.marca, undefined);
        Object.defineProperty(w2, 'marca', { get() { return 2 } });
        eq(w2.marca, 2);
        eq(f.contentDocument, w2.document);
        eq(w2.frameElement, f);
        eq(document.body.lastChild, f);
        "#,
    );
}

#[test]
fn nodos_que_pasan_de_una_ventana_a_otra() {
    // Patron de Airbnb: se crean un estilo y un elemento en la pagina y se insertan en el
    // documento de un marco en blanco. El nodo es el mismo objeto antes y despues.
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe');
        document.body.appendChild(f);
        const cd = f.contentWindow.document;
        const s = document.createElement('style');
        s.textContent = 'div { width: 1rem }';
        const d = document.createElement('div');
        d.dato = 7;
        d.innerHTML = '<b id="x">hola</b>';
        const b = d.firstChild;
        document.body.appendChild(d);
        let registros = [];
        new MutationObserver(r => registros.push(r.length)).observe(document.body, { childList: true });
        eq(cd.head.appendChild(s), s);
        cd.body.append(d, 'texto');
        eq(d.parentNode, cd.body);
        eq(d.ownerDocument, cd);
        eq(s.ownerDocument, cd);
        eq(cd.body.innerHTML, '<div><b id="x">hola</b></div>texto');
        eq(d.dato, 7);
        eq(d.firstChild, b);
        eq(cd.getElementById('x'), b);
        eq(cd.querySelector('style').textContent, 'div { width: 1rem }');
        eq(document.body.contains(d), false);
        eq(d instanceof HTMLDivElement, true, 'conserva su prototipo');
        // Observar su tamano desde la pagina: el documento en blanco no tiene layout y no avisa.
        const ro = new ResizeObserver(() => { window.avisos = (window.avisos || 0) + 1; });
        ro.observe(d); ro.unobserve(d);
        // Y de vuelta, con adoptNode.
        eq(document.adoptNode(b), b);
        eq(b.ownerDocument, document);
        eq(b.parentNode, null);
        document.body.appendChild(b);
        eq(document.getElementById('x'), b);
        eq(d.innerHTML, '');
        // Lo que no se sabe trasladar lo dice.
        const i = document.createElement('input');
        throws(() => cd.body.appendChild(i), 'NotSupportedError');
        throws(() => cd.body.appendChild(document), 'HierarchyRequestError');
        Promise.resolve().then(() => { window.regs = registros.join(); });
        window.guardado = [d, s, cd];
        "#,
    );
    w.run_tasks(5);
    for _ in 0..3 {
        w.collect_garbage();
        w.run_tasks(2);
    }
    // Tras recoger basura en las dos ventanas, lo trasladado sigue entero.
    check(
        &mut w,
        r#"
        const [d, s, cd] = guardado;
        eq(d.dato, 7); eq(d.parentNode, cd.body); eq(s.parentNode, cd.head);
        eq(cd.body.firstChild, d); eq(d.style.width, ''); d.style.width = '2px'; eq(d.getAttribute('style'), 'width: 2px;');
        "#,
    );
    // Un registro por la salida de `d` y otro por la entrada de `b`, en la misma entrega.
    check(&mut w, "eq(regs, '2')");
}

#[test]
fn el_estilo_y_las_listas_del_elemento_van_con_el() {
    // El SDK de anuncios de Google crea sus contenedores en el documento de un marco en blanco,
    // les pone estilo y los inserta en la pagina.
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe'); document.body.appendChild(f);
        const cd = f.contentDocument;
        const d = cd.createElement('div');
        d.style.position = 'absolute';
        d.innerHTML = '<b>uno</b>';
        d.dataset.k = 'v';
        d.classList.add('a');
        const estilo = d.style, clases = d.classList, datos = d.dataset, atributos = d.attributes, hijos = d.children, nodos = d.childNodes;
        estilo.propio = 3;
        eq(document.body.appendChild(d), d);
        eq(d.ownerDocument, document);
        eq([d.style === estilo, d.classList === clases, d.dataset === datos, d.attributes === atributos, d.children === hijos, d.childNodes === nodos].join(), 'true,true,true,true,true,true', 'los mismos objetos');
        window.guardado = [d, estilo, clases, datos, atributos, hijos, nodos, cd];
        "#,
    );
    for _ in 0..3 {
        w.collect_garbage();
        w.run_tasks(2);
    }
    // Siguen vivos y cambian el nodo donde esta ahora.
    check(
        &mut w,
        r#"
        const [d, estilo, clases, datos, atributos, hijos, nodos, cd] = guardado;
        eq(estilo.propio, 3); eq(estilo.position, 'absolute');
        estilo.width = '7px'; eq(d.getAttribute('style'), 'position: absolute; width: 7px;');
        clases.add('b'); eq(d.className, 'a b');
        datos.otro = '1'; eq(d.getAttribute('data-otro'), '1'); eq(datos.k, 'v');
        eq(atributos.length, d.getAttributeNames().length);
        d.appendChild(document.createElement('i'));
        eq(hijos.length, 2); eq(nodos.length, 2); eq(hijos[1].localName, 'i');
        eq(document.body.lastChild, d);
        // Y de vuelta.
        cd.body.appendChild(d);
        estilo.width = '8px'; eq(d.style.width, '8px'); eq(d.ownerDocument, cd); eq(hijos.length, 2);
        "#,
    );
}

#[test]
fn los_oyentes_van_con_el_nodo() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe'); document.body.appendChild(f);
        const cd = f.contentDocument;
        const p = cd.createElement('p'), b = cd.createElement('b');
        p.appendChild(b);
        let visto = [];
        const uno = e => visto.push('uno ' + e.type);
        p.addEventListener('click', uno);
        p.onclick = () => visto.push('on');
        b.addEventListener('click', () => visto.push('dentro'), { once: true });
        eq(document.body.appendChild(p), p);
        // Uno registrado despues no pisa a los trasladados.
        p.addEventListener('click', () => visto.push('dos'));
        p.addEventListener('click', uno);
        b.click();
        eq(visto.join(), 'dentro,uno click,on,dos');
        visto = [];
        p.removeEventListener('click', uno);
        b.click();
        eq(visto.join(), 'on,dos');
        eq(typeof p.onclick, 'function');
        "#,
    );
}

#[test]
fn un_marco_fuera_del_documento_cambia_de_ventana() {
    // El SDK de anuncios de Google crea su marco en otro documento, le pone un oyente de `load`
    // y lo inserta en la pagina.
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe'); document.body.appendChild(f);
        const cd = f.contentDocument;
        const i = cd.createElement('iframe');
        i.style.opacity = '0';
        i.addEventListener('load', () => {});
        eq(document.body.appendChild(i), i);
        eq(i.ownerDocument, document); eq(typeof i.contentWindow, 'object'); eq(i.contentWindow.parent, window);
        // Uno que ya esta en un documento no se traslada.
        throws(() => cd.body.appendChild(i), 'NotSupportedError');
        eq(i.parentNode, document.body);
        "#,
    );
}

#[test]
fn un_video_sin_nada_cargado_cambia_de_ventana() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe'); document.body.appendChild(f);
        const cd = f.contentDocument;
        const caja = cd.createElement('div'), v = cd.createElement('video');
        v.style.width = '100%';
        v.setAttribute('playsinline', 'true');
        caja.appendChild(v);
        eq(document.body.appendChild(caja), caja);
        eq(v.ownerDocument, document); eq(caja.firstChild, v); eq(v.style.width, '100%'); eq(v.paused, true);
        "#,
    );
}

#[test]
fn el_traslado_sujeta_lo_que_lleva_mientras_recoge() {
    // Con el recolector en cada punto seguro: las funciones de los oyentes y los objetos que
    // van con cada nodo solo los guarda el traslado mientras crea los almacenes nuevos.
    let (mut w, _) = window();
    w.runtime().set_gc_stress(true);
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe'); document.body.appendChild(f);
        const cd = f.contentDocument;
        window.visto = [];
        const caja = cd.createElement('div'); cd.body.appendChild(caja);
        for (let i = 0; i < 4; i++) {
            const b = cd.createElement('b'); caja.appendChild(b);
            b.addEventListener('click', () => visto.push('o' + i));
            b.onclick = () => visto.push('h' + i);
            b.style.width = i + 'px'; b.classList.add('c' + i); b.dataset.k = i; b.children.length;
        }
        document.body.appendChild(caja);
        // Basura nueva: el hueco de algo liberado antes de tiempo se reutilizaria.
        window.basura = [];
        for (let i = 0; i < 100; i++) basura.push(function () { return i; }, { i }, [i]);
        for (const b of caja.children) b.click();
        eq(visto.join(), 'o0,h0,o1,h1,o2,h2,o3,h3');
        eq([...caja.children].map(b => [b.style.width, b.classList.value, b.dataset.k, b.children.length].join(' ')).join(), '0px c0 0 0,1px c1 1 0,2px c2 2 0,3px c3 3 0');
        "#,
    );
}

#[test]
fn un_traslado_que_se_queda_sin_memoria_deja_los_oyentes_en_su_ventana() {
    let (mut w, _) = window();
    w.runtime().register_function("apretar", 0, |rt, _| {
        // La siguiente reserva del monton ya no cabe: la primera del traslado.
        rt.set_heap_limit(1);
        Ok(rsm_js::Value::UNDEFINED)
    });
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe'); document.body.appendChild(f);
        const cd = f.contentDocument;
        window.visto = [];
        const b = cd.createElement('b'); cd.body.appendChild(b);
        b.addEventListener('click', () => visto.push('o'));
        b.onclick = () => visto.push('h');
        window.b = b; window.cd = cd; window.destino = document.body;
        "#,
    );
    let r = w.eval("apretar(); destino.appendChild(b)", "prueba.js");
    w.runtime().set_heap_limit(rsm_js::Limits::default().heap_bytes);
    assert!(r.is_err(), "el traslado debia fallar: {r:?}");
    check(
        &mut w,
        r#"
        eq(b.ownerDocument, cd, 'sigue en su documento');
        b.click(); eq(visto.join(), 'o,h');
        // Y con memoria se traslada con ellos.
        document.body.appendChild(b); visto.length = 0; b.click(); eq(visto.join(), 'o,h');
        "#,
    );
}

#[test]
fn atributos_reemplazables_en_el_propio_global() {
    // Como en los navegadores, `parent`, `self`, `frames` y `length` son accesores propios del
    // global (quantummetric los lee con `getOwnPropertyDescriptor(window, 'parent')`), y
    // asignarles los sustituye.
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const d = Object.getOwnPropertyDescriptor(window, 'parent');
        eq(typeof d.get + typeof d.set + d.enumerable + d.configurable, 'functionfunctiontruetrue');
        eq(d.get.call(window), window);
        eq(Object.getOwnPropertyDescriptor(Window.prototype, 'parent'), undefined);
        const f = document.createElement('iframe'); document.body.appendChild(f);
        const cw = f.contentWindow;
        eq(Object.getOwnPropertyDescriptor(cw, 'parent').get.call(cw), window);
        eq(cw.eval('var self = 5; self'), 5);
        eq(typeof Object.getOwnPropertyDescriptor(cw, 'self').value, 'number');
        eq(cw.eval('frames.length'), 0);
        "#,
    );
}

/// Casos de la revision de seguridad del traslado de nodos entre ventanas.
/// Los objetos de medios que citan un nodo (la `TextTrack` de un `<track>`, la de una pista
/// anadida, un `MediaSource` adjunto) impiden trasladarlo: si no, citarian un nodo de otra ventana.
#[test]
fn objetos_de_medios_impiden_el_traslado() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe'); document.body.appendChild(f);
        const cd = f.contentDocument;
        // Un <track> cuya TextTrack existe ya no se traslada.
        const tr = document.createElement('track'); document.body.appendChild(tr);
        const t = tr.track;
        throws(() => cd.body.appendChild(tr), 'NotSupportedError');
        eq(tr.ownerDocument, document); eq(tr.track, t);
        // Sin su TextTrack, si.
        const tr2 = document.createElement('track'); document.body.appendChild(tr2);
        eq(cd.body.appendChild(tr2), tr2); eq(tr2.ownerDocument, cd);
        "#,
    );
}

#[test]
fn traslado_entre_ventanas_sin_estado_colgante() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const mk = () => { const f = document.createElement('iframe'); document.body.appendChild(f); return [f, f.contentDocument, f.contentWindow]; };
        // Scripts de SVG (inertes o ya ejecutados): no se trasladan ni se ejecutan.
        window.out = 'no';
        let [f, cd] = mk();
        const d = cd.createElement('div'); cd.body.appendChild(d);
        d.innerHTML = '<svg><script>top.out = "ejecutado"</script></svg>';
        throws(() => document.body.appendChild(d), 'NotSupportedError');
        eq(window.out, 'no'); eq(d.parentNode, cd.body);
        window.cuenta = 0;
        const s = cd.createElementNS('http://www.w3.org/2000/svg', 'script'); s.textContent = 'top.cuenta++'; cd.body.appendChild(s);
        eq(window.cuenta, 1);
        throws(() => document.body.appendChild(s), 'NotSupportedError');
        eq(window.cuenta, 1);
        // Una insercion no valida no saca el nodo de su documento.
        const p = document.createElement('p'); p.id = 'p'; document.body.appendChild(p);
        const t = cd.createTextNode('x'); cd.body.appendChild(t);
        throws(() => t.appendChild(p), 'HierarchyRequestError');
        throws(() => cd.body.replaceChild(p, cd.createElement('i')), 'NotFoundError');
        eq(document.getElementById('p'), p); eq(p.ownerDocument, document);
        // Con rangos, iteradores u observadores sobre el subarbol, no se traslada.
        const e = cd.createElement('div'); e.innerHTML = '<b>uno</b>';
        const r = cd.createRange(); r.selectNodeContents(e.firstChild);
        throws(() => document.body.appendChild(e), 'NotSupportedError');
        r.detach && r.detach();
        const e2 = cd.createElement('div'); cd.body.appendChild(e2);
        new (f.contentWindow.MutationObserver)(() => {}).observe(e2, { childList: true });
        throws(() => document.body.appendChild(e2), 'NotSupportedError');
        const e3 = cd.createElement('div'); const it = cd.createNodeIterator(e3);
        throws(() => document.body.appendChild(e3), 'NotSupportedError');
        // El contenido de una plantilla se queda en su plantilla.
        const tp = cd.createElement('template'); tp.innerHTML = '<b>1</b>'; cd.body.appendChild(tp);
        const c = tp.content;
        throws(() => document.body.appendChild(c), 'NotSupportedError');
        eq(tp.content, c); eq(tp.innerHTML, '<b>1</b>');
        // Un texto que corre JS no deja el nodo duplicado ni perdido.
        const x = document.createElement('p'); x.id = 'x'; document.body.appendChild(x);
        cd.body.append(x, { toString() { document.body.appendChild(x); return 'a'; } });
        eq(x.ownerDocument, cd); eq(x.parentNode, cd.body); eq(document.getElementById('x'), null);
        const y = document.createElement('p'); document.body.appendChild(y);
        throws(() => cd.body.append(y, { toString() { throw new Error('boom'); } }));
        eq(y.parentNode, document.body);
        // Ida y vuelta muchas veces.
        const q = document.createElement('p'); q.dato = 1;
        for (let i = 0; i < 200; i++) { cd.body.appendChild(q); document.body.appendChild(q); }
        eq(q.dato, 1); eq(q.ownerDocument, document);
        // Ventanas cerradas: ni se les trae ni se les lleva nada.
        const [g, gd, gw] = mk();
        const b = gd.body, ap = gw.Node.prototype.appendChild, el = gd.createElement('div');
        g.remove();
        const z = document.createElement('p'); z.id = 'z'; document.body.appendChild(z);
        throws(() => ap.call(b, z), 'TypeError');
        throws(() => document.body.appendChild(el), 'TypeError');
        throws(() => b.appendChild(z), 'TypeError');
        eq(document.getElementById('z'), z);
        "#,
    );
}

#[test]
fn lo_trasladado_no_queda_retenido_por_su_ventana_de_origen() {
    // La ventana de origen suelta el envoltorio (guardian y almacen privado): cuando nadie lo
    // alcanza, se recoge.
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe'); document.body.appendChild(f);
        window.cd = f.contentDocument;
        "#,
    );
    let (nodes, wraps) = (w.node_count(), w.wrapper_count());
    check(
        &mut w,
        r#"
        (() => {
            const p = document.createElement('p'); p.innerHTML = '<b>x</b><i>y</i>';
            const b = p.firstChild; b.dato = 1;
            const suelto = document.createElement('div'); suelto.appendChild(document.createElement('span'));
            window.refs = [new WeakRef(p), new WeakRef(b), new WeakRef(suelto.firstChild)];
            cd.body.appendChild(p);
            cd.body.appendChild(suelto.firstChild);
            p.remove();
            cd.body.lastChild.remove();
        })();
        "#,
    );
    for _ in 0..4 {
        w.run_tasks(2);
        w.collect_garbage();
    }
    check(&mut w, "eq(refs.map(r => r.deref() === undefined).join(), 'true,true,true')");
    // Y en la ventana de origen no quedan ni sus nodos ni sus envoltorios.
    assert!(w.node_count() <= nodes && w.wrapper_count() <= wraps, "{} {} -> {} {}", nodes, wraps, w.node_count(), w.wrapper_count());
}

#[test]
fn colecciones_de_otra_ventana_dan_sus_propios_nodos() {
    // Los ganchos indexados y con nombre corren en el realm de su ventana: el envoltorio que
    // crean es de esa ventana, no de la que pregunta (antes daba nodos de la otra o lanzaba).
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe'); document.body.appendChild(f);
        const cw = f.contentWindow, cd = f.contentDocument;
        for (let i = 0; i < 40; i++) document.body.appendChild(document.createElement('b')).id = 'top' + i;
        cd.body.innerHTML = '<span id=s0></span><span id=s1></span><span id=s2></span><span id=s3></span>';
        const el = cd.body.children[3];
        eq(el.id, 's3'); eq(el, cd.getElementById('s3')); eq(el.parentNode, cd.body); eq(cd.body.contains(el), true);
        const e2 = cd.getElementsByTagName('span')[2];
        eq(e2.id + ' ' + (e2 === cd.getElementById('s2')), 's2 true');
        eq(cd.getElementsByTagName('span').namedItem('s1').id, 's1');
        // Y al reves: una coleccion de la pagina leida desde el marco.
        for (let i = 0; i < 30; i++) cd.body.appendChild(cd.createElement('i')).id = 'marco' + i;
        const host = document.createElement('div'); document.body.appendChild(host);
        host.innerHTML = '<u id=u0></u><u id=u1></u><u id=u2></u>';
        cw.c = host.children;
        const u = cw.eval('c[2]');
        eq(u.id, 'u2'); eq(u, document.getElementById('u2'));
        u.id = 'cambiado';
        eq(host.innerHTML, '<u id="u0"></u><u id="u1"></u><u id="cambiado"></u>');
        eq(Array.from(cd.body.children).map(x => x.id).filter(x => !/^marco|^s/.test(x)).join(), '');
        f.remove();
        window.host = host;
        "#,
    );
    for _ in 0..3 {
        w.collect_garbage();
        w.run_tasks(2);
    }
    check(&mut w, "eq(host.children[2].id, 'cambiado')");
}

#[test]
fn nodo_de_un_marco_quitado_sigue_funcionando() {
    // Un nodo creado en un marco en blanco y movido a la pagina conserva el prototipo del marco;
    // al quitar el marco sus metodos siguen sirviendo sobre el nodo, que ya es de la pagina.
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe'); document.body.append(f);
        const p = f.contentWindow.document.createElement('p'); p.textContent = 'hola';
        document.body.appendChild(p);
        f.remove();
        eq(document.body.lastChild, p);
        eq(p.nodeName, 'P'); eq(p.textContent, 'hola'); eq(document.body.lastChild.nodeName, 'P');
        p.setAttribute('id', 'q'); eq(document.getElementById('q'), p);
        "#,
    );
}

#[test]
fn los_realms_de_los_marcos_quitados_se_sueltan_tras_usarlos() {
    // Las raices tienen dueno: las que la ventana del marco crea de si misma (oyentes, nodos
    // separados, temporizadores, modulos, mensajes) no deben sostener su realm al quitarlo.
    let (mut w, sh) = window();
    w.runtime().take_released_realms();
    js(
        &mut w,
        "for (let i = 0; i < 8; i++) {
           const f = document.createElement('iframe'); document.body.appendChild(f);
           const win = f.contentWindow, doc = f.contentDocument;
           win.eval(`const d = document.createElement('div'); d.innerHTML = '<p><b>x</b></p>'; document.body.append(d);
             d.addEventListener('x', () => d); d.dataset.a = 1; d.classList.add('c'); const p = d.firstChild; d.remove();
             setTimeout(() => d, 1000); new MutationObserver(() => {}).observe(document.body, { childList: true });
             document.body.append(document.createElement('span')); queueMicrotask(() => p); Promise.reject(new Error('marco'));
             parent.postMessage('hola', '*'); window.addEventListener('message', () => d); window.postMessage(1, '*');`);
           doc.body.addEventListener('y', () => win);
           doc.body.appendChild(doc.createElement('em')).remove();
           document.body.append(doc.createElement('i'));
         }",
    );
    w.run_tasks(100);
    w.collect_garbage();
    w.run_tasks(100);
    js(&mut w, "for (const f of [...document.querySelectorAll('iframe')]) f.remove(); document.body.textContent = ''");
    w.run_tasks(100);
    w.collect_garbage();
    js(&mut w, "0");
    w.collect_garbage();
    assert_eq!(w.runtime().take_released_realms().len(), 8, "{:?}", errors(&sh));
}

#[test]
fn document_write_reabre_el_documento_en_blanco() {
    let (mut w, sh) = window();
    w.fire_load();
    check(
        &mut w,
        r#"
        window.log = [];
        const f = document.createElement('iframe'); document.body.appendChild(f);
        window.f = f;
        const d = f.contentDocument, cw = f.contentWindow;
        cw.previa = 1;
        d.body.appendChild(d.createElement('i')).id = 'previo';
        f.addEventListener('load', () => log.push('load del elemento'));
        d.write('<p id=a>uno</p><scr' + 'ipt>parent.log.push("en linea " + window.previa + " " + document.readyState + " " + !!document.getElementById("previo"));'
            + 'addEventListener("load", () => parent.log.push("load del marco"));document.addEventListener("DOMContentLoaded", () => parent.log.push("dcl"))</scr' + 'ipt>');
        // Todo de inmediato, en la misma ventana y el mismo documento, ya vaciado.
        eq(log.join(), 'en linea 1 loading false');
        eq(d.readyState, 'loading');
        eq(d.getElementById('a').textContent, 'uno');
        eq(d.getElementById('previo'), null);
        eq(f.contentDocument, d);
        eq(f.contentWindow, cw);
        eq(d.URL, document.URL);
        d.writeln('<p id=b>dos</p>');
        eq(d.getElementById('b').textContent, 'dos');
        d.close();
        // `close` acaba el documento en el acto.
        "#,
    );
    check(
        &mut w,
        r#"
        eq(log.join(), 'en linea 1 loading false,dcl,load del marco,load del elemento');
        const d = f.contentDocument;
        eq(d.readyState, 'complete');
        // Volver a escribir, ya cerrado, abre otra vez.
        d.write('<p id=c>tres</p>');
        eq(d.getElementById('a'), null);
        eq(d.getElementById('c').textContent, 'tres');
        log.length = 0;
        d.open(); d.write('<body onload="parent.log.push(\'onload\')">x'); d.close();
        "#,
    );
    assert_eq!(js(&mut w, "log.join()"), "onload,load del elemento");
    assert!(errors(&sh).is_empty(), "{:?}", errors(&sh));
}

#[test]
fn un_script_externo_escrito_en_un_marco_se_pide_por_la_pagina() {
    let (mut w, sh) = window();
    js(
        &mut w,
        "window.log = []; const f = document.createElement('iframe'); document.body.appendChild(f); window.f = f;
         const d = f.contentDocument;
         d.write('<scr' + 'ipt src=\"/ext.js\"></scr' + 'ipt><p id=b></p><scr' + 'ipt>parent.log.push(\"despues \" + window.ext)</scr' + 'ipt>');
         d.close(); 1",
    );
    // Hasta que llega, lo escrito detras no se analiza.
    assert_eq!(js(&mut w, "log.join() + '|' + !!f.contentDocument.getElementById('b')"), "|false");
    answer(&mut w, &sh, "/ext.js", "window.ext = 'si'; parent.log.push('externo ' + (document.currentScript.src.endsWith('/ext.js')))");
    w.run_tasks(100);
    assert_eq!(
        js(&mut w, "log.join() + '|' + !!f.contentDocument.getElementById('b') + '|' + f.contentDocument.readyState"),
        "externo true,despues si|true|complete"
    );
    assert!(errors(&sh).is_empty(), "{:?}", errors(&sh));
    // Si el marco se quita antes de que llegue, no corre nada; y la ventana retirada no pide mas.
    js(
        &mut w,
        "log.length = 0; const g = document.createElement('iframe'); document.body.appendChild(g); window.gd = g.contentDocument;
         gd.write('<scr' + 'ipt src=\"/tarde.js\"></scr' + 'ipt>'); g.remove(); 1",
    );
    answer(&mut w, &sh, "/tarde.js", "parent.log.push('tarde'); log.push('tarde')");
    let antes = sh.fetches.borrow().len();
    js(&mut w, "const s = gd.createElement('script'); s.src = '/nada.js'; gd.documentElement.appendChild(s); 1");
    w.run_tasks(100);
    assert_eq!(js(&mut w, "log.join()"), "");
    assert_eq!(sh.fetches.borrow().len(), antes);
}

/// Contesta a la peticion de `path` con el script `code`.
fn answer(w: &mut rsm_webapi::Window, sh: &Shared, path: &str, code: &str) {
    let reqs: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow().clone();
    let (id, r) = reqs.iter().find(|r| r.1.url.ends_with(path)).cloned().expect("la peticion llega al Host de la pagina");
    let head = ResponseHead {
        url: r.url,
        status: 200,
        status_text: "OK".into(),
        headers: vec![("content-type".into(), "text/javascript".into())],
        response_type: "basic".into(),
        redirected: false,
    };
    w.fetch_response(id, &head);
    w.fetch_data(id, code.as_bytes());
    w.fetch_finished(id, true);
}

/// El `n`-esimo `iframe` de la pagina.
fn iframe(w: &rsm_webapi::Window, n: usize) -> rsm_dom::NodeId {
    let d = w.document();
    d.descendants(d.root()).filter(|x| d.element(*x).is_some_and(|e| e.is_html("iframe"))).nth(n).expect("iframe")
}

#[test]
fn una_url_javascript_en_un_marco_corre_en_su_ventana_en_blanco() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"window.log = [];
        const add = (src, sandbox) => { const f = document.createElement('iframe'); if (sandbox !== undefined) f.setAttribute('sandbox', sandbox); f.src = src; f.onload = () => log.push('load de mas'); document.body.appendChild(f); return f; };
        add("javascript:'<p id=j>js</p><scr'+'ipt>parent.log.push(\\'escrito \\' + location.href + \\' \\' + (parent === top))</scr'+'ipt>'");
        add("javascript:parent.log.push('sin cadena');void 0");
        add("javascript:parent.log.push('aislado')", '');
        add("javascript:parent.log.push('sin scripts')", 'allow-same-origin');
        add("JavaScript:parent.log.push(%22codificado%22)", 'allow-same-origin allow-scripts'); 1"#,
    );
    for n in 0..5 {
        let node = iframe(&w, n);
        w.javascript_frame(node, false);
        // Otro cambio del elemento no lo repite.
        w.javascript_frame(node, false);
    }
    // No es sincrono.
    assert_eq!(js(&mut w, "log.join()"), "");
    w.run_tasks(100);
    assert_eq!(js(&mut w, "log.join()"), "escrito about:blank true,sin cadena,codificado");
    check(
        &mut w,
        r#"
        const [a, b] = document.querySelectorAll('iframe');
        eq(a.contentDocument.getElementById('j').textContent, 'js');
        eq(a.contentDocument.URL, 'about:blank');
        eq(b.contentDocument.body.innerHTML, '');
        "#,
    );
    // Quitado o con otra direccion antes de su turno, no corre.
    js(
        &mut w,
        "log.length = 0; for (const f of document.querySelectorAll('iframe')) f.remove(); const f = document.createElement('iframe'); f.src = \"javascript:parent.log.push('quitado')\"; document.body.appendChild(f); 1",
    );
    let node = iframe(&w, 0);
    w.javascript_frame(node, false);
    js(&mut w, "document.querySelector('iframe').remove()");
    w.run_tasks(100);
    assert_eq!(js(&mut w, "log.join()"), "");
    assert!(errors(&sh).is_empty(), "{:?}", errors(&sh));
}

#[test]
fn una_url_javascript_sigue_la_csp_de_quien_crea_el_marco() {
    let casos = [("script-src 'self' 'unsafe-inline'", "corre"), ("script-src 'self'", ""), ("script-src 'nonce-abc' 'unsafe-inline'", "")];
    for (csp, want) in casos {
        let (mut w, _) =
            window_with("<!DOCTYPE html><body></body>", WindowOptions { url: "https://example.test/".into(), csp: vec![csp.into()], ..Default::default() });
        js(
            &mut w,
            "window.log = []; const f = document.createElement('iframe'); f.src = \"javascript:parent.log.push('corre')\"; document.body.appendChild(f); 1",
        );
        let node = iframe(&w, 0);
        w.javascript_frame(node, false);
        w.run_tasks(100);
        assert_eq!(js(&mut w, "log.join()"), want, "{csp}");
    }
}

#[test]
fn navegar_a_una_url_javascript_corre_en_la_ventana_de_destino() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"window.log = [];
        document.body.innerHTML = '<iframe name=m></iframe><a id=a></a><map><area id=r></map><form id=f></form>';
        const m = document.querySelector('iframe').contentWindow;
        const go = (id, href, target) => { const e = document.getElementById(id); e.href = href; e.target = target || ''; e.click(); };
        go('a', "javascript:log.push('enlace');void 0");
        go('r', "javascript:log.push(%22area%22)", '_self');
        go('a', "javascript:parent.log.push('marco ' + (window === parent))", 'm');
        go('a', "javascript:log.push('ventana nueva')", '_blank');
        const f = document.getElementById('f'); f.action = "javascript:log.push('formulario')"; f.submit();
        location.href = "javascript:log.push('location')";
        window.open("javascript:log.push('open')", '_self');
        window.open("javascript:parent.log.push('open en el marco')", 'm'); 1"#,
    );
    // No es sincrono.
    assert_eq!(js(&mut w, "log.join()"), "");
    w.run_tasks(100);
    assert_eq!(js(&mut w, "log.sort().join()"), "area,enlace,formulario,location,marco false,open,open en el marco");
    // Una cadena es el documento nuevo del destino.
    js(&mut w, r#"go('a', "javascript:'<p id=n>nuevo</p>'", 'm'); 1"#);
    w.run_tasks(100);
    assert_eq!(js(&mut w, "m.document.getElementById('n').textContent + ' ' + m.location.href"), "nuevo about:blank");
    js(&mut w, r#"location.href = "javascript:'<p id=n>otro</p>'"; 1"#);
    w.run_tasks(100);
    assert_eq!(js(&mut w, "document.getElementById('n').textContent + ' ' + !!document.getElementById('a')"), "otro false");
    assert!(sh.navigations.borrow().is_empty());
    assert!(errors(&sh).is_empty(), "{:?}", errors(&sh));
}

#[test]
fn navegar_a_una_url_javascript_sigue_la_csp_de_quien_navega() {
    // El hash (el del integrador de pruebas) es el de la URL entera y solo vale con `'unsafe-hashes'`.
    let hash = "'sha256-A0ebMfwsNB6EDJ7+2uWqOGrUVyfh9m3YoToCemEjcCI='";
    let casos = [
        ("script-src 'nonce-abc' 'unsafe-inline'".to_string(), "script-src-elem inline"),
        (format!("script-src {hash}"), "script-src-elem inline"),
        // `script-src-attr` no cuenta para navegar.
        (format!("script-src-elem 'unsafe-hashes' {hash}; script-src-attr 'none'"), "corre"),
        ("script-src 'unsafe-inline'".to_string(), "corre"),
    ];
    for (csp, want) in casos {
        let (mut w, _) =
            window_with("<!DOCTYPE html><body></body>", WindowOptions { url: "https://example.test/".into(), csp: vec![csp.clone()], ..Default::default() });
        js(
            &mut w,
            "window.log = []; window.navigated = () => log.push('corre');
             document.addEventListener('securitypolicyviolation', e => log.push(e.violatedDirective + ' ' + e.blockedURI));
             const a = document.createElement('a'); a.href = 'javascript:navigated();'; document.body.appendChild(a); a.click(); 1",
        );
        w.run_tasks(100);
        assert_eq!(js(&mut w, "log.join()"), want, "{csp}");
    }
}

#[test]
fn a_otra_ventana_por_su_location_decide_la_csp_de_quien_navega() {
    let (mut w, _) = window_with(
        "<!DOCTYPE html><body></body>",
        WindowOptions { url: "https://example.test/".into(), csp: vec!["script-src 'self'".into()], ..Default::default() },
    );
    js(
        &mut w,
        "window.log = []; document.body.appendChild(document.createElement('iframe'));
         document.addEventListener('securitypolicyviolation', e => log.push(e.effectiveDirective + ' ' + e.blockedURI));
         document.querySelector('iframe').contentWindow.location.href = \"javascript:parent.log.push('corre')\"; 1",
    );
    w.run_tasks(100);
    assert_eq!(js(&mut w, "log.join()"), "script-src-elem inline");
}

#[test]
fn a_otra_ventana_decide_la_csp_de_quien_llama_este_donde_este() {
    // Quien pide la navegacion es un documento en blanco con una politica mas estricta que la del
    // destino: decide la suya, vaya a quien lo contiene o a un hermano.
    let (mut w, _) = window();
    js(
        &mut w,
        r#"window.log = []; window.corre = s => log.push(s);
        document.body.innerHTML = '<iframe></iframe><iframe></iframe>';
        const [a, b] = [...document.querySelectorAll('iframe')].map(f => f.contentWindow);
        const meta = a.document.createElement('meta');
        meta.httpEquiv = 'Content-Security-Policy'; meta.content = "script-src 'unsafe-eval'";
        a.document.head.appendChild(meta);
        a.document.addEventListener('securitypolicyviolation', e => log.push('aviso'));
        b.corre = corre;
        a.eval("parent.location.href = \"javascript:corre('padre')\"");
        a.eval("parent.frames[1].location.href = \"javascript:corre('hermano')\"");
        a.eval("parent.open(\"javascript:corre('open')\", '_self')");
        a.eval("setTimeout(parent.location.assign.bind(parent.location, \"javascript:corre('atada')\"))"); 1"#,
    );
    w.run_tasks(100);
    // La funcion atada no lleva a nadie en la pila: sin saber quien pide, no corre ni avisa.
    assert_eq!(js(&mut w, "log.sort().join()"), "aviso,aviso,aviso");
}

#[test]
fn un_marco_aislado_no_navega_con_javascript_a_quien_lo_contiene() {
    // La misma regla que una navegacion normal: sin `allow-top-navigation` no toca la ventana de
    // arriba, aunque sea de su origen; la suya si.
    for (sandbox, want) in [
        ("allow-scripts allow-same-origin", "propia"),
        ("allow-scripts allow-same-origin allow-top-navigation", "location,open,parent,propia,top"),
        // Solo con un gesto del usuario, y aqui no lo hay.
        ("allow-scripts allow-same-origin allow-top-navigation-by-user-activation", "propia"),
    ] {
        let (mut w, _) = window();
        js(
            &mut w,
            &format!(
                r#"window.log = [];
                const f = document.createElement('iframe'); f.setAttribute('sandbox', '{sandbox}'); document.body.appendChild(f);
                const d = f.contentDocument;
                const go = (target, name) => {{
                    const a = d.createElement('a'); a.href = `javascript:top.log.push('${{name}}')`; a.target = target; d.body.appendChild(a); a.click();
                }};
                go('_top', 'top'); go('_parent', 'parent'); go('_self', 'propia');
                f.contentWindow.eval("parent.location.href = \"javascript:top.log.push('location')\"");
                f.contentWindow.eval("window.open(\"javascript:top.log.push('open')\", '_top')"); 1"#
            ),
        );
        w.run_tasks(100);
        assert_eq!(js(&mut w, "log.sort().join()"), want, "{sandbox}");
    }
    // El `sandbox` del documento de verdad, que dice el navegador, lo heredan sus marcos.
    let (mut w, _) = window_with(
        "<!DOCTYPE html><body></body>",
        WindowOptions { url: "https://example.test/".into(), sandbox_navigation: Some((false, false)), ..Default::default() },
    );
    js(
        &mut w,
        r#"window.log = []; const f = document.createElement('iframe'); document.body.appendChild(f);
        f.contentWindow.eval("parent.location.href = \"javascript:top.log.push('arriba')\"");
        f.contentWindow.eval("location.href = \"javascript:top.log.push('propia')\""); 1"#,
    );
    w.run_tasks(100);
    assert_eq!(js(&mut w, "log.join()"), "propia");
}

#[test]
fn los_intrinsecos_de_un_marco_en_blanco_sirven_tras_quitarlo() {
    // Hay paginas que toman de un `about:blank` sus constructores sin tocar y quitan el marco.
    let (mut w, sh) = window();
    js(
        &mut w,
        "const f = document.createElement('iframe'); document.body.appendChild(f);
         window.limpio = { TE: f.contentWindow.TextEncoder, A: f.contentWindow.Array, fetch: f.contentWindow.fetch, J: f.contentWindow.JSON };
         f.remove(); 1",
    );
    w.run_tasks(10);
    w.collect_garbage();
    check(
        &mut w,
        r#"
        eq(new limpio.TE().encode('ab').join(), '97,98');
        eq(limpio.A.of(1, 2).length, 2);
        eq(limpio.J.stringify({ a: 1 }), '{"a":1}');
        eq(typeof limpio.fetch, 'function');
        "#,
    );
    assert!(errors(&sh).is_empty(), "{:?}", errors(&sh));
}

#[test]
fn una_ventana_de_un_agente_sin_su_runtime_no_hace_nada() {
    // Lo que el integrador pida a una ventana sin prestarle el runtime, o tras retirarla, no
    // puede cerrar el proceso.
    let (mut w, sh) = window();
    let mut agent = w.share(1).expect("sin compartir");
    let pedir = |w: &mut rsm_webapi::Window| {
        assert!(w.lent_runtime().is_none());
        assert!(w.eval("1", "prueba").is_err());
        w.fire_load();
        w.finish_parsing();
        w.run_blocking_script();
        let root = w.document().root();
        w.run_tasks(8);
        w.next_wakeup();
        w.run_animation_frame(1.0);
        w.run_idle_callbacks(1.0);
        w.run_resize_observers();
        w.run_intersection_observers();
        w.set_timezone(&[]);
        w.gl_layers_changed(&[]);
        w.present_webgl();
        w.set_hidden(true);
        w.before_unload_within(std::time::Duration::from_millis(1));
        w.page_transition(false, true);
        w.resized();
        w.media_changed();
        w.history_traversed("about:blank", 0, None);
        w.fragment_navigated("about:blank#a", root);
        w.fail_pending_fetches();
        w.perf_presented();
        w.set_focus(None);
        w.clear_selection();
        w.selection();
        w.collect_garbage();
        w.gc_count();
        w.js_heap_bytes();
        w.unload(std::time::Duration::from_millis(1), true);
    };
    pedir(&mut w);
    w.lend(&mut agent);
    assert_eq!(js(&mut w, "1 + 1"), "2");
    w.retire();
    w.unlend(&mut agent);
    pedir(&mut w);
    assert!(errors(&sh).is_empty(), "{:?}", errors(&sh));
}

#[test]
fn en_un_marco_aislado_sin_scripts_no_corre_nada_de_lo_que_se_le_ponga() {
    let (mut w, _) = window();
    w.fire_load();
    check(
        &mut w,
        r#"
        window.ran = [];
        const f = document.createElement('iframe'); f.setAttribute('sandbox', 'allow-same-origin'); document.body.appendChild(f);
        const d = f.contentDocument;
        // Quitar el atributo no cambia el documento que ya esta.
        f.removeAttribute('sandbox');
        d.write('<scr' + 'ipt>parent.ran.push("escrito")</scr' + 'ipt><p onclick="parent.ran.push(\'atributo\')">x</p>');
        d.close();
        d.querySelector('p').click();
        const s = d.createElement('script'); s.textContent = 'parent.ran.push("insertado")'; d.body.appendChild(s);
        f.contentWindow.setTimeout('parent.ran.push("reloj")', 0);
        // Lo que la pagina de fuera pone en sus nodos si se oye, como en Chrome.
        d.querySelector('p').addEventListener('click', () => ran.push('de fuera'));
        d.querySelector('p').click();
        "#,
    );
    w.run_tasks(100);
    assert_eq!(js(&mut w, "ran.join()"), "de fuera");
}

/// El global de una ventana tiene el prototipo inmutable y `preventExtensions` falla, como en
/// Chrome (es un `WindowProxy` en la norma).
#[test]
fn a_window_keeps_its_prototype_and_stays_extensible() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe');
        document.body.appendChild(f);
        const t = g => { try { return String(g()); } catch (e) { return e.name; } };
        for (const g of [window, f.contentWindow]) {
          const proto = Object.getPrototypeOf(g);
          eq(t(() => Object.setPrototypeOf(g, {})), 'TypeError');
          eq(t(() => { g.__proto__ = {}; }), 'TypeError');
          eq(t(() => Reflect.setPrototypeOf(g, {})), 'false');
          eq(t(() => Reflect.setPrototypeOf(g, null)), 'false');
          eq(t(() => Reflect.setPrototypeOf(g, proto)), 'true');
          eq(t(() => Object.preventExtensions(g)), 'TypeError');
          eq(t(() => Object.freeze(g)), 'TypeError');
          eq(t(() => Reflect.preventExtensions(g)), 'false');
          eq(Object.isExtensible(g), true);
          eq(Object.getPrototypeOf(g), proto);
        }
        "#,
    );
}

/// Un `<meta>` de CSP puesto en el documento en blanco de un marco rige ese documento (y los que
/// cuelgan de el), no el que lo contiene. Como Chrome 159.
#[test]
fn un_meta_de_csp_en_un_marco_en_blanco_solo_rige_en_el() {
    let (mut w, _) = window_with("<!DOCTYPE html><body></body>", WindowOptions { url: "https://example.test/".into(), ..Default::default() });
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe'); document.body.appendChild(f);
        const d = f.contentDocument, m = d.createElement('meta');
        m.httpEquiv = 'Content-Security-Policy'; m.content = "script-src 'none'; form-action 'none'";
        d.head.appendChild(m);
        let hijo = 'si', padre = 'si';
        try { f.contentWindow.eval('1') } catch (e) { hijo = 'no' }
        try { eval('1') } catch (e) { padre = 'no' }
        eq(hijo, 'no'); eq(padre, 'si');
        "#,
    );
}

#[test]
fn un_marco_sin_allow_forms_no_envia_ni_ejecuta_la_accion_javascript() {
    // Como Chrome: ni validacion, ni `submit`, ni `javascript:`, ni `method=dialog`.
    for (sandbox, expected) in [("allow-scripts allow-same-origin", ""), ("allow-scripts allow-same-origin allow-forms", "submit invalid dialog ran")] {
        let (mut w, _) = window_with(
            &format!("<!DOCTYPE html><body><iframe sandbox='{sandbox}'></iframe>"),
            WindowOptions { url: "https://example.test/p".into(), ..Default::default() },
        );
        js(
            &mut w,
            "window.log = [];
             const d = document.querySelector('iframe').contentDocument;
             d.body.innerHTML = `<form id=j action=\"javascript:parent.log.push('ran')\"></form><form id=r><input required></form><form id=g method=dialog></form>`;
             const [j, r, g] = d.forms;
             j.onsubmit = () => log.push('submit');
             r.elements[0].oninvalid = () => log.push('invalid');
             g.onsubmit = () => log.push('dialog');
             j.requestSubmit(); r.requestSubmit(); g.requestSubmit(); 1",
        );
        w.run_tasks(20);
        assert_eq!(js(&mut w, "log.join(' ')"), expected, "{sandbox}");
    }
}

/// La cache de un accesor del global llama al getter de su ventana: un marco que recibe otra
/// ventana no hereda el documento de la anterior, y un atributo reemplazable se ve al cambiarlo.
#[test]
fn los_accesores_del_global_leidos_en_caliente_siguen_a_su_ventana() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const f = document.createElement('iframe'); document.body.appendChild(f);
        const hot = 'function lee() { return document; } for (let i = 0; i < 100; i++) lee();';
        f.contentWindow.eval(hot);
        const viejo = f.contentWindow.lee, primero = f.contentDocument;
        eq(viejo() === primero, true);
        f.remove(); document.body.appendChild(f);
        const segundo = f.contentDocument;
        eq(segundo === primero, false);
        f.contentWindow.eval(hot);
        eq(f.contentWindow.lee() === segundo, true);
        eq(viejo() === primero, true);
        function propio() { return document; }
        for (let i = 0; i < 100; i++) propio();
        eq(propio() === document, true);

        function yo() { return self; }
        for (let i = 0; i < 100; i++) yo();
        eq(yo() === window, true);
        self = 5;
        eq(yo(), 5);
        "#,
    );
}
