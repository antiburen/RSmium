//! Repeticion en otra conexion de lo que una conexion HTTP/2 ya no va a servir, como Chrome: cada
//! caso cuenta cuantas veces recibio el servidor la peticion. La primera conexion habla HTTP/2 en
//! claro y se mete en el pool; las siguientes, HTTP/1.1. Todo en 127.0.0.1. Los plazos solo evitan
//! que las pruebas cuelguen.

use crate::connect::Stream;
use crate::h2::conn::H2Conn;
use crate::h2::conn::tests::{ServerReader, resp_headers};
use crate::h2::frame::{self, ErrorCode};
use crate::pool::PoolKey;
use crate::{Body, Client, Config, Method, NetError, Request};
use rsm_url::Url;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(60);

/// Lo que hace el servidor HTTP/2 tras recibir la peticion.
#[derive(Debug, Clone, Copy)]
enum Then {
    Close,
    /// Sin haber mandado sus SETTINGS: la conexion no llego a servir para nada.
    CloseSilent,
    Continue,
    Goaway(u32, ErrorCode),
    GoawayAndClose(u32),
    Reset(ErrorCode),
}

fn h2_side(mut s: TcpStream, then: Then, seen: &AtomicUsize) {
    let mut preface = [0u8; 24];
    if s.read_exact(&mut preface).is_err() {
        return;
    }
    let mut out = Vec::new();
    if !matches!(then, Then::CloseSilent) {
        frame::write_frame(&mut out, frame::SETTINGS, 0, 0, &[]);
        let _ = s.write_all(&out);
        out.clear();
    }
    let Some(id) = ServerReader::new().request(&mut s) else { return };
    seen.fetch_add(1, Ordering::SeqCst);
    let close = match then {
        Then::Close | Then::CloseSilent => true,
        Then::Continue => {
            frame::write_frame(&mut out, frame::HEADERS, frame::FLAG_END_HEADERS, id, &resp_headers("100", &[]));
            true
        }
        Then::Goaway(last, code) => {
            frame::write_goaway(&mut out, last, code);
            false
        }
        Then::GoawayAndClose(last) => {
            frame::write_goaway(&mut out, last, ErrorCode::NoError);
            true
        }
        Then::Reset(code) => {
            frame::write_rst(&mut out, id, code);
            false
        }
    };
    let _ = s.write_all(&out);
    if close {
        // FIN tras lo escrito; leyendo hasta que cierre el cliente, sin un RST que se lo quite.
        let _ = s.shutdown(Shutdown::Write);
    }
    let _ = s.set_read_timeout(Some(WAIT));
    let mut b = [0u8; 4096];
    while matches!(s.read(&mut b), Ok(n) if n > 0) {}
}

fn h1_side(mut s: TcpStream, seen: &AtomicUsize) {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if !matches!(s.read(&mut b), Ok(1)) {
            return;
        }
        buf.push(b[0]);
    }
    let mut body = [0u8; 3];
    if s.read_exact(&mut body).is_ok() {
        seen.fetch_add(1, Ordering::SeqCst);
        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
    }
}

/// Un POST por una conexion HTTP/2 del pool: el resultado y las veces que se recibio por HTTP/2 y
/// por HTTP/1.1.
fn post(then: Then) -> (Result<u16, NetError>, usize, usize) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let seen = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
    let counts = seen.clone();
    std::thread::spawn(move || {
        for (i, s) in l.incoming().enumerate() {
            let Ok(s) = s else { break };
            let counts = counts.clone();
            std::thread::spawn(move || if i == 0 { h2_side(s, then, &counts[0]) } else { h1_side(s, &counts[1]) });
        }
    });
    let c = Client::new(Config { response_timeout: WAIT, read_timeout: WAIT, ..Config::default() }).unwrap();
    c.allow_http("127.0.0.1");
    let conn = H2Conn::start(Stream::Plain(TcpStream::connect(addr).unwrap()), WAIT).unwrap();
    let key = PoolKey { https: false, host: "127.0.0.1".into(), port: addr.port(), partition: "http://127.0.0.1".into(), credentials: true };
    c.inner.pool.add_h2(&key, conn);
    let mut r = Request::navigate(Url::parse(&format!("http://{addr}/")).unwrap());
    r.method = Method::Post;
    r.body = Body::from("a=1");
    let status = c.fetch(r).collect().map(|x| x.0.status);
    (status, seen[0].load(Ordering::SeqCst), seen[1].load(Ordering::SeqCst))
}

#[test]
fn what_an_http2_connection_did_not_serve_is_asked_again() {
    for then in [
        // El servidor cierra: la conexion ya habia recibido algo de el (como `IsReused` de Chrome).
        Then::Close,
        // GOAWAY: por encima del ultimo que atiende no se proceso nada, con el codigo que sea
        // (Chrome solo repite con NO_ERROR).
        Then::Goaway(0, ErrorCode::NoError),
        Then::Goaway(0, ErrorCode::Protocol),
        // GOAWAY que atiende la peticion y cierra sin contestarla: Chrome la repite.
        Then::GoawayAndClose(1),
        Then::Reset(ErrorCode::RefusedStream),
    ] {
        let (status, h2, h1) = post(then);
        assert!(matches!(status, Ok(200)), "{then:?}: {status:?}");
        assert_eq!((h2, h1), (1, 1), "{then:?}");
    }
}

#[test]
fn what_may_have_been_served_is_not_asked_again() {
    for then in [Then::CloseSilent, Then::Continue, Then::Reset(ErrorCode::Cancel)] {
        let (status, h2, h1) = post(then);
        assert!(status.is_err(), "{then:?}: {status:?}");
        assert_eq!((h2, h1), (1, 0), "{then:?}");
    }
}
