//! Una respuesta que no sale de la red: la va dando otro por un canal y quien la pidio la lee igual
//! que las demas.

use crate::error::NetError;
use crate::response::{Event, Fetch};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};

/// Lo que se le cuenta a quien alimenta una respuesta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feed {
    /// Quien la lee ha sacado estos bytes de cuerpo: hay sitio para otros tantos.
    Read(usize),
    /// Ya no se va a leer mas (cancelada o soltada): lo que quedara por leer se puede olvidar. Llega
    /// una sola vez, tambien si habia acabado, y despues no llega nada.
    Closed,
}

/// Lo que comparten los dos extremos.
pub(crate) struct Source {
    /// El unico emisor: sin el, el canal esta cerrado y quien lee no se queda esperando.
    tx: Mutex<Option<Sender<Event>>>,
    closed: AtomicBool,
    listener: Box<dyn Fn(Feed) + Send + Sync>,
}

impl Source {
    fn tx(&self) -> std::sync::MutexGuard<'_, Option<Sender<Event>>> {
        self.tx.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn read(&self, bytes: usize) {
        if !self.closed.load(Ordering::Relaxed) {
            (self.listener)(Feed::Read(bytes));
        }
    }

    pub(crate) fn close(&self) {
        self.tx().take();
        if !self.closed.swap(true, Ordering::Relaxed) {
            (self.listener)(Feed::Closed);
        }
    }
}

/// El extremo que alimenta un [`Fetch`]. Soltarlo sin haber mandado el fin corta la respuesta con
/// error.
pub struct Feeder(Arc<Source>);

impl Feeder {
    /// Entrega un evento; `false` si ya no llega a nadie (acabada, cancelada o soltada). No espera
    /// nunca: cuanto se puede mandar lo limita quien alimenta, con lo que dice [`Feed::Read`].
    pub fn send(&self, ev: Event) -> bool {
        let mut tx = self.0.tx();
        let last = matches!(ev, Event::Done { .. } | Event::Error(_));
        let sent = tx.as_ref().is_some_and(|t| t.send(ev).is_ok());
        if last {
            tx.take();
        }
        sent
    }
}

impl Drop for Feeder {
    fn drop(&mut self) {
        self.send(Event::Error(NetError::ConnectionClosed));
    }
}

impl Fetch {
    /// Una respuesta alimentada por el [`Feeder`] que la acompana. `listener` se llama desde el hilo
    /// que la lee, la cancela o la suelta, y no debe bloquearlo.
    pub fn fed(listener: impl Fn(Feed) + Send + Sync + 'static) -> (Feeder, Fetch) {
        let (tx, rx) = std::sync::mpsc::channel();
        let source = Arc::new(Source { tx: Mutex::new(Some(tx)), closed: AtomicBool::new(false), listener: Box::new(listener) });
        (Feeder(source.clone()), Fetch { rx, cancel: Arc::default(), finished: false, source: Some(source) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::headers::Headers;

    fn done() -> Event {
        Event::Done { trailers: Headers::new(), timing: Default::default() }
    }

    fn fed() -> (Feeder, Fetch, Arc<Mutex<Vec<Feed>>>) {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let log = heard.clone();
        let (feeder, fetch) = Fetch::fed(move |f| log.lock().unwrap().push(f));
        (feeder, fetch, heard)
    }

    #[test]
    fn what_is_fed_arrives_and_what_is_read_is_told() {
        let (feeder, mut fetch, heard) = fed();
        assert!(feeder.send(Event::Data(vec![1; 3])));
        assert!(feeder.send(done()));
        assert!(!feeder.send(Event::Data(vec![2])), "nada tras el fin");
        assert!(heard.lock().unwrap().is_empty(), "sin leer no se libera sitio");
        assert!(matches!(fetch.recv(), Some(Event::Data(d)) if d == [1; 3]));
        assert!(matches!(fetch.recv(), Some(Event::Done { .. })));
        assert!(fetch.recv().is_none());
        drop(fetch);
        assert_eq!(*heard.lock().unwrap(), [Feed::Read(3), Feed::Closed]);
    }

    #[test]
    fn a_feeder_dropped_halfway_is_a_network_error() {
        let (feeder, mut fetch, _) = fed();
        assert!(feeder.send(Event::Data(vec![1])));
        drop(feeder);
        assert!(matches!(fetch.recv(), Some(Event::Data(_))));
        assert!(matches!(fetch.recv(), Some(Event::Error(NetError::ConnectionClosed))));
        assert!(fetch.recv().is_none());
    }

    #[test]
    fn cancelling_wakes_the_reader_and_is_told_once() {
        let (feeder, mut fetch, heard) = fed();
        let cancel = fetch.canceller();
        let reader = std::thread::spawn(move || fetch.recv().is_none());
        cancel.cancel();
        assert!(reader.join().unwrap(), "quien esperaba se entera");
        cancel.cancel();
        assert!(cancel.is_cancelled());
        assert!(!feeder.send(Event::Data(vec![1])));
        drop(feeder);
        assert_eq!(*heard.lock().unwrap(), [Feed::Closed]);
    }
}
