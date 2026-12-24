//! Lo comun de las llamadas a WinRT que hacen los dispositivos (ubicacion, mandos, sensores y voz):
//! activar clases, esperar operaciones asincronas y recibir sucesos. Todo corre en hilos propios del
//! apartamento multihilo, nunca en el de la ventana.

use crate::media::com::{ComPtr, E_NOINTERFACE, E_POINTER, GUID, IID_IUNKNOWN, S_OK, com_call, guid, hr_check, hr_error};
use crate::w32::{HRESULT, dll_api};
use std::ffi::c_void;
use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

dll_api! { struct Combase from "combase.dll" {
    fn RoInitialize(kind: u32) -> HRESULT;
    fn RoActivateInstance(class: *mut c_void, out: *mut *mut c_void) -> HRESULT;
    fn RoGetActivationFactory(class: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT;
    fn WindowsCreateString(source: *const u16, length: u32, out: *mut *mut c_void) -> HRESULT;
    fn WindowsDeleteString(string: *mut c_void) -> HRESULT;
}}

/// `RO_INIT_MULTITHREADED`.
const RO_MULTITHREADED: u32 = 1;
/// El hilo ya tenia otro apartamento: vale igual.
const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106_u32 as i32;

const IID_ASYNC_INFO: GUID = guid(0x0000_0036, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
/// Marca de los objetos que se llaman desde cualquier apartamento sin intermediarios.
const IID_AGILE: GUID = guid(0x94ea_2b94, 0xe9cc, 0x49e0, [0xc0, 0xff, 0xee, 0x64, 0xca, 0x8f, 0x5b, 0x90]);

// IAsyncInfo, IAsyncOperation<T> e IReference<T> (`IInspectable` ocupa las seis primeras).
const ASYNC_STATUS: usize = 7;
const ASYNC_ERROR: usize = 8;
const ASYNC_CANCEL: usize = 9;
const ASYNC_RESULTS: usize = 8;
const REFERENCE_VALUE: usize = 6;

// AsyncStatus.
const STARTED: i32 = 0;
const COMPLETED: i32 = 1;

/// Prepara el hilo para WinRT.
pub(crate) fn init_thread() -> io::Result<()> {
    let api = Combase::get()?;
    // SAFETY: llamada sin punteros; el hilo conserva el apartamento hasta que termina.
    let hr = unsafe { (api.RoInitialize)(RO_MULTITHREADED) };
    if hr < 0 && hr != RPC_E_CHANGED_MODE {
        return Err(hr_error(hr));
    }
    Ok(())
}

struct HString(*mut c_void, &'static Combase);

impl HString {
    fn new(s: &str) -> io::Result<HString> {
        let api = Combase::get()?;
        let w: Vec<u16> = s.encode_utf16().collect();
        let len = u32::try_from(w.len()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let mut out = std::ptr::null_mut();
        // SAFETY: `w` tiene `len` unidades; el sistema las copia.
        hr_check(unsafe { (api.WindowsCreateString)(w.as_ptr(), len, &mut out) })?;
        Ok(HString(out, api))
    }
}

impl Drop for HString {
    fn drop(&mut self) {
        // SAFETY: cadena creada por `WindowsCreateString` (o nula, que vale).
        unsafe { (self.1.WindowsDeleteString)(self.0) };
    }
}

/// Un objeto nuevo de la clase `class`.
pub(crate) fn activate(class: &str) -> io::Result<ComPtr> {
    let name = HString::new(class)?;
    let mut out = std::ptr::null_mut();
    // SAFETY: cadena valida; `out` recibe una referencia.
    unsafe {
        let hr = (name.1.RoActivateInstance)(name.0, &mut out);
        ComPtr::from_out(hr, out)
    }
}

/// La fabrica (o las estaticas) de la clase `class`, con la interfaz `iid`.
#[allow(dead_code)]
pub(crate) fn factory(class: &str, iid: &GUID) -> io::Result<ComPtr> {
    let name = HString::new(class)?;
    let mut out = std::ptr::null_mut();
    // SAFETY: cadena e IID validos; `out` recibe una referencia.
    unsafe {
        let hr = (name.1.RoGetActivationFactory)(name.0, iid, &mut out);
        ComPtr::from_out(hr, out)
    }
}

/// El objeto que entrega el metodo `get_*` de la posicion `slot`; `None` si es nulo.
pub(crate) fn object(p: &ComPtr, slot: usize) -> io::Result<Option<ComPtr>> {
    let mut out = std::ptr::null_mut();
    // SAFETY: las posiciones que se pasan son `get_*` de un objeto, que entrega una referencia.
    unsafe {
        hr_check(com_call!(p.as_ptr(), slot, fn(*mut *mut c_void) -> HRESULT, &mut out))?;
        Ok(ComPtr::from_raw(out))
    }
}

pub(crate) fn get_f64(p: &ComPtr, slot: usize) -> io::Result<f64> {
    let mut out = 0_f64;
    // SAFETY: las posiciones que se pasan son `get_*` de un `double`.
    hr_check(unsafe { com_call!(p.as_ptr(), slot, fn(*mut f64) -> HRESULT, &mut out) })?;
    Ok(out)
}

pub(crate) fn get_i64(p: &ComPtr, slot: usize) -> io::Result<i64> {
    let mut out = 0_i64;
    // SAFETY: las posiciones que se pasan son `get_*` de un entero de 64 bits (o `DateTime`).
    hr_check(unsafe { com_call!(p.as_ptr(), slot, fn(*mut i64) -> HRESULT, &mut out) })?;
    Ok(out)
}

/// Un `IReference<double>` opcional: el de la posicion `slot`, si lo hay.
pub(crate) fn optional_f64(p: &ComPtr, slot: usize) -> Option<f64> {
    get_f64(&object(p, slot).ok()??, REFERENCE_VALUE).ok()
}

/// Espera a que acabe la operacion asincrona `op` y devuelve su resultado. `alive` se mira entre
/// esperas: si dice que no, la operacion se cancela.
pub(crate) fn wait(op: &ComPtr, alive: &mut dyn FnMut() -> bool) -> io::Result<ComPtr> {
    let info = op.query(&IID_ASYNC_INFO)?;
    loop {
        let mut status = STARTED;
        // SAFETY: `IAsyncInfo::get_Status` escribe un enumerado.
        hr_check(unsafe { com_call!(info.as_ptr(), ASYNC_STATUS, fn(*mut i32) -> HRESULT, &mut status) })?;
        match status {
            STARTED => {}
            COMPLETED => break,
            _ => {
                let mut code: HRESULT = 0;
                // SAFETY: `IAsyncInfo::get_ErrorCode` escribe un HRESULT.
                hr_check(unsafe { com_call!(info.as_ptr(), ASYNC_ERROR, fn(*mut HRESULT) -> HRESULT, &mut code) })?;
                return Err(hr_error(if code < 0 { code } else { E_POINTER }));
            }
        }
        if !alive() {
            // SAFETY: `IAsyncInfo::Cancel` no tiene argumentos.
            unsafe { com_call!(info.as_ptr(), ASYNC_CANCEL, fn() -> HRESULT,) };
            return Err(io::ErrorKind::Interrupted.into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut out = std::ptr::null_mut();
    // SAFETY: `GetResults` de una operacion completada entrega una referencia.
    unsafe {
        let hr = com_call!(op.as_ptr(), ASYNC_RESULTS, fn(*mut *mut c_void) -> HRESULT, &mut out);
        ComPtr::from_out(hr, out)
    }
}

// ---- sucesos ----

type OnEvent = Box<dyn Fn(*mut c_void) + Send + Sync>;

#[repr(C)]
struct HandlerVtbl {
    query: unsafe extern "system" fn(*mut Handler, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut Handler) -> u32,
    release: unsafe extern "system" fn(*mut Handler) -> u32,
    invoke: unsafe extern "system" fn(*mut Handler, *mut c_void, *mut c_void) -> HRESULT,
}

/// Un `TypedEventHandler` nuestro.
#[repr(C)]
struct Handler {
    vtbl: &'static HandlerVtbl,
    refs: AtomicU32,
    iid: GUID,
    on: OnEvent,
}

static HANDLER_VTBL: HandlerVtbl = HandlerVtbl { query: handler_query, add_ref: handler_add_ref, release: handler_release, invoke: handler_invoke };

unsafe extern "system" fn handler_query(this: *mut Handler, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    // SAFETY: punteros no nulos que COM garantiza validos durante la llamada, y `this` es un
    // `Handler` vivo (quien llama tiene una referencia).
    unsafe {
        if *iid == (*this).iid || *iid == IID_IUNKNOWN || *iid == IID_AGILE {
            handler_add_ref(this);
            *out = this.cast();
            S_OK
        } else {
            *out = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn handler_add_ref(this: *mut Handler) -> u32 {
    // SAFETY: `this` es un `Handler` vivo (quien llama tiene una referencia).
    unsafe { (*this).refs.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe extern "system" fn handler_release(this: *mut Handler) -> u32 {
    // SAFETY: como en `handler_add_ref`.
    let left = unsafe { (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1 };
    if left == 0 {
        // SAFETY: era la ultima referencia de un `Box` convertido con `into_raw`.
        drop(unsafe { Box::from_raw(this) });
    }
    left
}

unsafe extern "system" fn handler_invoke(this: *mut Handler, _sender: *mut c_void, args: *mut c_void) -> HRESULT {
    if !args.is_null() {
        // SAFETY: `this` es el `Handler` registrado, vivo mientras dure la llamada.
        let h = unsafe { &*this };
        // Un panico no puede cruzar la frontera del sistema (en release, aborta).
        (h.on)(args);
    }
    S_OK
}

/// Un suceso registrado: se quita al soltarlo.
pub(crate) struct Event {
    source: ComPtr,
    remove: usize,
    token: i64,
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: `remove` es el `remove_*(EventRegistrationToken)` del `add_*` que dio `token`.
        unsafe { com_call!(self.source.as_ptr(), self.remove, fn(i64) -> HRESULT, self.token) };
    }
}

/// Registra en `source` (con `add` en la posicion `add` y `remove` en la siguiente) un delegado
/// de IID `iid` que llama a `on` con los argumentos del suceso. `on` corre en un hilo del sistema.
pub(crate) fn subscribe(source: &ComPtr, add: usize, iid: GUID, on: impl Fn(*mut c_void) + Send + Sync + 'static) -> io::Result<Event> {
    let handler = Box::into_raw(Box::new(Handler { vtbl: &HANDLER_VTBL, refs: AtomicU32::new(1), iid, on: Box::new(on) }));
    let mut token = 0_i64;
    // SAFETY: `add` es un `add_*(TypedEventHandler*, EventRegistrationToken*)`; el sistema toma su
    // propia referencia.
    let hr = unsafe { com_call!(source.as_ptr(), add, fn(*mut c_void, *mut i64) -> HRESULT, handler.cast(), &mut token) };
    // SAFETY: se suelta la referencia de creacion.
    unsafe { handler_release(handler) };
    hr_check(hr)?;
    Ok(Event { source: source.clone(), remove: add + 1, token })
}

/// Para las pruebas de disposicion: las cabeceras del SDK de Windows.
#[cfg(test)]
pub(crate) mod sdk {
    use crate::media::com::GUID;

    /// `<cabecera>` del SDK de Windows mas nuevo instalado.
    pub(crate) fn header(path: &str) -> Option<String> {
        let kits = std::path::Path::new(&std::env::var_os("ProgramFiles(x86)")?).join("Windows Kits\\10\\Include");
        let newest = std::fs::read_dir(kits).ok()?.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.join(path).is_file()).max()?;
        std::fs::read_to_string(newest.join(path)).ok()
    }

    pub(crate) fn text(g: &GUID) -> String {
        let t = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        format!("{:08x}-{:04x}-{:04x}-{}-{}", g.d1, g.d2, g.d3, t(&g.d4[..2]), t(&g.d4[2..]))
    }

    /// El IID y los metodos, en orden, de la interfaz `name`.
    pub(crate) fn interface(header: &str, name: &str) -> (String, Vec<String>) {
        let mut lines = header.lines().map(str::trim);
        let mut iid = String::new();
        for l in lines.by_ref() {
            if let Some(rest) = l.strip_prefix("MIDL_INTERFACE(\"") {
                iid = rest.split('"').next().unwrap_or("").to_ascii_lowercase();
            } else if l.strip_prefix(name).is_some_and(|r| r.trim_start().starts_with(':')) {
                break;
            }
        }
        let methods = lines
            .take_while(|l| *l != "};")
            .filter(|l| l.starts_with("virtual"))
            .filter_map(|l| Some(l.split("STDMETHODCALLTYPE ").nth(1)?.split('(').next()?.to_string()))
            .collect();
        (iid, methods)
    }

    /// Comprueba el IID y que cada metodo de `slots` esta en su posicion de la tabla virtual
    /// (`base`: donde empiezan los de la interfaz).
    pub(crate) fn check(header: &str, name: &str, iid: Option<&GUID>, base: usize, slots: &[(&str, usize)]) {
        let (found, methods) = interface(header, name);
        assert!(!methods.is_empty(), "{name}");
        if let Some(iid) = iid {
            assert_eq!(found, text(iid), "{name}");
        }
        for &(method, slot) in slots {
            assert_eq!(methods.get(slot - base).map(String::as_str), Some(method), "{name}");
        }
    }
}
