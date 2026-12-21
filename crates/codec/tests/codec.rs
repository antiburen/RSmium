#![allow(
    clippy::needless_range_loop,
    clippy::collapsible_if,
    clippy::collapsible_else_if,
    clippy::manual_is_multiple_of,
    clippy::chunks_exact_to_as_chunks,
    clippy::manual_range_contains,
    clippy::int_plus_one,
    clippy::too_many_arguments
)]
use rsm_codec::*;
use std::fs;
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("data")
}

fn fixtures() -> Vec<(String, Format, Vec<u8>, Vec<u8>)> {
    let mut v = Vec::new();
    let mut names: Vec<_> = fs::read_dir(dir()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    for n in names {
        let (stem, ext) = n.rsplit_once('.').unwrap();
        let stem = stem.split('.').next().unwrap();
        let fmt = match ext {
            "br" => Format::Brotli,
            "z" => Format::Zlib,
            "gz" => Format::Gzip,
            "deflate" => Format::Deflate,
            _ => continue,
        };
        let raw = fs::read(dir().join(format!("{stem}.raw"))).unwrap();
        v.push((n.clone(), fmt, fs::read(dir().join(&n)).unwrap(), raw));
    }
    v
}

#[test]
fn one_shot_fixtures() {
    let f = fixtures();
    assert!(f.len() > 30);
    for (name, fmt, comp, raw) in f {
        let got = decompress(fmt, &comp, 10 << 20).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(got == raw, "{name}: contenido distinto");
    }
}

#[test]
fn streaming_chunks() {
    for (name, fmt, comp, raw) in fixtures() {
        for &step in &[1usize, 3, 17, 1000] {
            if step == 1 && comp.len() > 20000 {
                continue;
            }
            let mut d = Decoder::new(fmt, 10 << 20);
            let mut out = Vec::new();
            for c in comp.chunks(step) {
                d.feed(c, &mut out).unwrap_or_else(|e| panic!("{name} step {step}: {e}"));
            }
            d.finish(&mut out).unwrap_or_else(|e| panic!("{name} step {step} fin: {e}"));
            assert!(out == raw, "{name} step {step}");
        }
    }
}

#[test]
fn multi_member_gzip() {
    let raw = fs::read(dir().join("multi.raw")).unwrap();
    let gz = fs::read(dir().join("multi.gz")).unwrap();
    assert_eq!(gzip_decompress(&gz, 1 << 20).unwrap(), raw);
    // Basura tras el ultimo miembro: se ignora.
    let mut g2 = gz.clone();
    g2.extend_from_slice(&[0, 0, 0, 0]);
    assert_eq!(gzip_decompress(&g2, 1 << 20).unwrap(), raw);
}

#[test]
fn limits_and_truncation() {
    for (name, fmt, comp, raw) in fixtures() {
        if raw.len() > 10 {
            assert_eq!(decompress(fmt, &comp, raw.len() - 1).unwrap_err(), Error::OutputLimit, "{name}");
        }
        assert_eq!(decompress(fmt, &comp, raw.len()).unwrap().len(), raw.len(), "{name}");
        if comp.len() > 4 {
            let (part, r) = decompress_partial(fmt, &comp[..comp.len() - 3], 1 << 24);
            assert!(r.is_err(), "{name}");
            assert!(raw.starts_with(&part), "{name}: parcial no es prefijo");
        }
    }
    let bomb = deflate::compress(&vec![0u8; 5 << 20]);
    assert!(bomb.len() < 20000);
    assert_eq!(inflate(&bomb, 1 << 20).unwrap_err(), Error::OutputLimit);
}

#[test]
fn http_deflate_autodetect() {
    let raw = fs::read(dir().join("json.raw")).unwrap();
    let z = fs::read(dir().join("json.z")).unwrap();
    let d = fs::read(dir().join("json.deflate")).unwrap();
    assert_eq!(decompress(Format::HttpDeflate, &z, 1 << 20).unwrap(), raw);
    assert_eq!(decompress(Format::HttpDeflate, &d, 1 << 20).unwrap(), raw);
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn sample(rng: &mut Rng, n: usize, kind: u32) -> Vec<u8> {
    match kind {
        0 => (0..n).map(|_| rng.next() as u8).collect(),
        1 => (0..n).map(|i| b"abcabcabd"[i % 9] ^ ((rng.next() % 50 == 0) as u8)).collect(),
        _ => {
            let mut v = Vec::new();
            while v.len() < n {
                let w = (rng.next() % 40) as usize;
                if rng.next() % 3 == 0 && v.len() > w + 4 {
                    let s = (rng.next() as usize) % (v.len() - w);
                    for k in 0..w + 3 {
                        v.push(v[s + k]);
                    }
                } else {
                    v.push((rng.next() % 12) as u8 + b'a');
                }
            }
            v.truncate(n);
            v
        }
    }
}

#[test]
fn compressor_roundtrip() {
    let mut rng = Rng(0x1234_5678_9abc_def1);
    for kind in 0..3 {
        for &n in &[0usize, 1, 2, 3, 100, 5000, 70000, 300000] {
            let data = sample(&mut rng, n, kind);
            for level in [0u8, 1, 4, 6, 9] {
                let c = deflate::compress_level(&data, level);
                assert_eq!(inflate(&c, n + 1).unwrap(), data, "kind {kind} n {n} level {level}");
            }
            assert_eq!(zlib_decompress(&deflate::zlib_compress(&data), n + 1).unwrap(), data);
            assert_eq!(gzip_decompress(&deflate::gzip_compress(&data), n + 1).unwrap(), data);
        }
    }
}

#[test]
fn mutation_fuzz_fixed_seed() {
    let mut rng = Rng(0xdead_beef_cafe_f00d);
    let limit = 4 << 20;
    let iters: u32 = std::env::var("RSM_FUZZ_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(400);
    let mut total = 0u32;
    for (_name, fmt, comp, _raw) in fixtures() {
        if comp.len() > 30000 {
            continue;
        }
        for _ in 0..iters {
            let mut m = comp.clone();
            match rng.next() % 4 {
                0 => {
                    let k = 1 + rng.next() % 4;
                    for _ in 0..k {
                        let p = (rng.next() as usize) % m.len().max(1);
                        if !m.is_empty() {
                            m[p] ^= 1 << (rng.next() % 8);
                        }
                    }
                }
                1 => {
                    let p = (rng.next() as usize) % m.len().max(1);
                    m.truncate(p);
                }
                2 => {
                    let p = (rng.next() as usize) % m.len().max(1);
                    if !m.is_empty() {
                        m[p] = rng.next() as u8;
                    }
                }
                _ => {
                    for b in m.iter_mut().take(8) {
                        *b = rng.next() as u8;
                    }
                }
            }
            let (out, _r) = decompress_partial(fmt, &m, limit);
            assert!(out.len() <= limit);
            // Misma mutacion alimentada a trozos: no debe entrar en panico.
            let mut d = Decoder::new(fmt, limit);
            let mut o2 = Vec::new();
            for c in m.chunks(5) {
                if d.feed(c, &mut o2).is_err() {
                    break;
                }
            }
            total += 1;
        }
    }
    assert!(total > 5000);
}

#[test]
fn pure_random_input() {
    let mut rng = Rng(77);
    for _ in 0..3000 {
        let n = (rng.next() % 200) as usize;
        let mut v: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
        for fmt in [Format::Deflate, Format::Zlib, Format::Gzip, Format::Brotli, Format::HttpDeflate] {
            if fmt == Format::Gzip && n > 3 {
                v[0] = 0x1f;
                v[1] = 0x8b;
                v[2] = 8;
            }
            let (out, _) = decompress_partial(fmt, &v, 1 << 20);
            assert!(out.len() <= 1 << 20);
        }
    }
}

#[test]
fn allow_more_bounds_each_part_of_a_long_stream() {
    // Un flujo DEFLATE que se acota por partes (mensajes de WebSocket con contexto compartido):
    // cada parte puede producir lo permitido desde lo ya producido, no mas.
    let comp = deflate::compress(&vec![b'a'; 100_000]);
    let mut d = Decoder::new(Format::Deflate, 0);
    d.allow_more(10);
    let mut out = Vec::new();
    assert_eq!(d.feed(&comp, &mut out), Err(Error::OutputLimit));
    assert!(out.len() <= 10, "{}", out.len());
    // Por partes, con datos poco comprimibles: cada una con su permiso.
    let raw: Vec<u8> = (0..100_000u32).map(|i| (i.wrapping_mul(7919) % 251) as u8 ^ (i >> 9) as u8).collect();
    let comp = deflate::compress(&raw);
    let mut d = Decoder::new(Format::Deflate, 0);
    d.allow_more(60_000);
    let half = comp.len() / 2;
    let mut out = Vec::new();
    d.feed(&comp[..half], &mut out).unwrap();
    let first = out.len();
    assert!(first > 0 && first <= 60_000, "{first}");
    d.allow_more(raw.len() - first);
    d.feed(&comp[half..], &mut out).unwrap();
    d.finish(&mut out).unwrap();
    assert!(out == raw);
}
