//! El portapapeles entre el motor y los mensajes del navegador: los pixeles de una imagen viajan
//! en trozos antes del mensaje que la describe.

use rsm_engine::host::{Clipboard, ClipboardImage, ClipboardOutcome};
use rsm_protocol::{Bytes, ClipboardData, ClipboardStatus, DocumentId, PageId, ToBrowser, limits};

/// Encola la escritura de `c`, recortada a los limites del protocolo.
pub(super) fn send(out: &mut Vec<ToBrowser>, page: PageId, doc: DocumentId, command_id: u32, request: u32, c: Clipboard) {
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
        if data.pixel_bytes() == Some(i.bgra.len()) {
            out.extend(i.bgra.chunks(limits::MAX_CLIPBOARD_CHUNK).map(|p| ToBrowser::ClipboardPixels { page, data: Bytes(p.to_vec()) }));
        } else {
            (data.width, data.height) = (0, 0);
        }
    }
    out.push(ToBrowser::ClipboardWrite { page, doc, command_id, request, data });
}

/// Guarda un trozo de pixeles que llega; lo que pasa del tope deja la imagen sin efecto.
pub(super) fn chunk(pixels: &mut Vec<u8>, data: &[u8]) {
    if pixels.len() + data.len() <= limits::MAX_CLIPBOARD_PIXELS {
        pixels.extend_from_slice(data);
    } else {
        pixels.clear();
    }
}

/// Lo que describe `data`, con los pixeles que llegaron antes (la imagen solo si estan todos).
pub(super) fn receive(pixels: &mut Vec<u8>, data: ClipboardData) -> Clipboard {
    let bgra = std::mem::take(pixels);
    let image = (data.width > 0 && data.pixel_bytes() == Some(bgra.len())).then_some(ClipboardImage { width: data.width, height: data.height, bgra });
    Clipboard { text: data.text, html: data.html, image }
}

pub(super) fn outcome(status: ClipboardStatus, data: Clipboard) -> ClipboardOutcome {
    match status {
        ClipboardStatus::Ok => ClipboardOutcome::Ok(data),
        ClipboardStatus::Blocked => ClipboardOutcome::Blocked,
        ClipboardStatus::NotAllowed => ClipboardOutcome::NotAllowed,
        ClipboardStatus::NotFocused => ClipboardOutcome::NotFocused,
        ClipboardStatus::Failed => ClipboardOutcome::Failed,
    }
}
