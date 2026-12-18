//! Flujo de ordenes de WebGL entre el renderer y el proceso de GPU.
//!
//! Cada orden es una llamada de GL que ya paso la validacion del renderer (las que fallan no
//! se envian: en GL una llamada con error no tiene efecto). Formato: un byte de codigo y los
//! campos en little endian; los bytes y textos llevan su longitud (u32) delante. El
//! decodificador comprueba la forma (longitudes, codigos, limites); el significado lo vuelve a
//! comprobar [`super::State::apply`] en el proceso de GPU como si viniera de un proceso hostil.

/// Bytes maximos de los datos de una orden (buffers y texturas).
pub const MAX_PAYLOAD: usize = 1 << 30;
/// Bytes maximos de un texto (fuente de sombreador, nombre).
pub const MAX_TEXT: usize = 1 << 21;
/// Enlaces de `drawBuffers`.
pub const MAX_DRAW_BUFFERS: usize = 8;

/// Atributos del contexto que fijan el lienzo por defecto.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Attrs {
    pub alpha: bool,
    pub depth: bool,
    pub stencil: bool,
    pub antialias: bool,
    pub premultiplied_alpha: bool,
    pub preserve_drawing_buffer: bool,
    /// Contexto de WebGL 2.
    pub webgl2: bool,
}

/// Tipo de los datos de `uniform*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UKind {
    /// `uniform{n}f`.
    Float(u8),
    /// `uniform{n}i` (tambien booleanos y muestreadores).
    Int(u8),
    /// `uniformMatrix{n}fv`.
    Mat(u8),
    /// `uniform{n}ui` (WebGL 2).
    Uint(u8),
    /// `uniformMatrix{c}x{r}fv` (WebGL 2): columnas y filas.
    MatCR(u8, u8),
}

impl UKind {
    pub fn comps(self) -> usize {
        match self {
            UKind::Float(n) | UKind::Int(n) | UKind::Uint(n) => n as usize,
            UKind::Mat(n) => n as usize * n as usize,
            UKind::MatCR(c, r) => c as usize * r as usize,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    /// Primera orden: atributos del contexto y tamano del lienzo.
    Init {
        attrs: Attrs,
        width: u32,
        height: u32,
    },
    /// Nuevo tamano del lienzo por defecto (lo borra).
    Resize {
        width: u32,
        height: u32,
    },
    /// La pagina activo una extension (`getExtension`).
    EnableExtension(String),
    CreateBuffer(u32),
    DeleteBuffer(u32),
    BindBuffer(u32, u32),
    BufferData {
        target: u32,
        size: u32,
        data: Option<Vec<u8>>,
        usage: u32,
    },
    BufferSubData {
        target: u32,
        offset: u32,
        data: Vec<u8>,
    },
    CreateTexture(u32),
    DeleteTexture(u32),
    ActiveTexture(u32),
    BindTexture(u32, u32),
    /// Datos ya desempaquetados: filas seguidas sin relleno, en orden de GL (abajo primero).
    TexImage2D {
        target: u32,
        level: i32,
        internal: u32,
        width: i32,
        height: i32,
        format: u32,
        ty: u32,
        data: Option<Vec<u8>>,
    },
    TexSubImage2D {
        target: u32,
        level: i32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        format: u32,
        ty: u32,
        data: Vec<u8>,
    },
    CompressedTexImage2D {
        target: u32,
        level: i32,
        internal: u32,
        width: i32,
        height: i32,
        data: Vec<u8>,
    },
    CopyTexImage2D {
        target: u32,
        level: i32,
        internal: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    CopyTexSubImage2D {
        target: u32,
        level: i32,
        xoff: i32,
        yoff: i32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    TexParameterI {
        target: u32,
        pname: u32,
        value: i32,
    },
    TexParameterF {
        target: u32,
        pname: u32,
        value: f32,
    },
    GenerateMipmap(u32),
    CreateRenderbuffer(u32),
    DeleteRenderbuffer(u32),
    BindRenderbuffer(u32, u32),
    RenderbufferStorage {
        target: u32,
        internal: u32,
        width: i32,
        height: i32,
    },
    CreateFramebuffer(u32),
    DeleteFramebuffer(u32),
    BindFramebuffer(u32, u32),
    FramebufferRenderbuffer {
        target: u32,
        attachment: u32,
        rbtarget: u32,
        rb: u32,
    },
    FramebufferTexture2D {
        target: u32,
        attachment: u32,
        textarget: u32,
        tex: u32,
        level: i32,
    },
    DrawBuffers(Vec<u32>),
    CreateShader(u32, u32),
    DeleteShader(u32),
    ShaderSource(u32, String),
    CompileShader(u32),
    CreateProgram(u32),
    DeleteProgram(u32),
    AttachShader(u32, u32),
    DetachShader(u32, u32),
    BindAttribLocation(u32, u32, String),
    LinkProgram(u32),
    UseProgram(u32),
    /// Uniforme del programa en uso: hoja, primer elemento y valores (bits de f32 o i32).
    Uniform {
        leaf: u32,
        elem: u32,
        kind: UKind,
        data: Vec<u32>,
    },
    CreateVertexArray(u32),
    DeleteVertexArray(u32),
    BindVertexArray(u32),
    VertexAttribPointer {
        index: u32,
        size: i32,
        ty: u32,
        normalized: bool,
        stride: i32,
        offset: i64,
    },
    EnableVertexAttribArray(u32),
    DisableVertexAttribArray(u32),
    VertexAttrib(u32, [f32; 4]),
    VertexAttribDivisor(u32, u32),
    Enable(u32),
    Disable(u32),
    BlendColor([f32; 4]),
    BlendEquation(u32, u32),
    BlendFunc(u32, u32, u32, u32),
    ColorMask([bool; 4]),
    ClearColor([f32; 4]),
    ClearDepth(f32),
    ClearStencil(i32),
    CullFace(u32),
    FrontFace(u32),
    DepthFunc(u32),
    DepthMask(bool),
    DepthRange(f32, f32),
    /// Cara (`FRONT`, `BACK`, `FRONT_AND_BACK`), funcion, referencia y mascara.
    StencilFunc(u32, u32, i32, u32),
    StencilOp(u32, u32, u32, u32),
    StencilMask(u32, u32),
    LineWidth(f32),
    PolygonOffset(f32, f32),
    SampleCoverage(f32, bool),
    Scissor([i32; 4]),
    Viewport([i32; 4]),
    Hint(u32, u32),
    PixelStore(u32, i32),
    Clear(u32),
    DrawArrays {
        mode: u32,
        first: i32,
        count: i32,
        instances: i32,
    },
    DrawElements {
        mode: u32,
        count: i32,
        ty: u32,
        offset: i64,
        instances: i32,
    },
    /// Ordenes de WebGL 2.
    V2(super::cmd2::Cmd2),
}

/// Error de forma al decodificar: el emisor es hostil o esta roto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Malformed;

pub(crate) struct W<'a>(pub(crate) &'a mut Vec<u8>);

impl W<'_> {
    pub(crate) fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    pub(crate) fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub(crate) fn i32(&mut self, v: i32) {
        self.u32(v as u32);
    }
    pub(crate) fn i64(&mut self, v: i64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub(crate) fn f32(&mut self, v: f32) {
        self.u32(v.to_bits());
    }
    pub(crate) fn b(&mut self, v: bool) {
        self.u8(v as u8);
    }
    pub(crate) fn bytes(&mut self, v: &[u8]) {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(v);
    }
    pub(crate) fn opt(&mut self, v: &Option<Vec<u8>>) {
        match v {
            Some(d) => {
                self.u8(1);
                self.bytes(d);
            }
            None => self.u8(0),
        }
    }
    pub(crate) fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }
}

/// Lector con comprobacion de limites.
pub struct Reader<'a> {
    b: &'a [u8],
    i: usize,
    /// El ultimo error fue por falta de bytes (la orden puede venir en el siguiente trozo).
    short: bool,
}

impl<'a> Reader<'a> {
    pub fn new(b: &'a [u8]) -> Reader<'a> {
        Reader { b, i: 0, short: false }
    }
    pub fn done(&self) -> bool {
        self.i >= self.b.len()
    }
    /// Bytes consumidos.
    pub fn position(&self) -> usize {
        self.i
    }
    /// El ultimo error fue por falta de bytes.
    pub fn short(&self) -> bool {
        self.short
    }
    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], Malformed> {
        let end = self.i.checked_add(n).ok_or(Malformed)?;
        if end > self.b.len() {
            self.short = true;
            return Err(Malformed);
        }
        let s = &self.b[self.i..end];
        self.i = end;
        Ok(s)
    }
    pub(crate) fn u8(&mut self) -> Result<u8, Malformed> {
        Ok(self.take(1)?[0])
    }
    pub(crate) fn u32(&mut self) -> Result<u32, Malformed> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().map_err(|_| Malformed)?))
    }
    pub(crate) fn i32(&mut self) -> Result<i32, Malformed> {
        Ok(self.u32()? as i32)
    }
    pub(crate) fn i64(&mut self) -> Result<i64, Malformed> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().map_err(|_| Malformed)?))
    }
    pub(crate) fn f32(&mut self) -> Result<f32, Malformed> {
        Ok(f32::from_bits(self.u32()?))
    }
    pub(crate) fn b(&mut self) -> Result<bool, Malformed> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Malformed),
        }
    }
    pub(crate) fn bytes(&mut self, max: usize) -> Result<Vec<u8>, Malformed> {
        let n = self.u32()? as usize;
        if n > max {
            return Err(Malformed);
        }
        Ok(self.take(n)?.to_vec())
    }
    pub(crate) fn opt(&mut self) -> Result<Option<Vec<u8>>, Malformed> {
        if self.b()? { Ok(Some(self.bytes(MAX_PAYLOAD)?)) } else { Ok(None) }
    }
    pub(crate) fn str(&mut self) -> Result<String, Malformed> {
        String::from_utf8(self.bytes(MAX_TEXT)?).map_err(|_| Malformed)
    }
    pub(crate) fn f4(&mut self) -> Result<[f32; 4], Malformed> {
        Ok([self.f32()?, self.f32()?, self.f32()?, self.f32()?])
    }
    pub(crate) fn i4(&mut self) -> Result<[i32; 4], Malformed> {
        Ok([self.i32()?, self.i32()?, self.i32()?, self.i32()?])
    }

    /// Siguiente orden.
    pub fn next_cmd(&mut self) -> Result<Cmd, Malformed> {
        use Cmd::*;
        let op = self.u8()?;
        Ok(match op {
            0 => Init {
                attrs: Attrs {
                    alpha: self.b()?,
                    depth: self.b()?,
                    stencil: self.b()?,
                    antialias: self.b()?,
                    premultiplied_alpha: self.b()?,
                    preserve_drawing_buffer: self.b()?,
                    webgl2: self.b()?,
                },
                width: self.u32()?,
                height: self.u32()?,
            },
            1 => Resize { width: self.u32()?, height: self.u32()? },
            2 => EnableExtension(self.str()?),
            3 => CreateBuffer(self.u32()?),
            4 => DeleteBuffer(self.u32()?),
            5 => BindBuffer(self.u32()?, self.u32()?),
            6 => BufferData { target: self.u32()?, size: self.u32()?, data: self.opt()?, usage: self.u32()? },
            7 => BufferSubData { target: self.u32()?, offset: self.u32()?, data: self.bytes(MAX_PAYLOAD)? },
            8 => CreateTexture(self.u32()?),
            9 => DeleteTexture(self.u32()?),
            10 => ActiveTexture(self.u32()?),
            11 => BindTexture(self.u32()?, self.u32()?),
            12 => TexImage2D {
                target: self.u32()?,
                level: self.i32()?,
                internal: self.u32()?,
                width: self.i32()?,
                height: self.i32()?,
                format: self.u32()?,
                ty: self.u32()?,
                data: self.opt()?,
            },
            13 => TexSubImage2D {
                target: self.u32()?,
                level: self.i32()?,
                x: self.i32()?,
                y: self.i32()?,
                width: self.i32()?,
                height: self.i32()?,
                format: self.u32()?,
                ty: self.u32()?,
                data: self.bytes(MAX_PAYLOAD)?,
            },
            14 => CompressedTexImage2D {
                target: self.u32()?,
                level: self.i32()?,
                internal: self.u32()?,
                width: self.i32()?,
                height: self.i32()?,
                data: self.bytes(MAX_PAYLOAD)?,
            },
            15 => CopyTexImage2D {
                target: self.u32()?,
                level: self.i32()?,
                internal: self.u32()?,
                x: self.i32()?,
                y: self.i32()?,
                width: self.i32()?,
                height: self.i32()?,
            },
            16 => CopyTexSubImage2D {
                target: self.u32()?,
                level: self.i32()?,
                xoff: self.i32()?,
                yoff: self.i32()?,
                x: self.i32()?,
                y: self.i32()?,
                width: self.i32()?,
                height: self.i32()?,
            },
            17 => TexParameterI { target: self.u32()?, pname: self.u32()?, value: self.i32()? },
            18 => TexParameterF { target: self.u32()?, pname: self.u32()?, value: self.f32()? },
            19 => GenerateMipmap(self.u32()?),
            20 => CreateRenderbuffer(self.u32()?),
            21 => DeleteRenderbuffer(self.u32()?),
            22 => BindRenderbuffer(self.u32()?, self.u32()?),
            23 => RenderbufferStorage { target: self.u32()?, internal: self.u32()?, width: self.i32()?, height: self.i32()? },
            24 => CreateFramebuffer(self.u32()?),
            25 => DeleteFramebuffer(self.u32()?),
            26 => BindFramebuffer(self.u32()?, self.u32()?),
            27 => FramebufferRenderbuffer { target: self.u32()?, attachment: self.u32()?, rbtarget: self.u32()?, rb: self.u32()? },
            28 => FramebufferTexture2D { target: self.u32()?, attachment: self.u32()?, textarget: self.u32()?, tex: self.u32()?, level: self.i32()? },
            29 => {
                let n = self.u32()? as usize;
                if n > MAX_DRAW_BUFFERS {
                    return Err(Malformed);
                }
                DrawBuffers((0..n).map(|_| self.u32()).collect::<Result<_, _>>()?)
            }
            30 => CreateShader(self.u32()?, self.u32()?),
            31 => DeleteShader(self.u32()?),
            32 => ShaderSource(self.u32()?, self.str()?),
            33 => CompileShader(self.u32()?),
            34 => CreateProgram(self.u32()?),
            35 => DeleteProgram(self.u32()?),
            36 => AttachShader(self.u32()?, self.u32()?),
            37 => DetachShader(self.u32()?, self.u32()?),
            38 => BindAttribLocation(self.u32()?, self.u32()?, self.str()?),
            39 => LinkProgram(self.u32()?),
            40 => UseProgram(self.u32()?),
            41 => {
                let leaf = self.u32()?;
                let elem = self.u32()?;
                let k = self.u8()?;
                let n = self.u8()?;
                let kind = match (k, n) {
                    (0, 1..=4) => UKind::Float(n),
                    (1, 1..=4) => UKind::Int(n),
                    (2, 2..=4) => UKind::Mat(n),
                    (3, 1..=4) => UKind::Uint(n),
                    (4, _) if (2..=4).contains(&(n >> 4)) && (2..=4).contains(&(n & 15)) => UKind::MatCR(n >> 4, n & 15),
                    _ => return Err(Malformed),
                };
                let count = self.u32()? as usize;
                if count > 1 << 20 {
                    return Err(Malformed);
                }
                let raw = self.take(count.checked_mul(4).ok_or(Malformed)?)?;
                let data = raw.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
                Uniform { leaf, elem, kind, data }
            }
            42 => CreateVertexArray(self.u32()?),
            43 => DeleteVertexArray(self.u32()?),
            44 => BindVertexArray(self.u32()?),
            45 => {
                VertexAttribPointer { index: self.u32()?, size: self.i32()?, ty: self.u32()?, normalized: self.b()?, stride: self.i32()?, offset: self.i64()? }
            }
            46 => EnableVertexAttribArray(self.u32()?),
            47 => DisableVertexAttribArray(self.u32()?),
            48 => VertexAttrib(self.u32()?, self.f4()?),
            49 => VertexAttribDivisor(self.u32()?, self.u32()?),
            50 => Enable(self.u32()?),
            51 => Disable(self.u32()?),
            52 => BlendColor(self.f4()?),
            53 => BlendEquation(self.u32()?, self.u32()?),
            54 => BlendFunc(self.u32()?, self.u32()?, self.u32()?, self.u32()?),
            55 => ColorMask([self.b()?, self.b()?, self.b()?, self.b()?]),
            56 => ClearColor(self.f4()?),
            57 => ClearDepth(self.f32()?),
            58 => ClearStencil(self.i32()?),
            59 => CullFace(self.u32()?),
            60 => FrontFace(self.u32()?),
            61 => DepthFunc(self.u32()?),
            62 => DepthMask(self.b()?),
            63 => DepthRange(self.f32()?, self.f32()?),
            64 => StencilFunc(self.u32()?, self.u32()?, self.i32()?, self.u32()?),
            65 => StencilOp(self.u32()?, self.u32()?, self.u32()?, self.u32()?),
            66 => StencilMask(self.u32()?, self.u32()?),
            67 => LineWidth(self.f32()?),
            68 => PolygonOffset(self.f32()?, self.f32()?),
            69 => SampleCoverage(self.f32()?, self.b()?),
            70 => Scissor(self.i4()?),
            71 => Viewport(self.i4()?),
            72 => Hint(self.u32()?, self.u32()?),
            73 => PixelStore(self.u32()?, self.i32()?),
            74 => Clear(self.u32()?),
            75 => DrawArrays { mode: self.u32()?, first: self.i32()?, count: self.i32()?, instances: self.i32()? },
            76 => DrawElements { mode: self.u32()?, count: self.i32()?, ty: self.u32()?, offset: self.i64()?, instances: self.i32()? },
            77 => V2(super::cmd2::Cmd2::decode(self)?),
            _ => return Err(Malformed),
        })
    }
}

impl Cmd {
    /// Anade la orden codificada a `out`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        use Cmd::*;
        let mut w = W(out);
        match self {
            Init { attrs: a, width, height } => {
                w.u8(0);
                for b in [a.alpha, a.depth, a.stencil, a.antialias, a.premultiplied_alpha, a.preserve_drawing_buffer, a.webgl2] {
                    w.b(b);
                }
                w.u32(*width);
                w.u32(*height);
            }
            Resize { width, height } => {
                w.u8(1);
                w.u32(*width);
                w.u32(*height);
            }
            EnableExtension(s) => {
                w.u8(2);
                w.str(s);
            }
            CreateBuffer(a) => op1(&mut w, 3, *a),
            DeleteBuffer(a) => op1(&mut w, 4, *a),
            BindBuffer(a, b) => op2(&mut w, 5, *a, *b),
            BufferData { target, size, data, usage } => {
                w.u8(6);
                w.u32(*target);
                w.u32(*size);
                w.opt(data);
                w.u32(*usage);
            }
            BufferSubData { target, offset, data } => {
                w.u8(7);
                w.u32(*target);
                w.u32(*offset);
                w.bytes(data);
            }
            CreateTexture(a) => op1(&mut w, 8, *a),
            DeleteTexture(a) => op1(&mut w, 9, *a),
            ActiveTexture(a) => op1(&mut w, 10, *a),
            BindTexture(a, b) => op2(&mut w, 11, *a, *b),
            TexImage2D { target, level, internal, width, height, format, ty, data } => {
                w.u8(12);
                w.u32(*target);
                w.i32(*level);
                w.u32(*internal);
                w.i32(*width);
                w.i32(*height);
                w.u32(*format);
                w.u32(*ty);
                w.opt(data);
            }
            TexSubImage2D { target, level, x, y, width, height, format, ty, data } => {
                w.u8(13);
                w.u32(*target);
                w.i32(*level);
                w.i32(*x);
                w.i32(*y);
                w.i32(*width);
                w.i32(*height);
                w.u32(*format);
                w.u32(*ty);
                w.bytes(data);
            }
            CompressedTexImage2D { target, level, internal, width, height, data } => {
                w.u8(14);
                w.u32(*target);
                w.i32(*level);
                w.u32(*internal);
                w.i32(*width);
                w.i32(*height);
                w.bytes(data);
            }
            CopyTexImage2D { target, level, internal, x, y, width, height } => {
                w.u8(15);
                w.u32(*target);
                w.i32(*level);
                w.u32(*internal);
                for v in [*x, *y, *width, *height] {
                    w.i32(v);
                }
            }
            CopyTexSubImage2D { target, level, xoff, yoff, x, y, width, height } => {
                w.u8(16);
                w.u32(*target);
                w.i32(*level);
                for v in [*xoff, *yoff, *x, *y, *width, *height] {
                    w.i32(v);
                }
            }
            TexParameterI { target, pname, value } => {
                w.u8(17);
                w.u32(*target);
                w.u32(*pname);
                w.i32(*value);
            }
            TexParameterF { target, pname, value } => {
                w.u8(18);
                w.u32(*target);
                w.u32(*pname);
                w.f32(*value);
            }
            GenerateMipmap(a) => op1(&mut w, 19, *a),
            CreateRenderbuffer(a) => op1(&mut w, 20, *a),
            DeleteRenderbuffer(a) => op1(&mut w, 21, *a),
            BindRenderbuffer(a, b) => op2(&mut w, 22, *a, *b),
            RenderbufferStorage { target, internal, width, height } => {
                w.u8(23);
                w.u32(*target);
                w.u32(*internal);
                w.i32(*width);
                w.i32(*height);
            }
            CreateFramebuffer(a) => op1(&mut w, 24, *a),
            DeleteFramebuffer(a) => op1(&mut w, 25, *a),
            BindFramebuffer(a, b) => op2(&mut w, 26, *a, *b),
            FramebufferRenderbuffer { target, attachment, rbtarget, rb } => {
                w.u8(27);
                for v in [*target, *attachment, *rbtarget, *rb] {
                    w.u32(v);
                }
            }
            FramebufferTexture2D { target, attachment, textarget, tex, level } => {
                w.u8(28);
                for v in [*target, *attachment, *textarget, *tex] {
                    w.u32(v);
                }
                w.i32(*level);
            }
            DrawBuffers(v) => {
                w.u8(29);
                w.u32(v.len() as u32);
                for x in v {
                    w.u32(*x);
                }
            }
            CreateShader(a, b) => op2(&mut w, 30, *a, *b),
            DeleteShader(a) => op1(&mut w, 31, *a),
            ShaderSource(a, s) => {
                w.u8(32);
                w.u32(*a);
                w.str(s);
            }
            CompileShader(a) => op1(&mut w, 33, *a),
            CreateProgram(a) => op1(&mut w, 34, *a),
            DeleteProgram(a) => op1(&mut w, 35, *a),
            AttachShader(a, b) => op2(&mut w, 36, *a, *b),
            DetachShader(a, b) => op2(&mut w, 37, *a, *b),
            BindAttribLocation(a, b, s) => {
                w.u8(38);
                w.u32(*a);
                w.u32(*b);
                w.str(s);
            }
            LinkProgram(a) => op1(&mut w, 39, *a),
            UseProgram(a) => op1(&mut w, 40, *a),
            Uniform { leaf, elem, kind, data } => {
                w.u8(41);
                w.u32(*leaf);
                w.u32(*elem);
                let (k, n) = match kind {
                    UKind::Float(n) => (0, *n),
                    UKind::Int(n) => (1, *n),
                    UKind::Mat(n) => (2, *n),
                    UKind::Uint(n) => (3, *n),
                    UKind::MatCR(c, r) => (4, (c << 4) | r),
                };
                w.u8(k);
                w.u8(n);
                w.u32(data.len() as u32);
                for v in data {
                    w.u32(*v);
                }
            }
            CreateVertexArray(a) => op1(&mut w, 42, *a),
            DeleteVertexArray(a) => op1(&mut w, 43, *a),
            BindVertexArray(a) => op1(&mut w, 44, *a),
            VertexAttribPointer { index, size, ty, normalized, stride, offset } => {
                w.u8(45);
                w.u32(*index);
                w.i32(*size);
                w.u32(*ty);
                w.b(*normalized);
                w.i32(*stride);
                w.i64(*offset);
            }
            EnableVertexAttribArray(a) => op1(&mut w, 46, *a),
            DisableVertexAttribArray(a) => op1(&mut w, 47, *a),
            VertexAttrib(a, v) => {
                w.u8(48);
                w.u32(*a);
                for x in v {
                    w.f32(*x);
                }
            }
            VertexAttribDivisor(a, b) => op2(&mut w, 49, *a, *b),
            Enable(a) => op1(&mut w, 50, *a),
            Disable(a) => op1(&mut w, 51, *a),
            BlendColor(v) => f4(&mut w, 52, v),
            BlendEquation(a, b) => op2(&mut w, 53, *a, *b),
            BlendFunc(a, b, c, d) => {
                w.u8(54);
                for v in [*a, *b, *c, *d] {
                    w.u32(v);
                }
            }
            ColorMask(m) => {
                w.u8(55);
                for b in m {
                    w.b(*b);
                }
            }
            ClearColor(v) => f4(&mut w, 56, v),
            ClearDepth(v) => {
                w.u8(57);
                w.f32(*v);
            }
            ClearStencil(v) => {
                w.u8(58);
                w.i32(*v);
            }
            CullFace(a) => op1(&mut w, 59, *a),
            FrontFace(a) => op1(&mut w, 60, *a),
            DepthFunc(a) => op1(&mut w, 61, *a),
            DepthMask(b) => {
                w.u8(62);
                w.b(*b);
            }
            DepthRange(a, b) => {
                w.u8(63);
                w.f32(*a);
                w.f32(*b);
            }
            StencilFunc(f, func, r, m) => {
                w.u8(64);
                w.u32(*f);
                w.u32(*func);
                w.i32(*r);
                w.u32(*m);
            }
            StencilOp(a, b, c, d) => {
                w.u8(65);
                for v in [*a, *b, *c, *d] {
                    w.u32(v);
                }
            }
            StencilMask(a, b) => op2(&mut w, 66, *a, *b),
            LineWidth(v) => {
                w.u8(67);
                w.f32(*v);
            }
            PolygonOffset(a, b) => {
                w.u8(68);
                w.f32(*a);
                w.f32(*b);
            }
            SampleCoverage(a, b) => {
                w.u8(69);
                w.f32(*a);
                w.b(*b);
            }
            Scissor(v) => i4(&mut w, 70, v),
            Viewport(v) => i4(&mut w, 71, v),
            Hint(a, b) => op2(&mut w, 72, *a, *b),
            PixelStore(a, b) => {
                w.u8(73);
                w.u32(*a);
                w.i32(*b);
            }
            Clear(a) => op1(&mut w, 74, *a),
            DrawArrays { mode, first, count, instances } => {
                w.u8(75);
                w.u32(*mode);
                w.i32(*first);
                w.i32(*count);
                w.i32(*instances);
            }
            DrawElements { mode, count, ty, offset, instances } => {
                w.u8(76);
                w.u32(*mode);
                w.i32(*count);
                w.u32(*ty);
                w.i64(*offset);
                w.i32(*instances);
            }
            V2(c) => {
                w.u8(77);
                c.encode(&mut w);
            }
        }
    }
}

fn op1(w: &mut W, op: u8, a: u32) {
    w.u8(op);
    w.u32(a);
}
fn op2(w: &mut W, op: u8, a: u32, b: u32) {
    w.u8(op);
    w.u32(a);
    w.u32(b);
}
fn f4(w: &mut W, op: u8, v: &[f32; 4]) {
    w.u8(op);
    for x in v {
        w.f32(*x);
    }
}
fn i4(w: &mut W, op: u8, v: &[i32; 4]) {
    w.u8(op);
    for x in v {
        w.i32(*x);
    }
}

/// Decodifica todas las ordenes de un bloque.
pub fn decode_all(b: &[u8]) -> Result<Vec<Cmd>, Malformed> {
    let mut r = Reader::new(b);
    let mut out = Vec::new();
    while !r.done() {
        out.push(r.next_cmd()?);
    }
    Ok(out)
}
