//! Decodificador de video del sistema para un MP4: CPU por fotograma segun sus hilos, y cuantos
//! fotogramas retiene con y sin baja latencia. Primero se demultiplexa todo a memoria, sin medir;
//! luego se decodifica `veces` seguidas entregando una muestra y sacando todo lo que haya, como el
//! reproductor. Dice CPU del proceso y reloj por fotograma, el maximo de muestras entregadas sin
//! fotograma de vuelta (lo retenido) y los fotogramas que salieron fuera de orden.
//!
//! Uso: `cargo run --release -p rsm-sys --example medir_h264 -- <archivo.mp4> [hilos] [baja] [veces]`.
//! `hilos` = 0 (o sin darlo): los del reproductor; `gpu`: en la GPU (DXVA). `baja` = 1: baja latencia.

use rsm_sys::media::{ByteSource, Container, Demuxed, Demuxer, Packet, StreamKind, VideoDecoder};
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
    let gpu = args.get(1).is_some_and(|a| a == "gpu");
    let threads: u32 = args.get(1).and_then(|t| t.parse().ok()).unwrap_or(0);
    let low = args.get(2).is_some_and(|a| a == "1");
    let times: u32 = args.get(3).and_then(|t| t.parse().ok()).unwrap_or(1).max(1);

    let demux = Demuxer::open(Arc::new(Bytes(std::fs::read(file)?)), Container::Mp4, Duration::from_secs(20))?;
    let info = demux.streams().iter().find(|s| s.kind == StreamKind::Video).cloned().ok_or_else(|| io::Error::other("sin video"))?;
    demux.select(info.index, true)?;
    let mut packets: Vec<Packet> = Vec::new();
    loop {
        match demux.read()? {
            Demuxed::Packet(p) if p.stream == info.index => packets.push(p),
            Demuxed::StreamEnd(i) if i == info.index => break,
            _ => {}
        }
    }
    let used = if gpu {
        "GPU".to_string()
    } else if threads == 0 {
        "los del reproductor".to_string()
    } else {
        threads.to_string()
    };
    let device = if gpu { Some(rsm_sys::gpu::Device::create(rsm_sys::gpu::Driver::Hardware, true)?) } else { None };
    let (_, width, height, header) = demux.video_config(info.index)?;
    println!("{}x{}, {} muestras, {:?}; hilos {used}, baja latencia {low}", info.width, info.height, packets.len(), info.codec);

    let (mut frames, mut held, mut disorder) = (0u64, 0usize, 0u64);
    let cpu0 = current_cpu_time()?;
    let t0 = Instant::now();
    for _ in 0..times {
        let mut dec = match &device {
            Some(d) => VideoDecoder::h264_gpu(width, height, &header, d, low)?,
            None => demux.video_decoder_with(info.index, threads, low)?,
        };
        let (mut since, mut last) = (0usize, i64::MIN);
        let mut out = |f: rsm_sys::media::VideoFrame, since: &mut usize| {
            frames += 1;
            *since = 0;
            disorder += u64::from(f.time < last);
            last = f.time;
        };
        for p in &packets {
            while !dec.push(p)? {
                match dec.pull()? {
                    Some(f) => out(f, &mut since),
                    None => break,
                }
            }
            since += 1;
            held = held.max(since);
            while let Some(f) = dec.pull()? {
                out(f, &mut since);
            }
        }
        dec.drain();
        while let Some(f) = dec.pull()? {
            out(f, &mut since);
        }
    }
    let cpu = (current_cpu_time()? - cpu0).as_secs_f64() * 1000.0;
    let wall = t0.elapsed().as_secs_f64() * 1000.0;
    let n = frames.max(1) as f64;
    println!(
        "{frames} fotogramas: CPU {:.2} ms y reloj {:.2} ms por fotograma ({:.1} nucleos); retiene hasta {} muestras; {disorder} fuera de orden",
        cpu / n,
        wall / n,
        cpu / wall.max(1e-9),
        held.saturating_sub(1)
    );
    Ok(())
}
