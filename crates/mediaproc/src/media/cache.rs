//! Cache acotada de los bytes de un medio, alimentada por el navegador.
//!
//! El demultiplexador lee donde quiere (un MP4 puede tener el indice al final). Si el byte no
//! esta, la cache pide al navegador que siga desde ahi (`Want`), y este alarga la descarga en
//! curso o la reinicia con una peticion de rango. Nunca se pide por adelantado mas que una
//! ventana, y lo menos usado se descarta al pasar del presupuesto.

use super::Shm;
use rsm_media::shared::Control;
use rsm_protocol::media::FromMedia;
use rsm_sys::ipc::Channel;
use rsm_sys::media::ByteSource;
use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

const BLOCK: u64 = 64 << 10;
/// Presupuesto de bytes en memoria por reproductor.
pub const BUDGET: u64 = 16 << 20;
/// Lo que se adelanta mientras no se ha empezado a reproducir, y reproduciendo.
const WINDOW_IDLE: u64 = 2 << 20;
const WINDOW_PLAYING: u64 = 8 << 20;
/// Salto hacia delante que se espera con la descarga en curso en vez de abrir otra.
const NEAR: u64 = 512 << 10;

struct Block {
    data: Vec<u8>,
    used: u64,
}

struct State {
    blocks: BTreeMap<u64, Block>,
    bytes: u64,
    clock: u64,
    length: Option<u64>,
    /// Numero de la descarga en curso y proximo byte que traera.
    number: u32,
    stream: u64,
    /// Hasta donde se le permitio llegar.
    granted: u64,
    /// No hay descarga en curso (termino o fallo).
    idle: bool,
    failed: bool,
    closed: bool,
    playing: bool,
}

pub struct Cache {
    player: u32,
    seekable: bool,
    chan: Arc<Channel>,
    control: Arc<Control<Arc<Shm>>>,
    st: Mutex<State>,
    cv: Condvar,
}

impl Cache {
    pub fn new(player: u32, length: Option<u64>, seekable: bool, chan: Arc<Channel>, control: Arc<Control<Arc<Shm>>>) -> Cache {
        let st = State {
            blocks: BTreeMap::new(),
            bytes: 0,
            clock: 0,
            length,
            number: 0,
            stream: 0,
            granted: 0,
            idle: false,
            failed: false,
            closed: false,
            playing: false,
        };
        Cache { player, seekable, chan, control, st: Mutex::new(st), cv: Condvar::new() }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Bytes recibidos desde `offset`.
    pub fn push(&self, number: u32, offset: u64, mut data: &[u8]) {
        let mut st = self.lock();
        // Restos de una descarga anterior al ultimo salto.
        if number != st.number || offset != st.stream {
            return;
        }
        let mut at = offset;
        while !data.is_empty() {
            let (key, inner) = (at / BLOCK, (at % BLOCK) as usize);
            let n = data.len().min(BLOCK as usize - inner);
            st.clock += 1;
            let used = st.clock;
            let b = st.blocks.entry(key).or_insert_with(|| Block { data: Vec::new(), used });
            let before = b.data.len();
            if inner <= before && inner + n > before {
                b.data.extend_from_slice(&data[before - inner..n]);
            }
            b.used = used;
            let grown = (b.data.len() - before) as u64;
            st.bytes += grown;
            at += n as u64;
            data = &data[n..];
        }
        st.stream = at;
        while st.bytes > BUDGET {
            let Some((&k, _)) = st.blocks.iter().min_by_key(|(_, b)| b.used) else { break };
            if let Some(b) = st.blocks.remove(&k) {
                st.bytes -= b.data.len() as u64;
            }
        }
        drop(st);
        self.cv.notify_all();
    }

    /// La descarga en curso termino en `offset`.
    pub fn end(&self, number: u32, offset: u64, error: bool) {
        let mut st = self.lock();
        if number != st.number || offset != st.stream {
            return;
        }
        st.idle = true;
        if error {
            st.failed = true;
        } else if st.length.is_none() {
            st.length = Some(offset);
        }
        drop(st);
        self.cv.notify_all();
    }

    pub fn close(&self) {
        self.lock().closed = true;
        self.cv.notify_all();
    }

    pub fn closed(&self) -> bool {
        self.lock().closed
    }

    /// Fallo la red (para distinguirlo de un archivo corrupto).
    pub fn failed(&self) -> bool {
        self.lock().failed
    }

    pub fn set_playing(&self) {
        self.lock().playing = true;
    }

    pub fn length(&self) -> Option<u64> {
        self.lock().length
    }

    /// Tramos de bytes en memoria, unidos, como mucho 16.
    pub fn ranges(&self) -> Vec<(u64, u64)> {
        let st = self.lock();
        let mut v: Vec<(u64, u64)> = Vec::new();
        for (k, b) in &st.blocks {
            let (a, e) = (k * BLOCK, k * BLOCK + b.data.len() as u64);
            match v.last_mut() {
                Some(l) if l.1 == a => l.1 = e,
                _ => v.push((a, e)),
            }
        }
        v.truncate(16);
        v
    }

    fn want(&self, st: &State) {
        let m = FromMedia::Want { player: self.player, stream: st.number, offset: st.stream.min(st.granted), upto: st.granted };
        let _ = self.chan.send(&m.encode());
    }

    /// Alarga el permiso de la descarga en curso si la lectura se acerca a su final.
    fn extend(&self, st: &mut State, read_end: u64) {
        let window = if st.playing { WINDOW_PLAYING } else { WINDOW_IDLE };
        let target = read_end.saturating_add(window).min(st.length.unwrap_or(u64::MAX));
        let near = st.stream >= read_end && st.stream - read_end <= window;
        if !st.idle && near && target > st.granted && (target - st.granted >= window / 4 || st.granted <= read_end) {
            st.granted = target;
            self.want(st);
        }
    }
}

impl ByteSource for Cache {
    fn len(&self) -> Option<u64> {
        self.lock().length
    }

    fn seekable(&self) -> bool {
        self.seekable
    }

    fn read_ready(&self, pos: u64, buf: &mut [u8]) -> Option<usize> {
        let mut st = self.lock();
        if st.closed {
            return None;
        }
        let want = st.length.map_or(buf.len() as u64, |l| l.saturating_sub(pos).min(buf.len() as u64)) as usize;
        st.clock += 1;
        let used = st.clock;
        let mut n = 0;
        while n < want {
            let at = pos + n as u64;
            let b = st.blocks.get_mut(&(at / BLOCK))?;
            let have = b.data.get((at % BLOCK) as usize..).filter(|h| !h.is_empty())?;
            b.used = used;
            let k = have.len().min(want - n);
            buf[n..n + k].copy_from_slice(&have[..k]);
            n += k;
        }
        self.extend(&mut st, pos + n as u64);
        Some(n)
    }

    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut st = self.lock();
        let mut blocked = false;
        let mut retries = 0;
        let r = loop {
            if st.closed {
                break Err(io::Error::from(io::ErrorKind::ConnectionAborted));
            }
            if st.length.is_some_and(|l| pos >= l) {
                break Ok(0);
            }
            st.clock += 1;
            let used = st.clock;
            // Copia todo lo contiguo que haya.
            let mut n = 0;
            while n < buf.len() {
                let at = pos + n as u64;
                let Some(b) = st.blocks.get_mut(&(at / BLOCK)) else { break };
                let inner = (at % BLOCK) as usize;
                let Some(have) = b.data.get(inner..).filter(|h| !h.is_empty()) else { break };
                b.used = used;
                let k = have.len().min(buf.len() - n);
                buf[n..n + k].copy_from_slice(&have[..k]);
                n += k;
            }
            if n > 0 {
                self.extend(&mut st, pos + n as u64);
                break Ok(n);
            }
            if st.failed {
                break Err(io::Error::from(io::ErrorKind::ConnectionReset));
            }
            let coming = !st.idle && st.granted > 0 && st.stream <= pos && pos - st.stream <= NEAR;
            if coming {
                self.extend(&mut st, pos);
            } else {
                retries += 1;
                if retries > 4 {
                    break Err(io::Error::from(io::ErrorKind::ConnectionReset));
                }
                let start = pos / BLOCK * BLOCK;
                st.number = st.number.wrapping_add(1).max(1);
                let window = if st.playing { WINDOW_PLAYING } else { WINDOW_IDLE };
                (st.stream, st.idle) = (start, false);
                st.granted = pos.saturating_add(window).min(st.length.unwrap_or(u64::MAX)).max(start);
                self.want(&st);
            }
            if !blocked {
                blocked = true;
                self.control.set_blocked(true);
            }
            st = self.cv.wait(st).unwrap_or_else(|p| p.into_inner());
        };
        if blocked {
            self.control.set_blocked(false);
        }
        r
    }
}
