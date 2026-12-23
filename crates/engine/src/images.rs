//! Almacen de imagenes de una pagina.
//!
//! De cada imagen se conservan los bytes recibidos; los pixeles se decodifican en otro hilo,
//! al tamano con el que se dibujan, la primera vez que hace falta pintarla, y se descartan al
//! superar el presupuesto empezando por las que llevan mas tiempo sin verse. Las animadas
//! tienen un hilo propio solo mientras son visibles.

use crate::host::Waker;
use crate::limits::*;
use crate::pool;
use crate::svg::{self, SvgSize};
use rsm_gfx::{Builder, DisplayList, IRect, Transform};
use rsm_image::Limits;
use rsm_text::{FontDb, TextShaper};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, TryRecvError, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const LIMITS: Limits = Limits { max_pixels: 40_000_000, max_bytes: 160 << 20, max_dimension: 32768 };
/// Retardo de los fotogramas que piden 10 ms o menos, como en los demas navegadores.
const DEFAULT_DELAY: Duration = Duration::from_millis(100);

type Bitmap = Arc<rsm_gfx::Image>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Status {
    Loading,
    Ready,
    Failed,
}

/// Trabajo terminado en otro hilo.
enum Done {
    Pixels { url: String, size: (u32, u32), image: Option<Bitmap> },
    Svg { url: String, doc: Option<(SvgSize, DisplayList)> },
}

struct Player {
    frames: Receiver<(Bitmap, Duration)>,
    due: Instant,
    /// Ancho y alto pedidos, que el hilo consulta en cada fotograma.
    size: Arc<AtomicU64>,
    over: bool,
}

struct Entry {
    status: Status,
    buf: Vec<u8>,
    data: Arc<[u8]>,
    size: Option<SvgSize>,
    vector: Option<Arc<DisplayList>>,
    is_svg: bool,
    animated: bool,
    bitmap: Option<Bitmap>,
    /// SVG rasterizado a su tamano natural para `drawImage` (aparte del de la pantalla, que
    /// tiene el tamano con que se ve).
    natural_svg: Option<Bitmap>,
    /// Tamano para el que se pidio `bitmap`.
    made_for: (u32, u32),
    pending: Option<(u32, u32)>,
    /// Los datos no se pueden decodificar.
    broken: bool,
    player: Option<Player>,
    seen: u64,
    held: bool,
    /// La respuesta fue opaca (otro origen sin CORS) o aun no se sabe: sus pixeles ensucian
    /// un lienzo.
    opaque: bool,
}

pub(crate) struct Images {
    entries: HashMap<Rc<str>, Entry>,
    frame: u64,
    data_bytes: usize,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    waker: Waker,
    alive: Arc<AtomicBool>,
    fonts: Arc<FontDb>,
    visible: bool,
    /// Imagenes que han pasado a estar listas.
    pub ready: u64,
}

/// Novedades tras [`Images::poll`].
#[derive(Default)]
pub(crate) struct News {
    /// Imagenes cuyo estado o tamano natural cambio.
    pub sizes: Vec<Rc<str>>,
    pub redraw: bool,
}

impl Drop for Images {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
    }
}

impl Images {
    pub fn new(fonts: Arc<FontDb>, waker: Waker, visible: bool) -> Self {
        let (tx, rx) = channel();
        Self { entries: HashMap::new(), frame: 0, data_bytes: 0, tx, rx, waker, alive: Arc::new(AtomicBool::new(true)), fonts, visible, ready: 0 }
    }

    /// La usa un estilo: se conserva aunque ningun elemento la tenga.
    pub fn hold(&mut self, url: &str) {
        if let Some(e) = self.entries.get_mut(url) {
            e.held = true;
        }
    }

    /// Descarta las que no estan en `used` ni las usa un estilo. Las que aun se descargan
    /// siguen: su peticion esta en curso.
    pub fn keep(&mut self, used: &HashSet<Rc<str>>) {
        let mut freed = 0;
        self.entries.retain(|k, e| {
            let stay = e.held || e.status == Status::Loading || e.pending.is_some() || used.contains(k);
            if !stay {
                freed += e.data.len() + e.buf.len();
            }
            stay
        });
        self.data_bytes = self.data_bytes.saturating_sub(freed);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Memoria de una imagen.
    pub fn bytes_of(&self, url: &str) -> usize {
        self.entries.get(url).map_or(0, |e| e.data.len() + e.bitmap.as_ref().map_or(0, |b| b.bytes()))
    }

    /// Registra una imagen. Devuelve `true` si es nueva y hay que pedirla. Con `retry`, una que
    /// fallo se vuelve a pedir.
    pub fn add(&mut self, url: &Rc<str>, retry: bool) -> bool {
        if retry && self.entries.get(url).is_some_and(|e| e.status == Status::Failed && !e.held) {
            self.entries.remove(url);
        }
        if self.entries.contains_key(url) || self.entries.len() >= MAX_IMAGES {
            return false;
        }
        self.entries.insert(
            url.clone(),
            Entry {
                status: Status::Loading,
                buf: Vec::new(),
                data: Arc::new([]),
                size: None,
                vector: None,
                is_svg: false,
                animated: false,
                bitmap: None,
                natural_svg: None,
                made_for: (0, 0),
                pending: None,
                broken: false,
                player: None,
                seen: 0,
                held: false,
                opaque: true,
            },
        );
        true
    }

    pub fn contains(&self, url: &str) -> bool {
        self.entries.contains_key(url)
    }

    /// Estado y tamano natural en px de imagen.
    pub fn info(&self, url: &str) -> Option<(Status, Option<SvgSize>)> {
        self.entries.get(url).map(|e| (e.status, e.size))
    }

    /// Tipo de la respuesta que trae la imagen.
    pub fn set_opaque(&mut self, url: &str, opaque: bool) {
        if let Some(e) = self.entries.get_mut(url).filter(|e| e.status == Status::Loading) {
            e.opaque = opaque;
        }
    }

    /// Sus pixeles se pueden leer desde la pagina (respuesta del propio origen o con CORS).
    pub fn origin_clean(&self, url: &str) -> bool {
        self.entries.get(url).is_some_and(|e| !e.opaque)
    }

    /// Anade datos. Devuelve `true` si con ellos se conoce por fin el tamano.
    pub fn receive(&mut self, url: &str, data: &[u8]) -> bool {
        let Some(e) = self.entries.get_mut(url).filter(|e| e.status == Status::Loading) else { return false };
        if e.buf.len() + data.len() > MAX_IMAGE_BYTES || self.data_bytes + data.len() > IMAGE_DATA_BUDGET {
            self.fail(url);
            return true;
        }
        self.data_bytes += data.len();
        e.buf.extend_from_slice(data);
        if e.size.is_none()
            && let Ok(i) = rsm_image::read_info(&e.buf)
        {
            e.size = Some(natural(i.width, i.height));
            return true;
        }
        false
    }

    fn fail(&mut self, url: &str) {
        if let Some(e) = self.entries.get_mut(url) {
            self.data_bytes = self.data_bytes.saturating_sub(e.buf.len() + e.data.len());
            e.buf = Vec::new();
            e.data = Arc::new([]);
            e.status = Status::Failed;
        }
    }

    /// Fin de la descarga. `svg` indica que el servidor lo declara como tal.
    pub fn finish(&mut self, url: &Rc<str>, ok: bool, svg: bool) {
        let Some(e) = self.entries.get_mut(url).filter(|e| e.status == Status::Loading) else { return };
        if !ok {
            return self.fail(url);
        }
        e.data = std::mem::take(&mut e.buf).into();
        match rsm_image::read_info(&e.data) {
            Ok(i) => {
                e.size = Some(natural(i.width, i.height));
                e.animated = i.animated;
                e.status = Status::Ready;
                self.ready += 1;
            }
            Err(_) if svg || looks_like_svg(&e.data) => {
                e.is_svg = true;
                let (data, fonts, name) = (e.data.clone(), self.fonts.clone(), url.to_string());
                self.run(move || {
                    let shaper = TextShaper::new(fonts, 256 << 10);
                    let doc = svg::load(&data, &shaper).map(|s| (s.size, s.list));
                    Done::Svg { url: name, doc }
                });
            }
            Err(_) => self.fail(url),
        }
    }

    fn run(&self, job: impl FnOnce() -> Done + Send + 'static) {
        let (tx, waker, alive) = (self.tx.clone(), self.waker.clone(), self.alive.clone());
        pool::spawn(move || {
            if alive.load(Ordering::Relaxed) && tx.send(job()).is_ok() {
                waker();
            }
        });
    }

    /// Hay pixeles encargados a otro hilo que aun no han llegado (tambien el primer fotograma de
    /// una animacion que ya se reproduce).
    pub fn decoding(&self) -> bool {
        self.entries.values().any(|e| e.pending.is_some() || e.player.as_ref().is_some_and(|p| !p.over) && e.bitmap.is_none())
    }

    /// Alguna imagen espera a que otro hilo termine de analizarla.
    pub fn analyzing(&self) -> bool {
        self.entries.values().any(|e| e.is_svg && e.status == Status::Loading)
    }

    /// Pixeles para dibujar la imagen entera con `w` x `h` pixeles fisicos. Si aun no los hay
    /// los encarga, y mientras tanto devuelve los anteriores.
    pub fn bitmap(&mut self, url: &str, w: f32, h: f32) -> Option<Bitmap> {
        let used = self.pixel_bytes();
        let frame = self.frame;
        let e = self.entries.get_mut(url)?;
        if e.status != Status::Ready || e.broken {
            return None;
        }
        e.seen = frame;
        let (nw, nh) = e.size?.concrete();
        let mut want = if e.is_svg {
            let k = (4096.0 / w.max(h).max(1.0)).min(1.0);
            (w * k, h * k)
        } else if w >= nw || h >= nh {
            (nw, nh)
        } else {
            (w, h)
        };
        // Si lo visible no cabe en el presupuesto, se decodifica con la mitad de detalle.
        if used > IMAGE_PIXEL_BUDGET && e.bitmap.is_none() {
            want = (want.0 / 2.0, want.1 / 2.0);
        }
        let size = (want.0.round().clamp(1.0, 32768.0) as u32, want.1.round().clamp(1.0, 32768.0) as u32);
        if e.animated {
            if self.visible {
                self.play(url, size);
            }
            return self.entries.get(url)?.bitmap.clone();
        }
        // Una copia algo mayor sirve: evita rehacerla en cada paso de una animacion de tamano.
        let have = e.made_for;
        let enough = e.bitmap.is_some() && (have == size || (have.0 >= size.0 && have.1 >= size.1 && have.0 <= size.0.saturating_mul(2) && !e.is_svg));
        if !enough && e.pending != Some(size) && e.pending.is_none() {
            e.pending = Some(size);
            let name = url.to_string();
            if let Some(v) = e.vector.clone() {
                self.run(move || Done::Pixels { image: rasterize(&v, (nw, nh), size), url: name, size });
            } else {
                let data = e.data.clone();
                self.run(move || Done::Pixels { image: decode(&data, (nw as u32, nh as u32), size), url: name, size });
            }
        }
        self.entries.get(url)?.bitmap.clone()
    }

    /// Pixeles de la imagen a su tamano natural (`drawImage`): si aun no los hay, se decodifican
    /// en el acto y se guardan para la pagina.
    pub fn natural_bitmap(&mut self, url: &str) -> Option<Bitmap> {
        let e = self.entries.get_mut(url)?;
        if e.status != Status::Ready || e.broken {
            return None;
        }
        if e.is_svg {
            // Como en Chrome: a su tamano natural, aunque no este en la pagina (`new Image()`).
            if let Some(b) = &e.natural_svg {
                return Some(b.clone());
            }
            let (v, (nw, nh)) = (e.vector.clone()?, e.size?.concrete());
            let k = (4096.0 / nw.max(nh).max(1.0)).min(1.0);
            let size = ((nw * k).round().clamp(1.0, 32768.0) as u32, (nh * k).round().clamp(1.0, 32768.0) as u32);
            let b = rasterize(&v, (nw, nh), size)?;
            e.natural_svg = Some(b.clone());
            return Some(b);
        }
        let (nw, nh) = e.size?.concrete();
        let size = (nw.round().clamp(1.0, 32768.0) as u32, nh.round().clamp(1.0, 32768.0) as u32);
        if let Some(b) = &e.bitmap
            && (b.width, b.height) == size
        {
            return Some(b.clone());
        }
        if e.animated {
            return e.bitmap.clone();
        }
        let b = decode(&e.data, size, size)?;
        e.bitmap = Some(b.clone());
        e.made_for = size;
        Some(b)
    }

    fn play(&mut self, url: &str, size: (u32, u32)) {
        let playing = self.entries.values().filter(|e| e.player.is_some()).count();
        let waker = self.waker.clone();
        let Some(e) = self.entries.get_mut(url) else { return };
        let packed = u64::from(size.0) << 32 | u64::from(size.1);
        if let Some(p) = &e.player {
            p.size.store(packed, Ordering::Relaxed);
            return;
        }
        if playing >= MAX_PLAYERS && e.bitmap.is_some() {
            return;
        }
        let shared = Arc::new(AtomicU64::new(packed));
        let (tx, frames) = sync_channel(1);
        let (data, target) = (e.data.clone(), shared.clone());
        let spawned = std::thread::Builder::new().name("rsm-anim".into()).stack_size(1 << 20).spawn(move || animate(&data, &target, &tx, &waker));
        if spawned.is_ok() {
            e.player = Some(Player { frames, due: Instant::now(), size: shared, over: false });
        }
    }

    /// Empieza un fotograma: lo que no se pida hasta [`Self::end_frame`] no se ve.
    pub fn begin_frame(&mut self) {
        self.frame += 1;
    }

    /// Detiene las animaciones que no se ven y descarta pixeles hasta caber en el presupuesto.
    pub fn end_frame(&mut self) {
        let frame = self.frame;
        for e in self.entries.values_mut() {
            if e.seen < frame {
                e.player = None;
            }
        }
        let mut used = self.pixel_bytes();
        let seen: usize = self.entries.values().filter(|e| e.seen >= frame).filter_map(|e| e.bitmap.as_ref()).map(|b| b.bytes()).sum();
        if used <= IMAGE_PIXEL_BUDGET && used - seen <= IMAGE_IDLE_BUDGET {
            return;
        }
        let mut idle: Vec<(u64, Rc<str>)> =
            self.entries.iter().filter(|(_, e)| (e.bitmap.is_some() || e.natural_svg.is_some()) && e.seen < frame).map(|(k, e)| (e.seen, k.clone())).collect();
        idle.sort_unstable();
        for (_, k) in idle {
            if used <= IMAGE_PIXEL_BUDGET * 3 / 4 && used - seen <= IMAGE_IDLE_BUDGET * 3 / 4 {
                break;
            }
            if let Some(e) = self.entries.get_mut(&k) {
                for b in [e.bitmap.take(), e.natural_svg.take()].into_iter().flatten() {
                    used = used.saturating_sub(b.bytes());
                }
            }
        }
    }

    /// Con la pagina oculta no hay animaciones ni pixeles.
    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        if !visible {
            for e in self.entries.values_mut() {
                e.player = None;
                e.bitmap = None;
                e.natural_svg = None;
            }
        }
    }

    /// Recoge lo que terminaron los otros hilos y avanza las animaciones.
    pub fn poll(&mut self, now: Instant) -> News {
        let mut news = News::default();
        while let Ok(d) = self.rx.try_recv() {
            match d {
                Done::Pixels { url, size, image } => {
                    let visible = self.visible;
                    let Some(e) = self.entries.get_mut(&*url) else { continue };
                    e.pending = None;
                    e.broken = image.is_none();
                    if visible {
                        e.bitmap = image;
                        e.made_for = size;
                    }
                    news.redraw = true;
                }
                Done::Svg { url, doc } => {
                    let Some((key, e)) = self.entries.get_key_value(&*url).map(|(k, _)| k.clone()).and_then(|k| Some((k.clone(), self.entries.get_mut(&k)?)))
                    else {
                        continue;
                    };
                    match doc {
                        Some((size, list)) => {
                            e.size = Some(size);
                            e.vector = Some(Arc::new(list));
                            e.status = Status::Ready;
                            self.ready += 1;
                            self.data_bytes = self.data_bytes.saturating_sub(e.data.len());
                            e.data = Arc::new([]);
                        }
                        None => self.fail(&key),
                    }
                    news.sizes.push(key);
                }
            }
        }
        for e in self.entries.values_mut() {
            let Some(p) = e.player.as_mut().filter(|p| !p.over && p.due <= now) else { continue };
            match p.frames.try_recv() {
                Ok((image, delay)) => {
                    e.bitmap = Some(image);
                    p.due = now + delay;
                    news.redraw = true;
                }
                Err(TryRecvError::Disconnected) => p.over = true,
                Err(TryRecvError::Empty) => {}
            }
        }
        news
    }

    /// Cuando toca el siguiente fotograma de alguna animacion.
    pub fn next_due(&self, now: Instant) -> Option<Instant> {
        // Si ya vencio, el hilo avisara al tener el fotograma.
        self.entries.values().filter_map(|e| e.player.as_ref()).filter(|p| !p.over && p.due > now).map(|p| p.due).min()
    }

    fn pixel_bytes(&self) -> usize {
        self.entries.values().flat_map(|e| e.bitmap.iter().chain(e.natural_svg.iter())).map(|b| b.bytes()).sum()
    }

    pub fn memory(&self) -> usize {
        self.data_bytes + self.pixel_bytes()
    }
}

fn natural(w: u32, h: u32) -> SvgSize {
    SvgSize { width: Some(w as f32), height: Some(h as f32), ratio: None }
}

pub(crate) fn looks_like_svg(data: &[u8]) -> bool {
    let head = String::from_utf8_lossy(&data[..data.len().min(1024)]);
    let t = head.trim_start_matches(['\u{feff}', ' ', '\n', '\r', '\t']);
    t.starts_with("<svg") || ((t.starts_with("<?xml") || t.starts_with("<!")) && head.contains("<svg"))
}

/// Decodifica al tamano pedido: primero con la reduccion del formato y despues exacta.
pub(crate) fn decode(data: &[u8], natural: (u32, u32), size: (u32, u32)) -> Option<Bitmap> {
    let fits = |d: u32| natural.0 / d >= size.0 && natural.1 / d >= size.1;
    let denom = [8u8, 4, 2].into_iter().find(|d| fits(u32::from(*d))).unwrap_or(1);
    let img = rsm_image::decode_scaled(data, &LIMITS, denom).ok()?;
    to_bitmap(&img.rgba, (img.width, img.height), size)
}

/// Pasa de RGBA a BGRA, reduciendo a `size` si es menor.
fn to_bitmap(rgba: &[u8], from: (u32, u32), size: (u32, u32)) -> Option<Bitmap> {
    let mut px = if size.0 < from.0 && size.1 < from.1 { shrink(rgba, from, size) } else { rgba.to_vec() };
    for p in px.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    let (w, h) = if size.0 < from.0 && size.1 < from.1 { size } else { from };
    rsm_gfx::Image::new(w, h, px)
}

/// Reduccion por areas: cada pixel es la media de los que cubre, con sus fracciones.
fn shrink(src: &[u8], from: (u32, u32), to: (u32, u32)) -> Vec<u8> {
    let (sw, sh, w, h) = (from.0 as usize, from.1 as usize, to.0 as usize, to.1 as usize);
    // Por cada posicion de destino: primera de origen y pesos en 1/65536.
    let spans = |s: usize, d: usize| -> Vec<(usize, Vec<u32>)> {
        let k = s as f64 / d as f64;
        (0..d)
            .map(|i| {
                let (a, b) = (i as f64 * k, ((i + 1) as f64 * k).min(s as f64));
                let first = a.floor() as usize;
                let last = (b.ceil() as usize).clamp(first + 1, s);
                let mut w: Vec<u32> = (first..last).map(|j| (((b.min((j + 1) as f64) - a.max(j as f64)).max(0.0) / (b - a)) * 65536.0) as u32).collect();
                // El redondeo se compensa en el primero para que sumen justo uno.
                let sum: u32 = w.iter().sum();
                w[0] += 65536 - sum.min(65536);
                (first, w)
            })
            .collect()
    };
    let (cols, rows) = (spans(sw, w), spans(sh, h));
    let mut out = vec![0u8; w * h * 4];
    let mut line = vec![0u64; w * 4];
    for (y, (first, weights)) in rows.iter().enumerate() {
        line.fill(0);
        for (j, wy) in weights.iter().enumerate() {
            let row = &src[(first + j) * sw * 4..(first + j + 1) * sw * 4];
            for (x, (fx, wx)) in cols.iter().enumerate() {
                let mut acc = [0u32; 4];
                for (i, k) in wx.iter().enumerate() {
                    let p = &row[(fx + i) * 4..(fx + i) * 4 + 4];
                    for c in 0..4 {
                        // 8 bits por 16 de peso: cabe en 32 bits.
                        acc[c] += u32::from(p[c]) * (k >> 2);
                    }
                }
                for c in 0..4 {
                    line[x * 4 + c] += u64::from(acc[c]) * u64::from(*wy);
                }
            }
        }
        for (o, v) in out[y * w * 4..(y + 1) * w * 4].iter_mut().zip(&line) {
            *o = ((v + (1 << 29)) >> 30).min(255) as u8;
        }
    }
    out
}

pub(crate) fn rasterize(list: &DisplayList, natural: (f32, f32), size: (u32, u32)) -> Option<Bitmap> {
    let t = Transform::scale(size.0 as f32 / natural.0.max(1e-3), size.1 as f32 / natural.1.max(1e-3));
    let mut b = Builder::new();
    b.push_transform(t);
    let mut out = b.finish();
    out.fonts = list.fonts.clone();
    out.images = list.images.clone();
    // El constructor cerro la transformacion: su contenido va dentro.
    out.items.splice(1..1, list.items.iter().cloned());
    // Una sola copia reducida del rasterizador basta para los trabajos de un hilo.
    static RASTER: Mutex<Option<rsm_gfx::Renderer>> = Mutex::new(None);
    let mut g = RASTER.lock().unwrap_or_else(|p| p.into_inner());
    let r = g.get_or_insert_with(|| rsm_gfx::Renderer::new(rsm_gfx::RenderOptions { threads: 1, ..Default::default() }, 1 << 20, 1 << 18));
    let stride = size.0 as usize * 4;
    let mut px = vec![0u8; stride * size.1 as usize];
    r.render(&out, &mut px, size.0, size.1, stride, &[IRect::new(0, 0, size.0 as i32, size.1 as i32)]);
    rsm_gfx::Image::new(size.0, size.1, px)
}

/// Hilo de una imagen animada. Termina cuando la pagina deja de escuchar.
fn animate(data: &[u8], size: &AtomicU64, tx: &SyncSender<(Bitmap, Duration)>, waker: &Waker) {
    let Ok(mut a) = rsm_image::Animation::new(data, &LIMITS) else { return };
    let loops = a.loop_count();
    let mut pass = 0;
    loop {
        let mut frames = 0u32;
        while let Ok(Some(f)) = a.next_frame() {
            frames += 1;
            let s = size.load(Ordering::Relaxed);
            let Some(b) = to_bitmap(f.rgba, (f.width, f.height), ((s >> 32) as u32, s as u32)) else { return };
            let delay = if f.delay_ms <= 10 { DEFAULT_DELAY } else { Duration::from_millis(u64::from(f.delay_ms)) };
            if tx.send((b, delay)).is_err() {
                return;
            }
            waker();
        }
        pass += 1;
        if frames < 2 || (loops != 0 && pass >= loops) {
            return;
        }
        a.rewind();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrink_keeps_average() {
        // Tablero de 4x4 reducido a 1x1 y a 3x3.
        let src: Vec<u8> = (0..16).flat_map(|i| [if (i + i / 4) % 2 == 0 { 255 } else { 0 }, 100, 0, 255]).collect();
        let one = shrink(&src, (4, 4), (1, 1));
        assert!((126..=129).contains(&one[0]) && one[1] == 100 && one[3] == 255, "{one:?}");
        let three = shrink(&src, (4, 4), (3, 3));
        assert!(three.chunks(4).all(|p| (99..=101).contains(&p[1]) && p[3] >= 254), "{three:?}");
    }

    #[test]
    fn svg_sniffing() {
        assert!(looks_like_svg(b"\n<svg xmlns='x'>"));
        assert!(looks_like_svg(b"<?xml version='1.0'?><svg/>"));
        assert!(!looks_like_svg(b"<html><body>"));
    }
}
