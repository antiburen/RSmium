//! Descargas: nombre saneado, archivo temporal, Mark of the Web y nada se abre solo.

use std::path::{Path, PathBuf};

/// Longitud maxima del nombre (sin carpeta).
const MAX_NAME: usize = 150;
/// Extension del archivo mientras se descarga.
pub const PARTIAL_EXT: &str = "rsmdescarga";

const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7",
    "LPT8", "LPT9", "CONIN$", "CONOUT$", "CLOCK$",
];

/// Extensiones que se ejecutan o se interpretan al abrirlas: se renombran a `.download` para
/// que un doble clic accidental no las ejecute sin que el usuario lo decida.
const DANGEROUS: &[&str] = &[
    "exe",
    "com",
    "scr",
    "pif",
    "bat",
    "cmd",
    "msi",
    "msp",
    "msix",
    "appx",
    "ps1",
    "psm1",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "hta",
    "cpl",
    "lnk",
    "url",
    "reg",
    "inf",
    "jar",
    "scf",
    "application",
    "gadget",
    "settingcontent-ms",
    "library-ms",
    "search-ms",
    "chm",
    "dll",
    "sys",
    "iso",
    "img",
    "vhd",
    "vhdx",
];

/// Nombre de archivo propuesto por la respuesta: `Content-Disposition` o el ultimo segmento.
pub fn suggested_name(content_disposition: Option<&str>, url: &rsm_url::Url, mime: &str) -> String {
    let mut name = content_disposition.and_then(disposition_filename).unwrap_or_default();
    if name.trim().is_empty() {
        name = url.path_segments().and_then(|mut s| s.next_back().map(rsm_url::percent::percent_decode_str)).unwrap_or_default();
    }
    if name.trim().is_empty() {
        name = url.host_str().unwrap_or("descarga").to_string();
    }
    let mut n = sanitize(&name);
    if !n.contains('.') {
        let ext = match mime {
            "text/html" => "html",
            "text/plain" => "txt",
            "application/pdf" => "pdf",
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "application/zip" => "zip",
            "application/json" => "json",
            _ => "",
        };
        if !ext.is_empty() {
            n = format!("{n}.{ext}");
        }
    }
    n
}

/// `filename*=UTF-8''...` o `filename="..."`.
pub fn disposition_filename(v: &str) -> Option<String> {
    let mut plain = None;
    for part in v.split(';') {
        let part = part.trim();
        let Some((k, val)) = part.split_once('=') else { continue };
        let k = k.trim().to_ascii_lowercase();
        let val = val.trim();
        if k == "filename*" {
            let rest = val.strip_prefix("UTF-8''").or_else(|| val.strip_prefix("utf-8''"))?;
            return Some(rsm_url::percent::percent_decode_str(rest));
        }
        if k == "filename" {
            plain = Some(val.trim_matches('"').to_string());
        }
    }
    plain
}

pub fn is_attachment(v: &str) -> bool {
    v.split(';').next().is_some_and(|t| t.trim().eq_ignore_ascii_case("attachment"))
}

/// Nombre seguro para Windows: sin rutas, caracteres prohibidos, nombres reservados ni
/// puntos o espacios finales, con longitud acotada y extensiones peligrosas neutralizadas.
pub fn sanitize(name: &str) -> String {
    // Solo el ultimo componente (por si trae rutas).
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut s: String =
        base.chars()
            .map(|c| {
                if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\u{202E}' | '\u{202D}' | '\u{200E}' | '\u{200F}') { '_' } else { c }
            })
            .collect();
    s = s.trim().trim_end_matches(['.', ' ']).trim_start_matches('.').to_string();
    if s.is_empty() {
        s = "descarga".into();
    }
    let (stem, ext) = match s.rfind('.') {
        Some(i) if i > 0 => (s[..i].to_string(), s[i + 1..].to_string()),
        _ => (s.clone(), String::new()),
    };
    let stem_upper = stem.split('.').next().unwrap_or("").to_ascii_uppercase();
    let stem = if RESERVED.contains(&stem_upper.as_str()) { format!("_{stem}") } else { stem };
    let mut ext = ext.chars().take(16).collect::<String>();
    if DANGEROUS.contains(&ext.to_ascii_lowercase().as_str()) {
        ext = format!("{ext}.download");
    }
    let room = if ext.is_empty() { MAX_NAME } else { MAX_NAME.saturating_sub(ext.chars().count() + 1) };
    let stem: String = stem.chars().take(room).collect();
    if ext.is_empty() { stem } else { format!("{stem}.{ext}") }
}

/// Ruta libre en `dir`: `nombre (1).ext`, `nombre (2).ext`...
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if !p.exists() && !partial(&p).exists() {
        return p;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for i in 1..10_000 {
        let p = dir.join(format!("{stem} ({i}){ext}"));
        if !p.exists() && !partial(&p).exists() {
            return p;
        }
    }
    dir.join(format!("{stem} ({}){ext}", crate::profile::now()))
}

pub fn partial(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_os_string();
    s.push(".");
    s.push(PARTIAL_EXT);
    PathBuf::from(s)
}

/// Marca el archivo como descargado de Internet (zona 3). No se guarda la URL de origen.
pub fn mark_of_the_web(p: &Path) -> std::io::Result<()> {
    let mut s = p.as_os_str().to_os_string();
    s.push(":Zone.Identifier");
    std::fs::write(PathBuf::from(s), b"[ZoneTransfer]\r\nZoneId=3\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_names() {
        assert_eq!(sanitize("..\\..\\Windows\\system32\\evil.exe"), "evil.exe.download");
        assert_eq!(sanitize("CON.txt"), "_CON.txt");
        assert_eq!(sanitize("a<b>c:d.pdf. . "), "a_b_c_d.pdf");
        assert_eq!(sanitize("factura\u{202E}fdp.exe"), "factura_fdp.exe.download");
        assert_eq!(sanitize("..."), "descarga");
        assert_eq!(sanitize(&"x".repeat(400)).chars().count(), 150);
        assert_eq!(disposition_filename("attachment; filename=\"a b.zip\""), Some("a b.zip".into()));
        assert_eq!(disposition_filename("attachment; filename*=UTF-8''%C3%B1.txt; filename=\"n.txt\""), Some("ñ.txt".into()));
        let u = rsm_url::Url::parse("https://e.example/dir/informe%20final.pdf?x=1").unwrap();
        assert_eq!(suggested_name(None, &u, "application/pdf"), "informe final.pdf");
    }

    #[test]
    fn unique_and_motw() {
        let d = std::env::temp_dir().join(format!("rsm-descargas-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = unique_path(&d, "a.txt");
        std::fs::write(&p, b"1").unwrap();
        assert_eq!(unique_path(&d, "a.txt").file_name().unwrap(), "a (1).txt");
        mark_of_the_web(&p).unwrap();
        let mut ads = p.as_os_str().to_os_string();
        ads.push(":Zone.Identifier");
        assert!(std::fs::read_to_string(PathBuf::from(ads)).unwrap().contains("ZoneId=3"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
