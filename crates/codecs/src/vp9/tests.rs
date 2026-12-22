//! Pruebas de VP9: entradas hostiles siempre; conformidad con los vectores oficiales (MD5 de cada
//! fotograma, calculado con CNG) si se indica su carpeta en `RSM_VP9_VECTORES`.

use super::*;

fn md5_frame(f: &Frame) -> String {
    let mut h = rsm_sys::crypto::Hasher::new(rsm_sys::crypto::HashAlg::Md5).expect("md5");
    for p in 0..3 {
        for row in f.rows(p) {
            h.update(row);
        }
    }
    h.finish().expect("md5").iter().map(|b| format!("{b:02x}")).collect()
}

/// Fotogramas de video de un WebM, en orden.
pub(super) fn webm_frames(data: &[u8]) -> Vec<Vec<u8>> {
    let data = data.to_vec();
    let Ok(mut d) = rsm_media::webm::Demuxer::open(&data) else { return Vec::new() };
    let Some(track) = d.tracks.iter().find(|t| t.kind == rsm_media::webm::TrackKind::Video).map(|t| t.number) else { return Vec::new() };
    let mut out = Vec::new();
    while let Ok(Some(f)) = d.next(&data) {
        if f.track == track {
            out.push(f.data);
        }
    }
    out
}

/// Fotogramas de un archivo IVF (cabecera de 32 bytes y, por fotograma, tamano de 4 bytes y marca
/// de tiempo de 8), formato en el que se publican algunos vectores.
pub(super) fn ivf_frames(data: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    if data.get(..4) != Some(b"DKIF") {
        return out;
    }
    let mut pos = data.get(6..8).map_or(32, |b| usize::from(u16::from_le_bytes([b[0], b[1]])));
    while let Some(h) = data.get(pos..pos + 12) {
        let len = u32::from_le_bytes([h[0], h[1], h[2], h[3]]) as usize;
        let Some(f) = data.get(pos + 12..pos + 12 + len) else { break };
        out.push(f.to_vec());
        pos += 12 + len;
    }
    out
}

fn container_frames(data: &[u8]) -> Vec<Vec<u8>> {
    if data.starts_with(b"DKIF") { ivf_frames(data) } else { webm_frames(data) }
}

/// Devuelve (fotogramas correctos, fotogramas esperados, primer error).
pub(super) fn check_vector(webm: &[u8], md5: &str) -> (usize, usize, Option<String>) {
    let expected: Vec<&str> = md5.lines().filter_map(|l| l.split_whitespace().next()).collect();
    let mut dec = Decoder::new();
    let mut ok = 0;
    let mut n = 0;
    for (k, pkt) in container_frames(webm).iter().enumerate() {
        match dec.decode(pkt) {
            Ok(frame) => {
                if let Some(f) = frame {
                    let got = md5_frame(&f);
                    if expected.get(n) == Some(&got.as_str()) {
                        ok += 1;
                    } else if ok == n {
                        return (ok, expected.len(), Some(format!("fotograma {n} (paquete {k}) distinto")));
                    }
                    n += 1;
                }
            }
            Err(e) => return (ok, expected.len(), Some(format!("paquete {k}: {e:?}"))),
        }
    }
    (ok, expected.len(), None)
}

#[test]
fn official_vectors() {
    let Ok(dir) = std::env::var("RSM_VP9_VECTORES") else { return };
    let filter = std::env::var("RSM_VP9_FILTRO").unwrap_or_default();
    let mut names: Vec<_> =
        std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "webm" || x == "ivf")).collect();
    names.sort();
    let (mut pass, mut total, mut unsupported) = (0, 0, 0);
    let mut failures = Vec::new();
    for path in names {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if !name.contains(&filter) {
            continue;
        }
        let mut md5_path = path.clone().into_os_string();
        md5_path.push(".md5");
        let Ok(md5) = std::fs::read_to_string(md5_path) else { continue };
        let data = std::fs::read(&path).unwrap();
        total += 1;
        let (ok, exp, err) = check_vector(&data, &md5);
        if ok == exp && err.is_none() {
            pass += 1;
        } else if err.as_deref().is_some_and(|e| e.contains("Unsupported")) {
            unsupported += 1;
            println!("FUERA {name}: {}", err.unwrap_or_default());
        } else {
            failures.push(format!("{name}: {ok}/{exp} {}", err.unwrap_or_default()));
        }
    }
    for f in &failures {
        println!("FALLA {f}");
    }
    println!("VP9: {pass} de {total} vectores identicos; {unsupported} fuera del perfil 0; {} fallan", failures.len());
    if filter.is_empty() {
        // Cifra para `pruebas/minimos.txt` (la recoge `cargo x suites`).
        println!("SUITE codec-vp9 vectores {pass}");
    }
    assert!(failures.is_empty());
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
fn hostile_packets() {
    let mut rng = Rng(0x9E37_79B9);
    let mut dec = Decoder::new();
    for i in 0..3000 {
        let len = (rng.next() % 400) as usize;
        let mut p: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        if p.len() > 10 && i % 2 == 0 {
            // Cabecera de fotograma clave valida y tamano pequeno, resto aleatorio.
            p[0] = 0x82;
            p[1] = 0x49;
            p[2] = 0x83;
            p[3] = 0x42;
        }
        let _ = dec.decode(&p);
    }
    let Ok(dir) = std::env::var("RSM_VP9_VECTORES") else { return };
    for name in ["vp90-2-00-quantizer-08.webm", "vp90-2-03-size-226x226.webm", "vp90-2-08-tile-4x4.webm"] {
        let Ok(data) = std::fs::read(std::path::Path::new(&dir).join(name)) else { continue };
        let frames = webm_frames(&data);
        for round in 0..20 {
            let mut dec = Decoder::new();
            for (k, f) in frames.iter().enumerate() {
                let mut q = f.clone();
                if k % 3 == round % 3 && !q.is_empty() {
                    for _ in 0..1 + rng.next() % 4 {
                        let at = (rng.next() as usize) % q.len();
                        q[at] ^= 1 << (rng.next() % 8);
                    }
                }
                let _ = dec.decode(&q);
            }
        }
    }
}

/// Cabecera de un fotograma clave de perfil 0 de `w` x `h` (lo demas, ceros).
fn key_header(w: u32, h: u32) -> Vec<u8> {
    let mut bits: Vec<bool> = Vec::new();
    let mut put = |v: u32, n: u32| (0..n).rev().for_each(|i| bits.push((v >> i) & 1 == 1));
    put(2, 2); // frame_marker
    put(0, 2); // perfil 0
    put(0, 1); // show_existing_frame
    put(0, 1); // clave
    put(1, 1); // show_frame
    put(0, 1); // error_resilient
    put(0x49_83_42, 24);
    put(2, 3); // BT.709
    put(0, 1); // rango
    put(w - 1, 16);
    put(h - 1, 16);
    put(0, 1);
    let mut out = vec![0u8; bits.len().div_ceil(8) + 64];
    for (i, b) in bits.iter().enumerate() {
        if *b {
            out[i / 8] |= 0x80 >> (i % 8);
        }
    }
    out
}

/// Con un maximo pedido, un fotograma mayor (en cualquier orientacion) falla en la cabecera,
/// antes de reservar sus planos, y tambien si va oculto en una supertrama.
#[test]
fn max_size_is_checked_in_the_header() {
    let mut dec = Decoder::new();
    dec.set_max_size(1920, 1088);
    for (w, h) in [(1921, 1080), (1080, 1921), (1920, 1089), (3840, 2160)] {
        assert_eq!(dec.decode(&key_header(w, h)).err(), Some(Error::Unsupported("fotograma mayor que el maximo pedido")), "{w}x{h}");
        assert!(dec.pool.is_empty() && dec.refs.iter().all(Option::is_none), "nada reservado");
    }
    // Dentro del maximo el tamano no es el problema (el resto de la cabecera, inventado, si).
    assert_ne!(dec.decode(&key_header(1088, 1920)).err(), Some(Error::Unsupported("fotograma mayor que el maximo pedido")));
}

struct Mem(Vec<u8>);

impl rsm_sys::media::ByteSource for Mem {
    fn len(&self) -> Option<u64> {
        Some(self.0.len() as u64)
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let at = (pos as usize).min(self.0.len());
        let n = buf.len().min(self.0.len() - at);
        buf[..n].copy_from_slice(&self.0[at..at + n]);
        Ok(n)
    }
}

/// Diagnostico: compara la luma con la de Media Foundation y dice el primer bloque distinto.
#[test]
#[ignore]
fn compare_with_system_decoder() {
    use rsm_sys::media::{Container, Demuxed, Demuxer, StreamKind};
    let Ok(path) = std::env::var("RSM_VP9_ARCHIVO") else { return };
    let data = std::fs::read(&path).unwrap();
    let demux = Demuxer::open(std::sync::Arc::new(Mem(data.clone())), Container::WebM, std::time::Duration::from_secs(10)).unwrap();
    let v = demux.streams().iter().find(|s| s.kind == StreamKind::Video).unwrap().index;
    demux.select(v, true).unwrap();
    let mut mf = demux.video_decoder(v).unwrap();
    let mut theirs: Vec<Vec<u8>> = Vec::new();
    let grab = |f: rsm_sys::media::VideoFrame, out: &mut Vec<Vec<u8>>| {
        let fmt = f.format;
        let y = f.with_data(|d| {
            let mut y = Vec::new();
            for r in 0..fmt.height as usize {
                let o = (fmt.crop_y as usize + r) * fmt.stride as usize + fmt.crop_x as usize;
                y.extend_from_slice(&d[o..o + fmt.width as usize]);
            }
            y
        });
        out.push(y.unwrap());
    };
    loop {
        match demux.read().unwrap() {
            Demuxed::Packet(p) if p.stream == v => loop {
                let pushed = mf.push(&p).unwrap();
                while let Some(f) = mf.pull().unwrap() {
                    grab(f, &mut theirs);
                }
                if pushed {
                    break;
                }
            },
            Demuxed::StreamEnd(_) => break,
            _ => {}
        }
    }
    mf.drain();
    while let Some(f) = mf.pull().unwrap() {
        grab(f, &mut theirs);
    }
    let mut dec = Decoder::new();
    let mut n = 0;
    for pkt in webm_frames(&data) {
        if let Some(f) = dec.decode(&pkt).unwrap() {
            let mine: Vec<u8> = f.rows(0).flatten().copied().collect();
            if let Some(t) = theirs.get(n)
                && *t != mine
            {
                let w = f.width;
                let k = mine.iter().zip(t).position(|(a, b)| a != b).unwrap_or(0);
                let diffs = mine.iter().zip(t).filter(|(a, b)| a != b).count();
                println!("fotograma {n}: primera diferencia en x={} y={} (bloque 8x8 {},{}), {diffs} muestras distintas", k % w, k / w, k % w / 8, k / w / 8);
                let (x0, y0) = (k % w / 8 * 8, k / w / 8 * 8);
                for yy in y0..(y0 + 8).min(f.height) {
                    let a: Vec<u8> = (x0..(x0 + 8).min(w)).map(|xx| mine[yy * w + xx]).collect();
                    let b: Vec<u8> = (x0..(x0 + 8).min(w)).map(|xx| t[yy * w + xx]).collect();
                    println!("  {a:?} | {b:?}");
                }
                return;
            }
            n += 1;
        }
    }
    println!("{n} fotogramas iguales en luma");
}

#[test]
#[ignore]
fn bench_inter_kernel() {
    use super::frame::Frame;
    use super::recon::{Scratch, predict_inter_block};
    let mut f = Frame::new(1920, 1088, 1, 1);
    let mut rng = Rng(12345);
    for v in f.planes[0].data.iter_mut() {
        *v = rng.next() as u8;
    }
    let mut dst = vec![0u8; 1920 * 1088];
    let mut sc = Scratch::new();
    for &w in &[4usize, 8, 16, 32, 64] {
        let mut best = f64::MAX;
        for _ in 0..5 {
            let t = std::time::Instant::now();
            let mut px = 0usize;
            let mut by = 64;
            while by + w + 64 < 1088 {
                let mut bx = 64;
                while bx + w + 64 < 1920 {
                    let x = (bx as i32) * 16 + (rng.next() % 15) as i32 + 1;
                    let y = (by as i32) * 16 + (rng.next() % 15) as i32 + 1;
                    predict_inter_block(&f.planes[0], 1919, 1087, x, y, 16, 16, w, w, 0, &mut dst[by * 1920 + bx..], 1920, &mut sc);
                    px += w * w;
                    bx += w;
                }
                by += w;
            }
            best = best.min(t.elapsed().as_secs_f64() * 1e9 / px as f64);
        }
        println!("bloques de {w}: {best:.2} ns por muestra (2D)");
    }
}

/// Las transformadas AVX2 dan lo mismo que las escalares con valores de 16 bits (el limite de
/// 8.7.2 para entradas conformes).
#[test]
fn simd_transforms_match_scalar() {
    use super::txfm;
    use crate::dsp::txfm_x8;
    let Some(a) = rsm_arch::simd::Avx2::detect() else { return };
    let mut rng = Rng(0xDEAD_BEEF);
    let mut val = || ((rng.next() % 4096) as i32 - 2048) * if rng.next().is_multiple_of(8) { 8 } else { 1 };
    macro_rules! check {
        ($n:literal, $scalar:path, $simd:path) => {
            for _ in 0..200 {
                let mut m = [[0i32; 8]; $n];
                for row in m.iter_mut() {
                    for v in row.iter_mut() {
                        *v = val();
                    }
                }
                let mut expect = m;
                for l in 0..8 {
                    let mut col: [i32; $n] = std::array::from_fn(|k| m[k][l]);
                    $scalar(&mut col);
                    for k in 0..$n {
                        expect[k][l] = col[k];
                    }
                }
                $simd(a, &mut m);
                assert_eq!(m, expect, stringify!($simd));
            }
        };
    }
    check!(8, txfm::idct8, txfm_x8::idct8_x8);
    check!(16, txfm::idct16, txfm_x8::idct16_x8);
    check!(32, txfm::idct32, txfm_x8::idct32_x8);
    check!(8, txfm::iadst8, txfm_x8::iadst8_x8);
    check!(16, txfm::iadst16, txfm_x8::iadst16_x8);
}
