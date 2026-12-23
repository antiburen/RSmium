//! El TLS 1.3 propio a traves de `rsm-net` (`Config::own_tls13`) contra el servidor de prueba de
//! `rsm-tls`, solo en 127.0.0.1: peticiones, errores de certificado tipados, servidores hostiles y la
//! vuelta a Schannel solo cuando el servidor no habla TLS 1.3.
#![forbid(unsafe_code)]

use rsm_net::*;
use rsm_sys::crypto::keys::{self as sys, Curve};
use rsm_tls::server::{self, Ca, CaVerifier, Faults, Setup};
use rsm_url::Url;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

const REPLY: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";

/// Una CA de prueba para todo el binario (el verificador de pruebas es global).
fn ca() -> &'static Ca {
    static CA: OnceLock<Ca> = OnceLock::new();
    CA.get_or_init(|| {
        let ca = Ca::new();
        test_tls_verifier(Some(Arc::new(CaVerifier(ca.public()))));
        ca
    })
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

fn setup_for(names: &[&str], from: i64, to: i64, faults: Faults) -> Setup {
    let key = sys::ec_generate(Curve::P256).unwrap();
    let chain = vec![ca().issue(&key, names, from, to)];
    Setup { chain, key, suite: rsm_tls::CipherSuite::AES_128_GCM_SHA256, alpn: vec![b"http/1.1".to_vec()], faults, http_reply: Some(REPLY.to_vec()) }
}

fn setup(faults: Faults) -> Setup {
    setup_for(&["127.0.0.1"], now() - 86_400, now() + 30 * 86_400, faults)
}

/// Marca que envia la prueba al terminar para cerrar el servidor (no es el primer byte de TLS).
const STOP: u8 = 0xFF;

/// Servidor en 127.0.0.1: la primera conexion la atiende el servidor TLS de prueba; las siguientes
/// solo se anotan (su primer byte) y se cierran, hasta la conexion de [`STOP`] de la prueba. Como la
/// vuelta a Schannel ocurre antes de que termine la peticion, su conexion llega antes que la marca:
/// no hay plazos.
struct Seen {
    addr: SocketAddr,
    thread: JoinHandle<(server::Outcome, Vec<u8>)>,
}

impl Seen {
    /// Cierra el servidor y devuelve el resultado TLS y el primer byte de cada conexion posterior.
    fn finish(self) -> (server::Outcome, Vec<u8>) {
        let mut s = std::net::TcpStream::connect(self.addr).unwrap();
        s.write_all(&[STOP]).unwrap();
        self.thread.join().unwrap()
    }
}

fn spawn(setup: Setup) -> (SocketAddr, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let thread = std::thread::spawn(move || {
        let r = match l.accept() {
            Ok((s, _)) => server::serve(s, &setup),
            Err(e) => Err(e.to_string()),
        };
        let mut later = Vec::new();
        loop {
            let Ok((mut s, _)) = l.accept() else { break };
            s.set_read_timeout(Some(server::SAFETY_TIMEOUT)).unwrap();
            let mut b = [0u8; 1];
            let n = s.read(&mut b).unwrap_or(0);
            if n == 1 && b[0] == STOP {
                break;
            }
            later.push(if n == 1 { b[0] } else { 0 });
        }
        (r, later)
    });
    (addr, Seen { addr, thread })
}

fn client() -> Client {
    Client::new(Config { own_tls13: true, response_timeout: Duration::from_secs(10), read_timeout: Duration::from_secs(10), ..Config::default() }).unwrap()
}

fn get(addr: SocketAddr) -> Result<(ResponseHead, Vec<u8>, Headers), NetError> {
    client().fetch(Request::navigate(Url::parse(&format!("https://127.0.0.1:{}/", addr.port())).unwrap())).collect()
}

#[test]
fn peticion_por_el_tls_propio() {
    let (addr, seen) = spawn(setup(Faults::default()));
    let (head, body, _) = get(addr).unwrap();
    assert_eq!(head.status, 200);
    assert_eq!(body, b"ok");
    let tls = head.security.tls.as_ref().unwrap();
    assert_eq!(tls.version, TlsVersion::Tls13);
    assert_eq!(tls.cipher_suite, "TLS_AES_128_GCM_SHA256");
    assert_eq!(tls.alpn.as_deref(), Some(&b"http/1.1"[..]));
    let (r, later) = seen.finish();
    let got = r.unwrap();
    assert!(got.starts_with(b"GET / HTTP/1.1\r\n"), "{}", String::from_utf8_lossy(&got));
    assert!(later.is_empty());
}

#[test]
fn certificados_con_error_tipado() {
    let cases = [
        (setup_for(&["127.0.0.2"], now() - 86_400, now() + 86_400, Faults::default()), CertErrorKind::NameMismatch),
        (setup_for(&["127.0.0.1"], now() - 10 * 86_400, now() - 86_400, Faults::default()), CertErrorKind::Expired),
    ];
    for (st, want) in cases {
        let (addr, seen) = spawn(st);
        match get(addr) {
            Err(NetError::Certificate { kind, .. }) => assert_eq!(kind, want),
            other => panic!("{want:?}: {other:?}"),
        }
        assert!(seen.finish().1.is_empty(), "{want:?}: no se vuelve a Schannel");
    }
}

#[test]
fn servidor_hostil_sin_vuelta_a_schannel() {
    for faults in [
        Faults { bad_finished: true, ..Faults::default() },
        Faults { bad_signature: true, ..Faults::default() },
        Faults { unoffered_extension: true, ..Faults::default() },
        Faults { tls12: Some(true), ..Faults::default() },
        Faults { alert_instead_of_hello: Some(40), ..Faults::default() },
        Faults { hello_suite: Some(0xc02f), ..Faults::default() },
        Faults { oversize_record: true, ..Faults::default() },
    ] {
        let (addr, seen) = spawn(setup(faults));
        let r = get(addr);
        assert!(r.is_err(), "{r:?}");
        assert!(seen.finish().1.is_empty(), "{r:?}: no se vuelve a Schannel");
    }
}

#[test]
fn vuelta_a_schannel_solo_con_tls12() {
    for faults in [Faults { tls12: Some(false), ..Faults::default() }, Faults { alert_instead_of_hello: Some(70), ..Faults::default() }] {
        let (addr, seen) = spawn(setup(faults));
        // Schannel contra este servidor no llega a nada: lo que importa es que se intento.
        let _ = get(addr);
        assert_eq!(seen.finish().1, vec![0x16], "una conexion nueva con un ClientHello");
    }
}

#[test]
fn apagado_por_defecto() {
    assert!(!Config::default().own_tls13);
}

/// Cada conexion, en su hilo: las `h2` primeras negocian HTTP/2 y se despiden sin atender nada (GOAWAY
/// con ultimo flujo 0); las siguientes contestan por HTTP/1.1. Devuelve cuantas conexiones hubo hasta la
/// de [`STOP`].
fn spawn_goaway(h2: usize) -> (SocketAddr, JoinHandle<usize>) {
    ca();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let thread = std::thread::spawn(move || {
        let mut conns = 0;
        loop {
            let Ok((s, _)) = l.accept() else { break };
            s.set_read_timeout(Some(server::SAFETY_TIMEOUT)).unwrap();
            let mut b = [0u8; 1];
            if s.peek(&mut b).unwrap_or(0) == 1 && b[0] == STOP {
                break;
            }
            let mut setup = setup(Faults::default());
            if conns < h2 {
                setup.alpn = vec![b"h2".to_vec()];
                // SETTINGS vacio y GOAWAY(0, sin error).
                setup.http_reply = Some([&[0, 0, 0, 4, 0, 0, 0, 0, 0][..], &[0, 0, 8, 7, 0, 0, 0, 0, 0], &[0; 8]].concat());
            }
            conns += 1;
            std::thread::spawn(move || server::serve(s, &setup));
        }
        conns
    });
    (addr, thread)
}

/// POST a `addr` y el numero de conexiones que costo. Los plazos solo evitan que la prueba cuelgue.
fn post_counting(addr: SocketAddr, thread: JoinHandle<usize>) -> (Result<u16, NetError>, usize) {
    let c =
        Client::new(Config { own_tls13: true, response_timeout: Duration::from_secs(60), read_timeout: Duration::from_secs(60), ..Config::default() }).unwrap();
    let mut req = Request::navigate(Url::parse(&format!("https://127.0.0.1:{}/", addr.port())).unwrap());
    req.method = Method::Post;
    req.body = Body::from(b"x=1".to_vec());
    let r = c.fetch(req).collect().map(|(head, _, _)| head.status);
    std::net::TcpStream::connect(addr).unwrap().write_all(&[STOP]).unwrap();
    (r, thread.join().unwrap())
}

#[test]
fn un_post_rechazado_dos_veces_se_sirve_al_tercer_intento() {
    let (addr, thread) = spawn_goaway(2);
    let (r, conns) = post_counting(addr, thread);
    assert!(matches!(r, Ok(200)), "{r:?}");
    assert_eq!(conns, 3);
}

#[test]
fn tras_dos_repeticiones_no_se_intenta_mas() {
    let (addr, thread) = spawn_goaway(usize::MAX);
    let (r, conns) = post_counting(addr, thread);
    // El error depende de si el GOAWAY llego antes o despues de mandar la peticion.
    assert!(r.is_err(), "{r:?}");
    assert_eq!(conns, 3);
}
