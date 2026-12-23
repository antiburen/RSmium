//! La ventana flotante de un video: lo que piden los scripts, lo que contesta el anfitrion y lo
//! que hay que seguir mientras dura (otra fuente, otro tamano, el final).

use super::{Medias, Order, playable};
use crate::host::{Host, PictureInPictureAsk as Ask, PictureInPictureEvent as Event};
use crate::page::Doc;
use rsm_dom::NodeId;
use rsm_webapi::PipNotice;

impl Medias {
    /// Un script pide la ventana para `n` (`on`) o la devuelve.
    pub fn pip_asked(&mut self, n: NodeId, on: bool) {
        let player = self.map.get(&n).and_then(|m| m.player);
        match (on, player, self.size(n)) {
            (true, Some(player), Some(size)) => self.orders.push(Order::Pip(player, Ask::Request, size)),
            (true, ..) => self.pip_notices.push((n, PipNotice::Refused)),
            (false, ..) => self.orders.push(Order::Pip(player.unwrap_or(0), Ask::Exit, (0, 0))),
        }
    }

    /// El video de `n` en la ventana: si cambio de fuente o de tamano, se cuenta; sin nada que
    /// ensenar, o con `disablePictureInPicture` (`disabled`) puesto ahora, sale de ella.
    pub(super) fn pip_follow(&mut self, n: NodeId, disabled: bool) {
        let size = self.size(n);
        let Some(m) = self.map.get_mut(&n) else { return };
        let Some(told) = m.pip else { return };
        if disabled || !playable(&m.el) {
            m.pip = None;
            self.orders.push(Order::Pip(told.0, Ask::Exit, (0, 0)));
            self.pip_notices.push((n, PipNotice::Left));
        } else if let (Some(player), Some(size)) = (m.player, size)
            && told != (player, size)
        {
            m.pip = Some((player, size));
            self.orders.push(Order::Pip(player, Ask::Update, size));
        }
    }
}

impl Doc {
    /// El anfitrion cuenta algo de la ventana flotante del reproductor `player`; `width` y
    /// `height` son los de la ventana.
    pub(crate) fn picture_in_picture(&mut self, host: &mut dyn Host, player: u32, event: Event, width: u32, height: u32) {
        let (asked, shown) = {
            let g = self.view.shared.media.borrow();
            let node = |f: &dyn Fn(&super::Media) -> bool| g.map.iter().find(|(_, m)| f(m)).map(|(n, _)| *n);
            (node(&|m| m.player == Some(player)), node(&|m| m.pip.is_some()))
        };
        let (n, notice) = match event {
            Event::Refused => (asked, PipNotice::Refused),
            Event::Entered => {
                let mut g = self.view.shared.media.borrow_mut();
                let size = asked.and_then(|n| g.size(n)).unwrap_or_default();
                for (&n, m) in g.map.iter_mut() {
                    m.pip = (Some(n) == asked).then_some((player, size));
                }
                (asked, PipNotice::Entered { width, height })
            }
            Event::Resized => (shown, PipNotice::Resized { width, height }),
            Event::Left | Event::Closed => {
                if let Some(n) = shown {
                    if event == Event::Closed {
                        // Cerrar la ventana tambien para el video.
                        self.media_act(host, n, "pause");
                    }
                    if let Some(m) = self.view.shared.media.borrow_mut().map.get_mut(&n) {
                        m.pip = None;
                    }
                }
                (shown, PipNotice::Left)
            }
            Event::Toggle => {
                let playing = shown.and_then(|n| self.view.shared.media.borrow().get(n).map(|m| !m.el.paused));
                if let (Some(n), Some(playing)) = (shown, playing) {
                    self.media_act(host, n, if playing { "pause" } else { "play" });
                }
                return;
            }
        };
        if let Some(n) = n {
            if self.dom.scripted() {
                self.js(move |w| w.picture_in_picture_notice(n, notice));
            } else {
                // Pedida desde el menu: sin scripts solo cambia el estilo.
                let target = match notice {
                    PipNotice::Entered { .. } => Some(n),
                    PipNotice::Left => None,
                    PipNotice::Refused | PipNotice::Resized { .. } => return,
                };
                self.view.set_picture_in_picture(self.dom.doc(), target);
            }
        }
    }
}
