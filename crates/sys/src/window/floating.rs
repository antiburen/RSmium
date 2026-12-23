//! Ventana flotante (Picture in Picture): sin marco, sin activarse nunca (el teclado sigue donde
//! estaba), fuera de la barra de tareas y, si se pide, siempre encima. Se arrastra por cualquier
//! sitio que no sea un boton y cambia de tamano por los bordes sin perder la forma de lo que
//! ensena.

use super::*;

const HTLEFT: isize = 10;
const HTRIGHT: isize = 11;
const HTBOTTOM: isize = 15;
const HTBOTTOMLEFT: isize = 16;
const HTBOTTOMRIGHT: isize = 17;
/// `wParam` de `WM_SIZING`: el borde o la esquina que se arrastra.
const WMSZ_LEFT: usize = 1;
#[cfg(test)]
const WMSZ_RIGHT: usize = 2;
const WMSZ_TOP: usize = 3;
const WMSZ_TOPLEFT: usize = 4;
const WMSZ_TOPRIGHT: usize = 5;
const WMSZ_BOTTOM: usize = 6;
const WMSZ_BOTTOMLEFT: usize = 7;

/// El borde o la esquina en (`x`, `y`) de una ventana de `w` x `h` con bordes de `b`, o nada si
/// cae dentro.
fn edge(x: i32, y: i32, w: i32, h: i32, b: i32) -> Option<isize> {
    let (left, right, top, bottom) = (x < b, x >= w - b, y < b, y >= h - b);
    // Las esquinas, mas holgadas que los bordes: se cogen mejor.
    let (cl, cr, ct, cb) = (x < 2 * b, x >= w - 2 * b, y < 2 * b, y >= h - 2 * b);
    Some(match () {
        () if (top && cl) || (left && ct) => HTTOPLEFT,
        () if (top && cr) || (right && ct) => HTTOPRIGHT,
        () if (bottom && cl) || (left && cb) => HTBOTTOMLEFT,
        () if (bottom && cr) || (right && cb) => HTBOTTOMRIGHT,
        () if left => HTLEFT,
        () if right => HTRIGHT,
        () if top => HTTOP,
        () if bottom => HTBOTTOM,
        () => return None,
    })
}

/// Ajusta el rectangulo (izquierda, arriba, derecha, abajo) que propone el sistema al arrastrar
/// `grip` para que mantenga la forma `aspect`, sin estrecharse de `min_width`.
fn keep_aspect(r: [i32; 4], grip: usize, aspect: (u32, u32), min_width: i32) -> [i32; 4] {
    let [mut left, mut top, mut right, mut bottom] = r;
    let (aw, ah) = (i64::from(aspect.0.max(1)), i64::from(aspect.1.max(1)));
    let scaled = |v: i32, num: i64, den: i64| ((i64::from(v) * num + den / 2) / den).clamp(1, i64::from(MAX_SURFACE_SIDE)) as i32;
    // Arriba y abajo marcan el alto; lo demas, el ancho.
    let width = if grip == WMSZ_TOP || grip == WMSZ_BOTTOM { scaled(bottom - top, aw, ah) } else { right - left }.max(min_width);
    let height = scaled(width, ah, aw);
    if matches!(grip, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT) {
        left = right - width;
    } else {
        right = left + width;
    }
    if matches!(grip, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
        top = bottom - height;
    } else {
        bottom = top + height;
    }
    [left, top, right, bottom]
}

impl WinState {
    /// Los mensajes propios de la ventana flotante; `None`, los de cualquier ventana.
    pub(super) fn floating_message(&self, msg: u32, wp: usize, lp: isize) -> Option<isize> {
        match msg {
            // Sin marco: todo el rectangulo es area cliente, tambien al crearla (`wp` es 0 y
            // si no, saldria antes un tamano mas pequeno).
            WM_NCCALCSIZE => Some(0),
            WM_NCHITTEST => {
                let (x, y) = self.screen_to_client(lo(lp), hi(lp));
                let (w, h) = self.client_size();
                let border = (6 * self.dpi() as i32) / 96;
                Some(edge(x, y, w as i32, h as i32, border).unwrap_or_else(|| self.hit_area(x, y)))
            }
            WM_SIZING => {
                let aspect = self.aspect.get()?;
                if lp == 0 {
                    return None;
                }
                // SAFETY: en WM_SIZING lParam, que no es nulo, apunta al RECT propuesto, que se
                // puede cambiar.
                let r = unsafe { &mut *(lp as *mut RECT) };
                let min = (self.min_size.get().0 as i32).saturating_mul(self.dpi() as i32) / 96;
                [r.left, r.top, r.right, r.bottom] = keep_aspect([r.left, r.top, r.right, r.bottom], wp, aspect, min);
                Some(1)
            }
            _ => None,
        }
    }
}

impl Window {
    /// Ventana flotante en `rect` (pixeles de pantalla), con un ancho minimo de `min_size` (DIP).
    /// `topmost`: siempre encima de las demas. Se crea oculta; use [`show`](Self::show) con
    /// `false`.
    pub fn new_floating(el: &EventLoop, title: &str, rect: Rect, min_size: (u32, u32), topmost: bool) -> io::Result<Window> {
        let gui = el.shared.gui;
        let st = new_state(el, Kind::Floating, FrameOptions::default(), min_size, 0);
        let above = if topmost { WS_EX_TOPMOST } else { 0 };
        let win = create(
            gui,
            &st,
            CLASS_POPUP,
            title,
            WS_POPUP | WS_THICKFRAME | WS_CLIPCHILDREN,
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | above,
            (rect.x, rect.y, rect.width.max(1), rect.height.max(1)),
            std::ptr::null_mut(),
        )?;
        win.st.apply_frame();
        // Recalcular el marco con el NCCALCSIZE propio.
        // SAFETY: ventana valida.
        unsafe {
            (gui.u.SetWindowPos)(win.hwnd(), std::ptr::null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED)
        };
        Ok(win)
    }

    /// La forma (ancho, alto) que la ventana flotante mantiene al cambiar de tamano.
    pub fn set_aspect(&self, aspect: (u32, u32)) {
        self.st.aspect.set(Some(aspect));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_and_corners_resize_and_the_inside_does_not() {
        let at = |x, y| edge(x, y, 320, 180, 6);
        assert_eq!(at(160, 90), None);
        assert_eq!(at(0, 90), Some(HTLEFT));
        assert_eq!(at(319, 90), Some(HTRIGHT));
        assert_eq!(at(160, 0), Some(HTTOP));
        assert_eq!(at(160, 179), Some(HTBOTTOM));
        assert_eq!(at(0, 0), Some(HTTOPLEFT));
        assert_eq!(at(319, 8), Some(HTTOPRIGHT));
        assert_eq!(at(8, 179), Some(HTBOTTOMLEFT));
        assert_eq!(at(319, 179), Some(HTBOTTOMRIGHT));
    }

    #[test]
    fn resizing_keeps_the_shape_and_the_opposite_side() {
        let shape = (16, 9);
        // Por la derecha: el alto sigue al ancho.
        assert_eq!(keep_aspect([100, 100, 420, 200], WMSZ_RIGHT, shape, 200), [100, 100, 420, 280]);
        // Por abajo: el ancho sigue al alto.
        assert_eq!(keep_aspect([100, 100, 200, 280], WMSZ_BOTTOM, shape, 200), [100, 100, 420, 280]);
        // Por la esquina de arriba a la izquierda: no se mueven la derecha ni abajo.
        assert_eq!(keep_aspect([100, 50, 420, 280], WMSZ_TOPLEFT, shape, 200), [100, 100, 420, 280]);
        // Y por la de abajo a la izquierda, ni la derecha ni arriba.
        assert_eq!(keep_aspect([100, 100, 420, 300], WMSZ_BOTTOMLEFT, shape, 200), [100, 100, 420, 280]);
        // Nunca mas estrecha que el minimo.
        assert_eq!(keep_aspect([100, 100, 150, 200], WMSZ_RIGHT, shape, 320), [100, 100, 420, 280]);
    }
}
