//! Motor JavaScript de RSmium: parser, compilador a bytecode, maquina virtual y
//! recolector de basura. No conoce el DOM: el integrador expone sus objetos
//! mediante funciones y clases del anfitrion.
//!
//! Solo usa `std`, no contiene `unsafe` y trata todo script como hostil: limites
//! de memoria, de pila y de anidamiento, expresiones regulares con presupuesto de
//! pasos e interrupcion por tiempo o desde otro hilo.
//!
//! # Ejemplo
//!
//! ```
//! use rsm_js::{ClassBuilder, Limits, Runtime, Value};
//! use std::cell::RefCell;
//! use std::rc::Rc;
//! use std::time::Duration;
//!
//! let mut rt = Runtime::new(Limits { heap_bytes: 32 << 20, ..Limits::default() });
//! rt.set_time_budget(Some(Duration::from_secs(2)));
//!
//! // Funcion del anfitrion con estado asociado.
//! let log: Rc<RefCell<Vec<String>>> = Rc::default();
//! let sink = log.clone();
//! rt.register_function("print", 1, move |rt, call| {
//!     let text = rt.value_to_string(call.arg(0)).map_err(|e| e.value)?;
//!     sink.borrow_mut().push(text);
//!     Ok(Value::UNDEFINED)
//! });
//!
//! // Clase del anfitrion: cada objeto lleva un u64 opaco.
//! let node = rt.register_class(
//!     ClassBuilder::new("Node")
//!         .getter("id", |rt, call| Ok(Value::number(rt.host_data(call.this).map_or(0, |d| d.1) as f64)))
//!         .method("describe", 0, |rt, call| {
//!             let id = rt.host_data(call.this).map_or(0, |d| d.1);
//!             rt.string(&format!("nodo {id}")).map_err(Value::from)
//!         }),
//! );
//! let n = rt.new_host_object(node, 7);
//! let global = rt.global_object();
//! rt.set_property(global, "raiz", n).unwrap();
//!
//! let v = rt.eval("print(raiz.describe()); [1, 2, 3].map(x => x * raiz.id).join()", "ejemplo.js").unwrap();
//! assert_eq!(rt.value_to_string(v).unwrap(), "7,14,21");
//! assert_eq!(log.borrow().as_slice(), ["nodo 7"]);
//!
//! // Llamar a una funcion JS desde Rust; la raiz la protege del GC.
//! let f = rt.eval("(a, b) => a + b", "suma.js").unwrap();
//! let f = rt.root(f);
//! let r = rt.call_function(f.get(&rt), Value::UNDEFINED, &[Value::number(2.0), Value::number(3.0)]).unwrap();
//! assert_eq!(r.as_number(), Some(5.0));
//!
//! // Promesa creada por el anfitrion y microtareas.
//! let p = rt.create_promise();
//! rt.set_property(global, "pendiente", p).unwrap();
//! rt.eval("var visto; pendiente.then(v => { visto = v })", "promesa.js").unwrap();
//! let p = rt.get_property(global, "pendiente").unwrap();
//! rt.fulfill_promise(p, Value::number(42.0)).unwrap();
//! rt.run_microtasks().unwrap();
//! let visto = rt.get_property(global, "visto").unwrap();
//! assert_eq!(visto.as_number(), Some(42.0));
//!
//! // Los errores llevan mensaje, linea y columna (la del nombre leido, como V8).
//! let e = rt.eval("let x = 1;\nx.y.z", "fallo.js").unwrap_err();
//! assert_eq!((e.name.as_str(), e.line, e.column), ("TypeError", 2, 5));
//!
//! // Un bucle infinito se corta por presupuesto de tiempo.
//! rt.set_time_budget(Some(Duration::from_millis(20)));
//! let e = rt.eval("for (;;) {}", "bucle.js").unwrap_err();
//! assert_eq!(e.kind, rsm_js::ErrorKind::Timeout);
//! assert!(rt.memory_usage() > 0);
//! ```
//!
//! # Modulos
//!
//! El motor no resuelve especificadores ni carga nada. El anfitrion compila cada modulo
//! ([`Runtime::compile_module`], [`Runtime::compile_json_module`]), pregunta que necesita
//! ([`Runtime::module_requests`]), lo consigue cuando pueda y lo conecta
//! ([`Runtime::set_module_dependency`]). Con el grafo completo se enlaza y se evalua.
//! `import()` llega por [`Runtime::set_dynamic_import_hook`] y termina con
//! [`Runtime::finish_dynamic_import`].
//!
//! ```
//! let mut rt = rsm_js::Runtime::new(Default::default());
//! let main = rt.compile_module("import { n } from './dep.js'; globalThis.r = n + 1", "main.js").unwrap();
//! assert_eq!(rt.module_requests(main)[0].specifier, "./dep.js");
//! let dep = rt.compile_module("export const n = 41", "dep.js").unwrap();
//! rt.set_module_dependency(main, 0, dep);
//! rt.link_module(main).unwrap();
//! let done = rt.evaluate_module(main).unwrap();
//! rt.run_microtasks().unwrap();
//! assert!(matches!(rt.promise_state(done), Some(Ok(_))));
//! ```
//!
//! # Validez de los valores
//!
//! [`Value`] es un identificador de 8 bytes que no mantiene vivo lo que
//! referencia. Un valor devuelto por el runtime es valido hasta la siguiente
//! llamada al runtime que ejecute codigo; para conservarlo mas tiempo hay que
//! enraizarlo con [`Runtime::root`] (o, al preparar el runtime, hacerlo todo dentro de
//! [`Runtime::hold_values`]). Excepcion: si el anfitrion encadena muchas
//! llamadas sin ejecutar codigo (mas de 16 384 valores entregados con el heap
//! pidiendo recolectar, o mas de un millon en cualquier caso), las de antes dejan
//! de estar protegidas. Un anfitrion que no se queda con lo que toma dentro de una
//! funcion suya puede soltarlo antes ([`Runtime::releasing`]), para que un bucle del
//! script que la llame no lo retenga. Usar un valor caducado no compromete la
//! memoria (los accesos van por indice y estan comprobados), pero puede
//! referirse a otro objeto.
//!
//! # Realms
//!
//! Un runtime puede tener varios realms: cada uno con su objeto global y sus intrinsecos, y
//! todos con el mismo heap, limites, microtareas y registro de simbolos. Un objeto recuerda el
//! realm en que se creo, y al llamar a una funcion se activa el suyo. El anfitrion crea uno con
//! [`Runtime::create_realm`], entra con [`Runtime::enter_realm`] y lo suelta con
//! [`Runtime::remove_realm`], que lo deja vivo mientras se alcance algo suyo. Los objetos se
//! pasan de uno a otro sin copia ni envoltorio.
//!
//! ```
//! let mut rt = rsm_js::Runtime::new(Default::default());
//! let otro = rt.create_realm().unwrap();
//! let g = rt.realm_global(otro).unwrap();
//! rt.set_property(rt.global_object(), "otro", g).unwrap();
//! let prev = rt.enter_realm(otro).unwrap();
//! rt.eval("var x = 1; function crea() { return [] }", "otro.js").unwrap();
//! rt.enter_realm(prev);
//! let v = rt.eval("otro.x + ':' + (otro.crea() instanceof Array) + ':' + Array.isArray(otro.crea())", "uno.js").unwrap();
//! assert_eq!(rt.value_to_string(v).unwrap(), "1:false:true");
//! ```
//!
//! # `Intl`
//!
//! Los datos salen de CLDR y van en el ejecutable (`data/intl.bin`, con su licencia al lado;
//! los genera `tools/gen_intl.py`). Se leen donde estan: no se copian ni se descodifican.
//! El idioma por defecto es el que fije el anfitrion con [`Runtime::set_default_locale`] y la
//! zona horaria local es la tabla de `Date`, cuyo nombre se deduce de ella.
//!
//! ```
//! let mut rt = rsm_js::Runtime::new(Default::default());
//! rt.set_default_locale("es-ES");
//! let v = rt.eval("(12345.6).toLocaleString(undefined, { style: 'currency', currency: 'EUR' })", "n.js").unwrap();
//! assert_eq!(rt.value_to_string(v).unwrap(), "12.345,60\u{a0}€");
//! ```
//!
//! Idiomas: es (con es-419 y es-MX), en (con en-GB), fr, de, it, pt (con pt-PT), ca, gl y eu.
//! Una variante regional sin datos usa los de la mas cercana; un idioma sin datos, los del
//! idioma por defecto, y `supportedLocalesOf` no lo anuncia.
//!
//! # No soportado
//!
//! - En `Intl`: `DurationFormat`, la informacion de `Locale` (`getWeekInfo`...), otros
//!   calendarios que el gregoriano, otros digitos que los latinos y las variantes de colacion.
//!   La colacion cubre latin, griego y cirilico; el resto se ordena por punto de codigo.
//!   Zonas horarias: la local, UTC, los desplazamientos fijos y unas sesenta zonas IANA de
//!   regla conocida, que se aplica tambien a sus fechas antiguas; las demas dan RangeError.
//!   `toLocaleUpperCase` no aplica las reglas del turco, el azeri ni el lituano.
//! - `SharedArrayBuffer`, `Atomics` y `ShadowRealm`.
//! - Lo posterior a ES2023, salvo `groupBy`, `Promise.withResolvers` y
//!   `isWellFormed`: faltan el global `Iterator` y sus ayudantes, las operaciones
//!   de conjuntos de `Set`, los ArrayBuffer redimensionables y `Temporal`.
//! - RegExp: cadenas de varios caracteres en clases `v` y propiedades de
//!   secuencias (`RGI_Emoji`...). Dan SyntaxError. Un patron que agota el
//!   presupuesto de pasos lanza Error.
//! - `Date` no consulta al sistema: usa la tabla de cambios de hora que le den
//!   ([`Runtime::set_timezone`]) o un desplazamiento fijo ([`Runtime::set_timezone_offset`]).
//!
//! # Rendimiento
//!
//! Interprete sin generacion de codigo. Las instrucciones frecuentes se ejecutan en un
//! bucle propio con caches de propiedades por funcion (vease el modulo `fast`); el resto
//! usa la version general. En los fuentes grandes, las funciones que no se llaman al
//! cargar solo se analizan (los errores de sintaxis se siguen detectando al principio)
//! y se compilan la primera vez que se ejecutan. `cargo run --release -p rsm-js
//! --example bench` mide tiempos y heap.
//!
//! # Pila nativa
//!
//! Las llamadas JS no consumen pila nativa; si las reentradas desde codigo nativo
//! (callbacks, getters, conversiones), acotadas por [`Limits::native_depth`]. Con
//! el valor por defecto basta 1 MiB de pila. Los fuentes grandes o muy anidados se
//! analizan en un hilo auxiliar temporal: si el proceso no puede crear hilos, solo
//! se admite anidamiento moderado.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]
// Los metodos `to_*` siguen los nombres de las operaciones abstractas de ECMAScript y
// mutan el runtime; `Box<Vec>` y `Box<HashMap>` mantienen pequeno el tipo de objeto.
#![allow(clippy::wrong_self_convention, clippy::box_collection)]

// Modulos de rsm-js-base con sus rutas de siempre (`crate::value`...).
use rsm_js_base::{bigint, numconv, strings, unicode, value};
// Modulos de rsm-js-syntax, igual.
use rsm_js_syntax::{lexer, parser, regexp};
// Modulos de rsm-js-compiler, igual.
use rsm_js_compiler::{bytecode, compiler};

mod api;
mod buffers;
mod builtins;
mod embed;
mod eval;
mod fast;
mod heap;
mod host_links;
mod idl;
mod intern;
mod internal;
mod interp;
mod intl;
mod lazy;
mod modules;
mod object;
mod ops;
mod perfil;
mod runtime;
mod stdlib;

pub use api::{
    BudgetClock, CallInfo, ClassBuilder, ClassId, ErrorKind, ErrorType, HeapStats, HostArgs, HostResult, InterruptHandle, JsError, RealmId, Rooted, ValueType,
    WasmLoan, WasmLoans,
};
pub use builtins::pattern_matches;
pub use embed::{Embedder, EmbedderId, Slot};
pub use eval::{LazyWork, Prepared, compile_threads, set_compile_thread_init, spawn_background_compile, spawn_compile};
pub use internal::internal_compiles;
pub use modules::{DynamicImport, ModuleId, ModuleRequest};
pub use runtime::{CodeForEval, Compile, CompileGuard, Limits, MAX_REALMS, Runtime};
pub use value::Value;
