//! Un elemento con un `MediaStream` en `srcObject`. No hay reproductor en el navegador: su sonido
//! lo pone la web API ([`rsm_webapi::Window::media_stream`]) y el reloj se lleva aqui.

use crate::page::Doc;
use rsm_dom::NodeId;
use rsm_media::element::{Command, Update};
use rsm_webapi as w;
use std::time::{Duration, Instant};

use super::MediaUpdate;

/// El tiempo que lleva en marcha.
#[derive(Default)]
pub(super) struct Live {
    before: Duration,
    since: Option<Instant>,
}

impl Live {
    fn run(&mut self, on: bool) {
        match (on, self.since) {
            (true, None) => self.since = Some(Instant::now()),
            (false, Some(since)) => {
                self.before += since.elapsed();
                self.since = None;
            }
            _ => {}
        }
    }

    /// Como el de un reproductor, en unidades de 100 ns.
    pub(super) fn clock(&self) -> i64 {
        let total = self.before + self.since.map_or(Duration::ZERO, |s| s.elapsed());
        i64::try_from(total.as_nanos() / 100).unwrap_or(i64::MAX)
    }
}

impl Doc {
    pub(super) fn is_live(&self, node: NodeId) -> bool {
        self.view.shared.media.borrow().map.get(&node).is_some_and(|m| m.live.is_some())
    }

    /// El elemento del reproductor `player`, si es de un flujo.
    pub(super) fn live_node(&self, player: u32) -> Option<NodeId> {
        self.view.shared.media.borrow().map.iter().find(|(_, m)| m.player == Some(player) && m.live.is_some()).map(|(n, _)| *n)
    }

    fn live_call(&mut self, node: NodeId, op: w::StreamPlayback) -> bool {
        self.dom.scripted() && self.js(|w| w.media_stream(node, op)).unwrap_or(false)
    }

    pub(super) fn live_open(&mut self, player: u32, node: NodeId) {
        let updates = if self.live_call(node, w::StreamPlayback::Open) {
            // Sin duracion ni saltos, y con datos en cuanto hay pista, como en Chrome.
            let metadata = Update::Metadata { duration: -1, width: 0, height: 0, has_audio: true, has_video: false, seekable: false };
            vec![metadata, Update::Ready(4)]
        } else {
            vec![Update::Error { code: 4, message: "The MediaStream cannot be played.".into() }]
        };
        for u in updates {
            self.media_event(player, MediaUpdate::State(u));
        }
    }

    pub(super) fn live_command(&mut self, node: NodeId, command: Command) {
        let op = match command {
            Command::Play => w::StreamPlayback::Run(true),
            Command::Pause { .. } => w::StreamPlayback::Run(false),
            Command::Volume(volume, muted) => w::StreamPlayback::Volume(if muted { 0.0 } else { volume }),
            // Ni saltos, ni ritmo, ni bucle, ni imagen.
            _ => return,
        };
        if let w::StreamPlayback::Run(on) = op
            && let Some(live) = self.view.shared.media.borrow_mut().map.get_mut(&node).and_then(|m| m.live.as_mut())
        {
            live.run(on);
        }
        self.live_call(node, op);
    }

    /// Los que suenan y se quedaron sin pistas vivas terminan.
    pub(super) fn live_ended(&mut self) {
        let playing: Vec<(NodeId, u32)> = self
            .view
            .shared
            .media
            .borrow()
            .map
            .iter()
            .filter(|(_, m)| m.live.is_some() && !m.el.paused && !m.el.ended)
            .filter_map(|(n, m)| m.player.map(|p| (*n, p)))
            .collect();
        for (node, player) in playing {
            if !self.live_call(node, w::StreamPlayback::Active) {
                self.media_event(player, MediaUpdate::State(Update::Ended));
            }
        }
    }
}
