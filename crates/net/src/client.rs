//! `Client`: configuracion, estado compartido (cookies, HSTS, cache, pool) e hilos acotados.

use crate::cache::HttpCache;
use crate::cookies::CookieJar;
use crate::error::NetError;
use crate::held::Keep as _;
use crate::hsts::HstsStore;
use crate::pool::{Pool, Rank};
use crate::request::Request;
use crate::response::{Event, Fetch};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Eventos que se acumulan por peticion antes de frenar al hilo de red.
pub(crate) const EVENT_QUEUE: usize = 64;
const COOKIE_FILE: &str = "cookies.bin";
const HSTS_FILE: &str = "hsts.bin";
const CACHE_DIR: &str = "cache";
const COOKIE_ENTROPY: &[u8] = b"rsmium-net-cookies-v1";
const HSTS_ENTROPY: &[u8] = b"rsmium-net-hsts-v1";
/// Intervalo minimo entre escrituras automaticas del estado.
const SAVE_INTERVAL: Duration = Duration::from_secs(10);
/// Tiempo que un hilo de trabajo ocioso espera antes de terminar.
const WORKER_IDLE: Duration = Duration::from_secs(30);

/// Proxy HTTP explicito (CONNECT para HTTPS, forma absoluta para HTTP).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proxy {
    pub host: String,
    pub port: u16,
}

/// Configuracion del cliente.
#[derive(Debug, Clone)]
pub struct Config {
    pub user_agent: String,
    /// User-Agent Client Hints. Con `Some`, las peticiones a URL confiables llevan las de baja
    /// entropia y, si el origen las pidio con `Accept-CH`, las de alta (ver `client_hints`).
    pub client_hints: Option<crate::ClientHints>,
    pub accept_language: String,
    /// Sin escrituras en disco: cookies, HSTS y cache solo en memoria.
    pub incognito: bool,
    /// Directorio del perfil (cookies, HSTS, cache). `None` = solo memoria.
    pub profile_dir: Option<PathBuf>,
    /// Hilos de trabajo maximos (cada peticion activa ocupa uno).
    pub max_workers: usize,
    /// Peticiones en cola maximas antes de rechazar nuevas.
    pub max_queued: usize,
    pub max_connections_per_host: usize,
    pub max_idle_connections: usize,
    pub idle_timeout: Duration,
    pub dns_timeout: Duration,
    pub connect_timeout: Duration,
    /// Plazo de un `preconnect` entero. Chrome no le pone uno propio (los de una conexion normal:
    /// 4 min el TCP y 30 s la negociacion TLS); aqui uno que nadie espera se deja antes.
    pub preconnect_timeout: Duration,
    /// Plazo hasta recibir la cabecera de la respuesta, y sin recibir bytes del cuerpo. Chrome no
    /// pone ninguno (comprobado: a los 35 minutos seguia esperando las dos cosas): las conexiones
    /// muertas las descubre el keepalive de TCP (ver `connect`), y estos plazos, largos, quedan
    /// para un servidor vivo que no contesta nunca.
    pub response_timeout: Duration,
    pub read_timeout: Duration,
    /// Plazo total por defecto de una peticion. Sin el, como Chrome: una descarga lenta, parada
    /// o en cola no se corta por llevar mucho.
    pub total_timeout: Option<Duration>,
    /// Plazo del intento de subir a HTTPS una URL `http:` (HTTPS primero): conexion,
    /// negociacion TLS y cabecera de la respuesta. Solo se aplica a ese intento; las
    /// conexiones normales siguen con sus plazos.
    pub https_upgrade_timeout: Duration,
    /// Bytes recibidos por todos los WebSocket del cliente que se guardan a la vez (mensajes a
    /// medias y sin entregar): pasado, deja de leer el que tenga sin entregar y falla el que este
    /// a medias de mas de 1 MiB.
    pub max_ws_held: usize,
    /// Bytes maximos de un cuerpo ya descomprimido.
    pub max_body_bytes: u64,
    pub memory_cache_bytes: usize,
    pub disk_cache_bytes: u64,
    pub block_third_party_cookies: bool,
    /// Las cookies de sesion se guardan y vuelven en el siguiente arranque («continuar donde lo
    /// dejaste»). En incognito no se guarda nada.
    pub keep_session_cookies: bool,
    pub proxy: Option<Proxy>,
    /// Experimental, apagado: TLS 1.3 con el cliente propio (`rsm-tls`) en lugar de Schannel, que
    /// queda solo para los servidores de TLS 1.2. No lo activa nada del navegador todavia.
    pub own_tls13: bool,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            user_agent: crate::policy::default_user_agent(),
            client_hints: None,
            accept_language: "en-US,en;q=0.9".into(),
            incognito: false,
            profile_dir: None,
            // Una peticion que espera ocupa su hilo mientras el servidor quiera: tantos como
            // conexiones abre Chrome.
            max_workers: 256,
            max_queued: 4096,
            max_connections_per_host: 6,
            max_idle_connections: 64,
            idle_timeout: Duration::from_secs(90),
            dns_timeout: Duration::from_secs(15),
            connect_timeout: Duration::from_secs(30),
            preconnect_timeout: Duration::from_secs(10),
            response_timeout: Duration::from_secs(60 * 60),
            read_timeout: Duration::from_secs(60 * 60),
            total_timeout: None,
            https_upgrade_timeout: Duration::from_secs(3),
            max_ws_held: 512 << 20,
            max_body_bytes: 1 << 30,
            memory_cache_bytes: 32 << 20,
            disk_cache_bytes: 256 << 20,
            block_third_party_cookies: true,
            keep_session_cookies: false,
            proxy: None,
            own_tls13: false,
        }
    }
}

type Job = Box<dyn FnOnce() + Send>;

/// `preconnect` en curso como mucho por cliente.
const MAX_PRECONNECTS_IN_FLIGHT: usize = 6;
/// Hilos de peticiones que han de quedar libres para que se haga un `preconnect`.
const PRECONNECT_HEADROOM: usize = 4;

/// Un sitio de los `preconnect` en curso; soltarlo lo deja libre.
struct Slot(Arc<AtomicUsize>);

impl Slot {
    fn take(used: &Arc<AtomicUsize>) -> Option<Slot> {
        used.try_update(Ordering::AcqRel, Ordering::Acquire, |n| (n < MAX_PRECONNECTS_IN_FLIGHT).then(|| n + 1)).ok()?;
        Some(Slot(used.clone()))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Un [`Client::preconnect`]. Soltarlo lo corta si sigue en curso; la conexion ya lista se queda.
#[must_use = "soltarlo corta el preconnect"]
pub struct Preconnect {
    abort: Arc<Abort>,
    done: mpsc::Receiver<()>,
}

impl Preconnect {
    /// Ya acabo, bien o mal, o no llego a empezar.
    pub fn is_done(&self) -> bool {
        matches!(self.done.try_recv(), Err(mpsc::TryRecvError::Disconnected))
    }

    /// Espera a que acabe, `limit` como mucho; si acabo.
    pub fn wait(&self, limit: Duration) -> bool {
        matches!(self.done.recv_timeout(limit), Err(mpsc::RecvTimeoutError::Disconnected))
    }

    /// Corta lo que este haciendo.
    pub fn cancel(&self) {
        self.abort.cancel();
    }
}

impl Drop for Preconnect {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Como cortar desde fuera un `preconnect` o el envio de un cuerpo grande: la marca que se mira
/// entre pasos, y el socket, que hay que cerrar para que una negociacion o una escritura a la
/// espera termine.
#[derive(Default)]
pub(crate) struct Abort {
    pub cancel: Arc<AtomicBool>,
    socket: Mutex<Option<std::net::TcpStream>>,
}

impl Abort {
    fn socket(&self) -> std::sync::MutexGuard<'_, Option<std::net::TcpStream>> {
        match self.socket.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        if let Some(s) = self.socket().take() {
            rsm_sys::net::abort(&s);
        }
    }

    /// `s` es desde ahora el socket que cerrar si se corta.
    pub(crate) fn watch(&self, s: &std::net::TcpStream) {
        *self.socket() = s.try_clone().ok();
        if self.cancel.load(Ordering::SeqCst) {
            self.cancel();
        }
    }

    /// La conexion esta lista: cortar ya no la toca. Falso si ya se habia cortado.
    pub(crate) fn release(&self) -> bool {
        *self.socket() = None;
        !self.cancel.load(Ordering::SeqCst)
    }
}

/// Hilos que un grupo (una pestana) tiene siempre a mano aunque los demas hayan llenado su parte.
const GROUP_MIN: usize = 6;

struct Queued {
    /// Turno: entre lo que puede empezar, primero el menor.
    rank: Rank,
    /// `None`: lo que no es un subrecurso de nadie (documentos, descargas), sin tope propio.
    group: Option<u64>,
    cancel: Arc<AtomicBool>,
    job: Job,
}

#[derive(Default)]
struct Jobs {
    queue: VecDeque<Queued>,
    /// Trabajos en curso de cada grupo, y su suma.
    groups: HashMap<u64, usize>,
    grouped: usize,
}

struct Executor {
    jobs: Mutex<Jobs>,
    cv: Condvar,
    threads: AtomicUsize,
    idle: AtomicUsize,
    max: usize,
    max_queued: usize,
    shutdown: AtomicBool,
}

impl Executor {
    fn new(max: usize, max_queued: usize) -> Executor {
        let (jobs, cv, threads, idle) = (Mutex::default(), Condvar::new(), AtomicUsize::new(0), AtomicUsize::new(0));
        Executor { jobs, cv, threads, idle, max: max.max(1), max_queued: max_queued.max(1), shutdown: AtomicBool::new(false) }
    }

    fn lock(&self) -> MutexGuard<'_, Jobs> {
        self.jobs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Si un trabajo de `group` puede empezar ya. Un grupo no pasa de la mitad de los hilos; entre
    /// todos dejan uno de cada dieciseis para lo que no es de ninguno (los documentos), y el
    /// ultimo octavo antes de eso es para los que aun tienen pocos ([`GROUP_MIN`]).
    fn may_run(&self, jobs: &Jobs, group: Option<u64>) -> bool {
        let Some(group) = group else { return true };
        let running = jobs.groups.get(&group).copied().unwrap_or(0);
        let all = self.max - self.max / 16;
        running < (self.max / 2).max(1) && jobs.grouped < all && (running < GROUP_MIN || jobs.grouped < all - self.max / 8)
    }

    /// Lo ya cancelado sale sin esperar turno: acaba enseguida.
    fn ready(&self, jobs: &Jobs, q: &Queued) -> bool {
        q.cancel.load(Ordering::Acquire) || self.may_run(jobs, q.group)
    }

    /// Lo que corre mas lo que ya podria correr no deja [`PRECONNECT_HEADROOM`] hilos libres (o
    /// todos, si hay menos).
    fn crowded(&self) -> bool {
        let jobs = self.lock();
        let queued = jobs.queue.iter().filter(|q| self.ready(&jobs, q)).count();
        let busy = self.threads.load(Ordering::Acquire).saturating_sub(self.idle.load(Ordering::Acquire));
        busy + queued + PRECONNECT_HEADROOM.min(self.max) > self.max
    }

    fn submit(self: &Arc<Executor>, q: Queued) -> Result<(), Queued> {
        let mut jobs = self.lock();
        if jobs.queue.len() >= self.max_queued {
            return Err(q);
        }
        let ready = self.ready(&jobs, &q);
        jobs.queue.push_back(q);
        let spawn = ready && self.idle.load(Ordering::Acquire) < jobs.queue.len() && self.threads.load(Ordering::Acquire) < self.max;
        drop(jobs);
        if spawn {
            self.threads.fetch_add(1, Ordering::AcqRel);
            let me = self.clone();
            if std::thread::Builder::new().name("rsm-net".into()).spawn(move || me.work()).is_err() {
                self.threads.fetch_sub(1, Ordering::AcqRel);
            }
        }
        self.cv.notify_one();
        Ok(())
    }

    fn work(self: Arc<Executor>) {
        loop {
            let next = {
                let mut jobs = self.lock();
                loop {
                    if let Some(i) = jobs.queue.iter().enumerate().filter(|(_, q)| self.ready(&jobs, q)).min_by_key(|(_, q)| q.rank).map(|(i, _)| i)
                        && let Some(q) = jobs.queue.remove(i)
                    {
                        if let Some(g) = q.group {
                            *jobs.groups.entry(g).or_default() += 1;
                            jobs.grouped += 1;
                        }
                        // Puede que quede mas por hacer y alguien sin saberlo.
                        if !jobs.queue.is_empty() {
                            self.cv.notify_one();
                        }
                        break Some(q);
                    }
                    if self.shutdown.load(Ordering::Acquire) {
                        break None;
                    }
                    self.idle.fetch_add(1, Ordering::AcqRel);
                    let (g, to) = match self.cv.wait_timeout(jobs, WORKER_IDLE) {
                        Ok(r) => r,
                        Err(p) => p.into_inner(),
                    };
                    self.idle.fetch_sub(1, Ordering::AcqRel);
                    jobs = g;
                    if to.timed_out() && jobs.queue.is_empty() {
                        break None;
                    }
                }
            };
            let Some(q) = next else {
                self.threads.fetch_sub(1, Ordering::AcqRel);
                return;
            };
            // Tambien si entra en panico: las cuentas bajan y el hilo sigue con lo que espere.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(q.job));
            if let Some(g) = q.group {
                let mut jobs = self.lock();
                jobs.grouped -= 1;
                if let Some(n) = jobs.groups.get_mut(&g) {
                    *n -= 1;
                    if *n == 0 {
                        jobs.groups.remove(&g);
                    }
                }
            }
        }
    }
}

pub(crate) struct Inner {
    /// Cuantas peticiones se han pedido: su orden en las colas.
    order: AtomicU64,
    pub config: Config,
    pub cookies: CookieJar,
    pub hsts: HstsStore,
    pub cache: HttpCache,
    pub pool: Arc<Pool>,
    pub ws_held: Arc<AtomicUsize>,
    exec: Arc<Executor>,
    /// `preconnect` en curso.
    preconnects: Arc<AtomicUsize>,
    /// Hosts para los que el integrador autorizo HTTP sin cifrar.
    pub http_allowed: Mutex<HashSet<String>>,
    /// Origenes iniciadores autorizados a pedir a la red local.
    pub local_allowed: Mutex<HashSet<String>>,
    pub preflight: Mutex<Vec<PreflightEntry>>,
    /// Client Hints de alta entropia que pidio cada origen con `Accept-CH`.
    pub accept_ch: crate::client_hints::AcceptCh,
    last_save: Mutex<Instant>,
    persist_dir: Option<PathBuf>,
    /// La ultima escritura de cookies o HSTS no se pudo.
    unsaved: AtomicBool,
    /// Las reglas de cookies del usuario aun no se saben (ver [`Client::hold_cookies`]).
    rules_unknown: AtomicBool,
    /// Lo guardado al lado de las cookies y de HSTS que no se puede leer: no se escribe encima.
    blocked: [bool; 2],
}

/// Resultado de un preflight guardado.
pub(crate) struct PreflightEntry {
    pub key: String,
    pub method: String,
    pub headers: Vec<String>,
    pub expires: i64,
}

/// Entradas maximas de la cache de preflight.
pub(crate) const MAX_PREFLIGHT_ENTRIES: usize = 1024;

impl Inner {
    pub(crate) fn maybe_persist(&self) {
        if self.persist_dir.is_none() {
            return;
        }
        let due = {
            let mut g = match self.last_save.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if g.elapsed() >= SAVE_INTERVAL {
                *g = Instant::now();
                true
            } else {
                false
            }
        };
        if due {
            let _ = self.persist();
        }
    }

    /// Guarda cookies y HSTS si cambiaron. Lo que no se pueda escribir sigue pendiente, y lo que
    /// estaba sin leer se vuelve a intentar.
    fn persist(&self) -> Result<(), NetError> {
        let Some(dir) = &self.persist_dir else { return Ok(()) };
        self.settle(false);
        let rules_unknown = self.rules_unknown.load(Ordering::Relaxed);
        let cookies = crate::held::persist(&self.cookies, &dir.join(COOKIE_FILE), COOKIE_ENTROPY, self.blocked[0], rules_unknown);
        let hsts = crate::held::persist(&self.hsts, &dir.join(HSTS_FILE), HSTS_ENTROPY, self.blocked[1], false);
        let result = cookies.and(hsts);
        let held = self.cookies.gone().is_some() || self.hsts.gone().is_some();
        self.unsaved.store(result.is_err() || held, Ordering::Relaxed);
        result
    }

    /// Lo que se pueda hacer con lo retenido; `patient`: esperando a quien tenga el archivo.
    fn settle(&self, patient: bool) {
        let Some(dir) = &self.persist_dir else { return };
        let rules_unknown = self.rules_unknown.load(Ordering::Relaxed);
        crate::held::settle(&self.cookies, &dir.join(COOKIE_FILE), COOKIE_ENTROPY, patient, rules_unknown);
        crate::held::settle(&self.hsts, &dir.join(HSTS_FILE), HSTS_ENTROPY, patient, false);
    }

    pub(crate) fn is_http_allowed(&self, host: &str) -> bool {
        match self.http_allowed.lock() {
            Ok(g) => g.contains(host),
            Err(p) => p.into_inner().contains(host),
        }
    }

    pub(crate) fn is_local_allowed(&self, origin: &str) -> bool {
        match self.local_allowed.lock() {
            Ok(g) => g.contains(origin),
            Err(p) => p.into_inner().contains(origin),
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let _ = self.persist();
        self.exec.shutdown.store(true, Ordering::Release);
        self.exec.cv.notify_all();
        self.pool.clear_idle();
    }
}

/// Cliente de red. Barato de clonar y compartible entre hilos.
#[derive(Clone)]
pub struct Client {
    pub(crate) inner: Arc<Inner>,
}

impl Client {
    /// Crea el cliente. Con perfil (y sin incognito) carga cookies y HSTS cifrados y abre la cache de disco.
    pub fn new(config: Config) -> Result<Client, NetError> {
        let persist_dir = if config.incognito { None } else { config.profile_dir.clone() };
        let mut cache_dir = None;
        if let Some(dir) = &persist_dir {
            std::fs::create_dir_all(dir).map_err(|e| NetError::Io(e.kind()))?;
            let c = dir.join(CACHE_DIR);
            if config.disk_cache_bytes > 0 && std::fs::create_dir_all(&c).is_ok() {
                cache_dir = Some(c);
            }
        }
        let cookies = CookieJar::new(config.block_third_party_cookies);
        cookies.set_keep_session(config.keep_session_cookies);
        let hsts = HstsStore::new();
        let mut blocked = [false; 2];
        if let Some(dir) = &persist_dir {
            // Lo que no se puede leer no impide arrancar, pero tampoco se pisa (ver `held`).
            blocked[0] = crate::held::open(&cookies, &dir.join(COOKIE_FILE), COOKIE_ENTROPY);
            blocked[1] = crate::held::open(&hsts, &dir.join(HSTS_FILE), HSTS_ENTROPY);
        }
        let held = cookies.gone().is_some() || hsts.gone().is_some();
        let cache = HttpCache::new(config.memory_cache_bytes, if cache_dir.is_some() { config.disk_cache_bytes } else { 0 }, cache_dir);
        let pool = Pool::new(config.max_connections_per_host, config.max_idle_connections, config.idle_timeout);
        let exec = Arc::new(Executor::new(config.max_workers, config.max_queued));
        Ok(Client {
            inner: Arc::new(Inner {
                order: AtomicU64::new(0),
                config,
                cookies,
                hsts,
                cache,
                pool,
                ws_held: Default::default(),
                exec,
                preconnects: Arc::default(),
                http_allowed: Mutex::new(HashSet::new()),
                local_allowed: Mutex::new(HashSet::new()),
                preflight: Mutex::new(Vec::new()),
                accept_ch: Default::default(),
                last_save: Mutex::new(Instant::now()),
                persist_dir,
                unsaved: AtomicBool::new(held),
                rules_unknown: AtomicBool::new(false),
                blocked,
            }),
        })
    }

    /// Lanza una peticion. Los eventos llegan por el `Fetch` devuelto; soltarlo la cancela.
    pub fn fetch(&self, request: Request) -> Fetch {
        self.submit(None, request)
    }

    /// Lo que el navegador pone a `request` y un service worker ve en `event.request.headers`, como
    /// en Chrome: `accept`, las pistas de baja entropia, `upgrade-insecure-requests` y
    /// `user-agent`. Lo de la red (`host`, `referer`, `sec-fetch-*`, codificaciones) y las cookies
    /// no se ven.
    pub fn visible_headers(&self, request: &Request) -> Vec<(String, String)> {
        let cfg = &self.inner.config;
        let mut h = crate::headers::Headers::new();
        if let Some(ch) = cfg.client_hints.as_ref().filter(|_| crate::policy::is_trustworthy(&request.url)) {
            crate::client_hints::append(&mut h, ch, 0);
        }
        if request.destination.is_navigation() {
            h.append("upgrade-insecure-requests", "1");
        }
        h.append("user-agent", &cfg.user_agent);
        h.append("accept", crate::policy::default_accept(request.destination));
        h.iter().filter(|(n, _)| !request.headers.contains(n)).map(|(n, v)| (n.to_string(), v.to_string())).collect()
    }

    /// Como [`Client::fetch`], para los subrecursos de `group` (una pestana): no pasan de la mitad
    /// de los hilos, y entre todos los grupos dejan libres los de los documentos. Lo que no cabe
    /// espera sin haberse enviado.
    pub fn fetch_for(&self, group: u64, request: Request) -> Fetch {
        self.submit(Some(group), request)
    }

    fn submit(&self, group: Option<u64>, request: Request) -> Fetch {
        let (tx, rx) = mpsc::sync_channel(EVENT_QUEUE);
        let abort = Arc::new(Abort::default());
        let cancel = abort.cancel.clone();
        let inner = self.inner.clone();
        let (c2, a2) = (cancel.clone(), abort.clone());
        let tx2 = tx.clone();
        let rank = (request.urgency(), self.inner.order.fetch_add(1, Ordering::Relaxed));
        let job: Job = Box::new(move || crate::fetch::run(inner, request, rank, tx2, c2, a2));
        if self.inner.exec.submit(Queued { rank, group, cancel: cancel.clone(), job }).is_err() {
            let _ = tx.try_send(Event::Error(NetError::TooLarge("cola de peticiones")));
        }
        Fetch { rx, cancel, finished: false, source: None, abort: Some(abort) }
    }

    /// Deja lista la conexion que usaria `request` (resuelve, conecta y negocia TLS) sin enviar
    /// ninguna peticion; con `dns_only`, solo resuelve el nombre. Valen las reglas de una peticion:
    /// puertos prohibidos, HSTS y HTTPS primero, contenido mixto, red local y particion. Un fallo no
    /// se anuncia (lo dira la peticion de verdad). Soltar lo devuelto lo corta si no habia acabado.
    ///
    /// Va en un hilo propio, nunca en los de las peticiones, y no se encola: no se hace si ya hay
    /// [`MAX_PRECONNECTS_IN_FLIGHT`] en curso o los hilos de las peticiones estan casi todos
    /// ocupados.
    pub fn preconnect(&self, request: Request, dns_only: bool) -> Preconnect {
        let (tx, done) = mpsc::channel();
        let abort = Arc::new(Abort::default());
        let preconnect = Preconnect { abort: abort.clone(), done };
        if self.inner.exec.crowded() {
            return preconnect;
        }
        let Some(slot) = Slot::take(&self.inner.preconnects) else { return preconnect };
        let inner = self.inner.clone();
        // Si el hilo no arranca, la conexion la abrira la peticion.
        let _ = std::thread::Builder::new().name("rsm-preconnect".into()).spawn(move || {
            crate::fetch::preconnect(inner, request, dns_only, abort);
            drop(slot);
            drop(tx);
        });
        preconnect
    }

    /// El integrador autoriza HTTP sin cifrar para `host` (tras avisar al usuario).
    pub fn allow_http(&self, host: &str) {
        if let Ok(mut g) = self.inner.http_allowed.lock() {
            g.insert(host.to_ascii_lowercase());
        }
    }

    /// Una navegacion a `url` se pediria hoy tal cual: ni HSTS ni HTTPS primero la cambian.
    pub fn loads_as_is(&self, url: &rsm_url::Url) -> bool {
        let host = url.host_str().unwrap_or("").to_ascii_lowercase();
        url.scheme() != "http" || !self.inner.hsts.is_known(&host) && (self.inner.is_http_allowed(&host) || crate::fetch::is_https_first_exempt(&host))
    }

    /// Retira la autorizacion de HTTP para `host`.
    pub fn revoke_http(&self, host: &str) {
        if let Ok(mut g) = self.inner.http_allowed.lock() {
            g.remove(&host.to_ascii_lowercase());
        }
    }

    /// El integrador autoriza a `initiator` a pedir recursos de la red local.
    pub fn allow_local_network(&self, initiator: &rsm_url::Origin) {
        if let Ok(mut g) = self.inner.local_allowed.lock() {
            g.insert(initiator.serialize());
        }
    }

    pub fn cookies(&self) -> &CookieJar {
        &self.inner.cookies
    }

    pub fn hsts(&self) -> &HstsStore {
        &self.inner.hsts
    }

    /// Olvida las preferencias de Client Hints (`Accept-CH`) de los origenes del filtro. Van con
    /// las cookies y los datos de sitios.
    pub fn clear_client_hints(&self, filter: &crate::ClearFilter) -> usize {
        self.inner.accept_ch.clear_matching(filter)
    }

    /// Borra las cookies y las preferencias de Client Hints de los sitios que no pasan a la
    /// siguiente sesion (ver [`crate::cookies::CookieJar::clears_on_exit`]).
    pub fn clear_on_exit(&self) {
        let jar = self.cookies();
        jar.clear_on_exit();
        self.inner.accept_ch.forget_hosts(|host| jar.clears_on_exit(host));
    }

    pub fn cache(&self) -> &HttpCache {
        &self.inner.cache
    }

    pub fn config(&self) -> &Config {
        &self.inner.config
    }

    /// Cierra las conexiones en reposo (p. ej. al cambiar de red).
    pub fn close_idle_connections(&self) {
        self.inner.pool.clear_idle();
    }

    /// Guarda ya cookies y HSTS en el perfil (no hace nada en incognito).
    pub fn flush(&self) -> Result<(), NetError> {
        self.inner.persist()
    }

    /// Para llamar de vez en cuando: reintenta lo que no se pudo escribir o borrar.
    pub fn retry_pending(&self) {
        if self.inner.unsaved.load(Ordering::Relaxed) {
            let _ = self.inner.persist();
        }
        self.inner.cache.retry_erase();
    }

    /// Las reglas del usuario sobre cookies no se saben (sus ajustes no se han podido leer): lo
    /// guardado se usa, y lo que se borre se cumple, pero no se escribe encima.
    pub fn hold_cookies(&self) {
        if self.inner.persist_dir.is_some() {
            self.inner.rules_unknown.store(true, Ordering::Relaxed);
            self.inner.cookies.hold();
            self.inner.unsaved.store(true, Ordering::Relaxed);
        }
    }

    /// Las reglas ya estan puestas.
    pub fn release_cookies(&self) {
        self.inner.rules_unknown.store(false, Ordering::Relaxed);
        let _ = self.inner.persist();
    }

    /// Al cerrar: guarda, insistiendo un momento si no se puede, y lo dice si no lo consigue.
    pub fn close(&self) -> Result<(), NetError> {
        self.inner.settle(true);
        let mut result = self.inner.persist();
        for _ in 0..4 {
            if result.is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            result = self.inner.persist();
        }
        self.inner.cache.retry_erase_now();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Como Chrome: ninguna peticion se corta por llevar mucho, y esperar la cabecera o el cuerpo
    /// solo tiene el plazo que suelta las conexiones muertas.
    #[test]
    fn default_timeouts_do_not_cut_a_stalled_request() {
        let c = Config::default();
        assert_eq!(c.total_timeout, None);
        assert!(c.response_timeout >= Duration::from_secs(3600) && c.read_timeout >= Duration::from_secs(3600));
    }

    /// Con la unica conexion del host ocupada, lo que espera sale segun lo que la pagina dice de su
    /// urgencia: la imagen `fetchpriority=high` antes que el script `async` pedido antes que ella.
    #[test]
    fn with_the_connections_full_the_page_hint_decides_what_goes_first() {
        use crate::{Destination, Priority};
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen_tx, seen) = mpsc::channel::<String>();
        let (release, gate) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let (mut buf, mut chunk) = (Vec::new(), [0u8; 1024]);
            loop {
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let path = String::from_utf8_lossy(&buf).split_whitespace().nth(1).unwrap_or_default().to_string();
                buf.clear();
                let held = path == "/held";
                if seen_tx.send(path).is_err() || held && gate.recv().is_err() {
                    return;
                }
                if s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").is_err() {
                    return;
                }
            }
        });
        let client = Client::new(Config { max_connections_per_host: 1, ..Config::default() }).unwrap();
        client.allow_http("127.0.0.1");
        let get = |path: &str, destination, priority| {
            let url = rsm_url::Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap();
            client.fetch(Request { destination, priority, ..Request::get(url) })
        };
        // Los plazos solo evitan que la prueba se cuelgue.
        let limit = Duration::from_secs(60);
        let held = get("/held", Destination::Script, Priority::Auto);
        assert_eq!(seen.recv_timeout(limit).as_deref(), Ok("/held"));
        let script = get("/async.js", Destination::Script, Priority::Low);
        let image = get("/high.png", Destination::Image, Priority::High);
        let end = std::time::Instant::now() + limit;
        while client.inner.pool.waiting() < 2 {
            assert!(std::time::Instant::now() < end, "las dos peticiones no llegan a la cola");
            std::thread::yield_now();
        }
        release.send(()).unwrap();
        assert_eq!(seen.recv_timeout(limit).as_deref(), Ok("/high.png"));
        assert_eq!(seen.recv_timeout(limit).as_deref(), Ok("/async.js"));
        for f in [held, script, image] {
            f.collect().unwrap();
        }
    }

    /// Un trabajo que entra en panico devuelve su sitio: el siguiente de su grupo corre.
    #[test]
    fn a_job_that_panics_gives_its_place_back() {
        // Dos hilos: un grupo solo puede usar uno.
        let exec = Arc::new(Executor::new(2, 8));
        let (tx, rx) = mpsc::channel();
        let queued = |job: Job| Queued { rank: (0, 0), group: Some(1), cancel: Arc::default(), job };
        assert!(exec.submit(queued(Box::new(|| panic!("trabajo roto")))).is_ok());
        assert!(exec.submit(queued(Box::new(move || tx.send(()).unwrap()))).is_ok());
        // El plazo solo evita que la prueba se cuelgue.
        assert!(rx.recv_timeout(Duration::from_secs(60)).is_ok(), "el grupo se quedo sin sitio");
        exec.shutdown.store(true, Ordering::Release);
        exec.cv.notify_all();
    }

    /// Con su pestana llena, lo que espera sale por urgencia y, a igual urgencia, por orden.
    #[test]
    fn queued_jobs_start_by_turn() {
        // Dos hilos: un grupo solo puede usar uno.
        let exec = Arc::new(Executor::new(2, 8));
        let (tx, rx) = mpsc::channel();
        let (go, gate) = mpsc::channel::<()>();
        let submit = |rank: Rank, job: Job| assert!(exec.submit(Queued { rank, group: Some(1), cancel: Arc::default(), job }).is_ok());
        submit((0, 0), Box::new(move || gate.recv().unwrap()));
        for rank in [(5, 1), (5, 2), (1, 3), (0, 4)] {
            let tx = tx.clone();
            submit(rank, Box::new(move || tx.send(rank).unwrap()));
        }
        go.send(()).unwrap();
        // El plazo solo evita que la prueba se cuelgue.
        let got: Vec<_> = (0..4).map_while(|_| rx.recv_timeout(Duration::from_secs(60)).ok()).collect();
        assert_eq!(got, [(0, 4), (1, 3), (5, 1), (5, 2)]);
        exec.shutdown.store(true, Ordering::Release);
        exec.cv.notify_all();
    }
}

#[cfg(all(test, windows))]
mod disk_tests {
    use super::*;
    use crate::cookies::{CookieContext, SameSiteContext};
    use rsm_url::{Site, Url};
    use std::os::windows::fs::OpenOptionsExt;

    /// Como lo tiene un programa que no deja sustituirlo: se comparte leer y escribir, no borrar.
    fn hold(path: &std::path::Path) -> std::fs::File {
        std::fs::OpenOptions::new().read(true).share_mode(1 | 2).open(path).unwrap()
    }

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rsm-net-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn open(d: &std::path::Path) -> Client {
        Client::new(Config { profile_dir: Some(d.to_path_buf()), ..Config::default() }).unwrap()
    }

    fn fill(c: &Client) {
        let url = Url::parse("https://a.example/").unwrap();
        let top = Site::from_url(&url);
        let ctx = CookieContext { url: &url, top_level_site: &top, same_site: SameSiteContext::SameSite, http_api: true, storage_access: false };
        assert!(c.cookies().set_from_script(&ctx, "sid=1; max-age=3600; Secure"));
        c.hsts().observe("a.example", "max-age=3600");
    }

    #[test]
    fn lo_borrado_no_vuelve_aunque_el_archivo_no_se_deje_sustituir() {
        let d = folder("tomado");
        let c = open(&d);
        fill(&c);
        c.flush().unwrap();
        let held = [hold(&d.join(COOKIE_FILE)), hold(&d.join(HSTS_FILE))];
        c.cookies().clear();
        c.hsts().clear();
        let _ = c.flush();
        drop(c);
        // Con los archivos aun tomados.
        let c = open(&d);
        assert_eq!(c.cookies().len(), 0, "vuelven las cookies");
        assert!(!c.hsts().is_known("a.example"), "vuelve HSTS");
        drop(c);
        drop(held);
        let c = open(&d);
        assert_eq!((c.cookies().len(), c.hsts().is_known("a.example")), (0, false));
        drop(c);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn en_incognito_no_se_crea_nada() {
        let d = folder("incognito");
        let c = Client::new(Config { incognito: true, profile_dir: Some(d.clone()), ..Config::default() }).unwrap();
        fill(&c);
        c.flush().unwrap();
        c.retry_pending();
        c.close().unwrap();
        c.cache().clear();
        drop(c);
        assert!(!d.exists(), "incognito escribe en disco");
    }

    /// Lo que no se pudo escribir (ni en su sitio ni aparte) se reintenta: tambien HSTS cuando las
    /// cookies si se escribieron.
    #[test]
    fn lo_que_no_se_pudo_escribir_se_vuelve_a_intentar() {
        let d = folder("reintento");
        let c = open(&d);
        fill(&c);
        // Una carpeta donde va el archivo de HSTS y donde iria aparte.
        let blocked = [d.join(HSTS_FILE), d.join(format!("{HSTS_FILE}.nuevo"))];
        for b in &blocked {
            std::fs::create_dir_all(b.join("ocupado")).unwrap();
        }
        assert!(c.flush().is_err());
        for b in &blocked {
            std::fs::remove_dir_all(b).unwrap();
        }
        c.flush().unwrap();
        drop(c);
        let c = open(&d);
        assert_eq!((c.cookies().len(), c.hsts().is_known("a.example")), (1, true));
        drop(c);
        let _ = std::fs::remove_dir_all(&d);
    }
}
