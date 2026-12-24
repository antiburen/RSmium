//! Una guardada: sus trozos (en memoria o cifrados en un temporal) y quienes la leen. Su cerrojo
//! solo guarda estado en memoria: el disco se escribe y se lee sin el, y quien manda a los
//! lectores y suelta los archivos es el hilo del almacen.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

use rsm_net::isolation::Coep;
use rsm_net::{BlockReason, Canceller, Event, Feed, Feeder, Fetch, NetError, RedirectMode, Request, ResponseHead};
use rsm_sys::crypto::keys::{aes_gcm_decrypt, aes_gcm_encrypt};
use rsm_sys::scratch::{Scratch, sweep};

use crate::{allowed, done, lock};

/// Bytes que un lector tiene sin consumir antes de dejar de mandarle mas.
pub(crate) const WINDOW: usize = 256 << 10;
/// Trozo mayor de los que se guardan (y de cada envio).
pub(crate) const PIECE: usize = 64 << 10;

pub(crate) type Slot = Arc<Mutex<Body>>;

/// Lo que hace el hilo del almacen.
pub(crate) enum Job {
    /// Mandar a los lectores de una.
    Pump(Slot),
    Drop(Trash),
    /// Borrar lo que quedara en la carpeta.
    Sweep,
    #[cfg(test)]
    Barrier(Sender<()>),
}

/// Lo que al soltarse toca disco o red.
#[must_use]
#[derive(Default)]
pub(crate) struct Trash {
    cancel: Option<Canceller>,
    rest: Option<Box<Fetch>>,
    file: Option<Arc<Scratch>>,
}

fn work(jobs: Receiver<Job>, dir: PathBuf) {
    for job in jobs {
        match job {
            Job::Pump(slot) => pump(&slot),
            Job::Drop(t) => {
                if let Some(c) = t.cancel {
                    c.cancel();
                }
                drop((t.rest, t.file));
            }
            Job::Sweep => sweep(&dir),
            #[cfg(test)]
            Job::Barrier(to) => drop(to.send(())),
        }
    }
}

/// Un trozo de un cuerpo.
#[derive(Clone)]
pub(crate) enum Piece {
    Ram(Arc<[u8]>),
    /// Cifrado en el temporal, con su marca detras.
    Disk {
        at: u64,
        len: usize,
        nonce: u64,
    },
}

fn iv(nonce: u64) -> [u8; 12] {
    let mut iv = [0u8; 12];
    iv[..8].copy_from_slice(&nonce.to_le_bytes());
    iv
}

/// Donde van los cuerpos.
pub(crate) struct Room {
    pub(crate) ram: AtomicUsize,
    ram_cap: usize,
    dir: PathBuf,
    /// Con la que se cifra lo que va a disco.
    seal: Option<[u8; 32]>,
    nonce: AtomicU64,
    jobs: Sender<Job>,
    /// Para parar el disco en las pruebas.
    #[cfg(test)]
    pub(crate) stall: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl Room {
    /// Con su hilo, que acaba cuando no queda nada que lo nombre.
    pub(crate) fn start(dir: PathBuf, ram_cap: usize, seal: Option<[u8; 32]>) -> Arc<Room> {
        let (jobs, inbox) = channel();
        let swept = dir.clone();
        std::thread::spawn(move || work(inbox, swept));
        Arc::new(Room {
            ram: AtomicUsize::new(0),
            ram_cap,
            dir,
            seal,
            nonce: AtomicU64::new(0),
            jobs,
            #[cfg(test)]
            stall: Mutex::new(None),
        })
    }

    pub(crate) fn send(&self, job: Job) {
        // Sin hilo no hay a quien: se queda sin hacer.
        let _ = self.jobs.send(job);
    }

    pub(crate) fn dispose(&self, trash: Trash) {
        if trash.cancel.is_some() || trash.rest.is_some() || trash.file.is_some() {
            self.send(Job::Drop(trash));
        }
    }

    #[cfg(test)]
    fn disk(&self) {
        let stall = lock(&self.stall).clone();
        if let Some(wait) = stall {
            wait();
        }
    }

    /// Cifra y escribe `data` detras de `at`: el archivo, su fin y el trozo.
    fn write(&self, file: Option<Arc<Scratch>>, at: u64, data: &[u8]) -> Option<(Arc<Scratch>, u64, Piece)> {
        #[cfg(test)]
        self.disk();
        let nonce = self.nonce.fetch_add(1, Ordering::Relaxed);
        let (mut sealed, tag) = aes_gcm_encrypt(self.seal.as_ref()?, &iv(nonce), &[], data).ok()?;
        sealed.extend_from_slice(&tag);
        let file = match file {
            Some(f) => f,
            None => Arc::new(Scratch::create(&self.dir).ok()?),
        };
        file.write_at(&sealed, at).ok()?;
        Some((file, at + sealed.len() as u64, Piece::Disk { at, len: data.len(), nonce }))
    }

    fn read(&self, piece: &Piece, file: Option<&Scratch>) -> Option<Vec<u8>> {
        match piece {
            Piece::Ram(d) => Some(d.to_vec()),
            Piece::Disk { at, len, nonce } => {
                #[cfg(test)]
                self.disk();
                let mut sealed = vec![0; len + 16];
                file?.read_at(&mut sealed, *at).ok()?;
                let tag: [u8; 16] = sealed.split_off(*len).try_into().ok()?;
                aes_gcm_decrypt(self.seal.as_ref()?, &iv(*nonce), &[], &sealed, &tag).ok()
            }
        }
    }
}

const EVICTED: usize = usize::MAX;

/// Cuantos leen una guardada, o que ya se desalojo.
#[derive(Default)]
pub(crate) struct Readers(AtomicUsize);

impl Readers {
    fn pin(self: &Arc<Readers>) -> Option<Pin> {
        let more = |n| (n != EVICTED).then(|| n + 1);
        self.0.try_update(Ordering::SeqCst, Ordering::SeqCst, more).ok().map(|_| Pin(self.clone()))
    }

    /// Se la queda quien desaloja si nadie la lee.
    pub(crate) fn claim(&self) -> bool {
        self.0.compare_exchange(0, EVICTED, Ordering::SeqCst, Ordering::SeqCst).is_ok()
    }

    /// Se va aunque la lean.
    pub(crate) fn evict(&self) {
        self.0.store(EVICTED, Ordering::SeqCst);
    }
}

/// Un lector contado.
struct Pin(Arc<Readers>);

impl Drop for Pin {
    fn drop(&mut self) {
        let less = |n| (n != EVICTED).then(|| n - 1);
        let _ = self.0.0.try_update(Ordering::SeqCst, Ordering::SeqCst, less);
    }
}

pub(crate) enum State {
    /// Llega.
    Filling,
    Whole,
    Failed(NetError),
    /// No cabe: lo que queda de la descarga, para quien la de de respuesta (uno solo).
    Over {
        rest: Option<Box<Fetch>>,
        taken: bool,
    },
    /// Ya no se guarda.
    Released,
}

/// Quien la esta recibiendo.
pub(crate) struct Reader {
    id: u64,
    feeder: Feeder,
    /// El trozo siguiente.
    next: usize,
    /// Lo mandado que aun no ha consumido.
    pub(crate) unread: usize,
    _pin: Pin,
}

/// Una respuesta y lo que ha llegado de ella.
pub(crate) struct Body {
    pub(crate) head: Box<ResponseHead>,
    room: Arc<Room>,
    /// De incognito: nada a disco.
    private: bool,
    pub(crate) pieces: Vec<Piece>,
    /// Lo que de `pieces` esta en memoria.
    pub(crate) in_ram: usize,
    /// El temporal y lo escrito en el.
    pub(crate) file: Option<Arc<Scratch>>,
    end: u64,
    pub(crate) bytes: usize,
    started: Instant,
    pub(crate) state: State,
    pub(crate) readers: Vec<Reader>,
    reading: Arc<Readers>,
    last_reader: u64,
    /// La descarga que la llena, para cortarla si se suelta.
    pub(crate) download: Option<Canceller>,
}

impl Drop for Body {
    fn drop(&mut self) {
        self.drop_pieces();
    }
}

impl Body {
    pub(crate) fn new(head: Box<ResponseHead>, room: Arc<Room>, private: bool, reading: Arc<Readers>) -> Body {
        let (pieces, readers) = (Vec::new(), Vec::new());
        let (started, state) = (Instant::now(), State::Filling);
        let (in_ram, file, end, bytes, last_reader, download) = (0, None, 0, 0, 0, None);
        Body { head, room, private, pieces, in_ram, file, end, bytes, started, state, readers, reading, last_reader, download }
    }

    pub(crate) fn released(&self) -> bool {
        matches!(self.state, State::Released)
    }

    /// Suelta los trozos; devuelve el archivo, que se cierra (y borra) en el hilo del almacen.
    fn drop_pieces(&mut self) -> Option<Arc<Scratch>> {
        self.pieces = Vec::new();
        self.room.ram.fetch_sub(std::mem::take(&mut self.in_ram), Ordering::Relaxed);
        self.file.take()
    }

    /// Se deja de guardar: quien la estuviera leyendo recibe un error.
    pub(crate) fn release(&mut self) -> Trash {
        self.readers.clear();
        let mut trash = Trash { file: self.drop_pieces(), ..Trash::default() };
        match std::mem::replace(&mut self.state, State::Released) {
            State::Filling => trash.cancel = self.download.take(),
            State::Over { rest, .. } => trash.rest = rest,
            _ => {}
        }
        trash
    }

    /// Que el hilo mande lo que haya a quienes la leen.
    fn wake(&self, slot: &Slot) {
        if !self.readers.is_empty() {
            self.room.send(Job::Pump(slot.clone()));
        }
    }
}

/// Guarda lo que llega (solo lo llama el unico que la llena). `false`: no se pudo.
fn append(slot: &Slot, data: &[u8]) -> bool {
    for chunk in data.chunks(PIECE) {
        let (room, file, end) = {
            let mut body = lock(slot);
            if body.released() {
                return true;
            }
            if body.private || body.room.ram.load(Ordering::Relaxed) + chunk.len() <= body.room.ram_cap {
                body.room.ram.fetch_add(chunk.len(), Ordering::Relaxed);
                body.in_ram += chunk.len();
                body.pieces.push(Piece::Ram(chunk.into()));
                continue;
            }
            (body.room.clone(), body.file.clone(), body.end)
        };
        // Sin el cerrojo: escribir puede tardar.
        let Some((file, end, piece)) = room.write(file, end, chunk) else { return false };
        let mut body = lock(slot);
        if body.released() {
            room.dispose(Trash { file: Some(file), ..Trash::default() });
            return true;
        }
        (body.file, body.end) = (Some(file), end);
        body.pieces.push(piece);
    }
    true
}

/// Llega un trozo.
pub(crate) fn feed(slot: &Slot, data: &[u8]) {
    let kept = append(slot, data);
    let mut body = lock(slot);
    body.bytes += data.len();
    if kept {
        body.wake(slot);
    } else {
        let trash = body.release();
        body.room.dispose(trash);
    }
}

/// Acabo de llegar (bien o mal).
pub(crate) fn finish(slot: &Slot, state: State) {
    let mut body = lock(slot);
    if matches!(body.state, State::Filling) {
        body.state = state;
        body.wake(slot);
    }
}

/// Ya no cabe: de quienes la leen, el mas adelantado sigue de la red (los demas, error), y sin
/// lector la red espera al que venga.
pub(crate) fn overflow(slot: &Slot, rest: Fetch) {
    let mut body = lock(slot);
    if body.released() {
        body.room.dispose(Trash { rest: Some(Box::new(rest)), ..Trash::default() });
        return;
    }
    let first = (0..body.readers.len()).max_by_key(|at| body.readers[*at].next).map(|at| body.readers.swap_remove(at));
    body.readers.clear();
    body.state = State::Over { rest: Some(Box::new(rest)), taken: first.is_some() };
    body.readers.extend(first);
    body.wake(slot);
}

/// Todo el cuerpo.
pub(crate) fn whole(slot: &Slot) -> Option<Vec<u8>> {
    let (room, pieces, file, bytes) = {
        let body = lock(slot);
        if body.released() {
            return None;
        }
        (body.room.clone(), body.pieces.clone(), body.file.clone(), body.bytes)
    };
    let mut out = Vec::with_capacity(bytes);
    for piece in &pieces {
        out.extend(room.read(piece, file.as_deref())?);
    }
    Some(out)
}

/// Manda a cada lector lo que quepa en su ventana, y el fin (o el resto de la red) a quien ya lo
/// tiene todo. Solo en el hilo del almacen: dos a la vez desordenarian.
fn pump(slot: &Slot) {
    loop {
        let (room, id, next, piece, file) = {
            let body = lock(slot);
            let Some(r) = body.readers.iter().find(|r| r.unread < WINDOW && r.next < body.pieces.len()) else { break };
            (body.room.clone(), r.id, r.next, body.pieces[r.next].clone(), body.file.clone())
        };
        let data = room.read(&piece, file.as_deref());
        let mut body = lock(slot);
        let Some(at) = body.readers.iter().position(|r| r.id == id && r.next == next) else { continue };
        match data {
            Some(data) => {
                let r = &mut body.readers[at];
                r.unread += data.len();
                r.next += 1;
                r.feeder.send(Event::Data(data));
            }
            // Al soltarlo, error de red.
            None => drop(body.readers.swap_remove(at)),
        }
    }
    loop {
        let mut body = lock(slot);
        let Some(at) = body.readers.iter().position(|r| r.next >= body.pieces.len()) else { return };
        let end = match &mut body.state {
            State::Whole => None,
            State::Failed(e) => Some(Event::Error(e.clone())),
            State::Over { rest, .. } => {
                if let Some(rest) = rest.take() {
                    let r = body.readers.swap_remove(at);
                    let file = body.drop_pieces();
                    body.room.dispose(Trash { file, ..Trash::default() });
                    drop(body);
                    r.feeder.hand_over(*rest);
                }
                return;
            }
            State::Filling | State::Released => return,
        };
        let end = end.unwrap_or_else(|| done(body.bytes as u64, body.started));
        body.readers.swap_remove(at).feeder.send(end);
    }
}

/// Lo que dice un lector: cuanto ha consumido o que ya no la quiere.
fn told(slot: &Slot, id: u64, feed: Feed) {
    let mut body = lock(slot);
    let Some(at) = body.readers.iter().position(|r| r.id == id) else { return };
    match feed {
        Feed::Read(n) => {
            body.readers[at].unread = body.readers[at].unread.saturating_sub(n);
            body.wake(slot);
        }
        Feed::Closed => {
            body.readers.swap_remove(at);
            // Quien iba a seguir de la red ya no la quiere: nadie mas la recibira.
            if body.readers.is_empty()
                && let State::Over { rest, taken: true } = &mut body.state
                && let Some(rest) = rest.take()
            {
                let trash = Trash { rest: Some(rest), file: body.drop_pieces(), cancel: None };
                body.room.dispose(trash);
            }
        }
    }
}

fn listener(body: Weak<Mutex<Body>>, id: u64) -> impl Fn(Feed) + Send + Sync + 'static {
    move |feed| {
        if let Some(body) = body.upgrade() {
            told(&body, id, feed);
        }
    }
}

/// La da a quien lee `request`, con sus propias reglas. `Err`: ya no queda entera. No toca el
/// disco: el cuerpo lo manda el hilo del almacen.
pub(crate) fn deliver(slot: &Slot, feeder: Feeder, request: &Request) -> Result<(), Feeder> {
    let mut body = lock(slot);
    if matches!(body.state, State::Over { taken: true, .. } | State::Released) {
        return Err(feeder);
    }
    let head = &body.head;
    let blocked = match request.embedder_policy {
        Coep::UnsafeNone => false,
        Coep::RequireCorp => !head.embeddable,
        Coep::Credentialless => !head.embeddable && head.credentials,
    };
    let refuse = if blocked {
        Some(BlockReason::Coep)
    } else if !allowed(request, &head.url) {
        Some(BlockReason::Csp)
    } else {
        None
    };
    if let Some(why) = refuse {
        feeder.send(Event::Error(NetError::Blocked(why)));
        return Ok(());
    }
    if head.url_list.len() > 1 && request.redirect != RedirectMode::Follow {
        return Ok(());
    }
    let Some(pin) = body.reading.pin() else { return Err(feeder) };
    feeder.send(Event::Head(body.head.clone()));
    if let State::Over { taken, .. } = &mut body.state {
        *taken = true;
    }
    body.last_reader += 1;
    let id = body.last_reader;
    let (next, tail) = Fetch::fed(listener(Arc::downgrade(slot), id));
    body.readers.push(Reader { id, feeder: next, next: 0, unread: 0, _pin: pin });
    drop(body);
    // Fuera del cerrojo: si ya nadie lee, avisa enseguida.
    feeder.hand_over(tail);
    lock(slot).wake(slot);
    Ok(())
}
