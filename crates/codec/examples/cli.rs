//! Herramienta de pruebas: `cli <deflate|zlib|gzip|brotli|http> <entrada> <salida> [maximo]`
//! descomprime; `cli compress <nivel> <entrada> <salida>` produce DEFLATE crudo.
#![forbid(unsafe_code)]
use rsm_codec::{Format, decompress_partial, deflate};
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 4 {
        eprintln!("uso: cli <formato> <entrada> <salida>");
        std::process::exit(2);
    }
    if a[1] == "compress" {
        let data = std::fs::read(&a[3]).unwrap_or_default();
        let t = Instant::now();
        let c = deflate::compress_level(&data, a[2].parse().unwrap_or(6));
        eprintln!("{} -> {} bytes en {:?}", data.len(), c.len(), t.elapsed());
        std::fs::write(&a[4], c).unwrap_or_default();
        return;
    }
    let fmt = match a[1].as_str() {
        "deflate" => Format::Deflate,
        "zlib" => Format::Zlib,
        "gzip" => Format::Gzip,
        "brotli" => Format::Brotli,
        _ => Format::HttpDeflate,
    };
    let input = std::fs::read(&a[2]).unwrap_or_default();
    let max = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(1usize << 30);
    let t = Instant::now();
    let (out, r) = decompress_partial(fmt, &input, max);
    let dt = t.elapsed();
    eprintln!("{} -> {} bytes en {:?} ({:.0} MB/s) resultado {:?}", input.len(), out.len(), dt, out.len() as f64 / dt.as_secs_f64() / 1e6, r);
    std::fs::write(&a[3], out).unwrap_or_default();
}
