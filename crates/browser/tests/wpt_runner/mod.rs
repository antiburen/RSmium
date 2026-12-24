//! Corredor de web-platform-tests sobre los procesos del navegador: el intermediario de red y sus
//! renderers en sandbox, sin ventanas, con los marcos cargandose de verdad desde el proxy de
//! `server`. Cada pestana lleva su historial con las reglas del navegador (`rsmium::app::tab`),
//! sin cache de ida y vuelta, y los clics de `test_driver` entran como los del raton. Un archivo
//! acaba cuando el arnes de la pagina termina; si no, con un fallo con nombre ([`End`]).

mod server;

use crate::wptserve::files::{collect, variants_in};
use rsm_net::{Client, Config, Proxy, Request};
use rsm_protocol::{InputEvent, Modifiers, MouseButton};
use rsm_url::Url;
use rsmium::app::tab::{Entry, Tab as SessionTab, Transition};
use rsmium::history::EntryState;
use rsmium::host::fonts::FontShare;
use rsmium::host::{HostConfig, NetContext, PageEvent, PageNavigation, PageOptions, Processes, SiteKey, Traversal};
use rsmium::storage::LocalStorage;
use server::{REPORT_PATH, Server, Tls, host_names};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const ORIGIN: &str = "http://web-platform.test";
const SECURE_ORIGIN: &str = "https://web-platform.test";
/// Las carpetas que corren con los service workers encendidos, y con ellas sus paginas `.https.`.
const SERVICE_WORKERS: &str = "service-workers/";
const MAX_ERRORS: usize = 8;
/// Sin ninguna novedad durante este tiempo, la pagina no va a avanzar. Solo decide cuanto se
/// tarda en dar por colgado un archivo que no acaba: uno que acaba no depende de el.
const QUIET: Duration = Duration::from_secs(15);
/// Tope de un archivo que no para de hacer cosas (el doble con `timeout=long`).
const CAP: Duration = Duration::from_secs(90);
/// Cuanto se espera al informe tras decir al arnes que se acabo el tiempo.
const GRACE: Duration = Duration::from_secs(15);

/// El informe: se sirve como `testharnessreport.js`. En nuestro navegador va por la consola, en
/// trozos; en otro (`{post}`), con una peticion al servidor, y el plazo lo pone su propio arnes.
const REPORT: &str = r#"
(function () {
  var post = {post};
  setup({ output: false, explicit_timeout: !post });
  if (window !== window.top) return;
  var log = console.log.bind(console), Xhr = XMLHttpRequest, now = Date.now, later = window.setTimeout.bind(window);
  var esc = function (s) {
    return String(s).replace(/[^\x21-\x7e]|[%;,]/g, function (c) { return '%' + ('000' + c.charCodeAt(0).toString(16)).slice(-4); });
  };
  var done = 0, said = 0;
  if (!post) log('@wpt s');
  // Una linea de avance por segundo como mucho: una por subprueba agotaba el cupo de consola del
  // renderer, y lo que se perdia era el informe.
  add_result_callback(function () {
    done++;
    if (!post && now() - said >= 1000) { said = now(); log('@wpt t ' + done); }
  });
  add_completion_callback(function (tests, status) {
    var data = [status.status + ',' + esc(status.message || '')];
    for (var i = 0; i < tests.length; i++) {
      var t = tests[i];
      data.push(t.status + ',' + esc(t.name) + ',' + esc(String(t.message || '').slice(0, 300)));
    }
    data = data.join(';');
    if (post) {
      var x = new Xhr();
      x.open('POST', '{path}');
      x.send(data);
      return;
    }
    // Entero en pocas lineas grandes (la consola corta una a los 4096), sin depender de las
    // anteriores, y por tandas que caben en el cupo si es enorme.
    var size = 4000, parts = Math.max(1, Math.ceil(data.length / size));
    var send = function (k) {
      for (var n = 0; k < parts && n < 100; k++, n++) log('@wpt c ' + k + ' ' + parts + ' ' + data.slice(k * size, (k + 1) * size));
      if (k < parts) later(function () { send(k); }, 2500);
    };
    // Si algo se pierde, el corredor lo pide otra vez.
    window.__wptAgain = function () { log('@wpt lost'); send(0); };
    send(0);
  });
})();
"#;

/// `testdriver-vendor.js`: la pagina dice donde pide el clic (en coordenadas de la ventana,
/// pasando por sus marcos del mismo origen) y el corredor lo da con el raton.
const TESTDRIVER: &str = r#"
(function () {
  if (!window.test_driver_internal) return;
  var log = console.log.bind(console);
  test_driver_internal.click = function (element, at) {
    var x = at.x, y = at.y, w = element.ownerDocument.defaultView;
    while (w !== w.top) {
      var f = w.frameElement;
      if (!f) return Promise.reject(new Error('test_driver: clic en un marco de otro origen, sin cubrir'));
      var r = f.getBoundingClientRect(), s = f.ownerDocument.defaultView.getComputedStyle(f);
      x += r.left + f.clientLeft + (parseFloat(s.paddingLeft) || 0);
      y += r.top + f.clientTop + (parseFloat(s.paddingTop) || 0);
      w = f.ownerDocument.defaultView;
    }
    var q = w.__rsmClicks || (w.__rsmClicks = {});
    var id = Math.random().toString(36).slice(2);
    return new Promise(function (done) {
      q[id] = done;
      log('@wpt k ' + id + ' ' + Math.round(x) + ' ' + Math.round(y));
    });
  };
})();
"#;

#[derive(Clone, Default)]
pub struct Options {
    /// Argumentos con los que el binario de prueba hace de renderer y de proceso de medios.
    pub renderer_args: Vec<std::ffi::OsString>,
    pub media_args: Vec<std::ffi::OsString>,
    /// Archivos a la vez.
    pub threads: usize,
    /// Otro navegador (Chrome) en lugar del nuestro, para comparar: su ejecutable y una carpeta
    /// para sus perfiles temporales, que se borran.
    pub other: Option<(PathBuf, PathBuf)>,
    pub verbose: bool,
}

impl Options {
    /// El navegador que corre las pruebas, para la cabecera de los informes.
    pub fn browser(&self) -> String {
        match &self.other {
            Some((exe, _)) => format!("OTRO NAVEGADOR ({}), no rsmium", exe.file_name().unwrap_or_default().to_string_lossy()),
            None => "rsmium".to_string(),
        }
    }
}

/// Como acabo un archivo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// El arnes de la pagina termino por si solo.
    Complete,
    /// El arnes termino, pero su informe no llego entero ni al pedirlo otra vez.
    Lost,
    /// Nada nuevo durante [`QUIET`].
    Quiet,
    /// Seguia haciendo cosas al llegar a [`CAP`].
    Cap,
    /// El renderer dejo de contestar.
    Unresponsive,
    Crashed(String),
    /// El navegador mato al renderer por un mensaje que no admite.
    Violation(String),
    LoadFailed(String),
}

impl std::fmt::Display for End {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            End::Complete => f.write_str("completo"),
            End::Lost => f.write_str("informe perdido"),
            End::Quiet => f.write_str("colgado: sin actividad"),
            End::Cap => f.write_str("colgado: actividad sin fin"),
            End::Unresponsive => f.write_str("renderer sin respuesta"),
            End::Crashed(r) => write!(f, "renderer caido: {r}"),
            End::Violation(v) => write!(f, "violacion de protocolo: {v}"),
            End::LoadFailed(e) => write!(f, "no cargo: {e}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Subtest {
    /// Estados de testharness: 0 bien, 1 fallo, 2 tiempo agotado, 3 sin ejecutar, 4 precondicion.
    pub status: u8,
    pub name: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct FileResult {
    pub url: String,
    pub end: End,
    /// Estado del arnes (0 bien, 1 error, 2 tiempo agotado), si dio su informe.
    pub harness: Option<u8>,
    pub message: String,
    pub tests: Vec<Subtest>,
    /// Lo que la pagina pidio y el corredor no cubre.
    pub notes: BTreeSet<String>,
    /// Errores de la consola de la pagina y de sus marcos (los primeros [`MAX_ERRORS`]).
    pub errors: BTreeSet<String>,
    pub seconds: f64,
}

impl FileResult {
    pub fn passed(&self) -> usize {
        self.tests.iter().filter(|t| t.status == 0).count()
    }
}

/// Un archivo (o una variante) por ejecutar.
struct Job {
    url: String,
    overlay: HashMap<String, (String, Vec<u8>)>,
    long: bool,
    /// Se carga por `https`.
    secure: bool,
    service_workers: bool,
}

impl Job {
    fn address(&self) -> String {
        format!("{}{}", if self.secure { SECURE_ORIGIN } else { ORIGIN }, self.url)
    }
}

/// Lo que se ha visto en las carpetas y no se ejecuta.
#[derive(Debug, Default)]
pub struct Skipped {
    /// Sin `testharness.js`: comparaciones de imagen, pruebas de caida y manuales.
    pub no_harness: Vec<String>,
    /// `.https.` fuera de [`SERVICE_WORKERS`]: sus suelos se midieron sin ellas.
    pub https: Vec<String>,
    /// Los de [`SESSION_RANDOM`].
    pub session_random: Vec<String>,
}

/// Archivos cuyo resultado cambia de una sesion a otra porque comparan pixeles exactos de un
/// lienzo, y el navegador los perturba con una clave al azar contra la huella digital.
const SESSION_RANDOM: [&str; 1] = ["webmessaging/postMessage_cross_domain_image_transfer_2d.sub.htm"];

fn jobs(root: &Path, dirs: &[String], other: bool) -> (VecDeque<Job>, Skipped) {
    let report = REPORT.replace("{post}", if other { "true" } else { "false" }).replace("{path}", REPORT_PATH);
    let mut jobs = VecDeque::new();
    let mut skipped = Skipped::default();
    for d in dirs {
        let mut files = Vec::new();
        let start = root.join(d.trim());
        if start.is_file() {
            files.push(start);
        } else {
            collect(&start, &mut files);
        }
        for f in files {
            let rel = f.strip_prefix(root).unwrap_or(&f).to_string_lossy().replace('\\', "/");
            let src = String::from_utf8_lossy(&std::fs::read(&f).unwrap_or_default()).into_owned();
            if SESSION_RANDOM.contains(&rel.as_str()) {
                skipped.session_random.push(rel);
                continue;
            }
            let service_workers = rel.starts_with(SERVICE_WORKERS);
            if !service_workers && rel.rsplit('/').next().is_some_and(|n| n.contains(".https.")) {
                skipped.https.push(rel);
                continue;
            }
            if !rel.ends_with(".js") && !src.contains("testharness.js") {
                skipped.no_harness.push(rel);
                continue;
            }
            let long = src.contains("META: timeout=long") || (src.contains("name=\"timeout\"") || src.contains("name=timeout")) && src.contains("long");
            for (url, html, extra) in variants_in(root, &f, service_workers) {
                let secure = url.contains(".https.") || url.contains(".any.serviceworker.");
                let mut overlay: HashMap<String, (String, Vec<u8>)> =
                    extra.into_iter().map(|(p, body)| (p, ("text/javascript".to_string(), body.into_bytes()))).collect();
                overlay.insert("/resources/testharnessreport.js".into(), ("text/javascript".into(), report.clone().into_bytes()));
                if !other {
                    overlay.insert("/resources/testdriver-vendor.js".into(), ("text/javascript".into(), TESTDRIVER.into()));
                }
                if let Some(html) = html {
                    overlay.insert(url.split('?').next().unwrap_or("").into(), ("text/html; charset=utf-8".into(), html.into_bytes()));
                }
                jobs.push_back(Job { url, overlay, long, secure, service_workers });
            }
        }
    }
    (jobs, skipped)
}

fn unescape(s: &str) -> String {
    let mut units = Vec::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '%' {
            let hex: String = chars.by_ref().take(4).collect();
            units.push(u16::from_str_radix(&hex, 16).unwrap_or(0xfffd));
        } else {
            let mut b = [0; 2];
            units.extend_from_slice(c.encode_utf16(&mut b));
        }
    }
    String::from_utf16_lossy(&units)
}

/// El informe entero: estado del arnes y subpruebas.
fn parse_report(data: &str) -> Option<(u8, String, Vec<Subtest>)> {
    let mut records = data.split(';');
    let (status, message) = records.next()?.split_once(',')?;
    let tests = records
        .filter_map(|r| {
            let mut f = r.split(',');
            Some(Subtest { status: f.next()?.parse().ok()?, name: unescape(f.next()?), message: unescape(f.next()?) })
        })
        .collect();
    Some((status.parse().ok()?, unescape(message), tests))
}

/// Trozos del informe que han ido llegando por la consola.
#[derive(Default)]
struct Report {
    parts: BTreeMap<usize, String>,
    total: usize,
    /// El arnes habia terminado y hubo que pedirle el informe otra vez.
    again: bool,
    /// El renderer dijo que descarto mensajes.
    dropped: bool,
}

impl Report {
    fn read(&mut self, console: &[String]) {
        for line in console.iter().filter(|l| !l.starts_with("[marco] ")) {
            self.again |= line.contains("@wpt lost");
            self.dropped |= line.contains("console messages were dropped");
            let Some((_, rest)) = line.split_once("@wpt c ") else { continue };
            let mut f = rest.splitn(3, ' ');
            let (Some(k), Some(n), data) = (f.next().and_then(|x| x.parse().ok()), f.next().and_then(|x| x.parse().ok()), f.next().unwrap_or("")) else {
                continue;
            };
            self.total = n;
            self.parts.insert(k, data.to_string());
        }
    }

    fn whole(&self) -> Option<String> {
        (self.total > 0 && self.parts.len() == self.total).then(|| self.parts.values().cloned().collect())
    }

    /// Sin informe entero: se perdio, si algo dice que la pagina lo habia mandado.
    fn lost(&self) -> bool {
        self.again || self.dropped || !self.parts.is_empty()
    }
}

/// La pestana de un archivo y lo que el corredor hace por la interfaz del navegador.
struct Tab {
    procs: Processes,
    net: NetContext,
    page: u32,
    /// Las ventanas que abre la pagina, cada una con su pestana: su numero y su pagina.
    popups: HashMap<u64, u32>,
    /// Lo que el navegador guarda de cada pestana: el historial y su `sessionStorage`.
    sessions: HashMap<u64, (SessionTab, Arc<LocalStorage>)>,
    /// Lo que falta por cargar, una navegacion por pestana: se atiende despues de los demas
    /// eventos, como en el navegador (que la pide aparte y la pagina aun puede detenerla).
    pending: BTreeMap<u64, Pending>,
    /// Lo que una pagina pidio y la deja, mientras contestan sus oyentes de `beforeunload`.
    leaving: HashMap<u32, PageEvent>,
}

struct Pending {
    request: Request,
    transition: Transition,
    replace: bool,
}

/// La pestana del archivo que se ejecuta.
const MAIN_TAB: u64 = 1;

impl Tab {
    fn options(net: &NetContext, key: SiteKey) -> PageOptions {
        PageOptions { key, net: net.clone(), width: 800, height: 600, scale: 1.0, zoom: 1.0, visible: true }
    }

    fn page_of(&self, tab: u64) -> Option<u32> {
        if tab == MAIN_TAB { Some(self.page) } else { self.popups.get(&tab).copied() }
    }

    /// La pestana que muestra `page`; `None` si es la de un marco.
    fn tab_of(&self, page: u32) -> Option<u64> {
        if page == self.page { Some(MAIN_TAB) } else { self.popups.iter().find(|p| *p.1 == page).map(|p| *p.0) }
    }

    /// Pide un documento de nivel superior y lo entrega al renderer de su sitio, en la pestana
    /// `tab` (con su pagina si sirve) y en su historial.
    fn load(&mut self, tab: u64, request: Request, transition: Transition, replace: bool) -> Result<(), String> {
        let (head, body, _) = self.net.client.fetch(request).collect().map_err(|e| format!("{e:?}"))?;
        let content_type = head.headers.get("content-type").unwrap_or("").to_string();
        let old = self.page_of(tab);
        // Como la aplicacion, un documento sin su origen va en otro proceso: el navegador no lo
        // carga en el de los que lo tienen.
        let mut key = SiteKey::for_url(&head.url, false);
        key.sandboxed = self.procs.tab_document_key(tab, &head, false).sandboxed;
        let fits = old.filter(|p| self.procs.page_key(*p).is_some_and(|k| k.fits(&head.url, &content_type) && k.sandboxed == key.sandboxed));
        let page = match fits {
            Some(p) => p,
            None => {
                let new = self.procs.create_page(Tab::options(&self.net, key))?;
                if let Some(old) = old {
                    self.procs.close_page(old);
                }
                new
            }
        };
        if tab == MAIN_TAB {
            self.page = page;
        } else {
            self.popups.insert(tab, page);
        }
        self.procs.tab_page(tab, page);
        let (history, storage) = self.sessions.entry(tab).or_insert_with(|| (SessionTab::new(tab), Arc::new(LocalStorage::new())));
        let mut entry = Entry { url: head.url.clone(), title: String::new(), favicon: None, post: false, doc: None, state: EntryState::default() };
        history.prepare_entry(&mut entry, transition, replace);
        self.procs.set_history(page, history.history_view_after(&entry, transition, replace));
        self.procs.set_navigation_kind(
            page,
            match transition {
                Transition::Reload => 1,
                Transition::BackForward(_) => 2,
                _ => 0,
            },
        );
        self.procs.set_session_storage(page, storage.clone());
        let length = history.length_after(transition, replace);
        let doc = self.procs.load_document(page, &head, String::new(), length).ok_or("el renderer no admite el documento")?;
        entry.doc = Some((page, doc));
        // Sin la pagina de la pestana, recorrer entradas del mismo documento lo recargaria.
        history.page = Some(page);
        history.commit_entry(entry, transition, replace);
        if !self.procs.document_data(page, doc, &body) {
            return Err("no se pudo enviar el documento".into());
        }
        self.procs.document_end(page, doc, None);
        Ok(())
    }

    /// Carga lo pendiente. Una navegacion que falla en otra ventana no es del archivo que se prueba.
    fn load_pending(&mut self) -> Result<(), String> {
        for (tab, p) in std::mem::take(&mut self.pending) {
            let result = self.load(tab, p.request, p.transition, p.replace);
            if tab == MAIN_TAB {
                result?;
            }
        }
        Ok(())
    }

    fn navigate(&mut self, tab: u64, nav: &PageNavigation) {
        if let Some(request) = Tab::request(nav) {
            self.pending.insert(tab, Pending { request, transition: Transition::Link, replace: nav.replace });
        }
    }

    /// `history.back()` y los demas recorridos que pide una pagina, a la entrada `j`.
    fn traverse(&mut self, tab: u64, j: usize) {
        let Some((history, _)) = self.sessions.get_mut(&tab) else { return };
        let Some(url) = history.entries.get(j).map(|e| e.url.clone()) else { return };
        self.pending.remove(&tab);
        // Otra entrada del mismo documento: sin recargar nada.
        if let Some((page, doc, index)) = history.same_document_index(j) {
            let cancelable = history.ask_traversal(j, false);
            let view = history.history_view_at(j);
            if self.procs.restore_same_document(page, doc, &url, index, view, Traversal { user: false, cancelable }) {
                history.index = Some(j);
                return;
            }
        }
        self.pending.insert(tab, Pending { request: Request::navigate(url), transition: Transition::BackForward(j), replace: false });
    }

    /// Como la aplicacion: antes de hacer lo que deja la pagina se le pregunta con `beforeunload`,
    /// y mientras contesta no se atiende lo demas que pida. Verdadero si `event` queda esperando.
    fn waits(&mut self, event: &PageEvent) -> bool {
        let page = match event {
            PageEvent::Navigate { page, nav } if nav.disposition == rsm_protocol::Disposition::CurrentTab => *page,
            PageEvent::HistoryGo { page, .. } | PageEvent::HistoryTraverse { page, .. } | PageEvent::Reload { page } => *page,
            _ => return false,
        };
        if self.tab_of(page).is_none() {
            return false;
        }
        if self.leaving.contains_key(&page) {
            return true;
        }
        let asked = self.procs.before_unload(page);
        if asked {
            self.leaving.insert(page, event.clone());
        }
        asked
    }

    /// Lo que la pagina de una pestana pide de su historial. Devuelve `false` si es otra cosa.
    fn history_event(&mut self, event: &PageEvent) -> bool {
        match event {
            PageEvent::SameDocument { page, url, replace, key, id, state, history_state } => {
                if let Some((history, _)) = self.tab_of(*page).and_then(|t| self.sessions.get_mut(&t)) {
                    let state =
                        EntryState { key: key.clone(), id: id.clone(), state: state.clone(), history_state: history_state.clone(), ..Default::default() };
                    history.commit_same_document(url.clone(), *replace, state);
                }
            }
            PageEvent::NavigationState { page, state } => {
                if let Some((history, _)) = self.tab_of(*page).and_then(|t| self.sessions.get_mut(&t)) {
                    history.hold_navigation_state(state.clone());
                }
            }
            PageEvent::HistoryGo { page, delta } => {
                if let Some(tab) = self.tab_of(*page)
                    && let Some(at) = self.sessions.get(&tab).and_then(|s| s.0.index)
                    && let Some(j) = at.checked_add_signed(*delta as isize)
                {
                    self.traverse(tab, j);
                }
            }
            PageEvent::HistoryTraverse { page, key } => {
                if let Some(tab) = self.tab_of(*page)
                    && let Some(j) = self.sessions.get(&tab).and_then(|s| s.0.entry_with_key(key))
                {
                    self.traverse(tab, j);
                }
            }
            PageEvent::HistoryTraverseCanceled { page, key } => {
                if let Some((history, _)) = self.tab_of(*page).and_then(|t| self.sessions.get_mut(&t))
                    && let Some(url) = history.cancel_traversal(key)
                {
                    self.procs.restore_canceled(*page, &url);
                }
            }
            PageEvent::Reload { page } => {
                if let Some(tab) = self.tab_of(*page)
                    && let Some(url) = self.sessions.get(&tab).and_then(|s| s.0.url().cloned())
                {
                    self.pending.insert(tab, Pending { request: Request::navigate(url), transition: Transition::Reload, replace: false });
                }
            }
            // `window.stop()`: lo que esa pagina pidio y aun no se ha cargado.
            PageEvent::StopNavigation { page } => {
                if let Some(tab) = self.tab_of(*page)
                    && self.pending.get(&tab).is_some_and(|p| p.transition == Transition::Link)
                {
                    self.pending.remove(&tab);
                }
            }
            _ => return false,
        }
        true
    }

    /// Da los clics que hayan pedido las paginas de `console` (ver [`TESTDRIVER`]), como el raton:
    /// por la entrada del navegador a la pagina de la pestana.
    fn click(&mut self, page: u32, console: &[String], done: &mut HashSet<String>) {
        for line in console {
            let Some((_, rest)) = line.split_once("@wpt k ") else { continue };
            let mut f = rest.split(' ');
            let (Some(id), Some(x), Some(y)) = (f.next(), f.next().and_then(|v| v.parse().ok()), f.next().and_then(|v| v.parse().ok())) else { continue };
            if !id.bytes().all(|b| b.is_ascii_alphanumeric()) || !done.insert(id.to_string()) {
                continue;
            }
            let (button, mods) = (MouseButton::Left, Modifiers::default());
            self.procs.set_window_focused(page, true);
            self.procs.input(page, InputEvent::MouseMove { x, y, buttons: 0, mods });
            self.procs.input(page, InputEvent::MouseDown { button, x, y, clicks: 1, mods });
            self.procs.input(page, InputEvent::MouseUp { button, x, y, mods });
            self.procs.test_eval(page, &format!("var q=window.__rsmClicks,f=q&&q['{id}'];if(f){{delete q['{id}'];f()}}"));
        }
    }

    fn close_popup(&mut self, tab: u64) {
        if let Some(page) = self.popups.remove(&tab) {
            self.procs.close_page(page);
        }
        self.pending.remove(&tab);
        self.sessions.remove(&tab);
        self.procs.tab_closed(tab);
    }

    fn request(nav: &PageNavigation) -> Option<Request> {
        let (method, content_type, body) = rsmium::host::broker::form_navigation(&nav.method, nav.content_type.as_deref(), nav.body.clone())?;
        let mut r = Request::navigate(nav.url.clone());
        r.initiator = Some(nav.initiator.clone());
        r.referrer = Some(nav.referrer.clone());
        r.referrer_policy = nav.referrer_policy;
        r.redirect_check = nav.form_check.clone();
        r.user_activated = false;
        r.method = method;
        if let Some(b) = body {
            r.body = b;
        }
        if let Some(ct) = &content_type {
            r.headers.set("content-type", ct);
        }
        Some(r)
    }
}

fn client(server: &Server) -> NetContext {
    let proxy = Some(Proxy { host: "127.0.0.1".into(), port: server.addr.port() });
    // El TLS propio es el que admite la CA de prueba del intermediario.
    let client = Client::new(Config { proxy, own_tls13: true, ..Config::default() }).expect("cliente de red");
    for h in host_names() {
        client.allow_http(&h);
    }
    NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: false }
}

fn run_ours(server: &Server, job: &Job, options: &Options, fonts: &Arc<FontShare>, result: &mut FileResult) -> Result<(), String> {
    let cfg = HostConfig {
        launch_args: options.renderer_args.clone(),
        ping_interval: Duration::from_secs(1),
        popups_without_gesture: true,
        hang_timeout: Duration::from_secs(30),
        input_hang_timeout: Duration::from_secs(30),
        // Nunca el proveedor de Windows.
        devices: rsm_devices::Providers {
            location: Some(Arc::new(rsm_devices::location::fake::Fake::default())),
            gamepads: Some(Arc::new(rsm_devices::gamepad::fake::Fake::default())),
            sensors: Some(Arc::new(rsm_devices::sensors::fake::Fake::default())),
        },
        service_workers: job.service_workers.then(Default::default),
        media: rsmium::host::media::MediaConfig { null_audio: true, launch_args: Some(options.media_args.clone()), ..Default::default() },
        ..HostConfig::default()
    };
    let net = client(server);
    let mut procs = Processes::new(cfg, fonts.clone(), Arc::new(|| {}));
    let url = Url::parse(&job.address()).map_err(|_| "url invalida")?;
    let page = procs.create_page(Tab::options(&net, SiteKey::for_url(&url, false)))?;
    let mut tab = Tab { procs, net, page, popups: HashMap::new(), sessions: HashMap::new(), pending: BTreeMap::new(), leaving: HashMap::new() };
    let started = Instant::now();
    tab.load(MAIN_TAB, Request::navigate(url), Transition::Typed, false)?;
    let mut clicked = HashSet::new();
    let cap = if job.long { CAP * 2 } else { CAP };
    let mut report = Report::default();
    let (mut mark, mut last) = (String::new(), Instant::now());
    let (mut events, mut asked) = (0u64, None::<(End, Instant)>);
    let mut next_popup = MAIN_TAB;
    loop {
        let mut out = Vec::new();
        tab.procs.poll(&mut out);
        let mut queue: VecDeque<(PageEvent, bool)> = out.into_iter().map(|e| (e, false)).collect();
        while let Some((event, answered)) = queue.pop_front() {
            // La respuesta a `beforeunload`: la aplicacion preguntaria al usuario, y aqui sale.
            if let PageEvent::BeforeUnload { page, frame: false, .. } = event {
                if let Some(held) = tab.leaving.remove(&page) {
                    queue.push_front((held, true));
                }
                continue;
            }
            if !answered && tab.waits(&event) {
                events += 1;
                continue;
            }
            if tab.history_event(&event) {
                events += 1;
                continue;
            }
            match event {
                PageEvent::Navigate { page, nav } if nav.disposition == rsm_protocol::Disposition::CurrentTab => {
                    events += 1;
                    if let Some(id) = tab.tab_of(page) {
                        tab.navigate(id, &nav);
                    }
                }
                // `target=_blank` sin `opener`: otra pestana.
                PageEvent::Navigate { nav, .. } => {
                    events += 1;
                    next_popup += 1;
                    tab.navigate(next_popup, &nav);
                }
                PageEvent::Window { window, nav, .. } => {
                    events += 1;
                    let id = match tab.procs.window_tab(window) {
                        Some(id) => id,
                        None => {
                            next_popup += 1;
                            tab.procs.bind_window(window, next_popup);
                            next_popup
                        }
                    };
                    if let Some(nav) = nav {
                        tab.navigate(id, &nav);
                    }
                }
                PageEvent::CloseWindow { window, .. } => {
                    events += 1;
                    if let Some(id) = tab.procs.window_tab(window) {
                        tab.close_popup(id);
                    }
                }
                PageEvent::PopupBlocked { .. } => {
                    result.notes.insert("ventana bloqueada".into());
                }
                PageEvent::Dialog { page, dialog, .. } => tab.procs.dialog_reply(page, dialog, true, None),
                PageEvent::Permission { page, request, .. } => tab.procs.permission_dismiss(page, request),
                PageEvent::LocationRequest { token, .. } => tab.procs.location_decision(token, false),
                PageEvent::StorageAccess { frame, request, .. } => {
                    tab.procs.storage_access_reply(frame, request, None);
                }
                PageEvent::BeforeUnload { page, frame: true, .. } => tab.procs.frame_leave_answer(page, true),
                PageEvent::Gone { page, reason } if page == tab.page => {
                    result.end = End::Crashed(format!("{reason:?}"));
                    return Ok(());
                }
                PageEvent::Gone { reason, .. } => {
                    result.notes.insert(format!("renderer de un marco caido: {reason:?}"));
                }
                PageEvent::Unresponsive { hung: true, .. } => {
                    result.end = End::Unresponsive;
                    return Ok(());
                }
                PageEvent::Title { .. } | PageEvent::LoadState { .. } => events += 1,
                _ => {}
            }
        }
        tab.load_pending()?;
        if let Some(v) = tab.procs.violations.first() {
            result.end = End::Violation(format!("{v:?}"));
            return Ok(());
        }
        let console = tab.procs.console(tab.page);
        report.read(&console);
        tab.click(tab.page, &console, &mut clicked);
        for page in tab.popups.values().copied().collect::<Vec<_>>() {
            let lines = tab.procs.console(page);
            tab.click(page, &lines, &mut clicked);
        }
        for line in console.iter().filter(|l| l.contains("[Error] ") && !l.contains("@wpt ")) {
            if result.errors.len() < MAX_ERRORS {
                result.errors.insert(line.chars().take(400).collect());
            }
        }
        if let Some((harness, message, tests)) = report.whole().as_deref().and_then(parse_report) {
            (result.harness, result.message, result.tests) = (Some(harness), message, tests);
            result.end = match asked {
                // Habia terminado solo: se perdieron lineas y al pedirlo otra vez llego.
                _ if report.again => {
                    result.notes.insert("informe perdido a la primera".into());
                    End::Complete
                }
                Some((why, _)) => why,
                None => End::Complete,
            };
            return Ok(());
        }
        let now = Instant::now();
        if let Some((why, since)) = &asked {
            if now.duration_since(*since) >= GRACE {
                result.end = if report.lost() { End::Lost } else { why.clone() };
                return Ok(());
            }
        } else {
            let (served, pending) = server.activity();
            let seen = format!("{served} {events} {} {:?} {:?}", console.len(), console.last(), tab.procs.frame_pages(tab.page));
            if seen != mark || pending > 0 {
                (mark, last) = (seen, now);
            }
            let why = if now.duration_since(last) >= QUIET {
                Some(End::Quiet)
            } else if now.duration_since(started) >= cap {
                Some(End::Cap)
            } else {
                None
            };
            if let Some(why) = why {
                // Si el arnes ya habia terminado, el informe se perdio por el camino.
                tab.procs.test_eval(tab.page, "typeof __wptAgain === 'function' ? __wptAgain() : typeof timeout === 'function' && timeout()");
                asked = Some((why, now));
            }
        }
        tab.procs.wait(Duration::from_millis(20));
    }
}

/// El mismo archivo en otro navegador: su informe llega al servidor. Cada archivo estrena
/// perfil: uno anterior puede tardar mas de un minuto en morir del todo.
// Solo se abre otro navegador en la comparacion, y entonces este proceso no crea ningun renderer.
#[expect(clippy::disallowed_methods, reason = "herramienta de pruebas: no lanza procesos del navegador")]
fn run_other(server: &Server, job: &Job, exe: &Path, profile: &Path, result: &mut FileResult) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(profile);
    let mut child = Command::new(exe)
        .args(["--headless=new", "--no-first-run", "--no-default-browser-check", "--disable-background-networking"])
        .args([
            "--disable-component-update",
            "--disable-sync",
            "--mute-audio",
            "--autoplay-policy=no-user-gesture-required",
            "--disable-popup-blocking",
            "--disable-features=HttpsUpgrades",
            // El certificado es el de la CA de prueba del intermediario.
            "--ignore-certificate-errors",
        ])
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg(format!("--proxy-server=http://127.0.0.1:{}", server.addr.port()))
        .arg("--proxy-bypass-list=<-loopback>")
        .arg(job.address())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("no se pudo abrir {}: {e}", exe.display()))?;
    let end = Instant::now() + if job.long { CAP * 2 } else { CAP };
    result.end = End::Quiet;
    while Instant::now() < end {
        if let Some((harness, message, tests)) = server.take_report().as_deref().and_then(parse_report) {
            (result.harness, result.message, result.tests) = (Some(harness), message, tests);
            result.end = End::Complete;
            break;
        }
        if child.try_wait().ok().flatten().is_some() {
            result.end = End::Crashed("el navegador salio".into());
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // El arbol entero del proceso que se ha lanzado aqui, por su identificador.
    let _ = Command::new("taskkill").args(["/T", "/F", "/PID", &child.id().to_string()]).output();
    Ok(())
}

/// Borra los perfiles temporales cuando los procesos que los usaban han terminado de morir.
fn remove_profiles(dir: &Path) {
    let end = Instant::now() + Duration::from_secs(180);
    while std::fs::remove_dir_all(dir).is_err() && dir.exists() {
        if Instant::now() >= end {
            eprintln!("quedan perfiles temporales en {}", dir.display());
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Ejecuta las pruebas de `dirs` (carpetas o archivos de la copia `root`). El resultado sale
/// ordenado por URL, sea cual sea el orden en que acaben.
pub fn run(root: &Path, dirs: &[String], options: &Options) -> (Vec<FileResult>, Skipped) {
    let (jobs, skipped) = jobs(root, dirs, options.other.is_some());
    let jobs = Mutex::new(jobs);
    let results = Mutex::new(Vec::new());
    let fonts = Arc::new(FontShare::system());
    let tls = Tls::new();
    std::thread::scope(|scope| {
        for worker in 0..options.threads.clamp(1, 16) {
            let (jobs, results, fonts, tls) = (&jobs, &results, &fonts, tls.clone());
            scope.spawn(move || {
                let server = Server::start(root, tls).unwrap_or_else(|e| no_ports(&e));
                for n in 0.. {
                    let Some(job) = jobs.lock().unwrap_or_else(|e| e.into_inner()).pop_front() else { return };
                    server.reset(job.overlay.clone());
                    let mut result = FileResult {
                        url: job.url.clone(),
                        end: End::Complete,
                        harness: None,
                        message: String::new(),
                        tests: Vec::new(),
                        notes: BTreeSet::new(),
                        errors: BTreeSet::new(),
                        seconds: 0.0,
                    };
                    // Sin puertos, todo lo que viniera despues pareceria fallo de las pruebas.
                    check_ports(&server);
                    let started = Instant::now();
                    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &options.other {
                        Some((exe, profiles)) => run_other(&server, &job, exe, &profiles.join(format!("perfil-{worker}-{n}")), &mut result),
                        None => run_ours(&server, &job, options, fonts, &mut result),
                    }));
                    match ran {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => result.end = End::LoadFailed(e),
                        Err(_) => result.end = End::Crashed("panico del navegador".into()),
                    }
                    result.notes.extend(server.uncovered().into_iter().map(|p| format!("manejador sin implementar: {p}")));
                    result.seconds = started.elapsed().as_secs_f64();
                    if result.end != End::Complete {
                        check_ports(&server);
                    }
                    if options.verbose {
                        eprintln!("{}: {}/{} {:.1} s [{}]", result.url, result.passed(), result.tests.len(), result.seconds, result.end);
                    }
                    results.lock().unwrap_or_else(|e| e.into_inner()).push(result);
                }
            });
        }
    });
    if let Some((_, profiles)) = &options.other {
        remove_profiles(profiles);
    }
    let mut results = results.into_inner().unwrap_or_else(|e| e.into_inner());
    results.sort_by(|a, b| a.url.cmp(&b.url));
    (results, skipped)
}

fn no_ports(e: &std::io::Error) -> ! {
    panic!(
        "no se puede abrir un puerto en 127.0.0.1 ({e}): la maquina no tiene puertos libres (muchas conexiones en TIME_WAIT, de este u otro barrido). Los resultados no valen."
    )
}

/// Se para todo si ya no se puede abrir una conexion con el propio servidor.
fn check_ports(server: &Server) {
    if let Err(e) = std::net::TcpStream::connect(server.addr) {
        no_ports(&e);
    }
}

#[derive(Default)]
struct Tally {
    passed: usize,
    total: usize,
    late_passed: usize,
    late_total: usize,
    files: usize,
    complete: usize,
}

/// El resumen por carpeta, con las lineas que lee `cargo x suites`. Como en el arnes del motor,
/// para los minimos cuenta lo de los archivos que terminan solos.
pub fn summary(results: &[FileResult]) -> String {
    let mut dirs: BTreeMap<String, Tally> = BTreeMap::new();
    let mut all = Tally::default();
    for r in results {
        let dir = r.url.split('?').next().unwrap_or("").rsplit_once('/').map_or("", |x| x.0).trim_start_matches('/').to_string();
        for t in [dirs.entry(dir).or_default(), &mut all] {
            if r.end == End::Complete {
                (t.passed, t.total) = (t.passed + r.passed(), t.total + r.tests.len());
            } else {
                (t.late_passed, t.late_total) = (t.late_passed + r.passed(), t.late_total + r.tests.len());
            }
            t.files += 1;
            t.complete += usize::from(r.end == End::Complete && r.harness == Some(0));
        }
    }
    let line = |name: &str, t: &Tally| {
        format!(
            "{name:50} {:6}/{:6} subpruebas, sin terminar {}/{}, arnes completo {}/{}\n",
            t.passed, t.total, t.late_passed, t.late_total, t.complete, t.files
        )
    };
    let mut out: String = dirs.iter().map(|(d, t)| line(d, t)).collect();
    out.push_str(&line("TOTAL", &all));
    for r in results.iter().filter(|r| r.end != End::Complete) {
        out.push_str(&format!("FALLO {}: {}\n", r.url, r.end));
    }
    for r in results.iter().filter(|r| r.notes.contains("informe perdido a la primera")) {
        out.push_str(&format!("AVISO {}: informe perdido a la primera\n", r.url));
    }
    out
}

/// Todo, subprueba a subprueba, en columnas separadas por tabuladores.
pub fn details(results: &[FileResult], skipped: &Skipped, browser: &str) -> String {
    let flat = |s: &str| s.replace(['\t', '\n', '\r'], " ");
    // La primera linea dice quien corrio: los dos informes se parecen demasiado.
    let mut out = format!("N\t{}\n", flat(browser));
    for r in results {
        let harness = r.harness.map_or_else(|| "-".to_string(), |h| h.to_string());
        let notes = r.notes.iter().cloned().collect::<Vec<_>>().join(" | ");
        out.push_str(&format!("F\t{}\t{}\t{harness}\t{}\t{}\n", r.url, r.end, flat(&r.message), flat(&notes)));
        for t in &r.tests {
            out.push_str(&format!("S\t{}\t{}\t{}\t{}\n", r.url, t.status, flat(&t.name), flat(&t.message)));
        }
        for e in &r.errors {
            out.push_str(&format!("E\t{}\t{}\n", r.url, flat(e)));
        }
    }
    for (kind, list) in [("sin arnes", &skipped.no_harness), ("https", &skipped.https), ("azar de sesion", &skipped.session_random)] {
        for f in list {
            out.push_str(&format!("O\t{f}\t{kind}\n"));
        }
    }
    out
}
