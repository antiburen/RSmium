//! Pruebas del cliente WebSocket contra un servidor propio en loopback, incluidas tramas hostiles.

use super::*;
use crate::client::Config;
use std::net::{TcpListener, TcpStream};
use std::thread::JoinHandle;

struct Srv {
    port: u16,
    thread: Option<JoinHandle<()>>,
}

impl Srv {
    fn url(&self) -> Url {
        Url::parse(&format!("ws://127.0.0.1:{}/chat?x=1", self.port)).unwrap()
    }
    fn finish(mut self) {
        if let Some(t) = self.thread.take() {
            t.join().expect("el servidor de prueba fallo");
        }
    }
}

fn serve(f: impl FnOnce(TcpStream) + Send + 'static) -> Srv {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let thread = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        f(s);
    });
    Srv { port, thread: Some(thread) }
}

#[derive(Default, Clone)]
struct Hs {
    protocol: Option<&'static str>,
    extensions: Option<&'static str>,
    bad_accept: bool,
    status: Option<&'static str>,
    cookie: Option<&'static str>,
}

/// Lee la peticion y contesta. Devuelve la cabecera recibida.
fn handshake(s: &mut TcpStream, o: &Hs) -> String {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).unwrap();
        buf.push(b[0]);
    }
    let text = String::from_utf8(buf).unwrap();
    let key = text.lines().find_map(|l| l.strip_prefix("Sec-WebSocket-Key: ")).unwrap().trim().to_string();
    let digest = hash(HashAlg::Sha1, format!("{key}{GUID}").as_bytes()).unwrap();
    let accept = if o.bad_accept { "AAAAAAAAAAAAAAAAAAAAAAAAAAA=".to_string() } else { rsm_codec::base64::encode(&digest) };
    let mut r = format!(
        "HTTP/1.1 {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n",
        o.status.unwrap_or("101 Switching Protocols")
    );
    if let Some(p) = o.protocol {
        r.push_str(&format!("Sec-WebSocket-Protocol: {p}\r\n"));
    }
    if let Some(e) = o.extensions {
        r.push_str(&format!("Sec-WebSocket-Extensions: {e}\r\n"));
    }
    if let Some(c) = o.cookie {
        r.push_str(&format!("Set-Cookie: {c}\r\n"));
    }
    r.push_str("\r\n");
    s.write_all(r.as_bytes()).unwrap();
    text
}

fn frame(op: u8, fin: bool, payload: &[u8]) -> Vec<u8> {
    let mut v = vec![if fin { 0x80 } else { 0 } | op];
    if payload.len() <= 125 {
        v.push(payload.len() as u8);
    } else if payload.len() <= 0xFFFF {
        v.push(126);
        v.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        v.push(127);
        v.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    v.extend_from_slice(payload);
    v
}

/// Trama del cliente: (opcode, fin, carga) tras comprobar que viene enmascarada.
fn read_client(s: &mut TcpStream) -> (u8, bool, Vec<u8>) {
    let mut h = [0u8; 2];
    s.read_exact(&mut h).unwrap();
    assert!(h[1] & 0x80 != 0, "el cliente debe enmascarar");
    assert_eq!(h[0] & 0x70, 0, "sin bits reservados");
    let len = match h[1] & 0x7F {
        126 => {
            let mut l = [0u8; 2];
            s.read_exact(&mut l).unwrap();
            u16::from_be_bytes(l) as usize
        }
        127 => {
            let mut l = [0u8; 8];
            s.read_exact(&mut l).unwrap();
            u64::from_be_bytes(l) as usize
        }
        n => n as usize,
    };
    let mut mask = [0u8; 4];
    s.read_exact(&mut mask).unwrap();
    let mut p = vec![0u8; len];
    s.read_exact(&mut p).unwrap();
    for (i, b) in p.iter_mut().enumerate() {
        *b ^= mask[i & 3];
    }
    (h[0] & 0x0F, h[0] & 0x80 != 0, p)
}

fn client() -> Client {
    Client::new(Config { incognito: true, ..Config::default() }).unwrap()
}

/// Eventos hasta `Closed`, sin los `Sent`.
fn collect(ws: &mut WebSocket) -> Vec<WsEvent> {
    let mut out = Vec::new();
    let end = Instant::now() + Duration::from_secs(15);
    while Instant::now() < end {
        match ws.recv_timeout(Duration::from_millis(100)) {
            Ok(Some(WsEvent::Sent(_))) | Err(()) => {}
            Ok(Some(ev)) => {
                let done = matches!(ev, WsEvent::Closed { .. });
                out.push(ev);
                if done {
                    return out;
                }
            }
            Ok(None) => return out,
        }
    }
    panic!("la conexion no acabo: {out:?}");
}

fn closed(ev: &[WsEvent]) -> (u16, bool) {
    match ev.last() {
        Some(WsEvent::Closed { code, clean, .. }) => (*code, *clean),
        e => panic!("no acabo con Closed: {e:?}"),
    }
}

#[test]
fn echo_text_binary_and_clean_close() {
    let srv = serve(|mut s| {
        let h = handshake(&mut s, &Hs::default());
        assert!(h.starts_with("GET /chat?x=1 HTTP/1.1\r\n"));
        assert!(h.contains("Sec-WebSocket-Version: 13") && h.contains("Upgrade: websocket"));
        assert!(h.contains("Origin: http://pagina.test"));
        assert!(h.contains("Sec-WebSocket-Extensions: permessage-deflate"));
        loop {
            let (op, fin, p) = read_client(&mut s);
            match op {
                fr::OP_TEXT | fr::OP_BINARY | fr::OP_CONT => s.write_all(&frame(op, fin, &p)).unwrap(),
                fr::OP_CLOSE => {
                    s.write_all(&frame(fr::OP_CLOSE, true, &[3, 0xE9, b'a', b'd', b'i', 0xC3, 0xB3, b's'])).unwrap();
                    return;
                }
                _ => panic!("opcode {op}"),
            }
        }
    });
    let mut req = WsRequest::new(srv.url());
    req.initiator = Some(Url::parse("http://pagina.test/").unwrap().origin());
    req.initiator_address_space = AddressSpace::Local;
    let mut ws = client().websocket(req);
    ws.send_text("hola".into()).unwrap();
    ws.send_binary(vec![1, 2, 3]).unwrap();
    let big = vec![0x5Au8; 600_000];
    ws.send_binary(big.clone()).unwrap();
    let mut got = Vec::new();
    let mut sent = 0;
    let mut closed_sent = false;
    let end = Instant::now() + Duration::from_secs(15);
    while Instant::now() < end {
        match ws.recv_timeout(Duration::from_millis(100)) {
            Ok(Some(WsEvent::Sent(n))) => sent += n,
            Ok(Some(ev)) => {
                let done = matches!(ev, WsEvent::Closed { .. });
                got.push(ev);
                if done {
                    break;
                }
            }
            _ => {}
        }
        // Con los tres ecos recibidos, se cierra (lo que llega ya empezado el cierre no cuenta).
        if got.len() == 4 && !closed_sent {
            ws.close(Some(1000), "fin");
            closed_sent = true;
        }
    }
    let shown: Vec<String> = got.iter().map(|e| format!("{e:?}").chars().take(80).collect()).collect();
    assert!(matches!(&got[0], WsEvent::Open { protocol, extensions } if protocol.is_empty() && extensions.is_empty()), "{shown:?}");
    assert!(matches!(&got[1], WsEvent::Text(t) if t == "hola"), "{shown:?}");
    assert!(matches!(&got[2], WsEvent::Binary(b) if b == &[1, 2, 3]));
    assert!(matches!(&got[3], WsEvent::Binary(b) if *b == big));
    assert!(matches!(&got[4], WsEvent::Closed { code: 1001, reason, clean: true } if reason == "adiós"));
    assert_eq!(sent, 4 + 3 + 600_000);
    assert_eq!(ws.ctl.sh.out_bytes.load(Ordering::SeqCst), 0);
    srv.finish();
}

#[test]
fn subprotocol_negotiation() {
    let srv = serve(|mut s| {
        let h = handshake(&mut s, &Hs { protocol: Some("chat.v2"), ..Hs::default() });
        assert!(h.contains("Sec-WebSocket-Protocol: chat.v1, chat.v2"));
        let _ = read_client(&mut s);
    });
    let mut req = WsRequest::new(srv.url());
    req.protocols = vec!["chat.v1".into(), "chat.v2".into()];
    let mut ws = client().websocket(req);
    let ev = ws.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
    assert!(matches!(ev, WsEvent::Open { protocol, .. } if protocol == "chat.v2"));
    ws.close(Some(1000), "");
    srv.finish();
}

#[test]
fn handshake_rejections() {
    let cases: Vec<(&str, Hs, Vec<String>)> = vec![
        ("accept incorrecto", Hs { bad_accept: true, ..Hs::default() }, vec![]),
        ("no es 101", Hs { status: Some("200 OK"), ..Hs::default() }, vec![]),
        ("redireccion", Hs { status: Some("302 Found"), ..Hs::default() }, vec![]),
        ("subprotocolo no pedido", Hs { protocol: Some("otro"), ..Hs::default() }, vec!["chat".into()]),
        ("subprotocolo sin pedir", Hs { protocol: Some("chat"), ..Hs::default() }, vec![]),
        ("extension desconocida", Hs { extensions: Some("x-rara"), ..Hs::default() }, vec![]),
        ("ventana del cliente sin valor", Hs { extensions: Some("permessage-deflate; client_max_window_bits"), ..Hs::default() }, vec![]),
    ];
    for (name, hs, protos) in cases {
        let srv = serve(move |mut s| {
            handshake(&mut s, &hs);
            let mut b = [0u8; 16];
            let _ = s.read(&mut b);
        });
        let mut req = WsRequest::new(srv.url());
        req.protocols = protos;
        let mut ws = client().websocket(req);
        let ev = collect(&mut ws);
        assert!(matches!(ev[0], WsEvent::Error(_)), "{name}: {ev:?}");
        assert_eq!(closed(&ev), (1006, false), "{name}");
        srv.finish();
    }
}

#[test]
fn handshake_times_out() {
    let srv = serve(|mut s| {
        // No contesta nunca: se queda leyendo hasta que el cliente se rinde y cierra.
        let _ = s.set_read_timeout(Some(Duration::from_secs(60)));
        let mut b = [0u8; 4096];
        while matches!(s.read(&mut b), Ok(n) if n > 0) {}
    });
    let c = Client::new(Config { incognito: true, response_timeout: Duration::from_millis(300), ..Config::default() }).unwrap();
    let mut ws = c.websocket(WsRequest::new(srv.url()));
    let ev = collect(&mut ws);
    assert!(matches!(ev[0], WsEvent::Error(NetError::Timeout(TimeoutPhase::Response))), "{ev:?}");
    srv.finish();
}

#[test]
fn fragmented_messages_with_interleaved_ping() {
    let srv = serve(|mut s| {
        handshake(&mut s, &Hs::default());
        s.write_all(&frame(fr::OP_TEXT, false, "ho".as_bytes())).unwrap();
        s.write_all(&frame(fr::OP_PING, true, b"p1")).unwrap();
        s.write_all(&frame(fr::OP_CONT, false, "la ".as_bytes())).unwrap();
        s.write_all(&frame(fr::OP_CONT, true, "mundo".as_bytes())).unwrap();
        let (op, _, p) = read_client(&mut s);
        assert_eq!((op, p.as_slice()), (fr::OP_PONG, &b"p1"[..]));
        s.write_all(&frame(fr::OP_CLOSE, true, &[])).unwrap();
        let (op, _, p) = read_client(&mut s);
        assert_eq!(op, fr::OP_CLOSE);
        assert!(p.is_empty());
    });
    let mut ws = client().websocket(WsRequest::new(srv.url()));
    let ev = collect(&mut ws);
    assert!(matches!(&ev[1], WsEvent::Text(t) if t == "hola mundo"));
    assert_eq!(closed(&ev), (1005, true));
    srv.finish();
}

#[test]
fn hostile_servers_fail_the_connection() {
    type Attack = (&'static str, Vec<u8>, u16);
    let attacks: Vec<Attack> = vec![
        ("texto no UTF-8", frame(fr::OP_TEXT, true, &[0xFF, 0xFE]), 1007),
        ("trama enmascarada", vec![0x81, 0x81, 1, 2, 3, 4, 5], 1002),
        ("bits reservados", vec![0xA1, 0], 1002),
        ("opcode desconocido", vec![0x83, 0], 1002),
        ("continuacion suelta", frame(fr::OP_CONT, true, b"x"), 1002),
        ("control fragmentado", frame(fr::OP_PING, false, b"x"), 1002),
        ("cierre con codigo reservado", frame(fr::OP_CLOSE, true, &[0x03, 0xED]), 1002),
        (
            "longitud absurda",
            {
                let mut v = vec![0x82, 127];
                v.extend_from_slice(&(1u64 << 45).to_be_bytes());
                v
            },
            1009,
        ),
    ];
    for (name, bytes, code) in attacks {
        let srv = serve(move |mut s| {
            handshake(&mut s, &Hs::default());
            s.write_all(&bytes).unwrap();
            // El cliente cierra con el codigo que toca.
            let (op, _, p) = read_client(&mut s);
            assert_eq!(op, fr::OP_CLOSE, "{name}");
            assert_eq!(u16::from_be_bytes([p[0], p[1]]), code, "{name}");
        });
        let mut ws = client().websocket(WsRequest::new(srv.url()));
        let ev = collect(&mut ws);
        assert!(matches!(ev[1], WsEvent::Error(NetError::Protocol(_))), "{name}: {ev:?}");
        assert_eq!(closed(&ev), (1006, false), "{name}");
        srv.finish();
    }
}

#[test]
fn oversized_fragmented_message_is_refused() {
    let srv = serve(|mut s| {
        handshake(&mut s, &Hs::default());
        let chunk = vec![b'a'; 4096];
        s.write_all(&frame(fr::OP_TEXT, false, &chunk)).unwrap();
        for _ in 0..40 {
            if s.write_all(&frame(fr::OP_CONT, false, &chunk)).is_err() {
                break;
            }
        }
        let _ = s.read(&mut [0u8; 64]);
    });
    let mut req = WsRequest::new(srv.url());
    req.max_message = 64 * 1024;
    let mut ws = client().websocket(req);
    let ev = collect(&mut ws);
    assert_eq!(closed(&ev), (1006, false), "{ev:?}");
    srv.finish();
}

#[test]
fn permessage_deflate_with_server_context_takeover() {
    // Lo que contestan muchos servidores a la oferta de Chrome: contexto compartido. El segundo
    // mensaje solo se entiende con el primero.
    const MSGS: [&[u8]; 3] = [
        b"\xca\xc8\xcf\x49\x54\xc8\x2d\xcd\x4b\xc9\xd7\x51\xc8\x40\x67\x87\xa7\x26\x05\xe7\x27\x67\xa7\x96\x00\x00",
        b"\xca\x20\x4a\x15\x00",
        b"\x42\xe5\x01\x00",
    ];
    let srv = serve(move |mut s| {
        handshake(&mut s, &Hs { extensions: Some("permessage-deflate; client_max_window_bits=15"), ..Hs::default() });
        for m in MSGS {
            let mut f = frame(fr::OP_TEXT, true, m);
            f[0] |= 0x40;
            s.write_all(&f).unwrap();
        }
        let _ = s.read(&mut [0u8; 64]);
    });
    let mut ws = client().websocket(WsRequest::new(srv.url()));
    let ev = collect(&mut ws);
    assert!(matches!(&ev[0], WsEvent::Open { extensions, .. } if extensions == "permessage-deflate; client_max_window_bits=15"), "{ev:?}");
    let texts: Vec<&str> = ev.iter().filter_map(|e| if let WsEvent::Text(t) = e { Some(t.as_str()) } else { None }).collect();
    let first = "hola mundo, hola mundo, hola WebSocket";
    assert_eq!(texts, [first, first, "hola WebSocket"], "{ev:?}");
    srv.finish();
}

#[test]
fn permessage_deflate_and_decompression_bomb() {
    fn stored(data: &[u8]) -> Vec<u8> {
        let mut v = vec![0u8];
        v.extend_from_slice(&(data.len() as u16).to_le_bytes());
        v.extend_from_slice(&(!(data.len() as u16)).to_le_bytes());
        v.extend_from_slice(data);
        v
    }
    let bomb = rsm_codec::deflate::compress(&vec![0u8; 8 << 20]);
    let srv = serve(move |mut s| {
        let h = handshake(&mut s, &Hs { extensions: Some("permessage-deflate; server_no_context_takeover"), ..Hs::default() });
        // La oferta de Chrome, tal cual.
        assert!(h.contains("\r\nSec-WebSocket-Extensions: permessage-deflate; client_max_window_bits\r\n"), "{h}");
        let mut f = frame(fr::OP_TEXT, true, &stored(b"comprimido"));
        f[0] |= 0x40;
        s.write_all(&f).unwrap();
        let mut f = frame(fr::OP_BINARY, true, &bomb);
        f[0] |= 0x40;
        s.write_all(&f).unwrap();
        let _ = s.read(&mut [0u8; 64]);
    });
    let mut req = WsRequest::new(srv.url());
    req.max_message = 1 << 20;
    let mut ws = client().websocket(req);
    let ev = collect(&mut ws);
    assert!(matches!(&ev[0], WsEvent::Open { extensions, .. } if extensions.starts_with("permessage-deflate")), "{ev:?}");
    assert!(matches!(&ev[1], WsEvent::Text(t) if t == "comprimido"), "{ev:?}");
    assert!(matches!(ev[2], WsEvent::Error(_)), "{ev:?}");
    assert_eq!(closed(&ev), (1006, false));
    srv.finish();
}

#[test]
fn client_close_without_answer_times_out_as_abnormal() {
    let srv = serve(|mut s| {
        handshake(&mut s, &Hs::default());
        let (op, _, _) = read_client(&mut s);
        assert_eq!(op, fr::OP_CLOSE);
        // Calla y cierra el socket.
    });
    let mut ws = client().websocket(WsRequest::new(srv.url()));
    ws.close(Some(1000), "");
    let ev = collect(&mut ws);
    assert_eq!(closed(&ev), (1006, false));
    srv.finish();
}

#[test]
fn server_drop_is_abnormal() {
    let srv = serve(|mut s| {
        handshake(&mut s, &Hs::default());
    });
    let mut ws = client().websocket(WsRequest::new(srv.url()));
    let ev = collect(&mut ws);
    assert!(matches!(ev[1], WsEvent::Error(NetError::ConnectionClosed)), "{ev:?}");
    assert_eq!(closed(&ev), (1006, false));
    srv.finish();
}

#[test]
fn large_messages_arrive_whole() {
    let srv = serve(|mut s| {
        handshake(&mut s, &Hs::default());
        // Uno en una sola trama y otro en trozos, los dos de mas de 16 MiB.
        s.write_all(&frame(fr::OP_BINARY, true, &vec![1; 17 << 20])).unwrap();
        s.write_all(&frame(fr::OP_BINARY, false, &vec![2; 10 << 20])).unwrap();
        s.write_all(&frame(fr::OP_CONT, true, &vec![3; 10 << 20])).unwrap();
        s.write_all(&frame(fr::OP_CLOSE, true, &fr::close_payload(Some(1000), ""))).unwrap();
        let _ = s.read(&mut [0u8; 64]);
    });
    let mut ws = client().websocket(WsRequest::new(srv.url()));
    let ev = collect(&mut ws);
    assert!(matches!(&ev[1], WsEvent::Binary(b) if b.len() == 17 << 20 && b.iter().all(|&x| x == 1)));
    assert!(matches!(&ev[2], WsEvent::Binary(b) if b.len() == 20 << 20 && b[0] == 2 && b[(20 << 20) - 1] == 3));
    assert_eq!(closed(&ev), (1000, true));
    srv.finish();
}

#[test]
fn partial_messages_share_a_total_budget() {
    let srv = serve(|mut s| {
        handshake(&mut s, &Hs::default());
        // Un mensaje que no acaba: el cliente debe cortar antes de guardarlo todo.
        let _ = s.write_all(&frame(fr::OP_BINARY, false, &vec![1; 3 << 20]));
        for _ in 0..8 {
            if s.write_all(&frame(fr::OP_CONT, false, &vec![1; 1 << 20])).is_err() {
                break;
            }
        }
        let _ = s.read(&mut [0u8; 64]);
    });
    let c = Client::new(Config { incognito: true, max_ws_held: 4 << 20, ..Config::default() }).unwrap();
    let mut ws = c.websocket(WsRequest::new(srv.url()));
    let ev = collect(&mut ws);
    assert!(matches!(ev[1], WsEvent::Error(NetError::Protocol(_))), "{:?}", &ev[1..]);
    assert_eq!(closed(&ev), (1006, false));
    assert_eq!(c.inner.ws_held.load(Ordering::Acquire), 0, "lo que guardaba se devuelve");
    drop(ws);
    srv.finish();
}

#[test]
fn queue_is_bounded_and_messages_checked() {
    let srv = serve(|mut s| {
        // No contesta al apreton de manos: las ordenes se encolan igualmente.
        let _ = s.read(&mut [0u8; 1024]);
    });
    let ws = client().websocket(WsRequest::new(srv.url()));
    assert_eq!(ws.send_binary(vec![0; MAX_QUEUED_OUT + 1]), Err(SendError::TooBig));
    // Sin leer nada del lado del servidor, la cola de salida se llena antes de pasar el tope.
    let mut full = false;
    for _ in 0..8 {
        if ws.send_binary(vec![0; MAX_QUEUED_OUT]) == Err(SendError::Full) {
            full = true;
            break;
        }
    }
    assert!(full);
    drop(ws);
    // El cliente pudo cancelar antes de conectar: no se espera al servidor.
    std::mem::forget(srv);
}

#[test]
fn network_policy_is_enforced() {
    let c = client();
    let secure = Url::parse("https://pagina.test/").unwrap().origin();
    let expect = |url: &str, init: Option<Origin>, err: bool| {
        let mut req = WsRequest::new(Url::parse(url).unwrap());
        req.initiator = init;
        let mut ws = c.websocket(req);
        let ev = collect(&mut ws);
        if err {
            assert!(matches!(ev[0], WsEvent::Error(NetError::Blocked(_))), "{url}: {ev:?}");
        }
    };
    // Contenido mixto, puerto vetado, ws a un host publico sin autorizacion, credenciales en la URL.
    expect("ws://publico.example/", Some(secure.clone()), true);
    expect("ws://publico.example/", None, true);
    expect("wss://publico.example:6667/", None, true);
    expect("wss://u:p@publico.example/", None, true);
    // Local desde un documento publico: bloqueado salvo autorizacion.
    let mut req = WsRequest::new(Url::parse("ws://127.0.0.1:8/").unwrap());
    req.initiator = Some(secure);
    req.initiator_address_space = AddressSpace::Public;
    let mut ws = c.websocket(req);
    let ev = collect(&mut ws);
    assert!(matches!(ev[0], WsEvent::Error(NetError::Blocked(BlockReason::LocalNetwork))), "{ev:?}");
}

fn rsm_net_cookie_ctx<'a>(url: &'a Url, top: &'a Site) -> crate::cookies::CookieContext<'a> {
    crate::cookies::CookieContext { url, top_level_site: top, same_site: crate::cookies::SameSiteContext::SameSite, http_api: false, storage_access: false }
}

#[test]
fn cookies_are_sent_and_stored() {
    let c = client();
    let page = Url::parse("http://127.0.0.1/").unwrap();
    let top = Site::from_url(&page);
    let ctx = rsm_net_cookie_ctx(&page, &top);
    c.cookies().set_from_script(&ctx, "sid=abc; path=/");
    let srv = serve(|mut s| {
        let h = handshake(&mut s, &Hs { cookie: Some("nuevo=1; path=/"), ..Hs::default() });
        assert!(h.contains("Cookie: sid=abc"), "{h}");
        let _ = read_client(&mut s);
    });
    let mut ws = c.websocket(WsRequest::new(srv.url()));
    let ev = ws.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
    assert!(matches!(ev, WsEvent::Open { .. }));
    assert!(c.cookies().all().iter().any(|k| k.name == "nuevo"));
    ws.close(Some(1000), "");
    srv.finish();
}
