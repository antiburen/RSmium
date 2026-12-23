//! El cliente contra el servidor de prueba en 127.0.0.1: interoperabilidad con cada suite y grupo,
//! y defensa frente a un servidor que se porta mal.

use std::io::{self, Read, Write};
use std::sync::Arc;

use crate::client::{Client, ClientConfig};
use crate::error::{Alert, CertError, Error};
use crate::server::{Ca, CaVerifier, Faults, Setup, connect, spawn};
use crate::{CipherSuite, NamedGroup, TlsStream};
use rsm_sys::crypto::keys::{self as sys, Curve};

/// Hora fija de las pruebas (2026-06-01) y validez del certificado alrededor.
const NOW: i64 = 1_780_272_000;

struct Env {
    ca: Ca,
}

fn env() -> Env {
    Env { ca: Ca::new() }
}

impl Env {
    fn setup(&self, faults: Faults) -> Setup {
        let key = sys::ec_generate(Curve::P256).unwrap();
        let cert = self.ca.issue(&key, &["prueba.test"], NOW - 86_400, NOW + 30 * 86_400);
        Setup { chain: vec![cert], key, suite: CipherSuite::AES_128_GCM_SHA256, alpn: vec![b"h2".to_vec(), b"http/1.1".to_vec()], faults, http_reply: None }
    }

    fn config(&self) -> ClientConfig {
        let mut c = ClientConfig::new(Arc::new(CaVerifier(self.ca.public())));
        c.alpn = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        c.now = Some(NOW);
        c
    }
}

/// Handshake, eco de un mensaje y cierre; devuelve la informacion de la conexion.
fn round_trip(cfg: ClientConfig, setup: Setup, msg: &[u8]) -> crate::ConnectionInfo {
    let (addr, h) = spawn(setup);
    let mut s = TlsStream::connect(connect(addr), Arc::new(cfg), "prueba.test").unwrap();
    let info = s.info().unwrap().clone();
    s.write_all(msg).unwrap();
    // El servidor devuelve cada registro con `eco:` delante.
    let mut want = Vec::new();
    for c in msg.chunks(crate::MAX_PLAINTEXT) {
        want.extend_from_slice(b"eco:");
        want.extend_from_slice(c);
    }
    let mut got = vec![0u8; want.len()];
    s.read_exact(&mut got).unwrap();
    assert_eq!(got, want);
    s.shutdown().unwrap();
    let mut rest = Vec::new();
    s.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty());
    assert_eq!(h.join().unwrap().unwrap(), msg);
    info
}

/// Handshake que tiene que fallar; devuelve el error del cliente.
fn failing(cfg: ClientConfig, setup: Setup) -> Error {
    let (addr, h) = spawn(setup);
    let r = TlsStream::connect(connect(addr), Arc::new(cfg), "prueba.test");
    let _ = h.join();
    match r {
        Ok(_) => panic!("el handshake no fallo"),
        Err(e) => e,
    }
}

#[test]
fn local_cada_suite() {
    let e = env();
    for suite in [CipherSuite::AES_128_GCM_SHA256, CipherSuite::AES_256_GCM_SHA384, CipherSuite::CHACHA20_POLY1305_SHA256] {
        let mut st = e.setup(Faults::default());
        st.suite = suite;
        let info = round_trip(e.config(), st, b"hola");
        assert_eq!(info.cipher_suite, suite);
        assert_eq!(info.alpn.as_deref(), Some(&b"h2"[..]));
        assert_eq!(info.signature_scheme, 0x0403);
        assert_eq!(info.peer_chain.len(), 1);
    }
}

#[test]
fn local_retry_a_p256_y_sin_compat() {
    let e = env();
    let info = round_trip(e.config(), e.setup(Faults { retry_group: Some(0x17), ..Faults::default() }), b"x");
    assert_eq!(info.group, NamedGroup::SECP256R1);
    let mut cfg = e.config();
    cfg.compat_mode = false;
    round_trip(cfg, e.setup(Faults::default()), b"y");
}

/// Cada Windows pone primero la clave que quiere: el servidor pide otra si no entiende ninguna.
#[test]
fn local_clave_de_un_grupo_que_el_servidor_no_entiende() {
    let e = env();
    let mut cfg = e.config();
    cfg.groups = vec![NamedGroup::SECP384R1, NamedGroup::X25519, NamedGroup::SECP256R1];
    let info = round_trip(cfg, e.setup(Faults::default()), b"z");
    assert_eq!(info.group, NamedGroup::SECP256R1);
}

#[test]
fn local_mensaje_grande_y_byte_a_byte() {
    let e = env();
    let big: Vec<u8> = (0..70_000u32).map(|i| i as u8).collect();
    round_trip(e.config(), e.setup(Faults { byte_by_byte: true, ..Faults::default() }), &big);
}

#[test]
fn local_peticion_de_certificado() {
    let e = env();
    round_trip(e.config(), e.setup(Faults { request_cert: true, ..Faults::default() }), b"sin certificado");
}

#[test]
fn local_tickets_y_key_update() {
    let e = env();
    round_trip(e.config(), e.setup(Faults { tickets: 3, key_updates: 2, ..Faults::default() }), b"tras renovar");
}

#[test]
fn local_demasiados_mensajes_sin_datos() {
    let e = env();
    let (addr, h) = spawn(e.setup(Faults { tickets: crate::MAX_NOISE + 1, ..Faults::default() }));
    let mut s = TlsStream::connect(connect(addr), Arc::new(e.config()), "prueba.test").unwrap();
    let mut b = [0u8; 8];
    let err = s.read(&mut b).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
    drop(s);
    let _ = h.join();
}

#[test]
fn local_registro_demasiado_largo_y_ccs_tardio() {
    let e = env();
    for faults in [Faults { oversize_record: true, ..Faults::default() }, Faults { late_ccs: true, ..Faults::default() }] {
        let (addr, h) = spawn(e.setup(faults));
        let mut s = TlsStream::connect(connect(addr), Arc::new(e.config()), "prueba.test").unwrap();
        let mut b = [0u8; 8];
        assert!(s.read(&mut b).is_err());
        drop(s);
        let _ = h.join();
    }
}

/// Comprueba el error esperado de un caso.
type Expect = fn(&Error) -> bool;

#[test]
fn local_servidor_hostil_en_el_handshake() {
    let e = env();
    let cases: Vec<(Faults, Expect)> = vec![
        (Faults { bad_signature: true, ..Faults::default() }, |e| e.alert_to_send() == Some(Alert::DECRYPT_ERROR)),
        (Faults { bad_finished: true, ..Faults::default() }, |e| e.alert_to_send() == Some(Alert::DECRYPT_ERROR)),
        (Faults { unoffered_extension: true, ..Faults::default() }, |e| e.alert_to_send() == Some(Alert::UNSUPPORTED_EXTENSION)),
        (Faults { alpn_override: Some(b"spdy/3".to_vec()), ..Faults::default() }, |e| e.alert_to_send() == Some(Alert::ILLEGAL_PARAMETER)),
        (Faults { retry_group: Some(0x17), second_retry: true, ..Faults::default() }, |e| e.alert_to_send() == Some(Alert::UNEXPECTED_MESSAGE)),
        // Pedir en el HelloRetryRequest el grupo que ya se envio.
        (Faults { retry_group: Some(0x1d), ..Faults::default() }, |e| e.alert_to_send() == Some(Alert::ILLEGAL_PARAMETER)),
        // Una suite de TLS 1.2 (ofrecida solo para que contesten los servidores de TLS 1.2) en un ServerHello de 1.3.
        (Faults { hello_suite: Some(0xc02f), ..Faults::default() }, |e| e.alert_to_send() == Some(Alert::ILLEGAL_PARAMETER)),
        (Faults { tls12: Some(false), ..Faults::default() }, |e| matches!(e, Error::Tls12Only)),
        (Faults { tls12: Some(true), ..Faults::default() }, |e| matches!(e, Error::Downgrade)),
        (Faults { close_after_hello: true, ..Faults::default() }, |e| matches!(e, Error::UnexpectedEof)),
        // Vuelta a Schannel solo con la alerta sin cifrar al primer ClientHello o un ServerHello de
        // TLS 1.2 sin HelloRetryRequest; en cualquier otro momento es un error definitivo.
        (Faults { alert_instead_of_hello: Some(70), ..Faults::default() }, |e| matches!(e, Error::VersionRefused)),
        (Faults { alert_instead_of_hello: Some(0), ..Faults::default() }, |e| matches!(e, Error::UnexpectedEof)),
        (Faults { retry_group: Some(0x17), alert_after_retry: Some(70), ..Faults::default() }, |e| matches!(e, Error::PeerAlert(Alert::PROTOCOL_VERSION))),
        (Faults { retry_group: Some(0x17), tls12_after_retry: true, ..Faults::default() }, |e| e.alert_to_send() == Some(Alert::ILLEGAL_PARAMETER)),
        (Faults { alert_after_certificate: Some(70), ..Faults::default() }, |e| matches!(e, Error::PeerAlert(Alert::PROTOCOL_VERSION))),
        (Faults { bad_session_id: true, ..Faults::default() }, |e| e.alert_to_send() == Some(Alert::ILLEGAL_PARAMETER)),
        (Faults { double_ccs: true, ..Faults::default() }, |e| e.alert_to_send() == Some(Alert::UNEXPECTED_MESSAGE)),
        (Faults { trailing_after_hello: true, ..Faults::default() }, |e| e.alert_to_send() == Some(Alert::UNEXPECTED_MESSAGE)),
        (Faults { trailing_after_finished: true, ..Faults::default() }, |e| e.alert_to_send() == Some(Alert::UNEXPECTED_MESSAGE)),
        (Faults { empty_handshake_record: true, ..Faults::default() }, |e| e.alert_to_send() == Some(Alert::UNEXPECTED_MESSAGE)),
        // record_size_limit no se ofrece: aunque el cliente la sepa leer, no se admite.
        (Faults { ee_extra: Some((28, vec![0x40, 0])), ..Faults::default() }, |e| e.alert_to_send() == Some(Alert::UNSUPPORTED_EXTENSION)),
        // La suite del ServerHello tiene que ser la del HelloRetryRequest.
        (Faults { retry_group: Some(0x17), hello_suite: Some(0x1302), ..Faults::default() }, |e| e.alert_to_send() == Some(Alert::ILLEGAL_PARAMETER)),
        // Dos mensajes de 128 KiB pasan de los 256 KiB del handshake (antes de leer el segundo).
        (Faults { certificate_len: Some(crate::MAX_MESSAGE), certificate_verify_len: Some(crate::MAX_MESSAGE), ..Faults::default() }, |e| {
            e.alert_to_send() == Some(Alert::ILLEGAL_PARAMETER)
        }),
    ];
    for (i, (f, ok)) in cases.into_iter().enumerate() {
        let err = failing(e.config(), e.setup(f));
        assert!(ok(&err), "caso {i}: {err:?}");
    }
}

#[test]
fn local_certificados_rechazados() {
    let e = env();
    // Otro nombre.
    let mut st = e.setup(Faults::default());
    let key = sys::ec_generate(Curve::P256).unwrap();
    st.chain = vec![e.ca.issue(&key, &["otro.test"], NOW - 86_400, NOW + 86_400)];
    st.key = key;
    assert!(matches!(failing(e.config(), st), Error::Certificate(CertError::NameMismatch)));
    // Caducado.
    let mut st = e.setup(Faults::default());
    let key = sys::ec_generate(Curve::P256).unwrap();
    st.chain = vec![e.ca.issue(&key, &["prueba.test"], NOW - 10 * 86_400, NOW - 86_400)];
    st.key = key;
    assert!(matches!(failing(e.config(), st), Error::Certificate(CertError::Expired)));
    // Otra CA.
    let other = Ca::new();
    let mut st = e.setup(Faults::default());
    let key = sys::ec_generate(Curve::P256).unwrap();
    st.chain = vec![other.issue(&key, &["prueba.test"], NOW - 86_400, NOW + 86_400)];
    st.key = key;
    let err = failing(e.config(), st);
    assert!(matches!(err, Error::Certificate(CertError::UntrustedRoot)));
    assert_eq!(err.alert_to_send(), Some(Alert::UNKNOWN_CA));
}

/// Transporte en memoria que devuelve `TimedOut` cada pocos bytes: la lectura se reanuda sin perder
/// nada, como en el bucle de HTTP/2.
struct Choppy {
    inner: std::net::TcpStream,
    tick: u32,
}

impl Read for Choppy {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.tick += 1;
        if self.tick.is_multiple_of(2) {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "plazo"));
        }
        let n = buf.len().min(3);
        self.inner.read(&mut buf[..n])
    }
}

impl Write for Choppy {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.inner.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[test]
fn local_lecturas_reanudables_tras_plazo() {
    let e = env();
    let (addr, h) = spawn(e.setup(Faults::default()));
    let conn = Client::new(Arc::new(e.config()), "prueba.test").unwrap();
    // En el handshake el plazo es un error; aqui se hace con el socket normal y luego se trocea.
    let tcp = connect(addr);
    let s = TlsStream::handshake(tcp, conn).unwrap();
    let TlsStream { conn, io, buf, info, write_broken, unclean_eof } = s;
    let mut s = TlsStream { conn, io: Choppy { inner: io, tick: 0 }, buf, info, write_broken, unclean_eof };
    let msg = vec![b'z'; 5000];
    s.write_all(&msg).unwrap();
    let mut got = Vec::new();
    let mut b = [0u8; 700];
    let mut timeouts = 0;
    while got.len() < msg.len() + 4 {
        match s.read(&mut b) {
            Ok(n) => {
                assert!(n > 0);
                got.extend_from_slice(&b[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => timeouts += 1,
            Err(e) => panic!("{e}"),
        }
    }
    assert!(timeouts > 0);
    assert_eq!(&got[..4], b"eco:");
    assert_eq!(&got[4..], &msg[..]);
    s.shutdown().unwrap();
    assert_eq!(h.join().unwrap().unwrap(), msg);
}

#[test]
fn sni_e_ip_literal() {
    let e = env();
    let cfg = Arc::new(e.config());
    let mut c = Client::new(cfg.clone(), "Prueba.Test.").unwrap();
    let out = c.take_output();
    assert!(out.windows(11).any(|w| w == b"prueba.test"));
    let mut c = Client::new(cfg.clone(), "127.0.0.1").unwrap();
    let out = c.take_output();
    let o = crate::hello::Offer::parse(&out[5..]).unwrap();
    assert!(!o.ext_types.contains(&crate::hello::EXT_SERVER_NAME));
    assert!(Client::new(cfg, "con espacio").is_err());
}

#[test]
fn local_esquema_de_firma_atado_a_la_curva() {
    // 0x0403 es ECDSA con P-256: con una hoja P-384 no vale aunque la firma (SHA-256) sea correcta.
    let e = env();
    let mut st = e.setup(Faults { cv_scheme: Some(0x0403), ..Faults::default() });
    let key = sys::ec_generate(Curve::P384).unwrap();
    st.chain = vec![e.ca.issue(&key, &["prueba.test"], NOW - 86_400, NOW + 86_400)];
    st.key = key;
    assert_eq!(failing(e.config(), st).alert_to_send(), Some(Alert::ILLEGAL_PARAMETER));
}

#[test]
fn local_cadena_maxima() {
    let e = env();
    // La hoja y relleno (el verificador de prueba solo mira la hoja): 16 valen, 17 no.
    let mut st = e.setup(Faults::default());
    st.chain.resize(crate::MAX_CHAIN, vec![0x30, 0]);
    let info = round_trip(e.config(), st, b"x");
    assert_eq!(info.peer_chain.len(), crate::MAX_CHAIN);
    let mut st = e.setup(Faults::default());
    st.chain.resize(crate::MAX_CHAIN + 1, vec![0x30, 0]);
    assert_eq!(failing(e.config(), st).alert_to_send(), Some(Alert::BAD_CERTIFICATE));
    // Un Certificate de 128 KiB justos se acepta.
    round_trip(e.config(), e.setup(Faults { certificate_len: Some(crate::MAX_MESSAGE), ..Faults::default() }), b"y");
}

#[test]
fn verificador_de_prueba_con_cadena_vacia() {
    use crate::verify::CertVerifier;
    let e = env();
    assert!(matches!(CaVerifier(e.ca.public()).verify("prueba.test", &[], NOW), Err(CertError::Invalid(_))));
}

/// Conecta y lee hasta un error o el final; devuelve lo leido y el resultado.
fn read_all(cfg: ClientConfig, setup: Setup, send: &[u8]) -> (Vec<u8>, io::Result<()>, bool) {
    let (addr, h) = spawn(setup);
    let mut s = TlsStream::connect(connect(addr), Arc::new(cfg), "prueba.test").unwrap();
    s.write_all(send).unwrap();
    let mut got = Vec::new();
    let mut b = [0u8; 4096];
    let r = loop {
        match s.read(&mut b) {
            Ok(0) => break Ok(()),
            Ok(n) => got.extend_from_slice(&b[..n]),
            Err(e) => break Err(e),
        }
    };
    let unclean = s.closed_without_notify();
    drop(s);
    let _ = h.join();
    (got, r, unclean)
}

#[test]
fn local_registros_vacios() {
    let e = env();
    round_trip(e.config(), e.setup(Faults { empty_records: crate::MAX_EMPTY_RECORDS, ..Faults::default() }), b"x");
    let (_, r, _) = read_all(e.config(), e.setup(Faults { empty_records: crate::MAX_EMPTY_RECORDS + 1, ..Faults::default() }), b"x");
    assert_eq!(r.unwrap_err().kind(), io::ErrorKind::InvalidData);
}

#[test]
fn local_cierre_sin_close_notify() {
    let e = env();
    let reply = b"HTTP/1.1 200 OK\r\n\r\ncuerpo hasta el cierre".to_vec();
    // Entre registros: el final de los datos, como en Chrome y Schannel.
    let mut st = e.setup(Faults { close_after_reply: Some(false), ..Faults::default() });
    st.http_reply = Some(reply.clone());
    let (got, r, unclean) = read_all(e.config(), st, b"GET / HTTP/1.1\r\n\r\n");
    r.unwrap();
    assert_eq!(got, reply);
    assert!(unclean);
    // A mitad de un registro: un corte.
    let mut st = e.setup(Faults { close_after_reply: Some(true), ..Faults::default() });
    st.http_reply = Some(reply.clone());
    let (got, r, _) = read_all(e.config(), st, b"GET / HTTP/1.1\r\n\r\n");
    assert_eq!(got, reply);
    assert_eq!(r.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    // Entre registros pero con un mensaje de handshake a medias (un ticket partido en dos): un corte.
    let (got, r, unclean) = read_all(e.config(), e.setup(Faults { split_ticket_then_close: true, ..Faults::default() }), b"x");
    assert!(got.is_empty());
    assert_eq!(r.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    assert!(!unclean);
}
