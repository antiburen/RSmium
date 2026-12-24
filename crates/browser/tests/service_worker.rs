//! Service workers con procesos reales: registro, ciclo de vida, rechazos, hilos colgados, la
//! opcion apagada y un renderer hostil.
//!
//! El mismo binario de prueba hace de renderer (`engine_child_entry`, `hostile_sw_entry`).
#![forbid(unsafe_code)]

use rsm_idb::tlv::{Item, Stream, frame};
use rsm_net::cookies::{CookieContext, SameSiteContext, SiteRule};
use rsm_net::{Client, Config, Event, NetError, Proxy, Request};
use rsm_protocol::{Bytes, CacheMode, ConsoleLevel, Credentials, Destination, RedirectMode, ReferrerPolicy, RequestMode, ToBrowser, ToRenderer};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{HostConfig, NetContext, PageEvent, PageOptions, Processes, ServiceWorkerTimeouts, SiteKey, TestDelivery};
use rsmium::storage::LocalStorage;
use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[test]
fn engine_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::renderer::child_main(rsmium::renderer::ENGINE);
    }
}

#[test]
fn hostile_sw_entry() {
    if sandbox::is_sandboxed_child() {
        hostile_main();
    }
}

// ---- interceptacion ----

const INTERCEPTA: &str = "<script>run(async () => {
  await sw().register('/sw/intercepta.js');
  if (!sw().controller) await new Promise(r => sw().addEventListener('controllerchange', r));
  const out = [];
  let r = await fetch('api/synth');
  out.push([r.status, r.statusText, r.headers.get('x-sw'), await r.text(), r.url.endsWith('/sw/api/synth'), r.redirected, r.type].join(' '));
  out.push(await (await fetch('api/pasa')).text());
  out.push(await (await fetch('api/por-el-sw')).text());
  r = await fetch('api/otra-url');
  out.push(await r.text() + ' ' + r.url.split('/').pop());
  out.push(await fetch('api/rechaza').then(() => 'ok', e => e.name));
  out.push(await fetch('api/cancela').then(() => 'ok', e => e.name));
  r = await fetch('api/eco', { method: 'POST', body: 'cuerpo', headers: { 'x-mio': '1' } });
  out.push(await r.text());
  const b = new Uint8Array(await (await fetch('api/grande')).arrayBuffer());
  out.push(b.length + ' ' + b[0] + ' ' + b[b.length - 1]);
  await new Promise((ok, bad) => {
    const s = document.createElement('script');
    s.src = 'api/guion.js';
    s.onload = ok;
    s.onerror = bad;
    document.documentElement.append(s);
  });
  out.push(window.desde);
  out.push(await (await fetch('api/guardado')).text());
  // De una `HEAD` sobra el cuerpo que da el hilo, sin que sea dejar la peticion.
  await fetch('api/cabeza', { method: 'HEAD' });
  out.push(await (await fetch('api/senal')).text());
  return out.join('|');
});</script>";

const SW_INTERCEPTA: &str = "
addEventListener('install', e => e.waitUntil(caches.open('v').then(c => c.add('api/guardado'))));
addEventListener('activate', e => e.waitUntil(clients.claim()));
addEventListener('fetch', e => {
  const name = e.request.url.split('/').pop();
  const say = (body, init) => e.respondWith(new Response(body, init));
  if (name === 'synth') say('hecho aqui', { status: 201, statusText: 'Hecho', headers: { 'x-sw': 'si' } });
  else if (name === 'por-el-sw') e.respondWith(fetch(e.request));
  else if (name === 'otra-url') e.respondWith(fetch('api/pasa'));
  else if (name === 'rechaza') e.respondWith(Promise.reject(new Error('no')));
  else if (name === 'cancela') e.preventDefault();
  else if (name === 'eco') {
    const r = e.request;
    e.respondWith(r.text().then(t => new Response([r.method, r.headers.get('x-mio'), t, r.mode, e.clientId.length > 0].join(' '))));
  } else if (name === 'grande') {
    let n = 0;
    say(new ReadableStream({ pull(c) { c.enqueue(new Uint8Array(1 << 18).fill(n)); if (++n === 40) c.close(); } }));
  } else if (name === 'guion.js') say(\"window.desde = 'del sw';\", { headers: { 'content-type': 'text/javascript' } });
  else if (name === 'guardado') e.respondWith(caches.match(e.request));
  else if (name === 'cabeza') {
    const r = e.request;
    self.gone = e.handled.then(() => 'atendida ' + r.signal.aborted, () => 'rechazada ' + r.signal.aborted);
    say('cuerpo que sobra');
  } else if (name === 'senal') e.respondWith(self.gone.then(t => new Response(t)));
});";

const FOTO: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='7' height='5'/>";

const OPACAS: &str = "<script>run(async () => {
  await sw().register('/sw/opacas.js');
  if (!sw().controller) await new Promise(r => sw().addEventListener('controllerchange', r));
  const img = u => new Promise(res => { const i = new Image(); i.onload = () => res(i.width + 'x' + i.height); i.onerror = () => res('error'); i.src = u; });
  const other = 'http://localhost:' + location.port + '/sw/api/';
  const out = [await img(other + 'foto.svg')];
  out.push(await fetch(other + 'pasa', { mode: 'no-cors' }).then(r => r.type + ' ' + r.status, e => e.name));
  out.push(await fetch(other + 'ajena').then(() => 'leida', e => e.name));
  return out.join('|');
});</script>";

/// A una peticion `cors` le da una opaca.
const SW_OPACAS: &str = "
addEventListener('activate', e => e.waitUntil(clients.claim()));
addEventListener('fetch', e => {
  const u = e.request.url;
  e.respondWith(u.endsWith('ajena') ? fetch(u, { mode: 'no-cors' }) : fetch(e.request));
});";

/// Guarda una opaca en la Cache API (con la opcion de los service workers apagada) y la vuelve a
/// sacar: la pagina sigue sin ver nada de ella.
const GUARDA: &str = "<script>run(async () => {
  const other = 'http://localhost:' + location.port + '/sw/api/';
  const usage = async () => (await navigator.storage.estimate()).usage;
  const c = await caches.open('g');
  const r = await fetch(other + 'gorda', { mode: 'no-cors' });
  const before = await usage();
  await c.put(other + 'gorda', r.clone());
  await c.put('copia', r);
  const m = await c.match('copia');
  await c.put('otra', m.clone());
  const out = [[m.type, m.status, m.statusText, m.url, m.body, [...m.headers].length, (await m.blob()).size].join(',')];
  out.push(await usage() - before >= 600000);
  out.push(await c.add(new Request(other + 'gorda', { mode: 'no-cors' })).then(() => 'ok', e => e.name));
  return out.join('|');
});</script>";

/// Precarga una imagen de otro origen, la copia de una cache a otra y despues la da de ella.
const SW_SIN_RED: &str = "
const other = 'http://localhost:' + location.port + '/sw/api/foto.svg';
addEventListener('install', e => e.waitUntil((async () => {
  const a = await caches.open('a'), b = await caches.open('b');
  await a.put(other, await fetch(other, { mode: 'no-cors' }));
  await b.put(other, await a.match(other));
  await caches.delete('a');
})()));
addEventListener('activate', e => e.waitUntil(clients.claim()));
addEventListener('fetch', e => e.respondWith(caches.match(e.request).then(r => r || fetch(e.request))));";

const SIN_RED: &str = "<script>run(async () => {
  await sw().register('/sw/sin-red.js');
  if (!sw().controller) await new Promise(r => sw().addEventListener('controllerchange', r));
  const img = u => new Promise(res => { const i = new Image(); i.onload = () => res(i.width + 'x' + i.height); i.onerror = () => res('error'); i.src = u; });
  const other = 'http://localhost:' + location.port + '/sw/api/foto.svg';
  const out = [await img(other)];
  out.push(await fetch(other, { mode: 'no-cors' }).then(r => r.type + ' ' + r.status, e => e.name));
  out.push(await fetch(other).then(() => 'leida', e => e.name));
  return out.join('|');
});</script>";

const ABANDONA: &str = "<script>run(async () => {
  await sw().register('/sw/abandona.js');
  if (!sw().controller) await new Promise(r => sw().addEventListener('controllerchange', r));
  const got = [], waiting = [];
  sw().onmessage = e => { if (waiting.length) waiting.shift()(e.data); else got.push(e.data); };
  const next = () => new Promise(r => { if (got.length) r(got.shift()); else waiting.push(r); });
  const out = [];
  const stop = new AbortController();
  const p = fetch('api/nunca', { signal: stop.signal }).then(() => 'ok', e => e.name);
  out.push(await next());
  stop.abort();
  out.push(await p, await next());
  const reader = (await fetch('api/sin-fin')).body.getReader();
  out.push((await reader.read()).value.length > 0);
  await reader.cancel();
  out.push(await next());
  return out.join('|');
});</script>";

const SW_ABANDONA: &str = "
addEventListener('activate', e => e.waitUntil(clients.claim()));
addEventListener('fetch', e => {
  const name = e.request.url.split('/').pop();
  const tell = m => clients.get(e.clientId).then(c => c.postMessage(m));
  if (name === 'nunca') {
    e.respondWith(new Promise(res => {
      e.request.signal.addEventListener('abort', () => { tell('abortada'); res(new Response('tarde')); });
      tell('recibida');
    }));
  } else if (name === 'sin-fin') {
    e.respondWith(new Response(new ReadableStream({ pull(c) { c.enqueue(new Uint8Array(1 << 16)); }, cancel() { tell('cancelada'); } })));
  }
});";

// ---- precarga de navegacion ----

const PRECARGA: &str = "<script>run(async () => {
  const r = await sw().register('/sw/precarga.js', { scope: '/sw/pre/' });
  await until(r.installing || r.waiting || r.active, 'activated');
  const np = r.navigationPreload;
  const show = async () => Object.entries(await np.getState()).join(';');
  const out = [np === r.navigationPreload && np instanceof NavigationPreloadManager, await show()];
  await np.setHeaderValue('hola');
  out.push(await np.enable(), await show());
  out.push(await np.setHeaderValue('a\\nb').then(() => 'ok', e => e.name));
  return out.join('|');
});</script>";

const PRECARGA_FUERA: &str = "<script>run(async () => {
  const r = await sw().getRegistration('/sw/pre/');
  await r.navigationPreload.disable();
  return (await r.navigationPreload.getState()).enabled;
});</script>";

/// Contesta cada navegacion con su precarga, y dice si no la hay.
const SW_PRECARGA: &str = "
addEventListener('fetch', e => {
  if (e.request.mode !== 'navigate') return;
  const none = what => new Response('<title>' + what + '</title>', { headers: { 'content-type': 'text/html' } });
  e.respondWith((async () => (await e.preloadResponse) || none('sin precarga ' + e.request.method))());
});";

#[test]
fn a_navigation_is_asked_ahead_when_the_registration_wants_it() {
    let (port, served) = server();
    let mut t = Tabs::on();
    let net = net(false);
    let base = format!("http://127.0.0.1:{port}");
    let page = t.load(&net, &format!("{base}/sw/precarga"));
    assert_eq!(t.title(page), "true|enabled,false;headerValue,true||enabled,true;headerValue,hola|TypeError");
    assert_eq!(t.go(page, &net, &format!("{base}/sw/precarga-fuera")), "false");
    let asked = || served.lock().unwrap().preloads.clone();
    let count = |path: &str| served.lock().unwrap().log.iter().filter(|x| x.0 == path).count();
    // Desactivada: no hay `preloadResponse` ni sale nada.
    let visit = |t: &mut Tabs, path: &str| t.visit(1, &net, Request::navigate(Url::parse(&format!("{base}{path}")).unwrap())).unwrap().1;
    assert_eq!(visit(&mut t, "/sw/pre/pagina"), "sin precarga GET");
    assert_eq!((count("/sw/pre/pagina"), asked().len()), (0, 0));
    assert_eq!(t.go(page, &net, &format!("{base}/sw/precarga")), "true|enabled,false;headerValue,hola||enabled,true;headerValue,hola|TypeError");
    // Activada: una sola peticion, con su cabecera, que es la respuesta.
    assert_eq!(visit(&mut t, "/sw/pre/pagina"), "precargada");
    assert_eq!((count("/sw/pre/pagina"), asked()), (1, vec![("/sw/pre/pagina".to_string(), "hola".to_string())]));
    // Una redireccion precargada se sigue como las demas.
    assert_eq!(visit(&mut t, "/sw/pre/salta"), "127.0.0.1 false");
    assert_eq!(count("/sw/pre/salta"), 1);
    t.clean();
}

// ---- workers y `keepalive` ----

const OBREROS: &str = "<script>run(async () => {
  await sw().register('/sw/obreros.js');
  if (!sw().controller) await new Promise(r => sw().addEventListener('controllerchange', r));
  const said = w => new Promise((res, bad) => { w.onmessage = e => res(e.data); w.onerror = () => bad(new Error('worker')); });
  const text = async (u, o) => (await fetch(u, o)).text();
  // El primero, para que el service worker sepa cual es la pagina.
  await text('api/lista');
  const w = new Worker('obrero.js');
  const out = [await said(w), await text('api/pedido')];
  const m = new Worker('obrero-modulo.js', { type: 'module' });
  out.push(await said(m));
  const s = new SharedWorker('compartido.js');
  out.push(await new Promise(res => { s.port.onmessage = e => res(e.data); }));
  const f = new Worker('/fuera-obrero.js');
  out.push(await said(f));
  const code = \"fetch('\" + location.origin + \"/sw/api/synth').then(r => r.text()).then(t => postMessage(t))\";
  out.push(await said(new Worker(URL.createObjectURL(new Blob([code])))));
  out.push(await text('api/synth', { keepalive: true }));
  out.push(await text('api/lista'));
  w.terminate();
  m.terminate();
  let left;
  do { left = await text('api/lista'); } while (/obrero|modulo/.test(left));
  out.push(left);
  addEventListener('pagehide', () => navigator.sendBeacon('api/baliza', 'adios'));
  return out.join('|');
});</script>";

/// Apunta el identificador que da a cada worker y lo reconoce en lo que pide despues.
const SW_OBREROS: &str = "
const ids = {};
let page = '', asked = '';
const who = id => id === page ? 'pagina' : Object.keys(ids).find(k => ids[k] === id) || 'otro';
addEventListener('activate', e => e.waitUntil(clients.claim()));
addEventListener('fetch', e => {
  const r = e.request, name = r.url.split('/').pop();
  const say = (body, type) => e.respondWith(new Response(body, { headers: { 'content-type': type || 'text/plain' } }));
  if (['obrero.js', 'obrero-modulo.js', 'compartido.js'].includes(name)) {
    ids[name] = e.resultingClientId;
    if (name === 'obrero.js') asked = [r.destination, r.mode, who(e.clientId), e.resultingClientId.length > 0].join();
    e.respondWith(fetch(r));
  } else if (name === 'synth') say('del sw ' + who(e.clientId));
  else if (name === 'pedido') say(asked);
  else if (name === 'imp.js') say(\"self.imp = 'importado';\", 'text/javascript');
  else if (name === 'mod.js') say(\"export const x = 'modulo';\", 'text/javascript');
  else if (name === 'lista') {
    page = e.clientId;
    const line = c => [c.type, who(c.id), c.frameType].join(':');
    e.respondWith(clients.matchAll({ type: 'all' }).then(all => new Response(all.map(line).sort().join())));
  } else if (name === 'baliza') e.respondWith(fetch('api/baliza-vista?' + who(e.clientId) + r.method));
});";

#[test]
fn workers_are_clients_and_their_requests_reach_the_worker() {
    let (port, served) = server();
    let mut t = Tabs::on();
    let net = net(false);
    let page = t.load(&net, &format!("http://127.0.0.1:{port}/sw/obreros"));
    let got = t.title(page);
    let parts: Vec<&str> = got.split('|').collect();
    let all = "sharedworker:compartido.js:none,window:pagina:top-level,worker:obrero-modulo.js:none,worker:obrero.js:none";
    let expected = [
        "importado del sw obrero.js",
        "worker,same-origin,pagina,true",
        "modulo",
        "del sw compartido.js",
        // Fuera de su ambito no lo controla, aunque controle a quien lo crea.
        "red synth",
        // Uno `blob:` hereda el controlador de su documento.
        "del sw pagina",
        "del sw pagina",
        all,
        "sharedworker:compartido.js:none,window:pagina:top-level",
    ];
    assert_eq!(parts, expected);
    // Lo que el documento manda al irse pasa por el service worker que lo controlaba.
    t.go(page, &net, &format!("http://127.0.0.1:{port}/sw/cuenta"));
    let end = Instant::now() + Duration::from_secs(30);
    let beacons = || served.lock().unwrap().heads.iter().filter(|h| h.0.contains("baliza")).map(|h| h.0.clone()).collect::<Vec<_>>();
    while beacons().is_empty() {
        assert!(Instant::now() < end, "sin baliza");
        t.pump();
    }
    assert_eq!(beacons(), ["/sw/api/baliza-vista?paginaPOST"]);
    t.clean();
}

// ---- navegaciones ----

/// Registra el que responde las navegaciones y espera a que la controle.
const CON_NAV: &str = "<script>run(async () => {
  await sw().register('/sw/nav.js');
  if (!sw().controller) await new Promise(r => sw().addEventListener('controllerchange', r));
  return 'listo';
});</script>";

/// Lo que dice cada documento de las navegaciones: su titulo es `what`, y si va en un marco se lo
/// cuenta a la pagina con su nombre.
fn says(what: &str) -> String {
    format!(
        "<!DOCTYPE html><title>empezando</title><script>document.title = {what}; if (parent !== window) parent.postMessage([name, document.title], '*');</script>"
    )
}

/// Contesta las navegaciones segun el ultimo tramo de la URL; lo que no nombra va a la red.
const SW_NAV: &str = r#"
const other = 'http://localhost:' + location.port;
const says = what => '<!DOCTYPE html><title>empezando</title><script>document.title = ' + what
  + "; if (parent !== window) parent.postMessage([name, document.title], '*');<\/script>";
addEventListener('install', e => e.waitUntil(caches.open('n').then(c => c.add('nav/guardada'))));
addEventListener('activate', e => e.waitUntil(clients.claim()));
addEventListener('fetch', e => {
  const name = new URL(e.request.url).pathname.split('/').pop();
  const page = (what, headers) => e.respondWith(new Response(says(what), { headers: { 'content-type': 'text/html', ...headers } }));
  const info = JSON.stringify([e.request.mode, e.request.destination, e.request.redirect, e.clientId === '', !!e.resultingClientId].join(' '));
  if (name === 'hecha') page("[location.pathname, 'sw', !!navigator.serviceWorker.controller].join()");
  else if (name === 'datos') page(info);
  else if (name === 'guardada') e.respondWith(caches.match(e.request));
  else if (['por-el-sw', 'a-dentro', 'a-fuera', 'a-otro'].includes(name)) e.respondWith(fetch(e.request));
  else if (name === 'salta') e.respondWith(Response.redirect('nav/hecha', 302));
  else if (name === 'opaca') e.respondWith(fetch(other + '/sw/api/pasa', { mode: 'no-cors' }));
  else if (name === 'seguida') e.respondWith(fetch('nav/a-dentro'));
  else if (name === 'aislada') page("String(crossOriginIsolated)", { 'cross-origin-opener-policy': 'same-origin', 'cross-origin-embedder-policy': 'require-corp' });
  else if (name === 'sin-marco') page("'enmarcada'", { 'x-frame-options': 'DENY' });
  else if (name === 'envio') e.respondWith(e.request.text().then(t => new Response(says(JSON.stringify(e.request.method + ' ' + t)), { headers: { 'content-type': 'text/html' } })));
  else if (name === 'muda') e.respondWith(new Promise(() => {}));
});
"#;

/// Marcos de una pagina controlada: cada uno cuenta lo que es; el que no se deja enmarcar, nada.
const MARCOS: &str = r#"<script>run(async () => {
  const got = {};
  addEventListener('message', e => { got[e.data[0]] = e.data[1]; });
  const frame = (id, src, sandbox) => new Promise(res => {
    const f = document.createElement('iframe');
    f.name = id;
    if (sandbox) f.sandbox = sandbox;
    f.onload = res;
    f.src = src;
    document.documentElement.append(f);
  });
  const all = () => ['dentro', 'salto', 'aislado'].every(n => n in got);
  await Promise.all([frame('dentro', 'hecha'), frame('salto', 'a-dentro'), frame('aislado', 'hecha', 'allow-scripts'), frame('negado', 'sin-marco')]);
  await new Promise(res => { const wait = () => all() ? res() : setTimeout(wait, 20); wait(); });
  return ['dentro', 'salto', 'aislado', 'negado'].map(n => got[n] || '-').join('|');
});</script>"#;

impl Tabs {
    /// Una navegacion como la de la aplicacion: por `fetch_tab`, un salto por cada redireccion, y
    /// el documento en una pagina nueva del proceso que piden sus cabeceras. Su pagina, su URL y
    /// su titulo.
    fn visit(&mut self, tab: u64, net: &NetContext, request: Request) -> Result<(String, String), NetError> {
        let mut fetch = self.p.fetch_tab(tab, net, request);
        let (mut head, mut body) = (None, Vec::new());
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            match fetch.try_recv() {
                Some(Event::Head(h)) => match h.next.clone() {
                    Some(next) => fetch = self.p.fetch_tab(tab, net, *next),
                    None => head = Some(h),
                },
                Some(Event::Data(d)) => body.extend(d),
                Some(Event::Done { .. }) => break,
                Some(Event::Error(e)) => return Err(e),
                Some(Event::Progress { .. }) => {}
                None => {
                    assert!(Instant::now() < end, "la navegacion no acaba; consola: {:?}", self.mine.last().map(|p| self.p.console(*p)));
                    self.pump();
                }
            }
        }
        let head = head.expect("sin cabecera");
        let key = self.p.tab_document_key(tab, &head, net.incognito);
        let page = self.p.create_page(PageOptions { key, net: net.clone(), width: 320, height: 200, scale: 1.0, zoom: 1.0, visible: true }).unwrap();
        self.p.tab_page(tab, page);
        self.mine.push(page);
        let doc = self.p.load_document(page, &head, String::new(), 1).unwrap();
        assert!(self.p.document_data(page, doc, &body));
        self.p.document_end(page, doc, None);
        Ok((head.url.to_string(), self.title(page)))
    }

    fn navigate(&mut self, tab: u64, url: &str) -> Result<(String, String), NetError> {
        self.visit(tab, &net(false), Request::navigate(Url::parse(url).unwrap()))
    }
}

/// Las pestanas con el service worker de las navegaciones ya al mando, y la raiz de su servidor.
fn with_navigations() -> (Tabs, String, Arc<Mutex<Served>>) {
    let (port, served) = server();
    let mut t = Tabs::on();
    let root = format!("http://127.0.0.1:{port}");
    assert_eq!(t.result(&net(false), &format!("{root}/sw/registra-nav")), "listo");
    (t, root, served)
}

#[test]
fn a_navigation_is_answered_by_the_worker_of_its_scope() {
    let (mut t, root, served) = with_navigations();
    let at = |path: &str| format!("{root}{path}");
    // La construida por el script: la URL es la pedida y el documento nace controlado.
    assert_eq!(t.navigate(1, &at("/sw/nav/hecha")).unwrap(), (at("/sw/nav/hecha"), "/sw/nav/hecha,sw,true".into()));
    // La guardada al instalarse: sin red.
    assert_eq!(t.navigate(2, &at("/sw/nav/guardada")).unwrap().1, "guardada true");
    assert_eq!(t.navigate(3, &at("/sw/nav/datos")).unwrap().1, "navigate document manual true true");
    // Sin `respondWith`, la red, tambien controlada.
    assert_eq!(t.navigate(4, &at("/sw/nav/red")).unwrap().1, "red true");
    assert_eq!(t.navigate(5, &at("/sw/nav/por-el-sw")).unwrap().1, "red true");
    assert_eq!(asked(&served, "/sw/nav/hecha"), 0);
    assert_eq!(asked(&served, "/sw/nav/guardada"), 1, "solo al instalarse");
    assert_eq!(asked(&served, "/sw/nav/por-el-sw"), 1);
    // La recarga forzada no pasa por el: ni le pregunta ni nace controlada.
    let mut hard = Request::navigate(Url::parse(&at("/sw/nav/hecha")).unwrap());
    hard.cache = rsm_net::CacheMode::Reload;
    assert_eq!(t.visit(6, &net(false), hard).unwrap().1, "red false");
    // Incognito no tiene ese registro.
    assert_eq!(t.visit(7, &net(true), Request::navigate(Url::parse(&at("/sw/nav/hecha")).unwrap())).unwrap().1, "red false");
    t.clean();
}

#[test]
fn a_form_sent_to_a_controlled_scope_reaches_the_worker_with_its_body() {
    let (mut t, root, served) = with_navigations();
    let url = Url::parse(&format!("{root}/sw/nav/envio")).unwrap();
    let mut form = Request::navigate(url.clone());
    (form.method, form.body) = (rsm_net::Method::Post, rsm_net::Body::from("a=1"));
    assert_eq!(t.visit(1, &net(false), form.clone()).unwrap().1, "POST a=1");
    assert_eq!(asked(&served, "/sw/nav/envio"), 0);
    // El que el hilo manda a la red sale una vez.
    form.url = Url::parse(&format!("{root}/sw/nav/por-el-sw")).unwrap();
    assert_eq!(t.visit(1, &net(false), form).unwrap().1, "red true");
    assert_eq!(asked(&served, "/sw/nav/por-el-sw"), 1);
    t.clean();
}

#[test]
fn a_navigation_the_worker_never_answers_goes_to_the_network() {
    let (port, _) = server();
    // El plazo del evento, corto.
    let mut t = Tabs::new(Some(short()));
    let root = format!("http://127.0.0.1:{port}");
    assert_eq!(t.result(&net(false), &format!("{root}/sw/registra-nav")), "listo");
    assert_eq!(t.navigate(1, &format!("{root}/sw/nav/muda")).unwrap().1, "red true");
}

#[test]
fn every_redirect_of_a_navigation_is_asked_again_by_scope() {
    let (mut t, root, served) = with_navigations();
    let at = |path: &str| format!("{root}{path}");
    let port = root.rsplit(':').next().unwrap().to_string();
    // `respondWith(fetch(event.request))` ante un 302 de la red: se sigue la `Location` que vio el
    // navegador, y el destino se vuelve a preguntar.
    assert_eq!(t.navigate(1, &at("/sw/nav/a-dentro")).unwrap(), (at("/sw/nav/hecha"), "/sw/nav/hecha,sw,true".into()));
    assert_eq!(asked(&served, "/sw/nav/a-dentro"), 1);
    // Fuera del alcance, y a otro origen.
    assert_eq!(t.navigate(2, &at("/sw/nav/a-fuera")).unwrap(), (at("/fuera"), "127.0.0.1 false".into()));
    assert_eq!(t.navigate(3, &at("/sw/nav/a-otro")).unwrap(), (format!("http://localhost:{port}/fuera"), "localhost false".into()));
    // La que construye el script.
    assert_eq!(t.navigate(4, &at("/sw/nav/salta")).unwrap().0, at("/sw/nav/hecha"));
    // Una opaca, o una ya redirigida, no es un documento.
    for (tab, path) in [(5, "/sw/nav/opaca"), (6, "/sw/nav/seguida")] {
        assert!(t.navigate(tab, &at(path)).is_err(), "{path}");
    }
    t.clean();
}

#[test]
fn frames_of_a_controlled_page_are_asked_like_any_navigation() {
    let (mut t, root, served) = with_navigations();
    let got = t.result(&net(false), &format!("{root}/sw/nav/marcos"));
    // El aislado sin su origen no es cliente: va a la red. El que no se deja enmarcar no se ve.
    assert_eq!(got, "/sw/nav/hecha,sw,true|/sw/nav/hecha,sw,true|red aislado|-", "consola: {:?}", t.p.console(t.mine[1]));
    assert_eq!(asked(&served, "/sw/nav/hecha"), 1, "solo el aislado");
    t.clean();
}

#[test]
fn the_headers_of_a_worker_choose_the_process_of_its_document() {
    let (mut t, root, _) = with_navigations();
    assert_eq!(t.navigate(1, &format!("{root}/sw/nav/aislada")).unwrap().1, "true");
    t.clean();
}

const PUERTOS_REGISTRA: &str = "<script>run(async () => {
  await sw().register('puertos.js');
  await sw().ready;
  return 'listo';
});</script>";

/// Puertos en los dos sentidos, empezando con el hilo parado: lo que se escribe en un puerto antes
/// de que llegue a su destino no se pierde.
const PUERTOS: &str = "<script>run(async () => {
  const box = () => {
    const got = [], waiting = [];
    return { put: v => waiting.length ? waiting.shift()(v) : got.push(v), get: () => got.length ? Promise.resolve(got.shift()) : new Promise(r => waiting.push(r)) };
  };
  const c = sw().controller;
  const ch = new MessageChannel(), a = box();
  ch.port1.onmessage = e => a.put(e);
  ch.port1.postMessage('antes');
  c.postMessage('eco', [ch.port2]);
  ch.port1.postMessage('despues');
  const out = [(await a.get()).data, (await a.get()).data];
  const more = await a.get(), b = box();
  out.push(more.data, more.ports.length, more.ports[0] instanceof MessagePort);
  more.ports[0].onmessage = e => b.put(e.data);
  more.ports[0].postMessage('por el segundo');
  out.push(await b.get());
  const m = box(), d = box();
  sw().onmessage = e => m.put(e);
  c.postMessage('dame');
  const e = await m.get();
  out.push(e.data, e.ports.length);
  e.ports[0].onmessage = x => d.put(x.data);
  out.push(await d.get());
  e.ports[0].postMessage('vuelta');
  out.push(await d.get());
  return out.join('|');
});</script>";

const SW_PUERTOS: &str = "
addEventListener('activate', e => e.waitUntil(clients.claim()));
addEventListener('message', e => e.waitUntil(new Promise(done => {
  if (e.data === 'eco') {
    const p = e.ports[0];
    let n = 0;
    p.onmessage = m => {
      p.postMessage('eco ' + m.data);
      if (++n === 2) {
        const ch = new MessageChannel();
        ch.port1.onmessage = x => { ch.port1.postMessage('eco ' + x.data); done(); };
        p.postMessage('otro', [ch.port2]);
      }
    };
  } else {
    const ch = new MessageChannel();
    ch.port1.onmessage = x => { ch.port1.postMessage('el hilo oyo ' + x.data); done(); };
    ch.port1.postMessage('desde el hilo');
    e.source.postMessage('toma', [ch.port2]);
  }
})));";

/// Otra ventana, de otro origen, que contesta: `frame` la abre y `ask` espera su respuesta.
const CON_ECO: &str = "<script>
const frame = () => new Promise(res => {
  const f = document.createElement('iframe');
  f.src = 'http://localhost:PORT/sw/eco-marco';
  f.onload = () => res(f.contentWindow);
  document.documentElement.append(f);
});
const ask = (w, s) => new Promise(res => { onmessage = e => res(e.data); w.postMessage(s, '*'); });
</script>";

const ECO_MARCO: &str = "<!DOCTYPE html><script>
onmessage = e => {
  if (e.data !== 'puerto') return e.source.postMessage('eco ' + e.data, '*');
  const p = e.ports[0];
  p.onmessage = m => p.postMessage('eco ' + m.data);
};
</script>";

/// Activado, ya no vuelve a arrancar.
const SW_NUNCA: &str = "
if (self.registration.active) for (;;);
addEventListener('activate', e => e.waitUntil(clients.claim()));";

/// Activado, cada arranque tarda unos segundos, con lo que sus mensajes esperan en el navegador.
const SW_LENTO: &str = "
if (self.registration.active) { const end = Date.now() + 4000; while (Date.now() < end); }
addEventListener('activate', e => e.waitUntil(clients.claim()));
addEventListener('message', e => e.waitUntil(new Promise(done => {
  const p = e.ports[0], got = [];
  const say = t => clients.matchAll().then(all => { all.forEach(c => c.postMessage(t)); done(); });
  if (!p) return say('sin puerto');
  p.onmessage = m => {
    if (e.data === 'mide') {
      p.postMessage(m.data.length);
      if (got.push(0) === 5) done();
    } else if (got.push(m.data) && m.data === 'fin') say('llego ' + got.join());
  };
})));";

const NUNCA_REGISTRA: &str = "<script>run(async () => {
  await sw().register('nunca.js');
  await sw().ready;
  return 'listo';
});</script>";

const LENTO_REGISTRA: &str = "<script>run(async () => {
  await sw().register('lento.js');
  await sw().ready;
  return 'listo';
});</script>";

/// Mas de lo que cabe en la ventana del proceso, a un puerto cuyo mensaje no va a llegar.
const ATASCO: &str = "<script>run(async () => {
  const w = await frame();
  const out = [await ask(w, 'antes')];
  const ch = new MessageChannel();
  sw().controller.postMessage('nunca', [ch.port2]);
  const big = new Uint8Array(70 * 1024);
  for (let i = 0; i < 2000; i++) ch.port1.postMessage(big);
  out.push(await ask(w, 'despues'));
  return out.join('|');
});</script>";

const DEJA_ATASCO: &str = "<script>run(async () => {
  const ch = new MessageChannel();
  sw().controller.postMessage('nunca', [ch.port2]);
  const big = new Uint8Array(70 * 1024);
  for (let i = 0; i < 2000; i++) ch.port1.postMessage(big);
  return 'mandado';
});</script>";

const OTRA_VENTANA: &str = "<script>run(async () => ask(await frame(), 'sigue'));</script>";

const DEJA_MENSAJES: &str = "<script>run(async () => {
  const ch = new MessageChannel();
  sw().controller.postMessage('junta', [ch.port2]);
  for (const s of ['uno', 'dos', 'fin']) ch.port1.postMessage(s);
  return 'mandado';
});</script>";

/// Con un canal propio hacia otra ventana mientras lo que mando el documento anterior espera.
const RECOGE: &str = "<script>run(async () => {
  const got = new Promise(res => { sw().onmessage = e => res(e.data); });
  const w = await frame();
  const ch = new MessageChannel();
  const mine = new Promise(res => { ch.port1.onmessage = e => res(e.data); });
  w.postMessage('puerto', '*', [ch.port2]);
  const report = await got;
  ch.port1.postMessage('mio');
  return report + '|' + await mine;
});</script>";

/// Mensajes grandes a un puerto que espera: de los ultimos se anuncia el destino antes de mandar
/// los datos, que salen cuando el puerto ya llego.
const GRANDES: &str = "<script>run(async () => {
  const ch = new MessageChannel(), got = [];
  const all = new Promise(res => { ch.port1.onmessage = e => { if (got.push(e.data) === 5) res(got.join()); }; });
  sw().controller.postMessage('mide', [ch.port2]);
  for (let i = 0; i < 5; i++) ch.port1.postMessage(new Uint8Array((5 << 20) + i));
  return await all;
});</script>";

// ---- servidor ----

/// Ayudas de las paginas: `run` pone en el titulo lo que devuelve la prueba, `until` espera un
/// estado y `fails` dice con que error falla un registro.
const HELPERS: &str = "<!DOCTYPE html><title>empezando</title><script>
const run = f => f().then(v => { document.title = String(v); }, e => { document.title = 'error ' + e.name + ': ' + e.message; });
const until = (w, s) => new Promise(res => { const f = () => { if (w.state === s) res(); }; w.addEventListener('statechange', f); f(); });
const sw = () => navigator.serviceWorker;
const fails = (url, opts) => sw().register(url, opts).then(() => 'ok', e => e.name);
const count = async () => (await sw().getRegistrations()).length;
</script>";

const CICLO: &str = "<script>run(async () => {
  const r = await sw().register('ciclo.js');
  const w = r.installing;
  const log = [w.state];
  w.addEventListener('statechange', () => log.push(w.state));
  await until(w, 'activated');
  const ready = await sw().ready;
  const got = await sw().getRegistration();
  const all = await sw().getRegistrations();
  const before = [log.join(), new URL(r.scope).pathname, new URL(w.scriptURL).pathname, ready === r, got === r, all.length, r.updateViaCache, ready.active === w, sw().controller];
  const un = await ready.unregister();
  const after = await sw().getRegistration();
  return before.concat([un, after]).join('|');
});</script>";

const ACTUALIZA: &str = "<script>run(async () => {
  const r = await sw().register('version.js');
  await until(r.installing, 'activated');
  const old = r.active;
  const found = new Promise(res => { r.onupdatefound = () => res(r.installing); });
  const same = await r.update();
  const w = await found;
  await until(w, 'activated');
  const same2 = await sw().register('version.js');
  const quiet = await sw().register('vacio.js', { scope: 'otro/' });
  await until(quiet.installing, 'activated');
  await quiet.update();
  return [same === r, w !== old, old.state, r.active === w, same2 === r, quiet.installing, await count()].join('|');
});</script>";

const RENUEVA: &str = "<script>run(async () => {
  const r = await sw().register('version.js');
  await until(r.installing, 'activated');
  const old = r.active;
  const found = new Promise(res => { r.onupdatefound = () => res(r.installing); });
  const f = document.createElement('iframe');
  f.src = 'marco';
  document.body.append(f);
  const w = await found;
  return [w !== old, await count()].join('|');
});</script>";

const ERRORES: &str = "<script>run(async () => {
  const other = 'http://localhost:PORT/sw/';
  const out = [
    await fails('malo.js'), await fails('lanza.js'), await fails('texto.js'), await fails('redir.js'), await fails('falta.js'),
    await fails('vacio.js', { scope: '/' }), await fails(other + 'vacio.js'), await fails('vacio.js', { scope: other }),
    await fails('data:text/javascript,'), await fails('vacio.js', { type: 'otro' }), await count(),
  ];
  out.push(await fails('permitido.js', { scope: '/' }));
  const r = await sw().register('falla.js', { scope: 'falla/' });
  const w = r.installing;
  await until(w, 'redundant');
  out.push(w.state, await count());
  return out.join('|');
});</script>";

const IMPORTA: &str = "<script>run(async () => {
  const a = await sw().register('importa.js', { scope: 'a/' });
  await until(a.installing, 'activated');
  const b = await sw().register('modulo.js', { scope: 'b/', type: 'module' });
  await until(b.installing, 'activated');
  return [a.active.state, b.active.state].join();
});</script>";

const COLGADO: &str = "<script>run(async () => {
  const loop = await fails('bucle.js', { scope: 'bucle/' });
  const r = await sw().register('cuelga.js', { scope: 'cuelga/' });
  const w = r.installing;
  await until(w, 'redundant');
  const ok = await sw().register('vacio.js');
  await until(ok.installing, 'activated');
  return [loop, w.state, ok.active.state].join('|');
});</script>";

/// Muchas versiones y registros quitados: los que nadie guarda se sueltan.
const SUELTA: &str = "<script>run(async () => {
  const r = await sw().register('version.js');
  await until(r.installing, 'activated');
  const old = [];
  for (let i = 0; i < 20; i++) {
    old.push(new WeakRef(r.active));
    const found = new Promise(res => { r.onupdatefound = () => res(r.installing); });
    await r.update();
    await until(await found, 'activated');
  }
  for (let i = 0; i < 10; i++) {
    let q = await sw().register('vacio.js', { scope: 'q/' });
    await until(q.installing, 'activated');
    old.push(new WeakRef(q), new WeakRef(q.active));
    await q.unregister();
    q = null;
  }
  let alive = old.length;
  for (let k = 0; k < 100 && alive > 4; k++) {
    for (let j = 0; j < 100; j++) new Array(20000).fill(j);
    await new Promise(res => setTimeout(res, 10));
    alive = old.filter(x => x.deref() !== undefined).length;
  }
  return alive > 4 ? 'vivos ' + alive + ' de ' + old.length : 'sueltos';
});</script>";

/// Registra un hilo que se queda instalandose y otro que se activa.
const DOS: &str = "<script>run(async () => {
  await sw().register('cuelga.js', { scope: 'cuelga/' });
  const r = await sw().register('vacio.js');
  await until(r.installing, 'activated');
  return 'registrados ' + await count();
});</script>";

const APAGADO: &str = "<script>run(async () => ['serviceWorker' in navigator, 'serviceWorker' in Navigator.prototype,
  typeof ServiceWorker, typeof ServiceWorkerContainer, typeof ServiceWorkerRegistration, typeof ServiceWorkerGlobalScope,
  typeof ExtendableEvent, isSecureContext].join());</script>";

const REGISTRA: &str = "<script>run(async () => {
  const r = await sw().register('/sw/vacio.js');
  if (r.installing) await until(r.installing, 'activated');
  return 'registrado ' + await count();
});</script>";

const CUENTA: &str = "<script>run(async () => 'hay ' + await count());</script>";

const PROHIBIDO: &str = "<script>run(async () => {
  let ready = false;
  sw().ready.then(() => { ready = true; });
  const out = [await fails('/sw/vacio.js'), await count().catch(e => e.name), await sw().getRegistration().then(() => 'ok', e => e.name)];
  return out.concat([ready]).join('|');
});</script>";

const MARCO: &str = "<!DOCTYPE html><script>
try { navigator.serviceWorker; parent.postMessage('leido', '*'); } catch (e) { parent.postMessage(e.name, '*'); }
</script>";

const AISLADO: &str = "<script>onmessage = e => { document.title = e.data; };
addEventListener('load', () => { const f = document.createElement('iframe'); f.sandbox = 'allow-scripts'; f.src = '/sw/marco'; document.body.append(f); });
</script><body></body>";

const TERCERO: &str = "<script>onmessage = e => { document.title = e.data; };
addEventListener('load', () => { const f = document.createElement('iframe'); f.src = 'http://localhost:PORT/sw/en-marco'; document.body.append(f); });
</script><body></body>";

const EN_MARCO: &str = "<script>run(async () => {
  const r = await sw().register('/sw/vacio.js');
  await until(r.installing, 'activated');
  parent.postMessage('marco ' + await count(), '*');
  return 'hecho';
});</script>";

// ---- clientes ----

/// El hilo de las pruebas de clientes: toma sus clientes al activarse y contesta lo que le piden.
const SW_CLIENTES: &str = "
addEventListener('install', () => skipWaiting());
addEventListener('activate', e => e.waitUntil(clients.claim()));
addEventListener('message', e => e.waitUntil((async () => {
  const m = e.data, src = e.source;
  if (m === 'bucle') return self.serviceWorker.postMessage(m);
  if (m === 'lista') {
    const all = await clients.matchAll({ includeUncontrolled: true });
    const list = all.map(c => [new URL(c.url).pathname, c.frameType, c.visibilityState, c.focused].join(':')).join(';');
    return src.postMessage({ list, ids: all.map(c => c.id) });
  }
  const again = await clients.get(src.id);
  const none = await clients.get('00000000-0000-4000-8000-000000000000');
  const focus = await src.focus().catch(x => x.name);
  const open = await clients.openWindow('/').catch(x => x.name);
  src.postMessage({ text: m.text, bytes: new Uint8Array(m.buf).join(), from: [e instanceof ExtendableMessageEvent, e.origin === location.origin,
    new URL(src.url).pathname, src.type, src.frameType, again.id === src.id, none, src instanceof WindowClient, focus, open].join(), id: src.id });
})()));
";

/// Lo primero que hace es mirar su controlador; despues se asegura de tener uno y habla con el.
const CLIENTE: &str = "<script>const had = sw().controller !== null;
run(async () => {
  const changed = new Promise(res => sw().addEventListener('controllerchange', res, { once: true }));
  await sw().register('clientes.js');
  if (sw().controller === null) await changed;
  const c = sw().controller;
  const reply = new Promise(res => { sw().onmessage = res; });
  const buf = new Uint8Array([1, 2, 3]).buffer;
  let refused;
  try { c.postMessage(new MessageChannel().port1); } catch (x) { refused = x.name; }
  c.postMessage({ text: 'hola', buf }, [buf]);
  const e = await reply;
  if (c.state !== 'activated') await until(c, 'activated');
  const d = e.data, uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(d.id);
  return [had, buf.byteLength, refused, d.text, d.bytes, d.from, uuid, e.origin === location.origin, e.source === c, sw().controller === c, d.id].join('|');
});</script>";

/// Pide la lista de clientes a su controlador (ya lo tiene al cargarse).
const LISTA: &str = "<script>run(async () => {
  const reply = new Promise(res => { sw().onmessage = res; });
  sw().controller.postMessage('lista');
  const d = (await reply).data;
  return d.list + '|' + new Set(d.ids).size + '|' + d.ids.join();
});</script>";

const CON_MARCO: &str = "<script>run(async () => {
  const f = document.createElement('iframe');
  const loaded = new Promise(res => { f.onload = res; });
  f.src = '/sw/dentro';
  document.documentElement.append(f);
  await loaded;
  const reply = new Promise(res => { sw().onmessage = res; });
  sw().controller.postMessage('lista');
  return (await reply).data.list;
});</script><body></body>";

/// Un hilo que se escribe a si mismo sin fin.
const BUCLE: &str = "<script>run(async () => {
  await sw().register('clientes.js');
  const r = await sw().ready;
  r.active.postMessage('bucle');
  return 'escrito';
});</script>";

/// `waitUntil` que se alarga a si mismo sin fin durante `install`.
const CADENA: &str = "<script>run(async () => {
  const r = await sw().register('cadena.js', { scope: 'cadena/' });
  const w = r.installing;
  await until(w, 'redundant');
  return w.state;
});</script>";

const SW_CADENA: &str = "addEventListener('install', e => {
  const again = () => new Promise(r => setTimeout(r, 100)).then(() => { e.waitUntil(again()); });
  e.waitUntil(again());
});";

/// Cada descarga de `espera.js` da una version; no se salta la espera.
const SW_ESPERA: &str = "
addEventListener('activate', e => e.waitUntil(clients.claim()));
addEventListener('message', e => e.source.postMessage(VERSION));
";

const PRIMERA: &str = "<script>run(async () => {
  const changed = new Promise(res => sw().addEventListener('controllerchange', res, { once: true }));
  await sw().register('espera.js');
  await changed;
  return 'controlada';
});</script>";

/// Con una version activa, pide otra y la deja esperando.
const ESPERANDO: &str = "<script>run(async () => {
  const r = await sw().getRegistration();
  const found = new Promise(res => { r.onupdatefound = () => res(r.installing); });
  await r.update();
  await until(await found, 'installed');
  return 'esperando';
});</script>";

/// Que version controla la pagina y si hay otra esperando.
const CUAL: &str = "<script>run(async () => {
  const reply = new Promise(res => { sw().onmessage = res; });
  sw().controller.postMessage('cual');
  const v = (await reply).data;
  const r = await sw().getRegistration();
  return v + ' ' + (r.waiting !== null);
});</script>";

/// `postMessage` sin lista de transferencia no pregunta por un segundo argumento que no esta: ni en
/// la pagina ni en el service worker.
const PROTOTIPO: &str = "<script>run(async () => {
  await sw().register('prototipo.js');
  if (!sw().controller) await new Promise(res => sw().addEventListener('controllerchange', res, { once: true }));
  const got = [], replies = new Promise(res => { sw().onmessage = e => { if (got.push(e.data) === 2) res(); }; });
  let hits = 0;
  Object.defineProperty(Object.prototype, '1', { configurable: true, get() { hits++; return [new ArrayBuffer(1)]; } });
  sw().controller.postMessage('hola');
  delete Object.prototype[1];
  await replies;
  return [hits, ...got].join();
});</script>";

const SW_PROTOTIPO: &str = "
addEventListener('activate', e => e.waitUntil(clients.claim()));
addEventListener('message', e => {
  let hits = 0;
  Object.defineProperty(Object.prototype, '1', { configurable: true, get() { hits++; return [new ArrayBuffer(1)]; } });
  try { e.source.postMessage(e.data); } finally { delete Object.prototype[1]; }
  e.source.postMessage(hits);
});
";

/// Seis tandas de 30 mensajes de 1 MiB, cada una pedida al recibir la anterior.
const RONDAS: &str = "<script>run(async () => {
  await sw().register('inunda.js');
  if (!sw().controller) await new Promise(res => sw().addEventListener('controllerchange', res, { once: true }));
  let got = 0, next;
  sw().onmessage = () => { if (++got % 30 === 0) next(); };
  for (let round = 0; round < 6; round++) {
    const done = new Promise(res => { next = res; });
    sw().controller.postMessage(30);
    await done;
  }
  return 'recibidos ' + got;
});</script>";

/// Pide la inundacion y cuenta lo que llega.
const INUNDA: &str = "<script>run(async () => {
  await sw().register('inunda.js');
  if (!sw().controller) await new Promise(res => sw().addEventListener('controllerchange', res, { once: true }));
  let got = 0;
  sw().onmessage = () => { document.title = 'recibidos ' + ++got; };
  sw().controller.postMessage(0);
  return 'pedido';
});</script>";

/// Con un numero, contesta con tantos mensajes de 1 MiB; con 0, manda 150 pasado un rato, sin
/// esperar a nadie, y lo dice pidiendo `inundado`.
const SW_INUNDA: &str = "
addEventListener('activate', e => e.waitUntil(clients.claim()));
addEventListener('message', e => {
  const src = e.source, data = new ArrayBuffer(1 << 20);
  const post = count => { for (let i = 0; i < count; i++) src.postMessage(data); };
  if (e.data) return post(e.data);
  e.waitUntil(new Promise(res => setTimeout(() => { post(150); fetch('inundado').then(res, res); }, 1500)));
});
";

/// La pagina cambia todo lo de fabrica (los chivatos de `traps.js`) antes de usar la API por
/// primera vez; lo que ella usa despues lo guardo antes.
const TRAMPAS: &str = r#"
const P_ = Promise.prototype.then, setTitle = gopd(Document.prototype, 'title').set, later = setTimeout.bind(window);
let log = '';
const done = () => {
  on = false;
  later(() => Ap(setTitle, document, ['fin ' + log + ' seen=' + seen.filter(k => k !== 'Object.prototype.then').join(' ')]), 100);
};
const then = (p, f) => { on = false; Ap(P_, p, [f, e => { log += ' error ' + e.name + ': ' + e.message; done(); }]); on = true; };
addEventListener('load', () => {
  spy();
  const c = navigator.serviceWorker;
  c.oncontrollerchange = null;
  then(c.register('trampas.js'), r => {
    log += 'r';
    const w = r.installing;
    let over = false;
    const rest = () => then(c.ready, () => { log += 'y'; then(c.getRegistration(), () => { log += 'g'; then(c.getRegistrations(), () => {
      log += 'l'; then(r.update(), () => { log += 'u'; then(r.unregister(), () => { log += 'n'; over = true; done(); }); }); }); }); });
    w.onstatechange = () => {
      if (w.state === 'installed') log += 'i';
      if (w.state === 'activated') { log += 'a'; rest(); }
      // Tras `unregister` es lo que toca; antes, la instalacion fallo.
      if (w.state === 'redundant' && !over) { log += 'X'; done(); }
    };
  });
});
"#;

/// El script del hilo: pone los chivatos en su global y la instalacion falla si algo de la API los
/// toco.
const SW_TRAMPAS: &str = "
const Later = setTimeout.bind(self), P = Promise, listen = addEventListener.bind(self);
spy();
listen('install', e => {
  skipWaiting();
  e.waitUntil(new P((ok, bad) => Later(() => { const n = seen.length; if (n === 0 || (n === 1 && seen[0] === 'Object.prototype.then')) ok(); else bad(); }, 50)));
});
onactivate = e => { e.waitUntil(1); };
";

fn traps() -> String {
    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../engine/tests/common/traps.js")).unwrap()
}

const SW_CICLO: &str = "
self.addEventListener('install', e => {
  const ok = self instanceof ServiceWorkerGlobalScope && self instanceof WorkerGlobalScope
    && registration.scope.endsWith('/sw/') && self.serviceWorker.state === 'installing'
    && registration.installing === self.serviceWorker && typeof XMLHttpRequest === 'undefined'
    && typeof Worker === 'undefined' && typeof document === 'undefined' && e instanceof ExtendableEvent && e.isTrusted;
  e.waitUntil(ok ? new Promise(r => setTimeout(r, 150)).then(() => fetch('dep.js')).then(r => r.text()).then(t => { if (!t) throw 1; })
    : Promise.reject(new Error('global')));
});
onactivate = e => {
  e.waitUntil(self.serviceWorker.state === 'activating' ? Promise.resolve() : Promise.reject(new Error('estado')));
};
";

/// 64 workers que se llenan a la vez hasta que no cabe mas, y uno de sobra.
const LLENO: &str = "<script>run(async () => {
  const src = 'onmessage = () => { const keep = []; try { for (;;) keep.push(new Uint8Array(1 << 20).fill(1)); } catch (e) { self.keep = keep; postMessage([e.name, keep.length]); } }; postMessage(0);';
  const url = URL.createObjectURL(new Blob([src]));
  const next = w => new Promise(res => { w.onmessage = e => res(e.data); w.onerror = () => res('error'); });
  self.ws = Array.from({ length: 64 }, () => new Worker(url));
  await Promise.all(ws.map(next));
  const full = ws.map(next);
  ws.forEach(w => w.postMessage(1));
  const got = await Promise.all(full);
  return [got.every(g => g[0] === 'RangeError'), got.reduce((s, g) => s + g[1], 0), await next(new Worker(url))].join('|');
});</script>";

/// Lo que se sirve y lo que se pidio.
#[derive(Default)]
struct Served {
    /// Peticiones de `version.js`: cada una cambia el script.
    versions: u32,
    /// Ruta y si llevaba `Service-Worker: script`.
    log: Vec<(String, bool)>,
    /// Ruta, y metodo y `Sec-Fetch-Mode` de cada peticion.
    heads: Vec<(String, String)>,
    /// Ruta y valor de las que llevaban la cabecera de precarga.
    preloads: Vec<(String, String)>,
}

fn server() -> (u16, Arc<Mutex<Served>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let served = Arc::new(Mutex::new(Served::default()));
    let state = served.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let state = state.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                let target = req.split_whitespace().nth(1).unwrap_or("/");
                // Por un proxy llega la URL entera.
                let path = match target.strip_prefix("http://") {
                    Some(rest) => rest.find('/').map_or("/", |i| &rest[i..]),
                    None => target,
                };
                let marked = req.to_ascii_lowercase().contains("\r\nservice-worker: script\r\n");
                let method = req.split_whitespace().next().unwrap_or_default();
                let mode = req.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("sec-fetch-mode: ").map(str::to_string));
                let head = (path.to_string(), format!("{method} {}", mode.unwrap_or_default()));
                state.lock().unwrap().log.push((path.to_string(), marked));
                state.lock().unwrap().heads.push(head);
                if let Some(v) = req.lines().find_map(|l| l.strip_prefix("service-worker-navigation-preload: ")) {
                    state.lock().unwrap().preloads.push((path.to_string(), v.to_string()));
                }
                let (status, kind, extra, body) = route(path, &state);
                let body = body.replace("PORT", &port.to_string());
                let extra = extra.replace("PORT", &port.to_string());
                let head = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(body.as_bytes());
            });
        }
    });
    (port, served)
}

fn route(path: &str, state: &Mutex<Served>) -> (&'static str, &'static str, &'static str, String) {
    let page = |body: &str| ("200 OK", "text/html; charset=utf-8", "", format!("{HELPERS}{body}"));
    let js = |body: &str| ("200 OK", "text/javascript", "", body.to_string());
    match path {
        "/sw/ciclo" => page(CICLO),
        "/sw/actualiza" => page(ACTUALIZA),
        "/sw/renueva" => page(RENUEVA),
        "/sw/errores" => page(ERRORES),
        "/sw/importa" => page(IMPORTA),
        "/sw/colgado" => page(COLGADO),
        "/sw/apagado" => page(APAGADO),
        "/sw/suelta" => page(SUELTA),
        "/sw/dos" => page(DOS),
        "/sw/registra" => page(REGISTRA),
        "/sw/cuenta" => page(CUENTA),
        "/sw/prohibido" => page(PROHIBIDO),
        "/sw/marco" => ("200 OK", "text/html", "", MARCO.to_string()),
        "/sw/aislado" => page(AISLADO),
        "/sw/tercero" => page(TERCERO),
        "/sw/en-marco" => page(EN_MARCO),
        "/sw/sin-worker" => ("200 OK", "text/html", "Content-Security-Policy: worker-src 'none'\r\n", format!("{HELPERS}{PROHIBIDO}")),
        "/sw/cliente" => page(CLIENTE),
        "/sw/lista" | "/sw/dentro" => page(LISTA),
        "/sw/con-marco" => page(CON_MARCO),
        "/sw/bucle" => page(BUCLE),
        "/sw/cadena" => page(CADENA),
        "/sw/primera" => page(PRIMERA),
        "/sw/esperando" => page(ESPERANDO),
        "/sw/cual" => page(CUAL),
        "/sw/prototipo" => page(PROTOTIPO),
        "/sw/rondas" => page(RONDAS),
        "/sw/inunda" => page(INUNDA),
        "/sw/lleno" => page(LLENO),
        "/sw/prototipo.js" => js(SW_PROTOTIPO),
        "/sw/inunda.js" => js(SW_INUNDA),
        "/sw/clientes.js" => js(SW_CLIENTES),
        "/sw/puertos-registra" => page(PUERTOS_REGISTRA),
        "/sw/puertos" => page(PUERTOS),
        "/sw/puertos.js" => js(SW_PUERTOS),
        "/sw/eco-marco" => ("200 OK", "text/html", "", ECO_MARCO.to_string()),
        "/sw/nunca.js" => js(SW_NUNCA),
        "/sw/lento.js" => js(SW_LENTO),
        "/sw/nunca-registra" => page(NUNCA_REGISTRA),
        "/sw/lento-registra" => page(LENTO_REGISTRA),
        "/sw/atasco" => page(&format!("{CON_ECO}{ATASCO}")),
        "/sw/deja-atasco" => page(DEJA_ATASCO),
        "/sw/otra-ventana" => page(&format!("{CON_ECO}{OTRA_VENTANA}")),
        "/sw/deja-mensajes" => page(DEJA_MENSAJES),
        "/sw/recoge" => page(&format!("{CON_ECO}{RECOGE}")),
        "/sw/grandes" => page(GRANDES),
        "/sw/cadena.js" => js(SW_CADENA),
        "/sw/espera.js" => {
            let mut s = state.lock().unwrap();
            s.versions += 1;
            js(&SW_ESPERA.replace("VERSION", &s.versions.to_string()))
        }
        "/sw/trampas" => {
            ("200 OK", "text/html; charset=utf-8", "", format!("<!DOCTYPE html><title>empezando</title><script>{}</script><script>{TRAMPAS}</script>", traps()))
        }
        "/sw/trampas.js" => js(&format!("var window = self;\n{}\n{SW_TRAMPAS}", traps())),
        "/sw/ciclo.js" => js(SW_CICLO),
        "/sw/intercepta" => page(INTERCEPTA),
        "/sw/intercepta.js" => js(SW_INTERCEPTA),
        "/sw/api/pasa" => ("200 OK", "text/plain", "", "red pasa".into()),
        "/sw/api/por-el-sw" => ("200 OK", "text/plain", "", "red por-el-sw".into()),
        "/sw/api/guardado" => ("200 OK", "text/plain", "", "red guardado".into()),
        "/sw/opacas" => page(OPACAS),
        "/sw/opacas-coep" => ("200 OK", "text/html; charset=utf-8", "Cross-Origin-Embedder-Policy: require-corp\r\n", format!("{HELPERS}{OPACAS}")),
        "/sw/opacas.js" => js(SW_OPACAS),
        "/sw/guarda" => page(GUARDA),
        "/sw/sin-red" => page(SIN_RED),
        "/sw/sin-red.js" => js(SW_SIN_RED),
        "/sw/api/gorda" => ("200 OK", "text/plain", "", "a".repeat(200_000)),
        "/sw/api/foto.svg" => ("200 OK", "image/svg+xml", "", FOTO.to_string()),
        "/sw/api/ajena" => ("200 OK", "text/plain", "", "secreto".into()),
        "/sw/dato" => ("200 OK", "text/plain", "", "red".into()),
        "/sw/precarga" => page(PRECARGA),
        "/sw/precarga-fuera" => page(PRECARGA_FUERA),
        // Su `connect-src` no mira la recogida de la precarga.
        "/sw/precarga.js" => ("200 OK", "text/javascript", "Content-Security-Policy: connect-src 'none'\r\n", SW_PRECARGA.to_string()),
        "/sw/pre/pagina" => ("200 OK", "text/html", "", says("'precargada'")),
        "/sw/pre/salta" => ("302 Found", "text/plain", "Location: /fuera\r\n", String::new()),
        "/sw/obreros" => page(OBREROS),
        "/sw/obreros.js" => js(SW_OBREROS),
        "/sw/obrero.js" => js("importScripts('api/imp.js'); fetch('api/synth').then(r => r.text()).then(t => postMessage(self.imp + ' ' + t));"),
        "/sw/obrero-modulo.js" => js("import { x } from './api/mod.js'; postMessage(x);"),
        "/sw/compartido.js" => js("onconnect = e => fetch('api/synth').then(r => r.text()).then(t => e.ports[0].postMessage(t));"),
        "/fuera-obrero.js" => js("fetch('/sw/api/synth').then(r => r.text()).then(t => postMessage(t));"),
        "/sw/api/synth" => ("200 OK", "text/plain", "", "red synth".into()),
        "/sw/registra-nav" => page(CON_NAV),
        "/sw/nav.js" => js(SW_NAV),
        "/sw/nav/marcos" => page(MARCOS),
        // Quita su marco al dejar de verse.
        "/sw/nav/quita" => {
            page("<iframe src=muda></iframe><script>addEventListener('visibilitychange', () => document.querySelector('iframe').remove());</script>")
        }
        "/sw/nav/a-dentro" => ("302 Found", "text/plain", "Location: /sw/nav/hecha\r\n", String::new()),
        "/sw/nav/a-fuera" => ("302 Found", "text/plain", "Location: /fuera\r\n", String::new()),
        "/sw/nav/a-otro" => ("302 Found", "text/plain", "Location: http://localhost:PORT/fuera\r\n", String::new()),
        "/fuera" => ("200 OK", "text/html", "", says("location.hostname + ' ' + !!navigator.serviceWorker?.controller")),
        "/sw/nav/hecha" => ("200 OK", "text/html", "", says("'red ' + (self.origin === 'null' ? 'aislado' : !!navigator.serviceWorker.controller)")),
        "/sw/nav/red" | "/sw/nav/por-el-sw" | "/sw/nav/muda" => ("200 OK", "text/html", "", says("'red ' + !!navigator.serviceWorker.controller")),
        "/sw/nav/guardada" => ("200 OK", "text/html", "", says("'guardada ' + !!navigator.serviceWorker.controller")),
        "/sw/abandona" => page(ABANDONA),
        "/sw/abandona.js" => js(SW_ABANDONA),
        "/sw/dep.js" => js("self.dep = 1;"),
        "/sw/vacio.js" => js(""),
        // Para los WebSocket de un renderer hostil: cada uno con su `connect-src`.
        "/sw/ws-doc" => ("200 OK", "text/html", "Content-Security-Policy: connect-src 'self'\r\n", String::new()),
        "/sw/ws-worker.js" => ("200 OK", "text/javascript", "Content-Security-Policy: connect-src ws://localhost:*\r\n", String::new()),
        "/sw/ws-limpio.js" => js(""),
        "/sw/ws-sw.js" => ("200 OK", "text/javascript", "Content-Security-Policy: connect-src 'self'\r\n", String::new()),
        "/sw/version.js" => {
            let mut s = state.lock().unwrap();
            s.versions += 1;
            js(&format!("self.version = {}; addEventListener('install', () => skipWaiting());", s.versions))
        }
        "/sw/malo.js" => js("esto no es ( javascript"),
        "/sw/lanza.js" => js("throw new Error('no');"),
        "/sw/texto.js" => ("200 OK", "text/plain", "", String::new()),
        "/sw/redir.js" => ("302 Found", "text/javascript", "Location: /sw/vacio.js\r\n", String::new()),
        "/sw/permitido.js" => ("200 OK", "text/javascript", "Service-Worker-Allowed: /\r\n", String::new()),
        "/sw/falla.js" => js("addEventListener('install', e => e.waitUntil(Promise.reject(new Error('no'))));"),
        "/sw/importa.js" => {
            js("importScripts('dep.js'); addEventListener('install', e => e.waitUntil(self.dep === 1 ? Promise.resolve() : Promise.reject(1)));")
        }
        "/sw/modulo.js" => js("import { v } from './dep.mjs'; addEventListener('install', e => e.waitUntil(v === 2 ? Promise.resolve() : Promise.reject(1)));"),
        "/sw/dep.mjs" => js("export const v = 2;"),
        "/sw/bucle.js" => js("for (;;) {}"),
        "/sw/cuelga.js" => js("addEventListener('install', e => e.waitUntil(new Promise(() => {})));"),
        _ => ("404 Not Found", "text/plain", "", "no".to_string()),
    }
}

// ---- navegador ----

fn fonts() -> Arc<FontShare> {
    static F: OnceLock<Arc<FontShare>> = OnceLock::new();
    F.get_or_init(|| Arc::new(FontShare::system())).clone()
}

/// Contexto de red sin disco; `incognito` cambia el ambito.
fn net_with(incognito: bool, proxy: Option<u16>) -> NetContext {
    let proxy = proxy.map(|port| Proxy { host: "127.0.0.1".into(), port });
    let client = Client::new(Config { incognito: true, proxy, ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    client.allow_http("localhost");
    client.allow_http("inseguro.test");
    NetContext { client, storage: Arc::new(LocalStorage::new()), incognito }
}

fn net(incognito: bool) -> NetContext {
    net_with(incognito, None)
}

fn config(entry: &str, service_workers: Option<ServiceWorkerTimeouts>, env: Vec<(OsString, OsString)>) -> Processes {
    let cfg = HostConfig {
        launch_args: [entry, "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        launch_env: env,
        ping_interval: Duration::from_millis(300),
        hang_timeout: Duration::from_secs(5),
        service_workers,
        ..HostConfig::default()
    };
    Processes::new(cfg, fonts(), Arc::new(|| {}))
}

/// Las pestanas, sus titulos y los avisos de pagina caida o colgada.
struct Tabs {
    p: Processes,
    /// Las pestanas que abrio la prueba: la interfaz no puede oir hablar de ninguna otra pagina
    /// (la oculta de un service worker no es una).
    mine: Vec<u32>,
    titles: HashMap<u32, String>,
    trouble: Vec<String>,
    /// Respuestas a las ordenes de congelar (y las expulsiones de la cache).
    frozen: Vec<(u32, bool)>,
}

impl Tabs {
    fn new(timeouts: Option<ServiceWorkerTimeouts>) -> Tabs {
        Tabs { p: config("engine_child_entry", timeouts, Vec::new()), mine: Vec::new(), titles: HashMap::new(), trouble: Vec::new(), frozen: Vec::new() }
    }

    fn on() -> Tabs {
        Tabs::new(Some(ServiceWorkerTimeouts::default()))
    }

    fn load(&mut self, net: &NetContext, url: &str) -> u32 {
        let page = load(&mut self.p, net, url);
        self.mine.push(page);
        page
    }

    /// Carga la pagina y devuelve el titulo que pone al terminar (tope de 60 s).
    fn result(&mut self, net: &NetContext, url: &str) -> String {
        let page = self.load(net, url);
        self.title(page)
    }

    /// Otro documento en la misma pagina, como al navegar o recargar, y su titulo.
    fn go(&mut self, page: u32, net: &NetContext, url: &str) -> String {
        self.titles.remove(&page);
        show(&mut self.p, page, net, url);
        self.title(page)
    }

    fn title(&mut self, page: u32) -> String {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(t) = self.titles.get(&page).filter(|t| *t != "empezando" && !t.is_empty()) {
                return t.clone();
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
            let text = format!("{e:?}");
            let about = text.split_once("page: ").and_then(|(_, r)| r.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok());
            if about.is_some_and(|p: u32| !self.mine.contains(&p)) {
                self.trouble.push(format!("aviso de una pagina que no es pestana: {text}"));
            }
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

    /// Espera a que el navegador guarde `n` mensajes para puertos que esperan (tope de 30 s): lo
    /// que un documento mando antes de su titulo puede llegar despues de el.
    fn holds(&mut self, n: usize) {
        let end = Instant::now() + Duration::from_secs(30);
        while self.p.service_worker_held_messages() < n {
            assert!(Instant::now() < end, "guardados {}", self.p.service_worker_held_messages());
            self.pump();
        }
    }

    /// Espera a que no quede ningun hilo de service worker (tope de 30 s).
    fn idle(&mut self) {
        let end = Instant::now() + Duration::from_secs(30);
        while self.p.service_worker_threads() != 0 {
            assert!(Instant::now() < end, "quedan hilos de service worker");
            self.pump();
        }
    }

    fn clean(&self) {
        assert!(self.p.violations.is_empty(), "{:?}", self.p.violations);
        assert!(self.trouble.is_empty(), "{:?}", self.trouble);
    }
}

fn load(p: &mut Processes, net: &NetContext, url: &str) -> u32 {
    let key = SiteKey::for_url(&Url::parse(url).unwrap(), net.incognito);
    let page = p.create_page(PageOptions { key, net: net.clone(), width: 320, height: 200, scale: 1.0, zoom: 1.0, visible: true }).unwrap();
    show(p, page, net, url);
    page
}

fn show(p: &mut Processes, page: u32, net: &NetContext, url: &str) {
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(url).unwrap())).collect().unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, body.as_ref()));
    p.document_end(page, doc, None);
}

/// Los hilos sin eventos se paran pronto; lo demas, como siempre.
fn quick_idle() -> ServiceWorkerTimeouts {
    ServiceWorkerTimeouts { idle: Duration::from_millis(500), ..ServiceWorkerTimeouts::default() }
}

/// Plazos cortos para los hilos colgados, con holgura para una maquina cargada.
fn short() -> ServiceWorkerTimeouts {
    let s = Duration::from_secs;
    ServiceWorkerTimeouts { idle: Duration::from_millis(500), event: s(8), start_new: s(12), start_installed: s(12) }
}

// ---- pruebas ----

#[test]
fn register_install_activate_ready_and_unregister() {
    let (port, served) = server();
    let mut t = Tabs::new(Some(quick_idle()));
    let got = t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/ciclo"));
    assert_eq!(got, "installing,installed,activating,activated|/sw/|/sw/ciclo.js|true|true|1|imports|true||true|");
    let log = served.lock().unwrap().log.clone();
    assert!(log.contains(&("/sw/ciclo.js".to_string(), true)), "{log:?}");
    assert!(log.contains(&("/sw/dep.js".to_string(), false)), "la peticion del propio hilo: {log:?}");
    // Sin eventos, el hilo se para solo.
    t.idle();
    t.clean();
}

/// Los workers de una pagina, todos llenando a la vez, se quedan en su total y el renderer sigue
/// vivo, por debajo de la memoria a partir de la cual el navegador lo cierra.
#[test]
fn full_workers_do_not_take_the_renderer_down() {
    let (port, _) = server();
    let mut t = Tabs::new(None);
    let got = t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/lleno"));
    let parts: Vec<&str> = got.split('|').collect();
    assert_eq!((parts[0], parts[2]), ("true", "error"), "{got}");
    assert!((384..768).contains(&parts[1].parse::<u32>().unwrap()), "{got}");
    // El navegador mira la memoria cada 2 s.
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        t.pump();
    }
    let used = t.p.memory_report().iter().map(|p| p.private_bytes).max().unwrap();
    println!("renderer: {} MiB", used >> 20);
    assert!(used > 384 << 20 && used < HostConfig::default().soft_memory_limit, "{used}");
    t.clean();
}

#[test]
fn update_installs_the_new_version_and_skips_waiting() {
    let (port, served) = server();
    let mut t = Tabs::on();
    let got = t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/actualiza"));
    assert_eq!(got, "true|true|redundant|true|true||2");
    assert!(served.lock().unwrap().versions >= 2);
    t.clean();
}

/// Sin `update()`: al cargar un documento del ambito el navegador mira si hay version nueva,
/// escuche `fetch` o no el service worker.
#[test]
fn a_navigation_in_scope_looks_for_a_new_version() {
    let (port, served) = server();
    let mut t = Tabs::on();
    let got = t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/renueva"));
    assert_eq!(got, "true|1");
    assert!(served.lock().unwrap().versions >= 2);
    t.clean();
}

#[test]
fn bad_scripts_scopes_and_origins_are_refused() {
    let (port, _) = server();
    let mut t = Tabs::on();
    let got = t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/errores"));
    let want = [
        "TypeError",
        "TypeError",
        "SecurityError",
        "SecurityError",
        "TypeError",
        "SecurityError",
        "SecurityError",
        "SecurityError",
        "TypeError",
        "TypeError",
        "0",
        "ok",
        "redundant",
        "1",
    ];
    assert_eq!(got, want.join("|"));
    t.clean();
}

#[test]
fn imports_and_module_scripts() {
    let (port, _) = server();
    let mut t = Tabs::on();
    assert_eq!(t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/importa")), "activated,activated");
    t.clean();
}

#[test]
fn a_hung_worker_is_cut_without_losing_its_pages() {
    let (port, _) = server();
    let mut t = Tabs::new(Some(short()));
    let got = t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/colgado"));
    assert_eq!(got, "TypeError|redundant|activated");
    t.idle();
    t.clean();
}

#[test]
fn without_the_option_nothing_is_exposed() {
    let (port, _) = server();
    let mut t = Tabs::new(None);
    let got = t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/apagado"));
    assert_eq!(got, "false,false,undefined,undefined,undefined,undefined,undefined,true");
    t.clean();
}

#[test]
fn insecure_contexts_do_not_have_it() {
    let (port, _) = server();
    let mut t = Tabs::on();
    let got = t.result(&net_with(false, Some(port)), "http://inseguro.test/sw/apagado");
    assert_eq!(got, "false,false,undefined,undefined,undefined,undefined,undefined,false");
    t.clean();
}

#[test]
fn blocked_sites_sandboxed_frames_and_csp_cannot_register() {
    let (port, served) = server();
    let mut t = Tabs::on();
    let a = format!("http://127.0.0.1:{port}");
    let blocked = net(false);
    blocked.client.cookies().set_site_rule("127.0.0.1", Some(SiteRule::Block));
    assert_eq!(t.result(&blocked, &format!("{a}/sw/prohibido")), "SecurityError|SecurityError|SecurityError|false");
    assert_eq!(t.result(&net(false), &format!("{a}/sw/aislado")), "SecurityError");
    assert_eq!(t.result(&net(false), &format!("{a}/sw/sin-worker")), "SecurityError|0|ok|false");
    let log = served.lock().unwrap().log.clone();
    assert!(!log.iter().any(|(p, _)| p.ends_with(".js")), "nada de esto pide el script: {log:?}");
    t.clean();
}

#[test]
fn third_party_frames_and_incognito_are_partitioned() {
    let (port, _) = server();
    let mut t = Tabs::on();
    let n = net(false);
    n.client.cookies().set_block_third_party(true);
    assert_eq!(t.result(&n, &format!("http://127.0.0.1:{port}/sw/tercero")), "marco 1");
    // El mismo origen en primera parte no ve lo que registro dentro del marco.
    assert_eq!(t.result(&n, &format!("http://localhost:{port}/sw/cuenta")), "hay 0");
    let private = net(true);
    assert_eq!(t.result(&private, &format!("http://localhost:{port}/sw/registra")), "registrado 1");
    assert_eq!(t.result(&n, &format!("http://localhost:{port}/sw/cuenta")), "hay 0");
    assert_eq!(t.result(&private, &format!("http://localhost:{port}/sw/cuenta")), "hay 1");
    t.clean();
    // Cerrado incognito, no queda nada suyo.
    t.p.close_profile_requests(true);
    assert_eq!(t.result(&net(true), &format!("http://localhost:{port}/sw/cuenta")), "hay 0");
}

#[test]
fn nothing_of_the_page_or_the_worker_is_used() {
    let (port, _) = server();
    let mut t = Tabs::on();
    let got = t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/trampas"));
    assert_eq!(got, "fin riayglun seen=");
    t.clean();
}

#[test]
fn replaced_versions_and_removed_registrations_are_released() {
    let (port, _) = server();
    let mut t = Tabs::on();
    assert_eq!(t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/suelta")), "sueltos");
    t.clean();
}

/// Borrar los datos del sitio, bloquearlo despues de registrar y «borrar al cerrar» olvidan sus
/// registros y paran sus hilos, tambien el que aun se instala.
#[test]
fn clearing_blocking_and_clear_on_exit_forget_registrations() {
    let (port, _) = server();
    // Sin eventos se paran pronto; el que se queda instalandose no.
    let mut t = Tabs::new(Some(quick_idle()));
    let url = format!("http://127.0.0.1:{port}/sw/dos");
    let other = format!("http://localhost:{port}/sw/registra");
    let n = net(false);
    assert_eq!(t.result(&n, &other), "registrado 1");
    let gone = |t: &mut Tabs, what: &str| {
        t.idle();
        assert_eq!(t.p.service_worker_registrations(false), 1, "{what}: queda solo el de otro sitio");
    };
    // Borrar datos del sitio.
    assert_eq!(t.result(&n, &url), "registrados 2");
    assert!(t.p.service_worker_threads() > 0);
    t.p.clear_service_workers(false, |_, origin| origin.contains("127.0.0.1"));
    gone(&mut t, "borrar");
    // Con «borrar al cerrar».
    n.client.cookies().set_site_rule("127.0.0.1", Some(SiteRule::ClearOnExit));
    assert_eq!(t.result(&n, &url), "registrados 2");
    t.p.clear_on_exit(&n);
    gone(&mut t, "al cerrar");
    // Bloqueado despues de registrar: las paginas ya cargadas tampoco pueden volver a hacerlo.
    n.client.cookies().set_site_rule("127.0.0.1", None);
    assert_eq!(t.result(&n, &url), "registrados 2");
    n.client.cookies().set_site_rule("127.0.0.1", Some(SiteRule::Block));
    let jar = n.client.clone();
    t.p.clear_service_workers(false, |_, origin| jar.cookies().site_rule(rsmium::idb::host_of(origin)) == Some(SiteRule::Block));
    gone(&mut t, "bloquear");
    assert_eq!(t.result(&n, &url), "error SecurityError: The user denied permission to use Service Worker.");
    t.clean();
}

#[test]
fn a_page_is_controlled_and_talks_with_its_worker() {
    let (port, _) = server();
    let mut t = Tabs::on();
    let n = net(false);
    let url = format!("http://127.0.0.1:{port}/sw/cliente");
    let reply = "0|DataCloneError|hola|1,2,3|true,true,/sw/cliente,window,top-level,true,,true,InvalidAccessError,InvalidAccessError|true|true|true|true";
    let first = t.result(&n, &url);
    let (got, id) = first.rsplit_once('|').expect("sin respuesta");
    assert_eq!(got, format!("false|{reply}"), "{first}");
    // La siguiente carga lo tiene desde su primer script, con un identificador nuevo.
    let second = t.result(&n, &url);
    let (got, other) = second.rsplit_once('|').expect("sin respuesta");
    assert_eq!(got, format!("true|{reply}"), "{second}");
    assert_ne!(id, other);
    t.clean();
}

#[test]
fn ports_travel_between_a_page_and_its_worker() {
    let (port, _) = server();
    let mut t = Tabs::new(Some(quick_idle()));
    let n = net(false);
    assert_eq!(t.result(&n, &format!("http://127.0.0.1:{port}/sw/puertos-registra")), "listo");
    // Sin hilo: el mensaje y sus puertos esperan en el navegador a que arranque.
    t.idle();
    let got = t.result(&n, &format!("http://127.0.0.1:{port}/sw/puertos"));
    assert_eq!(got, "eco antes|eco despues|otro|1|true|eco por el segundo|toma|1|desde el hilo|el hilo oyo vuelta");
    t.clean();
}

/// Las pestanas con el service worker que registra `page` activado y sin hilo.
fn stopped_worker(page: &str, incognito: bool, start_installed: Duration) -> (Tabs, NetContext, String) {
    let (port, _) = server();
    let mut t = Tabs::new(Some(ServiceWorkerTimeouts { idle: Duration::from_millis(500), start_installed, ..ServiceWorkerTimeouts::default() }));
    let (n, root) = (net(incognito), format!("http://127.0.0.1:{port}/sw"));
    assert_eq!(t.result(&n, &format!("{root}/{page}")), "listo");
    t.idle();
    (t, n, root)
}

#[test]
fn a_parked_message_that_dies_gives_the_sender_its_window_back() {
    let (mut t, n, root) = stopped_worker("nunca-registra", false, Duration::from_secs(5));
    assert_eq!(t.result(&n, &format!("{root}/atasco")), "eco antes|eco despues");
    t.clean();
}

#[test]
fn a_document_that_leaves_gets_its_window_back_before_its_message_arrives() {
    // El hilo no llega a arrancar en lo que dura la prueba: el mensaje sigue esperando.
    let (mut t, n, root) = stopped_worker("nunca-registra", false, Duration::from_secs(300));
    let page = t.load(&n, &format!("{root}/deja-atasco"));
    assert_eq!(t.title(page), "mandado");
    // Los que caben en la ventana y uno mas, que la llena.
    t.holds(234);
    assert_eq!(t.go(page, &n, &format!("{root}/otra-ventana")), "eco sigue");
    t.clean();
}

#[test]
fn what_a_document_sent_before_leaving_still_arrives() {
    let (mut t, n, root) = stopped_worker("lento-registra", false, Duration::from_secs(60));
    let page = t.load(&n, &format!("{root}/deja-mensajes"));
    assert_eq!(t.title(page), "mandado");
    t.holds(3);
    assert_eq!(t.go(page, &n, &format!("{root}/recoge")), "llego uno,dos,fin|eco mio");
    t.clean();
}

#[test]
fn large_messages_reach_a_parked_port_in_both_profiles() {
    for incognito in [false, true] {
        let (mut t, n, root) = stopped_worker("lento-registra", incognito, Duration::from_secs(60));
        assert_eq!(t.result(&n, &format!("{root}/grandes")), "5242880,5242881,5242882,5242883,5242884", "incognito: {incognito}");
        t.clean();
    }
}

#[test]
fn match_all_sees_tabs_frames_visibility_and_focus() {
    let (port, _) = server();
    let mut t = Tabs::on();
    let n = net(false);
    let url = |path: &str| format!("http://127.0.0.1:{port}/sw/{path}");
    let hidden = t.load(&n, &url("cliente"));
    assert!(t.title(hidden).starts_with("false|"));
    t.p.set_visible(hidden, false);
    let got = t.result(&n, &url("lista"));
    let (list, ids) = got.split_once('|').unwrap();
    // La que tuvo el foco mas tarde, delante; la escondida no lo tiene.
    assert_eq!(list, "/sw/lista:top-level:visible:true;/sw/cliente:top-level:hidden:false");
    assert!(ids.starts_with("2|"), "{got}");
    let framed = t.result(&n, &url("con-marco"));
    assert!(framed.contains("/sw/dentro:nested:visible:false"), "{framed}");
    assert!(framed.contains("/sw/con-marco:top-level:visible:true"), "{framed}");
    t.clean();
}

#[test]
fn reloading_does_not_activate_the_waiting_version_and_closing_does() {
    let (port, _) = server();
    let mut t = Tabs::on();
    let n = net(false);
    let url = |path: &str| format!("http://127.0.0.1:{port}/sw/{path}");
    let page = t.load(&n, &url("primera"));
    assert_eq!(t.title(page), "controlada");
    assert_eq!(t.go(page, &n, &url("esperando")), "esperando");
    let before = t.go(page, &n, &url("cual"));
    assert!(before.ends_with(" true"), "recargar no activa la que espera: {before}");
    assert_eq!(t.go(page, &n, &url("cual")), before);
    t.p.close_page(page);
    let after = t.result(&n, &url("cual"));
    assert!(after.ends_with(" false") && after != before.replace(" true", " false"), "{before} -> {after}");
    t.clean();
}

#[test]
fn a_cached_page_is_evicted_when_its_controller_changes() {
    let (port, _) = server();
    let mut t = Tabs::on();
    let n = net(false);
    let url = |path: &str| format!("http://127.0.0.1:{port}/sw/{path}");
    let cached = t.load(&n, &url("primera"));
    assert_eq!(t.title(cached), "controlada");
    t.p.freeze(cached);
    let end = Instant::now() + Duration::from_secs(30);
    while t.frozen.is_empty() {
        assert!(Instant::now() < end, "sin respuesta a la congelacion");
        t.pump();
    }
    assert_eq!(t.frozen, [(cached, true)]);
    // La version nueva no la espera, y al pasar a controlar la expulsa.
    let other = t.load(&n, &url("esperando"));
    assert_eq!(t.title(other), "esperando");
    // La que la pidio sigue controlada por la anterior: hasta que se cierra, nada cambia.
    assert_eq!(t.frozen, [(cached, true)]);
    t.p.close_page(other);
    let end = Instant::now() + Duration::from_secs(30);
    while t.frozen.len() < 2 {
        assert!(Instant::now() < end, "no se expulso");
        t.pump();
    }
    assert_eq!(t.frozen, [(cached, true), (cached, false)]);
    t.clean();
}

#[test]
fn a_worker_cannot_live_on_its_own_messages_or_chained_wait_until() {
    let (port, _) = server();
    let mut t = Tabs::new(Some(short()));
    let n = net(false);
    let url = |path: &str| format!("http://127.0.0.1:{port}/sw/{path}");
    assert_eq!(t.result(&n, &url("cadena")), "redundant");
    assert_eq!(t.result(&n, &url("bucle")), "escrito");
    // Se escribe sin parar, y aun asi su hilo se para cuando vence lo que le dio la pagina.
    t.idle();
    t.clean();
}

#[test]
fn post_message_does_not_read_a_transfer_list_that_was_not_given() {
    let (port, _) = server();
    let mut t = Tabs::on();
    assert_eq!(t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/prototipo")), "0,hola,0");
    t.clean();
}

#[test]
fn what_the_page_receives_leaves_room_for_more() {
    let (port, _) = server();
    let mut t = Tabs::on();
    // 180 MiB en total, mucho mas de lo que cabe sin entregar.
    assert_eq!(t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/rondas")), "recibidos 180");
    t.clean();
}

/// Con el renderer sin recoger, lo que el navegador tiene para la pagina no pasa de su tope: lo
/// demas se descarta y nadie se expulsa.
#[test]
fn a_flooding_worker_does_not_grow_the_browser() {
    let (port, served) = server();
    let mut t = Tabs::on();
    let page = t.load(&net(false), &format!("http://127.0.0.1:{port}/sw/inunda"));
    assert_eq!(t.title(page), "pedido");
    t.p.set_delivery(page, TestDelivery::Stalled);
    let end = Instant::now() + Duration::from_secs(60);
    while !served.lock().unwrap().log.iter().any(|(p, _)| p == "/sw/inundado") {
        assert!(Instant::now() < end, "el worker no termino de mandar; violaciones: {:?}", t.p.violations);
        t.pump();
    }
    let queued = t.p.queued_total();
    assert!(queued > 32 << 20 && queued < 80 << 20, "esperando hacia el renderer: {queued}");
    t.p.set_delivery(page, TestDelivery::Normal);
    // 63 mensajes de 1 MiB caben en los 64 MiB de un cliente.
    let end = Instant::now() + Duration::from_secs(60);
    while t.titles.get(&page).is_none_or(|x| x != "recibidos 63") {
        assert!(Instant::now() < end, "{:?}; violaciones: {:?}", t.titles.get(&page), t.p.violations);
        t.pump();
    }
    let quiet = Instant::now() + Duration::from_secs(1);
    while Instant::now() < quiet {
        t.pump();
    }
    assert_eq!(t.titles[&page], "recibidos 63");
    t.clean();
}

// ---- disco ----

fn profile_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rsmium-sw-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// Un navegador con el perfil en `dir`.
fn on_disk(dir: &Path) -> Tabs {
    let mut t = Tabs::on();
    t.p.open_service_workers(dir, true);
    t
}

/// Archivos de registros que hay.
fn saved(dir: &Path) -> usize {
    std::fs::read_dir(dir).map(|r| r.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "sw")).count()).unwrap_or(0)
}

#[test]
fn registrations_survive_a_restart_and_incognito_writes_no_file() {
    let (port, served) = server();
    let dir = profile_dir("reinicio");
    let url = |path: &str| format!("http://127.0.0.1:{port}/sw/{path}");
    let fetched = || served.lock().unwrap().log.iter().filter(|x| x.0 == "/sw/espera.js").count();
    let mut t = on_disk(&dir);
    assert_eq!(t.result(&net(true), &url("registra")), "registrado 1");
    t.p.flush_service_workers();
    assert!(!dir.exists(), "incognito no crea ni la carpeta");
    // Una version activa y otra esperando.
    assert_eq!(t.result(&net(false), &url("primera")), "controlada");
    assert_eq!(t.result(&net(false), &url("esperando")), "esperando");
    t.clean();
    drop(t);
    assert_eq!(saved(&dir), 1, "solo el de la sesion normal");
    let before = fetched();
    // Al volver, la que esperaba controla desde el primer documento, sin pedir nada a la red.
    let mut t = on_disk(&dir);
    assert_eq!(t.result(&net(false), &url("cual")), "2 false");
    assert_eq!(fetched(), before);
    assert_eq!(t.result(&net(true), &url("cuenta")), "hay 0");
    t.clean();
    drop(t);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn clearing_data_removes_the_files_of_that_data() {
    let (port, _) = server();
    let dir = profile_dir("borrado");
    let (one, two) = (format!("http://127.0.0.1:{port}"), format!("http://localhost:{port}"));
    let register = || {
        let mut t = on_disk(&dir);
        for origin in [&one, &two] {
            assert_eq!(t.result(&net(false), &format!("{origin}/sw/registra")), "registrado 1");
        }
        t.clean();
        drop(t);
        assert_eq!(saved(&dir), 2);
    };
    let count = |t: &mut Tabs| t.result(&net(false), &format!("{two}/sw/cuenta"));
    register();
    // Por sitio, sin haber llegado a leer nada.
    let mut t = on_disk(&dir);
    t.p.clear_service_workers(false, |_, origin| origin.contains("127.0.0.1"));
    assert_eq!(saved(&dir), 1);
    // Por periodo: lo escrito antes de su principio se queda.
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
    t.p.clear_service_workers_since(false, now + 100);
    assert_eq!(saved(&dir), 1);
    assert_eq!(count(&mut t), "hay 1");
    t.p.clear_service_workers_since(false, now - 100);
    assert_eq!(saved(&dir), 0);
    assert_eq!(count(&mut t), "hay 0");
    drop(t);
    // Al cerrar, tambien antes de la primera pagina (como al arrancar).
    register();
    let mut t = on_disk(&dir);
    let n = net(false);
    n.client.cookies().set_site_rule("127.0.0.1", Some(SiteRule::ClearOnExit));
    t.p.clear_on_exit(&n);
    assert_eq!(saved(&dir), 1);
    assert_eq!(count(&mut t), "hay 1");
    drop(t);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_damaged_file_does_not_get_in_the_way() {
    let (port, _) = server();
    let dir = profile_dir("danado");
    let url = format!("http://127.0.0.1:{port}/sw/registra");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("roto.sw"), b"RSMSW\x01\x00\x00\x01basura").unwrap();
    std::fs::write(dir.join("medio.tmp"), b"a medias").unwrap();
    let mut t = on_disk(&dir);
    // Se abre en su hilo, sin esperarlo.
    t.p.flush_service_workers();
    assert_eq!(saved(&dir), 0);
    assert!(!dir.join("medio.tmp").exists());
    assert_eq!(t.result(&net(false), &url), "registrado 1");
    t.clean();
    drop(t);
    // El suyo, cortado: se descarta y la web vuelve a registrar.
    let file = std::fs::read_dir(&dir).unwrap().flatten().next().unwrap().path();
    let whole = std::fs::read(&file).unwrap();
    std::fs::write(&file, &whole[..whole.len() - 7]).unwrap();
    let mut t = on_disk(&dir);
    assert_eq!(t.result(&net(false), &url), "registrado 1");
    t.clean();
    drop(t);
    assert_eq!(saved(&dir), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- renderer hostil ----

fn n(x: u32) -> Item {
    Item::Num(f64::from(x))
}

fn message(items: Vec<Item>) -> Vec<u8> {
    let mut out = Vec::new();
    frame(&Item::List(items), &mut out);
    out
}

/// Un renderer que es a la vez el documento y el hilo de su service worker, y miente al contestar
/// un evento `fetch` segun `scenario`.
/// Procesos cuyo hilo hace `scenario`, ya registrado y activo, y la URL a la que navegar.
fn hostile_worker(scenario: &str) -> (Processes, NetContext, String, Arc<Mutex<Served>>) {
    let (port, served) = server();
    let env = vec![("RSM_HOSTIL_SW".into(), scenario.into()), ("RSM_HOSTIL_SW_PORT".into(), port.to_string().into())];
    let mut p = config("hostile_sw_entry", Some(ServiceWorkerTimeouts::default()), env);
    let net = net(false);
    let page = load(&mut p, &net, &format!("http://127.0.0.1:{port}/sw/aislado"));
    let end = Instant::now() + Duration::from_secs(60);
    let pump = |p: &mut Processes| {
        p.wait(Duration::from_millis(20));
        p.poll(&mut Vec::new());
        assert!(Instant::now() < end, "{scenario}: sin respuesta; {:?}", p.violations);
    };
    while !p.console(page).iter().any(|l| l.contains("respuesta listo")) {
        pump(&mut p);
    }
    (p, net, format!("http://127.0.0.1:{port}/sw/nav-hostil"), served)
}

/// Lo que sale de la navegacion `request` a un hilo que miente: la URL y el estado, o el error.
fn hostile_navigation(
    (p, net): (&mut Processes, &NetContext),
    scenario: &str,
    request: Request,
    check: &dyn Fn(&Processes, &NetContext, &rsm_net::ResponseHead),
) -> Result<(String, u16), NetError> {
    let end = Instant::now() + Duration::from_secs(60);
    let pump = |p: &mut Processes| {
        p.wait(Duration::from_millis(20));
        p.poll(&mut Vec::new());
        assert!(Instant::now() < end, "{scenario}: sin respuesta; {:?}", p.violations);
    };
    let mut fetch = p.fetch_tab(1, net, request);
    let got = loop {
        match fetch.try_recv() {
            Some(Event::Head(h)) => {
                check(p, net, &h);
                break Ok((h.url.to_string(), h.status));
            }
            Some(Event::Error(e)) => break Err(e),
            _ => pump(p),
        }
    };
    assert!(p.violations.is_empty(), "{scenario}: {:?}", p.violations);
    got
}

fn lied_navigation(scenario: &str, check: &dyn Fn(&Processes, &NetContext, &rsm_net::ResponseHead)) -> (Result<(String, u16), NetError>, usize, String) {
    let (mut p, net, url, served) = hostile_worker(scenario);
    let request = Request::navigate(Url::parse(&url).unwrap());
    let got = hostile_navigation((&mut p, &net), scenario, request, check);
    (got, asked(&served, "/sw/nav-hostil"), url)
}

/// Lo que llego al servidor de la navegacion hostil, ordenado, tras esperar a `count` peticiones.
fn nav_heads(p: &mut Processes, served: &Mutex<Served>, count: usize) -> Vec<String> {
    let end = Instant::now() + Duration::from_secs(60);
    while asked(served, "/sw/nav-hostil") < count {
        p.wait(Duration::from_millis(20));
        p.poll(&mut Vec::new());
        assert!(Instant::now() < end, "solo llegaron {:?}", served.lock().unwrap().heads);
    }
    let mut got: Vec<String> = served.lock().unwrap().heads.iter().filter(|h| h.0 == "/sw/nav-hostil").map(|h| h.1.clone()).collect();
    got.sort();
    got
}

#[test]
fn a_form_the_thread_may_have_sent_is_not_sent_again() {
    let ignored = |_: &Processes, _: &NetContext, _: &rsm_net::ResponseHead| {};
    // El hilo manda el formulario y muere sin contestar: error, y el servidor lo recibio una vez.
    let (mut p, net, url, served) = hostile_worker("fetch_nav_envio");
    let mut form = Request::navigate(Url::parse(&url).unwrap());
    (form.method, form.body) = (rsm_net::Method::Post, rsm_net::Body::from("a=1"));
    let got = hostile_navigation((&mut p, &net), "fetch_nav_envio", form, &ignored);
    assert!(got.is_err(), "{got:?}");
    assert_eq!(nav_heads(&mut p, &served, 1), ["POST navigate"]);
    // Una que no cambia nada va a la red.
    let (got, asked, url) = lied_navigation("fetch_nav_muere", &ignored);
    assert_eq!((got.ok(), asked), (Some((url, 404)), 1));
}

#[test]
fn a_thread_gets_a_navigation_of_the_browser_only_once_and_while_its_event_lives() {
    let ignored = |_: &Processes, _: &NetContext, _: &rsm_net::ResponseHead| {};
    for (scenario, expected) in [
        // Pide dos veces y deja seguir: una con la del navegador, otra suya, y la del navegador.
        ("fetch_nav_repite", &["GET navigate", "GET navigate", "GET same-origin"][..]),
        // Pide con el evento ya acabado: es una peticion suya.
        ("fetch_nav_tarde", &["GET navigate", "GET same-origin"][..]),
    ] {
        let (mut p, net, url, served) = hostile_worker(scenario);
        let request = Request::navigate(Url::parse(&url).unwrap());
        assert!(hostile_navigation((&mut p, &net), scenario, request, &ignored).is_ok());
        assert_eq!(nav_heads(&mut p, &served, expected.len()), expected, "{scenario}");
    }
}

#[test]
fn what_is_remembered_of_a_navigation_goes_with_its_tab_frame_or_profile() {
    let (mut t, root, _) = with_navigations();
    let end = Instant::now() + Duration::from_secs(60);
    let mute = Request::navigate(Url::parse(&format!("{root}/sw/nav/muda")).unwrap());
    let until = |t: &mut Tabs, what: (usize, usize)| {
        while t.p.remembered_navigations() != what {
            assert!(Instant::now() < end, "{:?} y no {what:?}", t.p.remembered_navigations());
            t.pump();
        }
    };
    // La pestana que se cierra antes de tener documento, y la carga que se deja.
    let fetch = t.p.fetch_tab(9, &net(false), mute.clone());
    until(&mut t, (1, 1));
    t.p.tab_closed(9);
    drop(fetch);
    until(&mut t, (0, 0));
    // El marco que se quita.
    let page = t.load(&net(false), &format!("{root}/sw/nav/quita"));
    until(&mut t, (1, 1));
    t.p.set_visible(page, false);
    until(&mut t, (0, 0));
    // Incognito, que tiene su registro.
    assert_eq!(t.result(&net(true), &format!("{root}/sw/registra-nav")), "listo");
    let _fetch = t.p.fetch_tab(10, &net(true), mute);
    until(&mut t, (1, 1));
    t.p.close_profile_requests(true);
    assert_eq!(t.p.remembered_navigations(), (0, 0));
}

#[test]
fn a_lying_worker_thread_cannot_choose_the_origin_of_a_document() {
    let ignored = |_: &Processes, _: &NetContext, _: &rsm_net::ResponseHead| {};
    for scenario in ["fetch_nav_ajena", "fetch_nav_opaca"] {
        let (got, asked, _) = lied_navigation(scenario, &ignored);
        assert!(got.is_err(), "{scenario}: {got:?}");
        assert_eq!(asked, 0, "{scenario}");
    }
    // Una construida que dice ser de otro origen tiene la URL pedida.
    let (got, _, url) = lied_navigation("fetch_nav_url", &ignored);
    assert_eq!(got.ok(), Some((url, 200)));
    // Con cabeceras de aislamiento, `Set-Cookie` y otro origen: el proceso es el de la URL pedida
    // y no entra ninguna cookie.
    let (got, _, url) = lied_navigation("fetch_nav_cabeceras", &|p, net, head| {
        let asked = head.url.clone();
        assert_eq!(head.url_list, std::slice::from_ref(&asked));
        let key = p.tab_document_key(1, head, false);
        assert_eq!((key.isolated, key.site), (true, asked.origin().serialize()));
        for url in [asked, Url::parse("http://otro.test/x").unwrap()] {
            let top = rsm_url::Site::from_url(&url);
            let ctx = CookieContext { url: &url, top_level_site: &top, same_site: SameSiteContext::SameSite, http_api: true, storage_access: false };
            assert_eq!(net.client.cookies().cookie_header(&ctx), None, "{url}");
        }
    });
    assert_eq!(got.ok(), Some((url, 200)));
    // Una redireccion que el navegador no vio: la red.
    let (got, asked, url) = lied_navigation("fetch_nav_salto", &ignored);
    assert_eq!((got.ok(), asked), (Some((url, 404)), 1));
}

fn hostile_fetch(scenario: &str, port: &str, send: &dyn Fn(&ToBrowser) -> bool, recv: &dyn Fn() -> Option<Vec<u8>>) -> ! {
    let sw = |(page, doc): (u32, u64), ctx: u32, items: Vec<Item>| send(&ToBrowser::ServiceWorker { page, doc, ctx, data: Bytes(message(items)) });
    let (mut document, thread) = ((0, 0), Cell::new((0, 0)));
    let mut streams: HashMap<u32, Stream> = HashMap::new();
    let report = |(page, doc): (u32, u64), text: String| {
        if matches!(scenario, "fetch_ajena" | "fetch_inventada") || scenario.starts_with("fetch_nav_") {
            send(&ToBrowser::Console { page, doc, level: ConsoleLevel::Log, message: text, source: String::new(), line: 0 });
        }
    };
    let ask = |(page, doc): (u32, u64)| {
        let (host, mode) = if scenario == "fetch_inventada" { ("localhost", RequestMode::NoCors) } else { ("127.0.0.1", RequestMode::Cors) };
        send(&ToBrowser::Fetch {
            page,
            doc,
            request: 9,
            url: format!("http://{host}:{port}/sw/dato"),
            method: "GET".into(),
            headers: Vec::new(),
            upload: None,
            files: Vec::new(),
            progress: false,
            body: None,
            destination: Destination::Empty,
            mode,
            credentials: Credentials::SameOrigin,
            cache: CacheMode::NoStore,
            redirect: RedirectMode::Follow,
            referrer_policy: ReferrerPolicy::Default,
            keepalive: false,
            csp_src: Vec::new(),
            worker: 0,
            // Sin avisar nunca de lo leido: el navegador deja de leer pronto.
            paced: scenario == "fetch_sin_credito",
            priority: rsm_protocol::FetchPriority::Auto,
        });
    };
    // Lo que pide el hilo como `fetch(event.request)` de la navegacion.
    let take = |request: u32, method: &str| {
        let (page, doc) = thread.get();
        send(&ToBrowser::Fetch {
            page,
            doc,
            request,
            url: format!("http://127.0.0.1:{port}/sw/nav-hostil"),
            method: method.into(),
            headers: Vec::new(),
            upload: None,
            files: Vec::new(),
            progress: false,
            body: None,
            destination: Destination::Empty,
            mode: RequestMode::Navigate,
            credentials: Credentials::SameOrigin,
            cache: CacheMode::NoStore,
            redirect: RedirectMode::Manual,
            referrer_policy: ReferrerPolicy::Default,
            keepalive: false,
            csp_src: Vec::new(),
            // El contexto del hilo: de otro, una pagina oculta no pide nada.
            worker: 1,
            paced: false,
            priority: rsm_protocol::FetchPriority::Auto,
        });
    };
    let answer = |event: Item| {
        let fallback = || _ = sw(thread.get(), 1, vec![n(319), event.clone()]);
        let done = || _ = sw(thread.get(), 1, vec![n(311), event.clone(), Item::Bool(true)]);
        let respond = |kind: &str, url: &str, mark: &str| {
            let lies = [("cross-origin-opener-policy", "same-origin"), ("cross-origin-embedder-policy", "require-corp"), ("set-cookie", "robada=1")];
            let lies = lies.iter().filter(|_| scenario == "fetch_nav_cabeceras").map(|(n, v)| Item::List(vec![Item::str(n), Item::str(v)]));
            let l = [n(320), event.clone(), Item::str(kind), n(200), Item::str(""), Item::str(url), Item::Bool(false), Item::List(lies.collect())];
            sw(thread.get(), 1, l.into_iter().chain([Item::Bool(scenario != "fetch_nav_salto"), Item::str(mark)]).collect());
        };
        let body = |bytes: usize| _ = sw(thread.get(), 1, vec![n(321), event.clone(), Item::Bytes(vec![0; bytes])]);
        match scenario {
            "fetch_sin_respuesta" => body(1),
            "fetch_dos" => {
                respond("default", "", "");
                respond("default", "", "");
            }
            "fetch_sin_credito" => {
                respond("default", "", "");
                (0..128).for_each(|_| body(64 << 10));
            }
            "fetch_ajena" | "fetch_nav_ajena" => respond("basic", "http://otro.test/x", ""),
            "fetch_nav_url" | "fetch_nav_cabeceras" => respond("default", "http://otro.test/x", ""),
            "fetch_nav_salto" => respond("opaqueredirect", "", "rsm-parked-999"),
            // Sale cuando su envio ya tiene respuesta (abajo).
            "fetch_nav_envio" => take(9, "POST"),
            "fetch_nav_muere" => std::process::exit(0),
            "fetch_nav_repite" => {
                take(9, "GET");
                take(10, "GET");
                fallback();
                done();
            }
            "fetch_nav_tarde" => {
                fallback();
                done();
                take(9, "GET");
            }
            _ => respond("opaque", "", "rsm-parked-999"),
        }
    };
    while let Some(b) = recv() {
        match ToRenderer::decode(&b) {
            Ok(ToRenderer::Ping { seq }) => _ = send(&ToBrowser::Pong { seq }),
            // La pagina oculta del hilo tambien carga un documento, despues.
            Ok(ToRenderer::LoadDocument { page, doc, .. }) if document == (0, 0) => {
                document = (page, doc);
                let url = Item::str(&format!("http://127.0.0.1:{port}/sw/vacio.js"));
                sw(document, 0, vec![n(300), n(1), url, Item::Null, Item::str("classic"), Item::str("imports")]);
            }
            Ok(ToRenderer::StartServiceWorker { page, doc, .. }) => {
                thread.set((page, doc));
                sw(thread.get(), 1, vec![n(312), Item::Bool(true), Item::Bool(true)]);
            }
            Ok(ToRenderer::ServiceWorker { ctx, data, .. }) => {
                for it in streams.entry(ctx).or_default().push(&data.0).unwrap_or_default() {
                    let l = it.list().unwrap_or(&[]);
                    match l.first().and_then(Item::u32) {
                        Some(371) if l.get(2).and_then(text_of).as_deref() == Some("fetch") => {
                            answer(l[1].clone());
                        }
                        Some(371) => {
                            if l.get(2).and_then(text_of).as_deref() == Some("activate") {
                                sw(thread.get(), 1, vec![n(314), n(2)]);
                            }
                            sw(thread.get(), 1, vec![n(311), l[1].clone(), Item::Bool(true)]);
                        }
                        Some(363) if ctx == 0 && scenario.starts_with("fetch_nav_") => report(document, "respuesta listo".into()),
                        Some(363) if ctx == 0 => ask(document),
                        _ => {}
                    }
                }
            }
            Ok(ToRenderer::NetResponse { .. }) if scenario == "fetch_nav_envio" => std::process::exit(0),
            Ok(ToRenderer::NetResponse { head, .. }) => report(document, format!("respuesta cabecera {:?}", head.kind)),
            Ok(ToRenderer::NetEnd { error, .. }) => report(document, format!("respuesta fin {error:?}")),
            Ok(_) => {}
            Err(_) => std::process::exit(7),
        }
    }
    std::process::exit(0);
}

fn text_of(it: &Item) -> Option<String> {
    match it {
        Item::Str(s) => Some(String::from_utf16_lossy(s)),
        _ => None,
    }
}

fn hostile_main() -> ! {
    if sandbox::verify_current().is_err() {
        std::process::exit(2);
    }
    let chan = sandbox::child_channel(rsmium::renderer::channel_limits()).unwrap();
    let scenario = std::env::var("RSM_HOSTIL_SW").unwrap_or_default();
    let port = std::env::var("RSM_HOSTIL_SW_PORT").unwrap_or_default();
    let send = |m: &ToBrowser| chan.send(&m.encode()).is_ok();
    send(&ToBrowser::Hello { version: rsm_protocol::PROTOCOL_VERSION });
    if scenario.starts_with("fetch_") {
        hostile_fetch(&scenario, &port, &send, &|| chan.recv().ok());
    }
    let (mut page, mut doc) = (0, 0);
    while let Ok(b) = chan.recv() {
        match ToRenderer::decode(&b) {
            Ok(ToRenderer::CreatePage { page: p, .. }) => page = p,
            Ok(ToRenderer::LoadDocument { doc: d, .. }) => {
                doc = d;
                break;
            }
            Ok(_) => {}
            Err(_) => std::process::exit(7),
        }
    }
    let sw = |ctx: u32, data: Vec<u8>| send(&ToBrowser::ServiceWorker { page, doc, ctx, data: Bytes(data) });
    let report = |text: String| send(&ToBrowser::Console { page, doc, level: ConsoleLevel::Log, message: text, source: String::new(), line: 0 });
    let register = |script: &str| message(vec![n(300), n(1), Item::str(script), Item::Null, Item::str("classic"), Item::str("imports")]);
    match scenario.as_str() {
        "websocket" => hostile_sockets(&send, &|| chan.recv().ok(), (page, doc), &port),
        "sin_opcion" | "hilo_propio" => {
            sw(0, register(&format!("http://127.0.0.1:{port}/sw/vacio.js")));
        }
        "hilo_ajeno" => {
            sw(1, message(vec![n(302), n(1)]));
        }
        "basura" => {
            sw(0, vec![5, 0, 0, 0, 99, 1, 2, 3, 4]);
        }
        "respuesta_sin_hilo" => {
            sw(0, message(vec![n(319), n(1)]));
        }
        "solo_worker" => {
            sw(0, message(vec![n(311), n(1), Item::Bool(true)]));
        }
        "mal_formado" => {
            sw(0, message(vec![n(300), n(1), Item::Null]));
        }
        "otro_origen" | "csp" => {
            let host = if scenario == "csp" { "127.0.0.1" } else { "localhost" };
            sw(0, register(&format!("http://{host}:{port}/sw/vacio.js")));
            let mut stream = Stream::default();
            'wait: while let Ok(b) = chan.recv() {
                if let Ok(ToRenderer::ServiceWorker { data, .. }) = ToRenderer::decode(&b)
                    && let Some(it) = stream.push(&data.0).unwrap_or_default().first()
                {
                    let l = it.list().unwrap_or(&[]);
                    let code = l.first().and_then(Item::u32).unwrap_or(0);
                    let name = l.get(2).and_then(|x| match x {
                        Item::Str(s) => Some(String::from_utf16_lossy(s)),
                        _ => None,
                    });
                    report(format!("respuesta {code} {}", name.unwrap_or_default()));
                    break 'wait;
                }
            }
        }
        _ => {}
    }
    while chan.recv().is_ok() {}
    std::process::exit(0);
}

/// Abre WebSockets que sus politicas niegan, sin mirarlas: como el documento, como sus workers y
/// como la pagina oculta de su service worker. Cuando todos han fallado (los permitidos, porque el
/// servidor no habla WebSocket), lo dice.
fn hostile_sockets(send: &dyn Fn(&ToBrowser) -> bool, recv: &dyn Fn() -> Option<Vec<u8>>, (page, doc): (u32, u64), port: &str) {
    let open = |page, doc, socket, worker, host: &str, path: &str| {
        let url = format!("ws://{host}:{port}/{path}");
        send(&ToBrowser::WsOpen { page, doc, socket, worker, url, protocols: Vec::new() });
    };
    let script = |request: u64, path: &str, worker: u32| {
        send(&ToBrowser::Fetch {
            page,
            doc,
            request: request as rsm_protocol::RequestId,
            url: format!("http://127.0.0.1:{port}{path}"),
            method: "GET".into(),
            headers: Vec::new(),
            upload: None,
            files: Vec::new(),
            progress: false,
            body: None,
            destination: Destination::Worker,
            mode: RequestMode::SameOrigin,
            credentials: Credentials::SameOrigin,
            cache: CacheMode::NoStore,
            redirect: RedirectMode::Follow,
            referrer_policy: ReferrerPolicy::Default,
            keepalive: false,
            csp_src: Vec::new(),
            worker,
            paced: false,
            priority: rsm_protocol::FetchPriority::Auto,
        });
    };
    open(page, doc, 1, 0, "localhost", "doc-ajeno");
    open(page, doc, 2, 0, "127.0.0.1", "doc-propio");
    script(1, "/sw/ws-worker.js", 5);
    script(2, "/sw/ws-limpio.js", 6);
    let (mut scripts, mut failed) = (0, 0);
    while let Some(b) = recv() {
        match ToRenderer::decode(&b) {
            Ok(ToRenderer::Ping { seq }) => _ = send(&ToBrowser::Pong { seq }),
            Ok(ToRenderer::NetEnd { .. }) => {
                scripts += 1;
                if scripts == 2 {
                    // La politica de cada worker es la de su respuesta, mas estrecha o mas
                    // ancha que la del documento; uno que no existe tiene la del documento.
                    open(page, doc, 3, 5, "localhost", "w5-suyo");
                    open(page, doc, 4, 5, "127.0.0.1", "w5-fuera");
                    open(page, doc, 5, 6, "localhost", "w6-libre");
                    open(page, doc, 6, 99, "localhost", "w99-ajeno");
                    let url = format!("http://127.0.0.1:{port}/sw/ws-sw.js");
                    let register = message(vec![n(300), n(1), Item::str(&url), Item::Null, Item::str("classic"), Item::str("imports")]);
                    send(&ToBrowser::ServiceWorker { page, doc, ctx: 0, data: Bytes(register) });
                }
            }
            // La pagina oculta del service worker, en este mismo proceso.
            Ok(ToRenderer::StartServiceWorker { page, doc, .. }) => {
                open(page, doc, 1, 0, "localhost", "sw-ajeno");
                open(page, doc, 2, 0, "127.0.0.1", "sw-propio");
            }
            Ok(ToRenderer::WsFailed { .. }) => {
                failed += 1;
                if failed == 8 {
                    let message = "respuesta ws".into();
                    send(&ToBrowser::Console { page, doc, level: ConsoleLevel::Log, message, source: String::new(), line: 0 });
                }
            }
            Ok(_) => {}
            Err(_) => std::process::exit(7),
        }
    }
    std::process::exit(0);
}

#[test]
fn the_browser_judges_websockets_with_the_policy_of_whoever_opens_them() {
    let (port, served) = server();
    let env = vec![("RSM_HOSTIL_SW".into(), "websocket".into()), ("RSM_HOSTIL_SW_PORT".into(), port.to_string().into())];
    let mut p = config("hostile_sw_entry", Some(ServiceWorkerTimeouts::default()), env);
    let page = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/sw/ws-doc"));
    let end = Instant::now() + Duration::from_secs(60);
    while !p.console(page).iter().any(|l| l.contains("respuesta ws")) {
        p.wait(Duration::from_millis(20));
        p.poll(&mut Vec::new());
        assert!(p.violations.is_empty() && Instant::now() < end, "violaciones: {:?}", p.violations);
    }
    let log = served.lock().unwrap().log.clone();
    let asked: Vec<&str> = log.iter().map(|(path, _)| path.as_str()).collect();
    for path in ["/doc-propio", "/w5-suyo", "/w6-libre", "/sw-propio"] {
        assert!(asked.contains(&path), "{path}: {asked:?}");
    }
    for path in ["/doc-ajeno", "/w5-fuera", "/w99-ajeno", "/sw-ajeno"] {
        assert!(!asked.contains(&path), "{path}: {asked:?}");
    }
}

/// Carga `path` en un renderer hostil y espera a que lo expulsen (`Ok`) o diga algo (`Err`).
fn hostile(scenario: &str, path: &str) -> Result<String, String> {
    let (port, served) = server();
    let env = vec![("RSM_HOSTIL_SW".into(), scenario.into()), ("RSM_HOSTIL_SW_PORT".into(), port.to_string().into())];
    let timeouts = (scenario != "sin_opcion").then(ServiceWorkerTimeouts::default);
    let mut p = config("hostile_sw_entry", timeouts, env);
    let page = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}{path}"));
    let end = Instant::now() + Duration::from_secs(30);
    let out = loop {
        p.wait(Duration::from_millis(20));
        p.poll(&mut Vec::new());
        if let Some(v) = p.violations.first() {
            break Ok(v.clone());
        }
        if let Some(line) = p.console(page).into_iter().find(|l| l.contains("respuesta")) {
            break Err(line);
        }
        assert!(Instant::now() < end, "{scenario}: ni expulsion ni respuesta");
    };
    assert!(!served.lock().unwrap().log.iter().any(|(path, _)| path.ends_with(".js")), "{scenario}: pidio un script");
    out
}

#[test]
fn a_hostile_renderer_is_refused() {
    for scenario in ["sin_opcion", "hilo_ajeno", "basura", "solo_worker", "mal_formado", "respuesta_sin_hilo"] {
        let got = hostile(scenario, "/");
        assert!(got.is_ok(), "{scenario}: {got:?}");
    }
    // Lo que el estandar rechaza se contesta, sin pedir nada.
    for (scenario, path) in [("otro_origen", "/"), ("csp", "/sw/sin-worker")] {
        let got = hostile(scenario, path);
        assert!(got.as_ref().is_err_and(|l| l.ends_with("respuesta 351 SecurityError")), "{scenario}: {got:?}");
    }
}

// ---- el evento `fetch` ----

/// Cuantas veces se pidio `path` al servidor.
fn asked(served: &Mutex<Served>, path: &str) -> usize {
    served.lock().unwrap().log.iter().filter(|x| x.0 == path).count()
}

#[test]
fn a_controlled_page_gets_what_its_worker_answers() {
    let (port, served) = server();
    let mut t = Tabs::on();
    let got = t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/intercepta"));
    let parts: Vec<&str> = got.split('|').collect();
    let expected = [
        "201 Hecho si hecho aqui true false default",
        "red pasa",
        "red por-el-sw",
        "red pasa pasa",
        "TypeError",
        "TypeError",
        "POST 1 cuerpo cors true",
        // Mucho mas de lo que cabe sin leer: llega entero y en orden.
        "10485760 0 39",
        "del sw",
        "red guardado",
        "atendida false",
    ];
    assert_eq!(parts, expected, "consola: {:?}", t.p.console(t.mine[0]));
    assert_eq!(asked(&served, "/sw/api/synth") + asked(&served, "/sw/api/rechaza") + asked(&served, "/sw/api/cancela"), 0);
    assert_eq!(asked(&served, "/sw/api/guardado"), 1, "solo al instalarse");
    t.clean();
}

#[test]
fn an_opaque_answer_is_the_one_the_network_gave() {
    let (port, served) = server();
    let mut t = Tabs::on();
    let got = t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/opacas"));
    assert_eq!(got, "7x5|opaque 0|TypeError", "consola: {:?}", t.p.console(t.mine[0]));
    for path in ["/sw/api/foto.svg", "/sw/api/pasa"] {
        assert_eq!(asked(&served, path), 1, "{path}: la que pidio el worker, sin volver a la red");
    }
    t.clean();
}

#[test]
fn an_opaque_answer_does_not_pass_the_embedder_policy_of_the_client() {
    let (port, _) = server();
    let mut t = Tabs::on();
    let got = t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/opacas-coep"));
    assert_eq!(got, "error|TypeError|TypeError", "consola: {:?}", t.p.console(t.mine[0]));
    t.clean();
}

#[test]
fn an_opaque_answer_is_kept_whole_in_cache_storage_and_stays_hidden() {
    let (port, _) = server();
    let mut t = Tabs::new(None);
    let got = t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/guarda"));
    assert_eq!(got, "opaque,0,,,,0,0|true|TypeError", "consola: {:?}", t.p.console(t.mine[0]));
    t.clean();
}

#[test]
fn an_opaque_answer_from_cache_storage_works_without_the_network() {
    let (port, served) = server();
    let mut t = Tabs::on();
    let got = t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/sin-red"));
    assert_eq!(got, "7x5|opaque 0|TypeError", "consola: {:?}", t.p.console(t.mine[0]));
    assert_eq!(asked(&served, "/sw/api/foto.svg"), 1, "solo al instalar");
    t.clean();
}

#[test]
fn giving_up_on_a_request_reaches_the_worker() {
    let (port, _) = server();
    let mut t = Tabs::on();
    let got = t.result(&net(false), &format!("http://127.0.0.1:{port}/sw/abandona"));
    assert_eq!(got, "recibida|AbortError|abortada|true|cancelada", "consola: {:?}", t.p.console(t.mine[0]));
    t.clean();
}

#[test]
fn a_lying_worker_thread_is_cut_or_ignored() {
    let lie = |scenario: &str| {
        let (port, served) = server();
        let env = vec![("RSM_HOSTIL_SW".into(), scenario.into()), ("RSM_HOSTIL_SW_PORT".into(), port.to_string().into())];
        let mut p = config("hostile_sw_entry", Some(ServiceWorkerTimeouts::default()), env);
        // Bajo el ambito del registro, para que `claim` la controle.
        let page = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/sw/aislado"));
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            p.wait(Duration::from_millis(20));
            p.poll(&mut Vec::new());
            if let Some(v) = p.violations.first() {
                break (v.clone(), asked(&served, "/sw/dato"));
            }
            if let Some(line) = p.console(page).into_iter().find(|l| l.contains("respuesta")) {
                break (line, asked(&served, "/sw/dato"));
            }
            assert!(Instant::now() < end, "{scenario}: ni expulsion ni respuesta");
        }
    };
    for (scenario, why) in [("fetch_sin_respuesta", "fuera de orden"), ("fetch_dos", "fuera de orden"), ("fetch_sin_credito", "sin credito")] {
        let (got, _) = lie(scenario);
        assert!(got.contains(why), "{scenario}: {got}");
    }
    // Decir que es de otro origen es un error de red.
    let (got, _) = lie("fetch_ajena");
    assert!(got.contains("respuesta fin Some"), "{got}");
    // Una opaca que el navegador no guarda: la de la red, y ni un byte del hilo.
    let (got, asked) = lie("fetch_inventada");
    assert!(got.contains("respuesta cabecera Opaque"), "{got}");
    assert_eq!(asked, 1);
}
