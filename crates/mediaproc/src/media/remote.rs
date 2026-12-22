//! Decodificador de video que vive en el proceso de GPU (DXVA).
//!
//! El reproductor sigue decidiendo aqui que se decodifica y cuando se muestra cada fotograma;
//! solo cambia donde se decodifica: las muestras comprimidas van, por el navegador, al proceso
//! de GPU, y vuelven numeros de fotograma con su tiempo. Los pixeles no pasan nunca por la CPU.
//! Si el proceso de GPU falla, el reproductor sigue por software ([`super::player`]).

use rsm_protocol::Bytes;
use rsm_protocol::media::FromMedia;
use rsm_sys::ipc::Channel;
use rsm_sys::media::Packet;
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Muestras enviadas cuyo fotograma aun no ha vuelto. El decodificador por hardware retiene
/// hasta un bufer de imagenes entero (16 en H.264) antes de entregar la primera si el flujo no
/// dice cuanto reordena: con menos margen se quedaria esperando entrada para siempre.
const MAX_IN_FLIGHT: usize = 24;
// Abrir y vaciar esperan su respuesta sin plazo de reloj (con el equipo cargado, cualquier plazo
// perdia videos sanos): el navegador garantiza que llega, o que llega [`Shared::lost`]. Contesta que
// no si no hay proceso de GPU, avisa si el proceso muere o se cuelga (latido) y lo mata si deja
// sin respuesta una apertura o un vaciado mientras contesta a lo demas; y si el reproductor se
// cierra, tambien acaba la espera ([`Shared::close`], desde `Handle`, en `super`).
/// Con el cupo lleno y sin fotogramas durante este tiempo, el proceso de GPU no decodifica este
/// video: se sigue por software. Solo si hay software al que pasar: con HEVC (solo por hardware)
/// rendirse es romper el video, y un proceso de GPU lento por un equipo cargado no es uno que no
/// decodifica (si de verdad se cuelga, el navegador lo ve por su latido y llega [`Shared::lost`]).
const STALL_TIMEOUT: Duration = Duration::from_secs(3);

/// Fotograma decodificado en el proceso de GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuFrame {
    pub generation: u32,
    pub frame: u32,
    pub time: i64,
    pub duration: i64,
    pub width: u32,
    pub height: u32,
}

#[derive(Default)]
struct State {
    opened: Option<bool>,
    frames: VecDeque<GpuFrame>,
    drained: Option<u32>,
    lost: bool,
    /// Se cerro el reproductor ([`Shared::close`]): para siempre, aunque se vuelva a abrir.
    closed: bool,
    /// El navegador avisa de que ya se puede usar el proceso de GPU.
    ready: bool,
}

/// Lo que comparte el hilo del canal (que recibe las respuestas) con el del reproductor.
#[derive(Default)]
pub struct Shared {
    st: Mutex<State>,
    cv: Condvar,
}

fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Shared {
    pub fn opened(&self, ok: bool) {
        lock(&self.st).opened = Some(ok);
        self.cv.notify_all();
    }
    pub fn frame(&self, f: GpuFrame) {
        let mut g = lock(&self.st);
        // Lo que se acumula sin que el reproductor lo recoja lo limita el proceso de GPU, que
        // no guarda mas de una docena; aqui se acota igual.
        if g.frames.len() < 64 {
            g.frames.push_back(f);
        }
        drop(g);
        self.cv.notify_all();
    }
    pub fn drained(&self, generation: u32) {
        lock(&self.st).drained = Some(generation);
        self.cv.notify_all();
    }
    pub fn ready(&self) {
        lock(&self.st).ready = true;
        self.cv.notify_all();
    }

    /// Espera el aviso de [`Self::ready`] como mucho `timeout` (y lo consume). Cerrar el
    /// reproductor acaba la espera sin el.
    pub fn wait_ready(&self, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        let mut g = lock(&self.st);
        while !g.ready {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() || g.closed {
                return false;
            }
            g = self.cv.wait_timeout(g, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        g.ready = false;
        true
    }

    /// Si llego el aviso de [`Self::ready`] (y lo consume).
    pub fn take_ready(&self) -> bool {
        std::mem::take(&mut lock(&self.st).ready)
    }

    /// Se cerro el reproductor: las esperas en curso y las siguientes acaban.
    pub fn close(&self) {
        lock(&self.st).closed = true;
        self.cv.notify_all();
    }

    /// El navegador retira la GPU (o la perdio). Un aviso de [`Self::ready`] anterior queda sin
    /// efecto: lo que vale es el ultimo que dio el navegador (si no, uno repetido que llego con el
    /// video ya en la GPU lo devolveria alli en cuanto pasara a software).
    pub fn lost(&self) {
        let mut g = lock(&self.st);
        g.lost = true;
        g.ready = false;
        drop(g);
        self.cv.notify_all();
    }
}

/// Si se deja de esperar al proceso de GPU tras `idle` sin fotogramas.
fn gives_up(fallback: bool, idle: Duration) -> bool {
    fallback && idle > STALL_TIMEOUT
}

/// Si hay decodificador en el proceso de medios al que pasar: no para HEVC ni para VP9 de mas de
/// lo que se decodifica por software.
fn has_software(codec: u8, width: u32, height: u32) -> bool {
    match codec {
        rsm_protocol::gpu::VIDEO_CODEC_HEVC => false,
        rsm_protocol::gpu::VIDEO_CODEC_VP9 => rsm_media::vp9::software_ok(width, height),
        _ => true,
    }
}

fn lost_error() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "proceso de GPU perdido")
}

pub struct Remote {
    player: u32,
    chan: Arc<Channel>,
    shared: Arc<Shared>,
    generation: u32,
    in_flight: usize,
    draining: bool,
    /// Ultima vez que volvio un fotograma (o que se abrio).
    progress: Instant,
    /// Ya se aviso del cierre ([`Self::close`]).
    closed: bool,
    /// Hay decodificador por software al que pasar si este se atasca ([`STALL_TIMEOUT`]).
    fallback: bool,
    pub width: u32,
    pub height: u32,
}

impl Remote {
    /// Abre el decodificador en el proceso de GPU y espera su respuesta.
    pub fn open(player: u32, chan: Arc<Channel>, shared: Arc<Shared>, codec: u8, width: u32, height: u32, config: Vec<u8>) -> io::Result<Remote> {
        {
            // Lo de una apertura anterior no cuenta; el cierre del reproductor, si: si llego antes
            // de empezar, no se espera a nada.
            let mut g = lock(&shared.st);
            let closed = g.closed;
            *g = State { closed, ..State::default() };
            if closed {
                return Err(lost_error());
            }
        }
        chan.send(&FromMedia::GpuOpen { player, codec, width, height, config: Bytes(config) }.encode()).map_err(|_| lost_error())?;
        let mut g = lock(&shared.st);
        loop {
            if g.lost || g.closed {
                return Err(lost_error());
            }
            match g.opened {
                Some(true) => break,
                Some(false) => return Err(io::Error::new(io::ErrorKind::Unsupported, "el proceso de GPU no abre este video")),
                None => {}
            }
            g = shared.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        drop(g);
        let fallback = has_software(codec, width, height);
        Ok(Remote { player, chan, shared, generation: 0, in_flight: 0, draining: false, progress: Instant::now(), closed: false, fallback, width, height })
    }

    /// Sin fotogramas de vuelta desde hace [`STALL_TIMEOUT`], y con otro decodificador al que pasar.
    fn stalled(&self) -> bool {
        gives_up(self.fallback, self.progress.elapsed())
    }

    fn send(&self, m: FromMedia) -> io::Result<()> {
        self.chan.send(&m.encode()).map_err(|_| lost_error())
    }

    /// Entrega una muestra. `false`: hay que recoger fotogramas antes de repetirla.
    pub fn push(&mut self, p: &Packet) -> io::Result<bool> {
        {
            let mut g = lock(&self.shared.st);
            if g.lost || g.closed {
                return Err(lost_error());
            }
            if self.in_flight >= MAX_IN_FLIGHT && g.frames.is_empty() {
                // Espera breve a que vuelva algo: sin ella el reproductor giraria en vacio.
                g = self.shared.cv.wait_timeout(g, Duration::from_millis(20)).unwrap_or_else(|e| e.into_inner()).0;
                if g.frames.is_empty() {
                    if self.stalled() {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "el proceso de GPU no entrega fotogramas"));
                    }
                    return Ok(false);
                }
            }
            if self.in_flight >= MAX_IN_FLIGHT {
                if g.frames.is_empty() && self.stalled() {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "el proceso de GPU no entrega fotogramas"));
                }
                return Ok(false);
            }
        }
        let data = p.to_vec()?;
        if data.is_empty() {
            return Ok(true);
        }
        if data.len() > rsm_protocol::gpu::MAX_GPU_PACKET {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "muestra de video demasiado grande"));
        }
        self.send(FromMedia::GpuPacket {
            player: self.player,
            generation: self.generation,
            time: p.time.max(0),
            duration: p.duration(),
            key: p.keyframe,
            data: Bytes(data),
        })?;
        self.in_flight += 1;
        Ok(true)
    }

    /// Siguiente fotograma ya decodificado, o `None` si hace falta mas entrada.
    pub fn pull(&mut self) -> io::Result<Option<GpuFrame>> {
        let mut g = lock(&self.shared.st);
        loop {
            if g.lost || g.closed {
                return Err(lost_error());
            }
            while let Some(f) = g.frames.pop_front() {
                if f.generation == self.generation {
                    self.in_flight = self.in_flight.saturating_sub(1);
                    self.progress = Instant::now();
                    return Ok(Some(f));
                }
            }
            // Vaciando: lo retenido sale antes del aviso de fin; hasta entonces se espera.
            if !self.draining || g.drained == Some(self.generation) {
                return Ok(None);
            }
            g = self.shared.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub fn drain(&mut self) {
        self.draining = true;
        let _ = self.send(FromMedia::GpuDrain { player: self.player, generation: self.generation });
    }

    /// Descarta lo pendiente (tras un salto).
    pub fn flush(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        (self.in_flight, self.draining, self.progress) = (0, false, Instant::now());
        lock(&self.shared.st).frames.clear();
        let _ = self.send(FromMedia::GpuFlush { player: self.player, generation: self.generation });
    }

    pub fn show(&self, frame: u32) {
        let _ = self.send(FromMedia::GpuShow { player: self.player, frame });
    }

    pub fn release(&self, frame: u32) {
        let _ = self.send(FromMedia::GpuRelease { player: self.player, frame });
    }
}

impl Remote {
    /// Cierra el flujo del proceso de GPU ya, antes de abrir otro para el mismo reproductor (el
    /// cierre al soltarlo llegaria despues y cerraria el nuevo).
    pub fn close(&mut self) {
        if !std::mem::replace(&mut self.closed, true) {
            let _ = self.send(FromMedia::GpuClose { player: self.player });
        }
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un proceso de GPU que tarda (equipo cargado) solo hace pasar a software lo que tiene
    /// software: HEVC sigue esperando, que rendirse era romper el video.
    #[test]
    fn only_videos_with_software_give_up_on_a_slow_gpu_process() {
        assert!(!gives_up(true, Duration::from_secs(1)));
        assert!(gives_up(true, STALL_TIMEOUT + Duration::from_millis(1)));
        assert!(!gives_up(false, Duration::from_secs(600)));
        use rsm_protocol::gpu::{VIDEO_CODEC_H264, VIDEO_CODEC_HEVC, VIDEO_CODEC_VP9};
        assert!(has_software(VIDEO_CODEC_H264, 3840, 2160));
        assert!(!has_software(VIDEO_CODEC_HEVC, 640, 360));
        assert!(has_software(VIDEO_CODEC_VP9, 1920, 1080));
        assert!(has_software(VIDEO_CODEC_VP9, 1080, 1920));
        assert!(!has_software(VIDEO_CODEC_VP9, 2560, 1440));
    }

    /// `GpuReady` repetido no cuenta dos veces, y uno anterior a `GpuLost` ya no vale.
    #[test]
    fn repeated_gpu_ready_is_idempotent_and_lost_revokes_it() {
        let s = Shared::default();
        s.ready();
        s.ready();
        assert!(s.take_ready());
        assert!(!s.take_ready(), "dos avisos seguidos son uno");
        s.ready();
        s.lost();
        assert!(!s.take_ready(), "retirado despues");
        s.lost();
        s.ready();
        assert!(s.take_ready(), "permitido otra vez despues");
    }
}
