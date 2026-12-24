//! `<audio>` y `<video>` de un documento.
//!
//! Cada elemento tiene su maquina de estados ([`rsm_media::element`]), que comparten los
//! scripts, los controles nativos y el reproductor. El reproductor es del anfitrion: aqui se
//! le dan ordenes y se lee su memoria compartida (reloj y fotogramas).
//!
//! Un fotograma nuevo solo se convierte a BGRA cuando se va a pintar, y a mitad de resolucion
//! si el hueco es pequeno. Los buferes se reutilizan.
//!
//! Un video que nadie ve (pestana oculta o fuera de la ventana) y que no suena se para de
//! verdad: ni reloj, ni descarga, ni decodificacion. Si suena, solo deja de decodificar imagen.

use crate::host::{Host, MediaCors};
use crate::page::Doc;
use crate::util::trim;
use rsm_dom::{Document, NodeId};
use rsm_gfx::Image;
use rsm_media::element::{Command, Element, Markup, Network, Out, Source, Update};
use rsm_media::mime::Formats;
use rsm_media::shared::{Control, FrameLayout, FrameReader, SharedBytes};
use rsm_media::yuv::{Converter, Matrix};
use rsm_url::Url;
use rsm_webapi as w;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod extra;
mod live;
mod menu;
mod panel;
mod pip;

/// Elementos con estado a la vez; los que pasen de aqui no cargan nada.
const MAX_MEDIA: usize = 256;
/// Buferes de fotograma que se conservan por video.
const POOL: usize = 3;
/// Los controles de un video se ocultan tras este tiempo sin mover el raton.
pub(crate) const CONTROLS_IDLE: Duration = Duration::from_secs(3);
/// Distancia a la ventana a la que un video se da por visible.
const MARGIN: f32 = 100.0;

type Mem = Box<dyn SharedBytes>;

/// Novedad del reproductor `player` que abrio [`Host::media_open`].
pub enum MediaUpdate {
    /// Bloque de control (ver [`rsm_media::shared::Control`]), de solo lectura.
    Control(Box<dyn SharedBytes + Send>),
    /// Memoria de fotogramas para video de ese tamano, de solo lectura.
    Frames {
        memory: Box<dyn SharedBytes>,
        width: u32,
        height: u32,
    },
    /// Como quedo la respuesta: opaca si algun salto fue a otro origen sin CORS. Hasta que
    /// llega, los fotogramas se tratan como de otro origen.
    Origin {
        opaque: bool,
    },
    /// El video se decodifica en el proceso de GPU: su fotograma no esta en la memoria
    /// compartida y hay que pedirlo al anfitrion.
    Decoder {
        gpu: bool,
    },
    State(Update),
    /// Anillo de muestras de una salida de Web Audio (lectura y escritura).
    AudioRing(Box<dyn SharedBytes + Send>),
}

/// Orden pendiente para el anfitrion.
enum Order {
    Open {
        player: u32,
        node: NodeId,
        url: String,
        cors: MediaCors,
        mime: String,
        object: Option<u64>,
    },
    Command(u32, Command),
    Close(u32, NodeId),
    /// Cierra el reproductor de un elemento que se queda sin datos.
    Release(u32),
    /// Datos del `MediaSource` adjunto.
    Mse(u32, w::MseRequest),
    /// La ventana flotante, para ese reproductor; el tamano natural del video.
    Pip(u32, crate::host::PictureInPictureAsk, (u32, u32)),
}

pub(crate) struct Media {
    pub el: Element,
    /// Con un `MediaStream` en `srcObject` no hay reproductor: su reloj.
    live: Option<live::Live>,
    player: Option<u32>,
    control: Option<Control<Mem>>,
    frames: Option<FrameReader<Mem>>,
    /// Numero del ultimo fotograma convertido, y si se hizo a media resolucion.
    seen: Option<(u32, bool)>,
    picture: Option<Arc<Image>>,
    pool: Vec<Arc<Image>>,
    /// Ya se reprodujo o se salto: no se vuelve al `poster`.
    started: bool,
    connected: bool,
    /// Ultima visibilidad comunicada al reproductor.
    watched: bool,
    /// En la ventana flotante: el reproductor y el tamano natural que sabe el anfitrion.
    pip: Option<(u32, (u32, u32))>,
    /// El usuario pidio los controles, o quitarlos, en el menu contextual.
    pub controls: Option<bool>,
    /// Las pistas de subtitulos y si su menu esta abierto.
    pub choices: Vec<w::TrackChoice>,
    pub choosing: bool,
    /// La fila del menu que senala el teclado; sin ninguna si aun no se ha usado.
    pub highlight: Option<u8>,
    /// Ultimo movimiento del raton sobre los controles.
    pub touched: Option<Instant>,
    looping: bool,
    /// Ultimo `loop` comunicado, y a que reproductor.
    loop_sent: Option<(u32, bool)>,
    /// El anfitrion compone la imagen: la pagina no convierte ni repinta cada fotograma.
    overlay: bool,
    /// El reproductor es de un `MediaSource` de la pagina; su duracion la lleva este.
    mse: bool,
    /// `srcObject`: el numero de su `MediaSourceHandle`. Manda sobre `src` y los `<source>`.
    object: Option<u64>,
    mse_duration: i64,
    /// La misma, exacta en segundos (la de la pagina).
    mse_seconds: f64,
    /// Ya se dieron los metadatos de sus pistas (los del reproductor llegan despues y sobran).
    mse_meta: bool,
    /// Las pistas que el reproductor conoce, y cuales son de imagen.
    mse_tracks: Vec<(u32, bool)>,
    /// El navegador dijo que la respuesta del reproductor actual no es opaca: sus fotogramas
    /// no ensucian un lienzo. Se decide con la descarga, no con el `crossorigin` de ahora.
    clean: Option<bool>,
    /// Decodificado en el proceso de GPU (aviso del navegador).
    gpu: bool,
    /// Un script cambio sus pistas de texto, o alguna esta activada: hay que repasarlas.
    tracks_dirty: bool,
    tracks_watch: bool,
    /// Entradas de subtitulos que se ven ahora.
    pub cues: Vec<w::ShownCue>,
    /// Fotogramas que habia al pedir `requestVideoFrameCallback` (`None`: nadie espera).
    frame_wait: Option<u32>,
}

impl Media {
    pub fn clock(&self) -> Option<i64> {
        match &self.live {
            Some(live) => Some(live.clock()),
            None => self.control.as_ref().map(Control::clock),
        }
    }
    pub fn time(&self) -> f64 {
        self.el.current_time(self.clock())
    }
    /// Se muestra el `poster` en vez de la imagen del video.
    pub fn shows_poster(&self) -> bool {
        !self.started
    }
}

#[derive(Default)]
pub(crate) struct Medias {
    map: HashMap<NodeId, Media>,
    next: u32,
    formats: Option<Formats>,
    /// El usuario toco la pagina: ya puede sonar.
    pub activated: bool,
    orders: Vec<Order>,
    notices: Vec<(NodeId, w::MediaNotice)>,
    pip_notices: Vec<(NodeId, w::PipNotice)>,
    /// Elementos cuyo tamano natural cambio.
    resized: Vec<NodeId>,
    /// Salidas de los `AudioContext`, con numeros de reproductor de este mismo espacio.
    pub audio: crate::webaudio::Outputs,
    /// El medio que ensenan los controles del sistema y lo ultimo que se les conto (y si estaba
    /// saltando).
    panel: Option<NodeId>,
    panel_told: Option<(crate::host::MediaPanel, bool)>,
}

fn is_media(doc: &Document, n: NodeId) -> bool {
    doc.element(n).is_some_and(|e| e.is_html("audio") || e.is_html("video"))
}

/// Contenedores y codecs que traen todas las ediciones normales de Windows: vale mientras el
/// anfitrion averigua los de verdad, al arrancar.
fn assumed() -> Formats {
    Formats::new(["mp4", "mp3file", "adts", "wav", "h264", "aac", "mp3"].iter().map(|s| s.to_string()).collect())
}

impl Medias {
    pub fn new(formats: Option<Formats>) -> Medias {
        Medias { formats, ..Medias::default() }
    }

    /// Salida para un `AudioContext`: un numero de reproductor nuevo.
    pub fn audio_open(&mut self, rate: f32, channels: u32) -> Option<u32> {
        let player = self.next.wrapping_add(1).max(1);
        self.audio.open(player, rate, channels).then(|| {
            self.next = player;
            player
        })
    }

    pub fn formats(&self) -> Formats {
        self.formats.clone().unwrap_or_else(assumed)
    }

    pub fn set_formats(&mut self, f: Formats) {
        self.formats = Some(f);
    }

    pub fn get(&self, n: NodeId) -> Option<&Media> {
        self.map.get(&n)
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Algun medio retiene el `load` de la ventana (ver [`Element::delays_load`]).
    pub fn delays_load(&self) -> bool {
        self.map.values().any(|m| m.el.delays_load())
    }

    /// Algun elemento tiene un reproductor abierto (o a punto de abrirse).
    pub fn has_players(&self) -> bool {
        self.map.values().any(|m| m.player.is_some()) || !self.orders.is_empty() || !self.audio.is_empty()
    }

    /// Tamano natural del video, si ya se conoce.
    pub fn size(&self, n: NodeId) -> Option<(u32, u32)> {
        self.map.get(&n).map(|m| (m.el.width, m.el.height)).filter(|s| s.0 > 0 && s.1 > 0)
    }

    /// Tamano en pixeles del fotograma actual de un video. Con pixeles que no son cuadrados no es
    /// su tamano natural, que es el que se ve.
    pub fn frame_size(&self, n: NodeId) -> Option<(u32, u32)> {
        let shown = self.map.get(&n).and_then(|m| m.control.as_ref()).and_then(Control::frame_size);
        shown.or_else(|| self.size(n))
    }

    /// Reproductor de `n` si ya ha mostrado algun fotograma (en el anillo o, si se decodifica en
    /// la GPU, solo contado): se puede componer fuera. Antes no se abre hueco, que el anfitrion
    /// llenaria de negro: un video sin `poster` que aun no tiene imagen (o que fallo antes de
    /// tenerla) no tapa lo que hay debajo, como en Chrome.
    pub fn overlay_player(&self, n: NodeId) -> Option<u32> {
        self.map
            .get(&n)
            .filter(|m| m.frames.as_ref().is_some_and(|f| f.peek().is_some()) || m.control.as_ref().is_some_and(|c| c.frame_seq() != 0))
            .and_then(|m| m.player)
    }

    pub fn set_overlay(&mut self, n: NodeId, on: bool) {
        if let Some(m) = self.map.get_mut(&n) {
            m.overlay = on;
            if on {
                // Los fotogramas convertidos ya no hacen falta.
                (m.picture, m.seen) = (None, None);
                m.pool.clear();
            }
        }
    }

    /// Lo que dice ahora el marcado del elemento.
    fn markup(&self, doc: &Document, n: NodeId, base: &Url) -> Markup {
        let Some(e) = doc.element(n) else { return Markup::default() };
        let formats = self.formats();
        let resolve = |s: &str| {
            let s = trim(s);
            let u = (!s.is_empty()).then(|| base.join(s).ok()).flatten()?;
            // `blob:` puede ser un `MediaSource` de la pagina (se resuelve al abrir).
            (crate::view::allowed(&u) || u.scheme() == "blob").then(|| u.as_str().to_string())
        };
        let source = |c: NodeId| {
            let e = doc.element(c).filter(|e| e.is_html("source"))?;
            let mime = e.attr("type").map(|t| trim(t).to_string()).unwrap_or_default();
            let url = e.attr("src").and_then(resolve).filter(|_| formats.worth_trying(&mime));
            Some(Source { url, mime })
        };
        let object = self.map.get(&n).and_then(|m| m.object);
        Markup {
            // Con `srcObject` la fuente es el objeto: una direccion propia que solo sirve para
            // que la maquina de estados distinga uno de otro (no se pide a nadie).
            src: match object {
                Some(id) => Some(Source { url: Some(format!("blob:object/{id}")), mime: String::new() }),
                None => e.attr("src").map(|s| Source { url: resolve(s), mime: String::new() }),
            },
            sources: match object {
                Some(_) => Vec::new(),
                None => doc.children(n).filter_map(source).take(rsm_media::element::MAX_SOURCES).collect(),
            },
            autoplay: e.attr("autoplay").is_some(),
            looping: e.attr("loop").is_some(),
            preload_none: e.attr("preload").is_some_and(|p| trim(p).eq_ignore_ascii_case("none")),
        }
    }

    /// Estado del elemento, creandolo si hace falta.
    fn entry(&mut self, doc: &Document, n: NodeId) -> Option<&mut Media> {
        if !is_media(doc, n) {
            return None;
        }
        if !self.map.contains_key(&n) && self.map.len() >= MAX_MEDIA {
            return None;
        }
        let m = self.map.entry(n).or_insert_with(|| Media {
            el: Element::new(doc.attr(n, "muted").is_some()),
            live: None,
            player: None,
            control: None,
            frames: None,
            seen: None,
            picture: None,
            pool: Vec::new(),
            started: false,
            pip: None,
            controls: None,
            choices: Vec::new(),
            choosing: false,
            highlight: None,
            connected: false,
            watched: true,
            touched: None,
            looping: false,
            loop_sent: None,
            overlay: false,
            mse: false,
            object: None,
            mse_duration: -1,
            mse_seconds: f64::INFINITY,
            mse_meta: false,
            mse_tracks: Vec::new(),
            tracks_dirty: false,
            tracks_watch: false,
            cues: Vec::new(),
            frame_wait: None,
            clean: None,
            gpu: false,
        });
        Some(m)
    }

    /// Aplica `f` al estado del elemento y reparte lo que salga.
    fn with<R>(&mut self, doc: &Document, n: NodeId, base: &Url, f: impl FnOnce(&mut Element, &Markup, bool, Option<i64>) -> R) -> Option<R> {
        let markup = self.markup(doc, n, base);
        let activated = self.activated;
        let m = self.entry(doc, n)?;
        m.looping = markup.looping;
        let clock = m.clock();
        let r = f(&mut m.el, &markup, activated, clock);
        self.collect(doc, n);
        Some(r)
    }

    /// Traduce lo que pidio la maquina de estados.
    fn collect(&mut self, doc: &Document, n: NodeId) {
        let Some(m) = self.map.get_mut(&n) else { return };
        for o in m.el.take() {
            match o {
                Out::Fire(name) => {
                    if matches!(name, "play" | "seeking") {
                        m.started = true;
                    }
                    if matches!(name, "resize" | "emptied") {
                        self.resized.push(n);
                    }
                    self.notices.push((n, w::MediaNotice::Fire(name)));
                }
                Out::SourceError(i) => {
                    let source = doc.children(n).filter(|c| doc.element(*c).is_some_and(|e| e.is_html("source"))).nth(i);
                    if let Some(s) = source {
                        self.notices.push((s, w::MediaNotice::Fire("error")));
                    }
                }
                Out::Resolve(p) => self.notices.push((n, w::MediaNotice::Resolve(p))),
                Out::Reject(p, why) => self.notices.push((n, w::MediaNotice::Reject(p, why.name(), why.message()))),
                Out::Open { url, mime } => {
                    self.next = self.next.wrapping_add(1).max(1);
                    let cors = match doc.attr(n, "crossorigin").map(|c| trim(c).to_ascii_lowercase()) {
                        None => MediaCors::None,
                        Some(c) if c == "use-credentials" => MediaCors::UseCredentials,
                        Some(_) => MediaCors::Anonymous,
                    };
                    m.player = Some(self.next);
                    m.live = m.live.as_ref().map(|_| live::Live::default());
                    m.clean = None;
                    m.gpu = false;
                    (m.control, m.frames, m.seen, m.picture) = (None, None, None, None);
                    // Un `play()` del mismo script llega antes de que se abra: sigue contando.
                    (m.started, m.watched) = (!m.el.paused, true);
                    m.pool.clear();
                    (m.mse, m.mse_duration, m.mse_seconds, m.mse_meta) = (false, -1, f64::INFINITY, false);
                    m.mse_tracks.clear();
                    self.orders.push(Order::Open { player: self.next, node: n, url, cors, mime, object: m.object });
                }
                Out::Close => {
                    if let Some(p) = m.player.take() {
                        self.orders.push(Order::Close(p, n));
                    }
                    (m.control, m.frames) = (None, None);
                }
                Out::Command(c) => {
                    if let Some(p) = m.player {
                        self.orders.push(Order::Command(p, c));
                    }
                }
            }
        }
    }

    /// Un `<audio>`, `<video>` o `<source>` aparecio en el documento o cambio.
    pub fn added(&mut self, doc: &Document, n: NodeId, base: &Url) {
        let target = if is_media(doc, n) { Some(n) } else { doc.get(n).and_then(|x| x.parent()).filter(|p| is_media(doc, *p)) };
        if let Some(t) = target {
            self.with(doc, t, base, |e, m, _, _| e.sources_changed(m));
        }
    }

    /// Datos o cambios del `MediaSource` adjunto a `n`.
    pub fn media_source(&mut self, doc: &Document, n: NodeId, base: &Url, r: w::MseRequest) {
        let Some(m) = self.map.get_mut(&n).filter(|m| m.mse) else { return };
        let Some(player) = m.player else { return };
        match r {
            w::MseRequest::Duration(d) => {
                let t = if d.is_finite() { rsm_media::to_ticks(d) } else { -1 };
                (m.mse_duration, m.mse_seconds) = (t, d);
                self.with(doc, n, base, |e, mk, activated, clock| e.update(Update::Duration(d), mk, activated, clock));
            }
            w::MseRequest::Buffered(ranges) => {
                let ranges = ranges.iter().map(|r| (rsm_media::to_ticks(r.0), rsm_media::to_ticks(r.1))).collect();
                self.with(doc, n, base, |e, mk, activated, clock| e.update(Update::Buffered { ranges, done: false }, mk, activated, clock));
            }
            w::MseRequest::Gone => {
                let tracks = m.mse_tracks.clone();
                self.with(doc, n, base, |e, _, _, clock| e.abandon(clock));
                // El elemento sigue con su fuente: lo que era suyo lo suelta la siguiente carga.
                // Sin imagen, el reproductor se cierra ya; con ella se queda, para que se siga
                // viendo la ultima, pero sin las muestras.
                if tracks.iter().any(|t| t.1) {
                    for &(track, _) in &tracks {
                        self.orders.push(Order::Mse(player, w::MseRequest::Remove { track, start: i64::MIN, end: i64::MAX }));
                    }
                } else {
                    self.orders.push(Order::Release(player));
                }
            }
            w::MseRequest::Error(code, message) => {
                self.with(doc, n, base, |e, mk, activated, clock| e.update(Update::Error { code, message }, mk, activated, clock));
            }
            w::MseRequest::Tracks(tracks) => {
                // HAVE_METADATA en cuanto todos los `SourceBuffer` tienen pistas, sin esperar al
                // reproductor: como en Chrome, la pagina ve la duracion al acabar de anadir.
                let first = !std::mem::replace(&mut m.mse_meta, true);
                let video = tracks.iter().find(|t| t.video).map(|t| rsm_media::natural_size(t.a, t.b, t.par));
                let has_audio = tracks.iter().any(|t| !t.video);
                for t in &tracks {
                    if !m.mse_tracks.iter().any(|x| x.0 == t.id) {
                        m.mse_tracks.push((t.id, t.video));
                    }
                }
                let (duration, exact) = (m.mse_duration, m.mse_seconds);
                self.orders.push(Order::Mse(player, w::MseRequest::Tracks(tracks)));
                if first {
                    let (width, height) = video.unwrap_or((0, 0));
                    let u = Update::Metadata { duration, width, height, has_audio, has_video: video.is_some(), seekable: true };
                    self.with(doc, n, base, |e, mk, activated, clock| {
                        e.update(u, mk, activated, clock);
                        // La duracion exacta de la pagina, sin el redondeo de los metadatos.
                        e.update(Update::Duration(exact), mk, activated, clock);
                    });
                }
            }
            other => self.orders.push(Order::Mse(player, other)),
        }
    }

    /// Orden de un script. `false` si el valor no se admite.
    pub fn action(&mut self, doc: &Document, n: NodeId, base: &Url, a: w::MediaAction) -> bool {
        // El numero de un flujo no se usa: cualquiera distingue su fuente de "no hay objeto".
        let object = match a {
            w::MediaAction::Object(object) => Some((object, None)),
            w::MediaAction::Stream => Some((Some(0), Some(live::Live::default()))),
            _ => None,
        };
        if let Some((object, live)) = object {
            let Some(m) = self.entry(doc, n) else { return false };
            m.el.stream = live.is_some();
            (m.object, m.live) = (object, live);
        }
        self.with(doc, n, base, |e, _, activated, clock| {
            match a {
                // El objeto ya se anoto antes de leer el marcado.
                w::MediaAction::Load | w::MediaAction::Object(_) | w::MediaAction::Stream => e.load(clock),
                w::MediaAction::Source => e.source_changed(clock),
                w::MediaAction::Play { promise } => e.play(Some(promise), activated, clock),
                w::MediaAction::Pause => e.pause(clock),
                w::MediaAction::Seek(t) => e.seek(t, clock),
                w::MediaAction::Rate(r) => return e.set_rate(r, clock),
                w::MediaAction::DefaultRate(r) => return e.set_default_rate(r),
                w::MediaAction::Volume(v) => e.set_volume(v, e.muted, activated, clock),
                w::MediaAction::Muted(v) => e.set_volume(e.volume, v, activated, clock),
                w::MediaAction::PreservesPitch(on) => e.set_preserves_pitch(on),
            }
            true
        })
        .unwrap_or(true)
    }

    /// Orden del usuario a traves de los controles: siempre cuenta como gesto.
    pub fn user(&mut self, doc: &Document, n: NodeId, base: &Url, f: impl FnOnce(&mut Element, &Markup, Option<i64>)) {
        self.activated = true;
        self.with(doc, n, base, |e, m, _, clock| f(e, m, clock));
    }

    /// Abre o cierra (sin `open`, al reves) el menu de subtitulos de `n`; `true` si cambio.
    pub fn choosing(&mut self, n: NodeId, open: Option<bool>) -> bool {
        self.map.get_mut(&n).is_some_and(|m| {
            let was = m.choosing;
            m.choosing = open.unwrap_or(!was);
            if was != m.choosing {
                m.highlight = None;
            }
            was != m.choosing
        })
    }

    /// Senala la fila `row` del menu de subtitulos de `n`.
    pub fn highlight(&mut self, n: NodeId, row: u8) {
        if let Some(m) = self.map.get_mut(&n) {
            m.highlight = Some(row);
        }
    }

    /// Cierra los menus de subtitulos abiertos, salvo el de `except`; `true` si habia alguno.
    pub fn close_menus(&mut self, except: Option<NodeId>) -> bool {
        let mut any = false;
        for (&n, m) in &mut self.map {
            if Some(n) != except {
                any |= std::mem::take(&mut m.choosing);
            }
        }
        any
    }

    pub fn touch(&mut self, n: NodeId, at: Option<Instant>) -> bool {
        self.map.get_mut(&n).is_some_and(|m| std::mem::replace(&mut m.touched, at).is_none() == at.is_some())
    }

    pub fn state(&self, n: NodeId) -> Option<w::MediaState> {
        let m = self.map.get(&n)?;
        let e = &m.el;
        let (decoded_frames, dropped_frames) = m.control.as_ref().map_or((0, 0), Control::video_frames);
        Some(w::MediaState {
            paused: e.paused,
            ended: e.ended,
            seeking: e.seeking,
            muted: e.muted,
            network: e.network as u8,
            ready: e.ready,
            current_time: m.time(),
            duration: e.duration,
            volume: e.volume,
            rate: e.rate,
            default_rate: e.default_rate,
            varies_pitch: e.varies_pitch,
            current_src: e.current_src.clone(),
            error: e.error.clone(),
            width: e.width,
            height: e.height,
            decoded_frames,
            dropped_frames,
        })
    }

    pub fn ranges(&self, n: NodeId, kind: w::MediaRanges) -> Vec<(f64, f64)> {
        let Some(m) = self.map.get(&n) else { return Vec::new() };
        match kind {
            w::MediaRanges::Buffered => m.el.buffered.iter().collect(),
            w::MediaRanges::Played => m.el.played(m.clock()).iter().collect(),
            w::MediaRanges::Seekable => m.el.seekable().iter().collect(),
        }
    }

    /// Los fotogramas del reproductor actual se pueden leer desde la pagina: el navegador
    /// informo de que su respuesta no quedo opaca.
    pub fn origin_clean(&self, n: NodeId) -> bool {
        self.map.get(&n).is_some_and(|m| m.player.is_some() && m.clean == Some(true))
    }

    /// Tiene fotograma actual (`HAVE_CURRENT_DATA` o mas) y no es del mismo origen (o aun no se
    /// sabe): dibujarlo contamina el lienzo aunque el renderer no tenga ahora sus pixeles.
    pub fn tainted(&self, n: NodeId) -> bool {
        self.map.get(&n).is_some_and(|m| m.player.is_some() && m.el.ready >= 2 && m.clean != Some(true))
    }

    /// Reproductor cuyo fotograma esta en el proceso de GPU (no en la memoria compartida).
    pub fn gpu_player(&self, n: NodeId) -> Option<u32> {
        self.map.get(&n).filter(|m| m.gpu).and_then(|m| m.player)
    }

    /// Imagen actual del video para un hueco de ese ancho en pixeles.
    pub fn picture(&mut self, n: NodeId, width: f32) -> Option<Arc<Image>> {
        let m = self.map.get_mut(&n)?;
        let Some((reader, control)) = m.frames.as_mut().zip(m.control.as_ref()) else { return m.picture.clone() };
        let (seq, l) = (control.frame_seq(), reader.layout());
        if seq == 0 {
            return m.picture.clone();
        }
        let half = width * 2.0 <= l.width as f32 && l.width >= 64 && l.height >= 64;
        if m.seen == Some((seq, half)) {
            return m.picture.clone();
        }
        let (w, h) = if half { (l.width / 2, l.height / 2) } else { (l.width, l.height) };
        let stride = w as usize * 4;
        let free = m.pool.iter().position(|p| (p.width, p.height) == (w, h) && Arc::strong_count(p) == 1);
        let mut image = match free {
            Some(i) => m.pool.swap_remove(i),
            None => Image::new(w, h, vec![0; stride * h as usize])?,
        };
        let done = Image::recycle(&mut image).and_then(|out| convert(reader, half, stride, out));
        let spent = if done.is_some() {
            m.seen = Some((seq, half));
            m.picture.replace(image)
        } else {
            // Se estaba escribiendo: se intenta de nuevo en el proximo fotograma.
            Some(image)
        };
        if let Some(s) = spent.filter(|s| (s.width, s.height) == (w, h)) {
            m.pool.truncate(POOL - 1);
            m.pool.push(s);
        }
        m.picture.clone()
    }

    /// Memoria aproximada de los fotogramas.
    pub fn memory(&self) -> usize {
        self.map.values().flat_map(|m| m.pool.iter().chain(&m.picture)).map(|i| i.data.len()).sum()
    }
}

/// Convierte el fotograma publicado. `None` si no habia ninguno estable.
fn convert(reader: &mut FrameReader<Mem>, half: bool, stride: usize, out: &mut [u8]) -> Option<()> {
    let (matrix, full) = reader.peek()?;
    let conv = Converter::new(Matrix::from_code(matrix), full);
    let mut above: Vec<u8> = Vec::new();
    reader.read(|r, y, uv| {
        if !half {
            if let Some(o) = out.get_mut(r * stride..(r + 1) * stride) {
                conv.row(y, uv, o);
            }
        } else if r % 2 == 0 {
            above.clear();
            above.extend_from_slice(y);
        } else if let Some(o) = out.get_mut(r / 2 * stride..(r / 2 + 1) * stride) {
            conv.half_row(&above, y, uv, o);
        }
    })?;
    Some(())
}

impl Doc {
    /// Novedad del reproductor `player`.
    pub(crate) fn media_event(&mut self, player: u32, u: MediaUpdate) {
        let base = self.view.shared.base();
        let doc = self.dom.doc();
        let mut g = self.view.shared.media.borrow_mut();
        if g.audio.owns(player) {
            match u {
                MediaUpdate::Control(mem) => g.audio.set_control(player, mem),
                MediaUpdate::AudioRing(mem) => g.audio.set_ring(player, mem),
                _ => {}
            }
            return;
        }
        let Some(n) = g.map.iter().find(|(_, m)| m.player == Some(player)).map(|(n, _)| *n) else { return };
        match u {
            MediaUpdate::AudioRing(_) => {}
            MediaUpdate::Control(mem) => {
                if let Some(m) = g.map.get_mut(&n) {
                    m.control = Some(Control(mem as Mem)).filter(Control::valid);
                }
            }
            MediaUpdate::Frames { memory, width, height } => {
                if let Some(m) = g.map.get_mut(&n) {
                    m.frames = FrameLayout::new(width, height).and_then(|l| FrameReader::new(memory, l));
                    m.seen = None;
                }
            }
            MediaUpdate::Origin { opaque } => {
                if let Some(m) = g.map.get_mut(&n) {
                    // Una vez opaca no vuelve a estar limpia con el mismo reproductor.
                    m.clean = Some(!opaque && m.clean.is_none_or(|c| c));
                }
            }
            MediaUpdate::Decoder { gpu } => {
                if let Some(m) = g.map.get_mut(&n) {
                    m.gpu = gpu;
                }
            }
            MediaUpdate::State(mut s) => {
                // La duracion de un `MediaSource` la decide la pagina, no el reproductor.
                if let (Update::Metadata { duration, seekable, .. }, Some(m)) = (&mut s, g.map.get(&n))
                    && m.mse
                {
                    if m.mse_meta {
                        return;
                    }
                    (*duration, *seekable) = (m.mse_duration, true);
                }
                if doc.get(n).is_some() {
                    g.with(doc, n, &base, |e, m, activated, clock| e.update(s, m, activated, clock));
                }
            }
        }
        drop(g);
        self.view.canvas.stale = true;
    }

    /// Paso periodico: visibilidad, avisos de tiempo y fotogramas nuevos. Devuelve cuando hace
    /// falta el siguiente.
    pub(crate) fn media_tick(&mut self, host: &mut dyn Host, now: Instant) -> Option<Instant> {
        if self.view.shared.media.borrow().is_empty() {
            return None;
        }
        let base = self.view.shared.base();
        let nodes: Vec<NodeId> = self.view.shared.media.borrow().map.keys().copied().collect();
        let (vw, vh) = self.view.env.css_size();
        let shown = self.view.env.visible;
        let mut next: Option<Instant> = None;
        let mut redraw = false;
        for n in nodes {
            let doc = self.dom.doc();
            let mut g = self.view.shared.media.borrow_mut();
            if doc.get(n).is_none() {
                // El nodo ya no existe.
                let m = g.map.remove(&n);
                if let Some((p, _)) = m.as_ref().and_then(|m| m.pip) {
                    g.orders.push(Order::Pip(p, crate::host::PictureInPictureAsk::Exit, (0, 0)));
                }
                if let Some(p) = m.and_then(|m| m.player) {
                    g.orders.push(Order::Close(p, n));
                }
                continue;
            }
            let connected = doc.is_connected(n);
            let full = self.view.fullscreen_element() == Some(n);
            let near = full
                || self
                    .view
                    .layout
                    .bounding_client_rect(n)
                    .is_some_and(|r| r.w > 0.0 && r.h > 0.0 && r.x < vw + MARGIN && r.right() > -MARGIN && r.y < vh + MARGIN && r.bottom() > -MARGIN);
            let Some(m) = g.map.get_mut(&n) else { continue };
            let gone = std::mem::replace(&mut m.connected, connected) && !connected;
            let clock = m.clock();
            // Un `<audio>` no muestra la imagen aunque su archivo la tenga.
            let video = doc.element(n).is_some_and(|e| e.is_html("video"));
            // Quien pide cada fotograma (`requestVideoFrameCallback`) lo usa aunque no se vea.
            let wanted = near || m.frame_wait.is_some();
            // En la ventana flotante se ve aunque la pagina no.
            let floating = m.pip.is_some();
            let watched = floating || (shown && connected && wanted && video);
            if m.el.has_video {
                // Fuera del documento no hay donde verlo, pero la pagina puede estar usandolo.
                let idle = video && !floating && m.el.silent() && (!shown || (connected && !wanted));
                m.el.set_suspended(idle, clock);
                if watched != m.watched && m.player.is_some() {
                    m.watched = watched;
                    if let Some(p) = m.player {
                        g.orders.push(Order::Command(p, Command::Visible(watched)));
                    }
                }
            }
            let Some(m) = g.map.get_mut(&n) else { continue };
            // `loop` lo aplica el reproductor: asi un script ocupado no detiene el bucle.
            let looping = doc.element(n).is_some_and(|e| e.attr("loop").is_some());
            if let Some(p) = m.player
                && m.loop_sent != Some((p, looping))
            {
                m.loop_sent = Some((p, looping));
                g.orders.push(Order::Command(p, Command::Loop(looping)));
            }
            let Some(m) = g.map.get_mut(&n) else { continue };
            if let Some(t) = m.el.tick(now) {
                next = Some(next.map_or(t, |x| x.min(t)));
            }
            if shown && watched && m.el.has_video && !m.overlay {
                let seq = m.control.as_ref().map_or(0, Control::frame_seq);
                if seq != 0 && m.gpu && m.seen.map(|s| s.0) != Some(seq) {
                    // En la GPU no hay anillo ni nada que convertir: basta repintar una vez para
                    // abrir el hueco donde el navegador lo compone (sin esto, un video parado sin
                    // `poster` se quedaba sin su primer fotograma).
                    m.seen = Some((seq, false));
                    redraw = true;
                }
                redraw |= seq != 0 && m.frames.is_some() && m.seen.map(|s| s.0) != Some(seq);
                if m.el.advancing() {
                    // Al ritmo del monitor: es quien marca cuando se puede mostrar otro.
                    host.request_frame();
                }
            }
            if let Some(base) = m.frame_wait
                && (m.el.advancing() || m.control.as_ref().map_or(0, Control::frame_seq) != base)
            {
                host.request_frame();
            }
            if shown && near && crate::mediaui::has_controls(doc, n, full, m.controls) {
                // La barra de progreso y la ocultacion de los controles.
                if m.el.advancing() {
                    let t = now + Duration::from_millis(250);
                    next = Some(next.map_or(t, |x| x.min(t)));
                    redraw |= !m.el.has_video;
                }
                if let Some(t) = m.touched.map(|t| t + CONTROLS_IDLE) {
                    if t <= now {
                        m.touched = None;
                        redraw = true;
                    } else {
                        next = Some(next.map_or(t, |x| x.min(t)));
                    }
                }
            }
            // En la ventana flotante sigue sonando fuera del documento (como en Chrome).
            if gone && !floating {
                g.with(doc, n, &base, |e, _, _, clock| e.pause(clock));
            } else {
                g.collect(doc, n);
            }
            g.pip_follow(n, doc.element(n).is_some_and(|e| e.attr("disablepictureinpicture").is_some()));
        }
        if redraw {
            self.view.canvas.stale = true;
        }
        self.live_ended();
        let cue = self.text_tracks(now);
        next.into_iter().chain(cue).min()
    }

    /// Entrega las ordenes al anfitrion y los avisos a los scripts. `true` si hubo avisos.
    pub(crate) fn media_flush(&mut self, host: &mut dyn Host) -> bool {
        // Los scripts de esta vuelta ya acabaron: es el "estado estable" de la seleccion de recurso.
        let waiting: Vec<NodeId> = self.view.shared.media.borrow().map.iter().filter(|(_, m)| m.el.awaits_stable()).map(|(n, _)| *n).collect();
        if !waiting.is_empty() {
            let base = self.view.shared.base();
            let doc = self.dom.doc();
            let mut g = self.view.shared.media.borrow_mut();
            for n in waiting {
                g.with(doc, n, &base, |e, m, _, _| e.stable(m));
            }
        }
        let (orders, notices, resized, audio, pip) = {
            let mut g = self.view.shared.media.borrow_mut();
            let pip = std::mem::take(&mut g.pip_notices);
            (std::mem::take(&mut g.orders), std::mem::take(&mut g.notices), std::mem::take(&mut g.resized), std::mem::take(&mut g.audio.orders), pip)
        };
        for o in audio {
            use crate::webaudio::AudioOrder as A;
            match o {
                A::Open { player, rate } => host.audio_open(player, rate),
                A::Play(p, on) => host.media_command(p, if on { Command::Play } else { Command::Pause { at: None } }),
                A::Close(p) => host.media_close(p),
            }
        }
        for o in orders {
            match o {
                Order::Open { player, node, .. } if self.is_live(node) => self.live_open(player, node),
                Order::Open { player, node, object: Some(object), .. } => {
                    // El `MediaSource` de un worker: no es una direccion que la CSP juzgue.
                    if self.dom.scripted() && self.js(|w| w.media_object_attach(object, node)).unwrap_or(false) {
                        if let Some(m) = self.view.shared.media.borrow_mut().map.get_mut(&node) {
                            m.mse = true;
                        }
                        host.media_open_mse(player);
                    } else {
                        let error = Update::Error { code: 4, message: "The MediaSourceHandle cannot be attached.".into() };
                        self.media_event(player, MediaUpdate::State(error));
                    }
                }
                Order::Open { player, node, url, cors, mime, object: None } => {
                    // `media-src`, tambien de un `MediaSource`: lo negado falla como una fuente
                    // que no se puede usar.
                    let Some(lists) = self.media_csp(host, &url) else {
                        let error = Update::Error { code: 4, message: "Content Security Policy (media-src)".into() };
                        self.media_event(player, MediaUpdate::State(error));
                        continue;
                    };
                    // Una URL `blob:` puede ser de un `MediaSource` de la pagina: no hay red.
                    let mse = url.starts_with("blob:") && self.dom.scripted() && self.js(|w| w.media_source_attach(&url, node)).unwrap_or(false);
                    if mse {
                        if let Some(m) = self.view.shared.media.borrow_mut().map.get_mut(&node) {
                            m.mse = true;
                        }
                        host.media_open_mse(player);
                    } else {
                        host.media_open_csp(player, &url, cors, &mime, lists);
                    }
                }
                Order::Command(p, c) => match self.live_node(p) {
                    Some(node) => self.live_command(node, c),
                    None => host.media_command(p, c),
                },
                Order::Close(p, node) => {
                    host.media_close(p);
                    if self.dom.scripted() {
                        self.js(|w| w.media_source_detach(node));
                        self.js(|w| w.media_stream(node, w::StreamPlayback::Close));
                    }
                }
                Order::Release(p) => host.media_close(p),
                Order::Mse(p, r) => host.media_source(p, r),
                Order::Pip(p, ask, (width, height)) => host.picture_in_picture(p, ask, width, height),
            }
        }
        for n in resized {
            let doc = self.dom.doc();
            if doc.is_connected(n) {
                self.view.content_resized(doc, n);
            }
        }
        // Pistas de texto cambiadas desde un script: el siguiente paso las repasa.
        let tracks = self.view.shared.media.borrow().map.values().any(|m| m.tracks_dirty);
        if !self.dom.scripted() {
            // Sin scripts solo queda el estilo de lo que salio de la ventana flotante.
            if pip.iter().any(|(_, x)| matches!(x, w::PipNotice::Left)) {
                self.view.set_picture_in_picture(self.dom.doc(), None);
            }
            return false;
        }
        if notices.is_empty() && pip.is_empty() {
            self.media_hold();
            return tracks;
        }
        for (n, x) in notices {
            if self.dom.doc().get(n).is_some() {
                self.js(move |w| w.media_notice(n, x));
            }
        }
        for (n, x) in pip {
            if self.dom.doc().get(n).is_some() {
                self.js(move |w| w.picture_in_picture_notice(n, x));
            }
        }
        self.media_hold();
        true
    }

    /// Dice a la pagina que elementos no puede recoger todavia; los demas los suelta.
    fn media_hold(&mut self) {
        let doc = self.dom.doc();
        let busy: Vec<NodeId> = {
            let g = self.view.shared.media.borrow();
            if g.map.is_empty() {
                return;
            }
            let busy = |m: &Media| m.pip.is_some() || m.el.has_pending_activity(m.mse);
            g.map.iter().filter(|(n, m)| is_media(doc, **n) && busy(m)).map(|(n, _)| *n).collect()
        };
        self.js(move |w| w.hold_media(&busy));
    }

    /// Pausa todo lo que suena o se reproduce.
    pub(crate) fn media_pause(&mut self) {
        let base = self.view.shared.base();
        let nodes: Vec<NodeId> = self.view.shared.media.borrow().map.iter().filter(|(_, m)| !m.el.paused).map(|(n, _)| *n).collect();
        for n in nodes {
            self.view.shared.media.borrow_mut().action(self.dom.doc(), n, &base, w::MediaAction::Pause);
        }
    }

    /// Cierra todos los reproductores (el documento se va).
    pub(crate) fn media_close(&mut self, host: &mut dyn Host) {
        let mut g = self.view.shared.media.borrow_mut();
        for p in g.map.drain().filter_map(|(_, m)| m.player) {
            host.media_close(p);
        }
        for p in g.audio.close_all() {
            host.media_close(p);
        }
        g.orders.clear();
        g.notices.clear();
        g.pip_notices.clear();
    }
}

/// Un elemento sin fuentes ni datos no tiene nada que controlar.
pub(crate) fn playable(e: &Element) -> bool {
    e.error.is_none() && !matches!(e.network, Network::Empty | Network::NoSource)
}
