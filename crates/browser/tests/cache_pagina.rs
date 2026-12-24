//! Cache Storage desde la pagina con procesos reales: `caches` en un renderer en sandbox, el broker
//! con la particion que fija el navegador y el disco sellado. Lo guardado sobrevive a un reinicio, no
//! se ve desde otro origen ni desde incognito y se va al borrar los datos del sitio.
//!
//! El mismo binario de prueba hace de renderer (`engine_child_entry`).
#![forbid(unsafe_code)]

use rsm_net::{Client, Config, Request};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey};
use rsmium::storage::LocalStorage;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

#[test]
fn engine_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::renderer::child_main(rsmium::renderer::ENGINE);
    }
}

/// Cuerpo que no debe aparecer en claro en el disco.
const SECRET: &str = "secreto-de-la-pagina-en-cache";

const WRITE: &str = r#"<!DOCTYPE html><title>empezando</title><script>
(async () => {
  try {
    const c = await caches.open('v1');
    await c.put('/a', new Response('secreto-de-la-pagina-en-cache', { headers: { 'X-Mia': 'si' } }));
    await c.add('/dato');
    document.title = 'escrito ' + (await c.keys()).length;
  } catch (e) { document.title = 'error ' + e.name + ' ' + e.message; }
})();
</script>"#;

const READ: &str = r#"<!DOCTYPE html><title>empezando</title><script>
(async () => {
  try {
    const a = await caches.match('/a');
    const d = await caches.match('/dato', { cacheName: 'v1' });
    document.title = 'leido ' + (await a.text()) + ' ' + a.headers.get('x-mia') + ' ' + (await d.text()) + ' ' + (await caches.keys()).join(',');
  } catch (e) { document.title = 'error ' + e.name + ' ' + e.message; }
})();
</script>"#;

/// IndexedDB, Cache Storage y un worker; `estimate()` desde los dos.
const MEASURE: &str = r#"<!DOCTYPE html><title>empezando</title><script>
(async () => {
  try {
    const db = await new Promise((res, rej) => { const r = indexedDB.open('m'); r.onupgradeneeded = () => r.result.createObjectStore('s'); r.onsuccess = () => res(r.result); r.onerror = () => rej(r.error); });
    await new Promise((res, rej) => { const t = db.transaction('s', 'readwrite'); t.objectStore('s').put('x'.repeat(100000), 1); t.oncomplete = res; t.onerror = () => rej(t.error); });
    const c = await caches.open('v');
    await c.put('/a', new Response('y'.repeat(50000)));
    const src = `(async () => {
      try {
        const c = await caches.open('w');
        await c.put(location.origin + '/w', new Response('del worker'));
        const e = await navigator.storage.estimate();
        postMessage((e.usageDetails.caches > 50000) + ' ' + (e.quota - e.usage) + ' ' + await (await caches.match(location.origin + '/w')).text());
      } catch (e) { postMessage('error ' + e.name + ' ' + e.message); }
    })();`;
    const wk = new Worker(URL.createObjectURL(new Blob([src])));
    const fromWorker = await new Promise(res => { wk.onmessage = e => res(e.data); });
    wk.terminate();
    const e = await navigator.storage.estimate();
    document.title = 'medido ' + (e.usageDetails.indexedDB > 0) + ' ' + (e.usageDetails.caches > 50000) + ' ' + (e.quota - e.usage) + ' / ' + fromWorker;
  } catch (e) { document.title = 'error ' + e.name + ' ' + e.message; }
})();
</script>"#;

/// Un documento sin COEP guarda respuestas opacas de otro origen: sin CORP pedida con credenciales,
/// sin ellas, y con `Cross-Origin-Resource-Policy: cross-origin`.
const OPAQUE: &str = r#"<!DOCTYPE html><title>empezando</title><script>
(async () => {
  try {
    const c = await caches.open('opacas');
    const other = location.origin.replace('127.0.0.1', 'localhost');
    for (const [key, path, credentials] of [['/con', '/r/sin', 'include'], ['/omitidas', '/r/sin', 'omit'], ['/corp', '/r/corp', 'include']]) {
      const r = await fetch(other + path, { mode: 'no-cors', credentials });
      // Las marcas sobreviven a `clone` y a volver a guardar lo que devuelve la cache.
      await c.put(key, key === '/corp' ? r.clone() : r);
      await c.put(key, await c.match(key));
    }
    document.title = 'guardadas ' + (await c.keys()).length;
  } catch (e) { document.title = 'error ' + e.name + ' ' + e.message; }
})();
</script>"#;

/// Lo que puede recuperar de ellas quien la sirve (documento o worker).
const TRY: &str = r#"async () => {
  const c = await caches.open('opacas');
  const one = p => p.then(r => Array.isArray(r) ? r.length : r.type, e => e.name);
  const got = [];
  // Absolutas: en un worker de blob no hay URL base con la que resolver una relativa.
  for (const k of ['/con', '/omitidas', '/corp'].map(k => self.origin + k)) got.push(await one(c.match(k)), await one(caches.match(k)));
  got.push(await one(c.matchAll()), await one(c.keys()));
  return got.join(' ');
}"#;

/// Lo que sube el uso al guardar cada opaca: dos respuestas de la red con el mismo contenido y la
/// misma respuesta servida otra vez por la cache HTTP.
const PADDING: &str = r#"<!DOCTYPE html><title>empezando</title><script>
(async () => {
  try {
    const c = await caches.open('relleno');
    const other = location.origin.replace('127.0.0.1', 'localhost');
    const used = async () => (await navigator.storage.estimate()).usageDetails.caches || 0;
    let last = await used();
    const grow = async (key, path, cache) => {
      await c.put(key, await fetch(other + path, { mode: 'no-cors', cache }));
      const now = await used(), added = now - last;
      last = now;
      return added;
    };
    const a = await grow('/1', '/dato', 'no-store'), b = await grow('/2', '/dato', 'no-store');
    const d = await grow('/3', '/r/fija', 'default'), e = await grow('/4', '/r/fija', 'default');
    await c.put('/5', await c.match('/4'));
    const f = await used() - last;
    document.title = 'relleno ' + (a > 0 && b > 0) + ' ' + (a !== b) + ' ' + (d === e) + ' ' + (f === e);
  } catch (e) { document.title = 'error ' + e.name + ' ' + e.message; }
})();
</script>"#;

/// 40 imagenes de otro origen sin CORS pedidas a la vez y guardadas despues: 80 MiB, mas de lo que
/// el navegador tiene en memoria.
const FORTY: &str = r#"<!DOCTYPE html><title>empezando</title><script>
(async () => {
  try {
    const c = await caches.open('cuarenta');
    const other = location.origin.replace('127.0.0.1', 'localhost');
    const urls = Array.from({ length: 40 }, (_, i) => other + '/r/grande?' + i);
    const all = await Promise.all(urls.map(u => fetch(u, { mode: 'no-cors' })));
    await Promise.all(all.map((r, i) => c.put(urls[i], r)));
    document.title = 'guardadas ' + (await c.keys()).length;
  } catch (e) { document.title = 'error ' + e.name + ' ' + e.message; }
})();
</script>"#;

/// Cuota que se anuncia con el almacenamiento vacio.
const QUOTA: &str = r#"<!DOCTYPE html><title>empezando</title><script>
navigator.storage.estimate().then(e => { document.title = 'cuota ' + e.usage + ' ' + e.quota + ' ' + JSON.stringify(e.usageDetails); }, e => { document.title = 'error ' + e.name; });
</script>"#;

/// Una respuesta de 100 MiB: mucho mas de lo que cabe en la cola del canal. Despues, otra llamada.
const BIG: &str = r#"<!DOCTYPE html><title>empezando</title><script>
const body = (n, seed) => { const a = new Uint8Array(n); for (let i = 0; i < n; i += 1 << 20) a[i] = ((i >> 20) + seed) % 251; a[n - 1] = 77; return a; };
const check = (a, n, seed) => {
  if (a.byteLength !== n) return 'tamano ' + a.byteLength;
  for (let i = 0; i < n; i += 1 << 20) if (a[i] !== ((i >> 20) + seed) % 251) return 'cortado en ' + i;
  return a[n - 1] === 77 ? 'ok' : 'cortado al final';
};
(async () => {
  try {
    const c = await caches.open('grande');
    const n = 100 << 20;
    await c.put('/g', new Response(body(n, 3)));
    const read = check(new Uint8Array(await (await c.match('/g')).arrayBuffer()), n, 3);
    document.title = 'grande ' + read + ' ' + (await caches.keys()).join(',');
  } catch (e) { document.title = 'error ' + e.name + ' ' + e.message; }
})();
</script>"#;

/// 40 respuestas de 4 MiB pedidas a la vez: 160 MiB.
const MANY: &str = r#"<!DOCTYPE html><title>empezando</title><script>
const body = (n, seed) => { const a = new Uint8Array(n); for (let i = 0; i < n; i += 1 << 20) a[i] = ((i >> 20) + seed) % 251; a[n - 1] = 77; return a; };
const check = (a, n, seed) => {
  if (a.byteLength !== n) return 'tamano ' + a.byteLength;
  for (let i = 0; i < n; i += 1 << 20) if (a[i] !== ((i >> 20) + seed) % 251) return 'cortado en ' + i;
  return a[n - 1] === 77 ? 'ok' : 'cortado al final';
};
(async () => {
  try {
    const c = await caches.open('muchas');
    const n = 4 << 20;
    await c.put('/p', new Response(body(n, 5)));
    const all = await Promise.all(Array.from({ length: 40 }, () => c.match('/p').then(r => r.arrayBuffer()).then(b => check(new Uint8Array(b), n, 5))));
    document.title = 'muchas ' + all.filter(x => x === 'ok').length + ' ' + (await c.keys()).length;
  } catch (e) { document.title = 'error ' + e.name + ' ' + e.message; }
})();
</script>"#;

const LIST: &str = r#"<!DOCTYPE html><title>empezando</title><script>
caches.keys().then(k => { document.title = 'caches [' + k.join(',') + ']'; }, e => { document.title = 'error ' + e.name; });
</script>"#;

fn fonts() -> Arc<FontShare> {
    static F: OnceLock<Arc<FontShare>> = OnceLock::new();
    F.get_or_init(|| Arc::new(FontShare::system())).clone()
}

/// Servidor en 127.0.0.1 con las paginas de la prueba y `/dato`.
fn server() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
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
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let tried = format!("<!DOCTYPE html><title>empezando</title><script>({TRY})().then(r => document.title = 'todo ' + r)</script>");
                let worker = format!("({TRY})().then(r => postMessage(r))");
                let blob = format!(
                    "<!DOCTYPE html><title>empezando</title><script>new Worker(URL.createObjectURL(new Blob([`({TRY})().then(r => postMessage(r))`]))).onmessage = e => document.title = 'todo ' + e.data</script>"
                );
                let big = if path.starts_with("/r/grande") { "x".repeat(2 << 20) } else { String::new() };
                let (ct, body) = match path.as_str() {
                    "/opacas" => ("text/html; charset=utf-8", OPAQUE),
                    "/sin-coep" | "/require-corp" | "/credentialless" => ("text/html; charset=utf-8", tried.as_str()),
                    "/worker" => (
                        "text/html; charset=utf-8",
                        "<!DOCTYPE html><title>empezando</title><script>new Worker('/worker.js').onmessage = e => document.title = 'todo ' + e.data</script>",
                    ),
                    "/worker.js" => ("text/javascript", worker.as_str()),
                    "/worker-blob" => ("text/html; charset=utf-8", blob.as_str()),
                    "/escribir" => ("text/html; charset=utf-8", WRITE),
                    "/leer" => ("text/html; charset=utf-8", READ),
                    "/listar" => ("text/html; charset=utf-8", LIST),
                    "/grande" => ("text/html; charset=utf-8", BIG),
                    "/muchas" => ("text/html; charset=utf-8", MANY),
                    "/medir" => ("text/html; charset=utf-8", MEASURE),
                    "/cuota" => ("text/html; charset=utf-8", QUOTA),
                    "/relleno" => ("text/html; charset=utf-8", PADDING),
                    "/cuarenta" => ("text/html; charset=utf-8", FORTY),
                    p if p.starts_with("/r/grande") => ("image/png", big.as_str()),
                    "/dato" => ("text/plain", "dato-del-servidor"),
                    _ => ("text/html; charset=utf-8", "<!DOCTYPE html><title>vacia</title>"),
                };
                let extra = match path.as_str() {
                    "/require-corp" | "/worker.js" | "/worker-blob" => "Cross-Origin-Embedder-Policy: require-corp\r\n",
                    "/credentialless" => "Cross-Origin-Embedder-Policy: credentialless\r\n",
                    "/r/corp" => "Cross-Origin-Resource-Policy: cross-origin\r\n",
                    "/r/fija" => "Cache-Control: max-age=600\r\n",
                    _ => "",
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(body.as_bytes());
            });
        }
    });
    port
}

/// Contexto de red sin disco; `incognito` elige el perfil de Cache Storage.
fn net(incognito: bool) -> NetContext {
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    client.allow_http("localhost");
    NetContext { client, storage: Arc::new(LocalStorage::new()), incognito }
}

fn processes() -> Processes {
    let cfg = HostConfig {
        launch_args: ["engine_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        ping_interval: Duration::from_millis(300),
        hang_timeout: Duration::from_secs(5),
        ..HostConfig::default()
    };
    Processes::new(cfg, fonts(), Arc::new(|| {}))
}

fn load(p: &mut Processes, net: &NetContext, url: &str) -> u32 {
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(url).unwrap())).collect().unwrap();
    let page = p
        .create_page(PageOptions {
            key: SiteKey::for_url(&head.url, net.incognito),
            net: net.clone(),
            width: 640,
            height: 400,
            scale: 1.0,
            zoom: 1.0,
            visible: true,
        })
        .unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, body.as_ref()));
    p.document_end(page, doc, None);
    page
}

/// Titulo final de la pagina (el primero que no sea `empezando`).
fn title_of(p: &mut Processes, page: u32) -> String {
    title_within(p, page, Duration::from_secs(30))
}

/// Como [`title_of`], para paginas que mueven cientos de MiB.
fn title_within(p: &mut Processes, page: u32, timeout: Duration) -> String {
    let end = Instant::now() + timeout;
    let mut last = String::new();
    while Instant::now() < end {
        p.wait(Duration::from_millis(20));
        let mut out = Vec::new();
        p.poll(&mut out);
        for e in out {
            if let PageEvent::Title { page: x, title } = e
                && x == page
                && title != "empezando"
            {
                last = title;
            }
        }
        if !last.is_empty() {
            return last;
        }
    }
    last
}

#[test]
fn guarda_lee_y_aisla_desde_la_pagina() {
    let port = server();
    let dir = std::env::temp_dir().join(format!("rsm-cache-pagina-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    {
        let mut p = processes();
        p.cache.open_profile(&dir, true);
        let page = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/escribir"));
        assert_eq!(title_of(&mut p, page), "escrito 2");
        assert!(p.violations.is_empty(), "{:?}", p.violations);
        p.close_page(page);
        p.cache.flush_wait();
    }
    // En disco, sellado: ni el cuerpo ni lo que dio el servidor en claro.
    let mut n = 0;
    for d in std::fs::read_dir(&dir).unwrap().flatten() {
        for f in std::fs::read_dir(d.path()).unwrap().flatten() {
            let raw = std::fs::read(f.path()).unwrap();
            assert!(!raw.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()) && !raw.windows(17).any(|w| w == b"dato-del-servidor"), "{:?}", f.path());
            n += 1;
        }
    }
    assert!(n >= 3, "indice y dos cuerpos en disco: {n}");
    // Otro navegador con el mismo perfil lo lee.
    let mut p = processes();
    p.cache.open_profile(&dir, true);
    let page = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/leer"));
    assert_eq!(title_of(&mut p, page), format!("leido {SECRET} si dato-del-servidor v1"));
    // Otro origen e incognito no ven esas caches.
    let page = load(&mut p, &net(false), &format!("http://localhost:{port}/listar"));
    assert_eq!(title_of(&mut p, page), "caches []");
    let page = load(&mut p, &net(true), &format!("http://127.0.0.1:{port}/listar"));
    assert_eq!(title_of(&mut p, page), "caches []");
    let page = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/listar"));
    assert_eq!(title_of(&mut p, page), "caches [v1]");
    // Borrar los datos del sitio las quita.
    p.cache.clear(false, |_, o, _| o.contains("127.0.0.1"));
    let page = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/listar"));
    assert_eq!(title_of(&mut p, page), "caches []");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    drop(p);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `navigator.storage.estimate()` con procesos reales: cuenta IndexedDB y Cache Storage de la
/// particion (tambien lo que guarda un worker, que sale por su ventana) y anuncia la cuota de
/// Chrome, el uso mas 10 GiB, igual en incognito.
#[test]
fn estimate_y_workers_desde_la_pagina() {
    let port = server();
    let mut p = processes();
    let page = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/medir"));
    assert_eq!(title_of(&mut p, page), "medido true true 10737418240 / true 10737418240 del worker");
    // Incognito, y otro origen: vacios, con la misma cuota.
    let page = load(&mut p, &net(true), &format!("http://127.0.0.1:{port}/cuota"));
    assert_eq!(title_of(&mut p, page), "cuota 0 10737418240 {}");
    let page = load(&mut p, &net(false), &format!("http://localhost:{port}/cuota"));
    assert_eq!(title_of(&mut p, page), "cuota 0 10737418240 {}");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Una pagina que lee mas de lo que cabe en la cola de su canal lo recibe entero: ningun trozo se
/// tira y las llamadas siguientes siguen funcionando.
fn large_replies(path: &str, expected: &str) {
    let port = server();
    let mut p = processes();
    // Incognito: en memoria, sin escribir cientos de MiB en disco.
    let page = load(&mut p, &net(true), &format!("http://127.0.0.1:{port}{path}"));
    assert_eq!(title_within(&mut p, page, Duration::from_secs(120)), expected, "{:?}", p.violations);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// El relleno de una opaca es de su respuesta, no de su contenido.
#[test]
fn el_uso_de_una_opaca_no_dice_si_dos_respuestas_son_iguales() {
    let port = server();
    let mut p = processes();
    let page = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/relleno"));
    assert_eq!(title_of(&mut p, page), "relleno true true true true");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Ninguna de ellas se pierde antes de guardarla: cada una tiene su cuerpo en disco.
#[test]
fn cuarenta_opacas_a_la_vez_se_guardan_con_contenido() {
    let port = server();
    let dir = std::env::temp_dir().join(format!("rsm-cache-cuarenta-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut p = processes();
    p.cache.open_profile(&dir, true);
    let page = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/cuarenta"));
    assert_eq!(title_within(&mut p, page, Duration::from_secs(120)), "guardadas 40");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    p.cache.flush_wait();
    let files: usize = std::fs::read_dir(&dir).unwrap().flatten().map(|d| std::fs::read_dir(d.path()).unwrap().count()).sum();
    assert_eq!(files, 41, "el indice y los 40 cuerpos");
    drop(p);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn una_respuesta_mayor_que_la_cola_del_canal() {
    large_replies("/grande", "grande ok grande");
}

#[test]
fn muchas_respuestas_a_la_vez() {
    large_replies("/muchas", "muchas 40 1");
}

/// Las opacas que guarda un documento sin COEP solo llegan a otro del mismo origen si su politica
/// las admite (la que asigno el navegador por sus cabeceras, tambien a un worker de red): si no,
/// `TypeError`, como en Chrome. Vale tambien con lo leido de disco por otro navegador.
#[test]
fn coep_no_recupera_opacas_sin_permiso() {
    let port = server();
    let dir = std::env::temp_dir().join(format!("rsm-cache-coep-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let net = net(false);
    let url = |path: &str| format!("http://127.0.0.1:{port}{path}");
    let mut p = processes();
    p.cache.open_profile(&dir, true);
    let page = load(&mut p, &net, &url("/opacas"));
    assert_eq!(title_of(&mut p, page), "guardadas 3");
    p.close_page(page);
    p.cache.flush_wait();
    drop(p);
    let mut p = processes();
    p.cache.open_profile(&dir, true);
    // `match` de la cache y de todas, por cada una; `matchAll` y `keys`.
    let all = "todo opaque opaque opaque opaque opaque opaque 3 3";
    let strict = "todo TypeError TypeError TypeError TypeError opaque opaque TypeError 3";
    let omitted = "todo TypeError TypeError opaque opaque opaque opaque TypeError 3";
    for (path, expected) in [("/sin-coep", all), ("/require-corp", strict), ("/credentialless", omitted), ("/worker", strict), ("/worker-blob", strict)] {
        let page = load(&mut p, &net, &url(path));
        assert_eq!(title_of(&mut p, page), expected, "{path}");
    }
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}
