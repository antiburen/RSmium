//! Adaptador entre el proceso renderer y `rsm-engine`: traduce los tipos del protocolo a los
//! del motor y los servicios del motor a mensajes para el navegador.
//!
//! El motor no conoce `rsm-protocol`. Aqui viven tambien los servicios que los scripts
//! necesitan con respuesta inmediata ([`Services`]):
//!
//! - **Cookies**: `document.cookie` lee una copia que vale hasta que el navegador avisa de que pudo
//!   cambiar; entonces la lectura le pregunta y espera ([`crate::jar`]).
//! - **`localStorage`**: copia del area del origen, enviada con el documento y comun a los
//!   documentos del proceso ([`crate::area`]). Las escrituras se aplican a ella con la misma cuota
//!   que el navegador y se le envian; no hay evento `storage`.
//! - **`sessionStorage`**: el del documento superior lo guarda el navegador por pestana (llega en
//!   su `ScriptContext` y cada escritura vuelve), y asi sigue al cambiar de sitio y de proceso; el
//!   de los marcos vive solo en este proceso.
//! - **Aleatoriedad y resumenes**: CNG dentro del propio renderer. `bcrypt.dll` ya esta
//!   cargada antes de entrar en el sandbox (la usa la comprobacion de `integrity`).
//! - Los mensajes que provocan los scripts salen a un ritmo acotado ([`OUT_RATE`]): el
//!   navegador expulsa a los renderers que lo inundan, y una pagina legitima que escribe mil
//!   claves seguidas no debe parecerlo.
//! - El navegador atiende los mensajes en el orden en que llegan y la red lee sus cookies al
//!   empezar cada peticion: una escritura con cupo sale en el mismo momento de hacerla
//!   ([`EngineInit::wire`]), y las que esperan turno, antes que cualquier peticion o navegacion
//!   posterior de su documento ([`Services::write_ahead`]).

use super::engine::{EngineHost, EngineInit, Environment, FetchRequest, NavigationRequest, PageEngine, ScriptContext};
use crate::area;
use crate::jar::{self, Jar, is_partitioned};
use crate::translate::{incoming_ref, input, media_update, window_ref};
use rsm_engine::Page;
use rsm_engine::host as e;
use rsm_gfx::IRect;
use rsm_protocol as p;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Heap de JavaScript por pagina. Al llenarse, el script recibe un error y la pagina sigue.
const JS_HEAP: usize = 384 << 20;
/// Tiempo maximo de una tarea de script. Es mayor que el plazo con el que el navegador da
/// la pagina por colgada: el usuario ve antes el aviso y puede esperar o cerrarla.
const JS_TASK_TIME: Duration = Duration::from_secs(20);
/// Cuota de un area de almacenamiento: la misma que aplica el navegador.
const STORAGE_QUOTA: usize = 5 << 20;
/// Mensajes de cookies y almacenamiento por segundo, y cuantos se guardan en espera.
const OUT_RATE: f64 = 400.0;
const OUT_BURST: f64 = 800.0;
const OUT_QUEUE: usize = 100_000;
/// Escrituras que pueden salir por delante del ritmo para no quedar detras de una peticion, y
/// las que salen ante cada una aunque esa deuda este agotada.
const OUT_DEBT: f64 = 4.0 * OUT_BURST;
const OUT_AHEAD: f64 = 16.0;

pub fn create(init: EngineInit) -> Box<dyn PageEngine> {
    Box::new(build(init))
}

/// Como [`create`], con medios que se reproducen sin gesto del usuario.
pub fn create_with_autoplay(init: EngineInit) -> Box<dyn PageEngine> {
    let mut engine = build(init);
    engine.page.allow_autoplay();
    Box::new(engine)
}

fn build(init: EngineInit) -> Engine {
    let options = e::PageOptions {
        fonts: init.fonts,
        width: init.width,
        height: init.height,
        scale: init.scale,
        zoom: init.zoom,
        visible: init.visible,
        dark: init.scheme == p::ColorScheme::Dark,
        reduced_motion: init.environment.reduced_motion,
        composited: true,
        waker: init.waker.clone(),
    };
    let mut page = Page::new(options);
    page.set_video_overlay(true);
    Engine {
        waker: init.waker,
        page,
        timing: None,
        environment: init.environment,
        context: None,
        frame: None,
        doc: 0,
        opened: None,
        services: Rc::new(RefCell::new(Services { wire: init.wire, gl: (init.page, 0), ..Services::default() })),
        access_requests: Vec::new(),
        permission_requests: Vec::new(),
        listeners: None,
        scroll: Default::default(),
        forms: Default::default(),
        focus_ahead: None,
    }
}

struct Engine {
    page: Page,
    /// Pide un `tick`: fuera de el, un script pudo dejar un temporizador o una tarea.
    waker: Arc<dyn Fn() + Send + Sync>,
    /// Inicio del documento y si ya se anoto su primer pintado, para el diagnostico de tiempos.
    timing: Option<(Instant, bool)>,
    environment: Arc<Environment>,
    /// Lo concedido al documento que esta por llegar.
    context: Option<ScriptContext>,
    /// Si la pagina es un marco, lo que el navegador decidio del documento que esta por llegar.
    frame: Option<super::engine::FrameContext>,
    /// Ventana del documento que se esta mostrando, y lo dicho del que se va a cargar.
    doc: u64,
    opened: Option<(u64, e::WindowState)>,
    services: Rc<RefCell<Services>>,
    /// `requestStorageAccess` pedidos al navegador: (peticion, numero de la pagina).
    access_requests: Vec<(p::RequestId, u32)>,
    /// Permisos (`Notification.requestPermission()`) pedidos al navegador: (peticion, numero de la
    /// pagina).
    permission_requests: Vec<(p::RequestId, u32)>,
    /// Lo ultimo que se dijo al navegador de los oyentes de `beforeunload`: (documento, hay).
    listeners: Option<(p::DocumentId, bool)>,
    scroll: crate::history::Scroll,
    forms: crate::history::Forms,
    /// Donde esta el foco, dicho de un documento que aun no ha llegado.
    focus_ahead: Option<(p::DocumentId, p::FocusAt)>,
}

/// Presupuesto de workers y lienzos de una pestana: el mismo para todos sus documentos que
/// viven en este proceso.
fn budget(tab: p::PageId) -> e::PageBudget {
    thread_local!(static ALL: RefCell<HashMap<p::PageId, e::PageBudget>> = RefCell::default());
    ALL.with(|all| {
        let mut all = all.borrow_mut();
        all.retain(|_, b| b.shared());
        all.entry(tab).or_default().clone()
    })
}

/// Mensaje pendiente de enviar al navegador.
enum Out {
    SetCookie(String),
    Storage(area::Write),
    SessionStorage(p::StorageOp),
    /// `document.requestStorageAccess()` con este numero de la pagina.
    StorageAccess(u32),
    /// Un permiso que pide la pagina, con su numero.
    Permission(e::Permission, u32),
}

/// Servicios sincronos de los scripts de una pagina.
#[derive(Default)]
struct Services {
    cookies_allowed: bool,
    /// Marco de otro sitio con las cookies de terceros bloqueadas: solo tiene las particionadas
    /// hasta que el navegador le conceda acceso (`access`).
    third_party: bool,
    access: bool,
    jar: Jar,
    /// La de su origen, comun a los documentos del proceso (ver [`area`]).
    local: area::Shared,
    /// El origen admite `localStorage` (no es opaco y hay scripts).
    storage_allowed: bool,
    /// `sessionStorage` por origen.
    session: HashMap<String, (BTreeMap<String, String>, usize)>,
    /// El navegador guarda el del documento actual: hay que mandarle las escrituras.
    session_synced: bool,
    origin: String,
    history: rsm_webapi::HistoryList,
    /// Lo que el usuario ya decidio sobre los permisos que ve el documento (ver
    /// `rsm_protocol::decisions`); el del portapapeles tambien lo dice cada lectura.
    permissions: u32,
    /// Bits de [`rsm_protocol::frame_features`] que su politica de permisos concede al documento.
    features: u32,
    /// Lo que aun no salio: lo que excede el cupo y lo que no es una escritura.
    out: VecDeque<Out>,
    /// Ver [`EngineInit::wire`].
    wire: Option<Arc<rsm_sys::ipc::Channel>>,
    /// Cupo de mensajes de los scripts: cuantos quedan y cuando se repuso.
    quota: f64,
    quota_at: Option<Instant>,
    /// Pagina y documento en cuyo nombre se abren los contextos WebGL y los dialogos.
    gl: (p::PageId, p::DocumentId),
}

/// Tiempos del protocolo (decimas de milisegundo) a los de la linea de tiempo (milisegundos).
fn web_timing(t: &p::ResourceTiming) -> rsm_webapi::ResourceTiming {
    rsm_webapi::ResourceTiming {
        marks: t.marks.iter().map(|m| f64::from(*m) / 10.0).collect(),
        next_hop_protocol: t.next_hop_protocol.clone(),
        from_cache: t.from_cache,
        timing_allow_passed: t.timing_allow_passed,
        content_type: t.content_type.clone(),
        content_encoding: t.content_encoding.clone(),
        server_timing: t.server_timing.clone(),
    }
}

fn web_body_timing(b: &p::BodyTiming) -> rsm_webapi::BodyTiming {
    rsm_webapi::BodyTiming {
        response_end: f64::from(b.response_end) / 10.0,
        transfer_size: b.transfer_size,
        encoded_body_size: b.encoded_body_size,
        decoded_body_size: b.decoded_body_size,
    }
}

impl Out {
    /// Los bytes que cuentan para el cupo: los de las claves y valores que lleva.
    fn weight(&self) -> usize {
        match self {
            Out::Storage(area::Write { op, .. }) | Out::SessionStorage(op) => match op {
                p::StorageOp::Set { key, value } => key.len() + value.len(),
                p::StorageOp::Get { key } | p::StorageOp::Remove { key } => key.len(),
                p::StorageOp::Clear {} | p::StorageOp::Keys {} => 0,
            },
            _ => 0,
        }
    }

    /// Si es una escritura, la manda; lo demas, que necesita al motor, lo devuelve.
    fn write(self, host: &mut dyn EngineHost) -> Option<Out> {
        match self {
            Out::SetCookie(line) => host.set_cookie(&line),
            Out::Storage(w) => {
                w.sent.set(true);
                host.storage(w.n, w.op.clone());
            }
            Out::SessionStorage(op) => host.session_storage(op),
            other => return Some(other),
        }
        None
    }
}

impl Services {
    /// Manda `m` por el canal, si es una escritura y lo hay: el navegador la tiene antes que
    /// cuanto venga despues, lo pida este documento u otro de su agente, y antes de que un dialogo
    /// pare el hilo. (Un worker pide por el hilo de la ventana, que manda lo escrito antes de
    /// atenderle.)
    fn wired(&self, out: &Out) -> bool {
        let Some(chan) = &self.wire else { return false };
        let (page, doc) = self.gl;
        let m = match out {
            Out::SetCookie(line) => p::ToBrowser::SetCookie { page, doc, line: line.clone() },
            Out::Storage(w) => p::ToBrowser::Storage { page, doc, request: w.n, op: w.op.clone() },
            Out::SessionStorage(op) => p::ToBrowser::SessionStorage { page, doc, op: op.clone() },
            _ => return false,
        };
        let sent = chan.send(&m.encode()).is_ok();
        if let (true, Out::Storage(w)) = (sent, out) {
            w.sent.set(true);
        }
        sent
    }

    /// Como [`Out::write`], por el canal si lo hay: todas las escrituras van por el mismo sitio y
    /// no se adelantan unas a otras.
    fn deliver(&self, m: Out, host: &mut dyn EngineHost) -> Option<Out> {
        if self.wired(&m) { None } else { m.write(host) }
    }

    fn push(&mut self, m: Out) {
        // Con cupo y nada delante, en el acto.
        if self.out.is_empty() && self.wire.is_some() {
            self.refill();
            if self.quota >= 1.0 && area::spend(m.weight(), 0, Instant::now()) && self.wired(&m) {
                self.quota -= 1.0;
                return;
            }
        }
        if self.out.len() < OUT_QUEUE {
            self.out.push_back(m);
        }
    }

    /// Repone el cupo ganado desde la ultima vez.
    fn refill(&mut self) {
        let now = Instant::now();
        self.quota = match self.quota_at {
            Some(at) => (self.quota + now.saturating_duration_since(at).as_secs_f64() * OUT_RATE).min(OUT_BURST),
            None => OUT_BURST,
        };
        self.quota_at = Some(now);
    }

    /// Las escrituras que esperaban turno salen ya, en su orden, antes de lo que el documento va a
    /// pedir: detras, la peticion iria sin la cookie recien puesta. Gastan cupo aunque no quede,
    /// hasta [`OUT_DEBT`]; agotado, salen [`OUT_AHEAD`] por peticion.
    fn write_ahead(&mut self, host: &mut dyn EngineHost) {
        if self.out.is_empty() {
            return;
        }
        self.refill();
        let mut room = (self.quota + OUT_DEBT).max(OUT_AHEAD) as usize;
        let mut waiting = VecDeque::new();
        while room > 0
            && self.out.front().is_some_and(|m| area::spend(m.weight(), area::BYTE_DEBT, Instant::now()))
            && let Some(m) = self.out.pop_front()
        {
            match self.deliver(m, host) {
                Some(other) => waiting.push_back(other),
                None => {
                    room -= 1;
                    self.quota = (self.quota - 1.0).max(-OUT_DEBT);
                }
            }
        }
        waiting.append(&mut self.out);
        self.out = waiting;
    }
}

/// Criptografia del sistema para los workers: CNG se puede usar desde cualquier hilo.
struct SysCrypto;

impl e::ThreadCrypto for SysCrypto {
    fn random_bytes(&self, out: &mut [u8]) {
        if rsm_sys::crypto::random_bytes(out).is_err() {
            std::process::exit(7);
        }
    }
    fn digest(&self, alg: e::DigestAlg, data: &[u8]) -> Option<Vec<u8>> {
        use rsm_sys::crypto::HashAlg as H;
        let alg = match alg {
            e::DigestAlg::Sha1 => H::Sha1,
            e::DigestAlg::Sha256 => H::Sha256,
            e::DigestAlg::Sha384 => H::Sha384,
            e::DigestAlg::Sha512 => H::Sha512,
        };
        rsm_sys::crypto::hash(alg, data).ok()
    }
}

/// WebGL para los workers del documento `gl`: el enlace con el proceso de GPU sirve a
/// cualquier hilo.
struct ThreadGl {
    gl: (p::PageId, p::DocumentId),
}

impl e::ThreadWebGl for ThreadGl {
    fn backend(&self) -> Option<Box<dyn rsm_webapi::WebGlBackend>> {
        // Sin WebGL, `getContext` da null. La pregunta al navegador se hace aqui, al pedir el primer
        // contexto: crear la ventana no espera a nadie.
        let l = super::webgl::link().filter(|l| l.supported(self.gl.0, self.gl.1))?;
        Some(l.backend(self.gl.0, self.gl.1))
    }
    fn webgl2_enabled(&self) -> bool {
        std::env::var_os(super::webgl::ENV_NO_WEBGL2).is_none()
    }
}

/// La lectura con espera de los archivos elegidos por el documento, desde cualquier hilo.
struct ThreadFiles {
    at: (p::PageId, p::DocumentId),
}

impl e::ThreadFiles for ThreadFiles {
    fn read(&self, file: u64, offset: u64, len: u32) -> Option<Vec<u8>> {
        super::files::read_now(self.at.0, self.at.1, file, offset, len)
    }
}

impl e::ScriptServices for Services {
    fn file_choose(&mut self, multiple: bool, directory: bool, accept: &str) -> Option<u32> {
        super::files::choose(self.gl.0, self.gl.1, multiple, directory, accept)
    }
    fn file_read(&mut self, file: u64, offset: u64, len: u32) -> Option<u32> {
        super::files::read(self.gl.0, self.gl.1, file, offset, len)
    }
    fn thread_files(&mut self) -> Option<std::sync::Arc<dyn e::ThreadFiles>> {
        Some(std::sync::Arc::new(ThreadFiles { at: self.gl }))
    }
    fn fullscreen_allowed(&mut self) -> bool {
        self.features & p::frame_features::FULLSCREEN != 0
    }
    fn picture_in_picture_allowed(&mut self) -> bool {
        self.features & p::frame_features::PICTURE_IN_PICTURE != 0
    }
    fn clipboard_allowed(&mut self, write: bool) -> bool {
        self.features & if write { p::frame_features::CLIPBOARD_WRITE } else { p::frame_features::CLIPBOARD_READ } != 0
    }
    fn passkeys(&mut self) -> bool {
        self.features & p::frame_features::CREDENTIALS != 0
    }
    fn devices(&mut self) -> bool {
        self.features & p::frame_features::DEVICES != 0
    }
    fn device_allowed(&mut self, what: rsm_webapi::devices::Policy) -> bool {
        match what {
            rsm_webapi::devices::Policy::Gamepad => self.features & p::frame_features::GAMEPAD != 0,
            rsm_webapi::devices::Policy::Accelerometer => self.features & p::frame_features::ACCELEROMETER != 0,
            rsm_webapi::devices::Policy::Gyroscope => self.features & p::frame_features::GYROSCOPE != 0,
            rsm_webapi::devices::Policy::Magnetometer => self.features & p::frame_features::MAGNETOMETER != 0,
        }
    }
    fn service_workers(&mut self) -> bool {
        self.features & p::frame_features::SERVICE_WORKERS != 0
    }
    fn dialog(&mut self, kind: e::ScriptDialog<'_>, message: &str) -> Option<String> {
        let (kind, default) = match kind {
            e::ScriptDialog::Alert => (p::DialogKind::Alert, ""),
            e::ScriptDialog::Confirm => (p::DialogKind::Confirm, ""),
            e::ScriptDialog::Prompt(default) => (p::DialogKind::Prompt, default),
        };
        super::dialogs::ask(self.gl.0, self.gl.1, kind, message, default)
    }
    fn decided_media_formats(&mut self) -> Option<rsm_media::mime::Formats> {
        super::formats::wait_decided()
    }
    fn webgl_backend(&mut self) -> Option<Box<dyn rsm_webapi::WebGlBackend>> {
        // Como `ThreadGl::backend`.
        let l = super::webgl::link().filter(|l| l.supported(self.gl.0, self.gl.1))?;
        Some(l.page_backend(self.gl.0, self.gl.1))
    }
    fn video_frame(&mut self, player: u32) -> Option<(u32, u32, Vec<u8>)> {
        super::webgl::link()?.video_pixels(self.gl.0, self.gl.1, player)
    }
    fn webgl2_enabled(&mut self) -> bool {
        std::env::var_os(super::webgl::ENV_NO_WEBGL2).is_none()
    }
    fn thread_crypto(&mut self) -> Option<std::sync::Arc<dyn e::ThreadCrypto>> {
        Some(std::sync::Arc::new(SysCrypto))
    }
    fn thread_webgl(&mut self) -> Option<std::sync::Arc<dyn e::ThreadWebGl>> {
        Some(std::sync::Arc::new(ThreadGl { gl: self.gl }))
    }
    fn random_bytes(&mut self, out: &mut [u8]) {
        if rsm_sys::crypto::random_bytes(out).is_err() {
            // Sin aleatoriedad del sistema no se entrega nada predecible: el proceso no
            // puede seguir dando claves a las paginas.
            std::process::exit(7);
        }
    }
    fn digest(&mut self, alg: e::DigestAlg, data: &[u8]) -> Option<Vec<u8>> {
        use rsm_sys::crypto::HashAlg as H;
        let alg = match alg {
            e::DigestAlg::Sha1 => H::Sha1,
            e::DigestAlg::Sha256 => H::Sha256,
            e::DigestAlg::Sha384 => H::Sha384,
            e::DigestAlg::Sha512 => H::Sha512,
        };
        rsm_sys::crypto::hash(alg, data).ok()
    }
    fn cookies(&mut self) -> String {
        if !self.cookies_allowed {
            return String::new();
        }
        let (page, doc) = self.gl;
        // Con una escritura aun en la cola, la respuesta no la tendria.
        let queued = self.out.iter().any(|m| matches!(m, Out::SetCookie(_)));
        let now = Instant::now();
        let ask = || (!queued && jar::may_ask(now)).then(|| super::dialogs::cookies(page, doc)).flatten();
        self.jar.read(jar::changes(), now, ask).to_string()
    }
    fn set_cookie(&mut self, line: &str) {
        if !self.cookies_allowed || line.len() > p::limits::MAX_COOKIE_LINE || line.chars().any(char::is_control) {
            return;
        }
        // Sin acceso, el navegador solo guarda las particionadas; las demas se le mandan
        // igual (sabe asi que se intento) pero la copia no cambia.
        if !self.third_party || self.access || is_partitioned(line) {
            self.jar.write(line);
        } else {
            jar::changed();
        }
        self.push(Out::SetCookie(line.to_string()));
    }
    fn storage_access(&mut self) -> bool {
        self.cookies_allowed && (!self.third_party || self.access)
    }
    fn request_storage_access(&mut self, id: u32) -> Option<bool> {
        if !self.cookies_allowed || !self.third_party || self.access {
            return Some(self.storage_access());
        }
        self.push(Out::StorageAccess(id));
        None
    }
    fn permission_state(&mut self, what: e::Permission) -> Option<bool> {
        let kind = match what {
            e::Permission::Notifications => p::PermissionKind::Notifications,
            e::Permission::ClipboardRead => p::PermissionKind::ClipboardRead,
            e::Permission::Geolocation => p::PermissionKind::Geolocation,
            e::Permission::Camera => p::PermissionKind::Camera,
            e::Permission::Microphone => p::PermissionKind::Microphone,
            _ => return None,
        };
        p::decisions::get(self.permissions, kind)
    }
    fn permission_allowed(&mut self, what: e::Permission) -> Option<bool> {
        let bit = match what {
            e::Permission::Geolocation => p::frame_features::GEOLOCATION,
            e::Permission::Camera => p::frame_features::CAMERA,
            e::Permission::Microphone => p::frame_features::MICROPHONE,
            _ => return None,
        };
        Some(self.features & bit != 0)
    }
    fn capture(&mut self) -> bool {
        self.features & p::frame_features::CAPTURE != 0
    }
    fn capture_streams(&mut self) -> bool {
        self.features & p::frame_features::CAPTURE_STREAMS != 0
    }
    fn request_permission(&mut self, what: e::Permission, id: u32) -> Option<bool> {
        self.push(Out::Permission(what, id));
        None
    }
    fn storage(&mut self, session: bool, op: e::StorageOp<'_>) -> Result<e::StorageReply, e::StorageError> {
        if !self.storage_allowed {
            return Err(e::StorageError::Denied);
        }
        let shared = self.local.clone();
        let mut local = shared.borrow_mut();
        let (area, bytes) = if session {
            let a = self.session.entry(self.origin.clone()).or_default();
            (&mut a.0, &mut a.1)
        } else {
            let a = &mut *local;
            (&mut a.items, &mut a.bytes)
        };
        let sent = match op {
            e::StorageOp::Get(k) => return Ok(e::StorageReply::Value(area.get(k).cloned())),
            e::StorageOp::Keys => return Ok(e::StorageReply::Keys(area.keys().cloned().collect())),
            e::StorageOp::Set(k, v) => {
                let old = area.get(k).map_or(0, |o| k.len() + o.len());
                let new = *bytes - old + k.len() + v.len();
                if new > STORAGE_QUOTA {
                    return Err(e::StorageError::Quota);
                }
                if area.get(k).map(String::as_str) == Some(v) {
                    return Ok(e::StorageReply::Done);
                }
                area.insert(k.to_string(), v.to_string());
                *bytes = new;
                p::StorageOp::Set { key: k.to_string(), value: v.to_string() }
            }
            e::StorageOp::Remove(k) => {
                let Some(v) = area.remove(k) else { return Ok(e::StorageReply::Done) };
                *bytes -= k.len() + v.len();
                p::StorageOp::Remove { key: k.to_string() }
            }
            e::StorageOp::Clear => {
                if area.is_empty() {
                    return Ok(e::StorageReply::Done);
                }
                area.clear();
                *bytes = 0;
                p::StorageOp::Clear {}
            }
        };
        drop(local);
        if !session || self.session_synced {
            let clear = matches!(sent, p::StorageOp::Clear {});
            let message = if session { Out::SessionStorage(sent) } else { Out::Storage(area::Write::new(&shared, sent)) };
            if clear {
                // Lo que quedara por enviar de esta area ya no importa.
                self.out.retain(|m| !matches!((m, session), (Out::Storage(_), false) | (Out::SessionStorage(_), true)));
            }
            self.push(message);
        }
        Ok(e::StorageReply::Done)
    }
    fn history_length(&mut self) -> u32 {
        self.history.length.max(1)
    }
    fn history_list(&mut self) -> rsm_webapi::HistoryList {
        self.history.clone()
    }
}

/// Anota en la consola de la pagina un tiempo medido desde que llego su cabecera.
fn note(host: &mut dyn EngineHost, what: &str, since: Instant) {
    let ms = since.elapsed().as_secs_f64() * 1000.0;
    host.console(p::ConsoleLevel::Debug, &format!("{what}: {ms:.0} ms"), "rsm:tiempos", 0);
}

/// Servicios del proceso vistos por el motor, y lo que los scripts de la pagina dejaron por enviar.
struct Bridge<'a>(&'a mut dyn EngineHost, &'a RefCell<Services>);

impl Bridge<'_> {
    /// El proceso, para pedirle algo en nombre del documento: con lo que sus scripts escribieron
    /// antes ya enviado.
    fn after_writes(&mut self) -> &mut dyn EngineHost {
        // Los servicios no llaman al proceso: nunca estan prestados aqui.
        if let Ok(mut s) = self.1.try_borrow_mut() {
            s.write_ahead(&mut *self.0);
        }
        &mut *self.0
    }
}

fn rect(r: IRect) -> p::Rect {
    p::Rect::new(r.x, r.y, r.w, r.h)
}

/// Los rangos de archivo de un cuerpo, en los terminos del protocolo.
fn spans(files: &[e::FileSpan]) -> Vec<p::FileSpan> {
    files.iter().map(|f| p::FileSpan { at: f.at, file: f.file, offset: f.offset, len: f.len }).collect()
}

/// Peticion del motor en los terminos del protocolo.
fn fetch_request(r: e::FetchRequest) -> FetchRequest {
    let mut req = FetchRequest::get(
        &r.url,
        match r.destination {
            e::Destination::Style => p::Destination::Style,
            e::Destination::Image => p::Destination::Image,
            e::Destination::Font => p::Destination::Font,
            e::Destination::Script => p::Destination::Script,
            e::Destination::Worker => p::Destination::Worker,
            e::Destination::Empty => p::Destination::Empty,
            e::Destination::Media => p::Destination::Media,
        },
    );
    req.method = r.method;
    req.keepalive = r.keepalive;
    req.paced = r.paced;
    req.progress = r.progress;
    req.priority = match r.priority {
        e::Priority::Auto => p::FetchPriority::Auto,
        e::Priority::Low => p::FetchPriority::Low,
        e::Priority::High => p::FetchPriority::High,
    };
    req.headers = r.headers;
    req.body = r.body;
    req.files = spans(&r.files);
    req.cache = match r.cache {
        e::CacheMode::Default => p::CacheMode::Default,
        e::CacheMode::NoStore => p::CacheMode::NoStore,
        e::CacheMode::Reload => p::CacheMode::Reload,
        e::CacheMode::NoCache => p::CacheMode::NoCache,
        e::CacheMode::ForceCache => p::CacheMode::ForceCache,
        e::CacheMode::OnlyIfCached => p::CacheMode::OnlyIfCached,
    };
    req.redirect = match r.redirect {
        e::RedirectMode::Follow => p::RedirectMode::Follow,
        e::RedirectMode::Error => p::RedirectMode::Error,
        e::RedirectMode::Manual => p::RedirectMode::Manual,
    };
    req.mode = match r.mode {
        e::RequestMode::NoCors => p::RequestMode::NoCors,
        e::RequestMode::Cors => p::RequestMode::Cors,
        e::RequestMode::SameOrigin => p::RequestMode::SameOrigin,
        e::RequestMode::Navigate => p::RequestMode::Navigate,
    };
    req.credentials = match r.credentials {
        e::Credentials::Omit => p::Credentials::Omit,
        e::Credentials::SameOrigin => p::Credentials::SameOrigin,
        e::Credentials::Include => p::Credentials::Include,
    };
    req.referrer_policy = referrer(r.referrer_policy);
    req.worker = r.worker;
    req
}

impl e::Host for Bridge<'_> {
    fn fetch(&mut self, r: e::FetchRequest) -> e::RequestId {
        self.after_writes().fetch(fetch_request(r))
    }
    fn fetch_csp(&mut self, r: e::FetchRequest, csp_src: Vec<Vec<String>>) -> e::RequestId {
        self.after_writes().fetch(FetchRequest { csp_src, ..fetch_request(r) })
    }
    fn fetch_keepalive(&mut self, r: e::FetchRequest, csp_src: Vec<Vec<String>>) {
        self.after_writes().fetch_keepalive(FetchRequest { csp_src, ..fetch_request(r) });
    }
    fn cancel_fetch(&mut self, id: e::RequestId) {
        self.0.cancel_fetch(id);
    }
    fn net_read(&mut self, id: e::RequestId, bytes: usize) {
        self.0.net_read(id, bytes);
    }
    fn preconnect(&mut self, url: &str, dns_only: bool, anonymous: bool) {
        self.0.preconnect(url, dns_only, anonymous);
    }
    fn set_title(&mut self, title: &str) {
        self.0.set_title(title);
    }
    fn set_favicon(&mut self, width: u32, height: u32, rgba: Vec<u8>) {
        self.0.set_favicon(width, height, rgba);
    }
    fn wheel_zoom(&mut self, zoom_in: bool) {
        self.0.zoom_wheel(zoom_in);
    }
    fn set_cursor(&mut self, c: e::Cursor) {
        use e::Cursor as C;
        self.0.set_cursor(match c {
            C::Arrow => p::Cursor::Arrow,
            C::Text => p::Cursor::Text,
            C::Hand => p::Cursor::Hand,
            C::Wait => p::Cursor::Wait,
            C::Progress => p::Cursor::Progress,
            C::Crosshair => p::Cursor::Crosshair,
            C::Move => p::Cursor::Move,
            C::ResizeNS => p::Cursor::ResizeNS,
            C::ResizeEW => p::Cursor::ResizeEW,
            C::ResizeNWSE => p::Cursor::ResizeNWSE,
            C::ResizeNESW => p::Cursor::ResizeNESW,
            C::NotAllowed => p::Cursor::NotAllowed,
            C::Help => p::Cursor::Help,
            C::Hidden => p::Cursor::Hidden,
        });
    }
    fn set_hover_link(&mut self, url: Option<&str>) {
        self.0.set_hover_link(url);
    }
    fn navigate(&mut self, r: e::NavigationRequest) {
        self.after_writes().navigate(NavigationRequest {
            url: r.url,
            method: r.method.to_string(),
            body: r.body,
            files: spans(&r.files),
            content_type: r.content_type,
            disposition: match r.disposition {
                e::Disposition::CurrentTab => p::Disposition::CurrentTab,
                e::Disposition::ForegroundTab => p::Disposition::NewForegroundTab,
                e::Disposition::BackgroundTab => p::Disposition::NewBackgroundTab,
                e::Disposition::NewWindow => p::Disposition::NewWindow,
            },
            user_gesture: r.user_gesture,
            replace: r.replace,
            form: r.form,
            opener: r.opener,
            referrer_policy: referrer(r.referrer_policy),
        });
    }
    fn context_menu(&mut self, m: e::ContextMenu) {
        use p::edit_flags as f;
        let fl = m.flags;
        let bits = [
            (fl.undo, f::CAN_UNDO),
            (fl.redo, f::CAN_REDO),
            (fl.cut, f::CAN_CUT),
            (fl.copy, f::CAN_COPY),
            (fl.paste, f::CAN_PASTE),
            (fl.delete, f::CAN_DELETE),
            (fl.select_all, f::CAN_SELECT_ALL),
        ];
        use p::media_flags as mf;
        let mut media = if m.image_url.is_some() { p::MediaKind::Image } else { p::MediaKind::None };
        let (mut src_url, mut media_flags) = (m.image_url, 0);
        if let Some(x) = m.media {
            media = if x.audio { p::MediaKind::Audio } else { p::MediaKind::Video };
            src_url = x.url;
            let bits = [(x.loops, mf::LOOP), (x.controls, mf::CONTROLS), (x.pip, mf::PICTURE_IN_PICTURE), (x.in_pip, mf::IN_PICTURE_IN_PICTURE)];
            media_flags = bits.iter().filter(|b| b.0).fold(0, |a, b| a | b.1);
        }
        self.0.context_menu(p::ContextMenuInfo {
            x: m.x,
            y: m.y,
            link_url: m.link_url,
            link_text: m.link_text,
            media,
            media_flags,
            src_url,
            selection: m.selection,
            editable: m.editable,
            edit_flags: bits.iter().filter(|b| b.0).fold(0, |a, b| a | b.1),
        });
    }
    fn load_state(&mut self, state: e::LoadState, progress: f32) {
        let s = match state {
            e::LoadState::Started => p::LoadState::Started,
            e::LoadState::Interactive => p::LoadState::Interactive,
            e::LoadState::Complete => p::LoadState::Complete,
            e::LoadState::Failed => p::LoadState::Failed,
        };
        self.0.load_state(s, progress);
    }
    fn find_result(&mut self, find_id: u32, matches: u32, active: u32) {
        self.0.find_result(find_id, matches, active, true);
    }
    fn warn(&mut self, message: &str, source: &str) {
        let cut = |s: &str, max: usize| s.chars().take(max).collect::<String>();
        self.0.console(p::ConsoleLevel::Warning, &cut(message, 1024), &cut(source, 1024), 0);
    }
    fn clipboard_write(&mut self, command_id: u32, request: u32, data: e::Clipboard) {
        self.0.clipboard_write(command_id, request, data);
    }
    fn clipboard_read(&mut self, request: u32, image: bool) {
        self.0.clipboard_read(request, image);
    }
    fn same_document_navigation(&mut self, update: &rsm_webapi::HistoryUpdate) {
        self.0.same_document_navigation(update);
    }
    fn scroll_position(&mut self, x: f32, y: f32) {
        self.0.scroll_position(x, y);
    }
    fn history_command(&mut self, command: rsm_webapi::HistoryCommand) {
        self.after_writes().history_command(command);
    }
    fn text_input_state(&mut self, editable: bool, caret: IRect) {
        self.0.text_input_state(editable, rect(caret));
    }
    fn autofill_focus(&mut self, field: Option<rsm_engine::autofill::FocusedField>) {
        self.0.autofill_focus(field.and_then(super::autofill::field_out));
    }
    fn form_submitted(&mut self, form: rsm_engine::autofill::Submitted) {
        if let Some(f) = super::autofill::submitted_out(form) {
            self.0.form_submitted(f);
        }
    }
    fn invalidate(&mut self, r: Option<IRect>) {
        self.0.invalidate(r.map(rect));
    }
    fn request_frame(&mut self) {
        self.0.request_animation_frame();
    }
    fn digest(&mut self, alg: e::HashAlg, data: &[u8]) -> Option<Vec<u8>> {
        use rsm_sys::crypto::HashAlg as H;
        let alg = match alg {
            e::HashAlg::Sha256 => H::Sha256,
            e::HashAlg::Sha384 => H::Sha384,
            e::HashAlg::Sha512 => H::Sha512,
        };
        rsm_sys::crypto::hash(alg, data).ok()
    }
    fn console(&mut self, level: e::ConsoleLevel, message: &str, source: &str, line: u32) {
        let level = match level {
            e::ConsoleLevel::Debug => p::ConsoleLevel::Debug,
            e::ConsoleLevel::Log => p::ConsoleLevel::Log,
            e::ConsoleLevel::Info => p::ConsoleLevel::Info,
            e::ConsoleLevel::Warn => p::ConsoleLevel::Warning,
            e::ConsoleLevel::Error => p::ConsoleLevel::Error,
        };
        let cut = |s: &str, max: usize| s.chars().take(max).collect::<String>();
        self.0.console(level, &cut(message, 4096), &cut(source, 1024), line);
    }
    fn ws_open(&mut self, socket: u32, worker: u32, url: &str, protocols: &[String]) {
        self.after_writes().ws_open(socket, worker, url, protocols.to_vec());
    }
    fn ws_send(&mut self, socket: u32, binary: bool, data: Vec<u8>) {
        self.0.ws_send(socket, binary, data);
    }
    fn ws_close(&mut self, socket: u32, code: Option<u16>, reason: &str) {
        self.0.ws_close(socket, code, reason);
    }
    fn ws_abort(&mut self, socket: u32) {
        self.0.ws_abort(socket);
    }
    fn media_open(&mut self, player: u32, url: &str, cors: e::MediaCors, mime: &str) {
        self.media_open_csp(player, url, cors, mime, Vec::new());
    }
    fn media_open_csp(&mut self, player: u32, url: &str, cors: e::MediaCors, mime: &str, csp_src: Vec<Vec<String>>) {
        let cors = match cors {
            e::MediaCors::None => p::MediaCors::None,
            e::MediaCors::Anonymous => p::MediaCors::Anonymous,
            e::MediaCors::UseCredentials => p::MediaCors::UseCredentials,
        };
        self.after_writes().media_open(player, url, cors, mime, csp_src);
    }
    fn media_command(&mut self, player: u32, c: rsm_media::element::Command) {
        use rsm_media::element::Command as C;
        self.0.media_command(
            player,
            match c {
                C::Play => p::MediaCommand::Play {},
                C::Pause { at } => p::MediaCommand::Pause { at: at.map_or(-1, |t| t.clamp(0, p::MAX_MEDIA_TICKS)) },
                C::Seek { ticks, seq } => p::MediaCommand::Seek { ticks: ticks.clamp(0, p::MAX_MEDIA_TICKS), seq },
                C::Rate(r) => p::MediaCommand::Rate { rate: r as f32 },
                C::Volume(v, muted) => p::MediaCommand::Volume { volume: v as f32, muted },
                C::Visible(visible) => p::MediaCommand::Visible { visible },
                C::Loop(on) => p::MediaCommand::Loop { on },
                C::PreservesPitch(on) => p::MediaCommand::PreservesPitch { on },
            },
        );
    }
    fn media_open_mse(&mut self, player: u32) {
        self.0.media_open_mse(player);
    }
    fn audio_open(&mut self, player: u32, sample_rate: u32) {
        self.0.audio_open(player, sample_rate);
    }
    fn media_source(&mut self, player: u32, r: e::MseRequest) {
        use e::MseRequest as R;
        match r {
            // Se queda en el motor, que cierra el reproductor.
            R::Gone => {}
            R::Tracks(t) => {
                let tracks = t
                    .into_iter()
                    .take(p::MAX_MSE_TRACKS)
                    .filter(|t| t.config.len() <= p::MAX_MSE_CONFIG)
                    .map(|t| p::MseTrack {
                        id: t.id,
                        video: t.video,
                        codec: mse_codec(t.codec),
                        a: t.a.min(1 << 20),
                        b: t.b.min(1 << 20),
                        config: p::Bytes(t.config),
                        par_h: t.par.0,
                        par_v: t.par.1,
                    })
                    .collect();
                self.0.media_mse(player, p::MseOp::Tracks { tracks });
            }
            R::Samples { track, samples, data } => {
                // Los bytes primero y en trozos; despues las muestras, que los consumen.
                for c in data.chunks(p::MAX_MSE_DATA) {
                    self.0.media_mse(player, p::MseOp::Data { track, data: p::Bytes(c.to_vec()) });
                }
                for c in samples.chunks(p::MAX_MSE_FRAMES) {
                    let frames = c
                        .iter()
                        .map(|s| p::MseFrame {
                            pts: s.pts,
                            dts: s.dts,
                            duration: s.duration.max(0),
                            size: s.size,
                            key: s.key,
                            discard: s.discard.clamp(0, p::MAX_MEDIA_TICKS),
                        })
                        .collect();
                    self.0.media_mse(player, p::MseOp::Frames { track, frames });
                }
            }
            R::Remove { track, start, end } => self.0.media_mse(player, remove_op(track, start, end)),
            R::Ended(ended) => self.0.media_mse(player, p::MseOp::End { ended }),
            R::Duration(_) | R::Buffered(_) | R::Error(..) => {}
        }
    }
    fn media_close(&mut self, player: u32) {
        self.0.media_close(player);
    }
    fn media_panel(&mut self, panel: Option<e::MediaPanel>) {
        self.0.media_panel(panel.map(|m| p::MediaPanelInfo {
            title: m.title,
            artist: m.artist,
            album: m.album,
            playing: m.playing,
            next: m.next,
            previous: m.previous,
            seek: m.seek,
            duration_ms: m.duration_ms,
            position_ms: m.position_ms,
            rate_milli: m.rate_milli,
        }));
    }
    fn fullscreen(&mut self, id: u32, on: bool) {
        self.0.fullscreen(id, on);
    }
    fn pointer_lock(&mut self, id: u32, on: bool, unadjusted: bool) {
        self.0.pointer_lock(id, on, unadjusted);
    }
    fn picture_in_picture(&mut self, player: u32, ask: e::PictureInPictureAsk, width: u32, height: u32) {
        let ask = match ask {
            e::PictureInPictureAsk::Exit => p::PipAsk::Exit,
            e::PictureInPictureAsk::Request => p::PipAsk::Request,
            e::PictureInPictureAsk::Update => p::PipAsk::Update,
        };
        self.0.picture_in_picture(player, ask, width, height);
    }
    fn frame_fullscreen_exit(&mut self, frame: u32) {
        self.0.frame_fullscreen_exit(frame);
    }
    fn history_go(&mut self, delta: i32) {
        self.after_writes().history_go(delta);
    }
    fn reload(&mut self) {
        self.after_writes().reload();
    }
    fn frame_navigate(&mut self, key: u32, r: e::FrameRequest) {
        let sandbox = p::sandbox::parse(r.sandbox.as_deref());
        let policy = referrer(r.referrer_policy);
        self.after_writes().frame_navigate(
            key,
            super::engine::FrameNavigation {
                url: r.url,
                srcdoc: r.srcdoc,
                name: r.name,
                sandbox,
                referrer_policy: policy,
                replace: r.replace,
                look: p::FrameLook { no_scrollbars: r.no_scrollbars, margin: r.margin },
                allow: r.allow,
                allowfullscreen: r.allowfullscreen,
            },
        );
    }
    fn frame_sandbox(&mut self, key: u32, sandbox: Option<&str>) {
        self.after_writes().frame_sandbox(key, p::sandbox::parse(sandbox));
    }
    fn frame_detach(&mut self, key: u32) {
        self.0.frame_detach(key);
    }
    fn meta_policy(&mut self, policy: &str) {
        self.0.meta_policy(policy);
    }
    fn frame_rendered(&mut self, key: u32, rendered: bool) {
        self.0.frame_rendered(key, rendered);
    }
    fn post_message(&mut self, target: e::WindowRef, target_origin: &str, data: Vec<u8>, ports: Vec<(u64, u64)>) {
        self.after_writes().post_message(window_ref(target), target_origin, data, ports);
    }
    fn port_message(&mut self, port: u64, data: Vec<u8>, ports: Vec<(u64, u64)>) {
        self.after_writes().port_message(port, data, ports);
    }
    fn port_close(&mut self, port: u64) {
        self.0.port_close(port);
    }
    fn idb_send(&mut self, ctx: u32, data: Vec<u8>) {
        self.0.idb(ctx, data);
    }
    fn cache_send(&mut self, ctx: u32, data: Vec<u8>) {
        self.0.cache(ctx, data);
    }
    fn sw_send(&mut self, ctx: u32, data: Vec<u8>) {
        self.after_writes().service_worker(ctx, data);
    }
    fn shared_worker(&mut self, request: rsm_webapi::SharedWorkerRequest) {
        self.after_writes().shared_worker(request);
    }
    fn shared_worker_closed(&mut self, failed: bool) {
        self.0.shared_worker_closed(failed);
    }
    fn credentials_send(&mut self, op: rsm_webapi::credentials::CredentialsOp) {
        self.0.credentials(op);
    }
    fn capture_send(&mut self, op: rsm_webapi::capture::CaptureOp) {
        self.0.capture(op);
    }
    fn device_send(&mut self, op: rsm_webapi::devices::DeviceOp) {
        self.0.device(op);
    }
    fn coord_send(&mut self, ctx: u32, op: rsm_webapi::CoordOp) {
        if let Some(m) = coord_msg(op) {
            self.after_writes().coord(ctx, m);
        }
    }
    fn navigate_frame(&mut self, window: Option<e::WindowRef>, name: &str, r: e::NavigationRequest) {
        let req = NavigationRequest {
            url: r.url,
            method: r.method.to_string(),
            body: r.body,
            files: spans(&r.files),
            content_type: r.content_type,
            disposition: p::Disposition::CurrentTab,
            user_gesture: r.user_gesture,
            replace: r.replace,
            form: r.form,
            opener: r.opener,
            referrer_policy: referrer(r.referrer_policy),
        };
        self.after_writes().navigate_frame(window.map(window_ref), name, req);
    }
    fn window_op(&mut self, op: e::WindowOp, referrer_policy: Option<e::ReferrerPolicy>) {
        let op = match op {
            e::WindowOp::Open { key, url, name, features, noopener, noreferrer: _, user_gesture } => p::WindowOp::Open {
                key,
                url,
                name,
                features: features.map(|f| p::PopupFeatures { width: f.width, height: f.height, left: f.left, top: f.top }),
                noopener,
                referrer_policy: referrer(referrer_policy),
                user_gesture,
            },
            e::WindowOp::Close(target) => p::WindowOp::Close { target: target.map(window_ref) },
            e::WindowOp::Focus(target) => p::WindowOp::Focus { target: window_ref(target) },
            e::WindowOp::Disown => p::WindowOp::Disown {},
            e::WindowOp::FocusSelf => p::WindowOp::FocusSelf {},
        };
        self.after_writes().window_op(op);
    }
}

/// Un `remove` hasta el infinito llega con tics que el protocolo no admite, y la orden entera se
/// perdia: el reproductor seguia con lo quitado.
fn remove_op(track: u32, start: i64, end: i64) -> p::MseOp {
    let start = start.clamp(-p::MAX_MEDIA_TICKS, p::MAX_MEDIA_TICKS);
    p::MseOp::Remove { track, start, end: end.clamp(start, p::MAX_MEDIA_TICKS) }
}

fn referrer(r: Option<e::ReferrerPolicy>) -> p::ReferrerPolicy {
    match r {
        None => p::ReferrerPolicy::Default,
        Some(e::ReferrerPolicy::NoReferrer) => p::ReferrerPolicy::NoReferrer,
        Some(e::ReferrerPolicy::NoReferrerWhenDowngrade) => p::ReferrerPolicy::NoReferrerWhenDowngrade,
        Some(e::ReferrerPolicy::SameOrigin) => p::ReferrerPolicy::SameOrigin,
        Some(e::ReferrerPolicy::Origin) => p::ReferrerPolicy::Origin,
        Some(e::ReferrerPolicy::StrictOrigin) => p::ReferrerPolicy::StrictOrigin,
        Some(e::ReferrerPolicy::OriginWhenCrossOrigin) => p::ReferrerPolicy::OriginWhenCrossOrigin,
        Some(e::ReferrerPolicy::StrictOriginWhenCrossOrigin) => p::ReferrerPolicy::StrictOriginWhenCrossOrigin,
        Some(e::ReferrerPolicy::UnsafeUrl) => p::ReferrerPolicy::UnsafeUrl,
    }
}

fn head(h: &p::ResponseHead) -> e::ResponseHead {
    e::ResponseHead {
        url: h.url.clone(),
        status: h.status,
        content_type: h.content_type.clone(),
        headers: h.headers.clone(),
        opaque: matches!(h.kind, p::ResponseKind::Opaque | p::ResponseKind::OpaqueRedirect),
        status_text: h.status_text.clone(),
        redirected: h.redirected,
        cors: h.kind == p::ResponseKind::Cors,
        constructed: h.kind == p::ResponseKind::Default,
        opaque_redirect: h.kind == p::ResponseKind::OpaqueRedirect,
    }
}

impl Engine {
    fn flush(&mut self, host: &mut dyn EngineHost) {
        // Si tiene oyentes de `beforeunload` (sin ellos el navegador no pregunta): solo cuando cambia.
        let (doc, any) = (host.document(), self.page.has_before_unload_listeners());
        if self.listeners != Some((doc, any)) {
            if any || self.listeners == Some((doc, true)) {
                host.before_unload_listeners(any);
            }
            self.listeners = Some((doc, any));
        }
        self.scroll.report(&mut self.page, host);
        let leaving = host.take_navigated();
        self.forms.report(&self.page, host, leaving);
        let mut s = self.services.borrow_mut();
        s.refill();
        while s.quota >= 1.0 && s.out.front().is_some_and(|m| area::spend(m.weight(), 0, Instant::now())) {
            let Some(m) = s.out.pop_front() else { break };
            s.quota -= 1.0;
            match s.deliver(m, host) {
                Some(Out::StorageAccess(id)) => {
                    let request = host.request_permission(p::PermissionKind::StorageAccess);
                    self.access_requests.push((request, id));
                }
                Some(Out::Permission(e::Permission::Notifications, id)) => {
                    let request = host.request_permission(p::PermissionKind::Notifications);
                    self.permission_requests.push((request, id));
                }
                _ => {}
            }
        }
    }

    /// Cuando hay que volver a llamar a `after` aunque el motor no tenga nada que hacer.
    fn pending(&self) -> Option<Instant> {
        let s = self.services.borrow();
        (!s.out.is_empty()).then(|| Instant::now() + Duration::from_millis(20))
    }

    /// La carga termina cuando, ya pintada, no quedan recursos ni trabajo en otros hilos.
    fn note_complete(&mut self, host: &mut dyn EngineHost) {
        if let Some((since, true)) = self.timing
            && self.page.idle()
        {
            self.timing = None;
            note(host, "carga completa", since);
        }
    }
}

impl PageEngine for Engine {
    fn autofill(&mut self, host: &mut dyn EngineHost, field: u32, values: &[(p::autofill::FieldRole, String)]) {
        self.page.autofill(&mut Bridge(host, &self.services), field, &super::autofill::values_in(values));
    }
    fn media_event(&mut self, host: &mut dyn EngineHost, player: p::PlayerId, event: p::MediaEvent) {
        if let Some(u) = media_update(event) {
            self.page.media_event(&mut Bridge(host, &self.services), player, u);
        }
    }
    fn set_media_formats(&mut self, formats: &[String]) {
        self.page.set_media_formats(rsm_media::mime::Formats::new(formats.to_vec()));
    }
    fn gpu_ready(&mut self, host: &mut dyn EngineHost) {
        self.page.gpu_ready(&mut Bridge(host, &self.services));
    }
    fn script_context(&mut self, _host: &mut dyn EngineHost, ctx: ScriptContext) {
        self.context = Some(ctx);
    }
    fn storage_changed(&mut self, host: &mut dyn EngineHost, doc: p::DocumentId, change: &p::StorageChange, tell: bool) {
        let (key, new) = (change.key.as_deref(), change.new.as_deref());
        // La copia con la que un documento que aun carga va a empezar.
        if let Some(c) = self.context.as_mut().filter(|c| c.doc == doc) {
            c.local.retain(|i| key.is_some_and(|k| i.0 != k));
            if let (Some(k), Some(v)) = (key, new) {
                c.local.push((k.to_string(), v.to_string()));
            }
        }
        if host.document() != doc {
            return;
        }
        let s = self.services.borrow();
        if !s.storage_allowed {
            return;
        }
        let old = match key {
            Some(k) if change.old_omitted => s.local.borrow().items.get(k).cloned(),
            _ => change.old.clone(),
        };
        s.local.borrow_mut().remote(key, new);
        drop(s);
        if tell {
            let (key, new, url) = (change.key.clone(), change.new.clone(), change.url.clone());
            self.page.storage_changed(&mut Bridge(host, &self.services), key, old, new, url);
        }
    }
    fn window_state(&mut self, host: &mut dyn EngineHost, doc: u64, state: p::WindowState) {
        let state = match state {
            p::WindowState::Context { opener, script_opened, name, popups_blocked, unblocked } => {
                e::WindowState::Context { opener, script_opened, name, popups_blocked, unblocked }
            }
            p::WindowState::Closed { window } => match incoming_ref(window) {
                Some(r) => e::WindowState::Closed(r),
                None => return,
            },
            p::WindowState::Location { window, url } => match incoming_ref(window) {
                Some(r) => e::WindowState::Location(r, url),
                None => return,
            },
        };
        if doc != self.doc {
            // Solo lo de antes del documento espera: una direccion es de una ventana que ya abrio.
            if matches!(state, e::WindowState::Location(..)) {
                return;
            }
            self.opened = Some((doc, state));
            return;
        }
        self.page.window_state(&mut Bridge(host, &self.services), state);
    }
    fn frame_context(&mut self, _host: &mut dyn EngineHost, ctx: super::engine::FrameContext) {
        self.frame = Some(ctx);
    }
    fn frame_loaded(&mut self, host: &mut dyn EngineHost, frame: u32) {
        self.page.frame_loaded(&mut Bridge(host, &self.services), frame);
    }
    fn frame_kept(&mut self, host: &mut dyn EngineHost, frame: u32) {
        self.page.frame_kept(&mut Bridge(host, &self.services), frame);
    }
    fn frame_tree(&mut self, _host: &mut dyn EngineHost, tree: e::FrameTree) {
        self.page.frame_tree(tree);
    }
    fn frame_message(&mut self, host: &mut dyn EngineHost, source: p::WindowRef, origin: &str, data: &[u8], ports: &[(u64, u64)]) {
        let Some(source) = incoming_ref(source) else { return };
        self.page.frame_message(&mut Bridge(host, &self.services), source, origin, data, ports);
    }
    fn port_message(&mut self, host: &mut dyn EngineHost, port: u64, data: &[u8], ports: &[(u64, u64)]) {
        self.page.port_message(&mut Bridge(host, &self.services), port, data, ports);
    }
    fn idb_message(&mut self, host: &mut dyn EngineHost, ctx: u32, data: &[u8]) {
        self.page.idb_message(&mut Bridge(host, &self.services), ctx, data);
    }
    fn cache_message(&mut self, host: &mut dyn EngineHost, ctx: u32, data: &[u8]) {
        self.page.cache_message(&mut Bridge(host, &self.services), ctx, data);
    }
    fn sw_message(&mut self, host: &mut dyn EngineHost, ctx: u32, data: &[u8]) {
        self.page.sw_message(&mut Bridge(host, &self.services), ctx, data);
    }
    fn sw_ports_arrive(&mut self, host: &mut dyn EngineHost, ctx: u32, ports: &[(u64, u64)]) {
        self.page.sw_ports_arrive(&mut Bridge(host, &self.services), ctx, ports);
    }
    fn start_shared_worker(&mut self, host: &mut dyn EngineHost, url: &str, name: &str, module: bool, credentials: &str, source: Option<Vec<u8>>) {
        self.page.start_shared_worker(&mut Bridge(host, &self.services), url, name, module, credentials, source);
    }
    fn shared_worker_connect(&mut self, host: &mut dyn EngineHost, port: u64, peer: u64) {
        self.page.shared_worker_connect(&mut Bridge(host, &self.services), port, peer);
    }
    fn shared_worker_error(&mut self, host: &mut dyn EngineHost, id: u32, message: &str) {
        self.page.shared_worker_error(&mut Bridge(host, &self.services), id, message);
    }
    fn start_service_worker(&mut self, host: &mut dyn EngineHost, url: &str, module: bool, start: &[u8]) {
        self.page.start_service_worker(&mut Bridge(host, &self.services), url, module, start);
    }
    fn coord_event(&mut self, host: &mut dyn EngineHost, ctx: u32, ev: rsm_webapi::CoordEvent) {
        self.page.coord_event(&mut Bridge(host, &self.services), ctx, ev);
    }
    fn device_event(&mut self, host: &mut dyn EngineHost, ev: rsm_webapi::devices::DeviceEvent) {
        self.page.device_event(&mut Bridge(host, &self.services), ev);
    }
    fn credentials_event(&mut self, host: &mut dyn EngineHost, ev: rsm_webapi::credentials::CredentialsEvent) {
        self.page.credentials_event(&mut Bridge(host, &self.services), ev);
    }
    fn capture_event(&mut self, host: &mut dyn EngineHost, ev: rsm_webapi::capture::CaptureEvent) {
        self.page.capture_event(&mut Bridge(host, &self.services), ev);
    }
    fn permission_states(&mut self, host: &mut dyn EngineHost, permissions: u32) {
        self.services.borrow_mut().permissions = permissions;
        self.page.permissions_changed(&mut Bridge(host, &self.services));
    }
    fn set_frame_focus(&mut self, host: &mut dyn EngineHost, doc: p::DocumentId, at: &p::FocusAt) {
        if doc != self.doc {
            if doc > self.doc {
                self.focus_ahead = Some((doc, at.clone()));
            }
            return;
        }
        let at = match *at {
            p::FocusAt::Here {} => e::FrameFocus::Here,
            p::FocusAt::Child { frame } => e::FrameFocus::Child(frame),
            p::FocusAt::Elsewhere {} => e::FrameFocus::Elsewhere,
        };
        self.page.set_frame_focus(&mut Bridge(host, &self.services), at);
    }
    fn set_rendered(&mut self, host: &mut dyn EngineHost, rendered: bool) {
        self.page.set_rendered(&mut Bridge(host, &self.services), rendered);
    }
    fn set_environment(&mut self, host: &mut dyn EngineHost, env: Arc<Environment>) {
        if env.reduced_motion != self.environment.reduced_motion {
            self.page.set_reduced_motion(&mut Bridge(host, &self.services), env.reduced_motion);
        }
        self.environment = env;
    }
    fn share(&mut self, page: p::PageId) -> Option<rsm_webapi::Agent> {
        self.page.share(page)
    }
    fn lend_agent(&mut self, agent: &mut Option<rsm_webapi::Agent>, page: p::PageId) {
        if let Some(a) = agent.take() {
            self.page.lend_agent(a, page);
        }
    }
    fn return_agent(&mut self, agent: &mut Option<rsm_webapi::Agent>) {
        if let Some(a) = self.page.return_agent() {
            *agent = Some(a);
        }
    }
    fn lend_peer(&mut self) {
        self.page.lend_peer();
    }
    fn return_peer(&mut self, host: &mut dyn EngineHost, now: Instant) -> Option<Instant> {
        let at = self.page.return_peer(now);
        // Lo que su ventana pidio a los servicios (almacenamiento, cookies) sale ya. Sin despertar
        // al bucle: con `at` ya sabe cuando volver, y despertar a todas en cada devolucion no
        // acabaria nunca.
        self.flush(host);
        at
    }
    fn unload_document(&mut self, host: &mut dyn EngineHost) {
        // Con los servicios aun del documento que se va: sus oyentes ven sus propios datos.
        // Se va: sus oyentes leen la copia que tiene, sin esperar al navegador.
        self.services.borrow_mut().jar.hold();
        self.page.unload_document(&mut Bridge(host, &self.services));
        // Sus escrituras (las de los oyentes y las que esperaban turno) salen ya, aun en su
        // nombre, sin esperar al ritmo: el navegador las acepta del documento recien retirado
        // hasta un tope. Lo demas que quede se descarta al preparar los servicios del siguiente.
        let mut s = self.services.borrow_mut();
        let mut sent = 0;
        while let Some(m) = s.out.pop_front() {
            if sent == p::limits::MAX_RETIRED_WRITES {
                break;
            }
            // Los permisos que pedia se quedan sin pedir.
            sent += usize::from(s.deliver(m, host).is_none());
        }
        s.out.clear();
    }
    fn load_document(&mut self, host: &mut dyn EngineHost, doc: p::DocumentId, response: &p::ResponseHead, _secure_context: bool) {
        self.timing = Some((Instant::now(), false));
        // Lo que quedara del documento anterior ya no se envia en nombre del nuevo.
        self.access_requests.clear();
        self.permission_requests.clear();
        let ctx = self.context.take().filter(|c| c.doc == doc);
        let mut origin = rsm_url::Url::parse(&response.url).map(|u| u.origin()).ok();
        let mut cookies_blocked = false;
        let mut tab = host.page();
        if let Some(f) = self.frame.take().filter(|f| f.doc == doc) {
            cookies_blocked = f.cookies_blocked;
            tab = f.tab;
            // El origen de un marco lo fija el navegador: puede ser opaco o el de quien lo contiene.
            origin = Some(rsm_url::Url::parse(&f.origin).map_or_else(|_| rsm_url::Origin::new_opaque(), |u| u.origin()));
            self.page.set_frame(e::FrameOptions {
                depth: f.depth,
                ancestor_origins: f.ancestors,
                origin: f.origin,
                base: f.base,
                name: f.name,
                no_scrollbars: f.look.no_scrollbars,
                margin: f.look.margin,
            });
        }
        // El `sandbox` del documento lo dice el navegador; tambien el de nivel superior.
        let flags = ctx.as_ref().map_or(0, |c| c.sandbox);
        let opaque = !p::sandbox::allows(flags, p::sandbox::SAME_ORIGIN);
        if opaque {
            origin = Some(rsm_url::Origin::new_opaque());
        }
        self.page.set_sandbox(opaque, !p::sandbox::allows(flags, p::sandbox::FORMS));
        self.page.set_sandbox_navigation(p::sandbox::navigation(flags));
        self.doc = doc;
        self.page.set_window_context(self.opened.take().filter(|w| w.0 == doc).map(|w| w.1));
        self.scroll.load(&mut self.page, ctx.as_ref().and_then(|c| c.history.scroll));
        self.page.starts_at_entry(ctx.as_ref().map_or(0, |c| crate::history::document_index(&c.history)));
        self.forms.load(&mut self.page, ctx.as_ref().map(|c| c.history.form.clone()).unwrap_or_default());
        let script = {
            let mut s = self.services.borrow_mut();
            s.gl = (host.page(), doc);
            s.features = ctx.as_ref().map_or(0, |c| c.features);
            // Solo pruebas: sonda de aislamiento de los videos (ver `webgl::ENV_PROBE`). No se
            // compila en el binario normal.
            #[cfg(feature = "pruebas")]
            if response.url.ends_with("/sonda-video")
                && std::env::var_os(super::webgl::ENV_PROBE).is_some()
                && let Some(link) = super::webgl::link()
            {
                let page = host.page();
                // `/propio/`: con su video; `/mezcla/`: con el suyo y otro de otro origen sin CORS.
                let mixed = response.url.contains("/mezcla/");
                let control = mixed || response.url.contains("/propio/");
                std::thread::spawn(move || {
                    // Despues de que el documento ponga su propio titulo.
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    link.probe_foreign_videos(page, doc, control, if mixed { 10 } else { 0 });
                });
            }
            s.out.clear();
            s.local = Default::default();
            (s.storage_allowed, s.cookies_allowed) = (false, false);
            s.session_synced = false;
            (s.third_party, s.access) = (cookies_blocked, false);
            s.jar.load(String::new());
            s.permissions = ctx.as_ref().map_or(0, |c| c.permissions);
            match ctx {
                Some(c) => {
                    self.page.set_visited_links(c.visited);
                    s.origin = origin.as_ref().map(|o| o.serialize()).unwrap_or_default();
                    s.storage_allowed = c.enabled && !c.data_blocked && origin.as_ref().is_some_and(|o| !o.is_opaque());
                    // Bloqueadas por ser de terceros: el navegador solo manda las particionadas.
                    s.cookies_allowed = c.cookies_allowed;
                    s.jar.load(c.cookies);
                    s.history = crate::history::list(c.history);
                    s.history.length = c.history_length;
                    if s.storage_allowed {
                        s.local = area::open(&s.origin, s.third_party, c.local);
                    }
                    if let Some(items) = c.session {
                        s.session_synced = true;
                        // Lo que esta pagina ya tenga manda: mientras vive, solo ella lo escribe.
                        let bytes = items.iter().map(|i| i.0.len() + i.1.len()).sum();
                        let origin = s.origin.clone();
                        s.session.entry(origin).or_insert_with(|| (items.into_iter().collect(), bytes));
                    }
                    c.enabled.then(|| e::ScriptOptions {
                        canvas_noise: true,
                        // Por delante de los scripts en el reparto, como el hilo del mezclador.
                        audio_thread: Some(|| {
                            let _ = rsm_sys::process::set_audio_thread();
                        }),
                        pdf_viewer: self.environment.pdf_viewer,
                        services: self.services.clone(),
                        referrer: c.referrer,
                        languages: if self.environment.languages.is_empty() { vec!["en-US".into(), "en".into()] } else { self.environment.languages.clone() },
                        cookies_allowed: c.cookies_allowed,
                        data_blocked: c.data_blocked,
                        budget: budget(tab),
                        heap_bytes: JS_HEAP,
                        task_time: JS_TASK_TIME,
                        // Regla 9: el presupuesto de una tarea cuenta CPU del hilo, no reloj de pared.
                        budget_clock: Some(|| rsm_sys::process::current_thread_cpu_time().ok()),
                        time_origin_ms: c.time_origin_ms as f64,
                        navigation: rsm_webapi::NavigationTiming {
                            response: web_timing(&c.navigation),
                            body: Default::default(),
                            kind: c.navigation_kind.min(2) as u8,
                            redirects: c.redirects,
                        },
                        cross_origin_isolated: c.cross_origin_isolated,
                        time_zone: self.environment.time_zone.iter().map(|c| e::TimeChange { from_ms: c.0, offset_min: c.1 }).collect(),
                    })
                }
                None => {
                    self.page.set_visited_links(Vec::new());
                    None
                }
            }
        };
        self.page.load_document(&mut Bridge(host, &self.services), &head(response), script);
        if let Some((_, at)) = self.focus_ahead.take().filter(|f| f.0 == doc) {
            self.set_frame_focus(host, doc, &at);
        }
    }
    fn document_data(&mut self, host: &mut dyn EngineHost, data: &[u8]) {
        self.page.document_data(&mut Bridge(host, &self.services), data);
    }
    fn document_end(&mut self, host: &mut dyn EngineHost, error: Option<p::NetErrorCode>) {
        self.page.document_end(&mut Bridge(host, &self.services), error.is_some());
    }
    fn fetch_response(&mut self, host: &mut dyn EngineHost, id: p::RequestId, h: &p::ResponseHead) {
        self.page.fetch_response(&mut Bridge(host, &self.services), id, &head(h));
    }
    fn upload_sent(&mut self, host: &mut dyn EngineHost, id: p::RequestId, sent: u64) {
        self.page.upload_sent(&mut Bridge(host, &self.services), id, sent);
    }
    fn files_chosen(&mut self, host: &mut dyn EngineHost, request: u32, files: Option<Vec<p::FileInfo>>, more: bool) {
        let files = files.map(|f| {
            f.into_iter()
                .map(|f| e::ChosenFile { id: f.id, name: f.name, relative: f.relative, size: f.size, modified: f.modified as f64, mime: f.mime })
                .collect()
        });
        self.page.files_chosen(&mut Bridge(host, &self.services), request, files, more);
    }
    fn file_data(&mut self, host: &mut dyn EngineHost, request: u32, data: Option<Vec<u8>>) {
        self.page.file_data(&mut Bridge(host, &self.services), request, data);
    }
    fn fetch_data(&mut self, host: &mut dyn EngineHost, id: p::RequestId, data: &[u8]) {
        self.page.fetch_data(&mut Bridge(host, &self.services), id, data);
    }
    fn resource_timing(&mut self, _host: &mut dyn EngineHost, id: p::RequestId, timing: Option<&p::ResourceTiming>, body: Option<&p::BodyTiming>) {
        // Decimas de milisegundo a milisegundos; la linea de tiempo los acota a su reloj.
        // Las peticiones se numeran por pagina: el estimador de red del proceso las distingue
        // tambien por la pagina (una coincidencia solo pierde una observacion).
        let key = (self as *const Self as usize as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(id);
        if let Some(t) = timing {
            let t = web_timing(t);
            let mark = |i: usize| t.marks.get(i).copied().unwrap_or(0.0);
            rsm_webapi::netinfo::observe_head(key, mark(8), mark(10), t.from_cache);
            self.page.resource_timing(id, t);
        }
        if let Some(b) = body {
            rsm_webapi::netinfo::observe_body(key, f64::from(b.response_end) / 10.0, b.transfer_size);
            self.page.body_timing(id, web_body_timing(b));
        }
    }
    fn document_timing(&mut self, _host: &mut dyn EngineHost, body: &p::BodyTiming) {
        self.page.document_timing(web_body_timing(body));
    }
    fn ws_notice(&mut self, host: &mut dyn EngineHost, socket: u32, notice: e::WsNotice) {
        self.page.ws_notice(&mut Bridge(host, &self.services), socket, notice);
    }
    fn fetch_blocked(&mut self, host: &mut dyn EngineHost, id: p::RequestId, blocked: &str) {
        self.page.fetch_blocked(&mut Bridge(host, &self.services), id, blocked);
    }
    fn fetch_end(&mut self, host: &mut dyn EngineHost, id: p::RequestId, error: Option<p::NetErrorCode>) {
        self.page.fetch_end(&mut Bridge(host, &self.services), id, error.is_none());
    }
    fn fullscreen_reply(&mut self, host: &mut dyn EngineHost, id: u32, on: bool) {
        self.page.fullscreen_reply(&mut Bridge(host, &self.services), id, on);
    }
    fn media_menu(&mut self, host: &mut dyn EngineHost, action: p::MediaMenuAction) {
        let action = match action {
            p::MediaMenuAction::Loop => e::MediaMenuAction::Loop,
            p::MediaMenuAction::Controls => e::MediaMenuAction::Controls,
            p::MediaMenuAction::PictureInPicture => e::MediaMenuAction::PictureInPicture,
        };
        self.page.media_menu(&mut Bridge(host, &self.services), action);
    }
    fn media_button(&mut self, host: &mut dyn EngineHost, button: p::MediaButton, position_ms: u64) {
        let button = match button {
            p::MediaButton::Play => e::MediaButton::Play,
            p::MediaButton::Pause => e::MediaButton::Pause,
            p::MediaButton::Stop => e::MediaButton::Stop,
            p::MediaButton::Next => e::MediaButton::Next,
            p::MediaButton::Previous => e::MediaButton::Previous,
            p::MediaButton::SeekTo => e::MediaButton::SeekTo(position_ms),
        };
        self.page.media_button(&mut Bridge(host, &self.services), button);
    }
    fn pointer_lock_reply(&mut self, host: &mut dyn EngineHost, id: u32, result: u8) {
        self.page.pointer_lock_reply(&mut Bridge(host, &self.services), id, result);
    }
    fn picture_in_picture(&mut self, host: &mut dyn EngineHost, player: u32, event: p::PipEvent, width: u32, height: u32) {
        let event = match event {
            p::PipEvent::Refused => e::PictureInPictureEvent::Refused,
            p::PipEvent::Entered => e::PictureInPictureEvent::Entered,
            p::PipEvent::Resized => e::PictureInPictureEvent::Resized,
            p::PipEvent::Left => e::PictureInPictureEvent::Left,
            p::PipEvent::Closed => e::PictureInPictureEvent::Closed,
            p::PipEvent::Toggle => e::PictureInPictureEvent::Toggle,
        };
        self.page.picture_in_picture(&mut Bridge(host, &self.services), player, event, width, height);
    }
    fn frame_fullscreen(&mut self, host: &mut dyn EngineHost, frame: u32, on: bool) {
        self.page.frame_fullscreen(&mut Bridge(host, &self.services), frame, on);
    }
    fn permission_reply(&mut self, host: &mut dyn EngineHost, id: p::RequestId, granted: Option<bool>) {
        if let Some(i) = self.permission_requests.iter().position(|r| r.0 == id) {
            let (_, pid) = self.permission_requests.remove(i);
            self.page.permission_reply(&mut Bridge(host, &self.services), pid, granted);
            return;
        }
        let Some(i) = self.access_requests.iter().position(|r| r.0 == id) else { return };
        let (_, sid) = self.access_requests.remove(i);
        if granted != Some(true) {
            self.page.storage_access_reply(&mut Bridge(host, &self.services), sid, false);
            return;
        }
        // Concedido: la proxima lectura de `document.cookie` ya pregunta con el acceso.
        self.services.borrow_mut().access = true;
        jar::changed();
        self.page.storage_access_reply(&mut Bridge(host, &self.services), sid, true);
    }
    fn resize(&mut self, host: &mut dyn EngineHost, width: u32, height: u32, scale: f32) {
        self.page.resize(&mut Bridge(host, &self.services), width, height, scale);
    }
    fn set_zoom(&mut self, host: &mut dyn EngineHost, zoom: f32) {
        self.page.set_zoom(&mut Bridge(host, &self.services), zoom);
    }
    fn set_screen(&mut self, host: &mut dyn EngineHost, screen: rsm_webapi::ScreenInfo) {
        self.page.set_screen(&mut Bridge(host, &self.services), screen);
    }
    fn timer_due(&self) -> Option<Instant> {
        self.page.timer_due()
    }
    fn set_visible(&mut self, host: &mut dyn EngineHost, visible: bool) {
        if !visible {
            self.forms.report(&self.page, host, true);
        }
        self.page.set_visible(&mut Bridge(host, &self.services), visible);
    }
    fn set_gl_layers(&mut self, host: &mut dyn EngineHost, on: bool) {
        self.page.set_gl_overlay(&mut Bridge(host, &self.services), on);
    }
    fn set_color_scheme(&mut self, host: &mut dyn EngineHost, scheme: p::ColorScheme) {
        self.page.set_dark(&mut Bridge(host, &self.services), scheme == p::ColorScheme::Dark);
    }
    fn input(&mut self, host: &mut dyn EngineHost, event: &p::InputEvent) {
        if let Some(ev) = input(event) {
            self.page.input(&mut Bridge(host, &self.services), &ev);
        }
    }
    fn find(&mut self, host: &mut dyn EngineHost, find_id: u32, text: &str, forward: bool, match_case: bool, find_next: bool) {
        self.page.find(&mut Bridge(host, &self.services), find_id, text, forward, match_case, find_next);
    }
    fn stop_find(&mut self, host: &mut dyn EngineHost, action: p::StopFindAction) {
        let a = match action {
            p::StopFindAction::Clear => e::StopFind::Clear,
            p::StopFindAction::KeepSelection => e::StopFind::KeepSelection,
            p::StopFindAction::ActivateSelection => e::StopFind::Activate,
        };
        self.page.stop_find(&mut Bridge(host, &self.services), a);
    }
    fn clipboard_reply(&mut self, host: &mut dyn EngineHost, request: u32, outcome: e::ClipboardOutcome) {
        // `permissions.query` cuenta lo que se acaba de decidir: solo una lectura trae contenido.
        let read = match &outcome {
            e::ClipboardOutcome::Ok(c) if *c != e::Clipboard::default() => Some(true),
            e::ClipboardOutcome::Blocked => Some(false),
            _ => None,
        };
        if let Some(read) = read {
            let mut s = self.services.borrow_mut();
            s.permissions = p::decisions::with(s.permissions, p::PermissionKind::ClipboardRead, Some(read));
        }
        self.page.clipboard_reply(&mut Bridge(host, &self.services), request, &outcome);
    }
    fn edit(&mut self, host: &mut dyn EngineHost, command: p::EditCommand, command_id: u32, data: Option<&e::Clipboard>) {
        use p::EditCommand as C;
        let c = match command {
            C::Undo => e::EditCommand::Undo,
            C::Redo => e::EditCommand::Redo,
            C::Cut => e::EditCommand::Cut,
            C::Copy => e::EditCommand::Copy,
            C::Paste => e::EditCommand::Paste,
            C::Delete => e::EditCommand::Delete,
            C::SelectAll => e::EditCommand::SelectAll,
            C::Unselect => e::EditCommand::Unselect,
        };
        self.page.edit(&mut Bridge(host, &self.services), c, command_id, data);
    }
    fn stop(&mut self, host: &mut dyn EngineHost) {
        self.page.stop(&mut Bridge(host, &self.services));
    }
    fn test_eval(&mut self, host: &mut dyn EngineHost, code: &str) {
        use rsm_engine::host::Host as _;
        let (level, text) = match self.page.eval(&mut Bridge(host, &self.services), code) {
            Some(Ok(v)) => (e::ConsoleLevel::Log, format!("[js] {v}")),
            Some(Err(x)) => (e::ConsoleLevel::Error, format!("[js] {x}")),
            None => (e::ConsoleLevel::Warn, "[js] el documento no ejecuta scripts".to_string()),
        };
        Bridge(host, &self.services).console(level, &text, "", 0);
    }
    fn freeze(&mut self, host: &mut dyn EngineHost) -> bool {
        let ok = self.page.freeze(&mut Bridge(host, &self.services));
        self.flush(host);
        ok
    }
    fn session_storage_changed(&mut self, items: Vec<(String, String)>) {
        let mut s = self.services.borrow_mut();
        if s.session_synced {
            let origin = s.origin.clone();
            let bytes = items.iter().map(|i| i.0.len() + i.1.len()).sum();
            s.session.insert(origin, (items.into_iter().collect(), bytes));
        }
    }
    fn thaw(&mut self, host: &mut dyn EngineHost) {
        self.page.thaw(&mut Bridge(host, &self.services));
    }
    fn before_unload(&mut self, host: &mut dyn EngineHost) -> bool {
        // Las escrituras pueden salir entretanto: se cuentan las peticiones de acceso, no los sitios.
        let access = |s: &Services| s.out.iter().filter(|m| matches!(m, Out::StorageAccess(_))).count();
        let before = access(&self.services.borrow());
        let wants = self.page.before_unload(&mut Bridge(host, &self.services));
        // Tampoco sale lo que pidio entonces al usuario (`requestStorageAccess`).
        let mut s = self.services.borrow_mut();
        let mut i = 0;
        s.out.retain(|m| {
            if !matches!(m, Out::StorageAccess(_)) {
                return true;
            }
            i += 1;
            i <= before
        });
        drop(s);
        wants
    }
    fn restore_same_document(&mut self, host: &mut dyn EngineHost, url: &str, index: u32, history: rsm_protocol::HistoryView, user: bool, cancelable: bool) {
        if let Some(at) = history.scroll {
            self.page.remember_scroll(index, at);
        }
        self.page.traverse(&mut Bridge(host, &self.services), url, index, Some(crate::history::list(history)), user, cancelable);
    }
    fn report_forms(&mut self, host: &mut dyn EngineHost) {
        self.forms.report(&self.page, host, true);
    }
    fn traversal_leaving(&mut self, host: &mut dyn EngineHost, key: &str) {
        self.forms.report(&self.page, host, true);
        self.page.leaving(&mut Bridge(host, &self.services), key);
    }
    fn history_listed(&mut self, host: &mut dyn EngineHost, history: rsm_protocol::HistoryView) {
        self.page.history_listed(&mut Bridge(host, &self.services), crate::history::list(history));
    }
    /// Envia, a ritmo acotado, lo que los scripts dejaron pendiente; con scripts, ademas, un `tick` en la siguiente vuelta. Sin ellos
    /// hace falta uno si queda por contar lo escrito en los formularios: nada mas lo pediria.
    fn settle(&mut self, host: &mut dyn EngineHost) {
        self.flush(host);
        if self.page.scripted() || self.forms.due().is_some() {
            (self.waker)();
        }
    }
    fn tick(&mut self, host: &mut dyn EngineHost, now: Instant) -> Option<Instant> {
        let next = self.page.tick(&mut Bridge(host, &self.services), now);
        self.note_complete(host);
        self.flush(host);
        [next, self.pending(), self.forms.due()].into_iter().flatten().min()
    }
    fn commit(&mut self, host: &mut dyn EngineHost) -> Option<rsm_engine::Commit> {
        let out = self.page.commit(&mut Bridge(host, &self.services));
        if let Some((since, first)) = &mut self.timing
            && !*first
            && out.as_ref().and_then(|c| c.frame.as_ref()).is_some_and(|f| !f.list.items.is_empty())
        {
            *first = true;
            note(host, "primer pintado", *since);
        }
        self.note_complete(host);
        out
    }
    fn scrolled(&mut self, host: &mut dyn EngineHost, to: (f32, f32), serial: u32) {
        self.page.scrolled(&mut Bridge(host, &self.services), to, serial);
    }
    fn wheel_seen(&mut self, host: &mut dyn EngineHost, event: &p::InputEvent) {
        if let Some(ev) = input(event) {
            self.page.wheel_seen(&mut Bridge(host, &self.services), &ev);
        }
    }
    fn memory_bytes(&self) -> usize {
        self.page.memory_bytes()
    }
    fn collect_garbage(&mut self) {
        self.page.collect_garbage();
    }
    fn script_heap_bytes(&mut self) -> usize {
        self.page.script_heap_bytes()
    }
}

/// Orden de `BroadcastChannel` o Web Locks para el navegador. `None` si no pasaria su
/// validacion (el navegador expulsaria al renderer): la pagina ya no deberia haberla dado.
fn coord_msg(op: rsm_webapi::CoordOp) -> Option<super::engine::CoordMsg> {
    use super::engine::CoordMsg as M;
    use rsm_protocol::{BroadcastOp as B, LockOp as L};
    use rsm_webapi::CoordOp as O;
    let m = match op {
        O::Open { channel, name } => M::Broadcast(B::Open { channel, name }),
        O::Close { channel } => M::Broadcast(B::Close { channel }),
        O::Post { channel, data } => M::Broadcast(B::Post { channel, data: rsm_protocol::Bytes(data) }),
        O::Delivered { bytes } => M::Broadcast(B::Delivered { bytes }),
        O::Request { id, name, exclusive, if_available, steal } => M::Locks(L::Request { id, name, exclusive, if_available, steal }),
        O::Release { id } => M::Locks(L::Release { id }),
        O::Query { id } => M::Locks(L::Query { id }),
        O::SnapshotRead => M::Locks(L::SnapshotRead {}),
        O::Gone => M::Gone,
    };
    let ok = match &m {
        // Los datos de un envio grande salen en trozos (`outbox`).
        M::Broadcast(B::Post { data, .. }) => data.0.len() <= p::limits::MAX_WINDOW_MESSAGE,
        M::Broadcast(b) => b.is_valid(),
        M::Locks(l) => l.is_valid(),
        M::Gone => true,
    };
    ok.then_some(m)
}

/// Novedad de Web Locks del navegador, para la pagina.
pub(super) fn lock_event(ev: p::LockEvent) -> rsm_webapi::CoordEvent {
    use rsm_webapi::CoordEvent as C;
    let entries = |l: Vec<p::LockInfo>| l.into_iter().map(|i| rsm_webapi::LockEntry { name: i.name, exclusive: i.exclusive, client: i.client }).collect();
    match ev {
        p::LockEvent::Granted { id } => C::Granted(id),
        p::LockEvent::NotAvailable { id } => C::NotAvailable(id),
        p::LockEvent::Stolen { id } => C::Stolen(id),
        p::LockEvent::Failed { id } => C::Failed(id),
        p::LockEvent::Snapshot { id, held, pending } => C::Snapshot { id, held: entries(held), pending: entries(pending) },
    }
}

/// Codec de una pista de Media Source Extensions en el protocolo.
fn mse_codec(c: e::MseCodec) -> u8 {
    match c {
        e::MseCodec::H264 => p::MSE_CODEC_H264,
        e::MseCodec::Hevc => p::MSE_CODEC_HEVC,
        e::MseCodec::Aac => p::MSE_CODEC_AAC,
        e::MseCodec::Vp9 => p::MSE_CODEC_VP9,
        e::MseCodec::Opus => p::MSE_CODEC_OPUS,
        e::MseCodec::Flac => p::MSE_CODEC_FLAC,
        e::MseCodec::Mp3 => p::MSE_CODEC_MP3,
        e::MseCodec::Vorbis => p::MSE_CODEC_VORBIS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_endless_remove_still_reaches_the_player() {
        for (start, end) in [(0, i64::MAX), (i64::MIN, i64::MAX), (7, 3), (0, 10_000_000_000_000_000)] {
            assert!(remove_op(1, start, end).is_valid(), "{start} {end}");
        }
        assert_eq!(remove_op(1, 5, 9), p::MseOp::Remove { track: 1, start: 5, end: 9 });
    }

    #[test]
    fn storage_copy_enforces_quota_and_queues_writes() {
        use e::ScriptServices;
        let mut s = Services { storage_allowed: true, origin: "https://a.test".into(), ..Services::default() };
        assert_eq!(s.storage(false, e::StorageOp::Set("k", "v")), Ok(e::StorageReply::Done));
        assert_eq!(s.storage(false, e::StorageOp::Set("k", "v")), Ok(e::StorageReply::Done));
        assert_eq!(s.out.len(), 1, "una escritura igual no se repite");
        assert_eq!(s.storage(false, e::StorageOp::Get("k")), Ok(e::StorageReply::Value(Some("v".into()))));
        let big = "x".repeat(STORAGE_QUOTA);
        assert_eq!(s.storage(false, e::StorageOp::Set("g", &big)), Err(e::StorageError::Quota));
        // La sesion no sale del proceso.
        assert_eq!(s.storage(true, e::StorageOp::Set("s", "1")), Ok(e::StorageReply::Done));
        assert_eq!(s.out.len(), 1);
        assert_eq!(s.storage(false, e::StorageOp::Clear), Ok(e::StorageReply::Done));
        assert!(matches!(s.out.back(), Some(Out::Storage(area::Write { op: p::StorageOp::Clear {}, .. }))) && s.out.len() == 1);
        s.storage_allowed = false;
        assert_eq!(s.storage(false, e::StorageOp::Keys), Err(e::StorageError::Denied));
    }
}
