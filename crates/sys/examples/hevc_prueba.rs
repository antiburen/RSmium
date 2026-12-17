//! Genera un MP4 HEVC con el codificador de hardware y muestra como lo entrega el
//! demultiplexador del sistema (diagnostico). Uso: `cargo run -p rsm-sys --example hevc_prueba -- <archivo.mp4>`.

use rsm_sys::media::{ByteSource, Container, Demuxed, Demuxer, MediaWriter, StreamKind, TICKS_PER_SECOND};
use std::sync::Arc;
use std::time::Duration;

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

fn main() -> std::io::Result<()> {
    let path = std::env::args().nth(1).unwrap_or_else(|| "hevc.mp4".into());
    let (w, h) = (640u32, 360u32);
    let mut wr = MediaWriter::create_with_hardware(std::path::Path::new(&path))?;
    let v = wr.add_hevc(w, h, 30, 1_500_000)?;
    let dur = TICKS_PER_SECOND / 30;
    for f in 0..60u32 {
        let mut frame = vec![128u8; (w * h * 3 / 2) as usize];
        for (i, p) in frame[..(w * h) as usize].iter_mut().enumerate() {
            *p = ((i as u32 % w + f * 4) & 0xFF) as u8;
        }
        wr.write(v, &frame, i64::from(f) * dur, dur)?;
    }
    wr.finish()?;
    let data = std::fs::read(&path)?;
    println!("{} bytes", data.len());
    let demux = Demuxer::open(Arc::new(Mem(data)), Container::Mp4, Duration::from_secs(10))?;
    for s in demux.streams() {
        println!("flujo {:?}", s);
    }
    let vi = demux.streams().iter().find(|s| s.kind == StreamKind::Video).map(|s| s.index).expect("video");
    match demux.video_config(vi) {
        Ok((c, w, h, seq)) => println!("config {c:?} {w}x{h} cabecera {} bytes: {:02x?}", seq.len(), &seq[..seq.len().min(48)]),
        Err(e) => println!("config: {e}"),
    }
    demux.select(vi, true)?;
    for _ in 0..3 {
        if let Demuxed::Packet(p) = demux.read()? {
            let b = p.to_vec()?;
            println!("paquete {} bytes clave={} t={}: {:02x?}", b.len(), p.keyframe, p.time, &b[..b.len().min(24)]);
        }
    }
    Ok(())
}
