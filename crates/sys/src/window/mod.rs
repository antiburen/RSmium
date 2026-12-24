//! Ventanas de nivel superior con marco propio (estilo Chrome), popups sin activacion,
//! bucle de eventos, presentacion de buferes BGRA, portapapeles y dialogos nativos.
//!
//! Todo lo grafico se carga en tiempo de ejecucion: un proceso que no use este modulo no
//! carga `user32.dll` (requisito del renderer con win32k desactivado).
//!
//! Hilos: [`EventLoop`] y [`Window`] pertenecen al hilo que los crea (no son `Send`).
//! [`EventLoopProxy`] si lo es y sirve para despertar el bucle desde otro hilo.

pub mod auth;
pub mod clipboard;
pub mod dialog;
mod floating;
mod media_panel;
pub use media_panel::{PanelButton, PanelState};
mod pointer_lock;
mod types;

pub use types::*;

use crate::process::{Process, ProcessAccess};
use crate::w32::gui::{self, Dwm, Gdi32, HDC, Imm32, POINT, RECT, Shell32, User32};
use crate::w32::{self, HANDLE, HWND, k32};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

// ---------------------------------------------------------------------------------------
// Constantes Win32
// ---------------------------------------------------------------------------------------
const WM_CREATE: u32 = 0x0001;
const WM_DESTROY: u32 = 0x0002;
const WM_MOVE: u32 = 0x0003;
const WM_SIZE: u32 = 0x0005;
const WM_ACTIVATE: u32 = 0x0006;
const WM_SETFOCUS: u32 = 0x0007;
const WM_KILLFOCUS: u32 = 0x0008;
const WM_PAINT: u32 = 0x000F;
const WM_CLOSE: u32 = 0x0010;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_SETTINGCHANGE: u32 = 0x001A;
const WM_SETCURSOR: u32 = 0x0020;
const WM_MOUSEACTIVATE: u32 = 0x0021;
const WM_GETMINMAXINFO: u32 = 0x0024;
const WM_NCCREATE: u32 = 0x0081;
const WM_NCDESTROY: u32 = 0x0082;
const WM_NCCALCSIZE: u32 = 0x0083;
const WM_NCHITTEST: u32 = 0x0084;
const WM_NCACTIVATE: u32 = 0x0086;
const WM_NCMOUSEMOVE: u32 = 0x00A0;
const WM_NCLBUTTONDOWN: u32 = 0x00A1;
const WM_NCLBUTTONUP: u32 = 0x00A2;
const WM_NCLBUTTONDBLCLK: u32 = 0x00A3;
const WM_KEYDOWN: u32 = 0x0100;
const WM_KEYUP: u32 = 0x0101;
const WM_CHAR: u32 = 0x0102;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_SYSKEYUP: u32 = 0x0105;
const WM_SYSCHAR: u32 = 0x0106;
const WM_IME_STARTCOMPOSITION: u32 = 0x010D;
const WM_IME_ENDCOMPOSITION: u32 = 0x010E;
const WM_IME_COMPOSITION: u32 = 0x010F;
const WM_SYSCOMMAND: u32 = 0x0112;
const WM_TIMER: u32 = 0x0113;
const WM_INPUT: u32 = 0x00FF;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_MBUTTONDOWN: u32 = 0x0207;
const WM_MBUTTONUP: u32 = 0x0208;
const WM_MOUSEWHEEL: u32 = 0x020A;
const WM_XBUTTONDOWN: u32 = 0x020B;
const WM_XBUTTONUP: u32 = 0x020C;
const WM_MOUSEHWHEEL: u32 = 0x020E;
const WM_CAPTURECHANGED: u32 = 0x0215;
const WM_ENTERSIZEMOVE: u32 = 0x0231;
const WM_EXITSIZEMOVE: u32 = 0x0232;
const WM_DROPFILES: u32 = 0x0233;
const WM_IME_SETCONTEXT: u32 = 0x0281;
const WM_NCMOUSELEAVE: u32 = 0x02A2;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_DPICHANGED: u32 = 0x02E0;
const WM_THEMECHANGED: u32 = 0x031A;
const WM_DWMCOLORIZATIONCOLORCHANGED: u32 = 0x0320;
const WM_APP_WAKE: u32 = 0x8000 + 1;
const WM_NULL: u32 = 0;
const WM_COPYDATA: u32 = 0x004A;
const SMTO_ABORTIFHUNG: u32 = 0x2;
/// Marca de los mensajes entre bucles: cualquier otro `WM_COPYDATA` se rechaza.
const MESSAGE_MARK: usize = 0x5253_4D31;
/// Bytes maximos de un mensaje entre procesos.
pub const MAX_LOOP_MESSAGE: usize = 64 * 1024;

const HTCLIENT: isize = 1;
const HTCAPTION: isize = 2;
const HTMINBUTTON: isize = 8;
const HTMAXBUTTON: isize = 9;
const HTTOP: isize = 12;
const HTTOPLEFT: isize = 13;
const HTTOPRIGHT: isize = 14;
const HTCLOSE: isize = 20;

const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
const WS_CAPTION: u32 = 0x00C0_0000;
const WS_THICKFRAME: u32 = 0x0004_0000;
const WS_EX_TOPMOST: u32 = 0x0000_0008;
const WM_SIZING: u32 = 0x0214;
const WS_POPUP: u32 = 0x8000_0000;
const WS_CLIPCHILDREN: u32 = 0x0200_0000;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_APPWINDOW: u32 = 0x0004_0000;
const CS_DROPSHADOW: u32 = 0x0002_0000;
const CW_USEDEFAULT: i32 = 0x8000_0000u32 as i32;
const HWND_MESSAGE: HWND = -3isize as HWND;

const SWP_NOSIZE: u32 = 0x1;
const SWP_NOMOVE: u32 = 0x2;
const SWP_NOZORDER: u32 = 0x4;
const SWP_NOACTIVATE: u32 = 0x10;
const SWP_FRAMECHANGED: u32 = 0x20;
const SWP_NOOWNERZORDER: u32 = 0x200;

const SW_HIDE: i32 = 0;
const SW_MAXIMIZE: i32 = 3;
const SW_SHOWNOACTIVATE: i32 = 4;
const SW_SHOW: i32 = 5;
const SW_MINIMIZE: i32 = 6;
const SW_SHOWMINNOACTIVE: i32 = 7;
const SW_SHOWNA: i32 = 8;
const SW_SHOWMINIMIZED: u32 = 2;
const WPF_RESTORETOMAXIMIZED: u32 = 2;
const SW_RESTORE: i32 = 9;

const GWLP_USERDATA: i32 = -21;
const GWL_STYLE: i32 = -16;
const SM_CXSIZEFRAME: i32 = 32;
const SM_CYSIZEFRAME: i32 = 33;
const SM_CXDOUBLECLK: i32 = 36;
const SM_CYDOUBLECLK: i32 = 37;
const SM_CXPADDEDBORDER: i32 = 92;
const MONITOR_DEFAULTTONEAREST: u32 = 2;
const MONITOR_DEFAULTTOPRIMARY: u32 = 1;

const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWA_CAPTION_COLOR: u32 = 35;
const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;

const SRCCOPY: u32 = 0x00CC_0020;
const TME_LEAVE: u32 = 0x2;
const TME_NONCLIENT: u32 = 0x10;
const MA_NOACTIVATE: isize = 3;
const SC_KEYMENU: usize = 0xF100;
const ISC_SHOWUICOMPOSITIONWINDOW: isize = 0x8000_0000u32 as i32 as isize;
const GCS_COMPSTR: u32 = 0x0008;
const GCS_CURSORPOS: u32 = 0x0080;
const GCS_RESULTSTR: u32 = 0x0800;
const CFS_POINT: u32 = 0x2;
const CFS_EXCLUDE: u32 = 0x80;
const IACE_DEFAULT: u32 = 0x10;
const SPI_GETWHEELSCROLLLINES: u32 = 0x68;
const PER_MONITOR_AWARE_V2: isize = -4;

/// Maximo de archivos aceptados en un soltado.
const MAX_DROPPED_FILES: u32 = 4096;
/// Maximo de rectangulos de dano por presentacion (por encima se presenta todo).
const MAX_DAMAGE_RECTS: usize = 256;
/// Maximo de UTF-16 de una cadena de composicion IME.
const MAX_IME_UNITS: i32 = 8192;

// ---------------------------------------------------------------------------------------
// APIs cargadas
// ---------------------------------------------------------------------------------------
#[derive(Clone, Copy)]
struct Gui {
    u: &'static User32,
    g: &'static Gdi32,
    dwm: Option<&'static Dwm>,
    imm: Option<&'static Imm32>,
    shell: Option<&'static Shell32>,
}

impl Gui {
    fn load() -> io::Result<Gui> {
        Ok(Gui { u: User32::get()?, g: Gdi32::get()?, dwm: Dwm::get().ok(), imm: Imm32::get().ok(), shell: Shell32::get().ok() })
    }
}

fn lo(l: isize) -> i32 {
    (l & 0xFFFF) as u16 as i16 as i32
}
fn hi(l: isize) -> i32 {
    ((l >> 16) & 0xFFFF) as u16 as i16 as i32
}

fn class_name(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

const CLASS_MAIN: &str = "RsmWindow";
const CLASS_POPUP: &str = "RsmPopup";
const CLASS_LOOP: &str = "RsmLoop";

fn module() -> w32::HMODULE {
    // SAFETY: NULL devuelve el modulo del ejecutable, siempre valido.
    unsafe { k32::GetModuleHandleW(std::ptr::null()) }
}

/// Registra las clases de ventana, en cada bucle de eventos y no una vez por proceso: Windows las
/// borra cuando termina el ultimo hilo del proceso con ventanas. Dos bucles seguidos en hilos
/// distintos del mismo proceso, como dos pruebas, daban «no se ha encontrado la clase de ventana»
/// (1407). Si aun existen, bien.
fn register_classes(gui: Gui) -> io::Result<()> {
    const ERROR_CLASS_ALREADY_EXISTS: i32 = 1410;
    for (name, style, proc_) in
        [(CLASS_MAIN, 0u32, wndproc as gui::WNDPROC), (CLASS_POPUP, CS_DROPSHADOW, wndproc as gui::WNDPROC), (CLASS_LOOP, 0u32, loop_proc as gui::WNDPROC)]
    {
        let n = class_name(name);
        let wc = gui::WNDCLASSEXW {
            cbSize: size_of::<gui::WNDCLASSEXW>() as u32,
            style,
            lpfnWndProc: proc_,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: module(),
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: n.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        // SAFETY: estructura valida; el nombre se copia durante el registro.
        if unsafe { (gui.u.RegisterClassExW)(&wc) } == 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() != Some(ERROR_CLASS_ALREADY_EXISTS) {
                return Err(e);
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Bucle de eventos
// ---------------------------------------------------------------------------------------
type Handler = *mut (dyn FnMut(Event) + 'static);

struct LoopShared {
    gui: Gui,
    queue: RefCell<VecDeque<Event>>,
    handler: Cell<Option<Handler>>,
    dispatching: Cell<bool>,
    msg_hwnd: Cell<HWND>,
    wake_pending: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    next_timer: Cell<usize>,
    listening: Cell<bool>,
}

impl LoopShared {
    fn emit(&self, ev: Event) {
        self.queue.borrow_mut().push_back(ev);
        self.drain();
    }

    fn emit_window(&self, hwnd: HWND, event: WindowEvent) {
        self.emit(Event::Window { id: WindowId(hwnd as usize), event });
    }

    /// Entrega los eventos pendientes. Si ya se esta dentro del manejador (reentrada por una
    /// llamada que envia mensajes sincronos), quedan en cola y se entregan al volver.
    fn drain(&self) {
        if self.dispatching.get() {
            return;
        }
        let Some(h) = self.handler.get() else { return };
        self.dispatching.set(true);
        loop {
            let next = self.queue.borrow_mut().pop_front();
            let Some(ev) = next else { break };
            // SAFETY: `h` apunta al manejador prestado por `EventLoop::run`, que lo retira
            // antes de volver; `dispatching` impide una segunda referencia mutable simultanea.
            unsafe { (*h)(ev) };
        }
        self.dispatching.set(false);
    }
}

thread_local! {
    static LOOP_ON_THREAD: Cell<bool> = const { Cell::new(false) };
}

/// Bucle de eventos del hilo actual (uno por hilo).
pub struct EventLoop {
    shared: Rc<LoopShared>,
}

/// Despierta el bucle desde cualquier hilo. Los despertares se agrupan: varios `wake`
/// antes de que el bucle los atienda producen un solo [`Event::Wake`].
#[derive(Clone, Debug)]
pub struct EventLoopProxy {
    hwnd: usize,
    pending: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    user32: &'static User32,
}

impl std::fmt::Debug for User32 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("User32")
    }
}

impl EventLoopProxy {
    pub fn wake(&self) -> io::Result<()> {
        if !self.alive.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "bucle terminado"));
        }
        if self.pending.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        // SAFETY: PostMessageW es seguro entre hilos; si la ventana ya no existe falla sin efecto.
        w32::check(unsafe { (self.user32.PostMessageW)(self.hwnd as HWND, WM_APP_WAKE, 0, 0) })
    }
}

impl EventLoop {
    pub fn new() -> io::Result<EventLoop> {
        if LOOP_ON_THREAD.with(|c| c.replace(true)) {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "ya hay un bucle en este hilo"));
        }
        let r = Self::create();
        if r.is_err() {
            LOOP_ON_THREAD.with(|c| c.set(false));
        }
        r
    }

    fn create() -> io::Result<EventLoop> {
        let gui = Gui::load()?;
        // Per-Monitor DPI v2. Falla sin efecto si el manifiesto ya lo fijo.
        // SAFETY: llamada sin punteros.
        unsafe { (gui.u.SetProcessDpiAwarenessContext)(PER_MONITOR_AWARE_V2) };
        register_classes(gui)?;
        let shared = Rc::new(LoopShared {
            gui,
            queue: RefCell::new(VecDeque::new()),
            handler: Cell::new(None),
            dispatching: Cell::new(false),
            msg_hwnd: Cell::new(std::ptr::null_mut()),
            wake_pending: Arc::new(AtomicBool::new(false)),
            alive: Arc::new(AtomicBool::new(true)),
            next_timer: Cell::new(1),
            listening: Cell::new(false),
        });
        let cls = class_name(CLASS_LOOP);
        // SAFETY: clase registrada; ventana solo de mensajes sin padre visible.
        let hwnd = unsafe {
            (gui.u.CreateWindowExW)(0, cls.as_ptr(), std::ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, std::ptr::null_mut(), module(), std::ptr::null_mut())
        };
        if hwnd.is_null() {
            return Err(io::Error::last_os_error());
        }
        // Puntero no propietario: se borra en Drop antes de destruir la ventana.
        // SAFETY: `hwnd` es nuestra ventana.
        unsafe { (gui.u.SetWindowLongPtrW)(hwnd, GWLP_USERDATA, Rc::as_ptr(&shared) as isize) };
        shared.msg_hwnd.set(hwnd);
        Ok(EventLoop { shared })
    }

    /// Desde ahora otros procesos del usuario pueden encontrar este bucle por `name` y enviarle
    /// datos, que llegan como [`Event::Message`]. Windows no deja que lo haga un proceso con menos
    /// integridad.
    pub fn listen(&self, name: &str) {
        self.shared.listening.set(true);
        self.set_name(name);
    }

    /// Deja de aceptar datos: quien los envie despues recibe un error.
    pub fn stop_listening(&self) {
        self.shared.listening.set(false);
        self.set_name("");
    }

    fn set_name(&self, name: &str) {
        let name = class_name(name);
        // SAFETY: ventana propia y cadena terminada en NUL.
        unsafe { (self.shared.gui.u.SetWindowTextW)(self.shared.msg_hwnd.get(), name.as_ptr()) };
    }

    pub fn proxy(&self) -> EventLoopProxy {
        EventLoopProxy {
            hwnd: self.shared.msg_hwnd.get() as usize,
            pending: Arc::clone(&self.shared.wake_pending),
            alive: Arc::clone(&self.shared.alive),
            user32: self.shared.gui.u,
        }
    }

    /// Ejecuta el bucle hasta [`exit`](Self::exit). El manejador se llama tambien desde los
    /// bucles modales del sistema (redimension en vivo), por lo que puede pintar dentro.
    pub fn run<F: FnMut(Event)>(&self, mut handler: F) -> io::Result<()> {
        let lp = &*self.shared;
        if lp.handler.get().is_some() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "run reentrante"));
        }
        let h: &mut dyn FnMut(Event) = &mut handler;
        // SAFETY: se borra la vida del prestamo; `Clear` retira el puntero antes de que
        // `handler` deje de existir (tambien si hay panico).
        let h: Handler = unsafe { std::mem::transmute::<*mut (dyn FnMut(Event) + '_), Handler>(h) };
        lp.handler.set(Some(h));
        struct Clear<'a>(&'a LoopShared);
        impl Drop for Clear<'_> {
            fn drop(&mut self) {
                self.0.handler.set(None);
            }
        }
        let _clear = Clear(lp);
        lp.drain();
        let u = lp.gui.u;
        // SAFETY: MSG a cero es valido como bufer de salida.
        let mut msg: gui::MSG = unsafe { std::mem::zeroed() };
        loop {
            // SAFETY: `msg` es escribible; filtro nulo recibe todos los mensajes del hilo.
            let r = unsafe { (u.GetMessageW)(&mut msg, std::ptr::null_mut(), 0, 0) };
            if r == 0 {
                break;
            }
            if r == -1 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: mensaje recien obtenido.
            unsafe {
                (u.TranslateMessage)(&msg);
                (u.DispatchMessageW)(&msg);
            }
            lp.drain();
        }
        Ok(())
    }

    /// Atiende los mensajes pendientes del hilo sin esperar ni llamar a ningun manejador (los
    /// eventos se descartan). Para quien tiene ventanas abiertas pero no usa [`Self::run`], como
    /// las pruebas: una ventana cuyo hilo no atiende mensajes en 5 s pasa a «no responde» y DWM
    /// la sustituye por un fantasma.
    pub fn pump(&self) {
        let lp = &*self.shared;
        if lp.handler.get().is_some() {
            return;
        }
        let u = lp.gui.u;
        // SAFETY: MSG a cero es valido como bufer de salida.
        let mut msg: gui::MSG = unsafe { std::mem::zeroed() };
        for _ in 0..1000 {
            // SAFETY: `msg` es escribible; PM_REMOVE = 1; sin filtro de ventana.
            if unsafe { (u.PeekMessageW)(&mut msg, std::ptr::null_mut(), 0, 0, 1) } == 0 {
                break;
            }
            // SAFETY: mensaje recien obtenido.
            unsafe {
                (u.TranslateMessage)(&msg);
                (u.DispatchMessageW)(&msg);
            }
        }
        lp.queue.borrow_mut().clear();
    }

    /// Pide terminar `run` al volver al bucle.
    pub fn exit(&self) {
        // SAFETY: sin punteros.
        unsafe { (self.shared.gui.u.PostQuitMessage)(0) };
    }

    /// Temporizador periodico. Genera [`Event::Timer`] hasta [`kill_timer`](Self::kill_timer).
    pub fn set_timer(&self, interval: Duration) -> io::Result<TimerId> {
        let id = self.shared.next_timer.get();
        self.shared.next_timer.set(id + 1);
        let ms = u32::try_from(interval.max(MIN_TIMER).as_millis()).unwrap_or(u32::MAX - 1);
        // SAFETY: ventana de mensajes propia; sin funcion de callback.
        let r = unsafe { (self.shared.gui.u.SetTimer)(self.shared.msg_hwnd.get(), id, ms, std::ptr::null()) };
        if r == 0 { Err(io::Error::last_os_error()) } else { Ok(TimerId(id)) }
    }

    pub fn kill_timer(&self, id: TimerId) {
        // SAFETY: ventana propia; un id desconocido solo produce error.
        unsafe { (self.shared.gui.u.KillTimer)(self.shared.msg_hwnd.get(), id.0) };
    }

    /// Espera al siguiente refresco de la composicion (DWM). Bloquea el hilo.
    pub fn wait_for_vblank(&self) -> io::Result<()> {
        wait_for_vblank()
    }
}

/// Titulos de las ventanas de nivel superior visibles del escritorio que contienen alguno de
/// `patterns`. Diagnostico para las pruebas: comprobar si Windows mostro un dialogo de error
/// (p. ej. «Imagen incorrecta») sin interactuar con el.
pub fn visible_window_titles(patterns: &[&str]) -> io::Result<Vec<String>> {
    let u = User32::get()?;
    let mut found: Vec<String> = Vec::new();
    unsafe extern "system" fn each(h: HWND, param: isize) -> w32::BOOL {
        // SAFETY: `param` es el puntero a la pareja (tabla, lista) que vive durante EnumWindows,
        // que llama a esta funcion de forma sincrona en el mismo hilo.
        let (u, out) = unsafe { &mut *(param as *mut (&User32, Vec<String>)) };
        // SAFETY: ventana que entrega el sistema; bufer de 512 unidades.
        unsafe {
            if (u.IsWindowVisible)(h) != 0 {
                let mut buf = [0u16; 512];
                let n = (u.GetWindowTextW)(h, buf.as_mut_ptr(), buf.len() as i32);
                if n > 0 {
                    out.push(String::from_utf16_lossy(&buf[..n.min(512) as usize]));
                }
            }
        }
        1
    }
    let mut state: (&User32, Vec<String>) = (u, Vec::new());
    // SAFETY: la retrollamada solo usa `state`, que vive hasta despues de la llamada.
    unsafe { (u.EnumWindows)(each, (&raw mut state) as isize) };
    for t in state.1 {
        if patterns.iter().any(|p| t.contains(p)) {
            found.push(t);
        }
    }
    Ok(found)
}

/// Espera al siguiente refresco de la composicion (DWM). Puede llamarse desde cualquier
/// hilo (p. ej. uno que marque el ritmo y despierte el bucle con [`EventLoopProxy`]).
pub fn wait_for_vblank() -> io::Result<()> {
    let d = Dwm::get()?;
    // SAFETY: sin argumentos.
    w32::check_hr(unsafe { (d.DwmFlush)() })
}

/// Si el usuario desactivo las animaciones de las ventanas (Configuracion > Accesibilidad >
/// Efectos visuales): las paginas lo ven como `prefers-reduced-motion`.
pub fn prefers_reduced_motion() -> bool {
    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
    let Ok(u) = User32::get() else { return false };
    let mut on: i32 = 1;
    // SAFETY: `on` es un BOOL escribible, que es lo que espera esta accion.
    let ok = unsafe { (u.SystemParametersInfoW)(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut on).cast(), 0) };
    ok != 0 && on == 0
}

/// Lineas por muesca de rueda configuradas por el usuario.
pub fn wheel_scroll_lines() -> u32 {
    let Ok(u) = User32::get() else { return 3 };
    let mut v: u32 = 3;
    // SAFETY: `v` es un u32 escribible, que es lo que espera esta accion.
    unsafe { (u.SystemParametersInfoW)(SPI_GETWHEELSCROLLLINES, 0, (&raw mut v).cast(), 0) };
    v
}

impl Drop for EventLoop {
    fn drop(&mut self) {
        self.shared.alive.store(false, Ordering::Release);
        let h = self.shared.msg_hwnd.replace(std::ptr::null_mut());
        if !h.is_null() {
            // SAFETY: ventana propia; se quita el puntero antes de destruirla.
            unsafe {
                (self.shared.gui.u.SetWindowLongPtrW)(h, GWLP_USERDATA, 0);
                (self.shared.gui.u.DestroyWindow)(h);
            }
        }
        LOOP_ON_THREAD.with(|c| c.set(false));
    }
}

unsafe extern "system" fn loop_proc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    let Ok(u) = User32::get() else { return 0 };
    // SAFETY: USERDATA es 0 o un puntero a `LoopShared` vivo (se borra antes de soltarlo).
    let p = unsafe { (u.GetWindowLongPtrW)(hwnd, GWLP_USERDATA) } as *const LoopShared;
    if !p.is_null() {
        // SAFETY: ver arriba; solo se usa durante esta llamada en el hilo propietario.
        let shared = unsafe { &*p };
        match msg {
            WM_TIMER => {
                shared.emit(Event::Timer(TimerId(wp)));
                return 0;
            }
            WM_APP_WAKE => {
                shared.wake_pending.store(false, Ordering::Release);
                shared.emit(Event::Wake);
                return 0;
            }
            WM_COPYDATA => {
                // SAFETY: en `WM_COPYDATA`, `lp` es la estructura que Windows copio a este
                // proceso, valida durante esta llamada.
                let data = unsafe { (lp as *const gui::COPYDATASTRUCT).as_ref() };
                let Some(d) = data.filter(|d| shared.listening.get() && d.dwData == MESSAGE_MARK && d.cbData as usize <= MAX_LOOP_MESSAGE) else {
                    return 0;
                };
                let bytes = if d.cbData == 0 || d.lpData.is_null() {
                    Vec::new()
                } else {
                    // SAFETY: Windows copio `cbData` bytes en `lpData`.
                    unsafe { std::slice::from_raw_parts(d.lpData.cast::<u8>(), d.cbData as usize) }.to_vec()
                };
                // Se entrega despues: quien envia no espera a que se atienda. El mensaje vacio hace
                // que el bucle salga de su espera.
                shared.queue.borrow_mut().push_back(Event::Message(bytes));
                // SAFETY: ventana propia.
                unsafe { (u.PostMessageW)(hwnd, WM_NULL, 0, 0) };
                return 1;
            }
            _ => {}
        }
    }
    // SAFETY: reenvio estandar.
    unsafe { (u.DefWindowProcW)(hwnd, msg, wp, lp) }
}

/// Los bucles de cualquier proceso, con su identificador de proceso.
fn loops(u: &User32, name: Option<&str>) -> impl Iterator<Item = (HWND, u32)> {
    let (cls, title) = (class_name(CLASS_LOOP), name.map(class_name));
    top_windows(u, HWND_MESSAGE, cls, title)
}

/// Las ventanas hijas de `parent` de una clase (y, si se da, con ese titulo), con su proceso.
fn top_windows(u: &User32, parent: HWND, cls: Vec<u16>, title: Option<Vec<u16>>) -> impl Iterator<Item = (HWND, u32)> {
    let next = move |after| {
        let title = title.as_ref().map_or(std::ptr::null(), Vec::as_ptr);
        // SAFETY: cadenas terminadas en NUL; `after` es nulo o una ventana devuelta antes (si ya no
        // existe, la busqueda falla).
        unsafe { (u.FindWindowExW)(parent, after, cls.as_ptr(), title) }
    };
    // SAFETY: solo consulta; admite cualquier valor.
    let alive = |h| unsafe { (u.IsWindow)(h) } != 0;
    walk(next, alive).map(move |h| {
        let mut pid = 0;
        // SAFETY: `pid` es escribible; con una ventana que ya no existe falla sin efecto.
        unsafe { (u.GetWindowThreadProcessId)(h, &mut pid) };
        (h, pid)
    })
}

/// Recorre las ventanas que da `next` (la que sigue a `after`, o nula al acabar). Si la de `after`
/// se destruye entre dos pasos, Windows no sabe por donde seguir y no daria ninguna mas, y faltarian
/// las mas antiguas: se empieza de nuevo y se saltan las ya dadas.
fn walk(mut next: impl FnMut(HWND) -> HWND, mut alive: impl FnMut(HWND) -> bool) -> impl Iterator<Item = HWND> {
    let mut after: HWND = std::ptr::null_mut();
    let mut seen: Vec<HWND> = Vec::new();
    // Tope por si el sistema devolviera un ciclo o no dejaran de desaparecer ventanas.
    let mut steps = 0;
    std::iter::from_fn(move || {
        while steps < 8192 {
            steps += 1;
            let h = next(after);
            if h.is_null() {
                if after.is_null() || alive(after) {
                    return None;
                }
                after = h;
                continue;
            }
            after = h;
            if !seen.contains(&h) {
                seen.push(h);
                return Some(h);
            }
        }
        None
    })
}

/// Envia `data` al bucle de otro proceso que escucha con ese `name` (ver [`EventLoop::listen`]) y
/// le deja pasar al primer plano. Espera como mucho `wait` a que lo recoja. Errores: `NotFound` si
/// no hay ninguno, `TimedOut` si no contesta (esta colgado) y `ConnectionRefused` si no lo acepta.
pub fn send_to_loop(name: &str, data: &[u8], wait: Duration) -> io::Result<()> {
    if data.len() > MAX_LOOP_MESSAGE {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "mensaje demasiado grande"));
    }
    let u = User32::get()?;
    let Some((hwnd, pid)) = loops(u, Some(name)).next() else {
        return Err(io::Error::new(io::ErrorKind::NotFound, "nadie escucha con ese nombre"));
    };
    // SAFETY: llamada sin punteros.
    unsafe { (u.AllowSetForegroundWindow)(pid) };
    let copy = gui::COPYDATASTRUCT { dwData: MESSAGE_MARK, cbData: data.len() as u32, lpData: data.as_ptr().cast() };
    let ms = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX);
    let mut answer = 0;
    // Con el otro ya dado por colgado, Windows falla sin decir por que: que no quede el error de
    // antes, que suele ser el permiso que `AllowSetForegroundWindow` niega sin estar delante.
    k32::SetLastError(0);
    // SAFETY: `copy` y `data` viven durante la llamada, que es sincrona; `answer` es escribible.
    let sent = unsafe { (u.SendMessageTimeoutW)(hwnd, WM_COPYDATA, 0, std::ptr::from_ref(&copy) as isize, SMTO_ABORTIFHUNG, ms, &mut answer) };
    if sent == 0 {
        let error = io::Error::last_os_error();
        // Con la ventana ahi y sin ser que Windows lo prohiba (`ERROR_ACCESS_DENIED`), es que no
        // contesta: a uno ya dado por colgado se le contesta asi sin decir por que.
        // SAFETY: solo consulta.
        if error.raw_os_error() != Some(5) && unsafe { (u.IsWindow)(hwnd) } != 0 {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "no contesta"));
        }
        return Err(error);
    }
    if answer != 1 {
        return Err(io::Error::new(io::ErrorKind::ConnectionRefused, "no se ha aceptado el mensaje"));
    }
    Ok(())
}

/// Termina el proceso dueno del bucle que escucha con ese `name`, solo si ejecuta `exe`, y espera
/// a que acabe. Para un navegador colgado que el usuario pide cerrar.
pub fn end_loop_owner(name: &str, exe: &Path) -> io::Result<()> {
    let u = User32::get()?;
    let Some((_, pid)) = loops(u, Some(name)).next() else {
        return Err(io::Error::new(io::ErrorKind::NotFound, "nadie escucha con ese nombre"));
    };
    let process = Process::open(pid, ProcessAccess::Manage)?;
    let same = |p: &Path| std::fs::canonicalize(p).map(|p| p.to_string_lossy().to_lowercase());
    if pid == crate::process::current_pid() || same(&process.image_path()?)? != same(exe)? {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "no es este programa"));
    }
    process.terminate(Duration::from_secs(20))
}

/// Si hay otro proceso con una ventana principal a la vista, ningun bucle que escuche y un
/// ejecutable llamado como alguno de `exes` (o que es ese, si es una ruta): un navegador de una
/// version que no se anunciaba.
pub fn silent_browser_running(exes: &[&str]) -> bool {
    let Ok(u) = User32::get() else { return false };
    let me = crate::process::current_pid();
    // SAFETY: solo consulta.
    let visible = |h| unsafe { (u.IsWindowVisible)(h) } != 0;
    // Primero las ventanas y despues los que escuchan: un navegador se anuncia antes de abrir
    // ninguna, asi que el de cada ventana vista ya esta entre ellos. Al reves, uno que arrancara
    // entre las dos consultas pareceria una version anterior.
    let windows: Vec<(HWND, u32)> = top_windows(u, std::ptr::null_mut(), class_name(CLASS_MAIN), None).filter(|&(h, pid)| pid != me && visible(h)).collect();
    let listening: Vec<u32> = loops(u, None)
        // SAFETY: solo consulta.
        .filter(|&(h, _)| unsafe { (u.GetWindowTextLengthW)(h) } > 0)
        .map(|(_, pid)| pid)
        .collect();
    windows.into_iter().any(|(h, pid)| {
        // Y sigue a la vista: el que se cerrara entretanto ya no cuenta.
        if listening.contains(&pid) || !visible(h) {
            return false;
        }
        let image = Process::open(pid, ProcessAccess::QueryLimited).and_then(|p| p.image_path());
        image.is_ok_and(|p| exes.iter().any(|x| is_exe(&p, x)))
    })
}

fn is_exe(image: &Path, wanted: &str) -> bool {
    let whole = wanted.contains(['\\', '/']);
    let own = if whole { Some(image.as_os_str()) } else { image.file_name() };
    own.is_some_and(|n| n.eq_ignore_ascii_case(wanted))
}

// ---------------------------------------------------------------------------------------
// Superficie de presentacion
// ---------------------------------------------------------------------------------------
struct Dib {
    gdi: &'static Gdi32,
    dc: HDC,
    bmp: HANDLE,
    old: HANDLE,
    bits: *mut u32,
    w: u32,
    h: u32,
}

impl Dib {
    fn new(gdi: &'static Gdi32, w: u32, h: u32) -> io::Result<Dib> {
        if w == 0 || h == 0 || w > MAX_SURFACE_SIDE || h > MAX_SURFACE_SIDE {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "tamano de superficie invalido"));
        }
        let bmi = gui::BITMAPINFOHEADER {
            biSize: size_of::<gui::BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        // SAFETY: DC de memoria compatible con la pantalla.
        let dc = unsafe { (gdi.CreateCompatibleDC)(std::ptr::null_mut()) };
        if dc.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut bits: *mut c_void = std::ptr::null_mut();
        // SAFETY: cabecera valida (DIB descendente de 32 bpp); `bits` recibe el bufer.
        let bmp = unsafe { (gdi.CreateDIBSection)(dc, &bmi, 0, &mut bits, std::ptr::null_mut(), 0) };
        if bmp.is_null() || bits.is_null() {
            let e = io::Error::last_os_error();
            // SAFETY: DC creado arriba.
            unsafe { (gdi.DeleteDC)(dc) };
            return Err(e);
        }
        // SAFETY: objetos validos recien creados.
        let old = unsafe { (gdi.SelectObject)(dc, bmp) };
        Ok(Dib { gdi, dc, bmp, old, bits: bits.cast(), w, h })
    }

    fn pixels_mut(&mut self) -> &mut [u32] {
        // SAFETY: CreateDIBSection reservo w*h pixeles de 32 bits alineados; viven con `self`.
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.w as usize * self.h as usize) }
    }
}

impl Dib {
    fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: los mismos w*h pixeles de 4 bytes que `pixels_mut`, sin exigencia de alineacion.
        unsafe { std::slice::from_raw_parts_mut(self.bits.cast(), self.w as usize * self.h as usize * 4) }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        // SAFETY: objetos creados en `new`, liberados en orden inverso.
        unsafe {
            (self.gdi.SelectObject)(self.dc, self.old);
            (self.gdi.DeleteObject)(self.bmp);
            (self.gdi.DeleteDC)(self.dc);
        }
    }
}

// ---------------------------------------------------------------------------------------
// Estado por ventana
// ---------------------------------------------------------------------------------------
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Main,
    Popup,
    Floating,
}

struct ClickState {
    button: Option<MouseButton>,
    time: u32,
    x: i32,
    y: i32,
    count: u32,
}

struct WinState {
    lp: Rc<LoopShared>,
    hwnd: Cell<HWND>,
    attached: Cell<bool>,
    kind: Kind,
    hit: RefCell<HitTestConfig>,
    cursor: Cell<Cursor>,
    surface: RefCell<Option<Dib>>,
    /// La superficie se solto ([`Window::release_surface`]) y no se ha vuelto a pintar en ella;
    /// con `true`, hasta entonces no se borra lo que haya en pantalla.
    released: Cell<Option<bool>>,
    background: Cell<u32>,
    frame: Cell<FrameOptions>,
    dark: Cell<bool>,
    min_size: Cell<(u32, u32)>,
    fullscreen: Cell<Option<gui::WINDOWPLACEMENT>>,
    saved_style: Cell<isize>,
    tracking: Cell<bool>,
    nc_tracking: Cell<bool>,
    nc_pressed: Cell<Option<HitArea>>,
    buttons_down: Cell<u32>,
    lock: Cell<Option<pointer_lock::Lock>>,
    click: RefCell<ClickState>,
    high_surrogate: Cell<u16>,
    ime_area: Cell<Option<Rect>>,
    redraw_requested: Cell<bool>,
    last_state: Cell<Option<SizeState>>,
    /// Forma que mantiene una ventana flotante al cambiar de tamano.
    aspect: Cell<Option<(u32, u32)>>,
    /// El panel multimedia de Windows de esta ventana.
    media: RefCell<media_panel::Panel>,
}

impl WinState {
    fn hwnd(&self) -> HWND {
        self.hwnd.get()
    }
    fn u(&self) -> &'static User32 {
        self.lp.gui.u
    }
    fn emit(&self, e: WindowEvent) {
        self.lp.emit_window(self.hwnd(), e);
    }
    fn dpi(&self) -> u32 {
        // SAFETY: ventana valida.
        let d = unsafe { (self.u().GetDpiForWindow)(self.hwnd()) };
        if d == 0 { 96 } else { d }
    }
    fn metric(&self, idx: i32) -> i32 {
        // SAFETY: llamada sin punteros.
        unsafe { (self.u().GetSystemMetricsForDpi)(idx, self.dpi()) }
    }
    /// Grosor del borde de redimension del sistema (incluye el relleno).
    fn frame_y(&self) -> i32 {
        self.metric(SM_CYSIZEFRAME) + self.metric(SM_CXPADDEDBORDER)
    }
    fn frame_x(&self) -> i32 {
        self.metric(SM_CXSIZEFRAME) + self.metric(SM_CXPADDEDBORDER)
    }
    fn is_maximized(&self) -> bool {
        // SAFETY: ventana valida.
        unsafe { (self.u().IsZoomed)(self.hwnd()) != 0 }
    }
    fn is_minimized(&self) -> bool {
        // SAFETY: ventana valida.
        unsafe { (self.u().IsIconic)(self.hwnd()) != 0 }
    }
    fn client_size(&self) -> (u32, u32) {
        let mut r = RECT::default();
        // SAFETY: ventana valida, `r` escribible.
        unsafe { (self.u().GetClientRect)(self.hwnd(), &mut r) };
        ((r.right - r.left).max(0) as u32, (r.bottom - r.top).max(0) as u32)
    }
    fn size_state(&self) -> SizeState {
        if self.fullscreen.get().is_some() {
            SizeState::Fullscreen
        } else if self.is_minimized() {
            SizeState::Minimized
        } else if self.is_maximized() {
            SizeState::Maximized
        } else {
            SizeState::Normal
        }
    }
    fn mods(&self) -> Modifiers {
        let k = |vk: u16| {
            // SAFETY: llamada sin punteros.
            unsafe { (self.u().GetKeyState)(i32::from(vk)) < 0 }
        };
        Modifiers { shift: k(vk::SHIFT), ctrl: k(vk::CONTROL), alt: k(vk::MENU), win: k(vk::LWIN) || k(vk::RWIN) }
    }
    fn screen_to_client(&self, x: i32, y: i32) -> (i32, i32) {
        let mut p = POINT { x, y };
        // SAFETY: ventana valida, `p` escribible.
        unsafe { (self.u().ScreenToClient)(self.hwnd(), &mut p) };
        (p.x, p.y)
    }

    fn apply_frame(&self) {
        let Some(d) = self.lp.gui.dwm else { return };
        let h = self.hwnd();
        let f = self.frame.get();
        let dark = f.dark.unwrap_or_else(crate::system::prefers_dark_theme);
        self.dark.set(dark);
        let set = |attr: u32, v: u32| {
            // SAFETY: atributo DWM de 4 bytes; los errores (Windows 10) se ignoran.
            unsafe { (d.DwmSetWindowAttribute)(h, attr, (&raw const v).cast(), 4) };
        };
        set(DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(dark));
        set(DWMWA_WINDOW_CORNER_PREFERENCE, if self.kind == Kind::Popup { 3 } else { 2 });
        let colorref = |rgb: u32| ((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF);
        set(DWMWA_BORDER_COLOR, f.border_color.map_or(0xFFFF_FFFF, colorref));
        set(DWMWA_CAPTION_COLOR, f.caption_color.map_or(0xFFFF_FFFF, colorref));
        if self.kind == Kind::Main {
            let backdrop = match f.backdrop {
                Backdrop::None => 1,
                Backdrop::Mica => 2,
                Backdrop::Acrylic => 3,
                Backdrop::MicaAlt => 4,
            };
            set(DWMWA_SYSTEMBACKDROP_TYPE, backdrop);
            let m = if f.backdrop == Backdrop::None { 0 } else { -1 };
            let margins = gui::MARGINS { left: m, right: m, top: m, bottom: m };
            // SAFETY: margenes validos.
            unsafe { (d.DwmExtendFrameIntoClientArea)(h, &margins) };
        }
    }

    fn update_ime_position(&self) {
        let (Some(imm), Some(area)) = (self.lp.gui.imm, self.ime_area.get()) else { return };
        let h = self.hwnd();
        // SAFETY: contexto IME de nuestra ventana; se libera abajo.
        let ctx = unsafe { (imm.ImmGetContext)(h) };
        if ctx.is_null() {
            return;
        }
        let rc = RECT { left: area.x, top: area.y, right: area.x + area.width, bottom: area.y + area.height };
        let cand = gui::CANDIDATEFORM { dwIndex: 0, dwStyle: CFS_EXCLUDE, ptCurrentPos: POINT { x: area.x, y: area.y + area.height }, rcArea: rc };
        let comp = gui::COMPOSITIONFORM { dwStyle: CFS_POINT, ptCurrentPos: POINT { x: area.x, y: area.y }, rcArea: rc };
        // SAFETY: estructuras validas; contexto obtenido arriba.
        unsafe {
            (imm.ImmSetCandidateWindow)(ctx, &cand);
            (imm.ImmSetCompositionWindow)(ctx, &comp);
            (imm.ImmReleaseContext)(h, ctx);
        }
    }

    fn ime_string(&self, kind: u32) -> Option<(String, Option<usize>)> {
        let imm = self.lp.gui.imm?;
        let h = self.hwnd();
        // SAFETY: contexto de nuestra ventana; se libera antes de volver.
        let ctx = unsafe { (imm.ImmGetContext)(h) };
        if ctx.is_null() {
            return None;
        }
        // SAFETY: consulta de tamano con bufer nulo.
        let bytes = unsafe { (imm.ImmGetCompositionStringW)(ctx, kind, std::ptr::null_mut(), 0) };
        let mut out = None;
        if bytes >= 0 && bytes / 2 <= MAX_IME_UNITS {
            let mut buf = vec![0u16; (bytes / 2) as usize];
            // SAFETY: `buf` tiene `bytes` bytes.
            let got = unsafe { (imm.ImmGetCompositionStringW)(ctx, kind, buf.as_mut_ptr().cast(), bytes as u32) };
            if got >= 0 {
                buf.truncate((got / 2) as usize);
                let cursor = if kind == GCS_COMPSTR {
                    // SAFETY: GCS_CURSORPOS devuelve la posicion como valor, sin bufer.
                    let c = unsafe { (imm.ImmGetCompositionStringW)(ctx, GCS_CURSORPOS, std::ptr::null_mut(), 0) };
                    usize::try_from(c).ok().map(|c| String::from_utf16_lossy(&buf[..c.min(buf.len())]).len())
                } else {
                    None
                };
                out = Some((String::from_utf16_lossy(&buf), cursor));
            }
        }
        // SAFETY: liberacion del contexto obtenido arriba.
        unsafe { (imm.ImmReleaseContext)(h, ctx) };
        out
    }

    fn hit_area(&self, x: i32, y: i32) -> isize {
        let hit = self.hit.borrow();
        for (r, a) in hit.regions.iter() {
            if r.contains(x, y) {
                return match a {
                    HitArea::Client => HTCLIENT,
                    HitArea::Caption => HTCAPTION,
                    HitArea::Minimize => HTMINBUTTON,
                    HitArea::Maximize => HTMAXBUTTON,
                    HitArea::Close => HTCLOSE,
                    HitArea::Border => HTTOP,
                };
            }
        }
        if y < hit.caption_height { HTCAPTION } else { HTCLIENT }
    }

    fn mouse_button(&self, button: MouseButton, down: bool, lp: isize) {
        let (x, y) = (lo(lp), hi(lp));
        let mods = self.mods();
        let u = self.u();
        if down {
            let n = self.buttons_down.get();
            if n == 0 {
                // SAFETY: ventana valida.
                unsafe { (u.SetCapture)(self.hwnd()) };
            }
            self.buttons_down.set(n + 1);
            // SAFETY: llamadas sin punteros.
            let (t, dbl, cx, cy) =
                unsafe { (k32_message_time(u), (u.GetDoubleClickTime)(), (u.GetSystemMetrics)(SM_CXDOUBLECLK) / 2, (u.GetSystemMetrics)(SM_CYDOUBLECLK) / 2) };
            let clicks = {
                let mut c = self.click.borrow_mut();
                let same = c.button == Some(button) && t.wrapping_sub(c.time) <= dbl && (x - c.x).abs() <= cx && (y - c.y).abs() <= cy;
                c.count = if same { c.count + 1 } else { 1 };
                c.button = Some(button);
                c.time = t;
                c.x = x;
                c.y = y;
                c.count
            };
            self.emit(WindowEvent::MouseDown { button, x, y, area: HitArea::Client, clicks, mods });
        } else {
            let n = self.buttons_down.get().saturating_sub(1);
            self.buttons_down.set(n);
            if n == 0 {
                // SAFETY: sin punteros.
                unsafe { (u.ReleaseCapture)() };
            }
            self.emit(WindowEvent::MouseUp { button, x, y, area: HitArea::Client, mods });
        }
    }

    fn track_leave(&self, nonclient: bool) {
        let cell = if nonclient { &self.nc_tracking } else { &self.tracking };
        if cell.get() {
            return;
        }
        let mut t = gui::TRACKMOUSEEVENT {
            cbSize: size_of::<gui::TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE | if nonclient { TME_NONCLIENT } else { 0 },
            hwndTrack: self.hwnd(),
            dwHoverTime: 0,
        };
        // SAFETY: estructura valida.
        if unsafe { (self.u().TrackMouseEvent)(&mut t) } != 0 {
            cell.set(true);
        }
    }

    fn paint(&self) {
        let u = self.u();
        let g = self.lp.gui.g;
        let h = self.hwnd();
        if self.released.get().is_some() && !self.is_minimized() {
            // Sin superficie que copiar (al restaurar, por ejemplo): se pide que pinten antes de
            // tocar la ventana, para no ensenar ni un fotograma del color de fondo.
            self.redraw_requested.set(false);
            self.emit(WindowEvent::RedrawRequested);
        }
        // SAFETY: PAINTSTRUCT a cero es valido como salida.
        let mut ps: gui::PAINTSTRUCT = unsafe { std::mem::zeroed() };
        // SAFETY: respuesta a WM_PAINT de nuestra ventana.
        let dc = unsafe { (u.BeginPaint)(h, &mut ps) };
        let (cw, ch) = self.client_size();
        let mut covered = (0u32, 0u32);
        if !dc.is_null() {
            if let Some(s) = self.surface.borrow().as_ref() {
                let r = ps.rcPaint;
                // SAFETY: DCs validos; el blit se recorta a la superficie.
                unsafe { (g.BitBlt)(dc, r.left, r.top, r.right - r.left, r.bottom - r.top, s.dc, r.left, r.top, SRCCOPY) };
                covered = (s.w, s.h);
            }
            if self.released.get() == Some(true) {
                covered = (cw, ch);
            }
            let bg = self.background.get();
            let colorref = ((bg & 0xFF) << 16) | (bg & 0xFF00) | ((bg >> 16) & 0xFF);
            // SAFETY: pincel temporal liberado abajo; rectangulos validos.
            unsafe {
                let brush = (g.CreateSolidBrush)(colorref);
                if !brush.is_null() {
                    let (sw, sh) = (covered.0 as i32, covered.1 as i32);
                    if (cw as i32) > sw {
                        (u.FillRect)(dc, &RECT { left: sw, top: 0, right: cw as i32, bottom: ch as i32 }, brush);
                    }
                    if (ch as i32) > sh {
                        (u.FillRect)(dc, &RECT { left: 0, top: sh, right: sw.min(cw as i32), bottom: ch as i32 }, brush);
                    }
                    (g.DeleteObject)(brush);
                }
            }
            // SAFETY: cierre del BeginPaint anterior.
            unsafe { (u.EndPaint)(h, &ps) };
        }
        if covered != (cw, ch) && cw > 0 && ch > 0 || self.redraw_requested.replace(false) {
            self.emit(WindowEvent::RedrawRequested);
        }
    }

    fn emit_resize(&self) {
        let (w, h) = self.client_size();
        let state = self.size_state();
        self.last_state.set(Some(state));
        self.emit(WindowEvent::Resized { width: w, height: h, state });
    }
}

fn k32_message_time(_u: &User32) -> u32 {
    // GetMessageTime no esta en la tabla: el reloj monotono basta para el doble clic.
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u32
}

/// Recupera el estado de la ventana con una referencia fuerte propia para esta llamada:
/// aunque el manejador suelte la `Window` durante el mensaje, el estado sigue vivo.
fn state_of(u: &User32, hwnd: HWND) -> Option<Rc<WinState>> {
    // SAFETY: USERDATA es 0 o un `Rc<WinState>` convertido con `into_raw` en WM_NCCREATE y
    // liberado solo en WM_NCDESTROY.
    let p = unsafe { (u.GetWindowLongPtrW)(hwnd, GWLP_USERDATA) } as *const WinState;
    if p.is_null() {
        return None;
    }
    // SAFETY: ver arriba; se incrementa el contador antes de crear el `Rc` local.
    unsafe {
        Rc::increment_strong_count(p);
        Some(Rc::from_raw(p))
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    let Ok(u) = User32::get() else { return 0 };
    if msg == WM_NCCREATE {
        // SAFETY: en WM_NCCREATE `lp` apunta a CREATESTRUCTW cuyo primer campo es el
        // parametro de creacion: un `Rc<WinState>` convertido con `into_raw`.
        let p = unsafe { (*(lp as *const gui::CREATESTRUCTW)).lpCreateParams } as *const WinState;
        if !p.is_null() {
            // SAFETY: `p` es valido (ver arriba); se cede la referencia a USERDATA.
            unsafe {
                (*p).hwnd.set(hwnd);
                (*p).attached.set(true);
                (u.SetWindowLongPtrW)(hwnd, GWLP_USERDATA, p as isize);
            }
        }
        // SAFETY: reenvio estandar.
        return unsafe { (u.DefWindowProcW)(hwnd, msg, wp, lp) };
    }
    let Some(st) = state_of(u, hwnd) else {
        // SAFETY: reenvio estandar.
        return unsafe { (u.DefWindowProcW)(hwnd, msg, wp, lp) };
    };
    if msg == WM_NCDESTROY {
        // SAFETY: libera la referencia cedida en WM_NCCREATE; `st` mantiene viva otra.
        unsafe {
            (u.SetWindowLongPtrW)(hwnd, GWLP_USERDATA, 0);
            drop(Rc::from_raw(Rc::as_ptr(&st)));
        }
        // SAFETY: reenvio estandar.
        return unsafe { (u.DefWindowProcW)(hwnd, msg, wp, lp) };
    }
    match handle(&st, u, hwnd, msg, wp, lp) {
        Some(r) => r,
        // SAFETY: reenvio estandar.
        None => unsafe { (u.DefWindowProcW)(hwnd, msg, wp, lp) },
    }
}

fn def(u: &User32, hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    // SAFETY: reenvio estandar de un mensaje recibido por nuestra ventana.
    unsafe { (u.DefWindowProcW)(hwnd, msg, wp, lp) }
}

fn nc_area(code: usize) -> HitArea {
    match code as isize {
        HTCAPTION => HitArea::Caption,
        HTMINBUTTON => HitArea::Minimize,
        HTMAXBUTTON => HitArea::Maximize,
        HTCLOSE => HitArea::Close,
        HTCLIENT => HitArea::Client,
        _ => HitArea::Border,
    }
}

/// Procesa un mensaje; `None` lo pasa a DefWindowProc.
fn handle(st: &WinState, u: &'static User32, hwnd: HWND, msg: u32, wp: usize, lp: isize) -> Option<isize> {
    let main = st.kind == Kind::Main;
    if st.kind == Kind::Floating
        && let Some(r) = st.floating_message(msg, wp, lp)
    {
        return Some(r);
    }
    match msg {
        media_panel::WM_APP_MEDIA => {
            media_panel::pressed(st, wp, lp);
            Some(0)
        }
        WM_CREATE => None,
        WM_NCCALCSIZE if main && wp != 0 => {
            // SAFETY: con wParam != 0, lParam apunta a NCCALCSIZE_PARAMS.
            let params = unsafe { &mut *(lp as *mut gui::NCCALCSIZE_PARAMS) };
            let top = params.rgrc[0].top;
            let r = def(u, hwnd, msg, wp, lp);
            if r != 0 {
                return Some(r);
            }
            if st.fullscreen.get().is_none() {
                // Se conserva el borde de redimension lateral e inferior del sistema (invisible,
                // con su sombra) y se elimina la barra de titulo: el contenido empieza arriba.
                params.rgrc[0].top = top + if st.is_maximized() { st.frame_y() } else { 0 };
            }
            Some(0)
        }
        WM_NCHITTEST if main => {
            let r = def(u, hwnd, msg, wp, lp);
            if r != HTCLIENT {
                return Some(r);
            }
            if st.fullscreen.get().is_some() {
                return Some(HTCLIENT);
            }
            let (x, y) = st.screen_to_client(lo(lp), hi(lp));
            if !st.is_maximized() && y < st.frame_y() {
                let (w, _) = st.client_size();
                let fx = st.frame_x() * 2;
                return Some(if x < fx {
                    HTTOPLEFT
                } else if x >= w as i32 - fx {
                    HTTOPRIGHT
                } else {
                    HTTOP
                });
            }
            Some(st.hit_area(x, y))
        }
        WM_NCACTIVATE => {
            st.emit(WindowEvent::Activated(wp != 0));
            // lParam = -1 evita que DefWindowProc repinte el marco no cliente.
            Some(def(u, hwnd, msg, wp, -1))
        }
        WM_ACTIVATE => None,
        WM_MOUSEACTIVATE if !main => Some(MA_NOACTIVATE),
        WM_ERASEBKGND => Some(1),
        WM_PAINT => {
            st.paint();
            Some(0)
        }
        WM_CLOSE => {
            st.emit(WindowEvent::CloseRequested);
            Some(0)
        }
        WM_SIZE => {
            st.apply_lock();
            st.emit_resize();
            Some(0)
        }
        WM_MOVE => {
            st.apply_lock();
            st.emit(WindowEvent::Moved { x: lo(lp), y: hi(lp) });
            Some(0)
        }
        WM_GETMINMAXINFO => {
            let (mw, mh) = st.min_size.get();
            // SAFETY: en WM_GETMINMAXINFO lParam apunta a MINMAXINFO.
            let info = unsafe { &mut *(lp as *mut gui::MINMAXINFO) };
            let dpi = st.dpi() as i32;
            info.ptMinTrackSize.x = (mw as i32).saturating_mul(dpi) / 96;
            info.ptMinTrackSize.y = (mh as i32).saturating_mul(dpi) / 96;
            Some(0)
        }
        WM_DPICHANGED => {
            // SAFETY: en WM_DPICHANGED lParam apunta al RECT sugerido.
            let r = unsafe { *(lp as *const RECT) };
            st.emit(WindowEvent::ScaleChanged { dpi: (wp & 0xFFFF) as u32 });
            // SAFETY: ventana valida.
            unsafe { (u.SetWindowPos)(hwnd, std::ptr::null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE) };
            Some(0)
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED => {
            let relevant = msg != WM_SETTINGCHANGE || setting_is(lp, "ImmersiveColorSet");
            if relevant {
                let before = st.dark.get();
                st.apply_frame();
                if before != st.dark.get() || msg != WM_SETTINGCHANGE {
                    st.emit(WindowEvent::ThemeChanged { dark: st.dark.get() });
                }
            }
            None
        }
        WM_SETFOCUS => {
            st.update_ime_position();
            st.emit(WindowEvent::Focused(true));
            Some(0)
        }
        WM_KILLFOCUS => {
            st.unlock();
            st.emit(WindowEvent::Focused(false));
            Some(0)
        }
        WM_ENTERSIZEMOVE => {
            st.emit(WindowEvent::MoveSizeStarted);
            None
        }
        WM_EXITSIZEMOVE => {
            st.emit(WindowEvent::MoveSizeEnded);
            None
        }
        WM_SETCURSOR if st.pointer_locked() => {
            // SAFETY: cursor nulo: ninguno.
            unsafe { (u.SetCursor)(std::ptr::null_mut()) };
            Some(1)
        }
        WM_SETCURSOR if (lp & 0xFFFF) == HTCLIENT => {
            let id = match st.cursor.get() {
                Cursor::Arrow => 32512,
                Cursor::Text => 32513,
                Cursor::Wait => 32514,
                Cursor::Crosshair => 32515,
                Cursor::ResizeNWSE => 32642,
                Cursor::ResizeNESW => 32643,
                Cursor::ResizeEW => 32644,
                Cursor::ResizeNS => 32645,
                Cursor::Move => 32646,
                Cursor::NotAllowed => 32648,
                Cursor::Hand => 32649,
                Cursor::Progress => 32650,
                Cursor::Help => 32651,
                Cursor::Hidden => 0,
            };
            // SAFETY: cursores del sistema por identificador (MAKEINTRESOURCE).
            unsafe {
                let c = if id == 0 { std::ptr::null_mut() } else { (u.LoadCursorW)(std::ptr::null_mut(), id as *const u16) };
                (u.SetCursor)(c);
            }
            Some(1)
        }
        // ----- raton en el area cliente -----
        // Sigue a `DefWindowProc`, que libera la entrada.
        WM_INPUT => {
            st.raw_input(lp);
            None
        }
        WM_MOUSEMOVE if st.pointer_locked() => {
            st.locked_move(lo(lp), hi(lp));
            Some(0)
        }
        WM_MOUSEMOVE => {
            st.track_leave(false);
            st.emit(WindowEvent::MouseMove { x: lo(lp), y: hi(lp), area: HitArea::Client, mods: st.mods() });
            Some(0)
        }
        WM_MOUSELEAVE => {
            st.tracking.set(false);
            st.emit(WindowEvent::MouseLeave);
            Some(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP => {
            st.mouse_button(MouseButton::Left, msg == WM_LBUTTONDOWN, lp);
            Some(0)
        }
        WM_RBUTTONDOWN | WM_RBUTTONUP => {
            st.mouse_button(MouseButton::Right, msg == WM_RBUTTONDOWN, lp);
            Some(0)
        }
        WM_MBUTTONDOWN | WM_MBUTTONUP => {
            st.mouse_button(MouseButton::Middle, msg == WM_MBUTTONDOWN, lp);
            Some(0)
        }
        WM_XBUTTONDOWN | WM_XBUTTONUP => {
            let b = if (wp >> 16) & 0xFFFF == 1 { MouseButton::Back } else { MouseButton::Forward };
            st.mouse_button(b, msg == WM_XBUTTONDOWN, lp);
            Some(1)
        }
        WM_CAPTURECHANGED => {
            st.buttons_down.set(0);
            Some(0)
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let raw = ((wp >> 16) & 0xFFFF) as u16 as i16;
            let notches = f32::from(raw) / 120.0;
            let (x, y) = st.screen_to_client(lo(lp), hi(lp));
            let (dx, dy) = if msg == WM_MOUSEWHEEL { (0.0, notches) } else { (notches, 0.0) };
            st.emit(WindowEvent::Wheel { x, y, delta_x: dx, delta_y: dy, precise: raw % 120 != 0, mods: st.mods() });
            Some(0)
        }
        // ----- raton en el marco (barra de titulo y botones) -----
        WM_NCMOUSEMOVE => {
            st.track_leave(true);
            let (x, y) = st.screen_to_client(lo(lp), hi(lp));
            st.emit(WindowEvent::MouseMove { x, y, area: nc_area(wp), mods: st.mods() });
            None
        }
        WM_NCMOUSELEAVE => {
            st.nc_tracking.set(false);
            st.nc_pressed.set(None);
            st.emit(WindowEvent::MouseLeave);
            None
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK => {
            let area = nc_area(wp);
            let (x, y) = st.screen_to_client(lo(lp), hi(lp));
            st.emit(WindowEvent::MouseDown { button: MouseButton::Left, x, y, area, clicks: 1, mods: st.mods() });
            if matches!(area, HitArea::Minimize | HitArea::Maximize | HitArea::Close) {
                // Botones propios: no dejar que el sistema dibuje los clasicos.
                st.nc_pressed.set(Some(area));
                return Some(0);
            }
            None
        }
        WM_NCLBUTTONUP => {
            let area = nc_area(wp);
            let (x, y) = st.screen_to_client(lo(lp), hi(lp));
            let pressed = st.nc_pressed.replace(None);
            st.emit(WindowEvent::MouseUp { button: MouseButton::Left, x, y, area, mods: st.mods() });
            if pressed == Some(area) {
                // SAFETY: ventana valida.
                unsafe {
                    match area {
                        HitArea::Minimize => {
                            (u.ShowWindow)(hwnd, SW_MINIMIZE);
                        }
                        HitArea::Maximize => {
                            (u.ShowWindow)(hwnd, if st.is_maximized() { SW_RESTORE } else { SW_MAXIMIZE });
                        }
                        HitArea::Close => {
                            (u.PostMessageW)(hwnd, WM_CLOSE, 0, 0);
                        }
                        _ => {}
                    }
                }
                return Some(0);
            }
            if matches!(area, HitArea::Minimize | HitArea::Maximize | HitArea::Close) {
                return Some(0);
            }
            None
        }
        // ----- teclado -----
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
            let pressed = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            st.emit(WindowEvent::Key(KeyEvent {
                key: wp as u16,
                scancode: ((lp >> 16) & 0xFF) as u16,
                extended: (lp >> 24) & 1 != 0,
                pressed,
                repeat: pressed && (lp >> 30) & 1 != 0,
                mods: st.mods(),
            }));
            // Las teclas de sistema siguen a DefWindowProc (Alt+F4, Alt+Espacio).
            if msg == WM_SYSKEYDOWN || msg == WM_SYSKEYUP { None } else { Some(0) }
        }
        WM_SYSCOMMAND if wp & 0xFFF0 == SC_KEYMENU && lp != b' ' as isize => {
            // Alt o F10 solos no entran en el modo menu (congelaria la entrada).
            Some(0)
        }
        WM_SYSCHAR => {
            // Solo Alt+Espacio abre el menu del sistema; el resto no pita.
            if wp == b' ' as usize { None } else { Some(0) }
        }
        WM_CHAR => {
            let c = wp as u16;
            if (0xD800..0xDC00).contains(&c) {
                st.high_surrogate.set(c);
                return Some(0);
            }
            let units: Vec<u16> = if (0xDC00..0xE000).contains(&c) {
                let h = st.high_surrogate.replace(0);
                if h == 0 {
                    return Some(0);
                }
                vec![h, c]
            } else {
                st.high_surrogate.set(0);
                vec![c]
            };
            let s = String::from_utf16_lossy(&units);
            if !s.chars().any(char::is_control) {
                st.emit(WindowEvent::Text(s));
            }
            Some(0)
        }
        // ----- IME -----
        WM_IME_SETCONTEXT => Some(def(u, hwnd, msg, wp, lp & !ISC_SHOWUICOMPOSITIONWINDOW)),
        WM_IME_STARTCOMPOSITION => {
            st.update_ime_position();
            st.emit(WindowEvent::ImeStart);
            Some(0)
        }
        WM_IME_COMPOSITION => {
            let flags = lp as u32;
            if flags & GCS_RESULTSTR != 0
                && let Some((s, _)) = st.ime_string(GCS_RESULTSTR)
            {
                st.emit(WindowEvent::ImeCommit(s));
            }
            if flags & GCS_COMPSTR != 0 {
                if let Some((text, cursor)) = st.ime_string(GCS_COMPSTR) {
                    st.emit(WindowEvent::ImePreedit { text, cursor });
                }
            } else if flags & GCS_RESULTSTR == 0 {
                st.emit(WindowEvent::ImePreedit { text: String::new(), cursor: None });
            }
            st.update_ime_position();
            // Sin DefWindowProc: no se generan WM_IME_CHAR/WM_CHAR duplicados.
            Some(0)
        }
        WM_IME_ENDCOMPOSITION => {
            st.emit(WindowEvent::ImeEnd);
            None
        }
        // ----- soltar archivos -----
        WM_DROPFILES => {
            let drop = wp as HANDLE;
            if let Some(sh) = st.lp.gui.shell {
                // SAFETY: `drop` es el HDROP del mensaje; se consulta y se libera una vez.
                unsafe {
                    let n = (sh.DragQueryFileW)(drop, u32::MAX, std::ptr::null_mut(), 0).min(MAX_DROPPED_FILES);
                    let mut paths = Vec::new();
                    for i in 0..n {
                        let len = (sh.DragQueryFileW)(drop, i, std::ptr::null_mut(), 0);
                        if len == 0 || len > 32_767 {
                            continue;
                        }
                        let mut buf = vec![0u16; len as usize + 1];
                        let got = (sh.DragQueryFileW)(drop, i, buf.as_mut_ptr(), len + 1) as usize;
                        buf.truncate(got.min(len as usize));
                        paths.push(PathBuf::from(std::ffi::OsString::from_wide(&buf)));
                    }
                    let mut p = POINT::default();
                    (sh.DragQueryPoint)(drop, &mut p);
                    (sh.DragFinish)(drop);
                    st.emit(WindowEvent::DroppedFiles { paths, x: p.x, y: p.y });
                }
            }
            Some(0)
        }
        WM_DESTROY => None,
        _ => None,
    }
}

fn setting_is(lp: isize, name: &str) -> bool {
    if lp == 0 {
        return false;
    }
    let p = lp as *const u16;
    let mut buf = Vec::new();
    for i in 0..64 {
        // SAFETY: en WM_SETTINGCHANGE un lParam no nulo es una cadena terminada en NUL; se
        // lee hasta el NUL o un maximo de 64 unidades.
        let c = unsafe { *p.add(i) };
        if c == 0 {
            break;
        }
        buf.push(c);
    }
    String::from_utf16_lossy(&buf) == name
}

// ---------------------------------------------------------------------------------------
// Ventana publica
// ---------------------------------------------------------------------------------------

/// Ventana propia. Al soltarla se destruye.
pub struct Window {
    st: Rc<WinState>,
}

static CREATED: AtomicUsize = AtomicUsize::new(0);

impl Window {
    /// Ventana de nivel superior con marco propio.
    pub fn new(el: &EventLoop, attrs: &WindowAttributes) -> io::Result<Window> {
        let gui = el.shared.gui;
        let u = gui.u;
        let dpi = match attrs.position {
            Some((x, y)) => {
                // SAFETY: llamadas sin punteros de salida salvo el propio monitor.
                let m = unsafe { (u.MonitorFromPoint)(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
                monitor_dpi(u, m)
            }
            // SAFETY: sin argumentos.
            None => unsafe { (u.GetDpiForSystem)() },
        };
        let scale = |v: u32| (v.min(MAX_SURFACE_SIDE) as i32).saturating_mul(dpi as i32) / 96;
        // SAFETY: sin punteros.
        let fx = unsafe { (u.GetSystemMetricsForDpi)(SM_CXSIZEFRAME, dpi) + (u.GetSystemMetricsForDpi)(SM_CXPADDEDBORDER, dpi) };
        // SAFETY: sin punteros.
        let fy = unsafe { (u.GetSystemMetricsForDpi)(SM_CYSIZEFRAME, dpi) + (u.GetSystemMetricsForDpi)(SM_CXPADDEDBORDER, dpi) };
        let (w, h) = (scale(attrs.size.0) + 2 * fx, scale(attrs.size.1) + fy);
        let (x, y) = attrs.position.unwrap_or((CW_USEDEFAULT, CW_USEDEFAULT));
        let st = new_state(el, Kind::Main, attrs.frame, attrs.min_size, attrs.background);
        let win = create(gui, &st, CLASS_MAIN, &attrs.title, WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, WS_EX_APPWINDOW, (x, y, w, h), std::ptr::null_mut())?;
        let hwnd = win.st.hwnd();
        win.st.apply_frame();
        // Recalcular el marco con el NCCALCSIZE propio.
        // SAFETY: ventana valida.
        unsafe { (u.SetWindowPos)(hwnd, std::ptr::null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED) };
        if attrs.accept_files
            && let Some(sh) = gui.shell
        {
            // SAFETY: ventana valida.
            unsafe { (sh.DragAcceptFiles)(hwnd, 1) };
        }
        if attrs.visible {
            win.show(attrs.activate);
        }
        Ok(win)
    }

    /// Popup sin activacion (menus, listas del omnibox, tooltips) propiedad de `owner`.
    /// `rect` en pixeles de pantalla. Se crea oculto; use [`show`](Self::show) con `false`.
    pub fn new_popup(el: &EventLoop, owner: &Window, rect: Rect, background: u32) -> io::Result<Window> {
        let gui = el.shared.gui;
        let st = new_state(el, Kind::Popup, FrameOptions::default(), (1, 1), background);
        let win = create(
            gui,
            &st,
            CLASS_POPUP,
            "",
            WS_POPUP | WS_CLIPCHILDREN,
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            (rect.x, rect.y, rect.width.max(1), rect.height.max(1)),
            owner.st.hwnd(),
        )?;
        win.st.apply_frame();
        Ok(win)
    }

    pub fn id(&self) -> WindowId {
        WindowId(self.st.hwnd() as usize)
    }

    fn u(&self) -> &'static User32 {
        self.st.u()
    }

    fn hwnd(&self) -> HWND {
        self.st.hwnd()
    }

    /// HWND para otros modulos de este crate (composicion por GPU).
    pub(crate) fn raw_hwnd(&self) -> HWND {
        self.st.hwnd()
    }

    /// La ventana como duena de un dialogo de claves de acceso que se abre desde otro hilo.
    pub fn passkey_owner(&self) -> crate::webauthn::Owner {
        crate::webauthn::Owner(self.st.hwnd() as usize)
    }

    pub fn set_title(&self, title: &str) {
        let w: Vec<u16> = title.encode_utf16().filter(|&c| c != 0).chain(std::iter::once(0)).collect();
        // SAFETY: cadena terminada en NUL.
        unsafe { (self.u().SetWindowTextW)(self.hwnd(), w.as_ptr()) };
    }

    /// Muestra la ventana; con `activate = false` no quita el foco a nadie.
    pub fn show(&self, activate: bool) {
        let cmd = match (activate, self.st.kind) {
            (true, Kind::Main) => SW_SHOW,
            (false, Kind::Main) => SW_SHOWNOACTIVATE,
            (_, Kind::Popup | Kind::Floating) => SW_SHOWNA,
        };
        // SAFETY: ventana valida.
        unsafe { (self.u().ShowWindow)(self.hwnd(), cmd) };
    }

    pub fn hide(&self) {
        // SAFETY: ventana valida.
        unsafe { (self.u().ShowWindow)(self.hwnd(), SW_HIDE) };
    }

    pub fn minimize(&self) {
        self.show_state(SW_MINIMIZE);
    }

    /// Minimiza sin activar otra ventana (pruebas: no le quita el foco a nadie).
    pub fn minimize_without_activating(&self) {
        self.show_state(SW_SHOWMINNOACTIVE);
    }

    fn show_state(&self, command: i32) {
        // SAFETY: ventana valida.
        unsafe { (self.u().ShowWindow)(self.hwnd(), command) };
    }

    pub fn maximize(&self) {
        // SAFETY: ventana valida.
        unsafe { (self.u().ShowWindow)(self.hwnd(), SW_MAXIMIZE) };
    }

    pub fn restore(&self) {
        // SAFETY: ventana valida.
        unsafe { (self.u().ShowWindow)(self.hwnd(), SW_RESTORE) };
    }

    /// La trae al primer plano (la saca de la barra de tareas si estaba minimizada). Windows solo
    /// lo permite si el proceso tiene el primer plano o se lo acaban de ceder.
    pub fn activate(&self) {
        if self.is_minimized() {
            self.restore();
        }
        // SAFETY: ventana valida.
        unsafe { (self.u().SetForegroundWindow)(self.hwnd()) };
    }

    pub fn is_maximized(&self) -> bool {
        self.st.is_maximized()
    }

    pub fn is_minimized(&self) -> bool {
        self.st.is_minimized()
    }

    pub fn is_visible(&self) -> bool {
        // SAFETY: ventana valida.
        unsafe { (self.u().IsWindowVisible)(self.hwnd()) != 0 }
    }

    pub fn state(&self) -> SizeState {
        self.st.size_state()
    }

    /// Tamano del area de contenido en pixeles fisicos.
    pub fn inner_size(&self) -> (u32, u32) {
        self.st.client_size()
    }

    /// Rectangulo de la ventana en pantalla (incluye los bordes invisibles de redimension).
    pub fn outer_rect(&self) -> Rect {
        let mut r = RECT::default();
        // SAFETY: ventana valida, `r` escribible.
        unsafe { (self.u().GetWindowRect)(self.hwnd(), &mut r) };
        Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
    }

    /// El rectangulo que tiene la ventana sin maximizar, minimizar ni pantalla completa (el que
    /// recupera al restaurarla), en pixeles de pantalla, y si estaba maximizada: lo que hay que
    /// recordar de ella.
    pub fn normal_placement(&self) -> (Rect, bool) {
        let full = self.st.fullscreen.get();
        if full.is_none() && !self.is_maximized() && !self.is_minimized() {
            return (self.outer_rect(), false);
        }
        // A pantalla completa vale la colocacion que tenia antes de entrar.
        let wp = full.unwrap_or_else(|| {
            let mut wp = gui::WINDOWPLACEMENT { length: size_of::<gui::WINDOWPLACEMENT>() as u32, ..Default::default() };
            // SAFETY: ventana valida, estructura con su tamano.
            unsafe { (self.u().GetWindowPlacement)(self.hwnd(), &mut wp) };
            wp
        });
        let maximized = wp.showCmd == SW_MAXIMIZE as u32 || (wp.showCmd == SW_SHOWMINIMIZED && wp.flags & WPF_RESTORETOMAXIMIZED != 0);
        // `rcNormalPosition` va en coordenadas del area de trabajo del monitor.
        let (monitor, work, _) = monitor_info(self.u(), self.hwnd());
        let r = wp.rcNormalPosition;
        (Rect::new(r.left + work.x - monitor.x, r.top + work.y - monitor.y, r.right - r.left, r.bottom - r.top), maximized)
    }

    pub fn set_outer_rect(&self, r: Rect) {
        // SAFETY: ventana valida.
        unsafe { (self.u().SetWindowPos)(self.hwnd(), std::ptr::null_mut(), r.x, r.y, r.width, r.height, SWP_NOZORDER | SWP_NOACTIVATE) };
    }

    /// Punto del area cliente a pantalla (para colocar popups).
    pub fn client_to_screen(&self, x: i32, y: i32) -> (i32, i32) {
        let mut p = POINT { x, y };
        // SAFETY: ventana valida, `p` escribible.
        unsafe { (self.u().ClientToScreen)(self.hwnd(), &mut p) };
        (p.x, p.y)
    }

    pub fn dpi(&self) -> u32 {
        self.st.dpi()
    }

    pub fn scale_factor(&self) -> f32 {
        self.st.dpi() as f32 / 96.0
    }

    pub fn is_dark(&self) -> bool {
        self.st.dark.get()
    }

    /// Rectangulo visible de la ventana en pantalla: sin los bordes invisibles de redimension que
    /// incluye [`Window::outer_rect`] (lo que la composicion pinta de verdad).
    pub fn frame_rect(&self) -> Rect {
        const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
        if let Some(d) = self.st.lp.gui.dwm {
            let mut r = RECT::default();
            // SAFETY: ventana valida; `r` es un RECT escribible del tamano que se indica.
            let hr = unsafe { (d.DwmGetWindowAttribute)(self.hwnd(), DWMWA_EXTENDED_FRAME_BOUNDS, (&mut r as *mut RECT).cast(), size_of::<RECT>() as u32) };
            if hr >= 0 && r.right > r.left && r.bottom > r.top {
                return Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top);
            }
        }
        self.outer_rect()
    }

    /// Monitor de la ventana entero, en pantalla.
    pub fn monitor_rect(&self) -> Rect {
        let (monitor, _, _) = monitor_info(self.u(), self.hwnd());
        monitor
    }

    /// Area de trabajo del monitor de la ventana (sin barra de tareas), en pantalla.
    pub fn monitor_work_area(&self) -> Rect {
        let (_, work, _) = monitor_info(self.u(), self.hwnd());
        work
    }

    /// Frecuencia de refresco del monitor de la ventana, en Hz.
    pub fn refresh_rate(&self) -> Option<u32> {
        let (_, _, dev) = monitor_info(self.u(), self.hwnd());
        let mut dm = [0u8; 220];
        dm[68..70].copy_from_slice(&220u16.to_le_bytes());
        // SAFETY: `dev` es el nombre del dispositivo terminado en NUL; DEVMODEW ocupa 220 bytes.
        let ok = unsafe { (self.u().EnumDisplaySettingsW)(dev.as_ptr(), 0xFFFF_FFFF, dm.as_mut_ptr()) };
        if ok == 0 {
            return None;
        }
        let hz = u32::from_le_bytes([dm[184], dm[185], dm[186], dm[187]]);
        (hz > 1).then_some(hz)
    }

    /// Pide un [`WindowEvent::RedrawRequested`].
    pub fn request_redraw(&self) {
        self.st.redraw_requested.set(true);
        // Basta un pixel para que llegue WM_PAINT: invalidar la ventana entera haria copiar en
        // cada fotograma toda la superficie anterior antes de que la aplicacion pinte lo nuevo
        // (que ya presenta ella misma, solo en las zonas que cambian).
        let one = RECT { left: 0, top: 0, right: 1, bottom: 1 };
        // SAFETY: ventana valida y rectangulo en la pila.
        unsafe { (self.u().InvalidateRect)(self.hwnd(), &one, 0) };
    }

    /// Presenta `frame`. Solo se copian y muestran las zonas de `damage` (vacio = todo); si
    /// el tamano cambio se presenta entero. Sin borrado previo, luego sin parpadeo.
    pub fn present(&self, frame: &Frame<'_>, damage: &[Rect]) -> io::Result<()> {
        let (w, h) = (frame.width, frame.height);
        if w == 0 || h == 0 || w > MAX_SURFACE_SIDE || h > MAX_SURFACE_SIDE || frame.stride < w as usize {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "marco invalido"));
        }
        let needed = frame.stride.checked_mul(h as usize - 1).and_then(|v| v.checked_add(w as usize));
        if needed.is_none_or(|n| frame.pixels.len() < n) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "bufer de pixeles corto"));
        }
        let gdi = self.st.lp.gui.g;
        let mut surf = self.st.surface.borrow_mut();
        let mut full = false;
        if surf.as_ref().is_none_or(|s| s.w != w || s.h != h) {
            *surf = None;
            *surf = Some(Dib::new(gdi, w, h)?);
            self.st.released.set(None);
            full = true;
        }
        let Some(dib) = surf.as_mut() else { return Ok(()) };
        let bounds = Rect::new(0, 0, w as i32, h as i32);
        let rects: Vec<Rect> = if full || damage.is_empty() || damage.len() > MAX_DAMAGE_RECTS {
            vec![bounds]
        } else {
            damage.iter().filter_map(|r| r.intersect(&bounds)).collect()
        };
        let dst = dib.pixels_mut();
        for r in &rects {
            for row in r.y..r.y + r.height {
                let src_off = row as usize * frame.stride + r.x as usize;
                let dst_off = row as usize * w as usize + r.x as usize;
                let n = r.width as usize;
                dst[dst_off..dst_off + n].copy_from_slice(&frame.pixels[src_off..src_off + n]);
            }
        }
        let u = self.u();
        let hwnd = self.hwnd();
        // SAFETY: DC de ventana obtenido y liberado aqui; blits dentro de la superficie.
        unsafe {
            (gdi.GdiFlush)();
            let dc = (u.GetDC)(hwnd);
            if dc.is_null() {
                return Err(io::Error::last_os_error());
            }
            for r in &rects {
                (gdi.BitBlt)(dc, r.x, r.y, r.width, r.height, dib.dc, r.x, r.y, SRCCOPY);
            }
            (u.ReleaseDC)(hwnd, dc);
        }
        Ok(())
    }

    /// La superficie de la ventana ya tiene ese tamano y conserva lo ultimo que se pinto.
    pub fn has_surface(&self, width: u32, height: u32) -> bool {
        self.st.surface.borrow().as_ref().is_some_and(|s| s.w == width && s.h == height)
    }

    /// Suelta la superficie de la ventana (son 4 bytes por pixel): otra cosa presenta su
    /// contenido (composicion por GPU) o no se ve (minimizada). Lo ya mostrado no cambia; con
    /// `keep_screen`, tampoco al repintar el sistema, hasta la siguiente [`Self::draw`]. Esta crea
    /// otra superficie, en negro, y hasta entonces [`Self::has_surface`] dice que no la hay.
    pub fn release_surface(&self, keep_screen: bool) {
        if self.st.surface.borrow_mut().take().is_some() || self.st.released.get().is_some() {
            self.st.released.set(Some(keep_screen));
        }
    }

    /// Bytes de la superficie de la ventana (0 si esta suelta).
    pub fn surface_bytes(&self) -> usize {
        self.st.surface.borrow().as_ref().map_or(0, |s| s.w as usize * s.h as usize * 4)
    }

    /// Pinta directamente en la superficie de la ventana y muestra lo pintado. `paint` recibe
    /// los pixeles (BGRA, filas seguidas de `width` pixeles); `changed` son las zonas que va a
    /// cambiar. Si la superficie no tenia ese tamano ([`Self::has_surface`]) empieza en negro.
    pub fn draw(&self, width: u32, height: u32, changed: &[Rect], paint: impl FnOnce(&mut [u8])) -> io::Result<()> {
        let gdi = self.st.lp.gui.g;
        let mut surf = self.st.surface.borrow_mut();
        if surf.as_ref().is_none_or(|s| s.w != width || s.h != height) {
            *surf = None;
            *surf = Some(Dib::new(gdi, width, height)?);
            self.st.released.set(None);
        }
        let Some(dib) = surf.as_mut() else { return Ok(()) };
        // SAFETY: GdiFlush no tiene argumentos: termina los dibujos pendientes sobre el bufer.
        unsafe { (gdi.GdiFlush)() };
        let bounds = Rect::new(0, 0, width as i32, height as i32);
        let rects: Vec<Rect> = changed.iter().filter_map(|r| r.intersect(&bounds)).collect();
        paint(dib.bytes_mut());
        let (u, hwnd) = (self.u(), self.hwnd());
        // SAFETY: DC de ventana obtenido y liberado aqui; blits dentro de la superficie.
        unsafe {
            let dc = (u.GetDC)(hwnd);
            if dc.is_null() {
                return Err(io::Error::last_os_error());
            }
            for r in &rects {
                (gdi.BitBlt)(dc, r.x, r.y, r.width, r.height, dib.dc, r.x, r.y, SRCCOPY);
            }
            (u.ReleaseDC)(hwnd, dc);
        }
        Ok(())
    }

    /// Captura el contenido de esta ventana (y solo de ella) con PrintWindow.
    pub fn capture(&self) -> io::Result<Image> {
        let (w, h) = self.inner_size();
        let mut dib = Dib::new(self.st.lp.gui.g, w, h)?;
        // SAFETY: DC de memoria valido; PW_CLIENTONLY | PW_RENDERFULLCONTENT.
        let ok = unsafe { (self.u().PrintWindow)(self.hwnd(), dib.dc, 3) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: sin argumentos.
        unsafe { (self.st.lp.gui.g.GdiFlush)() };
        Ok(Image { width: w, height: h, pixels: dib.pixels_mut().to_vec() })
    }

    /// Define la barra de titulo, los botones y las zonas cliente para la prueba de impacto.
    pub fn set_hit_test(&self, mut cfg: HitTestConfig) {
        cfg.regions.truncate(MAX_HIT_REGIONS);
        *self.st.hit.borrow_mut() = cfg;
    }

    pub fn set_cursor(&self, c: Cursor) {
        self.st.cursor.set(c);
    }

    /// Activa o desactiva el IME para esta ventana (p. ej. fuera de campos de texto).
    pub fn set_ime_allowed(&self, allowed: bool) {
        if let Some(imm) = self.st.lp.gui.imm {
            // SAFETY: ventana valida; contexto nulo con IACE_DEFAULT restaura el predeterminado.
            unsafe { (imm.ImmAssociateContextEx)(self.hwnd(), std::ptr::null_mut(), if allowed { IACE_DEFAULT } else { 0 }) };
        }
    }

    /// Zona del cursor de texto (cliente, fisico): coloca la composicion y los candidatos.
    pub fn set_ime_cursor_area(&self, area: Rect) {
        self.st.ime_area.set(Some(area));
        self.st.update_ime_position();
    }

    /// Cancela la composicion en curso.
    pub fn cancel_ime(&self) {
        let Some(imm) = self.st.lp.gui.imm else { return };
        // SAFETY: contexto de nuestra ventana, liberado tras usarlo.
        unsafe {
            let ctx = (imm.ImmGetContext)(self.hwnd());
            if !ctx.is_null() {
                (imm.ImmNotifyIME)(ctx, 0x15, 0, 4); // NI_COMPOSITIONSTR, CPS_CANCEL
                (imm.ImmReleaseContext)(self.hwnd(), ctx);
            }
        }
    }

    pub fn set_frame_options(&self, f: FrameOptions) {
        self.st.frame.set(f);
        self.st.apply_frame();
    }

    pub fn set_min_size(&self, w: u32, h: u32) {
        self.st.min_size.set((w, h));
    }

    pub fn is_fullscreen(&self) -> bool {
        self.st.fullscreen.get().is_some()
    }

    /// Pantalla completa en el monitor actual; al salir se restaura la posicion y el estado.
    pub fn set_fullscreen(&self, on: bool) {
        if self.st.kind != Kind::Main || on == self.is_fullscreen() {
            return;
        }
        let u = self.u();
        let hwnd = self.hwnd();
        if on {
            let mut wp = gui::WINDOWPLACEMENT { length: size_of::<gui::WINDOWPLACEMENT>() as u32, ..Default::default() };
            // SAFETY: ventana valida, estructura con su tamano.
            unsafe { (u.GetWindowPlacement)(hwnd, &mut wp) };
            // SAFETY: ventana valida.
            let style = unsafe { (u.GetWindowLongPtrW)(hwnd, GWL_STYLE) };
            self.st.saved_style.set(style);
            self.st.fullscreen.set(Some(wp));
            let (mon, _, _) = monitor_info(u, hwnd);
            // SAFETY: ventana valida.
            unsafe {
                (u.SetWindowLongPtrW)(hwnd, GWL_STYLE, style & !((WS_CAPTION | WS_THICKFRAME) as isize));
                (u.SetWindowPos)(hwnd, std::ptr::null_mut(), mon.x, mon.y, mon.width, mon.height, SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED);
            }
        } else if let Some(wp) = self.st.fullscreen.replace(None) {
            // SAFETY: ventana valida; se restauran estilo y colocacion guardados.
            unsafe {
                (u.SetWindowLongPtrW)(hwnd, GWL_STYLE, self.st.saved_style.get());
                (u.SetWindowPos)(hwnd, std::ptr::null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED);
                (u.SetWindowPlacement)(hwnd, &wp);
            }
        }
        self.st.emit_resize();
    }

    #[doc(hidden)]
    /// Solo para pruebas: entrega un mensaje de raton sintetico a esta ventana.
    pub fn simulate_mouse_move(&self, x: i32, y: i32) {
        let lp = ((y as u16 as isize) << 16) | (x as u16 as isize);
        // SAFETY: mensaje publicado a nuestra propia ventana.
        unsafe { (self.u().PostMessageW)(self.hwnd(), WM_MOUSEMOVE, 0, lp) };
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.st.unlock();
        media_panel::close(&self.st.media);
        let h = self.st.hwnd.get();
        // SAFETY: si sigue existiendo, es nuestra ventana.
        unsafe {
            if !h.is_null() && (self.u().IsWindow)(h) != 0 {
                (self.u().DestroyWindow)(h);
            }
        }
        self.st.surface.borrow_mut().take();
    }
}

impl std::fmt::Debug for Window {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Window").field("id", &self.id()).finish()
    }
}

fn new_state(el: &EventLoop, kind: Kind, frame: FrameOptions, min_size: (u32, u32), background: u32) -> Rc<WinState> {
    Rc::new(WinState {
        lp: Rc::clone(&el.shared),
        hwnd: Cell::new(std::ptr::null_mut()),
        attached: Cell::new(false),
        kind,
        hit: RefCell::new(HitTestConfig::default()),
        cursor: Cell::new(Cursor::Arrow),
        surface: RefCell::new(None),
        released: Cell::new(None),
        background: Cell::new(background),
        frame: Cell::new(frame),
        dark: Cell::new(false),
        min_size: Cell::new(min_size),
        fullscreen: Cell::new(None),
        saved_style: Cell::new(0),
        tracking: Cell::new(false),
        nc_tracking: Cell::new(false),
        nc_pressed: Cell::new(None),
        buttons_down: Cell::new(0),
        lock: Cell::new(None),
        click: RefCell::new(ClickState { button: None, time: 0, x: 0, y: 0, count: 0 }),
        high_surrogate: Cell::new(0),
        ime_area: Cell::new(None),
        redraw_requested: Cell::new(false),
        last_state: Cell::new(None),
        aspect: Cell::new(None),
        media: Default::default(),
    })
}

#[allow(clippy::too_many_arguments)]
fn create(gui: Gui, st: &Rc<WinState>, class: &str, title: &str, style: u32, ex: u32, (x, y, w, h): (i32, i32, i32, i32), owner: HWND) -> io::Result<Window> {
    let cls = class_name(class);
    let title: Vec<u16> = title.encode_utf16().filter(|&c| c != 0).chain(std::iter::once(0)).collect();
    let param = Rc::into_raw(Rc::clone(st));
    // SAFETY: clase registrada; `param` es un `Rc` que WM_NCCREATE adopta (o se libera abajo).
    let hwnd =
        unsafe { (gui.u.CreateWindowExW)(ex, cls.as_ptr(), title.as_ptr(), style, x, y, w, h, owner, std::ptr::null_mut(), module(), param.cast_mut().cast()) };
    if hwnd.is_null() {
        let e = io::Error::last_os_error();
        if !st.attached.get() {
            // SAFETY: WM_NCCREATE no adopto la referencia: se libera aqui una sola vez.
            unsafe { drop(Rc::from_raw(param)) };
        }
        return Err(e);
    }
    CREATED.fetch_add(1, Ordering::Relaxed);
    Ok(Window { st: Rc::clone(st) })
}

fn monitor_dpi(u: &User32, _m: HANDLE) -> u32 {
    // Sin shcore: el DPI de sistema es una aproximacion valida para el tamano inicial; el
    // primer WM_DPICHANGED corrige si el monitor difiere.
    // SAFETY: sin argumentos.
    unsafe { (u.GetDpiForSystem)() }
}

fn monitor_info(u: &User32, hwnd: HWND) -> (Rect, Rect, Vec<u16>) {
    // SAFETY: ventana valida o NULL (monitor primario).
    let m = unsafe { (u.MonitorFromWindow)(hwnd, if hwnd.is_null() { MONITOR_DEFAULTTOPRIMARY } else { MONITOR_DEFAULTTONEAREST }) };
    // SAFETY: estructura a cero con su tamano.
    let mut mi: gui::MONITORINFOEXW = unsafe { std::mem::zeroed() };
    mi.cbSize = size_of::<gui::MONITORINFOEXW>() as u32;
    // SAFETY: monitor valido, estructura con su tamano.
    unsafe { (u.GetMonitorInfoW)(m, &mut mi) };
    let r = |r: RECT| Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top);
    let end = mi.szDevice.iter().position(|&c| c == 0).unwrap_or(31);
    let mut dev = mi.szDevice[..end].to_vec();
    dev.push(0);
    (r(mi.rcMonitor), r(mi.rcWork), dev)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_executable_is_known_by_its_name_or_by_its_whole_path() {
        let image = Path::new(r"C:\Programas\RSmium.exe");
        assert!(is_exe(image, "rsmium.exe") && is_exe(image, r"c:\programas\rsmium.exe"));
        assert!(!is_exe(image, "mium.exe") && !is_exe(image, r"C:\otra\rsmium.exe"));
    }

    #[test]
    fn rect_ops() {
        let a = Rect::new(0, 0, 10, 10);
        assert_eq!(a.intersect(&Rect::new(5, 5, 10, 10)), Some(Rect::new(5, 5, 5, 5)));
        assert_eq!(a.intersect(&Rect::new(10, 0, 5, 5)), None);
        assert!(a.contains(9, 9) && !a.contains(10, 0));
        assert_eq!(Rect::new(i32::MAX - 1, 0, i32::MAX, 1).intersect(&a), None);
    }

    #[test]
    fn lparam_coords_are_signed() {
        let lp = ((-5i16 as u16 as isize) << 16) | (-3i16 as u16 as isize);
        assert_eq!((lo(lp), hi(lp)), (-3, -5));
    }

    /// Minimizada (sin activarla), lo que se recuerda es el tamano normal, no el icono; y si al
    /// restaurarla vuelve maximizada.
    #[test]
    fn a_minimized_window_remembers_its_normal_size() {
        let el = EventLoop::new().unwrap();
        let attrs = WindowAttributes { title: "prueba".into(), size: (200, 120), visible: false, activate: false, ..Default::default() };
        let win = Window::new(&el, &attrs).unwrap();
        let (_, work, _) = monitor_info(win.u(), win.hwnd());
        win.set_outer_rect(Rect::new(work.x + 40, work.y + 30, 600, 400));
        let normal = win.outer_rect();
        assert_eq!(win.normal_placement(), (normal, false));
        win.minimize_without_activating();
        assert_ne!(win.outer_rect(), normal);
        assert_eq!(win.normal_placement(), (normal, false));
        // Como si se hubiera minimizado estando maximizada, sin maximizarla (tomaria el foco).
        let mut wp = gui::WINDOWPLACEMENT { length: size_of::<gui::WINDOWPLACEMENT>() as u32, ..Default::default() };
        // SAFETY: ventana valida, estructura con su tamano.
        unsafe { (win.u().GetWindowPlacement)(win.hwnd(), &mut wp) };
        (wp.showCmd, wp.flags) = (SW_SHOWMINNOACTIVE as u32, WPF_RESTORETOMAXIMIZED);
        // SAFETY: ventana valida, estructura rellena.
        unsafe { (win.u().SetWindowPlacement)(win.hwnd(), &wp) };
        assert_eq!(win.normal_placement(), (normal, true));
    }

    /// La lista no se corta si desaparece la ventana por la que iba: las que quedan salen todas, una
    /// vez cada una. Antes, un navegador abierto podia faltar en ella porque otro se cerraba.
    #[test]
    fn a_window_that_goes_away_does_not_cut_the_list_short() {
        use std::sync::mpsc;
        let owners: Vec<_> = (0..3)
            .map(|_| {
                let (ready_tx, ready_rx) = mpsc::channel();
                let (close_tx, close_rx) = mpsc::channel::<()>();
                let thread = std::thread::spawn(move || {
                    let el = EventLoop::new().unwrap();
                    ready_tx.send(el.shared.msg_hwnd.get() as usize).unwrap();
                    let _ = close_rx.recv();
                });
                (ready_rx.recv().unwrap(), close_tx, thread)
            })
            .collect();
        let u = User32::get().unwrap();
        let mut owners = owners;
        let mut found = Vec::new();
        for (h, _) in loops(u, None) {
            found.push(h as usize);
            // Al llegar a la primera de las propias, desaparece: es la del `after` siguiente.
            if owners.len() == 3
                && let Some(i) = owners.iter().position(|o| o.0 == h as usize)
            {
                let (_, close, thread) = owners.remove(i);
                drop(close);
                thread.join().unwrap();
            }
        }
        assert_eq!(owners.len(), 2, "{found:?}");
        for (h, close, thread) in owners {
            assert_eq!(found.iter().filter(|f| **f == h).count(), 1, "{found:?}");
            drop(close);
            thread.join().unwrap();
        }
    }

    /// Ventana real oculta: eventos de cola, temporizador, despertador, presentacion y captura.
    /// No se muestra ni toma el foco.
    #[test]
    fn hidden_window_loop() {
        let el = EventLoop::new().unwrap();
        assert!(EventLoop::new().is_err(), "un bucle por hilo");
        let attrs = WindowAttributes { title: "prueba".into(), size: (200, 120), visible: false, activate: false, ..Default::default() };
        let win = Window::new(&el, &attrs).unwrap();
        let (w, h) = win.inner_size();
        assert!(w > 0 && h > 0);
        let px = vec![0xFF11_2233u32; (w * h) as usize];
        win.present(&Frame { width: w, height: h, stride: w as usize, pixels: &px }, &[]).unwrap();
        win.present(&Frame { width: w, height: h, stride: w as usize, pixels: &px }, &[Rect::new(1, 1, 5, 5), Rect::new(-10, -10, 5, 5)]).unwrap();
        assert!(win.present(&Frame { width: w, height: h, stride: w as usize, pixels: &px[..10] }, &[]).is_err());
        let proxy = el.proxy();
        let t = std::thread::spawn(move || {
            for _ in 0..50 {
                proxy.wake().unwrap();
            }
        });
        t.join().unwrap();
        let timer = el.set_timer(Duration::from_millis(5)).unwrap();
        let mut wakes = 0;
        let mut ticks = 0;
        let mut moves = 0;
        win.simulate_mouse_move(3, 4);
        el.run(|ev| match ev {
            Event::Wake => wakes += 1,
            Event::Timer(id) if id == timer => {
                ticks += 1;
                if ticks == 3 {
                    el.exit();
                }
            }
            Event::Window { event: WindowEvent::MouseMove { x: 3, y: 4, .. }, .. } => moves += 1,
            _ => {}
        })
        .unwrap();
        el.kill_timer(timer);
        assert_eq!(wakes, 1, "los despertares se agrupan");
        assert_eq!(moves, 1);
        assert!(ticks >= 3);
        drop(win);
        drop(el);
        assert!(EventLoop::new().is_ok());
    }

    #[test]
    fn data_sent_to_a_listening_loop_arrives_and_nothing_else_does() {
        let el = EventLoop::new().unwrap();
        let name = format!("rsm-sys.prueba.{}", std::process::id());
        let wait = Duration::from_secs(60);
        assert_eq!(send_to_loop(&name, b"nadie", wait).unwrap_err().kind(), io::ErrorKind::NotFound);
        el.listen(&name);
        let n = name.clone();
        let sender = std::thread::spawn(move || {
            send_to_loop(&n, b"hola", wait).unwrap();
            send_to_loop(&n, &[], wait).unwrap();
        });
        let mut got = Vec::new();
        el.run(|ev| {
            if let Event::Message(data) = ev {
                got.push(data);
                if got.len() == 2 {
                    el.exit();
                }
            }
        })
        .unwrap();
        sender.join().unwrap();
        assert_eq!(got, [b"hola".to_vec(), Vec::new()]);
        let long = vec![0; MAX_LOOP_MESSAGE + 1];
        assert_eq!(send_to_loop(&name, &long, wait).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        el.stop_listening();
        assert!(send_to_loop(&name, b"tarde", wait).is_err());
    }
}
