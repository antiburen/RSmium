//! Subida de texturas de WebGL 1 (`texImage2D` y `texSubImage2D`) y conversiones de imagenes.

use super::*;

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
            let Some(view) = rt.allow_shared_len(pv).map(|_| rt.typed_array_type(pv).unwrap_or("ArrayBuffer")) else {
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
            let need = rows_len(row, h as usize, align as usize).unwrap_or(usize::MAX);
            let bytes = rt.allow_shared_range(pv, 0, need).unwrap_or_default();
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
