//! `canvas`: el contexto 2D (`CanvasRenderingContext2D` y `OffscreenCanvasRenderingContext2D`),
//! `Path2D`, gradientes, patrones, `ImageData`, `ImageBitmap`, `createImageBitmap`,
//! `OffscreenCanvas` y los metodos de `HTMLCanvasElement`.
//!
//! Este crate guarda el estado y los trazados y decide lo que es de seguridad (contaminacion
//! por origen, huella digital, limites); los pixeles los pone el integrador
//! ([`crate::CanvasBackend`]), que rasteriza las ordenes ya resueltas.
//!
//! - Contaminacion: dibujar una imagen de otro origen sin CORS (o un patron o lienzo ya
//!   contaminados) impide para siempre leer los pixeles de ese lienzo (`SecurityError`).
//! - Huella digital: `getImageData`, `toDataURL`, `toBlob` y `convertToBlob` devuelven los
//!   pixeles con una perturbacion minima, estable por sitio y sesion (ver `canvas_style`).
//! - Memoria: [`MAX_CANVAS_BYTES`] de lienzos por pagina; lo que no cabe se comporta como un
//!   lienzo sin pixeles. `save()` hasta [`MAX_STATE_DEPTH`] niveles.
//!
//! `bitmaprenderer` muestra el `ImageBitmap` transferido escalado al lienzo. WebGL va en su area.
//! No soportado: `captureStream`,
//! regiones de pulsacion, `drawFocusIfNeeded` y `scrollPathIntoView` (no hacen nada),
//! `getTransform` devuelve un objeto con `a`..`f` (no hay `DOMMatrix`), `currentcolor` es negro,
//! `alpha: false` solo pinta el fondo negro inicial, y JPEG se codifica como PNG.

use crate::bind::*;
use crate::canvas_api::*;
use crate::canvas_path::{self as cpath, Builder, IDENTITY};
use crate::canvas_style::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::exc::dom_err;
use crate::obj::ObjData;
use rsm_dom::NodeId;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Lado maximo de un lienzo.
pub const MAX_CANVAS_SIDE: u32 = 32767;
/// Bytes de pixeles de todos los lienzos de una pagina (incluidos sus workers).
pub const MAX_CANVAS_BYTES: usize = 384 << 20;
/// Niveles de `save()`.
pub const MAX_STATE_DEPTH: usize = 1 << 12;
/// Bytes maximos de un `ImageData`.
const MAX_IMAGE_DATA: u64 = 1 << 30;

// ---- superficie ----

/// Fotogramas de un `OffscreenCanvas` hacia su `<canvas>` (`transferControlToOffscreen`).
#[doc(hidden)] // interno de rsm-webapi
pub struct Placeholder {
    frame: Mutex<Option<Bitmap>>,
    fresh: AtomicBool,
}

/// Pixeles de un lienzo, del elemento o de un `OffscreenCanvas`.
pub(crate) struct Surface {
    pub backend: Option<Box<dyn CanvasBackend>>,
    pub width: u32,
    pub height: u32,
    pub origin_clean: bool,
    pub node: Option<NodeId>,
    pub dirty: bool,
    bytes: usize,
    budget: Arc<AtomicUsize>,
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
    fn new(budget: Arc<AtomicUsize>, node: Option<NodeId>) -> Surface {
        Surface { backend: None, width: 0, height: 0, origin_clean: true, node, dirty: false, bytes: 0, budget, placeholder: None, detached: false }
    }
    /// Cambia el tamano (y borra), dentro del presupuesto.
    fn resize(&mut self, cx: &Cx, w: u32, h: u32) {
        self.width = w;
        self.height = h;
        self.dirty = true;
        self.budget.fetch_sub(self.bytes, Ordering::SeqCst);
        self.bytes = 0;
        let need = w as usize * h as usize * 4;
        if w == 0 || h == 0 || w > MAX_CANVAS_SIDE || h > MAX_CANVAS_SIDE || self.budget.load(Ordering::SeqCst) + need > MAX_CANVAS_BYTES {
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
    fn snapshot(&self) -> Option<Bitmap> {
        self.backend.as_ref()?.snapshot()
    }
}

fn new_backend(cx: &Cx) -> Option<Box<dyn CanvasBackend>> {
    match crate::worker::thread_services(cx) {
        Some(s) => s.canvas_backend(),
        None => cx.host().canvas_backend(),
    }
}

/// Estado de los lienzos de un contexto.
#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct CanvasState {
    budget: RefCell<Option<Arc<AtomicUsize>>>,
    /// Lienzo de cada `<canvas>` con contexto.
    elements: RefCell<HashMap<NodeId, Rc<RefCell<Surface>>>>,
    /// `<canvas>` cuyo contenido dibuja un `OffscreenCanvas`.
    placeholders: RefCell<Vec<(NodeId, Arc<Placeholder>)>>,
    /// Superficies con dibujo nuevo que publicar al acabar la tarea.
    touched: RefCell<Vec<std::rc::Weak<RefCell<Surface>>>>,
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

fn touch(cx: &Cx, s: &Rc<RefCell<Surface>>) {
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
fn element_size(cx: &Cx, n: NodeId) -> (u32, u32) {
    let d = cx.doc();
    // Reglas de HTML para enteros no negativos: `64px` es 64.
    let dim = |a: &str, def: u32| d.attr(n, a).and_then(crate::elements::parse_int).filter(|v| *v >= 0).map_or(def, |v| v.min(u32::MAX as i64) as u32);
    (dim("width", 300), dim("height", 150))
}

/// Lienzo de un `<canvas>`, creado si falta, al dia con su tamano.
fn element_surface(cx: &Cx, n: NodeId) -> Rc<RefCell<Surface>> {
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

// ---- estado del contexto ----

/// Estilo de relleno o trazo: color, o gradiente o patron (objetos JS en ranuras).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Style {
    Color([u8; 4]),
    Obj(u64),
}

#[derive(Clone)]
struct St {
    transform: Matrix,
    fill: Style,
    stroke: Style,
    line: StrokeStyle,
    alpha: f32,
    op: CompositeOp,
    shadow_color: [u8; 4],
    shadow_blur: f32,
    shadow_x: f32,
    shadow_y: f32,
    filter: String,
    filters: Vec<CanvasFilter>,
    smoothing: bool,
    quality: u8,
    font: String,
    font_spec: FontSpec,
    /// 0 start, 1 end, 2 left, 3 right, 4 center.
    align: u8,
    baseline: TextBaseline,
    /// 0 inherit, 1 ltr, 2 rtl.
    direction: u8,
    letter_spacing: String,
    word_spacing: String,
    kerning: String,
    stretch: String,
    variant_caps: String,
    rendering: String,
    clip: Option<Arc<Vec<(CanvasPath, bool)>>>,
}

impl Default for St {
    fn default() -> Self {
        let (font_spec, font) = parse_font("10px sans-serif", 10.0).unwrap_or_else(|| {
            (
                FontSpec {
                    families: vec!["sans-serif".into()],
                    size: 10.0,
                    weight: 400.0,
                    italic: false,
                    stretch: 100.0,
                    small_caps: false,
                    letter_spacing: 0.0,
                    word_spacing: 0.0,
                    lang: None,
                },
                "10px sans-serif".into(),
            )
        });
        St {
            transform: IDENTITY,
            fill: Style::Color([0, 0, 0, 255]),
            stroke: Style::Color([0, 0, 0, 255]),
            line: StrokeStyle { width: 1.0, cap: 0, join: 0, miter_limit: 10.0, dashes: Vec::new(), dash_offset: 0.0 },
            alpha: 1.0,
            op: CompositeOp::SourceOver,
            shadow_color: [0, 0, 0, 0],
            shadow_blur: 0.0,
            shadow_x: 0.0,
            shadow_y: 0.0,
            filter: "none".into(),
            filters: Vec::new(),
            smoothing: true,
            quality: 0,
            font,
            font_spec,
            align: 0,
            baseline: TextBaseline::Alphabetic,
            direction: 0,
            letter_spacing: "0px".into(),
            word_spacing: "0px".into(),
            kerning: "auto".into(),
            stretch: "normal".into(),
            variant_caps: "normal".into(),
            rendering: "auto".into(),
            clip: None,
        }
    }
}

/// Contexto 2D de un lienzo.
#[doc(hidden)] // interno de rsm-webapi
pub struct Ctx2D {
    surface: Rc<RefCell<Surface>>,
    st: St,
    stack: Vec<St>,
    path: Builder,
    alpha: bool,
    will_read: bool,
    color_space: String,
    desynchronized: bool,
    offscreen: bool,
}

/// Datos de un `OffscreenCanvas`.
#[doc(hidden)] // interno de rsm-webapi
pub struct Offscreen {
    surface: Rc<RefCell<Surface>>,
    /// Hay contexto 2D (en la ranura `ctx`).
    has_ctx: bool,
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

#[doc(hidden)] // interno de rsm-webapi
pub struct PatternData {
    spec: Arc<PatternSpec>,
    clean: bool,
}

fn ctx_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::Ctx2D(_))).then_some(d)
}
fn this_ctx(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    let d = ctx_of(cx, rt, call.this).ok_or_else(|| cx.type_error(rt, "Illegal invocation"))?;
    sync_size(cx, d);
    Ok(d)
}

/// Si el script cambio `width` o `height` del `<canvas>`, el lienzo se redimensiona (y se
/// borra) y el contexto vuelve a su estado inicial, como pide el estandar.
fn sync_size(cx: &Cx, d: u64) {
    let Some(surface) = with_ctx(cx, d, |c| c.surface.clone()) else { return };
    let Some(n) = surface.borrow().node else { return };
    let (w, h) = element_size(cx, n);
    let changed = {
        let b = surface.borrow();
        !b.detached && (b.width != w || b.height != h)
    };
    if changed {
        surface.borrow_mut().resize(cx, w, h);
        touch(cx, &surface);
        with_ctx(cx, d, |c| {
            c.st = St::default();
            c.stack.clear();
            c.path.clear();
        });
    }
}
fn with_ctx<R>(cx: &Cx, d: u64, f: impl FnOnce(&mut Ctx2D) -> R) -> Option<R> {
    match cx.s.borrow_mut().objs.get_mut(d) {
        Some(ObjData::Ctx2D(c)) => Some(f(c)),
        _ => None,
    }
}

/// Convierte los primeros `n` argumentos a numeros; `None` si alguno no es finito (la
/// mayoria de metodos del lienzo no hacen nada entonces).
fn nums(cx: &Cx, rt: &mut Runtime, call: &CallInfo, n: usize, name: &str) -> Res<Option<Vec<f64>>> {
    need(cx, rt, call, n, name)?;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        out.push(to_num(cx, rt, call.arg(i))?);
    }
    Ok(out.iter().all(|v| v.is_finite()).then_some(out))
}

fn opt_num(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<f64>> {
    if v.is_undefined() { Ok(None) } else { to_num(cx, rt, v).map(Some) }
}

/// Pintura de un estilo en este momento (los gradientes y patrones se leen vivos).
fn resolve_paint(cx: &Cx, s: Style) -> (CanvasPaint, bool) {
    match s {
        Style::Color(c) => (CanvasPaint::Color(c), true),
        Style::Obj(d) => match cx.s.borrow().objs.get(d) {
            Some(ObjData::Gradient(g)) => (CanvasPaint::Gradient(g.clone()), true),
            Some(ObjData::Pattern(p)) => (CanvasPaint::Pattern(p.spec.clone()), p.clean),
            _ => (CanvasPaint::Color([0, 0, 0, 0]), true),
        },
    }
}

fn draw_state(st: &St) -> DrawState {
    let visible = st.shadow_color[3] != 0 && (st.shadow_blur > 0.0 || st.shadow_x != 0.0 || st.shadow_y != 0.0);
    DrawState {
        transform: st.transform,
        alpha: st.alpha,
        op: st.op,
        shadow: visible.then_some(Shadow { color: st.shadow_color, blur: st.shadow_blur, dx: st.shadow_x, dy: st.shadow_y }),
        filters: st.filters.clone(),
        smoothing: st.smoothing,
        quality: st.quality,
        clip: st.clip.clone(),
    }
}

/// Dibuja con el estado actual del contexto.
fn draw(cx: &Cx, d: u64, f: impl FnOnce(&mut dyn CanvasBackend, &DrawState)) {
    let Some((surface, state)) = with_ctx(cx, d, |c| (c.surface.clone(), draw_state(&c.st))) else { return };
    {
        let mut s = surface.borrow_mut();
        let Some(b) = s.backend.as_mut() else { return };
        f(&mut **b, &state);
    }
    touch(cx, &surface);
}

fn taint(cx: &Cx, d: u64) {
    if let Some(s) = with_ctx(cx, d, |c| c.surface.clone()) {
        s.borrow_mut().origin_clean = false;
    }
}

// ---- estado: save, restore, transformaciones ----

fn save(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_ctx(cx, rt, call)?;
    let ok = with_ctx(cx, d, |c| {
        if c.stack.len() >= MAX_STATE_DEPTH {
            return false;
        }
        c.stack.push(c.st.clone());
        true
    })
    .unwrap_or(false);
    if ok {
        // Los objetos de los estilos guardados siguen vivos en una pila JS paralela.
        let stack = cx.slot_get(rt, call.this, "stack")?;
        let stack = if stack.is_object() {
            stack
        } else {
            let a = array(rt, &[])?;
            cx.slot_set(rt, call.this, "stack", a)?;
            a
        };
        let fs = cx.slot_get(rt, call.this, "fs")?;
        let ss = cx.slot_get(rt, call.this, "ss")?;
        let pair = array(rt, &[fs, ss])?;
        let len = get(cx, rt, stack, "length")?.as_number().unwrap_or(0.0) as u32;
        rt.define_property(stack, &len.to_string(), pair, true).map_err(|e| cx.jerr(e))?;
    }
    UNDEF
}

fn restore(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_ctx(cx, rt, call)?;
    let ok = with_ctx(cx, d, |c| match c.stack.pop() {
        Some(s) => {
            c.st = s;
            true
        }
        None => false,
    })
    .unwrap_or(false);
    if ok {
        let stack = cx.slot_get(rt, call.this, "stack")?;
        if stack.is_object() {
            let len = get(cx, rt, stack, "length")?.as_number().unwrap_or(0.0) as u32;
            if len > 0 {
                let pair = rt.get_index(stack, len - 1).map_err(|e| cx.jerr(e))?;
                let fs = rt.get_index(pair, 0).map_err(|e| cx.jerr(e))?;
                let ss = rt.get_index(pair, 1).map_err(|e| cx.jerr(e))?;
                cx.slot_set(rt, call.this, "fs", fs)?;
                cx.slot_set(rt, call.this, "ss", ss)?;
                rt.set_property(stack, "length", Value::number((len - 1) as f64)).map_err(|e| cx.jerr(e))?;
            }
        }
    }
    UNDEF
}

fn reset_ctx(cx: &Cx, rt: &mut Runtime, this: Value, d: u64) -> Res<()> {
    let surface = with_ctx(cx, d, |c| {
        c.st = St::default();
        c.stack.clear();
        c.path.clear();
        c.surface.clone()
    });
    cx.slot_set(rt, this, "fs", Value::UNDEFINED)?;
    cx.slot_set(rt, this, "ss", Value::UNDEFINED)?;
    cx.slot_set(rt, this, "stack", Value::UNDEFINED)?;
    if let Some(s) = surface {
        let (w, h) = {
            let b = s.borrow();
            (b.width, b.height)
        };
        s.borrow_mut().resize(cx, w, h);
        touch(cx, &s);
    }
    Ok(())
}

fn transform_op(cx: &Cx, rt: &mut Runtime, call: &CallInfo, n: usize, name: &str, f: impl FnOnce(&mut Matrix, &[f64])) -> HostResult {
    let d = this_ctx(cx, rt, call)?;
    let Some(a) = nums(cx, rt, call, n, name)? else { return UNDEF };
    with_ctx(cx, d, |c| f(&mut c.st.transform, &a));
    UNDEF
}

/// Matriz de un `DOMMatrix2DInit` (`a`..`f` o `m11`..`m42`).
fn matrix_init(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Matrix> {
    if v.is_undefined() || v.is_null() {
        return Ok(IDENTITY);
    }
    if !v.is_object() {
        return Err(cx.type_error(rt, "Failed to convert value to 'DOMMatrix2DInit'."));
    }
    let mut m = IDENTITY;
    for (i, (a, b)) in [("a", "m11"), ("b", "m12"), ("c", "m21"), ("d", "m22"), ("e", "m41"), ("f", "m42")].iter().enumerate() {
        let x = dict_num(cx, rt, v, a)?;
        let y = dict_num(cx, rt, v, b)?;
        if let (Some(x), Some(y)) = (x, y)
            && x != y
            && !(x.is_nan() && y.is_nan())
        {
            return Err(cx.type_error(rt, "Failed to convert value to 'DOMMatrix2DInit': property mismatch."));
        }
        if let Some(val) = x.or(y) {
            m[i] = val;
        }
    }
    Ok(m)
}

// ---- estilos ----

fn style_get(cx: &Cx, rt: &mut Runtime, call: &CallInfo, stroke: bool) -> HostResult {
    let d = this_ctx(cx, rt, call)?;
    let s = with_ctx(cx, d, |c| if stroke { c.st.stroke } else { c.st.fill }).unwrap_or(Style::Color([0, 0, 0, 255]));
    match s {
        Style::Color(c) => sv(rt, &color_string(c)),
        Style::Obj(_) => cx.slot_get(rt, call.this, if stroke { "ss" } else { "fs" }),
    }
}

fn style_set(cx: &Cx, rt: &mut Runtime, call: &CallInfo, stroke: bool) -> HostResult {
    let d = this_ctx(cx, rt, call)?;
    let v = call.arg(0);
    if let Some(od) = cx.obj_data(rt, v)
        && matches!(cx.s.borrow().objs.get(od), Some(ObjData::Gradient(_) | ObjData::Pattern(_)))
    {
        cx.slot_set(rt, call.this, if stroke { "ss" } else { "fs" }, v)?;
        with_ctx(cx, d, |c| if stroke { c.st.stroke = Style::Obj(od) } else { c.st.fill = Style::Obj(od) });
        return UNDEF;
    }
    if v.is_object() && rt.host_data(v).is_some() {
        return UNDEF;
    }
    let s = to_str(cx, rt, v)?;
    if let Some(c) = parse_color(&s) {
        with_ctx(cx, d, |cc| if stroke { cc.st.stroke = Style::Color(c) } else { cc.st.fill = Style::Color(c) });
    }
    UNDEF
}

fn gradient_ctor(cx: &Cx, rt: &mut Runtime, shape: GradientShape) -> HostResult {
    let c = cx.c().get("CanvasGradient");
    cx.new_obj(rt, c, ObjData::Gradient(Arc::new(GradientSpec { shape, stops: Vec::new() })))
}

fn add_color_stop(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    need(cx, rt, call, 2, "addColorStop")?;
    let Some(d) = cx.obj_data(rt, call.this).filter(|d| matches!(cx.s.borrow().objs.get(*d), Some(ObjData::Gradient(_)))) else {
        return Err(cx.type_error(rt, "Illegal invocation"));
    };
    let off = to_num(cx, rt, call.arg(0))?;
    let col = arg_str(cx, rt, call, 1)?;
    if !(0.0..=1.0).contains(&off) {
        return Err(dom_err(
            cx,
            rt,
            "IndexSizeError",
            &format!(
                "Failed to execute 'addColorStop' on 'CanvasGradient': The provided value ({}) is outside the range (0.0, 1.0).",
                crate::window_api::fmt_num(off)
            ),
        ));
    }
    let Some(c) = parse_color(&col) else {
        return Err(dom_err(
            cx,
            rt,
            "SyntaxError",
            &format!("Failed to execute 'addColorStop' on 'CanvasGradient': The value provided ('{col}') could not be parsed as a color."),
        ));
    };
    if let Some(ObjData::Gradient(g)) = cx.s.borrow_mut().objs.get_mut(d) {
        let g = Arc::make_mut(g);
        if g.stops.len() < 1 << 16 {
            let at = g.stops.iter().position(|s| s.0 > off as f32).unwrap_or(g.stops.len());
            g.stops.insert(at, (off as f32, c));
        }
    }
    UNDEF
}

// ---- fuentes de imagen ----

enum Source {
    Image(Bitmap, bool),
    /// Aun no disponible: no se dibuja nada.
    NotReady,
    /// Video de otro origen con fotograma, sin sus pixeles a mano: no se dibuja nada, pero el
    /// lienzo queda contaminado igual (la decision es del origen, no de si hubo pixeles).
    Tainted,
}

/// Imagen de un `CanvasImageSource` (sin copiar sus pixeles).
fn image_source(cx: &Cx, rt: &mut Runtime, v: Value, what: &str) -> Res<Source> {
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
        if is_img || is_video {
            if let Some(src) = cx.with_host(|h, d| h.image_bitmap(d, n)) {
                return Ok(Source::Image(src.bitmap, src.clean));
            }
            if is_video && cx.with_host(|h, d| h.video_tainted(d, n)) {
                return Ok(Source::Tainted);
            }
            let st = cx.with_host(|h, d| h.image_state(d, n));
            if is_img && st.complete && st.natural.is_none() && !st.current_src.is_empty() {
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
        if is_svg_image {
            return Ok(Source::NotReady);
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
fn blank(w: u32, h: u32) -> Option<Bitmap> {
    let n = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    if n > 64 << 20 {
        return None;
    }
    Bitmap::new(w, h, vec![0u8; n].into())
}

fn draw_image(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_ctx(cx, rt, call)?;
    let n = call.args.len();
    if !matches!(n, 3 | 5 | 9) {
        return Err(cx.type_error(
            rt,
            &format!("Failed to execute 'drawImage' on 'CanvasRenderingContext2D': Valid arities are: [3, 5, 9], but {n} arguments provided."),
        ));
    }
    let src = image_source(cx, rt, call.arg(0), "drawImage")?;
    let mut a = Vec::with_capacity(8);
    for i in 1..n {
        a.push(to_num(cx, rt, call.arg(i))?);
    }
    let (img, clean) = match src {
        Source::Image(img, clean) => (img, clean),
        Source::Tainted => {
            if a.iter().all(|v| v.is_finite()) {
                taint(cx, d);
            }
            return UNDEF;
        }
        Source::NotReady => return UNDEF,
    };
    if a.iter().any(|v| !v.is_finite()) {
        return UNDEF;
    }
    let (iw, ih) = (img.width as f64, img.height as f64);
    let (mut sx, mut sy, mut sw, mut sh, mut dx, mut dy, mut dw, mut dh) = match n {
        3 => (0.0, 0.0, iw, ih, a[0], a[1], iw, ih),
        5 => (0.0, 0.0, iw, ih, a[0], a[1], a[2], a[3]),
        _ => (a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7]),
    };
    if sw < 0.0 {
        sx += sw;
        sw = -sw;
    }
    if sh < 0.0 {
        sy += sh;
        sh = -sh;
    }
    if dw < 0.0 {
        dx += dw;
        dw = -dw;
    }
    if dh < 0.0 {
        dy += dh;
        dh = -dh;
    }
    if sw == 0.0 || sh == 0.0 || dw == 0.0 || dh == 0.0 {
        return UNDEF;
    }
    // Recorta el origen a la imagen y ajusta el destino en proporcion.
    let (kx, ky) = (dw / sw, dh / sh);
    if sx < 0.0 {
        dx -= sx * kx;
        dw += sx * kx;
        sw += sx;
        sx = 0.0;
    }
    if sy < 0.0 {
        dy -= sy * ky;
        dh += sy * ky;
        sh += sy;
        sy = 0.0;
    }
    if sx + sw > iw {
        dw -= (sx + sw - iw) * kx;
        sw = iw - sx;
    }
    if sy + sh > ih {
        dh -= (sy + sh - ih) * ky;
        sh = ih - sy;
    }
    if sw <= 0.0 || sh <= 0.0 || dw <= 0.0 || dh <= 0.0 {
        return UNDEF;
    }
    if !clean {
        taint(cx, d);
    }
    let src = [sx as f32, sy as f32, sw as f32, sh as f32];
    let dst = [dx as f32, dy as f32, dw as f32, dh as f32];
    draw(cx, d, |b, st| b.draw(st, DrawOp::Image { image: &img, src, dst }));
    UNDEF
}

fn create_pattern(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    this_ctx(cx, rt, call)?;
    need(cx, rt, call, 2, "createPattern")?;
    let src = image_source(cx, rt, call.arg(0), "createPattern")?;
    let rep = if call.arg(1).is_null() { String::new() } else { arg_str(cx, rt, call, 1)? };
    let (rx, ry) = match rep.as_str() {
        "" | "repeat" => (true, true),
        "repeat-x" => (true, false),
        "repeat-y" => (false, true),
        "no-repeat" => (false, false),
        _ => {
            return Err(dom_err(
                cx,
                rt,
                "SyntaxError",
                &format!(
                    "Failed to execute 'createPattern' on 'CanvasRenderingContext2D': The provided type ('{rep}') is not one of 'repeat', 'no-repeat', 'repeat-x', or 'repeat-y'."
                ),
            ));
        }
    };
    let Source::Image(image, clean) = src else { return Ok(Value::NULL) };
    let c = cx.c().get("CanvasPattern");
    let spec = PatternSpec { image, repeat_x: rx, repeat_y: ry, transform: IDENTITY };
    cx.new_obj(rt, c, ObjData::Pattern(Box::new(PatternData { spec: Arc::new(spec), clean })))
}

// ---- rectangulos, trazados ----

fn rect_path(m: &Matrix, x: f64, y: f64, w: f64, h: f64) -> CanvasPath {
    let mut b = Builder::default();
    b.rect(m, x, y, w, h);
    b.path
}

fn fill_rect(cx: &Cx, rt: &mut Runtime, call: &CallInfo, kind: u8) -> HostResult {
    let d = this_ctx(cx, rt, call)?;
    let name = ["fillRect", "strokeRect", "clearRect"][kind as usize];
    let Some(a) = nums(cx, rt, call, 4, name)? else { return UNDEF };
    let Some((m, style, line)) = with_ctx(cx, d, |c| (c.st.transform, if kind == 1 { c.st.stroke } else { c.st.fill }, c.st.line.clone())) else {
        return UNDEF;
    };
    match kind {
        2 => {
            let p = rect_path(&m, a[0], a[1], a[2], a[3]);
            draw(cx, d, |b, st| b.draw(st, DrawOp::Clear { path: &p }));
        }
        0 => {
            if a[2] == 0.0 || a[3] == 0.0 {
                return UNDEF;
            }
            let p = rect_path(&m, a[0], a[1], a[2], a[3]);
            let (paint, clean) = resolve_paint(cx, style);
            if !clean {
                taint(cx, d);
            }
            draw(cx, d, |b, st| b.draw(st, DrawOp::Fill { path: &p, even_odd: false, paint: &paint }));
        }
        _ => {
            if a[2] == 0.0 && a[3] == 0.0 {
                return UNDEF;
            }
            let mut bld = Builder::default();
            if a[2] == 0.0 || a[3] == 0.0 {
                bld.move_to(&m, a[0], a[1]);
                bld.line_to(&m, a[0] + a[2], a[1] + a[3]);
            } else {
                bld.rect(&m, a[0], a[1], a[2], a[3]);
            }
            let (paint, clean) = resolve_paint(cx, style);
            if !clean {
                taint(cx, d);
            }
            draw(cx, d, |b, st| b.draw(st, DrawOp::Stroke { path: &bld.path, style: &line, paint: &paint }));
        }
    }
    UNDEF
}

/// Trazado de `fill(path?)`, `stroke(path?)`, `clip(path?)`... y la regla de relleno.
fn path_and_rule(cx: &Cx, rt: &mut Runtime, call: &CallInfo, d: u64, first: usize) -> Res<(CanvasPath, bool)> {
    let a0 = call.arg(first);
    let p2d = cx.obj_data(rt, a0).filter(|x| matches!(cx.s.borrow().objs.get(*x), Some(ObjData::Path2D(_))));
    let (rule_arg, path) = match p2d {
        Some(pd) => {
            let raw = match cx.s.borrow().objs.get(pd) {
                Some(ObjData::Path2D(b)) => b.path.clone(),
                _ => CanvasPath::default(),
            };
            let m = with_ctx(cx, d, |c| c.st.transform).unwrap_or(IDENTITY);
            (call.arg(first + 1), cpath::transformed(&raw, &m))
        }
        None => (a0, with_ctx(cx, d, |c| c.path.path.clone()).unwrap_or_default()),
    };
    let even_odd = if rule_arg.is_undefined() {
        false
    } else {
        match to_str(cx, rt, rule_arg)?.as_str() {
            "nonzero" => false,
            "evenodd" => true,
            r => return Err(cx.type_error(rt, &format!("The provided value '{r}' is not a valid enum value of type CanvasFillRule."))),
        }
    };
    Ok((path, even_odd))
}

fn fill(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_ctx(cx, rt, call)?;
    let (path, even_odd) = path_and_rule(cx, rt, call, d, 0)?;
    let Some(style) = with_ctx(cx, d, |c| c.st.fill) else { return UNDEF };
    let (paint, clean) = resolve_paint(cx, style);
    if !clean {
        taint(cx, d);
    }
    draw(cx, d, |b, st| b.draw(st, DrawOp::Fill { path: &path, even_odd, paint: &paint }));
    UNDEF
}

fn stroke(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_ctx(cx, rt, call)?;
    let (path, _) = path_and_rule(cx, rt, call, d, 0)?;
    let Some((style, line)) = with_ctx(cx, d, |c| (c.st.stroke, c.st.line.clone())) else { return UNDEF };
    let (paint, clean) = resolve_paint(cx, style);
    if !clean {
        taint(cx, d);
    }
    draw(cx, d, |b, st| b.draw(st, DrawOp::Stroke { path: &path, style: &line, paint: &paint }));
    UNDEF
}

fn clip(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_ctx(cx, rt, call)?;
    let (path, even_odd) = path_and_rule(cx, rt, call, d, 0)?;
    with_ctx(cx, d, |c| {
        let mut list: Vec<(CanvasPath, bool)> = c.st.clip.as_ref().map(|l| (**l).clone()).unwrap_or_default();
        if list.len() < 256 {
            list.push((path, even_odd));
        }
        c.st.clip = Some(Arc::new(list));
    });
    UNDEF
}

fn point_in(cx: &Cx, rt: &mut Runtime, call: &CallInfo, stroke: bool) -> HostResult {
    let d = this_ctx(cx, rt, call)?;
    let p2d = cx.obj_data(rt, call.arg(0)).is_some_and(|x| matches!(cx.s.borrow().objs.get(x), Some(ObjData::Path2D(_))));
    let off = p2d as usize;
    let x = to_num(cx, rt, call.arg(off))?;
    let y = to_num(cx, rt, call.arg(off + 1))?;
    let (path, even_odd) = if p2d {
        let raw = match cx.s.borrow().objs.get(cx.obj_data(rt, call.arg(0)).unwrap_or(0)) {
            Some(ObjData::Path2D(b)) => b.path.clone(),
            _ => CanvasPath::default(),
        };
        let m = with_ctx(cx, d, |c| c.st.transform).unwrap_or(IDENTITY);
        let rule = if stroke { false } else { rule_of(cx, rt, call.arg(off + 2))? };
        (cpath::transformed(&raw, &m), rule)
    } else {
        let rule = if stroke { false } else { rule_of(cx, rt, call.arg(2))? };
        (with_ctx(cx, d, |c| c.path.path.clone()).unwrap_or_default(), rule)
    };
    if !x.is_finite() || !y.is_finite() {
        return boolean(false);
    }
    if !stroke {
        return boolean(cpath::contains(&path, even_odd, x, y));
    }
    let Some((surface, line, m)) = with_ctx(cx, d, |c| (c.surface.clone(), c.st.line.clone(), c.st.transform)) else { return boolean(false) };
    let mut s = surface.borrow_mut();
    let r = match s.backend.as_mut() {
        Some(b) => b.hit(&path, false, Some((&line, &m)), x as f32, y as f32),
        None => false,
    };
    boolean(r)
}

fn rule_of(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<bool> {
    if v.is_undefined() {
        return Ok(false);
    }
    match to_str(cx, rt, v)?.as_str() {
        "nonzero" => Ok(false),
        "evenodd" => Ok(true),
        r => Err(cx.type_error(rt, &format!("The provided value '{r}' is not a valid enum value of type CanvasFillRule."))),
    }
}

/// Metodos de trazado comunes a `CanvasRenderingContext2D` y `Path2D`.
fn path_method(cx: &Cx, rt: &mut Runtime, call: &CallInfo, name: &str, n: usize, f: impl FnOnce(&mut Builder, &Matrix, &[f64]) -> bool) -> HostResult {
    let Some(d) = cx.obj_data(rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
    let is_path = matches!(cx.s.borrow().objs.get(d), Some(ObjData::Path2D(_)));
    if !is_path && ctx_of(cx, rt, call.this).is_none() {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    need(cx, rt, call, n, name)?;
    let mut a = Vec::with_capacity(call.args.len().max(n));
    for i in 0..call.args.len().min(8) {
        a.push(if i < n || !call.arg(i).is_undefined() { to_num(cx, rt, call.arg(i))? } else { f64::NAN });
    }
    while a.len() < n {
        a.push(f64::NAN);
    }
    // `ccw` de arc/ellipse es booleano: se lee aparte.
    let ok = if is_path {
        match cx.s.borrow_mut().objs.get_mut(d) {
            Some(ObjData::Path2D(b)) => f(b, &IDENTITY, &a),
            _ => true,
        }
    } else {
        with_ctx(cx, d, |c| {
            let m = c.st.transform;
            f(&mut c.path, &m, &a)
        })
        .unwrap_or(true)
    };
    if !ok {
        return Err(dom_err(cx, rt, "IndexSizeError", &format!("Failed to execute '{name}': The radius provided is negative.")));
    }
    UNDEF
}

fn round_rect(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    need(cx, rt, call, 4, "roundRect")?;
    let mut radii = [(0.0, 0.0); 4];
    let r = call.arg(4);
    if !r.is_undefined() {
        let list: Vec<Value> = if rt.is_array_value(r) { list_from(cx, rt, r, 8)? } else { vec![r] };
        if list.is_empty() || list.len() > 4 {
            return Err(dom_err(
                cx,
                rt,
                "RangeError",
                &format!("Failed to execute 'roundRect': {} radii provided. Between one and four radii are necessary.", list.len()),
            ));
        }
        let mut vals = Vec::new();
        for v in list {
            let (rx, ry) = if v.is_object() {
                let x = dict_num(cx, rt, v, "x")?.unwrap_or(0.0);
                let y = dict_num(cx, rt, v, "y")?.unwrap_or(0.0);
                (x, y)
            } else {
                let n = to_num(cx, rt, v)?;
                (n, n)
            };
            if !rx.is_finite() || !ry.is_finite() {
                return UNDEF;
            }
            if rx < 0.0 || ry < 0.0 {
                return Err(cx.range_error(rt, "Failed to execute 'roundRect': Radius value is negative."));
            }
            vals.push((rx, ry));
        }
        radii = match vals.len() {
            1 => [vals[0]; 4],
            2 => [vals[0], vals[1], vals[0], vals[1]],
            3 => [vals[0], vals[1], vals[2], vals[1]],
            _ => [vals[0], vals[1], vals[2], vals[3]],
        };
    }
    path_method(cx, rt, call, "roundRect", 4, move |b, m, a| {
        if a[..4].iter().all(|v| v.is_finite()) {
            b.round_rect(m, a[0], a[1], a[2], a[3], radii);
        }
        true
    })
}

fn arc(cx: &Cx, rt: &mut Runtime, call: &CallInfo, ellipse: bool) -> HostResult {
    let n = if ellipse { 7 } else { 5 };
    let ccw = to_bool(rt, call.arg(n));
    let name = if ellipse { "ellipse" } else { "arc" };
    path_method(cx, rt, call, name, n, move |b, m, a| {
        if ellipse { b.ellipse(m, a[0], a[1], a[2], a[3], a[4], a[5], a[6], ccw) } else { b.ellipse(m, a[0], a[1], a[2], a[2], 0.0, a[3], a[4], ccw) }
    })
}

// ---- texto ----

fn text_op(cx: &Cx, rt: &mut Runtime, call: &CallInfo, stroke: bool) -> HostResult {
    let d = this_ctx(cx, rt, call)?;
    need(cx, rt, call, 3, if stroke { "strokeText" } else { "fillText" })?;
    let text = arg_str(cx, rt, call, 0)?;
    let x = to_num(cx, rt, call.arg(1))?;
    let y = to_num(cx, rt, call.arg(2))?;
    let max = opt_num(cx, rt, call.arg(3))?;
    if !x.is_finite() || !y.is_finite() || max.is_some_and(|m| !m.is_finite() || m <= 0.0) {
        return UNDEF;
    }
    // Los espacios en blanco de ASCII se dibujan como espacios.
    let text: String = text.chars().map(|c| if matches!(c, '\t' | '\n' | '\u{c}' | '\r') { ' ' } else { c }).collect();
    let Some((st, rtl)) = with_ctx(cx, d, |c| (c.st.clone(), resolved_rtl(cx, c))) else { return UNDEF };
    let (paint, clean) = resolve_paint(cx, if stroke { st.stroke } else { st.fill });
    if !clean {
        taint(cx, d);
    }
    let anchor = anchor(st.align, rtl);
    let mut font = st.font_spec.clone();
    font.letter_spacing = px_len(&st.letter_spacing);
    font.word_spacing = px_len(&st.word_spacing);
    let line = st.line.clone();
    draw(cx, d, |b, s| {
        b.draw(
            s,
            DrawOp::Text {
                text: &text,
                font: &font,
                x: x as f32,
                y: y as f32,
                max_width: max.map(|m| m as f32),
                anchor,
                baseline: st.baseline,
                rtl,
                paint: &paint,
                stroke: stroke.then_some(&line),
            },
        )
    });
    UNDEF
}

fn px_len(s: &str) -> f32 {
    s.strip_suffix("px").and_then(|v| v.parse().ok()).unwrap_or(0.0)
}

fn anchor(align: u8, rtl: bool) -> TextAnchor {
    match (align, rtl) {
        (0, false) | (1, true) | (2, _) => TextAnchor::Left,
        (4, _) => TextAnchor::Center,
        _ => TextAnchor::Right,
    }
}

/// `direction: inherit` sigue al elemento (`dir` o el documento).
fn resolved_rtl(cx: &Cx, c: &Ctx2D) -> bool {
    match c.st.direction {
        1 => false,
        2 => true,
        _ => {
            let Some(n) = c.surface.try_borrow().ok().and_then(|s| s.node) else { return false };
            let d = cx.doc();
            let mut cur = Some(n);
            while let Some(e) = cur {
                if let Some(v) = d.attr(e, "dir") {
                    return v.eq_ignore_ascii_case("rtl");
                }
                cur = d.get(e).and_then(|x| x.parent());
            }
            false
        }
    }
}

fn measure_text(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_ctx(cx, rt, call)?;
    need(cx, rt, call, 1, "measureText")?;
    let text = arg_str(cx, rt, call, 0)?;
    let text: String = text.chars().map(|c| if matches!(c, '\t' | '\n' | '\u{c}' | '\r') { ' ' } else { c }).collect();
    let Some((st, surface, rtl)) = with_ctx(cx, d, |c| (c.st.clone(), c.surface.clone(), resolved_rtl(cx, c))) else { return UNDEF };
    let mut font = st.font_spec.clone();
    font.letter_spacing = px_len(&st.letter_spacing);
    font.word_spacing = px_len(&st.word_spacing);
    let m = {
        let mut s = surface.borrow_mut();
        match s.backend.as_mut() {
            Some(b) => b.measure_text(&text, &font),
            None => {
                // Sin pixeles no hay rasterizador: se pide uno temporal solo para medir.
                drop(s);
                match new_backend(cx) {
                    Some(mut b) => b.measure_text(&text, &font),
                    None => TextMeasure::default(),
                }
            }
        }
    };
    // De la linea base alfabetica a la elegida.
    let shift = match st.baseline {
        TextBaseline::Top => m.em_ascent,
        TextBaseline::Hanging => m.hanging,
        TextBaseline::Middle => (m.em_ascent - m.em_descent) / 2.0,
        TextBaseline::Alphabetic => 0.0,
        TextBaseline::Ideographic => m.ideographic,
        TextBaseline::Bottom => -m.em_descent,
    };
    let dx = match anchor(st.align, rtl) {
        TextAnchor::Left => 0.0,
        TextAnchor::Center => m.width / 2.0,
        TextAnchor::Right => m.width,
    };
    let c = cx.c().get("TextMetrics");
    let o = cx.new_obj(rt, c, ObjData::Plain)?;
    let vals = [
        ("width", m.width),
        ("actualBoundingBoxLeft", m.actual_left + dx),
        ("actualBoundingBoxRight", m.actual_right - dx),
        ("actualBoundingBoxAscent", m.actual_ascent - shift),
        ("actualBoundingBoxDescent", m.actual_descent + shift),
        ("fontBoundingBoxAscent", m.font_ascent - shift),
        ("fontBoundingBoxDescent", m.font_descent + shift),
        ("emHeightAscent", m.em_ascent - shift),
        ("emHeightDescent", m.em_descent + shift),
        ("hangingBaseline", m.hanging - shift),
        ("alphabeticBaseline", -shift),
        ("ideographicBaseline", m.ideographic - shift),
    ];
    for (k, v) in vals {
        cx.slot_set(rt, o, k, Value::number(v as f64))?;
    }
    Ok(o)
}

// ---- pixeles ----

fn site_of(cx: &Cx) -> String {
    let o = cx.page.borrow().origin();
    o.registrable_domain().map(str::to_string).unwrap_or_else(|| o.serialize())
}

/// Lee pixeles para el script: comprueba el origen y aplica la perturbacion.
fn read_pixels(cx: &Cx, rt: &mut Runtime, s: &Surface, x: i32, y: i32, w: u32, h: u32, what: &str) -> Res<Vec<u8>> {
    if !s.origin_clean {
        return Err(dom_err(cx, rt, "SecurityError", &format!("Failed to execute '{what}': The canvas has been tainted by cross-origin data.")));
    }
    let mut px = match s.backend.as_ref() {
        Some(b) => b.read(x, y, w, h),
        None if (w as u64) * (h as u64) * 4 <= MAX_IMAGE_DATA => vec![0u8; w as usize * h as usize * 4],
        None => return Err(cx.range_error(rt, "Out of memory reading the canvas.")),
    };
    if !cx.cv.no_noise.get() {
        perturb(&mut px, site_key(&site_of(cx)), x, y, w);
    }
    Ok(px)
}

const IMAGE_DATA_JS: &str = "(() => { 'use strict'; const U = Uint8ClampedArray, tag = Object.prototype.toString, apply = Reflect.apply;\
 return { u8c: b => new U(b), u8cLen: n => new U(n), isU8c: v => apply(tag, v, []) === '[object Uint8ClampedArray]' }; })()";

fn new_image_data(cx: &Cx, rt: &mut Runtime, w: u32, h: u32, bytes: Option<&[u8]>, proto_call: Option<&CallInfo>) -> HostResult {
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

fn image_data_with(cx: &Cx, rt: &mut Runtime, w: u32, h: u32, arr: Value, proto_call: Option<&CallInfo>) -> HostResult {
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

fn get_image_data(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_ctx(cx, rt, call)?;
    need(cx, rt, call, 4, "getImageData")?;
    let mut a = Vec::new();
    for i in 0..4 {
        a.push(to_i32(cx, rt, call.arg(i))? as i64);
    }
    if a[2] == 0 || a[3] == 0 {
        return Err(dom_err(
            cx,
            rt,
            "IndexSizeError",
            &format!("Failed to execute 'getImageData' on 'CanvasRenderingContext2D': The source {} is 0.", if a[2] == 0 { "width" } else { "height" }),
        ));
    }
    let (mut x, mut y, mut w, mut h) = (a[0], a[1], a[2], a[3]);
    if w < 0 {
        x += w;
        w = -w;
    }
    if h < 0 {
        y += h;
        h = -h;
    }
    if (w as u64) * (h as u64) * 4 > MAX_IMAGE_DATA {
        return Err(cx.range_error(rt, "Out of memory at ImageData creation."));
    }
    let Some(surface) = with_ctx(cx, d, |c| c.surface.clone()) else { return UNDEF };
    let px = {
        let s = surface.borrow();
        read_pixels(cx, rt, &s, x as i32, y as i32, w as u32, h as u32, "getImageData")?
    };
    new_image_data(cx, rt, w as u32, h as u32, Some(&px), None)
}

fn put_image_data(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_ctx(cx, rt, call)?;
    need(cx, rt, call, 3, "putImageData")?;
    let Some((w, h, bytes)) = image_data_of(cx, rt, call.arg(0))? else {
        return Err(cx.type_error(rt, "Failed to execute 'putImageData' on 'CanvasRenderingContext2D': parameter 1 is not of type 'ImageData'."));
    };
    let dx = to_num(cx, rt, call.arg(1))?;
    let dy = to_num(cx, rt, call.arg(2))?;
    let mut dirty = (0.0, 0.0, w as f64, h as f64);
    if call.args.len() >= 7 {
        dirty = (to_num(cx, rt, call.arg(3))?, to_num(cx, rt, call.arg(4))?, to_num(cx, rt, call.arg(5))?, to_num(cx, rt, call.arg(6))?);
    }
    if ![dx, dy, dirty.0, dirty.1, dirty.2, dirty.3].iter().all(|v| v.is_finite()) {
        return UNDEF;
    }
    let (mut x0, mut y0, mut ww, mut hh) = (dirty.0.trunc(), dirty.1.trunc(), dirty.2.trunc(), dirty.3.trunc());
    if ww < 0.0 {
        x0 += ww;
        ww = -ww;
    }
    if hh < 0.0 {
        y0 += hh;
        hh = -hh;
    }
    let x1 = (x0 + ww).min(w as f64);
    let y1 = (y0 + hh).min(h as f64);
    let (x0, y0) = (x0.max(0.0), y0.max(0.0));
    if x1 <= x0 || y1 <= y0 {
        return UNDEF;
    }
    let (cw, ch) = ((x1 - x0) as u32, (y1 - y0) as u32);
    let mut sub = Vec::with_capacity(cw as usize * ch as usize * 4);
    for row in y0 as usize..y1 as usize {
        let s = (row * w as usize + x0 as usize) * 4;
        sub.extend_from_slice(&bytes[s..s + cw as usize * 4]);
    }
    let Some(surface) = with_ctx(cx, d, |c| c.surface.clone()) else { return UNDEF };
    {
        let mut s = surface.borrow_mut();
        if let Some(b) = s.backend.as_mut() {
            b.write((dx.trunc() + x0) as i32, (dy.trunc() + y0) as i32, cw, ch, &sub);
        }
    }
    touch(cx, &surface);
    UNDEF
}

fn create_image_data(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    need(cx, rt, call, 1, "createImageData")?;
    if let Some((w, h, _)) = image_data_of(cx, rt, call.arg(0))? {
        return new_image_data(cx, rt, w, h, None, None);
    }
    need(cx, rt, call, 2, "createImageData")?;
    let w = to_i32(cx, rt, call.arg(0))?.unsigned_abs();
    let h = to_i32(cx, rt, call.arg(1))?.unsigned_abs();
    new_image_data(cx, rt, w, h, None, None)
}

/// `toDataURL` y compania: (tipo, bytes) del lienzo.
fn encode_surface(cx: &Cx, rt: &mut Runtime, s: &Surface, mime: &str, quality: Option<f64>, what: &str) -> Res<Option<(String, Vec<u8>)>> {
    if s.width == 0 || s.height == 0 {
        if !s.origin_clean {
            return Err(dom_err(cx, rt, "SecurityError", &format!("Failed to execute '{what}': Tainted canvases may not be exported.")));
        }
        return Ok(None);
    }
    if !s.origin_clean {
        return Err(dom_err(cx, rt, "SecurityError", &format!("Failed to execute '{what}': Tainted canvases may not be exported.")));
    }
    // Un lienzo sin pixeles (demasiado grande) no se exporta.
    if s.backend.is_none() {
        return Ok(None);
    }
    let px = read_pixels(cx, rt, s, 0, 0, s.width, s.height, what)?;
    let enc = match s.backend.as_ref() {
        Some(b) => b.encode(&px, s.width, s.height, mime, quality),
        None => new_backend(cx).and_then(|b| b.encode(&px, s.width, s.height, mime, quality)),
    };
    Ok(enc)
}

fn mime_arg(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<String> {
    Ok(if v.is_undefined() { "image/png".into() } else { to_str(cx, rt, v)?.to_ascii_lowercase() })
}
fn quality_arg(v: Value) -> Option<f64> {
    v.as_number().filter(|q| (0.0..=1.0).contains(q))
}

// ---- elemento <canvas> ----

fn get_context(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = crate::element::this_element(cx, rt, call)?;
    need(cx, rt, call, 1, "getContext")?;
    let kind = arg_str(cx, rt, call, 0)?;
    let el = cx.wrap(rt, n)?;
    let existing = cx.slot_get(rt, el, "ctx")?;
    let mode = cx.slot_get(rt, el, "mode")?;
    if mode.as_number() == Some(2.0) {
        return Err(dom_err(
            cx,
            rt,
            "InvalidStateError",
            "Failed to execute 'getContext' on 'HTMLCanvasElement': Cannot get context from a canvas that has transferred its control to offscreen.",
        ));
    }
    if matches!(kind.as_str(), "webgl" | "experimental-webgl") {
        return (crate::areas::areas().webgl_context)(cx, rt, Some(n), el, existing, mode, call.arg(1), false);
    }
    if kind == "webgl2" {
        return (crate::areas::areas().webgl_context)(cx, rt, Some(n), el, existing, mode, call.arg(1), true);
    }
    if kind == "bitmaprenderer" {
        return bitmap_renderer(cx, rt, el, existing, mode);
    }
    if kind != "2d" || mode.as_number().is_some_and(|m| m >= 3.0) {
        return Ok(Value::NULL);
    }
    if existing.is_object() {
        return Ok(existing);
    }
    // Sin rasterizador del integrador no hay contexto 2D (no se finge uno sin pixeles).
    if new_backend(cx).is_none() {
        return Ok(Value::NULL);
    }
    let surface = element_surface(cx, n);
    let o = new_context(cx, rt, surface, call.arg(1), false)?;
    cx.slot_set(rt, el, "ctx", o)?;
    cx.slot_set(rt, el, "mode", Value::number(1.0))?;
    Ok(o)
}

/// `ImageBitmapRenderingContext` de un `<canvas>` (modo 5): muestra el `ImageBitmap` que se le
/// transfiere, escalado al tamano del lienzo.
fn bitmap_renderer(cx: &Cx, rt: &mut Runtime, el: Value, existing: Value, mode: Value) -> HostResult {
    match mode.as_number() {
        Some(5.0) => return Ok(existing),
        Some(_) => return Ok(Value::NULL),
        None => {}
    }
    let o = cx.new_obj(rt, cx.c().get("ImageBitmapRenderingContext"), ObjData::Plain)?;
    cx.slot_set(rt, o, "canvas", el)?;
    cx.slot_set(rt, el, "ctx", o)?;
    cx.slot_set(rt, el, "mode", Value::number(5.0))?;
    Ok(o)
}

fn transfer_from_image_bitmap(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    const NOT_BITMAP: &str = "Failed to execute 'transferFromImageBitmap' on 'ImageBitmapRenderingContext': parameter 1 is not of type 'ImageBitmap'.";
    let el = cx.slot_get(rt, call.this, "canvas")?;
    let mine = cx.node_of(rt, el).filter(|_| cx.slot_get(rt, el, "ctx").is_ok_and(|c| c == call.this));
    let Some(n) = mine else { return Err(cx.type_error(rt, "Illegal invocation")) };
    need(cx, rt, call, 1, "transferFromImageBitmap")?;
    let v = call.arg(0);
    let img = if v.is_null() {
        None
    } else {
        let Some(d) = cx.obj_data(rt, v) else { return Err(cx.type_error(rt, NOT_BITMAP)) };
        let taken = match cx.s.borrow_mut().objs.get_mut(d) {
            Some(ObjData::Bitmap(b)) => Ok(b.image.take().map(|i| (i, b.clean))),
            _ => Err(()),
        };
        match taken {
            Ok(Some(x)) => Some(x),
            Ok(None) => {
                return Err(dom_err(
                    cx,
                    rt,
                    "InvalidStateError",
                    "Failed to execute 'transferFromImageBitmap' on 'ImageBitmapRenderingContext': The input ImageBitmap has been detached.",
                ));
            }
            Err(()) => return Err(cx.type_error(rt, NOT_BITMAP)),
        }
    };
    let s = element_surface(cx, n);
    {
        let mut b = s.borrow_mut();
        let (w, h) = (b.width, b.height);
        // Borra el lienzo; sin imagen (`null`) queda transparente.
        b.resize(cx, w, h);
        b.origin_clean = img.as_ref().is_none_or(|i| i.1);
        if let (Some((image, _)), Some(be)) = (&img, b.backend.as_mut()) {
            let src = [0.0, 0.0, image.width as f32, image.height as f32];
            be.draw(&draw_state(&St::default()), DrawOp::Image { image, src, dst: [0.0, 0.0, w as f32, h as f32] });
        }
    }
    touch(cx, &s);
    UNDEF
}

fn new_context(cx: &Cx, rt: &mut Runtime, surface: Rc<RefCell<Surface>>, opts: Value, offscreen: bool) -> HostResult {
    let alpha = dict_bool(cx, rt, opts, "alpha", true)?;
    let will_read = dict_bool(cx, rt, opts, "willReadFrequently", false)?;
    let desync = dict_bool(cx, rt, opts, "desynchronized", false)?;
    let cs = dict_str(cx, rt, opts, "colorSpace")?.unwrap_or_else(|| "srgb".into());
    if cs != "srgb" && cs != "display-p3" {
        return Err(cx.type_error(rt, &format!("The provided value '{cs}' is not a valid enum value of type PredefinedColorSpace.")));
    }
    let c = cx.c().get(if offscreen { "OffscreenCanvasRenderingContext2D" } else { "CanvasRenderingContext2D" });
    let ctx = Ctx2D {
        surface: surface.clone(),
        st: St::default(),
        stack: Vec::new(),
        path: Builder::default(),
        alpha,
        will_read,
        color_space: cs,
        desynchronized: desync,
        offscreen,
    };
    let o = cx.new_obj(rt, c, ObjData::Ctx2D(Box::new(ctx)))?;
    if !alpha {
        // Lienzo opaco: empieza en negro.
        let mut s = surface.borrow_mut();
        let (w, h) = (s.width, s.height);
        if let Some(b) = s.backend.as_mut() {
            let p = rect_path(&IDENTITY, 0.0, 0.0, w as f64, h as f64);
            let st = draw_state(&St::default());
            b.draw(&st, DrawOp::Fill { path: &p, even_odd: false, paint: &CanvasPaint::Color([0, 0, 0, 255]) });
        }
    }
    touch(cx, &surface);
    Ok(o)
}

fn to_data_url(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = crate::element::this_element(cx, rt, call)?;
    if cx.wrap(rt, n).and_then(|el| cx.slot_get(rt, el, "mode")).is_ok_and(|m| m.as_number() == Some(2.0)) {
        return Err(dom_err(
            cx,
            rt,
            "InvalidStateError",
            "Failed to execute 'toDataURL' on 'HTMLCanvasElement': Cannot export a canvas that has transferred its control to offscreen.",
        ));
    }
    let mime = mime_arg(cx, rt, call.arg(0))?;
    let q = quality_arg(call.arg(1));
    let surface = element_surface(cx, n);
    let r = {
        let s = surface.borrow();
        encode_surface(cx, rt, &s, &mime, q, "toDataURL")?
    };
    match r {
        Some((ty, bytes)) => sv(rt, &format!("data:{ty};base64,{}", crate::window_api::base64_encode(&bytes))),
        None => sv(rt, "data:,"),
    }
}

fn to_blob(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = crate::element::this_element(cx, rt, call)?;
    need(cx, rt, call, 1, "toBlob")?;
    if !is_callable(rt, call.arg(0)) {
        return Err(cx.type_error(rt, "Failed to execute 'toBlob' on 'HTMLCanvasElement': The callback provided as parameter 1 is not a function."));
    }
    let mime = mime_arg(cx, rt, call.arg(1))?;
    let q = quality_arg(call.arg(2));
    let surface = element_surface(cx, n);
    let r = {
        let s = surface.borrow();
        encode_surface(cx, rt, &s, &mime, q, "toBlob")?
    };
    let cb = rt.root(call.arg(0));
    let cell = RefCell::new(r);
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let blob = match cell.borrow_mut().take() {
                Some((ty, bytes)) => crate::data::new_blob(cx, rt, crate::data::BlobData { bytes: bytes.into(), ty, file: None })?,
                None => Value::NULL,
            };
            let f = cb.get(rt);
            cx.invoke(rt, f, Value::UNDEFINED, &[blob])?;
            Ok(())
        }),
    );
    UNDEF
}

fn transfer_control(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = crate::element::this_element(cx, rt, call)?;
    let el = cx.wrap(rt, n)?;
    if cx.slot_get(rt, el, "mode")?.as_number().is_some() {
        return Err(dom_err(
            cx,
            rt,
            "InvalidStateError",
            "Failed to execute 'transferControlToOffscreen' on 'HTMLCanvasElement': Cannot transfer control from a canvas that has a rendering context.",
        ));
    }
    cx.slot_set(rt, el, "mode", Value::number(2.0))?;
    let (w, h) = element_size(cx, n);
    let p = Arc::new(Placeholder { frame: Mutex::new(None), fresh: AtomicBool::new(false) });
    cx.cv.placeholders.borrow_mut().push((n, p.clone()));
    let mut s = Surface::new(cx.cv.budget(), None);
    s.resize(cx, w, h);
    s.placeholder = Some(p);
    new_offscreen(cx, rt, Rc::new(RefCell::new(s)), None)
}

// ---- OffscreenCanvas ----

fn new_offscreen(cx: &Cx, rt: &mut Runtime, surface: Rc<RefCell<Surface>>, call: Option<&CallInfo>) -> HostResult {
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

fn offscreen_of(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Rc<RefCell<Surface>>> {
    let s = cx.obj_data(rt, v).and_then(|d| match cx.s.borrow().objs.get(d) {
        Some(ObjData::Offscreen(o)) => Some(o.surface.clone()),
        _ => None,
    });
    s.ok_or_else(|| cx.type_error(rt, "Illegal invocation"))
}

fn offscreen_size(cx: &Cx, rt: &mut Runtime, call: &CallInfo, height: bool) -> HostResult {
    let s = offscreen_of(cx, rt, call.this)?;
    let b = s.borrow();
    num(if height { b.height } else { b.width } as f64)
}

fn offscreen_set_size(cx: &Cx, rt: &mut Runtime, call: &CallInfo, height: bool) -> HostResult {
    let s = offscreen_of(cx, rt, call.this)?;
    let v = to_num(cx, rt, call.arg(0))?;
    if !(0.0..=u32::MAX as f64).contains(&v.trunc()) {
        return Err(cx.type_error(rt, "Value is outside the 'unsigned long long' value range."));
    }
    if s.borrow().detached {
        return Err(dom_err(cx, rt, "InvalidStateError", "The OffscreenCanvas has been detached."));
    }
    let (w, h) = {
        let b = s.borrow();
        if height { (b.width, v as u32) } else { (v as u32, b.height) }
    };
    s.borrow_mut().resize(cx, w, h);
    touch(cx, &s);
    // El contexto vuelve a su estado inicial.
    let ctx = cx.slot_get(rt, call.this, "ctx")?;
    if let Some(d) = ctx_of(cx, rt, ctx) {
        with_ctx(cx, d, |c| {
            c.st = St::default();
            c.stack.clear();
            c.path.clear();
        });
    }
    UNDEF
}

fn offscreen_get_context(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let s = offscreen_of(cx, rt, call.this)?;
    need(cx, rt, call, 1, "getContext")?;
    let kind = arg_str(cx, rt, call, 0)?;
    if !matches!(kind.as_str(), "2d" | "webgl" | "webgl2" | "bitmaprenderer" | "webgpu") {
        return Err(cx.type_error(rt, &format!("Failed to execute 'getContext' on 'OffscreenCanvas': The provided value '{kind}' is not a valid enum value of type OffscreenRenderingContextType.")));
    }
    if s.borrow().detached {
        return Err(dom_err(cx, rt, "InvalidStateError", "Failed to execute 'getContext' on 'OffscreenCanvas': OffscreenCanvas object is detached."));
    }
    let existing = cx.slot_get(rt, call.this, "ctx")?;
    let mode = cx.slot_get(rt, call.this, "mode")?;
    if matches!(kind.as_str(), "webgl" | "webgl2") {
        return (crate::areas::areas().webgl_context)(cx, rt, None, call.this, existing, mode, call.arg(1), kind == "webgl2");
    }
    if kind != "2d" || mode.as_number().is_some_and(|m| m >= 3.0) {
        return Ok(Value::NULL);
    }
    if existing.is_object() {
        return Ok(existing);
    }
    if new_backend(cx).is_none() {
        return Ok(Value::NULL);
    }
    let o = new_context(cx, rt, s, call.arg(1), true)?;
    cx.slot_set(rt, o, "canvas", call.this)?;
    cx.slot_set(rt, call.this, "ctx", o)?;
    if let Some(d) = cx.obj_data(rt, call.this)
        && let Some(ObjData::Offscreen(of)) = cx.s.borrow_mut().objs.get_mut(d)
    {
        of.has_ctx = true;
    }
    Ok(o)
}

fn convert_to_blob(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let s = offscreen_of(cx, rt, call.this)?;
    let mime = dict_str(cx, rt, call.arg(0), "type")?.unwrap_or_else(|| "image/png".into()).to_ascii_lowercase();
    let q = dict_num(cx, rt, call.arg(0), "quality")?.filter(|q| (0.0..=1.0).contains(q));
    let p = rt.create_promise();
    let r = {
        let b = s.borrow();
        if b.detached {
            Err(dom_err(cx, rt, "InvalidStateError", "Failed to execute 'convertToBlob' on 'OffscreenCanvas': OffscreenCanvas object is detached."))
        } else if b.width == 0 || b.height == 0 {
            Err(dom_err(cx, rt, "IndexSizeError", "Failed to execute 'convertToBlob' on 'OffscreenCanvas': The size of the OffscreenCanvas is 0."))
        } else {
            encode_surface(cx, rt, &b, &mime, q, "convertToBlob")
        }
    };
    match r {
        Ok(Some((ty, bytes))) => {
            let blob = crate::data::new_blob(cx, rt, crate::data::BlobData { bytes: bytes.into(), ty, file: None })?;
            rt.fulfill_promise(p, blob).map_err(|e| cx.jerr(e))?;
        }
        Ok(None) => {
            let e = dom_err(cx, rt, "EncodingError", "Failed to execute 'convertToBlob' on 'OffscreenCanvas': Encoding failed.");
            rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
        }
        Err(e) if cx.is_term(e) => return Err(e),
        Err(e) => rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?,
    }
    Ok(p)
}

fn transfer_to_image_bitmap(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let s = offscreen_of(cx, rt, call.this)?;
    let has_ctx = cx.slot_get(rt, call.this, "ctx")?.is_object();
    if s.borrow().detached || !has_ctx {
        return Err(dom_err(
            cx,
            rt,
            "InvalidStateError",
            "Failed to execute 'transferToImageBitmap' on 'OffscreenCanvas': Cannot transfer an ImageBitmap from an OffscreenCanvas with no context or that is detached.",
        ));
    }
    // Contexto WebGL: su dibujo.
    if let Some(b) = (crate::areas::areas().webgl_snapshot)(cx, rt, call.this)? {
        return new_bitmap(cx, rt, Some(b), true);
    }
    let (img, clean) = {
        let b = s.borrow();
        (b.snapshot().or_else(|| blank(b.width.max(1), b.height.max(1))), b.origin_clean)
    };
    {
        let mut b = s.borrow_mut();
        let (w, h) = (b.width, b.height);
        b.resize(cx, w, h);
    }
    touch(cx, &s);
    new_bitmap(cx, rt, img, clean)
}

/// `ImageData` que llega de otro hilo.
pub(crate) fn image_data_from(cx: &Cx, rt: &mut Runtime, w: u32, h: u32, rgba: &[u8]) -> HostResult {
    new_image_data(cx, rt, w, h, Some(rgba), None)
}
/// `ImageBitmap` que llega de otro hilo.
pub(crate) fn bitmap_from(cx: &Cx, rt: &mut Runtime, img: Option<Bitmap>, clean: bool) -> HostResult {
    new_bitmap(cx, rt, img, clean)
}

fn new_bitmap(cx: &Cx, rt: &mut Runtime, img: Option<Bitmap>, clean: bool) -> HostResult {
    let c = cx.c().get("ImageBitmap");
    cx.new_obj(rt, c, ObjData::Bitmap(Box::new(BitmapData { image: img, clean, premul: None, straight: None })))
}

/// Saca la superficie de un `OffscreenCanvas` para transferirlo a otro hilo.
pub(crate) fn take_offscreen(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<(Option<Box<dyn CanvasBackend>>, u32, u32, bool, Option<Arc<Placeholder>>)> {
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
    Ok(out)
}

/// Recrea un `OffscreenCanvas` transferido desde otro hilo.
pub(crate) fn adopt_offscreen(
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
    }
    s.backend = backend;
    new_offscreen(cx, rt, Rc::new(RefCell::new(s)), None)
}

// ---- createImageBitmap ----

/// Recorta y escala un mapa BGRA premultiplicado (bilineal salvo `pixelated`).
fn crop_scale(src: &Bitmap, sx: i64, sy: i64, sw: u32, sh: u32, dw: u32, dh: u32, smooth: bool, flip: bool) -> Option<Bitmap> {
    let n = (dw as usize).checked_mul(dh as usize)?.checked_mul(4)?;
    if n > 256 << 20 || dw == 0 || dh == 0 {
        return None;
    }
    let mut out = vec![0u8; n];
    let (iw, ih) = (src.width as i64, src.height as i64);
    let px = |x: i64, y: i64| -> [f32; 4] {
        if x < 0 || y < 0 || x >= iw || y >= ih {
            return [0.0; 4];
        }
        let i = ((y * iw + x) * 4) as usize;
        let p = &src.data[i..i + 4];
        [p[0] as f32, p[1] as f32, p[2] as f32, p[3] as f32]
    };
    for oy in 0..dh {
        for ox in 0..dw {
            let fx = sx as f64 + (ox as f64 + 0.5) * sw as f64 / dw as f64 - 0.5;
            let fy = sy as f64 + (oy as f64 + 0.5) * sh as f64 / dh as f64 - 0.5;
            let v = if smooth && (sw != dw || sh != dh) {
                let (x0, y0) = (fx.floor() as i64, fy.floor() as i64);
                let (tx, ty) = ((fx - x0 as f64) as f32, (fy - y0 as f64) as f32);
                let (a, b, c, d) = (px(x0, y0), px(x0 + 1, y0), px(x0, y0 + 1), px(x0 + 1, y0 + 1));
                let mut r = [0f32; 4];
                for k in 0..4 {
                    r[k] = (a[k] * (1.0 - tx) + b[k] * tx) * (1.0 - ty) + (c[k] * (1.0 - tx) + d[k] * tx) * ty;
                }
                r
            } else {
                px(fx.round() as i64, fy.round() as i64)
            };
            let ty = if flip { dh - 1 - oy } else { oy };
            let i = ((ty as usize * dw as usize) + ox as usize) * 4;
            for k in 0..4 {
                out[i + k] = v[k].round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Bitmap::new(dw, dh, out.into())
}

fn create_image_bitmap(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let p = rt.create_promise();
    let r = create_image_bitmap_inner(cx, rt, call);
    match r {
        Ok(Some(v)) => rt.fulfill_promise(p, v).map_err(|e| cx.jerr(e))?,
        Ok(None) => {
            // Fuente aun no lista o no decodificable.
            let e = dom_err(cx, rt, "InvalidStateError", "Failed to execute 'createImageBitmap': The source image could not be decoded.");
            rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
        }
        Err(e) if cx.is_term(e) => return Err(e),
        Err(e) => rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?,
    }
    Ok(p)
}

fn create_image_bitmap_inner(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<Option<Value>> {
    need(cx, rt, call, 1, "createImageBitmap")?;
    let src = call.arg(0);
    let mut straight_src: Option<Vec<u8>> = None;
    let (img, clean) = if let Some((w, h, bytes)) = image_data_of(cx, rt, src)? {
        straight_src = Some(bytes.clone());
        match Bitmap::from_rgba(w, h, &bytes) {
            Some(b) => (b, true),
            None => return Ok(None),
        }
    } else if let Some(b) = crate::data::blob_of(cx, rt, src) {
        let decoded = match crate::worker::thread_services(cx) {
            Some(s) => s.decode_image(&b.bytes),
            None => cx.host().decode_image(&b.bytes),
        };
        match decoded {
            Some(i) => (i, true),
            None => return Err(dom_err(cx, rt, "InvalidStateError", "Failed to execute 'createImageBitmap': The source image could not be decoded.")),
        }
    } else {
        // De otro `ImageBitmap`: sus pixeles sin premultiplicar, si los tiene.
        straight_src = bitmap_premul(cx, rt, src).and_then(|b| b.1).map(|v| v.as_ref().clone());
        match image_source(cx, rt, src, "createImageBitmap")? {
            Source::Image(b, c) => (b, c),
            Source::NotReady | Source::Tainted => return Ok(None),
        }
    };
    let (src_w, src_h) = (img.width, img.height);
    let (mut sx, mut sy, mut sw, mut sh) = (0i64, 0i64, img.width as i64, img.height as i64);
    let opts_at = if call.args.len() >= 5 {
        let mut v = Vec::new();
        for i in 1..5 {
            v.push(to_i32(cx, rt, call.arg(i))? as i64);
        }
        if v[2] == 0 || v[3] == 0 {
            return Err(dom_err(
                cx,
                rt,
                "IndexSizeError",
                &format!("Failed to execute 'createImageBitmap': The crop rect {} is 0.", if v[2] == 0 { "width" } else { "height" }),
            ));
        }
        (sx, sy, sw, sh) = (v[0], v[1], v[2], v[3]);
        if sw < 0 {
            sx += sw;
            sw = -sw;
        }
        if sh < 0 {
            sy += sh;
            sh = -sh;
        }
        5
    } else {
        1
    };
    let opts = call.arg(opts_at);
    let rw = dict_num(cx, rt, opts, "resizeWidth")?;
    let rh = dict_num(cx, rt, opts, "resizeHeight")?;
    if rw == Some(0.0) || rh == Some(0.0) {
        return Err(dom_err(cx, rt, "InvalidStateError", "Failed to execute 'createImageBitmap': The resize width or height is 0."));
    }
    let quality = dict_str(cx, rt, opts, "resizeQuality")?.unwrap_or_else(|| "low".into());
    let flip = dict_str(cx, rt, opts, "imageOrientation")?.as_deref() == Some("flipY");
    let (dw, dh) = match (rw, rh) {
        (Some(w), Some(h)) => (w as u32, h as u32),
        (Some(w), None) => (w as u32, ((w * sh as f64 / sw as f64).ceil()) as u32),
        (None, Some(h)) => (((h * sw as f64 / sh as f64).ceil()) as u32, h as u32),
        (None, None) => (sw as u32, sh as u32),
    };
    let whole = sx == 0 && sy == 0 && sw == img.width as i64 && sh == img.height as i64 && dw == img.width && dh == img.height && !flip;
    let out = if whole { Some(img) } else { crop_scale(&img, sx, sy, sw as u32, sh as u32, dw, dh, quality != "pixelated", flip) };
    let Some(out) = out else { return Err(cx.range_error(rt, "Failed to execute 'createImageBitmap': The ImageBitmap is too large.")) };
    let premul = match dict_str(cx, rt, opts, "premultiplyAlpha")?.as_deref() {
        Some("premultiply") => Some(true),
        Some("none") => Some(false),
        _ => None,
    };
    // Pixeles sin premultiplicar de un `ImageData` recortado (sin escalar), para WebGL.
    let straight = match (straight_src, premul) {
        (Some(src), Some(false)) if dw == sw as u32 && dh == sh as u32 && sx >= 0 && sy >= 0 && sx + sw <= src_w as i64 && sy + sh <= src_h as i64 => {
            let mut v = Vec::with_capacity(sw as usize * sh as usize * 4);
            for r in 0..sh as usize {
                let rr = if flip { sh as usize - 1 - r } else { r };
                let at = ((sy as usize + rr) * src_w as usize + sx as usize) * 4;
                v.extend_from_slice(&src[at..at + sw as usize * 4]);
            }
            Some(Arc::new(v))
        }
        _ => None,
    };
    let o = new_bitmap(cx, rt, Some(out), clean)?;
    if let Some(d) = cx.obj_data(rt, o)
        && let Some(ObjData::Bitmap(b)) = cx.s.borrow_mut().objs.get_mut(d)
    {
        b.premul = premul;
        b.straight = straight;
    }
    Ok(Some(o))
}

// ---- registro ----

fn ctx_methods(c: Cls) -> Cls {
    let c = c
        .method("save", 0, save)
        .method("restore", 0, restore)
        .method("reset", 0, |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            reset_ctx(cx, rt, call.this, d)?;
            UNDEF
        })
        .method("isContextLost", 0, |_, _, _| boolean(false))
        .method("getContextAttributes", 0, |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            let Some((a, wr, cs, ds)) = with_ctx(cx, d, |c| (c.alpha, c.will_read, c.color_space.clone(), c.desynchronized)) else { return UNDEF };
            let o = rt.object();
            define(cx, rt, o, "alpha", Value::boolean(a))?;
            let s = rt.string(&cs)?;
            define(cx, rt, o, "colorSpace", s)?;
            define(cx, rt, o, "desynchronized", Value::boolean(ds))?;
            define(cx, rt, o, "willReadFrequently", Value::boolean(wr))?;
            Ok(o)
        })
        .getter("canvas", |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            let (node, off) = with_ctx(cx, d, |c| (c.surface.borrow().node, c.offscreen)).unwrap_or((None, false));
            if off {
                return cx.slot_get(rt, call.this, "canvas");
            }
            cx.wrap_opt(rt, node)
        })
        .method("scale", 2, |cx, rt, call| transform_op(cx, rt, call, 2, "scale", |m, a| *m = cpath::mul(m, &[a[0], 0.0, 0.0, a[1], 0.0, 0.0])))
        .method("rotate", 1, |cx, rt, call| {
            transform_op(cx, rt, call, 1, "rotate", |m, a| {
                let (s, c) = a[0].sin_cos();
                *m = cpath::mul(m, &[c, s, -s, c, 0.0, 0.0]);
            })
        })
        .method("translate", 2, |cx, rt, call| transform_op(cx, rt, call, 2, "translate", |m, a| *m = cpath::mul(m, &[1.0, 0.0, 0.0, 1.0, a[0], a[1]])))
        .method("transform", 6, |cx, rt, call| transform_op(cx, rt, call, 6, "transform", |m, a| *m = cpath::mul(m, &[a[0], a[1], a[2], a[3], a[4], a[5]])))
        .method("setTransform", 0, |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            if call.args.len() >= 6 {
                let Some(a) = nums(cx, rt, call, 6, "setTransform")? else { return UNDEF };
                with_ctx(cx, d, |c| c.st.transform = [a[0], a[1], a[2], a[3], a[4], a[5]]);
            } else {
                let m = matrix_init(cx, rt, call.arg(0))?;
                if m.iter().all(|v| v.is_finite()) {
                    with_ctx(cx, d, |c| c.st.transform = m);
                }
            }
            UNDEF
        })
        .method("resetTransform", 0, |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            with_ctx(cx, d, |c| c.st.transform = IDENTITY);
            UNDEF
        })
        .method("getTransform", 0, |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            let m = with_ctx(cx, d, |c| c.st.transform).unwrap_or(IDENTITY);
            let o = rt.object();
            for (i, (a, b)) in [("a", "m11"), ("b", "m12"), ("c", "m21"), ("d", "m22"), ("e", "m41"), ("f", "m42")].iter().enumerate() {
                define(cx, rt, o, a, Value::number(m[i]))?;
                define(cx, rt, o, b, Value::number(m[i]))?;
            }
            for (k, v) in
                [("m13", 0.0), ("m14", 0.0), ("m23", 0.0), ("m24", 0.0), ("m31", 0.0), ("m32", 0.0), ("m33", 1.0), ("m34", 0.0), ("m43", 0.0), ("m44", 1.0)]
            {
                define(cx, rt, o, k, Value::number(v))?;
            }
            define(cx, rt, o, "is2D", Value::TRUE)?;
            Ok(o)
        })
        .accessor("fillStyle", |cx, rt, call| style_get(cx, rt, call, false), |cx, rt, call| style_set(cx, rt, call, false))
        .accessor("strokeStyle", |cx, rt, call| style_get(cx, rt, call, true), |cx, rt, call| style_set(cx, rt, call, true))
        .method("createLinearGradient", 4, |cx, rt, call| {
            this_ctx(cx, rt, call)?;
            need(cx, rt, call, 4, "createLinearGradient")?;
            let mut a = [0f64; 4];
            for (i, v) in a.iter_mut().enumerate() {
                *v = to_num(cx, rt, call.arg(i))?;
            }
            if a.iter().any(|v| !v.is_finite()) {
                return Err(cx.type_error(rt, "Failed to execute 'createLinearGradient': The provided double value is non-finite."));
            }
            gradient_ctor(cx, rt, GradientShape::Linear { x0: a[0] as f32, y0: a[1] as f32, x1: a[2] as f32, y1: a[3] as f32 })
        })
        .method("createRadialGradient", 6, |cx, rt, call| {
            this_ctx(cx, rt, call)?;
            need(cx, rt, call, 6, "createRadialGradient")?;
            let mut a = [0f64; 6];
            for (i, v) in a.iter_mut().enumerate() {
                *v = to_num(cx, rt, call.arg(i))?;
            }
            if a.iter().any(|v| !v.is_finite()) {
                return Err(cx.type_error(rt, "Failed to execute 'createRadialGradient': The provided double value is non-finite."));
            }
            if a[2] < 0.0 || a[5] < 0.0 {
                return Err(dom_err(
                    cx,
                    rt,
                    "IndexSizeError",
                    &format!(
                        "Failed to execute 'createRadialGradient' on 'CanvasRenderingContext2D': The {} radius provided ({}) is negative.",
                        if a[2] < 0.0 { "r0" } else { "r1" },
                        crate::window_api::fmt_num(if a[2] < 0.0 { a[2] } else { a[5] })
                    ),
                ));
            }
            gradient_ctor(
                cx,
                rt,
                GradientShape::Radial { x0: a[0] as f32, y0: a[1] as f32, r0: a[2] as f32, x1: a[3] as f32, y1: a[4] as f32, r1: a[5] as f32 },
            )
        })
        .method("createConicGradient", 3, |cx, rt, call| {
            this_ctx(cx, rt, call)?;
            need(cx, rt, call, 3, "createConicGradient")?;
            let mut a = [0f64; 3];
            for (i, v) in a.iter_mut().enumerate() {
                *v = to_num(cx, rt, call.arg(i))?;
            }
            if a.iter().any(|v| !v.is_finite()) {
                return Err(cx.type_error(rt, "Failed to execute 'createConicGradient': The provided double value is non-finite."));
            }
            gradient_ctor(cx, rt, GradientShape::Conic { angle: a[0] as f32, x: a[1] as f32, y: a[2] as f32 })
        })
        .method("createPattern", 2, create_pattern)
        .method("clearRect", 4, |cx, rt, call| fill_rect(cx, rt, call, 2))
        .method("fillRect", 4, |cx, rt, call| fill_rect(cx, rt, call, 0))
        .method("strokeRect", 4, |cx, rt, call| fill_rect(cx, rt, call, 1))
        .method("beginPath", 0, |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            with_ctx(cx, d, |c| c.path.clear());
            UNDEF
        })
        .method("fill", 0, fill)
        .method("stroke", 0, stroke)
        .method("clip", 0, clip)
        .method("isPointInPath", 2, |cx, rt, call| point_in(cx, rt, call, false))
        .method("isPointInStroke", 2, |cx, rt, call| point_in(cx, rt, call, true))
        .method("drawFocusIfNeeded", 1, |cx, rt, call| {
            this_ctx(cx, rt, call)?;
            UNDEF
        })
        .method("fillText", 3, |cx, rt, call| text_op(cx, rt, call, false))
        .method("strokeText", 3, |cx, rt, call| text_op(cx, rt, call, true))
        .method("measureText", 1, measure_text)
        .method("drawImage", 3, draw_image)
        .method("createImageData", 1, create_image_data)
        .method("getImageData", 4, get_image_data)
        .method("putImageData", 3, put_image_data)
        .method("setLineDash", 1, |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            need(cx, rt, call, 1, "setLineDash")?;
            let list = list_from(cx, rt, call.arg(0), 1 << 16)?;
            let mut v = Vec::with_capacity(list.len());
            for x in list {
                let n = to_num(cx, rt, x)?;
                if !n.is_finite() || n < 0.0 {
                    return UNDEF;
                }
                v.push(n as f32);
            }
            if v.len() % 2 == 1 {
                let c = v.clone();
                v.extend(c);
            }
            with_ctx(cx, d, |c| c.st.line.dashes = v);
            UNDEF
        })
        .method("getLineDash", 0, |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            let v = with_ctx(cx, d, |c| c.st.line.dashes.clone()).unwrap_or_default();
            let vals: Vec<Value> = v.iter().map(|x| Value::number(*x as f64)).collect();
            array(rt, &vals)
        });
    let c = num_prop(
        c,
        "globalAlpha",
        |s| s.alpha as f64,
        |s, v| {
            if (0.0..=1.0).contains(&v) {
                s.alpha = v as f32
            }
        },
    );
    let c = num_prop(
        c,
        "lineWidth",
        |s| s.line.width as f64,
        |s, v| {
            if v > 0.0 {
                s.line.width = v as f32
            }
        },
    );
    let c = num_prop(
        c,
        "miterLimit",
        |s| s.line.miter_limit as f64,
        |s, v| {
            if v > 0.0 {
                s.line.miter_limit = v as f32
            }
        },
    );
    let c = num_prop(c, "lineDashOffset", |s| s.line.dash_offset as f64, |s, v| s.line.dash_offset = v as f32);
    let c = num_prop(
        c,
        "shadowBlur",
        |s| s.shadow_blur as f64,
        |s, v| {
            if v >= 0.0 {
                s.shadow_blur = v as f32
            }
        },
    );
    let c = num_prop(c, "shadowOffsetX", |s| s.shadow_x as f64, |s, v| s.shadow_x = v as f32);
    let c = num_prop(c, "shadowOffsetY", |s| s.shadow_y as f64, |s, v| s.shadow_y = v as f32);
    let c = enum_prop(c, "lineCap", &["butt", "round", "square"], |s| s.line.cap as usize, |s, i| s.line.cap = i as u8);
    let c = enum_prop(c, "lineJoin", &["miter", "round", "bevel"], |s| s.line.join as usize, |s, i| s.line.join = i as u8);
    let c = enum_prop(c, "textAlign", &["start", "end", "left", "right", "center"], |s| s.align as usize, |s, i| s.align = i as u8);
    let c = enum_prop(
        c,
        "textBaseline",
        &["top", "hanging", "middle", "alphabetic", "ideographic", "bottom"],
        |s| s.baseline as usize,
        |s, i| {
            s.baseline =
                [TextBaseline::Top, TextBaseline::Hanging, TextBaseline::Middle, TextBaseline::Alphabetic, TextBaseline::Ideographic, TextBaseline::Bottom][i]
        },
    );
    let c = enum_prop(c, "direction", &["inherit", "ltr", "rtl"], |s| s.direction as usize, |s, i| s.direction = i as u8);
    let c = enum_prop(c, "imageSmoothingQuality", &["low", "medium", "high"], |s| s.quality as usize, |s, i| s.quality = i as u8);
    let c = enum_prop(
        c,
        "globalCompositeOperation",
        &CompositeOp::NAMES.map(|n| n.0),
        |s| CompositeOp::NAMES.iter().position(|n| n.1 == s.op).unwrap_or(0),
        |s, i| s.op = CompositeOp::NAMES[i].1,
    );
    let c = str_prop(c, "fontKerning", &["auto", "normal", "none"], |s| &mut s.kerning);
    let c = str_prop(
        c,
        "fontStretch",
        &["ultra-condensed", "extra-condensed", "condensed", "semi-condensed", "normal", "semi-expanded", "expanded", "extra-expanded", "ultra-expanded"],
        |s| &mut s.stretch,
    );
    let c = str_prop(c, "fontVariantCaps", &["normal", "small-caps", "all-small-caps", "petite-caps", "all-petite-caps", "unicase", "titling-caps"], |s| {
        &mut s.variant_caps
    });
    let c = str_prop(c, "textRendering", &["auto", "optimizeSpeed", "optimizeLegibility", "geometricPrecision"], |s| &mut s.rendering);
    c.accessor(
        "imageSmoothingEnabled",
        |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            boolean(with_ctx(cx, d, |c| c.st.smoothing).unwrap_or(true))
        },
        |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            let v = to_bool(rt, call.arg(0));
            with_ctx(cx, d, |c| c.st.smoothing = v);
            UNDEF
        },
    )
    .accessor(
        "shadowColor",
        |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            let c = with_ctx(cx, d, |c| c.st.shadow_color).unwrap_or([0; 4]);
            sv(rt, &color_string(c))
        },
        |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            let s = arg_str(cx, rt, call, 0)?;
            if let Some(c) = parse_color(&s) {
                with_ctx(cx, d, |cc| cc.st.shadow_color = c);
            }
            UNDEF
        },
    )
    .accessor(
        "font",
        |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            let f = with_ctx(cx, d, |c| c.st.font.clone()).unwrap_or_default();
            sv(rt, &f)
        },
        |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            let s = arg_str(cx, rt, call, 0)?;
            if let Some((spec, text)) = parse_font(&s, 10.0) {
                with_ctx(cx, d, |c| {
                    c.st.font_spec = spec;
                    c.st.font = text;
                });
            }
            UNDEF
        },
    )
    .accessor(
        "filter",
        |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            let f = with_ctx(cx, d, |c| c.st.filter.clone()).unwrap_or_default();
            sv(rt, &f)
        },
        |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            let s = arg_str(cx, rt, call, 0)?;
            if let Some(f) = parse_filter(&s) {
                with_ctx(cx, d, |c| {
                    c.st.filters = f;
                    c.st.filter = s.trim().to_string();
                });
            }
            UNDEF
        },
    )
    .accessor("letterSpacing", |cx, rt, call| spacing_get(cx, rt, call, false), |cx, rt, call| spacing_set(cx, rt, call, false))
    .accessor("wordSpacing", |cx, rt, call| spacing_get(cx, rt, call, true), |cx, rt, call| spacing_set(cx, rt, call, true))
}

fn spacing_get(cx: &Cx, rt: &mut Runtime, call: &CallInfo, word: bool) -> HostResult {
    let d = this_ctx(cx, rt, call)?;
    let v = with_ctx(cx, d, |c| if word { c.st.word_spacing.clone() } else { c.st.letter_spacing.clone() }).unwrap_or_default();
    sv(rt, &v)
}
fn spacing_set(cx: &Cx, rt: &mut Runtime, call: &CallInfo, word: bool) -> HostResult {
    let d = this_ctx(cx, rt, call)?;
    let s = arg_str(cx, rt, call, 0)?;
    let t = s.trim();
    let px = if t == "0" { Some(0.0) } else { t.strip_suffix("px").and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| v.is_finite()) };
    if let Some(v) = px {
        let text = format!("{}px", crate::window_api::fmt_num(v as f64));
        with_ctx(cx, d, |c| if word { c.st.word_spacing = text } else { c.st.letter_spacing = text });
    }
    UNDEF
}

fn num_prop(c: Cls, name: &'static str, get: fn(&St) -> f64, set: fn(&mut St, f64)) -> Cls {
    c.accessor(
        name,
        move |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            num(with_ctx(cx, d, |c| get(&c.st)).unwrap_or(0.0))
        },
        move |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            let v = to_num(cx, rt, call.arg(0))?;
            if v.is_finite() {
                with_ctx(cx, d, |c| set(&mut c.st, v));
            }
            UNDEF
        },
    )
}

fn enum_prop(c: Cls, name: &'static str, values: &[&'static str], get: fn(&St) -> usize, set: fn(&mut St, usize)) -> Cls {
    let vals: Vec<&'static str> = values.to_vec();
    let vals2 = vals.clone();
    c.accessor(
        name,
        move |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            let i = with_ctx(cx, d, |c| get(&c.st)).unwrap_or(0);
            sv(rt, vals.get(i).copied().unwrap_or(""))
        },
        move |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            let s = arg_str(cx, rt, call, 0)?;
            if let Some(i) = vals2.iter().position(|v| *v == s) {
                with_ctx(cx, d, |c| set(&mut c.st, i));
            }
            UNDEF
        },
    )
}

fn str_prop(c: Cls, name: &'static str, values: &'static [&'static str], field: fn(&mut St) -> &mut String) -> Cls {
    c.accessor(
        name,
        move |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            let v = with_ctx(cx, d, |c| field(&mut c.st).clone()).unwrap_or_default();
            sv(rt, &v)
        },
        move |cx, rt, call| {
            let d = this_ctx(cx, rt, call)?;
            let s = arg_str(cx, rt, call, 0)?;
            if values.contains(&s.as_str()) {
                with_ctx(cx, d, |c| *field(&mut c.st) = s);
            }
            UNDEF
        },
    )
}

fn path_methods(c: Cls) -> Cls {
    c.method("closePath", 0, |cx, rt, call| {
        path_method(cx, rt, call, "closePath", 0, |b, _, _| {
            b.close();
            true
        })
    })
    .method("moveTo", 2, |cx, rt, call| {
        path_method(cx, rt, call, "moveTo", 2, |b, m, a| {
            b.move_to(m, a[0], a[1]);
            true
        })
    })
    .method("lineTo", 2, |cx, rt, call| {
        path_method(cx, rt, call, "lineTo", 2, |b, m, a| {
            b.line_to(m, a[0], a[1]);
            true
        })
    })
    .method("quadraticCurveTo", 4, |cx, rt, call| {
        path_method(cx, rt, call, "quadraticCurveTo", 4, |b, m, a| {
            b.quad_to(m, a[0], a[1], a[2], a[3]);
            true
        })
    })
    .method("bezierCurveTo", 6, |cx, rt, call| {
        path_method(cx, rt, call, "bezierCurveTo", 6, |b, m, a| {
            b.cubic_to(m, a[0], a[1], a[2], a[3], a[4], a[5]);
            true
        })
    })
    .method("arcTo", 5, |cx, rt, call| path_method(cx, rt, call, "arcTo", 5, |b, m, a| b.arc_to(m, a[0], a[1], a[2], a[3], a[4])))
    .method("rect", 4, |cx, rt, call| {
        path_method(cx, rt, call, "rect", 4, |b, m, a| {
            b.rect(m, a[0], a[1], a[2], a[3]);
            true
        })
    })
    .method("roundRect", 4, round_rect)
    .method("arc", 5, |cx, rt, call| arc(cx, rt, call, false))
    .method("ellipse", 7, |cx, rt, call| arc(cx, rt, call, true))
}

fn bitmap_of(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<u64> {
    cx.obj_data(rt, v).filter(|d| matches!(cx.s.borrow().objs.get(*d), Some(ObjData::Bitmap(_)))).ok_or_else(|| cx.type_error(rt, "Illegal invocation"))
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let c = ctx_methods(Cls::new(cx, "CanvasRenderingContext2D"));
    path_methods(c).obj(rt, reg);
    let c = ctx_methods(Cls::new(cx, "OffscreenCanvasRenderingContext2D"));
    path_methods(c).method("commit", 0, |_, _, _| UNDEF).obj(rt, reg);
    let p = Cls::new(cx, "Path2D")
        .ctor(|cx, rt, call| {
            let mut b = Builder::default();
            let a = call.arg(0);
            if let Some(od) = cx.obj_data(rt, a) {
                if let Some(ObjData::Path2D(other)) = cx.s.borrow().objs.get(od) {
                    b = (**other).clone();
                }
            } else if !a.is_undefined() {
                let s = to_str(cx, rt, a)?;
                cpath::parse_svg(&s, &mut b);
            }
            let c = cx.c().get("Path2D");
            cx.new_obj_for(rt, call, c, ObjData::Path2D(Box::new(b)))
        })
        .method("addPath", 1, |cx, rt, call| {
            let Some(me) = cx.obj_data(rt, call.this).filter(|d| matches!(cx.s.borrow().objs.get(*d), Some(ObjData::Path2D(_)))) else {
                return Err(cx.type_error(rt, "Illegal invocation"));
            };
            let other = cx.obj_data(rt, call.arg(0)).and_then(|d| match cx.s.borrow().objs.get(d) {
                Some(ObjData::Path2D(b)) => Some(b.path.clone()),
                _ => None,
            });
            let Some(other) = other else { return Err(cx.type_error(rt, "Failed to execute 'addPath' on 'Path2D': parameter 1 is not of type 'Path2D'.")) };
            let m = matrix_init(cx, rt, call.arg(1))?;
            if !m.iter().all(|v| v.is_finite()) {
                return UNDEF;
            }
            if let Some(ObjData::Path2D(b)) = cx.s.borrow_mut().objs.get_mut(me) {
                b.add(&other, &m);
            }
            UNDEF
        });
    path_methods(p).obj(rt, reg);
    Cls::new(cx, "CanvasGradient").method("addColorStop", 2, add_color_stop).obj(rt, reg);
    Cls::new(cx, "CanvasPattern")
        .method("setTransform", 0, |cx, rt, call| {
            let Some(d) = cx.obj_data(rt, call.this).filter(|d| matches!(cx.s.borrow().objs.get(*d), Some(ObjData::Pattern(_)))) else {
                return Err(cx.type_error(rt, "Illegal invocation"));
            };
            let m = matrix_init(cx, rt, call.arg(0))?;
            if m.iter().all(|v| v.is_finite())
                && let Some(ObjData::Pattern(p)) = cx.s.borrow_mut().objs.get_mut(d)
            {
                Arc::make_mut(&mut p.spec).transform = m;
            }
            UNDEF
        })
        .obj(rt, reg);
    let mut tm = Cls::new(cx, "TextMetrics");
    for k in [
        "width",
        "actualBoundingBoxLeft",
        "actualBoundingBoxRight",
        "actualBoundingBoxAscent",
        "actualBoundingBoxDescent",
        "fontBoundingBoxAscent",
        "fontBoundingBoxDescent",
        "emHeightAscent",
        "emHeightDescent",
        "hangingBaseline",
        "alphabeticBaseline",
        "ideographicBaseline",
    ] {
        tm = tm.getter(k, move |cx, rt, call| cx.slot_get(rt, call.this, k));
    }
    tm.obj(rt, reg);
    Cls::new(cx, "ImageData")
        .ctor(|cx, rt, call| {
            need(cx, rt, call, 1, "ImageData")?;
            let a0 = call.arg(0);
            let f = cx.misc(rt, "isU8c");
            if crate::bind::call(cx, rt, f, Value::UNDEFINED, &[a0])? == Value::TRUE {
                need(cx, rt, call, 2, "ImageData")?;
                let len = rt.buffer_bytes(a0).map_or(0, |b| b.len()) as u64;
                let w = to_u32(cx, rt, call.arg(1))? as u64;
                if len == 0 || !len.is_multiple_of(4) {
                    return Err(dom_err(
                        cx,
                        rt,
                        "InvalidStateError",
                        "Failed to construct 'ImageData': The input data has zero elements or its length is not a multiple of 4.",
                    ));
                }
                if w == 0 || !(len / 4).is_multiple_of(w) {
                    return Err(dom_err(cx, rt, "IndexSizeError", "Failed to construct 'ImageData': The input data length is not a multiple of (4 * width)."));
                }
                let h = len / 4 / w;
                if !call.arg(2).is_undefined() && to_u32(cx, rt, call.arg(2))? as u64 != h {
                    return Err(dom_err(
                        cx,
                        rt,
                        "IndexSizeError",
                        "Failed to construct 'ImageData': The input data length is not equal to (4 * width * height).",
                    ));
                }
                return image_data_with(cx, rt, w as u32, h as u32, a0, Some(call));
            }
            need(cx, rt, call, 2, "ImageData")?;
            let w = to_u32(cx, rt, a0)?;
            let h = to_u32(cx, rt, call.arg(1))?;
            if w == 0 || h == 0 {
                return Err(dom_err(
                    cx,
                    rt,
                    "IndexSizeError",
                    &format!("Failed to construct 'ImageData': The source {} is zero or not a number.", if w == 0 { "width" } else { "height" }),
                ));
            }
            let n = w as u64 * h as u64 * 4;
            if n > MAX_IMAGE_DATA {
                return Err(cx.range_error(rt, "Out of memory at ImageData creation."));
            }
            let f = cx.misc(rt, "u8cLen");
            let arr = crate::bind::call(cx, rt, f, Value::UNDEFINED, &[Value::number(n as f64)])?;
            image_data_with(cx, rt, w, h, arr, Some(call))
        })
        .getter("width", |cx, rt, call| {
            match cx.obj_data(rt, call.this).and_then(|d| match cx.s.borrow().objs.get(d) {
                Some(ObjData::ImageData(w, _)) => Some(*w),
                _ => None,
            }) {
                Some(w) => num(w as f64),
                None => Err(cx.type_error(rt, "Illegal invocation")),
            }
        })
        .getter("height", |cx, rt, call| {
            match cx.obj_data(rt, call.this).and_then(|d| match cx.s.borrow().objs.get(d) {
                Some(ObjData::ImageData(_, h)) => Some(*h),
                _ => None,
            }) {
                Some(h) => num(h as f64),
                None => Err(cx.type_error(rt, "Illegal invocation")),
            }
        })
        .getter("data", |cx, rt, call| cx.slot_get(rt, call.this, "data"))
        .getter("colorSpace", |_, rt, _| sv(rt, "srgb"))
        .obj(rt, reg);
    Cls::new(cx, "ImageBitmapRenderingContext")
        .getter("canvas", |cx, rt, call| cx.slot_get(rt, call.this, "canvas"))
        .method("transferFromImageBitmap", 1, transfer_from_image_bitmap)
        .obj(rt, reg);
    Cls::new(cx, "ImageBitmap")
        .getter("width", |cx, rt, call| {
            let d = bitmap_of(cx, rt, call.this)?;
            let w = match cx.s.borrow().objs.get(d) {
                Some(ObjData::Bitmap(b)) => b.image.as_ref().map_or(0, |i| i.width),
                _ => 0,
            };
            num(w as f64)
        })
        .getter("height", |cx, rt, call| {
            let d = bitmap_of(cx, rt, call.this)?;
            let h = match cx.s.borrow().objs.get(d) {
                Some(ObjData::Bitmap(b)) => b.image.as_ref().map_or(0, |i| i.height),
                _ => 0,
            };
            num(h as f64)
        })
        .method("close", 0, |cx, rt, call| {
            let d = bitmap_of(cx, rt, call.this)?;
            if let Some(ObjData::Bitmap(b)) = cx.s.borrow_mut().objs.get_mut(d) {
                b.image = None;
            }
            UNDEF
        })
        .obj(rt, reg);
    let et = reg.get("EventTarget");
    let oc = Cls::new(cx, "OffscreenCanvas")
        .parent(et)
        .ctor(|cx, rt, call| {
            need(cx, rt, call, 2, "OffscreenCanvas")?;
            let w = to_num(cx, rt, call.arg(0))?;
            let h = to_num(cx, rt, call.arg(1))?;
            if !(0.0..=u32::MAX as f64).contains(&w.trunc()) || !(0.0..=u32::MAX as f64).contains(&h.trunc()) {
                return Err(cx.type_error(rt, "Failed to construct 'OffscreenCanvas': Value is outside the 'unsigned long long' value range."));
            }
            let mut s = Surface::new(cx.cv.budget(), None);
            s.resize(cx, w as u32, h as u32);
            new_offscreen(cx, rt, Rc::new(RefCell::new(s)), Some(call))
        })
        .accessor("width", |cx, rt, call| offscreen_size(cx, rt, call, false), |cx, rt, call| offscreen_set_size(cx, rt, call, false))
        .accessor("height", |cx, rt, call| offscreen_size(cx, rt, call, true), |cx, rt, call| offscreen_set_size(cx, rt, call, true))
        .method("getContext", 1, offscreen_get_context)
        .method("convertToBlob", 0, convert_to_blob)
        .method("transferToImageBitmap", 0, transfer_to_image_bitmap);
    crate::events::handler_props(oc, &["contextlost", "contextrestored"]).obj(rt, reg);
    Ok(())
}

/// Metodos del elemento, `createImageBitmap` y ayudantes JS.
pub(crate) fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let h = rt.eval(IMAGE_DATA_JS, "rsm:canvas").map_err(|e| cx.jerr(e))?;
    for name in ["u8c", "u8cLen", "isU8c"] {
        let v = get(cx, rt, h, name)?;
        cx.set_misc(rt, name, v);
    }
    let proto = rt.class_prototype(cx.c().get("HTMLCanvasElement"));
    let methods: [(&str, u32, fn(&Cx, &mut Runtime, &CallInfo) -> HostResult); 4] =
        [("getContext", 1, get_context), ("toDataURL", 0, to_data_url), ("toBlob", 1, to_blob), ("transferControlToOffscreen", 0, transfer_control)];
    for (name, n, f) in methods {
        let c = cx.clone();
        let func = rt.new_function(name, n, move |rt, call| crate::custom::scoped(&c, rt, |rt| f(&c, rt, call)));
        rt.define_property(proto, name, func, false).map_err(|e| cx.jerr(e))?;
    }
    let c = cx.clone();
    rt.register_function("createImageBitmap", 1, move |rt, call| create_image_bitmap(&c, rt, call));
    Ok(())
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
