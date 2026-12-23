//! Lo que los controles de multimedia del sistema deben ensenar: de que pestana y de que marco.
//! Como Chrome, la pestana que sono la ultima; se quita al cerrarla, al silenciarla (salvo con su
//! video en la ventana flotante), al navegar o si muere su proceso. El panel en si es cosa de la
//! interfaz.

use super::Processes;
use rsm_protocol::{DocumentId, MediaButton, MediaPanelInfo, PageId, ToRenderer};
use std::time::Instant;

/// Caracteres de un titulo, artista o album que se ensenan.
const MAX_SHOWN: usize = 512;

/// Lo que el panel debe ensenar.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaPanelSource {
    /// La pestana que suena y el marco de ella que lo lleva (a quien van los botones).
    pub page: PageId,
    pub frame: PageId,
    pub incognito: bool,
    pub info: MediaPanelInfo,
}

/// Un texto de la pagina listo para ensenarlo fuera de ella: sin caracteres de control ni los
/// que cambian el sentido de la lectura, en una linea y acotado.
pub fn clean_shown(s: &str) -> String {
    let shown = |c: char| match c {
        '\t' | '\n' | '\r' => Some(' '),
        '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => None,
        c if c.is_control() => None,
        c => Some(c),
    };
    s.chars().filter_map(shown).take(MAX_SHOWN).collect::<String>().trim().to_string()
}

impl Processes {
    /// El sistema entrega las teclas multimedia por el panel (hay uno puesto): las que lleguen
    /// ademas a la ventana no actuan sobre los medios de la pagina.
    pub fn set_system_media_keys(&mut self, on: bool) {
        self.system_media_keys = on;
    }

    /// La pestana `top` empezo a sonar.
    pub(crate) fn tab_sounded(&mut self, top: PageId) {
        let pages = &self.pages;
        self.sounded.retain(|p| *p != top && pages.contains_key(p));
        self.sounded.push(top);
    }

    /// Un documento cambio lo que suena en el.
    pub(crate) fn set_media_panel(&mut self, page: PageId, doc: DocumentId, info: Option<MediaPanelInfo>) {
        if let Some(p) = self.pages.get_mut(&page) {
            p.media_panel =
                info.map(|i| (doc, MediaPanelInfo { title: clean_shown(&i.title), artist: clean_shown(&i.artist), album: clean_shown(&i.album), ..i }));
        }
    }

    /// Lo que el panel debe ensenar ahora, si hay algo. `is_tab`: la pagina es la de una
    /// pestana (no una que se guarda para «atras»).
    pub fn media_panel(&self, is_tab: impl Fn(PageId) -> bool) -> Option<MediaPanelSource> {
        let floating = self.picture_in_picture().map(|v| v.page);
        self.sounded.iter().rev().find_map(|&top| {
            let tab = self.pages.get(&top).filter(|_| is_tab(top))?;
            let (muted, mut pages) = self.tab_frames_muted(top)?;
            if muted && !self.tab_frames_muted(top)?.1.any(|p| floating == Some(p)) {
                return None;
            }
            // De sus marcos, el que suena; si no, el que se reproduce.
            let (frame, info, _) = pages
                .by_ref()
                .filter_map(|id| {
                    let p = self.pages.get(&id)?;
                    let (_, info) = p.media_panel.as_ref().filter(|m| m.0 == p.doc)?;
                    Some((id, info, (p.tree.audible, info.playing)))
                })
                .max_by_key(|x| (x.2, std::cmp::Reverse(x.0)))?;
            Some(MediaPanelSource { page: top, frame, incognito: tab.net.incognito, info: info.clone() })
        })
    }

    /// Lo pulsado en el panel, para el marco que lo lleva. Como en Chrome, todo menos parar y
    /// pausar es un gesto del usuario en el.
    pub fn media_button(&mut self, frame: PageId, button: MediaButton, position_ms: u64) {
        if let Some(p) = self.pages.get_mut(&frame) {
            if !matches!(button, MediaButton::Pause | MediaButton::Stop) {
                p.last_input = Some(Instant::now());
            }
            self.send_page(frame, ToRenderer::MediaButton { page: frame, button, position_ms });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_texts_are_cleaned_and_cut() {
        assert_eq!(clean_shown("  a\tb\nc\u{0}\u{7}\u{202e}d\u{2066}  "), "a b cd");
        assert_eq!(clean_shown(&"x".repeat(2000)).len(), MAX_SHOWN);
    }
}
