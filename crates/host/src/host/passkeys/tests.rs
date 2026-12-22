use super::*;
use rsm_url::Url;

fn origin(url: &str) -> Origin {
    Url::parse(url).unwrap().origin()
}

#[test]
fn only_https_and_localhost_names_may_use_passkeys() {
    assert_eq!(caller_domain(&origin("https://a.example.com:8443/x")), Ok("a.example.com".into()));
    assert_eq!(caller_domain(&origin("http://localhost:8000/")), Ok("localhost".into()));
    assert_eq!(caller_domain(&origin("http://app.localhost/")), Ok("app.localhost".into()));
    assert_eq!(caller_domain(&origin("http://example.com/")), Err(CredentialsError::InsecureProtocol));
    assert_eq!(caller_domain(&origin("http://127.0.0.1/")), Err(CredentialsError::InsecureProtocol));
    assert_eq!(caller_domain(&origin("https://127.0.0.1/")), Err(CredentialsError::InvalidDomain));
    assert_eq!(caller_domain(&origin("https://[::1]/")), Err(CredentialsError::InvalidDomain));
    assert_eq!(caller_domain(&Origin::new_opaque()), Err(CredentialsError::OpaqueOrigin));
}

#[test]
fn a_relying_party_id_is_the_domain_or_a_registrable_suffix_of_it() {
    for (domain, rp) in [("example.com", "example.com"), ("a.b.example.com", "example.com"), ("a.example.co.uk", "example.co.uk"), ("localhost", "localhost")] {
        assert!(may_claim(domain, rp), "{domain} {rp}");
    }
    for (domain, rp) in [
        ("example.com", "com"),
        ("example.co.uk", "co.uk"),
        ("user.github.io", "github.io"),
        ("example.com", "a.example.com"),
        ("badexample.com", "example.com"),
        ("example.com", ""),
        ("a.example.com", ".example.com"),
        ("example.com", "example.org"),
        ("example.com", "Example.com"),
    ] {
        assert!(!may_claim(domain, rp), "{domain} {rp}");
    }
}

#[test]
fn client_data_is_written_in_the_order_and_escaping_of_the_spec() {
    let plain = client_data_json("webauthn.get", &[0xfb, 0xff], "https://a.com", None);
    assert_eq!(plain, br#"{"type":"webauthn.get","challenge":"-_8","origin":"https://a.com","crossOrigin":false}"#);
    let framed = client_data_json("webauthn.create", b"", "https://b.com", Some("https://a.com"));
    assert_eq!(framed, br#"{"type":"webauthn.create","challenge":"","origin":"https://b.com","crossOrigin":true,"topOrigin":"https://a.com"}"#);
    let mut escaped = String::new();
    json_string(&mut escaped, "a\"b\\c\u{1}");
    assert_eq!(escaped, r#""a\"b\\c\u0001""#);
}

#[test]
fn the_timeout_is_kept_within_bounds() {
    assert_eq!(timeout(None), MAX_TIMEOUT_MS);
    assert_eq!(timeout(Some(0)), MIN_TIMEOUT_MS);
    assert_eq!(timeout(Some(300_000)), 300_000);
    assert_eq!(timeout(Some(u32::MAX)), MAX_TIMEOUT_MS);
}
