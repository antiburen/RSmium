//! [`Window`]: el contexto de una pagina. Une un `Runtime` de `rsm-js` con el
//! `Document` (propio o prestado al parser) y el [`Host`] del integrador.

use crate::cx::{Cx, DocSlot};
use crate::editing::UserEdit;
use crate::forms::ControlState;
use crate::global::WindowOptions;
use crate::host::{BlankLoad, ClipboardData, ClipboardOutcome, Host};
use rsm_dom::{Document, NodeId};
use rsm_html::Parser;
use rsm_js::{Runtime, Value};
use rsm_url::Url;
use rsm_webapi_core::global::Install;
use rsm_webapi_navigation::history::{self, HistoryList, Outcome};
use std::cell::{Ref, RefCell, RefMut};
use std::rc::Rc;
use std::time::Duration;

/// Pruebas: un mensaje serializado que aun no ha llegado a nadie ([`Window::serialize_for_tests`]).
#[doc(hidden)]
pub struct HeldMessage(Vec<crate::worker::Item>);

/// Ejecuta `f` con el realm de un documento activo, si no es ya el de la ventana.
fn in_document<R>(rt: &mut Runtime, realm: Option<rsm_js::RealmId>, f: impl FnOnce(&mut Runtime) -> R) -> R {
    match realm {
        Some(r) => crate::blank::in_realm(rt, r, f),
        None => f(rt),
    }
}

/// `nombre: mensaje` de un error de JS.
fn error_text(rt: &mut Runtime, e: Value) -> String {
    let name = rt.get_property(e, "name").and_then(|n| rt.value_to_string(n)).unwrap_or_default();
    let message = rt.get_property(e, "message").and_then(|m| rt.value_to_string(m)).unwrap_or_default();
    format!("{name}: {message}")
}

/// El `Runtime` de una ventana: el suyo o, en un agente, el que le presten en cada llamada.
struct Slot(Option<Box<Runtime>>);

impl std::ops::Deref for Slot {
    type Target = Runtime;
    fn deref(&self) -> &Runtime {
        self.0.as_deref().expect("el runtime del agente solo falta entre llamadas")
    }
}

impl std::ops::DerefMut for Slot {
    fn deref_mut(&mut self) -> &mut Runtime {
        self.0.as_deref_mut().expect("el runtime del agente solo falta entre llamadas")
    }
}

/// Lo mas que crece el monton de un agente, por muchos documentos que tenga, y lo que anade cada
/// uno ademas del primero.
const AGENT_HEAP_MAX: usize = 1 << 30;
const AGENT_HEAP_PER_DOCUMENT: usize = 64 << 20;
/// Bytes que se cuentan por nodo del arbol de un documento retirado que aun se conserva.
const RETIRED_NODE_BYTES: usize = 256;

/// El `Runtime` que comparten los documentos de un agente (los de una pestana con el mismo origen
/// y aislamiento, segun el navegador) y cuales son. Entre llamadas lo guarda el integrador; para
/// cada una lo presta a la ventana que la atiende ([`Window::lend`]), y los arboles de las demas
/// tienen que estar prestados a las suyas mientras tanto.
pub struct Agent {
    rt: Option<Box<Runtime>>,
    registry: Rc<rsm_webapi_core::agent::Registry>,
    /// El valor de terminacion del runtime, para instalar las demas ventanas.
    terminate: Value,
    heap: usize,
}

impl Agent {
    /// Documentos vivos del agente.
    pub fn documents(&self) -> usize {
        self.registry.live().len()
    }

    /// El limite de monton que toca: el del primer documento, mas un tanto por cada otro, menos
    /// lo que ocupan los arboles de los retirados que aun se conservan.
    fn heap_limit(&self) -> usize {
        let more = self.documents().saturating_sub(1).saturating_mul(AGENT_HEAP_PER_DOCUMENT);
        let kept: usize = self.registry.retired().iter().map(|m| m.cx.doc.try_borrow().map_or(0, |d| d.get().len())).sum();
        let all = self.heap.saturating_add(more).min(AGENT_HEAP_MAX.max(self.heap));
        all.saturating_sub(kept.saturating_mul(RETIRED_NODE_BYTES)).max(self.heap / 4)
    }
}

/// Una ventana en un agente, o lo que se dio para ella si no cupo (ver [`Window::new_in`]).
pub type NewIn = Result<Window, (Box<dyn Host>, Parser)>;

/// Contexto de una pagina: `Runtime`, documento y objetos del DOM.
pub struct Window {
    rt: Slot,
    cx: Rc<Cx>,
    /// Plazo de cada tarea (el de las opciones), y el que rige ahora (el aviso al cortar lo dice).
    task_limit: Duration,
    budget: Duration,
    /// El limite de monton de sus opciones.
    heap: usize,
    /// Lo que se vio del runtime al devolverlo: recolecciones, bytes y plazo de la espera de
    /// `Atomics.waitAsync` mas proxima.
    seen: (u64, usize),
    waits: Option<f64>,
    /// El documento en blanco al que va la entrada (ver `aim`).
    aim: Option<(Rc<Cx>, rsm_js::RealmId)>,
}

mod aim;

impl Drop for Window {
    fn drop(&mut self) {
        // En un agente, una ventana que se suelta queda fuera e inerte.
        if rsm_webapi_core::agent::of(&self.cx).is_some() {
            rsm_webapi_core::agent::orphan(&self.cx);
        }
    }
}

impl Window {
    /// Ventana con un documento vacio (sin parser).
    pub fn new(host: Box<dyn Host>, options: WindowOptions) -> Result<Window, String> {
        Self::build(host, options, DocSlot::Owned(Box::new(Document::new())), None)
    }
    /// Contexto de un worker dedicado: mismas clases, global `DedicatedWorkerGlobalScope`.
    pub(crate) fn new_worker(
        host: Box<dyn Host>,
        options: WindowOptions,
        link: Rc<crate::worker::Child>,
        policies: Vec<crate::csp::Policy>,
    ) -> Result<Window, String> {
        let w = Self::build(host, options, DocSlot::Owned(Box::new(Document::new())), Some(link))?;
        w.cx.page.borrow_mut().scripts.policies = policies;
        Ok(w)
    }
    /// Ventana cuyo documento lo construye `parser`: el parser y los scripts
    /// comparten el mismo arbol. Al terminar, [`Window::finish_parsing`].
    pub fn with_parser(host: Box<dyn Host>, options: WindowOptions, parser: Parser) -> Result<Window, String> {
        let w = Self::build(host, options, DocSlot::Parsing(Box::new(parser)), None)?;
        w.cx.page.borrow_mut().scripts.parsing = true;
        Ok(w)
    }

    fn build(host: Box<dyn Host>, o: WindowOptions, doc: DocSlot, worker: Option<Rc<crate::worker::Child>>) -> Result<Window, String> {
        crate::areas::install(AREAS);
        let mut rt = Runtime::new(o.limits.clone());
        // Un worker dedicado no tiene tope por tarea, como en Chrome: no bloquea la pagina y puede
        // calcular minutos (un AVIF grande). Lo paran `terminate()` y que la pagina se cierre o
        // navegue, con la interrupcion de su runtime.
        rt.set_time_budget(if worker.is_some() { None } else { Some(o.task_time_limit) });
        if let Some(clock) = o.budget_clock {
            rt.set_budget_clock(clock);
        }
        // Nombres del lenguaje en el global, para quitar despues lo que no existe en un worker.
        let before = match worker {
            Some(_) => crate::worker::global_names(&mut rt).map_err(|e| e.to_string())?,
            None => Vec::new(),
        };
        // El mismo idioma que anuncia `navigator.language`, no el del sistema.
        rt.set_default_locale(o.languages.first().map_or("en-US", |s| s.as_str()));
        let cx = crate::global::install(&mut rt, host, &o, doc, worker.is_some(), Install::First)?;
        let mut w = Window::around(Slot(Some(Box::new(rt))), cx, &o);
        if let Some(link) = worker {
            let cx = &w.cx;
            let dedicated = !link.service && !link.shared_worker;
            w.rt.hold_values(|rt| {
                crate::worker::setup_scope(cx, rt, &before, link)?;
                if dedicated {
                    rsm_webapi_tasks::dedicated_worker(cx, rt)?;
                }
                rsm_webapi_perf::observer::for_worker(cx, rt)
            })
            .map_err(|v| w.rt.to_js_error(v).to_string())?;
        }
        w.hide_unsupported()?;
        Ok(w)
    }

    fn around(rt: Slot, cx: Rc<Cx>, o: &WindowOptions) -> Window {
        Window { rt, cx, task_limit: o.task_time_limit, budget: o.task_time_limit, heap: o.limits.heap_bytes, seen: (0, 0), waits: None, aim: None }
    }

    /// Quita lo que esta ventana no puede ofrecer.
    fn hide_unsupported(&mut self) -> Result<(), String> {
        let cx = &self.cx;
        self.rt.hold_values(|rt| hide_unsupported(cx, rt)).map_err(|v| self.rt.to_js_error(v).to_string())
    }

    // ---- agente ----

    /// Pone en un agente la ventana, que tiene su propio runtime, como el documento de la pagina
    /// `page`: entrega el runtime, que desde ahora hay que prestarle. `None` si ya esta en uno.
    pub fn share(&mut self, page: u32) -> Option<Agent> {
        if rsm_webapi_core::agent::of(&self.cx).is_some() {
            return None;
        }
        let rt = self.rt.0.take()?;
        let registry = Rc::new(rsm_webapi_core::agent::Registry::default());
        registry.join(page, &self.cx);
        self.seen = (rt.gc_count(), rt.memory_usage());
        Some(Agent { rt: Some(rt), registry, terminate: self.cx.hp().terminate, heap: self.heap })
    }

    /// Como [`Window::with_parser`], para otro documento de `agent`: en un realm nuevo de su
    /// runtime, que queda prestado a esta ventana. Si no puede ser (el agente no tiene el
    /// runtime o no caben mas realms) devuelve lo que se le dio, para una ventana aparte.
    pub fn new_in(agent: &mut Agent, page: u32, host: Box<dyn Host>, o: WindowOptions, parser: Parser) -> Result<NewIn, String> {
        let Some(mut rt) = agent.rt.take() else { return Ok(Err((host, parser))) };
        let Some(realm) = rt.create_realm() else {
            agent.rt = Some(rt);
            return Ok(Err((host, parser)));
        };
        rt.enter_realm(realm);
        let doc = DocSlot::Parsing(Box::new(parser));
        let cx = match crate::global::install(&mut rt, host, &o, doc, false, Install::Member(agent.terminate)) {
            Ok(cx) => cx,
            Err(e) => {
                rt.remove_realm(realm);
                agent.rt = Some(rt);
                return Err(e);
            }
        };
        cx.page.borrow_mut().scripts.parsing = true;
        agent.registry.join(page, &cx);
        let mut w = Window::around(Slot(Some(rt)), cx, &o);
        w.heap = agent.heap;
        w.prepare(agent);
        if let Err(e) = w.hide_unsupported() {
            agent.rt = w.rt.0.take();
            return Err(e);
        }
        Ok(Ok(w))
    }

    /// Lo que el runtime compartido toma de la ventana que lo tiene.
    fn prepare(&mut self, agent: &Agent) {
        let (limit, hook) = (agent.heap_limit(), crate::trusted::code_for_eval(&self.cx));
        let budget = self.budget;
        let Some(rt) = self.rt.0.as_deref_mut() else { return };
        if let Some(realm) = self.cx.realm.get() {
            rt.enter_realm(realm);
        }
        rt.set_heap_limit(limit);
        rt.set_time_budget(Some(budget));
        rt.set_code_for_eval(hook);
    }

    /// Presta a la ventana el runtime de su agente, para una llamada. Sin efecto si no es de
    /// `agent` o el runtime ya esta prestado.
    pub fn lend(&mut self, agent: &mut Agent) {
        if self.rt.0.is_none() && self.is_of(agent) {
            self.rt.0 = agent.rt.take();
            self.prepare(agent);
        }
    }

    /// Devuelve el runtime a su agente.
    pub fn unlend(&mut self, agent: &mut Agent) {
        if agent.rt.is_some() || !self.is_of(agent) {
            return;
        }
        if let Some(rt) = self.rt.0.as_deref() {
            self.seen = (rt.gc_count(), rt.memory_usage() / agent.documents().max(1));
            self.waits = rt.async_wait_timeout().map(|d| self.cx.now() + d.as_secs_f64() * 1000.0);
        }
        agent.rt = self.rt.0.take();
    }

    fn is_of(&self, agent: &Agent) -> bool {
        rsm_webapi_core::agent::of(&self.cx).is_some_and(|x| Rc::ptr_eq(&x.0, &agent.registry))
    }

    /// Comparte su runtime con otros documentos (o los ha compartido).
    pub fn is_shared(&self) -> bool {
        rsm_webapi_core::agent::of(&self.cx).is_some()
    }

    /// Su marco se quito del documento del agente que la contenia: no hace nada hasta que se
    /// descarte (ver [`Window::revive`]).
    pub fn is_detached(&self) -> bool {
        self.cx.dead.get()
    }

    /// Devuelve la vida a una ventana apartada, para sus oyentes de salida.
    pub fn revive(&mut self) {
        rsm_webapi_core::agent::revive(&self.cx);
    }

    /// Saca del agente a la ventana, que tiene que tener el runtime prestado y su arbol: desde
    /// ahora es inerte, y ambos duran mientras algo del agente alcance sus objetos.
    pub fn retire(&mut self) {
        if let Some(rt) = self.rt.0.as_deref_mut()
            && rsm_webapi_core::agent::of(&self.cx).is_some()
        {
            rsm_webapi_core::agent::retire(&self.cx, rt);
        }
    }

    /// Las ventanas cuyo mantenimiento toca tras una tarea de esta: ella y el resto de su agente.
    fn documents(&self) -> Vec<(Rc<Cx>, Option<rsm_js::RealmId>)> {
        match rsm_webapi_core::agent::of(&self.cx) {
            Some((registry, _)) => registry.live().into_iter().filter(|m| !m.cx.dead.get()).map(|m| (m.cx, Some(m.realm))).collect(),
            None => vec![(self.cx.clone(), None)],
        }
    }

    /// Ejecuta `f` como una entrada al motor (una tarea): los valores creados
    /// dentro siguen vivos hasta el final y el presupuesto de tiempo se aplica
    /// al conjunto. Despues se vacian las microtareas y se recolectan los arboles
    /// que nadie alcanza.
    /// Ademas, lo que ocupe el hilo mas de la cuenta queda anotado como tarea larga.
    #[track_caller]
    pub(crate) fn run<R: 'static>(&mut self, f: impl FnOnce(&Cx, &mut Runtime) -> R + 'static) -> Option<R> {
        let start = rsm_webapi_core::window_api::coarse_now(&self.cx);
        let out = self.run_untimed(f);
        let spent = rsm_webapi_core::window_api::coarse_now(&self.cx) - start;
        if spent > rsm_webapi_perf::kinds::LONG_TASK_MS && !crate::worker::is_worker(&self.cx) && !self.cx.terminated.get() {
            self.run_untimed(move |cx, rt| {
                let _ = rsm_webapi_perf::kinds::long_task(cx, rt, start, spent);
            });
        }
        out
    }

    #[track_caller]
    fn run_untimed<R: 'static>(&mut self, f: impl FnOnce(&Cx, &mut Runtime) -> R + 'static) -> Option<R> {
        // Una ventana retirada no vuelve a correr nada; en un agente, sin el runtime tampoco.
        if self.cx.dead.get() || self.rt.0.is_none() {
            return None;
        }
        if self.rt.js_profiling() {
            // Con el perfil, el tiempo de Rust de cada clase de tarea va a la linea que la lanza.
            let at = std::panic::Location::caller();
            self.rt.label_next_host_call(format!("{}:{}", at.file().replace('\\', "/"), at.line()));
        }
        let out: Rc<RefCell<Option<R>>> = Rc::new(RefCell::new(None));
        let o2 = out.clone();
        let cx2 = self.cx.clone();
        let documents = self.documents();
        *self.cx.job.borrow_mut() = Some(Box::new(move |rt: &mut Runtime| {
            for (c, realm) in &documents {
                in_document(rt, *realm, |rt| crate::custom::catch_up(c, rt));
            }
            let r = f(&cx2, rt);
            *o2.borrow_mut() = Some(r);
            // Punto de control de microtareas dentro del mismo presupuesto.
            if let Err(e) = rt.run_microtasks() {
                let v = cx2.jerr(e);
                if !cx2.is_term(v) {
                    let _ = crate::events::report_exception(&cx2, rt, v);
                }
            }
            for (c, realm) in &documents {
                in_document(rt, *realm, |rt| crate::idb::after_task(c, rt));
                rsm_webapi_cache::after_task(c);
            }
            crate::eventloop::task_ended();
        }));
        let t = self.cx.hp().trampoline.get(&self.rt);
        let r = self.rt.call_function(t, Value::UNDEFINED, &[]);
        if r.as_ref().is_err_and(|e| e.kind != rsm_js::ErrorKind::Thrown) {
            self.cx.terminated.set(true);
        }
        if self.cx.terminated.replace(false) && !crate::worker::closing(&self.cx) {
            self.rt.interrupt_handle().clear();
            let trace = self.rt.take_timeout_trace();
            let msg = format!("A script exceeded its time budget ({} ms) and was stopped.", self.budget.as_millis());
            self.cx.console(crate::host::ConsoleLevel::Error, &if trace.is_empty() { msg } else { format!("{msg}\n{}", trace.trim_end()) });
        }
        self.after_task();
        out.borrow_mut().take()
    }

    fn after_task(&mut self) {
        let rejected = self.rt.take_unhandled_rejections();
        if !rejected.is_empty() {
            let roots: Vec<rsm_js::Rooted> = rejected.into_iter().map(|v| self.rt.root(v)).collect();
            let cx = self.cx.clone();
            *self.cx.job.borrow_mut() = Some(Box::new(move |rt: &mut Runtime| {
                for r in roots {
                    let p = r.get(rt);
                    // Cada una, a la ventana del realm de su promesa.
                    let owner = rsm_webapi_core::agent::of(&cx).and_then(|(a, _)| a.window(rt.realm_of(p)?));
                    match owner {
                        Some((_, other)) if !Rc::ptr_eq(&other, &cx) => {
                            let realm = other.realm.get();
                            in_document(rt, realm, |rt| {
                                let _ = crate::events::unhandled_rejection(&other, rt, p);
                            });
                        }
                        _ => {
                            let _ = crate::events::unhandled_rejection(&cx, rt, p);
                        }
                    }
                }
            }));
            let t = self.cx.hp().trampoline.get(&self.rt);
            let _ = self.rt.call_function(t, Value::UNDEFINED, &[]);
            self.cx.terminated.set(false);
        }
        for (c, realm) in self.documents() {
            // Cada una con su realm activo: las raices que cree al recolectar son suyas.
            in_document(&mut self.rt, realm, |rt| {
                crate::worker::retain(&c, rt);
                rsm_webapi_frames::blank::prune(&c, rt);
                c.collect(rt);
            });
            for k in crate::blank::descendants(&c) {
                crate::blank::in_realm(&mut self.rt, k.realm, |rt| k.cx.collect(rt));
            }
            crate::canvas::flush(&c);
            in_document(&mut self.rt, realm, |rt| crate::webgl::flush(&c, rt));
        }
        if let Some((registry, _)) = rsm_webapi_core::agent::of(&self.cx) {
            for realm in registry.take_orphans() {
                self.rt.remove_realm(realm);
            }
            // Lo que el recolector ya solto de los retirados.
            registry.released(&self.rt.take_released_realms());
        }
    }

    // ---- documento ----

    /// Documento principal (mientras se analiza, el del parser).
    pub fn document(&self) -> Ref<'_, Document> {
        self.cx.doc()
    }
    /// Acceso mutable al documento. El integrador no debe mover ni liberar
    /// nodos por aqui: para eso estan las API del DOM.
    pub fn document_mut(&self) -> RefMut<'_, Document> {
        self.cx.doc_mut()
    }
    /// El parser, mientras el documento se esta analizando.
    pub fn parser(&self) -> Option<RefMut<'_, Parser>> {
        RefMut::filter_map(self.cx.doc.borrow_mut(), |d| match d {
            DocSlot::Parsing(p) => Some(&mut **p),
            DocSlot::Owned(_) => None,
        })
        .ok()
    }
    /// Intercambia el arbol de la ventana por `tree`. Sirve para que el integrador sea quien
    /// guarde el documento y la ventana lo reciba solo mientras corre su codigo: se llama
    /// antes y despues de cada llamada a la ventana, con el mismo `tree`. Mientras la ventana
    /// tiene el arbol de repuesto no debe ejecutarse nada que lea el documento.
    pub fn swap_tree(&mut self, tree: &mut crate::Tree) {
        std::mem::swap(&mut *self.cx.doc.borrow_mut(), tree);
    }
    /// Pruebas: clona el valor de `expr` de esta ventana como un mensaje y lo reconstruye en el global
    /// `got` de `to` ([`Window::serialize_for_tests`] y [`Window::deliver_for_tests`] seguidas), como si
    /// llegara a otro realm (lo que ninguna pagina puede provocar entre un realm
    /// aislado y otro que no). `claim_isolated` cambia solo lo que ve el nucleo del receptor mientras lo
    /// reconstruye, para probar por separado sus comprobaciones y las de cada area.
    #[doc(hidden)]
    pub fn clone_to_for_tests(&mut self, to: &mut Window, expr: &str, claim_isolated: Option<bool>) -> Result<(), String> {
        let message = self.serialize_for_tests(expr)?;
        to.deliver_for_tests(message, claim_isolated)
    }
    /// Pruebas: serializa el valor de `expr` como un mensaje que aun no ha llegado a nadie.
    #[doc(hidden)]
    pub fn serialize_for_tests(&mut self, expr: &str) -> Result<HeldMessage, String> {
        let expr = expr.to_string();
        let items = self
            .run(move |cx, rt| {
                let v = rt.eval(&expr, "prueba").map_err(|e| e.to_string())?;
                crate::worker::serialize(cx, rt, v, Value::UNDEFINED).map_err(|e| error_text(rt, e))
            })
            .ok_or("sin ejecutar")??;
        Ok(HeldMessage(items))
    }
    /// Pruebas: reconstruye en el global `got` lo que guardo [`Window::serialize_for_tests`].
    #[doc(hidden)]
    pub fn deliver_for_tests(&mut self, message: HeldMessage, claim_isolated: Option<bool>) -> Result<(), String> {
        let items = message.0;
        self.run(move |cx, rt| {
            let real = cx.page.borrow().cross_origin_isolated;
            cx.page.borrow_mut().cross_origin_isolated = claim_isolated.unwrap_or(real);
            let r = crate::worker::deserialize_ports(cx, rt, items);
            cx.page.borrow_mut().cross_origin_isolated = real;
            let (v, _) = r.map_err(|e| error_text(rt, e))?;
            let g = rt.global_object();
            rt.define_property(g, "got", v, true).map_err(|e| e.to_string())
        })
        .ok_or("sin ejecutar")?
    }
    /// Los guiones internos cuyo cuerpo ha corrido (para las pruebas).
    #[doc(hidden)]
    pub fn deferred_ran(&self) -> Vec<String> {
        rsm_webapi_core::deferred::ran(&self.cx)
    }
    /// El `Runtime` de la pagina. Solo para quien sabe que lo tiene (no esta en un agente).
    pub fn runtime(&mut self) -> &mut Runtime {
        &mut self.rt
    }
    /// El `Runtime`, si la ventana lo tiene ahora: en un agente solo mientras se le presta, y
    /// nunca despues de retirarla.
    pub fn lent_runtime(&mut self) -> Option<&mut Runtime> {
        self.rt.0.as_deref_mut()
    }
    /// Estado de interaccion de un elemento para el estilo (foco, formularios,
    /// dialogos modales), ya combinado con [`Host::interaction_state`].
    pub fn element_state(&self, node: NodeId) -> rsm_css::StateFlags {
        crate::state::element_state(&self.cx, node)
    }
    /// Numero de la ultima entrada de `node` en la capa superior como dialogo modal o popover:
    /// la mas reciente tiene el mayor. Cero si nunca entro.
    pub fn layer_entry(&self, node: NodeId) -> u32 {
        self.cx.s.borrow().node_extra.get(&node).map_or(0, |x| x.layer_entry)
    }

    // ---- scripts ----

    /// Ejecuta codigo como un script clasico de la pagina (una tarea). Devuelve
    /// el resultado convertido a cadena, o el mensaje de la excepcion.
    pub fn eval(&mut self, source: &str, name: &str) -> Result<String, String> {
        let src = source.to_string();
        let name = name.to_string();
        let r = self.run(move |cx, rt| match rt.eval(&src, &name) {
            Ok(v) => match rt.value_to_string(v) {
                Ok(s) => Ok(s),
                Err(e) => Err(e.to_string()),
            },
            Err(e) => {
                if e.kind != rsm_js::ErrorKind::Thrown {
                    cx.terminated.set(true);
                }
                Err(if e.kind == rsm_js::ErrorKind::Thrown { crate::events::describe(cx, rt, e.value).0 } else { e.message })
            }
        });
        r.unwrap_or_else(|| Err("script interrupted".into()))
    }

    // ---- ciclo de vida del analisis ----

    /// El parser cerro un `<script>` ([`rsm_html::ParseEvent::Script`]). Si
    /// devuelve [`ScriptOutcome::Blocking`], el integrador sigue atendiendo la
    /// red y llama a [`Window::run_blocking_script`] cuando
    /// [`Window::blocking_script_ready`]; despues, `script_finished` del parser.
    pub fn parser_script(&mut self, node: NodeId) -> crate::ScriptOutcome {
        crate::scripts::mark_parser_inserted(&self.cx, node);
        self.run(move |cx, rt| crate::scripts::prepare(cx, rt, node, true).unwrap_or(crate::ScriptOutcome::Continue)).unwrap_or(crate::ScriptOutcome::Continue)
    }
    /// Espacios de nombres y prefijos de los elementos que creo el analizador XML.
    pub fn set_xml_extras(&mut self, list: Vec<rsm_html::XmlExtra>) {
        let mut s = self.cx.s.borrow_mut();
        for e in list {
            let x = s.node_extra.entry(e.node).or_default();
            x.other_ns = e.namespace;
            x.prefix = e.prefix;
        }
    }
    /// Hay algun `MutationObserver` registrado: solo entonces anota el parser sus inserciones.
    pub fn has_mutation_observers(&self) -> bool {
        rsm_webapi_core::mutation::any_observer(&self.cx)
    }
    /// Cambios que hizo el parser, en orden: sus registros `childList` se entregan al acabar, en
    /// el punto de control de microtareas. Los nodos quitados quedan a cargo de la ventana.
    pub fn parser_inserted(&mut self, list: Vec<rsm_html::Insertion>) {
        self.run(move |cx, rt| {
            if let Err(e) = rsm_webapi_core::mutation::parser_inserted(cx, rt, list)
                && !cx.is_term(e)
            {
                let _ = crate::events::report_exception(cx, rt, e);
            }
        });
    }
    /// El script bloqueante ya tiene su codigo (o fallo).
    pub fn blocking_script_ready(&self) -> bool {
        crate::scripts::blocking_ready(&self.cx)
    }
    /// Hay un script bloqueante pendiente.
    pub fn has_blocking_script(&self) -> bool {
        crate::scripts::has_blocking(&self.cx)
    }
    /// El `sandbox` del documento que se esta pidiendo para el marco `node`.
    pub fn requested_sandbox(&self, node: NodeId) -> Option<String> {
        rsm_webapi_core::blank::requested_sandbox(&self.cx, node)
    }
    /// El marco `node`, que esperaba (`loading=lazy`), pide ahora su documento.
    pub fn note_frame_request(&self, node: NodeId) {
        rsm_webapi_core::blank::note_frame_request(&self.cx, node);
    }
    /// El marco del elemento `node` tiene una URL `javascript:`: la ejecuta en su documento en
    /// blanco, en una tarea. Con `again`, porque se volvio a poner `src`.
    pub fn javascript_frame(&mut self, node: NodeId, again: bool) {
        self.run(move |cx, rt| {
            let _ = rsm_webapi_frames::javascript::frame(cx, rt, node, again);
        });
    }
    /// Ejecuta el script bloqueante si esta listo.
    pub fn run_blocking_script(&mut self) {
        self.run(|cx, rt| {
            let _ = crate::scripts::run_blocking(cx, rt);
        });
    }
    /// Fin del analisis: el documento pasa a la ventana, `readyState` a
    /// `interactive`, se ejecutan los scripts diferidos y `DOMContentLoaded`
    /// (cuando esten todos cargados).
    pub fn finish_parsing(&mut self) {
        self.finish_parsing_with(Vec::new());
    }
    /// Como [`Window::finish_parsing`], con lo ultimo que inserto el parser: sus registros se
    /// encolan en la tarea de `readystatechange` y llegan tras ella, como en Chrome.
    pub fn finish_parsing_with(&mut self, last: Vec<rsm_html::Insertion>) {
        close_parser(&self.cx);
        self.cx.page.borrow_mut().scripts.parsing = false;
        self.set_ready_state("interactive", last);
        self.run(|cx, rt| {
            let _ = crate::scripts::try_finish_defer(cx, rt);
        });
    }
    fn set_ready_state(&mut self, s: &'static str, records: Vec<rsm_html::Insertion>) {
        self.cx.page.borrow_mut().ready_state = s;
        if s == "interactive" {
            crate::extras::on_interactive(&self.cx);
        }
        self.run(|cx, rt| {
            if let Err(e) = rsm_webapi_core::mutation::parser_inserted(cx, rt, records)
                && !cx.is_term(e)
            {
                let _ = crate::events::report_exception(cx, rt, e);
            }
            let root = cx.doc().root();
            let _ = crate::events::fire(cx, rt, crate::events::Tgt::Node(root), "readystatechange", false, false, true);
        });
    }
    /// Ya se disparo `DOMContentLoaded`.
    pub fn dom_content_loaded(&self) -> bool {
        self.cx.page.borrow().scripts.dcl_fired
    }
    /// `history.scrollRestoration` es `manual`: la pagina pone ella el desplazamiento.
    pub fn scroll_restoration_manual(&self) -> bool {
        self.cx.page.borrow().scroll_restoration_manual
    }
    /// Todos los recursos cargaron: `readyState` `complete`, `load` y `pageshow`. Solo la
    /// primera vez: lo que un script cargue despues no repite los avisos.
    pub fn fire_load(&mut self) {
        // Un documento que un script volvio a abrir da su `load` al cerrarlo.
        let page = self.cx.page.borrow();
        if page.ready_state == "complete" || page.scripts.reopened {
            return;
        }
        drop(page);
        self.set_ready_state("complete", Vec::new());
        self.run(|cx, rt| {
            // Un `.svg` suelto: su `<svg>` raiz recibe `load` antes que la ventana.
            if cx.page.borrow().content_type == "image/svg+xml" {
                let root = cx.doc().document_element();
                if let Some(r) = root {
                    crate::events::fire(cx, rt, crate::events::Tgt::Node(r), "load", false, false, true)?;
                }
            }
            let g = rt.global_object();
            let doc = cx.doc().root();
            let dv = cx.wrap(rt, doc)?;
            // `load` se despacha en la ventana con el documento como objetivo.
            let (ev, d) = crate::events::new_trusted_event(cx, rt, "Event", "load", false, false)?;
            crate::events::set_event_target(cx, rt, ev, dv);
            crate::events::dispatch(cx, rt, crate::events::Tgt::Window, g, ev, d)?;
            crate::extras::on_load(cx, rt)?;
            let (ev, d) = crate::events::new_trusted_event(cx, rt, "PageTransitionEvent", "pageshow", false, false)?;
            crate::events::dispatch(cx, rt, crate::events::Tgt::Window, g, ev, d)?;
            Ok::<(), Value>(())
        });
        self.cx.page.borrow_mut().completely_loaded = true;
        // Las funciones compiladas por adelantado que la carga no uso ya no compensan su memoria.
        if let Some(rt) = self.rt.0.as_deref_mut() {
            rt.drop_precompiled();
        }
    }
    /// Scripts (bloqueantes, diferidos, asincronos o en orden) aun sin ejecutar.
    pub fn pending_scripts(&self) -> usize {
        self.cx.page.borrow().scripts.pending_count()
    }
    /// Elementos `<script type=module>` preparados hasta ahora, ejecutados o no.
    pub fn module_scripts(&self) -> Vec<NodeId> {
        self.cx.page.borrow().scripts.module_nodes.clone()
    }
    /// Atiende un `<link rel=modulepreload>` (o uno cuyos atributos cambiaron).
    pub fn preload_module(&mut self, link: NodeId) {
        self.run(move |cx, rt| {
            let _ = crate::modules::preload(cx, rt, link);
        });
    }
    /// Anade una politica CSP (por ejemplo, de un `<meta http-equiv>`).
    pub fn add_csp(&mut self, header: &str) {
        self.cx.page.borrow_mut().scripts.policies.extend(crate::csp::Policy::parse_list(header));
    }
    /// Politica `Content-Security-Policy-Report-Only` del documento: avisa y no bloquea.
    pub fn add_csp_report_only(&mut self, header: &str) {
        self.cx.page.borrow_mut().scripts.policies.extend(crate::csp::Policy::parse_report_only_list(header));
    }
    /// Aviso de algo que el integrador nego (o, con `report_only`, negaria) por la CSP: consola
    /// y `securitypolicyviolation`. `original`: el texto de la politica.
    pub fn report_csp(&mut self, directive: &str, blocked: &str, original: &str, report_only: bool) {
        crate::csp::report_raw(&self.cx, directive.to_string(), blocked.to_string(), original.to_string(), report_only);
    }

    // ---- red ----

    /// El integrador no siguio una redireccion de la peticion `id` porque la CSP (`connect-src`)
    /// niega su destino; `blocked` es su origen. Despues llega su [`Window::fetch_finished`].
    pub fn fetch_blocked(&mut self, id: crate::RequestId, blocked: &str) {
        let blocked = blocked.to_string();
        self.run(move |cx, rt| {
            let _ = rsm_webapi_net::on_blocked(cx, rt, id, &blocked);
        });
    }

    /// Cabecera de una respuesta pedida con [`Host::fetch`].
    pub fn fetch_response(&mut self, id: crate::RequestId, head: &crate::ResponseHead) {
        if crate::worker::route_head(&self.cx, id, head) {
            return;
        }
        let ct = head.headers.iter().find(|h| h.0.eq_ignore_ascii_case("content-type")).map(|h| h.1.clone());
        let final_url = head.redirected.then_some(head.url.as_str()).filter(|u| !u.is_empty());
        // Un script que pidio por esta la ventana en blanco de un marco.
        if let Some(c) = crate::blank::forwarded(&self.cx, id, false) {
            crate::scripts::fetch_head(&c.cx, id, head.status, ct.as_deref(), final_url);
            return;
        }
        if crate::scripts::fetch_head(&self.cx, id, head.status, ct.as_deref(), final_url)
            || crate::modules::fetch_head(&self.cx, id, head)
            || rsm_webapi_media::texttracks::fetch_head(&self.cx, id, head)
        {
            return;
        }
        let head = head.clone();
        self.run(move |cx, rt| {
            let _ = rsm_webapi_perf::resource::status(cx, rt, id, head.status, head.response_type == "opaque");
            let _ = rsm_webapi_net::on_response(cx, rt, id, &head);
        });
    }
    /// Tiempos de Resource Timing de una respuesta (antes de su [`Window::fetch_response`]).
    pub fn resource_timing(&mut self, id: crate::RequestId, timing: &crate::ResourceTiming) {
        if crate::worker::route_timing(&self.cx, id, timing) {
            return;
        }
        let t = timing.clone();
        self.run(move |cx, rt| {
            let _ = rsm_webapi_perf::resource::timing(cx, rt, id, &t);
        });
    }
    /// Fin y tamanos del cuerpo del propio documento (Navigation Timing).
    pub fn navigation_body(&mut self, body: &crate::BodyTiming) {
        let b = body.clone();
        self.run(move |cx, rt| {
            let _ = rsm_webapi_perf::navigation::navigation_body(cx, rt, &b);
        });
    }
    /// Fin y tamanos del cuerpo (antes de su [`Window::fetch_finished`]).
    pub fn body_timing(&mut self, id: crate::RequestId, body: &crate::BodyTiming) {
        if crate::worker::route_body(&self.cx, id, body) {
            return;
        }
        let b = body.clone();
        self.run(move |cx, rt| {
            let _ = rsm_webapi_perf::resource::body(cx, rt, id, &b);
        });
    }
    /// Un recurso que pide el integrador por su cuenta (imagenes, hojas, fuentes) y que tendra
    /// su entrada de Resource Timing: `key` lo identifica en las llamadas siguientes y no debe
    /// coincidir con ninguna peticion de [`Host::fetch`].
    pub fn resource_started(&mut self, key: u64, url: &str, initiator: &'static str) {
        let url = url.to_string();
        self.run(move |cx, rt| {
            let _ = rsm_webapi_perf::resource::request(cx, rt, key, &url, initiator);
        });
    }
    /// Estado de la respuesta de un recurso de [`Window::resource_started`].
    pub fn resource_status(&mut self, key: u64, status: u16, opaque: bool) {
        self.run(move |cx, rt| {
            let _ = rsm_webapi_perf::resource::status(cx, rt, key, status, opaque);
        });
    }
    /// Fin de un recurso de [`Window::resource_started`]: crea su entrada.
    pub fn resource_finished(&mut self, key: u64, ok: bool) {
        self.run(move |cx, rt| {
            let _ = rsm_webapi_perf::resource::finished(cx, rt, key, ok);
        });
    }
    /// Bytes enviados del cuerpo de una peticion pedida con `progress`.
    pub fn upload_sent(&mut self, id: crate::RequestId, sent: u64) {
        if crate::worker::route_upload(&self.cx, id, sent) {
            return;
        }
        self.run(move |cx, rt| {
            let _ = rsm_webapi_net::on_upload(cx, rt, id, sent);
        });
    }
    /// Datos del cuerpo de una respuesta.
    pub fn fetch_data(&mut self, id: crate::RequestId, data: &[u8]) {
        if crate::worker::route_data(&self.cx, id, data) {
            return;
        }
        if let Some(c) = crate::blank::forwarded(&self.cx, id, false) {
            crate::scripts::fetch_data(&c.cx, id, data);
            return;
        }
        if crate::scripts::fetch_data(&self.cx, id, data)
            || crate::modules::fetch_data(&self.cx, id, data)
            || rsm_webapi_media::texttracks::fetch_data(&self.cx, id, data)
        {
            return;
        }
        let data = data.to_vec();
        self.run(move |cx, rt| {
            let _ = rsm_webapi_net::on_data(cx, rt, id, &data);
        });
    }
    /// Fin de una respuesta (`ok` falso: error de red, abortada o bloqueada).
    pub fn fetch_finished(&mut self, id: crate::RequestId, ok: bool) {
        if crate::worker::route_done(&self.cx, id, ok) {
            return;
        }
        if let Some(c) = crate::blank::forwarded(&self.cx, id, true) {
            // Si el marco ya no esta, lo que pidio no corre.
            if !crate::blank::is_retired(&c.cx) {
                self.run(move |_, rt| {
                    crate::blank::in_realm(rt, c.realm, |rt| {
                        let _ = crate::scripts::fetch_done(&c.cx, rt, id, ok).and_then(|_| rsm_webapi_frames::written::resume(&c.cx, rt));
                    });
                });
            }
            return;
        }
        self.run(move |cx, rt| {
            // La entrada de Resource Timing existe antes de que los scripts sepan del fin.
            let _ = rsm_webapi_perf::resource::finished(cx, rt, id, ok);
            let script = crate::scripts::fetch_done(cx, rt, id, ok);
            if matches!(script, Ok(true)) {
                let _ = rsm_webapi_frames::written::resume(cx, rt);
            }
            if !script.unwrap_or(true)
                && !crate::modules::fetch_done(cx, rt, id, ok).unwrap_or(true)
                && !rsm_webapi_media::texttracks::fetch_done(cx, rt, id, ok).unwrap_or(true)
            {
                let _ = rsm_webapi_net::on_finished(cx, rt, id, ok);
            }
        });
    }
    /// Novedad de una conexion abierta con [`Host::ws_open`].
    pub fn ws_notice(&mut self, id: crate::WsId, notice: crate::WsNotice) {
        if crate::worker::route_ws(&self.cx, id, &notice) {
            return;
        }
        self.run(move |cx, rt| {
            let _ = rsm_webapi_ws::on_notice(cx, rt, id, notice);
        });
    }
    /// Da por fallidas todas las peticiones de scripts pendientes (sin red).
    pub fn fail_pending_fetches(&mut self) {
        let mut ids: Vec<crate::RequestId> = self.cx.page.borrow().scripts.fetches.keys().copied().collect();
        ids.extend(crate::modules::requests(&self.cx));
        for id in ids {
            self.fetch_finished(id, false);
        }
    }

    // ---- bucle de eventos ----

    /// Algun worker del documento (o de sus documentos en blanco) aun tiene trabajo.
    pub fn workers_busy(&self) -> bool {
        crate::worker::busy(&self.cx) || crate::blank::descendants(&self.cx).iter().any(|c| crate::worker::busy(&c.cx))
    }

    /// Proximo instante (reloj de [`Host::now`]) en el que hay trabajo: 0 si hay
    /// tareas ya listas, `None` si no hay nada pendiente.
    pub fn next_wakeup(&self) -> Option<f64> {
        if self.cx.dead.get() {
            return None;
        }
        // Sin el runtime (de un agente), el plazo de sus esperas es el visto al devolverlo.
        let waits = match self.rt.0.as_deref() {
            Some(rt) => rt.async_wait_timeout(),
            None => self.waits.map(|at| Duration::from_secs_f64(((at - self.cx.now()) / 1000.0).clamp(0.0, 1e9))),
        };
        if crate::worker::has_pending(&self.cx)
            || crate::canvas::has_fresh_frames(&self.cx)
            || crate::scripts::has_compiled(&self.cx)
            || crate::subtle::ready(&self.cx)
            || rsm_webapi_audio::ready(&self.cx)
            || crate::blank::descendants(&self.cx).iter().any(|c| rsm_webapi_audio::ready(&c.cx))
            || waits.is_some_and(|d| d.is_zero())
        {
            return Some(0.0);
        }
        // El plazo de un `Atomics.waitAsync`.
        let waits = waits.map(|d| self.cx.now() + d.as_secs_f64() * 1000.0);
        // Tambien lo de los documentos en blanco de sus marcos.
        let kids = crate::blank::descendants(&self.cx).into_iter().filter_map(|c| crate::eventloop::next_wakeup(&c.cx));
        crate::eventloop::next_wakeup(&self.cx).into_iter().chain(kids).chain(waits).reduce(f64::min)
    }
    /// Encola una tarea (lo que llega al hilo de un worker).
    pub(crate) fn queue_task(&mut self, f: Box<dyn FnOnce(&Cx, &mut Runtime) -> crate::cx::Res<()>>) {
        crate::eventloop::queue_task(&self.cx, f);
    }
    /// Ejecuta como mucho `max` tareas listas (cada una con su presupuesto de
    /// tiempo y su punto de control de microtareas). Devuelve cuantas corrio.
    pub fn run_tasks(&mut self, max: usize) -> usize {
        if self.cx.dead.get() || self.rt.0.is_none() {
            return 0;
        }
        // Lo que mandaron los workers (red, mensajes, errores) entra como tareas.
        let pumped =
            crate::worker::pump(&self.cx) | crate::canvas::has_fresh_frames(&self.cx) | crate::scripts::pump_compiled(&self.cx) | crate::subtle::pump(&self.cx);
        crate::canvas::poll_placeholders(&self.cx);
        // Los bloques que el hilo de audio dejo para un `ScriptProcessor`.
        if let Some(rt) = self.rt.0.as_deref_mut() {
            rsm_webapi_audio::pump(&self.cx, rt);
            for c in crate::blank::descendants(&self.cx) {
                rsm_webapi_audio::pump(&c.cx, rt);
            }
        }
        // Un script escrito grande llega compilado desde otro hilo.
        if pumped && crate::scripts::blocking_ready(&self.cx) {
            self.run(|cx, rt| {
                let _ = rsm_webapi_frames::written::resume(cx, rt);
            });
        }
        let mut n = 0;
        // Las esperas de `Atomics.waitAsync` contestadas o vencidas son una tarea.
        if max > 0 && self.rt.async_wait_timeout().is_some_and(|d| d.is_zero()) {
            self.run(|_, rt| {
                rt.settle_async_waits();
            });
            n += 1;
        }
        while n < max {
            let now = self.cx.now();
            // Esta ventana y los documentos en blanco de sus marcos comparten bucle: la tarea
            // que lleve mas tiempo lista, sea de quien sea.
            let kids = crate::blank::descendants(&self.cx);
            let mine = crate::eventloop::next_turn(&self.cx, now).map(|t| (t, None));
            let theirs = kids.iter().enumerate().filter_map(|(i, c)| crate::eventloop::next_turn(&c.cx, now).map(|t| (t, Some(i))));
            let Some((_, at)) = mine.into_iter().chain(theirs).min() else { break };
            match at.map(|i| kids[i].clone()) {
                None => {
                    let Some(task) = crate::eventloop::take_task(&self.cx, now) else { break };
                    self.run(move |cx, rt| {
                        let _ = task(cx, rt);
                    });
                }
                Some(c) => {
                    let Some(task) = crate::eventloop::take_task(&c.cx, now) else { break };
                    self.run(move |_, rt| {
                        crate::blank::in_realm(rt, c.realm, |rt| {
                            let _ = task(&c.cx, rt);
                        });
                    });
                }
            }
            n += 1;
        }
        if n == 0 && pumped { 1 } else { n }
    }
    /// Reloj del `Host`, en milisegundos.
    pub(crate) fn now_ms(&self) -> f64 {
        self.cx.now()
    }
    /// Adelanta el reloj de la activacion transitoria: el ultimo gesto paso hace `ago` mas (pruebas
    /// de su caducidad sin esperar).
    #[doc(hidden)]
    pub fn age_user_activation(&mut self, ago: std::time::Duration) {
        let mut pg = self.cx.page.borrow_mut();
        pg.last_activation = pg.last_activation.and_then(|t| t.checked_sub(ago));
    }
    /// Cambios de hora de la zona del usuario (como [`Runtime::set_timezone`]), tambien para
    /// los workers que cree la pagina.
    pub fn set_timezone(&mut self, changes: &[(i64, i32)]) {
        if let Some(rt) = self.rt.0.as_deref_mut() {
            rt.set_timezone(changes);
        }
        *self.cx.wk.time_zone.borrow_mut() = changes.to_vec();
    }
    /// Hay callbacks de `requestAnimationFrame` pendientes.
    pub fn wants_animation_frame(&self) -> bool {
        let p = self.cx.page.borrow();
        !p.ev.frames.is_empty() || p.fullscreen.has_events()
    }
    /// Antes de entregar eventos de transiciones y animaciones CSS: las que la pagina tiene en
    /// la mano se ponen al dia, y se cumplen sus promesas.
    pub fn update_css_animations(&mut self) {
        if self.cx.page.borrow().ev.css_anim_hook.is_none() {
            return;
        }
        self.run(|cx, rt| {
            let hook = cx.page.borrow().ev.css_anim_hook.as_ref().map(|h| h.get(rt));
            if let Some(h) = hook {
                let g = rt.global_object();
                let _ = cx.invoke(rt, h, g, &[]);
            }
        });
    }
    /// Paso "update the rendering": callbacks de `requestAnimationFrame` con la
    /// marca de tiempo del fotograma.
    pub fn run_animation_frame(&mut self, now: f64) {
        self.run(move |cx, rt| {
            let _ = crate::eventloop::run_frames(cx, rt, now);
        });
    }
    /// Cambio [`crate::Host::gl_layers`], o el anfitrion no pudo poner la capa de los `<canvas>`
    /// `refused`: los lienzos WebGL que la dejan vuelven a entregar su imagen en el acto.
    pub fn gl_layers_changed(&mut self, refused: &[NodeId]) {
        if let Some(rt) = self.rt.0.as_deref_mut() {
            crate::webgl::refuse_layers(&self.cx, rt, refused);
        }
    }
    /// El proceso de GPU acaba de arrancar: se presentan los lienzos WebGL que quedaron pendientes.
    pub fn present_webgl(&mut self) {
        if let Some(rt) = self.rt.0.as_deref_mut() {
            crate::webgl::flush(&self.cx, rt);
        }
    }
    /// Hay callbacks de `requestIdleCallback` pendientes.
    pub fn wants_idle(&self) -> bool {
        !self.cx.page.borrow().ev.idle.is_empty()
    }
    /// Oyentes que pueden cancelar la rueda: los elementos que los tienen, y `None` si hay uno
    /// de la ventana, el documento, `<html>` o `<body>`, que mandan en todo el viewport.
    pub fn wheel_blockers(&self) -> Vec<Option<NodeId>> {
        let s = self.cx.s.borrow();
        let blocks = |l: &crate::cx::Listener| !l.passive && matches!(&*l.ty, "wheel" | "mousewheel");
        let keys = s.listeners.iter().filter(|(_, v)| v.iter().any(blocks)).map(|(k, _)| *k);
        let found: Vec<Option<Option<NodeId>>> =
            keys.map(|k| if k == 0 { Some(None) } else { s.wraps.get(crate::cx::unpack(k).2 as usize).filter(|w| w.data == k)?.node.map(Some) }).collect();
        drop(s);
        let d = self.cx.doc();
        let whole = [Some(d.root()), d.document_element(), crate::document::body_of(&d, d.root())];
        let mut nodes: Vec<Option<NodeId>> = found.into_iter().flatten().map(|n| n.filter(|n| !whole.contains(&Some(*n)))).collect();
        nodes.sort_unstable();
        nodes.dedup();
        nodes
    }
    /// Hay algun oyente de uno de esos eventos.
    pub fn listens_to(&self, types: &[&str]) -> bool {
        self.cx.s.borrow().listeners.values().flatten().any(|l| types.contains(&&*l.ty))
    }
    /// Hay objetivos nuevos de observadores de tamano o interseccion sin su primer aviso.
    pub fn has_new_observations(&self) -> bool {
        self.cx.page.borrow().ev.observing
    }
    /// Callbacks de `requestIdleCallback` hasta `deadline` (reloj del `Host`).
    pub fn run_idle_callbacks(&mut self, deadline: f64) {
        self.run(move |cx, rt| {
            let _ = crate::eventloop::run_idle(cx, rt, deadline);
        });
    }
    /// Si el documento esta a la vista: solo entonces sus workers afinan sus esperas.
    pub fn set_on_screen(&self, on_screen: bool) {
        self.cx.wk.on_screen.store(on_screen, std::sync::atomic::Ordering::Relaxed);
    }
    /// Cambio de visibilidad: `visibilitychange` y estrangulado de temporizadores.
    pub fn set_hidden(&mut self, hidden: bool) {
        if self.cx.page.borrow().hidden == hidden {
            return;
        }
        self.cx.page.borrow_mut().hidden = hidden;
        self.run(|cx, rt| {
            let _ = rsm_webapi_perf::timeline::visibility_changed(cx, rt);
            let root = cx.doc().root();
            let _ = crate::events::fire(cx, rt, crate::events::Tgt::Node(root), "visibilitychange", true, false, true);
        });
    }
    /// `beforeunload`: devuelve verdadero si la pagina pide confirmar la salida.
    pub fn before_unload(&mut self) -> bool {
        self.cx.page.borrow_mut().leaving = Some("beforeunload");
        let wants = self
            .run(|cx, rt| {
                let g = rt.global_object();
                let (ev, d) = crate::events::new_trusted_event(cx, rt, "BeforeUnloadEvent", "beforeunload", false, true).ok()?;
                let ok = crate::events::dispatch(cx, rt, crate::events::Tgt::Window, g, ev, d).ok()?;
                let rv = crate::events::with_event(cx, d, |e| e.str("returnValue")).flatten();
                Some(!ok || rv.is_some_and(|s| !s.is_empty()))
            })
            .flatten()
            .unwrap_or(false);
        self.cx.page.borrow_mut().leaving = None;
        wants
    }
    /// `beforeunload` antes de que el navegador deje el documento, con `budget` para sus oyentes
    /// (despues las tareas vuelven a su plazo). Verdadero si piden confirmar la salida; si se
    /// agota el plazo, no.
    pub fn before_unload_within(&mut self, budget: Duration) -> bool {
        self.set_budget(budget);
        let wants = self.before_unload();
        self.set_budget(self.task_limit);
        wants
    }
    fn set_budget(&mut self, budget: Duration) {
        self.budget = budget;
        if let Some(rt) = self.rt.0.as_deref_mut() {
            rt.set_time_budget(Some(budget));
        }
    }
    /// Tiene oyentes de `beforeunload` (tambien `onbeforeunload`).
    pub fn has_before_unload_listeners(&self) -> bool {
        self.cx.s.borrow().listeners.get(&0).is_some_and(|v| v.iter().any(|l| &*l.ty == "beforeunload"))
    }
    /// `pagehide` (al guardarla en la cache de ida y vuelta, con `persisted`) o `pageshow` (al
    /// sacarla de ella).
    pub fn page_transition(&mut self, show: bool, persisted: bool) {
        self.cx.page.borrow_mut().leaving = (!show).then_some("pagehide");
        self.run(move |cx, rt| {
            let g = rt.global_object();
            let ty = if show { "pageshow" } else { "pagehide" };
            if let Ok((ev, d)) = crate::events::new_trusted_event(cx, rt, "PageTransitionEvent", ty, false, false) {
                crate::events::with_event(cx, d, |e| {
                    e.set_num("persisted", if persisted { 1.0 } else { 0.0 });
                });
                let _ = crate::events::dispatch(cx, rt, crate::events::Tgt::Window, g, ev, d);
            }
        });
        self.cx.page.borrow_mut().leaving = None;
    }
    /// La pagina no puede entrar en la cache de ida y vuelta: escucha `unload` (como Chrome) o
    /// tiene workers vivos.
    pub fn blocks_back_forward_cache(&self) -> bool {
        let unload = self.cx.s.borrow().listeners.get(&0).is_some_and(|v| v.iter().any(|l| &*l.ty == "unload"));
        let areas = rsm_webapi_cache::busy(&self.cx)
            || rsm_webapi_coord::busy(&self.cx)
            || rsm_webapi_audio::running(&self.cx)
            || rsm_webapi_credentials::busy(&self.cx)
            || rsm_webapi_devices::busy(&self.cx);
        // Con el runtime compartido, el documento no se puede congelar aparte.
        let shared_worker = crate::worker::shared_connected(&self.cx);
        unload || self.is_shared() || self.worker_threads() > 0 || self.cx.idb.busy.get() || shared_worker || areas
    }
    /// Antes de descartar la pagina, como Chrome: `pagehide` (sin `persisted`), `visibilitychange`
    /// a `hidden` si se veia y `unload`, en una sola tarea con `budget` en total. Despues el
    /// documento ya no ejecuta nada mas, asi que el presupuesto no se restaura.
    /// Sin `pagehide` si ya lo recibio al intentar guardarla en la cache de ida y vuelta.
    pub fn unload(&mut self, budget: Duration, pagehide: bool) {
        self.set_budget(budget);
        self.cx.page.borrow_mut().leaving = Some("unload");
        self.run(move |cx, rt| {
            let g = rt.global_object();
            if pagehide && let Ok((ev, d)) = crate::events::new_trusted_event(cx, rt, "PageTransitionEvent", "pagehide", false, false) {
                crate::events::with_event(cx, d, |e| {
                    e.set_num("persisted", 0.0);
                });
                let _ = crate::events::dispatch(cx, rt, crate::events::Tgt::Window, g, ev, d);
            }
            // Si un oyente agoto el plazo, el documento ya no ejecuta nada mas.
            if !std::mem::replace(&mut cx.page.borrow_mut().hidden, true) && !cx.terminated.get() {
                let root = cx.doc().root();
                let _ = crate::events::fire(cx, rt, crate::events::Tgt::Node(root), "visibilitychange", true, false, true);
            }
            if !cx.terminated.get() {
                let _ = crate::events::fire(cx, rt, crate::events::Tgt::Window, "unload", false, false, true);
            }
        });
    }
    /// `navigate` de un recorrido del historial a la entrada `index` de este documento, antes de
    /// hacerlo. Con `list`, lo que el navegador dice de las entradas tras el recorrido.
    pub fn history_traverse_announce(&mut self, url: &str, index: u32, list: Option<&HistoryList>, user: bool, cancelable: bool) -> Outcome {
        let (url, list) = (url.to_string(), list.cloned());
        self.run(move |cx, rt| history::traverse_announce(cx, rt, &url, index, list.as_ref(), user, cancelable))
            .and_then(Result::ok)
            .unwrap_or(Outcome::Proceed)
    }
    /// El usuario deja el documento desde la interfaz hacia la entrada `key` (ver
    /// [`history::leaving`]).
    pub fn history_leaving(&mut self, key: &str) {
        let key = key.to_string();
        self.run(move |cx, rt| {
            let _ = history::leaving(cx, rt, &key);
        });
    }
    /// El usuario detuvo la carga: la navegacion interceptada se abandona.
    /// El boton de parar: lo que `window.stop()` hace en el acto.
    pub fn stop_document(&mut self) {
        self.run(|cx, rt| {
            let _ = history::stopped(cx, rt).and_then(|_| stop_parsing(cx, rt));
        });
    }
    /// Se abandonan cargas del documento: queda completo, sin `load`.
    pub fn stop_loads(&mut self) {
        self.cx.page.borrow_mut().completely_loaded = true;
        if self.cx.page.borrow().ready_state != "complete" {
            self.set_ready_state("complete", Vec::new());
        }
    }
    /// La peticion `id` se abandona por `window.stop()` o el boton de parar.
    pub fn fetch_stopped(&mut self, id: crate::RequestId) {
        if self.run(move |cx, rt| matches!(rsm_webapi_net::on_stopped(cx, rt, id), Ok(true))) != Some(true) {
            self.fetch_finished(id, false);
        }
    }
    /// El historial volvio a la entrada `index` de este documento (0, la que lo cargo), con `url`.
    pub fn history_traversed(&mut self, url: &str, index: u32, list: Option<HistoryList>) {
        let url = url.to_string();
        self.run(move |cx, rt| {
            let _ = history::traversed(cx, rt, &url, index, list);
        });
    }
    /// El navegador cambio el historial sin recorrerlo (vuelta de la cache de ida y vuelta).
    pub fn history_listed(&mut self, list: HistoryList) {
        self.run(move |cx, _| {
            history::ensure(cx);
            cx.page.borrow_mut().history.load(list);
        });
    }
    /// Un enlace del documento lleva a un fragmento suyo: navega como `location.href = url`.
    pub fn fragment_navigated(&mut self, url: &str, link: NodeId) {
        let Ok(u) = Url::parse(url) else { return };
        self.run(move |cx, rt| {
            let _ = rsm_webapi_navigation::document::fragment(cx, rt, u, false, true, Some(link));
        });
    }
    /// El usuario envia un formulario desde un campo (Intro): como al pulsar su boton, con
    /// `submit`, `formdata` y lo que los scripts hayan puesto.
    pub fn submit_implicitly(&mut self, form: NodeId, submitter: Option<NodeId>) {
        self.run(move |cx, rt| {
            let _ = rsm_webapi_core::forms::implicit_submission(cx, rt, form, submitter);
        });
    }
    /// El usuario sigue un enlace o envia un formulario a otro documento en esta ventana.
    /// Falso: la pagina lo cancelo o lo intercepto y no hay nada que cargar.
    pub fn navigating(&mut self, url: &str, source: NodeId, post: Option<Option<NodeId>>) -> bool {
        let Ok(u) = Url::parse(url) else { return true };
        self.run(move |cx, rt| rsm_webapi_navigation::document::user_navigation(cx, rt, u, source, post)).and_then(Result::ok).unwrap_or(true)
    }
    /// Cambio el viewport o las preferencias: reevalua `matchMedia`.
    pub fn media_changed(&mut self) {
        self.run(|cx, rt| {
            let _ = crate::window_api::evaluate_media(cx, rt);
        });
    }
    /// Despacha `resize` en la ventana.
    pub fn resized(&mut self) {
        self.run(|cx, rt| {
            let _ = crate::events::fire(cx, rt, crate::events::Tgt::Window, "resize", false, false, true);
            let _ = crate::extras::on_resize(cx, rt);
            let _ = crate::window_api::evaluate_media(cx, rt);
        });
    }
    /// Lo que piden los documentos en blanco de los marcos (ver [`Host::blank_changed`]).
    pub fn blank_loads(&mut self) -> Vec<BlankLoad> {
        self.run(rsm_webapi_frames::loads::take).unwrap_or_default()
    }
    /// Se va a pintar la pagina: los documentos en blanco de sus marcos ponen al dia sus vistas.
    pub fn prepare_blank_frames(&mut self) {
        self.run(|cx, _| rsm_webapi_frames::blank::prepare_paint(cx));
    }
    /// Termino la peticion `id` de un documento en blanco; `natural`: el tamano de la imagen.
    pub fn blank_done(&mut self, id: u32, ok: bool, natural: Option<(u32, u32)>) {
        self.run(move |cx, rt| rsm_webapi_frames::loads::done(cx, rt, id, ok, natural));
    }
    /// Un elemento termino de cargar su recurso (`img`, `link`, `style`, `iframe`...):
    /// dispara `load` o `error` y resuelve `img.decode()`.
    pub fn element_loaded(&mut self, node: NodeId, ok: bool) {
        // Un marco que ya cargo una vez no vuelve a mostrar su documento inicial.
        let again = self.cx.doc().element(node).is_some_and(rsm_webapi_core::frames::hosts_frame) && !self.cx.page.borrow_mut().frame.loaded.insert(node);
        self.run(move |cx, rt| {
            rsm_webapi_frames::blank::loaded(cx, rt, node, again);
            crate::eventloop::settle_decodes(cx, rt, node, ok);
            if ok
                && let Ok(element) = cx.wrap(rt, node)
                && element.is_object()
            {
                rsm_webapi_perf::kinds::loaded(cx, rt, element);
            }
            let _ = crate::events::fire(cx, rt, crate::events::Tgt::Node(node), if ok { "load" } else { "error" }, false, false, true);
            // Un oyente pudo poner otra imagen, que aun esta en camino.
            if cx.with_host(|h, d| h.image_state(d, node)).complete {
                cx.page.borrow_mut().ev.held_images.remove(&node);
            }
        });
    }
    /// Los marcos de las ventanas ajenas que la pagina puede tocar, segun el navegador.
    pub fn set_frame_tree(&mut self, tree: crate::FrameTree) {
        self.cx.page.borrow_mut().frame.tree = Some(tree);
    }
    /// El navegador avisa de que las cookies de este documento pudieron cambiar (una vez por
    /// lectura, ver `document.cookie`): aqui lo atiende quien las escucha. `true` si dejo algo por
    /// hacer.
    pub fn cookies_changed(&mut self) -> bool {
        false
    }
    /// Otro documento cambio un area que este comparte (`session`: `sessionStorage`).
    pub fn storage_changed(&mut self, session: bool, key: Option<String>, old: Option<String>, new: Option<String>, url: String) {
        rsm_webapi_core::data::storage_changed(&self.cx, session, key, old, new, url);
    }
    /// Lo que el navegador dice de esta ventana y de las que conoce.
    pub fn window_state(&mut self, state: crate::WindowState) {
        rsm_webapi_frames::windows::state(&self.cx, state);
    }
    /// Mensaje de otra ventana (`postMessage`). `origin` es el del remitente segun el
    /// navegador y `data`, lo que serializo [`Host::post_message`] en su ventana.
    /// `ports`, los puertos que lleva, con los identificadores que valen aqui.
    pub fn message_from(&mut self, source: crate::WindowRef, origin: &str, data: &[u8], ports: &[(u64, u64)]) {
        let (origin, items) = (origin.to_string(), crate::worker::import(&self.cx, data, ports));
        self.run(move |cx, rt| {
            let _ = rsm_webapi_frames::frames::receive(cx, rt, source, &origin, items);
        });
    }
    /// Respuestas de IndexedDB del navegador (ver [`Host::idb_send`]): `ctx` 0 es esta ventana;
    /// otro, el worker con ese numero.
    pub fn idb_message(&mut self, ctx: u32, data: &[u8]) {
        if ctx == 0 {
            crate::idb::receive(&self.cx, data);
        } else {
            crate::worker::idb_to_worker(&self.cx, ctx, data);
        }
    }
    /// Respuestas de Cache Storage del navegador (ver [`Host::cache_send`]): `ctx` 0 es esta
    /// ventana; otro, el worker con ese numero (la ventana descuenta lo que le reenvio).
    pub fn cache_message(&mut self, ctx: u32, data: &[u8]) {
        if ctx == 0 {
            rsm_webapi_cache::receive(&self.cx, data);
        } else {
            rsm_webapi_cache::relay_down(&self.cx, ctx, data);
            crate::worker::cache_to_worker(&self.cx, ctx, data);
        }
    }
    /// Corriente de los service workers del navegador (ver [`Host::sw_send`]): `ctx` 0 es esta
    /// ventana; otro, el hilo de su service worker.
    pub fn sw_message(&mut self, ctx: u32, data: &[u8]) {
        if ctx == 0 {
            let data = data.to_vec();
            self.run(move |cx, rt| {
                let _ = rsm_webapi_sw::receive(cx, rt, &data);
            });
        } else {
            crate::worker::sw_to_worker(&self.cx, ctx, data);
        }
    }
    /// El mensaje de service worker que viene detras, para el contexto `ctx`, trae estos puertos.
    pub fn sw_ports_arrive(&mut self, ctx: u32, ports: &[(u64, u64)]) {
        crate::worker::sw_ports_arrive(&self.cx, ctx, ports);
    }
    /// La pagina oculta de un service worker arranca su hilo con el script `url`; `start` es el
    /// primer mensaje que le manda el navegador.
    pub fn start_service_worker(&mut self, url: &str, module: bool, start: Vec<u8>) {
        let url = url.to_string();
        self.run(move |cx, rt| crate::worker::start_service_worker(cx, rt, &url, module, start));
    }
    /// La pagina oculta de un `SharedWorker` arranca su hilo. Si no puede, lo dice por
    /// [`Host::shared_worker_closed`].
    pub fn start_shared_worker(&mut self, url: &str, name: &str, module: bool, credentials: &str, source: Option<Vec<u8>>) {
        let (url, name, credentials) = (url.to_string(), name.to_string(), credentials.to_string());
        self.run(move |cx, rt| {
            if !crate::worker::start_shared_worker(cx, rt, &url, &name, module, &credentials, source) {
                cx.host().shared_worker_closed(true);
            }
        });
    }
    /// Otro documento se conecta al `SharedWorker` de esta pagina oculta.
    pub fn shared_worker_connect(&mut self, port: u64, peer: u64) {
        crate::worker::shared_connect(&self.cx, port, peer);
    }
    /// El navegador no pudo conectar el `SharedWorker` `id` de este documento, o su script fallo.
    pub fn shared_worker_error(&mut self, id: u32, message: &str) {
        let message = message.to_string();
        self.run(move |cx, _| crate::worker::shared_worker_error(cx, id, &message));
    }
    /// Novedad de `BroadcastChannel` o Web Locks del navegador (ver [`Host::coord_send`]): `ctx`
    /// 0 es esta ventana; otro, el worker con ese numero.
    pub fn coord_event(&mut self, ctx: u32, ev: crate::host::CoordEvent) {
        if ctx == 0 {
            rsm_webapi_coord::receive(&self.cx, ev);
        } else {
            crate::worker::coord_to_worker(&self.cx, ctx, ev);
        }
    }
    /// Respuesta o novedad de un dispositivo del equipo (ver [`Host::device_send`]).
    pub fn device_event(&mut self, ev: crate::devices::DeviceEvent) {
        rsm_webapi_devices::receive(&self.cx, ev);
    }
    /// Respuesta a una peticion de claves de acceso (ver [`Host::credentials_send`]).
    pub fn credentials_event(&mut self, ev: crate::credentials::CredentialsEvent) {
        rsm_webapi_credentials::receive(&self.cx, ev);
    }
    /// Lista de dispositivos pedida, o `devicechange` (ver [`Host::capture_send`]).
    pub fn capture_event(&mut self, ev: crate::capture::CaptureEvent) {
        rsm_webapi_capture::receive(&self.cx, ev);
    }
    /// Cambio lo decidido sobre los permisos ([`Host::permission_state`]): `change` en los
    /// `PermissionStatus` cuyo estado cambie.
    pub fn permissions_changed(&mut self) {
        crate::permissions::changed(&self.cx);
    }
    /// Mensaje de otra ventana para un puerto que esta aqui (ver [`Host::port_message`]).
    pub fn port_message(&mut self, port: u64, data: &[u8], ports: &[(u64, u64)]) {
        crate::worker::port_from_window(&self.cx, port, data, ports);
    }
    /// Un `<img>` no tiene nada que cargar por ahora: ya no hace falta mantenerlo vivo.
    pub fn image_idle(&mut self, node: NodeId) {
        self.cx.page.borrow_mut().ev.held_images.remove(&node);
    }

    /// Evento o resultado de `play()` de un elemento multimedia: se encola como tarea.
    /// Adjunta a `node` el `MediaSource` de la URL `blob:` que eligio. `false` si no es la
    /// de ningun `MediaSource` disponible (entonces se trata como cualquier otra URL).
    pub fn media_source_attach(&mut self, url: &str, node: NodeId) -> bool {
        let url = url.to_string();
        self.run(move |cx, rt| crate::mse::attach(cx, rt, &url, node)).unwrap_or(false)
    }

    /// El motor lleva el elemento `node`, con un `MediaStream` en `srcObject`: le da voz. `false`
    /// si no se pudo (al abrir) o el flujo ya no tiene pistas vivas (`Active`).
    pub fn media_stream(&mut self, node: NodeId, op: crate::host::StreamPlayback) -> bool {
        self.run(move |cx, rt| rsm_webapi_media::stream::control(cx, rt, node, op)).unwrap_or(false)
    }

    /// Adjunta a `node` el `MediaSource` de worker de su `srcObject` (el `MediaSourceHandle` con
    /// ese numero). `false` si ya se uso o su worker no esta.
    pub fn media_object_attach(&mut self, object: u64, node: NodeId) -> bool {
        self.run(move |cx, rt| rsm_webapi_media::remote::attach(cx, rt, object, node)).unwrap_or(false)
    }

    /// `node` deja de usar su `MediaSource`, si tenia.
    pub fn media_source_detach(&mut self, node: NodeId) {
        self.run(move |cx, rt| {
            crate::mse::detach(cx, rt, node);
            rsm_webapi_media::remote::detach(cx, rt, node);
        });
    }

    /// En un worker: lo que dice la ventana sobre el `MediaSource` de un handle.
    pub(crate) fn media_down(&mut self, m: crate::worker::MediaDown) {
        self.queue_task(Box::new(move |cx, rt| rsm_webapi_media::remote::down(cx, rt, m)));
    }

    /// El navegador respondio a `document.requestStorageAccess()` (la peticion `id` que paso
    /// por [`crate::Host::request_storage_access`]).
    pub fn storage_access_reply(&mut self, id: u32, granted: bool) {
        self.run(move |cx, _| crate::document::storage_access_reply(cx, id, granted));
    }

    /// El navegador respondio a un permiso que pidio la pagina (la peticion `id` que paso por
    /// [`crate::Host::request_permission`]); `None` si el usuario cerro la pregunta sin
    /// contestarla.
    pub fn permission_reply(&mut self, id: u32, granted: Option<bool>) {
        self.run(move |cx, _| crate::compat::permission_reply(cx, id, granted));
    }

    /// El navegador respondio a una peticion de pantalla completa (`id`, el que paso por
    /// [`crate::Host::fullscreen`]) o, con `id` cero, saco de ella al documento.
    pub fn fullscreen_reply(&mut self, id: u32, on: bool) {
        self.run(move |cx, rt| {
            let _ = rsm_webapi_fullscreen::reply(cx, rt, id, on);
        });
    }

    /// Lo elegido en el selector que pidio [`crate::Host::file_choose`] con `request`, por lotes
    /// (`more`: vienen mas); `None` si se cerro sin elegir.
    pub fn files_chosen(&mut self, request: u32, files: Option<Vec<rsm_webapi_host::files::ChosenFile>>, more: bool) {
        self.run(move |cx, _| rsm_webapi_files::chosen(cx, request, files, more));
    }

    /// El trozo de archivo que pidio [`crate::Host::file_read`] con `request`; `None`: no se
    /// pudo leer.
    pub fn file_data(&mut self, request: u32, data: Option<Vec<u8>>) {
        self.run(move |cx, rt| {
            let _ = rsm_webapi_core::files::data(cx, rt, request, data);
        });
    }

    /// Respuesta del navegador a la peticion `id` de bloquear el puntero (`result` es el
    /// `PointerLockResult` del protocolo) o, con `id` cero, lo solto.
    pub fn pointer_lock_reply(&mut self, id: u32, result: u8) {
        self.run(move |cx, _| crate::pointerlock::reply(cx, id, result));
    }

    /// El elemento del marco `node` entra o sale de pantalla completa porque su documento lo
    /// pide, con el permiso del navegador.
    pub fn frame_fullscreen(&mut self, node: NodeId, on: bool) {
        self.run(move |cx, rt| {
            let _ = rsm_webapi_fullscreen::frame_element(cx, rt, node, on);
        });
    }

    /// El usuario pulso el boton de pantalla completa de los controles del video `node`.
    pub fn fullscreen_from_controls(&mut self, node: NodeId) {
        self.run(move |cx, rt| {
            let _ = rsm_webapi_fullscreen::from_controls(cx, rt, node);
        });
    }

    /// «Bucle» del menu contextual del medio `node`: pone o quita el atributo, a la vista de la
    /// pagina.
    pub fn media_toggle_loop(&mut self, node: NodeId) {
        self.run(move |cx, rt| {
            let looping = cx.doc().element(node).is_some_and(|e| e.attr("loop").is_some());
            if looping {
                let _ = rsm_webapi_core::domcore::remove_attribute(cx, rt, node, None, "loop");
            } else {
                let _ = rsm_webapi_core::domcore::set_attribute(cx, rt, node, None, None, "loop", "");
            }
        });
    }

    /// «Imagen en imagen» del menu contextual del video `node`.
    pub fn picture_in_picture_menu(&mut self, node: NodeId) {
        self.run(move |cx, _| rsm_webapi_media::pip::from_menu(cx, node));
    }

    /// Repasa las pistas de texto de `node` (posicion `time`, `None` sin datos; `playing`: se
    /// llego reproduciendo): sus eventos, sus archivos y lo que se ve.
    pub fn update_text_tracks(&mut self, node: NodeId, time: Option<f64>, playing: bool) -> crate::CueState {
        self.run(move |cx, rt| rsm_webapi_media::texttracks::update(cx, rt, node, time, playing).unwrap_or_default()).unwrap_or_default()
    }

    /// El usuario eligio en los controles de `node` una pista de subtitulos, o ninguna.
    pub fn choose_text_track(&mut self, node: NodeId, index: Option<usize>) {
        self.run(move |cx, rt| {
            let _ = rsm_webapi_media::texttracks::choose(cx, rt, node, index);
        });
    }

    /// Acaba de salir un fotograma de `node` para sus `requestVideoFrameCallback`.
    pub fn run_video_frame_callbacks(&mut self, node: NodeId, now: f64, frame: crate::VideoFrame) {
        self.run(move |cx, rt| {
            let _ = crate::media::run_video_callbacks(cx, rt, node, now, frame);
        });
    }

    /// El usuario pide `action` con una tecla multimedia o desde los controles del sistema
    /// (`seek_time`, los segundos de `seekto`). `false` si la pagina no la atiende.
    pub fn media_session_action(&mut self, action: &'static str, seek_time: Option<f64>) -> bool {
        self.run(move |cx, rt| rsm_webapi_media::session::run_action(cx, rt, action, seek_time)).unwrap_or(false)
    }

    /// Lo que `navigator.mediaSession` dice de lo que suena.
    pub fn media_session_info(&mut self) -> Option<crate::SessionInfo> {
        self.run(|cx, rt| rsm_webapi_media::session::info(cx, rt).ok().flatten()).flatten()
    }

    /// Lo que pasa con la ventana flotante del video `node`.
    pub fn picture_in_picture_notice(&mut self, node: NodeId, notice: crate::PipNotice) {
        self.run(move |cx, rt| {
            let _ = rsm_webapi_media::pip::notice(cx, rt, node, notice);
        });
    }

    pub fn media_notice(&mut self, node: NodeId, notice: crate::MediaNotice) {
        self.run(move |cx, rt| {
            if matches!(notice, crate::MediaNotice::Fire("timeupdate" | "seeking")) {
                rsm_webapi_media::remote::tick(cx, rt, node);
            }
            let _ = crate::media::notice(cx, rt, node, notice);
        });
    }

    /// Los elementos de medios con algo en marcha segun el motor (sonando, cargando, en la
    /// ventana flotante): se sujetan; los demas se sueltan.
    pub fn hold_media(&mut self, busy: &[NodeId]) {
        let cx = self.cx.clone();
        let Some(rt) = self.rt.0.as_deref_mut() else { return };
        {
            let mut p = cx.page.borrow_mut();
            // Con avisos en cola, a sus oyentes les falta correr: aun no se suelta nada.
            if p.media.undelivered == 0 {
                p.media.held.retain(|n, _| busy.contains(n));
            }
        }
        for &n in busy {
            let _ = rsm_webapi_core::areas::hold_media(&cx, rt, n);
        }
    }

    /// Tareas que hay que pasar para entregar los eventos de elementos de medios que ya estan en
    /// cola (0 si no hay).
    pub fn media_undelivered(&self) -> usize {
        let p = self.cx.page.borrow();
        if p.media.undelivered > 0 { p.ev.tasks.len() } else { 0 }
    }

    // ---- entrada del usuario ----

    /// Despacha un evento de confianza en `target` (la ventana con `None`).
    /// Devuelve falso si el script cancelo la accion por defecto. Un `click`
    /// ejecuta ademas la activacion (enlaces, envios, casillas, etiquetas...).
    pub fn dispatch_event(&mut self, target: Option<NodeId>, event: crate::TrustedEvent) -> bool {
        self.dispatch_queued(target, event, 0.0)
    }
    /// Antes de un evento de puntero del usuario (`event`): aplica la captura pedida con
    /// `setPointerCapture`, con sus avisos, y dice que elemento la tiene. Con `release` la suelta,
    /// como toca tras `pointerup`.
    pub fn pointer_capture(&mut self, event: crate::TrustedEvent, release: bool) -> Option<NodeId> {
        self.run_aimed(None, move |cx, rt| rsm_webapi_dom::pointer::process(cx, rt, &event, release).ok().flatten()).flatten()
    }
    /// Como [`Window::dispatch_event`], con los ms que el evento espero antes de llegar aqui
    /// (Event Timing los cuenta como retraso de entrada).
    pub fn dispatch_queued(&mut self, target: Option<NodeId>, event: crate::TrustedEvent, queued: f64) -> bool {
        // Event Timing solo en la ventana: sus entradas esperan a que se pinte, y eso solo se le dice
        // a ella.
        let timed = self.aim.is_none();
        self.run_aimed(true, move |cx, rt| {
            let timing = input_timing(&event).filter(|_| timed).and_then(|(ty, cancelable)| {
                let entry = rsm_webapi_perf::input::dispatching(cx, rt, ty, queued).ok()??;
                Some((entry, cancelable))
            });
            let handled = crate::input::dispatch_trusted(cx, rt, target, &event).unwrap_or(true);
            if let Some((entry, cancelable)) = timing {
                let t = target.and_then(|n| cx.wrap(rt, n).ok()).unwrap_or(Value::NULL);
                let _ = rsm_webapi_perf::input::dispatched(cx, rt, entry, t, cancelable);
            }
            handled
        })
        .unwrap_or(true)
    }
    /// Se pinto un refresco (o no hacia falta): los eventos que esperaban tienen ya su duracion.
    pub fn perf_presented(&mut self) {
        self.run(|cx, rt| {
            let _ = rsm_webapi_perf::input::presented(cx, rt);
        });
    }
    /// Un refresco pinto algo por primera vez (`any`), `contentful` si hay texto o imagen, y
    /// `content` es lo que no se habia pintado antes.
    pub fn perf_painted(&mut self, any: bool, contentful: bool, content: Vec<crate::PaintedContent>) {
        self.run(move |cx, rt| {
            let content: Vec<_> = content
                .into_iter()
                .filter_map(|c| {
                    let element = cx.wrap(rt, c.node).ok().filter(|v| v.is_object())?;
                    Some(rsm_webapi_perf::kinds::Content { element, rect: c.rect, size: c.size, identifier: c.identifier, image: c.image })
                })
                .collect();
            let _ = rsm_webapi_perf::kinds::painted(cx, rt, any, &content, contentful);
        });
    }
    /// Un refresco movio cajas que ya estaban, con puntuacion `value`.
    pub fn perf_layout_shift(&mut self, value: f64, moved: Vec<crate::ShiftedBox>) {
        self.run(move |cx, rt| {
            let moved: Vec<_> = moved
                .iter()
                .take(rsm_webapi_perf::kinds::MAX_SHIFT_SOURCES)
                .map(|m| {
                    let node = m.node.and_then(|n| cx.wrap(rt, n).ok()).unwrap_or(Value::NULL);
                    rsm_webapi_perf::kinds::Moved { node, previous: m.previous, current: m.current }
                })
                .collect();
            let _ = rsm_webapi_perf::kinds::layout_shift(cx, rt, value, &moved);
        });
    }
    /// Mueve el foco por una accion del usuario (con sus eventos).
    pub fn set_focus(&mut self, node: Option<NodeId>) {
        self.run(move |cx, rt| {
            let _ = crate::focus::set_focus(cx, rt, node, true);
        });
    }
    /// El elemento con foco cambia sin avisos: el foco paso a un marco (su elemento) o volvio de el.
    pub fn set_focus_silently(&mut self, node: Option<NodeId>) {
        self.run(move |cx, _| {
            cx.page.borrow_mut().focused = node;
            cx.with_host(|h, d| h.focus_changed(d, node));
        });
    }
    /// `focus` o `blur` de la ventana: el documento gana o pierde el foco.
    pub fn window_focus_event(&mut self, on: bool) {
        self.run(move |cx, rt| {
            let _ = crate::focus::window_focus_event(cx, rt, on);
        });
    }
    /// La ventana del sistema se va o vuelve estando el foco en este documento.
    pub fn window_switched(&mut self, on: bool) {
        self.run(move |cx, rt| {
            let _ = crate::focus::window_switched(cx, rt, on);
        });
    }
    /// Valor escrito por el usuario en un control. El integrador despacha
    /// despues `input` (y `change` al confirmar) con [`Window::dispatch_event`].
    pub fn set_control_value(&mut self, node: NodeId, value: &str) {
        let v = value.to_string();
        self.run(move |cx, rt| {
            let _ = crate::forms::set_value_from_user(cx, rt, node, &v);
        });
    }
    /// Devuelve a un control lo que el usuario dejo en el (vuelta atras o sesion restaurada),
    /// sin eventos.
    pub fn restore_control(&mut self, node: NodeId, value: Option<String>, checked: Option<bool>, selected: Option<Vec<NodeId>>) {
        self.run(move |cx, rt| {
            let _ = crate::forms::restore_state(cx, rt, node, value.as_deref(), checked, selected.as_deref());
        });
    }
    /// Valor, marca y opciones elegidas de un control (`input`, `textarea`, `select`) segun los
    /// scripts. Los cambios se avisan con [`Host::attribute_changed`] de nombre vacio.
    pub fn control_state(&self, node: NodeId) -> Option<ControlState> {
        crate::forms::control_state(&self.cx, node)
    }
    /// Contesta una peticion de `navigator.clipboard` (ver [`Host::clipboard_read`]).
    pub fn clipboard_reply(&mut self, id: u32, outcome: ClipboardOutcome) {
        self.run(move |cx, rt| {
            let _ = crate::clipboard::reply(cx, rt, id, outcome);
        });
    }
    /// Un `copy`, `cut` o `paste` del usuario en `target` (ver `clipboard::event`): si lo
    /// cancelaron y, al copiar o cortar, lo que pusieron en `clipboardData`.
    pub fn clipboard_event(&mut self, target: Option<NodeId>, kind: &str, data: &ClipboardData) -> (bool, ClipboardData) {
        let (kind, data) = (kind.to_string(), data.clone());
        self.run(move |cx, rt| crate::clipboard::event(cx, rt, target, &kind, &data).unwrap_or_default()).unwrap_or_default()
    }
    /// Elemento con el foco.
    pub fn focused(&self) -> Option<NodeId> {
        self.cx.page.borrow().focused
    }
    /// Seleccion actual: (anclaje, foco) como puntos frontera.
    pub fn selection(&mut self) -> Option<((NodeId, u32), (NodeId, u32))> {
        crate::range::selection_points(&self.cx)
    }
    /// Fija la seleccion por una accion del usuario.
    pub fn set_selection(&mut self, anchor: (NodeId, u32), focus: (NodeId, u32)) {
        self.run(move |cx, rt| {
            let _ = crate::range::set_selection_points(cx, rt, anchor, focus);
        });
    }
    /// Cursor o seleccion que el usuario dejo en un campo de texto, en unidades UTF-16.
    pub fn set_field_selection(&mut self, node: NodeId, start: u32, end: u32, backward: bool) {
        self.run(move |cx, rt| {
            let _ = crate::forms::set_selection_from_user(cx, rt, node, start, end, backward);
        });
    }
    /// El usuario pulso el `<summary>` que el navegador pone a un `<details>` sin el suyo.
    pub fn toggle_details(&mut self, details: NodeId) {
        self.run(move |cx, rt| {
            let _ = crate::forms::toggle_details(cx, rt, details);
        });
    }
    /// El usuario quito la seleccion.
    pub fn clear_selection(&mut self) {
        self.run(|cx, rt| {
            let _ = crate::range::clear_selection_points(cx, rt);
        });
    }
    /// El usuario escribe, borra, pega o deshace en el editable de la seleccion.
    pub fn user_edit(&mut self, edit: UserEdit) {
        let c = self.cx.clone();
        self.run(move |_, rt| {
            let _ = crate::editing::user(&c, rt, &edit);
        });
    }
    /// Composicion con IME en el editable: texto provisional o, con `done`, definitivo.
    pub fn compose(&mut self, text: &str, done: bool) {
        let (c, text) = (self.cx.clone(), text.to_string());
        self.run(move |_, rt| {
            let _ = crate::editing::compose(&c, rt, &text, done);
        });
    }

    // ---- observadores ----

    /// Paso de `ResizeObserver` en "update the rendering" (tras el layout).
    pub fn run_resize_observers(&mut self) {
        self.run(|cx, rt| {
            let _ = rsm_webapi_dom::observers::run_resize(cx, rt);
        });
    }
    /// Paso de `IntersectionObserver` en "update the rendering".
    pub fn run_intersection_observers(&mut self) {
        self.cx.page.borrow_mut().ev.observing = false;
        self.run(|cx, rt| {
            let _ = rsm_webapi_dom::observers::run_intersection(cx, rt);
        });
    }
    /// URL de datos creada con `URL.createObjectURL`: tipo y bytes.
    pub fn resolve_blob_url(&self, url: &str) -> Option<(String, std::sync::Arc<[u8]>)> {
        crate::data::resolve_blob_url(&self.cx, url)
    }
    // ---- memoria ----

    /// Recolecciones del heap JS hechas hasta ahora.
    pub fn gc_count(&self) -> u64 {
        self.rt.0.as_deref().map_or(self.seen.0, Runtime::gc_count)
    }
    /// Recoleccion completa del heap JS y liberacion de los nodos que ya no
    /// alcanza nadie.
    pub fn collect_garbage(&mut self) {
        if let Some(rt) = self.rt.0.as_deref_mut() {
            rt.collect_garbage();
            self.cx.collect(rt);
        }
    }
    /// Elementos alimentados ahora por el `MediaSource` de un worker.
    #[doc(hidden)] // para las pruebas
    pub fn media_handle_count(&self) -> usize {
        self.cx.page.borrow().media_handles.len()
    }
    /// Nodos vivos en la arena (incluidos los separados).
    pub fn node_count(&self) -> usize {
        self.cx.doc().len()
    }
    /// Envoltorios JS de nodos vivos.
    pub fn wrapper_count(&self) -> usize {
        self.cx.s.borrow().wraps.iter().filter(|w| w.node.is_some()).count()
    }
    /// Objetos del anfitrion con estado vivo (eventos, colecciones...).
    pub fn host_object_count(&self) -> usize {
        self.cx.s.borrow().objs.len()
    }
    /// Huecos de la tabla de esos objetos: su maximo hasta ahora, porque no encoge.
    pub fn host_object_slots(&self) -> usize {
        self.cx.s.borrow().objs.items.len()
    }
    /// Hilos de workers de esta pagina que aun no han terminado.
    pub fn worker_threads(&self) -> usize {
        crate::worker::live_threads(&self.cx)
    }
    /// Bytes estimados del heap JS.
    pub fn js_heap_bytes(&self) -> usize {
        // La de un agente se reparte entre sus documentos.
        self.rt.0.as_deref().map_or(self.seen.1, Runtime::memory_usage)
    }
}

/// Quita del global del realm activo lo que su documento no puede ofrecer.
fn hide_unsupported(cx: &Cx, rt: &mut Runtime) -> crate::cx::Res<()> {
    if !crate::worker::is_worker(cx) {
        rsm_webapi_media::remote::hide_in_window(cx, rt);
    }
    crate::canvas::hide_if_unsupported(cx, rt)?;
    crate::webgl::hide_disabled(cx, rt)?;
    crate::subtle::hide_if_insecure(cx, rt)
}

/// Las areas que el nucleo llama por enganche (ver `areas`).
const AREAS: crate::areas::Areas = crate::areas::Areas {
    media_register: crate::media::register,
    mse_register: crate::mse::register,
    media_handle_is: rsm_webapi_media::remote::is_handle,
    media_handle_export: rsm_webapi_media::remote::export,
    media_handle_import: rsm_webapi_media::remote::import,
    media_handle_dropped: rsm_webapi_media::remote::dropped,
    media_unload: rsm_webapi_media::mse::unload,
    media_up: rsm_webapi_media::remote::up,
    media_gone: rsm_webapi_media::remote::gone,
    webgl_register: crate::webgl::register,
    inner_frame: rsm_webapi_frames::written::inner_frame,
    canvas_register: rsm_webapi_canvas::canvas2d::register,
    canvas_install: rsm_webapi_canvas::canvas2d::install,
    hide_unsupported,
    crypto_register: crate::subtle::register,
    plugins_register: crate::plugins::register,
    files_register: rsm_webapi_files::register,
    files_input: rsm_webapi_files::input_members,
    files_choose: rsm_webapi_files::choose,
    wasm_register: crate::wasm::register,
    uadata_register: crate::uadata::register,
    permissions_register: crate::permissions::register,
    device_listen: rsm_webapi_devices::listen,
    device_event: rsm_webapi_devices::create_event,
    credentials_register: rsm_webapi_credentials::register,
    capture_register: rsm_webapi_capture::register,
    stream_play: rsm_webapi_audio::play,
    stream_audio: rsm_webapi_capture::audio_of,
    stream_from_audio: rsm_webapi_capture::from_audio,
    trusted_register: crate::trusted::register,
    trusted_value: crate::trusted::value,
    trusted_types: crate::trusted::trusted_types,
    compat_register: crate::compat::register,
    compat_install: crate::compat::install,
    idl_apply: crate::idl::apply_to,
    webgl_context: crate::webgl::get_context,
    webgl_snapshot: crate::webgl::canvas_snapshot,
    webgl_is_global: crate::webgl::is_global,
    lazy_is_global: |n| crate::idb::is_global(n) || rsm_webapi_coord::is_global(n) || rsm_webapi_tasks::is_global(n),
    lazy_install: |cx, rt| {
        rsm_webapi_streams::install_late(cx, rt)?;
        crate::idb::install(cx, rt)?;
        rsm_webapi_coord::install(cx, rt)?;
        rsm_webapi_tasks::install(cx, rt)?;
        rsm_webapi_devices::install(cx, rt)
    },
    cache_install: rsm_webapi_cache::install,
    cache_relay: rsm_webapi_cache::relay_up,
    cache_relay_gone: rsm_webapi_cache::relay_gone,
    service_install: rsm_webapi_sw::install,
    service_scope: rsm_webapi_sw::scope,
    service_receive: rsm_webapi_sw::receive,
    service_evaluated: rsm_webapi_sw::evaluated,
    service_exited: rsm_webapi_sw::exited,
    media_element: crate::media::element,
    media_video: |c| rsm_webapi_media::pip::video(crate::media::video(c)),
    media_document: rsm_webapi_media::pip::document,
    media_shadow_root: rsm_webapi_media::pip::shadow_root,
    media_track_element: rsm_webapi_media::texttracks::track_element,
    media_track_moved: rsm_webapi_media::texttracks::track_moved,
    media_session: rsm_webapi_media::session::navigator_session,
    media_audio_ctor: crate::media::audio_ctor,
    is_media_source: crate::mse::is_media_source,
    cites_node: |o, cites| crate::media::cites_node(o, cites) || rsm_webapi_cssom::cites_node(o, cites) || rsm_webapi_dom::traversal::cites_node(o, cites),
    moved_to: rsm_webapi_cssom::moved_to,
    cssom_register: rsm_webapi_cssom::register,
    cssom_install: rsm_webapi_cssom::install,
    style_mixin: rsm_webapi_cssom::style_mixin,
    sheet_owner_mixin: rsm_webapi_cssom::sheet_owner_mixin,
    style_sheets: rsm_webapi_cssom::style_sheets,
    computed_style: rsm_webapi_cssom::get_computed_style,
    sheet_id: rsm_webapi_cssom::sheet_id,
    constructed_sheet: rsm_webapi_cssom::constructed_sheet,
    worker_main: crate::worker_thread::thread_main,
    crypto_key_of: crate::subtle::key_of,
    crypto_wrap_key: crate::subtle::wrap_key_object,
    perf_register: rsm_webapi_perf::timeline::register,
    perf_register_observers: rsm_webapi_perf::register_observers,
    perf_install: rsm_webapi_perf::install,
    streams_install: rsm_webapi_streams::install,
    navigation_install: rsm_webapi_navigation::install,
    navigation_register: rsm_webapi_navigation::document::register,
    navigation_to: rsm_webapi_navigation::document::navigate_own,
    javascript_navigation: rsm_webapi_frames::javascript::navigation,
    navigation_form: rsm_webapi_navigation::document::form_navigation,
    navigation_reload: rsm_webapi_navigation::document::reload,
    window_stop,
    perf_request: rsm_webapi_perf::resource::request,
    csp_violation: crate::violation::fire,
    fonts_install: rsm_webapi_fonts::install,
    audio_install: rsm_webapi_audio::install,
    svg_graphics: rsm_webapi_svg::graphics,
    svg_geometry: rsm_webapi_svg::geometry,
    svg_text_content: rsm_webapi_svg::text_content,
    svg_install: rsm_webapi_svg::install,
    frames_register: rsm_webapi_frames::frames::register,
    document_open: rsm_webapi_frames::written::open,
    document_close: rsm_webapi_frames::written::close,
    written_nodes: rsm_webapi_frames::written::nodes,
    content_window: rsm_webapi_frames::frames::content_window,
    content_document: rsm_webapi_frames::blank::content_document,
    is_window_proxy: rsm_webapi_frames::frames::is_proxy,
    window_top: rsm_webapi_frames::frames::top,
    window_parent: rsm_webapi_frames::frames::parent,
    window_opener: rsm_webapi_frames::windows::opener,
    set_window_opener: rsm_webapi_frames::windows::set_opener,
    window_closing: rsm_webapi_frames::windows::closing,
    window_close: rsm_webapi_frames::windows::close,
    window_open: rsm_webapi_frames::windows::open,
    fullscreen_element: rsm_webapi_fullscreen::element_extras,
    fullscreen_video: rsm_webapi_fullscreen::video_extras,
    fullscreen_document: rsm_webapi_fullscreen::document_extras,
    fullscreen_after_remove: rsm_webapi_fullscreen::after_remove,
    fullscreen_run_events: rsm_webapi_fullscreen::run_events,
    fullscreen_shadow_element: rsm_webapi_fullscreen::shadow_element,
    traversal_register: rsm_webapi_dom::traversal::register,
    observers_register: |cx, rt, reg| {
        rsm_webapi_dom::observers::register(cx, rt, reg)?;
        rsm_webapi_tasks::register(cx, rt, reg)
    },
    datatransfer_install: rsm_webapi_dom::datatransfer::install,
    websocket_register: rsm_webapi_ws::register,
    eventsource_install: rsm_webapi_ws::eventsource_install,
    net_register: rsm_webapi_net::register,
    net_install: rsm_webapi_net::install,
    send_beacon: rsm_webapi_net::send_beacon,
    net_read_boxed: rsm_webapi_net::read_boxed,
    net_fetch_boxed: rsm_webapi_net::fetch_boxed,
    animation_register: rsm_webapi_cssom::animation::register,
    animation_bind_globals: rsm_webapi_cssom::animation::bind_globals,
    create_tree_walker: rsm_webapi_dom::traversal::create_tree_walker,
    create_node_iterator: rsm_webapi_dom::traversal::create_node_iterator,
    traversal_on_remove: rsm_webapi_dom::traversal::on_remove,
    markup_register: rsm_webapi_dom::markup::register,
    serialize_children: rsm_webapi_dom::markup::serialize_children,
    serialize_outer: rsm_webapi_dom::markup::serialize_outer,
    parse_xml_fragment: rsm_webapi_dom::markup::parse_xml_fragment,
    dom_element: rsm_webapi_dom::element_members,
    aria_internals: rsm_webapi_dom::aria::internals_members,
    dom_register: rsm_webapi_dom::register,
    dom_members: rsm_webapi_dom::dom_members,
};

/// El documento pasa del analizador a ser de la ventana.
fn close_parser(cx: &Cx) {
    let mut slot = cx.doc.borrow_mut();
    if let DocSlot::Parsing(_) = &*slot {
        let old = std::mem::replace(&mut *slot, DocSlot::Owned(Box::new(Document::new())));
        if let DocSlot::Parsing(p) = old {
            // La codificacion que decidio el parser queda como la del documento.
            if let Some(e) = p.encoding() {
                cx.page.borrow_mut().charset = e.name().into();
            }
            *slot = DocSlot::Owned(Box::new(p.into_document()));
        }
    }
}

/// Lo que `stop()` hace con el documento en el acto: cuenta como cargado y, si aun se estaba
/// analizando, se queda como esta, completo y sin `load`.
fn stop_parsing(cx: &Cx, rt: &mut Runtime) -> rsm_webapi_core::cx::Res<()> {
    cx.page.borrow_mut().completely_loaded = true;
    if !rsm_webapi_core::scripts::abort_parser(cx) {
        return Ok(());
    }
    close_parser(cx);
    cx.page.borrow_mut().ready_state = "complete";
    let root = cx.doc().root();
    crate::events::fire(cx, rt, crate::events::Tgt::Node(root), "readystatechange", false, false, true)?;
    Ok(())
}

/// `window.stop()`: primero la navegacion en curso y despues la carga del documento, como pide HTML.
fn window_stop(cx: &Cx, rt: &mut Runtime) -> rsm_webapi_core::cx::Res<()> {
    rsm_webapi_navigation::document::window_stop(cx, rt)?;
    stop_parsing(cx, rt)
}

/// El tipo (y si es cancelable) de un evento del usuario que cuenta para Event Timing.
fn input_timing(event: &crate::TrustedEvent) -> Option<(&str, bool)> {
    use crate::TrustedEvent as E;
    match event {
        E::Mouse { kind, .. } | E::Pointer { kind, .. } => {
            Some((kind, !matches!(kind.as_str(), "mouseenter" | "mouseleave" | "pointerenter" | "pointerleave")))
        }
        E::Keyboard { kind, .. } => Some((kind, true)),
        E::Input { kind, .. } => Some((kind, kind == "beforeinput")),
        E::Wheel { .. } => Some(("wheel", true)),
        E::Simple { kind, cancelable, .. } => Some((kind, *cancelable)),
        E::Animation { .. } | E::Transition { .. } => None,
    }
}
