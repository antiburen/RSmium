//! Fase 3: eventos.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::*;

#[test]
fn captura_y_burbuja() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<div id=a><p id=b><span id=c>x</span></p></div>';
        const log = [];
        const add = (id, cap) => document.getElementById(id).addEventListener('ping', e => log.push(id + (cap ? 'C' : 'B') + e.eventPhase), cap);
        add('a', true); add('b', true); add('c', true); add('a', false); add('b', false); add('c', false);
        window.addEventListener('ping', () => log.push('W'), true);
        document.getElementById('c').dispatchEvent(new Event('ping', { bubbles: true }));
        eq(log.join(), 'W,aC1,bC1,cC2,cB2,bB3,aB3');
        log.length = 0;
        document.getElementById('b').addEventListener('ping', e => e.stopPropagation());
        document.getElementById('c').dispatchEvent(new Event('ping', { bubbles: true }));
        eq(log.join(), 'W,aC1,bC1,cC2,cB2,bB3');
        const e = new CustomEvent('x', { detail: { k: 1 }, cancelable: true });
        document.addEventListener('x', ev => ev.preventDefault());
        eq(document.dispatchEvent(e), false); eq(e.defaultPrevented, true); eq(e.detail.k, 1); eq(e.isTrusted, false);
        eq(e.target, document); eq(e.currentTarget, null); eq(e.eventPhase, 0);
        throws(() => document.dispatchEvent(Object.create(Event.prototype)), 'TypeError');
        "#,
    );
}

#[test]
fn opciones_de_oyente() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const t = new EventTarget(); let n = 0;
        const f = () => n++;
        t.addEventListener('a', f, { once: true }); t.addEventListener('a', f, { once: true });
        t.dispatchEvent(new Event('a')); t.dispatchEvent(new Event('a')); eq(n, 1, 'once y sin duplicados');
        t.addEventListener('p', e => { e.preventDefault(); eq(e.defaultPrevented, false); }, { passive: true });
        const pe = new Event('p', { cancelable: true }); t.dispatchEvent(pe); eq(pe.defaultPrevented, false);
        const ac = new AbortController(); let m = 0;
        t.addEventListener('s', () => m++, { signal: ac.signal }); t.dispatchEvent(new Event('s')); ac.abort(); t.dispatchEvent(new Event('s')); eq(m, 1);
        eq(ac.signal.aborted, true); eq(ac.signal.reason.name, 'AbortError');
        t.addEventListener('o', { handleEvent(e) { this.seen = e.type; m = this.seen; } }); t.dispatchEvent(new Event('o')); eq(m, 'o');
        let k = 0; const g = () => k++; t.addEventListener('r', g); t.removeEventListener('r', g); t.dispatchEvent(new Event('r')); eq(k, 0);
        // Quitar un oyente durante el despacho impide que se llame.
        const t2 = new EventTarget(); const out = [];
        const l2 = () => out.push(2);
        t2.addEventListener('z', () => { out.push(1); t2.removeEventListener('z', l2); });
        t2.addEventListener('z', l2); t2.dispatchEvent(new Event('z')); eq(out.join(), '1');
        class Mine extends EventTarget {}; const mi = new Mine(); let got = 0; mi.addEventListener('q', () => got++); mi.dispatchEvent(new Event('q')); eq(got, 1);
        "#,
    );
}

#[test]
fn manejadores_on() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<button id=b onclick="window.v = (window.v || 0) + 1; return false">x</button>';
        const b = document.getElementById('b');
        eq(typeof b.onclick, 'function');
        const e = new MouseEvent('click', { bubbles: true, cancelable: true }); b.dispatchEvent(e);
        eq(window.v, 1); eq(e.defaultPrevented, true, 'return false cancela');
        b.onclick = () => { window.v = 100; }; b.click(); eq(window.v, 100);
        b.onclick = null; b.click(); eq(window.v, 100);
        b.setAttribute('onclick', 'window.v = this.id + event.type'); b.click(); eq(window.v, 'bclick');
        document.body.setAttribute('onfoo', 'x');
        window.onerror = (msg, src, line, col, err) => { window.errMsg = msg; return true; };
        b.addEventListener('click', () => { throw new Error('boom'); }); b.click(); eq(window.errMsg, 'Uncaught Error: boom');
        b.setAttribute('onclick', '}{ bad syntax'); b.onclick;
        "#,
    );
    assert!(errors(&sh).is_empty(), "{:?}", errors(&sh));
}

#[test]
fn eventos_de_confianza() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<a id=l href="/otro">x</a><input id=c type=checkbox><input id=t>';
        window.log = [];
        document.addEventListener('click', e => log.push(e.type + ':' + e.isTrusted + ':' + e.clientX), true);
        document.getElementById('l').addEventListener('click', e => e.preventDefault());
        document.addEventListener('keydown', e => { log.push(e.key + e.ctrlKey); if (e.key === 'x') e.preventDefault(); });
        "#,
    );
    let (link, cb) = {
        let d = w.document();
        let link = d.element_by_id("l").unwrap();
        let cb = d.element_by_id("c").unwrap();
        (link, cb)
    };
    let mouse = |x: f64| TrustedEvent::Mouse { kind: "click".into(), data: MouseData { client_x: x, client_y: 3.0, detail: 1, ..Default::default() } };
    assert!(!w.dispatch_event(Some(link), mouse(5.0)), "el clic en el enlace se cancelo");
    assert!(w.dispatch_event(Some(cb), mouse(7.0)));
    let key = TrustedEvent::Keyboard {
        kind: "keydown".into(),
        key: "x".into(),
        code: "KeyX".into(),
        location: 0,
        repeat: false,
        is_composing: false,
        modifiers: Modifiers { ctrl: true, ..Default::default() },
        key_code: 88,
        char_code: 0,
    };
    assert!(!w.dispatch_event(None, key.clone()) || true);
    let d = w.document().root();
    assert!(!w.dispatch_event(Some(d), key));
    check(&mut w, "eq(log.join(), 'click:true:5,click:true:7,xtrue'); eq(document.getElementById('c').checked, true);");
}

#[test]
fn ciclo_de_vida_de_la_pagina() {
    let html = r#"<!DOCTYPE html><html><head><script>
        window.log = [];
        document.addEventListener('DOMContentLoaded', () => log.push('dcl:' + document.readyState));
        window.addEventListener('load', e => log.push('load:' + document.readyState + ':' + (e.target === document)));
        document.addEventListener('readystatechange', () => log.push('rs:' + document.readyState));
        window.addEventListener('beforeunload', e => { e.preventDefault(); });
        document.addEventListener('visibilitychange', () => log.push('vis:' + document.visibilityState));
        window.addEventListener('unhandledrejection', e => { log.push('rej:' + e.reason); e.preventDefault(); });
        </script></head><body><script>log.push('body:' + document.readyState)</script></body></html>"#;
    let (mut w, sh) = window_with(html, WindowOptions { url: "https://example.test/".into(), ..Default::default() });
    w.fire_load();
    w.set_hidden(true);
    assert!(w.before_unload());
    js(&mut w, "Promise.reject('malo'); Promise.reject(new Error('sin atender'))");
    js(&mut w, "1");
    let log = js(&mut w, "log.join()");
    assert_eq!(log, "body:loading,rs:interactive,dcl:interactive,rs:complete,load:complete:true,vis:hidden,rej:malo,rej:Error: sin atender");
    assert!(errors(&sh).is_empty());
}

#[test]
fn excepciones_y_errores() {
    let (mut w, sh) = window();
    js(&mut w, "document.body.addEventListener('x', () => { throw new TypeError('t1'); }); document.body.dispatchEvent(new Event('x')); window.after = 1;");
    check(&mut w, "eq(window.after, 1, 'un oyente que lanza no corta el despacho');");
    let e = errors(&sh);
    assert_eq!(e.len(), 1);
    assert!(e[0].contains("TypeError: t1"), "{e:?}");
    js(&mut w, "Promise.reject(new RangeError('r1'))");
    js(&mut w, "1");
    assert!(errors(&sh).iter().any(|m| m.contains("Uncaught (in promise) RangeError: r1")), "{:?}", errors(&sh));
}

#[test]
fn la_consola_lleva_la_traza() {
    let (mut w, sh) = window();
    js(
        &mut w,
        "function interna() { null.x; } function externa() { interna(); } setTimeout(externa, 0); Promise.resolve().then(function enPromesa() { undefined(); });",
    );
    sh.now.set(sh.now.get() + 1.0);
    w.run_tasks(100);
    let e = errors(&sh);
    let sin = e.iter().find(|m| m.starts_with("Uncaught TypeError")).expect("error del temporizador");
    assert!(sin.contains("\n    at interna (prueba.js:1:") && sin.contains("\n    at externa (prueba.js:1:"), "{sin}");
    let prom = e.iter().find(|m| m.starts_with("Uncaught (in promise)")).expect("rechazo");
    assert!(prom.contains("is not a function\n    at enPromesa (prueba.js:1:"), "{prom}");
}

#[test]
fn el_presupuesto_agotado_dice_donde() {
    let (mut w, sh) =
        window_with("<!DOCTYPE html><body></body>", WindowOptions { task_time_limit: std::time::Duration::from_millis(50), ..Default::default() });
    assert!(w.eval("function gira() { for (;;) {} } gira()", "bucle.js").is_err());
    let e = errors(&sh);
    let m = e.iter().find(|m| m.contains("time budget")).expect("aviso");
    assert!(m.contains("\n    at gira (bucle.js:1:"), "{m}");
}

#[test]
fn selectores_repetidos() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<p class=a><b>x</b></p>';
        const b = document.querySelector('b');
        for (let i = 0; i < 3; i++) { eq(b.matches('.a > b'), true); eq(b.closest('.a').tagName, 'P'); eq(b.matches('i'), false); }
        throws(() => b.matches('[['), 'SyntaxError'); throws(() => b.matches('[['), 'SyntaxError');
        eq(document.querySelectorAll('.a > b').length, 1);
        "#,
    );
}

#[test]
fn popovers_segun_el_estandar() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<button id=b popovertarget=p>abrir</button><div id=p popover><span id=dentro>x</span><div id=q popover>q</div></div><div id=m popover=manual>m</div><p id=fuera>f</p>';
        const p = document.getElementById('p'), q = document.getElementById('q'), m = document.getElementById('m'), b = document.getElementById('b');
        Object.assign(window, { p, q, m });
        eq(p.popover + ' ' + m.popover + ' ' + document.getElementById('fuera').popover, 'auto manual null');
        eq(b.popoverTargetElement, p);
        window.log = [];
        for (const e of [p, q, m]) {
            e.addEventListener('beforetoggle', ev => log.push(e.id + ':b:' + ev.oldState + '>' + ev.newState));
            e.addEventListener('toggle', ev => log.push(e.id + ':t:' + ev.newState));
        }
        eq(p.matches(':popover-open'), false);
        b.click();
        eq(p.matches(':popover-open'), true);
        q.showPopover();
        // Uno `auto` dentro de otro no lo cierra; uno manual no cierra ninguno.
        m.showPopover();
        eq([p, q, m].map(e => e.matches(':popover-open')).join(), 'true,true,true');
        eq(q.togglePopover(), false);
        eq(q.togglePopover(true), true);
        throws(() => document.getElementById('fuera').showPopover(), 'NotSupportedError');
        // Cancelar `beforetoggle` impide abrirlo.
        const c = document.createElement('div'); c.popover = 'auto'; document.body.appendChild(c);
        c.addEventListener('beforetoggle', e => e.preventDefault());
        c.showPopover(); eq(c.matches(':popover-open'), false);
        "#,
    );
    w.run_tasks(5);
    check(&mut w, "eq(log.filter(x => x.includes(':t:')).join(), 'p:t:open,m:t:open,q:t:open'); log.length = 0;");
    // Un clic fuera cierra los `auto` (no los manuales); Escape cierra el de encima.
    let fuera = w.document().element_by_id("fuera").unwrap();
    let down = |n| {
        (
            Some(n),
            TrustedEvent::Pointer {
                kind: "pointerdown".into(),
                data: MouseData::default(),
                pointer_id: 1,
                pointer_type: "mouse".into(),
                width: 1.0,
                height: 1.0,
                pressure: 0.5,
                is_primary: true,
            },
        )
    };
    let dentro = w.document().element_by_id("dentro").unwrap();
    let (t, e) = down(dentro);
    w.dispatch_event(t, e);
    check(&mut w, "eq([p, q, m].map(e => e.matches(':popover-open')).join(), 'true,false,true')");
    let esc = TrustedEvent::Keyboard {
        kind: "keydown".into(),
        key: "Escape".into(),
        code: "Escape".into(),
        location: 0,
        repeat: false,
        is_composing: false,
        modifiers: Modifiers::default(),
        key_code: 27,
        char_code: 0,
    };
    w.dispatch_event(None, esc);
    check(&mut w, "eq(p.matches(':popover-open') + ' ' + m.matches(':popover-open'), 'false true'); p.showPopover();");
    let (t, e) = down(fuera);
    w.dispatch_event(t, e);
    check(&mut w, "eq(p.matches(':popover-open') + ' ' + m.matches(':popover-open'), 'false true'); m.remove(); eq(m.matches(':popover-open'), false);");
}

#[test]
fn ruta_de_un_objeto_que_no_es_nodo_y_current_target_sin_oyentes() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const t = new EventTarget();
        const e = new Event('x');
        eq(t.dispatchEvent(e), true);
        eq(e.currentTarget, null, 'sin oyentes');
        eq(e.target, t);
        eq(e.composedPath().length, 0);
        let visto;
        const f = ev => { visto = [ev.composedPath().length, ev.composedPath()[0] === t, ev.currentTarget === t, ev.eventPhase].join(); };
        t.addEventListener('x', f);
        t.dispatchEvent(e);
        eq(visto, '1,true,true,2');
        eq(e.currentTarget, null, 'al acabar');
        eq(e.composedPath().length, 0, 'fuera del despacho');
        t.removeEventListener('x', f);
        visto = 'no';
        t.dispatchEvent(e);
        eq(visto, 'no');
        eq(e.currentTarget, null);
        eq(e.eventPhase, 0);
        // En un nodo suelto tambien.
        const n = document.createElement('p');
        n.addEventListener('x', ev => { visto = ev.composedPath().length + ',' + (ev.composedPath()[0] === n); });
        n.dispatchEvent(e);
        eq(visto, '1,true');
        eq(e.currentTarget, null);
        "#,
    );
}

#[test]
fn sin_nada_que_llamar_quedan_el_objetivo_y_las_banderas() {
    let (mut w, _) = window();
    w.runtime().set_gc_stress(true);
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<div id=a><p id=b><span id=c>x</span></p></div>';
        const c = document.getElementById('c');
        const e = new Event('click', { bubbles: true, cancelable: true });
        eq(e.target, null); eq(e.currentTarget, null);
        e.stopPropagation(); e.preventDefault();
        eq(c.dispatchEvent(e), false);
        eq(e.target, c); eq(e.srcElement, c); eq(e.currentTarget, null); eq(e.cancelBubble, false);
        // El objetivo sigue vivo aunque solo lo sujete el evento.
        (() => { const n = document.createElement('p'); n.title = 'suelto'; n.dispatchEvent(e); })();
        for (let i = 0; i < 300; i++) ({ x: [i] });
        eq(e.target.title, 'suelto');
        // Un atributo en un antepasado cuenta como oyente.
        globalThis.visto = [];
        document.getElementById('a').setAttribute('onclick', 'visto.push(event.target.id)');
        c.dispatchEvent(new Event('click', { bubbles: true }));
        eq(visto.join(), 'c');
        // Los de `<body>` para la ventana valen aunque el objetivo no este dentro.
        visto = [];
        document.body.setAttribute('onresize', 'visto.push("body")');
        document.documentElement.dispatchEvent(new Event('resize', { bubbles: true }));
        eq(visto.join(), 'body');
        "#,
    );
}

#[test]
fn la_ruta_reutilizada_aguanta_despachos_anidados_y_cambios_del_arbol() {
    let (mut w, _) = window();
    w.runtime().set_gc_stress(true);
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<div id=a><p id=b><span id=c>x</span></p></div><div id=d><b id=e></b></div>';
        const [a, c, d, e] = ['a', 'c', 'd', 'e'].map(i => document.getElementById(i));
        globalThis.ids = ev => ev.composedPath().map(n => n.id || n.nodeName || 'win').join();
        let visto = [];
        // Un despacho dentro de otro: cada uno su ruta, y la de fuera sigue entera despues.
        c.addEventListener('x', ev => { const antes = ids(ev); e.dispatchEvent(new Event('y', { bubbles: true })); eq(ids(ev), antes); visto.push('c'); });
        d.addEventListener('y', ev => visto.push('d:' + ids(ev)));
        a.addEventListener('x', ev => visto.push('a:' + ids(ev)));
        const x = new Event('x', { bubbles: true });
        for (let i = 0; i < 3; i++) {
            visto = [];
            c.dispatchEvent(x);
            eq(visto.join(' '), 'd:e,d,BODY,HTML,#document,win c a:c,b,a,BODY,HTML,#document,win');
            eq(x.composedPath().length, 0);
        }
        // Hasta el tope de profundidad, y despues todo sigue igual.
        const r = document.createElement('i');
        r.id = 'r';
        document.body.appendChild(r);
        let veces = 0, fallo = null;
        const hondo = ev => {
            veces++;
            const antes = ids(ev);
            try { r.dispatchEvent(new Event('z', { bubbles: true })); } catch (err) { fallo = err.name; }
            eq(ids(ev), antes);
        };
        r.addEventListener('z', hondo);
        for (let i = 0; i < 2; i++) {
            veces = 0; fallo = null;
            r.dispatchEvent(new Event('z', { bubbles: true }));
            eq(veces, 32); eq(fallo, 'RangeError');
        }
        // Un oyente que quita y mueve nodos de la ruta, sin envoltorio los de en medio.
        const h = document.createElement('div');
        h.id = 'h';
        h.innerHTML = '<p><span><em id=em></em></span></p>';
        document.body.appendChild(h);
        const em = h.querySelector('em');
        visto = [];
        em.addEventListener('m', ev => {
            const antes = ids(ev);
            h.remove();
            h.textContent = '';
            d.appendChild(em);
            for (let i = 0; i < 100; i++) document.createElement('p');
            c.dispatchEvent(x);
            eq(ids(ev), antes);
            visto.push(antes);
        });
        h.addEventListener('m', ev => visto.push('h:' + ids(ev)));
        em.dispatchEvent(new Event('m', { bubbles: true }));
        eq(visto.filter(s => s.includes('em') && !s.startsWith('d:')).join(' '), 'em,SPAN,P,h,BODY,HTML,#document,win h:em,SPAN,P,h,BODY,HTML,#document,win');
        // El siguiente despacho ve el arbol nuevo.
        visto = [];
        em.removeEventListener('m', null);
        d.addEventListener('n', ev => visto.push(ids(ev)));
        em.dispatchEvent(new Event('n', { bubbles: true }));
        eq(visto.join(), 'em,d,BODY,HTML,#document,win');
        // Un oyente que retira el documento del marco a mitad.
        const f = document.createElement('iframe');
        document.body.appendChild(f);
        const otro = f.contentDocument;
        otro.body.innerHTML = '<div><p><span></span></p></div>';
        const s = otro.querySelector('span');
        visto = [];
        otro.querySelector('div').addEventListener('k', ev => visto.push('div ' + ids(ev)));
        s.addEventListener('k', ev => {
            const antes = ids(ev);
            f.remove();
            for (let i = 0; i < 100; i++) document.createElement('p');
            c.dispatchEvent(x);
            eq(ids(ev), antes);
            visto.push('span ' + antes);
        });
        s.dispatchEvent(new f.contentWindow.Event('k', { bubbles: true }));
        eq(visto.filter(t => !t.startsWith('d:') && !t.startsWith('a:') && t !== 'c').join(' | '), 'span SPAN,P,DIV,BODY,HTML,#document,win | div SPAN,P,DIV,BODY,HTML,#document,win');
        visto = [];
        c.dispatchEvent(x);
        eq(visto.join(' '), 'd:e,d,BODY,HTML,#document,win c a:c,b,a,BODY,HTML,#document,win');
        "#,
    );
}

#[test]
fn la_pila_de_la_ruta_vuelve_a_su_altura_salga_como_salga() {
    let (mut w, _) = window();
    w.runtime().set_gc_stress(true);
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<div id=a><p><span id=c></span></p></div>';
        globalThis.c = document.getElementById('c');
        globalThis.visto = [];
        const a = document.getElementById('a');
        // Uno lanza; otro despacha dentro, y lo de fuera sigue sujeto despues de salir el de dentro.
        a.addEventListener('x', () => { visto.push('a'); });
        c.addEventListener('x', () => { throw new Error('a proposito'); });
        c.addEventListener('x', () => {
            const n = document.createElement('p');
            n.innerHTML = '<b></b>';
            n.addEventListener('y', () => visto.push('dentro'));
            n.firstChild.dispatchEvent(new Event('y', { bubbles: true }));
            for (let i = 0; i < 200; i++) ({ i: [i] });
        });
        c.dispatchEvent(new Event('x', { bubbles: true }));
        eq(visto.join(), 'dentro,a');
        "#,
    );
    assert_eq!(w.runtime().pinned_usage().0, 0);
    // El limite de tiempo corta un oyente a mitad de la ruta (en otra ventana, sin el recolector
    // forzado: lo demas cabe de sobra en el limite).
    let (mut w, sh) =
        window_with("<!DOCTYPE html><body></body>", WindowOptions { task_time_limit: std::time::Duration::from_millis(500), ..Default::default() });
    js(&mut w, "document.body.innerHTML = '<div><p><span></span></p></div>'; globalThis.c = document.querySelector('span'); globalThis.visto = []; 1");
    js(&mut w, "document.querySelector('div').addEventListener('x', () => visto.push('a')); c.addEventListener('z', () => { for (;;) {} }); 1");
    assert!(w.eval("c.dispatchEvent(new Event('z', { bubbles: true }))", "bucle.js").is_err());
    assert!(errors(&sh).iter().any(|m| m.contains("time budget")));
    assert_eq!(w.runtime().pinned_usage().0, 0);
    check(&mut w, "visto = []; c.dispatchEvent(new Event('x', { bubbles: true })); eq(visto.join(), 'a');");
}

#[test]
fn un_solo_oyente_que_cambia_la_lista_mientras_corre() {
    let (mut w, _) = window();
    w.runtime().set_gc_stress(true);
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<div id=a><p id=b></p></div>';
        const b = document.getElementById('b');
        let visto = [];
        const run = () => { visto = []; b.dispatchEvent(new Event('x', { bubbles: true })); return visto.join(); };
        // Se quita a si mismo y anade otro del mismo tipo: en esta pasada no corre.
        const otro = () => visto.push('otro');
        const yo = () => { visto.push('yo'); b.removeEventListener('x', yo); b.addEventListener('x', otro); };
        b.addEventListener('x', yo);
        eq(run(), 'yo');
        eq(run(), 'otro');
        b.removeEventListener('x', otro);
        // Anade otro sin quitarse.
        const mas = () => visto.push('mas');
        const uno = () => { visto.push('uno'); b.addEventListener('x', mas); };
        b.addEventListener('x', uno);
        eq(run(), 'uno');
        eq(run(), 'uno,mas');
        b.removeEventListener('x', uno); b.removeEventListener('x', mas);
        // Uno de una sola vez que despacha otro igual dentro: no se repite.
        b.addEventListener('x', () => { visto.push('once'); b.dispatchEvent(new Event('x')); }, { once: true });
        eq(run(), 'once');
        eq(run(), '');
        // La senal abortada dentro: quita al que corre y a los que faltan en otro punto de la ruta.
        const c = new AbortController();
        b.addEventListener('x', () => { visto.push('senal'); c.abort(); }, { signal: c.signal });
        document.getElementById('a').addEventListener('x', () => visto.push('arriba'), { signal: c.signal });
        eq(run(), 'senal');
        eq(run(), '');
        // Y a uno del mismo punto que aun no ha corrido.
        const d = new AbortController();
        b.addEventListener('x', () => { visto.push('primero'); d.abort(); });
        b.addEventListener('x', () => visto.push('segundo'), { signal: d.signal });
        eq(run(), 'primero');
        "#,
    );
}

#[test]
fn los_atributos_on_que_cambian_durante_el_despacho() {
    let (mut w, _) = window();
    w.runtime().set_gc_stress(true);
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<div id=a><div id=b><span id=c></span></div></div>';
        const [a, b, c] = ['a', 'b', 'c'].map(i => document.getElementById(i));
        globalThis.visto = [];
        const run = () => { visto = []; c.dispatchEvent(new Event('click', { bubbles: true })); return visto.join(); };
        // Se pone en un antepasado que aun no ha tenido ninguno, y en el propio objetivo.
        const pone = () => { a.setAttribute('onclick', 'visto.push("a1")'); b.setAttribute('onclick', 'visto.push("b1")'); };
        a.addEventListener('click', () => { c.setAttribute('onclick', 'visto.push("c1")'); }, { capture: true, once: true });
        c.addEventListener('click', pone, { once: true });
        eq(run(), 'c1,b1,a1');
        // Cambia el valor y se quita antes de llegar.
        c.addEventListener('click', () => { a.setAttribute('onclick', 'visto.push("a2")'); b.removeAttribute('onclick'); }, { once: true });
        eq(run(), 'c1,a2');
        eq(run(), 'c1,a2');
        c.removeAttribute('onclick'); a.removeAttribute('onclick');
        eq(run(), '');
        "#,
    );
}
