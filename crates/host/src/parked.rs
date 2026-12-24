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

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Instant;

use rsm_cache::{Bodies, Held, Opaque, PADDING_RANGE};
use rsm_idb::{Client, OriginKey};
use rsm_net::isolation::Coep;
use rsm_net::{BlockReason, BodyTiming, Canceller, Event, Feed, Feeder, Fetch, Headers, NetError, RedirectMode, Request, ResponseHead, ResponseType};
use rsm_protocol::{DocumentId, PageId};
use rsm_sys::crypto::keys::{aes_gcm_decrypt, aes_gcm_encrypt, hmac};
use rsm_sys::scratch::{Scratch, sweep};
use rsm_url::Url;

/// Guardadas de un mismo documento.
const PER_DOCUMENT: usize = 256;
/// Bytes de cuerpo de una como mucho: de una mayor, lo que queda se deja en su conexion y ya solo
/// se puede dar de respuesta, una vez.
pub(crate) const MAX_BODY: usize = rsm_cache::MAX_OPAQUE;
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
/// Bytes que un lector tiene sin consumir antes de dejar de mandarle mas.
const WINDOW: usize = 256 << 10;
/// Trozo mayor de los que se guardan (y de cada envio).
const PIECE: usize = 64 << 10;

/// El documento que pidio una guardada.
pub(crate) type Owner = (PageId, DocumentId);

/// La particion de almacenamiento de quien la pidio.
#[derive(Clone)]
pub(crate) struct Place {
    pub(crate) incognito: bool,
    pub(crate) key: OriginKey,
}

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

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn random_key() -> Option<[u8; 32]> {
    let mut key = [0u8; 32];
    rsm_sys::crypto::random_bytes(&mut key).ok().map(|()| key)
}

/// Donde van los cuerpos.
struct Room {
    ram: AtomicUsize,
    ram_cap: usize,
    dir: PathBuf,
    /// Con la que se cifra lo que va a disco.
    seal: Option<[u8; 32]>,
    nonce: AtomicU64,
}

/// Un trozo de un cuerpo.
enum Piece {
    Ram(Vec<u8>),
    /// Cifrado en el temporal, con su marca detras.
    Disk {
        at: u64,
        len: usize,
        nonce: u64,
    },
}

fn iv(nonce: u64) -> [u8; 12] {
    let mut iv = [0u8; 12];
    iv[..8].copy_from_slice(&nonce.to_le_bytes());
    iv
}

enum State {
    /// Llega.
    Filling,
    Whole,
    Failed(NetError),
    /// No cabe: lo que queda de la descarga, para quien la de de respuesta (uno solo).
    Over {
        rest: Option<Box<Fetch>>,
        taken: bool,
    },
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

fn run(later: impl IntoIterator<Item = Later>) {
    for l in later {
        match l {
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
    room: Arc<Room>,
    /// De incognito: nada a disco.
    private: bool,
    pieces: Vec<Piece>,
    /// Lo que de `pieces` esta en memoria.
    in_ram: usize,
    /// El temporal y lo escrito en el.
    file: Option<(Scratch, u64)>,
    bytes: usize,
    started: Instant,
    state: State,
    readers: Vec<Reader>,
    last_reader: u64,
    /// La descarga que la llena, para cortarla si se suelta.
    download: Option<Canceller>,
}

impl Drop for Body {
    fn drop(&mut self) {
        self.drop_pieces();
    }
}

impl Body {
    fn new(head: Box<ResponseHead>, room: Arc<Room>, private: bool) -> Body {
        let (pieces, readers) = (Vec::new(), Vec::new());
        let started = Instant::now();
        let state = State::Filling;
        Body { head, room, private, pieces, in_ram: 0, file: None, bytes: 0, started, state, readers, last_reader: 0, download: None }
    }

    fn drop_pieces(&mut self) {
        self.pieces = Vec::new();
        self.file = None;
        self.room.ram.fetch_sub(std::mem::take(&mut self.in_ram), Ordering::Relaxed);
    }

    /// Guarda un trozo: en memoria mientras quepa, y si no en el temporal. `false`: no se pudo.
    fn keep(&mut self, data: &[u8]) -> bool {
        let n = data.len();
        if !self.private && self.room.ram.load(Ordering::Relaxed) + n > self.room.ram_cap {
            let Some(piece) = self.write(data) else { return false };
            self.pieces.push(piece);
        } else {
            self.room.ram.fetch_add(n, Ordering::Relaxed);
            self.in_ram += n;
            self.pieces.push(Piece::Ram(data.to_vec()));
        }
        true
    }

    fn write(&mut self, data: &[u8]) -> Option<Piece> {
        let nonce = self.room.nonce.fetch_add(1, Ordering::Relaxed);
        let (mut sealed, tag) = aes_gcm_encrypt(self.room.seal.as_ref()?, &iv(nonce), &[], data).ok()?;
        sealed.extend_from_slice(&tag);
        if self.file.is_none() {
            self.file = Some((Scratch::create(&self.room.dir).ok()?, 0));
        }
        let (file, end) = self.file.as_mut()?;
        file.write_at(&sealed, *end).ok()?;
        let at = *end;
        *end += sealed.len() as u64;
        Some(Piece::Disk { at, len: data.len(), nonce })
    }

    fn read(&self, i: usize) -> Option<Vec<u8>> {
        match self.pieces.get(i)? {
            Piece::Ram(d) => Some(d.clone()),
            Piece::Disk { at, len, nonce } => {
                let mut sealed = vec![0; len + 16];
                self.file.as_ref()?.0.read_at(&mut sealed, *at).ok()?;
                let tag: [u8; 16] = sealed.split_off(*len).try_into().ok()?;
                aes_gcm_decrypt(self.room.seal.as_ref()?, &iv(*nonce), &[], &sealed, &tag).ok()
            }
        }
    }

    /// Todo el cuerpo.
    fn whole(&self) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(self.bytes);
        for i in 0..self.pieces.len() {
            out.extend(self.read(i)?);
        }
        Some(out)
    }

    /// Manda al lector `at` lo que quepa en su ventana; si ya lo tiene todo, el fin (o el resto
    /// de la red), y se va.
    fn pump(&mut self, at: usize) -> Later {
        while self.readers[at].unread < WINDOW && self.readers[at].next < self.pieces.len() {
            let Some(data) = self.read(self.readers[at].next) else {
                // Al soltarlo, error de red.
                self.readers.swap_remove(at);
                return Later::Nothing;
            };
            let r = &mut self.readers[at];
            r.unread += data.len();
            r.next += 1;
            r.feeder.send(Event::Data(data));
        }
        if self.readers[at].next < self.pieces.len() {
            return Later::Nothing;
        }
        match &mut self.state {
            State::Whole => {
                let end = done(self.bytes as u64, self.started);
                self.readers.swap_remove(at).feeder.send(end);
            }
            State::Failed(e) => {
                let end = Event::Error(e.clone());
                self.readers.swap_remove(at).feeder.send(end);
            }
            State::Over { rest, .. } => {
                if let Some(rest) = rest.take() {
                    let r = self.readers.swap_remove(at);
                    self.drop_pieces();
                    return Later::HandOver(r.feeder, rest);
                }
            }
            State::Filling | State::Released => {}
        }
        Later::Nothing
    }

    fn pump_all(&mut self) -> Vec<Later> {
        (0..self.readers.len()).rev().map(|at| self.pump(at)).collect()
    }

    fn told(&mut self, id: u64, feed: Feed) -> Later {
        let Some(at) = self.readers.iter().position(|r| r.id == id) else { return Later::Nothing };
        match feed {
            Feed::Read(n) => {
                self.readers[at].unread = self.readers[at].unread.saturating_sub(n);
                self.pump(at)
            }
            Feed::Closed => {
                self.readers.swap_remove(at);
                // Quien iba a seguir de la red ya no la quiere: nadie mas la recibira.
                if self.readers.is_empty()
                    && let State::Over { rest, taken: true } = &mut self.state
                    && let Some(rest) = rest.take()
                {
                    self.drop_pieces();
                    return Later::Release(rest);
                }
                Later::Nothing
            }
        }
    }

    fn feed(&mut self, data: Vec<u8>) -> Vec<Later> {
        self.bytes += data.len();
        if !data.chunks(PIECE).all(|c| self.keep(c)) {
            return vec![self.release()];
        }
        self.pump_all()
    }

    fn finish(&mut self, state: State) -> Vec<Later> {
        if !matches!(self.state, State::Filling) {
            return Vec::new();
        }
        self.state = state;
        self.pump_all()
    }

    /// Ya no cabe: de quienes la leen, el mas adelantado sigue de la red (los demas, error), y sin
    /// lector la red espera al que venga.
    fn overflow(&mut self, rest: Fetch) -> Vec<Later> {
        let first = (0..self.readers.len()).max_by_key(|at| self.readers[*at].next).map(|at| self.readers.swap_remove(at));
        self.readers.clear();
        self.state = State::Over { rest: Some(Box::new(rest)), taken: first.is_some() };
        self.readers.extend(first);
        self.pump_all()
    }

    /// Se deja de guardar: quien la estuviera leyendo recibe un error.
    fn release(&mut self) -> Later {
        self.readers.clear();
        self.drop_pieces();
        match std::mem::replace(&mut self.state, State::Released) {
            State::Filling => self.download.take().map_or(Later::Nothing, Later::Cancel),
            State::Over { rest: Some(rest), .. } => Later::Release(rest),
            _ => Later::Nothing,
        }
    }
}

type Slot = Arc<Mutex<Body>>;

/// Lo que se le dice a la guardada de un lector suyo.
fn listener(body: Weak<Mutex<Body>>, id: u64) -> impl Fn(Feed) + Send + Sync + 'static {
    move |feed| {
        if let Some(body) = body.upgrade() {
            let later = lock(&body).told(id, feed);
            run([later]);
        }
    }
}

/// La da a quien lee `request`, con sus propias reglas. `Err`: ya no queda entera.
fn deliver(slot: &Slot, feeder: Feeder, request: &Request) -> Result<(), Feeder> {
    let mut body = lock(slot);
    if matches!(body.state, State::Over { taken: true, .. } | State::Released) {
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
    if let State::Over { taken, .. } = &mut body.state {
        *taken = true;
    }
    body.last_reader += 1;
    let id = body.last_reader;
    let (next, tail) = Fetch::fed(listener(Arc::downgrade(slot), id));
    body.readers.push(Reader { id, feeder: next, next: 0, unread: 0 });
    drop(body);
    // Fuera del cerrojo: si ya nadie lee, avisa enseguida.
    feeder.hand_over(tail);
    let mut body = lock(slot);
    let later = body.readers.iter().position(|r| r.id == id).map(|at| body.pump(at));
    drop(body);
    run(later);
    Ok(())
}

struct Item {
    /// `None`: su documento se fue y solo queda para quienes ya la estan leyendo.
    owner: Option<Owner>,
    token: u64,
    incognito: bool,
    site: String,
    padding: u64,
    bytes: usize,
    body: Slot,
}

impl Item {
    /// Lo que cuenta: como en la cuota.
    fn counted(&self) -> u64 {
        self.padding + self.bytes.min(MAX_BODY) as u64
    }

    fn pinned(&self) -> bool {
        !lock(&self.body).readers.is_empty()
    }
}

/// Las guardadas, de la mas vieja a la mas nueva.
struct Items {
    next: u64,
    items: VecDeque<Item>,
    limits: [Limits; 2],
}

impl Items {
    fn remove(&mut self, at: usize) -> Later {
        self.items.remove(at).map_or(Later::Nothing, |i| lock(&i.body).release())
    }

    /// Se van las de documentos que ya no estan y que nadie lee.
    fn sweep(&mut self) -> Vec<Later> {
        let mut later = Vec::new();
        while let Some(at) = self.items.iter().position(|x| x.owner.is_none() && !x.pinned()) {
            later.push(self.remove(at));
        }
        later
    }

    fn add(&mut self, item: Item) -> Vec<Later> {
        let mut later = self.sweep();
        let (owner, token) = (item.owner, item.token);
        if self.items.iter().filter(|x| x.owner == owner).count() >= PER_DOCUMENT {
            let Some(at) = self.items.iter().position(|x| x.owner == owner && !x.pinned()) else {
                // Todas las suyas se estan leyendo: la nueva no se guarda.
                later.push(lock(&item.body).release());
                return later;
            };
            later.push(self.remove(at));
        }
        self.items.push_back(item);
        later.extend(self.fit(token));
        later
    }

    /// Hace sitio para la `token`: se van las mas viejas que nadie lee, antes las de su sitio, y
    /// las de otros solo si de su sitio no queda ninguna. Si ni asi, se va ella.
    fn fit(&mut self, token: u64) -> Vec<Later> {
        let mut later = Vec::new();
        let Some(x) = self.items.iter().find(|x| x.token == token) else { return later };
        let (incognito, site) = (x.incognito, x.site.clone());
        let limits = self.limits[usize::from(incognito)];
        loop {
            let profile = || self.items.iter().filter(|x| x.incognito == incognito);
            let total: u64 = profile().map(Item::counted).sum();
            let mine: u64 = profile().filter(|x| x.site == site).map(Item::counted).sum();
            if total <= limits.total && mine <= limits.site {
                return later;
            }
            let victim = |any: bool| self.items.iter().position(|x| x.token != token && x.incognito == incognito && (any || x.site == site) && !x.pinned());
            if let Some(at) = victim(false).or_else(|| (mine <= limits.site).then(|| victim(true)).flatten()) {
                later.push(self.remove(at));
                continue;
            }
            if let Some(at) = self.items.iter().position(|x| x.token == token) {
                later.push(self.remove(at));
            }
            return later;
        }
    }

    /// La guardada `token` tiene ya `bytes`.
    fn grow(&mut self, token: u64, bytes: usize) -> Vec<Later> {
        let mut later = self.sweep();
        if let Some(i) = self.items.iter_mut().find(|x| x.token == token) {
            i.bytes = bytes;
            later.extend(self.fit(token));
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

struct Shared {
    items: Mutex<Items>,
    room: Arc<Room>,
    /// La de los rellenos; vale para esta vez que corre el navegador.
    pad: Option<[u8; 32]>,
}

#[derive(Clone)]
pub(crate) struct Parked(Arc<Shared>);

impl Default for Parked {
    fn default() -> Parked {
        Parked::new(std::env::temp_dir().join("rsm-aparcadas"), LIMITS, RAM_BYTES)
    }
}

/// Una que empieza a llegar.
pub(crate) struct Filling {
    store: Parked,
    token: u64,
    body: Slot,
}

/// Las de un perfil, para su Cache Storage.
struct Profile(Parked, bool);

impl Parked {
    fn new(dir: PathBuf, limits: [Limits; 2], ram_cap: usize) -> Parked {
        // Lo que dejara una vez anterior que acabo mal.
        sweep(&dir);
        let room = Arc::new(Room { ram: AtomicUsize::new(0), ram_cap, dir, seal: random_key(), nonce: AtomicU64::new(0) });
        let items = Mutex::new(Items { next: 0, items: VecDeque::new(), limits });
        Parked(Arc::new(Shared { items, room, pad: random_key() }))
    }

    /// Donde Cache Storage del perfil saca el contenido de las opacas.
    pub(crate) fn profile(&self, incognito: bool) -> Arc<dyn Bodies> {
        Arc::new(Profile(self.clone(), incognito))
    }

    /// El relleno de una respuesta de red en una particion.
    fn padding(&self, key: &OriginKey, head: &ResponseHead) -> u64 {
        let data = [key.0.as_bytes(), &[0], key.1.as_bytes(), &[0], head.url.as_str().as_bytes(), &[0], &head.identity.to_le_bytes()].concat();
        let digest = self.0.pad.and_then(|k| hmac(rsm_sys::crypto::HashAlg::Sha256, &k, &data).ok());
        let first = digest.and_then(|d| d.get(..8)?.try_into().ok()).map(u64::from_le_bytes);
        first.map_or(PADDING_RANGE - 1, |v| v % PADDING_RANGE)
    }

    fn insert(&self, owner: Owner, place: &Place, head: Box<ResponseHead>, padding: u64) -> (u64, Slot) {
        let body = Arc::new(Mutex::new(Body::new(head, self.0.room.clone(), place.incognito)));
        let site = rsm_cache::site_of(&place.key.1);
        let (token, later) = {
            let mut items = lock(&self.0.items);
            items.next += 1;
            let token = items.next;
            let item = Item { owner: Some(owner), token, incognito: place.incognito, site, padding, bytes: 0, body: body.clone() };
            (token, items.add(item))
        };
        run(later);
        (token, body)
    }

    /// Guarda la de cabecera `head`, que aun no ha llegado; su numero y donde meterla.
    pub(crate) fn open(&self, owner: Owner, place: &Place, head: Box<ResponseHead>) -> (u64, Filling) {
        let padding = self.padding(&place.key, &head);
        let (token, body) = self.insert(owner, place, head, padding);
        (token, Filling { store: self.clone(), token, body })
    }

    fn grow(&self, token: u64, bytes: usize) {
        let later = lock(&self.0.items).grow(token, bytes);
        run(later);
    }

    /// El cuerpo y el relleno de la `token` de `owner`.
    fn find(&self, owner: Owner, token: u64) -> Option<(Slot, u64)> {
        let items = lock(&self.0.items);
        items.items.iter().find(|x| x.owner == Some(owner) && x.token == token).map(|x| (x.body.clone(), x.padding))
    }

    /// Da la `token` de `owner` a quien lee `request`. `Err`: no la tiene (entera).
    pub(crate) fn deliver(&self, owner: Owner, token: u64, feeder: Feeder, request: &Request) -> Result<(), Feeder> {
        match self.find(owner, token) {
            Some((b, _)) => deliver(&b, feeder, request),
            None => Err(feeder),
        }
    }

    /// Se van las de una pagina (cambia de documento o se cierra). Lo que ya se esta leyendo sigue
    /// (contado) hasta que acabe.
    pub(crate) fn drop_page(&self, page: PageId) {
        let later = {
            let mut items = lock(&self.0.items);
            items.items.iter_mut().filter(|x| x.owner.is_some_and(|o| o.0 == page)).for_each(|x| x.owner = None);
            items.sweep()
        };
        run(later);
    }
}

impl Filling {
    /// Lee la descarga (en su hilo) hasta que acaba o deja de guardarse. `None` si `stopped`: ya
    /// no la quiere quien la pidio.
    pub(crate) fn fill(self, mut fetch: Fetch, stopped: impl Fn() -> bool) -> Option<Filled> {
        let released = |b: &Body| matches!(b.state, State::Released);
        {
            // `stopped` toma cerrojos de quien pide: se pregunta sin el de la guardada.
            let stop = stopped();
            let mut body = lock(&self.body);
            if released(&body) {
                return (!stop).then_some(Filled::Over);
            }
            body.download = Some(fetch.canceller());
        }
        loop {
            let ev = fetch.recv();
            let stop = stopped();
            let mut body = lock(&self.body);
            if released(&body) {
                return (!stop).then_some(Filled::Over);
            }
            if stop {
                let later = body.finish(State::Failed(NetError::ConnectionClosed));
                drop(body);
                run(later);
                return None;
            }
            let (filled, later) = match ev {
                Some(Event::Data(d)) => {
                    let mut later = body.feed(d);
                    let total = body.bytes;
                    if total > MAX_BODY && !released(&body) {
                        later.extend(body.overflow(fetch));
                        drop(body);
                        run(later);
                        self.store.grow(self.token, total);
                        return Some(Filled::Over);
                    }
                    drop(body);
                    run(later);
                    self.store.grow(self.token, total);
                    continue;
                }
                Some(Event::Progress { .. } | Event::Head(_)) => continue,
                Some(Event::Done { timing, .. }) => (Filled::Whole(timing), body.finish(State::Whole)),
                Some(Event::Error(e)) => (Filled::Failed(e.clone()), body.finish(State::Failed(e))),
                None => {
                    let e = NetError::ConnectionClosed;
                    (Filled::Failed(e.clone()), body.finish(State::Failed(e)))
                }
            };
            drop(body);
            run(later);
            return Some(filled);
        }
    }
}

impl Bodies for Profile {
    fn held(&self, client: Client, token: u64) -> Held {
        let Some((body, padding)) = self.0.find((client.page, client.doc), token) else { return Held::Gone };
        let body = lock(&body);
        let h = &body.head;
        match body.state {
            State::Filling | State::Released => Held::Gone,
            State::Failed(_) => Held::Broken,
            State::Over { .. } => Held::TooLarge { padding, embeddable: h.embeddable, credentials: h.credentials },
            State::Whole => match body.whole() {
                Some(bytes) => Held::Yes(Box::new(Opaque {
                    status: h.status,
                    status_text: h.status_text.clone(),
                    headers: h.headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(),
                    url_list: h.url_list.iter().map(|u| u.as_str().to_string()).collect(),
                    embeddable: h.embeddable,
                    credentials: h.credentials,
                    identity: h.identity,
                    padding,
                    body: bytes,
                })),
                None => Held::Gone,
            },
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
        let (token, body) = self.0.insert((client.page, client.doc), &place, Box::new(head), o.padding);
        let mut b = lock(&body);
        let mut later = Vec::new();
        if matches!(b.state, State::Filling) {
            later = b.feed(o.body);
            later.extend(b.finish(State::Whole));
        }
        let n = b.bytes;
        drop(b);
        run(later);
        self.0.grow(token, n);
        Some(token)
    }
}

#[cfg(test)]
mod tests;
