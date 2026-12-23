//! Picture in Picture: una sola ventana flotante para todo el navegador. El renderer la pide
//! para un reproductor suyo; aqui se comprueba que puede (politica del documento, gesto del
//! usuario) y se pregunta a la interfaz ([`PageEvent::PictureInPictureRequest`]), que dice el
//! tamano. Cerrarla desde la ventana, o que la pagina desaparezca, se le dice al documento.

use crate::host::{PageEvent, Processes, USER_ACTIVATION};
use rsm_media::scale::Cover;
use rsm_net::permissions_policy::Feature;
use rsm_protocol::{DocumentId, PageId, PipAsk, PipEvent, PlayerId, Rect, ToRenderer, VideoRect};

/// De quien es la ventana: el video `player` del documento `doc`, y su tamano natural.
#[derive(Clone, Copy)]
struct Owner {
    page: PageId,
    doc: DocumentId,
    player: PlayerId,
    size: (u32, u32),
}

/// Lo que la interfaz ensena en la ventana flotante.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PipVideo {
    pub page: PageId,
    pub player: PlayerId,
    /// Tamano natural del video.
    pub width: u32,
    pub height: u32,
}

#[derive(Default)]
pub(crate) struct Pip {
    owner: Option<Owner>,
    /// Peticion que espera a la interfaz.
    pending: Option<Owner>,
}

impl Pip {
    /// La ventana ensena un video de `page`: sus fotogramas interesan aunque no se vea.
    pub(crate) fn shows(&self, page: PageId) -> bool {
        self.owner.is_some_and(|o| o.page == page)
    }
}

impl Processes {
    /// El video de la ventana flotante.
    pub fn picture_in_picture(&self) -> Option<PipVideo> {
        self.pip.owner.map(|o| PipVideo { page: o.page, player: o.player, width: o.size.0, height: o.size.1 })
    }

    /// Pinta el video de la ventana flotante en `out` (BGRA premultiplicado, `width` x
    /// `height`), dentro de `dest`; sin fotograma en memoria, `out` queda como esta.
    pub fn paint_picture_in_picture(&self, out: &mut [u8], width: u32, height: u32, dest: Rect) {
        let Some(v) = self.picture_in_picture() else { return };
        let (w, h) = (width as usize, height as usize);
        if out.len() < w * h * 4 {
            return;
        }
        // La "pagina" por encima del video es del todo transparente.
        let over = vec![0; w * h * 4];
        let area = Rect::new(0, 0, width as i32, height as i32);
        let layer = VideoRect { player: v.player, dest, area };
        self.media.composite(v.page, &[layer], &over, w, &mut Cover::default(), (0, 0, area.width, area.height), out, w * 4, (0, 0));
    }

    /// Ha cambiado el video que ensena la ventana: su reloj sigue aunque la pagina no se vea.
    fn pip_changed(&self) {
        self.media.set_floating(self.pip.owner.map(|o| (o.page, o.player)));
    }

    fn tell_pip(&mut self, o: Owner, event: PipEvent, window: (u32, u32)) {
        let Owner { page, doc, player, .. } = o;
        self.send_page(page, ToRenderer::PictureInPicture { page, doc, player, event, width: window.0, height: window.1 });
    }

    /// Lo que el documento pide sobre la ventana para su reproductor `player`, de tamano
    /// natural `size`.
    pub(crate) fn on_picture_in_picture(&mut self, asked: (PageId, DocumentId, PlayerId), ask: PipAsk, size: (u32, u32), out: &mut Vec<PageEvent>) {
        let (page, doc, player) = asked;
        let asked = Owner { page, doc, player, size };
        let mine = |o: &Owner| o.page == page && o.doc == doc;
        match ask {
            PipAsk::Exit => {
                if self.pip.pending.as_ref().is_some_and(mine) {
                    self.pip.pending = None;
                }
                if self.pip.owner.as_ref().is_some_and(mine) {
                    self.pip.owner = None;
                    self.pip_changed();
                }
                self.tell_pip(asked, PipEvent::Left, (0, 0));
            }
            // El mismo elemento con otra fuente u otra calidad: la ventana lo sigue.
            PipAsk::Update => {
                if let Some(o) = self.pip.owner.as_mut().filter(|o| mine(o)) {
                    *o = asked;
                    self.pip_changed();
                }
            }
            PipAsk::Request => {
                let busy = self.pip.pending.is_some();
                // Cambiar de video dentro del documento que ya la tiene no pide otro gesto.
                let again = self.pip.owner.as_ref().is_some_and(mine);
                let Some(p) = self.pages.get_mut(&page) else { return };
                let allowed = p.ctx.as_ref().is_some_and(|c| c.policy.enabled(Feature::PictureInPicture));
                // Un gesto vale para una sola cosa (la pantalla completa lo gasta igual).
                let gesture = p.last_input.filter(|t| t.elapsed() < USER_ACTIVATION && p.fullscreen_input.is_none_or(|used| *t > used));
                if !allowed || busy || (!again && gesture.is_none()) {
                    return self.tell_pip(asked, PipEvent::Refused, (0, 0));
                }
                if !again {
                    p.fullscreen_input = gesture;
                }
                self.pip.pending = Some(asked);
                let top = self.top_of(page);
                out.push(PageEvent::PictureInPictureRequest { page: top });
            }
        }
    }

    /// La interfaz contesta a [`PageEvent::PictureInPictureRequest`] con el tamano de la
    /// ventana, o `None` si no la abre. `false` si ya no hay nada que ensenar en ella.
    pub fn picture_in_picture_reply(&mut self, window: Option<(u32, u32)>) -> bool {
        let Some(asked) = self.pip.pending.take() else { return false };
        let Some(window) = window else {
            self.tell_pip(asked, PipEvent::Refused, (0, 0));
            return false;
        };
        // La ventana pasa de un documento a otro: el anterior sale.
        if let Some(old) = self.pip.owner.replace(asked)
            && (old.page, old.doc) != (asked.page, asked.doc)
        {
            self.tell_pip(old, PipEvent::Left, (0, 0));
        }
        self.pip_changed();
        self.tell_pip(asked, PipEvent::Entered, window);
        true
    }

    /// El video que espera a la interfaz, para dar forma a la ventana.
    pub fn picture_in_picture_asked(&self) -> Option<PipVideo> {
        self.pip.pending.map(|o| PipVideo { page: o.page, player: o.player, width: o.size.0, height: o.size.1 })
    }

    /// La ventana cambio de tamano.
    pub fn picture_in_picture_resized(&mut self, width: u32, height: u32) {
        if let Some(o) = self.pip.owner {
            self.tell_pip(o, PipEvent::Resized, (width, height));
        }
    }

    /// Boton de reproducir o parar de la ventana.
    pub fn picture_in_picture_toggle(&mut self) {
        if let Some(o) = self.pip.owner {
            self.tell_pip(o, PipEvent::Toggle, (0, 0));
        }
    }

    /// El usuario cierra la ventana (`pause`: con su aspa, que tambien para el video) o vuelve a
    /// la pestana.
    pub fn close_picture_in_picture(&mut self, pause: bool) {
        if let Some(o) = self.pip.owner.take() {
            self.pip_changed();
            self.tell_pip(o, if pause { PipEvent::Closed } else { PipEvent::Left }, (0, 0));
        }
    }

    /// El reproductor `player` de `page` se cierra (su documento se va, tambien el de un marco
    /// que navega o que se quita): sin el, la ventana no tiene que ensenar.
    pub(crate) fn pip_dropped(&mut self, page: PageId, player: PlayerId) {
        let same = |o: &Owner| o.page == page && o.player == player;
        if self.pip.pending.as_ref().is_some_and(same) {
            self.pip.pending = None;
        }
        if self.pip.owner.as_ref().is_some_and(same) {
            self.pip.owner = None;
            self.pip_changed();
        }
    }

    /// El documento de `page` cambia o desaparece.
    pub(crate) fn pip_lost(&mut self, page: PageId) {
        if self.pip.pending.is_some_and(|o| o.page == page) {
            self.pip.pending = None;
        }
        if self.pip.owner.is_some_and(|o| o.page == page) {
            self.pip.owner = None;
            self.pip_changed();
        }
    }
}
