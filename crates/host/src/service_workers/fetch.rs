//! El punto por el que pasa lo que piden los documentos y las navegaciones antes de salir a la red:
//! aqui se decide quien responde, la red o el service worker que controla al documento (de momento,
//! solo para sus subrecursos).
//!
//! La respuesta de un service worker llega al renderer como la de la red, por un [`Fetch`]
//! alimentado desde aqui. Del hilo no se fia nada: cada mensaje se juzga contra la peticion del
//! cliente ([`rsm_sw::answer`]), no manda mas cuerpo del credito que se le da
//! ([`rsm_sw::credits`]) y de una respuesta opaca no sale de el ni un byte: se entrega la que
//! descargo la red, que guarda el navegador ([`rsm_parked`]).

use super::*;
use rsm_net::{
    BlockReason, Body, CacheMode as Cache, CredentialsMode, Destination as Dest, Event, Feed, Feeder, Fetch, Headers, Mode, NetError, RedirectMode as Redirect,
    ReferrerPolicy as Referrer, Request, ResponseHead, ResponseType,
};
use rsm_parked::{allowed, done};
use rsm_sw::answer::{self, Answer, Kind, Verdict};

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
        let Some(item) = request_item(&request) else { return net.fetch_for(group, request) };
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
                // La guardada es de la pagina del hilo. Si ya no esta: a la red.
                let back = match token {
                    Some(t) => self.sw.parked.deliver((hidden, thread.doc), t, i.feeder, &request),
                    None => Err(i.feeder),
                };
                if let Err(feeder) = back {
                    Intercept { feeder, ..i }.fall_back(request);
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
}

/// Un service worker puede responderla: HTTP(S) de un origen seguro y lo que cabe en un mensaje.
fn interceptable(r: &Request) -> bool {
    matches!(r.url.scheme(), "http" | "https")
        && r.url.origin().is_potentially_trustworthy()
        && !r.url.has_credentials()
        && r.url.as_str().len() <= op::MAX_URL
        // Los medios piden rangos: de momento van directos.
        && !matches!(r.destination, Dest::Media | Dest::Worker | Dest::SharedWorker)
        && r.body.len() <= op::MAX_MESSAGE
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

/// La peticion como la recibe el hilo (ver [`op`]); `None` si no hay memoria para su cuerpo. Las
/// copias que vienen despues (al despachar, codificar y repartir en mensajes) no pueden fallar sin
/// acabar con el proceso: solo se intentan si al pedirlo habia sitio para todas.
fn request_item(r: &Request) -> Option<Item> {
    let headers = r.headers.iter().map(|(n, v)| Item::List(vec![Item::str(n), Item::str(v)])).collect();
    let body = match &r.body {
        Body::Empty => Item::Null,
        b => {
            Vec::<u8>::new().try_reserve_exact(b.len().checked_mul(4)?).ok()?;
            let mut copy = Vec::new();
            copy.try_reserve_exact(b.len()).ok()?;
            copy.extend_from_slice(b.bytes());
            Item::Bytes(copy)
        }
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
    Some(Item::List(vec![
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
    ]))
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
        Kind::Default => ResponseType::Default,
        _ => ResponseType::Basic,
    };
    let own = url.origin().serialize() == origin;
    let from = a.redirected.then(|| request.url.clone());
    let mut head = ResponseHead::supplied(url, from, a.status, a.status_text, headers, kind);
    head.timing.timing_allow_passed = own;
    head
}
