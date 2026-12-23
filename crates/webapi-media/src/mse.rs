//! Media Source Extensions: `MediaSource`, `SourceBuffer` y `SourceBufferList`.
//!
//! Lo que la pagina anade se demultiplexa aqui (MP4 fragmentado con H.264 y AAC, o WebM con VP9
//! si el proceso de GPU lo decodifica; ver [`crate::mse_parse`]) y se decide aqui que muestras quedan (marcas de tiempo, ventana de anadido,
//! sustituciones y expulsion por cuota); del renderer solo salen las muestras al reproductor
//! del elemento ([`Host::media_source`]). Aqui se guardan sus tiempos y tamanos, no sus bytes.
//!
//! Simplificaciones: los eventos de cada `appendBuffer` y `remove` salen en una sola tarea; las
//! muestras de audio que cruzan la ventana de anadido se descartan enteras; todas las pistas
//! con datos se consideran activas.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::exc::dom_err;
use crate::host::{MseRequest, MseSample, MseTrackInfo};
use crate::mse_parse::{InitDesc, Kind, Parsed, StreamParser, TrackDesc};
use crate::obj::ObjData;
use rsm_dom::NodeId;
use rsm_js::{CallInfo, Rooted, Runtime, Value};
use rsm_media::fmp4::Frame;
use std::rc::Rc;

/// `SourceBuffer` por `MediaSource`.
const MAX_BUFFERS: usize = 4;
/// Cuota de un `SourceBuffer` con video y de uno solo de audio (como Chrome).
const VIDEO_QUOTA: usize = 150 << 20;
const AUDIO_QUOTA: usize = 12 << 20;
/// Lo que se respeta por detras del instante actual al expulsar.
const KEEP_BEHIND: f64 = 10.0;
/// Muestras recordadas por pista.
const MAX_FRAMES: usize = 1 << 20;
/// Bytes a partir de los que las muestras juntadas de una pista salen ya, sin esperar al final del
/// `appendBuffer`: el reproductor guarda los bytes de un envio hasta que llegan sus muestras, y
/// admite 64 MiB.
const BATCH_BYTES: usize = 4 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Closed,
    Open,
    Ended,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            State::Closed => "closed",
            State::Open => "open",
            State::Ended => "ended",
        }
    }
}

/// Enganche de `URL.createObjectURL`: el estado es el de un `MediaSource`.
#[doc(hidden)] // interno de rsm-webapi
pub fn is_media_source(o: &ObjData) -> bool {
    o.area::<MsData>().is_some()
}

/// Enganche de `transplant`: un `MediaSource` adjunto cita su elemento.
pub(crate) fn cites_node(o: &ObjData, cites: &dyn Fn(&NodeId) -> bool) -> bool {
    o.area::<MsData>().is_some_and(|m| m.media.as_ref().is_some_and(cites))
}

/// `sourceBuffers` o `activeSourceBuffers` (indices como propiedades propias).
pub(crate) struct SbListData {
    source: u64,
}

/// A quien van las ordenes de un `MediaSource`: a un elemento de esta ventana o, en un worker, al
/// de su ventana por el numero del handle.
#[derive(Clone, Copy)]
pub(crate) enum Sink {
    Element(NodeId),
    Handle(u64),
}

fn sink_of(m: &mut MsData) -> Option<Sink> {
    m.media.map(Sink::Element).or_else(|| m.attached.then_some(Sink::Handle(m.handle)))
}

pub(crate) struct MsData {
    state: State,
    duration: f64,
    /// Elemento al que esta adjunto.
    media: Option<NodeId>,
    /// `SourceBuffer` (sus datos de objeto), en orden.
    buffers: Vec<u64>,
    /// Las pistas ya se enviaron al reproductor.
    sent_tracks: bool,
    next_track: u32,
    live: Option<(f64, f64)>,
    /// En un worker: el numero de su `MediaSourceHandle` (0 si no se ha pedido), si la ventana
    /// lo tiene adjunto y el instante del elemento que dijo por ultima vez.
    pub(crate) handle: u64,
    attached: bool,
    pub(crate) time: f64,
}

/// Tiempo, duracion y tamano de una muestra guardada, en segundos.
#[derive(Clone, Copy, Debug)]
struct Meta {
    pts: f64,
    end: f64,
    key: bool,
    size: usize,
}

struct TrackState {
    /// Numero de la pista en el segmento de inicializacion.
    file: u32,
    /// Numero de flujo para el reproductor (unico en el `MediaSource`).
    id: u32,
    info: MseTrackInfo,
    timescale: u32,
    /// Ordenadas por `pts`.
    frames: Vec<Meta>,
    /// Hace falta un fotograma clave antes de aceptar mas (tras descartar alguno).
    need_key: bool,
    /// Del grupo de muestras en curso (las seguidas en tiempo de decodificacion): la ultima
    /// decodificacion, la duracion mayor y hasta donde llega lo que presenta. `None` al empezar
    /// uno.
    last_dts: Option<f64>,
    max_duration: f64,
    highest_end: Option<f64>,
}

impl TrackState {
    fn new_group(&mut self) {
        (self.last_dts, self.max_duration, self.highest_end) = (None, 0.0, None);
        self.need_key = true;
    }
}

pub(crate) struct SbData {
    source: u64,
    removed: bool,
    sequence: bool,
    updating: bool,
    /// El `appendBuffer` en curso ya anuncio `updatestart`.
    started: bool,
    /// Sube con cada `abort()`: la tarea de un anadido anterior ya no hace nada.
    generation: u32,
    timestamp_offset: f64,
    window_start: f64,
    window_end: f64,
    parser: StreamParser,
    init: Option<InitDesc>,
    tracks: Vec<TrackState>,
    /// Modo `sequence`: donde empieza el grupo que viene (`timestampOffset` se ajusta con su
    /// primera muestra).
    group_start: Option<f64>,
    /// Fin de lo anadido por el grupo en curso.
    group_end: f64,
    bytes: usize,
    /// Datos de `appendBuffer` aun sin procesar.
    queued: Vec<u8>,
    removing: bool,
    /// Ya tuvo segmento de inicializacion: esta en `activeSourceBuffers`.
    active: bool,
}

impl SbData {
    /// Lo que sigue no continua lo anadido: otro grupo, desde un fotograma clave.
    fn reset_parser(&mut self) {
        self.parser.reset();
        self.tracks.iter_mut().for_each(TrackState::new_group);
        if self.sequence {
            self.group_start = Some(self.group_end);
        }
    }
}

fn ms_data<R>(cx: &Cx, d: u64, f: impl FnOnce(&mut MsData) -> R) -> Option<R> {
    cx.s.borrow_mut().objs.get_mut(d).and_then(ObjData::area_mut::<MsData>).map(f)
}

fn sb_data<R>(cx: &Cx, d: u64, f: impl FnOnce(&mut SbData) -> R) -> Option<R> {
    cx.s.borrow_mut().objs.get_mut(d).and_then(ObjData::area_mut::<SbData>).map(f)
}

fn this_ms(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    match cx.obj_data(rt, call.this) {
        Some(d) if ms_data(cx, d, |_| ()).is_some() => Ok(d),
        _ => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

fn this_sb(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    match cx.obj_data(rt, call.this) {
        Some(d) if sb_data(cx, d, |_| ()).is_some() => Ok(d),
        _ => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

/// Codecs de un tipo MIME que MSE acepta aqui: MP4 con H.264, HEVC, AAC, Opus, FLAC y VP9, y
/// WebM con Opus y VP9. VP9 solo si el proceso de GPU decodifica ese perfil (por software solo se
/// decodifica lo que el hardware no puede, y hasta 1080p: no se anuncia lo que no se puede
/// mantener).
pub(crate) fn supported(cx: &Cx, mime: &str) -> bool {
    if Kind::of(mime) == Kind::WebM {
        return cx.with_host(|h, _| h.mse_webm(mime));
    }
    let lower = mime.trim().to_ascii_lowercase();
    // MP3 y AAC sueltos, sin parametros (como Chrome, que con `codecs` dice que no). MP3 lo
    // decodifica el propio; AAC, el del sistema.
    match lower.as_str() {
        "audio/mpeg" => return true,
        "audio/aac" => return !cx.with_host(|h, _| h.can_play_type("audio/aac")).is_empty(),
        _ => {}
    }
    let mut parts = lower.split(';');
    let essence = parts.next().unwrap_or("").trim();
    if essence != "video/mp4" && essence != "audio/mp4" {
        return false;
    }
    let codecs: Vec<String> = parts
        .filter_map(|p| p.trim().strip_prefix("codecs=").map(|c| c.trim_matches(|c| c == '"' || c == '\'' || c == ' ').to_string()))
        .flat_map(|c| c.split(',').map(|x| x.trim().to_string()).collect::<Vec<_>>())
        .filter(|c| !c.is_empty())
        .collect();
    // Los que decodifican los decodificadores propios: Opus y FLAC siempre; VP9, como en WebM.
    let own = |c: &str| match c {
        "opus" | "flac" => true,
        c => essence == "video/mp4" && c.starts_with("vp09.") && cx.with_host(|h, _| h.mse_webm(&format!("video/webm; codecs=\"{c}\""))),
    };
    let ours = |c: &str| {
        // HEVC solo si lo decodifica el proceso de GPU: lo dice `canPlayType` mas abajo.
        let video = ["avc1", "avc3", "hev1", "hvc1"].iter().any(|v| c == *v || c.strip_prefix(v).is_some_and(|r| r.starts_with('.')));
        // `mp4a` y `mp4a.40` sueltos no dicen que perfil de AAC es: no son un codec valido.
        let audio = matches!(c, "mp4a.40.2" | "mp4a.40.5" | "mp4a.40.29" | "mp4a.67");
        (video && essence == "video/mp4") || audio
    };
    // Sin `codecs` no se sabe que hay dentro: Chrome dice que no.
    if codecs.is_empty() {
        return false;
    }
    let mut system = Vec::new();
    for c in &codecs {
        if ours(c) {
            system.push(c.as_str());
        } else if !own(c) {
            return false;
        }
    }
    // Y que el sistema decodifique de verdad los que son suyos.
    if system.is_empty() {
        return true;
    }
    let probe = format!("{essence}; codecs=\"{}\"", system.join(","));
    !cx.with_host(|h, _| h.can_play_type(&probe)).is_empty()
}

fn tracks_of(cx: &Cx, d: u64) -> Vec<u64> {
    ms_data(cx, d, |m| m.buffers.clone()).unwrap_or_default()
}

/// Los de `activeSourceBuffers`: los que ya tienen pistas, en el orden de `sourceBuffers`.
fn active_of(cx: &Cx, d: u64) -> Vec<u64> {
    tracks_of(cx, d).into_iter().filter(|b| sb_data(cx, *b, |x| x.active).unwrap_or(false)).collect()
}

/// Encola `name` en la lista `slot` (`list` o `active`) de un `MediaSource`.
fn fire_list(cx: &Cx, rt: &mut Runtime, ms: Value, slot: &str, name: &'static [&'static str]) -> Res<()> {
    let l = cx.slot_get(rt, ms, slot)?;
    if l.is_object() {
        queue_fire(cx, rt, l, name);
    }
    Ok(())
}

/// Error si el `MediaSource` no esta abierto (`what`: la operacion, para el mensaje).
fn need_open(cx: &Cx, rt: &mut Runtime, d: u64, what: &str) -> Res<()> {
    if ms_data(cx, d, |m| m.state).unwrap_or(State::Closed) == State::Open {
        return Ok(());
    }
    Err(dom_err(cx, rt, "InvalidStateError", &format!("Failed to execute '{what}' on 'MediaSource': The MediaSource's readyState is not 'open'.")))
}

/// Un cambio en un `MediaSource` terminado lo vuelve a abrir.
fn reopen_of(cx: &Cx, rt: &mut Runtime, sb: Value, d: u64) -> Res<()> {
    let ms = ms_value_of(cx, rt, sb)?;
    reopen(cx, rt, ms, d);
    Ok(())
}

/// Tramos de una pista: muestras seguidas (con una tolerancia de media muestra) se unen.
fn track_ranges(t: &TrackState) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    for f in &t.frames {
        // Como Chrome: un hueco de hasta una muestra no parte el tramo.
        let fudge = (f.end - f.pts).max(0.0) + 1e-6;
        match out.last_mut() {
            Some(l) if f.pts <= l.1 + fudge => l.1 = l.1.max(f.end),
            _ => out.push((f.pts, f.end)),
        }
    }
    out
}

fn intersect(a: &[(f64, f64)], b: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let (s, e) = (a[i].0.max(b[j].0), a[i].1.min(b[j].1));
        if s < e {
            out.push((s, e));
        }
        if a[i].1 < b[j].1 { i += 1 } else { j += 1 }
    }
    out
}

/// `buffered` de un `SourceBuffer`: la interseccion de sus pistas. `ended`: la ultima se
/// alarga hasta el final de todas.
fn sb_ranges(b: &SbData, ended: bool) -> Vec<(f64, f64)> {
    let lists: Vec<Vec<(f64, f64)>> = b.tracks.iter().map(track_ranges).collect();
    let Some(first) = lists.first() else { return Vec::new() };
    let end = lists.iter().filter_map(|l| l.last().map(|r| r.1)).fold(0.0f64, f64::max);
    let mut out = first.clone();
    for l in &lists[1..] {
        let mut l = l.clone();
        if ended && let Some(last) = l.last_mut() {
            last.1 = end;
        }
        if ended && let Some(last) = out.last_mut() {
            last.1 = end;
        }
        out = intersect(&out, &l);
    }
    out
}

fn ms_ranges(cx: &Cx, d: u64) -> Vec<(f64, f64)> {
    let ended = ms_data(cx, d, |m| m.state == State::Ended).unwrap_or(false);
    let lists: Vec<Vec<(f64, f64)>> = tracks_of(cx, d).into_iter().map(|b| sb_data(cx, b, |x| sb_ranges(x, ended)).unwrap_or_default()).collect();
    let end = lists.iter().filter_map(|l| l.last().map(|r| r.1)).fold(0.0f64, f64::max);
    let mut out: Option<Vec<(f64, f64)>> = None;
    for mut r in lists {
        if ended && let Some(last) = r.last_mut() {
            last.1 = end;
        }
        out = Some(match out {
            None => r,
            Some(o) => intersect(&o, &r),
        });
    }
    out.unwrap_or_default()
}

fn send(cx: &Cx, to: Option<Sink>, r: MseRequest) {
    if to.is_some() {
        crate::pace::spend(cx, &r);
    }
    match to {
        Some(Sink::Element(n)) => cx.with_host(|h, d| h.media_source(d, n, r)),
        Some(Sink::Handle(h)) => crate::remote::send(cx, h, r),
        None => {}
    }
}

/// El tramo vivo de un `MediaSource` de un worker lo tiene que saber su ventana.
fn report_live(cx: &Cx, d: u64) {
    if let Some(Some((Some(Sink::Handle(h)), live))) = ms_data(cx, d, |m| Some((sink_of(m), m.live))) {
        crate::remote::send_live(cx, h, live);
    }
}

/// Avisa al elemento de lo que hay ahora.
fn report_buffered(cx: &Cx, d: u64) {
    let media = ms_data(cx, d, sink_of).flatten();
    send(cx, media, MseRequest::Buffered(ms_ranges(cx, d)));
}

fn queue_fire(cx: &Cx, rt: &mut Runtime, target: Value, names: &'static [&'static str]) {
    let r = rt.root(target);
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let t = r.get(rt);
            for n in names {
                crate::events::fire_at(cx, rt, t, n, false, false)?;
            }
            Ok(())
        }),
    );
}

/// El valor JS de un objeto guardado en una ranura de su `MediaSource`.
fn sb_value(cx: &Cx, rt: &mut Runtime, ms: Value, b: u64) -> Res<Value> {
    cx.slot_get(rt, ms, &format!("sb{b}"))
}

fn ms_value_of(cx: &Cx, rt: &mut Runtime, sb: Value) -> Res<Value> {
    cx.slot_get(rt, sb, "ms")
}

/// Si ya tienen pistas todos los `SourceBuffer`, se las pasa al reproductor (o de nuevo si
/// alguna cambio).
fn maybe_send_tracks(cx: &Cx, d: u64, changed: bool) {
    let buffers = tracks_of(cx, d);
    let mut all = Vec::new();
    for b in &buffers {
        let Some(t) = sb_data(cx, *b, |x| x.init.is_some().then(|| x.tracks.iter().map(|t| t.info.clone()).collect::<Vec<_>>())).flatten() else { return };
        all.extend(t);
    }
    if all.is_empty() {
        return;
    }
    let (media, first) = ms_data(cx, d, |m| (sink_of(m), !std::mem::replace(&mut m.sent_tracks, true))).unwrap_or((None, false));
    if first {
        // La duracion antes que las pistas: con ellas el elemento pasa a tener metadatos.
        let duration = ms_data(cx, d, |m| m.duration).unwrap_or(f64::NAN);
        send(cx, media, MseRequest::Duration(if duration.is_nan() { f64::INFINITY } else { duration }));
    }
    if first || changed {
        send(cx, media, MseRequest::Tracks(all));
    }
}

/// Primer segmento de inicializacion de un `SourceBuffer`, o uno nuevo.
fn take_init(cx: &Cx, d: u64, b: u64, init: InitDesc) -> Result<bool, &'static str> {
    let mut next = ms_data(cx, d, |m| m.next_track).unwrap_or(1);
    let r = sb_data(cx, b, |x| {
        let mut changed = false;
        if let Some(old) = &x.init {
            // Mismas pistas (en numero y clase): solo puede cambiar su configuracion.
            if old.tracks.len() != init.tracks.len() || old.tracks.iter().zip(&init.tracks).any(|(a, b)| a.video != b.video) {
                return Err("las pistas cambiaron entre segmentos de inicializacion");
            }
            for (t, n) in x.tracks.iter_mut().zip(&init.tracks) {
                let info = info_of(t.id, n);
                if info != t.info {
                    t.info = info;
                    changed = true;
                }
                (t.file, t.timescale) = (n.id, n.timescale);
            }
        } else {
            for t in &init.tracks {
                x.tracks.push(TrackState {
                    file: t.id,
                    id: next,
                    info: info_of(next, t),
                    timescale: t.timescale,
                    frames: Vec::new(),
                    need_key: true,
                    last_dts: None,
                    max_duration: 0.0,
                    highest_end: None,
                });
                next += 1;
            }
        }
        x.init = Some(init.clone());
        // Todas sus pistas cuentan como activas (seleccionadas o habilitadas).
        let became = !std::mem::replace(&mut x.active, true);
        Ok((changed, became))
    });
    let (changed, became) = match r {
        Some(Ok(c)) => c,
        Some(Err(e)) => return Err(e),
        None => return Ok(false),
    };
    ms_data(cx, d, |m| {
        m.next_track = next;
        if m.duration.is_nan() {
            m.duration = init.duration.filter(|x| x.is_finite() && *x > 0.0).unwrap_or(f64::INFINITY);
        }
    });
    maybe_send_tracks(cx, d, changed);
    Ok(became)
}

fn info_of(id: u32, t: &TrackDesc) -> MseTrackInfo {
    MseTrackInfo { id, video: t.video, codec: t.codec, a: t.a, b: t.b, config: t.config.clone(), par: t.par }
}

/// Al tic mas cercano: las marcas se suman en coma flotante, y el fin de una muestra no puede
/// pisar por un error de redondeo el principio de la siguiente (se llevaria su fotograma clave).
fn ticks(s: f64) -> i64 {
    rsm_media::to_ticks(s.max(0.0) + 0.5 / rsm_media::TICKS as f64)
}

/// Muestras de una pista aun sin mandar al reproductor.
#[derive(Default)]
struct Batch {
    /// Tramos de lo que habia que las nuevas sustituyen.
    spans: Vec<(f64, f64)>,
    meta: Vec<Meta>,
    samples: Vec<MseSample>,
    data: Vec<u8>,
}

impl Batch {
    /// Sustituye en la pista y en el reproductor. Devuelve los bytes que se liberan.
    fn flush(&mut self, t: &mut TrackState, out: &mut Vec<MseRequest>) -> usize {
        if self.samples.is_empty() {
            return 0;
        }
        let mut freed = 0;
        for (start, end) in self.spans.drain(..) {
            freed += remove_meta(t, start, end);
            out.push(MseRequest::Remove { track: t.id, start: ticks(start), end: ticks(end) });
        }
        for m in self.meta.drain(..) {
            let at = t.frames.partition_point(|g| g.pts <= m.pts);
            if t.frames.len() < MAX_FRAMES {
                t.frames.insert(at, m);
            }
        }
        out.push(MseRequest::Samples { track: t.id, samples: std::mem::take(&mut self.samples), data: std::mem::take(&mut self.data) });
        freed
    }
}

/// Sustituye y manda lo que quede sin mandar de un `appendBuffer`.
fn flush_batches(cx: &Cx, d: u64, b: u64, batches: &mut Vec<Batch>) {
    let mut out: Vec<MseRequest> = Vec::new();
    sb_data(cx, b, |x| {
        for (t, batch) in x.tracks.iter_mut().zip(batches.iter_mut()) {
            x.bytes = x.bytes.saturating_sub(batch.flush(t, &mut out));
        }
    });
    batches.clear();
    let media = ms_data(cx, d, sink_of).flatten();
    for r in out {
        send(cx, media, r);
    }
}

/// Procesa las muestras de un segmento de medios como el algoritmo de la especificacion: marcas
/// de tiempo, grupos de muestras seguidas, ventana de anadido y sustitucion de lo que habia.
/// Devuelve el fin de lo anadido.
///
/// Las muestras se juntan en `batches`, una tanda por pista para todos los fragmentos del
/// `appendBuffer`: un segmento de muchos fragmentos no cuesta un mensaje por cada uno. Salen
/// antes si empieza otro grupo o pasan de [`BATCH_BYTES`]; el resto, con [`flush_batches`].
fn take_media(cx: &Cx, d: u64, b: u64, frames: Vec<Frame>, data: &[u8], batches: &mut Vec<Batch>) -> Result<f64, &'static str> {
    let media = ms_data(cx, d, sink_of).flatten();
    let mut out: Vec<MseRequest> = Vec::new();
    let mut highest = 0.0f64;
    sb_data(cx, b, |x| {
        batches.resize_with(x.tracks.len(), Batch::default);
        // Sin marcas de tiempo cada muestra empieza donde acaba la anterior, que es lo que
        // lleva `timestampOffset` (tambien por las que la ventana descarta, como Chrome).
        let generate = x.parser.kind().generates_timestamps();
        for (n, f) in frames.iter().enumerate() {
            let Some(i) = x.tracks.iter().position(|t| t.file == f.track) else { continue };
            let scale = f64::from(x.tracks[i].timescale);
            let (raw_pts, raw_dts) = (f.pts as f64 / scale, f.dts as f64 / scale);
            let duration = f.duration as f64 / scale;
            let (pts, dts) = loop {
                if x.sequence
                    && let Some(start) = x.group_start.take()
                {
                    // El principio del grupo es para lo primero que se presente, de cualquier
                    // pista: el analizador las da una detras de otra, no entrelazadas.
                    let first = frames[n..].iter().filter_map(|g| x.tracks.iter().find(|t| t.file == g.track).map(|t| g.pts as f64 / f64::from(t.timescale)));
                    (x.timestamp_offset, x.group_end) = (start - first.fold(raw_pts, f64::min), start);
                    x.tracks.iter_mut().for_each(|t| t.need_key = true);
                }
                let (pts, dts) = (raw_pts + x.timestamp_offset, raw_dts + x.timestamp_offset);
                let t = &x.tracks[i];
                // Atras o con un hueco de mas de dos muestras (como Chrome, de las mayores del
                // grupo): empieza otro grupo, en todas las pistas.
                if generate || t.last_dts.is_none_or(|l| dts >= l && dts - l <= 2.0 * t.max_duration.max(duration) + 1e-6) {
                    break (pts, dts);
                }
                if x.sequence {
                    x.group_start = Some(x.group_end);
                } else {
                    x.group_end = pts;
                }
                for (t, batch) in x.tracks.iter_mut().zip(batches.iter_mut()) {
                    x.bytes = x.bytes.saturating_sub(batch.flush(t, &mut out));
                    t.new_group();
                }
            };
            let (end, ws, we) = (pts + duration, x.window_start, x.window_end);
            if generate {
                x.timestamp_offset = end;
            }
            let (t, batch) = (&mut x.tracks[i], &mut batches[i]);
            if pts < ws || end > we || pts < 0.0 {
                t.need_key = true;
                continue;
            }
            if t.need_key && !f.key {
                continue;
            }
            t.need_key = false;
            // Sustituye lo que habia desde donde llegaba el grupo. Una muestra que se presenta
            // antes de eso (un fotograma B tras el P del que depende) no quita nada.
            let from = match t.highest_end {
                None => Some(pts),
                Some(h) => (ticks(h) <= ticks(pts)).then_some(h),
            };
            if let Some(from) = from.filter(|from| ticks(end) > ticks(*from)) {
                match batch.spans.last_mut() {
                    Some(span) if ticks(from) <= ticks(span.1) => span.1 = span.1.max(end),
                    _ => batch.spans.push((from, end)),
                }
            }
            batch.meta.push(Meta { pts, end, key: f.key, size: f.size });
            batch.data.extend_from_slice(&data[f.offset..f.offset + f.size]);
            // Al reproductor, en orden de decodificacion (el del segmento).
            batch.samples.push(MseSample {
                pts: ticks(pts),
                dts: rsm_media::to_ticks(dts),
                duration: ticks(end) - ticks(pts),
                size: f.size as u32,
                key: f.key,
                discard: rsm_media::to_ticks(f.discard as f64 / scale),
            });
            x.bytes += f.size;
            (t.last_dts, t.max_duration) = (Some(dts), t.max_duration.max(duration));
            t.highest_end = Some(t.highest_end.map_or(end, |h| h.max(end)));
            x.group_end = x.group_end.max(end);
            highest = highest.max(end);
            if batch.data.len() >= BATCH_BYTES {
                x.bytes = x.bytes.saturating_sub(batch.flush(t, &mut out));
            }
        }
    })
    .ok_or("SourceBuffer desaparecido")?;
    for r in out {
        send(cx, media, r);
    }
    Ok(highest)
}

/// Quita de una pista lo que se presenta en [start, end) y lo que depende de ello hasta el
/// siguiente fotograma clave. Devuelve los bytes liberados.
fn remove_meta(t: &mut TrackState, start: f64, end: f64) -> usize {
    cut_frames(&mut t.frames, ticks(start), ticks(end))
}

/// [`remove_meta`] sobre las muestras, ordenadas por `pts` y con los instantes en tics, como quita
/// el reproductor. Solo recorre desde la primera que puede caer: anadir por el final no toca nada.
fn cut_frames(frames: &mut Vec<Meta>, start: i64, end: i64) -> usize {
    let from = frames.partition_point(|f| ticks(f.pts) < start);
    if from == frames.len() {
        return 0;
    }
    let mut freed = 0;
    let mut cut = false;
    for f in frames.split_off(from) {
        let pts = ticks(f.pts);
        if pts < end {
            cut = true;
            freed += f.size;
            continue;
        }
        if cut && !f.key {
            freed += f.size;
            continue;
        }
        cut = false;
        frames.push(f);
    }
    freed
}

/// Expulsa por cuota lo mas antiguo (por detras del instante actual) hasta que quepan `need`
/// bytes. `false` si no cabe.
fn evict(cx: &Cx, d: u64, b: u64, need: usize) -> bool {
    let media = ms_data(cx, d, sink_of).flatten();
    let now = match media {
        Some(Sink::Element(n)) => cx.with_host(|h, doc| h.media_state(doc, n)).map_or(0.0, |s| s.current_time),
        Some(Sink::Handle(_)) => ms_data(cx, d, |m| m.time).unwrap_or(0.0),
        None => 0.0,
    };
    let mut out = Vec::new();
    let ok = sb_data(cx, b, |x| {
        let quota = if x.tracks.iter().any(|t| t.info.video) { VIDEO_QUOTA } else { AUDIO_QUOTA };
        if x.bytes + need <= quota {
            return true;
        }
        let limit = now - KEEP_BEHIND;
        // Hasta donde quitar: el primer fotograma clave tras liberar lo suficiente, sin pasar
        // del limite.
        let mut cut_at = None;
        for t in &x.tracks {
            let mut freed = 0;
            for f in &t.frames {
                if (f.pts >= limit || x.bytes - freed + need <= quota) && (f.key || !t.info.video) {
                    cut_at = Some(cut_at.map_or(f.pts, |c: f64| c.max(f.pts)));
                    break;
                }
                freed += f.size;
            }
        }
        let Some(cut) = cut_at.filter(|c| *c > 0.0).map(|c| c.min(limit.max(0.0))) else { return x.bytes + need <= quota };
        for t in &mut x.tracks {
            let freed = remove_meta(t, f64::NEG_INFINITY, cut);
            x.bytes -= freed.min(x.bytes);
            out.push(MseRequest::Remove { track: t.id, start: 0, end: ticks(cut) });
        }
        x.bytes + need <= quota
    })
    .unwrap_or(false);
    for r in out {
        send(cx, media, r);
    }
    ok
}

/// Los sucesos de abortar el `appendBuffer` en curso. El `updatestart` que `appendBuffer` dejo
/// en cola sale aunque se aborte antes de que empiece.
fn queue_aborted(cx: &Cx, rt: &mut Runtime, sb: Value, started: bool) {
    queue_fire(cx, rt, sb, if started { &["abort", "updateend"] } else { &["updatestart", "abort", "updateend"] });
}

/// Ejecuta un `appendBuffer` en su tarea.
fn run_append(cx: &Cx, rt: &mut Runtime, sb: Value, b: u64, generation: u32) -> Res<()> {
    let Some((removed, gen_now, data)) = sb_data(cx, b, |x| (x.removed, x.generation, std::mem::take(&mut x.queued))) else { return Ok(()) };
    if removed || gen_now != generation {
        return Ok(());
    }
    let d = sb_data(cx, b, |x| x.source).unwrap_or(0);
    sb_data(cx, b, |x| x.started = true);
    crate::events::fire_at(cx, rt, sb, "updatestart", false, false)?;
    // Su oyente pudo abortarlo.
    if sb_data(cx, b, |x| x.removed || x.generation != generation).unwrap_or(true) {
        return Ok(());
    }
    sb_data(cx, b, |x| x.parser.push(&data));
    let mut failure: Option<&'static str> = None;
    let mut highest = 0.0f64;
    let mut batches: Vec<Batch> = Vec::new();
    loop {
        let item = {
            let mut s = cx.s.borrow_mut();
            match s.objs.get_mut(b).and_then(ObjData::area_mut::<SbData>) {
                Some(x) => x.parser.next(),
                _ => Ok(None),
            }
        };
        match item {
            Ok(None) => break,
            Ok(Some(Parsed::Init(i))) => {
                // Lo anterior va con su configuracion, y antes de los sucesos de la inicializacion.
                flush_batches(cx, d, b, &mut batches);
                match take_init(cx, d, b, i) {
                    Ok(false) => {}
                    // Pasa a `activeSourceBuffers`.
                    Ok(true) => {
                        sb_data(cx, b, |x| x.active = true);
                        let ms = ms_value_of(cx, rt, sb)?;
                        refresh_lists(cx, rt, ms, d, tracks_of(cx, d).len())?;
                        fire_list(cx, rt, ms, "active", &["addsourcebuffer"])?;
                    }
                    Err(e) => {
                        failure = Some(e);
                        break;
                    }
                }
            }
            Ok(Some(Parsed::Media { frames, data })) => match take_media(cx, d, b, frames, &data, &mut batches) {
                Ok(h) => highest = highest.max(h),
                Err(e) => {
                    failure = Some(e);
                    break;
                }
            },
            Err(e) => {
                failure = Some(e);
                break;
            }
        }
    }
    // Tambien tras un error: lo anterior a el se ha anadido.
    flush_batches(cx, d, b, &mut batches);
    sb_data(cx, b, |x| x.updating = false);
    if let Some(why) = failure {
        // Error de anadido: se descarta lo pendiente y el medio termina con error de decodificacion.
        cx.console(crate::host::ConsoleLevel::Warn, &format!("MediaSource: no se pudo usar lo anadido al SourceBuffer: {why}"));
        sb_data(cx, b, |x| x.reset_parser());
        crate::events::fire_at(cx, rt, sb, "error", false, false)?;
        crate::events::fire_at(cx, rt, sb, "updateend", false, false)?;
        let ms = ms_value_of(cx, rt, sb)?;
        end_of_stream(cx, rt, ms, d, Some((3, why.to_string())))?;
        return Ok(());
    }
    // La duracion crece si lo anadido pasa de ella.
    let grew = ms_data(cx, d, |m| {
        if m.duration.is_finite() && highest > m.duration {
            m.duration = highest;
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    if grew {
        let media = ms_data(cx, d, sink_of).flatten();
        send(cx, media, MseRequest::Duration(highest));
    }
    report_buffered(cx, d);
    crate::events::fire_at(cx, rt, sb, "update", false, false)?;
    crate::events::fire_at(cx, rt, sb, "updateend", false, false)?;
    Ok(())
}

fn end_of_stream(cx: &Cx, rt: &mut Runtime, ms: Value, d: u64, error: Option<(u8, String)>) -> Res<()> {
    let (media, changed) = ms_data(cx, d, |m| (sink_of(m), std::mem::replace(&mut m.state, State::Ended) != State::Ended)).unwrap_or((None, false));
    match error {
        Some((code, why)) => send(cx, media, MseRequest::Error(code, why)),
        None => {
            // Sin error: la duracion pasa a ser el final de lo que hay.
            let end = ms_ranges(cx, d).last().map_or(0.0, |r| r.1);
            let longer = ms_data(cx, d, |m| {
                let c = (m.duration - end).abs() > 1e-6;
                m.duration = end;
                c
            })
            .unwrap_or(false);
            if longer {
                send(cx, media, MseRequest::Duration(end));
            }
            send(cx, media, MseRequest::Ended(true));
            report_buffered(cx, d);
        }
    }
    if changed {
        crate::events::fire_at(cx, rt, ms, "sourceended", false, false)?;
    }
    Ok(())
}

/// Un `appendBuffer` o `remove` en un `MediaSource` terminado lo vuelve a abrir.
fn reopen(cx: &Cx, rt: &mut Runtime, ms: Value, d: u64) {
    let (was, media) = ms_data(cx, d, |m| (std::mem::replace(&mut m.state, State::Open), sink_of(m))).unwrap_or((State::Closed, None));
    if was == State::Ended {
        send(cx, media, MseRequest::Ended(false));
        queue_fire(cx, rt, ms, &["sourceopen"]);
    }
}

/// Vuelve a poner los indices de las dos listas de un `MediaSource` (`old`: cuantos habia).
fn refresh_lists(cx: &Cx, rt: &mut Runtime, ms: Value, d: u64, old: usize) -> Res<()> {
    for slot in ["list", "active"] {
        let buffers = if slot == "active" { active_of(cx, d) } else { tracks_of(cx, d) };
        let l = cx.slot_get(rt, ms, slot)?;
        if !l.is_object() {
            continue;
        }
        for i in 0..old {
            let _ = rt.delete_property(l, &i.to_string());
        }
        for (i, b) in buffers.iter().enumerate() {
            let v = sb_value(cx, rt, ms, *b)?;
            rt.define_property(l, &i.to_string(), v, false).map_err(|e| e.value)?;
        }
    }
    Ok(())
}

/// Lo comun a `appendBuffer` y `remove`: que se pueda.
fn check_open(cx: &Cx, rt: &mut Runtime, b: u64, what: &str) -> Res<(u64, Value)> {
    let (removed, updating, d) = sb_data(cx, b, |x| (x.removed, x.updating, x.source)).unwrap_or((true, false, 0));
    if removed {
        return Err(dom_err(
            cx,
            rt,
            "InvalidStateError",
            &format!("Failed to execute '{what}' on 'SourceBuffer': This SourceBuffer has been removed from the parent media source."),
        ));
    }
    if updating {
        return Err(dom_err(
            cx,
            rt,
            "InvalidStateError",
            &format!("Failed to execute '{what}' on 'SourceBuffer': This SourceBuffer is still processing an 'appendBuffer' or 'remove' operation."),
        ));
    }
    let _ = rt;
    Ok((d, Value::UNDEFINED))
}

/// El modo y el desfase no cambian con un segmento de medios a medio llegar.
fn not_mid_segment(cx: &Cx, rt: &mut Runtime, b: u64, what: &str) -> Res<()> {
    if sb_data(cx, b, |x| x.parser.in_media_segment()).unwrap_or(false) {
        let why = format!("Failed to set the '{what}' property on 'SourceBuffer': The SourceBuffer is still parsing a media segment.");
        return Err(dom_err(cx, rt, "InvalidStateError", &why));
    }
    Ok(())
}

pub(crate) fn set_handle(cx: &Cx, d: u64, id: u64) {
    ms_data(cx, d, |m| m.handle = id);
}

pub(crate) fn set_time(cx: &Cx, d: u64, time: f64) {
    ms_data(cx, d, |m| m.time = time);
}

/// Un `MediaSource` de esta URL se adjunta a `node`. `false` si la URL no es de uno cerrado.
#[doc(hidden)] // interno de rsm-webapi
pub fn attach(cx: &Cx, rt: &mut Runtime, url: &str, node: NodeId) -> bool {
    let Some(ms) = cx.page.borrow().media_sources.get(url).map(|r| r.get(rt)) else { return false };
    let Some(d) = cx.obj_data(rt, ms) else { return false };
    if !open(cx, rt, ms, d, |m| m.media = Some(node)) {
        return false;
    }
    if let Ok(w) = cx.wrap(rt, node) {
        let _ = cx.slot_set(rt, w, "mediaSource", ms);
    }
    true
}

/// Abre un `MediaSource` cerrado (`to` anota a quien queda adjunto).
fn open(cx: &Cx, rt: &mut Runtime, ms: Value, d: u64, to: impl FnOnce(&mut MsData)) -> bool {
    let ok = ms_data(cx, d, |m| {
        if m.state != State::Closed {
            return false;
        }
        (m.state, m.sent_tracks) = (State::Open, false);
        to(m);
        true
    })
    .unwrap_or(false);
    if ok {
        queue_fire(cx, rt, ms, &["sourceopen"]);
    }
    ok
}

/// En un worker: la ventana adjunto o solto el handle de este `MediaSource`.
pub(crate) fn attach_handle(cx: &Cx, rt: &mut Runtime, ms: Value, attached: bool) {
    let Some(d) = cx.obj_data(rt, ms) else { return };
    if attached {
        open(cx, rt, ms, d, |m| m.attached = true);
    } else if ms_data(cx, d, |m| m.attached).unwrap_or(false) {
        close(cx, rt, ms, d);
    }
}

/// El elemento deja de usar su `MediaSource` (otra fuente, o se vacio).
#[doc(hidden)] // interno de rsm-webapi
pub fn detach(cx: &Cx, rt: &mut Runtime, node: NodeId) {
    let Ok(w) = cx.wrap(rt, node) else { return };
    let Ok(ms) = cx.slot_get(rt, w, "mediaSource") else { return };
    if !ms.is_object() {
        return;
    }
    let _ = cx.slot_set(rt, w, "mediaSource", Value::UNDEFINED);
    let Some(d) = cx.obj_data(rt, ms) else { return };
    close(cx, rt, ms, d);
}

/// El elemento vuelve a cargar (`src`, `srcObject`, `load()`): lo adjunto se suelta en el acto.
pub fn unload(cx: &Cx, rt: &mut Runtime, node: NodeId) {
    detach(cx, rt, node);
    crate::remote::detach(cx, rt, node);
}

/// El `MediaSource` deja de estar adjunto: se cierra y se vacia.
fn close(cx: &Cx, rt: &mut Runtime, ms: Value, d: u64) {
    let buffers = ms_data(cx, d, |m| {
        (m.state, m.media, m.duration, m.sent_tracks, m.live, m.attached) = (State::Closed, None, f64::NAN, false, None, false);
        std::mem::take(&mut m.buffers)
    })
    .unwrap_or_default();
    let mut any_active = false;
    for b in &buffers {
        any_active |= sb_data(cx, *b, |x| {
            x.removed = true;
            std::mem::replace(&mut x.active, false)
        })
        .unwrap_or(false);
    }
    let _ = refresh_lists(cx, rt, ms, d, buffers.len());
    // Un solo `removesourcebuffer` por lista que se vacia, antes de `sourceclose`.
    for (slot, fire) in [("active", any_active), ("list", !buffers.is_empty())] {
        if fire {
            let _ = fire_list(cx, rt, ms, slot, &["removesourcebuffer"]);
        }
    }
    queue_fire(cx, rt, ms, &["sourceclose"]);
}

/// `buffered` o `seekable` de un elemento con `MediaSource`, si lo tiene. `seekable`: hasta la
/// duracion o, en directo, lo almacenado y el tramo vivo.
pub(crate) fn element_ranges(cx: &Cx, rt: &mut Runtime, node: NodeId, kind: crate::host::MediaRanges) -> Option<Vec<(f64, f64)>> {
    let w = cx.wrap(rt, node).ok()?;
    let ms = cx.slot_get(rt, w, "mediaSource").ok().filter(|v| v.is_object())?;
    let d = cx.obj_data(rt, ms)?;
    match kind {
        crate::host::MediaRanges::Buffered => return Some(ms_ranges(cx, d)),
        crate::host::MediaRanges::Played => return None,
        crate::host::MediaRanges::Seekable => {}
    }
    let (duration, live) = ms_data(cx, d, |m| (m.duration, m.live))?;
    let buffered = if duration.is_infinite() { ms_ranges(cx, d) } else { Vec::new() };
    Some(seekable(duration, live, &buffered))
}

/// `seekable` de un elemento con `MediaSource`.
pub(crate) fn seekable(duration: f64, live: Option<(f64, f64)>, buffered: &[(f64, f64)]) -> Vec<(f64, f64)> {
    match (live, buffered.first(), buffered.last()) {
        _ if duration.is_nan() => Vec::new(),
        _ if duration.is_finite() => vec![(0.0, duration)],
        (Some((s, e)), Some(first), Some(last)) => vec![(s.min(first.0), e.max(last.1))],
        (Some(l), _, _) => vec![l],
        (None, Some(_), Some(last)) => vec![(0.0, last.1)],
        _ => Vec::new(),
    }
}

#[doc(hidden)] // interno de rsm-webapi
pub fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let ms = Cls::new(cx, "MediaSource")
        .parent(reg.get("EventTarget"))
        .ctor(|cx, rt, call| {
            let c = cx.c().get("MediaSource");
            let v = cx.new_obj_for(rt, call, c, ObjData::area_new(MsData { state: State::Closed, duration: f64::NAN, media: None, buffers: Vec::new(), sent_tracks: false, next_track: 1, live: None, handle: 0, attached: false, time: 0.0 }))?;
            // Las dos listas, siempre las mismas.
            let lc = cx.c().get("SourceBufferList");
            for slot in ["list", "active"] {
                let d = cx.obj_data(rt, v).unwrap_or(0);
                let l = cx.new_obj(rt, lc, ObjData::area_new(SbListData { source: d }))?;
                cx.slot_set(rt, l, "ms", v)?;
                cx.slot_set(rt, l, "isActive", Value::from(slot == "active"))?;
                cx.slot_set(rt, v, slot, l)?;
            }
            Ok(v)
        })
        .static_method("isTypeSupported", 1, |cx, rt, call| {
            need(cx, rt, call, 1, "isTypeSupported' on 'MediaSource")?;
            let t = arg_str(cx, rt, call, 0)?;
            boolean(supported(cx, &t))
        })
        .getter("readyState", |cx, rt, call| {
            let d = this_ms(cx, rt, call)?;
            let s = ms_data(cx, d, |m| m.state).unwrap_or(State::Closed);
            sv(rt, s.name())
        })
        .accessor(
            "duration",
            |cx, rt, call| {
                let d = this_ms(cx, rt, call)?;
                num(ms_data(cx, d, |m| m.duration).unwrap_or(f64::NAN))
            },
            |cx, rt, call| {
                let d = this_ms(cx, rt, call)?;
                let v = to_num(cx, rt, call.arg(0))?;
                if v.is_nan() || v < 0.0 {
                    return Err(cx.type_error(rt, &format!("Failed to set the 'duration' property on 'MediaSource': The value provided ({v}) is negative or NaN.")));
                }
                let (state, media) = ms_data(cx, d, |m| (m.state, sink_of(m))).unwrap_or((State::Closed, None));
                if state != State::Open {
                    return Err(dom_err(cx, rt, "InvalidStateError", "Failed to set the 'duration' property on 'MediaSource': The MediaSource's readyState is not 'open'."));
                }
                if tracks_of(cx, d).iter().any(|b| sb_data(cx, *b, |x| x.updating).unwrap_or(false)) {
                    return Err(dom_err(cx, rt, "InvalidStateError", "Failed to set the 'duration' property on 'MediaSource': The 'updating' attribute is true on one or more of this MediaSource's SourceBuffers."));
                }
                let highest = tracks_of(cx, d).iter().filter_map(|b| sb_data(cx, *b, |x| x.tracks.iter().filter_map(|t| t.frames.iter().map(|f| f.pts).reduce(f64::max)).reduce(f64::max)).flatten()).reduce(f64::max);
                if highest.is_some_and(|h| v < h) {
                    return Err(dom_err(cx, rt, "InvalidStateError", "Failed to set the 'duration' property on 'MediaSource': Setting duration below highest presentation timestamp of any buffered coded frames is disallowed."));
                }
                let changed = ms_data(cx, d, |m| std::mem::replace(&mut m.duration, v) != v).unwrap_or(false);
                if changed {
                    send(cx, media, MseRequest::Duration(v));
                }
                UNDEF
            },
        )
        // Solo en un worker dedicado: en la ventana se quita (ver `remote::hide_in_window`).
        .getter("handle", |cx, rt, call| {
            let d = this_ms(cx, rt, call)?;
            crate::remote::handle_of_source(cx, rt, call.this, d)
        })
        .getter("sourceBuffers", |cx, rt, call| {
            this_ms(cx, rt, call)?;
            cx.slot_get(rt, call.this, "list")
        })
        .getter("activeSourceBuffers", |cx, rt, call| {
            this_ms(cx, rt, call)?;
            cx.slot_get(rt, call.this, "active")
        })
        .method("addSourceBuffer", 1, |cx, rt, call| {
            let d = this_ms(cx, rt, call)?;
            need(cx, rt, call, 1, "addSourceBuffer")?;
            let t = arg_str(cx, rt, call, 0)?;
            if t.trim().is_empty() {
                return Err(cx.type_error(rt, "Failed to execute 'addSourceBuffer' on 'MediaSource': The type provided is empty."));
            }
            if !supported(cx, &t) {
                return Err(dom_err(cx, rt, "NotSupportedError", &format!("Failed to execute 'addSourceBuffer' on 'MediaSource': The type provided ('{t}') is unsupported.")));
            }
            need_open(cx, rt, d, "addSourceBuffer")?;
            let (count, sent) = ms_data(cx, d, |m| (m.buffers.len(), m.sent_tracks)).unwrap_or((0, false));
            if count >= MAX_BUFFERS || sent {
                return Err(dom_err(cx, rt, "QuotaExceededError", "Failed to execute 'addSourceBuffer' on 'MediaSource': This MediaSource has reached the limit of SourceBuffer objects it can handle. No additional SourceBuffer objects may be added."));
            }
            let c = cx.c().get("SourceBuffer");
            let kind = Kind::of(&t);
            let data = SbData {
                source: d,
                removed: false,
                sequence: kind.generates_timestamps(),
                updating: false,
                started: false,
                generation: 0,
                timestamp_offset: 0.0,
                window_start: 0.0,
                window_end: f64::INFINITY,
                parser: StreamParser::new(kind),
                init: None,
                tracks: Vec::new(),
                group_start: kind.generates_timestamps().then_some(0.0),
                group_end: 0.0,
                bytes: 0,
                queued: Vec::new(),
                active: false,
                removing: false,
            };
            let sb = cx.new_obj(rt, c, ObjData::area_new(data))?;
            let b = cx.obj_data(rt, sb).unwrap_or(0);
            cx.slot_set(rt, sb, "ms", call.this)?;
            cx.slot_set(rt, call.this, &format!("sb{b}"), sb)?;
            ms_data(cx, d, |m| m.buffers.push(b));
            refresh_lists(cx, rt, call.this, d, count)?;
            // A `activeSourceBuffers` llega con su primer segmento de inicializacion.
            fire_list(cx, rt, call.this, "list", &["addsourcebuffer"])?;
            Ok(sb)
        })
        .method("removeSourceBuffer", 1, |cx, rt, call| {
            let d = this_ms(cx, rt, call)?;
            if cx.obj_data(rt, call.arg(0)).is_none_or(|x| sb_data(cx, x, |_| ()).is_none()) {
                return Err(cx.type_error(rt, "Failed to execute 'removeSourceBuffer' on 'MediaSource': parameter 1 is not of type 'SourceBuffer'."));
            }
            let Some(b) = cx.obj_data(rt, call.arg(0)).filter(|b| tracks_of(cx, d).contains(b)) else {
                return Err(dom_err(cx, rt, "NotFoundError", "Failed to execute 'removeSourceBuffer' on 'MediaSource': The SourceBuffer provided is not contained in this MediaSource."));
            };
            let sb = call.arg(0);
            let was_active = sb_data(cx, b, |x| x.active).unwrap_or(false);
            let (was, started) = sb_data(cx, b, |x| {
                x.removed = true;
                x.generation += 1;
                (std::mem::replace(&mut x.updating, false), x.started)
            })
            .unwrap_or((false, false));
            if was {
                queue_aborted(cx, rt, sb, started);
            }
            let old = tracks_of(cx, d).len();
            ms_data(cx, d, |m| m.buffers.retain(|x| *x != b));
            refresh_lists(cx, rt, call.this, d, old)?;
            let _ = cx.slot_set(rt, call.this, &format!("sb{b}"), Value::UNDEFINED);
            // Primero sale de `activeSourceBuffers` (si estaba) y despues de `sourceBuffers`.
            if was_active {
                fire_list(cx, rt, call.this, "active", &["removesourcebuffer"])?;
            }
            fire_list(cx, rt, call.this, "list", &["removesourcebuffer"])?;
            report_buffered(cx, d);
            UNDEF
        })
        .method("endOfStream", 0, |cx, rt, call| {
            let d = this_ms(cx, rt, call)?;
            let error = opt_str(cx, rt, call.arg(0))?;
            need_open(cx, rt, d, "endOfStream")?;
            if tracks_of(cx, d).iter().any(|b| sb_data(cx, *b, |x| x.updating).unwrap_or(false)) {
                return Err(dom_err(cx, rt, "InvalidStateError", "Failed to execute 'endOfStream' on 'MediaSource': The 'updating' attribute is true on one or more of this MediaSource's SourceBuffers."));
            }
            let error = match error.as_deref() {
                None => None,
                Some("network") => Some((2, "MediaSource endOfStream('network')".to_string())),
                Some("decode") => Some((3, "MediaSource endOfStream('decode')".to_string())),
                Some(e) => return Err(cx.type_error(rt, &format!("Failed to execute 'endOfStream' on 'MediaSource': The provided value '{e}' is not a valid enum value of type EndOfStreamError."))),
            };
            end_of_stream(cx, rt, call.this, d, error)?;
            UNDEF
        })
        .method("setLiveSeekableRange", 2, |cx, rt, call| {
            let d = this_ms(cx, rt, call)?;
            let (start, end) = (to_num(cx, rt, call.arg(0))?, to_num(cx, rt, call.arg(1))?);
            need_open(cx, rt, d, "setLiveSeekableRange")?;
            if !(start >= 0.0 && start <= end) {
                return Err(cx.type_error(rt, "Failed to execute 'setLiveSeekableRange' on 'MediaSource': The start provided is negative or greater than the end provided."));
            }
            ms_data(cx, d, |m| m.live = Some((start, end)));
            report_live(cx, d);
            UNDEF
        })
        .method("clearLiveSeekableRange", 0, |cx, rt, call| {
            let d = this_ms(cx, rt, call)?;
            need_open(cx, rt, d, "clearLiveSeekableRange")?;
            ms_data(cx, d, |m| m.live = None);
            report_live(cx, d);
            UNDEF
        });
    // El handle no tiene miembros: solo se transfiere y se pone en `srcObject`.
    Cls::new(cx, "MediaSourceHandle").obj(rt, reg);
    let ms_id = crate::events::handler_props(ms, &["sourceopen", "sourceended", "sourceclose"]).obj(rt, reg);
    let ctor = rt.class_constructor(ms_id);
    rt.define_getter(ctor, "canConstructInDedicatedWorker", |_, _| Ok(Value::TRUE)).map_err(|e| e.value)?;

    let list = Cls::new(cx, "SourceBufferList").parent(reg.get("EventTarget")).own_indices().getter("length", |cx, rt, call| {
        let source = match cx.obj_data(rt, call.this).and_then(|d| cx.s.borrow().objs.get(d).map(|o| o.area::<SbListData>().map(|l| l.source))) {
            Some(Some(s)) => s,
            _ => return Err(cx.type_error(rt, "Illegal invocation")),
        };
        let active = cx.slot_get(rt, call.this, "isActive")? == Value::TRUE;
        num(if active { active_of(cx, source).len() } else { tracks_of(cx, source).len() } as f64)
    });
    crate::events::handler_props(list, &["addsourcebuffer", "removesourcebuffer"]).obj(rt, reg);

    let sb = Cls::new(cx, "SourceBuffer")
        .parent(reg.get("EventTarget"))
        .accessor(
            "mode",
            |cx, rt, call| {
                let b = this_sb(cx, rt, call)?;
                sv(rt, if sb_data(cx, b, |x| x.sequence).unwrap_or(false) { "sequence" } else { "segments" })
            },
            |cx, rt, call| {
                let b = this_sb(cx, rt, call)?;
                let v = to_str(cx, rt, call.arg(0))?;
                let sequence = match v.as_str() {
                    "segments" => false,
                    "sequence" => true,
                    _ => return UNDEF,
                };
                let (d, _) = check_open(cx, rt, b, "mode")?;
                reopen_of(cx, rt, call.this, d)?;
                // Sin marcas de tiempo solo cabe ponerlas una detras de otra.
                if !sequence && sb_data(cx, b, |x| x.parser.kind().generates_timestamps()).unwrap_or(false) {
                    return Err(cx.type_error(rt, "Failed to set the 'mode' property on 'SourceBuffer': The mode value provided (segments) is invalid for a byte stream format that uses generated timestamps."));
                }
                not_mid_segment(cx, rt, b, "mode")?;
                sb_data(cx, b, |x| {
                    x.sequence = sequence;
                    x.group_start = sequence.then_some(x.group_end);
                });
                UNDEF
            },
        )
        .getter("updating", |cx, rt, call| {
            let b = this_sb(cx, rt, call)?;
            boolean(sb_data(cx, b, |x| x.updating).unwrap_or(false))
        })
        .getter("buffered", |cx, rt, call| {
            let b = this_sb(cx, rt, call)?;
            let (removed, d) = sb_data(cx, b, |x| (x.removed, x.source)).unwrap_or((true, 0));
            if removed {
                return Err(dom_err(cx, rt, "InvalidStateError", "Failed to read the 'buffered' property from 'SourceBuffer': This SourceBuffer has been removed from the parent media source."));
            }
            let ended = ms_data(cx, d, |m| m.state == State::Ended).unwrap_or(false);
            let r = sb_data(cx, b, |x| sb_ranges(x, ended)).unwrap_or_default();
            let c = cx.c().get("TimeRanges");
            cx.new_obj(rt, c, ObjData::area_new(crate::media::TimeRangesData(r)))
        })
        .accessor(
            "timestampOffset",
            |cx, rt, call| {
                let b = this_sb(cx, rt, call)?;
                num(sb_data(cx, b, |x| x.timestamp_offset).unwrap_or(0.0))
            },
            |cx, rt, call| {
                let b = this_sb(cx, rt, call)?;
                let v = to_num(cx, rt, call.arg(0))?;
                if !v.is_finite() {
                    return Err(cx.type_error(rt, "Failed to set the 'timestampOffset' property on 'SourceBuffer': The provided double value is non-finite."));
                }
                let (d, _) = check_open(cx, rt, b, "timestampOffset")?;
                reopen_of(cx, rt, call.this, d)?;
                not_mid_segment(cx, rt, b, "timestampOffset")?;
                sb_data(cx, b, |x| {
                    x.timestamp_offset = v;
                    if x.sequence {
                        x.group_start = Some(v);
                    }
                });
                UNDEF
            },
        )
        .accessor(
            "appendWindowStart",
            |cx, rt, call| {
                let b = this_sb(cx, rt, call)?;
                num(sb_data(cx, b, |x| x.window_start).unwrap_or(0.0))
            },
            |cx, rt, call| {
                let b = this_sb(cx, rt, call)?;
                let v = to_num(cx, rt, call.arg(0))?;
                check_open(cx, rt, b, "appendWindowStart")?;
                if !(v >= 0.0 && v < sb_data(cx, b, |x| x.window_end).unwrap_or(f64::INFINITY)) {
                    return Err(cx.type_error(rt, "Failed to set the 'appendWindowStart' property on 'SourceBuffer': The value provided is negative or greater than or equal to appendWindowEnd."));
                }
                sb_data(cx, b, |x| x.window_start = v);
                UNDEF
            },
        )
        .accessor(
            "appendWindowEnd",
            |cx, rt, call| {
                let b = this_sb(cx, rt, call)?;
                num(sb_data(cx, b, |x| x.window_end).unwrap_or(f64::INFINITY))
            },
            |cx, rt, call| {
                let b = this_sb(cx, rt, call)?;
                let v = to_num(cx, rt, call.arg(0))?;
                check_open(cx, rt, b, "appendWindowEnd")?;
                if v.is_nan() || v <= sb_data(cx, b, |x| x.window_start).unwrap_or(0.0) {
                    return Err(cx.type_error(rt, "Failed to set the 'appendWindowEnd' property on 'SourceBuffer': The value provided is less than or equal to appendWindowStart."));
                }
                sb_data(cx, b, |x| x.window_end = v);
                UNDEF
            },
        )
        .method("appendBuffer", 1, |cx, rt, call| {
            let b = this_sb(cx, rt, call)?;
            need(cx, rt, call, 1, "appendBuffer")?;
            // Un buffer separado no tiene bytes, pero sigue siendo un buffer.
            let v = call.arg(0);
            let Some(data) = rt.buffer_bytes(v).map(<[u8]>::to_vec).or_else(|| rt.is_buffer_source(v).then(Vec::new)) else {
                return Err(cx.type_error(rt, "Failed to execute 'appendBuffer' on 'SourceBuffer': The provided value is not of type '(ArrayBuffer or ArrayBufferView)'."));
            };
            let (d, _) = check_open(cx, rt, b, "appendBuffer")?;
            let ms = ms_value_of(cx, rt, call.this)?;
            if ms_data(cx, d, |m| m.state).unwrap_or(State::Closed) == State::Closed {
                return Err(dom_err(cx, rt, "InvalidStateError", "Failed to execute 'appendBuffer' on 'SourceBuffer': The MediaSource's readyState is 'closed'."));
            }
            reopen(cx, rt, ms, d);
            if !evict(cx, d, b, data.len()) {
                return Err(dom_err(cx, rt, "QuotaExceededError", "Failed to execute 'appendBuffer' on 'SourceBuffer': The SourceBuffer is full, and cannot free space to append additional buffers."));
            }
            let generation = sb_data(cx, b, |x| {
                (x.updating, x.started) = (true, false);
                x.queued = data;
                x.generation
            })
            .unwrap_or(0);
            let r: Rooted = rt.root(call.this);
            crate::pace::queue(
                cx,
                rt,
                Box::new(move |cx, rt| {
                    let sb = r.get(rt);
                    run_append(cx, rt, sb, b, generation)
                }),
            )?;
            UNDEF
        })
        .method("abort", 0, |cx, rt, call| {
            let b = this_sb(cx, rt, call)?;
            let (removed, d) = sb_data(cx, b, |x| (x.removed, x.source)).unwrap_or((true, 0));
            if removed || ms_data(cx, d, |m| m.state).unwrap_or(State::Closed) != State::Open {
                return Err(dom_err(cx, rt, "InvalidStateError", "Failed to execute 'abort' on 'SourceBuffer': The SourceBuffer is not in an open MediaSource."));
            }
            if sb_data(cx, b, |x| x.removing).unwrap_or(false) {
                return Err(dom_err(cx, rt, "InvalidStateError", "Failed to execute 'abort' on 'SourceBuffer': Aborting asynchronous remove() operation is disallowed."));
            }
            let (was, started) = sb_data(cx, b, |x| {
                x.generation += 1;
                x.reset_parser();
                x.queued.clear();
                (x.window_start, x.window_end) = (0.0, f64::INFINITY);
                (std::mem::replace(&mut x.updating, false), x.started)
            })
            .unwrap_or((false, false));
            if was {
                queue_aborted(cx, rt, call.this, started);
            }
            UNDEF
        })
        .method("remove", 2, |cx, rt, call| {
            let b = this_sb(cx, rt, call)?;
            need(cx, rt, call, 2, "remove")?;
            let (start, end) = (to_num(cx, rt, call.arg(0))?, to_num(cx, rt, call.arg(1))?);
            let (d, _) = check_open(cx, rt, b, "remove")?;
            let duration = ms_data(cx, d, |m| m.duration).unwrap_or(f64::NAN);
            if duration.is_nan() || !(start >= 0.0 && start <= duration) || end.is_nan() || end <= start {
                return Err(cx.type_error(rt, "Failed to execute 'remove' on 'SourceBuffer': The start or end provided is outside the valid range."));
            }
            reopen_of(cx, rt, call.this, d)?;
            sb_data(cx, b, |x| (x.updating, x.removing, x.started) = (true, true, false));
            let r: Rooted = rt.root(call.this);
            crate::pace::queue(
                cx,
                rt,
                Box::new(move |cx, rt| {
                    let sb = r.get(rt);
                    let gone = sb_data(cx, b, |x| x.removed).unwrap_or(true);
                    if gone {
                        return Ok(());
                    }
                    sb_data(cx, b, |x| x.started = true);
                    crate::events::fire_at(cx, rt, sb, "updatestart", false, false)?;
                    let media = ms_data(cx, d, sink_of).flatten();
                    let mut out = Vec::new();
                    sb_data(cx, b, |x| {
                        for t in &mut x.tracks {
                            let freed = remove_meta(t, start, end);
                            x.bytes -= freed.min(x.bytes);
                            out.push(MseRequest::Remove { track: t.id, start: ticks(start), end: if end.is_finite() { ticks(end) } else { rsm_media::to_ticks(1e9) } });
                        }
                        (x.updating, x.removing) = (false, false);
                    });
                    for o in out {
                        send(cx, media, o);
                    }
                    report_buffered(cx, d);
                    crate::events::fire_at(cx, rt, sb, "update", false, false)?;
                    crate::events::fire_at(cx, rt, sb, "updateend", false, false)?;
                    Ok(())
                }),
            )?;
            UNDEF
        })
        .method("changeType", 1, |cx, rt, call| {
            let b = this_sb(cx, rt, call)?;
            need(cx, rt, call, 1, "changeType")?;
            let t = arg_str(cx, rt, call, 0)?;
            if t.trim().is_empty() {
                return Err(cx.type_error(rt, "Failed to execute 'changeType' on 'SourceBuffer': The type provided is empty."));
            }
            let (d, _) = check_open(cx, rt, b, "changeType")?;
            if !supported(cx, &t) {
                return Err(dom_err(cx, rt, "NotSupportedError", &format!("Failed to execute 'changeType' on 'SourceBuffer': Changing to the type provided ('{t}') is not supported.")));
            }
            reopen_of(cx, rt, call.this, d)?;
            sb_data(cx, b, |x| {
                // Otro contenedor, otro analizador; las pistas se comparan con el siguiente
                // segmento de inicializacion.
                if x.parser.kind() != Kind::of(&t) {
                    x.parser = StreamParser::new(Kind::of(&t));
                }
                // Lo que no lleva marcas pasa a `sequence`; lo demas se queda como estaba.
                x.sequence |= Kind::of(&t).generates_timestamps();
                x.reset_parser();
            });
            UNDEF
        });
    crate::events::handler_props(sb, &["updatestart", "update", "updateend", "error", "abort"]).obj(rt, reg);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lo mismo recorriendo todas las muestras.
    fn cut_all(frames: &mut Vec<Meta>, start: i64, end: i64) -> usize {
        let mut freed = 0;
        let mut cut = false;
        frames.retain(|f| {
            let pts = ticks(f.pts);
            if pts >= start && pts < end {
                cut = true;
            } else if !(cut && pts >= end && !f.key) {
                cut &= pts < end;
                return true;
            }
            freed += f.size;
            false
        });
        freed
    }

    #[test]
    fn cutting_from_the_first_affected_frame_gives_the_same_as_walking_all() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut random = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for _ in 0..3000 {
            let mut at = 0;
            let frames: Vec<Meta> = (0..random(40))
                .map(|i| {
                    // Con repetidos.
                    at += random(3);
                    Meta { pts: at as f64 / 10.0, end: (at + 1) as f64 / 10.0, key: random(4) == 0, size: i as usize + 1 }
                })
                .collect();
            let start = random(100) as i64 - 10;
            let end = start + random(40) as i64 - 5;
            let (start, end) = (ticks(start as f64 / 10.0), ticks(end as f64 / 10.0));
            let (mut a, mut b) = (frames.clone(), frames);
            let freed = cut_frames(&mut a, start, end);
            assert_eq!(freed, cut_all(&mut b, start, end), "{start} {end}");
            let pts = |v: &[Meta]| v.iter().map(|f| (ticks(f.pts), f.size)).collect::<Vec<_>>();
            assert_eq!(pts(&a), pts(&b), "{start} {end}");
        }
    }
}
