//! Lo que se repasa de un elemento de medios junto a sus scripts: sus pistas de texto (que
//! entradas estan activas y cuales se ven), `requestVideoFrameCallback` y las teclas multimedia.

use super::Medias;
use crate::host::Host;
use crate::page::Doc;
use rsm_dom::{Document, NodeId};
use rsm_media::element::{Element, Markup};
use rsm_media::shared::Control;
use rsm_webapi as w;
use std::time::{Duration, Instant};

impl Medias {
    /// Las pistas de texto de `n` cambiaron (desde un script).
    pub fn tracks_changed(&mut self, doc: &Document, n: NodeId) {
        if let Some(m) = self.entry(doc, n) {
            m.tracks_dirty = true;
        }
    }

    /// Un script espera el siguiente fotograma de `n`.
    pub fn frame_requested(&mut self, doc: &Document, n: NodeId) {
        if let Some(m) = self.entry(doc, n) {
            m.frame_wait.get_or_insert_with(|| m.control.as_ref().map_or(0, Control::frame_seq));
        }
    }
}

/// Teclas multimedia de Windows y la accion de `mediaSession` que piden.
fn media_key_action(vk: u16) -> Option<&'static str> {
    match vk {
        0xB0 => Some("nexttrack"),
        0xB1 => Some("previoustrack"),
        0xB2 => Some("stop"),
        // Una sola tecla: que accion depende de si algo suena.
        0xB3 => Some("play"),
        _ => None,
    }
}

impl Doc {
    /// Repasa las pistas de texto: sus eventos y archivos (los scripts) y lo que se ve. Devuelve
    /// cuando cambia algo mas.
    pub(crate) fn text_tracks(&mut self, now: Instant) -> Option<Instant> {
        if !self.dom.scripted() {
            return None;
        }
        // (elemento, posicion, avanza, velocidad)
        let jobs: Vec<(NodeId, Option<f64>, bool, f64)> = {
            let doc = self.dom.doc();
            let mut g = self.view.shared.media.borrow_mut();
            let track = |c: NodeId| doc.element(c).is_some_and(|e| e.is_html("track"));
            g.map
                .iter_mut()
                .filter_map(|(n, m)| {
                    let due = std::mem::take(&mut m.tracks_dirty) || m.tracks_watch || (doc.get(*n).is_some() && doc.children(*n).any(track));
                    let time = (m.el.ready >= 1).then(|| m.time());
                    due.then_some((*n, time, m.el.advancing() && !m.el.seeking, m.el.rate))
                })
                .collect()
        };
        let mut next: Option<Instant> = None;
        for (n, time, playing, rate) in jobs {
            if self.dom.doc().get(n).is_none() {
                continue;
            }
            let state = self.js(move |w| w.update_text_tracks(n, time, playing)).unwrap_or_default();
            if let (Some(at), Some(t), true) = (state.next, time, playing && rate > 0.0) {
                let wait = Duration::from_secs_f64(((at - t) / rate).clamp(0.005, 3600.0));
                next = Some(next.map_or(now + wait, |x| x.min(now + wait)));
            }
            let changed = self.view.shared.media.borrow_mut().map.get_mut(&n).is_some_and(|m| {
                m.tracks_watch = state.watch;
                let changed = m.cues != state.shown || m.choices != state.choices;
                m.cues = state.shown;
                m.choices = state.choices;
                m.choosing &= !m.choices.is_empty();
                changed
            });
            self.view.canvas.stale |= changed;
        }
        next
    }

    /// Antes de los `requestAnimationFrame`: los fotogramas de video que salieron desde que se
    /// pidieron sus avisos.
    pub(crate) fn video_frame_callbacks(&mut self, ms: f64) {
        let due: Vec<(NodeId, w::VideoFrame)> = {
            let mut g = self.view.shared.media.borrow_mut();
            g.map
                .iter_mut()
                .filter_map(|(n, m)| {
                    let base = m.frame_wait?;
                    let seq = m.control.as_ref().map_or(0, Control::frame_seq);
                    if seq == base {
                        return None;
                    }
                    m.frame_wait = None;
                    // Los pixeles del fotograma, no el tamano natural (como en Chrome).
                    let (width, height) = m.control.as_ref().and_then(Control::frame_size).unwrap_or((m.el.width, m.el.height));
                    // `mediaTime` es la marca del propio fotograma, no por donde va el reloj.
                    let media_time = m.control.as_ref().map_or_else(|| m.time(), |c| c.frame_time().max(0) as f64 / rsm_media::TICKS as f64);
                    Some((*n, w::VideoFrame { width, height, media_time, presented: seq }))
                })
                .collect()
        };
        for (n, frame) in due {
            self.js(move |w| w.run_video_frame_callbacks(n, ms, frame));
        }
    }

    /// Tecla multimedia: la accion que la pagina atienda con `mediaSession` y, si no atiende
    /// ninguna, reproducir o parar lo que tenga. `false` si `vk` no es una de esas teclas o no
    /// hay a quien darsela.
    pub(crate) fn hardware_media_key(&mut self, host: &mut dyn Host, vk: u16) -> bool {
        let Some(mut action) = media_key_action(vk) else { return false };
        // Lo que suena y, si no, lo que ya se reprodujo.
        let target = {
            let g = self.view.shared.media.borrow();
            let playing = g.map.iter().find(|(_, m)| !m.el.paused);
            playing.or_else(|| g.map.iter().find(|(_, m)| m.started)).map(|(n, m)| (*n, !m.el.paused))
        };
        if vk == 0xB3 && target.is_some_and(|t| t.1) {
            action = "pause";
        }
        match target {
            Some((n, _)) => self.media_act(host, n, action),
            None => self.dom.scripted() && self.js(move |w| w.media_session_action(action, None)) == Some(true),
        }
    }

    /// El usuario pide `action` para el video o el audio `n`: lo que la pagina atienda con
    /// `mediaSession` y, si no atiende nada, reproducirlo o pararlo. `false` si no hay que hacer
    /// nada.
    pub(super) fn media_act(&mut self, host: &mut dyn Host, n: NodeId, action: &'static str) -> bool {
        if self.dom.scripted() && self.js(move |w| w.media_session_action(action, None)) == Some(true) {
            return true;
        }
        let Some(playing) = self.view.shared.media.borrow().get(n).map(|m| !m.el.paused) else { return false };
        let act: fn(&mut Element, &Markup, Option<i64>) = match action {
            "play" if !playing => |e, m, clock| e.play(m, None, true, clock),
            "pause" | "stop" if playing => |e, m, clock| e.pause(m, clock),
            _ => return false,
        };
        self.media_user(n, act);
        self.media_flush(host);
        true
    }
}
