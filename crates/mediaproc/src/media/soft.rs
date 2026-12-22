//! VP9 por software con el decodificador propio (`rsm-codecs`), para lo que el hardware no
//! decodifica: tamanos por debajo de su minimo, un cambio de tamano que el controlador rechaza o
//! un equipo sin VP9 por hardware. Solo hasta [`rsm_media::vp9::SOFTWARE_MAX`]: mas grande no se
//! mantiene en tiempo real y el reproductor da error en vez de ir a saltos.
//!
//! El paquete entra entero (VP9 no reordena: cada uno da como mucho un fotograma, el ultimo
//! visible de su supertrama) y el fotograma sale con su tiempo.

use rsm_codecs::vp9;
use rsm_sys::media::Packet;
use std::collections::VecDeque;
use std::io;
use std::sync::Arc;

/// Fotogramas decodificados que se guardan antes de dejar de aceptar entrada.
const MAX_READY: usize = 2;
/// Hilos del decodificador (columnas de teselas y filtro).
const MAX_THREADS: usize = 4;

/// Un fotograma decodificado por software.
pub struct SoftFrame {
    pub time: i64,
    pub duration: i64,
    pub frame: Arc<vp9::Frame>,
}

impl SoftFrame {
    pub fn size(&self) -> (u32, u32) {
        (self.frame.width as u32, self.frame.height as u32)
    }

    /// Matriz (0 BT.601, 1 BT.709, 2 BT.2020) y rango completo, segun la cabecera.
    pub fn color(&self) -> (u32, bool) {
        let m = match self.frame.color_space {
            1 | 3 => 0,
            2 | 4 => 1,
            5 => 2,
            _ => u32::from(self.frame.height >= 720),
        };
        (m, self.frame.color_range == 1)
    }
}

pub struct SoftVp9 {
    dec: vp9::Decoder,
    threads: usize,
    ready: VecDeque<SoftFrame>,
    /// Tamano que declara la pista hasta que sale el primer fotograma.
    size: (u32, u32),
}

fn unsupported(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, why)
}

/// Decodificador que rechaza en la cabecera (antes de reservar) cualquier fotograma, visible o
/// no, mayor que [`rsm_media::vp9::SOFTWARE_MAX`].
fn new_decoder(threads: usize) -> vp9::Decoder {
    let mut dec = vp9::Decoder::new();
    dec.set_threads(threads);
    let (big, small) = rsm_media::vp9::SOFTWARE_MAX;
    dec.set_max_size(big as usize, small as usize);
    dec
}

impl SoftVp9 {
    /// `width` x `height`: lo que declara la pista. Mas de lo que se decodifica por software es
    /// `Unsupported`.
    pub fn new(width: u32, height: u32) -> io::Result<SoftVp9> {
        if !rsm_media::vp9::software_ok(width, height) {
            return Err(unsupported("VP9 por software solo hasta 1080p"));
        }
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(MAX_THREADS);
        let dec = new_decoder(threads);
        Ok(SoftVp9 { dec, threads, ready: VecDeque::new(), size: (width, height) })
    }

    /// `false` si hay que sacar antes lo decodificado.
    pub fn push(&mut self, p: &Packet) -> io::Result<bool> {
        if self.ready.len() >= MAX_READY {
            return Ok(false);
        }
        let data = p.to_vec()?;
        let shown = self.dec.decode(&data).map_err(|e| match e {
            vp9::Error::Invalid(why) => io::Error::new(io::ErrorKind::InvalidData, why),
            vp9::Error::Unsupported(why) => unsupported(why),
        })?;
        if let Some(frame) = shown {
            let (w, h) = (frame.width as u32, frame.height as u32);
            if (frame.ss_x, frame.ss_y) != (1, 1) {
                return Err(unsupported("VP9 por software solo en 4:2:0"));
            }
            self.size = (w, h);
            self.ready.push_back(SoftFrame { time: p.time, duration: p.duration(), frame });
        }
        Ok(true)
    }

    pub fn pull(&mut self) -> Option<SoftFrame> {
        self.ready.pop_front()
    }

    /// Salto: lo decodificado se tira y se empieza de cero (el siguiente paquete es clave).
    pub fn flush(&mut self) {
        self.ready.clear();
        self.dec = new_decoder(self.threads);
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }
}

/// Filas para la memoria compartida de un fotograma 4:2:0: luma tal cual y croma entrelazada
/// (NV12), sin el relleno de la derecha.
pub fn rows(f: &vp9::Frame, chroma: bool, r: usize, line: &mut Vec<u8>, put: &mut dyn FnMut(&[u8])) {
    fn row(p: &vp9::Plane, r: usize) -> Option<&[u8]> {
        if r >= p.height {
            return None;
        }
        p.data.get(r * p.stride..r * p.stride + p.width)
    }
    if !chroma {
        if let Some(y) = row(&f.planes[0], r) {
            put(y);
        }
        return;
    }
    let (Some(u), Some(v)) = (row(&f.planes[1], r), row(&f.planes[2], r)) else { return };
    line.resize(u.len() * 2, 0);
    rsm_media::yuv::interleave(u, v, line);
    put(line);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_software_sustains() {
        assert!(SoftVp9::new(1920, 1080).is_ok());
        assert!(SoftVp9::new(1080, 1920).is_ok());
        for (w, h) in [(2560, 1440), (3840, 2160), (1921, 1080), (1920, 1089)] {
            assert_eq!(SoftVp9::new(w, h).err().map(|e| e.kind()), Some(io::ErrorKind::Unsupported), "{w}x{h}");
        }
    }

    /// Un fotograma clave de 3840x2160 en una pista que dijo 1080p: falla en su cabecera, sin
    /// reservar sus planos (la pista no puede pasar de lo que se sostiene por software).
    #[test]
    fn larger_frames_fail_in_the_header() {
        let mut bits: Vec<bool> = Vec::new();
        let mut put = |v: u32, n: u32| (0..n).rev().for_each(|i| bits.push((v >> i) & 1 == 1));
        put(2, 2);
        put(0, 2);
        put(0b0010, 4); // ni show_existing ni inter; show_frame; sin error_resilient
        put(0x49_83_42, 24);
        put(2, 3);
        put(0, 1);
        put(3839, 16);
        put(2159, 16);
        put(0, 1);
        let mut data = vec![0u8; bits.len().div_ceil(8) + 64];
        for (i, b) in bits.iter().enumerate() {
            if *b {
                data[i / 8] |= 0x80 >> (i % 8);
            }
        }
        let mut d = SoftVp9::new(1920, 1080).unwrap();
        let p = Packet::new(0, &data, 0, 1, true).unwrap();
        assert_eq!(d.push(&p).err().map(|e| e.to_string()), Some("fotograma mayor que el maximo pedido".to_string()));
        assert!(d.pull().is_none());
    }

    /// Luma tal cual y croma en NV12, sin el relleno de alineacion.
    #[test]
    fn rows_are_nv12_without_padding() {
        let mut f = vp9::Frame::new(6, 4, 1, 1);
        for (p, plane) in f.planes.iter_mut().enumerate() {
            for r in 0..plane.height {
                for c in 0..plane.width {
                    plane.data[r * plane.stride + c] = (p * 100 + r * 10 + c) as u8;
                }
            }
        }
        let mut line = Vec::new();
        let mut got = Vec::new();
        rows(&f, false, 3, &mut line, &mut |r| got.push(r.to_vec()));
        rows(&f, true, 1, &mut line, &mut |r| got.push(r.to_vec()));
        // Fuera del fotograma: nada.
        rows(&f, false, 4, &mut line, &mut |r| got.push(r.to_vec()));
        rows(&f, true, 2, &mut line, &mut |r| got.push(r.to_vec()));
        assert_eq!(got, [vec![30, 31, 32, 33, 34, 35], vec![110, 210, 111, 211, 112, 212]]);
    }

    #[test]
    fn color_from_the_header() {
        let frame = |color_space, color_range, height| {
            let mut f = vp9::Frame::new(16, height, 1, 1);
            (f.color_space, f.color_range) = (color_space, color_range);
            SoftFrame { time: 0, duration: 0, frame: Arc::new(f) }.color()
        };
        assert_eq!(frame(1, 0, 1080), (0, false));
        assert_eq!(frame(2, 1, 360), (1, true));
        assert_eq!(frame(5, 0, 360), (2, false));
        // Sin decir (0): por el tamano, como Chrome.
        assert_eq!(frame(0, 0, 720), (1, false));
        assert_eq!(frame(0, 0, 480), (0, false));
    }
}
