//! Tiempo del rasterizador con glifos: rasteriza el alfabeto de Arial a varios tamanos y
//! desplazamientos, sin cache, `veces` seguidas, y dice el tiempo por glifo (con la maquina
//! cargada varia mucho: repetir y quedarse con el minimo). Es la cifra con
//! la que comparar cambios en `raster.rs`.
//!
//! Uso: `cargo run --release -p rsm-text --example medir_glifos -- [veces]`.
#![forbid(unsafe_code)]

use rsm_text::db::{FontDb, FontQuery};
use rsm_text::glyph::{Synthesis, rasterize_glyph};
use rsm_text::raster::Rasterizer;
use std::time::Instant;

fn main() {
    let times: u32 = std::env::args().nth(1).and_then(|t| t.parse().ok()).unwrap_or(20);
    let db = FontDb::system(64 << 20);
    let Some(face) = db.match_family("Arial", &FontQuery::default()) else {
        eprintln!("sin Arial");
        return;
    };
    let font = db.load(face).expect("Arial");
    let lut: [u8; 256] = std::array::from_fn(|i| i as u8);
    let glyphs: Vec<u16> = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789&@%".chars().map(|c| font.glyph_index(c)).collect();
    let mut r = Rasterizer::new(1, 1);
    let (mut n, mut check) = (0u64, 0u64);
    let t0 = Instant::now();
    for _ in 0..times {
        for size in [11.0f32, 13.0, 16.0, 24.0, 48.0, 96.0] {
            for sp in 0..4 {
                for &g in &glyphs {
                    if let Some(m) = rasterize_glyph(&font, g, size, sp as f32 * 0.25, Synthesis::default(), &lut, &mut r) {
                        check = check.wrapping_add(m.data.iter().map(|&v| u64::from(v)).sum::<u64>());
                    }
                    n += 1;
                }
            }
        }
    }
    let us = t0.elapsed().as_secs_f64() * 1e6;
    println!("{n} glifos: {:.3} us por glifo (suma {check})", us / n as f64);
}
