//! Del texto fuente al codigo cargado en el heap: scripts, `eval` y `Function`.

use crate::bytecode::{Const, EnvKind, EnvVar, EvalEnv, Unit, flags};
use crate::heap::*;
use crate::internal::SharedCode;
use crate::lexer::SynErr;
use crate::parser::{EvalCtx, Goal, LazyGoal};
use crate::runtime::*;
use crate::strings::Str;
use crate::value::*;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

/// Tamano maximo de un fuente en unidades UTF-16.
pub(crate) const MAX_SOURCE: usize = 64 << 20;

/// Profundidades admitidas en el hilo actual: el analisis y la compilacion son
/// recursivos y la pila del llamante puede ser pequena.
const INLINE_PARSE_DEPTH: u32 = 48;
const INLINE_COMPILE_DEPTH: u32 = 96;
/// Pila del hilo auxiliar y profundidad de compilacion que admite.
const BIG_STACK: usize = 192 << 20;
const BIG_COMPILE_DEPTH: u32 = 20_000;
/// Pila que puede llevar gastada el hilo desde que entro en el motor para compilar en el: al
/// fondo de una recursion queda poca (la del hilo principal es de 1 MiB) y analizar dentro de
/// las profundidades de arriba pide hasta 300 KiB.
const INLINE_STACK_USED: usize = 256 << 10;

thread_local! {
    /// La cima de la pila en las entradas al motor de este hilo (la direccion mas alta vista).
    static STACK_BASE: Cell<usize> = const { Cell::new(0) };
}

#[inline(never)]
fn stack_address() -> usize {
    let here = 0u8;
    std::ptr::from_ref(std::hint::black_box(&here)).addr()
}

/// Lo llama el runtime al entrar en el desde el anfitrion.
pub(crate) fn note_stack_base() {
    STACK_BASE.set(STACK_BASE.get().max(stack_address()));
}

/// Si al hilo le queda pila para compilar en el.
fn stack_is_shallow() -> bool {
    STACK_BASE.get().saturating_sub(stack_address()) <= INLINE_STACK_USED
}

fn parse_compile(text: &[u16], goal: &Goal, strict: bool, parse_depth: u32, compile_depth: u32, env: Option<Arc<EvalEnv>>, base: u32) -> Result<Unit, SynErr> {
    let parsed = crate::parser::parse(text, goal, strict, parse_depth)?;
    crate::compiler::compile(&parsed, goal, env, base, compile_depth)
}

/// Profundidad sintactica maxima admitida por la pila del hilo auxiliar.
const MAX_PARSE_DEPTH: u32 = 4000;
/// Hilos de compilacion en segundo plano por proceso.
const MAX_COMPILE_THREADS: usize = 3;

thread_local! {
    /// El hilo actual tiene la pila amplia de los auxiliares: compila sin crear otro.
    static BIG_THREAD: Cell<bool> = const { Cell::new(false) };
    /// El hilo actual atiende los fuentes que alguien espera.
    static WAITED_THREAD: Cell<bool> = const { Cell::new(false) };
}

type Job = Box<dyn FnOnce() + Send>;

/// Un hilo de compilacion que pasa este tiempo sin trabajo termina, y suelta la pila que llego a
/// usar; se crea otro cuando vuelve a hacer falta.
const COMPILE_THREAD_IDLE: Duration = Duration::from_secs(10);

/// Una cola de compilacion con sus hilos, que se crean cuando hay trabajo.
struct Pool {
    queue: Mutex<Queue>,
    ready: Condvar,
    /// Si sus fuentes los espera alguien para ejecutarlos.
    waited: bool,
    idle: Duration,
}

struct Queue {
    jobs: VecDeque<Job>,
    threads: usize,
    /// Los hilos que no estan con un trabajo, contando los recien creados.
    free: usize,
}

/// Los fuentes que alguien espera, a prioridad normal (como en Chrome, donde compilar en paralelo
/// a la descarga bloquea al usuario).
static WAITED: Pool = Pool::new(true, COMPILE_THREAD_IDLE);
/// Lo que nadie espera (documentos que no se ven y la compilacion por adelantado de funciones
/// aplazadas): un solo hilo, al que se le puede bajar la prioridad ([`set_compile_thread_init`]).
static BACKGROUND: Pool = Pool::new(false, COMPILE_THREAD_IDLE);

impl Pool {
    const fn new(waited: bool, idle: Duration) -> Pool {
        Pool { queue: Mutex::new(Queue { jobs: VecDeque::new(), threads: 0, free: 0 }), ready: Condvar::new(), waited, idle }
    }

    /// Hilos como mucho. De los dos nucleos que se dejan, uno es del hilo de la pagina y otro del
    /// resto (el navegador y el proceso de GPU).
    fn max_threads(&self) -> usize {
        if !self.waited {
            return 1;
        }
        std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(2)).clamp(1, MAX_COMPILE_THREADS)
    }

    /// Crea otro hilo si hay mas trabajos (`pending`) que hilos libres y cabe. Devuelve si queda
    /// alguno que atienda la cola.
    fn grow(&'static self, q: &mut Queue, pending: usize) -> bool {
        if q.free < pending && q.threads < self.max_threads() {
            let name = if self.waited { "rsm-js-compile" } else { "rsm-js-background" };
            if std::thread::Builder::new().name(name.into()).stack_size(BIG_STACK).spawn(move || self.work()).is_ok() {
                q.threads += 1;
                q.free += 1;
            }
        }
        q.threads > 0
    }

    /// Encola `job`. Devuelve `false` (sin ejecutarlo) si no hay hilos ni se pueden crear.
    fn push(&'static self, job: Job) -> bool {
        let Ok(mut q) = self.queue.lock() else { return false };
        let pending = q.jobs.len() + 1;
        if !self.grow(&mut q, pending) {
            return false;
        }
        q.jobs.push_back(job);
        self.ready.notify_one();
        true
    }

    fn has_jobs(&self) -> bool {
        self.queue.lock().is_ok_and(|q| !q.jobs.is_empty())
    }

    fn work(&self) {
        /// Si un trabajo acaba el hilo con un panico, deja de contarse.
        struct Counted<'a>(&'a Pool);
        impl Drop for Counted<'_> {
            fn drop(&mut self) {
                if std::thread::panicking()
                    && let Ok(mut q) = self.0.queue.lock()
                {
                    q.threads -= 1;
                }
            }
        }
        let _counted = Counted(self);
        BIG_THREAD.set(true);
        WAITED_THREAD.set(self.waited);
        if !self.waited
            && let Some(init) = THREAD_INIT.get()
        {
            init();
        }
        let Ok(mut q) = self.queue.lock() else { return };
        loop {
            if let Some(job) = q.jobs.pop_front() {
                q.free -= 1;
                drop(q);
                job();
                q = match self.queue.lock() {
                    Ok(q) => q,
                    Err(_) => return,
                };
                q.free += 1;
                continue;
            }
            let Ok((woken, wait)) = self.ready.wait_timeout(q, self.idle) else { return };
            q = woken;
            if wait.timed_out() && q.jobs.is_empty() {
                // Se descuenta sin soltar el cerrojo: quien encole despues crea otro.
                q.threads -= 1;
                q.free -= 1;
                return;
            }
        }
    }
}

/// Lo que el integrador quiere hacer al empezar cada hilo de lo que nadie espera.
static THREAD_INIT: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Fija lo que se ejecuta al empezar cada hilo de [`spawn_background_compile`] y de la
/// compilacion por adelantado (por ejemplo, bajar su prioridad). Los hilos de [`spawn_compile`]
/// no lo ejecutan: un script que alguien espera compilado en un hilo de menos prioridad puede
/// quedarse segundos sin CPU con el equipo ocupado. Solo cuenta la primera vez.
pub fn set_compile_thread_init(f: Box<dyn Fn() + Send + Sync>) {
    let _ = THREAD_INIT.set(f);
}

/// El proceso tiene hilos de compilacion (si no tenia ninguno, intenta crear uno).
pub fn compile_threads() -> bool {
    WAITED.queue.lock().is_ok_and(|mut q| WAITED.grow(&mut q, 1))
}

/// Ejecuta `job` en un hilo de compilacion, que tiene la pila amplia del hilo auxiliar y se
/// reutiliza: para un fuente que alguien espera. Devuelve `false` (sin ejecutarlo) si no hay
/// hilos.
pub fn spawn_compile(job: Box<dyn FnOnce() + Send>) -> bool {
    WAITED.push(job)
}

/// Como [`spawn_compile`], para un fuente que nadie esta mirando (un documento en segundo plano o
/// un marco oculto): no le quita tiempo a lo demas.
pub fn spawn_background_compile(job: Box<dyn FnOnce() + Send>) -> bool {
    BACKGROUND.push(job)
}

/// Ejecuta `f(profundidad de analisis, profundidad de compilacion)`. Los fuentes poco
/// anidados, sea cual sea su tamano, se procesan en el hilo actual si le queda pila: crear un
/// hilo y esperarlo cuesta mas que casi cualquier analisis, y con el equipo cargado decenas de
/// milisegundos. Los demas van a un hilo auxiliar con pila amplia (el resultado no depende del
/// heap).
fn on_big_stack<T: Send>(parse_depth: u32, f: impl Fn(u32, u32) -> Result<T, SynErr> + Sync) -> Result<T, SynErr> {
    let parse_depth = parse_depth.min(MAX_PARSE_DEPTH);
    if BIG_THREAD.get() {
        return f(parse_depth, BIG_COMPILE_DEPTH);
    }
    let small = || f(parse_depth.min(INLINE_PARSE_DEPTH), INLINE_COMPILE_DEPTH);
    let shallow = stack_is_shallow();
    if shallow {
        match small() {
            Err(e) if e.too_deep => {}
            r => return r,
        }
    }
    #[cfg(test)]
    tests::HELPERS.set(tests::HELPERS.get() + 1);
    let r = std::thread::scope(|s| {
        let h = std::thread::Builder::new().stack_size(BIG_STACK).spawn_scoped(s, || f(parse_depth, BIG_COMPILE_DEPTH));
        h.ok().and_then(|h| h.join().ok())
    });
    // Sin hilo auxiliar solo se admite lo que cabe en la pila actual.
    r.unwrap_or_else(|| if shallow { small() } else { Err(SynErr { msg: "Maximum call stack size exceeded".into(), pos: 0, too_deep: true }) })
}

pub(crate) fn front_end(text: &[u16], goal: &Goal, strict: bool, parse_depth: u32, env: Option<Arc<EvalEnv>>, base: u32) -> Result<Unit, SynErr> {
    on_big_stack(parse_depth, |p, c| parse_compile(text, goal, strict, p, c, env.clone(), base))
}
fn parse_only(text: &[u16], goal: &Goal, parse_depth: u32) -> Result<(), SynErr> {
    on_big_stack(parse_depth, |p, _| crate::parser::parse(text, goal, false, p).map(|_| ()))
}

/// Funciones aplazadas de un fuente ya compiladas en otro hilo, por posicion: el runtime las
/// toma en vez de compilarlas cuando se llaman por primera vez.
#[derive(Default)]
pub(crate) struct Precompiled {
    units: HashMap<u32, Unit>,
    /// El runtime ya no las quiere: el hilo deja de compilar.
    closed: bool,
}
pub(crate) type PreMap = std::sync::Mutex<Precompiled>;

/// Toma la funcion aplazada que empieza en `pos`, si ya se compilo en otro hilo.
fn take_precompiled(pre: &Option<Arc<PreMap>>, pos: u32) -> Option<Unit> {
    pre.as_ref()?.lock().ok()?.units.remove(&pos)
}

/// Lo necesario para compilar una funcion aplazada sin el runtime, igual que
/// `Runtime::compile_lazy`.
struct LazyJob {
    pos: u32,
    end: u32,
    goal: LazyGoal,
    strict: bool,
    vars: Vec<EnvVar>,
}

fn lazy_jobs(unit: &Unit, out: &mut VecDeque<LazyJob>) {
    for f in &unit.funcs {
        let Some(lazy) = &f.lazy else { continue };
        let name = |c: u32| match unit.consts.get(c as usize) {
            Some(Const::Str(s)) => s.clone(),
            _ => Arc::from([]),
        };
        let vars = lazy.vars.iter().map(|&(n, kind, chk)| EnvVar { name: name(n), kind: EnvKind::Var(kind), near: false, conflict: false, chk }).collect();
        out.push_back(LazyJob { pos: lazy.pos, end: f.src.1, goal: lazy.goal, strict: f.flags & flags::STRICT != 0, vars });
    }
}

/// Script clasico o modulo analizado y compilado fuera del runtime, en cualquier hilo (por
/// ejemplo con [`spawn_compile`]), para que el hilo que ejecuta no cargue con ese trabajo. Un
/// script se ejecuta con [`Runtime::run_prepared`] y un modulo se crea con
/// [`Runtime::compile_prepared_module`]; el resultado es el mismo que sin preparar.
pub struct Prepared {
    name: String,
    text: Arc<[u16]>,
    depth: u32,
    module: bool,
    /// `None` si no se compilo (fuente demasiado grande): lo informa el runtime.
    unit: Option<Result<Unit, SynErr>>,
    pre: Arc<PreMap>,
}

/// Compilacion por adelantado de las funciones aplazadas de un fuente preparado (vease
/// [`Prepared::lazy_work`]).
pub struct LazyWork {
    text: Arc<[u16]>,
    depth: u32,
    jobs: VecDeque<LazyJob>,
    pre: Arc<PreMap>,
}

impl Prepared {
    /// Analiza y compila `text` como script clasico con los limites que tendra el runtime.
    pub fn script(text: Vec<u16>, name: &str, limits: &Limits) -> Prepared {
        Self::new(text, name, limits, false)
    }
    /// Lo mismo para un modulo ES.
    pub fn module(text: Vec<u16>, name: &str, limits: &Limits) -> Prepared {
        Self::new(text, name, limits, true)
    }
    fn new(text: Vec<u16>, name: &str, limits: &Limits, module: bool) -> Prepared {
        let depth = limits.parse_depth;
        let goal = if module { Goal::Module } else { Goal::Script };
        let unit = (text.len() <= MAX_SOURCE).then(|| front_end(&text, &goal, module, depth, None, 0));
        Prepared { name: name.into(), text: text.into(), depth, module, unit, pre: Arc::default() }
    }
    /// Nombre de la fuente.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Trabajo para compilar ya, en el hilo que preparo el fuente y despues de entregarlo, las
    /// funciones que el runtime compilaria al llamarlas por primera vez; las que aun no esten
    /// cuando se llamen las compila el runtime. Se abandona cuando el runtime suelta el fuente
    /// o recoge la basura en reposo ([`Runtime::collect_garbage`]).
    pub fn lazy_work(&self) -> Option<LazyWork> {
        let mut jobs = VecDeque::new();
        lazy_jobs(self.unit.as_ref()?.as_ref().ok()?, &mut jobs);
        (!jobs.is_empty()).then(|| LazyWork { text: self.text.clone(), depth: self.depth, jobs, pre: self.pre.clone() })
    }
}

impl LazyWork {
    /// Compila las funciones pendientes, de la primera a la ultima y luego las que contienen. En
    /// un hilo de [`spawn_compile`], cede el paso a los fuentes que esperan: lo que falte sigue
    /// en el hilo de lo que nadie espera.
    pub fn run(mut self) {
        while let Some(j) = self.jobs.pop_front() {
            if Arc::strong_count(&self.pre) <= 1 || self.pre.lock().map_or(true, |p| p.closed) {
                return;
            }
            if WAITED_THREAD.get() && WAITED.has_jobs() {
                self.jobs.push_front(j);
                let rest = self;
                BACKGROUND.push(Box::new(move || rest.run()));
                return;
            }
            let (from, to) = (j.pos as usize, (j.end as usize).min(self.text.len()));
            let Some(text) = self.text.get(from..to) else { continue };
            let env = Arc::new(EvalEnv { vars: j.vars, ctx: EvalCtx::default(), strict: j.strict });
            let Ok(unit) = front_end(text, &Goal::Lazy(j.goal), j.strict, self.depth, Some(env), j.pos) else { continue };
            lazy_jobs(&unit, &mut self.jobs);
            match self.pre.lock() {
                Ok(mut p) => p.units.insert(j.pos, unit),
                Err(_) => return,
            };
        }
    }
}

impl Runtime {
    /// Ejecuta un script preparado con [`Prepared::script`]. No vacia la cola de microtareas.
    pub fn run_prepared(&mut self, p: Prepared) -> Result<Value, crate::JsError> {
        self.enter();
        let r = self.eval_prepared(p);
        self.leave(r)
    }
    fn eval_prepared(&mut self, p: Prepared) -> Res<Value> {
        let f = match p.unit.filter(|_| p.depth == self.limits.parse_depth && !p.module) {
            Some(unit) => {
                self.charge(p.text.len())?;
                self.keep_precompiled(&p.pre);
                self.finish_source(&p.text, &p.name, &Goal::Script, unit, Box::default(), Some(p.pre))?
            }
            None => self.compile_source(&p.text, &p.name, Goal::Script, false, None, Box::default())?,
        };
        self.call(Value::obj(f), Value::UNDEFINED, &[])
    }
    /// Crea un modulo preparado con [`Prepared::module`], como [`Runtime::compile_module`].
    pub fn compile_prepared_module(&mut self, p: Prepared) -> Result<crate::ModuleId, crate::JsError> {
        self.enter();
        let r = match p.unit.filter(|_| p.depth == self.limits.parse_depth && p.module) {
            Some(unit) => {
                self.keep_precompiled(&p.pre);
                self.create_module_from(&p.text, &p.name, Some((unit, p.pre)))
            }
            None => self.create_module_from(&p.text, &p.name, None),
        };
        self.leave(r)
    }
    /// Apunta unas funciones precompiladas para soltarlas en la recoleccion en reposo.
    fn keep_precompiled(&mut self, pre: &Arc<PreMap>) {
        self.precompiled.retain(|w| w.strong_count() > 0);
        self.precompiled.push(Arc::downgrade(pre));
    }
    /// Suelta las funciones compiladas por adelantado ([`Prepared::lazy_work`]) que nadie llego
    /// a usar y detiene su compilacion. Tambien lo hace [`Runtime::collect_garbage`].
    pub fn drop_precompiled(&mut self) {
        for w in self.precompiled.drain(..) {
            if let Some(p) = w.upgrade()
                && let Ok(mut p) = p.lock()
            {
                p.units = HashMap::new();
                p.closed = true;
            }
        }
    }

    pub(crate) fn syntax_err(&mut self, e: &SynErr, src: &Source) -> Value {
        let (l, c) = src.line_col(e.pos);
        let kind = if e.too_deep { ErrKind::Range } else { ErrKind::Syntax };
        let v = self.err(kind, &e.msg);
        if let Some(o) = v.as_obj() {
            let s = format!("{}    at {}:{l}:{c}", self.stack_header(o), src.shown());
            let s = self.str(&s);
            self.def(o, atom::STACK, s, A_WC);
        }
        v
    }

    /// Carga una unidad compilada; devuelve el codigo raiz. Con `stub`, el codigo raiz
    /// ocupa el lugar de una funcion aplazada y conserva su identidad.
    /// `shared` trae las instrucciones y posiciones de cada funcion de un guion del navegador.
    pub(crate) fn load_unit(
        &mut self,
        unit: Unit,
        source: Rc<Source>,
        eval: bool,
        stub: Option<(CodeId, &Code)>,
        shared: Option<&[SharedCode]>,
    ) -> Res<(CodeId, Rc<Code>)> {
        let mut consts = Vec::with_capacity(unit.consts.len());
        for c in &unit.consts {
            consts.push(match c {
                Const::Str(s) => {
                    let id = self.heap.intern(Str::from_u16(s));
                    self.tmp.push(Value::str(id));
                    Value::str(id)
                }
                Const::Num(n) => Value::number(*n),
                Const::BigInt(hex) => {
                    let digits: Vec<u8> = hex.iter().map(|&c| c as u8).collect();
                    let b = crate::bigint::Big::parse(&digits, 16).unwrap_or_default();
                    self.new_big(b)?
                }
            });
        }
        let globals = unit.globals.iter().filter_map(|&(c, k)| consts[c as usize].as_str().map(|s| (s, k))).collect();
        let data = Rc::new(UnitData::new(consts, source, globals, eval));
        let mut ids: Vec<CodeId> = Vec::with_capacity(unit.funcs.len());
        let mut last = None;
        let root = unit.funcs.len().wrapping_sub(1);
        for (i, f) in unit.funcs.into_iter().enumerate() {
            let mut keys = Vec::with_capacity(f.keys.len());
            for &k in &f.keys {
                let key = match data.consts[k as usize].as_str() {
                    Some(s) => {
                        let st = self.s(s);
                        self.key_of_str(st)
                    }
                    None => atom::EMPTY,
                };
                keys.push(key);
            }
            let as_str = |i: u32| data.consts[i as usize].as_str().unwrap_or(sk(atom::EMPTY));
            let extra = (!f.handlers.is_empty() || !f.evals.is_empty() || !f.templates.is_empty()).then(|| {
                let templates: Box<[TemplateParts]> = f.templates.iter().map(|t| t.iter().map(|&(c, r)| (c.map(as_str), as_str(r))).collect()).collect();
                let tpl_cache = RefCell::new(vec![Value::UNDEFINED; templates.len()].into());
                Box::new(ExtraCode { handlers: f.handlers.into(), evals: f.evals.into(), templates, tpl_cache })
            });
            let children: Box<[CodeId]> = f.children.iter().map(|&c| ids[c as usize]).collect();
            let rare = (!children.is_empty() || extra.is_some()).then(|| Box::new(RareCode { children, extra }));
            let old = stub.filter(|_| i == root);
            let (name, src, upvals) = match old {
                Some((_, o)) => (o.name, o.src, o.upvals.clone()),
                None => (as_str(f.name), f.src, f.upvals.into()),
            };
            let lazy = f.lazy.map(|l| *l);
            // La cabecera es la misma con lo compilado o sin ello.
            macro_rules! code {
                ($body:expr) => {
                    Code {
                        consts: data.clone(),
                        upvals,
                        lazy,
                        name,
                        src,
                        nparams: f.nparams,
                        nregs: f.nregs.max(1),
                        length: f.length,
                        flags: f.flags,
                        args_reg: f.args_reg,
                        rest_reg: f.rest_reg,
                        body: $body,
                    }
                };
            }
            let code: Rc<Code> = if f.flags & flags::LAZY != 0 {
                Rc::new(code!([]))
            } else {
                let (ops, pos) = match shared {
                    Some(c) => (c[i].0.clone(), c[i].1.clone()),
                    None => (f.ops.into(), f.pos.into()),
                };
                let body = Body { ops, keys: keys.into(), pos, rare, ics: Default::default(), heat: Default::default() };
                Rc::new(code!([body]))
            };
            let id = match old {
                Some((id, _)) => {
                    self.heap.replace_code(id, code.clone());
                    id
                }
                None => self.heap.alloc_code(code.clone()),
            };
            ids.push(id);
            last = Some((id, code));
        }
        if self.heap.bytes > self.heap.limit {
            return Err(self.oom());
        }
        last.ok_or_else(|| self.type_err("empty unit"))
    }

    /// Compila una funcion aplazada la primera vez que se llama.
    #[cold]
    pub(crate) fn compile_lazy(&mut self, func: ObjId) -> Res<()> {
        let Some(d) = self.heap.func(func) else { return Err(self.type_err("not a function")) };
        let (id, stub) = (d.code_id, d.code.clone());
        // Otro closure de la misma funcion puede haberla compilado ya.
        let code = match self.code(id) {
            Some(c) if c.flags & flags::LAZY == 0 => c,
            _ => self.compile_stub(id, &stub)?,
        };
        let Kind::Func(d) = &mut self.heap.obj_mut(func).kind else { return Ok(()) };
        match Rc::get_mut(d) {
            Some(d) => d.code = code,
            None => {
                let new = FuncData { code, code_id: id, upvals: d.upvals.clone(), home: d.home.clone(), class: Default::default() };
                *d = Rc::new(new);
            }
        }
        Ok(())
    }
    fn compile_stub(&mut self, id: CodeId, stub: &Code) -> Res<Rc<Code>> {
        let Some(lazy) = stub.lazy.as_ref() else { return Err(self.type_err("bad bytecode")) };
        let source = stub.consts.source.clone();
        let mut vars = Vec::with_capacity(lazy.vars.len());
        for &(name, kind, chk) in &lazy.vars {
            let name = match stub.consts.consts[name as usize].as_str() {
                Some(s) => self.s(s).to_units().into(),
                None => Arc::from([]),
            };
            vars.push(EnvVar { name, kind: EnvKind::Var(kind), near: false, conflict: false, chk });
        }
        let strict = stub.flags & flags::STRICT != 0;
        let env = Arc::new(EvalEnv { vars, ctx: EvalCtx::default(), strict });
        let end = stub.src.1 as usize;
        if let Some(shared) = source.shared.clone() {
            let read = || (source.text.units(lazy.pos as usize, end), env);
            let unit = shared.lazy_unit(lazy.pos, lazy.goal, strict, self.limits.parse_depth, read);
            let unit = match unit {
                Ok(u) => u,
                Err(e) => return Err(self.syntax_err(&e, &source)),
            };
            let (unit, code) = unit.parts();
            return Ok(self.load_unit(unit, source, false, Some((id, stub)), Some(code))?.1);
        }
        let text = source.text.units(lazy.pos as usize, end);
        let unit = match take_precompiled(&source.pre, lazy.pos) {
            Some(u) => Ok(u),
            None => front_end(&text, &Goal::Lazy(lazy.goal), strict, self.limits.parse_depth, Some(env), lazy.pos),
        };
        let unit = match unit {
            Ok(u) => u,
            Err(e) => return Err(self.syntax_err(&e, &source)),
        };
        Ok(self.load_unit(unit, source, false, Some((id, stub)), None)?.1)
    }

    /// Analiza y compila; devuelve la funcion raiz lista para llamar.
    pub(crate) fn compile_source(&mut self, text: &[u16], name: &str, goal: Goal, strict: bool, env: Option<Arc<EvalEnv>>, ups: Box<[Value]>) -> Res<ObjId> {
        if text.len() > MAX_SOURCE {
            return Err(self.range_err("Source text is too large"));
        }
        self.charge(text.len())?;
        self.prof_mark();
        let unit = front_end(text, &goal, strict, self.limits.parse_depth, env, 0);
        let r = self.finish_source(text, name, &goal, unit, ups, None);
        if self.prof.is_some() {
            self.prof_named("(compilar)", name);
        }
        r
    }

    /// Carga lo que dio el analisis de un fuente (ya cobrado) y devuelve su funcion raiz.
    fn finish_source(&mut self, text: &[u16], name: &str, goal: &Goal, unit: Result<Unit, SynErr>, ups: Box<[Value]>, pre: Option<Arc<PreMap>>) -> Res<ObjId> {
        // El cuerpo de `new Function` acaba en la llave que se le pone: la marca va antes.
        let body = if matches!(goal, Goal::Function(_)) { &text[..text.len().saturating_sub(1)] } else { text };
        let mut source = Source { url: Source::new(name, body).url, ..Source::new(name, text) };
        source.origin = std::mem::take(&mut self.next_origin);
        source.pre = pre;
        if !matches!(goal, Goal::Script) {
            // El codigo dinamico importa en nombre de quien lo ejecuta.
            let caller = self.frames.last().and_then(|f| self.heap.func(f.func)).map(|f| f.code.consts.source.clone());
            if let Some(c) = caller {
                source.referrer = Some(c.referrer.clone().unwrap_or_else(|| c.name.as_str().into()));
                source.module = c.module;
            }
        }
        let source = Rc::new(source);
        let is_eval = matches!(goal, Goal::Eval(_));
        let unit = match unit {
            Ok(u) => u,
            Err(e) => return Err(self.syntax_err(&e, &source)),
        };
        let (id, code) = self.load_unit(unit, source, is_eval, None, None)?;
        Ok(self.make_closure(id, code, ups))
    }

    /// Compila codigo de `eval`; con `env` es un eval directo.
    pub(crate) fn compile_eval(&mut self, src: StrId, env: Option<Arc<EvalEnv>>, ups: Box<[Value]>) -> Res<ObjId> {
        let text = self.s(src).to_units();
        let (ctx, strict) = match &env {
            Some(e) => (e.ctx.clone(), e.strict),
            None => (EvalCtx::default(), false),
        };
        self.compile_source(&text, "<eval>", Goal::Eval(ctx), strict, env, ups)
    }

    /// Evalua un script global.
    pub(crate) fn eval_script(&mut self, text: &[u16], name: &str) -> Res<Value> {
        let f = self.compile_source(text, name, Goal::Script, false, None, Box::default())?;
        self.call(Value::obj(f), Value::UNDEFINED, &[])
    }

    /// Solo analisis sintactico (scripts o modulos).
    pub(crate) fn check_syntax(&mut self, text: &[u16], name: &str, module: bool) -> Res<()> {
        let goal = if module { Goal::Module } else { Goal::Script };
        match parse_only(text, &goal, self.limits.parse_depth) {
            Ok(()) => Ok(()),
            Err(e) => {
                let source = Source::new(name, text);
                Err(self.syntax_err(&e, &source))
            }
        }
    }

    /// Anade a `text` una parte de `new Function`: de un objeto con codigo, el suyo, sin llamar a
    /// su `toString` (CreateDynamicFunction); si no, su cadena, y deja de ser todo de confianza.
    fn function_part(&mut self, v: Value, text: &mut Vec<u16>, trusted: &mut bool) -> Res<()> {
        if v.is_object()
            && let Some(code) = self.code_for_eval(v)
        {
            text.extend(self.s(code).to_units().iter());
            return Ok(());
        }
        *trusted = false;
        let s = self.to_str(v)?;
        text.extend(s.view().iter());
        Ok(())
    }

    /// `new Function(...)` y parientes: `kind` 0 normal, 1 generador, 2 async, 3 generador async.
    /// `guarded`: antes de analizarlo se pregunta al guardian de compilacion.
    pub(crate) fn make_dynamic_function(&mut self, params: &[Value], body: Value, kind: u8, guarded: bool) -> Res<Value> {
        let mut text: Vec<u16> = Vec::new();
        let prefix = ["function", "function*", "async function", "async function*"][kind as usize & 3];
        text.extend(format!("({prefix} anonymous(").encode_utf16());
        let mut trusted = true;
        for (i, &p) in params.iter().enumerate() {
            if i > 0 {
                text.push(44);
            }
            self.function_part(p, &mut text, &mut trusted)?;
        }
        text.extend("\n) {\n".encode_utf16());
        let brace = text.len() as u32 - 2;
        let mut b: Vec<u16> = Vec::new();
        self.function_part(body, &mut b, &mut trusted)?;
        if guarded && self.compile_guard.is_some() {
            // Como Chrome, el guardian ve el texto entero de la funcion, antes de analizarlo.
            let mut whole = text.clone();
            whole.extend_from_slice(&b);
            whole.extend("\n})".encode_utf16());
            let whole = self.new_string(crate::strings::Str::from_u16(&whole));
            self.check_compile(whole, crate::runtime::Compile { function: true, trusted })?;
        }
        // Los parametros y el cuerpo deben ser validos por separado.
        let mut probe: Vec<u16> = format!("({prefix} anonymous(\n) {{\n").encode_utf16().collect();
        probe.extend_from_slice(&b);
        probe.extend("\n})".encode_utf16());
        let src = Source::new("<function>", &probe);
        if let Err(e) = parse_only(&probe, &Goal::Script, self.limits.parse_depth) {
            return Err(self.syntax_err(&e, &src));
        }
        text.extend_from_slice(&b);
        text.extend("\n})".encode_utf16());
        // Se analiza sin el parentesis exterior; la llave del cuerpo debe estar donde se espera.
        let inner = &text[1..text.len() - 1];
        let f = self.compile_source(inner, "<function>", Goal::Function(brace - 1), false, None, Box::default())?;
        self.call(Value::obj(f), Value::UNDEFINED, &[])
    }
}

#[cfg(test)]
mod pool_tests {
    use super::*;
    use std::sync::mpsc;

    /// Los hilos se crean con el trabajo, no pasan del tope y acaban cuando no lo hay.
    #[test]
    fn threads_follow_the_work() {
        static POOL: Pool = Pool::new(true, Duration::from_millis(1));
        let threads = || POOL.queue.lock().unwrap().threads;
        let max = POOL.max_threads();
        assert_eq!(threads(), 0);
        for round in 0..3 {
            let (done, ran) = mpsc::channel();
            let gate = Arc::new(Mutex::new(()));
            let closed = gate.lock().unwrap();
            for i in 0..max + 4 {
                let (gate, done) = (gate.clone(), done.clone());
                assert!(POOL.push(Box::new(move || {
                    drop(gate.lock());
                    let _ = done.send(i);
                })));
                assert_eq!(threads(), max.min(i + 1), "vuelta {round}");
            }
            drop(closed);
            assert_eq!(ran.iter().take(max + 4).count(), max + 4);
            // El plazo largo solo corta una prueba colgada.
            let limit = std::time::Instant::now() + Duration::from_secs(60);
            while threads() > 0 {
                assert!(std::time::Instant::now() < limit, "los hilos no terminan");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Hilos auxiliares que ha creado este hilo para compilar.
        pub(super) static HELPERS: Cell<u32> = const { Cell::new(0) };
    }

    #[test]
    fn solo_lo_muy_anidado_se_compila_en_otro_hilo() {
        let units = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let goal = Goal::Script;
        let wide = units(&"var a = [1, 2, 3].map(function (x) { return x * 2; });\n".repeat(5000));
        assert!(front_end(&wide, &goal, false, 2000, None, 0).is_ok());
        assert_eq!(HELPERS.get(), 0, "un fuente grande y poco anidado no crea hilos");
        let deep = units(&format!("x = {}1{}", "[".repeat(300), "]".repeat(300)));
        assert!(front_end(&deep, &goal, false, 2000, None, 0).is_ok());
        assert_eq!(HELPERS.get(), 1);
    }
}
