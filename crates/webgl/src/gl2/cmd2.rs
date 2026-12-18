//! Ordenes propias de WebGL 2. Van dentro de [`crate::gl::Cmd::V2`] (codigo 77 y un segundo byte
//! con la orden), con el mismo formato y las mismas comprobaciones de forma que las de WebGL 1.

use crate::gl::cmd::{MAX_PAYLOAD, Malformed, Reader, W};

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd2 {
    /// Datos ya desempaquetados: imagenes seguidas, cada una con sus filas sin relleno.
    TexImage3D {
        target: u32,
        level: i32,
        internal: u32,
        width: i32,
        height: i32,
        depth: i32,
        format: u32,
        ty: u32,
        data: Option<Vec<u8>>,
    },
    TexSubImage3D {
        target: u32,
        level: i32,
        x: i32,
        y: i32,
        z: i32,
        width: i32,
        height: i32,
        depth: i32,
        format: u32,
        ty: u32,
        data: Vec<u8>,
    },
    /// `texStorage2D` (profundidad 1) y `texStorage3D`.
    TexStorage {
        target: u32,
        levels: i32,
        internal: u32,
        width: i32,
        height: i32,
        depth: i32,
    },
    CopyTexSubImage3D {
        target: u32,
        level: i32,
        xoff: i32,
        yoff: i32,
        zoff: i32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    CreateSampler(u32),
    DeleteSampler(u32),
    /// Unidad y muestreador (0: ninguno).
    BindSampler(u32, u32),
    SamplerParameterI {
        sampler: u32,
        pname: u32,
        value: i32,
    },
    SamplerParameterF {
        sampler: u32,
        pname: u32,
        value: f32,
    },
    /// `bindBufferBase` (tamano -1) y `bindBufferRange`.
    BindBufferRange {
        target: u32,
        index: u32,
        buffer: u32,
        offset: i64,
        size: i64,
    },
    UniformBlockBinding {
        program: u32,
        block: u32,
        binding: u32,
    },
    CopyBufferSubData {
        read: u32,
        write: u32,
        read_offset: i64,
        write_offset: i64,
        size: i64,
    },
    VertexAttribIPointer {
        index: u32,
        size: i32,
        ty: u32,
        stride: i32,
        offset: i64,
    },
    /// `vertexAttribI4i` (con signo) y `vertexAttribI4ui`.
    VertexAttribI {
        index: u32,
        v: [u32; 4],
        signed: bool,
    },
    /// `clearBuffer{fv,iv,uiv,fi}`: tipo 0 real, 1 entero, 2 sin signo, 3 profundidad y plantilla.
    ClearBuffer {
        buffer: u32,
        drawbuffer: i32,
        kind: u8,
        v: [u32; 4],
    },
    BlitFramebuffer {
        src: [i32; 4],
        dst: [i32; 4],
        mask: u32,
        filter: u32,
    },
    RenderbufferStorageMultisample {
        target: u32,
        samples: i32,
        internal: u32,
        width: i32,
        height: i32,
    },
    FramebufferTextureLayer {
        target: u32,
        attachment: u32,
        tex: u32,
        level: i32,
        layer: i32,
    },
    ReadBuffer(u32),
    CreateQuery(u32),
    DeleteQuery(u32),
    BeginQuery(u32, u32),
    EndQuery(u32),
    CreateTransformFeedback(u32),
    DeleteTransformFeedback(u32),
    BindTransformFeedback(u32),
    /// Salidas que capturara el programa en su proximo enlace.
    TransformFeedbackVaryings {
        program: u32,
        names: Vec<String>,
        separate: bool,
    },
    BeginTransformFeedback(u32),
    EndTransformFeedback,
    PauseTransformFeedback,
    ResumeTransformFeedback,
}

/// Nombres de `transformFeedbackVaryings` que viajan (con mas, el enlace falla igual).
pub const MAX_TF_NAMES: usize = 65;

fn rd(r: &mut Reader, k: usize) -> Result<Vec<u32>, Malformed> {
    (0..k).map(|_| r.u32()).collect()
}

impl Cmd2 {
    pub(crate) fn encode(&self, w: &mut W) {
        use Cmd2::*;
        let u = |w: &mut W, op: u8, v: &[u32]| {
            w.u8(op);
            for x in v {
                w.u32(*x);
            }
        };
        match self {
            TexImage3D { target, level, internal, width, height, depth, format, ty, data } => {
                u(w, 0, &[*target, *level as u32, *internal, *width as u32, *height as u32, *depth as u32, *format, *ty]);
                w.opt(data);
            }
            TexSubImage3D { target, level, x, y, z, width, height, depth, format, ty, data } => {
                u(w, 1, &[*target, *level as u32, *x as u32, *y as u32, *z as u32, *width as u32, *height as u32, *depth as u32, *format, *ty]);
                w.bytes(data);
            }
            TexStorage { target, levels, internal, width, height, depth } => {
                u(w, 2, &[*target, *levels as u32, *internal, *width as u32, *height as u32, *depth as u32])
            }
            CopyTexSubImage3D { target, level, xoff, yoff, zoff, x, y, width, height } => {
                u(w, 3, &[*target, *level as u32, *xoff as u32, *yoff as u32, *zoff as u32, *x as u32, *y as u32, *width as u32, *height as u32])
            }
            CreateSampler(a) => u(w, 4, &[*a]),
            DeleteSampler(a) => u(w, 5, &[*a]),
            BindSampler(a, b) => u(w, 6, &[*a, *b]),
            SamplerParameterI { sampler, pname, value } => u(w, 7, &[*sampler, *pname, *value as u32]),
            SamplerParameterF { sampler, pname, value } => u(w, 8, &[*sampler, *pname, value.to_bits()]),
            BindBufferRange { target, index, buffer, offset, size } => {
                u(w, 9, &[*target, *index, *buffer]);
                w.i64(*offset);
                w.i64(*size);
            }
            UniformBlockBinding { program, block, binding } => u(w, 10, &[*program, *block, *binding]),
            CopyBufferSubData { read, write, read_offset, write_offset, size } => {
                u(w, 11, &[*read, *write]);
                w.i64(*read_offset);
                w.i64(*write_offset);
                w.i64(*size);
            }
            VertexAttribIPointer { index, size, ty, stride, offset } => {
                u(w, 12, &[*index, *size as u32, *ty, *stride as u32]);
                w.i64(*offset);
            }
            VertexAttribI { index, v, signed } => {
                u(w, 13, &[*index, v[0], v[1], v[2], v[3]]);
                w.b(*signed);
            }
            ClearBuffer { buffer, drawbuffer, kind, v } => {
                u(w, 14, &[*buffer, *drawbuffer as u32, v[0], v[1], v[2], v[3]]);
                w.u8(*kind);
            }
            BlitFramebuffer { src, dst, mask, filter } => {
                let mut a: Vec<u32> = src.iter().chain(dst.iter()).map(|x| *x as u32).collect();
                a.push(*mask);
                a.push(*filter);
                u(w, 15, &a);
            }
            RenderbufferStorageMultisample { target, samples, internal, width, height } => {
                u(w, 16, &[*target, *samples as u32, *internal, *width as u32, *height as u32])
            }
            FramebufferTextureLayer { target, attachment, tex, level, layer } => u(w, 17, &[*target, *attachment, *tex, *level as u32, *layer as u32]),
            ReadBuffer(a) => u(w, 18, &[*a]),
            CreateQuery(a) => u(w, 19, &[*a]),
            DeleteQuery(a) => u(w, 20, &[*a]),
            BeginQuery(a, b) => u(w, 21, &[*a, *b]),
            EndQuery(a) => u(w, 22, &[*a]),
            CreateTransformFeedback(a) => u(w, 23, &[*a]),
            DeleteTransformFeedback(a) => u(w, 24, &[*a]),
            BindTransformFeedback(a) => u(w, 25, &[*a]),
            TransformFeedbackVaryings { program, names, separate } => {
                u(w, 26, &[*program, names.len() as u32]);
                for n in names {
                    w.str(n);
                }
                w.b(*separate);
            }
            BeginTransformFeedback(a) => u(w, 27, &[*a]),
            EndTransformFeedback => w.u8(28),
            PauseTransformFeedback => w.u8(29),
            ResumeTransformFeedback => w.u8(30),
        }
    }

    pub(crate) fn decode(r: &mut Reader) -> Result<Cmd2, Malformed> {
        use Cmd2::*;
        let op = r.u8()?;
        Ok(match op {
            0 => {
                let a = rd(r, 8)?;
                TexImage3D {
                    target: a[0],
                    level: a[1] as i32,
                    internal: a[2],
                    width: a[3] as i32,
                    height: a[4] as i32,
                    depth: a[5] as i32,
                    format: a[6],
                    ty: a[7],
                    data: r.opt()?,
                }
            }
            1 => {
                let a = rd(r, 10)?;
                TexSubImage3D {
                    target: a[0],
                    level: a[1] as i32,
                    x: a[2] as i32,
                    y: a[3] as i32,
                    z: a[4] as i32,
                    width: a[5] as i32,
                    height: a[6] as i32,
                    depth: a[7] as i32,
                    format: a[8],
                    ty: a[9],
                    data: r.bytes(MAX_PAYLOAD)?,
                }
            }
            2 => {
                let a = rd(r, 6)?;
                TexStorage { target: a[0], levels: a[1] as i32, internal: a[2], width: a[3] as i32, height: a[4] as i32, depth: a[5] as i32 }
            }
            3 => {
                let a = rd(r, 9)?;
                CopyTexSubImage3D {
                    target: a[0],
                    level: a[1] as i32,
                    xoff: a[2] as i32,
                    yoff: a[3] as i32,
                    zoff: a[4] as i32,
                    x: a[5] as i32,
                    y: a[6] as i32,
                    width: a[7] as i32,
                    height: a[8] as i32,
                }
            }
            4 => CreateSampler(rd(r, 1)?[0]),
            5 => DeleteSampler(rd(r, 1)?[0]),
            6 => {
                let a = rd(r, 2)?;
                BindSampler(a[0], a[1])
            }
            7 => {
                let a = rd(r, 3)?;
                SamplerParameterI { sampler: a[0], pname: a[1], value: a[2] as i32 }
            }
            8 => {
                let a = rd(r, 3)?;
                SamplerParameterF { sampler: a[0], pname: a[1], value: f32::from_bits(a[2]) }
            }
            9 => {
                let a = rd(r, 3)?;
                BindBufferRange { target: a[0], index: a[1], buffer: a[2], offset: r.i64()?, size: r.i64()? }
            }
            10 => {
                let a = rd(r, 3)?;
                UniformBlockBinding { program: a[0], block: a[1], binding: a[2] }
            }
            11 => {
                let a = rd(r, 2)?;
                CopyBufferSubData { read: a[0], write: a[1], read_offset: r.i64()?, write_offset: r.i64()?, size: r.i64()? }
            }
            12 => {
                let a = rd(r, 4)?;
                VertexAttribIPointer { index: a[0], size: a[1] as i32, ty: a[2], stride: a[3] as i32, offset: r.i64()? }
            }
            13 => {
                let a = rd(r, 5)?;
                VertexAttribI { index: a[0], v: [a[1], a[2], a[3], a[4]], signed: r.b()? }
            }
            14 => {
                let a = rd(r, 6)?;
                let kind = r.u8()?;
                if kind > 3 {
                    return Err(Malformed);
                }
                ClearBuffer { buffer: a[0], drawbuffer: a[1] as i32, kind, v: [a[2], a[3], a[4], a[5]] }
            }
            15 => {
                let a = rd(r, 10)?;
                let i = |k: usize| a[k] as i32;
                BlitFramebuffer { src: [i(0), i(1), i(2), i(3)], dst: [i(4), i(5), i(6), i(7)], mask: a[8], filter: a[9] }
            }
            16 => {
                let a = rd(r, 5)?;
                RenderbufferStorageMultisample { target: a[0], samples: a[1] as i32, internal: a[2], width: a[3] as i32, height: a[4] as i32 }
            }
            17 => {
                let a = rd(r, 5)?;
                FramebufferTextureLayer { target: a[0], attachment: a[1], tex: a[2], level: a[3] as i32, layer: a[4] as i32 }
            }
            18 => ReadBuffer(rd(r, 1)?[0]),
            19 => CreateQuery(rd(r, 1)?[0]),
            20 => DeleteQuery(rd(r, 1)?[0]),
            21 => {
                let a = rd(r, 2)?;
                BeginQuery(a[0], a[1])
            }
            22 => EndQuery(rd(r, 1)?[0]),
            23 => CreateTransformFeedback(rd(r, 1)?[0]),
            24 => DeleteTransformFeedback(rd(r, 1)?[0]),
            25 => BindTransformFeedback(rd(r, 1)?[0]),
            26 => {
                let a = rd(r, 2)?;
                if a[1] as usize > MAX_TF_NAMES {
                    return Err(Malformed);
                }
                let names = (0..a[1]).map(|_| r.str()).collect::<Result<Vec<_>, _>>()?;
                TransformFeedbackVaryings { program: a[0], names, separate: r.b()? }
            }
            27 => BeginTransformFeedback(rd(r, 1)?[0]),
            28 => EndTransformFeedback,
            29 => PauseTransformFeedback,
            30 => ResumeTransformFeedback,
            _ => return Err(Malformed),
        })
    }
}
