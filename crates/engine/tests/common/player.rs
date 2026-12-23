//! Reproductor de las pruebas del motor (WPT de medios): hace de navegador y de proceso de
//! medios para los `<audio>` y `<video>` de la pagina.
//!
//! No inventa nada del medio: duracion, dimensiones y pistas salen de los demultiplexores de
//! `rsm-media` (`fmp4` para MP4, `webm` para WebM, `mp3` para MPEG audio) sobre los bytes reales del recurso, y con
//! Media Source Extensions, de lo que la pagina anadio a su `MediaSource` (las muestras y lo que
//! quita, tal como llegan al reproductor de verdad). Lo simulado es solo decodificar (todo lo
//! que hay se da por decodificado al instante) y el reloj, que avanza con el reloj simulado de la
//! prueba (`Test::now`), asi que el resultado no depende de la maquina. El reproductor real se
//! prueba en `crates/browser/tests/media.rs` y `gpu.rs`, con sus procesos.

use rsm_engine::MediaUpdate;
use rsm_engine::host::{MediaCors, MseRequest};
use rsm_media::element::{Command, Update};
use rsm_media::shared::{CONTROL_LEN, Control, LocalBytes, SharedBytes};
use rsm_media::{TICKS, fmp4, webm};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

/// Lo que la pagina pidio al anfitrion para sus reproductores, en orden.
pub enum Call {
    Open { player: u32, url: String, cors: MediaCors },
    OpenMse { player: u32 },
    Source { player: u32, request: MseRequest },
    Command { player: u32, command: Command },
    Close { player: u32 },
}

/// Da los bytes de una URL y si la respuesta es opaca.
pub type Fetch<'a> = dyn FnMut(&str, MediaCors) -> Option<(Vec<u8>, bool)> + 'a;

/// El bloque de control, compartido entre el reproductor (que escribe el reloj) y el motor.
struct Mem(Arc<LocalBytes>);

impl SharedBytes for Mem {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn read(&self, offset: usize, dst: &mut [u8]) -> bool {
        self.0.read(offset, dst)
    }
    fn write(&self, offset: usize, src: &[u8]) -> bool {
        self.0.write(offset, src)
    }
    fn load_u32(&self, offset: usize) -> u32 {
        self.0.load_u32(offset)
    }
    fn load_u64(&self, offset: usize) -> u64 {
        self.0.load_u64(offset)
    }
    fn store_u32(&self, offset: usize, v: u32) {
        self.0.store_u32(offset, v)
    }
    fn store_u64(&self, offset: usize, v: u64) {
        self.0.store_u64(offset, v)
    }
}

/// Metadatos de un archivo: duracion (100 ns), tamano y pistas.
struct Meta {
    duration: i64,
    width: u32,
    height: u32,
    audio: bool,
    video: bool,
}

/// MP4 (su `moov`) o WebM, con los demultiplexores de `rsm-media`. `None`: no se entiende.
#[allow(clippy::ptr_arg)]
fn probe(bytes: &Vec<u8>) -> Option<Meta> {
    if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        let d = webm::Demuxer::open(bytes).ok()?;
        let video = d.tracks.iter().find(|t| t.kind == webm::TrackKind::Video);
        let audio = d.tracks.iter().any(|t| t.kind == webm::TrackKind::Audio);
        let duration = d.duration_ns.map_or(-1, |ns| (ns / 100) as i64);
        return Some(Meta { duration, width: video.map_or(0, |v| v.width), height: video.map_or(0, |v| v.height), audio, video: video.is_some() });
    }
    let mut p = fmp4::Parser::default();
    p.push(bytes);
    // El `moov` basta; lo que siga (un `mdat` sin `moof`) no hace falta.
    let init = match p.next(None) {
        Ok(Some(fmp4::Item::Init(i))) => i,
        // Ni WebM ni MP4: MPEG audio (MP3), si lo es.
        _ => {
            let m = rsm_media::mp3::probe(bytes)?;
            return Some(Meta { duration: rsm_media::to_ticks(m.duration), width: 0, height: 0, audio: true, video: false });
        }
    };
    let video = init.tracks.iter().find_map(|t| match t.codec {
        fmp4::Codec::Avc { width, height, .. } => Some((width, height)),
        _ => None,
    });
    let audio = init.tracks.iter().any(|t| !t.codec.is_video());
    let duration = init.duration.map_or(-1, rsm_media::to_ticks);
    Some(Meta { duration, width: video.map_or(0, |v| v.0), height: video.map_or(0, |v| v.1), audio, video: video.is_some() })
}

#[derive(Default)]
struct Player {
    control: Option<Arc<LocalBytes>>,
    mse: bool,
    /// Tramos con datos de cada pista (100 ns), y el fin declarado del medio.
    tracks: BTreeMap<u32, Vec<(i64, i64)>>,
    /// Archivo: todo disponible desde el principio.
    whole: Option<i64>,
    ended_stream: bool,
    duration: i64,
    playing: bool,
    looping: bool,
    rate: f64,
    clock: i64,
    last: Option<Instant>,
    seek: Option<(i64, u32)>,
    ready: u8,
    ended: bool,
    failed: bool,
}

impl Player {
    /// Fin de lo que hay de todas las pistas a partir de `t` (contiguo), o `t` si falta alguna.
    fn reach(&self, t: i64) -> i64 {
        if let Some(d) = self.whole {
            return d.max(t);
        }
        if self.tracks.is_empty() {
            return t;
        }
        self.tracks
            .values()
            .map(|r| {
                // Huecos de menos de un fotograma (cada muestra es un tramo) no cuentan. Y si en
                // `t` no hay nada, vale empezar por lo que llegue antes de medio segundo, como el
                // reproductor de verdad (un MP4 con fotogramas B empieza unas decimas despues).
                let mut end = t;
                let mut v: Vec<&(i64, i64)> = r.iter().collect();
                v.sort();
                for (s, e) in v {
                    let near = if end == t { TICKS / 2 } else { TICKS / 20 };
                    if *s <= end + near && *e > end {
                        end = *e;
                    }
                }
                end
            })
            .min()
            .unwrap_or(t)
    }

    fn end(&self) -> i64 {
        if self.duration > 0 { self.duration } else { self.reach(0) }
    }
}

#[derive(Default)]
pub struct Players {
    /// Cuenta un fotograma nuevo (sin imagen) cada vez que avanza el reloj de un video.
    pub frames: bool,
    players: BTreeMap<u32, Player>,
    /// Lo pedido desde la ultima apertura, para la vuelta siguiente: un reproductor de verdad no
    /// contesta en el mismo instante en que se abre (la pagina ve antes `loadstart`).
    later: Vec<Call>,
}

impl Players {
    /// Atiende lo que pidio la pagina y avanza los relojes hasta `now`. Devuelve las novedades
    /// para el motor. `fetch` da los bytes de una URL (y si la respuesta es opaca).
    /// Las muestras (inicio y fin) que tiene la pista `track` del `MediaSource`, ordenadas.
    pub fn samples(&self, track: u32) -> Vec<(i64, i64)> {
        let mut out: Vec<(i64, i64)> = self.players.values().filter_map(|p| p.tracks.get(&track)).flatten().copied().collect();
        out.sort_unstable();
        out
    }

    pub fn pump(&mut self, calls: Vec<Call>, now: Instant, fetch: &mut Fetch<'_>) -> Vec<(u32, MediaUpdate)> {
        let mut out = Vec::new();
        let mut now_calls = std::mem::take(&mut self.later);
        let mut calls = calls.into_iter();
        for c in calls.by_ref() {
            if matches!(c, Call::Open { .. } | Call::OpenMse { .. }) {
                self.later.push(c);
                break;
            }
            now_calls.push(c);
        }
        self.later.extend(calls);
        for c in now_calls {
            match c {
                Call::Open { player, url, cors } => {
                    let mut p = Player { rate: 1.0, ..Player::default() };
                    let mem = Arc::new(LocalBytes::new(CONTROL_LEN));
                    out.push((player, MediaUpdate::Control(Box::new(Mem(mem.clone())))));
                    p.control = Some(mem);
                    match fetch(&url, cors).and_then(|(b, opaque)| probe(&b).map(|m| (m, opaque))) {
                        Some((m, opaque)) => {
                            out.push((player, MediaUpdate::Origin { opaque }));
                            p.duration = m.duration;
                            p.whole = Some(m.duration.max(0));
                            p.ended_stream = true;
                            out.push((
                                player,
                                MediaUpdate::State(Update::Metadata {
                                    duration: m.duration,
                                    width: m.width,
                                    height: m.height,
                                    has_audio: m.audio,
                                    has_video: m.video,
                                    seekable: true,
                                }),
                            ));
                            out.push((player, MediaUpdate::State(Update::Buffered { ranges: vec![(0, m.duration.max(0))], done: true })));
                            p.ready = 4;
                            out.push((player, MediaUpdate::State(Update::Ready(4))));
                        }
                        None => {
                            p.failed = true;
                            out.push((player, MediaUpdate::State(Update::Error { code: 4, message: "formato no admitido".into() })));
                        }
                    }
                    p.last = Some(now);
                    self.players.insert(player, p);
                }
                Call::OpenMse { player } => {
                    let mut p = Player { rate: 1.0, mse: true, ..Player::default() };
                    let mem = Arc::new(LocalBytes::new(CONTROL_LEN));
                    out.push((player, MediaUpdate::Control(Box::new(Mem(mem.clone())))));
                    p.control = Some(mem);
                    p.last = Some(now);
                    self.players.insert(player, p);
                }
                Call::Source { player, request } => {
                    let Some(p) = self.players.get_mut(&player) else { continue };
                    match request {
                        MseRequest::Tracks(t) => {
                            for t in t {
                                p.tracks.entry(t.id).or_default();
                            }
                        }
                        MseRequest::Samples { track, samples, .. } => {
                            let r = p.tracks.entry(track).or_default();
                            for s in samples {
                                r.push((s.pts, s.pts + s.duration.max(1)));
                            }
                        }
                        MseRequest::Remove { track, start, end } => {
                            if let Some(r) = p.tracks.get_mut(&track) {
                                let mut kept = Vec::new();
                                for (s, e) in r.drain(..) {
                                    if e <= start || s >= end {
                                        kept.push((s, e));
                                    }
                                }
                                *r = kept;
                            }
                        }
                        MseRequest::Ended(e) => p.ended_stream = e,
                        MseRequest::Duration(d) => p.duration = if d.is_finite() { rsm_media::to_ticks(d) } else { -1 },
                        MseRequest::Buffered(_) | MseRequest::Error(..) | MseRequest::Gone => {}
                    }
                }
                Call::Command { player, command } => {
                    let Some(p) = self.players.get_mut(&player) else { continue };
                    match command {
                        Command::Play => p.playing = true,
                        Command::Pause { .. } => p.playing = false,
                        Command::Seek { ticks, seq } => {
                            (p.clock, p.seek, p.ended) = (ticks.max(0), Some((ticks.max(0), seq)), false);
                        }
                        Command::Rate(r) => p.rate = r,
                        Command::Loop(on) => p.looping = on,
                        Command::Volume(..) | Command::Visible(_) | Command::PreservesPitch(_) => {}
                    }
                    p.last = Some(now);
                }
                Call::Close { player } => {
                    self.players.remove(&player);
                }
            }
        }
        for (&id, p) in &mut self.players {
            if p.failed {
                continue;
            }
            let dt = p.last.map_or(0, |l| now.saturating_duration_since(l).as_nanos() as i64 / 100);
            p.last = Some(now);
            if let Some((at, seq)) = p.seek {
                let done = p.reach(at) > at || (p.ended_stream && at >= p.end());
                if !done {
                    continue;
                }
                p.seek = None;
                out.push((id, MediaUpdate::State(Update::Seeked { seq, ticks: at })));
            }
            let end = p.end();
            let finished = p.ended_stream && p.clock >= end && end >= 0;
            let enough = finished || p.reach(p.clock) > p.clock;
            if p.playing && enough && !finished {
                let step = (dt as f64 * p.rate) as i64;
                let limit = if p.ended_stream { end } else { p.reach(p.clock) };
                p.clock = (p.clock + step).min(limit.max(p.clock));
            }
            if p.ended_stream && p.clock >= end && end >= 0 && p.playing && !p.ended {
                if p.looping {
                    p.clock = 0;
                    out.push((id, MediaUpdate::State(Update::Looped)));
                } else {
                    p.ended = true;
                    out.push((id, MediaUpdate::State(Update::Ended)));
                }
            }
            // Sin datos no se pasa de HAVE_METADATA; a HAVE_CURRENT_DATA solo se vuelve al
            // quedarse sin ellos despues de tenerlos (como el reloj del navegador).
            let state = if enough { 4 } else { 2 };
            if p.mse && state != p.ready && (enough || p.ready >= 3) {
                p.ready = state;
                out.push((id, MediaUpdate::State(Update::Ready(state))));
            }
            if let Some(m) = &p.control {
                let control = Control(Mem(m.clone()));
                if self.frames && (control.frame_seq() == 0 || control.clock() != p.clock) {
                    control.bump_frame_seq();
                }
                control.set_clock(p.clock, p.playing && enough && !p.ended);
            }
        }
        out
    }
}
