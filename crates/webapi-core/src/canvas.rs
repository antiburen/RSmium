//! `canvas`: lo que el lienzo comparte con el resto del nucleo y con WebGL: las superficies de
//! pixeles de cada `<canvas>` y `OffscreenCanvas`, su publicacion al integrador, `ImageData`,
//! `ImageBitmap`, las fuentes de imagen y el paso de todo ello entre hilos. El contexto 2D, sus
//! interfaces y `createImageBitmap` viven en `rsm-webapi-canvas`, que se engancha por `areas`.
//!
//! - Contaminacion: una superficie o un `ImageBitmap` de otro origen sin CORS no deja leer sus
//!   pixeles (`SecurityError`).
//! - Huella digital: las lecturas llevan una perturbacion minima, estable por sitio y sesion (ver
//!   `canvas_style` y [`noise_key`]).
//! - Memoria: [`MAX_CANVAS_BYTES`] de lienzos por pagina; lo que no cabe se comporta como un
//!   lienzo sin pixeles.

use crate::bind::*;
use crate::canvas_api::*;
use crate::canvas_style::*;
use crate::cx::{Cx, Res};
use crate::exc::dom_err;
use crate::obj::ObjData;
use rsm_dom::NodeId;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Lado maximo de un lienzo.
pub const MAX_CANVAS_SIDE: u32 = 32767;

/// Bytes de pixeles de todos los lienzos de una pagina (incluidos sus workers).
pub const MAX_CANVAS_BYTES: usize = 384 << 20;

/// Bytes maximos de un `ImageData`.
pub const MAX_IMAGE_DATA: u64 = 1 << 30;

/// Fotogramas de un `OffscreenCanvas` hacia su `<canvas>` (`transferControlToOffscreen`).
#[doc(hidden)] // interno de rsm-webapi
pub struct Placeholder {
    pub frame: Mutex<Option<Bitmap>>,
    pub fresh: AtomicBool,
}

/// Pixeles de un lienzo, del elemento o de un `OffscreenCanvas`.
pub struct Surface {
    pub backend: Option<Box<dyn CanvasBackend>>,
    pub width: u32,
    pub height: u32,
    pub origin_clean: bool,
    pub node: Option<NodeId>,
    pub dirty: bool,
    pub bytes: usize,
    pub budget: Arc<AtomicUsize>,
    /// Sus pixeles en el fondo de los workers, si es de uno.
    pub charge: rsm_shmem::pool::Charge,
    pub placeholder: Option<Arc<Placeholder>>,
    /// Ya no tiene pixeles: se transfirio.
    pub detached: bool,
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.budget.fetch_sub(self.bytes, Ordering::SeqCst);
    }
}

impl Surface {
    pub fn new(budget: Arc<AtomicUsize>, node: Option<NodeId>) -> Surface {
        let charge = Default::default();
        Surface { backend: None, width: 0, height: 0, origin_clean: true, node, dirty: false, bytes: 0, budget, placeholder: None, detached: false, charge }
    }
    /// Cambia el tamano (y borra), dentro del presupuesto.
    pub fn resize(&mut self, cx: &Cx, w: u32, h: u32) {
        self.width = w;
        self.height = h;
        self.dirty = true;
        self.budget.fetch_sub(self.bytes, Ordering::SeqCst);
        self.bytes = 0;
        self.charge = Default::default();
        let need = w as usize * h as usize * 4;
        let fits = w != 0 && h != 0 && w <= MAX_CANVAS_SIDE && h <= MAX_CANVAS_SIDE && self.budget.load(Ordering::SeqCst) + need <= MAX_CANVAS_BYTES;
        if let Some(charge) = fits.then(|| rsm_shmem::pool::Charge::take(need)).flatten() {
            self.charge = charge;
        } else {
            if need > 0 && w <= MAX_CANVAS_SIDE && h <= MAX_CANVAS_SIDE {
                cx.console(crate::host::ConsoleLevel::Warn, "A canvas was not allocated: the page uses too much canvas memory.");
            }
            self.backend = None;
            return;
        }
        if self.backend.is_none() {
            self.backend = new_backend(cx);
        }
        if let Some(b) = self.backend.as_mut() {
            if b.resize(w, h) {
                self.bytes = need;
                self.budget.fetch_add(need, Ordering::SeqCst);
            } else {
                self.backend = None;
            }
        }
    }
    pub fn snapshot(&self) -> Option<Bitmap> {
        self.backend.as_ref()?.snapshot()
    }
}

pub fn new_backend(cx: &Cx) -> Option<Box<dyn CanvasBackend>> {
    match crate::worker::thread_services(cx) {
        Some(s) => s.canvas_backend(),
        None => cx.host().canvas_backend(),
    }
}

/// Estado de los lienzos de un contexto.
#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct CanvasState {
    pub budget: RefCell<Option<Arc<AtomicUsize>>>,
    /// Lienzo de cada `<canvas>` con contexto.
    pub elements: RefCell<rsm_dom::FastMap<NodeId, Rc<RefCell<Surface>>>>,
    /// `<canvas>` cuyo contenido dibuja un `OffscreenCanvas`.
    pub placeholders: RefCell<Vec<(NodeId, Arc<Placeholder>)>>,
    /// Superficies con dibujo nuevo que publicar al acabar la tarea.
    pub touched: RefCell<Vec<std::rc::Weak<RefCell<Surface>>>>,
    /// Desactiva la perturbacion de lecturas (solo para pruebas de conformidad).
    pub no_noise: std::cell::Cell<bool>,
}

impl CanvasState {
    pub fn budget(&self) -> Arc<AtomicUsize> {
        self.budget.borrow_mut().get_or_insert_with(Arc::default).clone()
    }
    pub fn set_budget(&self, b: Arc<AtomicUsize>) {
        *self.budget.borrow_mut() = Some(b);
    }
    pub fn forget(&self, n: NodeId) {
        self.elements.borrow_mut().remove(&n);
        self.placeholders.borrow_mut().retain(|p| p.0 != n);
    }
}

pub fn touch(cx: &Cx, s: &Rc<RefCell<Surface>>) {
    s.borrow_mut().dirty = true;
    cx.cv.touched.borrow_mut().push(Rc::downgrade(s));
}

/// Publica lo dibujado en esta tarea: los `<canvas>` al integrador y los `OffscreenCanvas`
/// enlazados a su elemento.
#[doc(hidden)] // interno de rsm-webapi
pub fn flush(cx: &Cx) {
    let list = std::mem::take(&mut *cx.cv.touched.borrow_mut());
    for w in list {
        let Some(s) = w.upgrade() else { continue };
        let mut s = s.borrow_mut();
        if !s.dirty {
            continue;
        }
        s.dirty = false;
        let frame = s.snapshot();
        if let Some(p) = &s.placeholder {
            *p.frame.lock().unwrap_or_else(|e| e.into_inner()) = frame;
            p.fresh.store(true, Ordering::SeqCst);
            if let Some(t) = crate::worker::thread_services(cx) {
                t.wake();
            }
        } else if let Some(n) = s.node {
            drop(s);
            cx.with_host(|h, d| h.canvas_frame(d, n, frame));
        }
    }
    poll_placeholders(cx);
}

/// Fotogramas nuevos de `OffscreenCanvas` de otros hilos.
#[doc(hidden)] // interno de rsm-webapi
pub fn poll_placeholders(cx: &Cx) {
    let list: Vec<(NodeId, Arc<Placeholder>)> = cx.cv.placeholders.borrow().clone();
    for (n, p) in list {
        if p.fresh.swap(false, Ordering::SeqCst) {
            let f = p.frame.lock().unwrap_or_else(|e| e.into_inner()).clone();
            cx.with_host(|h, d| h.canvas_frame(d, n, f));
        }
    }
}

/// Algun `OffscreenCanvas` de otro hilo dejo un fotograma.
#[doc(hidden)] // interno de rsm-webapi
pub fn has_fresh_frames(cx: &Cx) -> bool {
    cx.cv.placeholders.borrow().iter().any(|p| p.1.fresh.load(Ordering::SeqCst))
}

/// El `OffscreenCanvas` `v` dibuja un `<canvas>` (`transferControlToOffscreen`).
#[doc(hidden)] // interno de rsm-webapi
pub fn has_placeholder(cx: &Cx, rt: &mut Runtime, v: Value) -> bool {
    offscreen_of(cx, rt, v).is_ok_and(|s| s.borrow().placeholder.is_some())
}

/// Lleva un fotograma de WebGL del `OffscreenCanvas` `v` a su `<canvas>`. Verdadero si lo tiene.
#[doc(hidden)] // interno de rsm-webapi
pub fn to_placeholder(cx: &Cx, rt: &mut Runtime, v: Value, frame: Option<Bitmap>) -> bool {
    let Ok(s) = offscreen_of(cx, rt, v) else { return false };
    let Some(p) = s.borrow().placeholder.clone() else { return false };
    *p.frame.lock().unwrap_or_else(|e| e.into_inner()) = frame;
    p.fresh.store(true, Ordering::SeqCst);
    if let Some(t) = crate::worker::thread_services(cx) {
        t.wake();
    }
    true
}

/// Tamano de un `<canvas>` segun sus atributos.
pub fn element_size(cx: &Cx, n: NodeId) -> (u32, u32) {
    let d = cx.doc();
    // Reglas de HTML para enteros no negativos: `64px` es 64.
    let dim = |a: &str, def: u32| d.attr(n, a).and_then(crate::elements::parse_int).filter(|v| *v >= 0).map_or(def, |v| v.min(u32::MAX as i64) as u32);
    (dim("width", 300), dim("height", 150))
}

/// Lienzo de un `<canvas>`, creado si falta, al dia con su tamano.
pub fn element_surface(cx: &Cx, n: NodeId) -> Rc<RefCell<Surface>> {
    let (w, h) = element_size(cx, n);
    let existing = cx.cv.elements.borrow().get(&n).cloned();
    let s = match existing {
        Some(s) => s,
        None => {
            let s = Rc::new(RefCell::new(Surface::new(cx.cv.budget(), Some(n))));
            cx.cv.elements.borrow_mut().insert(n, s.clone());
            s
        }
    };
    let changed = {
        let b = s.borrow();
        !b.detached && (b.width != w || b.height != h)
    };
    if changed {
        s.borrow_mut().resize(cx, w, h);
        touch(cx, &s);
    }
    s
}

/// Datos de un `OffscreenCanvas`.
#[doc(hidden)] // interno de rsm-webapi
pub struct Offscreen {
    pub surface: Rc<RefCell<Surface>>,
    /// Hay contexto 2D (en la ranura `ctx`).
    pub has_ctx: bool,
}

/// Datos de un `ImageBitmap`: `None` tras `close()` o transferirlo.
#[doc(hidden)] // interno de rsm-webapi
pub struct BitmapData {
    pub image: Option<Bitmap>,
    pub clean: bool,
    /// `premultiplyAlpha` de `createImageBitmap`: `premultiply` (verdadero), `none` (falso) o
    /// `default` (`None`). Lo usa WebGL, que no aplica a un `ImageBitmap` sus propios ajustes.
    pub premul: Option<bool>,
    /// Con `premultiplyAlpha: "none"` desde un `ImageData`, sus pixeles RGBA sin premultiplicar
    /// (fila 0 arriba): la imagen interna esta premultiplicada y pierde el color donde el alfa es 0.
    pub straight: Option<Arc<Vec<u8>>>,
}

/// `premultiplyAlpha` de un `ImageBitmap` y sus pixeles sin premultiplicar si los guarda (`None`
/// si `v` no es un `ImageBitmap`).
#[doc(hidden)] // interno de rsm-webapi
pub fn bitmap_premul(cx: &Cx, rt: &Runtime, v: Value) -> Option<(Option<bool>, Option<Arc<Vec<u8>>>)> {
    let d = cx.obj_data(rt, v)?;
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::Bitmap(b)) => Some((b.premul, b.straight.clone())),
        _ => None,
    }
}

pub enum Source {
    Image(Bitmap, bool),
    /// Aun no disponible: no se dibuja nada.
    NotReady,
    /// Video de otro origen con fotograma, sin sus pixeles a mano: no se dibuja nada, pero el
    /// lienzo queda contaminado igual (la decision es del origen, no de si hubo pixeles).
    Tainted,
}

/// Imagen de un `CanvasImageSource` (sin copiar sus pixeles).
pub fn image_source(cx: &Cx, rt: &mut Runtime, v: Value, what: &str) -> Res<Source> {
    if let Some(n) = cx.node_of(rt, v) {
        let (is_img, is_canvas, is_video, is_svg_image) = {
            let doc = cx.doc();
            let e = doc.element(n);
            (
                e.is_some_and(|e| e.is_html("img")),
                e.is_some_and(|e| e.is_html("canvas")),
                e.is_some_and(|e| e.is_html("video")),
                e.is_some_and(|e| e.namespace == rsm_dom::Namespace::Svg && &*e.name.as_str() == "image"),
            )
        };
        if is_img || is_svg_image || is_video {
            if let Some(src) = cx.with_host(|h, d| h.image_bitmap(d, n)) {
                return Ok(Source::Image(src.bitmap, src.clean));
            }
            if is_video && cx.with_host(|h, d| h.video_tainted(d, n)) {
                return Ok(Source::Tainted);
            }
            let st = cx.with_host(|h, d| h.image_state(d, n));
            if (is_img || is_svg_image) && st.complete && st.natural.is_none() && !st.current_src.is_empty() {
                return Err(dom_err(
                    cx,
                    rt,
                    "InvalidStateError",
                    &format!("Failed to execute '{what}': The HTMLImageElement provided is in the 'broken' state."),
                ));
            }
            return Ok(Source::NotReady);
        }
        if is_canvas {
            let (w, h) = element_size(cx, n);
            if w == 0 || h == 0 {
                return Err(dom_err(
                    cx,
                    rt,
                    "InvalidStateError",
                    &format!("Failed to execute '{what}': The image argument is a canvas element with a width or height of 0."),
                ));
            }
            // Lienzo WebGL: su dibujo (el lienzo WebGL nunca queda contaminado).
            if let Some(b) = (crate::areas::areas().webgl_snapshot)(cx, rt, v)? {
                return Ok(Source::Image(b, true));
            }
            let s = cx.cv.elements.borrow().get(&n).cloned();
            return Ok(match s.map(|s| (s.borrow().snapshot(), s.borrow().origin_clean)) {
                Some((Some(b), clean)) => Source::Image(b, clean),
                _ => blank(w, h).map_or(Source::NotReady, |b| Source::Image(b, true)),
            });
        }
        return Err(cx.type_error(rt, &format!("Failed to execute '{what}': The provided value is not of a supported image source type.")));
    }
    if let Some(d) = cx.obj_data(rt, v) {
        // `OffscreenCanvas` con contexto WebGL: su dibujo.
        if matches!(cx.s.borrow().objs.get(d), Some(ObjData::Offscreen(_)))
            && let Some(b) = (crate::areas::areas().webgl_snapshot)(cx, rt, v)?
        {
            return Ok(Source::Image(b, true));
        }
        let r = match cx.s.borrow().objs.get(d) {
            Some(ObjData::Bitmap(b)) => Some(b.image.clone().map(|i| (i, b.clean))),
            Some(ObjData::Offscreen(o)) => {
                let s = o.surface.borrow();
                if s.detached || s.width == 0 || s.height == 0 {
                    Some(None)
                } else {
                    Some(Some((s.snapshot().or_else(|| blank(s.width, s.height)), s.origin_clean)).and_then(|(b, c)| b.map(|b| (b, c))))
                }
            }
            _ => None,
        };
        match r {
            Some(Some((b, clean))) => return Ok(Source::Image(b, clean)),
            Some(None) => return Err(dom_err(cx, rt, "InvalidStateError", &format!("Failed to execute '{what}': The image source is detached or closed."))),
            None => {}
        }
    }
    Err(cx.type_error(rt, &format!("Failed to execute '{what}': The provided value is not of a supported image source type.")))
}

/// Imagen de una fuente para `texImage2D` de WebGL: mapa y si es del mismo origen. `None` si
/// aun no esta lista.
#[doc(hidden)] // interno de rsm-webapi
pub fn source_bitmap(cx: &Cx, rt: &mut Runtime, v: Value, what: &str) -> Res<Option<(Bitmap, bool)>> {
    Ok(match image_source(cx, rt, v, what)? {
        Source::Image(b, clean) => Some((b, clean)),
        // Sin pixeles: quien la usa rechaza la fuente por `clean` antes de leer el mapa.
        Source::Tainted => blank(1, 1).map(|b| (b, false)),
        Source::NotReady => None,
    })
}

/// Clave de la perturbacion de lecturas del sitio, o `None` si esta desactivada.
#[doc(hidden)] // interno de rsm-webapi
pub fn noise_key(cx: &Cx) -> Option<u64> {
    (!cx.cv.no_noise.get()).then(|| site_key(&site_of(cx)))
}

/// Tamano de un `<canvas>` (para WebGL).
#[doc(hidden)] // interno de rsm-webapi
pub fn canvas_size(cx: &Cx, n: NodeId) -> (u32, u32) {
    element_size(cx, n)
}

/// Mapa transparente (lienzo sin pixeles todavia).
pub fn blank(w: u32, h: u32) -> Option<Bitmap> {
    let n = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    if n > 64 << 20 {
        return None;
    }
    Bitmap::new(w, h, vec![0u8; n].into())
}

pub fn site_of(cx: &Cx) -> String {
    let o = cx.page.borrow().origin();
    o.registrable_domain().map(str::to_string).unwrap_or_else(|| o.serialize())
}

pub fn new_image_data(cx: &Cx, rt: &mut Runtime, w: u32, h: u32, bytes: Option<&[u8]>, proto_call: Option<&CallInfo>) -> HostResult {
    let n = w as u64 * h as u64 * 4;
    if w == 0 || h == 0 {
        return Err(dom_err(cx, rt, "IndexSizeError", "The source width or height is 0."));
    }
    if n > MAX_IMAGE_DATA {
        return Err(cx.range_error(rt, "Out of memory at ImageData creation."));
    }
    let arr = match bytes {
        Some(b) => {
            let buf = rt.array_buffer(b).map_err(|e| cx.jerr(e))?;
            let f = cx.misc(rt, "u8c");
            call(cx, rt, f, Value::UNDEFINED, &[buf])?
        }
        None => {
            let f = cx.misc(rt, "u8cLen");
            call(cx, rt, f, Value::UNDEFINED, &[Value::number(n as f64)])?
        }
    };
    image_data_with(cx, rt, w, h, arr, proto_call)
}

pub fn image_data_with(cx: &Cx, rt: &mut Runtime, w: u32, h: u32, arr: Value, proto_call: Option<&CallInfo>) -> HostResult {
    let c = cx.c().get("ImageData");
    let o = match proto_call {
        Some(call) => cx.new_obj_for(rt, call, c, ObjData::ImageData(w, h))?,
        None => cx.new_obj(rt, c, ObjData::ImageData(w, h))?,
    };
    cx.slot_set(rt, o, "data", arr)?;
    Ok(o)
}

/// (ancho, alto, bytes RGBA) de un `ImageData`.
#[doc(hidden)] // interno de rsm-webapi
pub fn image_data_of(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<(u32, u32, Vec<u8>)>> {
    let Some(d) = cx.obj_data(rt, v) else { return Ok(None) };
    let (w, h) = match cx.s.borrow().objs.get(d) {
        Some(ObjData::ImageData(w, h)) => (*w, *h),
        _ => return Ok(None),
    };
    let data = cx.slot_get(rt, v, "data")?;
    let bytes = rt.buffer_bytes(data).map(|b| b.to_vec()).unwrap_or_default();
    if bytes.len() != w as usize * h as usize * 4 {
        return Ok(None);
    }
    Ok(Some((w, h, bytes)))
}

pub fn new_offscreen(cx: &Cx, rt: &mut Runtime, surface: Rc<RefCell<Surface>>, call: Option<&CallInfo>) -> HostResult {
    let c = cx.c().get("OffscreenCanvas");
    let data = ObjData::Offscreen(Box::new(Offscreen { surface, has_ctx: false }));
    match call {
        Some(call) => cx.new_obj_for(rt, call, c, data),
        None => cx.new_obj(rt, c, data),
    }
}

/// Tamano de un `OffscreenCanvas` (para WebGL).
#[doc(hidden)] // interno de rsm-webapi
pub fn offscreen_dims(cx: &Cx, rt: &mut Runtime, v: Value) -> Option<(u32, u32)> {
    let s = offscreen_of(cx, rt, v).ok()?;
    let b = s.borrow();
    Some((b.width, b.height))
}

pub fn offscreen_of(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Rc<RefCell<Surface>>> {
    let s = cx.obj_data(rt, v).and_then(|d| match cx.s.borrow().objs.get(d) {
        Some(ObjData::Offscreen(o)) => Some(o.surface.clone()),
        _ => None,
    });
    s.ok_or_else(|| cx.type_error(rt, "Illegal invocation"))
}

/// `ImageData` que llega de otro hilo.
pub fn image_data_from(cx: &Cx, rt: &mut Runtime, w: u32, h: u32, rgba: &[u8]) -> HostResult {
    new_image_data(cx, rt, w, h, Some(rgba), None)
}

/// `ImageBitmap` que llega de otro hilo.
pub fn bitmap_from(cx: &Cx, rt: &mut Runtime, img: Option<Bitmap>, clean: bool) -> HostResult {
    new_bitmap(cx, rt, img, clean)
}

pub fn new_bitmap(cx: &Cx, rt: &mut Runtime, img: Option<Bitmap>, clean: bool) -> HostResult {
    if let Some(i) = &img {
        hold_pixels(cx, rt, &i.data, i.data.len())?;
    }
    let c = cx.c().get("ImageBitmap");
    cx.new_obj(rt, c, ObjData::Bitmap(Box::new(BitmapData { image: img, clean, premul: None, straight: None })))
}

/// Los pixeles de un `ImageBitmap` en un worker cuentan en el fondo de los de su pagina.
#[doc(hidden)] // interno de rsm-webapi
pub fn hold_pixels<T: ?Sized + Send + Sync + 'static>(cx: &Cx, rt: &mut Runtime, data: &Arc<T>, len: usize) -> Res<()> {
    let weak = Arc::downgrade(data);
    crate::worker::hold(cx, rt, Arc::as_ptr(data).cast::<u8>() as usize, len, move || weak.strong_count() > 0)
}

/// Saca la superficie de un `OffscreenCanvas` para transferirlo a otro hilo.
pub fn take_offscreen(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<(Option<Box<dyn CanvasBackend>>, u32, u32, bool, Option<Arc<Placeholder>>)> {
    let s = offscreen_of(cx, rt, v)?;
    if cx.slot_get(rt, v, "ctx")?.is_object() {
        return Err(dom_err(cx, rt, "InvalidStateError", "An OffscreenCanvas could not be transferred because it had a rendering context."));
    }
    let mut b = s.borrow_mut();
    if b.detached {
        return Err(dom_err(cx, rt, "DataCloneError", "An OffscreenCanvas could not be transferred because it was detached."));
    }
    b.detached = true;
    let out = (b.backend.take(), b.width, b.height, b.origin_clean, b.placeholder.take());
    b.width = 0;
    b.height = 0;
    b.budget.fetch_sub(b.bytes, Ordering::SeqCst);
    b.bytes = 0;
    b.charge = Default::default();
    Ok(out)
}

/// Recrea un `OffscreenCanvas` transferido desde otro hilo.
pub fn adopt_offscreen(
    cx: &Cx,
    rt: &mut Runtime,
    backend: Option<Box<dyn CanvasBackend>>,
    w: u32,
    h: u32,
    clean: bool,
    placeholder: Option<Arc<Placeholder>>,
) -> HostResult {
    let mut s = Surface::new(cx.cv.budget(), None);
    let need = w as usize * h as usize * 4;
    s.width = w;
    s.height = h;
    s.origin_clean = clean;
    s.placeholder = placeholder;
    if backend.is_some() {
        s.bytes = need;
        s.budget.fetch_add(need, Ordering::SeqCst);
        // Ya existe: si no cabe en el fondo se queda sin contar, que el de la pagina ya lo cuenta.
        s.charge = rsm_shmem::pool::Charge::take(need).unwrap_or_default();
    }
    s.backend = backend;
    new_offscreen(cx, rt, Rc::new(RefCell::new(s)), None)
}

/// Sin rasterizador del integrador, las interfaces del lienzo no existen (no se fingen).
#[doc(hidden)] // interno de rsm-webapi
pub fn hide_if_unsupported(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    if new_backend(cx).is_some() {
        return Ok(());
    }
    let g = rt.global_object();
    for n in [
        "CanvasRenderingContext2D",
        "OffscreenCanvasRenderingContext2D",
        "OffscreenCanvas",
        "Path2D",
        "CanvasGradient",
        "CanvasPattern",
        "TextMetrics",
        "ImageData",
        "ImageBitmap",
        "createImageBitmap",
    ] {
        rt.delete_property(g, n).map_err(|e| cx.jerr(e))?;
    }
    Ok(())
}
