//! VP9 por hardware (DXVA) contra los vectores oficiales: el analizador propio
//! (`rsm-media::vp9`) decide; el decodificador de Direct3D 11 decodifica; y se compara el MD5 de
//! cada fotograma mostrado, leido de la superficie, con el de libvpx. Da una linea `SUITE` con
//! los vectores que salen bit a bit.
//!
//! Se omite (y lo dice) sin `RSM_VP9_VECTORES`, sin GPU de hardware o sin VP9 por DXVA.

#![forbid(unsafe_code)]

use rsm_media::vp9;
use rsm_sys::gpu::{Device, Driver, HwCodec, HwDecoder, hw_buffer};

/// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
/// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
fn omitida(motivo: impl std::fmt::Display) {
    let prueba = std::thread::current().name().unwrap_or("?").to_string();
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
}

fn md5(bytes: &[&[u8]]) -> String {
    let mut h = rsm_sys::crypto::Hasher::new(rsm_sys::crypto::HashAlg::Md5).expect("md5");
    for b in bytes {
        h.update(b);
    }
    h.finish().expect("md5").iter().map(|b| format!("{b:02x}")).collect()
}

/// MD5 en I420 (como `--md5 --i420` de libvpx) de una superficie NV12 de `sw` de ancho, con el
/// fotograma de `w` x `h` arriba a la izquierda.
fn md5_nv12(nv12: &[u8], sw: usize, sh: usize, w: usize, h: usize) -> String {
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let mut y = Vec::with_capacity(w * h);
    for r in 0..h {
        y.extend_from_slice(&nv12[r * sw..r * sw + w]);
    }
    let (mut u, mut v) = (Vec::with_capacity(cw * ch), Vec::with_capacity(cw * ch));
    for r in 0..ch {
        let row = &nv12[(sh + r) * sw..(sh + r) * sw + cw * 2];
        for c in 0..cw {
            u.push(row[2 * c]);
            v.push(row[2 * c + 1]);
        }
    }
    md5(&[&y, &u, &v])
}

fn webm_frames(data: &[u8]) -> Vec<Vec<u8>> {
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

/// (fotogramas iguales, esperados, primer fallo).
fn check(dev: &Device, webm: &[u8], expected: &[(String, usize, usize)]) -> (usize, usize, Option<String>) {
    let mut parser = vp9::Decoder::new();
    let mut hw: Option<(HwDecoder, u32, u32)> = None;
    let mut got = Vec::new();
    let mut first_error = None;
    for (k, pkt) in webm_frames(webm).iter().enumerate() {
        let events = match parser.feed(pkt, k as i64, 1) {
            Ok(e) => e,
            Err(e) => {
                first_error.get_or_insert(format!("paquete {k}: {e:?}"));
                continue;
            }
        };
        for e in events {
            match e {
                vp9::Event::Configure { width, height, ten_bit, surfaces } => {
                    let codec = if ten_bit { HwCodec::Vp9Profile2 } else { HwCodec::Vp9Profile0 };
                    match HwDecoder::new(dev, codec, width, height, u32::from(surfaces)) {
                        Ok(d) => hw = Some((d, width, height)),
                        Err(e) => return (0, expected.len(), Some(format!("decodificador: {e}"))),
                    }
                }
                vp9::Event::Decode(job) => {
                    let Some((d, ..)) = &hw else { continue };
                    let bufs: Vec<(u32, &[u8])> =
                        vec![(hw_buffer::PICTURE_PARAMETERS, &job.pic_params), (hw_buffer::BITSTREAM, &job.bitstream), (hw_buffer::SLICE_CONTROL, &job.slices)];
                    if let Err(e) = d.decode(u32::from(job.slot), &bufs) {
                        first_error.get_or_insert(format!("paquete {k}: decodificar: {e}"));
                    }
                }
                vp9::Event::Output { slot, crop, .. } => {
                    let Some((d, ..)) = &hw else { continue };
                    match d.read_surface(dev, u32::from(slot)) {
                        Ok((px, sw, sh)) => got.push((md5_nv12(&px, sw as usize, sh as usize, crop.2 as usize, crop.3 as usize), crop.2, crop.3)),
                        Err(e) => {
                            first_error.get_or_insert(format!("paquete {k}: leer: {e}"));
                        }
                    }
                }
            }
        }
    }
    let mut ok = 0;
    for (i, (want, w, h)) in expected.iter().enumerate() {
        match got.get(i) {
            // El nombre lleva el tamano de presentacion, que a veces no es el codificado: manda el MD5.
            Some((m, ..)) if m == want => ok += 1,
            Some((m, gw, gh)) => {
                first_error.get_or_insert(format!("fotograma {i}: {m} {gw}x{gh} en lugar de {want} {w}x{h}"));
            }
            None => {
                first_error.get_or_insert(format!("fotograma {i}: no salio ({} de {})", got.len(), expected.len()));
            }
        }
    }
    (ok, expected.len(), first_error)
}

/// Lineas del `.md5`: (md5, ancho, alto), del nombre `...-WxH-NNNN.i420`.
fn expected(md5: &str) -> Vec<(String, usize, usize)> {
    md5.lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let sum = it.next()?.to_string();
            let name = it.next()?;
            let size = name.rsplit('-').nth(1)?;
            let (w, h) = size.split_once('x')?;
            Some((sum, w.parse().ok()?, h.parse().ok()?))
        })
        .collect()
}

#[test]
fn vp9_dxva_official_vectors() {
    let Ok(dir) = std::env::var("RSM_VP9_VECTORES") else {
        omitida("sin RSM_VP9_VECTORES");
        return;
    };
    let dev = match Device::create(Driver::Hardware, true) {
        Ok(d) if !d.adapter().is_ok_and(|a| a.software) => d,
        _ => {
            omitida("sin GPU de hardware");
            return;
        }
    };
    if !dev.supports_hw_codec(HwCodec::Vp9Profile0) {
        omitida("la GPU no decodifica VP9");
        return;
    }
    let filter = std::env::var("RSM_VP9_FILTRO").unwrap_or_default();
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .expect("carpeta de vectores")
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| (n.ends_with(".webm") || n.ends_with(".ivf")) && n.contains(&filter))
        .collect();
    names.sort();
    let (mut good, mut total) = (0, 0);
    for name in &names {
        let Ok(md5) = std::fs::read_to_string(format!("{dir}/{name}.md5")) else { continue };
        if name.ends_with(".ivf") {
            continue;
        }
        let data = std::fs::read(format!("{dir}/{name}")).expect("vector");
        let want = expected(&md5);
        let (ok, n, err) = check(&dev, &data, &want);
        total += 1;
        if ok == n && err.is_none() {
            good += 1;
        } else {
            println!("FALLA {name}: {ok}/{n} {}", err.unwrap_or_default());
        }
        assert!(dev.removed_reason().is_none(), "{name}: dispositivo perdido");
    }
    println!("SUITE vp9-dxva {good}/{total}");
}
