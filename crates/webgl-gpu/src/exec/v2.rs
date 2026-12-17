//! Ejecucion de lo propio de WebGL 2: subida de texturas con formato con tamano (2D, 3D y
//! matrices), bloques de uniformes, copias entre buffers, `clearBuffer*`, `blitFramebuffer` y
//! multimuestreo. Las ordenes ya estan validadas por el estado compartido.

use super::{Executor, GpuTex, Lost, d3d_format, face, io, is_cube_face};
use rsm_sys::gpu::gl::{TextureDesc, VertexFormat};
use rsm_webgl::gl::consts::*;
use rsm_webgl::gl::consts2::*;
use rsm_webgl::gl::formats2;
use rsm_webgl::gl::{Attachment, Cmd2, LinkedProgram};

/// Formato de Direct3D de un atributo entero y si hay que ensancharlo a 32 bits (Direct3D no
/// tiene enteros de 8 y 16 bits de tres componentes).
pub(super) fn int_vertex_format(ty: u32, size: u8) -> (VertexFormat, bool) {
    let direct = match ty {
        BYTE => VertexFormat::I8(size),
        UNSIGNED_BYTE => VertexFormat::U8(size),
        SHORT => VertexFormat::I16(size),
        UNSIGNED_SHORT => VertexFormat::U16(size),
        INT => VertexFormat::I32(size),
        _ => VertexFormat::U32(size),
    };
    if direct.supported() {
        return (direct, false);
    }
    let signed = matches!(ty, BYTE | SHORT | INT);
    (if signed { VertexFormat::I32(size) } else { VertexFormat::U32(size) }, true)
}

/// Copia `n` elementos de un atributo entero a enteros de 32 bits seguidos.
pub(super) fn widen_ints(data: &[u8], offset: usize, stride: usize, ty: u32, size: usize, n: usize) -> Vec<u8> {
    let tb = rsm_webgl::gl::type_bytes(ty) as usize;
    let mut out = Vec::with_capacity(n * size * 4);
    for i in 0..n {
        for c in 0..size {
            let p = offset + i * stride + c * tb;
            let v: u32 = match ty {
                BYTE => data.get(p).map_or(0, |b| *b as i8 as i32 as u32),
                UNSIGNED_BYTE => data.get(p).map_or(0, |b| *b as u32),
                SHORT => data.get(p..p + 2).map_or(0, |b| i16::from_le_bytes([b[0], b[1]]) as i32 as u32),
                UNSIGNED_SHORT => data.get(p..p + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as u32),
                _ => data.get(p..p + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            };
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    out
}

/// Escala de vecino mas cercano de una imagen (`blitFramebuffer` con tamanos distintos o volteo).
#[allow(clippy::too_many_arguments)]
fn scale_nearest(src: &[u8], sw: usize, sh: usize, bpp: usize, dw: usize, dh: usize, flip_x: bool, flip_y: bool) -> Vec<u8> {
    let mut out = vec![0u8; dw * dh * bpp];
    for y in 0..dh {
        let sy = ((y * 2 + 1) * sh / (dh * 2)).min(sh - 1);
        let sy = if flip_y { sh - 1 - sy } else { sy };
        for x in 0..dw {
            let sx = ((x * 2 + 1) * sw / (dw * 2)).min(sw - 1);
            let sx = if flip_x { sw - 1 - sx } else { sx };
            let s = (sy * sw + sx) * bpp;
            let d = (y * dw + x) * bpp;
            out[d..d + bpp].copy_from_slice(&src[s..s + bpp]);
        }
    }
    out
}

impl Executor {
    /// Sube (o pone a cero) una caja de un nivel de la textura del destino `target`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn upload_v2(
        &mut self,
        target: u32,
        level: u32,
        off: [u32; 3],
        size: [u32; 3],
        format: u32,
        ty: u32,
        data: Option<&[u8]>,
        full: bool,
    ) -> Result<(), Lost> {
        let tex = self.image_tex(target);
        self.ensure_texture(&tex)?;
        let (serial, storage) = {
            let t = tex.borrow();
            let fidx = if is_cube_face(target) { face(target) as usize } else { 0 };
            let Some(l) = t.levels.get(level as usize).and_then(|l| l[fidx]) else { return Ok(()) };
            (t.track.serial, l.storage)
        };
        let [w, h, d] = size;
        if w == 0 || h == 0 || d == 0 || storage.is_depth() {
            return Ok(());
        }
        let n = w as usize * h as usize * d as usize;
        let bytes = match data {
            Some(src) => formats2::convert(storage, format, ty, src, n),
            None if full => Some(vec![0u8; n * storage.bytes() as usize]),
            None => None,
        };
        let Some(bytes) = bytes else { return Ok(()) };
        let slice = w as usize * h as usize * storage.bytes() as usize;
        for z in 0..d {
            let layer = if is_cube_face(target) { face(target) } else { off[2] + z };
            let part = &bytes[z as usize * slice..(z as usize + 1) * slice];
            self.write_level(serial, level, layer, [off[0], off[1], w, h], part)?;
        }
        Ok(())
    }

    /// Copia los bloques de uniformes a sus buffers de constantes. Devuelve las ranuras usadas
    /// (etapa 0 vertices, 1 pixeles).
    pub(super) fn update_ubos(&mut self, lp: &LinkedProgram) -> Result<Vec<(usize, u32)>, Lost> {
        let mut used = Vec::new();
        for (k, b) in lp.prog.blocks.iter().enumerate() {
            let binding = *lp.block_bindings.get(k).unwrap_or(&0) as usize;
            let Some(ib) = self.st.v2.uniform_bindings.get(binding).cloned().flatten() else { continue };
            let serial = ib.buffer.borrow().track.serial;
            let size = (b.data_size.max(16)).div_ceil(16) * 16;
            let mut bytes = vec![0u8; size as usize];
            if let Some(g) = self.bufs.get(&serial) {
                let start = (ib.offset as usize).min(g.data.len());
                let end = (start + ib.available() as usize).min(g.data.len()).min(start + size as usize);
                bytes[..end - start].copy_from_slice(&g.data[start..end]);
            }
            for (stage, slot) in [(0usize, b.slot_vs), (1usize, b.slot_fs)] {
                let Some(slot) = slot else { continue };
                let key = (stage, slot);
                if self.ubos.get(&key).is_none_or(|x| x.size() != size) {
                    let buf = io(self.dev.buffer(size, rsm_sys::gpu::gl::BufferKind::Constant))?;
                    self.ubos.insert(key, buf);
                }
                if let Some(buf) = self.ubos.get(&key) {
                    io(self.dev.write_buffer(buf, 0, &bytes))?;
                }
                used.push(key);
            }
        }
        Ok(used)
    }

    /// Textura (serie, nivel, capa) de un adjunto.
    fn attachment_image(&mut self, a: &Attachment) -> Result<(u64, u32, u32), Lost> {
        Ok(match a {
            Attachment::Texture { tex, target, level, layer } => {
                self.ensure_texture(tex)?;
                (tex.borrow().track.serial, *level, if *target == TEXTURE_2D || is_cube_face(*target) { face(*target) } else { *layer })
            }
            Attachment::Renderbuffer(r) => (r.borrow().track.serial, 0, 0),
        })
    }

    fn gpu_tex(&self, serial: u64) -> Option<&GpuTex> {
        if serial == 0 { self.default_color.as_ref() } else { self.texs.get(&serial) }
    }

    /// Crea la textura de un renderbuffer con `samples` muestras (0 o 1: sin multimuestreo).
    pub(super) fn make_renderbuffer(&mut self, samples: u32) -> Result<(), Lost> {
        let Some(rb) = self.st.renderbuffer.clone() else { return Ok(()) };
        let r = rb.borrow();
        let serial = r.track.serial;
        self.texs.remove(&serial);
        let st = r.storage;
        if r.w == 0 || r.h == 0 {
            return Ok(());
        }
        let samples = samples.max(1);
        let sampled = !st.is_depth() && samples == 1;
        let tex = io(self.dev.texture(TextureDesc {
            array: false,
            depth: 1,
            three_d: false,
            width: r.w,
            height: r.h,
            levels: 1,
            layers: 1,
            cube: false,
            format: d3d_format(st),
            render: true,
            sampled,
            samples,
        }))?;
        let srv = if sampled { Some(io(self.dev.srv(&tex))?) } else { None };
        self.texs.insert(serial, GpuTex { tex, srv, w: r.w, h: r.h, levels: 1, storage: st, cube: false, layered: false });
        Ok(())
    }

    fn clear_buffer(&mut self, buffer: u32, drawbuffer: i32, kind: u8, v: [u32; 4]) -> Result<(), Lost> {
        let Some(t) = self.target()? else { return Ok(()) };
        match buffer {
            COLOR => {
                let Some(Some(rtv)) = t.rtvs.get(drawbuffer as usize) else { return Ok(()) };
                let rgba = match kind {
                    1 => v.map(|x| x as i32 as f32),
                    2 => v.map(|x| x as f32),
                    _ => v.map(f32::from_bits),
                };
                self.dev.clear(rtv, rgba);
            }
            _ => {
                let Some(dsv) = &t.dsv else { return Ok(()) };
                let depth = (buffer != STENCIL && t.has_depth).then(|| f32::from_bits(v[0]));
                let stencil_v = if buffer == STENCIL { v[0] } else { v[1] };
                let stencil = (buffer != DEPTH && t.has_stencil).then_some(stencil_v as i32 as u8);
                self.dev.clear_depth(dsv, depth, stencil);
            }
        }
        Ok(())
    }

    /// `blitFramebuffer` de color: resolucion de multimuestreo, copia directa o escalado de vecino
    /// mas cercano por la CPU. La profundidad y la plantilla no se copian.
    fn blit(&mut self, src: [i32; 4], dst: [i32; 4], mask: u32) -> Result<(), Lost> {
        if mask & COLOR_BUFFER_BIT == 0 {
            return Ok(());
        }
        let Some((s_serial, s_level, s_layer)) = self.read_source() else { return Ok(()) };
        // Destinos: los adjuntos de color de los enlaces de dibujo (o el lienzo).
        let mut dsts: Vec<(u64, u32, u32)> = Vec::new();
        match self.st.framebuffer.clone() {
            None => {
                if self.st.default_draw_buffer != NONE {
                    dsts.push((0, 0, 0));
                }
            }
            Some(fb) => {
                let atts: Vec<Attachment> = {
                    let f = fb.borrow();
                    f.draw_buffers.iter().filter(|d| **d != NONE).filter_map(|d| f.att[(*d - COLOR_ATTACHMENT0) as usize].clone()).collect()
                };
                for a in &atts {
                    dsts.push(self.attachment_image(a)?);
                }
            }
        }
        let (sx0, sy0, sx1, sy1) = (src[0], src[1], src[2], src[3]);
        let (dx0, dy0, dx1, dy1) = (dst[0], dst[1], dst[2], dst[3]);
        let flip_x = (sx1 < sx0) != (dx1 < dx0);
        let flip_y = (sy1 < sy0) != (dy1 < dy0);
        let (sx, sw) = (sx0.min(sx1), (sx1 - sx0).unsigned_abs());
        let (sy, sh) = (sy0.min(sy1), (sy1 - sy0).unsigned_abs());
        let (dx, dw) = (dx0.min(dx1), (dx1 - dx0).unsigned_abs());
        let (dy, dh) = (dy0.min(dy1), (dy1 - dy0).unsigned_abs());
        if sw == 0 || sh == 0 || dw == 0 || dh == 0 || sx < 0 || sy < 0 || dx < 0 || dy < 0 {
            return Ok(());
        }
        for (d_serial, d_level, d_layer) in dsts {
            let (Some(s), Some(d)) = (self.gpu_tex(s_serial), self.gpu_tex(d_serial)) else { continue };
            let (sd, dd) = (*s.tex.desc(), *d.tex.desc());
            if sd.format != dd.format {
                continue;
            }
            let same = !flip_x && !flip_y && sw == dw && sh == dh;
            if sd.samples > 1 {
                // Resolucion entera (WebGL 2 exige los mismos rectangulos y tamanos).
                if same && sd.width == dd.width && sd.height == dd.height && dd.samples == 1 {
                    io(self.dev.resolve(&d.tex, &s.tex))?;
                }
                continue;
            }
            if same {
                let _ = self.dev.copy_region(&d.tex, d_level, d_layer, dx as u32, dy as u32, &s.tex, s_level, s_layer, [sx as u32, sy as u32, sw, sh]);
                continue;
            }
            let Ok(pixels) = self.dev.read_texture(&s.tex, s_level, s_layer, [sx as u32, sy as u32, sw, sh]) else { continue };
            let bpp = sd.format.bytes() as usize;
            let out = scale_nearest(&pixels, sw as usize, sh as usize, bpp, dw as usize, dh as usize, flip_x, flip_y);
            let _ = self.dev.write_texture(&d.tex, d_level, d_layer, [dx as u32, dy as u32, dw, dh], &out, dw * bpp as u32);
        }
        Ok(())
    }

    /// Ordenes de WebGL 2 tras validarlas.
    pub(super) fn run_v2(&mut self, c: &Cmd2) -> Result<(), Lost> {
        match c {
            Cmd2::TexImage3D { target, level, width, height, depth, format, ty, data, .. } => {
                self.upload_v2(*target, *level as u32, [0, 0, 0], [*width as u32, *height as u32, *depth as u32], *format, *ty, data.as_deref(), true)?;
            }
            Cmd2::TexSubImage3D { target, level, x, y, z, width, height, depth, format, ty, data } => {
                let (o, s) = ([*x as u32, *y as u32, *z as u32], [*width as u32, *height as u32, *depth as u32]);
                self.upload_v2(*target, *level as u32, o, s, *format, *ty, Some(data), false)?;
            }
            Cmd2::TexStorage { target, .. } => {
                let tex = self.image_tex(*target);
                self.ensure_texture(&tex)?;
            }
            Cmd2::CopyTexSubImage3D { target, level, xoff, yoff, zoff, x, y, width, height } => {
                let tex = self.image_tex(*target);
                self.ensure_texture(&tex)?;
                let serial = tex.borrow().track.serial;
                self.copy_from_read(serial, *level as u32, *zoff as u32, *xoff, *yoff, *x, *y, *width, *height)?;
            }
            Cmd2::CopyBufferSubData { read, write, read_offset, write_offset, size } => {
                let (Some((rs, _)), Some((ws, _))) = (self.bound_buffer(*read), self.bound_buffer(*write)) else { return Ok(()) };
                let (ro, wo, n) = (*read_offset as usize, *write_offset as usize, *size as usize);
                let src = self.bufs.get(&rs).and_then(|g| g.data.get(ro..ro + n)).map(|s| s.to_vec());
                if let (Some(src), Some(g)) = (src, self.bufs.get_mut(&ws))
                    && let Some(dst) = g.data.get_mut(wo..wo + n)
                {
                    dst.copy_from_slice(&src);
                    g.vb_dirty = true;
                    g.ib_dirty = true;
                }
            }
            Cmd2::ClearBuffer { buffer, drawbuffer, kind, v } => self.clear_buffer(*buffer, *drawbuffer, *kind, *v)?,
            Cmd2::BlitFramebuffer { src, dst, mask, .. } => self.blit(*src, *dst, *mask)?,
            Cmd2::RenderbufferStorageMultisample { samples, .. } => {
                let n = self.st.renderbuffer.as_ref().map_or(0, |r| r.borrow().samples);
                let _ = samples;
                self.make_renderbuffer(n)?;
            }
            Cmd2::FramebufferTextureLayer { tex, .. } => {
                if let Some(t) = self.st.textures.get(tex).cloned() {
                    self.ensure_texture(&t)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}
