//! Base COM minima para Media Foundation y WASAPI: GUID, punteros contados, llamadas por
//! posicion en la tabla virtual y las bibliotecas del sistema que se cargan bajo demanda.
//!
//! Ninguna de estas bibliotecas importa `user32`: se pueden cargar con win32k desactivado.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use crate::w32::{self, HRESULT, dll_api};
use std::ffi::c_void;
use std::io;
use std::ptr::NonNull;
use std::sync::OnceLock;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub struct GUID {
    pub d1: u32,
    pub d2: u16,
    pub d3: u16,
    pub d4: [u8; 8],
}

pub(crate) const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> GUID {
    GUID { d1, d2, d3, d4 }
}

/// GUID de subtipo derivado de un FOURCC o de una etiqueta de formato de onda.
pub(crate) const fn fourcc(v: u32) -> GUID {
    guid(v, 0, 0x10, [0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71])
}

pub(crate) const GUID_NULL: GUID = guid(0, 0, 0, [0; 8]);
pub(crate) const IID_IUNKNOWN: GUID = guid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
pub(crate) const IID_ICLASSFACTORY: GUID = guid(1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

pub(crate) const S_OK: HRESULT = 0;
pub(crate) const E_NOTIMPL: HRESULT = 0x8000_4001u32 as i32;
pub(crate) const E_NOINTERFACE: HRESULT = 0x8000_4002u32 as i32;
pub(crate) const E_POINTER: HRESULT = 0x8000_4003u32 as i32;
pub(crate) const E_FAIL: HRESULT = 0x8000_4005u32 as i32;
pub(crate) const E_INVALIDARG: HRESULT = 0x8007_0057u32 as i32;
pub(crate) const E_ABORT: HRESULT = 0x8000_4004u32 as i32;

dll_api! { pub(crate) struct Combase from "combase.dll" {
    fn CoInitializeEx(reserved: *mut c_void, flags: u32) -> HRESULT;
    fn CoCreateInstance(clsid: *const GUID, outer: *mut c_void, ctx: u32, iid: *const GUID, out: *mut *mut c_void) -> HRESULT;
}}

dll_api! { pub(crate) struct Mfplat from "mfplat.dll" {
    fn MFStartup(version: u32, flags: u32) -> HRESULT;
    fn MFCreateMediaType(out: *mut *mut c_void) -> HRESULT;
    fn MFCreateSample(out: *mut *mut c_void) -> HRESULT;
    fn MFCreateMemoryBuffer(max: u32, out: *mut *mut c_void) -> HRESULT;
    fn MFCreateAsyncResult(object: *mut c_void, callback: *mut c_void, state: *mut c_void, out: *mut *mut c_void) -> HRESULT;
    fn MFInvokeCallback(result: *mut c_void) -> HRESULT;
}}

dll_api! { pub(crate) struct MfplatDxgi from "mfplat.dll" {
    fn MFCreateDXGIDeviceManager(token: *mut u32, out: *mut *mut c_void) -> HRESULT;
}}

dll_api! { pub(crate) struct Mfreadwrite from "mfreadwrite.dll" {
    fn MFCreateSourceReaderFromMediaSource(source: *mut c_void, attrs: *mut c_void, out: *mut *mut c_void) -> HRESULT;
    fn MFCreateSinkWriterFromURL(url: *const u16, stream: *mut c_void, attrs: *mut c_void, out: *mut *mut c_void) -> HRESULT;
}}

/// Llama al metodo de la posicion `$slot` de la tabla virtual de `$obj`.
macro_rules! com_call {
    ($obj:expr, $slot:expr, fn($($t:ty),*) $(-> $r:ty)?, $($a:expr),* $(,)?) => {{
        let o: *mut ::std::ffi::c_void = $obj;
        // El objeto empieza por el puntero a su tabla de metodos.
        let vt = *(o as *const *const *const ::std::ffi::c_void);
        let f: unsafe extern "system" fn(*mut ::std::ffi::c_void $(, $t)*) $(-> $r)? = ::std::mem::transmute(*vt.add($slot));
        f(o $(, $a)*)
    }};
}
pub(crate) use com_call;

/// Puntero COM con una referencia propia.
pub(crate) struct ComPtr(NonNull<c_void>);

// SAFETY: los objetos de Media Foundation y de WASAPI que se guardan aqui son de hilo libre
// (se crean en el apartamento multihilo) y su contador de referencias es atomico.
unsafe impl Send for ComPtr {}
// SAFETY: igual que arriba; los metodos que se llaman a traves de `&ComPtr` son seguros entre hilos.
unsafe impl Sync for ComPtr {}

impl ComPtr {
    /// Toma posesion de una referencia ya contada.
    ///
    /// # Safety
    /// `p` es nulo o un puntero de interfaz COM valido cuya referencia se cede.
    pub(crate) unsafe fn from_raw(p: *mut c_void) -> Option<ComPtr> {
        NonNull::new(p).map(ComPtr)
    }

    /// Comprueba el HRESULT y toma posesion del puntero de salida.
    ///
    /// # Safety
    /// Igual que [`ComPtr::from_raw`].
    pub(crate) unsafe fn from_out(hr: HRESULT, p: *mut c_void) -> io::Result<ComPtr> {
        hr_check(hr)?;
        // SAFETY: lo garantiza quien llama.
        unsafe { ComPtr::from_raw(p) }.ok_or_else(|| hr_error(E_POINTER))
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub(crate) fn query(&self, iid: &GUID) -> io::Result<ComPtr> {
        let mut out = std::ptr::null_mut();
        // SAFETY: QueryInterface es la posicion 0 de todo objeto COM; `out` recibe una referencia.
        unsafe {
            let hr = com_call!(self.as_ptr(), 0, fn(*const GUID, *mut *mut c_void) -> HRESULT, iid, &mut out);
            ComPtr::from_out(hr, out)
        }
    }
}

impl Clone for ComPtr {
    fn clone(&self) -> ComPtr {
        // SAFETY: AddRef es la posicion 1 de todo objeto COM.
        unsafe { com_call!(self.as_ptr(), 1, fn() -> u32,) };
        ComPtr(self.0)
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        // SAFETY: Release es la posicion 2; se suelta la referencia propia.
        unsafe { com_call!(self.as_ptr(), 2, fn() -> u32,) };
    }
}

pub(crate) fn hr_error(hr: HRESULT) -> io::Error {
    io::Error::from_raw_os_error(hr)
}

pub(crate) fn hr_check(hr: HRESULT) -> io::Result<()> {
    if hr < 0 { Err(hr_error(hr)) } else { Ok(()) }
}

/// HRESULT de un error devuelto por este modulo (0 si no procede de una llamada COM).
pub fn error_code(e: &io::Error) -> u32 {
    e.raw_os_error().map_or(0, |c| c as u32)
}

/// Inicializa COM en el hilo actual (apartamento multihilo). Se puede llamar varias veces.
pub(crate) fn init_thread() -> io::Result<()> {
    thread_local! {
        static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if DONE.with(|d| d.get()) {
        return Ok(());
    }
    let api = Combase::get()?;
    // SAFETY: llamada documentada; COINIT_MULTITHREADED = 0. El hilo conserva COM hasta terminar.
    let hr = unsafe { (api.CoInitializeEx)(std::ptr::null_mut(), 0) };
    // RPC_E_CHANGED_MODE: el hilo ya tenia otro apartamento; sirve igual para objetos de hilo libre.
    if hr < 0 && hr != 0x8001_0106u32 as i32 {
        return Err(hr_error(hr));
    }
    DONE.with(|d| d.set(true));
    Ok(())
}

/// Arranca Media Foundation una vez por proceso (sin sockets). No se apaga: dura lo que el proceso.
pub(crate) fn mf_startup() -> io::Result<&'static Mfplat> {
    static STARTED: OnceLock<Result<(), i32>> = OnceLock::new();
    let api = Mfplat::get()?;
    // En un proceso aislado COM puede no inicializarse (sin acceso al servicio de activacion):
    // no hace falta, porque los objetos se crean directamente desde su DLL.
    let _ = init_thread();
    // SAFETY: MF_VERSION (0x00020070) y MFSTARTUP_LITE (1) son los valores documentados.
    let r = STARTED.get_or_init(|| {
        let hr = unsafe { (api.MFStartup)(0x0002_0070, 1) };
        if hr < 0 { Err(hr) } else { Ok(()) }
    });
    match r {
        Ok(()) => Ok(api),
        Err(hr) => Err(hr_error(*hr)),
    }
}

/// Crea un objeto de una DLL de System32 sin pasar por el registro: `DllGetClassObject` y
/// `IClassFactory::CreateInstance`. Asi funciona en un proceso que no puede leer el registro.
pub(crate) fn create_from_dll(dll: &str, clsid: &GUID, iid: &GUID) -> io::Result<ComPtr> {
    if dll.is_empty() || !dll.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_') {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "nombre de biblioteca invalido"));
    }
    let module = w32::load_system_library(dll)?;
    let entry = w32::proc_address(module, "DllGetClassObject\0")?;
    // SAFETY: firma documentada de DllGetClassObject; la DLL no se descarga nunca.
    let get: unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT = unsafe { std::mem::transmute(entry) };
    let mut out = std::ptr::null_mut();
    // SAFETY: punteros validos durante la llamada; `out` recibe una referencia.
    let factory = unsafe {
        let hr = get(clsid, &IID_ICLASSFACTORY, &mut out);
        ComPtr::from_out(hr, out)?
    };
    let mut obj = std::ptr::null_mut();
    // SAFETY: IClassFactory::CreateInstance es la posicion 3; sin agregacion.
    unsafe {
        let hr = com_call!(factory.as_ptr(), 3, fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT, std::ptr::null_mut(), iid, &mut obj);
        ComPtr::from_out(hr, obj)
    }
}

/// PROPVARIANT reducido a los tipos enteros de 64 bits que se usan aqui.
#[repr(C)]
#[derive(Default)]
pub(crate) struct PROPVARIANT {
    pub vt: u16,
    pub reserved: [u16; 3],
    pub value: u64,
    pub extra: u64,
}

pub(crate) const VT_I8: u16 = 20;
pub(crate) const VT_UI8: u16 = 21;

/// Envoltorio de `IMFAttributes` (y de lo que hereda de ella: tipos de medio y muestras).
pub(crate) struct Attrs<'a>(pub &'a ComPtr);

impl Attrs<'_> {
    pub fn u32(&self, key: &GUID) -> Option<u32> {
        let mut v = 0u32;
        // SAFETY: GetUINT32 es la posicion 7 de IMFAttributes.
        let hr = unsafe { com_call!(self.0.as_ptr(), 7, fn(*const GUID, *mut u32) -> HRESULT, key, &mut v) };
        (hr >= 0).then_some(v)
    }
    pub fn u64(&self, key: &GUID) -> Option<u64> {
        let mut v = 0u64;
        // SAFETY: GetUINT64 es la posicion 8.
        let hr = unsafe { com_call!(self.0.as_ptr(), 8, fn(*const GUID, *mut u64) -> HRESULT, key, &mut v) };
        (hr >= 0).then_some(v)
    }
    /// Par (alto, bajo) de un UINT64 empaquetado (tamano, razon).
    pub fn pair(&self, key: &GUID) -> Option<(u32, u32)> {
        self.u64(key).map(|v| ((v >> 32) as u32, v as u32))
    }
    pub fn guid(&self, key: &GUID) -> Option<GUID> {
        let mut v = GUID_NULL;
        // SAFETY: GetGUID es la posicion 10.
        let hr = unsafe { com_call!(self.0.as_ptr(), 10, fn(*const GUID, *mut GUID) -> HRESULT, key, &mut v) };
        (hr >= 0).then_some(v)
    }
    /// Copia un blob de como mucho `max` bytes.
    pub fn blob(&self, key: &GUID, max: usize) -> Option<Vec<u8>> {
        let mut size = 0u32;
        // SAFETY: GetBlobSize es la posicion 14.
        let hr = unsafe { com_call!(self.0.as_ptr(), 14, fn(*const GUID, *mut u32) -> HRESULT, key, &mut size) };
        if hr < 0 || size as usize > max {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let mut got = 0u32;
        // SAFETY: GetBlob es la posicion 15; `buf` tiene `size` bytes.
        let hr = unsafe { com_call!(self.0.as_ptr(), 15, fn(*const GUID, *mut u8, u32, *mut u32) -> HRESULT, key, buf.as_mut_ptr(), size, &mut got) };
        (hr >= 0).then(|| {
            buf.truncate(got as usize);
            buf
        })
    }
    pub fn set_u32(&self, key: &GUID, v: u32) -> io::Result<()> {
        // SAFETY: SetUINT32 es la posicion 21.
        hr_check(unsafe { com_call!(self.0.as_ptr(), 21, fn(*const GUID, u32) -> HRESULT, key, v) })
    }
    pub fn set_u64(&self, key: &GUID, v: u64) -> io::Result<()> {
        // SAFETY: SetUINT64 es la posicion 22.
        hr_check(unsafe { com_call!(self.0.as_ptr(), 22, fn(*const GUID, u64) -> HRESULT, key, v) })
    }
    pub fn set_pair(&self, key: &GUID, hi: u32, lo: u32) -> io::Result<()> {
        self.set_u64(key, (u64::from(hi) << 32) | u64::from(lo))
    }
    pub fn set_blob(&self, key: &GUID, v: &[u8]) -> io::Result<()> {
        let len = u32::try_from(v.len()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        // SAFETY: SetBlob es la posicion 26 de IMFAttributes; copia `len` bytes de `v`.
        hr_check(unsafe { com_call!(self.0.as_ptr(), 26, fn(*const GUID, *const u8, u32) -> HRESULT, key, v.as_ptr(), len) })
    }
    pub fn set_guid(&self, key: &GUID, v: &GUID) -> io::Result<()> {
        // SAFETY: SetGUID es la posicion 24.
        hr_check(unsafe { com_call!(self.0.as_ptr(), 24, fn(*const GUID, *const GUID) -> HRESULT, key, v) })
    }
}

/// Diagnostico: resultado de cada paso del arranque, para saber cual falla en un proceso aislado.
pub fn startup_steps() -> Vec<(&'static str, String)> {
    let show = |r: io::Result<()>| r.map_or_else(|e| format!("{e}"), |_| "ok".into());
    let mut v = vec![
        ("combase.dll", show(Combase::get().map(|_| ()))),
        ("CoInitializeEx", show(init_thread())),
        ("mfplat.dll", show(Mfplat::get().map(|_| ()))),
        ("mfreadwrite.dll", show(Mfreadwrite::get().map(|_| ()))),
    ];
    if let Ok(api) = Mfplat::get() {
        // SAFETY: mismos valores documentados que en `mf_startup`; solo diagnostico.
        let lite = unsafe { (api.MFStartup)(0x0002_0070, 1) };
        v.push(("MFStartup(LITE)", format!("0x{:08X}", lite as u32)));
    }
    v
}
