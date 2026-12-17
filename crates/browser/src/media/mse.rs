//! Pistas de un reproductor de Media Source Extensions dentro del proceso de medios.
//!
//! El renderer ya demultiplexo lo que la pagina anadio y decidio que se queda (marcas de tiempo,
//! ventanas de anadido, sustituciones, expulsion por cuota); aqui solo se guardan las muestras
//! en orden de decodificacion y se entregan al reproductor desde donde toque tras cada salto.
//! Lo que llega se valida igual: el navegador lo reenvia, pero viene de una pagina.

use rsm_media::fmp4;
use rsm_protocol::{MseFrame, MseOp, MseTrack};
use rsm_sys::media::{AudioDecoder, Demuxed, Packet, StreamKind, VideoDecoder};
use std::io;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// Bytes de muestras guardados como mucho (la pagina tiene su cuota; esto es el tope duro).
const MAX_BYTES: usize = 512 << 20;
/// Bytes recibidos que aun no forman muestra.
const MAX_PENDING: usize = 64 << 20;
/// Muestras por pista.
const MAX_FRAMES: usize = 1 << 20;
/// Tras un salto, distancia maxima a la que se acepta empezar por una muestra posterior.
const SNAP: i64 = 5_000_000;
/// Espera por datos antes de devolver el control al reproductor.
const WAIT: Duration = Duration::from_millis(50);

struct Stored {
    pts: i64,
    dts: i64,
    duration: i64,
    key: bool,
    data: Box<[u8]>,
}

struct Track {
    cfg: MseTrack,
    /// En orden de decodificacion.
    frames: Vec<Stored>,
    /// Siguiente muestra que se entrega.
    next: usize,
    pending: Vec<u8>,
    /// Salto pendiente de resolver cuando haya datos.
    seek: Option<i64>,
    /// Tras un salto ya resuelto: hasta este instante no se entregan las muestras H.264 que no son
    /// de referencia (el reproductor las decodificaria solo para tirarlas). Con las muestras ya
    /// entregadas desde el salto.
    skip: Option<(i64, u32)>,
    end_sent: bool,
    /// Longitud de las NAL y SPS/PPS (H.264).
    avc: Option<(usize, Vec<Vec<u8>>)>,
}

#[derive(Default)]
struct State {
    tracks: Vec<Track>,
    /// Pistas cuyo codec cambio: hay que recrear su decodificador.
    changed: Vec<u32>,
    ended: bool,
    closed: bool,
    bytes: usize,
}

/// Lo que la pagina anadio, compartido entre el hilo del canal y el del reproductor.
#[derive(Default)]
pub struct Store {
    st: Mutex<State>,
    cv: Condvar,
}

fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn invalid(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// Frecuencia y canales de un AudioSpecificConfig (los de la caja `mp4a` suelen mentir con
/// HE-AAC).
fn aac_format(asc: &[u8]) -> Option<(u32, u32)> {
    const RATES: [u32; 13] = [96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000, 7_350];
    let bits = (u32::from(*asc.first()?) << 8) | u32::from(*asc.get(1)?);
    let index = ((bits >> 7) & 0xF) as usize;
    let channels = (bits >> 3) & 0xF;
    Some((*RATES.get(index)?, channels)).filter(|f| f.1 > 0)
}

impl Store {
    pub fn close(&self) {
        lock(&self.st).closed = true;
        self.cv.notify_all();
    }

    /// Aplica lo que manda la pagina. Un error deja el reproductor en error de decodificacion.
    pub fn apply(&self, op: MseOp) -> Result<(), &'static str> {
        let mut g = lock(&self.st);
        let st = &mut *g;
        match op {
            MseOp::Tracks { tracks } => {
                for t in tracks {
                    let avc = if t.video {
                        let a = fmp4::avc_parameter_sets(&t.config.0).ok_or("avcC invalido")?;
                        Some(a)
                    } else {
                        None
                    };
                    match st.tracks.iter_mut().find(|x| x.cfg.id == t.id) {
                        Some(x) if x.cfg.video != t.video => return Err("una pista cambio de clase"),
                        Some(x) => {
                            if x.cfg != t {
                                st.changed.push(t.id);
                                (x.cfg, x.avc) = (t, avc);
                            }
                        }
                        None => {
                            if st.tracks.len() >= rsm_protocol::MAX_MSE_TRACKS {
                                return Err("demasiadas pistas");
                            }
                            st.tracks.push(Track { cfg: t, frames: Vec::new(), next: 0, pending: Vec::new(), seek: None, skip: None, end_sent: false, avc })
                        }
                    }
                }
            }
            MseOp::Data { track, data } => {
                let t = st.tracks.iter_mut().find(|x| x.cfg.id == track).ok_or("pista desconocida")?;
                if t.pending.len() + data.0.len() > MAX_PENDING {
                    return Err("demasiados datos sin muestra");
                }
                t.pending.extend_from_slice(&data.0);
            }
            MseOp::Frames { track, frames } => {
                let t = st.tracks.iter_mut().find(|x| x.cfg.id == track).ok_or("pista desconocida")?;
                let mut added = 0usize;
                for MseFrame { pts, dts, duration, size, key } in frames {
                    let size = size as usize;
                    if size > t.pending.len() {
                        return Err("muestra sin datos");
                    }
                    if t.frames.len() >= MAX_FRAMES {
                        return Err("demasiadas muestras");
                    }
                    let data: Box<[u8]> = t.pending.drain(..size).collect();
                    added += size;
                    let at = t.frames.partition_point(|f| f.dts <= dts);
                    if at < t.next && t.seek.is_none() {
                        t.next += 1;
                    }
                    t.frames.insert(at, Stored { pts, dts, duration, key: key || !t.cfg.video, data });
                    t.end_sent = false;
                }
                st.bytes += added;
                if st.bytes > MAX_BYTES {
                    return Err("demasiados datos guardados");
                }
            }
            MseOp::Remove { track, start, end } => {
                let t = st.tracks.iter_mut().find(|x| x.cfg.id == track).ok_or("pista desconocida")?;
                let mut gone = vec![false; t.frames.len()];
                let mut last = None;
                for (i, f) in t.frames.iter().enumerate() {
                    if f.pts >= start && f.pts < end {
                        gone[i] = true;
                        last = Some(i);
                    }
                }
                // Lo que se decodifica a partir de lo quitado, hasta el siguiente fotograma clave.
                if let Some(l) = last {
                    for i in l + 1..t.frames.len() {
                        if t.frames[i].key {
                            break;
                        }
                        gone[i] = true;
                    }
                }
                let before = gone[..t.next.min(gone.len())].iter().filter(|g| **g).count();
                let mut i = 0;
                let mut freed = 0;
                t.frames.retain(|f| {
                    let keep = !gone[i];
                    i += 1;
                    if !keep {
                        freed += f.data.len();
                    }
                    keep
                });
                t.next -= before;
                st.bytes -= freed.min(st.bytes);
            }
            MseOp::End { ended } => {
                st.ended = ended;
                for t in &mut st.tracks {
                    t.end_sent = false;
                }
            }
        }
        drop(g);
        self.cv.notify_all();
        Ok(())
    }

    /// Espera a conocer las pistas (llegan justo detras de la apertura). `false` si se cerro.
    pub fn wait_tracks(&self) -> bool {
        let mut g = lock(&self.st);
        for _ in 0..200 {
            if g.closed {
                return false;
            }
            if !g.tracks.is_empty() {
                return true;
            }
            g = self.cv.wait_timeout(g, WAIT).map(|r| r.0).unwrap_or_else(|p| p.into_inner().0);
        }
        false
    }

    /// Flujos: numero y clase.
    pub fn streams(&self) -> Vec<(u32, StreamKind)> {
        lock(&self.st).tracks.iter().map(|t| (t.cfg.id, if t.cfg.video { StreamKind::Video } else { StreamKind::Audio })).collect()
    }

    pub fn video_decoder(&self, id: u32) -> io::Result<VideoDecoder> {
        let (w, h, header) = self.h264_config(id).ok_or_else(|| invalid("pista de video sin configuracion"))?;
        VideoDecoder::h264(w, h, &header)
    }

    /// Tamano y SPS/PPS con codigos de inicio de una pista H.264.
    pub fn h264_config(&self, id: u32) -> Option<(u32, u32, Vec<u8>)> {
        let g = lock(&self.st);
        let t = g.tracks.iter().find(|t| t.cfg.id == id && t.cfg.video)?;
        let mut header = Vec::new();
        if let Some((_, sets)) = &t.avc {
            fmp4::avc_to_annexb(&[], 4, sets, &mut header)?;
        }
        Some((t.cfg.a, t.cfg.b, header))
    }

    pub fn audio_decoder(&self, id: u32) -> io::Result<AudioDecoder> {
        let (rate, channels, config) = {
            let g = lock(&self.st);
            let t = g.tracks.iter().find(|t| t.cfg.id == id && !t.cfg.video).ok_or_else(|| invalid("pista de audio inexistente"))?;
            let (rate, channels) = aac_format(&t.cfg.config.0).unwrap_or((t.cfg.a, t.cfg.b));
            (rate, channels, t.cfg.config.0.clone())
        };
        AudioDecoder::aac(rate, channels, &config)
    }

    /// Desde donde seguir tras saltar a `ticks`; se resuelve cuando haya datos alli.
    pub fn seek(&self, ticks: i64) {
        let mut g = lock(&self.st);
        for t in &mut g.tracks {
            t.seek = Some(ticks);
            t.skip = None;
            t.end_sent = false;
        }
        g.changed.clear();
    }

    /// Siguiente muestra del flujo `id`, esperando un poco si aun no hay.
    pub fn read(&self, id: u32, control: &rsm_media::shared::Control<std::sync::Arc<super::Shm>>) -> io::Result<Demuxed> {
        let mut g = lock(&self.st);
        let mut waited = false;
        loop {
            if g.closed {
                return Ok(Demuxed::Gap);
            }
            if let Some(i) = g.changed.iter().position(|c| *c == id) {
                g.changed.remove(i);
                return Ok(Demuxed::FormatChanged(id));
            }
            let ended = g.ended;
            let t = g.tracks.iter_mut().find(|t| t.cfg.id == id).ok_or_else(|| invalid("pista inexistente"))?;
            if let Some(at) = t.seek
                && let Some(i) = resolve(t, at, ended)
            {
                t.next = i;
                t.seek = None;
                t.skip = t.avc.is_some().then_some((at, 0));
            }
            if t.seek.is_none() {
                skip_disposable(t);
                if let Some(f) = t.frames.get(t.next) {
                    t.next += 1;
                    if let Some((_, n)) = &mut t.skip {
                        *n += 1;
                    }
                    control.set_blocked(false);
                    let packet = match &t.avc {
                        Some((length, sets)) => {
                            let mut out = Vec::with_capacity(f.data.len() + 64);
                            let prefix: &[Vec<u8>] = if f.key { sets } else { &[] };
                            fmp4::avc_to_annexb(&f.data, *length, prefix, &mut out).ok_or_else(|| invalid("NAL de H.264 mal formada"))?;
                            Packet::new(id, &out, f.pts, f.duration, f.key)?
                        }
                        None => Packet::new(id, &f.data, f.pts, f.duration, true)?,
                    };
                    return Ok(Demuxed::Packet(packet));
                }
                if ended && !t.end_sent {
                    t.end_sent = true;
                    control.set_blocked(false);
                    return Ok(Demuxed::StreamEnd(id));
                }
            }
            if waited {
                // Sin datos: el reloj espera (con audio, ya lo hace el anillo vacio).
                control.set_blocked(!ended);
                return Ok(Demuxed::Gap);
            }
            waited = true;
            g = self.cv.wait_timeout(g, WAIT).map(|r| r.0).unwrap_or_else(|p| p.into_inner().0);
        }
    }
}

/// Tras un salto, pasa de largo las muestras que no hace falta decodificar: H.264 que nadie usa
/// de referencia y que acaban antes del punto pedido. Nunca la primera tras el salto (el
/// decodificador necesita algo que sacar) ni nada que no se pueda analizar.
fn skip_disposable(t: &mut Track) {
    let Some((at, given)) = t.skip else { return };
    let Some((length, _)) = &t.avc else {
        t.skip = None;
        return;
    };
    while let Some(f) = t.frames.get(t.next) {
        // En orden de decodificacion: desde aqui todo se muestra en el punto pedido o despues.
        if f.dts > at {
            t.skip = None;
            return;
        }
        if given == 0 || f.key || f.pts + f.duration.max(1) > at || !disposable_h264(&f.data, *length) {
            return;
        }
        t.next += 1;
    }
}

/// Muestra H.264 (NAL con prefijo de `length` bytes) cuyos cortes no son de referencia
/// (`nal_ref_idc` cero en todos): ningun otro fotograma la necesita para decodificarse. `false`
/// si no hay cortes o algo no se entiende.
fn disposable_h264(data: &[u8], length: usize) -> bool {
    if !(1..=4).contains(&length) {
        return false;
    }
    let mut at = 0usize;
    let mut slices = 0;
    while at < data.len() {
        let Some(head) = data.get(at..at + length) else { return false };
        let n = head.iter().fold(0usize, |a, b| (a << 8) | usize::from(*b));
        at += length;
        let Some(&b) = data.get(at) else { return false };
        if n == 0 || at + n > data.len() {
            return false;
        }
        let (ref_idc, kind) = ((b >> 5) & 3, b & 0x1f);
        if (1..=5).contains(&kind) {
            if ref_idc != 0 || kind == 5 {
                return false;
            }
            slices += 1;
        }
        at += n;
    }
    slices > 0
}

/// Muestra por la que empezar tras saltar a `at`: el ultimo fotograma clave que no pasa de
/// `at` (o la ultima muestra, en audio); si no lo hay, una que empiece poco despues. `None`:
/// aun no hay datos alli.
fn resolve(t: &Track, at: i64, ended: bool) -> Option<usize> {
    let before = t.frames.iter().enumerate().filter(|(_, f)| f.key && f.pts <= at).max_by_key(|(_, f)| f.pts);
    if let Some((i, f)) = before {
        // Que el tramo llegue de verdad hasta `at`, sin un hueco por medio.
        let reach = t.frames[i..].iter().filter(|g| g.pts >= f.pts).map(|g| g.pts + g.duration).max().unwrap_or(f.pts);
        if reach >= at || ended {
            return Some(i);
        }
    }
    let after = t.frames.iter().enumerate().filter(|(_, f)| f.key && f.pts > at && f.pts - at <= SNAP).min_by_key(|(_, f)| f.pts);
    if let Some((i, _)) = after {
        return Some(i);
    }
    // Al final del medio, sin nada mas que vaya a llegar.
    (ended && t.frames.last().is_none_or(|f| f.pts + f.duration <= at)).then_some(t.frames.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Muestra H.264 de un solo corte con prefijo de 4 bytes.
    fn slice(ref_idc: u8, kind: u8) -> Box<[u8]> {
        [0, 0, 0, 4, (ref_idc << 5) | kind, 0x88, 0x84, 0x21].into()
    }

    /// Lo que entrega `Store::read` tras resolver un salto a `at` desde la primera muestra.
    fn deliver(frames: &[(i64, i64, u8, u8)], at: Option<i64>) -> Vec<i64> {
        let cfg = MseTrack { id: 1, video: true, a: 16, b: 16, config: rsm_protocol::Bytes(Vec::new()) };
        let frames = frames.iter().map(|&(pts, dts, r, k)| Stored { pts, dts, duration: 1, key: k == 5, data: slice(r, k) }).collect();
        let mut t = Track { cfg, frames, next: 0, pending: Vec::new(), seek: None, skip: at.map(|a| (a, 0)), end_sent: false, avc: Some((4, Vec::new())) };
        let mut out = Vec::new();
        loop {
            skip_disposable(&mut t);
            let Some(f) = t.frames.get(t.next) else { return out };
            out.push(f.pts);
            t.next += 1;
            if let Some((_, n)) = &mut t.skip {
                *n += 1;
            }
        }
    }

    #[test]
    fn seek_skips_only_disposable_samples_before_the_target() {
        // Orden de decodificacion: I0 P3 b1 b2 P6 b4 b5 B7(referencia) b8. Se pasan los b
        // anteriores a 5; el que se muestra en 5, las referencias y lo posterior, no.
        let gop = [(0, 0, 3, 5), (3, 1, 2, 1), (1, 2, 0, 1), (2, 3, 0, 1), (6, 4, 2, 1), (4, 5, 0, 1), (5, 6, 0, 1), (7, 7, 1, 1), (8, 8, 0, 1)];
        assert_eq!(deliver(&gop, Some(5)), [0, 3, 6, 5, 7, 8]);
        assert_eq!(deliver(&gop, None), [0, 3, 1, 2, 6, 4, 5, 7, 8], "sin salto, todo");
        assert_eq!(deliver(&[(1, 0, 0, 1), (2, 1, 0, 1), (5, 2, 2, 1)], Some(4)), [1, 5], "la primera tras el salto, siempre");
        assert!(!disposable_h264(&slice(1, 1), 4) && !disposable_h264(&slice(0, 5), 4) && !disposable_h264(&slice(0, 6), 4), "referencia, IDR o sin cortes");
        assert!(!disposable_h264(&[0, 0, 0, 9, 1], 4) && !disposable_h264(&[], 4) && !disposable_h264(&slice(0, 1), 3), "lo que no se entiende se entrega");
        assert!(disposable_h264(&[0, 2, 0x01, 0x88], 2), "prefijo de 2 bytes");
        let two = [slice(0, 1).to_vec(), slice(2, 1).to_vec()].concat();
        assert!(!disposable_h264(&two, 4), "dos cortes, uno de referencia");
    }
}
