//! `WebSocket`: construccion, estados, eventos, `binaryType`, `bufferedAmount`, cierre y CSP.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::*;

fn ids(sh: &Shared) -> Vec<String> {
    sh.ws.borrow().clone()
}

fn first_id(sh: &Shared) -> WsId {
    let log = ids(sh);
    let open = log.iter().find(|l| l.starts_with("open:")).expect("sin open");
    open.split(':').nth(1).unwrap().parse().unwrap()
}

#[test]
fn construction_is_validated() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        eq(typeof WebSocket, 'function'); eq(WebSocket.CONNECTING, 0); eq(WebSocket.OPEN, 1); eq(WebSocket.CLOSING, 2); eq(WebSocket.CLOSED, 3);
        eq(WebSocket.prototype.OPEN, 1);
        throws(() => WebSocket('wss://a.test/'), 'TypeError', 'sin new');
        throws(() => new WebSocket(), 'TypeError', 'sin argumentos');
        throws(() => new WebSocket('wss://'), 'SyntaxError', 'url rota');
        throws(() => new WebSocket('ftp://a.test/'), 'SyntaxError', 'esquema');
        throws(() => new WebSocket('wss://a.test/#frag'), 'SyntaxError', 'fragmento');
        throws(() => new WebSocket('wss://a.test/', 'a b'), 'SyntaxError', 'subprotocolo con espacio');
        throws(() => new WebSocket('wss://a.test/', ['a', 'a']), 'SyntaxError', 'repetido');
        throws(() => new WebSocket('wss://a.test/', ['']), 'SyntaxError', 'vacio');
        throws(() => new WebSocket('ws://a.test/'), 'SecurityError', 'contenido mixto');
        throws(() => new WebSocket('wss://a.test:6667/'), 'SecurityError', 'puerto vetado');
        // Loopback sin cifrar si es de confianza, y http(s) se convierte.
        const a = new WebSocket('ws://127.0.0.1:9000/x'); eq(a.url, 'ws://127.0.0.1:9000/x');
        const b = new WebSocket('https://b.test/path?q=1'); eq(b.url, 'wss://b.test/path?q=1');
        const c = new WebSocket('/rel', ['chat', 'v2']); eq(c.url, 'wss://example.test/rel');
        eq(c.readyState, 0); eq(c.protocol, ''); eq(c.extensions, ''); eq(c.bufferedAmount, 0); eq(c.binaryType, 'blob');
        c.binaryType = 'arraybuffer'; eq(c.binaryType, 'arraybuffer'); c.binaryType = 'otro'; eq(c.binaryType, 'arraybuffer');
        eq(Object.prototype.toString.call(c), '[object WebSocket]');
        assert(c instanceof EventTarget);
        "#,
    );
    let log = ids(&sh);
    assert_eq!(log.len(), 3, "{log:?}");
    assert!(log[2].ends_with("wss://example.test/rel|chat,v2"), "{log:?}");
}

#[test]
fn lifecycle_messages_and_close() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        const ws = window.ws = new WebSocket('wss://echo.test/s', 'chat');
        ws.onopen = e => log.push('open:' + ws.readyState + ':' + ws.protocol + ':' + ws.extensions + ':' + e.isTrusted);
        ws.onmessage = e => log.push('msg:' + (typeof e.data === 'string' ? e.data : Object.prototype.toString.call(e.data) + (e.data.byteLength ?? e.data.size)) + ':' + e.origin + ':' + e.lastEventId);
        ws.addEventListener('error', () => log.push('error'));
        ws.onclose = e => log.push('close:' + e.code + ':' + e.reason + ':' + e.wasClean + ':' + ws.readyState + ':' + (e instanceof CloseEvent));
        try { ws.send('x'); } catch (e) { log.push('send-connecting:' + e.name); }
        "#,
    );
    let id = first_id(&sh);
    w.ws_notice(id, WsNotice::Opened { protocol: "chat".into(), extensions: "".into() });
    w.ws_notice(id, WsNotice::Text("hola".into()));
    w.ws_notice(id, WsNotice::Binary(vec![1, 2, 3]));
    js(&mut w, "ws.binaryType = 'arraybuffer'");
    w.ws_notice(id, WsNotice::Binary(vec![9; 5]));
    js(&mut w, "ws.send('hello'); ws.send(new Uint8Array([7, 8])); ws.send(new Blob(['abc'])); log.push('buffered:' + ws.bufferedAmount);");
    w.ws_notice(id, WsNotice::Sent(5 + 2 + 3));
    js(
        &mut w,
        "log.push('buffered2:' + ws.bufferedAmount); ws.close(1000, 'adios'); log.push('state:' + ws.readyState); ws.close(); ws.send('tarde'); log.push('buffered3:' + ws.bufferedAmount);",
    );
    // Lo que llega con el cierre empezado ya no se entrega.
    w.ws_notice(id, WsNotice::Text("tarde".into()));
    w.ws_notice(id, WsNotice::Closed { code: 1000, reason: "adios".into(), clean: true });
    w.run_tasks(10);
    let log = js(&mut w, "log.join('|')");
    assert_eq!(
        log,
        "send-connecting:InvalidStateError|open:1:chat::true|msg:hola:wss://echo.test:|msg:[object Blob]3:wss://echo.test:|msg:[object ArrayBuffer]5:wss://echo.test:|buffered:10|buffered2:0|state:2|buffered3:5|close:1000:adios:true:3:true"
    );
    let ops = ids(&sh);
    assert!(ops.contains(&format!("send:{id}:text:hello")), "{ops:?}");
    assert!(ops.contains(&format!("send:{id}:bin:[7, 8]")), "{ops:?}");
    assert!(ops.contains(&format!("send:{id}:bin:[97, 98, 99]")), "{ops:?}");
    assert_eq!(ops.iter().filter(|l| l.starts_with("close:")).count(), 1, "el segundo close() no hace nada: {ops:?}");
    assert!(ops.contains(&format!("close:{id}:Some(1000):adios")), "{ops:?}");
}

#[test]
fn close_arguments_are_checked() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        const ws = new WebSocket('wss://a.test/');
        throws(() => ws.close(999), 'InvalidAccessError'); throws(() => ws.close(1001), 'InvalidAccessError'); throws(() => ws.close(2999), 'InvalidAccessError'); throws(() => ws.close(5000), 'InvalidAccessError');
        throws(() => ws.close(1000, 'x'.repeat(124)), 'SyntaxError');
        throws(() => ws.close(1000, 'é'.repeat(62)), 'SyntaxError', '124 bytes UTF-8');
        eq(ws.readyState, 0);
        "#,
    );
    let _ = sh;
}

#[test]
fn close_while_connecting_fails_the_connection() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        const ws = window.ws = new WebSocket('wss://a.test/');
        ws.onopen = () => log.push('open');
        ws.onerror = () => log.push('error:' + ws.readyState);
        ws.onclose = e => log.push('close:' + e.code + ':' + e.wasClean + ':' + ws.readyState);
        ws.close(1000);
        log.push('state:' + ws.readyState);
        "#,
    );
    let id = first_id(&sh);
    // Una respuesta tardia del navegador no cambia nada.
    w.ws_notice(id, WsNotice::Opened { protocol: String::new(), extensions: String::new() });
    w.run_tasks(10);
    assert_eq!(js(&mut w, "log.join('|')"), "state:2|error:3|close:1006:false:3");
    assert!(ids(&sh).contains(&format!("abort:{id}")), "{:?}", ids(&sh));
}

#[test]
fn failures_fire_error_then_close() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        const ws = window.ws = new WebSocket('wss://a.test/');
        ws.onerror = () => log.push('error');
        ws.onclose = e => log.push('close:' + e.code + ':' + e.wasClean);
        "#,
    );
    let id = first_id(&sh);
    w.ws_notice(id, WsNotice::Error);
    w.ws_notice(id, WsNotice::Closed { code: 1006, reason: String::new(), clean: false });
    // Notificaciones de una conexion que ya acabo se ignoran.
    w.ws_notice(id, WsNotice::Text("x".into()));
    w.run_tasks(10);
    assert_eq!(js(&mut w, "log.join('|')"), "error|close:1006:false");
    assert_eq!(js(&mut w, "ws.readyState + ''"), "3");
}

#[test]
fn csp_connect_src_blocks_asynchronously() {
    let opts = WindowOptions { url: "https://example.test/p".into(), csp: vec!["connect-src 'self' wss://ok.test".into()], ..Default::default() };
    let (mut w, sh) = window_with("<!DOCTYPE html><html><body></body></html>", opts);
    js(
        &mut w,
        r#"
        window.log = [];
        for (const u of ['wss://ok.test/a', 'wss://example.test/b', 'wss://evil.test/c']) {
          const ws = new WebSocket(u);
          ws.onerror = () => log.push('error:' + u);
          ws.onclose = e => log.push('close:' + u + ':' + e.code);
        }
        "#,
    );
    w.run_tasks(10);
    assert_eq!(js(&mut w, "log.join('|')"), "error:wss://evil.test/c|close:wss://evil.test/c:1006");
    // Solo las permitidas llegaron al integrador.
    assert_eq!(ids(&sh).len(), 2, "{:?}", ids(&sh));
}

#[test]
fn host_without_network_fails_the_connection() {
    // Un integrador sin soporte: `ws_open` devuelve `None`.
    struct NoNet;
    impl Host for NoNet {
        fn now(&mut self) -> f64 {
            0.0
        }
        fn random_bytes(&mut self, out: &mut [u8]) {
            out.fill(1);
        }
    }
    let mut parser = rsm_html::Parser::new(rsm_html::ParserOptions::default());
    parser.feed_str("<!DOCTYPE html><html><body></body></html>");
    parser.finish();
    let mut w = Window::with_parser(Box::new(NoNet), WindowOptions { url: "https://example.test/".into(), ..Default::default() }, parser).expect("ventana");
    while !matches!(w.parser().expect("parser").run(), rsm_html::ParseEvent::Done) {}
    w.finish_parsing();
    js(
        &mut w,
        "window.log = []; const ws = new WebSocket('wss://a.test/'); ws.onerror = () => log.push('error'); ws.onclose = e => log.push('close:' + e.code);",
    );
    w.run_tasks(10);
    assert_eq!(js(&mut w, "log.join('|')"), "error|close:1006");
}

#[test]
fn buffered_amount_overflow_fails_the_connection() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        const ws = window.ws = new WebSocket('wss://a.test/');
        ws.onclose = e => log.push('close:' + e.code);
        "#,
    );
    let id = first_id(&sh);
    w.ws_notice(id, WsNotice::Opened { protocol: String::new(), extensions: String::new() });
    js(&mut w, "const big = new Uint8Array(1 << 20); for (let i = 0; i < 40; i++) ws.send(big);");
    w.run_tasks(10);
    assert_eq!(js(&mut w, "log.join('|')"), "close:1006");
    assert!(ids(&sh).contains(&format!("abort:{id}")));
}

/// Atiende al worker hasta que `done` se cumpla.
fn until(w: &mut Window, mut done: impl FnMut(&mut Window) -> bool) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        w.run_tasks(1000);
        if done(w) {
            return;
        }
        assert!(std::time::Instant::now() < end, "tiempo agotado");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[test]
fn worker_websocket_goes_through_the_page() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        const src = `
          const ws = new WebSocket('wss://echo.test/w', 'p1');
          ws.binaryType = 'arraybuffer';
          ws.onopen = () => { postMessage('open:' + ws.readyState + ':' + ws.protocol); ws.send('ping'); };
          ws.onmessage = e => { postMessage('msg:' + (typeof e.data === 'string' ? e.data : e.data.byteLength)); if (e.data === 'pong') ws.send(new Uint8Array([1, 2, 3])); else ws.close(1000, 'fin'); };
          ws.onclose = e => postMessage('close:' + e.code + ':' + e.reason + ':' + e.wasClean);
          ws.onerror = () => postMessage('error');
        `;
        const wk = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })));
        wk.onmessage = e => log.push(e.data);
        "#,
    );
    until(&mut w, |_| sh.ws.borrow().iter().any(|l| l.starts_with("open:")));
    let id = first_id(&sh);
    assert!(sh.ws.borrow()[0].ends_with("wss://echo.test/w|p1"), "{:?}", sh.ws.borrow());
    w.ws_notice(id, WsNotice::Opened { protocol: "p1".into(), extensions: String::new() });
    until(&mut w, |_| sh.ws.borrow().iter().any(|l| l == &format!("send:{id}:text:ping")));
    w.ws_notice(id, WsNotice::Text("pong".into()));
    until(&mut w, |_| sh.ws.borrow().iter().any(|l| l == &format!("send:{id}:bin:[1, 2, 3]")));
    w.ws_notice(id, WsNotice::Binary(vec![0; 4]));
    until(&mut w, |_| sh.ws.borrow().iter().any(|l| l.starts_with("close:")));
    assert!(sh.ws.borrow().contains(&format!("close:{id}:Some(1000):fin")));
    w.ws_notice(id, WsNotice::Closed { code: 1000, reason: "fin".into(), clean: true });
    until(&mut w, |w| js(w, "String(log.length)") == "4");
    assert_eq!(js(&mut w, "log.join('|')"), "open:1:p1|msg:pong|msg:4|close:1000:fin:true");
}
