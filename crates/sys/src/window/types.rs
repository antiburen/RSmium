//! Tipos publicos de ventanas y eventos.

use std::path::PathBuf;
use std::time::Duration;

/// Rectangulo en pixeles fisicos.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect { x, y, width, height }
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x.saturating_add(self.width) && y < self.y.saturating_add(self.height)
    }
    /// Interseccion; `None` si es vacia.
    pub fn intersect(&self, o: &Rect) -> Option<Rect> {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = self.x.saturating_add(self.width).min(o.x.saturating_add(o.width));
        let y1 = self.y.saturating_add(self.height).min(o.y.saturating_add(o.height));
        if x1 > x0 && y1 > y0 { Some(Rect::new(x0, y0, x1 - x0, y1 - y0)) } else { None }
    }
}

/// Imagen BGRA: cada `u32` es `0xAARRGGBB` (bytes B, G, R, A en memoria).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

/// Marco de pixeles a presentar. `stride` en pixeles.
#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    /// BGRA premultiplicado; alfa 0 deja ver el fondo Mica si esta activo.
    pub pixels: &'a [u32],
}

/// Lado maximo de una ventana o imagen presentada.
pub const MAX_SURFACE_SIDE: u32 = 16_384;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowId(pub(crate) usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TimerId(pub(crate) usize);

/// Fondo de sistema bajo el contenido transparente (Windows 11).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backdrop {
    #[default]
    None,
    Mica,
    MicaAlt,
    Acrylic,
}

/// Aspecto del marco propio.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameOptions {
    pub backdrop: Backdrop,
    /// `None`: sigue el tema del sistema.
    pub dark: Option<bool>,
    /// Color del titulo del sistema (0xRRGGBB) para lo que DWM aun dibuje (Windows 11).
    pub caption_color: Option<u32>,
    /// Color del borde de 1 px (0xRRGGBB, Windows 11).
    pub border_color: Option<u32>,
}

/// Atributos de una ventana de nivel superior.
#[derive(Clone, Debug)]
pub struct WindowAttributes {
    pub title: String,
    /// Tamano del area visible en DIP (se escala con el DPI del monitor).
    pub size: (u32, u32),
    /// Posicion en pixeles de pantalla; `None` la elige el sistema.
    pub position: Option<(i32, i32)>,
    pub min_size: (u32, u32),
    pub frame: FrameOptions,
    pub visible: bool,
    /// Si mostrarla debe activarla (quitar el foco a otra aplicacion).
    pub activate: bool,
    pub accept_files: bool,
    /// Color de relleno (0xRRGGBB) mientras no se presenta contenido.
    pub background: u32,
}

impl Default for WindowAttributes {
    fn default() -> Self {
        WindowAttributes {
            title: String::new(),
            size: (1024, 720),
            position: None,
            min_size: (320, 200),
            frame: FrameOptions::default(),
            visible: true,
            activate: true,
            accept_files: false,
            background: 0x20_20_20,
        }
    }
}

/// Zona de la ventana bajo el puntero segun la prueba de impacto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitArea {
    Client,
    /// Arrastrable; doble clic maximiza; clic derecho abre el menu del sistema.
    Caption,
    Minimize,
    /// Boton maximizar: en Windows 11 muestra Snap Layouts al pasar por encima.
    Maximize,
    Close,
    /// Borde de redimension (solo informativo en eventos).
    Border,
}

/// Prueba de impacto del marco propio, en pixeles fisicos del area cliente.
#[derive(Clone, Debug, Default)]
pub struct HitTestConfig {
    /// Alto de la barra de titulo: lo que no cubra una region es `Caption`.
    pub caption_height: i32,
    /// Regiones evaluadas en orden (pestanas, botones...). Maximo [`MAX_HIT_REGIONS`].
    pub regions: Vec<(Rect, HitArea)>,
}

pub const MAX_HIT_REGIONS: usize = 256;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Arrow,
    Text,
    Hand,
    Wait,
    Progress,
    Crosshair,
    Move,
    ResizeNS,
    ResizeEW,
    ResizeNWSE,
    ResizeNESW,
    NotAllowed,
    Help,
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub win: bool,
}

/// Teclas virtuales mas usadas (letras y digitos son su codigo ASCII en mayuscula).
pub mod vk {
    pub const BACK: u16 = 0x08;
    pub const TAB: u16 = 0x09;
    pub const RETURN: u16 = 0x0D;
    pub const SHIFT: u16 = 0x10;
    pub const CONTROL: u16 = 0x11;
    pub const MENU: u16 = 0x12;
    pub const ESCAPE: u16 = 0x1B;
    pub const SPACE: u16 = 0x20;
    pub const PAGE_UP: u16 = 0x21;
    pub const PAGE_DOWN: u16 = 0x22;
    pub const END: u16 = 0x23;
    pub const HOME: u16 = 0x24;
    pub const LEFT: u16 = 0x25;
    pub const UP: u16 = 0x26;
    pub const RIGHT: u16 = 0x27;
    pub const DOWN: u16 = 0x28;
    pub const INSERT: u16 = 0x2D;
    pub const DELETE: u16 = 0x2E;
    pub const LWIN: u16 = 0x5B;
    pub const RWIN: u16 = 0x5C;
    pub const F1: u16 = 0x70;
    pub const F11: u16 = 0x7A;
    pub const F12: u16 = 0x7B;
}

/// Pulsacion de tecla.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    /// Tecla virtual (ver [`vk`]).
    pub key: u16,
    /// Codigo de exploracion (posicion fisica).
    pub scancode: u16,
    pub extended: bool,
    pub pressed: bool,
    pub repeat: bool,
    pub mods: Modifiers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeState {
    Normal,
    Minimized,
    Maximized,
    Fullscreen,
}

/// Evento de una ventana. Coordenadas en pixeles fisicos del area cliente.
#[derive(Clone, Debug, PartialEq)]
pub enum WindowEvent {
    CloseRequested,
    Resized {
        width: u32,
        height: u32,
        state: SizeState,
    },
    Moved {
        x: i32,
        y: i32,
    },
    /// Cambio de DPI (96 = 100 %). Le sigue un `Resized`.
    ScaleChanged {
        dpi: u32,
    },
    ThemeChanged {
        dark: bool,
    },
    Focused(bool),
    Activated(bool),
    /// Empieza/termina un arrastre o redimension interactivo (bucle modal del sistema).
    MoveSizeStarted,
    MoveSizeEnded,
    /// Hay que presentar de nuevo (tamano distinto o `request_redraw`).
    RedrawRequested,
    MouseMove {
        x: i32,
        y: i32,
        area: HitArea,
        mods: Modifiers,
    },
    MouseLeave,
    /// Con el puntero bloqueado ([`super::Window::lock_pointer`]): cuanto se movio, en pixeles.
    MouseMotion {
        dx: i32,
        dy: i32,
        mods: Modifiers,
    },
    MouseDown {
        button: MouseButton,
        x: i32,
        y: i32,
        area: HitArea,
        clicks: u32,
        mods: Modifiers,
    },
    MouseUp {
        button: MouseButton,
        x: i32,
        y: i32,
        area: HitArea,
        mods: Modifiers,
    },
    /// Rueda en muescas (1.0 = una muesca; fracciones en ruedas de alta resolucion y
    /// touchpads de precision). `precise`: el dispositivo envia deltas finos.
    /// El pellizco del touchpad llega como rueda con `ctrl`.
    Wheel {
        x: i32,
        y: i32,
        delta_x: f32,
        delta_y: f32,
        precise: bool,
        mods: Modifiers,
    },
    Key(KeyEvent),
    /// Texto escrito (sin caracteres de control).
    Text(String),
    ImeStart,
    /// Composicion en curso; `cursor` en bytes UTF-8 dentro de `text`.
    ImePreedit {
        text: String,
        cursor: Option<usize>,
    },
    ImeCommit(String),
    ImeEnd,
    DroppedFiles {
        paths: Vec<PathBuf>,
        x: i32,
        y: i32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Window {
        id: WindowId,
        event: WindowEvent,
    },
    Timer(TimerId),
    /// Despertado desde otro hilo con [`super::EventLoopProxy::wake`].
    Wake,
    /// Datos que envio otro proceso del usuario con [`super::send_to_loop`] a un bucle que
    /// escucha ([`super::EventLoop::listen`]). Vienen de fuera: se validan antes de usarlos.
    Message(Vec<u8>),
}

/// Intervalo minimo de temporizador.
pub const MIN_TIMER: Duration = Duration::from_millis(1);
