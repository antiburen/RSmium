//! Herramienta de pruebas: `cli <deflate|zlib|gzip|brotli|zstd|http> <entrada> <salida> [maximo]`
//! descomprime (con salida `-`, en streaming; con `rep`, mejor de 10 vueltas en streaming);
//! `cli compress <nivel> <entrada> <salida>` produce DEFLATE crudo.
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
        "httpgzip" => Format::HttpGzip,
        "brotli" => Format::Brotli,
        "zstd" => Format::Zstd,
        _ => Format::HttpDeflate,
    };
    let input = std::fs::read(&a[2]).unwrap_or_default();
    if a[3] == "-" {
        // Streaming como la red: trozos de 64 KiB y la salida se descarta.
        let t = Instant::now();
        let mut d = rsm_codec::Decoder::new(fmt, usize::MAX);
        let mut out = Vec::new();
        let mut total = 0usize;
        for c in input.chunks(64 << 10) {
            if let Err(e) = d.feed(c, &mut out) {
                eprintln!("error {e:?}");
                break;
            }
            total += out.len();
            out.clear();
        }
        let r = d.finish(&mut out);
        total += out.len();
        let dt = t.elapsed();
        eprintln!("streaming: {total} bytes en {dt:?} ({:.0} MB/s) {r:?}", total as f64 / dt.as_secs_f64() / 1e6);
        return;
    }
    if a[3] == "rep" {
        // Mejor de 10 vueltas en el mismo proceso.
        let mut best = f64::MAX;
        let mut n = 0;
        let mut out = Vec::new();
        for _ in 0..10 {
            // Streaming como la red: trozos de 64 KiB; la salida se vacia tras cada uno.
            let t = Instant::now();
            let mut d = rsm_codec::Decoder::new(fmt, usize::MAX);
            n = 0;
            for c in input.chunks(64 << 10) {
                if d.feed(c, &mut out).is_err() {
                    break;
                }
                n += out.len();
                out.clear();
            }
            let _ = d.finish(&mut out);
            n += out.len();
            out.clear();
            best = best.min(t.elapsed().as_secs_f64());
        }
        eprintln!("mejor: {:.1} ms ({:.0} MB/s)", best * 1e3, n as f64 / best / 1e6);
        return;
    }
    let max = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(1usize << 30);
    let t = Instant::now();
    let (out, r) = decompress_partial(fmt, &input, max);
    let dt = t.elapsed();
    eprintln!("{} -> {} bytes en {:?} ({:.0} MB/s) resultado {:?}", input.len(), out.len(), dt, out.len() as f64 / dt.as_secs_f64() / 1e6, r);
    std::fs::write(&a[3], out).unwrap_or_default();
}
