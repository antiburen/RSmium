//! Ciclo de vida de un documento: analisis incremental, hojas de estilo, recursos, estado de
//! carga, temporizadores y pintura.
//!
//! Con scripts ([`ScriptOptions`]), el documento pasa a ser de la ventana de `rsm-webapi` y
//! este modulo solo lo lee; lo que los scripts provocan se atiende en `scripted.rs`.
//!
//! No soportado: `Content-Security-Policy` fuera de los scripts (no restringe imagenes ni
//! estilos), `<embed>` y `<object>` salvo con imagenes (`pictures.rs`) o con un PDF (los marcos, `<iframe>`, `<frame>` y los PDF incrustados, estan en `frames.rs`), `<meta name=viewport>` (el viewport es siempre el de la ventana), hojas
//! alternativas y el icono implicito `/favicon.ico`, que la pagina no pide.

use crate::compose::{Frame, ScrollOrder};
use crate::controls;
use crate::dom::{Dom, Lent};
use crate::fonts::FontRequest;
use crate::host::*;
use crate::images::looks_like_svg;
use crate::input::InputState;
use crate::limits::*;
use crate::script::{Script, TimeBase};
use crate::svg;
use crate::util::{self, collapse, trim};
use crate::view::{Env, SheetSlot, View, allowed};
use rsm_css::{MediaList, Origin, StyleSheet};
use rsm_dom::{Document, Namespace, NodeId};
use rsm_gfx::{DisplayList, IRect};
use rsm_html::encoding::{Bom, Decoder, Detection, sniff_bom};
use rsm_html::{Encoding, Notification, ParseEvent, Parser, ParserOptions};
use rsm_url::Url;
use rsm_webapi as w;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod csp;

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
    /// `<link rel=preload>`: al acabar, `load` o `error` en su elemento.
    Preload(NodeId),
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

pub(crate) struct Doc {
    pub dom: Dom,
    pub view: Lent<View>,
    pub url: Url,
    pub base: Url,
    pub default_target: Option<String>,
    pub input: InputState,
    /// Con lo que se crean los scripts, por si hay que volver a empezar el documento.
    script_options: Option<ScriptOptions>,
    /// Marcos (`<iframe>`) del documento.
    pub(crate) frames: crate::frames::Frames,
    /// La pagina es un marco: lo que decidio el anfitrion.
    pub(crate) frame: Option<FrameOptions>,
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
    /// Estilos ya ofrecidos a los observadores de tamano e interseccion.
    pub(crate) observed: (u64, (f32, f32)),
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
    pub(crate) base_set: bool,
    title: Option<String>,
    pub(crate) policy: Option<ReferrerPolicy>,
    loading: HashMap<u32, Loading>,
    next_load: u32,
    sheets: usize,
    pub(crate) fetches: HashMap<RequestId, Fetch>,
    /// `connect-src` de las peticiones de scripts que aun no salieron, por su numero en la ventana.
    pub(crate) script_csp: HashMap<u64, Vec<Vec<String>>>,
    queue: VecDeque<(FetchRequest, Fetch, Option<CspLists>)>,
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
    pub(crate) ahead: TimeBase,
    /// Analisis especulativo del HTML que el parser aun no ha alcanzado (ver `preload`).
    scanner: Option<crate::preload::Scanner>,
    /// Base que fijaria un `<base>` visto por el escaner.
    scan_base: Option<Url>,
    preloads: Vec<Preload>,
    /// URL ya pedidas por el documento, para no adelantarlas otra vez.
    asked: std::collections::HashSet<Rc<str>>,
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
    /// Reloj que dicta `tick` (adelanto sobre el del sistema, o fijo).
    ahead: TimeBase,
    /// Enlaces que el anfitrion da por visitados para los documentos siguientes.
    visited: Rc<std::collections::HashSet<String>>,
    /// La pagina es un marco dentro de otra.
    frame: Option<FrameOptions>,
    pub(crate) doc: Option<Doc>,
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
            no_scrollbars: false,
            frame_margin: (None, None),
            formats: None,
            video_overlay: false,
            screen: None,
        };
        Page { env, ahead: TimeBase::default(), visited: Rc::default(), frame: None, doc: None, laid: None }
    }

    /// La pagina es un marco dentro de otra: vale para los documentos que se carguen a partir
    /// de ahora. Su lienzo no tiene fondo propio y sus scripts ven `parent` y `top`.
    pub fn set_frame(&mut self, frame: FrameOptions) {
        self.env.subframe = true;
        self.env.no_scrollbars = frame.no_scrollbars;
        self.env.frame_margin = frame.margin;
        self.frame = Some(frame);
    }

    /// El marco `key` del documento termino de cargar.
    pub fn frame_loaded(&mut self, host: &mut dyn Host, key: u32) {
        if let Some(d) = &mut self.doc {
            d.frame_loaded(key);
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

    /// Novedad de `BroadcastChannel` o Web Locks para el documento (`ctx` 0) o uno de sus workers.
    pub fn coord_event(&mut self, host: &mut dyn Host, ctx: u32, ev: rsm_webapi::CoordEvent) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.coord_event(ctx, ev));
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
            old.cancel_all(host);
            old.media_close(host);
            old.unload(host);
        }
    }

    /// Empieza un documento. `script` permite ejecutar sus scripts; sin el, la pagina se
    /// comporta como con JavaScript desactivado.
    pub fn load_document(&mut self, host: &mut dyn Host, head: &ResponseHead, script: Option<ScriptOptions>) {
        self.unload_document(host);
        host.set_cursor(Cursor::Arrow);
        let mut d = Doc::new(self.env.clone(), head, script, None, self.ahead, self.frame.clone());
        d.visited = self.visited.clone();
        self.doc = Some(d);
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
        let Some(d) = &mut self.doc else { return };
        let (head, raw, script) = (d.head(), d.raw.take().unwrap_or_default(), d.script_options.take());
        d.cancel_all(host);
        d.media_close(host);
        d.detach_all_frames(host);
        let mut n = Doc::new(self.env.clone(), &head, script, Some(enc), self.ahead, self.frame.clone());
        n.visited = self.visited.clone();
        n.begin(host, &head);
        n.data(host, &raw);
        self.doc = Some(n);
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
        if let Some(d) = &mut self.doc {
            d.response(host, id, head);
        }
    }

    /// Tiempos de Resource Timing de una respuesta (para la linea de tiempo de la ventana).
    pub fn resource_timing(&mut self, id: RequestId, t: rsm_webapi::ResourceTiming) {
        if let Some(d) = &mut self.doc {
            d.resource_timing(id, t);
        }
    }

    /// Fin y tamanos del cuerpo de una respuesta (para la linea de tiempo de la ventana).
    pub fn body_timing(&mut self, id: RequestId, b: rsm_webapi::BodyTiming) {
        if let Some(d) = &mut self.doc {
            d.body_timing(id, b);
        }
    }

    pub fn fetch_data(&mut self, _host: &mut dyn Host, id: RequestId, data: &[u8]) {
        if let Some(d) = &mut self.doc {
            d.body(id, data);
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
            d.js(|w| w.media_changed());
        }
        host.invalidate(None);
    }

    pub fn set_visible(&mut self, host: &mut dyn Host, visible: bool) {
        self.env.visible = visible;
        if let Some(d) = &mut self.doc {
            let now = d.now();
            d.view.set_visible(visible, now);
            d.js(move |w| w.set_hidden(!visible));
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
            d.media_event(player, update);
            let now = d.now();
            d.media_tick(host, now);
        }
        self.sync(host);
    }

    pub fn input(&mut self, host: &mut dyn Host, event: &InputEvent) {
        if let Some(d) = &mut self.doc {
            d.handle_input(host, event);
        }
        self.sync(host);
    }

    /// La rueda ya la atendio el compositor: la pagina solo avisa a sus scripts.
    pub fn wheel_seen(&mut self, host: &mut dyn Host, event: &InputEvent) {
        if let Some(d) = &mut self.doc {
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

    pub fn edit(&mut self, host: &mut dyn Host, command: EditCommand, command_id: u32, text: Option<&str>) {
        if let Some(d) = &mut self.doc {
            d.edit(host, command, command_id, text);
        }
        self.sync(host);
    }

    /// El usuario detuvo la carga.
    pub fn stop(&mut self, host: &mut dyn Host) {
        if let Some(d) = &mut self.doc {
            d.cancel_all(host);
            d.stopped = true;
            d.refresh = None;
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
            d.js(|w| w.page_transition(true, true));
        }
        host.invalidate(None);
        host.request_frame();
        self.sync(host);
    }

    /// El historial volvio a otra URL de este mismo documento: la entrada `index` de las suyas,
    /// contando desde la que lo cargo (0).
    pub fn restore_same_document(&mut self, host: &mut dyn Host, url: &str, index: u32) {
        if let Some(d) = &mut self.doc
            && let Ok(u) = Url::parse(url)
        {
            let doc = d.dom.doc();
            if d.entry_scroll.len() < MAX_ENTRY_SCROLLS {
                d.entry_scroll.insert(d.entry, d.view.root_scroll(doc));
            }
            d.entry = index;
            // Como Chrome: la entrada vuelve donde se dejo; si no se conoce, a su fragmento.
            match (d.entry_scroll.get(&index).copied(), doc.document_element()) {
                (Some((x, y)), Some(root)) => {
                    d.view.stop_glide(root);
                    d.view.scroll_to(doc, root, x, y);
                }
                _ => d.go_to_fragment(&u),
            }
            d.url = u;
            let url = url.to_string();
            d.js(move |w| w.history_traversed(&url, index));
        }
        self.sync(host);
    }

    /// Reloj fijo en `at`: desde ahora el instante de la pagina (temporizadores, fotogramas,
    /// `performance.now()`) solo avanza con [`Page::tick`], sin contar el tiempo real que pase
    /// entre medias. Para pruebas que no deben depender de la carga de la maquina.
    pub fn fix_clock(&mut self, at: Instant) {
        self.ahead = TimeBase::Fixed(at);
        if let Some(d) = self.doc.as_mut() {
            d.ahead = self.ahead;
        }
    }

    /// Temporizadores, animaciones y trabajo terminado en otros hilos. Devuelve cuando quiere
    /// la siguiente llamada.
    pub fn tick(&mut self, host: &mut dyn Host, now: Instant) -> Option<Instant> {
        self.ahead = self.ahead.at(now);
        let d = self.doc.as_mut()?;
        d.ahead = self.ahead;
        let next = d.tick(host, now);
        self.sync(host);
        next
    }

    /// Pone al dia estilos y layout y avisa al anfitrion de las zonas que cambiaron.
    fn sync(&mut self, host: &mut dyn Host) {
        let Some(d) = &mut self.doc else { return };
        d.drain(host);
        if d.media_flush(host) {
            // Los avisos son tareas para los scripts: hace falta otra vuelta.
            (self.env.waker)();
        }
        d.start_wanted(host);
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
        self.laid = Some((Instant::now(), began.elapsed()));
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

    /// Pasadas de layout del documento actual.
    pub fn layout_passes(&self) -> u64 {
        self.doc.as_ref().map_or(0, |d| d.view.layout_passes)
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

    /// Fuerza una recoleccion del heap de los scripts.
    pub fn collect_garbage(&mut self) {
        if let Some(d) = &mut self.doc {
            d.js(|w| w.collect_garbage());
        }
    }

    /// Ejecuta codigo en la pagina y devuelve su resultado como texto, o el mensaje de la
    /// excepcion. Para pruebas y diagnostico; `None` si el documento no tiene scripts.
    pub fn eval(&mut self, host: &mut dyn Host, source: &str) -> Option<Result<String, String>> {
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

impl Doc {
    fn new(mut env: Env, head: &ResponseHead, script: Option<ScriptOptions>, forced: Option<Encoding>, ahead: TimeBase, frame: Option<FrameOptions>) -> Doc {
        let url = Url::parse(&head.url).or_else(|_| Url::parse("about:blank")).expect("about:blank es valida");
        let mime = head.mime();
        let kind = match &*mime {
            "" | "text/html" | "application/xhtml+xml" => DocKind::Html,
            m if m.starts_with("image/") => DocKind::Image,
            _ => DocKind::Text,
        };
        // Solo los documentos HTML de la red ejecutan scripts; en un marco, tambien los que
        // el anfitrion sirvio sin red (`about:srcdoc`, `data:`), que ya decidio si pueden.
        let script = script.filter(|_| kind == DocKind::Html && (frame.is_some() || matches!(url.scheme(), "http" | "https")));
        // Un documento `about:` resuelve sus URL contra el que lo contiene.
        let about_base = frame.as_ref().filter(|_| url.scheme() == "about").and_then(|f| Url::parse(&f.base).ok());
        let charset = forced.map(|e| e.name().to_string()).or_else(|| head.charset());
        let parser = |scripting: bool| {
            // Sin BOM, cabecera ni `<meta>`, deteccion por el contenido (con la pista del dominio).
            let detection = Some(Detection::for_url(url.scheme(), url.host_str().unwrap_or("")));
            let opts = ParserOptions { scripting, detection, ..ParserOptions::default() };
            match (kind, forced) {
                (DocKind::Html, Some(e)) => Parser::with_encoding(e, opts),
                (DocKind::Html, None) => Parser::for_bytes(charset.as_deref(), opts),
                _ => Parser::new(opts),
            }
        };
        let now = ahead.now();
        let csp: Vec<String> = head.headers.iter().filter(|h| h.0.eq_ignore_ascii_case("content-security-policy")).map(|h| h.1.clone()).collect();
        let csp_report_only: Vec<String> =
            head.headers.iter().filter(|h| h.0.eq_ignore_ascii_case("content-security-policy-report-only")).map(|h| h.1.clone()).collect();
        let csp_policies = csp
            .iter()
            .flat_map(|h| rsm_webapi::CspPolicy::parse_list(h))
            .chain(csp_report_only.iter().flat_map(|h| rsm_webapi::CspPolicy::parse_report_only_list(h)))
            .collect();
        let window = script.as_ref().and_then(|o| {
            let content_type = if mime.is_empty() { "text/html" } else { &mime };
            Script::new(
                o,
                parser(true),
                (&url, content_type, charset.as_deref().unwrap_or("UTF-8")),
                csp.clone(),
                (now, ahead),
                frame.as_ref(),
                (env.waker.clone(), env.fonts.clone()),
            )
            .ok()
        });
        let dom = match window {
            Some(mut s) => {
                for h in &csp_report_only {
                    s.window.add_csp_report_only(h);
                }
                Dom::scripted_with(s)
            }
            None => Dom::plain(parser(false)),
        };
        env.scripting = dom.scripted();
        Doc {
            ahead,
            script_options: script,
            frames: Default::default(),
            frame,
            csp,
            csp_report_only,
            csp_policies,
            scan_csp: Vec::new(),
            loads: Vec::new(),
            frame_at: None,
            scroll_seen: (0.0, 0.0),
            observed: (u64::MAX, (0.0, 0.0)),
            console_quota: (now, crate::scripted::CONSOLE_BURST),
            draining: false,
            visited: Rc::default(),
            dom,
            view: Lent::new(View::new(env, about_base.as_ref().unwrap_or(&url))),
            base: about_base.unwrap_or_else(|| url.clone()),
            url,
            default_target: None,
            input: InputState::default(),
            kind,
            decoder: None,
            raw: (kind == DocKind::Html && forced.is_none()).then(Vec::new),
            charset,
            encoding: forced,
            received: 0,
            parsed: false,
            finished: false,
            stopped: false,
            failed: false,
            blocked: false,
            open_scripts: 0,
            base_set: false,
            title: None,
            policy: head.header("referrer-policy").and_then(ReferrerPolicy::parse),
            loading: HashMap::new(),
            next_load: 0,
            sheets: 0,
            fetches: HashMap::new(),
            script_csp: HashMap::new(),
            queue: VecDeque::new(),
            buffers: HashMap::new(),
            counts: (0, 0),
            lazy: Vec::new(),
            swept: (0, now),
            tidy: (None, 0),
            tidied: now.checked_sub(TIDY_PERIOD).unwrap_or(now),
            tidy_bytes: 0,
            icon: None,
            refresh: None,
            started: now,
            painted: false,
            entry: 0,
            entry_scroll: HashMap::new(),
            hid: false,
            body_seen: false,
            reported: None,
            styles_seen: u64::MAX,
            last: None,
            fragment_pending: false,
            moved: false,
            caret_at: now + CARET_BLINK,
            scanner: (kind == DocKind::Html).then(crate::preload::Scanner::default),
            scan_base: None,
            preloads: Vec::new(),
            asked: std::collections::HashSet::new(),
        }
    }

    /// Cabecera con la que se puede volver a crear el documento.
    fn head(&self) -> ResponseHead {
        let headers = self
            .csp
            .iter()
            .map(|c| ("content-security-policy".to_string(), c.clone()))
            .chain(self.csp_report_only.iter().map(|c| ("content-security-policy-report-only".to_string(), c.clone())))
            .collect();
        ResponseHead { url: self.url.as_str().into(), status: 200, content_type: "text/html".into(), headers, ..ResponseHead::default() }
    }

    /// Instante actual segun el reloj que marca `tick`.
    pub fn now(&self) -> Instant {
        self.ahead.now()
    }

    fn begin(&mut self, host: &mut dyn Host, head: &ResponseHead) {
        self.sync_style_csp();
        if let Some(r) = head.header("refresh") {
            self.set_refresh(r);
        }
        let name = self.url.path().rsplit('/').next().unwrap_or("").to_string();
        match self.kind {
            DocKind::Html => {}
            DocKind::Text => {
                let enc = self.charset.as_deref().and_then(|c| Encoding::for_label(c.as_bytes())).unwrap_or(Encoding::Utf8);
                self.decoder = Some(Decoder::with_options(enc, false, Bom::Sniff));
                self.dom.feed_str("<!DOCTYPE html><html><head><meta name=\"color-scheme\" content=\"light dark\"></head><body><pre style=\"word-wrap: break-word; white-space: pre-wrap;\">");
            }
            DocKind::Image => {
                let mut key = self.url.clone();
                key.set_fragment(None);
                let k: Rc<str> = Rc::from(key.as_str());
                let mut images = self.view.shared.images.borrow_mut();
                images.add(&k, false);
                // Es la respuesta del propio documento: de su origen.
                images.set_opaque(&k, false);
                drop(images);
                let mut html = String::from("<!DOCTYPE html><html style=\"height:100%\"><head><title>");
                escape(&name, &mut html);
                html.push_str("</title></head><body style=\"margin:0;height:100%;background:#0e0e0e;display:flex;align-items:center;justify-content:center\"><img style=\"max-width:100%;max-height:100%;background:#fff\" src=\"");
                escape(key.as_str(), &mut html);
                html.push_str("\">");
                self.dom.feed_str(&html);
                self.dom.finish();
            }
        }
        self.pump(host);
    }

    /// Recibe datos del documento. Devuelve la codificacion con la que hay que volver a empezar.
    /// Resuelve `href` contra `base` con la consulta en la codificacion del documento ("encoding-parse a
    /// URL"), con la que ya se sabe.
    pub(crate) fn join_in_doc_encoding(&self, base: &Url, href: &str) -> Option<Url> {
        let enc = self.encoding.or_else(|| self.charset.as_deref().and_then(|c| Encoding::for_label(c.as_bytes()))).unwrap_or(Encoding::Utf8);
        match enc.output_encoding() {
            Encoding::Utf8 => base.join(href).ok(),
            e => Url::parse_with_base_encoded(href, Some(base), &|q, sink| rsm_html::encoding::encode_or_fail_for_url(e, q, sink)).ok(),
        }
    }

    /// Codificacion del documento: la del parser (se guarda) o la de la cabecera.
    pub(crate) fn doc_encoding(&mut self) -> Encoding {
        if let Some(e) = self.dom.encoding() {
            self.encoding = Some(e);
        }
        self.encoding.or_else(|| self.charset.as_deref().and_then(|c| Encoding::for_label(c.as_bytes()))).unwrap_or(Encoding::Utf8)
    }

    fn data(&mut self, host: &mut dyn Host, data: &[u8]) -> Option<Encoding> {
        if self.stopped || self.received >= MAX_DOCUMENT {
            return None;
        }
        let data = &data[..data.len().min(MAX_DOCUMENT - self.received)];
        self.received += data.len();
        match self.kind {
            DocKind::Html => {
                if let Some(raw) = &mut self.raw {
                    if raw.len() + data.len() <= MAX_RESTART_BYTES {
                        raw.extend_from_slice(data);
                    } else {
                        self.raw = None;
                    }
                }
                self.dom.feed(data);
                self.doc_encoding();
                let enc = self.pump(host);
                self.speculate(host, data);
                return enc;
            }
            DocKind::Text => {
                if self.received <= MAX_PLAIN_TEXT
                    && let Some(dec) = &mut self.decoder
                {
                    let (mut text, mut html) = (String::new(), String::new());
                    dec.decode(data, false, &mut text);
                    escape(&text, &mut html);
                    self.dom.feed_str(&html);
                }
            }
            DocKind::Image => {
                let mut key = self.url.clone();
                key.set_fragment(None);
                let known = self.view.shared.images.borrow_mut().receive(key.as_str(), data);
                if known {
                    self.image_changed(key.as_str());
                }
                return None;
            }
        }
        self.pump(host)
    }

    /// No llegaran mas datos del documento.
    /// Fin de los datos. Devuelve la codificacion de un `<meta>` tardio que obliga a empezar de nuevo.
    fn finish(&mut self, host: &mut dyn Host) -> Option<Encoding> {
        if self.finished {
            self.report(host);
            return None;
        }
        self.finished = true;
        if self.kind == DocKind::Image {
            let mut key = self.url.clone();
            key.set_fragment(None);
            let key: Rc<str> = key.as_str().into();
            let svg = self.view.shared.images.borrow().info(&key).is_some_and(|i| i.1.is_none());
            self.view.shared.images.borrow_mut().finish(&key, !self.failed || self.received > 0, svg);
            self.image_changed(&key);
            if let Some((_, Some(s))) = self.view.shared.images.borrow().info(&key)
                && let (Some(w), Some(h)) = (s.width, s.height)
            {
                let name = self.url.path().rsplit('/').next().unwrap_or("");
                host.set_title(&format!("{name} ({w}\u{00d7}{h})"));
            }
        } else {
            self.dom.finish();
        }
        // Si el parser espera a un script, seguira cuando llegue (`resume`).
        let restart = self.pump(host);
        self.report(host);
        restart
    }

    /// Anota en el historial una navegacion dentro del documento.
    pub(crate) fn note_same_document(&mut self, host: &mut dyn Host, url: &Url, replace: bool) {
        host.same_document_navigation(url.as_str(), replace);
        if !replace {
            if self.entry_scroll.len() < MAX_ENTRY_SCROLLS {
                let doc = self.dom.doc();
                self.entry_scroll.insert(self.entry, self.view.root_scroll(doc));
            }
            self.entry = self.entry.saturating_add(1);
            // Las entradas siguientes dejan de existir.
            let e = self.entry;
            self.entry_scroll.retain(|k, _| *k < e);
        }
    }

    pub(crate) fn pump_more(&mut self, host: &mut dyn Host) {
        // Un cambio de codificacion a estas alturas ya no puede rehacer el documento.
        self.pump(host);
    }

    /// Avisa al anfitrion del titulo, solo si cambia: `document.title = x` llega por el API y otra
    /// vez como cambio del texto de `<title>`.
    pub(crate) fn tell_title(&mut self, host: &mut dyn Host, title: String) {
        if self.title.as_ref() != Some(&title) {
            host.set_title(&title);
            self.title = Some(title);
        }
    }

    /// Avanza el analisis con lo recibido.
    fn pump(&mut self, host: &mut dyn Host) -> Option<Encoding> {
        if self.blocked {
            return None;
        }
        loop {
            let ev = self.dom.run();
            for n in self.dom.take_notifications() {
                match n {
                    Notification::ElementInserted(n) => self.inserted(host, n),
                    Notification::ElementClosed(n) => self.closed(host, n),
                }
            }
            match ev {
                ParseEvent::NeedInput | ParseEvent::InsertionPoint => break,
                ParseEvent::Script(node) => {
                    // Tras ejecutar un script ya no se rehace el documento por un `<meta>` tardio:
                    // repetiria sus efectos.
                    self.raw = None;
                    // El parser se detiene aqui hasta que el script haya corrido.
                    let outcome = self.js(move |w| w.parser_script(node));
                    if outcome == Some(w::ScriptOutcome::Blocking) {
                        // Se reanuda en `resume`, cuando llegue su codigo.
                        self.blocked = true;
                        self.drain(host);
                        break;
                    }
                    if self.dom.script().is_some_and(|s| s.window.has_blocking_script()) {
                        // El script escribio con `document.write` otro externo: el suyo sigue
                        // abierto hasta que ese haya corrido.
                        self.blocked = true;
                        self.open_scripts += 1;
                        self.drain(host);
                        break;
                    }
                    self.drain(host);
                    self.dom.script_finished();
                }
                ParseEvent::EncodingChange(e) => {
                    if self.raw.is_some() {
                        return Some(e);
                    }
                }
                ParseEvent::Done => {
                    self.doc_encoding();
                    self.parsed = true;
                    self.raw = None;
                    self.scanner = None;
                    self.drop_preloads(host);
                    self.js(|w| w.finish_parsing());
                    self.drain(host);
                    break;
                }
            }
        }
        // Los elementos que siguen abiertos pueden haber recibido texto.
        if let Some(last) = self.last {
            let doc = self.dom.doc();
            for a in std::iter::once(last).chain(doc.ancestors(last)) {
                self.view.content_appended(doc, a);
            }
        }
        None
    }

    fn inserted(&mut self, host: &mut dyn Host, n: NodeId) {
        self.last = Some(n);
        if !self.body_seen {
            self.body_seen = self.dom.doc().element(n).is_some_and(|e| e.is_html("body") || e.is_html("frameset"));
        }
        self.view.node_inserted(self.dom.doc(), n);
        self.element_added(host, n, false);
    }

    /// Un elemento entro en el documento: lo que carga o registra segun su etiqueta.
    /// `scripted` indica que lo inserto (o lo cambio) un script.
    pub(crate) fn element_added(&mut self, host: &mut dyn Host, n: NodeId, scripted: bool) {
        if self.dom.doc().element(n).is_some_and(|e| e.attr("style").is_some()) {
            self.check_style_attr(host, n);
        }
        let doc = self.dom.doc();
        let Some(e) = doc.element(n) else { return };
        if e.namespace != Namespace::Html {
            return;
        }
        match &*e.name.as_str() {
            "base" => {
                if let Some(t) = e.attr("target").filter(|_| self.default_target.is_none()) {
                    self.default_target = Some(t.to_string());
                }
                if !self.base_set
                    && let Some(u) = e.attr("href").and_then(|h| self.url.join(trim(h)).ok()).filter(|u| !matches!(u.scheme(), "data" | "javascript"))
                {
                    // Decide el primero, tambien si la CSP (`base-uri`, sin respaldo de
                    // `default-src`) lo niega: entonces se queda la URL del documento.
                    self.base_set = true;
                    if self.csp_allows(host, "base-uri", BASE_URI, &u, "") {
                        self.view.set_base(&u);
                        self.base = u;
                    }
                }
            }
            "meta" => {
                let content = e.attr("content").unwrap_or("").to_string();
                if e.attr("http-equiv").is_some_and(|h| trim(h).eq_ignore_ascii_case("refresh")) {
                    self.set_refresh(&content);
                } else if e.attr("http-equiv").is_some_and(|h| trim(h).eq_ignore_ascii_case("content-security-policy")) {
                    // Solo vale la que el parser encuentra dentro de `<head>`.
                    let head = doc.ancestors(n).any(|a| doc.element(a).is_some_and(|e| e.is_html("head")));
                    if head && !scripted {
                        // Tambien sin scripts: la CSP rige lo que pide el motor.
                        self.csp_policies.extend(rsm_webapi::CspPolicy::parse_list(&content));
                        self.sync_style_csp();
                        self.js(move |w| w.add_csp(&content));
                    }
                } else if e.attr("name").is_some_and(|h| trim(h).eq_ignore_ascii_case("referrer")) {
                    self.policy = ReferrerPolicy::parse(&content).or(self.policy);
                }
            }
            "a" | "area" if !self.visited.is_empty() => {
                let url = e.attr("href").and_then(|h| self.base.join(trim(h)).ok());
                if url.is_some_and(|u| self.visited.contains(u.as_str())) {
                    self.view.set_visited(doc, n);
                }
            }
            // Las hojas de los arboles de sombra no son del documento.
            "link" if doc.containing_shadow_root(n).is_none() => {
                if scripted {
                    self.drop_sheets(n);
                }
                self.link(host, n)
            }
            "img" => self.picture(host, n, false),
            // Un `<object>` puede ser una imagen (`pictures.rs`) o un PDF (un marco del visor); cada
            // uno mira si le toca.
            "object" => {
                self.picture(host, n, false);
                self.frame_changed(host, n, scripted);
            }
            "audio" | "video" | "source" => {
                let video = e.is_html("video");
                self.view.shared.media.borrow_mut().added(doc, n, &self.base);
                if video {
                    self.picture(host, n, false);
                }
            }
            "iframe" | "frame" | "embed" => self.frame_changed(host, n, scripted),
            "input" | "select" | "textarea" | "button" => {
                // Un script pudo darle valor o marca antes de insertarlo: se conservan.
                self.view.shared.forms.borrow_mut().refresh(doc, n);
                let picture = e.attr("type").is_some_and(|t| trim(t).eq_ignore_ascii_case("image"));
                if e.attr("autofocus").is_some() && self.view.ui.focus.is_none() && !scripted {
                    self.view.set_focus(doc, Some(n), true);
                }
                if picture {
                    self.picture(host, n, false);
                }
            }
            _ => {}
        }
    }

    fn closed(&mut self, host: &mut dyn Host, n: NodeId) {
        self.last = Some(n);
        self.view.content_appended(self.dom.doc(), n);
        self.element_closed(host, n, false);
    }

    /// El contenido de un elemento esta completo (o lo cambio un script).
    pub(crate) fn element_closed(&mut self, host: &mut dyn Host, n: NodeId, scripted: bool) {
        let doc = self.dom.doc();
        let Some(e) = doc.element(n) else { return };
        if e.namespace != Namespace::Html {
            return;
        }
        if scripted && e.is_html("style") {
            if self.view.style_is_current(doc, n) {
                return;
            }
            self.drop_sheets(n);
        }
        let doc = self.dom.doc();
        let Some(e) = doc.element(n) else { return };
        match &*e.name.as_str() {
            "title" if (self.title.is_none() || scripted) && self.kind != DocKind::Image => {
                let svg = doc.ancestors(n).any(|a| doc.element(a).is_some_and(|e| e.namespace == Namespace::Svg));
                let t = collapse(&doc.text_content(n));
                if !svg {
                    self.tell_title(host, t);
                }
            }
            "style" if doc.containing_shadow_root(n).is_none() => {
                let css = e.attr("type").is_none_or(|t| matches!(&*trim(t).to_ascii_lowercase(), "" | "text/css"));
                let text = doc.text_content(n);
                if css && (!text.trim().is_empty() || self.dom.scripted()) {
                    let (media, nonce) = (e.attr("media").map(str::to_string), e.attr("nonce").unwrap_or("").to_string());
                    if !text.trim().is_empty() && !self.inline_style_allowed(host, false, &nonce, &text) {
                        return;
                    }
                    let slot = self.slot(Some(n), None, media.clone());
                    let url: Rc<str> = self.base.as_str().into();
                    let id = self.new_loading(Loading {
                        slot: Some(slot),
                        parent: None,
                        sheet: None,
                        pending: 0,
                        depth: 0,
                        url,
                        media,
                        integrity: None,
                        nonce: String::new(),
                    });
                    self.parse_sheet(host, id, &text);
                }
            }
            "textarea" | "select" => {
                self.view.shared.forms.borrow_mut().refresh(doc, n);
                self.view.content_resized(doc, n);
            }
            _ => {}
        }
    }

    fn set_refresh(&mut self, content: &str) {
        let (time, rest) = content.split_once([';', ',']).unwrap_or((content, ""));
        let Ok(secs) = trim(time).split('.').next().unwrap_or("").parse::<u64>() else { return };
        let rest = trim(rest);
        let target = match rest.get(..4).filter(|p| p.eq_ignore_ascii_case("url=")) {
            Some(_) => trim(&rest[4..]).trim_matches(['"', '\'']),
            None => rest,
        };
        let url = if target.is_empty() { Some(self.url.clone()) } else { self.base.join(target).ok() };
        if let Some(u) = url.filter(|u| matches!(u.scheme(), "http" | "https")) {
            self.refresh = Some((self.now() + Duration::from_secs(secs.min(86_400)), u.into_string()));
        }
    }

    // --- Peticiones ---

    fn request(&self, url: &str, destination: Destination, cross_origin: Option<&str>, policy: Option<&str>) -> FetchRequest {
        let (mode, credentials) = match cross_origin.map(|c| trim(c).to_ascii_lowercase()) {
            None => (RequestMode::NoCors, Credentials::Include),
            Some(c) if c == "use-credentials" => (RequestMode::Cors, Credentials::Include),
            Some(_) => (RequestMode::Cors, Credentials::SameOrigin),
        };
        FetchRequest {
            url: url.to_string(),
            destination,
            mode,
            credentials,
            referrer_policy: policy.and_then(ReferrerPolicy::parse).or(self.policy),
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            cache: CacheMode::Default,
            redirect: RedirectMode::Follow,
            keepalive: false,
            worker: 0,
        }
    }

    /// Mira por delante lo recibido mientras el parser espera a un script, y adelanta las
    /// peticiones de lo que encuentra.
    fn speculate(&mut self, host: &mut dyn Host, data: &[u8]) {
        let encoding = self.encoding;
        let Some(scanner) = &mut self.scanner else { return };
        scanner.encoding = encoding;
        let mut found = Vec::new();
        scanner.feed(data, &mut found);
        // Sin espera, el parser ya ha visto estos mismos bytes y pedido lo suyo.
        if !self.blocked || self.stopped || !self.dom.scripted() {
            return;
        }
        use crate::preload::Found;
        for f in found {
            let mut nonce_of = String::new();
            let base = self.scan_base.as_ref().unwrap_or(&self.base);
            let (url, dest, cors) = match f {
                Found::Base(h) => {
                    if self.scan_base.is_none() && !self.base_set {
                        self.scan_base = self.url.join(trim(&h)).ok();
                    }
                    continue;
                }
                // Solo para decidir que se adelanta: la del documento la pone el parser al verla.
                Found::Csp(c) => {
                    for p in rsm_webapi::CspPolicy::parse_list(&c) {
                        if !self.scan_csp.iter().any(|q| q.text() == p.text()) {
                            self.scan_csp.push(p);
                        }
                    }
                    continue;
                }
                Found::Sheet { href, media, cors, nonce } => {
                    nonce_of = nonce;
                    if media.as_deref().is_some_and(|m| !MediaList::parse_str(m).matches(self.view.styles.device())) {
                        continue;
                    }
                    (self.join_in_doc_encoding(base, trim(&href)), Destination::Style, cors)
                }
                Found::Script { src, cors, nonce } => {
                    nonce_of = nonce;
                    (self.join_in_doc_encoding(base, trim(&src)), Destination::Script, cors)
                }
                Found::Image { src, cors } => (self.join_in_doc_encoding(base, trim(&src)), Destination::Image, cors),
            };
            // En la codificacion del documento, como la pedira despues el parser.
            let Some(mut url) = url.filter(allowed).filter(|u| matches!(u.scheme(), "http" | "https")) else { continue };
            if dest == Destination::Image {
                url.set_fragment(None);
            }
            if self.preloads.len() >= MAX_PRELOADS || self.asked.contains(url.as_str()) || self.preloads.iter().any(|p| p.req.url == url.as_str()) {
                continue;
            }
            let mut req = self.request(url.as_str(), dest, cors.as_deref(), None);
            if dest == Destination::Script && cors.is_none() {
                // Como los pide la ventana (ver `rsm_webapi`).
                req.credentials = Credentials::SameOrigin;
            }
            // Sale con las listas de la CSP que llevaria su elemento, para las redirecciones; lo
            // que la CSP negaria al elemento no se adelanta.
            let Some(lists) = self.preload_lists(dest, &url, &nonce_of) else { continue };
            let id = if lists.is_empty() { host.fetch(req.clone()) } else { host.fetch_csp(req.clone(), lists.clone()) };
            if let Some(t) = perf_initiator(dest) {
                let url = req.url.clone();
                self.js(move |w| w.resource_started(perf_key(id), &url, t));
            }
            self.preloads.push(Preload { req, lists, id, head: None, body: Vec::new(), done: None, timing: None, body_timing: None });
        }
    }

    /// Cancela y olvida lo adelantado que nadie reclamo.
    fn drop_preloads(&mut self, host: &mut dyn Host) {
        for p in self.preloads.drain(..) {
            if p.done.is_none() {
                host.cancel_fetch(p.id);
            }
        }
    }

    /// Lo adelantado para `req`, si lo hay: pasa a ser la peticion de `what`.
    /// Reclama lo que se adelanto con la misma peticion. Solo si salio con las mismas listas de la
    /// CSP que llevaria `req` (`lists`): una precarga sin ellas (no sabia el nonce del elemento)
    /// pudo seguir redirecciones que el elemento no podria; entonces se pide de nuevo.
    fn adopt(&mut self, host: &mut dyn Host, req: &FetchRequest, lists: &[Vec<String>], what: Fetch) -> Result<(), Fetch> {
        let same = |p: &Preload| {
            let (l, p) = (&p.lists, &p.req);
            l.as_slice() == lists
                && p.url == req.url
                && p.destination == req.destination
                && p.mode == req.mode
                && p.credentials == req.credentials
                && req.method == "GET"
                && req.body.is_none()
                && req.headers.is_empty()
        };
        let Some(i) = self.preloads.iter().position(same) else { return Err(what) };
        let p = self.preloads.swap_remove(i);
        self.fetches.insert(p.id, what);
        if let Some(t) = p.timing {
            self.resource_timing(p.id, t);
        }
        if let Some(h) = &p.head {
            self.response(host, p.id, h);
        }
        if !p.body.is_empty() {
            self.body(p.id, &p.body);
        }
        if let Some(b) = p.body_timing {
            self.body_timing(p.id, b);
        }
        if let Some(ok) = p.done {
            self.end(host, p.id, ok);
        }
        Ok(())
    }

    /// Respuesta de una peticion adelantada que aun no reclama nadie. `false` si no es una.
    fn preload_event(&mut self, id: RequestId, head: Option<&ResponseHead>, data: Option<&[u8]>, end: Option<bool>) -> bool {
        let used: usize = self.preloads.iter().map(|p| p.body.len()).sum();
        let Some(p) = self.preloads.iter_mut().find(|p| p.id == id) else { return false };
        if let Some(h) = head {
            p.head = Some(h.clone());
        }
        if let Some(d) = data.filter(|_| !p.req.url.is_empty()) {
            if used + d.len() > MAX_PRELOAD_BYTES {
                // Sin sitio: se descarta y el elemento lo pedira de nuevo.
                p.done = Some(false);
                p.req.url.clear();
            } else {
                p.body.extend_from_slice(d);
            }
        }
        if let Some(ok) = end {
            p.done = Some(ok && p.done != Some(false));
        }
        true
    }

    /// Pide un recurso, o lo deja en cola si ya hay demasiados en curso. Lo que niega la CSP
    /// termina como un fallo de red, sin salir.
    pub(crate) fn start(&mut self, host: &mut dyn Host, req: FetchRequest, what: Fetch) {
        self.counts.0 += 1;
        // Las listas de la CSP con las que sale: las de un script las dio la ventana.
        let csp = match &what {
            Fetch::Script(sid, ..) => self.script_csp.remove(sid),
            _ => match self.resource_csp(host, &req, &what) {
                Ok(l) => l,
                Err(()) => {
                    let id = RequestId::MAX - self.counts.0;
                    self.fetches.insert(id, what);
                    return self.end(host, id, false);
                }
            },
        };
        self.launch(host, req, what, csp);
    }

    /// Pide un recurso ya juzgado por la CSP (sale con `csp`, sus listas).
    fn launch(&mut self, host: &mut dyn Host, req: FetchRequest, what: Fetch, csp: Option<CspLists>) {
        if self.asked.len() < 4096 {
            self.asked.insert(req.url.as_str().into());
        }
        let what = match self.adopt(host, &req, csp.as_deref().unwrap_or(&[]), what) {
            Ok(()) => return,
            Err(what) => what,
        };
        let blob = req.url.starts_with("blob:");
        if blob || req.url.starts_with("data:") {
            // No sale de la maquina: se resuelve aqui, sin pasar por el navegador.
            let id = RequestId::MAX - self.counts.0;
            self.fetches.insert(id, what);
            let found = if blob {
                self.dom.script().and_then(|s| s.window.resolve_blob_url(&req.url)).map(|(mime, bytes)| (mime, bytes.to_vec()))
            } else {
                util::data_url(&req.url)
            };
            match found {
                Some((mime, bytes)) => {
                    let headers = vec![("content-type".to_string(), mime.clone())];
                    let head =
                        ResponseHead { url: String::new(), status: 200, content_type: mime, headers, status_text: "OK".into(), ..ResponseHead::default() };
                    self.response(host, id, &head);
                    self.body(id, &bytes);
                    self.end(host, id, true);
                }
                None => self.end(host, id, false),
            }
            return;
        }
        if self.fetches.len() >= MAX_FETCHES {
            self.queue.push_back((req, what, csp));
            return;
        }
        // El icono de la pagina lo pide el navegador para si: no es un recurso del documento.
        let initiator = match what {
            Fetch::Image(_) => Some("img"),
            Fetch::Sheet(_) => Some("link"),
            Fetch::Font(_) => Some("css"),
            Fetch::Sprite(_) => Some("other"),
            Fetch::Preload(_) => Some("link"),
            Fetch::Script(..) | Fetch::Icon => None,
        };
        let url = req.url.clone();
        let id = match csp {
            Some(lists) => host.fetch_csp(req, lists),
            None => host.fetch(req),
        };
        self.fetches.insert(id, what);
        if let Some(t) = initiator {
            self.js(move |w| w.resource_started(perf_key(id), &url, t));
        }
    }

    fn cancel_all(&mut self, host: &mut dyn Host) {
        self.drop_preloads(host);
        let mut scripts = Vec::new();
        for (id, what) in self.fetches.drain() {
            if id < RequestId::MAX / 2 {
                host.cancel_fetch(id);
            }
            if let Fetch::Script(sid, ..) = what {
                scripts.push(sid);
            }
        }
        // Los scripts que esperaban esas respuestas las dan por fallidas.
        for sid in scripts {
            self.js(move |w| w.fetch_finished(sid, false));
        }
        self.counts.1 = self.counts.0;
        // Las de `keepalive` que aun esperaban sitio salen ya: si no, se perderian con la cola.
        for (req, _, csp) in self.queue.drain(..).filter(|q| q.0.keepalive) {
            host.fetch_keepalive(req, csp.unwrap_or_default());
        }
        self.buffers.clear();
        self.loading.clear();
        self.view.slots.iter_mut().for_each(|s| s.loading = false);
    }

    /// Pasa a la ventana los tiempos de una peticion suya (de los scripts), con su identificador.
    /// Clave de una peticion en la linea de tiempo de la ventana: la de la ventana para sus
    /// peticiones (scripts, `fetch()`...), la del motor para las suyas.
    fn perf_key(&self, id: RequestId) -> u64 {
        match self.fetches.get(&id) {
            Some(Fetch::Script(sid, _, _)) => *sid,
            _ => perf_key(id),
        }
    }

    /// Tiempos de Resource Timing de una respuesta; si es de algo adelantado que nadie reclamo,
    /// esperan a que se reclame.
    pub(crate) fn resource_timing(&mut self, id: RequestId, t: rsm_webapi::ResourceTiming) {
        if !self.fetches.contains_key(&id)
            && let Some(p) = self.preloads.iter_mut().find(|p| p.id == id)
        {
            p.timing = Some(t);
            return;
        }
        let key = self.perf_key(id);
        self.js(move |w| w.resource_timing(key, &t));
    }

    /// Fin y tamanos del cuerpo de una respuesta (como [`Doc::resource_timing`]).
    pub(crate) fn body_timing(&mut self, id: RequestId, b: rsm_webapi::BodyTiming) {
        if !self.fetches.contains_key(&id)
            && let Some(p) = self.preloads.iter_mut().find(|p| p.id == id)
        {
            p.body_timing = Some(b);
            return;
        }
        let key = self.perf_key(id);
        self.js(move |w| w.body_timing(key, &b));
    }

    pub(crate) fn response(&mut self, _host: &mut dyn Host, id: RequestId, head: &ResponseHead) {
        if !self.fetches.contains_key(&id) && self.preload_event(id, Some(head), None, None) {
            return;
        }
        if !matches!(self.fetches.get(&id), Some(Fetch::Script(..))) {
            let (status, opaque) = (head.status, head.opaque);
            self.js(move |w| w.resource_status(perf_key(id), status, opaque));
        }
        match self.fetches.get(&id) {
            // Con `integrity`, el script no ve nada hasta comprobar el cuerpo entero.
            Some(Fetch::Script(_, _, Some(_))) => {
                self.buffers.insert(id, (head.clone(), Vec::new()));
            }
            Some(Fetch::Script(sid, _, None)) => {
                let (sid, head) = (*sid, crate::script::response_head(head));
                self.js(move |w| w.fetch_response(sid, &head));
            }
            Some(Fetch::Image(key)) => {
                self.view.shared.images.borrow_mut().set_opaque(key, head.opaque);
                self.buffers.insert(id, (head.clone(), Vec::new()));
            }
            Some(Fetch::Sheet(_) | Fetch::Icon | Fetch::Sprite(_)) => {
                self.buffers.insert(id, (head.clone(), Vec::new()));
            }
            // Del cuerpo no se guarda nada: solo hace falta saber si la respuesta fue buena.
            Some(Fetch::Preload(_)) => {
                self.buffers.insert(id, (head.clone(), Vec::new()));
            }
            // De una fuente solo se recuerda la cabecera si la respuesta es un error.
            Some(Fetch::Font(_)) if !head.ok() => {
                self.buffers.insert(id, (head.clone(), Vec::new()));
            }
            Some(Fetch::Font(_)) => {}
            None => {}
        }
    }

    pub(crate) fn body(&mut self, id: RequestId, data: &[u8]) {
        if !self.fetches.contains_key(&id) && self.preload_event(id, None, Some(data), None) {
            return;
        }
        match self.fetches.get(&id) {
            Some(Fetch::Script(_, _, Some(_))) => {
                if let Some((_, b)) = self.buffers.get_mut(&id)
                    && b.len() + data.len() <= MAX_SCRIPT
                {
                    b.extend_from_slice(data);
                }
            }
            Some(Fetch::Script(sid, _, None)) => {
                let (sid, data) = (*sid, data.to_vec());
                self.js(move |w| w.fetch_data(sid, &data));
            }
            Some(Fetch::Sheet(_) | Fetch::Icon | Fetch::Sprite(_)) => {
                if let Some((_, b)) = self.buffers.get_mut(&id)
                    && b.len() + data.len() <= MAX_SHEET
                {
                    b.extend_from_slice(data);
                }
            }
            Some(Fetch::Image(key)) => {
                let ok = self.buffers.get(&id).is_some_and(|b| b.0.ok());
                let key = key.clone();
                if ok && self.view.shared.images.borrow_mut().receive(&key, data) {
                    self.image_changed(&key);
                }
            }
            Some(Fetch::Preload(_)) => {}
            Some(Fetch::Font(i)) if !self.buffers.contains_key(&id) => self.view.fonts.receive(*i, data),
            Some(Fetch::Font(_)) => {}
            None => {}
        }
    }

    pub(crate) fn end(&mut self, host: &mut dyn Host, id: RequestId, ok: bool) {
        if !self.fetches.contains_key(&id) && self.preload_event(id, None, None, Some(ok)) {
            return;
        }
        let Some(what) = self.fetches.remove(&id) else { return };
        self.counts.1 += 1;
        if !matches!(what, Fetch::Script(..)) {
            self.js(move |w| w.resource_finished(perf_key(id), ok));
        }
        let buffered = self.buffers.remove(&id);
        if let Fetch::Script(sid, _, integrity) = what {
            let mut ok = ok;
            if let Some((head, bytes)) = buffered {
                // Peticion con `integrity`: se entrega entera si el resumen coincide.
                ok = ok && self.integrity(host, integrity.as_deref(), &bytes, &head);
                if ok {
                    let head = crate::script::response_head(&head);
                    self.js(move |w| {
                        w.fetch_response(sid, &head);
                        w.fetch_data(sid, &bytes);
                    });
                } else {
                    host.warn("recurso rechazado: no cumple su atributo integrity", &head.url);
                }
            }
            self.js(move |w| w.fetch_finished(sid, ok));
            self.resume(host);
            self.next_queued(host);
            return self.report(host);
        }
        let ok = ok && buffered.as_ref().is_none_or(|b| b.0.ok());
        match what {
            Fetch::Script(..) => {}
            Fetch::Sheet(load) => {
                let (head, bytes) = buffered.unwrap_or_default();
                let quirks = self.dom.doc().quirks_mode == rsm_dom::QuirksMode::Quirks;
                let css = head.mime() == "text/css" || (quirks && !head.opaque && !head.url.is_empty());
                let trusted = self.loading.get(&load).is_none_or(|l| self.integrity(host, l.integrity.as_deref(), &bytes, &head));
                if ok && css && trusted {
                    if let Some(l) = self.loading.get_mut(&load)
                        && let Ok(u) = Url::parse(&head.url)
                    {
                        // Tras una redireccion, las URL relativas son respecto a la final.
                        l.url = u.as_str().into();
                    }
                    let env = self.doc_encoding();
                    let text = decode_css(&bytes, head.charset(), env);
                    self.parse_sheet(host, load, &text);
                } else {
                    if ok && !css {
                        host.warn("hoja de estilo rechazada: su tipo no es text/css", &head.url);
                    }
                    self.sheet_done(host, load, None);
                }
            }
            Fetch::Image(key) => {
                let svg = buffered.as_ref().is_some_and(|b| b.0.mime() == "image/svg+xml");
                self.view.shared.images.borrow_mut().finish(&key, ok, svg);
                self.image_changed(&key);
            }
            Fetch::Font(i) => {
                let now = self.now();
                if let Some(next) = self.view.fonts.finish(i, ok, now) {
                    self.view.want_fonts.push(next);
                }
                // Si era la ultima opcion, el texto que la esperaba ya se puede mostrar.
                self.view.canvas.stale = true;
            }
            Fetch::Sprite(url) => {
                if let Some((_, bytes)) = buffered.filter(|b| ok && b.0.ok()) {
                    self.view.shared.sprites.borrow_mut().receive(&url, &bytes);
                    self.view.canvas.forget_vectors();
                }
            }
            Fetch::Icon => {
                if let Some((_, bytes)) = buffered.filter(|_| ok) {
                    self.favicon(host, &bytes);
                }
            }
            Fetch::Preload(n) => {
                if self.dom.scripted() {
                    self.loads.push((n, ok));
                }
            }
        }
        self.next_queued(host);
        self.report(host);
    }

    /// Lanza las peticiones que esperaban turno.
    fn next_queued(&mut self, host: &mut dyn Host) {
        while self.fetches.len() < MAX_FETCHES {
            let Some((req, what, csp)) = self.queue.pop_front() else { break };
            self.launch(host, req, what, csp);
        }
    }

    /// Comprueba el atributo `integrity` de una hoja o de un script.
    fn integrity(&self, host: &mut dyn Host, integrity: Option<&str>, bytes: &[u8], head: &ResponseHead) -> bool {
        let Some(list) = integrity.filter(|i| !trim(i).is_empty()) else { return true };
        if head.opaque {
            return false;
        }
        // Solo cuenta el algoritmo mas fuerte de los declarados.
        for (prefix, alg) in [("sha512-", HashAlg::Sha512), ("sha384-", HashAlg::Sha384), ("sha256-", HashAlg::Sha256)] {
            let want: Vec<Vec<u8>> =
                list.split_ascii_whitespace().filter_map(|t| t.strip_prefix(prefix)).filter_map(|t| util::base64(t.split('?').next()?.as_bytes())).collect();
            if !want.is_empty() {
                return host.digest(alg, bytes).is_some_and(|d| want.contains(&d));
            }
        }
        // Ningun algoritmo conocido: no hay nada que comprobar.
        true
    }

    /// Lanza lo que la vista quiere cargar: imagenes y fuentes.
    pub(crate) fn start_wanted(&mut self, host: &mut dyn Host) {
        for (key, cors) in std::mem::take(&mut self.view.want_images) {
            let req = self.request(&key, Destination::Image, cors.as_deref(), None);
            self.start(host, req, Fetch::Image(key));
        }
        let sprites = self.view.shared.sprites.borrow_mut().take_wanted();
        for key in sprites {
            // Como los demas navegadores: solo del propio origen.
            if Url::parse(&key).is_ok_and(|u| u.origin().same_origin(&self.url.origin())) {
                let req = FetchRequest { mode: RequestMode::SameOrigin, ..self.request(&key, Destination::Image, None, None) };
                self.start(host, req, Fetch::Sprite(key));
            }
        }
        for FontRequest { face, url } in std::mem::take(&mut self.view.want_fonts) {
            match self.view.shared.resolve(&url) {
                Some(u) => {
                    let req = self.request(&u, Destination::Font, Some("anonymous"), None);
                    self.start(host, req, Fetch::Font(face));
                }
                None => {
                    let now = self.now();
                    if let Some(next) = self.view.fonts.finish(face, false, now) {
                        self.view.want_fonts.push(next);
                    }
                }
            }
        }
    }

    // --- Hojas de estilo ---

    /// Posicion de la hoja de un elemento, en el orden en que aparecen.
    fn slot(&mut self, owner: Option<NodeId>, href: Option<String>, media: Option<String>) -> usize {
        self.view.slots.push(SheetSlot { id: None, loading: true, owner, href, media, source: None });
        self.view.slots.len() - 1
    }

    /// Retira las hojas que salieron de un elemento (lo quitaron o cambio su contenido).
    pub(crate) fn drop_sheets(&mut self, owner: NodeId) {
        let mut changed = false;
        for i in 0..self.view.slots.len() {
            if self.view.slots[i].owner != Some(owner) {
                continue;
            }
            let s = &mut self.view.slots[i];
            (s.owner, s.loading) = (None, false);
            if let Some(id) = s.id.take() {
                self.view.styles.remove_sheet(id);
                changed = true;
            }
            self.loading.retain(|_, l| l.slot != Some(i));
        }
        if changed {
            self.view.sheets_changed();
        }
    }

    /// Retira las hojas de los elementos que ya no estan en el documento.
    pub(crate) fn prune_sheets(&mut self) {
        let gone: Vec<NodeId> = {
            let doc = self.dom.doc();
            self.view.slots.iter().filter_map(|s| s.owner).filter(|o| !doc.is_connected(*o)).collect()
        };
        for o in gone {
            self.drop_sheets(o);
        }
    }

    fn new_loading(&mut self, l: Loading) -> u32 {
        self.next_load += 1;
        self.loading.insert(self.next_load, l);
        self.next_load
    }

    fn link(&mut self, host: &mut dyn Host, n: NodeId) {
        let doc = self.dom.doc();
        let Some(e) = doc.element(n) else { return };
        let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
        let has = |w: &str| rel.split_ascii_whitespace().any(|r| r == w);
        let Some(url) = e.attr("href").map(trim).filter(|h| !h.is_empty()).and_then(|h| self.base.join(h).ok()).filter(allowed) else { return };
        let (cors, policy) = (e.attr("crossorigin").map(str::to_string), e.attr("referrerpolicy").map(str::to_string));
        if has("modulepreload") {
            self.js(|w| w.preload_module(n));
            return self.drain(host);
        }
        // `<link rel=preload as=...>`: se pide y avisa con `load` o `error` (los cargadores de
        // modulos AMD esperan ese `load` para insertar el `<script>`). Sin `as` valido, nada.
        // El destino de `as` es el que juzga la CSP; `crossorigin` y `referrerpolicy`, los del enlace.
        if has("preload") {
            let dest = match &*e.attr("as").map(|a| trim(a).to_ascii_lowercase()).unwrap_or_default() {
                "script" => Destination::Script,
                "style" => Destination::Style,
                "image" => Destination::Image,
                "font" => Destination::Font,
                "audio" | "video" | "track" => Destination::Media,
                "worker" => Destination::Worker,
                "fetch" | "json" => Destination::Empty,
                _ => return,
            };
            let mut req = self.request(url.as_str(), dest, cors.as_deref(), policy.as_deref());
            // Un worker se pide siempre del mismo origen, como lo hara `new Worker`.
            if dest == Destination::Worker && cors.is_none() {
                (req.mode, req.credentials) = (RequestMode::SameOrigin, Credentials::SameOrigin);
            }
            return self.start(host, req, Fetch::Preload(n));
        }
        let (style, icon) = (has("stylesheet") && !has("alternate"), has("icon"));
        let css = e.attr("type").is_none_or(|t| matches!(&*trim(t).to_ascii_lowercase(), "" | "text/css"));
        let disabled = e.attr("disabled").is_some();
        let (media, integrity) = (e.attr("media").map(str::to_string), e.attr("integrity").map(str::to_string));
        let nonce = e.attr("nonce").unwrap_or("").to_string();
        if style {
            if !css || disabled || self.sheets >= MAX_SHEETS {
                return;
            }
            // Una hoja que no se aplica a esta pantalla no se descarga ni bloquea.
            if media.as_deref().is_some_and(|m| !MediaList::parse_str(m).matches(self.view.styles.device())) {
                return;
            }
            self.sheets += 1;
            let slot = self.slot(Some(n), Some(url.as_str().to_string()), media.clone());
            let id = self.new_loading(Loading {
                slot: Some(slot),
                parent: None,
                sheet: None,
                pending: 0,
                depth: 0,
                url: url.as_str().into(),
                media,
                integrity,
                nonce,
            });
            let req = self.request(url.as_str(), Destination::Style, cors.as_deref(), policy.as_deref());
            self.start(host, req, Fetch::Sheet(id));
        } else if icon && self.icon.is_none() {
            self.icon = Some(n);
            let req = self.request(url.as_str(), Destination::Image, cors.as_deref(), policy.as_deref());
            self.start(host, req, Fetch::Icon);
        }
    }

    /// Analiza el texto de una hoja y pide las que importa.
    fn parse_sheet(&mut self, host: &mut dyn Host, id: u32, text: &str) {
        let Some(l) = self.loading.get(&id) else { return };
        let (base, depth) = (l.url.clone(), l.depth);
        let opts = View::parse_options(self.dom.doc(), &base);
        let mut sheet = StyleSheet::parse(&svg::preprocess(text), opts);
        if let Some(m) = &l.media {
            sheet.media = MediaList::parse_str(m);
        }
        let mut imports = Vec::new();
        for (index, rule) in sheet.pending_imports() {
            let wanted = rule.supports != Some(false) && rule.media.matches(self.view.styles.device());
            let url = Url::parse(&base).ok().and_then(|b| b.join(trim(&rule.url.url)).ok()).filter(allowed);
            if let Some(u) = url.filter(|_| wanted && depth < MAX_IMPORT_DEPTH && self.sheets < MAX_SHEETS) {
                self.sheets += 1;
                imports.push((index, u));
            }
        }
        if let Some(l) = self.loading.get_mut(&id) {
            l.pending = imports.len();
            l.sheet = Some(sheet);
        }
        if imports.is_empty() {
            return self.sheet_ready(host, id);
        }
        for (index, u) in imports {
            let child = self.new_loading(Loading {
                slot: None,
                parent: Some((id, index)),
                sheet: None,
                pending: 0,
                depth: depth + 1,
                url: u.as_str().into(),
                media: None,
                integrity: None,
                nonce: String::new(),
            });
            let req = self.request(u.as_str(), Destination::Style, None, None);
            self.start(host, req, Fetch::Sheet(child));
        }
    }

    /// La hoja y todo lo que importa estan completos.
    fn sheet_ready(&mut self, host: &mut dyn Host, id: u32) {
        let sheet = self.loading.get_mut(&id).and_then(|l| l.sheet.take());
        self.sheet_done(host, id, sheet);
    }

    fn sheet_done(&mut self, host: &mut dyn Host, id: u32, sheet: Option<StyleSheet>) {
        let Some(l) = self.loading.remove(&id) else { return };
        if let Some((parent, index)) = l.parent {
            let Some(p) = self.loading.get_mut(&parent) else { return };
            if let (Some(s), Some(ps)) = (sheet, p.sheet.as_mut()) {
                ps.resolve_import(index, Rc::new(s));
            }
            p.pending = p.pending.saturating_sub(1);
            if p.pending == 0 && p.sheet.is_some() {
                self.sheet_ready(host, parent);
            }
            return;
        }
        let Some(at) = l.slot.filter(|at| *at < self.view.slots.len()) else { return };
        self.view.slots[at].loading = false;
        if let Some(o) = self.view.slots[at].owner.filter(|_| self.dom.scripted() && self.view.slots[at].href.is_some()) {
            self.loads.push((o, sheet.is_some()));
        }
        if let Some(s) = sheet {
            let next = self.view.slots[at + 1..].iter().find_map(|s| s.id);
            let styles = &mut self.view.styles;
            let sid = match next {
                Some(b) => styles.insert_sheet_before(Rc::new(s), Origin::Author, b),
                None => styles.add_sheet(Rc::new(s), Origin::Author),
            };
            self.view.slots[at].id = Some(sid);
            self.view.sheets_changed();
        }
        if !self.view.slots.iter().any(|s| s.loading) {
            // Lo que estaba retenido ya se puede pintar.
            self.view.canvas.stale = true;
        }
    }

    // --- Imagenes ---

    fn favicon(&mut self, host: &mut dyn Host, bytes: &[u8]) {
        if looks_like_svg(bytes) {
            return;
        }
        let limits = rsm_image::Limits { max_pixels: 1 << 22, max_bytes: 16 << 20, max_dimension: 2048 };
        let Ok(img) = rsm_image::decode(bytes, &limits) else { return };
        // Reduccion por puntos a 32 px de lado como mucho y sin premultiplicar.
        let k = (img.width.max(img.height) as f32 / 32.0).max(1.0);
        let (w, h) = (((img.width as f32 / k) as u32).max(1), ((img.height as f32 / k) as u32).max(1));
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let (sx, sy) = (((x as f32 + 0.5) * k) as u32, ((y as f32 + 0.5) * k) as u32);
                let at = ((sy.min(img.height - 1) * img.width + sx.min(img.width - 1)) * 4) as usize;
                let p = &img.rgba[at..at + 4];
                let a = u32::from(p[3]);
                let un = |c: u8| (u32::from(c) * 255).checked_div(a).unwrap_or(0).min(255) as u8;
                out.extend_from_slice(&[un(p[0]), un(p[1]), un(p[2]), p[3]]);
            }
        }
        host.set_favicon(w, h, out);
    }

    // --- Estado ---

    /// El documento puede quedarse congelado en la cache de ida y vuelta.
    fn can_freeze(&self) -> bool {
        self.parsed
            && self.finished
            && !self.failed
            && !self.stopped
            && !self.blocked
            && self.fetches.is_empty()
            && self.queue.is_empty()
            && !self.view.shared.media.borrow().has_players()
            && self.dom.script().is_none_or(|s| !s.window.blocks_back_forward_cache())
    }

    /// Recursos de los que depende que la carga se de por terminada.
    fn busy(&self) -> bool {
        // Un `fetch` de la pagina (una espera larga, por ejemplo) no retrasa `load`.
        let waiting = |f: &Fetch| !matches!(f, Fetch::Script(_, false, _));
        // Los `load` de imagenes y hojas que faltan por avisar van antes que el de la ventana.
        self.fetches.values().any(waiting)
            || self.queue.iter().any(|q| waiting(&q.1))
            || self.blocked
            || self.dom.pending_scripts()
            || !self.loads.is_empty()
            || self.frames.loading()
            || self.view.shared.images.borrow().analyzing()
            || self.view.fonts.loading()
    }

    pub(crate) fn report(&mut self, host: &mut dyn Host) {
        let done = self.parsed && !self.busy();
        let state = if self.failed && self.parsed {
            LoadState::Failed
        } else if done {
            LoadState::Complete
        } else if self.parsed {
            LoadState::Interactive
        } else {
            LoadState::Started
        };
        let (asked, got) = self.counts;
        let parse = if self.parsed { 0.5 } else { 0.1 + 0.4 * (self.received as f32 / (self.received as f32 + 65_536.0)) };
        let progress = if done { 1.0 } else { parse + 0.5 * got as f32 / asked.max(1) as f32 * if self.parsed { 1.0 } else { 0.5 } };
        // Solo se avisa de cambios apreciables.
        let key = (state, (progress.clamp(0.0, 1.0) * 10.0) as u8);
        if self.reported != Some(key) {
            let first_complete = state == LoadState::Complete && self.reported.is_none_or(|r| r.0 != LoadState::Complete);
            self.reported = Some(key);
            host.load_state(state, progress.clamp(0.0, 1.0));
            if first_complete {
                self.js(|w| w.fire_load());
                self.drain(host);
            }
        }
    }

    /// Marca el primer pintado; dice si queda pendiente el salto al fragmento de la URL.
    fn first_paint(&mut self) -> bool {
        if !self.painted {
            self.painted = true;
            self.fragment_pending = self.url.fragment().is_some();
            return self.fragment_pending;
        }
        false
    }

    /// El primer pintado espera a que el parser salga del `<head>` y a las hojas de estilo que ya
    /// se conocen, con un tope. Mientras, se sigue viendo lo anterior: un documento vacio o sin
    /// sus hojas no se pinta, porque pintarlo contaria como primer pintado y lo que llegara
    /// despues ya no esperaria a nadie.
    pub(crate) fn paint_blocked(&self, now: Instant) -> bool {
        !self.painted && !self.stopped && self.holding() && now < self.started + PAINT_BLOCK
    }

    /// Hay algo por lo que retener el primer pintado (sin contar el tope).
    fn holding(&self) -> bool {
        self.view.slots.iter().any(|s| s.loading) || !(self.body_seen || self.parsed || self.finished)
    }

    /// Estilos, layout y recursos al dia antes de generar un fotograma.
    fn prepare(&mut self, host: &mut dyn Host, now: Instant) {
        if let Some(s) = self.dom.script().filter(|_| self.view.env.composited) {
            let list = s.window.wheel_blockers();
            if list != self.view.wheel_blockers {
                self.view.wheel_blockers = list;
                self.view.canvas.stale = true;
            }
        }
        let doc = self.dom.doc();
        self.view.flush(doc, now);
        if self.view.style_gen != self.styles_seen {
            self.styles_seen = self.view.style_gen;
            self.view.request_style_images(doc);
        }
        if !self.lazy.is_empty() {
            let (near, far): (Vec<NodeId>, Vec<NodeId>) =
                std::mem::take(&mut self.lazy).into_iter().filter(|n| doc.is_connected(*n)).partition(|n| self.view.near_viewport(*n));
            self.lazy = far;
            for n in near {
                self.picture(host, n, false);
            }
            self.view.flush(self.dom.doc(), now);
        }
        if self.frames.has_lazy() {
            self.start_lazy_frames(host);
        }
        self.report_rendered_frames(host);
        self.start_wanted(host);
        self.update_text_input(host);
        self.update_autofill_focus(host);
    }

    fn tick(&mut self, host: &mut dyn Host, now: Instant) -> Option<Instant> {
        self.resume(host);
        let media = self.media_tick(host, now);
        self.media_flush(host);
        self.run_scripts(host, now);
        self.sweep_pictures(now, false);
        // Imagenes y fuentes terminadas en otros hilos.
        let news = self.view.shared.images.borrow_mut().poll(now);
        for key in &news.sizes {
            self.image_changed(key);
        }
        if news.redraw {
            self.view.canvas.stale = true;
        }
        let (retry, fonts, dropped) = self.view.fonts.poll(now);
        let retry_empty = retry.is_empty();
        self.view.want_fonts.extend(retry);
        if fonts {
            self.view.rebuild_fonts(self.dom.doc());
        }
        // Una cara descartada tras decodificarla deja de ocultar su texto.
        if fonts || dropped || !retry_empty {
            self.view.canvas.stale = true;
        }
        self.report(host);
        let doc = self.dom.doc();
        let moved = !self.view.advance_glides(doc, now).is_empty();
        if std::mem::take(&mut self.moved) || moved {
            self.rehover(host);
        }
        if self.fragment_pending && self.parsed {
            self.fragment_pending = false;
            let u = self.url.clone();
            self.view.flush(self.dom.doc(), now);
            self.go_to_fragment(&u);
        }
        let mut next: Option<Instant> = None;
        let mut wake = |t: Option<Instant>| next = [next, t].into_iter().flatten().min();
        if let Some((at, url)) = &self.refresh {
            if *at <= now {
                let url = url.clone();
                self.refresh = None;
                host.navigate(NavigationRequest {
                    url,
                    method: "GET",
                    body: None,
                    content_type: None,
                    disposition: Disposition::CurrentTab,
                    user_gesture: false,
                    replace: true,
                    form: false,
                });
            } else {
                wake(Some(*at));
            }
        }
        if self.editing().is_some() && self.view.ui.window_focus {
            if self.caret_at <= now {
                self.view.ui.caret_on = !self.view.ui.caret_on;
                self.view.canvas.stale = true;
                self.caret_at = now + CARET_BLINK;
            }
            wake(Some(self.caret_at));
        }
        if !self.painted && self.holding() {
            wake(Some(self.started + PAINT_BLOCK));
        }
        wake(media);
        wake(self.view.shared.images.borrow().next_due(now));
        wake(self.view.fonts.next_due(now));
        wake(self.script_wakeup(now));
        wake(self.tidy(now));
        if self.view.fonts.next_due(now).is_none() && self.view.fonts.loading() {
            // Al vencer un plazo de `font-display`, el texto oculto se muestra.
            self.view.canvas.stale |= !self.view.fonts.is_empty();
        }
        next
    }

    /// Con la pagina cargada y quieta recoge la basura y compacta el heap de los scripts, que
    /// tras la carga tiene mucho hueco. Luego, solo si ha vuelto a haber movimiento.
    fn tidy(&mut self, now: Instant) -> Option<Instant> {
        if !self.parsed || self.dom.js_bytes() < TIDY_MIN {
            return None;
        }
        let count = |d: &Doc| d.dom.script().map_or(0, |s| s.window.gc_count());
        match self.tidy.0 {
            Some(at) if at > now => Some(at),
            // Todavia carga, se mueve o gasta memoria: mas tarde.
            Some(_) if self.busy() || self.view.animating() || self.dom.js_bytes() > self.tidy_bytes + self.tidy_bytes / 16 => {
                self.tidy_bytes = self.dom.js_bytes();
                self.tidy.0 = Some(now + TIDY_AFTER);
                self.tidy.0
            }
            Some(_) => {
                self.js(|w| w.collect_garbage());
                self.tidy = (None, count(self));
                // La proxima, como pronto, tras un buen rato.
                self.tidied = now;
                None
            }
            None if self.tidy.1 != count(self) || self.tidy.1 == 0 => {
                self.tidy_bytes = self.dom.js_bytes();
                self.tidy.0 = Some((now + TIDY_AFTER).max(self.tidied + TIDY_PERIOD));
                self.tidy.0
            }
            None => None,
        }
    }

    fn update_text_input(&mut self, host: &mut dyn Host) {
        let state = self.editing().and_then(|n| {
            let (content, st) = controls::content_box(&self.view, n)?;
            let f = controls::field(&self.view, self.dom.doc(), n, content, &st)?;
            let caret = self.view.shared.forms.borrow().get(n)?.edit.caret;
            let (c, s) = (f.caret(caret), self.view.env.px());
            Some(IRect::new((c.x * s) as i32, (c.y * s) as i32, 1, (c.h * s).ceil() as i32))
        });
        if self.input.text_input != Some(state) {
            self.input.text_input = Some(state);
            host.text_input_state(state.is_some(), state.unwrap_or_default());
        }
    }
}
