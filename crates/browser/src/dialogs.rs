//! Dialogos de la pagina (`alert`, `confirm`, `prompt`) en el navegador, y el de salida en lo que
//! toca a pintarlo y al teclado. El script que abre uno espera en su renderer, asi que cada uno se
//! contesta por cualquier salida.
//!
//! Como en Chrome: solo lo hay a la vista en la pestana activa de la ventana usada por ultima vez
//! y sin minimizar. Pedido desde otra, `confirm` y `prompt` se contestan como cancelados, y
//! `alert` deja seguir al script y espera a que se vuelva a la pestana. Al cambiar de pestana o de
//! ventana con uno delante, lo mismo. Empezar una navegacion, recargar o cerrar lo cancela.
//!
//! Desde el segundo de un documento se ofrece no dejarle abrir mas. Uno por pestana.

use crate::app::window::{BrowserWindow, Focus, Hit};
use crate::app::{App, Shared};
use crate::commands::{self, Cmd};
use crate::strings as s;
use crate::ui::edit::TextEdit;
use crate::ui::{Align, Painter, origin, theme::Theme};
use rsm_gfx::{Color, Rect};
use rsm_protocol::{DialogKind, DocumentId, PageId};
use rsm_sys::window::{KeyEvent, vk};
use std::sync::atomic::{AtomicU64, Ordering};

/// Caracteres que se guardan del mensaje y del texto inicial de `prompt` (como Chrome).
const MAX_TEXT: usize = 2000;
/// Lineas del mensaje que se ensenan.
const MAX_LINES: usize = 12;
/// Ancho del dialogo.
const WIDTH: f32 = 440.0;

/// Orden en que las ventanas pasaron a ser la usada por ultima vez.
pub(crate) fn next_focus() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Donde esta el foco del teclado dentro del dialogo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// Aceptar, o el campo de `prompt`: donde empieza.
    Ok,
    Cancel,
    Mute,
}

/// El dialogo de una pestana.
#[derive(Clone, Debug)]
pub struct PageDialog {
    /// La pagina de la pestana.
    pub page: PageId,
    pub id: u32,
    pub kind: DialogKind,
    pub message: String,
    /// Quien habla; en el de salida, el titulo del navegador (ver `app::leave`).
    pub origin: String,
    /// Es un marco que no es del origen de la pestana.
    embedded: bool,
    pub edit: TextEdit,
    /// Documento de la pagina cuando se abrio.
    doc: Option<DocumentId>,
    /// `alert` cuyo script ya siguio (se pidio sin estar a la vista): falta ensenarlo.
    answered: bool,
    /// Esta delante del usuario.
    front: bool,
    /// Se ofrece no dejar abrir mas, y esta marcado.
    offer_mute: bool,
    mute: bool,
    stop: Stop,
    /// Es el del navegador para reenviar un formulario (ver `repost`).
    pub(crate) resend: Option<std::sync::Arc<crate::repost::Sent>>,
    /// Es el del navegador antes de dar una carpeta: el numero de su selector.
    pub(crate) upload: Option<u32>,
}

impl PageDialog {
    pub(crate) fn new(page: PageId, id: u32, kind: DialogKind, message: &str, origin: String, default_text: &str) -> PageDialog {
        let cut = |t: &str| t.chars().take(MAX_TEXT).collect::<String>();
        PageDialog {
            page,
            id,
            kind,
            // Saltos de linea como manda HTML.
            message: cut(&cut(message).replace("\r\n", "\n").replace('\r', "\n")),
            origin,
            embedded: false,
            edit: TextEdit::new(&cut(default_text)),
            doc: None,
            answered: false,
            front: false,
            offer_mute: false,
            mute: false,
            stop: Stop::Ok,
            resend: None,
            upload: None,
        }
    }

    /// El de dar una carpeta al selector `chooser`: como en Chrome parte de Cancelar, para que un
    /// Intro mantenido no la de entera.
    pub(crate) fn for_folder(mut self, chooser: u32) -> PageDialog {
        self.upload = Some(chooser);
        self.stop = Stop::Cancel;
        self
    }

    /// Uno sin script que espere, para revisar su aspecto (ver `testmode`).
    pub(crate) fn without_script(mut self, doc: Option<DocumentId>) -> PageDialog {
        self.doc = doc;
        self.answered = true;
        self
    }

    /// Las lineas del titulo, que dicen quien habla; `fits`, si un texto cabe en una. El de salida
    /// es del navegador y su titulo va en `origin` (ver `app::leave`).
    pub(crate) fn title(&self, fits: impl Fn(&str) -> bool) -> Vec<String> {
        if self.kind == DialogKind::BeforeUnload || self.resend.is_some() || self.upload.is_some() {
            return vec![self.origin.clone()];
        }
        match (self.origin.as_str(), self.embedded) {
            ("null", false) => vec![s::THIS_PAGE_SAYS.to_string()],
            ("null", true) => vec![s::EMBEDDED_PAGE_SAYS.to_string()],
            (from, false) => origin::lines(from, s::page_says, fits),
            (from, true) => origin::lines(from, s::embedded_page_says, fits),
        }
    }

    /// Las paradas del tabulador, en orden.
    fn stops(&self) -> impl Iterator<Item = Stop> {
        let cancel = self.kind != DialogKind::Alert;
        [Some(Stop::Ok), cancel.then_some(Stop::Cancel), self.offer_mute.then_some(Stop::Mute)].into_iter().flatten()
    }
}

/// Los dialogos que lleva abiertos el documento de una pestana.
#[derive(Clone, Debug, Default)]
pub struct DialogLog {
    doc: Option<(PageId, Option<DocumentId>)>,
    shown: u32,
    muted: bool,
}

/// Ordenes de teclado de la ventana que valen con un dialogo delante.
fn leaves_dialog(c: &Cmd) -> bool {
    matches!(
        c,
        Cmd::NewTab
            | Cmd::NewWindow
            | Cmd::NewIncognito
            | Cmd::ReopenClosed
            | Cmd::CloseTab(_)
            | Cmd::CloseWindow
            | Cmd::PrevTab
            | Cmd::NextTab
            | Cmd::MoveActive(_)
            | Cmd::SelectTab(_)
            | Cmd::LastTab
            | Cmd::Back
            | Cmd::Forward
            | Cmd::Home
            | Cmd::Reload
            | Cmd::HardReload
    )
}

impl App {
    /// Si un dialogo de la pestana `t` de la ventana `w` se veria.
    fn dialog_in_front(&self, w: usize, t: usize) -> bool {
        let win = &self.windows[w];
        t == win.active && !win.win.is_minimized() && self.windows.iter().all(|o| o.focus_seq <= win.focus_seq)
    }

    /// La pagina de la pestana `t` pide un dialogo, y su script espera.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn page_dialog(
        &mut self,
        w: usize,
        t: usize,
        page: PageId,
        id: u32,
        kind: DialogKind,
        message: &str,
        default_text: &str,
        (origin, embedded): (String, bool),
    ) {
        let front = self.dialog_in_front(w, t);
        let doc = self.s.procs.page_doc(page);
        let tab = &mut self.windows[w].tabs[t];
        if tab.dialog_log.doc != Some((page, doc)) {
            tab.dialog_log = DialogLog { doc: Some((page, doc)), ..DialogLog::default() };
        }
        // Con uno del navegador delante, o sin permiso para mas, se descarta.
        let dropped =
            tab.dialog_log.muted || tab.dialog.as_ref().is_some_and(|d| d.kind == DialogKind::BeforeUnload || d.resend.is_some() || d.upload.is_some());
        if dropped || (!front && kind != DialogKind::Alert) {
            return self.s.procs.dialog_reply(page, id, false, None);
        }
        let mut d = PageDialog::new(page, id, kind, message, origin, default_text);
        d.doc = doc;
        d.embedded = embedded;
        d.offer_mute = tab.dialog_log.shown > 0;
        tab.dialog_log.shown = tab.dialog_log.shown.saturating_add(1);
        if !front {
            d.answered = true;
            self.s.procs.dialog_reply(page, id, true, None);
        }
        tab.dialog = Some(d);
        self.settle_dialogs();
        self.windows[w].redraw();
    }

    /// Lo que cambia para los dialogos al cambiar de pestana o de ventana, minimizar o irse el
    /// documento. Se llama tras cada tanda de sucesos.
    pub(crate) fn settle_dialogs(&mut self) {
        for w in 0..self.windows.len() {
            for t in 0..self.windows[w].tabs.len() {
                let front = self.dialog_in_front(w, t);
                let Some(d) = &self.windows[w].tabs[t].dialog else { continue };
                if d.kind == DialogKind::BeforeUnload {
                    continue;
                }
                let (page, id, answered, was) = (d.page, d.id, d.answered, d.front);
                // Ya no estan el documento o el marco que lo abrio: no hay a quien contestar.
                let gone = self.s.procs.page_doc(page) != d.doc || (!answered && !self.s.procs.dialog_waiting(page, id));
                // Al dejar de estar delante se cancelan, salvo los `alert` y el de reenviar, que esperan.
                let stays = d.kind == DialogKind::Alert || d.resend.is_some() || d.upload.is_some();
                if gone || (was && !front && !stays) {
                    self.drop_dialog(w, t);
                } else if front != was {
                    if !front && !answered {
                        self.s.procs.dialog_reply(page, id, true, None);
                    }
                    let win = &mut self.windows[w];
                    if let Some(d) = &mut win.tabs[t].dialog {
                        d.front = front;
                        d.answered |= !front;
                    }
                    if front {
                        win.blur_omnibox();
                        win.focus = Focus::Dialog;
                    }
                    win.redraw();
                }
            }
        }
    }

    /// Quita el dialogo de la pagina de la pestana `t`, cancelandolo si su script espera. El de
    /// salida se queda.
    pub(crate) fn drop_dialog(&mut self, w: usize, t: usize) {
        let tab = &mut self.windows[w].tabs[t];
        if tab.dialog.as_ref().is_none_or(|d| d.kind == DialogKind::BeforeUnload) {
            return;
        }
        let Some(d) = tab.dialog.take() else { return };
        if let Some(chooser) = d.upload {
            self.s.procs.folder_confirmed(chooser, false);
        }
        if !d.answered {
            self.s.procs.dialog_reply(d.page, d.id, false, None);
        }
        let win = &mut self.windows[w];
        if t == win.active && win.focus == Focus::Dialog {
            win.focus = Focus::Content;
        }
        win.redraw();
    }

    /// El usuario contesto el dialogo de la pagina que tiene delante en la ventana `w`.
    pub(crate) fn dialog_answered(&mut self, w: usize, accepted: bool, text: Option<String>) {
        let win = &mut self.windows[w];
        let tab = win.tab_mut();
        if let Some(d) = tab.dialog.take() {
            tab.dialog_log.muted |= d.mute;
            if let Some(sent) = &d.resend {
                win.focus = Focus::Content;
                win.redraw();
                return self.resend_answered(w, sent, accepted);
            }
            if let Some(chooser) = d.upload {
                self.s.procs.folder_confirmed(chooser, accepted);
            }
            if !d.answered {
                let text = (d.kind == DialogKind::Prompt && accepted).then_some(text).flatten();
                self.s.procs.dialog_reply(d.page, d.id, accepted, text);
            }
        }
        win.focus = Focus::Content;
        win.redraw();
    }
}

impl BrowserWindow {
    /// El dialogo sobre el contenido `c`.
    pub(crate) fn paint_dialog(&self, p: &mut Painter<'_, Hit>, t: &Theme, c: Rect, d: &PageDialog) {
        let w = WIDTH.min(c.w - 24.0);
        let x = c.x + (c.w - w) / 2.0;
        p.rect(c, Color::rgba(0, 0, 0, 0x30));
        p.hit(c, Hit::Overlay);
        let fonts = p.fonts;
        // Una palabra mas ancha que el dialogo se parte.
        let fits = |l: &str| fonts.measure(l, 13.0, false) <= w - 48.0;
        let wrapped = crate::ui::wrap(fonts, &d.message, 13.0, w - 48.0);
        let lines: Vec<String> = wrapped.iter().take(MAX_LINES + 1).flat_map(|l| origin::break_line(l, fits)).collect();
        let leave = d.kind == DialogKind::BeforeUnload;
        let title = d.title(|l| fonts.measure(l, 15.0, true) <= w - 48.0);
        let extra = 22.0 * (title.len() - 1) as f32;
        let prompt = d.kind == DialogKind::Prompt;
        let below = if prompt { 44.0 } else { 0.0 } + if d.offer_mute { 30.0 } else { 0.0 };
        let h = 110.0 + extra + lines.len().min(MAX_LINES) as f32 * 19.0 + below;
        let r = Rect::new(x, c.y + 12.0, w, h);
        p.shadow(r, 10.0, 18.0, t.shadow);
        p.rrect(r, 10.0, t.menu);
        p.hit(r, Hit::Overlay);
        for (i, line) in title.iter().enumerate() {
            p.text_in(line, Rect::new(r.x + 24.0, r.y + 16.0 + i as f32 * 22.0, w - 48.0, 24.0), 15.0, t.text, true, Align::Left);
        }
        let mut y = r.y + 50.0 + extra;
        for (i, line) in lines.iter().take(MAX_LINES).enumerate() {
            let cut = i + 1 == MAX_LINES && lines.len() > MAX_LINES;
            let shown = if cut { format!("{line}…") } else { line.clone() };
            p.text_in(&shown, Rect::new(r.x + 24.0, y, w - 48.0, 19.0), 13.0, t.text, false, Align::Left);
            y += 19.0;
        }
        let focused = self.focus == Focus::Dialog;
        if prompt {
            let f = Rect::new(r.x + 24.0, y + 6.0, w - 48.0, 32.0);
            let on = focused && d.stop == Stop::Ok;
            p.stroke_rrect(f, 6.0, if on { 2.0 } else { 1.0 }, if on { t.focus_ring } else { t.separator });
            p.b.push_clip_rect(f);
            let tw = p.text_in(&d.edit.text, Rect::new(f.x + 8.0, f.y, f.w - 16.0, f.h), 13.0, t.text, false, Align::Left);
            p.rect(Rect::new(f.x + 8.0 + tw, f.y + 7.0, 1.0, f.h - 14.0), t.text);
            p.b.pop_clip();
            p.hit(f, Hit::DialogField);
            y += 44.0;
        }
        if d.offer_mute {
            let tick = Rect::new(r.x + 24.0, y + 11.0, 14.0, 14.0);
            p.stroke_rrect(tick, 3.0, 1.0, t.text_dim);
            if d.mute {
                p.rrect(tick.inflate(-3.0, -3.0), 1.0, t.accent);
            }
            let label = Rect::new(r.x + 46.0, y + 8.0, w - 70.0, 20.0);
            p.text_in(s::DIALOG_MUTE, label, 12.0, t.text, false, Align::Left);
            let row = Rect::new(r.x + 20.0, y + 6.0, w - 40.0, 24.0);
            if focused && d.stop == Stop::Mute {
                p.stroke_rrect(row, 6.0, 2.0, t.focus_ring);
            }
            p.hit(row, Hit::DialogMute);
        }
        let by = r.bottom() - 48.0;
        let reload = leave && d.origin == **s::LEAVE_RELOAD_TITLE;
        let ok = match leave {
            true if reload => s::LEAVE_RELOAD,
            true => s::LEAVE,
            false if d.resend.is_some() => s::RESEND,
            false if d.upload.is_some() => s::UPLOAD,
            false => s::OK,
        };
        let ow = if reload || d.resend.is_some() { 140.0 } else { 90.0 };
        let ok_at = Rect::new(r.right() - 24.0 - ow, by, ow, 34.0);
        let cancel_at = Rect::new(r.right() - 24.0 - ow - 100.0, by, 92.0, 34.0);
        self.button(p, t, ok_at, ok, Hit::DialogOk, true);
        if d.kind != DialogKind::Alert {
            self.button(p, t, cancel_at, s::CANCEL, Hit::DialogCancel, false);
        }
        let ring = match d.stop {
            Stop::Ok if !prompt => Some(ok_at),
            Stop::Cancel => Some(cancel_at),
            _ => None,
        };
        if let Some(b) = ring.filter(|_| focused) {
            p.stroke_rrect(b.inflate(2.0, 2.0), b.h / 2.0 + 2.0, 2.0, t.focus_ring);
        }
    }

    /// Una tecla con el dialogo de la pestana delante.
    pub(crate) fn dialog_key(&mut self, s: &Shared, k: &KeyEvent, out: &mut Vec<Cmd>) {
        // Las de la ventana y sus pestanas siguen valiendo, como en Chrome.
        if let Some(c) = commands::accelerator(k, false)
            && leaves_dialog(&c)
        {
            return out.push(c);
        }
        if (k.mods.ctrl && k.key == 0x4C) || (k.mods.alt && k.key == 0x44) || k.key == 0x75 {
            return self.focus_omnibox(None);
        }
        let back = k.mods.shift;
        let Some(d) = &self.tab().dialog else { return };
        let (stop, field) = (d.stop, d.kind == DialogKind::Prompt && d.stop == Stop::Ok);
        let stops: Vec<Stop> = d.stops().collect();
        match k.key {
            vk::TAB => {
                let at = stops.iter().position(|x| *x == stop).unwrap_or(0);
                let next = stops[(at + if back { stops.len() - 1 } else { 1 }) % stops.len()];
                self.focus = Focus::Dialog;
                if let Some(d) = &mut self.tab_mut().dialog {
                    d.stop = next;
                }
            }
            vk::SPACE if stop == Stop::Mute => self.toggle_mute(),
            vk::RETURN | vk::ESCAPE => self.press_answer(s, k, k.key == vk::ESCAPE || stop == Stop::Cancel, out),
            vk::SPACE if !field => self.press_answer(s, k, stop == Stop::Cancel, out),
            _ => {
                let clip = s.clipboard;
                if let Some(d) = &mut self.tab_mut().dialog {
                    Self::edit_key(&mut d.edit, k, clip);
                }
            }
        }
        self.redraw();
    }

    fn press_answer(&mut self, s: &Shared, k: &KeyEvent, cancel: bool, out: &mut Vec<Cmd>) {
        self.question.press_key(s.clock.now(), k.repeat);
        self.activate(s, if cancel { Hit::DialogCancel } else { Hit::DialogOk }, false, out);
    }

    /// Texto escrito con el foco en el dialogo: solo lo recibe el campo de `prompt`.
    pub(crate) fn dialog_text(&mut self, t: &str) {
        if let Some(d) = &mut self.tab_mut().dialog
            && d.stop == Stop::Ok
        {
            d.edit.insert(t);
        }
        self.redraw();
    }

    /// Clic en el campo de `prompt`.
    pub(crate) fn dialog_field(&mut self) {
        self.focus = Focus::Dialog;
        if let Some(d) = &mut self.tab_mut().dialog {
            d.stop = Stop::Ok;
        }
        self.redraw();
    }

    pub(crate) fn toggle_mute(&mut self) {
        if let Some(d) = &mut self.tab_mut().dialog {
            d.mute = d.offer_mute && !d.mute;
        }
        self.redraw();
    }
}
