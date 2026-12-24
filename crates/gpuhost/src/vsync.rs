//! Ritmo de los fotogramas: avisa a los renderers que lo pidieron tras cada refresco del
//! monitor. Sin peticiones, el hilo duerme.

use rsm_protocol::{PageId, ToRenderer};
use rsm_sys::ipc::AsyncChannel;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// Si la espera vuelve antes que esto, no ha esperado a ningun refresco (escritorio remoto,
/// pantalla apagada): el ritmo se marca con el reloj.
const TOO_SOON: Duration = Duration::from_millis(2);
const FALLBACK: Duration = Duration::from_millis(16);

type Request = (Arc<AsyncChannel>, PageId);

pub struct Vsync(Option<Sender<Request>>);

impl Default for Vsync {
    fn default() -> Vsync {
        Vsync::new()
    }
}

impl Vsync {
    pub fn new() -> Vsync {
        let (tx, rx) = channel();
        let ok = std::thread::Builder::new().name("rsm-vsync".into()).spawn(move || run(&rx)).is_ok();
        Vsync(ok.then_some(tx))
    }

    pub fn request(&self, chan: Arc<AsyncChannel>, page: PageId) {
        if let Some(tx) = &self.0 {
            let _ = tx.send((chan, page));
        }
    }
}

fn run(rx: &Receiver<Request>) {
    let mut last = Instant::now();
    while let Ok(first) = rx.recv() {
        let start = Instant::now();
        let waited = rsm_sys::window::wait_for_vblank().is_ok();
        if !waited || (start.elapsed() < TOO_SOON && last.elapsed() < FALLBACK / 2) {
            std::thread::sleep(FALLBACK.saturating_sub(last.elapsed()));
        }
        last = Instant::now();
        let mut done: Vec<Request> = vec![first];
        done.extend(rx.try_iter());
        for (chan, page) in done {
            let _ = chan.send(ToRenderer::FrameTick { page }.encode());
        }
    }
}
