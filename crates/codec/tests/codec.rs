#![forbid(unsafe_code)]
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
        for fmt in [Format::Deflate, Format::Zlib, Format::Gzip, Format::HttpGzip, Format::Brotli, Format::HttpDeflate, Format::Zstd] {
            if matches!(fmt, Format::Gzip | Format::HttpGzip) && n > 3 {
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

#[test]
fn zstd_copies_never_reach_the_previous_frame() {
    // Dos tramas: la segunda se hizo con la primera como diccionario de contenido (sin su
    // identificador), asi que sus copias apuntan a bytes de la trama anterior. Sale la primera
    // y despues un error, de una vez y a trozos (las mitades de la ventana cambian de papel).
    let f = fs::read(dir().join("zstd_crossframe.bin")).unwrap();
    let first = &fs::read(dir().join("text1.raw")).unwrap()[..4000];
    let (out, r) = decompress_partial(Format::Zstd, &f, 1 << 20);
    assert!(matches!(r, Err(Error::Corrupt(_))), "{r:?}");
    assert!(out.starts_with(first));
    for n in [1, 7, 300] {
        let mut d = Decoder::new(Format::Zstd, 1 << 20);
        let mut o = Vec::new();
        let r = f.chunks(n).try_for_each(|c| d.feed(c, &mut o).map(|_| ()));
        assert!(matches!(r, Err(Error::Corrupt(_))), "{n}: {r:?}");
    }
}

/// Trama zstd (ventana de 1 MiB) con un solo bloque comprimido.
fn zstd_block_frame(block: &[u8]) -> Vec<u8> {
    let mut f = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x50];
    f.extend_from_slice(&((block.len() as u32) << 3 | 2 << 1 | 1).to_le_bytes()[..3]);
    f.extend_from_slice(block);
    f
}

/// Bloque de `regen` literales Huffman en un flujo (`ty` 2 con arbol en `body`, 3 con el de
/// antes) y sin secuencias.
fn zstd_huffman_block(ty: u32, body: &[u8], regen: u32) -> Vec<u8> {
    let h = ty | regen << 4 | (body.len() as u32) << 14;
    let mut block = h.to_le_bytes()[..3].to_vec();
    block.extend_from_slice(body);
    block.push(0);
    block
}

/// Trama con literales Huffman cuyos pesos van tal cual (cabecera directa, 4 bits por peso).
fn zstd_huffman_frame(weights: &[u8], stream: &[u8], regen: u32) -> Vec<u8> {
    let mut huf = vec![127 + weights.len() as u8];
    for p in weights.chunks(2) {
        huf.push(p[0] << 4 | p.get(1).copied().unwrap_or(0));
    }
    huf.extend_from_slice(stream);
    zstd_block_frame(&zstd_huffman_block(2, &huf, regen))
}

#[test]
fn zstd_huffman_trees_like_the_spec() {
    let dec = |f: &[u8]| zstd_decompress(f, 1 << 20);
    // La trama de prueba es buena con un arbol valido (pesos 1, 1 y el implicito 2) y algun
    // flujo de un byte: los errores de abajo son del arbol.
    assert!((1..=255u8).any(|b| dec(&zstd_huffman_frame(&[1, 1], &[b], 2)).is_ok()));
    assert!((1..=255u8).any(|b| dec(&zstd_huffman_frame(&[1, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10], &[b], 1)).is_ok()));
    // Arbol de 12 bits (pesos 1, 1, 2..11 y el implicito 12): la especificacion limita los
    // codigos a 11 bits en una trama (libzstd lo acepta hasta 1.6.0).
    let w: Vec<u8> = [1, 1].into_iter().chain(2..=11).collect();
    for l in 1..=255u8 {
        assert!(matches!(dec(&zstd_huffman_frame(&w, &[l], 1)), Err(Error::Corrupt(_))), "{l}");
    }
    // Pesos de 12 a 15 no existen en una trama: error, nunca un indice fuera de rango.
    for x in 12..=15 {
        assert!(matches!(dec(&zstd_huffman_frame(&[x, 1, 1], &[1], 1)), Err(Error::Corrupt(_))), "{x}");
        assert!(matches!(dec(&zstd_huffman_frame(&[1, 1, x], &[1], 1)), Err(Error::Corrupt(_))), "{x}");
    }
    // Pesos comprimidos con FSE cuya tabla nombra el simbolo 12 (probabilidades: 31 para el
    // peso 1 y 1 para el 12, precision 5): error aunque el flujo no lo use. Este flujo de pesos
    // da un arbol valido y el de literales, un literal.
    let body = [6, 0x10, 0xf0, 0xfb, 0x19, 0x00, 0x04, 0x03];
    assert!(matches!(dec(&zstd_block_frame(&zstd_huffman_block(2, &body, 1))), Err(Error::Corrupt(_))));
    // Literales con el arbol anterior sin arbol anterior: en la primera trama o en una trama
    // detras de otra que si tenia (cada trama empieza de cero).
    let prev = fs::read(dir().join("text1.l19.zst")).unwrap();
    for s in 1..=255u8 {
        for regen in [1, 2, 8] {
            let f = zstd_block_frame(&zstd_huffman_block(3, &[s], regen));
            assert!(matches!(dec(&f), Err(Error::Corrupt(_))), "{s}");
            let mut two = prev.clone();
            two.extend_from_slice(&f);
            assert!(matches!(dec(&two), Err(Error::Corrupt(_))), "{s}");
        }
    }
}

#[test]
fn zstd_sequence_tables_like_the_spec() {
    let dec = |f: &[u8]| zstd_decompress(f, 1 << 20);
    // Cuatro literales crudos y una secuencia con la tabla de longitudes de literales dada.
    let block = |modes: u8, rest: &[u8]| {
        let mut b = vec![4 << 3, b'a', b'b', b'c', b'd', 1, modes];
        b.extend_from_slice(rest);
        zstd_block_frame(&b)
    };
    // Una tabla FSE con un solo simbolo (los 32 puntos de precision 5 para el 1) no vale:
    // hacen falta dos o mas (libzstd la acepta hasta 1.6.0). Con ella este flujo daria 7 bytes.
    assert!(matches!(dec(&block(2 << 6, &[0x10, 0xf8, 0x01, 0x00, 0x00, 0x01])), Err(Error::Corrupt(_))));
    // Tablas repetidas sin tabla anterior: en la primera trama o detras de otra que si tenia.
    let prev = fs::read(dir().join("text1.l19.zst")).unwrap();
    for modes in [3 << 6, 3 << 4, 3 << 2] {
        for s in 0..=0xffffu16 {
            let [a, b] = s.to_le_bytes();
            let f = block(modes, &[a, b]);
            assert!(matches!(dec(&f), Err(Error::Corrupt(_))), "{modes} {s}");
            if s % 1024 == 0 {
                let mut two = prev.clone();
                two.extend_from_slice(&f);
                assert!(matches!(dec(&two), Err(Error::Corrupt(_))), "{modes} {s}");
            }
        }
    }
}

#[test]
fn zstd_block_and_header_limits() {
    let dec = |f: &[u8]| zstd_decompress(f, 1 << 20);
    let corrupt = |r: &Result<Vec<u8>, Error>| matches!(r, Err(Error::Corrupt(_)));
    // Copias mas atras de la ventana declarada (1 KiB), aunque esos bytes ya esten producidos;
    // con el descriptor original (4 KiB) la misma trama es buena.
    let mut f = fs::read(dir().join("zstd_window_lie.bin")).unwrap();
    assert!(corrupt(&dec(&f)));
    f[5] = 2 << 3;
    assert_eq!(dec(&f).unwrap(), &fs::read(dir().join("text1.raw")).unwrap()[..12288]);
    // Tamano de contenido 2^64-1 o 2^64-2: valores reservados, error ya en la cabecera (sin
    // esperar al final de la trama, que aqui no llega).
    for fcs in [u64::MAX, u64::MAX - 1] {
        let mut extra = vec![0x50];
        extra.extend_from_slice(&fcs.to_le_bytes());
        let f = zstd_frame(0xC0, &extra, b"ABC");
        assert!(corrupt(&dec(&f)));
        assert!(matches!(Decoder::new(Format::Zstd, 1 << 20).feed(&f[..14], &mut Vec::new()), Err(Error::Corrupt(_))));
    }
    // Bloque comprimido vacio: le faltan las cabeceras de literales y secuencias.
    for fhd in [&[0x00, 0x50][..], &[0x20, 0]] {
        let mut f = vec![0x28, 0xb5, 0x2f, 0xfd];
        f.extend_from_slice(fhd);
        f.extend_from_slice(&[2 << 1 | 1, 0, 0]);
        assert!(corrupt(&dec(&f)), "{fhd:?}");
    }
    // RLE demasiado grande: error con la cabecera, sin esperar a su byte. Con tamano de
    // contenido 0 (ventana 0) no cabe ni un RLE vacio, que ocupa 1 byte.
    let mut f = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x00];
    f.extend_from_slice(&(1025u32 << 3 | 1 << 1 | 1).to_le_bytes()[..3]);
    assert!(matches!(Decoder::new(Format::Zstd, 1 << 20).feed(&f, &mut Vec::new()), Err(Error::Corrupt(_))));
    let f = [0x28, 0xb5, 0x2f, 0xfd, 0x20, 0x00, 1 << 1 | 1, 0, 0, b'a'];
    assert!(corrupt(&dec(&f)));
    let f = [0x28, 0xb5, 0x2f, 0xfd, 0x20, 0x01, 1 << 3 | 1 << 1 | 1, 0, 0, b'a'];
    assert_eq!(dec(&f).unwrap(), b"a");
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

fn fnv64(d: &[u8]) -> u64 {
    d.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// Casos zstd pequenos y casi todos danados (`zstd_casos.bin`), elegidos porque cada uno
/// delata alguna comprobacion del decodificador si se quita o se afloja. Cada registro lleva
/// el resultado esperado (0 bien, 1 cortado, 2 error), los bytes que salen y su FNV-1a, y un
/// indicador: 0 si libzstd 1.5.7 da lo mismo; 1 si 1.5.7 lo acepta pero las versiones
/// posteriores a 1.6.0 y la especificacion lo rechazan. `gen_fixtures.py --casos` los comprueba
/// con libzstd. De una vez y a trozos de 7 bytes debe salir lo mismo.
#[test]
fn zstd_case_verdicts() {
    let d = fs::read(dir().join("zstd_casos.bin")).unwrap();
    let limit = 1 << 22;
    let (mut i, mut n, mut bad) = (0usize, 0, Vec::new());
    while i < d.len() {
        let len = u32::from_le_bytes(d[i..i + 4].try_into().unwrap()) as usize;
        let (code, out_len) = (d[i + 4], u32::from_le_bytes(d[i + 5..i + 9].try_into().unwrap()) as usize);
        let hash = u64::from_le_bytes(d[i + 9..i + 17].try_into().unwrap());
        let data = &d[i + 18..i + 18 + len];
        i += 18 + len;
        let (out, r) = decompress_partial(Format::Zstd, data, limit);
        let got = match r {
            Ok(()) => 0,
            Err(Error::Truncated) => 1,
            Err(_) => 2,
        };
        let mut dec = Decoder::new(Format::Zstd, limit);
        let mut o2 = Vec::new();
        let mut r2 = Ok(());
        for c in data.chunks(7) {
            r2 = dec.feed(c, &mut o2).map(|_| ());
            if r2.is_err() {
                break;
            }
        }
        if r2.is_ok() {
            r2 = dec.finish(&mut o2);
        }
        let same = r == r2 && (r.is_err() || out == o2);
        if got != code || !same || (code == 0 && (out.len() != out_len || fnv64(&out) != hash)) {
            bad.push(format!("caso {n}: esperado {code}, sale {r:?} (a trozos {r2:?})"));
        }
        n += 1;
    }
    assert!(n > 50 && bad.is_empty(), "{n} casos: {bad:#?}");
}

/// Bloque zstd comprimido con una sola secuencia: `lit` literales crudos y copia de
/// `65539 + ml_extra` bytes a distancia `offset` (tablas RLE: LL `lit.len()`, OF segun la
/// distancia, ML 52).
fn zstd_one_sequence(offset: u32, ml_extra: u32, lit: &[u8]) -> Vec<u8> {
    let ov = u64::from(offset) + 3;
    let ofsym = 63 - ov.leading_zeros();
    let v = 1u64 << (ofsym + 16) | (ov - (1 << ofsym)) << 16 | u64::from(ml_extra);
    let mut p = vec![(lit.len() as u8) << 3];
    p.extend_from_slice(lit);
    p.extend_from_slice(&[1, 0x54, lit.len() as u8, ofsym as u8, 52]);
    p.extend_from_slice(&v.to_le_bytes()[..(ofsym as usize + 16) / 8 + 1]);
    let mut b = ((p.len() as u32) << 3 | 2 << 1).to_le_bytes()[..3].to_vec();
    b.extend_from_slice(&p);
    b
}

/// Regresion (revision de 398a080): con la mitad de la ventana como umbral para cambiar de
/// mitad, una copia a distancia de casi toda la ventana justo tras el cambio leia historial que
/// ya no estaba, y ninguna prueba lo veia. Ventana de 8 MiB, casi dos ventanas de bloques crudos
/// y dos copias a 8 MiB y 8 MiB - 1, de una vez y a trozos.
#[test]
fn zstd_copies_at_full_window_after_the_halves_swap() {
    const W: usize = 8 << 20;
    let mut rng = Rng(0x005e_ed0f_8a11);
    for (t, offset, lit) in [(2 * W - 5, W, &b""[..]), (W + 4095, W - 1, b"xyz"), (W + (300 << 10) + 7, W, b"")] {
        let data: Vec<u8> = (0..t).map(|_| rng.next() as u8).collect();
        let mut f = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, 13 << 3];
        for part in data.chunks(128 << 10) {
            f.extend_from_slice(&((part.len() as u32) << 3).to_le_bytes()[..3]);
            f.extend_from_slice(part);
        }
        f.extend_from_slice(&zstd_one_sequence(offset as u32, 1000, lit));
        f.extend_from_slice(&zstd_one_sequence(offset as u32 - 1, 12345, b""));
        f.extend_from_slice(&[1, 0, 0]);
        let mut want = data;
        want.extend_from_slice(lit);
        for (o, n) in [(offset, 65539 + 1000), (offset - 1, 65539 + 12345)] {
            for _ in 0..n {
                want.push(want[want.len() - o]);
            }
        }
        for chunk in [1000, 65536, 300_000, f.len()] {
            let mut d = Decoder::new(Format::Zstd, 64 << 20);
            let mut out = Vec::new();
            for c in f.chunks(chunk) {
                d.feed(c, &mut out).unwrap();
            }
            d.finish(&mut out).unwrap();
            assert!(out == want, "t {t} distancia {offset} trozos {chunk}: {} bytes, {:x} frente a {:x}", out.len(), fnv64(&out), fnv64(&want));
        }
    }
}

/// Con `set_output_piece`, cada llamada saca como mucho la pieza (mas un simbolo de inflate, una
/// orden de brotli de 16 KiB o un bloque de zstd) y, volviendo a llamar mientras `has_more_output`, la salida es
/// la misma que sin limite, con cualquier troceo de la entrada.
#[test]
fn output_pieces_are_bounded_and_lossless() {
    let mut files: Vec<_> = fs::read_dir(dir()).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    let mut checked = 0;
    for p in files {
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        let fmt = match name.rsplit('.').next() {
            Some("gz") => Format::Gzip,
            Some("z") => Format::Zlib,
            Some("deflate") => Format::Deflate,
            Some("br") => Format::Brotli,
            Some("zst") => Format::Zstd,
            _ => continue,
        };
        let Ok(raw) = fs::read(dir().join(format!("{}.raw", name.split('.').next().unwrap()))) else { continue };
        let input = fs::read(&p).unwrap();
        let slack = match fmt {
            Format::Zstd => 128 << 10,
            Format::Brotli => 16 << 10,
            _ => 258,
        };
        for (piece, chunk) in [(1, 4096), (100, 7), (5000, 1 << 20), (70_000, 333)] {
            let mut d = Decoder::new(fmt, raw.len() + 1);
            d.set_output_piece(piece);
            let mut out = Vec::new();
            let call = |d: &mut Decoder, inp: &[u8], out: &mut Vec<u8>, fin: bool| {
                let before = out.len();
                if fin {
                    d.finish(out).unwrap()
                } else {
                    d.feed(inp, out).map(|_| ()).unwrap()
                }
                assert!(out.len() - before <= piece + slack, "{name}: {} bytes con pieza {piece}", out.len() - before);
            };
            for c in input.chunks(chunk) {
                call(&mut d, c, &mut out, false);
                while d.has_more_output() {
                    call(&mut d, &[], &mut out, false);
                }
            }
            call(&mut d, &[], &mut out, true);
            while d.has_more_output() {
                call(&mut d, &[], &mut out, true);
            }
            assert!(out == raw, "{name} pieza {piece} trozos {chunk}");
        }
        // Regresion: todo de una vez y luego solo `finish` mientras quede salida. Una pausa en
        // medio de una copia larga deja la entrada ya leida, y `finish` no seguia.
        let mut d = Decoder::new(fmt, raw.len() + 1);
        d.set_output_piece(1);
        let mut out = Vec::new();
        d.feed(&input, &mut out).unwrap();
        d.finish(&mut out).unwrap();
        while d.has_more_output() {
            d.finish(&mut out).unwrap();
        }
        assert!(out == raw, "{name}: solo finish");
        checked += 1;
    }
    assert!(checked > 40, "{checked}");
}

/// Regresion: con la pieza llena, lo que quedaba de la entrada se copiaba entero a la entrada
/// pendiente (con su tope de 4 MiB) en cada pausa, asi que una llamada con mucha entrada fallaba
/// con "entrada pendiente excesiva" (y copiaba de mas). Ahora se avanza sin copiar.
#[test]
fn output_pieces_with_one_huge_input() {
    let mut rng = Rng(0xfeed_beef);
    let mut raw = sample(&mut rng, 5 << 20, 0);
    raw.extend_from_slice(&sample(&mut rng, 1 << 20, 1));
    for (fmt, input) in [(Format::Deflate, deflate::compress_level(&raw, 0)), (Format::HttpDeflate, deflate::compress_level(&raw, 1))] {
        assert!(input.len() > 5 << 20);
        let mut d = Decoder::new(fmt, raw.len());
        d.set_output_piece(64 << 10);
        let mut out = Vec::new();
        let (mut calls, mut biggest) = (0, 0);
        let mut r = d.feed(&input, &mut out).map(|_| ());
        while r.is_ok() && d.has_more_output() {
            let before = out.len();
            r = d.feed(&[], &mut out).map(|_| ());
            biggest = biggest.max(out.len() - before);
            calls += 1;
        }
        r.unwrap();
        d.finish(&mut out).unwrap();
        assert!(out == raw && calls > 80 && biggest <= (64 << 10) + 258, "{calls} llamadas, pieza {biggest}");
    }
}

/// Brotli de un meta-bloque de `mlen` bytes hecho de una sola orden: un literal `z` y una copia a
/// distancia 1 del resto. Los codigos de orden y de distancia tienen dos simbolos (un bit cada
/// uno) para que la orden acabe justo en el byte 15; detras va el fin del flujo.
fn brotli_one_copy(mlen: u32) -> Vec<u8> {
    let mut bits: Vec<(u32, u32)> = vec![(0, 1), (0, 1), (2, 2), (mlen - 1, 24), (0, 1), (0, 1), (0, 1), (0, 1), (0, 2), (0, 4), (0, 2), (0, 1), (0, 1)];
    // Literales: un simbolo. Ordenes y distancias: dos, el que se usa es el menor (bit 0).
    bits.extend([(1, 2), (0, 2), (u32::from(b'z'), 8)]);
    bits.extend([(1, 2), (1, 2), (384 + (1 << 3) + 7, 10), (703, 10)]);
    bits.extend([(1, 2), (1, 2), (8, 6), (63, 6)]);
    bits.extend([(0, 1), (mlen - 1 - 2118, 24), (0, 1), (1, 1), (1, 1)]);
    let (mut out, mut n) = (Vec::new(), 0u32);
    for (v, k) in bits {
        for i in 0..k {
            if n % 8 == 0 {
                out.push(0);
            }
            *out.last_mut().unwrap() |= (((v >> i) & 1) as u8) << (n % 8);
            n += 1;
        }
    }
    out
}

/// Regresion: una pausa con la pieza llena en medio de una copia larga puede dejar leida toda la
/// entrada, y `finish` solo seguia si quedaba entrada pendiente: se paraba en `Truncated` con la
/// copia a medias. Entero sale todo; cortado justo tras la orden, sale la copia y luego el error.
#[test]
fn finish_resumes_a_paused_copy_without_input() {
    let f = brotli_one_copy(1 << 22);
    assert_eq!(f.len(), 16);
    for (input, end) in [(&f[..], Ok(())), (&f[..15], Err(Error::Truncated))] {
        let mut d = Decoder::new(Format::Brotli, 8 << 20);
        d.set_output_piece(64 << 10);
        let mut out = Vec::new();
        d.feed(input, &mut out).unwrap();
        assert!(d.has_more_output());
        let mut calls = 0;
        let r = loop {
            let r = d.finish(&mut out);
            calls += 1;
            if r.is_err() || !d.has_more_output() {
                break r;
            }
        };
        assert_eq!(r, end);
        assert!(out.len() == 1 << 22 && out.iter().all(|&b| b == b'z') && calls > 60, "{} bytes en {calls}", out.len());
    }
}

/// Escritor de bits de brotli (LSB primero) para flujos de prueba hechos a mano.
struct BrBits {
    out: Vec<u8>,
    n: u64,
}

impl BrBits {
    fn put(&mut self, v: u32, k: u32) {
        for i in 0..k {
            if self.n % 8 == 0 {
                self.out.push(0);
            }
            *self.out.last_mut().unwrap() |= (((v >> i) & 1) as u8) << (self.n % 8);
            self.n += 1;
        }
    }

    /// Cabecera de meta-bloque no ultimo, con 4 o 5 nibbles de MLEN (hasta 1 MiB).
    fn meta(&mut self, mlen: u32, uncompressed: bool) {
        assert!(mlen <= 1 << 20);
        self.put(0, 1);
        if mlen <= 65536 {
            self.put(0, 2);
            self.put(mlen - 1, 16);
        } else {
            self.put(1, 2);
            self.put(mlen - 1, 20);
        }
        self.put(u32::from(uncompressed), 1);
    }

    fn raw(&mut self, bytes: &[u8]) {
        self.n = self.n.div_ceil(8) * 8;
        self.out.extend_from_slice(bytes);
        self.n += 8 * bytes.len() as u64;
    }
}

/// Brotli con bloques sin comprimir grandes e inserciones de 300 000 y 30 000 literales en una
/// sola orden (cuatro literales de 2 bits), y lo que debe salir. La de 30 000 lleva detras
/// entrada de sobra, asi que va por el camino rapido de una orden entera.
fn brotli_raw_and_long_insert() -> (Vec<u8>, Vec<u8>) {
    let mut rng = 0x1234_5678_9abc_def0u64;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let mut w = BrBits { out: Vec::new(), n: 0 };
    let mut raw = Vec::new();
    w.put(0, 1); // WBITS 16
    let a: Vec<u8> = (0..200_000).map(|_| next() as u8).collect();
    w.meta(a.len() as u32, true);
    w.raw(&a);
    raw.extend_from_slice(&a);
    for (ins, after) in [(300_000u32, 70_000usize), (30_000, 700_000)] {
        insert_block(&mut w, &mut raw, &mut next, ins);
        let b: Vec<u8> = (0..after).map(|_| next() as u8).collect();
        w.meta(b.len() as u32, true);
        w.raw(&b);
        raw.extend_from_slice(&b);
    }
    w.put(1, 1);
    w.put(1, 1);
    (w.out, raw)
}

/// Meta-bloque comprimido de una sola orden que inserta `ins` literales de `acgt` (de 22594 a
/// 1 MiB): la orden 504 es la insercion de codigo 23 (22594 + 24 bits) y la copia de codigo 0.
fn insert_block(w: &mut BrBits, raw: &mut Vec<u8>, next: &mut impl FnMut() -> u64, ins: u32) {
    w.meta(ins, false);
    for _ in 0..3 {
        w.put(0, 1); // un tipo de bloque por categoria
    }
    w.put(0, 2); // NPOSTFIX
    w.put(0, 4); // NDIRECT
    w.put(0, 2); // modo de contexto
    w.put(0, 1); // un arbol de literales
    w.put(0, 1); // un arbol de distancias
    // Literales: codigo simple de cuatro simbolos de 2 bits (en orden, codigos 0..3).
    let lits = *b"acgt";
    w.put(1, 2);
    w.put(3, 2);
    for &l in &lits {
        w.put(u32::from(l), 8);
    }
    w.put(0, 1);
    w.put(1, 2);
    w.put(0, 2);
    w.put(504, 10);
    w.put(1, 2);
    w.put(0, 2);
    w.put(0, 6);
    w.put(ins - 22594, 24);
    for _ in 0..ins {
        let r = (next() >> 30) as usize & 3;
        w.put(((r & 1) << 1 | r >> 1) as u32, 2);
        raw.push(lits[r]);
    }
}

/// Brotli por piezas de 1, 7, 16K y 256K frente a una sola pasada, con bloques sin comprimir
/// mayores que la pieza (deben pausar) e inserciones largas (sus literales no pueden saltarse el
/// limite de la pieza): misma salida y ninguna llamada pasa de la pieza mas 16 KiB.
#[test]
fn brotli_pieces_match_one_pass() {
    let (f, raw) = brotli_raw_and_long_insert();
    let mut d = Decoder::new(Format::Brotli, 1 << 24);
    let mut whole = Vec::new();
    d.feed(&f, &mut whole).unwrap();
    d.finish(&mut whole).unwrap();
    assert!(whole == raw, "una pasada: {} de {}", whole.len(), raw.len());
    for piece in [1usize, 7, 16 << 10, 256 << 10] {
        for chunk in [1 << 20, 4096, 13] {
            let mut d = Decoder::new(Format::Brotli, 1 << 24);
            d.set_output_piece(piece);
            let mut out = Vec::new();
            let mut biggest = 0;
            let mut step = |d: &mut Decoder, inp: &[u8], out: &mut Vec<u8>, fin: bool| {
                let before = out.len();
                if fin {
                    d.finish(out).unwrap();
                } else {
                    d.feed(inp, out).unwrap();
                }
                biggest = biggest.max(out.len() - before);
            };
            for c in f.chunks(chunk) {
                step(&mut d, c, &mut out, false);
                while d.has_more_output() {
                    step(&mut d, &[], &mut out, false);
                }
            }
            step(&mut d, &[], &mut out, true);
            while d.has_more_output() {
                step(&mut d, &[], &mut out, true);
            }
            assert!(out == whole, "pieza {piece} trozos {chunk}: {} de {}", out.len(), whole.len());
            assert!(biggest <= piece + (16 << 10), "pieza {piece} trozos {chunk}: {biggest}");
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
