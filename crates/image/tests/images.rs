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
            let t0 = std::time::Instant::now();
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
            assert!(t0.elapsed().as_secs() < 3, "{}: decodificacion demasiado lenta", e.name);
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
    }
}
