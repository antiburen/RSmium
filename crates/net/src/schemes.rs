//! Esquemas sin red: `data:` (Fetch, "data: URL processor") y `file:`.

use crate::error::NetError;
use rsm_url::Url;
use std::path::PathBuf;

/// Resultado de procesar una URL `data:`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataUrl {
    pub mime: String,
    pub body: Vec<u8>,
}

fn trim_ascii_ws(s: &str) -> &str {
    s.trim_matches(|c: char| matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' '))
}

/// Analiza una URL `data:`. `None` si no es valida.
pub fn parse_data_url(url: &Url) -> Option<DataUrl> {
    if url.scheme() != "data" {
        return None;
    }
    let s = url.without_fragment();
    let input = s.as_str().strip_prefix("data:")?;
    let comma = input.find(',')?;
    let mut mime = trim_ascii_ws(&input[..comma]).to_string();
    let mut body = rsm_url::percent::percent_decode(&input.as_bytes()[comma + 1..]);
    // `;base64` al final (sin distinguir mayusculas, espacios permitidos antes de "base64").
    let lower = mime.to_ascii_lowercase();
    if let Some(semi) = lower.rfind(';')
        && trim_ascii_ws(&lower[semi + 1..]) == "base64"
    {
        body = rsm_codec::base64::decode_forgiving(&body)?;
        mime.truncate(semi);
    }
    let mut mime = trim_ascii_ws(&mime).to_string();
    if mime.starts_with(';') {
        mime.insert_str(0, "text/plain");
    }
    if crate::policy::mime_essence(Some(&mime)).is_none() {
        mime = "text/plain;charset=US-ASCII".into();
    }
    Some(DataUrl { mime, body })
}

/// Ruta local de una URL `file:`. Solo hosts vacios o `localhost`.
pub fn file_path(url: &Url) -> Result<PathBuf, NetError> {
    if url.scheme() != "file" {
        return Err(NetError::InvalidUrl);
    }
    match url.host_str() {
        None | Some("") | Some("localhost") => {}
        Some(_) => return Err(NetError::UnsupportedScheme("file: con host remoto".into())),
    }
    let decoded = rsm_url::percent::percent_decode(url.path().as_bytes());
    let path = String::from_utf8(decoded).map_err(|_| NetError::InvalidUrl)?;
    if path.contains('\0') {
        return Err(NetError::InvalidUrl);
    }
    // "/C:/dir/f" -> "C:/dir/f"
    let p = path.strip_prefix('/').unwrap_or(&path);
    let b = p.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && (b[1] == b':' || b[1] == b'|') {
        let mut s = p.to_string();
        s.replace_range(1..2, ":");
        return Ok(PathBuf::from(s.replace('/', "\\")));
    }
    Err(NetError::InvalidUrl)
}

/// Tipo MIME por extension para archivos locales.
pub fn mime_for_path(p: &std::path::Path) -> &'static str {
    let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html",
        "xhtml" => "application/xhtml+xml",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "txt" | "log" | "md" => "text/plain",
        "xml" => "text/xml",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "pdf" => "application/pdf",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

fn html_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '&' => o.push_str("&amp;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c => o.push(c),
        }
    }
    o
}

/// Entradas maximas en un listado de directorio.
const MAX_LISTING: usize = 10_000;

/// Listado HTML de un directorio local.
pub fn directory_listing(dir: &std::path::Path, url: &Url) -> Result<Vec<u8>, NetError> {
    let rd = std::fs::read_dir(dir).map_err(|e| NetError::Io(e.kind()))?;
    let mut entries: Vec<(String, bool)> =
        rd.flatten().take(MAX_LISTING).map(|e| (e.file_name().to_string_lossy().to_string(), e.file_type().map(|t| t.is_dir()).unwrap_or(false))).collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    let title = html_escape(&String::from_utf8_lossy(&rsm_url::percent::percent_decode(url.path().as_bytes())));
    let mut out = format!("<!DOCTYPE html><meta charset=\"utf-8\"><title>{title}</title><h1>{title}</h1><ul>");
    out.push_str("<li><a href=\"../\">..</a></li>");
    for (name, is_dir) in entries {
        let href = rsm_url::percent::percent_encode(name.as_bytes(), rsm_url::percent::COMPONENT);
        let slash = if is_dir { "/" } else { "" };
        out.push_str(&format!("<li><a href=\"{href}{slash}\">{}{slash}</a></li>", html_escape(&name)));
    }
    out.push_str("</ul>");
    Ok(out.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Option<DataUrl> {
        parse_data_url(&Url::parse(s).unwrap())
    }

    #[test]
    fn data_urls() {
        assert_eq!(d("data:,hola%20mundo").unwrap(), DataUrl { mime: "text/plain;charset=US-ASCII".into(), body: b"hola mundo".to_vec() });
        assert_eq!(d("data:text/html;base64,PGI+eDwvYj4=").unwrap().body, b"<b>x</b>");
        assert_eq!(d("data:text/html;base64,PGI+eDwvYj4=").unwrap().mime, "text/html");
        assert_eq!(d("data:;charset=utf-8,x").unwrap().mime, "text/plain;charset=utf-8");
        assert_eq!(d("data:text/plain ; BASE64 ,eA==").unwrap().body, b"x");
        assert!(d("data:text/plain;base64,%%%").is_none());
        assert!(d("data:nocomma").is_none());
        assert_eq!(d("data:image/png,a#frag").unwrap().body, b"a");
    }

    #[test]
    fn file_paths() {
        let p = file_path(&Url::parse("file:///C:/dir/a%20b.txt").unwrap()).unwrap();
        assert_eq!(p, PathBuf::from("C:\\dir\\a b.txt"));
        assert!(file_path(&Url::parse("file://server/share/x").unwrap()).is_err());
        assert_eq!(mime_for_path(&p), "text/plain");
        assert_eq!(mime_for_path(std::path::Path::new("C:\\x\\foto.AVIF")), "image/avif");
    }
}
