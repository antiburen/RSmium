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

/// Un intercambio de mensajes entre puertos que no acaba nunca (como el planificador de React).
const SIN_FIN: &str = "window.log = []; window.pasos = 0; const sinFin = new MessageChannel(); sinFin.port2.onmessage = () => { pasos++; sinFin.port1.postMessage(0); }; sinFin.port1.postMessage(0);";

#[test]
fn un_intercambio_de_mensajes_sin_fin_no_deja_sin_turno_a_las_demas_fuentes() {
    let (mut w, sh) = window();
    js(&mut w, SIN_FIN);
    js(
        &mut w,
        r#"
        setTimeout(() => log.push('t0'), 0);
        setTimeout(() => log.push('t10'), 10);
        let k = 0; const iv = setInterval(() => { log.push('i' + ++k); if (k === 2) clearInterval(iv); }, 10);
        const otro = new MessageChannel(); otro.port2.onmessage = () => log.push('puerto'); otro.port1.postMessage(0);
        addEventListener('message', () => log.push('ventana'), { once: true }); postMessage(1, '*');
        AbortSignal.timeout(10).onabort = () => log.push('aborto');
        "#,
    );
    w.run_tasks(10);
    assert_eq!(js(&mut w, "log.join()"), "t0,puerto,ventana");
    advance_some(&mut w, &sh, 10.0);
    advance_some(&mut w, &sh, 10.0);
    assert_eq!(js(&mut w, "log.join()"), "t0,puerto,ventana,t10,i1,aborto,i2");
    assert!(js(&mut w, "String(pasos)").parse::<u32>().unwrap() >= 10, "y los mensajes siguen");
}

#[test]
fn un_marco_en_blanco_no_espera_a_que_la_ventana_se_quede_sin_mensajes() {
    let (mut w, _sh) = window();
    js(&mut w, SIN_FIN);
    js(&mut w, "const f = document.createElement('iframe'); document.body.appendChild(f); f.contentWindow.setTimeout(() => log.push('marco'), 0);");
    w.run_tasks(10);
    assert_eq!(js(&mut w, "log.join()"), "marco");
}

fn advance_some(w: &mut Window, sh: &Shared, ms: f64) {
    sh.now.set(sh.now.get() + ms);
    w.run_tasks(10);
}

/// Ejecuta `tarea` al atender un mensaje de `c.port1`, deja pasar `ms` sin ejecutar nada (como
/// una tarea que tarda eso) y despues todo lo que quede. `post(x)` manda a `c.port1` un mensaje
/// que apunta `x` (o ejecuta `x`). Los ordenes que se esperan son los de Chrome 159.
fn orden(tarea: &str, ms: f64) -> String {
    let (mut w, sh) = window();
    js(
        &mut w,
        "window.log = []; const c = new MessageChannel(), cola = []; c.port1.onmessage = () => cola.shift()(); window.post = f => { cola.push(typeof f === 'function' ? f : () => log.push(f)); c.port2.postMessage(0); }; window.escucha = () => addEventListener('message', () => log.push('win'), { once: true });",
    );
    js(&mut w, &format!("post(() => {{ {tarea} }});"));
    w.run_tasks(1);
    sh.now.set(ms);
    w.run_tasks(1000);
    js(&mut w, "log.join(' ')")
}

#[test]
fn las_tareas_se_sirven_por_el_orden_en_que_quedan_listas() {
    // Un mensaje al puerto que se esta atendiendo queda listo al acabar la tarea.
    assert_eq!(orden("setTimeout(() => log.push('t0'), 0); post('msg');", 0.0), "t0 msg");
    assert_eq!(orden("post('msg'); setTimeout(() => log.push('t0'), 0);", 0.0), "t0 msg");
    assert_eq!(orden("escucha(); post('mc'); postMessage(1, '*');", 0.0), "win mc");
    // A cualquier otro puerto, o desde cualquier otra tarea, al mandarlo.
    assert_eq!(orden("setTimeout(() => { post('msg'); setTimeout(() => log.push('t0'), 0); }, 0);", 0.0), "msg t0");
    assert_eq!(orden("setTimeout(() => { escucha(); post('mc'); postMessage(1, '*'); }, 0);", 0.0), "mc win");
    assert_eq!(
        orden("const o = new MessageChannel(); o.port1.onmessage = () => log.push('o'); o.port2.postMessage(0); setTimeout(() => log.push('t0'), 0);", 0.0),
        "o t0"
    );
    assert_eq!(
        orden("escucha(); const o = new MessageChannel(); o.port1.onmessage = () => log.push('o'); o.port2.postMessage(0); postMessage(1, '*');", 0.0),
        "o win"
    );
    // Un temporizador con espera, cuando el bucle lo ve vencido: detras de lo mandado antes.
    assert_eq!(orden("setTimeout(() => log.push('t5'), 5); post('msg');", 10.0), "msg t5");
    assert_eq!(orden("setTimeout(() => log.push('t10'), 10); setTimeout(() => log.push('t5'), 5); post('msg');", 20.0), "msg t5 t10");
    assert_eq!(orden("setTimeout(() => log.push('t5'), 5); post('m1'); post('m2');", 10.0), "m1 m2 t5");
    assert_eq!(orden("escucha(); setTimeout(() => log.push('t0'), 0); postMessage(1, '*'); post('mc');", 0.0), "t0 win mc");
    assert_eq!(
        orden("let k = 0; addEventListener('message', () => log.push('win' + ++k)); postMessage(1, '*'); post('mc'); postMessage(2, '*');", 0.0),
        "win1 win2 mc"
    );
    assert_eq!(orden("setTimeout(() => { log.push('t1'); post('msg'); }, 0); setTimeout(() => log.push('t2'), 0);", 0.0), "t1 t2 msg");
    assert_eq!(orden("post(() => { log.push('m1'); post('m3'); }); setTimeout(() => log.push('t'), 0); post('m2');", 0.0), "t m1 m2 m3");
    let cadena = "let k = 0; const f = () => { log.push('m' + ++k); if (k === 1) setTimeout(() => log.push('t'), 0); if (k < 5) post(f); }; post(f);";
    assert_eq!(orden(cadena, 0.0), "m1 t m2 m3 m4 m5");
    let repetido = "let k = 0, m = 0; const id = setInterval(() => { log.push('i' + ++k); if (k === 3) clearInterval(id); }, 0); const f = () => { log.push('m' + ++m); if (m < 5) post(f); }; post(f);";
    assert_eq!(orden(repetido, 0.0), "i1 m1 i2 m2 i3 m3 m4 m5");
    // Los que ya esperaban para un puerto salen seguidos, al acabar la tarea del primero.
    let dos = "const o = new MessageChannel(); o.port1.onmessage = e => log.push(e.data); for (const k of [1, 2, 3]) { post('x' + k); o.port2.postMessage('y' + k); }";
    assert_eq!(orden(dos, 0.0), "y1 x1 x2 x3 y2 y3");
    assert_eq!(orden("post(() => { log.push('o1'); setTimeout(() => log.push('t0'), 0); post('o3'); }); post('o2');", 0.0), "o1 o2 t0 o3");
}

#[test]
fn un_intervalo_vencido_pasa_delante_del_segundo_mensaje_pendiente_de_un_puerto() {
    let (mut w, sh) = window();
    js(
        &mut w,
        "window.log = []; let k = 0; const c = new MessageChannel(); c.port1.onmessage = e => log.push(e.data); const id = setInterval(() => { log.push('i' + ++k); if (k === 1) { c.port2.postMessage('m1'); c.port2.postMessage('m2'); } else clearInterval(id); }, 5);",
    );
    sh.now.set(5.0);
    w.run_tasks(1);
    // La primera vuelta tardo tanto que la segunda ya vencio.
    sh.now.set(20.0);
    w.run_tasks(100);
    assert_eq!(js(&mut w, "log.join(' ')"), "i1 m1 i2 m2");
}

#[test]
fn un_temporizador_que_vence_a_mitad_de_una_cadena_de_mensajes_entra_en_la_cola() {
    let (mut w, sh) = window();
    js(
        &mut w,
        "window.log = []; let k = 0; const c = new MessageChannel(); c.port1.onmessage = () => { log.push('m' + ++k); if (k === 1) setTimeout(() => log.push('t'), 4); if (k < 5) c.port2.postMessage(0); }; c.port2.postMessage(0);",
    );
    w.run_tasks(2);
    // Vence mientras corre `m2`: va detras del `m3` que ese manda, y delante de `m4`.
    sh.now.set(5.0);
    w.run_tasks(100);
    assert_eq!(js(&mut w, "log.join(' ')"), "m1 m2 m3 t m4 m5");
}

#[test]
fn varios_mensajes_en_vuelo_en_un_puerto_tampoco_dejan_sin_turno_a_los_temporizadores() {
    // Los pendientes de un puerto salen seguidos, pero los que se manden mientras tanto no se
    // cuelan delante de lo que ya esperaba.
    let (mut w, sh) = window();
    js(&mut w, SIN_FIN);
    js(&mut w, "for (let i = 0; i < 4; i++) sinFin.port1.postMessage(0); setTimeout(() => log.push('t10'), 10);");
    w.run_tasks(10);
    advance_some(&mut w, &sh, 10.0);
    assert_eq!(js(&mut w, "log.join()"), "t10");
    assert!(js(&mut w, "String(pasos)").parse::<u32>().unwrap() >= 10, "y los mensajes siguen");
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
