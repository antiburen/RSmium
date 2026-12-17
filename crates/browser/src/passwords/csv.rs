//! Exportar e importar contrasenas en CSV con el formato de Chrome (`name,url,username,password,note`).
//!
//! El archivo exportado NO va cifrado: quien lo tenga puede leer todas las contrasenas. La
//! interfaz lo advierte antes. Lo importado se trata como hostil: tamano, filas y campos acotados.

use super::store::{Credential, PasswordStore, display_origin};
use rsm_protocol::autofill::MAX_VALUE;
use rsm_url::Url;

/// Tamano maximo de un archivo que se importa.
pub const MAX_IMPORT_BYTES: usize = 16 << 20;
/// Filas maximas que se leen.
pub const MAX_ROWS: usize = 20_000;
const MAX_FIELDS_PER_ROW: usize = 16;

fn quote(s: &str) -> String {
    // Una celda que empieza por `=`, `+`, `-` o `@` la ejecutaria como formula una hoja de
    // calculo: se le antepone un apostrofo.
    let s = if s.starts_with(['=', '+', '-', '@']) { format!("'{s}") } else { s.to_string() };
    if s.contains([',', '"', '\n', '\r']) || s.starts_with(' ') || s.ends_with(' ') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

/// CSV de todas las credenciales.
pub fn export(creds: &[Credential]) -> String {
    let mut out = String::from("name,url,username,password,note\r\n");
    for c in creds {
        let name = display_origin(&c.origin);
        out.push_str(&format!("{},{},{},{},\r\n", quote(&name), quote(&format!("{}/", c.origin)), quote(&c.username), quote(&c.password)));
    }
    out
}

/// Filas de un CSV (RFC 4180, con comillas y saltos dentro de ellas). `None` si esta mal formado.
pub fn parse(text: &str) -> Option<Vec<Vec<String>>> {
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.trim_start_matches('\u{FEFF}').chars().peekable();
    let mut started = false;
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    cell.push('"');
                }
                '"' => quoted = false,
                _ => cell.push(c),
            }
            if cell.len() > 4 * MAX_VALUE {
                return None;
            }
            continue;
        }
        match c {
            '"' if cell.is_empty() => quoted = true,
            ',' => {
                row.push(std::mem::take(&mut cell));
                if row.len() > MAX_FIELDS_PER_ROW {
                    return None;
                }
            }
            '\r' => {}
            '\n' => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
                if rows.len() > MAX_ROWS {
                    return None;
                }
                started = false;
                continue;
            }
            _ => cell.push(c),
        }
        started = true;
        if cell.len() > 4 * MAX_VALUE {
            return None;
        }
    }
    if quoted {
        return None;
    }
    if started || !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    Some(rows)
}

/// Quita el apostrofo que [`quote`] antepone a lo que parece una formula.
fn unformula(s: &str) -> &str {
    match s.strip_prefix('\'') {
        Some(rest) if rest.starts_with(['=', '+', '-', '@']) => rest,
        _ => s,
    }
}

/// Resultado de una importacion.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Imported {
    pub added: usize,
    pub skipped: usize,
}

/// Importa un CSV de Chrome (u otro con columnas `url`, `username` y `password`). Solo se
/// aceptan direcciones `https://`. `None` si el archivo no sirve.
pub fn import(store: &mut PasswordStore, data: &[u8]) -> Option<Imported> {
    if data.len() > MAX_IMPORT_BYTES {
        return None;
    }
    let text = std::str::from_utf8(data).ok()?;
    let rows = parse(text)?;
    let (head, body) = rows.split_first()?;
    let col = |name: &str| head.iter().position(|h| h.trim().eq_ignore_ascii_case(name));
    let (url_c, user_c, pass_c) = (col("url").or(col("origin"))?, col("username").or(col("login")).or(col("user"))?, col("password")?);
    let mut r = Imported::default();
    for row in body {
        if row.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        let get = |i: usize| row.get(i).map(String::as_str).unwrap_or("");
        let ok = Url::parse(get(url_c).trim()).ok().map(|u| u.origin()).filter(|o| o.scheme() == Some("https"));
        let (user, pass) = (unformula(get(user_c)), unformula(get(pass_c)));
        match ok {
            Some(o) if store.upsert(&o, user, pass) => r.added += 1,
            _ => r.skipped += 1,
        }
    }
    Some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_with_hostile_cells() {
        let mut s = PasswordStore::memory();
        let o = Url::parse("https://example.org/").unwrap().origin();
        s.upsert(&o, "ana, \"la\" jefa", "=SUMA(A1)");
        s.upsert(&o, "luis", "lí\nnea");
        let text = export(s.all());
        assert!(text.contains("'=SUMA(A1)"), "sin formulas ejecutables");
        let mut t = PasswordStore::memory();
        assert_eq!(import(&mut t, text.as_bytes()), Some(Imported { added: 2, skipped: 0 }));
        let a = t.all().iter().find(|c| c.username.starts_with("ana")).unwrap();
        assert_eq!((a.username.as_str(), a.password.as_str()), ("ana, \"la\" jefa", "=SUMA(A1)"));
    }

    #[test]
    fn rejects_bad_input() {
        let mut s = PasswordStore::memory();
        let csv = "name,url,username,password\nx,http://example.org/,a,b\ny,javascript:alert(1),a,b\nz,https://ok.example/,a,\nw,https://ok.example/,a,c\n";
        assert_eq!(import(&mut s, csv.as_bytes()), Some(Imported { added: 1, skipped: 3 }));
        assert_eq!(import(&mut s, b"sin,cabecera\n1,2"), None);
        assert_eq!(import(&mut s, b"url,username,password\n\"abierta,a,b"), None);
        assert_eq!(import(&mut s, &[0xFF, 0xFE, 0]), None);
        assert_eq!(import(&mut s, &vec![b'a'; MAX_IMPORT_BYTES + 1]), None);
        assert_eq!(parse("a,b\r\n\"c\"\"d\",e").unwrap(), vec![vec!["a", "b"], vec!["c\"d", "e"]]);
    }
}
