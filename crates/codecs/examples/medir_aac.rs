//! CPU y memoria del decodificador AAC-LC propio frente al de Windows (Media Foundation), con el
//! mismo archivo ADTS (`.aac`) o MP4. Cada modo va en su proceso, para que la memoria de uno no
//! se cuente en el otro.
//!
//! Uso: `cargo run --release -p rsm-codecs --example medir_aac -- generar <salida.mp4|.aac> <Hz> <canales> <segundos>`
//! y despues `... -- propio|sistema <archivo> [veces]`.
#![forbid(unsafe_code)]

use rsm_codecs::aac::{Config, Decoder};
use rsm_media::{adts, mp4};
use rsm_sys::alloc::{Counting, live, peak, reset_peak};
use rsm_sys::media::{ByteSource, Container, Demuxed, Demuxer, MediaWriter, StreamKind, TICKS_PER_SECOND};
use rsm_sys::process::{current_cpu_time, current_memory_usage};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[global_allocator]
static A: Counting = Counting;

/// Un tono por canal, un barrido, algo de ruido y golpes cada cuarto de segundo.
fn generate(path: &str, rate: u32, channels: u32, seconds: u32) -> std::io::Result<()> {
    let mut w = MediaWriter::create(std::path::Path::new(path))?;
    let a = w.add_aac(rate, channels)?;
    let per = rate / 10;
    let mut x = 1u32;
    for n in 0..seconds * 10 {
        let mut chunk = Vec::with_capacity((per * channels * 2) as usize);
        for i in n * per..(n + 1) * per {
            let t = f64::from(i) / f64::from(rate);
            for c in 0..channels {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let mut v = 0.3 * (std::f64::consts::TAU * 330.0 * (1.0 + 0.5 * f64::from(c)) * t).sin();
                v += 0.1 * (std::f64::consts::TAU * (500.0 + 100.0 * (t % 10.0)) * t).sin();
                v += 0.05 * (f64::from(x >> 16) / 32768.0 - 1.0);
                if i % (rate / 4) < 60 {
                    v += if (i / 3) % 2 == 0 { 0.4 } else { -0.4 };
                }
                chunk.extend(((v * 32767.0) as i16).to_le_bytes());
            }
        }
        w.write(a, &chunk, i64::from(n) * TICKS_PER_SECOND / 10, TICKS_PER_SECOND / 10)?;
    }
    w.finish()
}

/// Demultiplexa y decodifica todo con lo propio: muestras por canal y canales.
fn own(data: &[u8]) -> Result<(u64, usize, u32), String> {
    let mut samples = 0u64;
    if let Some(mut demux) = adts::Demuxer::open(data) {
        let h = demux.first;
        let mut dec = Decoder::new(Config::from_adts(h.object, h.rate_index, h.channels).map_err(|e| format!("{e:?}"))?);
        loop {
            match demux.next(data) {
                adts::Event::Frame(range, _) => {
                    dec.decode(&data[range]).map_err(|e| format!("{e:?}"))?;
                    samples += dec.samples() as u64;
                }
                adts::Event::Progress => {}
                adts::Event::End => return Ok((samples, dec.channels(), dec.sample_rate())),
            }
        }
    }
    let mut demux = mp4::Demuxer::open(data).ok_or("ni ADTS ni MP4")?;
    let mp4::Codec::Aac(asc) = &demux.track.codec else { return Err("el MP4 no lleva AAC".into()) };
    let mut dec = Decoder::new(Config::parse(asc).map_err(|e| format!("{e:?}"))?);
    while let Some(range) = demux.next(data) {
        dec.decode(&data[range]).map_err(|e| format!("{e:?}"))?;
        samples += dec.samples() as u64;
    }
    Ok((samples, dec.channels(), dec.sample_rate()))
}

struct Mem(Arc<Vec<u8>>);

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

fn system(data: &Arc<Vec<u8>>) -> std::io::Result<(u64, usize, u32)> {
    let kind = if adts::Demuxer::open(data).is_some() { Container::Adts } else { Container::Mp4 };
    let demux = Demuxer::open(Arc::new(Mem(data.clone())), kind, Duration::from_secs(60))?;
    let audio = demux.streams().iter().find(|s| s.kind == StreamKind::Audio).map(|s| s.index).ok_or(std::io::ErrorKind::InvalidData)?;
    demux.select(audio, true)?;
    let mut dec = demux.audio_decoder(audio)?;
    let (mut samples, mut pcm) = (0u64, Vec::new());
    let mut pull = |d: &mut rsm_sys::media::AudioDecoder, samples: &mut u64| -> std::io::Result<()> {
        while let Some(c) = d.pull(&mut pcm)? {
            *samples += c.frames as u64;
            pcm.clear();
        }
        Ok(())
    };
    loop {
        match demux.read()? {
            Demuxed::Packet(p) if p.stream == audio => {
                while !dec.push(&p)? {
                    pull(&mut dec, &mut samples)?;
                }
                pull(&mut dec, &mut samples)?;
            }
            Demuxed::StreamEnd(_) => break,
            _ => {}
        }
    }
    dec.drain();
    pull(&mut dec, &mut samples)?;
    Ok((samples, dec.channels() as usize, dec.sample_rate()))
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or_default();
    let file = args.get(1).ok_or("uso: generar|propio|sistema <archivo> ...")?;
    let number = |i: usize, or: u32| args.get(i).and_then(|t| t.parse().ok()).unwrap_or(or);
    if mode == "generar" {
        return generate(file, number(2, 48_000), number(3, 2), number(4, 180)).map_err(|e| e.to_string());
    }
    let times = number(2, 1).max(1);
    let data = Arc::new(std::fs::read(file).map_err(|e| e.to_string())?);
    let memory = || current_memory_usage().map_err(|e| e.to_string());
    let before = memory()?;
    let base = live();
    reset_peak();
    let cpu0 = current_cpu_time().map_err(|e| e.to_string())?;
    let t0 = Instant::now();
    let mut result = (0, 0, 0);
    for _ in 0..times {
        result = match mode {
            "propio" => own(&data)?,
            "sistema" => system(&data).map_err(|e| e.to_string())?,
            _ => return Err("modo: generar, propio o sistema".into()),
        };
    }
    let wall = t0.elapsed().as_secs_f64() / f64::from(times);
    let cpu = (current_cpu_time().map_err(|e| e.to_string())? - cpu0).as_secs_f64() / f64::from(times);
    let after = memory()?;
    let (samples, channels, rate) = result;
    let seconds = samples as f64 / f64::from(rate.max(1));
    println!(
        "{mode}: {seconds:.1} s, {channels} canales a {rate} Hz: {:.1} ms de reloj, {:.1} ms de CPU ({:.0}x tiempo real)",
        wall * 1e3,
        cpu * 1e3,
        seconds / cpu.max(1e-9)
    );
    println!(
        "  memoria: monton propio en el pico {} KiB; proceso: pico de paginas residentes +{} KiB, privada al final +{} KiB",
        (peak() - base) / 1024,
        after.peak_working_set.saturating_sub(before.working_set) / 1024,
        after.private_bytes.saturating_sub(before.private_bytes) / 1024
    );
    Ok(())
}
