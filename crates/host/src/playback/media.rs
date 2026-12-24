//! Reproductores de medios vistos desde el navegador: procesos de medios, memoria compartida
//! y reparto de mensajes. La descarga por rangos esta en [`super::mediastream`].
//!
//! Para cada reproductor, el navegador pide los bytes con la politica de red de la pagina
//! (igual que cualquier subrecurso), decide el contenedor por su contenido y se los pasa a un
//! proceso de medios aislado. La pagina solo recibe tiempos, tamano y una seccion de solo
//! lectura con los fotogramas; nunca el archivo.
//!
//! Hay como mucho un proceso de medios por renderer y perfil de aislamiento, de modo que dos
//! sitios no comparten decodificador. Si muere, sus reproductores reciben un error y el
//! siguiente que se abra lanza otro.

use super::mediastream;
use super::mixer::{Listener, Meter, Mixer, Notice};
use crate::graphics::gpu::GpuHost;
use crate::media;
use rsm_media::mime::Formats;
use rsm_media::scale::{Cover, Placement, compose};
use rsm_media::shared::{FrameLayout, FrameReader, SharedBytes};
use rsm_net::Request;
use rsm_protocol::VideoRect;
use rsm_protocol::gpu::{FromGpu, ToGpu};
use rsm_protocol::media::{FromMedia, ToMedia};
use rsm_protocol::{DocumentId, MediaCommand, MediaEvent, PageId, PlayerId, ToRenderer};
use rsm_sys::ipc::{AsyncChannel, IpcError, SharedAccess, SharedMemory};
use rsm_sys::sandbox::{self, MediaProfile, SandboxedProcess};
use std::collections::HashMap;
use std::ffi::OsString;
use std::os::windows::io::AsHandle;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

/// Reproductores abiertos a la vez por pagina.
pub const MAX_PLAYERS_PER_PAGE: usize = 48;
/// Salidas de `AudioContext` abiertas a la vez por pagina. Las demas no suenan: su contexto
/// sigue con su propio reloj.
pub const MAX_AUDIO_OUTPUTS_PER_PAGE: usize = 16;
/// Memoria comprometida maxima de un proceso de medios.
const MEMORY_LIMIT: usize = 2 << 30;
/// Un proceso de medios sin reproductores se conserva este tiempo por si llega otro.
const LINGER: Duration = Duration::from_secs(10);
/// Arranque (ver [`crate::startup`]): sin avanzar en [`START_STALL`], o gastados
/// [`START_CPU_LIMIT`] de CPU propia sin saludar, es un fallo. Con el equipo saturado un
/// arranque sano puede tardar mucho mas de reloj; un tope de reloj (20 s) lo daba por fallido.
const START_STALL: Duration = Duration::from_secs(15);
const START_CPU_LIMIT: Duration = Duration::from_secs(60);
/// Lo que se espera a la lista de formatos tras pedirla a un proceso que ya saludo.
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// Videos de un mismo renderer que decodifican a la vez en el proceso de GPU: una pagina hostil
/// no se queda con los decodificadores (y su memoria de video) de las demas.
const MAX_GPU_VIDEOS_PER_RENDERER: usize = 8;

/// Los demas videos del renderer `host` (no `key`) que decodifican en la GPU, de (renderer,
/// reproductor, en la GPU) de cada uno.
fn busy_on_gpu(players: impl Iterator<Item = (u32, u32, bool)>, host: u32, key: u32) -> usize {
    players.filter(|&(h, k, active)| h == host && k != key && active).count()
}

/// Lo que decodifica por hardware un proceso de GPU.
#[derive(Clone, Copy)]
struct Decodes {
    h264: bool,
    hevc: bool,
    vp9: bool,
}

/// Si el video no tiene otra via que la GPU: HEVC, y VP9 mayor de lo que se decodifica por
/// software.
fn gpu_only(codec: u8, width: u32, height: u32) -> bool {
    codec == rsm_protocol::gpu::VIDEO_CODEC_HEVC || (codec == rsm_protocol::gpu::VIDEO_CODEC_VP9 && !rsm_media::vp9::software_ok(width, height))
}

/// El proceso de GPU en el que abrir un video del perfil `incognito` (siempre el de su perfil, o
/// ninguno), y si solo se puede decodificar alli. HEVC no tiene otra via, ni VP9 por encima de lo
/// que se decodifica por software: se decodifican aunque ahora mismo no se componga por GPU.
fn choose_gpu<G: Clone>(
    gpus: &[Option<G>; 2],
    compositing: [bool; 2],
    incognito: bool,
    codec: u8,
    width: u32,
    height: u32,
    caps: impl Fn(&G) -> Decodes,
) -> Option<(G, bool)> {
    let hevc = codec == rsm_protocol::gpu::VIDEO_CODEC_HEVC;
    let vp9 = codec == rsm_protocol::gpu::VIDEO_CODEC_VP9;
    let only = gpu_only(codec, width, height);
    let composes = compositing[usize::from(incognito)];
    let g = gpus[usize::from(incognito)].as_ref()?;
    let c = caps(g);
    let ok = match (hevc, vp9) {
        (true, _) => c.hevc,
        (_, true) => c.vp9 && (only || composes),
        _ => composes && c.h264,
    };
    ok.then(|| (g.clone(), only))
}

/// Si un renderer con `busy` videos en la GPU puede abrir otro alli.
fn renderer_has_room(busy: usize) -> bool {
    busy < MAX_GPU_VIDEOS_PER_RENDERER
}

/// Lo que el proceso de GPU decodifica, para anunciarlo a los renderers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuCaps {
    /// Ya se sabe (arranco, no hay o no puede), o se recuerda de la sesion anterior.
    pub decided: bool,
    /// El proceso de GPU ya no esta arrancando ([`rsm_media::mime::GPU_READY`]).
    pub ready: bool,
    pub hevc: bool,
    pub vp9: Option<(u32, u32)>,
    pub vp9_10: Option<(u32, u32)>,
}

/// Los formatos de los procesos de medios mas lo que decodifica el proceso de GPU: HEVC, que
/// solo se decodifica por hardware, y VP9 en Media Source Extensions. Cuando ya se sabe que hace
/// el proceso de GPU, [`rsm_media::mime::GPU_DECIDED`]: hasta entonces el renderer espera antes de
/// responder por HEVC o VP9, como Chrome.
pub fn with_gpu(base: &Formats, caps: GpuCaps) -> Formats {
    let mut names = base.names().to_vec();
    if caps.decided {
        names.push(rsm_media::mime::GPU_DECIDED.to_string());
    }
    if caps.ready {
        names.push(rsm_media::mime::GPU_READY.to_string());
    }
    if caps.hevc {
        names.push(rsm_media::mime::codec::HEVC.to_string());
    }
    for (ten_bit, size) in [(false, caps.vp9), (true, caps.vp9_10)] {
        if let Some((w, h)) = size {
            names.push(rsm_media::mime::mse_vp9_name(ten_bit, w, h));
        }
    }
    Formats::new(names)
}

/// Numero de los saltos que da el navegador por su cuenta: la vuelta de `loop`, la vuelta a la
/// posicion de una pausa y la del instante actual al dejar la GPU (los de la pagina empiezan en 1).
const LOOP_SEQ: u32 = 0;
/// Al parar, si el reloj paso de la posicion que vio la pagina en mas que esto (la orden tardo en
/// llegar: con el equipo cargado, decimas de segundo), se vuelve a ella. Menos de un fotograma a
/// 60 fps no se ve: no compensa decodificar de nuevo.
const PAUSE_REWIND: i64 = rsm_media::TICKS / 60;
/// Desde cuanto antes del final se esta ya en el ultimo fotograma: no se salta mas alla.
const END_SLACK: i64 = rsm_media::TICKS / 20;

/// Adonde volver para tener otra vez la imagen de un video que dejo la GPU con su reloj en `at`;
/// `None`, a ninguna parte. No se salta si esta sonando y `unbroken` (su sonido no debe cortarse),
/// ni si esta sonando en su ultimo instante (que termine solo). Parado en el final, el ultimo
/// fotograma.
fn redo_target(at: i64, duration: i64, playing: bool, unbroken: bool) -> Option<i64> {
    let last = if duration > 0 { (duration - END_SLACK).max(0) } else { i64::MAX };
    if playing && (unbroken || at > last) {
        return None;
    }
    Some(at.min(last))
}

/// Si al perder la GPU no se salta: lo saco el navegador con ella sana, la pagina no se ve, o
/// esta sonando (saltar cortaria el sonido; la imagen la recupera el reproductor).
fn keeps_sound(chosen: bool, hidden: bool, sounding: bool) -> bool {
    chosen || hidden || sounding
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Avisos para el hilo de la interfaz.
#[derive(Clone, Debug, PartialEq)]
pub enum HubEvent {
    /// La pagina empezo o dejo de emitir sonido.
    Audible { page: PageId, audible: bool },
    /// Ya se sabe que formatos hay.
    Formats(Formats),
    /// Algun video de la pagina tiene un fotograma nuevo.
    Frame { page: PageId },
}

pub type HubListener = Arc<dyn Fn(HubEvent) + Send + Sync>;

/// Como se lanza el proceso de medios.
#[derive(Clone, Debug, Default)]
pub struct MediaConfig {
    /// Nunca abre el dispositivo de audio: todo va a un sumidero nulo que mide lo que sonaria.
    pub null_audio: bool,
    /// Argumentos que sustituyen a los normales (pruebas con su propio binario).
    pub launch_args: Option<Vec<OsString>>,
    /// Permite el perfil de aislamiento menor que necesitan WebM, VP8 y VP9 (ver
    /// [`MediaProfile::Extensions`]). Apagado por defecto: lo decide el usuario en Configuracion.
    pub extensions: bool,
    /// Pruebas: cuanto puede pasar el arranque sin avanzar (por omision [`START_STALL`]).
    pub start_stall: Option<Duration>,
    /// Pruebas: CPU que puede gastar el arranque (por omision [`START_CPU_LIMIT`]).
    pub start_cpu_limit: Option<Duration>,
}

pub(crate) struct Process {
    /// Unico entre todos los procesos de medios del navegador.
    id: u64,
    pub process: SandboxedProcess,
    pub chan: AsyncChannel,
    /// Desde cuando no tiene reproductores.
    idle: Mutex<Option<Instant>>,
    dead: AtomicBool,
}

impl Process {
    /// Envia un mensaje que no se puede perder ([`AsyncChannel::send_control`]): esperas sin plazo
    /// (abrir y vaciar en la GPU, el `seeked` de la pagina), lo que las acaba (`GpuLost`,
    /// `Close`), la cuenta de fotogramas en camino y avisos que nadie repite (`Frames`,
    /// `GpuReady`, `Visible`). Si ni asi cabe, el proceso no lee lo que se le manda: se termina, y
    /// sus reproductores acaban con error al notarlo su canal.
    pub(crate) fn control(&self, m: &ToMedia) {
        if let Err(IpcError::Unresponsive) = self.chan.send_control(m.encode()) {
            eprintln!("rsmium: el proceso de medios no lee lo que se le manda; se termina");
            let _ = self.process.kill();
        }
    }
}

/// Lo que el proceso de medios pide: numero de descarga, desde donde y hasta donde.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Want {
    pub stream: u32,
    pub offset: u64,
    pub upto: u64,
}

pub(crate) struct Player {
    pub key: u32,
    pub page: PageId,
    /// Documento que lo abrio: sus eventos solo valen para el.
    doc: DocumentId,
    id: PlayerId,
    pub host: u32,
    pub renderer: Arc<SandboxedProcess>,
    chan: Arc<AsyncChannel>,
    pub process: Mutex<Option<Arc<Process>>>,
    pub want: Mutex<Option<Want>>,
    pub cv: Condvar,
    closed: AtomicBool,
    errored: AtomicBool,
    /// Longitud del recurso y duracion, para traducir bytes a tiempo.
    pub length: Mutex<Option<u64>>,
    duration: Mutex<i64>,
    seek: AtomicU32,
    /// Hay un salto de la pagina sin terminar.
    seeking: AtomicBool,
    /// Atributo `loop`: el final vuelve al principio aqui, sin esperar a la pagina.
    looping: AtomicBool,
    /// Ordenes recibidas antes de que hubiera proceso o reloj.
    pub early: Mutex<Early>,
    /// Fotogramas del video, para componerlos en la ventana.
    frames: Mutex<Option<Arc<Mutex<FrameReader<media::Shm>>>>>,
    /// Hacia el hilo que alimenta un reproductor de Media Source Extensions.
    mse: Mutex<Option<std::sync::mpsc::Sender<rsm_protocol::MseOp>>>,
    /// De incognito: decodifica en el proceso de GPU de ese perfil, que no mezcla pixeles con
    /// el normal.
    pub incognito: bool,
    /// Fotograma de la GPU que toca mostrar.
    gpu_frame: Mutex<Option<u32>>,
    /// Su video se decodifica en el proceso de GPU.
    gpu_active: AtomicBool,
    /// Y no tiene otra via (HEVC): no se pasa a software al dejar de componerse por GPU.
    gpu_only: AtomicBool,
    /// Codec cuya apertura solo en la GPU (ver [`gpu_only`]) se rechazo por no haber proceso que
    /// lo decodifique; 0, ninguno. Al haberlo, se le avisa ([`Inner::wake_gpu_only`]) para que lo
    /// reintente.
    gpu_only_waiting: AtomicU8,
    /// Desde cuando esta en la GPU sin componerse alli.
    gpu_unwanted: Mutex<Option<Instant>>,
    /// Ultimo cambio pedido entre GPU y software (para no alternar sin parar).
    gpu_switched: Mutex<Option<Instant>>,
    /// La primera respuesta de la descarga fue opaca (otro origen sin CORS). Las siguientes
    /// (rangos) tienen que ser iguales: si no, la pagina podria leer pixeles de otro origen
    /// que creyo del suyo.
    pub opaque: Mutex<Option<bool>>,
}

/// Un video con ese origen de respuesta puede ir a una textura WebGL: solo si se sabe que no fue
/// opaca.
fn texturable(opaque: Option<bool>) -> bool {
    opaque == Some(false)
}

/// Salida de un `AudioContext`: el anillo lo escribe directamente el renderer de la pagina (no
/// hay proceso de medios) y lo lee el mezclador.
pub(super) struct Output {
    page: PageId,
    id: PlayerId,
    host: u32,
}

/// Tramas del anillo de una salida a `rate` muestras por segundo: un cuarto de segundo, de sobra
/// para lo que el contexto calcula por delante (`rsm_webapi_audio::LEAD`).
fn output_frames(rate: u32) -> usize {
    (rate as usize / 4).next_power_of_two().clamp(1 << 12, 1 << 18)
}

/// Ultimo valor de cada orden que llego antes de tiempo.
#[derive(Default)]
pub(crate) struct Early {
    /// El reproductor ya recibe las ordenes directamente.
    pub open: bool,
    pub playing: bool,
    pub seek: Option<(i64, u32)>,
    pub rate: Option<f32>,
    pub preserves_pitch: Option<bool>,
    pub volume: Option<(f32, bool)>,
    pub hidden: bool,
}

impl Player {
    pub fn tell(&self, event: MediaEvent) {
        // Lleva el documento que abrio el reproductor: el renderer descarta lo que llegue tarde
        // de uno anterior. (`closed` no sirve aqui: un reproductor parado aun avisa de su error.)
        if event.is_valid() {
            let _ = crate::delivery::post(&self.chan, &ToRenderer::MediaEvent { page: self.page, doc: self.doc, player: self.id, event });
        }
    }

    /// Solo se comunica el primer error.
    pub fn fail(&self, code: u8, message: &str) {
        if !self.errored.swap(true, Ordering::AcqRel) {
            self.tell(MediaEvent::Error { code, message: message.chars().take(120).collect() });
        }
    }

    pub fn closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Marca si el video se decodifica en la GPU y, si cambia, se lo dice a la pagina (que asi
    /// solo pide el fotograma al proceso de GPU cuando esta alli). Al dejarla se olvida el
    /// fotograma. Devuelve si estaba activo o tenia fotograma.
    fn set_gpu(&self, on: bool) -> bool {
        let (was, had_frame) = switch_gpu(&self.gpu_active, &self.gpu_frame, on);
        if was != on {
            self.tell(MediaEvent::Decoder { gpu: on });
        }
        was || had_frame
    }

    fn stop(&self) {
        // Con el candado de `want`: quien espera no puede perderse el aviso.
        let g = lock(&self.want);
        self.closed.store(true, Ordering::Release);
        drop(g);
        self.cv.notify_all();
        // Sin el emisor, el hilo de Media Source Extensions sale de su espera en el acto.
        lock(&self.mse).take();
    }

    pub fn close(&self) {
        self.stop();
        if let Some(p) = lock(&self.process).take() {
            p.control(&ToMedia::Close { player: self.key });
        }
    }

    fn to_media(&self, m: &ToMedia) {
        if let Some(p) = &*lock(&self.process) {
            p.control(m);
        }
    }
}

/// Numero del proximo proceso de medios: cada uno tiene el suyo, nunca repetido.
static NEXT_PROCESS: AtomicU64 = AtomicU64::new(1);

/// Si el reproductor ya tiene (o tiene en camino) la memoria de fotogramas de `layout`.
fn has_frames<M: SharedBytes>(current: &Mutex<Option<Arc<Mutex<FrameReader<M>>>>>, layout: FrameLayout) -> bool {
    lock(current).as_ref().is_some_and(|r| lock(r).layout() == layout)
}

/// Marca si el video se decodifica en la GPU (al dejarla se olvida el fotograma). Devuelve si
/// estaba y si tenia fotograma. Con el candado del fotograma: [`show_on_gpu`] no lo fija a medias.
fn switch_gpu(active: &AtomicBool, shown: &Mutex<Option<u32>>, on: bool) -> (bool, bool) {
    let mut frame = lock(shown);
    let had = !on && frame.take().is_some();
    (active.swap(on, Ordering::AcqRel), had)
}

/// Fotograma que el reproductor dice que toca. Falso si el video ya no esta en la GPU: es uno que
/// venia en camino, su flujo se cerro, y componerlo dejaria un hueco donde va la imagen por
/// software.
fn show_on_gpu(active: &AtomicBool, shown: &Mutex<Option<u32>>, frame: u32) -> bool {
    let mut slot = lock(shown);
    let on = active.load(Ordering::Acquire);
    if on {
        *slot = Some(frame);
    }
    on
}

/// Lo que ocupa `key` en `map` es el proceso `id`.
fn is_current<K: Eq + std::hash::Hash, T>(map: &HashMap<K, T>, key: &K, id: u64, id_of: impl Fn(&T) -> u64) -> bool {
    map.get(key).is_some_and(|p| id_of(p) == id)
}

/// Quita de `map` lo que hay en `key` si es el proceso `id` (o, sin `id`, lo que haya).
fn take_same<K: Eq + std::hash::Hash, T>(map: &mut HashMap<K, T>, key: &K, id: Option<u64>, id_of: impl Fn(&T) -> u64) -> Option<T> {
    if id.is_some_and(|id| !is_current(map, key, id, &id_of)) {
        return None;
    }
    map.remove(key)
}

/// Un lanzamiento en curso. Quien llega mientras tanto espera su resultado en vez de lanzar otro.
#[derive(Default)]
struct Launching {
    done: Mutex<Option<Result<Arc<Process>, String>>>,
    cv: Condvar,
    /// Se cerro el renderer (o se apago su perfil) mientras arrancaba: al acabar, se termina.
    cancelled: AtomicBool,
}

/// Nombres de formato del perfil estricto y del de extensiones.
type Probed = (Option<Vec<String>>, Option<Vec<String>>);

/// Contadores del video por GPU de un navegador (diagnostico: modo de prueba). Son suyos y no del
/// proceso: una prueba que leyera los de las que corrieron antes en su binario pasaria sin mirar
/// nada.
#[derive(Default)]
struct GpuCounters {
    /// Paquetes enviados, fotogramas decodificados, fotogramas mostrados y perdidas.
    stats: [AtomicU32; 4],
    /// Fotogramas decodificados por cada proceso de GPU (su pid), los ultimos [`MAX_GPU_PIDS`].
    by_pid: Mutex<Vec<(u32, u32)>>,
    /// Ultimo error de un decodificador del proceso de GPU.
    error: Mutex<String>,
}

const MAX_GPU_PIDS: usize = 16;

impl GpuCounters {
    fn count(&self, i: usize) {
        self.stats[i].fetch_add(1, Ordering::Relaxed);
    }

    fn count_frame(&self, pid: Option<u32>) {
        self.count(1);
        let Some(pid) = pid else { return };
        let mut g = lock(&self.by_pid);
        match g.iter_mut().find(|e| e.0 == pid) {
            Some(e) => e.1 = e.1.saturating_add(1),
            None => {
                if g.len() >= MAX_GPU_PIDS {
                    g.remove(0);
                }
                g.push((pid, 1));
            }
        }
    }
}

pub(crate) struct Inner {
    cfg: MediaConfig,
    gpu_counters: Arc<GpuCounters>,
    processes: Mutex<HashMap<(u32, MediaProfile), Arc<Process>>>,
    /// Lanzamientos en curso, por la misma clave. El arranque puede tardar minutos (ver
    /// [`crate::startup`]) y se espera sin el candado de `processes`: cerrar un renderer o apagar
    /// el perfil de extensiones (desde el hilo de la interfaz) no espera a ningun arranque.
    launching: Mutex<HashMap<(u32, MediaProfile), Arc<Launching>>>,
    players: Mutex<HashMap<u32, Arc<Player>>>,
    /// Salidas de Web Audio, con numeros del mismo espacio que los reproductores (`next`).
    outputs: Mutex<HashMap<u32, Output>>,
    next: AtomicU32,
    listener: HubListener,
    audible: Mutex<HashMap<u32, PageId>>,
    /// Lo que decodifica cada perfil, cuando ya se ha comprobado.
    formats: Mutex<Probed>,
    /// El usuario permite el perfil de extensiones.
    extensions: AtomicBool,
    mixer: Mutex<Option<Arc<Mixer>>>,
    pub muted: Mutex<Vec<PageId>>,
    pub hidden: Mutex<Vec<PageId>>,
    /// El video de la ventana flotante ([`Media::set_floating`]).
    floating: Mutex<Option<(PageId, PlayerId)>>,
    /// Proceso de GPU de cada perfil (normal, incognito), para decodificar video con DXVA.
    gpu: Mutex<[Option<GpuHost>; 2]>,
    /// Lo que decodificaba el proceso de GPU en la sesion anterior ([`MediaHub::remember_gpu`]).
    remembered_gpu: Mutex<Option<GpuCaps>>,
    /// Alguna ventana del perfil (normal, incognito) se presenta por su proceso de GPU: solo
    /// entonces se decodifica H.264 alli (si no, nadie podria componer esos fotogramas).
    gpu_compositing: [AtomicBool; 2],
    /// Videos que solo se decodifican en la GPU (HEVC, VP9 grande) y esperan a que arranque el
    /// proceso de GPU para abrirse.
    /// Esperan lo que dure el arranque, que tiene su propio vigilante por progreso: si acaba sin
    /// proceso, se les contesta que no. Una por reproductor vivo (la ultima que pidio): un proceso
    /// de medios que repita `GpuOpen` no la hace crecer.
    gpu_waiting: Mutex<Vec<GpuWaiting>>,
    /// Hilos `rsm-medios-mse` vivos de este navegador (ver [`MediaHub::mse_threads`]).
    mse_threads: Arc<AtomicUsize>,
}

/// Apertura en la GPU que espera al arranque: reproductor, codec, ancho, alto y configuracion.
type GpuWaiting = (Weak<Player>, (u8, u32, u32, Vec<u8>));

/// Deja en `list` una espera por reproductor vivo: la de `me` sustituye a la que ya tuviera y las
/// de reproductores que ya no existen se quitan.
fn wait_once<T, X>(list: &mut Vec<(Weak<T>, X)>, me: Weak<T>, x: X) {
    list.retain(|(q, _)| q.strong_count() > 0 && !q.ptr_eq(&me));
    list.push((me, x));
}

/// Todos los reproductores del navegador.
pub struct MediaHub {
    inner: Arc<Inner>,
}

impl Inner {
    pub fn mixer(self: &Arc<Self>) -> Arc<Mixer> {
        let mut g = lock(&self.mixer);
        if let Some(m) = &*g {
            return m.clone();
        }
        let weak = Arc::downgrade(self);
        let listener: Listener = Arc::new(move |n| {
            if let Some(i) = weak.upgrade() {
                i.notice(n);
            }
        });
        let m = Arc::new(Mixer::new(self.cfg.null_audio, listener));
        *g = Some(m.clone());
        m
    }

    /// Formatos que se pueden reproducir ahora mismo. WebM solo cuenta con el perfil de
    /// extensiones permitido, que es el unico que lo abre.
    fn current_formats(&self) -> Option<Formats> {
        let g = lock(&self.formats);
        let mut names: Vec<String> = g.0.clone()?.into_iter().filter(|n| n != rsm_media::mime::Container::WebM.name()).collect();
        if self.extensions.load(Ordering::Acquire) {
            for n in g.1.iter().flatten() {
                if !names.contains(n) {
                    names.push(n.clone());
                }
            }
        }
        Some(Formats::new(names))
    }

    fn player(&self, key: u32) -> Option<Arc<Player>> {
        lock(&self.players).get(&key).cloned()
    }

    fn notice(&self, n: Notice) {
        match n {
            Notice::Data { player, enough } => {
                if let Some(p) = self.player(player) {
                    p.tell(MediaEvent::Ready { state: if enough { 4 } else { 2 } });
                }
            }
            Notice::Audible { player, audible } => {
                let found = if audible { self.player(player).map(|p| p.page).or_else(|| lock(&self.outputs).get(&player).map(|o| o.page)) } else { None };
                let mut g = lock(&self.audible);
                let page = match found {
                    Some(page) => {
                        g.insert(player, page);
                        page
                    }
                    None => match g.remove(&player) {
                        Some(p) => p,
                        None => return,
                    },
                };
                let any = g.values().any(|p| *p == page);
                drop(g);
                (self.listener)(HubEvent::Audible { page, audible: any });
            }
        }
    }

    /// Lanza un proceso de medios y espera su saludo.
    fn launch(
        self: &Arc<Self>,
        owner: Option<(u32, MediaProfile)>,
        profile: MediaProfile,
    ) -> Result<(Arc<Process>, std::sync::mpsc::Receiver<FromMedia>), String> {
        // Unico sitio por el que nace un proceso de medios: con el ajuste apagado, el perfil de
        // aislamiento menor no se lanza lo pida quien lo pida.
        if profile == MediaProfile::Extensions && !self.extensions.load(Ordering::Acquire) {
            return Err("el video WebM esta desactivado en la configuracion".into());
        }
        let mut cfg = sandbox::media_config(profile);
        let (arg, env) = match profile {
            MediaProfile::Strict => (media::ARG_STRICT, "estricto"),
            MediaProfile::Extensions => (media::ARG_EXTENSIONS, "extensiones"),
        };
        match &self.cfg.launch_args {
            Some(a) => {
                cfg.args = a.clone();
                cfg.env = vec![(media::ENV_PROFILE.into(), env.into())];
            }
            None => cfg.args = vec![arg.into()],
        }
        cfg.memory_limit = MEMORY_LIMIT;
        cfg.limits = media::channel_limits();
        let (process, chan) = sandbox::launch(&cfg).map_err(|e| e.to_string())?;
        // Decodifica en tiempo real: con el equipo cargado no puede esperar turno como los demas.
        let _ = process.set_realtime_media();
        let (tx, rx) = std::sync::mpsc::channel();
        let weak = Arc::downgrade(self);
        let mut greeted = false;
        // Su hilo lector solo habla por el: no da por muerto ni manda mensajes a otro que ya
        // ocupe su clave (el renderer se cerro y se lanzo otro antes de que este notara su fin).
        let id = NEXT_PROCESS.fetch_add(1, Ordering::Relaxed);
        let chan = chan
            .spawn(move |r| {
                let Some(inner) = weak.upgrade() else { return };
                let m = r.ok().and_then(|b| FromMedia::decode(&b).ok());
                match (m, owner) {
                    (Some(m @ FromMedia::Hello { .. }), _) if !greeted => {
                        greeted = true;
                        let _ = tx.send(m);
                    }
                    (Some(m @ FromMedia::Formats { .. }), None) if greeted => {
                        let _ = tx.send(m);
                    }
                    (Some(m), Some(o)) if greeted => inner.on_message(o, id, m),
                    // Canal roto o mensaje invalido: el proceso deja de ser de fiar.
                    (_, Some(o)) => inner.process_gone(o, Some(id)),
                    (_, None) => {}
                }
            })
            .map_err(|e| e.to_string())?;
        let p = Arc::new(Process { id, process, chan, idle: Mutex::new(None), dead: AtomicBool::new(false) });
        let limits =
            crate::startup::Limits { stall: self.cfg.start_stall.unwrap_or(START_STALL), cpu_limit: self.cfg.start_cpu_limit.unwrap_or(START_CPU_LIMIT) };
        let (got, waited) = crate::startup::wait(&rx, &p.process, 1, limits, &|| true);
        match got.first() {
            Some(FromMedia::Hello { version }) if *version == rsm_protocol::media::MEDIA_PROTOCOL_VERSION => Ok((p, rx)),
            _ => {
                let _ = p.process.kill();
                Err(format!("el proceso de medios no arranco ({waited})"))
            }
        }
    }

    pub fn process(self: &Arc<Self>, key: (u32, MediaProfile)) -> Result<Arc<Process>, String> {
        // Dos reproductores a la vez no deben crear dos procesos: el segundo espera al primero.
        // El arranque se espera sin candados (ver `launching`).
        let (launch, mine) = {
            let g = lock(&self.processes);
            if let Some(p) = g.get(&key).filter(|p| !p.dead.load(Ordering::Acquire)) {
                *lock(&p.idle) = None;
                return Ok(p.clone());
            }
            let mut l = lock(&self.launching);
            match l.get(&key) {
                Some(x) => (x.clone(), false),
                None => {
                    let x = Arc::new(Launching::default());
                    l.insert(key, x.clone());
                    (x, true)
                }
            }
        };
        if !mine {
            let mut done = lock(&launch.done);
            while done.is_none() {
                done = launch.cv.wait(done).unwrap_or_else(|e| e.into_inner());
            }
            return done.clone().unwrap_or_else(|| Err("el proceso de medios no arranco".into()));
        }
        // Si `launch` fallara sin volver (panico), quien espera no debe quedarse colgado.
        struct Finish<'a>(&'a Inner, (u32, MediaProfile), &'a Launching, Option<Result<Arc<Process>, String>>);
        impl Drop for Finish<'_> {
            fn drop(&mut self) {
                let r = self.3.take().unwrap_or_else(|| Err("el proceso de medios no arranco".into()));
                let (r, unwanted) = {
                    let mut g = lock(&self.0.processes);
                    lock(&self.0.launching).remove(&self.1);
                    let cancelled =
                        self.2.cancelled.load(Ordering::Acquire) || (self.1.1 == MediaProfile::Extensions && !self.0.extensions.load(Ordering::Acquire));
                    match r {
                        Ok(p) if cancelled => (Err("el renderer se cerro (o su perfil se apago) mientras arrancaba el proceso de medios".into()), Some(p)),
                        Ok(p) => {
                            g.insert(self.1, p.clone());
                            (Ok(p), None)
                        }
                        Err(e) => (Err(e), None),
                    }
                };
                // Fuera del candado: soltar un proceso espera a su hilo lector, que puede quererlo.
                if let Some(p) = unwanted {
                    let _ = p.process.kill();
                }
                *lock(&self.2.done) = Some(r);
                self.2.cv.notify_all();
            }
        }
        let mut finish = Finish(self, key, &launch, None);
        finish.3 = Some(self.launch(Some(key), key.1).map(|(p, _)| p));
        drop(finish);
        lock(&launch.done).clone().unwrap_or_else(|| Err("el proceso de medios no arranco".into()))
    }

    /// Los lanzamientos en curso que cumplen `f` terminan su proceso al acabar de arrancar.
    fn cancel_launches(&self, f: impl Fn(&(u32, MediaProfile)) -> bool) {
        for (_, x) in lock(&self.launching).iter().filter(|(k, _)| f(k)) {
            x.cancelled.store(true, Ordering::Release);
        }
    }

    /// Lanza ya, en segundo plano, el proceso de medios que `host` pedira en cuanto sepa que
    /// reproduce: crear el proceso aislado (de decenas de milisegundos a segundos con el equipo
    /// cargado) se solapa con la descarga de los primeros bytes o con la espera de las pistas
    /// de un `MediaSource`. Si al final no se usa, se cierra como cualquiera sin reproductores.
    pub(crate) fn prewarm(self: &Arc<Self>, host: u32, profile: MediaProfile) {
        if lock(&self.processes).get(&(host, profile)).is_some_and(|p| !p.dead.load(Ordering::Acquire)) {
            return;
        }
        let inner = self.clone();
        let _ = std::thread::Builder::new().name("rsm-medios-previo".into()).stack_size(256 << 10).spawn(move || {
            let _ = inner.process((host, profile));
        });
    }

    /// El proceso de `key` dejo de ser de fiar: se termina y sus reproductores reciben un error.
    /// Con `id`, solo si es ese proceso (`None`: el que haya).
    fn process_gone(self: &Arc<Self>, key: (u32, MediaProfile), id: Option<u64>) {
        let Some(p) = take_same(&mut lock(&self.processes), &key, id, |p| p.id) else { return };
        p.dead.store(true, Ordering::Release);
        let _ = p.process.kill();
        let players: Vec<Arc<Player>> = lock(&self.players).values().cloned().collect();
        let mixer = self.mixer();
        for x in players {
            let mine = {
                let mut g = lock(&x.process);
                let mine = g.as_ref().is_some_and(|q| Arc::ptr_eq(q, &p));
                if mine {
                    g.take();
                }
                mine
            };
            if mine {
                x.stop();
                mixer.play(x.key, false);
                x.fail(3, "el decodificador se cerro");
            }
        }
        // Quien ejecuta esto es el hilo lector de ese canal: soltarlo aqui seria esperarse a si mismo.
        let _ = std::thread::Builder::new().name("rsm-medios-fin".into()).spawn(move || drop(p));
    }

    /// Mensaje de un proceso de medios. Se valida contra lo que el navegador sabe.
    fn on_message(self: &Arc<Self>, owner: (u32, MediaProfile), id: u64, m: FromMedia) {
        // Solo cuenta el proceso que ocupa su clave: uno viejo que aun no noto su fin, no.
        if !is_current(&lock(&self.processes), &owner, id, |p| p.id) {
            return;
        }
        use FromMedia as F;
        let key = match &m {
            F::Hello { .. } | F::Formats { .. } => return,
            F::Want { player, .. }
            | F::VideoConfig { player, .. }
            | F::Resize { player, .. }
            | F::Metadata { player, .. }
            | F::Ready { player, .. }
            | F::Buffered { player, .. }
            | F::Seeked { player, .. }
            | F::Ended { player }
            | F::Frame { player }
            | F::Error { player, .. }
            | F::GpuOpen { player, .. }
            | F::GpuPacket { player, .. }
            | F::GpuFlush { player, .. }
            | F::GpuDrain { player, .. }
            | F::GpuRelease { player, .. }
            | F::GpuShow { player, .. }
            | F::GpuClose { player } => *player,
        };
        let Some(p) = self.player(key) else { return };
        if p.host != owner.0 {
            return self.process_gone(owner, Some(id));
        }
        let mixer = self.mixer();
        match m {
            F::Want { stream, offset, upto, .. } => {
                *lock(&p.want) = Some(Want { stream, offset, upto });
                p.cv.notify_all();
            }
            F::VideoConfig { width, height, .. } => {
                let Some(layout) = FrameLayout::new(width, height) else { return };
                // Una peticion repetida del mismo tamano no crea otra memoria ni manda otro mensaje:
                // el anterior va de camino y no se pierde.
                if has_frames(&p.frames, layout) {
                    return;
                }
                let len = layout.total_len();
                let Ok(shm) = SharedMemory::create(len) else { return p.fail(3, "memoria de video") };
                let Some(proc) = lock(&p.process).clone() else { return };
                let (Ok(a), Ok(b)) =
                    (shm.share_with(p.renderer.as_handle(), SharedAccess::ReadOnly), shm.share_with(proc.process.as_handle(), SharedAccess::ReadWrite))
                else {
                    return;
                };
                *lock(&p.frames) = FrameReader::new(media::Shm(shm), layout).map(|r| Arc::new(Mutex::new(r)));
                p.tell(MediaEvent::Frames { handle: a.0, len: len as u64, width, height });
                proc.control(&ToMedia::Frames { player: key, handle: b.0, len: len as u64, width, height });
            }
            F::Metadata { duration, width, height, has_audio, has_video, .. } => {
                *lock(&p.duration) = duration;
                mixer.set_tracks(key, has_audio, has_video);
                p.tell(MediaEvent::Metadata { duration, width, height, has_audio, has_video, seekable: lock(&p.length).is_some() });
            }
            F::Ready { state, .. } => p.tell(MediaEvent::Ready { state }),
            F::Resize { width, height, .. } => p.tell(MediaEvent::Resize { width, height }),
            F::Buffered { ranges, .. } => {
                let (Some(total), duration) = (*lock(&p.length), *lock(&p.duration)) else { return };
                if total == 0 || duration <= 0 {
                    return;
                }
                // Aproximacion habitual en descarga progresiva: tiempo proporcional a los bytes.
                let t = |b: u64| (i128::from(b.min(total)) * i128::from(duration) / i128::from(total)) as i64;
                let done = ranges.len() == 1 && ranges[0].0 == 0 && ranges[0].1 >= total;
                p.tell(MediaEvent::Buffered { ranges: ranges.iter().map(|r| (t(r.0), t(r.1))).collect(), done });
            }
            F::Seeked { seq, ticks, .. } => {
                // Solo cuenta el ultimo salto pedido. El 0 es la vuelta de `loop`, que la pagina
                // ya conoce por `Looped`.
                if seq == p.seek.load(Ordering::Acquire) {
                    mixer.seeked(key);
                    if seq != LOOP_SEQ {
                        p.seeking.store(false, Ordering::Release);
                        p.tell(MediaEvent::Seeked { seq, ticks });
                    }
                }
            }
            F::Frame { .. } => (self.listener)(HubEvent::Frame { page: p.page }),
            F::Ended { .. } => {
                // Con `loop`, de vuelta al principio aqui mismo: si la pagina esta ocupada (un
                // script largo), el video sigue en bucle. Si hay un salto suyo en curso, o el
                // recurso no admite saltos, decide la pagina.
                if p.looping.load(Ordering::Acquire) && !p.seeking.load(Ordering::Acquire) && lock(&p.length).is_some() && !p.errored.load(Ordering::Acquire) {
                    p.seek.store(LOOP_SEQ, Ordering::Release);
                    mixer.seek(key, 0);
                    p.to_media(&ToMedia::Seek { player: key, ticks: 0, seq: LOOP_SEQ });
                    p.tell(MediaEvent::Looped {});
                } else {
                    p.tell(MediaEvent::Ended {});
                }
            }
            F::Error { code, message, .. } => {
                mixer.play(key, false);
                p.fail(code, &message);
            }
            F::GpuOpen { codec, width, height, config, .. } => self.gpu_open(&p, codec, width, height, config.0),
            F::GpuPacket { generation, time, duration, key: k, data, .. } => {
                self.gpu_counters.count(0);
                self.to_gpu(&p, ToGpu::VideoPacket { stream: key, generation, time, duration, key: k, data })
            }

            F::GpuFlush { generation, .. } => self.to_gpu(&p, ToGpu::VideoFlush { stream: key, generation }),
            F::GpuDrain { generation, .. } => self.to_gpu(&p, ToGpu::VideoDrain { stream: key, generation }),
            F::GpuRelease { frame, .. } => self.to_gpu(&p, ToGpu::VideoRelease { stream: key, frame }),
            F::GpuClose { .. } => {
                p.set_gpu(false);
                self.to_gpu(&p, ToGpu::VideoClose { stream: key });
            }
            F::GpuShow { frame, .. } => {
                if !show_on_gpu(&p.gpu_active, &p.gpu_frame, frame) {
                    return;
                }
                self.gpu_counters.count(2);
                // El anterior sigue en pantalla hasta la proxima presentacion: el proceso de GPU
                // conserva el que se muestra aunque se suelte.
                if frame > 1 {
                    self.to_gpu(&p, ToGpu::VideoRelease { stream: key, frame: frame - 1 });
                }
                (self.listener)(HubEvent::Frame { page: p.page });
            }
            F::Hello { .. } | F::Formats { .. } => {}
        }
    }

    fn gpu(&self, incognito: bool) -> Option<GpuHost> {
        lock(&self.gpu)[usize::from(incognito)].clone()
    }

    fn compositing(&self, incognito: bool) -> bool {
        self.gpu_compositing[usize::from(incognito)].load(Ordering::Acquire)
    }

    pub(crate) fn gpu_h264(&self, incognito: bool) -> bool {
        self.compositing(incognito) && self.gpu(incognito).is_some_and(|g| g.dxva_h264() || g.dxva_hevc())
    }

    /// Abre el decodificador en el proceso de GPU; sus respuestas van al proceso de medios.
    fn gpu_open(self: &Arc<Self>, p: &Arc<Player>, codec: u8, width: u32, height: u32, config: Vec<u8>) {
        let tell = |p: &Player, m: ToMedia| {
            if let Some(proc) = &*lock(&p.process) {
                proc.control(&m);
            }
        };
        // Sin otra via (HEVC, VP9 por encima de lo que va por software): se decodifica aunque ahora
        // mismo no se componga por GPU.
        let only = gpu_only(codec, width, height);
        // Antes de mirar si hay GPU: si aparece justo despues, `wake_gpu_only` ya lo ve esperando.
        if only {
            p.gpu_only_waiting.store(codec, Ordering::Release);
        }
        // Con el proceso de GPU arrancando (o relanzandose) aun no se sabe si lo decodifica: se
        // espera a que acabe (ver `poll_gpu`).
        if only
            && let Some(g) = self.gpu(p.incognito)
            && g.webgl_available()
            && !g.running()
        {
            g.ensure_started();
            wait_once(&mut lock(&self.gpu_waiting), Arc::downgrade(p), (codec, width, height, config));
            return;
        }
        let gpus = lock(&self.gpu).clone();
        let compositing = [self.compositing(false), self.compositing(true)];
        let caps = |g: &GpuHost| Decodes { h264: g.dxva_h264(), hevc: g.dxva_hevc(), vp9: g.dxva_vp9(false).is_some() };
        let Some((gpu, only)) = choose_gpu(&gpus, compositing, p.incognito, codec, width, height, caps) else {
            return tell(p, ToMedia::GpuOpened { player: p.key, ok: false });
        };
        // Hay GPU que lo decodifica: ya no espera a ningun aviso (tampoco si se rechaza por sitio).
        p.gpu_only_waiting.store(0, Ordering::Release);
        // El sitio se reserva con la cuenta, bajo el mismo cerrojo: dos aperturas a la vez del
        // mismo renderer no pasan las dos con el ultimo hueco.
        {
            let players = lock(&self.players);
            let busy = busy_on_gpu(players.values().map(|q| (q.host, q.key, q.gpu_active.load(Ordering::Acquire))), p.host, p.key);
            if !renderer_has_room(busy) {
                drop(players);
                return tell(p, ToMedia::GpuOpened { player: p.key, ok: false });
            }
            p.gpu_only.store(only, Ordering::Release);
            p.set_gpu(true);
        }
        let weak = Arc::downgrade(p);
        let inner = Arc::downgrade(self);
        let pid = gpu.pid();
        let counters = Arc::clone(&self.gpu_counters);
        let sink: crate::graphics::gpu::VideoSink = Arc::new(move |m: FromGpu| {
            let Some(p) = weak.upgrade() else { return };
            let player = p.key;
            let to = match m {
                FromGpu::VideoOpened { ok, .. } => ToMedia::GpuOpened { player, ok },
                FromGpu::VideoFrame { generation, frame, time, duration, width, height, .. } => {
                    counters.count_frame(pid);
                    ToMedia::GpuFrame { player, generation, frame, time, duration, width, height }
                }
                FromGpu::VideoDrained { generation, .. } => ToMedia::GpuDrained { player, generation },
                m => {
                    if let FromGpu::VideoError { message, .. } = m {
                        *lock(&counters.error) = message;
                    }
                    // Error del decodificador o proceso de GPU perdido: el reproductor sigue por
                    // software y este video deja de componerse desde la GPU. La perdida se cuenta
                    // despues: quien la vea ya ve tambien el salto en curso.
                    let was = p.set_gpu(false);
                    if let Some(inner) = inner.upgrade() {
                        inner.left_gpu(&p, was, false);
                    }
                    return counters.count(3);
                }
            };
            if let Some(proc) = &*lock(&p.process) {
                proc.control(&to);
            }
        });
        if !gpu.open_video(p.key, p.host, codec, width, height, config, sink) {
            tell(p, ToMedia::GpuOpened { player: p.key, ok: false });
        } else if p.closed() {
            // Se cerro mientras se abria: `close` pudo pasar antes de que existiera el flujo.
            p.set_gpu(false);
            gpu.video(ToGpu::VideoClose { stream: p.key });
        }
    }

    /// Avisa a los videos solo de GPU rechazados por falta de ella de que ya la hay. El reproductor
    /// reintenta al recibirlo (y si llega antes del rechazo, lo guarda hasta entonces); un aviso de
    /// mas no abre nada, porque abrir lo decide [`Self::gpu_open`].
    fn wake_gpu_only(&self) {
        let waiting: Vec<Arc<Player>> = lock(&self.players).values().filter(|p| p.gpu_only_waiting.load(Ordering::Acquire) != 0).cloned().collect();
        for p in waiting {
            let codec = p.gpu_only_waiting.load(Ordering::Acquire);
            let can =
                self.gpu(p.incognito).is_some_and(|g| if codec == rsm_protocol::gpu::VIDEO_CODEC_HEVC { g.dxva_hevc() } else { g.dxva_vp9(false).is_some() });
            if can
                && p.gpu_only_waiting.swap(0, Ordering::AcqRel) != 0
                && let Some(proc) = &*lock(&p.process)
            {
                proc.control(&ToMedia::GpuReady { player: p.key });
            }
        }
    }

    fn to_gpu(&self, p: &Arc<Player>, m: ToGpu) {
        let sent = self.gpu(p.incognito).is_some_and(|g| g.video(m));
        // Solo la primera vez: lo que el reproductor mando antes de enterarse no repite el aviso,
        // que llegaria despues de haber vuelto a pedir el decodificador y lo daria por perdido.
        if !sent && p.set_gpu(false) {
            self.left_gpu(p, true, false);
        }
    }

    /// El video deja la GPU: se le dice al reproductor, que sigue por software. `was`: si estaba
    /// alli (lo que dijo `set_gpu(false)`). Sus fotogramas se van con ella y lo que queda es la
    /// imagen de antes de pasar a la GPU, o ninguna: se vuelve al instante actual como en un salto
    /// que la pagina no ve. El reloj espera a que la imagen este, tambien en pausa, y hasta
    /// entonces el video cuenta como en mitad de un salto. `chosen`: lo saca el navegador con la
    /// GPU sana (no se ve o va en una capa): sonando no se toca, sigue en el siguiente fotograma
    /// clave sin cortar el sonido, como en una pestana de fondo. Sonando con sonido tampoco se toca
    /// si se perdio: el reproductor vuelve atras solo la imagen y el sonido sigue.
    fn left_gpu(&self, p: &Player, was: bool, chosen: bool) {
        p.to_media(&ToMedia::GpuLost { player: p.key });
        if !was || p.gpu_only.load(Ordering::Acquire) {
            return;
        }
        let Some(mixer) = lock(&self.mixer).clone() else { return };
        let hidden = lock(&self.hidden).contains(&p.page);
        // Con el candado de las ordenes: un salto de la pagina no se cruza con este.
        let early = lock(&p.early);
        // Con un salto suyo en curso, ese ya trae la imagen; sin saltos posibles, no hay este.
        let seekable = lock(&p.length).is_some() || lock(&p.mse).is_some();
        if !early.open || p.seeking.load(Ordering::Acquire) || p.errored.load(Ordering::Acquire) || p.closed() || !seekable {
            return;
        }
        let Some(at) = mixer.clock(p.key) else { return };
        let playing = mixer.playing(p.key);
        let unbroken = keeps_sound(chosen, hidden, playing && mixer.has_audio(p.key));
        let Some(ticks) = redo_target(at, *lock(&p.duration), playing, unbroken) else { return };
        p.seek.store(LOOP_SEQ, Ordering::Release);
        mixer.seek(p.key, at);
        p.to_media(&ToMedia::Seek { player: p.key, ticks, seq: LOOP_SEQ });
    }

    fn close(&self, key: u32) {
        let Some(p) = lock(&self.players).remove(&key) else { return };
        // Primero se marca cerrado: un `gpu_open` en curso lo ve tras abrir y cierra el flujo.
        p.close();
        // Tambien si aun no habia mostrado nada: el flujo de la GPU existe desde `gpu_open`.
        if p.set_gpu(false)
            && let Some(g) = self.gpu(p.incognito)
        {
            g.video(ToGpu::VideoClose { stream: key });
        }
        let mixer = lock(&self.mixer).clone();
        if let Some(m) = mixer {
            m.remove(key);
        }
    }

    fn close_output(&self, key: u32) {
        if lock(&self.outputs).remove(&key).is_some() {
            let mixer = lock(&self.mixer).clone();
            if let Some(m) = mixer {
                m.remove(key);
            }
        }
    }

    /// Numero nuevo para un reproductor o una salida, que no use ninguno (el contador da la vuelta
    /// tras 2^32). Se pide despues de comprobar el tope de la pagina: lo rechazado no gasta numeros.
    fn new_key(&self) -> u32 {
        loop {
            let k = self.next.fetch_add(1, Ordering::Relaxed);
            if k != 0 && !lock(&self.players).contains_key(&k) && !lock(&self.outputs).contains_key(&k) {
                return k;
            }
        }
    }

    /// Reproductores de la pagina por encima de su tope.
    fn players_full(&self, page: PageId) -> bool {
        lock(&self.players).values().filter(|x| x.page == page).count() >= MAX_PLAYERS_PER_PAGE
    }

    /// Numeros de reproductores y salidas de la pagina.
    fn keys_of(&self, page: PageId) -> Vec<u32> {
        let mut keys: Vec<u32> = lock(&self.players).values().filter(|p| p.page == page).map(|p| p.key).collect();
        keys.extend(lock(&self.outputs).iter().filter(|(_, o)| o.page == page).map(|(k, _)| *k));
        keys.sort_unstable();
        keys
    }
}

impl MediaHub {
    pub fn new(cfg: MediaConfig, listener: HubListener) -> MediaHub {
        let extensions = cfg.extensions;
        MediaHub {
            inner: Arc::new(Inner {
                cfg,
                gpu_counters: Arc::default(),
                processes: Mutex::default(),
                launching: Mutex::default(),
                players: Mutex::default(),
                outputs: Mutex::default(),
                next: AtomicU32::new(1),
                listener,
                audible: Mutex::default(),
                formats: Mutex::new((None, None)),
                extensions: AtomicBool::new(extensions),
                mixer: Mutex::new(None),
                muted: Mutex::default(),
                hidden: Mutex::default(),
                floating: Mutex::default(),
                gpu: Mutex::new([None, None]),
                remembered_gpu: Mutex::default(),
                gpu_compositing: [AtomicBool::new(false), AtomicBool::new(false)],
                gpu_waiting: Mutex::default(),
                mse_threads: Arc::default(),
            }),
        }
    }

    /// Proceso de GPU con el que decodifica video cada perfil: incognito tiene el suyo, asi
    /// que sus videos se decodifican igual que los del normal sin mezclar pixeles con el.
    pub fn set_gpu(&self, incognito: bool, gpu: GpuHost) {
        lock(&self.inner.gpu)[usize::from(incognito)] = Some(gpu);
    }

    /// Lo que decodificaba el proceso de GPU en la sesion anterior: se anuncia mientras el de esta
    /// arranca, y lo que este conteste lo sustituye. Asi la pagina no espera al arranque para
    /// saber si hay HEVC o VP9. Solo cambia lo anunciado: abrir un video sigue esperando al
    /// proceso.
    pub fn remember_gpu(&self, caps: Option<GpuCaps>) {
        *lock(&self.inner.remembered_gpu) = caps;
    }

    /// Abre los videos que esperaban a que arrancara el proceso de GPU de su perfil, si ya acabo de
    /// arrancar (bien o mal). Se llama en cada vuelta del bucle del navegador.
    pub fn poll_gpu(&self) {
        let mut g = lock(&self.inner.gpu_waiting);
        if g.is_empty() {
            return;
        }
        let starting = [false, true].map(|i| self.inner.gpu(i).is_some_and(|g| g.webgl_available() && !g.running()));
        let (wait, list): (Vec<_>, Vec<_>) =
            std::mem::take(&mut *g).into_iter().partition(|(p, _)| p.upgrade().is_some_and(|p| starting[usize::from(p.incognito)]));
        *g = wait;
        drop(g);
        for (p, (codec, width, height, config)) in list {
            if let Some(p) = p.upgrade().filter(|p| !p.closed()) {
                self.inner.gpu_open(&p, codec, width, height, config);
            }
        }
    }

    /// Si alguna ventana del perfil se presenta por su proceso de GPU. Al dejar de haberla, los
    /// videos de ese perfil que se decodificaban alli siguen por software.
    pub fn set_gpu_compositing(&self, incognito: bool, on: bool) {
        if self.inner.gpu_compositing[usize::from(incognito)].swap(on, Ordering::AcqRel) == on {
            return;
        }
        let players: Vec<Arc<Player>> = lock(&self.inner.players).values().filter(|p| p.incognito == incognito).cloned().collect();
        if on {
            // Los que se abrieron por software pasan a la GPU en su siguiente fotograma clave.
            if self.inner.gpu_h264(incognito) {
                for p in players.iter().filter(|p| !p.gpu_active.load(Ordering::Acquire)) {
                    if let Some(proc) = &*lock(&p.process) {
                        proc.control(&ToMedia::GpuReady { player: p.key });
                    }
                }
            }
            return;
        }
        // Los que solo se decodifican en la GPU (HEVC) siguen alli.
        for p in players.into_iter().filter(|p| !p.gpu_only.load(Ordering::Acquire)) {
            if p.set_gpu(false) {
                if let Some(g) = self.inner.gpu(incognito) {
                    g.video(ToGpu::VideoClose { stream: p.key });
                }
                self.inner.left_gpu(&p, true, false);
            }
        }
    }

    /// Ajusta donde se decodifica cada video segun donde se compone: si el navegador lo pone
    /// debajo de la ventana (`composited`), puede ir en la GPU; si lo dibuja el renderer (dentro
    /// de una transformacion o una capa) necesita los fotogramas en memoria, por software.
    pub fn reconcile(&self, composited: impl Fn(PageId, PlayerId) -> bool) {
        // Lo que solo va en la GPU no depende de componerse por ella, solo de que su proceso lo
        // decodifique.
        self.inner.wake_gpu_only();
        let players: Vec<Arc<Player>> =
            lock(&self.inner.players).values().filter(|p| self.inner.compositing(p.incognito) && !p.gpu_only.load(Ordering::Acquire)).cloned().collect();
        for p in players {
            let want = composited(p.page, p.id);
            let active = p.gpu_active.load(Ordering::Acquire);
            if want == active {
                *lock(&p.gpu_unwanted) = None;
                continue;
            }
            // Dejar la GPU solo si dura: un instante sin componerse (un repintado, la ventana
            // esperando una superficie) no pasa el video a software, que se ve como un parpadeo.
            if active {
                let mut since = lock(&p.gpu_unwanted);
                if since.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(1) {
                    continue;
                }
                *since = None;
            }
            let mut last = lock(&p.gpu_switched);
            if last.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
                continue;
            }
            *last = Some(Instant::now());
            drop(last);
            let Some(proc) = lock(&p.process).clone() else { continue };
            if want {
                if self.inner.gpu_h264(p.incognito) {
                    proc.control(&ToMedia::GpuReady { player: p.key });
                }
            } else {
                let was = p.set_gpu(false);
                if let Some(g) = self.inner.gpu(p.incognito) {
                    g.video(ToGpu::VideoClose { stream: p.key });
                }
                self.inner.left_gpu(&p, was, true);
            }
        }
    }

    /// Algun reproductor esta en mitad de un salto, suyo o del navegador (pruebas: la imagen aun
    /// no es la de su posicion).
    pub fn seeking(&self) -> bool {
        lock(&self.inner.mixer).as_ref().is_some_and(|m| m.seeking())
    }

    /// Paquetes enviados a la GPU, fotogramas decodificados y mostrados alli y perdidas, en este
    /// navegador (diagnostico: modo de prueba).
    pub fn gpu_stats(&self) -> [u32; 4] {
        let stats = &self.inner.gpu_counters.stats;
        [0, 1, 2, 3].map(|i| stats[i].load(Ordering::Relaxed))
    }

    /// Fotogramas decodificados por cada proceso de GPU (su pid), como [`Self::gpu_stats`]: que el
    /// video de incognito se decodifica en el suyo.
    pub fn gpu_frames_by_pid(&self) -> Vec<(u32, u32)> {
        lock(&self.inner.gpu_counters.by_pid).clone()
    }

    /// Ultimo error de un decodificador del proceso de GPU, como [`Self::gpu_stats`].
    pub fn gpu_last_error(&self) -> String {
        lock(&self.inner.gpu_counters.error).clone()
    }

    /// Reproductores cuyo video se decodifica ahora en el proceso de GPU.
    pub fn gpu_players(&self) -> usize {
        lock(&self.inner.players).values().filter(|p| p.gpu_active.load(Ordering::Acquire)).count()
    }

    /// Si el reproductor esta reproduciendo (no en pausa).
    pub fn playing(&self, page: PageId, id: PlayerId) -> bool {
        self.find(page, id).is_some_and(|p| self.inner.mixer().playing(p.key))
    }

    /// El video que ensena la ventana flotante: se ve aunque su pagina no, asi que su reloj sigue.
    pub fn set_floating(&self, shown: Option<(PageId, PlayerId)>) {
        let old = std::mem::replace(&mut *lock(&self.inner.floating), shown);
        for (page, id) in old.into_iter().chain(shown) {
            let hidden = shown != Some((page, id)) && lock(&self.inner.hidden).contains(&page);
            if let Some(p) = self.find(page, id) {
                self.inner.mixer().set_hidden(p.key, hidden);
            }
        }
    }

    /// Fotograma en la GPU que hay que componer para este video: (flujo, fotograma).
    pub fn gpu_layer(&self, page: PageId, id: PlayerId) -> Option<(u32, u32)> {
        let p = self.find(page, id)?;
        let f = (*lock(&p.gpu_frame))?;
        Some((p.key, f))
    }

    /// Averigua en segundo plano que formatos hay: crea de verdad cada decodificador dentro de
    /// un proceso de medios de cada perfil permitido, que se cierra al acabar. Avisa con
    /// [`HubEvent::Formats`].
    pub fn probe(&self) {
        let inner = self.inner.clone();
        let _ = std::thread::Builder::new().name("rsm-medios-formatos".into()).spawn(move || {
            for profile in [MediaProfile::Strict, MediaProfile::Extensions] {
                let known = {
                    let g = lock(&inner.formats);
                    if profile == MediaProfile::Strict { g.0.is_some() } else { g.1.is_some() }
                };
                if known {
                    continue;
                }
                let (p, rx) = match inner.launch(None, profile) {
                    Ok(x) => x,
                    Err(e) => {
                        if profile == MediaProfile::Strict {
                            eprintln!("rsmium: no se pudo comprobar que medios se reproducen: {e}");
                        }
                        continue;
                    }
                };
                let _ = p.chan.send(ToMedia::Probe {}.encode());
                let names = match rx.recv_timeout(PROBE_TIMEOUT) {
                    Ok(FromMedia::Formats { formats }) => formats,
                    _ => Vec::new(),
                };
                let _ = p.chan.send(ToMedia::Shutdown {}.encode());
                let _ = p.process.wait(Some(Duration::from_millis(500)));
                let mut g = lock(&inner.formats);
                if profile == MediaProfile::Strict { g.0 = Some(names) } else { g.1 = Some(names) }
            }
            if let Some(f) = inner.current_formats() {
                (inner.listener)(HubEvent::Formats(f));
            }
        });
    }

    pub fn formats(&self) -> Option<Formats> {
        self.inner.current_formats()
    }

    /// Pruebas: lanza un proceso de medios del perfil estricto, espera su saludo como siempre y
    /// lo cierra. El error dice por que no arranco.
    #[doc(hidden)]
    pub fn check_start(&self) -> Result<(), String> {
        let (p, _) = self.inner.launch(None, MediaProfile::Strict)?;
        let _ = p.chan.send(ToMedia::Shutdown {}.encode());
        let _ = p.process.wait(Some(Duration::from_millis(500)));
        let _ = p.process.kill();
        Ok(())
    }

    /// Pide el proceso de medios estricto de un renderer, como al abrir un reproductor
    /// (pruebas del arranque).
    #[doc(hidden)]
    pub fn check_host_start(&self, host: u32) -> Result<(), String> {
        self.inner.process((host, MediaProfile::Strict)).map(|_| ())
    }

    /// Lanzamientos de procesos de medios en curso (pruebas del arranque).
    #[doc(hidden)]
    pub fn launches(&self) -> usize {
        lock(&self.inner.launching).len()
    }

    /// Formatos para un renderer del perfil: los de su proceso de GPU, que es el que decodifica
    /// sus videos. Los dos ven el mismo adaptador, asi que dicen lo mismo y el perfil no se nota
    /// desde la pagina (`isTypeSupported`, `canPlayType`); el de incognito se arranca ya, para
    /// que este decidido cuando su pagina pregunte. Ver [`with_gpu`].
    pub fn renderer_formats(&self, incognito: bool) -> Option<Formats> {
        let f = self.inner.current_formats()?;
        let gpu = self.inner.gpu(incognito);
        if incognito && let Some(g) = &gpu {
            g.ensure_started();
        }
        let caps = match gpu {
            Some(g) if g.decided() => GpuCaps { decided: true, ready: true, hevc: g.dxva_hevc(), vp9: g.dxva_vp9(false), vp9_10: g.dxva_vp9(true) },
            // Arrancando: lo recordado, sin darlo por arrancado.
            Some(_) => lock(&self.inner.remembered_gpu).map_or_else(GpuCaps::default, |c| GpuCaps { decided: true, ready: false, ..c }),
            None => GpuCaps { decided: true, ready: true, ..GpuCaps::default() },
        };
        Some(with_gpu(&f, caps))
    }

    /// Vuelve a anunciar los formatos (cambio en el proceso de GPU).
    pub fn refresh_formats(&self) {
        if let Some(f) = self.inner.current_formats() {
            (self.inner.listener)(HubEvent::Formats(f));
        }
    }

    pub fn extensions(&self) -> bool {
        self.inner.extensions.load(Ordering::Acquire)
    }

    /// Permite o prohibe el perfil de extensiones. Al prohibirlo, sus procesos terminan en el
    /// acto y sus reproductores reciben un error.
    pub fn set_extensions(&self, on: bool) {
        if self.inner.extensions.swap(on, Ordering::AcqRel) == on {
            return;
        }
        if on {
            return self.probe();
        }
        self.inner.cancel_launches(|k| k.1 == MediaProfile::Extensions);
        let keys: Vec<(u32, MediaProfile)> = lock(&self.inner.processes).keys().filter(|k| k.1 == MediaProfile::Extensions).copied().collect();
        for k in keys {
            self.inner.process_gone(k, None);
        }
        if let Some(f) = self.inner.current_formats() {
            (self.inner.listener)(HubEvent::Formats(f));
        }
    }

    /// Abre un reproductor. `request` es la peticion ya construida por el intermediario.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open(
        &self,
        host: u32,
        (page, doc): (PageId, DocumentId),
        id: PlayerId,
        renderer: Arc<SandboxedProcess>,
        chan: Arc<AsyncChannel>,
        source: mediastream::Source,
        request: Request,
        mime: String,
        incognito: bool,
    ) {
        let inner = &self.inner;
        if inner.players_full(page) {
            let event = MediaEvent::Error { code: 4, message: "demasiados reproductores en la pagina".into() };
            let _ = crate::delivery::post(&chan, &ToRenderer::MediaEvent { page, doc, player: id, event });
            return;
        }
        let key = inner.new_key();
        let p = Arc::new(Player {
            key,
            page,
            doc,
            id,
            host,
            renderer,
            chan,
            process: Mutex::new(None),
            want: Mutex::new(None),
            cv: Condvar::new(),
            closed: AtomicBool::new(false),
            errored: AtomicBool::new(false),
            length: Mutex::new(None),
            duration: Mutex::new(-1),
            seek: AtomicU32::new(0),
            seeking: AtomicBool::new(false),
            looping: AtomicBool::new(false),
            early: Mutex::default(),
            frames: Mutex::new(None),
            mse: Mutex::new(None),
            incognito,
            gpu_frame: Mutex::new(None),
            gpu_active: AtomicBool::new(false),
            gpu_only: AtomicBool::new(false),
            gpu_only_waiting: AtomicU8::new(0),
            gpu_unwanted: Mutex::new(None),
            gpu_switched: Mutex::new(Some(Instant::now())),
            opaque: Mutex::new(None),
        });
        lock(&inner.players).insert(key, p.clone());
        let i2 = inner.clone();
        let spawned = std::thread::Builder::new().name("rsm-medios-red".into()).stack_size(512 << 10).spawn(move || {
            if let Err((code, why)) = mediastream::run(&i2, &p, &source, &request, &mime)
                && !p.closed()
            {
                p.fail(code, &why);
            }
        });
        if spawned.is_err() {
            inner.close(key);
        }
    }

    /// Abre un reproductor alimentado por un `MediaSource` de la pagina.
    pub fn open_mse(
        &self,
        host: u32,
        (page, doc): (PageId, DocumentId),
        id: PlayerId,
        renderer: Arc<SandboxedProcess>,
        chan: Arc<AsyncChannel>,
        incognito: bool,
    ) {
        let inner = &self.inner;
        if inner.players_full(page) {
            let event = MediaEvent::Error { code: 4, message: "demasiados reproductores en la pagina".into() };
            let _ = crate::delivery::post(&chan, &ToRenderer::MediaEvent { page, doc, player: id, event });
            return;
        }
        let key = inner.new_key();
        let (tx, rx) = std::sync::mpsc::channel();
        let p = Arc::new(Player {
            key,
            page,
            doc,
            id,
            host,
            renderer,
            chan,
            process: Mutex::new(None),
            want: Mutex::new(None),
            cv: Condvar::new(),
            closed: AtomicBool::new(false),
            errored: AtomicBool::new(false),
            length: Mutex::new(None),
            duration: Mutex::new(-1),
            seek: AtomicU32::new(0),
            seeking: AtomicBool::new(false),
            looping: AtomicBool::new(false),
            early: Mutex::default(),
            frames: Mutex::new(None),
            mse: Mutex::new(Some(tx)),
            incognito,
            gpu_frame: Mutex::new(None),
            gpu_active: AtomicBool::new(false),
            gpu_only: AtomicBool::new(false),
            gpu_only_waiting: AtomicU8::new(0),
            gpu_unwanted: Mutex::new(None),
            gpu_switched: Mutex::new(Some(Instant::now())),
            // Los datos los da la propia pagina.
            opaque: Mutex::new(Some(false)),
        });
        lock(&inner.players).insert(key, p.clone());
        // Los datos los da la propia pagina: no hay respuesta de otro origen.
        p.tell(MediaEvent::Origin { opaque: false });
        let i2 = inner.clone();
        inner.prewarm(host, MediaProfile::Strict);
        // Se cuenta antes de lanzarlo: el hilo vive hasta que suelta `_gone`.
        struct Gone(Arc<AtomicUsize>);
        impl Drop for Gone {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::AcqRel);
            }
        }
        inner.mse_threads.fetch_add(1, Ordering::AcqRel);
        let gone = Gone(inner.mse_threads.clone());
        let spawned = std::thread::Builder::new().name("rsm-medios-mse".into()).stack_size(512 << 10).spawn(move || {
            let _gone = gone;
            if let Err((code, why)) = mediastream::run_mse(&i2, &p, &rx)
                && !p.closed()
            {
                p.fail(code, &why);
            }
        });
        if spawned.is_err() {
            inner.close(key);
        }
    }

    /// Abre la salida `id` de un `AudioContext` de la pagina, a `sample_rate` muestras por segundo
    /// (ya validada). El navegador crea el bloque de control (de solo lectura para el renderer) y
    /// el anillo (lectura y escritura), los comparte solo con el renderer de la pagina y los da al
    /// mezclador, que lee el anillo sin fiarse de lo que haya en el. Sin memoria, o con la pagina
    /// en su tope, no se responde: el contexto sigue con su propio reloj, sin sonar.
    pub fn open_audio(&self, host: u32, (page, doc): (PageId, DocumentId), id: PlayerId, renderer: &SandboxedProcess, chan: &AsyncChannel, sample_rate: u32) {
        let inner = &self.inner;
        // El numero lo elige la pagina: si lo repite, la salida anterior se cierra.
        self.close_output_id(page, id);
        if lock(&inner.outputs).values().filter(|o| o.page == page).count() >= MAX_AUDIO_OUTPUTS_PER_PAGE {
            return;
        }
        let key = inner.new_key();
        lock(&inner.outputs).insert(key, Output { page, id, host });
        let frames = output_frames(sample_rate);
        let shared = (|| {
            let control = SharedMemory::create(rsm_media::shared::CONTROL_LEN).ok()?;
            let ring = SharedMemory::create(rsm_media::shared::ring_len(frames)).ok()?;
            let c = control.share_with(renderer.as_handle(), SharedAccess::ReadOnly).ok()?;
            let r = ring.share_with(renderer.as_handle(), SharedAccess::ReadWrite).ok()?;
            Some((control, ring, c, r))
        })();
        let mixer = inner.mixer();
        let Some((control, ring, c, r)) = shared else { return inner.close_output(key) };
        let len = ring.len() as u64;
        if !mixer.add(key, Arc::new(media::Shm(control)), media::Shm(ring)) {
            return inner.close_output(key);
        }
        mixer.set_stream(key, sample_rate);
        if lock(&inner.muted).contains(&page) {
            mixer.set_tab_muted(key, true);
        }
        let tell = |event: MediaEvent| {
            let _ = crate::delivery::post(chan, &ToRenderer::MediaEvent { page, doc, player: id, event });
        };
        tell(MediaEvent::Control { handle: c.0 });
        tell(MediaEvent::AudioRing { handle: r.0, len });
    }

    fn find_output(&self, page: PageId, id: PlayerId) -> Option<u32> {
        lock(&self.inner.outputs).iter().filter(|(_, o)| o.page == page && o.id == id).map(|(k, _)| *k).max()
    }

    fn close_output_id(&self, page: PageId, id: PlayerId) {
        while let Some(k) = self.find_output(page, id) {
            self.inner.close_output(k);
        }
    }

    fn close_outputs_where(&self, f: impl Fn(&Output) -> bool) {
        let keys: Vec<u32> = lock(&self.inner.outputs).iter().filter(|(_, o)| f(o)).map(|(k, _)| *k).collect();
        for k in keys {
            self.inner.close_output(k);
        }
    }

    /// Hilos del reloj de los medios vivos (pruebas y diagnostico): nunca mas de uno.
    pub fn clock_threads(&self) -> usize {
        lock(&self.inner.mixer).as_ref().map_or(0, |m| m.clock_threads())
    }

    /// Salidas de Web Audio abiertas (pruebas y diagnostico).
    pub fn audio_outputs(&self, page: PageId) -> usize {
        lock(&self.inner.outputs).values().filter(|o| o.page == page).count()
    }

    /// Datos o cambios del `MediaSource` de un reproductor (ya validados).
    pub fn mse(&self, page: PageId, id: PlayerId, op: rsm_protocol::MseOp) {
        if let Some(p) = self.find(page, id)
            && let Some(tx) = &*lock(&p.mse)
        {
            let _ = tx.send(op);
        }
    }

    /// Flujo del proceso de GPU y fotograma que se muestra del video `id` de `page`, si se
    /// decodifica alli (para que WebGL y el lienzo 2D lo lean sin pasar por el renderer). Solo
    /// los videos de esa pagina: el renderer no puede nombrar otros.
    pub fn gpu_frame(&self, page: PageId, id: PlayerId) -> Option<(u32, u32)> {
        let p = self.find(page, id)?;
        if !p.gpu_active.load(Ordering::Acquire) {
            return None;
        }
        let f = (*lock(&p.gpu_frame))?;
        Some((p.key, f))
    }

    /// Como [`Self::gpu_frame`], para copiarlo a una textura WebGL: solo un video de la pagina o
    /// con CORS. De otro origen sin el (respuesta opaca), o sin saberlo aun, no se da: la pagina
    /// ya no lo pide (`texImage2D` de un video contaminado es un `SecurityError`), pero un renderer
    /// comprometido si podria, y luego leer la textura. Sus pixeles para el lienzo 2D si se dan
    /// (ver docs/GPU.md).
    pub fn gpu_texture_frame(&self, page: PageId, id: PlayerId) -> Option<(u32, u32)> {
        let p = self.find(page, id)?;
        if !texturable(*lock(&p.opaque)) {
            return None;
        }
        self.gpu_frame(page, id)
    }

    fn find(&self, page: PageId, id: PlayerId) -> Option<Arc<Player>> {
        // El identificador lo elige la pagina: si lo repite, cuenta el ultimo.
        lock(&self.inner.players).values().filter(|p| p.page == page && p.id == id).max_by_key(|p| p.key).cloned()
    }

    pub fn command(&self, page: PageId, id: PlayerId, c: MediaCommand) {
        let Some(p) = self.find(page, id) else {
            // Una salida de Web Audio solo suena y se para (`resume()` y `suspend()`).
            if let Some(k) = self.find_output(page, id) {
                match c {
                    MediaCommand::Play {} => self.inner.mixer().play(k, true),
                    MediaCommand::Pause { .. } => self.inner.mixer().play(k, false),
                    _ => {}
                }
            }
            return;
        };
        let mixer = self.inner.mixer();
        let mut early = lock(&p.early);
        match c {
            MediaCommand::Seek { seq, .. } => {
                p.seek.store(seq, Ordering::Release);
                p.seeking.store(true, Ordering::Release);
            }
            MediaCommand::Loop { on } => return p.looping.store(on, Ordering::Release),
            _ => {}
        }
        if !early.open {
            match c {
                MediaCommand::Play {} => early.playing = true,
                MediaCommand::Pause { .. } => early.playing = false,
                MediaCommand::Seek { ticks, seq } => early.seek = Some((ticks, seq)),
                MediaCommand::Rate { rate } => early.rate = Some(rate),
                MediaCommand::PreservesPitch { on } => early.preserves_pitch = Some(on),
                MediaCommand::Volume { volume, muted } => early.volume = Some((volume, muted)),
                MediaCommand::Visible { visible } => early.hidden = !visible,
                MediaCommand::Loop { .. } => {}
            }
            return;
        }
        match c {
            MediaCommand::Play {} => {
                mixer.play(p.key, !p.errored.load(Ordering::Acquire));
                // Despierta al reproductor, que en pausa duerme mas.
                p.to_media(&ToMedia::Visible { player: p.key, visible: !early.hidden });
            }
            MediaCommand::Pause { at } => {
                mixer.play(p.key, false);
                // La pagina ya dice que esta parado en `at` (`currentTime`): la imagen tiene que ser
                // esa. Como la vuelta de `loop`, es un salto que la pagina no ve; si hay uno suyo en
                // curso, manda el suyo.
                let past = at >= 0 && mixer.clock(p.key).is_some_and(|c| c > at + PAUSE_REWIND);
                if past && !p.seeking.load(Ordering::Acquire) && lock(&p.length).is_some() && !p.errored.load(Ordering::Acquire) {
                    p.seek.store(LOOP_SEQ, Ordering::Release);
                    mixer.seek(p.key, at);
                    p.to_media(&ToMedia::Seek { player: p.key, ticks: at, seq: LOOP_SEQ });
                }
            }
            MediaCommand::Seek { ticks, seq } => {
                mixer.seek(p.key, ticks);
                p.to_media(&ToMedia::Seek { player: p.key, ticks, seq });
            }
            MediaCommand::Rate { rate } => mixer.set_rate(p.key, rate),
            MediaCommand::PreservesPitch { on } => mixer.set_preserves_pitch(p.key, on),
            MediaCommand::Volume { volume, muted } => mixer.set_volume(p.key, volume, muted),
            MediaCommand::Visible { visible } => {
                early.hidden = !visible;
                p.to_media(&ToMedia::Visible { player: p.key, visible });
            }
            MediaCommand::Loop { .. } => {}
        }
    }

    pub fn close(&self, page: PageId, id: PlayerId) {
        while let Some(p) = self.find(page, id) {
            self.inner.close(p.key);
        }
        self.close_output_id(page, id);
    }

    fn close_where(&self, f: impl Fn(&Player) -> bool) {
        let keys: Vec<u32> = lock(&self.inner.players).values().filter(|p| f(p)).map(|p| p.key).collect();
        for k in keys {
            self.inner.close(k);
        }
    }

    /// La pagina cambio de documento.
    pub fn close_page(&self, page: PageId) {
        self.close_where(|p| p.page == page);
        self.close_outputs_where(|o| o.page == page);
    }

    /// La pagina se cerro: tampoco se recuerda si estaba en silencio.
    pub fn forget_page(&self, page: PageId) {
        self.close_page(page);
        lock(&self.inner.muted).retain(|p| *p != page);
        lock(&self.inner.hidden).retain(|p| *p != page);
    }

    /// El renderer termino: sus procesos de medios tambien.
    pub fn close_host(&self, host: u32) {
        self.close_where(|p| p.host == host);
        self.inner.cancel_launches(|k| k.0 == host);
        self.close_outputs_where(|o| o.host == host);
        let gone: Vec<Arc<Process>> = {
            let mut g = lock(&self.inner.processes);
            let keys: Vec<_> = g.keys().filter(|k| k.0 == host).copied().collect();
            keys.iter().filter_map(|k| g.remove(k)).collect()
        };
        for p in gone {
            let _ = p.process.kill();
        }
    }

    pub fn set_page_muted(&self, page: PageId, muted: bool) {
        {
            let mut g = lock(&self.inner.muted);
            g.retain(|p| *p != page);
            if muted {
                g.push(page);
            }
        }
        for k in self.inner.keys_of(page) {
            self.inner.mixer().set_tab_muted(k, muted);
        }
    }

    /// La pagina se oculto o volvio a verse.
    pub fn set_page_visible(&self, page: PageId, visible: bool) {
        {
            let mut g = lock(&self.inner.hidden);
            g.retain(|p| *p != page);
            if !visible {
                g.push(page);
            }
        }
        let floating = *lock(&self.inner.floating);
        let keys: Vec<(u32, bool)> = lock(&self.inner.players).values().filter(|p| p.page == page).map(|p| (p.key, floating == Some((page, p.id)))).collect();
        for (k, floating) in keys {
            self.inner.mixer().set_hidden(k, !visible && !floating);
        }
    }

    /// Compone los videos de una pagina por debajo de lo que esta pinto. `over` son los
    /// pixeles de la pagina (BGRA premultiplicado, filas de `width` pixeles): donde son
    /// transparentes se ve el video. `cover` recuerda donde no lo son. Se escribe en `out` solo la zona `zone` (x, y, ancho y
    /// alto, en pixeles de la pagina), que en `out` empieza desplazada `origin`.
    #[allow(clippy::too_many_arguments)]
    pub fn composite(
        &self,
        page: PageId,
        layers: &[VideoRect],
        over: &[u8],
        width: usize,
        cover: &mut Cover,
        zone: (i32, i32, i32, i32),
        out: &mut [u8],
        stride: usize,
        origin: (i32, i32),
    ) {
        let height = (over.len() / 4).checked_div(width).unwrap_or(0);
        let mut line: Vec<u8> = Vec::new();
        for l in layers {
            let x0 = l.area.x.max(zone.0).max(l.dest.x).max(0);
            let y0 = l.area.y.max(zone.1).max(l.dest.y).max(0);
            let x1 = (l.area.x + l.area.width).min(zone.0 + zone.2).min(l.dest.x + l.dest.width).min(width as i32);
            let y1 = (l.area.y + l.area.height).min(zone.1 + zone.3).min(l.dest.y + l.dest.height).min(height as i32);
            let at = Placement { dest: (l.dest.x, l.dest.y, l.dest.width, l.dest.height), clip: (x0, y0, x1, y1) };
            let source = self.find(page, l.player).and_then(|p| lock(&p.frames).clone());
            let mut reader = source.as_ref().map(|s| lock(s));
            compose(reader.as_deref_mut(), &at, over, width, cover, out, stride, origin, &mut line);
        }
    }

    /// Termina los procesos que llevan un rato sin reproductores.
    pub fn housekeeping(&self, now: Instant) {
        let Ok(mut g) = self.inner.processes.try_lock() else { return };
        if g.is_empty() {
            return;
        }
        let players: Vec<Arc<Player>> = lock(&self.inner.players).values().cloned().collect();
        let used: Vec<usize> = players.iter().filter_map(|p| lock(&p.process).as_ref().map(|q| Arc::as_ptr(q) as usize)).collect();
        // Uno recien pedido puede no constar aun en su reproductor: el plazo lo protege.
        let expired: Vec<_> = g
            .iter()
            .filter(|(_, p)| {
                let mut idle = lock(&p.idle);
                if used.contains(&(Arc::as_ptr(p) as usize)) {
                    *idle = None;
                    return false;
                }
                now.duration_since(*idle.get_or_insert(now)) > LINGER
            })
            .map(|(k, _)| *k)
            .collect();
        let gone: Vec<Arc<Process>> = expired.iter().filter_map(|k| g.remove(k)).collect();
        // Soltar un proceso espera a su hilo lector, que puede querer este mismo candado.
        drop(g);
        for p in gone {
            let _ = p.process.kill();
        }
    }

    /// Procesos de medios vivos del perfil de extensiones.
    pub fn extension_processes(&self) -> usize {
        lock(&self.inner.processes).keys().filter(|k| k.1 == MediaProfile::Extensions).count()
    }

    /// Hilos que alimentan reproductores de Media Source Extensions de este navegador (pruebas y
    /// pagina de estado).
    pub fn mse_threads(&self) -> usize {
        self.inner.mse_threads.load(Ordering::Acquire)
    }

    /// Procesos de medios vivos: identificador, memoria privada y residente.
    pub fn processes(&self) -> Vec<(u32, u64, u64)> {
        let g = lock(&self.inner.processes);
        g.values().map(|p| (p.process.pid(), p.process.memory_usage().unwrap_or_default())).map(|(pid, m)| (pid, m.private_bytes, m.working_set)).collect()
    }

    /// Termina a la fuerza los procesos de medios (pruebas de robustez).
    pub fn kill_processes(&self) {
        for p in lock(&self.inner.processes).values() {
            let _ = p.process.kill();
        }
    }

    /// Cifras de los reproductores de una pagina (pruebas y diagnostico).
    pub fn meters(&self, page: PageId) -> Vec<Meter> {
        let mixer = self.inner.mixer();
        self.inner.keys_of(page).into_iter().filter_map(|k| mixer.meter(k)).collect()
    }
}

impl Drop for MediaHub {
    fn drop(&mut self) {
        self.close_where(|_| true);
        self.inner.cancel_launches(|_| true);
        self.close_outputs_where(|_| true);
        let all: Vec<Arc<Process>> = lock(&self.inner.processes).drain().map(|(_, p)| p).collect();
        for p in all {
            let _ = p.process.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un proceso que acaba solo se quita a si mismo: si su clave ya es de otro (el renderer se
    /// cerro y se lanzo uno nuevo), ese sigue. Sin decir cual, se quita el que haya.
    #[test]
    fn a_dying_process_only_removes_itself() {
        // Proceso 1, el viejo, ya fuera; el 2 ocupa su clave. Se mira por su numero, como en
        // `processes`.
        let id = |p: &u64| *p;
        let mut map = HashMap::from([(7u32, 2u64)]);
        assert!(!is_current(&map, &7, 1, id), "los mensajes del viejo no cuentan");
        assert!(is_current(&map, &7, 2, id));
        assert_eq!(take_same(&mut map, &7, Some(1), id), None);
        assert_eq!(map.get(&7), Some(&2), "quito al nuevo");
        assert_eq!(take_same(&mut map, &8, Some(1), id), None);
        assert_eq!(take_same(&mut map, &7, Some(2), id), Some(2));
        assert!(map.is_empty());
        map.insert(7, 1);
        assert_eq!(take_same(&mut map, &7, None, id), Some(1));
        assert!(map.is_empty());
    }

    /// Al dejar la GPU se vuelve al instante actual, parado o sonando, salvo lo que no debe
    /// cortarse (lo que suena sin haberse perdido nada a la vista) o saltar al final de lo que
    /// esta acabando.
    #[test]
    fn leaving_the_gpu_returns_to_the_current_instant() {
        let s = rsm_media::TICKS;
        for playing in [false, true] {
            assert_eq!(redo_target(2 * s, 10 * s, playing, false), Some(2 * s));
            assert_eq!(redo_target(2 * s, -1, playing, false), Some(2 * s), "sin duracion conocida (Media Source)");
        }
        assert_eq!(redo_target(2 * s, 10 * s, false, true), Some(2 * s), "parado: nada que cortar");
        assert_eq!(redo_target(2 * s, 10 * s, true, true), None, "sonando sin deber cortarse");
        assert_eq!(redo_target(10 * s, 10 * s, false, false), Some(10 * s - END_SLACK), "parado en el final: el ultimo");
        assert_eq!(redo_target(10 * s, 10 * s, true, false), None, "acabando: que termine solo");
    }

    /// Perder la GPU sonando con sonido no salta (cortaria el audio); parado, o sin sonido, si.
    #[test]
    fn losing_the_gpu_while_sounding_does_not_seek() {
        let s = rsm_media::TICKS;
        let lost = |playing: bool, audio: bool| redo_target(2 * s, 10 * s, playing, keeps_sound(false, false, playing && audio));
        assert_eq!(lost(true, true), None);
        assert_eq!(lost(true, false), Some(2 * s), "sin sonido, la imagen se rehace con un salto");
        assert_eq!(lost(false, true), Some(2 * s), "parado: hay que pintar la imagen");
    }

    /// Solo un video que se sabe no opaco va a una textura WebGL: ni uno opaco ni uno del que aun
    /// no se sabe (la respuesta no ha llegado).
    /// El proceso de medios aun no se entero de que el video dejo la GPU y manda otro `GpuShow`:
    /// no vuelve a dejar un fotograma que componer (se veia negro donde iba el video).
    #[test]
    fn a_late_gpu_show_is_ignored() {
        let (active, shown) = (AtomicBool::new(false), Mutex::new(None));
        assert_eq!(switch_gpu(&active, &shown, true), (false, false));
        assert!(show_on_gpu(&active, &shown, 1));
        assert_eq!(switch_gpu(&active, &shown, false), (true, true));
        assert!(!show_on_gpu(&active, &shown, 2));
        assert_eq!(*lock(&shown), None);
        // De vuelta en la GPU, los de despues si cuentan.
        switch_gpu(&active, &shown, true);
        assert!(show_on_gpu(&active, &shown, 1));
        assert_eq!(*lock(&shown), Some(1));
    }

    /// Pedir otra vez la memoria de fotogramas del mismo tamano no manda otra respuesta: un
    /// proceso de medios no llena el canal repitiendo la peticion.
    #[test]
    fn a_repeated_frame_request_is_not_answered_twice() {
        let (small, big) = (FrameLayout::new(64, 64).unwrap(), FrameLayout::new(128, 72).unwrap());
        let current = Mutex::new(None);
        assert!(!has_frames::<media::Shm>(&current, small));
        let shm = SharedMemory::create(small.total_len()).unwrap();
        *lock(&current) = FrameReader::new(media::Shm(shm), small).map(|r| Arc::new(Mutex::new(r)));
        assert!(has_frames(&current, small));
        assert!(!has_frames(&current, big));
    }

    #[test]
    fn only_known_non_opaque_videos_are_texturable() {
        assert!(texturable(Some(false)));
        assert!(!texturable(Some(true)));
        assert!(!texturable(None));
    }

    /// Un proceso de medios que repite la apertura de un mismo video mientras arranca el proceso
    /// de GPU no hace crecer la lista: queda la ultima. Y las de reproductores cerrados se van.
    #[test]
    fn one_gpu_wait_per_live_player() {
        let (a, b) = (Arc::new(1u32), Arc::new(2u32));
        let mut list = Vec::new();
        for i in 0..100 {
            wait_once(&mut list, Arc::downgrade(&a), i);
        }
        wait_once(&mut list, Arc::downgrade(&b), 7);
        assert_eq!(list.len(), 2, "una por reproductor");
        assert!(list.iter().any(|(p, x)| p.ptr_eq(&Arc::downgrade(&a)) && *x == 99), "la ultima que pidio");
        drop(b);
        wait_once(&mut list, Arc::downgrade(&a), 100);
        assert_eq!(list.len(), 1, "la del cerrado se quita");
        assert_eq!(list[0].1, 100);
    }

    /// Un video de incognito se abre en el proceso de GPU de incognito y uno normal en el normal,
    /// nunca en el del otro perfil aunque el suyo no este; cada uno con si compone su perfil.
    #[test]
    fn videos_open_on_their_own_profiles_gpu() {
        use rsm_protocol::gpu::{VIDEO_CODEC_H264, VIDEO_CODEC_HEVC, VIDEO_CODEC_VP9};
        let all = |_: &&str| Decodes { h264: true, hevc: true, vp9: true };
        let both = [Some("normal"), Some("incognito")];
        for codec in [VIDEO_CODEC_H264, VIDEO_CODEC_HEVC, VIDEO_CODEC_VP9] {
            assert_eq!(choose_gpu(&both, [true; 2], false, codec, 640, 360, all).map(|g| g.0), Some("normal"));
            assert_eq!(choose_gpu(&both, [true; 2], true, codec, 640, 360, all).map(|g| g.0), Some("incognito"));
            assert_eq!(choose_gpu(&[Some("normal"), None], [true; 2], true, codec, 640, 360, all), None, "sin el suyo, en ninguno");
            assert_eq!(choose_gpu(&[None, Some("incognito")], [true; 2], false, codec, 640, 360, all), None);
        }
        // Componer es de cada perfil: H.264 y el VP9 que cabe por software solo si compone el suyo.
        assert!(choose_gpu(&both, [false, true], true, VIDEO_CODEC_H264, 640, 360, all).is_some());
        assert!(choose_gpu(&both, [true, false], true, VIDEO_CODEC_H264, 640, 360, all).is_none());
        assert!(choose_gpu(&both, [true, false], true, VIDEO_CODEC_VP9, 640, 360, all).is_none());
        // HEVC y el VP9 4K, solo en la GPU: aunque no componga.
        assert_eq!(choose_gpu(&both, [false; 2], true, VIDEO_CODEC_HEVC, 640, 360, all), Some(("incognito", true)));
        assert_eq!(choose_gpu(&both, [false; 2], false, VIDEO_CODEC_VP9, 3840, 2160, all), Some(("normal", true)));
        assert_eq!(choose_gpu(&both, [true; 2], false, VIDEO_CODEC_VP9, 640, 360, all), Some(("normal", false)));
        // Lo que no decodifica el suyo no se abre.
        let none = |_: &&str| Decodes { h264: false, hevc: false, vp9: false };
        for codec in [VIDEO_CODEC_H264, VIDEO_CODEC_HEVC, VIDEO_CODEC_VP9] {
            assert!(choose_gpu(&both, [true; 2], true, codec, 3840, 2160, none).is_none());
        }
    }

    /// Lo que se anuncia depende solo de la GPU (no hay perfil que lo cambie) y lleva la marca
    /// de decidido solo cuando ya se sabe.
    /// El noveno video de un renderer no va a la GPU; los de otros renderers, los que no estan
    /// en la GPU y el propio reproductor no cuentan.
    #[test]
    fn gpu_videos_per_renderer_are_bounded() {
        assert!(renderer_has_room(0) && renderer_has_room(MAX_GPU_VIDEOS_PER_RENDERER - 1));
        assert!(!renderer_has_room(MAX_GPU_VIDEOS_PER_RENDERER));
        let n = MAX_GPU_VIDEOS_PER_RENDERER as u32;
        let mine: Vec<(u32, u32, bool)> = (1..=n).map(|k| (7, k, true)).collect();
        assert_eq!(busy_on_gpu(mine.iter().copied(), 7, 100), MAX_GPU_VIDEOS_PER_RENDERER);
        assert!(!renderer_has_room(busy_on_gpu(mine.iter().copied(), 7, 100)), "el noveno");
        // Reabrir uno que ya esta en la GPU no se cuenta a si mismo.
        assert!(renderer_has_room(busy_on_gpu(mine.iter().copied(), 7, 1)));
        let others = (1..=n).map(|k| (8, k, true)).chain((1..=n).map(|k| (7, 100 + k, false)));
        assert_eq!(busy_on_gpu(others, 7, 100), 0);
    }

    #[test]
    fn gpu_formats_for_renderers() {
        let base = Formats::new(vec!["mp4".into(), "h264".into()]);
        let starting = with_gpu(&base, GpuCaps::default());
        assert_eq!(starting.names(), base.names());
        assert!(!starting.gpu_decided());
        let caps = GpuCaps { decided: true, ready: true, hevc: true, vp9: Some((8192, 8192)), vp9_10: None };
        let f = with_gpu(&base, caps);
        assert!(f.gpu_decided() && f.gpu_ready() && f.has(rsm_media::mime::codec::HEVC));
        // Lo recordado dice lo mismo, pero sin dar el proceso por arrancado.
        let remembered = with_gpu(&base, GpuCaps { ready: false, ..caps });
        assert!(remembered.gpu_decided() && !remembered.gpu_ready() && remembered.has(rsm_media::mime::codec::HEVC));
        assert_eq!(f.vp9_hardware(false), Some((8192, 8192)));
        assert_eq!(f.vp9_hardware(true), None);
        assert!(f.mse_webm("video/webm; codecs=\"vp9\""));
    }

    /// Cuando el contador da la vuelta, los numeros nuevos saltan el 0 y los que siguen en uso: una
    /// salida nueva nunca reemplaza a otra viva.
    #[test]
    fn new_keys_skip_zero_and_keys_in_use() {
        let hub = MediaHub::new(MediaConfig::default(), Arc::new(|_| {}));
        let inner = &hub.inner;
        for k in [u32::MAX, 1] {
            lock(&inner.outputs).insert(k, Output { page: 1, id: 1, host: 1 });
        }
        inner.next.store(u32::MAX, Ordering::Relaxed);
        assert_eq!(inner.new_key(), 2);
        assert_eq!(inner.new_key(), 3);
    }
}
