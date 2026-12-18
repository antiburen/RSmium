//! Lector de expresiones S del formato de texto de WebAssembly (`.wat` y `.wast`).

#[derive(Clone, Debug)]
pub enum Sexp {
    List(Vec<Sexp>, usize),
    Atom(String, usize),
    Str(Vec<u8>, usize),
}

impl Sexp {
    pub fn line(&self) -> usize {
        match self {
            Sexp::List(_, l) | Sexp::Atom(_, l) | Sexp::Str(_, l) => *l,
        }
    }

    pub fn atom(&self) -> Option<&str> {
        match self {
            Sexp::Atom(a, _) => Some(a),
            _ => None,
        }
    }

    pub fn list(&self) -> Option<&[Sexp]> {
        match self {
            Sexp::List(l, _) => Some(l),
            _ => None,
        }
    }

    /// Primer atomo de una lista (`(func ...)` -> `func`).
    pub fn head(&self) -> Option<&str> {
        self.list().and_then(|l| l.first()).and_then(|a| a.atom())
    }

    pub fn is_list(&self, head: &str) -> bool {
        self.head() == Some(head)
    }

    pub fn string(&self) -> Option<&[u8]> {
        match self {
            Sexp::Str(s, _) => Some(s),
            _ => None,
        }
    }

    pub fn is_id(&self) -> bool {
        self.atom().is_some_and(|a| a.starts_with('$'))
    }
}

fn is_idchar(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"!#$%&'*+-./:<=>?@\\^_`|~".contains(&c)
}

/// Lee todo el texto como una secuencia de expresiones S. Quita comentarios y anotaciones `(@...)`.
pub fn parse(src: &[u8]) -> Result<Vec<Sexp>, String> {
    let mut stack: Vec<(Vec<Sexp>, usize)> = vec![(Vec::new(), 1)];
    let mut i = 0;
    let mut line = 1;
    let n = src.len();
    while i < n {
        let c = src[i];
        match c {
            b'\n' => {
                line += 1;
                i += 1;
            }
            b' ' | b'\t' | b'\r' => i += 1,
            b';' if src.get(i + 1) == Some(&b';') => {
                while i < n && src[i] != b'\n' && src[i] != b'\r' {
                    i += 1;
                }
            }
            b'(' if src.get(i + 1) == Some(&b';') => {
                let mut depth = 1;
                i += 2;
                while i < n && depth > 0 {
                    if src[i] == b'(' && src.get(i + 1) == Some(&b';') {
                        depth += 1;
                        i += 2;
                    } else if src[i] == b';' && src.get(i + 1) == Some(&b')') {
                        depth -= 1;
                        i += 2;
                    } else {
                        if src[i] == b'\n' {
                            line += 1;
                        }
                        i += 1;
                    }
                }
                if depth > 0 {
                    return Err(format!("comentario sin cerrar en la linea {line}"));
                }
            }
            b'(' => {
                stack.push((Vec::new(), line));
                i += 1;
            }
            b')' => {
                let (items, l) = stack.pop().ok_or("parentesis de mas")?;
                let Some(top) = stack.last_mut() else { return Err(format!("parentesis de mas en la linea {line}")) };
                // Anotaciones: se descartan.
                if items.first().and_then(|a| a.atom()).is_some_and(|a| a.starts_with('@')) {
                    i += 1;
                    continue;
                }
                top.0.push(Sexp::List(items, l));
                i += 1;
            }
            b'"' => {
                let l = line;
                let st = read_string(src, &mut i, l)?;
                stack.last_mut().ok_or("pila vacia")?.0.push(Sexp::Str(st, l));
            }
            c if is_idchar(c) => {
                let start = i;
                while i < n && is_idchar(src[i]) {
                    i += 1;
                }
                // `$"..."`: identificador con comillas.
                if &src[start..i] == b"$" && src.get(i) == Some(&b'"') {
                    let st = read_string(src, &mut i, line)?;
                    let name = format!("${}", String::from_utf8_lossy(&st));
                    stack.last_mut().ok_or("pila vacia")?.0.push(Sexp::Atom(name, line));
                    continue;
                }
                let a = String::from_utf8_lossy(&src[start..i]).into_owned();
                stack.last_mut().ok_or("pila vacia")?.0.push(Sexp::Atom(a, line));
            }
            // Signos reservados (solo aparecen en anotaciones, que se descartan).
            b',' | b';' | b'[' | b']' | b'{' | b'}' => {
                stack.last_mut().ok_or("pila vacia")?.0.push(Sexp::Atom((c as char).to_string(), line));
                i += 1;
            }
            _ => return Err(format!("caracter inesperado {:?} en la linea {line}", c as char)),
        }
    }
    if stack.len() != 1 {
        return Err("faltan parentesis de cierre".into());
    }
    Ok(stack.pop().map(|s| s.0).unwrap_or_default())
}

/// Cadena entre comillas desde `src[*i] == '"'`, con sus escapes.
fn read_string(src: &[u8], i: &mut usize, l: usize) -> Result<Vec<u8>, String> {
    *i += 1;
    let mut s = Vec::new();
    loop {
        let Some(&c) = src.get(*i) else { return Err(format!("cadena sin cerrar en la linea {l}")) };
        *i += 1;
        match c {
            b'"' => return Ok(s),
            b'\n' => return Err(format!("salto de linea en una cadena, linea {l}")),
            b'\\' => {
                let Some(&e) = src.get(*i) else { return Err("escape incompleto".into()) };
                *i += 1;
                match e {
                    b'n' => s.push(b'\n'),
                    b't' => s.push(b'\t'),
                    b'r' => s.push(b'\r'),
                    b'"' => s.push(b'"'),
                    b'\'' => s.push(b'\''),
                    b'\\' => s.push(b'\\'),
                    b'u' => {
                        if src.get(*i) != Some(&b'{') {
                            return Err("escape \\u mal formado".into());
                        }
                        let start = *i + 1;
                        let end = start + src[start..].iter().position(|&c| c == b'}').ok_or("escape \\u sin cerrar")?;
                        let hex: String = String::from_utf8_lossy(&src[start..end]).replace('_', "");
                        let v = u32::from_str_radix(&hex, 16).map_err(|_| "escape \\u mal formado")?;
                        let ch = char::from_u32(v).ok_or("escape \\u fuera de rango")?;
                        let mut buf = [0u8; 4];
                        s.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        *i = end + 1;
                    }
                    h if h.is_ascii_hexdigit() => {
                        let Some(&h2) = src.get(*i) else { return Err("escape incompleto".into()) };
                        if !h2.is_ascii_hexdigit() {
                            return Err("escape hexadecimal mal formado".into());
                        }
                        *i += 1;
                        s.push((hexval(h) << 4) | hexval(h2));
                    }
                    _ => return Err(format!("escape desconocido en la linea {l}")),
                }
            }
            _ => s.push(c),
        }
    }
}

fn hexval(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => c - b'A' + 10,
    }
}
