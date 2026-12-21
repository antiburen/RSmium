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
            "zst" => Format::Zstd,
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
        for fmt in [Format::Deflate, Format::Zlib, Format::Gzip, Format::Brotli, Format::HttpDeflate, Format::Zstd] {
            if fmt == Format::Gzip && n > 3 {
                v[0] = 0x1f;
                v[1] = 0x8b;
                v[2] = 8;
            }
            if fmt == Format::Zstd && n > 6 {
                // Numero magico y cabecera validos: el azar llega a los bloques.
                v[..6].copy_from_slice(&[0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x50]);
            }
            let (out, _) = decompress_partial(fmt, &v, 1 << 20);
            assert!(out.len() <= 1 << 20);
        }
    }
}

/// Trama zstd a mano: `fhd` (descriptor), cabecera extra y bloques crudos de `data`.
fn zstd_frame(fhd: u8, extra: &[u8], data: &[u8]) -> Vec<u8> {
    let mut f = vec![0x28, 0xb5, 0x2f, 0xfd, fhd];
    f.extend_from_slice(extra);
    let h = (data.len() as u32) << 3 | 1;
    f.extend_from_slice(&h.to_le_bytes()[..3]);
    f.extend_from_slice(data);
    f
}

#[test]
fn zstd_frames_like_chrome() {
    let ok = |d: &[u8]| zstd_decompress(d, 1 << 20);
    // Ventana por descriptor: 8 MiB vale; 8 MiB + 1/8, 16 MiB o 2 GiB no (Chrome:
    // ERR_ZSTD_WINDOW_SIZE_TOO_BIG).
    assert_eq!(ok(&zstd_frame(0, &[13 << 3], b"hola")).unwrap(), b"hola");
    for w in [13 << 3 | 1, 14 << 3, 21 << 3] {
        let e = ok(&zstd_frame(0, &[w], b"hola")).unwrap_err();
        assert!(is_zstd_window_error(e), "{w}: {e}");
    }
    // Un solo segmento: la ventana es el tamano del contenido (4 bytes de FCS).
    let e = ok(&zstd_frame(0xA0, &((8u32 << 20) + 1).to_le_bytes(), b"")).unwrap_err();
    assert!(is_zstd_window_error(e));
    assert_eq!(ok(&zstd_frame(0x20, &[4], b"hola")).unwrap(), b"hola");
    // El contenido debe medir lo declarado.
    assert!(ok(&zstd_frame(0x20, &[5], b"hola")).is_err());
    assert!(ok(&zstd_frame(0x20, &[3], b"hola")).is_err());
    // Diccionario y bit reservado: error. Diccionario 0: vale.
    assert!(ok(&zstd_frame(0x01, &[0x50, 7], b"hola")).is_err());
    assert_eq!(ok(&zstd_frame(0x01, &[0x50, 0], b"hola")).unwrap(), b"hola");
    assert!(ok(&zstd_frame(0x08, &[0x50], b"hola")).is_err());
    // Vacio, solo saltable, saltable delante y detras: bien.
    let skip = [0x5f, 0x2a, 0x4d, 0x18, 3, 0, 0, 0, 1, 2, 3];
    assert_eq!(ok(b"").unwrap(), b"");
    assert_eq!(ok(&skip).unwrap(), b"");
    let mut v = skip.to_vec();
    v.extend(zstd_frame(0, &[0x50], b"ab"));
    v.extend_from_slice(&skip);
    v.extend(zstd_frame(0, &[0x50], b"cd"));
    assert_eq!(ok(&v).unwrap(), b"abcd");
    // Basura o un trozo que no empieza como numero magico detras: error.
    for tail in [&b"\0"[..], b"basura", b"\x28\xb5\x00"] {
        let mut v = zstd_frame(0, &[0x50], b"ab");
        v.extend_from_slice(tail);
        assert!(matches!(ok(&v), Err(Error::Corrupt(_))), "{tail:?}");
    }
    // Un principio de numero magico al final es un flujo cortado, no basura.
    let mut v = zstd_frame(0, &[0x50], b"ab");
    v.extend_from_slice(b"\x28\xb5");
    assert_eq!(ok(&v), Err(Error::Truncated));
    // Suma incorrecta.
    let mut c = fs::read(dir().join("text1.l3.zst")).unwrap();
    assert_eq!(decompress(Format::Zstd, &c, 1 << 20).unwrap(), fs::read(dir().join("text1.raw")).unwrap());
    let n = c.len();
    c[n - 1] ^= 1;
    assert_eq!(decompress(Format::Zstd, &c, 1 << 20), Err(Error::ChecksumMismatch));
}

#[test]
fn zstd_rle_bomb_is_bounded() {
    // Bloques RLE de 128 KiB por 4 bytes de entrada: 4096 bloques serian 512 MiB.
    let mut f = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x58];
    for i in 0..4096u32 {
        let h = (128u32 << 10) << 3 | 1 << 1 | u32::from(i == 4095);
        f.extend_from_slice(&h.to_le_bytes()[..3]);
        f.push(b'z');
    }
    let limit = 3 << 20;
    let (out, r) = decompress_partial(Format::Zstd, &f, limit);
    assert_eq!(r, Err(Error::OutputLimit));
    assert_eq!(out.len(), limit);
    // A trozos tampoco pasa del tope.
    let mut d = Decoder::new(Format::Zstd, limit);
    let mut o = Vec::new();
    let mut err = None;
    for c in f.chunks(7) {
        if let Err(e) = d.feed(c, &mut o) {
            err = Some(e);
            break;
        }
    }
    assert_eq!(err, Some(Error::OutputLimit));
    assert_eq!(o.len(), limit);
    // Un bloque mayor que el maximo de la trama (ventana de 1 KiB) es un error.
    let mut f = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x00];
    let h = 2000u32 << 3 | 1 << 1 | 1;
    f.extend_from_slice(&h.to_le_bytes()[..3]);
    f.push(b'z');
    assert!(zstd_decompress(&f, 1 << 20).is_err());
}

/// Tramas zstd externas en `RSM_ZSTD_VECTORES` (p. ej. `tests/golden-decompression` y
/// `tests/golden-decompression-errors` del repositorio de zstd, o un corpus hecho con libzstd):
/// con `.raw` al lado deben dar ese contenido; en una carpeta cuyo nombre lleve `errors`, fallar;
/// el resto, decodificarse sin error.
#[test]
fn external_zstd_vectors() {
    let Some(root) = std::env::var_os("RSM_ZSTD_VECTORES") else {
        return;
    };
    let mut dirs = vec![PathBuf::from(root)];
    let (mut ok, mut bad) = (0, Vec::new());
    while let Some(d) = dirs.pop() {
        for e in fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                dirs.push(p);
                continue;
            }
            if p.extension().is_none_or(|x| x != "zst") {
                continue;
            }
            let data = fs::read(&p).unwrap();
            let r = zstd_decompress(&data, 1 << 30);
            let raw = p.with_extension("raw");
            let errors = d.file_name().is_some_and(|n| n.to_string_lossy().contains("errors"));
            let good = if errors {
                r.is_err()
            } else if raw.exists() {
                r.as_deref().ok() == Some(&fs::read(&raw).unwrap()[..])
            } else {
                r.is_ok()
            };
            if good {
                ok += 1;
            } else {
                bad.push(format!("{}: {:?}", p.display(), r.map(|v| v.len())));
            }
        }
    }
    eprintln!("vectores zstd: {ok} bien, {} mal", bad.len());
    assert!(bad.is_empty(), "{bad:#?}");
}
