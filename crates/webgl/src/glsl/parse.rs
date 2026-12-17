//! Analizador y comprobador de GLSL ES en una pasada: construye la representacion intermedia
//! ya tipada (con constantes plegadas) y aplica las reglas de la especificacion y de WebGL.

mod expr;

use super::builtins;
use super::ir::*;
use super::pp::{Output, TokKind};
use super::{Error, Options, limits};
use crate::caps;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum T {
    Id(Rc<str>),
    Kw(&'static str),
    /// Literal entero (bits) y si es `uint`.
    Int(u32, bool),
    Float(f32),
    Bool(bool),
    P(&'static str),
    Eof,
}

pub(super) struct Tk {
    pub t: T,
    pub line: u32,
}

const KW1: &[&str] = &[
    "attribute",
    "const",
    "uniform",
    "varying",
    "break",
    "continue",
    "do",
    "for",
    "while",
    "if",
    "else",
    "in",
    "out",
    "inout",
    "float",
    "int",
    "void",
    "bool",
    "lowp",
    "mediump",
    "highp",
    "precision",
    "invariant",
    "discard",
    "return",
    "mat2",
    "mat3",
    "mat4",
    "vec2",
    "vec3",
    "vec4",
    "ivec2",
    "ivec3",
    "ivec4",
    "bvec2",
    "bvec3",
    "bvec4",
    "sampler2D",
    "samplerCube",
    "struct",
];
const RES1: &[&str] = &[
    "asm",
    "class",
    "union",
    "enum",
    "typedef",
    "template",
    "this",
    "packed",
    "goto",
    "switch",
    "default",
    "inline",
    "noinline",
    "volatile",
    "public",
    "static",
    "extern",
    "external",
    "interface",
    "flat",
    "long",
    "short",
    "double",
    "half",
    "fixed",
    "unsigned",
    "superp",
    "input",
    "output",
    "hvec2",
    "hvec3",
    "hvec4",
    "dvec2",
    "dvec3",
    "dvec4",
    "fvec2",
    "fvec3",
    "fvec4",
    "sampler1D",
    "sampler3D",
    "sampler1DShadow",
    "sampler2DShadow",
    "sampler2DRect",
    "sampler3DRect",
    "sampler2DRectShadow",
    "sizeof",
    "cast",
    "namespace",
    "using",
];
const KW3: &[&str] = &[
    "const",
    "uniform",
    "layout",
    "centroid",
    "flat",
    "smooth",
    "break",
    "continue",
    "do",
    "for",
    "while",
    "switch",
    "case",
    "default",
    "if",
    "else",
    "in",
    "out",
    "inout",
    "float",
    "int",
    "void",
    "bool",
    "invariant",
    "discard",
    "return",
    "mat2",
    "mat3",
    "mat4",
    "mat2x2",
    "mat2x3",
    "mat2x4",
    "mat3x2",
    "mat3x3",
    "mat3x4",
    "mat4x2",
    "mat4x3",
    "mat4x4",
    "vec2",
    "vec3",
    "vec4",
    "ivec2",
    "ivec3",
    "ivec4",
    "bvec2",
    "bvec3",
    "bvec4",
    "uint",
    "uvec2",
    "uvec3",
    "uvec4",
    "lowp",
    "mediump",
    "highp",
    "precision",
    "sampler2D",
    "sampler3D",
    "samplerCube",
    "sampler2DShadow",
    "samplerCubeShadow",
    "sampler2DArray",
    "sampler2DArrayShadow",
    "isampler2D",
    "isampler3D",
    "isamplerCube",
    "isampler2DArray",
    "usampler2D",
    "usampler3D",
    "usamplerCube",
    "usampler2DArray",
    "struct",
];
const RES3: &[&str] = &[
    "attribute",
    "varying",
    "coherent",
    "volatile",
    "restrict",
    "readonly",
    "writeonly",
    "resource",
    "atomic_uint",
    "noperspective",
    "patch",
    "sample",
    "subroutine",
    "common",
    "partition",
    "active",
    "asm",
    "class",
    "union",
    "enum",
    "typedef",
    "template",
    "this",
    "goto",
    "inline",
    "noinline",
    "public",
    "static",
    "extern",
    "external",
    "interface",
    "long",
    "short",
    "double",
    "half",
    "fixed",
    "unsigned",
    "superp",
    "input",
    "output",
    "hvec2",
    "hvec3",
    "hvec4",
    "dvec2",
    "dvec3",
    "dvec4",
    "fvec2",
    "fvec3",
    "fvec4",
    "sampler3DRect",
    "filter",
    "image1D",
    "image2D",
    "image3D",
    "imageCube",
    "iimage1D",
    "iimage2D",
    "iimage3D",
    "iimageCube",
    "uimage1D",
    "uimage2D",
    "uimage3D",
    "uimageCube",
    "image1DArray",
    "image2DArray",
    "iimage1DArray",
    "iimage2DArray",
    "uimage1DArray",
    "uimage2DArray",
    "imageBuffer",
    "iimageBuffer",
    "uimageBuffer",
    "sampler1D",
    "sampler1DShadow",
    "sampler1DArray",
    "sampler1DArrayShadow",
    "isampler1D",
    "isampler1DArray",
    "usampler1D",
    "usampler1DArray",
    "sampler2DRect",
    "sampler2DRectShadow",
    "isampler2DRect",
    "usampler2DRect",
    "samplerBuffer",
    "isamplerBuffer",
    "usamplerBuffer",
    "sampler2DMS",
    "isampler2DMS",
    "usampler2DMS",
    "sampler2DMSArray",
    "isampler2DMSArray",
    "usampler2DMSArray",
    "sizeof",
    "cast",
    "namespace",
    "using",
];

const PUNCTS: &[&str] = &[
    "<<=", ">>=", "++", "--", "<=", ">=", "==", "!=", "&&", "||", "^^", "+=", "-=", "*=", "/=", "%=", "&=", "^=", "|=", "<<", ">>", "+", "-", "*", "/", "%",
    "<", ">", "!", "~", "=", "&", "|", "^", "?", ":", ";", ",", ".", "(", ")", "[", "]", "{", "}",
];

fn parse_int(s: &str, es3: bool) -> Option<(u32, bool)> {
    let (s, unsigned) = match s.strip_suffix(['u', 'U']) {
        Some(r) if es3 => (r, true),
        _ => (s, false),
    };
    let (digits, radix) = if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        (h, 16)
    } else if s.len() > 1 && s.starts_with('0') {
        (&s[1..], 8)
    } else {
        (s, 10)
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    let v = u64::from_str_radix(digits, radix).ok()?;
    // Decimales con signo hasta 2^31 (el menos va aparte); octales y hexadecimales hasta 32 bits.
    let max = if radix == 10 && !unsigned { 1u64 << 31 } else { u32::MAX as u64 };
    if v > max {
        return None;
    }
    Some((v as u32, unsigned))
}

fn parse_float(s: &str, es3: bool) -> Option<f32> {
    let s = match s.strip_suffix(['f', 'F']) {
        Some(r) if es3 => r,
        _ => s,
    };
    let b = s.as_bytes();
    let mut i = 0;
    let mut digits = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    let mut dot = false;
    if i < b.len() && b[i] == b'.' {
        dot = true;
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    let mut exp = false;
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        exp = true;
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let st = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == st {
            return None;
        }
    }
    if i != b.len() || digits == 0 || !(dot || exp) {
        return None;
    }
    s.parse::<f64>().ok().map(|v| v as f32)
}

/// Pasa los tokens del preprocesador a tokens del lenguaje.
fn lex(out: &Output) -> Result<Vec<Tk>, Error> {
    let es3 = out.version == Version::Es300;
    let (kw, res) = if es3 { (KW3, RES3) } else { (KW1, RES1) };
    let max_id = if es3 || out.webgl2 { limits::MAX_IDENT_ES3 } else { limits::MAX_IDENT_ES1 };
    let mut v = Vec::with_capacity(out.tokens.len() + 1);
    for tok in &out.tokens {
        let s = &*tok.text;
        let line = tok.line;
        let t = match tok.kind {
            TokKind::Ident => {
                if s == "true" || s == "false" {
                    T::Bool(s == "true")
                } else if let Some(k) = kw.iter().find(|k| **k == s) {
                    T::Kw(k)
                } else if res.contains(&s) || (s.starts_with("__") && false) {
                    return Err(Error::at(line, s, "Illegal use of reserved word"));
                } else {
                    if s.len() > max_id {
                        return Err(Error::at(line, s, "Identifier name is too long"));
                    }
                    T::Id(tok.text.clone())
                }
            }
            TokKind::Number => {
                if s.contains(['.', 'e', 'E']) && !(s.starts_with("0x") || s.starts_with("0X"))
                    || (es3 && (s.ends_with('f') || s.ends_with('F')) && !s.starts_with("0x") && !s.starts_with("0X"))
                {
                    match parse_float(s, es3) {
                        Some(f) => T::Float(f),
                        None => return Err(Error::at(line, s, "Invalid floating point constant")),
                    }
                } else {
                    match parse_int(s, es3) {
                        Some((v, u)) => T::Int(v, u),
                        None => return Err(Error::at(line, s, "Integer overflow or invalid integer constant")),
                    }
                }
            }
            TokKind::Punct => match PUNCTS.iter().find(|p| **p == s) {
                Some(p) => T::P(p),
                None => return Err(Error::at(line, s, "syntax error")),
            },
        };
        v.push(Tk { t, line });
    }
    let last = v.last().map_or(1, |t| t.line);
    v.push(Tk { t: T::Eof, line: last });
    Ok(v)
}

#[derive(Clone, Debug)]
pub(super) enum Sym {
    Var(VarId),
    Struct(u32),
    Funcs(Vec<FnId>),
}

#[derive(Default)]
pub(super) struct Scope {
    pub syms: HashMap<Rc<str>, Sym>,
    /// Precision por defecto de cada clase de tipo (ver `prec_key`).
    pub prec: HashMap<u8, Prec>,
}

/// Clase de tipo para la precision por defecto: real, entero y cada muestreador.
fn prec_key(t: Ty) -> Option<u8> {
    Some(match t.kind {
        Kind::Vec(Scalar::Float, _) | Kind::Mat(..) => 0,
        Kind::Vec(Scalar::Int | Scalar::Uint, _) => 1,
        Kind::Sampler(s) => 10 + (s.dim as u8) * 8 + (s.scalar as u8) * 2 + s.shadow as u8,
        _ => return None,
    })
}

const KEY_2D: u8 = 10;
const KEY_CUBE: u8 = 10 + 2 * 8;

pub(super) struct P<'a> {
    pub t: Vec<Tk>,
    pub i: usize,
    pub stage: Stage,
    pub ver: Version,
    pub opts: &'a Options,
    pub exts: Vec<String>,
    pub sh: Shader,
    pub scopes: Vec<Scope>,
    pub cur_fn: Option<FnId>,
    pub loops: usize,
    pub switches: usize,
    pub depth: usize,
    pub uses_frag_color: bool,
    pub uses_frag_data: bool,
    /// Funciones de usuario llamadas desde la funcion actual.
    pub calls: Vec<FnId>,
    /// Se llama a funciones declaradas: (funcion, linea), para exigir que esten definidas.
    pub called: Vec<(FnId, u32)>,
    pub struct_level: usize,
    /// Parametros `const in` (solo lectura).
    pub const_params: Vec<VarId>,
}

type R<T> = Result<T, Error>;

pub fn parse(out: Output, stage: Stage, opts: &Options) -> R<Shader> {
    let toks = lex(&out)?;
    let ver = out.version;
    let sh = Shader {
        stage,
        version: ver,
        vars: Vec::new(),
        structs: Vec::new(),
        blocks: Vec::new(),
        funcs: Vec::new(),
        top: Vec::new(),
        main: 0,
        extensions: out.extensions.clone(),
        invariant_all: out.invariant_all,
        warnings: out.warnings.clone(),
    };
    let mut p = P {
        t: toks,
        i: 0,
        stage,
        ver,
        opts,
        exts: out.extensions,
        sh,
        scopes: Vec::new(),
        cur_fn: None,
        loops: 0,
        switches: 0,
        depth: 0,
        uses_frag_color: false,
        uses_frag_data: false,
        calls: Vec::new(),
        called: Vec::new(),
        struct_level: 0,
        const_params: Vec::new(),
    };
    p.builtin_scope();
    p.scopes.push(Scope::default());
    while p.peek() != &T::Eof {
        p.external()?;
    }
    p.finish()?;
    Ok(p.sh)
}

impl P<'_> {
    // ---- tokens ----

    pub fn peek(&self) -> &T {
        &self.t[self.i].t
    }
    pub fn peek_at(&self, k: usize) -> &T {
        &self.t[(self.i + k).min(self.t.len() - 1)].t
    }
    pub fn line(&self) -> u32 {
        self.t[self.i].line
    }
    pub fn bump(&mut self) -> T {
        let t = self.t[self.i].t.clone();
        if self.i + 1 < self.t.len() {
            self.i += 1;
        }
        t
    }
    pub fn is_p(&self, p: &str) -> bool {
        matches!(self.peek(), T::P(x) if *x == p)
    }
    pub fn is_kw(&self, k: &str) -> bool {
        matches!(self.peek(), T::Kw(x) if *x == k)
    }
    pub fn eat_p(&mut self, p: &str) -> bool {
        if self.is_p(p) {
            self.bump();
            true
        } else {
            false
        }
    }
    pub fn eat_kw(&mut self, k: &str) -> bool {
        if self.is_kw(k) {
            self.bump();
            true
        } else {
            false
        }
    }
    pub fn tok_text(&self) -> String {
        match self.peek() {
            T::Id(s) => s.to_string(),
            T::Kw(k) => k.to_string(),
            T::P(p) => p.to_string(),
            T::Int(v, _) => v.to_string(),
            T::Float(f) => f.to_string(),
            T::Bool(b) => b.to_string(),
            T::Eof => String::new(),
        }
    }
    pub fn err<X>(&self, msg: &str) -> R<X> {
        Err(Error::at(self.line(), &self.tok_text(), msg))
    }
    pub fn err_at<X>(&self, line: u32, tok: &str, msg: &str) -> R<X> {
        Err(Error::at(line, tok, msg))
    }
    pub fn expect_p(&mut self, p: &str) -> R<()> {
        if self.eat_p(p) { Ok(()) } else { self.err(&format!("syntax error: expected '{p}'")) }
    }
    pub fn ident(&mut self) -> R<Rc<str>> {
        match self.peek().clone() {
            T::Id(s) => {
                self.bump();
                Ok(s)
            }
            _ => self.err("syntax error: expected identifier"),
        }
    }
    pub fn enter(&mut self) -> R<()> {
        self.depth += 1;
        if self.depth > limits::MAX_NESTING {
            return self.err("Expression or statement nesting too deep");
        }
        Ok(())
    }
    pub fn leave(&mut self) {
        self.depth -= 1;
    }
    pub fn es3(&self) -> bool {
        self.ver == Version::Es300
    }
    pub fn warn(&mut self, line: u32, msg: &str) {
        self.sh.warnings.push(format!("WARNING: 0:{line}: {msg}"));
    }

    // ---- simbolos ----

    pub fn lookup(&self, name: &str) -> Option<&Sym> {
        self.scopes.iter().rev().find_map(|s| s.syms.get(name))
    }
    fn declare(&mut self, name: Rc<str>, sym: Sym, line: u32) -> R<()> {
        let top = self.scopes.last_mut().expect("hay ambito");
        if top.syms.contains_key(&name) {
            return Err(Error::at(line, &name, "redefinition"));
        }
        top.syms.insert(name, sym);
        Ok(())
    }
    /// Identificadores que la pagina no puede declarar.
    pub fn check_reserved(&self, name: &str, line: u32) -> R<()> {
        if name.starts_with("gl_") {
            return self.err_at(line, name, "reserved built-in name");
        }
        if name.starts_with("webgl_") || name.starts_with("_webgl_") {
            return self.err_at(line, name, "reserved built-in name");
        }
        Ok(())
    }
    pub fn new_var(&mut self, v: Var) -> R<VarId> {
        if self.sh.vars.len() >= limits::MAX_VARS {
            return self.err("too many variables");
        }
        self.sh.vars.push(v);
        Ok((self.sh.vars.len() - 1) as VarId)
    }
    fn var(name: &str, ty: Ty, storage: Storage, prec: Prec, line: u32) -> Var {
        Var {
            name: Rc::from(name),
            ty,
            storage,
            prec,
            invariant: false,
            interp: Interp::Smooth,
            location: None,
            value: None,
            loop_index: false,
            line,
            used: false,
        }
    }

    fn builtin_scope(&mut self) {
        let mut s = Scope::default();
        if self.stage == Stage::Vertex {
            s.prec = HashMap::from([(0, Prec::High), (1, Prec::High), (KEY_2D, Prec::Low), (KEY_CUBE, Prec::Low)]);
        } else {
            s.prec = HashMap::from([(1, Prec::Medium), (KEY_2D, Prec::Low), (KEY_CUBE, Prec::Low)]);
        }
        self.scopes.push(s);
        let v4 = Ty::vec(Scalar::Float, 4);
        let mut vars: Vec<(&str, Ty, Builtin, Prec)> = Vec::new();
        let es3 = self.es3();
        let max_db = self.opts.max_draw_buffers.max(1);
        if self.stage == Stage::Vertex {
            vars.push(("gl_Position", v4, Builtin::Position, Prec::High));
            vars.push(("gl_PointSize", Ty::FLOAT, Builtin::PointSize, Prec::Medium));
            if es3 {
                vars.push(("gl_VertexID", Ty::INT, Builtin::VertexId, Prec::High));
                vars.push(("gl_InstanceID", Ty::INT, Builtin::InstanceId, Prec::High));
            }
        } else {
            vars.push(("gl_FragCoord", v4, Builtin::FragCoord, Prec::Medium));
            vars.push(("gl_FrontFacing", Ty::BOOL, Builtin::FrontFacing, Prec::None));
            vars.push(("gl_PointCoord", Ty::vec(Scalar::Float, 2), Builtin::PointCoord, Prec::Medium));
            if es3 {
                vars.push(("gl_FragDepth", Ty::FLOAT, Builtin::FragDepth, Prec::High));
            } else {
                vars.push(("gl_FragColor", v4, Builtin::FragColor, Prec::Medium));
                vars.push(("gl_FragData", Ty { array: max_db, ..v4 }, Builtin::FragData, Prec::Medium));
                if self.exts.iter().any(|e| e == "GL_EXT_frag_depth") {
                    vars.push(("gl_FragDepthEXT", Ty::FLOAT, Builtin::FragDepth, Prec::High));
                }
            }
        }
        for (n, ty, b, prec) in vars {
            let id = self.new_var(P::var(n, ty, Storage::Builtin(b), prec, 0)).expect("cabe");
            self.scopes[0].syms.insert(Rc::from(n), Sym::Var(id));
        }
        // gl_DepthRange
        let sid = self.sh.structs.len() as u32;
        self.sh.structs.push(StructDef {
            name: Rc::from("gl_DepthRangeParameters"),
            fields: vec![(Rc::from("near"), Ty::FLOAT, Prec::High), (Rc::from("far"), Ty::FLOAT, Prec::High), (Rc::from("diff"), Ty::FLOAT, Prec::High)],
            hlsl: "_gl_DepthRangeParameters".into(),
        });
        self.scopes[0].syms.insert(Rc::from("gl_DepthRangeParameters"), Sym::Struct(sid));
        let dr = Ty { kind: Kind::Struct(sid), array: 0 };
        let id = self.new_var(P::var("gl_DepthRange", dr, Storage::Builtin(Builtin::DepthRange), Prec::High, 0)).expect("cabe");
        self.scopes[0].syms.insert(Rc::from("gl_DepthRange"), Sym::Var(id));
        let mut consts: Vec<(&str, i32)> = vec![
            ("gl_MaxVertexAttribs", caps::MAX_VERTEX_ATTRIBS as i32),
            ("gl_MaxVertexUniformVectors", caps::MAX_VERTEX_UNIFORM_VECTORS as i32),
            ("gl_MaxVertexTextureImageUnits", caps::MAX_VERTEX_TEXTURE_IMAGE_UNITS as i32),
            ("gl_MaxCombinedTextureImageUnits", caps::MAX_COMBINED_TEXTURE_IMAGE_UNITS as i32),
            ("gl_MaxTextureImageUnits", caps::MAX_TEXTURE_IMAGE_UNITS as i32),
            ("gl_MaxFragmentUniformVectors", caps::MAX_FRAGMENT_UNIFORM_VECTORS as i32),
            ("gl_MaxDrawBuffers", max_db as i32),
        ];
        if es3 {
            consts.push(("gl_MaxVertexOutputVectors", (caps::MAX_VERTEX_OUTPUT_COMPONENTS / 4) as i32));
            consts.push(("gl_MaxFragmentInputVectors", (caps::MAX_FRAGMENT_INPUT_COMPONENTS / 4) as i32));
            consts.push(("gl_MinProgramTexelOffset", caps::MIN_PROGRAM_TEXEL_OFFSET));
            consts.push(("gl_MaxProgramTexelOffset", caps::MAX_PROGRAM_TEXEL_OFFSET));
        } else {
            consts.push(("gl_MaxVaryingVectors", caps::MAX_VARYING_VECTORS as i32));
        }
        for (n, v) in consts {
            let mut var = P::var(n, Ty::INT, Storage::Const, Prec::Medium, 0);
            var.value = Some(Rc::from(vec![Cv::I(v)]));
            let id = self.new_var(var).expect("cabe");
            self.scopes[0].syms.insert(Rc::from(n), Sym::Var(id));
        }
    }

    /// Precision por defecto de un tipo en el ambito actual.
    fn default_prec(&self, t: Ty) -> Option<Option<Prec>> {
        let key = prec_key(t)?;
        let found = self.scopes.iter().rev().find_map(|s| s.prec.get(&key).copied());
        // GLSL ES 1.00: los muestreadores que no son 2D ni cubo (de extensiones) son lowp.
        if found.is_none() && key >= 10 && !self.es3() {
            return Some(Some(Prec::Low));
        }
        Some(found)
    }

    /// Precision efectiva; error si un real del sombreador de fragmentos no la tiene.
    pub fn resolve_prec(&self, t: Ty, explicit: Prec, line: u32) -> R<Prec> {
        if explicit != Prec::None {
            return Ok(explicit);
        }
        match self.default_prec(t) {
            None => Ok(Prec::None),
            Some(Some(p)) => Ok(p),
            Some(None) => {
                if matches!(t.kind, Kind::Sampler(_)) && self.es3() {
                    return self.err_at(line, &self.sh.type_name(t), "No precision specified");
                }
                self.err_at(line, "float", "No precision specified for (float)")
            }
        }
    }

    // ---- tipos ----

    /// Hay un especificador de tipo en la posicion actual (sin consumirlo).
    pub fn at_type(&self) -> bool {
        match self.peek() {
            T::Kw(k) => type_keyword(k).is_some() || *k == "struct",
            T::Id(n) => matches!(self.lookup(n), Some(Sym::Struct(_))),
            _ => false,
        }
    }

    fn at_qualifier(&self) -> bool {
        matches!(self.peek(), T::Kw(k) if matches!(*k, "const" | "attribute" | "varying" | "uniform" | "invariant" | "in" | "out" | "inout" | "centroid" | "flat" | "smooth" | "layout" | "lowp" | "mediump" | "highp" | "precision"))
    }

    /// Especificador de tipo (incluida la definicion de una estructura).
    pub fn type_spec(&mut self) -> R<Ty> {
        let line = self.line();
        let t = match self.peek().clone() {
            T::Kw("struct") => self.struct_spec()?,
            T::Kw(k) => match type_keyword(k) {
                Some(t) => {
                    self.bump();
                    t
                }
                None => return self.err("syntax error: expected type"),
            },
            T::Id(n) => match self.lookup(&n) {
                Some(Sym::Struct(id)) => {
                    let id = *id;
                    self.bump();
                    Ty { kind: Kind::Struct(id), array: 0 }
                }
                _ => return self.err_at(line, &n, "undeclared type or syntax error"),
            },
            _ => return self.err("syntax error: expected type"),
        };
        if self.is_p("[") {
            if !self.es3() {
                return self.err("array type specifiers are not supported in GLSL ES 1.00");
            }
            self.bump();
            if self.is_p("]") {
                return self.err("implicitly sized arrays are not supported here");
            }
            let n = self.array_size()?;
            self.expect_p("]")?;
            return Ok(Ty { array: n, ..t });
        }
        Ok(t)
    }

    fn struct_spec(&mut self) -> R<Ty> {
        let line = self.line();
        self.bump(); // struct
        let name: Rc<str> = match self.peek().clone() {
            T::Id(n) => {
                self.bump();
                self.check_reserved(&n, line)?;
                n
            }
            _ => Rc::from(""),
        };
        if self.depth_struct() > 0 {
            return self.err_at(line, "struct", "embedded struct definitions are not allowed");
        }
        self.expect_p("{")?;
        let mut fields: Vec<(Rc<str>, Ty, Prec)> = Vec::new();
        self.struct_level += 1;
        let r = (|| -> R<()> {
            while !self.is_p("}") {
                let fl = self.line();
                let prec = self.precision_q();
                if self.at_qualifier() {
                    return self.err("invalid qualifier in struct field");
                }
                let base = self.type_spec_nested()?;
                if base.kind == Kind::Void {
                    return self.err_at(fl, "void", "illegal use of type 'void'");
                }
                loop {
                    let fline = self.line();
                    let fname = self.ident()?;
                    self.check_reserved(&fname, fline)?;
                    let mut ty = base;
                    if self.eat_p("[") {
                        if base.array > 0 {
                            return self.err("arrays of arrays are not allowed");
                        }
                        let n = self.array_size()?;
                        self.expect_p("]")?;
                        ty.array = n;
                    }
                    if fields.iter().any(|f| f.0 == fname) {
                        return self.err_at(fline, &fname, "duplicate field name in structure");
                    }
                    if fields.len() >= limits::MAX_STRUCT_FIELDS {
                        return self.err("too many struct fields");
                    }
                    let prec = self.resolve_prec_field(ty, prec);
                    fields.push((fname, ty, prec));
                    if !self.eat_p(",") {
                        break;
                    }
                }
                self.expect_p(";")?;
            }
            Ok(())
        })();
        self.struct_level -= 1;
        r?;
        self.bump(); // }
        if fields.is_empty() {
            return self.err_at(line, "struct", "structure must have at least one member");
        }
        // Anidamiento.
        let nest = 1 + fields.iter().map(|f| self.struct_depth(f.1)).max().unwrap_or(0);
        if nest > limits::MAX_STRUCT_NESTING {
            return self.err_at(line, &name, "Reference of struct type exceeds maximum allowed nesting level of 4");
        }
        let id = self.sh.structs.len() as u32;
        let hlsl = format!("S{id}_{}", if name.is_empty() { "anon" } else { &name });
        self.sh.structs.push(StructDef { name: name.clone(), fields, hlsl });
        if !name.is_empty() {
            self.declare(name, Sym::Struct(id), line)?;
        }
        Ok(Ty { kind: Kind::Struct(id), array: 0 })
    }

    fn resolve_prec_field(&self, ty: Ty, p: Prec) -> Prec {
        if p != Prec::None {
            return p;
        }
        self.default_prec(ty).flatten().unwrap_or(Prec::None)
    }

    fn struct_depth(&self, t: Ty) -> usize {
        match t.kind {
            Kind::Struct(i) => 1 + self.sh.structs[i as usize].fields.iter().map(|f| self.struct_depth(f.1)).max().unwrap_or(0),
            _ => 0,
        }
    }

    fn depth_struct(&self) -> usize {
        self.struct_level
    }

    fn type_spec_nested(&mut self) -> R<Ty> {
        if self.is_kw("struct") {
            return self.err("embedded struct definitions are not allowed");
        }
        self.type_spec()
    }

    pub fn precision_q(&mut self) -> Prec {
        match self.peek() {
            T::Kw("lowp") => {
                self.bump();
                Prec::Low
            }
            T::Kw("mediump") => {
                self.bump();
                Prec::Medium
            }
            T::Kw("highp") => {
                self.bump();
                Prec::High
            }
            _ => Prec::None,
        }
    }

    /// `[n]`: expresion constante entera positiva (ya consumido el corchete).
    pub fn array_size(&mut self) -> R<u32> {
        let line = self.line();
        let e = self.conditional()?;
        let Some(c) = &e.c else { return self.err_at(line, "", "array size must be a constant integer expression") };
        if !(e.ty == Ty::INT || e.ty == Ty::UINT) {
            return self.err_at(line, "", "array size must be a constant integer expression");
        }
        let v = match c[0] {
            Cv::I(v) => v as i64,
            Cv::U(v) => v as i64,
            _ => 0,
        };
        if v <= 0 {
            return self.err_at(line, "", "array size must be greater than zero");
        }
        if v > limits::MAX_ARRAY as i64 {
            return self.err_at(line, "", "array size too large");
        }
        Ok(v as u32)
    }

    // ---- nivel superior ----

    fn external(&mut self) -> R<()> {
        if self.eat_p(";") {
            return Ok(());
        }
        if self.is_kw("precision") {
            return self.precision_stmt();
        }
        if self.is_kw("invariant") && matches!(self.peek_at(1), T::Id(_)) {
            return self.invariant_stmt();
        }
        let line = self.line();
        let q = self.qualifiers()?;
        if q.storage == Some("uniform") && matches!(self.peek(), T::Id(_)) && matches!(self.peek_at(1), T::P("{")) {
            return self.uniform_block(q, line);
        }
        // `layout(std140) uniform;`: disposicion por defecto de los bloques (siempre std140).
        if q.storage == Some("uniform") && self.is_p(";") && self.es3() {
            self.bump();
            return Ok(());
        }
        if !self.at_type() {
            return self.err("syntax error: expected type");
        }
        let ty = self.type_spec()?;
        // Funcion: tipo nombre (
        if matches!(self.peek(), T::Id(_)) && matches!(self.peek_at(1), T::P("(")) {
            if q.storage.is_some() || q.invariant || q.layout.is_some() || q.interp.is_some() {
                return self.err_at(line, "", "no qualifiers allowed for function return");
            }
            return self.function(ty, q.prec, line);
        }
        self.declaration_rest(q, ty, line, true).map(|d| {
            if !d.is_empty() {
                self.sh.top.push(Top::Globals(d));
            }
        })
    }

    /// `uniform Nombre { miembros } instancia[n];` (GLSL ES 3.00).
    fn uniform_block(&mut self, q: Quals, line: u32) -> R<()> {
        if !self.es3() {
            return self.err_at(line, "uniform", "interface blocks are not supported in GLSL ES 1.00");
        }
        if self.scopes.len() > 2 {
            return self.err_at(line, "uniform", "interface blocks must be declared at global scope");
        }
        if q.invariant || q.interp.is_some() || q.layout.is_some() {
            return self.err_at(line, "uniform", "invalid qualifier on an interface block");
        }
        let name = self.ident()?;
        self.check_reserved(&name, line)?;
        if self.sh.blocks.iter().any(|b| b.name == name) {
            return self.err_at(line, &name, "redefinition of interface block");
        }
        self.expect_p("{")?;
        let mut fields: Vec<(Rc<str>, Ty, Prec)> = Vec::new();
        let mut rows = Vec::new();
        while !self.is_p("}") {
            let ml = self.line();
            let mq = self.qualifiers()?;
            if mq.storage.is_some_and(|s| s != "uniform") || mq.invariant || mq.interp.is_some() || mq.layout.is_some() {
                return self.err_at(ml, "", "invalid qualifier on an interface block member");
            }
            if self.is_kw("struct") {
                return self.err_at(ml, "struct", "structure definitions cannot be nested inside a block");
            }
            let base = self.type_spec()?;
            if base.kind == Kind::Void || self.sh.contains_sampler(base) {
                return self.err_at(ml, "", "interface block members cannot be void or samplers");
            }
            loop {
                let fl = self.line();
                let fname = self.ident()?;
                self.check_reserved(&fname, fl)?;
                let mut ty = base;
                if self.eat_p("[") {
                    if base.array > 0 {
                        return self.err("arrays of arrays are not allowed");
                    }
                    ty.array = self.array_size()?;
                    self.expect_p("]")?;
                }
                if fields.iter().any(|f| f.0 == fname) {
                    return self.err_at(fl, &fname, "duplicate field name in interface block");
                }
                if fields.len() >= limits::MAX_STRUCT_FIELDS {
                    return self.err("too many interface block members");
                }
                let prec = self.resolve_prec(ty.elem(), mq.prec, fl)?;
                fields.push((fname, ty, prec));
                rows.push(mq.row_major.or(q.row_major).unwrap_or(false));
                if !self.eat_p(",") {
                    break;
                }
            }
            self.expect_p(";")?;
        }
        self.bump();
        if fields.is_empty() {
            return self.err_at(line, &name, "interface block must have at least one member");
        }
        let mut instance = None;
        let mut array = 0;
        if let T::Id(n) = self.peek().clone() {
            self.bump();
            self.check_reserved(&n, line)?;
            instance = Some(n);
            if self.eat_p("[") {
                array = self.array_size()?;
                self.expect_p("]")?;
            }
        }
        self.expect_p(";")?;
        let sid = self.sh.structs.len() as u32;
        let bid = self.sh.blocks.len() as u32;
        self.sh.structs.push(StructDef { name: name.clone(), fields: fields.clone(), hlsl: format!("B{bid}_{name}") });
        self.sh.blocks.push(Block { name: name.clone(), instance: instance.clone(), array, struct_id: sid, row_major: rows, line });
        match instance {
            Some(inst) => {
                let mut v = P::var(&inst, Ty { kind: Kind::Struct(sid), array }, Storage::Block(bid), Prec::None, line);
                v.used = false;
                let id = self.new_var(v)?;
                self.declare(inst, Sym::Var(id), line)?;
            }
            None => {
                for (i, (fname, ty, prec)) in fields.into_iter().enumerate() {
                    let v = P::var(&fname, ty, Storage::BlockMember(bid, i as u32), prec, line);
                    let id = self.new_var(v)?;
                    self.declare(fname, Sym::Var(id), line)?;
                }
            }
        }
        Ok(())
    }

    fn precision_stmt(&mut self) -> R<()> {
        let line = self.line();
        self.bump();
        let p = self.precision_q();
        if p == Prec::None {
            return self.err("syntax error: expected precision qualifier");
        }
        let ty = self.type_spec()?;
        let ok = ty.array == 0
            && (ty == Ty::FLOAT
                || ty == Ty::INT
                || (ty.is_sampler()
                    && (self.es3() || matches!(ty.kind, Kind::Sampler(s) if !s.shadow && s.scalar == Scalar::Float && matches!(s.dim, Dim::D2 | Dim::Cube)))));
        if !ok {
            return self.err_at(line, "precision", "illegal type argument for default precision qualifier");
        }
        let slot = prec_key(ty).expect("tipo con precision");
        self.expect_p(";")?;
        self.scopes.last_mut().expect("hay ambito").prec.insert(slot, p);
        Ok(())
    }

    fn invariant_stmt(&mut self) -> R<()> {
        let line = self.line();
        if self.scopes.len() > 2 {
            return self.err("invariant declaration must be at global scope");
        }
        self.bump();
        loop {
            let name = self.ident()?;
            let Some(Sym::Var(v)) = self.lookup(&name).cloned() else { return self.err_at(line, &name, "undeclared identifier") };
            let var = &mut self.sh.vars[v as usize];
            let ok = match var.storage {
                Storage::Varying => true,
                Storage::Builtin(b) => {
                    matches!(b, Builtin::Position | Builtin::PointSize)
                        || (self.stage == Stage::Fragment && matches!(b, Builtin::FragCoord | Builtin::PointCoord | Builtin::FragColor | Builtin::FragData))
                }
                _ => false,
            };
            let ok = ok && !(self.ver == Version::Es300 && self.stage == Stage::Fragment && var.storage == Storage::Varying);
            if !ok {
                return self.err_at(line, &name, "can only use invariant on output variables");
            }
            var.invariant = true;
            if !self.eat_p(",") {
                break;
            }
        }
        self.expect_p(";")
    }

    fn qualifiers(&mut self) -> R<Quals> {
        let mut q = Quals::default();
        loop {
            let line = self.line();
            match self.peek().clone() {
                T::Kw("invariant") => {
                    self.bump();
                    q.invariant = true;
                }
                T::Kw(k @ ("const" | "attribute" | "varying" | "uniform" | "in" | "out")) => {
                    self.bump();
                    if q.storage.is_some() {
                        return self.err_at(line, k, "multiple storage qualifiers");
                    }
                    q.storage = Some(k);
                }
                T::Kw("inout") => return self.err_at(line, "inout", "qualifier not allowed here"),
                T::Kw(k @ ("flat" | "smooth" | "centroid")) => {
                    self.bump();
                    q.interp = Some(match k {
                        "flat" => Interp::Flat,
                        "centroid" => Interp::Centroid,
                        _ => Interp::Smooth,
                    });
                }
                T::Kw("layout") => {
                    self.bump();
                    self.expect_p("(")?;
                    loop {
                        let n = self.ident()?;
                        if &*n == "location" {
                            self.expect_p("=")?;
                            match self.bump() {
                                T::Int(v, _) if v < 1024 => q.layout = Some(v),
                                _ => return self.err_at(line, "location", "invalid location"),
                            }
                        } else if &*n == "row_major" || &*n == "column_major" {
                            q.row_major = Some(&*n == "row_major");
                        } else if !matches!(&*n, "std140" | "shared" | "packed") {
                            return self.err_at(line, &n, "invalid layout qualifier");
                        }
                        if !self.eat_p(",") {
                            break;
                        }
                    }
                    self.expect_p(")")?;
                }
                T::Kw("lowp" | "mediump" | "highp") => {
                    if q.prec != Prec::None {
                        return self.err("multiple precision qualifiers");
                    }
                    q.prec = self.precision_q();
                }
                _ => break,
            }
        }
        Ok(q)
    }

    /// Tras el tipo: declaradores de variables (`global`: en el nivel superior).
    fn declaration_rest(&mut self, q: Quals, ty: Ty, line: u32, global: bool) -> R<Vec<(VarId, Option<Expr>)>> {
        // Solo el tipo (`struct S {...};` o `float;`).
        if self.eat_p(";") {
            if q.storage == Some("uniform") || q.storage.is_some() && !matches!(ty.kind, Kind::Struct(_)) {
                // `uniform float;` no declara nada: se admite como en GLSL.
            }
            return Ok(Vec::new());
        }
        let storage = self.storage_for(&q, global, line)?;
        let mut out = Vec::new();
        // `float, a = 0.0;`: declarador vacio al principio.
        self.eat_p(",");
        loop {
            let vline = self.line();
            let name = self.ident()?;
            self.check_reserved(&name, vline)?;
            let mut vty = ty;
            if self.eat_p("[") {
                if ty.array > 0 {
                    return self.err("arrays of arrays are not allowed");
                }
                if self.is_p("]") {
                    if !self.es3() {
                        return self.err("implicitly sized arrays are not allowed");
                    }
                    // Tamano implicito: se toma del inicializador (GLSL ES 3.00).
                    self.bump();
                    vty.array = u32::MAX;
                } else {
                    vty.array = self.array_size()?;
                    self.expect_p("]")?;
                }
            }
            let init = if self.eat_p("=") { Some(self.initializer()?) } else { None };
            if vty.array == u32::MAX {
                match &init {
                    Some(e) if e.ty.array > 0 && e.ty.elem() == vty.elem() => vty.array = e.ty.array,
                    _ => return self.err_at(vline, &name, "implicitly sized array needs an initializer of matching type"),
                }
            }
            let id = self.declare_var(&name, vty, storage, &q, init.as_ref(), vline)?;
            out.push((id, init));
            if !self.eat_p(",") {
                break;
            }
        }
        self.expect_p(";")?;
        Ok(out)
    }

    fn initializer(&mut self) -> R<Expr> {
        if self.is_p("{") {
            return self.err("initializer lists are not supported");
        }
        self.assignment()
    }

    fn storage_for(&self, q: &Quals, global: bool, line: u32) -> R<Storage> {
        let es3 = self.es3();
        let vs = self.stage == Stage::Vertex;
        let s = match q.storage {
            None => {
                if global {
                    Storage::Global
                } else {
                    Storage::Local
                }
            }
            Some("const") => Storage::Const,
            Some("uniform") => Storage::Uniform,
            Some("attribute") if !es3 && vs => Storage::Attribute,
            Some("attribute") => return self.err_at(line, "attribute", "Attribute qualifier can be used only in vertex shaders"),
            Some("varying") if !es3 => Storage::Varying,
            Some("in") if es3 && vs => Storage::Attribute,
            Some("in" | "out") if es3 && !vs && q.storage == Some("in") => Storage::Varying,
            Some("out") if es3 && vs => Storage::Varying,
            Some("out") if es3 => Storage::FragOut,
            Some(k) => return self.err_at(line, k, "qualifier not allowed here"),
        };
        if !global && !matches!(s, Storage::Local | Storage::Const) {
            return self.err_at(line, q.storage.unwrap_or(""), "only const and local variables can be declared in a function");
        }
        if q.invariant && !matches!(s, Storage::Varying) {
            return self.err_at(line, "invariant", "can only use invariant on output variables");
        }
        if q.interp.is_some() && !matches!(s, Storage::Varying) {
            return self.err_at(line, "", "interpolation qualifiers can only be used on varyings");
        }
        if q.layout.is_some() && !(matches!(s, Storage::FragOut) || (s == Storage::Attribute && es3)) {
            return self.err_at(line, "layout", "location qualifier not allowed here");
        }
        Ok(s)
    }

    fn declare_var(&mut self, name: &Rc<str>, ty: Ty, storage: Storage, q: &Quals, init: Option<&Expr>, line: u32) -> R<VarId> {
        if ty.kind == Kind::Void {
            return self.err_at(line, name, "illegal use of type 'void'");
        }
        let es3 = self.es3();
        let float_only = |t: Ty| matches!(t.kind, Kind::Vec(Scalar::Float, _) | Kind::Mat(..));
        match storage {
            Storage::Attribute => {
                if !(float_only(ty) || (es3 && matches!(ty.kind, Kind::Vec(Scalar::Int | Scalar::Uint, _)))) || ty.array > 0 {
                    return self.err_at(line, name, "cannot be bool, int, sampler, structure or array for attributes");
                }
            }
            Storage::Varying => {
                let ok = float_only(ty) || (es3 && (matches!(ty.kind, Kind::Vec(Scalar::Int | Scalar::Uint, _)) || matches!(ty.kind, Kind::Struct(_))));
                if !ok {
                    return self.err_at(line, name, "varying variables must be of float type");
                }
                if es3
                    && matches!(ty.kind, Kind::Vec(Scalar::Int | Scalar::Uint, _))
                    && q.interp != Some(Interp::Flat)
                    && (self.stage == Stage::Fragment || true)
                {
                    return self.err_at(line, name, "integer varyings must be qualified as flat");
                }
                if es3 && self.sh.contains_sampler(ty) {
                    return self.err_at(line, name, "varyings cannot contain samplers");
                }
            }
            Storage::FragOut => {
                if !matches!(ty.kind, Kind::Vec(..)) || ty.is(Scalar::Bool) {
                    return self.err_at(line, name, "fragment outputs must be float, int or uint vectors");
                }
            }
            Storage::Uniform => {
                if init.is_some() {
                    return self.err_at(line, name, "cannot initialize uniforms");
                }
            }
            _ => {
                if self.sh.contains_sampler(ty) {
                    return self.err_at(line, name, "samplers must be uniform");
                }
            }
        }
        if storage == Storage::Const {
            if ty.array > 0 && !es3 {
                return self.err_at(line, name, "arrays may not be declared constant since they cannot be initialized");
            }
            if init.is_none() {
                return self.err_at(line, name, "variables with qualifier 'const' must be initialized");
            }
        }
        if self.sh.scalar_count(ty) > limits::MAX_VAR_SCALARS {
            return self.err_at(line, name, "variable too large");
        }
        let mut value = None;
        if let Some(e) = init {
            if e.ty != ty {
                return self.err_at(line, "=", &format!("cannot convert from '{}' to '{}'", self.sh.type_name(e.ty), self.sh.type_name(ty)));
            }
            if storage == Storage::Const {
                match &e.c {
                    Some(c) => value = Some(c.clone()),
                    None => return self.err_at(line, "=", "assigning non-constant to 'const'"),
                }
            } else if storage == Storage::Global && e.c.is_none() {
                if es3 {
                    return self.err_at(line, "=", "global variable initializers must be constant expressions");
                }
                self.warn(line, "global variable initializers should be constant expressions (uniforms and globals are allowed in global initializers for legacy compatibility)");
            }
        }
        let prec = self.resolve_prec(ty.elem(), q.prec, line)?;
        let mut v = P::var(name, ty, storage, prec, line);
        v.invariant = q.invariant || (self.sh.invariant_all && storage == Storage::Varying && (self.stage == Stage::Vertex));
        v.interp = q.interp.unwrap_or_default();
        v.location = q.layout;
        v.value = value;
        let id = self.new_var(v)?;
        self.declare(name.clone(), Sym::Var(id), line)?;
        Ok(id)
    }

    // ---- funciones ----

    fn function(&mut self, ret: Ty, ret_prec: Prec, line: u32) -> R<()> {
        let name = self.ident()?;
        self.check_reserved(&name, line)?;
        if ret.array > 0 && !self.es3() {
            return self.err_at(line, &name, "functions cannot return arrays");
        }
        if self.sh.contains_sampler(ret) {
            return self.err_at(line, &name, "functions cannot return samplers");
        }
        let ret_prec = if ret.kind == Kind::Void { Prec::None } else { self.resolve_prec(ret.elem(), ret_prec, line)? };
        self.expect_p("(")?;
        // Parametros.
        let mut params: Vec<(Rc<str>, Ty, Storage, Prec, bool, u32)> = Vec::new();
        if self.is_kw("void") && matches!(self.peek_at(1), T::P(")")) {
            self.bump();
        }
        if !self.is_p(")") {
            loop {
                let pline = self.line();
                let mut is_const = false;
                let mut st = Storage::ParamIn;
                let mut prec = Prec::None;
                loop {
                    match self.peek() {
                        T::Kw("const") if !is_const => {
                            self.bump();
                            is_const = true;
                        }
                        T::Kw("in") => {
                            self.bump();
                        }
                        T::Kw("out") => {
                            self.bump();
                            st = Storage::ParamOut;
                        }
                        T::Kw("inout") => {
                            self.bump();
                            st = Storage::ParamInOut;
                        }
                        T::Kw("lowp" | "mediump" | "highp") if prec == Prec::None => prec = self.precision_q(),
                        _ => break,
                    }
                }
                if is_const && st != Storage::ParamIn {
                    return self.err_at(pline, "const", "qualifier not allowed with out or inout");
                }
                if self.is_kw("struct") {
                    return self.err("struct definitions are not allowed in parameters");
                }
                let mut ty = self.type_spec()?;
                if ty.kind == Kind::Void {
                    return self.err_at(pline, "void", "illegal use of type 'void'");
                }
                let pname: Rc<str> = match self.peek().clone() {
                    T::Id(n) => {
                        self.bump();
                        self.check_reserved(&n, pline)?;
                        n
                    }
                    _ => Rc::from(""),
                };
                if self.eat_p("[") {
                    if ty.array > 0 {
                        return self.err("arrays of arrays are not allowed");
                    }
                    ty.array = self.array_size()?;
                    self.expect_p("]")?;
                }
                if self.sh.contains_sampler(ty) && st != Storage::ParamIn {
                    return self.err_at(pline, &pname, "samplers cannot be output parameters");
                }
                let prec = if ty.kind == Kind::Void { prec } else { self.resolve_prec(ty.elem(), prec, pline)? };
                params.push((pname, ty, st, prec, is_const, pline));
                if !self.eat_p(",") {
                    break;
                }
            }
        }
        self.expect_p(")")?;
        let ptys: Vec<(Ty, Storage)> = params.iter().map(|p| (p.1, p.2)).collect();
        // Busca una declaracion previa con la misma firma.
        let mut existing: Option<FnId> = None;
        match self.scopes[1].syms.get(&name).cloned() {
            Some(Sym::Funcs(list)) => {
                for f in list {
                    let fd = &self.sh.funcs[f as usize];
                    let same = fd.params.len() == ptys.len() && fd.params.iter().zip(&ptys).all(|(pv, (t, _))| self.sh.vars[*pv as usize].ty == *t);
                    if same {
                        if fd.ret != ret {
                            return self.err_at(line, &name, "function return types differ");
                        }
                        let quals_same = fd.params.iter().zip(&ptys).all(|(pv, (_, s))| self.sh.vars[*pv as usize].storage == *s);
                        if !quals_same {
                            return self.err_at(line, &name, "function parameter qualifiers differ");
                        }
                        existing = Some(f);
                    }
                }
            }
            Some(_) => return self.err_at(line, &name, "redefinition"),
            None => {}
        }
        if self.scopes.len() > 2 {
            return self.err_at(line, &name, "function definitions must be at global scope");
        }
        if self.es3() && builtins::NAMES.contains(&&*name) {
            return self.err_at(line, &name, "redeclaration of built-in function");
        }
        if &*name == "main" && (!params.is_empty() || ret.kind != Kind::Void) {
            return self.err_at(line, "main", "function cannot take any parameter(s) and must return void");
        }
        let is_def = self.is_p("{");
        // Variables de los parametros.
        let mut pvars = Vec::with_capacity(params.len());
        for (pname, ty, st, prec, is_const, pline) in &params {
            let mut v = P::var(pname, *ty, *st, *prec, *pline);
            if *is_const {
                v.storage = Storage::ParamIn;
                v.interp = Interp::Smooth;
                v.loop_index = false;
            }
            let id = self.new_var(v)?;
            if *is_const {
                self.const_params.push(id);
            }
            pvars.push(id);
        }
        let fid = match existing {
            Some(f) => {
                if is_def && self.sh.funcs[f as usize].body.is_some() {
                    return self.err_at(line, &name, "function already has a body");
                }
                if is_def {
                    self.sh.funcs[f as usize].params = pvars.clone();
                }
                f
            }
            None => {
                if self.sh.funcs.len() >= limits::MAX_FUNCS {
                    return self.err_at(line, &name, "too many functions");
                }
                self.sh.funcs.push(Func { name: name.clone(), ret, ret_prec, params: pvars.clone(), body: None, line, calls: Vec::new() });
                let f = (self.sh.funcs.len() - 1) as FnId;
                match self.scopes[1].syms.get_mut(&name) {
                    Some(Sym::Funcs(l)) => l.push(f),
                    _ => {
                        self.scopes[1].syms.insert(name.clone(), Sym::Funcs(vec![f]));
                    }
                }
                f
            }
        };
        if !is_def {
            self.expect_p(";")?;
            return Ok(());
        }
        // Cuerpo: parametros y cuerpo comparten ambito.
        self.scopes.push(Scope::default());
        for (k, (pname, _, _, _, _, pline)) in params.iter().enumerate() {
            if !pname.is_empty() {
                self.declare(pname.clone(), Sym::Var(pvars[k]), *pline)?;
            }
        }
        self.cur_fn = Some(fid);
        self.calls.clear();
        self.bump(); // {
        let body = self.stmt_list()?;
        self.cur_fn = None;
        self.scopes.pop();
        let calls = std::mem::take(&mut self.calls);
        let f = &mut self.sh.funcs[fid as usize];
        f.body = Some(body);
        f.calls = calls;
        self.sh.top.push(Top::Func(fid));
        Ok(())
    }

    // ---- sentencias ----

    /// Sentencias hasta `}` (que consume).
    fn stmt_list(&mut self) -> R<Vec<Stmt>> {
        let mut v = Vec::new();
        while !self.is_p("}") {
            if self.peek() == &T::Eof {
                return self.err("syntax error: unexpected end of file");
            }
            v.push(self.statement()?);
        }
        self.bump();
        Ok(v)
    }

    fn compound(&mut self) -> R<Stmt> {
        self.expect_p("{")?;
        self.scopes.push(Scope::default());
        let r = self.stmt_list();
        self.scopes.pop();
        Ok(Stmt::Block(r?))
    }

    /// Sentencia que no abre ambito propio si es un bloque (cuerpo de `if`/bucles en 1.00: si).
    fn sub_statement(&mut self) -> R<Stmt> {
        if self.is_p("{") {
            return self.compound();
        }
        self.scopes.push(Scope::default());
        let r = self.statement();
        self.scopes.pop();
        let s = r?;
        if matches!(s, Stmt::Decl(_)) && self.es3() {
            // GLSL ES 3.00 admite una declaracion como sentencia de un `if` sin llaves? No.
        }
        Ok(s)
    }

    fn statement(&mut self) -> R<Stmt> {
        self.enter()?;
        let r = self.statement_inner();
        self.leave();
        r
    }

    fn statement_inner(&mut self) -> R<Stmt> {
        let line = self.line();
        match self.peek().clone() {
            T::P("{") => self.compound(),
            T::P(";") => {
                self.bump();
                Ok(Stmt::Empty)
            }
            T::Kw("if") => {
                self.bump();
                self.expect_p("(")?;
                let c = self.expression()?;
                if c.ty != Ty::BOOL {
                    return self.err_at(line, "if", "boolean expression expected");
                }
                self.expect_p(")")?;
                let a = self.sub_statement()?;
                let b = if self.eat_kw("else") { Some(Box::new(self.sub_statement()?)) } else { None };
                Ok(Stmt::If(c, Box::new(a), b))
            }
            T::Kw("for") => self.for_stmt(),
            T::Kw("while") => {
                if !self.es3() {
                    return self.err_at(line, "while", "This type of loop is not allowed");
                }
                self.bump();
                self.expect_p("(")?;
                self.scopes.push(Scope::default());
                let r = (|| {
                    let (cond, cond_decl) = self.condition()?;
                    self.expect_p(")")?;
                    self.loops += 1;
                    let body = self.sub_statement();
                    self.loops -= 1;
                    Ok(Stmt::While { cond, cond_decl, body: Box::new(body?) })
                })();
                self.scopes.pop();
                r
            }
            T::Kw("do") => {
                if !self.es3() {
                    return self.err_at(line, "do", "This type of loop is not allowed");
                }
                self.bump();
                self.loops += 1;
                let body = self.sub_statement();
                self.loops -= 1;
                let body = body?;
                if !self.eat_kw("while") {
                    return self.err("syntax error: expected 'while'");
                }
                self.expect_p("(")?;
                let c = self.expression()?;
                if c.ty != Ty::BOOL {
                    return self.err_at(line, "while", "boolean expression expected");
                }
                self.expect_p(")")?;
                self.expect_p(";")?;
                Ok(Stmt::DoWhile(Box::new(body), c))
            }
            T::Kw("switch") => self.switch_stmt(),
            T::Kw("case" | "default") => {
                if self.switches == 0 {
                    return self.err("case/default labels must be inside a switch");
                }
                let is_case = self.is_kw("case");
                self.bump();
                let v = if is_case {
                    let e = self.conditional()?;
                    match (&e.c, e.ty) {
                        (Some(c), t) if t == Ty::INT || t == Ty::UINT => Some(match c[0] {
                            Cv::I(v) => v as i64,
                            Cv::U(v) => v as i64,
                            _ => 0,
                        }),
                        _ => return self.err_at(line, "case", "case label must be a scalar integer constant"),
                    }
                } else {
                    None
                };
                self.expect_p(":")?;
                Ok(Stmt::Case(v))
            }
            T::Kw("break") => {
                self.bump();
                if self.loops == 0 && self.switches == 0 {
                    return self.err_at(line, "break", "break statement only allowed in loops and switch statements");
                }
                self.expect_p(";")?;
                Ok(Stmt::Break)
            }
            T::Kw("continue") => {
                self.bump();
                if self.loops == 0 {
                    return self.err_at(line, "continue", "continue statement only allowed in loops");
                }
                self.expect_p(";")?;
                Ok(Stmt::Continue)
            }
            T::Kw("discard") => {
                self.bump();
                if self.stage != Stage::Fragment {
                    return self.err_at(line, "discard", "discard supported in fragment shaders only");
                }
                self.expect_p(";")?;
                Ok(Stmt::Discard)
            }
            T::Kw("return") => {
                self.bump();
                let f = self.cur_fn.expect("dentro de una funcion");
                let ret = self.sh.funcs[f as usize].ret;
                if self.eat_p(";") {
                    if ret.kind != Kind::Void {
                        return self.err_at(line, "return", "non-void function must return a value");
                    }
                    return Ok(Stmt::Return(None));
                }
                let e = self.expression()?;
                self.expect_p(";")?;
                if ret.kind == Kind::Void {
                    return self.err_at(line, "return", "void function cannot return a value");
                }
                if e.ty != ret {
                    return self.err_at(line, "return", "function return is not matching type");
                }
                Ok(Stmt::Return(Some(e)))
            }
            T::Kw("precision") => {
                self.precision_stmt()?;
                Ok(Stmt::Empty)
            }
            _ => {
                if self.at_decl_start() {
                    let q = self.qualifiers()?;
                    let ty = self.type_spec()?;
                    let d = self.declaration_rest(q, ty, line, false)?;
                    return Ok(Stmt::Decl(d));
                }
                let e = self.expression()?;
                self.expect_p(";")?;
                Ok(Stmt::Expr(e))
            }
        }
    }

    /// La sentencia empieza por una declaracion (y no por un constructor).
    fn at_decl_start(&self) -> bool {
        if self.at_qualifier() {
            return true;
        }
        if !self.at_type() {
            return false;
        }
        if self.is_kw("struct") {
            return true;
        }
        // tipo identificador | tipo [ n ] identificador (3.00)
        match self.peek_at(1) {
            T::Id(_) | T::P(";") | T::P(",") => true,
            T::P("[") => {
                // Busca `]` seguido de identificador.
                let mut k = 2;
                let mut depth = 1;
                while depth > 0 {
                    match self.peek_at(k) {
                        T::P("[") => depth += 1,
                        T::P("]") => depth -= 1,
                        T::Eof => return false,
                        _ => {}
                    }
                    k += 1;
                }
                matches!(self.peek_at(k), T::Id(_))
            }
            _ => false,
        }
    }

    /// Condicion de `while` o `for`: expresion o declaracion con inicializador (3.00).
    fn condition(&mut self) -> R<(Expr, Option<(VarId, Expr)>)> {
        let line = self.line();
        if self.at_type() && matches!(self.peek_at(1), T::Id(_)) {
            let ty = self.type_spec()?;
            let name = self.ident()?;
            self.check_reserved(&name, line)?;
            self.expect_p("=")?;
            let init = self.initializer()?;
            if ty != Ty::BOOL || init.ty != Ty::BOOL {
                return self.err_at(line, &name, "boolean expression expected");
            }
            let id = self.declare_var(&name, ty, Storage::Local, &Quals::default(), Some(&init), line)?;
            let e = Expr { k: Ek::Var(id), ty, c: None, line };
            return Ok((e, Some((id, init))));
        }
        let c = self.expression()?;
        if c.ty != Ty::BOOL {
            return self.err_at(line, "", "boolean expression expected");
        }
        Ok((c, None))
    }

    fn switch_stmt(&mut self) -> R<Stmt> {
        let line = self.line();
        if !self.es3() {
            return self.err_at(line, "switch", "Illegal use of reserved word");
        }
        self.bump();
        self.expect_p("(")?;
        let e = self.expression()?;
        if !(e.ty == Ty::INT || e.ty == Ty::UINT) {
            return self.err_at(line, "switch", "init-expression in a switch statement must be a scalar integer");
        }
        self.expect_p(")")?;
        self.expect_p("{")?;
        self.scopes.push(Scope::default());
        self.switches += 1;
        let r = self.stmt_list();
        self.switches -= 1;
        self.scopes.pop();
        let body = r?;
        let mut seen: Vec<Option<i64>> = Vec::new();
        for s in &body {
            if let Stmt::Case(v) = s {
                if seen.contains(v) {
                    return self.err_at(line, "switch", "duplicate case label");
                }
                seen.push(*v);
            }
        }
        if !body.is_empty() && !matches!(body[0], Stmt::Case(_)) {
            return self.err_at(line, "switch", "statement before the first label");
        }
        if matches!(body.last(), Some(Stmt::Case(_))) {
            return self.err_at(line, "switch", "label at the end of a switch statement");
        }
        Ok(Stmt::Switch(e, body))
    }

    fn for_stmt(&mut self) -> R<Stmt> {
        let line = self.line();
        self.bump();
        self.expect_p("(")?;
        self.scopes.push(Scope::default());
        let r = self.for_inner(line);
        self.scopes.pop();
        r
    }

    fn for_inner(&mut self, line: u32) -> R<Stmt> {
        let es1 = !self.es3();
        // Inicializacion.
        let init: Option<Box<Stmt>> = if self.eat_p(";") {
            None
        } else if self.at_decl_start() {
            let q = self.qualifiers()?;
            let ty = self.type_spec()?;
            let d = self.declaration_rest(q, ty, line, false)?;
            Some(Box::new(Stmt::Decl(d)))
        } else {
            let e = self.expression()?;
            self.expect_p(";")?;
            Some(Box::new(Stmt::Expr(e)))
        };
        // Indice del bucle (Apendice A de GLSL ES 1.00).
        let mut index: Option<VarId> = None;
        if es1 {
            match init.as_deref() {
                Some(Stmt::Decl(d)) if d.len() == 1 => {
                    let (v, init_e) = &d[0];
                    let var = &self.sh.vars[*v as usize];
                    if !(var.ty == Ty::INT || var.ty == Ty::FLOAT) {
                        return self.err_at(line, "for", "Invalid type for loop index");
                    }
                    match init_e {
                        Some(e) if e.c.is_some() => {}
                        _ => return self.err_at(line, "for", "Loop index cannot be initialized with non-constant expression"),
                    }
                    index = Some(*v);
                }
                _ => return self.err_at(line, "for", "Invalid init declaration"),
            }
        }
        let (cond, cond_decl) = if self.is_p(";") {
            if es1 {
                return self.err_at(line, "for", "Missing condition");
            }
            (None, None)
        } else {
            let (c, d) = self.condition()?;
            (Some(c), d)
        };
        self.expect_p(";")?;
        let step = if self.is_p(")") {
            if es1 {
                return self.err_at(line, "for", "Missing expression");
            }
            None
        } else {
            Some(self.expression()?)
        };
        self.expect_p(")")?;
        if let Some(ix) = index {
            self.check_loop_header(ix, cond.as_ref(), step.as_ref(), line)?;
            self.sh.vars[ix as usize].loop_index = true;
        }
        self.loops += 1;
        let body = if self.is_p("{") {
            // El cuerpo no abre ambito nuevo: redeclarar el indice es un error.
            self.bump();
            self.stmt_list().map(Stmt::Block)
        } else {
            self.scopes.push(Scope::default());
            let r = self.statement();
            self.scopes.pop();
            r
        };
        self.loops -= 1;
        let body = body?;
        Ok(Stmt::For { init, cond, cond_decl, step, body: Box::new(body), unroll: false })
    }

    /// Condicion `indice op constante` y paso `indice++`, `--`, `+= c` o `-= c`.
    fn check_loop_header(&self, ix: VarId, cond: Option<&Expr>, step: Option<&Expr>, line: u32) -> R<()> {
        let is_ix = |e: &Expr| matches!(e.k, Ek::Var(v) if v == ix);
        match cond.map(|c| &c.k) {
            Some(Ek::Binary(op, l, r)) if matches!(op, Bin::Lt | Bin::Gt | Bin::Le | Bin::Ge | Bin::Eq | Bin::Ne) && is_ix(l) && r.c.is_some() => {}
            _ => return self.err_at(line, "for", "Invalid condition"),
        }
        match step.map(|s| &s.k) {
            Some(Ek::Unary(Un::PreInc | Un::PreDec | Un::PostInc | Un::PostDec, x)) if is_ix(x) => {}
            Some(Ek::Assign(Some(Bin::Add | Bin::Sub), l, r)) if is_ix(l) && r.c.is_some() => {}
            _ => return self.err_at(line, "for", "Invalid expression"),
        }
        Ok(())
    }

    // ---- final ----

    fn finish(&mut self) -> R<()> {
        // main
        let main = match self.scopes[1].syms.get("main") {
            Some(Sym::Funcs(l)) => l.iter().copied().find(|f| self.sh.funcs[*f as usize].body.is_some()),
            _ => None,
        };
        let Some(main) = main else { return Err(Error::at(self.line(), "", "Missing main()")) };
        self.sh.main = main;
        // Funciones llamadas sin definir.
        for (f, line) in &self.called {
            if self.sh.funcs[*f as usize].body.is_none() {
                let n = self.sh.funcs[*f as usize].name.clone();
                return self.err_at(*line, &n, "function is called but not defined");
            }
        }
        // Recursion y profundidad de llamadas.
        let n = self.sh.funcs.len();
        let mut state = vec![0u8; n]; // 0 sin ver, 1 en curso, 2 hecho
        let mut depth = vec![0usize; n];
        for start in 0..n {
            if state[start] != 0 {
                continue;
            }
            // DFS iterativa.
            let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
            state[start] = 1;
            while let Some(&mut (f, ref mut k)) = stack.last_mut() {
                let calls = &self.sh.funcs[f].calls;
                if *k < calls.len() {
                    let g = calls[*k] as usize;
                    *k += 1;
                    match state[g] {
                        1 => {
                            let name = self.sh.funcs[g].name.clone();
                            return self.err_at(self.sh.funcs[g].line, &name, "Function recursion detected");
                        }
                        0 => {
                            state[g] = 1;
                            stack.push((g, 0));
                        }
                        _ => {}
                    }
                } else {
                    depth[f] = 1 + calls.iter().map(|g| depth[*g as usize]).max().unwrap_or(0);
                    state[f] = 2;
                    stack.pop();
                }
            }
        }
        if depth[main as usize] > limits::MAX_CALL_DEPTH {
            return Err(Error::at(self.sh.funcs[main as usize].line, "main", "Call stack too deep"));
        }
        if self.sh.invariant_all && self.stage == Stage::Vertex {
            for v in &mut self.sh.vars {
                if matches!(v.storage, Storage::Varying | Storage::Builtin(Builtin::Position | Builtin::PointSize)) {
                    v.invariant = true;
                }
            }
        }
        if self.uses_frag_color && self.uses_frag_data {
            return Err(Error::msg("cannot use both gl_FragData and gl_FragColor"));
        }
        if self.es3() && self.stage == Stage::Fragment {
            let outs: Vec<&Var> = self.sh.vars.iter().filter(|v| v.storage == Storage::FragOut).collect();
            if outs.len() > 1 && outs.iter().any(|v| v.location.is_none()) {
                return Err(Error::msg("must explicitly specify all locations when using multiple fragment outputs"));
            }
        }
        Ok(())
    }
}

#[derive(Default, Clone)]
pub(super) struct Quals {
    pub storage: Option<&'static str>,
    pub invariant: bool,
    pub prec: Prec,
    pub interp: Option<Interp>,
    pub layout: Option<u32>,
    /// `layout(row_major)` o `layout(column_major)`.
    pub row_major: Option<bool>,
}

pub(super) fn type_keyword(k: &str) -> Option<Ty> {
    use Scalar::*;
    let s = |d: Dim, sc: Scalar, sh: bool| Some(Ty { kind: Kind::Sampler(SamplerTy { dim: d, scalar: sc, shadow: sh }), array: 0 });
    match k {
        "void" => Some(Ty::VOID),
        "float" => Some(Ty::FLOAT),
        "int" => Some(Ty::INT),
        "uint" => Some(Ty::UINT),
        "bool" => Some(Ty::BOOL),
        "vec2" => Some(Ty::vec(Float, 2)),
        "vec3" => Some(Ty::vec(Float, 3)),
        "vec4" => Some(Ty::vec(Float, 4)),
        "ivec2" => Some(Ty::vec(Int, 2)),
        "ivec3" => Some(Ty::vec(Int, 3)),
        "ivec4" => Some(Ty::vec(Int, 4)),
        "uvec2" => Some(Ty::vec(Uint, 2)),
        "uvec3" => Some(Ty::vec(Uint, 3)),
        "uvec4" => Some(Ty::vec(Uint, 4)),
        "bvec2" => Some(Ty::vec(Bool, 2)),
        "bvec3" => Some(Ty::vec(Bool, 3)),
        "bvec4" => Some(Ty::vec(Bool, 4)),
        "mat2" | "mat2x2" => Some(Ty::mat(2, 2)),
        "mat3" | "mat3x3" => Some(Ty::mat(3, 3)),
        "mat4" | "mat4x4" => Some(Ty::mat(4, 4)),
        "mat2x3" => Some(Ty::mat(2, 3)),
        "mat2x4" => Some(Ty::mat(2, 4)),
        "mat3x2" => Some(Ty::mat(3, 2)),
        "mat3x4" => Some(Ty::mat(3, 4)),
        "mat4x2" => Some(Ty::mat(4, 2)),
        "mat4x3" => Some(Ty::mat(4, 3)),
        "sampler2D" => s(Dim::D2, Float, false),
        "sampler3D" => s(Dim::D3, Float, false),
        "samplerCube" => s(Dim::Cube, Float, false),
        "sampler2DShadow" => s(Dim::D2, Float, true),
        "samplerCubeShadow" => s(Dim::Cube, Float, true),
        "sampler2DArray" => s(Dim::D2Array, Float, false),
        "sampler2DArrayShadow" => s(Dim::D2Array, Float, true),
        "isampler2D" => s(Dim::D2, Int, false),
        "isampler3D" => s(Dim::D3, Int, false),
        "isamplerCube" => s(Dim::Cube, Int, false),
        "isampler2DArray" => s(Dim::D2Array, Int, false),
        "usampler2D" => s(Dim::D2, Uint, false),
        "usampler3D" => s(Dim::D3, Uint, false),
        "usamplerCube" => s(Dim::Cube, Uint, false),
        "usampler2DArray" => s(Dim::D2Array, Uint, false),
        _ => None,
    }
}
