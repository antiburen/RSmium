//! Microbanco de dos nucleos de VP9 en Rust seguro: la DCT inversa 8x8 y la convolucion de 8
//! tomas de la prediccion de movimiento (8x8, 16x16 y 64x64), en version escalar (como el C de
//! referencia) y en versiones escritas para que el compilador vectorice. Comprueba que todas dan
//! el mismo resultado. Base del analisis de rendimiento de `docs/WEBM.md`.
//!
//! `cargo run --release -p rsm-media --example medir_vp9`; para ver el efecto de las extensiones
//! de la CPU, con `RUSTFLAGS="-C target-cpu=x86-64-v2"` o `x86-64-v3`. Las variantes con
//! intrinsecas a mano necesitan `unsafe` y no estan aqui.

mod nucleos;
use nucleos::*;
use std::hint::black_box;
use std::time::Instant;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }
}

type Idct = fn(&[i16; 64], &mut [u8], usize);
type Conv = fn(&[u8], usize, &mut [u8], usize, usize, &[i16; 8], &[i16; 8]);

fn bench_idct(name: &str, f: Idct, coefs: &[[i16; 64]], base: &[u8], reference: &mut Option<Vec<u8>>) {
    let mut dst = base.to_vec();
    for (i, c) in coefs.iter().enumerate() {
        f(c, &mut dst[i * 64..], 8);
    }
    match reference {
        None => *reference = Some(dst.clone()),
        Some(r) => assert!(*r == dst, "{name}: resultado distinto"),
    }
    let reps = 400;
    let mut best = f64::MAX;
    for _ in 0..5 {
        let t = Instant::now();
        for _ in 0..reps {
            for (i, c) in coefs.iter().enumerate() {
                f(black_box(c), &mut dst[i * 64..], 8);
            }
        }
        best = best.min(t.elapsed().as_secs_f64() * 1e9 / (reps * coefs.len()) as f64);
    }
    black_box(&dst);
    println!("  idct8x8 {name:<26} {best:7.1} ns/bloque");
}

fn bench_conv(name: &str, w: usize, f: Conv, src: &[u8], ss: usize, reference: &mut Option<Vec<u8>>) {
    let positions = 256;
    let mut dst = vec![0u8; 64 * 80];
    let mut all = Vec::new();
    let mut rng = Rng(7);
    let pos: Vec<(usize, usize, usize, usize)> = (0..positions)
        .map(|_| ((rng.next() % 96) as usize, (rng.next() % 96) as usize, 1 + (rng.next() % 15) as usize, 1 + (rng.next() % 15) as usize))
        .collect();
    for &(x, y, a, b) in &pos {
        f(&src[y * ss + x..], ss, &mut dst, 64, w, &FILTERS[a], &FILTERS[b]);
        all.extend_from_slice(&dst[..64 * w]);
    }
    match reference {
        None => *reference = Some(all),
        Some(r) => assert!(*r == all, "{name} {w}: resultado distinto"),
    }
    let reps = (20000 / (w * w / 64)).max(20);
    let mut best = f64::MAX;
    for _ in 0..5 {
        let t = Instant::now();
        for _ in 0..reps {
            for &(x, y, a, b) in &pos {
                f(black_box(&src[y * ss + x..]), ss, &mut dst, 64, w, &FILTERS[a], &FILTERS[b]);
            }
        }
        best = best.min(t.elapsed().as_secs_f64() * 1e9 / (reps * positions) as f64);
    }
    black_box(&dst);
    println!("  convolve8 {w:>2}x{w:<2} {name:<22} {best:8.1} ns/bloque  {:6.3} ns/pixel", best / (w * w) as f64);
}

fn main() {
    println!(
        "caracteristicas del binario: sse4.1={} avx2={}",
        cfg!(target_feature = "sse4.1"),
        cfg!(target_feature = "avx2")
    );
    let mut rng = Rng(0x9E3779B97F4A7C15);
    let coefs: Vec<[i16; 64]> = (0..2048).map(|_| std::array::from_fn(|_| (rng.next() % 601) as i16 - 300)).collect();
    let base: Vec<u8> = (0..coefs.len() * 64 + 64).map(|_| rng.next() as u8).collect();
    let mut r = None;
    bench_idct("escalar (como el C)", idct8x8_add_scalar, &coefs, &base, &mut r);
    bench_idct("carriles i32", idct8x8_add_lanes, &coefs, &base, &mut r);
    bench_idct("carriles i16", idct8x8_add_lanes16, &coefs, &base, &mut r);

    let ss = 192;
    let src: Vec<u8> = (0..ss * 192).map(|_| rng.next() as u8).collect();
    macro_rules! conv {
        ($w:literal) => {{
            let mut r = None;
            bench_conv("escalar (como el C)", $w, |s, ss, d, ds, w, fx, fy| convolve8_scalar(s, ss, d, ds, w, w, fx, fy), &src, ss, &mut r);
            bench_conv("carriles i32", $w, |s, ss, d, ds, h, fx, fy| convolve8_lanes::<$w>(s, ss, d, ds, h, fx, fy), &src, ss, &mut r);
            bench_conv("carriles i16", $w, |s, ss, d, ds, h, fx, fy| convolve8_lanes16::<$w>(s, ss, d, ds, h, fx, fy), &src, ss, &mut r);
        }};
    }
    conv!(8);
    conv!(16);
    conv!(64);
}
