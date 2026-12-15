//! Conformidad con los datos de web-platform-tests (url/resources) e IdnaTestV2.
//!
//! Los datos no van en el repositorio: se indican con `RSM_WPT_URL_DIR=<carpeta con los .json>`.
//! Sin esa variable las pruebas no hacen nada.

use rsm_url::Url;

// ---------------------------------------------------------------- JSON minimo

#[derive(Debug, Clone)]
enum Json {
    Null,
    Bool(bool),
    Num,
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, k: &str) -> Option<&Json> {
        match self {
            Json::Obj(v) => v.iter().find(|(n, _)| n == k).map(|(_, v)| v),
            _ => None,
        }
    }
    fn str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }
}

struct P<'a> {
    b: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn value(&mut self) -> Json {
        self.ws();
        match self.b[self.i] {
            b'n' => {
                self.i += 4;
                Json::Null
            }
            b't' => {
                self.i += 4;
                Json::Bool(true)
            }
            b'f' => {
                self.i += 5;
                Json::Bool(false)
            }
            b'"' => Json::Str(self.string()),
            b'[' => {
                self.i += 1;
                let mut v = Vec::new();
                loop {
                    self.ws();
                    if self.b[self.i] == b']' {
                        self.i += 1;
                        break;
                    }
                    v.push(self.value());
                    self.ws();
                    if self.b[self.i] == b',' {
                        self.i += 1;
                    }
                }
                Json::Arr(v)
            }
            b'{' => {
                self.i += 1;
                let mut v = Vec::new();
                loop {
                    self.ws();
                    if self.b[self.i] == b'}' {
                        self.i += 1;
                        break;
                    }
                    let k = self.string();
                    self.ws();
                    self.i += 1; // ':'
                    let val = self.value();
                    v.push((k, val));
                    self.ws();
                    if self.b[self.i] == b',' {
                        self.i += 1;
                    }
                }
                Json::Obj(v)
            }
            _ => {
                while self.i < self.b.len()
                    && (self.b[self.i] == b'-'
                        || self.b[self.i].is_ascii_digit()
                        || self.b[self.i] == b'.')
                {
                    self.i += 1;
                }
                Json::Num
            }
        }
    }
    fn hex4(&mut self) -> u32 {
        let s = std::str::from_utf8(&self.b[self.i..self.i + 4]).unwrap();
        self.i += 4;
        u32::from_str_radix(s, 16).unwrap()
    }
    fn string(&mut self) -> String {
        self.i += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let c = self.b[self.i];
            self.i += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let e = self.b[self.i];
                    self.i += 1;
                    let ch = match e {
                        b'n' => '\n',
                        b't' => '\t',
                        b'r' => '\r',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'u' => {
                            let u = self.hex4();
                            if (0xD800..0xDC00).contains(&u) && self.b[self.i..].starts_with(b"\\u")
                            {
                                let save = self.i;
                                self.i += 2;
                                let l = self.hex4();
                                if (0xDC00..0xE000).contains(&l) {
                                    char::from_u32(0x10000 + ((u - 0xD800) << 10) + (l - 0xDC00))
                                        .unwrap()
                                } else {
                                    self.i = save;
                                    '\u{FFFD}'
                                }
                            } else {
                                char::from_u32(u).unwrap_or('\u{FFFD}')
                            }
                        }
                        other => other as char,
                    };
                    let mut buf = [0; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                _ => out.push(c),
            }
        }
        String::from_utf8(out).unwrap()
    }
}

fn load(name: &str) -> Option<Json> {
    let dir = std::env::var_os("RSM_WPT_URL_DIR")?;
    let data = std::fs::read(std::path::Path::new(&dir).join(name)).unwrap();
    Some(P { b: &data, i: 0 }.value())
}

fn getter(u: &Url, k: &str) -> String {
    match k {
        "href" => u.href().to_string(),
        "protocol" => u.protocol().to_string(),
        "username" => u.username().to_string(),
        "password" => u.password().to_string(),
        "host" => u.host_port(),
        "hostname" => u.hostname().to_string(),
        "port" => u.port_str(),
        "pathname" => u.pathname().to_string(),
        "search" => u.search().to_string(),
        "hash" => u.hash().to_string(),
        "origin" => u.origin().serialize(),
        _ => panic!("getter {k}"),
    }
}

fn report(name: &str, failures: &[String], total: usize) {
    for f in failures.iter().take(60) {
        eprintln!("{f}");
    }
    eprintln!("{name}: {} de {total} fallan", failures.len());
    assert!(failures.is_empty(), "{name}: {} fallos", failures.len());
}

#[test]
fn urltestdata() {
    let Some(json) = load("urltestdata.json") else { return };
    let Json::Arr(cases) = json else {
        panic!()
    };
    let mut failures = Vec::new();
    let mut total = 0;
    for case in &cases {
        let Some(input) = case.get("input").and_then(Json::str) else {
            continue;
        };
        total += 1;
        let base = match case.get("base") {
            Some(Json::Str(b)) => Url::parse(b).ok(),
            _ => None,
        };
        let base_failed = matches!(case.get("base"), Some(Json::Str(_))) && base.is_none();
        let result = if base_failed {
            Err(rsm_url::ParseError::RelativeUrlWithoutBase)
        } else {
            Url::parse_with_base(input, base.as_ref())
        };
        let expect_fail = matches!(case.get("failure"), Some(Json::Bool(true)));
        match (result, expect_fail) {
            (Err(_), true) => {}
            (Ok(u), true) => failures.push(format!(
                "{input:?} base {:?}: deberia fallar, da {u}",
                case.get("base")
            )),
            (Err(e), false) => failures.push(format!(
                "{input:?} base {:?}: falla ({e}), esperado {:?}",
                case.get("base"),
                case.get("href")
            )),
            (Ok(u), false) => {
                for k in [
                    "href", "protocol", "username", "password", "host", "hostname", "port",
                    "pathname", "search", "hash", "origin",
                ] {
                    if let Some(Json::Str(exp)) = case.get(k) {
                        let got = getter(&u, k);
                        if &got != exp {
                            failures.push(format!(
                                "{input:?} base {:?}: {k} = {got:?}, esperado {exp:?}",
                                case.get("base")
                            ));
                        }
                    }
                }
                // La serializacion debe ser estable al reanalizarla.
                if let Ok(again) = Url::parse(u.as_str())
                    && again.as_str() != u.as_str()
                {
                    failures.push(format!("{input:?}: reanalisis inestable {u} -> {again}"));
                }
            }
        }
    }
    report("urltestdata", &failures, total);
}

#[test]
fn setters() {
    let Some(json) = load("setters_tests.json") else { return };
    let Json::Obj(groups) = json else {
        panic!()
    };
    let mut failures = Vec::new();
    let mut total = 0;
    for (attr, cases) in &groups {
        let Json::Arr(cases) = cases else { continue };
        for case in cases {
            if !matches!(case, Json::Obj(_)) {
                continue;
            }
            total += 1;
            let href = case.get("href").and_then(Json::str).unwrap();
            let value = case.get("new_value").and_then(Json::str).unwrap();
            let mut u = Url::parse(href).unwrap();
            match attr.as_str() {
                "protocol" => u.set_protocol(value),
                "username" => u.set_username(value),
                "password" => u.set_password(value),
                "host" => u.set_host(value),
                "hostname" => u.set_hostname(value),
                "port" => u.set_port_str(value),
                "pathname" => u.set_pathname(value),
                "search" => u.set_search(value),
                "hash" => u.set_hash(value),
                "href" => {
                    let _ = u.set_href(value);
                }
                other => panic!("setter {other}"),
            }
            if let Some(Json::Obj(exp)) = case.get("expected") {
                for (k, v) in exp {
                    let v = v.str().unwrap();
                    let got = getter(&u, k);
                    if got != v {
                        failures.push(format!(
                            "{attr} {href:?} <- {value:?}: {k} = {got:?}, esperado {v:?}"
                        ));
                    }
                }
            }
        }
    }
    report("setters", &failures, total);
}

fn host_cases(file: &str) {
    let Some(json) = load(file) else { return };
    let Json::Arr(cases) = json else {
        panic!()
    };
    let mut failures = Vec::new();
    let mut total = 0;
    for case in &cases {
        let Some(input) = case.get("input").and_then(Json::str) else {
            continue;
        };
        if input.is_empty() {
            // No se puede probar a traves de una URL.
            continue;
        }
        total += 1;
        let expected = case.get("output").and_then(Json::str);
        let got = Url::parse(&format!("https://{input}/x"))
            .ok()
            .map(|u| u.hostname().to_string());
        if got.as_deref() != expected {
            failures.push(format!("{input:?}: {got:?}, esperado {expected:?}"));
        }
        // Tambien a traves del setter de host.
        let mut u = Url::parse("https://x/x").unwrap();
        u.set_host(input);
        let via_setter = u.hostname().to_string();
        let exp_setter = expected.unwrap_or("x");
        if via_setter != exp_setter {
            failures.push(format!(
                "setter {input:?}: {via_setter:?}, esperado {exp_setter:?}"
            ));
        }
    }
    report(file, &failures, total);
}

#[test]
fn toascii() {
    host_cases("toascii.json");
}

#[test]
fn idna_test_v2() {
    host_cases("IdnaTestV2.json");
}
