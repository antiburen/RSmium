//! MP4 fragmentado (ISO BMFF) para Media Source Extensions: segmentos de inicializacion
//! (`ftyp` + `moov`) y de medios (`moof` + `mdat`), en trozos de cualquier tamano.
//!
//! Solo lo que hace falta para reproducir: pistas H.264 (`avc1`/`avc3`), HEVC (`hvc1`/`hev1`,
//! que solo decodifica el proceso de GPU) y AAC (`mp4a`), sus
//! escalas de tiempo y los valores por defecto de `trex`/`tfhd`. Lo cifrado (`encv`, `enca`) y
//! cualquier otro codec es un error: MSE no se finge. Toda entrada es hostil: tamanos y
//! cuentas se acotan antes de reservar nada, y las cajas se recorren sin recursion.

/// Pistas por segmento de inicializacion.
pub const MAX_TRACKS: usize = 8;
/// Muestras por fragmento.
pub const MAX_SAMPLES: usize = 1 << 17;
/// Caja mas grande que se acepta (un `mdat` de un segmento).
pub const MAX_BOX: u64 = 64 << 20;
/// Configuracion de codec (`avcC`, `hvcC`, AudioSpecificConfig).
pub const MAX_CONFIG: usize = 64 << 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Codec {
    /// H.264 con su `AVCDecoderConfigurationRecord`.
    Avc { config: Vec<u8>, width: u32, height: u32, par: (u32, u32) },
    /// HEVC con su `HEVCDecoderConfigurationRecord` (ya comprobado con [`hevc_parameter_sets`]).
    Hevc { config: Vec<u8>, width: u32, height: u32, par: (u32, u32) },
    /// AAC con su AudioSpecificConfig.
    Aac { config: Vec<u8>, channels: u32, rate: u32 },
    /// VP9 (perfiles 0 y 2): no necesita configuracion, lo dice cada fotograma clave.
    Vp9 { width: u32, height: u32, par: (u32, u32) },
    /// Opus con su `OpusHead` (la de Ogg, a partir de `dOps`); siempre sale a 48 kHz.
    Opus { head: Vec<u8>, channels: u32 },
    /// FLAC con su bloque `STREAMINFO` (34 bytes, de `dfLa`).
    Flac { info: Vec<u8>, channels: u32, rate: u32 },
}

impl Codec {
    pub fn is_video(&self) -> bool {
        matches!(self, Codec::Avc { .. } | Codec::Hevc { .. } | Codec::Vp9 { .. })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Defaults {
    duration: u32,
    size: u32,
    flags: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    pub id: u32,
    /// Unidades por segundo de los tiempos de la pista.
    pub timescale: u32,
    pub codec: Codec,
    defaults: Defaults,
    /// Desplazamiento de la lista de edicion (`elst`), en la escala de la pista: lo que se suma a
    /// los tiempos de sus muestras.
    pub shift: i64,
    /// Idioma del `mdhd` (ISO 639-2, como `eng`; `und` si no se sabe).
    pub language: String,
    /// `elst` sin resolver: duracion de las ediciones vacias del principio (escala de la
    /// pelicula) y `media_time` de la primera con contenido.
    edit: (u64, i64),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Init {
    pub tracks: Vec<Track>,
    /// Duracion que declara (`mehd` o `mvhd`), en segundos.
    pub duration: Option<f64>,
}

impl Init {
    pub fn track(&self, id: u32) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }
}

/// Una muestra de un segmento de medios. Tiempos en la escala de su pista; `offset` y `size`
/// situan sus bytes en [`Item::Media::data`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub track: u32,
    pub dts: i64,
    pub pts: i64,
    pub duration: i64,
    pub key: bool,
    pub offset: usize,
    pub size: usize,
    /// Lo que sobra al final de la muestra decodificada, en la escala de la pista (el
    /// `DiscardPadding` de WebM; en MP4, 0).
    pub discard: i64,
}

#[derive(Debug, PartialEq)]
pub enum Item {
    Init(Init),
    /// Un `moof` con su `mdat`: `data` son los dos seguidos, desde el principio del `moof`.
    Media {
        frames: Vec<Frame>,
        data: Vec<u8>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Estructura mal formada o fuera de limites.
    Malformed(&'static str),
    /// Bien formado pero no se reproduce (codec, cifrado...).
    Unsupported(&'static str),
}

impl Error {
    pub fn message(&self) -> &'static str {
        match self {
            Error::Malformed(m) | Error::Unsupported(m) => m,
        }
    }
}

type Res<T> = Result<T, Error>;

fn bad(what: &'static str) -> Error {
    Error::Malformed(what)
}

/// Lector de bytes que nunca lee fuera.
struct Rd<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Rd<'a> {
    fn new(b: &'a [u8]) -> Rd<'a> {
        Rd { b, at: 0 }
    }
    fn take(&mut self, n: usize) -> Res<&'a [u8]> {
        let end = self.at.checked_add(n).filter(|e| *e <= self.b.len()).ok_or(bad("caja corta"))?;
        let s = &self.b[self.at..end];
        self.at = end;
        Ok(s)
    }
    fn skip(&mut self, n: usize) -> Res<()> {
        self.take(n).map(|_| ())
    }
    fn u8(&mut self) -> Res<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Res<u16> {
        let s = self.take(2)?;
        Ok(u16::from_be_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> Res<u32> {
        let s = self.take(4)?;
        Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn u64(&mut self) -> Res<u64> {
        let s = self.take(8)?;
        Ok(u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
    }
    fn rest(&self) -> &'a [u8] {
        &self.b[self.at..]
    }
    /// Version y banderas de una caja completa.
    fn full(&mut self) -> Res<(u8, u32)> {
        let v = self.u32()?;
        Ok(((v >> 24) as u8, v & 0x00FF_FFFF))
    }
}

/// Cabecera de caja en `b`: tipo, tamano de cabecera y tamano total (si ya se sabe).
fn header(b: &[u8]) -> Res<Option<([u8; 4], usize, u64)>> {
    if b.len() < 8 {
        return Ok(None);
    }
    let size = u64::from(u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let kind = [b[4], b[5], b[6], b[7]];
    let (head, size) = match size {
        1 => {
            if b.len() < 16 {
                return Ok(None);
            }
            (16, u64::from_be_bytes([b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]]))
        }
        // Hasta el final: en MSE no se sabe cuando acaba.
        0 => return Err(Error::Unsupported("caja sin tamano")),
        s => (8, s),
    };
    if size < head as u64 || size > MAX_BOX {
        return Err(bad("tamano de caja"));
    }
    Ok(Some((kind, head, size)))
}

/// Cajas hijas de un cuerpo completo.
fn children(body: &[u8]) -> Res<Vec<([u8; 4], &[u8])>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < body.len() {
        let (kind, head, size) = header(&body[at..])?.ok_or(bad("caja cortada"))?;
        let end = at.checked_add(size as usize).filter(|e| *e <= body.len()).ok_or(bad("caja cortada"))?;
        out.push((kind, &body[at + head..end]));
        at = end;
        if out.len() > 4096 {
            return Err(bad("demasiadas cajas"));
        }
    }
    Ok(out)
}

fn child<'a>(body: &'a [u8], kind: &[u8; 4]) -> Res<Option<&'a [u8]>> {
    Ok(children(body)?.into_iter().find(|c| &c.0 == kind).map(|c| c.1))
}

fn need<'a>(body: &'a [u8], kind: &[u8; 4], what: &'static str) -> Res<&'a [u8]> {
    child(body, kind)?.ok_or(bad(what))
}

fn parse_init(moov: &[u8]) -> Res<Init> {
    let mut init = Init::default();
    let mut movie_scale = 0u32;
    let mut movie_duration = 0u64;
    let mut trex: Vec<(u32, Defaults)> = Vec::new();
    for (kind, body) in children(moov)? {
        match &kind {
            b"mvhd" => {
                let mut r = Rd::new(body);
                let (v, _) = r.full()?;
                if v == 1 {
                    r.skip(16)?;
                    movie_scale = r.u32()?;
                    movie_duration = r.u64()?;
                } else {
                    r.skip(8)?;
                    movie_scale = r.u32()?;
                    movie_duration = u64::from(r.u32()?);
                }
            }
            b"mvex" => {
                for (k, b) in children(body)? {
                    match &k {
                        b"mehd" => {
                            let mut r = Rd::new(b);
                            let (v, _) = r.full()?;
                            movie_duration = if v == 1 { r.u64()? } else { u64::from(r.u32()?) };
                        }
                        b"trex" => {
                            let mut r = Rd::new(b);
                            r.full()?;
                            let id = r.u32()?;
                            r.u32()?;
                            let d = Defaults { duration: r.u32()?, size: r.u32()?, flags: r.u32()? };
                            if trex.len() < MAX_TRACKS * 4 {
                                trex.push((id, d));
                            }
                        }
                        _ => {}
                    }
                }
            }
            b"trak" => {
                if init.tracks.len() >= MAX_TRACKS {
                    return Err(bad("demasiadas pistas"));
                }
                if let Some(t) = parse_trak(body)? {
                    init.tracks.push(t);
                }
            }
            _ => {}
        }
    }
    for t in &mut init.tracks {
        if let Some((_, d)) = trex.iter().find(|x| x.0 == t.id) {
            t.defaults = *d;
        }
        // Las ediciones vacias retrasan la pista; la primera con contenido recorta su principio.
        let (empty, trim) = t.edit;
        let empty = if movie_scale > 0 { (u128::from(empty) * u128::from(t.timescale) / u128::from(movie_scale)).min(i64::MAX as u128) as i64 } else { 0 };
        t.shift = empty.saturating_sub(trim);
    }
    if movie_scale > 0 && movie_duration > 0 && movie_duration != u64::from(u32::MAX) && movie_duration != u64::MAX {
        init.duration = Some(movie_duration as f64 / f64::from(movie_scale));
    }
    if init.tracks.is_empty() {
        return Err(Error::Unsupported("sin pistas reproducibles"));
    }
    Ok(init)
}

/// Ediciones que se tienen en cuenta.
const MAX_EDITS: usize = 64;

/// Lo que dice la lista de edicion de una pista: duracion de las ediciones vacias del principio
/// (escala de la pelicula) y `media_time` de la primera con contenido (escala de la pista). Sin
/// lista, `(0, 0)`.
fn edit_list(trak: &[u8]) -> Res<(u64, i64)> {
    let Some(edts) = child(trak, b"edts")? else { return Ok((0, 0)) };
    let Some(elst) = child(edts, b"elst")? else { return Ok((0, 0)) };
    let mut r = Rd::new(elst);
    let (v, _) = r.full()?;
    let count = r.u32()? as usize;
    let mut empty = 0u64;
    for _ in 0..count.min(MAX_EDITS) {
        let (duration, media_time) = if v == 1 { (r.u64()?, r.u64()? as i64) } else { (u64::from(r.u32()?), i64::from(r.u32()? as i32)) };
        r.u32()?;
        if media_time == -1 {
            empty = empty.saturating_add(duration);
            continue;
        }
        return Ok((empty, media_time.max(0)));
    }
    Ok((empty, 0))
}

/// Una pista de audio o video; `None` si es de otra clase (texto, metadatos).
fn parse_trak(trak: &[u8]) -> Res<Option<Track>> {
    let tkhd = need(trak, b"tkhd", "pista sin tkhd")?;
    let mut r = Rd::new(tkhd);
    let (v, _) = r.full()?;
    r.skip(if v == 1 { 16 } else { 8 })?;
    let id = r.u32()?;
    // El tamano con el que se presenta la pista (16.16), para los videos sin `pasp`.
    let shown = r.skip(if v == 1 { 64 } else { 60 }).ok().and_then(|_| Some((r.u32().ok()? >> 16, r.u32().ok()? >> 16)));
    let mdia = need(trak, b"mdia", "pista sin mdia")?;
    let mdhd = need(mdia, b"mdhd", "pista sin mdhd")?;
    let mut r = Rd::new(mdhd);
    let (v, _) = r.full()?;
    r.skip(if v == 1 { 16 } else { 8 })?;
    let timescale = r.u32()?;
    if timescale == 0 {
        return Err(bad("escala de tiempo nula"));
    }
    r.skip(if v == 1 { 8 } else { 4 })?;
    // Tres letras de 5 bits (mas 0x60) tras un bit de relleno.
    let code = r.u16().unwrap_or(0);
    let letters: String = [10u16, 5, 0].iter().map(|s| char::from((((code >> s) & 0x1F) as u8).wrapping_add(0x60))).collect();
    let language = if code != 0 && letters.chars().all(|c| c.is_ascii_lowercase()) { letters } else { "und".into() };
    let hdlr = need(mdia, b"hdlr", "pista sin hdlr")?;
    let handler = Rd::new(hdlr).take(12).map(|h| [h[8], h[9], h[10], h[11]])?;
    if &handler != b"vide" && &handler != b"soun" {
        return Ok(None);
    }
    let minf = need(mdia, b"minf", "pista sin minf")?;
    let stbl = need(minf, b"stbl", "pista sin stbl")?;
    let stsd = need(stbl, b"stsd", "pista sin stsd")?;
    let mut r = Rd::new(stsd);
    r.full()?;
    if r.u32()? == 0 {
        return Err(bad("stsd vacia"));
    }
    // Solo la primera descripcion: varias en un mismo segmento no se admiten.
    let (kind, entry) = children(r.rest())?.into_iter().next().ok_or(bad("stsd vacia"))?;
    let codec = match &kind {
        b"avc1" | b"avc3" if &handler == b"vide" => {
            let mut r = Rd::new(entry);
            r.skip(24)?;
            let (width, height) = (u32::from(r.u16()?), u32::from(r.u16()?));
            r.skip(50)?;
            let avcc = need(r.rest(), b"avcC", "avc1 sin avcC")?;
            if avcc.len() < 7 || avcc.len() > MAX_CONFIG || avcc[0] != 1 {
                return Err(bad("avcC"));
            }
            let par = pixel_aspect(r.rest(), (width, height), shown)?;
            Codec::Avc { config: avcc.to_vec(), width, height, par }
        }
        b"hvc1" | b"hev1" if &handler == b"vide" => {
            let mut r = Rd::new(entry);
            r.skip(24)?;
            let (width, height) = (u32::from(r.u16()?), u32::from(r.u16()?));
            r.skip(50)?;
            let hvcc = need(r.rest(), b"hvcC", "hvc1 sin hvcC")?;
            if hvcc.len() < HVCC_HEADER || hvcc.len() > MAX_CONFIG || hvcc[0] != 1 || hevc_parameter_sets(hvcc).is_none() {
                return Err(bad("hvcC"));
            }
            let par = pixel_aspect(r.rest(), (width, height), shown)?;
            Codec::Hevc { config: hvcc.to_vec(), width, height, par }
        }
        b"vp09" if &handler == b"vide" => {
            let mut r = Rd::new(entry);
            r.skip(24)?;
            let (width, height) = (u32::from(r.u16()?), u32::from(r.u16()?));
            r.skip(50)?;
            let mut vpcc = Rd::new(need(r.rest(), b"vpcC", "vp09 sin vpcC")?);
            // Version 1: perfil, nivel y en un byte la profundidad y el submuestreo.
            let (version, _) = vpcc.full()?;
            let (profile, _level, depth) = (vpcc.u8()?, vpcc.u8()?, vpcc.u8()? >> 4);
            if version != 1 || !matches!((profile, depth), (0, 8) | (2, 10)) {
                return Err(Error::Unsupported("perfil de VP9 no admitido"));
            }
            let par = pixel_aspect(r.rest(), (width, height), shown)?;
            Codec::Vp9 { width, height, par }
        }
        b"Opus" if &handler == b"soun" => {
            let dops = need(sample_entry_audio(entry)?, b"dOps", "Opus sin dOps")?;
            let head = crate::mp4::opus_head(dops).ok_or(bad("dOps"))?;
            let channels = u32::from(head[9]);
            Codec::Opus { head, channels }
        }
        b"fLaC" if &handler == b"soun" => {
            let mut r = Rd::new(need(sample_entry_audio(entry)?, b"dfLa", "fLaC sin dfLa")?);
            let (version, _) = r.full()?;
            // El primer bloque de metadatos es siempre STREAMINFO, de 34 bytes.
            let block = r.take(4)?;
            if version != 0 || block[0] & 0x7F != 0 || block[1..] != [0, 0, 34] {
                return Err(bad("dfLa"));
            }
            let info = r.take(34)?.to_vec();
            let rate = u32::from_be_bytes([0, info[10], info[11], info[12]]) >> 4;
            let channels = u32::from((info[12] >> 1) & 7) + 1;
            if rate == 0 {
                return Err(bad("dfLa sin frecuencia"));
            }
            Codec::Flac { info, channels, rate }
        }
        b"mp4a" if &handler == b"soun" => {
            let mut r = Rd::new(entry);
            r.skip(16)?;
            let channels = u32::from(r.u16()?);
            r.skip(6)?;
            let rate = r.u32()? >> 16;
            let esds = need(r.rest(), b"esds", "mp4a sin esds")?;
            let config = audio_config(esds)?;
            Codec::Aac { config, channels, rate }
        }
        b"encv" | b"enca" => return Err(Error::Unsupported("contenido cifrado")),
        _ => return Err(Error::Unsupported("codec no admitido")),
    };
    Ok(Some(Track { id, timescale, codec, defaults: Defaults::default(), shift: 0, language, edit: edit_list(trak)? }))
}

/// Las cajas que siguen a los campos fijos de una entrada de audio (`AudioSampleEntry`).
fn sample_entry_audio(entry: &[u8]) -> Res<&[u8]> {
    let mut r = Rd::new(entry);
    r.skip(28)?;
    Ok(r.rest())
}

/// Proporcion de los pixeles de una pista de video segun el contenedor, como en Chrome: la del
/// `pasp` y, si no la hay (o es 1:1), la que sale del tamano de presentacion del `tkhd`. La que
/// diga el propio flujo (la VUI del SPS) no cuenta.
fn pixel_aspect(entry: &[u8], (width, height): (u32, u32), shown: Option<(u32, u32)>) -> Res<(u32, u32)> {
    let pasp = children(entry)?.into_iter().find(|c| &c.0 == b"pasp").and_then(|(_, b)| {
        let mut r = Rd::new(b);
        Some((r.u32().ok()?, r.u32().ok()?))
    });
    Ok(match (pasp, shown) {
        (Some((h, v)), _) if h != v && h > 0 && v > 0 => (h, v),
        (_, Some((w, h))) => crate::pixel_aspect_for_display(width, height, w, h),
        _ => (1, 1),
    })
}

/// Longitud de un descriptor MPEG-4 (hasta 4 bytes de 7 bits).
fn desc_len(r: &mut Rd<'_>) -> Res<usize> {
    let mut n = 0usize;
    for _ in 0..4 {
        let b = r.u8()?;
        n = (n << 7) | usize::from(b & 0x7F);
        if b & 0x80 == 0 {
            return Ok(n);
        }
    }
    Err(bad("descriptor"))
}

/// AudioSpecificConfig de un `esds` (AAC: tipo de objeto 0x40).
fn audio_config(esds: &[u8]) -> Res<Vec<u8>> {
    let mut r = Rd::new(esds);
    r.full()?;
    if r.u8()? != 0x03 {
        return Err(bad("esds"));
    }
    let n = desc_len(&mut r)?;
    let mut r = Rd::new(r.take(n)?);
    r.skip(2)?;
    let flags = r.u8()?;
    if flags & 0x80 != 0 {
        r.skip(2)?;
    }
    if flags & 0x40 != 0 {
        let l = r.u8()?;
        r.skip(usize::from(l))?;
    }
    if flags & 0x20 != 0 {
        r.skip(2)?;
    }
    if r.u8()? != 0x04 {
        return Err(bad("esds sin DecoderConfigDescriptor"));
    }
    let n = desc_len(&mut r)?;
    let mut r = Rd::new(r.take(n)?);
    if r.u8()? != 0x40 {
        return Err(Error::Unsupported("audio que no es AAC"));
    }
    r.skip(12)?;
    if r.u8()? != 0x05 {
        return Err(bad("esds sin configuracion de AAC"));
    }
    let n = desc_len(&mut r)?;
    let c = r.take(n)?;
    if c.len() < 2 || c.len() > MAX_CONFIG {
        return Err(bad("configuracion de AAC"));
    }
    Ok(c.to_vec())
}

/// Ultimo instante de decodificacion por pista, para fragmentos sin `tfdt`.
#[derive(Default)]
struct Next {
    by_track: Vec<(u32, i64)>,
}

/// `moof_at`: posicion del `moof` desde el principio de su archivo o segmento (de ahi cuentan
/// los desplazamientos absolutos de `tfhd`). `mdat_head`: cabecera del
/// `mdat`, que va justo detras del `moof`.
fn parse_moof(moof: &[u8], moof_len: usize, mdat_head: usize, total: usize, moof_at: u64, init: &Init, next: &mut Next) -> Res<Vec<Frame>> {
    let mut frames = Vec::new();
    // Fin de los datos de la pista anterior: base de la siguiente si no dice otra.
    let mut previous_end: Option<i64> = None;
    for (kind, traf) in children(moof)? {
        if &kind != b"traf" {
            continue;
        }
        let tfhd = need(traf, b"tfhd", "traf sin tfhd")?;
        let mut r = Rd::new(tfhd);
        let (_, flags) = r.full()?;
        let id = r.u32()?;
        let Some(track) = init.track(id) else { continue };
        let mut d = track.defaults;
        let base = if flags & 0x1 != 0 {
            let abs = r.u64()?;
            Some(i64::try_from(abs.checked_sub(moof_at).ok_or(bad("base-data-offset"))?).map_err(|_| bad("base-data-offset"))?)
        } else if flags & 0x20000 != 0 {
            Some(0)
        } else {
            previous_end
        };
        if flags & 0x2 != 0 {
            r.u32()?;
        }
        if flags & 0x8 != 0 {
            d.duration = r.u32()?;
        }
        if flags & 0x10 != 0 {
            d.size = r.u32()?;
        }
        if flags & 0x20 != 0 {
            d.flags = r.u32()?;
        }
        let slot = match next.by_track.iter().position(|x| x.0 == id) {
            Some(i) => i,
            None => {
                next.by_track.push((id, 0));
                next.by_track.len() - 1
            }
        };
        if let Some(tfdt) = child(traf, b"tfdt")? {
            let mut r = Rd::new(tfdt);
            let (v, _) = r.full()?;
            let t = if v == 1 { r.u64()? } else { u64::from(r.u32()?) };
            next.by_track[slot].1 = i64::try_from(t).map_err(|_| bad("tfdt"))?;
        }
        // Sin base ni desplazamiento, los datos empiezan en el contenido del `mdat`.
        let mut data_at = base.unwrap_or((moof_len + mdat_head) as i64);
        let mut first_run = true;
        for (k, trun) in children(traf)? {
            if &k != b"trun" {
                continue;
            }
            let mut r = Rd::new(trun);
            let (version, tf) = r.full()?;
            let count = r.u32()? as usize;
            if frames.len() + count > MAX_SAMPLES {
                return Err(bad("demasiadas muestras"));
            }
            if tf & 0x1 != 0 {
                data_at = base.unwrap_or(0) + i64::from(r.u32()? as i32);
            } else if first_run && base == Some(0) {
                data_at = (moof_len + mdat_head) as i64;
            }
            first_run = false;
            let first_flags = if tf & 0x4 != 0 { Some(r.u32()?) } else { None };
            for i in 0..count {
                let duration = if tf & 0x100 != 0 { r.u32()? } else { d.duration };
                let size = if tf & 0x200 != 0 { r.u32()? } else { d.size };
                let sflags = if tf & 0x400 != 0 {
                    r.u32()?
                } else if i == 0 {
                    first_flags.unwrap_or(d.flags)
                } else {
                    d.flags
                };
                let cto = if tf & 0x800 != 0 {
                    let v = r.u32()?;
                    if version == 0 { i64::from(v) } else { i64::from(v as i32) }
                } else {
                    0
                };
                let (offset, size) = (usize::try_from(data_at).map_err(|_| bad("datos de muestra"))?, size as usize);
                let end = offset.checked_add(size).ok_or(bad("datos de muestra"))?;
                if offset < moof_len || end > total {
                    return Err(bad("muestra fuera del mdat"));
                }
                let dts = next.by_track[slot].1;
                // Sin dependencias (`sample_depends_on` = 2) o sin la marca de no sincronizable.
                let key = !track.codec.is_video() || (sflags >> 24) & 0x3 == 2 || sflags & 0x0001_0000 == 0;
                let at = dts.saturating_add(track.shift);
                frames.push(Frame { track: id, dts: at, pts: at.saturating_add(cto), duration: i64::from(duration), key, offset, size, discard: 0 });
                next.by_track[slot].1 = dts.checked_add(i64::from(duration)).ok_or(bad("tiempo"))?;
                data_at = end as i64;
            }
        }
        previous_end = Some(data_at);
    }
    Ok(frames)
}

/// Analizador de un flujo de segmentos que llega a trozos (`appendBuffer`).
#[derive(Default)]
pub struct Parser {
    buf: Vec<u8>,
    /// `moof` completo esperando su `mdat`, y su posicion en el flujo.
    moof: Option<(Vec<u8>, u64)>,
    next: Next,
    /// Bytes ya consumidos del flujo.
    pos: u64,
    /// Donde empezo el ultimo archivo o segmento (`ftyp`, `styp`): los desplazamientos
    /// absolutos cuentan desde ahi, y anadir otra vez el mismo archivo funciona.
    origin: u64,
}

impl Parser {
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// Bytes recibidos que aun no forman un segmento.
    pub fn pending(&self) -> usize {
        self.buf.len() + self.moof.as_ref().map_or(0, |m| m.0.len())
    }

    /// Hay un `moof` o su `mdat` a medio llegar.
    pub fn in_media_segment(&self) -> bool {
        self.moof.is_some() || matches!(header(&self.buf), Ok(Some((kind, ..))) if &kind == b"moof" || &kind == b"mdat")
    }

    /// Olvida lo que estuviera a medias (`abort()`, `changeType()`).
    pub fn reset(&mut self) {
        self.buf.clear();
        self.moof = None;
        (self.pos, self.origin) = (0, 0);
    }

    /// Siguiente segmento completo. `init` es el ultimo de inicializacion, si lo hubo.
    pub fn next(&mut self, init: Option<&Init>) -> Res<Option<Item>> {
        loop {
            let Some((kind, head, size)) = header(&self.buf)? else { return Ok(None) };
            if (self.buf.len() as u64) < size {
                return Ok(None);
            }
            let size = size as usize;
            let whole: Vec<u8> = self.buf.drain(..size).collect();
            let at = self.pos;
            self.pos += size as u64;
            match &kind {
                b"moov" => {
                    self.moof = None;
                    // Otro archivo: sin `tfdt`, sus fragmentos cuentan desde su principio (el
                    // `moov` de un segmento de inicializacion no tiene muestras), no desde donde
                    // acabo el anterior. Asi se anade otra calidad con su `timestampOffset`.
                    self.next = Next::default();
                    return parse_init(&whole[head..]).map(|i| Some(Item::Init(i)));
                }
                b"moof" => {
                    if init.is_none() {
                        return Err(bad("segmento de medios sin inicializacion"));
                    }
                    self.moof = Some((whole, at - self.origin));
                }
                b"mdat" => {
                    let Some((mut data, moof_at)) = self.moof.take() else { continue };
                    let init = init.ok_or(bad("segmento de medios sin inicializacion"))?;
                    let moof_len = data.len();
                    let moof_head = header(&data)?.map_or(8, |h| h.1);
                    data.extend_from_slice(&whole);
                    let frames = parse_moof(&data[moof_head..moof_len], moof_len, head, data.len(), moof_at, init, &mut self.next)?;
                    return Ok(Some(Item::Media { frames, data }));
                }
                b"ftyp" | b"styp" => self.origin = at,
                // sidx, emsg, free, prft...: no cambian lo que se reproduce.
                _ => {}
            }
            if self.buf.len() > MAX_BOX as usize * 2 {
                return Err(bad("demasiados datos sin segmento"));
            }
        }
    }
}

/// NAL de un `avcC`: SPS y PPS, para empezar a decodificar.
pub fn avc_parameter_sets(avcc: &[u8]) -> Option<(usize, Vec<Vec<u8>>)> {
    let mut r = Rd::new(avcc);
    r.skip(4).ok()?;
    let length = usize::from(r.u8().ok()? & 3) + 1;
    let mut sets = Vec::new();
    let sps = r.u8().ok()? & 0x1F;
    for _ in 0..sps {
        let n = usize::from(r.u16().ok()?);
        sets.push(r.take(n).ok()?.to_vec());
    }
    let pps = r.u8().ok()?;
    for _ in 0..pps {
        let n = usize::from(r.u16().ok()?);
        sets.push(r.take(n).ok()?.to_vec());
    }
    Some((length, sets))
}

/// Bytes fijos de un `hvcC` antes de su longitud de NAL y sus listas.
const HVCC_HEADER: usize = 23;

/// NAL de un `hvcC`: longitud de NAL de las muestras y VPS, SPS y PPS (en ese orden, como los
/// pone el registro), para empezar a decodificar. Las demas (SEI) se omiten. `None` si el registro
/// esta mal formado o le falta un SPS o un PPS.
pub fn hevc_parameter_sets(hvcc: &[u8]) -> Option<(usize, Vec<Vec<u8>>)> {
    let mut r = Rd::new(hvcc);
    r.skip(21).ok()?;
    let length = usize::from(r.u8().ok()? & 3) + 1;
    let arrays = r.u8().ok()?;
    let mut sets = Vec::new();
    let (mut sps, mut pps) = (false, false);
    for _ in 0..arrays {
        let kind = r.u8().ok()? & 0x3F;
        let n = r.u16().ok()?;
        for _ in 0..n {
            let len = usize::from(r.u16().ok()?);
            let nal = r.take(len).ok()?;
            // La cabecera de NAL (2 bytes) dice lo mismo que la lista.
            if nal.len() < 2 || (nal[0] >> 1) & 0x3F != kind {
                return None;
            }
            if (32..=34).contains(&kind) {
                sps |= kind == 33;
                pps |= kind == 34;
                sets.push(nal.to_vec());
            }
        }
    }
    (sps && pps).then_some((length, sets))
}

/// Pasa una muestra H.264 o HEVC de longitudes (`length` bytes por NAL) a flujo con codigos de
/// inicio. `None` si las longitudes no cuadran.
pub fn avc_to_annexb(sample: &[u8], length: usize, prefix: &[Vec<u8>], out: &mut Vec<u8>) -> Option<()> {
    out.clear();
    for p in prefix {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(p);
    }
    let mut at = 0;
    while at < sample.len() {
        let l = sample.get(at..at + length)?.iter().fold(0usize, |a, b| (a << 8) | usize::from(*b));
        at += length;
        let nal = sample.get(at..at.checked_add(l)?)?;
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
        at += l;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(body);
        v
    }

    fn full(v: u8, flags: u32, rest: &[u8]) -> Vec<u8> {
        let mut b = ((u32::from(v) << 24) | flags).to_be_bytes().to_vec();
        b.extend_from_slice(rest);
        b
    }

    fn cat(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    fn trak(id: u32, scale: u32, handler: &[u8; 4], entry: Vec<u8>) -> Vec<u8> {
        let tkhd = bx(b"tkhd", &full(0, 0, &cat(&[&[0; 8], &id.to_be_bytes(), &[0; 68]])));
        let mdhd = bx(b"mdhd", &full(0, 0, &cat(&[&[0; 8], &scale.to_be_bytes(), &[0; 8]])));
        let hdlr = bx(b"hdlr", &full(0, 0, &cat(&[&[0; 4], handler, &[0; 13]])));
        let stsd = bx(b"stsd", &full(0, 0, &cat(&[&1u32.to_be_bytes(), &entry])));
        let minf = bx(b"minf", &bx(b"stbl", &stsd));
        bx(b"trak", &cat(&[&tkhd, &bx(b"mdia", &cat(&[&mdhd, &hdlr, &minf]))]))
    }

    fn avc1() -> Vec<u8> {
        let avcc = bx(b"avcC", &[1, 0x64, 0, 0x28, 0xFF, 0xE1, 0, 3, 0x67, 1, 2, 1, 0, 2, 0x68, 3]);
        bx(b"avc1", &cat(&[&[0; 24], &320u16.to_be_bytes(), &180u16.to_be_bytes(), &[0; 50], &avcc]))
    }

    fn mp4a() -> Vec<u8> {
        let asc = [0x11, 0x90];
        let dsi = cat(&[&[0x05, 2], &asc]);
        let dcd = cat(&[&[0x04, (13 + dsi.len()) as u8, 0x40, 0x15], &[0; 11], &dsi]);
        let es = cat(&[&[0x03, (3 + dcd.len()) as u8, 0, 1, 0], &dcd]);
        let esds = bx(b"esds", &full(0, 0, &es));
        bx(b"mp4a", &cat(&[&[0; 16], &2u16.to_be_bytes(), &[0; 6], &(48_000u32 << 16).to_be_bytes(), &esds]))
    }

    const VPS: (u8, &[u8]) = (32, &[0x40, 1, 0xAA]);
    const SPS: (u8, &[u8]) = (33, &[0x42, 1, 0xBB, 0xCC]);
    const PPS: (u8, &[u8]) = (34, &[0x44, 1, 0xDD]);
    const SEI: (u8, &[u8]) = (39, &[0x4E, 1, 5]);

    /// `hvcC` con NAL de 4 bytes y una lista por NAL.
    fn hvcc_of(nals: &[(u8, &[u8])]) -> Vec<u8> {
        let mut v = vec![1, 1, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 93, 0xF0, 0, 0xFC, 0xFD, 0xF8, 0xF8, 0, 0, 0x0F, nals.len() as u8];
        for (kind, nal) in nals {
            v.extend_from_slice(&[0x80 | kind, 0, 1]);
            v.extend_from_slice(&(nal.len() as u16).to_be_bytes());
            v.extend_from_slice(nal);
        }
        v
    }

    /// Un VPS, un SPS, un PPS y un SEI (que se omite).
    fn hvcc() -> Vec<u8> {
        hvcc_of(&[VPS, SPS, PPS, SEI])
    }

    fn hvc1(kind: &[u8; 4]) -> Vec<u8> {
        bx(kind, &cat(&[&[0; 24], &640u16.to_be_bytes(), &360u16.to_be_bytes(), &[0; 50], &bx(b"hvcC", &hvcc())]))
    }

    fn hevc_init(kind: &[u8; 4]) -> Vec<u8> {
        let mvhd = bx(b"mvhd", &full(0, 0, &cat(&[&[0; 8], &1000u32.to_be_bytes(), &0u32.to_be_bytes(), &[0; 80]])));
        let trex = bx(b"trex", &full(0, 0, &cat(&[&1u32.to_be_bytes(), &1u32.to_be_bytes(), &1000u32.to_be_bytes(), &[0; 8]])));
        let moov = bx(b"moov", &cat(&[&mvhd, &trak(1, 30_000, b"vide", hvc1(kind)), &bx(b"mvex", &trex)]));
        cat(&[&bx(b"ftyp", b"iso6\0\0\0\0"), &moov])
    }

    #[test]
    fn the_container_says_the_pixel_aspect_and_pasp_wins_over_the_track_header() {
        let pasp = |h: u32, v: u32| bx(b"pasp", &cat(&[&h.to_be_bytes(), &v.to_be_bytes()]));
        let of = |entry: &[u8], shown| pixel_aspect(entry, (480, 360), shown).unwrap();
        assert_eq!(of(&pasp(4, 3), Some((480, 360))), (4, 3));
        assert_eq!(of(&pasp(1, 1), Some((640, 360))), (4, 3));
        assert_eq!(of(&[], Some((640, 360))), (4, 3));
        assert_eq!(of(&[], Some((0, 0))), (1, 1));
        assert_eq!(of(&[], None), (1, 1));
        // Como en Chrome: el lado que crece es el que haga falta.
        assert_eq!(crate::natural_size(480, 360, (4, 3)), (640, 360));
        assert_eq!(crate::natural_size(480, 360, (3, 4)), (480, 480));
        assert_eq!(crate::natural_size(480, 360, (0, 3)), (480, 360));
        assert_eq!(crate::natural_size(8000, 360, (1000, 1)), (crate::MAX_VIDEO_SIDE, 360));
    }

    #[test]
    fn hevc_tracks_and_their_parameter_sets() {
        for kind in [b"hvc1", b"hev1"] {
            let mut p = Parser::default();
            p.push(&hevc_init(kind));
            let Ok(Some(Item::Init(i))) = p.next(None) else { panic!("{kind:?}") };
            assert_eq!(i.tracks[0].codec, Codec::Hevc { config: hvcc(), width: 640, height: 360, par: (1, 1) });
            assert!(i.tracks[0].codec.is_video());
        }
        let (len, sets) = hevc_parameter_sets(&hvcc()).unwrap();
        assert_eq!(len, 4);
        assert_eq!(sets, [vec![0x40, 1, 0xAA], vec![0x42, 1, 0xBB, 0xCC], vec![0x44, 1, 0xDD]]);
        let mut out = Vec::new();
        avc_to_annexb(&[0, 0, 0, 3, 0x26, 1, 0xAF], len, &sets, &mut out).unwrap();
        assert_eq!(out, [0, 0, 0, 1, 0x40, 1, 0xAA, 0, 0, 0, 1, 0x42, 1, 0xBB, 0xCC, 0, 0, 0, 1, 0x44, 1, 0xDD, 0, 0, 0, 1, 0x26, 1, 0xAF]);
        // Sin PPS, con una NAL que no es de su lista, cortado o con otra version: no sirve.
        let good = hvcc();
        let without_pps = hvcc_of(&[VPS, SPS, SEI]);
        assert!(hevc_parameter_sets(&without_pps).is_none());
        assert!(hevc_parameter_sets(&hvcc_of(&[VPS, PPS])).is_none());
        assert!(hevc_parameter_sets(&hvcc_of(&[SPS, PPS])).is_some());
        let mut liar = good.clone();
        liar[23] = 0x80 | 33;
        assert!(hevc_parameter_sets(&liar).is_none());
        for cut in 0..good.len() - 8 {
            assert!(hevc_parameter_sets(&good[..cut]).is_none(), "cortado en {cut}");
        }
        let mut init = hevc_init(b"hvc1");
        let at = init.windows(4).position(|w| w == b"hvcC").unwrap();
        init[at + 4] = 2;
        let mut p = Parser::default();
        p.push(&init);
        assert_eq!(p.next(None), Err(bad("hvcC")));
        let mut init = hevc_init(b"hvc1");
        let at = init.windows(4).position(|w| w == b"hvcC").unwrap();
        init[at + 4 + 23] = 0x80 | 33;
        let mut p = Parser::default();
        p.push(&init);
        assert_eq!(p.next(None), Err(bad("hvcC")));
    }

    #[test]
    fn hostile_hevc_input_is_an_error_not_a_panic() {
        let good = cat(&[&hevc_init(b"hev1"), &media_segment(0)]);
        let mut s = 0x9E37_79B9_7F4A_7C15u64;
        for round in 0..3000 {
            let mut d = good.clone();
            for _ in 0..1 + round % 8 {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                let i = (s as usize) % d.len();
                d[i] = (s >> 32) as u8;
            }
            let cut = if round % 5 == 0 { (s as usize) % d.len() } else { d.len() };
            let mut p = Parser::default();
            p.push(&d[..cut]);
            let mut init = None;
            while let Ok(Some(item)) = p.next(init.as_ref()) {
                if let Item::Init(i) = item {
                    if let Some(Codec::Hevc { config, .. }) = i.tracks.first().map(|t| &t.codec) {
                        assert!(hevc_parameter_sets(config).is_some());
                    }
                    init = Some(i);
                }
            }
            let _ = hevc_parameter_sets(&d[d.len().min(at_hvcc(&good))..]);
        }
    }

    fn at_hvcc(d: &[u8]) -> usize {
        d.windows(4).position(|w| w == b"hvcC").map_or(0, |a| a + 4)
    }

    fn init_segment() -> Vec<u8> {
        let mvhd = bx(b"mvhd", &full(0, 0, &cat(&[&[0; 8], &1000u32.to_be_bytes(), &0u32.to_be_bytes(), &[0; 80]])));
        let trex = |id: u32, dur: u32| {
            bx(b"trex", &full(0, 0, &cat(&[&id.to_be_bytes(), &1u32.to_be_bytes(), &dur.to_be_bytes(), &0u32.to_be_bytes(), &0x0001_0000u32.to_be_bytes()])))
        };
        let mehd = bx(b"mehd", &full(0, 0, &10_000u32.to_be_bytes()));
        let mvex = bx(b"mvex", &cat(&[&mehd, &trex(1, 1000), &trex(2, 1024)]));
        let moov = bx(b"moov", &cat(&[&mvhd, &trak(1, 30_000, b"vide", avc1()), &trak(2, 48_000, b"soun", mp4a()), &mvex]));
        cat(&[&bx(b"ftyp", b"iso6\0\0\0\0"), &moov])
    }

    /// Fragmento de video: dos muestras (clave y no clave) con desplazamiento de composicion.
    fn media_segment(base: u64) -> Vec<u8> {
        media_segment_at(Some(base))
    }

    /// Como [`media_segment`]; sin `tfdt` si `base` es `None` (como los del Sink Writer de Windows).
    fn media_segment_at(base: Option<u64>) -> Vec<u8> {
        let tfhd = bx(b"tfhd", &full(0, 0x20000, &1u32.to_be_bytes()));
        let tfdt = base.map(|b| bx(b"tfdt", &full(1, 0, &b.to_be_bytes()))).unwrap_or_default();
        let samples = cat(&[&[0, 0, 0, 3, 0x65, 0xAA, 0xBB], &[0, 0, 0, 2, 0x41, 0xCC]]);
        let trun_body = |off: u32| {
            full(
                0,
                0x1 | 0x4 | 0x200 | 0x800,
                &cat(&[
                    &2u32.to_be_bytes(),
                    &off.to_be_bytes(),
                    &0x0200_0000u32.to_be_bytes(),
                    &7u32.to_be_bytes(),
                    &0u32.to_be_bytes(),
                    &6u32.to_be_bytes(),
                    &6u32.to_be_bytes(),
                ]),
            )
        };
        let traf = |off: u32| bx(b"traf", &cat(&[&tfhd, &tfdt, &bx(b"trun", &trun_body(off))]));
        let moof_len = bx(b"moof", &traf(0)).len();
        let moof = bx(b"moof", &traf(moof_len as u32 + 8));
        cat(&[&bx(b"styp", b"msdh"), &moof, &bx(b"mdat", &samples)])
    }

    /// Lista de edicion: una edicion vacia de 0,5 s (escala de la pelicula, 1000) retrasa la
    /// pista y la primera con contenido recorta su principio (`media_time`, escala de la pista).
    #[test]
    fn edit_list_shifts_the_track() {
        let elst = |entries: &[(u32, i32)]| {
            let body: Vec<u8> = entries.iter().flat_map(|(d, m)| cat(&[&d.to_be_bytes(), &m.to_be_bytes(), &[0, 1, 0, 0]])).collect();
            bx(b"edts", &bx(b"elst", &full(0, 0, &cat(&[&(entries.len() as u32).to_be_bytes(), &body]))))
        };
        for (entries, shift) in [(&[(500u32, -1i32)][..], 15_000i64), (&[(500, -1), (0, 1000)][..], 14_000), (&[(0, 1000)][..], -1000), (&[][..], 0)] {
            let init = init_segment();
            // La lista va justo detras del `tkhd` de la pista de video.
            let at = init.windows(4).position(|w| w == b"tkhd").unwrap() - 4;
            let tkhd_len = u32::from_be_bytes(init[at..at + 4].try_into().unwrap()) as usize;
            let edts = elst(entries);
            let mut patched = cat(&[&init[..at + tkhd_len], &edts, &init[at + tkhd_len..]]);
            for kind in [b"moov", b"trak"] {
                let i = patched.windows(4).position(|w| w == kind).unwrap() - 4;
                let n = u32::from_be_bytes(patched[i..i + 4].try_into().unwrap()) + edts.len() as u32;
                patched[i..i + 4].copy_from_slice(&n.to_be_bytes());
            }
            let mut p = Parser::default();
            p.push(&cat(&[&patched, &media_segment(30_000)]));
            let Some(Item::Init(i)) = p.next(None).unwrap() else { panic!("sin init") };
            assert_eq!(i.track(1).unwrap().shift, shift, "{entries:?}");
            let Some(Item::Media { frames, .. }) = p.next(Some(&i)).unwrap() else { panic!("sin muestras") };
            assert_eq!((frames[0].dts, frames[0].pts), (30_000 + shift, 30_000 + shift), "{entries:?}");
        }
    }

    /// Las entradas de los codecs que se decodifican con los propios: VP9, Opus y FLAC.
    #[test]
    fn vp9_opus_and_flac_tracks() {
        let vp09 = |profile: u8, depth: u8| {
            let vpcc = bx(b"vpcC", &full(1, 0, &[profile, 10, depth << 4 | 2, 1, 1, 1, 0, 0]));
            bx(b"vp09", &cat(&[&[0; 24], &320u16.to_be_bytes(), &240u16.to_be_bytes(), &[0; 50], &vpcc]))
        };
        let audio = |kind: &[u8; 4], child: Vec<u8>| bx(kind, &cat(&[&[0; 16], &2u16.to_be_bytes(), &[0; 6], &(48_000u32 << 16).to_be_bytes(), &child]));
        // Version 0, 2 canales, retardo 312, 44100 Hz de origen, ganancia 0, familia 0.
        let dops = [0, 2, 1, 56, 0, 0, 0xAC, 0x44, 0, 0, 0];
        let mut info = [0u8; 34];
        // 96000 Hz, 2 canales y 24 bits, que la entrada de audio no sabe decir.
        info[10..14].copy_from_slice(&[0x17, 0x70, 0x03, 0x70]);
        let dfla = |block: u8, body: &[u8]| bx(b"dfLa", &full(0, 0, &cat(&[&[block, 0, 0, body.len() as u8], body])));
        let parse = |handler: &[u8; 4], entry: Vec<u8>| {
            let moov = bx(b"moov", &trak(1, 48_000, handler, entry));
            let mut p = Parser::default();
            p.push(&cat(&[&bx(b"ftyp", b"iso6\0\0\0\0"), &moov]));
            match p.next(None) {
                Ok(Some(Item::Init(i))) => Ok(i.tracks[0].codec.clone()),
                other => Err(format!("{other:?}")),
            }
        };
        assert_eq!(parse(b"vide", vp09(0, 8)), Ok(Codec::Vp9 { width: 320, height: 240, par: (1, 1) }));
        assert!(parse(b"vide", vp09(2, 10)).unwrap().is_video());
        // Perfiles que no se decodifican.
        assert!(parse(b"vide", vp09(1, 8)).is_err());
        assert!(parse(b"vide", vp09(2, 12)).is_err());
        let Ok(Codec::Opus { head, channels: 2 }) = parse(b"soun", audio(b"Opus", bx(b"dOps", &dops))) else { panic!("Opus") };
        assert_eq!(head, b"OpusHead\x01\x02\x38\x01\x44\xAC\0\0\0\0\0");
        assert!(parse(b"soun", audio(b"Opus", bx(b"dOps", &dops[..8]))).is_err());
        assert_eq!(parse(b"soun", audio(b"fLaC", dfla(0x80, &info))), Ok(Codec::Flac { info: info.to_vec(), channels: 2, rate: 96_000 }));
        // Que no empiece por STREAMINFO, que mida otra cosa o que no diga la frecuencia.
        assert!(parse(b"soun", audio(b"fLaC", dfla(0x84, &info))).is_err());
        assert!(parse(b"soun", audio(b"fLaC", dfla(0x80, &info[..18]))).is_err());
        assert!(parse(b"soun", audio(b"fLaC", dfla(0x80, &[0; 34]))).is_err());
    }

    #[test]
    fn init_and_media_segments_in_any_pieces() {
        let stream = cat(&[&init_segment(), &media_segment(3000), &media_segment(5000)]);
        for piece in [1usize, 7, 64, stream.len()] {
            let mut p = Parser::default();
            let mut init: Option<Init> = None;
            let mut got = Vec::new();
            for c in stream.chunks(piece) {
                p.push(c);
                while let Some(item) = p.next(init.as_ref()).unwrap() {
                    match item {
                        Item::Init(i) => init = Some(i),
                        Item::Media { frames, data } => got.push((frames, data)),
                    }
                }
            }
            let i = init.unwrap();
            assert_eq!(i.duration, Some(10.0));
            assert_eq!(i.tracks.len(), 2);
            assert_eq!(
                i.tracks[0].codec,
                Codec::Avc { config: vec![1, 0x64, 0, 0x28, 0xFF, 0xE1, 0, 3, 0x67, 1, 2, 1, 0, 2, 0x68, 3], width: 320, height: 180, par: (1, 1) }
            );
            assert_eq!(i.tracks[1].codec, Codec::Aac { config: vec![0x11, 0x90], channels: 2, rate: 48_000 });
            assert_eq!(i.tracks[1].timescale, 48_000);
            assert_eq!(got.len(), 2, "trozos de {piece}");
            let (f, data) = &got[0];
            assert_eq!(f.len(), 2);
            assert_eq!((f[0].dts, f[0].pts, f[0].duration, f[0].key), (3000, 3000, 1000, true));
            assert_eq!((f[1].dts, f[1].pts, f[1].key), (4000, 4006, false));
            assert_eq!(&data[f[0].offset..f[0].offset + f[0].size], &[0, 0, 0, 3, 0x65, 0xAA, 0xBB]);
            assert_eq!(&data[f[1].offset..f[1].offset + f[1].size], &[0, 0, 0, 2, 0x41, 0xCC]);
            assert_eq!(got[1].0[0].dts, 5000);
            assert_eq!(p.pending(), 0);
        }
    }

    /// Fragmentos sin `tfdt`: siguen donde acabo el anterior del mismo archivo, y los de otro
    /// archivo (otra calidad, tras su segmento de inicializacion) empiezan en su principio.
    #[test]
    fn fragments_without_tfdt_count_from_their_own_file() {
        let file = cat(&[&init_segment(), &media_segment_at(None), &media_segment_at(None)]);
        let mut p = Parser::default();
        p.push(&cat(&[&file, &file]));
        let mut init: Option<Init> = None;
        let mut dts = Vec::new();
        while let Some(item) = p.next(init.as_ref()).unwrap() {
            match item {
                Item::Init(i) => init = Some(i),
                Item::Media { frames, .. } => dts.extend(frames.iter().map(|f| f.dts)),
            }
        }
        assert_eq!(dts, [0, 1000, 2000, 3000, 0, 1000, 2000, 3000]);
    }

    #[test]
    fn annex_b_from_avcc() {
        let (len, sets) = avc_parameter_sets(&[1, 0x64, 0, 0x28, 0xFF, 0xE1, 0, 3, 0x67, 1, 2, 1, 0, 2, 0x68, 3]).unwrap();
        assert_eq!((len, sets.len()), (4, 2));
        let mut out = Vec::new();
        avc_to_annexb(&[0, 0, 0, 2, 0x65, 9, 0, 0, 0, 1, 0x06], 4, &sets[..1], &mut out).unwrap();
        assert_eq!(out, [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x65, 9, 0, 0, 0, 1, 0x06]);
        assert!(avc_to_annexb(&[0, 0, 0, 9, 1], 4, &[], &mut out).is_none());
    }

    #[test]
    fn hostile_input_is_an_error_not_a_panic() {
        let good = cat(&[&init_segment(), &media_segment(0)]);
        let mut s = 0x2545_F491_4F6C_DD1Du64;
        for round in 0..3000 {
            let mut d = good.clone();
            for _ in 0..1 + round % 8 {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                let i = (s as usize) % d.len();
                d[i] = (s >> 32) as u8;
            }
            let cut = if round % 5 == 0 { (s as usize) % d.len() } else { d.len() };
            let mut p = Parser::default();
            p.push(&d[..cut]);
            let mut init = None;
            while let Ok(Some(item)) = p.next(init.as_ref()) {
                if let Item::Init(i) = item {
                    init = Some(i);
                }
            }
        }
        // Medios antes de la inicializacion, cifrado y caja sin fin.
        let mut p = Parser::default();
        p.push(&media_segment(0)[8..]);
        assert!(p.next(None).is_err());
        let mut enc = init_segment();
        let at = enc.windows(4).position(|w| w == b"avc1").unwrap();
        enc[at..at + 4].copy_from_slice(b"encv");
        let mut p = Parser::default();
        p.push(&enc);
        assert_eq!(p.next(None), Err(Error::Unsupported("contenido cifrado")));
        let mut p = Parser::default();
        p.push(&[0, 0, 0, 0, b'm', b'd', b'a', b't']);
        assert!(p.next(None).is_err());
    }
}
