//! Claves de proceso de los documentos de un grupo aislado (COOP + COEP).
#![forbid(unsafe_code)]

use rsm_host::host::SiteKey;
use rsm_net::Headers;
use rsm_url::Url;

const COI: &[(&str, &str)] = &[("cross-origin-opener-policy", "same-origin"), ("cross-origin-embedder-policy", "require-corp")];

fn key(url: &str, headers: &[(&str, &str)]) -> SiteKey {
    let mut h = Headers::new();
    for (k, v) in headers {
        h.append(k, v);
    }
    SiteKey::for_document(&Url::parse(url).unwrap(), &h, false)
}

#[test]
fn isolated_keys_never_match_plain_ones() {
    let url = Url::parse("https://www.a.example/").unwrap();
    let plain = SiteKey::for_url(&url, false);
    let k = key("https://www.a.example/", COI);
    assert_ne!(k, plain);
    assert!(k.isolated && k.site == "https://www.a.example" && k.within.is_none());
    // Otro origen del mismo sitio: otra clave.
    assert_ne!(k, key("https://cdn.a.example/", COI));
    // Sin COOP, o sin contexto seguro, la de siempre.
    assert_eq!(key("https://www.a.example/", &COI[1..]), plain);
    assert_eq!(key("http://a.example/", COI), SiteKey::for_url(&Url::parse("http://a.example/").unwrap(), false));
    // Marco de otro origen en una pestana aislada: con el origen de arriba.
    let b = Url::parse("https://b.example/").unwrap();
    let f = SiteKey::for_url(&b, false).isolate(&b.origin(), Some(&url.origin()));
    assert!(f.isolated && f.site == "https://b.example" && f.within.as_deref() == Some("https://www.a.example"));
    // Del mismo origen que arriba: la misma clave que la pestana.
    assert_eq!(SiteKey::for_url(&url, false).isolate(&url.origin(), Some(&url.origin())), k);
}
