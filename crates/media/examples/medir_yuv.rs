//! Tiempo de convertir un fotograma 1080p de NV12 a BGRA. `cargo run --release -p rsm-media --example medir_yuv`.

use rsm_media::yuv::{Converter, Matrix};
use std::time::Instant;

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
}
