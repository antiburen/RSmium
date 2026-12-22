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
use rsm_protocol::gpu::{FromGpu, ToGpu, VIDEO_CODEC_H264, VIDEO_CODEC_HEVC, VIDEO_CODEC_VP9};
use rsm_sys::gpu::{Device, HwCodec, HwDecoder, VideoTexture, hw_buffer, yuv_matrix};
use rsm_sys::media::{ColorMatrix, Packet, VideoDecoder, VideoFrame};
use std::collections::{HashMap, VecDeque};
use std::io;

/// Flujos de video a la vez.
const MAX_STREAMS: usize = 32;
/// Fotogramas guardados por flujo: los que el reproductor tiene por delante del reloj y el que
/// se ve. Si no los suelta, se descartan los mas antiguos que no se ven.
const MAX_FRAMES: usize = 12;
/// Texturas libres que se guardan para reutilizar, por flujo.
const MAX_FREE: usize = 4;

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
pub fn open_decoder(codec: u8, width: u32, height: u32, config: &[u8], dev: &Device) -> io::Result<Decoder> {
    match codec {
        VIDEO_CODEC_H264 => VideoDecoder::h264_gpu(width, height, config, dev).map(Decoder::Mf),
        VIDEO_CODEC_HEVC => {
            if !dev.supports_hw_codec(HwCodec::HevcMain) {
                return Err(io::Error::new(io::ErrorKind::Unsupported, "sin HEVC por hardware"));
            }
            let mut h = Own { parser: Parser::Hevc(hevc::Decoder::new()), hw: None };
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
            Ok(Decoder::Own(Box::new(Own { parser: Parser::Vp9(vp9::Decoder::new()), hw: None })))
        }
        _ => Err(io::Error::new(io::ErrorKind::Unsupported, "codec sin decodificador por hardware")),
    }
}

/// Copia de un fotograma del decodificador a una textura propia.
type CopyFn<'a> = Box<dyn FnOnce(&VideoTexture) -> io::Result<()> + 'a>;
/// Superficie que sale de un analizador propio: superficie, tiempo, duracion y recorte.
type OwnOut = (u8, i64, i64, (u32, u32, u32, u32));

/// Fotograma listo en una superficie del decodificador: se copia a una textura propia.
struct Ready<'a> {
    copy: CopyFn<'a>,
    coded: (u32, u32),
    crop: (u32, u32, u32, u32),
    ten_bit: bool,
    matrix: u8,
    full_range: bool,
    time: i64,
    duration: i64,
}

/// Lado mayor de un VP9 que se decodifica.
const VP9_MAX_SIDE: u32 = 8192;

fn unsupported(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, why)
}

impl Own {
    /// Ejecuta los eventos de una unidad de acceso (HEVC) o un paquete (VP9). Las superficies que
    /// salen van a `ready` (tiempo, duracion, superficie, recorte).
    fn feed(&mut self, dev: &Device, au: &[u8], time: i64, duration: i64, ready: &mut Vec<OwnOut>) -> io::Result<()> {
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

    /// Matriz de color y rango de lo que sale. HEVC: sin la matriz de la VUI (no se lee), BT.709
    /// en alta definicion y BT.601 si no.
    fn color(&self, height: u32) -> (u8, bool) {
        match &self.parser {
            Parser::Hevc(_) => (u8::from(height >= 720), false),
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
                    // VP9 hasta 8192 de lado (el nivel 6.2): mas no lo pide ningun sitio y es memoria
                    // de video que un flujo hostil reservaria.
                    if matches!(self.parser, Parser::Vp9(_)) && width.max(height) > VP9_MAX_SIDE {
                        return Err(unsupported("VP9 de mas de 8192 de lado"));
                    }
                    if ten_bit && !dev.supports_hw_codec(codec) {
                        return Err(unsupported("sin 10 bits por hardware"));
                    }
                    // El anterior se suelta antes de crear el nuevo (memoria de video).
                    self.hw = None;
                    self.hw = Some((HwDecoder::new(dev, codec, width, height, u32::from(surfaces))?, width, height));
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
                hevc::Event::Output { slot, time, duration, crop } => ready.push((slot, time, duration, crop)),
            }
        }
        Ok(())
    }
}

struct Stream {
    dec: Decoder,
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

impl Videos {
    pub fn handle(&mut self, dev: &Device, m: ToGpu) -> Vec<FromGpu> {
        match m {
            ToGpu::VideoOpen { stream, codec, width, height, config } => {
                if self.streams.len() >= MAX_STREAMS && !self.streams.contains_key(&stream) {
                    return vec![FromGpu::VideoOpened { stream, ok: false, message: "demasiados videos".into() }];
                }
                match open_decoder(codec, width, height, &config.0, dev) {
                    Ok(dec) => {
                        self.streams.insert(stream, Stream { dec, generation: 0, next: 1, frames: VecDeque::new(), free: Vec::new(), shown: None });
                        vec![FromGpu::VideoOpened { stream, ok: true, message: String::new() }]
                    }
                    Err(e) => vec![FromGpu::VideoOpened { stream, ok: false, message: clip(&e.to_string()) }],
                }
            }
            ToGpu::VideoPacket { stream, generation, time, duration, key, data } => {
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
        time: f.time,
        duration: f.duration,
    }
}

impl Stream {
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
        for (slot, time, duration, crop) in ready {
            let Decoder::Own(h) = &self.dec else { return Ok(()) };
            let Some((hw, w, hgt)) = &h.hw else { continue };
            let (coded, ten_bit) = ((*w & !1, *hgt & !1), hw.ten_bit());
            let (matrix, full_range) = h.color(crop.3);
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
        match self.free.iter().position(|t| (t.width(), t.height(), t.ten_bit()) == (w, h, ten_bit)) {
            Some(i) => Ok(self.free.swap_remove(i)),
            None => dev.create_video_texture_as(w, h, ten_bit),
        }
    }

    fn keep(&mut self, dev: &Device, stream: u32, r: Ready, out: &mut Vec<FromGpu>) -> io::Result<()> {
        let tex = self.texture(dev, r.coded, r.ten_bit)?;
        (r.copy)(&tex)?;
        self.push_frame(stream, tex, r.coded, r.crop, r.matrix, r.full_range, r.time, r.duration, out);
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
