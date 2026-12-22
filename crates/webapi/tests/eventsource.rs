//! `EventSource`: analisis del flujo, eventos con nombre, identificadores, `retry` y reconexion.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::*;

fn head(status: u16, ct: &str) -> ResponseHead {
    ResponseHead {
        url: "https://example.test/stream".into(),
        status,
        status_text: "OK".into(),
        headers: vec![("Content-Type".into(), ct.into())],
        response_type: "basic".into(),
        redirected: false,
    }
}

fn last_fetch(sh: &Shared) -> (RequestId, FetchRequest) {
    sh.fetches.borrow().last().cloned().expect("sin peticion")
}

fn feed(w: &mut Window, id: RequestId, chunks: &[&[u8]]) {
    for c in chunks {
        w.fetch_data(id, c);
        w.run_tasks(100);
    }
}

#[test]
fn parses_the_stream_and_dispatches_events() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        const es = window.es = new EventSource('/stream', { withCredentials: true });
        es.onopen = () => log.push('open:' + es.readyState);
        es.onmessage = e => log.push('msg:' + JSON.stringify(e.data) + ':' + e.lastEventId + ':' + e.origin + ':' + e.type);
        es.addEventListener('tick', e => log.push('tick:' + e.data));
        es.onerror = () => log.push('error:' + es.readyState);
        "#,
    );
    check(
        &mut w,
        r#"
        eq(es.readyState, 0); eq(es.url, 'https://example.test/stream'); eq(es.withCredentials, true);
        eq(EventSource.CONNECTING, 0); eq(EventSource.OPEN, 1); eq(EventSource.CLOSED, 2); eq(es.CLOSED, 2);
        eq(Object.prototype.toString.call(es), '[object EventSource]'); assert(es instanceof EventTarget);
        "#,
    );
    let (id, req) = last_fetch(&sh);
    assert_eq!(req.url, "https://example.test/stream");
    assert_eq!(req.method, "GET");
    assert_eq!(req.mode, "cors");
    assert_eq!(req.credentials, "include");
    assert_eq!(req.cache, "no-store");
    assert!(req.headers.iter().any(|h| h.0 == "accept" && h.1 == "text/event-stream"), "{:?}", req.headers);
    assert!(!req.headers.iter().any(|h| h.0 == "last-event-id"));
    w.fetch_response(id, &head(200, "text/event-stream; charset=utf-8"));
    w.run_tasks(100);
    feed(
        &mut w,
        id,
        &[
            b"\xEF\xBB\xBF: comentario\n",
            b"data: uno\n\n",
            b"id: 7\ndata: dos\r\ndata:tres\r\n\r\n",
            // CRLF partido entre trozos, y un CR solo como final de linea.
            b"event: tick\rdata: x\r",
            b"\n\r",
            b"\ndata: sin id\n\n",
            b"id: a\0b\ndata: ignora el id\n\n",
            b"event: vacio\n\n",
            b"data\n\n",
            b"data: \xC3",
            b"\xA9\n\n",
        ],
    );
    let log = js(&mut w, "log.join('|')");
    assert_eq!(
        log,
        "open:1|msg:\"uno\"::https://example.test:message|msg:\"dos\\ntres\":7:https://example.test:message|tick:x|msg:\"sin id\":7:https://example.test:message|msg:\"ignora el id\":7:https://example.test:message|msg:\"\":7:https://example.test:message|msg:\"é\":7:https://example.test:message"
    );
}

#[test]
fn reconnects_with_last_event_id_and_retry() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        const es = window.es = new EventSource('/stream');
        es.onopen = () => log.push('open');
        es.onmessage = e => log.push('msg:' + e.data);
        es.onerror = () => log.push('error:' + es.readyState);
        "#,
    );
    let (id, _) = last_fetch(&sh);
    w.fetch_response(id, &head(200, "text/event-stream"));
    w.run_tasks(100);
    feed(&mut w, id, &[b"retry: 50\nid: 42\ndata: a\n\n", b"retry: nope\n"]);
    // El servidor corta: error, estado CONNECTING y nueva peticion tras `retry`.
    w.fetch_finished(id, true);
    w.run_tasks(100);
    assert_eq!(js(&mut w, "log.join('|')"), "open|msg:a|error:0");
    assert_eq!(sh.fetches.borrow().len(), 1, "aun no toca reconectar");
    sh.now.set(sh.now.get() + 100.0);
    w.run_tasks(100);
    let (id2, req2) = last_fetch(&sh);
    assert_ne!(id2, id);
    assert_eq!(req2.headers.iter().find(|h| h.0 == "last-event-id").map(|h| h.1.as_str()), Some("42"), "{:?}", req2.headers);
    assert_eq!(req2.credentials, "same-origin");
    w.fetch_response(id2, &head(200, "text/event-stream"));
    w.run_tasks(100);
    feed(&mut w, id2, &[b"data: b\n\n"]);
    assert_eq!(js(&mut w, "log.join('|')"), "open|msg:a|error:0|open|msg:b");
    // Un fallo de red al conectar tambien se reintenta.
    w.fetch_finished(id2, false);
    w.run_tasks(100);
    assert_eq!(js(&mut w, "log.slice(-1)[0]"), "error:0");
    // close() no reconecta mas ni deja pasar mas eventos.
    js(&mut w, "es.close(); log.push('closed:' + es.readyState)");
    sh.now.set(sh.now.get() + 1000.0);
    let n = sh.fetches.borrow().len();
    w.run_tasks(100);
    assert_eq!(sh.fetches.borrow().len(), n);
}

#[test]
fn bad_responses_close_the_connection() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        for (const u of ['/a', '/b', '/c']) {
          const es = new EventSource(u);
          es.onopen = () => log.push('open:' + u);
          es.onerror = () => log.push('error:' + u + ':' + es.readyState);
        }
        "#,
    );
    let reqs = sh.fetches.borrow().clone();
    assert_eq!(reqs.len(), 3);
    w.fetch_response(reqs[0].0, &head(404, "text/event-stream"));
    w.fetch_response(reqs[1].0, &head(200, "text/html"));
    w.fetch_response(reqs[2].0, &head(204, "text/event-stream"));
    w.run_tasks(100);
    assert_eq!(js(&mut w, "log.join('|')"), "error:/a:2|error:/b:2|error:/c:2");
    // Sin reconexion.
    sh.now.set(sh.now.get() + 100_000.0);
    w.run_tasks(100);
    assert_eq!(sh.fetches.borrow().len(), 3);
}

#[test]
fn constructor_is_validated_and_event_handlers_behave() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        throws(() => new EventSource(), 'TypeError');
        throws(() => EventSource('/x'), 'TypeError');
        throws(() => new EventSource('http://'), 'SyntaxError');
        const es = new EventSource('/x');
        eq(es.onopen, null); eq(es.onmessage, null); eq(es.onerror, null);
        const f = () => {}; es.onmessage = f; eq(es.onmessage, f); es.onmessage = 5; eq(es.onmessage, null);
        const d = Object.getOwnPropertyDescriptor(EventSource.prototype, 'readyState'); eq(typeof d.get, 'function'); eq(d.enumerable, true);
        throws(() => d.get.call({}), 'TypeError');
        es.close(); es.close();
        "#,
    );
}
