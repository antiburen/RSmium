//! El menu contextual de un `<video>` o un `<audio>`: lo que ofrece y lo que hace.

use super::playable;
use crate::host::{ContextMedia, Host, MediaMenuAction};
use crate::mediaui::has_controls;
use crate::page::Doc;
use rsm_dom::NodeId;

impl Doc {
    /// Lo que el menu ofrece de `n`, si es un medio; lo recuerda para [`Doc::media_menu`].
    pub(crate) fn media_context(&mut self, n: NodeId) -> Option<ContextMedia> {
        let doc = self.dom.doc();
        let e = doc.element(n).filter(|e| e.is_html("audio") || e.is_html("video"))?;
        let audio = e.is_html("audio");
        self.input.context_media = Some(n);
        let g = self.view.shared.media.borrow();
        let video = !audio && g.size(n).is_some_and(|(w, h)| w > 0 && h > 0);
        let m = g.get(n);
        let shown = |u: &&str| !u.is_empty() && (!u.starts_with("data:") || u.len() < 65_536);
        Some(ContextMedia {
            audio,
            url: m.map(|m| m.el.current_src.as_str()).filter(shown).map(str::to_string),
            loops: e.attr("loop").is_some(),
            controls: has_controls(doc, n, false, m.and_then(|m| m.controls)),
            pip: video && m.is_some_and(|m| m.el.ready > 0 && playable(&m.el)) && e.attr("disablepictureinpicture").is_none(),
            in_pip: m.is_some_and(|m| m.pip.is_some()),
        })
    }

    pub(crate) fn media_menu(&mut self, host: &mut dyn Host, action: MediaMenuAction) {
        let Some(n) = self.input.context_media.filter(|n| self.dom.doc().is_connected(*n)) else { return };
        match action {
            MediaMenuAction::Loop if self.dom.scripted() => {
                self.js(move |w| w.media_toggle_loop(n));
            }
            MediaMenuAction::Loop => {
                let old = self.dom.doc().attr(n, "loop").map(str::to_string);
                let Some(d) = self.dom.plain_mut() else { return };
                match old {
                    Some(_) => d.remove_attr(n, "loop"),
                    None => d.set_attr(n, "loop", ""),
                }
                self.view.attribute_changed(self.dom.doc(), n, "loop", old.as_deref());
            }
            MediaMenuAction::Controls => {
                let doc = self.dom.doc();
                if let Some(m) = self.view.shared.media.borrow_mut().map.get_mut(&n) {
                    m.controls = Some(!has_controls(doc, n, false, m.controls));
                }
                self.view.canvas.stale = true;
            }
            MediaMenuAction::PictureInPicture if self.dom.scripted() => {
                self.js(move |w| w.picture_in_picture_menu(n));
            }
            MediaMenuAction::PictureInPicture => {
                let mut g = self.view.shared.media.borrow_mut();
                let on = g.get(n).is_some_and(|m| m.pip.is_none());
                g.pip_asked(n, on);
            }
        }
        self.drain(host);
    }
}
