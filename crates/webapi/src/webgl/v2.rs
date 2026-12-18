//! `WebGL2RenderingContext`: los metodos de WebGL 1 mas los de `WebGL2RenderingContextBase`,
//! validados con el mismo estado de GL que el proceso de GPU.
//!
//! No soportado: retroalimentacion de transformaciones (`beginTransformFeedback` da
//! `INVALID_OPERATION`), buffers de pixeles (`PIXEL_PACK_BUFFER`/`PIXEL_UNPACK_BUFFER`: las
//! subidas y lecturas por desplazamiento dan `INVALID_OPERATION`), texturas comprimidas y subir
//! imagenes del DOM a texturas 3D. Las consultas de oclusion responden si hubo algun dibujo
//! mientras estaban activas (no cuentan muestras), y la sincronizacion se da por cumplida en la
//! tarea siguiente, como en Chrome.

use super::*;
use rsm_webgl::gl::formats::Storage;
use rsm_webgl::gl::{Cmd2, formats2};

/// Lo de WebGL 2 que solo vive en el renderer.
#[derive(Default)]
pub(crate) struct Extra {
    /// Tareas terminadas (las sincronizaciones y consultas se cumplen en una tarea posterior).
    pub tasks: u64,
    /// Sincronizacion -> tarea en que se creo.
    pub syncs: HashMap<u32, u64>,
    /// Consulta -> (tarea en que termino, resultado).
    pub query_results: HashMap<u32, (u64, u32)>,
    /// Hubo un dibujo desde el ultimo `beginQuery`.
    pub drew: bool,
    /// Buffers borrados que sigue teniendo un objeto de retroalimentacion: serie -> id.
    pub zombies: HashMap<u64, u32>,
}

impl Extra {
    pub fn forget(&mut self, kind: GlKind, id: u32) {
        if kind == GlKind::Sync {
            self.syncs.remove(&id);
        }
    }
}

fn err(cx: &Cx, d: u64, e: GlError) -> HostResult {
    with(cx, d, |g| {
        if !g.lost {
            g.set_error(e)
        }
    });
    UNDEF
}

/// Aplica una orden si el contexto vive. Verdadero si fue valida.
fn run(cx: &Cx, d: u64, c: Cmd) -> bool {
    with(cx, d, |g| !g.lost && g.call(c).is_ok()).unwrap_or(false)
}

fn v2need(cx: &Cx, rt: &mut Runtime, call: &CallInfo, n: usize, what: &str) -> Res<()> {
    need(cx, rt, call, n, &format!("{what}' on 'WebGL2RenderingContext"))
}

/// `srcOffset` y `srcLength` (argumentos `i` e `i + 1`) de las variantes de WebGL 2.
pub(super) fn src_range(cx: &Cx, rt: &mut Runtime, call: &CallInfo, i: usize, list: Vec<u32>, d: u64) -> Option<Vec<u32>> {
    let off = if call.args.len() > i { to_u32(cx, rt, call.arg(i)).ok()? as usize } else { 0 };
    let len = if call.args.len() > i + 1 { to_u32(cx, rt, call.arg(i + 1)).ok()? as usize } else { 0 };
    if off > list.len() || (len > 0 && off + len > list.len()) {
        err(cx, d, GlError::InvalidValue).ok();
        return None;
    }
    let end = if len == 0 { list.len() } else { off + len };
    Some(list[off..end].to_vec())
}

/// `srcOffset` y `length` (argumentos `i` e `i + 1`, en elementos) de `bufferData` y
/// `bufferSubData` de WebGL 2. En WebGL 1 (o sin ellos) los bytes enteros. `None`: error ya anotado.
pub(super) fn view_range(cx: &Cx, rt: &mut Runtime, call: &CallInfo, i: usize, view: &str, bytes: Vec<u8>, d: u64) -> Res<Option<Vec<u8>>> {
    let v2 = with(cx, d, |g| g.st.exts.webgl2).unwrap_or(false);
    if !v2 || call.args.len() <= i || view == "ArrayBuffer" {
        return Ok(Some(bytes));
    }
    let eb = elem_bytes(view);
    let off = to_u32(cx, rt, call.arg(i))? as usize * eb;
    let len = if call.args.len() > i + 1 { to_u32(cx, rt, call.arg(i + 1))? as usize * eb } else { 0 };
    if off > bytes.len() || (len > 0 && off + len > bytes.len()) {
        err(cx, d, GlError::InvalidValue)?;
        return Ok(None);
    }
    let end = if len == 0 { bytes.len() } else { off + len };
    Ok(Some(bytes[off..end].to_vec()))
}

/// Matrices dadas por filas (`transpose = true`) a columnas.
pub(super) fn transpose(kind: UKind, list: Vec<u32>) -> Vec<u32> {
    let (c, r) = match kind {
        UKind::Mat(n) => (n as usize, n as usize),
        UKind::MatCR(c, r) => (c as usize, r as usize),
        _ => return list,
    };
    let n = c * r;
    let mut out = list.clone();
    for (m, chunk) in list.chunks_exact(n).enumerate() {
        for col in 0..c {
            for row in 0..r {
                out[m * n + col * r + row] = chunk[row * c + col];
            }
        }
    }
    out
}

/// Constantes de 32 bits en el constructor y el prototipo.
fn constants32(rt: &mut Runtime, class: rsm_js::ClassId, list: &[(&str, u32)]) -> Res<()> {
    let (ctor, proto) = (rt.class_constructor(class), rt.class_prototype(class));
    for (name, v) in list {
        for o in [ctor, proto] {
            rt.define_property(o, name, Value::number(f64::from(*v)), true).map_err(|e| e.value)?;
        }
    }
    Ok(())
}

/// Sincronizacion: solo existe en el renderer.
fn create_local(cx: &Cx, rt: &mut Runtime, call: &CallInfo, kind: GlKind) -> HostResult {
    let d = this(cx, rt, call)?;
    let id = with(cx, d, |g| if g.lost { None } else { g.alloc() }).flatten();
    let Some(id) = id else { return Ok(Value::NULL) };
    with(cx, d, |g| {
        g.x2.syncs.insert(id, g.x2.tasks);
    });
    new_wrapper(cx, rt, d, kind, id)
}

/// Id de un objeto de este contexto; los ajenos o borrados dan `INVALID_OPERATION`.
fn live_id(cx: &Cx, rt: &mut Runtime, call: &CallInfo, i: usize, d: u64, kind: GlKind, what: &str) -> Res<Option<u32>> {
    let a = obj_arg(cx, rt, call.arg(i), d, kind, what)?;
    Ok(match a {
        ObjArg::Ok(id) => Some(id),
        ObjArg::Null => Some(0),
        _ => {
            err(cx, d, GlError::InvalidOperation)?;
            None
        }
    })
}

// ---- subida de texturas ----

/// Vista que exige cada tipo de datos en WebGL 2.
fn view_matches2(view: &str, ty: u32) -> bool {
    match ty {
        UNSIGNED_BYTE => matches!(view, "Uint8Array" | "Uint8ClampedArray"),
        BYTE => view == "Int8Array",
        SHORT => view == "Int16Array",
        INT => view == "Int32Array",
        UNSIGNED_SHORT | UNSIGNED_SHORT_5_6_5 | UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 | HALF_FLOAT => view == "Uint16Array",
        UNSIGNED_INT | UNSIGNED_INT_2_10_10_10_REV | UNSIGNED_INT_10F_11F_11F_REV | UNSIGNED_INT_5_9_9_9_REV | UNSIGNED_INT_24_8 => view == "Uint32Array",
        FLOAT => view == "Float32Array",
        _ => false,
    }
}

fn elem_bytes(view: &str) -> usize {
    match view {
        "Int16Array" | "Uint16Array" => 2,
        "Int32Array" | "Uint32Array" | "Float32Array" => 4,
        "Float64Array" | "BigInt64Array" | "BigUint64Array" => 8,
        _ => 1,
    }
}

/// Parametros de desempaquetado (`UNPACK_*`) de WebGL 2.
struct Unpack {
    align: usize,
    row_length: usize,
    image_height: usize,
    skip_pixels: usize,
    skip_rows: usize,
    skip_images: usize,
    flip: bool,
    premul: bool,
}

fn unpack_params(g: &GlCtx) -> Unpack {
    let p = |k: u32| g.st.v2.pixel_store.get(&k).copied().unwrap_or(0).max(0) as usize;
    Unpack {
        align: g.st.unpack_alignment as usize,
        row_length: p(UNPACK_ROW_LENGTH),
        image_height: p(UNPACK_IMAGE_HEIGHT),
        skip_pixels: p(UNPACK_SKIP_PIXELS),
        skip_rows: p(UNPACK_SKIP_ROWS),
        skip_images: p(UNPACK_SKIP_IMAGES),
        flip: g.st.unpack_flip_y,
        premul: g.st.unpack_premultiply,
    }
}

/// Copia `w x h x d` texels de `src` con los parametros de desempaquetado, sin relleno.
fn unpack_box(src: &[u8], tb: usize, w: usize, h: usize, d: usize, u: &Unpack) -> Option<Vec<u8>> {
    if w == 0 || h == 0 || d == 0 {
        return Some(Vec::new());
    }
    let row_px = if u.row_length > 0 { u.row_length } else { w };
    let img_rows = if u.image_height > 0 { u.image_height } else { h };
    let row_bytes = row_px.checked_mul(tb)?;
    let stride = row_bytes.div_ceil(u.align) * u.align;
    let image = stride.checked_mul(img_rows)?;
    let start = u.skip_images.checked_mul(image)?.checked_add(u.skip_rows.checked_mul(stride)?)?.checked_add(u.skip_pixels.checked_mul(tb)?)?;
    let last = start.checked_add((d - 1).checked_mul(image)?)?.checked_add((h - 1).checked_mul(stride)?)?.checked_add(w * tb)?;
    if last > src.len() {
        return None;
    }
    let mut out = Vec::with_capacity(w * h * d * tb);
    for z in 0..d {
        for y in 0..h {
            let sy = if u.flip { h - 1 - y } else { y };
            let at = start + z * image + sy * stride;
            out.extend_from_slice(&src[at..at + w * tb]);
        }
    }
    Some(out)
}

/// WebGL 2 (5.35): la fila (o la imagen en 3D) que se lee cabe en `UNPACK_ROW_LENGTH` (o
/// `UNPACK_IMAGE_HEIGHT`), que valen el ancho (o el alto) si son 0.
fn unpack_fits(u: &Unpack, w: i32, h: i32, three: bool) -> bool {
    let (w, h) = (w.max(0) as usize, h.max(0) as usize);
    let row = if u.row_length > 0 { u.row_length } else { w };
    let rows = if u.image_height > 0 { u.image_height } else { h };
    u.skip_pixels + w <= row && (!three || u.skip_rows + h <= rows)
}

/// RGBA8 de una imagen del DOM al formato y tipo pedidos (WebGL 2).
fn convert_rgba2(rgba: &[u8], w: usize, h: usize, format: u32, ty: u32, flip: bool, premul: bool) -> Option<Vec<u8>> {
    if matches!(ty, UNSIGNED_SHORT_5_6_5 | UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1)
        || matches!(format, LUMINANCE | LUMINANCE_ALPHA | ALPHA) && ty == UNSIGNED_BYTE
    {
        return convert_rgba(rgba, w, h, format, ty, flip, premul);
    }
    // Empaquetados de 32 bits: se pasa por reales (o enteros de 10 y 2 bits) y se empaqueta.
    if matches!(ty, UNSIGNED_INT_2_10_10_10_REV | UNSIGNED_INT_10F_11F_11F_REV | UNSIGNED_INT_5_9_9_9_REV) {
        let mut out = Vec::with_capacity(w * h * 4);
        let mut floats = Vec::with_capacity(w * h * 12);
        for y in 0..h {
            let sy = if flip { h - 1 - y } else { y };
            for p in rgba.get(sy * w * 4..(sy + 1) * w * 4)?.as_chunks::<4>().0 {
                let a = p[3] as u32;
                let pm = |c: u8| if premul { (c as u32 * a + 127) / 255 } else { c as u32 };
                let (r, g, b) = (pm(p[0]), pm(p[1]), pm(p[2]));
                if ty == UNSIGNED_INT_2_10_10_10_REV {
                    let q = |v: u32, max: u32| (v * max + 127) / 255;
                    out.extend_from_slice(&(q(r, 1023) | (q(g, 1023) << 10) | (q(b, 1023) << 20) | (q(a, 3) << 30)).to_le_bytes());
                } else {
                    for c in [r, g, b] {
                        floats.extend_from_slice(&(c as f32 / 255.0).to_le_bytes());
                    }
                }
            }
        }
        if ty == UNSIGNED_INT_2_10_10_10_REV {
            return Some(out);
        }
        let st = if ty == UNSIGNED_INT_10F_11F_11F_REV { Storage::R11G11B10F } else { Storage::Rgb9E5 };
        return formats2::convert(st, RGB, FLOAT, &floats, w * h);
    }
    let pick: &[usize] = match format {
        RED | RED_INTEGER | LUMINANCE => &[0],
        RG | RG_INTEGER => &[0, 1],
        RGB | RGB_INTEGER => &[0, 1, 2],
        RGBA | RGBA_INTEGER => &[0, 1, 2, 3],
        LUMINANCE_ALPHA => &[0, 3],
        ALPHA => &[3],
        _ => return None,
    };
    let mut out = Vec::new();
    for y in 0..h {
        let sy = if flip { h - 1 - y } else { y };
        for p in rgba.get(sy * w * 4..(sy + 1) * w * 4)?.as_chunks::<4>().0 {
            let a = p[3];
            let pm = |c: u8| if premul { ((c as u32 * a as u32 + 127) / 255) as u8 } else { c };
            let c = [pm(p[0]), pm(p[1]), pm(p[2]), a];
            for &k in pick {
                let v = c[k];
                match ty {
                    UNSIGNED_BYTE | BYTE => out.push(v),
                    HALF_FLOAT => out.extend_from_slice(&formats2::f32_to_f16(v as f32 / 255.0).to_le_bytes()),
                    FLOAT => out.extend_from_slice(&(v as f32 / 255.0).to_le_bytes()),
                    UNSIGNED_SHORT | SHORT => out.extend_from_slice(&(v as u16).to_le_bytes()),
                    UNSIGNED_INT | INT => out.extend_from_slice(&(v as u32).to_le_bytes()),
                    _ => return None,
                }
            }
        }
    }
    Some(out)
}

/// `texImage2D`, `texSubImage2D`, `texImage3D` y `texSubImage3D` de WebGL 2, en todas sus formas.
fn tex_upload(cx: &Cx, rt: &mut Runtime, call: &CallInfo, three: bool, sub: bool) -> HostResult {
    let what = match (three, sub) {
        (false, false) => "texImage2D",
        (false, true) => "texSubImage2D",
        (true, false) => "texImage3D",
        (true, true) => "texSubImage3D",
    };
    let d = this(cx, rt, call)?;
    let argc = call.args.len();
    let target = a_u32(cx, rt, call, 0)?;
    let level = a_i32(cx, rt, call, 1)?;
    // Forma corta de WebGL 1: (target, level, [x, y,] internal|format, type, source).
    let short = !three && ((!sub && argc == 6) || (sub && argc == 7));
    if argc < 6 {
        return Err(cx.type_error(rt, &format!("Failed to execute '{what}' on 'WebGL2RenderingContext': 6 arguments required, but only {argc} present.")));
    }
    let (mut x, mut y, mut z, mut internal) = (0, 0, 0, 0);
    let (mut w, mut h, mut depth) = (0i32, 0i32, 1i32);
    let (format, ty, src_i);
    if short {
        if sub {
            x = a_i32(cx, rt, call, 2)?;
            y = a_i32(cx, rt, call, 3)?;
        } else {
            internal = a_u32(cx, rt, call, 2)?;
        }
        let o = if sub { 4 } else { 3 };
        format = a_u32(cx, rt, call, o)?;
        ty = a_u32(cx, rt, call, o + 1)?;
        src_i = o + 2;
    } else {
        let mut i = 2;
        if sub {
            x = a_i32(cx, rt, call, i)?;
            y = a_i32(cx, rt, call, i + 1)?;
            i += 2;
            if three {
                z = a_i32(cx, rt, call, i)?;
                i += 1;
            }
        } else {
            internal = a_u32(cx, rt, call, i)?;
            i += 1;
        }
        w = a_i32(cx, rt, call, i)?;
        h = a_i32(cx, rt, call, i + 1)?;
        i += 2;
        if three {
            depth = a_i32(cx, rt, call, i)?;
            i += 1;
        }
        if !sub {
            if a_i32(cx, rt, call, i)? != 0 {
                return err(cx, d, GlError::InvalidValue);
            }
            i += 1;
        }
        format = a_u32(cx, rt, call, i)?;
        ty = a_u32(cx, rt, call, i + 1)?;
        src_i = i + 2;
    }
    let src = call.arg(src_i);
    let (u, pbo) = with(cx, d, |g| (unpack_params(g), g.st.v2.bound.contains_key(&PIXEL_UNPACK_BUFFER)))
        .unwrap_or((Unpack { align: 4, row_length: 0, image_height: 0, skip_pixels: 0, skip_rows: 0, skip_images: 0, flip: false, premul: false }, false));
    if w < 0 || h < 0 || depth < 0 {
        return err(cx, d, GlError::InvalidValue);
    }
    let data: Option<Vec<u8>> = if src.as_number().is_some() && !short {
        // Desde el buffer de pixeles enlazado, a partir del desplazamiento.
        if !pbo || tf_conflict(cx, d, PIXEL_UNPACK_BUFFER) {
            return err(cx, d, GlError::InvalidOperation);
        }
        let off = a_i64(cx, rt, call, src_i)?;
        if off < 0 {
            return err(cx, d, GlError::InvalidValue);
        }
        if u.flip || u.premul || !unpack_fits(&u, w, h, three) {
            return err(cx, d, GlError::InvalidOperation);
        }
        if !formats2::known_format(format) || !formats2::known_type(ty) {
            return err(cx, d, GlError::InvalidEnum);
        }
        let Some(tb) = formats2::texel_bytes(format, ty) else { return err(cx, d, GlError::InvalidOperation) };
        let bytes = with(cx, d, |g| {
            let (serial, size) = g.st.v2.bound.get(&PIXEL_UNPACK_BUFFER).map(|b| (b.borrow().track.serial, b.borrow().size as u64))?;
            if off as u64 > size || !g.send() {
                return None;
            }
            if off as u64 == size {
                return Some(Vec::new());
            }
            g.backend.as_mut().and_then(|be| be.read_buffer(serial, off as u32, (size - off as u64) as u32))
        })
        .flatten();
        let Some(bytes) = bytes else { return err(cx, d, GlError::InvalidOperation) };
        match unpack_box(&bytes, tb as usize, w as usize, h as usize, depth as usize, &Unpack { flip: false, premul: false, ..u }) {
            Some(v) => Some(v),
            None => return err(cx, d, GlError::InvalidOperation),
        }
    } else if src.is_nullish() {
        if sub || short {
            return Err(cx.type_error(rt, &format!("Failed to execute '{what}' on 'WebGL2RenderingContext': parameter is not of type 'ArrayBufferView'.")));
        }
        if pbo {
            return err(cx, d, GlError::InvalidOperation);
        }
        None
    } else if let Some(view) = rt.typed_array_type(src).filter(|_| !short) {
        if pbo {
            return err(cx, d, GlError::InvalidOperation);
        }
        if !formats2::known_format(format) || !formats2::known_type(ty) {
            return err(cx, d, GlError::InvalidEnum);
        }
        if !view_matches2(view, ty) {
            return err(cx, d, GlError::InvalidOperation);
        }
        if three && (u.flip || u.premul) {
            return err(cx, d, GlError::InvalidOperation);
        }
        if !unpack_fits(&u, w, h, three) {
            return err(cx, d, GlError::InvalidOperation);
        }
        let bytes = rt.buffer_bytes(src).map(<[u8]>::to_vec).unwrap_or_default();
        let off = if call.args.len() > src_i + 1 { to_u32(cx, rt, call.arg(src_i + 1))? as usize * elem_bytes(view) } else { 0 };
        if off > bytes.len() {
            return err(cx, d, GlError::InvalidValue);
        }
        let Some(tb) = formats2::texel_bytes(format, ty) else { return err(cx, d, GlError::InvalidOperation) };
        match unpack_box(&bytes[off..], tb as usize, w as usize, h as usize, depth as usize, &u) {
            Some(mut v) => {
                if u.premul {
                    premultiply_packed(&mut v, ty);
                }
                if u.premul && ty == UNSIGNED_BYTE && matches!(format, RGBA | LUMINANCE_ALPHA) {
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
            None => return err(cx, d, GlError::InvalidOperation),
        }
    } else {
        // Imagen, lienzo, video o ImageData.
        if pbo {
            return err(cx, d, GlError::InvalidOperation);
        }
        if short && !sub && u.skip_pixels == 0 && u.skip_rows == 0 && video_gpu_upload(cx, rt, d, src, target, level, internal, format, ty, u.flip) {
            return UNDEF;
        }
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
                                "Failed to execute '{what}' on 'WebGL2RenderingContext': The image element contains cross-origin data, and may not be loaded."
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
        // Un `ImageBitmap` de un `ImageData` sin premultiplicar conserva el color donde el alfa es 0.
        let rgba = match crate::canvas::bitmap_premul(cx, rt, src).and_then(|b| b.1) {
            Some(s) if s.len() == rgba.len() => s.as_ref().clone(),
            _ => rgba,
        };
        if !formats2::known_format(format) || !formats2::known_type(ty) {
            return err(cx, d, GlError::InvalidEnum);
        }
        if short {
            w = sw as i32;
            h = sh as i32;
        }
        let bm = crate::canvas::bitmap_premul(cx, rt, src);
        let (flip, premul) = match &bm {
            Some((p, _)) => (false, *p == Some(true)),
            None => (u.flip, u.premul),
        };
        // Se voltea la imagen entera y despues se toma el rectangulo de `UNPACK_SKIP_*`; en 3D,
        // `depth` imagenes de `UNPACK_IMAGE_HEIGHT` filas una debajo de otra.
        let (cw, ch, cd) = (w as usize, h as usize, depth.max(1) as usize);
        let img_rows = if three && u.image_height > 0 { u.image_height } else { ch };
        let (sw, sh) = (sw as usize, sh as usize);
        if u.skip_pixels + cw > sw || u.skip_rows + (cd - 1) * img_rows + ch > sh {
            return err(cx, d, GlError::InvalidOperation);
        }
        let mut crop = Vec::with_capacity(cw * ch * cd * 4);
        for z in 0..cd {
            for r in 0..ch {
                let row = u.skip_rows + z * img_rows + r;
                let src_row = if flip { sh - 1 - row } else { row };
                let at = (src_row * sw + u.skip_pixels) * 4;
                crop.extend_from_slice(&rgba[at..at + cw * 4]);
            }
        }
        match convert_rgba2(&crop, cw, ch * cd, format, ty, false, premul) {
            Some(v) => Some(v),
            None => return err(cx, d, GlError::InvalidOperation),
        }
    };
    let cmd = match (three, sub) {
        (false, false) => Cmd::TexImage2D { target, level, internal, width: w, height: h, format, ty, data },
        (false, true) => Cmd::TexSubImage2D { target, level, x, y, width: w, height: h, format, ty, data: data.unwrap_or_default() },
        (true, false) => Cmd::V2(Cmd2::TexImage3D { target, level, internal, width: w, height: h, depth, format, ty, data }),
        (true, true) => Cmd::V2(Cmd2::TexSubImage3D { target, level, x, y, z, width: w, height: h, depth, format, ty, data: data.unwrap_or_default() }),
    };
    run(cx, d, cmd);
    UNDEF
}

// ---- lectura de pixeles ----

/// Pixeles del almacenamiento `st` (filas seguidas) al formato canonico de `readPixels`.
fn storage_to_read(st: Storage, data: &[u8], format: u32, ty: u32) -> Option<Vec<u8>> {
    let bpp = st.bytes() as usize;
    let n = data.len() / bpp;
    let mut out = Vec::new();
    let comps = st.comps() as usize;
    for i in 0..n {
        let p = &data[i * bpp..(i + 1) * bpp];
        match (format, ty) {
            (RGBA, UNSIGNED_BYTE) => match st {
                Storage::Rgba8 | Storage::Srgb8A8 => out.extend_from_slice(p),
                Storage::R8 => out.extend_from_slice(&[p[0], 0, 0, 255]),
                Storage::Rg8 => out.extend_from_slice(&[p[0], p[1], 0, 255]),
                Storage::Rgb10A2 => {
                    let v = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
                    let c = |s: u32| (((v >> s) & 0x3ff) * 255 / 1023) as u8;
                    out.extend_from_slice(&[c(0), c(10), c(20), ((v >> 30) * 85) as u8]);
                }
                _ => return None,
            },
            (RGBA, UNSIGNED_INT_2_10_10_10_REV) => out.extend_from_slice(p),
            (RGBA_INTEGER, INT | UNSIGNED_INT) => {
                let size = bpp / comps;
                let signed = st.is_signed_integer();
                let mut v = [0u32, 0, 0, 1];
                if st == Storage::Rgb10A2U {
                    let x = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
                    v = [x & 0x3ff, (x >> 10) & 0x3ff, (x >> 20) & 0x3ff, x >> 30];
                } else {
                    for (k, c) in v.iter_mut().enumerate().take(comps) {
                        let b = &p[k * size..(k + 1) * size];
                        *c = match (size, signed) {
                            (1, true) => b[0] as i8 as i32 as u32,
                            (1, false) => b[0] as u32,
                            (2, true) => i16::from_le_bytes([b[0], b[1]]) as i32 as u32,
                            (2, false) => u16::from_le_bytes([b[0], b[1]]) as u32,
                            _ => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                        };
                    }
                }
                for c in v {
                    out.extend_from_slice(&c.to_le_bytes());
                }
            }
            (RGBA, FLOAT) => {
                let mut v = [0.0f32, 0.0, 0.0, 1.0];
                match st {
                    Storage::R16F | Storage::Rg16F | Storage::Rgba16F => {
                        for (k, c) in v.iter_mut().enumerate().take(comps) {
                            *c = formats2::f16_to_f32(u16::from_le_bytes([p[k * 2], p[k * 2 + 1]]));
                        }
                    }
                    Storage::R32F | Storage::Rg32F | Storage::Rgba32F => {
                        for (k, c) in v.iter_mut().enumerate().take(comps) {
                            *c = f32::from_le_bytes([p[k * 4], p[k * 4 + 1], p[k * 4 + 2], p[k * 4 + 3]]);
                        }
                    }
                    Storage::R11G11B10F => {
                        let x = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
                        let h = |bits: u32, mant: u32| formats2::f16_to_f32((bits << (10 - mant)) as u16);
                        v = [h(x & 0x7ff, 6), h((x >> 11) & 0x7ff, 6), h((x >> 22) & 0x3ff, 5), 1.0];
                    }
                    _ => return None,
                }
                for c in v {
                    out.extend_from_slice(&c.to_le_bytes());
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

fn read_pixels2(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    v2need(cx, rt, call, 7, "readPixels")?;
    let x = a_i32(cx, rt, call, 0)?;
    let y = a_i32(cx, rt, call, 1)?;
    let w = a_i32(cx, rt, call, 2)?;
    let h = a_i32(cx, rt, call, 3)?;
    let format = a_u32(cx, rt, call, 4)?;
    let ty = a_u32(cx, rt, call, 5)?;
    let dst = call.arg(6);
    let pbo = with(cx, d, |g| g.st.v2.bound.contains_key(&PIXEL_PACK_BUFFER)).unwrap_or(false);
    // A un buffer de pixeles (`PIXEL_PACK_BUFFER`) con un desplazamiento, o a una vista.
    let pbo_off = if dst.as_number().is_some() { Some(a_i64(cx, rt, call, 6)?) } else { None };
    let view = match pbo_off {
        Some(off) => {
            if !pbo || tf_conflict(cx, d, PIXEL_PACK_BUFFER) {
                return err(cx, d, GlError::InvalidOperation);
            }
            if off < 0 {
                return err(cx, d, GlError::InvalidValue);
            }
            ""
        }
        None => {
            let Some(view) = rt.typed_array_type(dst) else {
                return Err(cx.type_error(rt, "Failed to execute 'readPixels' on 'WebGL2RenderingContext': parameter 7 is not of type 'ArrayBufferView'."));
            };
            if pbo {
                return err(cx, d, GlError::InvalidOperation);
            }
            view
        }
    };
    let dst_off = match pbo_off {
        Some(o) => o as usize,
        None if call.args.len() > 7 => to_u32(cx, rt, call.arg(7))? as usize * elem_bytes(view),
        None => 0,
    };
    let res = with(cx, d, |g| {
        if g.lost {
            return None;
        }
        if let Err(e) = g.st.check_read_pixels(w, h, format, ty) {
            g.set_error(e);
            return None;
        }
        if !view.is_empty() && !view_matches2(view, ty) {
            g.set_error(GlError::InvalidOperation);
            return None;
        }
        let tb = formats2::texel_bytes(format, ty)? as usize;
        let p = |k: u32| g.st.v2.pixel_store.get(&k).copied().unwrap_or(0).max(0) as usize;
        let (row_len, skip_rows, skip_px) = (p(PACK_ROW_LENGTH), p(PACK_SKIP_ROWS), p(PACK_SKIP_PIXELS));
        if row_len > 0 && row_len < w as usize + skip_px {
            g.set_error(GlError::InvalidOperation);
            return None;
        }
        let row = w as usize * tb;
        let row_px = if row_len > 0 { row_len } else { w as usize };
        let align = g.st.pack_alignment as usize;
        let stride = (row_px * tb).div_ceil(align) * align;
        let start = skip_rows * stride + skip_px * tb;
        let need = if h == 0 || w == 0 { 0 } else { start + stride * (h as usize - 1) + row };
        let pack = g.st.v2.bound.get(&PIXEL_PACK_BUFFER).filter(|_| pbo_off.is_some()).map(|b| (b.borrow().track.serial, b.borrow().size as u64));
        let pack_serial = match pack {
            Some((_, size)) if dst_off as u64 + need as u64 > size => {
                g.set_error(GlError::InvalidOperation);
                return None;
            }
            Some((serial, _)) => Some(serial),
            None => None,
        };
        if !g.send() {
            return None;
        }
        let st = g.st.read_format().map(|r| r.0)?;
        let no_alpha = g.st.read_framebuffer.is_none() && !g.attrs.alpha;
        let px = if w == 0 || h == 0 { None } else { g.backend.as_mut().and_then(|b| b.read_pixels(x, y, w as u32, h as u32)) };
        let (rw, rh) = g.st.read_size();
        // Columnas y filas dentro del destino de lectura: lo de fuera no se escribe.
        let cols = ((x.max(0) as i64 - x as i64) as usize, ((x as i64 + w as i64).min(rw as i64) - x as i64).max(0) as usize);
        let rows_in = ((y.max(0) as i64 - y as i64) as usize, ((y as i64 + h as i64).min(rh as i64) - y as i64).max(0) as usize);
        Some((px, st, row, stride, start, need, no_alpha, pack_serial, cols, rows_in, tb))
    })
    .flatten();
    let Some((px, st, row, stride, start, need, no_alpha, pack_serial, cols, rows_in, tb)) = res else { return UNDEF };
    let copy_row = |dst: &mut [u8], src: &[u8]| {
        if cols.1 > cols.0 {
            dst[cols.0 * tb..cols.1 * tb].copy_from_slice(&src[cols.0 * tb..cols.1 * tb]);
        }
    };
    if with(cx, d, |g| g.lost).unwrap_or(false) {
        lose(cx, rt, d, false);
        return UNDEF;
    }
    if pack_serial.is_none() {
        let len = rt.buffer_bytes(dst).map_or(0, |b| b.len());
        if dst_off > len || len - dst_off < need {
            return err(cx, d, GlError::InvalidOperation);
        }
    }
    let Some(px) = px else { return UNDEF };
    let Some(mut rows) = storage_to_read(st, &px.data, format, ty) else { return UNDEF };
    if format == RGBA && ty == UNSIGNED_BYTE {
        if no_alpha {
            for p in rows.as_chunks_mut::<4>().0 {
                p[3] = 255;
            }
        }
        if let Some(key) = crate::canvas::noise_key(cx) {
            crate::canvas_style::perturb(&mut rows, key, x, y, w as u32);
        }
    }
    if rows.len() < row * h as usize {
        return UNDEF;
    }
    if let Some(serial) = pack_serial {
        // Al buffer: se conserva lo que hay entre filas y se escribe con `bufferSubData`.
        if need == 0 {
            return UNDEF;
        }
        let Some(mut bytes) = with(cx, d, |g| g.backend.as_mut().and_then(|b| b.read_buffer(serial, dst_off as u32, need as u32))).flatten() else {
            return UNDEF;
        };
        for r in rows_in.0..rows_in.1 {
            let at = start + r * stride;
            copy_row(&mut bytes[at..at + row], &rows[r * row..(r + 1) * row]);
        }
        run(cx, d, Cmd::BufferSubData { target: PIXEL_PACK_BUFFER, offset: dst_off as u32, data: bytes });
        return UNDEF;
    }
    if let Some(out) = rt.buffer_bytes_mut(dst) {
        for r in rows_in.0..rows_in.1 {
            let at = dst_off + start + r * stride;
            copy_row(&mut out[at..at + row], &rows[r * row..(r + 1) * row]);
        }
    }
    UNDEF
}

// ---- getParameter ----

fn obj_by_serial(g: &GlCtx, kind: GlKind, serial: Option<u64>) -> Out {
    let Some(serial) = serial else { return Out::Null };
    let id = match kind {
        GlKind::Buffer => g.st.buffers.iter().find(|(_, b)| b.borrow().track.serial == serial).map(|x| *x.0).or_else(|| g.x2.zombies.get(&serial).copied()),
        GlKind::Texture => g.st.textures.iter().find(|(_, b)| b.borrow().track.serial == serial).map(|x| *x.0),
        GlKind::Framebuffer => g.st.framebuffers.iter().find(|(_, b)| b.borrow().track.serial == serial).map(|x| *x.0),
        GlKind::Sampler => g.st.v2.samplers.iter().find(|(_, b)| b.borrow().track.serial == serial).map(|x| *x.0),
        GlKind::Query => g.st.v2.queries.iter().find(|(_, b)| b.borrow().track.serial == serial).map(|x| *x.0),
        GlKind::VertexArray => g.st.vaos.iter().find(|(_, b)| b.borrow().track.as_ref().is_some_and(|t| t.serial == serial)).map(|x| *x.0),
        _ => None,
    };
    id.map_or(Out::Null, |i| Out::Obj(kind, i))
}

/// `getParameter` de lo que cambia o anade WebGL 2. `None`: lo resuelve el de WebGL 1.
pub(super) fn parameter2(g: &mut GlCtx, p: u32) -> Option<Out> {
    let s = &g.st;
    let ps = |k: u32| Out::Num(s.v2.pixel_store.get(&k).copied().unwrap_or(0) as f64);
    let buf = |t: u32| obj_by_serial(g, GlKind::Buffer, s.v2.bound.get(&t).map(|b| b.borrow().track.serial));
    Some(match p {
        VERSION => Out::Str("WebGL 2.0 (OpenGL ES 3.0 Chromium)".into()),
        SHADING_LANGUAGE_VERSION => Out::Str("WebGL GLSL ES 3.00 (OpenGL ES GLSL ES 3.0 Chromium)".into()),
        MAX_3D_TEXTURE_SIZE => Out::Num(caps::MAX_3D_TEXTURE_SIZE as f64),
        MAX_ARRAY_TEXTURE_LAYERS => Out::Num(caps::MAX_ARRAY_TEXTURE_LAYERS as f64),
        MAX_COLOR_ATTACHMENTS => Out::Num(caps::MAX_COLOR_ATTACHMENTS as f64),
        MAX_DRAW_BUFFERS => Out::Num(caps::MAX_DRAW_BUFFERS as f64),
        MAX_COMBINED_UNIFORM_BLOCKS => Out::Num(24.0),
        MAX_VERTEX_UNIFORM_BLOCKS | MAX_FRAGMENT_UNIFORM_BLOCKS => Out::Num(12.0),
        MAX_UNIFORM_BUFFER_BINDINGS => Out::Num(caps::MAX_UNIFORM_BUFFER_BINDINGS as f64),
        MAX_UNIFORM_BLOCK_SIZE => Out::Num(caps::MAX_UNIFORM_BLOCK_SIZE as f64),
        UNIFORM_BUFFER_OFFSET_ALIGNMENT => Out::Num(gl::UNIFORM_BUFFER_OFFSET_ALIGNMENT as f64),
        MAX_VERTEX_UNIFORM_COMPONENTS => Out::Num((caps::MAX_VERTEX_UNIFORM_VECTORS * 4) as f64),
        MAX_FRAGMENT_UNIFORM_COMPONENTS => Out::Num((caps::MAX_FRAGMENT_UNIFORM_VECTORS * 4) as f64),
        MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS => Out::Num((caps::MAX_VERTEX_UNIFORM_VECTORS * 4 + 12 * 16384) as f64),
        MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS => Out::Num((caps::MAX_FRAGMENT_UNIFORM_VECTORS * 4 + 12 * 16384) as f64),
        MAX_VARYING_COMPONENTS => Out::Num((caps::MAX_VARYING_VECTORS * 4) as f64),
        MAX_VERTEX_OUTPUT_COMPONENTS => Out::Num(caps::MAX_VERTEX_OUTPUT_COMPONENTS as f64),
        MAX_FRAGMENT_INPUT_COMPONENTS => Out::Num(caps::MAX_FRAGMENT_INPUT_COMPONENTS as f64),
        MIN_PROGRAM_TEXEL_OFFSET => Out::Num(caps::MIN_PROGRAM_TEXEL_OFFSET as f64),
        MAX_PROGRAM_TEXEL_OFFSET => Out::Num(caps::MAX_PROGRAM_TEXEL_OFFSET as f64),
        MAX_SAMPLES => Out::Num(caps::MAX_SAMPLES as f64),
        MAX_ELEMENT_INDEX => Out::Num(4294967295.0),
        MAX_ELEMENTS_INDICES | MAX_ELEMENTS_VERTICES => Out::Num(2147483647.0),
        MAX_SERVER_WAIT_TIMEOUT => Out::Num(0.0),
        MAX_CLIENT_WAIT_TIMEOUT_WEBGL => Out::Num(0.0),
        MAX_TEXTURE_LOD_BIAS => Out::Num(2.0),
        MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS => Out::Num(64.0),
        MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS => Out::Num(4.0),
        MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS => Out::Num(4.0),
        PACK_ROW_LENGTH | PACK_SKIP_PIXELS | PACK_SKIP_ROWS | UNPACK_ROW_LENGTH | UNPACK_IMAGE_HEIGHT | UNPACK_SKIP_PIXELS | UNPACK_SKIP_ROWS
        | UNPACK_SKIP_IMAGES => ps(p),
        RASTERIZER_DISCARD => Out::Bool(s.caps.rasterizer_discard),
        FRAGMENT_SHADER_DERIVATIVE_HINT => Out::Num(s.hint_derivative as f64),
        COPY_READ_BUFFER_BINDING => buf(COPY_READ_BUFFER),
        COPY_WRITE_BUFFER_BINDING => buf(COPY_WRITE_BUFFER),
        PIXEL_PACK_BUFFER_BINDING => buf(PIXEL_PACK_BUFFER),
        PIXEL_UNPACK_BUFFER_BINDING => buf(PIXEL_UNPACK_BUFFER),
        UNIFORM_BUFFER_BINDING => buf(UNIFORM_BUFFER),
        TRANSFORM_FEEDBACK_BUFFER_BINDING => buf(TRANSFORM_FEEDBACK_BUFFER),
        TRANSFORM_FEEDBACK_BINDING => match s.v2.tfs.iter().find(|(_, t)| Rc::ptr_eq(t, &s.v2.tf)) {
            Some((id, _)) => Out::Obj(GlKind::TransformFeedback, *id),
            None => Out::Null,
        },
        TRANSFORM_FEEDBACK_ACTIVE => Out::Bool(s.v2.tf.borrow().active),
        TRANSFORM_FEEDBACK_PAUSED => Out::Bool(s.v2.tf.borrow().paused),
        VERTEX_ARRAY_BINDING => obj_by_serial(g, GlKind::VertexArray, s.vao.as_ref().and_then(|v| v.borrow().track.as_ref().map(|t| t.serial))),
        DRAW_FRAMEBUFFER_BINDING => obj_by_serial(g, GlKind::Framebuffer, s.framebuffer.as_ref().map(|f| f.borrow().track.serial)),
        READ_FRAMEBUFFER_BINDING => obj_by_serial(g, GlKind::Framebuffer, s.read_framebuffer.as_ref().map(|f| f.borrow().track.serial)),
        READ_BUFFER => Out::Num(match &s.read_framebuffer {
            None => s.read_buffer,
            Some(f) => f.borrow().read_buffer,
        } as f64),
        SAMPLER_BINDING => {
            obj_by_serial(g, GlKind::Sampler, s.v2.unit_samplers.get(s.active_unit as usize).cloned().flatten().map(|x| x.borrow().track.serial))
        }
        TEXTURE_BINDING_3D => obj_by_serial(g, GlKind::Texture, s.units[s.active_unit as usize][2].as_ref().map(|t| t.borrow().track.serial)),
        TEXTURE_BINDING_2D_ARRAY => obj_by_serial(g, GlKind::Texture, s.units[s.active_unit as usize][3].as_ref().map(|t| t.borrow().track.serial)),
        x if (DRAW_BUFFER0..DRAW_BUFFER0 + 8).contains(&x) => {
            let i = (x - DRAW_BUFFER0) as usize;
            Out::Num(match &s.framebuffer {
                None if i == 0 => s.default_draw_buffer,
                None => NONE,
                Some(f) => f.borrow().draw_buffers[i],
            } as f64)
        }
        IMPLEMENTATION_COLOR_READ_FORMAT => match s.read_pixels_format() {
            Some((f, _)) => Out::Num(f as f64),
            None => {
                g.set_error(GlError::InvalidOperation);
                Out::Null
            }
        },
        IMPLEMENTATION_COLOR_READ_TYPE => match s.read_pixels_format() {
            Some((_, t)) => Out::Num(t as f64),
            None => {
                g.set_error(GlError::InvalidOperation);
                Out::Null
            }
        },
        _ => return None,
    })
}

// ---- bloques de uniformes ----

fn linked(g: &GlCtx, program: u32) -> Option<Rc<std::cell::RefCell<gl::LinkedProgram>>> {
    g.st.programs.get(&program)?.borrow().linked.clone()
}

fn program_arg(cx: &Cx, rt: &mut Runtime, call: &CallInfo, d: u64, what: &str) -> Res<Option<u32>> {
    let a = obj_arg(cx, rt, call.arg(0), d, GlKind::Program, what)?;
    Ok(match a {
        ObjArg::Ok(id) => Some(id),
        ObjArg::Null => {
            return Err(cx.type_error(rt, &format!("Failed to execute '{what}' on 'WebGL2RenderingContext': parameter 1 is not of type 'WebGLProgram'.")));
        }
        _ => {
            err(cx, d, GlError::InvalidOperation)?;
            None
        }
    })
}

/// Nombre de un bloque sin el indice de elemento (`B[1]` es el elemento 1 del bloque `B`).
fn block_index(prog: &rsm_webgl::glsl::link::Program, name: &str) -> u32 {
    prog.blocks.iter().position(|b| b.name == name || (b.name.ends_with("[0]") && b.name[..b.name.len() - 3] == *name)).map_or(INVALID_INDEX, |i| i as u32)
}

// ---- registro ----

pub(super) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let base = reg.get("WebGLObject");
    for k in ["WebGLQuery", "WebGLSampler", "WebGLSync", "WebGLTransformFeedback", "WebGLVertexArrayObject"] {
        Cls::new(cx, k).parent(base).obj(rt, reg);
    }
    let mut c = methods::context_class(cx, "WebGL2RenderingContext");
    c = c
        // Consultas.
        .method("createQuery", 0, |cx, rt, call| create(cx, rt, call, GlKind::Query))
        .method("deleteQuery", 1, |cx, rt, call| delete(cx, rt, call, GlKind::Query, "deleteQuery"))
        .method("isQuery", 1, |cx, rt, call| is_obj(cx, rt, call, GlKind::Query, "isQuery"))
        .method("beginQuery", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 2, "beginQuery")?;
            let target = a_u32(cx, rt, call, 0)?;
            let Some(id) = live_id(cx, rt, call, 1, d, GlKind::Query, "beginQuery")? else { return UNDEF };
            if id == 0 {
                return err(cx, d, GlError::InvalidOperation);
            }
            with(cx, d, |g| {
                if !g.lost && g.call(Cmd::V2(Cmd2::BeginQuery(target, id))).is_ok() {
                    g.ever_bound.insert((GlKind::Query, id));
                    g.x2.drew = false;
                    g.x2.query_results.remove(&id);
                }
            });
            UNDEF
        })
        .method("endQuery", 1, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 1, "endQuery")?;
            let target = a_u32(cx, rt, call, 0)?;
            with(cx, d, |g| {
                let slot = if target == TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN { target } else { ANY_SAMPLES_PASSED };
                let q = g.st.v2.active_queries.get(&slot).map(|q| (q.borrow().track.serial, q.borrow().prims));
                let id = q.and_then(|(s, _)| g.st.v2.queries.iter().find(|(_, x)| x.borrow().track.serial == s).map(|x| *x.0));
                if !g.lost
                    && g.call(Cmd::V2(Cmd2::EndQuery(target))).is_ok()
                    && let Some(id) = id
                {
                    let prims = q.map_or(0, |x| x.1.min(u32::MAX as u64) as u32);
                    let v = if target == TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN { prims } else { g.x2.drew as u32 };
                    g.x2.query_results.insert(id, (g.x2.tasks, v));
                }
            });
            UNDEF
        })
        .method("getQuery", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 2, "getQuery")?;
            let (target, pname) = (a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?);
            let o = with(cx, d, |g| {
                if g.lost {
                    return Out::Null;
                }
                let slot = match target {
                    ANY_SAMPLES_PASSED | ANY_SAMPLES_PASSED_CONSERVATIVE => ANY_SAMPLES_PASSED,
                    TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN => target,
                    _ => {
                        g.set_error(GlError::InvalidEnum);
                        return Out::Null;
                    }
                };
                if pname != CURRENT_QUERY {
                    g.set_error(GlError::InvalidEnum);
                    return Out::Null;
                }
                let q = g.st.v2.active_queries.get(&slot).filter(|q| q.borrow().target == Some(target)).map(|q| q.borrow().track.serial);
                obj_by_serial(g, GlKind::Query, q)
            })
            .unwrap_or(Out::Null);
            out(cx, rt, d, o)
        })
        .method("getQueryParameter", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 2, "getQueryParameter")?;
            let Some(id) = live_id(cx, rt, call, 0, d, GlKind::Query, "getQueryParameter")? else { return Ok(Value::NULL) };
            let pname = a_u32(cx, rt, call, 1)?;
            let o = with(cx, d, |g| {
                if g.lost {
                    return Out::Null;
                }
                let active = g.st.v2.queries.get(&id).is_some_and(|q| q.borrow().active);
                let Some((task, v)) = g.x2.query_results.get(&id).copied().filter(|_| !active) else {
                    g.set_error(GlError::InvalidOperation);
                    return Out::Null;
                };
                let ready = g.x2.tasks > task;
                match pname {
                    QUERY_RESULT_AVAILABLE => Out::Bool(ready),
                    QUERY_RESULT => Out::Num(if ready { v as f64 } else { 0.0 }),
                    _ => {
                        g.set_error(GlError::InvalidEnum);
                        Out::Null
                    }
                }
            })
            .unwrap_or(Out::Null);
            out(cx, rt, d, o)
        })
        // Muestreadores.
        .method("createSampler", 0, |cx, rt, call| create(cx, rt, call, GlKind::Sampler))
        .method("deleteSampler", 1, |cx, rt, call| delete(cx, rt, call, GlKind::Sampler, "deleteSampler"))
        .method("isSampler", 1, |cx, rt, call| is_obj(cx, rt, call, GlKind::Sampler, "isSampler"))
        .method("bindSampler", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 2, "bindSampler")?;
            let unit = a_u32(cx, rt, call, 0)?;
            let Some(id) = live_id(cx, rt, call, 1, d, GlKind::Sampler, "bindSampler")? else { return UNDEF };
            run(cx, d, Cmd::V2(Cmd2::BindSampler(unit, id)));
            UNDEF
        })
        .method("samplerParameteri", 3, |cx, rt, call| sampler_param(cx, rt, call, false))
        .method("samplerParameterf", 3, |cx, rt, call| sampler_param(cx, rt, call, true))
        .method("getSamplerParameter", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 2, "getSamplerParameter")?;
            let Some(id) = live_id(cx, rt, call, 0, d, GlKind::Sampler, "getSamplerParameter")? else { return Ok(Value::NULL) };
            let pname = a_u32(cx, rt, call, 1)?;
            let o = with(cx, d, |g| {
                let Some(s) = g.st.v2.samplers.get(&id).cloned() else { return Out::Null };
                let s = s.borrow();
                match pname {
                    TEXTURE_MIN_FILTER => Out::Num(s.min_filter as f64),
                    TEXTURE_MAG_FILTER => Out::Num(s.mag_filter as f64),
                    TEXTURE_WRAP_S => Out::Num(s.wrap_s as f64),
                    TEXTURE_WRAP_T => Out::Num(s.wrap_t as f64),
                    TEXTURE_WRAP_R => Out::Num(s.wrap_r as f64),
                    TEXTURE_MIN_LOD => Out::Num(s.min_lod as f64),
                    TEXTURE_MAX_LOD => Out::Num(s.max_lod as f64),
                    TEXTURE_COMPARE_MODE => Out::Num(s.compare_mode as f64),
                    TEXTURE_COMPARE_FUNC => Out::Num(s.compare_func as f64),
                    _ => {
                        drop(s);
                        g.set_error(GlError::InvalidEnum);
                        Out::Null
                    }
                }
            })
            .unwrap_or(Out::Null);
            out(cx, rt, d, o)
        })
        // Sincronizacion.
        .method("fenceSync", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 2, "fenceSync")?;
            let (cond, flags) = (a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?);
            if cond != SYNC_GPU_COMMANDS_COMPLETE {
                err(cx, d, GlError::InvalidEnum)?;
                return Ok(Value::NULL);
            }
            if flags != 0 {
                err(cx, d, GlError::InvalidValue)?;
                return Ok(Value::NULL);
            }
            with(cx, d, |g| g.send());
            create_local(cx, rt, call, GlKind::Sync)
        })
        .method("isSync", 1, |cx, rt, call| is_obj(cx, rt, call, GlKind::Sync, "isSync"))
        .method("deleteSync", 1, |cx, rt, call| delete(cx, rt, call, GlKind::Sync, "deleteSync"))
        .method("clientWaitSync", 3, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 3, "clientWaitSync")?;
            let Some(id) = live_id(cx, rt, call, 0, d, GlKind::Sync, "clientWaitSync")? else { return num(WAIT_FAILED as f64) };
            let flags = a_u32(cx, rt, call, 1)?;
            let timeout = to_num(cx, rt, call.arg(2))?;
            if flags & !SYNC_FLUSH_COMMANDS_BIT != 0 {
                err(cx, d, GlError::InvalidValue)?;
                return num(WAIT_FAILED as f64);
            }
            if timeout > 0.0 {
                err(cx, d, GlError::InvalidOperation)?;
                return num(WAIT_FAILED as f64);
            }
            let r = with(cx, d, |g| match g.x2.syncs.get(&id) {
                _ if g.lost => WAIT_FAILED,
                Some(t) if g.x2.tasks > *t => ALREADY_SIGNALED,
                Some(_) => {
                    g.send();
                    TIMEOUT_EXPIRED
                }
                None => WAIT_FAILED,
            })
            .unwrap_or(WAIT_FAILED);
            num(r as f64)
        })
        .method("waitSync", 3, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 3, "waitSync")?;
            live_id(cx, rt, call, 0, d, GlKind::Sync, "waitSync")?;
            let flags = a_u32(cx, rt, call, 1)?;
            let timeout = to_num(cx, rt, call.arg(2))?;
            if flags != 0 || timeout != -1.0 {
                return err(cx, d, GlError::InvalidValue);
            }
            UNDEF
        })
        .method("getSyncParameter", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 2, "getSyncParameter")?;
            let Some(id) = live_id(cx, rt, call, 0, d, GlKind::Sync, "getSyncParameter")? else { return Ok(Value::NULL) };
            let pname = a_u32(cx, rt, call, 1)?;
            let o = with(cx, d, |g| {
                if g.lost {
                    return Out::Null;
                }
                let Some(t) = g.x2.syncs.get(&id).copied() else { return Out::Null };
                match pname {
                    OBJECT_TYPE => Out::Num(SYNC_FENCE as f64),
                    SYNC_STATUS => Out::Num(if g.x2.tasks > t { SIGNALED } else { UNSIGNALED } as f64),
                    SYNC_CONDITION => Out::Num(SYNC_GPU_COMMANDS_COMPLETE as f64),
                    SYNC_FLAGS => Out::Num(0.0),
                    _ => {
                        g.set_error(GlError::InvalidEnum);
                        Out::Null
                    }
                }
            })
            .unwrap_or(Out::Null);
            out(cx, rt, d, o)
        })
        // Retroalimentacion de transformaciones.
        .method("createTransformFeedback", 0, |cx, rt, call| create(cx, rt, call, GlKind::TransformFeedback))
        .method("deleteTransformFeedback", 1, |cx, rt, call| delete(cx, rt, call, GlKind::TransformFeedback, "deleteTransformFeedback"))
        .method("isTransformFeedback", 1, |cx, rt, call| is_obj(cx, rt, call, GlKind::TransformFeedback, "isTransformFeedback"))
        .method("bindTransformFeedback", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 2, "bindTransformFeedback")?;
            let target = a_u32(cx, rt, call, 0)?;
            let Some(id) = live_id(cx, rt, call, 1, d, GlKind::TransformFeedback, "bindTransformFeedback")? else { return UNDEF };
            if target != TRANSFORM_FEEDBACK {
                return err(cx, d, GlError::InvalidEnum);
            }
            with(cx, d, |g| {
                if !g.lost && g.call(Cmd::V2(Cmd2::BindTransformFeedback(id))).is_ok() && id != 0 {
                    g.ever_bound.insert((GlKind::TransformFeedback, id));
                }
            });
            UNDEF
        })
        .method("beginTransformFeedback", 1, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 1, "beginTransformFeedback")?;
            let mode = a_u32(cx, rt, call, 0)?;
            run(cx, d, Cmd::V2(Cmd2::BeginTransformFeedback(mode)));
            UNDEF
        })
        .method("endTransformFeedback", 0, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            run(cx, d, Cmd::V2(Cmd2::EndTransformFeedback));
            UNDEF
        })
        .method("pauseTransformFeedback", 0, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            run(cx, d, Cmd::V2(Cmd2::PauseTransformFeedback));
            UNDEF
        })
        .method("resumeTransformFeedback", 0, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            run(cx, d, Cmd::V2(Cmd2::ResumeTransformFeedback));
            UNDEF
        })
        .method("transformFeedbackVaryings", 3, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 3, "transformFeedbackVaryings")?;
            let Some(p) = program_arg(cx, rt, call, d, "transformFeedbackVaryings")? else { return UNDEF };
            let list = call.arg(1);
            let lv = get(cx, rt, list, "length")?;
            let n = to_u32(cx, rt, lv)?.min(rsm_webgl::gl::cmd2::MAX_TF_NAMES as u32);
            let mut names = Vec::new();
            for i in 0..n {
                let v = get(cx, rt, list, &i.to_string())?;
                names.push(to_str(cx, rt, v)?);
            }
            let mode = a_u32(cx, rt, call, 2)?;
            if !matches!(mode, INTERLEAVED_ATTRIBS | SEPARATE_ATTRIBS) {
                return err(cx, d, GlError::InvalidEnum);
            }
            if mode == SEPARATE_ATTRIBS && names.len() > 4 {
                return err(cx, d, GlError::InvalidValue);
            }
            run(cx, d, Cmd::V2(Cmd2::TransformFeedbackVaryings { program: p, names, separate: mode == SEPARATE_ATTRIBS }));
            UNDEF
        })
        .method("getTransformFeedbackVarying", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 2, "getTransformFeedbackVarying")?;
            let Some(p) = program_arg(cx, rt, call, d, "getTransformFeedbackVarying")? else { return Ok(Value::NULL) };
            let index = a_u32(cx, rt, call, 1)?;
            let r = with(cx, d, |g| {
                if g.lost {
                    return None;
                }
                let l = g.st.programs.get(&p).and_then(|x| x.borrow().linked.clone());
                let v = l.and_then(|l| l.borrow().prog.tf.get(index as usize).map(|t| (t.name.clone(), t.size as i32, super::gl_type(t.ty))));
                if v.is_none() {
                    g.set_error(GlError::InvalidValue);
                }
                v
            })
            .flatten();
            let Some(info) = r else { return Ok(Value::NULL) };
            let c = cx.c().get("WebGLActiveInfo");
            cx.new_obj(rt, c, ObjData::GlInfo(Box::new(info)))
        })
        // Objetos de matrices de vertices.
        .method("createVertexArray", 0, |cx, rt, call| create(cx, rt, call, GlKind::VertexArray))
        .method("deleteVertexArray", 1, |cx, rt, call| delete(cx, rt, call, GlKind::VertexArray, "deleteVertexArray"))
        .method("isVertexArray", 1, |cx, rt, call| is_obj(cx, rt, call, GlKind::VertexArray, "isVertexArray"))
        .method("bindVertexArray", 1, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 1, "bindVertexArray")?;
            let Some(id) = live_id(cx, rt, call, 0, d, GlKind::VertexArray, "bindVertexArray")? else { return UNDEF };
            with(cx, d, |g| {
                if !g.lost && g.call(Cmd::BindVertexArray(id)).is_ok() && id != 0 {
                    g.ever_bound.insert((GlKind::VertexArray, id));
                }
            });
            UNDEF
        })
        // Buffers.
        .method("bindBufferBase", 3, |cx, rt, call| bind_buffer_range(cx, rt, call, false))
        .method("bindBufferRange", 5, |cx, rt, call| bind_buffer_range(cx, rt, call, true))
        .method("copyBufferSubData", 5, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 5, "copyBufferSubData")?;
            let c = Cmd2::CopyBufferSubData {
                read: a_u32(cx, rt, call, 0)?,
                write: a_u32(cx, rt, call, 1)?,
                read_offset: a_i64(cx, rt, call, 2)?,
                write_offset: a_i64(cx, rt, call, 3)?,
                size: a_i64(cx, rt, call, 4)?,
            };
            run(cx, d, Cmd::V2(c));
            UNDEF
        })
        .method("getBufferSubData", 3, get_buffer_sub_data)
        .method("getIndexedParameter", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 2, "getIndexedParameter")?;
            let (target, index) = (a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?);
            let o = with(cx, d, |g| {
                if g.lost {
                    return Out::Null;
                }
                let list = match target {
                    UNIFORM_BUFFER_BINDING | UNIFORM_BUFFER_START | UNIFORM_BUFFER_SIZE => g.st.v2.uniform_bindings.clone(),
                    TRANSFORM_FEEDBACK_BUFFER_BINDING | TRANSFORM_FEEDBACK_BUFFER_START | TRANSFORM_FEEDBACK_BUFFER_SIZE => {
                        g.st.v2.tf.borrow().bindings.clone()
                    }
                    _ => {
                        g.set_error(GlError::InvalidEnum);
                        return Out::Null;
                    }
                };
                let Some(b) = list.get(index as usize).cloned() else {
                    g.set_error(GlError::InvalidValue);
                    return Out::Null;
                };
                match target {
                    UNIFORM_BUFFER_BINDING | TRANSFORM_FEEDBACK_BUFFER_BINDING => obj_by_serial(g, GlKind::Buffer, b.map(|x| x.buffer.borrow().track.serial)),
                    UNIFORM_BUFFER_START | TRANSFORM_FEEDBACK_BUFFER_START => Out::Num(b.map_or(0, |x| x.offset) as f64),
                    _ => Out::Num(b.and_then(|x| x.size).unwrap_or(0) as f64),
                }
            })
            .unwrap_or(Out::Null);
            out(cx, rt, d, o)
        })
        // Atributos.
        .method("vertexAttribIPointer", 5, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 5, "vertexAttribIPointer")?;
            let c = Cmd2::VertexAttribIPointer {
                index: a_u32(cx, rt, call, 0)?,
                size: a_i32(cx, rt, call, 1)?,
                ty: a_u32(cx, rt, call, 2)?,
                stride: a_i32(cx, rt, call, 3)?,
                offset: a_i64(cx, rt, call, 4)?,
            };
            run(cx, d, Cmd::V2(c));
            UNDEF
        })
        .method("vertexAttribI4i", 5, |cx, rt, call| attrib_i(cx, rt, call, true, false))
        .method("vertexAttribI4ui", 5, |cx, rt, call| attrib_i(cx, rt, call, false, false))
        .method("vertexAttribI4iv", 2, |cx, rt, call| attrib_i(cx, rt, call, true, true))
        .method("vertexAttribI4uiv", 2, |cx, rt, call| attrib_i(cx, rt, call, false, true))
        .method("vertexAttribDivisor", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 2, "vertexAttribDivisor")?;
            let c = Cmd::VertexAttribDivisor(a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?);
            run(cx, d, c);
            UNDEF
        })
        // Dibujo.
        .method("drawArraysInstanced", 4, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 4, "drawArraysInstanced")?;
            let c = Cmd::DrawArrays {
                mode: a_u32(cx, rt, call, 0)?,
                first: a_i32(cx, rt, call, 1)?,
                count: a_i32(cx, rt, call, 2)?,
                instances: a_i32(cx, rt, call, 3)?,
            };
            run(cx, d, c);
            UNDEF
        })
        .method("drawElementsInstanced", 5, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 5, "drawElementsInstanced")?;
            let c = Cmd::DrawElements {
                mode: a_u32(cx, rt, call, 0)?,
                count: a_i32(cx, rt, call, 1)?,
                ty: a_u32(cx, rt, call, 2)?,
                offset: a_i64(cx, rt, call, 3)?,
                instances: a_i32(cx, rt, call, 4)?,
            };
            run(cx, d, c);
            UNDEF
        })
        .method("drawRangeElements", 6, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 6, "drawRangeElements")?;
            let (start, end) = (a_u32(cx, rt, call, 1)?, a_u32(cx, rt, call, 2)?);
            if end < start {
                return err(cx, d, GlError::InvalidValue);
            }
            let c = Cmd::DrawElements {
                mode: a_u32(cx, rt, call, 0)?,
                count: a_i32(cx, rt, call, 3)?,
                ty: a_u32(cx, rt, call, 4)?,
                offset: a_i64(cx, rt, call, 5)?,
                instances: 1,
            };
            run(cx, d, c);
            UNDEF
        })
        .method("drawBuffers", 1, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 1, "drawBuffers")?;
            let list = number_list(cx, rt, call.arg(0), false, "drawBuffers")?;
            if list.len() > caps::MAX_DRAW_BUFFERS as usize {
                return err(cx, d, GlError::InvalidValue);
            }
            run(cx, d, Cmd::DrawBuffers(list));
            UNDEF
        })
        .method("clearBufferfv", 3, |cx, rt, call| clear_buffer(cx, rt, call, 0))
        .method("clearBufferiv", 3, |cx, rt, call| clear_buffer(cx, rt, call, 1))
        .method("clearBufferuiv", 3, |cx, rt, call| clear_buffer(cx, rt, call, 2))
        .method("clearBufferfi", 4, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 4, "clearBufferfi")?;
            let buffer = a_u32(cx, rt, call, 0)?;
            let db = a_i32(cx, rt, call, 1)?;
            let depth = a_f32(cx, rt, call, 2)?;
            let stencil = a_i32(cx, rt, call, 3)?;
            if buffer != DEPTH_STENCIL {
                return err(cx, d, GlError::InvalidEnum);
            }
            run(cx, d, Cmd::V2(Cmd2::ClearBuffer { buffer, drawbuffer: db, kind: 3, v: [depth.to_bits(), stencil as u32, 0, 0] }));
            UNDEF
        })
        // Framebuffers.
        .method("blitFramebuffer", 10, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 10, "blitFramebuffer")?;
            let mut v = [0i32; 8];
            for (i, x) in v.iter_mut().enumerate() {
                *x = a_i32(cx, rt, call, i)?;
            }
            let c = Cmd2::BlitFramebuffer {
                src: [v[0], v[1], v[2], v[3]],
                dst: [v[4], v[5], v[6], v[7]],
                mask: a_u32(cx, rt, call, 8)?,
                filter: a_u32(cx, rt, call, 9)?,
            };
            run(cx, d, Cmd::V2(c));
            UNDEF
        })
        .method("framebufferTextureLayer", 5, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 5, "framebufferTextureLayer")?;
            let (target, att) = (a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?);
            let Some(tex) = live_id(cx, rt, call, 2, d, GlKind::Texture, "framebufferTextureLayer")? else { return UNDEF };
            let c = Cmd2::FramebufferTextureLayer { target, attachment: att, tex, level: a_i32(cx, rt, call, 3)?, layer: a_i32(cx, rt, call, 4)? };
            run(cx, d, Cmd::V2(c));
            UNDEF
        })
        .method("invalidateFramebuffer", 2, |cx, rt, call| invalidate(cx, rt, call, false))
        .method("invalidateSubFramebuffer", 6, |cx, rt, call| invalidate(cx, rt, call, true))
        .method("readBuffer", 1, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 1, "readBuffer")?;
            run(cx, d, Cmd::V2(Cmd2::ReadBuffer(a_u32(cx, rt, call, 0)?)));
            UNDEF
        })
        .method("renderbufferStorageMultisample", 5, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 5, "renderbufferStorageMultisample")?;
            let c = Cmd2::RenderbufferStorageMultisample {
                target: a_u32(cx, rt, call, 0)?,
                samples: a_i32(cx, rt, call, 1)?,
                internal: a_u32(cx, rt, call, 2)?,
                width: a_i32(cx, rt, call, 3)?,
                height: a_i32(cx, rt, call, 4)?,
            };
            run(cx, d, Cmd::V2(c));
            UNDEF
        })
        .method("getInternalformatParameter", 3, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 3, "getInternalformatParameter")?;
            let (target, internal, pname) = (a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?, a_u32(cx, rt, call, 2)?);
            let o = with(cx, d, |g| {
                if g.lost {
                    return Out::Null;
                }
                if target != RENDERBUFFER || pname != SAMPLES {
                    g.set_error(GlError::InvalidEnum);
                    return Out::Null;
                }
                match g.st.renderbuffer_format(internal) {
                    Ok(st) if st.is_integer() => Out::I32(Vec::new()),
                    Ok(_) => Out::I32(vec![4, 2]),
                    Err(_) => {
                        g.set_error(GlError::InvalidEnum);
                        Out::Null
                    }
                }
            })
            .unwrap_or(Out::Null);
            out(cx, rt, d, o)
        })
        // Texturas.
        .method("texStorage2D", 5, |cx, rt, call| tex_storage(cx, rt, call, false))
        .method("texStorage3D", 6, |cx, rt, call| tex_storage(cx, rt, call, true))
        .method("texImage2D", 6, |cx, rt, call| tex_upload(cx, rt, call, false, false))
        .method("texSubImage2D", 7, |cx, rt, call| tex_upload(cx, rt, call, false, true))
        .method("texImage3D", 10, |cx, rt, call| tex_upload(cx, rt, call, true, false))
        .method("texSubImage3D", 11, |cx, rt, call| tex_upload(cx, rt, call, true, true))
        .method("copyTexSubImage3D", 9, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 9, "copyTexSubImage3D")?;
            let mut v = [0i32; 8];
            for (i, x) in v.iter_mut().enumerate() {
                *x = a_i32(cx, rt, call, i + 1)?;
            }
            let c = Cmd2::CopyTexSubImage3D {
                target: a_u32(cx, rt, call, 0)?,
                level: v[0],
                xoff: v[1],
                yoff: v[2],
                zoff: v[3],
                x: v[4],
                y: v[5],
                width: v[6],
                height: v[7],
            };
            run(cx, d, Cmd::V2(c));
            UNDEF
        })
        .method("compressedTexImage3D", 8, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            err(cx, d, GlError::InvalidEnum)
        })
        .method("compressedTexSubImage3D", 10, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            err(cx, d, GlError::InvalidEnum)
        })
        .method("readPixels", 7, read_pixels2)
        // Programas.
        .method("getFragDataLocation", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 2, "getFragDataLocation")?;
            let Some(p) = program_arg(cx, rt, call, d, "getFragDataLocation")? else { return num(-1.0) };
            let name = to_str(cx, rt, call.arg(1))?;
            let r = with(cx, d, |g| {
                let Some(l) = linked(g, p) else {
                    g.set_error(GlError::InvalidOperation);
                    return -1;
                };
                let lp = l.borrow();
                let fs = &lp.prog.fs;
                let base = name.split('[').next().unwrap_or("");
                fs.vars.iter().find(|v| v.storage == rsm_webgl::glsl::ir::Storage::FragOut && &*v.name == base).map_or(-1, |v| {
                    v.location.unwrap_or(0) as i32 + name.split('[').nth(1).and_then(|x| x.trim_end_matches(']').parse::<i32>().ok()).unwrap_or(0)
                })
            })
            .unwrap_or(-1);
            num(r as f64)
        })
        .method("getUniformBlockIndex", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 2, "getUniformBlockIndex")?;
            let Some(p) = program_arg(cx, rt, call, d, "getUniformBlockIndex")? else { return num(INVALID_INDEX as f64) };
            let name = to_str(cx, rt, call.arg(1))?;
            let r = with(cx, d, |g| match linked(g, p) {
                Some(l) => block_index(&l.borrow().prog, &name),
                None => {
                    g.set_error(GlError::InvalidOperation);
                    INVALID_INDEX
                }
            })
            .unwrap_or(INVALID_INDEX);
            num(r as f64)
        })
        .method("getActiveUniformBlockName", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 2, "getActiveUniformBlockName")?;
            let Some(p) = program_arg(cx, rt, call, d, "getActiveUniformBlockName")? else { return Ok(Value::NULL) };
            let i = a_u32(cx, rt, call, 1)?;
            let r = with(cx, d, |g| {
                let Some(l) = linked(g, p) else {
                    g.set_error(GlError::InvalidOperation);
                    return None;
                };
                let n = l.borrow().prog.blocks.get(i as usize).map(|b| b.name.clone());
                if n.is_none() {
                    g.set_error(GlError::InvalidValue);
                }
                n
            })
            .flatten();
            match r {
                Some(n) => sv(rt, &n),
                None => Ok(Value::NULL),
            }
        })
        .method("getActiveUniformBlockParameter", 3, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 3, "getActiveUniformBlockParameter")?;
            let Some(p) = program_arg(cx, rt, call, d, "getActiveUniformBlockParameter")? else { return Ok(Value::NULL) };
            let (i, pname) = (a_u32(cx, rt, call, 1)?, a_u32(cx, rt, call, 2)?);
            let o = with(cx, d, |g| {
                let Some(l) = linked(g, p) else {
                    g.set_error(GlError::InvalidOperation);
                    return Out::Null;
                };
                let lp = l.borrow();
                let Some(b) = lp.prog.blocks.get(i as usize) else {
                    g.set_error(GlError::InvalidValue);
                    return Out::Null;
                };
                let all = lp.prog.active_uniform_vars();
                let idx: Vec<u32> = b.members.iter().filter_map(|m| all.iter().position(|v| v.name == m.var.name).map(|x| x as u32)).collect();
                match pname {
                    UNIFORM_BLOCK_BINDING => Out::Num(*lp.block_bindings.get(i as usize).unwrap_or(&0) as f64),
                    UNIFORM_BLOCK_DATA_SIZE => Out::Num(b.data_size as f64),
                    UNIFORM_BLOCK_ACTIVE_UNIFORMS => Out::Num(idx.len() as f64),
                    UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES => Out::U32(idx),
                    UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER => Out::Bool(b.vs.is_some()),
                    UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER => Out::Bool(b.fs.is_some()),
                    _ => {
                        drop(lp);
                        g.set_error(GlError::InvalidEnum);
                        Out::Null
                    }
                }
            })
            .unwrap_or(Out::Null);
            out(cx, rt, d, o)
        })
        .method("uniformBlockBinding", 3, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 3, "uniformBlockBinding")?;
            let Some(p) = program_arg(cx, rt, call, d, "uniformBlockBinding")? else { return UNDEF };
            let c = Cmd2::UniformBlockBinding { program: p, block: a_u32(cx, rt, call, 1)?, binding: a_u32(cx, rt, call, 2)? };
            run(cx, d, Cmd::V2(c));
            UNDEF
        })
        .method("getUniformIndices", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 2, "getUniformIndices")?;
            let Some(p) = program_arg(cx, rt, call, d, "getUniformIndices")? else { return Ok(Value::NULL) };
            let list = call.arg(1);
            let lv = get(cx, rt, list, "length")?;
            let n = to_u32(cx, rt, lv)?.min(4096);
            let mut names = Vec::new();
            for i in 0..n {
                let v = get(cx, rt, list, &i.to_string())?;
                names.push(to_str(cx, rt, v)?);
            }
            let r = with(cx, d, |g| {
                let Some(l) = linked(g, p) else {
                    g.set_error(GlError::InvalidOperation);
                    return None;
                };
                let all = l.borrow().prog.active_uniform_vars();
                Some(
                    names
                        .iter()
                        .map(|n| {
                            all.iter()
                                .position(|v| v.name == *n || (v.name.ends_with("[0]") && v.name[..v.name.len() - 3] == **n))
                                .map_or(INVALID_INDEX, |x| x as u32)
                        })
                        .collect::<Vec<u32>>(),
                )
            })
            .flatten();
            let Some(r) = r else { return Ok(Value::NULL) };
            let f = cx.misc(rt, "gl_list");
            let vals: Vec<Value> = r.into_iter().map(|x| Value::number(x as f64)).collect();
            call_fn(cx, rt, f, &vals)
        })
        .method("getActiveUniforms", 3, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            v2need(cx, rt, call, 3, "getActiveUniforms")?;
            let Some(p) = program_arg(cx, rt, call, d, "getActiveUniforms")? else { return Ok(Value::NULL) };
            let idx = number_list(cx, rt, call.arg(1), false, "getActiveUniforms")?;
            let pname = a_u32(cx, rt, call, 2)?;
            let r = with(cx, d, |g| {
                let Some(l) = linked(g, p) else {
                    g.set_error(GlError::InvalidOperation);
                    return None;
                };
                let lp = l.borrow();
                let all = lp.prog.active_uniform_vars();
                if idx.iter().any(|i| *i as usize >= all.len()) {
                    g.set_error(GlError::InvalidValue);
                    return None;
                }
                let member = |name: &str| -> Option<(u32, &rsm_webgl::glsl::link::BlockUniform)> {
                    lp.prog.blocks.iter().enumerate().find_map(|(k, b)| b.members.iter().find(|m| m.var.name == name).map(|m| (k as u32, m)))
                };
                let mut vals = Vec::new();
                for i in &idx {
                    let v = &all[*i as usize];
                    let m = member(&v.name);
                    let x: Value = match pname {
                        UNIFORM_TYPE => Value::number(gl_type(v.ty) as f64),
                        UNIFORM_SIZE => Value::number(v.size as f64),
                        UNIFORM_BLOCK_INDEX => Value::number(m.map_or(-1.0, |x| x.0 as f64)),
                        UNIFORM_OFFSET => Value::number(m.map_or(-1.0, |x| x.1.offset as f64)),
                        UNIFORM_ARRAY_STRIDE => Value::number(m.map_or(-1.0, |x| x.1.array_stride as f64)),
                        UNIFORM_MATRIX_STRIDE => Value::number(m.map_or(-1.0, |x| x.1.matrix_stride as f64)),
                        UNIFORM_IS_ROW_MAJOR => Value::boolean(m.is_some_and(|x| x.1.row_major)),
                        _ => {
                            drop(vals);
                            drop(lp);
                            g.set_error(GlError::InvalidEnum);
                            return None;
                        }
                    };
                    vals.push(x);
                }
                Some(vals)
            })
            .flatten();
            let Some(vals) = r else { return Ok(Value::NULL) };
            let f = cx.misc(rt, "gl_list");
            call_fn(cx, rt, f, &vals)
        });
    // uniform*ui y matrices no cuadradas.
    for n in 1u8..=4 {
        let u = format!("uniform{n}ui");
        let uv = format!("uniform{n}uiv");
        let (u2, uv2) = (u.clone(), uv.clone());
        c = c
            .method(&u, 1 + n as u32, move |cx, rt, call| uniform(cx, rt, call, UKind::Uint(n), false, &u2))
            .method(&uv, 2, move |cx, rt, call| uniform(cx, rt, call, UKind::Uint(n), true, &uv2));
    }
    for (cc, rr) in [(2u8, 3u8), (3, 2), (2, 4), (4, 2), (3, 4), (4, 3)] {
        let m = format!("uniformMatrix{cc}x{rr}fv");
        let m2 = m.clone();
        c = c.method(&m, 3, move |cx, rt, call| uniform(cx, rt, call, UKind::MatCR(cc, rr), false, &m2));
    }
    let ctx2 = c.obj(rt, reg);
    let list: Vec<(&str, u16)> = WEBGL1.iter().map(|(n, v)| (*n, *v as u16)).collect();
    crate::classes::constants(rt, ctx2, &list)?;
    let list2: Vec<(&str, u32)> = WEBGL2.iter().filter(|(n, _)| !matches!(*n, "TIMEOUT_IGNORED")).copied().collect();
    constants32(rt, ctx2, &list2)?;
    // `TIMEOUT_IGNORED` es -1 (GLint64).
    for o in [rt.class_constructor(ctx2), rt.class_prototype(ctx2)] {
        rt.define_property(o, "TIMEOUT_IGNORED", Value::number(-1.0), true).map_err(|e| e.value)?;
    }
    Ok(())
}

fn sampler_param(cx: &Cx, rt: &mut Runtime, call: &CallInfo, float: bool) -> HostResult {
    let what = if float { "samplerParameterf" } else { "samplerParameteri" };
    let d = this(cx, rt, call)?;
    v2need(cx, rt, call, 3, what)?;
    let Some(id) = live_id(cx, rt, call, 0, d, GlKind::Sampler, what)? else { return UNDEF };
    if id == 0 {
        return Err(cx.type_error(rt, &format!("Failed to execute '{what}' on 'WebGL2RenderingContext': parameter 1 is not of type 'WebGLSampler'.")));
    }
    let pname = a_u32(cx, rt, call, 1)?;
    let c = if float {
        Cmd2::SamplerParameterF { sampler: id, pname, value: a_f32(cx, rt, call, 2)? }
    } else {
        Cmd2::SamplerParameterI { sampler: id, pname, value: a_i32(cx, rt, call, 2)? }
    };
    run(cx, d, Cmd::V2(c));
    UNDEF
}

fn bind_buffer_range(cx: &Cx, rt: &mut Runtime, call: &CallInfo, range: bool) -> HostResult {
    let what = if range { "bindBufferRange" } else { "bindBufferBase" };
    let d = this(cx, rt, call)?;
    v2need(cx, rt, call, if range { 5 } else { 3 }, what)?;
    let (target, index) = (a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?);
    let Some(buffer) = live_id(cx, rt, call, 2, d, GlKind::Buffer, what)? else { return UNDEF };
    let (offset, size) = if range { (a_i64(cx, rt, call, 3)?, a_i64(cx, rt, call, 4)?) } else { (0, -1) };
    if range && buffer != 0 && size <= 0 {
        return err(cx, d, GlError::InvalidValue);
    }
    with(cx, d, |g| {
        if !g.lost && g.call(Cmd::V2(Cmd2::BindBufferRange { target, index, buffer, offset, size })).is_ok() && buffer != 0 {
            g.ever_bound.insert((GlKind::Buffer, buffer));
        }
    });
    UNDEF
}

fn attrib_i(cx: &Cx, rt: &mut Runtime, call: &CallInfo, signed: bool, vector: bool) -> HostResult {
    let what = match (signed, vector) {
        (true, false) => "vertexAttribI4i",
        (false, false) => "vertexAttribI4ui",
        (true, true) => "vertexAttribI4iv",
        (false, true) => "vertexAttribI4uiv",
    };
    let d = this(cx, rt, call)?;
    v2need(cx, rt, call, if vector { 2 } else { 5 }, what)?;
    let index = a_u32(cx, rt, call, 0)?;
    let mut v = [0u32; 4];
    if vector {
        let list = number_list(cx, rt, call.arg(1), false, what)?;
        let Some(list) = src_range(cx, rt, call, 2, list, d) else { return UNDEF };
        if list.len() < 4 {
            return err(cx, d, GlError::InvalidValue);
        }
        v.copy_from_slice(&list[..4]);
    } else {
        for (i, x) in v.iter_mut().enumerate() {
            *x = if signed { a_i32(cx, rt, call, 1 + i)? as u32 } else { a_u32(cx, rt, call, 1 + i)? };
        }
    }
    run(cx, d, Cmd::V2(Cmd2::VertexAttribI { index, v, signed }));
    UNDEF
}

fn clear_buffer(cx: &Cx, rt: &mut Runtime, call: &CallInfo, kind: u8) -> HostResult {
    let what = ["clearBufferfv", "clearBufferiv", "clearBufferuiv"][kind as usize];
    let d = this(cx, rt, call)?;
    v2need(cx, rt, call, 3, what)?;
    let buffer = a_u32(cx, rt, call, 0)?;
    let db = a_i32(cx, rt, call, 1)?;
    let list = number_list(cx, rt, call.arg(2), kind == 0, what)?;
    let Some(list) = src_range(cx, rt, call, 3, list, d) else { return UNDEF };
    let need_n = if buffer == COLOR { 4 } else { 1 };
    if list.len() < need_n {
        return err(cx, d, GlError::InvalidValue);
    }
    let mut v = [0u32; 4];
    v[..need_n].copy_from_slice(&list[..need_n]);
    run(cx, d, Cmd::V2(Cmd2::ClearBuffer { buffer, drawbuffer: db, kind, v }));
    UNDEF
}

fn invalidate(cx: &Cx, rt: &mut Runtime, call: &CallInfo, sub: bool) -> HostResult {
    let what = if sub { "invalidateSubFramebuffer" } else { "invalidateFramebuffer" };
    let d = this(cx, rt, call)?;
    v2need(cx, rt, call, if sub { 6 } else { 2 }, what)?;
    let target = a_u32(cx, rt, call, 0)?;
    let list = number_list(cx, rt, call.arg(1), false, what)?;
    if sub && (a_i32(cx, rt, call, 4)? < 0 || a_i32(cx, rt, call, 5)? < 0) {
        return err(cx, d, GlError::InvalidValue);
    }
    // Solo se valida: descartar el contenido es una pista que no hace falta seguir.
    with(cx, d, |g| {
        if g.lost {
            return;
        }
        let fb = match target {
            FRAMEBUFFER | DRAW_FRAMEBUFFER => g.st.framebuffer.is_some(),
            READ_FRAMEBUFFER => g.st.read_framebuffer.is_some(),
            _ => {
                g.set_error(GlError::InvalidEnum);
                return;
            }
        };
        for a in list {
            let ok = if fb {
                matches!(a, DEPTH_ATTACHMENT | STENCIL_ATTACHMENT | DEPTH_STENCIL_ATTACHMENT)
                    || (COLOR_ATTACHMENT0..COLOR_ATTACHMENT0 + caps::MAX_COLOR_ATTACHMENTS).contains(&a)
            } else {
                matches!(a, COLOR | DEPTH | STENCIL)
            };
            if !ok {
                let e = if fb && (COLOR_ATTACHMENT0..COLOR_ATTACHMENT0 + 16).contains(&a) { GlError::InvalidOperation } else { GlError::InvalidEnum };
                g.set_error(e);
                return;
            }
        }
    });
    UNDEF
}

fn tex_storage(cx: &Cx, rt: &mut Runtime, call: &CallInfo, three: bool) -> HostResult {
    let what = if three { "texStorage3D" } else { "texStorage2D" };
    let d = this(cx, rt, call)?;
    v2need(cx, rt, call, if three { 6 } else { 5 }, what)?;
    let c = Cmd2::TexStorage {
        target: a_u32(cx, rt, call, 0)?,
        levels: a_i32(cx, rt, call, 1)?,
        internal: a_u32(cx, rt, call, 2)?,
        width: a_i32(cx, rt, call, 3)?,
        height: a_i32(cx, rt, call, 4)?,
        depth: if three { a_i32(cx, rt, call, 5)? } else { 1 },
    };
    // Cada forma tiene sus destinos: los de la otra son un enum invalido.
    let Cmd2::TexStorage { target, .. } = c else { return UNDEF };
    let ok = if three { matches!(target, TEXTURE_3D | TEXTURE_2D_ARRAY) } else { matches!(target, TEXTURE_2D | TEXTURE_CUBE_MAP) };
    if !ok {
        return err(cx, d, GlError::InvalidEnum);
    }
    run(cx, d, Cmd::V2(c));
    UNDEF
}

/// El buffer del destino generico `target` esta tambien en la retroalimentacion enlazada.
fn tf_conflict(cx: &Cx, d: u64, target: u32) -> bool {
    with(cx, d, |g| g.st.v2.bound.get(&target).is_some_and(|b| g.st.tf_conflict(b))).unwrap_or(false)
}

fn get_buffer_sub_data(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    v2need(cx, rt, call, 3, "getBufferSubData")?;
    let target = a_u32(cx, rt, call, 0)?;
    let src_off = a_i64(cx, rt, call, 1)?;
    let dst = call.arg(2);
    let Some(view) = rt.typed_array_type(dst) else {
        return Err(cx.type_error(rt, "Failed to execute 'getBufferSubData' on 'WebGL2RenderingContext': parameter 3 is not of type 'ArrayBufferView'."));
    };
    let eb = elem_bytes(view);
    let dst_len = rt.buffer_bytes(dst).map_or(0, |b| b.len()) / eb;
    let dst_off = if call.args.len() > 3 { to_u32(cx, rt, call.arg(3))? as usize } else { 0 };
    let len = if call.args.len() > 4 { to_u32(cx, rt, call.arg(4))? as usize } else { 0 };
    if dst_off > dst_len || (len > 0 && dst_off + len > dst_len) || src_off < 0 {
        return err(cx, d, GlError::InvalidValue);
    }
    let count = if len == 0 { dst_len - dst_off } else { len };
    let bytes = count * eb;
    let got = with(cx, d, |g| {
        if g.lost {
            return None;
        }
        let b = match g.st.bound_buffer_v2(target) {
            Ok(b) => b,
            Err(e) => {
                g.set_error(e);
                return None;
            }
        };
        // Buffer tambien en la retroalimentacion enlazada, o en el que se esta capturando.
        if g.st.tf_conflict(&b) || g.st.tf_writing(&b) {
            g.set_error(GlError::InvalidOperation);
            return None;
        }
        let (serial, size) = (b.borrow().track.serial, b.borrow().size as u64);
        if src_off as u64 + bytes as u64 > size {
            g.set_error(GlError::InvalidValue);
            return None;
        }
        if bytes == 0 || !g.send() {
            return Some(Vec::new());
        }
        g.backend.as_mut().and_then(|be| be.read_buffer(serial, src_off as u32, bytes as u32))
    })
    .flatten();
    let Some(got) = got else { return UNDEF };
    if let Some(out) = rt.buffer_bytes_mut(dst)
        && got.len() == bytes
    {
        out[dst_off * eb..dst_off * eb + bytes].copy_from_slice(&got);
    }
    UNDEF
}
