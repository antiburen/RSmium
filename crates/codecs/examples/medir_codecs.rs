//! CPU de los decodificadores propios con la pista de un WebM. Cada repeticion demultiplexa y
//! decodifica la pista entera, como hace Chrome con `decodeAudioData`, y se mide reloj y CPU del
//! proceso. La comparacion con Chrome y Media Foundation esta en `docs/WEBM.md`.
//!
//! En video se decodifican todos los fotogramas de la pista sin mostrarlos.
//!
//! Uso: `cargo run --release -p rsm-codecs --example medir_codecs -- <archivo.webm> audio|video [veces] [fotogramas]`.
#![forbid(unsafe_code)]

use rsm_codecs::opus::{Head, MultiDecoder};
use rsm_codecs::vp9;
use rsm_media::webm::{Codec, Demuxer, TrackKind};
use rsm_sys::process::current_cpu_time;
use std::time::Instant;

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let file = args.first().ok_or("falta el archivo")?;
    let mode = args.get(1).map_or("audio", String::as_str);
    let times: u32 = args.get(2).and_then(|t| t.parse().ok()).unwrap_or(1).max(1);
    let data = std::fs::read(file).map_err(|e| e.to_string())?;
    let kind = if mode == "video" { TrackKind::Video } else { TrackKind::Audio };
    let probe = Demuxer::open(&data).map_err(|e| e.message())?;
    let track = probe.tracks.iter().find(|t| t.kind == kind).cloned().ok_or("no hay esa pista")?;
    if track.codec == Codec::Vp9 {
        let max: u64 = args.get(3).and_then(|t| t.parse().ok()).unwrap_or(u64::MAX);
        return video(&data, track.number, times, max);
    }
    if track.codec != Codec::Opus {
        return Err(format!("por ahora solo Opus y VP9 (la pista es {:?})", track.codec));
    }
    let head = Head::parse(&track.codec_private).ok_or("OpusHead no valida")?;
    let channels = head.channels;
    println!("Opus: {} canales, familia {}, {} flujos ({} acoplados)", channels, head.family, head.streams, head.coupled);
    let mut pcm = vec![0f32; rsm_codecs::opus::MAX_PACKET_SAMPLES * channels];
    let (mut samples, mut peak) = (0u64, 0f32);
    let cpu0 = current_cpu_time().map_err(|e| e.to_string())?;
    let t0 = Instant::now();
    for _ in 0..times {
        let mut demux = Demuxer::open(&data).map_err(|e| e.message())?;
        let mut dec = MultiDecoder::new(head.clone());
        while let Some(f) = demux.next(&data).map_err(|e| e.message())? {
            if f.track != track.number {
                continue;
            }
            let n = dec.decode(&f.data, &mut pcm).map_err(|e| format!("{e:?}"))?;
            samples += n as u64;
            peak = pcm[..n * channels].iter().fold(peak, |a, v| a.max(v.abs()));
        }
    }
    let wall = t0.elapsed().as_secs_f64();
    let cpu = (current_cpu_time().map_err(|e| e.to_string())? - cpu0).as_secs_f64();
    let seconds = samples as f64 / 48000.0;
    println!(
        "{samples} muestras ({seconds:.1} s) en {:.0} ms de reloj y {:.0} ms de CPU: {:.0}x tiempo real por CPU (pico {peak:.3})",
        wall * 1e3,
        cpu * 1e3,
        seconds / cpu.max(1e-9)
    );
    Ok(())
}

fn video(data: &[u8], track: u64, times: u32, max: u64) -> Result<(), String> {
    // El demultiplexor lee de un `Source` con tamano conocido.
    let data = &data.to_vec();
    let (mut frames, mut size) = (0u64, (0, 0));
    let cpu0 = current_cpu_time().map_err(|e| e.to_string())?;
    let t0 = Instant::now();
    for _ in 0..times {
        let mut demux = Demuxer::open(data).map_err(|e| e.message())?;
        let mut dec = vp9::Decoder::new();
        let mut n = 0;
        while let Some(f) = demux.next(data).map_err(|e| e.message())? {
            if n >= max {
                break;
            }
            if f.track != track {
                continue;
            }
            if let Some(fr) = dec.decode(&f.data).map_err(|e| format!("{e:?}"))? {
                frames += 1;
                n += 1;
                size = (fr.width, fr.height);
            }
        }
    }
    let wall = t0.elapsed().as_secs_f64();
    let cpu = (current_cpu_time().map_err(|e| e.to_string())? - cpu0).as_secs_f64();
    println!(
        "VP9 {}x{}: {frames} fotogramas en {:.0} ms de reloj y {:.0} ms de CPU: {:.2} ms de CPU por fotograma",
        size.0,
        size.1,
        wall * 1e3,
        cpu * 1e3,
        cpu * 1e3 / frames.max(1) as f64
    );
    Ok(())
}
