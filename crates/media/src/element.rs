//! Maquina de estados de `HTMLMediaElement`, sin DOM, scripts ni reproductor.
//!
//! Quien la usa le pasa lo que hace la pagina ([`Element::play`], [`Element::load`]...) y lo
//! que cuenta el reproductor ([`Element::update`]), y despues saca por orden lo que hay que
//! hacer ([`Element::take`]): avisos para los scripts (cada uno es una tarea del elemento),
//! promesas de `play()` que se resuelven o rechazan, y ordenes para el reproductor.
//!
//! Politica de reproduccion automatica, como la de Chrome: sin un gesto del usuario en la
//! pagina solo se reproduce en silencio (elemento en silencio, volumen cero o medio sin audio).

use crate::ranges::TimeRanges;
use crate::{to_seconds, to_ticks};
use std::time::{Duration, Instant};

/// Cada cuanto se avisa con `timeupdate` y `progress`.
const TIME_UPDATE: Duration = Duration::from_millis(250);
const PROGRESS: Duration = Duration::from_millis(350);
/// Sin noticias del reproductor este tiempo mientras aun no hay un fotograma, `stalled` (Chrome).
const STALL: Duration = Duration::from_secs(3);
/// Fuentes `<source>` que se prueban como maximo.
pub const MAX_SOURCES: usize = 64;
/// Promesas de `play()` pendientes; al pasar de aqui se rechazan las mas antiguas.
const MAX_PROMISES: usize = 1024;
/// 100 us en [`TICKS`](crate::TICKS): la rejilla de `currentTime` mientras el reloj anda.
const CLOCK_GRID: i64 = 1_000;
/// Velocidades admitidas (fuera de ellas `playbackRate` lanza `NotSupportedError`).
pub const RATES: std::ops::RangeInclusive<f64> = 0.0625..=16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Network {
    Empty = 0,
    Idle = 1,
    Loading = 2,
    NoSource = 3,
}

/// Motivo del rechazo de una promesa de `play()`: el nombre del `DOMException`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Abort,
    NotAllowed,
    NotSupported,
}

impl Refusal {
    pub fn name(self) -> &'static str {
        match self {
            Refusal::Abort => "AbortError",
            Refusal::NotAllowed => "NotAllowedError",
            Refusal::NotSupported => "NotSupportedError",
        }
    }
    pub fn message(self) -> &'static str {
        match self {
            Refusal::Abort => "The play() request was interrupted.",
            Refusal::NotAllowed => "play() failed because the user didn't interact with the document first.",
            Refusal::NotSupported => "The element has no supported sources.",
        }
    }
}

/// Una fuente candidata, ya resuelta. `url` es `None` si no se puede cargar.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub url: Option<String>,
    pub mime: String,
}

/// Lo que dice el marcado del elemento en este momento.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Markup {
    /// Atributo `src`, si lo hay (su URL es `None` si no es valida).
    pub src: Option<Source>,
    /// Hijos `<source>`, en orden.
    pub sources: Vec<Source>,
    pub autoplay: bool,
    pub looping: bool,
    pub preload_none: bool,
}

/// Orden para el reproductor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    Play,
    /// `at`: posicion (ticks) que vio la pagina al parar, si la paro ella (`pause()`). La orden
    /// tarda en llegar y el reloj avanza algo mas: el reproductor vuelve a esa posicion, para que
    /// la imagen parada sea la de `currentTime`.
    Pause {
        at: Option<i64>,
    },
    Seek {
        ticks: i64,
        seq: u32,
    },
    Rate(f64),
    Volume(f64, bool),
    /// Si la imagen se ve.
    Visible(bool),
    /// Atributo `loop` (el reproductor vuelve solo al principio y avisa con [`Update::Looped`]).
    Loop(bool),
    /// `preservesPitch` (encendido al abrir el reproductor).
    PreservesPitch(bool),
}

/// Novedad del reproductor.
#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    /// `duration` < 0: desconocida. Tiempos en unidades de 100 ns.
    Metadata {
        duration: i64,
        width: u32,
        height: u32,
        has_audio: bool,
        has_video: bool,
        seekable: bool,
    },
    Ready(u8),
    /// El fotograma que se muestra es de otro tamano: el tamano natural cambia.
    Resize {
        width: u32,
        height: u32,
    },
    /// Solo cambia la duracion (`MediaSource.duration`), en segundos y exacta (la pagina ve el
    /// mismo `double`); infinita o NaN: desconocida.
    Duration(f64),
    Buffered {
        ranges: Vec<(i64, i64)>,
        done: bool,
    },
    Seeked {
        seq: u32,
        ticks: i64,
    },
    Ended,
    /// El reproductor llego al final con `loop` y ya volvio al principio por su cuenta.
    Looped,
    /// Codigo de `MediaError` (2 red, 3 decodificacion, 4 fuente no admitida).
    Error {
        code: u8,
        message: String,
    },
}

/// Lo que hay que hacer, en orden.
#[derive(Clone, Debug, PartialEq)]
pub enum Out {
    Fire(&'static str),
    /// `error` en el hijo `<source>` numero `0` (posicion en [`Markup::sources`]).
    SourceError(usize),
    Resolve(Vec<u32>),
    Reject(Vec<u32>, Refusal),
    /// Sustituye al reproductor por otro para esta URL.
    Open {
        url: String,
        mime: String,
    },
    Close,
    Command(Command),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Select {
    /// No hay seleccion en curso.
    None,
    Attribute,
    /// Probando el hijo con esta posicion.
    Child(usize),
    /// Se agotaron los hijos: se espera a que aparezca otro.
    Waiting(usize),
}

/// Estado de un `<audio>` o `<video>`.
#[derive(Debug)]
pub struct Element {
    pub network: Network,
    pub ready: u8,
    pub paused: bool,
    pub seeking: bool,
    pub ended: bool,
    pub current_src: String,
    pub error: Option<(u8, String)>,
    /// Segundos; `NaN` si no se conoce e infinito si no esta acotada.
    pub duration: f64,
    pub default_rate: f64,
    pub rate: f64,
    pub volume: f64,
    pub muted: bool,
    /// `preservesPitch` esta apagado: el tono cambia con la velocidad.
    pub varies_pitch: bool,
    pub width: u32,
    pub height: u32,
    pub has_audio: bool,
    pub has_video: bool,
    pub buffered: TimeRanges,
    seekable: bool,
    played: TimeRanges,
    select: Select,
    /// Lo que suena es un `MediaStream`: no hay a donde saltar.
    pub stream: bool,
    /// Hay reproductor abierto.
    open: bool,
    /// La carga la pidio `load()`.
    explicit: bool,
    /// Con `preload="none"`, la URL que espera a `play()`.
    deferred: Option<(String, String)>,
    /// Con `preload="none"`, la espera empieza en la parte asincrona de la seleccion de recurso
    /// (tras "esperar un estado estable", al acabar el script): hasta [`Element::stable`] la red
    /// sigue en `NETWORK_NO_SOURCE` y un `load()` en la misma tarea no lanza `abort`.
    idle_soon: bool,
    /// Queda elegir el recurso al alcanzar un estado estable.
    selecting: bool,
    can_autoplay: bool,
    /// Empezo solo, en silencio y sin gesto: al activar el sonido se para.
    by_itself: bool,
    /// La reproduccion esta detenida porque nadie la ve ni la oye.
    suspended: bool,
    running: bool,
    /// Los datos desaparecieron (ver [`Self::abandon`]): el reloj se queda quieto.
    abandoned: bool,
    first_frame: bool,
    /// Lo ultimo que conto el reproductor durante un salto: la pagina lo ve con `seeked`.
    seek_ready: u8,
    position: f64,
    /// Posicion pedida antes de conocer la duracion.
    start: Option<f64>,
    seq: u32,
    segment: f64,
    promises: Vec<u32>,
    last_time: Option<Instant>,
    last_progress: Option<Instant>,
    progressed: bool,
    /// Cuando se oyo por ultima vez al reproductor, para `stalled`.
    heard: Option<Instant>,
    stalled: bool,
    out: Vec<Out>,
}

impl Default for Element {
    fn default() -> Self {
        Element {
            network: Network::Empty,
            ready: 0,
            paused: true,
            seeking: false,
            ended: false,
            current_src: String::new(),
            error: None,
            duration: f64::NAN,
            default_rate: 1.0,
            rate: 1.0,
            volume: 1.0,
            muted: false,
            varies_pitch: false,
            width: 0,
            height: 0,
            has_audio: false,
            has_video: false,
            buffered: TimeRanges::new(),
            seekable: false,
            played: TimeRanges::new(),
            select: Select::None,
            stream: false,
            open: false,
            explicit: false,
            deferred: None,
            idle_soon: false,
            selecting: false,
            can_autoplay: true,
            by_itself: false,
            suspended: false,
            running: false,
            abandoned: false,
            first_frame: false,
            seek_ready: 0,
            position: 0.0,
            start: None,
            seq: 0,
            segment: 0.0,
            promises: Vec::new(),
            last_time: None,
            last_progress: None,
            progressed: false,
            heard: None,
            stalled: false,
            out: Vec::new(),
        }
    }
}

impl Element {
    /// Elemento nuevo; `muted` es el atributo del mismo nombre al crearse.
    pub fn new(muted: bool) -> Element {
        Element { muted, ..Element::default() }
    }

    /// Lo pendiente, en orden.
    pub fn take(&mut self) -> Vec<Out> {
        std::mem::take(&mut self.out)
    }

    pub fn has_output(&self) -> bool {
        !self.out.is_empty()
    }

    fn fire(&mut self, name: &'static str) {
        self.out.push(Out::Fire(name));
    }

    fn command(&mut self, c: Command) {
        if self.open {
            self.out.push(Out::Command(c));
        }
    }

    fn reject(&mut self, why: Refusal) {
        if !self.promises.is_empty() {
            let p = std::mem::take(&mut self.promises);
            self.out.push(Out::Reject(p, why));
        }
    }

    fn resolve(&mut self) {
        if !self.promises.is_empty() {
            let p = std::mem::take(&mut self.promises);
            self.out.push(Out::Resolve(p));
        }
    }

    /// No suena: en silencio, a volumen cero o sin pista de audio.
    pub fn silent(&self) -> bool {
        self.muted || self.volume == 0.0 || (self.ready >= 1 && !self.has_audio)
    }

    /// `currentTime`: `clock` es el reloj del reproductor, si lo hay.
    pub fn current_time(&self, clock: Option<i64>) -> f64 {
        if let Some(s) = self.start {
            return s;
        }
        match clock {
            // Parado manda la posicion anotada al parar: la orden tarda en llegar al reproductor
            // y su reloj avanza un poco mas.
            Some(c) if self.running && !self.seeking && self.ready >= 1 && !self.ended => {
                // El reloj del reproductor acumula el del sistema a 100 ns: se da de 100 en
                // 100 us, como `performance.now()`. Llegado al final, el final justo.
                let exact = self.clamp(to_seconds(c));
                if exact >= self.duration {
                    return exact;
                }
                // Sin bajar de la posicion anotada: recien saltado se lee lo que se escribio.
                self.clamp(to_seconds(c - c.rem_euclid(CLOCK_GRID))).max(self.position.min(exact))
            }
            _ => self.position,
        }
    }

    fn clamp(&self, t: f64) -> f64 {
        let end = if self.duration.is_finite() { self.duration } else { f64::MAX };
        t.clamp(0.0, end)
    }

    pub fn seekable(&self) -> TimeRanges {
        if self.ready >= 1 && self.seekable && self.duration.is_finite() { TimeRanges::from_pairs([(0.0, self.duration)]) } else { TimeRanges::new() }
    }

    pub fn played(&self, clock: Option<i64>) -> TimeRanges {
        let mut p = self.played.clone();
        let now = self.current_time(clock);
        if self.running && now > self.segment {
            p.add(self.segment, now);
        }
        p
    }

    /// Reproduciendo y con datos: el reloj avanza.
    pub fn advancing(&self) -> bool {
        self.running && self.ready >= 3 && !self.seeking
    }

    /// Da la orden de avanzar o parar segun el estado.
    fn sync(&mut self) {
        self.sync_at(None);
    }

    /// Como [`Self::sync`]; `at`, la posicion fijada por una pausa de la pagina.
    fn sync_at(&mut self, at: Option<i64>) {
        let run = self.open && !self.paused && !self.ended && !self.suspended && !self.abandoned && self.error.is_none() && self.rate > 0.0;
        if run != self.running {
            self.running = run;
            self.command(if run { Command::Play } else { Command::Pause { at } });
        }
    }

    // --- Carga ---

    /// `load()` de la pagina: carga aunque `preload` sea `none`, como en los demas navegadores.
    pub fn load(&mut self, clock: Option<i64>) {
        self.restart(clock, true);
    }

    /// El atributo `src` cambio.
    pub fn source_changed(&mut self, clock: Option<i64>) {
        self.restart(clock, false);
    }

    fn restart(&mut self, clock: Option<i64>, explicit: bool) {
        let at = self.current_time(clock);
        self.reject(Refusal::Abort);
        if matches!(self.network, Network::Loading | Network::Idle) {
            self.fire("abort");
        }
        if self.network != Network::Empty {
            self.fire("emptied");
            self.close();
            self.paused = true;
            if at > 0.0 {
                self.fire("timeupdate");
            }
        }
        let keep = Element {
            default_rate: self.default_rate,
            rate: self.default_rate,
            volume: self.volume,
            muted: self.muted,
            varies_pitch: self.varies_pitch,
            seq: self.seq,
            stream: self.stream,
            ..Element::default()
        };
        let out = std::mem::take(&mut self.out);
        let changed = self.rate != self.default_rate;
        *self = Element { out, explicit, ..keep };
        if changed {
            self.fire("ratechange");
        }
        self.choose();
    }

    fn close(&mut self) {
        if std::mem::take(&mut self.open) {
            self.out.push(Out::Close);
        }
        self.running = false;
        self.deferred = None;
    }

    /// Algoritmo de seleccion de recurso. Como en el estandar, que cargar se decide al alcanzar
    /// un estado estable (`stable`), con el marcado que haya entonces: hasta ahi la red esta en
    /// `NETWORK_NO_SOURCE` y no hay `loadstart`.
    fn choose(&mut self) {
        self.network = Network::NoSource;
        self.selecting = true;
    }

    fn select_resource(&mut self, m: &Markup) {
        if let Some(s) = &m.src {
            self.select = Select::Attribute;
            self.network = Network::Loading;
            self.fire("loadstart");
            match &s.url {
                Some(u) => self.fetch(m, u.clone(), String::new()),
                None => self.unsupported("URL no valida"),
            }
        } else if !m.sources.is_empty() {
            self.network = Network::Loading;
            self.fire("loadstart");
            self.try_child(m, 0);
        } else {
            self.network = Network::Empty;
            self.select = Select::None;
        }
    }

    fn fetch(&mut self, m: &Markup, url: String, mime: String) {
        self.current_src = url.clone();
        if self.waits_for_play(m, &url) {
            self.network = Network::NoSource;
            self.deferred = Some((url, mime));
            self.idle_soon = true;
            return;
        }
        self.begin(url, mime);
    }

    /// Con `preload="none"` no se pide nada hasta `play()`, salvo lo que ya esta en la pagina (un
    /// `blob:`, el de un `MediaSource` incluido), que se carga igual.
    fn waits_for_play(&self, m: &Markup, url: &str) -> bool {
        m.preload_none && !m.autoplay && !self.explicit && self.paused && !url.starts_with("blob:")
    }

    /// Si tiene algo en marcha que la pagina puede llegar a notar (sonar o esperar datos para
    /// ello, un salto, elegir o cargar su recurso): mientras, el elemento no se recoge aunque
    /// ningun script lo recuerde. Como en Chrome, un `MediaSource` (`mse`) no carga por si solo.
    pub fn has_pending_activity(&self, mse: bool) -> bool {
        let playing = !self.paused && !self.ended && self.error.is_none() && !matches!(self.network, Network::Empty | Network::NoSource);
        playing || self.seeking || self.awaits_stable() || (self.network == Network::Loading && !mse)
    }

    /// Fin de la tarea del script: lo que la seleccion de recurso hace tras "esperar un estado
    /// estable". Con `preload="none"`, la red queda en espera y se avisa con `suspend`; si
    /// entretanto el script cambio `preload`, se empieza a cargar.
    pub fn awaits_stable(&self) -> bool {
        self.selecting || self.idle_soon
    }

    pub fn stable(&mut self, m: &Markup) {
        if std::mem::take(&mut self.selecting) {
            self.select_resource(m);
        }
        if !std::mem::take(&mut self.idle_soon) {
            return;
        }
        let Some((url, mime)) = self.deferred.take() else { return };
        if self.waits_for_play(m, &url) {
            self.network = Network::Idle;
            self.deferred = Some((url, mime));
            self.fire("suspend");
        } else {
            self.begin(url, mime);
        }
    }

    fn begin(&mut self, url: String, mime: String) {
        self.idle_soon = false;
        self.network = Network::Loading;
        self.open = true;
        (self.heard, self.stalled) = (None, false);
        self.out.push(Out::Open { url, mime });
        self.command(Command::Volume(self.volume, self.muted));
        if self.varies_pitch {
            self.command(Command::PreservesPitch(false));
        }
        if self.rate != 1.0 {
            self.command(Command::Rate(self.rate));
        }
        self.sync();
    }

    fn try_child(&mut self, m: &Markup, from: usize) {
        for (i, s) in m.sources.iter().enumerate().skip(from).take(MAX_SOURCES) {
            if let Some(u) = &s.url {
                self.select = Select::Child(i);
                return self.fetch(m, u.clone(), s.mime.clone());
            }
            self.out.push(Out::SourceError(i));
        }
        self.select = Select::Waiting(m.sources.len());
        self.network = Network::NoSource;
    }

    /// La fuente del atributo `src` no sirve.
    fn unsupported(&mut self, why: &str) {
        self.close();
        self.error = Some((4, why.to_string()));
        self.network = Network::NoSource;
        self.fire("error");
        self.reject(Refusal::NotSupported);
    }

    /// Cambio el conjunto de `<source>` (o se inserto el elemento).
    pub fn sources_changed(&mut self, m: &Markup) {
        match self.select {
            Select::None if self.network == Network::Empty && (m.src.is_some() || !m.sources.is_empty()) => self.choose(),
            Select::Waiting(n) if m.sources.len() > n => {
                self.network = Network::Loading;
                self.try_child(m, n);
            }
            _ => {}
        }
    }

    // --- Reproduccion ---

    /// Sin gesto del usuario solo se puede reproducir silenciado, como en Chrome: `muted` o
    /// volumen 0. Un video sin pista de audio no cuenta como silenciado (Chrome tampoco lo deja
    /// empezar solo si no esta `muted`).
    fn allowed(&self, activated: bool) -> bool {
        activated || self.muted || self.volume == 0.0
    }

    /// `play()`. `promise` identifica la promesa, si la pidio un script.
    pub fn play(&mut self, promise: Option<u32>, activated: bool, clock: Option<i64>) {
        // Un video cuya pista de audio aun se desconoce se trata como si la tuviera.
        if self.paused && !self.allowed(activated) {
            self.out.extend(promise.map(|p| Out::Reject(vec![p], Refusal::NotAllowed)));
            return;
        }
        if self.error.as_ref().is_some_and(|e| e.0 == 4) {
            self.out.extend(promise.map(|p| Out::Reject(vec![p], Refusal::NotSupported)));
            return;
        }
        if self.promises.len() >= MAX_PROMISES {
            self.reject(Refusal::Abort);
        }
        self.promises.extend(promise);
        if self.network == Network::Empty {
            self.choose();
        }
        if self.ended {
            self.seek(0.0, clock);
        }
        self.by_itself = !activated && self.paused;
        if self.paused {
            self.paused = false;
            self.segment = self.current_time(clock);
            self.fire("play");
            if self.ready <= 2 { self.fire("waiting") } else { self.playing() }
        } else if self.ready >= 3 {
            self.resolve();
        }
        self.can_autoplay = false;
        if let Some((url, mime)) = self.deferred.take() {
            self.begin(url, mime);
        }
        self.sync();
    }

    fn playing(&mut self) {
        self.fire("playing");
        self.resolve();
    }

    pub fn pause(&mut self, clock: Option<i64>) {
        if self.network == Network::Empty {
            self.choose();
        }
        self.can_autoplay = false;
        self.halt(clock);
    }

    fn halt(&mut self, clock: Option<i64>) {
        if self.paused {
            return;
        }
        self.leave(clock);
        self.paused = true;
        self.fire("timeupdate");
        self.fire("pause");
        self.reject(Refusal::Abort);
        self.sync_at(Some(crate::to_ticks(self.position)));
    }

    /// Cierra el tramo reproducido y fija la posicion.
    fn leave(&mut self, clock: Option<i64>) {
        let now = self.current_time(clock);
        if now > self.segment {
            self.played.add(self.segment, now);
        }
        self.position = now;
        self.segment = now;
    }

    /// Los datos desaparecieron sin error (termino el worker de su `MediaSource`). Como Chrome,
    /// queda sin nada almacenado y sin poder saltar. Si estaba sonando y la duracion se conoce,
    /// pasa al final; si no, se queda donde esta, sin eventos.
    pub fn abandon(&mut self, clock: Option<i64>) {
        self.leave(clock);
        self.abandoned = true;
        self.buffered = TimeRanges::default();
        if self.ready >= 1 && !self.paused && !self.ended && self.duration.is_finite() {
            self.position = self.duration;
            self.ended = true;
            self.fire("timeupdate");
            self.paused = true;
            self.fire("pause");
            self.reject(Refusal::Abort);
            self.fire("ended");
        }
        self.sync();
    }

    /// Asignacion a `currentTime`.
    pub fn seek(&mut self, to: f64, clock: Option<i64>) {
        if to.is_nan() || self.abandoned {
            return;
        }
        if self.ready == 0 {
            self.start = Some(to.max(0.0));
            return;
        }
        // Como Chrome, sin ningun tramo al que saltar no pasa nada.
        if self.stream {
            return;
        }
        let potentially_playing = !self.paused && !self.ended && self.ready >= 3;
        self.leave(clock);
        let to = self.clamp(to.max(0.0));
        let to = self.seekable().nearest(to).unwrap_or(self.position);
        (self.seeking, self.ended) = (true, false);
        (self.position, self.segment) = (to, to);
        self.seq = self.seq.wrapping_add(1).max(1);
        // Como Chrome: mientras salta solo hay metadatos (`readyState` 1 ya al volver de la
        // asignacion) y, si estaba reproduciendo, `waiting` tras `seeking`.
        self.ready = self.ready.min(1);
        self.seek_ready = 0;
        self.fire("seeking");
        if potentially_playing {
            self.fire("waiting");
        }
        self.command(Command::Seek { ticks: to_ticks(to), seq: self.seq });
        self.sync();
    }

    /// `false` si la velocidad no se admite.
    pub fn set_rate(&mut self, rate: f64, clock: Option<i64>) -> bool {
        if rate != 0.0 && !RATES.contains(&rate) {
            return false;
        }
        if rate != self.rate {
            self.position = self.current_time(clock);
            self.rate = rate;
            self.fire("ratechange");
            if rate > 0.0 {
                self.command(Command::Rate(rate));
            }
            self.sync();
        }
        true
    }

    pub fn set_preserves_pitch(&mut self, on: bool) {
        if self.varies_pitch == on {
            self.varies_pitch = !on;
            self.command(Command::PreservesPitch(on));
        }
    }

    pub fn set_default_rate(&mut self, rate: f64) -> bool {
        if rate != 0.0 && !RATES.contains(&rate) {
            return false;
        }
        if rate != self.default_rate {
            self.default_rate = rate;
            self.fire("ratechange");
        }
        true
    }

    pub fn set_volume(&mut self, volume: f64, muted: bool, activated: bool, clock: Option<i64>) {
        if (volume, muted) == (self.volume, self.muted) {
            return;
        }
        (self.volume, self.muted) = (volume.clamp(0.0, 1.0), muted);
        self.fire("volumechange");
        self.command(Command::Volume(self.volume, self.muted));
        // Lo que empezo en silencio sin gesto no puede ponerse a sonar solo.
        if self.by_itself && !self.allowed(activated) {
            self.halt(clock);
        }
    }

    /// Nadie lo ve ni lo oye: el reloj se para de verdad, aunque para la pagina siga en marcha.
    pub fn set_suspended(&mut self, on: bool, clock: Option<i64>) {
        if on != self.suspended {
            if on {
                self.leave(clock);
            }
            self.suspended = on;
            self.sync();
        }
    }

    pub fn suspended(&self) -> bool {
        self.suspended
    }

    /// Avisos periodicos. Devuelve cuando hace falta la siguiente llamada.
    pub fn tick(&mut self, now: Instant) -> Option<Instant> {
        let mut next = None;
        if self.advancing() {
            let due = self.last_time.map_or(now, |t| t + TIME_UPDATE);
            if now >= due {
                self.last_time = Some(now);
                self.fire("timeupdate");
            }
            next = Some(self.last_time.map_or(now, |t| t + TIME_UPDATE));
        }
        if self.progressed {
            let due = self.last_progress.map_or(now, |t| t + PROGRESS);
            if now >= due {
                (self.last_progress, self.progressed) = (Some(now), false);
                self.fire("progress");
            } else {
                next = Some(next.map_or(due, |n| n.min(due)));
            }
        }
        if self.delays_load() {
            let due = *self.heard.get_or_insert(now) + STALL;
            if now >= due {
                self.stalled = true;
                self.fire("stalled");
            } else {
                next = Some(next.map_or(due, |n| n.min(due)));
            }
        }
        next
    }

    /// El `load` de la ventana lo espera, como en Chrome: carga de la red y aun no tiene un
    /// fotograma (`loadeddata`) ni se atasco. Con `preload="none"` no carga, un error la acaba y un
    /// `MediaSource` (`blob:`) no cuenta.
    pub fn delays_load(&self) -> bool {
        self.open && self.network == Network::Loading && self.ready < 2 && !self.stalled && !self.current_src.starts_with("blob:")
    }

    // --- Reproductor ---

    /// Novedad del reproductor en curso.
    pub fn update(&mut self, u: Update, m: &Markup, activated: bool, clock: Option<i64>) {
        // Sin datos (`abandon`), lo que diga el reproductor ya no cambia el elemento.
        if !self.open || self.abandoned {
            return;
        }
        self.heard = None;
        match u {
            Update::Metadata { duration, width, height, has_audio, has_video, seekable } => {
                self.duration = if duration < 0 { f64::INFINITY } else { to_seconds(duration) };
                (self.has_audio, self.has_video, self.seekable) = (has_audio, has_video, seekable);
                self.fire("durationchange");
                if (width, height) != (self.width, self.height) {
                    (self.width, self.height) = (width, height);
                    self.fire("resize");
                }
                self.ready = self.ready.max(1);
                self.fire("loadedmetadata");
                if let Some(t) = self.start.take().filter(|t| *t > 0.0) {
                    self.seek(t, Some(0));
                }
            }
            Update::Ready(state) => self.ready_state(state.min(4), m, activated, clock),
            Update::Resize { width, height } => {
                if self.ready > 0 && (width, height) != (self.width, self.height) {
                    (self.width, self.height) = (width, height);
                    self.fire("resize");
                }
            }
            Update::Duration(duration) => {
                let d = if duration.is_finite() && duration >= 0.0 { duration } else { f64::INFINITY };
                if self.ready > 0 && d != self.duration {
                    // Lo que solo corrige el redondeo a 100 ns de los metadatos no es un cambio.
                    let rounding = (d - self.duration).abs() < 1e-6;
                    self.duration = d;
                    if !rounding {
                        self.fire("durationchange");
                        // Como manda el estandar: la posicion que queda fuera salta al final.
                        if self.current_time(clock) > d + 0.001 {
                            self.seek(d, clock);
                        }
                    }
                }
            }
            Update::Buffered { ranges, done } => {
                let r = TimeRanges::from_pairs(ranges.iter().map(|r| (to_seconds(r.0), to_seconds(r.1))));
                if r != self.buffered {
                    self.buffered = r;
                    self.progressed = true;
                }
                if done && self.network == Network::Loading {
                    self.network = Network::Idle;
                    self.progressed = false;
                    self.fire("progress");
                    self.fire("suspend");
                }
            }
            Update::Seeked { seq, ticks } => {
                if self.seeking && seq == self.seq {
                    self.seeking = false;
                    self.position = to_seconds(ticks);
                    self.segment = self.position;
                    self.fire("timeupdate");
                    self.fire("seeked");
                    // Lo que llego mientras saltaba se cuenta ahora, despues de `seeked`, como en
                    // Chrome (`loadeddata`, `canplay`, `playing`, `canplaythrough`). Con el destino
                    // ya decodificado hay al menos el fotograma actual.
                    let state = self.seek_ready.max(2);
                    self.raise(state, m, activated, clock);
                }
            }
            Update::Ended => self.finish(m, clock),
            Update::Looped => self.looped(),
            Update::Error { code, message } => self.failed(code, message, m),
        }
    }

    fn ready_state(&mut self, state: u8, m: &Markup, activated: bool, clock: Option<i64>) {
        // Sin metadatos no hay datos: un reproductor que diga otra cosa se ignora.
        if self.ready == 0 || state == self.ready {
            return;
        }
        // Durante un salto solo se apunta: `readyState` sigue en 1 y los eventos salen con `seeked`.
        if self.seeking {
            self.seek_ready = state;
            return;
        }
        self.raise(state, m, activated, clock);
    }

    /// Cambia `readyState` y lanza lo que toque.
    fn raise(&mut self, state: u8, m: &Markup, activated: bool, clock: Option<i64>) {
        if state == self.ready {
            return;
        }
        let old = std::mem::replace(&mut self.ready, state);
        if state >= 2 && !std::mem::replace(&mut self.first_frame, true) {
            self.fire("loadeddata");
        }
        if old >= 3 && state <= 2 && !self.paused && !self.ended {
            self.position = self.current_time(clock);
            self.fire("timeupdate");
            self.fire("waiting");
        }
        if old <= 2 && state >= 3 {
            self.fire("canplay");
            if !self.paused {
                self.playing();
            }
        }
        if state == 4 {
            self.fire("canplaythrough");
            if self.can_autoplay && self.paused && m.autoplay && self.allowed(activated) {
                self.paused = false;
                self.can_autoplay = false;
                self.by_itself = !activated;
                self.segment = self.current_time(clock);
                self.fire("play");
                self.playing();
            }
        }
        self.sync();
    }

    /// Vuelta al principio con `loop` hecha por el reproductor (como un salto a 0 que ya acabo).
    fn looped(&mut self) {
        if self.ended || self.seeking || self.paused {
            return;
        }
        let end = if self.duration.is_finite() { self.duration } else { self.position };
        if end > self.segment {
            self.played.add(self.segment, end);
        }
        (self.position, self.segment) = (0.0, 0.0);
        self.fire("seeking");
        self.fire("timeupdate");
        self.fire("seeked");
        self.sync();
    }

    fn finish(&mut self, m: &Markup, clock: Option<i64>) {
        if self.ended || self.seeking || self.paused {
            return;
        }
        if m.looping && self.seekable {
            return self.seek(0.0, clock);
        }
        let end = if self.duration.is_finite() { self.duration } else { self.current_time(clock) };
        self.leave(Some(to_ticks(end)));
        self.position = end;
        self.ended = true;
        self.duration = if self.duration.is_finite() { self.duration } else { end };
        self.fire("timeupdate");
        self.paused = true;
        self.fire("pause");
        self.reject(Refusal::Abort);
        self.fire("ended");
        self.sync();
    }

    fn failed(&mut self, code: u8, message: String, m: &Markup) {
        if self.ready == 0 {
            // Aun no servia: es la fuente, no el medio.
            match self.select {
                Select::Child(i) => {
                    self.close();
                    self.out.push(Out::SourceError(i));
                    return self.try_child(m, i + 1);
                }
                _ => return self.unsupported(&message),
            }
        }
        // El medio estaba en marcha: «media data is corrupted». Se deja de reproducir pero el
        // elemento conserva su recurso (un `MediaSource` sigue adjunto, en `ended`), como en
        // Chrome; el reproductor se cierra al cargar otra cosa.
        self.error = Some((code, message));
        self.sync();
        self.network = Network::Idle;
        self.fire("error");
        self.reject(Refusal::Abort);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TICKS;

    fn src(u: &str) -> Markup {
        Markup { src: Some(Source { url: Some(u.into()), mime: String::new() }), ..Markup::default() }
    }

    /// Eventos y resultados de promesas como texto, sin las ordenes al reproductor.
    fn log(e: &mut Element) -> Vec<String> {
        e.take()
            .into_iter()
            .filter_map(|o| match o {
                Out::Fire(n) => Some(n.to_string()),
                Out::SourceError(i) => Some(format!("source{i}:error")),
                Out::Resolve(p) => Some(format!("si{p:?}")),
                Out::Reject(p, r) => Some(format!("no{p:?}:{}", r.name())),
                _ => None,
            })
            .collect()
    }

    fn commands(e: &mut Element) -> Vec<Out> {
        e.take().into_iter().filter(|o| matches!(o, Out::Command(_) | Out::Open { .. } | Out::Close)).collect()
    }

    fn meta() -> Update {
        Update::Metadata { duration: 10 * TICKS, width: 640, height: 360, has_audio: true, has_video: true, seekable: true }
    }

    fn loaded(m: &Markup) -> Element {
        let mut e = Element::default();
        e.load(None);
        e.stable(m);
        e.update(meta(), m, false, None);
        e.update(Update::Ready(4), m, false, None);
        e.take();
        e
    }

    #[test]
    fn abandoned_media_jumps_to_a_known_end_only_while_playing() {
        let m = src("a.webm");
        let mut e = loaded(&m);
        e.play(Some(1), true, Some(0));
        e.take();
        e.abandon(Some(TICKS));
        assert_eq!(log(&mut e), ["timeupdate", "pause", "ended"]);
        assert!(e.ended && e.paused);
        assert_eq!(e.current_time(Some(0)), 10.0);
        // En pausa se queda donde esta, sin eventos.
        let mut e = loaded(&m);
        e.abandon(Some(TICKS));
        assert!(log(&mut e).is_empty());
        assert!(!e.ended);
        assert_eq!(e.current_time(Some(0)), 0.0);
    }

    #[test]
    fn load_sequence() {
        let m = src("http://a/v.mp4");
        let mut e = Element::default();
        assert_eq!(e.network, Network::Empty);
        e.load(None);
        e.stable(&m);
        assert_eq!(log(&mut e), ["loadstart"]);
        assert_eq!((e.network, e.current_src.as_str()), (Network::Loading, "http://a/v.mp4"));
        e.update(meta(), &m, false, None);
        assert_eq!(log(&mut e), ["durationchange", "resize", "loadedmetadata"]);
        e.update(Update::Ready(2), &m, false, None);
        assert_eq!(log(&mut e), ["loadeddata"]);
        e.update(Update::Ready(4), &m, false, None);
        assert_eq!(log(&mut e), ["canplay", "canplaythrough"]);
        assert!(e.paused);
        e.update(Update::Buffered { ranges: vec![(0, 10 * TICKS)], done: true }, &m, false, None);
        assert_eq!(log(&mut e), ["progress", "suspend"]);
        assert_eq!(e.network, Network::Idle);
    }

    /// El `load` de la ventana: lo retiene mientras no hay un fotograma, y lo suelta un atasco de
    /// 3 s, un error, `preload="none"` o vaciar el elemento. Un `MediaSource` no cuenta.
    #[test]
    fn what_delays_the_window_load() {
        let m = src("http://a/v.mp4");
        let start = Instant::now();
        let after = |s: u64| start + Duration::from_secs(s);
        let mut e = Element::default();
        assert!(!e.delays_load());
        e.load(None);
        e.stable(&m);
        e.take();
        assert!(e.delays_load());
        assert_eq!(e.tick(start), Some(after(3)));
        // Los metadatos no bastan, y con noticias el atasco vuelve a contar desde ellas.
        e.update(meta(), &m, false, None);
        e.tick(after(2));
        e.take();
        assert_eq!(e.tick(after(4)), Some(after(5)));
        assert!(e.delays_load() && log(&mut e).is_empty());
        e.tick(after(5));
        assert_eq!(log(&mut e), ["stalled"]);
        assert!(!e.delays_load());
        assert_eq!(e.tick(after(30)), None);
        assert!(log(&mut e).is_empty());
        // Con el primer fotograma ya no, ni se avisa de atasco despues.
        e.load(None);
        e.stable(&m);
        e.update(meta(), &m, false, None);
        assert!(e.delays_load());
        e.update(Update::Ready(2), &m, false, None);
        assert!(!e.delays_load());
        e.take();
        e.tick(after(60));
        assert!(log(&mut e).is_empty());
        // Un error lo suelta.
        e.load(None);
        e.stable(&m);
        e.update(Update::Error { code: 4, message: String::new() }, &m, false, None);
        assert!(!e.delays_load());
        // Vaciarlo tambien.
        e.load(None);
        e.stable(&m);
        assert!(e.delays_load());
        e.load(None);
        assert!(!e.delays_load());
        let mut e = Element::default();
        e.load(None);
        e.stable(&src("blob:http://a/1"));
        assert!(!e.delays_load());
        // Con `preload="none"` no se carga.
        let mut e = Element::default();
        e.sources_changed(&Markup { preload_none: true, ..m.clone() });
        e.stable(&Markup { preload_none: true, ..m });
        assert!(!e.delays_load());
    }

    /// `preservesPitch` se manda al cambiar y, apagado, tambien a cada reproductor que se abra.
    #[test]
    fn preserves_pitch_reaches_every_player() {
        let pitch = |e: &mut Element| -> Vec<bool> {
            e.take().into_iter().filter_map(|o| if let Out::Command(Command::PreservesPitch(on)) = o { Some(on) } else { None }).collect()
        };
        let m = src("a");
        let mut e = loaded(&m);
        e.set_preserves_pitch(true);
        assert_eq!(pitch(&mut e), [false; 0]);
        e.set_preserves_pitch(false);
        e.set_preserves_pitch(false);
        assert_eq!(pitch(&mut e), [false]);
        e.load(None);
        e.stable(&m);
        assert_eq!(pitch(&mut e), [false]);
        assert!(e.varies_pitch);
        e.set_preserves_pitch(true);
        assert_eq!(pitch(&mut e), [true]);
    }

    #[test]
    fn play_needs_a_gesture_unless_silent() {
        let m = src("a");
        let mut e = loaded(&m);
        e.play(Some(1), false, Some(0));
        assert_eq!(log(&mut e), ["no[1]:NotAllowedError"]);
        assert!(e.paused);
        e.play(Some(2), true, Some(0));
        assert_eq!(log(&mut e), ["play", "playing", "si[2]"]);
        // Sin pista de audio pero sin silenciar, tampoco (como Chrome).
        let mut e = Element::default();
        e.load(None);
        e.stable(&m);
        e.update(Update::Metadata { duration: 10 * TICKS, width: 640, height: 360, has_audio: false, has_video: true, seekable: true }, &m, false, None);
        e.update(Update::Ready(4), &m, false, None);
        e.take();
        e.play(Some(5), false, Some(0));
        assert_eq!(log(&mut e), ["no[5]:NotAllowedError"]);
        // Con volumen 0 si, y al subirlo sin gesto se para.
        e.set_volume(0.0, false, false, None);
        e.play(Some(6), false, Some(0));
        assert_eq!(log(&mut e), ["volumechange", "play", "playing", "si[6]"]);
        e.set_volume(1.0, false, false, Some(TICKS));
        assert_eq!(log(&mut e), ["volumechange", "timeupdate", "pause"]);
        // En silencio, sin gesto; y al quitar el silencio sin gesto, se para.
        let mut e = loaded(&m);
        e.set_volume(1.0, true, false, None);
        e.play(Some(3), false, Some(0));
        assert_eq!(log(&mut e), ["volumechange", "play", "playing", "si[3]"]);
        e.set_volume(1.0, false, false, Some(TICKS));
        assert_eq!(log(&mut e), ["volumechange", "timeupdate", "pause"]);
        assert!(e.paused);
    }

    #[test]
    fn play_before_data_waits() {
        let m = src("a");
        let mut e = Element::default();
        e.play(Some(1), true, None);
        // Como Chrome: `play()` en el mismo script avisa antes que la carga.
        assert_eq!(log(&mut e), ["play", "waiting"]);
        e.stable(&m);
        assert_eq!(log(&mut e), ["loadstart"]);
        e.update(meta(), &m, true, None);
        e.update(Update::Ready(2), &m, true, None);
        log(&mut e);
        e.update(Update::Ready(4), &m, true, None);
        assert_eq!(log(&mut e), ["canplay", "playing", "si[1]", "canplaythrough"]);
    }

    #[test]
    fn autoplay_policy() {
        let mut m = src("a");
        m.autoplay = true;
        let e = loaded(&m);
        assert!(e.paused, "con sonido y sin gesto no empieza");
        // Sin pista de audio pero sin `muted`, tampoco: Chrome no lo cuenta como silenciado.
        let mut e = Element::default();
        e.load(None);
        e.stable(&m);
        e.update(Update::Metadata { duration: 10 * TICKS, width: 640, height: 360, has_audio: false, has_video: true, seekable: true }, &m, false, None);
        e.update(Update::Ready(4), &m, false, None);
        assert!(e.paused, "sin audio y sin muted no empieza");
        let mut e = Element::default();
        e.load(None);
        e.stable(&m);
        e.update(meta(), &m, true, None);
        e.update(Update::Ready(4), &m, true, None);
        assert!(!e.paused, "con un gesto previo, si");
        let mut e = Element { muted: true, ..Element::default() };
        e.load(None);
        e.stable(&m);
        e.update(meta(), &m, false, None);
        e.update(Update::Ready(4), &m, false, None);
        assert!(!e.paused);
        assert_eq!(log(&mut e).last().unwrap(), "playing");
    }

    #[test]
    fn pause_and_pending_promises() {
        let mut e = Element::default();
        e.play(Some(1), true, None);
        e.play(Some(2), true, None);
        log(&mut e);
        e.pause(None);
        assert_eq!(log(&mut e), ["timeupdate", "pause", "no[1, 2]:AbortError"]);
        e.pause(None);
        assert!(log(&mut e).is_empty());
    }

    #[test]
    fn a_stream_has_nowhere_to_seek() {
        let mut e = loaded(&src("a"));
        e.stream = true;
        // Sobrevive a una carga nueva del mismo flujo.
        e.load(None);
        e.stable(&src("a"));
        e.update(meta(), &src("a"), false, None);
        e.update(Update::Ready(4), &src("a"), false, None);
        e.take();
        e.seek(3.0, Some(TICKS));
        assert!(!e.seeking && e.ready == 4);
        assert!(e.take().is_empty());
    }

    /// Mientras el reloj anda, `currentTime` va de 100 en 100 us; lo escrito se lee tal cual.
    #[test]
    fn current_time_is_coarse_while_the_clock_runs() {
        let m = src("a");
        let mut e = loaded(&m);
        e.play(None, true, Some(0));
        e.update(Update::Ready(4), &m, true, Some(0));
        assert_eq!(e.current_time(Some(TICKS + 12_345)), 1.0012);
        let x = 2.000_000_3;
        e.seek(x, Some(TICKS));
        assert_eq!(e.current_time(Some(TICKS)), x);
        e.update(Update::Seeked { seq: 1, ticks: to_ticks(x) }, &m, true, Some(to_ticks(x)));
        let read = e.current_time(Some(to_ticks(x)));
        assert_eq!(read, to_seconds(to_ticks(x)));
        assert_eq!(e.current_time(Some(to_ticks(x) + 500)), read);
        assert_eq!(e.current_time(Some(to_ticks(x) + 5_678)), 2.0005);
    }

    /// La pausa de la pagina lleva la posicion que fijo (`currentTime` al parar): el reproductor,
    /// al que la orden llega mas tarde, vuelve a ella. Una parada que la pagina no ve, no.
    #[test]
    fn page_pause_carries_its_position() {
        let m = src("a");
        let mut e = loaded(&m);
        e.play(None, true, Some(0));
        e.update(Update::Ready(4), &m, true, Some(0));
        e.take();
        e.pause(Some(3 * TICKS / 2));
        assert_eq!(e.current_time(Some(2 * TICKS)), 1.5);
        assert_eq!(commands(&mut e), [Out::Command(Command::Pause { at: Some(3 * TICKS / 2) })]);
    }

    /// El orden de Chrome (medido con MSE y con archivos): al asignar `currentTime` baja a
    /// `HAVE_METADATA`; `seeking`, y `waiting` si reproducia; lo que llega mientras salta no avisa
    /// hasta `seeked`, y despues salen `canplay`, `playing` y `canplaythrough`.
    #[test]
    fn seek_events_and_ready_state_like_chrome() {
        let m = src("a");
        let mut e = loaded(&m);
        e.play(None, true, Some(0));
        log(&mut e);
        e.seek(5.0, Some(TICKS));
        assert_eq!((e.ready, log(&mut e)), (1, vec!["seeking".to_string(), "waiting".to_string()]));
        e.update(Update::Ready(4), &m, true, None);
        assert_eq!((e.ready, log(&mut e)), (1, vec![]), "mientras salta solo se apunta");
        e.update(Update::Seeked { seq: 1, ticks: 5 * TICKS }, &m, true, None);
        assert_eq!(log(&mut e), ["timeupdate", "seeked", "canplay", "playing", "canplaythrough"]);
        assert!(!e.seeking && e.ready == 4);
        // En pausa no hay `waiting` ni `playing`.
        e.pause(None);
        log(&mut e);
        e.seek(2.0, None);
        assert_eq!((e.ready, log(&mut e)), (1, vec!["seeking".to_string()]));
        e.update(Update::Ready(4), &m, true, None);
        e.update(Update::Seeked { seq: 2, ticks: 2 * TICKS }, &m, true, None);
        assert_eq!(log(&mut e), ["timeupdate", "seeked", "canplay", "canplaythrough"]);
        // Primer salto sin datos (`preload=metadata`, como la miniatura de WhatsApp): en `seeked`
        // ya hay imagen, y `loadeddata` sale despues.
        let mut e = Element::default();
        e.load(None);
        e.stable(&m);
        e.update(meta(), &m, false, None);
        log(&mut e);
        e.seek(1.5, None);
        assert_eq!((e.ready, log(&mut e)), (1, vec!["seeking".to_string()]));
        e.update(Update::Ready(4), &m, false, None);
        e.update(Update::Seeked { seq: 1, ticks: 3 * TICKS / 2 }, &m, false, None);
        assert_eq!(log(&mut e), ["timeupdate", "seeked", "loadeddata", "canplay", "canplaythrough"]);
        // Si el reproductor no conto nada, en `seeked` hay al menos el fotograma del destino.
        let mut e = Element::default();
        e.load(None);
        e.stable(&m);
        e.update(meta(), &m, false, None);
        e.seek(1.0, None);
        log(&mut e);
        e.update(Update::Seeked { seq: 1, ticks: TICKS }, &m, false, None);
        assert_eq!((e.ready, log(&mut e)), (2, vec!["timeupdate".to_string(), "seeked".to_string(), "loadeddata".to_string()]));
        // Lo contado para un salto que otro sustituyo no vale para el nuevo.
        let mut e = loaded(&m);
        e.seek(1.0, None);
        e.update(Update::Ready(4), &m, true, None);
        e.seek(2.0, None);
        log(&mut e);
        e.update(Update::Seeked { seq: 2, ticks: 2 * TICKS }, &m, true, None);
        assert_eq!((e.ready, log(&mut e)), (2, vec!["timeupdate".to_string(), "seeked".to_string()]));
    }

    #[test]
    fn seeking_and_played() {
        let m = src("a");
        let mut e = loaded(&m);
        e.play(None, true, Some(0));
        e.take();
        e.seek(7.0, Some(2 * TICKS));
        assert!(e.seeking);
        assert_eq!(e.current_time(Some(0)), 7.0);
        assert_eq!(commands(&mut e), [Out::Command(Command::Seek { ticks: 7 * TICKS, seq: 1 })]);
        e.seek(50.0, None);
        assert_eq!(e.current_time(None), 10.0, "se limita a la duracion");
        log(&mut e);
        e.update(Update::Seeked { seq: 1, ticks: 7 * TICKS }, &m, true, None);
        assert!(e.seeking && log(&mut e).is_empty(), "solo cuenta el ultimo");
        e.update(Update::Seeked { seq: 2, ticks: 10 * TICKS }, &m, true, None);
        assert_eq!(log(&mut e), ["timeupdate", "seeked"]);
        assert_eq!(e.played(None).iter().collect::<Vec<_>>(), [(0.0, 2.0)]);
        // Antes de los metadatos solo se recuerda.
        let mut e = Element::default();
        e.load(None);
        e.stable(&m);
        e.seek(3.0, None);
        assert_eq!(e.current_time(None), 3.0);
        e.update(meta(), &m, false, None);
        assert!(e.seeking);
        assert_eq!(e.current_time(Some(0)), 3.0);
    }

    #[test]
    fn end_and_loop() {
        let mut m = src("a");
        let mut e = loaded(&m);
        e.play(None, true, Some(0));
        e.take();
        e.update(Update::Ended, &m, true, Some(99 * TICKS / 10));
        assert_eq!(log(&mut e), ["timeupdate", "pause", "ended"]);
        assert!(e.ended && e.paused);
        assert_eq!(e.current_time(Some(0)), 10.0);
        assert_eq!(e.played(None).iter().collect::<Vec<_>>(), [(0.0, 10.0)]);
        // Como Chrome: el salto a 0 deja solo metadatos, asi que `waiting` hasta `seeked`.
        e.play(None, true, None);
        assert_eq!(log(&mut e), ["seeking", "play", "waiting"]);
        assert!(!e.ended);
        m.looping = true;
        let mut e = loaded(&m);
        e.play(None, true, Some(0));
        e.take();
        e.update(Update::Ended, &m, true, Some(10 * TICKS));
        // Chrome con `loop`: `seeking` y `waiting` con `readyState` 1.
        assert_eq!((e.ready, log(&mut e)), (1, vec!["seeking".to_string(), "waiting".to_string()]));
        assert!(!e.paused && !e.ended); // La vuelta que hace el reproductor por su cuenta (con la pagina ocupada).
        let mut e = loaded(&m);
        e.play(None, true, Some(0));
        e.take();
        e.update(Update::Looped, &m, true, Some(0));
        assert_eq!(log(&mut e), ["seeking", "timeupdate", "seeked"]);
        assert!(!e.paused && !e.ended && !e.seeking);
        assert_eq!(e.current_time(Some(TICKS)), 1.0);
        assert_eq!(e.played(None).iter().collect::<Vec<_>>(), [(0.0, 10.0)]);
    }

    #[test]
    fn sources_are_tried_in_order() {
        let s = |u: Option<&str>| Source { url: u.map(str::to_string), mime: "video/mp4".into() };
        let mut m = Markup { sources: vec![s(None), s(Some("uno")), s(Some("dos"))], ..Markup::default() };
        let mut e = Element::default();
        e.load(None);
        e.stable(&m);
        assert_eq!(e.current_src, "uno");
        assert_eq!(log(&mut e), ["loadstart", "source0:error"]);
        e.update(Update::Error { code: 4, message: "x".into() }, &m, false, None);
        assert_eq!(e.current_src, "dos");
        e.take();
        e.update(Update::Error { code: 4, message: "x".into() }, &m, false, None);
        assert_eq!(log(&mut e), ["source2:error"]);
        assert_eq!((e.network, e.error.is_none()), (Network::NoSource, true));
        // Aparece otro: se prueba.
        m.sources.push(s(Some("tres")));
        e.sources_changed(&m);
        assert_eq!((e.current_src.as_str(), e.network), ("tres", Network::Loading));
    }

    #[test]
    fn bad_src_and_decode_errors() {
        let m = src("a");
        let mut e = Element::default();
        e.play(Some(5), true, None);
        e.stable(&m);
        log(&mut e);
        e.update(Update::Error { code: 4, message: "estado 404".into() }, &m, true, None);
        assert_eq!(log(&mut e), ["error", "no[5]:NotSupportedError"]);
        assert_eq!((e.error.as_ref().unwrap().0, e.network), (4, Network::NoSource));
        e.play(Some(6), true, None);
        assert_eq!(log(&mut e), ["no[6]:NotSupportedError"]);
        // Se corrompe a mitad: se conserva lo demas.
        let mut e = loaded(&m);
        e.play(None, true, Some(0));
        e.take();
        e.update(Update::Error { code: 3, message: "roto".into() }, &m, true, Some(TICKS));
        assert_eq!(log(&mut e), ["error"]);
        assert_eq!((e.error.as_ref().unwrap().0, e.ready), (3, 4));
        assert!(!e.advancing());
        // Y `load()` lo deja como nuevo.
        e.load(None);
        e.stable(&m);
        assert_eq!(log(&mut e), ["abort", "emptied", "loadstart"]);
        assert!(e.error.is_none() && e.paused && e.duration.is_nan());
    }

    #[test]
    fn preload_none_waits_for_play() {
        let mut m = src("a");
        m.preload_none = true;
        let mut e = Element::default();
        e.source_changed(None);
        // La espera empieza al acabar el script (estado estable).
        assert_eq!(e.network, Network::NoSource);
        e.stable(&m);
        assert_eq!(commands(&mut e), []);
        assert_eq!(e.network, Network::Idle);
        e.play(None, true, None);
        assert!(commands(&mut e).iter().any(|o| matches!(o, Out::Open { .. })));
        let mut e = Element::default();
        e.load(None);
        e.stable(&m);
        assert!(commands(&mut e).iter().any(|o| matches!(o, Out::Open { .. })), "load() carga de todas formas");
    }

    /// Como en Chrome: al asignar la fuente la red queda en `NETWORK_NO_SOURCE` y `loadstart` sale
    /// despues del script, con lo que haya entonces.
    #[test]
    fn preload_none_does_not_hold_back_a_blob() {
        let mut m = src("blob:a");
        m.preload_none = true;
        let mut e = Element::default();
        e.source_changed(None);
        e.stable(&m);
        assert_eq!(e.network, Network::Loading);
        assert!(e.take().iter().any(|o| matches!(o, Out::Open { .. })));
    }

    #[test]
    fn the_resource_is_chosen_after_the_script() {
        let m = src("a");
        let mut e = Element::default();
        e.source_changed(None);
        assert_eq!((e.network, e.current_src.as_str()), (Network::NoSource, ""));
        assert!(e.awaits_stable() && e.take().is_empty());
        e.stable(&m);
        assert_eq!((e.network, e.current_src.as_str()), (Network::Loading, "a"));
        assert_eq!(log(&mut e), ["loadstart"]);
        // La fuente se quita antes de acabar el script: no se carga nada ni hay eventos.
        let mut e = Element::default();
        e.source_changed(None);
        e.stable(&Markup::default());
        assert_eq!(e.network, Network::Empty);
        assert!(e.take().is_empty() && !e.awaits_stable());
        // `play()` en el mismo script no adelanta la carga.
        let mut e = Element::default();
        e.source_changed(None);
        e.play(Some(1), true, None);
        assert_eq!(log(&mut e), ["play", "waiting"]);
        e.stable(&m);
        assert_eq!(log(&mut e), ["loadstart"]);
    }

    /// `src` y `load()` seguidos en el mismo script (el cargador de videos de apple.com, que toma
    /// `abort` por un fallo y deja la imagen fija): la seleccion de recurso de `src` aun no ha
    /// llegado a la espera de `preload="none"`, asi que no hay `abort`, solo `emptied`, como en
    /// Chrome. Y si el script cambia `preload` antes de acabar, se carga.
    #[test]
    fn src_then_load_in_one_task_does_not_abort() {
        let mut m = src("a");
        m.preload_none = true;
        let mut e = Element::default();
        e.source_changed(None);
        e.load(None);
        e.stable(&m);
        assert_eq!(log(&mut e), ["emptied", "loadstart"]);
        assert_eq!(e.network, Network::Loading);
        let mut e = Element::default();
        e.source_changed(None);
        m.preload_none = false;
        e.stable(&m);
        assert!(commands(&mut e).iter().any(|o| matches!(o, Out::Open { .. })));
        assert_eq!(e.network, Network::Loading);
    }

    #[test]
    fn starving_suspension_and_rate() {
        let m = src("a");
        let mut e = loaded(&m);
        e.play(None, true, Some(0));
        e.take();
        e.update(Update::Ready(2), &m, true, Some(TICKS));
        assert_eq!(log(&mut e), ["timeupdate", "waiting"]);
        e.update(Update::Ready(4), &m, true, Some(TICKS));
        assert_eq!(log(&mut e), ["canplay", "playing", "canplaythrough"]);
        // Oculto: se para el reproductor sin que la pagina vea una pausa.
        e.set_suspended(true, Some(TICKS));
        assert_eq!(commands(&mut e), [Out::Command(Command::Pause { at: None })]);
        assert!(!e.paused && !e.advancing());
        e.set_suspended(false, Some(TICKS));
        assert_eq!(commands(&mut e), [Out::Command(Command::Play)]);
        assert!(!e.set_rate(40.0, None) && !e.set_rate(-1.0, None));
        assert!(e.set_rate(2.0, None));
        assert_eq!(e.take(), [Out::Fire("ratechange"), Out::Command(Command::Rate(2.0))]);
        assert!(e.set_rate(0.0, None));
        assert!(!e.advancing());
    }

    #[test]
    fn time_is_frozen_while_paused() {
        let m = src("a");
        let mut e = loaded(&m);
        e.play(None, true, Some(0));
        assert_eq!(e.current_time(Some(TICKS)), 1.0);
        e.pause(Some(TICKS));
        // El reproductor aun no se ha enterado y su reloj sigue.
        assert_eq!(e.current_time(Some(2 * TICKS)), 1.0);
        e.play(None, true, Some(2 * TICKS));
        assert_eq!(e.current_time(Some(3 * TICKS)), 3.0);
    }

    #[test]
    fn periodic_notices() {
        let m = src("a");
        let mut e = loaded(&m);
        let t = Instant::now();
        assert_eq!(e.tick(t), None);
        e.play(None, true, Some(0));
        e.take();
        let next = e.tick(t).unwrap();
        assert_eq!(log(&mut e), ["timeupdate"]);
        e.tick(t + Duration::from_millis(100));
        assert!(log(&mut e).is_empty());
        e.tick(next);
        assert_eq!(log(&mut e), ["timeupdate"]);
    }
}
