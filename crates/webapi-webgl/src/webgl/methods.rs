//! Metodos de `WebGLRenderingContextBase`: los mismos en `WebGLRenderingContext` y en
//! `WebGL2RenderingContext` (que anade o sustituye los suyos en [`super::v2`]).

use super::*;

/// Clase de contexto `name` con todos los metodos de WebGL 1.
pub(super) fn context_class(cx: &Rc<Cx>, name: &str) -> Cls {
    let mut c = Cls::new(cx, name)
        .getter("canvas", |cx, rt, call| {
            ctx_of(cx, rt, call.this).ok_or_else(|| cx.type_error(rt, "Illegal invocation"))?;
            cx.slot_get(rt, call.this, "canvas")
        })
        .getter("drawingBufferWidth", |cx, rt, call| {
            let d = this(cx, rt, call)?;
            num(with(cx, d, |g| if g.lost { 0 } else { g.width }).unwrap_or(0) as f64)
        })
        .getter("drawingBufferHeight", |cx, rt, call| {
            let d = this(cx, rt, call)?;
            num(with(cx, d, |g| if g.lost { 0 } else { g.height }).unwrap_or(0) as f64)
        })
        .getter("drawingBufferColorSpace", |_, rt, _| sv(rt, "srgb"))
        .getter("unpackColorSpace", |_, rt, _| sv(rt, "srgb"))
        .method("getContextAttributes", 0, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            let a = with(cx, d, |g| (!g.lost).then_some(g.attrs)).flatten();
            let Some(a) = a else { return Ok(Value::NULL) };
            let o = rt.object();
            for (k, v) in [
                ("alpha", a.alpha),
                ("antialias", a.antialias),
                ("depth", a.depth),
                ("failIfMajorPerformanceCaveat", false),
                ("powerPreference", false),
                ("premultipliedAlpha", a.premultiplied_alpha),
                ("preserveDrawingBuffer", a.preserve_drawing_buffer),
                ("stencil", a.stencil),
                ("desynchronized", false),
                ("xrCompatible", false),
            ] {
                if k == "powerPreference" {
                    let s = rt.string("default")?;
                    define(cx, rt, o, k, s)?;
                } else {
                    define(cx, rt, o, k, Value::boolean(v))?;
                }
            }
            Ok(o)
        })
        .method("isContextLost", 0, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            boolean(with(cx, d, |g| g.lost).unwrap_or(true))
        })
        .method("getSupportedExtensions", 0, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            if with(cx, d, |g| g.lost).unwrap_or(true) {
                return Ok(Value::NULL);
            }
            let f = cx.misc(rt, "gl_list");
            let list = with(cx, d, |g| g.st.exts.offered()).unwrap_or(gl::EXTENSIONS);
            let names: Vec<Value> = list.iter().map(|e| rt.string(e)).collect::<Result<_, _>>()?;
            call_fn(cx, rt, f, &names)
        })
        .method("getExtension", 1, get_extension)
        .method("getError", 0, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            num(with(cx, d, |g| {
                let e = g.error;
                g.error = NO_ERROR;
                e
            })
            .unwrap_or(NO_ERROR) as f64)
        })
        .method("activeTexture", 1, |cx, rt, call| simple(cx, rt, call, 1, "activeTexture", |cx, rt, call| Ok(Cmd::ActiveTexture(a_u32(cx, rt, call, 0)?))))
        .method("attachShader", 2, |cx, rt, call| two_objs(cx, rt, call, "attachShader", true))
        .method("detachShader", 2, |cx, rt, call| two_objs(cx, rt, call, "detachShader", false))
        .method("bindAttribLocation", 3, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 3, "bindAttribLocation")?;
            let a = obj_arg(cx, rt, call.arg(0), d, GlKind::Program, "bindAttribLocation")?;
            let index = a_u32(cx, rt, call, 1)?;
            let name = arg_str(cx, rt, call, 2)?;
            if let Some(p) = obj_id(cx, d, a) {
                with(cx, d, |g| {
                    if !g.lost {
                        if p == 0 {
                            g.set_error(GlError::InvalidValue);
                        } else {
                            let _ = g.call(Cmd::BindAttribLocation(p, index, name));
                        }
                    }
                });
            }
            UNDEF
        })
        .method("bindBuffer", 2, |cx, rt, call| bind(cx, rt, call, GlKind::Buffer, "bindBuffer"))
        .method("bindFramebuffer", 2, |cx, rt, call| bind(cx, rt, call, GlKind::Framebuffer, "bindFramebuffer"))
        .method("bindRenderbuffer", 2, |cx, rt, call| bind(cx, rt, call, GlKind::Renderbuffer, "bindRenderbuffer"))
        .method("bindTexture", 2, |cx, rt, call| bind(cx, rt, call, GlKind::Texture, "bindTexture"))
        .method("blendColor", 4, |cx, rt, call| {
            simple(cx, rt, call, 4, "blendColor", |cx, rt, call| {
                Ok(Cmd::BlendColor([a_f32(cx, rt, call, 0)?, a_f32(cx, rt, call, 1)?, a_f32(cx, rt, call, 2)?, a_f32(cx, rt, call, 3)?]))
            })
        })
        .method("blendEquation", 1, |cx, rt, call| {
            simple(cx, rt, call, 1, "blendEquation", |cx, rt, call| {
                let m = a_u32(cx, rt, call, 0)?;
                Ok(Cmd::BlendEquation(m, m))
            })
        })
        .method("blendEquationSeparate", 2, |cx, rt, call| {
            simple(cx, rt, call, 2, "blendEquationSeparate", |cx, rt, call| Ok(Cmd::BlendEquation(a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?)))
        })
        .method("blendFunc", 2, |cx, rt, call| {
            simple(cx, rt, call, 2, "blendFunc", |cx, rt, call| {
                let (s, d) = (a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?);
                Ok(Cmd::BlendFunc(s, d, s, d))
            })
        })
        .method("blendFuncSeparate", 4, |cx, rt, call| {
            simple(cx, rt, call, 4, "blendFuncSeparate", |cx, rt, call| {
                Ok(Cmd::BlendFunc(a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?, a_u32(cx, rt, call, 2)?, a_u32(cx, rt, call, 3)?))
            })
        })
        .method("bufferData", 3, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 3, "bufferData")?;
            let target = a_u32(cx, rt, call, 0)?;
            let v = call.arg(1);
            let usage = a_u32(cx, rt, call, 2)?;
            let cmd = if v.is_nullish() {
                None
            } else if let Some((view, bytes)) = view_bytes(rt, v) {
                let Some(bytes) = v2::view_range(cx, rt, call, 3, view, bytes, d)? else { return UNDEF };
                Some(Cmd::BufferData { target, size: bytes.len() as u32, data: Some(bytes), usage })
            } else {
                let n = a_i64(cx, rt, call, 1)?;
                if n < 0 || n > u32::MAX as i64 { None } else { Some(Cmd::BufferData { target, size: n as u32, data: None, usage }) }
            };
            with(cx, d, |g| {
                if !g.lost {
                    match cmd {
                        Some(c) => {
                            let _ = g.call(c);
                        }
                        None => g.set_error(GlError::InvalidValue),
                    }
                }
            });
            UNDEF
        })
        .method("bufferSubData", 3, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 3, "bufferSubData")?;
            let target = a_u32(cx, rt, call, 0)?;
            let off = a_i64(cx, rt, call, 1)?;
            let Some((view, bytes)) = view_bytes(rt, call.arg(2)) else {
                return Err(cx.type_error(rt, "Failed to execute 'bufferSubData' on 'WebGLRenderingContext': parameter 3 is not of type 'ArrayBuffer'."));
            };
            let Some(bytes) = v2::view_range(cx, rt, call, 3, view, bytes, d)? else { return UNDEF };
            with(cx, d, |g| {
                if !g.lost {
                    if off < 0 || off > u32::MAX as i64 {
                        g.set_error(GlError::InvalidValue);
                    } else {
                        let _ = g.call(Cmd::BufferSubData { target, offset: off as u32, data: bytes });
                    }
                }
            });
            UNDEF
        })
        .method("checkFramebufferStatus", 1, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 1, "checkFramebufferStatus")?;
            let t = a_u32(cx, rt, call, 0)?;
            num(with(cx, d, |g| {
                if g.lost {
                    return 0;
                }
                match t {
                    FRAMEBUFFER => g.st.fb_status(),
                    DRAW_FRAMEBUFFER if g.st.exts.webgl2 => g.st.fb_status(),
                    READ_FRAMEBUFFER if g.st.exts.webgl2 => g.st.read_fb_status(),
                    _ => {
                        g.set_error(GlError::InvalidEnum);
                        0
                    }
                }
            })
            .unwrap_or(0) as f64)
        })
        .method("clear", 1, |cx, rt, call| simple(cx, rt, call, 1, "clear", |cx, rt, call| Ok(Cmd::Clear(a_u32(cx, rt, call, 0)?))))
        .method("clearColor", 4, |cx, rt, call| {
            simple(cx, rt, call, 4, "clearColor", |cx, rt, call| {
                Ok(Cmd::ClearColor([a_f32(cx, rt, call, 0)?, a_f32(cx, rt, call, 1)?, a_f32(cx, rt, call, 2)?, a_f32(cx, rt, call, 3)?]))
            })
        })
        .method("clearDepth", 1, |cx, rt, call| simple(cx, rt, call, 1, "clearDepth", |cx, rt, call| Ok(Cmd::ClearDepth(a_f32(cx, rt, call, 0)?))))
        .method("clearStencil", 1, |cx, rt, call| simple(cx, rt, call, 1, "clearStencil", |cx, rt, call| Ok(Cmd::ClearStencil(a_i32(cx, rt, call, 0)?))))
        .method("colorMask", 4, |cx, rt, call| {
            simple(cx, rt, call, 4, "colorMask", |_, rt, call| {
                Ok(Cmd::ColorMask([to_bool(rt, call.arg(0)), to_bool(rt, call.arg(1)), to_bool(rt, call.arg(2)), to_bool(rt, call.arg(3))]))
            })
        })
        .method("compileShader", 1, |cx, rt, call| one_obj(cx, rt, call, GlKind::Shader, "compileShader", Cmd::CompileShader))
        .method("linkProgram", 1, |cx, rt, call| one_obj(cx, rt, call, GlKind::Program, "linkProgram", Cmd::LinkProgram))
        .method("validateProgram", 1, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 1, "validateProgram")?;
            let a = obj_arg(cx, rt, call.arg(0), d, GlKind::Program, "validateProgram")?;
            obj_id(cx, d, a);
            UNDEF
        })
        .method("useProgram", 1, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 1, "useProgram")?;
            let a = obj_arg(cx, rt, call.arg(0), d, GlKind::Program, "useProgram")?;
            if let Some(id) = obj_id(cx, d, a) {
                with(cx, d, |g| {
                    if !g.lost {
                        let _ = g.call(Cmd::UseProgram(id));
                    }
                });
            }
            UNDEF
        })
        .method("compressedTexImage2D", 7, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 7, "compressedTexImage2D")?;
            with(cx, d, |g| {
                if !g.lost {
                    g.set_error(GlError::InvalidEnum)
                }
            });
            UNDEF
        })
        .method("compressedTexSubImage2D", 8, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 8, "compressedTexSubImage2D")?;
            with(cx, d, |g| {
                if !g.lost {
                    g.set_error(GlError::InvalidEnum)
                }
            });
            UNDEF
        })
        .method("copyTexImage2D", 8, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 8, "copyTexImage2D")?;
            let mut a = [0i32; 8];
            for (i, s) in a.iter_mut().enumerate() {
                *s = a_i32(cx, rt, call, i)?;
            }
            with(cx, d, |g| {
                if g.lost {
                    return;
                }
                if a[7] != 0 {
                    g.set_error(GlError::InvalidValue);
                    return;
                }
                let _ = g.call(Cmd::CopyTexImage2D { target: a[0] as u32, level: a[1], internal: a[2] as u32, x: a[3], y: a[4], width: a[5], height: a[6] });
            });
            UNDEF
        })
        .method("copyTexSubImage2D", 8, |cx, rt, call| {
            simple(cx, rt, call, 8, "copyTexSubImage2D", |cx, rt, call| {
                Ok(Cmd::CopyTexSubImage2D {
                    target: a_u32(cx, rt, call, 0)?,
                    level: a_i32(cx, rt, call, 1)?,
                    xoff: a_i32(cx, rt, call, 2)?,
                    yoff: a_i32(cx, rt, call, 3)?,
                    x: a_i32(cx, rt, call, 4)?,
                    y: a_i32(cx, rt, call, 5)?,
                    width: a_i32(cx, rt, call, 6)?,
                    height: a_i32(cx, rt, call, 7)?,
                })
            })
        })
        .method("createBuffer", 0, |cx, rt, call| create(cx, rt, call, GlKind::Buffer))
        .method("createFramebuffer", 0, |cx, rt, call| create(cx, rt, call, GlKind::Framebuffer))
        .method("createProgram", 0, |cx, rt, call| create(cx, rt, call, GlKind::Program))
        .method("createRenderbuffer", 0, |cx, rt, call| create(cx, rt, call, GlKind::Renderbuffer))
        .method("createTexture", 0, |cx, rt, call| create(cx, rt, call, GlKind::Texture))
        .method("createShader", 1, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 1, "createShader")?;
            let ty = a_u32(cx, rt, call, 0)?;
            let id = with(cx, d, |g| {
                if g.lost {
                    return None;
                }
                let id = g.alloc()?;
                g.call(Cmd::CreateShader(id, ty)).ok()?;
                Some(id)
            })
            .flatten();
            match id {
                Some(id) => new_wrapper(cx, rt, d, GlKind::Shader, id),
                None => Ok(Value::NULL),
            }
        })
        .method("cullFace", 1, |cx, rt, call| simple(cx, rt, call, 1, "cullFace", |cx, rt, call| Ok(Cmd::CullFace(a_u32(cx, rt, call, 0)?))))
        .method("deleteBuffer", 1, |cx, rt, call| delete(cx, rt, call, GlKind::Buffer, "deleteBuffer"))
        .method("deleteFramebuffer", 1, |cx, rt, call| delete(cx, rt, call, GlKind::Framebuffer, "deleteFramebuffer"))
        .method("deleteProgram", 1, |cx, rt, call| delete(cx, rt, call, GlKind::Program, "deleteProgram"))
        .method("deleteRenderbuffer", 1, |cx, rt, call| delete(cx, rt, call, GlKind::Renderbuffer, "deleteRenderbuffer"))
        .method("deleteShader", 1, |cx, rt, call| delete(cx, rt, call, GlKind::Shader, "deleteShader"))
        .method("deleteTexture", 1, |cx, rt, call| delete(cx, rt, call, GlKind::Texture, "deleteTexture"))
        .method("depthFunc", 1, |cx, rt, call| simple(cx, rt, call, 1, "depthFunc", |cx, rt, call| Ok(Cmd::DepthFunc(a_u32(cx, rt, call, 0)?))))
        .method("depthMask", 1, |cx, rt, call| simple(cx, rt, call, 1, "depthMask", |_, rt, call| Ok(Cmd::DepthMask(to_bool(rt, call.arg(0))))))
        .method("depthRange", 2, |cx, rt, call| {
            simple(cx, rt, call, 2, "depthRange", |cx, rt, call| Ok(Cmd::DepthRange(a_f32(cx, rt, call, 0)?, a_f32(cx, rt, call, 1)?)))
        })
        .method("disable", 1, |cx, rt, call| simple(cx, rt, call, 1, "disable", |cx, rt, call| Ok(Cmd::Disable(a_u32(cx, rt, call, 0)?))))
        .method("enable", 1, |cx, rt, call| simple(cx, rt, call, 1, "enable", |cx, rt, call| Ok(Cmd::Enable(a_u32(cx, rt, call, 0)?))))
        .method("disableVertexAttribArray", 1, |cx, rt, call| {
            simple(cx, rt, call, 1, "disableVertexAttribArray", |cx, rt, call| Ok(Cmd::DisableVertexAttribArray(a_u32(cx, rt, call, 0)?)))
        })
        .method("enableVertexAttribArray", 1, |cx, rt, call| {
            simple(cx, rt, call, 1, "enableVertexAttribArray", |cx, rt, call| Ok(Cmd::EnableVertexAttribArray(a_u32(cx, rt, call, 0)?)))
        })
        .method("drawArrays", 3, |cx, rt, call| {
            simple(cx, rt, call, 3, "drawArrays", |cx, rt, call| {
                Ok(Cmd::DrawArrays { mode: a_u32(cx, rt, call, 0)?, first: a_i32(cx, rt, call, 1)?, count: a_i32(cx, rt, call, 2)?, instances: 1 })
            })
        })
        .method("drawElements", 4, |cx, rt, call| {
            simple(cx, rt, call, 4, "drawElements", |cx, rt, call| {
                Ok(Cmd::DrawElements {
                    mode: a_u32(cx, rt, call, 0)?,
                    count: a_i32(cx, rt, call, 1)?,
                    ty: a_u32(cx, rt, call, 2)?,
                    offset: a_i64(cx, rt, call, 3)?,
                    instances: 1,
                })
            })
        })
        .method("finish", 0, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            let lost_now = with(cx, d, |g| !g.lost && !g.send()).unwrap_or(false);
            if lost_now {
                lose(cx, rt, d, false);
            }
            UNDEF
        })
        .method("flush", 0, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            let lost_now = with(cx, d, |g| !g.lost && !g.post()).unwrap_or(false);
            if lost_now {
                lose(cx, rt, d, false);
            }
            UNDEF
        })
        .method("framebufferRenderbuffer", 4, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 4, "framebufferRenderbuffer")?;
            let (t, att, rt_) = (a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?, a_u32(cx, rt, call, 2)?);
            let a = obj_arg(cx, rt, call.arg(3), d, GlKind::Renderbuffer, "framebufferRenderbuffer")?;
            if let Some(id) = obj_id(cx, d, a) {
                with(cx, d, |g| {
                    if !g.lost {
                        let _ = g.call(Cmd::FramebufferRenderbuffer { target: t, attachment: att, rbtarget: rt_, rb: id });
                    }
                });
            }
            UNDEF
        })
        .method("framebufferTexture2D", 5, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 5, "framebufferTexture2D")?;
            let (t, att, tt) = (a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?, a_u32(cx, rt, call, 2)?);
            let a = obj_arg(cx, rt, call.arg(3), d, GlKind::Texture, "framebufferTexture2D")?;
            let level = a_i32(cx, rt, call, 4)?;
            if let Some(id) = obj_id(cx, d, a) {
                with(cx, d, |g| {
                    if !g.lost {
                        let _ = g.call(Cmd::FramebufferTexture2D { target: t, attachment: att, textarget: tt, tex: id, level });
                    }
                });
            }
            UNDEF
        })
        .method("frontFace", 1, |cx, rt, call| simple(cx, rt, call, 1, "frontFace", |cx, rt, call| Ok(Cmd::FrontFace(a_u32(cx, rt, call, 0)?))))
        .method("generateMipmap", 1, |cx, rt, call| simple(cx, rt, call, 1, "generateMipmap", |cx, rt, call| Ok(Cmd::GenerateMipmap(a_u32(cx, rt, call, 0)?))))
        .method("getActiveAttrib", 2, |cx, rt, call| active_info(cx, rt, call, false))
        .method("getActiveUniform", 2, |cx, rt, call| active_info(cx, rt, call, true))
        .method("getAttachedShaders", 1, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 1, "getAttachedShaders")?;
            let a = obj_arg(cx, rt, call.arg(0), d, GlKind::Program, "getAttachedShaders")?;
            let ids = with(cx, d, |g| {
                if g.lost {
                    return None;
                }
                let ObjArg::Ok(id) = a else {
                    g.set_error(GlError::InvalidOperation);
                    return None;
                };
                let p = g.st.programs.get(&id)?.borrow();
                let serials: Vec<u64> = [&p.vs, &p.fs].iter().filter_map(|s| s.as_ref().map(|s| s.borrow().track.serial)).collect();
                drop(p);
                Some(g.st.shaders.iter().filter(|(_, s)| serials.contains(&s.borrow().track.serial)).map(|x| *x.0).collect::<Vec<u32>>())
            })
            .flatten();
            let Some(ids) = ids else { return Ok(Value::NULL) };
            let vals: Vec<Value> = ids.iter().filter_map(|i| with(cx, d, |g| g.objs.get(&(GlKind::Shader, *i)).map(|r| r.get(rt))).flatten()).collect();
            let f = cx.misc(rt, "gl_list");
            call_fn(cx, rt, f, &vals)
        })
        .method("getAttribLocation", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 2, "getAttribLocation")?;
            let a = obj_arg(cx, rt, call.arg(0), d, GlKind::Program, "getAttribLocation")?;
            let name = arg_str(cx, rt, call, 1)?;
            num(with(cx, d, |g| {
                if g.lost {
                    return -1;
                }
                let ObjArg::Ok(id) = a else {
                    g.set_error(GlError::InvalidOperation);
                    return -1;
                };
                if name.len() > 256 || bad_name(&name) {
                    g.set_error(GlError::InvalidValue);
                    return -1;
                }
                let Some(p) = g.st.programs.get(&id) else { return -1 };
                let p = p.borrow();
                if !p.link_status {
                    drop(p);
                    g.set_error(GlError::InvalidOperation);
                    return -1;
                }
                p.linked.as_ref().and_then(|l| l.borrow().prog.attrib_location(&name)).map_or(-1, |l| l as i64)
            })
            .unwrap_or(-1) as f64)
        })
        .method("getBufferParameter", 2, buffer_param)
        .method("getParameter", 1, get_parameter)
        .method("getFramebufferAttachmentParameter", 3, attachment_param)
        .method("getProgramParameter", 2, program_param)
        .method("getProgramInfoLog", 1, |cx, rt, call| {
            text_of(cx, rt, call, GlKind::Program, "getProgramInfoLog", |g, id| g.st.programs.get(&id).map(|p| p.borrow().log.clone()))
        })
        .method("getRenderbufferParameter", 2, renderbuffer_param)
        .method("getShaderParameter", 2, shader_param)
        .method("getShaderInfoLog", 1, |cx, rt, call| {
            text_of(cx, rt, call, GlKind::Shader, "getShaderInfoLog", |g, id| g.st.shaders.get(&id).map(|s| s.borrow().log.clone()))
        })
        .method("getShaderSource", 1, |cx, rt, call| {
            text_of(cx, rt, call, GlKind::Shader, "getShaderSource", |g, id| g.st.shaders.get(&id).map(|s| s.borrow().source.clone()))
        })
        .method("getShaderPrecisionFormat", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 2, "getShaderPrecisionFormat")?;
            let (sh, p) = (a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?);
            let r = with(cx, d, |g| {
                if g.lost {
                    return None;
                }
                if !matches!(sh, VERTEX_SHADER | FRAGMENT_SHADER) || !(LOW_FLOAT..=HIGH_INT).contains(&p) {
                    g.set_error(GlError::InvalidEnum);
                    return None;
                }
                Some(if p <= HIGH_FLOAT { [127, 127, 23] } else { [31, 30, 0] })
            })
            .flatten();
            match r {
                Some(v) => {
                    let c = cx.c().get("WebGLShaderPrecisionFormat");
                    cx.new_obj(rt, c, ObjData::area_new(GlPrec(v)))
                }
                None => Ok(Value::NULL),
            }
        })
        .method("getTexParameter", 2, tex_param)
        .method("getUniform", 2, get_uniform)
        .method("getUniformLocation", 2, uniform_location)
        .method("getVertexAttrib", 2, get_vertex_attrib)
        .method("getVertexAttribOffset", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 2, "getVertexAttribOffset")?;
            let (i, p) = (a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?);
            num(with(cx, d, |g| {
                if g.lost {
                    return 0;
                }
                if i >= caps::MAX_VERTEX_ATTRIBS {
                    g.set_error(GlError::InvalidValue);
                    return 0;
                }
                if p != VERTEX_ATTRIB_ARRAY_POINTER {
                    g.set_error(GlError::InvalidEnum);
                    return 0;
                }
                g.st.current_vao().borrow().attribs[i as usize].offset
            })
            .unwrap_or(0) as f64)
        })
        .method("hint", 2, |cx, rt, call| simple(cx, rt, call, 2, "hint", |cx, rt, call| Ok(Cmd::Hint(a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?))))
        .method("isBuffer", 1, |cx, rt, call| is_obj(cx, rt, call, GlKind::Buffer, "isBuffer"))
        .method("isFramebuffer", 1, |cx, rt, call| is_obj(cx, rt, call, GlKind::Framebuffer, "isFramebuffer"))
        .method("isProgram", 1, |cx, rt, call| is_obj(cx, rt, call, GlKind::Program, "isProgram"))
        .method("isRenderbuffer", 1, |cx, rt, call| is_obj(cx, rt, call, GlKind::Renderbuffer, "isRenderbuffer"))
        .method("isShader", 1, |cx, rt, call| is_obj(cx, rt, call, GlKind::Shader, "isShader"))
        .method("isTexture", 1, |cx, rt, call| is_obj(cx, rt, call, GlKind::Texture, "isTexture"))
        .method("isEnabled", 1, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 1, "isEnabled")?;
            let cap = a_u32(cx, rt, call, 0)?;
            boolean(
                with(cx, d, |g| {
                    if g.lost {
                        return false;
                    }
                    let c = g.st.caps;
                    match cap {
                        BLEND => c.blend,
                        CULL_FACE => c.cull_face,
                        DEPTH_TEST => c.depth_test,
                        DITHER => c.dither,
                        POLYGON_OFFSET_FILL => c.polygon_offset_fill,
                        SAMPLE_ALPHA_TO_COVERAGE => c.sample_alpha_to_coverage,
                        SAMPLE_COVERAGE => c.sample_coverage,
                        SCISSOR_TEST => c.scissor_test,
                        STENCIL_TEST => c.stencil_test,
                        _ => {
                            g.set_error(GlError::InvalidEnum);
                            false
                        }
                    }
                })
                .unwrap_or(false),
            )
        })
        .method("lineWidth", 1, |cx, rt, call| simple(cx, rt, call, 1, "lineWidth", |cx, rt, call| Ok(Cmd::LineWidth(a_f32(cx, rt, call, 0)?))))
        .method("pixelStorei", 2, |cx, rt, call| {
            simple(cx, rt, call, 2, "pixelStorei", |cx, rt, call| {
                let p = a_u32(cx, rt, call, 0)?;
                let v =
                    if matches!(p, UNPACK_FLIP_Y_WEBGL | UNPACK_PREMULTIPLY_ALPHA_WEBGL) { to_bool(rt, call.arg(1)) as i32 } else { a_i32(cx, rt, call, 1)? };
                Ok(Cmd::PixelStore(p, v))
            })
        })
        .method("polygonOffset", 2, |cx, rt, call| {
            simple(cx, rt, call, 2, "polygonOffset", |cx, rt, call| Ok(Cmd::PolygonOffset(a_f32(cx, rt, call, 0)?, a_f32(cx, rt, call, 1)?)))
        })
        .method("readPixels", 7, read_pixels)
        .method("renderbufferStorage", 4, |cx, rt, call| {
            simple(cx, rt, call, 4, "renderbufferStorage", |cx, rt, call| {
                Ok(Cmd::RenderbufferStorage {
                    target: a_u32(cx, rt, call, 0)?,
                    internal: a_u32(cx, rt, call, 1)?,
                    width: a_i32(cx, rt, call, 2)?,
                    height: a_i32(cx, rt, call, 3)?,
                })
            })
        })
        .method("sampleCoverage", 2, |cx, rt, call| {
            simple(cx, rt, call, 2, "sampleCoverage", |cx, rt, call| Ok(Cmd::SampleCoverage(a_f32(cx, rt, call, 0)?, to_bool(rt, call.arg(1)))))
        })
        .method("scissor", 4, |cx, rt, call| {
            simple(cx, rt, call, 4, "scissor", |cx, rt, call| {
                Ok(Cmd::Scissor([a_i32(cx, rt, call, 0)?, a_i32(cx, rt, call, 1)?, a_i32(cx, rt, call, 2)?, a_i32(cx, rt, call, 3)?]))
            })
        })
        .method("viewport", 4, |cx, rt, call| {
            simple(cx, rt, call, 4, "viewport", |cx, rt, call| {
                Ok(Cmd::Viewport([a_i32(cx, rt, call, 0)?, a_i32(cx, rt, call, 1)?, a_i32(cx, rt, call, 2)?, a_i32(cx, rt, call, 3)?]))
            })
        })
        .method("shaderSource", 2, |cx, rt, call| {
            let d = this(cx, rt, call)?;
            need_n(cx, rt, call, 2, "shaderSource")?;
            let a = obj_arg(cx, rt, call.arg(0), d, GlKind::Shader, "shaderSource")?;
            let src = arg_str(cx, rt, call, 1)?;
            if let Some(id) = obj_id(cx, d, a) {
                with(cx, d, |g| {
                    if !g.lost {
                        if id == 0 {
                            g.set_error(GlError::InvalidValue);
                        } else {
                            let _ = g.call(Cmd::ShaderSource(id, src));
                        }
                    }
                });
            }
            UNDEF
        })
        .method("stencilFunc", 3, |cx, rt, call| {
            simple(cx, rt, call, 3, "stencilFunc", |cx, rt, call| {
                Ok(Cmd::StencilFunc(FRONT_AND_BACK, a_u32(cx, rt, call, 0)?, a_i32(cx, rt, call, 1)?, a_u32(cx, rt, call, 2)?))
            })
        })
        .method("stencilFuncSeparate", 4, |cx, rt, call| {
            simple(cx, rt, call, 4, "stencilFuncSeparate", |cx, rt, call| {
                Ok(Cmd::StencilFunc(a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?, a_i32(cx, rt, call, 2)?, a_u32(cx, rt, call, 3)?))
            })
        })
        .method("stencilMask", 1, |cx, rt, call| {
            simple(cx, rt, call, 1, "stencilMask", |cx, rt, call| Ok(Cmd::StencilMask(FRONT_AND_BACK, a_u32(cx, rt, call, 0)?)))
        })
        .method("stencilMaskSeparate", 2, |cx, rt, call| {
            simple(cx, rt, call, 2, "stencilMaskSeparate", |cx, rt, call| Ok(Cmd::StencilMask(a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?)))
        })
        .method("stencilOp", 3, |cx, rt, call| {
            simple(cx, rt, call, 3, "stencilOp", |cx, rt, call| {
                Ok(Cmd::StencilOp(FRONT_AND_BACK, a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?, a_u32(cx, rt, call, 2)?))
            })
        })
        .method("stencilOpSeparate", 4, |cx, rt, call| {
            simple(cx, rt, call, 4, "stencilOpSeparate", |cx, rt, call| {
                Ok(Cmd::StencilOp(a_u32(cx, rt, call, 0)?, a_u32(cx, rt, call, 1)?, a_u32(cx, rt, call, 2)?, a_u32(cx, rt, call, 3)?))
            })
        })
        .method("texImage2D", 6, |cx, rt, call| tex_image(cx, rt, call, false))
        .method("texSubImage2D", 7, |cx, rt, call| tex_image(cx, rt, call, true))
        .method("texParameterf", 3, |cx, rt, call| {
            simple(cx, rt, call, 3, "texParameterf", |cx, rt, call| {
                Ok(Cmd::TexParameterF { target: a_u32(cx, rt, call, 0)?, pname: a_u32(cx, rt, call, 1)?, value: a_f32(cx, rt, call, 2)? })
            })
        })
        .method("texParameteri", 3, |cx, rt, call| {
            simple(cx, rt, call, 3, "texParameteri", |cx, rt, call| {
                Ok(Cmd::TexParameterI { target: a_u32(cx, rt, call, 0)?, pname: a_u32(cx, rt, call, 1)?, value: a_i32(cx, rt, call, 2)? })
            })
        })
        .method("vertexAttribPointer", 6, |cx, rt, call| {
            simple(cx, rt, call, 6, "vertexAttribPointer", |cx, rt, call| {
                Ok(Cmd::VertexAttribPointer {
                    index: a_u32(cx, rt, call, 0)?,
                    size: a_i32(cx, rt, call, 1)?,
                    ty: a_u32(cx, rt, call, 2)?,
                    normalized: to_bool(rt, call.arg(3)),
                    stride: a_i32(cx, rt, call, 4)?,
                    offset: a_i64(cx, rt, call, 5)?,
                })
            })
        });
    // uniform* y vertexAttrib*.
    for n in 1u8..=4 {
        let f = format!("uniform{n}f");
        let fv = format!("uniform{n}fv");
        let i = format!("uniform{n}i");
        let iv = format!("uniform{n}iv");
        let (f2, fv2, i2, iv2) = (f.clone(), fv.clone(), i.clone(), iv.clone());
        c = c
            .method(&f, 1 + n as u32, move |cx, rt, call| uniform(cx, rt, call, UKind::Float(n), false, &f2))
            .method(&fv, 2, move |cx, rt, call| uniform(cx, rt, call, UKind::Float(n), true, &fv2))
            .method(&i, 1 + n as u32, move |cx, rt, call| uniform(cx, rt, call, UKind::Int(n), false, &i2))
            .method(&iv, 2, move |cx, rt, call| uniform(cx, rt, call, UKind::Int(n), true, &iv2));
        if n >= 2 {
            let m = format!("uniformMatrix{n}fv");
            let m2 = m.clone();
            c = c.method(&m, 3, move |cx, rt, call| uniform(cx, rt, call, UKind::Mat(n), false, &m2));
        }
        let va = format!("vertexAttrib{n}f");
        let vav = format!("vertexAttrib{n}fv");
        let (va2, vav2) = (va.clone(), vav.clone());
        let nn = n as usize;
        c = c
            .method(&va, 1 + n as u32, move |cx, rt, call| vertex_attrib(cx, rt, call, nn, false, &va2))
            .method(&vav, 2, move |cx, rt, call| vertex_attrib(cx, rt, call, nn, true, &vav2));
    }
    c
}
