//! Etiquetas de los enums del protocolo (`wire_enum!` y `wire_unit_enum!`).
//!
//! Cada enum puede declarar, en comentarios justo encima de `pub enum`, los rangos de etiquetas
//! reservados por area:
//!
//! ```text
//! // rango 60..=89: marcos
//! ```
//!
//! Se comprueba que las etiquetas no se repiten, que los rangos no se solapan, que cada etiqueta
//! cae en un rango declarado y que los enums grandes declaran rangos.

/// Enums con mas variantes que esto deben declarar rangos.
pub const VARIANTES_SIN_RANGOS: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rango {
    pub ini: u64,
    pub fin: u64,
    pub area: String,
    pub linea: usize,
}

#[derive(Debug, Clone)]
pub struct Enum {
    pub nombre: String,
    pub linea: usize,
    pub rangos: Vec<Rango>,
    /// (variante, etiqueta, linea)
    pub variantes: Vec<(String, u64, usize)>,
}

/// `// rango 60..=89: marcos` (tambien `60..90`).
fn leer_rango(l: &str, num: usize) -> Option<Result<Rango, String>> {
    let r = l.trim().strip_prefix("//")?.trim().strip_prefix("rango ")?;
    let (rango, area) = r.split_once(':').unwrap_or((r, ""));
    let rango = rango.trim();
    let malo = || Err(format!("rango mal escrito: `{}` (se espera `// rango 60..=89: area`)", l.trim()));
    let (a, b, inclusivo) = if let Some((a, b)) = rango.split_once("..=") {
        (a, b, true)
    } else if let Some((a, b)) = rango.split_once("..") {
        (a, b, false)
    } else {
        return Some(malo());
    };
    let (Ok(ini), Ok(fin)) = (a.trim().parse::<u64>(), b.trim().parse::<u64>()) else { return Some(malo()) };
    let fin = if inclusivo { fin } else { fin.saturating_sub(1) };
    if fin < ini || area.trim().is_empty() {
        return Some(malo());
    }
    Some(Ok(Rango { ini, fin, area: area.trim().to_string(), linea: num }))
}

fn literal(t: &str) -> Option<u64> {
    let t: String = t.chars().filter(|&c| c != '_').collect();
    let (base, cifras) = match t.strip_prefix("0x") {
        Some(h) => (16, h.chars().take_while(char::is_ascii_hexdigit).collect::<String>()),
        None => (10, t.chars().take_while(char::is_ascii_digit).collect::<String>()),
    };
    u64::from_str_radix(&cifras, base).ok()
}

/// Lee los enums de las macros del protocolo de un archivo. Devuelve tambien los errores de formato.
pub fn leer(texto: &str) -> (Vec<Enum>, Vec<(usize, String)>) {
    let codigo = crate::rust::solo_codigo(texto);
    let crudas: Vec<&str> = texto.lines().collect();
    let lineas: Vec<&str> = codigo.lines().collect();
    let mut enums = Vec::new();
    let mut errores = Vec::new();
    let mut i = 0;
    while i < lineas.len() {
        let l = lineas[i];
        if !(l.contains("wire_enum!") || l.contains("wire_unit_enum!")) || l.contains("macro_rules!") {
            i += 1;
            continue;
        }
        // Rangos y `pub enum` dentro de la invocacion.
        let mut rangos = Vec::new();
        let mut j = i;
        let mut cabecera = None;
        while j < lineas.len() && j < i + 400 {
            if let Some(r) = crudas.get(j).and_then(|c| leer_rango(c, j + 1)) {
                match r {
                    Ok(r) => rangos.push(r),
                    Err(e) => errores.push((j + 1, e)),
                }
            }
            if let Some(p) = lineas[j].find("enum ") {
                let nombre: String = lineas[j][p + 5..].trim_start().chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                cabecera = Some((nombre, j));
                break;
            }
            j += 1;
        }
        let Some((nombre, jl)) = cabecera else {
            i += 1;
            continue;
        };
        // Cuerpo del enum: desde su `{` hasta el cierre, variantes a profundidad 1.
        let mut e = Enum { nombre, linea: jl + 1, rangos, variantes: Vec::new() };
        let mut prof = 0i32;
        let mut parens = 0i32;
        let mut empezado = false;
        let mut k = jl;
        let mut col = lineas[jl].find("enum ").unwrap_or(0);
        'cuerpo: while k < lineas.len() {
            let b = lineas[k].as_bytes();
            while col < b.len() {
                match b[col] {
                    b'{' => {
                        prof += 1;
                        empezado = true;
                    }
                    b'}' => {
                        prof -= 1;
                        if empezado && prof == 0 {
                            break 'cuerpo;
                        }
                    }
                    b'(' | b'[' => parens += 1,
                    b')' | b']' => parens -= 1,
                    b'=' if prof == 1 && parens == 0 && b.get(col + 1) != Some(&b'>') && (col == 0 || b[col - 1] != b'=') => {
                        let antes = &lineas[k][..col];
                        let var: String =
                            antes.trim_end().chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<Vec<_>>().into_iter().rev().collect();
                        let despues: String = lineas[k][col + 1..].trim_start().chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                        match literal(&despues) {
                            Some(v) if !var.is_empty() => e.variantes.push((var, v, k + 1)),
                            _ => errores.push((k + 1, format!("{}: etiqueta no literal `{}`", e.nombre, lineas[k].trim()))),
                        }
                    }
                    _ => {}
                }
                col += 1;
            }
            k += 1;
            col = 0;
        }
        enums.push(e);
        i = k.max(i + 1);
    }
    (enums, errores)
}

/// Problemas de un archivo: (linea, mensaje).
pub fn comprobar(texto: &str) -> Vec<(usize, String)> {
    let (enums, mut out) = leer(texto);
    for e in &enums {
        let mut vistas: std::collections::BTreeMap<u64, (&str, usize)> = std::collections::BTreeMap::new();
        for (v, t, l) in &e.variantes {
            if let Some((otra, lo)) = vistas.insert(*t, (v, *l)) {
                out.push((*l, format!("{}: la etiqueta {t} de `{v}` ya la usa `{otra}` (linea {lo})", e.nombre)));
            }
        }
        for (a, r) in e.rangos.iter().enumerate() {
            for s in &e.rangos[a + 1..] {
                if r.ini <= s.fin && s.ini <= r.fin {
                    out.push((s.linea, format!("{}: el rango {}..={} ({}) se solapa con {}..={} ({})", e.nombre, s.ini, s.fin, s.area, r.ini, r.fin, r.area)));
                }
            }
        }
        if e.rangos.is_empty() {
            if e.variantes.len() > VARIANTES_SIN_RANGOS {
                out.push((e.linea, format!("{}: {} variantes sin rangos de etiquetas por area (`// rango A..=B: area`)", e.nombre, e.variantes.len())));
            }
            continue;
        }
        for (v, t, l) in &e.variantes {
            if !e.rangos.iter().any(|r| r.ini <= *t && *t <= r.fin) {
                out.push((*l, format!("{}: la etiqueta {t} de `{v}` no esta en ningun rango declarado", e.nombre)));
            }
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod pruebas {
    use super::*;

    const BUENO: &str = "wire_enum! {
    // rango 1..=47: nucleo
    // rango 60..=89: marcos
    /// Documentacion = con igual.
    pub enum A {
        /// `x = 3` en un comentario no cuenta.
        Uno = 1 { a: u32, b: Vec<(u8, u8)> },
        #[doc = \"x\"]
        Dos = 2 {},
        Marco = 60 { s: String },
    }
}
wire_unit_enum! {
    pub enum B { X = 0, Y = 1, Z = 0x2 }
}
";

    #[test]
    fn lee_variantes_y_rangos() {
        let (e, err) = leer(BUENO);
        assert!(err.is_empty(), "{err:?}");
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].nombre, "A");
        assert_eq!(e[0].variantes.iter().map(|v| (v.0.as_str(), v.1)).collect::<Vec<_>>(), [("Uno", 1), ("Dos", 2), ("Marco", 60)]);
        assert_eq!(e[0].rangos.len(), 2);
        assert_eq!(e[1].variantes.iter().map(|v| v.1).collect::<Vec<_>>(), [0, 1, 2]);
        assert!(comprobar(BUENO).is_empty());
    }

    #[test]
    fn detecta_choques() {
        let t = BUENO.replace("Dos = 2", "Dos = 1");
        let p = comprobar(&t);
        assert_eq!(p.len(), 1);
        assert!(p[0].1.contains("la etiqueta 1 de `Dos` ya la usa `Uno`"), "{p:?}");
    }

    #[test]
    fn detecta_fuera_de_rango_y_solapes() {
        let t = BUENO.replace("Marco = 60", "Marco = 50");
        assert!(comprobar(&t)[0].1.contains("no esta en ningun rango"));
        let t = BUENO.replace("rango 60..=89", "rango 40..=89");
        assert!(comprobar(&t)[0].1.contains("se solapa"));
        let t = BUENO.replace("rango 60..=89: marcos", "rango 60-89 marcos");
        assert!(comprobar(&t)[0].1.contains("mal escrito"));
    }

    #[test]
    fn enum_grande_sin_rangos() {
        let variantes: String = (1..=21).map(|i| format!("    V{i} = {i} {{}},\n")).collect();
        let t = format!("wire_enum! {{\n    pub enum G {{\n{variantes}    }}\n}}\n");
        let p = comprobar(&t);
        assert_eq!(p.len(), 1);
        assert!(p[0].1.contains("21 variantes sin rangos"));
    }

    #[test]
    fn protocolo_real_sin_problemas() {
        let raiz = crate::proceso::raiz();
        for f in ["crates/protocol/src/msg.rs", "crates/protocol/src/types.rs", "crates/protocol/src/media.rs"] {
            let t = std::fs::read_to_string(raiz.join(f)).unwrap();
            let (e, _) = leer(&t);
            assert!(!e.is_empty(), "{f}");
            assert!(comprobar(&t).is_empty(), "{f}: {:?}", comprobar(&t));
        }
        let (e, _) = leer(&std::fs::read_to_string(raiz.join("crates/protocol/src/msg.rs")).unwrap());
        assert!(e.iter().all(|e| !e.rangos.is_empty()), "los mensajes declaran sus rangos");
        assert!(e.iter().map(|e| e.variantes.len()).sum::<usize>() > 80);
    }
}
