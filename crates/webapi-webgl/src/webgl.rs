//! `WebGLRenderingContext` (WebGL 1) y sus objetos y extensiones.
//!
//! Cada llamada se valida aqui con el mismo estado de GL que usa el proceso de GPU
//! ([`rsm_webgl::gl::State`]): si da error se anota para `getError` y no se envia nada; si no,
//! se anade su orden al flujo, que se entrega al integrador ([`WebGlBackend`]) al acabar la
//! tarea, al leer pixeles o al llenarse. El renderer no toca nunca la GPU.
//!
//! - Huella digital: `getParameter` da valores genericos, iguales en todos los equipos
//!   (`RENDERER` es "WebKit WebGL"; `WEBGL_debug_renderer_info` no existe) y `readPixels` lleva
//!   la misma perturbacion que `getImageData` del lienzo 2D.
//! - Origenes: subir una imagen, video o lienzo de otro origen sin CORS es `SecurityError`; el
//!   lienzo WebGL nunca queda contaminado.
//! - Sin integrador no hay contexto (`getContext('webgl')` da null), como Chrome sin GPU.
//!
//! No soportado: WebGL en workers, texturas comprimidas, `antialias`
//! (el lienzo no tiene multimuestreo y `getContextAttributes` lo dice), `gl_PointSize` (los
//! puntos miden un pixel), muestrear texturas de profundidad (WEBGL_depth_texture solo sirve como
//! destino), y los objetos de GL no se liberan por recoleccion: viven hasta `delete*` o hasta que
//! desaparece el contexto.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::exc::dom_err;
use crate::gl_backend::{CanvasLayer, GlPixelFormat, GlPixels, WebGlBackend};
use crate::obj::ObjData;
use rsm_dom::NodeId;
use rsm_js::{CallInfo, HostResult, Rooted, Runtime, Value};
use rsm_webgl::caps;
use rsm_webgl::gl::consts::*;
use rsm_webgl::gl::consts2::*;
use rsm_webgl::gl::{self as gl, Attrs, Cmd, GlError, State, UKind};
use rsm_webgl::glsl::ir::{Kind, Scalar};
pub(crate) use rsm_webgl::pixels::*;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

mod exts;
mod methods;
mod params;
mod upload;
mod v2;

use params::get_parameter;
use upload::*;

/// Bytes de ordenes pendientes a partir de los que se envian sin esperar al final de la tarea.
const FLUSH_BYTES: usize = 8 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum GlKind {
    Buffer,
    Texture,
    Renderbuffer,
    Framebuffer,
    Shader,
    Program,
    VertexArray,
    // WebGL 2.
    Query,
    Sampler,
    Sync,
    TransformFeedback,
}

impl GlKind {
    fn class(self) -> &'static str {
        match self {
            GlKind::Buffer => "WebGLBuffer",
            GlKind::Texture => "WebGLTexture",
            GlKind::Renderbuffer => "WebGLRenderbuffer",
            GlKind::Framebuffer => "WebGLFramebuffer",
            GlKind::Shader => "WebGLShader",
            GlKind::Program => "WebGLProgram",
            GlKind::VertexArray => "WebGLVertexArrayObjectOES",
            GlKind::Query => "WebGLQuery",
            GlKind::Sampler => "WebGLSampler",
            GlKind::Sync => "WebGLSync",
            GlKind::TransformFeedback => "WebGLTransformFeedback",
        }
    }
}

/// `WebGLActiveInfo`: nombre, tamano y tipo.
pub(crate) struct GlInfo(pub String, pub i32, pub u32);

/// `WebGLShaderPrecisionFormat`: rangeMin, rangeMax, precision.
pub(crate) struct GlPrec(pub [i32; 3]);

/// Objeto de una extension: contexto y nombre de la extension (cada metodo solo acepta como
/// `this` un objeto de su propia extension).
pub(crate) struct GlExt(pub u64, pub &'static str);

/// Un objeto de GL visto desde la pagina.
pub(crate) struct GlObj {
    ctx: u64,
    kind: GlKind,
    id: u32,
    epoch: u32,
    deleted: bool,
}

/// `WebGLUniformLocation`.
pub(crate) struct GlLoc {
    ctx: u64,
    program: u32,
    link: u64,
    leaf: u32,
    elem: u32,
    epoch: u32,
}

pub(crate) struct GlCtx {
    st: State,
    backend: Option<Box<dyn WebGlBackend>>,
    pending: Vec<u8>,
    error: u32,
    lost: bool,
    /// La perdida la pidio `WEBGL_lose_context` (se puede restaurar con `restoreContext`).
    lost_by_ext: bool,
    /// La pagina cancelo `webglcontextlost`: se restaura.
    restorable: bool,
    /// Ya se anuncio la perdida (`webglcontextlost`). Una orden puede descubrirla a mitad de una
    /// tarea sin anunciarla; el final de la tarea lo hace.
    told: bool,
    canvas: Option<NodeId>,
    attrs: Attrs,
    next_id: u32,
    epoch: u32,
    objs: HashMap<(GlKind, u32), Rooted>,
    ever_bound: HashSet<(GlKind, u32)>,
    exts: Vec<(&'static str, Rooted)>,
    dirty: bool,
    /// Atributos pedidos (para restaurar).
    width: u32,
    height: u32,
    /// Lo de WebGL 2 que solo vive en el renderer (sincronizacion, consultas, retroalimentacion).
    x2: v2::Extra,
    /// Ultima imagen presentada (lo que se ve del lienzo). Con capa, se lee solo si hace falta.
    shown: Option<crate::Bitmap>,
    /// El anfitrion compone la imagen presentada como una capa (`Host::canvas_layer`), con este
    /// tamano: no se lee en cada fotograma.
    layered: Option<(u32, u32)>,
    /// Con capa, `shown` no es aun la ultima imagen presentada.
    shown_stale: bool,
    /// Este lienzo no va como capa: el proceso de GPU no pudo presentarla, o el anfitrion no
    /// pudo ponerla (dentro de un giro, sin un color liso debajo de uno con alfa...).
    no_layer: bool,
    /// Tras un rechazo del anfitrion, la tarea (`x2.tasks`) en que se vuelve a intentar (la
    /// pagina puede haber cambiado) y lo que se espera al siguiente rechazo.
    layer_retry: Option<u64>,
    layer_backoff: u64,
    /// `OffscreenCanvas` del contexto (si no es de un `<canvas>`).
    offscreen: Option<Rooted>,
}

fn ctx_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    cx.s.borrow().objs.get(d).and_then(ObjData::area::<GlCtx>).is_some().then_some(d)
}

fn with<R>(cx: &Cx, d: u64, f: impl FnOnce(&mut GlCtx) -> R) -> Option<R> {
    cx.s.borrow_mut().objs.get_mut(d).and_then(ObjData::area_mut::<GlCtx>).map(f)
}

impl GlCtx {
    /// Aplica una orden validandola: con error lo anota; sin el, la pone en el flujo.
    fn call(&mut self, c: Cmd) -> Result<Option<gl::DrawInfo>, GlError> {
        if self.lost {
            return Err(GlError::InvalidOperation);
        }
        match self.st.apply(&c) {
            Ok(i) => {
                let _ = self.st.take_freed();
                c.encode(&mut self.pending);
                if matches!(c, Cmd::DrawArrays { .. } | Cmd::DrawElements { .. }) {
                    self.x2.drew = true;
                }
                if matches!(c, Cmd::Clear(_) | Cmd::DrawArrays { .. } | Cmd::DrawElements { .. }) && self.st.framebuffer.is_none() {
                    self.dirty = true;
                }
                if self.pending.len() > FLUSH_BYTES {
                    self.send();
                }
                Ok(i)
            }
            Err(e) => {
                self.set_error(e);
                Err(e)
            }
        }
    }
    fn set_error(&mut self, e: GlError) {
        if self.error == NO_ERROR {
            self.error = e.code();
        }
    }
    /// Entrega lo pendiente. Falso si el contexto se perdio.
    fn send(&mut self) -> bool {
        self.hand_over(false)
    }
    /// Como [`Self::send`] sin esperar a saber como fue (`flush`, `fenceSync`).
    fn post(&mut self) -> bool {
        self.hand_over(true)
    }
    /// Enviar no esperara al arranque del proceso de GPU.
    fn ready(&self) -> bool {
        self.backend.as_ref().is_none_or(|b| b.ready())
    }
    fn hand_over(&mut self, no_wait: bool) -> bool {
        // Con el proceso de GPU arrancando, `flush` y `fenceSync` dejan las ordenes aqui: solo cabe
        // una peticion en camino, y la segunda pararia la pagina. Lo acumulado sigue acotado por
        // [`FLUSH_BYTES`], que si se pasa espera como cualquier otra entrega.
        if self.pending.is_empty() || self.lost || (no_wait && !self.ready()) {
            return !self.lost;
        }
        let data = std::mem::take(&mut self.pending);
        let ok = self.backend.as_mut().is_some_and(|b| if no_wait { b.post(&data) } else { b.submit(&data) });
        if !ok {
            self.lost = true;
        }
        ok
    }
    /// Con capa, trae la ultima imagen presentada si aun no se tenia.
    fn read_shown(&mut self) {
        if std::mem::take(&mut self.shown_stale) {
            self.shown = self.backend.as_mut().and_then(|b| b.shown_frame()).and_then(|p| to_bitmap(&p, self.attrs));
        }
    }
    fn alloc(&mut self) -> Option<u32> {
        if self.next_id >= 1 << 30 {
            self.set_error(GlError::OutOfMemory);
            return None;
        }
        self.next_id += 1;
        Some(self.next_id)
    }
}

// ---- contexto ----

/// `getContext('webgl')` (modo 3 del lienzo) y `getContext('webgl2')` (modo 4).
#[doc(hidden)] // interno de rsm-webapi
pub fn get_context(cx: &Cx, rt: &mut Runtime, n: Option<NodeId>, el: Value, existing: Value, mode: Value, opts: Value, webgl2: bool) -> HostResult {
    let my_mode = if webgl2 { 4.0 } else { 3.0 };
    if webgl2 && !cx.with_host(|h, _| h.webgl2_enabled()) {
        return Ok(Value::NULL);
    }
    if mode.as_number() == Some(my_mode) {
        return Ok(existing);
    }
    if mode.as_number().is_some() {
        return Ok(Value::NULL);
    }
    let req = Attrs {
        alpha: dict_bool(cx, rt, opts, "alpha", true)?,
        depth: dict_bool(cx, rt, opts, "depth", true)?,
        stencil: dict_bool(cx, rt, opts, "stencil", false)?,
        antialias: dict_bool(cx, rt, opts, "antialias", true)?,
        premultiplied_alpha: dict_bool(cx, rt, opts, "premultipliedAlpha", true)?,
        preserve_drawing_buffer: dict_bool(cx, rt, opts, "preserveDrawingBuffer", false)?,
        webgl2,
    };
    let fail_major = dict_bool(cx, rt, opts, "failIfMajorPerformanceCaveat", false)?;
    let _ = fail_major;
    let Some(backend) = cx.with_host(|h, _| h.webgl_backend()) else { return Ok(Value::NULL) };
    // Sin multimuestreo: el atributo efectivo es falso.
    let attrs = Attrs { antialias: false, ..req };
    let (w, h) = match n {
        Some(n) => crate::canvas::canvas_size(cx, n),
        None => crate::canvas::offscreen_dims(cx, rt, el).unwrap_or((300, 150)),
    };
    let (w, h) = (w.clamp(1, gl::MAX_CANVAS_SIDE), h.clamp(1, gl::MAX_CANVAS_SIDE));
    let offscreen = if n.is_none() { Some(rt.root(el)) } else { None };
    let mut g = GlCtx {
        st: State::new(),
        backend: Some(backend),
        pending: Vec::new(),
        error: NO_ERROR,
        lost: false,
        lost_by_ext: false,
        restorable: false,
        told: false,
        canvas: n,
        attrs,
        next_id: 0,
        epoch: 0,
        objs: HashMap::new(),
        ever_bound: HashSet::new(),
        exts: Vec::new(),
        dirty: true,
        width: w,
        height: h,
        x2: v2::Extra::default(),
        shown: None,
        layered: None,
        shown_stale: false,
        no_layer: false,
        layer_retry: None,
        layer_backoff: LAYER_BACKOFF.0,
        offscreen,
    };
    if g.call(Cmd::Init { attrs, width: w, height: h }).is_err() {
        return Ok(Value::NULL);
    }
    g.call(Cmd::Clear(COLOR_BUFFER_BIT | DEPTH_BUFFER_BIT | STENCIL_BUFFER_BIT)).ok();
    let c = cx.c().get(if webgl2 { "WebGL2RenderingContext" } else { "WebGLRenderingContext" });
    let o = cx.new_obj(rt, c, ObjData::area_new(g))?;
    if let Some(d) = cx.obj_data(rt, o) {
        CONTEXTS.with(|c| c.borrow_mut().push((cx as *const Cx as usize, d)));
    }
    cx.slot_set(rt, o, "canvas", el)?;
    cx.slot_set(rt, el, "ctx", o)?;
    cx.slot_set(rt, el, "mode", Value::number(my_mode))?;
    Ok(o)
}

/// Imagen de un `<canvas>` con contexto WebGL como fuente (`drawImage`, `texImage2D`...): el
/// dibujo de esta tarea si lo hay (sin presentarlo) y si no lo que se ve. `None`: no es WebGL.
#[doc(hidden)] // interno de rsm-webapi
pub fn canvas_snapshot(cx: &Cx, rt: &mut Runtime, el: Value) -> Res<Option<crate::Bitmap>> {
    let ctx = cx.slot_get(rt, el, "ctx")?;
    let Some(d) = ctx_of(cx, rt, ctx) else { return Ok(None) };
    Ok(with(cx, d, |g| {
        if g.lost {
            return None;
        }
        if g.dirty {
            g.send();
            let p = g.backend.as_mut().and_then(|b| b.peek_frame())?;
            return to_bitmap(&p, g.attrs);
        }
        g.read_shown();
        g.shown.clone()
    })
    .flatten())
}

/// `texImage2D(video)` de GPU a GPU: define el nivel con el tamano del video y pide la copia
/// del fotograma (el navegador comprueba que el video es de esta pagina). Verdadero si se hizo
/// o si la orden dio un error de GL (ya anotado); falso para seguir subiendo sus pixeles.
#[allow(clippy::too_many_arguments)]
pub(super) fn video_gpu_upload(
    cx: &Cx,
    rt: &mut Runtime,
    d: u64,
    src: Value,
    target: u32,
    level: i32,
    internal: u32,
    format: u32,
    ty: u32,
    flip: bool,
) -> bool {
    let Some(n) = cx.node_of(rt, src) else { return false };
    let Some((player, w, h)) = cx.with_host(|h, doc| h.video_player(doc, n)) else { return false };
    if w == 0 || h == 0 || level < 0 || format != RGBA || ty != UNSIGNED_BYTE || !matches!(internal, RGBA | RGBA8 | SRGB8_ALPHA8) {
        return false;
    }
    // Reglas de origen: `video_player` solo da videos cuya respuesta no fue opaca; los demas
    // siguen la ruta normal, que da SecurityError.
    with(cx, d, |g| {
        if g.lost {
            return true;
        }
        // Sin proceso de GPU aun, ningun video se decodifica en el: se suben sus pixeles.
        if !g.ready() {
            return false;
        }
        if g.call(Cmd::TexImage2D { target, level, internal, width: w as i32, height: h as i32, format, ty, data: None }).is_err() {
            return true;
        }
        if !g.send() {
            return true;
        }
        g.backend.as_mut().is_some_and(|b| b.video_copy(player, target, level as u32, flip))
    })
    .unwrap_or(false)
}

/// Contexto de `this`, con el tamano del lienzo al dia.
fn this(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    let d = ctx_of(cx, rt, call.this).ok_or_else(|| cx.type_error(rt, "Illegal invocation"))?;
    let (canvas, off) = with(cx, d, |g| (g.canvas, g.offscreen.as_ref().map(|r| r.get(rt)))).unwrap_or((None, None));
    let size = match (canvas, off) {
        (Some(n), _) => Some(crate::canvas::canvas_size(cx, n)),
        (None, Some(o)) => crate::canvas::offscreen_dims(cx, rt, o),
        _ => None,
    };
    if let Some((w, h)) = size {
        let (w, h) = (w.clamp(1, gl::MAX_CANVAS_SIDE), h.clamp(1, gl::MAX_CANVAS_SIDE));
        with(cx, d, |g| {
            if (g.width, g.height) != (w, h) {
                g.width = w;
                g.height = h;
                g.dirty = true;
                if !g.lost {
                    let _ = g.call(Cmd::Resize { width: w, height: h });
                }
            }
        });
    }
    Ok(d)
}

thread_local! {
    /// Contextos vivos de cada `Cx` del hilo (por su direccion).
    static CONTEXTS: std::cell::RefCell<Vec<(usize, u64)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Publica los fotogramas del lienzo por defecto que cambiaron en esta tarea.
#[doc(hidden)] // interno de rsm-webapi
pub fn flush(cx: &Cx, rt: &mut Runtime) {
    let key = cx as *const Cx as usize;
    let ids: Vec<u64> = CONTEXTS.with(|c| {
        let mut c = c.borrow_mut();
        c.retain(|(k, d)| *k != key || cx.s.borrow().objs.get(*d).and_then(ObjData::area::<GlCtx>).is_some());
        c.iter().filter(|(k, _)| *k == key).map(|(_, d)| *d).collect()
    });
    let mut placed = false;
    let layers = !ids.is_empty() && cx.with_host(|h, _| h.gl_layers());
    for d in ids {
        // Un `OffscreenCanvas` solo presenta si esta enlazado a un `<canvas>`; si no, lo dibujado
        // sigue en el lienzo para `transferToImageBitmap`.
        let off = with(cx, d, |g| g.offscreen.as_ref().map(|r| r.get(rt))).flatten();
        let shows = off.is_none_or(|o| crate::canvas::has_placeholder(cx, rt, o));
        let out = with(cx, d, |g| {
            // Con el proceso de GPU arrancando, el final de la tarea no espera por el: el lienzo
            // queda pendiente y se presenta cuando llega (`Window::present_webgl`). Sus objetos de
            // sincronizacion tampoco se dan por cumplidos.
            if !g.lost && !g.ready() {
                return None;
            }
            g.x2.tasks += 1;
            g.send();
            if g.layer_retry.is_some_and(|t| g.x2.tasks >= t) {
                (g.layer_retry, g.no_layer) = (None, false);
            }
            // Un `<canvas>` puede ir como capa: basta presentar, sin leer la imagen. Si no se
            // puede presentar asi, este lienzo sigue por la ruta de siempre.
            let ctx = g.backend.as_ref().and_then(|b| b.layer()).filter(|_| layers && g.canvas.is_some() && !g.no_layer && !g.lost);
            let mut layer = None;
            if let Some(ctx) = ctx
                && g.dirty
            {
                if g.backend.as_mut().is_some_and(|b| b.snapshot()) {
                    g.dirty = false;
                    g.shown = None;
                    g.shown_stale = true;
                    if g.layered != Some((g.width, g.height)) {
                        g.layered = Some((g.width, g.height));
                        layer = Some(Some(CanvasLayer { ctx, width: g.width, height: g.height, opaque: !g.attrs.alpha }));
                    }
                } else {
                    g.no_layer = true;
                }
            }
            let on = ctx.is_some() && !g.no_layer;
            let frame = if g.dirty && !g.lost && shows && !on {
                g.dirty = false;
                g.backend.as_mut().and_then(|b| b.frame()).map(|p| to_bitmap(&p, g.attrs))
            } else {
                None
            };
            // Deja la capa: la pagina vuelve a pintar el lienzo con lo ultimo presentado (nada
            // si el contexto se perdio).
            if !on && g.layered.take().is_some() {
                layer = Some(None);
                if frame.is_none() && !g.lost {
                    g.read_shown();
                }
            }
            let newly_lost = g.lost && !g.told;
            let unlayered = matches!(layer, Some(None)) && frame.is_none();
            Some((g.canvas, frame.or_else(|| unlayered.then(|| if g.lost { None } else { g.shown.clone() })), layer, newly_lost))
        });
        let Some((canvas, frame, layer, newly_lost)) = out.flatten() else { continue };
        if let (Some(n), Some(l)) = (canvas, layer) {
            cx.with_host(|h, doc| h.canvas_layer(doc, n, l));
        }
        if let Some(bmp) = frame {
            with(cx, d, |g| g.shown = bmp.clone());
            match (canvas, off) {
                (Some(n), _) => cx.with_host(|h, doc| h.canvas_frame(doc, n, bmp)),
                (None, Some(o)) => placed |= crate::canvas::to_placeholder(cx, rt, o, bmp),
                _ => {}
            }
        }
        if newly_lost {
            lose(cx, rt, d, false);
        }
    }
    if placed {
        crate::canvas::poll_placeholders(cx);
    }
}

/// Tareas que un lienzo rechazado espera para volver a intentar la capa: la primera vez y como
/// mucho (se dobla en cada rechazo seguido; un segundo son unas 60 a 60 fps).
const LAYER_BACKOFF: (u64, u64) = (60, 3840);

/// El anfitrion no pudo poner la capa de estos `<canvas>` (`Host::canvas_layer`): vuelven a la
/// ruta de siempre en el acto ([`flush`]), con lo ultimo presentado, y la intentan de nuevo
/// pasado un rato que crece con cada rechazo.
#[doc(hidden)] // interno de rsm-webapi
pub fn refuse_layers(cx: &Cx, rt: &mut Runtime, nodes: &[NodeId]) {
    let key = cx as *const Cx as usize;
    let ids: Vec<u64> = CONTEXTS.with(|c| c.borrow().iter().filter(|(k, _)| *k == key).map(|(_, d)| *d).collect());
    for d in ids {
        with(cx, d, |g| {
            if g.canvas.is_some_and(|n| nodes.contains(&n)) && !g.no_layer {
                g.no_layer = true;
                g.layer_retry = Some(g.x2.tasks.saturating_add(g.layer_backoff));
                g.layer_backoff = g.layer_backoff.saturating_mul(2).min(LAYER_BACKOFF.1);
            }
        });
    }
    flush(cx, rt);
}

/// RGBA de abajo arriba a BGRA premultiplicado de arriba abajo.
fn to_bitmap(p: &GlPixels, a: Attrs) -> Option<crate::Bitmap> {
    if p.format != GlPixelFormat::Rgba8 || p.width == 0 || p.height == 0 {
        return None;
    }
    let (w, h) = (p.width as usize, p.height as usize);
    if p.data.len() != w * h * 4 {
        return None;
    }
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        let src = &p.data[(h - 1 - y) * w * 4..(h - y) * w * 4];
        let dst = &mut out[y * w * 4..(y + 1) * w * 4];
        for (s, d) in src.as_chunks::<4>().0.iter().zip(dst.as_chunks_mut::<4>().0.iter_mut()) {
            let alpha = if a.alpha { s[3] } else { 255 };
            let m = |c: u8| if a.premultiplied_alpha || !a.alpha { c.min(alpha) } else { ((c as u32 * alpha as u32 + 127) / 255) as u8 };
            *d = [m(s[2]), m(s[1]), m(s[0]), alpha];
        }
    }
    crate::Bitmap::new(p.width, p.height, out.into())
}

/// Pierde el contexto y avisa (en una tarea).
fn lose(cx: &Cx, _rt: &mut Runtime, d: u64, by_ext: bool) {
    let fresh = with(cx, d, |g| {
        if g.told {
            return None;
        }
        g.told = true;
        g.lost = true;
        g.lost_by_ext = by_ext;
        g.pending.clear();
        g.error = CONTEXT_LOST_WEBGL;
        g.epoch += 1;
        g.objs.clear();
        Some(())
    })
    .flatten();
    if fresh.is_none() {
        return;
    }
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let Some((t, tv)) = event_target(cx, rt, d)? else { return Ok(()) };
            let (ev, ed) = crate::events::new_event(cx, rt, "WebGLContextEvent", "webglcontextlost", false, true)?;
            crate::events::with_event(cx, ed, |e| e.trusted = true);
            let go_on = crate::events::dispatch(cx, rt, t, tv, ev, ed)?;
            // Cancelado: la pagina quiere que se restaure.
            let auto = with(cx, d, |g| {
                g.restorable = !go_on;
                !go_on && !g.lost_by_ext
            })
            .unwrap_or(false);
            if auto {
                restore(cx, d);
            }
            Ok(())
        }),
    );
}

fn restore(cx: &Cx, d: u64) {
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let ok = with(cx, d, |g| {
                if !g.lost || !g.restorable || !g.backend.as_mut().is_some_and(|b| b.reset()) {
                    return None;
                }
                g.st = State::new();
                g.pending.clear();
                g.lost = false;
                g.told = false;
                g.lost_by_ext = false;
                g.restorable = false;
                (g.no_layer, g.layer_retry, g.layer_backoff) = (false, None, LAYER_BACKOFF.0);
                g.error = NO_ERROR;
                g.ever_bound.clear();
                g.exts.clear();
                let (attrs, w, h) = (g.attrs, g.width, g.height);
                g.call(Cmd::Init { attrs, width: w, height: h }).ok()?;
                g.dirty = true;
                Some(())
            })
            .flatten();
            if ok.is_some()
                && let Some((t, tv)) = event_target(cx, rt, d)?
            {
                let (ev, ed) = crate::events::new_event(cx, rt, "WebGLContextEvent", "webglcontextrestored", false, true)?;
                crate::events::with_event(cx, ed, |e| e.trusted = true);
                crate::events::dispatch(cx, rt, t, tv, ev, ed)?;
            }
            Ok(())
        }),
    );
}

/// Donde van los eventos de perdida y recuperacion del contexto: su `<canvas>` o su
/// `OffscreenCanvas` (tambien en un worker).
fn event_target(cx: &Cx, rt: &mut Runtime, d: u64) -> Res<Option<(crate::events::Tgt, Value)>> {
    let (canvas, off) = with(cx, d, |g| (g.canvas, g.offscreen.as_ref().map(|r| r.get(rt)))).unwrap_or((None, None));
    Ok(match (canvas, off) {
        (Some(n), _) => Some((crate::events::Tgt::Node(n), cx.wrap(rt, n)?)),
        (None, Some(o)) => Some((crate::events::target_of(cx, rt, o)?, o)),
        _ => None,
    })
}

// ---- argumentos ----

fn a_u32(cx: &Cx, rt: &mut Runtime, call: &CallInfo, i: usize) -> Res<u32> {
    to_u32(cx, rt, call.arg(i))
}
fn a_i32(cx: &Cx, rt: &mut Runtime, call: &CallInfo, i: usize) -> Res<i32> {
    to_i32(cx, rt, call.arg(i))
}
fn a_f32(cx: &Cx, rt: &mut Runtime, call: &CallInfo, i: usize) -> Res<f32> {
    Ok(to_num(cx, rt, call.arg(i))? as f32)
}
/// `GLintptr` / `GLsizeiptr` (long long).
fn a_i64(cx: &Cx, rt: &mut Runtime, call: &CallInfo, i: usize) -> Res<i64> {
    to_i64(cx, rt, call.arg(i))
}
fn need_n(cx: &Cx, rt: &mut Runtime, call: &CallInfo, n: usize, what: &str) -> Res<()> {
    need(cx, rt, call, n, &format!("{what}' on 'WebGLRenderingContext"))
}

/// Objeto de GL (o null). Tipo equivocado: `TypeError`. Devuelve (id, de este contexto y vivo).
enum ObjArg {
    Null,
    Ok(u32),
    /// De otro contexto o de antes de una perdida.
    Foreign,
    Deleted,
}

fn obj_arg(cx: &Cx, rt: &mut Runtime, v: Value, d: u64, kind: GlKind, what: &str) -> Res<ObjArg> {
    if v.is_nullish() {
        return Ok(ObjArg::Null);
    }
    let info = cx.obj_data(rt, v).and_then(|od| match cx.s.borrow().objs.get(od).and_then(ObjData::area::<GlObj>) {
        Some(o) if o.kind == kind => Some((o.ctx, o.id, o.epoch, o.deleted)),
        _ => None,
    });
    let Some((ctx, id, epoch, deleted)) = info else {
        return Err(cx.type_error(rt, &format!("Failed to execute '{what}' on 'WebGLRenderingContext': parameter is not of type '{}'.", kind.class())));
    };
    let cur_gen = with(cx, d, |g| g.epoch).unwrap_or(0);
    if ctx != d || epoch != cur_gen {
        return Ok(ObjArg::Foreign);
    }
    Ok(if deleted { ObjArg::Deleted } else { ObjArg::Ok(id) })
}

/// Id para una orden: null es 0; otro contexto o borrado, error de operacion.
fn obj_id(cx: &Cx, d: u64, a: ObjArg) -> Option<u32> {
    match a {
        ObjArg::Null => Some(0),
        ObjArg::Ok(i) => Some(i),
        _ => {
            with(cx, d, |g| {
                if !g.lost {
                    g.set_error(GlError::InvalidOperation)
                }
            });
            None
        }
    }
}

/// [`number_list`] del argumento `at` seguido de `srcOffset` y `srcLength` (argumentos `off` y
/// `off + 1`), copiando de un typed array solo ese tramo: con la memoria de WebAssembly la vista
/// es el monton entero. `None`: error ya anotado.
#[allow(clippy::too_many_arguments)]
fn number_window(cx: &Cx, rt: &mut Runtime, call: &CallInfo, at: usize, off: usize, float: bool, what: &str, d: u64) -> Res<Option<Vec<u32>>> {
    let v = call.arg(at);
    let want = if float { "Float32Array" } else { "Int32Array" };
    if rt.typed_array_type(v) == Some(want)
        && let Some(bytes) = rt.allow_shared_len(v)
    {
        let Some((from, n)) = v2::src_bounds(cx, rt, call, off, bytes / 4, d) else { return Ok(None) };
        let b = rt.allow_shared_range(v, from * 4, n * 4).unwrap_or_default();
        return Ok(Some(words(&b)));
    }
    let list = number_list(cx, rt, v, float, what)?;
    Ok(v2::src_range(cx, rt, call, off, list, d))
}

/// Palabras de 32 bits de unos bytes.
fn words(b: &[u8]) -> Vec<u32> {
    b.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
}

/// Lista de numeros de un typed array del tipo dado o de una secuencia.
fn number_list(cx: &Cx, rt: &mut Runtime, v: Value, float: bool, what: &str) -> Res<Vec<u32>> {
    let want = if float { "Float32Array" } else { "Int32Array" };
    if let Some(t) = rt.typed_array_type(v)
        && t == want
    {
        let b = rt.allow_shared_bytes(v).unwrap_or_default();
        return Ok(words(&b));
    }
    if rt.is_array_value(v) || (v.is_object() && rt.typed_array_type(v).is_some()) {
        let lv = get(cx, rt, v, "length")?;
        let len = to_u32(cx, rt, lv)? as usize;
        if len > 1 << 20 {
            return Err(cx.range_error(rt, "Array too large"));
        }
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            let e = get(cx, rt, v, &i.to_string())?;
            if float {
                out.push((to_num(cx, rt, e)? as f32).to_bits());
            } else {
                out.push(to_i32(cx, rt, e)? as u32);
            }
        }
        return Ok(out);
    }
    Err(cx.type_error(rt, &format!("Failed to execute '{what}' on 'WebGLRenderingContext': The provided value cannot be converted to a sequence.")))
}

// ---- valores de vuelta ----

enum Out {
    Null,
    Num(f64),
    Bool(bool),
    Str(String),
    F32(Vec<f32>),
    I32(Vec<i32>),
    U32(Vec<u32>),
    Bools(Vec<bool>),
    Obj(GlKind, u32),
}

const HELPERS_JS: &str = "(() => { 'use strict'; const F = Float32Array, I = Int32Array, U = Uint32Array; return { f32: b => new F(b), i32: b => new I(b), u32: b => new U(b), list: (...a) => a }; })()";

fn out(cx: &Cx, rt: &mut Runtime, d: u64, o: Out) -> HostResult {
    let typed = |rt: &mut Runtime, name: &str, bytes: Vec<u8>| -> HostResult {
        let buf = rt.array_buffer(&bytes).map_err(|e| cx.jerr(e))?;
        let f = cx.misc(rt, name);
        call_fn(cx, rt, f, &[buf])
    };
    match o {
        Out::Null => Ok(Value::NULL),
        Out::Num(n) => num(n),
        Out::Bool(b) => boolean(b),
        Out::Str(s) => sv(rt, &s),
        Out::F32(v) => typed(rt, "gl_f32", v.iter().flat_map(|x| x.to_le_bytes()).collect()),
        Out::I32(v) => typed(rt, "gl_i32", v.iter().flat_map(|x| x.to_le_bytes()).collect()),
        Out::U32(v) => typed(rt, "gl_u32", v.iter().flat_map(|x| x.to_le_bytes()).collect()),
        Out::Bools(v) => {
            let f = cx.misc(rt, "gl_list");
            let args: Vec<Value> = v.into_iter().map(Value::boolean).collect();
            call_fn(cx, rt, f, &args)
        }
        Out::Obj(k, id) => Ok(with(cx, d, |g| g.objs.get(&(k, id)).map(|r| r.get(rt))).flatten().unwrap_or(Value::NULL)),
    }
}

fn call_fn(cx: &Cx, rt: &mut Runtime, f: Value, args: &[Value]) -> HostResult {
    rt.call_function(f, Value::UNDEFINED, args).map_err(|e| cx.jerr(e))
}

// ---- creacion y borrado de objetos ----

fn create(cx: &Cx, rt: &mut Runtime, call: &CallInfo, kind: GlKind) -> HostResult {
    let d = this(cx, rt, call)?;
    let id = with(cx, d, |g| if g.lost { None } else { g.alloc() }).flatten();
    let Some(id) = id else { return Ok(Value::NULL) };
    let cmd = match kind {
        GlKind::Buffer => Cmd::CreateBuffer(id),
        GlKind::Texture => Cmd::CreateTexture(id),
        GlKind::Renderbuffer => Cmd::CreateRenderbuffer(id),
        GlKind::Framebuffer => Cmd::CreateFramebuffer(id),
        GlKind::Program => Cmd::CreateProgram(id),
        GlKind::VertexArray => Cmd::CreateVertexArray(id),
        GlKind::Query => Cmd::V2(gl::Cmd2::CreateQuery(id)),
        GlKind::Sampler => Cmd::V2(gl::Cmd2::CreateSampler(id)),
        GlKind::TransformFeedback => Cmd::V2(gl::Cmd2::CreateTransformFeedback(id)),
        GlKind::Shader | GlKind::Sync => unreachable!(),
    };
    if with(cx, d, |g| g.call(cmd).is_ok()) != Some(true) {
        return Ok(Value::NULL);
    }
    new_wrapper(cx, rt, d, kind, id)
}

fn new_wrapper(cx: &Cx, rt: &mut Runtime, d: u64, kind: GlKind, id: u32) -> HostResult {
    let (epoch, v2) = with(cx, d, |g| (g.epoch, g.st.exts.webgl2)).unwrap_or((0, false));
    let c = cx.c().get(if kind == GlKind::VertexArray && v2 { "WebGLVertexArrayObject" } else { kind.class() });
    let o = cx.new_obj(rt, c, ObjData::area_new(GlObj { ctx: d, kind, id, epoch, deleted: false }))?;
    let r = rt.root(o);
    with(cx, d, |g| g.objs.insert((kind, id), r));
    Ok(o)
}

fn delete(cx: &Cx, rt: &mut Runtime, call: &CallInfo, kind: GlKind, what: &str) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 1, what)?;
    let v = call.arg(0);
    let a = obj_arg(cx, rt, v, d, kind, what)?;
    let id = match a {
        ObjArg::Null | ObjArg::Deleted => return UNDEF,
        ObjArg::Foreign => {
            with(cx, d, |g| {
                if !g.lost {
                    g.set_error(GlError::InvalidOperation)
                }
            });
            return UNDEF;
        }
        ObjArg::Ok(i) => i,
    };
    let cmd = match kind {
        GlKind::Buffer => Cmd::DeleteBuffer(id),
        GlKind::Texture => Cmd::DeleteTexture(id),
        GlKind::Renderbuffer => Cmd::DeleteRenderbuffer(id),
        GlKind::Framebuffer => Cmd::DeleteFramebuffer(id),
        GlKind::Shader => Cmd::DeleteShader(id),
        GlKind::Program => Cmd::DeleteProgram(id),
        GlKind::VertexArray => Cmd::DeleteVertexArray(id),
        GlKind::Query => Cmd::V2(gl::Cmd2::DeleteQuery(id)),
        GlKind::Sampler => Cmd::V2(gl::Cmd2::DeleteSampler(id)),
        GlKind::TransformFeedback => Cmd::V2(gl::Cmd2::DeleteTransformFeedback(id)),
        GlKind::Sync => {
            // Solo existen en el renderer.
            let ok = with(cx, d, |g| {
                g.x2.forget(kind, id);
                g.objs.remove(&(kind, id)).is_some()
            });
            if ok == Some(true)
                && let Some(od) = cx.obj_data(rt, v)
                && let Some(o) = cx.s.borrow_mut().objs.get_mut(od).and_then(ObjData::area_mut::<GlObj>)
            {
                o.deleted = true;
            }
            return UNDEF;
        }
    };
    let ok = with(cx, d, |g| {
        let serial = if kind == GlKind::Buffer { g.st.buffers.get(&id).map(|b| b.borrow().track.serial) } else { None };
        let ok = g.call(cmd).is_ok();
        if ok {
            // Un buffer borrado que sigue en un objeto de retroalimentacion conserva su envoltorio:
            // `getIndexedParameter` lo devuelve. Se suelta cuando ya nadie lo tiene.
            let held = if g.st.exts.webgl2 { g.st.tf_held_serials() } else { Vec::new() };
            match serial {
                Some(s) if held.contains(&s) => {
                    g.x2.zombies.insert(s, id);
                }
                _ => {
                    g.objs.remove(&(kind, id));
                }
            }
            let gone: Vec<(u64, u32)> = g.x2.zombies.iter().filter(|(s, _)| !held.contains(s)).map(|(s, i)| (*s, *i)).collect();
            for (s, i) in gone {
                g.x2.zombies.remove(&s);
                g.objs.remove(&(GlKind::Buffer, i));
            }
        }
        ok
    });
    if ok == Some(true)
        && let Some(od) = cx.obj_data(rt, v)
        && let Some(o) = cx.s.borrow_mut().objs.get_mut(od).and_then(ObjData::area_mut::<GlObj>)
    {
        o.deleted = true;
    }
    UNDEF
}

fn is_obj(cx: &Cx, rt: &mut Runtime, call: &CallInfo, kind: GlKind, what: &str) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 1, what)?;
    let a = obj_arg(cx, rt, call.arg(0), d, kind, what)?;
    let ObjArg::Ok(id) = a else { return boolean(false) };
    let r = with(cx, d, |g| {
        if g.lost {
            return false;
        }
        match kind {
            GlKind::Shader => g.st.shaders.contains_key(&id),
            GlKind::Program => g.st.programs.contains_key(&id),
            GlKind::Buffer => g.st.buffers.get(&id).is_some_and(|b| b.borrow().kind.is_some()),
            GlKind::Texture => g.st.textures.get(&id).is_some_and(|t| t.borrow().target.is_some()),
            GlKind::Sampler => g.st.v2.samplers.contains_key(&id),
            GlKind::Sync => g.x2.syncs.contains_key(&id),
            _ => g.ever_bound.contains(&(kind, id)),
        }
    });
    boolean(r == Some(true))
}

// ---- llamadas simples ----

/// Ejecuta una orden construida con los argumentos ya convertidos.
fn simple(cx: &Cx, rt: &mut Runtime, call: &CallInfo, n: usize, what: &str, f: impl FnOnce(&Cx, &mut Runtime, &CallInfo) -> Res<Cmd>) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, n, what)?;
    let c = f(cx, rt, call)?;
    with(cx, d, |g| {
        if !g.lost {
            let _ = g.call(c);
        }
    });
    UNDEF
}

fn bind(cx: &Cx, rt: &mut Runtime, call: &CallInfo, kind: GlKind, what: &str) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 2, what)?;
    let target = a_u32(cx, rt, call, 0)?;
    let a = obj_arg(cx, rt, call.arg(1), d, kind, what)?;
    if matches!(a, ObjArg::Deleted) {
        // Enlazar un objeto borrado: INVALID_OPERATION en WebGL.
        with(cx, d, |g| {
            if !g.lost {
                g.set_error(GlError::InvalidOperation)
            }
        });
        return UNDEF;
    }
    let Some(id) = obj_id(cx, d, a) else { return UNDEF };
    let cmd = match kind {
        GlKind::Buffer => Cmd::BindBuffer(target, id),
        GlKind::Texture => Cmd::BindTexture(target, id),
        GlKind::Renderbuffer => Cmd::BindRenderbuffer(target, id),
        GlKind::Framebuffer => Cmd::BindFramebuffer(target, id),
        _ => return UNDEF,
    };
    with(cx, d, |g| {
        if !g.lost && g.call(cmd).is_ok() && id != 0 {
            g.ever_bound.insert((kind, id));
        }
    });
    UNDEF
}

fn uniform(cx: &Cx, rt: &mut Runtime, call: &CallInfo, kind: UKind, vector: bool, what: &str) -> HostResult {
    let d = this(cx, rt, call)?;
    let matrix = matches!(kind, UKind::Mat(_) | UKind::MatCR(..));
    let webgl2 = with(cx, d, |g| g.st.exts.webgl2).unwrap_or(false);
    let n = kind.comps();
    let argc = if matrix {
        3
    } else if vector {
        2
    } else {
        1 + n
    };
    need_n(cx, rt, call, argc, what)?;
    let loc = call.arg(0);
    let data: Vec<u32> = if matrix {
        let transpose = to_bool(rt, call.arg(1));
        if transpose && !webgl2 {
            with(cx, d, |g| {
                if !g.lost {
                    g.set_error(GlError::InvalidValue)
                }
            });
            return UNDEF;
        }
        let Some(list) = number_window(cx, rt, call, 2, 3, true, what, d)? else { return UNDEF };
        if transpose { rsm_webgl::pixels::transpose(kind, list) } else { list }
    } else if vector {
        let float = matches!(kind, UKind::Float(_));
        if webgl2 {
            let Some(list) = number_window(cx, rt, call, 1, 2, float, what, d)? else { return UNDEF };
            list
        } else {
            number_list(cx, rt, call.arg(1), float, what)?
        }
    } else {
        let mut v = Vec::with_capacity(n);
        for i in 0..n {
            v.push(match kind {
                UKind::Float(_) => a_f32(cx, rt, call, 1 + i)?.to_bits(),
                _ => a_i32(cx, rt, call, 1 + i)? as u32,
            });
        }
        v
    };
    if loc.is_nullish() {
        return UNDEF;
    }
    let l = cx
        .obj_data(rt, loc)
        .and_then(|od| cx.s.borrow().objs.get(od).and_then(ObjData::area::<GlLoc>).map(|l| (l.ctx, l.program, l.link, l.leaf, l.elem, l.epoch)));
    let Some((lctx, program, link, leaf, elem, epoch)) = l else {
        return Err(cx.type_error(rt, &format!("Failed to execute '{what}' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'.")));
    };
    with(cx, d, |g| {
        if g.lost {
            return;
        }
        let ok = lctx == d
            && epoch == g.epoch
            && g.st.program.as_ref().is_some_and(|p| p.borrow().linked.as_ref().is_some_and(|l| l.borrow().serial == link))
            && g.st.programs.get(&program).is_some_and(|p| g.st.program.as_ref().is_some_and(|c| Rc::ptr_eq(c, p)));
        if !ok {
            g.set_error(GlError::InvalidOperation);
            return;
        }
        let _ = g.call(Cmd::Uniform { leaf, elem, kind, data });
    });
    UNDEF
}

fn vertex_attrib(cx: &Cx, rt: &mut Runtime, call: &CallInfo, n: usize, vector: bool, what: &str) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, if vector { 2 } else { 1 + n }, what)?;
    let index = a_u32(cx, rt, call, 0)?;
    let mut v = [0.0, 0.0, 0.0, 1.0];
    if vector {
        let list = number_list(cx, rt, call.arg(1), true, what)?;
        if list.len() < n {
            with(cx, d, |g| {
                if !g.lost {
                    g.set_error(GlError::InvalidValue)
                }
            });
            return UNDEF;
        }
        for (i, x) in list.iter().take(n).enumerate() {
            v[i] = f32::from_bits(*x);
        }
    } else {
        for (i, slot) in v.iter_mut().enumerate().take(n) {
            *slot = a_f32(cx, rt, call, 1 + i)?;
        }
    }
    with(cx, d, |g| {
        if !g.lost {
            let _ = g.call(Cmd::VertexAttrib(index, v));
        }
    });
    UNDEF
}

// ---- texturas ----

// ---- lectura de pixeles ----

fn read_pixels(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 7, "readPixels")?;
    let x = a_i32(cx, rt, call, 0)?;
    let y = a_i32(cx, rt, call, 1)?;
    let w = a_i32(cx, rt, call, 2)?;
    let h = a_i32(cx, rt, call, 3)?;
    let format = a_u32(cx, rt, call, 4)?;
    let ty = a_u32(cx, rt, call, 5)?;
    let dst = call.arg(6);
    let Some(view) = rt.typed_array_type(dst) else {
        return Err(cx.type_error(rt, "Failed to execute 'readPixels' on 'WebGLRenderingContext': parameter 7 is not of type 'ArrayBufferView'."));
    };
    let res = with(cx, d, |g| {
        if g.lost {
            return None;
        }
        if let Err(e) = g.st.check_read_pixels(w, h, format, ty) {
            g.set_error(e);
            return None;
        }
        let ok = match ty {
            UNSIGNED_BYTE => view == "Uint8Array" || view == "Uint8ClampedArray",
            FLOAT => view == "Float32Array",
            _ => false,
        };
        if !ok {
            g.set_error(GlError::InvalidOperation);
            return None;
        }
        let bpp = if ty == FLOAT { 16 } else { 4 };
        let row = w as usize * bpp;
        let align = g.st.pack_alignment as usize;
        let stride = row.div_ceil(align) * align;
        let need = if h == 0 { 0 } else { stride * (h as usize - 1) + row };
        if !g.send() {
            return None;
        }
        let no_alpha = g.st.framebuffer.is_none() && !g.attrs.alpha;
        let px = if w == 0 || h == 0 { None } else { g.backend.as_mut().and_then(|b| b.read_pixels(x, y, w as u32, h as u32)) };
        Some((px, row, stride, need, no_alpha, bpp))
    })
    .flatten();
    let Some((px, row, stride, need, no_alpha, bpp)) = res else { return UNDEF };
    let lost_now = with(cx, d, |g| g.lost).unwrap_or(false);
    if lost_now {
        lose(cx, rt, d, false);
        return UNDEF;
    }
    let len = rt.allow_shared_len(dst).unwrap_or(0);
    if len < need {
        with(cx, d, |g| g.set_error(GlError::InvalidOperation));
        return UNDEF;
    }
    let Some(px) = px else { return UNDEF };
    // Al formato pedido.
    let mut rows: Vec<u8> = match (px.format, bpp) {
        (GlPixelFormat::Rgba8, 4) => px.data,
        (GlPixelFormat::Rgba32F, 16) => px.data,
        (GlPixelFormat::Rgba16F, 16) => px.data.as_chunks::<2>().0.iter().flat_map(|c| f16_to_f32(u16::from_le_bytes(*c)).to_le_bytes()).collect(),
        _ => return UNDEF,
    };
    if no_alpha && bpp == 4 {
        for p in rows.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
    }
    if bpp == 4
        && let Some(key) = crate::canvas::noise_key(cx)
    {
        crate::canvas_style::perturb(&mut rows, key, x, y, w as u32);
    }
    // Fila a fila: el hueco entre filas (`PACK_ALIGNMENT`) no se toca.
    for r in 0..h as usize {
        rt.allow_shared_write(dst, r * stride, &rows[r * row..(r + 1) * row]);
    }
    UNDEF
}

// ---- consultas ----

fn program_param(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 2, "getProgramParameter")?;
    let a = obj_arg(cx, rt, call.arg(0), d, GlKind::Program, "getProgramParameter")?;
    let pname = a_u32(cx, rt, call, 1)?;
    query(cx, rt, d, |s| match a {
        ObjArg::Ok(id) => s.program_parameter(id, pname),
        ObjArg::Null => Err(GlError::InvalidValue),
        _ => Err(GlError::InvalidOperation),
    })
}

fn shader_param(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 2, "getShaderParameter")?;
    let a = obj_arg(cx, rt, call.arg(0), d, GlKind::Shader, "getShaderParameter")?;
    let pname = a_u32(cx, rt, call, 1)?;
    query(cx, rt, d, |s| match a {
        ObjArg::Ok(id) => s.shader_parameter(id, pname),
        ObjArg::Null => Err(GlError::InvalidValue),
        _ => Err(GlError::InvalidOperation),
    })
}

/// Texto de un programa o sombreador (registro, fuente).
fn text_of(cx: &Cx, rt: &mut Runtime, call: &CallInfo, kind: GlKind, what: &str, f: fn(&GlCtx, u32) -> Option<String>) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 1, what)?;
    let a = obj_arg(cx, rt, call.arg(0), d, kind, what)?;
    let r = with(cx, d, |g| {
        if g.lost {
            return None;
        }
        match a {
            ObjArg::Ok(id) => f(g, id),
            ObjArg::Null => None,
            _ => {
                g.set_error(GlError::InvalidOperation);
                None
            }
        }
    })
    .flatten();
    match r {
        Some(s) => sv(rt, &s),
        None => Ok(Value::NULL),
    }
}

fn active_info(cx: &Cx, rt: &mut Runtime, call: &CallInfo, uniform: bool) -> HostResult {
    let what = if uniform { "getActiveUniform" } else { "getActiveAttrib" };
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 2, what)?;
    let a = obj_arg(cx, rt, call.arg(0), d, GlKind::Program, what)?;
    let index = a_u32(cx, rt, call, 1)?;
    let r = with(cx, d, |g| {
        if g.lost {
            return None;
        }
        let ObjArg::Ok(id) = a else {
            g.set_error(GlError::InvalidOperation);
            return None;
        };
        let l = g.st.programs.get(&id)?.borrow().linked.clone();
        let Some(l) = l else {
            g.set_error(GlError::InvalidValue);
            return None;
        };
        let lp = l.borrow();
        let v = if uniform { lp.prog.active_uniform_vars().get(index as usize).cloned() } else { lp.prog.attribs.get(index as usize).map(|a| a.var.clone()) };
        if v.is_none() {
            g.set_error(GlError::InvalidValue);
        }
        v.map(|v| (v.name, v.size as i32, gl_type(v.ty)))
    })
    .flatten();
    let Some((name, size, ty)) = r else { return Ok(Value::NULL) };
    let c = cx.c().get("WebGLActiveInfo");
    cx.new_obj(rt, c, ObjData::area_new(GlInfo(name, size, ty)))
}

fn uniform_location(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 2, "getUniformLocation")?;
    let a = obj_arg(cx, rt, call.arg(0), d, GlKind::Program, "getUniformLocation")?;
    let name = arg_str(cx, rt, call, 1)?;
    let r = with(cx, d, |g| {
        if g.lost {
            return None;
        }
        let ObjArg::Ok(id) = a else {
            g.set_error(GlError::InvalidOperation);
            return None;
        };
        if name.len() > 256 || bad_name(&name) {
            g.set_error(GlError::InvalidValue);
            return None;
        }
        if name.starts_with("webgl_") || name.starts_with("_webgl_") || name.starts_with("gl_") {
            return None;
        }
        let p = g.st.programs.get(&id)?.borrow();
        if !p.link_status {
            drop(p);
            g.set_error(GlError::InvalidOperation);
            return None;
        }
        let l = p.linked.clone()?;
        let lp = l.borrow();
        let (leaf, elem) = lp.prog.uniform_location(&name)?;
        // Solo uniformes activos.
        let u = &lp.prog.uniforms[leaf as usize];
        if !lp.prog.active_uniforms().iter().any(|x| std::ptr::eq(*x, u)) {
            return None;
        }
        Some((id, lp.serial, leaf, elem, g.epoch))
    })
    .flatten();
    let Some((program, link, leaf, elem, epoch)) = r else { return Ok(Value::NULL) };
    let c = cx.c().get("WebGLUniformLocation");
    cx.new_obj(rt, c, ObjData::area_new(GlLoc { ctx: d, program, link, leaf, elem, epoch }))
}

fn get_uniform(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 2, "getUniform")?;
    let a = obj_arg(cx, rt, call.arg(0), d, GlKind::Program, "getUniform")?;
    let l = cx
        .obj_data(rt, call.arg(1))
        .and_then(|od| cx.s.borrow().objs.get(od).and_then(ObjData::area::<GlLoc>).map(|l| (l.ctx, l.program, l.link, l.leaf, l.elem)));
    let Some((lctx, lprog, link, leaf, elem)) = l else {
        return Err(cx.type_error(rt, "Failed to execute 'getUniform' on 'WebGLRenderingContext': parameter 2 is not of type 'WebGLUniformLocation'."));
    };
    let o = with(cx, d, |g| {
        if g.lost {
            return Out::Null;
        }
        let ObjArg::Ok(id) = a else {
            g.set_error(GlError::InvalidOperation);
            return Out::Null;
        };
        let lk = g.st.programs.get(&id).and_then(|p| p.borrow().linked.clone());
        let Some(l) = lk else {
            g.set_error(GlError::InvalidOperation);
            return Out::Null;
        };
        let lp = l.borrow();
        if lctx != d || lprog != id || lp.serial != link {
            drop(lp);
            g.set_error(GlError::InvalidOperation);
            return Out::Null;
        }
        let u = &lp.prog.uniforms[leaf as usize];
        let t = u.var.ty;
        if t.is_sampler() {
            return Out::Num(lp.samplers[leaf as usize][elem as usize] as f64);
        }
        let base = ((u.reg + elem * u.stride) * 4) as usize;
        let (cols, rows) = match t.kind {
            Kind::Mat(c, r) => (c as usize, r as usize),
            Kind::Vec(_, n) => (1, n as usize),
            _ => (0, 0),
        };
        let words: Vec<u32> =
            (0..cols).flat_map(|c| (0..rows).map(move |r| (c, r))).map(|(c, r)| lp.regs.get(base + c * 4 + r).copied().unwrap_or(0)).collect();
        match t.scalar() {
            Some(Scalar::Float) if words.len() == 1 => Out::Num(f32::from_bits(words[0]) as f64),
            Some(Scalar::Float) => Out::F32(words.iter().map(|w| f32::from_bits(*w)).collect()),
            Some(Scalar::Int) if words.len() == 1 => Out::Num(words[0] as i32 as f64),
            Some(Scalar::Int) => Out::I32(words.iter().map(|w| *w as i32).collect()),
            Some(Scalar::Bool) if words.len() == 1 => Out::Bool(words[0] != 0),
            Some(Scalar::Bool) => Out::Bools(words.iter().map(|w| *w != 0).collect()),
            _ => Out::Null,
        }
    })
    .unwrap_or(Out::Null);
    out(cx, rt, d, o)
}

fn get_vertex_attrib(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 2, "getVertexAttrib")?;
    let (i, p) = (a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?);
    query(cx, rt, d, |s| s.vertex_attrib(i, p))
}

fn tex_param(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 2, "getTexParameter")?;
    let (target, p) = (a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?);
    query(cx, rt, d, |s| s.get_tex_parameter(target, p))
}

fn buffer_param(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 2, "getBufferParameter")?;
    let target = a_u32(cx, rt, call, 0)?;
    let p = a_u32(cx, rt, call, 1)?;
    let o = with(cx, d, |g| {
        if g.lost {
            return Out::Null;
        }
        let b = match target {
            ARRAY_BUFFER => g.st.array_buffer.clone(),
            ELEMENT_ARRAY_BUFFER => g.st.current_vao().borrow().element.clone(),
            t if g.st.exts.webgl2 && gl::generic_buffer_target(t) => g.st.v2.bound.get(&t).cloned(),
            _ => {
                g.set_error(GlError::InvalidEnum);
                return Out::Null;
            }
        };
        let Some(b) = b else {
            g.set_error(GlError::InvalidOperation);
            return Out::Null;
        };
        let b = b.borrow();
        match p {
            BUFFER_SIZE => Out::Num(b.size as f64),
            BUFFER_USAGE => Out::Num(b.usage as f64),
            _ => {
                drop(b);
                g.set_error(GlError::InvalidEnum);
                Out::Null
            }
        }
    })
    .unwrap_or(Out::Null);
    out(cx, rt, d, o)
}

fn renderbuffer_param(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 2, "getRenderbufferParameter")?;
    let (target, p) = (a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?);
    query(cx, rt, d, |s| s.renderbuffer_parameter(target, p))
}

fn attachment_param(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 3, "getFramebufferAttachmentParameter")?;
    let (target, att, p) = (a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?, a_u32(cx, rt, call, 2)?);
    query(cx, rt, d, |s| {
        if !s.exts.webgl2 {
            return s.attachment_parameter_v1(target, att, p);
        }
        // Lo de WebGL 2 da sus propios valores; se traducen al de las demas consultas.
        Ok(match s.attachment_parameter(target, att, p)? {
            gl::AttParam::Num(v) => rsm_webgl::query::Param::Num(v),
            gl::AttParam::Null => rsm_webgl::query::Param::Null,
            gl::AttParam::Texture(x) => rsm_webgl::query::Param::Obj(rsm_webgl::query::ObjKind::Texture, Some(x)),
            gl::AttParam::Renderbuffer(x) => rsm_webgl::query::Param::Obj(rsm_webgl::query::ObjKind::Renderbuffer, Some(x)),
        })
    })
}

/// Consulta al estado: con el contexto perdido, nada; un error se anota y da `null`.
fn query(cx: &Cx, rt: &mut Runtime, d: u64, f: impl FnOnce(&State) -> Result<rsm_webgl::query::Param, GlError>) -> HostResult {
    let o = with(cx, d, |g| {
        if g.lost {
            return Out::Null;
        }
        match f(&g.st) {
            Ok(x) => params::param_out(g, x),
            Err(e) => {
                g.set_error(e);
                Out::Null
            }
        }
    })
    .unwrap_or(Out::Null);
    out(cx, rt, d, o)
}

// ---- extensiones ----

fn get_extension(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 1, "getExtension")?;
    let name = arg_str(cx, rt, call, 0)?;
    let offered = with(cx, d, |g| g.st.exts.offered()).unwrap_or(gl::EXTENSIONS);
    let Some(canon) = offered.iter().find(|e| e.eq_ignore_ascii_case(&name)).copied() else { return Ok(Value::NULL) };
    let existing = with(cx, d, |g| if g.lost { None } else { Some(g.exts.iter().find(|e| e.0 == canon).map(|e| e.1.get(rt))) }).flatten();
    let Some(existing) = existing else { return Ok(Value::NULL) };
    if let Some(v) = existing {
        return Ok(v);
    }
    if with(cx, d, |g| g.call(Cmd::EnableExtension(canon.to_string())).is_ok()) != Some(true) {
        return Ok(Value::NULL);
    }
    let c = cx.c().get(canon);
    let o = cx.new_obj(rt, c, ObjData::area_new(GlExt(d, canon)))?;
    let r = rt.root(o);
    with(cx, d, |g| g.exts.push((canon, r)));
    Ok(o)
}

/// Contexto del objeto de la extension `name` que es `this`; si no lo es (otra extension u otro
/// objeto), `TypeError`.
fn ext_ctx(cx: &Cx, rt: &mut Runtime, call: &CallInfo, name: &str) -> Res<u64> {
    let d = cx.obj_data(rt, call.this).and_then(|od| cx.s.borrow().objs.get(od).and_then(ObjData::area::<GlExt>).filter(|c| c.1 == name).map(|c| c.0));
    d.ok_or_else(|| cx.type_error(rt, "Illegal invocation"))
}

fn draw_instanced(cx: &Cx, rt: &mut Runtime, call: &CallInfo, elements: bool) -> HostResult {
    let d = ext_ctx(cx, rt, call, "ANGLE_instanced_arrays")?;
    let what = if elements { "drawElementsInstancedANGLE" } else { "drawArraysInstancedANGLE" };
    need(cx, rt, call, if elements { 5 } else { 4 }, what)?;
    let mode = a_u32(cx, rt, call, 0)?;
    let cmd = if elements {
        Cmd::DrawElements {
            mode,
            count: a_i32(cx, rt, call, 1)?,
            ty: a_u32(cx, rt, call, 2)?,
            offset: a_i64(cx, rt, call, 3)?,
            instances: a_i32(cx, rt, call, 4)?,
        }
    } else {
        Cmd::DrawArrays { mode, first: a_i32(cx, rt, call, 1)?, count: a_i32(cx, rt, call, 2)?, instances: a_i32(cx, rt, call, 3)? }
    };
    with(cx, d, |g| {
        if !g.lost {
            let _ = g.call(cmd);
        }
    });
    UNDEF
}

// ---- registro de clases ----

#[doc(hidden)] // interno de rsm-webapi
pub fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let h = rt.eval_internal(HELPERS_JS, "rsm:webgl").map_err(|e| cx.jerr(e))?;
    for (k, name) in [("f32", "gl_f32"), ("i32", "gl_i32"), ("u32", "gl_u32"), ("list", "gl_list")] {
        let v = get(cx, rt, h, k)?;
        cx.set_misc(rt, name, v);
    }
    let base = Cls::new(cx, "WebGLObject").plain(rt, reg);
    for k in [GlKind::Buffer, GlKind::Texture, GlKind::Renderbuffer, GlKind::Framebuffer, GlKind::Shader, GlKind::Program, GlKind::VertexArray] {
        let p = if k == GlKind::VertexArray { reg.get("WebGLObject") } else { base };
        Cls::new(cx, k.class()).parent(p).obj(rt, reg);
    }
    // La extension tiene sus objetos, pero su interfaz no se ve en el global (como en Chrome).
    let g = rt.global_object();
    rt.delete_property(g, "WebGLVertexArrayObjectOES").map_err(|e| cx.jerr(e))?;
    Cls::new(cx, "WebGLUniformLocation").obj(rt, reg);
    Cls::new(cx, "WebGLActiveInfo")
        .getter("name", |cx, rt, call| match info_of(cx, rt, call.this) {
            Some((n, _, _)) => sv(rt, &n),
            None => Err(cx.type_error(rt, "Illegal invocation")),
        })
        .getter("size", |cx, rt, call| match info_of(cx, rt, call.this) {
            Some((_, s, _)) => num(s as f64),
            None => Err(cx.type_error(rt, "Illegal invocation")),
        })
        .getter("type", |cx, rt, call| match info_of(cx, rt, call.this) {
            Some((_, _, t)) => num(t as f64),
            None => Err(cx.type_error(rt, "Illegal invocation")),
        })
        .obj(rt, reg);
    let prec = |i: usize| {
        move |cx: &Cx, rt: &mut Runtime, call: &CallInfo| match cx
            .obj_data(rt, call.this)
            .and_then(|d| cx.s.borrow().objs.get(d).and_then(ObjData::area::<GlPrec>).map(|p| p.0[i]))
        {
            Some(v) => num(v as f64),
            None => Err(cx.type_error(rt, "Illegal invocation")),
        }
    };
    Cls::new(cx, "WebGLShaderPrecisionFormat").getter("rangeMin", prec(0)).getter("rangeMax", prec(1)).getter("precision", prec(2)).obj(rt, reg);

    let c = methods::context_class(cx, "WebGLRenderingContext");
    let ctx_class = c.obj(rt, reg);
    let list: Vec<(&str, u16)> = WEBGL1.iter().map(|(n, v)| (*n, *v as u16)).collect();
    crate::classes::constants(rt, ctx_class, &list)?;

    v2::register(cx, rt, reg)?;
    exts::register_exts(cx, rt, reg)?;
    // Las extensiones solo se obtienen con getExtension: sin constructor global.
    let g = rt.global_object();
    for e in gl::EXTENSIONS.iter().chain(gl::EXTENSIONS2) {
        let _ = rt.delete_property(g, e);
    }
    Ok(())
}

/// Con WebGL 2 desactivado, sus interfaces no existen. Las de WebGL estan siempre, como en Chrome:
/// si hay con que dibujar lo dice `getContext` (null si no). Preguntarlo al crear la ventana seria
/// esperar al proceso de GPU en cada documento.
#[doc(hidden)] // interno de rsm-webapi
pub fn hide_disabled(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    if cx.with_host(|h, _| h.webgl2_enabled()) {
        return Ok(());
    }
    let g = rt.global_object();
    for n in ["WebGL2RenderingContext", "WebGLQuery", "WebGLSampler", "WebGLSync", "WebGLTransformFeedback", "WebGLVertexArrayObject"] {
        rt.delete_property(g, n).map_err(|e| cx.jerr(e))?;
    }
    Ok(())
}

/// Interfaces de WebGL en el global (tambien en los workers, para `OffscreenCanvas`).
const GLOBALS: &[&str] = &[
    "WebGLRenderingContext",
    "WebGLObject",
    "WebGLBuffer",
    "WebGLTexture",
    "WebGLRenderbuffer",
    "WebGLFramebuffer",
    "WebGLShader",
    "WebGLProgram",
    "WebGLUniformLocation",
    "WebGLActiveInfo",
    "WebGLShaderPrecisionFormat",
    "WebGLContextEvent",
    "WebGL2RenderingContext",
    "WebGLQuery",
    "WebGLSampler",
    "WebGLSync",
    "WebGLTransformFeedback",
    "WebGLVertexArrayObject",
];
#[doc(hidden)] // interno de rsm-webapi
pub fn is_global(name: &str) -> bool {
    GLOBALS.contains(&name)
}

fn info_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<(String, i32, u32)> {
    let d = cx.obj_data(rt, v)?;
    cx.s.borrow().objs.get(d).and_then(ObjData::area::<GlInfo>).map(|b| (b.0.clone(), b.1, b.2))
}

fn one_obj(cx: &Cx, rt: &mut Runtime, call: &CallInfo, kind: GlKind, what: &str, mk: fn(u32) -> Cmd) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 1, what)?;
    let a = obj_arg(cx, rt, call.arg(0), d, kind, what)?;
    if let Some(id) = obj_id(cx, d, a) {
        with(cx, d, |g| {
            if g.lost {
                return;
            }
            if id == 0 {
                g.set_error(GlError::InvalidValue);
                return;
            }
            let _ = g.call(mk(id));
        });
    }
    UNDEF
}

fn two_objs(cx: &Cx, rt: &mut Runtime, call: &CallInfo, what: &str, attach: bool) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 2, what)?;
    let p = obj_arg(cx, rt, call.arg(0), d, GlKind::Program, what)?;
    let s = obj_arg(cx, rt, call.arg(1), d, GlKind::Shader, what)?;
    let (Some(p), Some(s)) = (obj_id(cx, d, p), obj_id(cx, d, s)) else { return UNDEF };
    with(cx, d, |g| {
        if g.lost {
            return;
        }
        if p == 0 || s == 0 {
            g.set_error(GlError::InvalidValue);
            return;
        }
        let _ = g.call(if attach { Cmd::AttachShader(p, s) } else { Cmd::DetachShader(p, s) });
    });
    UNDEF
}
