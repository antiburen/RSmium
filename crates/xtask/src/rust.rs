//! Analisis lexico minimo de Rust: separar el codigo de comentarios y literales.

/// Devuelve el codigo con los comentarios y el contenido de cadenas y caracteres cambiados por
/// espacios. Conserva los saltos de linea (y, por tanto, los numeros de linea) y las comillas.
pub fn solo_codigo(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    let blanco = |c: u8| if c == b'\n' { b'\n' } else { b' ' };
    while i < b.len() {
        let c = b[i];
        // Comentario de linea.
        if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                out.push(b' ');
                i += 1;
            }
            continue;
        }
        // Comentario de bloque, anidable.
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let mut prof = 0usize;
            while i < b.len() {
                if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
                    prof += 1;
                    out.extend_from_slice(b"  ");
                    i += 2;
                } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
                    prof -= 1;
                    out.extend_from_slice(b"  ");
                    i += 2;
                    if prof == 0 {
                        break;
                    }
                } else {
                    out.push(blanco(b[i]));
                    i += 1;
                }
            }
            continue;
        }
        // Cadenas crudas: r"...", r#"..."#, br"...", cr#"..."#.
        if (c == b'r' || ((c == b'b' || c == b'c') && b.get(i + 1) == Some(&b'r'))) && !ident_antes(b, i) {
            let ini = if c == b'r' { i + 1 } else { i + 2 };
            let mut j = ini;
            while b.get(j) == Some(&b'#') {
                j += 1;
            }
            if b.get(j) == Some(&b'"') {
                let almohadillas = j - ini;
                out.extend_from_slice(&b[i..=j]);
                i = j + 1;
                while i < b.len() {
                    if b[i] == b'"' && b[i + 1..].iter().take(almohadillas).filter(|&&x| x == b'#').count() == almohadillas && b.len() >= i + 1 + almohadillas {
                        out.push(b'"');
                        out.extend(std::iter::repeat_n(b'#', almohadillas));
                        i += 1 + almohadillas;
                        break;
                    }
                    out.push(blanco(b[i]));
                    i += 1;
                }
                continue;
            }
        }
        // Cadenas normales (tambien b"..." y c"...", cuyo prefijo ya se copio).
        if c == b'"' {
            out.push(b'"');
            i += 1;
            while i < b.len() {
                if b[i] == b'\\' && i + 1 < b.len() {
                    out.push(b' ');
                    out.push(blanco(b[i + 1]));
                    i += 2;
                } else if b[i] == b'"' {
                    out.push(b'"');
                    i += 1;
                    break;
                } else {
                    out.push(blanco(b[i]));
                    i += 1;
                }
            }
            continue;
        }
        // Caracteres ('a', '\n', '\u{..}') frente a tiempos de vida ('a).
        if c == b'\'' {
            if let Some(fin) = fin_caracter(b, i) {
                out.push(b'\'');
                out.extend(std::iter::repeat_n(b' ', fin - i - 1));
                out.push(b'\'');
                i = fin + 1;
                continue;
            }
            out.push(c);
            i += 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

fn ident_antes(b: &[u8], i: usize) -> bool {
    i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_')
}

/// Si en `i` empieza un literal de caracter, la posicion de su comilla de cierre.
fn fin_caracter(b: &[u8], i: usize) -> Option<usize> {
    let s = b.get(i + 1)?;
    if *s == b'\\' {
        // Escape: buscar la comilla de cierre cerca.
        let mut j = i + 2;
        while j < b.len() && j < i + 14 {
            if b[j] == b'\'' && j > i + 2 {
                return Some(j);
            }
            j += 1;
        }
        return None;
    }
    // Un caracter (posiblemente de varios bytes) y la comilla.
    let largo = match *s {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    };
    if b.get(i + 1 + largo) == Some(&b'\'') && *s != b'\'' { Some(i + 1 + largo) } else { None }
}

/// Posiciones (en bytes) de la palabra `palabra` como identificador completo en `codigo`.
pub fn palabras<'a>(codigo: &'a str, palabra: &'a str) -> impl Iterator<Item = usize> + 'a {
    let b = codigo.as_bytes();
    codigo.match_indices(palabra).map(|(i, _)| i).filter(move |&i| {
        let antes = i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let fin = i + palabra.len();
        let despues = fin < b.len() && (b[fin].is_ascii_alphanumeric() || b[fin] == b'_');
        !antes && !despues
    })
}

/// Numero de linea (desde 1) de una posicion.
pub fn linea_de(texto: &str, pos: usize) -> usize {
    texto.as_bytes()[..pos.min(texto.len())].iter().filter(|&&c| c == b'\n').count() + 1
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn quita_comentarios_y_cadenas() {
        let src = "let a = \"unsafe { }\"; // unsafe\n/* unsafe /* anidado */ unsafe */ unsafe { x }\nlet c = 'u'; fn f<'a>(x: &'a str) {}\nlet r = r#\"unsafe \"# ; let e = '\\'';";
        let c = solo_codigo(src);
        assert_eq!(c.lines().count(), src.lines().count());
        assert_eq!(palabras(&c, "unsafe").count(), 1);
        assert_eq!(linea_de(&c, palabras(&c, "unsafe").next().unwrap()), 2);
        assert!(c.contains("fn f<'a>(x: &'a str)"));
        assert!(c.contains("let e = '  ';"));
    }

    #[test]
    fn identificadores_completos() {
        let c = solo_codigo("#![deny(unsafe_code)] let unsafe_x = 1; unsafe fn g() {}");
        assert_eq!(palabras(&c, "unsafe").count(), 1);
    }

    #[test]
    fn entrada_cortada_no_falla() {
        for s in ["\"sin cerrar", "/* sin cerrar", "r#\"x", "'", "'\\", "br", "b'"] {
            let _ = solo_codigo(s);
        }
    }
}
