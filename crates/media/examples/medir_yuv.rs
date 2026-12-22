//! Tiempo de convertir un fotograma 1080p de NV12 a BGRA, y de componerlo por debajo de una
//! pagina casi transparente a escala 1 y reducido. `cargo run --release -p rsm-media --example medir_yuv`.
#![forbid(unsafe_code)]

use rsm_media::scale::{Cover, Placement, compose};
use rsm_media::shared::{CONTROL_LEN, Control, FrameLayout, FrameReader, FrameWriter, LocalBytes, SharedBytes};
use rsm_media::yuv::{Converter, Matrix};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Memoria normal con la interfaz de la compartida.
struct Mem(Mutex<Vec<u8>>);

impl SharedBytes for Mem {
    fn len(&self) -> usize {
        self.0.lock().map_or(0, |m| m.len())
    }
    fn read(&self, offset: usize, dst: &mut [u8]) -> bool {
        let m = self.0.lock().expect("candado");
        m.get(offset..offset + dst.len()).map(|s| dst.copy_from_slice(s)).is_some()
    }
    fn write(&self, offset: usize, src: &[u8]) -> bool {
        let mut m = self.0.lock().expect("candado");
        m.get_mut(offset..offset + src.len()).map(|d| d.copy_from_slice(src)).is_some()
    }
    fn load_u32(&self, offset: usize) -> u32 {
        let mut b = [0u8; 4];
        self.read(offset, &mut b);
        u32::from_le_bytes(b)
    }
    fn load_u64(&self, offset: usize) -> u64 {
        let mut b = [0u8; 8];
        self.read(offset, &mut b);
        u64::from_le_bytes(b)
    }
    fn store_u32(&self, offset: usize, v: u32) {
        self.write(offset, &v.to_le_bytes());
    }
    fn store_u64(&self, offset: usize, v: u64) {
        self.write(offset, &v.to_le_bytes());
    }
}

fn main() {
    let (w, h) = (1920usize, 1080usize);
    let y: Vec<u8> = (0..w * h).map(|i| (i * 7) as u8).collect();
    let uv: Vec<u8> = (0..w * h / 2).map(|i| (i * 13) as u8).collect();
    let mut out = vec![0u8; w * h * 4];
    let c = Converter::new(Matrix::Bt709, false);
    let n = 100;
    let t = Instant::now();
    for _ in 0..n {
        assert!(c.nv12(&y, w, &uv, w, w, h, &mut out, w * 4));
    }
    println!("completo: {:.2} ms", t.elapsed().as_secs_f64() * 1000.0 / f64::from(n));
    let t = Instant::now();
    for _ in 0..n {
        for r in 0..h / 2 {
            c.half_row(&y[r * 2 * w..][..w], &y[(r * 2 + 1) * w..][..w], &uv[r * w..][..w], &mut out[r * w * 2..][..w * 2]);
        }
    }
    println!("a la mitad: {:.2} ms (suma {})", t.elapsed().as_secs_f64() * 1000.0 / f64::from(n), out[99]);

    let layout = FrameLayout::new(w as u32, h as u32).expect("tamano");
    let control = Control(LocalBytes::new(CONTROL_LEN));
    let mem = Arc::new(Mem(Mutex::new(vec![0; layout.total_len()])));
    let mut writer = FrameWriter::new(mem.clone(), layout).expect("escritor");
    writer.publish(&control, 0, 1, false, |chroma, r, put| put(if chroma { &uv[r * w..][..w] } else { &y[r * w..][..w] }));
    let mut reader = FrameReader::new(mem, layout).expect("lector");
    let (pw, ph) = (1920usize, 1004usize);
    // Pagina transparente salvo una barra de desplazamiento de 11 pixeles a la derecha.
    let mut over = vec![1u8; pw * ph * 4];
    for (i, p) in over.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *p = if i % pw >= pw - 11 { [241, 241, 241, 255] } else { [0; 4] };
    }
    let mut page = vec![1u8; pw * ph * 4];
    let mut line = Vec::new();
    let mut cover = Cover::default();
    for (name, dest) in [("escala 1", (0, 0, 1920, 1080)), ("reducido a 1280x720", (0, 0, 1280, 720))] {
        let at = Placement { dest, clip: (0, 0, dest.2.min(pw as i32), dest.3.min(ph as i32)) };
        let t = Instant::now();
        for _ in 0..n {
            compose(Some(&mut reader), &at, &over, pw, &mut cover, &mut page, pw * 4, (0, 0), &mut line);
        }
        println!("componer {name}: {:.2} ms (suma {})", t.elapsed().as_secs_f64() * 1000.0 / f64::from(n), page[99]);
    }
}
