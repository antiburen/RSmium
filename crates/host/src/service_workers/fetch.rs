//! El punto por el que pasa lo que piden los documentos y las navegaciones antes de salir a la red:
//! aqui se decide quien responde, la red o el service worker que controla al documento. Las
//! navegaciones, que aun no tienen documento, van por [`super::navigate`].
//!
//! La respuesta de un service worker llega al renderer como la de la red, por un [`Fetch`]
//! alimentado desde aqui. Del hilo no se fia nada: cada mensaje se juzga contra la peticion del
//! cliente ([`rsm_sw::answer`]), no manda mas cuerpo del credito que se le da
//! ([`rsm_sw::credits`]) y de una respuesta opaca no sale de el ni un byte: se entrega la que
//! descargo la red, que guarda el navegador ([`rsm_parked`]).

use super::*;
use crate::inbox::Inbox;
use rsm_mediahost::mediastream::Source;
use rsm_net::{
    BlockReason, Body, CacheMode as Cache, CredentialsMode, Destination as Dest, Event, Feed, Feeder, Fetch, Headers, Method, Mode, NetError,
    RedirectMode as Redirect, ReferrerPolicy as Referrer, Request, ResponseHead, ResponseType,
};
use rsm_parked::{allowed, done};
use rsm_sw::answer::{self, Answer, Kind, Verdict};

/// Quien pide: de ello depende que service worker puede responder y el cupo de hilos de red.
#[derive(Debug, Clone, Copy)]
pub enum Asker {
    /// Un documento de la pestana `top`, o un worker suyo: un subrecurso. `client`: la pagina y el
    /// worker (0, el documento) que lo piden.
    Subresource { top: PageId, client: (PageId, u32) },
    /// El script principal del worker nuevo `worker` de la pagina `page`.
    WorkerScript { top: PageId, page: PageId, worker: u32 },
    /// El marco `frame` de la pestana `top`, que navega. Las pestanas, con [`Processes::fetch_tab`].
    Frame { top: PageId, frame: FrameId },
}

/// Una peticion en manos de un service worker.
pub(super) struct Intercept {
    version: VerId,
    /// El renderer de quien pidio (0: el navegador): su cupo de cuerpo sin leer.
    reader: u32,
    /// Con lo que pide a la red si al final le toca a ella (`None`: sin cupo de pestana).
    group: Option<u64>,
    net: rsm_net::Client,
    /// La peticion, mientras no se ha contestado.
    request: Option<Box<Request>>,
    feeder: Feeder,
    started: Instant,
    received: u64,
}

impl Intercept {
    /// La respuesta la da la red.
    pub(super) fn fall_back(self, request: Request) {
        let next = match self.group {
            Some(group) => self.net.fetch_for(group, request),
            None => self.net.fetch(request),
        };
        self.feeder.hand_over(next);
    }
}

/// Por donde pide un reproductor del documento `doc` de `page` cuando hay service workers: cada
/// peticion (y cada rango) pasa por el hilo principal, que sabe quien las responde.
pub(crate) fn media_source(inbox: Arc<Inbox<HostMsg>>, (page, doc): (PageId, DocumentId)) -> Source {
    Source::Asked(Box::new(move |request| {
        let (reply, fetch) = std::sync::mpsc::channel();
        inbox.push(HostMsg::SwMedia { page, doc, request: Box::new(request), reply });
        fetch
    }))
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
            Asker::Subresource { top, client: (page, worker) } => {
                let group = u64::from(top);
                let target = if interceptable(&request) { self.sw_fetch_target(page, worker) } else { None };
                match target {
                    Some(target) => self.sw_intercept(target, group, client, request),
                    None => client.fetch_for(group, request),
                }
            }
            Asker::WorkerScript { top, page, worker } => self.sw_fetch_worker(u64::from(top), (page, worker), client, request),
            Asker::Frame { top, frame } => self.sw_fetch_frame(top, frame, client, request),
        }
    }

    /// La version que responde por quien pide, con su perfil y el cliente.
    fn sw_fetch_target(&mut self, page: PageId, worker: u32) -> Option<(bool, VerId, Client)> {
        let p = self.pages.get(&page)?;
        let (mut who, incognito) = (Client { host: p.host, page, doc: p.doc, ctx: worker }, p.net.incognito);
        let reg = self.sw.registry(incognito)?;
        // Un worker que no es cliente (`blob:`, `data:`) hereda el controlador de su documento.
        if !reg.has_client(&who) {
            who.ctx = 0;
        }
        let version = reg.fetch_version(&who)?;
        Some((incognito, version, who))
    }

    /// El script de un worker nuevo lo responde el service worker de su URL, controle o no a
    /// quien lo crea; el worker es cliente desde ahora.
    fn sw_fetch_worker(&mut self, group: u64, (page, worker): (PageId, u32), net: &rsm_net::Client, request: Request) -> Fetch {
        let target = self.sw_add_worker(page, worker, &request.url).and_then(|who| {
            let incognito = self.pages.get(&page)?.net.incognito;
            // A un `SharedWorker` lo pidio el primer documento que conecto.
            let creator = match self.shared.creator(page) {
                Some((host, page, doc)) => Client { host, page, doc, ctx: 0 },
                None => Client { ctx: 0, ..who },
            };
            let p = self.pages.get(&page)?;
            let key = (storage_partition(p.ctx.as_ref()?, &p.net), request.url.origin().serialize());
            let version = self.sw.registry(incognito)?.navigation_version(&key, &request.url).filter(|_| interceptable(&request))?;
            Some((incognito, version, creator, who))
        });
        let Some((incognito, version, creator, who)) = target else { return net.fetch_for(group, request) };
        let (Some(item), Some(reg)) = (request_item(&request, net), self.sw.registry(incognito)) else { return net.fetch_for(group, request) };
        let event = reg.dispatch_worker(version, &creator, &who, item);
        self.sw_await((incognito, event, version), (who.host, Some(group), net.clone()), request)
    }

    fn sw_intercept(&mut self, (incognito, version, who): (bool, VerId, Client), group: u64, net: &rsm_net::Client, request: Request) -> Fetch {
        let Some(item) = request_item(&request, net) else { return net.fetch_for(group, request) };
        let Some(reg) = self.sw.registry(incognito) else { return net.fetch_for(group, request) };
        let event = reg.dispatch_fetch(version, &who, item);
        self.sw_await((incognito, event, version), (who.host, Some(group), net.clone()), request)
    }

    /// La peticion de un reproductor: la responde el service worker que controla a su documento, o
    /// la red. `None`: el documento ya no esta.
    pub(crate) fn sw_fetch_media(&mut self, (page, doc): (PageId, DocumentId), request: Request) -> Option<Fetch> {
        let client = self.pages.get(&page).filter(|p| p.doc == doc)?.net.client.clone();
        let target = if interceptable(&request) { self.sw_fetch_target(page, 0) } else { None };
        let Some(((incognito, version, who), item)) = target.zip(request_item(&request, &client)) else { return Some(client.fetch(request)) };
        let Some(reg) = self.sw.registry(incognito) else { return Some(client.fetch(request)) };
        let event = reg.dispatch_fetch(version, &who, item);
        // El hilo no puede pedirla igual por su cuenta: el `Range` se le quitaria.
        self.sw.saved.insert((incognito, event), (version, request.clone()));
        Some(self.sw_await((incognito, event, version), (who.host, None, client), request))
    }

    /// Lo que un documento ya retirado pide con `keepalive`: pasa por el service worker que lo
    /// controlaba (`target`), si aun responde. Devuelve tambien si paso por el.
    pub(crate) fn sw_fetch_departed(&mut self, target: Option<(VerId, String)>, incognito: bool, net: &rsm_net::Client, request: Request) -> (Fetch, bool) {
        let target = target.filter(|_| interceptable(&request)).zip(request_item(&request, net));
        let reg = target.as_ref().and_then(|((v, _), _)| self.sw.registry(incognito).filter(|r| r.answers_fetch(*v)));
        let (Some(((version, client), item)), Some(reg)) = (target, reg) else { return (net.fetch(request), false) };
        let event = reg.dispatch_departed(version, &client, item);
        (self.sw_await((incognito, event, version), (0, None, net.clone()), request), true)
    }

    /// La respuesta del evento `event`, que ya espera en `version`.
    pub(super) fn sw_await(
        &mut self,
        (incognito, event, version): (bool, u64, VerId),
        (reader, group, net): (u32, Option<u64>, rsm_net::Client),
        request: Request,
    ) -> Fetch {
        let key = key_of(incognito, event);
        let inbox = self.inbox.clone();
        let (feeder, fetch) = Fetch::fed(move |feed| inbox.push(HostMsg::SwFeed { key, feed }));
        let (request, started) = (Some(Box::new(request)), Instant::now());
        self.sw.intercepts.insert(key, Intercept { version, reader, group, net, request, feeder, started, received: 0 });
        self.sw_run(incognito);
        fetch
    }

    /// El registro dio por acabado el evento `event`. Sin respuesta, va a la red lo que
    /// [`resendable`] deja; lo demas es un error de red.
    pub(super) fn sw_unanswered(&mut self, incognito: bool, event: u64, sent: bool) {
        let key = key_of(incognito, event);
        self.sw.forget_event(incognito, event);
        let Some(mut i) = self.sw.intercepts.remove(&key) else { return };
        let reader = i.reader;
        if let Some(r) = i.request.take().filter(|r| resendable(r, sent)) {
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
        let navigation = request.mode == Mode::Navigate;
        // Una navegacion no tiene documento que pida: su origen es el de su URL.
        let origin = match navigation {
            true => request.url.origin().serialize(),
            false => request.initiator.as_ref().map(Origin::serialize).unwrap_or_default(),
        };
        let answer = answer::parse(l);
        let verdict = answer.as_ref().map_or(Verdict::Refuse, |a| answer::judge(a, &request.url, &origin, mode(request.mode), redirect_of(&request)));
        let mut wanted = false;
        // La peticion queda atendida (no rechazada).
        let mut taken = true;
        match (verdict, answer) {
            // Redireccion que construyo el script: se sigue como las de la red.
            (Verdict::Supplied { .. }, Some(a)) if navigation && redirects(&a) => {
                let headers = a.headers.iter().map(|(n, v)| (n.as_str(), v.as_str()));
                super::navigate::redirect(i, request, a.status, headers);
            }
            (Verdict::Supplied { url }, Some(a)) => {
                // El documento tiene la URL pedida, diga lo que diga el hilo.
                let url = if navigation { request.url.clone() } else { url };
                if !allowed(&request, &url) {
                    taken = false;
                    i.feeder.send(Event::Error(NetError::Blocked(BlockReason::Csp)));
                } else {
                    let mut head = head_of(a, url, &request, &origin);
                    if navigation {
                        self.sw_document_head(&mut head, key & 1 == 1, i.version, &request);
                    }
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
            // La redireccion que la red dio al hilo: se sigue la `Location` que vio el navegador.
            (Verdict::Parked(token), _) if navigation => match token.and_then(|t| self.sw.parked.redirect((hidden, thread.doc), t, &request.url)) {
                Some((status, headers)) => super::navigate::redirect(i, request, status, headers.iter()),
                // Sin la suya, se vuelve a pedir lo que se puede; si no, al soltarla, error de red.
                None if resendable(&request, true) => i.fall_back(request),
                None => {}
            },
            (Verdict::Parked(token), _) => {
                // La guardada es de la pagina del hilo. Si ya no esta: a la red.
                let back = match token {
                    Some(t) => self.sw.parked.deliver((hidden, thread.doc), t, i.feeder, &request),
                    None => Err(i.feeder),
                };
                // Como arriba. Fuera de una navegacion solo se repite un `GET` o un `HEAD`.
                if let Err(feeder) = back
                    && safe(&request)
                {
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
                // Nadie la espera: tampoco se guarda para el hilo.
                self.sw.forget_event(incognito, event);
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

/// Pedirlo dos veces no cambia nada.
fn safe(r: &Request) -> bool {
    matches!(r.method, Method::Get | Method::Head)
}

/// Si una peticion sin respuesta puede ir a la red. Lo entregado al hilo (`sent`) pudo salir ya con
/// su `fetch(event.request)`: solo se repite una navegacion, y si no cambia nada (un formulario
/// enviado dos veces es una compra repetida).
fn resendable(r: &Request, sent: bool) -> bool {
    !sent || (r.mode == Mode::Navigate && safe(r))
}

/// Un service worker puede responderla: HTTP(S) de un origen seguro y lo que cabe en un mensaje.
pub(super) fn interceptable(r: &Request) -> bool {
    matches!(r.url.scheme(), "http" | "https")
        && r.url.origin().is_potentially_trustworthy()
        && !r.url.has_credentials()
        && r.url.as_str().len() <= op::MAX_URL
        // Con lo demas de la peticion, que quepa en un mensaje.
        && r.body.len() <= op::MAX_MESSAGE - (1 << 20)
}

fn mode(m: Mode) -> &'static str {
    match m {
        Mode::Navigate => "navigate",
        Mode::SameOrigin => "same-origin",
        Mode::NoCors => "no-cors",
        Mode::Cors => "cors",
    }
}

/// Una respuesta que manda la navegacion a otra parte.
fn redirects(a: &Answer) -> bool {
    matches!(a.status, 301 | 302 | 303 | 307 | 308) && a.headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("location"))
}

/// El `redirect` que ve el hilo: el de una navegacion es `manual`, cada salto vuelve a buscar quien
/// responde.
fn redirect_of(r: &Request) -> &'static str {
    match r.mode {
        Mode::Navigate => "manual",
        _ => redirect(r.redirect),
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
pub(super) fn request_item(r: &Request, net: &rsm_net::Client) -> Option<Item> {
    // Las suyas y las que el navegador le pondra al salir, que el script tambien ve.
    let shown = net.visible_headers(r);
    let all = r.headers.iter().chain(shown.iter().map(|(n, v)| (n.as_str(), v.as_str())));
    let headers = all.map(|(n, v)| Item::List(vec![Item::str(n), Item::str(v)])).collect();
    let body = match &r.body {
        Body::Empty => Item::Null,
        // Lo que no esta en memoria no cabe en un mensaje: el hilo no la ve.
        b => {
            let bytes = b.in_memory()?;
            Vec::<u8>::new().try_reserve_exact(b.len().checked_mul(4)?).ok()?;
            let mut copy = Vec::new();
            copy.try_reserve_exact(b.len()).ok()?;
            copy.extend_from_slice(bytes);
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
        Item::str(redirect_of(r)),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_thread_may_have_sent_is_not_sent_again() {
        let url = rsm_url::Url::parse("https://a.example/comprar").unwrap();
        let request = |method: Method, mode| {
            let mut r = Request::navigate(url.clone());
            (r.method, r.mode) = (method, mode);
            r
        };
        for (method, mode, delivered) in [
            (Method::Get, Mode::Navigate, true),
            (Method::Head, Mode::Navigate, true),
            (Method::Post, Mode::Navigate, false),
            (Method::Get, Mode::Cors, false),
            (Method::Post, Mode::NoCors, false),
        ] {
            let r = request(method, mode);
            assert!(resendable(&r, false), "sin entregar, a la red");
            assert_eq!(resendable(&r, true), delivered, "{:?} {:?}", r.method, r.mode);
        }
    }
}
