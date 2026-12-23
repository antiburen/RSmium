//! Contenedores y codecs: nombres, deteccion por contenido y `canPlayType`.
//!
//! Lo que se puede reproducir no esta escrito aqui: lo dice el proceso de medios despues de
//! crear de verdad cada manejador y cada decodificador del sistema ([`Formats`]).

/// Contenedores que el sistema puede abrir. El valor numerico viaja en el protocolo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Container {
    Mp4 = 1,
    Mp3 = 2,
    Adts = 3,
    Wav = 4,
    WebM = 5,
    Flac = 6,
}

impl Container {
    pub const ALL: [Container; 6] = [Container::Mp4, Container::Mp3, Container::Adts, Container::Wav, Container::WebM, Container::Flac];

    pub fn from_code(c: u8) -> Option<Container> {
        Container::ALL.into_iter().find(|k| *k as u8 == c)
    }

    pub fn name(self) -> &'static str {
        match self {
            Container::Mp4 => "mp4",
            Container::Mp3 => "mp3file",
            Container::Adts => "adts",
            Container::Wav => "wav",
            Container::WebM => "webm",
            Container::Flac => "flacfile",
        }
    }

    /// Los medios de este contenedor necesitan codecs de extension (los que Windows instala
    /// como paquete aparte), que solo carga el proceso de medios de ese perfil.
    pub fn needs_extensions(self) -> bool {
        self == Container::WebM
    }

    /// Contenedor segun el tipo MIME declarado (sin parametros).
    pub fn from_mime(essence: &str) -> Option<Container> {
        Some(match essence {
            "video/mp4" | "audio/mp4" | "video/x-m4v" | "audio/x-m4a" | "audio/m4a" | "video/quicktime" | "video/3gpp" | "audio/3gpp" => Container::Mp4,
            "audio/mpeg" | "audio/mp3" | "audio/x-mp3" | "audio/x-mpeg" => Container::Mp3,
            "audio/aac" | "audio/aacp" | "audio/x-aac" => Container::Adts,
            "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave" => Container::Wav,
            "video/webm" | "audio/webm" | "video/x-matroska" | "audio/x-matroska" => Container::WebM,
            "audio/flac" | "audio/x-flac" => Container::Flac,
            _ => return None,
        })
    }

    /// Contenedor segun los primeros bytes del recurso.
    pub fn sniff(head: &[u8]) -> Option<Container> {
        if head.len() >= 12 && &head[4..8] == b"ftyp" {
            return Some(Container::Mp4);
        }
        if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
            return Some(Container::WebM);
        }
        if head.len() >= 12 && head.starts_with(b"RIFF") && &head[8..12] == b"WAVE" {
            return Some(Container::Wav);
        }
        if head.starts_with(b"fLaC") {
            return Some(Container::Flac);
        }
        if head.starts_with(b"ID3") {
            return Some(Container::Mp3);
        }
        if head.len() >= 2 && head[0] == 0xFF && head[1] & 0xE0 == 0xE0 {
            // Sincronia MPEG: la capa 0 es ADTS (AAC); las demas, audio MPEG.
            return Some(if head[1] & 0x06 == 0 { Container::Adts } else { Container::Mp3 });
        }
        // MP4 cuyo primer atomo no es `ftyp`.
        if head.len() >= 8 && matches!(&head[4..8], b"moov" | b"mdat" | b"free" | b"skip" | b"wide" | b"styp" | b"moof") {
            return Some(Container::Mp4);
        }
        None
    }

    /// Decide el contenedor: manda el contenido; el tipo declarado solo desempata.
    pub fn detect(head: &[u8], content_type: &str, hint: &str) -> Option<Container> {
        Container::sniff(head).or_else(|| Container::from_mime(&essence(content_type))).or_else(|| Container::from_mime(&essence(hint)))
    }
}

/// Codecs por su nombre en [`Formats`].
pub mod codec {
    pub const H264: &str = "h264";
    pub const HEVC: &str = "hevc";
    pub const VP8: &str = "vp8";
    pub const VP9: &str = "vp9";
    pub const AV1: &str = "av1";
    pub const AAC: &str = "aac";
    pub const MP3: &str = "mp3";
    pub const OPUS: &str = "opus";
    pub const VORBIS: &str = "vorbis";
    pub const FLAC: &str = "flac";
    pub const PCM: &str = "pcm";
}

/// Tipo MIME sin parametros, en minusculas.
pub fn essence(mime: &str) -> String {
    mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
}

/// Valor del parametro `codecs` de un tipo MIME, separado por comas.
fn codecs_param(mime: &str) -> Option<Vec<String>> {
    for p in mime.split(';').skip(1) {
        let Some((k, v)) = p.split_once('=') else { continue };
        if k.trim().eq_ignore_ascii_case("codecs") {
            let v = v.trim().trim_matches('"');
            return Some(v.split(',').map(|c| c.trim().to_ascii_lowercase()).filter(|c| !c.is_empty()).collect());
        }
    }
    None
}

/// Nombre interno del codec que designa una cadena RFC 6381 dentro de `container`.
fn codec_name(container: Container, c: &str) -> Option<&'static str> {
    let head = c.split('.').next().unwrap_or("");
    Some(match (container, head) {
        (Container::Mp4, "avc1" | "avc3") if avc_profile_decodes(c) => codec::H264,
        (Container::Mp4, "hev1" | "hvc1") => codec::HEVC,
        (Container::Mp4, "mp4a") => match c {
            "mp4a.40.2" | "mp4a.40.5" | "mp4a.40.29" | "mp4a.40.02" | "mp4a.40.05" | "mp4a.67" | "mp4a.40" | "mp4a" => codec::AAC,
            "mp4a.69" | "mp4a.6b" | "mp4a.40.34" => codec::MP3,
            _ => return None,
        },
        (Container::Mp4, "mp3") => codec::MP3,
        // En MP4, como Chrome, solo la cadena completa (`vp09.PP.LL.DD`), no `vp9`.
        (Container::Mp4, "vp09") if vp9_profile(c).is_some() => codec::VP9,
        (Container::Mp4, "opus") => codec::OPUS,
        (Container::Mp4, "flac") => codec::FLAC,
        (Container::WebM, "vp8") => codec::VP8,
        (Container::WebM, "vp9" | "vp09") => codec::VP9,
        (Container::WebM, "av01") => codec::AV1,
        (Container::WebM, "opus") => codec::OPUS,
        (Container::WebM, "vorbis") => codec::VORBIS,
        (Container::Mp3, "mp3" | "mp4a") => codec::MP3,
        (Container::Adts, "aac" | "mp4a") => codec::AAC,
        (Container::Wav, "1") => codec::PCM,
        (Container::Flac, "flac") => codec::FLAC,
        _ => return None,
    })
}

/// Si el perfil que dice `avc1.PPCCLL` (o el antiguo `avc1.PP.LL`, en decimal) es de los que
/// decodifica el sistema: Baseline, Main y High. Sin perfil no hay nada que rechazar.
fn avc_profile_decodes(c: &str) -> bool {
    let Some((_, rest)) = c.split_once('.') else { return true };
    let profile = match rest.split_once('.') {
        Some((p, level)) => p.parse::<u8>().ok().filter(|_| level.parse::<u8>().is_ok()),
        None if rest.len() == 6 && rest.bytes().all(|b| b.is_ascii_hexdigit()) => u8::from_str_radix(&rest[..2], 16).ok(),
        None => None,
    };
    matches!(profile, Some(66 | 77 | 100))
}

/// Lo que el sistema decodifica de verdad: nombres de contenedor ([`Container::name`]) y de
/// codec ([`codec`]), tal como los anuncio el proceso de medios.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Formats(Vec<String>);

impl Formats {
    pub fn new(names: Vec<String>) -> Formats {
        Formats(names)
    }

    pub fn names(&self) -> &[String] {
        &self.0
    }

    pub fn has(&self, name: &str) -> bool {
        self.0.iter().any(|n| n == name)
    }

    pub fn container(&self, c: Container) -> bool {
        self.has(c.name())
    }

    /// Codecs que este contenedor suele llevar y que el sistema tiene.
    fn usual(&self, c: Container) -> bool {
        let any = |names: &[&str]| names.iter().any(|n| self.has(n));
        match c {
            Container::Mp4 => any(&[codec::H264, codec::AAC]),
            Container::WebM => any(&[codec::VP8, codec::VP9, codec::OPUS]),
            Container::Mp3 => self.has(codec::MP3),
            Container::Adts => self.has(codec::AAC),
            Container::Wav => true,
            Container::Flac => self.has(codec::FLAC),
        }
    }

    /// `HTMLMediaElement.canPlayType`: `""`, `"maybe"` o `"probably"`.
    pub fn can_play_type(&self, mime: &str) -> &'static str {
        if mime.len() > 512 {
            return "";
        }
        let Some(c) = Container::from_mime(&essence(mime)) else { return "" };
        if !self.container(c) || !self.usual(c) {
            return "";
        }
        match codecs_param(mime) {
            Some(list) if !list.is_empty() => {
                // En MP4, FLAC y VP9 los decodifican los propios: VP9 de 8 bits siempre (por
                // software o en la GPU) y el de 10 solo con la GPU.
                let ours = |x: &str, n: &str| {
                    c == Container::Mp4 && (n == codec::FLAC || (n == codec::VP9 && (vp9_profile(x) == Some(false) || self.vp9_hardware(true).is_some())))
                };
                // Un tipo `audio/*` no lleva video.
                let audio = essence(mime).starts_with("audio/");
                let video = |n: &str| [codec::H264, codec::HEVC, codec::VP8, codec::VP9, codec::AV1].contains(&n);
                if list.iter().all(|x| codec_name(c, x).is_some_and(|n| !(audio && video(n)) && (n == codec::PCM || ours(x, n) || self.has(n)))) {
                    "probably"
                } else {
                    ""
                }
            }
            // El tipo ya dice el codec.
            _ if matches!(c, Container::Mp3 | Container::Adts | Container::Flac) => "probably",
            _ => "maybe",
        }
    }

    /// Si merece la pena intentar una fuente con este tipo declarado (vacio = no se sabe).
    pub fn worth_trying(&self, mime: &str) -> bool {
        mime.trim().is_empty() || !self.can_play_type(mime).is_empty()
    }
    /// El navegador ya sabe que decodifica el proceso de GPU (arranco, no hay o no puede): lo que
    /// dicen estos formatos de HEVC y VP9 es definitivo. Mientras no, se espera (ver
    /// [`depends_on_gpu`]).
    pub fn gpu_decided(&self) -> bool {
        self.has(GPU_DECIDED)
    }
    /// El proceso de GPU ya no esta arrancando ([`GPU_READY`]).
    pub fn gpu_ready(&self) -> bool {
        self.has(GPU_READY)
    }

    /// Mayor tamano de VP9 que decodifica el proceso de GPU (perfil 2 si `ten_bit`), segun
    /// los nombres de [`mse_vp9_name`].
    pub fn vp9_hardware(&self, ten_bit: bool) -> Option<(u32, u32)> {
        let prefix = if ten_bit { "mse-vp9-10:" } else { "mse-vp9:" };
        self.0.iter().find_map(|n| {
            let (w, h) = n.strip_prefix(prefix)?.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?)).filter(|s: &(u32, u32)| s.0 > 0 && s.1 > 0)
        })
    }

    /// `MediaSource.isTypeSupported` para WebM: VP9 (`vp9` o `vp09.PP.LL.DD...`, perfiles 0 y 2
    /// de 8 y 10 bits) solo si el proceso de GPU decodifica ese perfil, y Opus y Vorbis (con los
    /// decodificadores propios) siempre. `audio/webm` solo con audio. Sin codecs no se promete
    /// nada.
    pub fn mse_webm(&self, mime: &str) -> bool {
        let e = essence(mime);
        if mime.len() > 512 || (e != "video/webm" && e != "audio/webm") {
            return false;
        }
        let Some(list) = codecs_param(mime).filter(|l| !l.is_empty()) else { return false };
        let (mut vp9, mut ten_bit) = (false, false);
        for c in &list {
            match vp9_profile(c) {
                Some(_) if e == "audio/webm" => return false,
                Some(t) => {
                    vp9 = true;
                    ten_bit |= t;
                }
                None if c == "opus" || c == "vorbis" => {}
                None => return false,
            }
        }
        // Como Chrome, de los parametros solo cuenta `codecs`: con `width` y `height` la pagina
        // averiguaria el tamano maximo del hardware (una huella).
        !vp9 || self.vp9_hardware(ten_bit).is_some()
    }
}

/// Si la respuesta de `isTypeSupported` para este WebM depende del proceso de GPU: lleva VP9.
pub fn webm_depends_on_gpu(mime: &str) -> bool {
    codecs_param(mime).is_some_and(|l| l.iter().any(|c| vp9_profile(c).is_some()))
}

/// Nombre de formato que marca que el navegador ya sabe que decodifica el proceso de GPU.
pub const GPU_DECIDED: &str = "gpu-decidida";
/// Nombre con que el navegador dice que el proceso de GPU ya no esta arrancando. Con
/// [`GPU_DECIDED`] sin este, lo anunciado es lo recordado de la sesion anterior.
pub const GPU_READY: &str = "gpu-lista";

/// Si la respuesta de `canPlayType` depende del proceso de GPU: HEVC (`hvc1`, `hev1`), que solo
/// se decodifica por hardware. Chrome espera a conocerlo antes de responder.
pub fn depends_on_gpu(mime: &str) -> bool {
    let lower = mime.to_ascii_lowercase();
    lower.split(';').skip(1).filter_map(|p| p.trim().strip_prefix("codecs=")).any(|c| {
        c.trim_matches(|c| c == '"' || c == '\'' || c == ' ').split(',').any(|x| {
            let x = x.trim();
            // Y VP9 de 10 bits, que tampoco.
            x.starts_with("hvc1") || x.starts_with("hev1") || x.starts_with("vp09.02")
        })
    })
}

/// Nombre de formato con el que el navegador anuncia el VP9 por hardware al renderer.
pub fn mse_vp9_name(ten_bit: bool, width: u32, height: u32) -> String {
    format!("{}:{width}x{height}", if ten_bit { "mse-vp9-10" } else { "mse-vp9" })
}

/// Perfil de una cadena de codec VP9: `Some(false)` 8 bits (perfil 0), `Some(true)` 10 bits
/// (perfil 2), `None` si no es VP9 o pide otra cosa (perfiles 1 y 3, 12 bits, un nivel que no
/// existe, campos mal escritos).
fn vp9_profile(c: &str) -> Option<bool> {
    if c == "vp9" || c == "vp9.0" {
        return Some(false);
    }
    let mut f = c.strip_prefix("vp09.")?.split('.');
    let num = |s: Option<&str>| s.filter(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit())).and_then(|s| s.parse::<u8>().ok());
    let (profile, level, depth) = (num(f.next())?, num(f.next())?, num(f.next())?);
    const LEVELS: [u8; 14] = [10, 11, 20, 21, 30, 31, 40, 41, 50, 51, 52, 60, 61, 62];
    if !LEVELS.contains(&level) {
        return None;
    }
    // Lo demas (croma, primarios, transferencia, matriz, rango) es opcional y no cambia nada aqui
    // salvo el submuestreo: solo 4:2:0 (0 o 1).
    if let Some(chroma) = f.next() {
        let c = num(Some(chroma))?;
        if c > 1 {
            return None;
        }
    }
    match (profile, depth) {
        (0, 8) => Some(false),
        (2, 10) => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Formats {
        Formats::new(["mp4", "mp3file", "adts", "wav", "webm", "flacfile", "h264", "aac", "mp3", "opus", "flac"].iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn what_waits_for_the_gpu() {
        assert!(depends_on_gpu("video/mp4; codecs=\"hvc1.1.6.L93.B0\""));
        assert!(depends_on_gpu("video/mp4; codecs=\"mp4a.40.2, HEV1.1.6.L93.B0\""));
        assert!(!depends_on_gpu("video/mp4; codecs=\"avc1.42E01E\""));
        assert!(!depends_on_gpu("video/mp4"));
        assert!(!depends_on_gpu("video/hvc1"));
        assert!(!all().gpu_decided());
        assert!(Formats::new(vec![GPU_DECIDED.into()]).gpu_decided());
    }

    #[test]
    fn mse_webm_vp9_with_hardware_opus_always() {
        let none = all();
        assert!(!none.mse_webm("video/webm; codecs=\"vp9\""));
        let mut names = all().names().to_vec();
        names.push(mse_vp9_name(false, 8192, 4352));
        let p0 = Formats::new(names.clone());
        assert_eq!(p0.vp9_hardware(false), Some((8192, 4352)));
        // Opus no necesita la GPU; VP9 si, tambien junto a Opus.
        for opus in ["audio/webm; codecs=\"opus\"", "video/webm; codecs=\"opus\"", "audio/webm; codecs=opus"] {
            assert!(none.mse_webm(opus), "{opus}");
            assert!(!webm_depends_on_gpu(opus));
        }
        for yes in ["audio/webm; codecs=\"vorbis\"", "video/webm; codecs=\"vorbis\"", "audio/webm; codecs=\"opus, vorbis\""] {
            assert!(none.mse_webm(yes), "{yes}");
            assert!(!webm_depends_on_gpu(yes));
        }
        for no in ["audio/webm; codecs=\"vp9\"", "audio/webm; codecs=\"vp9, vorbis\"", "audio/webm", "audio/webm; codecs=\"opus, vp8\""] {
            assert!(!none.mse_webm(no), "{no}");
        }
        assert!(!none.mse_webm("video/webm; codecs=\"vp9, opus\""));
        assert!(webm_depends_on_gpu("video/webm; codecs=\"vp9, opus\""));
        for yes in [
            "video/webm; codecs=\"vp9, opus\"",
            "video/webm; codecs=\"vp9\"",
            "video/webm; codecs=vp9",
            "VIDEO/WEBM; codecs=\"vp09.00.51.08\"",
            "video/webm; codecs=\"vp09.00.10.08.01.01.01.01.00\"",
            "video/webm; codecs=\"vp9\"; width=3840; height=2160",
            "video/webm; codecs=\"vp9\"; width=4352; height=8192",
        ] {
            assert!(p0.mse_webm(yes), "{yes}");
        }
        for no in [
            "video/webm",
            "video/webm; codecs=\"\"",
            "audio/webm; codecs=\"vp9\"",
            "video/mp4; codecs=\"vp09.00.10.08\"",
            "video/webm; codecs=\"vp8\"",
            "video/webm; codecs=\"vp09.02.10.10\"",
            "video/webm; codecs=\"vp09.01.10.08\"",
            "video/webm; codecs=\"vp09.00.10.10\"",
            "video/webm; codecs=\"vp09.00.12.08\"",
            "video/webm; codecs=\"vp09.00.1.08\"",
            "video/webm; codecs=\"vp09.00.10.08.02\"",
        ] {
            assert!(!p0.mse_webm(no), "{no}");
        }
        names.push(mse_vp9_name(true, 4096, 2304));
        let p2 = Formats::new(names);
        assert!(p2.mse_webm("video/webm; codecs=\"vp09.02.10.10\""));
        // El tamano no se mira (como Chrome): no delata el maximo del hardware.
        assert!(p2.mse_webm("video/webm; codecs=\"vp09.02.10.10\"; width=8192; height=4352"));
        assert!(p0.mse_webm("video/webm; codecs=\"vp9\"; width=16384; height=2160"));
        assert!(p2.mse_webm("video/webm; codecs=\"vp09.00.10.08\"; width=8192; height=4352"));
        // Un nombre de formato mal escrito no anuncia nada.
        assert_eq!(Formats::new(vec!["mse-vp9:0x10".into(), "mse-vp9:x".into()]).vp9_hardware(false), None);
    }

    #[test]
    fn can_play_type_is_honest() {
        let f = all();
        assert_eq!(f.can_play_type("video/mp4"), "maybe");
        assert_eq!(f.can_play_type("video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\""), "probably");
        assert_eq!(f.can_play_type("video/mp4; codecs=\"hev1.1.6.L93.B0\""), "");
        assert_eq!(f.can_play_type("video/mp4; codecs=\"av01.0.05M.08\""), "");
        for (codec, played) in [("avc1", true), ("avc1.4d401f", true), ("avc3.640028", true), ("avc1.66.30", true)] {
            assert_eq!(f.can_play_type(&format!("video/mp4; codecs={codec}")) == "probably", played, "{codec}");
        }
        // Perfiles que no existen o que el sistema no decodifica (High 10), y cadenas rotas.
        for codec in ["avc1.999999", "avc1.6e001f", "avc1.42E0", "avc1.zzzzzz", "avc1."] {
            assert_eq!(f.can_play_type(&format!("video/mp4; codecs={codec}")), "", "{codec}");
        }
        assert_eq!(f.can_play_type("audio/mpeg"), "probably");
        assert_eq!(f.can_play_type("AUDIO/MPEG"), "probably");
        assert_eq!(f.can_play_type("audio/ogg"), "");
        assert_eq!(f.can_play_type("video/ogg; codecs=theora"), "");
        assert_eq!(f.can_play_type("application/vnd.apple.mpegurl"), "");
        assert_eq!(f.can_play_type("video/webm; codecs=\"vp9, opus\""), "");
        assert_eq!(f.can_play_type("audio/webm; codecs=opus"), "probably");
        assert_eq!(f.can_play_type("audio/wav"), "maybe");
        assert_eq!(f.can_play_type(""), "");
        assert_eq!(f.can_play_type("text/html"), "");
        // Sin nada instalado no se promete nada.
        let none = Formats::default();
        for t in ["video/mp4", "audio/mpeg", "video/webm", "audio/wav"] {
            assert_eq!(none.can_play_type(t), "");
        }
        // En MP4, Opus con el del sistema o el propio, FLAC y VP9 de 8 bits siempre con los
        // propios, y el de 10 solo con la GPU. Como Chrome, `vp9` suelto no vale en MP4, ni video
        // en `audio/mp4`.
        for (mime, played) in [
            ("audio/mp4; codecs=\"opus\"", "probably"),
            ("audio/mp4; codecs=\"Opus\"", "probably"),
            ("audio/mp4; codecs=\"fLaC\"", "probably"),
            ("video/mp4; codecs=\"vp09.00.10.08, flac\"", "probably"),
            ("video/mp4; codecs=\"vp09.02.10.10\"", ""),
            ("video/mp4; codecs=\"vp9\"", ""),
            ("video/mp4; codecs=\"vp09\"", ""),
            ("audio/mp4; codecs=\"vp09.00.10.08\"", ""),
            ("audio/mp4; codecs=\"avc1.42E01E\"", ""),
        ] {
            assert_eq!(f.can_play_type(mime), played, "{mime}");
        }
        let mut names = all().names().to_vec();
        names.push(mse_vp9_name(true, 4096, 2304));
        assert_eq!(Formats::new(names).can_play_type("video/mp4; codecs=\"vp09.02.10.10\""), "probably");
        assert!(depends_on_gpu("video/mp4; codecs=\"vp09.02.10.10\""));
        assert!(!depends_on_gpu("video/mp4; codecs=\"vp09.00.10.08\""));
        // Con VP9 instalado, si.
        let mut names = all().names().to_vec();
        names.push("vp9".into());
        assert_eq!(Formats::new(names).can_play_type("video/webm; codecs=\"vp09.00.10.08, opus\""), "probably");
    }

    #[test]
    fn sniffing() {
        assert_eq!(Container::sniff(b"\0\0\0\x18ftypmp42\0\0\0\0"), Some(Container::Mp4));
        assert_eq!(Container::sniff(&[0x1A, 0x45, 0xDF, 0xA3, 1]), Some(Container::WebM));
        assert_eq!(Container::sniff(b"RIFF\x24\0\0\0WAVEfmt "), Some(Container::Wav));
        assert_eq!(Container::sniff(b"ID3\x04\0"), Some(Container::Mp3));
        assert_eq!(Container::sniff(&[0xFF, 0xFB, 0x90, 0]), Some(Container::Mp3));
        assert_eq!(Container::sniff(&[0xFF, 0xF1, 0x50, 0x80]), Some(Container::Adts));
        assert_eq!(Container::sniff(b"fLaC\0\0\0\x22"), Some(Container::Flac));
        assert_eq!(Container::sniff(b"OggS\0\x02"), None);
        assert_eq!(Container::sniff(b"<!doctype html>"), None);
        assert_eq!(Container::detect(b"<html>", "video/mp4", ""), Some(Container::Mp4));
        assert_eq!(Container::detect(b"\0\0\0\x18ftypisom\0\0\0\0", "application/octet-stream", ""), Some(Container::Mp4));
        assert_eq!(Container::detect(b"", "", "audio/mpeg"), Some(Container::Mp3));
        for c in Container::ALL {
            assert_eq!(Container::from_code(c as u8), Some(c));
        }
        assert_eq!(Container::from_code(0), None);
    }
}
