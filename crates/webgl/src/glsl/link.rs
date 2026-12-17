//! Enlace de un programa: une los dos sombreadores, comprueba que encajan, reparte las
//! posiciones de los atributos, empaqueta los `varying` (Apendice A.7 de GLSL ES 1.00) y fija la
//! disposicion de los uniformes en registros de 16 bytes.
//!
//! Disposicion de los uniformes: cada hoja (escalar, vector o matriz, o elemento de una matriz de
//! elementos) empieza en un registro; una matriz ocupa un registro por columna. Las estructuras y
//! las matrices de elementos se aplanan en orden. Los muestreadores no ocupan registros: tienen
//! su ranura de textura en cada etapa.

use super::ir::*;
use crate::caps;
use std::rc::Rc;

/// Variable activa tal como la ve la pagina (`getActiveAttrib`, `getActiveUniform`).
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveVar {
    /// Nombre de GL (`a`, `a[0]` para matrices de elementos, `s.f`, `s[1].f`).
    pub name: String,
    /// Tipo de un elemento (nunca estructura).
    pub ty: Ty,
    /// Elementos (1 si no es matriz de elementos).
    pub size: u32,
    pub prec: Prec,
}

/// Hoja de un uniforme.
#[derive(Clone, Debug)]
pub struct Uniform {
    pub var: ActiveVar,
    /// Nombre sin el `[0]` final.
    pub base: String,
    pub is_array: bool,
    /// Primer registro (no muestreadores).
    pub reg: u32,
    /// Registros por elemento.
    pub stride: u32,
    /// Ranura de textura de cada etapa (muestreadores usados en ella).
    pub slot_vs: Option<u32>,
    pub slot_fs: Option<u32>,
}

/// Raiz de un uniforme de una etapa: variable, registro base y primera hoja.
#[derive(Clone, Debug)]
pub struct UniformRoot {
    pub stage: Stage,
    pub var: VarId,
    pub reg: u32,
    pub leaf: u32,
}

/// Lugar de un `varying` empaquetado.
#[derive(Clone, Debug)]
pub struct Varying {
    pub name: Rc<str>,
    pub ty: Ty,
    pub row: u32,
    pub col: u8,
    /// Filas por elemento y columnas.
    pub rows: u32,
    pub cols: u8,
    pub vs_var: VarId,
    pub fs_var: VarId,
}

#[derive(Clone, Debug)]
pub struct Attrib {
    pub var: ActiveVar,
    pub location: u32,
    pub vs_var: VarId,
}

/// Programa enlazado.
#[derive(Clone, Debug)]
pub struct Program {
    pub vs: Rc<Shader>,
    pub fs: Rc<Shader>,
    pub attribs: Vec<Attrib>,
    pub uniforms: Vec<Uniform>,
    pub roots: Vec<UniformRoot>,
    /// Registros de uniformes (de los dos sombreadores).
    pub regs: u32,
    pub varyings: Vec<Varying>,
    /// Filas de `varying` usadas.
    pub varying_rows: u32,
    pub vs_textures: u32,
    pub fs_textures: u32,
    /// Salidas de color del sombreador de fragmentos.
    pub color_outputs: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkError(pub String);

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn err<T>(m: impl Into<String>) -> Result<T, LinkError> {
    Err(LinkError(m.into()))
}

/// Registros que ocupa un tipo.
pub fn regs_of(sh: &Shader, t: Ty) -> u32 {
    let one = match t.kind {
        Kind::Struct(i) => sh.structs[i as usize].fields.iter().map(|f| regs_of(sh, f.1)).sum(),
        Kind::Mat(c, _) => c as u32,
        Kind::Sampler(_) | Kind::Void => 0,
        Kind::Vec(..) => 1,
    };
    one.saturating_mul(t.array.max(1))
}

/// Hojas que tiene un tipo.
pub fn leaves_of(sh: &Shader, t: Ty) -> u32 {
    match t.kind {
        Kind::Struct(i) => {
            let per: u32 = sh.structs[i as usize].fields.iter().map(|f| leaves_of(sh, f.1)).sum();
            per.saturating_mul(t.array.max(1))
        }
        _ => 1,
    }
}

/// Mismo tipo en dos sombreadores (las estructuras se comparan por nombre y campos).
fn same_type(a: &Shader, ta: Ty, b: &Shader, tb: Ty) -> bool {
    if ta.array != tb.array {
        return false;
    }
    match (ta.kind, tb.kind) {
        (Kind::Struct(x), Kind::Struct(y)) => {
            let (sx, sy) = (&a.structs[x as usize], &b.structs[y as usize]);
            sx.name == sy.name
                && sx.fields.len() == sy.fields.len()
                && sx.fields.iter().zip(&sy.fields).all(|(f, g)| f.0 == g.0 && f.2 == g.2 && same_type(a, f.1, b, g.1))
        }
        (x, y) => x == y,
    }
}

struct Leaves<'a> {
    sh: &'a Shader,
    out: Vec<Uniform>,
    reg: u32,
}

impl Leaves<'_> {
    fn walk(&mut self, t: Ty, name: String, prec: Prec) {
        match t.kind {
            Kind::Struct(i) => {
                let fields = self.sh.structs[i as usize].fields.clone();
                let n = t.array.max(1);
                for k in 0..n {
                    let base = if t.array > 0 { format!("{name}[{k}]") } else { name.clone() };
                    for f in &fields {
                        self.walk(f.1, format!("{base}.{}", f.0), f.2);
                    }
                }
            }
            _ => {
                let stride = regs_of(self.sh, t.elem());
                let size = t.array.max(1);
                let gl = if t.array > 0 { format!("{name}[0]") } else { name.clone() };
                self.out.push(Uniform {
                    var: ActiveVar { name: gl, ty: t.elem(), size, prec },
                    base: name,
                    is_array: t.array > 0,
                    reg: self.reg,
                    stride,
                    slot_vs: None,
                    slot_fs: None,
                });
                self.reg += stride * size;
            }
        }
    }
}

/// Funciones alcanzables desde `main`.
pub fn reachable(sh: &Shader) -> Vec<bool> {
    let mut seen = vec![false; sh.funcs.len()];
    let mut stack = vec![sh.main];
    while let Some(f) = stack.pop() {
        if std::mem::replace(&mut seen[f as usize], true) {
            continue;
        }
        stack.extend(sh.funcs[f as usize].calls.iter().copied());
    }
    seen
}

/// Clase de empaquetado de un `varying`: (columnas, filas por elemento).
fn pack_shape(t: Ty) -> (u8, u32) {
    match t.kind {
        Kind::Mat(c, r) => (r, c as u32),
        Kind::Vec(_, n) => (n, 1),
        _ => (4, 1),
    }
}

/// Empaqueta segun el algoritmo de GLSL ES 1.00 (A.7). Devuelve (fila, columna) de cada uno.
pub fn pack_varyings(items: &[(u8, u32)], max_rows: u32) -> Option<Vec<(u32, u8)>> {
    let rows = max_rows as usize;
    let mut used = vec![0u8; rows]; // mascara de columnas
    // Orden: 4 columnas, 3 (mat3 antes que vec3 por tamano), 2, 1; dentro, mas filas primero.
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|&i| {
        let (c, r) = items[i];
        let class = match c {
            4 => 0,
            3 => 1,
            2 => 2,
            _ => 3,
        };
        (class, std::cmp::Reverse(r))
    });
    let mut out = vec![(0u32, 0u8); items.len()];
    for i in order {
        let (cols, nrows) = items[i];
        let nrows = nrows as usize;
        let starts: &[u8] = match cols {
            4 => &[0],
            3 => &[0],
            2 => &[0, 2],
            _ => &[3, 2, 1, 0],
        };
        let mut placed = false;
        'outer: for &c in starts {
            let mask = (((1u16 << cols) - 1) << c) as u8;
            if nrows > rows {
                break;
            }
            for r0 in 0..=rows - nrows {
                if (r0..r0 + nrows).all(|r| used[r] & mask == 0) {
                    for u in used.iter_mut().skip(r0).take(nrows) {
                        *u |= mask;
                    }
                    out[i] = (r0 as u32, c);
                    placed = true;
                    break 'outer;
                }
            }
        }
        if !placed {
            return None;
        }
    }
    Some(out)
}

/// Enlaza. `bindings`: posiciones de `bindAttribLocation`.
pub fn link(vs: Rc<Shader>, fs: Rc<Shader>, bindings: &[(String, u32)]) -> Result<Program, LinkError> {
    if vs.stage != Stage::Vertex || fs.stage != Stage::Fragment {
        return err("program needs a vertex and a fragment shader");
    }
    if vs.version != fs.version {
        return err("vertex and fragment shaders must use the same shading language version");
    }
    // ---- invariancia de las variables predefinidas ----
    let inv = |sh: &Shader, b: Builtin| sh.vars.iter().any(|v| v.storage == Storage::Builtin(b) && v.invariant);
    if inv(&fs, Builtin::FragCoord) && !inv(&vs, Builtin::Position) {
        return err("gl_FragCoord can only be declared invariant if and only if gl_Position is declared invariant");
    }
    if inv(&fs, Builtin::PointCoord) && !inv(&vs, Builtin::PointSize) {
        return err("gl_PointCoord can only be declared invariant if and only if gl_PointSize is declared invariant");
    }
    // ---- varyings ----
    let mut varyings = Vec::new();
    let mut shapes = Vec::new();
    for (fid, fv) in fs.vars_with(Storage::Varying) {
        let vv = vs.vars_with(Storage::Varying).find(|(_, v)| v.name == fv.name);
        match vv {
            None if fv.used => return err(format!("Varying '{}' is not declared in the vertex shader", fv.name)),
            None => {}
            Some((vid, v)) => {
                if !same_type(&vs, v.ty, &fs, fv.ty) {
                    return err(format!("Types of varying '{}' differ between the vertex and fragment shaders", fv.name));
                }
                if v.invariant != fv.invariant && vs.version == Version::Es100 {
                    return err(format!("Invariance of varying '{}' differs between the vertex and fragment shaders", fv.name));
                }
                if vs.version == Version::Es300 && v.interp != fv.interp && (v.interp == Interp::Flat || fv.interp == Interp::Flat) {
                    return err(format!("Interpolation of varying '{}' differs", fv.name));
                }
                if fv.ty.is_struct() {
                    return err("structure varyings are not supported");
                }
                let (cols, rows) = pack_shape(fv.ty);
                let n = fv.ty.array.max(1);
                varyings.push(Varying { name: fv.name.clone(), ty: fv.ty, row: 0, col: 0, rows, cols, vs_var: vid, fs_var: fid });
                shapes.push((cols, rows * n));
            }
        }
    }
    let Some(places) = pack_varyings(&shapes, caps::MAX_VARYING_VECTORS) else { return err("Could not pack varying: too many varyings") };
    for (v, (r, c)) in varyings.iter_mut().zip(places) {
        v.row = r;
        v.col = c;
    }
    let varying_rows = varyings.iter().map(|v| v.row + v.rows * v.ty.array.max(1)).max().unwrap_or(0);
    // ---- uniformes ----
    let mut leaves = Leaves { sh: &vs, out: Vec::new(), reg: 0 };
    let mut roots = Vec::new();
    let mut names: Vec<(Rc<str>, Ty, Prec)> = Vec::new();
    for (vid, v) in vs.vars_with(Storage::Uniform) {
        let leaf = leaves.out.len() as u32;
        roots.push(UniformRoot { stage: Stage::Vertex, var: vid, reg: leaves.reg, leaf });
        leaves.walk(v.ty, v.name.to_string(), v.prec);
        names.push((v.name.clone(), v.ty, v.prec));
    }
    let vs_leaf_end = leaves.out.len();
    let vs_reg_end = leaves.reg;
    let mut fs_leaves = Leaves { sh: &fs, out: leaves.out, reg: leaves.reg };
    for (fid, fv) in fs.vars_with(Storage::Uniform) {
        if let Some(r) = roots.iter().find(|r| r.stage == Stage::Vertex && vs.vars[r.var as usize].name == fv.name).cloned() {
            let v = &vs.vars[r.var as usize];
            if !same_type(&vs, v.ty, &fs, fv.ty) {
                return err(format!("Types of uniform '{}' differ between VERTEX and FRAGMENT shaders", fv.name));
            }
            if v.prec != fv.prec && !v.ty.is_struct() && (v.used && fv.used) {
                return err(format!("Precisions of uniform '{}' differ between VERTEX and FRAGMENT shaders", fv.name));
            }
            roots.push(UniformRoot { stage: Stage::Fragment, var: fid, reg: r.reg, leaf: r.leaf });
            continue;
        }
        let leaf = fs_leaves.out.len() as u32;
        roots.push(UniformRoot { stage: Stage::Fragment, var: fid, reg: fs_leaves.reg, leaf });
        fs_leaves.walk(fv.ty, fv.name.to_string(), fv.prec);
    }
    let mut uniforms = fs_leaves.out;
    let regs = fs_leaves.reg;
    let _ = (vs_leaf_end, vs_reg_end);
    // Uso por etapa y limites.
    let mut vs_regs = 0u32;
    let mut fs_regs = 0u32;
    let mut slots = [0u32; 2];
    for r in &roots {
        let sh = if r.stage == Stage::Vertex { &vs } else { &fs };
        let v = &sh.vars[r.var as usize];
        if !v.used {
            continue;
        }
        let n = regs_of(sh, v.ty);
        if r.stage == Stage::Vertex {
            vs_regs += n;
        } else {
            fs_regs += n;
        }
        let k = (r.stage == Stage::Fragment) as usize;
        for leaf in &mut uniforms[r.leaf as usize..(r.leaf + leaves_of(sh, v.ty)) as usize] {
            if leaf.var.ty.is_sampler() {
                let s = if k == 0 { &mut leaf.slot_vs } else { &mut leaf.slot_fs };
                *s = Some(slots[k]);
                slots[k] += leaf.var.size;
            }
        }
    }
    if vs_regs > caps::MAX_VERTEX_UNIFORM_VECTORS {
        return err("Vertex shader uniforms exceed MAX_VERTEX_UNIFORM_VECTORS");
    }
    if fs_regs > caps::MAX_FRAGMENT_UNIFORM_VECTORS {
        return err("Fragment shader uniforms exceed MAX_FRAGMENT_UNIFORM_VECTORS");
    }
    if regs > 4096 {
        return err("too many uniforms");
    }
    if slots[0] > caps::MAX_VERTEX_TEXTURE_IMAGE_UNITS
        || slots[1] > caps::MAX_TEXTURE_IMAGE_UNITS
        || slots[0] + slots[1] > caps::MAX_COMBINED_TEXTURE_IMAGE_UNITS
    {
        return err("too many samplers");
    }
    // ---- atributos ----
    let mut attribs: Vec<Attrib> = Vec::new();
    let mut taken = [false; caps::MAX_VERTEX_ATTRIBS as usize];
    let active: Vec<(VarId, &Var)> = vs.vars_with(Storage::Attribute).filter(|(_, v)| v.used).collect();
    let span = |t: Ty| match t.kind {
        Kind::Mat(c, _) => c as u32,
        _ => 1,
    };
    let mut pending = Vec::new();
    for (id, v) in &active {
        let fixed = v.location.or_else(|| bindings.iter().find(|b| *b.0 == *v.name).map(|b| b.1));
        match fixed {
            Some(loc) => {
                let n = span(v.ty);
                if loc + n > caps::MAX_VERTEX_ATTRIBS {
                    return err(format!("attribute '{}' location out of range", v.name));
                }
                for l in loc..loc + n {
                    if std::mem::replace(&mut taken[l as usize], true) {
                        return err(format!("Attribute '{}' aliases another attribute", v.name));
                    }
                }
                attribs.push(Attrib { var: ActiveVar { name: v.name.to_string(), ty: v.ty, size: 1, prec: v.prec }, location: loc, vs_var: *id });
            }
            None => pending.push((*id, *v)),
        }
    }
    for (id, v) in pending {
        let n = span(v.ty);
        let Some(loc) = (0..=caps::MAX_VERTEX_ATTRIBS.saturating_sub(n)).find(|&l| (l..l + n).all(|k| !taken[k as usize])) else {
            return err("Too many attributes (exceeds MAX_VERTEX_ATTRIBS)");
        };
        for k in loc..loc + n {
            taken[k as usize] = true;
        }
        attribs.push(Attrib { var: ActiveVar { name: v.name.to_string(), ty: v.ty, size: 1, prec: v.prec }, location: loc, vs_var: id });
    }
    // ---- salidas ----
    let color_outputs = if fs.version == Version::Es300 {
        fs.vars_with(Storage::FragOut).map(|(_, v)| v.location.unwrap_or(0) + v.ty.array.max(1)).max().unwrap_or(0)
    } else {
        let data = fs.vars.iter().find(|v| v.storage == Storage::Builtin(Builtin::FragData));
        match data {
            Some(d) if d.used && fs.extensions.iter().any(|e| e == "GL_EXT_draw_buffers") => d.ty.array,
            _ => 1,
        }
    };
    let _ = names;
    Ok(Program { vs, fs, attribs, uniforms, roots, regs, varyings, varying_rows, vs_textures: slots[0], fs_textures: slots[1], color_outputs })
}

impl Program {
    /// `getUniformLocation`: hoja y elemento.
    pub fn uniform_location(&self, name: &str) -> Option<(u32, u32)> {
        if name.is_empty() || name.len() > 1024 {
            return None;
        }
        for (i, u) in self.uniforms.iter().enumerate() {
            if u.var.name == name || u.base == name {
                return Some((i as u32, 0));
            }
            if u.is_array
                && let Some(rest) = name.strip_prefix(u.base.as_str())
                && let Some(ix) = rest.strip_prefix('[').and_then(|r| r.strip_suffix(']'))
                && !ix.is_empty()
                && ix.bytes().all(|b| b.is_ascii_digit())
                && !(ix.len() > 1 && ix.starts_with('0'))
            {
                let k: u64 = ix.parse().ok()?;
                if k < u.var.size as u64 {
                    return Some((i as u32, k as u32));
                }
            }
        }
        None
    }

    /// Uniformes activos (usados por alguna etapa).
    pub fn active_uniforms(&self) -> Vec<&Uniform> {
        let mut used = vec![false; self.uniforms.len()];
        for r in &self.roots {
            let sh = if r.stage == Stage::Vertex { &self.vs } else { &self.fs };
            let v = &sh.vars[r.var as usize];
            if v.used {
                for u in used.iter_mut().skip(r.leaf as usize).take(leaves_of(sh, v.ty) as usize) {
                    *u = true;
                }
            }
        }
        self.uniforms.iter().zip(used).filter(|(_, u)| *u).map(|(u, _)| u).collect()
    }

    pub fn attrib_location(&self, name: &str) -> Option<u32> {
        self.attribs.iter().find(|a| a.var.name == name).map(|a| a.location)
    }

    pub fn root(&self, stage: Stage, var: VarId) -> Option<&UniformRoot> {
        self.roots.iter().find(|r| r.stage == stage && r.var == var)
    }
}
