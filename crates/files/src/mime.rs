//! El tipo de un archivo por su extension, como `File.type` en Chrome.

/// Extension (en minusculas) y tipo.
const TYPES: &[(&str, &str)] = &[
    ("7z", "application/x-7z-compressed"),
    ("aac", "audio/aac"),
    ("apk", "application/vnd.android.package-archive"),
    ("avi", "video/x-msvideo"),
    ("avif", "image/avif"),
    ("bmp", "image/bmp"),
    ("css", "text/css"),
    ("csv", "text/csv"),
    ("doc", "application/msword"),
    ("docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    ("epub", "application/epub+zip"),
    ("exe", "application/x-msdownload"),
    ("flac", "audio/flac"),
    ("gif", "image/gif"),
    ("gz", "application/gzip"),
    ("heic", "image/heic"),
    ("heif", "image/heif"),
    ("htm", "text/html"),
    ("html", "text/html"),
    ("ico", "image/x-icon"),
    ("jpeg", "image/jpeg"),
    ("jpg", "image/jpeg"),
    ("js", "text/javascript"),
    ("json", "application/json"),
    ("m4a", "audio/x-m4a"),
    ("m4v", "video/x-m4v"),
    ("md", "text/markdown"),
    ("mjs", "text/javascript"),
    ("mkv", "video/x-matroska"),
    ("mov", "video/quicktime"),
    ("mp3", "audio/mpeg"),
    ("mp4", "video/mp4"),
    ("odp", "application/vnd.oasis.opendocument.presentation"),
    ("ods", "application/vnd.oasis.opendocument.spreadsheet"),
    ("odt", "application/vnd.oasis.opendocument.text"),
    ("oga", "audio/ogg"),
    ("ogg", "audio/ogg"),
    ("ogv", "video/ogg"),
    ("opus", "audio/ogg"),
    ("otf", "font/otf"),
    ("pdf", "application/pdf"),
    ("png", "image/png"),
    ("ppt", "application/vnd.ms-powerpoint"),
    ("pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
    ("rar", "application/vnd.rar"),
    ("rtf", "application/rtf"),
    ("svg", "image/svg+xml"),
    ("tar", "application/x-tar"),
    ("tif", "image/tiff"),
    ("tiff", "image/tiff"),
    ("ttf", "font/ttf"),
    ("txt", "text/plain"),
    ("wasm", "application/wasm"),
    ("wav", "audio/wav"),
    ("webm", "video/webm"),
    ("webp", "image/webp"),
    ("woff", "font/woff"),
    ("woff2", "font/woff2"),
    ("xls", "application/vnd.ms-excel"),
    ("xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    ("xml", "text/xml"),
    ("zip", "application/x-zip-compressed"),
];

/// Las extensiones (sin punto) que admite el atributo `accept`: las que nombra y las de los tipos
/// que da (`image/*`, `application/pdf`). Vacio si no limita a ninguna conocida.
pub fn extensions(accept: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for token in accept.split(',').map(|t| t.trim().to_ascii_lowercase()) {
        if let Some(ext) = token.strip_prefix('.') {
            // Va a un filtro del dialogo: nada que sea un patron.
            if !ext.is_empty() && ext.len() <= 32 && ext.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) {
                out.push(ext.to_string());
            }
        } else if let Some(kind) = token.strip_suffix('*').filter(|k| k.ends_with('/') && k.len() > 1) {
            out.extend(TYPES.iter().filter(|(_, t)| t.starts_with(kind)).map(|(e, _)| e.to_string()));
        } else if token.contains('/') {
            out.extend(TYPES.iter().filter(|(_, t)| *t == token).map(|(e, _)| e.to_string()));
        }
        if out.len() > 200 {
            break;
        }
    }
    out.sort();
    out.dedup();
    out.truncate(200);
    out
}

/// El tipo de `name`; vacio si no se conoce.
pub fn mime(name: &str) -> &'static str {
    let Some((_, ext)) = name.rsplit_once('.') else { return "" };
    TYPES.iter().find(|(e, _)| e.eq_ignore_ascii_case(ext)).map_or("", |(_, t)| t)
}
