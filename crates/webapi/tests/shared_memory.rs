//! `SharedArrayBuffer`, `Atomics` y los hilos de WebAssembly: solo con `crossOriginIsolated`, como
//! Chrome; la memoria viaja a los workers dedicados (el mismo grupo de agentes) y a ningun otro sitio.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::*;
use std::time::{Duration, Instant};

const PAGE: &str = "<!DOCTYPE html><html><head><title>prueba</title></head><body></body></html>";

fn isolated() -> (Window, std::rc::Rc<Shared>) {
    window_with(PAGE, WindowOptions { url: "https://example.test/dir/page.html".into(), cross_origin_isolated: true, ..Default::default() })
}

/// `(import "env" "mem" (memory 1 1 shared)) (func (export "add") (param i32) (result i32)
/// local.get 0 i32.const 1 i32.atomic.rmw.add)`: suma 1 en la direccion y devuelve lo que habia.
const ADD_MODULE: &str = "new Uint8Array([0,97,115,109,1,0,0,0, 1,6,1,96,1,127,1,127, \
    2,13,1,3,101,110,118,3,109,101,109,2,3,1,1, 3,2,1,0, 7,7,1,3,97,100,100,0,0, \
    10,12,1,10,0,32,0,65,1,254,30,2,0,11])";

/// Atiende las tareas hasta que `log` tenga `n` entradas.
fn wait_log(w: &mut Window, sh: &Shared, n: usize) -> String {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        w.run_tasks(1000);
        if js(w, "String(log.length)").parse::<usize>().unwrap_or(0) >= n {
            return js(w, "log.join('|')");
        }
        assert!(Instant::now() < end, "tiempo agotado; log: {}; consola: {:?}", js(w, "log.join('|')"), sh.console.borrow());
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Como Chrome: sin aislamiento no esta el global `SharedArrayBuffer`, pero la memoria compartida de
/// WebAssembly existe en el hilo; lo que no puede es salir de el.
#[test]
fn sin_aislamiento_la_memoria_compartida_no_sale_del_hilo() {
    let (mut w, _sh) = window();
    check(
        &mut w,
        &format!(
            r#"
        eq(typeof SharedArrayBuffer, 'undefined');
        eq(crossOriginIsolated, false);
        eq(typeof Atomics, 'object');
        eq(Atomics.add(new Int32Array(2), 0, 5), 0);
        throws(() => new WebAssembly.Memory({{ initial: 1, shared: true }}), 'TypeError');
        const m = new WebAssembly.Memory({{ initial: 1, maximum: 2, shared: true }});
        eq(Object.prototype.toString.call(m.buffer), '[object SharedArrayBuffer]');
        const bytes = {ADD_MODULE};
        eq(WebAssembly.validate(bytes), true);
        const one = new WebAssembly.Memory({{ initial: 1, maximum: 1, shared: true }});
        const inst = new WebAssembly.Instance(new WebAssembly.Module(bytes), {{ env: {{ mem: one }} }});
        eq(inst.exports.add(4), 0); eq(inst.exports.add(4), 1);
        eq(new Int32Array(one.buffer)[1], 2);
        throws(() => Atomics.wait(new Int32Array(m.buffer), 0, 0, 0), 'TypeError');
        eq(m.grow(1), 1);
        eq(m.buffer.byteLength, 131072);
        const refused = f => {{
          try {{ f(); }} catch (e) {{ eq(e.name + ' ' + e.message, 'DataCloneError SharedArrayBuffer transfer requires self.crossOriginIsolated.'); return; }}
          assert(false, 'sale del hilo: ' + f);
        }};
        // Un modulo no lleva memoria, aunque importe una compartida: se clona, como en Chrome.
        eq(WebAssembly.Module.imports(structuredClone(new WebAssembly.Module(bytes)))[0].name, 'mem');
        for (const v of [m, m.buffer, new Uint8Array(m.buffer), {{ a: [m] }}]) {{
          refused(() => structuredClone(v));
          refused(() => postMessage(v, '*'));
          refused(() => new MessageChannel().port1.postMessage(v));
          refused(() => new BroadcastChannel('x').postMessage(v));
          refused(() => new Worker(URL.createObjectURL(new Blob(['']))).postMessage(v));
          throws(() => history.pushState(v, ''), 'DataCloneError');
        }}
        "#
        ),
    );
}

#[test]
fn con_aislamiento_en_el_hilo_principal() {
    let (mut w, _sh) = isolated();
    check(
        &mut w,
        &format!(
            r#"
        eq(crossOriginIsolated, true);
        const sab = new SharedArrayBuffer(8);
        const a = new Int32Array(sab);
        eq(Atomics.add(a, 0, 3), 0);
        eq(Atomics.load(a, 0), 3);
        // El hilo principal no se bloquea; con otro valor no espera y no falla.
        throws(() => Atomics.wait(a, 0, 3, 0), 'TypeError');
        eq(Atomics.notify(a, 0), 0);
        // structuredClone comparte la memoria; para guardar, no se puede.
        const c = structuredClone({{ s: sab, v: a }});
        assert(c.s !== sab && c.s instanceof SharedArrayBuffer);
        c.v[1] = 9; eq(a[1], 9);
        throws(() => history.pushState(sab, ''), 'DataCloneError');
        throws(() => postMessage(sab, '*', [sab]), 'DataCloneError');
        // Memoria compartida de WebAssembly: su buffer es un SharedArrayBuffer, el mismo hasta que crece.
        throws(() => new WebAssembly.Memory({{ initial: 1, shared: true }}), 'TypeError');
        const m = new WebAssembly.Memory({{ initial: 1, maximum: 2, shared: true }});
        const b = m.buffer;
        assert(b instanceof SharedArrayBuffer);
        eq(b, m.buffer);
        eq(b.byteLength, 65536);
        eq(m.grow(1), 1);
        eq(b.byteLength, 65536);
        assert(m.buffer !== b);
        eq(m.buffer.byteLength, 131072);
        new Uint8Array(m.buffer)[5] = 7; eq(new Uint8Array(b)[5], 7);
        // El modulo con memoria compartida compila y suma sobre ella.
        const mod = new WebAssembly.Module({ADD_MODULE});
        const one = new WebAssembly.Memory({{ initial: 1, maximum: 1, shared: true }});
        const inst = new WebAssembly.Instance(mod, {{ env: {{ mem: one }} }});
        eq(inst.exports.add(4), 0); eq(inst.exports.add(4), 1);
        eq(new Int32Array(one.buffer)[1], 2);
        const cm = structuredClone(one);
        assert(cm instanceof WebAssembly.Memory);
        eq(new Int32Array(cm.buffer)[1], 2);
        assert(structuredClone(mod) instanceof WebAssembly.Module);
        throws(() => structuredClone(new WebAssembly.Memory({{ initial: 1 }})), 'DataCloneError');
        "#
        ),
    );
}

#[test]
fn un_worker_espera_y_lo_despiertan() {
    let (mut w, sh) = isolated();
    js(
        &mut w,
        r#"
        window.log = [];
        const src = `
          onmessage = e => {
            const a = new Int32Array(e.data);
            postMessage('listo');
            const r = Atomics.wait(a, 0, 0, 10000);
            postMessage(r + ':' + a[1]);
          };
        `;
        window.sab = new SharedArrayBuffer(16);
        window.a = new Int32Array(sab);
        const wk = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })));
        wk.onmessage = e => log.push(e.data);
        wk.postMessage(sab);
        "#,
    );
    assert_eq!(wait_log(&mut w, &sh, 1), "listo");
    js(&mut w, "a[1] = 42");
    // Hasta que el worker este dormido en la direccion.
    let end = Instant::now() + Duration::from_secs(10);
    while js(&mut w, "String(Atomics.notify(a, 0))") != "1" {
        assert!(Instant::now() < end, "el worker no llego a esperar");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(wait_log(&mut w, &sh, 2), "listo|ok:42");
}

#[test]
fn memoria_y_modulo_de_webassembly_van_a_un_worker() {
    let (mut w, sh) = isolated();
    js(
        &mut w,
        &format!(
            r#"
        window.log = [];
        const src = `
          onmessage = e => {{
            const inst = new WebAssembly.Instance(e.data.mod, {{ env: {{ mem: e.data.mem }} }});
            for (let i = 0; i < 20000; i++) inst.exports.add(0);
            postMessage([e.data.mem.buffer instanceof SharedArrayBuffer, e.data.mem.buffer.byteLength]);
          }};
        `;
        window.mem = new WebAssembly.Memory({{ initial: 1, maximum: 1, shared: true }});
        window.mod = new WebAssembly.Module({ADD_MODULE});
        window.inst = new WebAssembly.Instance(mod, {{ env: {{ mem }} }});
        const wk = new Worker(URL.createObjectURL(new Blob([src], {{ type: 'text/javascript' }})));
        wk.onmessage = e => log.push(e.data.join(','));
        wk.postMessage({{ mem, mod }});
        for (let i = 0; i < 20000; i++) inst.exports.add(0);
        "#
        ),
    );
    assert_eq!(wait_log(&mut w, &sh, 1), "true,65536");
    // Las sumas de los dos hilos, sin perder ninguna.
    assert_eq!(js(&mut w, "String(new Int32Array(mem.buffer)[0])"), "40000");
}

/// Cabecera de un modulo vacio.
const EMPTY_MODULE: &str = "new Uint8Array([0,97,115,109,1,0,0,0])";

/// `(memory 1 1 shared) (func (export "wait") (result i32) (memory.atomic.wait32 (i32.const 0)
/// (i32.const 0) (i64.const 0)))`: el valor coincide y el plazo es 0, asi que quien puede esperar recibe
/// 2 (vencido) y quien no, una trampa.
const WAIT_MODULE: &str = "new Uint8Array([0,97,115,109,1,0,0,0, 1,5,1,96,0,1,127, 3,2,1,0, 5,4,1,3,1,1, \
    7,8,1,4,119,97,105,116,0,0, 10,14,1,12,0,65,0,65,0,66,0,254,1,2,0,11])";

/// Atomicas sobre una memoria propia: `add(dir)` suma 1 y devuelve lo que habia; `wait()` es
/// `memory.atomic.wait32` sobre una memoria que no es compartida.
const OWN_ATOMICS_MODULE: &str = "new Uint8Array([0,97,115,109,1,0,0,0, 1,10,2,96,1,127,1,127,96,0,1,127, 3,3,2,0,1, \
    5,3,1,0,1, 7,14,2,3,97,100,100,0,0,4,119,97,105,116,0,1, \
    10,25,2,10,0,32,0,65,1,254,30,2,0,11, 12,0,65,0,65,0,66,0,254,1,2,0,11])";

#[test]
fn el_hilo_principal_no_espera_tampoco_desde_webassembly() {
    let (mut w, _sh) = isolated();
    check(
        &mut w,
        &format!(
            r#"
        const inst = new WebAssembly.Instance(new WebAssembly.Module({WAIT_MODULE}));
        throws(() => inst.exports.wait(), 'RuntimeError');
        "#
        ),
    );
}

/// Las atomicas sobre una memoria propia no necesitan aislamiento, y un `Module` sin memoria compartida
/// se clona y se envia dentro del grupo de agentes (la ventana y sus workers) este o no aislado.
#[test]
fn sin_aislamiento_atomicas_propias_y_modulos_enviados() {
    let (mut w, sh) = window();
    check(
        &mut w,
        &format!(
            r#"
        eq(crossOriginIsolated, false);
        eq(WebAssembly.validate({OWN_ATOMICS_MODULE}), true);
        window.mod = new WebAssembly.Module({OWN_ATOMICS_MODULE});
        const inst = new WebAssembly.Instance(mod);
        eq(inst.exports.add(0), 0); eq(inst.exports.add(0), 1);
        throws(() => inst.exports.wait(), 'RuntimeError');
        const copy = structuredClone(mod);
        assert(copy !== mod && copy instanceof WebAssembly.Module);
        eq(new WebAssembly.Instance(copy).exports.add(0), 0);
        throws(() => history.pushState(mod, ''), 'DataCloneError');
        "#
        ),
    );
    js(
        &mut w,
        r#"
        window.log = [];
        const src = `
          onmessage = e => {
            const i = new WebAssembly.Instance(e.data);
            postMessage(['worker', i.exports.add(0), i.exports.add(0)].join());
            postMessage(e.data);
          };
        `;
        const wk = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })));
        wk.onmessage = e => log.push(typeof e.data === 'string' ? e.data : 'vuelta:' + (e.data instanceof WebAssembly.Module));
        wk.onmessageerror = () => log.push('messageerror');
        wk.postMessage(mod);
        "#,
    );
    assert_eq!(wait_log(&mut w, &sh, 2), "worker,0,1|vuelta:true");
    js(&mut w, "log.length = 0; onmessage = e => log.push('yo:' + (e.data instanceof WebAssembly.Module)); postMessage(mod, '*')");
    assert_eq!(wait_log(&mut w, &sh, 1), "yo:true");
}

/// Las comprobaciones de quien recibe: ninguna pagina puede mandar estos objetos de un realm aislado a
/// uno que no lo esta (los workers heredan el aislamiento y entre ventanas no viajan), asi que se prueban
/// pasando el mensaje de una ventana a otra.
#[test]
fn quien_recibe_sin_aislamiento_rechaza_lo_compartido() {
    let (mut a, _sa) = isolated();
    js(
        &mut a,
        &format!(
            r#"
        window.sab = new SharedArrayBuffer(8);
        window.mem = new WebAssembly.Memory({{ initial: 1, maximum: 1, shared: true }});
        window.mod = new WebAssembly.Module({ADD_MODULE});
        window.plain = new WebAssembly.Module({EMPTY_MODULE});
        "#
        ),
    );
    let refused = |r: Result<(), String>, what: &str| {
        let e = r.expect_err(what);
        assert!(e.contains("DataCloneError"), "{what}: {e}");
    };
    // Sin aislar: ni el SharedArrayBuffer ni la memoria.
    let (mut b, _sb) = window();
    for x in ["sab", "mem"] {
        refused(a.clone_to_for_tests(&mut b, x, None), x);
    }
    // El area de WebAssembly lo comprueba por su cuenta, aunque el nucleo lo dejara pasar.
    refused(a.clone_to_for_tests(&mut b, "mem", Some(true)), "mem");
    // Y el nucleo por la suya, aunque el area del receptor se crea aislada.
    let (mut c, _sc) = isolated();
    for x in ["sab", "mem"] {
        refused(a.clone_to_for_tests(&mut c, x, Some(false)), x);
    }
    // Aislado llega todo; los modulos, usen o no memoria compartida, tambien a quien no lo esta.
    for x in ["sab", "mem", "mod", "plain"] {
        a.clone_to_for_tests(&mut c, x, None).unwrap_or_else(|e| panic!("{x}: {e}"));
    }
    for x in ["plain", "mod"] {
        a.clone_to_for_tests(&mut b, x, None).unwrap_or_else(|e| panic!("{x}: {e}"));
    }
    assert_eq!(js(&mut b, "String(got instanceof WebAssembly.Module)"), "true");
    assert_eq!(js(&mut c, "String(got instanceof WebAssembly.Module)"), "true");
}

/// Vistas sobre un `SharedArrayBuffer` en las API, como Chrome (que no siempre sigue `[AllowShared]` de
/// Web IDL): cada una copia sus bytes o da `TypeError`; ninguna las trata como vacias.
#[test]
fn las_api_con_vistas_compartidas() {
    let (mut w, sh) = isolated();
    check(
        &mut w,
        r#"
        const sab = new SharedArrayBuffer(16);
        const v = new Uint8Array(sab);
        v.set([104, 105, 106, 107]);
        // Chrome no admite memoria compartida en TextDecoder ni en encodeInto.
        for (const x of [v.subarray(0, 4), new DataView(sab, 1, 2), sab]) {
          throws(() => new TextDecoder().decode(x), 'TypeError');
        }
        const d = new Uint8Array(new SharedArrayBuffer(8));
        throws(() => new TextEncoder().encodeInto('abc', d.subarray(2, 7)), 'TypeError');
        eq(d.join(), '0,0,0,0,0,0,0,0');
        throws(() => new TextEncoder().encodeInto('abc', new Int32Array(4)), 'TypeError');
        // IndexedDB (claves) si.
        eq(indexedDB.cmp(v.subarray(0, 4), new Uint8Array([104, 105, 106, 107])), 0);
        eq(indexedDB.cmp(sab, v.slice()), 0);
        eq(indexedDB.cmp(new DataView(sab, 0, 1), new Uint8Array([104])), 0);
        // Estas dan TypeError, tambien con el propio SharedArrayBuffer.
        for (const x of [v, new DataView(sab), sab]) {
          throws(() => new Blob([x]), 'TypeError');
          throws(() => new File([x], 'f'), 'TypeError');
          throws(() => navigator.sendBeacon('https://example.test/b', x), 'TypeError');
          const xhr = new XMLHttpRequest();
          xhr.open('POST', 'https://example.test/');
          throws(() => xhr.send(x), 'TypeError');
          throws(() => new WebSocket('wss://example.test/').send(x), 'TypeError');
        }
        // WebAssembly: una vista tipada vale (se copia); un DataView o el SharedArrayBuffer, no.
        eq(WebAssembly.validate(v), false);
        throws(() => new WebAssembly.Module(v), 'CompileError');
        const wm = new Uint8Array(new SharedArrayBuffer(8));
        wm.set([0, 97, 115, 109, 1, 0, 0, 0]);
        eq(WebAssembly.validate(wm), true);
        eq(WebAssembly.Module.exports(new WebAssembly.Module(wm)).length, 0);
        for (const x of [new DataView(sab), sab]) {
          throws(() => WebAssembly.validate(x), 'TypeError');
          throws(() => new WebAssembly.Module(x), 'TypeError');
        }
        throws(() => crypto.getRandomValues(v), 'TypeError');
        // WebAudio: ninguna de sus vistas es [AllowShared].
        const audio = new OfflineAudioContext(1, 128, 44100);
        const buf = audio.createBuffer(1, 4, 44100);
        const f = new Float32Array(sab);
        throws(() => buf.copyToChannel(f, 0), 'TypeError');
        throws(() => buf.copyFromChannel(f, 0), 'TypeError');
        const an = audio.createAnalyser();
        throws(() => an.getFloatFrequencyData(f), 'TypeError');
        throws(() => an.getByteFrequencyData(v), 'TypeError');
        throws(() => an.getFloatTimeDomainData(f), 'TypeError');
        throws(() => an.getByteTimeDomainData(v), 'TypeError');
        const own = new Float32Array(4);
        throws(() => audio.createBiquadFilter().getFrequencyResponse(f, own, own), 'TypeError');
        throws(() => audio.createBiquadFilter().getFrequencyResponse(own, f, own), 'TypeError');
        throws(() => audio.createBiquadFilter().getFrequencyResponse(own, own, f), 'TypeError');
        throws(() => { audio.createWaveShaper().curve = f; }, 'TypeError');
        // Lo que se guarda (datos de una notificacion) tampoco admite memoria compartida.
        throws(() => new Notification('t', { data: sab }), 'DataCloneError');
        eq(v.join(), '104,105,106,107,0,0,0,0,0,0,0,0,0,0,0,0');
        // Una vista propia sigue como siempre.
        eq(new Blob([v.slice()]).size, 16);
        "#,
    );
    js(
        &mut w,
        r#"
        window.log = [];
        const sab = new SharedArrayBuffer(4);
        new Uint8Array(sab).set([104, 105, 106, 107]);
        const v = new Uint8Array(sab);
        (async () => {
          for (const x of [v.subarray(0, 2), sab]) {
            const s = new TextDecoderStream();
            const wr = s.writable.getWriter();
            const rd = s.readable.getReader();
            rd.read().catch(() => {});
            try { await wr.write(x); log.push('sin error'); } catch (e) { log.push(e.name); }
          }
          // Los cuerpos de Request y Response copian la vista al crearse; el SharedArrayBuffer va como texto.
          const view = v.subarray(0, 2), body = new Response(view);
          v[0] = 65;
          log.push(await body.text());
          v[0] = 104;
          log.push(await new Request('https://example.test/', { method: 'POST', body: new DataView(sab, 2, 2) }).text());
          log.push(await new Response(sab).text());
          const wm = new Uint8Array(new SharedArrayBuffer(8));
          wm.set([0, 97, 115, 109, 1, 0, 0, 0]);
          log.push(Object.keys(await WebAssembly.instantiate(wm)).join());
          for (const p of [() => crypto.subtle.digest('SHA-256', v), () => crypto.subtle.digest('SHA-256', sab), () => crypto.subtle.importKey('raw', v, { name: 'HMAC', hash: 'SHA-256' }, false, ['sign'])]) {
            try { await p(); log.push('sin error'); } catch (e) { log.push(e.name); }
          }
        })();
        "#,
    );
    assert_eq!(wait_log(&mut w, &sh, 9), "TypeError|TypeError|hi|jk|[object SharedArrayBuffer]|module,instance|TypeError|TypeError|TypeError");
}

/// Un hilo del renderer tiene varias paginas: cada una clona sus propios objetos de WebAssembly, tambien
/// las creadas antes que las demas (los identificadores de realm se repiten entre runtimes).
#[test]
fn cada_ventana_del_hilo_clona_sus_propios_objetos() {
    let (mut a, _sa) = isolated();
    js(
        &mut a,
        &format!(
            "window.mem = new WebAssembly.Memory({{ initial: 1, maximum: 1, shared: true }}); window.mod = new WebAssembly.Module({ADD_MODULE}); new Int32Array(mem.buffer)[0] = 11"
        ),
    );
    let (mut b, _sb) = isolated();
    js(
        &mut b,
        &format!("window.mem = new WebAssembly.Memory({{ initial: 2, maximum: 2, shared: true }}); window.mod = new WebAssembly.Module({EMPTY_MODULE})"),
    );
    let (mut c, _sc) = window();
    js(&mut c, &format!("window.mod = new WebAssembly.Module({OWN_ATOMICS_MODULE})"));
    check(
        &mut a,
        r#"
        const m = structuredClone(mem);
        eq(m.buffer.byteLength, 65536);
        eq(new Int32Array(m.buffer)[0], 11);
        eq(WebAssembly.Module.exports(structuredClone(mod))[0].name, 'add');
        "#,
    );
    check(&mut b, "eq(structuredClone(mem).buffer.byteLength, 131072); eq(WebAssembly.Module.exports(structuredClone(mod)).length, 0);");
    check(&mut c, "eq(WebAssembly.Module.exports(structuredClone(mod)).length, 2);");
}

/// Un worker `data:` no esta aislado aunque su pagina lo este: sin `SharedArrayBuffer`, y lo compartido
/// que le llega se rechaza con `messageerror`; un `Module` sin memoria compartida si llega.
#[test]
fn un_worker_data_no_esta_aislado() {
    let (mut w, sh) = isolated();
    js(
        &mut w,
        &format!(
            r#"
        window.log = [];
        const src = 'postMessage(String([crossOriginIsolated, typeof SharedArrayBuffer]));'
          + 'onmessage = e => postMessage(Object.prototype.toString.call(e.data)); onmessageerror = () => postMessage("messageerror")';
        const a = new Worker('data:text/javascript,' + encodeURIComponent(src));
        a.onmessage = e => log.push(e.data);
        a.postMessage(new SharedArrayBuffer(8));
        a.postMessage(new WebAssembly.Memory({{ initial: 1, maximum: 1, shared: true }}));
        a.postMessage(new WebAssembly.Module({EMPTY_MODULE}));
        "#
        ),
    );
    assert_eq!(wait_log(&mut w, &sh, 4), "false,undefined|messageerror|messageerror|[object WebAssembly.Module]");
}

#[test]
fn wait_async_entre_la_ventana_y_un_worker() {
    let (mut w, sh) = isolated();
    js(
        &mut w,
        r#"
        window.log = [];
        const src = `
          onmessage = e => {
            const a = new Int32Array(e.data);
            const r = Atomics.waitAsync(a, 0, 0, 20000);
            postMessage('async ' + r.async);
            r.value.then(v => { postMessage('worker ' + v); Atomics.store(a, 1, 1); Atomics.notify(a, 1); });
          };
        `;
        window.sab = new SharedArrayBuffer(16);
        window.a = new Int32Array(sab);
        const mine = Atomics.waitAsync(a, 1, 0, 20000);
        mine.value.then(v => log.push('ventana ' + v));
        const wk = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })));
        wk.onmessage = e => { log.push(e.data); if (log.length === 1) Atomics.notify(a, 0); };
        wk.postMessage(sab);
        "#,
    );
    let r = wait_log(&mut w, &sh, 3);
    let mut got: Vec<&str> = r.split('|').collect();
    got.sort_unstable();
    assert_eq!(got, ["async true", "ventana ok", "worker ok"]);
    // Con plazo: la ventana lo pide como proxima vez que despertar.
    js(&mut w, "log.length = 0; Atomics.waitAsync(a, 2, 0, 5).value.then(v => log.push(v))");
    assert!(w.next_wakeup().is_some());
    assert_eq!(wait_log(&mut w, &sh, 1), "timed-out");
}
