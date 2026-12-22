//! Proceso de medios: ejecuta los decodificadores del sistema sobre datos hostiles.
//!
//! Lo lanza el navegador con el sandbox del renderer mas lo minimo que Media Foundation
//! necesita ([`rsm_sys::sandbox::media_config`]) y solo habla con el navegador: recibe los
//! bytes del medio y devuelve metadatos por IPC, fotogramas NV12 y audio en memoria compartida.
//! No conoce URL, cookies ni la pagina. Si un archivo malicioso lo tumba, la pagina recibe un
//! error en su elemento y nada mas.
//!
//! Un hilo lee el canal y cada reproductor tiene el suyo ([`player`]); los bytes pasan por una
//! cache acotada ([`cache`]).

pub mod cache;
mod mse;
mod opus;
mod player;
mod remote;
mod soft;

use cache::Cache;
use player::{Cmd, Opened, Pulse};
use rsm_media::mime;
use rsm_media::shared::{CONTROL_LEN, Control, SharedBytes};
use rsm_protocol::media::{FromMedia, MAX_MEDIA_MESSAGE, MEDIA_PROTOCOL_VERSION, ToMedia};
use rsm_sys::ipc::{Channel, Limits, SharedAccess, SharedHandle, SharedMemory};
use rsm_sys::media as sys;
use rsm_sys::sandbox::{self, MediaProfile};
use rsm_sys::wait;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// Argumento con el que el navegador lanza este proceso para cada perfil.
pub const ARG_STRICT: &str = "--medios";
pub const ARG_EXTENSIONS: &str = "--medios-extensiones";
/// Variable de entorno equivalente, para lanzar el proceso desde un binario de pruebas.
pub const ENV_PROFILE: &str = "RSM_MEDIOS";
/// Reproductores simultaneos por proceso.
pub const MAX_PLAYERS: usize = 64;

/// Segundos que un paso de decodificacion puede durar, sin contar la espera de la red.
const STUCK_SECONDS: u32 = 10;

/// Memoria compartida entre procesos con la interfaz de `rsm-media`.
pub struct Shm(pub SharedMemory);

impl SharedBytes for Shm {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn read(&self, offset: usize, dst: &mut [u8]) -> bool {
        self.0.read(offset, dst).is_ok()
    }
    fn write(&self, offset: usize, src: &[u8]) -> bool {
        self.0.write(offset, src).is_ok()
    }
    fn load_u32(&self, offset: usize) -> u32 {
        self.0.load_u32(offset).unwrap_or(0)
    }
    fn load_u64(&self, offset: usize) -> u64 {
        self.0.load_u64(offset).unwrap_or(0)
    }
    fn store_u32(&self, offset: usize, v: u32) {
        if let Ok(a) = self.0.atomic_u32(offset) {
            a.store(v, std::sync::atomic::Ordering::Release);
        }
    }
    fn store_u64(&self, offset: usize, v: u64) {
        if let Ok(a) = self.0.atomic_u64(offset) {
            a.store(v, std::sync::atomic::Ordering::Release);
        }
    }
}

pub fn channel_limits() -> Limits {
    Limits { max_message: MAX_MEDIA_MESSAGE, max_queued_bytes: 64 << 20, write_timeout: Some(Duration::from_secs(20)), read_timeout: None }
}

/// Si este proceso aislado se lanzo para medios, lo ejecuta y no vuelve.
pub fn child_entry() {
    let profile = match std::env::args().nth(1).as_deref() {
        Some(ARG_STRICT) => MediaProfile::Strict,
        Some(ARG_EXTENSIONS) => MediaProfile::Extensions,
        _ => match std::env::var(ENV_PROFILE).as_deref() {
            Ok("estricto") => MediaProfile::Strict,
            Ok("extensiones") => MediaProfile::Extensions,
            _ => return,
        },
    };
    child_main(profile)
}

fn child_main(profile: MediaProfile) -> ! {
    // Como `main_entry`, para quien entre por aqui sin pasar por el (los binarios de prueba): el
    // modo de error heredado es global en el padre, y otro hilo suyo puede cambiarlo mientras crea
    // este proceso, que entonces no pasaria la comprobacion.
    sandbox::quiet_errors();
    // Antes de leer nada: sin aislamiento no se decodifica.
    if sandbox::verify_current_media(profile).is_err() {
        std::process::exit(2);
    }
    let chan = match sandbox::child_channel(channel_limits()) {
        Ok(c) => Arc::new(c),
        Err(_) => std::process::exit(3),
    };
    if chan.send(&FromMedia::Hello { version: MEDIA_PROTOCOL_VERSION }.encode()).is_err() {
        std::process::exit(4);
    }
    run(&chan);
    std::process::exit(0)
}

/// Contenedor del sistema para cada contenedor de `rsm-media`.
fn container(c: mime::Container) -> sys::Container {
    match c {
        mime::Container::Mp4 => sys::Container::Mp4,
        mime::Container::Mp3 => sys::Container::Mp3,
        mime::Container::Adts => sys::Container::Adts,
        mime::Container::Wav => sys::Container::Wav,
        mime::Container::WebM => sys::Container::WebM,
        mime::Container::Flac => sys::Container::Flac,
    }
}

/// Lo que este proceso puede abrir y decodificar, comprobado creando cada objeto.
fn formats() -> Vec<String> {
    let mut v: Vec<String> = mime::Container::ALL.into_iter().filter(|c| container(*c).available()).map(|c| c.name().to_string()).collect();
    for (c, name) in [
        (sys::Codec::H264, mime::codec::H264),
        // HEVC nunca por software: lo anuncia el navegador si el proceso de GPU lo decodifica.
        (sys::Codec::Vp8, mime::codec::VP8),
        (sys::Codec::Vp9, mime::codec::VP9),
        (sys::Codec::Av1, mime::codec::AV1),
        (sys::Codec::Aac, mime::codec::AAC),
        (sys::Codec::Mp3, mime::codec::MP3),
        (sys::Codec::Opus, mime::codec::OPUS),
        (sys::Codec::Vorbis, mime::codec::VORBIS),
        (sys::Codec::Flac, mime::codec::FLAC),
    ] {
        if c.available() {
            v.push(name.to_string());
        }
    }
    v
}

struct Handle {
    cache: Arc<Cache>,
    tx: wait::Sender<Cmd>,
    mse: Option<Arc<mse::Store>>,
    gpu: Option<Arc<remote::Shared>>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        // Si su hilo esperaba al proceso de GPU (abrir, vaciar), deja de esperar.
        if let Some(g) = &self.gpu {
            g.close();
        }
        self.cache.close();
        if let Some(m) = &self.mse {
            m.close();
        }
    }
}

/// Un reproductor bajo vigilancia: ultimo paso visto y segundos que lleva en el.
struct Watched {
    player: u32,
    pulse: Weak<Pulse>,
    control: Arc<Control<Arc<Shm>>>,
    step: Option<u32>,
    seconds: u32,
}

/// Avisa de los reproductores atascados en el codigo del sistema. Su hilo se queda ahi hasta
/// que el navegador, al no tener este proceso nada mas que hacer, lo termina.
fn watch(chan: &Channel, list: &Mutex<Vec<Watched>>) {
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let mut g = list.lock().unwrap_or_else(|p| p.into_inner());
        g.retain_mut(|w| {
            let Some(pulse) = w.pulse.upgrade() else { return false };
            let now = pulse.current();
            if now.is_none() || now != w.step || w.control.blocked() {
                (w.step, w.seconds) = (now, 0);
                return true;
            }
            w.seconds += 1;
            if w.seconds < STUCK_SECONDS {
                return true;
            }
            let _ = chan.send(
                &FromMedia::Error { player: w.player, code: if now == Some(1) { 4 } else { 3 }, message: "el decodificador no responde".into() }.encode(),
            );
            false
        });
    }
}

fn run(chan: &Arc<Channel>) {
    let watched: Arc<Mutex<Vec<Watched>>> = Arc::default();
    let (c2, w2) = (chan.clone(), watched.clone());
    let _ = std::thread::Builder::new().name("rsm-medios-vigia".into()).stack_size(64 << 10).spawn(move || watch(&c2, &w2));
    let mut players: HashMap<u32, Handle> = HashMap::new();
    while let Ok(bytes) = chan.recv() {
        // El navegador nunca envia mensajes invalidos: si llega uno, el canal no es fiable.
        let Ok(m) = ToMedia::decode(&bytes) else { return };
        match m {
            ToMedia::Probe {} => {
                let _ = chan.send(&FromMedia::Formats { formats: formats() }.encode());
            }
            ToMedia::Open { .. } | ToMedia::OpenMse { .. } => {
                let (player, kind, length, seekable, control, audio, audio_len, gpu) = match m {
                    ToMedia::Open { player, container: code, length, seekable, control, audio, audio_len, gpu } => {
                        let Some(kind) = mime::Container::from_code(code) else { return };
                        (player, Some(kind), length, seekable, control, audio, audio_len, gpu)
                    }
                    ToMedia::OpenMse { player, control, audio, audio_len, gpu } => (player, None, -1, true, control, audio, audio_len, gpu),
                    _ => return,
                };
                let open = |h: u64, len: usize| SharedMemory::open_received(SharedHandle(h), len, SharedAccess::ReadWrite).map(Shm);
                let (Ok(control), Ok(audio)) = (open(control, CONTROL_LEN), open(audio, audio_len as usize)) else { return };
                if players.len() >= MAX_PLAYERS {
                    let _ = chan.send(&FromMedia::Error { player, code: 3, message: "demasiados reproductores".into() }.encode());
                    continue;
                }
                let control = Arc::new(Control(Arc::new(control)));
                let cache = Arc::new(Cache::new(player, u64::try_from(length).ok(), seekable, chan.clone(), control.clone()));
                let (tx, rx) = wait::channel();
                let pulse = Arc::new(Pulse::default());
                let entry = Watched { player, pulse: Arc::downgrade(&pulse), control: control.clone(), step: None, seconds: 0 };
                watched.lock().unwrap_or_else(|p| p.into_inner()).push(entry);
                let store = kind.is_none().then(|| Arc::new(mse::Store::default()));
                // Siempre: el navegador puede avisar despues de que ya hay proceso de GPU.
                let shared = Arc::new(remote::Shared::default());
                if gpu {
                    shared.ready();
                }
                let gpu = Some(shared);
                let o = Opened {
                    player,
                    container: container(kind.unwrap_or(mime::Container::Mp4)),
                    mse: store.clone(),
                    cache: cache.clone(),
                    control,
                    audio,
                    chan: chan.clone(),
                    rx,
                    pulse,
                    gpu: gpu.clone(),
                };
                let spawned = std::thread::Builder::new().name("rsm-medios".into()).spawn(move || player::run(o));
                if spawned.is_err() {
                    let _ = chan.send(&FromMedia::Error { player, code: 3, message: "sin hilo".into() }.encode());
                    continue;
                }
                players.insert(player, Handle { cache, tx, mse: store, gpu });
            }
            ToMedia::Data { player, stream, offset, data } => {
                if let Some(p) = players.get(&player) {
                    p.cache.push(stream, offset, &data.0);
                }
            }
            ToMedia::DataEnd { player, stream, offset, error } => {
                if let Some(p) = players.get(&player) {
                    p.cache.end(stream, offset, error);
                }
            }
            ToMedia::Frames { player, handle, len, width, height } => {
                let Ok(shm) = SharedMemory::open_received(SharedHandle(handle), len as usize, SharedAccess::ReadWrite) else { return };
                if let Some(p) = players.get(&player) {
                    let _ = p.tx.send(Cmd::Frames(Shm(shm), width, height));
                }
            }
            ToMedia::Seek { player, ticks, seq } => {
                if let Some(p) = players.get(&player) {
                    let _ = p.tx.send(Cmd::Seek(ticks, seq));
                }
            }
            ToMedia::Visible { player, visible } => {
                if let Some(p) = players.get(&player) {
                    let _ = p.tx.send(Cmd::Visible(visible));
                }
            }
            ToMedia::Mse { player, op } => {
                if let Some(store) = players.get(&player).and_then(|p| p.mse.as_ref())
                    && let Err(why) = store.apply(op)
                {
                    let _ = chan.send(&FromMedia::Error { player, code: 3, message: why.into() }.encode());
                    players.remove(&player);
                }
            }
            ToMedia::GpuOpened { player, ok } => {
                if let Some(g) = players.get(&player).and_then(|p| p.gpu.as_ref()) {
                    g.opened(ok);
                }
            }
            ToMedia::GpuFrame { player, generation, frame, time, duration, width, height } => {
                if let Some(g) = players.get(&player).and_then(|p| p.gpu.as_ref()) {
                    g.frame(remote::GpuFrame { generation, frame, time, duration, width, height });
                }
            }
            ToMedia::GpuDrained { player, generation } => {
                if let Some(g) = players.get(&player).and_then(|p| p.gpu.as_ref()) {
                    g.drained(generation);
                }
            }
            ToMedia::GpuReady { player } => {
                if let Some(g) = players.get(&player).and_then(|p| p.gpu.as_ref()) {
                    g.ready();
                }
            }
            ToMedia::GpuLost { player } => {
                if let Some(g) = players.get(&player).and_then(|p| p.gpu.as_ref()) {
                    g.lost();
                }
            }
            ToMedia::Close { player } => {
                players.remove(&player);
            }
            ToMedia::Shutdown {} => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// Cerrar un reproductor cuyo hilo espera al proceso de GPU (abrir o vaciar, sin plazo de
    /// reloj) termina esa espera: sin el aviso, el hilo se quedaria colgado para siempre.
    #[test]
    fn closing_a_player_ends_its_wait_for_the_gpu() {
        let (mine, browser) = Channel::pair().unwrap();
        let mine = Arc::new(mine);
        let control = Arc::new(Control(Arc::new(Shm(SharedMemory::create(CONTROL_LEN).unwrap()))));
        let shared = Arc::new(remote::Shared::default());
        let handle = Handle { cache: Arc::new(Cache::new(1, None, false, mine.clone(), control)), tx: wait::channel().0, mse: None, gpu: Some(shared.clone()) };
        let open = {
            let (chan, shared) = (mine.clone(), shared.clone());
            move || remote::Remote::open(1, chan.clone(), shared.clone(), rsm_protocol::gpu::VIDEO_CODEC_H264, 64, 64, Vec::new()).is_err()
        };
        let (done, waited) = mpsc::channel();
        let first = open.clone();
        std::thread::spawn(move || {
            let _ = done.send(first());
        });
        // La apertura ya salio: la espera esta en curso. Se cierra el reproductor sin contestar.
        assert!(matches!(FromMedia::decode(&browser.recv().unwrap()), Ok(FromMedia::GpuOpen { .. })));
        drop(handle);
        // El tope solo corta un cuelgue: con el aviso, acaba en el acto.
        assert_eq!(waited.recv_timeout(Duration::from_secs(60)), Ok(true), "la espera acaba con error");
        // Y una apertura que empieza despues del cierre (el hilo iba con retraso) no espera: si
        // esperara, la prueba falla por el tope en vez de colgarse.
        let (done, waited) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(open());
        });
        assert_eq!(waited.recv_timeout(Duration::from_secs(60)), Ok(true), "abrir despues de cerrar no espera");
    }

    /// Un reproductor que se cierra antes de que su hilo llegue a pedir la apertura a la GPU: la
    /// apertura no se pide y acaba en error en el acto (no se olvida el cierre al empezar).
    #[test]
    fn a_close_before_the_first_open_is_kept() {
        let (mine, browser) = Channel::pair().unwrap();
        let mine = Arc::new(mine);
        let control = Arc::new(Control(Arc::new(Shm(SharedMemory::create(CONTROL_LEN).unwrap()))));
        let shared = Arc::new(remote::Shared::default());
        let handle = Handle { cache: Arc::new(Cache::new(1, None, false, mine.clone(), control)), tx: wait::channel().0, mse: None, gpu: Some(shared.clone()) };
        drop(handle);
        let (done, waited) = mpsc::channel();
        let chan = mine.clone();
        std::thread::spawn(move || {
            let _ = done.send(remote::Remote::open(1, chan, shared, rsm_protocol::gpu::VIDEO_CODEC_H264, 64, 64, Vec::new()).is_err());
        });
        assert_eq!(waited.recv_timeout(Duration::from_secs(60)), Ok(true), "la apertura acaba con error");
        // Y no se llego a pedir: entre lo que salio hacia el navegador (hasta que se suelta el
        // ultimo extremo del proceso de medios) no hay ninguna apertura.
        drop(mine);
        let (done, read) = mpsc::channel();
        std::thread::spawn(move || {
            let mut opens = 0;
            while let Ok(b) = browser.recv() {
                opens += usize::from(matches!(FromMedia::decode(&b), Ok(FromMedia::GpuOpen { .. })));
            }
            let _ = done.send(opens);
        });
        assert_eq!(read.recv_timeout(Duration::from_secs(60)), Ok(0), "no pide la apertura");
    }
}
