//! `BroadcastChannel` y Web Locks desde los scripts, con el navegador de mentira: las ordenes
//! que salen de la ventana y las novedades que se le entregan a mano. El reparto de verdad
//! entre documentos (`rsm_host::coord`) se prueba en su crate y de extremo a extremo en
//! `crates/browser/tests/coord.rs`.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::*;
use std::time::{Duration, Instant};

fn take(sh: &Shared) -> Vec<(u32, CoordOp)> {
    std::mem::take(&mut *sh.coord.borrow_mut())
}

fn deliver(w: &mut Window, ev: CoordEvent) {
    w.coord_event(0, ev);
    w.run_tasks(100);
}

/// Bytes de un mensaje tal como los enviaria otro documento.
fn post_from_script(w: &mut Window, sh: &Shared, value: &str) -> Vec<u8> {
    js(w, &format!("{{ const c = new BroadcastChannel('tmp'); c.postMessage({value}); c.close(); }}"));
    take(sh)
        .into_iter()
        .find_map(|(_, op)| match op {
            CoordOp::Post { data, .. } => Some(data),
            _ => None,
        })
        .expect("mensaje")
}

#[test]
fn broadcast_channel_sends_and_receives() {
    let (mut w, sh) = window();
    assert_eq!(js(&mut w, "try { new BroadcastChannel(); } catch (e) { e.name }"), "TypeError");
    js(
        &mut w,
        "self.log = []; self.a = new BroadcastChannel('canal'); self.b = new BroadcastChannel('canal');
         a.onmessage = e => log.push('a:' + JSON.stringify(e.data) + ':' + e.origin + ':' + e.isTrusted + ':' + (e.source === null) + ':' + e.ports.length);
         b.addEventListener('message', e => log.push('b:' + e.data.x));
         b.onmessageerror = e => log.push('error:' + e.data);
         'ok'",
    );
    assert_eq!(js(&mut w, "a.name + ' ' + String(a) + ' ' + (a instanceof EventTarget)"), "canal [object BroadcastChannel] true");
    let ops = take(&sh);
    assert_eq!(ops, vec![(0, CoordOp::Open { channel: 1, name: "canal".into() }), (0, CoordOp::Open { channel: 2, name: "canal".into() })]);
    js(&mut w, "a.postMessage({ x: [1, 'dos'] })");
    let ops = take(&sh);
    let [(0, CoordOp::Post { channel: 1, data })] = ops.as_slice() else { panic!("{ops:?}") };
    // Lo que llega a los dos canales (el navegador no lo devuelve al que lo envio): cada uno
    // con su propio clon.
    deliver(&mut w, CoordEvent::Message { channels: vec![1, 2], data: data.clone() });
    assert_eq!(js(&mut w, "log.join('|')"), r#"a:{"x":[1,"dos"]}:https://example.test:true:true:0|b:1,dos"#);
    // Se acusa lo entregado.
    assert_eq!(take(&sh), vec![(0, CoordOp::Delivered { bytes: data.len() as u64 })]);
    // Bytes que no se pueden reconstruir: `messageerror`.
    js(&mut w, "log.length = 0");
    deliver(&mut w, CoordEvent::Message { channels: vec![2], data: vec![0xff, 0xfe] });
    assert_eq!(js(&mut w, "log.join('|')"), "error:null");
    // Lo que no se puede clonar no sale.
    assert_eq!(js(&mut w, "try { a.postMessage(() => 1); 'no' } catch (e) { e.name }"), "DataCloneError");
    take(&sh);
    // Cerrado: no envia (InvalidStateError), no recibe y se avisa al navegador.
    js(&mut w, "log.length = 0; b.close(); b.close();");
    assert_eq!(take(&sh), vec![(0, CoordOp::Close { channel: 2 })]);
    assert_eq!(js(&mut w, "try { b.postMessage(1); 'no' } catch (e) { e.name }"), "InvalidStateError");
    let data = post_from_script(&mut w, &sh, "7");
    deliver(&mut w, CoordEvent::Message { channels: vec![2, 99], data });
    assert_eq!(js(&mut w, "log.join('|')"), "");
}

/// Abierto, el documento no entra en la cache de ida y vuelta; cerrado, si.
#[test]
fn open_channels_and_locks_block_back_forward_cache() {
    let (mut w, sh) = window();
    assert!(!w.blocks_back_forward_cache());
    js(&mut w, "self.c = new BroadcastChannel('x')");
    assert!(w.blocks_back_forward_cache());
    js(&mut w, "c.close()");
    assert!(!w.blocks_back_forward_cache());
    js(&mut w, "self.p = navigator.locks.request('l', () => new Promise(r => { self.release = r; }))");
    assert!(w.blocks_back_forward_cache(), "peticion pendiente");
    deliver(&mut w, CoordEvent::Granted(1));
    assert!(w.blocks_back_forward_cache(), "lock concedido");
    js(&mut w, "release()");
    w.run_tasks(10);
    assert!(!w.blocks_back_forward_cache());
    assert_eq!(take(&sh).last(), Some(&(0, CoordOp::Release { id: 1 })));
}

#[test]
fn lock_request_lifecycle() {
    let (mut w, sh) = window();
    js(
        &mut w,
        "self.log = [];
         navigator.locks.request('r', l => { log.push('cb ' + l.name + ' ' + l.mode + ' ' + String(l)); return new Promise(res => { self.free = res; }); })
           .then(v => log.push('fin ' + v));
         navigator.locks.request('r', { mode: 'shared', ifAvailable: true }, l => { log.push('disponible ' + l); return 5; }).then(v => log.push('fin2 ' + v));
         'ok'",
    );
    assert_eq!(
        take(&sh),
        vec![
            (0, CoordOp::Request { id: 1, name: "r".into(), exclusive: true, if_available: false, steal: false }),
            (0, CoordOp::Request { id: 2, name: "r".into(), exclusive: false, if_available: true, steal: false }),
        ]
    );
    deliver(&mut w, CoordEvent::Granted(1));
    deliver(&mut w, CoordEvent::NotAvailable(2));
    assert_eq!(js(&mut w, "log.join('|')"), "cb r exclusive [object Lock]|disponible null|fin2 5");
    assert_eq!(take(&sh), vec![], "sin lock no hay nada que soltar; el primero sigue");
    js(&mut w, "free('hecho')");
    w.run_tasks(10);
    assert_eq!(js(&mut w, "log.join('|')"), "cb r exclusive [object Lock]|disponible null|fin2 5|fin hecho");
    assert_eq!(take(&sh), vec![(0, CoordOp::Release { id: 1 })]);
    // El callback lanza: se suelta y la promesa se rechaza con lo lanzado.
    js(&mut w, "log.length = 0; navigator.locks.request('t', () => { throw new RangeError('x'); }).catch(e => log.push(e.name))");
    take(&sh);
    deliver(&mut w, CoordEvent::Granted(3));
    assert_eq!(js(&mut w, "log.join('|')"), "RangeError");
    assert_eq!(take(&sh), vec![(0, CoordOp::Release { id: 3 })]);
    // Robado: AbortError, y al terminar el callback ya no se suelta nada.
    js(&mut w, "log.length = 0; navigator.locks.request('s', () => new Promise(r => { self.fin = r; })).catch(e => log.push(e.name))");
    take(&sh);
    deliver(&mut w, CoordEvent::Granted(4));
    deliver(&mut w, CoordEvent::Stolen(4));
    js(&mut w, "fin()");
    w.run_tasks(10);
    assert_eq!(js(&mut w, "log.join('|')"), "AbortError");
    assert_eq!(take(&sh), vec![]);
    // Demasiadas en el proceso.
    js(&mut w, "log.length = 0; navigator.locks.request('u', () => 1).catch(e => log.push(e.name))");
    deliver(&mut w, CoordEvent::Failed(5));
    assert_eq!(js(&mut w, "log.join('|')"), "UnknownError");
}

#[test]
fn lock_options_are_checked() {
    let (mut w, sh) = window();
    let reject = |w: &mut Window, call: &str| {
        js(w, &format!("self.r = 'pendiente'; {call}.then(() => {{ self.r = 'ok'; }}, e => {{ self.r = e.name; }})"));
        w.run_tasks(10);
        js(w, "r")
    };
    let l = "navigator.locks";
    assert_eq!(reject(&mut w, &format!("{l}.request('-x', () => 1)")), "NotSupportedError");
    assert_eq!(reject(&mut w, &format!("{l}.request('x', {{ steal: true, ifAvailable: true }}, () => 1)")), "NotSupportedError");
    assert_eq!(reject(&mut w, &format!("{l}.request('x', {{ steal: true, mode: 'shared' }}, () => 1)")), "NotSupportedError");
    assert_eq!(reject(&mut w, &format!("{l}.request('x', {{ mode: 'otro' }}, () => 1)")), "TypeError");
    assert_eq!(reject(&mut w, &format!("{l}.request('x', {{ signal: {{}} }}, () => 1)")), "TypeError");
    assert_eq!(reject(&mut w, &format!("{l}.request('x', {{ signal: new AbortController().signal, steal: true }}, () => 1)")), "NotSupportedError");
    assert_eq!(reject(&mut w, &format!("{l}.request('x', {{}})")), "TypeError");
    assert_eq!(reject(&mut w, &format!("{l}.request('x')")), "TypeError");
    assert_eq!(reject(&mut w, &format!("{l}.request('x'.repeat(2000), () => 1)")), "NotSupportedError");
    assert_eq!(reject(&mut w, &format!("{l}.request('x', {{ signal: AbortSignal.abort() }}, () => 1)")), "AbortError");
    assert_eq!(reject(&mut w, "LockManager.prototype.request.call({}, 'x', () => 1)"), "TypeError");
    assert_eq!(js(&mut w, "try { new Lock() } catch (e) { e.name }"), "TypeError");
    assert_eq!(js(&mut w, "try { new LockManager() } catch (e) { e.name }"), "TypeError");
    assert_eq!(take(&sh), vec![], "nada de esto llega al navegador");
    // Retirada con la senal mientras espera: se rechaza con su motivo y se avisa al navegador; si
    // la concesion llega despues, se suelta en el acto.
    js(
        &mut w,
        "self.ac = new AbortController(); self.r = ''; navigator.locks.request('x', { signal: ac.signal }, () => { self.r = 'corrio'; }).catch(e => { self.r = e; })",
    );
    take(&sh);
    js(&mut w, "ac.abort('basta')");
    w.run_tasks(10);
    assert_eq!(js(&mut w, "r"), "basta");
    assert_eq!(take(&sh), vec![(0, CoordOp::Release { id: 1 })]);
    deliver(&mut w, CoordEvent::Granted(1));
    assert_eq!(js(&mut w, "r"), "basta");
    assert_eq!(take(&sh), vec![(0, CoordOp::Release { id: 1 })]);
}

#[test]
fn lock_query() {
    let (mut w, sh) = window();
    js(&mut w, "self.q = null; navigator.locks.query().then(s => { self.q = JSON.stringify(s); })");
    assert_eq!(take(&sh), vec![(0, CoordOp::Query { id: 1 })]);
    let e = |name: &str, exclusive, client: &str| LockEntry { name: name.into(), exclusive, client: client.into() };
    deliver(&mut w, CoordEvent::Snapshot { id: 1, held: vec![e("a", true, "c1")], pending: vec![e("a", false, "c2"), e("b", true, "c1")] });
    assert_eq!(
        js(&mut w, "q"),
        r#"{"held":[{"name":"a","mode":"exclusive","clientId":"c1"}],"pending":[{"name":"a","mode":"shared","clientId":"c2"},{"name":"b","mode":"exclusive","clientId":"c1"}]}"#
    );
    // Se dice al navegador que ya se leyo, para que conteste la siguiente.
    assert_eq!(take(&sh), vec![(0, CoordOp::SnapshotRead)]);
}

/// Web Locks solo existe en contextos seguros; `BroadcastChannel`, en todos.
#[test]
fn locks_need_a_secure_context() {
    let (mut w, _sh) = window_with("<!DOCTYPE html><body>", WindowOptions { url: "http://example.test/a.html".into(), ..Default::default() });
    assert_eq!(
        js(&mut w, "[typeof navigator.locks, typeof LockManager, typeof Lock, typeof BroadcastChannel, 'locks' in navigator].join()"),
        "undefined,undefined,undefined,function,false"
    );
    let (mut w, _sh) = window();
    assert_eq!(
        js(
            &mut w,
            "[typeof navigator.locks, navigator.locks === navigator.locks, navigator.locks instanceof LockManager, Object.getOwnPropertyDescriptor(window.constructor.prototype, 'BroadcastChannel') !== undefined || 'BroadcastChannel' in window].join()"
        ),
        "object,true,true,true"
    );
}

/// En un worker dedicado: las ordenes salen con el numero del worker y las novedades le llegan
/// por la ventana; al terminar, la ventana avisa de que se fue.
#[test]
fn works_in_dedicated_workers() {
    let (mut w, sh) = window();
    js(
        &mut w,
        "self.log = [];
         const src = `const c = new BroadcastChannel('w'); c.onmessage = e => postMessage('recibido ' + e.data);
                      navigator.locks.request('l', l => postMessage('lock ' + l.name)); postMessage('listo');`;
         self.wk = new Worker(URL.createObjectURL(new Blob([src])));
         wk.onmessage = e => log.push(e.data);
         'ok'",
    );
    let end = Instant::now() + Duration::from_secs(30);
    let mut ctx = 0;
    while js(&mut w, "log.join('|')") != "listo" || ctx == 0 {
        w.run_tasks(100);
        for (c, op) in take(&sh) {
            assert_ne!(c, 0, "{op:?}");
            ctx = c;
            match op {
                CoordOp::Open { channel, .. } => assert_eq!(channel, 1),
                CoordOp::Request { id, .. } => assert_eq!(id, 1),
                op => panic!("{op:?}"),
            }
        }
        assert!(Instant::now() < end, "{:?}", sh.console.borrow());
        std::thread::sleep(Duration::from_millis(1));
    }
    let data = post_from_script(&mut w, &sh, "'hola'");
    w.coord_event(ctx, CoordEvent::Message { channels: vec![1], data: data.clone() });
    w.coord_event(ctx, CoordEvent::Granted(1));
    while js(&mut w, "log.length") != "3" {
        w.run_tasks(100);
        assert!(Instant::now() < end, "{:?}", sh.console.borrow());
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(js(&mut w, "log.slice(1).sort().join('|')"), "lock l|recibido hola");
    let mut ops = Vec::new();
    js(&mut w, "wk.terminate()");
    while !ops.iter().any(|o: &(u32, CoordOp)| o.1 == CoordOp::Gone) {
        w.run_tasks(100);
        ops.extend(take(&sh));
        assert!(Instant::now() < end, "{ops:?}");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(ops.iter().all(|o| o.0 == ctx), "{ops:?}");
    assert!(ops.contains(&(ctx, CoordOp::Delivered { bytes: data.len() as u64 })), "{ops:?}");
}
