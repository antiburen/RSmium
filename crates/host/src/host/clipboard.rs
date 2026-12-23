//! El portapapeles de las paginas. El renderer es hostil: aqui se vuelve a comprobar el contexto
//! seguro, la politica de permisos, el foco del teclado y la pulsacion, y leer acaba siempre en
//! una decision del usuario (la toma la aplicacion, con [`PageEvent::Permission`]).

use super::{PageEvent, Processes};
use rsm_net::permissions_policy::Feature;
use rsm_protocol::{ClipboardData, ClipboardStatus, DocumentId, EditCommand, MediaMenuAction, PageId, PermissionKind, RequestId, ToRenderer, limits};
use rsm_sys::window::Image;
use rsm_sys::window::clipboard::Contents;
use std::time::Instant;

/// Escrituras que admite cada pulsacion.
const MAX_WRITES_PER_GESTURE: u32 = 16;
/// Lecturas de una pestana esperando respuesta.
const MAX_READS: usize = 16;
/// Ordenes de Copiar y Cortar de una pagina esperando respuesta.
const MAX_PENDING_EDITS: usize = 16;
/// Los numeros de las preguntas de lectura no se cruzan con los que eligen las paginas.
const READ_IDS: u32 = 1 << 31;

/// Lo del portapapeles de una pagina. Vale para el documento `doc`.
#[derive(Default)]
pub(crate) struct PageClipboard {
    doc: DocumentId,
    /// Pixeles que van llegando de la imagen de la siguiente escritura.
    pixels: Vec<u8>,
    /// Pulsacion y escrituras hechas con ella.
    writes: (Option<Instant>, u32),
    /// En la pagina de nivel superior: preguntas de lectura de su arbol sin contestar.
    reads: Vec<Read>,
    next_read: u32,
}

struct Read {
    id: u32,
    /// Quien pregunto, con su documento y su numero.
    page: PageId,
    doc: DocumentId,
    request: u32,
    image: bool,
}

impl Processes {
    fn page_clipboard(&mut self, page: PageId) -> Option<&mut PageClipboard> {
        let p = self.pages.get_mut(&page)?;
        if p.clip.doc != p.doc {
            p.clip = PageClipboard { doc: p.doc, next_read: p.clip.next_read, ..PageClipboard::default() };
        }
        Some(&mut p.clip)
    }

    /// El teclado de la pestana esta en `page` o en uno de sus marcos (`document.hasFocus()`).
    fn clipboard_focus(&self, page: PageId) -> bool {
        self.page_within(self.focus_page(self.top_of(page)), page)
    }

    /// El documento de `page` es un contexto seguro (el y la ventana superior).
    fn clipboard_secure(&self, page: PageId) -> bool {
        let secure = |id: PageId| {
            self.pages
                .get(&id)
                .and_then(|p| p.ctx.as_ref())
                .is_some_and(|c| c.url.origin().is_potentially_trustworthy() || c.origin.is_potentially_trustworthy())
        };
        secure(page) && secure(self.top_of(page))
    }

    fn clipboard_policy(&self, page: PageId, feature: Feature) -> bool {
        self.pages.get(&page).and_then(|p| p.ctx.as_ref()).is_some_and(|c| c.policy.enabled(feature))
    }

    pub(crate) fn recent_input(&self, page: PageId) -> Option<Instant> {
        self.pages.get(&page).and_then(|p| p.last_input).filter(|t| t.elapsed() < self.cfg.user_activation)
    }

    /// Un trozo de imagen: solo se guarda si la pagina podria escribirlo.
    pub(crate) fn on_clipboard_pixels(&mut self, page: PageId, data: &[u8]) {
        let expected = self.pages.get(&page).is_some_and(|p| !p.pending_edits.is_empty()) || self.recent_input(page).is_some();
        let Some(c) = self.page_clipboard(page) else { return };
        if expected && c.pixels.len() + data.len() <= limits::MAX_CLIPBOARD_PIXELS {
            c.pixels.extend_from_slice(data);
        } else {
            c.pixels = Vec::new();
        }
    }

    pub(crate) fn on_clipboard_write(&mut self, page: PageId, command_id: u32, request: u32, data: ClipboardData, out: &mut Vec<PageEvent>) {
        let top = self.top_of(page);
        let Some(c) = self.page_clipboard(page) else { return };
        let bytes = std::mem::take(&mut c.pixels);
        let Some(doc) = self.pages.get(&page).map(|p| p.doc) else { return };
        let allowed = if command_id != 0 {
            // La respuesta a una orden de Copiar o Cortar que mando el navegador, y solo una por
            // orden. El renderer contesta en orden: las anteriores ya no tendran respuesta.
            let Some(p) = self.pages.get_mut(&page) else { return };
            match p.pending_edits.iter().position(|(id, _)| *id == command_id) {
                Some(i) if p.pending_edits.drain(..=i).next_back().is_some_and(|(_, t)| t.elapsed() < self.cfg.user_activation) => Ok(()),
                _ => Err(ClipboardStatus::NotAllowed),
            }
        } else if !self.clipboard_focus(page) {
            Err(ClipboardStatus::NotFocused)
        } else if request != 0 && !(self.clipboard_secure(page) && self.clipboard_policy(page, Feature::ClipboardWrite)) {
            Err(ClipboardStatus::NotAllowed)
        } else {
            let gesture = self.recent_input(page);
            match (gesture, self.page_clipboard(page)) {
                (Some(g), Some(c)) => {
                    if c.writes.0 != Some(g) {
                        c.writes = (Some(g), 0);
                    }
                    c.writes.1 += 1;
                    if c.writes.1 <= MAX_WRITES_PER_GESTURE { Ok(()) } else { Err(ClipboardStatus::NotAllowed) }
                }
                _ => Err(ClipboardStatus::NotAllowed),
            }
        };
        match allowed {
            Ok(()) => {
                let image = (data.width > 0 && data.pixel_bytes() == Some(bytes.len())).then(|| Image {
                    width: data.width,
                    height: data.height,
                    pixels: bytes.as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes(*p)).collect(),
                });
                let data = Contents { text: data.text, html: data.html, image };
                out.push(PageEvent::Clipboard { page: top, data, reply: (request != 0).then_some((page, doc, request)) });
            }
            Err(status) if request != 0 => {
                self.send_page(page, ToRenderer::ClipboardReply { page, doc, request, status, data: ClipboardData::default() });
            }
            Err(_) => {}
        }
    }

    pub(crate) fn on_clipboard_read(&mut self, page: PageId, request: u32, image: bool, out: &mut Vec<PageEvent>) {
        let top = self.top_of(page);
        let Some(doc) = self.pages.get(&page).map(|p| p.doc) else { return };
        let Some(origin) = self.pages.get(&top).and_then(|p| p.ctx.as_ref()).map(|c| c.origin.clone()) else { return };
        let refused = if !self.clipboard_focus(page) {
            Some(ClipboardStatus::NotFocused)
        } else if origin.is_opaque() || !self.clipboard_secure(page) || !self.clipboard_policy(page, Feature::ClipboardRead) {
            Some(ClipboardStatus::NotAllowed)
        } else {
            None
        };
        let id = match (refused, self.page_clipboard(top)) {
            (None, Some(c)) if c.reads.len() < MAX_READS => {
                c.next_read = c.next_read.wrapping_add(1) % READ_IDS;
                let id = READ_IDS + c.next_read;
                c.reads.push(Read { id, page, doc, request, image });
                Ok(id)
            }
            _ => Err(refused.unwrap_or(ClipboardStatus::NotAllowed)),
        };
        match id {
            Ok(id) => out.push(PageEvent::Permission { page: top, request: id, kind: PermissionKind::ClipboardRead, origin }),
            Err(status) => {
                self.send_page(page, ToRenderer::ClipboardReply { page, doc, request, status, data: ClipboardData::default() });
            }
        }
    }

    /// La respuesta a la pregunta `id` de leer el portapapeles: lo que hay, o por que no.
    pub fn clipboard_read_reply(&mut self, top: PageId, id: RequestId, result: Result<Contents, ClipboardStatus>) {
        let Some(c) = self.page_clipboard(top) else { return };
        let Some(i) = c.reads.iter().position(|r| r.id == id) else { return };
        let r = c.reads.remove(i);
        // El documento que pregunto pudo irse.
        if self.pages.get(&r.page).is_none_or(|p| p.doc != r.doc) {
            return;
        }
        let (status, mut contents) = match result {
            Ok(c) => (ClipboardStatus::Ok, c),
            Err(s) => (s, Contents::default()),
        };
        if !r.image {
            contents.image = None;
        }
        let data = self.send_pixels(r.page, contents);
        self.send_page(r.page, ToRenderer::ClipboardReply { page: r.page, doc: r.doc, request: r.request, status, data });
    }

    /// Como acabo la escritura de un [`PageEvent::Clipboard`] con `reply`.
    pub fn clipboard_write_reply(&mut self, (page, doc, request): (PageId, DocumentId, u32), status: ClipboardStatus) {
        if self.pages.get(&page).is_some_and(|p| p.doc == doc) {
            self.send_page(page, ToRenderer::ClipboardReply { page, doc, request, status, data: ClipboardData::default() });
        }
    }

    /// Ejecuta una orden de edicion; `contents` es el portapapeles al pegar.
    pub fn edit(&mut self, page: PageId, command: EditCommand, contents: Option<Contents>) {
        // Las ordenes de edicion van al marco que tiene el teclado.
        let page = self.focus_page(page);
        let id = self.next_edit;
        self.next_edit += 1;
        if let Some(p) = self.pages.get_mut(&page) {
            // Cada Copiar o Cortar espera la suya: otra orden antes de la respuesta no la anula.
            if matches!(command, EditCommand::Copy | EditCommand::Cut) {
                p.pending_edits.retain(|(_, t)| t.elapsed() < self.cfg.user_activation);
                if p.pending_edits.len() == MAX_PENDING_EDITS {
                    p.pending_edits.pop_front();
                }
                p.pending_edits.push_back((id, Instant::now()));
            }
            p.last_input = Some(Instant::now());
        }
        let data = self.send_pixels(page, contents.unwrap_or_default());
        self.send_page(page, ToRenderer::Edit { page, command, command_id: id, data });
    }

    /// Lo elegido en el menu contextual de un medio del marco `frame`. Cuenta como un gesto del
    /// usuario en el, como una orden de edicion.
    pub fn media_menu(&mut self, frame: PageId, action: MediaMenuAction) {
        if let Some(p) = self.pages.get_mut(&frame) {
            p.last_input = Some(Instant::now());
            self.send_page(frame, ToRenderer::MediaMenu { page: frame, action });
        }
    }

    /// Manda los pixeles de la imagen de `c` y devuelve lo que la describe, dentro de los limites
    /// del protocolo: lo que no cabe se recorta (texto) o no va (HTML e imagen).
    fn send_pixels(&mut self, page: PageId, c: Contents) -> ClipboardData {
        let mut data = ClipboardData { text: c.text, html: c.html, ..ClipboardData::default() };
        let len = |s: &Option<String>| s.as_ref().map_or(0, String::len);
        if len(&data.text) + len(&data.html) > limits::MAX_CLIPBOARD_TEXT {
            data.html = None;
        }
        if let Some(t) = &mut data.text {
            t.truncate(t.floor_char_boundary(limits::MAX_CLIPBOARD_TEXT));
        }
        if let Some(i) = c.image {
            (data.width, data.height) = (i.width, i.height);
            if data.pixel_bytes() == i.pixels.len().checked_mul(4) {
                for chunk in i.pixels.chunks(limits::MAX_CLIPBOARD_CHUNK / 4) {
                    let bytes = chunk.iter().flat_map(|p| p.to_le_bytes()).collect();
                    self.send_page(page, ToRenderer::ClipboardPixels { page, data: rsm_protocol::Bytes(bytes) });
                }
            } else {
                (data.width, data.height) = (0, 0);
            }
        }
        data
    }
}
