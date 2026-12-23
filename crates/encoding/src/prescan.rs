//! Prescan del HTML Standard ("prescan a byte stream to determine its encoding").

use crate::{Encoding, is_ascii_ws};

/// Busca una declaracion `<meta>` de codificacion en los bytes dados (quien llama pasa como
/// mucho los primeros 1024). Coste lineal.
pub fn prescan(bytes: &[u8]) -> Option<Encoding> {
    let mut p = Prescan { b: bytes, pos: 0 };
    p.run().map(|e| match e {
        Encoding::Utf16Le | Encoding::Utf16Be => Encoding::Utf8,
        Encoding::XUserDefined => Encoding::Windows1252,
        e => e,
    })
}

struct Prescan<'a> {
    b: &'a [u8],
    pos: usize,
}

/// Estado del charset durante el analisis de un `<meta>`.
enum Charset {
    Unset,
    Failure,
    Found(Encoding),
}

impl Prescan<'_> {
    fn at(&self, i: usize) -> Option<u8> {
        self.b.get(i).copied()
    }

    fn starts_with_ci(&self, pat: &[u8]) -> bool {
        self.b.len() >= self.pos + pat.len() && self.b[self.pos..self.pos + pat.len()].eq_ignore_ascii_case(pat)
    }

    fn run(&mut self) -> Option<Encoding> {
        while self.pos < self.b.len() {
            if self.starts_with_ci(b"<!--") {
                // El final es un '>' precedido de "--", que puede solaparse con "<!--".
                let mut i = self.pos + 2;
                loop {
                    let c = self.at(i + 2)?;
                    if c == b'>' && self.b[i] == b'-' && self.b[i + 1] == b'-' {
                        self.pos = i + 2;
                        break;
                    }
                    i += 1;
                }
            } else if self.starts_with_ci(b"<meta") && matches!(self.at(self.pos + 5), Some(b'\t' | b'\n' | 0x0C | b'\r' | b' ' | b'/')) {
                self.pos += 6;
                if let Some(enc) = self.meta()? {
                    return Some(enc);
                }
            } else if self.at(self.pos) == Some(b'<')
                && (self.at(self.pos + 1).is_some_and(|c| c.is_ascii_alphabetic())
                    || (self.at(self.pos + 1) == Some(b'/') && self.at(self.pos + 2).is_some_and(|c| c.is_ascii_alphabetic())))
            {
                while !matches!(self.at(self.pos)?, b'\t' | b'\n' | 0x0C | b'\r' | b' ' | b'>') {
                    self.pos += 1;
                }
                while self.attribute()?.is_some() {}
            } else if self.at(self.pos) == Some(b'<') && matches!(self.at(self.pos + 1), Some(b'!' | b'/' | b'?')) {
                while self.at(self.pos)? != b'>' {
                    self.pos += 1;
                }
            }
            self.pos += 1;
        }
        None
    }

    /// Atributos de un `<meta>`. `None` = fin de la entrada (aborta); `Some(None)` = seguir.
    fn meta(&mut self) -> Option<Option<Encoding>> {
        let mut seen: Vec<Vec<u8>> = Vec::new();
        let mut got_pragma = false;
        let mut need_pragma: Option<bool> = None;
        let mut charset = Charset::Unset;
        while let Some((name, value)) = self.attribute()? {
            if seen.contains(&name) {
                continue;
            }
            match name.as_slice() {
                b"http-equiv" => {
                    if value == b"content-type" {
                        got_pragma = true;
                    }
                }
                b"content" => {
                    if matches!(charset, Charset::Unset)
                        && let Some(e) = charset_from_content(&value)
                    {
                        charset = Charset::Found(e);
                        need_pragma = Some(true);
                    }
                }
                b"charset" => {
                    charset = match Encoding::for_label(&value) {
                        Some(e) => Charset::Found(e),
                        None => Charset::Failure,
                    };
                    need_pragma = Some(false);
                }
                _ => {}
            }
            seen.push(name);
        }
        let Some(need) = need_pragma else { return Some(None) };
        if need && !got_pragma {
            return Some(None);
        }
        match charset {
            Charset::Found(e) => Some(Some(e)),
            _ => Some(None),
        }
    }

    /// "Get an attribute". `None` = fin de la entrada; `Some(None)` = no hay mas atributos.
    #[allow(clippy::type_complexity)]
    fn attribute(&mut self) -> Option<Option<(Vec<u8>, Vec<u8>)>> {
        while matches!(self.at(self.pos)?, b'\t' | b'\n' | 0x0C | b'\r' | b' ' | b'/') {
            self.pos += 1;
        }
        if self.at(self.pos)? == b'>' {
            return Some(None);
        }
        let mut name = Vec::new();
        let mut value = Vec::new();
        // Nombre.
        loop {
            let c = self.at(self.pos)?;
            match c {
                b'=' if !name.is_empty() => {
                    self.pos += 1;
                    break;
                }
                b'\t' | b'\n' | 0x0C | b'\r' | b' ' => {
                    while is_ascii_ws(self.at(self.pos)?) {
                        self.pos += 1;
                    }
                    if self.at(self.pos)? != b'=' {
                        return Some(Some((name, value)));
                    }
                    self.pos += 1;
                    break;
                }
                b'/' | b'>' => return Some(Some((name, value))),
                _ => name.push(c.to_ascii_lowercase()),
            }
            self.pos += 1;
        }
        // Valor.
        while is_ascii_ws(self.at(self.pos)?) {
            self.pos += 1;
        }
        let c = self.at(self.pos)?;
        if c == b'"' || c == b'\'' {
            loop {
                self.pos += 1;
                let d = self.at(self.pos)?;
                if d == c {
                    self.pos += 1;
                    return Some(Some((name, value)));
                }
                value.push(d.to_ascii_lowercase());
            }
        }
        if c == b'>' {
            return Some(Some((name, value)));
        }
        value.push(c.to_ascii_lowercase());
        self.pos += 1;
        loop {
            let d = self.at(self.pos)?;
            if is_ascii_ws(d) || d == b'>' {
                return Some(Some((name, value)));
            }
            value.push(d.to_ascii_lowercase());
            self.pos += 1;
        }
    }
}

/// "Extracting a character encoding from a meta element" sobre el valor de `content`.
fn charset_from_content(s: &[u8]) -> Option<Encoding> {
    let mut pos = 0;
    loop {
        let rel = s[pos..].windows(7).position(|w| w.eq_ignore_ascii_case(b"charset"))?;
        pos += rel + 7;
        while s.get(pos).is_some_and(|&b| is_ascii_ws(b)) {
            pos += 1;
        }
        if s.get(pos) != Some(&b'=') {
            continue;
        }
        pos += 1;
        while s.get(pos).is_some_and(|&b| is_ascii_ws(b)) {
            pos += 1;
        }
        let c = *s.get(pos)?;
        if c == b'"' || c == b'\'' {
            let rest = &s[pos + 1..];
            let end = rest.iter().position(|&b| b == c)?;
            return Encoding::for_label(&rest[..end]);
        }
        let rest = &s[pos..];
        let end = rest.iter().position(|&b| is_ascii_ws(b) || b == b';').unwrap_or(rest.len());
        return Encoding::for_label(&rest[..end]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prescan_meta() {
        assert_eq!(prescan(b"<meta charset=utf-8>"), Some(Encoding::Utf8));
        assert_eq!(prescan(b"<META CHARSET='ISO-8859-2'>"), Some(Encoding::Iso8859_2));
        assert_eq!(prescan(b"<meta charset=\"koi8-r\">"), Some(Encoding::Koi8R));
        assert_eq!(prescan(b"<meta/charset=latin1>"), Some(Encoding::Windows1252));
        assert_eq!(prescan(b"<meta http-equiv=\"Content-Type\" content=\"text/html; charset=windows-1251\">"), Some(Encoding::Windows1251));
        assert_eq!(prescan(b"<meta content='text/html; charset=\"iso-8859-7\"' http-equiv=content-type>"), Some(Encoding::Iso8859_7));
        // content sin http-equiv no cuenta.
        assert_eq!(prescan(b"<meta content=\"text/html; charset=koi8-r\">"), None);
        // Comentarios y otras etiquetas se saltan.
        assert_eq!(prescan(b"<!-- <meta charset=koi8-r> --><meta charset=utf-8>"), Some(Encoding::Utf8));
        assert_eq!(prescan(b"<!--><meta charset=koi8-r>"), Some(Encoding::Koi8R));
        assert_eq!(prescan(b"<div title='<meta charset=koi8-r>'><meta charset=iso-8859-5>"), Some(Encoding::Iso8859_5));
        assert_eq!(prescan(b"<!doctype html><?x <meta charset=koi8-r>?><meta charset=utf8>"), Some(Encoding::Utf8));
        assert_eq!(prescan(b"<!doctype html><title>x</title><meta charset=utf8>"), Some(Encoding::Utf8));
        // Correcciones del estandar.
        assert_eq!(prescan(b"<meta charset=utf-16le>"), Some(Encoding::Utf8));
        assert_eq!(prescan(b"<meta charset=x-user-defined>"), Some(Encoding::Windows1252));
        // Etiqueta desconocida: fallo, y el content posterior se ignora.
        assert_eq!(prescan(b"<meta charset=bogus content='text/html;charset=koi8-r' http-equiv=content-type>"), None);
        // Atributo duplicado: gana el primero.
        assert_eq!(prescan(b"<meta charset=koi8-r charset=utf-8>"), Some(Encoding::Koi8R));
        // Entrada truncada.
        assert_eq!(prescan(b"<meta charset=\"utf-8"), None);
        assert_eq!(prescan(b"<!-- <meta charset=utf-8>"), None);
        assert_eq!(prescan(b""), None);
        assert_eq!(prescan(b"<"), None);
        // El limite de 1024 lo aplica quien llama.
        let mut long = vec![b' '; 2000];
        long.extend_from_slice(b"<meta charset=koi8-r>");
        assert_eq!(prescan(&long[..1024]), None);
        assert_eq!(prescan(&long), Some(Encoding::Koi8R));
    }

    #[test]
    fn prescan_hostile_is_linear() {
        let input: Vec<u8> = b"<meta content=charsetcharsetcharset".repeat(30_000);
        // CPU de este hilo, no reloj: un equipo cargado no es un algoritmo cuadratico.
        let cpu = || rsm_sys::process::current_thread_cpu_time().unwrap();
        let t = cpu();
        let _ = prescan(&input);
        let junk = b"<a <b <!x <meta a=b ".repeat(50_000);
        let _ = prescan(&junk);
        assert!((cpu() - t).as_secs() < 5);
    }
}
