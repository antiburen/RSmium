//! Lista de camaras, microfonos y salidas de audio del equipo, y aviso de que cambio. Solo
//! enumera: no activa ni abre ningun dispositivo (no enciende la camara ni el microfono).
//!
//! Las camaras salen de `MFEnumDeviceSources` sin activar sus fuentes; el audio, de los extremos
//! activos de WASAPI.

use crate::media::com::{self, ComPtr, GUID, PROPVARIANT, com_call, guid, hr_check};
use crate::w32::{HRESULT, dll_api};
use std::ffi::c_void;
use std::io;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// Clase de un dispositivo.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    AudioInput,
    VideoInput,
    AudioOutput,
}

/// Un dispositivo presente.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Device {
    pub kind: Kind,
    /// Identificador del sistema (estable mientras no se reinstale): no sale de este equipo.
    pub id: String,
    pub name: String,
    /// El mismo en los que son de un mismo aparato; vacio si no se sabe.
    pub container: String,
    /// El predeterminado de su clase.
    pub default: bool,
}

/// Dispositivos que se leen de cada clase, como mucho.
const MAX_PER_KIND: u32 = 32;

#[repr(C)]
struct PropertyKey {
    set: GUID,
    id: u32,
}

const CLSID_MMDEVICE_ENUMERATOR: GUID = guid(0xBCDE0395, 0xE52F, 0x467C, [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E]);
const IID_IMMDEVICE_ENUMERATOR: GUID = guid(0xA95664D2, 0x9614, 0x4F35, [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6]);
const PKEY_FRIENDLY_NAME: PropertyKey = PropertyKey { set: guid(0xA45C254E, 0xDF1C, 0x4EFD, [0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0]), id: 14 };
const PKEY_CONTAINER_ID: PropertyKey = PropertyKey { set: guid(0x8C7ED206, 0x3F8A, 0x4827, [0xB3, 0xAB, 0xAE, 0x9E, 0x1F, 0xAE, 0xFC, 0x6C]), id: 2 };
const SOURCE_TYPE: GUID = guid(0xC60AC5FE, 0x252A, 0x478F, [0xA0, 0xEF, 0xBC, 0x8F, 0xA5, 0xF7, 0xCA, 0xD3]);
const SOURCE_TYPE_VIDCAP: GUID = guid(0x8AC3587A, 0x4AE7, 0x42D8, [0x99, 0xE0, 0x0A, 0x60, 0x13, 0xEE, 0xF9, 0x0F]);
const FRIENDLY_NAME: GUID = guid(0x60D0E559, 0x52F8, 0x4FA2, [0xBB, 0xCE, 0xAC, 0xDB, 0x34, 0xA8, 0xEC, 0x01]);
const SYMBOLIC_LINK: GUID = guid(0x58F0AAD8, 0x22BF, 0x4F8A, [0xBB, 0x3D, 0xD2, 0xC4, 0x97, 0x8C, 0x6E, 0x2F]);
/// Interfaces de dispositivo cuyas altas y bajas se avisan.
const KSCATEGORY_AUDIO: GUID = guid(0x6994AD04, 0x93EF, 0x11D0, [0xA3, 0xCC, 0x00, 0xA0, 0xC9, 0x22, 0x31, 0x96]);
const KSCATEGORY_VIDEO_CAMERA: GUID = guid(0xE5323777, 0xF976, 0x4F5B, [0x9B, 0x55, 0xB9, 0x46, 0x99, 0xC4, 0x6E, 0x44]);

const CLSCTX_ALL: u32 = 23;
const VT_LPWSTR: u16 = 31;
const VT_CLSID: u16 = 72;

dll_api! { struct Tasks from "combase.dll" {
    fn CoTaskMemFree(p: *mut c_void);
}}

dll_api! { struct Attributes from "mfplat.dll" {
    fn MFCreateAttributes(out: *mut *mut c_void, size: u32) -> HRESULT;
}}

dll_api! { struct Sources from "mf.dll" {
    fn MFEnumDeviceSources(attributes: *mut c_void, out: *mut *mut *mut c_void, count: *mut u32) -> HRESULT;
}}

/// Los dispositivos presentes. Los de una clase que no se pueda leer faltan.
pub fn enumerate() -> io::Result<Vec<Device>> {
    com::init_thread()?;
    let mut out = Vec::new();
    audio(Kind::AudioInput, &mut out)?;
    if let Err(e) = cameras(&mut out) {
        // Sin Media Foundation (ediciones N) no hay camaras, pero si audio.
        if out.is_empty() {
            return Err(e);
        }
    }
    audio(Kind::AudioOutput, &mut out)?;
    Ok(out)
}

/// Copia una cadena UTF-16 reservada por COM y la libera.
///
/// # Safety
/// `p` es nulo o una cadena terminada en cero reservada con `CoTaskMemAlloc`, que se cede.
unsafe fn take_string(p: *mut u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0;
    // SAFETY: la cadena termina en cero (lo garantiza quien llama); se para ahi o en el tope.
    while len < 4096 && unsafe { *p.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: los `len` elementos anteriores estan dentro de la cadena.
    let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, len) });
    if let Ok(api) = Tasks::get() {
        // SAFETY: se cede la reserva.
        unsafe { (api.CoTaskMemFree)(p.cast()) };
    }
    s
}

/// Una propiedad de texto o GUID de un almacen de propiedades.
fn property(store: &ComPtr, key: &PropertyKey) -> String {
    let mut v = PROPVARIANT::default();
    // SAFETY: IPropertyStore::GetValue es la posicion 5; `v` recibe un PROPVARIANT que se libera abajo.
    let hr = unsafe { com_call!(store.as_ptr(), 5, fn(*const PropertyKey, *mut PROPVARIANT) -> HRESULT, key, &mut v) };
    if hr < 0 {
        return String::new();
    }
    let p = v.value as usize as *mut c_void;
    match v.vt {
        // SAFETY: con VT_LPWSTR el valor es una cadena de COM, que pasa a ser nuestra.
        VT_LPWSTR => unsafe { take_string(p.cast()) },
        VT_CLSID if !p.is_null() => {
            // SAFETY: con VT_CLSID el valor apunta a un GUID reservado por COM.
            let g = unsafe { *(p as *const GUID) };
            if let Ok(api) = Tasks::get() {
                // SAFETY: se libera la reserva del PROPVARIANT.
                unsafe { (api.CoTaskMemFree)(p) };
            }
            format!("{:08x}{:04x}{:04x}{:016x}", g.d1, g.d2, g.d3, u64::from_be_bytes(g.d4))
        }
        _ => String::new(),
    }
}

/// El identificador de un `IMMDevice`.
fn endpoint_id(device: &ComPtr) -> String {
    let mut p = std::ptr::null_mut();
    // SAFETY: IMMDevice::GetId es la posicion 5; `p` recibe una cadena de COM.
    let hr = unsafe { com_call!(device.as_ptr(), 5, fn(*mut *mut u16) -> HRESULT, &mut p) };
    // SAFETY: si va bien, `p` es una cadena de COM que pasa a ser nuestra.
    if hr < 0 { String::new() } else { unsafe { take_string(p) } }
}

fn audio(kind: Kind, out: &mut Vec<Device>) -> io::Result<()> {
    let flow = i32::from(kind == Kind::AudioInput);
    let api = com::Combase::get()?;
    let mut p = std::ptr::null_mut();
    // SAFETY: creacion documentada del enumerador; `p` recibe una referencia.
    let enumerator = unsafe {
        let hr = (api.CoCreateInstance)(&CLSID_MMDEVICE_ENUMERATOR, std::ptr::null_mut(), CLSCTX_ALL, &IID_IMMDEVICE_ENUMERATOR, &mut p);
        ComPtr::from_out(hr, p)?
    };
    let mut d = std::ptr::null_mut();
    // SAFETY: GetDefaultAudioEndpoint es la posicion 4 (eConsole = 0).
    let hr = unsafe { com_call!(enumerator.as_ptr(), 4, fn(i32, i32, *mut *mut c_void) -> HRESULT, flow, 0, &mut d) };
    // SAFETY: si va bien, `d` trae una referencia. Sin ninguno de su clase, falla.
    let default = unsafe { ComPtr::from_out(hr, d) }.map(|d| endpoint_id(&d)).unwrap_or_default();
    let mut c = std::ptr::null_mut();
    // SAFETY: EnumAudioEndpoints es la posicion 3; DEVICE_STATE_ACTIVE = 1.
    let list = unsafe {
        let hr = com_call!(enumerator.as_ptr(), 3, fn(i32, u32, *mut *mut c_void) -> HRESULT, flow, 1, &mut c);
        ComPtr::from_out(hr, c)?
    };
    let mut count = 0u32;
    // SAFETY: IMMDeviceCollection::GetCount es la posicion 3.
    hr_check(unsafe { com_call!(list.as_ptr(), 3, fn(*mut u32) -> HRESULT, &mut count) })?;
    for i in 0..count.min(MAX_PER_KIND) {
        let mut d = std::ptr::null_mut();
        // SAFETY: IMMDeviceCollection::Item es la posicion 4; `i` esta en rango.
        let hr = unsafe { com_call!(list.as_ptr(), 4, fn(u32, *mut *mut c_void) -> HRESULT, i, &mut d) };
        // SAFETY: si va bien, `d` trae una referencia.
        let Ok(device) = (unsafe { ComPtr::from_out(hr, d) }) else { continue };
        let id = endpoint_id(&device);
        let mut s = std::ptr::null_mut();
        // SAFETY: IMMDevice::OpenPropertyStore es la posicion 4; STGM_READ = 0.
        let hr = unsafe { com_call!(device.as_ptr(), 4, fn(u32, *mut *mut c_void) -> HRESULT, 0, &mut s) };
        // SAFETY: si va bien, `s` trae una referencia.
        let Ok(store) = (unsafe { ComPtr::from_out(hr, s) }) else { continue };
        if !id.is_empty() {
            let default = id == default;
            out.push(Device { kind, name: property(&store, &PKEY_FRIENDLY_NAME), container: property(&store, &PKEY_CONTAINER_ID), id, default });
        }
    }
    Ok(())
}

/// Un texto de un `IMFActivate` (que es un `IMFAttributes`).
fn attribute(source: &ComPtr, key: &GUID) -> String {
    let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
    // SAFETY: IMFAttributes::GetAllocatedString es la posicion 13.
    let hr = unsafe { com_call!(source.as_ptr(), 13, fn(*const GUID, *mut *mut u16, *mut u32) -> HRESULT, key, &mut p, &mut len) };
    // SAFETY: si va bien, `p` es una cadena de COM que pasa a ser nuestra.
    if hr < 0 { String::new() } else { unsafe { take_string(p) } }
}

fn cameras(out: &mut Vec<Device>) -> io::Result<()> {
    com::mf_startup()?;
    let mut a = std::ptr::null_mut();
    let api = Attributes::get()?;
    // SAFETY: MFCreateAttributes entrega una referencia en `a`.
    let filter = unsafe {
        let hr = (api.MFCreateAttributes)(&mut a, 1);
        ComPtr::from_out(hr, a)?
    };
    com::Attrs(&filter).set_guid(&SOURCE_TYPE, &SOURCE_TYPE_VIDCAP)?;
    let (mut list, mut count) = (std::ptr::null_mut(), 0u32);
    let api = Sources::get()?;
    // SAFETY: `list` recibe una matriz de `count` interfaces reservada por COM.
    hr_check(unsafe { (api.MFEnumDeviceSources)(filter.as_ptr(), &mut list, &mut count) })?;
    if list.is_null() {
        return Ok(());
    }
    let mut first = true;
    for i in 0..count as usize {
        // SAFETY: la matriz tiene `count` elementos, cada uno con una referencia que pasa a ser
        // nuestra (y se suelta aqui, tambien las que pasan del tope).
        let Some(source) = (unsafe { ComPtr::from_raw(*list.add(i)) }) else { continue };
        let id = attribute(&source, &SYMBOLIC_LINK);
        if !id.is_empty() && i < MAX_PER_KIND as usize {
            out.push(Device { kind: Kind::VideoInput, name: attribute(&source, &FRIENDLY_NAME), container: String::new(), id, default: first });
            first = false;
        }
    }
    // SAFETY: la matriz es de COM y ya no se usa.
    unsafe { (Tasks::get()?.CoTaskMemFree)(list.cast()) };
    Ok(())
}

// ------------------------------------------------------------------------------------------
// Cambios
// ------------------------------------------------------------------------------------------

/// `CM_NOTIFY_FILTER` para una clase de interfaz (`CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE` = 0).
#[repr(C)]
struct NotifyFilter {
    size: u32,
    flags: u32,
    kind: u32,
    reserved: u32,
    /// La union (la mayor de sus formas son 200 caracteres); aqui, el GUID de la clase.
    class: GUID,
    rest: [u64; 48],
}

type Callback = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *const c_void, u32) -> u32;

dll_api! { struct Cfgmgr from "cfgmgr32.dll" {
    fn CM_Register_Notification(filter: *const NotifyFilter, context: *mut c_void, callback: Callback, out: *mut *mut c_void) -> u32;
}}

static CHANGES: AtomicU64 = AtomicU64::new(0);

/// Llega en un hilo del sistema con cada alta o baja: solo cuenta.
unsafe extern "system" fn changed(_: *mut c_void, _: *mut c_void, _: u32, _: *const c_void, _: u32) -> u32 {
    CHANGES.fetch_add(1, Ordering::Release);
    0
}

/// Cuantas veces se ha dado de alta o de baja un dispositivo desde la primera llamada. Cambiar el
/// predeterminado sin tocar aparatos no cuenta.
pub fn changes() -> u64 {
    static WATCH: OnceLock<()> = OnceLock::new();
    WATCH.get_or_init(|| {
        let Ok(api) = Cfgmgr::get() else { return };
        for class in [KSCATEGORY_AUDIO, KSCATEGORY_VIDEO_CAMERA] {
            let filter = NotifyFilter { size: size_of::<NotifyFilter>() as u32, flags: 0, kind: 0, reserved: 0, class, rest: [0; 48] };
            let mut handle = std::ptr::null_mut();
            // SAFETY: el filtro es valido durante la llamada y se copia; la funcion de aviso no usa
            // contexto y vive lo que el proceso. El registro no se deshace.
            unsafe { (api.CM_Register_Notification)(&filter, std::ptr::null_mut(), changed, &mut handle) };
        }
    });
    CHANGES.load(Ordering::Acquire)
}

const _: () = assert!(size_of::<NotifyFilter>() == 416);
