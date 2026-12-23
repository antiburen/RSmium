//! Formato de la memoria compartida de un reproductor.
//!
//! Tres bloques, todos creados por el navegador:
//!
//! - **Control** ([`Control`]): el reloj de reproduccion (lo escribe el navegador, que tiene
//!   el dispositivo de audio) y el estado del decodificador (lo escribe el proceso de medios).
//!   El renderer lo lee.
//! - **Fotogramas** ([`FrameWriter`], [`FrameReader`]): tres huecos NV12; el proceso de medios
//!   escribe siempre en uno que no es el publicado y el renderer lee el publicado.
//! - **Audio** ([`RingWriter`], [`RingReader`]): anillo de muestras `f32` estereo, del proceso
//!   de medios al navegador.
//!
//! Quien escribe puede ser hostil: los lectores validan cada indice y tamano que leen y nunca
//! confian en que dos lecturas seguidas den lo mismo.

use std::sync::atomic::Ordering;

/// Memoria compartida entre procesos. Los accesos fuera de rango fallan sin panico.
pub trait SharedBytes {
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn read(&self, offset: usize, dst: &mut [u8]) -> bool;
    fn write(&self, offset: usize, src: &[u8]) -> bool;
    fn load_u32(&self, offset: usize) -> u32;
    fn load_u64(&self, offset: usize) -> u64;
    fn store_u32(&self, offset: usize, v: u32);
    fn store_u64(&self, offset: usize, v: u64);
}

/// Memoria local con la misma interfaz (pruebas y reproduccion dentro de un solo proceso).
pub struct LocalBytes {
    words: Vec<std::sync::atomic::AtomicU64>,
    len: usize,
}

impl LocalBytes {
    pub fn new(len: usize) -> LocalBytes {
        LocalBytes { words: (0..len.div_ceil(8)).map(|_| std::sync::atomic::AtomicU64::new(0)).collect(), len }
    }

    fn byte(&self, i: usize) -> u8 {
        (self.words[i / 8].load(Ordering::Relaxed) >> (i % 8 * 8)) as u8
    }

    fn set_byte(&self, i: usize, v: u8) {
        let shift = i % 8 * 8;
        let w = &self.words[i / 8];
        let _ = w.try_update(Ordering::Relaxed, Ordering::Relaxed, |old| Some((old & !(0xFF << shift)) | (u64::from(v) << shift)));
    }
}

impl SharedBytes for LocalBytes {
    fn len(&self) -> usize {
        self.len
    }
    fn read(&self, offset: usize, dst: &mut [u8]) -> bool {
        if offset.checked_add(dst.len()).is_none_or(|e| e > self.len) {
            return false;
        }
        for (i, d) in dst.iter_mut().enumerate() {
            *d = self.byte(offset + i);
        }
        true
    }
    fn write(&self, offset: usize, src: &[u8]) -> bool {
        if offset.checked_add(src.len()).is_none_or(|e| e > self.len) {
            return false;
        }
        for (i, s) in src.iter().enumerate() {
            self.set_byte(offset + i, *s);
        }
        true
    }
    fn load_u32(&self, offset: usize) -> u32 {
        let mut b = [0u8; 4];
        self.read(offset, &mut b);
        u32::from_le_bytes(b)
    }
    fn load_u64(&self, offset: usize) -> u64 {
        let mut b = [0u8; 8];
        self.read(offset, &mut b);
        u64::from_le_bytes(b)
    }
    fn store_u32(&self, offset: usize, v: u32) {
        self.write(offset, &v.to_le_bytes());
    }
    fn store_u64(&self, offset: usize, v: u64) {
        self.write(offset, &v.to_le_bytes());
    }
}

impl<T: SharedBytes + ?Sized> SharedBytes for std::sync::Arc<T> {
    fn len(&self) -> usize {
        (**self).len()
    }
    fn read(&self, offset: usize, dst: &mut [u8]) -> bool {
        (**self).read(offset, dst)
    }
    fn write(&self, offset: usize, src: &[u8]) -> bool {
        (**self).write(offset, src)
    }
    fn load_u32(&self, offset: usize) -> u32 {
        (**self).load_u32(offset)
    }
    fn load_u64(&self, offset: usize) -> u64 {
        (**self).load_u64(offset)
    }
    fn store_u32(&self, offset: usize, v: u32) {
        (**self).store_u32(offset, v)
    }
    fn store_u64(&self, offset: usize, v: u64) {
        (**self).store_u64(offset, v)
    }
}

impl<T: SharedBytes + ?Sized> SharedBytes for Box<T> {
    fn len(&self) -> usize {
        (**self).len()
    }
    fn read(&self, offset: usize, dst: &mut [u8]) -> bool {
        (**self).read(offset, dst)
    }
    fn write(&self, offset: usize, src: &[u8]) -> bool {
        (**self).write(offset, src)
    }
    fn load_u32(&self, offset: usize) -> u32 {
        (**self).load_u32(offset)
    }
    fn load_u64(&self, offset: usize) -> u64 {
        (**self).load_u64(offset)
    }
    fn store_u32(&self, offset: usize, v: u32) {
        (**self).store_u32(offset, v)
    }
    fn store_u64(&self, offset: usize, v: u64) {
        (**self).store_u64(offset, v)
    }
}

// ---------------------------------------------------------------------------------------
// Control
// ---------------------------------------------------------------------------------------

/// Tamano del bloque de control.
pub const CONTROL_LEN: usize = 4096;

const C_CLOCK: usize = 8;
const C_CLOCK_FLAGS: usize = 16;
const C_CLOCK_SERIAL: usize = 24;
const C_FRAME_SEQ: usize = 32;
const C_MEDIA_FLAGS: usize = 40;
const C_BLOCKED: usize = 44;
const C_LEVEL: usize = 48;
const C_STATS: usize = 56;
/// Detras de los contadores (`C_STATS + STATS * 4` = 88).
const C_VIDEO_LIMIT: usize = 96;
const C_FRAMES_DECODED: usize = 104;
const C_FRAMES_DROPPED: usize = 108;
const C_FRAME_SIZE: usize = 112;
const C_FRAME_TIME: usize = 120;

/// Contadores del bucle del reproductor (diagnostico de CPU): vueltas, vueltas sin esperar,
/// lecturas de muestras, fotogramas de video decodificados, y microsegundos (de reloj) dentro de
/// la lectura de muestras, de la entrega al decodificador, de la recogida de fotogramas y de su
/// publicacion.
pub const STATS: usize = 8;

/// El reloj avanza (reproduciendo y con datos).
pub const CLOCK_RUNNING: u32 = 1;
/// El proceso de medios se quedo sin datos decodificados: el reloj debe esperar.
pub const MEDIA_STARVING: u32 = 1;
/// Ya no habra mas datos: lo que queda en las colas es el final.
pub const MEDIA_FINISHED: u32 = 2;
/// No se escribira mas audio en este tramo: un anillo vacio ya no es falta de datos.
pub const MEDIA_AUDIO_DONE: u32 = 8;

/// Vista del bloque de control.
pub struct Control<M>(pub M);

impl<M: SharedBytes> Control<M> {
    pub fn valid(&self) -> bool {
        self.0.len() >= CONTROL_LEN
    }

    /// Tiempo de reproduccion en unidades de 100 ns.
    pub fn clock(&self) -> i64 {
        (self.0.load_u64(C_CLOCK) as i64).max(0)
    }

    pub fn running(&self) -> bool {
        self.0.load_u32(C_CLOCK_FLAGS) & CLOCK_RUNNING != 0
    }

    /// Cambia cada vez que el navegador escribe el reloj.
    pub fn clock_serial(&self) -> u32 {
        self.0.load_u32(C_CLOCK_SERIAL)
    }

    /// Lo escribe solo el navegador.
    pub fn set_clock(&self, ticks: i64, running: bool) {
        self.0.store_u64(C_CLOCK, ticks.max(0) as u64);
        self.0.store_u32(C_CLOCK_FLAGS, if running { CLOCK_RUNNING } else { 0 });
        self.0.store_u32(C_CLOCK_SERIAL, self.0.load_u32(C_CLOCK_SERIAL).wrapping_add(1));
    }

    /// Fotogramas publicados hasta ahora.
    pub fn frame_seq(&self) -> u32 {
        self.0.load_u32(C_FRAME_SEQ)
    }

    /// Tamano en pixeles (sin estirar) del ultimo fotograma mostrado. Con pixeles que no son
    /// cuadrados no es el tamano natural del video. `None` antes del primero.
    pub fn frame_size(&self) -> Option<(u32, u32)> {
        let v = self.0.load_u64(C_FRAME_SIZE);
        let (w, h) = ((v >> 32) as u32, v as u32);
        (w > 0 && h > 0 && w.max(h) <= crate::MAX_VIDEO_SIDE).then_some((w, h))
    }

    /// Lo escribe solo el proceso de medios, antes de publicar el fotograma.
    /// Posicion del ultimo fotograma publicado, en pasos de [`crate::TICKS`].
    pub fn frame_time(&self) -> i64 {
        self.0.load_u64(C_FRAME_TIME) as i64
    }

    pub fn set_frame_time(&self, time: i64) {
        self.0.store_u64(C_FRAME_TIME, time as u64);
    }

    pub fn set_frame_size(&self, w: u32, h: u32) {
        self.0.store_u64(C_FRAME_SIZE, u64::from(w) << 32 | u64::from(h));
    }

    pub fn media_flags(&self) -> u32 {
        self.0.load_u32(C_MEDIA_FLAGS)
    }

    /// Lo escribe solo el proceso de medios.
    pub fn set_media_flags(&self, flags: u32) {
        self.0.store_u32(C_MEDIA_FLAGS, flags);
    }

    /// El decodificador espera bytes de la red. Va aparte de las demas banderas porque lo
    /// escribe otro hilo del proceso de medios.
    pub fn blocked(&self) -> bool {
        self.0.load_u32(C_BLOCKED) != 0
    }

    pub fn set_blocked(&self, on: bool) {
        self.0.store_u32(C_BLOCKED, u32::from(on));
    }

    /// Hay un fotograma nuevo. Lo hace [`FrameWriter::publish`] y, para los que se quedan en la
    /// GPU (que no pasan por el anillo), el reproductor al mostrarlos.
    pub fn bump_frame_seq(&self) {
        self.0.store_u32(C_FRAME_SEQ, self.0.load_u32(C_FRAME_SEQ).wrapping_add(1));
    }

    /// Nivel de lo ultimo que salio por el dispositivo (energia media por muestra, en bits de
    /// `f32`). Lo escribe el navegador; sirve para comprobar que algo suena o que no.
    pub fn level(&self) -> f32 {
        let v = f32::from_bits(self.0.load_u32(C_LEVEL));
        if v.is_finite() { v.max(0.0) } else { 0.0 }
    }

    pub fn set_level(&self, v: f32) {
        self.0.store_u32(C_LEVEL, v.to_bits());
    }

    /// Suma uno al contador `which` (`< STATS`). Lo escribe solo el proceso de medios.
    pub fn count(&self, which: usize) {
        self.add(which, 1);
    }

    /// Suma `n` al contador `which` (`< STATS`).
    pub fn add(&self, which: usize, n: u32) {
        if which < STATS {
            let at = C_STATS + which * 4;
            self.0.store_u32(at, self.0.load_u32(at).wrapping_add(n));
        }
    }

    pub fn stats(&self) -> [u32; STATS] {
        std::array::from_fn(|i| self.0.load_u32(C_STATS + i * 4))
    }

    /// Fin de la imagen que hay por delante del reloj cuando la pagina aun puede anadir mas (Media
    /// Source Extensions), en unidades de 100 ns: el reloj no pasa de ahi aunque quede sonido.
    /// `None`: sin tope. Lo escribe solo el proceso de medios.
    pub fn video_limit(&self) -> Option<i64> {
        let v = self.0.load_u64(C_VIDEO_LIMIT) as i64;
        (v > 0).then_some(v)
    }

    pub fn set_video_limit(&self, limit: Option<i64>) {
        self.0.store_u64(C_VIDEO_LIMIT, limit.map_or(0, |l| l.max(1) as u64));
    }

    /// Fotogramas de video decodificados y, de ellos, los que tocaba mostrar y se saltaron por
    /// llegar tarde (`getVideoPlaybackQuality`). Los escribe solo el proceso de medios.
    pub fn video_frames(&self) -> (u32, u32) {
        (self.0.load_u32(C_FRAMES_DECODED), self.0.load_u32(C_FRAMES_DROPPED))
    }

    pub fn frame_decoded(&self) {
        self.0.store_u32(C_FRAMES_DECODED, self.0.load_u32(C_FRAMES_DECODED).wrapping_add(1));
    }

    pub fn frames_dropped(&self, n: u32) {
        if n > 0 {
            self.0.store_u32(C_FRAMES_DROPPED, self.0.load_u32(C_FRAMES_DROPPED).wrapping_add(n));
        }
    }
}

// ---------------------------------------------------------------------------------------
// Fotogramas
// ---------------------------------------------------------------------------------------

/// Huecos de la memoria de fotogramas.
pub const FRAME_SLOTS: usize = 3;
const F_HEADER: usize = 64;
const F_FRONT: usize = 8;
const SLOT_HEADER: usize = 32;
/// Lado maximo de un fotograma compartido.
pub const MAX_FRAME_SIDE: u32 = 8192;

/// Geometria de la memoria de fotogramas para video de `width` x `height`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameLayout {
    pub width: u32,
    pub height: u32,
}

impl FrameLayout {
    pub fn new(width: u32, height: u32) -> Option<FrameLayout> {
        let ok = (1..=MAX_FRAME_SIDE).contains(&width) && (1..=MAX_FRAME_SIDE).contains(&height);
        ok.then_some(FrameLayout { width, height })
    }
    /// Ancho de fila de ambos planos (par).
    pub fn stride(&self) -> usize {
        (self.width as usize).div_ceil(2) * 2
    }
    pub fn chroma_rows(&self) -> usize {
        (self.height as usize).div_ceil(2)
    }
    fn slot_len(&self) -> usize {
        SLOT_HEADER + self.stride() * (self.height as usize + self.chroma_rows())
    }
    pub fn total_len(&self) -> usize {
        F_HEADER + self.slot_len() * FRAME_SLOTS
    }
    fn slot(&self, i: usize) -> usize {
        F_HEADER + self.slot_len() * i
    }
    fn luma(&self, slot: usize, row: usize) -> usize {
        self.slot(slot) + SLOT_HEADER + row * self.stride()
    }
    fn chroma(&self, slot: usize, row: usize) -> usize {
        self.slot(slot) + SLOT_HEADER + (self.height as usize + row) * self.stride()
    }
}

/// Datos de un fotograma publicado.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameInfo {
    pub time: i64,
    pub matrix: u32,
    pub full_range: bool,
    /// Numero de publicacion del hueco.
    pub serial: u32,
}

/// Lado del proceso de medios.
pub struct FrameWriter<M> {
    mem: M,
    layout: FrameLayout,
    front: usize,
    serial: u32,
}

impl<M: SharedBytes> FrameWriter<M> {
    pub fn new(mem: M, layout: FrameLayout) -> Option<FrameWriter<M>> {
        (mem.len() >= layout.total_len()).then(|| FrameWriter { mem, layout, front: 0, serial: 0 })
    }

    pub fn layout(&self) -> FrameLayout {
        self.layout
    }

    /// Escribe un fotograma en un hueco libre y lo publica. `rows` recibe el numero de fila y
    /// devuelve su contenido: primero las de luminancia (`width` bytes) y despues, con
    /// `chroma = true`, las de crominancia entrelazada.
    pub fn publish<C: SharedBytes>(
        &mut self,
        control: &Control<C>,
        time: i64,
        matrix: u32,
        full_range: bool,
        mut rows: impl FnMut(bool, usize, &mut dyn FnMut(&[u8])),
    ) {
        let l = self.layout;
        let slot = (self.front + 1) % FRAME_SLOTS;
        let base = l.slot(slot);
        self.serial = self.serial.wrapping_add(2);
        // Impar mientras se escribe: un lector que llegue tarde lo descarta.
        self.mem.store_u32(base, self.serial | 1);
        self.mem.store_u64(base + 8, time as u64);
        self.mem.store_u32(base + 16, matrix);
        self.mem.store_u32(base + 20, u32::from(full_range));
        let w = l.width as usize;
        for r in 0..l.height as usize {
            let at = l.luma(slot, r);
            rows(false, r, &mut |d| {
                self.mem.write(at, &d[..d.len().min(w)]);
            });
        }
        let cw = l.stride();
        for r in 0..l.chroma_rows() {
            let at = l.chroma(slot, r);
            rows(true, r, &mut |d| {
                self.mem.write(at, &d[..d.len().min(cw)]);
            });
        }
        self.mem.store_u32(base, self.serial & !1);
        self.mem.store_u32(F_FRONT, slot as u32);
        self.front = slot;
        control.bump_frame_seq();
    }
}

/// Lado del renderer.
pub struct FrameReader<M> {
    mem: M,
    layout: FrameLayout,
    y: Vec<u8>,
    uv: Vec<u8>,
    /// Hueco y fila de crominancia que hay en `uv`: dos filas seguidas comparten la misma.
    uv_row: Option<(usize, usize)>,
}

impl<M: SharedBytes> FrameReader<M> {
    pub fn new(mem: M, layout: FrameLayout) -> Option<FrameReader<M>> {
        (mem.len() >= layout.total_len()).then(|| FrameReader { mem, layout, y: vec![0; layout.stride()], uv: vec![0; layout.stride()], uv_row: None })
    }

    pub fn layout(&self) -> FrameLayout {
        self.layout
    }

    /// Matriz de color y rango del fotograma publicado.
    pub fn peek(&self) -> Option<(u32, bool)> {
        let slot = self.mem.load_u32(F_FRONT) as usize;
        let base = (slot < FRAME_SLOTS).then(|| self.layout.slot(slot))?;
        let serial = self.mem.load_u32(base);
        (serial != 0 && serial & 1 == 0).then(|| (self.mem.load_u32(base + 16), self.mem.load_u32(base + 20) != 0))
    }

    /// Empieza a leer el fotograma publicado por filas sueltas. Al acabar, [`Self::intact`]
    /// dice si lo leido es de un solo fotograma.
    pub fn begin(&mut self) -> Option<(usize, FrameInfo)> {
        self.uv_row = None;
        let slot = self.mem.load_u32(F_FRONT) as usize;
        let base = (slot < FRAME_SLOTS).then(|| self.layout.slot(slot))?;
        let serial = self.mem.load_u32(base);
        (serial != 0 && serial & 1 == 0).then(|| {
            let info = FrameInfo {
                time: self.mem.load_u64(base + 8) as i64,
                matrix: self.mem.load_u32(base + 16),
                full_range: self.mem.load_u32(base + 20) != 0,
                serial,
            };
            (slot, info)
        })
    }

    /// Fila `r` de luminancia del hueco `slot` y su fila de crominancia.
    pub fn row(&mut self, slot: usize, r: usize) -> Option<(&[u8], &[u8])> {
        let (l, w) = (self.layout, self.layout.width as usize);
        if slot >= FRAME_SLOTS || r >= l.height as usize {
            return None;
        }
        if self.uv_row != Some((slot, r / 2)) {
            self.uv_row = None;
            if !self.mem.read(l.chroma(slot, r / 2), &mut self.uv) {
                return None;
            }
            self.uv_row = Some((slot, r / 2));
        }
        self.mem.read(l.luma(slot, r), &mut self.y[..w]).then_some((&self.y[..w], &self.uv[..]))
    }

    /// El hueco `slot` sigue teniendo el fotograma `serial`.
    pub fn intact(&self, slot: usize, serial: u32) -> bool {
        slot < FRAME_SLOTS && self.mem.load_u32(self.layout.slot(slot)) == serial
    }

    /// Lee el fotograma publicado: `row` recibe cada fila de luminancia con su fila de
    /// crominancia. `None` si no hay fotograma estable (se estaba escribiendo).
    pub fn read(&mut self, mut row: impl FnMut(usize, &[u8], &[u8])) -> Option<FrameInfo> {
        let l = self.layout;
        let slot = self.mem.load_u32(F_FRONT) as usize;
        if slot >= FRAME_SLOTS {
            return None;
        }
        let base = l.slot(slot);
        let serial = self.mem.load_u32(base);
        if serial == 0 || serial & 1 != 0 {
            return None;
        }
        let info =
            FrameInfo { time: self.mem.load_u64(base + 8) as i64, matrix: self.mem.load_u32(base + 16), full_range: self.mem.load_u32(base + 20) != 0, serial };
        let w = l.width as usize;
        self.uv_row = None;
        for r in 0..l.height as usize {
            if r % 2 == 0 && !self.mem.read(l.chroma(slot, r / 2), &mut self.uv) {
                return None;
            }
            if !self.mem.read(l.luma(slot, r), &mut self.y[..w]) {
                return None;
            }
            row(r, &self.y[..w], &self.uv);
        }
        // Si el hueco cambio mientras se leia, el fotograma puede estar mezclado.
        (self.mem.load_u32(base) == serial).then_some(info)
    }
}

// ---------------------------------------------------------------------------------------
// Audio
// ---------------------------------------------------------------------------------------

const R_WRITE: usize = 0;
const R_READ: usize = 8;
const R_GENERATION: usize = 16;
const R_RATE: usize = 20;
const R_START: usize = 32;
const R_BASE: usize = 40;
const R_HEADER: usize = 64;
/// Bytes de una trama estereo `f32`.
const FRAME_BYTES: usize = 8;

/// Bytes de un anillo con sitio para `frames` tramas.
pub fn ring_len(frames: usize) -> usize {
    R_HEADER + frames * FRAME_BYTES
}

fn ring_capacity(len: usize) -> u64 {
    (len.saturating_sub(R_HEADER) / FRAME_BYTES) as u64
}

/// Lado del proceso de medios: escribe tramas estereo.
pub struct RingWriter<M> {
    mem: M,
    capacity: u64,
    written: u64,
    generation: u32,
}

impl<M: SharedBytes> RingWriter<M> {
    pub fn new(mem: M) -> Option<RingWriter<M>> {
        let capacity = ring_capacity(mem.len());
        (capacity >= 64).then(|| RingWriter { mem, capacity, written: 0, generation: 0 })
    }

    /// Empieza un tramo nuevo (al abrir y tras cada salto): lo escrito y aun no leido se
    /// descarta. `start` es el tiempo de la primera trama que se escribira.
    pub fn begin(&mut self, rate: u32, start: i64) {
        self.mem.store_u32(R_RATE, rate);
        self.mem.store_u64(R_START, start as u64);
        self.mem.store_u64(R_BASE, self.written);
        self.generation = self.generation.wrapping_add(1);
        self.mem.store_u32(R_GENERATION, self.generation);
    }

    /// Tramas que caben ahora mismo.
    pub fn free(&self) -> usize {
        let read = self.mem.load_u64(R_READ).min(self.written);
        (self.capacity - (self.written - read).min(self.capacity)) as usize
    }

    /// Tramas escritas que el navegador aun no ha recogido.
    pub fn queued(&self) -> usize {
        (self.written - self.mem.load_u64(R_READ).min(self.written)).min(self.capacity) as usize
    }

    /// Escribe las tramas que quepan y devuelve cuantas.
    pub fn write(&mut self, samples: &[f32]) -> usize {
        let frames = (samples.len() / 2).min(self.free());
        let mut bytes = [0u8; 1024];
        let mut done = 0;
        while done < frames {
            let at = (self.written % self.capacity) as usize;
            let n = (frames - done).min(self.capacity as usize - at).min(bytes.len() / FRAME_BYTES);
            for (b, s) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(&samples[done * 2..(done + n) * 2]) {
                *b = s.to_le_bytes();
            }
            self.mem.write(R_HEADER + at * FRAME_BYTES, &bytes[..n * FRAME_BYTES]);
            self.written += n as u64;
            done += n;
        }
        self.mem.store_u64(R_WRITE, self.written);
        frames
    }
}

/// Tramo de audio que el lector tiene delante.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub generation: u32,
    pub rate: u32,
    /// Tiempo de la trama `base`.
    pub start: i64,
    pub base: u64,
}

/// Lado del navegador: lee tramas estereo. Lo que escribe el otro lado no es de fiar.
pub struct RingReader<M> {
    mem: M,
    capacity: u64,
    read: u64,
    segment: Segment,
}

impl<M: SharedBytes> RingReader<M> {
    pub fn new(mem: M) -> Option<RingReader<M>> {
        let capacity = ring_capacity(mem.len());
        (capacity >= 64).then(|| RingReader { mem, capacity, read: 0, segment: Segment { generation: 0, rate: 0, start: 0, base: 0 } })
    }

    /// Tramo actual. Si cambio desde la ultima llamada, salta a su comienzo y devuelve `true`.
    pub fn segment(&mut self) -> (Segment, bool) {
        let generation = self.mem.load_u32(R_GENERATION);
        if generation == self.segment.generation {
            return (self.segment, false);
        }
        let s = Segment { generation, rate: self.mem.load_u32(R_RATE), start: self.mem.load_u64(R_START) as i64, base: self.mem.load_u64(R_BASE) };
        // Solo vale si no cambio mientras se leia.
        if self.mem.load_u32(R_GENERATION) != generation {
            return (self.segment, false);
        }
        self.segment = s;
        let write = self.mem.load_u64(R_WRITE);
        // La base no puede ir por detras de lo ya leido ni por delante de lo escrito.
        self.read = s.base.clamp(self.read.min(write), write.max(self.read));
        self.mem.store_u64(R_READ, self.read);
        (s, true)
    }

    /// Tramas leidas del tramo actual.
    pub fn position(&self) -> u64 {
        self.read.saturating_sub(self.segment.base)
    }

    pub fn available(&self) -> usize {
        let write = self.mem.load_u64(R_WRITE);
        if write < self.read { 0 } else { (write - self.read).min(self.capacity) as usize }
    }

    /// Lee hasta `max` tramas y las anade a `out` (saneadas). Devuelve cuantas.
    pub fn read(&mut self, out: &mut Vec<f32>, max: usize) -> usize {
        let frames = self.available().min(max);
        let mut bytes = [0u8; 1024];
        let mut done = 0;
        while done < frames {
            let at = (self.read % self.capacity) as usize;
            let n = (frames - done).min(self.capacity as usize - at).min(bytes.len() / FRAME_BYTES);
            if !self.mem.read(R_HEADER + at * FRAME_BYTES, &mut bytes[..n * FRAME_BYTES]) {
                break;
            }
            out.extend(bytes[..n * FRAME_BYTES].as_chunks::<4>().0.iter().map(|b| {
                let v = f32::from_le_bytes(*b);
                if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }
            }));
            self.read += n as u64;
            done += n;
        }
        self.mem.store_u64(R_READ, self.read);
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn control_block() {
        let c = Control(LocalBytes::new(CONTROL_LEN));
        assert!(c.valid());
        assert_eq!((c.clock(), c.running(), c.frame_seq()), (0, false, 0));
        c.set_clock(12_345, true);
        assert_eq!((c.clock(), c.running(), c.clock_serial()), (12_345, true, 1));
        c.set_clock(-5, false);
        assert_eq!((c.clock(), c.running(), c.clock_serial()), (0, false, 2));
        c.set_media_flags(MEDIA_FINISHED);
        assert_eq!(c.media_flags(), MEDIA_FINISHED);
        c.set_level(f32::NAN);
        assert_eq!(c.level(), 0.0);
        assert!(!Control(LocalBytes::new(16)).valid());
    }

    #[test]
    fn frames_round_trip() {
        for (w, h) in [(1u32, 1u32), (4, 2), (5, 3), (64, 48)] {
            let layout = FrameLayout::new(w, h).unwrap();
            let mem = Arc::new(LocalBytes::new(layout.total_len()));
            let control = Control(LocalBytes::new(CONTROL_LEN));
            let mut writer = FrameWriter::new(mem.clone(), layout).unwrap();
            let mut reader = FrameReader::new(mem, layout).unwrap();
            assert!(reader.read(|_, _, _| {}).is_none(), "sin publicar no hay fotograma");
            for n in 1..=5u8 {
                writer.publish(&control, i64::from(n) * 1000, 1, n % 2 == 0, |chroma, r, put| {
                    let row: Vec<u8> = (0..layout.stride()).map(|x| if chroma { 100 + n } else { (x + r) as u8 + n }).collect();
                    put(&row);
                });
                let mut seen = 0;
                let info = reader
                    .read(|r, y, uv| {
                        seen += 1;
                        assert_eq!(y.len(), w as usize);
                        assert!(y.iter().enumerate().all(|(x, v)| *v == (x + r) as u8 + n));
                        assert!(uv.iter().all(|v| *v == 100 + n));
                    })
                    .unwrap();
                assert_eq!((seen, info.time, info.matrix, info.full_range), (h as usize, i64::from(n) * 1000, 1, n % 2 == 0));
                assert_eq!(control.frame_seq(), u32::from(n));
            }
        }
        assert!(FrameLayout::new(0, 10).is_none());
        assert!(FrameLayout::new(10, 100_000).is_none());
        let small = FrameLayout::new(64, 64).unwrap();
        assert!(FrameWriter::new(LocalBytes::new(100), small).is_none());
        assert!(FrameReader::new(LocalBytes::new(100), small).is_none());
    }

    #[test]
    fn reader_survives_hostile_frame_memory() {
        let layout = FrameLayout::new(8, 8).unwrap();
        let mem = Arc::new(LocalBytes::new(layout.total_len()));
        let mut reader = FrameReader::new(mem.clone(), layout).unwrap();
        mem.store_u32(F_FRONT, 77);
        assert!(reader.read(|_, _, _| {}).is_none());
        mem.store_u32(F_FRONT, 1);
        mem.store_u32(layout.slot(1), 3);
        assert!(reader.read(|_, _, _| {}).is_none(), "numero impar: a medio escribir");
        mem.store_u32(layout.slot(1), 4);
        assert!(reader.read(|_, _, _| {}).is_some());
    }

    #[test]
    fn ring_round_trip_and_wrap() {
        let mem = Arc::new(LocalBytes::new(ring_len(100)));
        let mut w = RingWriter::new(mem.clone()).unwrap();
        let mut r = RingReader::new(mem).unwrap();
        w.begin(48_000, 5_000);
        let (seg, changed) = r.segment();
        assert!(changed);
        assert_eq!((seg.rate, seg.start), (48_000, 5_000));
        let mut next = 0f32;
        let mut expect = 0f32;
        for round in 0..50 {
            let chunk: Vec<f32> = (0..(round % 7 + 1) * 10)
                .flat_map(|_| {
                    next += 1.0;
                    [next / 1e6, -next / 1e6]
                })
                .collect();
            let wrote = w.write(&chunk);
            next -= (chunk.len() / 2 - wrote) as f32;
            let mut out = Vec::new();
            let got = r.read(&mut out, 33);
            assert_eq!(out.len(), got * 2);
            for f in out.as_chunks::<2>().0 {
                expect += 1.0;
                assert_eq!(*f, [expect / 1e6, -expect / 1e6]);
            }
            assert!(w.queued() <= 100);
        }
        assert_eq!(r.position(), expect as u64);
        assert!(!r.segment().1);
    }

    #[test]
    fn ring_flush_discards_unread_audio() {
        let mem = Arc::new(LocalBytes::new(ring_len(1000)));
        let mut w = RingWriter::new(mem.clone()).unwrap();
        let mut r = RingReader::new(mem).unwrap();
        w.begin(44_100, 0);
        r.segment();
        w.write(&[0.5; 400]);
        let mut out = Vec::new();
        r.read(&mut out, 50);
        // Salto: lo pendiente se tira y el tramo nuevo empieza en otro tiempo.
        w.begin(44_100, 9_000_000);
        w.write(&[0.25; 20]);
        let (seg, changed) = r.segment();
        assert!(changed);
        assert_eq!(seg.start, 9_000_000);
        out.clear();
        assert_eq!(r.read(&mut out, 1000), 10);
        assert!(out.iter().all(|s| *s == 0.25));
        assert_eq!(r.position(), 10);
        assert_eq!(w.queued(), 0);
    }

    #[test]
    fn ring_reader_survives_hostile_indices() {
        let mem = Arc::new(LocalBytes::new(ring_len(64)));
        let mut r = RingReader::new(mem.clone()).unwrap();
        mem.store_u64(R_WRITE, u64::MAX);
        mem.store_u64(R_BASE, u64::MAX - 3);
        mem.store_u32(R_RATE, u32::MAX);
        mem.store_u32(R_GENERATION, 9);
        let (seg, changed) = r.segment();
        assert!(changed && seg.rate == u32::MAX);
        let mut out = Vec::new();
        // Nunca mas de la capacidad, y siempre muestras saneadas.
        assert!(r.read(&mut out, 1 << 30) <= 64);
        mem.store_u64(R_WRITE, 0);
        assert_eq!(r.available(), 0);
        mem.write(R_HEADER, &f32::NAN.to_le_bytes());
        mem.write(R_HEADER + 4, &1e30f32.to_le_bytes());
        let mem2 = Arc::new(LocalBytes::new(ring_len(64)));
        mem2.write(R_HEADER, &f32::NAN.to_le_bytes());
        mem2.write(R_HEADER + 4, &1e30f32.to_le_bytes());
        mem2.store_u64(R_WRITE, 1);
        let mut r2 = RingReader::new(mem2).unwrap();
        let mut out = Vec::new();
        assert_eq!(r2.read(&mut out, 8), 1);
        assert_eq!(out, [0.0, 1.0]);
        assert!(RingReader::new(LocalBytes::new(8)).is_none());
    }
}
