//! HEVC por hardware de extremo a extremo, sin procesos: de un video guardado cuya imagen cambia
//! de gris en cada fotograma, el demultiplexador del sistema lo lee; el
//! analizador propio (`rsm-media::hevc`) decide; el decodificador de Direct3D 11 decodifica; y se
//! comprueba cada fotograma, en orden de presentacion, leyendo la textura. Tambien con muestras
//! mutadas: nada se rompe y el dispositivo sigue sano.
//!
//! Se omite (y lo dice) sin GPU o sin decodificador HEVC.
#![forbid(unsafe_code)]

use rsm_media::hevc;
use rsm_sys::gpu::{Compositor, Device, Driver, HwCodec, HwDecoder, Quad, Source, hw_buffer, yuv_matrix};
use rsm_sys::media::{ByteSource, Codec, Container, Demuxed, Demuxer, StreamKind, TICKS_PER_SECOND};
use std::sync::Arc;
use std::time::Duration;

/// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
/// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
fn omitida(motivo: impl std::fmt::Display) {
    let prueba = std::thread::current().name().unwrap_or("?").to_string();
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
}

/// MP4 HEVC de 320x180 y 40 fotogramas a 30 fps, el fotograma `f` del gris [`gray`]: hecho una vez
/// con el codificador HEVC de una GPU y sin fechas ni datos del equipo.
const CLIP: &[u8] = include_bytes!("data/hevc-gris-40.mp4");
const FRAMES: u32 = 40;

struct Mem(Vec<u8>);

impl ByteSource for Mem {
    fn len(&self) -> Option<u64> {
        Some(self.0.len() as u64)
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let pos = (pos as usize).min(self.0.len());
        let n = buf.len().min(self.0.len() - pos);
        buf[..n].copy_from_slice(&self.0[pos..pos + n]);
        Ok(n)
    }
}

/// Gris del fotograma `f`.
fn gray(f: u32) -> u8 {
    (40 + (f * 4) % 180) as u8
}

struct Out {
    time: i64,
    level: u8,
}

/// Decodifica todas las muestras (posiblemente mutadas) y devuelve cada fotograma entregado con
/// el gris de su centro.
fn decode(dev: &Device, config: &[u8], packets: &[(Vec<u8>, i64)], check: bool) -> Result<Vec<Out>, String> {
    let comp = Compositor::new(dev).map_err(|e| e.to_string())?;
    let mut parser = hevc::Decoder::new();
    let mut hw: Option<(HwDecoder, u32, u32)> = None;
    let mut out = Vec::new();
    let run = |events: Vec<hevc::Event>, hw: &mut Option<(HwDecoder, u32, u32)>, out: &mut Vec<Out>| -> Result<(), String> {
        for e in events {
            match e {
                hevc::Event::Configure { width, height, ten_bit, surfaces } => {
                    let codec = if ten_bit { HwCodec::HevcMain10 } else { HwCodec::HevcMain };
                    *hw = Some((HwDecoder::new(dev, codec, width, height, u32::from(surfaces)).map_err(|e| e.to_string())?, width, height));
                }
                hevc::Event::Decode(job) => {
                    let Some((d, ..)) = hw else { continue };
                    let mut bufs: Vec<(u32, &[u8])> = vec![(hw_buffer::PICTURE_PARAMETERS, &job.pic_params)];
                    if let Some(q) = &job.qmatrix {
                        bufs.push((hw_buffer::INVERSE_QUANTIZATION_MATRIX, q));
                    }
                    bufs.push((hw_buffer::BITSTREAM, &job.bitstream));
                    bufs.push((hw_buffer::SLICE_CONTROL, &job.slices));
                    if let Err(e) = d.decode(u32::from(job.slot), &bufs)
                        && check
                    {
                        return Err(format!("decodificar: {e}"));
                    }
                }
                hevc::Event::Output { slot, time, crop, .. } => {
                    let Some((d, w, h)) = hw else { continue };
                    let tex = dev.create_video_texture_as(*w & !1, *h & !1, d.ten_bit()).map_err(|e| e.to_string())?;
                    d.copy_to(dev, u32::from(slot), &tex).map_err(|e| e.to_string())?;
                    let target = dev.create_texture(crop.2, crop.3).map_err(|e| e.to_string())?;
                    let (cw, ch) = (tex.width() as f32, tex.height() as f32);
                    let uv = [crop.0 as f32 / cw, crop.1 as f32 / ch, (crop.0 + crop.2) as f32 / cw, (crop.1 + crop.3) as f32 / ch];
                    let q =
                        Quad { source: Source::Nv12(&tex, yuv_matrix(0, false)), uv, dst: [0.0, 0.0, crop.2 as f32, crop.3 as f32], clip: None, blend: false };
                    comp.draw(dev, &target, Some([0.0; 4]), &[q]).map_err(|e| e.to_string())?;
                    let px = dev.read_back(&target).map_err(|e| e.to_string())?;
                    let at = ((crop.3 / 2) * crop.2 + crop.2 / 2) as usize * 4;
                    out.push(Out { time, level: px[at + 1] });
                }
            }
        }
        Ok(())
    };
    let events = parser.feed(config, 0, 0).map_err(|e| format!("{e:?}"))?;
    run(events, &mut hw, &mut out)?;
    for (p, t) in packets {
        match parser.feed(p, *t, TICKS_PER_SECOND / 30) {
            Ok(events) => run(events, &mut hw, &mut out)?,
            Err(e) if check => return Err(format!("{e:?}")),
            Err(_) => {}
        }
    }
    let events = parser.drain();
    run(events, &mut hw, &mut out)?;
    Ok(out)
}

/// Muestras del video con su tiempo.
type Packets = Vec<(Vec<u8>, i64)>;

fn setup() -> Option<(Device, Vec<u8>, Packets)> {
    let dev = match Device::create(Driver::Hardware, true) {
        Ok(d) if !d.adapter().is_ok_and(|a| a.software) => d,
        _ => {
            omitida("sin GPU de hardware");
            return None;
        }
    };
    if !dev.supports_hw_codec(HwCodec::HevcMain) {
        omitida("la GPU no decodifica HEVC");
        return None;
    }
    let demux = Demuxer::open(Arc::new(Mem(CLIP.to_vec())), Container::Mp4, Duration::from_secs(10)).unwrap();
    let v = demux.streams().iter().find(|s| s.kind == StreamKind::Video).unwrap().index;
    let (codec, _, _, config) = demux.video_config(v).unwrap();
    assert_eq!(codec, Codec::Hevc);
    demux.select(v, true).unwrap();
    let mut packets = Vec::new();
    loop {
        match demux.read().unwrap() {
            Demuxed::Packet(p) => packets.push((p.to_vec().unwrap(), p.time)),
            Demuxed::StreamEnd(_) => break,
            _ => {}
        }
    }
    Some((dev, config, packets))
}

#[test]
fn hevc_decodes_every_frame_in_presentation_order() {
    let Some((dev, config, packets)) = setup() else { return };
    assert_eq!(packets.len(), FRAMES as usize);
    let out = decode(&dev, &config, &packets, true).unwrap();
    assert_eq!(out.len(), FRAMES as usize, "un fotograma por muestra");
    // En orden de presentacion: los tiempos de las muestras, ordenados.
    let mut times: Vec<i64> = packets.iter().map(|p| p.1).collect();
    times.sort_unstable();
    for (i, o) in out.iter().enumerate() {
        assert_eq!(o.time, times[i], "orden de presentacion");
        // Gris codificado con perdidas y convertido de rango limitado: (Y - 16) * 255 / 219.
        let want = ((f64::from(gray(i as u32)) - 16.0) * 255.0 / 219.0).round() as i32;
        assert!((i32::from(o.level) - want).abs() <= 6, "fotograma {i}: {} en lugar de {want}", o.level);
    }
    assert!(dev.removed_reason().is_none());
}

/// Muestras mutadas con semilla fija (cabeceras incluidas): el analizador las rechaza o las
/// decodifica, el controlador no se cae y despues se sigue decodificando bien.
#[test]
fn hevc_survives_mutated_samples() {
    let Some((dev, config, packets)) = setup() else { return };
    let mut s = 0x0BAD_5EEDu64;
    let mut next = || {
        s = s.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        s >> 33
    };
    for round in 0..12 {
        let mut mutated = packets.clone();
        for (p, _) in mutated.iter_mut() {
            if next() % 3 != 0 || p.is_empty() {
                continue;
            }
            for _ in 0..1 + next() % 4 {
                let at = (next() as usize) % p.len();
                p[at] ^= 1 << (next() % 8);
            }
        }
        let r = decode(&dev, &config, &mutated, false);
        assert!(r.is_ok(), "ronda {round}: {r:?}", r = r.err());
        assert!(dev.removed_reason().is_none(), "ronda {round}: dispositivo perdido");
    }
    let out = decode(&dev, &config, &packets, true).unwrap();
    assert_eq!(out.len(), FRAMES as usize);
}
