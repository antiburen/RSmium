use crate::w32::{self, HANDLE, k32};
use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Tamano del bloque de lectura y escritura: la memoria del receptor crece por bloques.
const CHUNK: usize = 64 * 1024;
/// Tamano de los buferes del kernel de la tuberia.
const PIPE_BUFFER: u32 = 64 * 1024;
const HEADER: usize = 4;

/// Tamano maximo de un mensaje de control (`AsyncChannel::send_control`).
const MAX_CONTROL_MESSAGE: usize = 4 << 10;
/// Sitio de la cola por encima de `max_queued_bytes`, solo para mensajes de control.
const CONTROL_RESERVE: usize = 1 << 20;

/// Las esperas con plazo se hacen en tramos de esto.
const SLICE: Duration = Duration::from_millis(500);
/// Lo que puede pasar entre dos tramos, ademas del propio tramo, antes de entender que este
/// proceso estuvo parado.
const STOPPED: Duration = Duration::from_secs(2);

/// Un plazo que solo corre mientras corre este proceso. Se espera en tramos y cada uno cuenta lo
/// que pidio; si entre dos pasa mucho mas (el equipo durmio o hiberno, o un depurador o el
/// planificador tuvieron parado el proceso), el otro extremo no ha tenido ocasion de contestar y la
/// cuenta empieza de cero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Patience {
    waited: Duration,
    last: Instant,
}

impl Patience {
    /// Empieza a esperar en `now`.
    pub fn new(now: Instant) -> Patience {
        Patience { waited: Duration::ZERO, last: now }
    }

    /// Anota un tramo de `asked` sin resultado, que acaba en `now`, y devuelve lo esperado que
    /// cuenta.
    pub fn round(&mut self, asked: Duration, now: Instant) -> Duration {
        let passed = now.saturating_duration_since(self.last);
        self.last = now;
        self.waited = if passed > asked.saturating_add(STOPPED) { Duration::ZERO } else { self.waited.saturating_add(asked) };
        self.waited
    }
}

/// Llama a `wait` por tramos hasta que de algo o se agote `limit` (ver [`Patience`]). `now` es el
/// reloj.
fn wait_running<T>(limit: Duration, mut now: impl FnMut() -> Instant, mut wait: impl FnMut(Duration) -> Option<T>) -> Option<T> {
    let mut patience = Patience::new(now());
    let mut waited = Duration::ZERO;
    loop {
        let slice = SLICE.min(limit.saturating_sub(waited));
        if let Some(done) = wait(slice) {
            return Some(done);
        }
        waited = patience.round(slice, now());
        if waited >= limit {
            return None;
        }
    }
}

/// Limites de un canal. Todos son explicitos y aplican a cada extremo por separado.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Tamano maximo de un mensaje (sin cabecera). Se recorta a `u32::MAX`.
    pub max_message: usize,
    /// Bytes maximos encolados para escritura en [`AsyncChannel`].
    pub max_queued_bytes: usize,
    /// Tiempo maximo que puede tardar en salir un mensaje. Si el otro extremo no lee, el
    /// canal se rompe en lugar de bloquear para siempre. `None`: sin limite.
    pub write_timeout: Option<Duration>,
    /// Tiempo maximo esperando un mensaje completo. `None`: sin limite.
    ///
    /// Los dos plazos solo corren mientras corre este proceso (ver [`Patience`]).
    pub read_timeout: Option<Duration>,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { max_message: 16 << 20, max_queued_bytes: 64 << 20, write_timeout: Some(Duration::from_secs(10)), read_timeout: None }
    }
}

/// Error de un canal IPC.
#[derive(Debug)]
pub enum IpcError {
    /// El mensaje supera el maximo. En recepcion el canal queda roto.
    TooLarge {
        len: usize,
        max: usize,
    },
    /// El otro extremo cerro en mitad de una trama.
    Truncated,
    /// El otro extremo cerro el canal limpiamente (entre tramas).
    Disconnected,
    /// Un error previo dejo el flujo desincronizado; el canal ya no es utilizable.
    Broken,
    /// La cola de escritura asincrona esta llena.
    QueueFull,
    /// El otro extremo no lee: un mensaje de control ya no cabe ni en su reserva.
    Unresponsive,
    /// Se agoto un tiempo limite; el canal queda roto.
    TimedOut,
    /// Este extremo se cerro.
    Closed,
    Io(io::Error),
}

impl fmt::Display for IpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IpcError::TooLarge { len, max } => write!(f, "mensaje de {len} bytes supera el maximo de {max}"),
            IpcError::Truncated => f.write_str("trama truncada"),
            IpcError::Disconnected => f.write_str("el otro extremo se desconecto"),
            IpcError::Broken => f.write_str("canal roto"),
            IpcError::QueueFull => f.write_str("cola de escritura llena"),
            IpcError::Unresponsive => f.write_str("el otro extremo no lee"),
            IpcError::TimedOut => f.write_str("tiempo agotado"),
            IpcError::Closed => f.write_str("canal cerrado"),
            IpcError::Io(e) => write!(f, "E/S: {e}"),
        }
    }
}

impl std::error::Error for IpcError {}

fn map_io(e: io::Error) -> IpcError {
    match e.raw_os_error() {
        Some(k32::ERROR_BROKEN_PIPE | k32::ERROR_NO_DATA | k32::ERROR_PIPE_NOT_CONNECTED) => IpcError::Disconnected,
        Some(k32::ERROR_OPERATION_ABORTED) => IpcError::Closed,
        _ => IpcError::Io(e),
    }
}

fn new_event() -> io::Result<OwnedHandle> {
    // SAFETY: sin atributos ni nombre; evento de reinicio manual, no senalado.
    w32::owned_or_null(unsafe { k32::CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) })
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn timeout_ms(t: Option<Duration>) -> u32 {
    match t {
        None => k32::INFINITE,
        Some(d) => u32::try_from(d.as_millis()).unwrap_or(k32::INFINITE - 1).min(k32::INFINITE - 1),
    }
}

/// Crea los dos extremos conectados de una tuberia duplex anonima de hecho (nombre aleatorio,
/// una sola instancia, sin clientes remotos). Ambos son overlapped y no heredables.
pub(crate) fn pipe_pair() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let name = format!(r"\\.\pipe\rsm-{}-{:016x}{:016x}", k32::GetCurrentProcessId(), w32::random_u64()?, w32::random_u64()?);
    let wname = w32::wide(&name)?;
    // SAFETY: nombre valido terminado en NUL; sin atributos de seguridad (DACL por defecto del
    // token, solo este usuario); FIRST_PIPE_INSTANCE impide que otro proceso lo haya creado antes.
    let server = w32::owned_or_invalid(unsafe {
        k32::CreateNamedPipeW(
            wname.as_ptr(),
            k32::PIPE_ACCESS_DUPLEX | k32::FILE_FLAG_OVERLAPPED | k32::FILE_FLAG_FIRST_PIPE_INSTANCE,
            k32::PIPE_TYPE_BYTE | k32::PIPE_READMODE_BYTE | k32::PIPE_WAIT | k32::PIPE_REJECT_REMOTE_CLIENTS,
            1,
            PIPE_BUFFER,
            PIPE_BUFFER,
            0,
            std::ptr::null(),
        )
    })?;
    // SAFETY: igual que arriba; el cliente solo permite identificacion (no suplantacion).
    let client = w32::owned_or_invalid(unsafe {
        k32::CreateFileW(
            wname.as_ptr(),
            k32::GENERIC_READ | k32::GENERIC_WRITE,
            0,
            std::ptr::null(),
            k32::OPEN_EXISTING,
            k32::FILE_FLAG_OVERLAPPED | k32::SECURITY_SQOS_PRESENT | k32::SECURITY_IDENTIFICATION,
            std::ptr::null_mut(),
        )
    })?;
    // El cliente ya esta conectado: ConnectNamedPipe debe responder ERROR_PIPE_CONNECTED.
    let ev = new_event()?;
    let mut ov = k32::OVERLAPPED { Internal: 0, InternalHigh: 0, Offset: 0, OffsetHigh: 0, hEvent: ev.as_raw_handle() };
    // SAFETY: `server` es valido y `ov` vive hasta que la operacion termina (se espera abajo).
    let ok = unsafe { k32::ConnectNamedPipe(server.as_raw_handle(), &mut ov) };
    if ok == 0 {
        let e = io::Error::last_os_error();
        match e.raw_os_error() {
            Some(k32::ERROR_PIPE_CONNECTED) => {}
            Some(k32::ERROR_IO_PENDING) => {
                let mut n = 0;
                // SAFETY: espera a que termine la operacion que usa `ov`.
                w32::check(unsafe { k32::GetOverlappedResult(server.as_raw_handle(), &mut ov, &mut n, 1) })?;
            }
            _ => return Err(e),
        }
    }
    Ok((server, client))
}

struct Inner {
    pipe: OwnedHandle,
    stop: OwnedHandle,
    rd: Mutex<OwnedHandle>,
    wr: Mutex<OwnedHandle>,
    broken: AtomicBool,
    /// Cierre pedido por este extremo: los errores posteriores son `Closed`, no una averia.
    closed: AtomicBool,
    limits: Limits,
}

impl Inner {
    /// Una operacion overlapped que se puede cancelar con `stop` o por tiempo.
    fn transfer(&self, ev: HANDLE, write: bool, ptr: *mut u8, len: u32, timeout: Option<Duration>) -> Result<usize, IpcError> {
        let h = self.pipe.as_raw_handle();
        let mut ov = k32::OVERLAPPED { Internal: 0, InternalHigh: 0, Offset: 0, OffsetHigh: 0, hEvent: ev };
        // SAFETY: `ptr` apunta a `len` bytes validos que el llamante mantiene vivos; `ov` vive en
        // esta pila y no se sale de la funcion hasta que el kernel termina con ambos.
        let ok = unsafe {
            if write { k32::WriteFile(h, ptr, len, std::ptr::null_mut(), &mut ov) } else { k32::ReadFile(h, ptr, len, std::ptr::null_mut(), &mut ov) }
        };
        if ok == 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() != Some(k32::ERROR_IO_PENDING) {
                return Err(map_io(e));
            }
        }
        let handles = [ev, self.stop.as_raw_handle()];
        // SAFETY: dos handles de evento validos.
        let wait = |t: Option<Duration>| unsafe { k32::WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout_ms(t)) };
        let w = match timeout {
            None => wait(None),
            Some(limit) => wait_running(limit, Instant::now, |slice| Some(wait(Some(slice))).filter(|&w| w != k32::WAIT_TIMEOUT)).unwrap_or(k32::WAIT_TIMEOUT),
        };
        let mut n = 0u32;
        if w != k32::WAIT_OBJECT_0 {
            let err = match w {
                k32::WAIT_TIMEOUT => IpcError::TimedOut,
                1 => IpcError::Closed,
                _ => IpcError::Io(io::Error::last_os_error()),
            };
            // SAFETY: cancela la operacion de `ov` y espera a que el kernel deje de usar `ov` y
            // el bufer antes de devolver.
            unsafe {
                k32::CancelIoEx(h, &mut ov);
                k32::GetOverlappedResult(h, &mut ov, &mut n, 1);
            }
            self.broken.store(true, Ordering::Release);
            return Err(err);
        }
        // SAFETY: la operacion termino (evento senalado); solo se recoge el resultado.
        if unsafe { k32::GetOverlappedResult(h, &mut ov, &mut n, 0) } == 0 {
            return Err(map_io(io::Error::last_os_error()));
        }
        Ok(n as usize)
    }

    /// Por que no se puede usar ya el canal.
    fn broken_error(&self) -> IpcError {
        if self.closed.load(Ordering::Acquire) { IpcError::Closed } else { IpcError::Broken }
    }

    /// Lee exactamente `buf.len()` bytes. Devuelve cuantos se leyeron si falla.
    fn read_exact(&self, ev: HANDLE, buf: &mut [u8], timeout: Option<Duration>) -> Result<(), (IpcError, usize)> {
        let mut done = 0;
        while done < buf.len() {
            let want = (buf.len() - done).min(CHUNK) as u32;
            // SAFETY de los datos: el subrango `done..done+want` esta dentro de `buf`.
            match self.transfer(ev, false, buf[done..].as_mut_ptr(), want, timeout) {
                Ok(n) => done += n,
                Err(e) => return Err((e, done)),
            }
        }
        Ok(())
    }

    fn write_all(&self, ev: HANDLE, buf: &[u8], timeout: Option<Duration>) -> Result<(), IpcError> {
        let mut done = 0;
        while done < buf.len() {
            let want = (buf.len() - done).min(CHUNK) as u32;
            // WriteFile no escribe en el bufer: el puntero mutable solo satisface la firma comun.
            let n = self.transfer(ev, true, buf[done..].as_ptr().cast_mut(), want, timeout)?;
            if n == 0 {
                return Err(IpcError::Disconnected);
            }
            done += n;
        }
        Ok(())
    }
}

/// Canal duplex bloqueante. Lecturas y escrituras pueden hacerse a la vez desde hilos
/// distintos (`Channel` es `Send + Sync`). Para no bloquear el hilo de interfaz, use
/// [`Channel::spawn`].
pub struct Channel {
    inner: Arc<Inner>,
}

impl Channel {
    /// Dos extremos conectados dentro del mismo proceso.
    pub fn pair() -> io::Result<(Channel, Channel)> {
        Self::pair_with(Limits::default())
    }

    pub fn pair_with(limits: Limits) -> io::Result<(Channel, Channel)> {
        let (a, b) = pipe_pair()?;
        Ok((Channel::from_pipe(a, limits)?, Channel::from_pipe(b, limits)?))
    }

    /// Envuelve el extremo de una tuberia abierta en modo overlapped.
    pub(crate) fn from_pipe(pipe: OwnedHandle, mut limits: Limits) -> io::Result<Channel> {
        limits.max_message = limits.max_message.min(u32::MAX as usize);
        Ok(Channel {
            inner: Arc::new(Inner {
                pipe,
                stop: new_event()?,
                rd: Mutex::new(new_event()?),
                wr: Mutex::new(new_event()?),
                broken: AtomicBool::new(false),
                closed: AtomicBool::new(false),
                limits,
            }),
        })
    }

    pub fn limits(&self) -> Limits {
        self.inner.limits
    }

    /// Envia un mensaje completo. Bloquea hasta entregarlo al kernel o hasta `write_timeout`.
    pub fn send(&self, msg: &[u8]) -> Result<(), IpcError> {
        let inner = &self.inner;
        let max = inner.limits.max_message;
        if msg.len() > max {
            return Err(IpcError::TooLarge { len: msg.len(), max });
        }
        if inner.broken.load(Ordering::Acquire) {
            return Err(inner.broken_error());
        }
        let ev = lock(&inner.wr);
        let header = (msg.len() as u32).to_le_bytes();
        let t = inner.limits.write_timeout;
        let r = inner.write_all(ev.as_raw_handle(), &header, t).and_then(|()| inner.write_all(ev.as_raw_handle(), msg, t));
        if r.is_err() {
            inner.broken.store(true, Ordering::Release);
        }
        r
    }

    /// Recibe el siguiente mensaje completo.
    pub fn recv(&self) -> Result<Vec<u8>, IpcError> {
        let inner = &self.inner;
        if inner.broken.load(Ordering::Acquire) {
            return Err(inner.broken_error());
        }
        let ev = lock(&inner.rd);
        let ev = ev.as_raw_handle();
        let t = inner.limits.read_timeout;
        let mut header = [0u8; HEADER];
        if let Err((e, got)) = inner.read_exact(ev, &mut header, t) {
            inner.broken.store(true, Ordering::Release);
            return Err(match e {
                IpcError::Disconnected if got > 0 => IpcError::Truncated,
                e => e,
            });
        }
        let len = u32::from_le_bytes(header) as usize;
        let max = inner.limits.max_message;
        if len > max {
            inner.broken.store(true, Ordering::Release);
            return Err(IpcError::TooLarge { len, max });
        }
        // Nunca se reserva `len` de golpe: se crece por bloques segun llegan los bytes.
        let mut out: Vec<u8> = Vec::new();
        while out.len() < len {
            let start = out.len();
            let want = (len - start).min(CHUNK);
            out.resize(start + want, 0);
            if let Err((e, _)) = inner.read_exact(ev, &mut out[start..], t) {
                inner.broken.store(true, Ordering::Release);
                return Err(match e {
                    IpcError::Disconnected => IpcError::Truncated,
                    e => e,
                });
            }
        }
        Ok(out)
    }

    /// Cierra este extremo: desbloquea cualquier `send`/`recv` en curso en otros hilos.
    pub fn close(&self) {
        // Antes que `broken`: quien vea el canal roto debe poder saber que fue un cierre.
        self.inner.closed.store(true, Ordering::Release);
        self.inner.broken.store(true, Ordering::Release);
        // SAFETY: `stop` es un evento valido propiedad de `inner`.
        unsafe { k32::SetEvent(self.inner.stop.as_raw_handle()) };
    }

    pub fn is_broken(&self) -> bool {
        self.inner.broken.load(Ordering::Acquire)
    }

    /// Mueve el canal a dos hilos propios: uno lee y llama a `on_message` (en ese hilo) y otro
    /// escribe desde una cola acotada en bytes. Nada bloquea al hilo que llama a `send`.
    /// Tras un error, `on_message` recibe ese error una vez y el hilo lector termina.
    pub fn spawn<F>(self, mut on_message: F) -> io::Result<AsyncChannel>
    where
        F: FnMut(Result<Vec<u8>, IpcError>) + Send + 'static,
    {
        let queue = Arc::new(WriteQueue { state: Mutex::new(QueueState::default()), cv: Condvar::new() });
        let chan = Arc::new(self);
        let rchan = Arc::clone(&chan);
        let reader = thread::Builder::new().name("rsm-ipc-read".into()).spawn(move || {
            loop {
                match rchan.recv() {
                    Ok(m) => on_message(Ok(m)),
                    Err(IpcError::Closed) => break,
                    Err(e) => {
                        on_message(Err(e));
                        break;
                    }
                }
            }
        })?;
        let wchan = Arc::clone(&chan);
        let wq = Arc::clone(&queue);
        let writer = thread::Builder::new().name("rsm-ipc-write".into()).spawn(move || {
            loop {
                let msg = {
                    let mut st = lock(&wq.state);
                    loop {
                        if st.closed {
                            return;
                        }
                        if let Some(m) = st.msgs.pop_front() {
                            break m;
                        }
                        st = wq.cv.wait(st).unwrap_or_else(|p| p.into_inner());
                    }
                };
                let r = wchan.send(&msg);
                let mut st = lock(&wq.state);
                st.bytes -= msg.len();
                if r.is_err() {
                    st.closed = true;
                    st.stalled |= matches!(r, Err(IpcError::TimedOut));
                    st.failed = true;
                    st.msgs.clear();
                    st.bytes = 0;
                    st.drained = None;
                    return;
                }
                let low = st.bytes;
                if let Some((_, f)) = st.drained.take_if(|d| low <= d.0) {
                    // Fuera del cerrojo: el aviso puede volver a mirar la cola.
                    drop(st);
                    f();
                }
            }
        });
        let writer = match writer {
            Ok(w) => w,
            Err(e) => {
                chan.close();
                let _ = reader.join();
                return Err(e);
            }
        };
        Ok(AsyncChannel { chan, queue, reader: Some(reader), writer: Some(writer) })
    }
}

impl fmt::Debug for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Channel").field("broken", &self.is_broken()).finish()
    }
}

#[derive(Default)]
struct QueueState {
    msgs: VecDeque<Vec<u8>>,
    bytes: usize,
    closed: bool,
    failed: bool,
    /// El otro extremo no recoge (ver [`AsyncChannel::stalled`]).
    stalled: bool,
    /// Aviso pendiente de que la cola bajo (ver [`AsyncChannel::when_below`]).
    drained: Option<(usize, Drained)>,
}

/// Aviso de que la cola de escritura bajo.
type Drained = Box<dyn FnOnce() + Send>;

struct WriteQueue {
    state: Mutex<QueueState>,
    cv: Condvar,
}

/// Canal servido por dos hilos. Al soltarlo se cierra el canal y se esperan los hilos.
pub struct AsyncChannel {
    chan: Arc<Channel>,
    queue: Arc<WriteQueue>,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
}

impl AsyncChannel {
    /// Encola un mensaje sin bloquear.
    pub fn send(&self, msg: Vec<u8>) -> Result<(), IpcError> {
        self.send_below(msg, usize::MAX)
    }

    /// Como [`Self::send`], pero solo encola mientras lo pendiente no llegue a `ceiling`: para
    /// quien puede esperar (datos en bloque) y asi deja sitio en la cola a los demas. Un mensaje
    /// mayor que `ceiling` entra si la cola esta por debajo. Sin sitio: [`IpcError::QueueFull`].
    pub fn send_below(&self, msg: Vec<u8>, ceiling: usize) -> Result<(), IpcError> {
        let limits = self.chan.limits();
        if msg.len() > limits.max_message {
            return Err(IpcError::TooLarge { len: msg.len(), max: limits.max_message });
        }
        let mut st = lock(&self.queue.state);
        if st.failed {
            return Err(self.chan.inner.broken_error());
        }
        if st.closed {
            return Err(IpcError::Closed);
        }
        if st.bytes >= ceiling || st.bytes.saturating_add(msg.len()) > limits.max_queued_bytes {
            return Err(IpcError::QueueFull);
        }
        st.bytes += msg.len();
        st.msgs.push_back(msg);
        self.queue.cv.notify_one();
        Ok(())
    }

    /// Encola, sin bloquear, un mensaje pequeno que el otro extremo no puede perder (hay quien
    /// espera sin plazo su efecto, o nadie lo volvera a mandar). Va en la misma cola y orden que
    /// [`Self::send`], pero tiene ademas una reserva de 1 MiB para cuando los demas ya no caben.
    /// `Ok`: encolado. [`IpcError::Unresponsive`]: tampoco cabe en la reserva; el otro extremo no
    /// lee y quien llama tiene que darlo por perdido. Mas de 4 KiB se rechaza:
    /// la reserva no es una forma de saltarse el tope.
    pub fn send_control(&self, msg: Vec<u8>) -> Result<(), IpcError> {
        let limits = self.chan.limits();
        let max = MAX_CONTROL_MESSAGE.min(limits.max_message);
        if msg.len() > max {
            return Err(IpcError::TooLarge { len: msg.len(), max });
        }
        let mut st = lock(&self.queue.state);
        if st.failed {
            return Err(self.chan.inner.broken_error());
        }
        if st.closed {
            return Err(IpcError::Closed);
        }
        if st.bytes.saturating_add(msg.len()) > limits.max_queued_bytes.saturating_add(CONTROL_RESERVE) {
            st.stalled = true;
            return Err(IpcError::Unresponsive);
        }
        st.bytes += msg.len();
        st.msgs.push_back(msg);
        self.queue.cv.notify_one();
        Ok(())
    }

    /// El otro extremo dejo de recoger lo que se le manda: un mensaje no salio en `write_timeout` o
    /// uno de control ya no cupo en su reserva. No se deshace: quien lo ve lo da por perdido.
    pub fn stalled(&self) -> bool {
        lock(&self.queue.state).stalled
    }

    /// Bytes pendientes de escribir (incluido el mensaje en curso).
    pub fn queued_bytes(&self) -> usize {
        lock(&self.queue.state).bytes
    }

    /// Llama a `f` una vez, cuando los bytes pendientes de escribir sean `low` o menos: ahora mismo
    /// (en este hilo) si ya lo son, y si no en el hilo escritor. Solo hay un aviso pendiente (el
    /// ultimo pedido sustituye al anterior) y no llega si el canal se rompe o se cierra antes.
    pub fn when_below(&self, low: usize, f: impl FnOnce() + Send + 'static) {
        let mut st = lock(&self.queue.state);
        if st.closed || st.failed {
            return;
        }
        if st.bytes <= low {
            drop(st);
            f();
        } else {
            st.drained = Some((low, Box::new(f)));
        }
    }

    pub fn is_alive(&self) -> bool {
        !self.chan.is_broken() && !lock(&self.queue.state).failed
    }

    pub fn close(&self) {
        {
            let mut st = lock(&self.queue.state);
            st.closed = true;
            st.msgs.clear();
            st.drained = None;
        }
        self.queue.cv.notify_all();
        self.chan.close();
    }
}

impl Drop for AsyncChannel {
    fn drop(&mut self) {
        self.close();
        let me = thread::current().id();
        for h in [self.reader.take(), self.writer.take()].into_iter().flatten() {
            // Si se suelta desde el propio callback del lector no se puede esperar a si mismo.
            if h.thread().id() != me {
                let _ = h.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn raw_write(c: &Channel, bytes: &[u8]) {
        let ev = lock(&c.inner.wr);
        c.inner.write_all(ev.as_raw_handle(), bytes, None).unwrap();
    }

    #[test]
    fn roundtrip_and_empty() {
        let (a, b) = Channel::pair().unwrap();
        a.send(b"hola").unwrap();
        a.send(b"").unwrap();
        assert_eq!(b.recv().unwrap(), b"hola");
        assert_eq!(b.recv().unwrap(), b"");
        b.send(b"respuesta").unwrap();
        assert_eq!(a.recv().unwrap(), b"respuesta");
    }

    #[test]
    fn large_message_concurrent() {
        let (a, b) = Channel::pair().unwrap();
        let msg: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        let expected = msg.clone();
        let t = thread::spawn(move || a.send(&msg).map(|_| a));
        assert_eq!(b.recv().unwrap(), expected);
        t.join().unwrap().unwrap();
    }

    #[test]
    fn header_above_max_is_rejected_without_allocating() {
        let (a, b) = Channel::pair().unwrap();
        raw_write(&a, &u32::MAX.to_le_bytes());
        match b.recv() {
            Err(IpcError::TooLarge { len, .. }) => assert_eq!(len, u32::MAX as usize),
            r => panic!("esperaba TooLarge, {r:?}"),
        }
        assert!(matches!(b.recv(), Err(IpcError::Broken)));
    }

    /// El aviso de cola baja llega cuando el otro extremo lee, no antes; y en el acto si ya esta baja.
    #[test]
    fn avisa_cuando_la_cola_baja() {
        let limits = Limits { max_queued_bytes: 8 << 20, write_timeout: None, ..Limits::default() };
        let (a, b) = Channel::pair_with(limits).unwrap();
        let a = a.spawn(|_| {}).unwrap();
        let (tx, rx) = mpsc::channel();
        let t = tx.clone();
        a.when_below(0, move || t.send(0).unwrap());
        assert_eq!(rx.try_recv(), Ok(0), "la cola vacia avisa en el acto");
        // Mucho mas que lo que cabe en la tuberia: sin leer, la cola no baja.
        a.send(vec![1; 1 << 20]).unwrap();
        a.send(vec![2; 1 << 20]).unwrap();
        a.when_below(0, move || tx.send(1).unwrap());
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
        assert_eq!(b.recv().unwrap().len(), 1 << 20);
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty), "aun queda un mensaje");
        assert_eq!(b.recv().unwrap().len(), 1 << 20);
        assert_eq!(rx.recv_timeout(Duration::from_secs(60)), Ok(1));
    }

    /// Quien manda datos en bloque con un techo deja sitio en la cola a los demas.
    #[test]
    fn send_below_leaves_room_for_others() {
        let limits = Limits { max_message: 8 << 20, max_queued_bytes: 8 << 20, write_timeout: None, ..Limits::default() };
        let (a, b) = Channel::pair_with(limits).unwrap();
        let a = a.spawn(|_| {}).unwrap();
        // Mayor que el techo, con la cola vacia: entra. No cabe en la tuberia, asi que se queda.
        a.send_below(vec![1; 2 << 20], 1 << 20).unwrap();
        assert!(matches!(a.send_below(vec![2], 1 << 20), Err(IpcError::QueueFull)));
        a.send(vec![3]).unwrap();
        assert_eq!(b.recv().unwrap().len(), 2 << 20);
        assert_eq!(b.recv().unwrap(), vec![3]);
        assert!(!a.stalled());
    }

    /// Un mensaje que no sale en `write_timeout` es un extremo que no recoge; uno que se cierra, no.
    #[test]
    fn stalled_is_a_peer_that_does_not_read() {
        let limits = Limits { write_timeout: Some(Duration::from_millis(50)), ..Limits::default() };
        let (a, _b) = Channel::pair_with(limits).unwrap();
        let a = a.spawn(|_| {}).unwrap();
        a.send(vec![1; 1 << 20]).unwrap();
        let until = std::time::Instant::now() + Duration::from_secs(60);
        while !a.stalled() {
            assert!(std::time::Instant::now() < until);
            thread::sleep(Duration::from_millis(5));
        }
        let (a, b) = Channel::pair().unwrap();
        let a = a.spawn(|_| {}).unwrap();
        drop(b);
        while a.send(vec![1; 1 << 16]).is_ok() {
            assert!(std::time::Instant::now() < until);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!a.stalled());
    }

    /// El plazo solo corre mientras corre el proceso: una parada (suspension, hibernacion,
    /// depurador) no cuenta, y despues hay que esperar otra vez el plazo entero.
    #[test]
    fn a_stop_of_the_process_does_not_count_against_the_peer() {
        let start = Instant::now();
        // Reloj y espera falsos: cada tramo adelanta el reloj lo pedido, mas una parada en la ronda
        // que diga `stops`. Devuelve cuantas rondas hicieron falta para agotar 20 s.
        let rounds = |stops: &[(u32, Duration)]| {
            let clock = std::cell::Cell::new(start);
            let mut done = 0;
            let out = wait_running(
                Duration::from_secs(20),
                || clock.get(),
                |slice| {
                    done += 1;
                    let stop = stops.iter().find(|s| s.0 == done).map_or(Duration::ZERO, |s| s.1);
                    clock.set(clock.get() + slice + stop);
                    None::<()>
                },
            );
            assert!(out.is_none());
            done
        };
        assert_eq!(rounds(&[]), 40);
        // Ocho horas dormido a falta de una ronda: quedan las 40 enteras.
        assert_eq!(rounds(&[(39, Duration::from_secs(8 * 3600))]), 79);
        assert_eq!(rounds(&[(10, Duration::from_secs(30)), (45, Duration::from_secs(30))]), 85);
        // Una ronda algo lenta cuenta como una mas.
        assert_eq!(rounds(&[(1, Duration::from_secs(1))]), 40);
        // Una parada entre dos tramos tambien.
        let mut patience = Patience::new(start);
        let half = Duration::from_millis(500);
        assert_eq!(patience.round(half, start + half), half);
        assert_eq!(patience.round(half, start + Duration::from_secs(60)), Duration::ZERO);
        // Lo que llega se devuelve en su tramo.
        assert_eq!(wait_running(Duration::from_secs(20), Instant::now, |_| Some(7)), Some(7));
    }

    /// Los mensajes de control entran con la cola llena, en su sitio entre los demas; solo si son
    /// pequenos, y hasta que se llena la reserva.
    #[test]
    fn control_messages_use_a_bounded_reserve() {
        let limits = Limits { max_message: 8 << 20, max_queued_bytes: 1 << 20, write_timeout: None, ..Limits::default() };
        let (a, b) = Channel::pair_with(limits).unwrap();
        let a = a.spawn(|_| {}).unwrap();
        // No cabe en la tuberia: sin leer, sigue en la cola y la llena.
        a.send(vec![1; 1 << 20]).unwrap();
        assert!(matches!(a.send(vec![2]), Err(IpcError::QueueFull)));
        a.send_control(vec![3; 10]).unwrap();
        assert!(matches!(a.send_control(vec![0; MAX_CONTROL_MESSAGE + 1]), Err(IpcError::TooLarge { .. })));
        let mut queued = 0;
        assert!(!a.stalled());
        let full = loop {
            match a.send_control(vec![4; MAX_CONTROL_MESSAGE]) {
                Ok(()) => queued += 1,
                Err(e) => break e,
            }
        };
        assert!(matches!(full, IpcError::Unresponsive), "{full}");
        assert!(a.stalled(), "ni en la reserva: el otro extremo no recoge");
        assert_eq!(queued, (CONTROL_RESERVE - 10) / MAX_CONTROL_MESSAGE);
        assert_eq!(b.recv().unwrap().len(), 1 << 20);
        assert_eq!(b.recv().unwrap(), vec![3; 10]);
        for _ in 0..queued {
            assert_eq!(b.recv().unwrap(), vec![4; MAX_CONTROL_MESSAGE]);
        }
        // Con sitio otra vez, los dos tipos siguen en el orden en que se pidieron.
        a.send(vec![5]).unwrap();
        a.send_control(vec![6]).unwrap();
        a.send(vec![7]).unwrap();
        for n in [5, 6, 7] {
            assert_eq!(b.recv().unwrap(), vec![n]);
        }
        a.close();
        assert!(matches!(a.send_control(vec![8]), Err(IpcError::Closed)));
    }

    #[test]
    fn send_above_max_is_refused_locally() {
        let limits = Limits { max_message: 1024, ..Limits::default() };
        let (a, b) = Channel::pair_with(limits).unwrap();
        assert!(matches!(a.send(&[0u8; 1025]), Err(IpcError::TooLarge { len: 1025, max: 1024 })));
        a.send(&[1u8; 1024]).unwrap();
        assert_eq!(b.recv().unwrap().len(), 1024);
        assert!(!a.is_broken());
    }

    #[test]
    fn truncated_body() {
        let (a, b) = Channel::pair().unwrap();
        let mut frame = 100u32.to_le_bytes().to_vec();
        frame.extend_from_slice(&[1u8; 10]);
        raw_write(&a, &frame);
        drop(a);
        assert!(matches!(b.recv(), Err(IpcError::Truncated)));
    }

    #[test]
    fn truncated_header() {
        let (a, b) = Channel::pair().unwrap();
        raw_write(&a, &[5, 0]);
        drop(a);
        assert!(matches!(b.recv(), Err(IpcError::Truncated)));
    }

    #[test]
    fn clean_disconnect() {
        let (a, b) = Channel::pair().unwrap();
        a.send(b"x").unwrap();
        drop(a);
        assert_eq!(b.recv().unwrap(), b"x");
        assert!(matches!(b.recv(), Err(IpcError::Disconnected)));
        assert!(matches!(b.send(b"y"), Err(IpcError::Broken | IpcError::Disconnected)));
    }

    #[test]
    fn garbage_stream_never_panics() {
        // Bytes arbitrarios: o mensajes validos o un error, nunca panico ni reserva enorme.
        let limits = Limits { max_message: 4096, ..Limits::default() };
        let (a, b) = Channel::pair_with(limits).unwrap();
        let mut x: u32 = 0x1234_5678;
        let mut junk = Vec::new();
        for _ in 0..20_000 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            junk.push(x as u8);
        }
        let t = thread::spawn(move || {
            raw_write(&a, &junk);
            drop(a);
        });
        let mut msgs = 0;
        let end = loop {
            match b.recv() {
                Ok(m) => {
                    assert!(m.len() <= 4096);
                    msgs += 1;
                }
                Err(e) => break e,
            }
        };
        t.join().unwrap();
        assert!(matches!(end, IpcError::TooLarge { .. } | IpcError::Truncated | IpcError::Disconnected), "{end:?} tras {msgs}");
    }

    #[test]
    fn closing_before_use_is_not_a_failure() {
        let (a, b) = Channel::pair().unwrap();
        b.close();
        assert!(matches!(b.recv(), Err(IpcError::Closed)));
        assert!(matches!(b.send(b"x"), Err(IpcError::Closed)));
        drop(a);
        // Cerrar un canal asincrono recien creado no avisa de ningun error.
        for _ in 0..200 {
            let (_a, b) = Channel::pair().unwrap();
            let (tx, rx) = mpsc::channel();
            drop(b.spawn(move |m| tx.send(m.is_err()).unwrap_or(())).unwrap());
            assert!(rx.recv().is_err(), "el cierre se notifico como error");
        }
    }

    #[test]
    fn close_unblocks_recv() {
        let (a, b) = Channel::pair().unwrap();
        let b = Arc::new(b);
        let b2 = Arc::clone(&b);
        let t = thread::spawn(move || b2.recv());
        thread::sleep(Duration::from_millis(50));
        b.close();
        assert!(matches!(t.join().unwrap(), Err(IpcError::Closed)));
        drop(a);
    }

    #[test]
    fn read_timeout_breaks_channel() {
        let limits = Limits { read_timeout: Some(Duration::from_millis(50)), ..Limits::default() };
        let (a, b) = Channel::pair_with(limits).unwrap();
        raw_write(&a, &10u32.to_le_bytes());
        assert!(matches!(b.recv(), Err(IpcError::TimedOut)));
        assert!(b.is_broken());
    }

    #[test]
    fn hostile_peer_that_never_reads_cannot_block_sender() {
        // Sin plazo de escritura, el escritor no se rinde nunca: un `send` que esperara al otro
        // extremo no volveria, y cada uno ha de contestar que la cola esta llena.
        let limits = Limits { max_message: 1 << 20, max_queued_bytes: 4 << 20, write_timeout: None, read_timeout: None };
        let (a, _peer_never_reads) = Channel::pair_with(limits).unwrap();
        let ac = a.spawn(|_| {}).unwrap();
        let (tx, rx) = mpsc::channel();
        let sender = thread::spawn(move || {
            let full = (0..64).find_map(|_| ac.send(vec![0u8; 1 << 20]).err());
            let _ = tx.send(matches!(full, Some(IpcError::QueueFull)));
            ac
        });
        // El plazo solo protege de un cuelgue.
        assert_eq!(rx.recv_timeout(Duration::from_secs(60)), Ok(true), "la cola debe acotarse sin bloquear `send`");
        drop(sender.join().unwrap());

        // Con plazo, el escritor se rinde y el canal queda roto.
        let limits = Limits { write_timeout: Some(Duration::from_millis(300)), ..limits };
        let (a, _peer_never_reads) = Channel::pair_with(limits).unwrap();
        let ac = a.spawn(|_| {}).unwrap();
        ac.send(vec![0u8; 1 << 20]).unwrap();
        let t0 = std::time::Instant::now();
        while ac.is_alive() && t0.elapsed() < Duration::from_secs(60) {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!ac.is_alive());
    }

    #[test]
    fn async_roundtrip() {
        let (a, b) = Channel::pair().unwrap();
        let (tx, rx) = mpsc::channel();
        let ab = b
            .spawn(move |m| {
                let _ = tx.send(m);
            })
            .unwrap();
        let aa = a.spawn(|_| {}).unwrap();
        for i in 0..100u32 {
            aa.send(i.to_le_bytes().to_vec()).unwrap();
        }
        for i in 0..100u32 {
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap(), i.to_le_bytes());
        }
        drop(aa);
        assert!(matches!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Err(IpcError::Disconnected)));
        drop(ab);
    }
}
