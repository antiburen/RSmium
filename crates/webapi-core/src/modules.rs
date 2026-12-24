//! Modulos ES de la pagina: mapa de modulos, descarga de los grafos en paralelo, mapas de
//! importacion, `import()`, `import.meta`, `<link rel=modulepreload>` e integridad.
//!
//! Cada modulo se pide en cuanto se conoce a quien lo importa, siempre con CORS y pasando por
//! la CSP. Un *grafo* es la espera de un `<script type=module>` o de un `import()`: termina
//! cuando todo lo alcanzable esta compilado, o al primer fallo. Un modulo que no se pudo
//! descargar no se recuerda: una importacion posterior vuelve a intentarlo.
//!
//! Desviaciones: los modulos de CSS no se admiten, y `import()` desde un script clasico en
//! linea usa el nonce del ultimo script en linea ejecutado.

use crate::cx::{Cx, Res};
use crate::events::{self, Tgt};
use crate::host::{ConsoleLevel, Destination, FetchRequest, Priority, RequestId, ResponseHead};
use crate::limits::*;
use rsm_dom::NodeId;
use rsm_js::{DynamicImport, ErrorType, ModuleId, Rooted, Runtime, Value};
use rsm_url::Url;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Opciones de descarga que los modulos importados heredan de quien los importa.
#[derive(Clone, Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct Options {
    pub nonce: String,
    /// `crossorigin=use-credentials`.
    pub include: bool,
    pub referrer_policy: String,
    pub parser_inserted: bool,
    /// Grafo de un worker de modulo (el principal y sus `import` estaticos): se piden como `worker`
    /// y los rige `worker-src`. Solo la raiz va en modo `same-origin`.
    pub worker: bool,
}

/// Por que no se puede ejecutar un modulo.
#[derive(Clone)]
#[doc(hidden)] // interno de rsm-webapi
pub enum Fail {
    /// No se pudo obtener.
    Fetch(String),
    /// Excepcion (sintaxis, especificador sin resolver).
    Error(Rc<Rooted>),
}

enum Load {
    Loading,
    Ready(ModuleId),
    Failed(Fail),
}

struct Entry {
    load: Load,
    deps: Vec<usize>,
    /// Las dependencias ya estan conectadas en el motor.
    connected: bool,
    /// Grafos que esperan a este modulo.
    waiters: Vec<u32>,
    /// `<link rel=modulepreload>` por avisar.
    links: Vec<Rooted>,
    depth: u32,
    json: bool,
    options: Rc<Options>,
}

/// Quien espera un grafo.
pub(crate) enum Waiting {
    /// Un script de las listas de `scripts`, que lo reconoce por el numero de grafo.
    Script,
    Import(Rooted),
    /// El script principal de un worker de modulo.
    Worker,
}

struct Graph {
    root: usize,
    seen: HashSet<usize>,
    /// Modulos que faltan por llegar.
    pending: usize,
    fail: Option<Fail>,
    waiting: Waiting,
}

struct Transfer {
    entry: usize,
    bytes: Vec<u8>,
    status: u16,
    mime: String,
    url: String,
    too_big: bool,
}

#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct State {
    /// (URL, es JSON) -> posicion en `entries`.
    map: HashMap<(String, bool), usize>,
    entries: Vec<Entry>,
    transfers: HashMap<RequestId, Transfer>,
    graphs: HashMap<u32, Graph>,
    next_graph: u32,
    /// URL base y opciones de cada modulo compilado.
    info: HashMap<ModuleId, (Url, Rc<Options>)>,
    /// Opciones de los scripts clasicos, por nombre, para sus `import()`.
    classic: HashMap<String, Rc<Options>>,
    /// Importaciones dinamicas listas para terminar.
    imports: Vec<(Rooted, Result<ModuleId, Fail>)>,
    import_map: ImportMap,
    /// Especificadores ya resueltos: un mapa posterior no los cambia.
    resolved: HashSet<String>,
    /// Bytes de fuentes recibidos.
    bytes: usize,
    /// Grafo del script principal de un worker de modulo, ya completo.
    pub worker_main: Option<Result<ModuleId, Fail>>,
}

// ---- mapas de importacion ----

#[derive(Default)]
struct Table {
    exact: HashMap<String, Option<String>>,
    /// Claves acabadas en `/`, de la mas larga a la mas corta.
    prefixes: Vec<String>,
}

impl Table {
    fn add(&mut self, key: String, address: Option<String>) -> bool {
        if self.exact.contains_key(&key) {
            return false;
        }
        if key.ends_with('/') {
            let at = self.prefixes.partition_point(|p| p.len() >= key.len());
            self.prefixes.insert(at, key.clone());
        }
        self.exact.insert(key, address);
        true
    }
    /// `Err` si el mapa bloquea el especificador; `None` si no dice nada.
    fn find(&self, spec: &str, as_url: Option<&Url>) -> Option<Result<Url, String>> {
        let blocked = || Err(format!("The specifier '{spec}' is blocked by the import map"));
        if let Some(a) = self.exact.get(spec) {
            return Some(a.as_ref().and_then(|a| Url::parse(a).ok()).map_or_else(blocked, Ok));
        }
        if as_url.is_some_and(|u| !matches!(u.scheme(), "http" | "https" | "file" | "ws" | "wss" | "ftp")) {
            return None;
        }
        let key = self.prefixes.iter().find(|p| spec.starts_with(p.as_str()))?;
        let target = self.exact.get(key).cloned().flatten();
        let url = target.and_then(|t| {
            let base = Url::parse(&t).ok()?;
            // No se puede salir del prefijo con `..`.
            Url::parse_with_base(&spec[key.len()..], Some(&base)).ok().filter(|u| u.as_str().starts_with(&t))
        });
        Some(url.map_or_else(blocked, Ok))
    }
}

#[derive(Default)]
struct ImportMap {
    imports: Table,
    /// Prefijo de ambito y su tabla, del mas largo al mas corto.
    scopes: Vec<(String, Table)>,
    integrity: HashMap<String, String>,
}

/// Especificador con forma de URL: `/`, `./`, `../` o URL absoluta.
fn url_like(spec: &str, base: &Url) -> Option<Url> {
    if spec.starts_with('/') || spec.starts_with("./") || spec.starts_with("../") {
        return Url::parse_with_base(spec, Some(base)).ok();
    }
    Url::parse(spec).ok()
}

/// "resolve a module specifier".
fn resolve(cx: &Cx, spec: &str, base: &Url) -> Result<Url, String> {
    let as_url = url_like(spec, base);
    let name = as_url.as_ref().map_or(spec, |u| u.as_str()).to_string();
    let mut p = cx.page.borrow_mut();
    let st = &mut p.scripts.modules;
    let b = base.as_str();
    let scoped = st.import_map.scopes.iter().filter(|(s, _)| s == b || s.ends_with('/') && b.starts_with(s.as_str()));
    let hit = scoped.map(|s| &s.1).chain([&st.import_map.imports]).find_map(|t| t.find(&name, as_url.as_ref()));
    let r = match (hit, as_url) {
        (Some(r), _) => r,
        (None, Some(u)) => Ok(u),
        (None, None) => Err(format!("Failed to resolve module specifier \"{spec}\". Relative references must start with either \"/\", \"./\", or \"../\".")),
    };
    if st.resolved.len() < MAX_MODULES {
        st.resolved.insert(name);
    }
    r
}

/// Pares clave-valor de un objeto de un mapa; `None` si no es un objeto.
fn pairs(rt: &mut Runtime, o: Value) -> Option<Vec<(String, Value)>> {
    if !o.is_object() || rt.is_array_value(o) {
        return None;
    }
    let root = rt.root(o);
    let names = rt.own_property_names(o).ok()?;
    let mut out = Vec::new();
    for n in names.into_iter().take(MAX_IMPORT_MAP_ENTRIES) {
        let v = rt.get_property(root.get(rt), &n).ok()?;
        out.push((n, v));
    }
    Some(out)
}

/// `<script type=importmap>`: se suma a lo que ya haya; lo anterior y lo ya resuelto mandan.
pub(crate) fn register_import_map(cx: &Cx, rt: &mut Runtime, text: &str) -> Res<()> {
    let warn = |m: &str| cx.console(ConsoleLevel::Warn, &format!("Import map: {m}"));
    if text.len() > MAX_IMPORT_MAP_BYTES {
        warn("too large, ignored.");
        return Ok(());
    }
    let parse = cx.misc(rt, "jsonParse");
    let s = rt.string(text)?;
    let top = match rt.call_raw(parse, Value::UNDEFINED, &[s]) {
        Ok(v) => v,
        Err(e) => return events::report_exception(cx, rt, e),
    };
    let root = rt.root(top);
    let Some(top) = pairs(rt, top) else {
        let e = cx.type_error(rt, "Failed to parse import map: the top-level value needs to be a JSON object.");
        return events::report_exception(cx, rt, e);
    };
    let base = crate::page::base_url(cx);
    let table = |rt: &mut Runtime, v: Value| -> Option<Vec<(String, Option<String>)>> {
        let mut out = Vec::new();
        for (key, v) in pairs(rt, v)? {
            if key.is_empty() {
                warn("a specifier key cannot be empty.");
                continue;
            }
            let address = if v.is_string() { rt.value_to_string(v).ok().and_then(|a| url_like(&a, &base)) } else { None };
            let address = address.map(|u| u.as_str().to_string()).filter(|a| !key.ends_with('/') || a.ends_with('/'));
            if address.is_none() {
                warn(&format!("the address for '{key}' is not valid."));
            }
            let key = url_like(&key, &base).map_or(key, |u| u.as_str().to_string());
            out.push((key, address));
        }
        Some(out)
    };
    let mut bad = None;
    let (mut imports, mut scopes, mut integrity) = (Vec::new(), Vec::new(), Vec::new());
    for (name, v) in &top {
        match name.as_str() {
            "imports" => match table(rt, *v) {
                Some(t) => imports = t,
                None => bad = Some("imports"),
            },
            "scopes" => match pairs(rt, *v) {
                Some(list) => {
                    for (prefix, v) in list {
                        let Ok(u) = Url::parse_with_base(&prefix, Some(&base)) else {
                            warn(&format!("the scope '{prefix}' is not a valid URL."));
                            continue;
                        };
                        match table(rt, v) {
                            Some(t) => scopes.push((u.as_str().to_string(), t)),
                            None => bad = Some("scopes"),
                        }
                    }
                }
                None => bad = Some("scopes"),
            },
            "integrity" => match pairs(rt, *v) {
                Some(list) => {
                    for (url, v) in list {
                        if let (Some(u), true) = (url_like(&url, &base), v.is_string()) {
                            integrity.push((u.as_str().to_string(), rt.value_to_string(v).unwrap_or_default()));
                        }
                    }
                }
                None => bad = Some("integrity"),
            },
            other => warn(&format!("unknown top-level key '{other}'.")),
        }
    }
    drop(root);
    if let Some(what) = bad {
        let e = cx.type_error(rt, &format!("Failed to parse import map: \"{what}\" needs to be a JSON object."));
        return events::report_exception(cx, rt, e);
    }
    let mut ignored = Vec::new();
    {
        let mut p = cx.page.borrow_mut();
        let st = &mut p.scripts.modules;
        for (key, address) in imports {
            let used = st.resolved.contains(&key) || key.ends_with('/') && st.resolved.iter().any(|r| r.starts_with(&key));
            if used || !st.import_map.imports.add(key.clone(), address) {
                ignored.push(key);
            }
        }
        for (prefix, list) in scopes {
            let all = &mut st.import_map.scopes;
            let at = match all.iter().position(|s| s.0 == prefix) {
                Some(i) => i,
                None => {
                    let at = all.partition_point(|s| s.0.len() >= prefix.len());
                    all.insert(at, (prefix, Table::default()));
                    at
                }
            };
            for (key, address) in list {
                if !all[at].1.add(key.clone(), address) {
                    ignored.push(key);
                }
            }
        }
        for (url, value) in integrity {
            st.import_map.integrity.entry(url).or_insert(value);
        }
    }
    if let Some(k) = ignored.first() {
        warn(&format!("{} rule(s) ignored because they conflict with earlier ones, such as '{k}'.", ignored.len()));
    }
    Ok(())
}

// ---- mapa de modulos ----

fn push_entry(cx: &Cx, load: Load, depth: u32, json: bool, options: Rc<Options>) -> usize {
    let mut p = cx.page.borrow_mut();
    let list = &mut p.scripts.modules.entries;
    list.push(Entry { load, deps: Vec::new(), connected: false, waiters: Vec::new(), links: Vec::new(), depth, json, options });
    list.len() - 1
}

/// Entrada del modulo `url`, que se pide si aun no se conoce.
fn fetch_entry(cx: &Cx, url: &Url, json: bool, options: Rc<Options>, integrity: Option<String>, depth: u32) -> usize {
    let key = (url.as_str().to_string(), json);
    let known = cx.page.borrow().scripts.modules.map.get(&key).copied();
    if let Some(i) = known {
        return i;
    }
    let refuse = |msg: String| {
        cx.console(ConsoleLevel::Error, &msg);
        push_entry(cx, Load::Failed(Fail::Fetch(msg)), depth, json, options.clone())
    };
    let count = cx.page.borrow().scripts.modules.entries.len();
    if count >= MAX_MODULES || depth > MAX_MODULE_DEPTH {
        return refuse(format!("Module '{}' was not loaded: the page has too many modules.", url.as_str()));
    }
    let doc_url = crate::page::policy_url(cx);
    // Un modulo JSON es un dato: lo rige `connect-src` (destino `json`); el grafo de un worker de
    // modulo, `worker-src`; los demas, `script-src-elem`.
    if json {
        if !crate::csp::check_connect(cx, url) {
            return refuse(format!("Refused to load the JSON module '{}' because it violates the Content Security Policy.", url.as_str()));
        }
    } else {
        let allowed = match (options.worker, depth) {
            (false, _) => crate::csp::check(cx, "script-src-elem", url.as_str(), |p| p.allows_url(url, &doc_url, &options.nonce, options.parser_inserted)),
            // El principal del worker ya lo decidio quien lo creo.
            (true, 0) => crate::csp::check(cx, "worker-src", url.as_str(), |p| p.allows_worker(url, &doc_url)),
            (true, _) => crate::csp::check_worker_import(cx, url, false),
        };
        if !allowed {
            return refuse(format!("Refused to load the script '{}' because it violates the Content Security Policy.", url.as_str()));
        }
    }
    let integrity = integrity.or_else(|| cx.page.borrow().scripts.modules.import_map.integrity.get(url.as_str()).cloned()).unwrap_or_default();
    // Un JSON se pide como dato (`connect-src`, tambien en cada redireccion y en el navegador).
    let (dest, csp_src) = match (json, options.worker) {
        (true, _) => (Destination::Empty, crate::csp::source_lists(cx, crate::csp::CONNECT)),
        (false, true) => (Destination::Worker, rsm_webapi_host::csp::enforced_lists(&cx.page.borrow().scripts.policies, |p| p.worker_list())),
        (false, false) => (Destination::Module, crate::csp::script_lists(cx, &options.nonce)),
    };
    let req = FetchRequest {
        url: url.as_str().to_string(),
        method: "GET".into(),
        headers: Vec::new(),
        body: None,
        files: Vec::new(),
        // El script principal de un worker es `same-origin` (HTML): una redireccion a otro origen no se
        // ejecuta aunque lo permita CORS. Sus importaciones si van con CORS.
        mode: if options.worker && depth == 0 { "same-origin" } else { "cors" }.into(),
        credentials: if options.include { "include" } else { "same-origin" }.into(),
        cache: "default".into(),
        redirect: "follow".into(),
        referrer_policy: options.referrer_policy.clone(),
        integrity,
        keepalive: false,
        destination: dest,
        csp_src,
        paced: false,
        priority: Priority::Auto,
        progress: false,
    };
    let Some(id) = cx.host().fetch(req) else { return refuse(format!("Failed to fetch module '{}'.", url.as_str())) };
    let entry = push_entry(cx, Load::Loading, depth, json, options);
    let st = &mut cx.page.borrow_mut().scripts.modules;
    st.map.insert(key, entry);
    st.transfers.insert(id, Transfer { entry, bytes: Vec::new(), status: 0, mime: String::new(), url: url.as_str().to_string(), too_big: false });
    entry
}

/// Termina un modulo compilado en otro hilo: sigue como al acabar su descarga.
pub(crate) fn compiled(cx: &Cx, rt: &mut Runtime, entry: usize, url: &str, prepared: rsm_js::Prepared) -> Res<()> {
    let base = Url::parse(url).unwrap_or_else(|_| crate::page::base_url(cx));
    let load = compile_with(cx, rt, entry, Err(prepared), base);
    settle(cx, rt, entry, load)?;
    finish_imports(cx, rt)?;
    crate::scripts::run_ready(cx, rt)
}

/// Compila el fuente de una entrada y pide lo que importa.
fn compile(cx: &Cx, rt: &mut Runtime, entry: usize, source: &str, base: Url) -> Load {
    compile_with(cx, rt, entry, Ok(source), base)
}

/// Como [`compile`]; en `Err`, lo que ya se compilo en otro hilo.
fn compile_with(cx: &Cx, rt: &mut Runtime, entry: usize, source: Result<&str, rsm_js::Prepared>, base: Url) -> Load {
    let (json, options, depth) = {
        let p = cx.page.borrow();
        let e = &p.scripts.modules.entries[entry];
        (e.json, e.options.clone(), e.depth)
    };
    let r = match source {
        Ok(s) if json => rt.compile_json_module(s, base.as_str()),
        Ok(s) => rt.compile_module(s, base.as_str()),
        Err(p) => rt.compile_prepared_module(p),
    };
    let fail = |rt: &mut Runtime, v: Value| Load::Failed(Fail::Error(Rc::new(rt.root(v))));
    let m = match r {
        Ok(m) => m,
        Err(e) => return fail(rt, e.value),
    };
    cx.page.borrow_mut().scripts.modules.info.insert(m, (base.clone(), options.clone()));
    // Primero se resuelve todo: un especificador invalido evita las descargas.
    let mut wanted = Vec::new();
    for r in rt.module_requests(m) {
        let url = match r.module_type.as_deref() {
            None | Some("json") => resolve(cx, &r.specifier, &base),
            Some(t) => Err(format!("\"{t}\" is not a valid module type.")),
        };
        match url {
            Ok(u) => wanted.push((u, r.module_type.is_some())),
            Err(msg) => {
                let e = cx.type_error(rt, &format!("{msg} ({}:{}:{})", base.as_str(), r.line, r.column));
                return fail(rt, e);
            }
        }
    }
    let deps = wanted.into_iter().map(|(u, json)| fetch_entry(cx, &u, json, options.clone(), None, depth + 1)).collect();
    cx.page.borrow_mut().scripts.modules.entries[entry].deps = deps;
    Load::Ready(m)
}

/// Una entrada deja de estar pendiente: avanzan los grafos que la esperaban.
fn settle(cx: &Cx, rt: &mut Runtime, entry: usize, load: Load) -> Res<()> {
    let failed = matches!(load, Load::Failed(_));
    let (waiters, links) = {
        let mut p = cx.page.borrow_mut();
        let e = &mut p.scripts.modules.entries[entry];
        e.load = load;
        (std::mem::take(&mut e.waiters), std::mem::take(&mut e.links))
    };
    for l in links {
        let w = l.get(rt);
        if let Some(n) = cx.node_of(rt, w) {
            crate::eventloop::queue_fire(cx, rt, Tgt::Node(n), if failed { "error" } else { "load" }, false, false)?;
        }
    }
    for g in waiters {
        if let Some(graph) = cx.page.borrow_mut().scripts.modules.graphs.get_mut(&g) {
            graph.pending -= 1;
        }
        advance(cx, rt, g, entry);
    }
    Ok(())
}

/// Recorre lo alcanzable desde `entry` que el grafo no habia visto y lo cierra si no falta nada.
fn advance(cx: &Cx, rt: &mut Runtime, g: u32, entry: usize) {
    let mut p = cx.page.borrow_mut();
    let st = &mut p.scripts.modules;
    let Some(mut graph) = st.graphs.remove(&g) else { return };
    let mut stack = vec![entry];
    while let Some(i) = stack.pop() {
        let e = &mut st.entries[i];
        match &e.load {
            Load::Ready(_) => stack.extend(e.deps.iter().copied().filter(|d| graph.seen.insert(*d))),
            Load::Loading => {
                graph.pending += 1;
                e.waiters.push(g);
            }
            Load::Failed(f) => {
                graph.fail = Some(f.clone());
                break;
            }
        }
    }
    if graph.pending > 0 && graph.fail.is_none() {
        st.graphs.insert(g, graph);
        return;
    }
    if graph.fail.is_none() {
        for &i in &graph.seen {
            if std::mem::replace(&mut st.entries[i].connected, true) {
                continue;
            }
            let Load::Ready(m) = st.entries[i].load else { continue };
            for (k, &d) in st.entries[i].deps.iter().enumerate() {
                if let Load::Ready(dep) = st.entries[d].load {
                    rt.set_module_dependency(m, k, dep);
                }
            }
        }
    }
    let outcome = match (graph.fail, &st.entries[graph.root].load) {
        (None, &Load::Ready(m)) => Ok(m),
        (Some(f), _) => Err(f),
        (None, _) => Err(Fail::Fetch("module not loaded".into())),
    };
    match graph.waiting {
        Waiting::Import(promise) => st.imports.push((promise, outcome)),
        Waiting::Script => p.scripts.module_ready(g, outcome),
        Waiting::Worker => st.worker_main = Some(outcome),
    }
}

/// Numero para un grafo que se lanzara con [`start`].
pub(crate) fn new_graph(cx: &Cx) -> u32 {
    let mut p = cx.page.borrow_mut();
    p.scripts.modules.next_graph += 1;
    p.scripts.modules.next_graph
}
fn start(cx: &Cx, rt: &mut Runtime, g: u32, root: usize, waiting: Waiting) {
    let graph = Graph { root, seen: HashSet::from([root]), pending: 0, fail: None, waiting };
    cx.page.borrow_mut().scripts.modules.graphs.insert(g, graph);
    advance(cx, rt, g, root);
}

/// `<script type=module src>`.
pub(crate) fn start_external(cx: &Cx, rt: &mut Runtime, g: u32, url: &Url, options: Options, integrity: Option<String>) {
    let e = fetch_entry(cx, url, false, Rc::new(options), integrity, 0);
    start(cx, rt, g, e, Waiting::Script);
}
/// Script principal de un worker de modulo.
#[doc(hidden)] // interno de rsm-webapi
pub fn start_worker(cx: &Cx, rt: &mut Runtime, url: &Url, include: bool) {
    let g = new_graph(cx);
    let e = fetch_entry(cx, url, false, Rc::new(Options { include, worker: true, ..Options::default() }), None, 0);
    start(cx, rt, g, e, Waiting::Worker);
}
/// Script principal de un worker de modulo con el fuente ya obtenido (`blob:` y `data:`).
#[doc(hidden)] // interno de rsm-webapi
pub fn start_worker_inline(cx: &Cx, rt: &mut Runtime, source: &str, base: Url) {
    let g = new_graph(cx);
    let e = push_entry(cx, Load::Loading, 0, false, Rc::new(Options { worker: true, ..Options::default() }));
    let load = compile(cx, rt, e, source, base);
    cx.page.borrow_mut().scripts.modules.entries[e].load = load;
    start(cx, rt, g, e, Waiting::Worker);
}
/// Ejecuta el script principal de un worker de modulo si ya esta listo. Devuelve si lo estaba.
#[doc(hidden)] // interno de rsm-webapi
pub fn run_worker_main(cx: &Cx, rt: &mut Runtime) -> Res<bool> {
    let Some(outcome) = cx.page.borrow_mut().scripts.modules.worker_main.take() else { return Ok(false) };
    match outcome {
        Ok(m) => run(cx, rt, m)?,
        Err(Fail::Error(v)) => {
            let v = v.get(rt);
            // El de un `SharedWorker` que no compila o no se enlaza es un fallo de carga.
            if crate::worker::is_shared_worker(cx) {
                let text = rt.value_to_string(v).map_err(|e| cx.jerr(e))?;
                crate::worker::load_failed(cx, &format!("Uncaught {text}"));
            } else {
                events::report_exception(cx, rt, v)?;
            }
        }
        Err(Fail::Fetch(msg)) => crate::worker::load_failed(cx, &msg),
    }
    Ok(true)
}

/// `<script type=module>` en linea.
pub(crate) fn start_inline(cx: &Cx, rt: &mut Runtime, g: u32, source: &str, options: Options) {
    let e = push_entry(cx, Load::Loading, 0, false, Rc::new(options));
    let load = compile(cx, rt, e, source, crate::page::base_url(cx));
    cx.page.borrow_mut().scripts.modules.entries[e].load = load;
    start(cx, rt, g, e, Waiting::Script);
}

/// `<link rel=modulepreload>`.
#[doc(hidden)] // interno de rsm-webapi
pub fn preload(cx: &Cx, rt: &mut Runtime, n: NodeId) -> Res<()> {
    let attr = |name: &str| crate::domcore::get_attr(&cx.doc(), n, name);
    let Some(url) = attr("href").filter(|h| !h.trim().is_empty()).and_then(|h| crate::page::resolve(cx, &h)) else { return Ok(()) };
    let json = match attr("as").unwrap_or_default().to_ascii_lowercase().as_str() {
        "" | "script" => false,
        "json" => true,
        _ => return crate::eventloop::queue_fire(cx, rt, Tgt::Node(n), "error", false, false),
    };
    let options = Options {
        nonce: attr("nonce").unwrap_or_default(),
        include: attr("crossorigin").is_some_and(|c| c.eq_ignore_ascii_case("use-credentials")),
        referrer_policy: attr("referrerpolicy").unwrap_or_default(),
        parser_inserted: false,
        worker: false,
    };
    let e = fetch_entry(cx, &url, json, Rc::new(options), attr("integrity"), 0);
    let w = cx.wrap(rt, n)?;
    let mut p = cx.page.borrow_mut();
    let entry = &mut p.scripts.modules.entries[e];
    let ty = match entry.load {
        Load::Loading => {
            entry.links.push(rt.root(w));
            return Ok(());
        }
        Load::Ready(_) => "load",
        Load::Failed(_) => "error",
    };
    drop(p);
    crate::eventloop::queue_fire(cx, rt, Tgt::Node(n), ty, false, false)
}

// ---- ejecucion ----

fn fail_value(cx: &Cx, rt: &mut Runtime, f: &Fail) -> Value {
    match f {
        Fail::Error(v) => v.get(rt),
        Fail::Fetch(msg) => cx.type_error(rt, msg),
    }
}

/// Enlaza y evalua el modulo de un script; las excepciones se informan.
pub(crate) fn run(cx: &Cx, rt: &mut Runtime, m: ModuleId) -> Res<()> {
    let r = rt.link_module(m).and_then(|_| rt.evaluate_module(m));
    match r {
        Ok(p) => {
            let cx2 = cx.self_rc();
            rt.on_settled(p, move |rt, r| {
                if let Err(v) = r {
                    let _ = events::report_exception(&cx2, rt, v);
                }
            });
            Ok(())
        }
        Err(e) => {
            let v = cx.jerr(e);
            if cx.is_term(v) { Err(v) } else { events::report_exception(cx, rt, v) }
        }
    }
}

/// Termina las importaciones dinamicas cuyo grafo esta completo.
fn finish_imports(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    loop {
        let list = std::mem::take(&mut cx.page.borrow_mut().scripts.modules.imports);
        if list.is_empty() {
            return Ok(());
        }
        for (promise, r) in list {
            let r = r.map_err(|f| fail_value(cx, rt, &f));
            let p = promise.get(rt);
            if let Err(e) = rt.finish_dynamic_import(p, r) {
                let v = cx.jerr(e);
                if cx.is_term(v) {
                    return Err(v);
                }
            }
        }
    }
}

/// Opciones con las que importara un script clasico llamado `name`.
pub(crate) fn note_classic(cx: &Cx, name: &str, n: NodeId) {
    let options = {
        let d = cx.doc();
        let attr = |a: &str| crate::domcore::get_attr(&d, n, a);
        Options {
            nonce: attr("nonce").unwrap_or_default(),
            include: attr("crossorigin").is_some_and(|c| c.eq_ignore_ascii_case("use-credentials")),
            referrer_policy: attr("referrerpolicy").unwrap_or_default(),
            parser_inserted: false,
            worker: false,
        }
    };
    if options.nonce.is_empty() && !options.include && options.referrer_policy.is_empty() {
        return;
    }
    let st = &mut cx.page.borrow_mut().scripts.modules;
    if st.classic.len() < MAX_MODULES {
        st.classic.insert(name.to_string(), Rc::new(options));
    }
}

fn dynamic_import(cx: &Cx, rt: &mut Runtime, d: DynamicImport) {
    let promise = rt.root(d.promise);
    let (base, options) = {
        let p = cx.page.borrow();
        let st = &p.scripts.modules;
        match d.module.and_then(|m| st.info.get(&m)).cloned() {
            // `import()` pide un script (`script-src`), tambien en un worker.
            Some((base, o)) => (Some(base), Rc::new(Options { parser_inserted: false, worker: false, ..(*o).clone() })),
            None => {
                // Los scripts en linea llevan por nombre la URL del documento: su base es la de este.
                let own = Some(d.referrer.as_str()).filter(|r| *r != p.url.as_str());
                (
                    own.and_then(|r| Url::parse(r).ok()).filter(|u| matches!(u.scheme(), "http" | "https" | "file")),
                    st.classic.get(&d.referrer).cloned().unwrap_or_default(),
                )
            }
        }
    };
    let base = base.unwrap_or_else(|| crate::page::base_url(cx));
    let url = match d.module_type.as_deref() {
        None | Some("json") => resolve(cx, &d.specifier, &base),
        Some(t) => Err(format!("\"{t}\" is not a valid module type.")),
    };
    match url {
        Ok(u) => {
            let e = fetch_entry(cx, &u, d.module_type.is_some(), options, None, 0);
            let g = new_graph(cx);
            start(cx, rt, g, e, Waiting::Import(promise));
        }
        Err(msg) => cx.page.borrow_mut().scripts.modules.imports.push((promise, Err(Fail::Fetch(msg)))),
    }
    if !cx.page.borrow().scripts.modules.imports.is_empty() {
        // Ya estaba cargado (o no se puede): termina en cuanto acabe el script en curso.
        let cx2 = cx.self_rc();
        let f = rt.new_function("", 0, move |rt, _| {
            finish_imports(&cx2, rt)?;
            Ok(Value::UNDEFINED)
        });
        rt.enqueue_microtask(f);
    }
}

/// Atiende en el realm activo `import()` e `import.meta` con la ventana `cx`.
#[doc(hidden)] // para rsm-webapi-frames
pub fn install(cx: &Cx, rt: &mut Runtime) {
    let c = cx.self_rc();
    rt.set_dynamic_import_hook(move |rt, d| dynamic_import(&c, rt, d));
    let c = cx.self_rc();
    rt.set_import_meta_hook(move |rt, m, meta| {
        let Some((base, _)) = c.page.borrow().scripts.modules.info.get(&m).cloned() else { return };
        let root = rt.root(meta);
        let Ok(url) = rt.string(base.as_str()) else { return };
        let _ = rt.define_property(root.get(rt), "url", url, true);
        let c2 = c.clone();
        let resolve_fn = rt.new_function("resolve", 1, move |rt, call| {
            let spec = rt.value_to_string(call.arg(0)).map_err(|e| c2.jerr(e))?;
            match resolve(&c2, &spec, &base) {
                Ok(u) => Ok(rt.string(u.as_str())?),
                Err(msg) => Err(rt.new_error(ErrorType::TypeError, &msg)),
            }
        });
        let _ = rt.define_property(root.get(rt), "resolve", resolve_fn, true);
    });
}

// ---- red ----

fn essence(content_type: &str) -> String {
    content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
}

/// Si `id` es la descarga de un modulo: si es JSON.
#[doc(hidden)] // interno de rsm-webapi
pub fn transfer_is_json(cx: &Cx, id: RequestId) -> Option<bool> {
    let p = cx.page.borrow();
    let t = p.scripts.modules.transfers.get(&id)?;
    p.scripts.modules.entries.get(t.entry).map(|e| e.json)
}

/// Cabecera de una respuesta: devuelve si era de un modulo.
#[doc(hidden)] // interno de rsm-webapi
pub fn fetch_head(cx: &Cx, id: RequestId, head: &ResponseHead) -> bool {
    // Tras una redireccion, la URL final tiene que estar permitida (`script-src`, o
    // `connect-src` si es JSON) antes de evaluar nada.
    let who = {
        let p = cx.page.borrow();
        let st = &p.scripts.modules;
        st.transfers.get(&id).and_then(|t| st.entries.get(t.entry)).map(|e| (e.json, e.options.worker.then_some(e.depth), e.options.nonce.clone()))
    };
    let Some((json, worker, nonce)) = who else { return false };
    let blocked = head.redirected
        && !head.url.is_empty()
        && Url::parse(&head.url).is_ok_and(|u| match (json, worker) {
            (true, _) => !crate::csp::check_connect(cx, &u),
            (false, Some(0)) => !crate::csp::check_worker_redirect(cx, &u),
            (false, Some(_)) => !crate::csp::check_worker_import(cx, &u, true),
            (false, None) => !crate::csp::check_script_redirect(cx, &head.url, &nonce),
        });
    let mut p = cx.page.borrow_mut();
    let Some(t) = p.scripts.modules.transfers.get_mut(&id) else { return false };
    // Negada: como una respuesta de error.
    t.status = if blocked { 0 } else { head.status };
    t.mime = head.headers.iter().find(|h| h.0.eq_ignore_ascii_case("content-type")).map(|h| essence(&h.1)).unwrap_or_default();
    if !head.url.is_empty() {
        t.url = head.url.clone();
    }
    true
}
#[doc(hidden)] // interno de rsm-webapi
pub fn fetch_data(cx: &Cx, id: RequestId, data: &[u8]) -> bool {
    let mut p = cx.page.borrow_mut();
    let st = &mut p.scripts.modules;
    let Some(t) = st.transfers.get_mut(&id) else { return false };
    if t.too_big || t.bytes.len() + data.len() > MAX_MODULE_BYTES || st.bytes + data.len() > MAX_MODULE_TOTAL_BYTES {
        t.too_big = true;
        t.bytes = Vec::new();
    } else {
        st.bytes += data.len();
        t.bytes.extend_from_slice(data);
    }
    true
}
#[doc(hidden)] // interno de rsm-webapi
pub fn fetch_done(cx: &Cx, rt: &mut Runtime, id: RequestId, ok: bool) -> Res<bool> {
    let Some(t) = cx.page.borrow_mut().scripts.modules.transfers.remove(&id) else { return Ok(false) };
    let json = cx.page.borrow().scripts.modules.entries[t.entry].json;
    let mime_ok =
        if json { t.mime.ends_with("+json") || matches!(t.mime.as_str(), "application/json" | "text/json") } else { crate::scripts::is_js_mime(&t.mime) };
    let problem = if t.too_big {
        Some(format!("Module '{}' was not loaded: it exceeds the size limits.", t.url))
    } else if !ok || !(200..300).contains(&t.status) {
        Some(format!("Failed to fetch module '{}'{}.", t.url, if ok { format!(" (status {})", t.status) } else { String::new() }))
    } else if !mime_ok {
        Some(format!("Failed to load module script '{}': the server responded with a MIME type of \"{}\".", t.url, t.mime))
    } else {
        None
    };
    let base = Url::parse(&t.url).unwrap_or_else(|_| crate::page::base_url(cx));
    let load = match problem {
        Some(msg) => {
            cx.console(ConsoleLevel::Error, &msg);
            // Se olvida la entrada: otra importacion podra reintentarlo.
            cx.page.borrow_mut().scripts.modules.map.retain(|_, e| *e != t.entry);
            Load::Failed(Fail::Fetch(msg))
        }
        None if !json
            && t.bytes.len() >= crate::scripts::OFF_THREAD_BYTES
            && let Some(ctx) = crate::scripts::off_thread(cx) =>
        {
            // Se compila en otro hilo; el grafo sigue en `compiled`.
            let (entry, url, bytes, limits) = (t.entry, base.as_str().to_string(), t.bytes, rt.limits().clone());
            let compile = move || {
                let text: Vec<u16> = String::from_utf8_lossy(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes)).encode_utf16().collect();
                drop(bytes);
                let p = rsm_js::Prepared::module(text, &url, &limits);
                crate::scripts::Done::Module(entry, url, p)
            };
            if crate::scripts::spawn_compile(cx, ctx, compile) {
                return Ok(true);
            }
            Load::Failed(Fail::Fetch(String::new()))
        }
        None => {
            let text = String::from_utf8_lossy(t.bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&t.bytes)).into_owned();
            drop(t.bytes);
            compile(cx, rt, t.entry, &text, base)
        }
    };
    settle(cx, rt, t.entry, load)?;
    finish_imports(cx, rt)?;
    crate::scripts::run_ready(cx, rt)?;
    Ok(true)
}
/// Peticiones de modulos en curso.
#[doc(hidden)] // interno de rsm-webapi
pub fn requests(cx: &Cx) -> Vec<RequestId> {
    cx.page.borrow().scripts.modules.transfers.keys().copied().collect()
}
