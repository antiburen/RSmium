//! Pruebas de la API publica y de entradas hostiles.

use rsm_url::{Host, MAX_INPUT_LEN, Origin, ParseError, Site, Url, idna, percent, psl};
use std::time::Instant;

fn u(s: &str) -> Url {
    Url::parse(s).unwrap()
}

#[test]
fn components() {
    let x = u("HTTPS://user:pa%20ss@B\u{fc}cher.example:8443/a/./b/../c?q=1#frag");
    assert_eq!(
        x.as_str(),
        "https://user:pa%20ss@xn--bcher-kva.example:8443/a/c?q=1#frag"
    );
    assert_eq!(x.scheme(), "https");
    assert!(x.is_special());
    assert_eq!(x.username(), "user");
    assert_eq!(x.password(), "pa%20ss");
    assert!(x.has_credentials());
    assert_eq!(
        x.host(),
        Some(&Host::Domain("xn--bcher-kva.example".into()))
    );
    assert_eq!(x.host_str(), Some("xn--bcher-kva.example"));
    assert_eq!(x.port(), Some(8443));
    assert_eq!(x.port_or_default(), Some(8443));
    assert_eq!(x.path(), "/a/c");
    assert_eq!(x.query(), Some("q=1"));
    assert_eq!(x.fragment(), Some("frag"));
    assert_eq!(x.path_and_query(), "/a/c?q=1");
    assert_eq!(x.origin().serialize(), "https://xn--bcher-kva.example:8443");
    assert_eq!(x.to_string(), x.as_str());

    let y = u("http://example.com");
    assert_eq!(y.path_and_query(), "/");
    assert_eq!(y.port(), None);
    assert_eq!(y.port_or_default(), Some(80));
    assert_eq!(u("http://example.com:80/").port(), None);
    assert_eq!(u("http://h/p#f").path_and_query(), "/p");
    assert_eq!(u("http://[::1]:8080/").host_str(), Some("[::1]"));
    assert_eq!(
        u("http://[::1]/").host().unwrap().ip(),
        Some("::1".parse().unwrap())
    );
    assert_eq!(u("file:///C:/x").host(), Some(&Host::Empty));
    assert_eq!(u("mailto:a@b").host(), None);
    assert!(u("mailto:a@b").has_opaque_path());
}

#[test]
fn relative_resolution() {
    let base = u("http://a/b/c/d;p?q");
    let cases = [
        ("g", "http://a/b/c/g"),
        ("./g", "http://a/b/c/g"),
        ("g/", "http://a/b/c/g/"),
        ("/g", "http://a/g"),
        ("//g", "http://g/"),
        ("?y", "http://a/b/c/d;p?y"),
        ("g?y", "http://a/b/c/g?y"),
        ("#s", "http://a/b/c/d;p?q#s"),
        ("", "http://a/b/c/d;p?q"),
        (".", "http://a/b/c/"),
        ("..", "http://a/b/"),
        ("../..", "http://a/"),
        ("../../../g", "http://a/g"),
        ("g;x=1/../y", "http://a/b/c/y"),
        ("\\\\g", "http://g/"),
        ("https:g", "https://g/"),
        ("http:g", "http://a/b/c/g"),
    ];
    for (rel, exp) in cases {
        assert_eq!(base.join(rel).unwrap().as_str(), exp, "{rel}");
    }
    assert_eq!(Url::parse("g"), Err(ParseError::RelativeUrlWithoutBase));
    assert_eq!(
        Url::parse_with_base("x", Some(&u("mailto:a"))),
        Err(ParseError::RelativeUrlWithoutBase)
    );
}

#[test]
fn mutators() {
    let mut x = u("http://user:pw@example.com/p?q#f");
    assert_eq!(
        x.without_fragment().as_str(),
        "http://user:pw@example.com/p?q"
    );
    x.strip_credentials();
    assert_eq!(x.as_str(), "http://example.com/p?q#f");
    x.set_fragment(None);
    assert_eq!(x.as_str(), "http://example.com/p?q");
    x.set_fragment(Some("a b"));
    assert_eq!(x.as_str(), "http://example.com/p?q#a%20b");
    x.set_fragment(Some(""));
    assert_eq!(x.as_str(), "http://example.com/p?q#");
    assert!(x.set_scheme("https").is_ok());
    assert_eq!(x.as_str(), "https://example.com/p?q#");
    assert!(x.set_scheme("mailto").is_err());
    assert!(x.set_port(Some(8443)).is_ok());
    assert_eq!(x.as_str(), "https://example.com:8443/p?q#");
    assert!(x.set_port(Some(443)).is_ok());
    assert_eq!(x.port(), None);
    let mut w = u("http://example.com:443/");
    assert!(w.set_scheme("https").is_ok());
    assert_eq!(w.as_str(), "https://example.com/");
    assert!(u("file:///x").set_port(Some(1)).is_err());
    assert!(u("mailto:x").set_port(Some(1)).is_err());

    let mut s = u("https://example.com/?a=1&b=2");
    let mut p = s.search_params();
    p.append("c", "x y");
    p.delete("a", None);
    s.set_search_params(&p);
    assert_eq!(s.as_str(), "https://example.com/?b=2&c=x+y");
    s.set_search_params(&rsm_url::UrlSearchParams::new());
    assert_eq!(s.as_str(), "https://example.com/");
}

#[test]
fn origins_and_sites() {
    let a = u("https://www.example.com/").origin();
    let b = u("https://api.example.com:8443/").origin();
    assert!(!a.same_origin(&b));
    assert!(a.same_site(&b));
    assert_eq!(a.site(), b.site());
    assert_eq!(a.site().to_string(), "https://example.com");
    assert_eq!(
        Site::from_url(&u("https://x.y.github.io/")).to_string(),
        "https://y.github.io"
    );
    assert!(matches!(u("about:blank").origin(), Origin::Opaque(_)));
    assert_eq!(a.registrable_domain(), Some("example.com"));
    assert!(psl::is_public_suffix("github.io"));
}

#[test]
fn percent_and_idna_api() {
    assert_eq!(percent::percent_encode(b"a&b", percent::COMPONENT), "a%26b");
    assert_eq!(percent::percent_decode(b"a%26b"), b"a&b");
    assert_eq!(
        idna::domain_to_ascii("\u{2603}.net", false).unwrap(),
        "xn--n3h.net"
    );
    assert_eq!(idna::domain_to_unicode("xn--n3h.net"), "\u{2603}.net");
    assert_eq!(idna::punycode::encode(&['\u{fc}']).unwrap(), "tda");
}

#[test]
fn hostile_inputs() {
    // Limite de longitud.
    let huge = "a".repeat(MAX_INPUT_LEN + 1);
    assert_eq!(
        Url::parse(&format!("http://h/{huge}")),
        Err(ParseError::TooLong)
    );

    let t = Instant::now();
    let cases = [
        format!("http://h/{}", "../".repeat(200_000)),
        format!("http://h/{}", "%2e%2E/".repeat(100_000)),
        format!("http://{}h/", "@".repeat(200_000)),
        format!("http://{}", "[".repeat(200_000)),
        format!("http://{}", "1.".repeat(200_000)),
        format!("http://{}.com/", "\u{e9}".repeat(300_000)),
        format!("http://{}", "a.".repeat(500_000)),
        format!("http://xn--{}.com/", "9".repeat(100_000)),
        format!("http://\u{e9}.xn--{}.com/", "a".repeat(20_000)),
        format!("http://h/?{}", "\u{fffd}".repeat(500_000)),
        format!("x:{}", "\u{301}".repeat(500_000)),
        format!("http://{}a\u{e9}/", "\u{301}".repeat(30_000)),
        format!("http://h:{}/", "0".repeat(500_000)),
        format!("http://[{}]", "1:".repeat(100_000)),
    ];
    for c in &cases {
        let _ = Url::parse(c);
    }
    assert!(
        t.elapsed().as_secs() < 20,
        "demasiado lento: {:?}",
        t.elapsed()
    );
    assert_eq!(
        Url::parse(&format!("http://h:{}80/", "0".repeat(1000)))
            .unwrap()
            .port(),
        None
    );
}

#[test]
fn pseudo_random_never_panics() {
    // Generador lineal congruente determinista.
    let mut state: u64 = 0x1234_5678_9abc_def0;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as u32
    };
    let alphabet: Vec<char> =
        "abcAZ019:/\\?#@[]%.-+ \t\n|^xn\u{e9}\u{301}\u{200c}\u{5d0}\u{ff0e}\u{3002}\u{fffd}~=&!"
            .chars()
            .collect();
    let base = Url::parse("http://user@example.com:81/a/b?c#d").unwrap();
    let prefixes = [
        "",
        "http://",
        "https://",
        "file:",
        "file://",
        "foo:",
        "foo://",
        "blob:",
        "//",
        "/",
        "?",
        "#",
        "http://xn--",
    ];
    for i in 0..30_000 {
        let len = (next() % 24) as usize;
        let mut s = String::from(prefixes[i % prefixes.len()]);
        for _ in 0..len {
            s.push(alphabet[(next() as usize) % alphabet.len()]);
        }
        if let Ok(url) = Url::parse_with_base(&s, Some(&base)) {
            // La serializacion debe ser un punto fijo.
            let again = Url::parse(url.as_str()).unwrap_or_else(|e| panic!("{url}: {e}"));
            assert_eq!(again.as_str(), url.as_str(), "entrada {s:?}");
            let _ = url.origin();
            let mut m = url.clone();
            m.set_host(&s);
            m.set_pathname(&s);
            m.set_search(&s);
            m.set_hash(&s);
            m.set_protocol(&s);
            m.set_username(&s);
            m.set_port_str(&s);
            let _ = Url::parse(m.as_str()).unwrap_or_else(|e| panic!("{m}: {e}"));
        }
    }
}

#[test]
fn query_in_document_encoding() {
    // Un codificador de prueba: 'é' -> 0xE9 (como windows-1252) y error en lo demas no ASCII.
    let enc = |s: &str, sink: &mut dyn FnMut(&[u8], Option<u32>)| {
        let mut out = Vec::new();
        for c in s.chars() {
            match c {
                'é' => out.push(0xE9),
                c if c.is_ascii() => out.push(c as u8),
                c => sink(&std::mem::take(&mut out), Some(u32::from(c))),
            }
        }
        sink(&out, None);
    };
    let base = Url::parse("http://example.com/").unwrap();
    let u = Url::parse_with_base_encoded("/p?q=é€ x#é", Some(&base), &enc).unwrap();
    assert_eq!(u.as_str(), "http://example.com/p?q=%E9%26%238364%3B%20x#%C3%A9");
    // El camino y el fragmento siguen en UTF-8; las URL no especiales y ws: tambien en la consulta.
    let u = Url::parse_with_base_encoded("/é?é", Some(&base), &enc).unwrap();
    assert_eq!(u.as_str(), "http://example.com/%C3%A9?%E9");
    assert_eq!(Url::parse_with_base_encoded("foo:x?é", None, &enc).unwrap().as_str(), "foo:x?%C3%A9");
    assert_eq!(Url::parse_with_base_encoded("ws://h/?é", None, &enc).unwrap().as_str(), "ws://h/?%C3%A9");
    assert_eq!(Url::parse_with_base_encoded("wss://h/?é", None, &enc).unwrap().as_str(), "wss://h/?%C3%A9");
    // Formularios.
    let s = rsm_url::form_urlencoded::serialize_encoded([("a b", "é€"), ("x", "")], &enc);
    assert_eq!(s, "a+b=%E9%26%238364%3B&x=");
    let s = rsm_url::form_urlencoded::serialize_encoded([("&#1; +", "")], &enc);
    assert_eq!(s, "%26%231%3B+%2B=");
}
