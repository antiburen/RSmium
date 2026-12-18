//! Traduccion de un programa enlazado a HLSL de modelo 4/5.
//!
//! Convenciones:
//! - Una matriz de GLSL (por columnas) se guarda traspuesta: la fila `i` de la matriz de HLSL es
//!   la columna `i` de GLSL. Asi `m[i]` es igual en los dos lenguajes, los constructores rellenan
//!   en el mismo orden y `m * v` pasa a `mul(v, m)`.
//! - Recorte: `y` se invierte y `z` pasa de [-w, w] a [0, w]. Con la `y` invertida la fila `y` de
//!   cada textura es la fila `y` de GL (abajo primero): `gl_FragCoord` es `SV_Position` tal cual,
//!   las texturas se suben sin voltear y `readPixels` lee las filas en orden.
//! - Uniformes: un `cbuffer` de registros `uint4` con la disposicion de [`super::link`]; cada uso
//!   se traduce a una carga con el indice ya acotado.
//! - Muestreadores: una textura y un estado de muestreo por hoja, en las ranuras del enlace.
//! - Todo indice no constante se acota (`clamp`) para no leer ni escribir fuera.
//! - Toda variable local empieza a cero; ninguna lectura ve memoria anterior.

use super::ir::*;
use super::link::{Program, TfSrc, leaves_of, regs_of};
use std::fmt::Write as _;

pub const VS_ENTRY: &str = "vs_main";
pub const PS_ENTRY: &str = "ps_main";

/// HLSL de los dos sombreadores.
#[derive(Clone, Debug)]
pub struct Output {
    pub vs: String,
    pub ps: String,
}

pub fn emit(p: &Program) -> Result<Output, String> {
    let vs = Em::new(p, Stage::Vertex).run()?;
    let ps = Em::new(p, Stage::Fragment).run()?;
    Ok(Output { vs, ps })
}

const SW: [&str; 4] = ["x", "xy", "xyz", "xyzw"];
const COMP: [&str; 4] = ["x", "y", "z", "w"];

/// Desplazamiento de registro: constante mas terminos dinamicos.
#[derive(Clone)]
struct Off {
    k: u32,
    terms: Vec<String>,
}

impl Off {
    fn render(&self) -> String {
        if self.terms.is_empty() {
            return self.k.to_string();
        }
        let mut s = format!("({}", self.k);
        for t in &self.terms {
            let _ = write!(s, " + {t}");
        }
        s.push(')');
        s
    }
}

/// Camino hasta un uniforme: tipo, registro, hoja (si es constante) e indice dinamico de
/// elemento de un muestreador.
struct UPath {
    ty: Ty,
    off: Off,
    leaf: Option<u32>,
    elem: Option<String>,
    /// Origen: `_u` (uniformes sueltos, un registro por hoja) o `_ub<n>` (bloque `std140`).
    buf: String,
    std140: bool,
    /// Componente de inicio dentro del registro (solo en `std140`).
    comp: u32,
    row_major: bool,
}

/// Copia de una matriz de elementos uniforme usada entera.
#[derive(Clone, PartialEq)]
struct Copy {
    buf: String,
    std140: bool,
    row_major: bool,
    reg: u32,
    ty: Ty,
}

struct Em<'a> {
    p: &'a Program,
    sh: &'a Shader,
    st: Stage,
    helpers: Vec<(String, String)>,
    pre: Vec<String>,
    tmp: u32,
    ind: usize,
    /// Copias de matrices de elementos uniformes usadas enteras: (registro, tipo, nombre).
    copies: Vec<(Copy, String)>,
    /// La funcion que se emite devuelve una matriz de elementos (por `out _ret`).
    array_ret: bool,
}

fn indent(n: usize) -> String {
    "    ".repeat(n)
}

fn side_effects(e: &Expr) -> bool {
    match &e.k {
        Ek::Assign(..) | Ek::Call(..) => true,
        Ek::Unary(op, x) => matches!(op, Un::PreInc | Un::PreDec | Un::PostInc | Un::PostDec) || side_effects(x),
        Ek::Binary(_, a, b) | Ek::Index(a, b) => side_effects(a) || side_effects(b),
        Ek::Cond(a, b, c) => side_effects(a) || side_effects(b) || side_effects(c),
        Ek::Field(a, _) | Ek::Swizzle(a, _) => side_effects(a),
        Ek::Builtin(n, args) => *n == "modf" || args.iter().any(side_effects),
        Ek::Ctor(args) => args.iter().any(side_effects),
        Ek::Const | Ek::Var(_) => false,
    }
}

impl<'a> Em<'a> {
    fn new(p: &'a Program, st: Stage) -> Em<'a> {
        let sh: &Shader = if st == Stage::Vertex { &p.vs } else { &p.fs };
        Em { p, sh, st, helpers: Vec::new(), pre: Vec::new(), tmp: 0, ind: 0, copies: Vec::new(), array_ret: false }
    }

    fn helper(&mut self, key: &str, code: impl FnOnce(&mut Self) -> Result<String, String>) -> Result<(), String> {
        if self.helpers.iter().any(|h| h.0 == key) {
            return Ok(());
        }
        // Reserva el sitio antes de generar (un ayudante puede pedir otros que van antes).
        let code = code(self)?;
        if !self.helpers.iter().any(|h| h.0 == key) {
            self.helpers.push((key.to_string(), code));
        }
        Ok(())
    }

    fn fresh(&mut self) -> String {
        self.tmp += 1;
        format!("_t{}", self.tmp)
    }

    // ---- tipos y nombres ----

    fn hty(&self, t: Ty) -> Result<String, String> {
        Ok(match t.kind {
            Kind::Vec(s, n) => {
                let b = match s {
                    Scalar::Float => "float",
                    Scalar::Int => "int",
                    Scalar::Uint => "uint",
                    Scalar::Bool => "bool",
                };
                if n == 1 { b.to_string() } else { format!("{b}{n}") }
            }
            Kind::Mat(c, r) => format!("float{c}x{r}"),
            Kind::Struct(i) => self.sh.structs[i as usize].hlsl.clone(),
            Kind::Void => "void".into(),
            Kind::Sampler(_) => return Err("sampler in an unsupported position".into()),
        })
    }

    fn decl(&self, t: Ty, name: &str) -> Result<String, String> {
        let base = self.hty(t)?;
        Ok(if t.array > 0 { format!("{base} {name}[{}]", t.array) } else { format!("{base} {name}") })
    }

    fn zero_elem(&self, t: Ty) -> Result<String, String> {
        Ok(format!("(({})0)", self.hty(t.elem())?))
    }

    /// Inicializador a cero de una declaracion.
    fn zero_init(&self, t: Ty) -> Result<String, String> {
        let z = self.zero_elem(t)?;
        if t.array > 0 {
            let v: Vec<&str> = (0..t.array).map(|_| z.as_str()).collect();
            Ok(format!("{{ {} }}", v.join(", ")))
        } else {
            Ok(z)
        }
    }

    fn vname(&self, v: VarId) -> String {
        let var = self.sh.var(v);
        match var.storage {
            Storage::Builtin(b) => match b {
                Builtin::Position => "_glPosition",
                Builtin::PointSize => "_glPointSize",
                Builtin::FragCoord => "_glFragCoord",
                Builtin::FrontFacing => "_glFrontFacing",
                Builtin::FragColor => "_glFragColor",
                Builtin::FragData => "_glFragData",
                Builtin::PointCoord => "_glPointCoord",
                Builtin::DepthRange => "_glDepthRange",
                Builtin::FragDepth => "_glFragDepth",
                Builtin::VertexId => "_glVertexID",
                Builtin::InstanceId => "_glInstanceID",
            }
            .to_string(),
            _ => format!("_{}_{}", var.name, v),
        }
    }

    fn field_name(&self, sid: u32, i: u32) -> String {
        format!("_f_{}", self.sh.structs[sid as usize].fields[i as usize].0)
    }

    fn fname(&self, f: FnId) -> String {
        format!("f_{}_{}", self.sh.funcs[f as usize].name, f)
    }

    // ---- constantes ----

    fn const_str(&self, t: Ty, c: &[Cv]) -> Result<String, String> {
        let conv = |x: Cv| -> String {
            match t.scalar() {
                Some(s) => x.to(s).to_string(),
                None => x.to_string(),
            }
        };
        Ok(match t.kind {
            Kind::Vec(_, 1) => conv(c[0]),
            Kind::Vec(_, n) | Kind::Mat(_, n) if c.len() == t.comps() as usize => {
                let _ = n;
                let parts: Vec<String> = c.iter().map(|x| conv(*x)).collect();
                format!("{}({})", self.hty(t)?, parts.join(", "))
            }
            _ => return Err("constant of unsupported type".into()),
        })
    }

    // ---- uniformes ----

    fn block_root(&self, bid: u32, elem: u32) -> Result<UPath, String> {
        let (k, _) = self.p.block_of(self.st, bid, elem).ok_or("uniform block without layout")?;
        let b = &self.sh.blocks[bid as usize];
        Ok(UPath {
            ty: Ty { kind: Kind::Struct(b.struct_id), array: 0 },
            off: Off { k: 0, terms: Vec::new() },
            leaf: None,
            elem: None,
            buf: format!("_ub{k}"),
            std140: true,
            comp: 0,
            row_major: false,
        })
    }

    fn uniform_path(&mut self, e: &Expr) -> Result<Option<UPath>, String> {
        match &e.k {
            Ek::Var(v) => match self.sh.var(*v).storage {
                Storage::Uniform => {
                    let r = self.p.root(self.st, *v).ok_or("uniform without layout")?;
                    Ok(Some(UPath {
                        ty: e.ty,
                        off: Off { k: r.reg, terms: Vec::new() },
                        leaf: Some(r.leaf),
                        elem: None,
                        buf: "_u".into(),
                        std140: false,
                        comp: 0,
                        row_major: false,
                    }))
                }
                Storage::Block(bid) if e.ty.array == 0 => Ok(Some(self.block_root(bid, 0)?)),
                Storage::Block(_) => Err("arrays of uniform blocks can only be used indexed".into()),
                Storage::BlockMember(bid, m) => {
                    let mut p = self.block_root(bid, 0)?;
                    let b = &self.sh.blocks[bid as usize];
                    let offs = super::link::std140_offsets(self.sh, b.struct_id, &b.row_major);
                    p.off.k = offs[m as usize] / 16;
                    p.comp = (offs[m as usize] % 16) / 4;
                    p.row_major = b.row_major[m as usize];
                    p.ty = e.ty;
                    Ok(Some(p))
                }
                _ => Ok(None),
            },
            Ek::Index(b, ix) if matches!(b.k, Ek::Var(v) if matches!(self.sh.var(v).storage, Storage::Block(_))) => {
                let Ek::Var(v) = b.k else { unreachable!() };
                let Storage::Block(bid) = self.sh.var(v).storage else { unreachable!() };
                let k = ix.c.as_ref().ok_or("dynamic uniform block index")?[0].i().clamp(0, b.ty.array as i32 - 1) as u32;
                Ok(Some(self.block_root(bid, k)?))
            }
            Ek::Field(b, i) => {
                let Some(mut p) = self.uniform_path(b)? else { return Ok(None) };
                let Kind::Struct(sid) = p.ty.kind else { return Ok(None) };
                if p.std140 {
                    // Bloques: los miembros directos llevan su propio `row_major`.
                    let direct = matches!(b.k, Ek::Var(_) | Ek::Index(..)) && v_of(b).is_some_and(|v| matches!(self.sh.var(*v).storage, Storage::Block(_)));
                    let rows: Vec<bool> = if direct { self.block_rows(b) } else { vec![p.row_major; self.sh.structs[sid as usize].fields.len()] };
                    let offs = super::link::std140_offsets(self.sh, sid, &rows);
                    let o = p.comp * 4 + offs[*i as usize];
                    p.off.k += o / 16;
                    p.comp = (o % 16) / 4;
                    p.row_major = rows[*i as usize];
                } else {
                    let fields = &self.sh.structs[sid as usize].fields;
                    let (mut r, mut l) = (0u32, 0u32);
                    for f in &fields[..*i as usize] {
                        r += regs_of(self.sh, f.1);
                        l += leaves_of(self.sh, f.1);
                    }
                    p.off.k += r;
                    p.leaf = p.leaf.map(|x| x + l);
                }
                p.ty = e.ty;
                Ok(Some(p))
            }
            Ek::Index(b, ix) if b.ty.array > 0 || b.ty.is_matrix() => {
                let Some(mut p) = self.uniform_path(b)? else { return Ok(None) };
                // Una matriz guardada por filas no tiene sus columnas seguidas: se carga entera.
                if b.ty.is_matrix() && p.std140 && p.row_major {
                    return Ok(None);
                }
                let n = b.ty.index_bound();
                let elem = e.ty;
                let konst = ix.c.as_ref().map(|c| c[0].i().clamp(0, n as i32 - 1) as u32);
                if b.ty.is_matrix() {
                    match konst {
                        Some(k) => p.off.k += k,
                        None => {
                            let ie = self.idx(ix, n)?;
                            p.off.terms.push(ie);
                        }
                    }
                } else if elem.is_sampler() {
                    p.elem = Some(match konst {
                        Some(k) => k.to_string(),
                        None => self.idx(ix, n)?,
                    });
                } else {
                    let stride = if p.std140 { super::link::std140_stride(self.sh, elem, p.row_major) / 16 } else { regs_of(self.sh, elem) };
                    match konst {
                        Some(k) => {
                            p.off.k += k * stride;
                            if elem.is_struct() && !p.std140 {
                                p.leaf = p.leaf.map(|x| x + k * leaves_of(self.sh, elem));
                            }
                        }
                        None => {
                            let ie = self.idx(ix, n)?;
                            p.off.terms.push(format!("{ie} * {stride}"));
                            if elem.is_struct() {
                                p.leaf = None;
                            }
                        }
                    }
                }
                p.ty = elem;
                Ok(Some(p))
            }
            _ => Ok(None),
        }
    }

    fn block_rows(&self, e: &Expr) -> Vec<bool> {
        match v_of(e) {
            Some(v) => match self.sh.var(*v).storage {
                Storage::Block(bid) => self.sh.blocks[bid as usize].row_major.clone(),
                _ => Vec::new(),
            },
            None => Vec::new(),
        }
    }

    /// Carga de `buf` en el registro `o` (y la componente `comp`, en `std140`).
    fn load_from(&mut self, buf: &str, std140: bool, row_major: bool, t: Ty, o: &str, comp: u32) -> Result<String, String> {
        let sw = |n: u8, c: u32| -> String { (c..c + n as u32).map(|k| COMP[(k as usize).min(3)]).collect() };
        Ok(match t.kind {
            Kind::Vec(s, n) => {
                let r = format!("{buf}[{o}].{}", sw(n, comp));
                match s {
                    Scalar::Float => format!("asfloat({r})"),
                    Scalar::Int => format!("asint({r})"),
                    Scalar::Uint => r,
                    Scalar::Bool => format!("({r} != 0u)"),
                }
            }
            Kind::Mat(c, rr) if std140 && row_major => {
                // Filas de GL seguidas: la matriz de HLSL (traspuesta de la de GL) es su traspuesta.
                let rows: Vec<String> = (0..rr).map(|j| format!("asfloat({buf}[{o} + {j}].{})", sw(c, 0))).collect();
                format!("transpose(float{rr}x{c}({}))", rows.join(", "))
            }
            Kind::Mat(c, rr) => {
                let parts: Vec<String> = (0..c).map(|i| format!("asfloat({buf}[{o} + {i}].{})", sw(rr, 0))).collect();
                format!("float{c}x{rr}({})", parts.join(", "))
            }
            Kind::Struct(sid) => {
                let layout = if std140 { if row_major { "_r" } else { "_c" } } else { "" };
                let name = format!("_ld{}_{}{layout}", buf.trim_start_matches('_'), self.sh.structs[sid as usize].hlsl);
                let key = name.clone();
                let buf = buf.to_string();
                self.helper(&key, |me| {
                    let sd = me.sh.structs[sid as usize].clone();
                    let mut s = format!("{} {name}(int o)\n{{\n    {} r = ({})0;\n", sd.hlsl, sd.hlsl, sd.hlsl);
                    let offs = if std140 { super::link::std140_offsets(me.sh, sid, &vec![row_major; sd.fields.len()]) } else { Vec::new() };
                    let mut off = 0u32;
                    for (i, f) in sd.fields.iter().enumerate() {
                        let fname = me.field_name(sid, i as u32);
                        if me.sh.contains_sampler(f.1) {
                            return Err("structures with samplers cannot be used as values".into());
                        }
                        let (reg, comp) = if std140 { (offs[i] / 16, (offs[i] % 16) / 4) } else { (off, 0) };
                        if f.1.array > 0 {
                            let stride = if std140 { super::link::std140_stride(me.sh, f.1.elem(), row_major) / 16 } else { regs_of(me.sh, f.1.elem()) };
                            for k in 0..f.1.array {
                                let v = me.load_from(&buf, std140, row_major, f.1.elem(), &format!("o + {}", reg + k * stride), 0)?;
                                let _ = writeln!(s, "    r.{fname}[{k}] = {v};");
                            }
                        } else {
                            let v = me.load_from(&buf, std140, row_major, f.1, &format!("o + {reg}"), comp)?;
                            let _ = writeln!(s, "    r.{fname} = {v};");
                        }
                        off += regs_of(me.sh, f.1);
                    }
                    s.push_str("    return r;\n}\n");
                    Ok(s)
                })?;
                format!("{name}({o})")
            }
            _ => return Err("cannot load this uniform type".into()),
        })
    }

    fn uniform_value(&mut self, p: UPath) -> Result<String, String> {
        if p.ty.array > 0 {
            if !p.off.terms.is_empty() {
                return Err("dynamic whole-array uniform values are not supported".into());
            }
            let c = Copy { buf: p.buf.clone(), std140: p.std140, row_major: p.row_major, reg: p.off.k, ty: p.ty };
            if let Some((_, n)) = self.copies.iter().find(|x| x.0 == c) {
                return Ok(n.clone());
            }
            let name = format!("_uc{}", self.copies.len());
            self.copies.push((c, name.clone()));
            return Ok(name);
        }
        if p.ty.is_sampler() {
            return Err("samplers can only be used as function arguments".into());
        }
        let o = p.off.render();
        self.load_from(&p.buf.clone(), p.std140, p.row_major, p.ty, &o, p.comp)
    }

    /// Indice acotado a `[0, n)`.
    fn idx(&mut self, ix: &Expr, n: u32) -> Result<String, String> {
        if let Some(c) = &ix.c {
            return Ok(c[0].i().clamp(0, n as i32 - 1).to_string());
        }
        let e = self.expr(ix)?;
        Ok(format!("clamp(int({e}), 0, {})", n - 1))
    }

    /// Nombres de textura y estado de muestreo de una expresion de muestreador.
    fn res_names(&mut self, e: &Expr) -> Result<(String, String), String> {
        if let Some(p) = self.uniform_path(e)? {
            let leaf = p.leaf.ok_or("dynamic sampler path")?;
            let u = &self.p.uniforms[leaf as usize];
            let _slot = if self.st == Stage::Vertex { u.slot_vs } else { u.slot_fs };
            let (t, s) = (format!("_tx{leaf}"), format!("_sm{leaf}"));
            return Ok(match (u.is_array, p.elem) {
                (true, Some(i)) => (format!("{t}[{i}]"), format!("{s}[{i}]")),
                (true, None) => (t, s),
                (false, _) => (t, s),
            });
        }
        match &e.k {
            Ek::Var(v) => {
                let n = self.vname(*v);
                Ok((format!("{n}_t"), format!("{n}_s")))
            }
            Ek::Index(b, ix) => {
                let (t, s) = self.res_names(b)?;
                let i = self.idx(ix, b.ty.index_bound())?;
                Ok((format!("{t}[{i}]"), format!("{s}[{i}]")))
            }
            _ => Err("unsupported sampler expression".into()),
        }
    }

    // ---- expresiones ----

    fn expr(&mut self, e: &Expr) -> Result<String, String> {
        if let Some(c) = &e.c
            && e.ty.array == 0
            && matches!(e.ty.kind, Kind::Vec(..) | Kind::Mat(..))
            && !side_effects(e)
        {
            return self.const_str(e.ty, c);
        }
        match &e.k {
            Ek::Const => self.const_str(e.ty, e.c.as_deref().ok_or("constant without value")?),
            Ek::Var(v) => {
                if matches!(self.sh.var(*v).storage, Storage::Uniform | Storage::Block(_) | Storage::BlockMember(..)) {
                    let p = self.uniform_path(e)?.ok_or("uniform")?;
                    return self.uniform_value(p);
                }
                Ok(self.vname(*v))
            }
            Ek::Unary(op, x) => {
                let s = self.expr(x)?;
                Ok(match op {
                    Un::Neg => format!("(-{s})"),
                    Un::Plus => s,
                    Un::Not => format!("(!{s})"),
                    Un::BitNot => format!("(~{s})"),
                    Un::PreInc => format!("(++{s})"),
                    Un::PreDec => format!("(--{s})"),
                    Un::PostInc => format!("({s}++)"),
                    Un::PostDec => format!("({s}--)"),
                })
            }
            Ek::Binary(op, a, b) => self.binary(*op, a, b, e.ty),
            Ek::Assign(op, l, r) => self.assign(*op, l, r),
            Ek::Cond(c, a, b) => {
                if side_effects(a) || side_effects(b) || e.ty.is_struct() || e.ty.array > 0 || e.ty.kind == Kind::Void {
                    let cs = self.expr(c)?;
                    let t = self.fresh();
                    if e.ty.kind != Kind::Void {
                        let d = self.decl(e.ty, &t)?;
                        let z = self.zero_init(e.ty)?;
                        self.pre.push(format!("{d} = {z};"));
                    }
                    let (pa, va) = self.sub_expr(a)?;
                    let (pb, vb) = self.sub_expr(b)?;
                    let set = |v: &str| if e.ty.kind == Kind::Void { format!("{v};") } else { format!("{t} = {v};") };
                    self.pre.push(format!("if ({cs}) {{ {pa}{} }} else {{ {pb}{} }}", set(&va), set(&vb)));
                    return Ok(if e.ty.kind == Kind::Void { "0".into() } else { t });
                }
                let (cs, as_, bs) = (self.expr(c)?, self.expr(a)?, self.expr(b)?);
                Ok(format!("({cs} ? {as_} : {bs})"))
            }
            Ek::Index(b, ix) => {
                if (b.ty.array > 0 || b.ty.is_matrix())
                    && let Some(p) = self.uniform_path(e)?
                {
                    return self.uniform_value(p);
                }
                let bs = self.expr(b)?;
                let i = self.idx(ix, b.ty.index_bound())?;
                Ok(format!("{bs}[{i}]"))
            }
            Ek::Field(b, i) => {
                if let Some(p) = self.uniform_path(e)? {
                    return self.uniform_value(p);
                }
                let Kind::Struct(sid) = b.ty.kind else { return Err("field of non-struct".into()) };
                let bs = self.expr(b)?;
                Ok(format!("{bs}.{}", self.field_name(sid, *i)))
            }
            Ek::Swizzle(b, comps) => {
                let bs = self.expr(b)?;
                let sw: String = comps.iter().map(|c| COMP[*c as usize]).collect();
                Ok(format!("{bs}.{sw}"))
            }
            Ek::Call(f, args) => {
                let params = self.sh.funcs[*f as usize].params.clone();
                let mut parts = Vec::new();
                for (pv, a) in params.iter().zip(args) {
                    if self.sh.var(*pv).ty.is_sampler() {
                        let (t, s) = self.res_names(a)?;
                        parts.push(t);
                        parts.push(s);
                    } else {
                        parts.push(self.expr(a)?);
                    }
                }
                let ret = self.sh.funcs[*f as usize].ret;
                if ret.array > 0 {
                    let t = self.fresh();
                    let d = self.decl(ret, &t)?;
                    let z = self.zero_init(ret)?;
                    parts.push(t.clone());
                    self.pre.push(format!("{d} = {z};"));
                    self.pre.push(format!("{}({});", self.fname(*f), parts.join(", ")));
                    return Ok(t);
                }
                Ok(format!("{}({})", self.fname(*f), parts.join(", ")))
            }
            Ek::Builtin(name, args) => self.builtin(name, args, e.ty),
            Ek::Ctor(args) => self.ctor(e.ty, args),
        }
    }

    /// Expresion evaluada en una rama: devuelve (sentencias previas, valor).
    fn sub_expr(&mut self, e: &Expr) -> Result<(String, String), String> {
        let saved = std::mem::take(&mut self.pre);
        let v = self.expr(e)?;
        let inner = std::mem::replace(&mut self.pre, saved);
        Ok((inner.join(" ") + if inner.is_empty() { "" } else { " " }, v))
    }

    fn binary(&mut self, op: Bin, a: &Expr, b: &Expr, ty: Ty) -> Result<String, String> {
        if matches!(op, Bin::And | Bin::Or) && side_effects(b) {
            let as_ = self.expr(a)?;
            let t = self.fresh();
            self.pre.push(format!("bool {t} = {as_};"));
            let (pb, vb) = self.sub_expr(b)?;
            let cond = if op == Bin::And { t.clone() } else { format!("!{t}") };
            self.pre.push(format!("if ({cond}) {{ {pb}{t} = {vb}; }}"));
            return Ok(t);
        }
        let (x, y) = (self.expr(a)?, self.expr(b)?);
        Ok(match op {
            Bin::Comma => format!("({x}, {y})"),
            Bin::And => format!("({x} && {y})"),
            Bin::Or => format!("({x} || {y})"),
            Bin::Xor => format!("({x} != {y})"),
            Bin::Eq | Bin::Ne => {
                let eq = self.equal(a.ty, &x, &y)?;
                if op == Bin::Eq { eq } else { format!("(!{eq})") }
            }
            Bin::Mul if a.ty.is_matrix() && b.ty.is_matrix() => format!("mul({y}, {x})"),
            Bin::Mul if a.ty.is_matrix() && b.ty.is_vector() => format!("mul({y}, {x})"),
            Bin::Mul if a.ty.is_vector() && b.ty.is_matrix() => format!("mul({y}, {x})"),
            Bin::Div if ty.scalar() == Some(Scalar::Int) || ty.scalar() == Some(Scalar::Uint) => {
                // Division entera por cero: resultado definido (GL no lo define; D3D da todo unos).
                format!("({x} / {y})")
            }
            _ => {
                let o = match op {
                    Bin::Add => "+",
                    Bin::Sub => "-",
                    Bin::Mul => "*",
                    Bin::Div => "/",
                    Bin::Mod => "%",
                    Bin::Lt => "<",
                    Bin::Gt => ">",
                    Bin::Le => "<=",
                    Bin::Ge => ">=",
                    Bin::BitAnd => "&",
                    Bin::BitOr => "|",
                    Bin::BitXor => "^",
                    Bin::Shl => "<<",
                    Bin::Shr => ">>",
                    _ => unreachable!(),
                };
                format!("({x} {o} {y})")
            }
        })
    }

    fn equal(&mut self, t: Ty, x: &str, y: &str) -> Result<String, String> {
        if t.array > 0 {
            let n = t.array;
            let name = format!("_eqa{}", self.helpers.len());
            let d1 = self.decl(t, "a")?;
            let d2 = self.decl(t, "b")?;
            let inner = self.equal(t.elem(), "a[i]", "b[i]")?;
            let code = format!("bool {name}({d1}, {d2})\n{{\n    for (int i = 0; i < {n}; ++i) {{ if (!{inner}) return false; }}\n    return true;\n}}\n");
            self.helpers.push((name.clone(), code));
            return Ok(format!("{name}({x}, {y})"));
        }
        match t.kind {
            Kind::Vec(_, 1) => Ok(format!("({x} == {y})")),
            Kind::Vec(..) | Kind::Mat(..) => Ok(format!("all({x} == {y})")),
            Kind::Struct(sid) => {
                let h = self.sh.structs[sid as usize].hlsl.clone();
                let name = format!("_eq_{h}");
                let key = name.clone();
                self.helper(&key, |me| {
                    let fields = me.sh.structs[sid as usize].fields.clone();
                    let mut parts = Vec::new();
                    for (i, f) in fields.iter().enumerate() {
                        let fname = me.field_name(sid, i as u32);
                        parts.push(me.equal(f.1, &format!("a.{fname}"), &format!("b.{fname}"))?);
                    }
                    Ok(format!("bool {name}({h} a, {h} b)\n{{\n    return {};\n}}\n", parts.join(" && ")))
                })?;
                Ok(format!("{name}({x}, {y})"))
            }
            _ => Err("cannot compare this type".into()),
        }
    }

    fn assign(&mut self, op: Option<Bin>, l: &Expr, r: &Expr) -> Result<String, String> {
        let ls = self.expr(l)?;
        let rs = self.expr(r)?;
        match op {
            None => Ok(format!("({ls} = {rs})")),
            Some(Bin::Mul) if r.ty.is_matrix() && (l.ty.is_matrix() || l.ty.is_vector()) => {
                let lt = self.hty(l.ty)?;
                let rt = self.hty(r.ty)?;
                let name = format!("_mulset_{lt}_{rt}");
                let key = name.clone();
                self.helper(&key, |_| Ok(format!("{lt} {name}(inout {lt} a, {rt} b)\n{{\n    a = mul(b, a);\n    return a;\n}}\n")))?;
                Ok(format!("{name}({ls}, {rs})"))
            }
            Some(b) => {
                let o = match b {
                    Bin::Add => "+=",
                    Bin::Sub => "-=",
                    Bin::Mul => "*=",
                    Bin::Div => "/=",
                    Bin::Mod => "%=",
                    Bin::BitAnd => "&=",
                    Bin::BitOr => "|=",
                    Bin::BitXor => "^=",
                    Bin::Shl => "<<=",
                    Bin::Shr => ">>=",
                    _ => return Err("bad compound assignment".into()),
                };
                Ok(format!("({ls} {o} {rs})"))
            }
        }
    }

    fn ctor(&mut self, ty: Ty, args: &[Expr]) -> Result<String, String> {
        let vals: Vec<String> = args.iter().map(|a| self.expr(a)).collect::<Result<_, _>>()?;
        if ty.array > 0 {
            // Matrices de elementos (3.00): ayudante que rellena y devuelve por `out`.
            let t = self.fresh();
            let d = self.decl(ty, &t)?;
            self.pre.push(format!("{d} = {{ {} }};", vals.join(", ")));
            return Ok(t);
        }
        if let Kind::Struct(sid) = ty.kind {
            let h = self.sh.structs[sid as usize].hlsl.clone();
            let name = format!("_mk_{h}");
            let key = name.clone();
            self.helper(&key, |me| {
                let fields = me.sh.structs[sid as usize].fields.clone();
                let mut ps = Vec::new();
                let mut body = format!("    {h} r;\n");
                for (i, f) in fields.iter().enumerate() {
                    ps.push(me.decl(f.1, &format!("a{i}"))?);
                    let _ = writeln!(body, "    r.{} = a{i};", me.field_name(sid, i as u32));
                }
                Ok(format!("{h} {name}({})\n{{\n{body}    return r;\n}}\n", ps.join(", ")))
            })?;
            return Ok(format!("{name}({})", vals.join(", ")));
        }
        let target = ty.scalar().ok_or("bad constructor")?;
        let ts = self.hty(ty)?;
        let one = args.len() == 1;
        if one && args[0].ty.is_scalar() {
            if let Kind::Mat(c, r) = ty.kind {
                let name = format!("_diag{c}x{r}");
                let key = name.clone();
                self.helper(&key, |_| {
                    let comps: Vec<String> = (0..c).flat_map(|i| (0..r).map(move |j| if i == j { "s".to_string() } else { "0.0".to_string() })).collect();
                    Ok(format!("float{c}x{r} {name}(float s)\n{{\n    return float{c}x{r}({});\n}}\n", comps.join(", ")))
                })?;
                return Ok(format!("{name}((float)({}))", vals[0]));
            }
            return Ok(format!("(({ts})({}))", vals[0]));
        }
        if ty.is_scalar() {
            let a = &args[0];
            let v = &vals[0];
            let first = match a.ty.kind {
                Kind::Vec(_, 1) => v.clone(),
                Kind::Vec(..) => format!("{v}.x"),
                Kind::Mat(..) => format!("{v}[0][0]"),
                _ => return Err("bad constructor argument".into()),
            };
            return Ok(format!("(({ts})({first}))"));
        }
        // Vector exacto con argumentos del mismo tipo de escalar: constructor de HLSL.
        if ty.is_vector()
            && args.iter().all(|a| (a.ty.is_scalar() || a.ty.is_vector()) && a.ty.scalar() == Some(target))
            && args.iter().map(|a| a.ty.comps()).sum::<u32>() == ty.comps()
        {
            return Ok(format!("{ts}({})", vals.join(", ")));
        }
        // Ayudante general: recibe cada argumento una vez y lista las componentes.
        let need = ty.comps() as usize;
        let mut sig = ts.clone();
        let mut params = Vec::new();
        let mut comps: Vec<String> = Vec::new();
        let from_matrix = one && args[0].ty.is_matrix() && ty.is_matrix();
        for (i, a) in args.iter().enumerate() {
            let at = self.hty(a.ty)?;
            let _ = write!(sig, "_{at}");
            params.push(format!("{at} a{i}"));
            match a.ty.kind {
                Kind::Vec(_, 1) => comps.push(format!("a{i}")),
                Kind::Vec(_, n) => comps.extend((0..n).map(|k| format!("a{i}.{}", COMP[k as usize]))),
                Kind::Mat(c, r) if !from_matrix => comps.extend((0..c).flat_map(|ci| (0..r).map(move |ri| format!("a{i}[{ci}][{ri}]")))),
                Kind::Mat(..) => {}
                _ => return Err("bad constructor argument".into()),
            }
        }
        if from_matrix {
            let (Kind::Mat(sc, sr), Kind::Mat(dc, dr)) = (args[0].ty.kind, ty.kind) else { unreachable!() };
            comps = (0..dc)
                .flat_map(|i| (0..dr).map(move |j| (i, j)))
                .map(|(i, j)| {
                    if i < sc && j < sr {
                        format!("a0[{i}][{j}]")
                    } else if i == j {
                        "1.0".into()
                    } else {
                        "0.0".into()
                    }
                })
                .collect();
        }
        comps.truncate(need);
        let elem = match target {
            Scalar::Float => "float",
            Scalar::Int => "int",
            Scalar::Uint => "uint",
            Scalar::Bool => "bool",
        };
        let conv: Vec<String> = comps.iter().map(|c| format!("({elem})({c})")).collect();
        let name = format!("_ctor_{sig}");
        let key = name.clone();
        self.helper(&key, |_| Ok(format!("{ts} {name}({})\n{{\n    return {ts}({});\n}}\n", params.join(", "), conv.join(", "))))?;
        Ok(format!("{name}({})", vals.join(", ")))
    }

    fn builtin(&mut self, name: &str, args: &[Expr], ty: Ty) -> Result<String, String> {
        if super::builtins::is_texture(name) {
            return self.texture(name, args);
        }
        let v: Vec<String> = args.iter().map(|a| self.expr(a)).collect::<Result<_, _>>()?;
        let ts = self.hty(ty)?;
        let a = |i: usize| v[i].as_str();
        Ok(match name {
            "atan" if v.len() == 2 => format!("atan2({}, {})", a(0), a(1)),
            "inversesqrt" => format!("rsqrt({})", a(0)),
            "fract" => format!("frac({})", a(0)),
            "dFdx" => format!("ddx({})", a(0)),
            "dFdy" => format!("ddy({})", a(0)),
            "mix" if args[2].ty.scalar() == Some(Scalar::Bool) => format!("({} ? {} : {})", a(2), a(1), a(0)),
            "mix" => format!("lerp({}, {}, {})", a(0), a(1), a(2)),
            "sign" => format!("(({ts})sign({}))", a(0)),
            "mod" => {
                let xt = self.hty(args[0].ty)?;
                let key = format!("_mod_{xt}");
                let k2 = key.clone();
                self.helper(&key, |_| Ok(format!("{xt} {k2}({xt} x, {xt} y)\n{{\n    return x - y * floor(x / y);\n}}\n")))?;
                format!("{key}({}, (({xt})({})))", a(0), a(1))
            }
            "min" | "max" | "clamp" | "step" | "smoothstep" => {
                // Escalares repetidos a vector de forma explicita.
                let parts: Vec<String> =
                    args.iter().zip(&v).map(|(x, s)| if x.ty.is_scalar() && !ty.is_scalar() { format!("(({ts})({s}))") } else { s.clone() }).collect();
                format!("{name}({})", parts.join(", "))
            }
            "matrixCompMult" => format!("({} * {})", a(0), a(1)),
            "lessThan" => format!("({} < {})", a(0), a(1)),
            "lessThanEqual" => format!("({} <= {})", a(0), a(1)),
            "greaterThan" => format!("({} > {})", a(0), a(1)),
            "greaterThanEqual" => format!("({} >= {})", a(0), a(1)),
            "equal" => format!("({} == {})", a(0), a(1)),
            "notEqual" => format!("({} != {})", a(0), a(1)),
            "not" => format!("(!{})", a(0)),
            "floatBitsToInt" => format!("asint({})", a(0)),
            "floatBitsToUint" => format!("asuint({})", a(0)),
            "intBitsToFloat" | "uintBitsToFloat" => format!("asfloat({})", a(0)),
            "roundEven" => format!("(round({0}) - ((frac({0}) == 0.5 || frac({0}) == -0.5) ? (round({0}) % 2.0) : 0.0))", a(0)),
            "asinh" => format!("log({0} + sqrt({0} * {0} + 1.0))", a(0)),
            "acosh" => format!("log({0} + sqrt({0} * {0} - 1.0))", a(0)),
            "atanh" => format!("(0.5 * log((1.0 + {0}) / (1.0 - {0})))", a(0)),
            "packHalf2x16" => format!("(f32tof16({0}.x) | (f32tof16({0}.y) << 16))", a(0)),
            "unpackHalf2x16" => format!("float2(f16tof32({0} & 0xffffu), f16tof32({0} >> 16))", a(0)),
            "packUnorm2x16" => format!("(uint(round(saturate({0}.x) * 65535.0)) | (uint(round(saturate({0}.y) * 65535.0)) << 16))", a(0)),
            "unpackUnorm2x16" => format!("(float2({0} & 0xffffu, {0} >> 16) / 65535.0)", a(0)),
            "packSnorm2x16" => {
                format!("((uint(int(round(clamp({0}.x, -1.0, 1.0) * 32767.0))) & 0xffffu) | (uint(int(round(clamp({0}.y, -1.0, 1.0) * 32767.0))) << 16))", a(0))
            }
            "unpackSnorm2x16" => format!("clamp(float2(int({0} << 16) >> 16, int({0}) >> 16) / 32767.0, -1.0, 1.0)", a(0)),
            "outerProduct" => {
                let (Kind::Vec(_, c), Kind::Vec(_, r)) = (args[0].ty.kind, args[1].ty.kind) else { return Err("outerProduct".into()) };
                // GLSL: c * r^T (r columnas de c filas). HLSL guarda la traspuesta: fila j = c * r[j].
                let rows: Vec<String> = (0..r).map(|j| format!("{} * {}.{}", a(0), a(1), COMP[j as usize])).collect();
                let _ = c;
                format!("{ts}({})", rows.join(", "))
            }
            "inverse" => {
                let Kind::Mat(n, _) = ty.kind else { return Err("inverse".into()) };
                let key = format!("_inverse{n}");
                let k2 = key.clone();
                self.helper(&key, |_| Ok(inverse_helper(&k2, n)))?;
                format!("{key}({})", a(0))
            }
            "modf" => format!("modf({}, {})", a(0), a(1)),
            "radians" | "degrees" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sinh" | "cosh" | "tanh" | "pow" | "exp" | "log" | "exp2" | "log2"
            | "sqrt" | "abs" | "floor" | "ceil" | "trunc" | "round" | "normalize" | "length" | "distance" | "dot" | "cross" | "faceforward" | "reflect"
            | "refract" | "any" | "all" | "isnan" | "isinf" | "transpose" | "determinant" | "fwidth" => format!("{name}({})", v.join(", ")),
            _ => return Err(format!("built-in function '{name}' is not supported")),
        })
    }

    fn texture(&mut self, name: &str, args: &[Expr]) -> Result<String, String> {
        let Kind::Sampler(st) = args[0].ty.kind else { return Err("texture without sampler".into()) };
        let (t, s) = self.res_names(&args[0])?;
        let v: Vec<String> = args[1..].iter().map(|a| self.expr(a)).collect::<Result<_, _>>()?;
        let frag = self.st == Stage::Fragment;
        let base = match name {
            "texture2D" | "textureCube" => "texture",
            "texture2DProj" => "textureProj",
            "texture2DLod" | "texture2DLodEXT" | "textureCubeLod" | "textureCubeLodEXT" => "textureLod",
            "texture2DProjLod" | "texture2DProjLodEXT" => "textureProjLod",
            "texture2DGradEXT" | "textureCubeGradEXT" => "textureGrad",
            "texture2DProjGradEXT" => "textureProjGrad",
            n => n,
        };
        let (tt, _) = res_types(st);
        let key = tt.replace(['<', '>'], "_");
        let dims = match st.dim {
            Dim::D2 | Dim::Cube => 2,
            Dim::D3 | Dim::D2Array => 3,
        };
        if base == "textureSize" {
            let name = format!("_tsize_{key}");
            let k2 = name.clone();
            let (decl, ret) = match st.dim {
                Dim::Cube if st.scalar != Scalar::Float => ("uint w, h, d, n; t.GetDimensions(uint(lod), w, h, d, n);", "int2(w, h)"),
                Dim::D2 | Dim::Cube => ("uint w, h, n; t.GetDimensions(uint(lod), w, h, n);", "int2(w, h)"),
                Dim::D3 => ("uint w, h, d, n; t.GetDimensions(uint(lod), w, h, d, n);", "int3(w, h, d)"),
                Dim::D2Array => ("uint w, h, d, n; t.GetDimensions(uint(lod), w, h, d, n);", "int3(w, h, d)"),
            };
            self.helper(&name, |_| Ok(format!("int{dims} {k2}({tt} t, int lod)\n{{\n    {decl}\n    return {ret};\n}}\n")))?;
            return Ok(format!("{name}({t}, {})", v[0]));
        }
        if base == "texelFetch" || base == "texelFetchOffset" {
            let off = if base == "texelFetchOffset" { format!(", {}", v[2]) } else { String::new() };
            return Ok(format!("{t}.Load(int{}({}, {}){off})", dims + 1, v[0], v[1]));
        }
        let proj = base.contains("Proj");
        let lod = base.contains("Lod");
        let grad = base.contains("Grad");
        let has_off = base.contains("Offset");
        // Argumentos tras las coordenadas: lod | (dx, dy) ; luego desplazamiento ; luego sesgo.
        let mut rest = v[1..].iter();
        let lodv = if lod { rest.next().cloned() } else { None };
        let gradv = if grad { Some((rest.next().cloned().unwrap_or_default(), rest.next().cloned().unwrap_or_default())) } else { None };
        let offv = if has_off { rest.next().map(|o| format!(", {o}")) } else { None }.unwrap_or_default();
        let bias = rest.next().cloned();
        // Coordenadas (proyectadas si hace falta) y referencia de comparacion.
        let ct = args[1].ty;
        let n = ct.vec_size();
        let c = v[0].clone();
        let tmp = self.fresh();
        let ctype = self.hty(ct)?;
        self.pre.push(format!("{ctype} {tmp} = {c};"));
        let (loc, reference) = if proj {
            let w = format!("{tmp}.{}", COMP[n as usize - 1]);
            match (st.dim, st.shadow) {
                (Dim::D2, false) => (format!("({tmp}.xy / {w})"), None),
                (Dim::D2, true) => (format!("({tmp}.xy / {w})"), Some(format!("({tmp}.z / {w})"))),
                _ => (format!("({tmp}.xyz / {w})"), None),
            }
        } else if st.shadow {
            match st.dim {
                Dim::D2 => (format!("{tmp}.xy"), Some(format!("{tmp}.z"))),
                _ => (format!("{tmp}.xyz"), Some(format!("{tmp}.w"))),
            }
        } else if st.dim == Dim::D2Array {
            (format!("float3({tmp}.xy, floor({tmp}.z + 0.5))"), None)
        } else {
            (tmp.clone(), None)
        };
        // Texturas enteras: sin filtrado, se lee el texel que cae en la coordenada.
        if st.scalar != Scalar::Float {
            let lv = lodv.clone().unwrap_or_else(|| "0".into());
            let name = format!("_tfetch_{key}");
            let k2 = name.clone();
            let cty = if dims == 2 && st.dim != Dim::Cube { "float2" } else { "float3" };
            let body = match st.dim {
                Dim::D2 => {
                    "uint w, h, n; t.GetDimensions(uint(L), w, h, n); int2 p = clamp(int2(floor(c * float2(w, h))), int2(0, 0), int2(w, h) - 1); return t.Load(int3(p, L));"
                }
                Dim::D3 => {
                    "uint w, h, d, n; t.GetDimensions(uint(L), w, h, d, n); int3 p = clamp(int3(floor(c * float3(w, h, d))), int3(0, 0, 0), int3(w, h, d) - 1); return t.Load(int4(p, L));"
                }
                Dim::D2Array => {
                    "uint w, h, d, n; t.GetDimensions(uint(L), w, h, d, n); int2 p = clamp(int2(floor(c.xy * float2(w, h))), int2(0, 0), int2(w, h) - 1); return t.Load(int4(p, clamp(int(c.z), 0, int(d) - 1), L));"
                }
                // Cubo entero (visto como matriz de 6 caras): cara y coordenadas segun el eje mayor,
                // como en la tabla de GL ES 3.0 (8.13).
                Dim::Cube => {
                    "float3 a = abs(c); int f; float2 uv; float m; \
                     if (a.x >= a.y && a.x >= a.z) { m = a.x; f = c.x >= 0.0 ? 0 : 1; uv = c.x >= 0.0 ? float2(-c.z, -c.y) : float2(c.z, -c.y); } \
                     else if (a.y >= a.z) { m = a.y; f = c.y >= 0.0 ? 2 : 3; uv = c.y >= 0.0 ? float2(c.x, c.z) : float2(c.x, -c.z); } \
                     else { m = a.z; f = c.z >= 0.0 ? 4 : 5; uv = c.z >= 0.0 ? float2(c.x, -c.y) : float2(-c.x, -c.y); } \
                     uv = uv / (2.0 * max(m, 1e-20)) + 0.5; \
                     uint w, h, d, n; t.GetDimensions(uint(L), w, h, d, n); int2 p = clamp(int2(floor(uv * float2(w, h))), int2(0, 0), int2(w, h) - 1); return t.Load(int4(p, f, L));"
                }
            };
            let ret = if st.scalar == Scalar::Int { "int4" } else { "uint4" };
            // Nivel como en GL con vecino mas cercano (8.14.3): 0 hasta 0.5 y despues el redondeo,
            // sin pasar del ultimo nivel de la vista.
            let levels =
                if st.dim == Dim::D2 { "uint a0, b0, nl; t.GetDimensions(0, a0, b0, nl);" } else { "uint a0, b0, c0, nl; t.GetDimensions(0, a0, b0, c0, nl);" };
            let pick = format!("{levels} int L = lod <= 0.5 ? 0 : int(ceil(lod + 0.5)) - 1; L = clamp(L, 0, int(nl) - 1);");
            self.helper(&name, |_| Ok(format!("{ret} {k2}({tt} t, {cty} c, float lod)\n{{\n    {pick}\n    {body}\n}}\n")))?;
            return Ok(format!("{name}({t}, {loc}, float({lv}))"));
        }
        Ok(match (reference, lodv, gradv) {
            (Some(r), l, g) => {
                if frag && l.is_none() && g.is_none() {
                    format!("{t}.SampleCmp({s}, {loc}, {r}{offv})")
                } else {
                    format!("{t}.SampleCmpLevelZero({s}, {loc}, {r}{offv})")
                }
            }
            (None, Some(l), _) => format!("{t}.SampleLevel({s}, {loc}, {l}{offv})"),
            (None, None, Some((dx, dy))) => format!("{t}.SampleGrad({s}, {loc}, {dx}, {dy}{offv})"),
            (None, None, None) => match bias {
                Some(b) if frag => format!("{t}.SampleBias({s}, {loc}, {b}{offv})"),
                _ if frag => format!("{t}.Sample({s}, {loc}{offv})"),
                _ => format!("{t}.SampleLevel({s}, {loc}, 0.0{offv})"),
            },
        })
    }

    // ---- sentencias ----

    fn line(&self, out: &mut String, s: &str) {
        out.push_str(&indent(self.ind));
        out.push_str(s);
        out.push('\n');
    }

    fn flush_pre(&mut self, out: &mut String) {
        for p in std::mem::take(&mut self.pre) {
            self.line(out, &p);
        }
    }

    fn stmt(&mut self, s: &Stmt, out: &mut String) -> Result<(), String> {
        match s {
            Stmt::Empty => {}
            Stmt::Decl(list) => {
                for (v, init) in list {
                    let var = self.sh.var(*v).clone();
                    let name = self.vname(*v);
                    let d = self.decl(var.ty, &name)?;
                    let val = match init {
                        Some(e) => self.expr(e)?,
                        None => self.zero_init(var.ty)?,
                    };
                    self.flush_pre(out);
                    let q = if var.storage == Storage::Const { "const " } else { "" };
                    self.line(out, &format!("{q}{d} = {val};"));
                }
            }
            Stmt::Expr(e) => {
                if !side_effects(e) {
                    return Ok(());
                }
                let v = self.expr(e)?;
                self.flush_pre(out);
                self.line(out, &format!("{v};"));
            }
            Stmt::Block(list) => {
                self.line(out, "{");
                self.ind += 1;
                for s in list {
                    self.stmt(s, out)?;
                }
                self.ind -= 1;
                self.line(out, "}");
            }
            Stmt::If(c, a, b) => {
                let cs = self.expr(c)?;
                self.flush_pre(out);
                self.line(out, &format!("if ({cs})"));
                self.sub(a, out)?;
                if let Some(b) = b {
                    self.line(out, "else");
                    self.sub(b, out)?;
                }
            }
            Stmt::For { init, cond, cond_decl, step, body, .. } => {
                self.line(out, "{");
                self.ind += 1;
                if let Some(i) = init {
                    self.stmt(i, out)?;
                }
                let (cpre, cs) = self.loop_cond(cond.as_ref(), cond_decl.as_ref())?;
                let saved = std::mem::take(&mut self.pre);
                let ss = match step {
                    Some(e) => self.expr(e)?,
                    None => String::new(),
                };
                let spre = std::mem::replace(&mut self.pre, saved);
                if !spre.is_empty() {
                    return Err("loop steps with short-circuit side effects are not supported".into());
                }
                // Sin atributo, el compilador desenrolla si hace falta (escrituras en componentes
                // con indice variable, derivadas); las matrices de muestreadores lo exigen.
                if indexes_samplers(body) {
                    self.line(out, "[unroll]");
                }
                if cpre.is_empty() {
                    self.line(out, &format!("for (; {cs}; {ss})"));
                    self.sub(body, out)?;
                } else {
                    self.line(out, &format!("for (; ; {ss})"));
                    self.loop_body(&cpre, &cs, body, out)?;
                }
                self.ind -= 1;
                self.line(out, "}");
            }
            Stmt::While { cond, cond_decl, body } => {
                let (cpre, cs) = self.loop_cond(Some(cond), cond_decl.as_ref())?;
                if cpre.is_empty() {
                    self.line(out, &format!("while ({cs})"));
                    self.sub(body, out)?;
                } else {
                    self.line(out, "while (true)");
                    self.loop_body(&cpre, &cs, body, out)?;
                }
            }
            Stmt::DoWhile(body, cond) => {
                self.line(out, "do");
                self.sub(body, out)?;
                let cs = self.expr(cond)?;
                if !self.pre.is_empty() {
                    return Err("complex loop conditions are not supported yet".into());
                }
                self.line(out, &format!("while ({cs});"));
            }
            Stmt::Switch(e, body) => {
                let es = self.expr(e)?;
                self.flush_pre(out);
                // Grupos: etiquetas seguidas y sus sentencias.
                let mut groups: Vec<(Vec<Option<i64>>, Vec<&Stmt>)> = Vec::new();
                for st in body {
                    match st {
                        Stmt::Case(v) => {
                            if groups.last().is_none_or(|g| !g.1.is_empty()) {
                                groups.push((Vec::new(), Vec::new()));
                            }
                            groups.last_mut().expect("grupo").0.push(*v);
                        }
                        st => {
                            if let Some(g) = groups.last_mut() {
                                g.1.push(st);
                            }
                        }
                    }
                }
                let ends = |v: &[&Stmt]| matches!(v.last(), Some(Stmt::Break | Stmt::Return(_) | Stmt::Continue | Stmt::Discard));
                self.line(out, &format!("switch ({es})"));
                self.line(out, "{");
                self.ind += 1;
                for i in 0..groups.len() {
                    for l in &groups[i].0 {
                        match l {
                            Some(v) => self.line(out, &format!("case {v}:")),
                            None => self.line(out, "default:"),
                        }
                    }
                    // HLSL no admite caer al caso siguiente: se copian sus sentencias.
                    self.line(out, "{");
                    self.ind += 1;
                    let mut j = i;
                    loop {
                        for st in &groups[j].1 {
                            self.stmt(st, out)?;
                        }
                        if ends(&groups[j].1) {
                            break;
                        }
                        j += 1;
                        if j == groups.len() {
                            self.line(out, "break;");
                            break;
                        }
                    }
                    self.ind -= 1;
                    self.line(out, "}");
                }
                self.ind -= 1;
                self.line(out, "}");
            }
            Stmt::Case(_) => {}
            Stmt::Break => self.line(out, "break;"),
            Stmt::Continue => self.line(out, "continue;"),
            Stmt::Discard => self.line(out, "discard;"),
            Stmt::Return(None) => self.line(out, "return;"),
            Stmt::Return(Some(e)) => {
                let v = self.expr(e)?;
                self.flush_pre(out);
                if self.array_ret {
                    self.line(out, &format!("_ret = {v};"));
                    self.line(out, "return;");
                } else {
                    self.line(out, &format!("return {v};"));
                }
            }
        }
        Ok(())
    }

    /// Condicion de un bucle: sentencias previas (con la declaracion de `cond_decl`) y valor.
    fn loop_cond(&mut self, cond: Option<&Expr>, decl: Option<&(VarId, Expr)>) -> Result<(Vec<String>, String), String> {
        let saved = std::mem::take(&mut self.pre);
        let r = match (cond, decl) {
            (_, Some((v, init))) => {
                let val = self.expr(init)?;
                let name = self.vname(*v);
                self.pre.push(format!("bool {name} = {val};"));
                Ok(name)
            }
            (Some(c), None) => self.expr(c),
            (None, None) => Ok("true".into()),
        };
        let pre = std::mem::replace(&mut self.pre, saved);
        Ok((pre, r?))
    }

    /// Cuerpo de un bucle cuya condicion necesita sentencias: se evalua al principio de cada
    /// vuelta y sale con `break`.
    fn loop_body(&mut self, pre: &[String], cs: &str, body: &Stmt, out: &mut String) -> Result<(), String> {
        self.line(out, "{");
        self.ind += 1;
        for p in pre {
            self.line(out, p);
        }
        self.line(out, &format!("if (!({cs})) break;"));
        self.sub(body, out)?;
        self.ind -= 1;
        self.line(out, "}");
        Ok(())
    }

    fn sub(&mut self, s: &Stmt, out: &mut String) -> Result<(), String> {
        if matches!(s, Stmt::Block(_)) {
            return self.stmt(s, out);
        }
        self.line(out, "{");
        self.ind += 1;
        self.stmt(s, out)?;
        self.ind -= 1;
        self.line(out, "}");
        Ok(())
    }

    // ---- funciones y programa ----

    fn signature(&self, f: FnId) -> Result<String, String> {
        let fd = &self.sh.funcs[f as usize];
        let mut ps = Vec::new();
        for p in &fd.params {
            let v = self.sh.var(*p);
            let n = self.vname(*p);
            if let Kind::Sampler(st) = v.ty.kind {
                let (tt, ss) = res_types(st);
                let arr = if v.ty.array > 0 { format!("[{}]", v.ty.array) } else { String::new() };
                ps.push(format!("{tt} {n}_t{arr}"));
                ps.push(format!("{ss} {n}_s{arr}"));
                continue;
            }
            if self.sh.contains_sampler(v.ty) {
                return Err("structures with samplers cannot be function parameters".into());
            }
            let q = match v.storage {
                Storage::ParamOut => "out ",
                Storage::ParamInOut => "inout ",
                _ => "",
            };
            ps.push(format!("{q}{}", self.decl(v.ty, &n)?));
        }
        // HLSL no devuelve matrices de elementos: van en un parametro `out` al final.
        let ret = if fd.ret.array > 0 {
            ps.push(format!("out {}", self.decl(fd.ret, "_ret")?));
            "void".to_string()
        } else {
            self.hty(fd.ret)?
        };
        Ok(format!("{ret} {}({})", self.fname(f), ps.join(", ")))
    }

    fn function(&mut self, f: FnId, out: &mut String) -> Result<(), String> {
        let sig = self.signature(f)?;
        let fd = self.sh.funcs[f as usize].clone();
        out.push_str(&sig);
        out.push_str("\n{\n");
        self.ind = 1;
        for p in &fd.params {
            let v = self.sh.var(*p).clone();
            if v.storage == Storage::ParamOut {
                let n = self.vname(*p);
                if v.ty.array > 0 {
                    let z = self.zero_elem(v.ty)?;
                    self.line(out, &format!("for (int _i = 0; _i < {}; ++_i) {n}[_i] = {z};", v.ty.array));
                } else {
                    let z = self.zero_elem(v.ty)?;
                    self.line(out, &format!("{n} = {z};"));
                }
            }
        }
        self.array_ret = fd.ret.array > 0;
        if self.array_ret {
            let z = self.zero_elem(fd.ret)?;
            self.line(out, &format!("for (int _i = 0; _i < {}; ++_i) _ret[_i] = {z};", fd.ret.array));
        }
        for s in fd.body.as_deref().unwrap_or(&[]) {
            self.stmt(s, out)?;
        }
        if fd.ret.kind != Kind::Void && fd.ret.array == 0 {
            let z = self.zero_elem(fd.ret)?;
            self.line(out, &format!("return {z};"));
        }
        self.array_ret = false;
        out.push_str("}\n\n");
        Ok(())
    }

    fn run(mut self) -> Result<String, String> {
        let sh = self.sh;
        let reach = super::link::reachable(sh);
        let mut funcs = String::new();
        // Prototipos y definiciones de lo alcanzable, en orden de fuente.
        let order: Vec<FnId> = sh.top.iter().filter_map(|t| if let Top::Func(f) = t { Some(*f) } else { None }).filter(|f| reach[*f as usize]).collect();
        for f in &order {
            let s = self.signature(*f)?;
            let _ = writeln!(funcs, "{s};");
        }
        funcs.push('\n');
        for f in &order {
            self.function(*f, &mut funcs)?;
        }
        // Globales.
        let mut globals = String::new();
        let mut late_init = String::new();
        for t in &sh.top {
            let Top::Globals(list) = t else { continue };
            for (v, init) in list {
                let var = sh.var(*v).clone();
                if !matches!(var.storage, Storage::Global | Storage::Const) {
                    continue;
                }
                let name = self.vname(*v);
                let d = self.decl(var.ty, &name)?;
                let z = self.zero_init(var.ty)?;
                match (var.storage, init) {
                    (Storage::Const, Some(e)) => {
                        let val = self.expr(e)?;
                        let _ = writeln!(globals, "static const {d} = {val};");
                    }
                    (_, Some(e)) if e.c.is_some() && var.ty.array == 0 && !var.ty.is_struct() => {
                        let val = self.expr(e)?;
                        let _ = writeln!(globals, "static {d} = {val};");
                    }
                    (_, Some(e)) => {
                        let _ = writeln!(globals, "static {d} = {z};");
                        self.ind = 1;
                        let val = self.expr(e)?;
                        let pre = std::mem::take(&mut self.pre);
                        for p in pre {
                            let _ = writeln!(late_init, "    {p}");
                        }
                        let _ = writeln!(late_init, "    {name} = {val};");
                    }
                    (_, None) => {
                        let _ = writeln!(globals, "static {d} = {z};");
                    }
                }
            }
        }
        let mut src = String::new();
        // Estructuras.
        for (i, sd) in sh.structs.iter().enumerate() {
            if sd.name.starts_with("gl_") || sh.contains_sampler(Ty { kind: Kind::Struct(i as u32), array: 0 }) {
                continue;
            }
            let _ = writeln!(src, "struct {}\n{{", sd.hlsl);
            for (k, f) in sd.fields.iter().enumerate() {
                let fname = self.field_name(i as u32, k as u32);
                let d = self.decl(f.1, &fname)?;
                let _ = writeln!(src, "    {d};");
            }
            src.push_str("};\n\n");
        }
        // Uniformes y recursos.
        let _ =
            writeln!(src, "cbuffer _U : register(b0)\n{{\n    uint4 _u[{}];\n}};\ncbuffer _D : register(b1)\n{{\n    float4 _dr;\n}};\n", self.p.regs.max(1));
        for (k, b) in self.p.blocks.iter().enumerate() {
            let slot = if self.st == Stage::Vertex { b.slot_vs } else { b.slot_fs };
            if let Some(slot) = slot {
                let _ = writeln!(src, "cbuffer _B{k} : register(b{})\n{{\n    uint4 _ub{k}[{}];\n}};", 2 + slot, b.data_size.div_ceil(16).max(1));
            }
        }
        for (i, u) in self.p.uniforms.iter().enumerate() {
            let slot = if self.st == Stage::Vertex { u.slot_vs } else { u.slot_fs };
            let (Some(slot), Kind::Sampler(st)) = (slot, u.var.ty.kind) else { continue };
            let (tt, ss) = res_types(st);
            let arr = if u.is_array { format!("[{}]", u.var.size) } else { String::new() };
            let _ = writeln!(src, "{tt} _tx{i}{arr} : register(t{slot});\n{ss} _sm{i}{arr} : register(s{slot});");
        }
        src.push('\n');
        // Variables predefinidas, atributos y varyings como globales.
        for (id, v) in sh.vars.iter().enumerate() {
            let id = id as VarId;
            match v.storage {
                Storage::Builtin(Builtin::DepthRange) => {
                    let _ = writeln!(src, "static _gl_DepthRangeParameters _glDepthRange = (_gl_DepthRangeParameters)0;");
                }
                Storage::Builtin(_) => {
                    let n = self.vname(id);
                    let d = self.decl(v.ty, &n)?;
                    let z = self.zero_init(v.ty)?;
                    let _ = writeln!(src, "static {d} = {z};");
                }
                Storage::Attribute | Storage::Varying | Storage::FragOut => {
                    let n = self.vname(id);
                    let d = self.decl(v.ty, &n)?;
                    let z = self.zero_init(v.ty)?;
                    let _ = writeln!(src, "static {d} = {z};");
                }
                _ => {}
            }
        }
        src.push_str(&globals);
        src.push('\n');
        // Copias de matrices de elementos uniformes.
        let copies = std::mem::take(&mut self.copies);
        let mut copy_init = String::new();
        for (c, name) in &copies {
            let d = self.decl(c.ty, name)?;
            let z = self.zero_init(c.ty)?;
            let _ = writeln!(src, "static {d} = {z};");
            let stride = if c.std140 { super::link::std140_stride(sh, c.ty.elem(), c.row_major) / 16 } else { regs_of(sh, c.ty.elem()) };
            for k in 0..c.ty.array {
                let v = self.load_from(&c.buf, c.std140, c.row_major, c.ty.elem(), &(c.reg + k * stride).to_string(), 0)?;
                let _ = writeln!(copy_init, "    {name}[{k}] = {v};");
            }
        }
        // Ayudantes.
        let helpers: Vec<String> = self.helpers.iter().map(|h| h.1.clone()).collect();
        // gl_DepthRange necesita su estructura antes que los ayudantes.
        let mut head = String::new();
        head.push_str("struct _gl_DepthRangeParameters\n{\n    float _f_near;\n    float _f_far;\n    float _f_diff;\n};\n\n");
        let mut full = head;
        full.push_str(&src);
        for h in helpers {
            full.push_str(&h);
            full.push('\n');
        }
        full.push_str(&funcs);
        // Entrada.
        full.push_str(&self.entry(&late_init, &copy_init)?);
        Ok(full)
    }

    fn vary_struct(&self) -> String {
        let mut s = String::from("struct _Vary\n{\n    float4 _pos : SV_Position;\n");
        for r in 0..self.p.varying_rows {
            let v = self.p.varyings.iter().find(|v| r >= v.row && r < v.row + v.rows * v.ty.array.max(1));
            let (q, t) = match v.map(|v| (v.interp, v.scalar)) {
                Some((_, Scalar::Int)) => ("nointerpolation ", "int4"),
                Some((_, Scalar::Uint)) => ("nointerpolation ", "uint4"),
                Some((Interp::Flat, _)) => ("nointerpolation ", "float4"),
                Some((Interp::Centroid, _)) => ("centroid ", "float4"),
                _ => ("", "float4"),
            };
            let _ = writeln!(s, "    {q}{t} _r{r} : TEXCOORD{r};");
        }
        // Filas que solo existen para la retroalimentacion de transformaciones.
        for (i, row) in self.p.tf_rows.iter().enumerate() {
            let r = self.p.varying_rows + i as u32;
            let t = match row.scalar {
                Scalar::Int => "int4",
                Scalar::Uint => "uint4",
                _ => "float4",
            };
            let _ = writeln!(s, "    nointerpolation {t} _r{r} : TEXCOORD{r};");
        }
        s.push_str("};\n\n");
        s
    }

    /// Filas que ocupa cada elemento de un varying: (fila, expresion de GLSL de esa fila).
    fn varying_rows(&self, v: &super::link::Varying, var: VarId) -> Vec<(u32, String, u8)> {
        let name = self.vname(var);
        let mut out = Vec::new();
        let n = v.ty.array.max(1);
        for k in 0..n {
            let base = if v.ty.array > 0 { format!("{name}[{k}]") } else { name.clone() };
            for j in 0..v.rows {
                let e = if v.ty.elem().is_matrix() { format!("{base}[{j}]") } else { base.clone() };
                out.push((v.row + k * v.rows + j, e, v.cols));
            }
        }
        out
    }

    fn entry(&mut self, late_init: &str, copy_init: &str) -> Result<String, String> {
        let sh = self.sh;
        let mut s = self.vary_struct();
        let uses_dr = sh.vars.iter().any(|v| v.storage == Storage::Builtin(Builtin::DepthRange) && v.used);
        let dr = if uses_dr { "    _glDepthRange._f_near = _dr.x;\n    _glDepthRange._f_far = _dr.y;\n    _glDepthRange._f_diff = _dr.z;\n" } else { "" };
        let main = self.fname(sh.main);
        if self.st == Stage::Vertex {
            s.push_str("struct _In\n{\n");
            for a in &self.p.attribs {
                let n = match a.var.ty.kind {
                    Kind::Mat(c, _) => c as u32,
                    _ => 1,
                };
                let base = match a.var.ty.scalar() {
                    Some(Scalar::Int) => "int4",
                    Some(Scalar::Uint) => "uint4",
                    _ => "float4",
                };
                for k in 0..n {
                    let _ = writeln!(s, "    {base} _a{} : ATTR{};", a.location + k, a.location + k);
                }
            }
            s.push_str("    uint _vid : SV_VertexID;\n    uint _iid : SV_InstanceID;\n};\n\n");
            let _ = writeln!(s, "_Vary {VS_ENTRY}(_In _i)\n{{");
            for a in &self.p.attribs {
                let n = self.vname(a.vs_var);
                let v = match a.var.ty.kind {
                    Kind::Vec(_, k) => format!("_i._a{}.{}", a.location, SW[k as usize - 1]),
                    Kind::Mat(c, r) => {
                        let rows: Vec<String> = (0..c).map(|k| format!("_i._a{}.{}", a.location + k as u32, SW[r as usize - 1])).collect();
                        format!("float{c}x{r}({})", rows.join(", "))
                    }
                    _ => return Err("bad attribute type".into()),
                };
                let _ = writeln!(s, "    {n} = {v};");
            }
            s.push_str("    _glVertexID = int(_i._vid);\n    _glInstanceID = int(_i._iid);\n");
            let _ = sh.vars.iter().any(|v| matches!(v.storage, Storage::Builtin(Builtin::VertexId)));
            s.push_str(dr);
            s.push_str(copy_init);
            s.push_str(late_init);
            let _ = writeln!(s, "    {main}();");
            s.push_str("    _Vary _o = (_Vary)0;\n");
            s.push_str("    _o._pos = float4(_glPosition.x, -_glPosition.y, (_glPosition.z + _glPosition.w) * 0.5, _glPosition.w);\n");
            for v in &self.p.varyings {
                for (row, e, cols) in self.varying_rows(v, v.vs_var) {
                    let dst: String = (v.col..v.col + cols).map(|c| COMP[c as usize]).collect();
                    let _ = writeln!(s, "    _o._r{row}.{dst} = {e};");
                }
            }
            for (i, row) in self.p.tf_rows.iter().enumerate() {
                let r = self.p.varying_rows + i as u32;
                let e = match row.src {
                    TfSrc::Position => "_glPosition".to_string(),
                    TfSrc::PointSize if sh.vars.iter().any(|v| v.storage == Storage::Builtin(Builtin::PointSize)) => "_glPointSize".to_string(),
                    TfSrc::PointSize => "1.0".to_string(),
                    TfSrc::Var { var, elem, col } => {
                        let mut e = self.vname(var);
                        if let Some(k) = elem {
                            let _ = write!(e, "[{k}]");
                        }
                        if let Some(j) = col {
                            let _ = write!(e, "[{j}]");
                        }
                        e
                    }
                };
                let dst: String = (0..row.cols).map(|c| COMP[c as usize]).collect();
                let _ = writeln!(s, "    _o._r{r}.{dst} = {e};");
            }
            s.push_str("    return _o;\n}\n");
            // gl_VertexID y gl_InstanceID solo existen en 3.00: en 1.00 se declaran sin uso.
            if sh.version == Version::Es100 {
                s = s.replace("    _glVertexID = int(_i._vid);\n    _glInstanceID = int(_i._iid);\n", "");
            }
        } else {
            let outs = self.p.color_outputs.max(1);
            let depth = sh.vars.iter().any(|v| v.storage == Storage::Builtin(Builtin::FragDepth) && v.used);
            s.push_str("struct _Out\n{\n");
            let es3_outs: Vec<(VarId, Var)> = sh.vars_with(Storage::FragOut).map(|(i, v)| (i, v.clone())).collect();
            let out_ty = |k: u32| -> &'static str {
                for (_, v) in &es3_outs {
                    let loc = v.location.unwrap_or(0);
                    if k >= loc && k < loc + v.ty.array.max(1) {
                        return match v.ty.scalar() {
                            Some(Scalar::Int) => "int4",
                            Some(Scalar::Uint) => "uint4",
                            _ => "float4",
                        };
                    }
                }
                "float4"
            };
            for k in 0..outs {
                let _ = writeln!(s, "    {} _c{k} : SV_Target{k};", out_ty(k));
            }
            if depth {
                s.push_str("    float _depth : SV_Depth;\n");
            }
            s.push_str("};\n\n");
            let _ = writeln!(s, "_Out {PS_ENTRY}(_Vary _i, bool _ff : SV_IsFrontFace)\n{{");
            s.push_str("    _glFragCoord = float4(_i._pos.xyz, 1.0 / _i._pos.w);\n    _glFrontFacing = _ff;\n    _glPointCoord = float2(0.5, 0.5);\n");
            for v in &self.p.varyings {
                for (row, e, cols) in self.varying_rows(v, v.fs_var) {
                    let src: String = (v.col..v.col + cols).map(|c| COMP[c as usize]).collect();
                    let _ = writeln!(s, "    {e} = _i._r{row}.{src};");
                }
            }
            s.push_str(dr);
            s.push_str(copy_init);
            s.push_str(late_init);
            let _ = writeln!(s, "    {main}();");
            s.push_str("    _Out _o = (_Out)0;\n");
            if sh.version == Version::Es100 {
                let data_used = sh.vars.iter().any(|v| v.storage == Storage::Builtin(Builtin::FragData) && v.used);
                for k in 0..outs {
                    if data_used {
                        let _ = writeln!(s, "    _o._c{k} = _glFragData[{k}];");
                    } else {
                        let _ = writeln!(s, "    _o._c{k} = _glFragColor;");
                    }
                }
            } else {
                for (id, v) in &es3_outs {
                    let n = self.vname(*id);
                    let loc = v.location.unwrap_or(0);
                    if v.ty.array > 0 {
                        for k in 0..v.ty.array {
                            let _ = writeln!(s, "    _o._c{} = {};", loc + k, pad4(&format!("{n}[{k}]"), v.ty.vec_size(), v.ty.scalar()));
                        }
                    } else {
                        let _ = writeln!(s, "    _o._c{loc} = {};", pad4(&n, v.ty.vec_size(), v.ty.scalar()));
                    }
                }
            }
            if depth {
                s.push_str("    _o._depth = saturate(_glFragDepth);\n");
            }
            s.push_str("    return _o;\n}\n");
        }
        Ok(s)
    }
}

/// Sufijo que completa un vector de salida a 4 componentes.
/// Valor de salida de cuatro componentes a partir de `n`.
fn pad4(v: &str, n: u8, s: Option<Scalar>) -> String {
    let t = match s {
        Some(Scalar::Int) => "int4",
        Some(Scalar::Uint) => "uint4",
        _ => "float4",
    };
    match n {
        4 => v.to_string(),
        1 => format!("{t}({v}, 0, 0, 0)"),
        2 => format!("{t}({v}, 0, 0)"),
        _ => format!("{t}({v}, 0)"),
    }
}

fn res_types(st: SamplerTy) -> (String, &'static str) {
    let s = match st.scalar {
        Scalar::Int => "int4",
        Scalar::Uint => "uint4",
        _ => "float4",
    };
    let t = match st.dim {
        Dim::D2 => "Texture2D",
        Dim::D3 => "Texture3D",
        // Los cubos enteros se leen como matriz de caras (ver `srv` en rsm-sys).
        Dim::Cube if st.scalar != Scalar::Float => "Texture2DArray",
        Dim::Cube => "TextureCube",
        Dim::D2Array => "Texture2DArray",
    };
    let ss = if st.shadow { "SamplerComparisonState" } else { "SamplerState" };
    (format!("{t}<{s}>"), ss)
}

/// El cuerpo indexa una matriz de muestreadores (el bucle se desenrolla).
fn indexes_samplers(s: &Stmt) -> bool {
    fn e(x: &Expr) -> bool {
        match &x.k {
            Ek::Index(b, i) => (b.ty.array > 0 && b.ty.is_sampler()) || e(b) || e(i),
            Ek::Unary(_, a) | Ek::Field(a, _) | Ek::Swizzle(a, _) => e(a),
            Ek::Binary(_, a, b) | Ek::Assign(_, a, b) => e(a) || e(b),
            Ek::Cond(a, b, c) => e(a) || e(b) || e(c),
            Ek::Call(_, args) | Ek::Builtin(_, args) | Ek::Ctor(args) => args.iter().any(e),
            _ => false,
        }
    }
    match s {
        Stmt::Decl(l) => l.iter().any(|(_, i)| i.as_ref().is_some_and(e)),
        Stmt::Expr(x) | Stmt::Return(Some(x)) => e(x),
        Stmt::Block(l) | Stmt::Switch(_, l) => l.iter().any(indexes_samplers),
        Stmt::If(c, a, b) => e(c) || indexes_samplers(a) || b.as_ref().is_some_and(|b| indexes_samplers(b)),
        Stmt::For { body, .. } | Stmt::While { body, .. } | Stmt::DoWhile(body, _) => indexes_samplers(body),
        _ => false,
    }
}

fn inverse_helper(name: &str, n: u8) -> String {
    match n {
        2 => format!("float2x2 {name}(float2x2 m)\n{{\n    float d = determinant(m);\n    return float2x2(m[1][1], -m[0][1], -m[1][0], m[0][0]) / d;\n}}\n"),
        3 => format!(
            "float3x3 {name}(float3x3 m)\n{{\n    float3 a = m[0], b = m[1], c = m[2];\n    float3 r0 = cross(b, c), r1 = cross(c, a), r2 = cross(a, b);\n    float d = dot(a, r0);\n    return transpose(float3x3(r0, r1, r2)) / d;\n}}\n"
        ),
        _ => format!(
            "float4x4 {name}(float4x4 m)\n{{\n    float4x4 r;\n    float a00 = m[0][0], a01 = m[0][1], a02 = m[0][2], a03 = m[0][3];\n    float a10 = m[1][0], a11 = m[1][1], a12 = m[1][2], a13 = m[1][3];\n    float a20 = m[2][0], a21 = m[2][1], a22 = m[2][2], a23 = m[2][3];\n    float a30 = m[3][0], a31 = m[3][1], a32 = m[3][2], a33 = m[3][3];\n    float b00 = a00 * a11 - a01 * a10, b01 = a00 * a12 - a02 * a10, b02 = a00 * a13 - a03 * a10;\n    float b03 = a01 * a12 - a02 * a11, b04 = a01 * a13 - a03 * a11, b05 = a02 * a13 - a03 * a12;\n    float b06 = a20 * a31 - a21 * a30, b07 = a20 * a32 - a22 * a30, b08 = a20 * a33 - a23 * a30;\n    float b09 = a21 * a32 - a22 * a31, b10 = a21 * a33 - a23 * a31, b11 = a22 * a33 - a23 * a32;\n    float d = b00 * b11 - b01 * b10 + b02 * b09 + b03 * b08 - b04 * b07 + b05 * b06;\n    r[0] = float4(a11 * b11 - a12 * b10 + a13 * b09, a02 * b10 - a01 * b11 - a03 * b09, a31 * b05 - a32 * b04 + a33 * b03, a22 * b04 - a21 * b05 - a23 * b03);\n    r[1] = float4(a12 * b08 - a10 * b11 - a13 * b07, a00 * b11 - a02 * b08 + a03 * b07, a32 * b02 - a30 * b05 - a33 * b01, a20 * b05 - a22 * b02 + a23 * b01);\n    r[2] = float4(a10 * b10 - a11 * b08 + a13 * b06, a01 * b08 - a00 * b10 - a03 * b06, a30 * b04 - a31 * b02 + a33 * b00, a21 * b02 - a20 * b04 - a23 * b00);\n    r[3] = float4(a11 * b07 - a10 * b09 - a12 * b06, a00 * b09 - a01 * b07 + a02 * b06, a31 * b01 - a30 * b03 - a32 * b00, a20 * b03 - a21 * b01 + a22 * b00);\n    return r / d;\n}}\n"
        ),
    }
}

/// Variable de una expresion que es una variable o un elemento de ella.
fn v_of(e: &Expr) -> Option<&VarId> {
    match &e.k {
        Ek::Var(v) => Some(v),
        Ek::Index(b, _) => v_of(b),
        _ => None,
    }
}
