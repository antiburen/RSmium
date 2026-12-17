//! Coste de decodificar un MP4 entero lo mas rapido posible, sin presentarlo.
//! Uso: `cargo run --release -p rsm-sys --example medir_decodificacion -- <archivo.mp4> [audio]`.

use rsm_sys::media::{ByteSource, Container, Demuxed, Demuxer, StreamKind};
use std::sync::Arc;
use std::time::{Duration, Instant};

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
    fn read_ready(&self, pos: u64, buf: &mut [u8]) -> Option<usize> {
        self.read_at(pos, buf).ok()
    }
}

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let data = std::fs::read(args.first().map_or("prueba.mp4", String::as_str))?;
    let with_audio = args.get(1).is_some();
    let demux = Demuxer::open(Arc::new(Mem(data)), Container::Mp4, Duration::from_secs(20))?;
    let v = demux.streams().iter().find(|s| s.kind == StreamKind::Video).map(|s| s.index).expect("video");
    let a = demux.streams().iter().find(|s| s.kind == StreamKind::Audio).map(|s| s.index).filter(|_| with_audio);
    demux.select(v, true)?;
    let mut vdec = demux.video_decoder(v)?;
    let mut adec = match a {
        Some(i) => {
            demux.select(i, true)?;
            Some(demux.audio_decoder(i)?)
        }
        None => None,
    };
    let (mut frames, mut sum) = (0u32, 0u64);
    let mut pcm = Vec::new();
    let t = Instant::now();
    let mut open = 1 + usize::from(a.is_some());
    while open > 0 {
        match demux.read()? {
            Demuxed::Packet(p) if p.stream == v => loop {
                let pushed = vdec.push(&p)?;
                while let Some(f) = vdec.pull()? {
                    frames += 1;
                    sum += f.with_data(|d| u64::from(d[d.len() / 2]))?;
                }
                if pushed {
                    break;
                }
            },
            Demuxed::Packet(p) => {
                if let Some(d) = &mut adec {
                    while !d.push(&p)? {
                        while d.pull(&mut pcm)?.is_some() {}
                    }
                    while d.pull(&mut pcm)?.is_some() {}
                    pcm.clear();
                }
            }
            Demuxed::StreamEnd(_) => open -= 1,
            _ => {}
        }
    }
    vdec.drain();
    while vdec.pull()?.is_some() {
        frames += 1;
    }
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    println!("{frames} fotogramas en {ms:.0} ms de reloj ({:.2} ms por fotograma, suma {sum})", ms / f64::from(frames.max(1)));
    Ok(())
}
