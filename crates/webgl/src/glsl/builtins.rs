//! Funciones predefinidas de GLSL ES: firmas por version, etapa y extension, y plegado de
//! constantes de las que no son de texturas.

use super::ir::{Cv, Dim, Kind, Scalar, Stage, Ty, Version};

pub struct Cx<'a> {
    pub stage: Stage,
    pub version: Version,
    pub exts: &'a [String],
}

impl Cx<'_> {
    fn ext(&self, e: &str) -> bool {
        self.exts.iter().any(|x| x == e)
    }
    fn es3(&self) -> bool {
        self.version == Version::Es300
    }
    fn frag(&self) -> bool {
        self.stage == Stage::Fragment
    }
}

fn gen_f(t: Ty) -> bool {
    t.array == 0 && matches!(t.kind, Kind::Vec(Scalar::Float, _))
}
fn gen_i(t: Ty) -> bool {
    t.array == 0 && matches!(t.kind, Kind::Vec(Scalar::Int, _))
}
fn gen_u(t: Ty) -> bool {
    t.array == 0 && matches!(t.kind, Kind::Vec(Scalar::Uint, _))
}
fn gen_b(t: Ty) -> bool {
    t.array == 0 && matches!(t.kind, Kind::Vec(Scalar::Bool, _))
}
fn vecn(t: Ty) -> bool {
    t.array == 0 && matches!(t.kind, Kind::Vec(_, n) if n > 1)
}
fn is_f(t: Ty) -> bool {
    t == Ty::FLOAT
}
fn vf(n: u8) -> Ty {
    Ty::vec(Scalar::Float, n)
}
fn sampler(t: Ty, dim: Dim, s: Scalar, shadow: bool) -> bool {
    t.array == 0 && matches!(t.kind, Kind::Sampler(x) if x.dim == dim && x.scalar == s && x.shadow == shadow)
}
fn any_sampler(t: Ty) -> Option<(Dim, Scalar, bool)> {
    match t.kind {
        Kind::Sampler(x) if t.array == 0 => Some((x.dim, x.scalar, x.shadow)),
        _ => None,
    }
}

/// Nombres de todas las funciones predefinidas (para saber si un nombre lo es).
pub const NAMES: &[&str] = &[
    "radians",
    "degrees",
    "sin",
    "cos",
    "tan",
    "asin",
    "acos",
    "atan",
    "sinh",
    "cosh",
    "tanh",
    "asinh",
    "acosh",
    "atanh",
    "pow",
    "exp",
    "log",
    "exp2",
    "log2",
    "sqrt",
    "inversesqrt",
    "abs",
    "sign",
    "floor",
    "trunc",
    "round",
    "roundEven",
    "ceil",
    "fract",
    "mod",
    "modf",
    "min",
    "max",
    "clamp",
    "mix",
    "step",
    "smoothstep",
    "isnan",
    "isinf",
    "floatBitsToInt",
    "floatBitsToUint",
    "intBitsToFloat",
    "uintBitsToFloat",
    "packSnorm2x16",
    "unpackSnorm2x16",
    "packUnorm2x16",
    "unpackUnorm2x16",
    "packHalf2x16",
    "unpackHalf2x16",
    "length",
    "distance",
    "dot",
    "cross",
    "normalize",
    "faceforward",
    "reflect",
    "refract",
    "matrixCompMult",
    "outerProduct",
    "transpose",
    "determinant",
    "inverse",
    "lessThan",
    "lessThanEqual",
    "greaterThan",
    "greaterThanEqual",
    "equal",
    "notEqual",
    "any",
    "all",
    "not",
    "texture2D",
    "texture2DProj",
    "texture2DLod",
    "texture2DProjLod",
    "textureCube",
    "textureCubeLod",
    "texture2DLodEXT",
    "texture2DProjLodEXT",
    "textureCubeLodEXT",
    "texture2DGradEXT",
    "texture2DProjGradEXT",
    "textureCubeGradEXT",
    "dFdx",
    "dFdy",
    "fwidth",
    "textureSize",
    "texture",
    "textureProj",
    "textureLod",
    "textureOffset",
    "texelFetch",
    "texelFetchOffset",
    "textureProjOffset",
    "textureLodOffset",
    "textureProjLod",
    "textureProjLodOffset",
    "textureGrad",
    "textureGradOffset",
    "textureProjGrad",
    "textureProjGradOffset",
];

/// Es una funcion de texturas (no se pliega ni cuenta como expresion de indice constante).
pub fn is_texture(name: &str) -> bool {
    name.starts_with("texture") || name.starts_with("texel")
}

/// Resuelve una llamada. `None`: no hay funcion predefinida con ese nombre visible en esta
/// version, etapa y extensiones. `Some(Err)`: existe pero no con esos argumentos.
pub fn resolve(name: &str, a: &[Ty], cx: &Cx) -> Option<Result<(&'static str, Ty), ()>> {
    let sname: &'static str = NAMES.iter().find(|n| **n == name)?;
    let es3 = cx.es3();
    // Disponibilidad del nombre.
    let available = match name {
        "texture2D" | "texture2DProj" | "textureCube" => !es3,
        "texture2DLod" | "texture2DProjLod" | "textureCubeLod" => !es3 && !cx.frag(),
        "texture2DLodEXT" | "texture2DProjLodEXT" | "textureCubeLodEXT" | "texture2DGradEXT" | "texture2DProjGradEXT" | "textureCubeGradEXT" => {
            !es3 && cx.frag() && cx.ext("GL_EXT_shader_texture_lod")
        }
        "dFdx" | "dFdy" | "fwidth" => cx.frag() && (es3 || cx.ext("GL_OES_standard_derivatives")),
        "sinh"
        | "cosh"
        | "tanh"
        | "asinh"
        | "acosh"
        | "atanh"
        | "trunc"
        | "round"
        | "roundEven"
        | "modf"
        | "isnan"
        | "isinf"
        | "floatBitsToInt"
        | "floatBitsToUint"
        | "intBitsToFloat"
        | "uintBitsToFloat"
        | "packSnorm2x16"
        | "unpackSnorm2x16"
        | "packUnorm2x16"
        | "unpackUnorm2x16"
        | "packHalf2x16"
        | "unpackHalf2x16"
        | "outerProduct"
        | "transpose"
        | "determinant"
        | "inverse"
        | "textureSize"
        | "texture"
        | "textureProj"
        | "textureLod"
        | "textureOffset"
        | "texelFetch"
        | "texelFetchOffset"
        | "textureProjOffset"
        | "textureLodOffset"
        | "textureProjLod"
        | "textureProjLodOffset"
        | "textureGrad"
        | "textureGradOffset"
        | "textureProjGrad"
        | "textureProjGradOffset" => es3,
        _ => true,
    };
    if !available {
        return None;
    }
    let num3 = |t: Ty| gen_f(t) || (es3 && (gen_i(t) || gen_u(t)));
    let r: Option<Ty> = match (name, a) {
        (
            "radians" | "degrees" | "sin" | "cos" | "tan" | "asin" | "acos" | "exp" | "log" | "exp2" | "log2" | "sqrt" | "inversesqrt" | "floor" | "ceil"
            | "fract" | "normalize",
            [x],
        ) if gen_f(*x) => Some(*x),
        ("sinh" | "cosh" | "tanh" | "asinh" | "acosh" | "atanh" | "trunc" | "round" | "roundEven", [x]) if gen_f(*x) => Some(*x),
        ("dFdx" | "dFdy" | "fwidth", [x]) if gen_f(*x) => Some(*x),
        ("abs" | "sign", [x]) if gen_f(*x) || (es3 && gen_i(*x)) => Some(*x),
        ("atan", [x]) if gen_f(*x) => Some(*x),
        ("atan" | "pow", [x, y]) if gen_f(*x) && x == y => Some(*x),
        ("mod", [x, y]) if gen_f(*x) && (x == y || is_f(*y)) => Some(*x),
        ("modf", [x, y]) if gen_f(*x) && x == y => Some(*x),
        ("min" | "max", [x, y]) if num3(*x) && (x == y || *y == Ty::vec(x.scalar().unwrap_or(Scalar::Float), 1)) => Some(*x),
        ("clamp", [x, lo, hi]) if num3(*x) && lo == hi && (x == lo || *lo == Ty::vec(x.scalar().unwrap_or(Scalar::Float), 1)) => Some(*x),
        ("mix", [x, y, t]) if gen_f(*x) && x == y && (x == t || is_f(*t) || (es3 && gen_b(*t) && t.vec_size() == x.vec_size())) => Some(*x),
        ("step", [e, x]) if gen_f(*x) && (e == x || is_f(*e)) => Some(*x),
        ("smoothstep", [e0, e1, x]) if gen_f(*x) && e0 == e1 && (e0 == x || is_f(*e0)) => Some(*x),
        ("isnan" | "isinf", [x]) if gen_f(*x) => Some(x.with_scalar(Scalar::Bool)),
        ("floatBitsToInt", [x]) if gen_f(*x) => Some(x.with_scalar(Scalar::Int)),
        ("floatBitsToUint", [x]) if gen_f(*x) => Some(x.with_scalar(Scalar::Uint)),
        ("intBitsToFloat", [x]) if gen_i(*x) => Some(x.with_scalar(Scalar::Float)),
        ("uintBitsToFloat", [x]) if gen_u(*x) => Some(x.with_scalar(Scalar::Float)),
        ("packSnorm2x16" | "packUnorm2x16" | "packHalf2x16", [x]) if *x == vf(2) => Some(Ty::UINT),
        ("unpackSnorm2x16" | "unpackUnorm2x16" | "unpackHalf2x16", [x]) if *x == Ty::UINT => Some(vf(2)),
        ("length", [x]) if gen_f(*x) => Some(Ty::FLOAT),
        ("distance" | "dot", [x, y]) if gen_f(*x) && x == y => Some(Ty::FLOAT),
        ("cross", [x, y]) if *x == vf(3) && *y == vf(3) => Some(vf(3)),
        ("faceforward", [n, i, r]) if gen_f(*n) && n == i && n == r => Some(*n),
        ("reflect", [i, n]) if gen_f(*i) && i == n => Some(*i),
        ("refract", [i, n, e]) if gen_f(*i) && i == n && is_f(*e) => Some(*i),
        ("matrixCompMult", [x, y]) if x.is_matrix() && x == y && (es3 || matches!(x.kind, Kind::Mat(c, r) if c == r)) => Some(*x),
        ("outerProduct", [c, r]) if vecn(*c) && vecn(*r) && gen_f(*c) && gen_f(*r) => Some(Ty::mat(r.vec_size(), c.vec_size())),
        ("transpose", [m]) if m.is_matrix() => match m.kind {
            Kind::Mat(c, r) => Some(Ty::mat(r, c)),
            _ => None,
        },
        ("determinant", [m]) if matches!(m.kind, Kind::Mat(c, r) if c == r) && m.array == 0 => Some(Ty::FLOAT),
        ("inverse", [m]) if matches!(m.kind, Kind::Mat(c, r) if c == r) && m.array == 0 => Some(*m),
        ("lessThan" | "lessThanEqual" | "greaterThan" | "greaterThanEqual", [x, y]) if vecn(*x) && x == y && (gen_f(*x) || gen_i(*x) || (es3 && gen_u(*x))) => {
            Some(x.with_scalar(Scalar::Bool))
        }
        ("equal" | "notEqual", [x, y]) if vecn(*x) && x == y => Some(x.with_scalar(Scalar::Bool)),
        ("any" | "all", [x]) if vecn(*x) && gen_b(*x) => Some(Ty::BOOL),
        ("not", [x]) if vecn(*x) && gen_b(*x) => Some(*x),
        // Texturas de GLSL ES 1.00.
        ("texture2D", [s, c]) if sampler(*s, Dim::D2, Scalar::Float, false) && *c == vf(2) => Some(vf(4)),
        ("texture2D", [s, c, b]) if cx.frag() && sampler(*s, Dim::D2, Scalar::Float, false) && *c == vf(2) && is_f(*b) => Some(vf(4)),
        ("texture2DProj", [s, c]) if sampler(*s, Dim::D2, Scalar::Float, false) && (*c == vf(3) || *c == vf(4)) => Some(vf(4)),
        ("texture2DProj", [s, c, b]) if cx.frag() && sampler(*s, Dim::D2, Scalar::Float, false) && (*c == vf(3) || *c == vf(4)) && is_f(*b) => Some(vf(4)),
        ("texture2DLod" | "texture2DLodEXT", [s, c, l]) if sampler(*s, Dim::D2, Scalar::Float, false) && *c == vf(2) && is_f(*l) => Some(vf(4)),
        ("texture2DProjLod" | "texture2DProjLodEXT", [s, c, l]) if sampler(*s, Dim::D2, Scalar::Float, false) && (*c == vf(3) || *c == vf(4)) && is_f(*l) => {
            Some(vf(4))
        }
        ("textureCube", [s, c]) if sampler(*s, Dim::Cube, Scalar::Float, false) && *c == vf(3) => Some(vf(4)),
        ("textureCube", [s, c, b]) if cx.frag() && sampler(*s, Dim::Cube, Scalar::Float, false) && *c == vf(3) && is_f(*b) => Some(vf(4)),
        ("textureCubeLod" | "textureCubeLodEXT", [s, c, l]) if sampler(*s, Dim::Cube, Scalar::Float, false) && *c == vf(3) && is_f(*l) => Some(vf(4)),
        ("texture2DGradEXT", [s, c, dx, dy]) if sampler(*s, Dim::D2, Scalar::Float, false) && *c == vf(2) && *dx == vf(2) && *dy == vf(2) => Some(vf(4)),
        ("texture2DProjGradEXT", [s, c, dx, dy])
            if sampler(*s, Dim::D2, Scalar::Float, false) && (*c == vf(3) || *c == vf(4)) && *dx == vf(2) && *dy == vf(2) =>
        {
            Some(vf(4))
        }
        ("textureCubeGradEXT", [s, c, dx, dy]) if sampler(*s, Dim::Cube, Scalar::Float, false) && *c == vf(3) && *dx == vf(3) && *dy == vf(3) => Some(vf(4)),
        // Texturas de GLSL ES 3.00.
        _ if es3 && is_texture(name) => texture3(name, a, cx),
        _ => None,
    };
    Some(r.map(|t| (sname, t)).ok_or(()))
}

/// Coordenadas de cada tipo de muestreador: (componentes de la coordenada sin proyeccion ni
/// comparacion, componentes de las derivadas, componentes de `textureSize`/desplazamiento).
fn coord_dims(dim: Dim, shadow: bool) -> (u8, u8, u8) {
    let base = match dim {
        Dim::D2 => 2,
        Dim::D3 => 3,
        Dim::Cube => 3,
        Dim::D2Array => 3,
    };
    let grad = match dim {
        Dim::D2 | Dim::D2Array => 2,
        Dim::D3 | Dim::Cube => 3,
    };
    let size = match dim {
        Dim::D2 | Dim::Cube => 2,
        Dim::D3 | Dim::D2Array => 3,
    };
    (base + shadow as u8, grad, size)
}

fn texture3(name: &str, a: &[Ty], cx: &Cx) -> Option<Ty> {
    let (&s, rest) = a.split_first()?;
    let (dim, scalar, shadow) = any_sampler(s)?;
    let (n, g, sz) = coord_dims(dim, shadow);
    let res = if shadow { Ty::FLOAT } else { Ty::vec(scalar, 4) };
    let ivec = |k: u8| Ty::vec(Scalar::Int, k);
    let bias_ok = cx.frag();
    match name {
        "textureSize" => match rest {
            [l] if *l == Ty::INT => Some(ivec(sz)),
            _ => None,
        },
        "texture" => match rest {
            [c] if *c == vf(n.min(4)) && !(dim == Dim::Cube && shadow && dim == Dim::D2Array) => Some(res),
            [c, b] if bias_ok && *c == vf(n) && is_f(*b) && n < 5 && !(dim == Dim::D2Array && shadow) => Some(res),
            _ => None,
        },
        "textureProj" => {
            let ok_dim = matches!(dim, Dim::D2 | Dim::D3) && !(shadow && dim != Dim::D2);
            match rest {
                [c] if ok_dim && (*c == vf(n + 1) || (dim == Dim::D2 && !shadow && *c == vf(4))) => Some(res),
                [c, b] if ok_dim && bias_ok && is_f(*b) && (*c == vf(n + 1) || (dim == Dim::D2 && !shadow && *c == vf(4))) => Some(res),
                _ => None,
            }
        }
        "textureLod" => match rest {
            [c, l] if *c == vf(n) && is_f(*l) && !(shadow && dim != Dim::D2) => Some(res),
            _ => None,
        },
        "textureOffset" => match rest {
            [c, o] if dim != Dim::Cube && *c == vf(n) && *o == ivec(g) => Some(res),
            [c, o, b] if bias_ok && dim != Dim::Cube && *c == vf(n) && *o == ivec(g) && is_f(*b) && !(dim == Dim::D2Array && shadow) => Some(res),
            _ => None,
        },
        "texelFetch" => match rest {
            [c, l] if !shadow && dim != Dim::Cube && *c == ivec(n) && *l == Ty::INT => Some(res),
            _ => None,
        },
        "texelFetchOffset" => match rest {
            [c, l, o] if !shadow && dim != Dim::Cube && *c == ivec(n) && *l == Ty::INT && *o == ivec(g) => Some(res),
            _ => None,
        },
        "textureProjOffset" => match rest {
            [c, o] if matches!(dim, Dim::D2 | Dim::D3) && (*c == vf(n + 1) || (dim == Dim::D2 && !shadow && *c == vf(4))) && *o == ivec(g) => Some(res),
            [c, o, b]
                if bias_ok
                    && matches!(dim, Dim::D2 | Dim::D3)
                    && (*c == vf(n + 1) || (dim == Dim::D2 && !shadow && *c == vf(4)))
                    && *o == ivec(g)
                    && is_f(*b) =>
            {
                Some(res)
            }
            _ => None,
        },
        "textureLodOffset" => match rest {
            [c, l, o] if dim != Dim::Cube && !(shadow && dim != Dim::D2) && *c == vf(n) && is_f(*l) && *o == ivec(g) => Some(res),
            _ => None,
        },
        "textureProjLod" => match rest {
            [c, l]
                if matches!(dim, Dim::D2 | Dim::D3)
                    && !(shadow && dim != Dim::D2)
                    && (*c == vf(n + 1) || (dim == Dim::D2 && !shadow && *c == vf(4)))
                    && is_f(*l) =>
            {
                Some(res)
            }
            _ => None,
        },
        "textureProjLodOffset" => match rest {
            [c, l, o]
                if matches!(dim, Dim::D2 | Dim::D3)
                    && !(shadow && dim != Dim::D2)
                    && (*c == vf(n + 1) || (dim == Dim::D2 && !shadow && *c == vf(4)))
                    && is_f(*l)
                    && *o == ivec(g) =>
            {
                Some(res)
            }
            _ => None,
        },
        "textureGrad" => match rest {
            [c, dx, dy] if *c == vf(n) && *dx == vf(g) && *dy == vf(g) && n <= 4 => Some(res),
            _ => None,
        },
        "textureGradOffset" => match rest {
            [c, dx, dy, o] if dim != Dim::Cube && *c == vf(n) && *dx == vf(g) && *dy == vf(g) && *o == ivec(g) => Some(res),
            _ => None,
        },
        "textureProjGrad" => match rest {
            [c, dx, dy]
                if matches!(dim, Dim::D2 | Dim::D3) && (*c == vf(n + 1) || (dim == Dim::D2 && !shadow && *c == vf(4))) && *dx == vf(g) && *dy == vf(g) =>
            {
                Some(res)
            }
            _ => None,
        },
        "textureProjGradOffset" => match rest {
            [c, dx, dy, o]
                if matches!(dim, Dim::D2 | Dim::D3)
                    && (*c == vf(n + 1) || (dim == Dim::D2 && !shadow && *c == vf(4)))
                    && *dx == vf(g)
                    && *dy == vf(g)
                    && *o == ivec(g) =>
            {
                Some(res)
            }
            _ => None,
        },
        _ => None,
    }
}

/// Valor de las componentes `i` de un argumento, repitiendo los escalares.
fn at(v: &[Cv], i: usize) -> Cv {
    if v.len() == 1 { v[0] } else { v[i] }
}

/// Pliega una llamada con argumentos constantes. `None` si no se sabe plegar.
pub fn fold(name: &str, tys: &[Ty], args: &[&[Cv]], ret: Ty) -> Option<Vec<Cv>> {
    if is_texture(name) || matches!(name, "dFdx" | "dFdy" | "fwidth") {
        return None;
    }
    let n = ret.comps() as usize;
    let f1 = |f: &dyn Fn(f32) -> f32| -> Option<Vec<Cv>> { Some((0..n).map(|i| Cv::F(f(at(args[0], i).f()))).collect()) };
    let f2 = |f: &dyn Fn(f32, f32) -> f32| -> Option<Vec<Cv>> { Some((0..n).map(|i| Cv::F(f(at(args[0], i).f(), at(args[1], i).f()))).collect()) };
    let f3 = |f: &dyn Fn(f32, f32, f32) -> f32| -> Option<Vec<Cv>> {
        Some((0..n).map(|i| Cv::F(f(at(args[0], i).f(), at(args[1], i).f(), at(args[2], i).f()))).collect())
    };
    let int = tys.first().is_some_and(|t| t.scalar() == Some(Scalar::Int));
    let uint = tys.first().is_some_and(|t| t.scalar() == Some(Scalar::Uint));
    let dotp = |a: &[Cv], b: &[Cv]| a.iter().zip(b).map(|(x, y)| x.f() * y.f()).sum::<f32>();
    match name {
        "radians" => f1(&|x| x.to_radians()),
        "degrees" => f1(&|x| x.to_degrees()),
        "sin" => f1(&f32::sin),
        "cos" => f1(&f32::cos),
        "tan" => f1(&f32::tan),
        "asin" => f1(&f32::asin),
        "acos" => f1(&f32::acos),
        "atan" if args.len() == 1 => f1(&f32::atan),
        "atan" => f2(&f32::atan2),
        "sinh" => f1(&f32::sinh),
        "cosh" => f1(&f32::cosh),
        "tanh" => f1(&f32::tanh),
        "asinh" => f1(&f32::asinh),
        "acosh" => f1(&f32::acosh),
        "atanh" => f1(&f32::atanh),
        "pow" => f2(&f32::powf),
        "exp" => f1(&f32::exp),
        "log" => f1(&f32::ln),
        "exp2" => f1(&f32::exp2),
        "log2" => f1(&f32::log2),
        "sqrt" => f1(&f32::sqrt),
        "inversesqrt" => f1(&|x| 1.0 / x.sqrt()),
        "abs" if int => Some((0..n).map(|i| Cv::I(at(args[0], i).i().wrapping_abs())).collect()),
        "abs" => f1(&f32::abs),
        "sign" if int => Some((0..n).map(|i| Cv::I(at(args[0], i).i().signum())).collect()),
        "sign" => f1(&|x| {
            if x > 0.0 {
                1.0
            } else if x < 0.0 {
                -1.0
            } else {
                0.0
            }
        }),
        "floor" => f1(&f32::floor),
        "ceil" => f1(&f32::ceil),
        "trunc" => f1(&f32::trunc),
        "round" => f1(&f32::round),
        "roundEven" => f1(&f32::round_ties_even),
        "fract" => f1(&|x| x - x.floor()),
        "mod" => f2(&|x, y| x - y * (x / y).floor()),
        "min" if int => Some((0..n).map(|i| Cv::I(at(args[0], i).i().min(at(args[1], i).i()))).collect()),
        "min" if uint => Some((0..n).map(|i| Cv::U(at(args[0], i).u().min(at(args[1], i).u()))).collect()),
        "min" => f2(&f32::min),
        "max" if int => Some((0..n).map(|i| Cv::I(at(args[0], i).i().max(at(args[1], i).i()))).collect()),
        "max" if uint => Some((0..n).map(|i| Cv::U(at(args[0], i).u().max(at(args[1], i).u()))).collect()),
        "max" => f2(&f32::max),
        "clamp" if int => Some((0..n).map(|i| Cv::I(at(args[0], i).i().max(at(args[1], i).i()).min(at(args[2], i).i()))).collect()),
        "clamp" if uint => Some((0..n).map(|i| Cv::U(at(args[0], i).u().max(at(args[1], i).u()).min(at(args[2], i).u()))).collect()),
        "clamp" => f3(&|x, lo, hi| x.max(lo).min(hi)),
        "mix" if tys.get(2).is_some_and(|t| t.scalar() == Some(Scalar::Bool)) => {
            Some((0..n).map(|i| if at(args[2], i).b() { at(args[1], i) } else { at(args[0], i) }).collect())
        }
        "mix" => f3(&|x, y, a| x * (1.0 - a) + y * a),
        "step" => f2(&|e, x| if x < e { 0.0 } else { 1.0 }),
        "smoothstep" => f3(&|e0, e1, x| {
            let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        }),
        "length" => Some(vec![Cv::F(dotp(args[0], args[0]).sqrt())]),
        "distance" => {
            let d: Vec<Cv> = args[0].iter().zip(args[1]).map(|(a, b)| Cv::F(a.f() - b.f())).collect();
            Some(vec![Cv::F(dotp(&d, &d).sqrt())])
        }
        "dot" => Some(vec![Cv::F(dotp(args[0], args[1]))]),
        "cross" => {
            let (a, b) = (args[0], args[1]);
            let g = |i: usize| a[i].f();
            let h = |i: usize| b[i].f();
            Some(vec![Cv::F(g(1) * h(2) - h(1) * g(2)), Cv::F(g(2) * h(0) - h(2) * g(0)), Cv::F(g(0) * h(1) - h(0) * g(1))])
        }
        "normalize" => {
            let l = dotp(args[0], args[0]).sqrt();
            Some(args[0].iter().map(|x| Cv::F(x.f() / l)).collect())
        }
        "faceforward" => {
            let d = dotp(args[2], args[1]);
            Some(args[0].iter().map(|x| Cv::F(if d < 0.0 { x.f() } else { -x.f() })).collect())
        }
        "reflect" => {
            let d = dotp(args[1], args[0]);
            Some(args[0].iter().zip(args[1]).map(|(i, nn)| Cv::F(i.f() - 2.0 * d * nn.f())).collect())
        }
        "refract" => {
            let eta = args[2][0].f();
            let d = dotp(args[1], args[0]);
            let k = 1.0 - eta * eta * (1.0 - d * d);
            Some(args[0].iter().zip(args[1]).map(|(i, nn)| Cv::F(if k < 0.0 { 0.0 } else { eta * i.f() - (eta * d + k.sqrt()) * nn.f() })).collect())
        }
        "matrixCompMult" => Some(args[0].iter().zip(args[1]).map(|(x, y)| Cv::F(x.f() * y.f())).collect()),
        "lessThan" => Some(cmp(args, |a, b| a.f() < b.f(), |a, b| a.i() < b.i(), |a, b| a.u() < b.u())),
        "lessThanEqual" => Some(cmp(args, |a, b| a.f() <= b.f(), |a, b| a.i() <= b.i(), |a, b| a.u() <= b.u())),
        "greaterThan" => Some(cmp(args, |a, b| a.f() > b.f(), |a, b| a.i() > b.i(), |a, b| a.u() > b.u())),
        "greaterThanEqual" => Some(cmp(args, |a, b| a.f() >= b.f(), |a, b| a.i() >= b.i(), |a, b| a.u() >= b.u())),
        "equal" => Some(args[0].iter().zip(args[1]).map(|(a, b)| Cv::B(a == b)).collect()),
        "notEqual" => Some(args[0].iter().zip(args[1]).map(|(a, b)| Cv::B(a != b)).collect()),
        "any" => Some(vec![Cv::B(args[0].iter().any(|v| v.b()))]),
        "all" => Some(vec![Cv::B(args[0].iter().all(|v| v.b()))]),
        "not" => Some(args[0].iter().map(|v| Cv::B(!v.b())).collect()),
        "isnan" => Some(args[0].iter().map(|v| Cv::B(v.f().is_nan())).collect()),
        "isinf" => Some(args[0].iter().map(|v| Cv::B(v.f().is_infinite())).collect()),
        "floatBitsToInt" => Some(args[0].iter().map(|v| Cv::I(v.f().to_bits() as i32)).collect()),
        "floatBitsToUint" => Some(args[0].iter().map(|v| Cv::U(v.f().to_bits())).collect()),
        "intBitsToFloat" => Some(args[0].iter().map(|v| Cv::F(f32::from_bits(v.i() as u32))).collect()),
        "uintBitsToFloat" => Some(args[0].iter().map(|v| Cv::F(f32::from_bits(v.u()))).collect()),
        "transpose" => {
            let Kind::Mat(c, r) = tys[0].kind else { return None };
            let (c, r) = (c as usize, r as usize);
            // Resultado: r columnas de c filas; elemento (col j, fila i) = original (col i, fila j).
            Some((0..r).flat_map(|j| (0..c).map(move |i| (i, j))).map(|(i, j)| args[0][i * r + j]).collect())
        }
        "determinant" => {
            let m: Vec<f32> = args[0].iter().map(|v| v.f()).collect();
            Some(vec![Cv::F(det(&m))])
        }
        "outerProduct" => {
            let (c, r) = (args[0], args[1]);
            // Columna j = c * r[j].
            Some(r.iter().flat_map(|rj| c.iter().map(move |ci| Cv::F(ci.f() * rj.f()))).collect())
        }
        _ => None,
    }
}

fn cmp(args: &[&[Cv]], f: fn(Cv, Cv) -> bool, i: fn(Cv, Cv) -> bool, u: fn(Cv, Cv) -> bool) -> Vec<Cv> {
    args[0]
        .iter()
        .zip(args[1])
        .map(|(a, b)| {
            Cv::B(match a {
                Cv::F(_) => f(*a, *b),
                Cv::I(_) => i(*a, *b),
                _ => u(*a, *b),
            })
        })
        .collect()
}

fn det(m: &[f32]) -> f32 {
    match m.len() {
        4 => m[0] * m[3] - m[2] * m[1],
        9 => m[0] * (m[4] * m[8] - m[7] * m[5]) - m[3] * (m[1] * m[8] - m[7] * m[2]) + m[6] * (m[1] * m[5] - m[4] * m[2]),
        16 => {
            let mut d = 0.0;
            for c in 0..4 {
                let mut sub = Vec::with_capacity(9);
                for cc in 0..4 {
                    if cc == c {
                        continue;
                    }
                    for r in 1..4 {
                        sub.push(m[cc * 4 + r]);
                    }
                }
                let s = if c % 2 == 0 { 1.0 } else { -1.0 };
                d += s * m[c * 4] * det(&sub);
            }
            d
        }
        _ => 0.0,
    }
}
