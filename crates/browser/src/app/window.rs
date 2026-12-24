//! Ventana del navegador: disposicion, foco, entrada y estado de la interfaz.

use super::Shared;
use super::cmd::{self, Cmd, MenuItem, PageAction};
use super::omnibox::{self, Omnibox, SugKind};
use super::tab::{Internal, Tab, View};
use crate::ui::edit::TextEdit;
use crate::ui::{contains, theme, theme::Theme};
use rsm_gfx::Rect;
use rsm_net::cookies::SiteRule;
use rsm_protocol::{InputEvent, Modifiers, MouseButton as PB};
use rsm_sys::window::{Cursor, HitArea, HitTestConfig, KeyEvent, MouseButton, Rect as SRect, SizeState, Window, WindowEvent, vk};
use std::time::{Duration, Instant};

use crate::page_fullscreen::PageFullscreen;
use crate::page_pointer::PageLock;

pub const STRIP_H: f32 = 42.0;
pub const TAB_TOP: f32 = 8.0;
pub const TOOLBAR_H: f32 = 46.0;
pub const BOOKMARKS_H: f32 = 32.0;
pub const CAPTION_W: f32 = 46.0;
pub const CAPTION_H: f32 = 34.0;
pub const TAB_MAX_W: f32 = 240.0;
pub const TAB_MIN_W: f32 = 40.0;
pub const PINNED_W: f32 = 48.0;
pub const TAB_START: f32 = 8.0;
pub const NEWTAB_W: f32 = 36.0;
pub const BTN: f32 = 34.0;
pub const INCOGNITO_W: f32 = 104.0;

/// Zona de impacto de la interfaz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Tab(usize),
    TabClose(usize),
    /// Indicador de sonido: un clic silencia la pestana.
    TabSound(usize),
    NewTab,
    Back,
    Forward,
    Reload,
    Home,
    Omnibox,
    SiteInfo,
    Star,
    Zoom,
    Popup,
    /// Indicador de cookies de terceros en el omnibox.
    ThirdParty,
    /// El indicador de captura en el omnibox.
    Recording,
    Downloads,
    AppMenu,
    Bookmark(usize),
    Content,
    /// El boton de la barra de los ajustes sin leer.
    RetrySettings,
    FindField,
    FindPrev,
    FindNext,
    FindClose,
    MenuItem(usize),
    ZoomOut,
    ZoomIn,
    ZoomFull,
    Suggestion(usize),
    Page(usize),
    PageField,
    /// El campo del sitio de las reglas de cookies.
    SiteField,
    DialogOk,
    DialogCancel,
    DialogField,
    DialogMute,
    PermAllow,
    PermBlock,
    /// Pregunta de descargas automaticas: permitir o bloquear.
    DownloadsAllow,
    DownloadsBlock,
    HangKill,
    HangWait,
    BubbleClose,
    BubbleAction(usize),
    /// Fila de la lista de autorrelleno.
    Autofill(usize),
    /// Boton de la burbuja de contrasenas.
    PwBubble(u8),
    /// Fondo de una burbuja o menu (absorbe el clic).
    Overlay,
}

/// Elementos que reciben el foco con el teclado en la barra de herramientas.
pub const TOOLBAR_ORDER: [Hit; 8] = [Hit::Back, Hit::Forward, Hit::Reload, Hit::Home, Hit::SiteInfo, Hit::Star, Hit::Downloads, Hit::AppMenu];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Content,
    Omnibox,
    Find,
    Toolbar(usize),
    /// Un boton de la pregunta de permiso o de descargas: 0 bloquear, 1 permitir.
    Question(u8),
    Dialog,
    PageField,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MenuKind {
    App,
    /// El del indicador de captura.
    Recording,
    Tab,
    Page,
    History,
}

/// El boton de atras o adelante apretado: su menu sale si se mantiene (como en Chrome, medio
/// segundo) o si se arrastra hacia abajo.
#[derive(Clone, Copy, Debug)]
pub struct HistoryPress {
    forward: bool,
    since: Instant,
    y: f32,
}

const HISTORY_PRESS: Duration = Duration::from_millis(500);
const HISTORY_DRAG: f32 = 8.0;

#[derive(Clone, Debug)]
pub struct Menu {
    pub kind: MenuKind,
    pub items: Vec<MenuItem>,
    pub x: f32,
    pub y: f32,
    pub selected: Option<usize>,
}

#[derive(Clone, Debug)]
pub enum Overlay {
    Menu(Menu),
    SiteInfo,
    /// Burbuja del indicador de cookies de terceros.
    ThirdParty,
    /// Burbuja del zoom de la pestana.
    Zoom,
    Downloads,
    BookmarkAdded(bool),
}

pub struct TabDrag {
    pub index: usize,
    pub start_x: f32,
    pub grab_dx: f32,
    pub x: f32,
    pub moved: bool,
}

#[derive(Default)]
pub struct FindBar {
    pub open: bool,
    pub edit: TextEdit,
}

/// Estado de las paginas internas propio de la ventana.
#[derive(Default)]
pub struct PageUi {
    pub search: TextEdit,
    pub advanced: bool,
    pub clear_range: u8,
    /// Bits: 1 historial, 2 cookies, 4 cache, 8 descargas.
    pub clear_flags: u8,
    /// Campos del formulario en edicion de una pagina interna (contrasena o direccion).
    pub form: Vec<TextEdit>,
    pub form_field: usize,
    /// Campo del sitio al que poner una regla de cookies, en los ajustes, y si es el que recibe
    /// el teclado.
    pub site: TextEdit,
    pub on_site: bool,
}

impl PageUi {
    /// Campo que recibe el teclado: el del formulario en edicion o la busqueda.
    pub fn field(&mut self) -> &mut TextEdit {
        let i = self.form_field;
        match self.form.get_mut(i) {
            Some(e) => e,
            None if self.on_site => &mut self.site,
            None => &mut self.search,
        }
    }
}

/// Disposicion calculada en DIP.
#[derive(Default, Clone)]
pub struct Layout {
    pub w: f32,
    pub h: f32,
    pub strip: Rect,
    pub toolbar: Rect,
    pub bookmarks: Option<Rect>,
    /// La barra de aviso (ver `notice`).
    pub notice: Option<Rect>,
    pub content: Rect,
    /// Contenido en pixeles fisicos (x, y, ancho, alto).
    pub content_px: (i32, i32, u32, u32),
    pub tabs: Vec<Rect>,
    pub new_tab: Rect,
    pub caption: [Rect; 3],
    pub back: Rect,
    pub forward: Rect,
    pub reload: Rect,
    pub home: Option<Rect>,
    pub omnibox: Rect,
    pub site: Rect,
    pub star: Rect,
    pub zoom: Option<Rect>,
    pub popup: Option<Rect>,
    pub third_party: Option<Rect>,
    pub location: Option<Rect>,
    pub recording: Option<Rect>,
    pub downloads: Option<Rect>,
    pub menu: Rect,
    pub find: Option<Rect>,
    pub fullscreen: bool,
}

pub struct BrowserWindow {
    pub win: Window,
    /// Presentacion por el proceso de GPU; sin ella, GDI.
    pub gpu: Option<crate::host::gpu::GpuWindow>,
    /// Ultima vez que se intento crear `gpu` (epoca del proceso de GPU).
    pub gpu_epoch: Option<u32>,
    /// Superficie pedida y aun sin respuesta (mientras, GDI).
    pub gpu_pending: Option<crate::host::gpu::GpuPending>,
    /// Tras un fallo de esta ventana, cuando volver a intentarlo.
    pub gpu_retry: Option<Instant>,
    /// Solo cambio un fotograma de video que compone el proceso de GPU: se presenta sin pintar.
    pub gpu_video_dirty: bool,
    /// Videos (por reproductor) y lienzos WebGL (por contexto del proceso de GPU, con el bit 32)
    /// que compuso la GPU en el ultimo pintado y donde (para repintar su caja entera si cambia).
    pub gpu_video_boxes: Vec<(u64, SRect)>,
    pub incognito: bool,
    /// No se saben los ajustes: se avisa en una barra.
    pub settings_notice: bool,
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub w: u32,
    pub h: u32,
    pub scale: f32,
    pub focused: bool,
    /// Turno en que fue la usada por ultima vez (ver `dialogs`).
    pub(crate) focus_seq: u64,
    pub maximized: bool,
    pub damage: Vec<SRect>,
    pub full_damage: bool,
    /// Zonas que cambiaron en la pagina, en pixeles de la ventana.
    pub page_damage: Vec<SRect>,
    /// Lo que la interfaz dibujo encima de la pagina la ultima vez.
    pub overlays: Vec<SRect>,
    pub hits: Vec<(Rect, Hit)>,
    pub hover: Option<Hit>,
    pub caption_hover: Option<HitArea>,
    pub pressed: Option<Hit>,
    pub(crate) history_press: Option<HistoryPress>,
    /// La pregunta pintada: solo se contesta la que ya se ha podido leer.
    pub(crate) question: crate::question_guard::QuestionGuard,
    pub mouse: (f32, f32),
    pub focus: Focus,
    pub omni: Omnibox,
    pub find: FindBar,
    pub overlay: Option<Overlay>,
    /// Indicador de cookies de terceros del sitio de la pestana activa: `Some(true)` si tiene
    /// excepcion, `Some(false)` si alguna se bloqueo, `None` si no hay nada que mostrar.
    pub third_party: Option<bool>,
    /// Las pestanas cuyo indicador de captura se acaba de pintar (ver `recording`).
    pub(crate) recording_painted: std::cell::RefCell<Vec<u64>>,
    pub drag: Option<TabDrag>,
    pub page_actions: Vec<PageAction>,
    pub page_ui: PageUi,
    pub layout: Layout,
    pub frozen_tab_w: Option<f32>,
    pub content_buttons: u8,
    pub cursor: Cursor,
    pub dark: bool,
    pub last_paint: Option<Instant>,
    pub minimized: bool,
    /// Recien restaurada: hasta que la pagina vuelva a pintar (con tope) se deja lo que habia.
    pub restoring: Option<Instant>,
    /// Elemento de una pagina interna con el foco del teclado.
    pub page_focus: Option<usize>,
    /// Una pagina ocupa toda la ventana (`requestFullscreen`).
    pub page_fullscreen: Option<PageFullscreen>,
    pub page_lock: Option<PageLock>,
    pub lock_memory: crate::page_pointer::LockMemory,
    /// La pulsacion de Escape que la termino: su soltado tampoco llega a la pagina.
    pub(crate) swallow_escape: bool,
}

pub fn px_rect(r: Rect, s: f32) -> SRect {
    let x0 = (r.x * s).floor() as i32;
    let y0 = (r.y * s).floor() as i32;
    let x1 = (r.right() * s).ceil() as i32;
    let y1 = (r.bottom() * s).ceil() as i32;
    SRect::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
}

pub(crate) fn mods(m: rsm_sys::window::Modifiers) -> Modifiers {
    Modifiers { shift: m.shift, ctrl: m.ctrl, alt: m.alt, meta: m.win }
}

fn button(b: MouseButton) -> PB {
    match b {
        MouseButton::Left => PB::Left,
        MouseButton::Right => PB::Right,
        MouseButton::Middle => PB::Middle,
        MouseButton::Back => PB::Back,
        MouseButton::Forward => PB::Forward,
    }
}

impl BrowserWindow {
    pub fn new(win: Window, incognito: bool, scale: f32, dark: bool) -> BrowserWindow {
        let (w, h) = win.inner_size();
        BrowserWindow {
            win,
            incognito,
            settings_notice: false,
            tabs: Vec::new(),
            active: 0,
            w,
            h,
            scale,
            focused: true,
            focus_seq: crate::dialogs::next_focus(),
            maximized: false,
            page_damage: Vec::new(),
            overlays: Vec::new(),
            damage: Vec::new(),
            full_damage: true,
            hits: Vec::new(),
            hover: None,
            caption_hover: None,
            pressed: None,
            history_press: None,
            question: Default::default(),
            mouse: (-1.0, -1.0),
            focus: Focus::Content,
            omni: Omnibox::default(),
            find: FindBar::default(),
            overlay: None,
            drag: None,
            page_actions: Vec::new(),
            page_ui: PageUi { clear_range: 4, clear_flags: 1 | 2 | 4, ..PageUi::default() },
            third_party: None,
            recording_painted: Default::default(),
            layout: Layout::default(),
            frozen_tab_w: None,
            content_buttons: 0,
            cursor: Cursor::Arrow,
            dark,
            last_paint: None,
            minimized: false,
            restoring: None,
            gpu: None,
            gpu_epoch: None,
            gpu_pending: None,
            gpu_retry: None,
            gpu_video_dirty: false,
            gpu_video_boxes: Vec::new(),
            page_focus: None,
            page_fullscreen: None,
            page_lock: None,
            lock_memory: Default::default(),
            swallow_escape: false,
        }
    }

    pub fn theme(&self) -> &'static Theme {
        if self.incognito {
            &theme::INCOGNITO
        } else if self.dark {
            &theme::DARK
        } else {
            &theme::LIGHT
        }
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active.min(self.tabs.len().saturating_sub(1))]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        let i = self.active.min(self.tabs.len().saturating_sub(1));
        &mut self.tabs[i]
    }

    pub fn redraw(&mut self) {
        self.full_damage = true;
        self.win.request_redraw();
    }

    /// Dano en pixeles fisicos.
    pub fn damage_px(&mut self, r: SRect) {
        if !self.full_damage {
            self.damage.push(r);
            if self.damage.len() > 32 {
                self.full_damage = true;
            }
        }
        self.win.request_redraw();
    }

    /// La pagina tiene un fotograma nuevo: basta con copiar esas zonas.
    pub fn damage_page(&mut self, zones: impl IntoIterator<Item = SRect>) {
        // Un video avisa en cada fotograma de la misma zona: sin esto, si la ventana tarda en
        // pintar, se compondria varias veces lo mismo.
        let inside = |a: &SRect, b: &SRect| b.x <= a.x && b.y <= a.y && a.x + a.width <= b.x + b.width && a.y + a.height <= b.y + b.height;
        for z in zones {
            if !self.page_damage.iter().any(|r| inside(&z, r)) {
                self.page_damage.retain(|r| !inside(r, &z));
                self.page_damage.push(z);
            }
        }
        self.win.request_redraw();
    }

    /// Dano en DIP.
    pub fn damage(&mut self, r: Rect) {
        let p = px_rect(r, self.scale);
        self.damage_px(p);
    }

    pub fn damage_strip(&mut self) {
        let r = Rect::new(0.0, 0.0, self.layout.w, STRIP_H + TOOLBAR_H);
        self.damage(r);
    }

    /// Calcula la disposicion. `bookmarks_bar` segun los ajustes.
    pub fn compute_layout(&mut self, bookmarks_bar: bool, home_button: bool, has_downloads: bool) {
        let s = self.scale;
        let (w, h) = (self.w as f32 / s, self.h as f32 / s);
        let fullscreen = self.win.is_fullscreen() || self.page_fullscreen.is_some();
        let mut l = Layout { w, h, fullscreen, ..Layout::default() };
        let tab_internal_ntp = self.tabs.get(self.active).is_some_and(|t| t.is_internal() == Some(Internal::NewTab));
        let show_bm = (bookmarks_bar || tab_internal_ntp) && !fullscreen;
        let top = if fullscreen { 0.0 } else { STRIP_H + TOOLBAR_H };
        l.strip = Rect::new(0.0, 0.0, w, STRIP_H);
        l.toolbar = Rect::new(0.0, STRIP_H, w, TOOLBAR_H);
        let mut ctop = top;
        if show_bm {
            l.bookmarks = Some(Rect::new(0.0, top, w, BOOKMARKS_H));
            ctop += BOOKMARKS_H;
        }
        if self.settings_notice && !fullscreen {
            l.notice = Some(Rect::new(0.0, ctop, w, crate::notice::HEIGHT));
            ctop += crate::notice::HEIGHT;
        }
        // Contenido alineado a pixeles fisicos.
        let cy = (ctop * s).round() as i32;
        let ch = (self.h as i32 - cy).max(1) as u32;
        l.content_px = (0, cy, self.w.max(1), ch);
        l.content = Rect::new(0.0, cy as f32 / s, self.w as f32 / s, ch as f32 / s);
        // Botones del marco.
        for (i, r) in l.caption.iter_mut().enumerate() {
            *r = Rect::new(w - CAPTION_W * (3 - i) as f32, 0.0, CAPTION_W, CAPTION_H);
        }
        // Pestanas.
        let right_reserved = CAPTION_W * 3.0 + if self.incognito { INCOGNITO_W } else { 8.0 };
        let avail = (w - TAB_START - right_reserved - NEWTAB_W).max(60.0);
        let pinned = self.tabs.iter().filter(|t| t.pinned).count();
        let normal = self.tabs.len() - pinned;
        let rest = (avail - pinned as f32 * PINNED_W).max(0.0);
        let mut tw = if normal > 0 { (rest / normal as f32).clamp(TAB_MIN_W, TAB_MAX_W) } else { TAB_MAX_W };
        if let Some(f) = self.frozen_tab_w {
            tw = f.min(tw.max(f));
        }
        let mut x = TAB_START;
        for t in &self.tabs {
            let ww = if t.pinned { PINNED_W } else { tw };
            l.tabs.push(Rect::new(x, TAB_TOP, ww, STRIP_H - TAB_TOP));
            x += ww;
        }
        l.new_tab = Rect::new(x + 4.0, TAB_TOP + 3.0, 28.0, 28.0);
        // Barra de herramientas.
        let ty = STRIP_H + (TOOLBAR_H - BTN) / 2.0;
        let mut bx = 6.0;
        let mut next = || {
            let r = Rect::new(bx, ty, BTN, BTN);
            bx += BTN + 2.0;
            r
        };
        l.back = next();
        l.forward = next();
        l.reload = next();
        if home_button {
            l.home = Some(next());
        }
        let mut rx = w - 6.0 - BTN;
        l.menu = Rect::new(rx, ty, BTN, BTN);
        if has_downloads {
            rx -= BTN + 2.0;
            l.downloads = Some(Rect::new(rx, ty, BTN, BTN));
        }
        let ox = bx + 4.0;
        let oy = STRIP_H + (TOOLBAR_H - 36.0) / 2.0;
        l.omnibox = Rect::new(ox, oy, (rx - 8.0 - ox).max(80.0), 36.0);
        l.site = Rect::new(ox + 4.0, oy + 4.0, 28.0, 28.0);
        l.star = Rect::new(l.omnibox.right() - 32.0, oy + 4.0, 28.0, 28.0);
        let mut ix = l.star.x;
        let t = self.tabs.get(self.active);
        if t.is_some_and(|t| (t.zoom - 1.0).abs() > 0.001) {
            ix -= 30.0;
            l.zoom = Some(Rect::new(ix, oy + 4.0, 28.0, 28.0));
        }
        if t.is_some_and(|t| t.opener_popup_blocked.is_some()) {
            ix -= 30.0;
            l.popup = Some(Rect::new(ix, oy + 4.0, 28.0, 28.0));
        }
        if self.third_party.is_some() {
            ix -= 30.0;
            l.third_party = Some(Rect::new(ix, oy + 4.0, 28.0, 28.0));
        }
        if t.is_some_and(|t| t.locating) {
            ix -= 30.0;
            l.location = Some(Rect::new(ix, oy + 4.0, 28.0, 28.0));
        }
        if t.is_some_and(|t| t.recording.is_some()) {
            ix -= 30.0;
            l.recording = Some(Rect::new(ix, oy + 4.0, 28.0, 28.0));
        }
        if self.find.open {
            let fw = 380.0f32.min(w - 16.0);
            l.find = Some(Rect::new(w - fw - 16.0, l.content.y + 6.0, fw, 46.0));
        }
        self.layout = l;
        // Prueba de impacto del marco.
        let mut regions = Vec::new();
        if !fullscreen {
            let end = self.layout.new_tab.right() + 4.0;
            regions.push((px_rect(Rect::new(0.0, TAB_TOP, end, STRIP_H - TAB_TOP), s), HitArea::Client));
            let areas = [HitArea::Minimize, HitArea::Maximize, HitArea::Close];
            for (r, a) in self.layout.caption.iter().zip(areas) {
                regions.push((px_rect(*r, s), a));
            }
        }
        let caption_height = if fullscreen { 0 } else { (STRIP_H * s).round() as i32 };
        self.win.set_hit_test(HitTestConfig { caption_height, regions });
    }

    pub fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits.iter().rev().find(|(r, _)| contains(r, x, y)).map(|(_, h)| *h)
    }

    fn content_point(&self, px: i32, py: i32) -> (i32, i32) {
        (px - self.layout.content_px.0, py - self.layout.content_px.1)
    }

    fn page_input_allowed(&self) -> bool {
        let t = self.tab();
        matches!(t.view, View::Web) && t.dialog.is_none() && !t.hung
    }

    /// Abre el omnibox para editar (Ctrl+L).
    pub fn focus_omnibox(&mut self, text: Option<String>) {
        self.close_overlay();
        let t = text.unwrap_or_else(|| {
            self.tab().display_url().filter(|u| Internal::from_url(u) != Some(Internal::NewTab)).map(crate::ui::url_view::editable).unwrap_or_default()
        });
        self.omni.edit.set(&t);
        self.omni.typed = t;
        self.omni.focused = true;
        self.omni.popup = false;
        self.omni.suggestions.clear();
        self.focus = Focus::Omnibox;
        self.win.set_ime_allowed(true);
        let o = self.layout.omnibox;
        self.win.set_ime_cursor_area(px_rect(Rect::new(o.x + 38.0, o.y + 6.0, 2.0, o.h - 12.0), self.scale));
        self.damage_strip();
    }

    pub fn blur_omnibox(&mut self) {
        if self.omni.focused {
            self.omni.focused = false;
            self.omni.popup = false;
            self.omni.edit.preedit = None;
            self.redraw();
        }
        if self.focus == Focus::Omnibox {
            self.focus = Focus::Content;
        }
    }

    /// El menu con las entradas hacia atras o hacia delante, si el boton esta activo.
    pub(crate) fn open_history_menu(&mut self, forward: bool) {
        self.history_press = None;
        let tab = self.tab();
        let Some(at) = tab.index.filter(|_| if forward { tab.can_forward() } else { tab.can_back() }) else { return };
        let items = crate::history_menu::items(&tab.entries, at, forward);
        if items.is_empty() {
            return;
        }
        let r = if forward { self.layout.forward } else { self.layout.back };
        // Soltar el boton ya no va atras ni adelante.
        self.pressed = None;
        self.blur_omnibox();
        self.overlay = Some(Overlay::Menu(Menu { kind: MenuKind::History, items, x: r.x, y: r.bottom() + 4.0, selected: None }));
        self.redraw();
    }

    pub(crate) fn tick_history_press(&mut self, now: Instant) {
        if let Some(p) = self.history_press
            && now.duration_since(p.since) >= HISTORY_PRESS
        {
            self.open_history_menu(p.forward);
        }
    }

    pub fn close_overlay(&mut self) {
        if self.overlay.take().is_some() {
            self.redraw();
        }
    }

    fn update_suggestions(&mut self, s: &Shared, inline: bool) {
        self.omni.typed = self.omni.edit.text.clone();
        self.omni.suggestions = omnibox::suggest(&self.omni.typed, &s.profile, self.incognito);
        self.omni.selected = 0;
        self.omni.popup = !self.omni.suggestions.is_empty();
        if inline
            && self.omni.edit.cursor == self.omni.edit.text.len()
            && let Some(first) = self.omni.suggestions.first()
            && let Some(rest) = omnibox::inline_completion(&self.omni.typed, first)
        {
            let start = self.omni.edit.text.len();
            self.omni.edit.text.push_str(&rest);
            self.omni.edit.anchor = self.omni.edit.text.len();
            self.omni.edit.cursor = start;
            std::mem::swap(&mut self.omni.edit.anchor, &mut self.omni.edit.cursor);
            self.omni.edit.cursor = self.omni.edit.text.len();
            self.omni.edit.anchor = start;
        }
        self.redraw();
    }

    fn omnibox_accept(&mut self, new_tab: bool, ctrl: bool, out: &mut Vec<Cmd>) {
        let sel = self.omni.suggestions.get(self.omni.selected).cloned();
        let text = self.omni.edit.text.trim().to_string();
        self.blur_omnibox();
        match sel {
            Some(sg) if self.omni.selected > 0 || sg.kind != SugKind::Search && sg.kind != SugKind::Url => {
                out.push(if new_tab { Cmd::OpenInNewTab(sg.url, true) } else { Cmd::OpenUrl(sg.url) })
            }
            _ if ctrl && !text.contains('.') && !text.contains(' ') && !text.is_empty() => out.push(Cmd::Go(format!("www.{text}.com"), new_tab)),
            _ if !text.is_empty() => out.push(Cmd::Go(text, new_tab)),
            _ => {}
        }
    }

    /// Evento de la ventana. Lo que afecta a pestanas o procesos sale como `Cmd`.
    pub fn on_event(&mut self, s: &Shared, ev: &WindowEvent, out: &mut Vec<Cmd>) {
        if self.page_lock.is_some() && self.locked_event(ev, out) {
            return;
        }
        match ev {
            WindowEvent::Resized { width, height, state } => {
                self.maximized = *state == SizeState::Maximized;
                if *state == SizeState::Minimized {
                    self.question = Default::default();
                    self.release_pixels();
                    self.minimized = true;
                } else if std::mem::take(&mut self.minimized) {
                    self.restoring = Some(std::time::Instant::now());
                }
                if *width > 0 && *height > 0 && (*width != self.w || *height != self.h) {
                    self.w = *width;
                    self.h = *height;
                }
                self.redraw();
            }
            WindowEvent::ThemeChanged { .. } | WindowEvent::RedrawRequested => {}
            WindowEvent::Focused(f) => {
                self.focused = *f;
                if *f {
                    self.focus_seq = crate::dialogs::next_focus();
                    self.question.restart(s.clock.now());
                }
                if self.focus == Focus::Content && self.page_input_allowed() {
                    out.push(Cmd::PageInput(InputEvent::Focus { focused: *f }));
                }
                self.damage_strip();
            }
            WindowEvent::MouseMove { x, y, area, mods: m } => self.mouse_move(s, *x, *y, *area, *m, out),
            WindowEvent::MouseLeave => {
                self.caption_hover = None;
                if self.hover.take().is_some() {
                    self.redraw();
                }
                if self.frozen_tab_w.take().is_some() {
                    self.redraw();
                }
                if self.page_input_allowed() {
                    out.push(Cmd::PageInput(InputEvent::MouseLeave {}));
                }
            }
            WindowEvent::MouseDown { button: b, x, y, area, clicks, mods: m } => self.mouse_down(s, *b, *x, *y, *area, *clicks, *m, out),
            WindowEvent::MouseUp { button: b, x, y, mods: m, .. } => self.mouse_up(s, *b, *x, *y, *m, out),
            WindowEvent::Wheel { x, y, delta_x, delta_y, precise, mods: m } => {
                let (dx, dy) = (*x as f32 / self.scale, *y as f32 / self.scale);
                if self.overlay.is_some() {
                    return;
                }
                let inside = contains(&self.layout.content, dx, dy);
                let ours = self.tab().is_internal().is_some() || matches!(self.tab().view, View::Error(_));
                // Sobre una pagina web la Ctrl+rueda la ve antes ella, que puede quedarsela.
                if m.ctrl && !*precise && !(inside && !ours && self.page_input_allowed()) {
                    out.push(if *delta_y > 0.0 { Cmd::ZoomIn } else { Cmd::ZoomOut });
                    return;
                }
                if inside {
                    if ours {
                        let t = self.tab_mut();
                        t.scroll = (t.scroll - delta_y * 60.0).max(0.0);
                        self.redraw();
                    } else if self.page_input_allowed() {
                        let (cx, cy) = self.content_point(*x, *y);
                        out.push(Cmd::PageInput(InputEvent::Wheel { x: cx, y: cy, dx: *delta_x, dy: *delta_y, precise: *precise, mods: mods(*m) }));
                    }
                } else if contains(&self.layout.strip, dx, dy) && !m.ctrl {
                    // Rueda sobre la tira de pestanas: cambia de pestana.
                    out.push(if *delta_y > 0.0 { Cmd::PrevTab } else { Cmd::NextTab });
                }
            }
            WindowEvent::Key(k) => self.key(s, k, out),
            WindowEvent::Text(t) => self.text(t, s, out),
            WindowEvent::ImeStart => {
                if self.focus == Focus::Content && self.page_input_allowed() {
                    out.push(Cmd::PageInput(InputEvent::ImeStart {}));
                }
            }
            WindowEvent::ImePreedit { text, cursor } => {
                match self.focus {
                    Focus::Omnibox => self.omni.edit.preedit = Some((text.clone(), *cursor)),
                    Focus::Find => self.find.edit.preedit = Some((text.clone(), *cursor)),
                    Focus::Content if self.page_input_allowed() => {
                        out.push(Cmd::PageInput(InputEvent::ImePreedit { text: text.clone(), cursor: cursor.map(|c| c as u32) }));
                    }
                    _ => {}
                }
                self.redraw();
            }
            WindowEvent::ImeCommit(t) => {
                self.omni.edit.preedit = None;
                self.find.edit.preedit = None;
                if self.focus == Focus::Content && self.page_input_allowed() {
                    out.push(Cmd::PageInput(InputEvent::ImeCommit { text: t.clone() }));
                } else {
                    self.text(t, s, out);
                }
            }
            WindowEvent::ImeEnd => {
                self.omni.edit.preedit = None;
                self.find.edit.preedit = None;
                if self.focus == Focus::Content && self.page_input_allowed() {
                    out.push(Cmd::PageInput(InputEvent::ImeEnd {}));
                }
                self.redraw();
            }
            WindowEvent::DroppedFiles { paths, .. } => {
                for (i, p) in paths.iter().take(16).enumerate() {
                    let url = format!("file:///{}", p.to_string_lossy().replace('\\', "/"));
                    out.push(if i == 0 { Cmd::OpenUrl(url) } else { Cmd::OpenInNewTab(url, false) });
                }
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn mouse_move(&mut self, s: &Shared, x: i32, y: i32, area: HitArea, m: rsm_sys::window::Modifiers, out: &mut Vec<Cmd>) {
        let (dx, dy) = (x as f32 / self.scale, y as f32 / self.scale);
        self.mouse = (dx, dy);
        self.fullscreen_pointer(dy, s.clock.now());
        let cap = matches!(area, HitArea::Minimize | HitArea::Maximize | HitArea::Close).then_some(area);
        if cap != self.caption_hover {
            self.caption_hover = cap;
            self.damage(Rect::new(self.layout.w - CAPTION_W * 3.0, 0.0, CAPTION_W * 3.0, CAPTION_H));
        }
        if let Some(d) = &mut self.drag {
            if (dx - d.start_x).abs() > 4.0 {
                d.moved = true;
            }
            d.x = dx;
            // Reordena al cruzar el centro de la vecina.
            let cur = d.index;
            let center = dx - d.grab_dx + self.layout.tabs.get(cur).map_or(0.0, |r| r.w / 2.0);
            let pinned = self.tabs[cur].pinned;
            let target = self
                .layout
                .tabs
                .iter()
                .enumerate()
                .find(|(i, r)| *i != cur && center > r.x && center < r.right() && self.tabs[*i].pinned == pinned)
                .map(|(i, _)| i);
            if let Some(t) = target {
                let moved = self.tabs.remove(cur);
                self.tabs.insert(t, moved);
                if self.active == cur {
                    self.active = t;
                } else if self.active == t {
                    self.active = cur;
                }
                if let Some(d) = &mut self.drag {
                    d.index = t;
                }
                self.compute_layout(s.profile.settings.show_bookmarks_bar, s.profile.settings.show_home_button, s.has_downloads(self.incognito));
            }
            self.redraw();
            return;
        }
        if let Some(p) = self.history_press
            && dy - p.y > HISTORY_DRAG
        {
            self.open_history_menu(p.forward);
        }
        let hit = self.hit_at(dx, dy);
        if hit != self.hover {
            self.hover = hit;
            if let (Some(Overlay::Menu(menu)), Some(Hit::MenuItem(i))) = (&mut self.overlay, hit) {
                menu.selected = Some(i);
            }
            self.redraw();
        }
        let over_strip = dy < STRIP_H;
        if !over_strip && self.frozen_tab_w.take().is_some() {
            self.redraw();
        }
        let in_content = hit == Some(Hit::Content);
        let cursor = if in_content {
            match self.tab().view {
                View::Web => sys_cursor(self.tab().cursor),
                _ => Cursor::Arrow,
            }
        } else if matches!(hit, Some(Hit::Omnibox | Hit::FindField | Hit::DialogField | Hit::PageField | Hit::SiteField)) {
            Cursor::Text
        } else if matches!(hit, Some(Hit::Page(_) | Hit::Bookmark(_) | Hit::Suggestion(_) | Hit::MenuItem(_))) {
            Cursor::Hand
        } else {
            Cursor::Arrow
        };
        if cursor != self.cursor {
            self.cursor = cursor;
            self.win.set_cursor(cursor);
        }
        if (in_content || self.content_buttons != 0) && self.page_input_allowed() {
            let (cx, cy) = self.content_point(x, y);
            out.push(Cmd::PageInput(InputEvent::MouseMove { x: cx, y: cy, buttons: self.content_buttons, mods: mods(m) }));
        }
        // Seleccion con arrastre en campos de texto.
        if self.pressed == Some(Hit::Omnibox) && self.omni.focused {
            let b = self.caret_from_x(s, dx, true);
            self.omni.edit.click(b, true);
            self.damage_strip();
        }
    }

    /// Byte del omnibox o del buscador bajo la x dada.
    pub fn caret_from_x(&self, s: &Shared, x: f32, omni: bool) -> usize {
        let (edit, origin) =
            if omni { (&self.omni.edit, self.layout.omnibox.x + 38.0) } else { (&self.find.edit, self.layout.find.map_or(0.0, |r| r.x + 14.0)) };
        let carets = s.ui.carets(&edit.text, 14.0);
        let rel = x - origin + edit.scroll;
        let mut best = (0usize, f32::MAX);
        for (b, cx) in carets {
            let d = (cx - rel).abs();
            if d < best.1 {
                best = (b, d);
            }
        }
        best.0
    }

    #[allow(clippy::too_many_arguments)]
    fn mouse_down(&mut self, s: &Shared, b: MouseButton, x: i32, y: i32, area: HitArea, clicks: u32, m: rsm_sys::window::Modifiers, out: &mut Vec<Cmd>) {
        if area != HitArea::Client {
            return;
        }
        let (dx, dy) = (x as f32 / self.scale, y as f32 / self.scale);
        let hit = self.hit_at(dx, dy);
        // Un clic fuera de un menu o burbuja lo cierra y se consume.
        if self.overlay.is_some()
            && !matches!(hit, Some(Hit::MenuItem(_) | Hit::ZoomIn | Hit::ZoomOut | Hit::ZoomFull | Hit::Overlay | Hit::BubbleClose | Hit::BubbleAction(_)))
        {
            let was_menu = matches!(self.overlay, Some(Overlay::Menu(_)));
            self.close_overlay();
            if was_menu || hit != Some(Hit::Content) {
                return;
            }
        }
        if self.omni.focused && hit != Some(Hit::Omnibox) && !matches!(hit, Some(Hit::Suggestion(_))) {
            self.blur_omnibox();
        }
        self.pressed = hit;
        self.question.press(s.clock.now());
        match (b, hit) {
            (MouseButton::Left, Some(h @ (Hit::Back | Hit::Forward))) => {
                self.history_press = Some(HistoryPress { forward: h == Hit::Forward, since: s.clock.now(), y: dy });
                self.redraw();
            }
            (MouseButton::Right, Some(h @ (Hit::Back | Hit::Forward))) => self.open_history_menu(h == Hit::Forward),
            (MouseButton::Left, Some(Hit::Tab(i))) => {
                out.push(Cmd::SelectTab(i));
                let r = self.layout.tabs.get(i).copied().unwrap_or_default();
                self.drag = Some(TabDrag { index: i, start_x: dx, grab_dx: dx - r.x, x: dx, moved: false });
            }
            (MouseButton::Middle, Some(Hit::Tab(i) | Hit::TabClose(i))) => {
                self.frozen_tab_w = self.layout.tabs.get(i).map(|r| r.w);
                out.push(Cmd::CloseTab(Some(i)));
            }
            (MouseButton::Right, Some(Hit::Tab(i) | Hit::TabClose(i))) => {
                let t = &self.tabs[i];
                let items = cmd::tab_menu(i, t.pinned, t.muted, self.tabs.len(), s.can_reopen(self.incognito));
                self.overlay = Some(Overlay::Menu(Menu { kind: super::window::MenuKind::Tab, items, x: dx, y: dy, selected: None }));
                self.redraw();
            }
            (MouseButton::Left, Some(Hit::Omnibox)) => {
                if !self.omni.focused {
                    self.focus_omnibox(None);
                    // Primer clic: selecciona todo (como Chrome).
                    self.pressed = None;
                } else {
                    let bpos = self.caret_from_x(s, dx, true);
                    if clicks >= 3 {
                        self.omni.edit.select_all();
                    } else if clicks == 2 {
                        self.omni.edit.select_word(bpos);
                    } else {
                        self.omni.edit.click(bpos, m.shift);
                    }
                    self.damage_strip();
                }
            }
            (MouseButton::Left, Some(Hit::FindField)) => {
                self.focus = Focus::Find;
                let bpos = self.caret_from_x(s, dx, false);
                self.find.edit.click(bpos, m.shift);
                self.redraw();
            }
            (MouseButton::Left, Some(Hit::DialogField)) => self.dialog_field(),
            (MouseButton::Left, Some(h @ (Hit::PageField | Hit::SiteField))) => {
                self.page_ui.on_site = h == Hit::SiteField;
                self.focus = Focus::PageField;
                self.redraw();
            }
            (MouseButton::Back, _) => out.push(Cmd::Back),
            (MouseButton::Forward, _) => out.push(Cmd::Forward),
            (_, Some(Hit::Content)) => {
                if self.focus != Focus::Content {
                    self.focus = Focus::Content;
                    self.redraw();
                }
                if self.page_input_allowed() {
                    self.content_buttons |= match b {
                        MouseButton::Left => 1,
                        MouseButton::Right => 2,
                        MouseButton::Middle => 4,
                        _ => 0,
                    };
                    let (cx, cy) = self.content_point(x, y);
                    out.push(Cmd::PageInput(InputEvent::MouseDown { button: button(b), x: cx, y: cy, clicks: clicks.min(255) as u8, mods: mods(m) }));
                }
            }
            (MouseButton::Left, Some(Hit::Suggestion(i))) => {
                self.omni.selected = i;
                self.omnibox_accept(false, false, out);
            }
            (MouseButton::Middle, Some(Hit::Bookmark(i))) => {
                if let Some(bm) = s.profile.bookmarks.get(i) {
                    out.push(Cmd::OpenInNewTab(bm.url.clone(), false));
                }
            }
            (MouseButton::Middle, Some(Hit::Page(i))) => {
                if let Some(PageAction::Open(u)) = self.page_actions.get(i) {
                    out.push(Cmd::OpenInNewTab(u.clone(), false));
                }
            }
            _ => {}
        }
        let _ = clicks;
    }

    fn mouse_up(&mut self, s: &Shared, b: MouseButton, x: i32, y: i32, m: rsm_sys::window::Modifiers, out: &mut Vec<Cmd>) {
        let (dx, dy) = (x as f32 / self.scale, y as f32 / self.scale);
        if let Some(d) = self.drag.take()
            && d.moved
        {
            self.pressed = None;
            self.redraw();
            out.push(Cmd::SelectTab(d.index));
            return;
        }
        let bit = match b {
            MouseButton::Left => 1,
            MouseButton::Right => 2,
            MouseButton::Middle => 4,
            _ => 0,
        };
        if self.content_buttons & bit != 0 {
            self.content_buttons &= !bit;
            if self.page_input_allowed() {
                let (cx, cy) = self.content_point(x, y);
                out.push(Cmd::PageInput(InputEvent::MouseUp { button: button(b), x: cx, y: cy, mods: mods(m) }));
            }
        }
        let hit = self.hit_at(dx, dy);
        let pressed = self.pressed.take();
        self.history_press = None;
        // Se puede apretar el boton, bajar hasta una entrada de su menu y soltar en ella.
        let dragged =
            pressed.is_none() && matches!(hit, Some(Hit::MenuItem(_))) && matches!(&self.overlay, Some(Overlay::Menu(m)) if m.kind == MenuKind::History);
        if b != MouseButton::Left || hit != pressed && !dragged {
            return;
        }
        let Some(h) = hit else { return };
        self.activate(s, h, m.ctrl || m.shift, out);
    }

    /// Activa un elemento (clic o Intro con el foco del teclado).
    pub fn activate(&mut self, s: &Shared, h: Hit, new_tab: bool, out: &mut Vec<Cmd>) {
        match h {
            // Ni recien aparecida ni otra que la que habia bajo el boton (tampoco con teclado).
            Hit::PermAllow | Hit::PermBlock | Hit::DownloadsAllow | Hit::DownloadsBlock | Hit::DialogOk | Hit::DialogCancel
                if !self.question.release(self.tab().question()) => {}
            Hit::TabClose(i) => {
                self.frozen_tab_w = self.layout.tabs.get(i).map(|r| r.w);
                out.push(Cmd::CloseTab(Some(i)));
            }
            Hit::TabSound(i) => out.push(Cmd::MuteTab(i)),
            Hit::NewTab => out.push(Cmd::NewTab),
            Hit::Back => out.push(Cmd::Back),
            Hit::Forward => out.push(Cmd::Forward),
            Hit::Reload => out.push(if self.tab().loading { Cmd::Stop } else { Cmd::Reload }),
            Hit::Home => out.push(Cmd::Home),
            Hit::RetrySettings => out.push(Cmd::RetrySettings),
            Hit::SiteInfo => {
                self.overlay = if matches!(self.overlay, Some(Overlay::SiteInfo)) { None } else { Some(Overlay::SiteInfo) };
                self.blur_omnibox();
                self.redraw();
            }
            Hit::Star => out.push(Cmd::ToggleBookmark),
            Hit::Zoom => {
                self.overlay = if matches!(self.overlay, Some(Overlay::Zoom)) { None } else { Some(Overlay::Zoom) };
                self.blur_omnibox();
                self.redraw();
            }
            Hit::Popup => out.push(Cmd::OpenPopup),
            Hit::Recording => self.toggle_recording_menu(),
            Hit::ThirdParty => {
                self.overlay = if matches!(self.overlay, Some(Overlay::ThirdParty)) { None } else { Some(Overlay::ThirdParty) };
                self.blur_omnibox();
                self.redraw();
            }
            Hit::Downloads => {
                self.overlay = if matches!(self.overlay, Some(Overlay::Downloads)) { None } else { Some(Overlay::Downloads) };
                self.redraw();
            }
            Hit::AppMenu => self.open_app_menu(s),
            Hit::Bookmark(i) => {
                if let Some(bm) = s.profile.bookmarks.get(i) {
                    out.push(if new_tab { Cmd::OpenInNewTab(bm.url.clone(), false) } else { Cmd::OpenUrl(bm.url.clone()) });
                }
            }
            Hit::FindPrev => out.push(Cmd::Find { text: self.find.edit.text.clone(), forward: false, next: true }),
            Hit::FindNext => out.push(Cmd::Find { text: self.find.edit.text.clone(), forward: true, next: true }),
            Hit::FindClose => out.push(Cmd::StopFind),
            Hit::MenuItem(i) => {
                if let Some(Overlay::Menu(menu)) = &self.overlay
                    && let Some(item) = menu.items.get(i)
                    && item.enabled
                    && let Some(c) = item.cmd.clone()
                {
                    self.close_overlay();
                    out.push(c);
                }
            }
            Hit::ZoomIn => out.push(Cmd::ZoomIn),
            Hit::ZoomOut => out.push(Cmd::ZoomOut),
            Hit::ZoomFull => {
                self.close_overlay();
                out.push(Cmd::Fullscreen);
            }
            Hit::Page(i) => {
                if let Some(a) = self.page_actions.get(i).cloned() {
                    match a {
                        PageAction::Open(u) if new_tab => out.push(Cmd::OpenInNewTab(u, false)),
                        PageAction::FocusOmnibox => self.focus_omnibox(Some(String::new())),
                        PageAction::FocusSearch => {
                            self.focus = Focus::PageField;
                            self.redraw();
                        }
                        PageAction::ToggleAdvanced => {
                            self.page_ui.advanced = !self.page_ui.advanced;
                            self.redraw();
                        }
                        PageAction::ClearRange(r) => {
                            self.page_ui.clear_range = r;
                            self.redraw();
                        }
                        PageAction::ClearFlag(f) => {
                            self.page_ui.clear_flags ^= f;
                            self.redraw();
                        }
                        a => out.push(Cmd::Page(a)),
                    }
                }
            }
            Hit::DialogOk => {
                let text = self.tab().dialog.as_ref().map(|d| d.edit.text.clone());
                out.push(Cmd::DialogReply { accepted: true, text });
            }
            Hit::DialogCancel => out.push(Cmd::DialogReply { accepted: false, text: None }),
            Hit::DialogMute => self.toggle_mute(),
            Hit::PermAllow => out.push(Cmd::PermissionReply(true)),
            Hit::PermBlock => out.push(Cmd::PermissionReply(false)),
            Hit::DownloadsAllow => out.push(Cmd::DownloadsReply(true)),
            Hit::DownloadsBlock => out.push(Cmd::DownloadsReply(false)),
            Hit::HangKill => out.push(Cmd::KillHung),
            Hit::HangWait => out.push(Cmd::WaitHung),
            Hit::BubbleClose => self.close_overlay(),
            Hit::Autofill(i) => out.push(Cmd::Autofill(i)),
            Hit::PwBubble(a) => out.push(Cmd::PasswordBubble(a)),
            Hit::BubbleAction(i) => {
                let c = match (&self.overlay, i) {
                    (Some(Overlay::Downloads), _) => Some(Cmd::Show(Internal::Downloads)),
                    (Some(Overlay::BookmarkAdded(_)), 0) => Some(Cmd::ToggleBookmark),
                    (Some(Overlay::SiteInfo), 0) => Some(Cmd::ClearSiteData),
                    (Some(Overlay::SiteInfo), 1) => Some(Cmd::ResetPermissions),
                    (Some(Overlay::SiteInfo), 2) => Some(Cmd::ZoomReset),
                    (Some(Overlay::SiteInfo), 3) => Some(Cmd::ToggleSiteScripts),
                    (Some(Overlay::SiteInfo), 4) | (Some(Overlay::ThirdParty), 0) => Some(Cmd::ToggleThirdPartyCookies),
                    (Some(Overlay::SiteInfo), 5) => Some(Cmd::SiteCookieRule(SiteRule::Allow)),
                    (Some(Overlay::SiteInfo), 6) => Some(Cmd::SiteCookieRule(SiteRule::Block)),
                    (Some(Overlay::SiteInfo), 7) => Some(Cmd::SiteCookieRule(SiteRule::ClearOnExit)),
                    (Some(Overlay::Zoom), 0) => Some(Cmd::ZoomReset),
                    _ => None,
                };
                self.close_overlay();
                out.extend(c);
            }
            _ => {}
        }
    }

    pub fn open_app_menu(&mut self, s: &Shared) {
        if matches!(&self.overlay, Some(Overlay::Menu(m)) if m.kind == MenuKind::App) {
            self.close_overlay();
            return;
        }
        let items = cmd::app_menu(self.incognito, s.profile.settings.show_bookmarks_bar);
        let r = self.layout.menu;
        self.blur_omnibox();
        self.overlay = Some(Overlay::Menu(Menu { kind: MenuKind::App, items, x: r.right() - 340.0, y: r.bottom() + 4.0, selected: None }));
        self.redraw();
    }

    fn text(&mut self, t: &str, s: &Shared, out: &mut Vec<Cmd>) {
        match self.focus {
            Focus::Omnibox => {
                self.omni.edit.insert(t);
                self.update_suggestions(s, true);
            }
            Focus::Find => {
                self.find.edit.insert(t);
                out.push(Cmd::Find { text: self.find.edit.text.clone(), forward: true, next: false });
                self.redraw();
            }
            Focus::Dialog => self.dialog_text(t),
            Focus::PageField => {
                let searching = self.page_ui.form.is_empty() && !self.page_ui.on_site;
                self.page_ui.field().insert(t);
                if searching {
                    self.tab_mut().scroll = 0.0;
                }
                self.redraw();
            }
            Focus::Content if self.page_input_allowed() => out.push(Cmd::PageInput(InputEvent::Text { text: t.to_string() })),
            _ => {}
        }
    }

    /// Teclas de edicion comunes a los campos de texto. Devuelve si la consumio.
    pub(crate) fn edit_key(edit: &mut TextEdit, k: &KeyEvent, clipboard: bool) -> (bool, bool) {
        let m = k.mods;
        let mut changed = false;
        let used = match k.key {
            vk::LEFT => {
                edit.left(m.shift, m.ctrl);
                true
            }
            vk::RIGHT => {
                edit.right(m.shift, m.ctrl);
                true
            }
            vk::HOME => {
                edit.home(m.shift);
                true
            }
            vk::END => {
                edit.end(m.shift);
                true
            }
            vk::BACK => {
                edit.backspace(m.ctrl);
                changed = true;
                true
            }
            vk::DELETE if !m.shift => {
                edit.delete(m.ctrl);
                changed = true;
                true
            }
            0x41 if m.ctrl => {
                edit.select_all();
                true
            }
            0x5A if m.ctrl => {
                edit.undo();
                changed = true;
                true
            }
            0x43 | 0x58 if m.ctrl => {
                if clipboard && edit.has_selection() {
                    let _ = rsm_sys::window::clipboard::set_text(edit.selected());
                }
                if k.key == 0x58 && edit.has_selection() {
                    edit.insert("");
                    changed = true;
                }
                true
            }
            0x56 if m.ctrl => {
                if clipboard && let Ok(Some(t)) = rsm_sys::window::clipboard::get_text() {
                    edit.insert(&t);
                    changed = true;
                }
                true
            }
            _ => false,
        };
        (used, changed)
    }

    fn key(&mut self, s: &Shared, k: &KeyEvent, out: &mut Vec<Cmd>) {
        if self.fullscreen_key(k, out) {
            return;
        }
        if !k.pressed {
            if self.focus == Focus::Content && self.page_input_allowed() {
                out.push(Cmd::PageInput(InputEvent::Key { key: k.key, scancode: k.scancode, pressed: false, repeat: false, mods: mods(k.mods) }));
            }
            return;
        }
        let m = k.mods;
        // Menus abiertos: navegacion con flechas.
        if let Some(Overlay::Menu(menu)) = &mut self.overlay {
            let n = menu.items.len();
            let selectable = |i: usize, menu: &Menu| menu.items.get(i).is_some_and(|it| !it.separator && it.enabled && !it.zoom_row);
            match k.key {
                vk::ESCAPE => self.close_overlay(),
                vk::DOWN | vk::UP => {
                    let mut i = menu.selected.unwrap_or(if k.key == vk::DOWN { n - 1 } else { 0 });
                    for _ in 0..n {
                        i = if k.key == vk::DOWN { (i + 1) % n } else { (i + n - 1) % n };
                        if selectable(i, menu) {
                            break;
                        }
                    }
                    menu.selected = Some(i);
                    self.redraw();
                }
                vk::RETURN | vk::SPACE => {
                    if let Some(i) = menu.selected {
                        self.activate(s, Hit::MenuItem(i), false, out);
                    }
                }
                _ => {}
            }
            return;
        }
        if self.overlay.is_some() && k.key == vk::ESCAPE {
            self.close_overlay();
            return;
        }
        // Dialogo de la pagina: modal, salvo para la barra de direcciones.
        if self.tab().dialog.is_some() && self.focus != Focus::Omnibox {
            return self.dialog_key(s, k, out);
        }
        // Alt+Mayus+A lleva a la pregunta a la vista, como en Chrome.
        if m.alt && m.shift && k.key == 0x41 && self.focus_question(0) {
            return;
        }
        self.keep_question_focus();
        if let Focus::Question(i) = self.focus
            && self.question_key(s, k, i, out)
        {
            return;
        }
        match self.focus {
            Focus::Omnibox => {
                match k.key {
                    vk::RETURN => return self.omnibox_accept(m.alt, m.ctrl, out),
                    vk::ESCAPE => {
                        if self.omni.popup {
                            self.omni.popup = false;
                            let typed = self.omni.typed.clone();
                            self.omni.edit.set(&typed);
                            self.omni.edit.anchor = self.omni.edit.cursor;
                        } else {
                            self.blur_omnibox();
                            self.focus = Focus::Content;
                        }
                        self.redraw();
                        return;
                    }
                    vk::DOWN | vk::UP if self.omni.popup && !self.omni.suggestions.is_empty() => {
                        let n = self.omni.suggestions.len();
                        self.omni.selected = if k.key == vk::DOWN { (self.omni.selected + 1) % n } else { (self.omni.selected + n - 1) % n };
                        let fill = self.omni.suggestions[self.omni.selected].fill.clone();
                        let typed = self.omni.typed.clone();
                        self.omni.edit.set(if self.omni.selected == 0 { &typed } else { &fill });
                        self.omni.edit.anchor = self.omni.edit.cursor;
                        self.omni.typed = typed;
                        self.redraw();
                        return;
                    }
                    vk::DELETE if m.shift && self.omni.popup => {
                        if let Some(sg) = self.omni.suggestions.get(self.omni.selected).filter(|x| x.kind == SugKind::History) {
                            out.push(Cmd::RemoveHistory(sg.url.clone()));
                            self.omni.suggestions.remove(self.omni.selected);
                            self.omni.selected = 0;
                            self.redraw();
                        }
                        return;
                    }
                    // Con Ctrl cambia de pestana, como en Chrome.
                    vk::TAB if !m.ctrl => {
                        self.blur_omnibox();
                        if m.shift || !self.focus_question(0) {
                            self.focus = Focus::Toolbar(5);
                        }
                        self.redraw();
                        return;
                    }
                    _ => {}
                }
                let (used, changed) = Self::edit_key(&mut self.omni.edit, k, s.clipboard);
                if used {
                    if changed {
                        self.update_suggestions(s, false);
                    }
                    self.damage_strip();
                    return;
                }
            }
            Focus::Find => {
                match k.key {
                    vk::RETURN => {
                        out.push(Cmd::Find { text: self.find.edit.text.clone(), forward: !m.shift, next: true });
                        return;
                    }
                    vk::ESCAPE => {
                        out.push(Cmd::StopFind);
                        return;
                    }
                    _ => {}
                }
                let (used, changed) = Self::edit_key(&mut self.find.edit, k, s.clipboard);
                if used {
                    if changed {
                        out.push(Cmd::Find { text: self.find.edit.text.clone(), forward: true, next: false });
                    }
                    self.redraw();
                    return;
                }
            }
            Focus::PageField => {
                if k.key == vk::ESCAPE {
                    self.focus = Focus::Content;
                    self.redraw();
                    return;
                }
                let (used, _) = Self::edit_key(self.page_ui.field(), k, s.clipboard);
                if used {
                    self.redraw();
                    return;
                }
            }
            Focus::Toolbar(i) => match k.key {
                // Los botones de la pregunta van entre la informacion del sitio y el marcador.
                vk::TAB if i == if m.shift { 5 } else { 4 } && self.focus_question(u8::from(m.shift)) => return,
                vk::TAB => {
                    let n = TOOLBAR_ORDER.len();
                    let mut j = i;
                    for _ in 0..n {
                        j = if m.shift { (j + n - 1) % n } else { (j + 1) % n };
                        if self.toolbar_visible(TOOLBAR_ORDER[j]) {
                            break;
                        }
                    }
                    self.focus = Focus::Toolbar(j);
                    self.redraw();
                    return;
                }
                vk::RETURN | vk::SPACE => {
                    self.activate(s, TOOLBAR_ORDER[i], false, out);
                    return;
                }
                vk::ESCAPE => {
                    self.focus = Focus::Content;
                    self.redraw();
                    return;
                }
                _ => {}
            },
            _ => {}
        }
        // Paginas internas y de error: Tab recorre sus elementos e Intro los activa.
        if self.focus == Focus::Content && !matches!(self.tab().view, View::Web) && !self.page_actions.is_empty() {
            let n = self.page_actions.len();
            match k.key {
                vk::TAB if !m.ctrl && !m.alt => {
                    self.page_focus = Some(match self.page_focus {
                        None => {
                            if m.shift {
                                n - 1
                            } else {
                                0
                            }
                        }
                        Some(i) if m.shift => (i + n - 1) % n,
                        Some(i) => (i + 1) % n,
                    });
                    self.redraw();
                    return;
                }
                vk::RETURN | vk::SPACE if self.page_focus.is_some_and(|i| i < n) => {
                    let i = self.page_focus.unwrap_or(0);
                    self.activate(s, Hit::Page(i), m.ctrl, out);
                    return;
                }
                _ => {}
            }
        }
        // Foco y menus.
        let focus_omni = (m.ctrl && matches!(k.key, 0x4C | 0x45 | 0x4B)) || (m.alt && k.key == 0x44) || (k.key == 0x75 && !m.ctrl);
        if focus_omni {
            let search = m.ctrl && matches!(k.key, 0x45 | 0x4B);
            self.focus_omnibox(search.then(|| "?".to_string()));
            if search {
                self.omni.edit.end(false);
            }
            return;
        }
        if (m.alt && matches!(k.key, 0x46 | 0x45) && !m.ctrl) || (k.key == 0x79 && !m.shift) {
            self.open_app_menu(s);
            if let Some(Overlay::Menu(menu)) = &mut self.overlay {
                menu.selected = Some(0);
            }
            return;
        }
        if m.alt && m.shift && k.key == 0x54 {
            self.focus = Focus::Toolbar(0);
            self.redraw();
            return;
        }
        let content = self.focus == Focus::Content;
        if let Some(c) = cmd::accelerator(k, content) {
            if c == Cmd::Stop && !self.tab().loading {
                // Esc sin carga: va a la pagina.
            } else {
                // Las de edicion, como en Chrome, las ve antes la pagina y puede cancelarlas: va
                // la tecla y detras la orden.
                let edits = matches!(c, Cmd::Paste | Cmd::Edit(_));
                if content && edits && self.page_input_allowed() {
                    out.push(Cmd::PageInput(InputEvent::Key { key: k.key, scancode: k.scancode, pressed: true, repeat: k.repeat, mods: mods(k.mods) }));
                }
                out.push(c);
                return;
            }
        }
        if content && self.page_input_allowed() {
            out.push(Cmd::PageInput(InputEvent::Key { key: k.key, scancode: k.scancode, pressed: true, repeat: k.repeat, mods: mods(k.mods) }));
        }
    }

    pub fn toolbar_visible(&self, h: Hit) -> bool {
        match h {
            Hit::Home => self.layout.home.is_some(),
            Hit::Downloads => self.layout.downloads.is_some(),
            _ => true,
        }
    }

    /// Abre la barra de busqueda con el foco.
    pub fn open_find(&mut self) {
        self.find.open = true;
        self.find.edit.select_all();
        self.focus = Focus::Find;
        self.blur_omnibox();
        self.focus = Focus::Find;
        self.redraw();
    }

    pub fn close_find(&mut self) {
        self.find.open = false;
        if self.focus == Focus::Find {
            self.focus = Focus::Content;
        }
        self.redraw();
    }
}

pub fn sys_cursor(c: rsm_protocol::Cursor) -> Cursor {
    use rsm_protocol::Cursor as P;
    match c {
        P::Arrow => Cursor::Arrow,
        P::Text => Cursor::Text,
        P::Hand => Cursor::Hand,
        P::Wait => Cursor::Wait,
        P::Progress => Cursor::Progress,
        P::Crosshair => Cursor::Crosshair,
        P::Move => Cursor::Move,
        P::ResizeNS => Cursor::ResizeNS,
        P::ResizeEW => Cursor::ResizeEW,
        P::ResizeNWSE => Cursor::ResizeNWSE,
        P::ResizeNESW => Cursor::ResizeNESW,
        P::NotAllowed => Cursor::NotAllowed,
        P::Help => Cursor::Help,
        P::Hidden => Cursor::Hidden,
    }
}
