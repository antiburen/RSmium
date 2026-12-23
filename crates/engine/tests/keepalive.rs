//! Lo que tiene oyentes y aun puede dispararse sigue vivo aunque el script no guarde ninguna
//! referencia, y el recolector se fuerza entre registrar el oyente y el suceso.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::{CoordEvent, CoordOp, WsNotice};

fn page(body: &str) -> Test {
    let mut t = Test::scripted();
    t.load(&format!("<!DOCTYPE html>{body}"));
    t
}

/// Ejecuta `src` dentro de una funcion (nada queda referenciado) y fuerza el recolector.
fn dropped(t: &mut Test, src: &str) {
    t.js(&format!("(() => {{ {src} }})(); 0"));
    collect(t);
}

fn collect(t: &mut Test) {
    for _ in 0..3 {
        t.page.collect_garbage();
        t.tick(0);
    }
}

/// Unos cuantos fotogramas: paso de renderizado y sus tareas.
fn frames(t: &mut Test) {
    for _ in 0..3 {
        t.paint();
        t.tick(100).settle();
    }
}

fn theme(t: &mut Test, dark: bool) {
    t.page.set_dark(&mut t.host, dark);
    t.tick(1).js("0");
    t.settle();
}

const DARK: &str = "matchMedia('(prefers-color-scheme: dark)')";

#[test]
fn media_query_list_with_a_listener() {
    let mut t = page("");
    dropped(&mut t, &format!("{DARK}.addEventListener('change', e => console.log('mql ' + e.matches))"));
    theme(&mut t, true);
    assert_eq!(t.logs(), ["mql true"]);
}

#[test]
fn media_query_list_with_onchange() {
    let mut t = page("");
    dropped(&mut t, &format!("{DARK}.onchange = e => console.log('on ' + e.matches)"));
    theme(&mut t, true);
    assert_eq!(t.logs(), ["on true"]);
}

#[test]
fn media_query_list_with_add_listener() {
    let mut t = page("");
    dropped(&mut t, &format!("{DARK}.addListener(e => console.log('old ' + e.matches))"));
    theme(&mut t, true);
    assert_eq!(t.logs(), ["old true"]);
}

#[test]
fn resize_observer() {
    let mut t = page("<div id=d style='width:10px;height:10px'></div>");
    dropped(&mut t, "new ResizeObserver(es => console.log('ro ' + es[0].contentRect.width)).observe(d)");
    frames(&mut t);
    t.js("d.style.width = '50px'");
    collect(&mut t);
    frames(&mut t);
    assert_eq!(t.logs(), ["ro 10", "ro 50"]);
}

#[test]
fn intersection_observer() {
    let mut t = page("<div id=d style='width:10px;height:10px'></div>");
    dropped(&mut t, "new IntersectionObserver(es => console.log('io ' + es[0].isIntersecting)).observe(d)");
    frames(&mut t);
    t.js("d.style.marginTop = '9000px'");
    collect(&mut t);
    frames(&mut t);
    assert_eq!(t.logs(), ["io true", "io false"]);
}

#[test]
fn mutation_observer() {
    let mut t = page("<div id=d></div>");
    dropped(&mut t, "new MutationObserver(() => console.log('mo')).observe(d, { attributes: true })");
    t.js("d.title = 'x'");
    t.settle();
    assert_eq!(t.logs(), ["mo"]);
}

#[test]
fn performance_observer() {
    let mut t = page("");
    dropped(&mut t, "new PerformanceObserver(l => console.log('po ' + l.getEntries()[0].name)).observe({ type: 'mark' })");
    t.js("performance.mark('m')");
    t.settle().tick(100).settle();
    assert_eq!(t.logs(), ["po m"]);
}

#[test]
fn broadcast_channel() {
    let mut t = page("");
    dropped(&mut t, "new BroadcastChannel('c').onmessage = e => console.log('bc ' + e.data)");
    t.js("new BroadcastChannel('c').postMessage('hola')");
    collect(&mut t);
    let channel = t.host.coord.iter().find_map(|op| match op {
        CoordOp::Open { channel, .. } => Some(*channel),
        _ => None,
    });
    let data = t.host.coord.iter().find_map(|op| match op {
        CoordOp::Post { data, .. } => Some(data.clone()),
        _ => None,
    });
    let ev = CoordEvent::Message { channels: vec![channel.expect("abierto")], data: data.expect("enviado") };
    t.page.coord_event(&mut t.host, 0, ev);
    t.settle();
    assert_eq!(t.logs(), ["bc hola"]);
}

#[test]
fn xhr_in_flight() {
    let mut t = page("");
    let url = "https://example.test/dir/x.txt";
    t.host.stalled.push(url.into());
    dropped(&mut t, "const x = new XMLHttpRequest(); x.open('GET', 'x.txt'); x.onload = () => console.log('xhr ' + x.status); x.send()");
    t.serve();
    collect(&mut t);
    t.resource(url, "text/plain", "ok");
    t.unstall();
    t.settle();
    assert_eq!(t.logs(), ["xhr 200"]);
}

#[test]
fn xhr_in_flight_without_closure_over_itself() {
    let mut t = page("");
    let url = "https://example.test/dir/x.txt";
    t.host.stalled.push(url.into());
    dropped(&mut t, "const x = new XMLHttpRequest(); x.open('GET', 'x.txt'); x.addEventListener('load', e => console.log('load')); x.send()");
    t.serve();
    collect(&mut t);
    t.resource(url, "text/plain", "ok");
    t.unstall();
    t.settle();
    assert_eq!(t.logs(), ["load"]);
}

#[test]
fn event_source() {
    let mut t = page("");
    let url = "https://example.test/dir/sse";
    t.host.stalled.push(url.into());
    dropped(&mut t, "new EventSource('sse').onmessage = e => console.log('sse ' + e.data)");
    t.serve();
    collect(&mut t);
    t.resource(url, "text/event-stream", "data: uno\n\n");
    t.unstall();
    t.settle();
    assert_eq!(t.logs(), ["sse uno"]);
}

#[test]
fn web_socket() {
    let mut t = page("");
    dropped(&mut t, "new WebSocket('wss://example.test/ws').onmessage = e => console.log('ws ' + e.data)");
    let socket = match t.host.sockets.first() {
        Some(WsCall::Open { socket, .. }) => *socket,
        other => panic!("sin socket: {other:?}"),
    };
    t.page.ws_notice(&mut t.host, socket, WsNotice::Opened { protocol: String::new(), extensions: String::new() });
    collect(&mut t);
    t.page.ws_notice(&mut t.host, socket, WsNotice::Text("dos".into()));
    t.settle();
    assert_eq!(t.logs(), ["ws dos"]);
}

#[test]
fn abort_signal_timeout() {
    let mut t = page("");
    dropped(&mut t, "AbortSignal.timeout(50).addEventListener('abort', () => console.log('abort'))");
    t.tick(10);
    collect(&mut t);
    t.tick(100).settle();
    assert_eq!(t.logs(), ["abort"]);
}

#[test]
fn file_reader() {
    let mut t = page("");
    t.js(
        "(() => { const r = new FileReader(); r.addEventListener('load', e => console.log('fr ' + e.target.result)); r.readAsText(new Blob(['tres'])); })(); 0",
    );
    t.page.collect_garbage();
    t.page.collect_garbage();
    t.settle();
    assert_eq!(t.logs(), ["fr tres"]);
}

#[test]
fn message_port() {
    let mut t = page("");
    dropped(&mut t, "const c = new MessageChannel(); c.port1.onmessage = e => console.log('port ' + e.data); window.other = c.port2");
    t.js("other.postMessage('cuatro')");
    t.settle();
    assert_eq!(t.logs(), ["port cuatro"]);
}

#[test]
fn animation_finish() {
    let mut t = page("<div id=d></div>");
    dropped(&mut t, "d.animate([{ opacity: 0 }, { opacity: 1 }], 50).onfinish = () => console.log('fin')");
    t.tick(10);
    collect(&mut t);
    t.tick(100).settle();
    assert_eq!(t.logs(), ["fin"]);
}

#[test]
fn notification() {
    let mut t = page("");
    dropped(&mut t, "new Notification('n').onerror = () => console.log('error')");
    t.settle();
    assert_eq!(t.logs(), ["error"]);
}

/// Crea una lista, le pone oyentes con `listen`, la deja en una `WeakRef` y dice si sigue viva
/// tras `then` y dos recogidas.
fn alive_after(listen: &str, then: &str) -> bool {
    let mut t = page("");
    dropped(&mut t, &format!("const q = {DARK}; window.ref = new WeakRef(q); window.f = () => {{}}; window.stop = new AbortController(); {listen}"));
    assert_eq!(t.js("String(ref.deref() !== undefined)"), if listen.is_empty() { "false" } else { "true" });
    t.js(then);
    collect(&mut t);
    t.js("String(ref.deref() !== undefined)") == "true"
}

#[test]
fn media_query_lists_without_listeners_are_released() {
    assert!(!alive_after("", "0"));
}

#[test]
fn media_query_lists_are_released_when_their_listeners_go() {
    let add = "q.addEventListener('change', f);";
    assert!(!alive_after(add, "ref.deref().removeEventListener('change', f); 0"));
    assert!(!alive_after("q.addListener(f);", "ref.deref().removeListener(f); 0"));
    assert!(!alive_after("q.onchange = f;", "ref.deref().onchange = null; 0"));
    assert!(!alive_after("q.addEventListener('change', f, { signal: stop.signal });", "stop.abort(); 0"));
    // `document.open` borra los de la ventana y los nodos, no estos: sigue, como en Chrome.
    assert!(alive_after(add, "document.open(); document.write('<p>'); document.close(); 0"));
    // Uno que queda la mantiene, y un oyente de otro tipo no.
    assert!(alive_after("q.addEventListener('change', f); q.onchange = f;", "ref.deref().onchange = null; 0"));
    assert!(!alive_after("q.addEventListener('change', f); q.addEventListener('otro', f);", "ref.deref().removeEventListener('change', f); 0"));
}

#[test]
fn a_once_listener_releases_after_it_runs() {
    let mut t = page("");
    dropped(&mut t, &format!("const q = {DARK}; window.ref = new WeakRef(q); q.addEventListener('change', () => console.log('una'), {{ once: true }})"));
    theme(&mut t, true);
    collect(&mut t);
    assert_eq!(t.logs(), ["una"]);
    assert_eq!(t.js("String(ref.deref() !== undefined)"), "false");
}

/// Al irse el documento (aqui, el de un marco en blanco que se quita) no queda sujeta.
#[test]
fn media_query_lists_go_with_their_document() {
    // Sin `settle`: el marco que no llega a cargar le haria esperar en balde.
    let mut t = Test::scripted();
    t.load_pending("<!DOCTYPE html><iframe id=m></iframe>");
    dropped(&mut t, "const q = m.contentWindow.matchMedia('screen'); q.addEventListener('change', () => {}); window.ref = new WeakRef(q)");
    assert_eq!(t.js("String(ref.deref() !== undefined)"), "true");
    t.js("m.remove(); 0");
    collect(&mut t);
    assert_eq!(t.js("String(ref.deref() !== undefined)"), "false");
}
