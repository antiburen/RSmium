//! Subida de texturas de WebGL 1 (`texImage2D` y `texSubImage2D`) y conversiones de imagenes.

use super::*;

/// Reempaqueta filas con alineacion de `UNPACK_ALIGNMENT` a filas seguidas, volteando si hace
/// falta. `None` si los datos no alcanzan.
pub(super) fn unpack_rows(src: &[u8], row: usize, h: usize, align: usize, flip: bool) -> Option<Vec<u8>> {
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
pub(super) fn convert_rgba(rgba: &[u8], w: usize, h: usize, format: u32, ty: u32, flip: bool, premultiply: bool) -> Option<Vec<u8>> {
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

/// `UNPACK_PREMULTIPLY_ALPHA_WEBGL` con los tipos empaquetados de 16 bits (`4_4_4_4`, `5_5_5_1`).
pub(super) fn premultiply_packed(v: &mut [u8], ty: u32) {
    if !matches!(ty, UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1) {
        return;
    }
    for p in v.as_chunks_mut::<2>().0 {
        let x = u16::from_le_bytes([p[0], p[1]]);
        let y = if ty == UNSIGNED_SHORT_4_4_4_4 {
            let a = (x & 0xf) as u32;
            let c = |s: u32| ((((x >> s) & 0xf) as u32 * a + 7) / 15) as u16;
            (c(12) << 12) | (c(8) << 8) | (c(4) << 4) | a as u16
        } else if x & 1 == 0 {
            0
        } else {
            x
        };
        p.copy_from_slice(&y.to_le_bytes());
    }
}

/// Real de 32 bits a 16 (para valores de 0 a 1).
pub(super) fn half(v: f32) -> u16 {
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
pub(super) fn view_matches(view: &str, ty: u32) -> bool {
    match ty {
        UNSIGNED_BYTE => matches!(view, "Uint8Array" | "Uint8ClampedArray"),
        UNSIGNED_SHORT_5_6_5 | UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 | HALF_FLOAT_OES | UNSIGNED_SHORT => view == "Uint16Array",
        FLOAT => view == "Float32Array",
        UNSIGNED_INT | UNSIGNED_INT_24_8_WEBGL => view == "Uint32Array",
        _ => false,
    }
}

/// `texImage2D` y `texSubImage2D` en sus dos formas.
pub(super) fn tex_image(cx: &Cx, rt: &mut Runtime, call: &CallInfo, sub: bool) -> HostResult {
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
                    if premul {
                        premultiply_packed(&mut v, ty);
                    }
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
        // Video decodificado en la GPU: su fotograma se copia a la textura sin salir de ella.
        if !sub && video_gpu_upload(cx, rt, d, src, target, level, internal, format, ty, flip) {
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
        // Un `ImageBitmap` de un `ImageData` sin premultiplicar conserva el color donde el alfa es 0.
        let rgba = match crate::canvas::bitmap_premul(cx, rt, src).and_then(|b| b.1) {
            Some(s) if s.len() == rgba.len() => s.as_ref().clone(),
            _ => rgba,
        };
        if gl::formats::texel_bytes(format, ty).is_none() {
            return err(cx, GlError::InvalidEnum);
        }
        w = sw as i32;
        h = sh as i32;
        // Un `ImageBitmap` lleva su propia orientacion y premultiplicacion: los ajustes de
        // desempaquetado no se le aplican.
        let bm = crate::canvas::bitmap_premul(cx, rt, src);
        let (flip, premul) = match &bm {
            Some((p, _)) => (false, *p == Some(true)),
            None => (flip, premul),
        };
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
