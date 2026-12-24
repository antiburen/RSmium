//! Ciclo de vida de un documento: analisis incremental, hojas de estilo, recursos, estado de
//! carga, temporizadores y pintura.
//!
//! Con scripts ([`ScriptOptions`]), el documento pasa a ser de la ventana de `rsm-webapi` y
//! este modulo solo lo lee; lo que los scripts provocan se atiende en `scripted.rs`.
//!
//! No soportado: `<embed>` y `<object>` salvo con imagenes (`pictures.rs`) o con un PDF (los marcos, `<iframe>`, `<frame>` y los PDF incrustados, estan en `frames.rs`), `<meta name=viewport>` (el viewport es siempre el de la ventana), hojas
//! alternativas y el icono implicito `/favicon.ico`, que la pagina no pide.

use crate::compose::{Frame, ScrollOrder};
use crate::dom::{Dom, Lent};
use crate::host::*;
use crate::input::InputState;
use crate::limits::*;
use crate::script::DocTime;
use crate::view::{Env, View};
use rsm_css::StyleSheet;
use rsm_dom::{Document, NodeId};
use rsm_gfx::{DisplayList, IRect};
use rsm_html::Encoding;
use rsm_html::encoding::{Decoder, sniff_bom};
use rsm_url::Url;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod csp;
mod hints;
mod parse;
mod requests;
mod sheets;
mod state;

/// Espera maxima del primer pintado por las hojas de estilo.
const PAINT_BLOCK: Duration = Duration::from_secs(5);
/// Heap de scripts a partir del cual compensa compactarlo.
const TIDY_MIN: usize = 4 << 20;
/// Calma que se espera para compactarlo, y tiempo minimo entre dos veces.
const TIDY_AFTER: Duration = Duration::from_secs(2);
const TIDY_PERIOD: Duration = Duration::from_secs(30);
const CARET_BLINK: Duration = Duration::from_millis(530);
/// Desplazamientos recordados de las entradas del historial de un documento.
const MAX_ENTRY_SCROLLS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DocKind {
    Html,
    Text,
    Image,
    /// Un `.svg` suelto: se analiza como XML.
    Svg,
}

/// Listas de la CSP con las que sale una peticion (para sus redirecciones).
type CspLists = Vec<Vec<String>>;

/// A que pertenece una peticion en curso.
#[derive(Clone)]
pub(crate) enum Fetch {
    /// Peticion de un script: su identificador en la ventana, si retrasa `load` (es de un
    /// `<script src>`) y el `integrity` que debe cumplir.
    Script(u64, bool, Option<String>),
    /// Hoja de un `<link>` o de un `@import`.
    Sheet(u32),
    Image(Rc<str>),
    Font(usize),
    Icon,
    /// Archivo SVG citado por un `<use>`.
    Sprite(Rc<str>),
    /// `<link rel=preload>`, u otro recurso que solo hace falta pedir: al acabar, `load` o `error`
    /// en su elemento. `true` si retrasa el `load` de la ventana (una hoja `alternate`).
    Preload(NodeId, bool),
    /// Imagen u hoja (`true`) del documento en blanco de un marco: su clave en la ventana.
    Blank(u32, bool),
}

/// Hoja en carga, con las que importa.
struct Loading {
    /// Posicion en `slots`, para las hojas del documento.
    slot: Option<usize>,
    /// Hoja que la importa y regla de la que sale.
    parent: Option<(u32, usize)>,
    sheet: Option<StyleSheet>,
    pending: usize,
    depth: usize,
    url: Rc<str>,
    media: Option<String>,
    integrity: Option<String>,
    /// El `nonce` de su `<link>` (para `style-src`).
    nonce: String,
}

/// Lo que el analisis tiene parado por una hoja que no ha llegado.
pub(crate) enum Held {
    /// Un script escrito en la pagina.
    Script(NodeId),
    /// El final del documento, con sus scripts `defer` y modulos.
    End,
}

pub(crate) struct Doc {
    pub dom: Dom,
    pub view: Lent<View>,
    pub url: Url,
    pub base: Url,
    pub default_target: Option<String>,
    pub input: InputState,
    /// Mientras la entrada se atiende en el documento en blanco de un marco, lo de quien lo
    /// contiene (ver `input/frame.rs`).
    pub(crate) levels: Vec<crate::input::frame::Level>,
    /// Con lo que se crean los scripts, por si hay que volver a empezar el documento.
    script_options: Option<ScriptOptions>,
    /// Prestado a su ventana mientras corre otro documento de su agente: el reloj que habia.
    pub(crate) peer: Option<Option<std::time::Instant>>,
    /// Marcos (`<iframe>`) del documento.
    pub(crate) frames: crate::frames::Frames,
    /// Cabeceras `Content-Security-Policy` de la respuesta.
    csp: Vec<String>,
    /// Cabeceras `Content-Security-Policy-Report-Only` de la respuesta.
    csp_report_only: Vec<String>,
    /// Politicas del documento (cabeceras y `<meta>`), tambien sin scripts: lo que pide el motor
    /// (imagenes, hojas, fuentes...) se comprueba con ellas (ver [`Doc::csp_allows`]).
    pub(crate) csp_policies: Vec<rsm_webapi::CspPolicy>,
    /// Las de `<meta>` que el escaner vio por delante del parser (ver [`Doc::speculate`]).
    scan_csp: Vec<rsm_webapi::CspPolicy>,
    /// Elementos cuyo recurso termino: falta avisar a los scripts con `load` o `error`.
    pub(crate) loads: Vec<(NodeId, bool)>,
    /// Ultimo fotograma ofrecido a `requestAnimationFrame`.
    pub(crate) frame_at: Option<Instant>,
    /// Desplazamiento del documento ya comunicado con `scroll`.
    pub(crate) scroll_seen: (f32, f32),
    /// Lo que la pintura le cuenta a `performance`.
    pub(crate) watch: crate::perfwatch::Watch,
    /// Hubo entrada del usuario desde el ultimo paso de "actualizar el renderizado".
    pub(crate) input_waiting: bool,
    /// Estilos ya ofrecidos a los observadores de tamano e interseccion.
    pub(crate) observed: (u64, (f32, f32)),
    /// Algun script observo un tamano o una interseccion: un cambio de geometria pide fotograma.
    pub(crate) observers: bool,
    /// Cupo de mensajes de consola: instante de la ultima reposicion y cuantos quedan.
    pub(crate) console_quota: (Instant, f32),
    /// Ya se esta atendiendo la cola de los scripts.
    pub(crate) draining: bool,
    visited: Rc<std::collections::HashSet<String>>,
    kind: DocKind,
    decoder: Option<Decoder>,
    pub(crate) raw: Option<Vec<u8>>,
    charset: Option<String>,
    /// Codificacion que decidio el parser (queda cuando el parser ya no existe).
    encoding: Option<Encoding>,
    received: usize,
    parsed: bool,
    finished: bool,
    stopped: bool,
    failed: bool,
    /// El parser espera a un script.
    pub(crate) blocked: bool,
    /// Scripts ya ejecutados cuyo punto de insercion sigue abierto porque escribieron otro
    /// script externo que aun no ha corrido.
    pub(crate) open_scripts: u32,
    /// Lo que espera a que lleguen las hojas de delante.
    pub(crate) held: Option<Held>,
    pub(crate) base_set: bool,
    title: Option<String>,
    /// El historial o la cache de ida y vuelta pueden haber dejado a la vista otro titulo que
    /// `title`: el siguiente se cuenta aunque sea el mismo.
    title_stale: bool,
    pub(crate) policy: Option<ReferrerPolicy>,
    loading: HashMap<u32, Loading>,
    next_load: u32,
    sheets: usize,
    scoped_sheets: usize,
    pub(crate) fetches: HashMap<RequestId, Fetch>,
    /// `connect-src` de las peticiones de scripts que aun no salieron, por su numero en la ventana.
    pub(crate) script_csp: HashMap<u64, Vec<Vec<String>>>,
    /// Peticiones de scripts con `keepalive`: `window.stop()` no las corta.
    pub(crate) keepalive: std::collections::HashSet<u64>,
    pub(crate) queue: VecDeque<(FetchRequest, Fetch, Option<CspLists>)>,
    /// Cargas de documentos en blanco de marcos que esperan turno, y las que estan en vuelo.
    /// Van aparte: pueden ser muchas y no deben dejar detras las de la pagina.
    blank_queue: VecDeque<rsm_webapi::BlankLoad>,
    blank_flying: usize,
    buffers: HashMap<RequestId, (ResponseHead, Vec<u8>)>,
    /// Recursos pedidos y terminados, para el progreso.
    counts: (u32, u32),
    pub(crate) lazy: Vec<NodeId>,
    /// Ultimo barrido de imagenes sin usar: recolecciones de basura hechas y cuando.
    pub(crate) swept: (u64, Instant),
    /// Proximo repaso de la memoria de los scripts, y recolecciones que habia en el ultimo.
    tidy: (Option<Instant>, u64),
    tidied: Instant,
    tidy_bytes: usize,
    icon: Option<NodeId>,
    refresh: Option<(Instant, String)>,
    started: Instant,
    pub(crate) painted: bool,
    /// Entrada actual del historial entre las de este documento (0, la que lo cargo), y el
    /// desplazamiento con que se dejo cada una.
    entry: u32,
    entry_scroll: HashMap<u32, (f32, f32)>,
    /// Desplazamiento al que hay que volver y, tras el primer intento, donde quedo.
    pub(crate) restore_scroll: Option<(f32, f32)>,
    pub(crate) form_restore: Option<crate::form_memory::FormRestore>,
    restored_at: Option<(f32, f32)>,
    /// Ya recibio `pagehide` (al intentar congelarlo): al retirarlo no se repite.
    pub(crate) hid: bool,
    /// El parser ya abrio `<body>` (o `<frameset>`): las hojas del `<head>` ya se conocen.
    body_seen: bool,
    reported: Option<(LoadState, u8)>,
    styles_seen: u64,
    /// Ultimo nodo que toco el parser: sus ancestros siguen abiertos.
    last: Option<NodeId>,
    fragment_pending: bool,
    /// El compositor movio el documento desde el ultimo `tick`.
    moved: bool,
    pub caret_at: Instant,
    pub(crate) clock: DocTime,
    /// Analisis especulativo del HTML que el parser aun no ha alcanzado (ver `preload`).
    scanner: Option<crate::preload::Scanner>,
    /// Base que fijaria un `<base>` visto por el escaner.
    scan_base: Option<Url>,
    /// La de `<meta name=referrer>` que el escaner vio por delante del parser.
    scan_policy: Option<ReferrerPolicy>,
    preloads: Vec<Preload>,
    /// Sin scripts: el video cuyo boton pidio la pantalla completa y espera respuesta.
    pub(crate) pending_full: Option<NodeId>,
    /// URL ya pedidas por el documento, para no adelantarlas otra vez.
    asked: std::collections::HashSet<Rc<str>>,
    /// Origenes ya dichos al anfitrion para `preconnect` (falso) y `dns-prefetch` (cierto).
    hinted: std::collections::HashSet<(String, bool, bool)>,
}

/// Peticion adelantada y lo que ha llegado de ella.
struct Preload {
    req: FetchRequest,
    /// Las listas de la CSP con las que salio (ver [`Doc::adopt`]).
    lists: Vec<Vec<String>>,
    id: RequestId,
    head: Option<ResponseHead>,
    body: Vec<u8>,
    done: Option<bool>,
    /// Tiempos de Resource Timing que llegaron antes de que nadie la reclamara.
    timing: Option<rsm_webapi::ResourceTiming>,
    body_timing: Option<rsm_webapi::BodyTiming>,
}

/// Clave en la linea de tiempo de la ventana de un recurso que pide el motor (imagenes, hojas,
/// fuentes): aparte de los identificadores de las peticiones de la ventana.
fn perf_key(id: RequestId) -> u64 {
    (1 << 40) | u64::from(id)
}

/// `initiatorType` de un recurso del motor con entrada de Resource Timing (los iconos y los
/// archivos SVG de `<use>` no la tienen).
fn perf_initiator(dest: Destination) -> Option<&'static str> {
    match dest {
        Destination::Image => Some("img"),
        Destination::Style => Some("link"),
        Destination::Font => Some("css"),
        _ => None,
    }
}

/// Novedades para el compositor. Sin `frame`, sigue valiendo el anterior.
pub struct Commit {
    pub frame: Option<Arc<Frame>>,
    pub order: Option<ScrollOrder>,
}

/// Una pagina: como mucho un documento a la vez.
pub struct Page {
    env: Env,
    /// Reloj que dicta `tick` (adelantado sobre el del sistema, o el manual).
    clock: DocTime,
    /// Reloj manual ([`Self::set_manual_clock`]).
    manual: bool,
    /// Lo que avanza el reloj manual en cada lectura y lo que las lecturas lo llevan adelantado.
    step: std::time::Duration,
    read_ahead: std::time::Duration,
    /// Enlaces que el anfitrion da por visitados para los documentos siguientes.
    visited: Rc<std::collections::HashSet<String>>,
    /// La pagina es un marco dentro de otra.
    frame: Option<FrameOptions>,
    /// Lo ultimo que el navegador dijo de los marcos de otras ventanas para el documento actual.
    frame_tree: Option<FrameTree>,
    /// Lo que se sabe de la ventana del documento que se va a cargar (ver [`WindowState`]).
    window_context: Option<WindowState>,
    /// Desplazamiento al que volver en el proximo documento.
    restore_scroll: Option<(f32, f32)>,
    /// Cual de las entradas del proximo documento es la que lo carga.
    next_entry: u32,
    /// Lo que devolver a los formularios del proximo documento.
    pub(crate) form_restore: Option<crate::form_memory::FormRestore>,
    pub(crate) doc: Option<Doc>,
    /// El agente del documento, prestado por el integrador mientras lo atiende, y la pagina de
    /// esta en el.
    agent: Option<(rsm_webapi::Agent, u32)>,
    /// Cuando acabo el ultimo calculo de estilos y layout, y lo que costo.
    laid: Option<(Instant, Duration)>,
}

/// Hoja de estilo: BOM, `charset` de la respuesta, `@charset` y, si no, la codificacion del documento.
fn decode_css(bytes: &[u8], charset: Option<String>, environment: Encoding) -> String {
    let bytes = &bytes[..bytes.len().min(MAX_SHEET)];
    let (enc, skip) = sniff_bom(bytes).unwrap_or_else(|| {
        let declared = bytes.strip_prefix(b"@charset \"").and_then(|r| r.iter().position(|b| *b == b'"').map(|e| &r[..e]));
        let declared = declared.and_then(Encoding::for_label).map(|e| if matches!(e, Encoding::Utf16Le | Encoding::Utf16Be) { Encoding::Utf8 } else { e });
        let header = charset.as_deref().map(str::as_bytes).and_then(Encoding::for_label);
        (header.or(declared).unwrap_or(environment.output_encoding()), 0)
    });
    let mut out = String::with_capacity(bytes.len());
    Decoder::new(enc).decode(&bytes[skip..], true, &mut out);
    out
}

fn escape(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\0' => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
}

impl Doc {
    /// El documento pasa a la entrada `index` de las suyas, con `url`.
    pub(crate) fn enter_entry(&mut self, index: u32, url: Url) {
        if self.entry_scroll.len() < MAX_ENTRY_SCROLLS {
            let doc = self.dom.doc();
            self.entry_scroll.insert(self.entry, self.view.root_scroll(doc));
        }
        self.entry = index;
        self.title_stale = true;
        self.url = url;
    }
}

impl Page {
    pub fn new(o: PageOptions) -> Page {
        let env = Env {
            width: o.width,
            height: o.height,
            scale: o.scale,
            zoom: o.zoom,
            visible: o.visible,
            dark: o.dark,
            reduced_motion: o.reduced_motion,
            fonts: o.fonts,
            waker: o.waker,
            scripting: false,
            composited: o.composited,
            subframe: false,
            window_behind: false,
            frame_focus: FrameFocus::Here,
            autofocus_denied: false,
            no_scrollbars: false,
            autoplay: false,
            frame_margin: (None, None),
            opaque_origin: false,
            forms_blocked: false,
            sandbox_navigation: None,
            formats: None,
            video_overlay: false,
            gl_overlay: false,
            screen: None,
        };
        Page {
            env,
            clock: DocTime::default(),
            manual: false,
            step: std::time::Duration::ZERO,
            read_ahead: std::time::Duration::ZERO,
            visited: Rc::default(),
            frame: None,
            frame_tree: None,
            window_context: None,
            restore_scroll: None,
            next_entry: 0,
            form_restore: None,
            doc: None,
            agent: None,
            laid: None,
        }
    }

    /// La pagina es un marco dentro de otra: vale para los documentos que se carguen a partir
    /// de ahora. Su lienzo no tiene fondo propio y sus scripts ven `parent` y `top`.
    pub fn set_frame(&mut self, frame: FrameOptions) {
        self.env.subframe = true;
        self.env.no_scrollbars = frame.no_scrollbars;
        self.env.frame_margin = frame.margin;
        self.frame = Some(frame);
    }

    /// El `sandbox` de los documentos que se carguen a partir de ahora (marco o no), decidido por
    /// el anfitrion: sin `allow-same-origin`, origen opaco; sin `allow-forms`, sin envios.
    pub fn set_sandbox(&mut self, opaque_origin: bool, forms_blocked: bool) {
        self.env.opaque_origin = opaque_origin;
        self.env.forms_blocked = forms_blocked;
    }

    /// Lo que el `sandbox` deja navegar (ver `WindowOptions::sandbox_navigation`), para los
    /// documentos que se carguen a partir de ahora.
    pub fn set_sandbox_navigation(&mut self, limit: Option<(bool, bool)>) {
        self.env.sandbox_navigation = limit;
    }

    /// Los documentos que se carguen a partir de ahora pueden reproducir con sonido sin gesto
    /// del usuario, como Chrome con `--autoplay-policy=no-user-gesture-required`. Solo lo llama
    /// el arnes de WPT: ningun mensaje del navegador ni nada de la pagina llega aqui.
    pub fn allow_autoplay(&mut self) {
        self.env.autoplay = true;
    }

    /// Los marcos de las ventanas ajenas que el documento puede tocar (ver [`FrameTree`]).
    pub fn frame_tree(&mut self, tree: FrameTree) {
        self.frame_tree = Some(tree);
        self.apply_frame_tree();
    }

    /// `opener`, nombre y permisos de la ventana del proximo documento.
    pub fn set_window_context(&mut self, context: Option<WindowState>) {
        self.window_context = context;
    }

    /// Lo que el navegador dice de la ventana del documento o de las que conoce.
    pub fn window_state(&mut self, host: &mut dyn Host, state: WindowState) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.window_state(state));
        }
        self.sync(host);
    }

    /// Las cookies del documento pudieron cambiar. `true` si dejo algo por hacer.
    pub fn cookies_changed(&mut self, host: &mut dyn Host) -> bool {
        let pending = self.doc.as_mut().and_then(|d| d.js(|w| w.cookies_changed())) == Some(true);
        self.sync(host);
        pending
    }

    /// Otro documento cambio un area que este comparte (`session`: `sessionStorage`): el evento
    /// `storage`.
    pub fn storage_changed(&mut self, host: &mut dyn Host, session: bool, key: Option<String>, old: Option<String>, new: Option<String>, url: String) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.storage_changed(session, key, old, new, url));
        }
        self.sync(host);
    }

    fn apply_window_context(&mut self) {
        if let (Some(s), Some(state)) = (self.doc.as_mut().and_then(|d| d.dom.script_mut()), &self.window_context) {
            s.window.window_state(state.clone());
        }
    }

    fn apply_frame_tree(&mut self) {
        if let (Some(s), Some(tree)) = (self.doc.as_mut().and_then(|d| d.dom.script_mut()), &self.frame_tree) {
            s.window.set_frame_tree(tree.clone());
        }
    }

    /// El marco `key` del documento termino de cargar.
    pub fn frame_loaded(&mut self, host: &mut dyn Host, key: u32) {
        if let Some(d) = &mut self.doc {
            d.frame_loaded(key);
            d.report(host);
        }
        self.sync(host);
    }

    /// Lo pedido para el marco `key` no cambio su documento: no se espera mas, sin `load`.
    pub fn frame_kept(&mut self, host: &mut dyn Host, key: u32) {
        if let Some(d) = &mut self.doc {
            d.frame_kept(key);
            d.report(host);
        }
        self.sync(host);
    }

    /// `postMessage` de otra ventana; `origin` es el del remitente segun el anfitrion.
    /// `ports`: los puertos que trae, con los identificadores que valen en esta pagina.
    pub fn frame_message(&mut self, host: &mut dyn Host, source: WindowRef, origin: &str, data: &[u8], ports: &[(u64, u64)]) {
        if data.len() > MAX_MESSAGE {
            return;
        }
        if let Some(d) = &mut self.doc {
            d.js(|w| w.message_from(source, origin, data, ports));
        }
        self.sync(host);
    }

    /// Respuestas de IndexedDB del navegador para el documento (`ctx` 0) o uno de sus workers.
    pub fn idb_message(&mut self, host: &mut dyn Host, ctx: u32, data: &[u8]) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.idb_message(ctx, data));
        }
        self.sync(host);
    }

    /// Respuestas de Cache Storage del navegador para el documento (`ctx` 0).
    pub fn cache_message(&mut self, host: &mut dyn Host, ctx: u32, data: &[u8]) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.cache_message(ctx, data));
        }
        self.sync(host);
    }

    /// Mensajes de los service workers del navegador para el documento (`ctx` 0) o su hilo.
    pub fn sw_message(&mut self, host: &mut dyn Host, ctx: u32, data: &[u8]) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.sw_message(ctx, data));
        }
        self.sync(host);
    }

    /// Puertos que trae el mensaje de service worker que viene detras, para `ctx`.
    pub fn sw_ports_arrive(&mut self, host: &mut dyn Host, ctx: u32, ports: &[(u64, u64)]) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.sw_ports_arrive(ctx, ports));
        }
        self.sync(host);
    }

    /// El documento (la pagina oculta de un `SharedWorker`) arranca su hilo.
    pub fn start_shared_worker(&mut self, host: &mut dyn Host, url: &str, name: &str, module: bool, credentials: &str, source: Option<Vec<u8>>) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.start_shared_worker(url, name, module, credentials, source));
        }
        self.sync(host);
    }

    /// Otro documento se conecta al `SharedWorker` de este, por el puerto `port` (su par, `peer`).
    pub fn shared_worker_connect(&mut self, host: &mut dyn Host, port: u64, peer: u64) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.shared_worker_connect(port, peer));
        }
        self.sync(host);
    }

    /// El `SharedWorker` `id` de este documento no se conecta, o su script fallo.
    pub fn shared_worker_error(&mut self, host: &mut dyn Host, id: u32, message: &str) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.shared_worker_error(id, message));
        }
        self.sync(host);
    }

    /// El documento (la pagina oculta de un service worker) arranca su hilo.
    pub fn start_service_worker(&mut self, host: &mut dyn Host, url: &str, module: bool, start: &[u8]) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.start_service_worker(url, module, start.to_vec()));
        }
        self.sync(host);
    }

    /// Novedad de `BroadcastChannel` o Web Locks para el documento (`ctx` 0) o uno de sus workers.
    pub fn coord_event(&mut self, host: &mut dyn Host, ctx: u32, ev: rsm_webapi::CoordEvent) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.coord_event(ctx, ev));
        }
        self.sync(host);
    }

    /// Respuesta del anfitrion a [`Host::credentials_send`].
    pub fn credentials_event(&mut self, host: &mut dyn Host, ev: rsm_webapi::credentials::CredentialsEvent) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.credentials_event(ev));
        }
        self.sync(host);
    }

    /// Respuesta o novedad de [`Host::device_send`].
    pub fn device_event(&mut self, host: &mut dyn Host, ev: rsm_webapi::devices::DeviceEvent) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.device_event(ev));
        }
        self.sync(host);
    }

    /// Respuesta del anfitrion a [`Host::fullscreen`] (la peticion `id`) o, con `id` cero,
    /// salida de la pantalla completa que decidio el. El tamano nuevo de la ventana debe llegar
    /// antes.
    pub fn fullscreen_reply(&mut self, host: &mut dyn Host, id: u32, on: bool) {
        if let Some(d) = &mut self.doc {
            d.fullscreen_reply(host, id, on);
        }
        self.sync(host);
    }

    /// Respuesta del anfitrion a [`Host::pointer_lock`] (la peticion `id`; `result` es el
    /// `PointerLockResult` del protocolo) o, con `id` cero, el raton queda libre.
    /// Lo elegido en el menu contextual del ultimo medio sobre el que se abrio.
    pub fn media_menu(&mut self, host: &mut dyn Host, action: crate::host::MediaMenuAction) {
        if let Some(d) = self.doc.as_mut() {
            d.media_menu(host, action);
        }
        // Sin esto lo pedido al anfitrion (la ventana flotante) esperaba a otra vuelta, que en una
        // pagina quieta no llega.
        self.sync(host);
    }

    /// Lo pulsado en los controles de multimedia del sistema.
    pub fn media_button(&mut self, host: &mut dyn Host, button: crate::host::MediaButton) {
        if let Some(d) = self.doc.as_mut() {
            d.media_button(host, button);
        }
        self.sync(host);
    }

    pub fn pointer_lock_reply(&mut self, host: &mut dyn Host, id: u32, result: u8) {
        if let Some(d) = &mut self.doc {
            d.pointer_lock_reply(host, id, result);
        }
        self.sync(host);
    }

    /// Lo que pasa con la ventana flotante del reproductor `player` (ver
    /// [`Host::picture_in_picture`]); `width` y `height`, los de la ventana.
    pub fn picture_in_picture(&mut self, host: &mut dyn Host, player: u32, event: crate::host::PictureInPictureEvent, width: u32, height: u32) {
        if let Some(d) = &mut self.doc {
            d.picture_in_picture(host, player, event, width, height);
        }
        self.sync(host);
    }

    /// El elemento del marco `key` entra (`on`) o sale de pantalla completa porque su documento
    /// lo pide y el anfitrion lo permite.
    pub fn frame_fullscreen(&mut self, host: &mut dyn Host, key: u32, on: bool) {
        if let Some(d) = &mut self.doc {
            d.frame_fullscreen(host, key, on);
        }
        self.sync(host);
    }

    /// Respuesta del anfitrion a `document.requestStorageAccess()` (la peticion `id` de
    /// [`ScriptServices::request_storage_access`](crate::host::ScriptServices::request_storage_access)).
    pub fn storage_access_reply(&mut self, host: &mut dyn Host, id: u32, granted: bool) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.storage_access_reply(id, granted));
        }
        self.sync(host);
    }

    /// Lo elegido en el selector `request` de [`ScriptServices::file_choose`], por lotes;
    /// `None`: se cerro sin elegir.
    ///
    /// [`ScriptServices::file_choose`]: crate::host::ScriptServices::file_choose
    pub fn files_chosen(&mut self, host: &mut dyn Host, request: u32, files: Option<Vec<crate::host::ChosenFile>>, more: bool) {
        if let Some(d) = &mut self.doc {
            d.js(move |w| w.files_chosen(request, files, more));
        }
        self.sync(host);
    }

    /// Respuesta del anfitrion a [`Host::capture_send`], o `devicechange`.
    pub fn capture_event(&mut self, host: &mut dyn Host, ev: rsm_webapi::capture::CaptureEvent) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.capture_event(ev));
        }
        self.sync(host);
    }

    /// El trozo de archivo de la lectura `request`; `None`: no se pudo leer.
    pub fn file_data(&mut self, host: &mut dyn Host, request: u32, data: Option<Vec<u8>>) {
        if let Some(d) = &mut self.doc {
            d.js(move |w| w.file_data(request, data));
        }
        self.sync(host);
    }

    /// Cambio lo que dice [`ScriptServices::permission_state`](crate::host::ScriptServices::permission_state):
    /// `change` en los `PermissionStatus`.
    pub fn permissions_changed(&mut self, host: &mut dyn Host) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.permissions_changed());
        }
        self.sync(host);
    }

    /// Respuesta del anfitrion a un permiso que pidio la pagina (la peticion `id` de
    /// [`ScriptServices::request_permission`](crate::host::ScriptServices::request_permission)).
    pub fn permission_reply(&mut self, host: &mut dyn Host, id: u32, granted: Option<bool>) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.permission_reply(id, granted));
        }
        self.sync(host);
    }

    /// Mensaje de otra ventana para un puerto de esta.
    pub fn port_message(&mut self, host: &mut dyn Host, port: u64, data: &[u8], ports: &[(u64, u64)]) {
        if data.len() > MAX_MESSAGE {
            return;
        }
        if let Some(d) = &mut self.doc {
            d.js(|w| w.port_message(port, data, ports));
        }
        self.sync(host);
    }

    /// La pagina es un marco y quien la contiene dejo de mostrarlo: sus medios se paran, como
    /// si los pausara el usuario. Que quede fuera de la vista al desplazar no cuenta.
    pub fn set_rendered(&mut self, host: &mut dyn Host, rendered: bool) {
        if !rendered && let Some(d) = &mut self.doc {
            d.media_pause();
        }
        self.sync(host);
    }

    /// Marcos del documento tal como se grabaron la ultima vez, para anfitriones sin
    /// compositor propio: (clave, caja de contenido en pixeles fisicos).
    pub fn frame_boxes(&self) -> Vec<(u32, IRect)> {
        self.doc.as_ref().and_then(|d| d.view.canvas.frame.as_ref()).map_or(Vec::new(), |f| f.slots.iter().map(|s| (s.key, s.rect)).collect())
    }

    /// Enlaces que se pintan como visitados en los documentos que se carguen a partir de
    /// ahora. El anfitrion decide cuales: el motor no tiene otra fuente, y a los scripts
    /// `:visited` nunca les llega (ver `rsm-css`).
    pub fn set_visited_links(&mut self, urls: Vec<String>) {
        self.visited = Rc::new(urls.into_iter().take(MAX_VISITED).collect());
    }

    /// Retira el documento actual (cancela lo suyo y le avisa con `pagehide`, `visibilitychange` y
    /// `unload`). El anfitrion debe llamarlo mientras aun habla en nombre de ese documento: lo
    /// que hagan sus oyentes es suyo, no del siguiente.
    pub fn unload_document(&mut self, host: &mut dyn Host) {
        if let Some(mut old) = self.doc.take() {
            // Si su marco ya se quito del documento que lo contenia, revive para despedirse.
            old.revive();
            old.cancel_all(host);
            old.media_close(host);
            old.unload(host);
            self.retire(old);
        }
    }

    /// Saca de su agente la ventana del documento `old`, que ya no se usara mas.
    fn retire(&mut self, mut old: Doc) {
        if let Some((agent, _)) = &mut self.agent {
            old.retire(agent);
            // La ventana se suelta ya sin el runtime.
            drop(old);
        }
    }

    // ---- agente ----

    /// Pone en un agente el documento actual, como el de la pagina `page`, y entrega su runtime.
    /// `None` si no ejecuta scripts o ya esta en uno.
    pub fn share(&mut self, page: u32) -> Option<rsm_webapi::Agent> {
        self.doc.as_mut()?.dom.script_mut()?.window.share(page)
    }

    /// Presta el runtime de su agente mientras se atiende algo de esta pagina (`page` en el); se
    /// recupera con [`Page::return_agent`]. Los documentos que se carguen mientras tanto se crean
    /// en el. Los demas documentos del agente tienen que tener prestado lo suyo
    /// ([`Page::lend_peer`]).
    pub fn lend_agent(&mut self, mut agent: rsm_webapi::Agent, page: u32) {
        if let Some(s) = self.doc.as_mut().and_then(|d| d.dom.script_mut()) {
            s.window.lend(&mut agent);
        }
        self.agent = Some((agent, page));
    }

    pub fn return_agent(&mut self) -> Option<rsm_webapi::Agent> {
        let (mut agent, _) = self.agent.take()?;
        if let Some(s) = self.doc.as_mut().and_then(|d| d.dom.script_mut()) {
            s.window.unlend(&mut agent);
        }
        Some(agent)
    }

    /// Deja el documento y la vista a su ventana mientras corre otro documento de su agente.
    pub fn lend_peer(&mut self) {
        if let Some(d) = &mut self.doc {
            d.lend_peer();
        }
    }

    /// Los recupera y dice cuando hay que atender lo que ese codigo dejo pedido.
    pub fn return_peer(&mut self, now: Instant) -> Option<Instant> {
        let d = self.doc.as_mut()?;
        d.return_peer();
        d.script_wakeup(now)
    }

    /// El documento esta en un agente.
    pub fn shared(&self) -> bool {
        self.doc.as_ref().and_then(|d| d.dom.script()).is_some_and(|s| s.window.is_shared())
    }

    /// El proximo documento es una entrada del historial que se dejo desplazada hasta `to`.
    pub fn restore_scroll(&mut self, to: Option<(f32, f32)>) {
        self.restore_scroll = to.filter(|p| *p != (0.0, 0.0));
    }

    /// El proximo documento se carga en la entrada `index` de las suyas (0 salvo al volver a
    /// cargar, restaurada o no, una posterior a otras del mismo documento).
    pub fn starts_at_entry(&mut self, index: u32) {
        self.next_entry = index;
    }

    /// Desplazamiento que conviene recordar para volver a la entrada actual: nada mientras aun
    /// se vuelve a el, y el origen si la pagina lo pone ella (`scrollRestoration = "manual"`).
    pub fn saved_scroll(&mut self) -> Option<(f32, f32)> {
        let d = self.doc.as_mut()?;
        if d.restore_scroll.is_some() {
            return None;
        }
        if d.js(|w| w.scroll_restoration_manual()) == Some(true) {
            return Some((0.0, 0.0));
        }
        Some(d.view.root_scroll(d.dom.doc()))
    }

    /// Empieza un documento. `script` permite ejecutar sus scripts; sin el, la pagina se
    /// comporta como con JavaScript desactivado.
    pub fn load_document(&mut self, host: &mut dyn Host, head: &ResponseHead, script: Option<ScriptOptions>) {
        self.unload_document(host);
        host.set_cursor(Cursor::Arrow);
        // Un documento nuevo da por hecho que tiene el foco si es el de la pestana, y que no en un
        // marco; el anfitrion dice despues si es otra cosa.
        self.env.frame_focus = if self.env.subframe { FrameFocus::Elsewhere } else { FrameFocus::Here };
        let agent = self.agent.as_mut().map(|(a, page)| (a, *page));
        let mut d = Doc::new(self.env.clone(), head, script, None, self.clock, self.frame.clone(), agent);
        d.visited = self.visited.clone();
        d.restore_scroll = self.restore_scroll.take();
        d.entry = std::mem::take(&mut self.next_entry);
        d.form_restore = self.form_restore.take();
        self.doc = Some(d);
        self.frame_tree = None;
        self.apply_window_context();
        let d = self.doc.as_mut().expect("recien creado");
        d.begin(host, head);
        d.report(host);
        host.invalidate(None);
    }

    pub fn document_data(&mut self, host: &mut dyn Host, data: &[u8]) {
        let Some(d) = &mut self.doc else { return };
        if let Some(enc) = d.data(host, data) {
            self.restart_with(host, enc);
        }
        self.sync(host);
    }

    /// Un `<meta charset>` tardio: se vuelve a empezar con esa codificacion y lo ya recibido.
    fn restart_with(&mut self, host: &mut dyn Host, enc: Encoding) {
        let Some(mut d) = self.doc.take() else { return };
        let (head, raw, script) = (d.head(), d.raw.take().unwrap_or_default(), d.script_options.take());
        let (restore, form_restore, entry) = (d.restore_scroll, d.form_restore.take(), d.entry);
        d.cancel_all(host);
        d.media_close(host);
        d.detach_all_frames(host);
        self.retire(d);
        let agent = self.agent.as_mut().map(|(a, page)| (a, *page));
        let mut n = Doc::new(self.env.clone(), &head, script, Some(enc), self.clock, self.frame.clone(), agent);
        n.visited = self.visited.clone();
        n.restore_scroll = restore;
        n.entry = entry;
        n.form_restore = form_restore;
        n.begin(host, &head);
        n.data(host, &raw);
        self.doc = Some(n);
        self.apply_window_context();
        self.apply_frame_tree();
    }

    /// Fin del documento; `failed` si la descarga se corto.
    pub fn document_end(&mut self, host: &mut dyn Host, failed: bool) {
        if let Some(d) = &mut self.doc {
            d.failed = failed;
            // El `<meta>` tardio puede aparecer al final (la deteccion espera a tener texto).
            if let Some(enc) = d.finish(host) {
                self.restart_with(host, enc);
                if let Some(d) = &mut self.doc {
                    d.failed = failed;
                    d.finish(host);
                }
            }
        }
        self.sync(host);
    }

    pub fn fetch_response(&mut self, host: &mut dyn Host, id: RequestId, head: &ResponseHead) {
        let script = self.script_fetch(id);
        if let Some(d) = &mut self.doc {
            d.response(host, id, head);
            d.drain(host);
        }
        // La promesa de `fetch` se cumple aqui: lo que pidan sus reacciones (abrir un medio) no
        // puede esperar al final del cuerpo, que puede no llegar.
        if script {
            self.sync(host);
        }
    }

    /// La peticion `id` la hizo un script (`fetch`, XHR), y sus avisos le ejecutan codigo.
    fn script_fetch(&self, id: RequestId) -> bool {
        self.doc.as_ref().is_some_and(|d| matches!(d.fetches.get(&id), Some(Fetch::Script(..))))
    }

    /// Tiempos de Resource Timing de una respuesta (para la linea de tiempo de la ventana).
    pub fn resource_timing(&mut self, id: RequestId, t: rsm_webapi::ResourceTiming) {
        if let Some(d) = &mut self.doc {
            d.resource_timing(id, t);
        }
    }

    /// Fin y tamanos del cuerpo del documento (Navigation Timing).
    pub fn document_timing(&mut self, b: rsm_webapi::BodyTiming) {
        if let Some(d) = &mut self.doc {
            // Si el documento se vuelve a empezar (otra codificacion), la ventana nueva lo conserva.
            if let Some(o) = &mut d.script_options {
                o.navigation.body = b.clone();
            }
            d.js(move |w| w.navigation_body(&b));
        }
    }

    /// Fin y tamanos del cuerpo de una respuesta (para la linea de tiempo de la ventana).
    pub fn body_timing(&mut self, id: RequestId, b: rsm_webapi::BodyTiming) {
        if let Some(d) = &mut self.doc {
            d.body_timing(id, b);
        }
    }

    pub fn fetch_data(&mut self, host: &mut dyn Host, id: RequestId, data: &[u8]) {
        let script = self.script_fetch(id);
        if let Some(d) = &mut self.doc {
            d.body(id, data);
        }
        // Lo que sus scripts pidieron al recibirlo sale ya: sin ello, lo consumido de un cuerpo no
        // se avisaria hasta el siguiente `tick`, que puede no llegar.
        if script {
            self.deliver(host);
            // Los trozos pueden ser cientos por segundo: lo que cambien se pinta en el
            // siguiente fotograma, no con cada uno.
            if self.doc.as_ref().is_some_and(|d| d.view.pending()) {
                host.request_frame();
            }
        }
    }

    /// Van enviados `sent` bytes del cuerpo de la peticion `id`.
    pub fn upload_sent(&mut self, host: &mut dyn Host, id: RequestId, sent: u64) {
        let Some(d) = &mut self.doc else { return };
        if let Some(Fetch::Script(sid, ..)) = d.fetches.get(&id).cloned() {
            d.js(move |w| w.upload_sent(sid, sent));
            self.sync(host);
        }
    }

    /// Novedad del WebSocket `socket` del documento.
    pub fn ws_notice(&mut self, host: &mut dyn Host, socket: u32, notice: rsm_webapi::WsNotice) {
        if let Some(d) = &mut self.doc {
            d.js(move |w| w.ws_notice(u64::from(socket), notice));
        }
        self.sync(host);
    }

    /// El anfitrion no siguio una redireccion de la peticion `id` por la CSP (`connect-src`);
    /// `blocked` es el origen del destino. Despues llega su [`Page::fetch_end`].
    pub fn fetch_blocked(&mut self, host: &mut dyn Host, id: RequestId, blocked: &str) {
        let Some(d) = &mut self.doc else { return };
        match d.fetches.get(&id).cloned() {
            Some(Fetch::Script(sid, ..)) => {
                d.js(|w| w.fetch_blocked(sid, blocked));
            }
            Some(what) => d.redirect_blocked(host, &what, blocked),
            None => {}
        }
    }

    /// Comprueba `url` con la directiva efectiva `names` de la CSP del documento (cabeceras y
    /// `<meta>`, tambien sin scripts) y avisa de lo que niega; `false` si alguna politica que
    /// bloquea lo niega. `directive`: la que se nombra en el aviso.
    pub fn csp_allows(&mut self, host: &mut dyn Host, directive: &'static str, names: &[&str], url: &str) -> bool {
        let (Some(d), Ok(u)) = (&mut self.doc, Url::parse(url)) else { return true };
        d.csp_allows(host, directive, names, &u, "")
    }

    pub fn fetch_end(&mut self, host: &mut dyn Host, id: RequestId, ok: bool) {
        if let Some(d) = &mut self.doc {
            d.end(host, id, ok);
        }
        self.sync(host);
    }

    pub fn resize(&mut self, host: &mut dyn Host, width: u32, height: u32, scale: f32) {
        let same = (self.env.width, self.env.height, self.env.scale) == (width, height, scale);
        (self.env.width, self.env.height, self.env.scale) = (width, height, scale);
        self.env_changed(host);
        if let Some(d) = self.doc.as_mut().filter(|_| !same) {
            d.js(|w| w.resized());
        }
        self.sync(host);
    }

    /// Pantalla y ventana reales del navegador (`screen`, `outerWidth`, `screenX`,
    /// `device-width`...). Las de todos los marcos de una pestana son las de su ventana.
    pub fn set_screen(&mut self, host: &mut dyn Host, screen: rsm_webapi::ScreenInfo) {
        if self.env.screen == Some(screen) {
            return;
        }
        self.env.screen = Some(screen);
        self.env_changed(host);
    }

    /// Preferencia de movimiento reducido del usuario.
    pub fn set_reduced_motion(&mut self, host: &mut dyn Host, reduced: bool) {
        self.env.reduced_motion = reduced;
        self.env_changed(host);
    }

    pub fn set_zoom(&mut self, host: &mut dyn Host, zoom: f32) {
        self.env.zoom = zoom;
        self.env_changed(host);
    }

    pub fn set_dark(&mut self, host: &mut dyn Host, dark: bool) {
        self.env.dark = dark;
        self.env_changed(host);
    }

    fn env_changed(&mut self, host: &mut dyn Host) {
        if let Some(d) = &mut self.doc {
            let env = Env { scripting: d.view.env.scripting, ..self.env.clone() };
            d.view.environment_changed(env);
            d.view.canvas.forget();
            d.repick_pictures(host);
            d.js(|w| w.media_changed());
        }
        host.invalidate(None);
    }

    /// Algun worker del documento aun tiene trabajo: arrancando, ejecutando o con un temporizador
    /// cercano. Con el reloj manual, quien lo adelanta no debe dejarlo atras.
    pub fn workers_busy(&self) -> bool {
        self.doc.as_ref().and_then(|d| d.dom.script()).is_some_and(|s| s.window.workers_busy())
    }

    /// Cuando vence el temporizador mas cercano de los scripts.
    pub fn timer_due(&self) -> Option<Instant> {
        let s = self.doc.as_ref()?.dom.script()?;
        s.window.next_wakeup().map(|ms| s.instant(ms))
    }

    pub fn set_visible(&mut self, host: &mut dyn Host, visible: bool) {
        self.env.visible = visible;
        if let Some(d) = &mut self.doc {
            let now = d.now();
            d.view.set_visible(visible, now);
            d.js(move |w| {
                w.set_on_screen(visible);
                w.set_hidden(!visible);
            });
        }
        if let Some(d) = &mut self.doc {
            let now = d.now();
            d.media_tick(host, now);
        }
        self.sync(host);
        if visible {
            host.invalidate(None);
            host.request_frame();
        }
    }

    /// El anfitrion compone los videos por su cuenta, por debajo de la pagina: la lista deja un
    /// hueco transparente y el [`crate::compose::Composer`] dice donde queda cada uno. Sin
    /// esto, cada fotograma se dibuja como una imagen mas.
    pub fn set_video_overlay(&mut self, on: bool) {
        self.env.video_overlay = on;
        if let Some(d) = &mut self.doc {
            d.view.env.video_overlay = on;
            d.view.canvas.stale = true;
        }
    }

    /// El anfitrion compone la imagen presentada de los lienzos WebGL opacos por debajo de la
    /// pagina: la lista deja un hueco y el [`crate::compose::Composer`] dice donde queda cada uno
    /// ([`crate::compose::Composer::gl_layers`]). Sin esto, la imagen se lee y se pinta.
    pub fn set_gl_overlay(&mut self, host: &mut dyn Host, on: bool) {
        self.env.gl_overlay = on;
        if let Some(d) = &mut self.doc {
            d.view.env.gl_overlay = on;
            d.view.canvas.stale = true;
            // Los lienzos que dejan la capa vuelven a entregar su imagen ya.
            if !on {
                d.js(|w| w.gl_layers_changed(&[]));
            }
        }
        self.sync(host);
        host.invalidate(None);
    }

    /// El proceso de GPU acaba de arrancar: los lienzos WebGL pendientes se presentan, aunque la
    /// pagina no vuelva a ejecutar nada.
    pub fn gpu_ready(&mut self, host: &mut dyn Host) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.present_webgl());
        }
        self.sync(host);
    }

    /// Formatos de medios que el sistema decodifica de verdad.
    pub fn set_media_formats(&mut self, formats: rsm_media::mime::Formats) {
        if let Some(d) = &mut self.doc {
            d.view.shared.media.borrow_mut().set_formats(formats.clone());
        }
        self.env.formats = Some(formats);
    }

    /// Novedad de un reproductor abierto con [`Host::media_open`].
    pub fn media_event(&mut self, host: &mut dyn Host, player: u32, update: crate::media::MediaUpdate) {
        if let Some(d) = &mut self.doc {
            if let crate::media::MediaUpdate::State(rsm_media::element::Update::Error { code, message }) = &update {
                host.warn(&format!("No se puede reproducir el medio (error {code}): {message}"), d.url.as_str());
            }
            if matches!(update, crate::media::MediaUpdate::State(_)) {
                d.deliver_media_events(host);
            }
            d.media_event(player, update);
            let now = d.now();
            d.media_tick(host, now);
        }
        self.sync(host);
    }

    pub fn input(&mut self, host: &mut dyn Host, event: &InputEvent) {
        if let InputEvent::Focus(on) = event {
            self.env.window_behind = !on;
        }
        if let Some(d) = &mut self.doc {
            d.handle_input(host, event);
            if matches!(event, InputEvent::MouseDown { .. } | InputEvent::KeyDown { .. } | InputEvent::SystemMediaKey { .. } | InputEvent::Wheel { .. }) {
                d.watch.settled = true;
            }
            if d.dom.scripted() {
                d.input_waiting = true;
                host.request_frame();
            }
        }
        self.sync(host);
    }

    /// El foco de la pestana se movio: donde esta ahora respecto a este documento.
    pub fn set_frame_focus(&mut self, host: &mut dyn Host, at: FrameFocus) {
        let old = std::mem::replace(&mut self.env.frame_focus, at);
        if old == at {
            return;
        }
        if let Some(d) = &mut self.doc {
            d.frame_focus(old, at);
        }
        self.sync(host);
    }

    /// La rueda ya la atendio el compositor: la pagina solo avisa a sus scripts.
    pub fn wheel_seen(&mut self, host: &mut dyn Host, event: &InputEvent) {
        if let Some(d) = &mut self.doc {
            d.watch.settled = true;
            d.wheel_seen(event);
        }
        self.sync(host);
    }

    pub fn find(&mut self, host: &mut dyn Host, find_id: u32, text: &str, forward: bool, match_case: bool, next: bool) {
        match &mut self.doc {
            Some(d) => d.find(host, find_id, text, forward, match_case, next),
            None => host.find_result(find_id, 0, 0),
        }
        self.sync(host);
    }

    pub fn stop_find(&mut self, host: &mut dyn Host, action: StopFind) {
        if let Some(d) = &mut self.doc {
            d.stop_find(action);
        }
        self.sync(host);
    }

    /// Una orden de edicion del usuario; `data` es lo que hay en el portapapeles al pegar.
    pub fn edit(&mut self, host: &mut dyn Host, command: EditCommand, command_id: u32, data: Option<&Clipboard>) {
        if let Some(d) = &mut self.doc {
            d.edit(host, command, command_id, data);
        }
        self.sync(host);
    }

    /// Respuesta a [`Host::clipboard_read`] o a una escritura con numero de peticion.
    pub fn clipboard_reply(&mut self, host: &mut dyn Host, request: u32, outcome: &ClipboardOutcome) {
        if let Some(d) = &mut self.doc {
            let outcome = crate::clipboard::outcome_to_web(outcome);
            d.js(move |w| w.clipboard_reply(request, outcome));
        }
        self.sync(host);
    }

    /// El usuario detuvo la carga.
    pub fn stop(&mut self, host: &mut dyn Host) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.stop_document());
            d.stop_loading(host);
            d.finish(host);
        }
        self.sync(host);
    }

    /// Cache de ida y vuelta: si el documento lo admite, le avisa con `pagehide` (`persisted`)
    /// y devuelve `true`; desde entonces el anfitrion no debe llamar a `tick` ni pintar hasta
    /// [`Self::thaw`]. No lo admiten (como en Chrome) los documentos sin terminar de cargar, con
    /// peticiones en curso (tambien `fetch` y XHR de sus scripts), con reproductores de medios
    /// abiertos, con workers o con oyentes de `unload`.
    pub fn freeze(&mut self, host: &mut dyn Host) -> bool {
        let Some(d) = &mut self.doc else { return false };
        if !d.can_freeze() {
            return false;
        }
        // Como Chrome: `pagehide` y despues `visibilitychange` (a `hidden`).
        d.js(|w| w.page_transition(false, true));
        d.js(|w| w.set_hidden(true));
        d.hid = true;
        d.drain(host);
        // Un oyente de `pagehide` pudo pedir algo a la red: entonces ya no se puede.
        d.can_freeze()
    }

    /// El navegador va a dejar el documento: `beforeunload` (ver `Doc::before_unload`).
    /// Verdadero si sus oyentes piden confirmar la salida.
    pub fn before_unload(&mut self, host: &mut dyn Host) -> bool {
        self.doc.as_mut().is_some_and(|d| d.before_unload(host))
    }

    /// El documento tiene oyentes de `beforeunload`: sin ellos el navegador no pregunta.
    pub fn has_before_unload_listeners(&self) -> bool {
        self.doc.as_ref().is_some_and(|d| d.has_before_unload_listeners())
    }

    /// Sale de la cache de ida y vuelta: `pageshow` con `persisted` y a pintar.
    pub fn thaw(&mut self, host: &mut dyn Host) {
        if let Some(d) = &mut self.doc {
            d.hid = false;
            d.title_stale = true;
            d.js(|w| w.page_transition(true, true));
        }
        host.invalidate(None);
        host.request_frame();
        self.sync(host);
    }

    /// El historial volvio a otra URL de este mismo documento: la entrada `index` de las suyas,
    /// contando desde la que lo cargo (0).
    pub fn restore_same_document(&mut self, host: &mut dyn Host, url: &str, index: u32) {
        self.traverse(host, url, index, None, false, false);
    }

    /// [`Page::restore_same_document`] con lo que dice el navegador: las entradas, si lo pidio el
    /// usuario desde la interfaz y si la pagina puede cancelarlo.
    pub fn traverse(&mut self, host: &mut dyn Host, url: &str, index: u32, list: Option<rsm_webapi::HistoryList>, user: bool, cancelable: bool) {
        if let Some(d) = &mut self.doc
            && let Ok(u) = Url::parse(url)
        {
            // `navigate` antes de moverse: la pagina puede cancelarlo o interceptarlo.
            let outcome = d.js(|w| w.history_traverse_announce(url, index, list.as_ref(), user, cancelable)).unwrap_or(rsm_webapi::NavigateOutcome::Proceed);
            // Aplazado (`precommitHandler`), lo hace `HistoryCommand::Traversed` cuando cumpla.
            if !matches!(outcome, rsm_webapi::NavigateOutcome::Cancel | rsm_webapi::NavigateOutcome::Deferred) {
                d.enter_entry(index, u);
                // Interceptado, la vista se mueve al acabar sus manejadores.
                if outcome == rsm_webapi::NavigateOutcome::Proceed {
                    d.history_scroll(rsm_webapi::HistoryScroll::Restore);
                }
                let url = url.to_string();
                d.js(move |w| w.history_traversed(&url, index, list));
            }
        }
        self.sync(host);
    }

    /// Donde estaba desplazada la entrada `index`, segun el navegador: un documento restaurado no
    /// ha pasado por ella. Lo que el documento ya sepa manda.
    pub fn remember_scroll(&mut self, index: u32, at: (f32, f32)) {
        if let Some(d) = &mut self.doc
            && d.entry_scroll.len() < MAX_ENTRY_SCROLLS
        {
            d.entry_scroll.entry(index).or_insert(at);
        }
    }

    /// El usuario deja el documento desde la interfaz hacia la entrada `key` de su historial:
    /// `navigate`, sin poder impedirlo.
    pub fn leaving(&mut self, host: &mut dyn Host, key: &str) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.history_leaving(key));
        }
        self.sync(host);
    }

    /// El navegador cambio las entradas sin recorrerlas (vuelta de la cache de ida y vuelta).
    pub fn history_listed(&mut self, host: &mut dyn Host, list: rsm_webapi::HistoryList) {
        if let Some(d) = &mut self.doc {
            d.js(move |w| w.history_listed(list));
        }
        self.sync(host);
    }

    /// Reloj manual (pruebas): el documento ve solo el tiempo que marca cada `tick`, empezando en
    /// `now`; entre dos `tick` no pasa, por mucho que tarde la maquina. Sin el, el reloj del
    /// documento es el del sistema (adelantado lo que diga `tick`).
    pub fn set_manual_clock(&mut self, now: Instant) {
        self.manual = true;
        self.read_ahead = std::time::Duration::ZERO;
        self.clock = DocTime::fixed(now).with_step(self.step);
        if let Some(d) = self.doc.as_mut() {
            d.clock = self.clock.on_grid_of(d.clock);
        }
    }

    /// Con el reloj manual, cuanto avanza en cada lectura de los scripts (`performance.now()`,
    /// temporizadores); 0, por omision, solo lo mueve `tick`. Sin avance, una pagina que espere
    /// en un bucle a que pase el tiempo no acaba nunca.
    pub fn set_manual_clock_step(&mut self, step: std::time::Duration) {
        self.step = step;
        self.clock = self.clock.with_step(step);
        if let Some(d) = self.doc.as_mut() {
            d.clock = d.clock.with_step(step);
        }
    }

    /// Temporizadores, animaciones y trabajo terminado en otros hilos. Devuelve cuando quiere
    /// la siguiente llamada.
    pub fn tick(&mut self, host: &mut dyn Host, now: Instant) -> Option<Instant> {
        self.clock = if self.manual {
            // Lo que las lecturas adelantaron desde el `tick` anterior se queda: el reloj no
            // retrocede y cada `tick` sigue moviendolo lo que dice.
            if let Some(read) = self.doc.as_ref().and_then(|d| d.clock.fixed_at())
                && let Some(set) = self.clock.fixed_at()
            {
                self.read_ahead += read.saturating_duration_since(set);
            }
            DocTime::fixed(now + self.read_ahead).with_step(self.step)
        } else {
            DocTime::ahead(now.saturating_duration_since(Instant::now()))
        };
        let d = self.doc.as_mut()?;
        d.clock = self.clock.on_grid_of(d.clock);
        let next = d.tick(host, now);
        self.sync(host);
        next
    }

    /// Lleva al anfitrion lo que los scripts dejaron pedido (red, medios), sin pintar.
    fn deliver(&mut self, host: &mut dyn Host) {
        let Some(d) = &mut self.doc else { return };
        d.drain(host);
        if d.media_flush(host) {
            // Los avisos son tareas para los scripts: hace falta otra vuelta.
            (self.env.waker)();
        }
        d.start_wanted(host);
    }

    /// Pone al dia estilos y layout y avisa al anfitrion de las zonas que cambiaron.
    fn sync(&mut self, host: &mut dyn Host) {
        let Some(d) = &mut self.doc else { return };
        // Lienzos que no pudieron ir como capa en el ultimo pintado: entregan su imagen.
        let refused = std::mem::take(&mut *d.view.shared.gl_refused.borrow_mut());
        if !refused.is_empty() {
            d.js(|w| w.gl_layers_changed(&refused));
        }
        self.deliver(host);
        let Some(d) = &mut self.doc else { return };
        d.judge_shadow_styles(host);
        if !self.env.visible {
            return;
        }
        let moving = d.view.animating();
        if moving {
            host.request_frame();
        }
        if !d.view.pending() {
            return;
        }
        let now = d.now();
        if d.paint_blocked(now) {
            return;
        }
        // Mientras llega el documento no se recalcula con cada trozo: en una pagina grande
        // cada pasada cuesta mas que analizarlo, y la carga se iria en eso.
        if !d.parsed
            && let Some((at, cost)) = self.laid
            && at.elapsed() < cost * 2
        {
            host.request_frame();
            return;
        }
        let began = Instant::now();
        d.prepare(host, now);
        match d.view.frame(d.dom.doc(), now) {
            None => host.invalidate(None),
            Some(zones) => zones.into_iter().for_each(|z| host.invalidate(Some(z))),
        }
        d.observe_paint(host);
        self.laid = Some((Instant::now(), began.elapsed()));
        if !d.view.shared.gl_refused.borrow().is_empty() {
            (self.env.waker)();
        }
        // El calculo de estilos puede haber iniciado una transicion.
        if !moving && d.view.animating() {
            host.request_frame();
        }
    }

    /// Lista de dibujo de lo visible.
    pub fn paint(&mut self, host: &mut dyn Host) -> Painted {
        let blank = |dark: bool| {
            let background = if dark { rsm_gfx::Color::rgb(18, 18, 18) } else { rsm_gfx::Color::WHITE };
            Painted { list: Arc::new(DisplayList { background, ..DisplayList::default() }), scroll: None }
        };
        let Some(d) = &mut self.doc else { return blank(self.env.dark) };
        let now = d.now();
        if d.paint_blocked(now) {
            return blank(false);
        }
        d.prepare(host, now);
        let (list, scroll) = d.view.present(d.dom.doc(), now);
        d.observe_paint(host);
        if !d.view.shared.gl_refused.borrow().is_empty() {
            (self.env.waker)();
        }
        if d.first_paint() {
            // Sin esto, el salto al fragmento esperaria al siguiente suceso de la pagina.
            host.request_frame();
        }
        d.start_wanted(host);
        if d.view.animating() {
            host.request_frame();
        }
        Painted { list, scroll }
    }

    /// Con `composited`: lo que el compositor necesita para ponerse al dia. `None` si aun no hay
    /// nada que mostrar.
    pub fn commit(&mut self, host: &mut dyn Host) -> Option<Commit> {
        let d = self.doc.as_mut()?;
        let now = d.now();
        if d.paint_blocked(now) {
            return None;
        }
        d.prepare(host, now);
        let (frame, order) = d.view.hand_over(d.dom.doc(), now);
        d.observe_paint(host);
        if !d.view.shared.gl_refused.borrow().is_empty() {
            (self.env.waker)();
        }
        if d.first_paint() {
            // Sin esto, el salto al fragmento esperaria al siguiente suceso de la pagina.
            host.request_frame();
        }
        d.start_wanted(host);
        if d.view.animating() {
            host.request_frame();
        }
        Some(Commit { frame, order })
    }

    /// El compositor desplazo el documento a `to` (pixeles fisicos); `serial` es la ultima orden
    /// de la pagina que habia atendido.
    pub fn scrolled(&mut self, host: &mut dyn Host, to: (f32, f32), serial: u32) {
        if let Some(d) = &mut self.doc
            && d.view.follow(d.dom.doc(), to, serial)
        {
            d.watch.settled = true;
            // Los observadores, `scroll` y lo que hay bajo el raton van en el proximo `tick`.
            d.moved = true;
            host.request_frame();
        }
        self.sync(host);
    }

    /// El documento actual ejecuta scripts.
    pub fn scripted(&self) -> bool {
        self.doc.as_ref().is_some_and(|d| d.dom.scripted())
    }

    pub fn memory_bytes(&self) -> usize {
        self.doc.as_ref().map_or(0, |d| {
            d.view.memory() + d.view.shared.media.borrow().memory() + d.raw.as_ref().map_or(0, Vec::capacity) + d.dom.doc().len() * 160 + d.dom.js_bytes()
        })
    }

    // --- Consultas, para pruebas y diagnostico ---

    /// Veces que se volvio a leer un `<style>` que cambio un script, en el documento actual.
    pub fn style_installs(&self) -> u64 {
        self.doc.as_ref().map_or(0, |d| d.view.style_installs)
    }

    /// Pasadas de layout del documento actual.
    pub fn layout_passes(&self) -> u64 {
        self.doc.as_ref().map_or(0, |d| d.view.layout_passes)
    }

    /// Veces que se han puesto al dia los observadores de tamano e interseccion (para medir
    /// trabajo).
    pub fn observer_passes(&self) -> u64 {
        self.doc.as_ref().map_or(0, |d| d.view.observer_passes)
    }

    /// Cajas que colocaron de nuevo las pasadas de layout del documento actual.
    pub fn boxes_laid_out(&self) -> u64 {
        self.doc.as_ref().map_or(0, |d| d.view.boxes_laid_out)
    }

    /// Elementos que recalcularon las pasadas de estilos del documento actual.
    pub fn restyled_elements(&self) -> u64 {
        self.doc.as_ref().map_or(0, |d| d.view.restyled_elements)
    }

    /// Elementos que miraron, tras la ultima pasada de estilos que los busco, la busqueda de
    /// imagenes de los estilos y la de transiciones y animaciones.
    pub fn style_scans(&self) -> (usize, usize) {
        self.doc.as_ref().map_or((0, 0), |d| (d.view.images_checked, d.view.anims.checked))
    }

    /// No queda trabajo en otros hilos cuyo resultado cambie lo pintado.
    pub fn idle(&self) -> bool {
        self.doc.as_ref().is_none_or(|d| d.parsed && !d.busy() && !d.view.shared.images.borrow().decoding())
    }

    pub fn document(&self) -> Option<&Document> {
        self.doc.as_ref().map(|d| d.dom.doc())
    }

    /// Imagenes que la pagina guarda en memoria.
    pub fn image_count(&self) -> usize {
        self.doc.as_ref().map_or(0, |d| d.view.shared.images.borrow().len())
    }

    /// Bytes en uso del heap de los scripts, vivo y aun sin recoger.
    pub fn script_heap_bytes(&mut self) -> usize {
        self.doc.as_mut().and_then(|d| d.js(|w| w.lent_runtime().map(|rt| rt.memory_usage()))).flatten().unwrap_or(0)
    }

    /// Fuerza una recoleccion del heap de los scripts.
    pub fn collect_garbage(&mut self) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.collect_garbage());
        }
    }

    /// Ejecuta codigo en la pagina y devuelve su resultado como texto, o el mensaje de la
    /// excepcion. Solo para la orden `js` del modo de prueba (y las pruebas): la pagina no llega
    /// aqui. `None` si el documento no tiene scripts.
    pub fn eval(&mut self, host: &mut dyn Host, source: &str) -> Option<Result<String, String>> {
        // `%heap` (no es JS valido; en la pagina es SyntaxError): reparto del heap JS de lo vivo,
        // tras una recoleccion completa.
        // `%frameviews`: cuantas vistas de documentos en blanco hay hechas.
        if source == "%frameviews" {
            return Some(Ok(self.doc.as_ref()?.view.frame_views().to_string()));
        }
        // `%framepoint x y`: el marco con documento en blanco en ese punto y el punto en el.
        if let Some(at) = source.strip_prefix("%framepoint ") {
            let d = self.doc.as_ref()?;
            let (x, y) = at.split_once(' ')?;
            let (x, y): (f32, f32) = (x.parse().ok()?, y.parse().ok()?);
            let inside = |n: &NodeId| crate::paint::blankframe::frame_point(&d.view, *n, x, y, true).map(|p| (*n, p));
            let found = d.view.hit_test(d.dom.doc(), x, y).map(|h| h.element).as_ref().and_then(inside);
            let show = |(n, p): (NodeId, (f32, f32))| format!("{} {} {}", d.dom.doc().attr(n, "id").unwrap_or(""), p.0, p.1);
            return Some(Ok(found.map_or_else(|| "-".to_string(), show)));
        }
        if source == "%heap" {
            return self.doc.as_mut()?.js(|w| {
                let Some(rt) = w.lent_runtime() else { return Err("sin ejecutar".to_string()) };
                rt.collect_garbage();
                Ok(rt.heap_stats().to_string())
            });
        }
        // `%guiones`: los guiones internos de carga tardia que han llegado a correr.
        if source == "%guiones" {
            return self.doc.as_mut()?.js(|w| Ok(w.deferred_ran().join(" ")));
        }
        let src = source.to_string();
        let r = self.doc.as_mut()?.js(move |w| w.eval(&src, "rsm:eval"));
        self.sync(host);
        r
    }

    /// Caja de un nodo en px CSS del viewport: (x, y, ancho, alto).
    pub fn node_rect(&mut self, node: NodeId) -> Option<[f32; 4]> {
        let d = self.doc.as_mut()?;
        let now = d.now();
        d.view.flush(d.dom.doc(), now);
        d.view.layout.bounding_client_rect(node).map(|r| [r.x, r.y, r.w, r.h])
    }

    /// Desplazamiento del documento en px CSS.
    pub fn scroll_position(&self) -> (f32, f32) {
        self.doc.as_ref().map_or((0.0, 0.0), |d| d.view.root_scroll(d.dom.doc()))
    }

    /// Rellena el formulario del campo `field` (el ultimo anunciado con
    /// [`host::Host::autofill_focus`]). Devuelve los campos rellenados.
    pub fn autofill(&mut self, host: &mut dyn Host, field: u32, values: &[(crate::autofill::Role, String)]) -> usize {
        let n = self.doc.as_mut().map_or(0, |d| d.autofill(field, values));
        self.sync(host);
        n
    }

    /// Valor actual de un control de formulario.
    pub fn control_value(&self, node: NodeId) -> Option<String> {
        let d = self.doc.as_ref()?;
        let forms = d.view.shared.forms.borrow();
        forms.get(node).map(|_| forms.value(d.dom.doc(), node))
    }

    /// Valor computado de una propiedad de un elemento.
    pub fn computed(&mut self, node: NodeId, property: &str) -> Option<String> {
        let d = self.doc.as_mut()?;
        let now = d.now();
        d.view.flush(d.dom.doc(), now);
        d.view.styles.style(node).map(|s| s.resolved_value(property))
    }

    /// Texto seleccionado en el documento.
    pub fn selected_text(&self) -> String {
        self.doc.as_ref().map_or(String::new(), |d| d.selected_text())
    }
}

/// CSP `base-uri` y `form-action`: no tienen respaldo de `default-src`.
pub(crate) const BASE_URI: &[&str] = &["base-uri"];
pub(crate) const FORM_ACTION: &[&str] = &["form-action"];
