//! Los eventos `isTrusted` los crea el navegador: la pagina (o el script de un service worker) no
//! consigue que salga marcado un objeto que ella elija, ni con datos suyos.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_idb::tlv::{Item, frame};
use rsm_webapi::*;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[test]
fn a_priority_change_cannot_be_swapped_for_another_event() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const c = new TaskController();
        const got = [];
        for (const type of ['click', 'prioritychange']) {
          c.signal.addEventListener(type, e => got.push([e.type, e.isTrusted, e instanceof TaskPriorityChangeEvent, e.previousPriority].join()));
        }
        // Con `super()` cambiado, `new TaskPriorityChangeEvent` daria el objeto que la pagina quiera.
        Object.setPrototypeOf(TaskPriorityChangeEvent, function () { return new MouseEvent('click'); });
        c.setPriority('background');
        eq(got.join(';'), 'prioritychange,true,true,user-visible');
        "#,
    );
}

fn answer(w: &mut Window, id: RequestId, url: &str, content_type: &str, body: &[u8]) {
    let head = ResponseHead {
        url: url.into(),
        status: 200,
        status_text: "OK".into(),
        headers: vec![("Content-Type".into(), content_type.into()), ("Access-Control-Allow-Origin".into(), "*".into())],
        response_type: "cors".into(),
        redirected: false,
    };
    w.fetch_response(id, &head);
    w.fetch_data(id, body);
    w.fetch_finished(id, true);
    for _ in 0..20 {
        w.run_tasks(100);
    }
}

fn last_fetch(sh: &Shared) -> (RequestId, FetchRequest) {
    sh.fetches.borrow().last().cloned().expect("sin peticion")
}

#[test]
fn an_event_source_only_fires_on_itself() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        self.box = new EventTarget();
        self.got = [];
        box.addEventListener('message', e => got.push(['caja', e.isTrusted, e.data].join()));
        EventSource; // La clase nace al primer uso.
        // Con `super()` cambiado, `new EventSource` daria el objeto que la pagina quiera.
        Object.setPrototypeOf(EventSource, function () { return box; });
        self.es = new EventSource('/stream');
        es.addEventListener('message', e => got.push([e.target === es && es !== box ? 'fuente' : 'otro', e.isTrusted, e.data, e.origin].join()));
        "#,
    );
    let (id, req) = last_fetch(&sh);
    answer(&mut w, id, &req.url, "text/event-stream", b"data: hola\n\n");
    check(&mut w, "eq(got.join(';'), 'fuente,true,hola,https://example.test'); es.close();");
}

#[test]
fn a_response_made_by_the_page_opens_no_event_source() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        self.got = [];
        self.es = new EventSource('https://victim.example/stream');
        es.addEventListener('message', e => got.push([e.isTrusted, e.origin, e.data].join()));
        // La promesa de `fetch` pregunta a la respuesta por `then`: la pagina cambia la de verdad por
        // una suya, que no tiene direccion y dejaria a sus datos con el origen pedido.
        const own = new Response('data: mio\n\n', { headers: { 'content-type': 'text/event-stream' } });
        Response.prototype.then = function (done) { delete Response.prototype.then; done(own); };
        "#,
    );
    let (id, req) = last_fetch(&sh);
    answer(&mut w, id, &req.url, "text/event-stream", b"data: real\n\n");
    check(&mut w, "eq('then' in Response.prototype, false, 'no se cambio'); eq(got.join(';'), ''); eq(es.readyState, 2);");
}

/// Arranca un service worker con `script`, que pide `/listo` cuando ha puesto sus oyentes; entonces el
/// navegador le manda los eventos `events` (lo que va tras el numero de cada `DISPATCH`). Da lo que dice
/// por `/volcado`, hasta `count` cosas.
fn worker(script: &str, events: &[Vec<Item>], count: usize) -> Vec<String> {
    let (mut w, sh) = window();
    let url = "https://example.test/dir/w.js";
    let version = || Item::List(vec![Item::Num(1.0), Item::str(url), Item::Num(0.0)]);
    let registration = Item::List(vec![Item::Num(1.0), Item::str("https://example.test/dir/"), Item::Num(0.0), Item::Null, Item::Null, version()]);
    let mut start = Vec::new();
    // `rsm_sw::op::START` y, mas abajo, `op::DISPATCH`.
    frame(&Item::List(vec![Item::Num(370.0), registration, version()]), &mut start);
    w.start_service_worker(url, false, start);
    let end = Instant::now() + Duration::from_secs(60);
    let (mut served, mut said) = (0, Vec::new());
    while said.len() < count {
        w.run_tasks(1000);
        let requests: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow()[served..].to_vec();
        served += requests.len();
        for (id, r) in requests {
            if r.url.ends_with("/volcado") {
                said.push(String::from_utf8(r.body.as_deref().unwrap_or_default().to_vec()).expect("texto"));
            }
            if r.url.ends_with("/listo") {
                for (i, event) in events.iter().enumerate() {
                    let mut message = Vec::new();
                    let head = [Item::Num(371.0), Item::Num(i as f64 + 1.0)];
                    frame(&Item::List(head.into_iter().chain(event.iter().cloned()).collect()), &mut message);
                    w.sw_message(1, &message);
                }
            }
            answer(&mut w, id, &r.url, "text/javascript", script.as_bytes());
        }
        assert!(Instant::now() < end, "el hilo no responde: {said:?}; consola: {:?}", sh.console.borrow());
        std::thread::sleep(Duration::from_millis(1));
    }
    said
}

/// El script de un service worker que intenta que el navegador marque de confianza un evento suyo.
#[test]
fn a_worker_cannot_choose_the_events_the_browser_sends_it() {
    let script = r#"
        const say = what => fetch('/volcado', { method: 'POST', body: what });
        addEventListener('attack', e => say(['attack', e.isTrusted, e.data].join()));
        addEventListener('install', e => say(['install', e.isTrusted, e instanceof ExtendableEvent].join()));
        Object.setPrototypeOf(ExtendableEvent, function () { return new MessageEvent('attack', { data: 'mine' }); });
        fetch('/listo');
    "#;
    assert_eq!(worker(script, &[vec![Item::str("install")]], 1), ["install,true,true"]);
}

/// Y los que le manda (los de `fetch` y los mensajes, con sus datos) llegan de confianza y de su clase
/// aunque haya cambiado de que heredan las clases.
#[test]
fn a_worker_receives_requests_and_messages_as_trusted_events_of_their_class() {
    let script = r#"
        const say = what => fetch('/volcado', { method: 'POST', body: what });
        addEventListener('fetch', e => {
          e.respondWith(new Response('ok'));
          say([e.type, e.isTrusted, e instanceof FetchEvent, e instanceof ExtendableEvent, e.request.url, e.clientId, e.cancelable].join());
        });
        addEventListener('messageerror', e => {
          say([e.type, e.isTrusted, e instanceof ExtendableMessageEvent, e instanceof ExtendableEvent, e.source.id, e.origin, e.data].join());
        });
        for (const C of [FetchEvent, ExtendableMessageEvent]) Object.setPrototypeOf(C, function () { return new Event('mine'); });
        fetch('/listo');
    "#;
    let text = |t: &str| Item::str(t);
    let request = ["https://example.test/dir/a", "GET"].map(text).into_iter();
    let rest = ["", "cors", "same-origin", "default", "follow", "", ""].map(text);
    let request = Item::List(request.chain([Item::List(Vec::new()), Item::Null]).chain(rest).collect());
    let client =
        Item::List(vec![text("c1"), text("https://example.test/dir/page.html"), text("window"), text("top-level"), Item::Bool(true), Item::Bool(true)]);
    let events = [
        vec![text("fetch"), request, text("c1"), text(""), Item::Bool(false)],
        // Unos datos que no se pueden leer dan `messageerror`, que se hace igual que `message`.
        vec![text("message"), Item::List(vec![text("client"), client]), Item::Bytes(vec![0xff, 0xff])],
    ];
    let mut said = worker(script, &events, 2);
    said.sort();
    assert_eq!(said, ["fetch,true,true,true,https://example.test/dir/a,c1,true", "messageerror,true,true,true,c1,https://example.test,"]);
}

/// Y al reves: un mensaje de su service worker llega a la ventana, de confianza.
#[test]
fn a_message_from_the_service_worker_reaches_the_window() {
    let shared = Rc::new(Shared::default());
    shared.service_workers.set(true);
    let opts = WindowOptions { url: "https://example.test/dir/page.html".into(), ..Default::default() };
    let (mut w, _) = window_with_shared("<!DOCTYPE html>", opts, shared);
    js(
        &mut w,
        r#"
        self.got = [];
        const hear = e => got.push([e.type, e.isTrusted, e instanceof MessageEvent, e.target === navigator.serviceWorker, e.origin, e.source.state].join());
        navigator.serviceWorker.onmessage = hear;
        navigator.serviceWorker.onmessageerror = hear;
        "#,
    );
    // `rsm_sw::op::MESSAGE`: la version que lo manda y sus datos; unos que no se pueden leer dan
    // `messageerror`, que se entrega por el mismo camino que `message`.
    let version = Item::List(vec![Item::Num(1.0), Item::str("https://example.test/dir/w.js"), Item::Num(4.0)]);
    let mut message = Vec::new();
    frame(&Item::List(vec![Item::Num(364.0), version, Item::Bytes(vec![0xff, 0xff])]), &mut message);
    w.sw_message(0, &message);
    for _ in 0..20 {
        w.run_tasks(100);
    }
    check(&mut w, "eq(got.join(';'), 'messageerror,true,true,true,https://example.test,activated');");
}
