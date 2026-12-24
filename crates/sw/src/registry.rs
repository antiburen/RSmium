//! Registros de service workers de un perfil: el mapa de registros por (particion, origen) y
//! ambito, las colas de trabajos (registrar, actualizar, quitar), la instalacion y la activacion
//! con sus eventos, y la vida de cada version (arranque, eventos pendientes, plazos y parada).
//!
//! No hace E/S: recibe los mensajes de los clientes ([`Registry::handle`]), lo que el navegador
//! descargo ([`Registry::fetched`]) y lo que paso con los hilos y los clientes
//! ([`Registry::attached`], [`Registry::client_added`], [`Registry::client_gone`],
//! [`Registry::tick`]), y deja en [`Registry::take_actions`] lo que el navegador tiene que hacer:
//! enviar, descargar, arrancar, parar o expulsar de la cache de atras/adelante.
//!
//! Sigue los algoritmos del estandar (Service Workers, "Register", "Update", "Install", "Try
//! Activate", "Activate", "Unregister" y "Clear Registration"). Una version en espera se activa
//! cuando la activa no tiene eventos pendientes y ningun cliente la usa (o pidio `skipWaiting`).
//! Los clientes estan en el submodulo `clients`; lo que les intercepta una version activa que escucha
//! `fetch` es un evento mas ([`Registry::dispatch_fetch`]), y su respuesta la trata el navegador.

mod clients;

pub use clients::{ClientInfo, ClientKind, FrameKind, MAX_QUEUED_BYTES, MAX_QUEUED_MESSAGES, MAX_UNREAD_BYTES, MESSAGE_COST};

use crate::op::{self, n};
use crate::rules::{self, Fail};
use rsm_idb::Client;
use rsm_idb::tlv::Item;
use rsm_url::Url;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Particion (sitio de nivel superior) y origen, como en IndexedDB.
pub type Key = (String, String);
pub type RegId = u64;
pub type VerId = u64;

/// Registros por particion y origen. Chrome no pone tope; este es una defensa ante una pagina
/// que registre sin fin.
pub const MAX_REGISTRATIONS: usize = 32;
/// Documentos controlados que se recuerdan despues de irse.
const MAX_DEPARTED: usize = 32;
/// Trabajos en cola por ambito.
pub const MAX_JOBS: usize = 64;
/// Scripts por version (el principal y los de `importScripts`).
pub const MAX_SCRIPTS: usize = 1024;
/// Bytes de un script.
pub const MAX_SCRIPT_BYTES: usize = 32 << 20;
/// Bytes de todos los scripts de una version.
pub const MAX_VERSION_BYTES: usize = 128 << 20;
/// Bytes de los scripts de todas las versiones de una particion y origen.
pub const MAX_KEY_SCRIPT_BYTES: usize = 256 << 20;
/// Eventos `message` sin terminar que un hilo tiene a la vez; los demas esperan en cola.
pub const MAX_EVENTS_IN_FLIGHT: usize = 16;
/// Eventos `fetch` sin terminar que un hilo tiene a la vez; los demas esperan en cola.
pub const MAX_FETCHES_IN_FLIGHT: usize = 64;
/// Promesas sin resolver por cliente (trabajos y `ready`).
pub const MAX_PENDING_PER_CLIENT: usize = 256;

/// Si el integrador deja que los scripts de una particion y origen ocupen esos bytes en total (la
/// cuota que comparten con IndexedDB y la Cache API).
pub type Room = Box<dyn Fn(&Key, usize) -> bool + Send>;

/// Plazos de Chrome (`blink/public/mojom/service_worker/service_worker.mojom` y
/// `ServiceWorkerVersion`). Configurables para las pruebas.
#[derive(Clone, Debug)]
pub struct Timeouts {
    /// Sin eventos, el hilo se para.
    pub idle: Duration,
    /// Plazo de cada evento, con su `waitUntil`.
    pub event: Duration,
    /// Arranque de una version nueva (aun sin instalar) y de una instalada.
    pub start_new: Duration,
    pub start_installed: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Timeouts {
            idle: Duration::from_secs(30),
            event: Duration::from_secs(300),
            start_new: Duration::from_secs(300),
            start_installed: Duration::from_secs(60),
        }
    }
}

/// Estado de una version (`ServiceWorker.state`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Parsed,
    Installing,
    Installed,
    Activating,
    Activated,
    Redundant,
}

impl State {
    pub fn code(self) -> u32 {
        self as u32
    }
    pub fn name(self) -> &'static str {
        ["parsed", "installing", "installed", "activating", "activated", "redundant"][self as usize]
    }
}

/// `updateViaCache` de un registro.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ViaCache {
    Imports,
    All,
    None,
}

impl ViaCache {
    pub fn parse(s: &str) -> Option<ViaCache> {
        Some(match s {
            "imports" => ViaCache::Imports,
            "all" => ViaCache::All,
            "none" => ViaCache::None,
            _ => return None,
        })
    }
    pub fn code(self) -> u32 {
        self as u32
    }
    fn from_code(c: u32) -> Option<ViaCache> {
        [ViaCache::Imports, ViaCache::All, ViaCache::None].get(c as usize).copied()
    }
}

/// Un script de una version, tal como llego.
#[derive(Clone, Debug, PartialEq)]
pub struct Script {
    pub url: String,
    pub content_type: String,
    pub body: Arc<Vec<u8>>,
    /// Cabeceras `Content-Security-Policy` con las que llego (cuentan las del principal).
    pub csp: Vec<String>,
    /// Lo que el navegador apunto de la conexion que lo trajo (aqui no se lee).
    pub info: Option<Item>,
}

/// Lo que el navegador descargo para un trabajo ([`Action::Fetch`]). `None` en
/// [`Registry::fetched`]: error de red (tambien una redireccion del script principal).
#[derive(Clone, Debug, Default)]
pub struct Fetched {
    pub status: u16,
    pub content_type: String,
    /// Cabecera `Service-Worker-Allowed`.
    pub allowed: Option<String>,
    /// Cabeceras `Content-Security-Policy` de la respuesta.
    pub csp: Vec<String>,
    pub body: Vec<u8>,
    /// Vino de la cache HTTP: no cuenta como comprobacion.
    pub from_cache: bool,
    /// Ver [`Script::info`].
    pub info: Option<Item>,
}

/// Quien envia un mensaje. Todo lo pone el navegador, nada el renderer.
pub struct Caller<'a> {
    pub client: Client,
    pub key: &'a Key,
    /// URL del cliente (la del documento, o el script si es un service worker).
    pub url: &'a Url,
    /// Contexto seguro.
    pub secure: bool,
    /// El cliente es el hilo de esta version.
    pub worker: Option<VerId>,
}

/// Lo que tiene que hacer el navegador.
#[derive(Debug, PartialEq)]
pub enum Action {
    /// Un mensaje para un cliente (respuesta o aviso).
    Send(Client, Item),
    /// Descargar un script para un trabajo: el principal (`main`, con `Service-Worker: script`,
    /// en modo `same-origin` y sin seguir redirecciones) o uno importado. Contesta
    /// [`Registry::fetched`] con el mismo `id`.
    Fetch { id: u64, key: Key, url: Url, referrer: Url, main: bool, no_cache: bool },
    /// Arrancar el hilo de una version en un renderer de su sitio; contesta [`Registry::attached`].
    Start { version: VerId, key: Key, script: Url, module: bool },
    /// Parar el hilo de una version (`client`, si ya estaba unido).
    Stop { version: VerId, client: Option<Client> },
    /// Sacar de la cache de atras/adelante un documento cuyo controlador cambiaria.
    Evict(Client),
    /// El evento `fetch` `event` se acabo: si no trajo respuesta, ya no la traera. `sent`: llego a
    /// enviarse al hilo (si no, la peticion puede ir a la red).
    Unanswered { event: u64, sent: bool },
}

/// Respuesta a una peticion de script del hilo de una version.
#[derive(Debug, PartialEq)]
pub enum ScriptAnswer {
    /// Ya lo tiene la version: se sirve sin red.
    Stored(Script),
    /// Se instala aun: el navegador lo descarga y, si es valido, lo guarda ([`Registry::store_script`]).
    Fetch { no_cache: bool },
    /// Instalada y sin ese script: error de red (`importScripts` lanza `NetworkError`).
    Refuse,
}

struct Reg {
    key: Key,
    scope: Url,
    via: ViaCache,
    installing: Option<VerId>,
    waiting: Option<VerId>,
    active: Option<VerId>,
    /// Ultima comprobacion por red, en segundos desde 1970.
    last_check: Option<f64>,
    /// `navigationPreload`.
    preload: Preload,
}

#[derive(Clone, PartialEq)]
struct Preload {
    enabled: bool,
    value: String,
}

impl Default for Preload {
    fn default() -> Preload {
        Preload { enabled: false, value: "true".into() }
    }
}

#[derive(Clone)]
enum EvKind {
    Install,
    Activate,
    Message {
        source: Arc<Item>,
        data: Arc<Vec<u8>>,
        /// El elemento de puertos del mensaje, que para el registro es opaco (ver [`op`]).
        ports: Option<Arc<Item>>,
    },
    /// `[peticion, clientId, resultingClientId, precarga]`.
    Fetch(Arc<[Item; 4]>),
}

struct Ev {
    kind: EvKind,
    /// Plazo, desde que se envia al hilo; `None` mientras espera en la cola.
    deadline: Option<Instant>,
    /// Lo que provoco un service worker no alarga ninguna vida mas alla de la que le quedaba a
    /// quien lo provoco (como en Chrome); `None`: lo pidio un cliente o el navegador.
    limit: Option<Instant>,
}

enum Run {
    Stopped,
    Starting(Instant),
    Running,
}

struct Ver {
    reg: RegId,
    script: Url,
    module: bool,
    state: State,
    scripts: Vec<Script>,
    skip: bool,
    /// Su script escuchaba `fetch` al evaluarse por primera vez.
    fetch: bool,
    run: Run,
    worker: Option<Client>,
    /// Eventos sin terminar.
    events: BTreeMap<u64, Ev>,
    /// Los que aun no se han enviado al hilo, por orden.
    queued: VecDeque<u64>,
    /// Sin eventos, el hilo se para en este instante.
    idle_until: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum JobKind {
    Register,
    Update,
    Unregister,
}

enum Phase {
    Waiting,
    Main(u64),
    Imports { fetch: u64, left: VecDeque<String>, updated: Vec<Script>, changed: bool },
    Evaluate(VerId),
    Install { ver: VerId, had_newest: bool },
}

struct Job {
    kind: JobKind,
    scope: Url,
    script: Option<Url>,
    module: bool,
    via: ViaCache,
    referrer: Url,
    waiters: Vec<(Client, u32)>,
    settled: bool,
    phase: Phase,
}

type QKey = (Key, String);

fn system_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Los registros de un perfil.
pub struct Registry {
    regs: BTreeMap<RegId, Reg>,
    map: HashMap<QKey, RegId>,
    vers: HashMap<VerId, Ver>,
    queues: HashMap<QKey, VecDeque<Job>>,
    fetches: HashMap<u64, QKey>,
    subs: HashMap<Client, Key>,
    ready: Vec<(Client, u32, Url)>,
    clients: HashMap<Client, clients::Cl>,
    /// Los ultimos documentos controlados que se fueron.
    departed: VecDeque<(Client, VerId, String)>,
    out: VecDeque<Action>,
    dirty: HashSet<Key>,
    next: u64,
    timeouts: Timeouts,
    wall: fn() -> f64,
    room: Option<Room>,
}

impl Default for Registry {
    fn default() -> Self {
        Registry::new()
    }
}

impl Registry {
    pub fn new() -> Registry {
        Registry {
            regs: BTreeMap::new(),
            map: HashMap::new(),
            vers: HashMap::new(),
            queues: HashMap::new(),
            fetches: HashMap::new(),
            subs: HashMap::new(),
            departed: VecDeque::new(),
            ready: Vec::new(),
            clients: HashMap::new(),
            out: VecDeque::new(),
            dirty: HashSet::new(),
            next: 1,
            timeouts: Timeouts::default(),
            wall: system_now,
            room: None,
        }
    }

    pub fn set_timeouts(&mut self, t: Timeouts) {
        self.timeouts = t;
    }

    /// Reloj de pared (segundos desde 1970) para la regla de las 24 horas.
    pub fn set_wall_clock(&mut self, f: fn() -> f64) {
        self.wall = f;
    }

    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    pub fn take_actions(&mut self) -> Vec<Action> {
        self.out.drain(..).collect()
    }

    pub fn has_actions(&self) -> bool {
        !self.out.is_empty()
    }

    /// El elemento de puertos de cada mensaje que aun esta en la cola de un hilo o en sus manos.
    pub fn waiting_ports(&self) -> impl Iterator<Item = &Item> {
        self.vers.values().flat_map(|x| x.events.values()).filter_map(|e| match &e.kind {
            EvKind::Message { ports, .. } => ports.as_deref(),
            _ => None,
        })
    }

    /// Registros en el mapa.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    // ---- descriptores y avisos ----

    fn ver_desc(&self, v: Option<VerId>) -> Item {
        match v.and_then(|id| self.vers.get(&id).map(|x| (id, x))) {
            Some((id, x)) => Item::List(vec![n(id as f64), Item::str(x.script.as_str()), n(x.state.code())]),
            None => Item::Null,
        }
    }

    fn reg_desc(&self, r: RegId) -> Item {
        let Some(x) = self.regs.get(&r) else { return Item::Undef };
        Item::List(vec![
            n(r as f64),
            Item::str(x.scope.as_str()),
            n(x.via.code()),
            self.ver_desc(x.installing),
            self.ver_desc(x.waiting),
            self.ver_desc(x.active),
        ])
    }

    fn send(&mut self, c: Client, it: Item) {
        if self.is_window(&c) {
            self.out.push_back(Action::Send(c, it));
        }
    }

    fn broadcast(&mut self, key: &Key, it: Item) {
        let mut to: Vec<Client> = self.subs.iter().filter(|(_, k)| *k == key).map(|(c, _)| *c).collect();
        to.sort_by_key(|c| (c.host, c.page, c.doc, c.ctx));
        for c in to {
            self.out.push_back(Action::Send(c, it.clone()));
        }
    }

    fn notify_reg(&mut self, r: RegId) {
        let Some(key) = self.regs.get(&r).map(|x| x.key.clone()) else { return };
        let it = Item::List(vec![n(op::REG), self.reg_desc(r)]);
        self.broadcast(&key, it);
    }

    fn set_state(&mut self, v: VerId, s: State) {
        let Some(x) = self.vers.get_mut(&v) else { return };
        x.state = s;
        let reg = x.reg;
        let Some(key) = self.regs.get(&reg).map(|r| r.key.clone()) else { return };
        let it = Item::List(vec![n(op::STATE), self.ver_desc(Some(v))]);
        self.broadcast(&key, it);
        // Despues del aviso: quien controla guarda el estado nuevo de su controlador.
        self.refresh_controlled(v);
    }

    fn newest(&self, r: RegId) -> Option<VerId> {
        let x = self.regs.get(&r)?;
        x.installing.or(x.waiting).or(x.active)
    }

    fn stale(&self, r: RegId) -> bool {
        self.regs.get(&r).and_then(|x| x.last_check).is_some_and(|t| (self.wall)() - t > 86_400.0)
    }

    /// Registro que corresponde a `url` (el de ambito mas largo).
    fn match_reg(&self, key: &Key, url: &Url) -> Option<RegId> {
        let mine: Vec<(&str, RegId)> = self.map.iter().filter(|((k, _), _)| k == key).map(|((_, s), r)| (s.as_str(), *r)).collect();
        rules::best_match(mine.iter().map(|x| x.0), url).map(|i| mine[i].1)
    }

    fn pending_of(&self, c: Client) -> usize {
        let jobs: usize = self.queues.values().flatten().map(|j| j.waiters.iter().filter(|w| w.0 == c).count()).sum();
        jobs + self.ready.iter().filter(|r| r.0 == c).count()
    }

    // ---- mensajes de los clientes ----

    /// Mensaje de un cliente. `Err`: violacion del protocolo (forma, o algo que ese cliente no
    /// puede pedir).
    pub fn handle(&mut self, caller: Caller<'_>, it: &Item) -> Result<(), String> {
        op::check(it).map_err(|e| format!("service worker: {e}"))?;
        let l = it.list().unwrap_or(&[]);
        let code = op::code(it).unwrap_or(0);
        let worker_only =
            matches!(code, op::SKIP_WAITING | op::EVENT_DONE | op::EVALUATED | op::EXITED | op::CLAIM | op::MATCH_ALL | op::CLIENT_GET | op::CLIENT_POST);
        let window_only = matches!(code, op::REGISTER | op::GET_REGISTRATION | op::GET_REGISTRATIONS | op::READY | op::DELIVERED);
        if (worker_only && caller.worker.is_none()) || (window_only && caller.worker.is_some()) {
            return Err(format!("service worker: mensaje {code} de un cliente que no puede enviarlo"));
        }
        if !caller.secure {
            return Err("service worker: contexto no seguro".into());
        }
        if code == op::DELIVERED {
            // Solo devuelve sitio: no apunta al cliente a los avisos de registros.
            self.delivered(caller.client, l[1].uint().and_then(|n| u32::try_from(n).ok()).unwrap_or(u32::MAX));
            return Ok(());
        }
        if let Some(v) = caller.worker {
            // Un hilo ya parado o redundante: lo suyo llega tarde y no cuenta.
            if self.vers.get(&v).is_none_or(|x| x.worker != Some(caller.client)) {
                return Ok(());
            }
        } else if self.subs.insert(caller.client, caller.key.clone()).is_none() {
            // Primera vez de este cliente: lo que se quedo en espera al reiniciar puede activarse.
            let mine: Vec<RegId> = self.regs.iter().filter(|(_, r)| &r.key == caller.key).map(|(id, _)| *id).collect();
            for r in mine {
                self.try_activate(r);
            }
        }
        let req = l.get(1).and_then(Item::u32).unwrap_or(0);
        let c = caller.client;
        let promise = matches!(code, op::REGISTER | op::GET_REGISTRATION | op::GET_REGISTRATIONS | op::READY | op::UNREGISTER | op::UPDATE | op::PRELOAD);
        if promise && self.pending_of(c) >= MAX_PENDING_PER_CLIENT {
            self.send(c, op::error(req, "AbortError", "Too many pending service worker operations."));
            return Ok(());
        }
        match code {
            op::REGISTER => self.on_register(&caller, req, l),
            op::PRELOAD => self.preload(c, caller.key, req, l),
            op::GET_REGISTRATION => {
                let Some(url) = op::text(&l[2]).and_then(|s| Url::parse(&s).ok()) else {
                    self.send(c, op::error(req, "TypeError", "The provided documentURL is invalid."));
                    return Ok(());
                };
                let url = url.without_fragment();
                if url.origin().serialize() != caller.key.1 {
                    let m = format!("The origin of the provided documentURL ('{}') does not match the current origin ('{}').", url.as_str(), caller.key.1);
                    self.send(c, op::error(req, "SecurityError", &m));
                    return Ok(());
                }
                let v = self.match_reg(caller.key, &url).map_or(Item::Undef, |r| self.reg_desc(r));
                self.send(c, op::ok(req, v));
            }
            op::GET_REGISTRATIONS => {
                let mut ids: Vec<RegId> = self.map.iter().filter(|((k, _), _)| k == caller.key).map(|(_, r)| *r).collect();
                ids.sort_unstable();
                let list = Item::List(ids.into_iter().map(|r| self.reg_desc(r)).collect());
                self.send(c, op::ok(req, list));
            }
            op::READY => {
                if self.ready.iter().filter(|r| r.0 == c).count() >= 8 {
                    return Err("service worker: demasiadas esperas de ready".into());
                }
                match self.match_reg(caller.key, caller.url).filter(|r| self.regs.get(r).is_some_and(|x| x.active.is_some())) {
                    Some(r) => {
                        let d = self.reg_desc(r);
                        self.send(c, op::ok(req, d));
                    }
                    None => self.ready.push((c, req, caller.url.clone())),
                }
            }
            op::UNREGISTER => {
                let Some(scope) = op::text(&l[2]).and_then(|s| Url::parse(&s).ok()) else { return Err("service worker: ambito invalido".into()) };
                let job = Job {
                    kind: JobKind::Unregister,
                    scope,
                    script: None,
                    module: false,
                    via: ViaCache::Imports,
                    referrer: caller.url.clone(),
                    waiters: vec![(c, req)],
                    settled: false,
                    phase: Phase::Waiting,
                };
                self.schedule(caller.key.clone(), job);
            }
            op::UPDATE => {
                let id = l[2].uint().unwrap_or(0);
                let found = self.regs.get(&id).filter(|r| &r.key == caller.key).map(|r| (r.scope.clone(), r.via));
                let newest = found.as_ref().and_then(|_| self.newest(id)).and_then(|v| self.vers.get(&v)).map(|v| (v.script.clone(), v.module));
                let installing = caller.worker.and_then(|v| self.vers.get(&v)).is_some_and(|v| v.state == State::Installing);
                let (Some((scope, via)), Some((script, module)), false) = (found, newest, installing) else {
                    self.send(c, op::error(req, "InvalidStateError", "Failed to update a ServiceWorker: The object is in an invalid state."));
                    return Ok(());
                };
                let job = Job {
                    kind: JobKind::Update,
                    scope,
                    script: Some(script),
                    module,
                    via,
                    referrer: caller.url.clone(),
                    waiters: vec![(c, req)],
                    settled: false,
                    phase: Phase::Waiting,
                };
                self.schedule(caller.key.clone(), job);
            }
            op::SKIP_WAITING => {
                let v = caller.worker.unwrap_or(0);
                let reg = self.vers.get_mut(&v).map(|x| {
                    x.skip = true;
                    x.reg
                });
                self.send(c, op::ok(req, Item::Undef));
                if let Some(r) = reg {
                    self.try_activate(r);
                }
            }
            op::EVENT_DONE => {
                let (v, id, ok) = (caller.worker.unwrap_or(0), l[1].uint().unwrap_or(0), l[2].bool().unwrap_or(false));
                // Solo lo que se le envio.
                if self.vers.get(&v).and_then(|x| x.events.get(&id)).is_some_and(|e| e.deadline.is_some()) {
                    self.event_finished(v, id, ok);
                }
            }
            op::EVALUATED => self.evaluated(caller.worker.unwrap_or(0), l[1].bool().unwrap_or(false), l[2].bool().unwrap_or(false)),
            op::EXITED => self.worker_gone(caller.worker.unwrap_or(0)),
            op::CLAIM => self.claim(c, caller.worker.unwrap_or(0), req),
            op::MATCH_ALL => {
                let kind = op::text(&l[3]).unwrap_or_default();
                self.match_all(c, caller.key, caller.worker.unwrap_or(0), req, l[2].bool().unwrap_or(false), &kind);
            }
            op::CLIENT_GET => self.client_get(c, caller.key, req, &op::text(&l[2]).unwrap_or_default()),
            op::CLIENT_POST => self.client_post(caller.key, caller.worker.unwrap_or(0), &op::text(&l[1]).unwrap_or_default(), &l[2..]),
            op::POST => self.post(&caller, l[1].uint().unwrap_or(0), &l[2..]),
            _ => {}
        }
        Ok(())
    }

    fn on_register(&mut self, caller: &Caller<'_>, req: u32, l: &[Item]) {
        let c = caller.client;
        let parsed =
            op::text(&l[2]).and_then(|s| Url::parse(&s).ok()).ok_or_else(|| ("TypeError", "An invalid ServiceWorker script URL was provided.".to_string()));
        let r = parsed.and_then(rules::script_url).and_then(|script| {
            let scope = match op::text(&l[3]) {
                Some(s) => Some(Url::parse(&s).map_err(|_| ("TypeError", "An invalid scope URL was provided.".to_string()))?),
                None => None,
            };
            Ok((rules::scope_url(scope, &script)?, script))
        });
        let (scope, script) = match r {
            Ok(x) => x,
            Err((name, m)) => return self.send(c, op::error(req, name, &m)),
        };
        let job = Job {
            kind: JobKind::Register,
            scope,
            script: Some(script),
            module: op::text(&l[4]).as_deref() == Some("module"),
            via: op::text(&l[5]).and_then(|s| ViaCache::parse(&s)).unwrap_or(ViaCache::Imports),
            referrer: caller.url.clone(),
            waiters: vec![(c, req)],
            settled: false,
            phase: Phase::Waiting,
        };
        self.schedule(caller.key.clone(), job);
    }

    /// Si algun registro tiene a `url` en su ambito.
    pub fn covers(&self, key: &Key, url: &Url) -> bool {
        self.match_reg(key, url).is_some()
    }

    /// «Soft update» tras una navegacion a `url`: se vuelve a pedir el script del registro que le
    /// corresponde, escuche `fetch` o no. Sin ella un sitio no recibe su version nueva mientras no
    /// llame a `update()`: registrar lo mismo no la mira.
    pub fn soft_update(&mut self, key: &Key, url: &Url) {
        let Some(x) = self.match_reg(key, url).and_then(|r| self.regs.get(&r)) else { return };
        let Some(v) = x.installing.or(x.waiting).or(x.active).and_then(|v| self.vers.get(&v)) else { return };
        let job = Job {
            kind: JobKind::Update,
            scope: x.scope.clone(),
            script: Some(v.script.clone()),
            module: v.module,
            via: x.via,
            referrer: x.scope.clone(),
            waiters: Vec::new(),
            settled: false,
            phase: Phase::Waiting,
        };
        self.schedule(key.clone(), job);
    }

    // ---- colas de trabajos ----

    fn schedule(&mut self, key: Key, job: Job) {
        let qk = (key, job.scope.as_str().to_string());
        let q = self.queues.entry(qk.clone()).or_default();
        if q.is_empty() {
            q.push_back(job);
            return self.start_job(&qk);
        }
        let last = q.back_mut().expect("cola no vacia");
        let same = last.kind == job.kind
            && match job.kind {
                JobKind::Unregister => true,
                _ => last.script == job.script && last.module == job.module && last.via == job.via,
            };
        if same && !last.settled {
            last.waiters.extend(job.waiters);
            return;
        }
        if q.len() >= MAX_JOBS {
            for (c, req) in job.waiters {
                self.send(c, op::error(req, "AbortError", "Too many pending service worker jobs."));
            }
            return;
        }
        q.push_back(job);
    }

    fn job(&mut self, qk: &QKey) -> Option<&mut Job> {
        self.queues.get_mut(qk)?.front_mut()
    }

    fn settle(&mut self, qk: &QKey, r: Result<Item, Fail>) {
        let Some(j) = self.job(qk) else { return };
        if j.settled {
            return;
        }
        j.settled = true;
        let waiters = std::mem::take(&mut j.waiters);
        for (c, req) in waiters {
            let it = match &r {
                Ok(v) => op::ok(req, v.clone()),
                Err((name, m)) => op::error(req, name, m),
            };
            self.send(c, it);
        }
    }

    fn settle_reg(&mut self, qk: &QKey) {
        let d = self.map.get(qk).map_or(Item::Undef, |r| self.reg_desc(*r));
        self.settle(qk, Ok(d));
    }

    fn finish(&mut self, qk: &QKey) {
        let Some(q) = self.queues.get_mut(qk) else { return };
        q.pop_front();
        if q.is_empty() {
            self.queues.remove(qk);
        } else {
            self.start_job(qk);
        }
    }

    fn start_job(&mut self, qk: &QKey) {
        let Some(j) = self.job(qk) else { return };
        match j.kind {
            JobKind::Register => self.register_job(qk),
            JobKind::Update => self.update_job(qk),
            JobKind::Unregister => self.unregister_job(qk),
        }
    }

    fn register_job(&mut self, qk: &QKey) {
        let Some(j) = self.job(qk) else { return };
        let (script, scope, module, via) = (j.script.clone().expect("register con script"), j.scope.clone(), j.module, j.via);
        let origin = &qk.0.1;
        let fail = if !script.origin().is_potentially_trustworthy() {
            Some(format!("The URL protocol of the script ('{}') is not supported.", script.as_str()))
        } else if script.origin().serialize() != *origin {
            Some(format!("The origin of the provided scriptURL ('{}') does not match the current origin ('{origin}').", script.origin().serialize()))
        } else if scope.origin().serialize() != *origin {
            Some(format!("The origin of the provided scope ('{}') does not match the current origin ('{origin}').", scope.origin().serialize()))
        } else {
            None
        };
        if let Some(m) = fail {
            self.settle(qk, Err(("SecurityError", m)));
            return self.finish(qk);
        }
        if let Some(&r) = self.map.get(qk) {
            let same = self.newest(r).and_then(|v| self.vers.get(&v)).is_some_and(|v| v.script == script && v.module == module);
            if same && self.regs.get(&r).is_some_and(|x| x.via == via) {
                self.settle_reg(qk);
                return self.finish(qk);
            }
            if let Some(x) = self.regs.get_mut(&r)
                && x.via != via
            {
                x.via = via;
                self.dirty.insert(qk.0.clone());
                self.notify_reg(r);
            }
        } else {
            if self.map.keys().filter(|(k, _)| *k == qk.0).count() >= MAX_REGISTRATIONS {
                self.settle(qk, Err(("AbortError", "Too many service worker registrations for this origin.".into())));
                return self.finish(qk);
            }
            let r = self.id();
            self.regs
                .insert(r, Reg { key: qk.0.clone(), scope, via, installing: None, waiting: None, active: None, last_check: None, preload: Preload::default() });
            self.map.insert(qk.clone(), r);
        }
        self.update_job(qk);
    }

    fn update_job(&mut self, qk: &QKey) {
        let Some(&r) = self.map.get(qk) else {
            self.settle(qk, Err(("TypeError", "Failed to update a ServiceWorker: The registration is no longer valid.".into())));
            return self.finish(qk);
        };
        let newest = self.newest(r);
        let Some(j) = self.job(qk) else { return };
        let (kind, script, referrer) = (j.kind, j.script.clone().expect("trabajo con script"), j.referrer.clone());
        if kind == JobKind::Update && newest.and_then(|v| self.vers.get(&v)).is_none_or(|v| v.script != script) {
            self.settle(qk, Err(("TypeError", "Failed to update a ServiceWorker: The script URL has changed.".into())));
            return self.finish(qk);
        }
        let via = self.regs.get(&r).map_or(ViaCache::Imports, |x| x.via);
        let no_cache = via != ViaCache::All || (newest.is_some() && self.stale(r));
        let id = self.id();
        if let Some(j) = self.job(qk) {
            j.phase = Phase::Main(id);
        }
        self.fetches.insert(id, qk.clone());
        self.out.push_back(Action::Fetch { id, key: qk.0.clone(), url: script, referrer, main: true, no_cache });
    }

    /// Resultado de una descarga pedida con [`Action::Fetch`].
    pub fn fetched(&mut self, id: u64, result: Option<Fetched>) {
        let Some(qk) = self.fetches.remove(&id) else { return };
        match self.job(&qk).map(|j| &j.phase) {
            Some(Phase::Main(x)) if *x == id => self.main_fetched(&qk, result),
            Some(Phase::Imports { fetch, .. }) if *fetch == id => self.import_fetched(&qk, result),
            _ => {}
        }
    }

    fn fail_update(&mut self, qk: &QKey, f: Fail) {
        self.settle(qk, Err(f));
        if let Some(&r) = self.map.get(qk)
            && self.newest(r).is_none()
        {
            self.map.remove(qk);
            self.regs.remove(&r);
        }
        self.finish(qk);
    }

    fn main_fetched(&mut self, qk: &QKey, result: Option<Fetched>) {
        let Some(&r) = self.map.get(qk) else { return self.fail_update(qk, ("TypeError", "The registration is no longer valid.".into())) };
        let Some(j) = self.job(qk) else { return };
        let (script, scope) = (j.script.clone().expect("trabajo con script"), j.scope.clone());
        let Some(f) = result else { return self.fail_update(qk, ("TypeError", "An unknown error occurred when fetching the script.".into())) };
        // Redirigido (no se sigue): como en Chrome y WPT, error de seguridad.
        if (300..400).contains(&f.status) {
            return self.fail_update(qk, ("SecurityError", "The script resource is behind a redirect, which is disallowed.".into()));
        }
        if !(200..300).contains(&f.status) {
            return self.fail_update(qk, ("TypeError", format!("A bad HTTP response code ({}) was received when fetching the script.", f.status)));
        }
        if !rules::is_js_mime(&f.content_type) {
            return self.fail_update(qk, ("SecurityError", format!("The script has an unsupported MIME type ('{}').", rules::essence(&f.content_type))));
        }
        if f.body.len() > MAX_SCRIPT_BYTES {
            return self.fail_update(qk, ("TypeError", "The script is too large.".into()));
        }
        if !self.has_room(&qk.0, self.script_bytes(&qk.0) + f.body.len()) {
            return self.fail_update(qk, ("QuotaExceededError", "Too many service worker scripts for this origin.".into()));
        }
        if let Err(e) = rules::max_scope_allows(&scope, &script, f.allowed.as_deref()) {
            return self.fail_update(qk, e);
        }
        if !f.from_cache {
            let now = (self.wall)();
            if let Some(x) = self.regs.get_mut(&r) {
                x.last_check = Some(now);
            }
            self.dirty.insert(qk.0.clone());
        }
        let mut main = Script { url: script.as_str().to_string(), content_type: f.content_type, body: Arc::new(f.body), csp: f.csp, info: f.info };
        let newest = self.newest(r);
        match newest.and_then(|v| self.vers.get_mut(&v)) {
            Some(o) if o.scripts.first().is_some_and(|s| s.body == main.body) => {
                // El mismo script, pero por otra conexion: lo apuntado de ella es lo de ahora (el
                // certificado caduca). De la cache no viene de ninguna: vale lo que habia.
                if f.from_cache {
                    main.info = o.scripts[0].info.clone();
                } else if o.scripts[0].info != main.info {
                    o.scripts[0].info = main.info.clone();
                    self.dirty.insert(qk.0.clone());
                }
                let left: VecDeque<String> = o.scripts.iter().skip(1).map(|s| s.url.clone()).collect();
                if left.is_empty() {
                    self.settle_reg(qk);
                    return self.finish(qk);
                }
                self.next_import(qk, r, left, vec![main], false);
            }
            _ => self.new_version(qk, r, vec![main]),
        }
    }

    fn next_import(&mut self, qk: &QKey, r: RegId, left: VecDeque<String>, updated: Vec<Script>, changed: bool) {
        let Some(url) = left.front().and_then(|u| Url::parse(u).ok()) else {
            if changed {
                return self.new_version(qk, r, updated);
            }
            self.settle_reg(qk);
            return self.finish(qk);
        };
        let id = self.id();
        let via = self.regs.get(&r).map_or(ViaCache::Imports, |x| x.via);
        let no_cache = via == ViaCache::None || self.stale(r);
        let Some(j) = self.job(qk) else { return };
        let referrer = j.referrer.clone();
        j.phase = Phase::Imports { fetch: id, left, updated, changed };
        self.fetches.insert(id, qk.clone());
        self.out.push_back(Action::Fetch { id, key: qk.0.clone(), url, referrer, main: false, no_cache });
    }

    fn import_fetched(&mut self, qk: &QKey, result: Option<Fetched>) {
        let Some(&r) = self.map.get(qk) else { return self.fail_update(qk, ("TypeError", "The registration is no longer valid.".into())) };
        let Some(j) = self.job(qk) else { return };
        let Phase::Imports { mut left, mut updated, mut changed, .. } = std::mem::replace(&mut j.phase, Phase::Waiting) else { return };
        let url = left.pop_front().unwrap_or_default();
        // Una respuesta mala no cuenta como cambio (el estandar la salta).
        if let Some(f) = result.filter(|f| (200..300).contains(&f.status) && rules::is_js_mime(&f.content_type) && f.body.len() <= MAX_SCRIPT_BYTES) {
            let old = self.newest(r).and_then(|v| self.vers.get(&v)).and_then(|v| v.scripts.iter().find(|s| s.url == url));
            if old.is_none_or(|o| *o.body != f.body) {
                changed = true;
            }
            updated.push(Script { url, content_type: f.content_type, body: Arc::new(f.body), csp: f.csp, info: f.info });
        }
        self.next_import(qk, r, left, updated, changed);
    }

    fn new_version(&mut self, qk: &QKey, r: RegId, scripts: Vec<Script>) {
        let Some(j) = self.job(qk) else { return };
        let (script, module) = (j.script.clone().expect("trabajo con script"), j.module);
        let v = self.id();
        if let Some(j) = self.job(qk) {
            j.phase = Phase::Evaluate(v);
        }
        let ver = Ver {
            reg: r,
            script,
            module,
            state: State::Parsed,
            scripts,
            skip: false,
            fetch: false,
            run: Run::Stopped,
            worker: None,
            events: BTreeMap::new(),
            queued: VecDeque::new(),
            idle_until: Instant::now(),
        };
        self.vers.insert(v, ver);
        self.ensure_running(v);
    }

    fn unregister_job(&mut self, qk: &QKey) {
        let Some(j) = self.job(qk) else { return };
        if j.scope.origin().serialize() != qk.0.1 {
            let m = format!("The origin of the provided scope ('{}') does not match the current origin ('{}').", j.scope.origin().serialize(), qk.0.1);
            self.settle(qk, Err(("SecurityError", m)));
            return self.finish(qk);
        }
        let Some(r) = self.map.remove(qk) else {
            self.settle(qk, Ok(Item::Bool(false)));
            return self.finish(qk);
        };
        self.settle(qk, Ok(Item::Bool(true)));
        self.dirty.insert(qk.0.clone());
        self.try_clear(r);
        self.finish(qk);
    }

    /// Try Clear Registration: un registro ya quitado desaparece cuando nadie lo usa y sus
    /// versiones no tienen eventos pendientes.
    fn try_clear(&mut self, r: RegId) {
        let Some(qk) = self.qk_of(r) else { return };
        if self.map.get(&qk) == Some(&r) || self.in_use(r) {
            return;
        }
        let Some(x) = self.regs.get(&r) else { return };
        let busy = [x.installing, x.waiting, x.active].into_iter().flatten().any(|v| self.vers.get(&v).is_some_and(|v| !v.events.is_empty()));
        if !busy {
            self.clear_registration(r);
        }
    }

    /// Clear Registration: sus versiones pasan a redundantes y el registro desaparece.
    fn clear_registration(&mut self, r: RegId) {
        for slot in 0..3 {
            let Some(x) = self.regs.get(&r) else { return };
            let v = [x.installing, x.waiting, x.active][slot];
            let Some(v) = v else { continue };
            self.stop(v);
            self.set_state(v, State::Redundant);
            if let Some(x) = self.regs.get_mut(&r) {
                *[&mut x.installing, &mut x.waiting, &mut x.active][slot] = None;
            }
            self.notify_reg(r);
            self.remove_version(v);
        }
        self.drop_controller(r);
        self.regs.remove(&r);
    }

    // ---- instalacion y activacion ----

    fn qk_of(&self, r: RegId) -> Option<QKey> {
        self.regs.get(&r).map(|x| (x.key.clone(), x.scope.as_str().to_string()))
    }

    fn install(&mut self, qk: &QKey, v: VerId) {
        let Some(&r) = self.map.get(qk) else { return };
        let had_newest = self.newest(r).is_some();
        if let Some(j) = self.job(qk) {
            j.phase = Phase::Install { ver: v, had_newest };
        }
        if let Some(x) = self.regs.get_mut(&r) {
            x.installing = Some(v);
        }
        self.notify_reg(r);
        self.set_state(v, State::Installing);
        self.settle_reg(qk);
        self.broadcast(&qk.0, Item::List(vec![n(op::UPDATE_FOUND), n(r as f64)]));
        self.dispatch(v, EvKind::Install, None);
    }

    fn install_done(&mut self, v: VerId, ok: bool) {
        let Some(r) = self.vers.get(&v).map(|x| x.reg) else { return };
        let Some(qk) = self.qk_of(r) else { return };
        let Some(Phase::Install { ver, had_newest }) = self.job(&qk).map(|j| &j.phase) else { return };
        if *ver != v {
            return;
        }
        let had_newest = *had_newest;
        if !ok {
            self.set_state(v, State::Redundant);
            if let Some(x) = self.regs.get_mut(&r) {
                x.installing = None;
            }
            self.notify_reg(r);
            self.stop(v);
            self.remove_version(v);
            if !had_newest {
                self.map.remove(&qk);
                self.regs.remove(&r);
            }
            return self.finish(&qk);
        }
        if let Some(w) = self.regs.get(&r).and_then(|x| x.waiting) {
            self.stop(w);
            self.set_state(w, State::Redundant);
            self.remove_version(w);
        }
        if let Some(x) = self.regs.get_mut(&r) {
            x.waiting = Some(v);
            x.installing = None;
        }
        self.notify_reg(r);
        self.set_state(v, State::Installed);
        self.dirty.insert(qk.0.clone());
        self.finish(&qk);
        self.try_activate(r);
    }

    fn try_activate(&mut self, r: RegId) {
        let Some(x) = self.regs.get(&r) else { return };
        let Some(waiting) = x.waiting else { return };
        if let Some(a) = x.active.and_then(|a| self.vers.get(&a)) {
            let skip = self.vers.get(&waiting).is_some_and(|w| w.skip);
            if a.state == State::Activating || !a.events.is_empty() || (!skip && self.in_use(r)) {
                return;
            }
        }
        self.activate(r);
    }

    fn activate(&mut self, r: RegId) {
        let Some(x) = self.regs.get_mut(&r) else { return };
        let Some(w) = x.waiting.take() else { return };
        let old = x.active.replace(w);
        let key = x.key.clone();
        if let Some(a) = old {
            self.stop(a);
            self.set_state(a, State::Redundant);
            self.remove_version(a);
        }
        self.notify_reg(r);
        self.set_state(w, State::Activating);
        self.switch_controller(r, w);
        self.resolve_ready(&key);
        self.dirty.insert(key);
        self.dispatch(w, EvKind::Activate, None);
    }

    fn resolve_ready(&mut self, key: &Key) {
        let waiting = std::mem::take(&mut self.ready);
        for (c, req, url) in waiting {
            let mine = self.subs.get(&c) == Some(key);
            match self.match_reg(key, &url).filter(|r| mine && self.regs.get(r).is_some_and(|x| x.active.is_some())) {
                Some(r) => {
                    let d = self.reg_desc(r);
                    self.send(c, op::ok(req, d));
                }
                None => self.ready.push((c, req, url)),
            }
        }
    }

    // ---- hilos y eventos ----

    fn ensure_running(&mut self, v: VerId) {
        let Some(x) = self.vers.get_mut(&v) else { return };
        if !matches!(x.run, Run::Stopped) {
            return;
        }
        x.run = Run::Starting(Instant::now());
        let (script, module, reg) = (x.script.clone(), x.module, x.reg);
        let Some(key) = self.regs.get(&reg).map(|r| r.key.clone()) else { return };
        self.out.push_back(Action::Start { version: v, key, script, module });
    }

    /// El hilo de `v` arranca en `client` (tras [`Action::Start`]): el mensaje `START` que hay
    /// que darle al arrancarlo. `None`: ya no hace falta.
    pub fn attached(&mut self, v: VerId, client: Client) -> Option<Item> {
        let x = self.vers.get_mut(&v)?;
        if !matches!(x.run, Run::Starting(_)) || x.worker.is_some() {
            return None;
        }
        x.worker = Some(client);
        let reg = x.reg;
        let key = self.regs.get(&reg)?.key.clone();
        self.subs.insert(client, key);
        Some(Item::List(vec![n(op::START), self.reg_desc(reg), self.ver_desc(Some(v))]))
    }

    fn evaluated(&mut self, v: VerId, ok: bool, fetch: bool) {
        let Some(x) = self.vers.get_mut(&v) else { return };
        if !matches!(x.run, Run::Starting(_)) {
            return;
        }
        if !ok {
            return self.start_failed(v);
        }
        if matches!(x.state, State::Parsed | State::Installing) {
            x.fetch = fetch;
        }
        x.run = Run::Running;
        let fresh = Instant::now() + self.timeouts.idle;
        // Arrancado solo por lo que manda otro service worker, vive lo que le quedaba a ese.
        let inherited = x.events.values().map(|e| e.limit).collect::<Option<Vec<_>>>().and_then(|l| l.into_iter().max());
        x.idle_until = inherited.map_or(fresh, |l| l.min(fresh));
        let reg = x.reg;
        self.pump_events(v);
        let Some(qk) = self.qk_of(reg) else { return };
        if matches!(self.job(&qk).map(|j| &j.phase), Some(Phase::Evaluate(w)) if *w == v) {
            self.install(&qk, v);
        }
    }

    /// El hilo de `v` no llego a ejecutar su script (fallo, murio o no arranco a tiempo): si era
    /// una version nueva, el trabajo falla; si no, sus eventos.
    fn start_failed(&mut self, v: VerId) {
        self.stop(v);
        let Some(reg) = self.vers.get(&v).map(|x| x.reg) else { return };
        let Some(qk) = self.qk_of(reg) else { return };
        if matches!(self.job(&qk).map(|j| &j.phase), Some(Phase::Evaluate(w)) if *w == v) {
            self.remove_version(v);
            return self.fail_update(&qk, ("TypeError", "ServiceWorker script evaluation failed".into()));
        }
        self.fail_events(v);
    }

    fn dispatch(&mut self, v: VerId, kind: EvKind, limit: Option<Instant>) -> u64 {
        let id = self.id();
        let Some(x) = self.vers.get_mut(&v) else { return id };
        // `install` y `activate` no esperan detras de los mensajes ni de las peticiones.
        match kind {
            EvKind::Message { .. } | EvKind::Fetch(_) => x.queued.push_back(id),
            _ => x.queued.push_front(id),
        }
        x.events.insert(id, Ev { kind, deadline: None, limit });
        self.ensure_running(v);
        self.pump_events(v);
        id
    }

    fn remove_version(&mut self, v: VerId) {
        let Some(x) = self.vers.remove(&v) else { return };
        for (event, e) in x.events {
            if matches!(e.kind, EvKind::Fetch(_)) {
                self.out.push_back(Action::Unanswered { event, sent: e.deadline.is_some() });
            }
        }
    }

    // ---- peticiones interceptadas ----

    /// La version que intercepta las peticiones del documento `c`: la que lo controla, si escucha
    /// `fetch`.
    pub fn fetch_version(&self, c: &Client) -> Option<VerId> {
        self.controller_of(c).filter(|v| self.answers_fetch(*v))
    }

    /// La version que responde a la navegacion a `url`: la activa del registro que le corresponde,
    /// si escucha `fetch`.
    pub fn navigation_version(&self, key: &Key, url: &Url) -> Option<VerId> {
        let v = self.regs.get(&self.match_reg(key, url)?)?.active?;
        self.answers_fetch(v).then_some(v)
    }

    /// Como [`Self::dispatch_fetch`] para una navegacion: aun no hay documento, solo el
    /// identificador que tendra (`resulting`).
    pub fn dispatch_navigation(&mut self, v: VerId, resulting: &str, request: Item, preload: bool) -> u64 {
        let item = [request, Item::str(""), Item::str(resulting), Item::Bool(preload)];
        self.dispatch(v, EvKind::Fetch(Arc::new(item)), None)
    }

    /// Como [`Self::dispatch_fetch`] para el script principal de un worker nuevo, que pide el
    /// documento `creator` y que sera el cliente `worker`.
    pub fn dispatch_worker(&mut self, v: VerId, creator: &Client, worker: &Client, request: Item) -> u64 {
        let id = |c| self.clients.get(c).map(|x| x.info.id.as_str()).unwrap_or_default();
        let item = [request, Item::str(id(creator)), Item::str(id(worker)), Item::Bool(false)];
        self.dispatch(v, EvKind::Fetch(Arc::new(item)), None)
    }

    /// El valor de la cabecera de precarga del registro de `v`, si la tiene activada.
    pub fn navigation_preload(&self, v: VerId) -> Option<&str> {
        let p = &self.regs.get(&self.vers.get(&v)?.reg)?.preload;
        p.enabled.then_some(p.value.as_str())
    }

    /// `registration.navigationPreload`: cambia lo que venga y contesta como queda.
    fn preload(&mut self, c: Client, key: &Key, req: u32, l: &[Item]) {
        let (enabled, value) = (l[3].bool(), op::text(&l[4]));
        let set = enabled.is_some() || value.is_some();
        let found = l[2].uint().filter(|r| self.regs.get(r).is_some_and(|x| &x.key == key && (!set || x.active.is_some())));
        let Some(reg) = found.and_then(|r| self.regs.get_mut(&r)) else {
            let m = "The registration does not have an active worker.";
            return self.send(c, op::error(req, "InvalidStateError", m));
        };
        // Un valor de cabecera (bytes, sin saltos ni nulos), sin blancos alrededor.
        if value.as_ref().is_some_and(|v| v.chars().any(|c| matches!(c, '\0' | '\r' | '\n') || u32::from(c) > 255)) {
            return self.send(c, op::error(req, "TypeError", "The navigation preload header value is not a valid HTTP header value."));
        }
        let mut new = reg.preload.clone();
        new.enabled = enabled.unwrap_or(new.enabled);
        if let Some(v) = value {
            new.value = v.trim_matches([' ', '\t']).to_string();
        }
        if new != reg.preload {
            reg.preload = new.clone();
            self.dirty.insert(key.clone());
        }
        self.send(c, op::ok(req, Item::List(vec![Item::Bool(new.enabled), Item::str(&new.value)])));
    }

    /// [`Script::info`] del script principal de `v`.
    pub fn script_info(&self, v: VerId) -> Option<&Item> {
        self.vers.get(&v)?.scripts.first()?.info.as_ref()
    }

    /// La version `v` puede responder peticiones.
    pub fn answers_fetch(&self, v: VerId) -> bool {
        self.vers.get(&v).is_some_and(|x| x.fetch && matches!(x.state, State::Activating | State::Activated))
    }

    /// La version que respondia por el documento `doc` de la pagina `page`, que ya se fue, con su
    /// identificador de cliente: por lo que aun mande con `keepalive`.
    pub fn departed(&self, page: u32, doc: u64) -> Option<(VerId, String)> {
        self.departed.iter().find(|x| x.0.page == page && x.0.doc == doc).map(|x| (x.1, x.2.clone()))
    }

    /// Como [`Self::dispatch_fetch`] para lo que pide un cliente que ya no esta.
    pub fn dispatch_departed(&mut self, v: VerId, client: &str, request: Item) -> u64 {
        let item = [request, Item::str(client), Item::str(""), Item::Bool(false)];
        self.dispatch(v, EvKind::Fetch(Arc::new(item)), None)
    }

    /// La version `v` escucha `fetch`.
    pub fn handles_fetch(&self, v: VerId) -> bool {
        self.vers.get(&v).is_some_and(|x| x.fetch)
    }

    /// Lanza `fetch` en `v` por la peticion `request` (ver [`op`]) del documento `c`; devuelve el
    /// numero del evento. Espera a que la version este activada.
    pub fn dispatch_fetch(&mut self, v: VerId, c: &Client, request: Item) -> u64 {
        let id = self.clients.get(c).map(|x| x.info.id.as_str()).unwrap_or_default();
        let item = [request, Item::str(id), Item::str(""), Item::Bool(false)];
        self.dispatch(v, EvKind::Fetch(Arc::new(item)), None)
    }

    /// El hilo que tiene entre manos el evento `fetch` `event` de `v`.
    pub fn fetch_worker(&self, v: VerId, event: u64) -> Option<Client> {
        let x = self.vers.get(&v)?;
        x.events.get(&event)?.deadline?;
        x.worker
    }

    /// Ya nadie espera el evento `fetch` `event` de `v`: si no llego a salir, no sale.
    pub fn forget_fetch(&mut self, v: VerId, event: u64) {
        if let Some(x) = self.vers.get_mut(&v)
            && x.events.get(&event).is_some_and(|e| e.deadline.is_none())
        {
            x.events.remove(&event);
            x.queued.retain(|q| *q != event);
        }
    }

    /// El hilo `worker` tiene entre manos el evento `fetch` `event`.
    pub fn fetch_in_flight(&self, worker: &Client, event: u64) -> bool {
        let found = self.version_of(worker).and_then(|v| self.vers.get(&v)?.events.get(&event));
        found.is_some_and(|e| e.deadline.is_some() && matches!(e.kind, EvKind::Fetch(_)))
    }

    /// Envia al hilo en marcha lo que espera y cabe.
    fn pump_events(&mut self, v: VerId) {
        let full = Instant::now() + self.timeouts.event;
        loop {
            let Some(x) = self.vers.get_mut(&v) else { return };
            let (Run::Running, Some(c)) = (&x.run, x.worker) else { return };
            let flying = |fetch: bool| {
                let of_kind =
                    |e: &&Ev| e.deadline.is_some() && if fetch { matches!(e.kind, EvKind::Fetch(_)) } else { matches!(e.kind, EvKind::Message { .. }) };
                x.events.values().filter(of_kind).count()
            };
            let (messages, fetches, activating) = (flying(false), flying(true), x.state == State::Activating);
            // El primero que cabe: una peticion espera a que la version este activada sin parar a
            // lo que va detras.
            let next = x.queued.iter().copied().find(|id| {
                x.events.get(id).is_some_and(|e| match e.kind {
                    EvKind::Message { .. } => messages < MAX_EVENTS_IN_FLIGHT,
                    EvKind::Fetch(_) => !activating && fetches < MAX_FETCHES_IN_FLIGHT,
                    _ => true,
                })
            });
            let Some(id) = next else { return };
            // Lo heredado no acorta la vida que el hilo ya tenga por otra cosa.
            let life = x.events.values().filter_map(|e| e.deadline).max().map_or(x.idle_until, |d| d.max(x.idle_until));
            let Some(e) = x.events.get_mut(&id) else { return };
            e.deadline = Some(e.limit.map_or(full, |l| l.max(life).min(full)));
            let it = dispatch_item(id, &e.kind);
            x.queued.retain(|q| *q != id);
            self.send(c, it);
        }
    }

    fn event_finished(&mut self, v: VerId, id: u64, ok: bool) {
        let Some(x) = self.vers.get_mut(&v) else { return };
        let Some(Ev { kind, limit, deadline }) = x.events.remove(&id) else { return };
        x.queued.retain(|q| *q != id);
        let fresh = Instant::now() + self.timeouts.idle;
        x.idle_until = x.idle_until.max(limit.map_or(fresh, |l| l.min(fresh)));
        let (reg, idle) = (x.reg, x.events.is_empty());
        match kind {
            EvKind::Message { .. } => {}
            EvKind::Fetch(_) => self.out.push_back(Action::Unanswered { event: id, sent: deadline.is_some() }),
            EvKind::Install => self.install_done(v, ok),
            EvKind::Activate => {
                if self.vers.get(&v).is_some_and(|x| x.state == State::Activating) {
                    self.set_state(v, State::Activated);
                    if let Some(k) = self.regs.get(&reg).map(|r| r.key.clone()) {
                        self.dirty.insert(k);
                    }
                }
            }
        }
        self.pump_events(v);
        if idle {
            self.released(reg);
        }
    }

    /// Los eventos pendientes de `v` fallan (su hilo se paro o no pudo ejecutar su script).
    fn fail_events(&mut self, v: VerId) {
        let ids: Vec<u64> = self.vers.get(&v).map(|x| x.events.keys().copied().collect()).unwrap_or_default();
        for id in ids {
            self.event_finished(v, id, false);
        }
    }

    fn stop(&mut self, v: VerId) {
        let Some(x) = self.vers.get_mut(&v) else { return };
        if matches!(x.run, Run::Stopped) {
            return;
        }
        x.run = Run::Stopped;
        let client = x.worker.take();
        if let Some(c) = client {
            self.subs.remove(&c);
        }
        self.out.push_back(Action::Stop { version: v, client });
    }

    /// Los clientes que cumplen `pred` ya no existen. Si uno era el hilo de una version, sus
    /// eventos fallan.
    pub fn client_gone(&mut self, pred: impl Fn(&Client) -> bool) {
        let gone = self.clients.iter().filter(|(c, x)| x.info.kind == ClientKind::Window && pred(c));
        let gone: Vec<_> = gone.filter_map(|(c, x)| self.fetch_version(c).map(|v| (*c, v, x.info.id.clone()))).collect();
        for x in gone {
            self.departed.truncate(MAX_DEPARTED - 1);
            self.departed.push_front(x);
        }
        self.subs.retain(|c, _| !pred(c));
        self.ready.retain(|r| !pred(&r.0));
        for q in self.queues.values_mut() {
            for j in q.iter_mut() {
                j.waiters.retain(|w| !pred(&w.0));
            }
        }
        let mut used: Vec<RegId> = self.clients.iter().filter(|(c, _)| pred(c)).filter_map(|(_, x)| x.controller.map(|x| x.0)).collect();
        self.clients.retain(|c, _| !pred(c));
        let gone: Vec<VerId> = self.vers.iter().filter(|(_, x)| x.worker.as_ref().is_some_and(&pred)).map(|(v, _)| *v).collect();
        for v in gone {
            self.worker_gone(v);
        }
        used.sort_unstable();
        used.dedup();
        for r in used {
            self.released(r);
        }
    }

    fn worker_gone(&mut self, v: VerId) {
        let Some(x) = self.vers.get_mut(&v) else { return };
        let starting = matches!(x.run, Run::Starting(_));
        x.run = Run::Stopped;
        if let Some(c) = x.worker.take() {
            self.subs.remove(&c);
        }
        if starting {
            return self.start_failed(v);
        }
        self.fail_events(v);
    }

    /// El navegador no pudo arrancar el hilo de `v` (tope de procesos o de hilos, scripts
    /// bloqueados).
    pub fn start_refused(&mut self, v: VerId) {
        if self.vers.get(&v).is_some_and(|x| matches!(x.run, Run::Starting(_))) {
            self.start_failed(v);
        }
    }

    /// Plazos: eventos que no terminan, arranques que no llegan y hilos sin trabajo.
    pub fn tick(&mut self, now: Instant) {
        // Solo las que tienen algo que vencer: en reposo no se reserva nada.
        let ids: Vec<VerId> = self.vers.iter().filter(|(_, x)| !matches!(x.run, Run::Stopped) || !x.events.is_empty()).map(|(&v, _)| v).collect();
        for v in ids {
            let Some(x) = self.vers.get(&v) else { continue };
            // Un evento fuera de plazo cuesta el hilo, y con el los demas eventos.
            if x.events.values().any(|e| e.deadline.is_some_and(|d| d <= now)) {
                self.stop(v);
                self.fail_events(v);
                continue;
            }
            match x.run {
                Run::Starting(t) => {
                    let limit = if matches!(x.state, State::Parsed | State::Installing) { self.timeouts.start_new } else { self.timeouts.start_installed };
                    if now.saturating_duration_since(t) >= limit {
                        self.start_failed(v);
                    }
                }
                Run::Running if x.events.is_empty() && now >= x.idle_until => self.stop(v),
                _ => {}
            }
        }
    }

    // ---- scripts del hilo ----

    /// El hilo de `v` pide el script `url` (el principal o uno importado).
    pub fn script(&self, v: VerId, url: &str) -> ScriptAnswer {
        let Some(x) = self.vers.get(&v) else { return ScriptAnswer::Refuse };
        if let Some(s) = x.scripts.iter().find(|s| s.url == url) {
            return ScriptAnswer::Stored(s.clone());
        }
        if matches!(x.state, State::Parsed | State::Installing) && x.scripts.len() < MAX_SCRIPTS {
            let via = self.regs.get(&x.reg).map_or(ViaCache::Imports, |r| r.via);
            return ScriptAnswer::Fetch { no_cache: via == ViaCache::None || self.stale(x.reg) };
        }
        ScriptAnswer::Refuse
    }

    /// La CSP de la version: la del script principal.
    pub fn csp(&self, v: VerId) -> &[String] {
        self.vers.get(&v).and_then(|x| x.scripts.first()).map_or(&[], |s| &s.csp)
    }

    pub fn set_room(&mut self, f: Room) {
        self.room = Some(f);
    }

    fn has_room(&self, key: &Key, total: usize) -> bool {
        total <= MAX_KEY_SCRIPT_BYTES && self.room.as_ref().is_none_or(|f| f(key, total))
    }

    /// Bytes de scripts guardados de una particion y origen.
    pub fn script_bytes(&self, key: &Key) -> usize {
        self.vers.values().filter(|x| self.regs.get(&x.reg).is_some_and(|r| &r.key == key)).flat_map(|x| &x.scripts).map(|s| s.body.len()).sum()
    }

    /// Guarda un script importado durante la instalacion (ya comprobado: estado y tipo MIME).
    pub fn store_script(&mut self, v: VerId, s: Script) -> bool {
        let Some(key) = self.vers.get(&v).and_then(|x| self.regs.get(&x.reg)).map(|r| &r.key) else { return false };
        if !self.has_room(key, self.script_bytes(key) + s.body.len()) {
            return false;
        }
        let Some(x) = self.vers.get_mut(&v) else { return false };
        let total: usize = x.scripts.iter().map(|s| s.body.len()).sum();
        let fits = total + s.body.len() <= MAX_VERSION_BYTES && x.scripts.len() < MAX_SCRIPTS && s.body.len() <= MAX_SCRIPT_BYTES;
        if !matches!(x.state, State::Parsed | State::Installing) || !fits || x.scripts.iter().any(|o| o.url == s.url) {
            return false;
        }
        x.scripts.push(s);
        true
    }

    /// Version cuyo hilo es `client`.
    pub fn version_of(&self, client: &Client) -> Option<VerId> {
        self.vers.iter().find(|(_, x)| x.worker.as_ref() == Some(client)).map(|(v, _)| *v)
    }

    // ---- disco y borrado ----

    /// Claves cuyos registros cambiaron desde la ultima vez, con lo que hay que guardar de cada
    /// una (vacio: borrar).
    pub fn take_dirty(&mut self) -> Vec<(Key, Vec<Item>)> {
        let keys: Vec<Key> = self.dirty.drain().collect();
        keys.into_iter().map(|k| (k.clone(), self.save(&k))).collect()
    }

    pub fn is_dirty(&self) -> bool {
        !self.dirty.is_empty()
    }

    /// Lo que se guarda de una clave: cada registro con sus versiones instaladas (en espera y
    /// activa) y sus scripts. La que se instala aun se pierde al cerrar, como en Chrome.
    fn save(&self, key: &Key) -> Vec<Item> {
        let mut ids: Vec<RegId> = self.map.iter().filter(|((k, _), _)| k == key).map(|(_, r)| *r).collect();
        ids.sort_unstable();
        let ver = |v: Option<VerId>| match v.and_then(|v| self.vers.get(&v)) {
            Some(x) => Item::List(vec![
                Item::str(x.script.as_str()),
                Item::Bool(x.module),
                n(x.state.code()),
                Item::List(x.scripts.iter().map(save_script).collect()),
                Item::Bool(x.fetch),
            ]),
            None => Item::Null,
        };
        let mut out = Vec::new();
        for r in ids {
            let Some(x) = self.regs.get(&r) else { continue };
            if x.waiting.is_none() && x.active.is_none() {
                continue;
            }
            let preload = match x.preload == Preload::default() {
                true => Item::Null,
                false => Item::List(vec![Item::Bool(x.preload.enabled), Item::str(&x.preload.value)]),
            };
            let last = x.last_check.map_or(Item::Null, Item::Num);
            out.push(Item::List(vec![Item::str(x.scope.as_str()), n(x.via.code()), last, ver(x.waiting), ver(x.active), preload]));
        }
        out
    }

    /// Carga lo guardado de una clave, antes de que llegue ninguno de sus clientes. Lo que no
    /// cuadra se descarta; lo que quedo en espera se activa, como al reabrir el navegador.
    pub fn load(&mut self, key: &Key, items: &[Item]) {
        for it in items {
            let _ = self.load_one(key, it);
        }
        let waiting: Vec<RegId> = self.regs.iter().filter(|(_, r)| &r.key == key && r.waiting.is_some()).map(|(&id, _)| id).collect();
        for r in waiting {
            self.try_activate(r);
        }
    }

    fn load_one(&mut self, key: &Key, it: &Item) -> Option<()> {
        // Lo guardado antes de `navigationPreload` tiene cinco.
        let l = it.list().filter(|l| matches!(l.len(), 5 | 6))?;
        let scope = Url::parse(&op::text(&l[0])?).ok()?;
        let via = ViaCache::from_code(l[1].u32()?)?;
        let last_check = l[2].num();
        let qk = (key.clone(), scope.as_str().to_string());
        if scope.origin().serialize() != key.1 || self.map.contains_key(&qk) || self.map.keys().filter(|(k, _)| k == key).count() >= MAX_REGISTRATIONS {
            return None;
        }
        let r = self.id();
        let parse_ver = |it: &Item, state: State| -> Option<Ver> {
            let l = it.list().filter(|l| matches!(l.len(), 4 | 5))?;
            let script = Url::parse(&op::text(&l[0])?).ok().filter(|u| u.origin().serialize() == key.1)?;
            let mut scripts = Vec::new();
            for s in l[3].list()?.iter().take(MAX_SCRIPTS) {
                let s = s.list().filter(|s| matches!(s.len(), 4 | 5))?;
                let Item::Bytes(b) = &s[2] else { return None };
                let csp = s[3].list()?.iter().map(op::text).collect::<Option<Vec<_>>>()?;
                let info = s.get(4).filter(|i| !matches!(i, Item::Null)).cloned();
                scripts.push(Script { url: op::text(&s[0])?, content_type: op::text(&s[1])?, body: Arc::new(b.clone()), csp, info });
            }
            (scripts.first()?.url == script.as_str()).then_some(())?;
            Some(Ver {
                reg: r,
                script,
                module: l[1].bool()?,
                state,
                scripts,
                skip: false,
                fetch: l.get(4).and_then(Item::bool).unwrap_or(true),
                run: Run::Stopped,
                worker: None,
                events: BTreeMap::new(),
                queued: VecDeque::new(),
                idle_until: Instant::now(),
            })
        };
        let waiting = parse_ver(&l[3], State::Installed);
        let active = parse_ver(&l[4], State::Activated);
        if waiting.is_none() && active.is_none() {
            return None;
        }
        let saved = l.get(5).and_then(Item::list).filter(|p| p.len() == 2);
        let preload = saved.and_then(|p| Some(Preload { enabled: p[0].bool()?, value: op::text(&p[1])? })).unwrap_or_default();
        let mut reg = Reg { key: key.clone(), scope, via, installing: None, waiting: None, active: None, last_check, preload };
        for (v, slot) in [(waiting, &mut reg.waiting), (active, &mut reg.active)] {
            if let Some(v) = v {
                let id = self.next + 1;
                self.next = id;
                self.vers.insert(id, v);
                *slot = Some(id);
            }
        }
        self.regs.insert(r, reg);
        self.map.insert(qk, r);
        Some(())
    }

    /// Borra los registros de las claves que cumplen `pred` (borrar datos de navegacion): sus
    /// hilos se paran y sus trabajos en curso fallan.
    pub fn clear(&mut self, pred: impl Fn(&Key) -> bool) {
        let qs: Vec<QKey> = self.queues.keys().filter(|q| pred(&q.0)).cloned().collect();
        for qk in qs {
            if let Some(q) = self.queues.remove(&qk) {
                for j in q {
                    for (c, req) in j.waiters {
                        self.send(c, op::error(req, "AbortError", "The service worker data was cleared."));
                    }
                    if let Phase::Evaluate(v) | Phase::Install { ver: v, .. } = j.phase {
                        self.stop(v);
                        self.remove_version(v);
                    }
                }
            }
        }
        // Tambien los ya quitados que aun usa alguien.
        let gone: Vec<(QKey, RegId)> =
            self.regs.iter().filter(|(_, x)| pred(&x.key)).map(|(r, x)| ((x.key.clone(), x.scope.as_str().to_string()), *r)).collect();
        for (qk, r) in gone {
            if self.map.get(&qk) == Some(&r) {
                self.map.remove(&qk);
            }
            self.dirty.insert(qk.0.clone());
            if let Some(x) = self.regs.get_mut(&r) {
                x.installing = None;
            }
            self.clear_registration(r);
        }
    }
}

fn save_script(s: &Script) -> Item {
    let csp = Item::List(s.csp.iter().map(|c| Item::str(c)).collect());
    let info = s.info.clone().unwrap_or(Item::Null);
    Item::List(vec![Item::str(&s.url), Item::str(&s.content_type), Item::Bytes(s.body.to_vec()), csp, info])
}

fn dispatch_item(id: u64, kind: &EvKind) -> Item {
    let mut l = vec![n(op::DISPATCH), n(id as f64)];
    match kind {
        EvKind::Install => l.push(Item::str("install")),
        EvKind::Activate => l.push(Item::str("activate")),
        EvKind::Message { source, data, ports } => {
            l.extend([Item::str("message"), Item::clone(source), Item::Bytes(data.to_vec())]);
            l.extend(ports.iter().map(|p| Item::clone(p)));
        }
        EvKind::Fetch(request) => {
            l.push(Item::str("fetch"));
            l.extend(request.iter().cloned());
        }
    }
    Item::List(l)
}
