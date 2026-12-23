//! El panel multimedia de Windows (`SystemMediaTransportControls`): lo que suena, con sus
//! botones, en los controles de volumen, la pantalla de bloqueo y las teclas multimedia.
//!
//! Es WinRT sobre COM: se pide la fabrica de la clase, los controles de la ventana por
//! `ISystemMediaTransportControlsInterop` y se atienden `ButtonPressed` y
//! `PlaybackPositionChangeRequested` con un delegado propio. Este llega en un hilo del sistema:
//! solo publica un mensaje a la ventana, y ella lo guarda y despierta el bucle.

use super::{Event, WinState, Window};
use crate::media::com::{ComPtr, E_NOINTERFACE, E_POINTER, GUID, IID_IUNKNOWN, S_OK, com_call, guid, hr_check};
use crate::w32::gui::User32;
use crate::w32::{HRESULT, HWND, dll_api};
use std::cell::RefCell;
use std::ffi::c_void;
use std::io;
use std::sync::atomic::{AtomicU32, Ordering};

/// Un boton del panel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PanelButton {
    Play,
    Pause,
    Stop,
    Next,
    Previous,
    /// Saltar a esos milisegundos.
    SeekTo(u64),
}

/// Lo que ensena el panel.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct PanelState {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    /// Se ofrecen «siguiente», «anterior» y saltar.
    pub next: bool,
    pub previous: bool,
    pub seek: bool,
    /// Cero, sin duracion conocida.
    pub duration_ms: u64,
    pub position_ms: u64,
    pub rate_milli: u32,
}

/// Mensaje de ventana: `wp`, el boton; `lp`, la posicion pedida en milisegundos.
pub(super) const WM_APP_MEDIA: u32 = 0x8000 + 2;

/// Botones que esperan a que la aplicacion los recoja, como mucho.
const MAX_QUEUED: usize = 32;

/// Codigo de «saltar» en el mensaje (los demas son `SystemMediaTransportControlsButton`).
const SEEK: i32 = 100;

fn button(code: i32, ms: u64) -> Option<PanelButton> {
    match code {
        0 => Some(PanelButton::Play),
        1 => Some(PanelButton::Pause),
        2 => Some(PanelButton::Stop),
        6 => Some(PanelButton::Next),
        7 => Some(PanelButton::Previous),
        SEEK => Some(PanelButton::SeekTo(ms)),
        _ => None,
    }
}

dll_api! { struct Winrt from "combase.dll" {
    fn RoInitialize(kind: u32) -> HRESULT;
    fn RoGetActivationFactory(class: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT;
    fn RoActivateInstance(class: *mut c_void, out: *mut *mut c_void) -> HRESULT;
    fn WindowsCreateString(source: *const u16, length: u32, out: *mut *mut c_void) -> HRESULT;
    fn WindowsDeleteString(string: *mut c_void) -> HRESULT;
}}

const CONTROLS_CLASS: &str = "Windows.Media.SystemMediaTransportControls";
const TIMELINE_CLASS: &str = "Windows.Media.SystemMediaTransportControlsTimelineProperties";

const IID_INTEROP: GUID = guid(0xddb0472d, 0xc911, 0x4a1f, [0x86, 0xd9, 0xdc, 0x3d, 0x71, 0xa9, 0x5f, 0x5a]);
const IID_CONTROLS: GUID = guid(0x99fa3ff4, 0x1742, 0x42a6, [0x90, 0x2e, 0x08, 0x7d, 0x41, 0xf9, 0x65, 0xec]);
const IID_CONTROLS2: GUID = guid(0xea98d2f6, 0x7f3c, 0x4af2, [0xa5, 0x86, 0x72, 0x88, 0x98, 0x08, 0xef, 0xb1]);
const IID_MUSIC2: GUID = guid(0x00368462, 0x97d3, 0x44b9, [0xb0, 0x0f, 0x00, 0x8a, 0xfc, 0xef, 0xaf, 0x18]);
const IID_TIMELINE: GUID = guid(0x5125316a, 0xc3a2, 0x475b, [0x85, 0x07, 0x93, 0x53, 0x4d, 0xc8, 0x8f, 0x15]);
/// `TypedEventHandler<SystemMediaTransportControls, ButtonPressedEventArgs>`.
const IID_ON_BUTTON: GUID = guid(0x0557e996, 0x7b23, 0x5bae, [0xaa, 0x81, 0xea, 0x0d, 0x67, 0x11, 0x43, 0xa4]);
/// `TypedEventHandler<SystemMediaTransportControls, PlaybackPositionChangeRequestedEventArgs>`.
const IID_ON_SEEK: GUID = guid(0x44e34f15, 0xbdc0, 0x50a7, [0xac, 0xe4, 0x39, 0xe9, 0x1f, 0xb7, 0x53, 0xf1]);
/// Marca de los objetos que se llaman desde cualquier apartamento sin intermediarios.
const IID_AGILE: GUID = guid(0x94ea2b94, 0xe9cc, 0x49e0, [0xc0, 0xff, 0xee, 0x64, 0xca, 0x8f, 0x5b, 0x90]);

/// Posiciones en las tablas virtuales (`IInspectable` ocupa las seis primeras). La prueba
/// `the_layout_matches_the_sdk` las contrasta con las cabeceras.
mod slot {
    // ISystemMediaTransportControlsInterop
    pub const GET_FOR_WINDOW: usize = 6;
    // ISystemMediaTransportControls
    pub const PUT_STATUS: usize = 7;
    pub const GET_UPDATER: usize = 8;
    pub const PUT_ENABLED: usize = 11;
    pub const PUT_PLAY: usize = 13;
    pub const PUT_STOP: usize = 15;
    pub const PUT_PAUSE: usize = 17;
    pub const PUT_PREVIOUS: usize = 25;
    pub const PUT_NEXT: usize = 27;
    pub const ADD_BUTTON: usize = 32;
    pub const REMOVE_BUTTON: usize = 33;
    // ISystemMediaTransportControls2
    pub const PUT_RATE: usize = 11;
    pub const UPDATE_TIMELINE: usize = 12;
    pub const ADD_SEEK: usize = 13;
    pub const REMOVE_SEEK: usize = 14;
    // ISystemMediaTransportControlsDisplayUpdater
    pub const PUT_TYPE: usize = 7;
    pub const GET_MUSIC: usize = 12;
    pub const CLEAR_ALL: usize = 16;
    pub const UPDATE: usize = 17;
    // IMusicDisplayProperties e IMusicDisplayProperties2
    pub const PUT_TITLE: usize = 7;
    pub const PUT_ARTIST: usize = 11;
    pub const PUT_ALBUM: usize = 7;
    // ISystemMediaTransportControlsTimelineProperties
    pub const PUT_START: usize = 7;
    pub const PUT_END: usize = 9;
    pub const PUT_MIN_SEEK: usize = 11;
    pub const PUT_MAX_SEEK: usize = 13;
    pub const PUT_POSITION: usize = 15;
    // ...ButtonPressedEventArgs y PlaybackPositionChangeRequestedEventArgs
    pub const GET_BUTTON: usize = 6;
    pub const GET_REQUESTED: usize = 6;
}

/// `RO_INIT_SINGLETHREADED`: el hilo de la ventana es de apartamento unico (los dialogos lo
/// necesitan asi).
const RO_SINGLETHREADED: u32 = 0;
/// El hilo ya tenia otro apartamento: vale igual.
const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106_u32 as i32;

// MediaPlaybackStatus y MediaPlaybackType.
const STATUS_CLOSED: i32 = 0;
const STATUS_PLAYING: i32 = 3;
const STATUS_PAUSED: i32 = 4;
const TYPE_MUSIC: i32 = 1;

/// Unidades de `TimeSpan` (100 ns) por milisegundo.
const TICKS_PER_MS: i64 = 10_000;

// ---- el delegado de los dos sucesos ----

#[repr(C)]
struct HandlerVtbl {
    query: unsafe extern "system" fn(*mut Handler, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut Handler) -> u32,
    release: unsafe extern "system" fn(*mut Handler) -> u32,
    invoke: unsafe extern "system" fn(*mut Handler, *mut c_void, *mut c_void) -> HRESULT,
}

#[repr(C)]
struct Handler {
    vtbl: &'static HandlerVtbl,
    refs: AtomicU32,
    /// El IID de su `TypedEventHandler` y si es el de saltar.
    iid: &'static GUID,
    seek: bool,
    hwnd: usize,
    user32: &'static User32,
}

static HANDLER_VTBL: HandlerVtbl = HandlerVtbl { query: handler_query, add_ref: handler_add_ref, release: handler_release, invoke: handler_invoke };

unsafe extern "system" fn handler_query(this: *mut Handler, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    // SAFETY: punteros no nulos que COM garantiza validos durante la llamada, y `this` es un
    // `Handler` vivo (quien llama tiene una referencia).
    unsafe {
        if *iid == *(*this).iid || *iid == IID_IUNKNOWN || *iid == IID_AGILE {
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
    if args.is_null() {
        return S_OK;
    }
    // SAFETY: `this` es el `Handler` registrado, vivo mientras dure la llamada.
    let h = unsafe { &*this };
    let (code, ms) = if h.seek {
        let mut ticks = 0_i64;
        // SAFETY: `args` es un IPlaybackPositionChangeRequestedEventArgs; la posicion es
        // get_RequestedPlaybackPosition, un TimeSpan.
        if unsafe { com_call!(args, slot::GET_REQUESTED, fn(*mut i64) -> HRESULT, &mut ticks) } < 0 {
            return S_OK;
        }
        (SEEK, ticks.max(0) / TICKS_PER_MS)
    } else {
        let mut code = -1_i32;
        // SAFETY: `args` es un ...ButtonPressedEventArgs; la posicion es get_Button.
        if unsafe { com_call!(args, slot::GET_BUTTON, fn(*mut i32) -> HRESULT, &mut code) } < 0 || button(code, 0).is_none() {
            return S_OK;
        }
        (code, 0)
    };
    // SAFETY: PostMessageW es seguro entre hilos; si la ventana ya no existe falla sin efecto.
    unsafe { (h.user32.PostMessageW)(h.hwnd as HWND, WM_APP_MEDIA, code as usize, ms as isize) };
    S_OK
}

// ---- cadenas y objetos de WinRT ----

struct HString(*mut c_void, &'static Winrt);

impl HString {
    fn new(api: &'static Winrt, s: &str) -> io::Result<HString> {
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

/// La fabrica de la clase de los controles, para pedirlos de una ventana.
fn factory(api: &'static Winrt) -> io::Result<ComPtr> {
    // SAFETY: llamada sin punteros.
    let hr = unsafe { (api.RoInitialize)(RO_SINGLETHREADED) };
    if hr < 0 && hr != RPC_E_CHANGED_MODE {
        hr_check(hr)?;
    }
    let class = HString::new(api, CONTROLS_CLASS)?;
    let mut out = std::ptr::null_mut();
    // SAFETY: cadena e IID validos; `out` recibe una referencia.
    unsafe {
        let hr = (api.RoGetActivationFactory)(class.0, &IID_INTEROP, &mut out);
        ComPtr::from_out(hr, out)
    }
}

/// Las propiedades de la barra de tiempo, con la duracion y la posicion en milisegundos.
fn timeline(api: &'static Winrt, duration_ms: u64, position_ms: u64) -> io::Result<ComPtr> {
    let class = HString::new(api, TIMELINE_CLASS)?;
    let mut out = std::ptr::null_mut();
    // SAFETY: cadena valida; `out` recibe una referencia.
    let object = unsafe {
        let hr = (api.RoActivateInstance)(class.0, &mut out);
        ComPtr::from_out(hr, out)?
    };
    let t = object.query(&IID_TIMELINE)?;
    let ticks = |ms: u64| i64::try_from(ms).unwrap_or(i64::MAX).saturating_mul(TICKS_PER_MS);
    let (end, at) = (ticks(duration_ms), ticks(position_ms.min(duration_ms)));
    for (slot, v) in [(slot::PUT_START, 0), (slot::PUT_END, end), (slot::PUT_MIN_SEEK, 0), (slot::PUT_MAX_SEEK, end), (slot::PUT_POSITION, at)] {
        // SAFETY: las posiciones son `put_*(TimeSpan)`, un entero de 64 bits por valor.
        hr_check(unsafe { com_call!(t.as_ptr(), slot, fn(i64) -> HRESULT, v) })?;
    }
    Ok(t)
}

fn put_bool(p: &ComPtr, slot: usize, v: bool) -> io::Result<()> {
    // SAFETY: las posiciones que se pasan son `put_*(boolean)`.
    hr_check(unsafe { com_call!(p.as_ptr(), slot, fn(u8) -> HRESULT, u8::from(v)) })
}

fn put_i32(p: &ComPtr, slot: usize, v: i32) -> io::Result<()> {
    // SAFETY: las posiciones que se pasan son `put_*` de un enumerado.
    hr_check(unsafe { com_call!(p.as_ptr(), slot, fn(i32) -> HRESULT, v) })
}

fn put_string(api: &'static Winrt, p: &ComPtr, slot: usize, v: &str) -> io::Result<()> {
    let s = HString::new(api, v)?;
    // SAFETY: las posiciones que se pasan son `put_*(HSTRING)`; el sistema copia la cadena.
    hr_check(unsafe { com_call!(p.as_ptr(), slot, fn(*mut c_void) -> HRESULT, s.0) })
}

fn object(p: &ComPtr, slot: usize) -> io::Result<ComPtr> {
    let mut out = std::ptr::null_mut();
    // SAFETY: las posiciones que se pasan son `get_*` de un objeto, que entrega una referencia.
    unsafe {
        let hr = com_call!(p.as_ptr(), slot, fn(*mut *mut c_void) -> HRESULT, &mut out);
        ComPtr::from_out(hr, out)
    }
}

fn call(p: &ComPtr, slot: usize) -> io::Result<()> {
    // SAFETY: las posiciones que se pasan son metodos sin argumentos (`ClearAll`, `Update`).
    hr_check(unsafe { com_call!(p.as_ptr(), slot, fn() -> HRESULT,) })
}

/// Registra un delegado en `add` y devuelve su ficha.
fn register(to: &ComPtr, add: usize, iid: &'static GUID, seek: bool, hwnd: HWND) -> io::Result<i64> {
    let handler = Handler { vtbl: &HANDLER_VTBL, refs: AtomicU32::new(1), iid, seek, hwnd: hwnd as usize, user32: User32::get()? };
    let handler = Box::into_raw(Box::new(handler));
    let mut token = 0_i64;
    // SAFETY: `add` es un `add_*(TypedEventHandler*, EventRegistrationToken*)`; el sistema toma su
    // propia referencia.
    let hr = unsafe { com_call!(to.as_ptr(), add, fn(*mut c_void, *mut i64) -> HRESULT, handler.cast(), &mut token) };
    // SAFETY: se suelta la referencia de creacion.
    unsafe { handler_release(handler) };
    hr_check(hr)?;
    Ok(token)
}

/// Los controles de una ventana. Se quitan al soltarlos.
struct Controls {
    api: &'static Winrt,
    controls: ComPtr,
    second: ComPtr,
    /// Lo que devolvieron `add_ButtonPressed` y `add_PlaybackPositionChangeRequested`.
    on_button: i64,
    on_seek: i64,
}

impl Controls {
    fn new(hwnd: HWND) -> io::Result<Controls> {
        let api = Winrt::get()?;
        let factory = factory(api)?;
        let mut out = std::ptr::null_mut();
        // SAFETY: GetForWindow(HWND, REFIID, void**) de la fabrica; la ventana es nuestra.
        let controls = unsafe {
            let hr = com_call!(factory.as_ptr(), slot::GET_FOR_WINDOW, fn(HWND, *const GUID, *mut *mut c_void) -> HRESULT, hwnd, &IID_CONTROLS, &mut out);
            ComPtr::from_out(hr, out)?
        };
        put_bool(&controls, slot::PUT_ENABLED, false)?;
        let second = controls.query(&IID_CONTROLS2)?;
        let on_button = register(&controls, slot::ADD_BUTTON, &IID_ON_BUTTON, false, hwnd)?;
        let on_seek = register(&second, slot::ADD_SEEK, &IID_ON_SEEK, true, hwnd)?;
        Ok(Controls { api, controls, second, on_button, on_seek })
    }

    fn show(&self, s: &PanelState) -> io::Result<()> {
        let c = &self.controls;
        let buttons = [
            (slot::PUT_ENABLED, true),
            (slot::PUT_PLAY, true),
            (slot::PUT_STOP, true),
            (slot::PUT_PAUSE, true),
            (slot::PUT_PREVIOUS, s.previous),
            (slot::PUT_NEXT, s.next),
        ];
        for (slot, v) in buttons {
            put_bool(c, slot, v)?;
        }
        let updater = object(c, slot::GET_UPDATER)?;
        call(&updater, slot::CLEAR_ALL)?;
        put_i32(&updater, slot::PUT_TYPE, TYPE_MUSIC)?;
        let music = object(&updater, slot::GET_MUSIC)?;
        put_string(self.api, &music, slot::PUT_TITLE, &s.title)?;
        put_string(self.api, &music, slot::PUT_ARTIST, &s.artist)?;
        put_string(self.api, &music.query(&IID_MUSIC2)?, slot::PUT_ALBUM, &s.album)?;
        call(&updater, slot::UPDATE)?;
        // Sin poder saltar, ni duracion: barra vacia.
        let duration = if s.seek { s.duration_ms } else { 0 };
        let t = timeline(self.api, duration, s.position_ms)?;
        // SAFETY: UpdateTimelineProperties(SystemMediaTransportControlsTimelineProperties*).
        hr_check(unsafe { com_call!(self.second.as_ptr(), slot::UPDATE_TIMELINE, fn(*mut c_void) -> HRESULT, t.as_ptr()) })?;
        if s.rate_milli > 0 {
            let rate = f64::from(s.rate_milli) / 1000.0;
            // SAFETY: put_PlaybackRate(double).
            hr_check(unsafe { com_call!(self.second.as_ptr(), slot::PUT_RATE, fn(f64) -> HRESULT, rate) })?;
        }
        put_i32(c, slot::PUT_STATUS, if s.playing { STATUS_PLAYING } else { STATUS_PAUSED })
    }

    /// Quita lo que hubiera.
    fn clear(&self) -> io::Result<()> {
        let updater = object(&self.controls, slot::GET_UPDATER)?;
        call(&updater, slot::CLEAR_ALL)?;
        call(&updater, slot::UPDATE)?;
        put_i32(&self.controls, slot::PUT_STATUS, STATUS_CLOSED)?;
        put_bool(&self.controls, slot::PUT_ENABLED, false)
    }
}

impl Drop for Controls {
    fn drop(&mut self) {
        let _ = self.clear();
        // SAFETY: remove_ButtonPressed y remove_PlaybackPositionChangeRequested con las fichas
        // que dieron al registrar.
        unsafe {
            com_call!(self.controls.as_ptr(), slot::REMOVE_BUTTON, fn(i64) -> HRESULT, self.on_button);
            com_call!(self.second.as_ptr(), slot::REMOVE_SEEK, fn(i64) -> HRESULT, self.on_seek);
        }
    }
}

/// Lo que la ventana guarda del panel.
#[derive(Default)]
pub(super) struct Panel {
    /// Se crean al ensenar algo por primera vez.
    controls: Option<Controls>,
    shown: Option<PanelState>,
    /// El sistema no los ofrece: no se vuelve a intentar.
    refused: bool,
    pressed: Vec<PanelButton>,
}

/// Pone `state` en los controles de la ventana. Las llamadas al sistema pueden despachar
/// mensajes a la ventana mientras esperan: se hacen sin tener prestado el [`Panel`].
fn set(panel: &RefCell<Panel>, hwnd: HWND, state: Option<&PanelState>) -> io::Result<()> {
    let controls = {
        let mut p = panel.borrow_mut();
        if p.shown.as_ref() == state || p.refused {
            return Ok(());
        }
        p.shown = state.cloned();
        p.controls.take()
    };
    let (controls, done) = match (controls, state) {
        (Some(c), Some(s)) => {
            let done = c.show(s);
            (Some(c), done)
        }
        (Some(c), None) => {
            let done = c.clear();
            (Some(c), done)
        }
        (None, Some(s)) => match Controls::new(hwnd) {
            Ok(c) => {
                let done = c.show(s);
                (Some(c), done)
            }
            Err(e) => {
                panel.borrow_mut().refused = true;
                (None, Err(e))
            }
        },
        (None, None) => (None, Ok(())),
    };
    panel.borrow_mut().controls = controls;
    done
}

/// Suelta los controles (antes de destruir la ventana).
pub(super) fn close(panel: &RefCell<Panel>) {
    let controls = panel.borrow_mut().controls.take();
    drop(controls);
}

/// Llego [`WM_APP_MEDIA`].
pub(super) fn pressed(st: &WinState, wp: usize, lp: isize) {
    let Some(b) = i32::try_from(wp).ok().and_then(|code| button(code, lp.max(0) as u64)) else { return };
    {
        let mut panel = st.media.borrow_mut();
        // Sin panel no hay quien lo haya pulsado.
        if panel.shown.is_none() || panel.pressed.len() >= MAX_QUEUED {
            return;
        }
        panel.pressed.push(b);
    }
    st.lp.emit(Event::Wake);
}

impl Window {
    /// Lo que el panel multimedia de Windows ensena de esta ventana; `None`, nada. Si no cambia,
    /// no se toca el sistema.
    pub fn set_media_panel(&self, state: Option<&PanelState>) -> io::Result<()> {
        set(&self.st.media, self.st.hwnd(), state)
    }

    /// El panel de esta ventana esta puesto: Windows le entrega las teclas multimedia.
    pub fn has_media_panel(&self) -> bool {
        let p = self.st.media.borrow();
        p.shown.is_some() && !p.refused
    }

    /// Los botones del panel pulsados desde la ultima vez, en orden.
    pub fn take_media_buttons(&self) -> Vec<PanelButton> {
        std::mem::take(&mut self.st.media.borrow_mut().pressed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// La fabrica de la clase y las propiedades de la barra de tiempo existen: no abre ventanas ni
    /// ensena nada en el panel.
    #[test]
    fn the_system_offers_the_media_controls() {
        let api = Winrt::get().unwrap();
        factory(api).unwrap();
        timeline(api, 60_000, 1_000).unwrap();
    }

    #[test]
    fn buttons_of_the_panel() {
        use PanelButton::{Next, Pause, Play, Previous, SeekTo, Stop};
        let codes: Vec<_> = (0..10).map(|c| button(c, 0)).collect();
        assert_eq!(codes, [Some(Play), Some(Pause), Some(Stop), None, None, None, Some(Next), Some(Previous), None, None]);
        assert_eq!(button(SEEK, 1500), Some(SeekTo(1500)));
    }

    /// `<cabecera>` del SDK de Windows mas nuevo instalado.
    fn header(path: &str) -> Option<String> {
        let kits = std::path::Path::new(&std::env::var_os("ProgramFiles(x86)")?).join("Windows Kits\\10\\Include");
        let newest = std::fs::read_dir(kits).ok()?.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.join(path).is_file()).max()?;
        std::fs::read_to_string(newest.join(path)).ok()
    }

    fn text(g: &GUID) -> String {
        let t = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        format!("{:08x}-{:04x}-{:04x}-{}-{}", g.d1, g.d2, g.d3, t(&g.d4[..2]), t(&g.d4[2..]))
    }

    /// El IID y los metodos, en orden, de la interfaz `name`.
    fn interface(header: &str, name: &str) -> (String, Vec<String>) {
        let mut lines = header.lines().map(str::trim);
        let mut iid = String::new();
        for l in lines.by_ref() {
            if let Some(rest) = l.strip_prefix("MIDL_INTERFACE(\"") {
                iid = rest.split('"').next().unwrap().to_ascii_lowercase();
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

    #[test]
    fn the_layout_matches_the_sdk() {
        let (Some(media), Some(interop)) = (header("winrt\\windows.media.h"), header("um\\systemmediatransportcontrolsinterop.h")) else {
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "OMITIDA the_layout_matches_the_sdk: no hay SDK de Windows");
            return;
        };
        let check = |header: &str, name: &str, iid: Option<&GUID>, slots: &[(&str, usize)]| {
            let (found, methods) = interface(header, name);
            assert!(!methods.is_empty(), "{name}");
            if let Some(iid) = iid {
                assert_eq!(found, text(iid), "{name}");
            }
            for &(method, slot) in slots {
                assert_eq!(methods.get(slot - 6).map(String::as_str), Some(method), "{name}");
            }
        };
        check(&interop, "ISystemMediaTransportControlsInterop", Some(&IID_INTEROP), &[("GetForWindow", slot::GET_FOR_WINDOW)]);
        check(
            &media,
            "ISystemMediaTransportControls",
            Some(&IID_CONTROLS),
            &[
                ("put_PlaybackStatus", slot::PUT_STATUS),
                ("get_DisplayUpdater", slot::GET_UPDATER),
                ("put_IsEnabled", slot::PUT_ENABLED),
                ("put_IsPlayEnabled", slot::PUT_PLAY),
                ("put_IsStopEnabled", slot::PUT_STOP),
                ("put_IsPauseEnabled", slot::PUT_PAUSE),
                ("put_IsPreviousEnabled", slot::PUT_PREVIOUS),
                ("put_IsNextEnabled", slot::PUT_NEXT),
                ("add_ButtonPressed", slot::ADD_BUTTON),
                ("remove_ButtonPressed", slot::REMOVE_BUTTON),
            ],
        );
        check(
            &media,
            "ISystemMediaTransportControls2",
            Some(&IID_CONTROLS2),
            &[
                ("put_PlaybackRate", slot::PUT_RATE),
                ("UpdateTimelineProperties", slot::UPDATE_TIMELINE),
                ("add_PlaybackPositionChangeRequested", slot::ADD_SEEK),
                ("remove_PlaybackPositionChangeRequested", slot::REMOVE_SEEK),
            ],
        );
        check(
            &media,
            "ISystemMediaTransportControlsDisplayUpdater",
            None,
            &[("put_Type", slot::PUT_TYPE), ("get_MusicProperties", slot::GET_MUSIC), ("ClearAll", slot::CLEAR_ALL), ("Update", slot::UPDATE)],
        );
        check(&media, "IMusicDisplayProperties", None, &[("put_Title", slot::PUT_TITLE), ("put_Artist", slot::PUT_ARTIST)]);
        check(&media, "IMusicDisplayProperties2", Some(&IID_MUSIC2), &[("put_AlbumTitle", slot::PUT_ALBUM)]);
        check(
            &media,
            "ISystemMediaTransportControlsTimelineProperties",
            Some(&IID_TIMELINE),
            &[
                ("put_StartTime", slot::PUT_START),
                ("put_EndTime", slot::PUT_END),
                ("put_MinSeekTime", slot::PUT_MIN_SEEK),
                ("put_MaxSeekTime", slot::PUT_MAX_SEEK),
                ("put_Position", slot::PUT_POSITION),
            ],
        );
        check(&media, "ISystemMediaTransportControlsButtonPressedEventArgs", None, &[("get_Button", slot::GET_BUTTON)]);
        check(&media, "IPlaybackPositionChangeRequestedEventArgs", None, &[("get_RequestedPlaybackPosition", slot::GET_REQUESTED)]);
        for iid in [&IID_ON_BUTTON, &IID_ON_SEEK] {
            assert!(media.contains(&format!("uuid(\"{}\")", text(iid))), "{}", text(iid));
        }
        for (name, code) in [("Play", 0), ("Pause", 1), ("Stop", 2), ("Next", 6), ("Previous", 7)] {
            assert!(media.contains(&format!("SystemMediaTransportControlsButton_{name} = {code},")), "{name}");
        }
        for (name, value) in [("Closed", STATUS_CLOSED), ("Playing", STATUS_PLAYING), ("Paused", STATUS_PAUSED)] {
            assert!(media.contains(&format!("MediaPlaybackStatus_{name} = {value},")), "{name}");
        }
        assert!(media.contains(&format!("MediaPlaybackType_Music = {TYPE_MUSIC},")));
    }
}
