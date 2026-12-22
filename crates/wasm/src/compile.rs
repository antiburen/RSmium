//! Traduccion de un cuerpo ya validado a codigo de registros (`ins.rs`).
//!
//! Se lleva en tiempo de compilacion la pila de operandos: cada entrada tiene su ranura canonica (su
//! posicion en la pila) y su origen real, que puede ser esa ranura, una local o una constante. Asi
//! `local.get` y las constantes no generan copias: quien las consume lee la local o usa la variante con
//! inmediato. Antes de que el origen pueda cambiar (un `local.set` de esa local, la entrada a un bloque)
//! se materializa en su ranura. En los puntos de union (fin de bloque, destinos de salto) los valores
//! estan siempre en sus ranuras canonicas.

use crate::Error;
use crate::gc::GcOp;
use crate::ins::{self, ATOMIC_K, CmpOp, Cold, Ins, M};
use crate::module::{FuncBody, Module};
use crate::numsig::{SIMD, num_sig};
use crate::ops::{self, BlockType, Catch, Op};
use crate::reader::Reader;
use crate::types::ValType;

pub(crate) const NONE: u32 = u32::MAX;

/// Datos de las instrucciones poco frecuentes.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Side {
    CallIndirect {
        ty: u32,
        table: u32,
        idx: u32,
    },
    CallRef {
        r: u32,
    },
    Mem {
        mem: u32,
        off: u64,
        lane: u8,
    },
    /// Prueba de tipo de una referencia (`ref.test`, `ref.cast`, `br_on_cast`).
    Cast {
        nullable: bool,
        heap: crate::types::HeapType,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum HKind {
    /// Clausula de `try_table`: la carga (y el `exnref`) van a `dst` y se salta a `target`.
    Catch { tag: u32, with_ref: bool, dst: u32, target: u32 },
    /// `catch` heredado: la carga va a `dst`, la excepcion a la ranura `exn` (para `rethrow`).
    Legacy { tag: u32, dst: u32, exn: u32, target: u32 },
    /// `delegate`: se sigue buscando en el grupo `target` (o fuera de la funcion con `NONE`).
    Delegate { target: u32 },
}

/// Manejador de excepciones: region `[start, end)` del codigo y grupo (el `try` al que pertenece).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Handler {
    pub start: u32,
    pub end: u32,
    pub group: u32,
    pub kind: HKind,
}

/// Funcion traducida.
#[derive(Debug, Default)]
pub(crate) struct Code {
    /// Rellenas hasta una potencia de dos.
    pub ins: Vec<Ins>,
    /// Instrucciones de verdad (sin el relleno).
    pub len: u32,
    pub param_slots: u32,
    /// Parametros y locales.
    pub local_slots: u32,
    pub frame_slots: u32,
    pub side: Vec<Side>,
    pub consts: Vec<u128>,
    /// En orden de anidamiento: el mas interno primero.
    pub handlers: Vec<Handler>,
    /// Grupo que contiene a cada grupo (`NONE` si ninguno).
    pub group_parent: Vec<u32>,
}

/// Condicion de un salto: una ranura o una comparacion ya fundida.
#[derive(Clone, Copy, Debug)]
enum Cond {
    Reg(u32),
    Eqz(u32),
    Cmp(CmpOp, u32, u32),
    CmpI(CmpOp, u32, u32),
    /// El i32 de la memoria 0 en `a + off`.
    Load(u32, u32),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Src {
    Temp,
    Local(u32),
    Const(u64),
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    src: Src,
    slot: u32,
    wide: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Func,
    Block,
    Loop,
    If,
    Else,
    TryTable,
    Try,
    Catch,
}

#[derive(Clone, Copy, Debug)]
enum Fixup {
    Ins(usize),
    Handler(usize),
}

struct Frame {
    kind: Kind,
    /// Entradas de la pila por debajo de los parametros del bloque.
    height: usize,
    /// Ranura donde empiezan los parametros/resultados.
    base: u32,
    params: Vec<bool>,
    results: Vec<bool>,
    /// Inicio (destino de los saltos de un bucle; inicio de la region de un `try`).
    start: u32,
    fixups: Vec<Fixup>,
    else_fix: Option<usize>,
    /// Ranura extra donde se guardan los parametros de un `if` (o `NONE`).
    save: u32,
    unreachable: bool,
    /// Grupo de manejadores (`try`, `try_table`) o `NONE`.
    group: u32,
    catches: Vec<Catch>,
    /// Ranura extra de la excepcion de un `catch` heredado.
    exn: u32,
    /// Fin de la region protegida de un `try` heredado (al llegar el primer `catch`).
    try_end: u32,
}

struct Tr<'a> {
    m: &'a Module,
    code: Code,
    stack: Vec<Entry>,
    frames: Vec<Frame>,
    local_slot: Vec<u32>,
    local_wide: Vec<bool>,
    /// Entradas que leen cada local (para no recorrer la pila en cada `local.set`).
    local_refs: Vec<u32>,
    max_slot: u32,
    /// Siguiente ranura extra (guardado de parametros de `if`, excepcion de un `catch` heredado): van
    /// entre las locales y los temporales, que empiezan en `temp_base`.
    extra: u32,
    temp_base: u32,
    /// (instruccion, ranura) cuyo destino se puede redirigir al `local.set` siguiente.
    patch: Option<(usize, u32)>,
    /// Primera instruccion despues de la ultima etiqueta: los saltos pueden llegar ahi, asi que
    /// las fusiones de varias instrucciones no tocan nada anterior.
    fence: usize,
    dead: u32,
    pending_local: Vec<(usize, u32)>,
}

#[cfg(test)]
thread_local! {
    /// Pruebas: traducir SIMD como antes (operandos copiados a ranuras seguidas, todo por
    /// `simd::exec`), para comparar con la traduccion de ranuras directas.
    pub(crate) static OLD_SIMD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn old_simd() -> bool {
    #[cfg(test)]
    return OLD_SIMD.with(|c| c.get());
    #[cfg(not(test))]
    false
}

fn wide(t: ValType) -> bool {
    t == ValType::V128
}

fn unsupported(at: usize) -> Error {
    Error::invalid(at, "GC instructions are not supported yet")
}

impl<'a> Tr<'a> {
    fn pc(&self) -> u32 {
        self.code.ins.len() as u32
    }

    fn emit(&mut self, i: Ins) -> usize {
        self.code.ins.push(i);
        self.code.ins.len() - 1
    }

    /// Emite una instruccion que deja un valor en `d`; si `d` es temporal se puede redirigir.
    fn emit_val(&mut self, i: Ins, d: u32) {
        let at = self.emit(i);
        self.patch = Some((at, d));
    }

    fn label_here(&mut self) {
        self.patch = None;
        self.fence = self.code.ins.len();
    }

    fn top_slot(&self) -> u32 {
        self.stack.last().map_or(self.temp_base, |e| e.slot + if e.wide { 2 } else { 1 })
    }

    fn push(&mut self, src: Src, wide: bool) -> u32 {
        let slot = self.top_slot();
        if let Src::Local(l) = src {
            self.local_refs[l as usize] += 1;
        }
        self.stack.push(Entry { src, slot, wide });
        self.max_slot = self.max_slot.max(slot + if wide { 2 } else { 1 });
        slot
    }

    fn push_temp(&mut self, wide: bool) -> u32 {
        self.push(Src::Temp, wide)
    }

    fn pop(&mut self) -> Entry {
        let e = self.stack.pop().unwrap_or(Entry { src: Src::Temp, slot: self.temp_base, wide: false });
        if let Src::Local(l) = e.src {
            self.local_refs[l as usize] -= 1;
        }
        e
    }

    /// Pone el valor de la entrada `i` en su ranura canonica.
    fn materialize(&mut self, i: usize) {
        let e = self.stack[i];
        match e.src {
            Src::Temp => {}
            Src::Local(l) => {
                let s = self.local_slot[l as usize];
                self.emit(if e.wide { Ins::Copy2 { d: e.slot, s } } else { Ins::Copy { d: e.slot, s } });
                self.local_refs[l as usize] -= 1;
            }
            Src::Const(v) => {
                self.emit(Ins::Const { d: e.slot, v });
            }
        }
        self.stack[i].src = Src::Temp;
        self.patch = None;
    }

    fn materialize_top(&mut self, n: usize) {
        let len = self.stack.len();
        for i in len.saturating_sub(n)..len {
            self.materialize(i);
        }
    }

    fn materialize_locals(&mut self) {
        for i in 0..self.stack.len() {
            if let Src::Local(_) = self.stack[i].src {
                self.materialize(i);
            }
        }
    }

    /// Ranura de donde leer una entrada ya sacada de la pila (materializa las constantes).
    fn src(&mut self, e: Entry) -> u32 {
        match e.src {
            Src::Temp => e.slot,
            Src::Local(l) => self.local_slot[l as usize],
            Src::Const(v) => {
                self.emit(Ins::Const { d: e.slot, v });
                e.slot
            }
        }
    }

    /// Saca `n` entradas, las materializa y devuelve la ranura de la primera.
    fn pop_materialized(&mut self, n: usize) -> u32 {
        self.materialize_top(n);
        let mut base = self.top_slot();
        for _ in 0..n {
            base = self.pop().slot;
        }
        base
    }

    fn extra_slot(&mut self, n: u32) -> u32 {
        let s = self.extra;
        self.extra += n;
        s
    }

    // ---------- bloques ----------

    fn bt(&self, bt: &BlockType) -> (Vec<bool>, Vec<bool>) {
        match bt {
            BlockType::Empty => (vec![], vec![]),
            BlockType::Val(v) => (vec![], vec![wide(*v)]),
            BlockType::Func(i) => match self.m.types.get(*i as usize).and_then(|t| t.func()) {
                Some(f) => (f.params.iter().map(|t| wide(*t)).collect(), f.results.iter().map(|t| wide(*t)).collect()),
                None => (vec![], vec![]),
            },
        }
    }

    fn push_frame(&mut self, kind: Kind, bt: &BlockType) {
        let (params, results) = self.bt(bt);
        // Los parametros pasan a sus ranuras y ninguna entrada puede seguir leyendo una local.
        self.materialize_locals();
        self.materialize_top(params.len());
        let height = self.stack.len() - params.len().min(self.stack.len());
        let base = self.stack.get(height).map_or(self.top_slot(), |e| e.slot);
        self.label_here();
        let start = self.pc();
        let parent = self.innermost_group();
        let group = if matches!(kind, Kind::Try | Kind::TryTable) {
            self.code.group_parent.push(parent);
            self.code.group_parent.len() as u32 - 1
        } else {
            NONE
        };
        self.frames.push(Frame {
            kind,
            height,
            base,
            params,
            results,
            start,
            fixups: vec![],
            else_fix: None,
            save: NONE,
            unreachable: false,
            group,
            catches: vec![],
            exn: NONE,
            try_end: 0,
        });
    }

    /// Grupo de manejadores que cubre el punto actual (el `try` o `try_table` mas interno en su cuerpo).
    fn innermost_group(&self) -> u32 {
        for f in self.frames.iter().rev() {
            match f.kind {
                Kind::Try | Kind::TryTable => return f.group,
                _ => {}
            }
        }
        NONE
    }

    /// Ranura base y anchuras de la etiqueta de profundidad `l`.
    fn label(&self, l: u32) -> (usize, u32, Vec<bool>) {
        let i = self.frames.len() - 1 - l as usize;
        let f = &self.frames[i];
        let tys = if f.kind == Kind::Loop { f.params.clone() } else { f.results.clone() };
        (i, f.base, tys)
    }

    /// Copia los `n` valores de arriba a las ranuras de la etiqueta (sin sacarlos de la pila).
    fn copy_to_label(&mut self, base: u32, tys: &[bool]) {
        let n = tys.len();
        let len = self.stack.len();
        let mut d = base;
        for i in len - n..len {
            let e = self.stack[i];
            let in_place = e.src == Src::Temp && e.slot == d;
            if !in_place {
                match e.src {
                    Src::Const(v) => {
                        self.emit(Ins::Const { d, v });
                    }
                    _ => {
                        let s = match e.src {
                            Src::Local(l) => self.local_slot[l as usize],
                            _ => e.slot,
                        };
                        self.emit(if e.wide { Ins::Copy2 { d, s } } else { Ins::Copy { d, s } });
                    }
                }
            }
            d += if e.wide { 2 } else { 1 };
        }
        self.patch = None;
    }

    fn needs_copy(&self, base: u32, tys: &[bool]) -> bool {
        let len = self.stack.len();
        let mut d = base;
        for e in &self.stack[len - tys.len()..] {
            if !(e.src == Src::Temp && e.slot == d) {
                return true;
            }
            d += if e.wide { 2 } else { 1 };
        }
        false
    }

    /// Salto incondicional a la etiqueta `l` (los valores ya estan en su sitio).
    fn jump(&mut self, frame: usize) {
        let f = &self.frames[frame];
        if f.kind == Kind::Loop {
            let t = f.start;
            self.emit(Ins::Br(t));
        } else if f.kind == Kind::Func {
            self.emit(Ins::Return);
        } else {
            let at = self.emit(Ins::Br(0));
            self.frames[frame].fixups.push(Fixup::Ins(at));
        }
    }

    fn br(&mut self, l: u32) {
        let (fi, base, tys) = self.label(l);
        if self.frames[fi].kind == Kind::Func {
            self.ret();
            return;
        }
        self.copy_to_label(base, &tys);
        self.jump(fi);
    }

    /// Devuelve los resultados: primero las locales a sus ranuras canonicas (pueden pisarse al copiar a
    /// las ranuras 0..n), sin cambiar el estado de la pila (puede ir dentro de un salto condicional).
    fn ret(&mut self) {
        let n = self.frames[0].results.len();
        let len = self.stack.len();
        for i in len - n..len {
            let e = self.stack[i];
            if let Src::Local(l) = e.src {
                let s = self.local_slot[l as usize];
                self.emit(if e.wide { Ins::Copy2 { d: e.slot, s } } else { Ins::Copy { d: e.slot, s } });
                self.stack[i].src = Src::Temp;
                self.local_refs[l as usize] -= 1;
                self.pending_local.push((i, l));
            }
        }
        let tys = self.frames[0].results.clone();
        self.copy_to_label(0, &tys);
        // Se restaura el estado: en la rama que no salta las entradas siguen leyendo sus locales.
        for (i, l) in std::mem::take(&mut self.pending_local) {
            self.stack[i].src = Src::Local(l);
            self.local_refs[l as usize] += 1;
        }
        self.emit(Ins::Return);
    }

    /// Condicion a partir de la entrada sacada: si la acaba de calcular una comparacion i32, se quita
    /// esa instruccion y se funde con el salto.
    fn take_cond(&mut self, e: Entry) -> Cond {
        if e.src == Src::Temp
            && let Some((at, slot)) = self.patch
            && slot == e.slot
            && at + 1 == self.code.ins.len()
        {
            use CmpOp::*;
            let c = match self.code.ins[at] {
                Ins::I32Eqz(u) => Some(Cond::Eqz(u.a)),
                Ins::I32Eq(b) => Some(Cond::Cmp(Eq, b.a, b.b)),
                Ins::I32Ne(b) => Some(Cond::Cmp(Ne, b.a, b.b)),
                Ins::I32LtS(b) => Some(Cond::Cmp(LtS, b.a, b.b)),
                Ins::I32LtU(b) => Some(Cond::Cmp(LtU, b.a, b.b)),
                Ins::I32GtS(b) => Some(Cond::Cmp(GtS, b.a, b.b)),
                Ins::I32GtU(b) => Some(Cond::Cmp(GtU, b.a, b.b)),
                Ins::I32LeS(b) => Some(Cond::Cmp(LeS, b.a, b.b)),
                Ins::I32LeU(b) => Some(Cond::Cmp(LeU, b.a, b.b)),
                Ins::I32GeS(b) => Some(Cond::Cmp(GeS, b.a, b.b)),
                Ins::I32GeU(b) => Some(Cond::Cmp(GeU, b.a, b.b)),
                Ins::I32EqI(i) => Some(Cond::CmpI(Eq, i.a, i.imm)),
                Ins::I32NeI(i) => Some(Cond::CmpI(Ne, i.a, i.imm)),
                Ins::I32LtSI(i) => Some(Cond::CmpI(LtS, i.a, i.imm)),
                Ins::I32LtUI(i) => Some(Cond::CmpI(LtU, i.a, i.imm)),
                Ins::I32GtSI(i) => Some(Cond::CmpI(GtS, i.a, i.imm)),
                Ins::I32GtUI(i) => Some(Cond::CmpI(GtU, i.a, i.imm)),
                Ins::I32LeSI(i) => Some(Cond::CmpI(LeS, i.a, i.imm)),
                Ins::I32LeUI(i) => Some(Cond::CmpI(LeU, i.a, i.imm)),
                Ins::I32GeSI(i) => Some(Cond::CmpI(GeS, i.a, i.imm)),
                Ins::I32GeUI(i) => Some(Cond::CmpI(GeU, i.a, i.imm)),
                Ins::I32Load(m) => Some(Cond::Load(m.a, m.off)),
                _ => None,
            };
            if let Some(c) = c {
                self.code.ins.truncate(at);
                self.patch = None;
                return c;
            }
        }
        Cond::Reg(self.src(e))
    }

    /// Emite un salto a `t` si la condicion se cumple (o no se cumple, con `negate`).
    fn emit_cond(&mut self, c: Cond, negate: bool, t: u32) -> usize {
        let i = match c {
            Cond::Reg(c) if negate => Ins::BrIfNot { c, t },
            Cond::Reg(c) => Ins::BrIf { c, t },
            Cond::Eqz(c) if negate => Ins::BrIf { c, t },
            Cond::Eqz(c) => Ins::BrIfNot { c, t },
            Cond::Cmp(op, a, b) => Ins::BrCmp { op: if negate { op.negate() } else { op }, a, b, t },
            Cond::CmpI(op, a, imm) => Ins::BrCmpI { op: if negate { op.negate() } else { op }, a, imm, t },
            Cond::Load(a, off) if negate => Ins::BrLoadZ { a, off, t },
            Cond::Load(a, off) => Ins::BrLoadNz { a, off, t },
        };
        self.emit(i)
    }

    fn set_target(&mut self, i: usize, target: u32) {
        match &mut self.code.ins[i] {
            Ins::Br(t)
            | Ins::BrIf { t, .. }
            | Ins::BrIfNot { t, .. }
            | Ins::BrCmp { t, .. }
            | Ins::BrCmpI { t, .. }
            | Ins::BrLoadNz { t, .. }
            | Ins::BrLoadZ { t, .. }
            | Ins::BrOnNull { t, .. }
            | Ins::BrOnNonNull { t, .. } => *t = target,
            _ => {}
        }
    }

    /// Salto condicional.
    fn br_if(&mut self, l: u32, c: Cond) {
        let (fi, base, tys) = self.label(l);
        let kind = self.frames[fi].kind;
        if kind != Kind::Func && !self.needs_copy(base, &tys) {
            if kind == Kind::Loop {
                let t = self.frames[fi].start;
                self.emit_cond(c, false, t);
            } else {
                let at = self.emit_cond(c, false, 0);
                self.frames[fi].fixups.push(Fixup::Ins(at));
            }
            return;
        }
        let skip = self.emit_cond(c, true, 0);
        if kind == Kind::Func {
            self.ret();
        } else {
            self.copy_to_label(base, &tys);
            self.jump(fi);
        }
        let here = self.pc();
        self.set_target(skip, here);
        self.label_here();
    }

    fn set_unreachable(&mut self) {
        let f = self.frames.last_mut().expect("marco");
        f.unreachable = true;
        // La pila del bloque queda vacia (sin parametros): lo que hubiera ya no se usa.
        let keep = f.height;
        while self.stack.len() > keep {
            self.pop();
        }
    }

    /// Cierra el marco actual en `end` (o `else`, `catch`, `delegate`): resultados en sus ranuras.
    fn finish_branch(&mut self) {
        let f = self.frames.last().expect("marco");
        if !f.unreachable {
            let n = f.results.len();
            self.materialize_top(n);
        }
    }

    fn patch_fixups(&mut self, fixups: &[Fixup], target: u32) {
        for fx in fixups {
            match *fx {
                Fixup::Ins(i) => self.set_target(i, target),
                Fixup::Handler(h) => match &mut self.code.handlers[h].kind {
                    HKind::Catch { target: t, .. } | HKind::Legacy { target: t, .. } => *t = target,
                    HKind::Delegate { .. } => {}
                },
            }
        }
    }

    /// Deja la pila en la altura del marco mas sus resultados, como temporales en sus ranuras.
    fn reset_to_results(&mut self, height: usize, results: &[bool]) {
        while self.stack.len() > height {
            self.pop();
        }
        for &w in results {
            self.push_temp(w);
        }
    }

    fn end(&mut self) {
        self.finish_branch();
        let mut f = self.frames.pop().expect("marco");
        // Coste de cada vuelta de un bucle: lo que mide su cuerpo.
        let len = self.code.ins.len() as u32;
        if f.kind == Kind::Loop
            && let Some(Ins::Fuel(c)) = self.code.ins.get_mut(f.start as usize)
        {
            *c = len.saturating_sub(f.start).max(1);
        }
        // `if` sin `else`: la rama falsa devuelve los parametros como resultados.
        if f.kind == Kind::If {
            let skip = f.else_fix.take();
            if let Some(skip) = skip {
                if f.params.is_empty() {
                    let here = self.pc();
                    self.set_target(skip, here);
                } else {
                    // Rama verdadera: salta al final; rama falsa: restaura los parametros (que son los resultados).
                    let at = self.emit(Ins::Br(0));
                    f.fixups.push(Fixup::Ins(at));
                    let here = self.pc();
                    self.set_target(skip, here);
                    self.restore_params(&f);
                }
            }
        }
        if f.kind == Kind::TryTable {
            self.close_try_table(&f);
        }
        if f.kind == Kind::Try {
            // `try` sin `catch`: no atrapa nada; region vacia.
        }
        self.label_here();
        let here = self.pc();
        let fixups = std::mem::take(&mut f.fixups);
        self.patch_fixups(&fixups, here);
        self.reset_to_results(f.height, &f.results);
    }

    fn save_params(&mut self, f_save: u32, n: usize) {
        let len = self.stack.len();
        let mut d = f_save;
        for i in len - n..len {
            let e = self.stack[i];
            self.emit(if e.wide { Ins::Copy2 { d, s: e.slot } } else { Ins::Copy { d, s: e.slot } });
            d += if e.wide { 2 } else { 1 };
        }
    }

    fn restore_params(&mut self, f: &Frame) {
        let mut s = f.save;
        let mut d = f.base;
        for &w in &f.params {
            self.emit(if w { Ins::Copy2 { d, s } } else { Ins::Copy { d, s } });
            s += if w { 2 } else { 1 };
            d += if w { 2 } else { 1 };
        }
        self.patch = None;
    }

    fn close_try_table(&mut self, f: &Frame) {
        let end = self.pc();
        for c in f.catches.clone() {
            let (tag, with_ref, label) = match c {
                Catch::Tag { tag, label } => (tag, false, label),
                Catch::TagRef { tag, label } => (tag, true, label),
                Catch::All { label } => (NONE, false, label),
                Catch::AllRef { label } => (NONE, true, label),
            };
            // Las etiquetas de las clausulas se cuentan desde fuera del `try_table` (ya sacado de la pila).
            let (fi, base, _) = self.label(label);
            let h = self.code.handlers.len();
            let kind = self.frames[fi].kind;
            let target = match kind {
                Kind::Loop => self.frames[fi].start,
                _ => 0,
            };
            self.code.handlers.push(Handler { start: f.start, end, group: f.group, kind: HKind::Catch { tag, with_ref, dst: base, target } });
            match kind {
                Kind::Loop => {}
                Kind::Func => {
                    // Al marco de la funcion: un salto que devuelve. Se usa un trampolin con `Return`.
                    self.frames[fi].fixups.push(Fixup::Handler(h));
                }
                _ => self.frames[fi].fixups.push(Fixup::Handler(h)),
            }
        }
    }

    // ---------- instrucciones ----------

    /// Si la entrada la acaba de calcular la ultima instruccion (y nada mas la lee), esa instruccion.
    fn last_producer(&self, e: &Entry) -> Option<Ins> {
        match (e.src, self.patch) {
            (Src::Temp, Some((at, slot))) if slot == e.slot && at + 1 == self.code.ins.len() => Some(self.code.ins[at]),
            _ => None,
        }
    }

    /// Funde `a + b` o `a - b` (`f32` o `f64`) con el producto que calcula uno de los dos operandos, o
    /// los dos. Cada operacion sigue redondeando por separado (no es `fma`), asi que el valor es el
    /// mismo; solo se ahorran despachos. La carga util de un NaN puede cambiar (la suma se compila en
    /// cualquier orden de operandos, aqui y sin fundir), como permite la especificacion: solo pide un
    /// NaN aritmetico, y canonico si lo eran las entradas. Si funde, quita los productos ya emitidos.
    fn fuse_mul_add(&mut self, code: u16, a: Entry, b: Entry) -> Option<Ins> {
        let wide = code >= 0xa0;
        let sub = code == 0x93 || code == 0xa1;
        let mul = |i: Ins| match (i, wide) {
            (Ins::F32Mul(x), false) | (Ins::F64Mul(x), true) => Some(x),
            _ => None,
        };
        let d = a.slot as u16;
        let n16 = |x: u32| x as u16;
        if let Some(y) = self.last_producer(&b).and_then(mul) {
            // Los dos operandos son productos: el de `a`, justo antes del de `b`. Sin el de `b` nadie
            // pisa ya lo que lee el de `a`; el de `b` no puede leer lo que escribe el de `a` (es el
            // operando de debajo), pero se comprueba.
            // Solo en `f32` (en `f64` no queda sitio en el enum de instrucciones y es raro).
            let n = self.code.ins.len();
            if !wide
                && matches!(a.src, Src::Temp)
                && n >= 2
                && n - 2 >= self.fence
                && let Some(x) = mul(self.code.ins[n - 2])
                && x.d == a.slot
                && y.a != x.d
                && y.b != x.d
            {
                self.code.ins.truncate(n - 2);
                self.patch = None;
                let (a, b, c, e) = (n16(x.a), n16(x.b), n16(y.a), n16(y.b));
                return Some(if sub { Ins::F32Mul2Sub { d, a, b, c, e } } else { Ins::F32Mul2Add { d, a, b, c, e } });
            }
            // Una constante en `a` se carga en su ranura, que el producto no lee (esta por debajo).
            self.code.ins.pop();
            self.patch = None;
            let c = n16(self.src(a));
            let (a, b) = (n16(y.a), n16(y.b));
            return Some(match (wide, sub) {
                (false, false) => Ins::F32MulAdd { d, a, b, c },
                (false, true) => Ins::F32SubMul { d, a, b, c },
                (true, false) => Ins::F64MulAdd { d, a, b, c },
                (true, true) => Ins::F64SubMul { d, a, b, c },
            });
        }
        let x = self.last_producer(&a).and_then(mul)?;
        // Una constante en `b` se carga en la ranura de encima de `a`, que el producto puede leer.
        if matches!(b.src, Src::Const(_)) && (x.a == b.slot || x.b == b.slot) {
            return None;
        }
        self.code.ins.pop();
        self.patch = None;
        let c = n16(self.src(b));
        let (a, b) = (n16(x.a), n16(x.b));
        Some(match (wide, sub) {
            (false, false) => Ins::F32MulAdd { d, a, b, c },
            (false, true) => Ins::F32MulSub { d, a, b, c },
            (true, false) => Ins::F64MulAdd { d, a, b, c },
            (true, true) => Ins::F64MulSub { d, a, b, c },
        })
    }

    fn binop(&mut self, code: u16) {
        let b = self.pop();
        let a = self.pop();
        let d = a.slot;
        // `(x - y) << k`: la resta (que solo lee este desplazamiento) y el desplazamiento en una.
        if code == 0x74
            && let Src::Const(k) = b.src
            && let Some(Ins::I32Sub(x)) = self.last_producer(&a)
        {
            self.code.ins.pop();
            self.patch = None;
            self.emit_val(Ins::I32SubShlI { d, a: x.a, b: x.b, sh: (k & 31) as u8 }, d);
            self.push_temp(false);
            return;
        }
        // `x + (y << k)`: indexado de arrays en una instruccion.
        if code == 0x6a {
            for (sh_e, other) in [(b, a), (a, b)] {
                if let Some(Ins::I32ShlI(i)) = self.last_producer(&sh_e)
                    && i.imm < 32
                {
                    self.code.ins.pop();
                    self.patch = None;
                    // Con una constante (array de direccion fija), sin cargarla en una ranura.
                    if let Src::Const(v) = other.src {
                        self.emit_val(Ins::I32ShlAddI { d, a: i.a, sh: i.imm as u8, imm: v as u32 }, d);
                        self.push_temp(false);
                        return;
                    }
                    let so = self.src(other);
                    self.emit_val(Ins::I32ShlAdd { d, a: i.a, b: so, sh: i.imm as u8 }, d);
                    self.push_temp(false);
                    return;
                }
            }
        }
        // `(x + y) + z`: la suma anterior (que solo lee esta) y esta en una.
        if code == 0x6a && !matches!(a.src, Src::Const(_)) && !matches!(b.src, Src::Const(_)) {
            for (e, other) in [(a, b), (b, a)] {
                if let Some(Ins::I32Add(x)) = self.last_producer(&e) {
                    self.code.ins.pop();
                    self.patch = None;
                    let so = self.src(other);
                    self.emit_val(Ins::I32Add3 { d: d as u16, a: x.a as u16, b: x.b as u16, c: so as u16 }, d);
                    self.push_temp(false);
                    return;
                }
            }
        }
        // `x & ~y` (el `~y` calculado justo antes y que solo lee esta).
        if code == 0x71 && !matches!(a.src, Src::Const(_)) && !matches!(b.src, Src::Const(_)) {
            for (e, other) in [(a, b), (b, a)] {
                if let Some(Ins::I32XorI(x)) = self.last_producer(&e)
                    && x.imm == u32::MAX
                {
                    self.code.ins.pop();
                    self.patch = None;
                    let so = self.src(other);
                    self.emit_val(Ins::I32AndNot(ins::B { d, a: x.a, b: so }), d);
                    self.push_temp(false);
                    return;
                }
            }
        }
        // `s = x >> 31; (x + s) ^ s` (valor absoluto; el signo se queda en la local `s`).
        if code == 0x73 {
            for (e, other) in [(a, b), (b, a)] {
                let Src::Local(l) = other.src else { continue };
                let so = self.local_slot[l as usize];
                let Some(Ins::I32Add(x)) = self.last_producer(&e) else { continue };
                let n = self.code.ins.len();
                if n >= 2
                    && n - 2 >= self.fence
                    && let Ins::I32ShrSI(sh) = self.code.ins[n - 2]
                    && sh.d == so
                    && sh.imm == 31
                    && sh.a != so
                    && ((x.a == sh.a && x.b == so) || (x.a == so && x.b == sh.a))
                {
                    self.code.ins.truncate(n - 2);
                    self.patch = None;
                    let so = self.src(other);
                    self.emit_val(Ins::I32AbsSign { d: d as u16, s: so as u16, a: sh.a as u16 }, d);
                    self.push_temp(false);
                    return;
                }
            }
        }
        // `x * y +- z` y `x * y +- z * w` en coma flotante: los productos (que solo lee esta) y la
        // suma o resta en una instruccion.
        if matches!(code, 0x92 | 0x93 | 0xa0 | 0xa1)
            && let Some(i) = self.fuse_mul_add(code, a, b)
        {
            self.emit_val(i, d);
            self.push_temp(false);
            return;
        }
        // Constante a la izquierda: se cambia de lado (o resta al reves) para usarla como inmediato.
        if let (Src::Const(v), false) = (a.src, matches!(b.src, Src::Const(_))) {
            let swapped = match code {
                0x6a | 0x6c | 0x71..=0x73 | 0x46 | 0x47 | 0x7c | 0x83..=0x85 | 0x51 | 0x52 => Some(code),
                0x48 => Some(0x4a),
                0x49 => Some(0x4b),
                0x4a => Some(0x48),
                0x4b => Some(0x49),
                0x4c => Some(0x4e),
                0x4d => Some(0x4f),
                0x4e => Some(0x4c),
                0x4f => Some(0x4d),
                _ => None,
            };
            let sb = self.src(b);
            let i = match swapped {
                Some(c) => ins::binary_imm(c, d, sb, v),
                None if code == 0x6b => Some(Ins::I32RSubI(ins::I { d, a: sb, imm: v as u32 })),
                None if code == 0x74 => Some(Ins::I32ShlRI(ins::I { d, a: sb, imm: v as u32 })),
                None => None,
            };
            if let Some(i) = i {
                self.emit_val(i, d);
                self.push_temp(false);
                return;
            }
            let sa = self.src(a);
            if let Some(i) = ins::binary(code, d, sa, sb) {
                self.emit_val(i, d);
            }
            self.push_temp(false);
            return;
        }
        let sa = self.src(a);
        // `local.tee x (local.get p)` y `x + C`: la copia y la suma en una (`x = p; p = x + 1`).
        if code == 0x6a
            && let (Src::Local(_), Src::Const(v)) = (a.src, b.src)
            && self.code.ins.len() > self.fence
            && let Some(&Ins::Copy { d: c, s }) = self.code.ins.last()
            && c == sa
            && s != c
        {
            self.code.ins.pop();
            self.emit_val(Ins::I32CopyAddI { c: c as u16, d: d as u16, a: s as u16, imm: v as u32 }, d);
            self.push_temp(false);
            return;
        }
        if let Src::Const(v) = b.src
            && let Some(i) = ins::binary_imm(code, d, sa, v)
        {
            self.emit_val(i, d);
            self.push_temp(false);
            return;
        }
        let sb = self.src(b);
        if let Some(i) = ins::binary(code, d, sa, sb) {
            self.emit_val(i, d);
        }
        self.push_temp(false);
    }

    fn unop(&mut self, code: u16) {
        let a = self.pop();
        let sa = self.src(a);
        let d = a.slot;
        if let Some(i) = ins::unary(code, d, sa) {
            self.emit_val(i, d);
        }
        self.push_temp(false);
    }

    fn simd(&mut self, sub: u16, imm: u32) {
        let (n, rw) = match sub {
            12 => (0, true),
            13 | crate::simd::shuf_ops!() => (2, true),
            21 | 22 | 24 | 25 | 27 | 29 | 31 | 33 => (1, false),
            23 | 26 | 28 | 30 | 32 | 34 => (2, true),
            _ => match num_sig(SIMD + sub) {
                Some(s) => (s.params.len(), wide(s.result)),
                None => (0, true),
            },
        };
        if old_simd() {
            let base = self.pop_materialized(n);
            let base = if n == 0 { self.top_slot() } else { base };
            self.emit(Ins::Simd { op: sub, base, imm });
            self.push_temp(rw);
            return;
        }
        // Cada operando se lee de donde este (una local sin copiarla); el resultado va a la ranura
        // del primero (o a la cima) y un `local.set` siguiente lo puede mandar a la local.
        let mut slots = [0u16; 3];
        for k in (0..n.min(3)).rev() {
            let e = self.pop();
            slots[k] = self.src(e) as u16;
        }
        let d = self.top_slot();
        let [a, b, c] = slots;
        self.emit_val(Ins::V { op: sub, d: d as u16, a, b, c, imm }, d);
        self.push_temp(rw);
    }

    /// Carga de `b + (a << sh) + off` con la suma entera en 32 bits (sin desplazamiento de wasm).
    fn load_add_imm(code: u8, la: ins::LA) -> Ins {
        match code {
            0x28 => Ins::I32LoadAddI(la),
            0x2c => Ins::I32Load8SAddI(la),
            0x2d => Ins::I32Load8UAddI(la),
            0x2e => Ins::I32Load16SAddI(la),
            _ => Ins::I32Load16UAddI(la),
        }
    }

    fn mem_access(&mut self, code: u8, a: &ops::MemArg, is_load: bool) {
        let mt = self.m.memories[a.mem as usize];
        // Las compartidas no se prestan como porcion al bucle (otros hilos las escriben): por `MemOp`.
        let fast = a.mem == 0 && !mt.memory64 && !mt.shared && a.offset <= u32::MAX as u64;
        let (_, t) = if is_load { crate::validate::load_info(code) } else { crate::validate::store_info(code) };
        if is_load {
            let addr = self.pop();
            let sa = self.src(addr);
            let d = addr.slot;
            // Direccion calculada por la instruccion anterior (`base + indice`): carga fundida.
            let fused = match (code, self.code.ins.last()) {
                (0x28 | 0x2a | 0x2c..=0x2f, Some(&Ins::I32Add(b))) if fast && sa == addr.slot && b.d == sa => Some((b.a, b.b, 0u8)),
                (0x28 | 0x2a | 0x2c..=0x2f, Some(&Ins::I32ShlAdd { d: fd, a: fa, b: fb, sh })) if fast && sa == addr.slot && fd == sa => Some((fa, fb, sh)),
                _ => None,
            };
            let fused = fused.filter(|_| self.patch.is_some_and(|(at, s)| s == sa && at + 1 == self.code.ins.len()));
            // `(x << k) + C` o `x + C` como direccion: una sola carga.
            let shl_imm = match (code, self.code.ins.last()) {
                (0x28 | 0x2c..=0x2f, Some(&Ins::I32ShlAddI { d: fd, a: fa, sh, imm })) if fast && fd == sa => Some((fa, sh, imm)),
                (0x28 | 0x2c..=0x2f, Some(&Ins::I32AddI(x))) if fast && x.d == sa => Some((x.a, 0, x.imm)),
                _ => None,
            };
            let shl_imm = shl_imm.filter(|_| sa == addr.slot && self.patch.is_some_and(|(at, s)| s == sa && at + 1 == self.code.ins.len()));
            if let Some((x, sh, imm)) = shl_imm {
                self.code.ins.pop();
                self.patch = None;
                // `(p + (q << k)) + C`: la suma de antes (en un temporal que solo lee esta) tambien.
                if sh == 0 && a.offset == 0 && x >= self.code.local_slots && self.code.ins.len() > self.fence {
                    let prev = match self.code.ins.last() {
                        Some(&Ins::I32Add(b)) if b.d == x => Some((b.a, b.b, 0u8)),
                        Some(&Ins::I32ShlAdd { d: fd, a: fa, b: fb, sh }) if fd == x => Some((fa, fb, sh)),
                        _ => None,
                    };
                    if let Some((p, q, k)) = prev {
                        self.code.ins.pop();
                        let la = ins::LA { v: d as u16, a: p as u16, b: q as u16, sh: k, off: imm };
                        self.emit_val(Self::load_add_imm(code, la), d);
                        self.push_temp(wide(t));
                        return;
                    }
                }
                let (v, a, off) = (d as u16, x as u16, a.offset as u32);
                let i = match code {
                    0x28 => Ins::LoadShl32 { sh, v, a, imm, off },
                    0x2c => Ins::LoadShl8S { sh, v, a, imm, off },
                    0x2d => Ins::LoadShl8U { sh, v, a, imm, off },
                    0x2e => Ins::LoadShl16S { sh, v, a, imm, off },
                    _ => Ins::LoadShl16U { sh, v, a, imm, off },
                };
                self.emit_val(i, d);
            } else if let Some((x, y, sh)) = fused {
                self.code.ins.pop();
                self.patch = None;
                // Indice leido justo antes de una tabla de i32 en un temporal (solo lo usa esta
                // carga): las dos cargas en una.
                if matches!(code, 0x2e | 0x2f)
                    && a.offset == 0
                    && x >= self.code.local_slots
                    && x != y
                    && self.code.ins.len() > self.fence
                    && let Some(&Ins::LoadShl32 { sh: sh1, v, a: i, imm, off: 0 }) = self.code.ins.last()
                    && v as u32 == x
                {
                    self.code.ins.pop();
                    let (v, b) = (d as u16, y as u16);
                    let i = if code == 0x2e { Ins::I32Load16SIdx { v, i, b, sh1, sh2: sh, imm } } else { Ins::I32Load16UIdx { v, i, b, sh1, sh2: sh, imm } };
                    self.emit_val(i, d);
                    self.push_temp(wide(t));
                    return;
                }
                // `p + C` sumado justo antes en un temporal que solo lee esta suma: dentro de la carga.
                if a.offset == 0
                    && self.code.ins.len() > self.fence
                    && let Some(&Ins::I32AddI(ai)) = self.code.ins.last()
                    && code != 0x2a
                    && ai.d >= self.code.local_slots
                    && ((ai.d == y && ai.d != x) || (sh == 0 && ai.d == x && ai.d != y))
                {
                    self.code.ins.pop();
                    let other = if ai.d == y { x } else { y };
                    let la = ins::LA { v: d as u16, a: other as u16, b: ai.a as u16, sh, off: ai.imm };
                    self.emit_val(Self::load_add_imm(code, la), d);
                    self.push_temp(wide(t));
                    return;
                }
                let la = ins::LA { v: d as u16, a: x as u16, b: y as u16, sh, off: a.offset as u32 };
                let i = match code {
                    0x28 => Ins::I32LoadAdd(la),
                    0x2a => Ins::F32LoadAdd(la),
                    0x2c => Ins::I32Load8SAdd(la),
                    0x2d => Ins::I32Load8UAdd(la),
                    0x2e => Ins::I32Load16SAdd(la),
                    _ => Ins::I32Load16UAdd(la),
                };
                self.emit_val(i, d);
            } else if fast {
                let i = ins::mem_fast(code, M { v: d, a: sa, off: a.offset as u32 }).expect("carga");
                self.emit_val(i, d);
            } else {
                let side = self.side(Side::Mem { mem: a.mem, off: a.offset, lane: 0 });
                self.emit(Ins::MemOp { k: code as u16, v: d, a: sa, side });
            }
            self.push_temp(wide(t));
        } else {
            let val = self.pop();
            let addr = self.pop();
            // Valor constante (los ceros de las inicializaciones, sobre todo): inmediato.
            if fast
                && let Src::Const(v) = val.src
                && let Ok(imm) = u32::try_from(v)
            {
                let sa = self.src(addr);
                let (a, off) = (sa, a.offset as u32);
                self.emit(match code {
                    0x37 | 0x39 => Ins::StoreI64 { a, off, imm },
                    0x36 | 0x38 | 0x3e => Ins::StoreI32 { a, off, imm },
                    0x3b | 0x3d => Ins::StoreI16 { a, off, imm },
                    _ => Ins::StoreI8 { a, off, imm },
                });
                return;
            }
            // El valor lo acaba de cargar la instruccion anterior (y solo lo lee este almacenamiento):
            // una copia de memoria a memoria. La direccion de destino, si es constante, va a su
            // ranura, que la carga no lee (esta por debajo del valor).
            if fast
                && let Some(l) = self.last_producer(&val)
                && let Some(m) = match (l, code) {
                    (Ins::I32Load(m), 0x36) | (Ins::F32Load(m), 0x38) | (Ins::I64Load(m), 0x37) | (Ins::F64Load(m), 0x39) => Some(m),
                    _ => None,
                }
            {
                self.code.ins.pop();
                self.patch = None;
                let sa = self.src(addr);
                let (a, b, oa, ob) = (m.a as u16, sa as u16, m.off, a.offset as u32);
                self.emit(if matches!(code, 0x36 | 0x38) { Ins::MemCopy4 { a, b, oa, ob } } else { Ins::MemCopy8 { a, b, oa, ob } });
                return;
            }
            let sv = self.src(val);
            let sa = self.src(addr);
            if fast {
                self.emit(ins::mem_fast(code, M { v: sv, a: sa, off: a.offset as u32 }).expect("almacen"));
            } else {
                let side = self.side(Side::Mem { mem: a.mem, off: a.offset, lane: 0 });
                self.emit(Ins::MemOp { k: code as u16, v: sv, a: sa, side });
            }
        }
    }

    /// Operacion de GC: (op, operandos, resultado (ancho), x, y).
    fn gc_shape(&self, op: &Op) -> Option<(GcOp, usize, Option<bool>, u32, u32)> {
        use crate::types::{CompositeType, StorageType};
        let field_wide = |s: StorageType| s == StorageType::Val(ValType::V128);
        let struct_fields = |t: u32| match self.m.types.get(t as usize).map(|t| &t.composite) {
            Some(CompositeType::Struct(f)) => f.clone(),
            _ => Vec::new(),
        };
        let array_wide = |t: u32| match self.m.types.get(t as usize).map(|t| &t.composite) {
            Some(CompositeType::Array(f)) => field_wide(f.storage),
            _ => false,
        };
        Some(match *op {
            Op::StructNew(t) => (GcOp::StructNew, struct_fields(t).len(), Some(false), t, 0),
            Op::StructNewDefault(t) => (GcOp::StructNewDefault, 0, Some(false), t, 0),
            Op::StructGet { ty, field, ext } => {
                let w = struct_fields(ty).get(field as usize).is_some_and(|f| field_wide(f.storage));
                (GcOp::StructGet(ext), 1, Some(w), ty, field)
            }
            Op::StructSet { ty, field } => (GcOp::StructSet, 2, None, ty, field),
            Op::ArrayNew(t) => (GcOp::ArrayNew, 2, Some(false), t, 0),
            Op::ArrayNewDefault(t) => (GcOp::ArrayNewDefault, 1, Some(false), t, 0),
            Op::ArrayNewFixed(t, n) => (GcOp::ArrayNewFixed, n as usize, Some(false), t, n),
            Op::ArrayNewData(t, d) => (GcOp::ArrayNewData, 2, Some(false), t, d),
            Op::ArrayNewElem(t, e) => (GcOp::ArrayNewElem, 2, Some(false), t, e),
            Op::ArrayGet(t, ext) => (GcOp::ArrayGet(ext), 2, Some(array_wide(t)), t, 0),
            Op::ArraySet(t) => (GcOp::ArraySet, 3, None, t, 0),
            Op::ArrayLen => (GcOp::ArrayLen, 1, Some(false), 0, 0),
            Op::ArrayFill(t) => (GcOp::ArrayFill, 4, None, t, 0),
            Op::ArrayCopy { dst, src } => (GcOp::ArrayCopy, 5, None, dst, src),
            Op::ArrayInitData(t, d) => (GcOp::ArrayInitData, 4, None, t, d),
            Op::ArrayInitElem(t, e) => (GcOp::ArrayInitElem, 4, None, t, e),
            Op::RefI31 => (GcOp::RefI31, 1, Some(false), 0, 0),
            Op::I31Get(ext) => (GcOp::I31Get(ext), 1, Some(false), 0, 0),
            _ => return None,
        })
    }

    fn side(&mut self, s: Side) -> u32 {
        self.code.side.push(s);
        self.code.side.len() as u32 - 1
    }

    fn cold(&mut self, op: Cold, n_in: usize, n_out: usize, x: u32, y: u32) {
        let base = if n_in > 0 { self.pop_materialized(n_in) } else { self.top_slot() };
        self.emit(Ins::Cold { op, base, x, y });
        for _ in 0..n_out {
            self.push_temp(false);
        }
    }

    fn param_widths(&self, ty: u32) -> (Vec<bool>, Vec<bool>) {
        self.bt(&BlockType::Func(ty))
    }

    /// Llamada: argumentos en ranuras consecutivas; los resultados quedan en la misma base.
    fn call_like(&mut self, ty: u32, extra_in: usize, make: impl FnOnce(&mut Self, u32) -> Ins, tail: bool) {
        let (params, results) = self.param_widths(ty);
        let base = self.pop_materialized(params.len() + extra_in);
        let base = if params.len() + extra_in == 0 { self.top_slot() } else { base };
        let i = make(self, base);
        self.emit(i);
        self.label_here();
        if tail {
            self.set_unreachable();
            return;
        }
        for w in results {
            self.push_temp(w);
        }
        self.max_slot = self.max_slot.max(base);
    }

    fn op(&mut self, op: &Op, at: usize) -> Result<bool, Error> {
        // Codigo inalcanzable: solo se siguen los bloques para encontrar el `end`/`else` del actual.
        if self.frames.last().is_some_and(|f| f.unreachable) {
            match op {
                Op::Block(_) | Op::Loop(_) | Op::If(_) | Op::Try(_) | Op::TryTable(..) => {
                    self.dead += 1;
                    return Ok(false);
                }
                Op::End if self.dead > 0 => {
                    self.dead -= 1;
                    return Ok(false);
                }
                Op::Delegate(_) if self.dead > 0 => {
                    self.dead -= 1;
                    return Ok(false);
                }
                Op::End | Op::Else | Op::Catch(_) | Op::CatchAll | Op::Delegate(_) if self.dead == 0 => {}
                _ => return Ok(false),
            }
        }
        match op {
            Op::Unreachable => {
                self.emit(Ins::Unreachable);
                self.set_unreachable();
            }
            Op::Nop => {}
            Op::Block(bt) => self.push_frame(Kind::Block, bt),
            Op::Loop(bt) => {
                self.push_frame(Kind::Loop, bt);
                self.emit(Ins::Fuel(1));
            }
            Op::If(bt) => {
                let c = self.pop();
                let cond = self.take_cond(c);
                self.push_frame(Kind::If, bt);
                let n = self.frames.last().map_or(0, |f| f.params.len());
                if n > 0 {
                    let words: u32 = self.frames.last().map_or(0, |f| f.params.iter().map(|w| if *w { 2 } else { 1 }).sum());
                    let save = self.extra_slot(words);
                    self.save_params(save, n);
                    if let Some(f) = self.frames.last_mut() {
                        f.save = save;
                    }
                }
                let skip = self.emit_cond(cond, true, 0);
                if let Some(f) = self.frames.last_mut() {
                    f.else_fix = Some(skip);
                }
            }
            Op::Else => {
                self.finish_branch();
                let f = self.frames.last_mut().expect("marco");
                f.kind = Kind::Else;
                let skip = f.else_fix.take();
                let height = f.height;
                let at = self.emit(Ins::Br(0));
                self.frames.last_mut().expect("marco").fixups.push(Fixup::Ins(at));
                let here = self.pc();
                if let Some(skip) = skip {
                    self.set_target(skip, here);
                }
                self.label_here();
                while self.stack.len() > height {
                    self.pop();
                }
                let f = self.frames.last_mut().expect("marco");
                f.unreachable = false;
                let params = f.params.clone();
                let save = f.save;
                if !params.is_empty() {
                    let fr = Frame {
                        kind: Kind::Else,
                        height,
                        base: f.base,
                        params: params.clone(),
                        results: vec![],
                        start: 0,
                        fixups: vec![],
                        else_fix: None,
                        save,
                        unreachable: false,
                        group: NONE,
                        catches: vec![],
                        exn: NONE,
                        try_end: 0,
                    };
                    self.restore_params(&fr);
                }
                for w in params {
                    self.push_temp(w);
                }
            }
            Op::End => {
                if self.frames.len() == 1 {
                    if !self.frames[0].unreachable {
                        self.ret();
                    }
                    // Destinos de `br` a la funcion (desde manejadores): un `Return` al final.
                    let f = self.frames.pop().expect("marco");
                    self.label_here();
                    if !f.fixups.is_empty() {
                        let here = self.pc();
                        self.patch_fixups(&f.fixups, here);
                        self.emit(Ins::Return);
                    }
                    return Ok(true);
                }
                self.end();
            }
            Op::TryTable(bt, catches) => {
                self.push_frame(Kind::TryTable, bt);
                if let Some(f) = self.frames.last_mut() {
                    f.catches = catches.clone();
                }
            }
            Op::Throw(tag) => {
                let ty = self.m.tags[*tag as usize].type_index;
                let n = self.param_widths(ty).0.len();
                let base = if n > 0 { self.pop_materialized(n) } else { self.top_slot() };
                self.emit(Ins::Throw { tag: *tag, base });
                self.set_unreachable();
            }
            Op::ThrowRef => {
                let e = self.pop();
                let a = self.src(e);
                self.emit(Ins::ThrowRef { a });
                self.set_unreachable();
            }
            Op::Try(bt) => {
                self.push_frame(Kind::Try, bt);
                let exn = self.extra_slot(1);
                if let Some(f) = self.frames.last_mut() {
                    f.exn = exn;
                }
            }
            Op::Catch(_) | Op::CatchAll => {
                let tag = if let Op::Catch(t) = op { *t } else { NONE };
                self.finish_branch();
                let at = if !self.frames.last().is_some_and(|f| f.unreachable) {
                    let at = self.emit(Ins::Br(0));
                    Some(at)
                } else {
                    None
                };
                let f = self.frames.last_mut().expect("marco");
                if let Some(at) = at {
                    f.fixups.push(Fixup::Ins(at));
                }
                if f.kind == Kind::Try {
                    f.try_end = self.code.ins.len() as u32;
                }
                let (start, end, group, base, exn, height) = (f.start, f.try_end, f.group, f.base, f.exn, f.height);
                f.kind = Kind::Catch;
                f.unreachable = false;
                self.label_here();
                let target = self.pc();
                let h = self.code.handlers.len();
                self.code.handlers.push(Handler { start, end, group, kind: HKind::Legacy { tag, dst: base, exn, target } });
                let _ = h;
                while self.stack.len() > height {
                    self.pop();
                }
                if tag != NONE {
                    let ty = self.m.tags[tag as usize].type_index;
                    for w in self.param_widths(ty).0 {
                        self.push_temp(w);
                    }
                }
            }
            Op::Delegate(l) => {
                self.finish_branch();
                let f = self.frames.pop().expect("marco");
                let end = self.pc();
                // Grupo destino: el `try`/`try_table` (en su cuerpo) a profundidad >= l, contado tras sacar este.
                let mut target = NONE;
                let n = self.frames.len();
                let mut d = *l as usize;
                while d < n {
                    let fr = &self.frames[n - 1 - d];
                    if matches!(fr.kind, Kind::Try | Kind::TryTable) {
                        target = fr.group;
                        break;
                    }
                    d += 1;
                }
                self.code.handlers.push(Handler { start: f.start, end, group: f.group, kind: HKind::Delegate { target } });
                self.label_here();
                let here = self.pc();
                self.patch_fixups(&f.fixups, here);
                self.reset_to_results(f.height, &f.results);
            }
            Op::Rethrow(l) => {
                let i = self.frames.len() - 1 - *l as usize;
                let exn = self.frames[i].exn;
                self.emit(Ins::ThrowRef { a: exn });
                self.set_unreachable();
            }
            Op::Br(l) => {
                self.br(*l);
                self.set_unreachable();
            }
            Op::BrIf(l) => {
                let c = self.pop();
                let cond = self.take_cond(c);
                self.br_if(*l, cond);
            }
            Op::BrTable(ls, d) => {
                let c = self.pop();
                let sc = self.src(c);
                let n = ls.len() as u32;
                self.emit(Ins::BrTable { i: sc, n });
                let table = self.pc() as usize;
                for _ in 0..=n {
                    self.emit(Ins::Br(0));
                }
                for (k, l) in ls.iter().chain(std::iter::once(d)).enumerate() {
                    let (fi, base, tys) = self.label(*l);
                    let kind = self.frames[fi].kind;
                    if kind != Kind::Func && !self.needs_copy(base, &tys) {
                        if kind == Kind::Loop {
                            self.code.ins[table + k] = Ins::Br(self.frames[fi].start);
                        } else {
                            self.frames[fi].fixups.push(Fixup::Ins(table + k));
                        }
                    } else {
                        let here = self.pc();
                        self.code.ins[table + k] = Ins::Br(here);
                        self.br(*l);
                    }
                }
                self.set_unreachable();
            }
            Op::Return => {
                self.ret();
                self.set_unreachable();
            }
            Op::Call(f) => {
                let ty = self.m.funcs[*f as usize];
                let f = *f;
                self.call_like(ty, 0, |_, base| Ins::Call { f, base }, false);
            }
            Op::ReturnCall(f) => {
                let ty = self.m.funcs[*f as usize];
                let f = *f;
                self.call_like(ty, 0, |_, base| Ins::ReturnCall { f, base }, true);
            }
            Op::CallIndirect { ty, table } | Op::ReturnCallIndirect { ty, table } => {
                let (ty, table) = (*ty, *table);
                let tail = matches!(op, Op::ReturnCallIndirect { .. });
                let (params, _) = self.param_widths(ty);
                let words: u32 = params.iter().map(|w| if *w { 2 } else { 1 }).sum();
                self.call_like(
                    ty,
                    1,
                    |s, base| {
                        let side = s.side(Side::CallIndirect { ty, table, idx: base + words });
                        if tail { Ins::ReturnCallIndirect { base, side } } else { Ins::CallIndirect { base, side } }
                    },
                    tail,
                );
            }
            Op::CallRef(ty) | Op::ReturnCallRef(ty) => {
                let ty = *ty;
                let tail = matches!(op, Op::ReturnCallRef(_));
                let (params, _) = self.param_widths(ty);
                let words: u32 = params.iter().map(|w| if *w { 2 } else { 1 }).sum();
                self.call_like(
                    ty,
                    1,
                    |s, base| {
                        let side = s.side(Side::CallRef { r: base + words });
                        if tail { Ins::ReturnCallRef { base, side } } else { Ins::CallRef { base, side } }
                    },
                    tail,
                );
            }
            Op::Drop => {
                self.pop();
            }
            Op::Select | Op::SelectT(_) => {
                let c = self.pop();
                let b = self.pop();
                let a = self.pop();
                let sc = self.src(c);
                let d = a.slot;
                let w = a.wide || b.wide;
                // Valores de una ranura: tres operandos y una constante como inmediato.
                if !w {
                    let small = |e: &Entry| match e.src {
                        Src::Const(v) => u32::try_from(v).ok(),
                        _ => None,
                    };
                    let n16 = |x: u32| x as u16;
                    let (c16, d16) = (n16(sc), n16(d));
                    let i = match (small(&a), small(&b)) {
                        (None, Some(imm)) => Ins::SelectRI { d: d16, a: n16(self.src(a)), c: c16, inv: false, imm },
                        (Some(imm), None) => Ins::SelectRI { d: d16, a: n16(self.src(b)), c: c16, inv: true, imm },
                        _ => {
                            let sa = self.src(a);
                            let sb = self.src(b);
                            // La comparacion i32 de justo antes escribe la condicion (en una temporal o
                            // en una local): las dos en una, que sigue escribiendo la condicion.
                            let n = self.code.ins.len();
                            let cmp = match n.checked_sub(1).filter(|&k| k >= self.fence).map(|k| self.code.ins[k]) {
                                Some(Ins::I32Eq(x)) => Some((CmpOp::Eq, x)),
                                Some(Ins::I32Ne(x)) => Some((CmpOp::Ne, x)),
                                Some(Ins::I32LtS(x)) => Some((CmpOp::LtS, x)),
                                Some(Ins::I32LtU(x)) => Some((CmpOp::LtU, x)),
                                Some(Ins::I32GtS(x)) => Some((CmpOp::GtS, x)),
                                Some(Ins::I32GtU(x)) => Some((CmpOp::GtU, x)),
                                Some(Ins::I32LeS(x)) => Some((CmpOp::LeS, x)),
                                Some(Ins::I32LeU(x)) => Some((CmpOp::LeU, x)),
                                Some(Ins::I32GeS(x)) => Some((CmpOp::GeS, x)),
                                Some(Ins::I32GeU(x)) => Some((CmpOp::GeU, x)),
                                _ => None,
                            };
                            match cmp {
                                Some((op, x)) if x.d == sc => {
                                    self.code.ins.pop();
                                    self.patch = None;
                                    Ins::CmpSelR { op, c: c16, p: n16(x.a), q: n16(x.b), d: d16, a: n16(sa), b: n16(sb) }
                                }
                                _ => Ins::SelectR { d: d16, a: n16(sa), b: n16(sb), c: c16 },
                            }
                        }
                    };
                    self.emit_val(i, d);
                    self.push_temp(false);
                    return Ok(false);
                }
                let sb = self.src(b);
                match a.src {
                    Src::Temp => {}
                    Src::Local(l) => {
                        let s = self.local_slot[l as usize];
                        self.emit(if w { Ins::Copy2 { d, s } } else { Ins::Copy { d, s } });
                    }
                    Src::Const(v) => {
                        self.emit(Ins::Const { d, v });
                    }
                }
                self.emit(if w { Ins::Select2 { d, b: sb, c: sc } } else { Ins::Select { d, b: sb, c: sc } });
                self.patch = None;
                self.push_temp(w);
            }
            Op::LocalGet(i) => {
                let w = self.local_wide[*i as usize];
                self.push(Src::Local(*i), w);
            }
            Op::LocalSet(i) | Op::LocalTee(i) => {
                let i = *i;
                let tee = matches!(op, Op::LocalTee(_));
                let top = *self.stack.last().expect("valor");
                let ls = self.local_slot[i as usize];
                // Antes de cambiar la local, las demas entradas que la leen pasan a su ranura.
                let refs_below = self.local_refs[i as usize] - if top.src == Src::Local(i) { 1 } else { 0 };
                if refs_below > 0 {
                    // Las copias van antes de la instruccion que calcula el valor nuevo (que no lee
                    // esas ranuras ni escribe la local), para que esta siga pudiendo escribir en la
                    // local directamente.
                    let held = match (top.src, self.patch) {
                        (Src::Temp, Some((at, slot))) if slot == top.slot && at + 1 == self.code.ins.len() && !self.code.ins[at].writes_more() => {
                            self.code.ins.pop()
                        }
                        _ => None,
                    };
                    let len = self.stack.len();
                    for k in 0..len - 1 {
                        if self.stack[k].src == Src::Local(i) {
                            self.materialize(k);
                        }
                    }
                    if let Some(ins) = held {
                        let at = self.code.ins.len();
                        self.code.ins.push(ins);
                        self.patch = Some((at, top.slot));
                    }
                }
                let e = self.pop();
                if e.src == Src::Local(i) {
                    // local.get x; local.set x: nada que hacer.
                } else if let (Src::Temp, Some((at, slot))) = (e.src, self.patch) {
                    if !(slot == e.slot && at + 1 == self.code.ins.len() && self.code.ins[at].retarget(ls)) {
                        self.emit(if e.wide { Ins::Copy2 { d: ls, s: e.slot } } else { Ins::Copy { d: ls, s: e.slot } });
                    }
                } else {
                    match e.src {
                        Src::Const(v) => {
                            self.emit(Ins::Const { d: ls, v });
                        }
                        Src::Local(l) => {
                            let s = self.local_slot[l as usize];
                            self.emit(if e.wide { Ins::Copy2 { d: ls, s } } else { Ins::Copy { d: ls, s } });
                        }
                        Src::Temp => {
                            self.emit(if e.wide { Ins::Copy2 { d: ls, s: e.slot } } else { Ins::Copy { d: ls, s: e.slot } });
                        }
                    }
                }
                self.patch = None;
                if tee {
                    self.push(Src::Local(i), e.wide);
                }
            }
            Op::GlobalGet(g) => {
                let w = wide(self.m.globals[*g as usize].ty.val);
                let d = self.top_slot();
                if w {
                    self.emit(Ins::GlobalGet2 { d, g: *g });
                } else {
                    self.emit_val(Ins::GlobalGet { d, g: *g }, d);
                }
                self.push_temp(w);
            }
            Op::GlobalSet(g) => {
                let e = self.pop();
                let s = self.src(e);
                self.emit(if e.wide { Ins::GlobalSet2 { s, g: *g } } else { Ins::GlobalSet { s, g: *g } });
            }
            Op::TableGet(t) => self.cold(Cold::TableGet, 1, 1, *t, 0),
            Op::TableSet(t) => self.cold(Cold::TableSet, 2, 0, *t, 0),
            Op::TableSize(t) => self.cold(Cold::TableSize, 0, 1, *t, 0),
            Op::TableGrow(t) => self.cold(Cold::TableGrow, 2, 1, *t, 0),
            Op::TableFill(t) => self.cold(Cold::TableFill, 3, 0, *t, 0),
            Op::TableCopy { dst, src } => self.cold(Cold::TableCopy, 3, 0, *dst, *src),
            Op::TableInit { elem, table } => self.cold(Cold::TableInit, 3, 0, *elem, *table),
            Op::ElemDrop(e) => self.cold(Cold::ElemDrop, 0, 0, *e, 0),
            Op::Load(code, a) => self.mem_access(*code, a, true),
            Op::Store(code, a) => self.mem_access(*code, a, false),
            Op::MemorySize(m) => self.cold(Cold::MemorySize, 0, 1, *m, 0),
            Op::MemoryGrow(m) => self.cold(Cold::MemoryGrow, 1, 1, *m, 0),
            Op::MemoryFill(m) => self.cold(Cold::MemoryFill, 3, 0, *m, 0),
            Op::MemoryCopy { dst, src } => self.cold(Cold::MemoryCopy, 3, 0, *dst, *src),
            Op::MemoryInit { data, mem } => self.cold(Cold::MemoryInit, 3, 0, *data, *mem),
            Op::DataDrop(d) => self.cold(Cold::DataDrop, 0, 0, *d, 0),
            Op::Atomic(sub, a) => {
                use crate::ops::AtomicKind as K;
                let (kind, _, _) = crate::ops::atomic_info(*sub);
                let (n_in, out) = match kind {
                    K::Load => (1, true),
                    K::Store => (2, false),
                    K::Notify | K::Rmw(_) => (2, true),
                    K::Wait | K::Cmpxchg => (3, true),
                };
                let side = self.side(Side::Mem { mem: a.mem, off: a.offset, lane: 0 });
                let base = self.pop_materialized(n_in);
                self.emit(Ins::MemOp { k: ATOMIC_K + *sub as u16, v: base, a: base, side });
                if out {
                    self.push_temp(false);
                }
            }
            Op::AtomicFence => self.cold(Cold::AtomicFence, 0, 0, 0, 0),
            Op::I32Const(v) => {
                self.push(Src::Const(*v as u32 as u64), false);
            }
            Op::I64Const(v) => {
                self.push(Src::Const(*v as u64), false);
            }
            Op::F32Const(v) => {
                self.push(Src::Const(*v as u64), false);
            }
            Op::F64Const(v) => {
                self.push(Src::Const(*v), false);
            }
            Op::V128Const(v) => {
                self.code.consts.push(u128::from_le_bytes(*v));
                let k = self.code.consts.len() as u32 - 1;
                self.simd(12, k);
            }
            Op::Num(code) => {
                let code = *code;
                if code >= SIMD {
                    self.simd(code - SIMD, 0);
                } else {
                    let s = num_sig(code).expect("firma");
                    if s.params.len() == 1 { self.unop(code) } else { self.binop(code) }
                }
            }
            Op::RefNull(_) => {
                self.push(Src::Const(0), false);
            }
            Op::RefIsNull => self.unop(0x50),
            Op::RefFunc(f) => {
                let d = self.top_slot();
                self.emit_val(Ins::RefFunc { d, f: *f }, d);
                self.push_temp(false);
            }
            Op::RefEq => self.binop(0x51),
            Op::RefAsNonNull => {
                let len = self.stack.len();
                self.materialize(len - 1);
                let a = self.stack[len - 1].slot;
                self.emit(Ins::RefAsNonNull { a });
            }
            Op::BrOnNull(l) | Op::BrOnNonNull(l) => {
                let len = self.stack.len();
                self.materialize(len - 1);
                let r = self.stack[len - 1];
                let a = r.slot;
                let non_null = matches!(op, Op::BrOnNonNull(_));
                // Salta si (no) es null: con copias, un salto condicional en dos pasos.
                let skip = self.emit(if non_null { Ins::BrOnNull { a, t: 0 } } else { Ins::BrOnNonNull { a, t: 0 } });
                if non_null {
                    // La referencia va con los valores de la etiqueta.
                    self.br(*l);
                } else {
                    self.pop();
                    self.br(*l);
                    self.push_temp(false);
                }
                let here = self.pc();
                match &mut self.code.ins[skip] {
                    Ins::BrOnNull { t, .. } | Ins::BrOnNonNull { t, .. } => *t = here,
                    _ => {}
                }
                self.label_here();
                if non_null {
                    self.pop();
                }
            }
            Op::SimdLoad(0, a) if !old_simd() && a.mem == 0 && !self.m.memories[0].memory64 && !self.m.memories[0].shared && a.offset <= u32::MAX as u64 => {
                let addr = self.pop();
                let sa = self.src(addr);
                let d = addr.slot;
                self.emit_val(Ins::V128Load(M { v: d, a: sa, off: a.offset as u32 }), d);
                self.push_temp(true);
            }
            Op::SimdStore(a) if !old_simd() && a.mem == 0 && !self.m.memories[0].memory64 && !self.m.memories[0].shared && a.offset <= u32::MAX as u64 => {
                let v = self.pop();
                let addr = self.pop();
                let sv = self.src(v);
                let sa = self.src(addr);
                self.emit(Ins::V128Store(M { v: sv, a: sa, off: a.offset as u32 }));
            }
            Op::SimdLoad(sub, a) => {
                let side = self.side(Side::Mem { mem: a.mem, off: a.offset, lane: 0 });
                let base = self.pop_materialized(1);
                self.emit(Ins::MemOp { k: 0x100 + sub, v: base, a: base, side });
                self.push_temp(true);
            }
            Op::SimdLoadLane(sub, a, lane) | Op::SimdStoreLane(sub, a, lane) => {
                let side = self.side(Side::Mem { mem: a.mem, off: a.offset, lane: *lane });
                let base = self.pop_materialized(2);
                self.emit(Ins::MemOp { k: 0x100 + sub, v: base + 1, a: base, side });
                if matches!(op, Op::SimdLoadLane(..)) {
                    self.push_temp(true);
                }
            }
            Op::SimdStore(a) => {
                let side = self.side(Side::Mem { mem: a.mem, off: a.offset, lane: 0 });
                let base = self.pop_materialized(2);
                self.emit(Ins::MemOp { k: 0x100 + 11, v: base + 1, a: base, side });
            }
            Op::SimdExtract(sub, lane) | Op::SimdReplace(sub, lane) => self.simd(*sub, *lane as u32),
            Op::Shuffle(l) if !old_simd() && crate::simd::shuffle_kind(l).is_some() => {
                let (op, imm) = crate::simd::shuffle_kind(l).unwrap_or((13, 0));
                self.simd(op, imm);
            }
            Op::Shuffle(l) => {
                self.code.consts.push(u128::from_le_bytes(*l));
                let k = self.code.consts.len() as u32 - 1;
                self.simd(13, k);
            }
            Op::RefTest(rt) | Op::RefCast(rt) => {
                let len = self.stack.len();
                self.materialize(len - 1);
                let a = self.stack[len - 1].slot;
                let side = self.side(Side::Cast { nullable: rt.nullable, heap: rt.heap });
                if let Op::RefTest(_) = op {
                    self.pop();
                    self.emit(Ins::RefTest { d: a, a, side });
                    self.push_temp(false);
                } else {
                    self.emit(Ins::RefCast { a, side });
                }
            }
            Op::BrOnCast { label, to, .. } | Op::BrOnCastFail { label, to, .. } => {
                let len = self.stack.len();
                self.materialize(len - 1);
                let a = self.stack[len - 1].slot;
                let side = self.side(Side::Cast { nullable: to.nullable, heap: to.heap });
                let c = self.push_temp(false);
                self.emit(Ins::RefTest { d: c, a, side });
                if let Op::BrOnCastFail { .. } = op {
                    self.emit(Ins::I32Eqz(ins::U { d: c, a: c }));
                }
                self.pop();
                self.br_if(*label, Cond::Reg(c));
            }
            // La codificacion es la misma en las dos jerarquias: solo cambia el tipo.
            Op::AnyConvertExtern | Op::ExternConvertAny => {}
            _ => {
                let Some((g, n_in, out, x, y)) = self.gc_shape(op) else { return Err(unsupported(at)) };
                let base = if n_in > 0 { self.pop_materialized(n_in) } else { self.top_slot() };
                self.emit(Ins::Gc { op: g, base, x, y });
                if let Some(w) = out {
                    self.push_temp(w);
                }
            }
        }
        Ok(false)
    }
}

/// Traduce el cuerpo de la funcion `f` (ya validado).
pub(crate) fn compile_func(m: &Module, f: u32, body: &FuncBody) -> Result<Code, Error> {
    let ty = m.funcs[f as usize];
    let ft = m.types[ty as usize].func().cloned().unwrap_or_default();
    let mut local_slot = Vec::new();
    let mut local_wide = Vec::new();
    let mut slot = 0u32;
    for t in ft.params.iter().copied().chain(body.locals.iter().flat_map(|&(n, t)| std::iter::repeat_n(t, n as usize))) {
        local_slot.push(slot);
        local_wide.push(wide(t));
        slot += if wide(t) { 2 } else { 1 };
    }
    let param_slots: u32 = ft.params.iter().map(|t| if wide(*t) { 2 } else { 1 }).sum();
    let result_slots: u32 = ft.results.iter().map(|t| if wide(*t) { 2 } else { 1 }).sum();
    let nlocals = local_slot.len();
    let extras = count_extras(m, body)?;
    let temp_base = slot + extras;
    let mut t = Tr {
        m,
        code: Code { param_slots, local_slots: slot, ..Code::default() },
        stack: Vec::new(),
        frames: Vec::new(),
        local_slot,
        local_wide,
        local_refs: vec![0; nlocals],
        max_slot: temp_base.max(result_slots),
        extra: slot,
        temp_base,
        patch: None,
        fence: 0,
        dead: 0,
        pending_local: Vec::new(),
    };
    t.frames.push(Frame {
        kind: Kind::Func,
        height: 0,
        base: 0,
        params: vec![],
        results: ft.results.iter().map(|t| wide(*t)).collect(),
        start: 0,
        fixups: vec![],
        else_fix: None,
        save: NONE,
        unreachable: false,
        group: NONE,
        catches: vec![],
        exn: NONE,
        try_end: 0,
    });
    let mut r = Reader::new(&m.bytes[body.code.clone()], body.code.start);
    loop {
        let at = r.offset();
        let op = ops::read_op(&mut r)?;
        if t.op(&op, at)? {
            break;
        }
    }
    // El interprete ve cada marco como una ventana fija de ranuras (indices enmascarados).
    if t.max_slot as usize >= crate::exec::FRAME_WINDOW {
        return Err(Error::invalid(body.code.start, "function frame too large"));
    }
    t.code.frame_slots = t.max_slot;
    fuse_branches(&mut t.code.ins);
    // Longitud potencia de dos (relleno de `unreachable`): el interprete enmascara el contador y asi
    // no comprueba limites en cada instruccion.
    t.code.len = t.code.ins.len() as u32;
    let n = t.code.ins.len().next_power_of_two();
    t.code.ins.resize(n, Ins::Unreachable);
    Ok(t.code)
}

/// Saltos ya resueltos: los de vuelta a un bucle cobran ellos el presupuesto de la cabecera
/// (`Fuel`, que solo se ejecuta al entrar) y `i32.add` con inmediato seguido de salto se funde.
/// No cambia la posicion de ninguna instruccion: la que queda detras sigue ahi para quien salte a
/// ella. Las ranuras caben en 16 bits (ventana del marco).
fn fuse_branches(ins: &mut [Ins]) {
    let n16 = |x: u32| x as u16;
    for i in 0..ins.len() {
        let t = match ins[i] {
            Ins::Br(t) => t,
            Ins::BrIf { t, .. } | Ins::BrIfNot { t, .. } | Ins::BrCmp { t, .. } | Ins::BrCmpI { t, .. } => t,
            _ => continue,
        };
        let back = t as usize <= i;
        let Some(&Ins::Fuel(cost)) = ins.get(t as usize).filter(|_| back) else { continue };
        let t = t + 1;
        ins[i] = match ins[i] {
            Ins::Br(_) => Ins::BrFuel { t, cost },
            Ins::BrIf { c, .. } => Ins::BrIfFuel { c, t, cost },
            Ins::BrIfNot { c, .. } => Ins::BrIfNotFuel { c, t, cost },
            Ins::BrCmp { op, a, b, .. } => Ins::BrCmpFuel { op, a: n16(a), b: n16(b), cost, t },
            Ins::BrCmpI { op, a, imm, .. } => Ins::BrCmpIFuel { op, a: n16(a), imm, t, cost },
            x => x,
        };
    }
    // `I32Add` + `BrCmp` sobre su resultado, y dos `BrCmp` al mismo destino (de izquierda a
    // derecha: cada fusion lee la instruccion siguiente antes de que se funda con la otra).
    for i in 0..ins.len().saturating_sub(1) {
        match (ins[i], ins[i + 1]) {
            (Ins::I32Add(x), Ins::BrCmp { op, a, b, t }) if a == x.d || b == x.d => {
                let (op, c) = if a == x.d { (op, b) } else { (op.swap(), a) };
                ins[i] = Ins::I32AddBrCmp { op, d: n16(x.d), a: n16(x.a), b: n16(x.b), c: n16(c), t };
            }
            // Carga que se queda en una ranura y `br_if` sobre ella.
            (Ins::I32Load(m), Ins::BrIf { c, t }) if c == m.v => {
                ins[i] = Ins::LoadBrNz { v: n16(m.v), a: n16(m.a), off: m.off, t };
            }
            (Ins::I32Load(m), Ins::BrIfNot { c, t }) if c == m.v => {
                ins[i] = Ins::LoadBrZ { v: n16(m.v), a: n16(m.a), off: m.off, t };
            }
            (Ins::BrCmp { op: op1, a: a1, b: b1, t }, Ins::BrCmp { op: op2, a: a2, b: b2, t: t2 }) if t == t2 => {
                ins[i] = Ins::BrCmpOr { op1, op2, a1: n16(a1), b1: n16(b1), a2: n16(a2), b2: n16(b2), t };
            }
            // Contador de bucle: `d += imm` y comparacion de `d` (con otra ranura o una constante).
            (Ins::I32AddI(x), next) if x.a == x.d && i16::try_from(x.imm as i32).is_ok() => {
                let (d, imm) = (n16(x.d), x.imm as i32 as i16);
                let cmp = match next {
                    Ins::BrCmp { op, a, b, t } => Some((op, a, b, t, 0)),
                    Ins::BrCmpFuel { op, a, b, cost, t } => Some((op, a as u32, b as u32, t, cost)),
                    _ => None,
                };
                if let Some((op, a, b, t, cost)) = cmp
                    && (a == x.d || b == x.d)
                    && let Ok(cost) = u16::try_from(cost)
                {
                    let (op, c) = if a == x.d { (op, b) } else { (op.swap(), a) };
                    ins[i] = Ins::I32AddIBrCmp { op, d, imm, c: n16(c), cost, t };
                }
                let cmpi = match next {
                    Ins::BrCmpI { op, a, imm, t } => Some((op, a, imm, t, 0)),
                    Ins::BrCmpIFuel { op, a, imm, t, cost } => Some((op, a as u32, imm, t, cost)),
                    _ => None,
                };
                if let Some((op, a, k, t, cost)) = cmpi
                    && a == x.d
                    && let Ok(cost) = u16::try_from(cost)
                {
                    ins[i] = Ins::I32AddIBrCmpI { op, d, imm, cost, k, t };
                }
            }
            _ => {}
        }
    }
    for i in 1..ins.len() {
        // El coste va en 16 bits: un bucle mas largo conserva su `BrFuel` (cobrarlo de menos
        // retrasaria las interrupciones).
        let (t, cost) = match ins[i] {
            Ins::Br(t) => (t, 0),
            Ins::BrFuel { t, cost } => match u16::try_from(cost) {
                Ok(c) => (t, c),
                Err(_) => continue,
            },
            _ => continue,
        };
        if let Ins::I32AddI(x) = ins[i - 1] {
            ins[i - 1] = Ins::I32AddIBr { d: n16(x.d), a: n16(x.a), cost, imm: x.imm, t };
        }
    }
    // Almacenamiento por el puntero de un contador de bucle justo antes de su `I32AddIBrCmp`.
    for i in 1..ins.len() {
        if let (Ins::I32Store(m), Ins::I32AddIBrCmp { op, d, imm, c, cost, t }) = (ins[i - 1], ins[i])
            && m.a == d as u32
            && m.off == 0
            && let Ok(v) = u16::try_from(m.v)
            && let Ok(imm) = i8::try_from(imm)
        {
            ins[i - 1] = Ins::I32StoreAddIBrCmp { op, v, d, imm, c, cost, t };
        }
    }
    // Un `I32AddIBr` que salta a otro (sin cobrar el primero; los dos sobre su propia ranura): uno
    // solo. El destino sigue ahi para los demas saltos.
    for i in 0..ins.len() {
        let Ins::I32AddIBr { d: d1, a: a1, cost: 0, imm: imm1, t } = ins[i] else { continue };
        let Some(&Ins::I32AddIBr { d: d2, a: a2, cost, imm: imm2, t: t2 }) = ins.get(t as usize) else { continue };
        if let (true, true, Ok(imm1), Ok(imm2)) = (d1 == a1, d2 == a2, i16::try_from(imm1 as i32), i16::try_from(imm2 as i32)) {
            ins[i] = Ins::I32AddI2Br { d1, imm1, d2, imm2, cost, t: t2 };
        }
    }
}

/// Ranuras extra que necesita el cuerpo: una por `try` heredado y las de los parametros de cada `if`.
fn count_extras(m: &Module, body: &FuncBody) -> Result<u32, Error> {
    let mut r = Reader::new(&m.bytes[body.code.clone()], body.code.start);
    let mut n = 0u32;
    while !r.is_empty() {
        match ops::read_op(&mut r)? {
            Op::Try(_) => n += 1,
            Op::If(BlockType::Func(t)) => {
                if let Some(f) = m.types.get(t as usize).and_then(|t| t.func()) {
                    n += f.params.iter().map(|t| if wide(*t) { 2 } else { 1 }).sum::<u32>();
                }
            }
            _ => {}
        }
    }
    Ok(n)
}
