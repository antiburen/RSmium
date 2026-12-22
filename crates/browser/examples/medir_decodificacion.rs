//! CPU del decodificador de video del sistema segun sus hilos y su ritmo. Decodifica todos los
//! fotogramas de un archivo, de golpe o al ritmo de su reloj, y dice cuanto tardo; la CPU se
//! mide desde fuera. Uso: `cargo run --release -p rsmium --example medir_decodificacion --
//! <archivo.mp4> <hilos> [ritmo [por delante [rellenar por debajo de]]]`.
#![forbid(unsafe_code)]

use rsm_sys::media::{ByteSource, Container, Demuxed, Demuxer, StreamKind, TICKS_PER_SECOND, VideoFrame};
use std::collections::VecDeque;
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
    let threads: u32 = args.get(1).and_then(|t| t.parse().ok()).unwrap_or(0);
    let paced = args.get(2).is_some_and(|a| a == "ritmo");
    let ahead: usize = args.get(3).and_then(|t| t.parse().ok()).unwrap_or(4);
    let refill: usize = args.get(4).and_then(|t| t.parse().ok()).unwrap_or(ahead);
    let demux = Demuxer::open(Arc::new(Bytes(std::fs::read(file)?)), Container::Mp4, Duration::from_secs(10))?;
    let index = demux.streams().iter().find(|s| s.kind == StreamKind::Video).map(|s| s.index).ok_or_else(|| io::Error::other("sin video"))?;
    demux.select(index, true)?;
    let mut dec = if threads == 0 { demux.video_decoder(index)? } else { demux.video_decoder_with(index, threads, false)? };
    let start = Instant::now();
    let (mut shown, mut decoded) = (0u32, 0u32);
    let mut first: Option<i64> = None;
    let mut ready: VecDeque<VideoFrame> = VecDeque::new();
    let (mut finished, mut filling) = (false, true);
    loop {
        // Se muestran los que tocan, como el reproductor.
        let now = start.elapsed();
        while let Some(f) = ready.front() {
            let t0 = *first.get_or_insert(f.time);
            let due = Duration::from_nanos(((f.time - t0) * (1_000_000_000 / TICKS_PER_SECOND)) as u64);
            if paced && due > now {
                break;
            }
            ready.pop_front();
            shown += 1;
        }
        if ready.len() < refill {
            filling = true;
        }
        if !filling || ready.len() >= ahead {
            filling = false;
            if ready.is_empty() && finished {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        if let Some(f) = dec.pull()? {
            decoded += 1;
            ready.push_back(f);
            continue;
        }
        if finished {
            if ready.is_empty() {
                break;
            }
            filling = false;
            continue;
        }
        match demux.read()? {
            Demuxed::Packet(p) if p.stream == index => {
                while !dec.push(&p)? {
                    if let Some(f) = dec.pull()? {
                        decoded += 1;
                        ready.push_back(f);
                    }
                }
            }
            Demuxed::StreamEnd(i) if i == index => {
                dec.drain();
                finished = true;
            }
            _ => {}
        }
    }
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    println!("{decoded} fotogramas ({shown} mostrados) en {ms:.0} ms ({:.2} ms por fotograma), hilos {threads}", ms / f64::from(decoded.max(1)));
    Ok(())
}
