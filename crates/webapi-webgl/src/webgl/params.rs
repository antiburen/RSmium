//! `getParameter`: las respuestas salen del estado (`rsm_webgl::query`); aqui se convierten.

use super::*;

pub(super) fn get_parameter(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 1, "getParameter")?;
    let p = a_u32(cx, rt, call, 0)?;
    let o = with(cx, d, |g| parameter(g, p)).unwrap_or(Out::Null);
    out(cx, rt, d, o)
}

pub(super) fn parameter(g: &mut GlCtx, p: u32) -> Out {
    if g.lost {
        return Out::Null;
    }
    match g.st.parameter(p) {
        Ok(x) => param_out(g, x),
        Err(e) => {
            g.set_error(e);
            Out::Null
        }
    }
}

/// Valor de una consulta de `rsm-webgl` a lo que se entrega a la pagina.
pub(super) fn param_out(g: &GlCtx, x: rsm_webgl::query::Param) -> Out {
    use rsm_webgl::query::{ObjKind as K, Param as P};
    let kind = |k: K| match k {
        K::Buffer => GlKind::Buffer,
        K::Texture => GlKind::Texture,
        K::Renderbuffer => GlKind::Renderbuffer,
        K::Framebuffer => GlKind::Framebuffer,
        K::Program => GlKind::Program,
        K::VertexArray => GlKind::VertexArray,
        K::Sampler => GlKind::Sampler,
        K::Query => GlKind::Query,
        K::TransformFeedback => GlKind::TransformFeedback,
    };
    match x {
        P::Null => Out::Null,
        P::Num(n) => Out::Num(n),
        P::Bool(b) => Out::Bool(b),
        P::Str(s) => Out::Str(s),
        P::F32(v) => Out::F32(v),
        P::I32(v) => Out::I32(v),
        P::U32(v) => Out::U32(v),
        P::Bools(v) => Out::Bools(v),
        P::Obj(k, s) => super::v2::obj_by_serial(g, kind(k), s),
        P::Id(k, i) => Out::Obj(kind(k), i),
    }
}
