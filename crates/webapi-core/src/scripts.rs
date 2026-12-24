//! Scripts: preparacion, orden (`async`, `defer`, bloqueantes del parser, insertados
//! por el DOM), `currentScript`, `document.write` y CSP. Los modulos comparten estas listas;
//! su carga esta en [`crate::modules`].

use crate::bind::*;
use crate::csp::{Kind, Policy, Trusted, trusted_peek, trusted_text};
use crate::cx::{Cx, Res, UNDEF};
use crate::events::{self, Tgt};
use crate::exc::dom_err;
use crate::host::{ConsoleLevel, Destination, FetchRequest, Priority, RequestId};
use crate::modules::{self, Fail};
use rsm_dom::{Namespace, NodeData, NodeId};
use rsm_js::{CallInfo, HostResult, ModuleId, Prepared, Rooted, Runtime, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Bytes maximos de un script externo.
pub const MAX_SCRIPT_BYTES: usize = 64 << 20;
/// Desde este tamano, un script externo se decodifica y compila en un hilo de compilacion
/// mientras la pagina sigue con lo suyo; los pequenos no compensan el viaje.
pub(crate) const OFF_THREAD_BYTES: usize = 4 << 10;

/// Lo que termino de compilarse en otro hilo: un script clasico (por su peticion) o un modulo
/// (su entrada y su URL).
#[doc(hidden)] // interno de rsm-webapi
pub enum Done {
    Script(RequestId, Prepared),
    Module(usize, String, Prepared),
}

/// Compilaciones terminadas en otros hilos que aun no recogio la pagina.
pub(crate) type Compiled = Arc<Mutex<Vec<Done>>>;

#[doc(hidden)] // interno de rsm-webapi
pub struct Pending {
    pub node: Rooted,
    pub url: String,
    pub source: Option<String>,
    pub failed: bool,
    pub request: Option<RequestId>,
    /// Script de modulo: su grafo y, cuando `source` ya no es `None`, en que acabo.
    pub module: Option<(u32, Result<ModuleId, Fail>)>,
    /// Codigo ya compilado en otro hilo (entonces `source` queda vacio).
    pub prepared: Option<Prepared>,
}

#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct ScriptState {
    pub policies: Vec<Policy>,
    pub current: Option<NodeId>,
    pub blocking: Option<Pending>,
    pub defer: Vec<Pending>,
    pub in_order: Vec<Pending>,
    pub async_set: Vec<Pending>,
    /// Peticion -> (bytes recibidos, charset de la respuesta, estado HTTP).
    /// Descargas de scripts clasicos: cuerpo, `charset`, estado y el nonce del elemento (para
    /// comprobar la URL final tras una redireccion).
    pub fetches: HashMap<RequestId, (Vec<u8>, Option<String>, u16, String)>,
    pub modules: crate::modules::State,
    /// Elementos `<script type=module>` preparados.
    pub module_nodes: Vec<NodeId>,
    /// Compilaciones en otros hilos: las terminadas y cuantas faltan.
    pub compiled: Compiled,
    pub compiling: usize,
    pub parsing: bool,
    pub dcl_fired: bool,
    /// `window.stop()` corto el analisis: `document.write` y `document.open` quedan sin efecto.
    pub aborted: bool,
    pub write_depth: u32,
    /// Lo que escribe un script externo o de modulo sin punto de insercion se ignora.
    pub ignore_writes: u32,
    /// `document.open()` abrio el documento y aun no se ha cerrado.
    pub reopened: bool,
    /// El documento escrito es el de una URL `javascript:`: el `load` de su elemento lo da quien
    /// cargo el marco, no el cierre del documento.
    pub no_frame_load: bool,
}

impl ScriptState {
    /// El grafo `g` de un script de modulo ha terminado.
    pub fn module_ready(&mut self, g: u32, outcome: Result<ModuleId, Fail>) {
        let all = self.defer.iter_mut().chain(&mut self.in_order).chain(&mut self.async_set);
        for s in all {
            if let Some(m) = s.module.as_mut().filter(|m| m.0 == g) {
                m.1 = outcome;
                s.source = Some(String::new());
                return;
            }
        }
    }
    /// Scripts que aun no se ejecutaron, contando lo que se compila en otros hilos.
    pub fn pending_count(&self) -> usize {
        self.blocking.is_some() as usize + self.defer.len() + self.in_order.len() + self.async_set.len() + self.compiling
    }
}

/// Compilar WebAssembly (`'wasm-unsafe-eval'` o `'unsafe-eval'` en `script-src`). Si no se permite, lo
/// avisa en la consola.
#[doc(hidden)] // interno de rsm-webapi
pub fn wasm_allowed(cx: &Cx) -> bool {
    // Como `eval`: avisa de cada politica que lo niega y solo bloquean las que no son de solo aviso.
    crate::csp::check(cx, "script-src", "wasm-eval", |p| p.allows_wasm())
}
fn csp_inline(cx: &Cx, kind: Kind, nonce: &str, source: &str) -> bool {
    // Los hashes necesitan al integrador: se decide primero, se avisa despues.
    let policies = cx.page.borrow().scripts.policies.clone();
    let oks: Vec<bool> = {
        let mut h = cx.host();
        policies.iter().map(|p| p.allows_inline(kind, nonce, source, &mut **h)).collect()
    };
    let mut it = oks.into_iter();
    let directive = if kind == Kind::Attribute { "script-src-attr" } else { "script-src-elem" };
    crate::csp::check(cx, directive, "inline", |_| it.next().unwrap_or(true))
}
pub(crate) fn inline_handler_allowed(cx: &Cx, _rt: &mut Runtime, _el: Option<NodeId>, code: &str) -> Res<bool> {
    Ok(csp_inline(cx, Kind::Attribute, "", code))
}

/// Tipos MIME de JavaScript.
pub(crate) fn is_js_mime(t: &str) -> bool {
    const JS: &[&str] = &[
        "application/ecmascript",
        "application/javascript",
        "application/x-ecmascript",
        "application/x-javascript",
        "text/ecmascript",
        "text/javascript",
        "text/javascript1.0",
        "text/javascript1.1",
        "text/javascript1.2",
        "text/javascript1.3",
        "text/javascript1.4",
        "text/javascript1.5",
        "text/jscript",
        "text/livescript",
        "text/x-ecmascript",
        "text/x-javascript",
    ];
    JS.contains(&t)
}

fn script_type(cx: &Cx, n: NodeId) -> Option<&'static str> {
    let d = cx.doc();
    let ty = crate::domcore::get_attr(&d, n, "type");
    let lang = crate::domcore::get_attr(&d, n, "language");
    let t = match (ty, lang) {
        (Some(t), _) if !t.trim().is_empty() => t.trim().to_ascii_lowercase(),
        (None, Some(l)) if !l.is_empty() => format!("text/{}", l.to_ascii_lowercase()),
        _ => return Some("classic"),
    };
    if is_js_mime(&t) {
        Some("classic")
    } else if t == "module" {
        Some("module")
    } else if t == "importmap" {
        Some("importmap")
    } else {
        None
    }
}

/// Un `<script>` quedo conectado (o recibio `src` o texto): "prepare the script element".
pub(crate) fn on_connected(cx: &Cx, rt: &mut Runtime, n: NodeId) -> Res<()> {
    let flags = cx.s.borrow().node_extra.get(&n).map(|x| x.script).unwrap_or_default();
    if flags.already_started || flags.parser_inserted {
        return Ok(());
    }
    prepare(cx, rt, n, false)?;
    Ok(())
}

/// Resultado de preparar un script del parser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptOutcome {
    /// Ejecutado, descartado o diferido: el parser sigue.
    Continue,
    /// Script externo bloqueante: el parser debe esperar a
    /// [`crate::Window::blocking_script_ready`].
    Blocking,
}

/// "prepare the script element". `parser` indica si lo inserto el parser.
#[doc(hidden)] // interno de rsm-webapi
pub fn prepare(cx: &Cx, rt: &mut Runtime, n: NodeId, parser: bool) -> Res<ScriptOutcome> {
    {
        let d = cx.doc();
        if d.element(n).is_none_or(|e| !e.is_script()) {
            return Ok(ScriptOutcome::Continue);
        }
    }
    // En SVG el codigo de fuera lo dice `href` (o `xlink:href`), no `src`, y no hay `defer`.
    let svg = cx.doc().element(n).is_some_and(|e| e.namespace == Namespace::Svg);
    let (src, text, connected) = {
        let d = cx.doc();
        let src = if svg {
            crate::domcore::get_attr(&d, n, "href").or_else(|| crate::element::find_attr(&d, n, "xlink:href").map(|a| a.value.to_string()))
        } else {
            crate::domcore::get_attr(&d, n, "src")
        };
        (src, crate::domcore::child_text(&d, n), d.is_connected(n))
    };
    let has_src = src.is_some();
    // El texto que deja el analizador es de confianza.
    if parser && !has_src {
        keep_script_text(cx, n, &text);
    }
    // Trusted Types: uno que no llego por sus sumideros pasa por la politica `default`, antes de
    // mirar si esta vacio y de que tipo es (la politica puede cambiar las dos cosas).
    let (mut text, mut connected) = (text, connected);
    if !has_src
        && !parser
        && connected
        && crate::csp::requires_trusted(cx)
        && cx.s.borrow().node_extra.get(&n).is_none_or(|x| !x.script.already_started && x.script_text.as_deref().unwrap_or("") != text.as_str())
    {
        let sink = if svg { "SVGScriptElement text" } else { "HTMLScriptElement text" };
        let v = rt.string(&text)?;
        match trusted_text(cx, rt, v, Trusted::Script, sink) {
            Ok(trusted) => {
                keep_script_text(cx, n, &trusted);
                text = trusted;
                connected = cx.doc().is_connected(n);
            }
            Err(e) if cx.is_term(e) => return Err(e),
            Err(_) => {
                cx.console(ConsoleLevel::Error, "This document requires 'TrustedScript' assignment: the script was not executed.");
                return Ok(ScriptOutcome::Continue);
            }
        }
    }
    if !has_src && text.is_empty() || !connected {
        // Un script vacio del parser deja de ser "del parser" (el estandar le quita su documento
        // del parser): si despues recibe texto por el DOM, se ejecuta, como en Chrome.
        if parser && let Some(x) = cx.s.borrow_mut().node_extra.get_mut(&n) {
            x.script.parser_inserted = false;
        }
        return Ok(ScriptOutcome::Continue);
    }
    let Some(ty) = script_type(cx, n) else {
        // Uno del parser con un tipo que no se ejecuta tambien deja de ser suyo.
        if parser && let Some(x) = cx.s.borrow_mut().node_extra.get_mut(&n) {
            x.script.parser_inserted = false;
        }
        return Ok(ScriptOutcome::Continue);
    };
    {
        let mut s = cx.s.borrow_mut();
        let x = s.node_extra.entry(n).or_default();
        if x.script.already_started {
            return Ok(ScriptOutcome::Continue);
        }
        x.script.already_started = true;
    }
    if ty == "classic" && crate::domcore::has_attr(&cx.doc(), n, "nomodule") {
        return Ok(ScriptOutcome::Continue);
    }
    if ty == "importmap" && has_src {
        cx.console(ConsoleLevel::Error, "External import maps are not supported.");
        crate::eventloop::queue_fire(cx, rt, Tgt::Node(n), "error", false, false)?;
        return Ok(ScriptOutcome::Continue);
    }
    let (nonce, is_async, defer, non_blocking) = {
        let d = cx.doc();
        let s = cx.s.borrow();
        let x = s.node_extra.get(&n).map(|x| x.script).unwrap_or_default();
        (
            crate::domcore::get_attr(&d, n, "nonce").unwrap_or_default(),
            crate::domcore::has_attr(&d, n, "async"),
            !svg && crate::domcore::has_attr(&d, n, "defer"),
            !parser && !x.non_blocking_cleared(),
        )
    };
    // El sitio de un guion que inserta otro es el de este; el del analizador no tiene pila.
    let mark = crate::csp::mark(cx);
    if !has_src {
        let allowed = csp_inline(cx, Kind::Element, &nonce, &text);
        crate::csp::locate(cx, rt, mark);
        if !allowed {
            return Ok(ScriptOutcome::Continue);
        }
        // Las pilas del guion de la red cuentan desde el principio del documento.
        let at = match &*cx.doc.borrow() {
            crate::cx::DocSlot::Parsing(p) if parser => p.script_position(n),
            _ => None,
        };
        rt.set_source_origin(at);
        let run = match ty {
            "module" => prepare_module(cx, rt, n, parser, Err(&text)),
            "importmap" => modules::register_import_map(cx, rt, &text),
            // El que inserta el analizador no tiene codigo debajo, salvo `document.write`.
            _ => execute_with(cx, rt, n, &text, None, None, parser),
        };
        rt.set_source_origin(None);
        run?;
        return Ok(ScriptOutcome::Continue);
    }
    let src = src.unwrap_or_default();
    let w = cx.wrap(rt, n)?;
    let Some(url) = crate::page::resolve(cx, &src).filter(|_| !src.is_empty()) else {
        crate::eventloop::queue_fire(cx, rt, Tgt::Node(n), "error", false, false)?;
        return Ok(ScriptOutcome::Continue);
    };
    if ty == "module" {
        prepare_module(cx, rt, n, parser, Ok(&url))?;
        return Ok(ScriptOutcome::Continue);
    }
    let doc_url = crate::page::policy_url(cx);
    let csp_ok = crate::csp::check(cx, "script-src-elem", url.as_str(), |p| p.allows_url(&url, &doc_url, &nonce, parser));
    crate::csp::locate(cx, rt, mark);
    if !csp_ok {
        crate::eventloop::queue_fire(cx, rt, Tgt::Node(n), "error", false, false)?;
        return Ok(ScriptOutcome::Continue);
    }
    let cors = crate::domcore::get_attr(&cx.doc(), n, "crossorigin");
    // Como Chrome: el que detiene al analizador va como siempre; `async`, `defer` y los
    // insertados por otro script, detras.
    let hint = Priority::hint(crate::domcore::get_attr(&cx.doc(), n, "fetchpriority").as_deref());
    let priority = hint.unwrap_or(if parser && !is_async && !defer { Priority::Auto } else { Priority::Low });
    let req = FetchRequest {
        url: url.as_str().to_string(),
        method: "GET".into(),
        headers: Vec::new(),
        body: None,
        files: Vec::new(),
        mode: if cors.is_some() { "cors".into() } else { "no-cors".into() },
        // Sin `crossorigin`, con cookies tambien de otro origen, como una imagen o una hoja de estilo
        // (peticion potencialmente CORS en el estado "No CORS"); `anonymous`, solo del mismo origen.
        credentials: if cors.as_deref().is_none_or(|c| c.eq_ignore_ascii_case("use-credentials")) { "include".into() } else { "same-origin".into() },
        cache: "default".into(),
        redirect: "follow".into(),
        referrer_policy: crate::domcore::get_attr(&cx.doc(), n, "referrerpolicy").unwrap_or_default(),
        integrity: crate::domcore::get_attr(&cx.doc(), n, "integrity").unwrap_or_default(),
        keepalive: false,
        destination: Destination::Script,
        csp_src: crate::csp::script_lists(cx, &nonce),
        paced: false,
        priority,
        progress: false,
    };
    let id = cx.host().fetch(req);
    let pending = Pending { node: rt.root(w), url: url.as_str().to_string(), source: None, failed: id.is_none(), request: id, module: None, prepared: None };
    if let Some(id) = id {
        (crate::areas::areas().perf_request)(cx, rt, id, url.as_str(), "script")?;
        cx.page.borrow_mut().scripts.fetches.insert(id, (Vec::new(), None, 0, nonce.clone()));
    }
    let mut p = cx.page.borrow_mut();
    let st = &mut p.scripts;
    if parser && defer && !is_async {
        st.defer.push(pending);
        return Ok(ScriptOutcome::Continue);
    }
    if parser && !is_async {
        st.blocking = Some(pending);
        return Ok(ScriptOutcome::Blocking);
    }
    if !parser && !is_async && !non_blocking {
        st.in_order.push(pending);
    } else {
        st.async_set.push(pending);
    }
    drop(p);
    if id.is_none() {
        // Sin red: el script falla y se informa en una tarea.
        crate::eventloop::queue_task(cx, Box::new(run_ready));
    }
    Ok(ScriptOutcome::Continue)
}

/// Script de modulo, con su URL o (en `Err`) su texto: se pone en la lista que le toca y
/// empieza a cargar su grafo. Nunca detiene al parser.
fn prepare_module(cx: &Cx, rt: &mut Runtime, n: NodeId, parser: bool, source: Result<&rsm_url::Url, &str>) -> Res<()> {
    let w = cx.wrap(rt, n)?;
    let (options, integrity, is_async) = {
        let d = cx.doc();
        let attr = |a: &str| crate::domcore::get_attr(&d, n, a);
        let options = modules::Options {
            nonce: attr("nonce").unwrap_or_default(),
            include: attr("crossorigin").is_some_and(|c| c.eq_ignore_ascii_case("use-credentials")),
            referrer_policy: attr("referrerpolicy").unwrap_or_default(),
            parser_inserted: parser,
            worker: false,
        };
        (options, attr("integrity"), crate::domcore::has_attr(&d, n, "async"))
    };
    let g = modules::new_graph(cx);
    let pending = Pending {
        node: rt.root(w),
        url: source.map_or_else(|_| String::new(), |u| u.as_str().to_string()),
        source: None,
        failed: false,
        request: None,
        module: Some((g, Err(Fail::Fetch(String::new())))),
        prepared: None,
    };
    let ordered = cx.s.borrow().node_extra.get(&n).is_some_and(|x| x.script.non_blocking_cleared());
    {
        let mut p = cx.page.borrow_mut();
        let st = &mut p.scripts;
        st.module_nodes.push(n);
        if is_async || !parser && !ordered {
            st.async_set.push(pending);
        } else if parser {
            st.defer.push(pending);
        } else {
            st.in_order.push(pending);
        }
    }
    match source {
        Ok(u) => modules::start_external(cx, rt, g, u, options, integrity),
        Err(text) => modules::start_inline(cx, rt, g, text, options),
    }
    // Puede que no falte nada por descargar: se ejecuta en una tarea.
    crate::eventloop::queue_task(cx, Box::new(run_ready));
    Ok(())
}

impl crate::obj::ScriptFlags {
    /// `async` implicito retirado (el script pidio `async = false`).
    pub(crate) fn non_blocking_cleared(&self) -> bool {
        self.non_blocking
    }
}

/// Ejecuta un script clasico con `currentScript` apuntando al elemento (`null` en un arbol de
/// sombra). Con `prepared`, el codigo ya compilado en otro hilo. `top`: lo lanza el analizador
/// o la cola de scripts, no una llamada de otro codigo.
fn execute_with(cx: &Cx, rt: &mut Runtime, n: NodeId, source: &str, url: Option<&str>, prepared: Option<Prepared>, top: bool) -> Res<()> {
    if !cx.doc().is_connected(n) {
        return Ok(());
    }
    let prev = cx.page.borrow().scripts.current;
    let shadowed = cx.doc().containing_shadow_root(n).is_some();
    cx.page.borrow_mut().scripts.current = (!shadowed).then_some(n);
    let name = match url {
        Some(u) => u.to_string(),
        None => cx.page.borrow().url.as_str().to_string(),
    };
    modules::note_classic(cx, &name, n);
    let r = match prepared {
        Some(p) => {
            let r = rt.run_prepared(p);
            report(cx, rt, r)
        }
        None => run_source(cx, rt, source, &name),
    };
    // Las microtareas de un script sin nada debajo corren antes de soltar `currentScript`.
    let r = if top && prev.is_none() { r.and_then(|()| checkpoint(cx, rt)) } else { r };
    cx.page.borrow_mut().scripts.current = prev;
    r?;
    if url.is_some() {
        events::fire(cx, rt, Tgt::Node(n), "load", false, false, true)?;
    }
    Ok(())
}

/// Evalua codigo de script; las excepciones se informan.
#[doc(hidden)] // interno de rsm-webapi
pub fn run_source(cx: &Cx, rt: &mut Runtime, source: &str, name: &str) -> Res<()> {
    let r = rt.eval(source, name);
    report(cx, rt, r)
}

/// Informa de la excepcion de un script, si la hubo.
fn report(cx: &Cx, rt: &mut Runtime, r: Result<Value, rsm_js::JsError>) -> Res<()> {
    match r {
        Ok(_) => Ok(()),
        Err(e) => {
            let v = cx.jerr(e);
            if cx.is_term(v) {
                return Err(v);
            }
            events::report_exception(cx, rt, v)
        }
    }
}

#[doc(hidden)] // interno de rsm-webapi
pub fn decode(bytes: &[u8], charset: Option<&str>, attr: Option<&str>) -> String {
    use rsm_html::encoding::{Decoder, Encoding, sniff_bom};
    let (enc, skip) = match sniff_bom(bytes) {
        Some((e, n)) => (e, n),
        None => {
            let e = charset.or(attr).and_then(|c| Encoding::for_label(c.trim().as_bytes())).unwrap_or(Encoding::Utf8);
            (e, 0)
        }
    };
    let mut d = Decoder::new(enc);
    let mut out = String::new();
    d.decode(&bytes[skip..], true, &mut out);
    out
}

/// Respuesta de red para un script: devuelve si la peticion era de un script.
#[doc(hidden)] // interno de rsm-webapi
pub fn fetch_head(cx: &Cx, id: RequestId, status: u16, content_type: Option<&str>, final_url: Option<&str>) -> bool {
    // Tras una redireccion (tambien la de una precarga que el elemento adopto), la URL final
    // tiene que estar permitida antes de ejecutar nada.
    let nonce = cx.page.borrow().scripts.fetches.get(&id).map(|f| f.3.clone());
    let blocked = match (nonce, final_url) {
        (Some(nonce), Some(u)) => !crate::csp::check_script_redirect(cx, u, &nonce),
        _ => false,
    };
    let mut p = cx.page.borrow_mut();
    match p.scripts.fetches.get_mut(&id) {
        Some(f) => {
            // Negada: como una respuesta de error (el elemento recibe `error`).
            f.2 = if blocked { u16::MAX } else { status };
            f.1 = content_type.and_then(|ct| ct.split(';').find_map(|x| x.trim().strip_prefix("charset=").map(|c| c.trim_matches('"').to_string())));
            true
        }
        None => false,
    }
}
#[doc(hidden)] // interno de rsm-webapi
pub fn fetch_data(cx: &Cx, id: RequestId, data: &[u8]) -> bool {
    let mut p = cx.page.borrow_mut();
    match p.scripts.fetches.get_mut(&id) {
        Some(f) => {
            if f.0.len() + data.len() <= MAX_SCRIPT_BYTES {
                f.0.extend_from_slice(data);
            } else {
                f.2 = 0;
            }
            true
        }
        None => false,
    }
}
#[doc(hidden)] // interno de rsm-webapi
pub fn fetch_done(cx: &Cx, rt: &mut Runtime, id: RequestId, ok: bool) -> Res<bool> {
    let Some((bytes, charset, status, _)) = cx.page.borrow_mut().scripts.fetches.remove(&id) else { return Ok(false) };
    let good = ok && (status == 0 || (200..300).contains(&status));
    let (bytes, charset) = match good && bytes.len() >= OFF_THREAD_BYTES {
        true => match compile_off_thread(cx, rt, id, bytes, charset) {
            Ok(()) => return Ok(true),
            Err(back) => back,
        },
        false => (bytes, charset),
    };
    {
        // Sin `charset` en la respuesta vale el atributo `charset` del elemento y, si no, la
        // codificacion del documento.
        let doc_charset = crate::page::doc_encoding(cx).name().to_string();
        let mut p = cx.page.borrow_mut();
        let st = &mut p.scripts;
        let all = st.blocking.iter_mut().chain(st.defer.iter_mut()).chain(st.in_order.iter_mut()).chain(st.async_set.iter_mut());
        for s in all {
            if s.request == Some(id) {
                if good {
                    let v = s.node.get(rt);
                    let own = cx.node_of(rt, v).and_then(|n| cx.doc().attr(n, "charset").map(str::to_string));
                    let attr = own.filter(|c| rsm_html::encoding::Encoding::for_label(c.trim().as_bytes()).is_some()).unwrap_or_else(|| doc_charset.clone());
                    s.source = Some(decode(&bytes, charset.as_deref(), Some(&attr)));
                } else {
                    s.failed = true;
                }
            }
        }
    }
    run_ready(cx, rt)?;
    Ok(true)
}

/// Lo necesario para compilar en otro hilo, si este contexto puede: una ventana (no un worker,
/// que no recoge lo compilado) con servicios para otros hilos y hilos de compilacion.
pub(crate) fn off_thread(cx: &Cx) -> Option<(Arc<dyn crate::host::ThreadServices>, Compiled)> {
    if crate::worker::thread_services(cx).is_some() || !rsm_js::compile_threads() {
        return None;
    }
    let services = cx.host().thread_services()?;
    Some((services, cx.page.borrow().scripts.compiled.clone()))
}

/// Ejecuta `compile` en un hilo de compilacion; lo que da queda para [`pump_compiled`]. Las
/// funciones aplazadas no se compilan alli por adelantado (`Prepared::lazy_work`): en GitHub o
/// DuckDuckGo quitaba de 50 a 150 ms al hilo de la pagina, pero dejaba 7-10 MB mas de memoria
/// privada en el renderer, aun soltando lo no usado. Devuelve `false` si los hilos dejaron de existir.
pub(crate) fn spawn_compile(
    cx: &Cx,
    (services, compiled): (Arc<dyn crate::host::ThreadServices>, Compiled),
    compile: impl FnOnce() -> Done + Send + 'static,
) -> bool {
    let job = move || {
        let done = compile();
        if let Ok(mut d) = compiled.lock() {
            d.push(done);
        }
        services.wake();
    };
    // Lo de un documento que no se ve (pestana de fondo, marco oculto) no compite con lo demas.
    let ok = if cx.wk.on_screen.load(std::sync::atomic::Ordering::Relaxed) {
        rsm_js::spawn_compile(Box::new(job))
    } else {
        rsm_js::spawn_background_compile(Box::new(job))
    };
    if ok {
        cx.page.borrow_mut().scripts.compiling += 1;
    }
    ok
}

/// Decodifica y compila en un hilo de compilacion el script de la peticion `id`, si lo espera un
/// solo elemento: hasta que termine, el script no esta listo. Si no se puede, devuelve los datos.
fn compile_off_thread(cx: &Cx, rt: &mut Runtime, id: RequestId, bytes: Vec<u8>, charset: Option<String>) -> Result<(), (Vec<u8>, Option<String>)> {
    let doc_charset = crate::page::doc_encoding(cx).name().to_string();
    let (url, node) = {
        let p = cx.page.borrow();
        let st = &p.scripts;
        let mut waiting = st.blocking.iter().chain(&st.defer).chain(&st.in_order).chain(&st.async_set).filter(|s| s.request == Some(id));
        match (waiting.next(), waiting.next()) {
            (Some(s), None) => (s.url.clone(), s.node.get(rt)),
            _ => return Err((bytes, charset)),
        }
    };
    // Sin `charset` en la respuesta, el del elemento o la codificacion del documento (como en el hilo principal).
    let own = cx.node_of(rt, node).and_then(|n| cx.doc().attr(n, "charset").map(str::to_string));
    let attr = own.filter(|c| rsm_html::encoding::Encoding::for_label(c.trim().as_bytes()).is_some()).unwrap_or(doc_charset);
    let Some(ctx) = off_thread(cx) else { return Err((bytes, charset)) };
    let limits = rt.limits().clone();
    let compile = move || {
        let text: Vec<u16> = decode(&bytes, charset.as_deref(), Some(&attr)).encode_utf16().collect();
        drop(bytes);
        Done::Script(id, Prepared::script(text, &url, &limits))
    };
    if !spawn_compile(cx, ctx, compile) {
        // Los hilos de compilacion dejaron de existir: el script no llegara.
        let mut p = cx.page.borrow_mut();
        let st = &mut p.scripts;
        let all = st.blocking.iter_mut().chain(st.defer.iter_mut()).chain(st.in_order.iter_mut()).chain(st.async_set.iter_mut());
        all.filter(|s| s.request == Some(id)).for_each(|s| s.failed = true);
    }
    Ok(())
}

/// Recoge lo que termino de compilarse en otros hilos: los scripts clasicos quedan listos y se
/// ejecutan en una tarea los que puedan (el bloqueante lo ejecuta el integrador); cada modulo
/// sigue con su grafo en una tarea. Devuelve si habia algo.
#[doc(hidden)] // interno de rsm-webapi
pub fn pump_compiled(cx: &Cx) -> bool {
    let done = {
        let p = cx.page.borrow();
        if p.scripts.compiling == 0 {
            return false;
        }
        p.scripts.compiled.lock().map(|mut d| std::mem::take(&mut *d)).unwrap_or_default()
    };
    if done.is_empty() {
        return false;
    }
    let mut scripts = false;
    {
        let mut p = cx.page.borrow_mut();
        p.scripts.compiling = p.scripts.compiling.saturating_sub(done.len());
    }
    for d in done {
        match d {
            Done::Script(id, prepared) => {
                let mut p = cx.page.borrow_mut();
                let st = &mut p.scripts;
                let all = st.blocking.iter_mut().chain(st.defer.iter_mut()).chain(st.in_order.iter_mut()).chain(st.async_set.iter_mut());
                if let Some(s) = all.into_iter().find(|s| s.request == Some(id)) {
                    s.source = Some(String::new());
                    s.prepared = Some(prepared);
                    scripts = true;
                }
            }
            Done::Module(entry, url, prepared) => crate::eventloop::queue_task(cx, Box::new(move |cx, rt| modules::compiled(cx, rt, entry, &url, prepared))),
        }
    }
    if scripts {
        crate::eventloop::queue_task(cx, Box::new(run_ready));
    }
    true
}

/// Hay algo compilado en otros hilos esperando a la pagina.
#[doc(hidden)] // interno de rsm-webapi
pub fn has_compiled(cx: &Cx) -> bool {
    let p = cx.page.borrow();
    p.scripts.compiling > 0 && p.scripts.compiled.lock().is_ok_and(|d| !d.is_empty())
}

fn run_pending(cx: &Cx, rt: &mut Runtime, p: Pending) -> Res<()> {
    let w = p.node.get(rt);
    let Some(n) = cx.node_of(rt, w) else { return Ok(()) };
    if p.failed {
        events::fire(cx, rt, Tgt::Node(n), "error", false, false, true)?;
        return Ok(());
    }
    if let Some((_, outcome)) = p.module {
        match outcome {
            Err(Fail::Fetch(_)) => {
                events::fire(cx, rt, Tgt::Node(n), "error", false, false, true)?;
                return Ok(());
            }
            Err(Fail::Error(v)) => {
                let v = v.get(rt);
                events::report_exception(cx, rt, v)?;
            }
            Ok(m) => {
                let prev = cx.page.borrow_mut().scripts.current.take();
                cx.page.borrow_mut().scripts.ignore_writes += 1;
                let r = modules::run(cx, rt, m);
                cx.page.borrow_mut().scripts.ignore_writes -= 1;
                cx.page.borrow_mut().scripts.current = prev;
                r?;
            }
        }
        checkpoint(cx, rt)?;
        if !p.url.is_empty() {
            events::fire(cx, rt, Tgt::Node(n), "load", false, false, true)?;
        }
        return Ok(());
    }
    let src = p.source.unwrap_or_default();
    cx.page.borrow_mut().scripts.ignore_writes += 1;
    let r = execute_with(cx, rt, n, &src, Some(&p.url), p.prepared, true).and_then(|_| checkpoint(cx, rt));
    cx.page.borrow_mut().scripts.ignore_writes -= 1;
    r
}

/// Punto de control de microtareas entre dos scripts de una misma tarea.
#[doc(hidden)] // para rsm-webapi-fullscreen
pub fn checkpoint(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    match rt.run_microtasks() {
        Ok(()) => Ok(()),
        Err(e) => {
            let v = cx.jerr(e);
            if cx.is_term(v) { Err(v) } else { events::report_exception(cx, rt, v) }
        }
    }
}

/// Ejecuta los scripts asincronos y en orden que ya esten listos.
pub(crate) fn run_ready(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    loop {
        let next = {
            let mut p = cx.page.borrow_mut();
            let st = &mut p.scripts;
            if let Some(i) = st.async_set.iter().position(|s| s.source.is_some() || s.failed) {
                Some(st.async_set.remove(i))
            } else if st.in_order.first().is_some_and(|s| s.source.is_some() || s.failed) {
                Some(st.in_order.remove(0))
            } else {
                None
            }
        };
        match next {
            Some(p) => run_pending(cx, rt, p)?,
            None => break,
        }
    }
    try_finish_defer(cx, rt)
}

/// Script bloqueante listo para ejecutarse.
#[doc(hidden)] // interno de rsm-webapi
pub fn blocking_ready(cx: &Cx) -> bool {
    cx.page.borrow().scripts.blocking.as_ref().is_some_and(|s| s.source.is_some() || s.failed)
}
#[doc(hidden)] // interno de rsm-webapi
pub fn has_blocking(cx: &Cx) -> bool {
    cx.page.borrow().scripts.blocking.is_some()
}
#[doc(hidden)] // interno de rsm-webapi
pub fn run_blocking(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    if !blocking_ready(cx) {
        return Ok(());
    }
    let p = cx.page.borrow_mut().scripts.blocking.take();
    if let Some(p) = p {
        run_pending(cx, rt, p)?;
    }
    Ok(())
}

/// Tras terminar el analisis: scripts diferidos y `DOMContentLoaded`.
#[doc(hidden)] // interno de rsm-webapi
pub fn try_finish_defer(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let ready = {
        let p = cx.page.borrow();
        !p.scripts.parsing && !p.scripts.dcl_fired && p.scripts.blocking.is_none() && p.scripts.defer.iter().all(|s| s.source.is_some() || s.failed)
    };
    if !ready {
        return Ok(());
    }
    let list = std::mem::take(&mut cx.page.borrow_mut().scripts.defer);
    for p in list {
        run_pending(cx, rt, p)?;
    }
    cx.page.borrow_mut().scripts.dcl_fired = true;
    let root = cx.doc().root();
    events::fire(cx, rt, Tgt::Node(root), "DOMContentLoaded", true, false, true)?;
    Ok(())
}

/// `window.stop()` durante el analisis (HTML, "abort a parser"): lo que esperaba al analizador ya
/// no corre y no habra `DOMContentLoaded`. Falso si no habia nada que cortar.
#[doc(hidden)] // interno de rsm-webapi
pub fn abort_parser(cx: &Cx) -> bool {
    let mut p = cx.page.borrow_mut();
    let s = &mut p.scripts;
    if !s.parsing || s.reopened {
        return false;
    }
    (s.parsing, s.dcl_fired, s.aborted) = (false, true, true);
    let dropped = (s.blocking.take(), std::mem::take(&mut s.defer));
    drop(p);
    drop(dropped);
    true
}

// ---- document.write y compania ----

fn write(cx: &Cx, rt: &mut Runtime, call: &CallInfo, newline: bool) -> HostResult {
    let doc = crate::node::this_node(cx, rt, call)?;
    if doc != cx.doc().root() {
        return write_secondary(cx, rt, call, doc, newline);
    }
    let text = written_text(cx, rt, call, newline)?;
    html_only(cx, rt, "write")?;
    if cx.page.borrow().scripts.aborted || cx.page.borrow().scripts.write_depth > 32 {
        return UNDEF;
    }
    let put = |cx: &Cx| match &mut *cx.doc.borrow_mut() {
        crate::cx::DocSlot::Parsing(p) => p.write(&text),
        crate::cx::DocSlot::Owned(_) => false,
    };
    // Sin punto de insercion, `write` abre el documento (si se puede) y escribe en el nuevo.
    let ok = put(cx) || cx.page.borrow().scripts.ignore_writes == 0 && (crate::areas::areas().document_open)(cx, rt)? && put(cx);
    if !ok {
        // Sin punto de insercion (documento ya cargado o script asincrono): se ignora.
        cx.console(ConsoleLevel::Warn, "document.write() outside of the parser is ignored.");
        return UNDEF;
    }
    // Lo escrito se analiza en el acto, hasta el punto de insercion: el script que sigue ya
    // lo encuentra en el arbol. Un script en linea escrito asi se ejecuta aqui mismo; uno
    // externo deja el analisis detenido hasta que el integrador lo ejecute.
    cx.page.borrow_mut().scripts.write_depth += 1;
    let r = pump_written(cx, rt);
    cx.page.borrow_mut().scripts.write_depth -= 1;
    r?;
    UNDEF
}
#[doc(hidden)] // para rsm-webapi-frames
pub fn pump_written(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    run_written(cx, rt)?;
    (crate::areas::areas().inner_frame)(cx, rt, None)
}

fn run_written(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    loop {
        if has_blocking(cx) {
            return Ok(());
        }
        // Lo escrito genera registros en el acto, como cualquier cambio del script (tambien si
        // el observador se creo en este mismo script).
        let observed = crate::mutation::any_observer(cx);
        let reopened = cx.page.borrow().scripts.reopened;
        let (ev, list, notes) = match &mut *cx.doc.borrow_mut() {
            crate::cx::DocSlot::Parsing(p) => {
                p.set_record_insertions(observed);
                let ev = p.run();
                // Los avisos del analisis de red los recoge el motor; los del abierto por un script, aqui.
                let notes = if reopened { p.take_notifications() } else { Vec::new() };
                (ev, p.take_insertions(), notes)
            }
            crate::cx::DocSlot::Owned(_) => return Ok(()),
        };
        if reopened {
            (crate::areas::areas().written_nodes)(cx, notes);
        }
        crate::mutation::parser_inserted(cx, rt, list)?;
        let n = match ev {
            rsm_html::ParseEvent::Script(n) => n,
            rsm_html::ParseEvent::Insertions => continue,
            _ => return Ok(()),
        };
        mark_parser_inserted(cx, n);
        if prepare(cx, rt, n, true)? == ScriptOutcome::Blocking {
            return Ok(());
        }
        if let crate::cx::DocSlot::Parsing(p) = &mut *cx.doc.borrow_mut() {
            p.script_finished();
        }
    }
}

pub(crate) fn document_write(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    write(cx, rt, call, false)
}
pub(crate) fn document_writeln(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    write(cx, rt, call, true)
}
/// El de la ventana puede ser un `.svg`, que tampoco los admite.
fn html_only(cx: &Cx, rt: &mut Runtime, method: &str) -> Res<()> {
    if cx.page.borrow().content_type != "image/svg+xml" {
        return Ok(());
    }
    Err(dom_err(cx, rt, "InvalidStateError", &format!("Only HTML documents support {method}().")))
}

/// Un documento secundario HTML (`createHTMLDocument`, `DOMParser`): los de XML no admiten
/// `open`, `write` ni `close`.
fn secondary_html(cx: &Cx, rt: &mut Runtime, doc: NodeId, method: &str) -> Res<()> {
    if cx.s.borrow().docs.get(&doc).is_some_and(|i| i.html) {
        return Ok(());
    }
    Err(dom_err(cx, rt, "InvalidStateError", &format!("Only HTML documents support {method}().")))
}

/// `write` en un documento secundario: se vuelve a analizar todo lo escrito desde que se abrio
/// (el primer `write` lo abre). Lo de una escritura anterior se sustituye por nodos nuevos, y
/// sus scripts no se ejecutan.
fn write_secondary(cx: &Cx, rt: &mut Runtime, call: &CallInfo, doc: NodeId, newline: bool) -> HostResult {
    let text = written_text(cx, rt, call, newline)?;
    secondary_html(cx, rt, doc, "write")?;
    let source = {
        let mut s = cx.s.borrow_mut();
        let (all, parsed) = s.written.entry(doc).or_default();
        // Cada escritura analiza todo de nuevo: se acota el total, no solo lo escrito.
        *parsed = parsed.saturating_add(all.len() + text.len());
        if *parsed > crate::limits::MAX_MARKUP_BYTES {
            None
        } else {
            all.push_str(&text);
            Some(all.clone())
        }
    };
    let Some(source) = source else {
        return Err(dom_err(cx, rt, "QuotaExceededError", "Too much written to the document."));
    };
    crate::domcore::check_capacity(cx, rt, source.bytes().filter(|&b| b == b'<').count() + 8)?;
    let parsed = rsm_html::parse_document(&source, rsm_html::ParserOptions { scripting: true, ..Default::default() });
    crate::domcore::replace_all(cx, rt, None, doc)?;
    crate::domcore::copy_children(cx, &parsed, doc);
    crate::element::mark_scripts_started(cx, doc);
    UNDEF
}

pub(crate) fn document_open(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = crate::node::this_node(cx, rt, call)?;
    // Con tres argumentos es abrir una ventana (la de verdad, no lo que la pagina tenga en `open`).
    if call.args.len() >= 3 {
        if doc != cx.doc().root() {
            return Err(dom_err(cx, rt, "InvalidAccessError", "The document has no window to open from."));
        }
        return (crate::areas::areas().window_open)(cx, rt, call);
    }
    // El de la ventana se abre de nuevo (salvo durante su analisis); uno secundario se vacia.
    if doc == cx.doc().root() {
        html_only(cx, rt, "open")?;
        if !cx.page.borrow().scripts.aborted {
            (crate::areas::areas().document_open)(cx, rt)?;
        }
    } else {
        secondary_html(cx, rt, doc, "open")?;
        cx.s.borrow_mut().written.insert(doc, Default::default());
        crate::domcore::replace_all(cx, rt, None, doc)?;
    }
    Ok(call.this)
}
pub(crate) fn document_close(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = crate::node::this_node(cx, rt, call)?;
    if doc == cx.doc().root() {
        html_only(cx, rt, "close")?;
        (crate::areas::areas().document_close)(cx, rt)?;
    } else {
        secondary_html(cx, rt, doc, "close")?;
        cx.s.borrow_mut().written.remove(&doc);
    }
    UNDEF
}

/// Si la CSP deja navegar a una URL `javascript:` (ver `Policy::allows_javascript_url`).
#[doc(hidden)] // para rsm-webapi-frames
pub fn javascript_url_allowed(cx: &Cx, url: &str) -> bool {
    let policies = cx.page.borrow().scripts.policies.clone();
    let oks: Vec<bool> = {
        let mut h = cx.host();
        policies.iter().map(|p| p.allows_javascript_url(url, &mut **h)).collect()
    };
    let mut it = oks.into_iter();
    crate::csp::check(cx, "script-src-elem", "inline", |_| it.next().unwrap_or(true))
}
pub(crate) fn current_script(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = crate::node::this_node(cx, rt, call)?;
    if doc != cx.doc().root() {
        return Ok(Value::NULL);
    }
    let c = cx.page.borrow().scripts.current;
    cx.wrap_opt(rt, c)
}

pub(crate) fn script_mixin(c: Cls) -> Cls {
    c.accessor(
        "async",
        |cx, rt, call| {
            let n = crate::element::this_element(cx, rt, call)?;
            let d = cx.doc();
            let non_blocking = cx.s.borrow().node_extra.get(&n).is_none_or(|x| !x.script.non_blocking && !x.script.parser_inserted);
            boolean(crate::domcore::has_attr(&d, n, "async") || non_blocking)
        },
        |cx, rt, call| {
            let n = crate::element::this_element(cx, rt, call)?;
            let v = to_bool(rt, call.arg(0));
            cx.s.borrow_mut().node_extra.entry(n).or_default().script.non_blocking = !v;
            if v {
                crate::domcore::set_attribute(cx, rt, n, None, None, "async", "")?;
            } else {
                crate::domcore::remove_attribute(cx, rt, n, None, "async")?;
            }
            UNDEF
        },
    )
    .accessor(
        "text",
        |cx, rt, call| {
            let n = crate::element::this_element(cx, rt, call)?;
            let t = crate::domcore::child_text(&cx.doc(), n);
            sv(rt, &t)
        },
        |cx, rt, call| {
            let (n, text) = script_source(cx, rt, call, "HTMLScriptElement text", false)?;
            crate::domcore::string_replace_all(cx, rt, n, &text)?;
            UNDEF
        },
    )
    // `textContent` e `innerText` propios, como en Chrome: los heredados no dan confianza al texto.
    .accessor("textContent", crate::node::text_content_get, |cx, rt, call| {
        let (n, text) = script_source(cx, rt, call, "HTMLScriptElement textContent", true)?;
        crate::domcore::string_replace_all(cx, rt, n, &text)?;
        UNDEF
    })
    .accessor(
        "innerText",
        |cx, rt, call| {
            let n = crate::element::this_element(cx, rt, call)?;
            let t = crate::inner_text::inner_text(cx, n);
            sv(rt, &t)
        },
        |cx, rt, call| {
            let (n, text) = script_source(cx, rt, call, "HTMLScriptElement innerText", true)?;
            crate::elements::set_inner_text(cx, rt, n, &text)
        },
    )
    .static_method("supports", 1, |cx, rt, call| {
        let t = arg_str(cx, rt, call, 0)?;
        boolean(matches!(t.as_str(), "classic" | "module" | "importmap"))
    })
}

/// Apunta el texto de confianza de un `<script>` (su [[ScriptText]]); solo hace falta si se exige.
fn keep_script_text(cx: &Cx, n: NodeId, text: &str) {
    if crate::csp::requires_trusted(cx) {
        cx.s.borrow_mut().node_extra.entry(n).or_default().script_text = Some(text.into());
    }
}

/// El codigo que se escribe en un `<script>` por uno de sus sumideros, ya de confianza.
fn script_source(cx: &Cx, rt: &mut Runtime, call: &CallInfo, sink: &str, null_is_empty: bool) -> Res<(NodeId, String)> {
    let n = crate::element::this_element(cx, rt, call)?;
    let v = if null_is_empty && call.arg(0).is_null() { rt.string("")? } else { call.arg(0) };
    let text = trusted_text(cx, rt, v, Trusted::Script, sink)?;
    keep_script_text(cx, n, &text);
    Ok((n, text))
}

/// Lo que se le pasa a `write` o `writeln`, junto: si algun argumento no es `TrustedHTML`, el
/// conjunto pasa por Trusted Types.
fn written_text(cx: &Cx, rt: &mut Runtime, call: &CallInfo, newline: bool) -> Res<String> {
    let mut text = String::new();
    let mut trusted = true;
    for i in 0..call.args.len() {
        match trusted_peek(cx, rt, call.arg(i), Trusted::Html)? {
            Some(s) => text.push_str(&s),
            None => {
                trusted = false;
                text.push_str(&arg_str(cx, rt, call, i)?);
            }
        }
    }
    if !trusted && crate::csp::requires_trusted(cx) {
        let v = rt.string(&text)?;
        let sink = if newline { "Document writeln" } else { "Document write" };
        text = trusted_text(cx, rt, v, Trusted::Html, sink)?;
    }
    if newline {
        text.push('\n');
    }
    Ok(text)
}

/// Marca un script como insertado por el parser (antes de que el parser lo cierre).
#[doc(hidden)] // interno de rsm-webapi
pub fn mark_parser_inserted(cx: &Cx, n: NodeId) {
    cx.s.borrow_mut().node_extra.entry(n).or_default().script.parser_inserted = true;
}

pub(crate) fn _unused(_: NodeData) {}
