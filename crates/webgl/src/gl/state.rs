//! El estado de un contexto WebGL 1 y la aplicacion validada de cada orden.

use super::cmd::{Attrs, Cmd, UKind};
use super::consts::*;
use super::consts2::*;
use super::formats::{self, Storage};
use super::{Exts, GlError};
use crate::caps;
use crate::glsl::{self, ir::Kind, ir::Scalar, link::Program as Linked};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Bytes de buffers, texturas y renderbuffers de un contexto.
pub const MAX_CONTEXT_BYTES: u64 = 1 << 30;
/// Objetos de cada tipo por contexto.
pub const MAX_OBJECTS: usize = 1 << 16;
/// Lado maximo del lienzo por defecto.
pub const MAX_CANVAS_SIDE: u32 = 16384;

pub(crate) type R<T> = Result<T, GlError>;
pub type Shared<T> = Rc<RefCell<T>>;

pub(crate) fn shared<T>(v: T) -> Shared<T> {
    Rc::new(RefCell::new(v))
}

/// Identidad de un objeto para el ejecutor. Al soltar la ultima referencia se anota en la lista
/// de liberados para que el ejecutor suelte sus recursos.
pub struct Track {
    pub serial: u64,
    freed: Rc<RefCell<Vec<u64>>>,
}

impl Track {
    /// Identidad suelta (serie 0) para objetos auxiliares que no son del contexto.
    pub fn detached() -> Track {
        Track { serial: 0, freed: Rc::default() }
    }
}

impl Drop for Track {
    fn drop(&mut self) {
        self.freed.borrow_mut().push(self.serial);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufKind {
    Array,
    Element,
}

pub struct BufferObj {
    pub track: Track,
    pub size: u32,
    pub usage: u32,
    pub kind: Option<BufKind>,
    /// Copia de los indices (solo buffers de indices), para validar rangos.
    pub shadow: Vec<u8>,
    /// Cache de maximos: (desplazamiento, cuenta, tipo) -> indice maximo.
    pub(crate) max_cache: HashMap<(u32, u32, u32), u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    pub w: u32,
    pub h: u32,
    /// Profundidad (texturas 3D) o capas (matrices de texturas); 1 en las demas.
    pub d: u32,
    pub format: u32,
    pub ty: u32,
    /// Formato interno (con tamano en WebGL 2; el formato en los de WebGL 1).
    pub internal: u32,
    pub storage: Storage,
}

impl Level {
    /// Nivel de un formato sin tamano (WebGL 1).
    pub fn v1(w: u32, h: u32, format: u32, ty: u32) -> Level {
        Level { w, h, d: 1, format, ty, internal: format, storage: formats::storage_of(format, ty) }
    }
    pub fn bytes(&self) -> u64 {
        self.storage.bytes() as u64 * self.w as u64 * self.h as u64 * self.d as u64
    }
}

pub struct TextureObj {
    pub track: Track,
    /// `TEXTURE_2D` o `TEXTURE_CUBE_MAP`, fijado en el primer enlace.
    pub target: Option<u32>,
    /// Niveles por cara (las texturas 2D usan la cara 0).
    pub levels: Vec<[Option<Level>; 6]>,
    pub min_filter: u32,
    pub mag_filter: u32,
    pub wrap_s: u32,
    pub wrap_t: u32,
    pub wrap_r: u32,
    pub min_lod: f32,
    pub max_lod: f32,
    pub base_level: u32,
    pub max_level: u32,
    pub compare_mode: u32,
    pub compare_func: u32,
    /// Niveles de `texStorage*` (textura inmutable).
    pub immutable: Option<u32>,
    pub anisotropy: f32,
    pub bytes: u64,
    /// Cambia con cada modificacion de los datos o los parametros.
    pub version: u64,
}

impl TextureObj {
    pub fn new(track: Track) -> TextureObj {
        TextureObj {
            track,
            target: None,
            levels: Vec::new(),
            min_filter: NEAREST_MIPMAP_LINEAR,
            mag_filter: LINEAR,
            wrap_s: REPEAT,
            wrap_t: REPEAT,
            wrap_r: REPEAT,
            min_lod: -1000.0,
            max_lod: 1000.0,
            base_level: 0,
            max_level: 1000,
            compare_mode: NONE,
            compare_func: LEQUAL,
            immutable: None,
            anisotropy: 1.0,
            bytes: 0,
            version: 0,
        }
    }
    pub fn faces(&self) -> usize {
        if self.target == Some(TEXTURE_CUBE_MAP) { 6 } else { 1 }
    }
    pub fn base(&self) -> Option<Level> {
        self.levels.first().and_then(|l| l[0])
    }
    fn mipmapped_filter(&self) -> bool {
        !matches!(self.min_filter, NEAREST | LINEAR)
    }
    /// Niveles que forman una cadena completa desde la base (0 si la base falta).
    pub fn complete_levels(&self) -> u32 {
        let Some(b) = self.base() else { return 0 };
        let faces = self.faces();
        let mut n = 0;
        for (i, l) in self.levels.iter().enumerate() {
            let (w, h) = ((b.w >> i).max(1), (b.h >> i).max(1));
            let ok = (0..faces).all(|f| l[f].is_some_and(|x| x.w == w && x.h == h && x.format == b.format && x.ty == b.ty));
            if !ok {
                break;
            }
            n += 1;
            if w == 1 && h == 1 {
                break;
            }
        }
        n
    }
    /// La textura se puede muestrear (si no, se lee negro opaco).
    pub fn sampling_complete(&self, exts: &Exts) -> bool {
        let Some(b) = self.base() else { return false };
        if b.w == 0 || b.h == 0 {
            return false;
        }
        let faces = self.faces();
        if faces == 6 && !(0..6).all(|f| self.levels[0][f].is_some_and(|x| x == b) && b.w == b.h) {
            return false;
        }
        let npot = !b.w.is_power_of_two() || !b.h.is_power_of_two();
        if npot && (self.wrap_s != CLAMP_TO_EDGE || self.wrap_t != CLAMP_TO_EDGE || self.mipmapped_filter()) {
            return false;
        }
        if self.mipmapped_filter() {
            let full = 32 - b.w.max(b.h).leading_zeros();
            if self.complete_levels() < full {
                return false;
            }
        }
        // Filtrado lineal de reales sin su extension.
        let linear = self.mag_filter == LINEAR || !matches!(self.min_filter, NEAREST | NEAREST_MIPMAP_NEAREST);
        if linear && ((b.ty == FLOAT && !exts.texture_float_linear) || (b.ty == HALF_FLOAT_OES && !exts.texture_half_float_linear)) {
            return false;
        }
        if b.storage.is_depth() && self.mipmapped_filter() && self.compare_mode == NONE {
            return false;
        }
        true
    }
}

pub struct RenderbufferObj {
    pub track: Track,
    pub internal: u32,
    pub w: u32,
    pub h: u32,
    pub version: u64,
    pub defined: bool,
    pub storage: Storage,
    /// Muestras (`renderbufferStorageMultisample`); 0 sin multimuestreo.
    pub samples: u32,
}

#[derive(Clone)]
pub enum Attachment {
    /// `layer`: capa de una matriz de texturas o rodaja de una 3D (`framebufferTextureLayer`).
    Texture {
        tex: Shared<TextureObj>,
        target: u32,
        level: u32,
        layer: u32,
    },
    Renderbuffer(Shared<RenderbufferObj>),
}

impl Attachment {
    /// Tamano y formato: (ancho, alto, almacenamiento, formato de GL).
    pub fn info(&self) -> Option<(u32, u32, Storage, u32)> {
        match self {
            Attachment::Texture { tex, target, level, .. } => {
                let t = tex.borrow();
                let face = face_index(*target);
                let l = t.levels.get(*level as usize)?[face]?;
                Some((l.w, l.h, l.storage, l.internal))
            }
            Attachment::Renderbuffer(rb) => {
                let r = rb.borrow();
                if !r.defined {
                    return None;
                }
                Some((r.w, r.h, r.storage, r.internal))
            }
        }
    }
    pub fn serial(&self) -> u64 {
        match self {
            Attachment::Texture { tex, .. } => tex.borrow().track.serial,
            Attachment::Renderbuffer(r) => r.borrow().track.serial,
        }
    }
}

/// Puntos de enlace de un framebuffer: 8 de color, profundidad, plantilla y las dos.
pub const ATT_DEPTH: usize = 8;
pub const ATT_STENCIL: usize = 9;
pub const ATT_DEPTH_STENCIL: usize = 10;

pub struct FramebufferObj {
    pub track: Track,
    pub att: [Option<Attachment>; 11],
    pub draw_buffers: [u32; 8],
    /// `readBuffer` (WebGL 2): `COLOR_ATTACHMENTi` o `NONE`.
    pub read_buffer: u32,
}

pub struct ShaderObj {
    pub track: Track,
    pub ty: u32,
    pub source: String,
    pub compiled: Option<Rc<glsl::Shader>>,
    pub compile_status: bool,
    pub log: String,
    pub deleted: bool,
}

/// Programa enlazado con los valores de sus uniformes.
pub struct LinkedProgram {
    pub serial: u64,
    pub prog: Rc<Linked>,
    /// Registros de uniformes (4 palabras por registro).
    pub regs: Vec<u32>,
    /// Unidad de textura de cada elemento de cada hoja muestreador.
    pub samplers: Vec<Vec<u32>>,
    pub version: u64,
    /// Punto de enlace de cada bloque de uniformes (`uniformBlockBinding`).
    pub block_bindings: Vec<u32>,
}

pub struct ProgramObj {
    pub track: Track,
    pub vs: Option<Shared<ShaderObj>>,
    pub fs: Option<Shared<ShaderObj>>,
    pub bindings: Vec<(String, u32)>,
    pub link_status: bool,
    pub log: String,
    pub linked: Option<Rc<RefCell<LinkedProgram>>>,
    pub deleted: bool,
    /// `transformFeedbackVaryings`: lo que capturara desde el proximo enlace.
    pub tf_names: Vec<String>,
    pub tf_separate: bool,
}

#[derive(Clone)]
pub struct AttribState {
    pub enabled: bool,
    pub size: u8,
    pub ty: u32,
    pub normalized: bool,
    pub stride: u32,
    pub offset: u32,
    pub buffer: Option<Shared<BufferObj>>,
    pub divisor: u32,
    /// `vertexAttribIPointer` (se lee como entero).
    pub integer: bool,
}

impl Default for AttribState {
    fn default() -> AttribState {
        AttribState { enabled: false, size: 4, ty: FLOAT, normalized: false, stride: 0, offset: 0, buffer: None, divisor: 0, integer: false }
    }
}

impl AttribState {
    pub fn elem_bytes(&self) -> u32 {
        self.size as u32 * type_bytes(self.ty)
    }
    pub fn eff_stride(&self) -> u32 {
        if self.stride == 0 { self.elem_bytes() } else { self.stride }
    }
}

pub struct VaoObj {
    pub track: Option<Track>,
    pub attribs: Vec<AttribState>,
    pub element: Option<Shared<BufferObj>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StencilFace {
    pub func: u32,
    pub reference: i32,
    pub value_mask: u32,
    pub write_mask: u32,
    pub fail: u32,
    pub zfail: u32,
    pub zpass: u32,
}

impl Default for StencilFace {
    fn default() -> StencilFace {
        StencilFace { func: ALWAYS, reference: 0, value_mask: 0xffff_ffff, write_mask: 0xffff_ffff, fail: KEEP, zfail: KEEP, zpass: KEEP }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caps {
    pub blend: bool,
    pub cull_face: bool,
    pub depth_test: bool,
    pub dither: bool,
    pub polygon_offset_fill: bool,
    pub sample_alpha_to_coverage: bool,
    pub sample_coverage: bool,
    pub scissor_test: bool,
    pub stencil_test: bool,
    pub rasterizer_discard: bool,
}

/// Dibujo ya validado: lo que el ejecutor necesita saber del rango.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrawInfo {
    /// Primer y ultimo vertice que se leen (inclusive); `None` si no se dibuja nada.
    pub vertices: Option<(u32, u32)>,
    pub instances: u32,
    /// Captura de la retroalimentacion de transformaciones (WebGL 2).
    pub tf: Option<crate::gl2::state2::TfDraw>,
}

pub struct State {
    pub attrs: Attrs,
    pub initialized: bool,
    pub width: u32,
    pub height: u32,
    pub exts: Exts,
    pub buffers: HashMap<u32, Shared<BufferObj>>,
    pub textures: HashMap<u32, Shared<TextureObj>>,
    pub renderbuffers: HashMap<u32, Shared<RenderbufferObj>>,
    pub framebuffers: HashMap<u32, Shared<FramebufferObj>>,
    pub shaders: HashMap<u32, Shared<ShaderObj>>,
    pub programs: HashMap<u32, Shared<ProgramObj>>,
    pub vaos: HashMap<u32, Shared<VaoObj>>,
    pub array_buffer: Option<Shared<BufferObj>>,
    pub default_vao: Shared<VaoObj>,
    pub vao: Option<Shared<VaoObj>>,
    pub active_unit: u32,
    /// Unidades: (2D, cubo, 3D, matriz 2D).
    pub units: Vec<[Option<Shared<TextureObj>>; 4]>,
    pub renderbuffer: Option<Shared<RenderbufferObj>>,
    pub framebuffer: Option<Shared<FramebufferObj>>,
    /// Framebuffer de lectura (WebGL 2; en WebGL 1 es siempre el de dibujo).
    pub read_framebuffer: Option<Shared<FramebufferObj>>,
    pub program: Option<Shared<ProgramObj>>,
    pub generic: [[f32; 4]; caps::MAX_VERTEX_ATTRIBS as usize],
    pub caps: Caps,
    pub blend_color: [f32; 4],
    pub blend_eq: [u32; 2],
    /// src rgb, dst rgb, src alfa, dst alfa.
    pub blend_func: [u32; 4],
    pub color_mask: [bool; 4],
    pub clear_color: [f32; 4],
    pub clear_depth: f32,
    pub clear_stencil: i32,
    pub cull_face: u32,
    pub front_face: u32,
    pub depth_func: u32,
    pub depth_mask: bool,
    pub depth_range: [f32; 2],
    pub stencil: [StencilFace; 2],
    pub line_width: f32,
    pub polygon_offset: [f32; 2],
    pub sample_coverage: (f32, bool),
    pub scissor: [i32; 4],
    pub viewport: [i32; 4],
    pub hint_mipmap: u32,
    pub hint_derivative: u32,
    pub pack_alignment: i32,
    pub unpack_alignment: i32,
    pub unpack_flip_y: bool,
    pub unpack_premultiply: bool,
    pub unpack_colorspace: u32,
    /// Destino de dibujo del lienzo por defecto (`BACK` o `NONE`).
    pub default_draw_buffer: u32,
    /// `readBuffer` del lienzo por defecto (`BACK` o `NONE`).
    pub read_buffer: u32,
    /// Lo propio de WebGL 2 (muestreadores, enlaces indexados, consultas...).
    pub v2: crate::gl2::state2::V2State,
    serial: u64,
    freed: Rc<RefCell<Vec<u64>>>,
    pub bytes: u64,
}

pub fn type_bytes(ty: u32) -> u32 {
    match ty {
        BYTE | UNSIGNED_BYTE => 1,
        SHORT | UNSIGNED_SHORT | HALF_FLOAT_OES => 2,
        _ => 4,
    }
}

pub fn face_index(target: u32) -> usize {
    if (TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z).contains(&target) { (target - TEXTURE_CUBE_MAP_POSITIVE_X) as usize } else { 0 }
}

/// Posicion en las unidades de las texturas que lee un muestreador.
pub fn dim_slot(d: glsl::ir::Dim) -> usize {
    match d {
        glsl::ir::Dim::D2 => 0,
        glsl::ir::Dim::Cube => 1,
        glsl::ir::Dim::D3 => 2,
        glsl::ir::Dim::D2Array => 3,
    }
}

pub(crate) fn max_level(side: u32) -> u32 {
    31 - side.max(1).leading_zeros()
}

pub(crate) fn check(c: bool, e: GlError) -> R<()> {
    if c { Ok(()) } else { Err(e) }
}

impl Default for State {
    fn default() -> Self {
        State::new()
    }
}

impl State {
    pub fn new() -> State {
        let freed: Rc<RefCell<Vec<u64>>> = Rc::default();
        let default_vao = shared(VaoObj { track: None, attribs: vec![AttribState::default(); caps::MAX_VERTEX_ATTRIBS as usize], element: None });
        State {
            attrs: Attrs::default(),
            initialized: false,
            width: 0,
            height: 0,
            exts: Exts::default(),
            buffers: HashMap::new(),
            textures: HashMap::new(),
            renderbuffers: HashMap::new(),
            framebuffers: HashMap::new(),
            shaders: HashMap::new(),
            programs: HashMap::new(),
            vaos: HashMap::new(),
            array_buffer: None,
            default_vao,
            vao: None,
            active_unit: 0,
            units: (0..caps::MAX_COMBINED_TEXTURE_IMAGE_UNITS).map(|_| [None, None, None, None]).collect(),
            renderbuffer: None,
            framebuffer: None,
            read_framebuffer: None,
            program: None,
            generic: [[0.0, 0.0, 0.0, 1.0]; caps::MAX_VERTEX_ATTRIBS as usize],
            caps: Caps { dither: true, ..Caps::default() },
            blend_color: [0.0; 4],
            blend_eq: [FUNC_ADD, FUNC_ADD],
            blend_func: [ONE, ZERO, ONE, ZERO],
            color_mask: [true; 4],
            clear_color: [0.0; 4],
            clear_depth: 1.0,
            clear_stencil: 0,
            cull_face: BACK,
            front_face: CCW,
            depth_func: LESS,
            depth_mask: true,
            depth_range: [0.0, 1.0],
            stencil: [StencilFace::default(); 2],
            line_width: 1.0,
            polygon_offset: [0.0, 0.0],
            sample_coverage: (1.0, false),
            scissor: [0, 0, 0, 0],
            viewport: [0, 0, 0, 0],
            hint_mipmap: DONT_CARE,
            hint_derivative: DONT_CARE,
            pack_alignment: 4,
            unpack_alignment: 4,
            unpack_flip_y: false,
            unpack_premultiply: false,
            unpack_colorspace: BROWSER_DEFAULT_WEBGL,
            default_draw_buffer: BACK,
            read_buffer: BACK,
            v2: Default::default(),
            serial: 0,
            freed,
            bytes: 0,
        }
    }

    pub(crate) fn track(&mut self) -> Track {
        self.serial += 1;
        Track { serial: self.serial, freed: self.freed.clone() }
    }

    /// Serie de los objetos que ya no existen (para que el ejecutor suelte sus recursos).
    pub fn take_freed(&self) -> Vec<u64> {
        std::mem::take(&mut *self.freed.borrow_mut())
    }

    pub fn current_vao(&self) -> Shared<VaoObj> {
        self.vao.clone().unwrap_or_else(|| self.default_vao.clone())
    }

    pub fn current_linked(&self) -> Option<Rc<RefCell<LinkedProgram>>> {
        self.program.as_ref().and_then(|p| p.borrow().linked.clone())
    }

    pub(crate) fn new_id<T>(map: &HashMap<u32, T>, id: u32) -> R<()> {
        // Los identificadores los reparte el renderer, nunca se repiten y no son cero.
        if id == 0 || map.contains_key(&id) || map.len() >= MAX_OBJECTS {
            return Err(GlError::InvalidOperation);
        }
        Ok(())
    }

    pub(crate) fn charge(&mut self, old: u64, new: u64) -> R<()> {
        let total = self.bytes - old.min(self.bytes) + new;
        if total > MAX_CONTEXT_BYTES {
            return Err(GlError::OutOfMemory);
        }
        self.bytes = total;
        Ok(())
    }

    // ---- lectura del estado para el ejecutor y la API ----

    /// Adjunto de lectura/dibujo del framebuffer actual (None = lienzo por defecto).
    pub fn fb_status(&self) -> u32 {
        match &self.framebuffer {
            None => FRAMEBUFFER_COMPLETE,
            Some(fb) => framebuffer_status(&fb.borrow(), &self.exts),
        }
    }

    /// Tamano del destino actual.
    /// Estado del framebuffer de lectura.
    pub fn read_fb_status(&self) -> u32 {
        match &self.read_framebuffer {
            None => FRAMEBUFFER_COMPLETE,
            Some(fb) => framebuffer_status(&fb.borrow(), &self.exts),
        }
    }

    /// Tamano del destino de lectura.
    pub fn read_size(&self) -> (u32, u32) {
        match &self.read_framebuffer {
            None => (self.width, self.height),
            Some(fb) => fb.borrow().att.iter().flatten().find_map(|a| a.info()).map_or((0, 0), |i| (i.0, i.1)),
        }
    }

    pub fn target_size(&self) -> (u32, u32) {
        match &self.framebuffer {
            None => (self.width, self.height),
            Some(fb) => fb.borrow().att.iter().flatten().find_map(|a| a.info()).map_or((0, 0), |i| (i.0, i.1)),
        }
    }

    /// Formato de lectura del destino actual: almacenamiento del color 0 y si tiene alfa.
    pub fn read_format(&self) -> Option<(Storage, bool)> {
        match &self.read_framebuffer {
            None => {
                if self.read_buffer == NONE {
                    return None;
                }
                Some((Storage::Rgba8, self.attrs.alpha))
            }
            Some(fb) => {
                let f = fb.borrow();
                let i = self.fb_read_index(&f)?;
                let (_, _, st, fmt) = f.att[i].as_ref()?.info()?;
                Some((st, !matches!(fmt, RGB | RGB565 | LUMINANCE)))
            }
        }
    }

    /// Valida `readPixels`: (formato, tipo) admitidos y destino completo.
    pub fn check_read_pixels(&self, w: i32, h: i32, format: u32, ty: u32) -> R<()> {
        check(w >= 0 && h >= 0, GlError::InvalidValue)?;
        check(self.read_fb_status() == FRAMEBUFFER_COMPLETE, GlError::InvalidFramebufferOperation)?;
        if self.exts.webgl2 {
            return self.check_read_pixels_v2(format, ty);
        }
        let Some((st, _)) = self.read_format() else { return Err(GlError::InvalidOperation) };
        let impl_ty = if matches!(st, Storage::Rgba32F | Storage::Rgba16F) { FLOAT } else { UNSIGNED_BYTE };
        if !matches!(format, RGBA | RGB | ALPHA)
            || !matches!(ty, UNSIGNED_BYTE | FLOAT | UNSIGNED_SHORT_5_6_5 | UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 | HALF_FLOAT_OES)
        {
            return Err(GlError::InvalidEnum);
        }
        let ok = (format == RGBA && ty == impl_ty) || (format == RGBA && ty == UNSIGNED_BYTE && impl_ty == UNSIGNED_BYTE);
        check(ok, GlError::InvalidOperation)
    }

    // ---- aplicacion de ordenes ----

    /// Aplica una orden validandola. Si falla, el estado no cambia.
    pub fn apply(&mut self, c: &Cmd) -> R<Option<DrawInfo>> {
        use Cmd::*;
        if !self.initialized && !matches!(c, Init { .. }) {
            return Err(GlError::InvalidOperation);
        }
        match c {
            Init { attrs, width, height } => {
                check(!self.initialized, GlError::InvalidOperation)?;
                check(*width <= MAX_CANVAS_SIDE && *height <= MAX_CANVAS_SIDE, GlError::InvalidValue)?;
                self.attrs = *attrs;
                if attrs.webgl2 {
                    self.exts = Exts::webgl2_core();
                }
                self.initialized = true;
                self.width = *width;
                self.height = *height;
                self.viewport = [0, 0, *width as i32, *height as i32];
                self.scissor = self.viewport;
            }
            Resize { width, height } => {
                check(*width <= MAX_CANVAS_SIDE && *height <= MAX_CANVAS_SIDE, GlError::InvalidValue)?;
                self.width = *width;
                self.height = *height;
            }
            EnableExtension(name) => {
                let mut e = self.exts;
                check(e.enable(name), GlError::InvalidValue)?;
                self.exts = e;
            }
            CreateBuffer(id) => {
                State::new_id(&self.buffers, *id)?;
                let t = self.track();
                self.buffers
                    .insert(*id, shared(BufferObj { track: t, size: 0, usage: STATIC_DRAW, kind: None, shadow: Vec::new(), max_cache: HashMap::new() }));
            }
            DeleteBuffer(id) => {
                let b = self.buffers.remove(id).ok_or(GlError::InvalidOperation)?;
                if self.array_buffer.as_ref().is_some_and(|x| Rc::ptr_eq(x, &b)) {
                    self.array_buffer = None;
                }
                let vao = self.current_vao();
                let mut v = vao.borrow_mut();
                if v.element.as_ref().is_some_and(|x| Rc::ptr_eq(x, &b)) {
                    v.element = None;
                }
                for a in &mut v.attribs {
                    if a.buffer.as_ref().is_some_and(|x| Rc::ptr_eq(x, &b)) {
                        a.buffer = None;
                    }
                }
                self.unbind_buffer_v2(&b);
                let size = b.borrow().size as u64;
                if Rc::strong_count(&b) == 1 {
                    self.bytes -= size.min(self.bytes);
                }
            }
            BindBuffer(target, id) if self.exts.webgl2 => self.bind_buffer_v2(*target, *id)?,
            BindBuffer(target, id) => {
                let kind = match *target {
                    ARRAY_BUFFER => BufKind::Array,
                    ELEMENT_ARRAY_BUFFER => BufKind::Element,
                    _ => return Err(GlError::InvalidEnum),
                };
                let b = if *id == 0 { None } else { Some(self.buffers.get(id).cloned().ok_or(GlError::InvalidOperation)?) };
                if let Some(b) = &b {
                    let mut bb = b.borrow_mut();
                    check(bb.kind.is_none_or(|k| k == kind), GlError::InvalidOperation)?;
                    bb.kind = Some(kind);
                }
                match kind {
                    BufKind::Array => self.array_buffer = b,
                    BufKind::Element => self.current_vao().borrow_mut().element = b,
                }
            }
            BufferData { target, size, data, usage } => {
                check(
                    matches!(*usage, STREAM_DRAW | STATIC_DRAW | DYNAMIC_DRAW)
                        || (self.exts.webgl2 && matches!(*usage, STREAM_READ | STREAM_COPY | STATIC_READ | STATIC_COPY | DYNAMIC_READ | DYNAMIC_COPY)),
                    GlError::InvalidEnum,
                )?;
                let b = self.bound_buffer(*target)?;
                check(!self.exts.webgl2 || (!self.tf_conflict(&b) && !self.tf_active_holds(&b)), GlError::InvalidOperation)?;
                if let Some(d) = data {
                    check(d.len() == *size as usize, GlError::InvalidValue)?;
                }
                check(*size as u64 <= MAX_CONTEXT_BYTES, GlError::OutOfMemory)?;
                let old = b.borrow().size as u64;
                self.charge(old, *size as u64)?;
                let mut bb = b.borrow_mut();
                bb.size = *size;
                bb.usage = *usage;
                bb.max_cache.clear();
                if bb.kind != Some(BufKind::Array) {
                    bb.shadow = match data {
                        Some(d) => d.clone(),
                        None => vec![0; *size as usize],
                    };
                }
            }
            BufferSubData { target, offset, data } => {
                let b = self.bound_buffer(*target)?;
                check(!self.exts.webgl2 || !self.tf_conflict(&b), GlError::InvalidOperation)?;
                let mut bb = b.borrow_mut();
                let end = (*offset as u64) + data.len() as u64;
                check(end <= bb.size as u64, GlError::InvalidValue)?;
                if bb.kind != Some(BufKind::Array) && bb.shadow.len() >= end as usize {
                    bb.shadow[*offset as usize..end as usize].copy_from_slice(data);
                    bb.max_cache.clear();
                }
            }
            CreateTexture(id) => {
                State::new_id(&self.textures, *id)?;
                let t = self.track();
                self.textures.insert(*id, shared(TextureObj::new(t)));
            }
            DeleteTexture(id) => {
                let t = self.textures.remove(id).ok_or(GlError::InvalidOperation)?;
                for u in &mut self.units {
                    for s in u.iter_mut() {
                        if s.as_ref().is_some_and(|x| Rc::ptr_eq(x, &t)) {
                            *s = None;
                        }
                    }
                }
                if let Some(fb) = &self.framebuffer {
                    for a in fb.borrow_mut().att.iter_mut() {
                        if matches!(a, Some(Attachment::Texture { tex, .. }) if Rc::ptr_eq(tex, &t)) {
                            *a = None;
                        }
                    }
                }
                if Rc::strong_count(&t) == 1 {
                    let b = t.borrow().bytes;
                    self.bytes -= b.min(self.bytes);
                }
            }
            ActiveTexture(unit) => {
                check(*unit >= TEXTURE0 && *unit < TEXTURE0 + caps::MAX_COMBINED_TEXTURE_IMAGE_UNITS, GlError::InvalidEnum)?;
                self.active_unit = unit - TEXTURE0;
            }
            BindTexture(target, id) => {
                let slot = self.tex_slot(*target)?;
                let t = if *id == 0 { None } else { Some(self.textures.get(id).cloned().ok_or(GlError::InvalidOperation)?) };
                if let Some(t) = &t {
                    let mut tt = t.borrow_mut();
                    check(tt.target.is_none_or(|x| x == *target), GlError::InvalidOperation)?;
                    if tt.target.is_none() {
                        tt.target = Some(*target);
                        tt.levels = (0..=max_level(caps::MAX_TEXTURE_SIZE)).map(|_| [None; 6]).collect();
                    }
                }
                self.units[self.active_unit as usize][slot] = t;
            }
            TexImage2D { target, level, internal, width, height, format, ty, data } if self.exts.webgl2 => {
                check(*target == TEXTURE_2D || (TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z).contains(target), GlError::InvalidEnum)?;
                self.tex_image_v2(*target, *level, *internal, *width, *height, 1, *format, *ty, data.as_ref().map(|d| d.len()))?;
            }
            TexImage2D { target, level, internal, width, height, format, ty, data } => {
                let t = self.tex_for_image(*target)?;
                let (w, h, lv) = self.check_image_dims(*target, *level, *width, *height)?;
                check(*internal == *format, GlError::InvalidOperation)?;
                formats::check_format_type(*format, *ty, &self.exts)?;
                check(lv == 0 || (w.is_power_of_two() && h.is_power_of_two()), GlError::InvalidValue)?;
                if matches!(*format, DEPTH_COMPONENT | DEPTH_STENCIL) {
                    check(*target == TEXTURE_2D && lv == 0 && data.is_none(), GlError::InvalidOperation)?;
                }
                if let Some(d) = data {
                    check(Some(d.len()) == formats::image_bytes(*format, *ty, w, h), GlError::InvalidValue)?;
                }
                let face = face_index(*target);
                let new_bytes = Level::v1(w, h, *format, *ty).bytes();
                let mut tt = t.borrow_mut();
                let old_bytes = tt.levels[lv as usize][face].map_or(0, |l| l.bytes());
                drop(tt);
                self.charge(old_bytes, new_bytes)?;
                tt = t.borrow_mut();
                tt.bytes = tt.bytes - old_bytes.min(tt.bytes) + new_bytes;
                tt.levels[lv as usize][face] = Some(Level::v1(w, h, *format, *ty));
                tt.version += 1;
            }
            TexSubImage2D { target, level, x, y, width, height, format, ty, data } if self.exts.webgl2 => {
                check(*target == TEXTURE_2D || (TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z).contains(target), GlError::InvalidEnum)?;
                self.tex_sub_image_v2(*target, *level, *x, *y, 0, *width, *height, 1, *format, *ty, data.len())?;
            }
            TexSubImage2D { target, level, x, y, width, height, format, ty, data } => {
                let t = self.tex_for_image(*target)?;
                check(*level >= 0 && *x >= 0 && *y >= 0 && *width >= 0 && *height >= 0, GlError::InvalidValue)?;
                formats::check_format_type(*format, *ty, &self.exts)?;
                let mut tt = t.borrow_mut();
                let l = tt.levels.get(*level as usize).and_then(|l| l[face_index(*target)]).ok_or(GlError::InvalidOperation)?;
                check(*x as u64 + *width as u64 <= l.w as u64 && *y as u64 + *height as u64 <= l.h as u64, GlError::InvalidValue)?;
                check(l.format == *format && l.ty == *ty, GlError::InvalidOperation)?;
                check(!matches!(*format, DEPTH_COMPONENT | DEPTH_STENCIL), GlError::InvalidOperation)?;
                check(Some(data.len()) == formats::image_bytes(*format, *ty, *width as u32, *height as u32), GlError::InvalidValue)?;
                tt.version += 1;
            }
            CompressedTexImage2D { .. } => return Err(GlError::InvalidEnum),
            CopyTexImage2D { target, level, internal, x: _, y: _, width, height } if self.exts.webgl2 => {
                let t = self.tex_for_image(*target)?;
                let (w, h, lv) = self.check_image_dims(*target, *level, *width, *height)?;
                let base_fmt = matches!(*internal, ALPHA | LUMINANCE | LUMINANCE_ALPHA | RGB | RGBA);
                let new_level = if base_fmt {
                    Level::v1(w, h, *internal, UNSIGNED_BYTE)
                } else {
                    let s = super::formats2::sized(*internal).filter(|s| s.class != super::formats2::Class::Depth).ok_or(GlError::InvalidEnum)?;
                    Level { w, h, d: 1, format: s.format, ty: s.types[0], internal: *internal, storage: s.storage }
                };
                check(t.borrow().immutable.is_none(), GlError::InvalidOperation)?;
                self.check_copy_v2(*internal, new_level.storage, base_fmt, &t, lv, *target)?;
                let face = face_index(*target);
                let new_bytes = new_level.bytes();
                let old = t.borrow().levels[lv as usize][face].map_or(0, |l| l.bytes());
                self.charge(old, new_bytes)?;
                let mut tt = t.borrow_mut();
                tt.bytes = tt.bytes - old.min(tt.bytes) + new_bytes;
                tt.levels[lv as usize][face] = Some(new_level);
                tt.version += 1;
            }
            CopyTexImage2D { target, level, internal, x: _, y: _, width, height } => {
                let t = self.tex_for_image(*target)?;
                let (w, h, lv) = self.check_image_dims(*target, *level, *width, *height)?;
                check(matches!(*internal, ALPHA | LUMINANCE | LUMINANCE_ALPHA | RGB | RGBA), GlError::InvalidEnum)?;
                check(lv == 0 || (w.is_power_of_two() && h.is_power_of_two()), GlError::InvalidValue)?;
                self.check_copy_source(*internal, &t, lv, *target)?;
                let face = face_index(*target);
                let new_bytes = 4 * w as u64 * h as u64;
                let old = t.borrow().levels[lv as usize][face].map_or(0, |l| l.bytes());
                self.charge(old, new_bytes)?;
                let mut tt = t.borrow_mut();
                tt.bytes = tt.bytes - old.min(tt.bytes) + new_bytes;
                tt.levels[lv as usize][face] = Some(Level::v1(w, h, *internal, UNSIGNED_BYTE));
                tt.version += 1;
            }
            CopyTexSubImage2D { target, level, xoff, yoff, x: _, y: _, width, height } if self.exts.webgl2 => {
                let t = self.tex_for_image(*target)?;
                check(*level >= 0 && *xoff >= 0 && *yoff >= 0 && *width >= 0 && *height >= 0, GlError::InvalidValue)?;
                let l = t.borrow().levels.get(*level as usize).and_then(|l| l[face_index(*target)]).ok_or(GlError::InvalidOperation)?;
                check(*xoff as u64 + *width as u64 <= l.w as u64 && *yoff as u64 + *height as u64 <= l.h as u64, GlError::InvalidValue)?;
                let base_fmt = matches!(l.internal, ALPHA | LUMINANCE | LUMINANCE_ALPHA | RGB | RGBA);
                self.check_copy_v2(l.internal, l.storage, base_fmt, &t, *level as u32, *target)?;
                t.borrow_mut().version += 1;
            }
            CopyTexSubImage2D { target, level, xoff, yoff, x: _, y: _, width, height } => {
                let t = self.tex_for_image(*target)?;
                check(*level >= 0 && *xoff >= 0 && *yoff >= 0 && *width >= 0 && *height >= 0, GlError::InvalidValue)?;
                let l = t.borrow().levels.get(*level as usize).and_then(|l| l[face_index(*target)]).ok_or(GlError::InvalidOperation)?;
                check(*xoff as u64 + *width as u64 <= l.w as u64 && *yoff as u64 + *height as u64 <= l.h as u64, GlError::InvalidValue)?;
                check(l.ty == UNSIGNED_BYTE, GlError::InvalidOperation)?;
                self.check_copy_source(l.format, &t, *level as u32, *target)?;
                t.borrow_mut().version += 1;
            }
            TexParameterI { target, pname, value } => self.tex_parameter(*target, *pname, *value as f32, Some(*value))?,
            TexParameterF { target, pname, value } => self.tex_parameter(*target, *pname, *value, None)?,
            GenerateMipmap(target) => {
                let t = self.bound_tex(*target)?;
                let mut tt = t.borrow_mut();
                let b = tt.base().ok_or(GlError::InvalidOperation)?;
                if self.exts.webgl2 {
                    // WebGL 2: cualquier tamano, pero formato que se pueda dibujar y filtrar.
                    let s = super::formats2::sized(b.internal);
                    let ok = match s {
                        Some(s) => s.filter && crate::gl2::state2::color_renderable(b.internal, b.storage, &self.exts),
                        None => !matches!(b.format, DEPTH_COMPONENT | DEPTH_STENCIL),
                    };
                    check(ok, GlError::InvalidOperation)?;
                } else {
                    check(b.w.is_power_of_two() && b.h.is_power_of_two(), GlError::InvalidOperation)?;
                }
                check(!matches!(b.format, DEPTH_COMPONENT | DEPTH_STENCIL), GlError::InvalidOperation)?;
                let faces = tt.faces();
                if faces == 6 {
                    check((0..6).all(|f| tt.levels[0][f] == Some(b)) && b.w == b.h, GlError::InvalidOperation)?;
                }
                let n = max_level(b.w.max(b.h));
                let mut add = 0u64;
                for (i, lvl) in tt.levels.iter_mut().enumerate().take(n as usize + 1).skip(1) {
                    let (w, h) = ((b.w >> i).max(1), (b.h >> i).max(1));
                    for slot in lvl.iter_mut().take(faces) {
                        let old = slot.map_or(0, |l| l.bytes());
                        let new = b.storage.bytes() as u64 * w as u64 * h as u64;
                        add += new.saturating_sub(old);
                        *slot = Some(Level { w, h, ..b });
                    }
                }
                tt.bytes += add;
                tt.version += 1;
                drop(tt);
                self.charge(0, add)?;
            }
            CreateRenderbuffer(id) => {
                State::new_id(&self.renderbuffers, *id)?;
                let t = self.track();
                self.renderbuffers.insert(
                    *id,
                    shared(RenderbufferObj { track: t, internal: RGBA4, w: 0, h: 0, version: 0, defined: false, storage: Storage::Rgba8, samples: 0 }),
                );
            }
            DeleteRenderbuffer(id) => {
                let r = self.renderbuffers.remove(id).ok_or(GlError::InvalidOperation)?;
                if self.renderbuffer.as_ref().is_some_and(|x| Rc::ptr_eq(x, &r)) {
                    self.renderbuffer = None;
                }
                if let Some(fb) = &self.framebuffer {
                    for a in fb.borrow_mut().att.iter_mut() {
                        if matches!(a, Some(Attachment::Renderbuffer(x)) if Rc::ptr_eq(x, &r)) {
                            *a = None;
                        }
                    }
                }
            }
            BindRenderbuffer(target, id) => {
                check(*target == RENDERBUFFER, GlError::InvalidEnum)?;
                self.renderbuffer = if *id == 0 { None } else { Some(self.renderbuffers.get(id).cloned().ok_or(GlError::InvalidOperation)?) };
            }
            RenderbufferStorage { target, internal, width, height } => {
                check(*target == RENDERBUFFER, GlError::InvalidEnum)?;
                let st = self.rb_storage(*internal)?;
                check(
                    *width >= 0 && *height >= 0 && *width as u32 <= caps::MAX_RENDERBUFFER_SIZE && *height as u32 <= caps::MAX_RENDERBUFFER_SIZE,
                    GlError::InvalidValue,
                )?;
                let r = self.renderbuffer.clone().ok_or(GlError::InvalidOperation)?;
                let new = st.bytes() as u64 * *width as u64 * *height as u64;
                let old = {
                    let rr = r.borrow();
                    if rr.defined { rr.storage.bytes() as u64 * rr.w as u64 * rr.h as u64 * rr.samples.max(1) as u64 } else { 0 }
                };
                self.charge(old, new)?;
                let mut rr = r.borrow_mut();
                rr.internal = *internal;
                rr.w = *width as u32;
                rr.h = *height as u32;
                rr.defined = true;
                rr.storage = st;
                rr.samples = 0;
                rr.version += 1;
            }
            CreateFramebuffer(id) => {
                State::new_id(&self.framebuffers, *id)?;
                let t = self.track();
                let mut db = [NONE; 8];
                db[0] = COLOR_ATTACHMENT0;
                self.framebuffers.insert(*id, shared(FramebufferObj { track: t, att: Default::default(), draw_buffers: db, read_buffer: COLOR_ATTACHMENT0 }));
            }
            DeleteFramebuffer(id) => {
                let f = self.framebuffers.remove(id).ok_or(GlError::InvalidOperation)?;
                if self.framebuffer.as_ref().is_some_and(|x| Rc::ptr_eq(x, &f)) {
                    self.framebuffer = None;
                }
                if self.read_framebuffer.as_ref().is_some_and(|x| Rc::ptr_eq(x, &f)) {
                    self.read_framebuffer = None;
                }
            }
            BindFramebuffer(target, id) => {
                let (draw, read) = match *target {
                    FRAMEBUFFER => (true, true),
                    DRAW_FRAMEBUFFER if self.exts.webgl2 => (true, false),
                    READ_FRAMEBUFFER if self.exts.webgl2 => (false, true),
                    _ => return Err(GlError::InvalidEnum),
                };
                let f = if *id == 0 { None } else { Some(self.framebuffers.get(id).cloned().ok_or(GlError::InvalidOperation)?) };
                if draw {
                    self.framebuffer = f.clone();
                }
                if read {
                    self.read_framebuffer = f;
                }
            }
            FramebufferRenderbuffer { target, attachment, rbtarget, rb } => {
                let fb = self.fb_for(*target)?;
                let slot = self.attachment_slot(*attachment)?;
                check(*rbtarget == RENDERBUFFER, GlError::InvalidEnum)?;
                let fb = fb.ok_or(GlError::InvalidOperation)?;
                let a = if *rb == 0 { None } else { Some(Attachment::Renderbuffer(self.renderbuffers.get(rb).cloned().ok_or(GlError::InvalidOperation)?)) };
                set_attachment(&mut fb.borrow_mut(), slot, a);
            }
            FramebufferTexture2D { target, attachment, textarget, tex, level } => {
                let fb = self.fb_for(*target)?;
                let slot = self.attachment_slot(*attachment)?;
                check(*textarget == TEXTURE_2D || (TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z).contains(textarget), GlError::InvalidEnum)?;
                let fb = fb.ok_or(GlError::InvalidOperation)?;
                let a = if *tex == 0 {
                    None
                } else {
                    let maxl = if self.exts.webgl2 { max_level(caps::MAX_TEXTURE_SIZE) as i32 } else { 0 };
                    check(*level >= 0 && *level <= maxl, GlError::InvalidValue)?;
                    let t = self.textures.get(tex).cloned().ok_or(GlError::InvalidOperation)?;
                    let want = if *textarget == TEXTURE_2D { TEXTURE_2D } else { TEXTURE_CUBE_MAP };
                    check(t.borrow().target == Some(want), GlError::InvalidOperation)?;
                    Some(Attachment::Texture { tex: t, target: *textarget, level: *level as u32, layer: 0 })
                };
                set_attachment(&mut fb.borrow_mut(), slot, a);
            }
            DrawBuffers(list) => {
                check(self.exts.draw_buffers, GlError::InvalidOperation)?;
                check(!list.is_empty() && list.len() <= caps::MAX_DRAW_BUFFERS as usize, GlError::InvalidValue)?;
                match &self.framebuffer {
                    None => {
                        check(list.len() == 1 && matches!(list[0], BACK | NONE), GlError::InvalidOperation)?;
                        self.default_draw_buffer = list[0];
                    }
                    Some(fb) => {
                        let mut db = [NONE; 8];
                        for (i, b) in list.iter().enumerate() {
                            check(*b == NONE || *b == COLOR_ATTACHMENT0 + i as u32, GlError::InvalidOperation)?;
                            db[i] = *b;
                        }
                        fb.borrow_mut().draw_buffers = db;
                    }
                }
            }
            CreateShader(id, ty) => {
                check(matches!(*ty, VERTEX_SHADER | FRAGMENT_SHADER), GlError::InvalidEnum)?;
                State::new_id(&self.shaders, *id)?;
                let t = self.track();
                self.shaders.insert(
                    *id,
                    shared(ShaderObj { track: t, ty: *ty, source: String::new(), compiled: None, compile_status: false, log: String::new(), deleted: false }),
                );
            }
            DeleteShader(id) => {
                let s = self.shaders.remove(id).ok_or(GlError::InvalidOperation)?;
                s.borrow_mut().deleted = true;
            }
            ShaderSource(id, src) => {
                let s = self.shaders.get(id).ok_or(GlError::InvalidOperation)?;
                check(src.len() <= glsl::limits::MAX_SOURCE, GlError::InvalidValue)?;
                s.borrow_mut().source = src.clone();
            }
            CompileShader(id) => {
                let s = self.shaders.get(id).cloned().ok_or(GlError::InvalidOperation)?;
                let mut ss = s.borrow_mut();
                let stage = if ss.ty == VERTEX_SHADER { glsl::Stage::Vertex } else { glsl::Stage::Fragment };
                match glsl::compile(&ss.source, stage, &self.exts.glsl_options()) {
                    Ok(sh) => {
                        ss.log = sh.warnings.join("\n");
                        ss.compiled = Some(Rc::new(sh));
                        ss.compile_status = true;
                    }
                    Err(e) => {
                        ss.log = format!("{e}\n");
                        ss.compiled = None;
                        ss.compile_status = false;
                    }
                }
            }
            CreateProgram(id) => {
                State::new_id(&self.programs, *id)?;
                let t = self.track();
                self.programs.insert(
                    *id,
                    shared(ProgramObj {
                        track: t,
                        vs: None,
                        fs: None,
                        bindings: Vec::new(),
                        link_status: false,
                        log: String::new(),
                        linked: None,
                        deleted: false,
                        tf_names: Vec::new(),
                        tf_separate: false,
                    }),
                );
            }
            DeleteProgram(id) => {
                let p = self.programs.remove(id).ok_or(GlError::InvalidOperation)?;
                p.borrow_mut().deleted = true;
            }
            AttachShader(p, s) => {
                let p = self.programs.get(p).cloned().ok_or(GlError::InvalidOperation)?;
                let s = self.shaders.get(s).cloned().ok_or(GlError::InvalidOperation)?;
                let mut pp = p.borrow_mut();
                let slot = if s.borrow().ty == VERTEX_SHADER { &mut pp.vs } else { &mut pp.fs };
                check(slot.is_none(), GlError::InvalidOperation)?;
                *slot = Some(s);
            }
            DetachShader(p, s) => {
                let p = self.programs.get(p).cloned().ok_or(GlError::InvalidOperation)?;
                let s = self.shaders.get(s).cloned().ok_or(GlError::InvalidOperation)?;
                let mut pp = p.borrow_mut();
                let slot = if s.borrow().ty == VERTEX_SHADER { &mut pp.vs } else { &mut pp.fs };
                check(slot.as_ref().is_some_and(|x| Rc::ptr_eq(x, &s)), GlError::InvalidOperation)?;
                *slot = None;
            }
            BindAttribLocation(p, index, name) => {
                let p = self.programs.get(p).cloned().ok_or(GlError::InvalidOperation)?;
                check(*index < caps::MAX_VERTEX_ATTRIBS, GlError::InvalidValue)?;
                check(name.len() <= 256, GlError::InvalidValue)?;
                check(!name.starts_with("gl_") && !name.starts_with("webgl_") && !name.starts_with("_webgl_"), GlError::InvalidOperation)?;
                let mut pp = p.borrow_mut();
                pp.bindings.retain(|b| b.0 != *name);
                if pp.bindings.len() >= 4096 {
                    return Err(GlError::OutOfMemory);
                }
                pp.bindings.push((name.clone(), *index));
            }
            LinkProgram(p) => {
                let p = self.programs.get(p).cloned().ok_or(GlError::InvalidOperation)?;
                check(!self.exts.webgl2 || !self.tf_uses_program(&p), GlError::InvalidOperation)?;
                self.serial += 1;
                let serial = self.serial;
                let mut pp = p.borrow_mut();
                let shaders = (pp.vs.as_ref().and_then(|s| s.borrow().compiled.clone()), pp.fs.as_ref().and_then(|s| s.borrow().compiled.clone()));
                let res = match shaders {
                    (Some(v), Some(f)) => glsl::link::link_tf(v, f, &pp.bindings, &pp.tf_names, pp.tf_separate).map_err(|e| e.0),
                    _ => Err("program does not have both a compiled vertex and fragment shader".to_string()),
                };
                match res {
                    Ok(prog) => {
                        let samplers = prog.uniforms.iter().map(|u| if u.var.ty.is_sampler() { vec![0; u.var.size as usize] } else { Vec::new() }).collect();
                        let regs = vec![0u32; prog.regs as usize * 4];
                        pp.linked = Some(Rc::new(RefCell::new(LinkedProgram {
                            serial,
                            block_bindings: vec![0; prog.blocks.len()],
                            prog: Rc::new(prog),
                            regs,
                            samplers,
                            version: 0,
                        })));
                        pp.link_status = true;
                        pp.log.clear();
                    }
                    Err(e) => {
                        pp.link_status = false;
                        pp.log = e;
                        // Si es el programa en uso conserva su ejecutable anterior.
                        let current = self.program.as_ref().is_some_and(|c| Rc::ptr_eq(c, &p));
                        if !current {
                            pp.linked = None;
                        }
                    }
                }
            }
            UseProgram(id) => {
                check(!self.v2.tf.borrow().capturing(), GlError::InvalidOperation)?;
                if *id == 0 {
                    self.program = None;
                } else {
                    let p = self.programs.get(id).cloned().ok_or(GlError::InvalidOperation)?;
                    check(p.borrow().link_status, GlError::InvalidOperation)?;
                    self.program = Some(p);
                }
            }
            Uniform { leaf, elem, kind, data } => self.set_uniform(*leaf, *elem, *kind, data)?,
            CreateVertexArray(id) => {
                check(self.exts.vertex_array_object, GlError::InvalidOperation)?;
                State::new_id(&self.vaos, *id)?;
                let t = self.track();
                self.vaos
                    .insert(*id, shared(VaoObj { track: Some(t), attribs: vec![AttribState::default(); caps::MAX_VERTEX_ATTRIBS as usize], element: None }));
            }
            DeleteVertexArray(id) => {
                check(self.exts.vertex_array_object, GlError::InvalidOperation)?;
                let v = self.vaos.remove(id).ok_or(GlError::InvalidOperation)?;
                if self.vao.as_ref().is_some_and(|x| Rc::ptr_eq(x, &v)) {
                    self.vao = None;
                }
            }
            BindVertexArray(id) => {
                check(self.exts.vertex_array_object, GlError::InvalidOperation)?;
                self.vao = if *id == 0 { None } else { Some(self.vaos.get(id).cloned().ok_or(GlError::InvalidOperation)?) };
            }
            VertexAttribPointer { index, size, ty, normalized, stride, offset } => {
                check(*index < caps::MAX_VERTEX_ATTRIBS, GlError::InvalidValue)?;
                check((1..=4).contains(size), GlError::InvalidValue)?;
                check(matches!(*ty, BYTE | UNSIGNED_BYTE | SHORT | UNSIGNED_SHORT | FLOAT) || (self.exts.webgl2 && *ty == HALF_FLOAT), GlError::InvalidEnum)?;
                check((0..=255).contains(stride) && *offset >= 0, GlError::InvalidValue)?;
                let tb = type_bytes(*ty) as i64;
                check(*offset % tb == 0 && *stride as i64 % tb == 0, GlError::InvalidOperation)?;
                check(*offset <= u32::MAX as i64, GlError::InvalidValue)?;
                check(self.array_buffer.is_some() || *offset == 0, GlError::InvalidOperation)?;
                let vao = self.current_vao();
                let mut v = vao.borrow_mut();
                let a = &mut v.attribs[*index as usize];
                a.size = *size as u8;
                a.ty = *ty;
                a.normalized = *normalized;
                a.stride = *stride as u32;
                a.offset = *offset as u32;
                a.buffer = self.array_buffer.clone();
                a.integer = false;
            }
            EnableVertexAttribArray(i) | DisableVertexAttribArray(i) => {
                check(*i < caps::MAX_VERTEX_ATTRIBS, GlError::InvalidValue)?;
                self.current_vao().borrow_mut().attribs[*i as usize].enabled = matches!(c, EnableVertexAttribArray(_));
            }
            VertexAttrib(i, v) => {
                check(*i < caps::MAX_VERTEX_ATTRIBS, GlError::InvalidValue)?;
                self.generic[*i as usize] = *v;
                self.v2.generic_kind[*i as usize] = Scalar::Float;
            }
            VertexAttribDivisor(i, d) => {
                check(self.exts.instanced_arrays, GlError::InvalidOperation)?;
                check(*i < caps::MAX_VERTEX_ATTRIBS, GlError::InvalidValue)?;
                self.current_vao().borrow_mut().attribs[*i as usize].divisor = *d;
            }
            Enable(cap) | Disable(cap) => {
                let on = matches!(c, Enable(_));
                let s = &mut self.caps;
                let f = match *cap {
                    BLEND => &mut s.blend,
                    CULL_FACE => &mut s.cull_face,
                    DEPTH_TEST => &mut s.depth_test,
                    DITHER => &mut s.dither,
                    POLYGON_OFFSET_FILL => &mut s.polygon_offset_fill,
                    SAMPLE_ALPHA_TO_COVERAGE => &mut s.sample_alpha_to_coverage,
                    SAMPLE_COVERAGE => &mut s.sample_coverage,
                    SCISSOR_TEST => &mut s.scissor_test,
                    STENCIL_TEST => &mut s.stencil_test,
                    RASTERIZER_DISCARD if self.exts.webgl2 => &mut s.rasterizer_discard,
                    _ => return Err(GlError::InvalidEnum),
                };
                *f = on;
            }
            BlendColor(v) => self.blend_color = v.map(|x| if x.is_nan() { 0.0 } else { x.clamp(0.0, 1.0) }),
            BlendEquation(rgb, a) => {
                let ok = |m: u32| matches!(m, FUNC_ADD | FUNC_SUBTRACT | FUNC_REVERSE_SUBTRACT) || (self.exts.blend_minmax && matches!(m, MIN_EXT | MAX_EXT));
                check(ok(*rgb) && ok(*a), GlError::InvalidEnum)?;
                self.blend_eq = [*rgb, *a];
            }
            BlendFunc(sr, dr, sa, da) => {
                let ok = |f: u32, dst: bool| {
                    matches!(
                        f,
                        ZERO | ONE
                            | SRC_COLOR
                            | ONE_MINUS_SRC_COLOR
                            | DST_COLOR
                            | ONE_MINUS_DST_COLOR
                            | SRC_ALPHA
                            | ONE_MINUS_SRC_ALPHA
                            | DST_ALPHA
                            | ONE_MINUS_DST_ALPHA
                            | CONSTANT_COLOR
                            | ONE_MINUS_CONSTANT_COLOR
                            | CONSTANT_ALPHA
                            | ONE_MINUS_CONSTANT_ALPHA
                    ) || (f == SRC_ALPHA_SATURATE && !dst)
                };
                check(ok(*sr, false) && ok(*dr, true) && ok(*sa, false) && ok(*da, true), GlError::InvalidEnum)?;
                let cc = |f: u32| matches!(f, CONSTANT_COLOR | ONE_MINUS_CONSTANT_COLOR);
                let ca = |f: u32| matches!(f, CONSTANT_ALPHA | ONE_MINUS_CONSTANT_ALPHA);
                check(!((cc(*sr) && ca(*dr)) || (ca(*sr) && cc(*dr))), GlError::InvalidOperation)?;
                self.blend_func = [*sr, *dr, *sa, *da];
            }
            ColorMask(m) => self.color_mask = *m,
            ClearColor(v) => self.clear_color = v.map(|x| if x.is_nan() { 0.0 } else { x }),
            ClearDepth(v) => self.clear_depth = if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) },
            ClearStencil(v) => self.clear_stencil = *v,
            CullFace(m) => {
                check(matches!(*m, FRONT | BACK | FRONT_AND_BACK), GlError::InvalidEnum)?;
                self.cull_face = *m;
            }
            FrontFace(m) => {
                check(matches!(*m, CW | CCW), GlError::InvalidEnum)?;
                self.front_face = *m;
            }
            DepthFunc(f) => {
                check((NEVER..=ALWAYS).contains(f), GlError::InvalidEnum)?;
                self.depth_func = *f;
            }
            DepthMask(b) => self.depth_mask = *b,
            DepthRange(n, f) => {
                let (n, f) = (if n.is_nan() { 0.0 } else { n.clamp(0.0, 1.0) }, if f.is_nan() { 0.0 } else { f.clamp(0.0, 1.0) });
                check(n <= f, GlError::InvalidOperation)?;
                self.depth_range = [n, f];
            }
            StencilFunc(face, func, r, m) => {
                let faces = self.faces(*face)?;
                check((NEVER..=ALWAYS).contains(func), GlError::InvalidEnum)?;
                for f in faces {
                    self.stencil[f].func = *func;
                    self.stencil[f].reference = *r;
                    self.stencil[f].value_mask = *m;
                }
            }
            StencilOp(face, fail, zfail, zpass) => {
                let faces = self.faces(*face)?;
                let ok = |o: u32| matches!(o, ZERO | KEEP | REPLACE | INCR | DECR | INVERT | INCR_WRAP | DECR_WRAP);
                check(ok(*fail) && ok(*zfail) && ok(*zpass), GlError::InvalidEnum)?;
                for f in faces {
                    self.stencil[f].fail = *fail;
                    self.stencil[f].zfail = *zfail;
                    self.stencil[f].zpass = *zpass;
                }
            }
            StencilMask(face, m) => {
                for f in self.faces(*face)? {
                    self.stencil[f].write_mask = *m;
                }
            }
            LineWidth(w) => {
                check(*w > 0.0 && !w.is_nan(), GlError::InvalidValue)?;
                self.line_width = *w;
            }
            PolygonOffset(f, u) => self.polygon_offset = [*f, *u],
            SampleCoverage(v, inv) => self.sample_coverage = (if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) }, *inv),
            Scissor(r) => {
                check(r[2] >= 0 && r[3] >= 0, GlError::InvalidValue)?;
                self.scissor = *r;
            }
            Viewport(r) => {
                check(r[2] >= 0 && r[3] >= 0, GlError::InvalidValue)?;
                let m = caps::MAX_VIEWPORT_DIMS[0] as i32;
                self.viewport = [r[0], r[1], r[2].min(m), r[3].min(m)];
            }
            Hint(target, mode) => {
                check(matches!(*mode, DONT_CARE | FASTEST | NICEST), GlError::InvalidEnum)?;
                match *target {
                    GENERATE_MIPMAP_HINT => self.hint_mipmap = *mode,
                    FRAGMENT_SHADER_DERIVATIVE_HINT_OES if self.exts.standard_derivatives || self.exts.webgl2 => self.hint_derivative = *mode,
                    _ => return Err(GlError::InvalidEnum),
                }
            }
            PixelStore(p, v) => match *p {
                PACK_ALIGNMENT | UNPACK_ALIGNMENT => {
                    check(matches!(*v, 1 | 2 | 4 | 8), GlError::InvalidValue)?;
                    if *p == PACK_ALIGNMENT {
                        self.pack_alignment = *v;
                    } else {
                        self.unpack_alignment = *v;
                    }
                }
                UNPACK_FLIP_Y_WEBGL => self.unpack_flip_y = *v != 0,
                UNPACK_PREMULTIPLY_ALPHA_WEBGL => self.unpack_premultiply = *v != 0,
                UNPACK_COLORSPACE_CONVERSION_WEBGL => {
                    check(matches!(*v as u32, NONE | BROWSER_DEFAULT_WEBGL), GlError::InvalidValue)?;
                    self.unpack_colorspace = *v as u32;
                }
                PACK_ROW_LENGTH | PACK_SKIP_ROWS | PACK_SKIP_PIXELS | UNPACK_ROW_LENGTH | UNPACK_IMAGE_HEIGHT | UNPACK_SKIP_PIXELS | UNPACK_SKIP_ROWS
                | UNPACK_SKIP_IMAGES
                    if self.exts.webgl2 =>
                {
                    check(*v >= 0, GlError::InvalidValue)?;
                    self.v2.pixel_store.insert(*p, *v);
                }
                _ => return Err(GlError::InvalidEnum),
            },
            Clear(mask) => {
                check(mask & !(COLOR_BUFFER_BIT | DEPTH_BUFFER_BIT | STENCIL_BUFFER_BIT) == 0, GlError::InvalidValue)?;
                check(self.fb_status() == FRAMEBUFFER_COMPLETE, GlError::InvalidFramebufferOperation)?;
            }
            DrawArrays { mode, first, count, instances } => {
                check_mode(*mode)?;
                check(*first >= 0 && *count >= 0 && *instances >= 0, GlError::InvalidValue)?;
                let n = self.check_draw(*instances, *count)?;
                let range = if *count == 0 || n == 0 { None } else { Some((*first as u32, (*first as u64 + *count as u64 - 1).min(u32::MAX as u64) as u32)) };
                if let Some(r) = range {
                    self.check_attrib_ranges(r.1 as u64, n)?;
                }
                let tf = if self.exts.webgl2 { self.check_draw_tf(*mode, *count, n, false)? } else { None };
                if let Some((d, prims)) = &tf {
                    self.commit_draw_tf(d, *prims);
                }
                return Ok(Some(DrawInfo { vertices: range, instances: n, tf: tf.map(|x| x.0).filter(|d| d.vertices > 0) }));
            }
            DrawElements { mode, count, ty, offset, instances } => {
                check_mode(*mode)?;
                check(*count >= 0 && *offset >= 0 && *instances >= 0, GlError::InvalidValue)?;
                let tb = match *ty {
                    UNSIGNED_BYTE => 1u64,
                    UNSIGNED_SHORT => 2,
                    UNSIGNED_INT if self.exts.element_index_uint => 4,
                    _ => return Err(GlError::InvalidEnum),
                };
                check((*offset as u64).is_multiple_of(tb), GlError::InvalidOperation)?;
                let n = self.check_draw(*instances, *count)?;
                if self.exts.webgl2 {
                    self.check_draw_tf(*mode, *count, n, true)?;
                }
                let eb = self.current_vao().borrow().element.clone().ok_or(GlError::InvalidOperation)?;
                if *count == 0 || n == 0 {
                    return Ok(Some(DrawInfo { vertices: None, instances: n, tf: None }));
                }
                let end = (*offset as u64).checked_add(*count as u64 * tb).ok_or(GlError::InvalidOperation)?;
                check(end <= eb.borrow().size as u64, GlError::InvalidOperation)?;
                if n == 0 {
                    return Ok(Some(DrawInfo { vertices: None, instances: n, tf: None }));
                }
                let max = max_index(&mut eb.borrow_mut(), *offset as u32, *count as u32, *ty);
                self.check_attrib_ranges(max as u64, n)?;
                return Ok(Some(DrawInfo { vertices: Some((0, max)), instances: n, tf: None }));
            }
            V2(c2) => return self.apply_v2(c2),
        }
        Ok(None)
    }

    fn faces(&self, face: u32) -> R<Vec<usize>> {
        Ok(match face {
            FRONT => vec![0],
            BACK => vec![1],
            FRONT_AND_BACK => vec![0, 1],
            _ => return Err(GlError::InvalidEnum),
        })
    }

    fn bound_buffer(&self, target: u32) -> R<Shared<BufferObj>> {
        if self.exts.webgl2 {
            return self.bound_buffer_v2(target);
        }
        match target {
            ARRAY_BUFFER => self.array_buffer.clone().ok_or(GlError::InvalidOperation),
            ELEMENT_ARRAY_BUFFER => self.current_vao().borrow().element.clone().ok_or(GlError::InvalidOperation),
            _ => Err(GlError::InvalidEnum),
        }
    }

    /// Posicion de un destino de textura en las unidades.
    pub fn tex_slot(&self, target: u32) -> R<usize> {
        match target {
            TEXTURE_2D => Ok(0),
            TEXTURE_CUBE_MAP => Ok(1),
            TEXTURE_3D if self.exts.webgl2 => Ok(2),
            TEXTURE_2D_ARRAY if self.exts.webgl2 => Ok(3),
            _ => Err(GlError::InvalidEnum),
        }
    }

    pub(crate) fn bound_tex(&self, target: u32) -> R<Shared<TextureObj>> {
        let slot = self.tex_slot(target)?;
        self.units[self.active_unit as usize][slot].clone().ok_or(GlError::InvalidOperation)
    }

    fn tex_for_image(&self, target: u32) -> R<Shared<TextureObj>> {
        match target {
            TEXTURE_2D => self.bound_tex(TEXTURE_2D),
            t if (TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z).contains(&t) => self.bound_tex(TEXTURE_CUBE_MAP),
            _ => Err(GlError::InvalidEnum),
        }
    }

    fn check_image_dims(&self, target: u32, level: i32, w: i32, h: i32) -> R<(u32, u32, u32)> {
        let max = if target == TEXTURE_2D { caps::MAX_TEXTURE_SIZE } else { caps::MAX_CUBE_MAP_TEXTURE_SIZE };
        check(level >= 0 && level as u32 <= max_level(max), GlError::InvalidValue)?;
        check(w >= 0 && h >= 0, GlError::InvalidValue)?;
        let lim = max >> level;
        check(w as u32 <= lim && h as u32 <= lim, GlError::InvalidValue)?;
        if target != TEXTURE_2D {
            check(w == h, GlError::InvalidValue)?;
        }
        Ok((w as u32, h as u32, level as u32))
    }

    fn check_copy_source(&self, internal: u32, tex: &Shared<TextureObj>, level: u32, target: u32) -> R<()> {
        check(self.read_fb_status() == FRAMEBUFFER_COMPLETE, GlError::InvalidFramebufferOperation)?;
        let (st, alpha) = self.read_format().ok_or(GlError::InvalidOperation)?;
        check(st == Storage::Rgba8, GlError::InvalidOperation)?;
        check(alpha || !matches!(internal, ALPHA | LUMINANCE_ALPHA | RGBA), GlError::InvalidOperation)?;
        if let Some(fb) = &self.read_framebuffer
            && let Some(Attachment::Texture { tex: t, target: tt, level: l, .. }) = &fb.borrow().att[0]
        {
            check(!(Rc::ptr_eq(t, tex) && *l == level && *tt == target), GlError::InvalidOperation)?;
        }
        Ok(())
    }

    fn tex_parameter(&mut self, target: u32, pname: u32, f: f32, i: Option<i32>) -> R<()> {
        let t = self.bound_tex(target)?;
        let v = i.map(|x| x as u32).unwrap_or(f as u32);
        let mut tt = t.borrow_mut();
        if let Some(r) = self.tex_parameter_v2(&mut tt, pname, f, i) {
            return r;
        }
        match pname {
            TEXTURE_MIN_FILTER => {
                check(
                    matches!(v, NEAREST | LINEAR | NEAREST_MIPMAP_NEAREST | LINEAR_MIPMAP_NEAREST | NEAREST_MIPMAP_LINEAR | LINEAR_MIPMAP_LINEAR),
                    GlError::InvalidEnum,
                )?;
                tt.min_filter = v;
            }
            TEXTURE_MAG_FILTER => {
                check(matches!(v, NEAREST | LINEAR), GlError::InvalidEnum)?;
                tt.mag_filter = v;
            }
            TEXTURE_WRAP_S | TEXTURE_WRAP_T => {
                check(matches!(v, REPEAT | CLAMP_TO_EDGE | MIRRORED_REPEAT), GlError::InvalidEnum)?;
                if pname == TEXTURE_WRAP_S {
                    tt.wrap_s = v;
                } else {
                    tt.wrap_t = v;
                }
            }
            TEXTURE_MAX_ANISOTROPY_EXT if self.exts.anisotropic => {
                check(f >= 1.0, GlError::InvalidValue)?;
                tt.anisotropy = f.min(caps::MAX_TEXTURE_MAX_ANISOTROPY);
            }
            _ => return Err(GlError::InvalidEnum),
        }
        tt.version += 1;
        Ok(())
    }

    pub(crate) fn attachment_slot(&self, a: u32) -> R<usize> {
        let maxc = if self.exts.draw_buffers { caps::MAX_COLOR_ATTACHMENTS } else { 1 };
        Ok(match a {
            DEPTH_ATTACHMENT => ATT_DEPTH,
            STENCIL_ATTACHMENT => ATT_STENCIL,
            DEPTH_STENCIL_ATTACHMENT => ATT_DEPTH_STENCIL,
            x if x >= COLOR_ATTACHMENT0 && x < COLOR_ATTACHMENT0 + maxc => (x - COLOR_ATTACHMENT0) as usize,
            _ => return Err(GlError::InvalidEnum),
        })
    }

    fn set_uniform(&mut self, leaf: u32, elem: u32, kind: UKind, data: &[u32]) -> R<()> {
        let l = self.current_linked().ok_or(GlError::InvalidOperation)?;
        let mut lp = l.borrow_mut();
        let prog = lp.prog.clone();
        let u = prog.uniforms.get(leaf as usize).ok_or(GlError::InvalidOperation)?;
        check(elem < u.var.size, GlError::InvalidOperation)?;
        let t = u.var.ty;
        let n = kind.comps();
        check(!data.is_empty() && data.len().is_multiple_of(n), GlError::InvalidValue)?;
        let count = data.len() / n;
        check(count == 1 || u.is_array, GlError::InvalidOperation)?;
        let count = count.min((u.var.size - elem) as usize);
        if t.is_sampler() {
            check(kind == UKind::Int(1), GlError::InvalidOperation)?;
            for (k, v) in data.iter().take(count).enumerate() {
                check(*v < caps::MAX_COMBINED_TEXTURE_IMAGE_UNITS, GlError::InvalidValue)?;
                lp.samplers[leaf as usize][elem as usize + k] = *v;
            }
            lp.version += 1;
            return Ok(());
        }
        let ok = match (t.kind, kind) {
            (Kind::Vec(Scalar::Float, c), UKind::Float(k)) => c == k,
            (Kind::Vec(Scalar::Int, c), UKind::Int(k)) => c == k,
            (Kind::Vec(Scalar::Bool, c), UKind::Int(k) | UKind::Float(k)) => c == k,
            (Kind::Mat(c, r), UKind::Mat(k)) => c == k && r == k,
            (Kind::Mat(c, r), UKind::MatCR(kc, kr)) => self.exts.webgl2 && c == kc && r == kr,
            (Kind::Vec(Scalar::Uint, c), UKind::Uint(k)) => self.exts.webgl2 && c == k,
            (Kind::Vec(Scalar::Bool, c), UKind::Uint(k)) => self.exts.webgl2 && c == k,
            _ => false,
        };
        check(ok, GlError::InvalidOperation)?;
        let (cols, rows) = match t.kind {
            Kind::Mat(c, r) => (c as usize, r as usize),
            Kind::Vec(_, c) => (1, c as usize),
            _ => return Err(GlError::InvalidOperation),
        };
        for e in 0..count {
            let base = (u.reg + (elem + e as u32) * u.stride) as usize * 4;
            for c in 0..cols {
                for r in 0..rows {
                    let v = data[e * n + c * rows + r];
                    let v = if t.scalar() == Some(Scalar::Bool) {
                        let b = match kind {
                            UKind::Float(_) | UKind::Mat(_) | UKind::MatCR(..) => f32::from_bits(v) != 0.0,
                            _ => v != 0,
                        };
                        b as u32
                    } else {
                        v
                    };
                    let i = base + c * 4 + r;
                    if let Some(slot) = lp.regs.get_mut(i) {
                        *slot = v;
                    }
                }
            }
        }
        lp.version += 1;
        Ok(())
    }

    /// Comprobaciones comunes de un dibujo. Devuelve el numero de instancias efectivo.
    fn check_draw(&self, instances: i32, _count: i32) -> R<u32> {
        let p = self.program.as_ref().ok_or(GlError::InvalidOperation)?;
        let l = p.borrow().linked.clone().ok_or(GlError::InvalidOperation)?;
        check(self.fb_status() == FRAMEBUFFER_COMPLETE, GlError::InvalidFramebufferOperation)?;
        let lp = l.borrow();
        if self.exts.webgl2 {
            self.check_draw_v2(&lp)?;
        }
        let prog = &lp.prog;
        // Atributos activos con array: buffer enlazado. Instancias: alguno con divisor 0.
        let vao = self.current_vao();
        let v = vao.borrow();
        // WebGL: todo atributo activado como matriz necesita buffer, lo use o no el programa.
        check(v.attribs.iter().all(|a| !a.enabled || a.buffer.is_some()), GlError::InvalidOperation)?;
        let mut any_zero = false;
        let mut any_active = false;
        for a in &prog.attribs {
            let span = match a.var.ty.kind {
                Kind::Mat(c, _) => c as u32,
                _ => 1,
            };
            for loc in a.location..a.location + span {
                let at = &v.attribs[loc as usize];
                if at.enabled {
                    any_active = true;
                    check(at.buffer.is_some(), GlError::InvalidOperation)?;
                    any_zero |= at.divisor == 0;
                }
            }
        }
        if self.exts.instanced_arrays && !self.exts.webgl2 && any_active && !any_zero {
            return Err(GlError::InvalidOperation);
        }
        // Muestreadores: tipos distintos en una misma unidad, y lazos con el destino.
        let mut kinds: HashMap<u32, usize> = HashMap::new();
        for (i, u) in prog.uniforms.iter().enumerate() {
            if let Kind::Sampler(s) = u.var.ty.kind {
                if u.slot_vs.is_none() && u.slot_fs.is_none() {
                    continue;
                }
                let slot = dim_slot(s.dim);
                for unit in &lp.samplers[i] {
                    if let Some(prev) = kinds.insert(*unit, slot) {
                        check(prev == slot, GlError::InvalidOperation)?;
                    }
                    if let (Some(fb), Some(t)) = (&self.framebuffer, &self.units[*unit as usize][slot]) {
                        let fb = fb.borrow();
                        let lazo = fb.att.iter().flatten().any(|a| matches!(a, Attachment::Texture { tex, level, .. } if Rc::ptr_eq(tex, t) && self.samples_level(&t.borrow(), *unit as usize, s, *level)));
                        check(!lazo, GlError::InvalidOperation)?;
                    }
                }
            }
        }
        // Plantilla: frente y dorso coherentes (WebGL).
        let (f, b) = (self.stencil[0], self.stencil[1]);
        let bits = 0xff;
        check(
            f.reference.clamp(0, bits) == b.reference.clamp(0, bits)
                && f.value_mask & 0xff == b.value_mask & 0xff
                && f.write_mask & 0xff == b.write_mask & 0xff,
            GlError::InvalidOperation,
        )?;
        Ok(if instances == 0 && !self.exts.instanced_arrays { 1 } else { instances.max(0) as u32 })
    }

    /// Los buffers de los atributos activos cubren hasta el vertice `last` y las instancias.
    fn check_attrib_ranges(&self, last: u64, instances: u32) -> R<()> {
        let l = self.current_linked().ok_or(GlError::InvalidOperation)?;
        let lp = l.borrow();
        let vao = self.current_vao();
        let v = vao.borrow();
        for a in &lp.prog.attribs {
            let span = match a.var.ty.kind {
                Kind::Mat(c, _) => c as u32,
                _ => 1,
            };
            for loc in a.location..a.location + span {
                let at = &v.attribs[loc as usize];
                if !at.enabled {
                    continue;
                }
                let b = at.buffer.as_ref().ok_or(GlError::InvalidOperation)?;
                let n = if at.divisor > 0 { (instances.max(1) as u64 - 1) / at.divisor as u64 } else { last };
                let need = at.offset as u64 + n * at.eff_stride() as u64 + at.elem_bytes() as u64;
                check(need <= b.borrow().size as u64, GlError::InvalidOperation)?;
            }
        }
        Ok(())
    }
}

fn check_mode(mode: u32) -> R<()> {
    check(mode <= TRIANGLE_FAN, GlError::InvalidEnum)
}

fn set_attachment(fb: &mut FramebufferObj, slot: usize, a: Option<Attachment>) {
    if slot == ATT_DEPTH_STENCIL {
        fb.att[ATT_DEPTH] = None;
        fb.att[ATT_STENCIL] = None;
    } else if slot == ATT_DEPTH || slot == ATT_STENCIL {
        fb.att[ATT_DEPTH_STENCIL] = None;
    }
    fb.att[slot] = a;
}

/// Indice maximo del rango, con cache.
fn max_index(b: &mut BufferObj, offset: u32, count: u32, ty: u32) -> u32 {
    if let Some(m) = b.max_cache.get(&(offset, count, ty)) {
        return *m;
    }
    let tb = type_bytes(ty) as usize;
    let start = offset as usize;
    let end = (start + count as usize * tb).min(b.shadow.len());
    let s = &b.shadow[start.min(end)..end];
    let m = match tb {
        1 => s.iter().map(|x| *x as u32).max().unwrap_or(0),
        2 => s.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]]) as u32).max().unwrap_or(0),
        _ => s.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).max().unwrap_or(0),
    };
    if b.max_cache.len() >= 256 {
        b.max_cache.clear();
    }
    b.max_cache.insert((offset, count, ty), m);
    m
}

/// Estado de completitud de un framebuffer (reglas de WebGL 1).
pub fn framebuffer_status(fb: &FramebufferObj, exts: &Exts) -> u32 {
    if exts.webgl2 {
        return crate::gl2::state2::framebuffer_status_v2(fb, exts);
    }
    let mut size: Option<(u32, u32)> = None;
    let mut any = false;
    for (i, a) in fb.att.iter().enumerate() {
        let Some(a) = a else { continue };
        let Some((w, h, st, fmt)) = a.info() else { return FRAMEBUFFER_INCOMPLETE_ATTACHMENT };
        if w == 0 || h == 0 {
            return FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
        }
        let ok = match i {
            ATT_DEPTH => {
                matches!(a, Attachment::Renderbuffer(_)) && fmt == DEPTH_COMPONENT16 || matches!(a, Attachment::Texture { .. }) && fmt == DEPTH_COMPONENT
            }
            ATT_STENCIL => fmt == STENCIL_INDEX8,
            ATT_DEPTH_STENCIL => fmt == DEPTH_STENCIL,
            _ => match a {
                Attachment::Renderbuffer(_) => {
                    matches!(fmt, RGBA4 | RGB565 | RGB5_A1)
                        || (fmt == RGBA32F_EXT && exts.color_buffer_float)
                        || (fmt == RGBA16F_EXT && exts.color_buffer_half_float)
                }
                Attachment::Texture { .. } => match st {
                    Storage::Rgba8 => matches!(fmt, RGBA | RGB),
                    Storage::Rgba32F => fmt == RGBA && (exts.texture_float || exts.color_buffer_float),
                    Storage::Rgba16F => fmt == RGBA && (exts.texture_half_float || exts.color_buffer_half_float),
                    _ => false,
                },
            },
        };
        if !ok {
            return FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
        }
        match size {
            None => size = Some((w, h)),
            Some(s) if s != (w, h) => return FRAMEBUFFER_INCOMPLETE_DIMENSIONS,
            _ => {}
        }
        any = true;
    }
    if !any {
        return FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT;
    }
    let depth = fb.att[ATT_DEPTH].is_some();
    let stencil = fb.att[ATT_STENCIL].is_some();
    if depth && stencil || (fb.att[ATT_DEPTH_STENCIL].is_some() && (depth || stencil)) {
        return FRAMEBUFFER_UNSUPPORTED;
    }
    // Colores de varios destinos: mismo formato de almacenamiento.
    let colors: Vec<Storage> = fb.att[..8].iter().flatten().filter_map(|a| a.info().map(|i| i.2)).collect();
    if colors.windows(2).any(|w| w[0] != w[1]) {
        return FRAMEBUFFER_UNSUPPORTED;
    }
    FRAMEBUFFER_COMPLETE
}
