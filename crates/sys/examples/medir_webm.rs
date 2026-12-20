//! CPU que gasta Media Foundation (lo que hoy decodifica WebM) en decodificar la pista de video o
//! la de audio de un WebM lo mas rapido posible. Primero se demultiplexa todo a memoria, sin
//! medir; luego se decodifica `veces` seguidas y se mide reloj y CPU del proceso. Es la cifra
//! con la que comparar un decodificador propio (ver `docs/WEBM.md`).
//!
//! Uso: `cargo run --release -p rsm-sys --example medir_webm -- <archivo.webm> video|audio [veces] [hilos]`.
//! Con `hilos` = 0 (o sin darlo) el decodificador de video usa los mismos que el reproductor.

use rsm_sys::media::{ByteSource, Container, Demuxed, Demuxer, Packet, StreamKind};
use rsm_sys::process::current_cpu_time;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Bytes(Vec<u8>);

impl ByteSource for Bytes {
    fn len(&self) -> Option<u64> {
        Some(self.0.len() as u64)
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        let at = (pos as usize).min(self.0.len());
        let n = buf.len().min(self.0.len() - at);
        buf[..n].copy_from_slice(&self.0[at..at + n]);
        Ok(n)
    }
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let file = args.first().ok_or_else(|| io::Error::other("falta el archivo"))?;
    let video = match args.get(1).map(String::as_str) {
        Some("audio") => false,
        Some("video") | None => true,
        Some(o) => return Err(io::Error::other(format!("modo desconocido: {o}"))),
    };
    let times: u32 = args.get(2).and_then(|t| t.parse().ok()).unwrap_or(1).max(1);
    let threads: u32 = args.get(3).and_then(|t| t.parse().ok()).unwrap_or(0);

    let demux = Demuxer::open(Arc::new(Bytes(std::fs::read(file)?)), Container::WebM, Duration::from_secs(20))?;
    let kind = if video { StreamKind::Video } else { StreamKind::Audio };
    let info = demux.streams().iter().find(|s| s.kind == kind).cloned().ok_or_else(|| io::Error::other("no hay esa pista"))?;
    demux.select(info.index, true)?;
    let mut packets: Vec<Packet> = Vec::new();
    loop {
        match demux.read()? {
            Demuxed::Packet(p) if p.stream == info.index => packets.push(p),
            Demuxed::StreamEnd(i) if i == info.index => break,
            _ => {}
        }
    }
    let bytes: usize = packets.iter().map(Packet::size).sum();
    println!("{} paquetes, {:.1} MB, codec {:?}", packets.len(), bytes as f64 / 1e6, info.codec);

    let (mut units, mut check) = (0u64, 0u64);
    let mut media_seconds = 0.0;
    let cpu0 = current_cpu_time()?;
    let t0 = Instant::now();
    for _ in 0..times {
        if video {
            let mut dec = if threads == 0 { demux.video_decoder(info.index)? } else { demux.video_decoder_with(info.index, threads, false)? };
            for p in &packets {
                loop {
                    let pushed = dec.push(p)?;
                    while let Some(f) = dec.pull()? {
                        units += 1;
                        check = check.wrapping_add(f.with_data(|d| u64::from(d[d.len() / 3]))?);
                    }
                    if pushed {
                        break;
                    }
                }
            }
            dec.drain();
            while let Some(f) = dec.pull()? {
                units += 1;
                check = check.wrapping_add(f.with_data(|d| u64::from(d[d.len() / 3]))?);
            }
        } else {
            let mut dec = demux.audio_decoder(info.index)?;
            let mut pcm = Vec::new();
            let rate = f64::from(dec.sample_rate().max(1));
            let channels = dec.channels().max(1) as usize;
            let mut take = |dec: &mut rsm_sys::media::AudioDecoder, pcm: &mut Vec<f32>| -> io::Result<()> {
                while dec.pull(pcm)?.is_some() {}
                units += (pcm.len() / channels) as u64;
                media_seconds += (pcm.len() / channels) as f64 / rate;
                check = check.wrapping_add(pcm.iter().fold(0u64, |a, s| a.wrapping_add(s.to_bits() as u64)));
                pcm.clear();
                Ok(())
            };
            for p in &packets {
                while !dec.push(p)? {
                    take(&mut dec, &mut pcm)?;
                }
                take(&mut dec, &mut pcm)?;
            }
            dec.drain();
            take(&mut dec, &mut pcm)?;
        }
    }
    let wall = t0.elapsed().as_secs_f64();
    let cpu = (current_cpu_time()? - cpu0).as_secs_f64();
    if video {
        let n = units as f64;
        println!(
            "{units} fotogramas en {:.0} ms de reloj y {:.0} ms de CPU: {:.1} fps, {:.2} ms de CPU por fotograma (hilos {threads}, control {check})",
            wall * 1e3,
            cpu * 1e3,
            n / wall,
            cpu * 1e3 / n.max(1.0)
        );
    } else {
        println!(
            "{units} muestras ({media_seconds:.1} s) en {:.0} ms de reloj y {:.0} ms de CPU: {:.0}x tiempo real por CPU (control {check})",
            wall * 1e3,
            cpu * 1e3,
            media_seconds / cpu.max(1e-9)
        );
    }
    Ok(())
}
