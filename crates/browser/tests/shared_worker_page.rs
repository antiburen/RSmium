//! `SharedWorker` visto por las paginas, con el renderer de verdad: el objeto, el global del hilo,
//! puertos, errores, `Sec-Fetch-Dest` y un hilo que no vuelve. El mismo binario de prueba hace de
//! renderer (`engine_child_entry`). Lo que el navegador niega a un renderer hostil, en
//! `shared_worker.rs`.
#![forbid(unsafe_code)]

use rsm_net::{Client, Config, Request};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey};
use rsmium::storage::LocalStorage;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[test]
fn engine_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::renderer::child_main(rsmium::renderer::ENGINE);
    }
}

// ---- servidor ----

/// `run` pone en el titulo lo que devuelve la prueba; `say` es el siguiente mensaje de un puerto
/// y `failed`, el evento `error` de un worker.
const HELPERS: &str = "<!DOCTYPE html><title>empezando</title><script>
const run = f => f().then(v => { document.title = String(v); }, e => { document.title = 'error ' + e.name + ': ' + e.message; });
const say = p => new Promise(res => { p.onmessage = e => res(e.data); });
const failed = w => new Promise(res => { w.onerror = e => res(e.type + ' ' + (e.target === w) + ' ' + e.bubbles); });
const thrown = f => { try { f(); return 'nada'; } catch (e) { return e.name; } };
</script>";

const BASICO: &str = "<script>run(async () => {
  const a = new SharedWorker('w.js', 'uno');
  // Antes de que el worker exista: no se pierde.
  a.port.postMessage('eco');
  const got = [];
  await new Promise(res => { a.port.onmessage = e => { if (got.push(e.data) === 2) res(); }; });
  const b = new SharedWorker('w.js', { name: 'uno' });
  got.push(await say(b.port));
  const ch = new MessageChannel();
  const through = say(ch.port1);
  b.port.postMessage('canal', [ch.port2]);
  got.push(await through);
  got.push(a.port instanceof MessagePort, a instanceof SharedWorker, a instanceof EventTarget, a.port === a.port, a.onerror,
    typeof a.postMessage, typeof a.terminate, typeof SharedWorkerGlobalScope, a.port !== b.port);
  return got.join('|');
});</script>";

const OTRA: &str = "<script>run(async () => say(new SharedWorker('w.js', 'uno').port));</script>";

const W: &str = "
let n = 0;
onconnect = e => {
  const port = e.ports[0];
  n++;
  port.postMessage([n, self.name, self instanceof SharedWorkerGlobalScope, self instanceof WorkerGlobalScope, typeof postMessage,
    typeof DedicatedWorkerGlobalScope, e.data === '', e.source === port, e.ports.length, e instanceof MessageEvent, e.type, e.origin === ''].join());
  port.onmessage = m => {
    if (m.ports.length) m.ports[0].postMessage('por el canal');
    else port.postMessage(m.data + ' ' + n);
  };
};
";

const ERRORES: &str = "<script>run(async () => {
  const out = [
    thrown(() => new SharedWorker()),
    thrown(() => new SharedWorker('w.js', { type: 'otro' })),
    thrown(() => new SharedWorker('w.js', { credentials: 'otro' })),
    thrown(() => new SharedWorker('http://localhost:PORT/sh/w.js')),
    thrown(() => new SharedWorker('blob:http://localhost:PORT/x')),
  ];
  // Un `blob:` que no existe y un `data:` que no compila.
  out.push(await failed(new SharedWorker('blob:' + location.origin + '/x')));
  out.push(await failed(new SharedWorker('data:text/javascript,(')));
  out.push(await failed(new SharedWorker('falta.js')));
  out.push(await failed(new SharedWorker('malo.js', { type: 'module' })));
  // El que no cargo no se queda: otro intento vuelve a pedirlo.
  out.push(await failed(new SharedWorker('falta.js')));
  // Mismo nombre y otro tipo.
  await say(new SharedWorker('w.js', 'tipo').port);
  out.push(await failed(new SharedWorker('w.js', { name: 'tipo', type: 'module' })));
  return out.join('|');
});</script>";

/// Red, IndexedDB y `BroadcastChannel` desde el hilo.
const SERVICIOS: &str = "<script>run(async () => {
  const channel = new BroadcastChannel('canal');
  const heard = say(channel);
  const port = await new Promise(res => { const w = new SharedWorker('servicios.js'); res(w.port); });
  const got = await say(port);
  return got + '|' + await heard;
});</script>";

const SERVICIOS_JS: &str = "
onconnect = async e => {
  const port = e.ports[0];
  const text = await (await fetch('dep.js')).text();
  const db = await new Promise((res, rej) => {
    const r = indexedDB.open('b');
    r.onupgradeneeded = () => r.result.createObjectStore('s');
    r.onsuccess = () => res(r.result);
    r.onerror = () => rej(r.error);
  });
  const stored = await new Promise(res => {
    const t = db.transaction('s', 'readwrite');
    t.objectStore('s').put('guardado', 1);
    const g = t.objectStore('s').get(1);
    t.oncomplete = () => res(g.result);
  });
  new BroadcastChannel('canal').postMessage('difundido');
  port.postMessage([text.length > 0, stored, typeof caches].join());
};
";

const SOLA: &str = "<script>run(async () => 'sola');</script>";

const CONECTADA: &str = "<script>run(async () => { await say(new SharedWorker('w.js', 'c').port); return 'conectada'; });</script>";

const PROHIBIDO: &str = "<script>run(async () => thrown(() => new SharedWorker('w.js')));</script>";

const DESTINOS: &str = "<script>run(async () => {
  const m = await say(new SharedWorker('mod.js', { type: 'module' }).port);
  const c = await say(new SharedWorker('clasico.js').port);
  return m + '|' + c;
});</script>";

const CIERRA: &str = "<script>run(async () => {
  const w = new SharedWorker('cierra.js');
  const first = await say(w.port);
  w.port.postMessage('cierra');
  return first;
});</script>";

/// El worker contesta y no vuelve; el documento sigue, y otro worker tambien.
const BUCLE: &str = "<script>run(async () => {
  const w = new SharedWorker('bucle.js');
  const got = [await say(w.port)];
  w.port.postMessage('nada');
  const again = new SharedWorker('bucle.js');
  again.port.postMessage('nada');
  got.push(await say(new SharedWorker('w.js', 'aparte').port).then(t => t.split(',')[1]));
  await new Promise(res => setTimeout(res, 20));
  got.push('sigue');
  return got.join('|');
});</script>";

/// Lo que un worker intenta contra su propia politica: ninguna de las rutas `no-` debe pedirse.
const CON_CSP: &str = "
onconnect = async e => {
  const port = e.ports[0];
  const out = [];
  out.push(await fetch('no-fetch').then(() => 'fetch', x => x.name));
  out.push(await new Promise(res => {
    const x = new XMLHttpRequest();
    x.onload = () => res('xhr');
    x.onerror = () => res('sin-xhr');
    x.open('GET', 'no-xhr');
    x.send();
  }));
  out.push(await new Promise(res => {
    try {
      const w = new WebSocket('ws://127.0.0.1:PORT/sh/no-ws');
      w.onopen = () => res('ws');
      w.onclose = () => res('sin-ws');
    } catch (x) { res(x.name); }
  }));
  out.push(await new Promise(res => {
    const s = new EventSource('no-es');
    s.onopen = () => res('es');
    s.onerror = () => { s.close(); res('sin-es'); };
  }));
  try { importScripts('http://localhost:PORT/sh/no-import.js'); out.push('importado'); } catch (x) { out.push(x.name); }
  out.push(await import('http://localhost:PORT/sh/no-dinamico.mjs').then(() => 'dinamico', x => x.name));
  try { eval('1'); out.push('eval'); } catch (x) { out.push(x.name); }
  port.postMessage(out.join());
};
";

/// De modulo y con todo negado: su `import` estatico lo pide quien lo crea, y despues nada.
const CON_CSP_MOD: &str = "
import { v } from './dep.mjs';
onconnect = async e => {
  const out = [v, await fetch('no-mod').then(() => 'fetch', x => x.name)];
  e.ports[0].postMessage(out.join());
};
";

const PIDE: &str = "
onconnect = async e => e.ports[0].postMessage(await fetch('dato').then(r => r.status, x => x.name));
";

const CSP: &str = "<script>run(async () => {
  const out = [await say(new SharedWorker('csp.js').port)];
  out.push(await say(new SharedWorker('csp-mod.js', { type: 'module' }).port));
  out.push(await say(new SharedWorker('muchas.js').port));
  return out.join('|');
});</script>";

/// La politica del documento no es la del worker.
const CSP_PAGINA: &str = "<script>run(async () => {
  const own = await fetch('dato').then(() => 'fetch', x => x.name);
  return own + '|' + await say(new SharedWorker('pide.js').port);
});</script>";

const LOCALES: &str = "<script>run(async () => {
  const script = `let n = 0; onconnect = e => e.ports[0].postMessage([++n, self.origin, self.location.protocol, self.name].join());`;
  const url = URL.createObjectURL(new Blob([script]));
  const a = new SharedWorker(url, 'b');
  // Revocada justo despues: el script ya viajo, y la URL sigue nombrando al worker vivo.
  URL.revokeObjectURL(url);
  const out = [await say(a.port)];
  out.push(await say(new SharedWorker(url, 'b').port));
  out.push(await failed(new SharedWorker(url, 'otro')));
  // Grande: va en trozos.
  const big = new Blob(['onconnect = e => e.ports[0].postMessage(big.length); const big = \\'', 'x'.repeat(6 << 20), '\\';']);
  out.push(await say(new SharedWorker(URL.createObjectURL(big)).port));
  const mod = URL.createObjectURL(new Blob(['export {}; onconnect = e => e.ports[0].postMessage(typeof importScripts + this);']));
  out.push(await say(new SharedWorker(mod, { type: 'module' }).port));
  const data = 'data:text/javascript,' + encodeURIComponent(script);
  out.push(await say(new SharedWorker(data, 'd').port));
  out.push(await say(new SharedWorker(data, 'd').port));
  return out.join('|');
});</script>";

/// La cabecera y el `<meta>` del documento rigen los workers que no tienen respuesta de red: la
/// cabecera niega `localhost` y el `<meta>`, lo que cuelga fuera de `/sh/`.
const HEREDADA: &str =
    "<meta http-equiv=Content-Security-Policy content='connect-src http://127.0.0.1:PORT/sh/ http://localhost:PORT/sh/'><script>run(async () => {
  document.cookie = 'c=1';
  const base = location.origin, other = base.replace('127.0.0.1', 'localhost');
  const script = `onconnect = async e => {
    const t = u => fetch(u).then(r => r.text(), x => x.name);
    const db = await new Promise(res => {
      try { const r = indexedDB.open('x'); r.onsuccess = () => res('abierta'); r.onerror = () => res(r.error.name); }
      catch (x) { res(x.name); }
    });
    e.ports[0].postMessage([self.origin, await t('${base}/sh/eco'), await t('${base}/sh/dato'), await t('${base}/dato'),
      await t('${other}/sh/eco'), db].join());
  };`;
  const blob = await say(new SharedWorker(URL.createObjectURL(new Blob([script]))).port);
  const data = await say(new SharedWorker('data:text/javascript,' + encodeURIComponent(script)).port);
  return blob + '|' + data;
});</script>";

/// Ruta y `Sec-Fetch-Dest` de cada peticion.
type Log = Arc<Mutex<Vec<(String, String)>>>;

fn server() -> (u16, Log) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let log = Log::default();
    let seen = log.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let seen = seen.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_ascii_lowercase();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let dest = req.lines().find_map(|l| l.strip_prefix("sec-fetch-dest: ")).unwrap_or("").to_string();
                seen.lock().unwrap().push((path.clone(), dest));
                let (status, kind, extra, mut body) = route(&path);
                if path == "/sh/eco" {
                    let header = |name: &str| req.lines().find_map(|l| l.strip_prefix(name)).unwrap_or("").to_string();
                    body = format!("origin={} cookie={}", header("origin: "), header("cookie: "));
                }
                let body = body.replace("PORT", &port.to_string());
                let head = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(body.as_bytes());
            });
        }
    });
    (port, log)
}

fn route(path: &str) -> (&'static str, &'static str, &'static str, String) {
    let page = |body: &str| ("200 OK", "text/html; charset=utf-8", "", format!("{HELPERS}{body}"));
    let js = |body: &str| ("200 OK", "text/javascript", "", body.to_string());
    match path {
        "/sh/basico" => page(BASICO),
        "/sh/otra" => page(OTRA),
        "/sh/errores" => page(ERRORES),
        "/sh/prohibido" => ("200 OK", "text/html", "Content-Security-Policy: worker-src 'none'\r\n", format!("{HELPERS}{PROHIBIDO}")),
        "/sh/destinos" => page(DESTINOS),
        "/sh/locales" => page(LOCALES),
        "/sh/heredada" => ("200 OK", "text/html", "Content-Security-Policy: connect-src http://127.0.0.1:*\r\n", format!("{HELPERS}{HEREDADA}")),
        "/sh/eco" => ("200 OK", "text/plain", "Access-Control-Allow-Origin: *\r\n", String::new()),
        "/sh/sola" => page(SOLA),
        "/sh/conectada" => page(CONECTADA),
        "/sh/servicios" => page(SERVICIOS),
        "/sh/servicios.js" => js(SERVICIOS_JS),
        "/sh/cierra" => page(CIERRA),
        "/sh/bucle" => page(BUCLE),
        "/sh/w.js" => js(W),
        "/sh/csp" => page(CSP),
        "/sh/csp-pagina" => ("200 OK", "text/html", "Content-Security-Policy: connect-src 'none'\r\n", format!("{HELPERS}{CSP_PAGINA}")),
        "/sh/csp.js" => ("200 OK", "text/javascript", "Content-Security-Policy: connect-src 'none'; script-src 'self'\r\n", CON_CSP.to_string()),
        "/sh/csp-mod.js" => ("200 OK", "text/javascript", "Content-Security-Policy: default-src 'none'\r\n", CON_CSP_MOD.to_string()),
        // Nueve politicas que lo admiten todo: mas de las que se guardan, se niega.
        "/sh/muchas.js" => (
            "200 OK",
            "text/javascript",
            "Content-Security-Policy: default-src *,default-src *,default-src *,default-src *,default-src *,default-src *,default-src *,default-src *,default-src *\r\n",
            PIDE.replace("'dato'", "'no-muchas'"),
        ),
        "/sh/pide.js" => js(PIDE),
        "/sh/dato" => js(""),
        "/sh/malo.js" => js("esto no es ( javascript"),
        "/sh/mod.js" => js("import { v } from './dep.mjs'; onconnect = e => e.ports[0].postMessage(v);"),
        "/sh/dep.mjs" => js("export const v = 'modulo';"),
        "/sh/clasico.js" => js("importScripts('dep.js'); onconnect = e => e.ports[0].postMessage(dep);"),
        "/sh/dep.js" => js("self.dep = 'clasico';"),
        "/sh/cierra.js" => js("let n = 0; onconnect = e => { const p = e.ports[0]; p.onmessage = () => close(); p.postMessage(++n); };"),
        "/sh/bucle.js" => js("onconnect = e => { e.ports[0].postMessage('ya'); for (;;) {} };"),
        _ => ("404 Not Found", "text/plain", "", "no".to_string()),
    }
}

// ---- navegador ----

fn net() -> NetContext {
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: false }
}

struct Tabs {
    p: Processes,
    titles: HashMap<u32, String>,
    /// Respuestas a las ordenes de congelar.
    frozen: Vec<(u32, bool)>,
    trouble: Vec<String>,
}

impl Tabs {
    fn new() -> Tabs {
        static F: OnceLock<Arc<FontShare>> = OnceLock::new();
        let cfg =
            HostConfig { launch_args: ["engine_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(), ..HostConfig::default() };
        let fonts = F.get_or_init(|| Arc::new(FontShare::system())).clone();
        Tabs { p: Processes::new(cfg, fonts, Arc::new(|| {})), titles: HashMap::new(), frozen: Vec::new(), trouble: Vec::new() }
    }

    fn load(&mut self, net: &NetContext, url: &str) -> u32 {
        let key = SiteKey::for_url(&Url::parse(url).unwrap(), false);
        let page = self.p.create_page(PageOptions { key, net: net.clone(), width: 320, height: 200, scale: 1.0, zoom: 1.0, visible: true }).unwrap();
        let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(url).unwrap())).collect().unwrap();
        let doc = self.p.load_document(page, &head, String::new(), 1).unwrap();
        assert!(self.p.document_data(page, doc, body.as_ref()));
        self.p.document_end(page, doc, None);
        page
    }

    /// Carga la pagina y devuelve el titulo que pone al terminar.
    fn result(&mut self, net: &NetContext, url: &str) -> (u32, String) {
        let page = self.load(net, url);
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(t) = self.titles.get(&page).filter(|t| *t != "empezando" && !t.is_empty()) {
                return (page, t.clone());
            }
            assert!(Instant::now() < end, "sin resultado; violaciones: {:?}; consola: {:?}", self.p.violations, self.p.console(page));
            self.pump();
        }
    }

    fn pump(&mut self) {
        self.p.wait(Duration::from_millis(20));
        let mut out = Vec::new();
        self.p.poll(&mut out);
        for e in out {
            match e {
                PageEvent::Title { page, title } => {
                    self.titles.insert(page, title);
                }
                PageEvent::Gone { page, reason } => self.trouble.push(format!("caida {page} {reason:?}")),
                PageEvent::Unresponsive { page, hung: true } => self.trouble.push(format!("colgada {page}")),
                PageEvent::Frozen { page, ok } => self.frozen.push((page, ok)),
                _ => {}
            }
        }
    }

    fn until(&mut self, what: &str, done: impl Fn(&Processes) -> bool) {
        let end = Instant::now() + Duration::from_secs(60);
        while !done(&self.p) {
            assert!(Instant::now() < end, "{what}; workers: {}", self.p.shared_worker_count());
            self.pump();
        }
    }

    fn clean(&self) {
        assert!(self.p.violations.is_empty(), "{:?}", self.p.violations);
        assert!(self.trouble.is_empty(), "{:?}", self.trouble);
    }
}

fn dest(log: &Log, path: &str) -> Vec<String> {
    log.lock().unwrap().iter().filter(|(p, _)| p == path).map(|(_, d)| d.clone()).collect()
}

// ---- pruebas ----

#[test]
fn two_tabs_talk_with_the_same_worker() {
    let (port, _) = server();
    let (mut t, net) = (Tabs::new(), net());
    let base = format!("http://127.0.0.1:{port}/sh/");
    let (first, got) = t.result(&net, &format!("{base}basico"));
    let hello = |n: u32| format!("{n},uno,true,true,undefined,undefined,true,true,1,true,connect,true");
    let want = [hello(1), "eco 1".into(), hello(2), "por el canal".into()];
    assert_eq!(got, format!("{}|true|true|true|true||undefined|undefined|undefined|true", want.join("|")));
    let (second, got) = t.result(&net, &format!("{base}otra"));
    assert_eq!(got, hello(3));
    assert_eq!(t.p.shared_worker_count(), 1);
    t.p.close_page(first);
    assert_eq!(t.p.shared_worker_count(), 1);
    t.p.close_page(second);
    assert_eq!(t.p.shared_worker_count(), 0);
    t.clean();
}

#[test]
fn what_cannot_be_connected_says_so() {
    let (port, _) = server();
    let (mut t, net) = (Tabs::new(), net());
    let base = format!("http://127.0.0.1:{port}/sh/");
    let (page, got) = t.result(&net, &format!("{base}errores"));
    let error = "error true false";
    let want = ["TypeError", "TypeError", "TypeError", "SecurityError", "SecurityError", error, error, error, error, error, error];
    assert_eq!(got, want.join("|"));
    let console = format!("{:?}", t.p.console(page));
    assert!(console.contains("el blob: ya no existe"), "{console}");
    let (_, got) = t.result(&net, &format!("{base}prohibido"));
    assert_eq!(got, "SecurityError");
    t.clean();
}

#[test]
fn the_script_and_its_imports_are_asked_as_a_shared_worker() {
    let (port, log) = server();
    let (mut t, net) = (Tabs::new(), net());
    let (_, got) = t.result(&net, &format!("http://127.0.0.1:{port}/sh/destinos"));
    assert_eq!(got, "modulo|clasico");
    for path in ["/sh/mod.js", "/sh/dep.mjs", "/sh/clasico.js"] {
        assert_eq!(dest(&log, path), ["sharedworker"], "{path}");
    }
    assert_eq!(dest(&log, "/sh/dep.js"), ["script"]);
    t.clean();
}

#[test]
fn the_worker_uses_the_network_and_storage_like_any_worker() {
    let (port, _) = server();
    let (mut t, net) = (Tabs::new(), net());
    let (_, got) = t.result(&net, &format!("http://127.0.0.1:{port}/sh/servicios"));
    assert_eq!(got, "true,guardado,object|difundido");
    t.clean();
}

#[test]
fn the_worker_obeys_the_policy_of_its_own_response() {
    let (port, log) = server();
    let (mut t, net) = (Tabs::new(), net());
    let base = format!("http://127.0.0.1:{port}/sh/");
    let (_, got) = t.result(&net, &format!("{base}csp"));
    assert_eq!(got, "TypeError,sin-xhr,sin-ws,sin-es,NetworkError,TypeError,EvalError|modulo,TypeError|TypeError");
    let asked: Vec<String> = log.lock().unwrap().iter().map(|(p, _)| p.clone()).filter(|p| p.contains("/no-")).collect();
    assert!(asked.is_empty(), "{asked:?}");
    t.clean();
}

#[test]
fn the_worker_does_not_inherit_the_policy_of_its_documents() {
    let (port, _) = server();
    let (mut t, net) = (Tabs::new(), net());
    let (_, got) = t.result(&net, &format!("http://127.0.0.1:{port}/sh/csp-pagina"));
    assert_eq!(got, "TypeError|200");
    t.clean();
}

#[test]
fn blob_and_data_workers_run_and_are_shared() {
    let (port, _) = server();
    let (mut t, net) = (Tabs::new(), net());
    let (_, got) = t.result(&net, &format!("http://127.0.0.1:{port}/sh/locales"));
    let origin = format!("http://127.0.0.1:{port}");
    let blob = |n: u32| format!("{n},{origin},blob:,b");
    let want = [blob(1), blob(2), "error true false".into(), "6291456".into(), "functionundefined".into()];
    assert_eq!(got, format!("{}|1,null,data:,d|2,null,data:,d", want.join("|")));
    t.clean();
}

#[test]
fn blob_and_data_workers_inherit_the_policy_and_data_ones_have_an_opaque_origin() {
    let (port, _) = server();
    let (mut t, net) = (Tabs::new(), net());
    let (_, got) = t.result(&net, &format!("http://127.0.0.1:{port}/sh/heredada"));
    let blob = format!("http://127.0.0.1:{port},origin= cookie=c=1,,TypeError,TypeError,abierta");
    let data = "null,origin=null cookie=,TypeError,TypeError,TypeError,SecurityError";
    assert_eq!(got, format!("{blob}|{data}"));
    t.clean();
}

/// La pagina sin worker es el control: esa si se guarda.
#[test]
fn a_document_with_a_shared_worker_is_not_kept_in_the_back_forward_cache() {
    let (port, _) = server();
    let (mut t, net) = (Tabs::new(), net());
    let base = format!("http://127.0.0.1:{port}/sh/");
    for (path, kept) in [("sola", true), ("conectada", false)] {
        let (page, got) = t.result(&net, &format!("{base}{path}"));
        assert_eq!(got, path);
        t.frozen.clear();
        t.p.freeze(page);
        let end = Instant::now() + Duration::from_secs(60);
        while t.frozen.is_empty() {
            assert!(Instant::now() < end, "sin respuesta a la congelacion");
            t.pump();
        }
        assert_eq!(t.frozen, [(page, kept)], "{path}");
        t.p.close_page(page);
    }
    t.clean();
}

#[test]
fn a_worker_that_closes_is_replaced_by_the_next_one() {
    let (port, _) = server();
    let (mut t, net) = (Tabs::new(), net());
    let url = format!("http://127.0.0.1:{port}/sh/cierra");
    let (_, got) = t.result(&net, &url);
    assert_eq!(got, "1");
    t.until("el worker sigue tras close()", |p| p.shared_worker_count() == 0);
    let (_, got) = t.result(&net, &url);
    assert_eq!(got, "1");
    t.clean();
}

#[test]
fn a_worker_that_never_returns_does_not_freeze_its_documents_nor_outlive_them() {
    let (port, _) = server();
    let (mut t, net) = (Tabs::new(), net());
    let url = format!("http://127.0.0.1:{port}/sh/bucle");
    let (first, got) = t.result(&net, &url);
    assert_eq!(got, "ya|aparte|sigue");
    assert_eq!(t.p.shared_worker_count(), 2);
    t.p.close_page(first);
    assert_eq!(t.p.shared_worker_count(), 0);
    // El siguiente es otro, no el que se quedo dando vueltas.
    let (second, got) = t.result(&net, &url);
    assert_eq!(got, "ya|aparte|sigue");
    t.p.close_page(second);
    t.until("queda algun renderer", |p| p.process_count() == 0 && p.retiring_count() == 0);
    t.clean();
}
