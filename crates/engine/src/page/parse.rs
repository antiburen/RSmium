//! Documento: creacion, analisis incremental de los bytes (con su codificacion) y lo que
//! provoca cada elemento al insertarse y al cerrarse.

use super::{BASE_URI, CARET_BLINK, Doc, DocKind, Held, Loading, MAX_ENTRY_SCROLLS, TIDY_PERIOD, escape};
use crate::dom::{Dom, Lent};
use crate::host::*;
use crate::input::InputState;
use crate::limits::*;
use crate::script::{DocTime, Script};
use crate::util::{collapse, trim};
use crate::view::{Env, View};
use rsm_dom::{Namespace, NodeData, NodeId};
use rsm_html::encoding::{Bom, Decoder, Detection};
use rsm_html::{Encoding, Notification, ParseEvent, Parser, ParserOptions};
use rsm_url::Url;
use rsm_webapi as w;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

impl Doc {
    pub(crate) fn new(
        mut env: Env,
        head: &ResponseHead,
        script: Option<ScriptOptions>,
        forced: Option<Encoding>,
        clock: DocTime,
        frame: Option<FrameOptions>,
        agent: Option<(&mut rsm_webapi::Agent, u32)>,
    ) -> Doc {
        let url = Url::parse(&head.url).or_else(|_| Url::parse("about:blank")).expect("about:blank es valida");
        let mime = head.mime();
        let kind = match &*mime {
            "" | "text/html" | "application/xhtml+xml" => DocKind::Html,
            "image/svg+xml" => DocKind::Svg,
            m if m.starts_with("image/") => DocKind::Image,
            _ => DocKind::Text,
        };
        env.autofocus_denied = frame.as_ref().is_some_and(|f| f.origin == "null" || f.ancestor_origins.iter().any(|a| *a != f.origin));
        // Solo los documentos HTML y SVG de la red ejecutan scripts; en un marco, tambien los que
        // el anfitrion sirvio sin red (`about:srcdoc`, `data:`), que ya decidio si pueden. En un
        // marco lo tienen ademas los de texto y de imagen: no traen scripts, pero quien los
        // incrusta, del mismo origen, lee su `contentDocument`.
        let script = script.filter(|_| frame.is_some() || matches!(kind, DocKind::Html | DocKind::Svg) && matches!(url.scheme(), "http" | "https"));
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
                (DocKind::Svg, _) => Parser::xml(charset.as_deref(), opts),
                _ => Parser::new(opts),
            }
        };
        let now = clock.now();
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
                (now, clock),
                frame.as_ref(),
                (env.waker.clone(), env.fonts.clone(), agent, (env.opaque_origin, env.sandbox_navigation, env.forms_blocked)),
            )
            .ok()
        });
        // Con scripts, los instantes de la vista caen desde el principio en su rejilla.
        let clock = window.as_ref().map_or(clock, |s| s.clock_time());
        let dom = match window {
            Some(mut s) => {
                s.window.set_on_screen(env.visible);
                for h in &csp_report_only {
                    s.window.add_csp_report_only(h);
                }
                Dom::scripted_with(s)
            }
            None => Dom::plain(parser(false)),
        };
        env.scripting = dom.scripted();
        Doc {
            clock,
            script_options: script,
            frames: Default::default(),
            peer: None,
            levels: Vec::new(),
            csp,
            csp_report_only,
            csp_policies,
            scan_csp: Vec::new(),
            loads: Vec::new(),
            frame_at: None,
            scroll_seen: (0.0, 0.0),
            observed: (u64::MAX, (0.0, 0.0)),
            observers: false,
            watch: Default::default(),
            input_waiting: false,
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
            held: None,
            base_set: false,
            title: None,
            title_stale: false,
            policy: head.header("referrer-policy").and_then(ReferrerPolicy::parse),
            loading: HashMap::new(),
            next_load: 0,
            sheets: 0,
            scoped_sheets: 0,
            fetches: HashMap::new(),
            script_csp: HashMap::new(),
            keepalive: Default::default(),
            queue: VecDeque::new(),
            blank_queue: VecDeque::new(),
            blank_flying: 0,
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
            restore_scroll: None,
            form_restore: None,
            restored_at: None,
            moved: false,
            caret_at: now + CARET_BLINK,
            scanner: (kind == DocKind::Html).then(crate::preload::Scanner::default),
            scan_base: None,
            scan_policy: None,
            preloads: Vec::new(),
            pending_full: None,
            asked: std::collections::HashSet::new(),
            hinted: std::collections::HashSet::new(),
        }
    }

    /// Cabecera con la que se puede volver a crear el documento.
    pub(crate) fn head(&self) -> ResponseHead {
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
        self.clock.now()
    }

    pub(crate) fn begin(&mut self, host: &mut dyn Host, head: &ResponseHead) {
        self.sync_style_csp();
        if let Some(r) = head.header("refresh") {
            self.set_refresh(r);
        }
        let name = self.url.path().rsplit('/').next().unwrap_or("").to_string();
        match self.kind {
            DocKind::Html | DocKind::Svg => {}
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

    pub(crate) fn data(&mut self, host: &mut dyn Host, data: &[u8]) -> Option<Encoding> {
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
            // Se analiza entero al acabar.
            DocKind::Svg => {
                self.dom.feed(data);
                return None;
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
    pub(crate) fn finish(&mut self, host: &mut dyn Host) -> Option<Encoding> {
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

    /// La posicion guardada de la entrada actual o, si no se conoce o no se pide, su fragmento.
    pub(crate) fn history_scroll(&mut self, how: rsm_webapi::HistoryScroll) {
        let doc = self.dom.doc();
        let saved = self.entry_scroll.get(&self.entry).copied().filter(|_| how == rsm_webapi::HistoryScroll::Restore);
        match (saved, doc.document_element()) {
            (Some((x, y)), Some(root)) => {
                self.view.stop_glide(root);
                self.view.scroll_to(doc, root, x, y);
            }
            _ => {
                let url = self.url.clone();
                self.go_to_fragment(&url);
            }
        }
    }

    /// Anota en el historial una navegacion dentro del documento.
    pub(crate) fn note_same_document(&mut self, host: &mut dyn Host, update: &rsm_webapi::HistoryUpdate) {
        if !update.replace && self.restore_scroll.is_none() {
            // Antes de que la entrada deje de ser la actual.
            let (x, y) = self.view.root_scroll(self.dom.doc());
            host.scroll_position(x, y);
        }
        host.same_document_navigation(update);
        self.record_same_document(update);
    }

    /// Lo que el motor guarda de una entrada ya avisada al navegador.
    pub(crate) fn record_same_document(&mut self, update: &rsm_webapi::HistoryUpdate) {
        if !update.replace {
            if self.entry_scroll.len() < MAX_ENTRY_SCROLLS {
                let doc = self.dom.doc();
                self.entry_scroll.insert(self.entry, update.left_at.unwrap_or_else(|| self.view.root_scroll(doc)));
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
        if std::mem::take(&mut self.title_stale) || self.title.as_ref() != Some(&title) {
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
            // Con observadores el parser anota lo que inserta; sus registros salen antes de cada
            // script y al final del trozo (antes de los `load` de los scripts asincronos).
            let observed = self.dom.script().is_some_and(|s| s.window.has_mutation_observers());
            self.dom.record_insertions(observed);
            let ev = self.dom.run();
            // Lo que de un elemento XML no cabe en el arbol, antes de que ningun script lo mire.
            if self.kind == DocKind::Svg {
                let extras = self.dom.take_xml_extras();
                if !extras.is_empty() {
                    self.js(move |w| w.set_xml_extras(extras));
                }
            }
            for n in self.dom.take_notifications() {
                match n {
                    Notification::ElementInserted(n) => self.inserted(host, n),
                    Notification::ElementClosed(n) => self.closed(host, n),
                }
            }
            match ev {
                ParseEvent::NeedInput | ParseEvent::InsertionPoint => break,
                // Lote lleno: se entrega (y se vacia la cola) antes de seguir.
                ParseEvent::Insertions => self.parser_mutations(),
                ParseEvent::Script(node) => {
                    // Tras ejecutar un script ya no se rehace el documento por un `<meta>` tardio:
                    // repetiria sus efectos.
                    self.raw = None;
                    self.parser_mutations();
                    // Uno escrito en la pagina corre aqui mismo: antes llegan las hojas de delante.
                    // Los de fuera se piden ya y esperan en `resume`.
                    if self.scripts_held() && self.is_inline_classic(node) {
                        self.held = Some(Held::Script(node));
                        self.blocked = true;
                        self.drain(host);
                        break;
                    }
                    if self.parser_script(host, node) {
                        break;
                    }
                }
                ParseEvent::EncodingChange(e) => {
                    if self.raw.is_some() {
                        return Some(e);
                    }
                }
                ParseEvent::Done => {
                    // Los diferidos y los modulos tambien esperan a las hojas.
                    if self.scripts_held() && self.has_deferred_scripts() {
                        self.held = Some(Held::End);
                        self.blocked = true;
                        self.drain(host);
                    } else {
                        self.parse_done(host);
                    }
                    break;
                }
            }
        }
        self.parser_mutations();
        // Los elementos que siguen abiertos pueden haber recibido texto.
        if let Some(last) = self.last {
            let doc = self.dom.doc();
            for a in std::iter::once(last).chain(doc.ancestors(last)) {
                self.view.content_appended(doc, a);
            }
        }
        None
    }

    /// Entrega a los `MutationObserver` lo que inserto el parser desde la ultima vez.
    fn parser_mutations(&mut self) {
        let list = self.dom.take_insertions();
        if list.is_empty() {
            return;
        }
        self.js(move |w| w.parser_inserted(list));
    }

    /// Ejecuta (o pide) el script que el analizador acaba de cerrar. `true` si el analisis queda
    /// parado.
    pub(crate) fn parser_script(&mut self, host: &mut dyn Host, node: NodeId) -> bool {
        // El parser se detiene aqui hasta que el script haya corrido.
        let outcome = self.js(move |w| w.parser_script(node));
        if outcome == Some(w::ScriptOutcome::Blocking) {
            // Se reanuda en `resume`, cuando llegue su codigo.
            self.blocked = true;
            self.drain(host);
            return true;
        }
        if self.dom.script().is_some_and(|s| s.window.has_blocking_script()) {
            // El script escribio con `document.write` otro externo: el suyo sigue abierto hasta
            // que ese haya corrido.
            self.blocked = true;
            self.open_scripts += 1;
            self.drain(host);
            return true;
        }
        self.drain(host);
        self.dom.script_finished();
        false
    }

    /// No queda nada por analizar.
    pub(crate) fn parse_done(&mut self, host: &mut dyn Host) {
        self.doc_encoding();
        self.parsed = true;
        self.raw = None;
        self.scanner = None;
        self.drop_preloads(host);
        // Lo ultimo llega tras `readystatechange` (interactive), como en Chrome.
        let last = self.dom.take_insertions();
        self.js(move |w| w.finish_parsing_with(last));
        self.drain(host);
    }

    /// Un script clasico con su codigo dentro: se ejecutaria nada mas cerrarse.
    fn is_inline_classic(&self, n: NodeId) -> bool {
        let doc = self.dom.doc();
        doc.element(n).is_some_and(|e| {
            let classic = e.attr("type").is_none_or(|t| {
                let t = trim(t).to_ascii_lowercase();
                t.is_empty() || t.ends_with("javascript") || t.ends_with("ecmascript")
            });
            classic && e.attr("src").is_none() && !doc.text_content(n).is_empty()
        })
    }

    /// Hay scripts que corren al acabar el analisis: `defer` y modulos.
    fn has_deferred_scripts(&self) -> bool {
        let doc = self.dom.doc();
        doc.descendants(doc.root()).filter_map(|n| doc.element(n)).any(|e| {
            let module = e.attr("type").is_some_and(|t| trim(t).eq_ignore_ascii_case("module"));
            e.is_script() && e.attr("async").is_none() && (module || e.attr("defer").is_some() && e.attr("src").is_some())
        })
    }

    fn inserted(&mut self, host: &mut dyn Host, n: NodeId) {
        self.last = Some(n);
        if !self.body_seen {
            self.body_seen = self.dom.doc().element(n).is_some_and(|e| e.is_html("body") || e.is_html("frameset"));
        }
        self.view.node_inserted(self.dom.doc(), n);
        self.element_added(host, n, false);
        if self.kind == DocKind::Svg && self.dom.doc().document_element() == Some(n) {
            self.xml_stylesheets(host);
        }
    }

    /// Las hojas de `<?xml-stylesheet href="..."?>`, que van delante del elemento raiz.
    fn xml_stylesheets(&mut self, host: &mut dyn Host) {
        let doc = self.dom.doc();
        let links: Vec<(NodeId, String, Option<String>)> = doc
            .children(doc.root())
            .filter_map(|n| match &doc.get(n)?.data {
                NodeData::ProcessingInstruction { target, data } if &**target == "xml-stylesheet" => {
                    let kind = pseudo_attribute(data, "type").unwrap_or_default();
                    let alternate = pseudo_attribute(data, "alternate").is_some_and(|a| a == "yes");
                    let css = !alternate && matches!(&*kind.to_ascii_lowercase(), "" | "text/css");
                    Some((n, pseudo_attribute(data, "href").filter(|_| css)?, pseudo_attribute(data, "media")))
                }
                _ => None,
            })
            .collect();
        for (n, href, media) in links {
            self.xml_stylesheet(host, n, &href, media);
        }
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
            if e.namespace == Namespace::Svg && e.name == *"image" {
                self.picture(host, n, false);
            } else if e.namespace == Namespace::Svg && e.name == *"use" {
                // El archivo de un `<use>` externo se pide al insertarlo: `load` lo espera.
                let file = crate::pictures::svg_href(e).and_then(|h| h.split_once('#')).filter(|(f, i)| !f.is_empty() && !i.is_empty());
                if let Some(url) = file.and_then(|(f, _)| self.base.join(trim(f)).ok()) {
                    self.view.shared.sprites.borrow_mut().get(url.as_str());
                    self.start_wanted(host);
                }
            }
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
                        host.meta_policy(&content);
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
            "link" => {
                if scripted {
                    if self.retarget_sheet(n) {
                        return;
                    }
                    self.abandon_sheet(host, n);
                    self.drop_sheets(n);
                }
                let from = self.view.slots.len();
                self.link(host, n);
                if !scripted {
                    self.hold_scripts_for(from);
                }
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
            "track" => {
                if let Some(p) = doc.get(n).and_then(|x| x.parent()) {
                    self.view.shared.media.borrow_mut().tracks_changed(doc, p);
                }
            }
            // Un `<embed>` puede ser una imagen, como un `<object>`.
            "embed" => {
                self.picture(host, n, false);
                self.frame_changed(host, n, scripted);
            }
            "iframe" | "frame" => self.frame_changed(host, n, scripted),
            "input" | "select" | "textarea" | "button" => {
                // Un script pudo darle valor o marca antes de insertarlo: se conservan.
                self.view.shared.forms.borrow_mut().refresh(doc, n);
                let picture = e.attr("type").is_some_and(|t| trim(t).eq_ignore_ascii_case("image"));
                if e.attr("autofocus").is_some() && self.view.ui.focus.is_none() && !scripted && !self.view.env.autofocus_denied {
                    self.view.set_focus(doc, Some(n), true);
                    self.js(move |w| w.set_focus_silently(Some(n)));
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
        if e.namespace != Namespace::Html && !e.is_style() {
            // El titulo de un `.svg` es el `<title>` de su raiz.
            if self.kind == DocKind::Svg && e.namespace == Namespace::Svg && e.name == *"title" && doc.get(n).and_then(|x| x.parent()) == doc.document_element()
            {
                let t = collapse(&doc.text_content(n));
                self.tell_title(host, t);
            }
            return;
        }
        if scripted && e.is_style() {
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
                    // Solo frena a los scripts si importa otra que falta.
                    let device = self.view.styles.device();
                    let applies = media.as_deref().is_none_or(|m| rsm_css::MediaList::parse_str(m).matches(device));
                    self.view.slots[slot].holds_scripts = !scripted && applies;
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
}

/// Un `nombre="valor"` de los datos de una instruccion de proceso.
fn pseudo_attribute(data: &str, name: &str) -> Option<String> {
    let mut rest = data.trim_start();
    while let Some((key, after)) = rest.split_once('=') {
        let after = after.trim_start();
        let quote = after.chars().next().filter(|q| matches!(q, '"' | '\''))?;
        let (value, next) = after[1..].split_once(quote)?;
        if key.trim_end() == name {
            let value = value.replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">");
            return Some(value.replace("&amp;", "&"));
        }
        rest = next.trim_start();
    }
    None
}
