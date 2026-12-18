//! Lo que anade WebGL 2 al estado de GL: texturas 3D y matrices de texturas, almacenamiento
//! inmutable, formatos con tamano, muestreadores, enlaces indexados de buffers (bloques de
//! uniformes), copias entre buffers, atributos enteros, `clearBuffer*`, `blitFramebuffer`,
//! multimuestreo, `readBuffer` y consultas. La misma validacion en los dos extremos, como en
//! WebGL 1.

use crate::caps;
use crate::gl::cmd2::Cmd2;
use crate::gl::consts::*;
use crate::gl::consts2::*;
use crate::gl::formats::{self, Storage};
use crate::gl::formats2::{self, Class, Render};
use crate::gl::state::*;
use crate::gl::{Exts, GlError};
use crate::glsl::ir::{Kind, Scalar};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Alineacion de los desplazamientos de `bindBufferRange(UNIFORM_BUFFER)`.
pub const UNIFORM_BUFFER_OFFSET_ALIGNMENT: u32 = 256;
/// Enlaces de `TRANSFORM_FEEDBACK_BUFFER` (uno por salida en `SEPARATE_ATTRIBS`).
pub const MAX_TRANSFORM_FEEDBACK_BINDINGS: u32 = 4;

/// Objeto de retroalimentacion de transformaciones: sus enlaces indexados y si captura.
pub struct TfObj {
    pub bindings: Vec<Option<IndexedBinding>>,
    pub active: bool,
    pub paused: bool,
    /// Primitiva de `beginTransformFeedback`.
    pub mode: u32,
    /// Programa con que empezo y su ejecutable (no se puede reenlazar mientras tanto).
    pub program: Option<Shared<ProgramObj>>,
    pub linked: Option<Rc<RefCell<LinkedProgram>>>,
    /// Bytes ya escritos en cada enlace desde `beginTransformFeedback`.
    pub written: [u64; 4],
}

impl TfObj {
    fn new() -> TfObj {
        TfObj {
            bindings: (0..MAX_TRANSFORM_FEEDBACK_BINDINGS).map(|_| None).collect(),
            active: false,
            paused: false,
            mode: 0,
            program: None,
            linked: None,
            written: [0; 4],
        }
    }
    /// Captura ahora (activo y sin pausa).
    pub fn capturing(&self) -> bool {
        self.active && !self.paused
    }
    fn holds(&self, b: &Shared<BufferObj>) -> bool {
        self.bindings.iter().flatten().any(|x| Rc::ptr_eq(&x.buffer, b))
    }
}

/// Lo que escribe un dibujo con captura: vertices en total y, por enlace, donde empieza.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TfDraw {
    pub vertices: u64,
    pub slots: u8,
    pub offsets: [u64; 4],
}

pub struct SamplerObj {
    pub track: Track,
    pub min_filter: u32,
    pub mag_filter: u32,
    pub wrap_s: u32,
    pub wrap_t: u32,
    pub wrap_r: u32,
    pub min_lod: f32,
    pub max_lod: f32,
    pub compare_mode: u32,
    pub compare_func: u32,
    pub version: u64,
}

pub struct QueryObj {
    pub track: Track,
    /// Destino fijado en el primer `beginQuery`.
    pub target: Option<u32>,
    pub active: bool,
    /// Se dibujo algo mientras estaba activa (lo que responde una consulta de oclusion).
    pub any_drawn: bool,
    /// Primitivas capturadas mientras estaba activa (`TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN`).
    pub prims: u64,
}

#[derive(Clone)]
pub struct IndexedBinding {
    pub buffer: Shared<BufferObj>,
    pub offset: u64,
    /// `None`: el buffer entero (`bindBufferBase`).
    pub size: Option<u64>,
}

impl IndexedBinding {
    /// Bytes que se pueden leer desde el desplazamiento.
    pub fn available(&self) -> u64 {
        let total = self.buffer.borrow().size as u64;
        let rest = total.saturating_sub(self.offset);
        self.size.map_or(rest, |s| s.min(rest))
    }
}

pub struct V2State {
    pub samplers: HashMap<u32, Shared<SamplerObj>>,
    pub unit_samplers: Vec<Option<Shared<SamplerObj>>>,
    /// Buffers de los destinos genericos (`COPY_READ_BUFFER`, `UNIFORM_BUFFER`, `PIXEL_*`...).
    pub bound: HashMap<u32, Shared<BufferObj>>,
    pub uniform_bindings: Vec<Option<IndexedBinding>>,
    /// Objetos de retroalimentacion, el de por defecto y el enlazado.
    pub tfs: HashMap<u32, Shared<TfObj>>,
    pub default_tf: Shared<TfObj>,
    pub tf: Shared<TfObj>,
    pub pixel_store: HashMap<u32, i32>,
    /// Tipo de los valores genericos de cada atributo (`vertexAttrib*`, `vertexAttribI4*`).
    pub generic_kind: [Scalar; caps::MAX_VERTEX_ATTRIBS as usize],
    pub queries: HashMap<u32, Shared<QueryObj>>,
    /// Consulta activa por destino (las dos de oclusion comparten destino).
    pub active_queries: HashMap<u32, Shared<QueryObj>>,
}

impl Default for V2State {
    fn default() -> V2State {
        let default_tf = shared(TfObj::new());
        V2State {
            samplers: HashMap::new(),
            unit_samplers: (0..caps::MAX_COMBINED_TEXTURE_IMAGE_UNITS).map(|_| None).collect(),
            bound: HashMap::new(),
            uniform_bindings: (0..caps::MAX_UNIFORM_BUFFER_BINDINGS).map(|_| None).collect(),
            tfs: HashMap::new(),
            default_tf: default_tf.clone(),
            tf: default_tf,
            pixel_store: HashMap::new(),
            generic_kind: [Scalar::Float; caps::MAX_VERTEX_ATTRIBS as usize],
            queries: HashMap::new(),
            active_queries: HashMap::new(),
        }
    }
}

/// Destinos de buffer que solo existen en WebGL 2.
pub fn generic_buffer_target(t: u32) -> bool {
    matches!(t, COPY_READ_BUFFER | COPY_WRITE_BUFFER | UNIFORM_BUFFER | PIXEL_PACK_BUFFER | PIXEL_UNPACK_BUFFER | TRANSFORM_FEEDBACK_BUFFER)
}

fn query_slot(target: u32) -> R<u32> {
    match target {
        ANY_SAMPLES_PASSED | ANY_SAMPLES_PASSED_CONSERVATIVE => Ok(ANY_SAMPLES_PASSED),
        TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN => Ok(TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN),
        _ => Err(GlError::InvalidEnum),
    }
}

/// Se puede dibujar en un formato interno de color.
pub fn color_renderable(internal: u32, storage: Storage, exts: &Exts) -> bool {
    match formats2::sized(internal) {
        Some(s) => s.class != Class::Depth && (s.render == Render::Yes || (s.render == Render::Float && exts.color_buffer_float2)),
        None => matches!(internal, RGBA | RGB) && storage == Storage::Rgba8,
    }
}

/// Clase de los valores de un almacenamiento (para `clearBuffer*` y `blitFramebuffer`).
pub fn storage_class(st: Storage) -> Class {
    if st.is_depth() {
        Class::Depth
    } else if st.is_signed_integer() {
        Class::Int
    } else if st.is_integer() {
        Class::Uint
    } else if matches!(
        st,
        Storage::Rgba16F | Storage::Rgba32F | Storage::R16F | Storage::Rg16F | Storage::R32F | Storage::Rg32F | Storage::R11G11B10F | Storage::Rgb9E5
    ) {
        Class::Float
    } else {
        Class::Norm
    }
}

fn attachment_samples(a: &Attachment) -> u32 {
    match a {
        Attachment::Renderbuffer(r) => r.borrow().samples,
        Attachment::Texture { .. } => 0,
    }
}

fn same_image(a: &Attachment, b: &Attachment) -> bool {
    match (a, b) {
        (Attachment::Renderbuffer(x), Attachment::Renderbuffer(y)) => Rc::ptr_eq(x, y),
        (Attachment::Texture { tex: x, target: tx, level: lx, layer: ax }, Attachment::Texture { tex: y, target: ty, level: ly, layer: ay }) => {
            Rc::ptr_eq(x, y) && tx == ty && lx == ly && ax == ay
        }
        _ => false,
    }
}

/// Completitud de un framebuffer con las reglas de WebGL 2.
/// ES 3.0 4.4.4: el nivel adjunto de una textura no inmutable tiene que estar en
/// `[level_base, q]` y, si no es la base, la textura tiene que ser completa en mipmaps.
fn level_attachable(t: &TextureObj, level: u32, face: usize) -> bool {
    if t.immutable.is_some() {
        return true;
    }
    let base = t.base_level;
    let Some(b) = t.levels.get(base as usize).and_then(|l| l[face]) else { return level == base };
    let three = t.target == Some(TEXTURE_3D);
    let side = b.w.max(b.h).max(if three { b.d } else { 1 }).max(1);
    let q = (31 - side.leading_zeros() + base).min(t.max_level);
    if level < base || level > q {
        return false;
    }
    if level == base {
        return true;
    }
    let (mut w, mut h, mut d) = (b.w, b.h, b.d);
    for lv in base..=q {
        let ok = t.levels.get(lv as usize).and_then(|l| l[face]).is_some_and(|x| x.w == w && x.h == h && x.d == d && x.internal == b.internal);
        if !ok {
            return false;
        }
        w = (w / 2).max(1);
        h = (h / 2).max(1);
        if three {
            d = (d / 2).max(1);
        }
    }
    true
}

pub fn framebuffer_status_v2(fb: &FramebufferObj, exts: &Exts) -> u32 {
    let mut size: Option<(u32, u32)> = None;
    let mut samples: Option<u32> = None;
    let mut any = false;
    for (i, a) in fb.att.iter().enumerate() {
        let Some(a) = a else { continue };
        let Some((w, h, st, fmt)) = a.info() else { return FRAMEBUFFER_INCOMPLETE_ATTACHMENT };
        if w == 0 || h == 0 {
            return FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
        }
        if let Attachment::Texture { tex, level, layer, target } = a {
            let t = tex.borrow();
            let face = face_index(*target);
            let d = t.levels.get(*level as usize).and_then(|l| l[face]).map_or(0, |l| l.d);
            if *layer >= d || !level_attachable(&t, *level, face) {
                return FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
            }
        }
        let ok = match i {
            ATT_DEPTH => st.is_depth(),
            ATT_STENCIL => st.has_stencil(),
            ATT_DEPTH_STENCIL => st.is_depth() && st.has_stencil(),
            _ => {
                color_renderable(fmt, st, exts)
                    || matches!(a, Attachment::Renderbuffer(r) if !r.borrow().storage.is_depth() && color_renderable(r.borrow().internal, st, exts))
            }
        };
        if !ok {
            return FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
        }
        match size {
            None => size = Some((w, h)),
            Some(s) if s != (w, h) => return FRAMEBUFFER_INCOMPLETE_DIMENSIONS,
            _ => {}
        }
        let n = attachment_samples(a);
        match samples {
            None => samples = Some(n),
            Some(s) if s != n => return FRAMEBUFFER_INCOMPLETE_MULTISAMPLE,
            _ => {}
        }
        any = true;
    }
    if !any {
        return FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT;
    }
    // Direct3D tiene una sola vista de profundidad y plantilla: si van separadas, la misma imagen.
    if let (Some(d), Some(s)) = (&fb.att[ATT_DEPTH], &fb.att[ATT_STENCIL])
        && !same_image(d, s)
    {
        return FRAMEBUFFER_UNSUPPORTED;
    }
    if fb.att[ATT_DEPTH_STENCIL].is_some() && (fb.att[ATT_DEPTH].is_some() || fb.att[ATT_STENCIL].is_some()) {
        return FRAMEBUFFER_UNSUPPORTED;
    }
    FRAMEBUFFER_COMPLETE
}

impl State {
    /// Almacenamiento de un formato de `renderbufferStorage`.
    pub(crate) fn rb_storage(&self, internal: u32) -> R<Storage> {
        if !self.exts.webgl2 {
            return formats::renderbuffer_storage(internal, &self.exts).ok_or(GlError::InvalidEnum);
        }
        match internal {
            STENCIL_INDEX8 | DEPTH_STENCIL => return Ok(Storage::Depth24Stencil8),
            DEPTH_COMPONENT16 => return Ok(Storage::Depth16),
            _ => {}
        }
        let s = formats2::sized(internal).ok_or(GlError::InvalidEnum)?;
        let ok = s.class == Class::Depth || s.render == Render::Yes || (s.render == Render::Float && self.exts.color_buffer_float2);
        check(ok, GlError::InvalidEnum)?;
        Ok(s.storage)
    }

    /// Almacenamiento de un formato de renderbuffer (`getInternalformatParameter`).
    pub fn renderbuffer_format(&self, internal: u32) -> R<Storage> {
        self.rb_storage(internal)
    }

    /// Framebuffer de un destino (`FRAMEBUFFER`, y en WebGL 2 `DRAW_`/`READ_FRAMEBUFFER`).
    pub(crate) fn fb_for(&self, target: u32) -> R<Option<Shared<FramebufferObj>>> {
        match target {
            FRAMEBUFFER => Ok(self.framebuffer.clone()),
            DRAW_FRAMEBUFFER if self.exts.webgl2 => Ok(self.framebuffer.clone()),
            READ_FRAMEBUFFER if self.exts.webgl2 => Ok(self.read_framebuffer.clone()),
            _ => Err(GlError::InvalidEnum),
        }
    }

    /// Adjunto de color que se lee de un framebuffer (`readBuffer`).
    pub fn fb_read_index(&self, f: &FramebufferObj) -> Option<usize> {
        if f.read_buffer == NONE { None } else { Some((f.read_buffer - COLOR_ATTACHMENT0) as usize) }
    }

    /// Formato y tipo que admite `readPixels` del destino de lectura (WebGL 2).
    pub fn read_pixels_format(&self) -> Option<(u32, u32)> {
        let (st, _) = self.read_format()?;
        Some(match storage_class(st) {
            Class::Int => (RGBA_INTEGER, INT),
            Class::Uint => (RGBA_INTEGER, UNSIGNED_INT),
            Class::Float => (RGBA, FLOAT),
            _ if st == Storage::Rgb10A2 => (RGBA, UNSIGNED_INT_2_10_10_10_REV),
            _ => (RGBA, UNSIGNED_BYTE),
        })
    }

    pub(crate) fn check_read_pixels_v2(&self, format: u32, ty: u32) -> R<()> {
        let known_format = matches!(format, RGBA | RGB | ALPHA | RED | RG | RGBA_INTEGER | RGB_INTEGER | RED_INTEGER | RG_INTEGER);
        check(known_format && formats2::known_type(ty) && ty != UNSIGNED_INT_24_8 && ty != FLOAT_32_UNSIGNED_INT_24_8_REV, GlError::InvalidEnum)?;
        let canon = self.read_pixels_format().ok_or(GlError::InvalidOperation)?;
        let st = self.read_format().map(|x| x.0);
        let ok = (format, ty) == canon || (st == Some(Storage::Rgb10A2) && (format, ty) == (RGBA, UNSIGNED_BYTE));
        check(ok, GlError::InvalidOperation)
    }

    /// Buffer de un destino de WebGL 2 (o de los de WebGL 1).
    pub fn bound_buffer_v2(&self, target: u32) -> R<Shared<BufferObj>> {
        match target {
            ARRAY_BUFFER => self.array_buffer.clone().ok_or(GlError::InvalidOperation),
            ELEMENT_ARRAY_BUFFER => self.current_vao().borrow().element.clone().ok_or(GlError::InvalidOperation),
            t if generic_buffer_target(t) => self.v2.bound.get(&t).cloned().ok_or(GlError::InvalidOperation),
            _ => Err(GlError::InvalidEnum),
        }
    }

    /// `bindBuffer` de WebGL 2: un buffer de indices no puede ir a otros destinos ni al reves
    /// (los de copia admiten los dos).
    pub(crate) fn bind_buffer_v2(&mut self, target: u32, id: u32) -> R<()> {
        let kind = match target {
            ARRAY_BUFFER => Some(BufKind::Array),
            ELEMENT_ARRAY_BUFFER => Some(BufKind::Element),
            COPY_READ_BUFFER | COPY_WRITE_BUFFER => None,
            t if generic_buffer_target(t) => Some(BufKind::Array),
            _ => return Err(GlError::InvalidEnum),
        };
        let b = if id == 0 { None } else { Some(self.buffers.get(&id).cloned().ok_or(GlError::InvalidOperation)?) };
        if let (Some(b), Some(kind)) = (&b, kind) {
            let mut bb = b.borrow_mut();
            check(bb.kind.is_none_or(|k| k == kind), GlError::InvalidOperation)?;
            if bb.kind.is_none() && kind == BufKind::Array {
                bb.shadow = Vec::new();
            }
            bb.kind = Some(kind);
        }
        match target {
            ARRAY_BUFFER => self.array_buffer = b,
            ELEMENT_ARRAY_BUFFER => self.current_vao().borrow_mut().element = b,
            t => {
                match b {
                    Some(b) => self.v2.bound.insert(t, b),
                    None => self.v2.bound.remove(&t),
                };
            }
        }
        Ok(())
    }

    /// Quita un buffer borrado de los enlaces de WebGL 2.
    pub(crate) fn unbind_buffer_v2(&mut self, b: &Shared<BufferObj>) {
        self.v2.bound.retain(|_, x| !Rc::ptr_eq(x, b));
        let tf = self.v2.tf.clone();
        let mut tf = tf.borrow_mut();
        for s in self.v2.uniform_bindings.iter_mut().chain(tf.bindings.iter_mut()) {
            if s.as_ref().is_some_and(|x| Rc::ptr_eq(&x.buffer, b)) {
                *s = None;
            }
        }
    }

    fn check_dims_v2(&self, target: u32, level: i32, w: i32, h: i32, d: i32) -> R<(u32, u32, u32, u32)> {
        let (max_wh, max_d) = match target {
            TEXTURE_3D => (caps::MAX_3D_TEXTURE_SIZE, caps::MAX_3D_TEXTURE_SIZE),
            TEXTURE_2D_ARRAY => (caps::MAX_TEXTURE_SIZE, caps::MAX_ARRAY_TEXTURE_LAYERS),
            TEXTURE_2D => (caps::MAX_TEXTURE_SIZE, 1),
            _ => (caps::MAX_CUBE_MAP_TEXTURE_SIZE, 1),
        };
        check(level >= 0 && level as u32 <= max_level(max_wh), GlError::InvalidValue)?;
        check(w >= 0 && h >= 0 && d >= 0, GlError::InvalidValue)?;
        let lim = max_wh >> level;
        let dlim = if target == TEXTURE_3D { max_d >> level } else { max_d };
        check(w as u32 <= lim && h as u32 <= lim && d as u32 <= dlim, GlError::InvalidValue)?;
        if !matches!(target, TEXTURE_2D | TEXTURE_3D | TEXTURE_2D_ARRAY) {
            check(w == h, GlError::InvalidValue)?;
        }
        Ok((w as u32, h as u32, d as u32, level as u32))
    }

    /// Textura de un destino de imagen (`TEXTURE_2D`, caras del cubo, 3D, matriz).
    fn tex_for_target(&self, target: u32) -> R<Shared<TextureObj>> {
        match target {
            TEXTURE_2D | TEXTURE_3D | TEXTURE_2D_ARRAY => self.bound_tex(target),
            t if (TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z).contains(&t) => self.bound_tex(TEXTURE_CUBE_MAP),
            _ => Err(GlError::InvalidEnum),
        }
    }

    fn set_level(&mut self, t: &Shared<TextureObj>, face: usize, lv: u32, l: Option<Level>) -> R<()> {
        let old = t.borrow().levels.get(lv as usize).and_then(|x| x[face]).map_or(0, |x| x.bytes());
        let new = l.map_or(0, |x| x.bytes());
        self.charge(old, new)?;
        let mut tt = t.borrow_mut();
        tt.bytes = tt.bytes - old.min(tt.bytes) + new;
        if let Some(slot) = tt.levels.get_mut(lv as usize) {
            slot[face] = l;
        }
        tt.version += 1;
        Ok(())
    }

    /// `texImage2D`/`texImage3D` de WebGL 2. `data`: longitud de los datos, si hay.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn tex_image_v2(&mut self, target: u32, level: i32, internal: u32, w: i32, h: i32, d: i32, format: u32, ty: u32, data: Option<usize>) -> R<()> {
        let t = self.tex_for_target(target)?;
        let (w, h, d, lv) = self.check_dims_v2(target, level, w, h, d)?;
        let s = formats2::check_v2(internal, format, ty)?;
        check(t.borrow().immutable.is_none(), GlError::InvalidOperation)?;
        if s.class == Class::Depth {
            check(target != TEXTURE_3D, GlError::InvalidOperation)?;
        }
        if let Some(n) = data {
            check(Some(n) == formats2::image_bytes(format, ty, w as u64 * h as u64 * d as u64), GlError::InvalidValue)?;
        }
        let l = Level { w, h, d, format, ty, internal, storage: s.storage };
        self.set_level(&t, face_index(target), lv, Some(l))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn tex_sub_image_v2(
        &mut self,
        target: u32,
        level: i32,
        x: i32,
        y: i32,
        z: i32,
        w: i32,
        h: i32,
        d: i32,
        format: u32,
        ty: u32,
        n: usize,
    ) -> R<()> {
        let t = self.tex_for_target(target)?;
        check(level >= 0 && x >= 0 && y >= 0 && z >= 0 && w >= 0 && h >= 0 && d >= 0, GlError::InvalidValue)?;
        check(formats2::known_format(format) && formats2::known_type(ty), GlError::InvalidEnum)?;
        let l = t.borrow().levels.get(level as usize).and_then(|l| l[face_index(target)]).ok_or(GlError::InvalidOperation)?;
        check(x as u64 + w as u64 <= l.w as u64 && y as u64 + h as u64 <= l.h as u64 && z as u64 + d as u64 <= l.d as u64, GlError::InvalidValue)?;
        let ok = if formats2::sized(l.internal).is_some() { formats2::check_v2(l.internal, format, ty).is_ok() } else { l.format == format && l.ty == ty };
        check(ok, GlError::InvalidOperation)?;
        check(Some(n) == formats2::image_bytes(format, ty, w as u64 * h as u64 * d as u64), GlError::InvalidValue)?;
        t.borrow_mut().version += 1;
        Ok(())
    }

    fn sampler_param(s: &mut SamplerObj, pname: u32, f: f32, i: Option<i32>) -> R<()> {
        let v = i.map(|x| x as u32).unwrap_or(f as u32);
        match pname {
            TEXTURE_MIN_FILTER => {
                check(
                    matches!(v, NEAREST | LINEAR | NEAREST_MIPMAP_NEAREST | LINEAR_MIPMAP_NEAREST | NEAREST_MIPMAP_LINEAR | LINEAR_MIPMAP_LINEAR),
                    GlError::InvalidEnum,
                )?;
                s.min_filter = v;
            }
            TEXTURE_MAG_FILTER => {
                check(matches!(v, NEAREST | LINEAR), GlError::InvalidEnum)?;
                s.mag_filter = v;
            }
            TEXTURE_WRAP_S | TEXTURE_WRAP_T | TEXTURE_WRAP_R => {
                check(matches!(v, REPEAT | CLAMP_TO_EDGE | MIRRORED_REPEAT), GlError::InvalidEnum)?;
                *match pname {
                    TEXTURE_WRAP_S => &mut s.wrap_s,
                    TEXTURE_WRAP_T => &mut s.wrap_t,
                    _ => &mut s.wrap_r,
                } = v;
            }
            TEXTURE_MIN_LOD => s.min_lod = i.map_or(f, |x| x as f32),
            TEXTURE_MAX_LOD => s.max_lod = i.map_or(f, |x| x as f32),
            TEXTURE_COMPARE_MODE => {
                check(matches!(v, NONE | COMPARE_REF_TO_TEXTURE), GlError::InvalidEnum)?;
                s.compare_mode = v;
            }
            TEXTURE_COMPARE_FUNC => {
                check((NEVER..=ALWAYS).contains(&v), GlError::InvalidEnum)?;
                s.compare_func = v;
            }
            _ => return Err(GlError::InvalidEnum),
        }
        s.version += 1;
        Ok(())
    }

    /// Parametros de textura que anade WebGL 2. `None` si no es uno de ellos.
    pub(crate) fn tex_parameter_v2(&self, tt: &mut TextureObj, pname: u32, f: f32, i: Option<i32>) -> Option<R<()>> {
        if !self.exts.webgl2 {
            return None;
        }
        let v = i.map(|x| x as u32).unwrap_or(f as u32);
        let r = match pname {
            TEXTURE_WRAP_R => check(matches!(v, REPEAT | CLAMP_TO_EDGE | MIRRORED_REPEAT), GlError::InvalidEnum).map(|_| tt.wrap_r = v),
            TEXTURE_MIN_LOD => {
                tt.min_lod = i.map_or(f, |x| x as f32);
                Ok(())
            }
            TEXTURE_MAX_LOD => {
                tt.max_lod = i.map_or(f, |x| x as f32);
                Ok(())
            }
            TEXTURE_BASE_LEVEL | TEXTURE_MAX_LEVEL => {
                let n = i.map_or(f.round() as i64, |x| x as i64);
                check(n >= 0, GlError::InvalidValue).map(|_| {
                    let n = n.min(1000) as u32;
                    if pname == TEXTURE_BASE_LEVEL {
                        tt.base_level = n;
                    } else {
                        tt.max_level = n;
                    }
                })
            }
            TEXTURE_COMPARE_MODE => check(matches!(v, NONE | COMPARE_REF_TO_TEXTURE), GlError::InvalidEnum).map(|_| tt.compare_mode = v),
            TEXTURE_COMPARE_FUNC => check((NEVER..=ALWAYS).contains(&v), GlError::InvalidEnum).map(|_| tt.compare_func = v),
            _ => return None,
        };
        if r.is_ok() {
            tt.version += 1;
        }
        Some(r)
    }

    /// Comprobaciones de dibujo de WebGL 2: bloques de uniformes con buffer y atributos del tipo
    /// que pide el sombreador.
    pub(crate) fn check_draw_v2(&self, lp: &LinkedProgram) -> R<()> {
        // Muestreadores contra el tipo de la textura enlazada (WebGL 2: si no casan, error).
        for (leaf, u) in lp.prog.uniforms.iter().enumerate() {
            let Kind::Sampler(s) = u.var.ty.kind else { continue };
            if u.slot_vs.is_none() && u.slot_fs.is_none() {
                continue;
            }
            let slot = dim_slot(s.dim);
            for unit in lp.samplers.get(leaf).into_iter().flatten() {
                let Some(t) = self.units.get(*unit as usize).and_then(|x| x[slot].clone()) else { continue };
                let t = t.borrow();
                let Some(b) = t.levels.get(t.base_level as usize).and_then(|l| l[0]) else { continue };
                let cmode = match self.v2.unit_samplers.get(*unit as usize).cloned().flatten() {
                    Some(so) => so.borrow().compare_mode,
                    None => t.compare_mode,
                };
                let class = storage_class(b.storage);
                let ok = match (s.scalar, s.shadow) {
                    (Scalar::Int, _) => class == Class::Int,
                    (Scalar::Uint, _) => class == Class::Uint,
                    (_, true) => class == Class::Depth && cmode == COMPARE_REF_TO_TEXTURE,
                    (_, false) => !matches!(class, Class::Int | Class::Uint) && !(class == Class::Depth && cmode == COMPARE_REF_TO_TEXTURE),
                };
                check(ok, GlError::InvalidOperation)?;
            }
        }
        for (k, b) in lp.prog.blocks.iter().enumerate() {
            let binding = *lp.block_bindings.get(k).unwrap_or(&0) as usize;
            let ib = self.v2.uniform_bindings.get(binding).and_then(|x| x.as_ref()).ok_or(GlError::InvalidOperation)?;
            check(ib.available() >= b.data_size as u64, GlError::InvalidOperation)?;
        }
        let vao = self.current_vao();
        let v = vao.borrow();
        for a in &lp.prog.attribs {
            let want = match a.var.ty.kind {
                Kind::Vec(s, _) => s,
                _ => Scalar::Float,
            };
            let span = match a.var.ty.kind {
                Kind::Mat(c, _) => c as u32,
                _ => 1,
            };
            for loc in a.location..a.location + span {
                let at = &v.attribs[loc as usize];
                let have = if at.enabled {
                    match (at.integer, at.ty) {
                        (false, _) => Scalar::Float,
                        (true, BYTE | SHORT | INT) => Scalar::Int,
                        (true, _) => Scalar::Uint,
                    }
                } else {
                    self.v2.generic_kind[loc as usize]
                };
                let want = if want == Scalar::Bool { Scalar::Float } else { want };
                check(have == want, GlError::InvalidOperation)?;
            }
        }
        Ok(())
    }

    /// Ordenes de WebGL 2.
    pub(crate) fn apply_v2(&mut self, c: &Cmd2) -> R<Option<DrawInfo>> {
        use Cmd2::*;
        check(self.exts.webgl2, GlError::InvalidOperation)?;
        match c {
            TexImage3D { target, level, internal, width, height, depth, format, ty, data } => {
                check(matches!(*target, TEXTURE_3D | TEXTURE_2D_ARRAY), GlError::InvalidEnum)?;
                self.tex_image_v2(*target, *level, *internal, *width, *height, *depth, *format, *ty, data.as_ref().map(|d| d.len()))?;
            }
            TexSubImage3D { target, level, x, y, z, width, height, depth, format, ty, data } => {
                check(matches!(*target, TEXTURE_3D | TEXTURE_2D_ARRAY), GlError::InvalidEnum)?;
                self.tex_sub_image_v2(*target, *level, *x, *y, *z, *width, *height, *depth, *format, *ty, data.len())?;
            }
            TexStorage { target, levels, internal, width, height, depth } => {
                let three = matches!(*target, TEXTURE_3D | TEXTURE_2D_ARRAY);
                check(matches!(*target, TEXTURE_2D | TEXTURE_CUBE_MAP) || three, GlError::InvalidEnum)?;
                let t = self.bound_tex(*target)?;
                let s = *formats2::sized(*internal).ok_or(GlError::InvalidEnum)?;
                check(*levels >= 1 && *width >= 1 && *height >= 1 && *depth >= 1, GlError::InvalidValue)?;
                check(three || *depth == 1, GlError::InvalidValue)?;
                check(t.borrow().immutable.is_none(), GlError::InvalidOperation)?;
                let (w, h, d) = (*width as u32, *height as u32, *depth as u32);
                let side = if *target == TEXTURE_3D { w.max(h).max(d) } else { w.max(h) };
                check(*levels as u32 <= max_level(side) + 1, GlError::InvalidOperation)?;
                self.check_dims_v2(if *target == TEXTURE_CUBE_MAP { TEXTURE_CUBE_MAP_POSITIVE_X } else { *target }, 0, *width, *height, *depth)?;
                if s.class == Class::Depth {
                    check(*target != TEXTURE_3D, GlError::InvalidOperation)?;
                }
                let faces = if *target == TEXTURE_CUBE_MAP { 6 } else { 1 };
                let mut total = 0u64;
                for lv in 0..*levels as u32 {
                    let (lw, lh) = ((w >> lv).max(1), (h >> lv).max(1));
                    let ld = if *target == TEXTURE_3D { (d >> lv).max(1) } else { d };
                    total += s.storage.bytes() as u64 * lw as u64 * lh as u64 * ld as u64 * faces as u64;
                }
                let old = t.borrow().bytes;
                self.charge(old, total)?;
                let mut tt = t.borrow_mut();
                for (lv, slot) in tt.levels.iter_mut().enumerate() {
                    let lv = lv as u32;
                    for f in slot.iter_mut() {
                        *f = None;
                    }
                    if lv < *levels as u32 {
                        let (lw, lh) = ((w >> lv).max(1), (h >> lv).max(1));
                        let ld = if *target == TEXTURE_3D { (d >> lv).max(1) } else { d };
                        for f in slot.iter_mut().take(faces) {
                            *f = Some(Level { w: lw, h: lh, d: ld, format: s.format, ty: s.types[0], internal: *internal, storage: s.storage });
                        }
                    }
                }
                tt.immutable = Some(*levels as u32);
                tt.bytes = total;
                tt.version += 1;
            }
            CopyTexSubImage3D { target, level, xoff, yoff, zoff, x: _, y: _, width, height } => {
                check(matches!(*target, TEXTURE_3D | TEXTURE_2D_ARRAY), GlError::InvalidEnum)?;
                let t = self.bound_tex(*target)?;
                check(*level >= 0 && *xoff >= 0 && *yoff >= 0 && *zoff >= 0 && *width >= 0 && *height >= 0, GlError::InvalidValue)?;
                let l = t.borrow().levels.get(*level as usize).and_then(|l| l[0]).ok_or(GlError::InvalidOperation)?;
                check(
                    *xoff as u64 + *width as u64 <= l.w as u64 && *yoff as u64 + *height as u64 <= l.h as u64 && (*zoff as u32) < l.d,
                    GlError::InvalidValue,
                )?;
                check(self.read_fb_status() == FRAMEBUFFER_COMPLETE, GlError::InvalidFramebufferOperation)?;
                let (st, _) = self.read_format().ok_or(GlError::InvalidOperation)?;
                check(storage_class(st) == storage_class(l.storage) && !st.is_depth(), GlError::InvalidOperation)?;
                t.borrow_mut().version += 1;
            }
            CreateSampler(id) => {
                State::new_id(&self.v2.samplers, *id)?;
                let track = self.track();
                self.v2.samplers.insert(
                    *id,
                    shared(SamplerObj {
                        track,
                        min_filter: NEAREST_MIPMAP_LINEAR,
                        mag_filter: LINEAR,
                        wrap_s: REPEAT,
                        wrap_t: REPEAT,
                        wrap_r: REPEAT,
                        min_lod: -1000.0,
                        max_lod: 1000.0,
                        compare_mode: NONE,
                        compare_func: LEQUAL,
                        version: 0,
                    }),
                );
            }
            DeleteSampler(id) => {
                let s = self.v2.samplers.remove(id).ok_or(GlError::InvalidOperation)?;
                for u in self.v2.unit_samplers.iter_mut() {
                    if u.as_ref().is_some_and(|x| Rc::ptr_eq(x, &s)) {
                        *u = None;
                    }
                }
            }
            BindSampler(unit, id) => {
                check(*unit < caps::MAX_COMBINED_TEXTURE_IMAGE_UNITS, GlError::InvalidValue)?;
                let s = if *id == 0 { None } else { Some(self.v2.samplers.get(id).cloned().ok_or(GlError::InvalidOperation)?) };
                self.v2.unit_samplers[*unit as usize] = s;
            }
            SamplerParameterI { sampler, pname, value } => {
                let s = self.v2.samplers.get(sampler).cloned().ok_or(GlError::InvalidOperation)?;
                State::sampler_param(&mut s.borrow_mut(), *pname, *value as f32, Some(*value))?;
            }
            SamplerParameterF { sampler, pname, value } => {
                let s = self.v2.samplers.get(sampler).cloned().ok_or(GlError::InvalidOperation)?;
                check(!value.is_nan(), GlError::InvalidValue)?;
                State::sampler_param(&mut s.borrow_mut(), *pname, *value, None)?;
            }
            BindBufferRange { target, index, buffer, offset, size } => {
                let max = match *target {
                    UNIFORM_BUFFER => caps::MAX_UNIFORM_BUFFER_BINDINGS,
                    TRANSFORM_FEEDBACK_BUFFER => MAX_TRANSFORM_FEEDBACK_BINDINGS,
                    _ => return Err(GlError::InvalidEnum),
                };
                check(*index < max, GlError::InvalidValue)?;
                // Los enlaces de un objeto activo (aunque este en pausa) no cambian.
                check(*target != TRANSFORM_FEEDBACK_BUFFER || !self.v2.tf.borrow().active, GlError::InvalidOperation)?;
                let range = *size >= 0;
                if range && *buffer != 0 {
                    check(*offset >= 0 && *size > 0, GlError::InvalidValue)?;
                    if *target == UNIFORM_BUFFER {
                        check((*offset as u64).is_multiple_of(UNIFORM_BUFFER_OFFSET_ALIGNMENT as u64), GlError::InvalidValue)?;
                    } else {
                        check(*offset % 4 == 0 && *size % 4 == 0, GlError::InvalidValue)?;
                    }
                }
                // Tambien enlaza el destino generico.
                self.bind_buffer_v2(*target, *buffer)?;
                let b = self.v2.bound.get(target).cloned();
                let entry = b.map(|buffer| IndexedBinding {
                    buffer,
                    offset: if range { *offset as u64 } else { 0 },
                    size: if range { Some(*size as u64) } else { None },
                });
                if *target == UNIFORM_BUFFER {
                    self.v2.uniform_bindings[*index as usize] = entry;
                } else {
                    self.v2.tf.borrow_mut().bindings[*index as usize] = entry;
                }
            }
            UniformBlockBinding { program, block, binding } => {
                let p = self.programs.get(program).cloned().ok_or(GlError::InvalidOperation)?;
                let l = p.borrow().linked.clone().ok_or(GlError::InvalidOperation)?;
                let mut lp = l.borrow_mut();
                check((*block as usize) < lp.block_bindings.len(), GlError::InvalidValue)?;
                check(*binding < caps::MAX_UNIFORM_BUFFER_BINDINGS, GlError::InvalidValue)?;
                lp.block_bindings[*block as usize] = *binding;
                lp.version += 1;
            }
            CopyBufferSubData { read, write, read_offset, write_offset, size } => {
                let r = self.bound_buffer_v2(*read)?;
                let w = self.bound_buffer_v2(*write)?;
                check(*read_offset >= 0 && *write_offset >= 0 && *size >= 0, GlError::InvalidValue)?;
                let (ro, wo, n) = (*read_offset as u64, *write_offset as u64, *size as u64);
                check(ro + n <= r.borrow().size as u64 && wo + n <= w.borrow().size as u64, GlError::InvalidValue)?;
                if Rc::ptr_eq(&r, &w) {
                    check(ro + n <= wo || wo + n <= ro, GlError::InvalidValue)?;
                }
                check(!self.tf_conflict(&r) && !self.tf_conflict(&w), GlError::InvalidOperation)?;
                let (rk, wk) = (r.borrow().kind, w.borrow().kind);
                check((rk == Some(BufKind::Element)) == (wk == Some(BufKind::Element)), GlError::InvalidOperation)?;
                if n > 0 && wk != Some(BufKind::Array) {
                    let src: Vec<u8> = r.borrow().shadow.get(ro as usize..(ro + n) as usize).map(|s| s.to_vec()).unwrap_or_else(|| vec![0; n as usize]);
                    let mut wb = w.borrow_mut();
                    if let Some(dst) = wb.shadow.get_mut(wo as usize..(wo + n) as usize) {
                        dst.copy_from_slice(&src);
                    }
                    wb.max_cache.clear();
                }
            }
            VertexAttribIPointer { index, size, ty, stride, offset } => {
                check(*index < caps::MAX_VERTEX_ATTRIBS, GlError::InvalidValue)?;
                check((1..=4).contains(size), GlError::InvalidValue)?;
                check(matches!(*ty, BYTE | UNSIGNED_BYTE | SHORT | UNSIGNED_SHORT | INT | UNSIGNED_INT), GlError::InvalidEnum)?;
                check((0..=255).contains(stride) && *offset >= 0 && *offset <= u32::MAX as i64, GlError::InvalidValue)?;
                let tb = type_bytes(*ty) as i64;
                check(*offset % tb == 0 && *stride as i64 % tb == 0, GlError::InvalidOperation)?;
                check(self.array_buffer.is_some() || *offset == 0, GlError::InvalidOperation)?;
                let vao = self.current_vao();
                let mut v = vao.borrow_mut();
                let a = &mut v.attribs[*index as usize];
                a.size = *size as u8;
                a.ty = *ty;
                a.normalized = false;
                a.stride = *stride as u32;
                a.offset = *offset as u32;
                a.buffer = self.array_buffer.clone();
                a.integer = true;
            }
            VertexAttribI { index, v, signed } => {
                check(*index < caps::MAX_VERTEX_ATTRIBS, GlError::InvalidValue)?;
                self.generic[*index as usize] = v.map(f32::from_bits);
                self.v2.generic_kind[*index as usize] = if *signed { Scalar::Int } else { Scalar::Uint };
            }
            ClearBuffer { buffer, drawbuffer, kind, v: _ } => {
                let want = match (*buffer, *kind) {
                    (COLOR, 0..=2) => None,
                    (DEPTH, 0) | (STENCIL, 1) | (DEPTH_STENCIL, 3) => Some(()),
                    (COLOR | DEPTH | STENCIL | DEPTH_STENCIL, _) => return Err(GlError::InvalidEnum),
                    _ => return Err(GlError::InvalidEnum),
                };
                if want.is_some() {
                    check(*drawbuffer == 0, GlError::InvalidValue)?;
                } else {
                    check(*drawbuffer >= 0 && (*drawbuffer as u32) < caps::MAX_DRAW_BUFFERS, GlError::InvalidValue)?;
                }
                check(self.fb_status() == FRAMEBUFFER_COMPLETE, GlError::InvalidFramebufferOperation)?;
                if *buffer == COLOR
                    && let Some(fb) = &self.framebuffer
                {
                    let f = fb.borrow();
                    let i = *drawbuffer as usize;
                    if f.draw_buffers[i] != NONE
                        && let Some((_, _, st, _)) = f.att[(f.draw_buffers[i] - COLOR_ATTACHMENT0) as usize].as_ref().and_then(|a| a.info())
                    {
                        let ok = match storage_class(st) {
                            Class::Int => *kind == 1,
                            Class::Uint => *kind == 2,
                            _ => *kind == 0,
                        };
                        check(ok, GlError::InvalidOperation)?;
                    }
                } else if *buffer == COLOR {
                    check(*kind == 0, GlError::InvalidOperation)?;
                }
            }
            BlitFramebuffer { src, dst, mask, filter } => {
                check(mask & !(COLOR_BUFFER_BIT | DEPTH_BUFFER_BIT | STENCIL_BUFFER_BIT) == 0, GlError::InvalidValue)?;
                check(matches!(*filter, NEAREST | LINEAR), GlError::InvalidEnum)?;
                // Anchos y altos que no caben en 32 bits con signo.
                let fits = |a: i32, b: i32| (b as i64 - a as i64).abs() <= i32::MAX as i64;
                check(fits(src[0], src[2]) && fits(src[1], src[3]) && fits(dst[0], dst[2]) && fits(dst[1], dst[3]), GlError::InvalidValue)?;
                check(*filter == NEAREST || mask & (DEPTH_BUFFER_BIT | STENCIL_BUFFER_BIT) == 0, GlError::InvalidOperation)?;
                check(self.fb_status() == FRAMEBUFFER_COMPLETE && self.read_fb_status() == FRAMEBUFFER_COMPLETE, GlError::InvalidFramebufferOperation)?;
                self.check_blit_images(*src, *dst, *mask)?;
                if mask & COLOR_BUFFER_BIT != 0
                    && let Some((rs, _)) = self.read_format()
                {
                    let rc = storage_class(rs);
                    check(*filter == NEAREST || !matches!(rc, Class::Int | Class::Uint), GlError::InvalidOperation)?;
                    if let Some(fb) = &self.framebuffer {
                        let f = fb.borrow();
                        for db in f.draw_buffers.iter().filter(|d| **d != NONE) {
                            if let Some((_, _, st, _)) = f.att[(*db - COLOR_ATTACHMENT0) as usize].as_ref().and_then(|a| a.info()) {
                                let dc = storage_class(st);
                                let ints = |c: Class| matches!(c, Class::Int | Class::Uint);
                                check(ints(rc) == ints(dc) && (!ints(rc) || rc == dc), GlError::InvalidOperation)?;
                            }
                        }
                    }
                }
            }
            RenderbufferStorageMultisample { target, samples, internal, width, height } => {
                check(*target == RENDERBUFFER, GlError::InvalidEnum)?;
                let st = self.rb_storage(*internal)?;
                check(*samples >= 0 && *width >= 0 && *height >= 0, GlError::InvalidValue)?;
                check(*width as u32 <= caps::MAX_RENDERBUFFER_SIZE && *height as u32 <= caps::MAX_RENDERBUFFER_SIZE, GlError::InvalidValue)?;
                check(*samples as u32 <= caps::MAX_SAMPLES, GlError::InvalidOperation)?;
                check(*samples == 0 || !st.is_integer(), GlError::InvalidOperation)?;
                let r = self.renderbuffer.clone().ok_or(GlError::InvalidOperation)?;
                // Direct3D admite 1, 2, 4 y 8 muestras: se redondea hacia arriba.
                let n = match *samples as u32 {
                    0 => 0,
                    1 | 2 => 2,
                    _ => 4,
                };
                let new = st.bytes() as u64 * *width as u64 * *height as u64 * n.max(1) as u64;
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
                rr.samples = n;
                rr.version += 1;
            }
            FramebufferTextureLayer { target, attachment, tex, level, layer } => {
                let fb = self.fb_for(*target)?;
                let slot = self.attachment_slot(*attachment)?;
                let fb = fb.ok_or(GlError::InvalidOperation)?;
                let a = if *tex == 0 {
                    None
                } else {
                    let t = self.textures.get(tex).cloned().ok_or(GlError::InvalidOperation)?;
                    let tt = t.borrow().target.ok_or(GlError::InvalidOperation)?;
                    check(matches!(tt, TEXTURE_3D | TEXTURE_2D_ARRAY), GlError::InvalidOperation)?;
                    let (max, layers) = if tt == TEXTURE_3D {
                        (caps::MAX_3D_TEXTURE_SIZE, caps::MAX_3D_TEXTURE_SIZE)
                    } else {
                        (caps::MAX_TEXTURE_SIZE, caps::MAX_ARRAY_TEXTURE_LAYERS)
                    };
                    check(*level >= 0 && *level as u32 <= max_level(max) && *layer >= 0 && (*layer as u32) < layers, GlError::InvalidValue)?;
                    Some(Attachment::Texture { tex: t, target: tt, level: *level as u32, layer: *layer as u32 })
                };
                set_attachment_v2(&mut fb.borrow_mut(), slot, a);
            }
            ReadBuffer(src) => match &self.read_framebuffer {
                None => {
                    check(matches!(*src, BACK | NONE) || (*src >= COLOR_ATTACHMENT0 && *src < COLOR_ATTACHMENT0 + 16), GlError::InvalidEnum)?;
                    check(matches!(*src, BACK | NONE), GlError::InvalidOperation)?;
                    self.read_buffer = *src;
                }
                Some(fb) => {
                    check(*src == NONE || *src == BACK || (*src >= COLOR_ATTACHMENT0 && *src < COLOR_ATTACHMENT0 + 16), GlError::InvalidEnum)?;
                    check(*src == NONE || (*src >= COLOR_ATTACHMENT0 && *src < COLOR_ATTACHMENT0 + caps::MAX_COLOR_ATTACHMENTS), GlError::InvalidOperation)?;
                    fb.borrow_mut().read_buffer = *src;
                }
            },
            CreateQuery(id) => {
                State::new_id(&self.v2.queries, *id)?;
                let track = self.track();
                self.v2.queries.insert(*id, shared(QueryObj { track, target: None, active: false, any_drawn: false, prims: 0 }));
            }
            DeleteQuery(id) => {
                let q = self.v2.queries.remove(id).ok_or(GlError::InvalidOperation)?;
                self.v2.active_queries.retain(|_, x| !Rc::ptr_eq(x, &q));
            }
            BeginQuery(target, id) => {
                let slot = query_slot(*target)?;
                check(!self.v2.active_queries.contains_key(&slot), GlError::InvalidOperation)?;
                let q = self.v2.queries.get(id).cloned().ok_or(GlError::InvalidOperation)?;
                {
                    let mut qq = q.borrow_mut();
                    check(!qq.active && qq.target.is_none_or(|t| t == *target), GlError::InvalidOperation)?;
                    qq.target = Some(*target);
                    qq.active = true;
                    qq.any_drawn = false;
                    qq.prims = 0;
                }
                self.v2.active_queries.insert(slot, q);
            }
            EndQuery(target) => {
                let slot = query_slot(*target)?;
                let q = self.v2.active_queries.remove(&slot).ok_or(GlError::InvalidOperation)?;
                check(q.borrow().target == Some(*target), GlError::InvalidOperation)?;
                q.borrow_mut().active = false;
            }
            CreateTransformFeedback(id) => {
                State::new_id(&self.v2.tfs, *id)?;
                self.v2.tfs.insert(*id, shared(TfObj::new()));
            }
            DeleteTransformFeedback(id) => {
                let t = self.v2.tfs.get(id).cloned().ok_or(GlError::InvalidOperation)?;
                check(!t.borrow().active, GlError::InvalidOperation)?;
                self.v2.tfs.remove(id);
                if Rc::ptr_eq(&t, &self.v2.tf) {
                    self.v2.tf = self.v2.default_tf.clone();
                }
            }
            BindTransformFeedback(id) => {
                check(!self.v2.tf.borrow().capturing(), GlError::InvalidOperation)?;
                let t = if *id == 0 { self.v2.default_tf.clone() } else { self.v2.tfs.get(id).cloned().ok_or(GlError::InvalidOperation)? };
                self.v2.tf = t;
            }
            TransformFeedbackVaryings { program, names, separate } => {
                let p = self.programs.get(program).cloned().ok_or(GlError::InvalidOperation)?;
                check(!*separate || names.len() as u32 <= MAX_TRANSFORM_FEEDBACK_BINDINGS, GlError::InvalidValue)?;
                let mut pp = p.borrow_mut();
                pp.tf_names = names.clone();
                pp.tf_separate = *separate;
            }
            BeginTransformFeedback(mode) => {
                check(matches!(*mode, POINTS | LINES | TRIANGLES), GlError::InvalidEnum)?;
                let tf = self.v2.tf.clone();
                check(!tf.borrow().active, GlError::InvalidOperation)?;
                let p = self.program.clone().ok_or(GlError::InvalidOperation)?;
                let l = p.borrow().linked.clone().ok_or(GlError::InvalidOperation)?;
                let (n, separate) = {
                    let lp = l.borrow();
                    (lp.prog.tf.len(), lp.prog.tf_separate)
                };
                check(n > 0, GlError::InvalidOperation)?;
                let slots = if separate { n } else { 1 };
                let mut t = tf.borrow_mut();
                check(t.bindings.iter().take(slots).all(Option::is_some), GlError::InvalidOperation)?;
                // Un mismo buffer en dos enlaces (aunque no se usen): no se puede.
                let bound: Vec<&IndexedBinding> = t.bindings.iter().flatten().collect();
                for (i, a) in bound.iter().enumerate() {
                    check(!bound[i + 1..].iter().any(|b| Rc::ptr_eq(&a.buffer, &b.buffer)), GlError::InvalidOperation)?;
                }
                t.active = true;
                t.paused = false;
                t.mode = *mode;
                t.program = Some(p);
                t.linked = Some(l);
                t.written = [0; 4];
            }
            EndTransformFeedback => {
                let mut t = self.v2.tf.borrow_mut();
                check(t.active, GlError::InvalidOperation)?;
                t.active = false;
                t.paused = false;
                t.program = None;
                t.linked = None;
            }
            PauseTransformFeedback => {
                let mut t = self.v2.tf.borrow_mut();
                check(t.capturing(), GlError::InvalidOperation)?;
                t.paused = true;
            }
            ResumeTransformFeedback => {
                let mut t = self.v2.tf.borrow_mut();
                check(t.active && t.paused, GlError::InvalidOperation)?;
                let same = match (&self.program, &t.program) {
                    (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                    _ => false,
                };
                check(same, GlError::InvalidOperation)?;
                t.paused = false;
            }
        }
        Ok(None)
    }
}

/// Respuesta de `getFramebufferAttachmentParameter` (WebGL 2): numero, nada u objeto (por serie).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AttParam {
    Num(f64),
    Null,
    Texture(u64),
    Renderbuffer(u64),
}

impl State {
    /// `getFramebufferAttachmentParameter` de WebGL 2 (ES 3.0 6.1.13), con el lienzo
    /// (`BACK`, `DEPTH`, `STENCIL`) y `DEPTH_STENCIL_ATTACHMENT`.
    pub fn attachment_parameter(&self, target: u32, att: u32, pname: u32) -> R<AttParam> {
        let fb = match target {
            FRAMEBUFFER | DRAW_FRAMEBUFFER => self.framebuffer.clone(),
            READ_FRAMEBUFFER => self.read_framebuffer.clone(),
            _ => return Err(GlError::InvalidEnum),
        };
        let Some(fb) = fb else {
            // El lienzo: solo sus nombres.
            let bits: [u32; 6] = match att {
                BACK => [8, 8, 8, if self.attrs.alpha { 8 } else { 0 }, 0, 0],
                DEPTH if self.attrs.depth => [0, 0, 0, 0, 24, 0],
                STENCIL if self.attrs.stencil => [0, 0, 0, 0, 0, 8],
                DEPTH | STENCIL => {
                    return if pname == FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE { Ok(AttParam::Num(NONE as f64)) } else { Err(GlError::InvalidOperation) };
                }
                _ => return Err(GlError::InvalidEnum),
            };
            return Ok(AttParam::Num(match pname {
                FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE => FRAMEBUFFER_DEFAULT as f64,
                FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING => LINEAR as f64,
                FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE if att == BACK => UNSIGNED_NORMALIZED as f64,
                FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE if att == DEPTH => UNSIGNED_NORMALIZED as f64,
                p if (FRAMEBUFFER_ATTACHMENT_RED_SIZE..=FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE).contains(&p) => {
                    bits[(p - FRAMEBUFFER_ATTACHMENT_RED_SIZE) as usize] as f64
                }
                _ => return Err(GlError::InvalidEnum),
            }));
        };
        let f = fb.borrow();
        let same = |a: &Attachment, b: &Attachment| {
            a.serial() == b.serial()
                && matches!((a, b), (Attachment::Renderbuffer(_), Attachment::Renderbuffer(_)) | (Attachment::Texture { .. }, Attachment::Texture { .. }))
        };
        let a = match att {
            DEPTH_ATTACHMENT => f.att[ATT_DEPTH_STENCIL].clone().or_else(|| f.att[ATT_DEPTH].clone()),
            STENCIL_ATTACHMENT => f.att[ATT_DEPTH_STENCIL].clone().or_else(|| f.att[ATT_STENCIL].clone()),
            DEPTH_STENCIL_ATTACHMENT => match (&f.att[ATT_DEPTH_STENCIL], &f.att[ATT_DEPTH], &f.att[ATT_STENCIL]) {
                (Some(a), _, _) => Some(a.clone()),
                (None, Some(d), Some(s)) if same(d, s) => Some(d.clone()),
                (None, None, None) => None,
                _ => return Err(GlError::InvalidOperation),
            },
            x if (COLOR_ATTACHMENT0..COLOR_ATTACHMENT0 + caps::MAX_COLOR_ATTACHMENTS).contains(&x) => f.att[(x - COLOR_ATTACHMENT0) as usize].clone(),
            _ => return Err(GlError::InvalidEnum),
        };
        let Some(a) = a else {
            return match pname {
                FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE => Ok(AttParam::Num(NONE as f64)),
                FRAMEBUFFER_ATTACHMENT_OBJECT_NAME => Ok(AttParam::Null),
                _ => Err(GlError::InvalidOperation),
            };
        };
        let (_, _, st, internal) = a.info().unwrap_or((0, 0, Storage::Rgba8, RGBA8));
        let tex = match &a {
            Attachment::Texture { level, target, layer, .. } => Some((*level, *target, *layer)),
            Attachment::Renderbuffer(_) => None,
        };
        let sized = formats2::sized(internal).or_else(|| formats2::sized(if internal == RGB { RGB8 } else { RGBA8 }));
        let bits = sized.map_or([8, 8, 8, 8, 0, 0], |s| s.bits);
        Ok(match pname {
            FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE => AttParam::Num(if matches!(a, Attachment::Texture { .. }) { TEXTURE } else { RENDERBUFFER } as f64),
            FRAMEBUFFER_ATTACHMENT_OBJECT_NAME => match a {
                Attachment::Texture { .. } => AttParam::Texture(a.serial()),
                Attachment::Renderbuffer(_) => AttParam::Renderbuffer(a.serial()),
            },
            FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL | FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE | FRAMEBUFFER_ATTACHMENT_TEXTURE_LAYER if tex.is_some() => {
                let (level, target, layer) = tex.unwrap_or_default();
                let cube = (TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z).contains(&target);
                AttParam::Num(match pname {
                    FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL => level,
                    FRAMEBUFFER_ATTACHMENT_TEXTURE_LAYER => layer,
                    _ => target * cube as u32,
                } as f64)
            }
            FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING => AttParam::Num(if st == Storage::Srgb8A8 { SRGB } else { LINEAR } as f64),
            FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE => {
                check(att != DEPTH_STENCIL_ATTACHMENT, GlError::InvalidOperation)?;
                let ty = match storage_class(st) {
                    Class::Int => INT,
                    Class::Uint => UNSIGNED_INT,
                    Class::Float => FLOAT,
                    Class::Depth if matches!(st, Storage::Depth32F | Storage::Depth32FStencil8) && att != STENCIL_ATTACHMENT => FLOAT,
                    Class::Depth if att == STENCIL_ATTACHMENT => UNSIGNED_INT,
                    _ if matches!(st, Storage::R8Snorm | Storage::Rg8Snorm | Storage::Rgba8Snorm) => SIGNED_NORMALIZED,
                    _ => UNSIGNED_NORMALIZED,
                };
                AttParam::Num(ty as f64)
            }
            p if (FRAMEBUFFER_ATTACHMENT_RED_SIZE..=FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE).contains(&p) => {
                // De un adjunto de profundidad y plantilla, cada uno da lo suyo.
                let i = (p - FRAMEBUFFER_ATTACHMENT_RED_SIZE) as usize;
                AttParam::Num(if matches!((att, i), (DEPTH_ATTACHMENT, 5) | (STENCIL_ATTACHMENT, 4)) { 0.0 } else { bits[i] as f64 })
            }
            _ => return Err(GlError::InvalidEnum),
        })
    }
}

/// Fija un adjunto. En WebGL 2 `DEPTH_STENCIL_ATTACHMENT` es la profundidad y la plantilla a la vez.
fn set_attachment_v2(fb: &mut FramebufferObj, slot: usize, a: Option<Attachment>) {
    if slot == ATT_DEPTH_STENCIL {
        fb.att[ATT_DEPTH] = None;
        fb.att[ATT_STENCIL] = None;
    } else if slot == ATT_DEPTH || slot == ATT_STENCIL {
        fb.att[ATT_DEPTH_STENCIL] = None;
    }
    fb.att[slot] = a;
}

impl State {
    /// `blitFramebuffer`: origen y destino no pueden ser la misma imagen, y con multimuestreo los
    /// rectangulos y los formatos tienen que coincidir (el destino no puede tenerlo).
    fn check_blit_images(&self, src: [i32; 4], dst: [i32; 4], mask: u32) -> R<()> {
        let same = |a: &Attachment, b: &Attachment| match (a, b) {
            (Attachment::Texture { tex: t1, target: g1, level: l1, layer: y1 }, Attachment::Texture { tex: t2, target: g2, level: l2, layer: y2 }) => {
                Rc::ptr_eq(t1, t2) && g1 == g2 && l1 == l2 && y1 == y2
            }
            (Attachment::Renderbuffer(a), Attachment::Renderbuffer(b)) => Rc::ptr_eq(a, b),
            _ => false,
        };
        let depth = |f: &FramebufferObj| f.att[ATT_DEPTH_STENCIL].clone().or_else(|| f.att[ATT_DEPTH].clone());
        let stencil = |f: &FramebufferObj| f.att[ATT_DEPTH_STENCIL].clone().or_else(|| f.att[ATT_STENCIL].clone());
        // Imagen de color de lectura y de cada destino de dibujo (`None`: el lienzo).
        let (read_att, read_samples) = match &self.read_framebuffer {
            None => (None, 0),
            Some(r) => {
                let r = r.borrow();
                let a = self.fb_read_index(&r).and_then(|i| r.att.get(i).cloned().flatten());
                let s = a.as_ref().map_or(0, attachment_samples);
                (a, s)
            }
        };
        match (&self.read_framebuffer, &self.framebuffer) {
            (None, None) => return Err(GlError::InvalidOperation),
            (Some(r), Some(d)) => {
                let (r, d) = (r.borrow(), d.borrow());
                if mask & COLOR_BUFFER_BIT != 0
                    && let Some(ra) = &read_att
                {
                    for db in d.draw_buffers.iter().filter(|x| **x != NONE) {
                        if let Some(da) = &d.att[(*db - COLOR_ATTACHMENT0) as usize] {
                            check(!same(ra, da), GlError::InvalidOperation)?;
                        }
                    }
                }
                if mask & DEPTH_BUFFER_BIT != 0
                    && let (Some(a), Some(b)) = (depth(&r), depth(&d))
                {
                    check(!same(&a, &b), GlError::InvalidOperation)?;
                }
                if mask & STENCIL_BUFFER_BIT != 0
                    && let (Some(a), Some(b)) = (stencil(&r), stencil(&d))
                {
                    check(!same(&a, &b), GlError::InvalidOperation)?;
                }
            }
            _ => {}
        }
        // Destino con multimuestreo: no (el lienzo no lo tiene: `antialias` no se admite).
        if let Some(d) = &self.framebuffer {
            check(d.borrow().att.iter().flatten().all(|a| attachment_samples(a) == 0), GlError::InvalidOperation)?;
        }
        if read_samples > 0 {
            check(src == dst, GlError::InvalidOperation)?;
            if mask & COLOR_BUFFER_BIT != 0 {
                let ri = read_att.as_ref().and_then(|a| a.info()).map(|i| i.3);
                let draw_formats: Vec<u32> = match &self.framebuffer {
                    None => vec![if self.attrs.alpha { RGBA8 } else { RGB8 }],
                    Some(d) => {
                        let d = d.borrow();
                        d.draw_buffers
                            .iter()
                            .filter(|x| **x != NONE)
                            .filter_map(|x| d.att[(*x - COLOR_ATTACHMENT0) as usize].as_ref().and_then(|a| a.info()).map(|i| i.3))
                            .collect()
                    }
                };
                check(draw_formats.iter().all(|f| Some(*f) == ri), GlError::InvalidOperation)?;
            }
        }
        Ok(())
    }

    /// El buffer esta en un enlace no de retroalimentacion (los genericos salvo el de
    /// `TRANSFORM_FEEDBACK_BUFFER`, la matriz de vertices actual y los bloques de uniformes).
    fn non_tf_bound(&self, b: &Shared<BufferObj>) -> bool {
        let is = |x: &Option<Shared<BufferObj>>| x.as_ref().is_some_and(|x| Rc::ptr_eq(x, b));
        if is(&self.array_buffer) || self.v2.bound.iter().any(|(t, x)| *t != TRANSFORM_FEEDBACK_BUFFER && Rc::ptr_eq(x, b)) {
            return true;
        }
        let vao = self.current_vao();
        let v = vao.borrow();
        is(&v.element) || v.attribs.iter().any(|a| is(&a.buffer)) || self.v2.uniform_bindings.iter().flatten().any(|x| Rc::ptr_eq(&x.buffer, b))
    }

    /// WebGL 2: un buffer de la retroalimentacion enlazada que tambien esta en otro enlace no se
    /// puede escribir ni leer por ese otro.
    pub fn tf_conflict(&self, b: &Shared<BufferObj>) -> bool {
        self.v2.tf.borrow().holds(b) && self.non_tf_bound(b)
    }

    /// Se esta capturando en este buffer (`getBufferSubData` no puede leerlo).
    pub fn tf_writing(&self, b: &Shared<BufferObj>) -> bool {
        let t = self.v2.tf.borrow();
        t.active && t.holds(b)
    }

    /// Algun objeto de retroalimentacion activo (aunque no este enlazado o este en pausa) tiene
    /// el buffer: no se puede cambiar su almacenamiento.
    pub(crate) fn tf_active_holds(&self, b: &Shared<BufferObj>) -> bool {
        self.v2.tfs.values().chain([&self.v2.default_tf]).any(|t| {
            let t = t.borrow();
            t.active && t.holds(b)
        })
    }

    /// Series de los buffers que tiene algun objeto de retroalimentacion.
    pub fn tf_held_serials(&self) -> Vec<u64> {
        let mut v = Vec::new();
        for t in self.v2.tfs.values().chain([&self.v2.default_tf]) {
            v.extend(t.borrow().bindings.iter().flatten().map(|b| b.buffer.borrow().track.serial));
        }
        v
    }

    /// Algun objeto de retroalimentacion activo usa este programa.
    pub(crate) fn tf_uses_program(&self, p: &Shared<ProgramObj>) -> bool {
        self.v2.tfs.values().chain([&self.v2.default_tf]).any(|t| {
            let t = t.borrow();
            t.active && t.program.as_ref().is_some_and(|x| Rc::ptr_eq(x, p))
        })
    }

    /// Comprobaciones de un dibujo con la retroalimentacion: buffers que no se pueden usar a la
    /// vez y, si captura, primitiva, sitio en los buffers y lo que escribira. Sin cambiar nada.
    pub(crate) fn check_draw_tf(&self, mode: u32, count: i32, instances: u32, indexed: bool) -> R<Option<(TfDraw, u64)>> {
        let tf = self.v2.tf.borrow();
        if tf.bindings.iter().all(Option::is_none) {
            return Ok(None);
        }
        let l = self.current_linked().ok_or(GlError::InvalidOperation)?;
        let lp = l.borrow();
        // Atributos activos y bloques de uniformes que lee el dibujo.
        let vao = self.current_vao();
        let v = vao.borrow();
        for a in &lp.prog.attribs {
            let span = match a.var.ty.kind {
                Kind::Mat(c, _) => c as u32,
                _ => 1,
            };
            for loc in a.location..a.location + span {
                let at = &v.attribs[loc as usize];
                if at.enabled && at.buffer.as_ref().is_some_and(|b| tf.holds(b)) {
                    return Err(GlError::InvalidOperation);
                }
            }
        }
        drop(v);
        for k in 0..lp.prog.blocks.len() {
            let binding = *lp.block_bindings.get(k).unwrap_or(&0) as usize;
            if let Some(Some(ib)) = self.v2.uniform_bindings.get(binding)
                && tf.holds(&ib.buffer)
            {
                return Err(GlError::InvalidOperation);
            }
        }
        if !tf.capturing() {
            return Ok(None);
        }
        check(!indexed && mode == tf.mode, GlError::InvalidOperation)?;
        check(!tf.bindings.iter().flatten().any(|b| self.non_tf_bound(&b.buffer)), GlError::InvalidOperation)?;
        let Some(tl) = &tf.linked else { return Err(GlError::InvalidOperation) };
        let tp = tl.borrow();
        let per = match mode {
            POINTS => 1,
            LINES => 2,
            _ => 3,
        };
        let prims = (count.max(0) as u64 / per) * instances as u64;
        let vertices = prims * per;
        let strides: Vec<u64> = if tp.prog.tf_separate {
            tp.prog.tf.iter().map(|t| t.components as u64 * 4).collect()
        } else {
            vec![tp.prog.tf.iter().map(|t| t.components as u64 * 4).sum()]
        };
        let mut offsets = [0u64; 4];
        for (i, stride) in strides.iter().enumerate() {
            let b = tf.bindings[i].as_ref().ok_or(GlError::InvalidOperation)?;
            let need = vertices.checked_mul(*stride).ok_or(GlError::InvalidOperation)?;
            let room = b.available().saturating_sub(tf.written[i]);
            check(need <= room, GlError::InvalidOperation)?;
            offsets[i] = b.offset + tf.written[i];
        }
        Ok(Some((TfDraw { vertices, slots: strides.len() as u8, offsets }, prims)))
    }

    /// Cuenta lo que escribio un dibujo con captura.
    pub(crate) fn commit_draw_tf(&mut self, d: &TfDraw, prims: u64) {
        let tl = self.v2.tf.borrow().linked.clone();
        let Some(tl) = tl else { return };
        let tp = tl.borrow();
        let mut tf = self.v2.tf.borrow_mut();
        for i in 0..d.slots as usize {
            let stride = if tp.prog.tf_separate { tp.prog.tf[i].components as u64 * 4 } else { tp.prog.tf.iter().map(|t| t.components as u64 * 4).sum() };
            tf.written[i] += d.vertices * stride;
        }
        if let Some(q) = self.v2.active_queries.get(&TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN) {
            let mut q = q.borrow_mut();
            q.prims = q.prims.saturating_add(prims);
        }
    }

    /// `copyTex[Sub]Image*` de WebGL 2 (ES 3.0 3.8.5): el formato de destino tiene que ser
    /// compatible con el de lectura (enteros con enteros del mismo signo, reales con reales, sRGB
    /// con sRGB, sin componentes que el origen no tenga) y no puede leerse la misma imagen.
    pub(crate) fn check_copy_v2(&self, internal: u32, dst: Storage, unsized_dst: bool, tex: &Shared<TextureObj>, level: u32, target: u32) -> R<()> {
        check(self.read_fb_status() == FRAMEBUFFER_COMPLETE, GlError::InvalidFramebufferOperation)?;
        let (src, alpha) = self.read_format().ok_or(GlError::InvalidOperation)?;
        let src_internal = match &self.read_framebuffer {
            None => {
                if alpha {
                    RGBA8
                } else {
                    RGB8
                }
            }
            Some(fb) => {
                let f = fb.borrow();
                let i = self.fb_read_index(&f).ok_or(GlError::InvalidOperation)?;
                f.att[i].as_ref().and_then(|a| a.info()).map(|x| x.3).ok_or(GlError::InvalidOperation)?
            }
        };
        let (sc, dc) = (storage_class(src), storage_class(dst));
        check(sc != Class::Depth && dc != Class::Depth, GlError::InvalidOperation)?;
        let ints = |c: Class| matches!(c, Class::Int | Class::Uint);
        check(ints(sc) == ints(dc) && (!ints(sc) || sc == dc), GlError::InvalidOperation)?;
        check((sc == Class::Float) == (dc == Class::Float), GlError::InvalidOperation)?;
        check((src == Storage::Srgb8A8) == (dst == Storage::Srgb8A8), GlError::InvalidOperation)?;
        // Los formatos sin tamano necesitan un origen de 8 bits normalizado.
        check(!unsized_dst || src == Storage::Rgba8, GlError::InvalidOperation)?;
        let base = |f: u32| formats2::sized(f).map_or(f, |s| s.format);
        let comps = |b: u32| -> (u32, bool) {
            match b {
                RED | RED_INTEGER | LUMINANCE => (1, false),
                RG | RG_INTEGER => (2, false),
                RGB | RGB_INTEGER => (3, false),
                ALPHA => (0, true),
                LUMINANCE_ALPHA => (1, true),
                _ => (4, true),
            }
        };
        let (s_n, s_a) = comps(base(src_internal));
        let (d_n, d_a) = comps(base(internal));
        check(d_n.min(3) <= s_n.min(3) && (!d_a || (s_a && alpha)), GlError::InvalidOperation)?;
        // Con tamano: cada componente del destino con los mismos bits que en el origen.
        if !unsized_dst && let (Some(d), Some(s)) = (formats2::sized(internal), formats2::sized(src_internal)) {
            check((0..4).all(|k| d.bits[k] == 0 || d.bits[k] == s.bits[k]), GlError::InvalidOperation)?;
        }
        if let Some(fb) = &self.read_framebuffer {
            let f = fb.borrow();
            if let Some(Attachment::Texture { tex: t, target: tt, level: l, .. }) = self.fb_read_index(&f).and_then(|i| f.att[i].as_ref()) {
                check(!(Rc::ptr_eq(t, tex) && *l == level && *tt == target), GlError::InvalidOperation)?;
            }
        }
        Ok(())
    }

    /// Un dibujo que muestrea `t` por la unidad `unit` lee el nivel `level` (lazo con el destino).
    /// En WebGL 1 cualquier nivel cuenta; en WebGL 2, solo los de `[level_base, q]` (o la base sin
    /// mipmaps) de una textura completa (ES 3.0, 3.8.10 y 4.4.3).
    pub(crate) fn samples_level(&self, t: &TextureObj, unit: usize, s: crate::glsl::ir::SamplerTy, level: u32) -> bool {
        if !self.exts.webgl2 {
            return true;
        }
        if !self.texture_usable(t, unit, s) {
            return false;
        }
        let min_f = match self.v2.unit_samplers.get(unit).cloned().flatten() {
            Some(x) => x.borrow().min_filter,
            None => t.min_filter,
        };
        let (base, max) = match t.immutable {
            Some(n) => {
                let b = t.base_level.min(n.saturating_sub(1));
                (b, t.max_level.max(b).min(n.saturating_sub(1)))
            }
            None => (t.base_level, t.max_level),
        };
        let Some(b) = t.levels.get(base as usize).and_then(|l| l[0]) else { return false };
        let side = b.w.max(b.h).max(if t.target == Some(TEXTURE_3D) { b.d } else { 1 }).max(1);
        let q = (31 - side.leading_zeros() + base).min(max);
        let mips = !matches!(min_f, NEAREST | LINEAR);
        level >= base && level <= if mips { q } else { base }
    }

    /// La unidad `unit` puede muestrear `t` con el muestreador `s` del sombreador (WebGL 2): textura
    /// completa con los filtros efectivos (los del objeto muestreador si hay) y del tipo que espera.
    pub fn texture_usable(&self, t: &TextureObj, unit: usize, s: crate::glsl::ir::SamplerTy) -> bool {
        let so = self.v2.unit_samplers.get(unit).cloned().flatten();
        let (min_f, mag_f, cmode) = match &so {
            Some(x) => {
                let x = x.borrow();
                (x.min_filter, x.mag_filter, x.compare_mode)
            }
            None => (t.min_filter, t.mag_filter, t.compare_mode),
        };
        // Con almacenamiento inmutable la base se ajusta a sus niveles; si no, base > max es incompleta.
        let base_level = match t.immutable {
            Some(n) => t.base_level.min(n.saturating_sub(1)),
            None if t.base_level > t.max_level => return false,
            None => t.base_level,
        };
        let Some(b) = t.levels.get(base_level as usize).and_then(|l| l[0]) else { return false };
        if b.w == 0 || b.h == 0 || b.d == 0 {
            return false;
        }
        let faces = t.faces();
        if faces == 6 && !(b.w == b.h && (0..6).all(|f| t.levels[base_level as usize][f].is_some_and(|x| x.w == b.w && x.h == b.h && x.internal == b.internal)))
        {
            return false;
        }
        let mip = !matches!(min_f, NEAREST | LINEAR);
        if mip && t.immutable.is_none() {
            let three = t.target == Some(TEXTURE_3D);
            let top = t.max_level.min(t.levels.len().saturating_sub(1) as u32);
            let mut lv = base_level;
            let (mut w, mut h, mut d) = (b.w, b.h, b.d);
            loop {
                let ok = (0..faces)
                    .all(|f| t.levels.get(lv as usize).and_then(|l| l[f]).is_some_and(|x| x.w == w && x.h == h && x.d == d && x.internal == b.internal));
                if !ok {
                    return false;
                }
                if lv >= top || (w == 1 && h == 1 && (!three || d == 1)) {
                    break;
                }
                lv += 1;
                w = (w / 2).max(1);
                h = (h / 2).max(1);
                if three {
                    d = (d / 2).max(1);
                }
            }
        }
        let class = storage_class(b.storage);
        let linear = mag_f == LINEAR || !matches!(min_f, NEAREST | NEAREST_MIPMAP_NEAREST);
        match class {
            Class::Int | Class::Uint if linear => return false,
            Class::Depth if linear && cmode == NONE => return false,
            _ => {}
        }
        if linear && matches!(b.storage, Storage::R32F | Storage::Rg32F | Storage::Rgba32F) && !self.exts.texture_float_linear {
            return false;
        }
        // El tipo del muestreador tiene que casar con el de la textura.
        let want = match s.scalar {
            Scalar::Int => Class::Int,
            Scalar::Uint => Class::Uint,
            _ => Class::Float,
        };
        let have = match class {
            Class::Norm | Class::Float | Class::Depth => Class::Float,
            c => c,
        };
        want == have && (!s.shadow || class == Class::Depth)
    }
}
