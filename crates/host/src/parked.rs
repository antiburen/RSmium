//! Respuestas opacas que guarda el navegador. El renderer no lee una opaca: de la que pide con
//! `fetch()` solo recibe la cabecera (sin nada de ella) y un numero; el cuerpo se queda aqui. Con
//! el numero puede darla de respuesta desde un service worker o guardarla en la Cache API
//! ([`rsm_cache::Bodies`]), y ni una cosa ni la otra le dejan ver lo que tiene. Un numero solo
//! vale para el documento que lo recibio.
//!
//! Lo que ocupa esta acotado sea cual sea el numero de quienes la leen: un solo cuerpo, del que
//! cada lector recibe otro trozo segun consume el anterior.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Instant;

use rsm_cache::{Bodies, Held, Opaque};
use rsm_idb::Client;
use rsm_net::isolation::Coep;
use rsm_net::{BlockReason, BodyTiming, Canceller, Event, Feed, Feeder, Fetch, Headers, NetError, RedirectMode, Request, ResponseHead, ResponseType};
use rsm_protocol::{DocumentId, PageId};
use rsm_url::Url;

/// Guardadas de un mismo documento.
const PER_DOCUMENT: usize = 256;
/// Bytes de cuerpo de una como mucho: de una mayor, lo que queda se deja en su conexion y ya solo
/// se puede dar de respuesta, una vez.
pub(crate) const MAX_BODY: usize = rsm_cache::MAX_OPAQUE;
/// Bytes de todas las guardadas.
const MAX_BYTES: usize = 64 << 20;
/// El presupuesto se cuenta a bloques enteros: que una se desaloje o no dice de lo que ocupan las
/// demas, como mucho, en cuantos bloques entran.
const BLOCK: usize = 256 << 10;
/// Bytes que un lector tiene sin consumir antes de dejar de mandarle mas.
const WINDOW: usize = 256 << 10;
/// Trozo mayor de los que se guardan (y de cada envio).
const PIECE: usize = 64 << 10;

/// El documento que pidio una guardada.
pub(crate) type Owner = (PageId, DocumentId);

/// El fin de un cuerpo de `bytes` que se empezo a pedir en `started`.
pub(crate) fn done(bytes: u64, started: Instant) -> Event {
    let response_end = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let timing = BodyTiming { response_end, transfer_size: 0, encoded_body_size: bytes, decoded_body_size: bytes };
    Event::Done { trailers: Headers::new(), timing }
}

/// La CSP de quien pide deja recibir la respuesta de `url`.
pub(crate) fn allowed(request: &Request, url: &Url) -> bool {
    *url == request.url || request.redirect_check.as_ref().is_none_or(|c| (c.0)(url))
}

enum State {
    /// Llega.
    Filling,
    Whole,
    Failed(NetError),
    /// No cabe: lo que queda de la descarga, para quien la de de respuesta.
    Over(Option<Box<Fetch>>),
    /// Ya no se guarda.
    Released,
}

/// Quien la esta recibiendo.
struct Reader {
    id: u64,
    feeder: Feeder,
    /// El trozo siguiente.
    next: usize,
    /// Lo mandado que aun no ha consumido.
    unread: usize,
}

/// Lo que queda por hacer fuera de los cerrojos: soltar o cortar una descarga puede avisar a otra
/// guardada.
#[must_use]
enum Later {
    Nothing,
    Cancel(Canceller),
    Release(Box<Fetch>),
    HandOver(Feeder, Box<Fetch>),
}

impl Later {
    fn run(self) {
        match self {
            Later::Nothing => {}
            Later::Cancel(c) => c.cancel(),
            Later::Release(f) => drop(f),
            Later::HandOver(to, rest) => to.hand_over(*rest),
        }
    }
}

/// Una respuesta y lo que ha llegado de ella.
pub(crate) struct Body {
    head: Box<ResponseHead>,
    chunks: Vec<Vec<u8>>,
    bytes: usize,
    started: Instant,
    state: State,
    readers: Vec<Reader>,
    last_reader: u64,
    /// La descarga que la llena, para cortarla si se suelta sin lectores.
    download: Option<Canceller>,
    /// Quien sigue la descarga de una soltada mientras llegaba.
    heir: Option<Feeder>,
}

impl Body {
    fn new(head: Box<ResponseHead>) -> Body {
        let (chunks, readers) = (Vec::new(), Vec::new());
        Body { head, chunks, bytes: 0, started: Instant::now(), state: State::Filling, readers, last_reader: 0, download: None, heir: None }
    }

    /// Manda al lector `at` lo que quepa en su ventana; si ya lo tiene todo, el fin, y se va.
    fn pump(&mut self, at: usize) {
        let r = &mut self.readers[at];
        while r.unread < WINDOW && r.next < self.chunks.len() {
            let data = self.chunks[r.next].clone();
            r.unread += data.len();
            r.next += 1;
            r.feeder.send(Event::Data(data));
        }
        if r.next < self.chunks.len() {
            return;
        }
        let end = match &self.state {
            State::Whole => done(self.bytes as u64, self.started),
            State::Failed(e) => Event::Error(e.clone()),
            _ => return,
        };
        self.readers.swap_remove(at).feeder.send(end);
    }

    fn pump_all(&mut self) {
        for at in (0..self.readers.len()).rev() {
            self.pump(at);
        }
    }

    fn told(&mut self, id: u64, feed: Feed) {
        let Some(at) = self.readers.iter().position(|r| r.id == id) else { return };
        match feed {
            Feed::Read(n) => {
                self.readers[at].unread = self.readers[at].unread.saturating_sub(n);
                self.pump(at);
            }
            Feed::Closed => drop(self.readers.swap_remove(at)),
        }
    }

    fn feed(&mut self, data: Vec<u8>) {
        self.bytes += data.len();
        if data.len() <= PIECE {
            self.chunks.push(data);
        } else {
            self.chunks.extend(data.chunks(PIECE).map(<[u8]>::to_vec));
        }
        self.pump_all();
    }

    fn finish(&mut self, state: State) {
        if matches!(self.state, State::Filling) {
            self.state = state;
            self.pump_all();
        }
    }

    /// Adelanta a `r` todo lo que le falta.
    fn push_rest(&self, r: &Reader) {
        for c in &self.chunks[r.next..] {
            r.feeder.send(Event::Data(c.clone()));
        }
    }

    /// Ya no cabe: de quienes la leen, el mas adelantado sigue de la red (los demas, error), y sin
    /// lector la red espera al que venga.
    fn overflow(&mut self, rest: Fetch) -> Later {
        let Some(first) = (0..self.readers.len()).max_by_key(|at| self.readers[*at].next) else {
            self.state = State::Over(Some(Box::new(rest)));
            return Later::Nothing;
        };
        let first = self.readers.swap_remove(first);
        self.push_rest(&first);
        (self.chunks, self.state) = (Vec::new(), State::Over(None));
        self.readers.clear();
        Later::HandOver(first.feeder, Box::new(rest))
    }

    /// Se deja de guardar. A quien la lee y va al dia se le da lo que le falta, y a quien va muy
    /// atras se le corta: lo que ocupaba se suelta ya. De una que llegaba, la descarga sigue para
    /// uno solo y sin lector se corta.
    fn release(&mut self) -> Later {
        let mut readers = std::mem::take(&mut self.readers);
        readers.retain(|r| self.chunks[r.next..].iter().map(Vec::len).sum::<usize>() <= WINDOW);
        let mut later = Later::Nothing;
        match std::mem::replace(&mut self.state, State::Released) {
            State::Filling => match readers.pop() {
                Some(r) => {
                    self.push_rest(&r);
                    self.heir = Some(r.feeder);
                }
                None => later = self.download.take().map_or(Later::Nothing, Later::Cancel),
            },
            State::Over(rest) => later = rest.map_or(Later::Nothing, Later::Release),
            end => {
                for r in readers {
                    self.push_rest(&r);
                    r.feeder.send(match &end {
                        State::Failed(e) => Event::Error(e.clone()),
                        _ => done(self.bytes as u64, self.started),
                    });
                }
            }
        }
        self.chunks = Vec::new();
        later
    }
}

type Slot = Arc<Mutex<Body>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lo que se le dice a la guardada de un lector suyo.
fn listener(body: Weak<Mutex<Body>>, id: u64) -> impl Fn(Feed) + Send + Sync + 'static {
    move |feed| {
        if let Some(body) = body.upgrade() {
            lock(&body).told(id, feed);
        }
    }
}

/// La da a quien lee `request`, con sus propias reglas. `Err`: ya no queda entera.
fn deliver(slot: &Slot, feeder: Feeder, request: &Request) -> Result<(), Feeder> {
    let mut body = lock(slot);
    if matches!(body.state, State::Over(None) | State::Released) {
        return Err(feeder);
    }
    let head = &body.head;
    let blocked = match request.embedder_policy {
        Coep::UnsafeNone => false,
        Coep::RequireCorp => !head.embeddable,
        Coep::Credentialless => !head.embeddable && head.credentials,
    };
    let refuse = if blocked {
        Some(BlockReason::Coep)
    } else if !allowed(request, &head.url) {
        Some(BlockReason::Csp)
    } else {
        None
    };
    if let Some(why) = refuse {
        feeder.send(Event::Error(NetError::Blocked(why)));
        return Ok(());
    }
    if head.url_list.len() > 1 && request.redirect != RedirectMode::Follow {
        return Ok(());
    }
    feeder.send(Event::Head(head.clone()));
    if let State::Over(rest) = &mut body.state {
        // La unica que la recibe desde aqui: lo guardado pasa a ser suyo.
        let rest = rest.take();
        let chunks = std::mem::take(&mut body.chunks);
        body.state = State::Over(None);
        drop(body);
        for c in chunks {
            feeder.send(Event::Data(c));
        }
        if let Some(rest) = rest {
            feeder.hand_over(*rest);
        }
        return Ok(());
    }
    body.last_reader += 1;
    let id = body.last_reader;
    let (next, tail) = Fetch::fed(listener(Arc::downgrade(slot), id));
    body.readers.push(Reader { id, feeder: next, next: 0, unread: 0 });
    drop(body);
    // Fuera del cerrojo: si ya nadie lee, avisa enseguida.
    feeder.hand_over(tail);
    let mut body = lock(slot);
    if let Some(at) = body.readers.iter().position(|r| r.id == id) {
        body.pump(at);
    }
    Ok(())
}

/// Lo que cuenta en el presupuesto una de `bytes`.
fn charge(bytes: usize) -> usize {
    bytes.min(MAX_BODY).div_ceil(BLOCK) * BLOCK
}

struct Item {
    /// `None`: su documento se fue y solo queda para quienes ya la estan leyendo.
    owner: Option<Owner>,
    token: u64,
    charged: usize,
    body: Slot,
}

/// Las guardadas: la mas vieja se va primero. Todo lo que ocupan esta aqui contado.
#[derive(Default)]
struct Items {
    next: u64,
    bytes: usize,
    items: VecDeque<Item>,
}

impl Items {
    fn remove(&mut self, at: usize) -> Later {
        let Some(i) = self.items.remove(at) else { return Later::Nothing };
        self.bytes -= i.charged;
        lock(&i.body).release()
    }

    /// Se van las de documentos que ya no estan y que nadie lee.
    fn sweep(&mut self) -> Vec<Later> {
        let mut later = Vec::new();
        while let Some(at) = self.items.iter().position(|x| x.owner.is_none() && lock(&x.body).readers.is_empty()) {
            later.push(self.remove(at));
        }
        later
    }

    fn add(&mut self, owner: Owner, body: Slot) -> (u64, Vec<Later>) {
        let mut later = self.sweep();
        let theirs = |x: &Item| x.owner == Some(owner);
        if self.items.iter().filter(|x| theirs(x)).count() >= PER_DOCUMENT
            && let Some(at) = self.items.iter().position(theirs)
        {
            later.push(self.remove(at));
        }
        self.next += 1;
        self.items.push_back(Item { owner: Some(owner), token: self.next, charged: 0, body });
        (self.next, later)
    }

    /// La guardada `token` tiene ya `total` bytes: se van las mas viejas que no quepan con ella,
    /// antes las que nadie esta leyendo.
    fn grow(&mut self, token: u64, total: usize) -> Vec<Later> {
        let mut later = self.sweep();
        let Some(i) = self.items.iter_mut().find(|x| x.token == token) else { return later };
        let now = charge(total);
        self.bytes = self.bytes - i.charged + now;
        i.charged = now;
        while self.bytes > MAX_BYTES {
            let victim = |read: bool| self.items.iter().position(|x| x.token != token && x.charged > 0 && (read || lock(&x.body).readers.is_empty()));
            let Some(at) = victim(false).or_else(|| victim(true)) else { break };
            later.push(self.remove(at));
        }
        later
    }
}

/// Como acabo de llegar una que se guarda.
pub(crate) enum Filled {
    Whole(BodyTiming),
    /// No se guarda entera.
    Over,
    Failed(NetError),
}

#[derive(Clone, Default)]
pub(crate) struct Parked(Arc<Mutex<Items>>);

/// Una que empieza a llegar.
pub(crate) struct Filling {
    store: Parked,
    token: u64,
    body: Slot,
}

impl Parked {
    /// Guarda la de cabecera `head`, que aun no ha llegado; su numero y donde meterla.
    pub(crate) fn open(&self, owner: Owner, head: Box<ResponseHead>) -> (u64, Filling) {
        let body = Arc::new(Mutex::new(Body::new(head)));
        let (token, later) = lock(&self.0).add(owner, body.clone());
        later.into_iter().for_each(Later::run);
        (token, Filling { store: self.clone(), token, body })
    }

    fn grow(&self, token: u64, total: usize) {
        let later = lock(&self.0).grow(token, total);
        later.into_iter().for_each(Later::run);
    }

    fn body(&self, owner: Owner, token: u64) -> Option<Slot> {
        lock(&self.0).items.iter().find(|x| x.owner == Some(owner) && x.token == token).map(|x| x.body.clone())
    }

    /// Da la `token` de `owner` a quien lee `request`. `Err`: no la tiene (entera).
    pub(crate) fn deliver(&self, owner: Owner, token: u64, feeder: Feeder, request: &Request) -> Result<(), Feeder> {
        match self.body(owner, token) {
            Some(b) => deliver(&b, feeder, request),
            None => Err(feeder),
        }
    }

    /// Se van las de una pagina (cambia de documento o se cierra). Lo que ya se esta leyendo sigue
    /// (contado) hasta que acabe.
    pub(crate) fn drop_page(&self, page: PageId) {
        let later = {
            let mut items = lock(&self.0);
            items.items.iter_mut().filter(|x| x.owner.is_some_and(|o| o.0 == page)).for_each(|x| x.owner = None);
            items.sweep()
        };
        later.into_iter().for_each(Later::run);
    }
}

impl Filling {
    /// Lee la descarga (en su hilo) hasta que acaba o deja de guardarse. `None` si `stopped`: ya
    /// no la quiere quien la pidio.
    pub(crate) fn fill(self, mut fetch: Fetch, stopped: impl Fn() -> bool) -> Option<Filled> {
        lock(&self.body).download = Some(fetch.canceller());
        loop {
            let ev = fetch.recv();
            let mut body = lock(&self.body);
            if matches!(body.state, State::Released) {
                // Se solto mientras llegaba: la sigue quien la estaba leyendo, si queda.
                let heir = body.heir.take();
                drop(body);
                match (heir, ev) {
                    (Some(heir), Some(Event::Data(d))) => {
                        heir.send(Event::Data(d));
                        heir.hand_over(fetch);
                    }
                    (Some(heir), Some(end @ (Event::Done { .. } | Event::Error(_)))) => {
                        heir.send(end);
                    }
                    (Some(heir), _) => heir.hand_over(fetch),
                    (None, _) => {}
                }
                return (!stopped()).then_some(Filled::Over);
            }
            if stopped() {
                body.finish(State::Failed(NetError::ConnectionClosed));
                return None;
            }
            match ev {
                Some(Event::Data(d)) => {
                    body.feed(d);
                    let total = body.bytes;
                    if total > MAX_BODY {
                        let later = body.overflow(fetch);
                        drop(body);
                        later.run();
                        self.store.grow(self.token, total);
                        return Some(Filled::Over);
                    }
                    drop(body);
                    self.store.grow(self.token, total);
                }
                Some(Event::Progress { .. } | Event::Head(_)) => {}
                Some(Event::Done { timing, .. }) => {
                    body.finish(State::Whole);
                    return Some(Filled::Whole(timing));
                }
                Some(Event::Error(e)) => {
                    body.finish(State::Failed(e.clone()));
                    return Some(Filled::Failed(e));
                }
                None => {
                    body.finish(State::Failed(NetError::ConnectionClosed));
                    return Some(Filled::Failed(NetError::ConnectionClosed));
                }
            }
        }
    }
}

impl Bodies for Parked {
    fn held(&self, client: Client, token: u64) -> Held {
        let Some(body) = self.body((client.page, client.doc), token) else { return Held::Gone };
        let body = lock(&body);
        let h = &body.head;
        match body.state {
            State::Filling | State::Released => Held::Gone,
            State::Failed(_) => Held::Broken,
            State::Over(_) => Held::TooLarge { url: h.url.as_str().to_string(), identity: h.identity, embeddable: h.embeddable, credentials: h.credentials },
            State::Whole => Held::Yes(Box::new(Opaque {
                status: h.status,
                status_text: h.status_text.clone(),
                headers: h.headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(),
                url_list: h.url_list.iter().map(|u| u.as_str().to_string()).collect(),
                embeddable: h.embeddable,
                credentials: h.credentials,
                identity: h.identity,
                body: body.chunks.concat(),
            })),
        }
    }

    fn hold(&self, client: Client, o: Opaque) -> Option<u64> {
        let url_list: Vec<Url> = o.url_list.iter().map(|u| Url::parse(u)).collect::<Result<_, _>>().ok()?;
        let mut headers = Headers::new();
        for (n, v) in &o.headers {
            headers.append(n, v);
        }
        let url = url_list.last()?.clone();
        let mut head = ResponseHead::supplied(url, None, o.status, o.status_text, headers, ResponseType::Opaque);
        (head.url_list, head.embeddable, head.credentials, head.identity) = (url_list, o.embeddable, o.credentials, o.identity);
        let (token, filling) = self.open((client.page, client.doc), Box::new(head));
        let n = o.body.len();
        let mut body = lock(&filling.body);
        body.feed(o.body);
        body.finish(State::Whole);
        drop(body);
        self.grow(token, n);
        Some(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(page: PageId, doc: DocumentId) -> Client {
        Client { host: 1, page, doc, ctx: 0 }
    }

    fn opaque(bytes: usize) -> Opaque {
        Opaque {
            status: 200,
            status_text: String::new(),
            headers: Vec::new(),
            url_list: vec!["https://b.example/x".into()],
            embeddable: false,
            credentials: true,
            identity: 3,
            body: vec![1; bytes],
        }
    }

    fn there(p: &Parked, page: PageId, doc: DocumentId, token: u64) -> bool {
        matches!(p.held(client(page, doc), token), Held::Yes(_))
    }

    #[test]
    fn parked_answers_are_bounded_and_only_for_their_document() {
        let p = Parked::default();
        let first = p.hold(client(1, 1), opaque(1)).unwrap();
        let other = p.hold(client(2, 1), opaque(1)).unwrap();
        assert!(!there(&p, 2, 1, first), "la de otra pagina no se saca");
        assert!(!there(&p, 1, 2, first), "la de otro documento tampoco");
        assert!(there(&p, 1, 1, first) && there(&p, 1, 1, first), "se saca las veces que haga falta");
        let more: Vec<u64> = (0..PER_DOCUMENT).map(|_| p.hold(client(1, 1), opaque(1)).unwrap()).collect();
        assert!(!there(&p, 1, 1, first), "la mas vieja del documento se fue");
        assert!(there(&p, 1, 1, more[0]));
        let big: Vec<u64> = (0..MAX_BYTES / MAX_BODY).map(|_| p.hold(client(3, 1), opaque(MAX_BODY)).unwrap()).collect();
        assert!(!there(&p, 2, 1, other) && !there(&p, 1, 1, more[1]), "no caben con estas");
        assert_eq!(lock(&p.0).bytes, MAX_BYTES);
        p.drop_page(3);
        assert!(!there(&p, 3, 1, big[0]));
        assert_eq!(lock(&p.0).bytes, 0);
        // El numero va en una marca que entienden los dos que la leen.
        assert_eq!(rsm_sw::answer::PARKED_MARK, rsm_cache_wire::MARK_PARKED);
    }

    /// El presupuesto se cuenta a bloques: lo que se desaloja no depende de unos bytes.
    #[test]
    fn what_a_parked_answer_counts_is_rounded_up() {
        assert_eq!([0, 1, BLOCK, BLOCK + 1].map(charge), [0, BLOCK, BLOCK, 2 * BLOCK]);
        assert_eq!(charge(MAX_BODY + 1), charge(MAX_BODY), "ni cuanto pasa de lo que cabe");
    }

    /// Lo que un lector tiene ya de su respuesta: bytes del cuerpo y si ha acabado bien.
    fn read(f: &mut Fetch) -> (usize, Option<bool>) {
        let mut bytes = 0;
        loop {
            match f.try_recv() {
                Some(Event::Data(d)) => bytes += d.len(),
                Some(Event::Done { .. }) => return (bytes, Some(true)),
                Some(Event::Error(_)) => return (bytes, Some(false)),
                Some(_) => {}
                None => return (bytes, None),
            }
        }
    }

    fn reader(p: &Parked, token: u64) -> Option<Fetch> {
        let (feeder, fetch) = Fetch::fed(|_| {});
        let request = Request::get(Url::parse("https://b.example/x").unwrap());
        p.deliver((1, 1), token, feeder, &request).ok().map(|()| fetch)
    }

    /// Una que empieza a llegar, con lo que la va a llenar.
    fn open(p: &Parked) -> (u64, Filling, Feeder, Fetch) {
        let url = Url::parse("https://b.example/x").unwrap();
        let head = ResponseHead::supplied(url, None, 200, String::new(), Headers::new(), ResponseType::Opaque);
        let (network, fetch) = Fetch::fed(|_| {});
        let (token, filling) = p.open((1, 1), Box::new(head));
        (token, filling, network, fetch)
    }

    /// Una que llega con `sizes`, sin acabar todavia si no cabe; con `early`, con un lector desde
    /// antes.
    fn arriving(p: &Parked, sizes: &[usize], early: bool) -> (u64, Option<Fetch>, Filled, Feeder) {
        let (token, filling, network, fetch) = open(p);
        let first = early.then(|| reader(p, token).expect("llegando"));
        assert!(matches!(p.held(client(1, 1), token), Held::Gone), "aun no esta entera");
        for n in sizes {
            network.send(Event::Data(vec![0; *n]));
        }
        if sizes.iter().sum::<usize>() <= MAX_BODY {
            network.send(done(0, Instant::now()));
        }
        let filled = filling.fill(fetch, || false).expect("querida");
        (token, first, filled, network)
    }

    #[test]
    fn a_parked_answer_reaches_who_asks_while_it_arrives_and_after() {
        let p = Parked::default();
        let (token, first, filled, _network) = arriving(&p, &[10, 20], true);
        assert!(matches!(filled, Filled::Whole(_)));
        assert_eq!(read(&mut first.unwrap()), (30, Some(true)));
        assert_eq!(read(&mut reader(&p, token).unwrap()), (30, Some(true)));
        assert!(matches!(p.held(client(1, 1), token), Held::Yes(o) if o.body.len() == 30));
    }

    /// Una que no cabe no se guarda entera: quien ya la lee sigue de la red, y sin lector espera a
    /// uno, que es el unico.
    #[test]
    fn a_parked_answer_that_does_not_fit_is_given_once() {
        for early in [true, false] {
            let p = Parked::default();
            let (token, first, filled, network) = arriving(&p, &[MAX_BODY, 1], early);
            assert!(matches!(filled, Filled::Over));
            assert!(matches!(p.held(client(1, 1), token), Held::TooLarge { identity: 0, .. }));
            let mut only = match first {
                Some(f) => f,
                None => reader(&p, token).expect("el primero"),
            };
            network.send(Event::Data(vec![0; 5]));
            network.send(done(0, Instant::now()));
            assert_eq!(read(&mut only), (MAX_BODY + 6, Some(true)), "{early}");
            assert!(reader(&p, token).is_none(), "ya no queda");
        }
    }

    /// Muchos que la piden y no leen no la multiplican: cada uno tiene una ventana pendiente.
    #[test]
    fn a_parked_answer_given_to_many_who_do_not_read_is_held_once() {
        let p = Parked::default();
        let token = p.hold(client(1, 1), opaque(MAX_BODY)).unwrap();
        let mut waiting: Vec<Fetch> = (0..64).map(|_| reader(&p, token).unwrap()).collect();
        let body = p.body((1, 1), token).unwrap();
        let pending = |n: usize| {
            let b = lock(&body);
            assert_eq!(b.readers.len(), n);
            assert_eq!(b.chunks.iter().map(Vec::len).sum::<usize>(), MAX_BODY);
            b.readers.iter().map(|r| r.unread).max().unwrap_or(0)
        };
        assert!(pending(64) < WINDOW + PIECE);
        assert_eq!(read(&mut waiting.pop().unwrap()), (MAX_BODY, Some(true)), "quien lee la tiene entera");
        assert!(pending(63) < WINDOW + PIECE);
        waiting.clear();
        assert_eq!(pending(0), 0, "quien la suelta deja de contar");
    }

    /// El cupo del documento se llena: la mas vieja se va, la lean o no.
    fn evict(p: &Parked) {
        for _ in 0..PER_DOCUMENT {
            p.hold(client(1, 1), opaque(0)).unwrap();
        }
    }

    /// Una que se desaloja mientras llega deja de ocupar: sin lector se corta la descarga; quien va
    /// al dia sigue de la red, y a quien va muy atras se le corta.
    #[test]
    fn an_evicted_download_stops_accumulating() {
        for (arrived, early, expected) in [(10, false, None), (10, true, Some((15, Some(true)))), (4 * WINDOW, true, Some((WINDOW, Some(false))))] {
            let p = Parked::default();
            let (token, filling, network, fetch) = open(&p);
            let mut first = early.then(|| reader(&p, token).expect("llegando"));
            lock(&filling.body).download = Some(fetch.canceller());
            lock(&filling.body).feed(vec![0; arrived]);
            p.grow(token, arrived);
            let body = filling.body.clone();
            evict(&p);
            assert!(reader(&p, token).is_none() && lock(&body).chunks.is_empty(), "{arrived} {early}");
            let goes_on = network.send(Event::Data(vec![0; 5]));
            assert_eq!(goes_on, expected.is_some_and(|x| x.1 == Some(true)), "{arrived} {early}");
            network.send(done(0, Instant::now()));
            assert!(matches!(filling.fill(fetch, || false), Some(Filled::Over)));
            assert_eq!(first.as_mut().map(read), expected, "{arrived} {early}");
        }
    }
}
