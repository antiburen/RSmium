//! Respuestas opacas que guarda el navegador. El renderer no lee una opaca: de la que pide con
//! `fetch()` solo recibe la cabecera (sin nada de ella) y un numero; el cuerpo se queda aqui. Con
//! el numero puede darla de respuesta desde un service worker o guardarla en la Cache API
//! ([`rsm_cache::Bodies`]), y ni una cosa ni la otra le dejan ver lo que tiene. Un numero solo
//! vale para el documento que lo recibio.
//!
//! Lo que ocupan se cuenta como en la cuota, bytes mas su relleno, y por esa cuenta se reparten y
//! desalojan: que una se vaya no dice de otra nada que `estimate()` no diga. Primero se van las
//! del mismo sitio, y nunca una que alguien este leyendo. En memoria caben [`RAM_BYTES`]; el resto
//! va a temporales cifrados con una clave que solo esta en memoria (en incognito, nada).
//!
//! La interfaz suelta y entrega guardadas, y no espera al disco: la lista de todas nunca toma el
//! cerrojo de una con el suyo cogido, el de cada una no se tiene mientras se lee o escribe, y
//! mandar y soltar lo hace un hilo del almacen.
#![doc(test(attr(forbid(unsafe_code))))]
#![forbid(unsafe_code)]

mod body;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use body::{Body, Job, Readers, Room, Slot, State};
use rsm_cache::{Bodies, Held, Opaque, PADDING_RANGE};
use rsm_idb::{Client, OriginKey};
use rsm_net::{BodyTiming, Event, Feeder, Fetch, Headers, NetError, Request, ResponseHead, ResponseType};
use rsm_protocol::{DocumentId, PageId};
use rsm_sys::crypto::keys::hmac;
use rsm_url::Url;

/// Guardadas de un mismo documento.
const PER_DOCUMENT: usize = 256;
/// Bytes de cuerpo de una como mucho: de una mayor, lo que queda se deja en su conexion y ya solo
/// se puede dar de respuesta, una vez.
const MAX_BODY: usize = rsm_cache::MAX_OPAQUE;
/// Cuerpos en memoria como mucho.
const RAM_BYTES: usize = 64 << 20;
/// Lo que pueden contar (bytes mas relleno) las de un perfil, y las de un sitio en el.
#[derive(Clone, Copy)]
struct Limits {
    total: u64,
    site: u64,
}
/// Normal (con disco) e incognito (solo memoria).
const LIMITS: [Limits; 2] = [Limits { total: 1 << 30, site: 512 << 20 }, Limits { total: 256 << 20, site: 128 << 20 }];

/// El documento que pidio una guardada.
pub type Owner = (PageId, DocumentId);

/// La particion de almacenamiento de quien la pidio.
#[derive(Clone)]
pub struct Place {
    pub incognito: bool,
    pub key: OriginKey,
}

/// El fin de un cuerpo de `bytes` que se empezo a pedir en `started`.
pub fn done(bytes: u64, started: Instant) -> Event {
    let response_end = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let timing = BodyTiming { response_end, transfer_size: 0, encoded_body_size: bytes, decoded_body_size: bytes };
    Event::Done { trailers: Headers::new(), timing }
}

/// La CSP de quien pide deja recibir la respuesta de `url`.
pub fn allowed(request: &Request, url: &Url) -> bool {
    *url == request.url || request.redirect_check.as_ref().is_none_or(|c| (c.0)(url))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn random_key() -> Option<[u8; 32]> {
    let mut key = [0u8; 32];
    rsm_sys::crypto::random_bytes(&mut key).ok().map(|()| key)
}

struct Item {
    /// `None`: su documento se fue y solo queda para quienes ya la estan leyendo.
    owner: Option<Owner>,
    token: u64,
    incognito: bool,
    site: String,
    padding: u64,
    bytes: usize,
    /// Cuantos la leen: se mira sin el cerrojo de `body`.
    reading: Arc<Readers>,
    body: Slot,
}

impl Item {
    /// Lo que cuenta: como en la cuota.
    fn counted(&self) -> u64 {
        self.padding + self.bytes.min(MAX_BODY) as u64
    }
}

/// Las guardadas, de la mas vieja a la mas nueva. Lo que se quita se suelta despues, sin este
/// cerrojo.
struct Items {
    next: u64,
    items: VecDeque<Item>,
    limits: [Limits; 2],
}

impl Items {
    fn remove(&mut self, at: usize, out: &mut Vec<Slot>) {
        if let Some(i) = self.items.remove(at) {
            i.reading.evict();
            out.push(i.body);
        }
    }

    /// Se van las de documentos que ya no estan y que nadie lee.
    fn sweep(&mut self, out: &mut Vec<Slot>) {
        while let Some(at) = self.items.iter().position(|x| x.owner.is_none() && x.reading.claim()) {
            self.remove(at, out);
        }
    }

    fn add(&mut self, item: Item, out: &mut Vec<Slot>) {
        self.sweep(out);
        let (owner, token) = (item.owner, item.token);
        if self.items.iter().filter(|x| x.owner == owner).count() >= PER_DOCUMENT {
            let Some(at) = self.items.iter().position(|x| x.owner == owner && x.reading.claim()) else {
                // Todas las suyas se estan leyendo: la nueva no se guarda.
                item.reading.evict();
                out.push(item.body);
                return;
            };
            self.remove(at, out);
        }
        self.items.push_back(item);
        self.fit(token, out);
    }

    /// Hace sitio para la `token`: se van las mas viejas que nadie lee, antes las de su sitio, y
    /// las de otros solo si de su sitio no queda ninguna. Si ni asi, se va ella.
    fn fit(&mut self, token: u64, out: &mut Vec<Slot>) {
        let Some(x) = self.items.iter().find(|x| x.token == token) else { return };
        let (incognito, site) = (x.incognito, x.site.clone());
        let limits = self.limits[usize::from(incognito)];
        loop {
            let profile = || self.items.iter().filter(|x| x.incognito == incognito);
            let total: u64 = profile().map(Item::counted).sum();
            let mine: u64 = profile().filter(|x| x.site == site).map(Item::counted).sum();
            if total <= limits.total && mine <= limits.site {
                return;
            }
            // `claim` al final: solo se queda la que se va a quitar.
            let victim =
                |any: bool| self.items.iter().position(|x| x.token != token && x.incognito == incognito && (any || x.site == site) && x.reading.claim());
            if let Some(at) = victim(false).or_else(|| (mine <= limits.site).then(|| victim(true)).flatten()) {
                self.remove(at, out);
                continue;
            }
            if let Some(at) = self.items.iter().position(|x| x.token == token) {
                self.remove(at, out);
            }
            return;
        }
    }

    /// La guardada `token` tiene ya `bytes`.
    fn grow(&mut self, token: u64, bytes: usize, out: &mut Vec<Slot>) {
        self.sweep(out);
        if let Some(i) = self.items.iter_mut().find(|x| x.token == token) {
            i.bytes = bytes;
            self.fit(token, out);
        }
    }
}

/// Como acabo de llegar una que se guarda.
pub enum Filled {
    Whole(BodyTiming),
    /// No se guarda entera.
    Over,
    Failed(NetError),
}

struct Shared {
    items: Mutex<Items>,
    room: Arc<Room>,
    /// La de los rellenos; vale para esta vez que corre el navegador.
    pad: Option<[u8; 32]>,
}

/// El almacen; las copias son el mismo.
#[derive(Clone)]
pub struct Parked(Arc<Shared>);

impl Default for Parked {
    fn default() -> Parked {
        Parked::new(std::env::temp_dir().join("rsm-aparcadas"), LIMITS, RAM_BYTES)
    }
}

/// Una que empieza a llegar.
pub struct Filling {
    store: Parked,
    token: u64,
    body: Slot,
}

/// Las de un perfil, para su Cache Storage.
struct Profile(Parked, bool);

impl Parked {
    fn new(dir: PathBuf, limits: [Limits; 2], ram_cap: usize) -> Parked {
        let room = Room::start(dir, ram_cap, random_key());
        // Lo que dejara una vez anterior que acabo mal.
        room.send(Job::Sweep);
        let items = Mutex::new(Items { next: 0, items: VecDeque::new(), limits });
        Parked(Arc::new(Shared { items, room, pad: random_key() }))
    }

    /// Donde Cache Storage del perfil saca el contenido de las opacas.
    pub fn profile(&self, incognito: bool) -> Arc<dyn Bodies> {
        Arc::new(Profile(self.clone(), incognito))
    }

    /// El relleno de una respuesta de red en una particion.
    fn padding(&self, key: &OriginKey, head: &ResponseHead) -> u64 {
        let data = [key.0.as_bytes(), &[0], key.1.as_bytes(), &[0], head.url.as_str().as_bytes(), &[0], &head.identity.to_le_bytes()].concat();
        let digest = self.0.pad.and_then(|k| hmac(rsm_sys::crypto::HashAlg::Sha256, &k, &data).ok());
        let first = digest.and_then(|d| d.get(..8)?.try_into().ok()).map(u64::from_le_bytes);
        first.map_or(PADDING_RANGE - 1, |v| v % PADDING_RANGE)
    }

    /// Cambia la lista y suelta, ya sin su cerrojo, lo que se quite de ella.
    fn change<T>(&self, f: impl FnOnce(&mut Items, &mut Vec<Slot>) -> T) -> T {
        let mut out = Vec::new();
        let result = f(&mut lock(&self.0.items), &mut out);
        for body in out {
            let trash = lock(&body).release();
            self.0.room.dispose(trash);
        }
        result
    }

    fn insert(&self, owner: Owner, place: &Place, head: Box<ResponseHead>, padding: u64) -> (u64, Slot) {
        let reading = Arc::new(Readers::default());
        let body = Arc::new(Mutex::new(Body::new(head, self.0.room.clone(), place.incognito, reading.clone())));
        let site = rsm_cache::site_of(&place.key.1);
        let token = self.change(|items, out| {
            items.next += 1;
            let token = items.next;
            let (owner, incognito, body) = (Some(owner), place.incognito, body.clone());
            items.add(Item { owner, token, incognito, site, padding, bytes: 0, reading, body }, out);
            token
        });
        (token, body)
    }

    /// Guarda la de cabecera `head`, que aun no ha llegado; su numero y donde meterla.
    pub fn open(&self, owner: Owner, place: &Place, head: Box<ResponseHead>) -> (u64, Filling) {
        // Una redireccion no tiene cuerpo que ocultar.
        let redirect = head.response_type == ResponseType::OpaqueRedirect;
        let padding = if redirect { 0 } else { self.padding(&place.key, &head) };
        let (token, body) = self.insert(owner, place, head, padding);
        (token, Filling { store: self.clone(), token, body })
    }

    fn grow(&self, token: u64, bytes: usize) {
        self.change(|items, out| items.grow(token, bytes, out));
    }

    /// El cuerpo y el relleno de la `token` de `owner`.
    fn find(&self, owner: Owner, token: u64) -> Option<(Slot, u64)> {
        let items = lock(&self.0.items);
        items.items.iter().find(|x| x.owner == Some(owner) && x.token == token).map(|x| (x.body.clone(), x.padding))
    }

    /// Da la `token` de `owner` a quien lee `request`. `Err`: no la tiene (entera).
    pub fn deliver(&self, owner: Owner, token: u64, feeder: Feeder, request: &Request) -> Result<(), Feeder> {
        match self.find(owner, token) {
            Some((b, _)) => body::deliver(&b, feeder, request),
            None => Err(feeder),
        }
    }

    /// La redireccion `token` que la red dio por `url`: su estado y sus cabeceras.
    pub fn redirect(&self, owner: Owner, token: u64, url: &Url) -> Option<(u16, Headers)> {
        let (body, _) = self.find(owner, token)?;
        let b = lock(&body);
        let h = &b.head;
        let same = h.response_type == ResponseType::OpaqueRedirect && h.url.without_fragment() == url.without_fragment();
        same.then(|| (h.status, h.headers.clone()))
    }

    /// Se van las de una pagina (cambia de documento o se cierra). Lo que ya se esta leyendo sigue
    /// (contado) hasta que acabe.
    pub fn drop_page(&self, page: PageId) {
        self.change(|items, out| {
            items.items.iter_mut().filter(|x| x.owner.is_some_and(|o| o.0 == page)).for_each(|x| x.owner = None);
            items.sweep(out);
        });
    }
}

impl Filling {
    /// Lee la descarga (en su hilo) hasta que acaba o deja de guardarse. `None` si `stopped`: ya
    /// no la quiere quien la pidio.
    pub fn fill(self, mut fetch: Fetch, stopped: impl Fn() -> bool) -> Option<Filled> {
        {
            // `stopped` toma cerrojos de quien pide: se pregunta sin el de la guardada.
            let stop = stopped();
            let mut body = lock(&self.body);
            if body.released() {
                return (!stop).then_some(Filled::Over);
            }
            body.download = Some(fetch.canceller());
        }
        loop {
            let ev = fetch.recv();
            let stop = stopped();
            if lock(&self.body).released() {
                return (!stop).then_some(Filled::Over);
            }
            if stop {
                body::finish(&self.body, State::Failed(NetError::ConnectionClosed));
                return None;
            }
            let (filled, state) = match ev {
                Some(Event::Data(d)) => {
                    body::feed(&self.body, &d);
                    let (total, released) = {
                        let body = lock(&self.body);
                        (body.bytes, body.released())
                    };
                    if total > MAX_BODY && !released {
                        body::overflow(&self.body, fetch);
                        self.store.grow(self.token, total);
                        return Some(Filled::Over);
                    }
                    self.store.grow(self.token, total);
                    continue;
                }
                Some(Event::Progress { .. } | Event::Head(_)) => continue,
                Some(Event::Done { timing, .. }) => (Filled::Whole(timing), State::Whole),
                Some(Event::Error(e)) => (Filled::Failed(e.clone()), State::Failed(e)),
                None => (Filled::Failed(NetError::ConnectionClosed), State::Failed(NetError::ConnectionClosed)),
            };
            body::finish(&self.body, state);
            return Some(filled);
        }
    }
}

impl Bodies for Profile {
    fn held(&self, client: Client, token: u64) -> Held {
        let Some((slot, padding)) = self.0.find((client.page, client.doc), token) else { return Held::Gone };
        let mut opaque = {
            let body = lock(&slot);
            let h = &body.head;
            match body.state {
                State::Filling | State::Released => return Held::Gone,
                State::Failed(_) => return Held::Broken,
                State::Over { .. } => return Held::TooLarge { padding, embeddable: h.embeddable, credentials: h.credentials },
                State::Whole => Box::new(Opaque {
                    status: h.status,
                    status_text: h.status_text.clone(),
                    headers: h.headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(),
                    url_list: h.url_list.iter().map(|u| u.as_str().to_string()).collect(),
                    embeddable: h.embeddable,
                    credentials: h.credentials,
                    identity: h.identity,
                    padding,
                    body: Vec::new(),
                }),
            }
        };
        match body::whole(&slot) {
            Some(bytes) => {
                opaque.body = bytes;
                Held::Yes(opaque)
            }
            None => Held::Gone,
        }
    }

    fn hold(&self, client: Client, part: &OriginKey, o: Opaque) -> Option<u64> {
        let url_list: Vec<Url> = o.url_list.iter().map(|u| Url::parse(u)).collect::<Result<_, _>>().ok()?;
        let mut headers = Headers::new();
        for (n, v) in &o.headers {
            headers.append(n, v);
        }
        let url = url_list.last()?.clone();
        let mut head = ResponseHead::supplied(url, None, o.status, o.status_text, headers, ResponseType::Opaque);
        (head.url_list, head.embeddable, head.credentials, head.identity) = (url_list, o.embeddable, o.credentials, o.identity);
        let place = Place { incognito: self.1, key: part.clone() };
        let (token, slot) = self.0.insert((client.page, client.doc), &place, Box::new(head), o.padding);
        body::feed(&slot, &o.body);
        body::finish(&slot, State::Whole);
        let bytes = lock(&slot).bytes;
        self.0.grow(token, bytes);
        Some(token)
    }
}

#[cfg(test)]
mod tests;
