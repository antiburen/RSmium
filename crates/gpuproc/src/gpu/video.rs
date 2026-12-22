//! Decodificacion de video por hardware dentro del proceso de GPU.
//!
//! H.264 va por el decodificador de Media Foundation con DXVA. HEVC va directamente al
//! decodificador de Direct3D 11: el flujo lo analiza `rsm-media::hevc` (POC, referencias, DPB y
//! las estructuras de DXVA) y aqui solo se ejecuta lo que decide. Nunca hay HEVC por software.
//! Cada fotograma se copia (en la GPU) a una textura propia, que se queda aqui con un numero; el
//! proceso de medios decide cuando toca mostrarlo y el navegador lo pide al presentar.

use rsm_media::hevc;
use rsm_protocol::gpu::{FromGpu, ToGpu, VIDEO_CODEC_H264, VIDEO_CODEC_HEVC};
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

/// HEVC: el analizador propio y el decodificador de Direct3D que crea su primera IRAP.
pub struct Hevc {
    parser: hevc::Decoder,
    hw: Option<(HwDecoder, u32, u32)>,
}

/// Un decodificador por hardware de cualquier codec.
pub enum Decoder {
    /// Media Foundation (H.264).
    Mf(VideoDecoder),
    Hevc(Box<Hevc>),
}

/// Punto de entrada de la decodificacion por hardware: el decodificador para `codec`
/// (`VIDEO_CODEC_*`) sobre el dispositivo del proceso de GPU. Para anadir un codec basta con
/// devolver aqui su decodificador: uno de Media Foundation que entregue NV12 en texturas DXGI
/// (como [`VideoDecoder::h264_gpu`]) u otro analizado aqui como [`Hevc`]. Lo demas (copias,
/// numeros de fotograma, composicion y caida a software) no depende del codec.
pub fn open_decoder(codec: u8, width: u32, height: u32, config: &[u8], dev: &Device) -> io::Result<Decoder> {
    match codec {
        // Con baja latencia: sin ella retiene una docena de fotogramas, y con Media Source
        // Extensions el reloj se para antes del final de lo anadido. El orden no cambia.
        VIDEO_CODEC_H264 => VideoDecoder::h264_gpu(width, height, config, dev, true).map(Decoder::Mf),
        VIDEO_CODEC_HEVC => {
            if !dev.supports_hw_codec(HwCodec::HevcMain) {
                return Err(io::Error::new(io::ErrorKind::Unsupported, "sin HEVC por hardware"));
            }
            let mut h = Hevc { parser: hevc::Decoder::new(), hw: None };
            // Los VPS/SPS/PPS del contenedor, antes que la primera muestra.
            let mut ignored = Vec::new();
            h.feed(dev, config, 0, 0, &mut ignored)?;
            Ok(Decoder::Hevc(Box::new(h)))
        }
        _ => Err(io::Error::new(io::ErrorKind::Unsupported, "codec sin decodificador por hardware")),
    }
}

/// Copia de un fotograma del decodificador a una textura propia.
type CopyFn<'a> = Box<dyn FnOnce(&VideoTexture) -> io::Result<()> + 'a>;
/// Superficie de HEVC que sale: superficie, tiempo, duracion, recorte y color.
type HevcOut = (u8, i64, i64, (u32, u32, u32, u32), hevc::VuiColor);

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

impl Hevc {
    /// Ejecuta los eventos de una unidad de acceso. Las superficies que salen van a `ready`
    /// (tiempo, duracion, superficie, recorte).
    fn feed(&mut self, dev: &Device, au: &[u8], time: i64, duration: i64, ready: &mut Vec<HevcOut>) -> io::Result<()> {
        let events = self.parser.feed(au, time, duration).map_err(|hevc::Error::Unsupported(why)| io::Error::new(io::ErrorKind::Unsupported, why))?;
        self.run(dev, events, ready)
    }

    fn run(&mut self, dev: &Device, events: Vec<hevc::Event>, ready: &mut Vec<HevcOut>) -> io::Result<()> {
        for e in events {
            match e {
                hevc::Event::Configure { width, height, ten_bit, surfaces } => {
                    let codec = if ten_bit { HwCodec::HevcMain10 } else { HwCodec::HevcMain };
                    if ten_bit && !dev.supports_hw_codec(codec) {
                        return Err(io::Error::new(io::ErrorKind::Unsupported, "sin HEVC Main 10 por hardware"));
                    }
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
                hevc::Event::Output { slot, time, duration, crop, color } => ready.push((slot, time, duration, crop, color)),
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
                        Decoder::Hevc(h) => h.parser.flush(),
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
            Decoder::Hevc(h) => {
                let mut ready = Vec::new();
                h.feed(dev, data, time, duration, &mut ready)?;
                self.keep_hevc(dev, stream, ready, out)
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
            Decoder::Hevc(h) => {
                let events = h.parser.drain();
                let mut ready = Vec::new();
                h.run(dev, events, &mut ready)?;
                self.keep_hevc(dev, stream, ready, out)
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

    fn keep_hevc(&mut self, dev: &Device, stream: u32, ready: Vec<HevcOut>, out: &mut Vec<FromGpu>) -> io::Result<()> {
        for (slot, time, duration, crop, color) in ready {
            let Decoder::Hevc(h) = &self.dec else { return Ok(()) };
            let Some((hw, w, hgt)) = &h.hw else { continue };
            let (coded, ten_bit) = ((*w & !1, *hgt & !1), hw.ten_bit());
            // La matriz y el rango de la VUI; sin ella, BT.709 en alta definicion y BT.601 si no.
            let (matrix, full_range) = (color.matrix(crop.3), color.full_range);
            // Se copia aqui mismo: la superficie puede reutilizarse en la siguiente imagen.
            let tex = self.texture(dev, coded, ten_bit)?;
            let Decoder::Hevc(h) = &self.dec else { return Ok(()) };
            let Some((hw, ..)) = &h.hw else { continue };
            hw.copy_to(dev, u32::from(slot), &tex)?;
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
