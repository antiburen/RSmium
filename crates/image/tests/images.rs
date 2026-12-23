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
use rsm_codec::crc32;
use rsm_image::*;
use std::fs;
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("data")
}

struct Entry {
    name: String,
    w: u32,
    h: u32,
    crcs: Vec<u32>,
}

fn manifest() -> Vec<Entry> {
    let txt = fs::read_to_string(dir().join("manifest.txt")).unwrap();
    txt.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let p: Vec<&str> = l.split(' ').collect();
            Entry { name: p[0].to_string(), w: p[1].parse().unwrap(), h: p[2].parse().unwrap(), crcs: p[3].split(',').map(|c| c.parse().unwrap()).collect() }
        })
        .collect()
}

fn lim() -> Limits {
    Limits { max_pixels: 1 << 22, max_bytes: 64 << 20, max_dimension: 8192 }
}

#[test]
fn decode_matches_reference() {
    let m = manifest();
    assert!(m.len() > 30);
    for e in &m {
        let data = fs::read(dir().join(&e.name)).unwrap();
        let info = read_info(&data).unwrap_or_else(|er| panic!("{}: {er}", e.name));
        assert_eq!((info.width, info.height), (e.w, e.h), "{}", e.name);
        if e.crcs.len() == 1 {
            let img = decode(&data, &lim()).unwrap_or_else(|er| panic!("{}: {er}", e.name));
            assert_eq!((img.width, img.height), (e.w, e.h), "{}", e.name);
            assert!(img.complete, "{}", e.name);
            assert_eq!(img.rgba.len(), (e.w * e.h * 4) as usize);
            assert_eq!(crc32(&img.rgba), e.crcs[0], "{}: pixeles distintos", e.name);
        } else {
            assert!(info.animated, "{}", e.name);
            let mut a = Animation::new(&data, &lim()).unwrap();
            let mut got = Vec::new();
            while let Some(f) = a.next_frame().unwrap() {
                got.push(crc32(f.rgba));
            }
            assert_eq!(got, e.crcs, "{}: fotogramas distintos", e.name);
            // Rebobinar repite lo mismo.
            a.rewind();
            assert_eq!(crc32(a.next_frame().unwrap().unwrap().rgba), e.crcs[0]);
        }
    }
}

#[test]
fn detect_by_signature() {
    for e in manifest() {
        let data = fs::read(dir().join(&e.name)).unwrap();
        let f = detect(&data).unwrap();
        let want = match e.name.rsplit('.').next().unwrap() {
            "png" => Format::Png,
            "jpg" => Format::Jpeg,
            "gif" => Format::Gif,
            "webp" => Format::WebP,
            "bmp" => Format::Bmp,
            _ => Format::Ico,
        };
        assert_eq!(f, want, "{}", e.name);
    }
    assert_eq!(detect(b"hello world, not an image"), None);
    assert_eq!(read_info(b"hello world, not an image").unwrap_err(), Error::UnknownFormat);
}

#[test]
fn scaled_decoding() {
    for name in ["jpeg_420.jpg", "jpeg_444.jpg", "jpeg_prog.jpg", "jpeg_gray.jpg", "png_RGB.png", "webp_lossy.webp"] {
        let data = fs::read(dir().join(name)).unwrap();
        let full = decode(&data, &lim()).unwrap();
        for d in [1u8, 2, 4, 8] {
            let s = decode_scaled(&data, &lim(), d).unwrap();
            assert_eq!(s.width, full.width.div_ceil(d as u32), "{name} 1/{d}");
            assert_eq!(s.height, full.height.div_ceil(d as u32), "{name} 1/{d}");
            assert_eq!(s.rgba.len(), (s.width * s.height * 4) as usize);
        }
        // El promedio global de color se conserva aproximadamente.
        let mean = |i: &Image| i.rgba.iter().step_by(4).map(|&v| v as f64).sum::<f64>() / (i.rgba.len() / 4) as f64;
        let s8 = decode_scaled(&data, &lim(), 8).unwrap();
        assert!((mean(&full) - mean(&s8)).abs() < 12.0, "{name}: {} vs {}", mean(&full), mean(&s8));
    }
    assert!(decode_scaled(&fs::read(dir().join("png_RGB.png")).unwrap(), &lim(), 3).is_err());
}

#[test]
fn limits_are_enforced() {
    let data = fs::read(dir().join("webp_lossy.webp")).unwrap();
    let tiny = Limits { max_pixels: 100, max_bytes: 1 << 20, max_dimension: 1000 };
    assert_eq!(decode(&data, &tiny).unwrap_err(), Error::TooLarge);
    let narrow = Limits { max_pixels: 1 << 20, max_bytes: 1 << 20, max_dimension: 10 };
    for e in manifest() {
        let d = fs::read(dir().join(&e.name)).unwrap();
        if e.w > 10 || e.h > 10 {
            assert_eq!(decode(&d, &narrow).unwrap_err(), Error::TooLarge, "{}", e.name);
        }
        let bytes = Limits { max_pixels: 1 << 30, max_bytes: 100, max_dimension: 1 << 14 };
        assert!(decode(&d, &bytes).is_err(), "{}", e.name);
    }
    // PNG que declara 2^31 x 2^31: se rechaza sin reservar memoria.
    let mut png = fs::read(dir().join("png_RGB.png")).unwrap();
    png[16..20].copy_from_slice(&0x7fff_ffffu32.to_be_bytes());
    png[20..24].copy_from_slice(&0x7fff_ffffu32.to_be_bytes());
    assert!(decode(&png, &lim()).is_err());
}

#[test]
fn truncated_images_keep_what_was_decoded() {
    for name in ["png_RGB.png", "png_il_RGB.png", "jpeg_420.jpg", "jpeg_prog.jpg", "webp_lossy.webp", "webp_ll.webp", "gif_disp0.gif", "bmp_RGB.bmp"] {
        let data = fs::read(dir().join(name)).unwrap();
        let full = decode(&data, &lim()).unwrap();
        let mut partial_seen = false;
        for cut in (data.len() / 4..data.len() - 1).step_by(7) {
            match decode(&data[..cut], &lim()) {
                Ok(img) => {
                    assert_eq!((img.width, img.height), (full.width, full.height), "{name} @{cut}");
                    if !img.complete {
                        partial_seen = true;
                    }
                }
                Err(e) => assert!(matches!(e, Error::Truncated | Error::Corrupt(_)), "{name} @{cut}: {e}"),
            }
        }
        assert!(partial_seen, "{name}: nunca devolvio imagen parcial");
    }
    // Un PNG cortado por la mitad conserva las primeras filas exactamente.
    let data = fs::read(dir().join("png_RGB.png")).unwrap();
    let full = decode(&data, &lim()).unwrap();
    let part = decode(&data[..data.len() / 2], &lim()).unwrap();
    assert!(!part.complete);
    let row = (full.width * 4) as usize;
    assert_eq!(&part.rgba[..row * 3], &full.rgba[..row * 3]);
}

#[test]
fn png_encoder_roundtrip() {
    let (w, h) = (37u32, 21u32);
    let mut rgba = Vec::new();
    for y in 0..h {
        for x in 0..w {
            rgba.extend_from_slice(&[(x * 7) as u8, (y * 11) as u8, (x * y) as u8, 255]);
        }
    }
    let png = encode_png(w, h, &rgba, PixelFormat::Straight).unwrap();
    let back = decode(&png, &lim()).unwrap();
    assert_eq!(back.rgba, rgba);
    // Con transparencia: el ida y vuelta premultiplicado conserva los valores.
    let mut a = rgba.clone();
    for (i, p) in a.chunks_exact_mut(4).enumerate() {
        p[3] = (i * 5) as u8;
    }
    let png = encode_png(w, h, &a, PixelFormat::Straight).unwrap();
    let back = decode(&png, &lim()).unwrap();
    for (b, s) in back.rgba.chunks_exact(4).zip(a.chunks_exact(4)) {
        assert_eq!(b[3], s[3]);
        assert_eq!(b[0], ((s[0] as u32 * s[3] as u32 + 127) / 255) as u8);
    }
    assert!(encode_png(0, 5, &[], PixelFormat::Straight).is_err());
    assert!(encode_png(2, 2, &[0; 15], PixelFormat::Straight).is_err());
}

#[test]
fn jpeg_encoder_roundtrip() {
    // Degradado suave de tamano que no es multiplo de 16: los bordes se repiten.
    let (w, h) = (37u32, 21u32);
    let mut rgba = Vec::new();
    for y in 0..h {
        for x in 0..w {
            rgba.extend_from_slice(&[(x * 6) as u8, (y * 11) as u8, 200 - (x + y) as u8, 255]);
        }
    }
    let max_err = |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(x, y)| (*x as i32 - *y as i32).abs()).max().unwrap_or(0);
    let jpeg = encode_jpeg(w, h, &rgba, PixelFormat::Straight, DEFAULT_JPEG_QUALITY).unwrap();
    assert_eq!(detect(&jpeg), Some(Format::Jpeg));
    assert!(jpeg.starts_with(&[0xff, 0xd8]) && jpeg.ends_with(&[0xff, 0xd9]));
    let back = decode(&jpeg, &lim()).unwrap();
    assert!(back.complete);
    assert_eq!((back.width, back.height), (w, h));
    assert!(back.rgba.chunks_exact(4).all(|p| p[3] == 255), "JPEG es opaco");
    let err = max_err(&back.rgba, &rgba);
    assert!(err <= 12, "error maximo {err} con calidad 0,92");
    // Menos calidad, menos bytes y mas error; la calidad 1 casi no pierde.
    let low = encode_jpeg(w, h, &rgba, PixelFormat::Straight, 0.1).unwrap();
    let best = encode_jpeg(w, h, &rgba, PixelFormat::Straight, 1.0).unwrap();
    assert!(low.len() < jpeg.len() && jpeg.len() < best.len(), "{} {} {}", low.len(), jpeg.len(), best.len());
    assert!(max_err(&decode(&best, &lim()).unwrap().rgba, &rgba) <= 6);
    // Transparente: se mezcla sobre negro (como Chrome), recto o premultiplicado.
    let half: Vec<u8> = (0..w * h).flat_map(|_| [200u8, 100, 50, 128]).collect();
    let pre: Vec<u8> = (0..w * h).flat_map(|_| [100u8, 50, 25, 128]).collect();
    for (px, f) in [(&half, PixelFormat::Straight), (&pre, PixelFormat::Premultiplied)] {
        let back = decode(&encode_jpeg(w, h, px, f, 0.92).unwrap(), &lim()).unwrap();
        let p = &back.rgba[(10 * w as usize + 10) * 4..][..4];
        assert!(max_err(p, &[100, 50, 25, 255]) <= 4, "{p:?}");
    }
    // Un lienzo grande y liso ocupa poco (antes se codificaba como PNG).
    let (bw, bh) = (320u32, 180u32);
    let flat: Vec<u8> = (0..bw * bh).flat_map(|_| [37u8, 211, 103, 255]).collect();
    let small = encode_jpeg(bw, bh, &flat, PixelFormat::Straight, 0.92).unwrap();
    assert!(small.len() < 4096, "{}", small.len());
    assert!(max_err(&decode(&small, &lim()).unwrap().rgba[..4], &[37, 211, 103, 255]) <= 3);
    assert!(encode_jpeg(0, 5, &[], PixelFormat::Straight, 0.9).is_err());
    assert!(encode_jpeg(2, 2, &[0; 15], PixelFormat::Straight, 0.9).is_err());
    assert!(encode_jpeg(70_000, 1, &vec![0; 280_000], PixelFormat::Straight, 0.9).is_err(), "JPEG no pasa de 65535");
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

#[test]
fn mutation_fuzz_fixed_seed() {
    let small = Limits { max_pixels: 1 << 20, max_bytes: 16 << 20, max_dimension: 4096 };
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let iters: u32 = std::env::var("RSM_FUZZ_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(300);
    let mut runs = 0u32;
    for e in manifest() {
        let data = fs::read(dir().join(&e.name)).unwrap();
        for _ in 0..iters {
            let cpu = || rsm_sys::process::current_cpu_time().unwrap();
            let (t0, c0) = (std::time::Instant::now(), cpu());
            let mut m = data.clone();
            match rng.next() % 5 {
                0 | 1 => {
                    for _ in 0..1 + rng.next() % 4 {
                        let p = rng.next() as usize % m.len();
                        m[p] ^= 1 << (rng.next() % 8);
                    }
                }
                2 => m.truncate(rng.next() as usize % m.len()),
                3 => {
                    let p = rng.next() as usize % m.len();
                    m[p] = rng.next() as u8;
                }
                _ => {
                    // Cabecera destrozada.
                    for _ in 0..4 {
                        let p = rng.next() as usize % m.len().min(40);
                        m[p] = rng.next() as u8;
                    }
                }
            }
            let _ = read_info(&m);
            if let Ok(img) = decode(&m, &small) {
                assert!(img.rgba.len() as u64 <= small.max_bytes);
                assert_eq!(img.rgba.len(), img.width as usize * img.height as usize * 4);
            }
            let _ = decode_scaled(&m, &small, 4);
            if let Ok(mut a) = Animation::new(&m, &small) {
                let mut n = 0;
                while let Ok(Some(_)) = a.next_frame() {
                    n += 1;
                    if n > 20 {
                        break;
                    }
                }
            }
            // Lenta si gasta 3 s de CPU ademas de tardarlos. La CPU es la del proceso (la
            // decodificacion reparte en varios hilos) y las demas pruebas tambien suman en ella:
            // por eso se piden las dos cosas, y un equipo cargado solo alarga el reloj.
            let slow = t0.elapsed().as_secs() >= 3 && (cpu() - c0).as_secs() >= 3;
            assert!(!slow, "{}: decodificacion demasiado lenta", e.name);
            runs += 1;
        }
    }
    assert!(runs > 8000);
}

#[test]
fn pure_random_input() {
    let small = Limits { max_pixels: 1 << 20, max_bytes: 16 << 20, max_dimension: 4096 };
    let mut rng = Rng(5);
    let heads: [&[u8]; 6] = [b"\x89PNG\r\n\x1a\n", b"\xff\xd8\xff\xe0", b"GIF89a", b"RIFF\0\0\0\0WEBPVP8 ", b"BM", b"\0\0\x01\0\x01\0"];
    for i in 0..4000 {
        let n = (rng.next() % 300) as usize;
        let mut v: Vec<u8> = heads[i % 6].to_vec();
        v.extend((0..n).map(|_| rng.next() as u8));
        let _ = read_info(&v);
        let _ = decode(&v, &small);
    }
}

#[test]
fn jpeg_exif_orientation_changes_info() {
    // Parcha el APP1 sintetico: se construye uno a mano insertandolo tras SOI.
    let data = fs::read(dir().join("jpeg_444.jpg")).unwrap();
    let base = read_info(&data).unwrap();
    for o in 1u8..=8 {
        let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
        exif.extend_from_slice(&[o, 0, 0, 0, 0, 0, 0, 0]);
        let mut j = vec![0xff, 0xd8, 0xff, 0xe1];
        j.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        j.extend_from_slice(&exif);
        j.extend_from_slice(&data[2..]);
        let i = read_info(&j).unwrap();
        assert_eq!(i.orientation, o);
        let img = decode(&j, &lim()).unwrap();
        if o >= 5 {
            assert_eq!((i.width, i.height), (base.height, base.width));
        } else {
            assert_eq!((i.width, i.height), (base.width, base.height));
        }
        assert_eq!((img.width, img.height), (i.width, i.height));
        // Cada pixel va a su sitio, tambien en la decodificacion reducida.
        for d in [1u8, 2] {
            let up = decode_scaled(&data, &lim(), d).unwrap();
            let img = decode_scaled(&j, &lim(), d).unwrap();
            let (w, h) = (up.width as usize, up.height as usize);
            let nw = img.width as usize;
            for y in 0..h {
                for x in 0..w {
                    let (dx, dy) = match o {
                        1 => (x, y),
                        2 => (w - 1 - x, y),
                        3 => (w - 1 - x, h - 1 - y),
                        4 => (x, h - 1 - y),
                        5 => (y, x),
                        6 => (h - 1 - y, x),
                        7 => (h - 1 - y, w - 1 - x),
                        _ => (y, w - 1 - x),
                    };
                    let (s, t) = ((y * w + x) * 4, (dy * nw + dx) * 4);
                    assert_eq!(up.rgba[s..s + 4], img.rgba[t..t + 4], "orientacion {o} 1/{d} ({x}, {y})");
                }
            }
        }
    }
}

/// JPEG progresivo gris de 8x8 con los `n` primeros de 883 scans legales: DC (+50, gris 178) y luego cada
/// coeficiente AC por aproximaciones sucesivas (Al 13 y 13 refinamientos), todos a cero.
fn progressive_jpeg(n: usize) -> Vec<u8> {
    fn seg(out: &mut Vec<u8>, m: u8, body: &[u8]) {
        out.extend_from_slice(&[0xff, m]);
        out.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(body);
    }
    let mut scans = vec![(0u8, 0u8, 0u8)];
    for k in 1..64u8 {
        scans.push((k, 0, 13));
        for al in (0..13u8).rev() {
            scans.push((k, al + 1, al));
        }
    }
    let mut j = vec![0xff, 0xd8];
    seg(&mut j, 0xdb, &[[0u8].as_slice(), &[8; 64]].concat());
    seg(&mut j, 0xc2, &[8, 0, 8, 0, 8, 1, 1, 0x11, 0]);
    // DC: simbolo 0 -> '0', simbolo 6 -> '10'. AC: solo fin de bloque -> '0'.
    seg(&mut j, 0xc4, &[[0x00, 1, 1].as_slice(), &[0; 14], &[0, 6]].concat());
    seg(&mut j, 0xc4, &[[0x10, 1].as_slice(), &[0; 15], &[0]].concat());
    for &(k, ah, al) in &scans[..n] {
        seg(&mut j, 0xda, &[1, 1, 0, k, k, (ah << 4) | al]);
        // DC: '10' + 50 en 6 bits (110010); AC: '0' (fin de bloque) y relleno con unos.
        j.push(if k == 0 { 0b1011_0010 } else { 0b0111_1111 });
    }
    j.extend_from_slice(&[0xff, 0xd9]);
    j
}

/// Escritor de bits de un scan JPEG (con el relleno tras 0xff).
struct BitWriter {
    out: Vec<u8>,
    acc: u32,
    n: u32,
}

impl BitWriter {
    fn put(&mut self, v: u32, bits: u32) {
        for i in (0..bits).rev() {
            self.acc = (self.acc << 1) | ((v >> i) & 1);
            self.n += 1;
            if self.n == 8 {
                self.out.push(self.acc as u8);
                if self.acc == 0xff {
                    self.out.push(0);
                }
                (self.acc, self.n) = (0, 0);
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        while self.n != 0 {
            self.put(1, 1);
        }
        self.out
    }
}

/// JPEG baseline de `w` x `h` con `comps` componentes de muestreo `hv` cuyos bloques solo tienen
/// continua: cada uno, de una serie fija, sube o baja la anterior. Con `split`, un scan por
/// componente; si no, todos en uno.
fn dc_jpeg(w: u16, h: u16, comps: u8, hv: u8, split: bool, progressive: bool) -> Vec<u8> {
    let mut j = vec![0xff, 0xd8, 0xff, 0xdb, 0, 67, 0];
    j.extend([4u8; 64]);
    j.extend([0xff, if progressive { 0xc2 } else { 0xc0 }, 0, 8 + 3 * comps, 8]);
    j.extend(h.to_be_bytes());
    j.extend(w.to_be_bytes());
    j.push(comps);
    for c in 1..=comps {
        j.extend([c, hv, 0]);
    }
    // Continua: '00' es categoria 0 y '01' categoria 4. Alterna: '0' es fin de bloque.
    j.extend([0xff, 0xc4, 0, 21, 0x00, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4]);
    j.extend([0xff, 0xc4, 0, 20, 0x10, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    let (sh, sv) = ((hv >> 4) as usize, (hv & 15) as usize);
    // Bloques de cada componente en orden de trama (todos tienen el mismo muestreo).
    let (bw, bh) = ((w as usize).div_ceil(8 * sh) * sh, (h as usize).div_ceil(8 * sv) * sv);
    let diff = |c: usize, x: usize, y: usize| {
        let k = ((c * 7919 + x * 104729 + y * 1299709) as u32).wrapping_mul(2654435761);
        [0, 9, -9, 15, -15][(k >> 16) as usize % 5]
    };
    let block = |bw_: &mut BitWriter, d: i32, progressive: bool| {
        if d == 0 {
            bw_.put(0b00, 2);
        } else {
            bw_.put(0b01, 2);
            bw_.put(if d > 0 { d as u32 } else { (d + 15) as u32 }, 4);
        }
        if !progressive {
            bw_.put(0, 1);
        }
    };
    let sos = |j: &mut Vec<u8>, ids: &[u8], se: u8| {
        j.extend([0xff, 0xda, 0, 6 + 2 * ids.len() as u8, ids.len() as u8]);
        for &i in ids {
            j.extend([i, 0x00]);
        }
        j.extend([0, se, 0]);
    };
    let se = if progressive { 0 } else { 63 };
    if split || comps == 1 {
        for c in 0..comps as usize {
            sos(&mut j, &[c as u8 + 1], se);
            let mut b = BitWriter { out: Vec::new(), acc: 0, n: 0 };
            // Un scan de un componente recorre solo los bloques que cubren la imagen.
            let (cw, ch) = ((w as usize).div_ceil(8), (h as usize).div_ceil(8));
            for y in 0..ch {
                for x in 0..cw {
                    block(&mut b, diff(c, x, y), progressive);
                }
            }
            j.extend(b.finish());
        }
    } else {
        let ids: Vec<u8> = (1..=comps).collect();
        sos(&mut j, &ids, se);
        let mut b = BitWriter { out: Vec::new(), acc: 0, n: 0 };
        for my in 0..bh / sv {
            for mx in 0..bw / sh {
                for c in 0..comps as usize {
                    for y in 0..sv {
                        for x in 0..sh {
                            block(&mut b, diff(c, mx * sh + x, my * sv + y), progressive);
                        }
                    }
                }
            }
        }
        j.extend(b.finish());
    }
    if progressive {
        for c in 1..=comps {
            j.extend([0xff, 0xda, 0, 8, 1, c, 0x00, 1, 63, 0]);
            let mut b = BitWriter { out: Vec::new(), acc: 0, n: 0 };
            for _ in 0..bw * bh {
                b.put(0, 1);
            }
            j.extend(b.finish());
        }
    }
    j.extend([0xff, 0xd9]);
    j
}

#[test]
fn jpeg_scan_limit_like_chrome() {
    // Medido en Chrome 159: con 99 scans pinta la imagen; con 100 o mas no pinta nada.
    let img = decode(&progressive_jpeg(99), &lim()).unwrap();
    assert_eq!((img.width, img.height), (8, 8));
    assert!(img.complete);
    assert!(img.rgba.chunks(4).all(|p| p == [178, 178, 178, 255]));
    for n in [100, 101, 883] {
        assert!(decode(&progressive_jpeg(n), &lim()).is_err(), "{n} scans");
    }
}

/// PSNR en dB entre dos imagenes RGBA del mismo tamano (canales de color).
fn psnr(a: &[u8], b: &[u8]) -> f64 {
    let mut se = 0f64;
    let mut n = 0f64;
    for (p, q) in a.chunks(4).zip(b.chunks(4)) {
        for c in 0..3 {
            let d = p[c] as f64 - q[c] as f64;
            se += d * d;
            n += 1.0;
        }
    }
    if se == 0.0 { 99.0 } else { 10.0 * (255.0 * 255.0 * n / se).log10() }
}

/// Muestras de link-u mal codificadas: se decodifican, pero no se parecen a su PNG.
const BROKEN_SAMPLES: [(&str, &str); 2] = [
    ("star-8bpc.avifs", "el flujo dice rango completo y sus valores son de rango limitado (16 a 235)"),
    ("star-8bpc-with-alpha.avifs", "su `auxl` apunta al elemento 0, que no existe: el alfa no es de nadie"),
];

/// Imagenes AVIF externas (como las de muestra de link-u o libavif) en `RSM_AVIF_IMAGENES`, cada
/// una junto a su PNG de referencia: `nombre.avif` con `nombre.png`, `base.profile...avif` con
/// `base.png` y, con giro o espejo, `base.rotate90.avif` con `base.png`. Las de 8 bits en 4:2:0 o monocromas se decodifican y se parecen a la referencia
/// (son con perdidas: PSNR minimo; las monocromas, contra la luma); las demas, no soportadas.
#[test]
fn external_avif_images() {
    let Some(dir) = std::env::var_os("RSM_AVIF_IMAGENES") else {
        return;
    };
    let dir = PathBuf::from(dir);
    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().to_string()))
        .filter(|n| n.ends_with(".avif") || n.ends_with(".avifs"))
        .collect();
    names.sort();
    let (mut ok, mut unsupported, mut bad) = (0, 0, Vec::new());
    for name in names {
        let data = fs::read(dir.join(&name)).unwrap();
        let stem = &name[..name.rfind('.').unwrap()];
        let mut reference = dir.join(format!("{stem}.png"));
        // Con giro o espejo, el PNG del mismo nombre es lo que se codifico; lo que se ve es el
        // original.
        if stem.contains(".rotate") || stem.contains(".mirror") {
            reference = dir.join(format!("{}.png", &stem[..stem.find('.').unwrap()]));
        } else if !reference.exists() {
            if let Some(i) = stem.find(".profile") {
                let rest = &stem[i..];
                let odd: String = ["odd-width", "odd-height"].iter().filter(|o| rest.contains(*o)).map(|o| format!(".{o}")).collect();
                reference = dir.join(format!("{}{odd}.png", &stem[..i]));
            } else if let Some(i) = stem.find("-8bpc") {
                reference = dir.join(format!("{}.png", &stem[..i]));
            }
        }
        let img = match decode(&data, &lim()) {
            Ok(img) => img,
            Err(Error::Unsupported(m)) => {
                assert!(read_info(&data).is_err(), "{name}: read_info da tamano a algo que no se decodifica");
                eprintln!("{name}: no soportado ({m})");
                unsupported += 1;
                continue;
            }
            Err(e) => {
                bad.push(format!("{name}: {e}"));
                continue;
            }
        };
        let info = read_info(&data).unwrap();
        assert_eq!((info.width, info.height), (img.width, img.height), "{name}");
        let Ok(png) = fs::read(&reference) else {
            eprintln!("{name}: {}x{} sin referencia", img.width, img.height);
            ok += 1;
            continue;
        };
        let mut want = decode(&png, &lim()).unwrap();
        // Como Chrome, un `clap` que no empieza en (0, 0) se ignora: se ve el original entero.
        if stem.contains(".crop") && (want.width, want.height) != (img.width, img.height) {
            if let Ok(png) = fs::read(dir.join(format!("{}.png", &stem[..stem.find('.').unwrap()]))) {
                want = decode(&png, &lim()).unwrap();
            }
        }
        if (want.width, want.height) != (img.width, img.height) {
            bad.push(format!("{name}: {}x{}, la referencia {}x{}", img.width, img.height, want.width, want.height));
            continue;
        }
        let mut want_rgba = want.rgba.clone();
        if name.contains("monochrome") {
            for p in want_rgba.chunks_mut(4) {
                let y = (0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64).round() as u8;
                p[..3].fill(y);
            }
        }
        let db = psnr(&img.rgba, &want_rgba);
        if let Some((_, why)) = BROKEN_SAMPLES.iter().find(|(n, _)| *n == name) {
            eprintln!("{name}: PSNR {db:.1} dB, sin comparar: {why}");
            ok += 1;
            continue;
        }
        eprintln!("{name}: {}x{}, PSNR {db:.1} dB", img.width, img.height);
        if db < 25.0 {
            bad.push(format!("{name}: PSNR {db:.1} dB"));
        } else {
            ok += 1;
        }
    }
    eprintln!("AVIF externas: {ok} bien, {unsupported} no soportadas, {} mal", bad.len());
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn jpeg_single_scan_and_multi_scan_decode_alike() {
    // Un scan con todo (se decodifica por filas de MCU) y un scan por componente (guarda los
    // coeficientes de toda la imagen) dan lo mismo, completo, a todas las escalas.
    for (w, h) in [(37u16, 29u16), (9, 17), (130, 3)] {
        let one = dc_jpeg(w, h, 3, 0x11, false, false);
        let split = dc_jpeg(w, h, 3, 0x11, true, false);
        let prog = dc_jpeg(w, h, 3, 0x11, false, true);
        for d in [1u8, 2, 4, 8] {
            let a = decode_scaled(&one, &lim(), d).unwrap();
            let b = decode_scaled(&split, &lim(), d).unwrap();
            let p = decode_scaled(&prog, &lim(), d).unwrap();
            assert!(a.complete && b.complete && p.complete, "{w}x{h} 1/{d}");
            assert_eq!((a.width, a.height), (b.width, b.height));
            assert_eq!(a.rgba, b.rgba, "{w}x{h} 1/{d}");
            assert_eq!(a.rgba, p.rgba, "{w}x{h} 1/{d}");
            // No es un gris uniforme.
            assert!(a.rgba.chunks(4).any(|px| px != &a.rgba[..4]), "{w}x{h} 1/{d}");
        }
        // Un solo componente da igual con factores 2x2 (filas de MCU de dos filas de bloques).
        let g11 = decode(&dc_jpeg(w, h, 1, 0x11, false, false), &lim()).unwrap();
        let g22 = decode(&dc_jpeg(w, h, 1, 0x22, false, false), &lim()).unwrap();
        assert_eq!(g11.rgba, g22.rgba, "{w}x{h} gris");
        // Cortado: lo que falta sale gris, igual por los dos caminos.
        for cut in [one.len() / 2, split.len() * 3 / 4] {
            let a = decode(&one[..cut.min(one.len() - 3)], &lim());
            let b = decode(&split[..cut.min(split.len() - 3)], &lim());
            if let (Ok(a), Ok(b)) = (a, b) {
                assert!(!a.complete && !b.complete);
            }
        }
    }
}

#[test]
fn jpeg_baseline_keeps_only_one_row_of_coefficients() {
    // 33 x 1025 con factores 4x4: los coeficientes de toda la imagen serian 64 x 1056 x 3 muestras,
    // mas que el RGBA. El baseline de un scan guarda los de una fila de MCU (4 x 8 bloques por
    // componente) y sus anillos de muestras (3 filas de MCU): 3 x (2048 + 6144). El progresivo
    // los guarda todos. Lo reservado cuenta contra `max_bytes`.
    let (w, h) = (33u16, 1025u16);
    let rgba = Limits { max_pixels: 1 << 22, max_bytes: w as u64 * h as u64 * 4, max_dimension: 2000 };
    let base = decode(&dc_jpeg(w, h, 3, 0x44, false, false), &rgba).unwrap();
    assert!(base.complete);
    assert_eq!(base.rgba.len(), w as usize * h as usize * 4);
    let prog = dc_jpeg(w, h, 3, 0x44, false, true);
    assert_eq!(decode(&prog, &rgba).unwrap_err(), Error::TooLarge);
    // Con sitio para sus coeficientes (2 bytes por muestra, hasta el doble del limite) y sus
    // anillos, si.
    let coefs = Limits { max_bytes: 64 * 1056 * 3 + 3 * 8 * 8 * 3 * 4 * 8, ..rgba };
    let p = decode(&prog, &coefs).unwrap();
    assert_eq!(p.rgba, decode(&dc_jpeg(w, h, 3, 0x44, false, false), &coefs).unwrap().rgba);
    // Lo que reserva el baseline: justo lo que cabe.
    let row = 3 * (4 * 8 * 64 + 8 * 8 * 3 * 4 * 8);
    let tight = Limits { max_pixels: 1 << 22, max_bytes: row, max_dimension: 2000 };
    let small = dc_jpeg(33, 17, 3, 0x44, false, false);
    assert!(decode(&small, &Limits { max_bytes: row - 1, ..tight }).is_err());
    assert!(decode(&small, &tight).unwrap().complete);
}

#[test]
fn jpeg_full_path_charges_its_rings_too() {
    // Progresivo 4096 x 1 de cuatro componentes 4x4: 512 x 4 bloques por componente (512 KB de
    // muestras) y unos anillos de 512 x 8 x 96 bytes por componente que la salida reserva igual.
    let prog = dc_jpeg(4096, 1, 4, 0x44, false, true);
    let samples = 4 * 512 * 4 * 64;
    let rings = 4 * 512 * 8 * 3 * 4 * 8;
    let l = Limits { max_pixels: 1 << 20, max_bytes: samples, max_dimension: 10000 };
    assert_eq!(decode(&prog, &l).unwrap_err(), Error::TooLarge);
    assert!(decode(&prog, &Limits { max_bytes: samples + rings, ..l }).unwrap().complete);
}

#[test]
fn jpeg_info_resyncs_and_needs_only_the_header() {
    // Un byte suelto antes del EXIF: `read_info` resincroniza como al decodificar y ve la
    // orientacion.
    let one = dc_jpeg(58, 37, 3, 0x11, false, false);
    let stray = insert_before(&one, 0xda, 0, &[[0xf3].as_slice(), &exif(6)].concat());
    let i = decode(&stray, &lim()).unwrap();
    assert_eq!((i.width, i.height), (37, 58));
    let info = read_info(&stray).unwrap();
    assert_eq!((info.width, info.height, info.orientation), (37, 58, 6));
    // Con solo la cabecera (lo que llega primero por la red), ya da el tamano: antes del SOS, y
    // aunque tras el SOF haya un segmento roto.
    let sos = one.windows(2).position(|w| w == [0xff, 0xda]).unwrap();
    let sof = one.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
    for cut in [sof + 19, sos - 1, sos + 3] {
        let i = read_info(&one[..cut]).unwrap();
        assert_eq!((i.width, i.height), (58, 37), "{cut}");
    }
    let broken = insert_before(&one, 0xda, 0, &[0xff, 0xe1, 0, 1]);
    assert_eq!((read_info(&broken).unwrap().width, read_info(&broken).unwrap().height), (58, 37));
    assert!(read_info(&one[..sof + 5]).is_err());
}

#[test]
fn jpeg_row_path_charges_what_it_reserves() {
    // 8192 x 1: el RGBA ocupa 32 KB, pero una fila de MCU guarda 1024 bloques de coeficientes.
    let wide = dc_jpeg(8192, 1, 1, 0x11, false, false);
    let l = Limits { max_pixels: 1 << 20, max_bytes: 32768, max_dimension: 10000 };
    assert_eq!(decode(&wide, &l).unwrap_err(), Error::TooLarge);
    assert!(decode(&wide, &Limits { max_bytes: 1 << 20, ..l }).unwrap().complete);
}

/// APP1 con EXIF de orientacion `o`.
fn exif(o: u16) -> Vec<u8> {
    let mut t = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01".to_vec();
    t.extend(o.to_be_bytes());
    t.extend([0, 0, 0, 0, 0, 0]);
    let mut seg = vec![0xff, 0xe1];
    seg.extend(((t.len() + 2) as u16).to_be_bytes());
    seg.extend(t);
    seg
}

/// `j` con `seg` insertado antes del marcador `m` numero `nth` (0 el primero).
fn insert_before(j: &[u8], m: u8, nth: usize, seg: &[u8]) -> Vec<u8> {
    let at = j.windows(2).enumerate().filter(|(_, w)| w[0] == 0xff && w[1] == m).nth(nth).unwrap().0;
    [&j[..at], seg, &j[at..]].concat()
}

#[test]
fn jpeg_orientation_is_what_comes_before_the_first_scan() {
    let (w, h) = (24u16, 8u16);
    let one = dc_jpeg(w, h, 3, 0x11, false, false);
    let prog = dc_jpeg(w, h, 3, 0x11, false, true);
    // Antes del primer scan: girada por los dos caminos, y `read_info` lo dice.
    for j in [&one, &prog] {
        let before = insert_before(j, 0xda, 0, &exif(6));
        let i = decode(&before, &lim()).unwrap();
        assert_eq!((i.width, i.height), (h as u32, w as u32));
        let info = read_info(&before).unwrap();
        assert_eq!((info.width, info.height, info.orientation), (h as u32, w as u32, 6));
    }
    // Despues del primer scan (antes del fin en el baseline, del segundo scan en el progresivo):
    // no cuenta en ninguno, y `read_info` tampoco la ve.
    let late = [insert_before(&one, 0xd9, 0, &exif(6)), insert_before(&prog, 0xda, 1, &exif(6))];
    for (j, plain) in late.iter().zip([&one, &prog]) {
        let i = decode(j, &lim()).unwrap();
        assert_eq!((i.width, i.height), (w as u32, h as u32));
        assert_eq!(i.rgba, decode(plain, &lim()).unwrap().rgba);
        assert_eq!(read_info(j).unwrap().orientation, 1);
    }
    // Lo mismo con el APP14 de Adobe que pide RGB sin transformar.
    let adobe = [0xff, 0xee, 0, 14, b'A', b'd', b'o', b'b', b'e', 0, 100, 0, 0, 0, 0, 0];
    let rgb_before = decode(&insert_before(&one, 0xda, 0, &adobe), &lim()).unwrap();
    assert_ne!(rgb_before.rgba, decode(&one, &lim()).unwrap().rgba);
    assert_eq!(rgb_before.rgba, decode(&insert_before(&prog, 0xda, 0, &adobe), &lim()).unwrap().rgba);
    for (j, plain) in [(insert_before(&one, 0xd9, 0, &adobe), &one), (insert_before(&prog, 0xda, 1, &adobe), &prog)] {
        assert_eq!(decode(&j, &lim()).unwrap().rgba, decode(plain, &lim()).unwrap().rgba);
    }
}

#[test]
fn jpeg_row_path_ignores_later_scans() {
    // Un baseline cuyo primer scan lo lleva todo ya esta completo: un segundo scan del primer
    // componente (todo con diferencia 15) no cambia nada ni lo deja incompleto.
    let (w, h) = (24u16, 16u16);
    let one = dc_jpeg(w, h, 3, 0x11, false, false);
    let mut extra = vec![0xff, 0xda, 0, 8, 1, 1, 0x00, 0, 63, 0];
    let mut b = BitWriter { out: Vec::new(), acc: 0, n: 0 };
    for _ in 0..(w as usize / 8) * (h as usize / 8) {
        b.put(0b01, 2);
        b.put(15, 4);
        b.put(0, 1);
    }
    extra.extend(b.finish());
    let twice = insert_before(&one, 0xd9, 0, &extra);
    let a = decode(&one, &lim()).unwrap();
    let t = decode(&twice, &lim()).unwrap();
    assert!(a.complete && t.complete);
    assert_eq!(a.rgba, t.rgba);
    // Por scans separados, el segundo del componente 1 si cuenta (se guardan todos los coeficientes).
    let split = dc_jpeg(w, h, 3, 0x11, true, false);
    let s2 = decode(&insert_before(&split, 0xd9, 0, &extra), &lim()).unwrap();
    assert_ne!(s2.rgba, decode(&split, &lim()).unwrap().rgba);
    // Ni siquiera se lee: uno roto (codigos que no existen) tampoco lo deja incompleto.
    let broken = [&[0xff, 0xda, 0, 8, 1, 1, 0x00, 0, 63, 0][..], &[0xff, 0xfe, 0xff, 0x00, 0xff, 0x00]].concat();
    let t = decode(&insert_before(&one, 0xd9, 0, &broken), &lim()).unwrap();
    assert!(t.complete);
    assert_eq!(a.rgba, t.rgba);
    // Sin el fin ni parte del scan, o con el scan cortado antes del fin: incompleto.
    assert!(!decode(&one[..one.len() - 6], &lim()).unwrap().complete);
    let short = [&one[..one.len() - 8], &[0xff, 0xd9]].concat();
    assert!(!decode(&short, &lim()).unwrap().complete);
}

/// Los hilos de la decodificacion: lo que se pide, y por defecto los nucleos con tope.
#[test]
fn decode_threads_setting() {
    set_decode_threads(3);
    assert_eq!(decode_threads(), 3);
    set_decode_threads(0);
    let n = decode_threads();
    assert!((1..=DEFAULT_MAX_DECODE_THREADS).contains(&n), "{n}");
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    assert_eq!(n, cores.min(DEFAULT_MAX_DECODE_THREADS));
}
