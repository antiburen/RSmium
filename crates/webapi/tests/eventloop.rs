//! Fase 4: bucle de eventos.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::*;
use std::time::Duration;

fn advance(w: &mut Window, sh: &Shared, ms: f64) {
    sh.now.set(sh.now.get() + ms);
    w.run_tasks(10_000);
}

#[test]
fn temporizadores() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        setTimeout(() => log.push('b'), 20);
        setTimeout((x, y) => log.push('a' + x + y), 10, 1, 2);
        const id = setTimeout(() => log.push('nunca'), 5); clearTimeout(id);
        let n = 0; const iv = setInterval(() => { log.push('i' + (++n)); if (n === 3) clearInterval(iv); }, 10);
        queueMicrotask(() => log.push('micro'));
        Promise.resolve().then(() => log.push('promesa'));
        log.push('sync');
        "#,
    );
    assert_eq!(js(&mut w, "log.join()"), "sync,micro,promesa");
    advance(&mut w, &sh, 10.0);
    advance(&mut w, &sh, 10.0);
    advance(&mut w, &sh, 10.0);
    advance(&mut w, &sh, 10.0);
    assert_eq!(js(&mut w, "log.join()"), "sync,micro,promesa,a12,i1,b,i2,i3");
    assert_eq!(w.next_wakeup(), None);
}

#[test]
fn anidamiento_y_segundo_plano() {
    let (mut w, sh) = window();
    js(&mut w, "window.t = []; function f() { t.push(performance.now()); if (t.length < 8) setTimeout(f, 0); } setTimeout(f, 0);");
    for _ in 0..40 {
        advance(&mut w, &sh, 1.0);
    }
    let r = js(&mut w, "t.map((x, i) => i ? x - t[i - 1] : 0).join()");
    let gaps: Vec<f64> = r.split(',').map(|x| x.parse().unwrap()).collect();
    assert!(gaps[1..4].iter().all(|g| *g <= 1.01), "{r}");
    assert!(gaps[5..].iter().all(|g| *g >= 3.99), "a partir del quinto anidado, minimo 4 ms: {r}");
    w.set_hidden(true);
    js(&mut w, "window.h = 0; setTimeout(() => h = 1, 10);");
    advance(&mut w, &sh, 100.0);
    assert_eq!(js(&mut w, "h"), "0", "estrangulado en segundo plano");
    advance(&mut w, &sh, 1000.0);
    assert_eq!(js(&mut w, "h"), "1");
}

#[test]
fn animacion_reposo_y_mensajes() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        const id = requestAnimationFrame(t => log.push('raf' + (t > 0)));
        requestAnimationFrame(() => log.push('raf2')); cancelAnimationFrame(id + 1);
        requestIdleCallback(d => log.push('idle' + (d.timeRemaining() > 0) + d.didTimeout));
        const ch = new MessageChannel();
        ch.port2.onmessage = e => log.push('port:' + e.data.k + ':' + (e.data === window.orig));
        window.orig = { k: [1, 2] }; ch.port1.postMessage(orig);
        window.addEventListener('message', e => log.push('win:' + e.data + ':' + e.origin + ':' + (e.source === window)));
        postMessage('hola', '*');
        "#,
    );
    assert!(sh.frames_requested.get() > 0);
    assert!(w.wants_animation_frame());
    w.run_tasks(100);
    sh.now.set(16.0);
    w.run_animation_frame(16.0);
    w.run_idle_callbacks(40.0);
    assert_eq!(js(&mut w, "log.join()"), "port:1,2:false,win:hola:https://example.test:true,raftrue,idletruefalse");
}

#[test]
fn clonado_estructurado() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const o = { a: 1, d: new Date(5), r: /x/gi, m: new Map([[1, { z: 2 }]]), s: new Set([3]), buf: new Uint8Array([1, 2, 3]), big: 10n, e: new RangeError('m') };
        o.self = o;
        const c = structuredClone(o);
        assert(c !== o); eq(c.self, c); eq(c.d.getTime(), 5); eq(c.r.flags, 'gi'); eq(c.m.get(1).z, 2); assert(c.s.has(3));
        eq(c.buf[2], 3); eq(c.big, 10n); assert(c.e instanceof RangeError); eq(c.e.message, 'm');
        throws(() => structuredClone(() => 1), 'DataCloneError');
        throws(() => structuredClone(document.body), 'DataCloneError');
        throws(() => structuredClone(Symbol()), 'DataCloneError');
        const ab = new ArrayBuffer(8); const t = structuredClone(ab, { transfer: [ab] }); eq(ab.byteLength, 0); eq(t.byteLength, 8);
        Array.prototype.push = () => { throw new Error('secuestrado'); };
        Object.defineProperty(Object.prototype, 'k', { set() { throw new Error('setter'); }, configurable: true });
        eq(structuredClone({ k: 1 }).k, 1);
        delete Object.prototype.k;
        "#,
    );
}

#[test]
fn senales_de_aborto() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        const s = AbortSignal.timeout(50); s.onabort = () => log.push('t:' + s.reason.name);
        const a = new AbortController(), b = new AbortController();
        const any = AbortSignal.any([a.signal, b.signal]); any.addEventListener('abort', () => log.push('any:' + any.reason));
        b.abort('porque');
        const pre = AbortSignal.abort(); log.push('pre:' + pre.aborted);
        try { pre.throwIfAborted(); } catch (e) { log.push('throw:' + e.name); }
        "#,
    );
    advance(&mut w, &sh, 60.0);
    assert_eq!(js(&mut w, "log.join()"), "any:porque,pre:true,throw:AbortError,t:TimeoutError");
}

#[test]
fn scripts_colgados() {
    let opts = WindowOptions { url: "https://example.test/".into(), task_time_limit: Duration::from_millis(100), ..Default::default() };
    let (mut w, sh) = window_with("<!DOCTYPE html><body></body>", opts);
    let r = w.eval("while (true) {}", "colgado.js");
    assert!(r.is_err());
    assert_eq!(js(&mut w, "1 + 1"), "2", "la ventana sigue viva");
    // Un temporizador colgado no bloquea los siguientes.
    js(
        &mut w,
        "setTimeout(() => { for (;;) {} }, 0); setTimeout(() => window.ok = 1, 0); window.addEventListener('x', () => { try { for(;;){} } catch (e) { window.cazado = 1; } });",
    );
    advance(&mut w, &sh, 1.0);
    assert_eq!(js(&mut w, "window.ok"), "1");
    assert!(w.eval("try { dispatchEvent(new Event('x')); } catch (e) {} window.siguio = 1;", "t.js").is_err());
    assert_eq!(js(&mut w, "String(window.cazado) + String(window.siguio)"), "undefinedundefined", "la terminacion no se puede capturar");
    // Microtareas que se realimentan sin fin.
    let r = w.eval("function f() { Promise.resolve().then(f); } f(); 'x'", "micro.js");
    assert!(r.is_ok());
    assert_eq!(js(&mut w, "2 + 2"), "4");
}

#[test]
fn clonado_de_buffers_redimensionables_y_rawjson() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const ab = new ArrayBuffer(4, { maxByteLength: 16 });
        new Uint8Array(ab)[0] = 7;
        const o = { ab, track: new Uint8Array(ab), fixed: new Uint16Array(ab, 0, 2), dv: new DataView(ab, 1), f: new Float16Array([1.5]) };
        const c = structuredClone(o);
        eq(c.ab.resizable, true); eq(c.ab.maxByteLength, 16); eq(c.ab.byteLength, 4);
        assert(c.track.buffer === c.ab && c.dv.buffer === c.ab);
        eq(c.f.constructor, Float16Array); eq(c.f[0], 1.5);
        // Las vistas que seguian al buffer lo siguen en la copia; las fijas no.
        c.ab.resize(8);
        eq([c.track.length, c.track[0], c.fixed.length, c.dv.byteLength].join(), '8,7,2,7');
        // Transferido: sigue siendo redimensionable y el original queda separado.
        const t = structuredClone(ab, { transfer: [ab] });
        eq([ab.detached, t.resizable, t.maxByteLength, t.byteLength].join(), 'true,true,16,4');
        // Una vista fuera de su buffer no se puede clonar.
        const r = new ArrayBuffer(4, { maxByteLength: 4 }), out = new Uint8Array(r, 0, 4);
        r.resize(2);
        throws(() => structuredClone(out), 'DataCloneError');
        throws(() => structuredClone(new DataView(ab)), 'TypeError');
        throws(() => structuredClone(JSON.rawJSON('1')), 'DataCloneError');
        throws(() => structuredClone({ x: [JSON.rawJSON('1')] }), 'DataCloneError');
        throws(() => history.pushState(JSON.rawJSON('1'), ''), 'DataCloneError');
        throws(() => history.pushState(out, ''), 'DataCloneError');
        // La otra via de serializacion (historial).
        const h = new ArrayBuffer(2, { maxByteLength: 6 });
        history.pushState({ h, v: new Int8Array(h) }, '');
        const s = history.state;
        eq([s.h.resizable, s.h.maxByteLength, s.v.length].join(), 'true,6,2');
        s.h.resize(6); eq(s.v.length, 6);
        "#,
    );
}
