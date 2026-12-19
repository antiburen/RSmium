//! Objetos de extension de WebGL 1 (los que devuelve `getExtension`).

use super::*;

pub(super) fn register_exts(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let ext = |name: &str| Cls::new(cx, name);
    let consts = |rt: &mut Runtime, reg: &mut Reg, name: &str, list: &[(&str, u32)]| -> Res<()> {
        let id = reg.get(name);
        let l: Vec<(&str, u16)> = list.iter().map(|(n, v)| (*n, *v as u16)).collect();
        crate::classes::constants(rt, id, &l)
    };
    ext("ANGLE_instanced_arrays")
        .method("drawArraysInstancedANGLE", 4, |cx, rt, call| draw_instanced(cx, rt, call, false))
        .method("drawElementsInstancedANGLE", 5, |cx, rt, call| draw_instanced(cx, rt, call, true))
        .method("vertexAttribDivisorANGLE", 2, |cx, rt, call| {
            let d = ext_ctx(cx, rt, call, "ANGLE_instanced_arrays")?;
            need(cx, rt, call, 2, "vertexAttribDivisorANGLE")?;
            let (i, div) = (a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?);
            with(cx, d, |g| {
                if !g.lost {
                    let _ = g.call(Cmd::VertexAttribDivisor(i, div));
                }
            });
            UNDEF
        })
        .obj(rt, reg);
    consts(rt, reg, "ANGLE_instanced_arrays", &[("VERTEX_ATTRIB_ARRAY_DIVISOR_ANGLE", VERTEX_ATTRIB_ARRAY_DIVISOR_ANGLE)])?;
    ext("OES_vertex_array_object")
        .method("createVertexArrayOES", 0, |cx, rt, call| {
            let d = ext_ctx(cx, rt, call, "OES_vertex_array_object")?;
            let id = with(cx, d, |g| {
                if g.lost {
                    return None;
                }
                let id = g.alloc()?;
                g.call(Cmd::CreateVertexArray(id)).ok()?;
                Some(id)
            })
            .flatten();
            match id {
                Some(id) => new_wrapper(cx, rt, d, GlKind::VertexArray, id),
                None => Ok(Value::NULL),
            }
        })
        .method("deleteVertexArrayOES", 1, |cx, rt, call| {
            let d = ext_ctx(cx, rt, call, "OES_vertex_array_object")?;
            let a = obj_arg(cx, rt, call.arg(0), d, GlKind::VertexArray, "deleteVertexArrayOES")?;
            if let ObjArg::Ok(id) = a {
                let ok = with(cx, d, |g| !g.lost && g.call(Cmd::DeleteVertexArray(id)).is_ok());
                if ok == Some(true) {
                    with(cx, d, |g| g.objs.remove(&(GlKind::VertexArray, id)));
                    if let Some(od) = cx.obj_data(rt, call.arg(0))
                        && let Some(o) = cx.s.borrow_mut().objs.get_mut(od).and_then(ObjData::area_mut::<GlObj>)
                    {
                        o.deleted = true;
                    }
                }
            }
            UNDEF
        })
        .method("isVertexArrayOES", 1, |cx, rt, call| {
            let d = ext_ctx(cx, rt, call, "OES_vertex_array_object")?;
            let a = obj_arg(cx, rt, call.arg(0), d, GlKind::VertexArray, "isVertexArrayOES")?;
            let ObjArg::Ok(id) = a else { return boolean(false) };
            boolean(with(cx, d, |g| !g.lost && g.ever_bound.contains(&(GlKind::VertexArray, id))).unwrap_or(false))
        })
        .method("bindVertexArrayOES", 1, |cx, rt, call| {
            let d = ext_ctx(cx, rt, call, "OES_vertex_array_object")?;
            let a = obj_arg(cx, rt, call.arg(0), d, GlKind::VertexArray, "bindVertexArrayOES")?;
            if matches!(a, ObjArg::Deleted) {
                with(cx, d, |g| g.set_error(GlError::InvalidOperation));
                return UNDEF;
            }
            if let Some(id) = obj_id(cx, d, a) {
                with(cx, d, |g| {
                    if !g.lost && g.call(Cmd::BindVertexArray(id)).is_ok() && id != 0 {
                        g.ever_bound.insert((GlKind::VertexArray, id));
                    }
                });
            }
            UNDEF
        })
        .obj(rt, reg);
    consts(rt, reg, "OES_vertex_array_object", &[("VERTEX_ARRAY_BINDING_OES", VERTEX_ARRAY_BINDING_OES)])?;
    ext("WEBGL_lose_context")
        .method("loseContext", 0, |cx, rt, call| {
            let d = ext_ctx(cx, rt, call, "WEBGL_lose_context")?;
            let already = with(cx, d, |g| g.lost).unwrap_or(true);
            if already {
                with(cx, d, |g| g.set_error(GlError::InvalidOperation));
                return UNDEF;
            }
            with(cx, d, |g| g.send());
            lose(cx, rt, d, true);
            UNDEF
        })
        .method("restoreContext", 0, |cx, rt, call| {
            let d = ext_ctx(cx, rt, call, "WEBGL_lose_context")?;
            let ok = with(cx, d, |g| {
                if !g.lost || !g.lost_by_ext {
                    g.set_error(GlError::InvalidOperation);
                    false
                } else {
                    g.restorable = true;
                    true
                }
            })
            .unwrap_or(false);
            if ok {
                restore(cx, d);
            }
            UNDEF
        })
        .obj(rt, reg);
    ext("WEBGL_draw_buffers")
        .method("drawBuffersWEBGL", 1, |cx, rt, call| {
            let d = ext_ctx(cx, rt, call, "WEBGL_draw_buffers")?;
            need(cx, rt, call, 1, "drawBuffersWEBGL")?;
            let list = number_list(cx, rt, call.arg(0), false, "drawBuffersWEBGL")?;
            with(cx, d, |g| {
                if !g.lost {
                    if list.len() > caps::MAX_DRAW_BUFFERS as usize {
                        g.set_error(GlError::InvalidValue);
                    } else {
                        let _ = g.call(Cmd::DrawBuffers(list));
                    }
                }
            });
            UNDEF
        })
        .obj(rt, reg);
    let mut db: Vec<(String, u32)> =
        vec![("MAX_COLOR_ATTACHMENTS_WEBGL".into(), MAX_COLOR_ATTACHMENTS_WEBGL), ("MAX_DRAW_BUFFERS_WEBGL".into(), MAX_DRAW_BUFFERS_WEBGL)];
    for i in 0..16 {
        db.push((format!("COLOR_ATTACHMENT{i}_WEBGL"), COLOR_ATTACHMENT0 + i));
        db.push((format!("DRAW_BUFFER{i}_WEBGL"), DRAW_BUFFER0_WEBGL + i));
    }
    let db_ref: Vec<(&str, u32)> = db.iter().map(|(n, v)| (n.as_str(), *v)).collect();
    consts(rt, reg, "WEBGL_draw_buffers", &db_ref)?;
    let simple_exts: [(&str, &[(&str, u32)]); 13] = [
        ("EXT_blend_minmax", &[("MIN_EXT", MIN_EXT), ("MAX_EXT", MAX_EXT)]),
        (
            "EXT_color_buffer_half_float",
            &[
                ("RGBA16F_EXT", RGBA16F_EXT),
                ("FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE_EXT", FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE_EXT),
                ("UNSIGNED_NORMALIZED_EXT", UNSIGNED_NORMALIZED_EXT),
            ],
        ),
        ("EXT_frag_depth", &[]),
        ("EXT_shader_texture_lod", &[]),
        (
            "EXT_texture_filter_anisotropic",
            &[("TEXTURE_MAX_ANISOTROPY_EXT", TEXTURE_MAX_ANISOTROPY_EXT), ("MAX_TEXTURE_MAX_ANISOTROPY_EXT", MAX_TEXTURE_MAX_ANISOTROPY_EXT)],
        ),
        ("OES_element_index_uint", &[]),
        ("OES_standard_derivatives", &[("FRAGMENT_SHADER_DERIVATIVE_HINT_OES", FRAGMENT_SHADER_DERIVATIVE_HINT_OES)]),
        ("OES_texture_float", &[]),
        ("OES_texture_float_linear", &[]),
        ("OES_texture_half_float", &[("HALF_FLOAT_OES", HALF_FLOAT_OES)]),
        ("OES_texture_half_float_linear", &[]),
        (
            "WEBGL_color_buffer_float",
            &[
                ("RGBA32F_EXT", RGBA32F_EXT),
                ("FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE_EXT", FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE_EXT),
                ("UNSIGNED_NORMALIZED_EXT", UNSIGNED_NORMALIZED_EXT),
            ],
        ),
        ("WEBGL_depth_texture", &[("UNSIGNED_INT_24_8_WEBGL", UNSIGNED_INT_24_8_WEBGL)]),
    ];
    for (name, list) in simple_exts {
        ext(name).obj(rt, reg);
        consts(rt, reg, name, list)?;
    }
    // Las de WebGL 2 sin metodos ni constantes.
    for name in ["EXT_color_buffer_float", "EXT_float_blend"] {
        ext(name).obj(rt, reg);
    }
    Ok(())
}
