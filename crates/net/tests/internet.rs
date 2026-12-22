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
