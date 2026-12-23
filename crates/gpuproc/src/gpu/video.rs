//! Decodificacion de video por hardware dentro del proceso de GPU.
//!
//! H.264 va por el decodificador de Media Foundation con DXVA. HEVC y VP9 van directamente al
//! decodificador de Direct3D 11: el flujo lo analizan `rsm-media::hevc` (POC, referencias, DPB y
//! las estructuras de DXVA) y `rsm-media::vp9` (cabecera sin comprimir y ranuras de referencia;
//! la cabecera comprimida la lee el hardware), y aqui solo se ejecuta lo que deciden. Nunca hay
//! HEVC por software; VP9 cae al decodificador propio del proceso de medios.
//! Cada fotograma se copia (en la GPU) a una textura propia, que se queda aqui con un numero; el
//! proceso de medios decide cuando toca mostrarlo y el navegador lo pide al presentar.

use rsm_media::{hevc, vp9};
use rsm_protocol::gpu::{FromGpu, MAX_VIDEO_IN_FLIGHT, ToGpu, VIDEO_AHEAD, VIDEO_CODEC_H264, VIDEO_CODEC_HEVC, VIDEO_CODEC_VP9};
use rsm_sys::gpu::{Device, HwCodec, HwDecoder, VideoTexture, hw_buffer, yuv_matrix};
use rsm_sys::media::{ColorMatrix, Packet, VideoDecoder, VideoFrame};
use std::collections::{HashMap, VecDeque};
use std::io;

/// Flujos de video a la vez.
const MAX_STREAMS: usize = 32;
/// Fotogramas guardados por flujo: todos los que el reproductor aun puede mostrar (los de las
/// muestras que tiene en camino, los que ha recogido y el que se ve). Con menos, al decodificar en
/// rafaga (tras un salto) se tiraba el que iba a mostrar: video en negro o congelado. Si no los
/// suelta, se descartan los mas antiguos que no se ven.
const MAX_FRAMES: usize = MAX_VIDEO_IN_FLIGHT + VIDEO_AHEAD + 1;
/// Texturas libres que se guardan para reutilizar, por flujo.
const MAX_FREE: usize = 4;
/// Memoria de video de los flujos: superficies de los decodificadores (los propios y, estimadas,
/// las de Media Foundation) y texturas de los fotogramas copiados. Un 8K de 10 bits con sus 10
/// superficies son ~1 GiB, y cada fotograma copiado ~107 MB.
const MAX_VIDEO_BYTES: u64 = 2 << 30;
/// La parte que pueden usar los flujos de un mismo renderer: un sitio no deja sin memoria de
/// video a los demas.
const MAX_OWNER_BYTES: u64 = 3 << 29;
/// Superficies que se suponen a un decodificador H.264 de Media Foundation (las reserva el
/// sistema: hasta 16 referencias y las de salida).
const MF_SURFACES: u8 = 20;
/// Fotogramas copiados que se conservan como minimo aunque falte memoria: el que se ve y el
/// siguiente.
const MIN_FRAMES: usize = 2;
/// Cambios de configuracion (decodificador nuevo) seguidos como mucho, y paquetes que tienen que
/// pasar para poder hacer uno mas: crear un decodificador cuesta memoria y tiempo del controlador.
const RECONFIG_BURST: u32 = 8;
const RECONFIG_EVERY: u32 = 16;

/// Ritmo de cambios de configuracion de un flujo, contado en paquetes (no en tiempo).
#[derive(Debug)]
struct Reconfigs {
    tokens: u32,
    packets: u32,
}

impl Reconfigs {
    fn new() -> Reconfigs {
        Reconfigs { tokens: RECONFIG_BURST, packets: 0 }
    }

    fn packet(&mut self) {
        self.packets += 1;
        if self.packets >= RECONFIG_EVERY {
            self.packets = 0;
            self.tokens = (self.tokens + 1).min(RECONFIG_BURST);
        }
    }

    fn allow(&mut self) -> bool {
        let ok = self.tokens > 0;
        self.tokens = self.tokens.saturating_sub(1);
        ok
    }
}

/// Bytes de las superficies de un decodificador (NV12 o P010, alineadas a 16).
fn decoder_bytes(width: u32, height: u32, ten_bit: bool, surfaces: u8) -> u64 {
    let (w, h) = (u64::from(width.next_multiple_of(16)), u64::from(height.next_multiple_of(16)));
    w * h * 3 / 2 * if ten_bit { 2 } else { 1 } * u64::from(surfaces)
}

/// Si un decodificador nuevo de ese tamano cabe: lado, pixeles y memoria que queda (`budget`).
fn configure_ok(width: u32, height: u32, ten_bit: bool, surfaces: u8, budget: u64) -> Result<u64, &'static str> {
    if width.max(height) > rsm_media::MAX_VIDEO_SIDE || u64::from(width) * u64::from(height) > rsm_media::MAX_VIDEO_PIXELS {
        return Err("fotograma demasiado grande");
    }
    let need = decoder_bytes(width, height, ten_bit, surfaces);
    if need > budget {
        return Err("sin memoria de video para otro decodificador");
    }
    Ok(need)
}

/// Textura, zona visible (uv) y matriz de color de un fotograma.
pub type Shown<'a> = (&'a VideoTexture, [f32; 4], [[f32; 4]; 3]);

struct Frame {
    id: u32,
    tex: VideoTexture,
    uv: [f32; 4],
    matrix: [[f32; 4]; 3],
}

/// Analizador propio de un codec que va directamente a Direct3D.
enum Parser {
    Hevc(hevc::Decoder),
    Vp9(vp9::Decoder),
}

/// HEVC o VP9: el analizador propio y el decodificador de Direct3D que crea su primer fotograma
/// de arranque (IRAP o fotograma clave).
pub struct Own {
    parser: Parser,
    hw: Option<(HwDecoder, u32, u32)>,
    /// Memoria de video que este flujo puede usar ahora (la que dejan los demas).
    budget: u64,
    /// La que usan sus superficies.
    bytes: u64,
    reconfigs: Reconfigs,
}

impl Own {
    fn new(parser: Parser, budget: u64) -> Own {
        Own { parser, hw: None, budget, bytes: 0, reconfigs: Reconfigs::new() }
    }

    /// Si se puede crear un decodificador nuevo: tamano, memoria y ritmo de cambios. Devuelve
    /// los bytes de sus superficies.
    fn admit(&mut self, width: u32, height: u32, ten_bit: bool, surfaces: u8) -> io::Result<u64> {
        // Lo que se suelta (el decodificador anterior) vuelve al presupuesto.
        let need = configure_ok(width, height, ten_bit, surfaces, self.budget.saturating_add(self.bytes)).map_err(unsupported)?;
        if !self.reconfigs.allow() {
            return Err(unsupported("demasiados cambios de configuracion"));
        }
        Ok(need)
    }
}

/// Un decodificador por hardware de cualquier codec.
pub enum Decoder {
    /// Media Foundation (H.264).
    Mf(VideoDecoder),
    Own(Box<Own>),
}

/// Punto de entrada de la decodificacion por hardware: el decodificador para `codec`
/// (`VIDEO_CODEC_*`) sobre el dispositivo del proceso de GPU. Para anadir un codec basta con
/// devolver aqui su decodificador: uno de Media Foundation que entregue NV12 en texturas DXGI
/// (como [`VideoDecoder::h264_gpu`]) u otro analizado aqui como [`Own`]. Lo demas (copias,
/// numeros de fotograma, composicion y caida a software) no depende del codec.
/// `budget`: memoria de video que dejan los demas flujos (y los fotogramas de este).
pub fn open_decoder(codec: u8, width: u32, height: u32, config: &[u8], dev: &Device, budget: u64) -> io::Result<Decoder> {
    match codec {
        // Con baja latencia: sin ella retiene una docena de fotogramas, y con Media Source
        // Extensions el reloj se para antes del final de lo anadido. El orden no cambia.
        VIDEO_CODEC_H264 => VideoDecoder::h264_gpu(width, height, config, dev, true).map(Decoder::Mf),
        VIDEO_CODEC_HEVC => {
            if !dev.supports_hw_codec(HwCodec::HevcMain) {
                return Err(io::Error::new(io::ErrorKind::Unsupported, "sin HEVC por hardware"));
            }
            let mut h = Own::new(Parser::Hevc(hevc::Decoder::new()), budget);
            // Los VPS/SPS/PPS del contenedor, antes que la primera muestra.
            let mut ignored = Vec::new();
            h.feed(dev, config, 0, 0, &mut ignored)?;
            Ok(Decoder::Own(Box::new(h)))
        }
        // VP9 no tiene configuracion previa: todo va en la cabecera de cada fotograma clave.
        VIDEO_CODEC_VP9 => {
            if !dev.supports_hw_codec(HwCodec::Vp9Profile0) {
                return Err(io::Error::new(io::ErrorKind::Unsupported, "sin VP9 por hardware"));
            }
            Ok(Decoder::Own(Box::new(Own::new(Parser::Vp9(vp9::Decoder::new()), budget))))
        }
        _ => Err(io::Error::new(io::ErrorKind::Unsupported, "codec sin decodificador por hardware")),
    }
}

/// Copia de un fotograma del decodificador a una textura propia.
type CopyFn<'a> = Box<dyn FnOnce(&VideoTexture) -> io::Result<()> + 'a>;
/// Superficie que sale de un analizador propio: superficie, tiempo, duracion, recorte y color de
/// la VUI (HEVC).
type OwnOut = (u8, i64, i64, (u32, u32, u32, u32), hevc::VuiColor);

/// Fotograma listo en una superficie del decodificador: se copia a una textura propia.
struct Ready<'a> {
    copy: CopyFn<'a>,
    coded: (u32, u32),
    crop: (u32, u32, u32, u32),
    ten_bit: bool,
    matrix: u8,
    full_range: bool,
    /// Proporcion de los pixeles: el fotograma se anuncia con su ancho ya estirado.
    par: (u32, u32),
    time: i64,
    duration: i64,
}

fn unsupported(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, why)
}

impl Own {
    /// Ejecuta los eventos de una unidad de acceso (HEVC) o un paquete (VP9). Las superficies que
    /// salen van a `ready` (tiempo, duracion, superficie, recorte).
    fn feed(&mut self, dev: &Device, au: &[u8], time: i64, duration: i64, ready: &mut Vec<OwnOut>) -> io::Result<()> {
        self.reconfigs.packet();
        let events = match &mut self.parser {
            Parser::Hevc(p) => p.feed(au, time, duration).map_err(|hevc::Error::Unsupported(why)| unsupported(why))?,
            Parser::Vp9(p) => p.feed(au, time, duration).map_err(|e| match e {
                vp9::Error::Unsupported(why) => unsupported(why),
                vp9::Error::Invalid(why) => io::Error::new(io::ErrorKind::InvalidData, why),
            })?,
        };
        self.run(dev, events, ready)
    }

    fn flush(&mut self) {
        match &mut self.parser {
            Parser::Hevc(p) => p.flush(),
            Parser::Vp9(p) => p.flush(),
        }
    }

    /// Lo que el analizador retiene (VP9 no reordena: nada).
    fn drain(&mut self) -> Vec<hevc::Event> {
        match &mut self.parser {
            Parser::Hevc(p) => p.drain(),
            Parser::Vp9(_) => Vec::new(),
        }
    }

    /// Matriz de color y rango de lo que sale. HEVC: la matriz y el rango de la VUI (`vui`); sin
    /// ella, BT.709 en alta definicion y BT.601 si no. VP9: los de su cabecera.
    fn color(&self, height: u32, vui: hevc::VuiColor) -> (u8, bool) {
        match &self.parser {
            Parser::Hevc(_) => (vui.matrix(height), vui.full_range),
            Parser::Vp9(p) => p.color(),
        }
    }

    fn hw_codec(&self, ten_bit: bool) -> HwCodec {
        match (&self.parser, ten_bit) {
            (Parser::Hevc(_), false) => HwCodec::HevcMain,
            (Parser::Hevc(_), true) => HwCodec::HevcMain10,
            (Parser::Vp9(_), false) => HwCodec::Vp9Profile0,
            (Parser::Vp9(_), true) => HwCodec::Vp9Profile2,
        }
    }

    fn run(&mut self, dev: &Device, events: Vec<hevc::Event>, ready: &mut Vec<OwnOut>) -> io::Result<()> {
        for e in events {
            match e {
                hevc::Event::Configure { width, height, ten_bit, surfaces } => {
                    let codec = self.hw_codec(ten_bit);
                    if ten_bit && !dev.supports_hw_codec(codec) {
                        return Err(unsupported("sin 10 bits por hardware"));
                    }
                    // Lo que un flujo hostil podria reservar: tamano (nivel 6.2), memoria de video
                    // entre todos y ritmo de decodificadores nuevos.
                    let need = self.admit(width, height, ten_bit, surfaces)?;
                    // El anterior se suelta antes de crear el nuevo (memoria de video).
                    self.hw = None;
                    self.bytes = 0;
                    self.hw = Some((HwDecoder::new(dev, codec, width, height, u32::from(surfaces))?, width, height));
                    self.bytes = need;
                }
                hevc::Event::Decode(job) => {
                    let Some((hw, ..)) = &self.hw else { continue };
                    let mut bufs: Vec<(u32, &[u8])> = vec![(hw_buffer::PICTURE_PARAMETERS, &job.pic_params)];
                    if let Some(q) = &job.qmatrix {
                        bufs.push((hw_buffer::INVERSE_QUANTIZATION_MATRIX, q));
                    }
                    bufs.push((hw_buffer::BITSTREAM, &job.bitstream));
                    bufs.push((hw_buffer::SLICE_CONTROL, &job.slices));
                    hw.decode(u32::from(job.slot), &bufs)?;
                }
                hevc::Event::Output { slot, time, duration, crop, color } => ready.push((slot, time, duration, crop, color)),
            }
        }
        Ok(())
    }
}

struct Stream {
    dec: Decoder,
    /// Renderer del que es (lo dice el navegador): comparte con sus otros flujos
    /// [`MAX_OWNER_BYTES`].
    owner: u32,
    /// Memoria de video que puede usar ahora (la que dejan los demas).
    budget: u64,
    /// Superficies estimadas de Media Foundation.
    mf_bytes: u64,
    generation: u32,
    next: u32,
    frames: VecDeque<Frame>,
    free: Vec<VideoTexture>,
    shown: Option<u32>,
}

#[derive(Default)]
pub struct Videos {
    streams: HashMap<u32, Stream>,
}

fn clip(s: &str) -> String {
    s.chars().take(200).collect()
}

/// Memoria de video que puede usar un flujo: lo que dejan los demas flujos, en total y de su
/// renderer. `others`: (renderer, bytes) de cada uno de los demas.
fn budget_for(owner: u32, others: impl Iterator<Item = (u32, u64)>) -> u64 {
    let (mut all, mut mine) = (0u64, 0u64);
    for (o, b) in others {
        all = all.saturating_add(b);
        if o == owner {
            mine = mine.saturating_add(b);
        }
    }
    MAX_VIDEO_BYTES.saturating_sub(all).min(MAX_OWNER_BYTES.saturating_sub(mine))
}

impl Videos {
    /// Memoria de video que puede usar `stream` (de `owner`).
    fn budget(&self, stream: u32, owner: u32) -> u64 {
        budget_for(owner, self.streams.iter().filter(|(k, _)| **k != stream).map(|(_, s)| (s.owner, s.bytes())))
    }

    /// Actualiza el presupuesto de `stream` antes de trabajar con el.
    fn rebudget(&mut self, stream: u32) {
        let Some(owner) = self.streams.get(&stream).map(|s| s.owner) else { return };
        let budget = self.budget(stream, owner);
        if let Some(s) = self.streams.get_mut(&stream) {
            s.set_budget(budget);
        }
    }

    pub fn handle(&mut self, dev: &Device, m: ToGpu) -> Vec<FromGpu> {
        match m {
            ToGpu::VideoOpen { stream, owner, codec, width, height, config } => {
                if self.streams.len() >= MAX_STREAMS && !self.streams.contains_key(&stream) {
                    return vec![FromGpu::VideoOpened { stream, ok: false, message: "demasiados videos".into() }];
                }
                // Lo que tuviera ese flujo se suelta antes de contar.
                self.streams.remove(&stream);
                let budget = self.budget(stream, owner);
                // Media Foundation reserva sus superficies sin decirlo: se estiman con el tamano
                // que declara la pista.
                let mf_bytes = if codec == rsm_protocol::gpu::VIDEO_CODEC_H264 {
                    match configure_ok(width, height, false, MF_SURFACES, budget) {
                        Ok(b) => b,
                        Err(why) => return vec![FromGpu::VideoOpened { stream, ok: false, message: why.into() }],
                    }
                } else {
                    0
                };
                match open_decoder(codec, width, height, &config.0, dev, budget) {
                    Ok(dec) => {
                        self.streams.insert(
                            stream,
                            Stream { dec, owner, budget, mf_bytes, generation: 0, next: 1, frames: VecDeque::new(), free: Vec::new(), shown: None },
                        );
                        vec![FromGpu::VideoOpened { stream, ok: true, message: String::new() }]
                    }
                    Err(e) => vec![FromGpu::VideoOpened { stream, ok: false, message: clip(&e.to_string()) }],
                }
            }
            ToGpu::VideoPacket { stream, generation, time, duration, key, data } => {
                self.rebudget(stream);
                let Some(s) = self.streams.get_mut(&stream) else { return vec![] };
                if generation != s.generation {
                    return vec![];
                }
                let mut out = Vec::new();
                if let Err(e) = s.packet(dev, stream, &data.0, time, duration, key, &mut out) {
                    out.push(FromGpu::VideoError { stream, message: clip(&e.to_string()) });
                }
                out
            }
            ToGpu::VideoFlush { stream, generation } => {
                if let Some(s) = self.streams.get_mut(&stream) {
                    match &mut s.dec {
                        Decoder::Mf(d) => d.flush(),
                        Decoder::Own(h) => h.flush(),
                    }
                    s.generation = generation;
                    let shown = s.shown;
                    let gone: Vec<Frame> = s.frames.drain(..).collect();
                    for f in gone {
                        if Some(f.id) == shown {
                            s.frames.push_back(f);
                        } else {
                            s.recycle(f.tex);
                        }
                    }
                }
                vec![]
            }
            ToGpu::VideoDrain { stream, generation } => {
                self.rebudget(stream);
                let Some(s) = self.streams.get_mut(&stream) else { return vec![] };
                if generation != s.generation {
                    return vec![];
                }
                let mut out = Vec::new();
                if let Err(e) = s.drain(dev, stream, &mut out) {
                    out.push(FromGpu::VideoError { stream, message: clip(&e.to_string()) });
                }
                out.push(FromGpu::VideoDrained { stream, generation });
                out
            }
            ToGpu::VideoRelease { stream, frame } => {
                if let Some(s) = self.streams.get_mut(&stream) {
                    let shown = s.shown;
                    while s.frames.front().is_some_and(|f| f.id <= frame && Some(f.id) != shown) {
                        let f = s.frames.pop_front().expect("hay fotograma");
                        s.recycle(f.tex);
                    }
                }
                vec![]
            }
            ToGpu::VideoClose { stream } => {
                self.streams.remove(&stream);
                vec![]
            }
            _ => vec![],
        }
    }

    /// Textura, zona visible y matriz de color de un fotograma que se va a mostrar.
    /// El fotograma `frame` del flujo o, si ya no esta (el navegador pide uno que se descarto),
    /// el ultimo que se mostro: la caja nunca se queda sin imagen por eso.
    pub fn frame(&self, stream: u32, frame: u32) -> Option<Shown<'_>> {
        let s = self.streams.get(&stream)?;
        let f = s.frames.iter().find(|f| f.id == frame).or_else(|| s.frames.iter().find(|f| Some(f.id) == s.shown))?;
        Some((&f.tex, f.uv, f.matrix))
    }

    /// Fotograma para leerlo (WebGL, lienzo 2D): `frame` si sigue aqui; si no, el mas cercano
    /// anterior o, si no lo hay, el primero que queda (el navegador conoce el ultimo que pidio
    /// mostrar, y puede no haber llegado aun o haberse soltado ya).
    pub fn frame_for_read(&self, stream: u32, frame: u32) -> Option<Shown<'_>> {
        let s = self.streams.get(&stream)?;
        let f =
            s.frames.iter().find(|f| f.id == frame).or_else(|| s.frames.iter().filter(|f| f.id < frame).max_by_key(|f| f.id)).or_else(|| s.frames.front())?;
        Some((&f.tex, f.uv, f.matrix))
    }

    /// Se mostro `frame`: lo anterior ya no hace falta.
    pub fn shown(&mut self, stream: u32, frame: u32) {
        let Some(s) = self.streams.get_mut(&stream) else { return };
        if !s.frames.iter().any(|f| f.id == frame) {
            return;
        }
        s.shown = Some(frame);
        while s.frames.front().is_some_and(|f| f.id < frame) {
            let f = s.frames.pop_front().expect("hay fotograma");
            s.recycle(f.tex);
        }
    }
}

fn mf_ready<'a>(f: &VideoFrame) -> Ready<'a> {
    let fmt = f.format;
    let m = match fmt.matrix {
        ColorMatrix::Bt601 => 0,
        ColorMatrix::Bt709 => 1,
        ColorMatrix::Bt2020 => 2,
    };
    Ready {
        copy: Box::new(|_| Ok(())),
        coded: (fmt.coded_width & !1, fmt.coded_height & !1),
        crop: (fmt.crop_x, fmt.crop_y, fmt.width, fmt.height),
        ten_bit: false,
        matrix: m,
        full_range: fmt.full_range,
        par: fmt.par,
        time: f.time,
        duration: f.duration,
    }
}

impl Stream {
    /// Bytes de las texturas de los fotogramas copiados (los guardados y los libres).
    fn texture_bytes(&self) -> u64 {
        self.frames.iter().map(|f| &f.tex).chain(&self.free).map(|t| decoder_bytes(t.width(), t.height(), t.ten_bit(), 1)).sum()
    }

    /// Memoria de video del flujo: decodificador y fotogramas copiados.
    fn bytes(&self) -> u64 {
        let dec = match &self.dec {
            Decoder::Mf(_) => self.mf_bytes,
            Decoder::Own(h) => h.bytes,
        };
        dec.saturating_add(self.texture_bytes())
    }

    fn set_budget(&mut self, budget: u64) {
        self.budget = budget;
        let textures = self.texture_bytes();
        if let Decoder::Own(h) = &mut self.dec {
            h.budget = budget.saturating_sub(textures).saturating_sub(h.bytes);
        }
    }

    /// Hace sitio para `need` bytes mas: suelta texturas libres y luego los fotogramas mas
    /// antiguos que no se ven, sin bajar de [`MIN_FRAMES`]. `false` si aun asi no cabe.
    fn make_room(&mut self, need: u64) -> bool {
        loop {
            if self.bytes().saturating_add(need) <= self.budget {
                return true;
            }
            if self.free.pop().is_some() {
                continue;
            }
            let shown = self.shown;
            match self.frames.iter().position(|f| Some(f.id) != shown) {
                Some(i) if self.frames.len() > MIN_FRAMES => {
                    self.frames.remove(i);
                }
                _ => return false,
            }
        }
    }

    fn recycle(&mut self, tex: VideoTexture) {
        if self.free.len() < MAX_FREE {
            self.free.push(tex);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn packet(&mut self, dev: &Device, stream: u32, data: &[u8], time: i64, duration: i64, key: bool, out: &mut Vec<FromGpu>) -> io::Result<()> {
        match &mut self.dec {
            Decoder::Mf(_) => {
                let p = Packet::new(0, data, time, duration, key)?;
                // Si no acepta la entrada, primero hay que sacar lo que tiene.
                for _ in 0..64 {
                    let Decoder::Mf(d) = &mut self.dec else { break };
                    if d.push(&p)? {
                        break;
                    }
                    if !self.pull_mf(dev, stream, out)? {
                        break;
                    }
                }
                while self.pull_mf(dev, stream, out)? {}
                Ok(())
            }
            Decoder::Own(h) => {
                let mut ready = Vec::new();
                h.feed(dev, data, time, duration, &mut ready)?;
                self.keep_own(dev, stream, ready, out)
            }
        }
    }

    fn drain(&mut self, dev: &Device, stream: u32, out: &mut Vec<FromGpu>) -> io::Result<()> {
        match &mut self.dec {
            Decoder::Mf(d) => {
                d.drain();
                while self.pull_mf(dev, stream, out)? {}
                Ok(())
            }
            Decoder::Own(h) => {
                let events = h.drain();
                let mut ready = Vec::new();
                h.run(dev, events, &mut ready)?;
                self.keep_own(dev, stream, ready, out)
            }
        }
    }

    /// Saca un fotograma de Media Foundation si hay. `false` si hace falta mas entrada.
    fn pull_mf(&mut self, dev: &Device, stream: u32, out: &mut Vec<FromGpu>) -> io::Result<bool> {
        let Decoder::Mf(d) = &mut self.dec else { return Ok(false) };
        let Some(f) = d.pull()? else { return Ok(false) };
        let mut r = mf_ready(&f);
        r.copy = Box::new(move |dst| f.copy_to_gpu(dev, dst));
        self.keep(dev, stream, r, out)?;
        Ok(true)
    }

    fn keep_own(&mut self, dev: &Device, stream: u32, ready: Vec<OwnOut>, out: &mut Vec<FromGpu>) -> io::Result<()> {
        for (slot, time, duration, crop, vui) in ready {
            let Decoder::Own(h) = &self.dec else { return Ok(()) };
            let Some((hw, w, hgt)) = &h.hw else { continue };
            let (coded, ten_bit) = ((*w & !1, *hgt & !1), hw.ten_bit());
            let (matrix, full_range) = h.color(crop.3, vui);
            // Se copia aqui mismo: la superficie puede reutilizarse en la siguiente imagen.
            let tex = self.texture(dev, coded, ten_bit)?;
            let Decoder::Own(h) = &self.dec else { return Ok(()) };
            let Some((hw, ..)) = &h.hw else { continue };
            hw.copy_to(dev, u32::from(slot), &tex)?;
            // VP9 puede mostrar un fotograma menor que las superficies (referencias escaladas).
            let crop = (crop.0, crop.1, crop.2.min(coded.0), crop.3.min(coded.1));
            self.push_frame(stream, tex, coded, crop, matrix, full_range, time, duration, out);
        }
        Ok(())
    }

    fn texture(&mut self, dev: &Device, (w, h): (u32, u32), ten_bit: bool) -> io::Result<VideoTexture> {
        if let Some(i) = self.free.iter().position(|t| (t.width(), t.height(), t.ten_bit()) == (w, h, ten_bit)) {
            return Ok(self.free.swap_remove(i));
        }
        if !self.make_room(decoder_bytes(w, h, ten_bit, 1)) {
            return Err(unsupported("sin memoria de video para el fotograma"));
        }
        dev.create_video_texture_as(w, h, ten_bit)
    }

    fn keep(&mut self, dev: &Device, stream: u32, r: Ready, out: &mut Vec<FromGpu>) -> io::Result<()> {
        let tex = self.texture(dev, r.coded, r.ten_bit)?;
        (r.copy)(&tex)?;
        self.push_frame(stream, tex, r.coded, r.crop, r.matrix, r.full_range, r.time, r.duration, out);
        if let Some(FromGpu::VideoFrame { width, .. }) = out.last_mut() {
            let shown = u64::from(*width) * u64::from(r.par.0.max(1)) / u64::from(r.par.1.max(1));
            *width = shown.clamp(1, u64::from(rsm_media::MAX_VIDEO_SIDE)) as u32;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn push_frame(
        &mut self,
        stream: u32,
        tex: VideoTexture,
        (w, h): (u32, u32),
        crop: (u32, u32, u32, u32),
        matrix: u8,
        full_range: bool,
        time: i64,
        duration: i64,
        out: &mut Vec<FromGpu>,
    ) {
        if self.frames.len() >= MAX_FRAMES {
            // El reproductor no suelta lo que no muestra: fuera el mas antiguo que no se ve.
            if let Some(i) = self.frames.iter().position(|x| Some(x.id) != self.shown) {
                let old = self.frames.remove(i).expect("indice valido");
                self.recycle(old.tex);
            }
        }
        let id = self.next;
        self.next = self.next.wrapping_add(1).max(1);
        let (cw, ch) = (w as f32, h as f32);
        let (x, y, vw, vh) = crop;
        let uv = [x as f32 / cw, y as f32 / ch, (x + vw) as f32 / cw, (y + vh) as f32 / ch];
        self.frames.push_back(Frame { id, tex, uv, matrix: yuv_matrix(matrix, full_range) });
        out.push(FromGpu::VideoFrame {
            stream,
            generation: self.generation,
            frame: id,
            time: time.max(0),
            duration: duration.max(0),
            width: vw.max(1),
            height: vh.max(1),
            matrix,
            full_range,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
    /// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
    fn omitida(motivo: impl std::fmt::Display) {
        let prueba = std::thread::current().name().unwrap_or("?").to_string();
        let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
    }

    /// Lado, pixeles (nivel 6.2) y memoria de video: lo que un flujo hostil podria reservar.
    #[test]
    fn decoder_size_and_memory_are_bounded() {
        assert!(configure_ok(8192, 4352, true, 10, MAX_VIDEO_BYTES).is_ok());
        assert!(configure_ok(4352, 8192, false, 10, MAX_VIDEO_BYTES).is_ok());
        assert_eq!(configure_ok(8193, 16, false, 10, MAX_VIDEO_BYTES), Err("fotograma demasiado grande"));
        assert_eq!(configure_ok(8192, 8192, false, 10, MAX_VIDEO_BYTES), Err("fotograma demasiado grande"), "cada lado cabe, el area no");
        let one = decoder_bytes(3840, 2160, false, 10);
        assert_eq!(one, 3840 * 2160 * 3 / 2 * 10);
        assert_eq!(configure_ok(3840, 2160, false, 10, one), Ok(one));
        assert_eq!(configure_ok(3840, 2160, false, 10, one - 1), Err("sin memoria de video para otro decodificador"));
        assert_eq!(decoder_bytes(1, 1, true, 1), 16 * 16 * 3);
    }

    /// `Own::run` crea los decodificadores tras `admit`: el noveno cambio seguido se rechaza
    /// (aunque quepa) y vuelve a valer tras `RECONFIG_EVERY` paquetes.
    #[test]
    fn own_rejects_the_ninth_reconfiguration() {
        let mut own = Own::new(Parser::Vp9(vp9::Decoder::new()), MAX_VIDEO_BYTES);
        for i in 0..RECONFIG_BURST {
            assert!(own.admit(640 + 2 * i, 360, false, 10).is_ok(), "cambio {i}");
        }
        let e = own.admit(640, 360, false, 10).unwrap_err();
        assert_eq!((e.kind(), e.to_string()), (io::ErrorKind::Unsupported, "demasiados cambios de configuracion".to_string()));
        for _ in 0..RECONFIG_EVERY {
            own.reconfigs.packet();
        }
        assert!(own.admit(640, 360, false, 10).is_ok());
        // Sin memoria: lo que queda mas lo que ocupa el decodificador actual.
        let mut own = Own::new(Parser::Vp9(vp9::Decoder::new()), 0);
        own.bytes = decoder_bytes(640, 360, false, 10);
        assert!(own.admit(640, 360, false, 10).is_ok(), "el anterior se suelta");
        assert!(own.admit(1280, 720, false, 10).is_err());
    }

    /// Cada renderer usa como mucho su parte; entre todos, el total.
    #[test]
    fn video_memory_is_shared_per_renderer() {
        assert_eq!(budget_for(1, std::iter::empty()), MAX_OWNER_BYTES);
        assert_eq!(budget_for(1, [(1, MAX_OWNER_BYTES - 5)].into_iter()), 5);
        assert_eq!(budget_for(1, [(1, MAX_OWNER_BYTES + 5)].into_iter()), 0);
        assert_eq!(budget_for(2, [(1, MAX_OWNER_BYTES)].into_iter()), MAX_VIDEO_BYTES - MAX_OWNER_BYTES);
        assert_eq!(budget_for(3, [(1, MAX_OWNER_BYTES), (2, MAX_VIDEO_BYTES - MAX_OWNER_BYTES)].into_iter()), 0);
        // Un 8K de 10 bits con sus superficies y dos fotogramas copiados cabe en la parte de un renderer.
        let big = decoder_bytes(8192, 4352, true, 10) + 2 * decoder_bytes(8192, 4352, true, 1);
        assert!(big <= MAX_OWNER_BYTES, "{big}");
    }

    /// `Videos` reparte con el dueno de cada flujo: sin contarse a si mismo, con lo de los demas
    /// flujos de su renderer y lo de todos.
    #[test]
    fn streams_are_budgeted_by_their_owner() {
        const G: u64 = 1 << 30;
        let stream = |owner: u32, bytes: u64| {
            let mut own = Own::new(Parser::Vp9(vp9::Decoder::new()), 0);
            own.bytes = bytes;
            Stream {
                dec: Decoder::Own(Box::new(own)),
                owner,
                budget: 0,
                mf_bytes: 0,
                generation: 0,
                next: 1,
                frames: VecDeque::new(),
                free: Vec::new(),
                shown: None,
            }
        };
        let mut v = Videos::default();
        v.streams.insert(1, stream(10, G / 4));
        v.streams.insert(2, stream(10, G));
        v.streams.insert(3, stream(20, G / 10));
        // El 1: del total quedan 2 - 1,1 GiB; de su renderer, 1,5 - 1 GiB.
        assert_eq!(v.budget(1, 10), (MAX_OWNER_BYTES - G).min(MAX_VIDEO_BYTES - G - G / 10));
        assert_eq!(v.budget(1, 10), MAX_OWNER_BYTES - G);
        // El 2, al trabajar con el: su renderer tiene 0,25 GiB en el 1.
        v.rebudget(2);
        assert_eq!(v.streams[&2].budget, (MAX_OWNER_BYTES - G / 4).min(MAX_VIDEO_BYTES - G / 4 - G / 10));
        assert_eq!(v.streams[&2].budget, MAX_OWNER_BYTES - G / 4);
        // El 3, solo en su renderer: lo que deja el total.
        v.rebudget(3);
        assert_eq!(v.streams[&3].budget, MAX_VIDEO_BYTES - G - G / 4);
    }

    /// Cada paquete y cada vaciado recalculan el presupuesto del flujo antes de nada (aunque luego
    /// se descarten por ser de otra generacion): otro flujo que crecio le deja menos.
    #[test]
    fn packets_and_drains_rebudget_their_stream() {
        const G: u64 = 1 << 30;
        let Ok(dev) = Device::create(rsm_sys::gpu::Driver::Warp, false) else {
            omitida("sin WARP");
            return;
        };
        let stream = |owner: u32, bytes: u64| {
            let mut own = Own::new(Parser::Vp9(vp9::Decoder::new()), 0);
            own.bytes = bytes;
            Stream {
                dec: Decoder::Own(Box::new(own)),
                owner,
                budget: 0,
                mf_bytes: 0,
                generation: 0,
                next: 1,
                frames: VecDeque::new(),
                free: Vec::new(),
                shown: None,
            }
        };
        let mut v = Videos::default();
        v.streams.insert(1, stream(10, G));
        v.streams.insert(2, stream(10, 0));
        v.streams.get_mut(&2).unwrap().budget = MAX_VIDEO_BYTES;
        let stale = 7;
        let packet = ToGpu::VideoPacket { stream: 2, generation: stale, time: 0, duration: 1, key: true, data: rsm_protocol::Bytes(vec![0]) };
        assert!(v.handle(&dev, packet).is_empty());
        assert_eq!(v.streams[&2].budget, MAX_OWNER_BYTES - G, "tras un paquete");
        // El otro crece: el vaciado lo vuelve a contar.
        if let Decoder::Own(h) = &mut v.streams.get_mut(&1).unwrap().dec {
            h.bytes = G + G / 4;
        }
        assert!(v.handle(&dev, ToGpu::VideoDrain { stream: 2, generation: stale }).is_empty());
        assert_eq!(v.streams[&2].budget, MAX_OWNER_BYTES - G - G / 4, "tras un vaciado");
    }

    /// Tras un salto el reproductor manda de golpe todas las muestras que puede tener en camino y
    /// el proceso de GPU decodifica mucho antes de que le digan cual mostrar: el primero que aun
    /// puede mostrar (con todo lo demas en camino, recogido o por recoger) sigue ahi. Antes se
    /// tiraba y, sin ninguno mostrado, el video quedaba en negro.
    #[test]
    fn frames_the_player_may_still_show_are_kept() {
        let Ok(dev) = Device::create(rsm_sys::gpu::Driver::Warp, false) else {
            omitida("sin WARP");
            return;
        };
        let own = Own::new(Parser::Vp9(vp9::Decoder::new()), 0);
        let mut s = Stream {
            dec: Decoder::Own(Box::new(own)),
            owner: 1,
            budget: MAX_OWNER_BYTES,
            mf_bytes: 0,
            generation: 0,
            next: 1,
            frames: VecDeque::new(),
            free: Vec::new(),
            shown: None,
        };
        let mut out = Vec::new();
        let live = MAX_VIDEO_IN_FLIGHT + VIDEO_AHEAD + 1;
        for i in 0..live {
            let tex = s.texture(&dev, (64, 64), false).expect("textura");
            s.push_frame(1, tex, (64, 64), (0, 0, 64, 64), 1, false, i as i64, 1, &mut out);
        }
        let mut v = Videos::default();
        v.streams.insert(1, s);
        assert_eq!(v.streams[&1].frames.front().map(|f| f.id), Some(1));
        assert!(v.frame(1, 1).is_some(), "el primero que se va a mostrar");
    }

    /// Tras una rafaga, un decodificador nuevo cada `RECONFIG_EVERY` paquetes.
    #[test]
    fn reconfigurations_are_rate_limited() {
        let mut r = Reconfigs::new();
        for _ in 0..RECONFIG_BURST {
            assert!(r.allow());
        }
        assert!(!r.allow());
        for _ in 0..RECONFIG_EVERY - 1 {
            r.packet();
        }
        assert!(!r.allow());
        r.packet();
        assert!(r.allow());
        assert!(!r.allow());
        // El cupo no pasa de la rafaga.
        for _ in 0..RECONFIG_EVERY * (RECONFIG_BURST + 5) {
            r.packet();
        }
        assert_eq!((0..RECONFIG_BURST + 3).filter(|_| r.allow()).count(), RECONFIG_BURST as usize);
    }
}
