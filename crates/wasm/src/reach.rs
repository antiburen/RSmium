//! Que sigue alcanzable en un almacen y como soltar lo que no.
//!
//! El almacen no sabe nada de su anfitrion. El anfitrion marca lo que el alcanza ([`Store::mark`]), deja
//! que el almacen siga sus referencias ([`Store::mark_run`]), mira lo recien alcanzado
//! ([`Marks::take_fresh`], que puede traer mas cosas suyas que marcar) y, cuando ya no sale nada nuevo,
//! barre ([`Store::sweep`]). Los huecos libres se reutilizan: los indices vivos no cambian nunca.

use crate::gc::{TAG_MASK, TAG_OBJ};
use crate::store::{CompiledModule, FuncInst, GlobalInst, MemInst, Store, TableInst};
use crate::types::{GlobalType, Hierarchy, RefType, ValType, hierarchy};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// Algo del almacen (o de su anfitrion) que se puede alcanzar.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Node {
    Instance(u32),
    Func(u32),
    Memory(u32),
    Table(u32),
    Global(u32),
    Tag(u32),
    Exn(u32),
    /// Asa de un valor del anfitrion (`externref`).
    Extern(u32),
    /// Funcion del anfitrion, por el `id` de [`Store::alloc_host_func`].
    Import(u32),
    /// Objeto de GC, por su referencia codificada.
    Object(u64),
}

/// Lo alcanzado en un marcado.
#[derive(Default, Debug)]
pub struct Marks {
    seen: HashSet<Node>,
    work: Vec<Node>,
    fresh: Vec<Node>,
}

impl Marks {
    pub fn reached(&self, n: Node) -> bool {
        self.seen.contains(&n)
    }

    /// Lo alcanzado desde la ultima llamada.
    pub fn take_fresh(&mut self) -> Vec<Node> {
        std::mem::take(&mut self.fresh)
    }

    fn add(&mut self, n: Node) {
        if self.seen.insert(n) {
            self.work.push(n);
            self.fresh.push(n);
        }
    }

    /// Una referencia guardada en un sitio de la jerarquia `h`.
    fn value(&mut self, h: Hierarchy, v: u64) {
        let index = || v.wrapping_sub(1) as u32;
        match h {
            _ if v == 0 => {}
            Hierarchy::Func => self.add(Node::Func(index())),
            Hierarchy::Exn => self.add(Node::Exn(index())),
            _ => match v & TAG_MASK {
                TAG_OBJ => self.add(Node::Object(v)),
                0 => self.add(Node::Extern(index())),
                _ => {}
            },
        }
    }
}

/// Huecos libres, generaciones y lo que no se puede soltar aun.
#[derive(Default, Debug)]
pub(crate) struct Slots {
    pub funcs: BTreeSet<u32>,
    pub instances: BTreeSet<u32>,
    pub memories: BTreeSet<u32>,
    pub tables: BTreeSet<u32>,
    pub globals: BTreeSet<u32>,
    pub tags: BTreeSet<u32>,
    pub exns: BTreeSet<u32>,
    /// Veces que se ha soltado cada hueco (solo los soltados alguna vez).
    generations: HashMap<Node, u32>,
    pins: Vec<Node>,
    /// Lo creado por la instanciacion en curso mientras nada de ella ha podido escapar.
    pub journal: Option<Vec<Node>>,
    /// Modulo de las instancias soltadas.
    empty: Option<Arc<CompiledModule>>,
}

impl Slots {
    pub(crate) fn note(&mut self, n: Node) {
        if let Some(j) = &mut self.journal {
            j.push(n);
        }
    }
}

/// Guarda `x` en un hueco libre, o al final.
pub(crate) fn place<T>(v: &mut Vec<T>, holes: &mut BTreeSet<u32>, x: T) -> u32 {
    match holes.pop_first() {
        Some(i) => {
            v[i as usize] = x;
            i
        }
        None => {
            v.push(x);
            v.len() as u32 - 1
        }
    }
}

impl Store {
    /// Cuantas veces se ha soltado el hueco `n`: quien guarda un indice puede comprobar que sigue siendo
    /// lo que era.
    pub fn generation(&self, n: Node) -> u32 {
        self.slots.generations.get(&n).copied().unwrap_or(0)
    }

    /// Retiene `n` (y lo que alcanza) hasta [`Store::unpin`] con la marca devuelta. Se anidan.
    pub fn pin(&mut self, n: Node) -> usize {
        self.slots.pins.push(n);
        self.slots.pins.len() - 1
    }

    /// La marca para soltar de una vez lo que se fije desde ahora.
    pub fn pin_mark(&self) -> usize {
        self.slots.pins.len()
    }

    pub fn unpin(&mut self, mark: usize) {
        self.slots.pins.truncate(mark);
    }

    /// Un marcado con las raices del propio almacen: lo que hay en ejecucion (marcos y, por lo que
    /// parezcan, los valores de la pila), lo fijado y las raices de GC del anfitrion.
    pub fn mark_start(&self) -> Marks {
        let mut m = Marks::default();
        for f in &self.frames {
            m.add(Node::Instance(f.inst));
        }
        for &v in &self.stack[..self.sp.min(self.stack.len())] {
            match v & TAG_MASK {
                TAG_OBJ => m.add(Node::Object(v)),
                0 if v != 0 && v <= u32::MAX as u64 => {
                    let i = (v - 1) as u32;
                    m.add(Node::Func(i));
                    m.add(Node::Exn(i));
                    m.add(Node::Extern(i));
                }
                _ => {}
            }
        }
        for &n in &self.slots.pins {
            m.add(n);
        }
        for v in self.gc_host_roots() {
            m.value(Hierarchy::Any, v);
        }
        m
    }

    pub fn mark(&self, m: &mut Marks, n: Node) {
        m.add(n);
    }

    /// Sigue las referencias de todo lo marcado.
    pub fn mark_run(&self, m: &mut Marks) {
        while let Some(n) = m.work.pop() {
            match n {
                Node::Instance(i) => self.mark_instance(m, i),
                Node::Func(f) => match self.funcs.get(f as usize) {
                    Some(FuncInst::Wasm { inst, .. }) => m.add(Node::Instance(*inst)),
                    Some(FuncInst::Host { id, .. }) if *id != u32::MAX => m.add(Node::Import(*id)),
                    _ => {}
                },
                Node::Table(t) => {
                    if let Some(t) = self.tables.get(t as usize) {
                        let h = hierarchy(&self.registry.types, t.elem.heap);
                        for &v in &t.elems {
                            m.value(h, v);
                        }
                    }
                }
                Node::Global(g) => {
                    if let Some(g) = self.globals.get(g as usize)
                        && let ValType::Ref(r) = g.ty.val
                    {
                        m.value(hierarchy(&self.registry.types, r.heap), g.lo);
                    }
                }
                Node::Exn(e) => self.mark_exn(m, e),
                Node::Object(v) => self.gc_children(v, |r, c| m.value(hierarchy(&self.registry.types, r.heap), c)),
                Node::Memory(_) | Node::Tag(_) | Node::Extern(_) | Node::Import(_) => {}
            }
        }
    }

    fn mark_instance(&self, m: &mut Marks, i: u32) {
        let Some(x) = self.instances.get(i as usize) else { return };
        x.funcs.iter().for_each(|&f| m.add(Node::Func(f)));
        x.tables.iter().for_each(|&t| m.add(Node::Table(t)));
        x.mems.iter().for_each(|&mm| m.add(Node::Memory(mm)));
        x.globals.iter().for_each(|&g| m.add(Node::Global(g)));
        x.tags.iter().for_each(|&t| m.add(Node::Tag(t)));
        for (seg, e) in x.elems.iter().zip(&x.module.module.elems) {
            let h = hierarchy(&self.registry.types, crate::store::canon_ref(&x.types, e.ty).heap);
            for &v in seg {
                m.value(h, v);
            }
        }
    }

    fn mark_exn(&self, m: &mut Marks, e: u32) {
        let Some(x) = self.exns.get(e as usize).filter(|_| !self.slots.exns.contains(&e)) else { return };
        m.add(Node::Tag(x.tag));
        let Some(&ty) = self.tags.get(x.tag as usize) else { return };
        let mut k = 0;
        for &p in &self.registry.func(ty).params {
            if let ValType::Ref(r) = p
                && let Some(&v) = x.vals.get(k)
            {
                m.value(hierarchy(&self.registry.types, r.heap), v);
            }
            k += if p == ValType::V128 { 2 } else { 1 };
        }
    }

    /// Suelta todo lo no alcanzado y devuelve su presupuesto. El marcado tiene que estar completo
    /// ([`Store::mark_run`] sin nada nuevo del anfitrion).
    pub fn sweep(&mut self, m: &Marks) {
        type Kind = (fn(u32) -> Node, usize, fn(&Slots) -> &BTreeSet<u32>);
        let kinds: [Kind; 7] = [
            (Node::Instance, self.instances.len(), |s| &s.instances),
            (Node::Func, self.funcs.len(), |s| &s.funcs),
            (Node::Memory, self.memories.len(), |s| &s.memories),
            (Node::Table, self.tables.len(), |s| &s.tables),
            (Node::Global, self.globals.len(), |s| &s.globals),
            (Node::Tag, self.tags.len(), |s| &s.tags),
            (Node::Exn, self.exns.len(), |s| &s.exns),
        ];
        for (node, len, holes) in kinds {
            for i in 0..len as u32 {
                if !m.reached(node(i)) && !holes(&self.slots).contains(&i) {
                    self.free_slot(node(i));
                }
            }
        }
        self.gc_drop_unless(|v| m.reached(Node::Object(v)));
    }

    /// Vacia el hueco `n`, devuelve lo que tenia cobrado y lo deja para reutilizar.
    pub(crate) fn free_slot(&mut self, n: Node) {
        match n {
            Node::Instance(i) => {
                if self.slots.empty.is_none() {
                    self.slots.empty = Some(Arc::new(CompiledModule::default()));
                }
                let (Some(x), Some(empty)) = (self.instances.get_mut(i as usize), &self.slots.empty) else { return };
                *x = crate::store::Instance::empty(empty.clone());
                self.slots.instances.insert(i);
            }
            Node::Func(i) => {
                let Some(x) = self.funcs.get_mut(i as usize) else { return };
                *x = FuncInst::Host { ty: x.ty(), id: u32::MAX };
                self.slots.funcs.insert(i);
            }
            Node::Memory(i) => {
                let Some(x) = self.memories.get_mut(i as usize) else { return };
                let charged = x.charged;
                *x = MemInst { data: Vec::new(), shm: None, charged: 0, max_pages: 0, declared: true, memory64: false, shared: false };
                self.slots.memories.insert(i);
                self.release(charged);
            }
            Node::Table(i) => {
                let Some(x) = self.tables.get_mut(i as usize) else { return };
                let charged = x.charged;
                *x = TableInst { elems: Vec::new(), charged: 0, max: Some(0), elem: RefType::FUNCREF, table64: false };
                self.slots.tables.insert(i);
                self.release(charged);
            }
            Node::Global(i) => {
                let Some(x) = self.globals.get_mut(i as usize) else { return };
                *x = GlobalInst { lo: 0, hi: 0, ty: GlobalType { val: ValType::I32, mutable: false } };
                self.slots.globals.insert(i);
            }
            Node::Tag(i) => {
                if (i as usize) >= self.tags.len() {
                    return;
                }
                self.slots.tags.insert(i);
            }
            Node::Exn(i) => {
                let Some(x) = self.exns.get_mut(i as usize) else { return };
                x.vals = Vec::new();
                self.slots.exns.insert(i);
            }
            Node::Extern(_) | Node::Import(_) | Node::Object(_) => return,
        }
        *self.slots.generations.entry(n).or_insert(0) += 1;
    }
}
