//! Validacion de cuerpos de funcion (algoritmo del apendice de la especificacion, con referencias
//! tipadas, GC y excepciones). Pila de operandos y de control explicitas: sin recursion.

use crate::Error;
use crate::limits;
use crate::module::Module;
use crate::numsig::num_sig;
use crate::ops::{BlockType, Catch, Ext, MemArg, Op};
use crate::types::{self, CompositeType, FieldType, FuncType, HeapType, RefType, StorageType, ValType};

/// Tipo en la pila de validacion: desconocido (codigo inalcanzable), una referencia a un tipo de monton
/// desconocido, o un tipo de valor.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SType {
    Bot,
    BotRef { nullable: bool },
    Val(ValType),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Func,
    Block,
    Loop,
    If,
    Else,
    TryTable,
    Try,
    Catch,
    CatchAll,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Ctrl {
    pub kind: Kind,
    pub bt: BlockType,
    pub height: usize,
    pub unreachable: bool,
    pub init_height: usize,
}

/// Funciones declaradas para `ref.func` (las que aparecen fuera de los cuerpos de funcion).
pub(crate) struct DeclaredFuncs {
    bits: Vec<u64>,
}

impl DeclaredFuncs {
    pub(crate) fn new(n: usize) -> DeclaredFuncs {
        DeclaredFuncs { bits: vec![0; n.div_ceil(64)] }
    }
    pub(crate) fn insert(&mut self, f: u32) {
        if let Some(w) = self.bits.get_mut(f as usize / 64) {
            *w |= 1 << (f % 64);
        }
    }
    pub(crate) fn contains(&self, f: u32) -> bool {
        self.bits.get(f as usize / 64).is_some_and(|w| w & (1 << (f % 64)) != 0)
    }
}

pub(crate) struct FuncValidator<'a> {
    pub m: &'a Module,
    refs: &'a DeclaredFuncs,
    /// Tipos de parametros y locales.
    pub locals: Vec<ValType>,
    inits: Vec<bool>,
    init_stack: Vec<u32>,
    pub stack: Vec<SType>,
    pub ctrls: Vec<Ctrl>,
    /// Resultados de la funcion (para `return`).
    results: &'a [ValType],
    /// Offset de la instruccion actual (para los errores).
    pub at: usize,
    /// Usa excepciones heredadas (`try`, `catch`, `delegate`, `rethrow`).
    pub legacy_eh: bool,
    /// Usa las de la propuesta final (`try_table`, `throw_ref`, `exnref`): no se pueden mezclar.
    pub standard_eh: bool,
}

/// Si un tipo de valor nombra `exn` o `noexn`.
pub(crate) fn mentions_exn(v: ValType) -> bool {
    matches!(v, ValType::Ref(RefType { heap: HeapType::Exn | HeapType::NoExn, .. }))
}

fn empty() -> &'static [ValType] {
    &[]
}

impl<'a> FuncValidator<'a> {
    pub(crate) fn new(m: &'a Module, refs: &'a DeclaredFuncs, type_idx: u32, locals: &[(u32, ValType)]) -> Result<FuncValidator<'a>, Error> {
        let ft = m.types.get(type_idx as usize).and_then(|t| t.func()).ok_or(Error::invalid(0, "unknown type"))?;
        let mut lt = ft.params.clone();
        let mut inits = vec![true; lt.len()];
        for &(n, t) in locals {
            for _ in 0..n {
                lt.push(t);
                inits.push(t.defaultable());
            }
        }
        let mut v = FuncValidator {
            m,
            refs,
            locals: lt,
            inits,
            init_stack: Vec::new(),
            stack: Vec::new(),
            ctrls: Vec::new(),
            results: &ft.results,
            at: 0,
            legacy_eh: false,
            standard_eh: false,
        };
        v.standard_eh = v.locals.iter().any(|t| mentions_exn(*t));
        v.ctrls.push(Ctrl { kind: Kind::Func, bt: BlockType::Func(type_idx), height: 0, unreachable: false, init_height: 0 });
        Ok(v)
    }

    fn err(&self, msg: &'static str) -> Error {
        Error::invalid(self.at, msg)
    }

    // ---------- tipos ----------

    fn func_type(&self, idx: u32) -> Result<&'a FuncType, Error> {
        self.m.types.get(idx as usize).and_then(|t| t.func()).ok_or(self.err("unknown type"))
    }

    fn check_heap(&self, h: HeapType) -> Result<(), Error> {
        match h {
            HeapType::Concrete(i) if i as usize >= self.m.types.len() => Err(self.err("unknown type")),
            _ => Ok(()),
        }
    }

    fn check_val(&self, v: ValType) -> Result<(), Error> {
        match v {
            ValType::Ref(r) => self.check_heap(r.heap),
            _ => Ok(()),
        }
    }

    pub(crate) fn bt_params(&self, bt: &BlockType) -> &'a [ValType] {
        match bt {
            BlockType::Func(i) => self.m.types.get(*i as usize).and_then(|t| t.func()).map(|f| &f.params[..]).unwrap_or(empty()),
            _ => empty(),
        }
    }

    pub(crate) fn bt_results(&self, bt: &BlockType) -> Vec<ValType> {
        match bt {
            BlockType::Empty => Vec::new(),
            BlockType::Val(v) => vec![*v],
            BlockType::Func(i) => self.m.types.get(*i as usize).and_then(|t| t.func()).map(|f| f.results.clone()).unwrap_or_default(),
        }
    }

    /// Tipos de la etiqueta de un marco: los parametros en un bucle, los resultados en el resto.
    pub(crate) fn label_types(&self, c: &Ctrl) -> Vec<ValType> {
        if c.kind == Kind::Loop { self.bt_params(&c.bt).to_vec() } else { self.bt_results(&c.bt) }
    }

    fn sub(&self, a: SType, b: ValType) -> bool {
        match a {
            SType::Bot => true,
            SType::BotRef { nullable } => match b {
                ValType::Ref(r) => r.nullable || !nullable,
                _ => false,
            },
            SType::Val(v) => types::val_subtype(&self.m.types, v, b),
        }
    }

    // ---------- pila ----------

    fn push(&mut self, t: ValType) -> Result<(), Error> {
        self.push_s(SType::Val(t))
    }

    fn push_s(&mut self, t: SType) -> Result<(), Error> {
        if self.stack.len() >= limits::MAX_OPERAND_STACK {
            return Err(self.err("operand stack too deep"));
        }
        self.stack.push(t);
        Ok(())
    }

    fn pushes(&mut self, ts: &[ValType]) -> Result<(), Error> {
        for &t in ts {
            self.push(t)?;
        }
        Ok(())
    }

    fn pop_any(&mut self) -> Result<SType, Error> {
        let c = self.ctrls.last().ok_or(self.err("type mismatch"))?;
        if self.stack.len() == c.height {
            if c.unreachable {
                return Ok(SType::Bot);
            }
            return Err(self.err("type mismatch"));
        }
        Ok(self.stack.pop().unwrap_or(SType::Bot))
    }

    fn pop(&mut self, t: ValType) -> Result<SType, Error> {
        let a = self.pop_any()?;
        if !self.sub(a, t) {
            return Err(self.err("type mismatch"));
        }
        Ok(a)
    }

    fn pops(&mut self, ts: &[ValType]) -> Result<(), Error> {
        for &t in ts.iter().rev() {
            self.pop(t)?;
        }
        Ok(())
    }

    /// Saca una referencia: tipo de monton (`None` si es desconocido) y nulabilidad.
    fn pop_ref(&mut self) -> Result<(Option<HeapType>, bool), Error> {
        match self.pop_any()? {
            SType::Bot => Ok((None, false)),
            SType::BotRef { nullable } => Ok((None, nullable)),
            SType::Val(ValType::Ref(r)) => Ok((Some(r.heap), r.nullable)),
            SType::Val(_) => Err(self.err("type mismatch")),
        }
    }

    fn push_ref(&mut self, heap: Option<HeapType>, nullable: bool) -> Result<(), Error> {
        match heap {
            Some(h) => self.push(ValType::Ref(RefType { nullable, heap: h })),
            None => self.push_s(SType::BotRef { nullable }),
        }
    }

    fn push_ctrl(&mut self, kind: Kind, bt: BlockType) -> Result<(), Error> {
        if self.ctrls.len() >= limits::MAX_BLOCK_DEPTH {
            return Err(self.err("nesting too deep"));
        }
        let c = Ctrl { kind, bt, height: self.stack.len(), unreachable: false, init_height: self.init_stack.len() };
        self.ctrls.push(c);
        let p = self.bt_params(&bt);
        self.pushes(p)
    }

    fn pop_ctrl(&mut self) -> Result<Ctrl, Error> {
        let c = *self.ctrls.last().ok_or(self.err("unexpected end"))?;
        let r = self.bt_results(&c.bt);
        self.pops(&r)?;
        if self.stack.len() != c.height {
            return Err(self.err("type mismatch"));
        }
        // Las locales inicializadas dentro del bloque vuelven a no estarlo.
        while self.init_stack.len() > c.init_height {
            if let Some(i) = self.init_stack.pop() {
                self.inits[i as usize] = false;
            }
        }
        self.ctrls.pop();
        Ok(c)
    }

    fn unreachable(&mut self) {
        if let Some(c) = self.ctrls.last_mut() {
            self.stack.truncate(c.height);
            c.unreachable = true;
        }
    }

    pub(crate) fn label(&self, l: u32) -> Result<Ctrl, Error> {
        let n = self.ctrls.len();
        if l as usize >= n {
            return Err(self.err("unknown label"));
        }
        Ok(self.ctrls[n - 1 - l as usize])
    }

    fn check_block_type(&self, bt: BlockType) -> Result<(), Error> {
        match bt {
            BlockType::Empty => Ok(()),
            BlockType::Val(v) => self.check_val(v),
            BlockType::Func(i) => self.func_type(i).map(|_| ()),
        }
    }

    // ---------- contexto del modulo ----------

    fn table(&self, t: u32) -> Result<types::TableType, Error> {
        self.m.tables.get(t as usize).map(|t| t.ty).ok_or(self.err("unknown table"))
    }

    fn table_idx(&self, t: u32) -> Result<ValType, Error> {
        Ok(if self.table(t)?.table64 { ValType::I64 } else { ValType::I32 })
    }

    fn mem(&self, m: u32) -> Result<types::MemoryType, Error> {
        self.m.memories.get(m as usize).copied().ok_or(self.err("unknown memory"))
    }

    fn mem_idx(&self, m: u32) -> Result<ValType, Error> {
        Ok(if self.mem(m)?.memory64 { ValType::I64 } else { ValType::I32 })
    }

    fn memarg(&self, a: &MemArg, natural: u32) -> Result<ValType, Error> {
        let mt = self.mem(a.mem)?;
        if a.align > natural {
            return Err(self.err("alignment must not be larger than natural"));
        }
        if !mt.memory64 && a.offset > u32::MAX as u64 {
            return Err(self.err("offset out of range"));
        }
        Ok(if mt.memory64 { ValType::I64 } else { ValType::I32 })
    }

    fn data_count(&self, d: u32) -> Result<(), Error> {
        match self.m.data_count {
            None => Err(self.err("data count section required")),
            Some(n) if d >= n => Err(self.err("unknown data segment")),
            Some(_) => Ok(()),
        }
    }

    fn elem(&self, e: u32) -> Result<RefType, Error> {
        self.m.elems.get(e as usize).map(|s| s.ty).ok_or(self.err("unknown elem segment"))
    }

    fn tag_params(&self, t: u32) -> Result<&'a [ValType], Error> {
        let tag = self.m.tags.get(t as usize).ok_or(self.err("unknown tag"))?;
        Ok(&self.func_type(tag.type_index)?.params)
    }

    fn struct_fields(&self, t: u32) -> Result<&'a [FieldType], Error> {
        match self.m.types.get(t as usize).map(|t| &t.composite) {
            Some(CompositeType::Struct(f)) => Ok(f),
            Some(_) => Err(self.err("type mismatch")),
            None => Err(self.err("unknown type")),
        }
    }

    fn array_field(&self, t: u32) -> Result<FieldType, Error> {
        match self.m.types.get(t as usize).map(|t| &t.composite) {
            Some(CompositeType::Array(f)) => Ok(*f),
            Some(_) => Err(self.err("type mismatch")),
            None => Err(self.err("unknown type")),
        }
    }

    fn concrete(t: u32, nullable: bool) -> ValType {
        ValType::Ref(RefType { nullable, heap: HeapType::Concrete(t) })
    }

    fn check_tail_results(&self, callee: &[ValType]) -> Result<(), Error> {
        if callee.len() != self.results.len() || !callee.iter().zip(self.results).all(|(a, b)| types::val_subtype(&self.m.types, *a, *b)) {
            return Err(self.err("type mismatch"));
        }
        Ok(())
    }

    /// Valida una instruccion. Devuelve `true` cuando cierra el cuerpo de la funcion.
    pub(crate) fn op(&mut self, op: &Op) -> Result<bool, Error> {
        use ValType::{F32, F64, I32, I64, V128};
        let exn_heap = |h: HeapType| matches!(h, HeapType::Exn | HeapType::NoExn);
        match op {
            Op::Try(bt) => {
                self.legacy_eh = true;
                if let BlockType::Val(t) = bt {
                    self.standard_eh |= mentions_exn(*t);
                }
            }
            Op::Catch(_) | Op::CatchAll | Op::Delegate(_) | Op::Rethrow(_) => self.legacy_eh = true,
            Op::TryTable(..) | Op::ThrowRef => self.standard_eh = true,
            Op::Block(BlockType::Val(t)) | Op::Loop(BlockType::Val(t)) | Op::If(BlockType::Val(t)) | Op::SelectT(t) if mentions_exn(*t) => {
                self.standard_eh = true
            }
            Op::RefNull(h) if exn_heap(*h) => self.standard_eh = true,
            Op::RefTest(r) | Op::RefCast(r) if exn_heap(r.heap) => self.standard_eh = true,
            Op::BrOnCast { from, to, .. } | Op::BrOnCastFail { from, to, .. } if exn_heap(from.heap) || exn_heap(to.heap) => self.standard_eh = true,
            _ => {}
        }
        match op {
            Op::Unreachable => self.unreachable(),
            Op::Nop => {}
            Op::Block(bt) | Op::Loop(bt) | Op::Try(bt) => {
                self.check_block_type(*bt)?;
                let p = self.bt_params(bt);
                self.pops(p)?;
                let k = match op {
                    Op::Block(_) => Kind::Block,
                    Op::Loop(_) => Kind::Loop,
                    _ => Kind::Try,
                };
                self.push_ctrl(k, *bt)?;
            }
            Op::If(bt) => {
                self.check_block_type(*bt)?;
                self.pop(I32)?;
                let p = self.bt_params(bt);
                self.pops(p)?;
                self.push_ctrl(Kind::If, *bt)?;
            }
            Op::Else => {
                let c = self.pop_ctrl()?;
                if c.kind != Kind::If {
                    return Err(self.err("else without if"));
                }
                self.push_ctrl(Kind::Else, c.bt)?;
            }
            Op::End => {
                let c = self.pop_ctrl()?;
                if c.kind == Kind::If {
                    // `if` sin `else`: la rama vacia debe dar los resultados a partir de los parametros.
                    let p = self.bt_params(&c.bt).to_vec();
                    let r = self.bt_results(&c.bt);
                    if p.len() != r.len() || !p.iter().zip(&r).all(|(a, b)| types::val_subtype(&self.m.types, *a, *b)) {
                        return Err(self.err("type mismatch"));
                    }
                }
                if c.kind == Kind::Func {
                    return Ok(true);
                }
                let r = self.bt_results(&c.bt);
                self.pushes(&r)?;
            }
            Op::TryTable(bt, catches) => {
                self.check_block_type(*bt)?;
                for c in catches {
                    self.check_catch(c)?;
                }
                let p = self.bt_params(bt);
                self.pops(p)?;
                self.push_ctrl(Kind::TryTable, *bt)?;
            }
            Op::Throw(t) => {
                let p = self.tag_params(*t)?;
                self.pops(p)?;
                self.unreachable();
            }
            Op::ThrowRef => {
                self.pop(ValType::Ref(RefType::EXNREF))?;
                self.unreachable();
            }
            Op::Catch(t) => {
                let p = self.tag_params(*t)?;
                let c = self.pop_ctrl()?;
                if c.kind != Kind::Try && c.kind != Kind::Catch {
                    return Err(self.err("catch without try"));
                }
                self.push_ctrl(Kind::Catch, c.bt)?;
                // `push_ctrl` empuja los parametros del bloque; en un `catch` la pila empieza con los de la etiqueta.
                let n = self.bt_params(&c.bt).len();
                let h = self.stack.len() - n;
                self.stack.truncate(h);
                self.pushes(p)?;
            }
            Op::CatchAll => {
                let c = self.pop_ctrl()?;
                if c.kind != Kind::Try && c.kind != Kind::Catch {
                    return Err(self.err("catch_all without try"));
                }
                self.push_ctrl(Kind::CatchAll, c.bt)?;
                let n = self.bt_params(&c.bt).len();
                let h = self.stack.len() - n;
                self.stack.truncate(h);
            }
            Op::Delegate(l) => {
                let c = self.pop_ctrl()?;
                if c.kind != Kind::Try {
                    return Err(self.err("delegate without try"));
                }
                self.label(*l)?;
                let r = self.bt_results(&c.bt);
                self.pushes(&r)?;
            }
            Op::Rethrow(l) => {
                let c = self.label(*l)?;
                if c.kind != Kind::Catch && c.kind != Kind::CatchAll {
                    return Err(self.err("invalid rethrow label"));
                }
                self.unreachable();
            }
            Op::Br(l) => {
                let c = self.label(*l)?;
                let t = self.label_types(&c);
                self.pops(&t)?;
                self.unreachable();
            }
            Op::BrIf(l) => {
                self.pop(I32)?;
                let c = self.label(*l)?;
                let t = self.label_types(&c);
                self.pops(&t)?;
                self.pushes(&t)?;
            }
            Op::BrTable(ls, d) => {
                self.pop(I32)?;
                let dc = self.label(*d)?;
                let arity = self.label_types(&dc).len();
                for l in ls {
                    let c = self.label(*l)?;
                    let t = self.label_types(&c);
                    if t.len() != arity {
                        return Err(self.err("type mismatch"));
                    }
                    // Comprueba los valores y los devuelve tal cual (cada destino ve la misma pila).
                    let mut got = Vec::with_capacity(t.len());
                    for &x in t.iter().rev() {
                        got.push(self.pop(x)?);
                    }
                    for s in got.into_iter().rev() {
                        self.push_s(s)?;
                    }
                }
                let t = self.label_types(&dc);
                self.pops(&t)?;
                self.unreachable();
            }
            Op::Return => {
                let r = self.results;
                self.pops(r)?;
                self.unreachable();
            }
            Op::Call(f) => {
                let ft = self.m.func_type(*f).ok_or(self.err("unknown function"))?;
                self.pops(&ft.params)?;
                self.pushes(&ft.results)?;
            }
            Op::ReturnCall(f) => {
                let ft = self.m.func_type(*f).ok_or(self.err("unknown function"))?;
                self.check_tail_results(&ft.results)?;
                self.pops(&ft.params)?;
                self.unreachable();
            }
            Op::CallIndirect { ty, table } | Op::ReturnCallIndirect { ty, table } => {
                let tt = self.table(*table)?;
                if !types::ref_subtype(&self.m.types, tt.elem, RefType::FUNCREF) {
                    return Err(self.err("type mismatch"));
                }
                let ft = self.func_type(*ty)?;
                self.pop(if tt.table64 { I64 } else { I32 })?;
                if matches!(op, Op::ReturnCallIndirect { .. }) {
                    self.check_tail_results(&ft.results)?;
                    self.pops(&ft.params)?;
                    self.unreachable();
                } else {
                    self.pops(&ft.params)?;
                    self.pushes(&ft.results)?;
                }
            }
            Op::CallRef(t) | Op::ReturnCallRef(t) => {
                let ft = self.func_type(*t)?;
                self.pop(Self::concrete(*t, true))?;
                if matches!(op, Op::ReturnCallRef(_)) {
                    self.check_tail_results(&ft.results)?;
                    self.pops(&ft.params)?;
                    self.unreachable();
                } else {
                    self.pops(&ft.params)?;
                    self.pushes(&ft.results)?;
                }
            }
            Op::Drop => {
                self.pop_any()?;
            }
            Op::Select => {
                self.pop(I32)?;
                let a = self.pop_any()?;
                let b = self.pop_any()?;
                let num = |t: SType| matches!(t, SType::Bot | SType::Val(I32 | I64 | F32 | F64 | V128));
                if !num(a) || !num(b) {
                    return Err(self.err("type mismatch"));
                }
                if a != b && a != SType::Bot && b != SType::Bot {
                    return Err(self.err("type mismatch"));
                }
                self.push_s(if a == SType::Bot { b } else { a })?;
            }
            Op::SelectT(t) => {
                self.check_val(*t)?;
                self.pop(I32)?;
                self.pop(*t)?;
                self.pop(*t)?;
                self.push(*t)?;
            }
            Op::LocalGet(i) => {
                let t = *self.locals.get(*i as usize).ok_or(self.err("unknown local"))?;
                if !self.inits[*i as usize] {
                    return Err(self.err("uninitialized local"));
                }
                self.push(t)?;
            }
            Op::LocalSet(i) | Op::LocalTee(i) => {
                let t = *self.locals.get(*i as usize).ok_or(self.err("unknown local"))?;
                self.pop(t)?;
                if !self.inits[*i as usize] {
                    self.inits[*i as usize] = true;
                    self.init_stack.push(*i);
                }
                if matches!(op, Op::LocalTee(_)) {
                    self.push(t)?;
                }
            }
            Op::GlobalGet(g) => {
                let t = self.m.globals.get(*g as usize).ok_or(self.err("unknown global"))?.ty;
                self.push(t.val)?;
            }
            Op::GlobalSet(g) => {
                let t = self.m.globals.get(*g as usize).ok_or(self.err("unknown global"))?.ty;
                if !t.mutable {
                    return Err(self.err("global is immutable"));
                }
                self.pop(t.val)?;
            }
            Op::TableGet(t) => {
                let tt = self.table(*t)?;
                self.pop(self.table_idx(*t)?)?;
                self.push(ValType::Ref(tt.elem))?;
            }
            Op::TableSet(t) => {
                let tt = self.table(*t)?;
                self.pop(ValType::Ref(tt.elem))?;
                self.pop(self.table_idx(*t)?)?;
            }
            Op::TableSize(t) => {
                let it = self.table_idx(*t)?;
                self.push(it)?;
            }
            Op::TableGrow(t) => {
                let tt = self.table(*t)?;
                let it = self.table_idx(*t)?;
                self.pop(it)?;
                self.pop(ValType::Ref(tt.elem))?;
                self.push(it)?;
            }
            Op::TableFill(t) => {
                let tt = self.table(*t)?;
                let it = self.table_idx(*t)?;
                self.pop(it)?;
                self.pop(ValType::Ref(tt.elem))?;
                self.pop(it)?;
            }
            Op::TableCopy { dst, src } => {
                let d = self.table(*dst)?;
                let s = self.table(*src)?;
                if !types::ref_subtype(&self.m.types, s.elem, d.elem) {
                    return Err(self.err("type mismatch"));
                }
                let n = if d.table64 && s.table64 { I64 } else { I32 };
                self.pop(n)?;
                self.pop(if s.table64 { I64 } else { I32 })?;
                self.pop(if d.table64 { I64 } else { I32 })?;
            }
            Op::TableInit { elem, table } => {
                let tt = self.table(*table)?;
                let et = self.elem(*elem)?;
                if !types::ref_subtype(&self.m.types, et, tt.elem) {
                    return Err(self.err("type mismatch"));
                }
                self.pop(I32)?;
                self.pop(I32)?;
                self.pop(if tt.table64 { I64 } else { I32 })?;
            }
            Op::ElemDrop(e) => {
                self.elem(*e)?;
            }
            Op::Load(code, a) => {
                let (nat, t) = load_info(*code);
                let it = self.memarg(a, nat)?;
                self.pop(it)?;
                self.push(t)?;
            }
            Op::Store(code, a) => {
                let (nat, t) = store_info(*code);
                let it = self.memarg(a, nat)?;
                self.pop(t)?;
                self.pop(it)?;
            }
            Op::Atomic(sub, a) => {
                use crate::ops::AtomicKind as K;
                let (kind, n, t) = crate::ops::atomic_info(*sub);
                let it = self.memarg(a, n.trailing_zeros())?;
                if a.align != n.trailing_zeros() {
                    return Err(self.err("atomic alignment must be natural"));
                }
                match kind {
                    K::Notify => {
                        self.pop(I32)?;
                        self.pop(it)?;
                        self.push(I32)?;
                    }
                    K::Wait => {
                        self.pop(I64)?;
                        self.pop(t)?;
                        self.pop(it)?;
                        self.push(I32)?;
                    }
                    K::Load => {
                        self.pop(it)?;
                        self.push(t)?;
                    }
                    K::Store => {
                        self.pop(t)?;
                        self.pop(it)?;
                    }
                    K::Rmw(_) => {
                        self.pop(t)?;
                        self.pop(it)?;
                        self.push(t)?;
                    }
                    K::Cmpxchg => {
                        self.pop(t)?;
                        self.pop(t)?;
                        self.pop(it)?;
                        self.push(t)?;
                    }
                }
            }
            Op::AtomicFence => {}
            Op::MemorySize(m) => {
                let it = self.mem_idx(*m)?;
                self.push(it)?;
            }
            Op::MemoryGrow(m) => {
                let it = self.mem_idx(*m)?;
                self.pop(it)?;
                self.push(it)?;
            }
            Op::MemoryFill(m) => {
                let it = self.mem_idx(*m)?;
                self.pop(it)?;
                self.pop(I32)?;
                self.pop(it)?;
            }
            Op::MemoryCopy { dst, src } => {
                let d = self.mem_idx(*dst)?;
                let s = self.mem_idx(*src)?;
                self.pop(if d == I64 && s == I64 { I64 } else { I32 })?;
                self.pop(s)?;
                self.pop(d)?;
            }
            Op::MemoryInit { data, mem } => {
                let it = self.mem_idx(*mem)?;
                self.data_count(*data)?;
                self.pop(I32)?;
                self.pop(I32)?;
                self.pop(it)?;
            }
            Op::DataDrop(d) => self.data_count(*d)?,
            Op::I32Const(_) => self.push(I32)?,
            Op::I64Const(_) => self.push(I64)?,
            Op::F32Const(_) => self.push(F32)?,
            Op::F64Const(_) => self.push(F64)?,
            Op::V128Const(_) => self.push(V128)?,
            Op::Num(code) => {
                let s = num_sig(*code).ok_or(self.err("illegal opcode"))?;
                self.pops(s.params)?;
                self.push(s.result)?;
            }
            Op::RefNull(h) => {
                self.check_heap(*h)?;
                self.push(ValType::Ref(RefType { nullable: true, heap: *h }))?;
            }
            Op::RefIsNull => {
                self.pop_ref()?;
                self.push(I32)?;
            }
            Op::RefFunc(f) => {
                let t = *self.m.funcs.get(*f as usize).ok_or(self.err("unknown function"))?;
                if !self.refs.contains(*f) {
                    return Err(self.err("undeclared function reference"));
                }
                self.push(Self::concrete(t, false))?;
            }
            Op::RefEq => {
                let eq = ValType::Ref(RefType { nullable: true, heap: HeapType::Eq });
                self.pop(eq)?;
                self.pop(eq)?;
                self.push(I32)?;
            }
            Op::RefAsNonNull => {
                let (h, _) = self.pop_ref()?;
                self.push_ref(h, false)?;
            }
            Op::BrOnNull(l) => {
                let (h, _) = self.pop_ref()?;
                let c = self.label(*l)?;
                let t = self.label_types(&c);
                self.pops(&t)?;
                self.pushes(&t)?;
                self.push_ref(h, false)?;
            }
            Op::BrOnNonNull(l) => {
                let (h, _) = self.pop_ref()?;
                let c = self.label(*l)?;
                let t = self.label_types(&c);
                let Some((last, rest)) = t.split_last() else { return Err(self.err("type mismatch")) };
                let nn = match h {
                    Some(h) => SType::Val(ValType::Ref(RefType { nullable: false, heap: h })),
                    None => SType::BotRef { nullable: false },
                };
                if !self.sub(nn, *last) {
                    return Err(self.err("type mismatch"));
                }
                self.pops(rest)?;
                self.pushes(rest)?;
            }
            Op::SimdLoad(n, a) => {
                let it = self.memarg(a, simd_load_natural(*n))?;
                self.pop(it)?;
                self.push(V128)?;
            }
            Op::SimdStore(a) => {
                let it = self.memarg(a, 4)?;
                self.pop(V128)?;
                self.pop(it)?;
            }
            Op::SimdLoadLane(n, a, lane) | Op::SimdStoreLane(n, a, lane) => {
                let k = (n - 84) % 4; // 8, 16, 32, 64 bits
                if *lane as u32 >= 16 >> k {
                    return Err(self.err("invalid lane index"));
                }
                let it = self.memarg(a, k as u32)?;
                self.pop(V128)?;
                self.pop(it)?;
                if *n < 88 {
                    self.push(V128)?;
                }
            }
            Op::SimdExtract(n, lane) | Op::SimdReplace(n, lane) => {
                let (lanes, t) = lane_info(*n);
                if *lane >= lanes {
                    return Err(self.err("invalid lane index"));
                }
                if matches!(op, Op::SimdReplace(..)) {
                    self.pop(t)?;
                    self.pop(V128)?;
                    self.push(V128)?;
                } else {
                    self.pop(V128)?;
                    self.push(t)?;
                }
            }
            Op::Shuffle(l) => {
                if l.iter().any(|&x| x >= 32) {
                    return Err(self.err("invalid lane index"));
                }
                self.pop(V128)?;
                self.pop(V128)?;
                self.push(V128)?;
            }
            _ => self.gc_op(op)?,
        }
        Ok(false)
    }

    fn check_catch(&self, c: &Catch) -> Result<(), Error> {
        let exn = ValType::Ref(RefType { nullable: false, heap: HeapType::Exn });
        let (params, with_ref, label): (&[ValType], bool, u32) = match *c {
            Catch::Tag { tag, label } => (self.tag_params(tag)?, false, label),
            Catch::TagRef { tag, label } => (self.tag_params(tag)?, true, label),
            Catch::All { label } => (&[], false, label),
            Catch::AllRef { label } => (&[], true, label),
        };
        let lc = self.label(label)?;
        let lt = self.label_types(&lc);
        let mut got = params.to_vec();
        if with_ref {
            got.push(exn);
        }
        if got.len() != lt.len() || !got.iter().zip(&lt).all(|(a, b)| types::val_subtype(&self.m.types, *a, *b)) {
            return Err(self.err("type mismatch"));
        }
        Ok(())
    }

    fn gc_op(&mut self, op: &Op) -> Result<(), Error> {
        use ValType::I32;
        let tys = &self.m.types;
        match op {
            Op::StructNew(t) => {
                let f = self.struct_fields(*t)?;
                for fld in f.iter().rev() {
                    self.pop(fld.storage.unpacked())?;
                }
                self.push(Self::concrete(*t, false))?;
            }
            Op::StructNewDefault(t) => {
                let f = self.struct_fields(*t)?;
                if f.iter().any(|x| !x.storage.unpacked().defaultable()) {
                    return Err(self.err("field type is not defaultable"));
                }
                self.push(Self::concrete(*t, false))?;
            }
            Op::StructGet { ty, field, ext } => {
                let f = *self.struct_fields(*ty)?.get(*field as usize).ok_or(self.err("unknown field"))?;
                let packed = !matches!(f.storage, StorageType::Val(_));
                if packed == (*ext == Ext::None) {
                    return Err(self.err("type mismatch"));
                }
                self.pop(Self::concrete(*ty, true))?;
                self.push(f.storage.unpacked())?;
            }
            Op::StructSet { ty, field } => {
                let f = *self.struct_fields(*ty)?.get(*field as usize).ok_or(self.err("unknown field"))?;
                if !f.mutable {
                    return Err(self.err("field is immutable"));
                }
                self.pop(f.storage.unpacked())?;
                self.pop(Self::concrete(*ty, true))?;
            }
            Op::ArrayNew(t) => {
                let f = self.array_field(*t)?;
                self.pop(I32)?;
                self.pop(f.storage.unpacked())?;
                self.push(Self::concrete(*t, false))?;
            }
            Op::ArrayNewDefault(t) => {
                let f = self.array_field(*t)?;
                if !f.storage.unpacked().defaultable() {
                    return Err(self.err("array type is not defaultable"));
                }
                self.pop(I32)?;
                self.push(Self::concrete(*t, false))?;
            }
            Op::ArrayNewFixed(t, n) => {
                let f = self.array_field(*t)?;
                if *n > limits::MAX_ARRAY_NEW_FIXED {
                    return Err(self.err("array.new_fixed too long"));
                }
                for _ in 0..*n {
                    self.pop(f.storage.unpacked())?;
                }
                self.push(Self::concrete(*t, false))?;
            }
            Op::ArrayNewData(t, d) | Op::ArrayInitData(t, d) => {
                let f = self.array_field(*t)?;
                if f.storage.unpacked().is_ref() {
                    return Err(self.err("array type is not numeric or vector"));
                }
                self.data_count(*d)?;
                self.pop(I32)?;
                self.pop(I32)?;
                if let Op::ArrayInitData(..) = op {
                    if !f.mutable {
                        return Err(self.err("array is immutable"));
                    }
                    self.pop(I32)?;
                    self.pop(Self::concrete(*t, true))?;
                } else {
                    self.push(Self::concrete(*t, false))?;
                }
            }
            Op::ArrayNewElem(t, e) | Op::ArrayInitElem(t, e) => {
                let f = self.array_field(*t)?;
                let et = self.elem(*e)?;
                if !types::storage_subtype(tys, StorageType::Val(ValType::Ref(et)), f.storage) {
                    return Err(self.err("type mismatch"));
                }
                self.pop(I32)?;
                self.pop(I32)?;
                if let Op::ArrayInitElem(..) = op {
                    if !f.mutable {
                        return Err(self.err("array is immutable"));
                    }
                    self.pop(I32)?;
                    self.pop(Self::concrete(*t, true))?;
                } else {
                    self.push(Self::concrete(*t, false))?;
                }
            }
            Op::ArrayGet(t, ext) => {
                let f = self.array_field(*t)?;
                let packed = !matches!(f.storage, StorageType::Val(_));
                if packed == (*ext == Ext::None) {
                    return Err(self.err("type mismatch"));
                }
                self.pop(I32)?;
                self.pop(Self::concrete(*t, true))?;
                self.push(f.storage.unpacked())?;
            }
            Op::ArraySet(t) => {
                let f = self.array_field(*t)?;
                if !f.mutable {
                    return Err(self.err("array is immutable"));
                }
                self.pop(f.storage.unpacked())?;
                self.pop(I32)?;
                self.pop(Self::concrete(*t, true))?;
            }
            Op::ArrayLen => {
                self.pop(ValType::Ref(RefType { nullable: true, heap: HeapType::Array }))?;
                self.push(I32)?;
            }
            Op::ArrayFill(t) => {
                let f = self.array_field(*t)?;
                if !f.mutable {
                    return Err(self.err("array is immutable"));
                }
                self.pop(I32)?;
                self.pop(f.storage.unpacked())?;
                self.pop(I32)?;
                self.pop(Self::concrete(*t, true))?;
            }
            Op::ArrayCopy { dst, src } => {
                let d = self.array_field(*dst)?;
                let s = self.array_field(*src)?;
                if !d.mutable {
                    return Err(self.err("array is immutable"));
                }
                if !types::storage_subtype(tys, s.storage, d.storage) {
                    return Err(self.err("type mismatch"));
                }
                self.pop(I32)?;
                self.pop(I32)?;
                self.pop(Self::concrete(*src, true))?;
                self.pop(I32)?;
                self.pop(Self::concrete(*dst, true))?;
            }
            Op::RefTest(rt) | Op::RefCast(rt) => {
                self.check_heap(rt.heap)?;
                let top = types::top_of(tys, rt.heap);
                self.pop(ValType::Ref(RefType { nullable: true, heap: top }))?;
                if let Op::RefTest(_) = op {
                    self.push(I32)?;
                } else {
                    self.push(ValType::Ref(*rt))?;
                }
            }
            Op::BrOnCast { label, from, to } | Op::BrOnCastFail { label, from, to } => {
                self.check_heap(from.heap)?;
                self.check_heap(to.heap)?;
                if !types::ref_subtype(tys, *to, *from) {
                    return Err(self.err("type mismatch"));
                }
                let c = self.label(*label)?;
                let t = self.label_types(&c);
                let Some((last, rest)) = t.split_last() else { return Err(self.err("type mismatch")) };
                let diff = RefType { nullable: from.nullable && !to.nullable, heap: from.heap };
                let (branch, fall) = if let Op::BrOnCast { .. } = op { (*to, diff) } else { (diff, *to) };
                if !types::val_subtype(tys, ValType::Ref(branch), *last) {
                    return Err(self.err("type mismatch"));
                }
                self.pop(ValType::Ref(*from))?;
                self.pops(rest)?;
                self.pushes(rest)?;
                self.push(ValType::Ref(fall))?;
            }
            Op::AnyConvertExtern | Op::ExternConvertAny => {
                let (from, to) = if let Op::AnyConvertExtern = op { (HeapType::Extern, HeapType::Any) } else { (HeapType::Any, HeapType::Extern) };
                let a = self.pop(ValType::Ref(RefType { nullable: true, heap: from }))?;
                let nullable = match a {
                    SType::Val(ValType::Ref(r)) => r.nullable,
                    SType::BotRef { nullable } => nullable,
                    _ => false,
                };
                self.push(ValType::Ref(RefType { nullable, heap: to }))?;
            }
            Op::RefI31 => {
                self.pop(I32)?;
                self.push(ValType::Ref(RefType { nullable: false, heap: HeapType::I31 }))?;
            }
            Op::I31Get(_) => {
                self.pop(ValType::Ref(RefType { nullable: true, heap: HeapType::I31 }))?;
                self.push(I32)?;
            }
            _ => return Err(self.err("illegal opcode")),
        }
        Ok(())
    }
}

/// Alineacion natural (log2) y tipo de una carga escalar.
pub(crate) fn load_info(code: u8) -> (u32, ValType) {
    use ValType::{F32, F64, I32, I64};
    match code {
        0x28 => (2, I32),
        0x29 => (3, I64),
        0x2a => (2, F32),
        0x2b => (3, F64),
        0x2c | 0x2d => (0, I32),
        0x2e | 0x2f => (1, I32),
        0x30 | 0x31 => (0, I64),
        0x32 | 0x33 => (1, I64),
        _ => (2, I64),
    }
}

/// Alineacion natural (log2) y tipo de un almacen escalar.
pub(crate) fn store_info(code: u8) -> (u32, ValType) {
    use ValType::{F32, F64, I32, I64};
    match code {
        0x36 => (2, I32),
        0x37 => (3, I64),
        0x38 => (2, F32),
        0x39 => (3, F64),
        0x3a => (0, I32),
        0x3b => (1, I32),
        0x3c => (0, I64),
        0x3d => (1, I64),
        _ => (2, I64),
    }
}

pub(crate) fn simd_load_natural(n: u16) -> u32 {
    match n {
        0 => 4,
        1..=6 | 10 | 93 => 3,
        7 => 0,
        8 => 1,
        _ => 2,
    }
}

/// Carriles y tipo escalar de `extract_lane`/`replace_lane`.
pub(crate) fn lane_info(n: u16) -> (u8, ValType) {
    use ValType::{F32, F64, I32, I64};
    match n {
        21..=23 => (16, I32),
        24..=26 => (8, I32),
        27 | 28 => (4, I32),
        29 | 30 => (2, I64),
        31 | 32 => (4, F32),
        _ => (2, F64),
    }
}
