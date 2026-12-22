//! Pruebas contra Internet. Van con `#[ignore]`: `cargo test -p rsm-net --test internet -- --ignored --nocapture`.
//! Solo se envian las cabeceras genericas del cliente; ningun dato personal.
#![forbid(unsafe_code)]

use rsm_net::*;
use rsm_url::Url;

fn get(url: &str) -> Result<(ResponseHead, Vec<u8>, Headers), NetError> {
    let c = Client::new(Config::default()).unwrap();
    c.fetch(Request::navigate(Url::parse(url).unwrap())).collect()
}

fn show(url: &str, r: &Result<(ResponseHead, Vec<u8>, Headers), NetError>) {
    match r {
        Ok((h, b, _)) => {
            let tls = h.security.tls.as_ref();
            println!(
                "{url}: {} {:?} final={} bytes={} tls={:?} {} alpn={:?} revocacion={:?}",
                h.status,
                h.version,
                h.url,
                b.len(),
                tls.map(|t| t.version),
                tls.map(|t| t.cipher_suite.as_str()).unwrap_or(""),
                tls.and_then(|t| t.alpn.clone()).map(|a| String::from_utf8_lossy(&a).to_string()),
                tls.map(|t| t.revocation_checked)
            );
        }
        Err(NetError::Certificate { kind, .. }) => println!("{url}: ERROR certificado {kind:?}"),
        Err(e) => println!("{url}: ERROR {e:?}"),
    }
}

#[test]
#[ignore]
fn example_sites() {
    for u in ["https://example.com/", "https://example.org/"] {
        let r = get(u);
        show(u, &r);
    }
    let r = get("https://example.org/");
    let (h, b, _) = r.unwrap();
    assert_eq!(h.status, 200);
    assert!(String::from_utf8_lossy(&b).contains("Example Domain"));
}

#[test]
#[ignore]
fn https_first_upgrades_plain_http() {
    let r = get("http://example.org/");
    show("http://example.org/", &r);
    let (h, _, _) = r.unwrap();
    assert_eq!(h.url.scheme(), "https");
    assert!(h.security.https_first_upgraded);
}

#[test]
#[ignore]
fn large_sites_over_http2() {
    for u in ["https://www.google.com/", "https://www.cloudflare.com/", "https://www.wikipedia.org/"] {
        let r = get(u);
        show(u, &r);
        let (h, b, _) = r.unwrap();
        assert_eq!(h.version, HttpVersion::Http2, "{u}");
        assert!((200..400).contains(&h.status));
        assert!(!b.is_empty());
    }
}

#[test]
#[ignore]
fn badssl_errors() {
    let cases = [
        ("https://expired.badssl.com/", CertErrorKind::Expired),
        ("https://wrong.host.badssl.com/", CertErrorKind::NameMismatch),
        ("https://self-signed.badssl.com/", CertErrorKind::UntrustedRoot),
        ("https://untrusted-root.badssl.com/", CertErrorKind::UntrustedRoot),
        ("https://revoked.badssl.com/", CertErrorKind::Revoked),
    ];
    for (u, want) in cases {
        let r = get(u);
        show(u, &r);
        match r {
            Err(NetError::Certificate { kind, cert }) => {
                assert_eq!(kind, want, "{u}");
                if let Some(c) = cert {
                    println!("    certificado: {} (emisor {})", c.subject, c.issuer);
                }
            }
            other => panic!("{u}: se esperaba {want:?}, llego {:?}", other.map(|r| r.0.status)),
        }
    }
    let ok = get("https://sha256.badssl.com/");
    show("https://sha256.badssl.com/", &ok);
    assert!(ok.is_ok());
}

fn get_own(url: &str) -> Result<(ResponseHead, Vec<u8>, Headers), NetError> {
    let c = Client::new(Config { own_tls13: true, ..Config::default() }).unwrap();
    c.fetch(Request::navigate(Url::parse(url).unwrap())).collect()
}

/// El TLS 1.3 propio (`own_tls13`) en unos pocos sitios publicos, con HTTP/2 cuando lo ofrecen.
#[test]
#[ignore]
fn tls_propio_sitios() {
    for u in ["https://example.org/", "https://www.wikipedia.org/", "https://github.com/", "https://www.cloudflare.com/", "https://www.mozilla.org/"] {
        let r = get_own(u);
        show(u, &r);
        let (h, b, _) = r.unwrap();
        assert!(h.status < 400 && !b.is_empty(), "{u}");
    }
}

/// Error de certificado con el TLS propio y la cadena de Windows contra un servidor publico de TLS 1.3:
/// por IP literal (sin SNI), GitHub presenta su certificado de nombre, que no vale para la IP. (Los
/// casos de badssl.com son de TLS 1.2 y los hace Schannel.)
#[test]
#[ignore]
fn tls_propio_nombre_que_no_coincide() {
    use std::net::ToSocketAddrs;
    let ip = ("github.com", 443).to_socket_addrs().unwrap().find(|a| a.is_ipv4()).unwrap().ip();
    let u = format!("https://{ip}/");
    let r = get_own(&u);
    show(&u, &r);
    match r {
        Err(NetError::Certificate { kind, cert }) => {
            assert_eq!(kind, CertErrorKind::NameMismatch);
            assert!(cert.is_some_and(|c| c.dns_names.iter().any(|n| n.contains("github.com"))));
        }
        other => panic!("{u}: se esperaba NameMismatch, llego {:?}", other.map(|r| r.0.status)),
    }
}

/// badssl.com solo habla TLS 1.2: con el TLS propio encendido, sus servidores contestan con un
/// ServerHello de TLS 1.2 (por las suites de TLS 1.2 del ClientHello) y la conexion vuelve a Schannel,
/// que da los mismos errores de certificado que sin el interruptor.
#[test]
#[ignore]
fn tls_propio_badssl_vuelve_a_schannel() {
    let cases = [
        ("https://expired.badssl.com/", CertErrorKind::Expired),
        ("https://wrong.host.badssl.com/", CertErrorKind::NameMismatch),
        ("https://self-signed.badssl.com/", CertErrorKind::UntrustedRoot),
        ("https://untrusted-root.badssl.com/", CertErrorKind::UntrustedRoot),
        ("https://revoked.badssl.com/", CertErrorKind::Revoked),
    ];
    for (u, want) in cases {
        let r = get_own(u);
        show(u, &r);
        match r {
            Err(NetError::Certificate { kind, .. }) => assert_eq!(kind, want, "{u}"),
            other => panic!("{u}: se esperaba {want:?}, llego {:?}", other.map(|r| r.0.status)),
        }
    }
    for u in ["https://badssl.com/", "https://sha256.badssl.com/"] {
        let r = get_own(u);
        show(u, &r);
        let (h, _, _) = r.unwrap();
        assert_eq!(h.security.tls.as_ref().map(|t| t.version), Some(TlsVersion::Tls12), "{u}");
    }
}

/// Medida de compatibilidad: para cada dominio de la lista local `RSM_TLS_DOMINIOS` (uno por linea; la
/// lista no esta en el repositorio), un handshake con el TLS propio y otro con Schannel, sin HTTP.
/// Escribe una linea por dominio: resultado, tiempo, ALPN y suite de cada uno.
#[test]
#[ignore]
fn tls_propio_medida() {
    let Ok(path) = std::env::var("RSM_TLS_DOMINIOS") else { return };
    let list = std::fs::read_to_string(path).unwrap();
    let t = std::time::Duration::from_secs(10);
    for host in list.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        // Dos rondas alternando el orden; se anota la mejor de cada uno, para que la cache de DNS y
        // de revocacion de Windows no favorezca al segundo.
        let mut best: [Option<(u128, Result<TlsProbe, NetError>)>; 2] = [None, None];
        for round in 0..2 {
            for own in if round == 0 { [true, false] } else { [false, true] } {
                let start = std::time::Instant::now();
                let r = test_tls_probe(host, 443, own, t);
                let ms = start.elapsed().as_millis();
                let slot = &mut best[usize::from(!own)];
                let better = match slot {
                    None => true,
                    Some((m, prev)) => (r.is_ok() && prev.is_err()) || (r.is_ok() == prev.is_ok() && ms < *m),
                };
                if better {
                    *slot = Some((ms, r));
                }
            }
        }
        let mut line = host.to_string();
        for (i, b) in best.into_iter().enumerate() {
            let name = if i == 0 { "propio" } else { "schannel" };
            let Some((ms, r)) = b else { continue };
            line.push_str(&match r {
                Ok(p) => format!(
                    "\t{name} ok {ms} ms{} {} {}",
                    if i == 0 && !p.own { " (volvio a schannel)" } else { "" },
                    p.alpn.map(|a| String::from_utf8_lossy(&a).to_string()).unwrap_or("-".into()),
                    p.cipher_suite
                ),
                Err(e) => format!("\t{name} FALLO {ms} ms {e:?}"),
            });
        }
        println!("{line}");
    }
}
