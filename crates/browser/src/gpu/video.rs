//! Decodificacion de video por DXVA dentro del proceso de GPU.
//!
//! Cada flujo es un decodificador H.264 de Media Foundation sobre el dispositivo del proceso.
//! Cada fotograma se copia (en la GPU) a una textura propia, que se queda aqui con un numero;
//! el proceso de medios decide cuando toca mostrarlo y el navegador lo pide al presentar.

use rsm_protocol::gpu::{FromGpu, ToGpu};
use rsm_sys::gpu::{Device, VideoTexture, yuv_matrix};
use rsm_sys::media::{ColorMatrix, Packet, VideoDecoder, VideoFrame};
use std::collections::{HashMap, VecDeque};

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

struct Stream {
    dec: VideoDecoder,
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

/// Punto de entrada de la decodificacion por hardware: un decodificador de Media Foundation
/// sobre el dispositivo del proceso de GPU para `codec` (`VIDEO_CODEC_*`). Para anadir un codec
/// basta con devolver aqui su decodificador (que debe entregar fotogramas NV12 en texturas DXGI,
/// como [`VideoDecoder::h264_gpu`]); todo lo demas (copias, numeros de fotograma, composicion)
/// no depende del codec.
pub fn open_decoder(codec: u8, width: u32, height: u32, config: &[u8], dev: &Device) -> std::io::Result<VideoDecoder> {
    match codec {
        rsm_protocol::gpu::VIDEO_CODEC_H264 => VideoDecoder::h264_gpu(width, height, config, dev),
        _ => Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "codec sin decodificador por hardware")),
    }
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
                let r = Packet::new(0, &data.0, time, duration, key).and_then(|p| {
                    // Si no acepta la entrada, primero hay que sacar lo que tiene.
                    for _ in 0..64 {
                        if s.dec.push(&p)? {
                            break;
                        }
                        if !s.pull_one(dev, stream, &mut out)? {
                            break;
                        }
                    }
                    while s.pull_one(dev, stream, &mut out)? {}
                    Ok(())
                });
                if let Err(e) = r {
                    out.push(FromGpu::VideoError { stream, message: clip(&e.to_string()) });
                }
                out
            }
            ToGpu::VideoFlush { stream, generation } => {
                if let Some(s) = self.streams.get_mut(&stream) {
                    s.dec.flush();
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
                s.dec.drain();
                let mut out = Vec::new();
                loop {
                    match s.pull_one(dev, stream, &mut out) {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(e) => {
                            out.push(FromGpu::VideoError { stream, message: clip(&e.to_string()) });
                            break;
                        }
                    }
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
    pub fn frame(&self, stream: u32, frame: u32) -> Option<Shown<'_>> {
        let f = self.streams.get(&stream)?.frames.iter().find(|f| f.id == frame)?;
        Some((&f.tex, f.uv, f.matrix))
    }

    /// Fotograma para leerlo (WebGL, lienzo 2D): `frame` si sigue aqui; si no, el mas cercano
    /// anterior o, si no lo hay, el primero que queda (el navegador conoce el ultimo que pidio
    /// mostrar, y puede no haber llegado aun o haberse soltado ya).
    pub fn frame_for_read(&self, stream: u32, frame: u32) -> Option<Shown<'_>> {
        let s = self.streams.get(&stream)?;
        let f = s.frames.iter().find(|f| f.id == frame).or_else(|| s.frames.iter().filter(|f| f.id < frame).max_by_key(|f| f.id)).or_else(|| s.frames.front())?;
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

impl Stream {
    fn recycle(&mut self, tex: VideoTexture) {
        if self.free.len() < MAX_FREE {
            self.free.push(tex);
        }
    }

    /// Saca un fotograma si hay. `false` si hace falta mas entrada.
    fn pull_one(&mut self, dev: &Device, stream: u32, out: &mut Vec<FromGpu>) -> std::io::Result<bool> {
        let Some(f) = self.dec.pull()? else { return Ok(false) };
        self.keep(dev, stream, &f, out)?;
        Ok(true)
    }

    fn keep(&mut self, dev: &Device, stream: u32, f: &VideoFrame, out: &mut Vec<FromGpu>) -> std::io::Result<()> {
        let fmt = f.format;
        let (w, h) = (fmt.coded_width & !1, fmt.coded_height & !1);
        let tex = match self.free.iter().position(|t| (t.width(), t.height()) == (w, h)) {
            Some(i) => self.free.swap_remove(i),
            None => dev.create_video_texture(w, h)?,
        };
        f.copy_to_gpu(dev, &tex)?;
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
        let uv = [fmt.crop_x as f32 / cw, fmt.crop_y as f32 / ch, (fmt.crop_x + fmt.width) as f32 / cw, (fmt.crop_y + fmt.height) as f32 / ch];
        let m = match fmt.matrix {
            ColorMatrix::Bt601 => 0,
            ColorMatrix::Bt709 => 1,
            ColorMatrix::Bt2020 => 2,
        };
        self.frames.push_back(Frame { id, tex, uv, matrix: yuv_matrix(m, fmt.full_range) });
        out.push(FromGpu::VideoFrame { stream, generation: self.generation, frame: id, time: f.time.max(0), duration: f.duration.max(0), width: fmt.width.max(1), height: fmt.height.max(1), matrix: m, full_range: fmt.full_range });
        Ok(())
    }
}
