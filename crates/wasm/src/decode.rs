//! Decodificacion del formato binario por secciones y validacion de todo lo que no son cuerpos de
//! funcion: tipos (grupos recursivos, subtipos y canonicalizacion), importaciones, tablas, memorias,
//! globales, exportaciones, segmentos y expresiones constantes.

use crate::Error;
use crate::limits;
use crate::module::*;
use crate::ops::{self, Op};
use crate::reader::Reader;
use crate::types::{
    self, CompositeType, FieldType, FuncType, GlobalType, HeapType, Limits, MemoryType, RefType, StorageType, SubType, TableType, TagType, ValType,
};
use crate::validate::{DeclaredFuncs, FuncValidator};
use std::collections::{HashMap, HashSet};

/// Orden obligatorio de las secciones no personalizadas.
fn section_rank(id: u8) -> Option<u8> {
    Some(match id {
        1 => 1,
        2 => 2,
        3 => 3,
        4 => 4,
        5 => 5,
        13 => 6,
        6 => 7,
        7 => 8,
        8 => 9,
        9 => 10,
        12 => 11,
        10 => 12,
        11 => 13,
        _ => return None,
    })
}

/// Decodifica y valida un modulo completo.
pub fn decode(bytes: &[u8]) -> Result<Module, Error> {
    if bytes.len() > limits::MAX_MODULE_BYTES {
        return Err(Error::invalid(0, "module too large"));
    }
    let mut r = Reader::new(bytes, 0);
    if r.bytes(4).ok() != Some(b"\0asm".as_slice()) {
        return Err(Error::malformed(0, "magic header not detected"));
    }
    if r.bytes(4).ok() != Some([1u8, 0, 0, 0].as_slice()) {
        return Err(Error::malformed(4, "unknown binary version"));
    }
    let mut d = Decoder { m: Module { bytes: bytes.to_vec(), ..Module::default() }, func_decls: None, canon: Canon::default() };
    let mut last = 0u8;
    while !r.is_empty() {
        let id = r.u8()?;
        let size = r.u32()? as usize;
        if size > r.remaining() {
            return Err(r.malformed("length out of bounds"));
        }
        let mut s = r.sub(size)?;
        if id != 0 {
            let rank = section_rank(id).ok_or_else(|| Error::malformed(s.offset() - 1, "malformed section id"))?;
            if rank <= last {
                return Err(Error::malformed(s.offset(), "unexpected content after last section"));
            }
            last = rank;
        }
        match id {
            0 => {
                let name = s.name()?;
                let start = s.offset();
                d.m.customs.push(CustomSection { name, range: start..start + s.remaining() });
                s.bytes(s.remaining())?;
            }
            1 => d.types(&mut s)?,
            2 => d.imports(&mut s)?,
            3 => d.functions(&mut s)?,
            4 => d.tables(&mut s)?,
            5 => d.memories(&mut s)?,
            13 => d.tags(&mut s)?,
            6 => d.globals(&mut s)?,
            7 => d.exports(&mut s)?,
            8 => d.start(&mut s)?,
            9 => d.elems(&mut s)?,
            12 => d.m.data_count = Some(s.u32()?),
            10 => d.code(&mut s)?,
            11 => d.datas(&mut s)?,
            _ => unreachable!("rango de secciones ya comprobado"),
        }
        if !s.is_empty() {
            return Err(s.malformed("section size mismatch"));
        }
    }
    let declared = d.func_decls.map_or(0, |v| v.len());
    if declared != d.m.code.len() {
        return Err(Error::malformed(bytes.len(), "function and code section have inconsistent lengths"));
    }
    if let Some(n) = d.m.data_count
        && n as usize != d.m.datas.len()
    {
        return Err(Error::malformed(bytes.len(), "data count and data section have inconsistent lengths"));
    }
    let m = d.m;
    validate_bodies(&m)?;
    Ok(m)
}

/// Funciones que se pueden nombrar con `ref.func` dentro de los cuerpos.
pub(crate) fn declared_funcs(m: &Module) -> DeclaredFuncs {
    let mut refs = DeclaredFuncs::new(m.funcs.len());
    let add_expr = |e: &ConstExpr, refs: &mut DeclaredFuncs| {
        for op in &e.ops {
            if let ConstOp::RefFunc(f) = op {
                refs.insert(*f);
            }
        }
    };
    for g in &m.globals {
        add_expr(&g.init, &mut refs);
    }
    for t in &m.tables {
        if let Some(e) = &t.init {
            add_expr(e, &mut refs);
        }
    }
    for e in &m.elems {
        if let ElemMode::Active { offset, .. } = &e.mode {
            add_expr(offset, &mut refs);
        }
        match &e.items {
            ElemItems::Funcs(f) => f.iter().for_each(|f| refs.insert(*f)),
            ElemItems::Exprs(x) => x.iter().for_each(|x| add_expr(x, &mut refs)),
        }
    }
    for d in &m.datas {
        if let DataMode::Active { offset, .. } = &d.mode {
            add_expr(offset, &mut refs);
        }
    }
    for e in &m.exports {
        if e.kind == ExternKind::Func {
            refs.insert(e.index);
        }
    }
    refs
}

/// Valida todos los cuerpos de funcion.
fn validate_bodies(m: &Module) -> Result<(), Error> {
    let refs = declared_funcs(m);
    let mut legacy = false;
    let mut standard = module_uses_exnref(m);
    for (i, body) in m.code.iter().enumerate() {
        let f = m.num_imported_funcs as usize + i;
        let ty = m.funcs[f];
        let (l, s) = validate_body(m, &refs, ty, body).map_err(|mut e| {
            e.message = format!("{} (funcion {f})", e.message).into();
            e
        })?;
        legacy |= l;
        standard |= s;
        if legacy && standard {
            return Err(Error::invalid(body.code.start, "legacy exception handling cannot be mixed with exnref"));
        }
    }
    Ok(())
}

/// Si algo fuera de los cuerpos nombra `exnref` (incompatible con las excepciones heredadas).
fn module_uses_exnref(m: &Module) -> bool {
    use crate::validate::mentions_exn;
    let field = |f: &FieldType| matches!(f.storage, StorageType::Val(v) if mentions_exn(v));
    m.types.iter().any(|t| match &t.composite {
        CompositeType::Func(f) => f.params.iter().chain(&f.results).any(|v| mentions_exn(*v)),
        CompositeType::Struct(fs) => fs.iter().any(field),
        CompositeType::Array(f) => field(f),
    }) || m.tables.iter().any(|t| mentions_exn(ValType::Ref(t.ty.elem)))
        || m.globals.iter().any(|g| mentions_exn(g.ty.val))
        || m.elems.iter().any(|e| mentions_exn(ValType::Ref(e.ty)))
}

/// Valida un cuerpo; devuelve si usa excepciones heredadas y si usa `exnref`.
pub(crate) fn validate_body(m: &Module, refs: &DeclaredFuncs, ty: u32, body: &FuncBody) -> Result<(bool, bool), Error> {
    let mut v = FuncValidator::new(m, refs, ty, &body.locals)?;
    let mut r = Reader::new(&m.bytes[body.code.clone()], body.code.start);
    loop {
        v.at = r.offset();
        if r.is_empty() {
            return Err(r.malformed("unexpected end of section or function"));
        }
        let op = ops::read_op(&mut r)?;
        if v.op(&op)? {
            break;
        }
    }
    if !r.is_empty() {
        return Err(r.malformed("section size mismatch"));
    }
    Ok((v.legacy_eh, v.standard_eh))
}

/// Registro de grupos recursivos para la igualdad iso-recursiva de tipos.
#[derive(Default)]
struct Canon {
    groups: HashMap<Vec<u32>, u32>,
    next: u32,
}

struct Decoder {
    m: Module,
    func_decls: Option<Vec<u32>>,
    canon: Canon,
}

impl Decoder {
    fn ntypes(&self) -> u32 {
        self.m.types.len() as u32
    }

    // ---------- tipos ----------

    fn read_storage(&self, r: &mut Reader) -> Result<StorageType, Error> {
        Ok(match r.peek() {
            Some(0x78) => {
                r.u8()?;
                StorageType::I8
            }
            Some(0x77) => {
                r.u8()?;
                StorageType::I16
            }
            _ => StorageType::Val(ops::read_val_type(r)?),
        })
    }

    fn read_field(&self, r: &mut Reader) -> Result<FieldType, Error> {
        let storage = self.read_storage(r)?;
        let mutable = match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err(r.malformed("malformed mutability")),
        };
        Ok(FieldType { storage, mutable })
    }

    fn read_composite(&self, r: &mut Reader) -> Result<CompositeType, Error> {
        match r.u8()? {
            0x60 => {
                let np = r.count(1, limits::MAX_PARAMS, "too many parameters")?;
                let mut params = Vec::with_capacity(np as usize);
                for _ in 0..np {
                    params.push(ops::read_val_type(r)?);
                }
                let nr = r.count(1, limits::MAX_RESULTS, "too many results")?;
                let mut results = Vec::with_capacity(nr as usize);
                for _ in 0..nr {
                    results.push(ops::read_val_type(r)?);
                }
                Ok(CompositeType::Func(FuncType { params, results }))
            }
            0x5f => {
                let n = r.count(2, limits::MAX_STRUCT_FIELDS, "too many struct fields")?;
                let mut f = Vec::with_capacity(n as usize);
                for _ in 0..n {
                    f.push(self.read_field(r)?);
                }
                Ok(CompositeType::Struct(f))
            }
            0x5e => Ok(CompositeType::Array(self.read_field(r)?)),
            _ => Err(r.malformed("malformed type")),
        }
    }

    /// (final, supertipos, compuesto)
    fn read_subtype(&self, r: &mut Reader) -> Result<(bool, Vec<u32>, CompositeType), Error> {
        match r.peek() {
            Some(b @ (0x50 | 0x4f)) => {
                r.u8()?;
                let n = r.count(1, u32::MAX, "too many supertypes")?;
                if n > 1 {
                    return Err(r.invalid("multiple supertypes"));
                }
                let mut sup = Vec::new();
                for _ in 0..n {
                    sup.push(r.u32()?);
                }
                Ok((b == 0x4f, sup, self.read_composite(r)?))
            }
            _ => Ok((true, Vec::new(), self.read_composite(r)?)),
        }
    }

    fn types(&mut self, r: &mut Reader) -> Result<(), Error> {
        let n = r.count(1, limits::MAX_TYPES, "too many types")?;
        for _ in 0..n {
            let at = r.offset();
            let mut group = Vec::new();
            if r.peek() == Some(0x4e) {
                r.u8()?;
                let k = r.count(1, limits::MAX_TYPES, "too many types")?;
                for _ in 0..k {
                    group.push(self.read_subtype(r)?);
                }
            } else {
                group.push(self.read_subtype(r)?);
            }
            if self.m.types.len() + group.len() > limits::MAX_TYPES as usize {
                return Err(Error::invalid(at, "too many types"));
            }
            self.add_group(group, at)?;
        }
        Ok(())
    }

    fn check_heap(&self, h: HeapType, limit: u32, at: usize) -> Result<(), Error> {
        match h {
            HeapType::Concrete(i) if i >= limit => Err(Error::invalid(at, "unknown type")),
            _ => Ok(()),
        }
    }

    fn check_val(&self, v: ValType, limit: u32, at: usize) -> Result<(), Error> {
        match v {
            ValType::Ref(r) => self.check_heap(r.heap, limit, at),
            _ => Ok(()),
        }
    }

    fn check_composite(&self, c: &CompositeType, limit: u32, at: usize) -> Result<(), Error> {
        let field = |f: &FieldType| match f.storage {
            StorageType::Val(v) => self.check_val(v, limit, at),
            _ => Ok(()),
        };
        match c {
            CompositeType::Func(f) => f.params.iter().chain(&f.results).try_for_each(|v| self.check_val(*v, limit, at)),
            CompositeType::Struct(fs) => fs.iter().try_for_each(field),
            CompositeType::Array(f) => field(f),
        }
    }

    fn add_group(&mut self, group: Vec<(bool, Vec<u32>, CompositeType)>, at: usize) -> Result<(), Error> {
        let start = self.ntypes();
        let end = start + group.len() as u32;
        // Referencias validas: todo lo anterior y el propio grupo.
        for (i, (_, sup, c)) in group.iter().enumerate() {
            self.check_composite(c, end, at)?;
            for &s in sup {
                if s >= start + i as u32 {
                    return Err(Error::invalid(at, "unknown type"));
                }
            }
        }
        // Clave canonica: referencias internas relativas al grupo, externas por su identidad canonica.
        let mut key = Vec::new();
        let enc_idx = |key: &mut Vec<u32>, t: u32, types: &[SubType]| {
            if t >= start {
                key.extend([1, t - start]);
            } else {
                key.extend([0, types[t as usize].canon]);
            }
        };
        let enc_val = |key: &mut Vec<u32>, v: &ValType, types: &[SubType]| match v {
            ValType::I32 => key.push(2),
            ValType::I64 => key.push(3),
            ValType::F32 => key.push(4),
            ValType::F64 => key.push(5),
            ValType::V128 => key.push(6),
            ValType::Ref(r) => {
                key.extend([7, r.nullable as u32]);
                match r.heap {
                    HeapType::Concrete(t) => enc_idx(key, t, types),
                    h => key.extend([2, abstract_code(h)]),
                }
            }
        };
        let enc_field = |key: &mut Vec<u32>, f: &FieldType, types: &[SubType]| {
            key.push(f.mutable as u32);
            match &f.storage {
                StorageType::I8 => key.push(8),
                StorageType::I16 => key.push(9),
                StorageType::Val(v) => enc_val(key, v, types),
            }
        };
        key.push(group.len() as u32);
        for (fin, sup, c) in &group {
            key.extend([*fin as u32, sup.len() as u32]);
            for &s in sup {
                enc_idx(&mut key, s, &self.m.types);
            }
            match c {
                CompositeType::Func(f) => {
                    key.extend([0x60, f.params.len() as u32, f.results.len() as u32]);
                    for v in f.params.iter().chain(&f.results) {
                        enc_val(&mut key, v, &self.m.types);
                    }
                }
                CompositeType::Struct(fs) => {
                    key.extend([0x5f, fs.len() as u32]);
                    for f in fs {
                        enc_field(&mut key, f, &self.m.types);
                    }
                }
                CompositeType::Array(f) => {
                    key.push(0x5e);
                    enc_field(&mut key, f, &self.m.types);
                }
            }
        }
        let base = match self.canon.groups.get(&key) {
            Some(&b) => b,
            None => {
                let b = self.canon.next;
                self.canon.next += group.len() as u32;
                self.canon.groups.insert(key, b);
                b
            }
        };
        for (i, (fin, sup, c)) in group.into_iter().enumerate() {
            self.m.types.push(SubType { is_final: fin, supertype: sup.first().copied(), composite: c, rec_start: start, canon: base + i as u32, depth: 0 });
        }
        // Subtipos declarados: el supertipo no puede ser final y el compuesto debe encajar.
        for i in start..end {
            let t = &self.m.types[i as usize];
            let Some(s) = t.supertype else { continue };
            let st = &self.m.types[s as usize];
            if st.is_final {
                return Err(Error::invalid(at, "sub type"));
            }
            if !types::composite_subtype(&self.m.types, &t.composite, &st.composite) {
                return Err(Error::invalid(at, "sub type"));
            }
            let depth = st.depth + 1;
            if depth > limits::MAX_SUBTYPE_DEPTH {
                return Err(Error::invalid(at, "subtyping depth too large"));
            }
            self.m.types[i as usize].depth = depth;
        }
        Ok(())
    }

    fn func_type_index(&self, r: &Reader, t: u32) -> Result<(), Error> {
        match self.m.types.get(t as usize) {
            Some(st) if st.func().is_some() => Ok(()),
            Some(_) => Err(r.invalid("type mismatch")),
            None => Err(r.invalid("unknown type")),
        }
    }

    // ---------- limites, tablas, memorias, globales, etiquetas ----------

    fn read_limits(&self, r: &mut Reader, wide: bool, has_max: bool) -> Result<Limits, Error> {
        let min = if wide { r.u64()? } else { r.u32()? as u64 };
        let max = if has_max { Some(if wide { r.u64()? } else { r.u32()? as u64 }) } else { None };
        Ok(Limits { min, max })
    }

    fn read_table_type(&self, r: &mut Reader) -> Result<TableType, Error> {
        let at = r.offset();
        let elem = ops::read_ref_type(r)?;
        self.check_heap(elem.heap, self.ntypes(), at)?;
        let flags = r.u8()?;
        if flags & !0x05 != 0 {
            return Err(r.malformed("malformed limits flags"));
        }
        let table64 = flags & 4 != 0;
        let limits = self.read_limits(r, table64, flags & 1 != 0)?;
        let cap = if table64 { u64::MAX } else { u32::MAX as u64 };
        check_limits(r, limits, cap, "table size must be at most 2^32-1")?;
        Ok(TableType { elem, limits, table64 })
    }

    fn read_memory_type(&self, r: &mut Reader) -> Result<MemoryType, Error> {
        let flags = r.u8()?;
        if flags & !0x07 != 0 {
            return Err(r.malformed("malformed limits flags"));
        }
        let memory64 = flags & 4 != 0;
        let shared = flags & 2 != 0;
        let limits = self.read_limits(r, memory64, flags & 1 != 0)?;
        if memory64 {
            check_limits(r, limits, 1 << 48, "memory size must be at most 2^48 pages")?;
        } else {
            check_limits(r, limits, limits::MAX_MEMORY32_PAGES, "memory size must be at most 65536 pages (4GiB)")?;
        }
        if shared && limits.max.is_none() {
            return Err(r.invalid("shared memory must have maximum"));
        }
        Ok(MemoryType { limits, memory64, shared })
    }

    fn read_global_type(&self, r: &mut Reader) -> Result<GlobalType, Error> {
        let at = r.offset();
        let val = ops::read_val_type(r)?;
        self.check_val(val, self.ntypes(), at)?;
        let mutable = match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err(r.malformed("malformed mutability")),
        };
        Ok(GlobalType { val, mutable })
    }

    fn read_tag_type(&self, r: &mut Reader) -> Result<TagType, Error> {
        if r.u8()? != 0 {
            return Err(r.malformed("malformed tag attribute"));
        }
        let t = r.u32()?;
        self.func_type_index(r, t)?;
        if self.m.types[t as usize].func().is_some_and(|f| !f.results.is_empty()) {
            return Err(r.invalid("non-empty tag result type"));
        }
        Ok(TagType { type_index: t })
    }

    fn imports(&mut self, r: &mut Reader) -> Result<(), Error> {
        let n = r.count(3, limits::MAX_IMPORTS, "too many imports")?;
        for _ in 0..n {
            let module = r.name()?;
            let name = r.name()?;
            let desc = match r.u8()? {
                0 => {
                    let t = r.u32()?;
                    self.func_type_index(r, t)?;
                    self.m.funcs.push(t);
                    self.m.num_imported_funcs += 1;
                    ImportDesc::Func(t)
                }
                1 => {
                    let t = self.read_table_type(r)?;
                    self.m.tables.push(Table { ty: t, init: None });
                    self.m.num_imported_tables += 1;
                    ImportDesc::Table(t)
                }
                2 => {
                    let t = self.read_memory_type(r)?;
                    self.m.memories.push(t);
                    self.m.num_imported_memories += 1;
                    ImportDesc::Memory(t)
                }
                3 => {
                    let t = self.read_global_type(r)?;
                    self.m.globals.push(Global { ty: t, init: ConstExpr::default() });
                    self.m.num_imported_globals += 1;
                    ImportDesc::Global(t)
                }
                4 => {
                    let t = self.read_tag_type(r)?;
                    self.m.tags.push(t);
                    self.m.num_imported_tags += 1;
                    ImportDesc::Tag(t)
                }
                _ => return Err(r.malformed("malformed import kind")),
            };
            self.m.imports.push(Import { module, name, desc });
        }
        check_counts(&self.m, r)
    }

    fn functions(&mut self, r: &mut Reader) -> Result<(), Error> {
        let n = r.count(1, limits::MAX_FUNCTIONS, "too many functions")?;
        let mut decls = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let t = r.u32()?;
            self.func_type_index(r, t)?;
            decls.push(t);
            self.m.funcs.push(t);
        }
        self.func_decls = Some(decls);
        check_counts(&self.m, r)
    }

    fn tables(&mut self, r: &mut Reader) -> Result<(), Error> {
        let n = r.count(2, limits::MAX_TABLES, "too many tables")?;
        for _ in 0..n {
            let (ty, init) = if r.peek() == Some(0x40) {
                r.u8()?;
                if r.u8()? != 0 {
                    return Err(r.malformed("malformed table"));
                }
                let ty = self.read_table_type(r)?;
                let e = self.const_expr(r, ValType::Ref(ty.elem), self.m.globals.len())?;
                (ty, Some(e))
            } else {
                let ty = self.read_table_type(r)?;
                if !ty.elem.nullable {
                    return Err(r.invalid("type mismatch"));
                }
                (ty, None)
            };
            self.m.tables.push(Table { ty, init });
        }
        check_counts(&self.m, r)
    }

    fn memories(&mut self, r: &mut Reader) -> Result<(), Error> {
        let n = r.count(2, limits::MAX_MEMORIES, "too many memories")?;
        for _ in 0..n {
            let t = self.read_memory_type(r)?;
            self.m.memories.push(t);
        }
        check_counts(&self.m, r)
    }

    fn tags(&mut self, r: &mut Reader) -> Result<(), Error> {
        let n = r.count(2, limits::MAX_TAGS, "too many tags")?;
        for _ in 0..n {
            let t = self.read_tag_type(r)?;
            self.m.tags.push(t);
        }
        check_counts(&self.m, r)
    }

    fn globals(&mut self, r: &mut Reader) -> Result<(), Error> {
        let n = r.count(3, limits::MAX_GLOBALS, "too many globals")?;
        for _ in 0..n {
            let ty = self.read_global_type(r)?;
            let init = self.const_expr(r, ty.val, self.m.globals.len())?;
            self.m.globals.push(Global { ty, init });
        }
        check_counts(&self.m, r)
    }

    fn exports(&mut self, r: &mut Reader) -> Result<(), Error> {
        let n = r.count(3, limits::MAX_EXPORTS, "too many exports")?;
        let mut names = HashSet::new();
        for _ in 0..n {
            let at = r.offset();
            let name = r.name()?;
            let kind = r.u8()?;
            let index = r.u32()?;
            let (kind, count, msg) = match kind {
                0 => (ExternKind::Func, self.m.funcs.len(), "unknown function"),
                1 => (ExternKind::Table, self.m.tables.len(), "unknown table"),
                2 => (ExternKind::Memory, self.m.memories.len(), "unknown memory"),
                3 => (ExternKind::Global, self.m.globals.len(), "unknown global"),
                4 => (ExternKind::Tag, self.m.tags.len(), "unknown tag"),
                _ => return Err(r.malformed("malformed export kind")),
            };
            if index as usize >= count {
                return Err(Error::invalid(at, msg));
            }
            if !names.insert(name.clone()) {
                return Err(Error::invalid(at, "duplicate export name"));
            }
            self.m.exports.push(Export { name, kind, index });
        }
        Ok(())
    }

    fn start(&mut self, r: &mut Reader) -> Result<(), Error> {
        let f = r.u32()?;
        let ft = self.m.func_type(f).ok_or_else(|| r.invalid("unknown function"))?;
        if !ft.params.is_empty() || !ft.results.is_empty() {
            return Err(r.invalid("start function"));
        }
        self.m.start = Some(f);
        Ok(())
    }

    fn table_offset(&self, r: &mut Reader, table: u32) -> Result<(TableType, ConstExpr), Error> {
        let tt = self.m.tables.get(table as usize).ok_or_else(|| r.invalid("unknown table"))?.ty;
        let idx = if tt.table64 { ValType::I64 } else { ValType::I32 };
        let e = self.const_expr(r, idx, self.m.globals.len())?;
        Ok((tt, e))
    }

    fn func_indices(&self, r: &mut Reader) -> Result<Vec<u32>, Error> {
        let n = r.count(1, limits::MAX_ELEMS_PER_SEGMENT, "too many elements")?;
        let mut v = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let f = r.u32()?;
            if f as usize >= self.m.funcs.len() {
                return Err(r.invalid("unknown function"));
            }
            v.push(f);
        }
        Ok(v)
    }

    fn elem_exprs(&self, r: &mut Reader, ty: RefType) -> Result<Vec<ConstExpr>, Error> {
        let n = r.count(1, limits::MAX_ELEMS_PER_SEGMENT, "too many elements")?;
        let mut v = Vec::with_capacity(n as usize);
        for _ in 0..n {
            v.push(self.const_expr(r, ValType::Ref(ty), self.m.globals.len())?);
        }
        Ok(v)
    }

    fn elems(&mut self, r: &mut Reader) -> Result<(), Error> {
        let n = r.count(1, limits::MAX_ELEM_SEGMENTS, "too many elem segments")?;
        let func_nn = RefType { nullable: false, heap: HeapType::Func };
        for _ in 0..n {
            let at = r.offset();
            let flags = r.u32()?;
            if flags > 7 {
                return Err(r.malformed("malformed elements segment kind"));
            }
            let mut table = 0;
            let mut offset = None;
            if flags & 1 == 0 {
                if flags & 2 != 0 {
                    table = r.u32()?;
                }
                offset = Some(self.table_offset(r, table)?);
            }
            let exprs = flags & 4 != 0;
            let ty = if flags & 3 == 0 {
                if exprs { RefType::FUNCREF } else { func_nn }
            } else if exprs {
                let at = r.offset();
                let t = ops::read_ref_type(r)?;
                self.check_heap(t.heap, self.ntypes(), at)?;
                t
            } else {
                if r.u8()? != 0 {
                    return Err(r.malformed("malformed element kind"));
                }
                func_nn
            };
            let items = if exprs { ElemItems::Exprs(self.elem_exprs(r, ty)?) } else { ElemItems::Funcs(self.func_indices(r)?) };
            let mode = match offset {
                Some((tt, offset)) => {
                    if !types::ref_subtype(&self.m.types, ty, tt.elem) {
                        return Err(Error::invalid(at, "type mismatch"));
                    }
                    ElemMode::Active { table, offset }
                }
                None if flags & 2 != 0 => ElemMode::Declarative,
                None => ElemMode::Passive,
            };
            self.m.elems.push(ElemSegment { mode, ty, items });
        }
        Ok(())
    }

    fn code(&mut self, r: &mut Reader) -> Result<(), Error> {
        let n = r.count(1, limits::MAX_FUNCTIONS, "too many functions")?;
        let declared = self.func_decls.as_ref().map_or(0, |v| v.len());
        if n as usize != declared {
            return Err(r.malformed("function and code section have inconsistent lengths"));
        }
        for _ in 0..n {
            let size = r.u32()?;
            if size > limits::MAX_FUNCTION_BYTES {
                return Err(r.invalid("function body too large"));
            }
            let mut b = r.sub(size as usize)?;
            let groups = b.count(2, u32::MAX, "too many locals")?;
            let mut locals = Vec::with_capacity(groups as usize);
            let mut total: u64 = 0;
            for _ in 0..groups {
                let k = b.u32()?;
                total += k as u64;
                if total > limits::MAX_LOCALS as u64 {
                    return Err(b.malformed("too many locals"));
                }
                let at = b.offset();
                let t = ops::read_val_type(&mut b)?;
                self.check_val(t, self.ntypes(), at)?;
                if k > 0 {
                    locals.push((k, t));
                }
            }
            let start = b.offset();
            let end = start + b.remaining();
            b.bytes(b.remaining())?;
            self.m.code.push(FuncBody { locals, code: start..end });
        }
        Ok(())
    }

    fn datas(&mut self, r: &mut Reader) -> Result<(), Error> {
        let n = r.count(1, limits::MAX_DATA_SEGMENTS, "too many data segments")?;
        for _ in 0..n {
            let flags = r.u32()?;
            let mode = match flags {
                0 | 2 => {
                    let mem = if flags == 2 { r.u32()? } else { 0 };
                    let mt = *self.m.memories.get(mem as usize).ok_or_else(|| r.invalid("unknown memory"))?;
                    let idx = if mt.memory64 { ValType::I64 } else { ValType::I32 };
                    let offset = self.const_expr(r, idx, self.m.globals.len())?;
                    DataMode::Active { mem, offset }
                }
                1 => DataMode::Passive,
                _ => return Err(r.malformed("malformed data segment kind")),
            };
            let len = r.u32()? as usize;
            let start = r.offset();
            r.bytes(len)?;
            self.m.datas.push(DataSegment { mode, range: start..start + len });
        }
        Ok(())
    }

    // ---------- expresiones constantes ----------

    /// Lee y valida una expresion constante del tipo `expected`; `nglobals` es cuantas globales ve.
    fn const_expr(&self, r: &mut Reader, expected: ValType, nglobals: usize) -> Result<ConstExpr, Error> {
        use ValType::{F32, F64, I32, I64, V128};
        let tys = &self.m.types;
        let mut stack: Vec<ValType> = Vec::new();
        let mut out = Vec::new();
        let pop = |stack: &mut Vec<ValType>, t: ValType, r: &Reader| -> Result<(), Error> {
            match stack.pop() {
                Some(a) if types::val_subtype(tys, a, t) => Ok(()),
                _ => Err(r.invalid("type mismatch")),
            }
        };
        loop {
            if stack.len() > 1 << 16 {
                return Err(r.invalid("constant expression too large"));
            }
            let at = r.offset();
            let op = ops::read_op(r)?;
            let c = match op {
                Op::End => break,
                Op::I32Const(v) => {
                    stack.push(I32);
                    ConstOp::I32(v)
                }
                Op::I64Const(v) => {
                    stack.push(I64);
                    ConstOp::I64(v)
                }
                Op::F32Const(v) => {
                    stack.push(F32);
                    ConstOp::F32(v)
                }
                Op::F64Const(v) => {
                    stack.push(F64);
                    ConstOp::F64(v)
                }
                Op::V128Const(v) => {
                    stack.push(V128);
                    ConstOp::V128(v)
                }
                Op::RefNull(h) => {
                    self.check_heap(h, self.ntypes(), at)?;
                    stack.push(ValType::Ref(RefType { nullable: true, heap: h }));
                    ConstOp::RefNull(h)
                }
                Op::RefFunc(f) => {
                    let t = *self.m.funcs.get(f as usize).ok_or(Error::invalid(at, "unknown function"))?;
                    stack.push(ValType::Ref(RefType { nullable: false, heap: HeapType::Concrete(t) }));
                    ConstOp::RefFunc(f)
                }
                Op::GlobalGet(g) => {
                    if g as usize >= nglobals {
                        return Err(Error::invalid(at, "unknown global"));
                    }
                    let gt = self.m.globals[g as usize].ty;
                    if gt.mutable {
                        return Err(Error::invalid(at, "constant expression required"));
                    }
                    stack.push(gt.val);
                    ConstOp::GlobalGet(g)
                }
                Op::Num(code @ (0x6a | 0x6b | 0x6c | 0x7c | 0x7d | 0x7e)) => {
                    let t = if code < 0x70 { I32 } else { I64 };
                    pop(&mut stack, t, r)?;
                    pop(&mut stack, t, r)?;
                    stack.push(t);
                    match code {
                        0x6a => ConstOp::I32Add,
                        0x6b => ConstOp::I32Sub,
                        0x6c => ConstOp::I32Mul,
                        0x7c => ConstOp::I64Add,
                        0x7d => ConstOp::I64Sub,
                        _ => ConstOp::I64Mul,
                    }
                }
                Op::StructNew(t) | Op::StructNewDefault(t) => {
                    let Some(CompositeType::Struct(fs)) = tys.get(t as usize).map(|t| &t.composite) else {
                        return Err(Error::invalid(at, "type mismatch"));
                    };
                    if let Op::StructNew(_) = op {
                        for f in fs.iter().rev() {
                            pop(&mut stack, f.storage.unpacked(), r)?;
                        }
                    } else if fs.iter().any(|f| !f.storage.unpacked().defaultable()) {
                        return Err(Error::invalid(at, "field type is not defaultable"));
                    }
                    stack.push(ValType::Ref(RefType { nullable: false, heap: HeapType::Concrete(t) }));
                    if let Op::StructNew(_) = op { ConstOp::StructNew(t) } else { ConstOp::StructNewDefault(t) }
                }
                Op::ArrayNew(t) | Op::ArrayNewDefault(t) | Op::ArrayNewFixed(t, _) => {
                    let Some(CompositeType::Array(f)) = tys.get(t as usize).map(|t| &t.composite) else {
                        return Err(Error::invalid(at, "type mismatch"));
                    };
                    let e = f.storage.unpacked();
                    let c = match op {
                        Op::ArrayNew(_) => {
                            pop(&mut stack, I32, r)?;
                            pop(&mut stack, e, r)?;
                            ConstOp::ArrayNew(t)
                        }
                        Op::ArrayNewDefault(_) => {
                            if !e.defaultable() {
                                return Err(Error::invalid(at, "array type is not defaultable"));
                            }
                            pop(&mut stack, I32, r)?;
                            ConstOp::ArrayNewDefault(t)
                        }
                        Op::ArrayNewFixed(_, n) => {
                            if n > limits::MAX_ARRAY_NEW_FIXED {
                                return Err(Error::invalid(at, "array.new_fixed too long"));
                            }
                            for _ in 0..n {
                                pop(&mut stack, e, r)?;
                            }
                            ConstOp::ArrayNewFixed(t, n)
                        }
                        _ => unreachable!("rama de arrays"),
                    };
                    stack.push(ValType::Ref(RefType { nullable: false, heap: HeapType::Concrete(t) }));
                    c
                }
                Op::RefI31 => {
                    pop(&mut stack, I32, r)?;
                    stack.push(ValType::Ref(RefType { nullable: false, heap: HeapType::I31 }));
                    ConstOp::RefI31
                }
                Op::AnyConvertExtern | Op::ExternConvertAny => {
                    let (from, to) = if op == Op::AnyConvertExtern { (HeapType::Extern, HeapType::Any) } else { (HeapType::Any, HeapType::Extern) };
                    let a = stack.pop().ok_or_else(|| r.invalid("type mismatch"))?;
                    let nullable = match a {
                        ValType::Ref(rt) if types::heap_subtype(tys, rt.heap, from) => rt.nullable,
                        _ => return Err(r.invalid("type mismatch")),
                    };
                    stack.push(ValType::Ref(RefType { nullable, heap: to }));
                    if op == Op::AnyConvertExtern { ConstOp::AnyConvertExtern } else { ConstOp::ExternConvertAny }
                }
                _ => return Err(Error::invalid(at, "constant expression required")),
            };
            out.push(c);
        }
        if stack.len() != 1 || !types::val_subtype(tys, stack[0], expected) {
            return Err(r.invalid("type mismatch"));
        }
        Ok(ConstExpr { ops: out })
    }
}

pub(crate) fn abstract_code(h: HeapType) -> u32 {
    match h {
        HeapType::Func => 0,
        HeapType::Extern => 1,
        HeapType::Any => 2,
        HeapType::Eq => 3,
        HeapType::I31 => 4,
        HeapType::Struct => 5,
        HeapType::Array => 6,
        HeapType::Exn => 7,
        HeapType::None => 8,
        HeapType::NoFunc => 9,
        HeapType::NoExtern => 10,
        HeapType::NoExn => 11,
        HeapType::Concrete(_) => 12,
    }
}

fn check_limits(r: &Reader, l: Limits, cap: u64, msg: &'static str) -> Result<(), Error> {
    if l.min > cap || l.max.is_some_and(|m| m > cap) {
        return Err(r.invalid(msg));
    }
    if l.max.is_some_and(|m| m < l.min) {
        return Err(r.invalid("size minimum must not be greater than maximum"));
    }
    Ok(())
}

fn check_counts(m: &Module, r: &Reader) -> Result<(), Error> {
    if m.funcs.len() > limits::MAX_FUNCTIONS as usize {
        return Err(r.invalid("too many functions"));
    }
    if m.tables.len() > limits::MAX_TABLES as usize {
        return Err(r.invalid("too many tables"));
    }
    if m.memories.len() > limits::MAX_MEMORIES as usize {
        return Err(r.invalid("too many memories"));
    }
    if m.globals.len() > limits::MAX_GLOBALS as usize {
        return Err(r.invalid("too many globals"));
    }
    if m.tags.len() > limits::MAX_TAGS as usize {
        return Err(r.invalid("too many tags"));
    }
    Ok(())
}
