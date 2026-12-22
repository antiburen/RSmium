//! El portapapeles de una pagina: lo que viaja entre los scripts (imagen en PNG) y el anfitrion
//! (pixeles BGRA sin premultiplicar), y las ordenes Copiar, Cortar y Pegar del usuario con sus
//! eventos.

use crate::forms::Kind;
use crate::hooks::DomEvent;
use crate::host::{EditCommand, Host};
use crate::limits::{MAX_CLIPBOARD_PIXELS, MAX_CLIPBOARD_SIDE, MAX_CLIPBOARD_TEXT, MAX_FIELD};
use crate::page::Doc;
use crate::util::truncate;
use rsm_dom::NodeId;
use rsm_webapi as w;

/// Contenido del portapapeles.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Clipboard {
    pub text: Option<String>,
    pub html: Option<String>,
    pub image: Option<ClipboardImage>,
}

/// Imagen del portapapeles: `width * height * 4` bytes BGRA sin premultiplicar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardImage {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Como acaba una peticion de `navigator.clipboard`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardOutcome {
    /// Hecho; al leer, con lo que habia.
    Ok(Clipboard),
    /// El usuario no lo permite.
    Blocked,
    /// No se dan las condiciones (contexto, politica de permisos o gesto).
    NotAllowed,
    NotFocused,
    Failed,
}

/// Lo que un script quiere hacer con el portapapeles, hasta que se entrega al anfitrion.
pub(crate) enum ClipboardOp {
    /// (peticion de `navigator.clipboard`, o 0 si no espera respuesta; contenido).
    Write(u32, Clipboard),
    /// (peticion; si hace falta la imagen).
    Read(u32, bool),
}

impl ClipboardOp {
    pub fn bytes(&self) -> usize {
        match self {
            ClipboardOp::Write(_, c) => {
                c.text.as_ref().map_or(0, String::len) + c.html.as_ref().map_or(0, String::len) + c.image.as_ref().map_or(0, |i| i.bgra.len())
            }
            ClipboardOp::Read(..) => 0,
        }
    }
}

fn fits(text: Option<&String>, html: Option<&String>) -> bool {
    text.map_or(0, String::len) + html.map_or(0, String::len) <= MAX_CLIPBOARD_TEXT
}

/// Lo que escribe un script; `None` si pasa de los limites o el PNG no se puede leer.
pub(crate) fn from_web(d: w::ClipboardData) -> Option<Clipboard> {
    if !fits(d.text.as_ref(), d.html.as_ref()) {
        return None;
    }
    let image = match d.png {
        Some(png) => Some(decode(&png)?),
        None => None,
    };
    Some(Clipboard { text: d.text, html: d.html, image })
}

fn decode(png: &[u8]) -> Option<ClipboardImage> {
    if rsm_image::detect(png) != Some(rsm_image::Format::Png) {
        return None;
    }
    let limits = rsm_image::Limits { max_pixels: (MAX_CLIPBOARD_PIXELS / 4) as u64, max_bytes: MAX_CLIPBOARD_PIXELS as u64, max_dimension: MAX_CLIPBOARD_SIDE };
    let img = rsm_image::decode(png, &limits).ok().filter(|i| i.complete)?;
    let mut bgra = img.rgba;
    for p in bgra.as_chunks_mut::<4>().0 {
        let a = u32::from(p[3]);
        if a != 0 && a != 255 {
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
        p.swap(0, 2);
    }
    Some(ClipboardImage { width: img.width, height: img.height, bgra })
}

/// Lo que se le da a un script. Una imagen o un texto fuera de limites no se entregan.
pub(crate) fn to_web(c: &Clipboard) -> w::ClipboardData {
    let text = fits(c.text.as_ref(), c.html.as_ref());
    let png = c.image.as_ref().filter(|i| i.bgra.len() <= MAX_CLIPBOARD_PIXELS && i.width.max(i.height) <= MAX_CLIPBOARD_SIDE).and_then(|i| {
        let mut rgba = i.bgra.clone();
        for p in rgba.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        rsm_image::encode_png(i.width, i.height, &rgba, rsm_image::PixelFormat::Straight).ok()
    });
    w::ClipboardData { text: c.text.clone().filter(|_| text), html: c.html.clone().filter(|_| text), png }
}

pub(crate) fn outcome_to_web(o: &ClipboardOutcome) -> w::ClipboardOutcome {
    match o {
        ClipboardOutcome::Ok(c) => w::ClipboardOutcome::Ok(to_web(c)),
        ClipboardOutcome::Blocked => w::ClipboardOutcome::Blocked,
        ClipboardOutcome::NotAllowed => w::ClipboardOutcome::NotAllowed,
        ClipboardOutcome::NotFocused => w::ClipboardOutcome::NotFocused,
        ClipboardOutcome::Failed => w::ClipboardOutcome::Failed,
    }
}

impl Doc {
    /// El elemento que recibe `copy`, `cut` y `paste`: el campo con el foco, donde empieza lo
    /// seleccionado o el elemento con el foco.
    fn clipboard_target(&self) -> Option<NodeId> {
        let field = self.view.ui.focus.filter(|n| self.kind(*n).is_some_and(Kind::is_text));
        field.or_else(|| self.view.selection.map(|s| s.focus.node)).or(self.view.ui.focus)
    }

    /// El evento `copy`, `cut` o `paste`, si el documento tiene scripts (ver
    /// [`w::Window::clipboard_event`]).
    fn clipboard_event(&mut self, kind: &'static str, data: w::ClipboardData) -> (bool, w::ClipboardData) {
        if !self.dom.scripted() {
            return Default::default();
        }
        let mut target = self.clipboard_target();
        // La seleccion empieza en un nodo de texto: el evento va a su elemento.
        if let Some(n) = target
            && self.dom.doc().element(n).is_none()
        {
            target = self.dom.doc().get(n).and_then(|x| x.parent());
        }
        self.js(move |w| w.clipboard_event(target, kind, &data)).unwrap_or_default()
    }

    /// Copiar, Cortar o Pegar. Un oyente que cancela el evento decide lo que se copia (con
    /// `clipboardData`) o impide que se pegue.
    pub(crate) fn clipboard_command(&mut self, host: &mut dyn Host, command: EditCommand, command_id: u32, data: Option<&Clipboard>) {
        if command == EditCommand::Paste {
            let empty = Clipboard::default();
            let data = data.unwrap_or(&empty);
            let (prevented, _) = self.clipboard_event("paste", to_web(data));
            if !prevented {
                if let Some(n) = self.editing() {
                    if let Some(t) = data.text.as_deref() {
                        self.insert_as(n, truncate(t, MAX_FIELD), "insertFromPaste");
                    }
                } else if self.editing_root().is_some() {
                    let text = data.text.as_deref().map(|t| truncate(t, MAX_FIELD).to_string());
                    let html = data.html.as_deref().map(|t| truncate(t, MAX_FIELD).to_string());
                    if text.is_some() || html.is_some() {
                        self.user_edit("insertFromPaste", text, html, None);
                    }
                }
            }
            return;
        }
        let cut = command == EditCommand::Cut;
        let (prevented, set) = self.clipboard_event(if cut { "cut" } else { "copy" }, w::ClipboardData::default());
        if prevented {
            if let Some(c) = from_web(set).filter(|c| *c != Clipboard::default()) {
                host.clipboard_write(command_id, 0, c);
            }
            return;
        }
        let text = self.selected_text();
        if text.is_empty() {
            return;
        }
        host.clipboard_write(command_id, 0, Clipboard { text: Some(text), ..Clipboard::default() });
        if cut && let Some(n) = self.editing() {
            let changed = self.view.shared.forms.borrow_mut().get_mut(n).is_some_and(|c| c.edit.insert("", None));
            self.after_edit_as(n, changed, DomEvent::Input("deleteByCut"));
        } else if cut
            && self.editing_root().is_some()
            && let Some(s) = self.view.selection
        {
            let target = s.ordered(self.dom.doc());
            self.user_edit("deleteByCut", None, None, Some(target));
        }
    }
}
