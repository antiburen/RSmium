//! Controlador incremental: bytes -> codificacion -> texto -> tokenizador -> arbol.

use rsm_dom::{Document, NodeId};

use crate::encoding::{Decoder, Detection, Encoding, detect, prescan, sniff_bom};
use crate::input::Input;
use crate::tokenizer::{Run, Token, Tokenizer};
use crate::tree_builder::{Insertion, Notification, TreeBuilder};
use crate::xml::{XmlDocument, XmlExtra};

/// Bytes que se esperan antes de decidir la codificacion sin informacion externa.
const SNIFF_BYTES: usize = 1024;
/// Con deteccion por el contenido y sin BOM, cabecera ni `<meta>`, se espera a tener al menos
/// estos bytes no ASCII (los que necesita la deteccion sin pista del dominio)...
const DETECT_HIGH_BYTES: usize = 2 * crate::encoding::MIN_CHARS;
/// ...o, como mucho, estos bytes.
const DETECT_MAX_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct ParserOptions {
    /// Scripting habilitado (afecta a `<noscript>`).
    pub scripting: bool,
    /// Documento `srcdoc` de un iframe (no entra en modo quirks por falta de DOCTYPE).
    pub iframe_srcdoc: bool,
    /// Generar avisos de elementos insertados y cerrados.
    pub notifications: bool,
    /// Codificacion si no hay BOM, cabecera ni `<meta>` (ni deteccion que acierte).
    pub fallback_encoding: Encoding,
    /// Deteccion por el contenido antes de caer en `fallback_encoding` (como Chrome). Sin ella,
    /// se usa directamente.
    pub detection: Option<Detection>,
    /// Admitir `<template shadowrootmode>` (`DOMParser` no lo hace).
    pub declarative_shadow: bool,
}

impl Default for ParserOptions {
    fn default() -> Self {
        Self { scripting: true, iframe_srcdoc: false, notifications: true, fallback_encoding: Encoding::Windows1252, detection: None, declarative_shadow: true }
    }
}

/// Lo que devuelve [`Parser::run`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParseEvent {
    /// Todo lo recibido esta procesado; hace falta `feed` o `finish`.
    NeedInput,
    /// Se llego al punto de insercion de `document.write`: el texto escrito esta procesado.
    InsertionPoint,
    /// Se cerro un `<script>` (HTML o SVG), ya sacado de la pila. Hay punto de insercion activo
    /// hasta que se llame a [`Parser::script_finished`].
    Script(NodeId),
    /// Un `<meta>` tardio pide otra codificacion y el texto ya analizado no es compatible: el
    /// integrador debe volver a empezar con [`Parser::with_encoding`]. Si sigue llamando a `run`,
    /// el analisis continua con la codificacion actual.
    EncodingChange(Encoding),
    /// Fin del documento.
    Done,
    /// Hay [`INSERTION_BATCH`] cambios anotados: el integrador los recoge con
    /// [`Parser::take_insertions`] y vuelve a llamar a `run`. Solo con
    /// [`Parser::set_record_insertions`]; asi la lista no crece sin limite.
    Insertions,
}

/// Cambios anotados que detienen `run` con [`ParseEvent::Insertions`].
pub const INSERTION_BATCH: usize = 4096;

enum Bytes {
    /// Se alimenta con texto: la codificacion no aplica.
    Text,
    Sniffing {
        buf: Vec<u8>,
        transport: Option<Encoding>,
    },
    Decoding {
        decoder: Decoder,
        tentative: Option<Vec<u8>>,
    },
}

/// Parser de documento incremental.
pub struct Parser {
    doc: Document,
    tok: Tokenizer,
    tb: TreeBuilder,
    input: Input,
    bytes: Bytes,
    fallback: Encoding,
    detection: Option<Detection>,
    done: bool,
    /// `document.close()` de un parser creado por script: al agotarse lo escrito, fin.
    closing: bool,
    /// Documento XML: el tokenizador y el arbol de HTML no intervienen.
    xml: Option<Box<XmlDocument>>,
    /// El ultimo `<script>` abierto desde la red y donde empieza su contenido.
    script_at: Option<(NodeId, (u32, u32))>,
}

impl Parser {
    /// Parser al que se le pasa texto ya decodificado con [`Parser::feed_str`].
    pub fn new(opts: ParserOptions) -> Self {
        let mut tb = TreeBuilder::new(opts.scripting);
        tb.set_iframe_srcdoc(opts.iframe_srcdoc);
        tb.notify = opts.notifications;
        tb.shadows = opts.declarative_shadow;
        Self {
            doc: Document::new(),
            tok: Tokenizer::new(),
            tb,
            input: Input::new(),
            bytes: Bytes::Text,
            fallback: opts.fallback_encoding,
            detection: opts.detection,
            done: false,
            closing: false,
            xml: None,
            script_at: None,
        }
    }

    /// Parser de un documento XML (`image/svg+xml`): bytes con [`Parser::feed`], y al terminar
    /// [`Parser::run`] lo analiza de un nodo en un nodo, con los mismos avisos y paradas en los
    /// scripts que uno de HTML.
    pub fn xml(transport_charset: Option<&str>, opts: ParserOptions) -> Self {
        let mut p = Self::new(opts);
        let transport = transport_charset.and_then(|l| Encoding::for_label(l.as_bytes()));
        p.xml = Some(Box::new(XmlDocument::new(transport, opts.scripting)));
        p
    }

    /// Lo que no cabe en el arbol de los elementos XML creados desde la ultima llamada.
    pub fn take_xml_extras(&mut self) -> Vec<XmlExtra> {
        self.xml.as_mut().map(|x| x.take_extras()).unwrap_or_default()
    }

    /// Parser de un documento que abre `document.open()`: escribe en `doc`, que llega sin hijos,
    /// y tiene punto de insercion hasta [`Parser::close_written`].
    pub fn script_created(doc: Document, opts: ParserOptions) -> Self {
        let mut p = Self::new(opts);
        p.doc = doc;
        p.input.push_marker();
        p
    }

    /// `document.close()`: lo que quede escrito es lo ultimo. El fin se procesa en [`Parser::run`],
    /// tambien si ahora hay un script escrito esperando o corriendo.
    pub fn close_written(&mut self) {
        self.closing = true;
    }

    /// Puntos de insercion abiertos (el de un parser creado por script y los de sus scripts).
    pub fn insertion_depth(&self) -> usize {
        self.input.marker_count()
    }

    /// Parser de bytes. `transport_charset` es el parametro `charset` de `Content-Type`.
    pub fn for_bytes(transport_charset: Option<&str>, opts: ParserOptions) -> Self {
        let mut p = Self::new(opts);
        let transport = transport_charset.and_then(|l| Encoding::for_label(l.as_bytes()));
        p.bytes = Bytes::Sniffing { buf: Vec::new(), transport };
        p
    }

    /// Parser de bytes con codificacion cierta (por ejemplo, al reiniciar tras
    /// [`ParseEvent::EncodingChange`]). Un BOM sigue teniendo prioridad.
    pub fn with_encoding(encoding: Encoding, opts: ParserOptions) -> Self {
        Self::for_bytes(Some(encoding.name()), opts)
    }

    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// Acceso mutable para los scripts. El parser tolera nodos movidos o liberados.
    pub fn document_mut(&mut self) -> &mut Document {
        &mut self.doc
    }

    pub fn into_document(self) -> Document {
        self.doc
    }

    /// Codificacion en uso, si ya se ha decidido.
    pub fn encoding(&self) -> Option<Encoding> {
        if let Some(x) = &self.xml {
            return x.encoding();
        }
        match &self.bytes {
            Bytes::Decoding { decoder, .. } => Some(decoder.encoding()),
            _ => None,
        }
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    /// Avisos acumulados desde la ultima llamada.
    pub fn take_notifications(&mut self) -> Vec<Notification> {
        std::mem::take(&mut self.tb.notes)
    }

    /// Anotar los nodos nuevos que inserta el parser (para `MutationObserver`). Sin observadores
    /// no hace falta: apagado no cuesta nada.
    pub fn set_record_insertions(&mut self, on: bool) {
        self.tb.record = on;
        if !on {
            for i in std::mem::take(&mut self.tb.inserted) {
                for n in i.removed {
                    self.doc.free_subtree(n);
                }
            }
        }
    }

    /// Inserciones anotadas desde la ultima llamada, en orden (el texto pendiente ya esta
    /// insertado siempre que `run` devuelve).
    pub fn take_insertions(&mut self) -> Vec<Insertion> {
        std::mem::take(&mut self.tb.inserted)
    }

    pub fn feed_str(&mut self, s: &str) {
        self.input.push_main(s);
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        if let Some(x) = &mut self.xml {
            return x.feed(bytes);
        }
        match &mut self.bytes {
            Bytes::Text => {
                let mut d = Decoder::new(Encoding::Utf8);
                let mut s = String::new();
                d.decode(bytes, false, &mut s);
                self.bytes = Bytes::Decoding { decoder: d, tentative: None };
                self.input.push_main(&s);
            }
            Bytes::Sniffing { buf, transport } => {
                buf.extend_from_slice(bytes);
                let ready = buf.len() >= SNIFF_BYTES || (transport.is_some() && buf.len() >= 3);
                if ready && !self.wait_for_detection() {
                    self.decide(false);
                }
            }
            Bytes::Decoding { decoder, tentative } => {
                let mut s = String::new();
                decoder.decode(bytes, false, &mut s);
                if let Some(raw) = tentative {
                    raw.extend_from_slice(bytes);
                }
                self.input.push_main(&s);
            }
        }
    }

    /// No llegaran mas datos.
    pub fn finish(&mut self) {
        if let Some(x) = &mut self.xml {
            return x.finish();
        }
        match &mut self.bytes {
            Bytes::Sniffing { .. } => self.decide(true),
            Bytes::Decoding { decoder, .. } => {
                let mut s = String::new();
                decoder.decode(&[], true, &mut s);
                self.input.push_main(&s);
            }
            Bytes::Text => {}
        }
        self.input.finish();
    }

    /// Sin BOM, cabecera ni `<meta>`, la deteccion quiere ver mas texto no ASCII.
    fn wait_for_detection(&self) -> bool {
        let Bytes::Sniffing { buf, transport: None } = &self.bytes else { return false };
        if self.detection.is_none() || buf.len() >= DETECT_MAX_BYTES || sniff_bom(buf).is_some() {
            return false;
        }
        let high = buf.iter().filter(|&&b| b >= 0x80).count();
        high < DETECT_HIGH_BYTES && prescan(&buf[..buf.len().min(SNIFF_BYTES)]).is_none()
    }

    fn decide(&mut self, last: bool) {
        let Bytes::Sniffing { buf, transport } = &mut self.bytes else { return };
        let buf = std::mem::take(buf);
        let (encoding, skip, certain) = if let Some((e, n)) = sniff_bom(&buf) {
            (e, n, true)
        } else if let Some(e) = *transport {
            (e, 0, true)
        } else if let Some(e) = prescan(&buf[..buf.len().min(SNIFF_BYTES)]) {
            (e, 0, false)
        } else if let Some(e) = self.detection.and_then(|d| detect(&buf, last, d)) {
            (e, 0, false)
        } else {
            (self.fallback, 0, false)
        };
        let mut decoder = Decoder::new(encoding);
        let mut s = String::new();
        decoder.decode(&buf[skip..], last, &mut s);
        self.input.push_main(&s);
        let tentative = if certain { None } else { Some(buf[skip..].to_vec()) };
        self.bytes = Bytes::Decoding { decoder, tentative };
    }

    /// Cambio de codificacion pedido por un `<meta>` durante el analisis.
    fn change_encoding(&mut self, label: &str) -> Option<ParseEvent> {
        let Bytes::Decoding { decoder, tentative } = &mut self.bytes else { return None };
        let raw = tentative.as_ref()?;
        let mut enc = Encoding::for_label(label.as_bytes())?;
        enc = match enc {
            Encoding::Utf16Le | Encoding::Utf16Be => Encoding::Utf8,
            Encoding::XUserDefined => Encoding::Windows1252,
            e => e,
        };
        if enc == decoder.encoding() {
            *tentative = None;
            return None;
        }
        let (consumed, ascii) = self.input.main_consumed();
        if ascii && consumed <= raw.len() {
            // Lo ya leido es ASCII y se interpreta igual: se cambia al vuelo.
            let mut d = Decoder::new(enc);
            let mut s = String::new();
            d.decode(&raw[consumed..], self.input.is_finished(), &mut s);
            self.input.replace_main_rest(&s);
            *decoder = d;
            *tentative = None;
            return None;
        }
        *tentative = None;
        Some(ParseEvent::EncodingChange(enc))
    }

    /// Inserta texto en el punto de insercion (`document.write`). Falso si no hay ninguno
    /// (el integrador decide entonces, p. ej. un `document.open` implicito).
    pub fn write(&mut self, text: &str) -> bool {
        self.xml.is_none() && self.input.write(text)
    }

    /// El script devuelto en [`ParseEvent::Script`] ya se ejecuto (o se descarto): cierra su
    /// punto de insercion.
    pub fn script_finished(&mut self) {
        if self.xml.is_none() {
            self.input.pop_marker();
        }
    }

    /// Linea y columna, desde 1, donde empieza en el documento el contenido del `<script>` `n`, si
    /// es el ultimo abierto y vino de la red (no de `document.write`).
    pub fn script_position(&self, n: NodeId) -> Option<(u32, u32)> {
        self.script_at.filter(|s| s.0 == n).map(|s| s.1)
    }

    /// Procesa lo disponible. Con un punto de insercion activo solo avanza hasta el.
    pub fn run(&mut self) -> ParseEvent {
        if let Some(mut x) = self.xml.take() {
            let event = if self.done { ParseEvent::Done } else { x.run(&mut self.doc, &mut self.tb) };
            self.done = event == ParseEvent::Done;
            self.xml = Some(x);
            return event;
        }
        loop {
            if self.done {
                return ParseEvent::Done;
            }
            while let Some(token) = self.tok.pop_token() {
                let at = matches!(&token, Token::StartTag(t) if t.name == "script").then(|| self.input.position()).flatten();
                self.tb.process(&mut self.doc, token);
                if let Some(at) = at {
                    self.script_at = self.tb.current_node().map(|id| (id, at));
                }
                if let Some(s) = self.tb.tokenizer_state.take() {
                    self.tok.set_state(s);
                }
                self.tok.allow_cdata = self.tb.adjusted_current_is_foreign();
                if let Some(label) = self.tb.charset_request.take()
                    && let Some(ev) = self.change_encoding(&label)
                {
                    self.tb.flush_text(&mut self.doc);
                    return ev;
                }
                if self.tb.stopped {
                    self.tb.flush_text(&mut self.doc);
                    self.done = true;
                    return ParseEvent::Done;
                }
                if let Some(script) = self.tb.script.take() {
                    self.tb.flush_text(&mut self.doc);
                    self.input.push_marker();
                    return ParseEvent::Script(script);
                }
                if self.tb.inserted.len() >= INSERTION_BATCH {
                    self.tb.flush_text(&mut self.doc);
                    return ParseEvent::Insertions;
                }
            }
            if self.tok.eof_emitted() {
                self.tb.flush_text(&mut self.doc);
                self.done = true;
                return ParseEvent::Done;
            }
            if self.tok.run(&mut self.input) == Run::Starved {
                if self.closing && self.input.marker_count() == 1 {
                    self.input.pop_marker();
                    self.input.finish();
                    continue;
                }
                self.tb.flush_text(&mut self.doc);
                return if self.input.has_marker() { ParseEvent::InsertionPoint } else { ParseEvent::NeedInput };
            }
        }
    }
}
