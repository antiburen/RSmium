//! Conexion HTTP/2: un hilo por conexion es dueno del socket, multiplexa los flujos y
//! aplica control de flujo y limites contra inundaciones.

use super::frame::{self, ErrorCode};
use super::hpack;
use crate::connect::Stream;
use crate::error::{NetError, TimeoutPhase};
use crate::h1::Ctx;
use crate::headers::{Headers, is_token, isomorphic_decode};
use crate::pipe::Feed;
use crate::request::{Body, UploadProgress};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Ventana de recepcion de cada flujo, la que se anuncia (`SETTINGS_INITIAL_WINDOW_SIZE`).
const STREAM_WINDOW: u32 = 1024 * 1024;
/// Ventana de recepcion de la conexion. Las de los flujos suman mas, como en Chrome.
const CONN_WINDOW: u32 = 15 * 1024 * 1024;
/// Tope de lo que una conexion guarda sin leer mas lo que el servidor puede aun mandar. Mientras lo
/// sin leer quepa en lo que este tope pasa de [`CONN_WINDOW`], no le quita ventana a los demas: los
/// cuerpos que nadie lee no los frenan.
const CONN_CAP: usize = 32 * 1024 * 1024;
/// Tabla HPACK que permitimos al servidor.
const HEADER_TABLE: u32 = 4096;
/// Tamano maximo descomprimido de un bloque de cabeceras.
const MAX_HEADER_LIST: usize = 256 * 1024;
/// Tamano maximo comprimido de un bloque (HEADERS + CONTINUATION).
const MAX_HEADER_BLOCK: usize = 256 * 1024;
/// Tramas CONTINUATION maximas por bloque.
const MAX_CONTINUATIONS: usize = 64;
/// Tramas de control (o vacias) por segundo antes de considerar inundacion.
const MAX_CONTROL_PER_SEC: u32 = 1000;
/// Respuestas 1xx por flujo.
const MAX_INFORMATIONAL: u32 = 16;
/// Bytes pendientes de escribir antes de abandonar (el servidor no lee lo que pide).
const MAX_WRITE_BACKLOG: usize = 1024 * 1024;
/// Tandas seguidas de envio antes de volver a leer.
const UPLOAD_ROUNDS: usize = 8;
/// Flujos concurrentes que suponemos hasta recibir SETTINGS.
const DEFAULT_MAX_CONCURRENT: usize = 100;
/// Espera al lector de un cuerpo del disco antes de volver a mirar el socket.
const FEED_POLL: Duration = Duration::from_millis(5);
/// Espera de lectura en cada vuelta del bucle.
const LOOP_POLL: Duration = Duration::from_millis(20);
/// Plazo para recibir los SETTINGS iniciales del servidor.
const SETTINGS_TIMEOUT: Duration = Duration::from_secs(10);
/// Sin recibir nada durante esto, la peticion siguiente va precedida de un PING (como Chrome).
const PING_AFTER: Duration = Duration::from_secs(10);
/// Con un PING sin contestar, el silencio que da la conexion por muerta (como Chrome). Sin esto,
/// una que se corta sin FIN (NAT, cambio de red) se queda en el pool y cada peticion agota su plazo.
const PING_TIMEOUT: Duration = Duration::from_secs(10);

/// Evento de un flujo hacia la peticion que lo espera.
pub(crate) enum StreamEvent {
    Head {
        status: u16,
        headers: Headers,
    },
    Data(Vec<u8>),
    End {
        trailers: Headers,
    },
    /// `retryable`: el servidor no proceso la peticion (GOAWAY o REFUSED_STREAM).
    Error {
        error: NetError,
        retryable: bool,
    },
}

enum Cmd {
    Open {
        key: u64,
        headers: Vec<(Vec<u8>, Vec<u8>)>,
        body: Body,
        progress: Option<UploadProgress>,
        events: Sender<StreamEvent>,
        /// Lo marca el hilo al escribir sus cabeceras.
        sent: Arc<AtomicBool>,
        /// Lo que ya salio de su cuerpo.
        moved: Arc<AtomicUsize>,
    },
    Consumed {
        key: u64,
        n: usize,
    },
    Reset {
        key: u64,
    },
    /// Plazos del PING de las pruebas, para no esperar los de verdad.
    #[cfg(test)]
    PingPolicy {
        after: Duration,
        timeout: Duration,
    },
}

struct Shared {
    usable: AtomicBool,
    active: AtomicUsize,
}

/// Manejador compartible de una conexion HTTP/2.
pub(crate) struct H2Conn {
    tx: Mutex<Sender<Cmd>>,
    shared: Arc<Shared>,
    next_key: AtomicU64,
    pub remote: Option<std::net::SocketAddr>,
    pub tls: Option<rsm_sys::tls::ConnectionInfo>,
}

impl H2Conn {
    /// Envia el prefacio y arranca el hilo de la conexion.
    pub(crate) fn start(stream: Stream, idle_timeout: Duration) -> Result<Arc<H2Conn>, NetError> {
        let remote = stream.tcp().peer_addr().ok();
        let tls = stream.tls_info().cloned();
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared { usable: AtomicBool::new(true), active: AtomicUsize::new(0) });
        let mut worker = Worker::new(stream, rx, shared.clone(), idle_timeout);
        worker.send_preface()?;
        std::thread::Builder::new().name("rsm-h2".into()).spawn(move || worker.run()).map_err(|_| NetError::Io(std::io::ErrorKind::OutOfMemory))?;
        Ok(Arc::new(H2Conn { tx: Mutex::new(tx), shared, next_key: AtomicU64::new(1), remote, tls }))
    }

    pub(crate) fn is_usable(&self) -> bool {
        self.shared.usable.load(Ordering::Acquire)
    }

    /// Abre un flujo. `headers` debe incluir las pseudo-cabeceras en primer lugar.
    pub(crate) fn open(&self, headers: Vec<(Vec<u8>, Vec<u8>)>, body: Body, progress: Option<UploadProgress>) -> Result<H2Stream, NetError> {
        if !self.is_usable() {
            return Err(NetError::ConnectionClosed);
        }
        let key = self.next_key.fetch_add(1, Ordering::Relaxed);
        let (etx, erx) = mpsc::channel();
        let tx = self.tx.lock().map_err(|_| NetError::ConnectionClosed)?.clone();
        let sent = Arc::new(AtomicBool::new(false));
        let moved = Arc::new(AtomicUsize::new(0));
        let open = Cmd::Open { key, headers, body, progress, events: etx, sent: sent.clone(), moved: moved.clone() };
        tx.send(open).map_err(|_| NetError::ConnectionClosed)?;
        Ok(H2Stream { key, rx: erx, tx, sent, moved, finished: false, trailers: Headers::new() })
    }
}

/// Lado de la peticion de un flujo HTTP/2.
pub(crate) struct H2Stream {
    key: u64,
    rx: Receiver<StreamEvent>,
    tx: Sender<Cmd>,
    sent: Arc<AtomicBool>,
    moved: Arc<AtomicUsize>,
    finished: bool,
    pub trailers: Headers,
}

/// Error al esperar la cabecera: indica si se puede reintentar en otra conexion.
pub(crate) struct OpenError {
    pub error: NetError,
    pub retryable: bool,
}

impl H2Stream {
    fn wait(&mut self, ctx: &Ctx, idle: Duration, phase: TimeoutPhase) -> Result<StreamEvent, OpenError> {
        let (mut start, mut moved) = (Instant::now(), self.moved.load(Ordering::Relaxed));
        loop {
            ctx.check().map_err(|e| OpenError { error: e, retryable: false })?;
            // Mientras el cuerpo siga saliendo, el plazo de la respuesta no corre.
            let now = self.moved.load(Ordering::Relaxed);
            if now != moved {
                (start, moved) = (Instant::now(), now);
            }
            if start.elapsed() >= idle {
                return Err(OpenError { error: NetError::Timeout(phase), retryable: false });
            }
            match self.rx.recv_timeout(crate::connect::POLL) {
                Ok(ev) => return Ok(ev),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.finished = true;
                    // Pedida cuando el hilo ya acababa: si no llego a mandarse, se puede repetir.
                    return Err(OpenError { error: NetError::ConnectionClosed, retryable: !self.sent.load(Ordering::Acquire) });
                }
            }
        }
    }

    pub(crate) fn wait_head(&mut self, ctx: &Ctx, timeout: Duration) -> Result<(u16, Headers), OpenError> {
        match self.wait(ctx, timeout, TimeoutPhase::Response)? {
            StreamEvent::Head { status, headers } => Ok((status, headers)),
            StreamEvent::Error { error, retryable } => {
                self.finished = true;
                Err(OpenError { error, retryable })
            }
            _ => Err(OpenError { error: NetError::Protocol("datos antes de cabecera".into()), retryable: false }),
        }
    }

    pub(crate) fn next_chunk(&mut self, ctx: &Ctx) -> Result<Option<Vec<u8>>, NetError> {
        if self.finished {
            return Ok(None);
        }
        match self.wait(ctx, ctx.idle, TimeoutPhase::Body).map_err(|e| e.error)? {
            StreamEvent::Data(d) => {
                let _ = self.tx.send(Cmd::Consumed { key: self.key, n: d.len() });
                Ok(Some(d))
            }
            StreamEvent::End { trailers } => {
                self.finished = true;
                self.trailers = trailers;
                Ok(None)
            }
            StreamEvent::Error { error, .. } => {
                self.finished = true;
                Err(error)
            }
            StreamEvent::Head { .. } => Err(NetError::Protocol("cabecera repetida".into())),
        }
    }
}

impl Drop for H2Stream {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.tx.send(Cmd::Reset { key: self.key });
        }
    }
}

struct StreamState {
    key: u64,
    events: Sender<StreamEvent>,
    /// Se suelta en cuanto sale entero.
    body: Body,
    /// Lo que va leyendo de un cuerpo que no esta en memoria.
    feed: Option<Feed>,
    /// Lo que ya salio, para quien espera la respuesta.
    moved: Arc<AtomicUsize>,
    body_sent: usize,
    progress: Option<UploadProgress>,
    /// Lo ya avisado a `progress`.
    reported: usize,
    send_window: i64,
    /// Ventana de recepcion restante que el servidor puede usar.
    recv_window: i64,
    /// Bytes consumidos aun no devueltos con WINDOW_UPDATE.
    unacked: u32,
    /// Bytes entregados a la peticion y aun sin consumir.
    buffered: u32,
    got_head: bool,
    informational: u32,
    end_remote: bool,
    expected_len: Option<u64>,
    received_len: u64,
    is_head: bool,
}

struct HeaderBlock {
    stream: u32,
    end_stream: bool,
    buf: Vec<u8>,
    frames: usize,
}

struct Worker {
    stream: Stream,
    rx: Receiver<Cmd>,
    shared: Arc<Shared>,
    idle_timeout: Duration,
    rbuf: Vec<u8>,
    wbuf: Vec<u8>,
    decoder: hpack::Decoder,
    streams: HashMap<u32, StreamState>,
    keys: HashMap<u64, u32>,
    pending: VecDeque<Cmd>,
    next_id: u32,
    peer_max_concurrent: usize,
    peer_initial_window: i64,
    peer_max_frame: usize,
    conn_send_window: i64,
    conn_recv_window: i64,
    /// Bytes entregados a las peticiones y aun sin consumir, de todos los flujos.
    unread: usize,
    /// Bytes sin consumir de flujos ya cerrados, por clave, y su suma.
    ended: HashMap<u64, u32>,
    block: Option<HeaderBlock>,
    goaway_last: Option<u32>,
    got_settings: bool,
    started: Instant,
    idle_since: Instant,
    /// Cuando llego algo del servidor por ultima vez.
    last_read: Instant,
    /// El PING que aun no ha contestado.
    ping_sent: Option<Instant>,
    ping_after: Duration,
    ping_timeout: Duration,
    /// Se cerro por no contestar al PING.
    dead: bool,
    /// El otro extremo cerro o corto la conexion (no es un error de protocolo ni de TLS).
    peer_closed: bool,
    flood_window: Instant,
    flood_count: u32,
    cmds_closed: bool,
}

/// Errores de E/S que son el otro extremo cerrando o cortando la conexion.
fn is_disconnect(kind: std::io::ErrorKind) -> bool {
    use std::io::ErrorKind::*;
    matches!(kind, UnexpectedEof | ConnectionReset | ConnectionAborted | BrokenPipe | NotConnected)
}

/// Error de conexion: se envia GOAWAY con el codigo y se cierran todos los flujos.
struct ConnError(ErrorCode, String);

impl Worker {
    fn new(stream: Stream, rx: Receiver<Cmd>, shared: Arc<Shared>, idle_timeout: Duration) -> Worker {
        stream.set_read_timeout(Some(LOOP_POLL));
        let _ = stream.tcp().set_write_timeout(Some(Duration::from_secs(30)));
        let now = Instant::now();
        Worker {
            stream,
            rx,
            shared,
            idle_timeout,
            rbuf: Vec::with_capacity(64 * 1024),
            wbuf: Vec::new(),
            decoder: hpack::Decoder::new(HEADER_TABLE as usize),
            streams: HashMap::new(),
            keys: HashMap::new(),
            pending: VecDeque::new(),
            next_id: 1,
            peer_max_concurrent: DEFAULT_MAX_CONCURRENT,
            peer_initial_window: frame::DEFAULT_WINDOW,
            peer_max_frame: frame::DEFAULT_MAX_FRAME as usize,
            conn_send_window: frame::DEFAULT_WINDOW,
            conn_recv_window: CONN_WINDOW as i64,
            unread: 0,
            ended: HashMap::new(),
            block: None,
            goaway_last: None,
            got_settings: false,
            started: now,
            idle_since: now,
            last_read: now,
            ping_sent: None,
            ping_after: PING_AFTER,
            ping_timeout: PING_TIMEOUT,
            dead: false,
            peer_closed: false,
            flood_window: now,
            flood_count: 0,
            cmds_closed: false,
        }
    }

    fn send_preface(&mut self) -> Result<(), NetError> {
        let mut out = frame::PREFACE.to_vec();
        let settings = frame::settings_payload(&[
            (frame::SETTINGS_HEADER_TABLE_SIZE, HEADER_TABLE),
            (frame::SETTINGS_ENABLE_PUSH, 0),
            (frame::SETTINGS_MAX_CONCURRENT_STREAMS, 100),
            (frame::SETTINGS_INITIAL_WINDOW_SIZE, STREAM_WINDOW),
            (frame::SETTINGS_MAX_HEADER_LIST_SIZE, MAX_HEADER_LIST as u32),
        ]);
        frame::write_frame(&mut out, frame::SETTINGS, 0, 0, &settings);
        frame::write_window_update(&mut out, 0, CONN_WINDOW - frame::DEFAULT_WINDOW as u32);
        self.stream.write_all(&out).and_then(|_| self.stream.flush()).map_err(|e| NetError::from_io(&e, TimeoutPhase::Connect))
    }

    fn run(mut self) {
        let result = self.run_loop();
        self.shared.usable.store(false, Ordering::Release);
        if let Err(ConnError(code, msg)) = result {
            let last = self.next_id.saturating_sub(2);
            let mut out = Vec::new();
            frame::write_goaway(&mut out, last, code);
            let _ = self.stream.write_all(&out);
            let _ = self.stream.flush();
            let err = NetError::Protocol(format!("HTTP/2 {code:?}: {msg}"));
            for (_, s) in self.streams.drain() {
                let _ = s.events.send(StreamEvent::Error { error: err.clone(), retryable: false });
            }
        } else {
            // Como Chrome, con cualquier metodo: con la conexion muerta se reintentan todas; si la
            // cerro el otro extremo, las de una conexion que ya habia recibido algo de el y que no
            // tienen nada de su respuesta.
            let closed = self.peer_closed && self.got_settings;
            let dead = self.dead;
            for (_, s) in self.streams.drain() {
                let retryable = dead || (closed && !s.got_head && s.informational == 0);
                let _ = s.events.send(StreamEvent::Error { error: NetError::ConnectionClosed, retryable });
            }
        }
        for cmd in self.pending.drain(..) {
            if let Cmd::Open { events, .. } = cmd {
                let _ = events.send(StreamEvent::Error { error: NetError::ConnectionClosed, retryable: true });
            }
        }
        // Las aperturas que lleguen ahora tambien se pueden reintentar.
        while let Ok(cmd) = self.rx.try_recv() {
            if let Cmd::Open { events, .. } = cmd {
                let _ = events.send(StreamEvent::Error { error: NetError::ConnectionClosed, retryable: true });
            }
        }
        self.shared.active.store(0, Ordering::Release);
        self.stream.shutdown();
    }

    fn run_loop(&mut self) -> Result<(), ConnError> {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            self.process_commands()?;
            self.open_pending()?;
            self.send_bodies();
            self.replenish();
            if !self.flush()? {
                return Ok(());
            }
            self.after_upload();
            // Un cuerpo grande con ventana no espera a la lectura entre tanda y tanda.
            for _ in 0..UPLOAD_ROUNDS {
                if !self.can_send() {
                    break;
                }
                self.send_bodies();
                if !self.flush()? {
                    return Ok(());
                }
                self.after_upload();
            }
            if self.streams.is_empty() && self.pending.is_empty() {
                let idle = self.idle_since.elapsed() >= self.idle_timeout;
                if idle || self.cmds_closed || self.goaway_last.is_some() || !self.shared.usable.load(Ordering::Acquire) {
                    return Ok(());
                }
            }
            if !self.got_settings && self.started.elapsed() > SETTINGS_TIMEOUT {
                return Err(ConnError(ErrorCode::SettingsTimeout, "sin SETTINGS".into()));
            }
            // Con cuerpo por salir no se espera al socket, que puede no traer nada en mucho rato: se
            // lee solo lo que ya llego. Y si lo que falta es que el disco lo de, se espera al
            // lector, que despierta a este hilo en cuanto lo tiene.
            let sending = self.can_send();
            let read = if (sending || self.wants_disk()) && self.stream.nothing_to_read() {
                if !sending {
                    self.wait_for_disk();
                }
                Err(std::io::ErrorKind::WouldBlock.into())
            } else {
                self.stream.read(&mut buf)
            };
            match read {
                Ok(0) => {
                    // Cierre del servidor: `run` avisa a los flujos que queden.
                    self.peer_closed = true;
                    return Ok(());
                }
                Ok(n) => {
                    self.last_read = Instant::now();
                    self.rbuf.extend_from_slice(&buf[..n]);
                    self.process_frames()?;
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
                Err(e) => {
                    self.peer_closed = is_disconnect(e.kind());
                    return Ok(());
                }
            }
            // Despues de leer: lo que ya habia llegado cuenta.
            if self.ping_sent.is_some_and(|sent| sent.max(self.last_read).elapsed() >= self.ping_timeout) {
                self.dead = true;
                return Ok(());
            }
        }
    }

    fn process_commands(&mut self) -> Result<(), ConnError> {
        loop {
            match self.rx.try_recv() {
                Ok(open @ Cmd::Open { .. }) => {
                    self.pending.push_back(open);
                }
                Ok(Cmd::Consumed { key, n }) => self.consumed(key, n),
                Ok(Cmd::Reset { key }) => {
                    if let Some(id) = self.keys.remove(&key) {
                        if let Some(s) = self.streams.remove(&id) {
                            if !s.end_remote {
                                frame::write_rst(&mut self.wbuf, id, ErrorCode::Cancel);
                            }
                            // Quien esperaba lo suyo se fue: nada queda guardado.
                            self.unread -= s.buffered as usize;
                            self.stream_closed();
                        }
                    } else {
                        if let Some(n) = self.ended.remove(&key) {
                            self.unread -= n as usize;
                        }
                        self.pending.retain(|c| !matches!(c, Cmd::Open { key: k, .. } if *k == key));
                    }
                }
                #[cfg(test)]
                Ok(Cmd::PingPolicy { after, timeout }) => (self.ping_after, self.ping_timeout) = (after, timeout),
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => {
                    self.cmds_closed = true;
                    return Ok(());
                }
            }
        }
    }

    /// La peticion consumio `n` bytes: se devuelven a la ventana de su flujo (la de la conexion, en
    /// [`Self::replenish`]).
    fn consumed(&mut self, key: u64, n: usize) {
        let n = n.min(u32::MAX as usize) as u32;
        let Some(&id) = self.keys.get(&key) else {
            if let Some(left) = self.ended.get_mut(&key) {
                let n = n.min(*left);
                *left -= n;
                self.unread -= n as usize;
                if *left == 0 {
                    self.ended.remove(&key);
                }
            }
            return;
        };
        let Some(s) = self.streams.get_mut(&id) else { return };
        let n = n.min(s.buffered);
        s.buffered -= n;
        self.unread -= n as usize;
        s.unacked = s.unacked.saturating_add(n);
        if !s.end_remote && s.unacked >= STREAM_WINDOW / 2 {
            s.recv_window += s.unacked as i64;
            frame::write_window_update(&mut self.wbuf, id, s.unacked);
            s.unacked = 0;
        }
    }

    /// El flujo de `s` deja de existir: lo que aun no se consumio de el sigue guardado.
    fn release(&mut self, s: &StreamState) {
        if s.buffered > 0 {
            self.ended.insert(s.key, s.buffered);
        }
    }

    /// Devuelve ventana a la conexion: abierta hasta [`CONN_WINDOW`] mientras ella mas lo sin leer
    /// quepan en [`CONN_CAP`].
    fn replenish(&mut self) {
        let target = CONN_CAP.saturating_sub(self.unread).min(CONN_WINDOW as usize) as i64;
        let give = target - self.conn_recv_window;
        // En tandas; con mucho sin leer el objetivo es pequeno, y la tanda con el.
        if give > 0 && give >= (target / 2).min(i64::from(CONN_WINDOW / 4)) {
            frame::write_window_update(&mut self.wbuf, 0, give as u32);
            self.conn_recv_window = target;
        }
    }

    fn stream_closed(&mut self) {
        self.shared.active.store(self.streams.len(), Ordering::Release);
        if self.streams.is_empty() {
            self.idle_since = Instant::now();
        }
    }

    fn open_pending(&mut self) -> Result<(), ConnError> {
        while self.streams.len() < self.peer_max_concurrent && self.goaway_last.is_none() {
            let Some(Cmd::Open { key, headers, body, progress, events, sent, moved }) = self.pending.pop_front() else { break };
            if self.next_id > 0x7fff_ffff - 2 {
                self.shared.usable.store(false, Ordering::Release);
                let _ = events.send(StreamEvent::Error { error: NetError::ConnectionClosed, retryable: true });
                continue;
            }
            let feed = match &body {
                Body::Stream(source) => match Feed::start(source.clone()) {
                    Ok(feed) => Some(feed),
                    Err(e) => {
                        let _ = events.send(StreamEvent::Error { error: NetError::Io(e.kind()), retryable: false });
                        continue;
                    }
                },
                _ => None,
            };
            let id = self.next_id;
            self.next_id += 2;
            let refs: Vec<(&[u8], &[u8])> = headers.iter().map(|(n, v)| (n.as_slice(), v.as_slice())).collect();
            let block = hpack::encode(&refs);
            let is_head = headers.iter().any(|(n, v)| n == b":method" && v == b"HEAD");
            let end_stream = body.is_empty();
            if self.ping_sent.is_none() && self.last_read.elapsed() >= self.ping_after {
                frame::write_frame(&mut self.wbuf, frame::PING, 0, 0, &[0; 8]);
                self.ping_sent = Some(Instant::now());
            }
            sent.store(true, Ordering::Release);
            self.write_headers(id, &block, end_stream);
            self.streams.insert(
                id,
                StreamState {
                    key,
                    events,
                    body,
                    feed,
                    moved,
                    body_sent: 0,
                    progress,
                    reported: 0,
                    send_window: self.peer_initial_window,
                    recv_window: STREAM_WINDOW as i64,
                    unacked: 0,
                    buffered: 0,
                    got_head: false,
                    informational: 0,
                    end_remote: false,
                    expected_len: None,
                    received_len: 0,
                    is_head,
                },
            );
            self.keys.insert(key, id);
            self.shared.active.store(self.streams.len(), Ordering::Release);
        }
        if self.goaway_last.is_some() {
            for cmd in self.pending.drain(..) {
                if let Cmd::Open { events, .. } = cmd {
                    let _ = events.send(StreamEvent::Error { error: NetError::ConnectionClosed, retryable: true });
                }
            }
        }
        Ok(())
    }

    fn write_headers(&mut self, id: u32, block: &[u8], end_stream: bool) {
        let max = self.peer_max_frame;
        let mut chunks = block.chunks(max.max(1));
        let first = chunks.next().unwrap_or(&[]);
        let rest: Vec<&[u8]> = chunks.collect();
        let mut flags = if end_stream { frame::FLAG_END_STREAM } else { 0 };
        if rest.is_empty() {
            flags |= frame::FLAG_END_HEADERS;
        }
        frame::write_frame(&mut self.wbuf, frame::HEADERS, flags, id, first);
        for (i, c) in rest.iter().enumerate() {
            let f = if i + 1 == rest.len() { frame::FLAG_END_HEADERS } else { 0 };
            frame::write_frame(&mut self.wbuf, frame::CONTINUATION, f, id, c);
        }
    }

    fn send_bodies(&mut self) {
        let ids: Vec<u32> = self.streams.keys().copied().collect();
        let mut broken = Vec::new();
        for id in ids {
            if self.wbuf.len() > MAX_WRITE_BACKLOG / 2 {
                break;
            }
            let Some(s) = self.streams.get_mut(&id) else { continue };
            while s.body_sent < s.body.len() {
                let window = s.send_window.min(self.conn_send_window);
                if window <= 0 {
                    break;
                }
                if self.wbuf.len() > MAX_WRITE_BACKLOG / 2 {
                    break;
                }
                let data = match &mut s.feed {
                    Some(feed) => match feed.ready(None) {
                        Ok(data) => data,
                        Err(e) => {
                            broken.push((id, e.kind()));
                            break;
                        }
                    },
                    None => s.body.in_memory().unwrap_or_default().get(s.body_sent..).unwrap_or_default(),
                };
                let n = data.len().min(window as usize).min(self.peer_max_frame);
                if n == 0 {
                    break;
                }
                let end = s.body_sent + n;
                let flags = if end == s.body.len() { frame::FLAG_END_STREAM } else { 0 };
                frame::write_frame(&mut self.wbuf, frame::DATA, flags, id, &data[..n]);
                if let Some(feed) = &mut s.feed {
                    feed.advance(n);
                }
                // Quien recibe devuelve ventana (de la conexion y del flujo) por lo que va
                // llegando: eso no es una inundacion.
                self.flood_count = self.flood_count.saturating_sub(2);
                s.body_sent = end;
                s.send_window -= n as i64;
                self.conn_send_window -= n as i64;
            }
        }
        // Un cuerpo que ya no se puede leer corta su flujo: ni se rellena ni se repite.
        for (id, kind) in broken {
            let Some(s) = self.streams.remove(&id) else { continue };
            self.keys.remove(&s.key);
            frame::write_rst(&mut self.wbuf, id, ErrorCode::Cancel);
            self.unread -= s.buffered as usize;
            let _ = s.events.send(StreamEvent::Error { error: NetError::Io(kind), retryable: false });
            self.stream_closed();
        }
    }

    /// Algun cuerpo tiene bytes y ventana para salir ya.
    fn can_send(&mut self) -> bool {
        self.conn_send_window > 0
            && self
                .streams
                .values_mut()
                .any(|s| s.body_sent < s.body.len() && s.send_window > 0 && s.feed.as_mut().is_none_or(|f| f.ready(None).map_or(true, |d| !d.is_empty())))
    }

    /// Algun flujo tiene ventana y solo espera a que se lea su cuerpo.
    fn wants_disk(&self) -> bool {
        self.conn_send_window > 0 && self.streams.values().any(|s| s.feed.is_some() && s.body_sent < s.body.len() && s.send_window > 0)
    }

    fn wait_for_disk(&mut self) {
        if let Some(feed) = self.streams.values_mut().filter(|s| s.body_sent < s.body.len() && s.send_window > 0).find_map(|s| s.feed.as_mut()) {
            // Lo que diga (tambien un error) lo recoge la vuelta siguiente.
            let _ = feed.ready(Some(FEED_POLL));
        }
    }

    /// Tras escribir: avisa de lo que salio y suelta los cuerpos enviados enteros.
    fn after_upload(&mut self) {
        for s in self.streams.values_mut() {
            if s.body_sent > s.reported {
                s.reported = s.body_sent;
                s.moved.store(s.body_sent, Ordering::Relaxed);
                if let Some(p) = &s.progress {
                    (p.0)(s.body_sent as u64);
                }
            }
            if !s.body.is_empty() && s.body_sent >= s.body.len() {
                s.body = Body::Empty;
                s.feed = None;
                (s.body_sent, s.reported) = (0, 0);
            }
        }
    }

    /// Escribe lo pendiente. Falso si la conexion ya no lo admite.
    fn flush(&mut self) -> Result<bool, ConnError> {
        if self.wbuf.len() > MAX_WRITE_BACKLOG {
            return Err(ConnError(ErrorCode::EnhanceYourCalm, "cola de escritura".into()));
        }
        if !self.wbuf.is_empty() {
            let data = std::mem::take(&mut self.wbuf);
            if let Err(e) = self.stream.write_all(&data).and_then(|_| self.stream.flush()) {
                self.shared.usable.store(false, Ordering::Release);
                self.peer_closed = is_disconnect(e.kind());
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn count_control(&mut self) -> Result<(), ConnError> {
        if self.flood_window.elapsed() >= Duration::from_secs(1) {
            self.flood_window = Instant::now();
            self.flood_count = 0;
        }
        self.flood_count += 1;
        if self.flood_count > MAX_CONTROL_PER_SEC {
            return Err(ConnError(ErrorCode::EnhanceYourCalm, "inundacion de tramas de control".into()));
        }
        Ok(())
    }

    fn process_frames(&mut self) -> Result<(), ConnError> {
        let mut off = 0;
        while let Some(h) = frame::parse_header(&self.rbuf[off..]) {
            if h.len > frame::DEFAULT_MAX_FRAME {
                return Err(ConnError(ErrorCode::FrameSize, "trama demasiado grande".into()));
            }
            let total = frame::HEADER_LEN + h.len as usize;
            if self.rbuf.len() - off < total {
                break;
            }
            let payload = self.rbuf[off + frame::HEADER_LEN..off + total].to_vec();
            off += total;
            self.handle_frame(h, &payload)?;
        }
        self.rbuf.drain(..off);
        Ok(())
    }

    fn handle_frame(&mut self, h: frame::FrameHeader, p: &[u8]) -> Result<(), ConnError> {
        if !self.got_settings && h.kind != frame::SETTINGS {
            return Err(ConnError(ErrorCode::Protocol, "falta SETTINGS inicial".into()));
        }
        if let Some(b) = &self.block
            && (h.kind != frame::CONTINUATION || h.stream != b.stream)
        {
            return Err(ConnError(ErrorCode::Protocol, "se esperaba CONTINUATION".into()));
        }
        match h.kind {
            frame::DATA => self.on_data(h, p),
            frame::HEADERS => self.on_headers(h, p),
            frame::CONTINUATION => self.on_continuation(h, p),
            frame::PRIORITY => {
                if h.stream == 0 || p.len() != 5 {
                    return Err(ConnError(ErrorCode::Protocol, "PRIORITY".into()));
                }
                self.count_control()
            }
            frame::RST_STREAM => {
                if h.stream == 0 || p.len() != 4 {
                    return Err(ConnError(ErrorCode::Protocol, "RST_STREAM".into()));
                }
                self.count_control()?;
                if h.stream >= self.next_id {
                    return Err(ConnError(ErrorCode::Protocol, "RST_STREAM en flujo inactivo".into()));
                }
                let code = ErrorCode::from_u32(u32::from_be_bytes([p[0], p[1], p[2], p[3]]));
                if let Some(s) = self.streams.remove(&h.stream) {
                    self.keys.remove(&s.key);
                    self.release(&s);
                    let retryable = code == ErrorCode::RefusedStream;
                    let error = NetError::Protocol(format!("flujo reiniciado: {code:?}"));
                    let _ = s.events.send(StreamEvent::Error { error, retryable });
                    self.stream_closed();
                }
                Ok(())
            }
            frame::SETTINGS => self.on_settings(h, p),
            frame::PUSH_PROMISE => Err(ConnError(ErrorCode::Protocol, "PUSH_PROMISE con push desactivado".into())),
            frame::PING => {
                if h.stream != 0 || p.len() != 8 {
                    return Err(ConnError(ErrorCode::Protocol, "PING".into()));
                }
                self.count_control()?;
                if h.flags & frame::FLAG_ACK == 0 {
                    frame::write_frame(&mut self.wbuf, frame::PING, frame::FLAG_ACK, 0, p);
                } else {
                    self.ping_sent = None;
                }
                Ok(())
            }
            frame::GOAWAY => {
                if h.stream != 0 || p.len() < 8 {
                    return Err(ConnError(ErrorCode::Protocol, "GOAWAY".into()));
                }
                let last = u32::from_be_bytes([p[0], p[1], p[2], p[3]]) & 0x7fff_ffff;
                let code = ErrorCode::from_u32(u32::from_be_bytes([p[4], p[5], p[6], p[7]]));
                self.goaway_last = Some(last.min(self.goaway_last.unwrap_or(u32::MAX)));
                self.shared.usable.store(false, Ordering::Release);
                let doomed: Vec<u32> = self.streams.keys().copied().filter(|&id| id > last).collect();
                for id in doomed {
                    if let Some(s) = self.streams.remove(&id) {
                        self.keys.remove(&s.key);
                        self.release(&s);
                        let error = NetError::Protocol(format!("GOAWAY {code:?}"));
                        let _ = s.events.send(StreamEvent::Error { error, retryable: true });
                    }
                }
                self.stream_closed();
                Ok(())
            }
            frame::WINDOW_UPDATE => {
                if p.len() != 4 {
                    return Err(ConnError(ErrorCode::FrameSize, "WINDOW_UPDATE".into()));
                }
                self.count_control()?;
                let inc = (u32::from_be_bytes([p[0], p[1], p[2], p[3]]) & 0x7fff_ffff) as i64;
                if h.stream == 0 {
                    if inc == 0 {
                        return Err(ConnError(ErrorCode::Protocol, "WINDOW_UPDATE 0".into()));
                    }
                    self.conn_send_window += inc;
                    if self.conn_send_window > frame::MAX_WINDOW {
                        return Err(ConnError(ErrorCode::FlowControl, "ventana de conexion".into()));
                    }
                } else if let Some(s) = self.streams.get_mut(&h.stream) {
                    if inc == 0 {
                        self.reset_stream(h.stream, ErrorCode::Protocol, "WINDOW_UPDATE 0");
                        return Ok(());
                    }
                    s.send_window += inc;
                    if s.send_window > frame::MAX_WINDOW {
                        self.reset_stream(h.stream, ErrorCode::FlowControl, "ventana de flujo");
                    }
                } else if h.stream >= self.next_id {
                    return Err(ConnError(ErrorCode::Protocol, "WINDOW_UPDATE en flujo inactivo".into()));
                }
                Ok(())
            }
            // Tipos desconocidos se ignoran (seccion 4.1), pero cuentan como control.
            _ => self.count_control(),
        }
    }

    fn on_settings(&mut self, h: frame::FrameHeader, p: &[u8]) -> Result<(), ConnError> {
        if h.stream != 0 {
            return Err(ConnError(ErrorCode::Protocol, "SETTINGS en flujo".into()));
        }
        if h.flags & frame::FLAG_ACK != 0 {
            if !p.is_empty() {
                return Err(ConnError(ErrorCode::FrameSize, "SETTINGS ACK con datos".into()));
            }
            return self.count_control();
        }
        if !p.len().is_multiple_of(6) {
            return Err(ConnError(ErrorCode::FrameSize, "SETTINGS".into()));
        }
        if self.got_settings {
            self.count_control()?;
        }
        self.got_settings = true;
        for c in p.as_chunks::<6>().0 {
            let id = u16::from_be_bytes([c[0], c[1]]);
            let v = u32::from_be_bytes([c[2], c[3], c[4], c[5]]);
            match id {
                frame::SETTINGS_ENABLE_PUSH if v > 1 => {
                    return Err(ConnError(ErrorCode::Protocol, "ENABLE_PUSH".into()));
                }
                frame::SETTINGS_MAX_CONCURRENT_STREAMS => self.peer_max_concurrent = (v as usize).min(DEFAULT_MAX_CONCURRENT),
                frame::SETTINGS_INITIAL_WINDOW_SIZE => {
                    if v as i64 > frame::MAX_WINDOW {
                        return Err(ConnError(ErrorCode::FlowControl, "INITIAL_WINDOW_SIZE".into()));
                    }
                    let delta = v as i64 - self.peer_initial_window;
                    self.peer_initial_window = v as i64;
                    for s in self.streams.values_mut() {
                        s.send_window += delta;
                        if s.send_window > frame::MAX_WINDOW {
                            return Err(ConnError(ErrorCode::FlowControl, "ventana".into()));
                        }
                    }
                }
                frame::SETTINGS_MAX_FRAME_SIZE => {
                    if !(frame::DEFAULT_MAX_FRAME..=frame::MAX_ALLOWED_FRAME).contains(&v) {
                        return Err(ConnError(ErrorCode::Protocol, "MAX_FRAME_SIZE".into()));
                    }
                    // No enviamos tramas mayores de 64 KiB aunque se permita.
                    self.peer_max_frame = (v as usize).min(64 * 1024);
                }
                _ => {}
            }
        }
        frame::write_frame(&mut self.wbuf, frame::SETTINGS, frame::FLAG_ACK, 0, &[]);
        Ok(())
    }

    fn reset_stream(&mut self, id: u32, code: ErrorCode, why: &str) {
        frame::write_rst(&mut self.wbuf, id, code);
        if let Some(s) = self.streams.remove(&id) {
            self.keys.remove(&s.key);
            self.release(&s);
            let _ = s.events.send(StreamEvent::Error { error: NetError::Protocol(format!("HTTP/2: {why}")), retryable: false });
            self.stream_closed();
        }
    }

    fn on_data(&mut self, h: frame::FrameHeader, p: &[u8]) -> Result<(), ConnError> {
        if h.stream == 0 {
            return Err(ConnError(ErrorCode::Protocol, "DATA en flujo 0".into()));
        }
        let len = p.len() as i64;
        if len > self.conn_recv_window {
            return Err(ConnError(ErrorCode::FlowControl, "ventana de conexion excedida".into()));
        }
        self.conn_recv_window -= len;
        let (data, pad) = frame::strip_padding(h.flags, p).ok_or_else(|| ConnError(ErrorCode::Protocol, "relleno".into()))?;
        let end = h.flags & frame::FLAG_END_STREAM != 0;
        if data.is_empty() && !end {
            self.count_control()?;
        }
        let Some(s) = self.streams.get_mut(&h.stream) else {
            if h.stream >= self.next_id {
                return Err(ConnError(ErrorCode::Protocol, "DATA en flujo inactivo".into()));
            }
            // Flujo ya cerrado por nosotros: se ignora.
            return Ok(());
        };
        if !s.got_head || s.end_remote {
            self.reset_stream(h.stream, ErrorCode::Protocol, "DATA fuera de lugar");
            return Ok(());
        }
        if len > s.recv_window {
            self.reset_stream(h.stream, ErrorCode::FlowControl, "ventana de flujo excedida");
            return Ok(());
        }
        s.recv_window -= len;
        s.received_len += data.len() as u64;
        // El relleno no llega a la peticion: se devuelve enseguida.
        s.unacked += pad as u32;
        if let Some(exp) = s.expected_len
            && (s.received_len > exp || (end && s.received_len != exp))
        {
            self.reset_stream(h.stream, ErrorCode::Protocol, "content-length no coincide");
            return Ok(());
        }
        if !data.is_empty() {
            s.buffered += data.len() as u32;
            self.unread += data.len();
            // Si la peticion ya no escucha, llegara un Reset por su lado.
            let _ = s.events.send(StreamEvent::Data(data.to_vec()));
        }
        if end {
            s.end_remote = true;
            let _ = s.events.send(StreamEvent::End { trailers: Headers::new() });
            self.finish_stream(h.stream);
        }
        Ok(())
    }

    fn finish_stream(&mut self, id: u32) {
        if let Some(s) = self.streams.get(&id) {
            if s.end_remote && s.body_sent >= s.body.len() {
                if let Some(s) = self.streams.remove(&id) {
                    self.keys.remove(&s.key);
                    self.release(&s);
                }
                self.stream_closed();
            } else if s.end_remote {
                // El servidor respondio sin esperar el cuerpo: dejamos de enviarlo.
                frame::write_rst(&mut self.wbuf, id, ErrorCode::NoError);
                if let Some(s) = self.streams.remove(&id) {
                    self.keys.remove(&s.key);
                    self.release(&s);
                }
                self.stream_closed();
            }
        }
    }

    fn on_headers(&mut self, h: frame::FrameHeader, p: &[u8]) -> Result<(), ConnError> {
        if h.stream == 0 {
            return Err(ConnError(ErrorCode::Protocol, "HEADERS en flujo 0".into()));
        }
        if h.stream.is_multiple_of(2) || h.stream >= self.next_id {
            return Err(ConnError(ErrorCode::Protocol, "HEADERS en flujo no abierto".into()));
        }
        let (mut frag, _) = frame::strip_padding(h.flags, p).ok_or_else(|| ConnError(ErrorCode::Protocol, "relleno".into()))?;
        if h.flags & frame::FLAG_PRIORITY != 0 {
            if frag.len() < 5 {
                return Err(ConnError(ErrorCode::Protocol, "prioridad".into()));
            }
            frag = &frag[5..];
        }
        if frag.is_empty() && h.flags & frame::FLAG_END_HEADERS == 0 {
            self.count_control()?;
        }
        let block = HeaderBlock { stream: h.stream, end_stream: h.flags & frame::FLAG_END_STREAM != 0, buf: frag.to_vec(), frames: 1 };
        if h.flags & frame::FLAG_END_HEADERS != 0 {
            self.on_header_block(block)
        } else {
            self.block = Some(block);
            Ok(())
        }
    }

    fn on_continuation(&mut self, h: frame::FrameHeader, p: &[u8]) -> Result<(), ConnError> {
        let Some(mut b) = self.block.take() else {
            return Err(ConnError(ErrorCode::Protocol, "CONTINUATION suelta".into()));
        };
        b.frames += 1;
        if b.frames > MAX_CONTINUATIONS || b.buf.len() + p.len() > MAX_HEADER_BLOCK {
            return Err(ConnError(ErrorCode::EnhanceYourCalm, "bloque de cabeceras".into()));
        }
        if p.is_empty() && h.flags & frame::FLAG_END_HEADERS == 0 {
            self.count_control()?;
        }
        b.buf.extend_from_slice(p);
        if h.flags & frame::FLAG_END_HEADERS != 0 {
            self.on_header_block(b)
        } else {
            self.block = Some(b);
            Ok(())
        }
    }

    fn on_header_block(&mut self, b: HeaderBlock) -> Result<(), ConnError> {
        // Siempre se decodifica para mantener sincronizada la tabla HPACK.
        let fields = self.decoder.decode(&b.buf, MAX_HEADER_LIST).map_err(|e| ConnError(ErrorCode::Compression, e.to_string()))?;
        let Some(s) = self.streams.get_mut(&b.stream) else { return Ok(()) };
        if s.end_remote {
            self.reset_stream(b.stream, ErrorCode::StreamClosed, "HEADERS tras fin");
            return Ok(());
        }
        if !s.got_head {
            let (status, headers) = match parse_response_fields(&fields) {
                Ok(v) => v,
                Err(why) => {
                    self.reset_stream(b.stream, ErrorCode::Protocol, why);
                    return Ok(());
                }
            };
            if (100..200).contains(&status) {
                s.informational += 1;
                if status == 101 || b.end_stream || s.informational > MAX_INFORMATIONAL {
                    self.reset_stream(b.stream, ErrorCode::Protocol, "1xx");
                }
                return Ok(());
            }
            if !s.is_head && status != 204 && status != 304 {
                s.expected_len = parse_content_length(&headers);
            } else {
                s.expected_len = Some(0);
            }
            if s.expected_len == Some(u64::MAX) {
                self.reset_stream(b.stream, ErrorCode::Protocol, "content-length");
                return Ok(());
            }
            s.got_head = true;
            let _ = s.events.send(StreamEvent::Head { status, headers });
            if b.end_stream {
                if let Some(exp) = s.expected_len
                    && exp != 0
                    && !s.is_head
                {
                    self.reset_stream(b.stream, ErrorCode::Protocol, "content-length no coincide");
                    return Ok(());
                }
                s.end_remote = true;
                let _ = s.events.send(StreamEvent::End { trailers: Headers::new() });
                self.finish_stream(b.stream);
            }
        } else {
            // Trailers: deben cerrar el flujo y no llevar pseudo-cabeceras.
            if !b.end_stream {
                self.reset_stream(b.stream, ErrorCode::Protocol, "trailers sin END_STREAM");
                return Ok(());
            }
            if fields.len() > crate::h1::MAX_HEADER_FIELDS {
                self.reset_stream(b.stream, ErrorCode::Protocol, "demasiados trailers");
                return Ok(());
            }
            let mut trailers = Headers::new();
            for (n, v) in &fields {
                match validate_field(n, v) {
                    Some((n, v)) if !n.starts_with(':') => trailers.push_raw(n, v),
                    _ => {
                        self.reset_stream(b.stream, ErrorCode::Protocol, "trailer no valido");
                        return Ok(());
                    }
                }
            }
            if let Some(exp) = s.expected_len
                && s.received_len != exp
            {
                self.reset_stream(b.stream, ErrorCode::Protocol, "content-length no coincide");
                return Ok(());
            }
            s.end_remote = true;
            let _ = s.events.send(StreamEvent::End { trailers });
            self.finish_stream(b.stream);
        }
        Ok(())
    }
}

/// `None` si no hay; `Some(u64::MAX)` si es invalido.
fn parse_content_length(h: &Headers) -> Option<u64> {
    let vals = h.get_list("content-length");
    let first = vals.first()?;
    if vals.iter().any(|v| v != first) || first.is_empty() || first.len() > 19 || !first.bytes().all(|b| b.is_ascii_digit()) {
        return Some(u64::MAX);
    }
    Some(first.parse().unwrap_or(u64::MAX))
}

fn validate_field(n: &[u8], v: &[u8]) -> Option<(String, String)> {
    let name = std::str::from_utf8(n).ok()?;
    let check = name.strip_prefix(':').unwrap_or(name);
    if !is_token(check) || name.bytes().any(|b| b.is_ascii_uppercase()) {
        return None;
    }
    if v.iter().any(|&b| b == 0 || b == b'\r' || b == b'\n') {
        return None;
    }
    Some((name.to_string(), isomorphic_decode(v).trim_matches([' ', '\t']).to_string()))
}

fn parse_response_fields(fields: &[(Vec<u8>, Vec<u8>)]) -> Result<(u16, Headers), &'static str> {
    // El mismo tope de campos que en HTTP/1.1 (aqui solo habia tope de bytes).
    if fields.len() > crate::h1::MAX_HEADER_FIELDS + 1 {
        return Err("demasiadas cabeceras");
    }
    let mut status = None;
    let mut headers = Headers::new();
    let mut regular_seen = false;
    for (n, v) in fields {
        let (name, value) = validate_field(n, v).ok_or("campo no valido")?;
        if let Some(pseudo) = name.strip_prefix(':') {
            if regular_seen || pseudo != "status" || status.is_some() {
                return Err("pseudo-cabecera no valida");
            }
            if value.len() != 3 || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(":status no valido");
            }
            status = Some(value.parse::<u16>().map_err(|_| ":status")?);
        } else {
            regular_seen = true;
            if matches!(name.as_str(), "connection" | "keep-alive" | "proxy-connection" | "transfer-encoding" | "upgrade") {
                return Err("cabecera de conexion en HTTP/2");
            }
            headers.push_raw(name, value);
        }
    }
    let status = status.ok_or("falta :status")?;
    if status < 100 {
        return Err(":status");
    }
    Ok((status, headers))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    /// Servidor HTTP/2 minimo en claro para pruebas: lee prefacio y tramas y responde con `script`.
    pub(crate) fn h2_server<F>(script: F) -> std::net::SocketAddr
    where
        F: FnOnce(&mut TcpStream, &mut ServerReader) + Send + 'static,
    {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                let mut pre = [0u8; 24];
                if s.read_exact(&mut pre).is_err() {
                    return;
                }
                let mut r = ServerReader::new();
                let mut out = Vec::new();
                frame::write_frame(&mut out, frame::SETTINGS, 0, 0, &[]);
                let _ = s.write_all(&out);
                script(&mut s, &mut r);
            }
        });
        addr
    }

    /// Tras contestar, el servidor de prueba no cierra hasta que lo haga el cliente: cerrando a
    /// destiempo (con un RST, si queda algo sin leer) le quitaria lo que aun no ha leido. El
    /// plazo solo evita que el hilo quede para siempre.
    fn hasta_que_cierre(s: &mut TcpStream) {
        let _ = s.set_read_timeout(Some(Duration::from_secs(60)));
        let mut b = [0u8; 4096];
        while matches!(s.read(&mut b), Ok(n) if n > 0) {}
    }

    pub(crate) struct ServerReader {
        buf: Vec<u8>,
        pub dec: hpack::Decoder,
    }

    impl ServerReader {
        pub(crate) fn new() -> ServerReader {
            ServerReader { buf: Vec::new(), dec: hpack::Decoder::new(4096) }
        }

        pub(crate) fn frame(&mut self, s: &mut TcpStream) -> Option<(frame::FrameHeader, Vec<u8>)> {
            loop {
                if let Some(h) = frame::parse_header(&self.buf) {
                    let t = 9 + h.len as usize;
                    if self.buf.len() >= t {
                        let p = self.buf[9..t].to_vec();
                        self.buf.drain(..t);
                        return Some((h, p));
                    }
                }
                let mut b = [0u8; 4096];
                match s.read(&mut b) {
                    Ok(0) | Err(_) => return None,
                    Ok(n) => self.buf.extend_from_slice(&b[..n]),
                }
            }
        }

        /// Lee hasta recibir HEADERS de un flujo; devuelve su id.
        pub(crate) fn request(&mut self, s: &mut TcpStream) -> Option<u32> {
            loop {
                let (h, p) = self.frame(s)?;
                if h.kind == frame::HEADERS {
                    let _ = self.dec.decode(&p, 1 << 20);
                    return Some(h.stream);
                }
            }
        }
    }

    pub(crate) fn resp_headers(status: &str, extra: &[(&str, &str)]) -> Vec<u8> {
        let mut f: Vec<(&[u8], &[u8])> = vec![(b":status", status.as_bytes())];
        for (n, v) in extra {
            f.push((n.as_bytes(), v.as_bytes()));
        }
        hpack::encode(&f)
    }

    fn client(addr: std::net::SocketAddr) -> Arc<H2Conn> {
        let s = TcpStream::connect(addr).unwrap();
        H2Conn::start(Stream::Plain(s), Duration::from_secs(5)).unwrap()
    }

    fn ctx() -> Ctx {
        Ctx { cancel: Arc::new(AtomicBool::new(false)), idle: Duration::from_secs(5), deadline: Instant::now() + Duration::from_secs(10) }
    }

    fn req() -> Vec<(Vec<u8>, Vec<u8>)> {
        vec![
            (b":method".to_vec(), b"GET".to_vec()),
            (b":scheme".to_vec(), b"http".to_vec()),
            (b":authority".to_vec(), b"x".to_vec()),
            (b":path".to_vec(), b"/".to_vec()),
        ]
    }

    /// Una respuesta HTTP/2 tiene el mismo tope de campos que una HTTP/1.1 (antes solo habia
    /// tope de bytes y cabian miles).
    #[test]
    fn header_field_count_is_capped() {
        let fields = |n: usize| {
            let mut f = vec![(b":status".to_vec(), b"200".to_vec())];
            f.extend((0..n).map(|i| (format!("x-{i}").into_bytes(), b"v".to_vec())));
            f
        };
        assert!(parse_response_fields(&fields(crate::h1::MAX_HEADER_FIELDS)).is_ok());
        assert!(parse_response_fields(&fields(crate::h1::MAX_HEADER_FIELDS + 1)).is_err());
        assert!(parse_response_fields(&fields(5000)).is_err());
    }

    #[test]
    fn multiplexed_responses() {
        let addr = h2_server(|s, r| {
            let a = r.request(s).unwrap();
            let b = r.request(s).unwrap();
            let mut out = Vec::new();
            // Respuestas en orden inverso e intercaladas.
            frame::write_frame(&mut out, frame::HEADERS, frame::FLAG_END_HEADERS, b, &resp_headers("200", &[]));
            frame::write_frame(&mut out, frame::HEADERS, frame::FLAG_END_HEADERS, a, &resp_headers("404", &[("content-length", "3")]));
            frame::write_frame(&mut out, frame::DATA, 0, b, b"bb");
            frame::write_frame(&mut out, frame::DATA, frame::FLAG_END_STREAM, a, b"aaa");
            frame::write_frame(&mut out, frame::HEADERS, frame::FLAG_END_HEADERS | frame::FLAG_END_STREAM, b, &resp_headers_trailer());
            s.write_all(&out).unwrap();
            let _ = r.frame(s);
            hasta_que_cierre(s);
        });
        let c = client(addr);
        let mut s1 = c.open(req(), Body::Empty, None).unwrap();
        let mut s2 = c.open(req(), Body::Empty, None).unwrap();
        let ctx = ctx();
        let (st1, _) = s1.wait_head(&ctx, Duration::from_secs(5)).ok().unwrap();
        let (st2, _) = s2.wait_head(&ctx, Duration::from_secs(5)).ok().unwrap();
        assert_eq!((st1, st2), (404, 200));
        assert_eq!(s1.next_chunk(&ctx).unwrap().unwrap(), b"aaa");
        assert!(s1.next_chunk(&ctx).unwrap().is_none());
        assert_eq!(s2.next_chunk(&ctx).unwrap().unwrap(), b"bb");
        assert!(s2.next_chunk(&ctx).unwrap().is_none());
        assert_eq!(s2.trailers.get("x-t"), Some("1"));
    }

    /// Contesta `200` sin cuerpo al flujo `id`.
    fn answer(s: &mut TcpStream, id: u32) {
        let mut out = Vec::new();
        frame::write_frame(&mut out, frame::HEADERS, frame::FLAG_END_HEADERS | frame::FLAG_END_STREAM, id, &resp_headers("200", &[]));
        let _ = s.write_all(&out);
    }

    /// Una peticion y su estado, o el error y si se puede reintentar. Los plazos solo evitan que
    /// la prueba cuelgue.
    fn exchange(c: &H2Conn) -> Result<u16, (NetError, bool)> {
        let ctx = Ctx { cancel: Arc::new(AtomicBool::new(false)), idle: Duration::from_secs(60), deadline: Instant::now() + Duration::from_secs(60) };
        let mut st = c.open(req(), Body::Empty, None).map_err(|e| (e, true))?;
        st.wait_head(&ctx, Duration::from_secs(60)).map(|r| r.0).map_err(|e| (e.error, e.retryable))
    }

    fn ping_policy(c: &H2Conn, after: Duration, timeout: Duration) {
        c.tx.lock().unwrap().send(Cmd::PingPolicy { after, timeout }).unwrap();
    }

    #[test]
    fn a_silent_connection_is_found_by_ping_and_its_requests_can_be_retried() {
        let (done, wait) = mpsc::channel::<()>();
        // Contesta una peticion y despues ni lee ni escribe, sin cerrar (un corte sin FIN).
        let addr = h2_server(move |s, r| {
            let id = r.request(s).unwrap();
            answer(s, id);
            let _ = wait.recv_timeout(Duration::from_secs(120));
        });
        let c = client(addr);
        assert_eq!(exchange(&c).unwrap(), 200);
        ping_policy(&c, Duration::ZERO, Duration::from_millis(200));
        assert!(matches!(exchange(&c), Err((NetError::ConnectionClosed, true))), "muerta y reintentable");
        assert!(!c.is_usable(), "no vuelve a salir del pool");
        drop(done);
    }

    #[test]
    fn an_answered_ping_keeps_the_connection() {
        let (seen, pings) = mpsc::channel();
        let addr = h2_server(move |s, r| {
            while let Some((h, p)) = r.frame(s) {
                if h.kind == frame::HEADERS {
                    let _ = r.dec.decode(&p, 1 << 20);
                    let _ = seen.send("peticion");
                    answer(s, h.stream);
                } else if h.kind == frame::PING && h.flags & frame::FLAG_ACK == 0 {
                    let _ = seen.send("ping");
                    let mut out = Vec::new();
                    frame::write_frame(&mut out, frame::PING, frame::FLAG_ACK, 0, &p);
                    let _ = s.write_all(&out);
                }
            }
        });
        let c = client(addr);
        assert_eq!(exchange(&c).unwrap(), 200);
        ping_policy(&c, Duration::ZERO, Duration::from_secs(60));
        assert_eq!(exchange(&c).unwrap(), 200);
        // El ACK deja sin PING pendiente: la siguiente manda otro.
        assert_eq!(exchange(&c).unwrap(), 200);
        let seen: Vec<&str> = pings.try_iter().collect();
        assert_eq!(seen, ["peticion", "ping", "peticion", "ping", "peticion"]);
        assert!(c.is_usable());
    }

    fn resp_headers_trailer() -> Vec<u8> {
        hpack::encode(&[(b"x-t", b"1")])
    }

    #[test]
    fn ping_flood_is_cut() {
        let addr = h2_server(|s, r| {
            let id = r.request(s).unwrap();
            let mut out = Vec::new();
            for _ in 0..(MAX_CONTROL_PER_SEC + 50) {
                frame::write_frame(&mut out, frame::PING, 0, 0, &[0; 8]);
            }
            let _ = s.write_all(&out);
            let _ = id;
            // Espera al GOAWAY.
            while let Some((h, _)) = r.frame(s) {
                if h.kind == frame::GOAWAY {
                    break;
                }
            }
        });
        let c = client(addr);
        let mut st = c.open(req(), Body::Empty, None).unwrap();
        let r = st.wait_head(&ctx(), Duration::from_secs(5));
        assert!(r.is_err());
        // Se espera a que la conexion quede marcada; el plazo solo evita que la prueba cuelgue.
        let end = Instant::now() + Duration::from_secs(60);
        while c.is_usable() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!c.is_usable());
    }

    #[test]
    fn malformed_frames_are_connection_errors() {
        // DATA en flujo 0, SETTINGS de tamano invalido, PUSH_PROMISE, CONTINUATION suelta.
        let cases: Vec<Vec<u8>> = vec![
            {
                let mut o = Vec::new();
                frame::write_frame(&mut o, frame::DATA, 0, 0, b"x");
                o
            },
            {
                let mut o = Vec::new();
                frame::write_frame(&mut o, frame::SETTINGS, 0, 0, &[0; 5]);
                o
            },
            {
                let mut o = Vec::new();
                frame::write_frame(&mut o, frame::PUSH_PROMISE, 4, 1, &[0, 0, 0, 2]);
                o
            },
            {
                let mut o = Vec::new();
                frame::write_frame(&mut o, frame::CONTINUATION, 4, 1, &[]);
                o
            },
            {
                let mut o = Vec::new();
                frame::write_frame(&mut o, frame::HEADERS, 4, 1, &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
                o
            },
            {
                let mut o = vec![0xff, 0xff, 0xff, 0, 0, 0, 0, 0, 1];
                o.extend(vec![0; 100]);
                o
            },
        ];
        for bad in cases {
            let addr = h2_server(move |s, r| {
                let _ = r.request(s);
                let _ = s.write_all(&bad);
                while let Some((h, _)) = r.frame(s) {
                    if h.kind == frame::GOAWAY {
                        break;
                    }
                }
            });
            let c = client(addr);
            let mut st = c.open(req(), Body::Empty, None).unwrap();
            assert!(st.wait_head(&ctx(), Duration::from_secs(5)).is_err());
        }
    }

    #[test]
    fn continuation_flood_is_cut() {
        let addr = h2_server(|s, r| {
            let id = r.request(s).unwrap();
            let mut out = Vec::new();
            frame::write_frame(&mut out, frame::HEADERS, 0, id, &resp_headers("200", &[]));
            for _ in 0..(MAX_CONTINUATIONS + 10) {
                frame::write_frame(&mut out, frame::CONTINUATION, 0, id, &[0x40, 1, b'a', 1, b'b']);
            }
            let _ = s.write_all(&out);
            while let Some((h, _)) = r.frame(s) {
                if h.kind == frame::GOAWAY {
                    break;
                }
            }
        });
        let c = client(addr);
        let mut st = c.open(req(), Body::Empty, None).unwrap();
        assert!(st.wait_head(&ctx(), Duration::from_secs(5)).is_err());
    }

    #[test]
    fn flow_control_violation_resets_stream() {
        let (reset, wait_reset) = mpsc::channel();
        let addr = h2_server(move |s, r| {
            let id = r.request(s).unwrap();
            let mut out = Vec::new();
            frame::write_frame(&mut out, frame::HEADERS, frame::FLAG_END_HEADERS, id, &resp_headers("200", &[]));
            let chunk = vec![0u8; 16384];
            // Mas de STREAM_WINDOW sin que el cliente haya consumido nada.
            for _ in 0..(STREAM_WINDOW as usize / 16384 + 2) {
                frame::write_frame(&mut out, frame::DATA, 0, id, &chunk);
            }
            let _ = s.write_all(&out);
            // El cliente corta el flujo en cuanto recibe de mas, sin que nadie lo lea.
            while let Some((h, _)) = r.frame(s) {
                if h.kind == frame::RST_STREAM {
                    let _ = reset.send(());
                    break;
                }
            }
            hasta_que_cierre(s);
        });
        let c = client(addr);
        let mut st = c.open(req(), Body::Empty, None).unwrap();
        let ctx = ctx();
        assert!(st.wait_head(&ctx, Duration::from_secs(5)).is_ok());
        // Antes de consumir nada: consumir amplia la ventana, y lo que aun no hubiera llegado
        // dejaria de estar de mas.
        assert!(wait_reset.recv_timeout(Duration::from_secs(60)).is_ok(), "sin RST_STREAM");
        let mut got_err = false;
        for _ in 0..200 {
            match st.next_chunk(&ctx) {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => {
                    got_err = true;
                    break;
                }
            }
        }
        assert!(got_err);
    }

    /// `unread` respuestas que nadie lee y una mas, contra un servidor que manda todo lo que las
    /// ventanas anunciadas dejan. Devuelve lo que mando a las que nadie lee, tras comprobar que la
    /// ultima llega (`at_once`: sin soltar las demas) y que al soltarlas vuelve la ventana.
    fn fill_unread(unread: usize, at_once: bool) -> usize {
        let (report, reported) = mpsc::channel();
        let addr = h2_server(move |s, r| {
            // Las ventanas, segun lo que anuncia el cliente.
            let (mut initial, mut conn) = (frame::DEFAULT_WINDOW as usize, frame::DEFAULT_WINDOW as usize);
            let mut windows: HashMap<u32, usize> = HashMap::new();
            let mut ids = Vec::new();
            // Lee una trama y apunta lo que abre; devuelve si es la respuesta a un PING.
            let mut read = |s: &mut TcpStream, r: &mut ServerReader, conn: &mut usize, windows: &mut HashMap<u32, usize>, ids: &mut Vec<u32>| {
                let (h, p) = r.frame(s).expect("el cliente cerro");
                match h.kind {
                    frame::SETTINGS => {
                        for c in p.chunks(6) {
                            if u16::from_be_bytes([c[0], c[1]]) == frame::SETTINGS_INITIAL_WINDOW_SIZE {
                                initial = u32::from_be_bytes([c[2], c[3], c[4], c[5]]) as usize;
                            }
                        }
                    }
                    frame::HEADERS => {
                        ids.push(h.stream);
                        windows.insert(h.stream, initial);
                    }
                    frame::WINDOW_UPDATE => {
                        let inc = u32::from_be_bytes([p[0], p[1], p[2], p[3]]) as usize;
                        if h.stream == 0 {
                            *conn += inc;
                        } else if let Some(w) = windows.get_mut(&h.stream) {
                            *w += inc;
                        }
                    }
                    _ => {}
                }
                h.kind == frame::PING && h.flags & frame::FLAG_ACK != 0
            };
            while ids.len() <= unread {
                read(s, r, &mut conn, &mut windows, &mut ids);
            }
            let mut out = Vec::new();
            for &id in &ids {
                frame::write_frame(&mut out, frame::HEADERS, frame::FLAG_END_HEADERS, id, &resp_headers("200", &[]));
            }
            let chunk = vec![0u8; 16384];
            let mut total = 0;
            loop {
                let before = total;
                for id in &ids[..unread] {
                    let w = windows.get_mut(id).unwrap();
                    while (*w).min(conn) > 0 {
                        let n = (*w).min(conn).min(chunk.len());
                        *w -= n;
                        conn -= n;
                        total += n;
                        frame::write_frame(&mut out, frame::DATA, 0, *id, &chunk[..n]);
                    }
                }
                // Con la respuesta al PING ya han llegado las ampliaciones por lo mandado antes.
                frame::write_frame(&mut out, frame::PING, 0, 0, &[0; 8]);
                s.write_all(&out).unwrap();
                out.clear();
                while !read(s, r, &mut conn, &mut windows, &mut ids) {}
                if total == before {
                    break;
                }
            }
            let _ = report.send(total);
            while conn < 5 {
                read(s, r, &mut conn, &mut windows, &mut ids);
            }
            frame::write_frame(&mut out, frame::DATA, frame::FLAG_END_STREAM, ids[unread], b"leido");
            s.write_all(&out).unwrap();
            while conn < CONN_WINDOW as usize / 4 * 3 {
                read(s, r, &mut conn, &mut windows, &mut ids);
            }
            let _ = report.send(conn);
            hasta_que_cierre(s);
        });
        let c = client(addr);
        // El plazo solo evita que la prueba se cuelgue.
        let ctx = Ctx { deadline: Instant::now() + Duration::from_secs(120), idle: Duration::from_secs(60), ..ctx() };
        let mut streams: Vec<_> = (0..=unread).map(|_| c.open(req(), Body::Empty, None).unwrap()).collect();
        let mut last = streams.pop().unwrap();
        assert!(last.wait_head(&ctx, Duration::from_secs(60)).is_ok());
        let total = reported.recv_timeout(Duration::from_secs(60)).unwrap();
        if at_once {
            assert_eq!(last.next_chunk(&ctx).unwrap().unwrap(), b"leido");
            drop(streams);
        } else {
            drop(streams);
            assert_eq!(last.next_chunk(&ctx).unwrap().unwrap(), b"leido");
        }
        assert!(reported.recv_timeout(Duration::from_secs(60)).is_ok(), "la conexion no recupera su ventana");
        total
    }

    /// Los cuerpos que nadie lee no paran a los demas aunque sumen mas que la ventana de la
    /// conexion, y lo sin leer no pasa de [`CONN_CAP`].
    #[test]
    fn unread_streams_do_not_stall_the_others_and_are_capped() {
        let n = CONN_WINDOW as usize / STREAM_WINDOW as usize + 9;
        assert_eq!(fill_unread(n, true), n * STREAM_WINDOW as usize);
        // Cien flujos sin leer (100 MiB de ventanas) se quedan en el tope de la conexion.
        let total = fill_unread(99, false);
        assert!(total <= CONN_CAP && total >= CONN_CAP - CONN_WINDOW as usize / 4, "{total}");
    }

    #[test]
    fn post_body_respects_window() {
        let addr = h2_server(|s, r| {
            let mut out = Vec::new();
            let mut got = 0usize;
            let mut id = 0;
            while let Some((h, p)) = r.frame(s) {
                if h.kind == frame::HEADERS {
                    id = h.stream;
                }
                if h.kind == frame::DATA {
                    got += p.len();
                    // Concede ventana por lo recibido.
                    out.clear();
                    frame::write_window_update(&mut out, 0, p.len().max(1) as u32);
                    frame::write_window_update(&mut out, h.stream, p.len().max(1) as u32);
                    let _ = s.write_all(&out);
                    if h.flags & frame::FLAG_END_STREAM != 0 {
                        break;
                    }
                }
            }
            out.clear();
            let len = got.to_string();
            frame::write_frame(&mut out, frame::HEADERS, frame::FLAG_END_HEADERS, id, &resp_headers("200", &[]));
            frame::write_frame(&mut out, frame::DATA, frame::FLAG_END_STREAM, id, len.as_bytes());
            let _ = s.write_all(&out);
            hasta_que_cierre(s);
        });
        let c = client(addr);
        let body: Arc<[u8]> = vec![7u8; 200_000].into();
        let mut h = req();
        h[0].1 = b"POST".to_vec();
        let mut st = c.open(h, Body::Bytes(body), None).unwrap();
        let ctx = ctx();
        assert!(st.wait_head(&ctx, Duration::from_secs(5)).is_ok());
        assert_eq!(st.next_chunk(&ctx).unwrap().unwrap(), b"200000");
    }

    /// Un cuerpo que no esta en memoria; `gives` menos que `len` es un archivo que encogio.
    #[derive(Debug)]
    struct Made {
        len: u64,
        gives: u64,
    }

    impl crate::request::BodySource for Made {
        fn len(&self) -> u64 {
            self.len
        }

        fn open(&self) -> std::io::Result<Box<dyn Read + Send>> {
            let body: Vec<u8> = (0..self.gives as usize).map(|i| (i.wrapping_mul(31) % 251) as u8).collect();
            Ok(Box::new(std::io::Cursor::new(body)))
        }
    }

    /// Un cuerpo que no se puede leer entero corta su flujo y deja vivos los demas.
    #[test]
    fn a_body_that_cannot_be_read_resets_only_its_stream() {
        let addr = h2_server(|s, r| {
            let (mut reset, mut got) = (None, 0);
            while let Some((h, p)) = r.frame(s) {
                if h.kind == frame::DATA {
                    got += p.len();
                    assert_eq!(h.flags & frame::FLAG_END_STREAM, 0, "el cuerpo corto no se da por acabado");
                }
                if h.kind == frame::RST_STREAM {
                    reset = Some(h.stream);
                    break;
                }
            }
            assert!(reset.is_some() && got <= 1000, "{got}");
            let id = r.request(s).unwrap();
            answer(s, id);
            hasta_que_cierre(s);
        });
        let c = client(addr);
        let mut h = req();
        h[0].1 = b"POST".to_vec();
        let mut st = c.open(h, Body::Stream(Arc::new(Made { len: 5000, gives: 1000 })), None).unwrap();
        let e = st.wait_head(&ctx(), Duration::from_secs(60)).err().unwrap();
        assert!(matches!(e.error, NetError::Io(_)) && !e.retryable, "{:?}", e.error);
        assert_eq!(exchange(&c).unwrap(), 200);
    }

    fn checksum(mut h: u64, data: &[u8]) -> u64 {
        for &b in data {
            h = (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
        }
        h
    }

    /// Cuerpos grandes: con la ventana del servidor llegan enteros, y se avisa de lo que sale.
    #[test]
    fn large_bodies_arrive_whole_over_http2() {
        for (len, streamed) in [(5usize << 20, false), (50 << 20, false), (200 << 20, false), (50 << 20, true)] {
            let addr = h2_server(move |s, r| {
                let id = r.request(s).unwrap();
                let (mut got, mut sum) = (0, 0);
                while let Some((h, p)) = r.frame(s) {
                    if h.kind != frame::DATA {
                        continue;
                    }
                    got += p.len();
                    sum = checksum(sum, &p);
                    let mut out = Vec::new();
                    if !p.is_empty() {
                        frame::write_window_update(&mut out, 0, p.len() as u32);
                        frame::write_window_update(&mut out, id, p.len() as u32);
                    }
                    if h.flags & frame::FLAG_END_STREAM != 0 {
                        frame::write_frame(&mut out, frame::HEADERS, frame::FLAG_END_HEADERS, id, &resp_headers("200", &[]));
                        frame::write_frame(&mut out, frame::DATA, frame::FLAG_END_STREAM, id, format!("{got} {sum}").as_bytes());
                        let _ = s.write_all(&out);
                        break;
                    }
                    if s.write_all(&out).is_err() {
                        break;
                    }
                }
                hasta_que_cierre(s);
            });
            let c = client(addr);
            let body: Vec<u8> = (0..len).map(|i| (i.wrapping_mul(31) % 251) as u8).collect();
            let want = format!("{len} {}", checksum(0, &body));
            let sent = Arc::new(Mutex::new(Vec::new()));
            let log = sent.clone();
            let progress = UploadProgress(Arc::new(move |n| log.lock().unwrap().push(n)));
            let mut h = req();
            h[0].1 = b"POST".to_vec();
            let body = if streamed { Body::Stream(Arc::new(Made { len: len as u64, gives: len as u64 })) } else { Body::from(body) };
            let mut st = c.open(h, body, Some(progress)).unwrap();
            let ctx = Ctx { cancel: Arc::new(AtomicBool::new(false)), idle: Duration::from_secs(60), deadline: Instant::now() + Duration::from_secs(120) };
            assert!(st.wait_head(&ctx, Duration::from_secs(120)).is_ok(), "{len}");
            assert_eq!(st.next_chunk(&ctx).unwrap().unwrap(), want.as_bytes(), "{len}");
            let sent = sent.lock().unwrap();
            assert!(sent.len() > 1 && sent.is_sorted() && sent.last() == Some(&(len as u64)), "{len}: {:?}", sent.last());
        }
    }

    #[test]
    fn response_field_validation() {
        let ok = vec![(b":status".to_vec(), b"200".to_vec()), (b"a".to_vec(), b"b".to_vec())];
        assert!(parse_response_fields(&ok).is_ok());
        let upper = vec![(b":status".to_vec(), b"200".to_vec()), (b"A".to_vec(), b"b".to_vec())];
        assert!(parse_response_fields(&upper).is_err());
        let late = vec![(b"a".to_vec(), b"b".to_vec()), (b":status".to_vec(), b"200".to_vec())];
        assert!(parse_response_fields(&late).is_err());
        let conn = vec![(b":status".to_vec(), b"200".to_vec()), (b"connection".to_vec(), b"x".to_vec())];
        assert!(parse_response_fields(&conn).is_err());
        let path = vec![(b":status".to_vec(), b"200".to_vec()), (b":path".to_vec(), b"/".to_vec())];
        assert!(parse_response_fields(&path).is_err());
    }
}
