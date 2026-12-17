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
//! No soportado: WebGL 2, `OffscreenCanvas` con WebGL, texturas comprimidas, `antialias`
//! (el lienzo no tiene multimuestreo y `getContextAttributes` lo dice), `gl_PointSize` (los
//! puntos miden un pixel), muestrear texturas de profundidad (WEBGL_depth_texture solo sirve como
//! destino), y los objetos de GL no se liberan por recoleccion: viven hasta `delete*` o hasta que
//! desaparece el contexto.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::exc::dom_err;
use crate::obj::ObjData;
use rsm_dom::NodeId;
use rsm_js::{CallInfo, HostResult, Rooted, Runtime, Value};
use rsm_webgl::caps;
use rsm_webgl::gl::consts::*;
use rsm_webgl::gl::consts2::*;
use rsm_webgl::gl::{self as gl, Attrs, Cmd, GlError, State, UKind, remote};
use rsm_webgl::glsl::ir::{Kind, Scalar, Ty};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

mod exts;
mod methods;
mod params;
mod v2;

use params::get_parameter;

/// Bytes de ordenes pendientes a partir de los que se envian sin esperar al final de la tarea.
const FLUSH_BYTES: usize = 8 << 20;

/// Formato de los pixeles leidos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlPixelFormat {
    Rgba8,
    Rgba16F,
    Rgba32F,
    /// El almacenamiento de la textura tal cual (WebGL 2), con sus bytes por pixel.
    Raw(u8),
}

/// Pixeles RGBA, filas seguidas de abajo arriba (orden de GL).
#[derive(Clone, Debug)]
pub struct GlPixels {
    pub width: u32,
    pub height: u32,
    pub format: GlPixelFormat,
    pub data: Vec<u8>,
}

/// Lo que el contexto WebGL pide al integrador: un ejecutor de ordenes en el proceso de GPU.
pub trait WebGlBackend {
    /// Ejecuta un bloque de ordenes. Falso si el contexto se perdio (dispositivo perdido o
    /// el proceso de GPU rechazo las ordenes).
    fn submit(&mut self, cmds: &[u8]) -> bool;
    /// Rectangulo del destino de lectura actual (tras ejecutar lo enviado).
    fn read_pixels(&mut self, x: i32, y: i32, w: u32, h: u32) -> Option<GlPixels>;
    /// Imagen del lienzo por defecto, para componer (RGBA8). Sin `preserveDrawingBuffer`, el
    /// lienzo queda borrado.
    fn frame(&mut self) -> Option<GlPixels>;
    /// Empieza de cero tras una perdida (restauracion). Falso si no es posible.
    fn reset(&mut self) -> bool;
    /// Bytes de un buffer por su serie (`getBufferSubData`), tras ejecutar lo enviado.
    fn read_buffer(&mut self, _serial: u64, _offset: u32, _len: u32) -> Option<Vec<u8>> {
        None
    }
}

/// [`WebGlBackend`] que habla con un contexto del proceso de GPU por mensajes
/// (`ToGpu::GlCommands` / `FromGpu::GlReply`, formato de `rsm_webgl::gl::remote`). `send` entrega
/// un mensaje y espera la respuesta; `None` si el canal se cerro.
pub struct RemoteGl {
    send: Box<dyn FnMut(&[u8]) -> Option<Vec<u8>>>,
}

impl RemoteGl {
    pub fn new(send: Box<dyn FnMut(&[u8]) -> Option<Vec<u8>>>) -> RemoteGl {
        RemoteGl { send }
    }
    fn ask(&mut self, r: &remote::Request) -> Option<remote::Reply> {
        let bytes = (self.send)(&r.encode())?;
        remote::Reply::decode(&bytes).ok()
    }
}

fn pixel_format(f: remote::PixelFormat) -> GlPixelFormat {
    match f {
        remote::PixelFormat::Rgba8 => GlPixelFormat::Rgba8,
        remote::PixelFormat::Rgba16F => GlPixelFormat::Rgba16F,
        remote::PixelFormat::Rgba32F => GlPixelFormat::Rgba32F,
        remote::PixelFormat::Raw(b) => GlPixelFormat::Raw(b),
    }
}

impl WebGlBackend for RemoteGl {
    fn submit(&mut self, cmds: &[u8]) -> bool {
        for m in remote::command_messages(cmds) {
            match (self.send)(&m).and_then(|b| remote::Reply::decode(&b).ok()) {
                Some(remote::Reply::Ok) => {}
                _ => return false,
            }
        }
        true
    }
    fn read_pixels(&mut self, x: i32, y: i32, w: u32, h: u32) -> Option<GlPixels> {
        // Por franjas que caben en una respuesta (formato de peor caso).
        let rows = remote::rows_per_message(w, remote::PixelFormat::Rgba32F);
        let mut out = GlPixels { width: w, height: 0, format: GlPixelFormat::Rgba8, data: Vec::new() };
        let mut done = 0u32;
        while done < h {
            let n = rows.min(h - done);
            let yy = (y as i64 + done as i64).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
            match self.ask(&remote::Request::ReadPixels { x, y: yy, w, h: n })? {
                remote::Reply::Pixels { width, height, format, data } if width == w && height == n => {
                    out.format = pixel_format(format);
                    out.data.extend_from_slice(&data);
                }
                _ => return None,
            }
            done += n;
        }
        out.height = h;
        Some(out)
    }
    fn frame(&mut self) -> Option<GlPixels> {
        let mut out: Option<GlPixels> = None;
        let mut y = 0u32;
        loop {
            let w = out.as_ref().map_or(16384, |o| o.width);
            let n = remote::rows_per_message(w, remote::PixelFormat::Rgba8);
            match self.ask(&remote::Request::Frame { y, h: n, last: false })? {
                remote::Reply::Pixels { width, height, data, .. } if height > 0 && height <= n => {
                    let o = out.get_or_insert(GlPixels { width, height: 0, format: GlPixelFormat::Rgba8, data: Vec::new() });
                    if o.width != width {
                        return None;
                    }
                    o.data.extend_from_slice(&data);
                    o.height += height;
                    y += height;
                    if height < n || o.height >= gl::MAX_CANVAS_SIDE {
                        break;
                    }
                }
                remote::Reply::NoPixels => break,
                _ => return None,
            }
        }
        // Cierra la presentacion (borra si no se preserva).
        let _ = self.ask(&remote::Request::Frame { y: u32::MAX, h: 0, last: true });
        out
    }
    fn reset(&mut self) -> bool {
        matches!(self.ask(&remote::Request::Reset), Some(remote::Reply::Ok))
    }
    fn read_buffer(&mut self, serial: u64, offset: u32, len: u32) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(len as usize);
        let mut done = 0u32;
        while done < len {
            let n = (len - done).min(remote::MAX_PIXELS as u32);
            match self.ask(&remote::Request::ReadBuffer { serial, offset: offset + done, len: n })? {
                remote::Reply::Bytes(b) if b.len() == n as usize => out.extend_from_slice(&b),
                _ => return None,
            }
            done += n;
        }
        Some(out)
    }
}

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
}

fn ctx_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::WebGl(_))).then_some(d)
}

fn with<R>(cx: &Cx, d: u64, f: impl FnOnce(&mut GlCtx) -> R) -> Option<R> {
    match cx.s.borrow_mut().objs.get_mut(d) {
        Some(ObjData::WebGl(c)) => Some(f(c)),
        _ => None,
    }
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
        if self.pending.is_empty() || self.lost {
            return !self.lost;
        }
        let data = std::mem::take(&mut self.pending);
        let ok = self.backend.as_mut().is_some_and(|b| b.submit(&data));
        if !ok {
            self.lost = true;
        }
        ok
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
pub(crate) fn get_context(cx: &Cx, rt: &mut Runtime, n: NodeId, el: Value, existing: Value, mode: Value, opts: Value, webgl2: bool) -> HostResult {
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
    let (w, h) = crate::canvas::canvas_size(cx, n);
    let (w, h) = (w.clamp(1, gl::MAX_CANVAS_SIDE), h.clamp(1, gl::MAX_CANVAS_SIDE));
    let mut g = GlCtx {
        st: State::new(),
        backend: Some(backend),
        pending: Vec::new(),
        error: NO_ERROR,
        lost: false,
        lost_by_ext: false,
        restorable: false,
        canvas: Some(n),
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
    };
    if g.call(Cmd::Init { attrs, width: w, height: h }).is_err() {
        return Ok(Value::NULL);
    }
    g.call(Cmd::Clear(COLOR_BUFFER_BIT | DEPTH_BUFFER_BIT | STENCIL_BUFFER_BIT)).ok();
    let c = cx.c().get(if webgl2 { "WebGL2RenderingContext" } else { "WebGLRenderingContext" });
    let o = cx.new_obj(rt, c, ObjData::WebGl(Box::new(g)))?;
    if let Some(d) = cx.obj_data(rt, o) {
        CONTEXTS.with(|c| c.borrow_mut().push((cx as *const Cx as usize, d)));
    }
    cx.slot_set(rt, o, "canvas", el)?;
    cx.slot_set(rt, el, "ctx", o)?;
    cx.slot_set(rt, el, "mode", Value::number(my_mode))?;
    Ok(o)
}

/// Contexto de `this`, con el tamano del lienzo al dia.
fn this(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    let d = ctx_of(cx, rt, call.this).ok_or_else(|| cx.type_error(rt, "Illegal invocation"))?;
    let canvas = with(cx, d, |g| g.canvas).flatten();
    if let Some(n) = canvas {
        let (w, h) = crate::canvas::canvas_size(cx, n);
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
pub(crate) fn flush(cx: &Cx, rt: &mut Runtime) {
    let key = cx as *const Cx as usize;
    let ids: Vec<u64> = CONTEXTS.with(|c| {
        let mut c = c.borrow_mut();
        c.retain(|(k, d)| *k != key || matches!(cx.s.borrow().objs.get(*d), Some(ObjData::WebGl(_))));
        c.iter().filter(|(k, _)| *k == key).map(|(_, d)| *d).collect()
    });
    for d in ids {
        let out = with(cx, d, |g| {
            g.x2.tasks += 1;
            let was_lost = g.lost;
            g.send();
            let newly_lost = !was_lost && g.lost;
            let frame = if g.dirty && !g.lost {
                g.dirty = !g.attrs.preserve_drawing_buffer;
                g.dirty = false;
                g.backend.as_mut().and_then(|b| b.frame()).map(|p| (p, g.attrs))
            } else {
                None
            };
            (g.canvas, frame, newly_lost)
        });
        let Some((Some(n), frame, newly_lost)) = out else { continue };
        if let Some((p, attrs)) = frame {
            let bmp = to_bitmap(&p, attrs);
            cx.with_host(|h, doc| h.canvas_frame(doc, n, bmp));
        }
        if newly_lost {
            lose(cx, rt, d, false);
        }
    }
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
    let canvas = with(cx, d, |g| {
        g.lost = true;
        g.lost_by_ext = by_ext;
        g.pending.clear();
        g.error = CONTEXT_LOST_WEBGL;
        g.epoch += 1;
        g.objs.clear();
        g.canvas
    })
    .flatten();
    let Some(n) = canvas else { return };
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let tv = cx.wrap(rt, n)?;
            let (ev, ed) = crate::events::new_event(cx, rt, "WebGLContextEvent", "webglcontextlost", false, true)?;
            crate::events::with_event(cx, ed, |e| e.trusted = true);
            let go_on = crate::events::dispatch(cx, rt, crate::events::Tgt::Node(n), tv, ev, ed)?;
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
                g.lost_by_ext = false;
                g.restorable = false;
                g.error = NO_ERROR;
                g.ever_bound.clear();
                g.exts.clear();
                let (attrs, w, h) = (g.attrs, g.width, g.height);
                g.call(Cmd::Init { attrs, width: w, height: h }).ok()?;
                g.dirty = true;
                g.canvas
            })
            .flatten();
            if let Some(n) = ok {
                let tv = cx.wrap(rt, n)?;
                let (ev, ed) = crate::events::new_event(cx, rt, "WebGLContextEvent", "webglcontextrestored", false, true)?;
                crate::events::with_event(cx, ed, |e| e.trusted = true);
                crate::events::dispatch(cx, rt, crate::events::Tgt::Node(n), tv, ev, ed)?;
            }
            Ok(())
        }),
    );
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
    let info = cx.obj_data(rt, v).and_then(|od| match cx.s.borrow().objs.get(od) {
        Some(ObjData::GlObj(o)) if o.kind == kind => Some((o.ctx, o.id, o.epoch, o.deleted)),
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

/// Bytes de un `ArrayBuffer` o una vista, con su clase.
fn view_bytes(rt: &Runtime, v: Value) -> Option<(&'static str, Vec<u8>)> {
    let ty = rt.typed_array_type(v).unwrap_or("ArrayBuffer");
    rt.buffer_bytes(v).map(|b| (ty, b.to_vec()))
}

/// Lista de numeros de un typed array del tipo dado o de una secuencia.
fn number_list(cx: &Cx, rt: &mut Runtime, v: Value, float: bool, what: &str) -> Res<Vec<u32>> {
    let want = if float { "Float32Array" } else { "Int32Array" };
    if let Some(t) = rt.typed_array_type(v)
        && t == want
    {
        let b = rt.buffer_bytes(v).unwrap_or(&[]);
        return Ok(b.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect());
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

/// Nombre con caracteres fuera del juego de GLSL (WebGL: `INVALID_VALUE`).
fn bad_name(s: &str) -> bool {
    !s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.[] +-/*%<>^|&~=!:;,?#()".contains(&b) || b == b' ' || (9..=13).contains(&b))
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

const HELPERS_JS: &str =
    "(() => { 'use strict'; return { f32: b => new Float32Array(b), i32: b => new Int32Array(b), u32: b => new Uint32Array(b), list: (...a) => a }; })()";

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

/// Tipo de GL de un tipo de GLSL.
fn gl_type(t: Ty) -> u32 {
    match t.kind {
        Kind::Vec(Scalar::Float, 1) => FLOAT,
        Kind::Vec(Scalar::Float, 2) => FLOAT_VEC2,
        Kind::Vec(Scalar::Float, 3) => FLOAT_VEC3,
        Kind::Vec(Scalar::Float, _) => FLOAT_VEC4,
        Kind::Vec(Scalar::Int, 1) => INT,
        Kind::Vec(Scalar::Int, 2) => INT_VEC2,
        Kind::Vec(Scalar::Int, 3) => INT_VEC3,
        Kind::Vec(Scalar::Int, _) => INT_VEC4,
        Kind::Vec(Scalar::Bool, 1) => BOOL,
        Kind::Vec(Scalar::Bool, 2) => BOOL_VEC2,
        Kind::Vec(Scalar::Bool, 3) => BOOL_VEC3,
        Kind::Vec(Scalar::Bool, _) => BOOL_VEC4,
        Kind::Mat(2, _) => FLOAT_MAT2,
        Kind::Mat(3, _) => FLOAT_MAT3,
        Kind::Mat(..) => FLOAT_MAT4,
        Kind::Sampler(s) if s.dim == rsm_webgl::glsl::ir::Dim::Cube => SAMPLER_CUBE,
        Kind::Sampler(_) => SAMPLER_2D,
        _ => 0,
    }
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
        GlKind::Shader | GlKind::Sync | GlKind::TransformFeedback => unreachable!(),
    };
    if with(cx, d, |g| g.call(cmd).is_ok()) != Some(true) {
        return Ok(Value::NULL);
    }
    new_wrapper(cx, rt, d, kind, id)
}

fn new_wrapper(cx: &Cx, rt: &mut Runtime, d: u64, kind: GlKind, id: u32) -> HostResult {
    let (epoch, v2) = with(cx, d, |g| (g.epoch, g.st.exts.webgl2)).unwrap_or((0, false));
    let c = cx.c().get(if kind == GlKind::VertexArray && v2 { "WebGLVertexArrayObject" } else { kind.class() });
    let o = cx.new_obj(rt, c, ObjData::GlObj(GlObj { ctx: d, kind, id, epoch, deleted: false }))?;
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
        GlKind::Sync | GlKind::TransformFeedback => {
            // Solo existen en el renderer.
            let ok = with(cx, d, |g| {
                g.x2.forget(kind, id);
                g.objs.remove(&(kind, id)).is_some()
            });
            if ok == Some(true)
                && let Some(od) = cx.obj_data(rt, v)
                && let Some(ObjData::GlObj(o)) = cx.s.borrow_mut().objs.get_mut(od)
            {
                o.deleted = true;
            }
            return UNDEF;
        }
    };
    let ok = with(cx, d, |g| {
        let ok = g.call(cmd).is_ok();
        if ok {
            g.objs.remove(&(kind, id));
        }
        ok
    });
    if ok == Some(true)
        && let Some(od) = cx.obj_data(rt, v)
        && let Some(ObjData::GlObj(o)) = cx.s.borrow_mut().objs.get_mut(od)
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
        let list = number_list(cx, rt, call.arg(2), true, what)?;
        let Some(list) = v2::src_range(cx, rt, call, 3, list, d) else { return UNDEF };
        if transpose { v2::transpose(kind, list) } else { list }
    } else if vector {
        let list = number_list(cx, rt, call.arg(1), matches!(kind, UKind::Float(_)), what)?;
        if webgl2 {
            let Some(list) = v2::src_range(cx, rt, call, 2, list, d) else { return UNDEF };
            list
        } else {
            list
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
    let l = cx.obj_data(rt, loc).and_then(|od| match cx.s.borrow().objs.get(od) {
        Some(ObjData::GlLoc(l)) => Some((l.ctx, l.program, l.link, l.leaf, l.elem, l.epoch)),
        _ => None,
    });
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

/// Reempaqueta filas con alineacion de `UNPACK_ALIGNMENT` a filas seguidas, volteando si hace
/// falta. `None` si los datos no alcanzan.
fn unpack_rows(src: &[u8], row: usize, h: usize, align: usize, flip: bool) -> Option<Vec<u8>> {
    if h == 0 || row == 0 {
        return Some(Vec::new());
    }
    let stride = row.div_ceil(align) * align;
    let need = stride.checked_mul(h - 1)?.checked_add(row)?;
    if src.len() < need {
        return None;
    }
    let mut out = Vec::with_capacity(row * h);
    for y in 0..h {
        let sy = if flip { h - 1 - y } else { y };
        out.extend_from_slice(&src[sy * stride..sy * stride + row]);
    }
    Some(out)
}

/// RGBA8 sin premultiplicar (filas de arriba abajo) al formato y tipo pedidos, filas de abajo
/// arriba salvo con `UNPACK_FLIP_Y_WEBGL`... Las imagenes del DOM tienen la fila 0 arriba: GL
/// la toma como la fila 0 de la textura (t = 0), igual que los navegadores.
fn convert_rgba(rgba: &[u8], w: usize, h: usize, format: u32, ty: u32, flip: bool, premultiply: bool) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for y in 0..h {
        let sy = if flip { h - 1 - y } else { y };
        for p in rgba.get(sy * w * 4..(sy + 1) * w * 4)?.as_chunks::<4>().0 {
            let a = p[3];
            let pm = |c: u8| if premultiply { ((c as u32 * a as u32 + 127) / 255) as u8 } else { c };
            let (r, g, b) = (pm(p[0]), pm(p[1]), pm(p[2]));
            let lum = r;
            match (format, ty) {
                (RGBA, UNSIGNED_BYTE) => out.extend_from_slice(&[r, g, b, a]),
                (RGB, UNSIGNED_BYTE) => out.extend_from_slice(&[r, g, b]),
                (LUMINANCE_ALPHA, UNSIGNED_BYTE) => out.extend_from_slice(&[lum, a]),
                (LUMINANCE, UNSIGNED_BYTE) => out.push(lum),
                (ALPHA, UNSIGNED_BYTE) => out.push(a),
                (RGB, UNSIGNED_SHORT_5_6_5) => out.extend_from_slice(&((((r as u16) >> 3) << 11 | ((g as u16) >> 2) << 5 | (b as u16) >> 3).to_le_bytes())),
                (RGBA, UNSIGNED_SHORT_4_4_4_4) => {
                    out.extend_from_slice(&((((r as u16) >> 4) << 12 | ((g as u16) >> 4) << 8 | ((b as u16) >> 4) << 4 | (a as u16) >> 4).to_le_bytes()))
                }
                (RGBA, UNSIGNED_SHORT_5_5_5_1) => {
                    out.extend_from_slice(&((((r as u16) >> 3) << 11 | ((g as u16) >> 3) << 6 | ((b as u16) >> 3) << 1 | (a as u16) >> 7).to_le_bytes()))
                }
                (_, FLOAT) => {
                    let c = [r, g, b, a].map(|v| v as f32 / 255.0);
                    let pick: &[f32] = match format {
                        RGBA => &c,
                        RGB => &c[..3],
                        LUMINANCE_ALPHA => &[c[0], c[3]],
                        LUMINANCE => &c[..1],
                        _ => &c[3..],
                    };
                    for v in pick {
                        out.extend_from_slice(&v.to_le_bytes());
                    }
                }
                (_, HALF_FLOAT_OES) => {
                    let c = [r, g, b, a].map(|v| half(v as f32 / 255.0));
                    let pick: &[u16] = match format {
                        RGBA => &c,
                        RGB => &c[..3],
                        LUMINANCE_ALPHA => &[c[0], c[3]],
                        LUMINANCE => &c[..1],
                        _ => &c[3..],
                    };
                    for v in pick {
                        out.extend_from_slice(&v.to_le_bytes());
                    }
                }
                _ => return None,
            }
        }
    }
    Some(out)
}

/// Real de 32 bits a 16 (para valores de 0 a 1).
fn half(v: f32) -> u16 {
    if v <= 0.0 {
        return 0;
    }
    let bits = v.to_bits();
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let man = (bits >> 13) & 0x3ff;
    if exp <= 0 {
        return 0;
    }
    ((exp as u32) << 10 | man) as u16
}

/// Tipo de vista que exige cada `type` de una subida.
fn view_matches(view: &str, ty: u32) -> bool {
    match ty {
        UNSIGNED_BYTE => matches!(view, "Uint8Array" | "Uint8ClampedArray"),
        UNSIGNED_SHORT_5_6_5 | UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 | HALF_FLOAT_OES | UNSIGNED_SHORT => view == "Uint16Array",
        FLOAT => view == "Float32Array",
        UNSIGNED_INT | UNSIGNED_INT_24_8_WEBGL => view == "Uint32Array",
        _ => false,
    }
}

/// `texImage2D` y `texSubImage2D` en sus dos formas.
fn tex_image(cx: &Cx, rt: &mut Runtime, call: &CallInfo, sub: bool) -> HostResult {
    let what = if sub { "texSubImage2D" } else { "texImage2D" };
    let d = this(cx, rt, call)?;
    let argc = call.args.len();
    let (full, base) = if sub { (argc >= 9, 4) } else { (argc >= 9, 3) };
    if argc < 6 {
        return Err(cx.type_error(rt, &format!("Failed to execute '{what}' on 'WebGLRenderingContext': 6 arguments required, but only {argc} present.")));
    }
    let target = a_u32(cx, rt, call, 0)?;
    let level = a_i32(cx, rt, call, 1)?;
    let (x, y, internal) = if sub { (a_i32(cx, rt, call, 2)?, a_i32(cx, rt, call, 3)?, 0) } else { (0, 0, a_u32(cx, rt, call, 2)?) };
    let (flip, premul, align) = with(cx, d, |g| (g.st.unpack_flip_y, g.st.unpack_premultiply, g.st.unpack_alignment)).unwrap_or((false, false, 4));
    let err = |cx: &Cx, e: GlError| {
        with(cx, d, |g| {
            if !g.lost {
                g.set_error(e)
            }
        });
        UNDEF
    };
    let (w, h, format, ty, data): (i32, i32, u32, u32, Option<Vec<u8>>);
    if full {
        w = a_i32(cx, rt, call, base)?;
        h = a_i32(cx, rt, call, base + 1)?;
        let o = if sub { base + 2 } else { base + 3 };
        if !sub && a_i32(cx, rt, call, base + 2)? != 0 {
            return err(cx, GlError::InvalidValue);
        }
        format = a_u32(cx, rt, call, o)?;
        ty = a_u32(cx, rt, call, o + 1)?;
        let pv = call.arg(o + 2);
        data = if pv.is_nullish() {
            if sub {
                return Err(cx.type_error(rt, &format!("Failed to execute '{what}' on 'WebGLRenderingContext': parameter 9 is not of type 'ArrayBufferView'.")));
            }
            None
        } else {
            let Some((view, bytes)) = view_bytes(rt, pv) else {
                return Err(cx.type_error(rt, &format!("Failed to execute '{what}' on 'WebGLRenderingContext': parameter is not of type 'ArrayBufferView'.")));
            };
            if view == "ArrayBuffer" {
                return Err(cx.type_error(rt, &format!("Failed to execute '{what}' on 'WebGLRenderingContext': parameter is not of type 'ArrayBufferView'.")));
            }
            let Some(tb) = gl::formats::texel_bytes(format, ty) else { return err(cx, GlError::InvalidEnum) };
            if !view_matches(view, ty) {
                return err(cx, GlError::InvalidOperation);
            }
            if w < 0 || h < 0 {
                return err(cx, GlError::InvalidValue);
            }
            let row = tb as usize * w as usize;
            match unpack_rows(&bytes, row, h as usize, align as usize, flip) {
                Some(mut v) => {
                    if premul && ty == UNSIGNED_BYTE && matches!(format, RGBA | LUMINANCE_ALPHA) {
                        let c = if format == RGBA { 4 } else { 2 };
                        for p in v.chunks_exact_mut(c) {
                            let a = p[c - 1] as u32;
                            for x in &mut p[..c - 1] {
                                *x = ((*x as u32 * a + 127) / 255) as u8;
                            }
                        }
                    }
                    Some(v)
                }
                None => return err(cx, GlError::InvalidOperation),
            }
        };
    } else {
        let o = if sub { 4 } else { 3 };
        format = a_u32(cx, rt, call, o)?;
        ty = a_u32(cx, rt, call, o + 1)?;
        let src = call.arg(o + 2);
        let px: Option<(u32, u32, Vec<u8>)> = if let Some(id) = crate::canvas::image_data_of(cx, rt, src)? {
            Some(id)
        } else {
            match crate::canvas::source_bitmap(cx, rt, src, what)? {
                Some((b, clean)) => {
                    if !clean {
                        return Err(dom_err(
                            cx,
                            rt,
                            "SecurityError",
                            &format!(
                                "Failed to execute '{what}' on 'WebGLRenderingContext': The image element contains cross-origin data, and may not be loaded."
                            ),
                        ));
                    }
                    let rgba = b.read_rgba(0, 0, b.width, b.height);
                    Some((b.width, b.height, rgba))
                }
                None => None,
            }
        };
        let Some((sw, sh, rgba)) = px else { return UNDEF };
        if gl::formats::texel_bytes(format, ty).is_none() {
            return err(cx, GlError::InvalidEnum);
        }
        w = sw as i32;
        h = sh as i32;
        match convert_rgba(&rgba, sw as usize, sh as usize, format, ty, flip, premul) {
            Some(v) => data = Some(v),
            None => return err(cx, GlError::InvalidOperation),
        }
    }
    let cmd = if sub {
        Cmd::TexSubImage2D { target, level, x, y, width: w, height: h, format, ty, data: data.unwrap_or_default() }
    } else {
        Cmd::TexImage2D { target, level, internal, width: w, height: h, format, ty, data }
    };
    with(cx, d, |g| {
        if !g.lost {
            let _ = g.call(cmd);
        }
    });
    UNDEF
}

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
    let len = rt.buffer_bytes(dst).map_or(0, |b| b.len());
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
    if let Some(out) = rt.buffer_bytes_mut(dst) {
        for r in 0..h as usize {
            let s = &rows[r * row..(r + 1) * row];
            out[r * stride..r * stride + row].copy_from_slice(s);
        }
    }
    UNDEF
}

fn f16_to_f32(h: u16) -> f32 {
    let s = (h >> 15) as u32;
    let e = ((h >> 10) & 0x1f) as u32;
    let m = (h & 0x3ff) as u32;
    let bits = if e == 0 {
        if m == 0 {
            s << 31
        } else {
            let mut e = 127 - 15 + 1;
            let mut m = m;
            while m & 0x400 == 0 {
                m <<= 1;
                e -= 1;
            }
            (s << 31) | ((e as u32) << 23) | ((m & 0x3ff) << 13)
        }
    } else if e == 31 {
        (s << 31) | 0x7f80_0000 | (m << 13)
    } else {
        (s << 31) | ((e + 127 - 15) << 23) | (m << 13)
    };
    f32::from_bits(bits)
}

// ---- consultas ----

fn program_param(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 2, "getProgramParameter")?;
    let a = obj_arg(cx, rt, call.arg(0), d, GlKind::Program, "getProgramParameter")?;
    let pname = a_u32(cx, rt, call, 1)?;
    let o = with(cx, d, |g| {
        if g.lost {
            return Out::Null;
        }
        let ObjArg::Ok(id) = a else {
            g.set_error(if matches!(a, ObjArg::Null) { GlError::InvalidValue } else { GlError::InvalidOperation });
            return Out::Null;
        };
        let Some(p) = g.st.programs.get(&id) else { return Out::Null };
        let p = p.borrow();
        match pname {
            DELETE_STATUS => Out::Bool(p.deleted),
            LINK_STATUS | VALIDATE_STATUS => Out::Bool(p.link_status),
            ATTACHED_SHADERS => Out::Num((p.vs.is_some() as u32 + p.fs.is_some() as u32) as f64),
            ACTIVE_ATTRIBUTES => Out::Num(p.linked.as_ref().map_or(0, |l| l.borrow().prog.attribs.len()) as f64),
            ACTIVE_UNIFORMS => Out::Num(p.linked.as_ref().map_or(0, |l| l.borrow().prog.active_uniform_vars().len()) as f64),
            ACTIVE_UNIFORM_BLOCKS if g.st.exts.webgl2 => Out::Num(p.linked.as_ref().map_or(0, |l| l.borrow().prog.blocks.len()) as f64),
            TRANSFORM_FEEDBACK_BUFFER_MODE if g.st.exts.webgl2 => Out::Num(g.x2.tf_mode(id) as f64),
            TRANSFORM_FEEDBACK_VARYINGS if g.st.exts.webgl2 => Out::Num(0.0),
            _ => {
                drop(p);
                g.set_error(GlError::InvalidEnum);
                Out::Null
            }
        }
    })
    .unwrap_or(Out::Null);
    out(cx, rt, d, o)
}

fn shader_param(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 2, "getShaderParameter")?;
    let a = obj_arg(cx, rt, call.arg(0), d, GlKind::Shader, "getShaderParameter")?;
    let pname = a_u32(cx, rt, call, 1)?;
    let o = with(cx, d, |g| {
        if g.lost {
            return Out::Null;
        }
        let ObjArg::Ok(id) = a else {
            g.set_error(if matches!(a, ObjArg::Null) { GlError::InvalidValue } else { GlError::InvalidOperation });
            return Out::Null;
        };
        let Some(s) = g.st.shaders.get(&id) else { return Out::Null };
        let s = s.borrow();
        match pname {
            SHADER_TYPE => Out::Num(s.ty as f64),
            DELETE_STATUS => Out::Bool(s.deleted),
            COMPILE_STATUS => Out::Bool(s.compile_status),
            _ => {
                drop(s);
                g.set_error(GlError::InvalidEnum);
                Out::Null
            }
        }
    })
    .unwrap_or(Out::Null);
    out(cx, rt, d, o)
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
    cx.new_obj(rt, c, ObjData::GlInfo(Box::new((name, size, ty))))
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
    cx.new_obj(rt, c, ObjData::GlLoc(GlLoc { ctx: d, program, link, leaf, elem, epoch }))
}

fn get_uniform(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 2, "getUniform")?;
    let a = obj_arg(cx, rt, call.arg(0), d, GlKind::Program, "getUniform")?;
    let l = cx.obj_data(rt, call.arg(1)).and_then(|od| match cx.s.borrow().objs.get(od) {
        Some(ObjData::GlLoc(l)) => Some((l.ctx, l.program, l.link, l.leaf, l.elem)),
        _ => None,
    });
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
    let i = a_u32(cx, rt, call, 0)?;
    let p = a_u32(cx, rt, call, 1)?;
    let o = with(cx, d, |g| {
        if g.lost {
            return Out::Null;
        }
        if i >= caps::MAX_VERTEX_ATTRIBS {
            g.set_error(GlError::InvalidValue);
            return Out::Null;
        }
        let vao = g.st.current_vao();
        let v = vao.borrow();
        let a = &v.attribs[i as usize];
        match p {
            CURRENT_VERTEX_ATTRIB => Out::F32(g.st.generic[i as usize].to_vec()),
            VERTEX_ATTRIB_ARRAY_ENABLED => Out::Bool(a.enabled),
            VERTEX_ATTRIB_ARRAY_SIZE => Out::Num(a.size as f64),
            VERTEX_ATTRIB_ARRAY_STRIDE => Out::Num(a.stride as f64),
            VERTEX_ATTRIB_ARRAY_TYPE => Out::Num(a.ty as f64),
            VERTEX_ATTRIB_ARRAY_NORMALIZED => Out::Bool(a.normalized),
            VERTEX_ATTRIB_ARRAY_DIVISOR_ANGLE if g.st.exts.instanced_arrays => Out::Num(a.divisor as f64),
            VERTEX_ATTRIB_ARRAY_BUFFER_BINDING => {
                let serial = a.buffer.as_ref().map(|b| b.borrow().track.serial);
                drop(v);
                match serial.and_then(|s| g.st.buffers.iter().find(|(_, b)| b.borrow().track.serial == s).map(|x| *x.0)) {
                    Some(id) => Out::Obj(GlKind::Buffer, id),
                    None => Out::Null,
                }
            }
            _ => {
                drop(v);
                g.set_error(GlError::InvalidEnum);
                Out::Null
            }
        }
    })
    .unwrap_or(Out::Null);
    out(cx, rt, d, o)
}

fn tex_param(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 2, "getTexParameter")?;
    let target = a_u32(cx, rt, call, 0)?;
    let p = a_u32(cx, rt, call, 1)?;
    let o = with(cx, d, |g| {
        if g.lost {
            return Out::Null;
        }
        let slot = match g.st.tex_slot(target) {
            Ok(s) => s,
            Err(e) => {
                g.set_error(e);
                return Out::Null;
            }
        };
        let Some(t) = g.st.units[g.st.active_unit as usize][slot].clone() else {
            g.set_error(GlError::InvalidOperation);
            return Out::Null;
        };
        let t = t.borrow();
        let v2 = g.st.exts.webgl2;
        match p {
            TEXTURE_WRAP_R if v2 => Out::Num(t.wrap_r as f64),
            TEXTURE_MIN_LOD if v2 => Out::Num(t.min_lod as f64),
            TEXTURE_MAX_LOD if v2 => Out::Num(t.max_lod as f64),
            TEXTURE_BASE_LEVEL if v2 => Out::Num(t.base_level as f64),
            TEXTURE_MAX_LEVEL if v2 => Out::Num(t.max_level as f64),
            TEXTURE_COMPARE_MODE if v2 => Out::Num(t.compare_mode as f64),
            TEXTURE_COMPARE_FUNC if v2 => Out::Num(t.compare_func as f64),
            TEXTURE_IMMUTABLE_FORMAT if v2 => Out::Bool(t.immutable.is_some()),
            TEXTURE_IMMUTABLE_LEVELS if v2 => Out::Num(t.immutable.unwrap_or(0) as f64),
            TEXTURE_MIN_FILTER => Out::Num(t.min_filter as f64),
            TEXTURE_MAG_FILTER => Out::Num(t.mag_filter as f64),
            TEXTURE_WRAP_S => Out::Num(t.wrap_s as f64),
            TEXTURE_WRAP_T => Out::Num(t.wrap_t as f64),
            TEXTURE_MAX_ANISOTROPY_EXT if g.st.exts.anisotropic => Out::Num(t.anisotropy as f64),
            _ => {
                drop(t);
                g.set_error(GlError::InvalidEnum);
                Out::Null
            }
        }
    })
    .unwrap_or(Out::Null);
    out(cx, rt, d, o)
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
    let target = a_u32(cx, rt, call, 0)?;
    let p = a_u32(cx, rt, call, 1)?;
    let o = with(cx, d, |g| {
        if g.lost {
            return Out::Null;
        }
        if target != RENDERBUFFER {
            g.set_error(GlError::InvalidEnum);
            return Out::Null;
        }
        let Some(r) = g.st.renderbuffer.clone() else {
            g.set_error(GlError::InvalidOperation);
            return Out::Null;
        };
        let r = r.borrow();
        let f = r.internal;
        let bits = |c: usize| -> f64 {
            let t: [u8; 6] = match f {
                RGBA4 => [4, 4, 4, 4, 0, 0],
                RGB565 => [5, 6, 5, 0, 0, 0],
                RGB5_A1 => [5, 5, 5, 1, 0, 0],
                DEPTH_COMPONENT16 => [0, 0, 0, 0, 16, 0],
                STENCIL_INDEX8 => [0, 0, 0, 0, 0, 8],
                DEPTH_STENCIL => [0, 0, 0, 0, 24, 8],
                _ => [0; 6],
            };
            if r.defined { t[c] as f64 } else { 0.0 }
        };
        match p {
            RENDERBUFFER_WIDTH => Out::Num(r.w as f64),
            RENDERBUFFER_HEIGHT => Out::Num(r.h as f64),
            RENDERBUFFER_INTERNAL_FORMAT => Out::Num(f as f64),
            RENDERBUFFER_RED_SIZE => Out::Num(bits(0)),
            RENDERBUFFER_GREEN_SIZE => Out::Num(bits(1)),
            RENDERBUFFER_BLUE_SIZE => Out::Num(bits(2)),
            RENDERBUFFER_ALPHA_SIZE => Out::Num(bits(3)),
            RENDERBUFFER_DEPTH_SIZE => Out::Num(bits(4)),
            RENDERBUFFER_STENCIL_SIZE => Out::Num(bits(5)),
            _ => {
                drop(r);
                g.set_error(GlError::InvalidEnum);
                Out::Null
            }
        }
    })
    .unwrap_or(Out::Null);
    out(cx, rt, d, o)
}

fn attachment_param(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 3, "getFramebufferAttachmentParameter")?;
    let target = a_u32(cx, rt, call, 0)?;
    let att = a_u32(cx, rt, call, 1)?;
    let p = a_u32(cx, rt, call, 2)?;
    let o = with(cx, d, |g| {
        if g.lost {
            return Out::Null;
        }
        if target != FRAMEBUFFER {
            g.set_error(GlError::InvalidEnum);
            return Out::Null;
        }
        let Some(fb) = g.st.framebuffer.clone() else {
            g.set_error(GlError::InvalidOperation);
            return Out::Null;
        };
        let slot = match att {
            DEPTH_ATTACHMENT => gl::ATT_DEPTH,
            STENCIL_ATTACHMENT => gl::ATT_STENCIL,
            DEPTH_STENCIL_ATTACHMENT => gl::ATT_DEPTH_STENCIL,
            x if x >= COLOR_ATTACHMENT0 && x < COLOR_ATTACHMENT0 + if g.st.exts.draw_buffers { 8 } else { 1 } => (x - COLOR_ATTACHMENT0) as usize,
            _ => {
                g.set_error(GlError::InvalidEnum);
                return Out::Null;
            }
        };
        let f = fb.borrow();
        let a = f.att[slot].clone();
        drop(f);
        match (p, &a) {
            (FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE, None) => Out::Num(NONE as f64),
            (FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE, Some(gl::Attachment::Texture { .. })) => Out::Num(TEXTURE as f64),
            (FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE, Some(gl::Attachment::Renderbuffer(_))) => Out::Num(RENDERBUFFER as f64),
            (FRAMEBUFFER_ATTACHMENT_OBJECT_NAME, Some(a)) => {
                let serial = a.serial();
                let (kind, id) = match a {
                    gl::Attachment::Texture { .. } => (GlKind::Texture, g.st.textures.iter().find(|(_, t)| t.borrow().track.serial == serial).map(|x| *x.0)),
                    gl::Attachment::Renderbuffer(_) => {
                        (GlKind::Renderbuffer, g.st.renderbuffers.iter().find(|(_, t)| t.borrow().track.serial == serial).map(|x| *x.0))
                    }
                };
                id.map_or(Out::Null, |i| Out::Obj(kind, i))
            }
            (FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL, Some(gl::Attachment::Texture { level, .. })) => Out::Num(*level as f64),
            (FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE, Some(gl::Attachment::Texture { target, .. })) => {
                Out::Num(if *target == TEXTURE_2D { 0.0 } else { *target as f64 })
            }
            _ => {
                g.set_error(if a.is_none() { GlError::InvalidOperation } else { GlError::InvalidEnum });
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
    let o = cx.new_obj(rt, c, ObjData::GlExt(d))?;
    let r = rt.root(o);
    with(cx, d, |g| g.exts.push((canon, r)));
    Ok(o)
}

fn ext_ctx(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    let d = cx.obj_data(rt, call.this).and_then(|od| match cx.s.borrow().objs.get(od) {
        Some(ObjData::GlExt(c)) => Some(*c),
        _ => None,
    });
    d.ok_or_else(|| cx.type_error(rt, "Illegal invocation"))
}

fn draw_instanced(cx: &Cx, rt: &mut Runtime, call: &CallInfo, elements: bool) -> HostResult {
    let d = ext_ctx(cx, rt, call)?;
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

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let h = rt.eval(HELPERS_JS, "rsm:webgl").map_err(|e| cx.jerr(e))?;
    for (k, name) in [("f32", "gl_f32"), ("i32", "gl_i32"), ("u32", "gl_u32"), ("list", "gl_list")] {
        let v = get(cx, rt, h, k)?;
        cx.set_misc(rt, name, v);
    }
    let base = Cls::new(cx, "WebGLObject").plain(rt, reg);
    for k in [GlKind::Buffer, GlKind::Texture, GlKind::Renderbuffer, GlKind::Framebuffer, GlKind::Shader, GlKind::Program, GlKind::VertexArray] {
        let p = if k == GlKind::VertexArray { reg.get("WebGLObject") } else { base };
        Cls::new(cx, k.class()).parent(p).obj(rt, reg);
    }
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
        move |cx: &Cx, rt: &mut Runtime, call: &CallInfo| match cx.obj_data(rt, call.this).and_then(|d| match cx.s.borrow().objs.get(d) {
            Some(ObjData::GlPrec(p)) => Some(p[i]),
            _ => None,
        }) {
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

/// Sin WebGL en el integrador, sus interfaces no existen (no se fingen).
pub(crate) fn hide_if_unsupported(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let g = rt.global_object();
    if cx.with_host(|h, _| h.webgl_supported()) {
        if !cx.with_host(|h, _| h.webgl2_enabled()) {
            for n in ["WebGL2RenderingContext", "WebGLQuery", "WebGLSampler", "WebGLSync", "WebGLTransformFeedback", "WebGLVertexArrayObject"] {
                rt.delete_property(g, n).map_err(|e| cx.jerr(e))?;
            }
        }
        return Ok(());
    }
    for n in [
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
        "WebGLVertexArrayObjectOES",
        "WebGL2RenderingContext",
        "WebGLQuery",
        "WebGLSampler",
        "WebGLSync",
        "WebGLTransformFeedback",
        "WebGLVertexArrayObject",
    ] {
        rt.delete_property(g, n).map_err(|e| cx.jerr(e))?;
    }
    Ok(())
}

fn info_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<(String, i32, u32)> {
    let d = cx.obj_data(rt, v)?;
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::GlInfo(b)) => Some((**b).clone()),
        _ => None,
    }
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
