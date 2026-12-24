//! Una respuesta que no sale de la red: la va dando otro por un canal y quien la pidio la lee igual
//! que las demas.

use crate::error::NetError;
use crate::headers::Headers;
use crate::request::{AddressSpace, ReferrerPolicy};
use crate::response::{Canceller, Event, Fetch, HttpVersion, ResponseHead, ResponseType};
use rsm_url::Url;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Lo que se le cuenta a quien alimenta una respuesta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feed {
    /// Quien la lee ha sacado estos bytes de cuerpo: hay sitio para otros tantos.
    Read(usize),
    /// Ya no se va a leer mas (cancelada o soltada): lo que quedara por leer se puede olvidar. Llega
    /// una sola vez, tambien si habia acabado, y despues no llega nada.
    Closed,
}

/// El canal, o lo que lo sustituye.
struct State {
    /// El unico emisor: sin el, el canal esta cerrado y quien lee no se queda esperando.
    tx: Option<Sender<Event>>,
    /// La peticion que sigue por donde acaba lo alimentado ([`Feeder::hand_over`]).
    next: Option<Fetch>,
    /// Su manejador, para cancelarla con los que ya estaban repartidos.
    next_cancel: Option<Canceller>,
}

/// Lo que comparten los dos extremos.
pub(crate) struct Source {
    state: Mutex<State>,
    /// Si ya se dijo `Closed`. Se tiene tomado mientras se avisa: nada llega detras.
    closed: Mutex<bool>,
    listener: Box<dyn Fn(Feed) + Send + Sync>,
}

impl Source {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn closed(&self) -> MutexGuard<'_, bool> {
        self.closed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn read(&self, bytes: usize) {
        let closed = self.closed();
        if !*closed {
            (self.listener)(Feed::Read(bytes));
        }
    }

    /// Lo que sigue, si el canal se cerro porque le pasaron otra peticion.
    pub(crate) fn take_next(&self) -> Option<Fetch> {
        self.state().next.take()
    }

    pub(crate) fn close(&self) {
        // Fuera del cerrojo: cancelar la que sigue puede volver a entrar aqui.
        let (cancel, next) = {
            let mut s = self.state();
            s.tx = None;
            (s.next_cancel.clone(), s.next.take())
        };
        if let Some(c) = cancel {
            c.cancel();
        }
        drop(next);
        let mut closed = self.closed();
        if !std::mem::replace(&mut *closed, true) {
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
        let mut s = self.0.state();
        let last = matches!(ev, Event::Done { .. } | Event::Error(_));
        let sent = s.tx.as_ref().is_some_and(|t| t.send(ev).is_ok());
        if last {
            s.tx = None;
        }
        sent
    }

    /// Lo que falta lo pone `next`, tal como llegue y con su propio freno: tras lo ya entregado, quien
    /// lee sigue por ella. Si ya no la lee nadie, `next` se cancela.
    pub fn hand_over(self, next: Fetch) {
        let mut s = self.0.state();
        if s.tx.is_some() {
            s.next_cancel = Some(next.canceller());
            s.next = Some(next);
            s.tx = None;
        }
    }
}

impl Drop for Feeder {
    fn drop(&mut self) {
        self.send(Event::Error(NetError::ConnectionClosed));
    }
}

impl Fetch {
    /// Una respuesta alimentada por el [`Feeder`] que la acompana. `listener` se llama desde el hilo
    /// que la lee, la cancela o la suelta: no debe bloquearlo ni tocar la respuesta.
    pub fn fed(listener: impl Fn(Feed) + Send + Sync + 'static) -> (Feeder, Fetch) {
        let (tx, rx) = std::sync::mpsc::channel();
        let state = State { tx: Some(tx), next: None, next_cancel: None };
        let source = Arc::new(Source { state: Mutex::new(state), closed: Mutex::new(false), listener: Box::new(listener) });
        (Feeder(source.clone()), Fetch { rx, cancel: Arc::default(), finished: false, source: Some(source), abort: None })
    }

    /// El canal se cerro: si fue para seguir por otra peticion, se sigue por ella.
    pub(crate) fn take_over(&mut self) -> bool {
        let Some(mut next) = self.source.as_ref().and_then(|s| s.take_next()) else { return false };
        std::mem::swap(&mut self.rx, &mut next.rx);
        // La suya pasa a ser la nuestra; al soltarla queda una bandera que nadie mira.
        self.cancel = std::mem::take(&mut next.cancel);
        self.abort = next.abort.take();
        self.finished = next.finished;
        self.source = std::mem::take(&mut next.source);
        true
    }
}

impl ResponseHead {
    /// La cabecera de una respuesta que no ha salido de la red sino de quien alimenta un [`Fetch`].
    /// `from`: la URL pedida, si la respuesta es de otra. No trae conexion, tiempos ni permisos para
    /// incrustarla.
    pub fn supplied(url: Url, from: Option<Url>, status: u16, status_text: String, headers: Headers, response_type: ResponseType) -> ResponseHead {
        let mut url_list: Vec<Url> = from.into_iter().collect();
        url_list.push(url.clone());
        ResponseHead {
            url,
            url_list,
            posted: false,
            status,
            status_text,
            referrer_policy: headers.get_combined("referrer-policy").and_then(|v| ReferrerPolicy::from_header(&v)),
            headers,
            version: HttpVersion::Http11,
            response_type,
            embeddable: false,
            credentials: false,
            from_cache: false,
            identity: 0,
            remote_addr: None,
            address_space: AddressSpace::Public,
            security: Default::default(),
            content_length: None,
            referrer: None,
            timing: Default::default(),
            next: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn what_takes_over_is_not_cancelled_until_the_reader_lets_go() {
        let (feeder, mut fetch, _) = fed();
        let abort = Arc::new(crate::client::Abort::default());
        let (tx, rx) = std::sync::mpsc::channel();
        feeder.hand_over(Fetch { rx, cancel: abort.cancel.clone(), finished: false, source: None, abort: Some(abort.clone()) });
        tx.send(Event::Data(vec![1])).unwrap();
        assert!(matches!(fetch.recv(), Some(Event::Data(_))));
        assert!(!abort.cancel.load(std::sync::atomic::Ordering::SeqCst), "seguir por otra no la cancela");
        drop(fetch);
        assert!(abort.cancel.load(std::sync::atomic::Ordering::SeqCst));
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

    /// Lea quien lea y cancele quien cancele, `Closed` es lo ultimo que se oye. Con el codigo bien
    /// pasa siempre, se crucen o no los dos hilos.
    #[test]
    fn nothing_is_heard_after_closed_even_when_reading_and_cancelling_at_once() {
        for _ in 0..200 {
            let (feeder, mut fetch, heard) = fed();
            for _ in 0..8 {
                feeder.send(Event::Data(vec![0]));
            }
            let cancel = fetch.canceller();
            let start = Arc::new(std::sync::Barrier::new(2));
            let go = start.clone();
            let reader = std::thread::spawn(move || {
                go.wait();
                while fetch.try_recv().is_some() {}
                fetch
            });
            start.wait();
            cancel.cancel();
            drop(reader.join().unwrap());
            let heard = heard.lock().unwrap();
            assert_eq!(heard.iter().position(|f| *f == Feed::Closed), Some(heard.len() - 1), "{heard:?}");
        }
    }

    #[test]
    fn handing_over_continues_with_the_other_fetch() {
        let (feeder, mut fetch, heard) = fed();
        let early = fetch.canceller();
        let (rest, next, _) = fed();
        assert!(feeder.send(Event::Data(vec![1])));
        feeder.hand_over(next);
        assert!(rest.send(Event::Data(vec![2, 3])));
        assert!(matches!(fetch.recv(), Some(Event::Data(d)) if d == [1]));
        assert!(matches!(fetch.recv(), Some(Event::Data(d)) if d == [2, 3]));
        assert!(!early.is_cancelled());
        // Cancelar con un manejador de antes llega a la que sigue, y despierta a quien lee.
        early.cancel();
        assert!(fetch.recv().is_none());
        assert!(!rest.send(Event::Data(vec![4])));
        assert!(!heard.lock().unwrap().contains(&Feed::Read(2)), "lo de la otra no cuenta aqui");
    }

    #[test]
    fn handing_over_to_nobody_cancels_it() {
        let (feeder, fetch, _) = fed();
        let (rest, next, heard) = fed();
        drop(fetch);
        feeder.hand_over(next);
        assert!(!rest.send(Event::Data(vec![1])));
        assert_eq!(*heard.lock().unwrap(), [Feed::Closed]);
    }
}
