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
mod player;

use cache::Cache;
use player::{Cmd, Opened};
use rsm_media::mime;
use rsm_media::shared::{CONTROL_LEN, Control, SharedBytes};
use rsm_protocol::media::{FromMedia, MAX_MEDIA_MESSAGE, MEDIA_PROTOCOL_VERSION, ToMedia};
use rsm_sys::ipc::{Channel, Limits, SharedAccess, SharedHandle, SharedMemory};
use rsm_sys::media as sys;
use rsm_sys::sandbox::{self, MediaProfile};
use std::collections::HashMap;
use std::sync::{Arc, mpsc};
use std::time::Duration;

/// Argumento con el que el navegador lanza este proceso para cada perfil.
pub const ARG_STRICT: &str = "--medios";
pub const ARG_EXTENSIONS: &str = "--medios-extensiones";
/// Variable de entorno equivalente, para lanzar el proceso desde un binario de pruebas.
pub const ENV_PROFILE: &str = "RSM_MEDIOS";
/// Reproductores simultaneos por proceso.
pub const MAX_PLAYERS: usize = 64;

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
        (sys::Codec::Hevc, mime::codec::HEVC),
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
    tx: mpsc::Sender<Cmd>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.cache.close();
    }
}

fn run(chan: &Arc<Channel>) {
    let mut players: HashMap<u32, Handle> = HashMap::new();
    while let Ok(bytes) = chan.recv() {
        // El navegador nunca envia mensajes invalidos: si llega uno, el canal no es fiable.
        let Ok(m) = ToMedia::decode(&bytes) else { return };
        match m {
            ToMedia::Probe {} => {
                let _ = chan.send(&FromMedia::Formats { formats: formats() }.encode());
            }
            ToMedia::Open { player, container: code, length, seekable, control, audio, audio_len } => {
                let Some(kind) = mime::Container::from_code(code) else { return };
                let open = |h: u64, len: usize| SharedMemory::open_received(SharedHandle(h), len, SharedAccess::ReadWrite).map(Shm);
                let (Ok(control), Ok(audio)) = (open(control, CONTROL_LEN), open(audio, audio_len as usize)) else { return };
                if players.len() >= MAX_PLAYERS {
                    let _ = chan.send(&FromMedia::Error { player, code: 3, message: "demasiados reproductores".into() }.encode());
                    continue;
                }
                let control = Arc::new(Control(Arc::new(control)));
                let cache = Arc::new(Cache::new(player, u64::try_from(length).ok(), seekable, chan.clone(), control.clone()));
                let (tx, rx) = mpsc::channel();
                let o = Opened { player, container: container(kind), cache: cache.clone(), control, audio, chan: chan.clone(), rx };
                let spawned = std::thread::Builder::new().name("rsm-medios".into()).spawn(move || player::run(o));
                if spawned.is_err() {
                    let _ = chan.send(&FromMedia::Error { player, code: 3, message: "sin hilo".into() }.encode());
                    continue;
                }
                players.insert(player, Handle { cache, tx });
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
            ToMedia::Close { player } => {
                players.remove(&player);
            }
            ToMedia::Shutdown {} => return,
        }
    }
}
