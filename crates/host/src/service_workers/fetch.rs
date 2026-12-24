//! El punto por el que pasa lo que piden los documentos y las navegaciones antes de salir a la red:
//! aqui se decide quien responde, la red o el service worker que controla al documento (de momento,
//! solo para sus subrecursos).
//!
//! La respuesta de un service worker llega al renderer como la de la red, por un [`Fetch`]
//! alimentado desde aqui. Del hilo no se fia nada: cada mensaje se juzga contra la peticion del
//! cliente ([`rsm_sw::answer`]), no manda mas cuerpo del credito que se le da
//! ([`rsm_sw::credits`]) y de una respuesta opaca no sale de el ni un byte: se entrega la que
//! descargo la red, que se guarda aqui ([`Parked`]).

use super::*;
use rsm_net::isolation::Coep;
use rsm_net::{
    BlockReason, Body, BodyTiming, CacheMode as Cache, CredentialsMode, Destination as Dest, Event, Feed, Feeder, Fetch, Headers, Mode, NetError,
    RedirectMode as Redirect, ReferrerPolicy as Referrer, Request, ResponseHead, ResponseType,
};
use rsm_sw::answer::{self, Answer, Kind, Verdict};

/// Respuestas opacas guardadas para una misma pagina oculta.
const PARKED_PER_PAGE: usize = 16;
/// Bytes de cuerpo de una antes de dejar el resto en la conexion.
const PARKED_BODY: usize = 4 << 20;
/// Lo mas que se espera a tenerla entera antes de dar su cabecera al hilo: una que no acaba
/// sigue en su conexion.
const PARKED_WAIT: Duration = Duration::from_secs(2);
/// Bytes de todas las guardadas.
const PARKED_BYTES: usize = 32 << 20;

/// Quien pide: de ello depende que service worker puede responder y el cupo de hilos de red.
#[derive(Debug, Clone, Copy)]
pub enum Asker {
    /// Un documento de la pestana `top`, o un worker suyo: un subrecurso. `client`: el documento
    /// que lo pide, si su service worker puede responderlo (no un worker ni con `keepalive`).
    Subresource { top: PageId, client: Option<PageId> },
    /// Un marco de la pestana `top` que navega.
    Frame { top: PageId },
    /// Una pestana que navega.
    Tab,
}

/// Una peticion en manos de un service worker.
pub(super) struct Intercept {
    version: VerId,
    /// El renderer de quien pidio: su cupo de cuerpo sin leer.
    reader: u32,
    /// Con lo que pide a la red si al final le toca a ella.
    group: u64,
    net: rsm_net::Client,
    /// La peticion, mientras no se ha contestado.
    request: Option<Box<Request>>,
    feeder: Feeder,
    started: Instant,
    received: u64,
}

impl Intercept {
    /// La respuesta la da la red.
    fn fall_back(self, request: Request) {
        self.feeder.hand_over(self.net.fetch_for(self.group, request));
    }
}

/// Numero de un evento `fetch` entre los de los dos perfiles.
fn key_of(incognito: bool, event: u64) -> u64 {
    event << 1 | u64::from(incognito)
}

fn message(code: u32, event: u64, value: Option<u64>) -> Item {
    let mut l = vec![Item::Num(f64::from(code)), Item::Num(event as f64)];
    l.extend(value.map(|v| Item::Num(v as f64)));
    Item::List(l)
}

impl Processes {
    /// La respuesta a `request`, que llega como la de la red venga de donde venga. `client`: la red
    /// del perfil de quien pide.
    pub fn fetch_as(&mut self, asker: Asker, client: &rsm_net::Client, request: Request) -> Fetch {
        match asker {
            Asker::Subresource { top, client: doc } => {
                let group = u64::from(top);
                let target = doc.filter(|_| interceptable(&request)).and_then(|page| self.sw_fetch_target(page));
                match target {
                    Some(target) => self.sw_intercept(target, group, client, request),
                    None => client.fetch_for(group, request),
                }
            }
            Asker::Frame { top } => client.fetch_for(u64::from(top), request),
            Asker::Tab => client.fetch(request),
        }
    }

    /// La version que responde por el documento de `page`, con su perfil y el cliente.
    fn sw_fetch_target(&mut self, page: PageId) -> Option<(bool, VerId, Client)> {
        let p = self.pages.get(&page)?;
        let (who, incognito) = (Client { host: p.host, page, doc: p.doc, ctx: 0 }, p.net.incognito);
        let version = self.sw.registry(incognito)?.fetch_version(&who)?;
        Some((incognito, version, who))
    }

    fn sw_intercept(&mut self, (incognito, version, who): (bool, VerId, Client), group: u64, net: &rsm_net::Client, request: Request) -> Fetch {
        let item = request_item(&request);
        let Some(reg) = self.sw.registry(incognito) else { return net.fetch_for(group, request) };
        let event = reg.dispatch_fetch(version, &who, item);
        let key = key_of(incognito, event);
        let inbox = self.inbox.clone();
        let (feeder, fetch) = Fetch::fed(move |feed| inbox.push(HostMsg::SwFeed { key, feed }));
        let (net, request, started) = (net.clone(), Some(Box::new(request)), Instant::now());
        self.sw.intercepts.insert(key, Intercept { version, reader: who.host, group, net, request, feeder, started, received: 0 });
        self.sw_run(incognito);
        fetch
    }

    /// El registro dio por acabado el evento `event`. Lo que no llego a salir va a la red; lo que
    /// salio y quedo a medias es un error de red.
    pub(super) fn sw_unanswered(&mut self, incognito: bool, event: u64, sent: bool) {
        let key = key_of(incognito, event);
        let Some(mut i) = self.sw.intercepts.remove(&key) else { return };
        let reader = i.reader;
        if let Some(r) = i.request.take().filter(|_| !sent) {
            i.fall_back(*r);
        }
        self.sw.credits.end(key);
        self.sw_refill(reader);
    }

    /// Un mensaje de respuesta a `fetch` del hilo `thread`, que corre en la pagina oculta
    /// `hidden`. `Err`: se salio del protocolo.
    pub(super) fn sw_answer(&mut self, incognito: bool, hidden: PageId, thread: Client, it: &Item) -> Result<(), &'static str> {
        if op::check(it).is_err() {
            return Err("respuesta a fetch mal formada");
        }
        let Some(l) = it.list() else { return Ok(()) };
        let event = l.get(1).and_then(Item::uint).unwrap_or(0);
        let key = key_of(incognito, event);
        // Tarde (ya no se esperaba) o de otro hilo: no cuenta.
        if !self.sw.registry(incognito).is_some_and(|r| r.fetch_in_flight(&thread, event)) {
            return Ok(());
        }
        let Some(mut i) = self.sw.intercepts.remove(&key) else { return Ok(()) };
        let reader = i.reader;
        match (op::code(it), i.request.take()) {
            (Some(op::RESPOND), Some(request)) => self.sw_respond(key, i, *request, (hidden, thread), l),
            (Some(op::FALLBACK), Some(request)) => i.fall_back(*request),
            // Al soltarlo, error de red.
            (Some(op::FAIL), Some(_)) => {}
            (Some(op::BODY), None) => {
                let bytes = match l.get(2) {
                    Some(Item::Bytes(b)) => b.clone(),
                    _ => Vec::new(),
                };
                if !self.sw.credits.received(key, bytes.len() as u64) {
                    return Err("cuerpo de una respuesta sin credito");
                }
                i.received += bytes.len() as u64;
                i.feeder.send(Event::Data(bytes));
                self.sw.intercepts.insert(key, i);
            }
            (Some(op::BODY_END), None) => {
                let end = match l.get(2).and_then(Item::bool) {
                    Some(true) => done(i.received, i.started),
                    _ => Event::Error(NetError::ConnectionClosed),
                };
                i.feeder.send(end);
                self.sw.credits.end(key);
            }
            _ => return Err("respuesta a fetch fuera de orden"),
        }
        self.sw_refill(reader);
        Ok(())
    }

    fn sw_respond(&mut self, key: u64, i: Intercept, request: Request, (hidden, thread): (PageId, Client), l: &[Item]) {
        let event = key >> 1;
        let has_body = l.get(8).and_then(Item::bool).unwrap_or(false);
        let origin = request.initiator.as_ref().map(Origin::serialize).unwrap_or_default();
        let answer = answer::parse(l);
        let verdict = answer.as_ref().map_or(Verdict::Refuse, |a| answer::judge(a, &request.url, &origin, mode(request.mode), redirect(request.redirect)));
        let mut wanted = false;
        // La peticion queda atendida (no rechazada).
        let mut taken = true;
        match (verdict, answer) {
            (Verdict::Supplied { url }, Some(a)) => {
                if !allowed(&request, &url) {
                    taken = false;
                    i.feeder.send(Event::Error(NetError::Blocked(BlockReason::Csp)));
                } else {
                    let head = head_of(a, url, &request, &origin);
                    i.feeder.send(Event::Head(Box::new(head)));
                    wanted = has_body && request.method.as_str() != "HEAD";
                    if wanted {
                        self.sw.credits.open(key, i.reader);
                        self.sw.intercepts.insert(key, i);
                    } else {
                        i.feeder.send(done(0, i.started));
                    }
                }
            }
            (Verdict::Parked(token), _) => {
                let found = token.and_then(|t| self.sw.parked.lock().ok()?.take(hidden, t));
                match found {
                    Some(stored) => stored.deliver(i.feeder, &request),
                    // La guardada ya no esta (o salio de la Cache API, sin cuerpo): a la red.
                    None => i.fall_back(request),
                }
            }
            _ => taken = false,
        }
        if has_body && !wanted {
            let stop = vec![Item::Num(f64::from(op::ABORT)), Item::Num(event as f64), Item::Bool(taken)];
            self.sw_deliver(thread, &Item::List(stop));
        }
    }

    /// Quien lee una respuesta saco bytes, o ya no la quiere.
    pub(crate) fn sw_feed(&mut self, key: u64, feed: Feed) {
        let reader = self.sw.credits.reader(key);
        match feed {
            Feed::Read(n) => self.sw.credits.read(key, n as u64),
            Feed::Closed => {
                self.sw.credits.close(key);
                let (incognito, event) = (key & 1 == 1, key >> 1);
                if let Some(i) = self.sw.intercepts.remove(&key)
                    && let Some(reg) = self.sw.registry(incognito)
                {
                    let thread = reg.fetch_worker(i.version, event);
                    reg.forget_fetch(i.version, event);
                    if let Some(to) = thread {
                        self.sw_deliver(to, &message(op::ABORT, event, None));
                    }
                }
            }
        }
        if let Some(reader) = reader {
            self.sw_refill(reader);
        }
    }

    /// Da el credito que toque a las respuestas que van a `reader`.
    fn sw_refill(&mut self, reader: u32) {
        for (key, bytes) in self.sw.credits.refill(reader) {
            let (incognito, event) = (key & 1 == 1, key >> 1);
            let Some(version) = self.sw.intercepts.get(&key).map(|i| i.version) else { continue };
            if let Some(to) = self.sw.registry(incognito).and_then(|r| r.fetch_worker(version, event)) {
                self.sw_deliver(to, &message(op::CREDIT, event, Some(bytes)));
            }
        }
    }

    /// Donde guardar las opacas que pida el hilo de `page`, si puede responder peticiones.
    pub(crate) fn sw_park(&mut self, page: PageId) -> Option<Park> {
        let h = self.sw.hidden.get(&page)?;
        let (incognito, version) = (h.incognito, h.version);
        let handles = self.sw.registry(incognito)?.handles_fetch(version);
        handles.then(|| Park { store: self.sw.parked.clone(), page })
    }
}

/// Un service worker puede responderla: HTTP(S) de un origen seguro y lo que cabe en un mensaje.
fn interceptable(r: &Request) -> bool {
    matches!(r.url.scheme(), "http" | "https")
        && r.url.origin().is_potentially_trustworthy()
        && !r.url.has_credentials()
        && r.url.as_str().len() <= op::MAX_URL
        // Los medios piden rangos: de momento van directos.
        && !matches!(r.destination, Dest::Media | Dest::Worker | Dest::SharedWorker)
        && !matches!(&r.body, Body::Bytes(b) if b.len() > op::MAX_MESSAGE)
}

fn mode(m: Mode) -> &'static str {
    match m {
        Mode::Navigate => "navigate",
        Mode::SameOrigin => "same-origin",
        Mode::NoCors => "no-cors",
        Mode::Cors => "cors",
    }
}

fn redirect(r: Redirect) -> &'static str {
    match r {
        Redirect::Follow => "follow",
        Redirect::Error => "error",
        Redirect::Manual => "manual",
    }
}

/// La peticion como la recibe el hilo (ver [`op`]).
fn request_item(r: &Request) -> Item {
    let headers = r.headers.iter().map(|(n, v)| Item::List(vec![Item::str(n), Item::str(v)])).collect();
    let body = match &r.body {
        Body::Bytes(b) => Item::Bytes(b.to_vec()),
        _ => Item::Null,
    };
    let destination = match r.destination {
        Dest::Empty => "",
        d => d.as_str(),
    };
    let credentials = match r.credentials {
        CredentialsMode::Omit => "omit",
        CredentialsMode::SameOrigin => "same-origin",
        CredentialsMode::Include => "include",
    };
    let cache = match r.cache {
        Cache::Default => "default",
        Cache::NoStore => "no-store",
        Cache::Reload => "reload",
        Cache::NoCache => "no-cache",
        Cache::ForceCache => "force-cache",
        Cache::OnlyIfCached => "only-if-cached",
    };
    let policy = r.referrer_policy.map_or("", |p| match p {
        Referrer::NoReferrer => "no-referrer",
        Referrer::NoReferrerWhenDowngrade => "no-referrer-when-downgrade",
        Referrer::SameOrigin => "same-origin",
        Referrer::Origin => "origin",
        Referrer::StrictOrigin => "strict-origin",
        Referrer::OriginWhenCrossOrigin => "origin-when-cross-origin",
        Referrer::StrictOriginWhenCrossOrigin => "strict-origin-when-cross-origin",
        Referrer::UnsafeUrl => "unsafe-url",
    });
    let referrer = rsm_net::compute_referrer(r.referrer.as_ref(), &r.url, r.referrer_policy).unwrap_or_default();
    Item::List(vec![
        Item::str(r.url.as_str()),
        Item::str(r.method.as_str()),
        Item::List(headers),
        body,
        Item::str(destination),
        Item::str(mode(r.mode)),
        Item::str(credentials),
        Item::str(cache),
        Item::str(redirect(r.redirect)),
        Item::str(&referrer),
        Item::str(policy),
    ])
}

/// La CSP del cliente vale tambien para la URL de la que dice ser la respuesta.
fn allowed(request: &Request, url: &Url) -> bool {
    *url == request.url || request.redirect_check.as_ref().is_none_or(|c| (c.0)(url))
}

/// La cabecera de una respuesta que da el hilo, ya admitida como de `url`.
fn head_of(a: Answer, url: Url, request: &Request, origin: &str) -> ResponseHead {
    let mut headers = Headers::new();
    for (n, v) in &a.headers {
        headers.append(n, v);
    }
    let kind = match a.kind {
        Kind::Cors => ResponseType::Cors,
        Kind::OpaqueRedirect => ResponseType::OpaqueRedirect,
        _ => ResponseType::Basic,
    };
    let own = url.origin().serialize() == origin;
    let from = a.redirected.then(|| request.url.clone());
    let mut head = ResponseHead::supplied(url, from, a.status, a.status_text, headers, kind);
    head.timing.timing_allow_passed = own;
    head
}

/// El fin de un cuerpo de `bytes` que se empezo a pedir en `started`.
fn done(bytes: u64, started: Instant) -> Event {
    let response_end = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let timing = BodyTiming { response_end, transfer_size: 0, encoded_body_size: bytes, decoded_body_size: bytes };
    Event::Done { trailers: Headers::new(), timing }
}

// ---- opacas guardadas ----

/// Como sigue una guardada tras lo leido.
enum Tail {
    Live(Box<Fetch>),
    End(Box<Event>),
}

/// Una respuesta opaca que pidio un service worker, entera o hasta donde cabe.
pub(crate) struct Stored {
    head: Box<ResponseHead>,
    body: Vec<Vec<u8>>,
    bytes: usize,
    tail: Tail,
}

impl Stored {
    /// La recibe el cliente de `request`, con sus propias reglas.
    fn deliver(self, feeder: Feeder, request: &Request) {
        let head = self.head;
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
        } else if head.url_list.len() <= 1 || request.redirect == Redirect::Follow {
            feeder.send(Event::Head(head));
            for chunk in self.body {
                feeder.send(Event::Data(chunk));
            }
            match self.tail {
                Tail::Live(rest) => feeder.hand_over(*rest),
                Tail::End(end) => {
                    feeder.send(*end);
                }
            }
        }
    }
}

/// Las opacas guardadas: la mas vieja se va primero.
#[derive(Default)]
pub(crate) struct Parked {
    next: u64,
    bytes: usize,
    items: VecDeque<(PageId, u64, Stored)>,
}

impl Parked {
    fn put(&mut self, page: PageId, stored: Stored) -> u64 {
        if self.items.iter().filter(|x| x.0 == page).count() >= PARKED_PER_PAGE
            && let Some(at) = self.items.iter().position(|x| x.0 == page)
        {
            self.remove(at);
        }
        while self.bytes + stored.bytes > PARKED_BYTES && !self.items.is_empty() {
            self.remove(0);
        }
        self.next += 1;
        self.bytes += stored.bytes;
        self.items.push_back((page, self.next, stored));
        self.next
    }

    fn remove(&mut self, at: usize) -> Option<Stored> {
        let (_, _, stored) = self.items.remove(at)?;
        self.bytes -= stored.bytes;
        Some(stored)
    }

    /// Solo la saca la pagina que la pidio.
    fn take(&mut self, page: PageId, token: u64) -> Option<Stored> {
        let at = self.items.iter().position(|x| x.0 == page && x.1 == token)?;
        self.remove(at)
    }

    pub(super) fn drop_page(&mut self, page: PageId) {
        while let Some(at) = self.items.iter().position(|x| x.0 == page) {
            self.remove(at);
        }
    }
}

/// El sitio de las opacas de una pagina oculta.
pub(crate) struct Park {
    store: Arc<Mutex<Parked>>,
    page: PageId,
}

impl Park {
    /// Lee la respuesta de cabecera `head` (en el hilo de su descarga) y la guarda; su numero, o
    /// `None` si `stopped`: ya no la quiere nadie.
    pub(crate) fn keep(self, head: Box<ResponseHead>, mut fetch: Fetch, stopped: impl Fn() -> bool) -> Option<u64> {
        let (mut body, mut bytes) = (Vec::new(), 0);
        let until = Instant::now() + PARKED_WAIT;
        let end = loop {
            if stopped() {
                return None;
            }
            if bytes >= PARKED_BODY {
                break None;
            }
            match fetch.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Some(Event::Data(d))) => {
                    bytes += d.len();
                    body.push(d);
                }
                Ok(Some(Event::Progress { .. } | Event::Head(_))) => {}
                Ok(Some(end)) => break Some(end),
                Ok(None) => break Some(Event::Error(NetError::ConnectionClosed)),
                Err(()) => break None,
            }
        };
        let tail = match end {
            Some(end) => Tail::End(Box::new(end)),
            None => Tail::Live(Box::new(fetch)),
        };
        Some(self.store.lock().ok()?.put(self.page, Stored { head, body, bytes, tail }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(bytes: usize) -> Stored {
        let url = Url::parse("https://b.example/x").unwrap();
        let head = ResponseHead::supplied(url, None, 200, String::new(), Headers::new(), ResponseType::Opaque);
        Stored { head: Box::new(head), body: Vec::new(), bytes, tail: Tail::End(Box::new(done(0, Instant::now()))) }
    }

    #[test]
    fn parked_answers_are_bounded_and_only_for_their_page() {
        let mut p = Parked::default();
        let first = p.put(1, stored(1));
        let other = p.put(2, stored(1));
        assert!(p.take(2, first).is_none(), "la de otra pagina no se saca");
        let more: Vec<u64> = (0..PARKED_PER_PAGE).map(|_| p.put(1, stored(1))).collect();
        assert!(p.take(1, first).is_none(), "la mas vieja de la pagina se fue");
        assert!(p.take(1, more[0]).is_some());
        assert!(p.take(1, more[0]).is_none(), "solo una vez");
        let big = p.put(3, stored(PARKED_BYTES));
        assert!(p.take(2, other).is_none() && p.take(1, more[1]).is_none(), "no caben con esta");
        assert_eq!(p.bytes, PARKED_BYTES);
        p.drop_page(3);
        assert!(p.take(3, big).is_none());
        assert_eq!(p.bytes, 0);
    }
}
