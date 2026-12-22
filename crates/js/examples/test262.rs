//! Mide la conformidad con test262 a partir de una copia externa de la suite.
//!
//! Uso: `cargo run -p rsm-js --example test262 -- <dir test262> [filtro] [--fallos fichero] [--estres] [--realms]`
//!
//! Con `--realms` solo se pasan las pruebas de varios realms (`cross-realm`), que por defecto se
//! omiten para que la cifra principal sea comparable.
//! Conviene el perfil de desarrollo: el de release aborta ante un panico.
#![forbid(unsafe_code)]

use rsm_js::{DynamicImport, ErrorKind, ErrorType, JsError, Limits, ModuleId, Rooted, Runtime, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Caracteristicas declaradas como no soportadas por el motor.
const UNSUPPORTED: &[&str] = &[
    "Temporal",
    "ShadowRealm",
    "decorators",
    "source-phase-imports",
    "import-defer",
    "tail-call-optimization",
    "cross-realm",
    "host-gc-required",
    "IsHTMLDDA",
    "import-bytes",
    "import-text",
    "canonical-tz",
    "immutable-arraybuffer",
    "nonextensible-applies-to-private",
    "await-dictionary",
    "iterator-chunking",
    "error-stack-accessor",
    "export-defer",
    "regexp-buffer-boundaries",
    // Intl: lo que el motor declara como no soportado.
    "Intl.Era-monthcode",
    "intl-normative-optional",
];

#[derive(Default, Clone)]
struct Meta {
    includes: Vec<String>,
    flags: Vec<String>,
    features: Vec<String>,
    negative: Option<(String, String)>,
}

fn list(s: &str) -> Vec<String> {
    s.trim().trim_matches(['[', ']']).split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

fn parse_meta(src: &str) -> Meta {
    let mut m = Meta::default();
    let Some(body) = src.split("/*---").nth(1).and_then(|s| s.split("---*/").next()) else { return m };
    let (mut key, mut phase, mut ty) = (String::new(), String::new(), String::new());
    for line in body.lines() {
        let t = line.trim();
        if !line.starts_with(' ')
            && let Some((k, v)) = line.split_once(':')
        {
            key = k.trim().to_string();
            match key.as_str() {
                "includes" => m.includes = list(v),
                "flags" => m.flags = list(v),
                "features" => m.features = list(v),
                _ => {}
            }
        } else if let Some(item) = t.strip_prefix("- ") {
            match key.as_str() {
                "includes" => m.includes.push(item.trim().into()),
                "flags" => m.flags.push(item.trim().into()),
                "features" => m.features.push(item.trim().into()),
                _ => {}
            }
        } else if key == "negative" {
            if let Some(v) = t.strip_prefix("phase:") {
                phase = v.trim().into();
            } else if let Some(v) = t.strip_prefix("type:") {
                ty = v.trim().into();
            }
        }
    }
    if !ty.is_empty() {
        m.negative = Some((phase, ty));
    }
    m
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect(&p, out);
        } else if p.extension().is_some_and(|x| x == "js") && !p.to_string_lossy().contains("_FIXTURE") {
            out.push(p);
        }
    }
}

fn install_host(rt: &mut Runtime) {
    let h = rt.object();
    let root = rt.root(h);
    let detach = rt.new_function("detachArrayBuffer", 1, |rt, c| {
        // Separar dos veces no es un error.
        let _ = rt.detach_array_buffer(c.arg(0));
        Ok(Value::NULL)
    });
    let _ = rt.set_property(root.get(rt), "detachArrayBuffer", detach);
    let eval = rt.new_function("evalScript", 1, |rt, c| {
        let s = rt.value_to_string(c.arg(0)).map_err(|e| e.value)?;
        rt.eval(&s, "evalScript").map_err(|e| e.value)
    });
    let _ = rt.set_property(root.get(rt), "evalScript", eval);
    let create = rt.new_function("createRealm", 0, |rt, _| {
        let Some(r) = rt.create_realm() else { return Err(rt.string("demasiados realms").map_err(Value::from)?) };
        let Some(prev) = rt.enter_realm(r) else { return Err(Value::UNDEFINED) };
        install_host(rt);
        let g = rt.global_object();
        let h = rt.get_property(g, "$262");
        rt.enter_realm(prev);
        h.map_err(|e| e.value)
    });
    let _ = rt.set_property(root.get(rt), "createRealm", create);
    let global = rt.global_object();
    let _ = rt.set_property(root.get(rt), "global", global);
    let h = root.get(rt);
    let _ = rt.define_property(global, "$262", h, false);
    rt.register_function("print", 1, |rt, c| {
        let s = rt.value_to_string(c.arg(0)).unwrap_or_default();
        let g = rt.global_object();
        let v = rt.string(&s).unwrap();
        let _ = rt.define_property(g, "__print", v, false);
        Ok(Value::UNDEFINED)
    });
}

/// `$262.agent`: agentes concurrentes (hilos con su propio runtime) que comparten un
/// SharedArrayBuffer con el principal, para las pruebas de `Atomics.wait`/`notify`.
/// Memoria y numero de una difusion (el de un BigInt, en texto).
type Broadcast = (Arc<rsm_shmem::SharedMemory>, Result<f64, String>);

#[derive(Default)]
struct Hub {
    /// Mensaje difundido: memoria, numero (o texto de un BigInt) y generacion.
    msg: Mutex<(Option<Broadcast>, u64, usize)>,
    cv: std::sync::Condvar,
    reports: Mutex<std::collections::VecDeque<String>>,
    started: AtomicUsize,
    stops: Mutex<Vec<rsm_js::InterruptHandle>>,
    threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

fn clock() -> f64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64() * 1000.0
}

fn sleep_ms(rt: &mut Runtime, v: Value) {
    let ms = rt.value_to_string(v).ok().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
    std::thread::sleep(Duration::from_secs_f64(ms.clamp(0.0, 10_000.0) / 1000.0));
}

fn install_agent(rt: &mut Runtime, h: Value, hub: &Arc<Hub>) {
    let a = rt.object();
    let root = rt.root(a);
    let hb = hub.clone();
    let start = rt.new_function("start", 1, move |rt, c| {
        let src = rt.value_to_string(c.arg(0)).map_err(|e| e.value)?;
        let hub = hb.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || agent_main(&src, &hub, tx));
        hb.threads.lock().unwrap().push(t);
        // Espera a que el agente este en marcha.
        if let Ok(s) = rx.recv_timeout(Duration::from_secs(10)) {
            hb.stops.lock().unwrap().push(s);
            hb.started.fetch_add(1, Ordering::SeqCst);
        }
        Ok(Value::UNDEFINED)
    });
    let _ = rt.set_property(root.get(rt), "start", start);
    let hb = hub.clone();
    let broadcast = rt.new_function("broadcast", 2, move |rt, c| {
        let Some(m) = rt.shared_memory_of(c.arg(0)) else { return Err(rt.string("broadcast sin SharedArrayBuffer").map_err(|e| e.value)?) };
        let id = match c.arg(1).as_number() {
            Some(n) => Ok(n),
            None => Err(rt.value_to_string(c.arg(1)).map_err(|e| e.value)?),
        };
        let n = hb.started.load(Ordering::SeqCst);
        let mut g = hb.msg.lock().unwrap();
        *g = (Some((m, id)), g.1 + 1, 0);
        hb.cv.notify_all();
        // Hasta que todos lo hayan recogido.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while g.2 < n && std::time::Instant::now() < deadline {
            g = hb.cv.wait_timeout(g, Duration::from_millis(10)).unwrap().0;
        }
        Ok(Value::UNDEFINED)
    });
    let _ = rt.set_property(root.get(rt), "broadcast", broadcast);
    let hb = hub.clone();
    let get_report = rt.new_function("getReport", 0, move |rt, _| match hb.reports.lock().unwrap().pop_front() {
        Some(s) => rt.string(&s).map_err(|e| e.value),
        None => Ok(Value::NULL),
    });
    let _ = rt.set_property(root.get(rt), "getReport", get_report);
    install_agent_common(rt, root.get(rt));
    let _ = rt.set_property(h, "agent", root.get(rt));
}

fn install_agent_common(rt: &mut Runtime, a: Value) {
    let sleep = rt.new_function("sleep", 1, |rt, c| {
        sleep_ms(rt, c.arg(0));
        Ok(Value::UNDEFINED)
    });
    let _ = rt.set_property(a, "sleep", sleep);
    let now = rt.new_function("monotonicNow", 0, |_, _| Ok(Value::from(clock())));
    let _ = rt.set_property(a, "monotonicNow", now);
}

/// Temporizadores de las pruebas que usan `atomicsHelper.js` (su `setTimeout` propio son microtareas,
/// y una espera vencida se resuelve en una tarea).
type Timers = Rc<RefCell<Vec<(std::time::Instant, Rooted)>>>;

fn install_timers(rt: &mut Runtime) -> Timers {
    let timers = Timers::default();
    let t = timers.clone();
    let set_timeout = rt.new_function("setTimeout", 2, move |rt, c| {
        let ms = c.arg(1).as_number().unwrap_or(0.0).clamp(0.0, 60_000.0);
        let due = std::time::Instant::now() + Duration::from_secs_f64(ms / 1000.0);
        t.borrow_mut().push((due, rt.root(c.arg(0))));
        Ok(Value::UNDEFINED)
    });
    let g = rt.global_object();
    let _ = rt.define_property(g, "setTimeout", set_timeout, false);
    timers
}

/// El bucle de eventos: las promesas de `Atomics.waitAsync` y los temporizadores, hasta que no quede
/// nada (o pasen 10 s).
fn run_tasks(rt: &mut Runtime, timers: &Timers) -> Result<(), rsm_js::JsError> {
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while (rt.has_async_waits() || !timers.borrow().is_empty()) && std::time::Instant::now() < end {
        let mut ran = rt.settle_async_waits();
        if ran {
            rt.run_microtasks()?;
        }
        let now = std::time::Instant::now();
        let due = timers.borrow().iter().position(|t| t.0 <= now);
        if let Some(i) = due {
            let (_, f) = timers.borrow_mut().remove(i);
            let f = f.get(rt);
            rt.call_function(f, Value::UNDEFINED, &[])?;
            rt.run_microtasks()?;
            ran = true;
        }
        if !ran {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    Ok(())
}

/// Un agente: su runtime, que si puede bloquearse; recibe la difusion y llama a su funcion.
fn agent_main(src: &str, hub: &Arc<Hub>, ready: std::sync::mpsc::Sender<rsm_js::InterruptHandle>) {
    let mut rt = Runtime::new(Limits::default());
    rt.expose_shared_array_buffer();
    let h = rt.object();
    let root = rt.root(h);
    let a = rt.object();
    let ar = rt.root(a);
    let cb: Rc<RefCell<Option<Rooted>>> = Rc::default();
    let cb2 = cb.clone();
    let recv = rt.new_function("receiveBroadcast", 1, move |rt, c| {
        *cb2.borrow_mut() = Some(rt.root(c.arg(0)));
        Ok(Value::UNDEFINED)
    });
    let _ = rt.set_property(ar.get(&rt), "receiveBroadcast", recv);
    let hb = hub.clone();
    let report = rt.new_function("report", 1, move |rt, c| {
        let s = rt.value_to_string(c.arg(0)).unwrap_or_default();
        hb.reports.lock().unwrap().push_back(s);
        Ok(Value::UNDEFINED)
    });
    let _ = rt.set_property(ar.get(&rt), "report", report);
    let leaving = rt.new_function("leaving", 0, |_, _| Ok(Value::UNDEFINED));
    let _ = rt.set_property(ar.get(&rt), "leaving", leaving);
    let av = ar.get(&rt);
    install_agent_common(&mut rt, av);
    let _ = rt.set_property(root.get(&rt), "agent", ar.get(&rt));
    let g = rt.global_object();
    let _ = rt.define_property(g, "$262", root.get(&rt), false);
    let timers = install_timers(&mut rt);
    let _ = ready.send(rt.interrupt_handle());
    if rt.eval(src, "agent").is_err() {
        return;
    }
    let _ = rt.run_microtasks();
    let Some(f) = cb.borrow_mut().take() else { return };
    // Espera la difusion (o el final de la prueba).
    let seen = hub.msg.lock().unwrap().1;
    let mut g = hub.msg.lock().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while g.1 == seen && g.0.is_none() && std::time::Instant::now() < deadline {
        g = hub.cv.wait_timeout(g, Duration::from_millis(10)).unwrap().0;
    }
    let Some((m, id)) = g.0.clone() else { return };
    g.2 += 1;
    hub.cv.notify_all();
    drop(g);
    let sab = rt.shared_array_buffer(m, false);
    let idv = match id {
        Ok(n) => Value::from(n),
        Err(s) => rt.eval(&format!("{s}n"), "id").unwrap_or(Value::UNDEFINED),
    };
    let fv = f.get(&rt);
    let _ = rt.call_function(fv, Value::UNDEFINED, &[sab, idv]);
    let _ = rt.run_microtasks();
    let _ = run_tasks(&mut rt, &timers);
}

/// Para y espera a los agentes de una prueba.
fn stop_agents(hub: &Hub) {
    for s in hub.stops.lock().unwrap().drain(..) {
        s.interrupt();
    }
    for t in hub.threads.lock().unwrap().drain(..) {
        let _ = t.join();
    }
}

type Pending = Rc<RefCell<Vec<(DynamicImport, Rooted)>>>;

/// Cargador de modulos desde disco: los especificadores son relativos a quien importa.
#[derive(Default)]
struct Loader {
    known: HashMap<(PathBuf, Option<String>), Result<ModuleId, Rooted>>,
    pending: Pending,
}

impl Loader {
    fn install(rt: &mut Runtime) -> Loader {
        let l = Loader::default();
        let pending = l.pending.clone();
        rt.set_dynamic_import_hook(move |rt, d| {
            let root = rt.root(d.promise);
            pending.borrow_mut().push((d, root));
        });
        l
    }
    /// Carga el modulo y todas sus dependencias.
    fn load(&mut self, rt: &mut Runtime, path: &Path, kind: Option<String>, text: Option<&str>) -> Result<ModuleId, Value> {
        let root = self.one(rt, path, kind, text)?;
        let mut todo = vec![(root, path.to_path_buf())];
        let mut seen = std::collections::HashSet::from([root]);
        while let Some((m, path)) = todo.pop() {
            for (i, r) in rt.module_requests(m).into_iter().enumerate() {
                let p = resolve(&path, &r.specifier);
                let d = self.one(rt, &p, r.module_type, None)?;
                rt.set_module_dependency(m, i, d);
                if seen.insert(d) {
                    todo.push((d, p));
                }
            }
        }
        Ok(root)
    }
    fn one(&mut self, rt: &mut Runtime, path: &Path, kind: Option<String>, text: Option<&str>) -> Result<ModuleId, Value> {
        let key = (path.to_path_buf(), kind.clone());
        if let Some(r) = self.known.get(&key) {
            return r.as_ref().map(|m| *m).map_err(|e| e.get(rt));
        }
        let text = match text {
            Some(t) => Ok(t.to_string()),
            None => std::fs::read_to_string(path),
        };
        let name = path.to_string_lossy().to_string();
        let r = match (text, kind.as_deref()) {
            (Ok(t), None) => rt.compile_module(&t, &name).map_err(|e| e.value),
            (Ok(t), Some("json")) => rt.compile_json_module(&t, &name).map_err(|e| e.value),
            _ => Err(rt.new_error(ErrorType::TypeError, "module not found")),
        };
        let kept = match r {
            Ok(m) => Ok(m),
            Err(v) => Err(rt.root(v)),
        };
        self.known.insert(key, kept);
        r
    }
    /// Microtareas e importaciones dinamicas hasta que no quede nada.
    fn drain(&mut self, rt: &mut Runtime) -> Result<(), JsError> {
        loop {
            rt.run_microtasks()?;
            let list = std::mem::take(&mut *self.pending.borrow_mut());
            if list.is_empty() {
                return Ok(());
            }
            for (d, promise) in list {
                let m = self.load(rt, &resolve(Path::new(&d.referrer), &d.specifier), d.module_type, None);
                let p = promise.get(rt);
                rt.finish_dynamic_import(p, m)?;
                rt.run_microtasks()?;
            }
        }
    }
    /// Carga, enlaza y evalua el modulo principal.
    fn run(&mut self, rt: &mut Runtime, path: &Path, text: &str) -> Result<(), JsError> {
        let m = self.load(rt, path, None, Some(text)).map_err(|v| rt.to_js_error(v))?;
        rt.link_module(m)?;
        let p = rt.evaluate_module(m)?;
        let p = rt.root(p);
        // Se observa enseguida para que el rechazo no cuente como desatendido.
        let v = p.get(rt);
        rt.on_settled(v, |_, _| {});
        self.drain(rt)?;
        match rt.promise_state(p.get(rt)) {
            Some(Ok(_)) => Ok(()),
            Some(Err(e)) => Err(rt.to_js_error(e)),
            None => Err(JsError {
                kind: ErrorKind::Thrown,
                name: String::new(),
                message: "modulo sin terminar".into(),
                source: String::new(),
                line: 0,
                column: 0,
                stack: String::new(),
                value: Value::UNDEFINED,
            }),
        }
    }
}

fn resolve(from: &Path, spec: &str) -> PathBuf {
    let mut p = from.parent().unwrap_or(Path::new("")).to_path_buf();
    for s in spec.split('/') {
        match s {
            "." | "" => {}
            ".." => {
                p.pop();
            }
            s => p.push(s),
        }
    }
    p
}

/// Ejecuta un caso en un modo; Err describe el fallo.
fn run_case(path: &Path, src: &str, meta: &Meta, harness: &HashMap<String, String>, strict: bool, stress: bool) -> Result<(), String> {
    let hub = Arc::new(Hub::default());
    let r = run_case_in(path, src, meta, harness, strict, stress, &hub);
    stop_agents(&hub);
    r
}

#[allow(clippy::too_many_arguments)]
fn run_case_in(path: &Path, src: &str, meta: &Meta, harness: &HashMap<String, String>, strict: bool, stress: bool, hub: &Arc<Hub>) -> Result<(), String> {
    let mut rt = Runtime::new(Limits::default());
    rt.set_time_budget(Some(Duration::from_secs(if stress { 60 } else { 10 })));
    // El presupuesto se mide en CPU de este hilo: en un equipo cargado o lento, lo que pasa esperando
    // turno no convierte en fallo una prueba larga (RULES, regla 9).
    rt.set_budget_clock(|| rsm_sys::process::current_thread_cpu_time().ok());
    // Con `SharedArrayBuffer`, como un contexto aislado. El hilo principal puede bloquearse (lo
    // supone el arnes de los agentes, como d8), salvo en las pruebas `CanBlockIsFalse`, que son el
    // caso del hilo principal de una pagina.
    rt.expose_shared_array_buffer();
    rt.set_can_block(!meta.flags.iter().any(|f| f == "CanBlockIsFalse"));
    install_host(&mut rt);
    let g = rt.global_object();
    if let Ok(h) = rt.get_property(g, "$262") {
        install_agent(&mut rt, h, hub);
    }
    let timers = if meta.includes.iter().any(|f| f == "atomicsHelper.js") { install_timers(&mut rt) } else { Timers::default() };
    let raw = meta.flags.iter().any(|f| f == "raw");
    let is_async = meta.flags.iter().any(|f| f == "async");
    if !raw {
        let mut files = vec!["assert.js", "sta.js"];
        if is_async {
            files.push("doneprintHandle.js");
        }
        files.extend(meta.includes.iter().map(|s| s.as_str()));
        for f in files {
            let Some(t) = harness.get(f) else { return Err(format!("falta el auxiliar {f}")) };
            rt.eval(t, f).map_err(|e| format!("auxiliar {f}: {e}"))?;
        }
    }
    if stress {
        rt.set_gc_stress(true);
    }
    let module = meta.flags.iter().any(|f| f == "module");
    let name = path.to_string_lossy().to_string();
    let mut loader = Loader::install(&mut rt);
    let text = if strict { format!("\"use strict\";\n{src}") } else { src.to_string() };
    if let Some((phase, ty)) = &meta.negative {
        let r = if phase == "parse" {
            rt.check_syntax_of(&text, &name, module)
        } else if module {
            loader.run(&mut rt, path, &text)
        } else {
            rt.eval(&text, &name).map(|_| ())
        };
        return match r {
            Ok(()) => Err(format!("se esperaba {ty}")),
            Err(e) if e.name == *ty => Ok(()),
            Err(e) if e.value.is_object() => {
                // Las excepciones del arnes no tienen `name`: se mira su constructor.
                let c = rt.get_property(e.value, "constructor").and_then(|c| rt.get_property(c, "name")).unwrap_or(Value::UNDEFINED);
                let n = rt.value_to_string(c).unwrap_or_default();
                if n == *ty { Ok(()) } else { Err(format!("se esperaba {ty}, se obtuvo {n} {e}")) }
            }
            Err(e) => Err(format!("se esperaba {ty}, se obtuvo {e}")),
        };
    }
    let r = if module { loader.run(&mut rt, path, &text) } else { rt.eval(&text, &name).map(|_| ()) };
    if let Err(e) = r {
        return Err(if e.kind == ErrorKind::Timeout { "TIEMPO".into() } else { e.to_string() });
    }
    if let Err(e) = loader.drain(&mut rt) {
        return Err(e.to_string());
    }
    if let Err(e) = run_tasks(&mut rt, &timers) {
        return Err(e.to_string());
    }
    if is_async {
        let g = rt.global_object();
        let v = rt.get_property(g, "__print").unwrap_or(Value::UNDEFINED);
        let s = rt.value_to_string(v).unwrap_or_default();
        if s != "Test262:AsyncTestComplete" {
            return Err(format!("async: {s}"));
        }
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(root) = args.first().map(PathBuf::from) else {
        eprintln!("falta el directorio de test262");
        return;
    };
    let opt = |n: &str| args.iter().position(|a| a == n).and_then(|i| args.get(i + 1)).cloned();
    let stress = args.iter().any(|a| a == "--estres");
    let realms = args.iter().any(|a| a == "--realms");
    let filter = args.get(1).filter(|a| !a.starts_with("--")).cloned().unwrap_or_default();
    let step: usize = opt("--cada").and_then(|s| s.parse().ok()).unwrap_or(1);
    let mut files = Vec::new();
    for d in ["language", "built-ins", "annexB", "intl402"] {
        collect(&root.join("test").join(d), &mut files);
    }
    files.retain(|f| f.to_string_lossy().replace('\\', "/").contains(&filter));
    files.sort();
    let files: Arc<Vec<PathBuf>> = Arc::new(files.into_iter().step_by(step).collect());
    let mut harness = HashMap::new();
    let mut hf = Vec::new();
    collect(&root.join("harness"), &mut hf);
    for f in hf {
        if let (Ok(t), Ok(rel)) = (std::fs::read_to_string(&f), f.strip_prefix(root.join("harness"))) {
            harness.insert(rel.to_string_lossy().replace('\\', "/"), t);
        }
    }
    let harness = Arc::new(harness);
    let next = Arc::new(AtomicUsize::new(0));
    let fails: Arc<Mutex<Vec<String>>> = Arc::default();
    // directorio -> (superados, aplicables, omitidos)
    let stats: Arc<Mutex<BTreeMap<String, [usize; 3]>>> = Arc::default();
    std::panic::set_hook(Box::new(|_| {}));
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(12));
    let mut hs = Vec::new();
    for _ in 0..threads {
        let (files, harness, next, fails, stats, root) = (files.clone(), harness.clone(), next.clone(), fails.clone(), stats.clone(), root.clone());
        hs.push(std::thread::spawn(move || {
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(f) = files.get(i) else { break };
                let Ok(src) = std::fs::read_to_string(f) else { continue };
                let rel = f.strip_prefix(root.join("test")).unwrap_or(f).to_string_lossy().replace('\\', "/");
                let dir: String = rel.split('/').take(2).collect::<Vec<_>>().join("/");
                let meta = parse_meta(&src);
                let is = |x: &str| meta.flags.iter().any(|f| f == x);
                let cross = meta.features.iter().any(|x| x == "cross-realm");
                let skip = meta.features.iter().any(|x| UNSUPPORTED.contains(&x.as_str()) && !(realms && x == "cross-realm")) || (realms && !cross);
                if skip {
                    stats.lock().unwrap().entry(dir).or_default()[2] += 1;
                    continue;
                }
                if std::env::var_os("T262_TRAZA").is_some() {
                    eprintln!("{rel}");
                }
                let modes: &[bool] = if is("onlyStrict") {
                    &[true]
                } else if is("noStrict") || is("raw") || is("module") {
                    &[false]
                } else {
                    &[false, true]
                };
                let mut res = Ok(());
                for &strict in modes {
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_case(f, &src, &meta, &harness, strict, stress)));
                    let r = r.unwrap_or_else(|p| {
                        let m = p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
                        Err(format!("PANICO {m}"))
                    });
                    if let Err(e) = r {
                        res = Err(format!("{}{e}", if strict { "[estricto] " } else { "" }));
                        break;
                    }
                }
                let mut st = stats.lock().unwrap();
                let s = st.entry(dir).or_default();
                s[1] += 1;
                match res {
                    Ok(()) => s[0] += 1,
                    Err(e) => fails.lock().unwrap().push(format!("{rel}\t{}", e.replace('\n', " "))),
                }
            }
        }));
    }
    for h in hs {
        let _ = h.join();
    }
    let st = stats.lock().unwrap();
    // La cifra de `intl402` va aparte de la del lenguaje.
    let mut t = [0usize; 3];
    let mut intl = [0usize; 3];
    for (d, s) in st.iter() {
        println!("{d:45} {:6}/{:6}  omitidos {:5}", s[0], s[1], s[2]);
        let sum = if d.starts_with("intl402") { &mut intl } else { &mut t };
        for i in 0..3 {
            sum[i] += s[i];
        }
    }
    let pct = |a: usize, b: usize| 100.0 * a as f64 / b.max(1) as f64;
    println!("APLICABLES {}/{} = {:.2}%", t[0], t[1], pct(t[0], t[1]));
    println!("TOTAL (omitidos cuentan como fallo) {}/{} = {:.2}%", t[0], t[1] + t[2], pct(t[0], t[1] + t[2]));
    if intl[1] + intl[2] > 0 {
        println!("INTL402 APLICABLES {}/{} = {:.2}%", intl[0], intl[1], pct(intl[0], intl[1]));
        println!("INTL402 TOTAL (omitidos cuentan como fallo) {}/{} = {:.2}%", intl[0], intl[1] + intl[2], pct(intl[0], intl[1] + intl[2]));
    }
    let mut f = fails.lock().unwrap();
    f.sort();
    if let Some(p) = opt("--fallos") {
        let _ = std::fs::write(p, f.join("\n"));
    }
}
