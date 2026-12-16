//! Ciclo de vida de un documento: analisis incremental, hojas de estilo, recursos, estado de
//! carga, temporizadores y pintura.
//!
//! No soportado: `Content-Security-Policy` (sin scripts no hay nada que ejecutar, pero tampoco
//! se restringen las imagenes ni los estilos), marcos (`<iframe>`, `<frame>`), `<object>` y
//! `<embed>`, `<meta name=viewport>` (el viewport es siempre el de la ventana), hojas
//! alternativas y el icono implicito `/favicon.ico`, que la pagina no pide.

use crate::controls;
use crate::fonts::FontRequest;
use crate::hooks::{ScriptOutcome, Scripting, Stage};
use crate::host::*;
use crate::images::looks_like_svg;
use crate::input::InputState;
use crate::limits::*;
use crate::svg;
use crate::util::{self, collapse, trim};
use crate::view::{Env, View, allowed};
use rsm_css::{MediaList, Origin, SheetId, StyleSheet};
use rsm_dom::{Document, Namespace, NodeId};
use rsm_gfx::{DisplayList, IRect};
use rsm_html::encoding::{Decoder, sniff_bom};
use rsm_html::{Encoding, Notification, ParseEvent, Parser, ParserOptions};
use rsm_url::Url;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Espera maxima del primer pintado por las hojas de estilo.
const PAINT_BLOCK: Duration = Duration::from_secs(5);
const CARET_BLINK: Duration = Duration::from_millis(530);

#[derive(Clone, Copy, PartialEq, Eq)]
enum DocKind {
    Html,
    Text,
    Image,
}

/// A que pertenece una peticion en curso.
enum Fetch {
    /// Hoja de un `<link>` o de un `@import`.
    Sheet(u32),
    Image(Rc<str>),
    Font(usize),
    Icon,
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
}

/// Hoja de estilo del documento, en orden.
struct Slot {
    id: Option<SheetId>,
    loading: bool,
}

pub(crate) struct Doc {
    pub parser: Parser,
    pub view: View,
    pub url: Url,
    pub base: Url,
    pub default_target: Option<String>,
    pub input: InputState,
    pub scripting: Option<Box<dyn Scripting>>,
    kind: DocKind,
    decoder: Option<Decoder>,
    raw: Option<Vec<u8>>,
    charset: Option<String>,
    received: usize,
    parsed: bool,
    finished: bool,
    stopped: bool,
    failed: bool,
    /// El parser espera a un script.
    blocked: bool,
    base_set: bool,
    title: Option<String>,
    policy: Option<ReferrerPolicy>,
    slots: Vec<Slot>,
    loading: HashMap<u32, Loading>,
    next_load: u32,
    sheets: usize,
    fetches: HashMap<RequestId, Fetch>,
    queue: VecDeque<(FetchRequest, Fetch)>,
    buffers: HashMap<RequestId, (ResponseHead, Vec<u8>)>,
    /// Recursos pedidos y terminados, para el progreso.
    counts: (u32, u32),
    lazy: Vec<NodeId>,
    icon: Option<NodeId>,
    refresh: Option<(Instant, String)>,
    started: Instant,
    painted: bool,
    reported: Option<(LoadState, u8)>,
    styles_seen: u64,
    /// Ultimo nodo que toco el parser: sus ancestros siguen abiertos.
    last: Option<NodeId>,
    fragment_pending: bool,
    pub caret_at: Instant,
    ahead: Duration,
}

/// Una pagina: como mucho un documento a la vez.
pub struct Page {
    env: Env,
    /// Adelanto del reloj que dicta `tick` sobre el del sistema.
    ahead: Duration,
    pub(crate) doc: Option<Doc>,
}

fn decode_css(bytes: &[u8], charset: Option<String>) -> String {
    let bytes = &bytes[..bytes.len().min(MAX_SHEET)];
    let (enc, skip) = sniff_bom(bytes).unwrap_or_else(|| {
        let declared = bytes.strip_prefix(b"@charset \"").and_then(|r| r.iter().position(|b| *b == b'"').map(|e| &r[..e]));
        let label = charset.as_deref().map(str::as_bytes).or(declared);
        (label.and_then(Encoding::for_label).unwrap_or(Encoding::Utf8), 0)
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
        };
        Page { env, ahead: Duration::ZERO, doc: None }
    }

    /// Empieza un documento. `scripting` conecta los scripts; sin el, la pagina se comporta
    /// como con JavaScript desactivado.
    pub fn load_document(&mut self, host: &mut dyn Host, head: &ResponseHead, scripting: Option<Box<dyn Scripting>>) {
        if let Some(mut old) = self.doc.take() {
            old.cancel_all(host);
            if let Some(s) = &mut old.scripting {
                s.stage(old.parser.document_mut(), Stage::Unload);
            }
        }
        host.set_cursor(Cursor::Arrow);
        let d = Doc::new(self.env.clone(), head, scripting, None, self.ahead);
        self.doc = Some(d);
        let d = self.doc.as_mut().expect("recien creado");
        d.begin(host, head);
        d.report(host);
        host.invalidate(None);
    }

    pub fn document_data(&mut self, host: &mut dyn Host, data: &[u8]) {
        let Some(d) = &mut self.doc else { return };
        if let Some(enc) = d.data(host, data) {
            // Un `<meta charset>` tardio: se vuelve a empezar con esa codificacion.
            let (head, raw, scripting) = (d.head(), d.raw.take().unwrap_or_default(), d.scripting.take());
            d.cancel_all(host);
            let mut n = Doc::new(self.env.clone(), &head, scripting, Some(enc), self.ahead);
            n.begin(host, &head);
            n.data(host, &raw);
            self.doc = Some(n);
        }
        self.sync(host);
    }

    /// Fin del documento; `failed` si la descarga se corto.
    pub fn document_end(&mut self, host: &mut dyn Host, failed: bool) {
        if let Some(d) = &mut self.doc {
            d.failed = failed;
            d.finish(host);
        }
        self.sync(host);
    }

    pub fn fetch_response(&mut self, host: &mut dyn Host, id: RequestId, head: &ResponseHead) {
        if let Some(d) = &mut self.doc {
            d.response(host, id, head);
        }
    }

    pub fn fetch_data(&mut self, _host: &mut dyn Host, id: RequestId, data: &[u8]) {
        if let Some(d) = &mut self.doc {
            d.body(id, data);
        }
    }

    pub fn fetch_end(&mut self, host: &mut dyn Host, id: RequestId, ok: bool) {
        if let Some(d) = &mut self.doc {
            d.end(host, id, ok);
        }
        self.sync(host);
    }

    pub fn resize(&mut self, host: &mut dyn Host, width: u32, height: u32, scale: f32) {
        (self.env.width, self.env.height, self.env.scale) = (width, height, scale);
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
            d.view.environment_changed(self.env.clone());
            d.view.canvas.forget();
        }
        host.invalidate(None);
    }

    pub fn set_visible(&mut self, host: &mut dyn Host, visible: bool) {
        self.env.visible = visible;
        if let Some(d) = &mut self.doc {
            d.view.set_visible(visible, d.now());
            if let Some(s) = &mut d.scripting {
                s.stage(d.parser.document_mut(), if visible { Stage::Visible } else { Stage::Hidden });
            }
        }
        if visible {
            host.invalidate(None);
            host.request_frame();
        }
    }

    pub fn input(&mut self, host: &mut dyn Host, event: &InputEvent) {
        if let Some(d) = &mut self.doc {
            d.handle_input(host, event);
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

    /// El historial volvio a otra URL de este mismo documento.
    pub fn restore_same_document(&mut self, host: &mut dyn Host, url: &str) {
        if let Some(d) = &mut self.doc
            && let Ok(u) = Url::parse(url)
        {
            d.go_to_fragment(&u);
            d.url = u;
        }
        self.sync(host);
    }

    /// Temporizadores, animaciones y trabajo terminado en otros hilos. Devuelve cuando quiere
    /// la siguiente llamada.
    pub fn tick(&mut self, host: &mut dyn Host, now: Instant) -> Option<Instant> {
        self.ahead = now.saturating_duration_since(Instant::now());
        let d = self.doc.as_mut()?;
        d.ahead = self.ahead;
        let next = d.tick(host, now);
        self.sync(host);
        next
    }

    /// Pone al dia estilos y layout y avisa al anfitrion de las zonas que cambiaron.
    fn sync(&mut self, host: &mut dyn Host) {
        let Some(d) = &mut self.doc else { return };
        d.start_wanted(host);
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
        d.prepare(host, now);
        match d.view.frame(d.parser.document(), now) {
            None => host.invalidate(None),
            Some(zones) => zones.into_iter().for_each(|z| host.invalidate(Some(z))),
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
        let (list, scroll) = d.view.present(d.parser.document(), now);
        if !d.painted {
            d.painted = true;
            d.fragment_pending = d.url.fragment().is_some();
        }
        d.start_wanted(host);
        if d.view.animating() {
            host.request_frame();
        }
        Painted { list, scroll }
    }

    pub fn memory_bytes(&self) -> usize {
        self.doc.as_ref().map_or(0, |d| d.view.memory() + d.raw.as_ref().map_or(0, Vec::capacity) + d.parser.document().len() * 160)
    }

    // --- Consultas, para pruebas y diagnostico ---

    /// No queda trabajo en otros hilos cuyo resultado cambie lo pintado.
    pub fn idle(&self) -> bool {
        self.doc.as_ref().is_none_or(|d| d.parsed && !d.busy() && !d.view.shared.images.borrow().decoding())
    }

    pub fn document(&self) -> Option<&Document> {
        self.doc.as_ref().map(|d| d.parser.document())
    }

    /// Caja de un nodo en px CSS del viewport: (x, y, ancho, alto).
    pub fn node_rect(&mut self, node: NodeId) -> Option<[f32; 4]> {
        let d = self.doc.as_mut()?;
        d.view.flush(d.parser.document(), d.now());
        d.view.layout.bounding_client_rect(node).map(|r| [r.x, r.y, r.w, r.h])
    }

    /// Desplazamiento del documento en px CSS.
    pub fn scroll_position(&self) -> (f32, f32) {
        self.doc.as_ref().map_or((0.0, 0.0), |d| d.view.root_scroll(d.parser.document()))
    }

    /// Valor actual de un control de formulario.
    pub fn control_value(&self, node: NodeId) -> Option<String> {
        let d = self.doc.as_ref()?;
        let forms = d.view.shared.forms.borrow();
        forms.get(node).map(|_| forms.value(d.parser.document(), node))
    }

    /// Valor computado de una propiedad de un elemento.
    pub fn computed(&mut self, node: NodeId, property: &str) -> Option<String> {
        let d = self.doc.as_mut()?;
        d.view.flush(d.parser.document(), d.now());
        d.view.styles.style(node).map(|s| s.resolved_value(property))
    }

    /// Texto seleccionado en el documento.
    pub fn selected_text(&self) -> String {
        self.doc.as_ref().map_or(String::new(), |d| d.selected_text())
    }
}

impl Doc {
    fn new(env: Env, head: &ResponseHead, scripting: Option<Box<dyn Scripting>>, forced: Option<Encoding>, ahead: Duration) -> Doc {
        let url = Url::parse(&head.url).or_else(|_| Url::parse("about:blank")).expect("about:blank es valida");
        let mime = head.mime();
        let kind = match &*mime {
            "" | "text/html" | "application/xhtml+xml" => DocKind::Html,
            m if m.starts_with("image/") => DocKind::Image,
            _ => DocKind::Text,
        };
        let opts = ParserOptions { scripting: scripting.is_some(), ..ParserOptions::default() };
        let charset = forced.map(|e| e.name().to_string()).or_else(|| head.charset());
        let parser = match (kind, forced) {
            (DocKind::Html, Some(e)) => Parser::with_encoding(e, opts),
            (DocKind::Html, None) => Parser::for_bytes(charset.as_deref(), opts),
            _ => Parser::new(opts),
        };
        let now = Instant::now() + ahead;
        Doc {
            ahead,
            parser,
            view: View::new(env, &url),
            base: url.clone(),
            url,
            default_target: None,
            input: InputState::default(),
            scripting,
            kind,
            decoder: None,
            raw: (kind == DocKind::Html && forced.is_none()).then(Vec::new),
            charset,
            received: 0,
            parsed: false,
            finished: false,
            stopped: false,
            failed: false,
            blocked: false,
            base_set: false,
            title: None,
            policy: head.header("referrer-policy").and_then(ReferrerPolicy::parse),
            slots: Vec::new(),
            loading: HashMap::new(),
            next_load: 0,
            sheets: 0,
            fetches: HashMap::new(),
            queue: VecDeque::new(),
            buffers: HashMap::new(),
            counts: (0, 0),
            lazy: Vec::new(),
            icon: None,
            refresh: None,
            started: now,
            painted: false,
            reported: None,
            styles_seen: u64::MAX,
            last: None,
            fragment_pending: false,
            caret_at: now + CARET_BLINK,
        }
    }

    /// Cabecera con la que se puede volver a crear el documento.
    fn head(&self) -> ResponseHead {
        ResponseHead { url: self.url.as_str().into(), status: 200, content_type: "text/html".into(), headers: Vec::new(), opaque: false }
    }

    pub fn doc(&self) -> &Document {
        self.parser.document()
    }

    /// Instante actual segun el reloj que marca `tick`.
    pub fn now(&self) -> Instant {
        Instant::now() + self.ahead
    }

    fn begin(&mut self, host: &mut dyn Host, head: &ResponseHead) {
        if let Some(r) = head.header("refresh") {
            self.set_refresh(r);
        }
        let name = self.url.path().rsplit('/').next().unwrap_or("").to_string();
        match self.kind {
            DocKind::Html => {}
            DocKind::Text => {
                self.decoder = Some(Decoder::new(self.charset.as_deref().and_then(|c| Encoding::for_label(c.as_bytes())).unwrap_or(Encoding::Utf8)));
                self.parser.feed_str("<!DOCTYPE html><html><head><meta name=\"color-scheme\" content=\"light dark\"></head><body><pre style=\"word-wrap: break-word; white-space: pre-wrap;\">");
            }
            DocKind::Image => {
                let mut key = self.url.clone();
                key.set_fragment(None);
                self.view.shared.images.borrow_mut().add(&Rc::from(key.as_str()));
                let mut html = String::from("<!DOCTYPE html><html style=\"height:100%\"><head><title>");
                escape(&name, &mut html);
                html.push_str("</title></head><body style=\"margin:0;height:100%;background:#0e0e0e;display:flex;align-items:center;justify-content:center\"><img style=\"max-width:100%;max-height:100%;background:#fff\" src=\"");
                escape(key.as_str(), &mut html);
                html.push_str("\">");
                self.parser.feed_str(&html);
                self.parser.finish();
            }
        }
        self.pump(host);
    }

    /// Recibe datos del documento. Devuelve la codificacion con la que hay que volver a empezar.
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
                self.parser.feed(data);
            }
            DocKind::Text => {
                if self.received <= MAX_PLAIN_TEXT
                    && let Some(dec) = &mut self.decoder
                {
                    let (mut text, mut html) = (String::new(), String::new());
                    dec.decode(data, false, &mut text);
                    escape(&text, &mut html);
                    self.parser.feed_str(&html);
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
    fn finish(&mut self, host: &mut dyn Host) {
        if self.finished {
            return self.report(host);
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
            self.parser.finish();
        }
        self.blocked = false;
        self.pump(host);
        self.report(host);
    }

    /// Avanza el analisis con lo recibido.
    fn pump(&mut self, host: &mut dyn Host) -> Option<Encoding> {
        if self.blocked {
            return None;
        }
        loop {
            let ev = self.parser.run();
            for n in self.parser.take_notifications() {
                match n {
                    Notification::ElementInserted(n) => self.inserted(host, n),
                    Notification::ElementClosed(n) => self.closed(host, n),
                }
            }
            match ev {
                ParseEvent::NeedInput | ParseEvent::InsertionPoint => break,
                ParseEvent::Script(node) => {
                    // Punto de enganche de los scripts: el parser se detiene aqui.
                    let outcome = match &mut self.scripting {
                        Some(s) => s.parser_script(self.parser.document_mut(), node),
                        None => ScriptOutcome::Continue,
                    };
                    self.apply_script_changes();
                    if outcome == ScriptOutcome::Block {
                        self.blocked = true;
                        break;
                    }
                    self.parser.script_finished();
                }
                ParseEvent::EncodingChange(e) => {
                    if self.raw.is_some() {
                        return Some(e);
                    }
                }
                ParseEvent::Done => {
                    self.parsed = true;
                    self.raw = None;
                    if let Some(s) = &mut self.scripting {
                        s.stage(self.parser.document_mut(), Stage::Parsed);
                    }
                    self.apply_script_changes();
                    break;
                }
            }
        }
        // Los elementos que siguen abiertos pueden haber recibido texto.
        if let Some(last) = self.last {
            let doc = self.parser.document();
            for a in std::iter::once(last).chain(doc.ancestors(last)) {
                self.view.content_appended(doc, a);
            }
        }
        None
    }

    fn inserted(&mut self, host: &mut dyn Host, n: NodeId) {
        self.last = Some(n);
        let doc = self.parser.document();
        let Some(e) = doc.element(n) else { return };
        self.view.node_inserted(doc, n);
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
                    self.base_set = true;
                    self.view.set_base(&u);
                    self.base = u;
                }
            }
            "meta" => {
                let content = e.attr("content").unwrap_or("").to_string();
                if e.attr("http-equiv").is_some_and(|h| trim(h).eq_ignore_ascii_case("refresh")) {
                    self.set_refresh(&content);
                } else if e.attr("name").is_some_and(|h| trim(h).eq_ignore_ascii_case("referrer")) {
                    self.policy = ReferrerPolicy::parse(&content).or(self.policy);
                }
            }
            "link" => self.link(host, n),
            "img" | "video" => self.image(n),
            "input" | "select" | "textarea" | "button" => {
                self.view.shared.forms.borrow_mut().register(doc, n);
                let picture = e.attr("type").is_some_and(|t| trim(t).eq_ignore_ascii_case("image"));
                if e.attr("autofocus").is_some() && self.view.ui.focus.is_none() {
                    self.view.set_focus(doc, Some(n), true);
                }
                if picture {
                    self.image(n);
                }
            }
            _ => {}
        }
    }

    fn closed(&mut self, host: &mut dyn Host, n: NodeId) {
        self.last = Some(n);
        let doc = self.parser.document();
        let Some(e) = doc.element(n) else { return };
        self.view.content_appended(doc, n);
        if e.namespace != Namespace::Html {
            return;
        }
        match &*e.name.as_str() {
            "title" if self.title.is_none() && self.kind != DocKind::Image => {
                let svg = doc.ancestors(n).any(|a| doc.element(a).is_some_and(|e| e.namespace == Namespace::Svg));
                let t = collapse(&doc.text_content(n));
                if !svg {
                    host.set_title(&t);
                    self.title = Some(t);
                }
            }
            "style" => {
                let css = e.attr("type").is_none_or(|t| matches!(&*trim(t).to_ascii_lowercase(), "" | "text/css"));
                let text = doc.text_content(n);
                if css && !text.trim().is_empty() {
                    let media = e.attr("media").map(str::to_string);
                    let slot = self.slot();
                    let url: Rc<str> = self.base.as_str().into();
                    let id = self.new_loading(Loading { slot: Some(slot), parent: None, sheet: None, pending: 0, depth: 0, url, media, integrity: None });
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
        FetchRequest { url: url.to_string(), destination, mode, credentials, referrer_policy: policy.and_then(ReferrerPolicy::parse).or(self.policy) }
    }

    /// Pide un recurso, o lo deja en cola si ya hay demasiados en curso.
    fn start(&mut self, host: &mut dyn Host, req: FetchRequest, what: Fetch) {
        self.counts.0 += 1;
        if req.url.starts_with("data:") {
            // No sale de la maquina: se resuelve aqui, sin pasar por el navegador.
            let id = RequestId::MAX - self.counts.0;
            self.fetches.insert(id, what);
            match util::data_url(&req.url) {
                Some((mime, bytes)) => {
                    let head = ResponseHead { url: String::new(), status: 200, content_type: mime, headers: Vec::new(), opaque: false };
                    self.response(host, id, &head);
                    self.body(id, &bytes);
                    self.end(host, id, true);
                }
                None => self.end(host, id, false),
            }
            return;
        }
        if self.fetches.len() >= MAX_FETCHES {
            self.queue.push_back((req, what));
            return;
        }
        let id = host.fetch(req);
        self.fetches.insert(id, what);
    }

    fn cancel_all(&mut self, host: &mut dyn Host) {
        for (id, _) in self.fetches.drain() {
            if id < RequestId::MAX / 2 {
                host.cancel_fetch(id);
            }
        }
        self.counts.1 = self.counts.0;
        self.queue.clear();
        self.buffers.clear();
        self.loading.clear();
        self.slots.iter_mut().for_each(|s| s.loading = false);
    }

    fn response(&mut self, _host: &mut dyn Host, id: RequestId, head: &ResponseHead) {
        match self.fetches.get(&id) {
            Some(Fetch::Sheet(_) | Fetch::Icon | Fetch::Image(_)) => {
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

    fn body(&mut self, id: RequestId, data: &[u8]) {
        match self.fetches.get(&id) {
            Some(Fetch::Sheet(_) | Fetch::Icon) => {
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
            Some(Fetch::Font(i)) if !self.buffers.contains_key(&id) => self.view.fonts.receive(*i, data),
            Some(Fetch::Font(_)) => {}
            None => {}
        }
    }

    fn end(&mut self, host: &mut dyn Host, id: RequestId, ok: bool) {
        let Some(what) = self.fetches.remove(&id) else { return };
        self.counts.1 += 1;
        let buffered = self.buffers.remove(&id);
        let ok = ok && buffered.as_ref().is_none_or(|b| b.0.ok());
        match what {
            Fetch::Sheet(load) => {
                let (head, bytes) = buffered.unwrap_or_default();
                let quirks = self.doc().quirks_mode == rsm_dom::QuirksMode::Quirks;
                let css = head.mime() == "text/css" || (quirks && !head.opaque && !head.url.is_empty());
                let trusted = self.loading.get(&load).is_none_or(|l| self.integrity(host, l, &bytes, &head));
                if ok && css && trusted {
                    if let Some(l) = self.loading.get_mut(&load)
                        && let Ok(u) = Url::parse(&head.url)
                    {
                        // Tras una redireccion, las URL relativas son respecto a la final.
                        l.url = u.as_str().into();
                    }
                    let text = decode_css(&bytes, head.charset());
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
                if let Some(next) = self.view.fonts.finish(i, ok, self.now()) {
                    self.view.want_fonts.push(next);
                }
                // Si era la ultima opcion, el texto que la esperaba ya se puede mostrar.
                self.view.canvas.stale = true;
            }
            Fetch::Icon => {
                if let Some((_, bytes)) = buffered.filter(|_| ok) {
                    self.favicon(host, &bytes);
                }
            }
        }
        while self.fetches.len() < MAX_FETCHES {
            let Some((req, what)) = self.queue.pop_front() else { break };
            self.counts.0 -= 1;
            self.start(host, req, what);
        }
        self.report(host);
    }

    /// Comprueba el atributo `integrity` de una hoja.
    fn integrity(&self, host: &mut dyn Host, l: &Loading, bytes: &[u8], head: &ResponseHead) -> bool {
        let Some(list) = l.integrity.as_deref().filter(|i| !trim(i).is_empty()) else { return true };
        if head.opaque {
            return false;
        }
        // Solo cuenta el algoritmo mas fuerte de los declarados.
        for (prefix, alg) in [("sha512-", HashAlg::Sha512), ("sha384-", HashAlg::Sha384), ("sha256-", HashAlg::Sha256)] {
            let want: Vec<Vec<u8>> = list.split_ascii_whitespace().filter_map(|t| t.strip_prefix(prefix)).filter_map(|t| util::base64(t.split('?').next()?.as_bytes())).collect();
            if !want.is_empty() {
                return host.digest(alg, bytes).is_some_and(|d| want.contains(&d));
            }
        }
        // Ningun algoritmo conocido: no hay nada que comprobar.
        true
    }

    /// Lanza lo que la vista quiere cargar: imagenes y fuentes.
    fn start_wanted(&mut self, host: &mut dyn Host) {
        for key in std::mem::take(&mut self.view.want_images) {
            let req = self.request(&key, Destination::Image, None, None);
            self.start(host, req, Fetch::Image(key));
        }
        for FontRequest { face, url } in std::mem::take(&mut self.view.want_fonts) {
            match self.view.shared.resolve(&url) {
                Some(u) => {
                    let req = self.request(&u, Destination::Font, Some("anonymous"), None);
                    self.start(host, req, Fetch::Font(face));
                }
                None => {
                    if let Some(next) = self.view.fonts.finish(face, false, self.now()) {
                        self.view.want_fonts.push(next);
                    }
                }
            }
        }
    }

    // --- Hojas de estilo ---

    /// Posicion de la hoja de un elemento, en el orden en que aparecen.
    fn slot(&mut self) -> usize {
        self.slots.push(Slot { id: None, loading: true });
        self.slots.len() - 1
    }

    fn new_loading(&mut self, l: Loading) -> u32 {
        self.next_load += 1;
        self.loading.insert(self.next_load, l);
        self.next_load
    }

    fn link(&mut self, host: &mut dyn Host, n: NodeId) {
        let doc = self.parser.document();
        let Some(e) = doc.element(n) else { return };
        let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
        let has = |w: &str| rel.split_ascii_whitespace().any(|r| r == w);
        let Some(url) = e.attr("href").map(trim).filter(|h| !h.is_empty()).and_then(|h| self.base.join(h).ok()).filter(allowed) else { return };
        let (cors, policy) = (e.attr("crossorigin").map(str::to_string), e.attr("referrerpolicy").map(str::to_string));
        if has("stylesheet") && !has("alternate") {
            let css = e.attr("type").is_none_or(|t| matches!(&*trim(t).to_ascii_lowercase(), "" | "text/css"));
            if !css || e.attr("disabled").is_some() || self.sheets >= MAX_SHEETS {
                return;
            }
            let (media, integrity) = (e.attr("media").map(str::to_string), e.attr("integrity").map(str::to_string));
            // Una hoja que no se aplica a esta pantalla no se descarga ni bloquea.
            if media.as_deref().is_some_and(|m| !MediaList::parse_str(m).matches(self.view.styles.device())) {
                return;
            }
            self.sheets += 1;
            let slot = self.slot();
            let id = self.new_loading(Loading { slot: Some(slot), parent: None, sheet: None, pending: 0, depth: 0, url: url.as_str().into(), media, integrity });
            let req = self.request(url.as_str(), Destination::Style, cors.as_deref(), policy.as_deref());
            self.start(host, req, Fetch::Sheet(id));
        } else if has("icon") && self.icon.is_none() {
            self.icon = Some(n);
            let req = self.request(url.as_str(), Destination::Image, cors.as_deref(), policy.as_deref());
            self.start(host, req, Fetch::Icon);
        }
    }

    /// Analiza el texto de una hoja y pide las que importa.
    fn parse_sheet(&mut self, host: &mut dyn Host, id: u32, text: &str) {
        let Some(l) = self.loading.get(&id) else { return };
        let (base, depth) = (l.url.clone(), l.depth);
        let opts = View::parse_options(self.doc(), &base);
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
            let child = self.new_loading(Loading { slot: None, parent: Some((id, index)), sheet: None, pending: 0, depth: depth + 1, url: u.as_str().into(), media: None, integrity: None });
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
        let Some(at) = l.slot else { return };
        self.slots[at].loading = false;
        if let Some(s) = sheet {
            let next = self.slots[at + 1..].iter().find_map(|s| s.id);
            let styles = &mut self.view.styles;
            let sid = match next {
                Some(b) => styles.insert_sheet_before(Rc::new(s), Origin::Author, b),
                None => styles.add_sheet(Rc::new(s), Origin::Author),
            };
            self.slots[at].id = Some(sid);
            self.view.sheets_changed();
        }
        if !self.slots.iter().any(|s| s.loading) {
            // Lo que estaba retenido ya se puede pintar.
            self.view.canvas.stale = true;
        }
    }

    // --- Imagenes ---

    fn image(&mut self, n: NodeId) {
        let doc = self.parser.document();
        let near = self.painted && self.view.near_viewport(n);
        if self.view.load_image(doc, n, &self.base, near) && !self.lazy.contains(&n) && self.lazy.len() < MAX_IMAGES {
            self.lazy.push(n);
        }
    }

    /// Una imagen cambio de estado o de tamano: sus elementos se recolocan.
    fn image_changed(&mut self, key: &str) {
        let doc = self.parser.document();
        let nodes: Vec<NodeId> = self.view.shared.nodes.borrow().iter().filter(|(_, i)| &*i.key == key).map(|(n, _)| *n).collect();
        for n in nodes {
            self.view.content_resized(doc, n);
        }
        // Tambien puede ser un fondo, una vineta o contenido generado.
        self.view.layout_images_changed();
    }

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

    /// Recursos de los que depende que la carga se de por terminada.
    fn busy(&self) -> bool {
        !self.fetches.is_empty() || !self.queue.is_empty() || self.view.shared.images.borrow().analyzing() || self.view.fonts.loading()
    }

    fn report(&mut self, host: &mut dyn Host) {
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
            if first_complete && let Some(s) = &mut self.scripting {
                s.stage(self.parser.document_mut(), Stage::Loaded);
            }
        }
    }

    /// El primer pintado espera a las hojas de estilo que ya se conocen.
    fn paint_blocked(&self, now: Instant) -> bool {
        !self.painted && !self.stopped && self.slots.iter().any(|s| s.loading) && now < self.started + PAINT_BLOCK
    }

    /// Estilos, layout y recursos al dia antes de generar un fotograma.
    fn prepare(&mut self, host: &mut dyn Host, now: Instant) {
        let doc = self.parser.document();
        self.view.flush(doc, now);
        if self.view.style_gen != self.styles_seen {
            self.styles_seen = self.view.style_gen;
            self.view.request_style_images(doc);
        }
        if !self.lazy.is_empty() {
            let (near, far): (Vec<NodeId>, Vec<NodeId>) = std::mem::take(&mut self.lazy).into_iter().filter(|n| doc.is_connected(*n)).partition(|n| self.view.near_viewport(*n));
            self.lazy = far;
            for n in near {
                self.view.load_image(doc, n, &self.base, true);
            }
            self.view.flush(doc, now);
        }
        self.start_wanted(host);
        self.update_text_input(host);
    }

    fn tick(&mut self, host: &mut dyn Host, now: Instant) -> Option<Instant> {
        if self.blocked && self.scripting.as_ref().is_some_and(|s| !s.blocked()) {
            self.blocked = false;
            self.parser.script_finished();
            self.pump(host);
        }
        if let Some(s) = &mut self.scripting {
            s.run(self.parser.document_mut(), now);
        }
        self.apply_script_changes();
        // Imagenes y fuentes terminadas en otros hilos.
        let news = self.view.shared.images.borrow_mut().poll(now);
        for key in &news.sizes {
            self.image_changed(key);
        }
        if news.redraw {
            self.view.canvas.stale = true;
        }
        let (retry, fonts) = self.view.fonts.poll(now);
        let retry_empty = retry.is_empty();
        self.view.want_fonts.extend(retry);
        if fonts {
            self.view.rebuild_fonts(self.parser.document());
        }
        if fonts || !retry_empty {
            self.view.canvas.stale = true;
        }
        self.report(host);
        let doc = self.parser.document();
        if !self.view.advance_glides(doc, now).is_empty() {
            self.rehover(host);
        }
        if self.fragment_pending && self.parsed {
            self.fragment_pending = false;
            let u = self.url.clone();
            self.view.flush(self.parser.document(), now);
            self.go_to_fragment(&u);
        }
        let mut next: Option<Instant> = None;
        let mut wake = |t: Option<Instant>| next = [next, t].into_iter().flatten().min();
        if let Some((at, url)) = &self.refresh {
            if *at <= now {
                let url = url.clone();
                self.refresh = None;
                host.navigate(NavigationRequest { url, method: "GET", body: None, content_type: None, disposition: Disposition::CurrentTab, user_gesture: false, replace: true });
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
        if !self.painted && self.slots.iter().any(|s| s.loading) {
            wake(Some(self.started + PAINT_BLOCK));
        }
        wake(self.view.shared.images.borrow().next_due(now));
        wake(self.view.fonts.next_due(now));
        wake(self.scripting.as_ref().and_then(|s| s.next_wakeup()));
        if self.view.fonts.next_due(now).is_none() && self.view.fonts.loading() {
            // Al vencer un plazo de `font-display`, el texto oculto se muestra.
            self.view.canvas.stale |= !self.view.fonts.is_empty();
        }
        next
    }

    fn update_text_input(&mut self, host: &mut dyn Host) {
        let state = self.editing().and_then(|n| {
            let (content, st) = controls::content_box(&self.view, n)?;
            let f = controls::field(&self.view, self.doc(), n, content, &st)?;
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
