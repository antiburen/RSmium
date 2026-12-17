//! JSON minimo propio: lo justo para los mensajes de cargo y el historial de pruebas.

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Nulo,
    Bool(bool),
    Num(f64),
    Cad(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub fn get(&self, k: &str) -> Option<&Json> {
        match self {
            Json::Obj(v) => v.iter().find(|(c, _)| c == k).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn cad(&self) -> Option<&str> {
        match self {
            Json::Cad(s) => Some(s),
            _ => None,
        }
    }
    pub fn num(&self) -> Option<f64> {
        match self {
            Json::Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn arr(&self) -> &[Json] {
        match self {
            Json::Arr(v) => v,
            _ => &[],
        }
    }
    pub fn bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

pub fn leer(s: &str) -> Option<Json> {
    let mut p = Lector { b: s.as_bytes(), i: 0, prof: 0 };
    let v = p.valor()?;
    p.espacios();
    (p.i == p.b.len()).then_some(v)
}

struct Lector<'a> {
    b: &'a [u8],
    i: usize,
    prof: usize,
}

impl Lector<'_> {
    fn espacios(&mut self) {
        while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn literal(&mut self, l: &str, v: Json) -> Option<Json> {
        if self.b[self.i..].starts_with(l.as_bytes()) {
            self.i += l.len();
            Some(v)
        } else {
            None
        }
    }
    fn valor(&mut self) -> Option<Json> {
        self.espacios();
        if self.prof > 128 {
            return None;
        }
        match *self.b.get(self.i)? {
            b'n' => self.literal("null", Json::Nulo),
            b't' => self.literal("true", Json::Bool(true)),
            b'f' => self.literal("false", Json::Bool(false)),
            b'"' => self.cadena().map(Json::Cad),
            b'[' => {
                self.i += 1;
                self.prof += 1;
                let mut v = Vec::new();
                loop {
                    self.espacios();
                    if self.b.get(self.i) == Some(&b']') {
                        self.i += 1;
                        break;
                    }
                    v.push(self.valor()?);
                    self.espacios();
                    match self.b.get(self.i)? {
                        b',' => self.i += 1,
                        b']' => {
                            self.i += 1;
                            break;
                        }
                        _ => return None,
                    }
                }
                self.prof -= 1;
                Some(Json::Arr(v))
            }
            b'{' => {
                self.i += 1;
                self.prof += 1;
                let mut v = Vec::new();
                loop {
                    self.espacios();
                    if self.b.get(self.i) == Some(&b'}') {
                        self.i += 1;
                        break;
                    }
                    let k = self.cadena()?;
                    self.espacios();
                    if self.b.get(self.i) != Some(&b':') {
                        return None;
                    }
                    self.i += 1;
                    v.push((k, self.valor()?));
                    self.espacios();
                    match self.b.get(self.i)? {
                        b',' => self.i += 1,
                        b'}' => {
                            self.i += 1;
                            break;
                        }
                        _ => return None,
                    }
                }
                self.prof -= 1;
                Some(Json::Obj(v))
            }
            _ => {
                let ini = self.i;
                while self.i < self.b.len() && matches!(self.b[self.i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                    self.i += 1;
                }
                std::str::from_utf8(&self.b[ini..self.i]).ok()?.parse().ok().map(Json::Num)
            }
        }
    }
    fn hex4(&mut self) -> Option<u32> {
        let h = std::str::from_utf8(self.b.get(self.i..self.i + 4)?).ok()?;
        self.i += 4;
        u32::from_str_radix(h, 16).ok()
    }
    fn cadena(&mut self) -> Option<String> {
        if self.b.get(self.i) != Some(&b'"') {
            return None;
        }
        self.i += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let c = *self.b.get(self.i)?;
            self.i += 1;
            match c {
                b'"' => return String::from_utf8(out).ok(),
                b'\\' => {
                    let e = *self.b.get(self.i)?;
                    self.i += 1;
                    let ch = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let a = self.hex4()?;
                            let cp = if (0xD800..0xDC00).contains(&a) && self.b.get(self.i..self.i + 2) == Some(b"\\u") {
                                self.i += 2;
                                let b = self.hex4()?;
                                0x10000 + ((a - 0xD800) << 10) + (b.wrapping_sub(0xDC00) & 0x3FF)
                            } else {
                                a
                            };
                            char::from_u32(cp).unwrap_or('\u{FFFD}')
                        }
                        _ => return None,
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                _ => out.push(c),
            }
        }
    }
}

/// Cadena JSON con comillas.
pub fn cadena(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn lee_mensajes_de_cargo() {
        let l = r#"{"reason":"compiler-artifact","package_id":"path+file:///C:/x#rsm-js@0.1.0","manifest_path":"C:\\x\\Cargo.toml","target":{"kind":["lib"],"name":"rsm_js","test":true},"profile":{"test":true},"executable":"C:\\t\\a.exe","fresh":true,"n":-1.5e2,"nada":null}"#;
        let j = leer(l).unwrap();
        assert_eq!(j.get("reason").and_then(Json::cad), Some("compiler-artifact"));
        assert_eq!(j.get("manifest_path").and_then(Json::cad), Some("C:\\x\\Cargo.toml"));
        assert_eq!(j.get("target").and_then(|t| t.get("kind")).map(|k| k.arr().len()), Some(1));
        assert_eq!(j.get("profile").and_then(|p| p.get("test")).and_then(Json::bool), Some(true));
        assert_eq!(j.get("n").and_then(Json::num), Some(-150.0));
        assert_eq!(j.get("nada"), Some(&Json::Nulo));
    }

    #[test]
    fn ida_y_vuelta_de_cadenas() {
        for s in ["", "hola", "comillas \" y \\ barra", "linea\nnueva\t", "acentos áé ñ", "\u{1}"] {
            assert_eq!(leer(&cadena(s)), Some(Json::Cad(s.to_string())), "{s}");
        }
        assert_eq!(leer(r#""\ud83d\ude00""#), Some(Json::Cad("😀".into())));
    }

    #[test]
    fn entrada_rota_no_falla() {
        for s in ["", "{", "[1,", "{\"a\" 1}", "\"sin cerrar", "tru", "[1] 2", &"[".repeat(1000)] {
            assert!(leer(s).is_none(), "{s}");
        }
    }
}
