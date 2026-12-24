//! Opaque Response Blocking (ORB) para la ruta de los renderers (lo aplica el intermediario de
//! `rsm-host`): que una respuesta opaca (sin CORS,
//! de otro origen) solo llegue a un renderer si puede ser un subrecurso legitimo sin CORS (script,
//! hoja de estilo o imagen). Sigue el algoritmo de ORB (github.com/annevk/orb, en camino al Fetch
//! Standard) con el ultimo paso ("parsea como JavaScript y no como JSON") cambiado por un olfateo
//! acotado de los primeros bytes, como Chrome (ORB v0.1):
//!
//! - Por la cabecera: JavaScript, CSS y SVG pasan; la lista que nunca se olfatea, el audio y el
//!   video (el renderer nunca los necesita opacos: los medios van por `mediastream`), todo 206 y
//!   las codificaciones de contenido desconocidas se bloquean; con `nosniff`, HTML, JSON, XML y
//!   `text/plain` tambien.
//! - Por el cuerpo ya descomprimido, acumulado entre trozos hasta [`SNIFF_BYTES`]: UTF-16/32,
//!   audio o video se bloquean; una imagen pasa (con firma fuerte si el tipo dice HTML, JSON, XML o
//!   texto); lo que empieza por `<`, un valor JSON (en JSON), un objeto JSON, `/*-secure-` o un
//!   prefijo anti-XSSI se bloquea; y lo que en esos bytes no se puede decidir se bloquea en HTML,
//!   JSON, XML y `text/plain`.
//!
//! El destino de la peticion no interviene: lo elige el renderer. Riesgo aceptado (como Chrome):
//! un HTML que empieza por texto, JSONP y un prefijo reflejado por el servidor pasan.

/// Respuestas opacas que nunca se entregan a un renderer (como CORB): documentos de datos que
/// no pueden ser subrecursos legitimos sin CORS.
pub fn opaque_body_blocked(content_type: &str) -> bool {
    let m = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    m == "text/html"
        || m == "application/json"
        || m == "text/json"
        || m.ends_with("+json")
        || m == "text/xml"
        || m == "application/xml"
        || (m.ends_with("+xml") && m != "image/svg+xml")
}

/// El cuerpo de `h` se retiene: es opaca y de [`opaque_body_blocked`], o una redireccion opaca.
pub fn withheld(h: &crate::ResponseHead) -> bool {
    match h.response_type {
        crate::ResponseType::OpaqueRedirect => true,
        crate::ResponseType::Opaque => opaque_body_blocked(&h.headers.get("content-type").unwrap_or("").chars().take(1024).collect::<String>()),
        _ => false,
    }
}

/// Bytes del cuerpo que se miran como mucho.
pub const SNIFF_BYTES: usize = 1024;

/// Lo que dice la cabecera.
#[derive(Debug, PartialEq, Eq)]
pub enum Start {
    Allow,
    Block,
    /// Hay que mirar el cuerpo.
    Sniff(Orb),
}

/// Clase del tipo declarado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Sin tipo o con uno que no se puede analizar.
    None,
    Html,
    Xml,
    Json,
    Plain,
    Image,
    Other,
}

impl Kind {
    /// HTML, JSON, XML y `text/plain`: lo indeciso se bloquea y las imagenes necesitan firma fuerte.
    fn sensitive(self) -> bool {
        matches!(self, Kind::Html | Kind::Xml | Kind::Json | Kind::Plain)
    }
}

/// Estado del olfateo de una respuesta.
#[derive(Debug, PartialEq, Eq)]
pub struct Orb {
    kind: Kind,
    nosniff: bool,
    ok_status: bool,
    buf: Vec<u8>,
    /// Llego mas cuerpo del que se mira.
    truncated: bool,
}

/// Tipos que nunca se olfatean (lista de ORB).
const NEVER_SNIFFED: &[&str] = &[
    "application/dash+xml",
    "application/gzip",
    "application/msexcel",
    "application/mspowerpoint",
    "application/msword",
    "application/msword-template",
    "application/pdf",
    "application/vnd.apple.mpegurl",
    "application/vnd.ces-quickpoint",
    "application/vnd.ces-quicksheet",
    "application/vnd.ces-quickword",
    "application/vnd.ms-excel",
    "application/vnd.ms-excel.sheet.macroenabled.12",
    "application/vnd.ms-powerpoint",
    "application/vnd.ms-powerpoint.presentation.macroenabled.12",
    "application/vnd.ms-word",
    "application/vnd.ms-word.document.12",
    "application/vnd.ms-word.document.macroenabled.12",
    "application/vnd.msword",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "application/vnd.openxmlformats-officedocument.presentationml.template",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.template",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.template",
    "application/vnd.presentation-openxml",
    "application/vnd.presentation-openxmlm",
    "application/vnd.spreadsheet-openxml",
    "application/vnd.wordprocessing-openxml",
    "application/x-gzip",
    "application/x-protobuf",
    "application/x-protobuffer",
    "application/zip",
    "audio/mpegurl",
    "multipart/byteranges",
    "multipart/signed",
    "text/event-stream",
    "text/csv",
    "text/vtt",
];

/// Esencia de `Content-Type` si es un tipo MIME valido (`tipo/subtipo` con caracteres de token).
fn essence(ct: Option<&str>) -> Option<String> {
    let e = ct?.split(';').next()?.trim().to_ascii_lowercase();
    let (t, s) = e.split_once('/')?;
    let token = |x: &str| !x.is_empty() && x.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
    (token(t) && token(s)).then_some(e)
}

/// Decision por la cabecera de una respuesta opaca.
pub fn start(status: u16, headers: &crate::Headers) -> Start {
    // Un cuerpo con una codificacion que no se deshace no se puede olfatear.
    let known = |c: &str| matches!(c.trim().to_ascii_lowercase().as_str(), "" | "identity" | "gzip" | "x-gzip" | "deflate" | "br");
    if !headers.get_list("content-encoding").iter().all(|c| known(c)) {
        return Start::Block;
    }
    // Las respuestas parciales opacas no son para un renderer (los medios van por otra ruta).
    if status == 206 {
        return Start::Block;
    }
    // Texto en UTF-16 o UTF-32: los olfateos de bytes no lo ven (un JSON seria `{\0"\0...`).
    let wide = headers.get("content-type").is_some_and(|ct| {
        ct.split(';').skip(1).filter_map(|p| p.split_once('=')).any(|(k, v)| {
            let v = v.trim().trim_matches('"').to_ascii_lowercase();
            k.trim().eq_ignore_ascii_case("charset")
                && (v.starts_with("utf-16")
                    || v.starts_with("utf-32")
                    || v.starts_with("utf16")
                    || v.starts_with("utf32")
                    || v.starts_with("ucs-")
                    || matches!(v.as_str(), "unicode" | "csunicode" | "iso-10646-ucs-2" | "unicodefeff" | "unicodefffe"))
        })
    });
    if wide {
        return Start::Block;
    }
    let nosniff = headers.get_list("x-content-type-options").first().is_some_and(|v| v.trim().eq_ignore_ascii_case("nosniff"));
    let kind = match essence(headers.get("content-type")) {
        None => Kind::None,
        Some(m) => {
            if crate::policy::is_javascript_mime(&m) || m == "text/css" || m == "image/svg+xml" {
                return Start::Allow;
            }
            if NEVER_SNIFFED.contains(&m.as_str()) || m.starts_with("audio/") || m.starts_with("video/") || m == "application/ogg" {
                return Start::Block;
            }
            let kind = if m == "text/html" {
                Kind::Html
            } else if m == "text/xml" || m == "application/xml" || m.ends_with("+xml") {
                Kind::Xml
            } else if m == "application/json" || m == "text/json" || m.ends_with("+json") {
                Kind::Json
            } else if m == "text/plain" {
                Kind::Plain
            } else if m.starts_with("image/") {
                Kind::Image
            } else {
                Kind::Other
            };
            if nosniff && kind.sensitive() {
                return Start::Block;
            }
            kind
        }
    };
    Start::Sniff(Orb { kind, nosniff, ok_status: (200..=299).contains(&status), buf: Vec::new(), truncated: false })
}

/// Resultado de un analisis que puede quedarse sin bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tri {
    Yes,
    No,
    Unknown,
}

impl Orb {
    /// Anade un trozo del cuerpo. `Some` cuando ya hay bytes suficientes para decidir (`true`:
    /// se entrega).
    pub fn feed(&mut self, data: &[u8]) -> Option<bool> {
        let take = (SNIFF_BYTES - self.buf.len()).min(data.len());
        self.buf.extend_from_slice(&data[..take]);
        self.truncated |= take < data.len();
        (self.buf.len() >= SNIFF_BYTES).then(|| self.decide(false))
    }

    /// Fin del cuerpo: decide con lo que haya.
    pub fn finish(&mut self) -> bool {
        self.decide(true)
    }

    fn decide(&self, eof: bool) -> bool {
        let b = &self.buf[..self.buf.len().min(SNIFF_BYTES)];
        // Solo se conoce todo el cuerpo si termino dentro de lo que se mira; si no, lo que falta
        // cuenta como desconocido.
        let complete = eof && !self.truncated && self.buf.len() < SNIFF_BYTES;
        if b.starts_with(&[0xFE, 0xFF]) || b.starts_with(&[0xFF, 0xFE]) || b.starts_with(&[0, 0, 0xFE, 0xFF]) {
            return false;
        }
        if is_media(b) {
            return false;
        }
        match image(b) {
            Some(Strength::Strong) => return true,
            Some(Strength::Weak) if !self.kind.sensitive() => return true,
            _ => {}
        }
        // Un 0 en lo olfateado: binario o texto en UTF-16/32 sin BOM; nunca un script.
        if self.nosniff || !self.ok_status || self.kind == Kind::Image || b.contains(&0) {
            return false;
        }
        let text = b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b);
        let Some(first) = text.iter().position(|c| !c.is_ascii_whitespace()) else {
            // Solo blancos: indeciso en los tipos sensibles; en los demas no hay nada que filtrar.
            return !self.kind.sensitive();
        };
        let t = &text[first..];
        if t[0] == b'<' {
            return false;
        }
        // Binario declarado como HTML, JSON, XML o texto: no es un script; se bloquea.
        if self.kind.sensitive() && (t[0] < 0x20 || t[0] == 0x7F) {
            return false;
        }
        if self.kind == Kind::Json && (b"{[\"-0123456789".contains(&t[0]) || t.starts_with(b"/*-secure-") || json_literal(t, complete) != Tri::No) {
            return false;
        }
        for r in [xssi(t, complete), json_object(t, complete)] {
            match r {
                Tri::Yes => return false,
                // Sin bytes para decidir: se bloquea (en cualquier tipo, por prudencia).
                Tri::Unknown => return false,
                Tri::No => {}
            }
        }
        true
    }
}

/// Firma de audio o video (MIME Sniffing, "audio or video type pattern matching", con MP3 sin
/// ID3 y AAC en ADTS). La usa tambien la descarga de medios: una respuesta opaca solo se
/// decodifica si su comienzo pasa esta prueba.
pub fn is_media(b: &[u8]) -> bool {
    if let [0xFF, b1, b2, ..] = *b {
        let mp3 = b1 & 0xE0 == 0xE0 && (b1 >> 1) & 3 != 0 && b2 >> 4 != 0x0F && b2 >> 4 != 0 && (b2 >> 2) & 3 != 3;
        let adts = b1 & 0xF6 == 0xF0 && (b2 >> 2) & 0x0F < 13;
        if mp3 || adts {
            return true;
        }
    }
    let at = |i: usize, s: &[u8]| b.get(i..i + s.len()) == Some(s);
    if at(0, b"FORM") && at(8, b"AIFF") || at(0, b"ID3") || at(0, b"OggS\0") || at(0, b"MThd\0\0\0\x06") {
        return true;
    }
    if at(0, b"RIFF") && (at(8, b"AVI ") || at(8, b"WAVE")) {
        return true;
    }
    if b.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) || b.starts_with(b"fLaC") {
        return true;
    }
    // MP4 (caja `ftyp`) que no es una imagen AVIF o HEIF.
    if at(4, b"ftyp") && heif_brand(b).is_none() {
        let size = b.get(..4).map_or(0, |s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]) as usize);
        return size >= 8 && size % 4 == 0;
    }
    false
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Strength {
    Strong,
    Weak,
}

/// Marca mayor de una caja `ftyp` de imagen (AVIF, HEIC/HEIF).
fn heif_brand(b: &[u8]) -> Option<&[u8]> {
    if b.get(4..8) != Some(b"ftyp") {
        return None;
    }
    let brand = b.get(8..12)?;
    matches!(brand, b"avif" | b"avis" | b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1").then_some(brand)
}

/// Firma de imagen. Fuerte: no la tiene por casualidad un texto.
fn image(b: &[u8]) -> Option<Strength> {
    if b.starts_with(b"\x89PNG\r\n\x1A\n") || b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") || b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some(Strength::Strong);
    }
    if b.starts_with(b"RIFF") && b.get(8..14) == Some(b"WEBPVP") {
        return Some(Strength::Strong);
    }
    if heif_brand(b).is_some() || b.starts_with(&[0, 0, 0, 0x0C, b'J', b'X', b'L', b' ', 0x0D, 0x0A, 0x87, 0x0A]) {
        return Some(Strength::Strong);
    }
    if bmp(b) {
        return Some(Strength::Strong);
    }
    // Iconos y JPEG XL en bruto: firmas cortas.
    if (b.starts_with(&[0, 0, 1, 0]) || b.starts_with(&[0, 0, 2, 0])) && b.get(4..6).is_some_and(|n| n != [0, 0]) {
        return Some(Strength::Weak);
    }
    if b.starts_with(&[0xFF, 0x0A]) {
        return Some(Strength::Weak);
    }
    None
}

/// BMP con cabecera coherente: tamano de cabecera DIB conocido, reservados a cero y desplazamiento
/// de los pixeles dentro de lo razonable.
fn bmp(b: &[u8]) -> bool {
    if !b.starts_with(b"BM") || b.len() < 18 {
        return false;
    }
    let u32le = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let reserved = b[6..10] == [0, 0, 0, 0];
    let dib = u32le(14);
    let offset = u32le(10);
    reserved && matches!(dib, 12 | 16 | 40 | 52 | 56 | 64 | 108 | 124) && offset >= 14 + dib && offset < 1 << 24
}

/// Prefijos anti-XSSI (`)]}'`, `{}&&`, `for(;;);`, `while(1);`), con blancos entre sus piezas.
fn xssi(t: &[u8], complete: bool) -> Tri {
    const PREFIXES: &[&[&[u8]]] =
        &[&[b")", b"]", b"}", b"'"], &[b"{", b"}", b"&&"], &[b"for", b"(", b";", b";", b")", b";"], &[b"while", b"(", b"1", b")", b";"]];
    let mut out = Tri::No;
    for p in PREFIXES {
        match tokens(t, p, complete) {
            Tri::Yes => return Tri::Yes,
            Tri::Unknown => out = Tri::Unknown,
            Tri::No => {}
        }
    }
    out
}

fn tokens(t: &[u8], pieces: &[&[u8]], complete: bool) -> Tri {
    let mut i = 0;
    for piece in pieces {
        while t.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        for &c in *piece {
            match t.get(i) {
                None => return if complete { Tri::No } else { Tri::Unknown },
                Some(&x) if x == c => i += 1,
                Some(_) => return Tri::No,
            }
        }
    }
    Tri::Yes
}

/// `true`, `false` o `null` seguidos de algo que no continua un identificador (`trueValue(...)`,
/// `nullish()` o `fn123(...)` son JSONP legitimo).
fn json_literal(t: &[u8], complete: bool) -> Tri {
    for lit in [&b"true"[..], b"false", b"null"] {
        if t.starts_with(lit) {
            return match t.get(lit.len()) {
                None if complete => Tri::Yes,
                None => Tri::Unknown,
                Some(&c) if c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80 => Tri::No,
                Some(_) => Tri::Yes,
            };
        }
    }
    Tri::No
}

/// Objeto JSON: `{` y, tras blancos, `}` o una cadena (con escapes) seguida de `:`.
fn json_object(t: &[u8], complete: bool) -> Tri {
    let short = if complete { Tri::No } else { Tri::Unknown };
    if t.first() != Some(&b'{') {
        return Tri::No;
    }
    let mut i = 1;
    let skip = |i: &mut usize| {
        while t.get(*i).is_some_and(u8::is_ascii_whitespace) {
            *i += 1;
        }
    };
    skip(&mut i);
    match t.get(i) {
        None => return short,
        Some(b'}') => return Tri::Yes,
        Some(b'"') => i += 1,
        Some(_) => return Tri::No,
    }
    loop {
        match t.get(i) {
            None => return short,
            Some(b'\\') => i += 2,
            Some(b'"') => break,
            // Un salto de linea no puede ir dentro de una cadena JSON.
            Some(b'\n' | b'\r') => return Tri::No,
            Some(_) => i += 1,
        }
    }
    i += 1;
    skip(&mut i);
    match t.get(i) {
        None => short,
        Some(b':') => Tri::Yes,
        Some(_) => Tri::No,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> crate::Headers {
        let mut h = crate::Headers::new();
        for (n, v) in pairs {
            h.append(n, v);
        }
        h
    }

    /// Decision completa para un cuerpo entregado en trozos de `chunk` bytes.
    fn verdict(status: u16, ct: Option<&str>, extra: &[(&str, &str)], body: &[u8], chunk: usize) -> bool {
        let mut pairs: Vec<(&str, &str)> = extra.to_vec();
        if let Some(c) = ct {
            pairs.push(("Content-Type", c));
        }
        match start(status, &headers(&pairs)) {
            Start::Allow => true,
            Start::Block => false,
            Start::Sniff(mut o) => {
                for c in body.chunks(chunk.max(1)) {
                    if let Some(v) = o.feed(c) {
                        return v;
                    }
                }
                o.finish()
            }
        }
    }

    fn allowed(ct: Option<&str>, body: &[u8]) -> bool {
        let whole = verdict(200, ct, &[], body, usize::MAX);
        for chunk in [1, 3, 7, 100] {
            assert_eq!(verdict(200, ct, &[], body, chunk), whole, "{ct:?} trozos de {chunk}: {:?}", String::from_utf8_lossy(&body[..body.len().min(40)]));
        }
        whole
    }

    #[test]
    fn by_header() {
        assert!(allowed(Some("text/javascript"), b"<html>"));
        assert!(allowed(Some("text/css; charset=utf-8"), b"{}"));
        assert!(allowed(Some("image/svg+xml"), b"<svg/>"));
        assert!(!allowed(Some("application/pdf"), b"%PDF-1.4"));
        assert!(!allowed(Some("text/csv"), b"a,b"));
        assert!(!allowed(Some("video/mp4"), b"x"));
        assert!(!allowed(Some("audio/mpeg"), b"x"));
        assert!(!verdict(206, Some("text/javascript"), &[], b"var a;", 100), "206 siempre se bloquea");
        assert!(!verdict(200, Some("text/plain"), &[("X-Content-Type-Options", "nosniff")], b"var a;", 100));
        assert!(!verdict(200, Some("application/json"), &[("X-Content-Type-Options", " NoSniff ")], b"x", 100));
        assert!(!verdict(200, Some("text/javascript"), &[("Content-Encoding", "compress")], b"var a;", 100));
        assert!(verdict(200, Some("text/javascript"), &[("Content-Encoding", "gzip")], b"var a;", 100));
    }

    #[test]
    fn html_and_xml() {
        for ct in ["text/html", "text/html; charset=gbk", "application/xml", "application/rss+xml", "text/xml"] {
            assert!(!allowed(Some(ct), b"<!doctype html><p>secreto"), "{ct}");
            assert!(!allowed(Some(ct), b"\n\t <html>"), "{ct}");
            assert!(!allowed(Some(ct), b"\xEF\xBB\xBF <?xml version='1.0'?>"), "{ct}");
            assert!(!allowed(Some(ct), b"<!-- comentario --><div>"), "{ct}");
            assert!(!allowed(Some(ct), b"   "), "{ct}: solo blancos es indeciso");
            assert!(!allowed(Some(ct), b""), "{ct}: vacio es indeciso");
            // JavaScript servido como HTML (el `servertime.php` de jjwxc): pasa.
            assert!(allowed(Some(ct), b"serverTime_new=1797669160188.6;"), "{ct}");
        }
        // Riesgo aceptado: HTML que empieza por texto.
        assert!(allowed(Some("text/html"), b"Hola <b>secreto</b>"));
    }

    #[test]
    fn json() {
        for body in [&b"{\"a\":1}"[..], b" [1,2]", b"\"cadena\"", b"-1", b"42", b"true", b"false", b"null", b"/*-secure-\n{\"a\":1}*/", b"{ }"] {
            assert!(!allowed(Some("application/json"), body), "{:?}", String::from_utf8_lossy(body));
        }
        // JSONP: riesgo aceptado (como Chrome); tambien el que empieza por t, f o n.
        assert!(allowed(Some("application/json"), b"callback({\"a\":1})"));
        for jsonp in [&b"typeof cb === 'function' && cb({\"a\":1})"[..], b"fn123({})", b"nullish()", b"trueValue = 1", b"false_ = 0", b"null$(1)"] {
            assert!(allowed(Some("application/json"), jsonp), "{:?}", String::from_utf8_lossy(jsonp));
        }
        for lit in [&b"true"[..], b"false", b"null", b"true ", b"null,", b"false]", b" null\n"] {
            assert!(!allowed(Some("application/json"), lit), "{:?}", String::from_utf8_lossy(lit));
        }
        // Objeto JSON en cualquier tipo, con blancos y escapes en la clave.
        for ct in [None, Some("text/plain"), Some("application/octet-stream"), Some("text/html")] {
            assert!(!allowed(ct, b"{ \"cla\\\"ve\" \n : 1}"), "{ct:?}");
            assert!(!allowed(ct, b"{\n}"), "{ct:?}");
            assert!(allowed(ct, b"{ var a = 1; }"), "{ct:?}");
        }
        // Una clave que no cabe en los bytes que se miran: indeciso, se bloquea.
        let mut long = b"{\"".to_vec();
        long.extend(std::iter::repeat_n(b'a', 2000));
        assert!(!allowed(Some("text/plain"), &long));
        assert!(!allowed(None, &long));
    }

    #[test]
    fn xssi_prefixes() {
        for p in [&b")]}'\n{\"a\":1}"[..], b") ] } '", b"{}&&{}", b"{ } &&", b"for(;;);[1]", b"for ( ; ; ) ;", b"while(1);x", b"while ( 1 ) ;"] {
            for ct in [None, Some("text/plain"), Some("application/json"), Some("application/octet-stream"), Some("text/html")] {
                assert!(!allowed(ct, p), "{ct:?} {:?}", String::from_utf8_lossy(p));
            }
        }
        assert!(allowed(Some("text/plain"), b"for (var i = 0; i < 3; i++) {}"));
        assert!(allowed(Some("text/plain"), b"while (x) { y(); }"));
    }

    #[test]
    fn images_and_media() {
        let png = b"\x89PNG\r\n\x1A\n\0\0\0\rIHDR";
        let mut bmp = b"BM\x46\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0".to_vec();
        bmp.extend_from_slice(&[0; 40]);
        let avif = b"\0\0\0\x1Cftypavif\0\0\0\0avifmif1";
        let heic = b"\0\0\0\x18ftypheic\0\0\0\0mif1heic";
        let jxl = b"\0\0\0\x0CJXL \r\n\x87\n\0\0";
        for ct in [Some("text/html"), Some("application/json"), Some("text/plain"), Some("text/xml"), None, Some("image/png"), Some("application/octet-stream")]
        {
            for img in [&png[..], b"GIF89a\x01\0\x01\0", b"\xFF\xD8\xFF\xE0", b"RIFF\0\0\0\0WEBPVP8 ", &bmp, avif, heic, jxl] {
                assert!(allowed(ct, img), "{ct:?} {:?}", &img[..8]);
            }
        }
        // `BM` de un texto no es un BMP; las firmas cortas no valen con tipos sensibles.
        assert_eq!(image(b"BM\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n"), None);
        assert_eq!(image(b"BM\x46\0\0\0\0\0\0\0\x36\0\0\0\x29\0\0\0"), None, "cabecera DIB desconocida");
        assert_eq!(image(b"\0\0\x01\0\x01\0"), Some(Strength::Weak));
        assert!(!allowed(Some("text/html"), b"\0\0\x01\0\x01\0<html>secreto"), "una firma corta no salva un HTML");
        assert!(allowed(Some("image/x-icon"), b"\0\0\x01\0\x01\0"));
        // Un tipo de imagen con algo que no es una imagen, se bloquea.
        assert!(!allowed(Some("image/png"), b"var a = 1;"));
        // Medios: nunca por esta ruta.
        for m in [
            &b"\xFF\xFB\x90\x64"[..],
            b"\xFF\xF1\x50\x80",
            b"ID3\x04\0\0",
            b"OggS\0\x02",
            b"\x1A\x45\xDF\xA3\x9F",
            b"RIFF\0\0\0\0WAVEfmt ",
            b"\0\0\0\x20ftypisom\0\0\x02\0isomiso2",
            b"fLaC\0\0\0\x22",
        ] {
            assert!(!allowed(None, m), "{:?}", &m[..4]);
            assert!(!allowed(Some("application/octet-stream"), m), "{:?}", &m[..4]);
        }
    }

    #[test]
    fn utf16_and_status() {
        // UTF-16 o UTF-32 sin BOM: por el `charset` o por los ceros.
        assert!(!allowed(Some("application/json"), b"{\0\"\0a\0\"\0:\0"));
        assert!(!allowed(Some("text/plain"), b"v\0a\0r\0 \0"));
        assert!(!allowed(None, b"x\0"));
        for cs in ["utf-16", "UTF-16LE", "\"utf-16be\"", "utf-32", "UTF32", "ucs-2", "unicode"] {
            let ct = format!("text/plain; charset={cs}");
            assert!(!verdict(200, Some(&ct), &[], b"var a;", 100), "{cs}");
        }
        assert!(verdict(200, Some("text/plain; charset=utf-8"), &[], b"var a;", 100));
        assert!(!allowed(Some("text/plain"), b"\xFF\xFEv\0a\0r\0"));
        assert!(!allowed(None, b"\xFE\xFF\0v\0a"));
        assert!(!allowed(Some("application/octet-stream"), b"\0\0\xFE\xFF"));
        assert!(!verdict(404, Some("text/plain"), &[], b"var a;", 100), "los errores no se entregan");
        assert!(!verdict(500, None, &[], b"var a;", 100));
        assert!(verdict(200, None, &[], b"var a;", 100), "sin tipo: se olfatea y pasa");
        assert!(!verdict(200, None, &[], b"<html>", 100));
        assert!(!verdict(200, Some("text/plain"), &[("X-Content-Type-Options", "nosniff")], &[0x89, b'P'], 1));
    }

    #[test]
    fn decision_waits_for_enough_bytes() {
        // Con menos de `SNIFF_BYTES` no decide hasta el final.
        let Start::Sniff(mut o) = start(200, &headers(&[("Content-Type", "text/plain")])) else { panic!() };
        assert_eq!(o.feed(b"var a"), None);
        assert_eq!(o.feed(&vec![b' '; SNIFF_BYTES]), Some(true));
        // Mas de `SNIFF_BYTES` de blancos: indeciso, bloqueado.
        let Start::Sniff(mut o) = start(200, &headers(&[("Content-Type", "text/html")])) else { panic!() };
        assert_eq!(o.feed(&vec![b'\n'; SNIFF_BYTES + 10]), Some(false));
    }

    #[test]
    fn hostile_input_is_bounded() {
        // Datos al azar con cualquier tipo: sin panicos, decide en cuanto llegan `SNIFF_BYTES`.
        let mut x: u32 = 99;
        let mut rnd = || {
            x = x.wrapping_mul(1103515245).wrapping_add(12345);
            (x >> 16) as u8
        };
        for round in 0..2000 {
            let len = (rnd() as usize) * 8 + round % 7;
            let mut body: Vec<u8> = (0..len).map(|_| rnd()).collect();
            // A veces empieza por algo con estructura.
            let prefix: &[u8] = match round % 6 {
                0 => b"{\"",
                1 => b"BM",
                2 => b"\0\0\0\x18ftyp",
                3 => b")]}",
                4 => b"RIFF",
                _ => b"",
            };
            body.splice(0..0, prefix.iter().copied());
            for ct in [None, Some("text/html"), Some("application/json"), Some("text/plain"), Some("image/gif"), Some("application/x-foo")] {
                let _ = verdict(200, ct, &[], &body, 1 + (round % 50));
            }
            let Start::Sniff(mut o) = start(200, &headers(&[])) else { panic!() };
            let mut decided = false;
            for c in body.chunks(64) {
                if o.feed(c).is_some() {
                    decided = true;
                    break;
                }
            }
            assert!(decided || body.len() < SNIFF_BYTES);
            assert!(o.buf.len() <= SNIFF_BYTES);
        }
    }
}
