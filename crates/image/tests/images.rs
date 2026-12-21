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
