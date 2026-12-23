//! Lo que los controles de multimedia del sistema ensenan de este documento y lo que se pulsa en
//! ellos.

use super::Media;
use crate::host::{Host, MediaButton, MediaPanel};
use crate::page::Doc;

/// Como Chrome, un sonido que no pasa de estos segundos (un aviso) no pide controles.
const SHORT: f64 = 5.0;

/// Un medio que ya sono, con sonido y que no es un aviso.
fn qualifies(m: &Media) -> bool {
    m.started && m.el.has_audio && m.el.ready > 0 && (m.el.duration.is_nan() || m.el.duration > SHORT)
}

/// Segundos a milisegundos; lo que no es un numero finito y positivo, cero.
fn millis(seconds: f64) -> u64 {
    if seconds.is_finite() && seconds > 0.0 { (seconds * 1000.0) as u64 } else { 0 }
}

impl Doc {
    /// Cuenta al anfitrion lo que cambio de lo que suena. Ensena el medio que se reproduce y, al
    /// pararse, el ultimo que lo hizo.
    pub(crate) fn report_media_panel(&mut self, host: &mut dyn Host) {
        let (shown, told) = {
            let mut g = self.view.shared.media.borrow_mut();
            let playing = g.map.iter().find(|(_, m)| !m.el.paused && qualifies(m)).map(|(n, _)| *n);
            let shown = playing.or_else(|| g.panel.filter(|n| g.map.get(n).is_some_and(qualifies)));
            g.panel = shown;
            (shown, g.panel_told.is_some())
        };
        if shown.is_none() && !told {
            return;
        }
        let session = match self.dom.scripted() && shown.is_some() {
            true => self.js(|w| w.media_session_info()).flatten().unwrap_or_default(),
            false => Default::default(),
        };
        let mut g = self.view.shared.media.borrow_mut();
        let now = shown.and_then(|n| g.map.get(&n)).map(|m| {
            // `setPositionState` manda sobre lo que diga el elemento.
            let (duration, position, rate) = session.position.unwrap_or_else(|| (m.el.duration, m.time(), m.el.rate));
            let duration_ms = millis(duration);
            let panel = MediaPanel {
                title: session.title,
                artist: session.artist,
                album: session.album,
                playing: session.playing.unwrap_or(!m.el.paused && !m.el.ended),
                next: session.next,
                previous: session.previous,
                seek: duration_ms > 0 || session.seek,
                duration_ms,
                position_ms: millis(position).min(duration_ms),
                rate_milli: (rate.clamp(-64.0, 64.0).max(0.0) * 1000.0) as u32,
            };
            (panel, m.el.seeking)
        });
        // La posicion avanza sola: solo se cuenta junto a otro cambio.
        let same = match (&now, &g.panel_told) {
            (Some((a, seeking)), Some((b, was))) => seeking == was && MediaPanel { position_ms: 0, ..a.clone() } == MediaPanel { position_ms: 0, ..b.clone() },
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        g.panel_told.clone_from(&now);
        drop(g);
        host.media_panel(now.map(|t| t.0));
    }

    /// Lo pulsado en los controles del sistema: como en Chrome, lo atiende la pagina con
    /// `mediaSession` y, si no, el medio que ensenan.
    pub(crate) fn media_button(&mut self, host: &mut dyn Host, button: MediaButton) {
        let Some(n) = self.view.shared.media.borrow().panel else { return };
        let action = match button {
            MediaButton::Play => "play",
            MediaButton::Pause => "pause",
            MediaButton::Stop => "stop",
            MediaButton::Next => "nexttrack",
            MediaButton::Previous => "previoustrack",
            MediaButton::SeekTo(ms) => {
                let to = ms as f64 / 1000.0;
                if !(self.dom.scripted() && self.js(move |w| w.media_session_action("seekto", Some(to))) == Some(true)) {
                    self.media_user(n, |e, _, clock| e.seek(to, clock));
                    self.media_flush(host);
                }
                return self.drain(host);
            }
        };
        self.media_act(host, n, action);
        self.drain(host);
    }
}
