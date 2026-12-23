//! Bloqueo del puntero: el cursor se oculta, no sale de la ventana y el raton se entrega como
//! movimiento relativo ([`WindowEvent::MouseMotion`]). Con la aceleracion del sistema, el cursor
//! vuelve al centro tras cada movimiento; sin ella, se lee la entrada cruda (`WM_INPUT`). La
//! ventana lo suelta sola al perder el foco.

use super::{Kind, WinState, Window, WindowEvent};
use crate::w32::gui::{POINT, RECT};
use crate::w32::{HANDLE, HWND};
use std::ffi::c_void;

const SM_CXVIRTUALSCREEN: i32 = 78;
const SM_CYVIRTUALSCREEN: i32 = 79;
const RIDEV_REMOVE: u32 = 0x1;
const RID_INPUT: u32 = 0x1000_0003;
const RIM_TYPEMOUSE: u32 = 0;
const MOUSE_MOVE_ABSOLUTE: u16 = 0x1;

#[repr(C)]
struct RawDevice {
    usage_page: u16,
    usage: u16,
    flags: u32,
    target: HWND,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawHeader {
    kind: u32,
    size: u32,
    device: HANDLE,
    wparam: usize,
}

/// `RAWMOUSE`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RawMouse {
    flags: u16,
    buttons: u32,
    raw_buttons: u32,
    x: i32,
    y: i32,
    extra: u32,
}

#[repr(C)]
struct RawInput {
    header: RawHeader,
    mouse: RawMouse,
}

/// Bloqueo en curso.
#[derive(Clone, Copy)]
pub(super) struct Lock {
    /// Sin la aceleracion del sistema.
    raw: bool,
    /// Centro del area cliente, en sus coordenadas.
    center: (i32, i32),
    /// Donde estaba el cursor: al soltarlo vuelve ahi.
    saved: (i32, i32),
    /// Ultima posicion de un raton que da coordenadas absolutas (escritorio remoto).
    last: Option<(i32, i32)>,
}

/// Movimiento que dice `m`; los ratones de posicion absoluta (en 0..65535 del escritorio
/// `screen`) se comparan con la anterior, que se guarda en `last`.
fn motion(m: &RawMouse, last: &mut Option<(i32, i32)>, screen: (i32, i32)) -> Option<(i32, i32)> {
    let delta = if m.flags & MOUSE_MOVE_ABSOLUTE == 0 {
        (m.x, m.y)
    } else {
        let scale = |v: i32, side: i32| (i64::from(v.clamp(0, 0xFFFF)) * i64::from(side.max(0)) / 0xFFFF) as i32;
        let at = (scale(m.x, screen.0), scale(m.y, screen.1));
        let before = last.replace(at)?;
        (at.0 - before.0, at.1 - before.1)
    };
    (delta != (0, 0)).then_some(delta)
}

impl WinState {
    pub(super) fn pointer_locked(&self) -> bool {
        self.lock.get().is_some()
    }

    /// Encierra el cursor y lo pone en el centro del area cliente.
    pub(super) fn apply_lock(&self) {
        let Some(mut l) = self.lock.get() else { return };
        let u = self.u();
        let (w, h) = self.client_size();
        l.center = ((w / 2) as i32, (h / 2) as i32);
        self.lock.set(Some(l));
        let mut origin = POINT { x: 0, y: 0 };
        // SAFETY: ventana valida, `origin` escribible.
        unsafe { (u.ClientToScreen)(self.hwnd(), &mut origin) };
        let (cx, cy) = (origin.x + l.center.0, origin.y + l.center.1);
        // Sin aceleracion el cursor no tiene que moverse nada.
        let area = if l.raw {
            RECT { left: cx, top: cy, right: cx + 1, bottom: cy + 1 }
        } else {
            RECT { left: origin.x, top: origin.y, right: origin.x + w as i32, bottom: origin.y + h as i32 }
        };
        // SAFETY: `area` valida durante la llamada.
        unsafe {
            (u.ClipCursor)(std::ptr::null());
            (u.SetCursorPos)(cx, cy);
            (u.ClipCursor)(&area);
        }
    }

    pub(super) fn unlock(&self) {
        let Some(l) = self.lock.take() else { return };
        let u = self.u();
        if l.raw {
            let device = RawDevice { usage_page: 1, usage: 2, flags: RIDEV_REMOVE, target: std::ptr::null_mut() };
            // SAFETY: un `RAWINPUTDEVICE` con su tamano.
            unsafe { (u.RegisterRawInputDevices)((&raw const device).cast::<c_void>(), 1, size_of::<RawDevice>() as u32) };
        }
        // SAFETY: llamadas sin punteros (o nulo, que quita el encierro).
        unsafe {
            (u.ClipCursor)(std::ptr::null());
            (u.SetCursorPos)(l.saved.0, l.saved.1);
        }
    }

    /// `WM_MOUSEMOVE` con el puntero bloqueado, en (`x`, `y`) del area cliente.
    pub(super) fn locked_move(&self, x: i32, y: i32) {
        let Some(l) = self.lock.get() else { return };
        let (dx, dy) = (x - l.center.0, y - l.center.1);
        // Sin aceleracion el movimiento llega por `WM_INPUT`.
        if l.raw || (dx, dy) == (0, 0) {
            return;
        }
        let mut p = POINT { x: l.center.0, y: l.center.1 };
        // SAFETY: ventana valida, `p` escribible.
        unsafe {
            (self.u().ClientToScreen)(self.hwnd(), &mut p);
            (self.u().SetCursorPos)(p.x, p.y);
        }
        self.emit(WindowEvent::MouseMotion { dx, dy, mods: self.mods() });
    }

    /// `WM_INPUT`: entrada cruda del raton.
    pub(super) fn raw_input(&self, handle: isize) {
        let Some(mut l) = self.lock.get().filter(|l| l.raw) else { return };
        let u = self.u();
        // SAFETY: una estructura de enteros y punteros admite todo ceros.
        let mut data: RawInput = unsafe { std::mem::zeroed() };
        let mut size = size_of::<RawInput>() as u32;
        // SAFETY: `data` tiene `size` bytes escribibles; el sistema no escribe mas.
        let read = unsafe { (u.GetRawInputData)(handle as HANDLE, RID_INPUT, (&raw mut data).cast::<c_void>(), &mut size, size_of::<RawHeader>() as u32) };
        if read as usize != size_of::<RawInput>() || data.header.kind != RIM_TYPEMOUSE {
            return;
        }
        // SAFETY: llamadas sin punteros.
        let screen = unsafe { ((u.GetSystemMetrics)(SM_CXVIRTUALSCREEN), (u.GetSystemMetrics)(SM_CYVIRTUALSCREEN)) };
        let delta = motion(&data.mouse, &mut l.last, screen);
        self.lock.set(Some(l));
        if let Some((dx, dy)) = delta {
            self.emit(WindowEvent::MouseMotion { dx, dy, mods: self.mods() });
        }
    }
}

impl Window {
    /// Bloquea el puntero en la ventana; `unadjusted`: sin la aceleracion del sistema. `false` si
    /// no puede (la ventana no esta delante).
    pub fn lock_pointer(&self, unadjusted: bool) -> bool {
        let st = &self.st;
        let u = st.u();
        // SAFETY: sin argumentos.
        if st.kind != Kind::Main || unsafe { (u.GetForegroundWindow)() } != st.hwnd() {
            return false;
        }
        st.unlock();
        let mut saved = POINT { x: 0, y: 0 };
        // SAFETY: `saved` escribible.
        unsafe { (u.GetCursorPos)(&mut saved) };
        if unadjusted {
            let device = RawDevice { usage_page: 1, usage: 2, flags: 0, target: st.hwnd() };
            // SAFETY: un `RAWINPUTDEVICE` con su tamano.
            if unsafe { (u.RegisterRawInputDevices)((&raw const device).cast::<c_void>(), 1, size_of::<RawDevice>() as u32) } == 0 {
                return false;
            }
        }
        st.lock.set(Some(Lock { raw: unadjusted, center: (0, 0), saved: (saved.x, saved.y), last: None }));
        st.apply_lock();
        // SAFETY: cursor nulo: ninguno.
        unsafe { (u.SetCursor)(std::ptr::null_mut()) };
        true
    }

    /// Suelta el puntero; sin bloqueo no hace nada.
    pub fn unlock_pointer(&self) {
        self.st.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_mouse_reports_become_motion() {
        let mut last = None;
        let relative = |x, y| RawMouse { x, y, ..RawMouse::default() };
        assert_eq!(motion(&relative(3, -4), &mut last, (1920, 1080)), Some((3, -4)));
        assert_eq!(motion(&relative(0, 0), &mut last, (1920, 1080)), None);
        let absolute = |x, y| RawMouse { flags: MOUSE_MOVE_ABSOLUTE, x, y, ..RawMouse::default() };
        // La primera posicion absoluta solo fija de donde se parte.
        assert_eq!(motion(&absolute(0, 0), &mut last, (1920, 1080)), None);
        assert_eq!(motion(&absolute(0xFFFF, 0x8000), &mut last, (1920, 1080)), Some((1920, 540)));
        assert_eq!(motion(&absolute(-5, 200_000), &mut last, (1920, 1080)), Some((-1920, 540)));
        assert_eq!(size_of::<RawInput>(), size_of::<RawHeader>() + 24);
    }
}
