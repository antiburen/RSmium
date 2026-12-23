//! Lo que pasa entre una pagina y el historial de su pestana: las entradas que ve y el
//! desplazamiento que el navegador recuerda de ellas.

use crate::renderer::engine::EngineHost;
use rsm_engine::Page;

/// Las entradas del historial como las espera la API de la pagina.
pub(crate) fn list(v: rsm_protocol::HistoryView) -> rsm_webapi::HistoryList {
    let entry = |e: rsm_protocol::HistoryItem| rsm_webapi::HistoryEntry { key: e.key, id: e.id, url: e.url, same_document: e.same_document, state: e.state.0 };
    rsm_webapi::HistoryList {
        entries: v.entries.into_iter().map(entry).collect(),
        current: v.current,
        position: v.position,
        length: v.length,
        history_state: v.history_state.0,
        from: v.from.map(entry),
        kind: v.kind.min(3) as u8,
    }
}

/// El desplazamiento que ya sabe el navegador.
#[derive(Default)]
pub(crate) struct Scroll((f32, f32));

impl Scroll {
    /// Documento nuevo: si vuelve a una entrada del historial, a donde se dejo.
    pub(crate) fn load(&mut self, page: &mut Page, to: Option<(f32, f32)>) {
        self.0 = (0.0, 0.0);
        page.restore_scroll(to);
    }

    /// Cuenta al navegador donde esta el documento, si ha cambiado.
    pub(crate) fn report(&mut self, page: &mut Page, host: &mut dyn EngineHost) {
        if let Some(at) = page.saved_scroll()
            && at != self.0
        {
            self.0 = at;
            host.scroll_position(at.0, at.1);
        }
    }
}
