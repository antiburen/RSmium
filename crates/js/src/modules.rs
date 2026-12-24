//! Modulos ES: registros, enlazado con celdas compartidas y evaluacion (tambien con
//! `await` de nivel superior). Los recorridos del grafo son iterativos: su profundidad la
//! decide la pagina. El motor no resuelve especificadores ni carga nada: lo hace el anfitrion.

use crate::api::JsError;
use crate::bytecode::{EntryOut, Unit};
use crate::eval::{MAX_SOURCE, PreMap, front_end};
use crate::heap::*;
use crate::lexer::SynErr;
use crate::parser::Goal;
use crate::runtime::*;
use crate::strings::Str;
use crate::value::*;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

/// Identificador de un modulo dentro de su [`Runtime`]. Los modulos viven tanto como el runtime.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ModuleId(pub(crate) u32);

/// Modulo que otro necesita.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ModuleRequest {
    /// Especificador tal como aparece en el fuente.
    pub specifier: String,
    /// Atributo `type` (`with { type: "json" }`), si lo hay.
    pub module_type: Option<String>,
    /// Posicion del especificador en el fuente, desde 1.
    pub line: u32,
    pub column: u32,
}

/// Peticion de `import()` que el anfitrion debe terminar con [`Runtime::finish_dynamic_import`].
pub struct DynamicImport {
    /// Especificador ya convertido a cadena.
    pub specifier: String,
    /// Atributo `type`, si lo hay.
    pub module_type: Option<String>,
    /// Nombre del fuente (script o modulo) que la hizo.
    pub referrer: String,
    /// Modulo que la hizo; `None` si fue un script clasico.
    pub module: Option<ModuleId>,
    /// Promesa que recibio el script. Hay que enraizarla para conservarla.
    pub promise: Value,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Status {
    Unlinked,
    Linked,
    Evaluating,
    EvaluatingAsync,
    Evaluated,
}

/// Turno de evaluacion asincrona.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Turn {
    Unset,
    Pending(u64),
    Done,
}

struct Request {
    specifier: String,
    module_type: Option<String>,
    pos: u32,
    loaded: Option<u32>,
}

#[derive(Clone, Copy)]
enum Export {
    /// Indice de celda.
    Local(u32),
    /// Peticion y nombre en el otro modulo (None: su espacio de nombres).
    Indirect(u32, Option<PropKey>),
}

#[derive(Clone, Copy)]
struct Entry {
    request: u32,
    name: Option<PropKey>,
    pos: u32,
}

struct Module {
    source: Rc<Source>,
    status: Status,
    requests: Vec<Request>,
    cells: Vec<Value>,
    /// Importaciones y la celda que ocupan; se vacia al enlazar.
    imports: Vec<(Entry, u32)>,
    /// Reexportaciones por comprobar; se vacia al enlazar.
    indirect: Vec<(Entry, PropKey)>,
    exports: IdMap<PropKey, Export>,
    stars: Vec<u32>,
    /// Funcion raiz; se suelta al ejecutarla.
    run: Option<ObjId>,
    has_init: bool,
    has_tla: bool,
    error: Option<Value>,
    promise: Option<ObjId>,
    /// Numero de orden y menor antepasado del recorrido en curso.
    dfs: (u32, u32),
    cycle_root: u32,
    turn: Turn,
    /// Modulos que esperan a este para evaluarse.
    parents: Vec<u32>,
    pending: u32,
    /// Celda con el objeto espacio de nombres.
    namespace: Option<Value>,
    meta: Option<ObjId>,
}

impl Module {
    /// Modulo sin codigo ni dependencias.
    fn new(source: Rc<Source>) -> Module {
        Module {
            source,
            status: Status::Unlinked,
            requests: Vec::new(),
            cells: Vec::new(),
            imports: Vec::new(),
            indirect: Vec::new(),
            exports: IdMap::default(),
            stars: Vec::new(),
            run: None,
            has_init: false,
            has_tla: false,
            error: None,
            promise: None,
            dfs: (0, 0),
            cycle_root: 0,
            turn: Turn::Unset,
            parents: Vec::new(),
            pending: 0,
            namespace: None,
            meta: None,
        }
    }
}

type MetaHook = Rc<dyn Fn(&mut Runtime, ModuleId, Value)>;
type ImportHook = Rc<dyn Fn(&mut Runtime, DynamicImport)>;

#[derive(Default)]
pub(crate) struct Modules {
    list: Vec<Module>,
    turns: u64,
    /// Hay una evaluacion sincrona en curso.
    busy: bool,
    /// Espacios de nombres creados cuyas exportaciones faltan por resolver.
    unfilled: Vec<u32>,
    /// Enganches del anfitrion por realm: con varios documentos en un runtime, cada uno atiende
    /// los de su codigo.
    hooks: Vec<(u16, Hooks)>,
    /// Los primeros que se pusieron y su realm, para los realms sin los suyos.
    first: Option<(u16, Hooks)>,
}

#[derive(Default, Clone)]
struct Hooks {
    meta: Option<MetaHook>,
    import: Option<ImportHook>,
}

fn key_val(k: PropKey) -> Value {
    match k {
        PropKey::Str(s) => Value::str(s),
        PropKey::Sym(s) => Value::sym(s),
        PropKey::Index(_) => Value::UNDEFINED,
    }
}

impl Modules {
    fn hooks_of(&self, realm: u16) -> Hooks {
        let own = self.hooks.iter().find(|h| h.0 == realm).map(|h| h.1.clone()).unwrap_or_default();
        let first = self.first.as_ref().map(|f| f.1.clone()).unwrap_or_default();
        Hooks { meta: own.meta.or(first.meta), import: own.import.or(first.import) }
    }
    fn set_hooks(&mut self, realm: u16, f: impl Fn(&mut Hooks)) {
        let first = self.first.get_or_insert_with(|| (realm, Hooks::default()));
        if first.0 == realm {
            f(&mut first.1);
        }
        if !self.hooks.iter().any(|h| h.0 == realm) {
            self.hooks.push((realm, Hooks::default()));
        }
        for h in self.hooks.iter_mut().filter(|h| h.0 == realm) {
            f(&mut h.1);
        }
    }
    /// El realm se solto: sus enganches (y lo que guarden) con el.
    pub(crate) fn forget_realm(&mut self, realm: u16) {
        self.hooks.retain(|h| h.0 != realm);
        self.first.take_if(|f| f.0 == realm);
    }

    pub(crate) fn mark(&self, heap: &mut Heap) {
        for m in &self.list {
            for v in m.cells.iter().chain(&m.error).chain(&m.namespace) {
                heap.mark(*v);
            }
            for o in m.run.iter().chain(&m.promise).chain(&m.meta) {
                heap.mark(Value::obj(*o));
            }
            for (k, e) in &m.exports {
                heap.mark(key_val(*k));
                if let Export::Indirect(_, Some(k)) = e {
                    heap.mark(key_val(*k));
                }
            }
            for k in m.imports.iter().filter_map(|e| e.0.name) {
                heap.mark(key_val(k));
            }
            for (e, k) in &m.indirect {
                heap.mark(key_val(*k));
                heap.mark(e.name.map_or(Value::UNDEFINED, key_val));
            }
        }
    }
    fn dep(&self, m: u32, request: u32) -> Option<u32> {
        self.list[m as usize].requests.get(request as usize).and_then(|r| r.loaded)
    }
}

enum Found {
    None,
    Ambiguous,
    Cell(Value),
}

const INTERRUPTED: &str = "Module evaluation was interrupted";

impl Runtime {
    // ---- creacion ----
    /// Crea un modulo; con `prepared`, lo que dio su analisis en otro hilo.
    pub(crate) fn create_module_from(&mut self, text: &[u16], name: &str, prepared: Option<(Result<Unit, SynErr>, Arc<PreMap>)>) -> Res<ModuleId> {
        if text.len() > MAX_SOURCE {
            return Err(self.range_err("Source text is too large"));
        }
        self.charge(text.len())?;
        let index = self.modules.list.len() as u32;
        let mut source = Source::new(name, text);
        source.module = Some(index);
        source.origin = std::mem::take(&mut self.next_origin);
        let (unit, pre) = match prepared {
            Some((unit, pre)) => (Some(unit), Some(pre)),
            None => (None, None),
        };
        source.pre = pre;
        let source = Rc::new(source);
        let unit = unit.unwrap_or_else(|| front_end(text, &Goal::Module, true, self.limits.parse_depth, None, 0));
        let mut unit = match unit {
            Ok(u) => u,
            Err(e) => return Err(self.syntax_err(&e, &source)),
        };
        let out = unit.module.take().unwrap_or_default();
        let (id, code) = self.load_unit(unit, source.clone(), false, None, None)?;
        let consts = code.consts.clone();
        let text_of = |rt: &mut Runtime, c: u32| consts.consts[c as usize].as_str().map_or_else(String::new, |s| rt.s(s).view().to_utf8());
        let key_of = |rt: &mut Runtime, c: u32| match consts.consts[c as usize].as_str() {
            Some(s) => {
                let s = rt.s(s);
                rt.key_of_str(s)
            }
            None => atom::EMPTY,
        };
        let entry = |rt: &mut Runtime, e: &EntryOut| Entry { request: e.request, name: e.name.map(|n| key_of(rt, n)), pos: e.pos };
        let request = |rt: &mut Runtime, &(s, t, pos): &(u32, Option<u32>, u32)| Request {
            specifier: text_of(rt, s),
            module_type: t.map(|t| text_of(rt, t)),
            pos,
            loaded: None,
        };
        let requests = out.requests.iter().map(|r| request(self, r)).collect();
        let cells: Vec<Value> = out.cells.iter().map(|&tdz| self.module_cell(if tdz { Value::EMPTY } else { Value::UNDEFINED })).collect();
        let imports = out.imports.iter().map(|e| (entry(self, e), e.target)).collect();
        let indirect: Vec<(Entry, PropKey)> = out.indirect.iter().map(|e| (entry(self, e), key_of(self, e.target))).collect();
        let mut exports: IdMap<PropKey, Export> = out.locals.iter().map(|&(n, c)| (key_of(self, n), Export::Local(c))).collect();
        exports.extend(indirect.iter().map(|&(e, k)| (k, Export::Indirect(e.request, e.name))));
        let run = self.make_closure(id, code, Box::default());
        self.heap.charge(256 + cells.len() * 8 + exports.len() * 32);
        let md = Module {
            imports,
            indirect,
            exports,
            requests,
            cells,
            stars: out.stars,
            run: Some(run),
            has_init: out.has_init,
            has_tla: out.has_tla,
            ..Module::new(source)
        };
        self.modules.list.push(md);
        Ok(ModuleId(index))
    }
    fn module_cell(&mut self, v: Value) -> Value {
        let c = Value::cell(self.heap.alloc_cell(v, Value::UNDEFINED));
        self.tmp.push(c);
        c
    }
    fn create_json_module(&mut self, text: &str, name: &str) -> Res<ModuleId> {
        self.charge(text.len())?;
        let v = self.json_parse(&Str::from_utf8(text))?;
        self.keep(v);
        let cell = self.module_cell(v);
        let index = self.modules.list.len() as u32;
        let exports = [(atom::DEFAULT, Export::Local(0))].into_iter().collect();
        self.modules.list.push(Module { cells: vec![cell], exports, ..Module::new(Rc::new(Source::new(name, &[]))) });
        Ok(ModuleId(index))
    }

    // ---- enlazado ----
    /// ResolveExport: celda a la que apunta `key`, atravesando reexportaciones.
    fn resolve_export(&mut self, m: u32, key: PropKey) -> Res<Found> {
        if let Some(&Export::Local(c)) = self.modules.list[m as usize].exports.get(&key) {
            return Ok(Found::Cell(self.modules.list[m as usize].cells[c as usize]));
        }
        let mut seen: HashSet<(u32, PropKey)> = HashSet::new();
        let mut stack = vec![(m, key)];
        let mut found = None;
        while let Some((m, key)) = stack.pop() {
            if !seen.insert((m, key)) {
                continue;
            }
            self.tick()?;
            let md = &self.modules.list[m as usize];
            let hit = match md.exports.get(&key) {
                Some(&Export::Local(c)) => md.cells[c as usize],
                Some(&Export::Indirect(r, name)) => {
                    let Some(dep) = self.modules.dep(m, r) else { continue };
                    match name {
                        Some(n) => {
                            stack.push((dep, n));
                            continue;
                        }
                        None => self.namespace_cell(dep),
                    }
                }
                None => {
                    if key != atom::DEFAULT {
                        stack.extend(md.stars.iter().rev().filter_map(|&r| self.modules.dep(m, r)).map(|d| (d, key)));
                    }
                    continue;
                }
            };
            if found.is_some_and(|f| f != hit) {
                return Ok(Found::Ambiguous);
            }
            found = Some(hit);
        }
        Ok(found.map_or(Found::None, Found::Cell))
    }

    /// Celda con el espacio de nombres de `m`. Sus exportaciones se anaden en `fill_namespaces`.
    fn namespace_cell(&mut self, m: u32) -> Value {
        if let Some(c) = self.modules.list[m as usize].namespace {
            return c;
        }
        let tag = Value::str(self.intern("Module"));
        let data = NamespaceData { tag, ..NamespaceData::default() };
        let o = self.alloc(Object { kind: Kind::Namespace(Box::new(data)), flags: 0, ..Object::default() });
        let cell = self.module_cell(Value::obj(o));
        self.modules.list[m as usize].namespace = Some(cell);
        self.modules.unfilled.push(m);
        cell
    }
    fn fill_namespaces(&mut self) -> Res<()> {
        while let Some(&m) = self.modules.unfilled.last() {
            let mut names: Vec<PropKey> = Vec::new();
            let (mut seen, mut known) = (IdSet::<u32>::default(), IdSet::<PropKey>::default());
            let mut stack = vec![m];
            while let Some(x) = stack.pop() {
                if !seen.insert(x) {
                    continue;
                }
                self.tick()?;
                let md = &self.modules.list[x as usize];
                names.extend(md.exports.keys().filter(|&&k| (x == m || k != atom::DEFAULT) && known.insert(k)));
                stack.extend(md.stars.iter().filter_map(|&r| self.modules.dep(x, r)));
            }
            let mut list = Vec::with_capacity(names.len());
            // Al resolver pueden aparecer otros espacios de nombres pendientes: este no es ya el ultimo.
            for k in names {
                if let Found::Cell(c) = self.resolve_export(m, k)? {
                    let text = self.key_value(k);
                    let text = text.as_str().map_or(Str::EMPTY, |s| self.s(s));
                    list.push((text, k, c));
                }
            }
            self.modules.unfilled.retain(|&x| x != m);
            list.sort_by(|a, b| a.0.view().cmp(b.0.view()));
            self.heap.charge(list.len() * 32);
            let cell = self.modules.list[m as usize].namespace.and_then(|c| c.as_cell());
            let Some(o) = cell.and_then(|c| self.heap.cell(c).as_obj()) else { continue };
            if let Kind::Namespace(n) = &mut self.heap.obj_mut(o).kind {
                n.index = list.iter().enumerate().map(|(i, e)| (e.1, i as u32)).collect();
                n.names = list.into_iter().map(|e| (e.1, e.2)).collect();
            }
        }
        Ok(())
    }

    fn link(&mut self, root: u32) -> Res<()> {
        // Orden posterior: las dependencias antes que quien las usa.
        let mut order = Vec::new();
        let mut seen: IdSet<u32> = IdSet::default();
        let mut stack = vec![(root, 0)];
        seen.insert(root);
        while let Some(top) = stack.last_mut() {
            let (m, i) = *top;
            let md = &self.modules.list[m as usize];
            if md.status != Status::Unlinked {
                stack.pop();
                continue;
            }
            let Some(r) = md.requests.get(i) else {
                order.push(m);
                stack.pop();
                continue;
            };
            top.1 += 1;
            match r.loaded {
                Some(d) => {
                    if seen.insert(d) {
                        stack.push((d, 0));
                    }
                }
                None => {
                    let msg = format!("Module '{}' is not loaded", r.specifier);
                    return Err(self.type_err(&msg));
                }
            }
        }
        let mut r = Ok(());
        for &m in &order {
            r = self.init_environment(m);
            if r.is_err() {
                break;
            }
        }
        if let Err(e) = r.and_then(|_| self.fill_namespaces()) {
            for m in std::mem::take(&mut self.modules.unfilled) {
                self.modules.list[m as usize].namespace = None;
            }
            return Err(e);
        }
        for m in order {
            let md = &mut self.modules.list[m as usize];
            md.status = Status::Linked;
            (md.imports, md.indirect) = (Vec::new(), Vec::new());
        }
        Ok(())
    }

    fn missing_export(&mut self, m: u32, e: &Entry, name: PropKey, ambiguous: bool) -> Value {
        let k = self.key_value(name);
        let name = self.to_rust_string(k).unwrap_or_default();
        let md = &self.modules.list[m as usize];
        let spec = md.requests.get(e.request as usize).map_or("", |r| &r.specifier);
        let msg = if ambiguous {
            format!("The requested module '{spec}' contains conflicting star exports for name '{name}'")
        } else {
            format!("The requested module '{spec}' does not provide an export named '{name}'")
        };
        let source = md.source.clone();
        self.syntax_err(&SynErr { msg, pos: e.pos, too_deep: false }, &source)
    }

    /// InitializeEnvironment: comprueba las reexportaciones, conecta las importaciones e
    /// instancia las funciones declaradas.
    fn init_environment(&mut self, m: u32) -> Res<()> {
        for i in 0..self.modules.list[m as usize].indirect.len() {
            let (e, name) = self.modules.list[m as usize].indirect[i];
            let found = self.resolve_export(m, name)?;
            if !matches!(found, Found::Cell(_)) {
                return Err(self.missing_export(m, &e, e.name.unwrap_or(name), matches!(found, Found::Ambiguous)));
            }
        }
        for i in 0..self.modules.list[m as usize].imports.len() {
            let (e, cell) = self.modules.list[m as usize].imports[i];
            let Some(dep) = self.modules.dep(m, e.request) else { return Err(self.type_err("Module is not loaded")) };
            match e.name {
                Some(name) => match self.resolve_export(dep, name)? {
                    Found::Cell(c) => self.modules.list[m as usize].cells[cell as usize] = c,
                    other => return Err(self.missing_export(m, &e, name, matches!(other, Found::Ambiguous))),
                },
                None => {
                    let ns = self.namespace_cell(dep).as_cell().map_or(Value::UNDEFINED, |c| self.heap.cell(c));
                    if let Some(c) = self.modules.list[m as usize].cells[cell as usize].as_cell() {
                        self.heap.set_cell(c, ns);
                    }
                }
            }
        }
        let md = &self.modules.list[m as usize];
        let (has_init, ups) = (md.has_init, md.cells.clone());
        let Some(d) = md.run.and_then(|r| self.heap.func(r)).cloned() else { return Ok(()) };
        if has_init && let Some((id, code)) = d.code.children().last().and_then(|&c| Some((c, self.code(c)?))) {
            let f = self.make_closure(id, code, ups.clone());
            self.call(Value::obj(f), Value::UNDEFINED, &[])?;
        }
        let run = self.make_closure(d.code_id, d.code.clone(), ups);
        self.modules.list[m as usize].run = Some(run);
        Ok(())
    }

    // ---- evaluacion ----
    /// Evaluate: devuelve la promesa del modulo o de la raiz de su ciclo.
    fn evaluate(&mut self, m: u32) -> Res<ObjId> {
        if self.modules.busy {
            return Err(self.type_err("Another module is being evaluated"));
        }
        let md = &self.modules.list[m as usize];
        let m = match md.status {
            Status::Unlinked => return Err(self.type_err("Module is not linked")),
            Status::Linked | Status::Evaluating => m,
            _ => md.cycle_root,
        };
        if let Some(p) = self.modules.list[m as usize].promise {
            return Ok(p);
        }
        let p = self.new_promise();
        self.modules.list[m as usize].promise = Some(p);
        let mut open = Vec::new();
        self.modules.busy = true;
        let r = self.evaluate_graph(m, &mut open);
        self.modules.busy = false;
        match r {
            Ok(()) => {
                if !matches!(self.modules.list[m as usize].turn, Turn::Pending(_)) {
                    self.resolve_promise(p, Value::UNDEFINED)?;
                }
            }
            Err(e) => {
                // Una interrupcion no es un valor: el modulo queda fallido con un error normal.
                let shown = if e == Value::TERMINATE { self.err(ErrKind::Error, INTERRUPTED) } else { e };
                for x in open {
                    let md = &mut self.modules.list[x as usize];
                    (md.status, md.error, md.run) = (Status::Evaluated, Some(shown), None);
                    md.cycle_root = x;
                }
                self.reject_promise(p, shown);
                if e == Value::TERMINATE {
                    return Err(e);
                }
            }
        }
        Ok(p)
    }

    /// InnerModuleEvaluation sin recursion. `open` es la pila de componentes sin cerrar.
    fn evaluate_graph(&mut self, root: u32, open: &mut Vec<u32>) -> Res<()> {
        let mut index = 0;
        // Modulo y numero de dependencias ya visitadas.
        let mut calls: Vec<(u32, usize)> = Vec::new();
        let mut enter = Some(root);
        loop {
            if let Some(m) = enter.take() {
                let md = &mut self.modules.list[m as usize];
                match md.status {
                    Status::Linked => {
                        md.status = Status::Evaluating;
                        md.dfs = (index, index);
                        md.pending = 0;
                        index += 1;
                        open.push(m);
                        calls.push((m, 0));
                    }
                    Status::Evaluating => {}
                    Status::Unlinked => return Err(self.type_err("Module is not linked")),
                    _ => {
                        if let Some(e) = md.error {
                            return Err(e);
                        }
                    }
                }
            }
            let Some(&mut (m, ref mut i)) = calls.last_mut() else { return Ok(()) };
            // Lo que aporta la dependencia recien visitada.
            if *i > 0
                && let Some(mut d) = self.modules.dep(m, *i as u32 - 1)
            {
                let dep = &self.modules.list[d as usize];
                if dep.status == Status::Evaluating {
                    let low = dep.dfs.1;
                    let md = &mut self.modules.list[m as usize];
                    md.dfs.1 = md.dfs.1.min(low);
                } else {
                    d = dep.cycle_root;
                    if let Some(e) = self.modules.list[d as usize].error {
                        return Err(e);
                    }
                }
                if matches!(self.modules.list[d as usize].turn, Turn::Pending(_)) {
                    self.modules.list[m as usize].pending += 1;
                    self.modules.list[d as usize].parents.push(m);
                }
            }
            if *i < self.modules.list[m as usize].requests.len() {
                enter = self.modules.dep(m, *i as u32);
                *i += 1;
                continue;
            }
            calls.pop();
            let md = &mut self.modules.list[m as usize];
            if md.pending > 0 || md.has_tla {
                self.modules.turns += 1;
                md.turn = Turn::Pending(self.modules.turns);
                if md.pending == 0 {
                    self.run_async_module(m)?;
                }
            } else {
                self.run_module(m)?;
            }
            let (id, low) = self.modules.list[m as usize].dfs;
            if id == low {
                while let Some(x) = open.pop() {
                    let md = &mut self.modules.list[x as usize];
                    md.status = if md.turn == Turn::Unset { Status::Evaluated } else { Status::EvaluatingAsync };
                    md.cycle_root = m;
                    if x == m {
                        break;
                    }
                }
            }
        }
    }

    fn run_module(&mut self, m: u32) -> Res<Value> {
        match self.modules.list[m as usize].run.take() {
            Some(f) => {
                self.keep(Value::obj(f));
                self.call(Value::obj(f), Value::UNDEFINED, &[])
            }
            None => Ok(Value::UNDEFINED),
        }
    }
    /// ExecuteAsyncModule.
    fn run_async_module(&mut self, m: u32) -> Res<()> {
        let p = match self.run_module(m) {
            Ok(v) => self.is_promise(v),
            Err(e) if e == Value::TERMINATE => return Err(e),
            Err(e) => {
                let p = self.new_promise();
                self.reject_promise(p, e);
                Some(p)
            }
        };
        if let Some(p) = p {
            self.then_native(p, async_module_settled, Value::number(m as f64));
        }
        Ok(())
    }
    /// Registra una funcion nativa para ambos desenlaces: recibe 0 o 1 (fallo) y `data`.
    fn then_native(&mut self, p: ObjId, f: NativeFn, data: Value) {
        let on_ok = Value::obj(self.native_data("", 1, f, 0, data));
        let on_err = Value::obj(self.native_data("", 1, f, 1, data));
        let dummy = self.new_promise();
        self.promise_then(p, Reaction { on_ok, on_err, cap: Cap::Promise(dummy) });
    }

    /// AsyncModuleExecutionFulfilled.
    fn async_fulfilled(&mut self, m: u32) -> Res<()> {
        if self.modules.list[m as usize].status == Status::Evaluated {
            return Ok(());
        }
        self.module_done(m)?;
        // GatherAvailableAncestors.
        let mut ready: Vec<(u64, u32)> = Vec::new();
        let mut stack = vec![m];
        while let Some(x) = stack.pop() {
            for p in self.modules.list[x as usize].parents.clone() {
                let root = self.modules.list[p as usize].cycle_root;
                let failed = self.modules.list[root as usize].error.is_some();
                let md = &mut self.modules.list[p as usize];
                if failed || md.pending == 0 {
                    continue;
                }
                md.pending -= 1;
                if md.pending == 0
                    && let Turn::Pending(t) = md.turn
                {
                    ready.push((t, p));
                    if !md.has_tla {
                        stack.push(p);
                    }
                }
            }
        }
        ready.sort_unstable();
        for (_, x) in ready {
            let md = &self.modules.list[x as usize];
            if md.status == Status::Evaluated {
                continue;
            }
            if md.has_tla {
                self.run_async_module(x)?;
                continue;
            }
            match self.run_module(x) {
                Ok(_) => self.module_done(x)?,
                Err(e) if e == Value::TERMINATE => {
                    let shown = self.err(ErrKind::Error, INTERRUPTED);
                    self.async_rejected(x, shown);
                    return Err(e);
                }
                Err(e) => self.async_rejected(x, e),
            }
        }
        Ok(())
    }
    fn module_done(&mut self, m: u32) -> Res<()> {
        let md = &mut self.modules.list[m as usize];
        (md.turn, md.status) = (Turn::Done, Status::Evaluated);
        match md.promise {
            Some(p) => self.resolve_promise(p, Value::UNDEFINED),
            None => Ok(()),
        }
    }
    /// AsyncModuleExecutionRejected.
    fn async_rejected(&mut self, m: u32, e: Value) {
        let mut stack = vec![m];
        while let Some(x) = stack.pop() {
            let md = &mut self.modules.list[x as usize];
            if md.status == Status::Evaluated {
                continue;
            }
            (md.status, md.error, md.turn, md.run) = (Status::Evaluated, Some(e), Turn::Done, None);
            let parents = std::mem::take(&mut md.parents);
            if let Some(p) = md.promise {
                self.reject_promise(p, e);
            }
            stack.extend(parents.into_iter().rev());
        }
    }

    // ---- import.meta e import() ----
    pub(crate) fn import_meta(&mut self, module: Option<u32>) -> Res<Value> {
        let Some(m) = module else { return Ok(Value::UNDEFINED) };
        if let Some(o) = self.modules.list[m as usize].meta {
            return Ok(Value::obj(o));
        }
        let o = self.new_obj_proto(Value::NULL, Kind::Plain);
        self.modules.list[m as usize].meta = Some(o);
        if let Some(h) = self.modules.hooks_of(self.heap.realm).meta {
            h(self, ModuleId(m), Value::obj(o));
        }
        Ok(Value::obj(o))
    }

    /// Argumentos de `import()`: especificador y atributo `type`.
    fn import_args(&mut self, spec: Value, options: Value) -> Res<(String, Option<String>)> {
        let spec = self.to_str(spec)?.view().to_utf8();
        if options.is_undefined() {
            return Ok((spec, None));
        }
        let Some(o) = options.as_obj() else { return Err(self.type_err("The second argument of import() must be an object")) };
        let with = self.intern("with");
        let attrs = self.get_o(o, PropKey::Str(with))?;
        if attrs.is_undefined() {
            return Ok((spec, None));
        }
        let Some(a) = attrs.as_obj() else { return Err(self.type_err("The 'with' option of import() must be an object")) };
        let mut pairs = Vec::new();
        let keys = self.enum_keys(a)?;
        for &k in &keys {
            self.keep_key(k);
        }
        for k in keys {
            let v = self.get_o(a, k)?;
            self.keep(v);
            pairs.push((k, v));
        }
        let (mut kind, mut unknown) = (None, None);
        for (k, v) in pairs {
            let Some(s) = v.as_str() else { return Err(self.type_err("Import attribute value must be a string")) };
            let value = self.s(s).view().to_utf8();
            let k = self.key_value(k);
            let k = self.to_rust_string(k)?;
            if k == "type" { kind = Some(value) } else { unknown = Some(k) }
        }
        if let Some(k) = unknown {
            return Err(self.type_err(&format!("Import attribute '{}' is not supported", k.chars().take(64).collect::<String>())));
        }
        Ok((spec, kind))
    }
    pub(crate) fn import_call(&mut self, spec: Value, options: Value, source: &Source) -> Res<Value> {
        let p = self.new_promise();
        let promise = Value::obj(p);
        let hook = self.modules.hooks_of(self.heap.realm).import;
        match (self.import_args(spec, options), hook) {
            (Ok((specifier, module_type)), Some(h)) => {
                let referrer = source.referrer.as_deref().unwrap_or(&source.name).to_string();
                h(self, DynamicImport { specifier, module_type, referrer, module: source.module.map(ModuleId), promise });
            }
            (Ok(_), None) => {
                let e = self.err(ErrKind::Error, "Dynamic import is not supported");
                self.reject_promise(p, e);
            }
            (Err(e), _) if e == Value::TERMINATE => return Err(e),
            (Err(e), _) => self.reject_promise(p, e),
        }
        Ok(promise)
    }
    /// ContinueDynamicImport con el modulo ya cargado.
    fn continue_import(&mut self, p: ObjId, module: Result<u32, Value>) -> Res<()> {
        let r = module.and_then(|m| {
            self.link(m)?;
            Ok((m, self.evaluate(m)?))
        });
        match r {
            Ok((m, done)) => {
                let data = self.new_array(vec![Value::obj(p), Value::number(m as f64)]);
                self.then_native(done, import_settled, Value::obj(data));
                Ok(())
            }
            Err(e) if e == Value::TERMINATE => {
                let shown = self.err(ErrKind::Error, INTERRUPTED);
                self.reject_promise(p, shown);
                Err(e)
            }
            Err(e) => {
                self.reject_promise(p, e);
                Ok(())
            }
        }
    }
    fn namespace_of(&mut self, m: u32) -> Res<Value> {
        let c = self.namespace_cell(m);
        self.fill_namespaces()?;
        Ok(c.as_cell().map_or(Value::UNDEFINED, |c| self.heap.cell(c)))
    }
    fn known_module(&mut self, m: ModuleId) -> Res<u32> {
        if (m.0 as usize) < self.modules.list.len() { Ok(m.0) } else { Err(self.type_err("unknown module")) }
    }

    // ---- API publica ----
    /// Analiza y compila un modulo ES sin enlazarlo ni ejecutarlo. `name` identifica el
    /// fuente en los errores y en [`DynamicImport::referrer`]. El error, si lo hay, es de
    /// sintaxis (o de limites).
    ///
    /// Despues hay que entregar sus dependencias: por cada [`ModuleRequest`] de
    /// [`Runtime::module_requests`], el anfitrion resuelve el especificador, consigue el
    /// fuente cuando quiera, lo compila (una sola vez por modulo) y lo conecta con
    /// [`Runtime::set_module_dependency`]. Con el grafo completo, [`Runtime::link_module`]
    /// y [`Runtime::evaluate_module`].
    pub fn compile_module(&mut self, source: &str, name: &str) -> Result<ModuleId, JsError> {
        self.enter();
        let text: Vec<u16> = source.encode_utf16().collect();
        let r = self.create_module_from(&text, name, None);
        self.leave(r)
    }
    /// Crea un modulo JSON, cuya unica exportacion es `default`.
    pub fn compile_json_module(&mut self, source: &str, name: &str) -> Result<ModuleId, JsError> {
        self.enter();
        let r = self.create_json_module(source, name);
        self.leave(r)
    }
    /// Modulos que necesita `module`, sin repeticiones y en el orden del fuente.
    pub fn module_requests(&self, module: ModuleId) -> Vec<ModuleRequest> {
        let Some(md) = self.modules.list.get(module.0 as usize) else { return Vec::new() };
        let one = |r: &Request| {
            let (line, column) = md.source.line_col(r.pos);
            ModuleRequest { specifier: r.specifier.clone(), module_type: r.module_type.clone(), line, column }
        };
        md.requests.iter().map(one).collect()
    }
    /// Conecta la peticion `index` de `module` con el modulo que la satisface.
    pub fn set_module_dependency(&mut self, module: ModuleId, index: usize, dependency: ModuleId) {
        if (dependency.0 as usize) < self.modules.list.len()
            && let Some(md) = self.modules.list.get_mut(module.0 as usize)
            && md.status == Status::Unlinked
            && let Some(r) = md.requests.get_mut(index)
        {
            r.loaded = Some(dependency.0);
        }
    }
    /// Enlaza `module` y todo lo que necesita. Falla con SyntaxError si alguna importacion no
    /// existe o es ambigua, y entonces nada queda enlazado.
    pub fn link_module(&mut self, module: ModuleId) -> Result<(), JsError> {
        self.enter();
        let r = self.known_module(module).and_then(|m| self.link(m));
        self.leave(r)
    }
    /// Evalua un modulo enlazado y sus dependencias. Devuelve la promesa del resultado, ya
    /// resuelta si no hubo `await` de nivel superior; las excepciones de los modulos la
    /// rechazan. Repetir la llamada devuelve la misma promesa. `Err` solo indica una
    /// interrupcion o un uso incorrecto (por ejemplo, desde dentro de otra evaluacion).
    pub fn evaluate_module(&mut self, module: ModuleId) -> Result<Value, JsError> {
        self.enter();
        let r = self.known_module(module).and_then(|m| self.evaluate(m)).map(Value::obj);
        self.leave(r)
    }
    /// Objeto espacio de nombres de un modulo enlazado.
    pub fn module_namespace(&mut self, module: ModuleId) -> Result<Value, JsError> {
        self.enter();
        let r = match self.modules.list.get(module.0 as usize) {
            Some(m) if m.status != Status::Unlinked => self.namespace_of(module.0),
            _ => Err(self.type_err("Module is not linked")),
        };
        self.leave(r)
    }
    /// Se llama la primera vez que un modulo usa `import.meta`, con el objeto vacio que
    /// debe completar. Vale para el codigo del realm activo (y, si es el primero que se pone,
    /// para los realms sin el suyo).
    pub fn set_import_meta_hook(&mut self, f: impl Fn(&mut Runtime, ModuleId, Value) + 'static) {
        let f: MetaHook = Rc::new(f);
        self.modules.set_hooks(self.heap.realm, |h| h.meta = Some(f.clone()));
    }
    /// Atiende `import()`. Se llama mientras el script se ejecuta: debe limitarse a anotar
    /// la peticion. Sin el, `import()` rechaza su promesa. Vale como
    /// [`Runtime::set_import_meta_hook`].
    pub fn set_dynamic_import_hook(&mut self, f: impl Fn(&mut Runtime, DynamicImport) + 'static) {
        let f: ImportHook = Rc::new(f);
        self.modules.set_hooks(self.heap.realm, |h| h.import = Some(f.clone()));
    }
    /// Termina un `import()`: con un modulo cuyas dependencias estan conectadas, lo enlaza, lo
    /// evalua y cumple la promesa con su espacio de nombres; con un error, la rechaza.
    pub fn finish_dynamic_import(&mut self, promise: Value, module: Result<ModuleId, Value>) -> Result<(), JsError> {
        self.enter();
        self.keep(promise);
        let r = match self.is_promise(promise) {
            Some(p) => {
                let module = module.and_then(|m| self.known_module(m));
                if let Err(e) = module {
                    self.keep(e);
                }
                self.continue_import(p, module)
            }
            None => Err(self.type_err("not a promise")),
        };
        self.leave(r)
    }
    /// Llama a `f` cuando la promesa se cumpla (`Ok`) o se rechace (`Err`), como microtarea y
    /// sin pasar por `then`. Cuenta como atender el rechazo.
    pub fn on_settled(&mut self, promise: Value, f: impl Fn(&mut Runtime, Result<Value, Value>) + 'static) {
        self.keep(promise);
        let Some(p) = self.is_promise(promise) else { return };
        let f = Rc::new(f);
        let g = f.clone();
        let on_ok = self.new_function("", 1, move |rt, c| {
            f(rt, Ok(c.arg(0)));
            Ok(Value::UNDEFINED)
        });
        self.keep(on_ok);
        let on_err = self.new_function("", 1, move |rt, c| {
            g(rt, Err(c.arg(0)));
            Ok(Value::UNDEFINED)
        });
        self.keep(on_err);
        let dummy = self.new_promise();
        self.promise_then(p, Reaction { on_ok, on_err, cap: Cap::Promise(dummy) });
    }
}

fn async_module_settled(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (failed, m) = rt.fn_data(&a);
    let Some(m) = m.as_number().map(|m| m as u32) else { return Ok(Value::UNDEFINED) };
    if failed == 0 {
        rt.async_fulfilled(m)?;
    } else {
        let e = rt.arg(&a, 0);
        rt.async_rejected(m, e);
    }
    Ok(Value::UNDEFINED)
}

fn import_settled(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (failed, data) = rt.fn_data(&a);
    let Some(d) = data.as_obj() else { return Ok(Value::UNDEFINED) };
    let &[p, m] = rt.heap.obj(d).elems() else { return Ok(Value::UNDEFINED) };
    let (Some(p), Some(m)) = (p.as_obj(), m.as_number()) else { return Ok(Value::UNDEFINED) };
    if failed != 0 {
        let e = rt.arg(&a, 0);
        rt.reject_promise(p, e);
        return Ok(Value::UNDEFINED);
    }
    let ns = rt.namespace_of(m as u32)?;
    rt.resolve_promise(p, ns)?;
    Ok(Value::UNDEFINED)
}
