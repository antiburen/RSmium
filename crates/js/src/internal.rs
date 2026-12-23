//! Guiones del navegador ([`Runtime::eval_internal`]): cada uno se analiza y compila una vez
//! por proceso, y los runtimes comparten su texto, sus instrucciones y sus posiciones. Nada de
//! lo guardado tiene valores de un runtime, y solo entran fuentes estaticas del navegador: el
//! codigo de una pagina no puede serlo.

use crate::bytecode::{EvalEnv, Op, Unit, flags};
use crate::eval::front_end;
use crate::heap::{Source, SrcText};
use crate::lexer::SynErr;
use crate::parser::{Goal, LazyGoal};
use crate::runtime::{Res, Runtime};
use crate::value::Value;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

/// Instrucciones y posiciones de una funcion, comunes a los runtimes.
pub(crate) type SharedCode = (Arc<[Op]>, Arc<[u8]>);

/// Una unidad compilada que se carga muchas veces.
pub(crate) struct SharedUnit {
    /// Sin instrucciones ni posiciones, que van aparte para no copiarlas.
    unit: Unit,
    code: Vec<SharedCode>,
}

impl SharedUnit {
    fn new(mut unit: Unit) -> SharedUnit {
        let code = unit.funcs.iter_mut().map(|f| (std::mem::take(&mut f.ops).into(), std::mem::take(&mut f.pos).into())).collect();
        SharedUnit { unit, code }
    }
    /// Lo que se entrega a `Runtime::load_unit`.
    pub(crate) fn parts(&self) -> (Unit, &[SharedCode]) {
        (self.unit.clone(), &self.code)
    }
}

/// Un guion del navegador ya compilado.
pub(crate) struct Shared {
    text: SrcText,
    lines: Arc<[u32]>,
    root: SharedUnit,
    /// Funciones aplazadas que algun runtime ya llamo, por posicion.
    lazy: Mutex<HashMap<u32, Arc<SharedUnit>>>,
    /// Unidades compiladas y guardadas: la raiz y cada funcion aplazada.
    compiles: AtomicU32,
}

/// Por direccion y longitud del fuente estatico.
type Cache = HashMap<(usize, usize), Arc<Shared>>;

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // Lo guardado se inserta entero o no se inserta.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Las `function` de los guiones suplen metodos y accesores nativos: sin `[[Construct]]` ni
/// `prototype`. Solo construye la que mira `new.target`, como tiene que hacer un constructor.
/// `text` es lo compilado, que empieza en la posicion `base` del guion.
fn without_construct(mut unit: Unit, text: &[u16], base: u32) -> Unit {
    let mark: Vec<u16> = "new.target".encode_utf16().collect();
    for f in &mut unit.funcs {
        if f.flags & (flags::NO_CTOR | flags::CLASS) != 0 {
            continue;
        }
        let source = text.get((f.src.0 - base) as usize..(f.src.1 - base) as usize);
        if source.is_some_and(|s| !s.windows(mark.len()).any(|w| w == mark)) {
            f.flags |= flags::NO_CTOR;
        }
    }
    unit
}

fn key(source: &'static str) -> (usize, usize) {
    (source.as_ptr().addr(), source.len())
}

fn cached(source: &'static str) -> Option<Arc<Shared>> {
    lock(&CACHE).get(&key(source)).cloned()
}

/// Cuantas unidades se han compilado y guardado de un guion del navegador; `None` si no esta
/// guardado. Para las pruebas.
#[doc(hidden)]
pub fn internal_compiles(source: &'static str) -> Option<u32> {
    cached(source).map(|s| s.compiles.load(Ordering::Relaxed))
}

impl Shared {
    /// El fuente de un runtime: mismo texto para todos, con el nombre que pida cada uno.
    fn source(self: &Arc<Self>, name: &str) -> Source {
        let (name, text, lines, shared) = (name.into(), self.text.clone(), self.lines.clone(), Some(self.clone()));
        Source { name, origin: (0, 0), url: None, referrer: None, module: None, text, lines, pre: None, shared }
    }

    /// La funcion aplazada que empieza en `pos`. Si ningun runtime la llamo, se compila con el
    /// texto y el entorno que da `read`.
    pub(crate) fn lazy_unit(
        &self,
        pos: u32,
        goal: LazyGoal,
        strict: bool,
        parse_depth: u32,
        read: impl FnOnce() -> (Vec<u16>, Arc<EvalEnv>),
    ) -> Result<Arc<SharedUnit>, SynErr> {
        if let Some(u) = lock(&self.lazy).get(&pos) {
            return Ok(u.clone());
        }
        // Sin el cerrojo tomado: si otro hilo compila la misma, se queda la primera.
        let (text, env) = read();
        let unit = front_end(&text, &Goal::Lazy(goal), strict, parse_depth, Some(env), pos)?;
        let unit = Arc::new(SharedUnit::new(without_construct(unit, &text, pos)));
        Ok(lock(&self.lazy)
            .entry(pos)
            .or_insert_with(|| {
                self.compiles.fetch_add(1, Ordering::Relaxed);
                unit
            })
            .clone())
    }
}

impl Runtime {
    /// Como [`Runtime::eval`] para un guion del navegador: el primer runtime del proceso lo
    /// analiza y compila, y los demas solo lo cargan. Cada uno tiene sus objetos y su estado.
    pub fn eval_internal(&mut self, source: &'static str, name: &str) -> Result<Value, crate::JsError> {
        self.enter();
        let r = self.run_internal(source, name);
        self.leave(r)
    }

    fn run_internal(&mut self, source: &'static str, name: &str) -> Res<Value> {
        let shared = match cached(source) {
            Some(s) => s,
            None => self.compile_internal(source, name)?,
        };
        let (unit, code) = shared.root.parts();
        let (id, code) = self.load_unit(unit, Rc::new(shared.source(name)), false, None, Some(code))?;
        let f = self.make_closure(id, code, Box::default());
        self.call(Value::obj(f), Value::UNDEFINED, &[])
    }

    fn compile_internal(&mut self, source: &'static str, name: &str) -> Res<Arc<Shared>> {
        let text: Vec<u16> = source.encode_utf16().collect();
        self.prof_mark();
        let unit = front_end(&text, &Goal::Script, false, self.limits.parse_depth, None, 0);
        if self.prof.is_some() {
            self.prof_named("(compilar)", name);
        }
        match unit {
            Ok(unit) => {
                let unit = without_construct(unit, &text, 0);
                let Source { text, lines, .. } = Source::new(name, &text);
                let shared = Shared { text, lines, root: SharedUnit::new(unit), lazy: Mutex::default(), compiles: AtomicU32::new(1) };
                Ok(lock(&CACHE).entry(key(source)).or_insert_with(|| Arc::new(shared)).clone())
            }
            Err(e) => Err(self.syntax_err(&e, &Source::new(name, &text))),
        }
    }
}
