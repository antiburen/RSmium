//! Lector minimo de TOML para los manifiestos del workspace.
//!
//! No es un TOML completo: entiende tablas (`[a.b]`, `[[a]]`), claves con puntos, cadenas basicas y
//! literales, booleanos, numeros, arrays (tambien en varias lineas) y tablas en linea. Lo que no
//! entiende lo guarda como texto (`Valor::Otro`) y [`problemas`] lo senala: `comprobar` falla cerrado,
//! porque un manifiesto que este lector entiende distinto que Cargo podria esconderle una tabla (por
//! ejemplo, un `[lints]` que Cargo no ve dentro de una cadena de varias lineas).

#[derive(Debug, Clone, PartialEq)]
pub enum Valor {
    Cadena(String),
    Bool(bool),
    Arreglo(Vec<Valor>),
    Tabla(Vec<(Vec<String>, Valor)>),
    /// Entero o real (`1`, `-2`, `1_000`, `0x1f`, `1.5e3`, `inf`).
    Numero(String),
    Otro(String),
}

fn es_numero(t: &str) -> bool {
    let s = t.strip_prefix(['+', '-']).unwrap_or(t);
    if matches!(s, "inf" | "nan") {
        return true;
    }
    if let Some(r) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0o")).or_else(|| s.strip_prefix("0b")) {
        return !r.is_empty() && r.bytes().all(|c| c.is_ascii_hexdigit() || c == b'_');
    }
    let s = s.replace('_', "");
    !s.is_empty() && s.bytes().next().is_some_and(|c| c.is_ascii_digit()) && s.parse::<f64>().is_ok()
}

/// Lo que este lector no entiende (o podria entender distinto que Cargo), con su linea: cadenas de varias lineas,
/// escapes `\u`, lineas que no son ni tabla ni asignacion y valores que no sabe leer.
pub fn problemas(texto: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for (i, l) in texto.lines().enumerate() {
        let c = quitar_comentario(l);
        if c.contains("\"\"\"") || c.contains("'''") {
            out.push((i + 1, "cadena de varias lineas (`\"\"\"` o `'''`): este lector no la entiende".to_string()));
        }
        if c.contains("\\u") || c.contains("\\U") {
            out.push((i + 1, "escape `\\u` en una cadena: este lector no lo entiende".to_string()));
        }
    }
    let lineas: Vec<&str> = texto.lines().collect();
    let mut i = 0;
    while i < lineas.len() {
        let l = quitar_comentario(lineas[i]).trim().to_string();
        let n = i + 1;
        i += 1;
        if l.is_empty() {
            continue;
        }
        if l.starts_with('[') {
            if !l.ends_with(']') {
                out.push((n, format!("cabecera de tabla no entendida: `{l}`")));
            }
            continue;
        }
        let Some(eq) = buscar_igual(&l) else {
            out.push((n, format!("linea no entendida: `{l}`")));
            continue;
        };
        let mut l = l;
        while !equilibrado(&l[eq + 1..]) && i < lineas.len() {
            l.push(' ');
            l.push_str(quitar_comentario(lineas[i]).trim());
            i += 1;
        }
        if partir_clave(&l[..eq]).iter().any(|k| k.is_empty()) {
            out.push((n, "clave vacia".to_string()));
        }
        if contiene_otro(&valor(l[eq + 1..].trim())) {
            out.push((n, format!("valor no entendido: `{}`", l[eq + 1..].trim())));
        }
    }
    out
}

fn contiene_otro(v: &Valor) -> bool {
    match v {
        Valor::Otro(_) => true,
        Valor::Arreglo(a) => a.iter().any(contiene_otro),
        Valor::Tabla(t) => t.iter().any(|(k, v)| k.iter().any(|k| k.is_empty()) || contiene_otro(v)),
        _ => false,
    }
}

impl Valor {
    pub fn cadena(&self) -> Option<&str> {
        match self {
            Valor::Cadena(s) => Some(s),
            _ => None,
        }
    }
    /// Busca una clave (con puntos ya separados) en una tabla en linea.
    #[cfg(test)]
    pub fn campo(&self, clave: &str) -> Option<&Valor> {
        match self {
            Valor::Tabla(v) => v.iter().find(|(k, _)| k.len() == 1 && k[0] == clave).map(|(_, v)| v),
            _ => None,
        }
    }
}

/// Una asignacion `clave = valor` con la tabla en la que aparece y su linea (desde 1).
#[derive(Debug, Clone)]
pub struct Entrada {
    pub tabla: Vec<String>,
    pub clave: Vec<String>,
    pub valor: Valor,
    pub linea: usize,
}

/// Todas las asignaciones del documento, en orden.
pub fn leer(texto: &str) -> Vec<Entrada> {
    let mut out = Vec::new();
    let mut tabla: Vec<String> = Vec::new();
    let lineas: Vec<&str> = texto.lines().collect();
    let mut i = 0;
    while i < lineas.len() {
        let inicio = i;
        let mut l = quitar_comentario(lineas[i]).trim().to_string();
        i += 1;
        if l.is_empty() {
            continue;
        }
        if l.starts_with('[') {
            let dentro = l.trim_start_matches('[').trim_end_matches(']');
            tabla = partir_clave(dentro);
            continue;
        }
        let Some(eq) = buscar_igual(&l) else { continue };
        // Arrays y tablas en linea que siguen en las lineas siguientes.
        while !equilibrado(&l[eq + 1..]) && i < lineas.len() {
            l.push(' ');
            l.push_str(quitar_comentario(lineas[i]).trim());
            i += 1;
        }
        let clave = partir_clave(&l[..eq]);
        let valor = valor(l[eq + 1..].trim());
        out.push(Entrada { tabla: tabla.clone(), clave, valor, linea: inicio + 1 });
    }
    out
}

fn quitar_comentario(l: &str) -> &str {
    let mut en: Option<char> = None;
    let mut escapado = false;
    for (i, c) in l.char_indices() {
        match en {
            Some(q) => {
                if escapado {
                    escapado = false;
                } else if c == '\\' && q == '"' {
                    escapado = true;
                } else if c == q {
                    en = None;
                }
            }
            None if c == '"' || c == '\'' => en = Some(c),
            None if c == '#' => return &l[..i],
            None => {}
        }
    }
    l
}

fn buscar_igual(l: &str) -> Option<usize> {
    let mut en: Option<char> = None;
    for (i, c) in l.char_indices() {
        match en {
            Some(q) if c == q => en = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => en = Some(c),
            None if c == '=' => return Some(i),
            None => {}
        }
    }
    None
}

fn equilibrado(s: &str) -> bool {
    let mut prof = 0i32;
    let mut en: Option<char> = None;
    let mut escapado = false;
    for c in s.chars() {
        match en {
            Some(q) => {
                if escapado {
                    escapado = false;
                } else if c == '\\' && q == '"' {
                    escapado = true;
                } else if c == q {
                    en = None;
                }
            }
            None => match c {
                '"' | '\'' => en = Some(c),
                '[' | '{' => prof += 1,
                ']' | '}' => prof -= 1,
                _ => {}
            },
        }
    }
    prof <= 0
}

fn partir_clave(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut actual = String::new();
    let mut en: Option<char> = None;
    for c in s.chars() {
        match en {
            Some(q) if c == q => en = None,
            Some(_) => actual.push(c),
            None if c == '"' || c == '\'' => en = Some(c),
            None if c == '.' => out.push(std::mem::take(&mut actual).trim().to_string()),
            None => actual.push(c),
        }
    }
    out.push(actual.trim().to_string());
    out
}

fn valor(s: &str) -> Valor {
    let mut p = Lector { b: s.as_bytes(), s, i: 0 };
    p.valor()
}

struct Lector<'a> {
    b: &'a [u8],
    s: &'a str,
    i: usize,
}

impl Lector<'_> {
    fn espacios(&mut self) {
        while self.i < self.b.len() && (self.b[self.i] as char).is_whitespace() {
            self.i += 1;
        }
    }
    fn valor(&mut self) -> Valor {
        self.espacios();
        let Some(&c) = self.b.get(self.i) else { return Valor::Otro(String::new()) };
        match c {
            b'"' | b'\'' => self.cadena(c),
            b'[' => {
                self.i += 1;
                let mut v = Vec::new();
                loop {
                    self.espacios();
                    match self.b.get(self.i) {
                        None => return Valor::Otro(self.s.to_string()),
                        Some(b']') => {
                            self.i += 1;
                            return Valor::Arreglo(v);
                        }
                        Some(b',') => self.i += 1,
                        Some(_) => {
                            let antes = self.i;
                            v.push(self.valor());
                            if self.i == antes {
                                return Valor::Otro(self.s.to_string());
                            }
                        }
                    }
                }
            }
            b'{' => {
                self.i += 1;
                let mut v = Vec::new();
                loop {
                    self.espacios();
                    match self.b.get(self.i) {
                        None => return Valor::Otro(self.s.to_string()),
                        Some(b'}') => {
                            self.i += 1;
                            return Valor::Tabla(v);
                        }
                        Some(b',') => self.i += 1,
                        Some(_) => {
                            let resto = &self.s[self.i..];
                            let Some(eq) = buscar_igual(resto) else { return Valor::Otro(self.s.to_string()) };
                            let clave = partir_clave(&resto[..eq]);
                            self.i += eq + 1;
                            let antes = self.i;
                            let val = self.valor();
                            if self.i == antes {
                                return Valor::Otro(self.s.to_string());
                            }
                            v.push((clave, val));
                        }
                    }
                }
            }
            _ => {
                let ini = self.i;
                while self.i < self.b.len() && !matches!(self.b[self.i], b',' | b']' | b'}') {
                    self.i += 1;
                }
                let t = self.s[ini..self.i].trim();
                match t {
                    "true" => Valor::Bool(true),
                    "false" => Valor::Bool(false),
                    t if es_numero(t) => Valor::Numero(t.to_string()),
                    _ => Valor::Otro(t.to_string()),
                }
            }
        }
    }
    fn cadena(&mut self, q: u8) -> Valor {
        self.i += 1;
        let mut out = String::new();
        let resto = &self.s[self.i..];
        let mut it = resto.char_indices();
        while let Some((k, c)) = it.next() {
            if c as u32 == q as u32 {
                self.i += k + 1;
                return Valor::Cadena(out);
            }
            if c == '\\' && q == b'"' {
                match it.next() {
                    Some((_, 'n')) => out.push('\n'),
                    Some((_, 't')) => out.push('\t'),
                    Some((_, o)) => out.push(o),
                    None => break,
                }
            } else {
                out.push(c);
            }
        }
        self.i = self.b.len();
        Valor::Otro(self.s.to_string())
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn manifiesto_tipico() {
        let t = r#"
[package]
name = "rsm-x" # comentario
version.workspace = true

[dependencies]
rsm-sys.workspace = true
rsm-url = { path = "../url", package = "rsm-url" }
externo = "1.0"

[dependencies.otro]
git = "https://example.test/x"

[workspace]
members = [
    "crates/*", # todos
    "otra",
]
"#;
        let e = leer(t);
        let nombre = e.iter().find(|e| e.tabla == ["package"] && e.clave == ["name"]).unwrap();
        assert_eq!(nombre.valor, Valor::Cadena("rsm-x".into()));
        assert_eq!(nombre.linea, 3);
        let sys = e.iter().find(|e| e.clave == ["rsm-sys", "workspace"]).unwrap();
        assert_eq!(sys.tabla, ["dependencies"]);
        assert_eq!(sys.valor, Valor::Bool(true));
        let url = e.iter().find(|e| e.clave == ["rsm-url"]).unwrap();
        assert_eq!(url.valor.campo("path").and_then(Valor::cadena), Some("../url"));
        let ext = e.iter().find(|e| e.clave == ["externo"]).unwrap();
        assert_eq!(ext.valor, Valor::Cadena("1.0".into()));
        let git = e.iter().find(|e| e.clave == ["git"]).unwrap();
        assert_eq!(git.tabla, ["dependencies", "otro"]);
        let m = e.iter().find(|e| e.clave == ["members"]).unwrap();
        assert_eq!(m.valor, Valor::Arreglo(vec![Valor::Cadena("crates/*".into()), Valor::Cadena("otra".into())]));
    }

    #[test]
    fn entrada_rara_no_falla() {
        for t in ["a = ", "= 3", "[", "a = [1, 2", "a = { b = ", "a = \"sin cerrar", "[[x]]\nb = 'c'"] {
            let _ = leer(t);
        }
        let e = leer("[target.'cfg(windows)'.dependencies]\nfoo = { version = \"1\" }");
        assert_eq!(e[0].tabla, ["target", "cfg(windows)", "dependencies"]);
    }

    #[test]
    fn falla_cerrado_con_lo_que_no_entiende() {
        // Un `[lints]` que este lector veria y Cargo no (dentro de una cadena de varias lineas), y al reves.
        let t = "[package]\nname = \"x\"\ndescription = \"\"\"\n[lints]\nworkspace = true\n\"\"\"\n";
        assert!(!problemas(t).is_empty());
        assert!(!problemas("[package]\ndescription = '''\nx\n'''\n").is_empty());
        assert!(!problemas("[\"\\u006cints\"]\nworkspace = true\n").is_empty());
        for t in ["a = ", "a = [1, 2", "a = { b = ", "a = \"sin cerrar", "solo texto", "[sin cerrar", "a = 1979-05-27", "a = { = 1 }"] {
            assert!(!problemas(t).is_empty(), "{t}");
        }
        // Lo que si entiende, numeros incluidos.
        let bueno = "[profile.dev]\nopt-level = 1\ndebug = \"line-tables-only\"\n[x]\na = [1, -2, 1_000, 0x1f, 1.5e3]\nb = { c = true, d = 'e' }\nf = [\n  \"g\", # h\n]\n";
        assert!(problemas(bueno).is_empty(), "{:?}", problemas(bueno));
        assert_eq!(leer("a = 3")[0].valor, Valor::Numero("3".into()));
    }
}
