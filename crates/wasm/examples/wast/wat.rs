//! Del formato de texto (WAT) al binario. Herramienta de pruebas: basta con cubrir lo que usa la suite
//! oficial (`test/core`), incluidas las abreviaturas (importaciones y exportaciones en linea, tipos
//! implicitos, tablas con `elem`, memorias con `data`, instrucciones plegadas).

use crate::instr::{FuncCtx, encode_body, encode_expr};
use crate::sexp::Sexp;
use std::collections::HashMap;

pub type R<T> = Result<T, String>;

/// Cuerpo pendiente de una funcion: instrucciones, tipo y nombres de parametros.
type Body = (Vec<Sexp>, u32, Vec<Option<String>>);

pub fn leb_u(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

pub fn leb_s(out: &mut Vec<u8>, mut v: i64) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        let done = (v == 0 && b & 0x40 == 0) || (v == -1 && b & 0x40 != 0);
        if done {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

pub fn name(out: &mut Vec<u8>, s: &[u8]) {
    leb_u(out, s.len() as u64);
    out.extend_from_slice(s);
}

/// Espacio de nombres de un tipo de indice.
#[derive(Default)]
pub struct Space {
    pub names: HashMap<String, u32>,
    pub count: u32,
}

impl Space {
    pub fn add(&mut self, id: Option<&str>) -> R<u32> {
        let i = self.count;
        if let Some(id) = id
            && self.names.insert(id.to_string(), i).is_some()
        {
            return Err(format!("identificador duplicado {id}"));
        }
        self.count += 1;
        Ok(i)
    }

    pub fn resolve(&self, s: &Sexp) -> R<u32> {
        let a = s.atom().ok_or("se esperaba un indice")?;
        if a.starts_with('$') {
            return self.names.get(a).copied().ok_or_else(|| format!("identificador desconocido {a}"));
        }
        crate::nums::parse_u32(a).ok_or_else(|| format!("indice no valido {a}"))
    }
}

/// Tipo de funcion del texto, para buscar o crear tipos implicitos.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct FuncSig {
    pub params: Vec<Vec<u8>>,
    pub results: Vec<Vec<u8>>,
}

/// Definicion de tipo ya codificada (para buscar coincidencias de tipos implicitos).
pub struct TypeDef {
    pub bytes: Vec<u8>,
    /// Firma si es una funcion final, sin supertipos y sola en su grupo.
    pub plain_func: Option<FuncSig>,
    pub fields: HashMap<String, u32>,
    pub func_params: usize,
}

#[derive(Default)]
pub struct Module {
    pub types: Space,
    pub funcs: Space,
    pub tables: Space,
    pub mems: Space,
    pub globals: Space,
    pub tags: Space,
    pub elems: Space,
    pub datas: Space,
    /// Grupos de tipos codificados (cada uno es una entrada de la seccion de tipos).
    pub type_groups: Vec<Vec<u8>>,
    pub type_defs: Vec<TypeDef>,
    pub imports: Vec<Vec<u8>>,
    pub func_decls: Vec<u32>,
    pub tables_sec: Vec<Vec<u8>>,
    pub mems_sec: Vec<Vec<u8>>,
    pub tags_sec: Vec<Vec<u8>>,
    pub globals_sec: Vec<Vec<u8>>,
    pub exports: Vec<Vec<u8>>,
    pub start: Option<u32>,
    pub elems_sec: Vec<Vec<u8>>,
    pub datas_sec: Vec<Vec<u8>>,
    pub code: Vec<Vec<u8>>,
    /// Memorias de 64 bits y tablas de 64 bits (para los tipos de los desplazamientos).
    pub mem64: Vec<bool>,
    pub table64: Vec<bool>,
}

fn id_of(items: &[Sexp], i: &mut usize) -> Option<String> {
    if items.get(*i).is_some_and(|s| s.is_id()) {
        *i += 1;
        return items[*i - 1].atom().map(|s| s.to_string());
    }
    None
}

impl Module {
    // ---------- tipos ----------

    pub fn heap_type(&self, s: &Sexp, out: &mut Vec<u8>) -> R<()> {
        let a = s.atom().ok_or("tipo de monton esperado")?;
        let b = match a {
            "func" => 0x70,
            "extern" => 0x6f,
            "any" => 0x6e,
            "eq" => 0x6d,
            "i31" => 0x6c,
            "struct" => 0x6b,
            "array" => 0x6a,
            "exn" => 0x69,
            "none" => 0x71,
            "noextern" => 0x72,
            "nofunc" => 0x73,
            "noexn" => 0x74,
            _ => {
                let t = self.types.resolve(s)?;
                leb_s(out, t as i64);
                return Ok(());
            }
        };
        out.push(b);
        Ok(())
    }

    /// Tipo de referencia: `funcref`... o `(ref null? ht)`.
    pub fn ref_type(&self, s: &Sexp, out: &mut Vec<u8>) -> R<()> {
        if let Some(a) = s.atom() {
            let b = match a {
                "funcref" => 0x70,
                "externref" => 0x6f,
                "anyref" => 0x6e,
                "eqref" => 0x6d,
                "i31ref" => 0x6c,
                "structref" => 0x6b,
                "arrayref" => 0x6a,
                "exnref" => 0x69,
                "nullref" => 0x71,
                "nullexternref" => 0x72,
                "nullfuncref" => 0x73,
                "nullexnref" => 0x74,
                _ => return Err(format!("tipo de referencia desconocido {a}")),
            };
            out.push(b);
            return Ok(());
        }
        let l = s.list().ok_or("tipo esperado")?;
        if l.first().and_then(|x| x.atom()) != Some("ref") {
            return Err("tipo de referencia esperado".into());
        }
        match l.len() {
            2 => {
                out.push(0x64);
                self.heap_type(&l[1], out)
            }
            3 if l[1].atom() == Some("null") => {
                out.push(0x63);
                self.heap_type(&l[2], out)
            }
            _ => Err("tipo de referencia mal formado".into()),
        }
    }

    pub fn is_ref_type(s: &Sexp) -> bool {
        match s {
            Sexp::Atom(a, _) => a.ends_with("ref"),
            Sexp::List(..) => s.is_list("ref"),
            _ => false,
        }
    }

    pub fn val_type(&self, s: &Sexp, out: &mut Vec<u8>) -> R<()> {
        match s.atom() {
            Some("i32") => out.push(0x7f),
            Some("i64") => out.push(0x7e),
            Some("f32") => out.push(0x7d),
            Some("f64") => out.push(0x7c),
            Some("v128") => out.push(0x7b),
            _ => self.ref_type(s, out)?,
        }
        Ok(())
    }

    pub fn val_type_bytes(&self, s: &Sexp) -> R<Vec<u8>> {
        let mut v = Vec::new();
        self.val_type(s, &mut v)?;
        Ok(v)
    }

    fn storage_type(&self, s: &Sexp, out: &mut Vec<u8>) -> R<()> {
        match s.atom() {
            Some("i8") => out.push(0x78),
            Some("i16") => out.push(0x77),
            _ => self.val_type(s, out)?,
        }
        Ok(())
    }

    fn field_type(&self, s: &Sexp, out: &mut Vec<u8>) -> R<()> {
        if s.is_list("mut") {
            let l = s.list().unwrap_or(&[]);
            self.storage_type(l.get(1).ok_or("mut vacio")?, out)?;
            out.push(1);
        } else {
            self.storage_type(s, out)?;
            out.push(0);
        }
        Ok(())
    }

    /// Lee `(param ...)*` y `(result ...)*` desde `i`; devuelve la firma y los nombres de parametros.
    pub fn params_results(&self, items: &[Sexp], i: &mut usize) -> R<(FuncSig, Vec<Option<String>>)> {
        let mut sig = FuncSig::default();
        let mut names = Vec::new();
        while let Some(s) = items.get(*i) {
            if s.is_list("param") {
                let l = s.list().unwrap_or(&[]);
                if l.len() == 3 && l[1].is_id() {
                    sig.params.push(self.val_type_bytes(&l[2])?);
                    names.push(l[1].atom().map(|s| s.to_string()));
                } else {
                    for t in &l[1..] {
                        sig.params.push(self.val_type_bytes(t)?);
                        names.push(None);
                    }
                }
            } else if s.is_list("result") {
                let l = s.list().unwrap_or(&[]);
                for t in &l[1..] {
                    sig.results.push(self.val_type_bytes(t)?);
                }
            } else {
                break;
            }
            *i += 1;
        }
        // Un `param` despues de un `result` es un error de sintaxis; la suite lo prueba con `module quote`.
        Ok((sig, names))
    }

    fn func_sig_bytes(sig: &FuncSig) -> Vec<u8> {
        let mut b = vec![0x60];
        leb_u(&mut b, sig.params.len() as u64);
        sig.params.iter().for_each(|p| b.extend_from_slice(p));
        leb_u(&mut b, sig.results.len() as u64);
        sig.results.iter().for_each(|p| b.extend_from_slice(p));
        b
    }

    /// Busca un tipo de funcion igual (final, sin supertipos, solo en su grupo) o lo anade al final.
    pub fn find_or_add_type(&mut self, sig: &FuncSig) -> u32 {
        if let Some(i) = self.type_defs.iter().position(|t| t.plain_func.as_ref() == Some(sig)) {
            return i as u32;
        }
        let b = Self::func_sig_bytes(sig);
        let i = self.types.count;
        self.types.count += 1;
        self.type_groups.push(b.clone());
        self.type_defs.push(TypeDef { bytes: b, plain_func: Some(sig.clone()), fields: HashMap::new(), func_params: sig.params.len() });
        i
    }

    /// Uso de tipo: `(type $t)? (param ...)* (result ...)*`. Devuelve el indice y los nombres de parametros.
    pub fn type_use(&mut self, items: &[Sexp], i: &mut usize) -> R<(u32, Vec<Option<String>>)> {
        let explicit = if items.get(*i).is_some_and(|s| s.is_list("type")) {
            let l = items[*i].list().unwrap_or(&[]);
            *i += 1;
            Some(self.types.resolve(l.get(1).ok_or("type vacio")?)?)
        } else {
            None
        };
        let (sig, names) = self.params_results(items, i)?;
        match explicit {
            Some(t) => {
                let n = self.type_defs.get(t as usize).map_or(0, |d| d.func_params);
                let names = if names.is_empty() { vec![None; n] } else { names };
                Ok((t, names))
            }
            None => Ok((self.find_or_add_type(&sig), names)),
        }
    }

    fn sub_type(&self, s: &Sexp, out: &mut Vec<u8>, fields: &mut HashMap<String, u32>) -> R<(Option<FuncSig>, bool, usize)> {
        let l = s.list().ok_or("definicion de tipo esperada")?;
        let head = l.first().and_then(|a| a.atom()).ok_or("definicion de tipo esperada")?;
        match head {
            "sub" => {
                let mut i = 1;
                let fin = l.get(1).and_then(|a| a.atom()) == Some("final");
                if fin {
                    i += 1;
                }
                let mut sups = Vec::new();
                while i < l.len() && l[i].atom().is_some() {
                    sups.push(self.types.resolve(&l[i])?);
                    i += 1;
                }
                out.push(if fin { 0x4f } else { 0x50 });
                leb_u(out, sups.len() as u64);
                sups.iter().for_each(|s| leb_u(out, *s as u64));
                let (_, f, n) = self.sub_type(l.get(i).ok_or("tipo compuesto esperado")?, out, fields)?;
                Ok((None, f, n))
            }
            "func" => {
                let mut i = 1;
                let (sig, _) = self.params_results(l, &mut i)?;
                out.extend(Self::func_sig_bytes(&sig));
                let n = sig.params.len();
                Ok((Some(sig), true, n))
            }
            "struct" => {
                let mut fts = Vec::new();
                for f in &l[1..] {
                    let fl = f.list().ok_or("campo esperado")?;
                    if fl.len() == 3 && fl[1].is_id() {
                        fields.insert(fl[1].atom().unwrap_or_default().to_string(), fts.len() as u32);
                        fts.push(&fl[2]);
                    } else {
                        fts.extend(&fl[1..]);
                    }
                }
                out.push(0x5f);
                leb_u(out, fts.len() as u64);
                for f in fts {
                    self.field_type(f, out)?;
                }
                Ok((None, false, 0))
            }
            "array" => {
                out.push(0x5e);
                self.field_type(l.get(1).ok_or("array vacio")?, out)?;
                Ok((None, false, 0))
            }
            _ => Err(format!("tipo desconocido {head}")),
        }
    }

    /// `(type $id? def)`: devuelve la codificacion y la definicion.
    fn type_def(&self, s: &Sexp) -> R<TypeDef> {
        let l = s.list().unwrap_or(&[]);
        let mut i = 1;
        if l.get(1).is_some_and(|x| x.is_id()) {
            i += 1;
        }
        let mut b = Vec::new();
        let mut fields = HashMap::new();
        let (sig, _, n) = self.sub_type(l.get(i).ok_or("tipo vacio")?, &mut b, &mut fields)?;
        Ok(TypeDef { bytes: b, plain_func: sig, fields, func_params: n })
    }

    // ---------- modulo ----------

    pub fn build(fields: &[Sexp]) -> R<Vec<u8>> {
        let mut m = Module::default();
        // 1. Nombres de tipos (incluidos los de grupos recursivos, que pueden referirse hacia delante).
        for f in fields {
            if f.is_list("type") {
                let l = f.list().unwrap_or(&[]);
                m.types.add(l.get(1).filter(|x| x.is_id()).and_then(|x| x.atom()))?;
            } else if f.is_list("rec") {
                for t in &f.list().unwrap_or(&[])[1..] {
                    let l = t.list().unwrap_or(&[]);
                    m.types.add(l.get(1).filter(|x| x.is_id()).and_then(|x| x.atom()))?;
                }
            }
        }
        let explicit = m.types.count;
        // 2. Definiciones de tipos.
        for f in fields {
            if f.is_list("type") {
                let d = m.type_def(f)?;
                m.type_groups.push(d.bytes.clone());
                m.type_defs.push(d);
            } else if f.is_list("rec") {
                let ts = &f.list().unwrap_or(&[])[1..];
                let mut g = vec![0x4e];
                leb_u(&mut g, ts.len() as u64);
                for t in ts {
                    let mut d = m.type_def(t)?;
                    g.extend_from_slice(&d.bytes);
                    d.plain_func = None;
                    m.type_defs.push(d);
                }
                m.type_groups.push(g);
            }
        }
        debug_assert_eq!(m.type_defs.len() as u32, explicit);
        // 3. Nombres e indices del resto (importaciones primero en cada espacio, en orden de texto).
        let mut field_idx = Vec::with_capacity(fields.len());
        for f in fields {
            let l = f.list().ok_or("campo de modulo esperado")?;
            let head = l.first().and_then(|a| a.atom()).ok_or("campo de modulo esperado")?;
            let id = l.get(1).filter(|x| x.is_id()).and_then(|x| x.atom());
            let mut idx = 0;
            match head {
                "func" => {
                    idx = m.funcs.add(id)?;
                }
                "table" => {
                    idx = m.tables.add(id)?;
                    let i64 = l.iter().skip(1).take_while(|x| !x.is_list("elem")).any(|x| x.atom() == Some("i64"));
                    m.table64.push(i64);
                    if l.iter().any(|x| x.is_list("elem")) {
                        m.elems.add(None)?;
                    }
                }
                "memory" => {
                    idx = m.mems.add(id)?;
                    m.mem64.push(l.iter().any(|x| x.atom() == Some("i64")));
                    if l.iter().any(|x| x.is_list("data")) {
                        m.datas.add(None)?;
                    }
                }
                "global" => {
                    idx = m.globals.add(id)?;
                }
                "tag" => {
                    idx = m.tags.add(id)?;
                }
                "elem" => {
                    m.elems.add(id)?;
                }
                "data" => {
                    m.datas.add(id)?;
                }
                "import" => {
                    let d = l.get(3).ok_or("importacion incompleta")?;
                    let dl = d.list().ok_or("importacion incompleta")?;
                    let did = dl.get(1).filter(|x| x.is_id()).and_then(|x| x.atom());
                    match d.head() {
                        Some("func") => m.funcs.add(did)?,
                        Some("table") => {
                            m.table64.push(dl.iter().any(|x| x.atom() == Some("i64")));
                            m.tables.add(did)?
                        }
                        Some("memory") => {
                            m.mem64.push(dl.iter().any(|x| x.atom() == Some("i64")));
                            m.mems.add(did)?
                        }
                        Some("global") => m.globals.add(did)?,
                        Some("tag") => m.tags.add(did)?,
                        _ => return Err("importacion desconocida".into()),
                    };
                }
                _ => {}
            }
            field_idx.push(idx);
        }
        // 4. Codificacion, en orden de texto.
        let mut bodies: Vec<Body> = Vec::new();
        for (f, &idx) in fields.iter().zip(&field_idx) {
            let l = f.list().unwrap_or(&[]);
            let head = l.first().and_then(|a| a.atom()).unwrap_or("");
            match head {
                "type" | "rec" => {}
                "import" => m.import(l)?,
                "func" => {
                    if let Some(b) = m.func(l, idx)? {
                        bodies.push(b);
                    }
                }
                "table" => m.table(l, idx)?,
                "memory" => m.memory(l, idx)?,
                "global" => m.global(l, idx)?,
                "tag" => m.tag(l, idx)?,
                "export" => m.export(l)?,
                "start" => m.start = Some(m.funcs.resolve(l.get(1).ok_or("start vacio")?)?),
                "elem" => m.elem(l)?,
                "data" => m.data(l)?,
                _ => return Err(format!("campo de modulo desconocido {head}")),
            }
        }
        for (body, ty, pnames) in bodies {
            let b = m.func_body(&body, ty, pnames)?;
            m.code.push(b);
        }
        Ok(m.emit())
    }

    fn inline_exports(&mut self, l: &[Sexp], i: &mut usize, kind: u8, idx: u32) -> R<()> {
        while l.get(*i).is_some_and(|x| x.is_list("export")) {
            let el = l[*i].list().unwrap_or(&[]);
            let mut b = Vec::new();
            name(&mut b, el.get(1).and_then(|x| x.string()).ok_or("nombre de exportacion esperado")?);
            b.push(kind);
            leb_u(&mut b, idx as u64);
            self.exports.push(b);
            *i += 1;
        }
        Ok(())
    }

    fn inline_import(l: &[Sexp], i: &mut usize) -> R<Option<(Vec<u8>, Vec<u8>)>> {
        if l.get(*i).is_some_and(|x| x.is_list("import")) {
            let il = l[*i].list().unwrap_or(&[]);
            *i += 1;
            let a = il.get(1).and_then(|x| x.string()).ok_or("modulo de importacion esperado")?.to_vec();
            let b = il.get(2).and_then(|x| x.string()).ok_or("nombre de importacion esperado")?.to_vec();
            return Ok(Some((a, b)));
        }
        Ok(None)
    }

    fn push_import(&mut self, module: &[u8], field: &[u8], desc: Vec<u8>) {
        let mut b = Vec::new();
        name(&mut b, module);
        name(&mut b, field);
        b.extend(desc);
        self.imports.push(b);
    }

    fn limits(&self, l: &[Sexp], i: &mut usize, flags_extra: u8) -> R<Vec<u8>> {
        let parse = |s: &Sexp| -> R<u64> {
            let a = s.atom().ok_or("limite esperado")?;
            crate::nums::parse_u64(a).ok_or_else(|| format!("limite no valido {a}"))
        };
        let min = parse(l.get(*i).ok_or("limite esperado")?)?;
        *i += 1;
        let max = match l.get(*i) {
            Some(s) if s.atom().is_some_and(|a| a.as_bytes()[0].is_ascii_digit()) => {
                *i += 1;
                Some(parse(s)?)
            }
            _ => None,
        };
        let mut b = vec![flags_extra | max.is_some() as u8];
        leb_u(&mut b, min);
        if let Some(m) = max {
            leb_u(&mut b, m);
        }
        Ok(b)
    }

    fn table_type(&self, l: &[Sexp], i: &mut usize) -> R<Vec<u8>> {
        let mut extra = 0;
        if l.get(*i).and_then(|x| x.atom()) == Some("i64") {
            extra = 4;
            *i += 1;
        } else if l.get(*i).and_then(|x| x.atom()) == Some("i32") {
            *i += 1;
        }
        let lim = self.limits(l, i, extra)?;
        let mut b = Vec::new();
        self.ref_type(l.get(*i).ok_or("tipo de tabla esperado")?, &mut b)?;
        *i += 1;
        b.extend(lim);
        Ok(b)
    }

    fn memory_type(&self, l: &[Sexp], i: &mut usize) -> R<Vec<u8>> {
        let mut extra = 0;
        if l.get(*i).and_then(|x| x.atom()) == Some("i64") {
            extra = 4;
            *i += 1;
        } else if l.get(*i).and_then(|x| x.atom()) == Some("i32") {
            *i += 1;
        }
        let mut b = self.limits(l, i, extra)?;
        if l.get(*i).and_then(|x| x.atom()) == Some("shared") {
            b[0] |= 2;
            *i += 1;
        }
        Ok(b)
    }

    fn global_type(&self, s: &Sexp) -> R<Vec<u8>> {
        let mut b = Vec::new();
        if s.is_list("mut") {
            self.val_type(s.list().and_then(|l| l.get(1)).ok_or("mut vacio")?, &mut b)?;
            b.push(1);
        } else {
            self.val_type(s, &mut b)?;
            b.push(0);
        }
        Ok(b)
    }

    fn import(&mut self, l: &[Sexp]) -> R<()> {
        let module = l.get(1).and_then(|x| x.string()).ok_or("modulo de importacion esperado")?.to_vec();
        let field = l.get(2).and_then(|x| x.string()).ok_or("nombre de importacion esperado")?.to_vec();
        let d = l.get(3).and_then(|x| x.list()).ok_or("descripcion de importacion esperada")?;
        let mut i = 1;
        id_of(d, &mut i);
        let mut desc = Vec::new();
        match d[0].atom() {
            Some("func") => {
                let (t, _) = self.type_use(d, &mut i)?;
                desc.push(0);
                leb_u(&mut desc, t as u64);
            }
            Some("table") => {
                desc.push(1);
                desc.extend(self.table_type(d, &mut i)?);
            }
            Some("memory") => {
                desc.push(2);
                desc.extend(self.memory_type(d, &mut i)?);
            }
            Some("global") => {
                desc.push(3);
                desc.extend(self.global_type(d.get(i).ok_or("tipo de global esperado")?)?);
            }
            Some("tag") => {
                let (t, _) = self.type_use(d, &mut i)?;
                desc.extend([4, 0]);
                leb_u(&mut desc, t as u64);
            }
            _ => return Err("importacion desconocida".into()),
        }
        self.push_import(&module, &field, desc);
        Ok(())
    }

    fn func(&mut self, l: &[Sexp], idx: u32) -> R<Option<Body>> {
        let mut i = 1;
        id_of(l, &mut i);
        self.inline_exports(l, &mut i, 0, idx)?;
        if let Some((a, b)) = Self::inline_import(l, &mut i)? {
            let (t, _) = self.type_use(l, &mut i)?;
            let mut desc = vec![0];
            leb_u(&mut desc, t as u64);
            self.push_import(&a, &b, desc);
            return Ok(None);
        }
        let (t, names) = self.type_use(l, &mut i)?;
        self.func_decls.push(t);
        Ok(Some((l[i..].to_vec(), t, names)))
    }

    fn func_body(&mut self, items: &[Sexp], ty: u32, pnames: Vec<Option<String>>) -> R<Vec<u8>> {
        let mut ctx = FuncCtx::default();
        let mut nlocals = 0u32;
        for n in pnames {
            if let Some(n) = n {
                ctx.locals.insert(n, nlocals);
            }
            nlocals += 1;
        }
        let _ = ty;
        let mut i = 0;
        let mut locals: Vec<Vec<u8>> = Vec::new();
        while items.get(i).is_some_and(|x| x.is_list("local")) {
            let ll = items[i].list().unwrap_or(&[]);
            if ll.len() == 3 && ll[1].is_id() {
                ctx.locals.insert(ll[1].atom().unwrap_or_default().to_string(), nlocals);
                nlocals += 1;
                locals.push(self.val_type_bytes(&ll[2])?);
            } else {
                for t in &ll[1..] {
                    locals.push(self.val_type_bytes(t)?);
                    nlocals += 1;
                }
            }
            i += 1;
        }
        let mut b = Vec::new();
        // Locales agrupadas por tipo consecutivo.
        let mut groups: Vec<(u32, Vec<u8>)> = Vec::new();
        for t in locals {
            match groups.last_mut() {
                Some((n, g)) if *g == t => *n += 1,
                _ => groups.push((1, t)),
            }
        }
        leb_u(&mut b, groups.len() as u64);
        for (n, t) in groups {
            leb_u(&mut b, n as u64);
            b.extend(t);
        }
        encode_body(self, &mut ctx, &items[i..], &mut b)?;
        b.push(0x0b);
        let mut out = Vec::new();
        leb_u(&mut out, b.len() as u64);
        out.extend(b);
        Ok(out)
    }

    fn table(&mut self, l: &[Sexp], idx: u32) -> R<()> {
        let mut i = 1;
        id_of(l, &mut i);
        self.inline_exports(l, &mut i, 1, idx)?;
        if let Some((a, b)) = Self::inline_import(l, &mut i)? {
            let mut desc = vec![1];
            desc.extend(self.table_type(l, &mut i)?);
            self.push_import(&a, &b, desc);
            return Ok(());
        }
        // `(table i64? reftype (elem ...))`
        let mut j = i;
        let mut is64 = false;
        if l.get(j).and_then(|x| x.atom()) == Some("i64") {
            is64 = true;
            j += 1;
        }
        if l.get(j).is_some_and(Self::is_ref_type) && l.get(j + 1).is_some_and(|x| x.is_list("elem")) {
            let el = l[j + 1].list().unwrap_or(&[]);
            let items = &el[1..];
            let n = items.len() as u64;
            let mut tb = Vec::new();
            self.ref_type(&l[j], &mut tb)?;
            tb.push(if is64 { 5 } else { 1 });
            leb_u(&mut tb, n);
            leb_u(&mut tb, n);
            self.tables_sec.push(tb);
            // Segmento activo en el desplazamiento 0, con el tipo de la tabla y `ref.func` por cada indice.
            let mut seg = Vec::new();
            leb_u(&mut seg, 6);
            leb_u(&mut seg, idx as u64);
            seg.push(if is64 { 0x42 } else { 0x41 });
            seg.push(0);
            seg.push(0x0b);
            self.ref_type(&l[j], &mut seg)?;
            leb_u(&mut seg, n);
            for it in items {
                if it.list().is_some() {
                    let e = if it.is_list("item") { it.list().unwrap_or(&[])[1..].to_vec() } else { vec![it.clone()] };
                    encode_expr(self, &e, &mut seg)?;
                } else {
                    seg.push(0xd2);
                    leb_u(&mut seg, self.funcs.resolve(it)? as u64);
                    seg.push(0x0b);
                }
            }
            self.elems_sec.push(seg);
            return Ok(());
        }
        let tt = self.table_type(l, &mut i)?;
        if i < l.len() {
            // Con expresion de inicializacion.
            let mut tb = vec![0x40, 0];
            tb.extend(tt);
            encode_expr(self, &l[i..], &mut tb)?;
            self.tables_sec.push(tb);
        } else {
            self.tables_sec.push(tt);
        }
        Ok(())
    }

    fn memory(&mut self, l: &[Sexp], idx: u32) -> R<()> {
        let mut i = 1;
        id_of(l, &mut i);
        self.inline_exports(l, &mut i, 2, idx)?;
        if let Some((a, b)) = Self::inline_import(l, &mut i)? {
            let mut desc = vec![2];
            desc.extend(self.memory_type(l, &mut i)?);
            self.push_import(&a, &b, desc);
            return Ok(());
        }
        let mut j = i;
        let mut is64 = false;
        if l.get(j).and_then(|x| x.atom()) == Some("i64") {
            is64 = true;
            j += 1;
        }
        if l.get(j).is_some_and(|x| x.is_list("data")) {
            let dl = l[j].list().unwrap_or(&[]);
            let mut data = Vec::new();
            for s in &dl[1..] {
                data.extend_from_slice(s.string().ok_or("cadena esperada")?);
            }
            let pages = (data.len() as u64).div_ceil(65536);
            let mut mb = vec![if is64 { 5 } else { 1 }];
            leb_u(&mut mb, pages);
            leb_u(&mut mb, pages);
            self.mems_sec.push(mb);
            let mut seg = Vec::new();
            leb_u(&mut seg, 2);
            leb_u(&mut seg, idx as u64);
            seg.extend([if is64 { 0x42 } else { 0x41 }, 0, 0x0b]);
            name(&mut seg, &data);
            self.datas_sec.push(seg);
            return Ok(());
        }
        let mt = self.memory_type(l, &mut i)?;
        self.mems_sec.push(mt);
        Ok(())
    }

    fn global(&mut self, l: &[Sexp], idx: u32) -> R<()> {
        let mut i = 1;
        id_of(l, &mut i);
        self.inline_exports(l, &mut i, 3, idx)?;
        if let Some((a, b)) = Self::inline_import(l, &mut i)? {
            let mut desc = vec![3];
            desc.extend(self.global_type(l.get(i).ok_or("tipo de global esperado")?)?);
            self.push_import(&a, &b, desc);
            return Ok(());
        }
        let mut gb = self.global_type(l.get(i).ok_or("tipo de global esperado")?)?;
        encode_expr(self, &l[i + 1..], &mut gb)?;
        self.globals_sec.push(gb);
        Ok(())
    }

    fn tag(&mut self, l: &[Sexp], idx: u32) -> R<()> {
        let mut i = 1;
        id_of(l, &mut i);
        self.inline_exports(l, &mut i, 4, idx)?;
        if let Some((a, b)) = Self::inline_import(l, &mut i)? {
            let (t, _) = self.type_use(l, &mut i)?;
            let mut desc = vec![4, 0];
            leb_u(&mut desc, t as u64);
            self.push_import(&a, &b, desc);
            return Ok(());
        }
        let (t, _) = self.type_use(l, &mut i)?;
        let mut b = vec![0];
        leb_u(&mut b, t as u64);
        self.tags_sec.push(b);
        Ok(())
    }

    fn export(&mut self, l: &[Sexp]) -> R<()> {
        let n = l.get(1).and_then(|x| x.string()).ok_or("nombre de exportacion esperado")?.to_vec();
        let d = l.get(2).and_then(|x| x.list()).ok_or("descripcion de exportacion esperada")?;
        let target = d.get(1).ok_or("indice esperado")?;
        let (kind, idx) = match d[0].atom() {
            Some("func") => (0, self.funcs.resolve(target)?),
            Some("table") => (1, self.tables.resolve(target)?),
            Some("memory") => (2, self.mems.resolve(target)?),
            Some("global") => (3, self.globals.resolve(target)?),
            Some("tag") => (4, self.tags.resolve(target)?),
            _ => return Err("exportacion desconocida".into()),
        };
        let mut b = Vec::new();
        name(&mut b, &n);
        b.push(kind);
        leb_u(&mut b, idx as u64);
        self.exports.push(b);
        Ok(())
    }

    /// Expresion de desplazamiento: `(offset instr*)` o una instruccion plegada.
    fn offset(&mut self, s: &Sexp, out: &mut Vec<u8>) -> R<()> {
        if s.is_list("offset") { encode_expr(self, &s.list().unwrap_or(&[])[1..], out) } else { encode_expr(self, std::slice::from_ref(s), out) }
    }

    fn elem(&mut self, l: &[Sexp]) -> R<()> {
        let mut i = 1;
        id_of(l, &mut i);
        let mut declare = false;
        if l.get(i).and_then(|x| x.atom()) == Some("declare") {
            declare = true;
            i += 1;
        }
        let mut table: Option<u32> = None;
        if l.get(i).is_some_and(|x| x.is_list("table")) {
            table = Some(self.tables.resolve(l[i].list().and_then(|x| x.get(1)).ok_or("tabla esperada")?)?);
            i += 1;
        }
        // Desplazamiento: `(offset ...)` o una instruccion plegada que no sea un elemento.
        let mut offset = None;
        if let Some(s) = l.get(i) {
            let is_item = s.is_list("item") || s.is_list("ref") || Self::is_ref_type(s);
            if !declare && (s.is_list("offset") || (s.list().is_some() && !is_item)) {
                offset = Some(s.clone());
                i += 1;
            }
        }
        // Lista de elementos.
        let mut ty: Option<Vec<u8>> = None;
        let mut funcs_kw = false;
        if l.get(i).and_then(|x| x.atom()) == Some("func") {
            funcs_kw = true;
            i += 1;
        } else if l.get(i).is_some_and(|x| Self::is_ref_type(x) && !x.is_list("item")) {
            let mut b = Vec::new();
            self.ref_type(&l[i], &mut b)?;
            ty = Some(b);
            i += 1;
        }
        let items = &l[i..];
        let exprs = ty.is_some();
        let _ = funcs_kw;
        let mut seg = Vec::new();
        let tbl = table.unwrap_or(0);
        let flags: u32 = match (&offset, declare, exprs) {
            (Some(_), _, false) => {
                if tbl == 0 && table.is_none() {
                    0
                } else {
                    2
                }
            }
            (Some(_), _, true) => {
                if tbl == 0 && table.is_none() {
                    4
                } else {
                    6
                }
            }
            (None, false, false) => 1,
            (None, true, false) => 3,
            (None, false, true) => 5,
            (None, true, true) => 7,
        };
        // Con `(elem (offset) funcref ...)` y sin tabla, la forma 4 exige funcref: si el tipo es otro, la 6.
        let flags = if flags == 4 && ty.as_deref() != Some(&[0x70]) { 6 } else { flags };
        leb_u(&mut seg, flags as u64);
        if flags == 2 || flags == 6 {
            leb_u(&mut seg, tbl as u64);
        }
        if let Some(o) = &offset {
            let o = o.clone();
            self.offset(&o, &mut seg)?;
        }
        match flags {
            1..=3 => seg.push(0),
            5..=7 => seg.extend(ty.clone().unwrap_or_default()),
            _ => {}
        }
        leb_u(&mut seg, items.len() as u64);
        for it in items {
            if exprs {
                let e = if it.is_list("item") { it.list().unwrap_or(&[])[1..].to_vec() } else { vec![it.clone()] };
                encode_expr(self, &e, &mut seg)?;
            } else {
                leb_u(&mut seg, self.funcs.resolve(it)? as u64);
            }
        }
        self.elems_sec.push(seg);
        Ok(())
    }

    fn data(&mut self, l: &[Sexp]) -> R<()> {
        let mut i = 1;
        id_of(l, &mut i);
        let mut mem: Option<u32> = None;
        if l.get(i).is_some_and(|x| x.is_list("memory")) {
            mem = Some(self.mems.resolve(l[i].list().and_then(|x| x.get(1)).ok_or("memoria esperada")?)?);
            i += 1;
        } else if l.get(i).is_some_and(|x| x.atom().is_some()) && l.get(i + 1).is_some_and(|x| x.list().is_some()) {
            mem = Some(self.mems.resolve(&l[i])?);
            i += 1;
        }
        let mut seg = Vec::new();
        if l.get(i).is_some_and(|x| x.list().is_some()) {
            let m = mem.unwrap_or(0);
            if m == 0 && mem.is_none() {
                seg.push(0);
            } else {
                seg.push(2);
                leb_u(&mut seg, m as u64);
            }
            let o = l[i].clone();
            self.offset(&o, &mut seg)?;
            i += 1;
        } else {
            seg.push(1);
        }
        let mut data = Vec::new();
        for s in &l[i..] {
            data.extend_from_slice(s.string().ok_or("cadena esperada en data")?);
        }
        name(&mut seg, &data);
        self.datas_sec.push(seg);
        Ok(())
    }

    fn emit(&self) -> Vec<u8> {
        let mut out = b"\0asm\x01\0\0\0".to_vec();
        let sec = |out: &mut Vec<u8>, id: u8, items: &[Vec<u8>]| {
            if items.is_empty() {
                return;
            }
            let mut b = Vec::new();
            leb_u(&mut b, items.len() as u64);
            items.iter().for_each(|x| b.extend_from_slice(x));
            out.push(id);
            leb_u(out, b.len() as u64);
            out.extend(b);
        };
        sec(&mut out, 1, &self.type_groups);
        sec(&mut out, 2, &self.imports);
        let funcs: Vec<Vec<u8>> = self
            .func_decls
            .iter()
            .map(|t| {
                let mut b = Vec::new();
                leb_u(&mut b, *t as u64);
                b
            })
            .collect();
        sec(&mut out, 3, &funcs);
        sec(&mut out, 4, &self.tables_sec);
        sec(&mut out, 5, &self.mems_sec);
        sec(&mut out, 13, &self.tags_sec);
        sec(&mut out, 6, &self.globals_sec);
        sec(&mut out, 7, &self.exports);
        if let Some(s) = self.start {
            let mut b = Vec::new();
            leb_u(&mut b, s as u64);
            out.push(8);
            leb_u(&mut out, b.len() as u64);
            out.extend(b);
        }
        sec(&mut out, 9, &self.elems_sec);
        if !self.datas_sec.is_empty() {
            let mut b = Vec::new();
            leb_u(&mut b, self.datas_sec.len() as u64);
            out.push(12);
            leb_u(&mut out, b.len() as u64);
            out.extend(b);
        }
        sec(&mut out, 10, &self.code);
        sec(&mut out, 11, &self.datas_sec);
        out
    }
}
