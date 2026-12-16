//! Lo que el motor pide al proceso que lo aloja y los tipos con los que se comunican.
//!
//! Todo es asincrono: las respuestas llegan por los metodos de [`crate::Page`] con el
//! identificador devuelto. El anfitrion decide la politica (iniciador, cookies, origenes
//! permitidos); el motor solo describe lo que la pagina pide.
//!
//! Coordenadas: pixeles fisicos de la pagina, con la escala del dispositivo incluida.

use rsm_gfx::{DisplayList, IRect};
use rsm_text::FontDb;
use std::sync::Arc;

pub type RequestId = u32;

/// Despierta al hilo del motor desde otro hilo; provoca una llamada a [`crate::Page::tick`].
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Parametros de creacion de una pagina.
pub struct PageOptions {
    pub fonts: Arc<FontDb>,
    pub width: u32,
    pub height: u32,
    /// Pixeles fisicos por px CSS con zoom 1.
    pub scale: f32,
    pub zoom: f32,
    pub visible: bool,
    pub dark: bool,
    pub reduced_motion: bool,
    pub waker: Waker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Style,
    Image,
    Font,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestMode {
    NoCors,
    Cors,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Credentials {
    Omit,
    SameOrigin,
    Include,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferrerPolicy {
    NoReferrer,
    NoReferrerWhenDowngrade,
    SameOrigin,
    Origin,
    StrictOrigin,
    OriginWhenCrossOrigin,
    StrictOriginWhenCrossOrigin,
    UnsafeUrl,
}

impl ReferrerPolicy {
    /// Valor de una cabecera o atributo: vale la ultima politica conocida de la lista.
    pub fn parse(s: &str) -> Option<ReferrerPolicy> {
        use ReferrerPolicy as R;
        let one = |s: &str| {
            Some(match s.trim().to_ascii_lowercase().as_str() {
                "no-referrer" | "never" => R::NoReferrer,
                "no-referrer-when-downgrade" => R::NoReferrerWhenDowngrade,
                "same-origin" => R::SameOrigin,
                "origin" => R::Origin,
                "strict-origin" => R::StrictOrigin,
                "origin-when-cross-origin" | "origin-when-crossorigin" => R::OriginWhenCrossOrigin,
                "strict-origin-when-cross-origin" | "default" => R::StrictOriginWhenCrossOrigin,
                "unsafe-url" | "always" => R::UnsafeUrl,
                _ => return None,
            })
        };
        s.split(',').filter_map(one).next_back()
    }
}

/// Peticion GET de un subrecurso.
#[derive(Debug, Clone)]
pub struct FetchRequest {
    pub url: String,
    pub destination: Destination,
    pub mode: RequestMode,
    pub credentials: Credentials,
    /// `None`: la politica por defecto.
    pub referrer_policy: Option<ReferrerPolicy>,
}

/// Cabecera de una respuesta. Las opacas llegan con `url` vacia y estado 0.
#[derive(Debug, Clone, Default)]
pub struct ResponseHead {
    pub url: String,
    pub status: u16,
    pub content_type: String,
    pub headers: Vec<(String, String)>,
    pub opaque: bool,
}

impl ResponseHead {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|h| h.0.eq_ignore_ascii_case(name)).map(|h| h.1.as_str())
    }
    pub fn ok(&self) -> bool {
        self.opaque || (200..300).contains(&self.status)
    }
    /// Tipo MIME en minusculas, sin parametros.
    pub fn mime(&self) -> String {
        self.content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
    }
    pub fn charset(&self) -> Option<String> {
        self.content_type.split(';').skip(1).find_map(|p| {
            let (k, v) = p.split_once('=')?;
            let v = v.trim().trim_matches(['"', '\'']).trim();
            (k.trim().eq_ignore_ascii_case("charset") && !v.is_empty()).then(|| v.to_string())
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    CurrentTab,
    ForegroundTab,
    BackgroundTab,
    NewWindow,
}

#[derive(Debug, Clone)]
pub struct NavigationRequest {
    pub url: String,
    /// `GET` o `POST`.
    pub method: &'static str,
    pub body: Option<Vec<u8>>,
    pub content_type: Option<String>,
    pub disposition: Disposition,
    pub user_gesture: bool,
    pub replace: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadState {
    Started,
    /// El arbol esta completo; pueden faltar recursos.
    Interactive,
    Complete,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EditFlags {
    pub undo: bool,
    pub redo: bool,
    pub cut: bool,
    pub copy: bool,
    pub paste: bool,
    pub delete: bool,
    pub select_all: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ContextMenu {
    pub x: i32,
    pub y: i32,
    pub link_url: Option<String>,
    pub link_text: String,
    pub image_url: Option<String>,
    pub selection: String,
    pub editable: bool,
    pub flags: EditFlags,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Other,
}

/// Teclas con significado propio para el motor. El texto llega aparte, con
/// [`InputEvent::Text`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Tab,
    Enter,
    Escape,
    Space,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    F4,
    Other,
}

#[derive(Debug, Clone)]
pub enum InputEvent {
    /// `left` indica si el boton izquierdo sigue pulsado.
    MouseMove { x: i32, y: i32, left: bool, mods: Modifiers },
    MouseDown { button: MouseButton, x: i32, y: i32, clicks: u8, mods: Modifiers },
    MouseUp { button: MouseButton, x: i32, y: i32, mods: Modifiers },
    MouseLeave,
    /// Muescas; positivo hacia arriba y hacia la izquierda.
    Wheel { x: i32, y: i32, dx: f32, dy: f32, precise: bool, mods: Modifiers },
    KeyDown { key: Key, mods: Modifiers },
    KeyUp { key: Key, mods: Modifiers },
    Text(String),
    ImePreedit { text: String, cursor: Option<usize> },
    ImeCommit(String),
    ImeEnd,
    Focus(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditCommand {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Delete,
    SelectAll,
    Unselect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopFind {
    Clear,
    KeepSelection,
    Activate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashAlg {
    Sha256,
    Sha384,
    Sha512,
}

/// Resultado de pintar.
pub struct Painted {
    pub list: Arc<DisplayList>,
    /// Desplazamiento (dx, dy, zona) que se aplica a los pixeles anteriores antes de pintar.
    pub scroll: Option<(i32, i32, IRect)>,
}

/// Servicios del proceso para una pagina.
pub trait Host {
    fn fetch(&mut self, req: FetchRequest) -> RequestId;
    fn cancel_fetch(&mut self, id: RequestId);
    fn set_title(&mut self, title: &str);
    /// Icono RGBA no premultiplicado, de 64x64 como mucho.
    fn set_favicon(&mut self, width: u32, height: u32, rgba: Vec<u8>);
    fn set_cursor(&mut self, cursor: Cursor);
    fn set_hover_link(&mut self, url: Option<&str>);
    fn navigate(&mut self, req: NavigationRequest);
    fn context_menu(&mut self, menu: ContextMenu);
    fn load_state(&mut self, state: LoadState, progress: f32);
    fn find_result(&mut self, find_id: u32, matches: u32, active: u32);
    fn warn(&mut self, message: &str, source: &str);
    fn clipboard_write(&mut self, command_id: u32, text: &str);
    fn same_document_navigation(&mut self, url: &str, replace: bool);
    /// El foco esta en un campo editable, con el cursor en `caret`.
    fn text_input_state(&mut self, editable: bool, caret: IRect);
    /// Zona que hay que repintar; `None` es toda la pagina.
    fn invalidate(&mut self, rect: Option<IRect>);
    /// Pide una llamada a `tick` en el proximo fotograma, si la pagina esta visible.
    fn request_frame(&mut self);
    /// Resumen criptografico para comprobar `integrity`; `None` si no esta disponible.
    fn digest(&mut self, alg: HashAlg, data: &[u8]) -> Option<Vec<u8>>;
}
