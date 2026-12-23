//! La respuesta OCSP grapada con Schannel y la validacion de Windows, contra el servidor de prueba
//! de `rsm-tls` y un respondedor OCSP propio, todo en 127.0.0.1. Windows confia en la CA de prueba
//! solo dentro de este proceso (`set_test_root`); no se toca ningun almacen del sistema.
#![forbid(unsafe_code)]

use rsm_net::*;
use rsm_sys::crypto::keys::{self as sys, Curve};
use rsm_sys::tls::set_test_root;
use rsm_tls::server::{self, Ca, Faults, LEAF_SERIAL, OcspStatus, Setup};
use rsm_url::Url;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const DAY: i64 = 86_400;
const REPLY: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

/// Respondedor OCSP que contesta siempre `response`; devuelve cuantas veces le preguntaron.
fn responder(l: TcpListener, response: Vec<u8>) -> Arc<AtomicUsize> {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    std::thread::spawn(move || {
        for mut s in l.incoming().map_while(Result::ok) {
            count.fetch_add(1, Ordering::SeqCst);
            s.set_read_timeout(Some(server::SAFETY_TIMEOUT)).unwrap();
            let mut request = [0u8; 4096];
            let _ = s.read(&mut request);
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/ocsp-response\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", response.len());
            let _ = s.write_all(head.as_bytes()).and_then(|()| s.write_all(&response));
        }
    });
    asked
}

/// Lo que grapa el servidor TLS.
#[derive(Clone, Copy, Debug)]
enum Staple {
    Missing,
    Good,
    Revoked,
    /// El respondedor no conoce el certificado.
    Unknown,
    /// Valida, pero caducada hace un minuto.
    Expired,
    /// Valida, con la firma estropeada.
    BadSignature,
    /// Valida, sobre otro certificado de la misma CA.
    OtherCertificate,
    /// Valida, firmada por otra CA.
    OtherSigner,
}

#[derive(Debug, PartialEq)]
enum Verdict {
    Accepted,
    Revoked,
}

/// Una conexion a un servidor nuevo, con CA y claves nuevas (Windows no tiene nada en su cache),
/// cuyo respondedor dice `online`. Devuelve el veredicto y las preguntas al respondedor.
fn connect(staple: Staple, online: OcspStatus) -> (Verdict, usize) {
    // La raiz de prueba es del proceso: una conexion cada vez.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let ca = Ca::new();
    let key = sys::ec_generate(Curve::P256).unwrap();
    let now = now();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let ocsp = format!("http://{}/", listener.local_addr().unwrap());
    let root = ca.certificate(now - DAY, now + 30 * DAY);
    let chain = vec![ca.issue_with_ocsp(&key, &["127.0.0.1"], now - DAY, now + 30 * DAY, Some(&ocsp)), root.clone()];
    let asked = responder(listener, ca.ocsp_response(LEAF_SERIAL, online, now - 60, now + DAY));
    let fresh = |serial, status| ca.ocsp_response(serial, status, now - 60, now + DAY);
    let staple = match staple {
        Staple::Missing => None,
        Staple::Good => Some(fresh(LEAF_SERIAL, OcspStatus::Good)),
        Staple::Revoked => Some(fresh(LEAF_SERIAL, OcspStatus::Revoked)),
        Staple::Unknown => Some(fresh(LEAF_SERIAL, OcspStatus::Unknown)),
        Staple::Expired => Some(ca.ocsp_response(LEAF_SERIAL, OcspStatus::Good, now - DAY, now - 60)),
        Staple::BadSignature => {
            let mut r = fresh(LEAF_SERIAL, OcspStatus::Good);
            *r.last_mut().unwrap() ^= 1;
            Some(r)
        }
        Staple::OtherCertificate => Some(fresh(LEAF_SERIAL + 1, OcspStatus::Good)),
        Staple::OtherSigner => Some(Ca::new().ocsp_response(LEAF_SERIAL, OcspStatus::Good, now - 60, now + DAY)),
    };
    let setup = Setup {
        chain,
        key,
        suite: rsm_tls::CipherSuite::AES_128_GCM_SHA256,
        alpn: vec![b"http/1.1".to_vec()],
        faults: Faults { staple, ..Faults::default() },
        http_reply: Some(REPLY.to_vec()),
    };
    let (addr, server) = server::spawn(setup);
    set_test_root(&root);
    let client = Client::new(Config::default()).unwrap();
    let url = Url::parse(&format!("https://{addr}/")).unwrap();
    let verdict = match client.fetch(Request::get(url)).recv() {
        Some(Event::Error(NetError::Certificate { kind: CertErrorKind::Revoked, .. })) => Verdict::Revoked,
        Some(Event::Error(e)) => {
            drop(client);
            panic!("{e:?}; el servidor: {:?}", server.join())
        }
        Some(_) => Verdict::Accepted,
        None => panic!("sin eventos"),
    };
    (verdict, asked.load(Ordering::SeqCst))
}

#[test]
fn una_respuesta_grapada_valida_evita_la_pregunta() {
    // El respondedor diria revocado: si se acepta sin preguntar, ha servido la grapada.
    assert_eq!(connect(Staple::Good, OcspStatus::Revoked), (Verdict::Accepted, 0));
}

#[test]
fn una_respuesta_grapada_de_revocado_rechaza() {
    assert_eq!(connect(Staple::Revoked, OcspStatus::Good), (Verdict::Revoked, 0));
}

#[test]
fn sin_respuesta_grapada_que_valga_se_pregunta_como_siempre() {
    use Staple::*;
    for staple in [Missing, Unknown, Expired, BadSignature, OtherCertificate, OtherSigner] {
        for (online, expected) in [(OcspStatus::Revoked, Verdict::Revoked), (OcspStatus::Good, Verdict::Accepted)] {
            let (verdict, asked) = connect(staple, online);
            assert_eq!(verdict, expected, "{staple:?}");
            assert!(asked > 0, "{staple:?}");
        }
    }
}
