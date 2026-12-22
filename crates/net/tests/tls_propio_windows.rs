//! El TLS 1.3 propio con la cadena de certificados de Windows (sin el verificador de pruebas), contra
//! el servidor de prueba de `rsm-tls` en 127.0.0.1: su CA no es de confianza, asi que el error tiene
//! que ser `UntrustedRoot`, con los datos de la hoja. Va en su propio binario porque el verificador
//! de pruebas es global.
#![forbid(unsafe_code)]

use rsm_net::*;
use rsm_sys::crypto::keys::{self as sys, Curve};
use rsm_sys::tls::{TlsError, verify_chain};
use rsm_tls::server::{self, Ca, Faults, Setup};
use rsm_url::Url;
use std::time::Duration;

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

#[test]
fn ca_desconocida_con_la_cadena_de_windows() {
    let ca = Ca::new();
    let key = sys::ec_generate(Curve::P256).unwrap();
    let cert = ca.issue(&key, &["127.0.0.1"], now() - 86_400, now() + 30 * 86_400);
    // Directamente.
    assert!(matches!(verify_chain("127.0.0.1", std::slice::from_ref(&cert)), Err(TlsError::UntrustedRoot(Some(_)))));
    assert!(matches!(verify_chain("127.0.0.1", &[vec![0x30, 0x03, 1, 2, 3]]), Err(TlsError::InvalidCertificate { .. })));
    assert!(verify_chain("127.0.0.1", &[]).is_err());
    assert!(verify_chain("", std::slice::from_ref(&cert)).is_err());
    // A traves de rsm-net.
    let (addr, h) = server::spawn(Setup {
        chain: vec![cert],
        key,
        suite: rsm_tls::CipherSuite::AES_128_GCM_SHA256,
        alpn: vec![b"http/1.1".to_vec()],
        faults: Faults::default(),
        http_reply: Some(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec()),
    });
    let c = Client::new(Config { own_tls13: true, response_timeout: Duration::from_secs(10), ..Config::default() }).unwrap();
    let r = c.fetch(Request::navigate(Url::parse(&format!("https://127.0.0.1:{}/", addr.port())).unwrap())).collect();
    match r {
        Err(NetError::Certificate { kind: CertErrorKind::UntrustedRoot, cert: Some(c) }) => assert!(c.subject.contains("127.0.0.1"), "{}", c.subject),
        other => panic!("{other:?}"),
    }
    let _ = h.join();
}
