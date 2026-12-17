//! Objetos COM propios: un `IMFByteStream` de solo lectura sobre una fuente de bytes de Rust
//! (la alimenta la red) y un `IMFAsyncCallback` que despierta a quien espera.
//!
//! Las lecturas asincronas se atienden en un hilo propio del flujo: una fuente de red puede
//! bloquear mucho tiempo y no debe retener los hilos de trabajo de Media Foundation.

#![allow(non_snake_case)]

use super::com::{self, ComPtr, GUID, com_call, guid};
use crate::w32::HRESULT;
use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Fuente de bytes con acceso aleatorio. Las lecturas pueden bloquear hasta que haya datos.
pub trait ByteSource: Send + Sync + 'static {
    /// Longitud total, si se conoce.
    fn len(&self) -> Option<u64>;
    /// `true` si la longitud es cero.
    fn is_empty(&self) -> bool {
        self.len() == Some(0)
    }
    /// Lee en `pos`. `Ok(0)` es el final; un error aborta la reproduccion.
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize>;
    /// Como [`Self::read_at`] pero sin esperar: llena `buf` entero (o hasta el final) con lo que
    /// ya se tiene, o devuelve `None`.
    fn read_ready(&self, pos: u64, buf: &mut [u8]) -> Option<usize> {
        let _ = (pos, buf);
        None
    }
    /// Si admite saltos (peticiones de rango).
    fn seekable(&self) -> bool {
        true
    }
}

const IID_IMFBYTESTREAM: GUID = guid(0xad4c1b00, 0x4bf7, 0x422f, [0x91, 0x75, 0x75, 0x66, 0x93, 0xd9, 0x13, 0x0d]);
const IID_IMFASYNCCALLBACK: GUID = guid(0xa27003cf, 0x2354, 0x4f2a, [0x8d, 0x6a, 0xab, 0x7c, 0xff, 0x15, 0x43, 0x7e]);

const MF_E_BYTESTREAM_UNKNOWN_LENGTH: HRESULT = 0xC00D_36FBu32 as i32;
const MFBYTESTREAM_IS_READABLE: u32 = 1;
const MFBYTESTREAM_IS_SEEKABLE: u32 = 4;
/// Lectura maxima por llamada: nunca se confia en el tamano que pide el llamante mas alla de esto.
const MAX_READ: u32 = 16 << 20;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

struct Shared {
    source: Arc<dyn ByteSource>,
    pos: Mutex<u64>,
    /// Resultado de cada lectura asincrona, por puntero de su `IMFAsyncResult`.
    results: Mutex<HashMap<usize, (HRESULT, u32)>>,
    /// Lecturas asincronas en la cola del hilo lector.
    queued: AtomicU32,
}

impl Shared {
    fn read(&self, buf: &mut [u8]) -> (HRESULT, u32) {
        let mut pos = lock(&self.pos);
        // Media Foundation toma una lectura corta por el final del archivo: se completa.
        let mut done = 0;
        while done < buf.len() {
            match self.source.read_at(*pos, &mut buf[done..]) {
                Ok(0) => break,
                Ok(n) => {
                    let n = n.min(buf.len() - done);
                    *pos += n as u64;
                    done += n;
                }
                Err(_) => return (com::E_ABORT, 0),
            }
        }
        (com::S_OK, done as u32)
    }
}

struct ReadJob {
    buf: *mut u8,
    len: u32,
    callback: ComPtr,
    state: Option<ComPtr>,
}

// SAFETY: `buf` es memoria del llamante de BeginRead, que por contrato sigue viva y sin tocar
// hasta que se invoque su callback; solo la usa el hilo lector.
unsafe impl Send for ReadJob {}

#[repr(C)]
struct StreamVtbl {
    QueryInterface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    AddRef: unsafe extern "system" fn(*mut c_void) -> u32,
    Release: unsafe extern "system" fn(*mut c_void) -> u32,
    GetCapabilities: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
    GetLength: unsafe extern "system" fn(*mut c_void, *mut u64) -> HRESULT,
    SetLength: unsafe extern "system" fn(*mut c_void, u64) -> HRESULT,
    GetCurrentPosition: unsafe extern "system" fn(*mut c_void, *mut u64) -> HRESULT,
    SetCurrentPosition: unsafe extern "system" fn(*mut c_void, u64) -> HRESULT,
    IsEndOfStream: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
    Read: unsafe extern "system" fn(*mut c_void, *mut u8, u32, *mut u32) -> HRESULT,
    BeginRead: unsafe extern "system" fn(*mut c_void, *mut u8, u32, *mut c_void, *mut c_void) -> HRESULT,
    EndRead: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut u32) -> HRESULT,
    Write: unsafe extern "system" fn(*mut c_void, *const u8, u32, *mut u32) -> HRESULT,
    BeginWrite: unsafe extern "system" fn(*mut c_void, *const u8, u32, *mut c_void, *mut c_void) -> HRESULT,
    EndWrite: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut u32) -> HRESULT,
    Seek: unsafe extern "system" fn(*mut c_void, i32, i64, u32, *mut u64) -> HRESULT,
    Flush: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    Close: unsafe extern "system" fn(*mut c_void) -> HRESULT,
}

#[repr(C)]
struct StreamObj {
    vtbl: *const StreamVtbl,
    refs: AtomicU32,
    shared: Arc<Shared>,
    jobs: Mutex<Option<mpsc::Sender<ReadJob>>>,
}

static STREAM_VTBL: StreamVtbl = StreamVtbl {
    QueryInterface: s_query,
    AddRef: s_addref,
    Release: s_release,
    GetCapabilities: s_caps,
    GetLength: s_len,
    SetLength: s_set_len,
    GetCurrentPosition: s_pos,
    SetCurrentPosition: s_set_pos,
    IsEndOfStream: s_eos,
    Read: s_read,
    BeginRead: s_begin_read,
    EndRead: s_end_read,
    Write: s_write,
    BeginWrite: s_begin_write,
    EndWrite: s_end_write,
    Seek: s_seek,
    Flush: s_flush,
    Close: s_close,
};

/// # Safety
/// `this` es un puntero a un `StreamObj` vivo (lo garantiza COM mientras haya referencias).
unsafe fn obj<'a>(this: *mut c_void) -> &'a StreamObj {
    // SAFETY: ver arriba.
    unsafe { &*(this as *const StreamObj) }
}

unsafe extern "system" fn s_query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() || iid.is_null() {
        return com::E_POINTER;
    }
    // SAFETY: punteros no nulos que el llamante mantiene validos.
    unsafe {
        if *iid == com::IID_IUNKNOWN || *iid == IID_IMFBYTESTREAM {
            s_addref(this);
            *out = this;
            com::S_OK
        } else {
            *out = std::ptr::null_mut();
            com::E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn s_addref(this: *mut c_void) -> u32 {
    // SAFETY: objeto vivo.
    unsafe { obj(this) }.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "system" fn s_release(this: *mut c_void) -> u32 {
    // SAFETY: objeto vivo hasta que la cuenta llega a cero.
    let left = unsafe { obj(this) }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        // SAFETY: ultima referencia; el objeto se creo con Box::into_raw.
        drop(unsafe { Box::from_raw(this as *mut StreamObj) });
    }
    left
}

unsafe extern "system" fn s_caps(this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return com::E_POINTER;
    }
    // SAFETY: objeto vivo y puntero de salida no nulo.
    unsafe {
        let seek = if obj(this).shared.source.seekable() { MFBYTESTREAM_IS_SEEKABLE } else { 0 };
        *out = MFBYTESTREAM_IS_READABLE | seek;
    }
    com::S_OK
}

unsafe extern "system" fn s_len(this: *mut c_void, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return com::E_POINTER;
    }
    // SAFETY: objeto vivo y puntero de salida no nulo.
    unsafe {
        match obj(this).shared.source.len() {
            Some(n) => {
                *out = n;
                com::S_OK
            }
            None => MF_E_BYTESTREAM_UNKNOWN_LENGTH,
        }
    }
}

unsafe extern "system" fn s_set_len(_this: *mut c_void, _len: u64) -> HRESULT {
    com::E_NOTIMPL
}

unsafe extern "system" fn s_pos(this: *mut c_void, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return com::E_POINTER;
    }
    // SAFETY: objeto vivo y puntero de salida no nulo.
    unsafe { *out = *lock(&obj(this).shared.pos) };
    com::S_OK
}

unsafe extern "system" fn s_set_pos(this: *mut c_void, pos: u64) -> HRESULT {
    // SAFETY: objeto vivo.
    let o = unsafe { obj(this) };
    if pos > 0 && !o.shared.source.seekable() {
        return com::E_NOTIMPL;
    }
    *lock(&o.shared.pos) = pos;
    com::S_OK
}

unsafe extern "system" fn s_eos(this: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return com::E_POINTER;
    }
    // SAFETY: objeto vivo y puntero de salida no nulo.
    unsafe {
        let o = obj(this);
        let pos = *lock(&o.shared.pos);
        *out = i32::from(o.shared.source.len().is_some_and(|n| pos >= n));
    }
    com::S_OK
}

unsafe extern "system" fn s_read(this: *mut c_void, buf: *mut u8, len: u32, read: *mut u32) -> HRESULT {
    if buf.is_null() || read.is_null() {
        return com::E_POINTER;
    }
    let len = len.min(MAX_READ);
    // SAFETY: el llamante entrega `len` bytes escribibles en `buf`; objeto vivo.
    unsafe {
        let slice = std::slice::from_raw_parts_mut(buf, len as usize);
        let (hr, n) = obj(this).shared.read(slice);
        *read = n;
        hr
    }
}

unsafe extern "system" fn s_begin_read(this: *mut c_void, buf: *mut u8, len: u32, callback: *mut c_void, state: *mut c_void) -> HRESULT {
    if buf.is_null() || callback.is_null() {
        return com::E_POINTER;
    }
    // SAFETY: objeto vivo; `callback` y `state` son interfaces validas del llamante, de las
    // que se toma una referencia propia con AddRef antes de guardarlas.
    unsafe {
        let o = obj(this);
        com_call!(callback, 1, fn() -> u32,);
        let callback = ComPtr::from_raw(callback).expect("no nulo");
        let state = if state.is_null() {
            None
        } else {
            com_call!(state, 1, fn() -> u32,);
            ComPtr::from_raw(state)
        };
        let job = ReadJob { buf, len: len.min(MAX_READ), callback, state };
        // Lo que ya esta en memoria se entrega aqui mismo: pasar por otro hilo cuesta dos
        // cambios de contexto por lectura, y con la CPU ocupada cada uno es una espera.
        if o.shared.queued.load(Ordering::Acquire) == 0 {
            let slice = std::slice::from_raw_parts_mut(job.buf, job.len as usize);
            let mut pos = lock(&o.shared.pos);
            if let Some(n) = o.shared.source.read_ready(*pos, slice) {
                let n = n.min(slice.len());
                *pos += n as u64;
                drop(pos);
                complete(&o.shared, &job, com::S_OK, n as u32);
                return com::S_OK;
            }
        }
        o.shared.queued.fetch_add(1, Ordering::AcqRel);
        match lock(&o.jobs).as_ref() {
            Some(tx) if tx.send(job).is_ok() => com::S_OK,
            _ => com::E_ABORT,
        }
    }
}

unsafe extern "system" fn s_end_read(this: *mut c_void, result: *mut c_void, read: *mut u32) -> HRESULT {
    if result.is_null() || read.is_null() {
        return com::E_POINTER;
    }
    // SAFETY: objeto vivo y puntero de salida no nulo.
    unsafe {
        match lock(&obj(this).shared.results).remove(&(result as usize)) {
            Some((hr, n)) => {
                *read = n;
                hr
            }
            None => {
                *read = 0;
                com::E_INVALIDARG
            }
        }
    }
}

unsafe extern "system" fn s_write(_this: *mut c_void, _buf: *const u8, _len: u32, _written: *mut u32) -> HRESULT {
    com::E_NOTIMPL
}

unsafe extern "system" fn s_begin_write(_this: *mut c_void, _buf: *const u8, _len: u32, _cb: *mut c_void, _state: *mut c_void) -> HRESULT {
    com::E_NOTIMPL
}

unsafe extern "system" fn s_end_write(_this: *mut c_void, _result: *mut c_void, _written: *mut u32) -> HRESULT {
    com::E_NOTIMPL
}

unsafe extern "system" fn s_seek(this: *mut c_void, origin: i32, offset: i64, _flags: u32, out: *mut u64) -> HRESULT {
    // SAFETY: objeto vivo.
    let o = unsafe { obj(this) };
    let mut pos = lock(&o.shared.pos);
    let base: i128 = if origin == 0 { 0 } else { i128::from(*pos) };
    let target = base + i128::from(offset);
    let Ok(target) = u64::try_from(target) else { return com::E_INVALIDARG };
    if target != *pos && !o.shared.source.seekable() {
        return com::E_NOTIMPL;
    }
    *pos = target;
    if !out.is_null() {
        // SAFETY: puntero de salida no nulo.
        unsafe { *out = target };
    }
    com::S_OK
}

unsafe extern "system" fn s_flush(_this: *mut c_void) -> HRESULT {
    com::S_OK
}

unsafe extern "system" fn s_close(this: *mut c_void) -> HRESULT {
    // SAFETY: objeto vivo.
    lock(&unsafe { obj(this) }.jobs).take();
    com::S_OK
}

/// Avisa a Media Foundation de que termino una lectura asincrona.
fn complete(shared: &Shared, job: &ReadJob, hr: HRESULT, n: u32) {
    let Ok(api) = com::mf_startup() else { return };
    let mut result = std::ptr::null_mut();
    let state = job.state.as_ref().map_or(std::ptr::null_mut(), ComPtr::as_ptr);
    // SAFETY: interfaces validas; `result` recibe una referencia propia.
    let created = unsafe {
        let h = (api.MFCreateAsyncResult)(std::ptr::null_mut(), job.callback.as_ptr(), state, &mut result);
        ComPtr::from_out(h, result)
    };
    let Ok(result) = created else { return };
    lock(&shared.results).insert(result.as_ptr() as usize, (hr, n));
    // SAFETY: SetStatus es la posicion 5 de IMFAsyncResult; MFInvokeCallback encola el aviso.
    unsafe {
        com_call!(result.as_ptr(), 5, fn(HRESULT) -> HRESULT, hr);
        if (api.MFInvokeCallback)(result.as_ptr()) < 0 {
            lock(&shared.results).remove(&(result.as_ptr() as usize));
        }
    }
}

fn reader_thread(shared: Arc<Shared>, rx: mpsc::Receiver<ReadJob>) {
    while let Ok(job) = rx.recv() {
        // SAFETY: memoria del llamante de BeginRead, valida hasta su callback (ver ReadJob).
        let slice = unsafe { std::slice::from_raw_parts_mut(job.buf, job.len as usize) };
        let (hr, n) = shared.read(slice);
        shared.queued.fetch_sub(1, Ordering::AcqRel);
        complete(&shared, &job, hr, n);
    }
}

/// Crea el flujo de bytes COM sobre `source`.
pub(crate) fn byte_stream(source: Arc<dyn ByteSource>) -> io::Result<ComPtr> {
    com::mf_startup()?;
    let shared = Arc::new(Shared { source, pos: Mutex::new(0), results: Mutex::new(HashMap::new()), queued: AtomicU32::new(0) });
    let (tx, rx) = mpsc::channel();
    let s2 = shared.clone();
    std::thread::Builder::new().name("rsm-medios-lectura".into()).stack_size(256 << 10).spawn(move || reader_thread(s2, rx))?;
    let obj = Box::new(StreamObj { vtbl: &STREAM_VTBL, refs: AtomicU32::new(1), shared, jobs: Mutex::new(Some(tx)) });
    // SAFETY: el objeto tiene el diseno de una interfaz COM (tabla virtual primero) y una
    // referencia, que pasa al ComPtr; se libera en `s_release`.
    Ok(unsafe { ComPtr::from_raw(Box::into_raw(obj).cast()) }.expect("no nulo"))
}

// ---------------------------------------------------------------------------------------
// IMFAsyncCallback que guarda el resultado y despierta a quien espera
// ---------------------------------------------------------------------------------------

type Slot = Arc<(Mutex<Option<ComPtr>>, Condvar)>;

#[repr(C)]
struct CallbackVtbl {
    QueryInterface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    AddRef: unsafe extern "system" fn(*mut c_void) -> u32,
    Release: unsafe extern "system" fn(*mut c_void) -> u32,
    GetParameters: unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32) -> HRESULT,
    Invoke: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
}

#[repr(C)]
struct CallbackObj {
    vtbl: *const CallbackVtbl,
    refs: AtomicU32,
    slot: Slot,
}

static CALLBACK_VTBL: CallbackVtbl = CallbackVtbl { QueryInterface: c_query, AddRef: c_addref, Release: c_release, GetParameters: c_params, Invoke: c_invoke };

unsafe extern "system" fn c_query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() || iid.is_null() {
        return com::E_POINTER;
    }
    // SAFETY: punteros no nulos que el llamante mantiene validos.
    unsafe {
        if *iid == com::IID_IUNKNOWN || *iid == IID_IMFASYNCCALLBACK {
            c_addref(this);
            *out = this;
            com::S_OK
        } else {
            *out = std::ptr::null_mut();
            com::E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn c_addref(this: *mut c_void) -> u32 {
    // SAFETY: objeto vivo.
    unsafe { &*(this as *const CallbackObj) }.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "system" fn c_release(this: *mut c_void) -> u32 {
    // SAFETY: objeto vivo hasta que la cuenta llega a cero.
    let left = unsafe { &*(this as *const CallbackObj) }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        // SAFETY: ultima referencia; el objeto se creo con Box::into_raw.
        drop(unsafe { Box::from_raw(this as *mut CallbackObj) });
    }
    left
}

unsafe extern "system" fn c_params(_this: *mut c_void, _flags: *mut u32, _queue: *mut u32) -> HRESULT {
    com::E_NOTIMPL
}

unsafe extern "system" fn c_invoke(this: *mut c_void, result: *mut c_void) -> HRESULT {
    if result.is_null() {
        return com::E_POINTER;
    }
    // SAFETY: objeto vivo; se toma una referencia propia del resultado.
    unsafe {
        let o = &*(this as *const CallbackObj);
        com_call!(result, 1, fn() -> u32,);
        *lock(&o.slot.0) = ComPtr::from_raw(result);
        o.slot.1.notify_all();
    }
    com::S_OK
}

/// Callback de un solo uso y la espera de su resultado.
pub(crate) struct Waiter {
    pub callback: ComPtr,
    slot: Slot,
}

impl Waiter {
    pub fn new() -> Waiter {
        let slot: Slot = Arc::new((Mutex::new(None), Condvar::new()));
        let obj = Box::new(CallbackObj { vtbl: &CALLBACK_VTBL, refs: AtomicU32::new(1), slot: slot.clone() });
        // SAFETY: diseno de interfaz COM con una referencia que pasa al ComPtr.
        let callback = unsafe { ComPtr::from_raw(Box::into_raw(obj).cast()) }.expect("no nulo");
        Waiter { callback, slot }
    }

    /// Espera el `IMFAsyncResult`. `None` si vence el plazo.
    pub fn wait(&self, timeout: Duration) -> Option<ComPtr> {
        let deadline = Instant::now() + timeout;
        let mut g = lock(&self.slot.0);
        loop {
            if let Some(r) = g.take() {
                return Some(r);
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            g = self.slot.1.wait_timeout(g, left).unwrap_or_else(|p| p.into_inner()).0;
        }
    }
}
