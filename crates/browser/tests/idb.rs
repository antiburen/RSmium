//! IndexedDB con procesos reales: el motor de paginas en sandbox habla con el del navegador,
//! los datos sobreviven a un reinicio y un renderer hostil no puede salirse de lo suyo.
//!
//! El mismo binario de prueba hace de renderer (`engine_child_entry`, `hostile_idb_entry`).
#![forbid(unsafe_code)]

use rsm_idb::tlv::{Item, Stream, frame};
use rsm_net::{Client, Config, Request};
use rsm_protocol::{Bytes, ConsoleLevel, ToBrowser, ToRenderer};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{GoneReason, HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey};
use rsmium::storage::LocalStorage;
use std::ffi::OsString;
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

#[test]
fn hostile_idb_entry() {
    if sandbox::is_sandboxed_child() {
        hostile_main();
    }
}

const WRITE: &str = "<!DOCTYPE html><title>empezando</title><script>
const r = indexedDB.open('persistente', 1);
r.onupgradeneeded = () => r.result.createObjectStore('s', { autoIncrement: true, keyPath: 'id' }).createIndex('n', 'n');
r.onsuccess = () => {
  const t = r.result.transaction('s', 'readwrite');
  for (let i = 0; i < 3; i++) t.objectStore('s').add({ n: 'v' + i, fecha: new Date(1000 * i), b: new Blob(['hola ' + i]) });
  t.oncomplete = () => { document.title = 'escrito'; };
};
r.onerror = () => { document.title = 'error ' + r.error; };
</script>";

const READ: &str = "<!DOCTYPE html><title>empezando</title><script>
const r = indexedDB.open('persistente');
r.onsuccess = async () => {
  const s = r.result.transaction('s').objectStore('s');
  const all = await new Promise(res => { const g = s.getAll(); g.onsuccess = () => res(g.result); });
  const txt = await all[2].b.text();
  document.title = 'leido ' + all.length + ' ' + all.map(x => x.id + x.n).join(',') + ' ' + all[1].fecha.getTime() + ' ' + txt;
};
r.onerror = () => { document.title = 'error ' + r.error; };
</script>";

/// Guarda una `CryptoKey` no extraible con un material conocido y su firma de referencia.
const WRITE_KEY: &str = "<!DOCTYPE html><title>empezando</title><script>
(async () => {
  const k = await crypto.subtle.importKey('raw', new TextEncoder().encode('clave secreta de prueba 32 bytes'), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  const sig = Array.from(new Uint8Array(await crypto.subtle.sign('HMAC', k, new Uint8Array([1, 2, 3])))).join(',');
  const r = indexedDB.open('claves', 1);
  r.onupgradeneeded = () => r.result.createObjectStore('s');
  r.onsuccess = () => {
    const t = r.result.transaction('s', 'readwrite');
    t.objectStore('s').put({ k, sig }, 1);
    t.oncomplete = () => { document.title = 'escrito'; };
  };
  r.onerror = () => { document.title = 'error ' + r.error; };
})().catch(e => { document.title = 'error ' + e; });
</script>";

/// Lee la clave: sigue sin ser extraible, con sus usos, y firma igual.
const READ_KEY: &str = "<!DOCTYPE html><title>empezando</title><script>
const r = indexedDB.open('claves');
r.onsuccess = () => {
  const g = r.result.transaction('s').objectStore('s').get(1);
  g.onsuccess = async () => {
    try {
      const { k, sig } = g.result;
      const again = Array.from(new Uint8Array(await crypto.subtle.sign('HMAC', k, new Uint8Array([1, 2, 3])))).join(',');
      let exp;
      try { await crypto.subtle.exportKey('raw', k); exp = 'exportada'; } catch (e) { exp = e.name; }
      document.title = 'leida ' + k.extractable + ' ' + k.usages.join('+') + ' ' + exp + ' ' + (again === sig ? 'igual' : 'distinta');
    } catch (e) { document.title = 'error ' + e; }
  };
};
</script>";

const LIST: &str = "<!DOCTYPE html><title>empezando</title><script>
indexedDB.databases().then(l => { document.title = 'bases ' + l.map(d => d.name).join(','); }, e => { document.title = 'error ' + e; });
</script>";

fn fonts() -> Arc<FontShare> {
    static F: OnceLock<Arc<FontShare>> = OnceLock::new();
    F.get_or_init(|| Arc::new(FontShare::system())).clone()
}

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
                let body = match path.as_str() {
                    "/escribir" => WRITE,
                    "/leer" => READ,
                    "/listar" => LIST,
                    "/clave-escribir" => WRITE_KEY,
                    "/clave-leer" => READ_KEY,
                    _ => "<!DOCTYPE html><title>vacia</title>",
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(body.as_bytes());
            });
        }
    });
    port
}

/// Contexto de red sin disco; `incognito` elige el perfil de IndexedDB.
fn net(incognito: bool) -> NetContext {
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    client.allow_http("localhost");
    NetContext { client, storage: Arc::new(LocalStorage::new()), incognito }
}

fn processes(entry: &str, env: Vec<(OsString, OsString)>) -> Processes {
    let cfg = HostConfig {
        launch_args: [entry, "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        launch_env: env,
        ping_interval: Duration::from_millis(300),
        hang_timeout: Duration::from_secs(5),
        ..HostConfig::default()
    };
    Processes::new(cfg, fonts(), Arc::new(|| {}))
}

fn load(p: &mut Processes, net: &NetContext, url: &str) -> (u32, u64) {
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
    (page, doc)
}

fn pump_until(p: &mut Processes, timeout: Duration, mut f: impl FnMut(&PageEvent) -> bool) -> Vec<PageEvent> {
    let end = Instant::now() + timeout;
    let mut all = Vec::new();
    while Instant::now() < end {
        p.wait(Duration::from_millis(20));
        let mut out = Vec::new();
        p.poll(&mut out);
        let done = out.iter().any(&mut f);
        all.extend(out);
        if done {
            return all;
        }
    }
    all
}

/// Titulo final de la pagina (el primero que no sea `empezando`).
fn title_of(p: &mut Processes, page: u32) -> String {
    let evs = pump_until(p, Duration::from_secs(30), |e| matches!(e, PageEvent::Title { page: x, title } if *x == page && title != "empezando"));
    evs.iter()
        .rev()
        .find_map(|e| match e {
            PageEvent::Title { page: x, title } if *x == page => Some(title.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

#[test]
fn persists_across_restart_and_is_partitioned() {
    let port = server();
    let dir = std::env::temp_dir().join(format!("rsm-idb-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    {
        let mut p = processes("engine_child_entry", vec![]);
        p.idb.open_profile(&dir, true);
        let (page, _) = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/escribir"));
        assert_eq!(title_of(&mut p, page), "escrito");
        assert!(p.violations.is_empty(), "{:?}", p.violations);
        p.close_page(page);
        p.idb.flush();
    }
    // Lo escrito esta cifrado.
    let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
    assert_eq!(files.len(), 1);
    let raw = std::fs::read(files[0].path()).unwrap();
    assert!(!raw.windows(6).any(|w| w == b"hola 2") && !raw.windows(11).any(|w| w == b"persistente"));
    // Otro navegador con el mismo perfil.
    let mut p = processes("engine_child_entry", vec![]);
    p.idb.open_profile(&dir, true);
    let (page, _) = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/leer"));
    assert_eq!(title_of(&mut p, page), "leido 3 1v0,2v1,3v2 1000 hola 2");
    // Otro origen no ve esas bases; el perfil de incognito tampoco.
    let (page, _) = load(&mut p, &net(false), &format!("http://localhost:{port}/listar"));
    assert_eq!(title_of(&mut p, page), "bases");
    let (page, _) = load(&mut p, &net(true), &format!("http://127.0.0.1:{port}/listar"));
    assert_eq!(title_of(&mut p, page), "bases");
    let (page, _) = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/listar"));
    assert_eq!(title_of(&mut p, page), "bases persistente");
    // Borrar datos del sitio cierra las conexiones y vacia el disco.
    p.idb.clear(false, |_, o, _| o.contains("127.0.0.1"));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    let (page, _) = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/listar"));
    assert_eq!(title_of(&mut p, page), "bases");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    drop(p);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Una `CryptoKey` guardada en IndexedDB lleva su material, como en Chrome: en el disco solo aparece
/// dentro de los registros cifrados con DPAPI, y al volver sigue sin ser extraible.
#[test]
fn crypto_key_is_sealed_on_disk_and_stays_non_extractable() {
    let port = server();
    let dir = std::env::temp_dir().join(format!("rsm-idb-clave-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    {
        let mut p = processes("engine_child_entry", vec![]);
        p.idb.open_profile(&dir, true);
        let (page, _) = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/clave-escribir"));
        assert_eq!(title_of(&mut p, page), "escrito");
        assert!(p.violations.is_empty(), "{:?}", p.violations);
        p.close_page(page);
        p.idb.flush();
    }
    for f in std::fs::read_dir(&dir).unwrap().flatten() {
        let raw = std::fs::read(f.path()).unwrap();
        assert!(!raw.windows(32).any(|w| w == b"clave secreta de prueba 32 bytes"), "material de la clave en claro en {:?}", f.path());
    }
    let mut p = processes("engine_child_entry", vec![]);
    p.idb.open_profile(&dir, true);
    let (page, _) = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/clave-leer"));
    assert_eq!(title_of(&mut p, page), "leida false sign InvalidAccessError igual");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    drop(p);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- renderer hostil ----

fn stream(items: &[Item]) -> Vec<u8> {
    let mut out = Vec::new();
    for i in items {
        frame(i, &mut out);
    }
    out
}

fn n(x: f64) -> Item {
    Item::Num(x)
}

fn hostile_main() -> ! {
    if sandbox::verify_current().is_err() {
        std::process::exit(2);
    }
    let chan = sandbox::child_channel(rsmium::renderer::channel_limits()).unwrap();
    let scenario = std::env::var("RSM_HOSTIL_IDB").unwrap_or_default();
    let send = |m: &ToBrowser| chan.send(&m.encode()).is_ok();
    send(&ToBrowser::Hello { version: rsm_protocol::PROTOCOL_VERSION });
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
    let idb = |data: Vec<u8>| send(&ToBrowser::Idb { page, doc, ctx: 0, data: Bytes(data) });
    let report = |text: String| send(&ToBrowser::Console { page, doc, level: ConsoleLevel::Log, message: text, source: String::new(), line: 0 });
    match scenario.as_str() {
        "basura" => {
            idb(vec![5, 0, 0, 0, 99, 1, 2, 3, 4]);
        }
        "enorme" => {
            idb(u32::MAX.to_le_bytes().to_vec());
        }
        "inventada" => {
            // Una escritura en una transaccion que nunca abrio.
            idb(stream(&[Item::List(vec![n(20.0), n(7.0), n(1.0), n(1.0), Item::Null, Item::Bytes(vec![]), Item::Bool(true)])]));
        }
        "otro_documento" => {
            send(&ToBrowser::Idb { page, doc: doc + 3, ctx: 0, data: Bytes(stream(&[Item::List(vec![n(3.0), n(1.0)])])) });
        }
        "legitimo" => {
            // Abrir y listar: el navegador responde y no expulsa a nadie. El origen no se
            // puede elegir: lo pone el navegador.
            idb(stream(&[Item::List(vec![n(1.0), n(1.0), Item::str("mia"), n(1.0), n(1.0), n(1.0)]), Item::List(vec![n(3.0), n(2.0)])]));
            let mut st = Stream::default();
            let mut seen = 0;
            while seen < 2 {
                let Ok(b) = chan.recv() else { break };
                if let Ok(ToRenderer::Idb { data, .. }) = ToRenderer::decode(&b) {
                    for it in st.push(&data.0).unwrap_or_default() {
                        seen += 1;
                        let code = it.list().and_then(|l| l.first()).and_then(Item::u32).unwrap_or(0);
                        report(format!("respuesta {code}"));
                    }
                }
            }
            report("terminado".into());
        }
        _ => {}
    }
    while chan.recv().is_ok() {}
    std::process::exit(0);
}

fn hostile(scenario: &str) -> (Processes, u32) {
    let port = server();
    let mut p = processes("hostile_idb_entry", vec![("RSM_HOSTIL_IDB".into(), scenario.into())]);
    let (page, _) = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/"));
    (p, page)
}

#[test]
fn hostile_renderer_streams() {
    for (scenario, why) in [("basura", "IndexedDB"), ("enorme", "IndexedDB"), ("inventada", "transaccion"), ("otro_documento", "documento")] {
        let (mut p, page) = hostile(scenario);
        let evs = pump_until(&mut p, Duration::from_secs(20), |e| matches!(e, PageEvent::Gone { .. }));
        let gone = evs.iter().find_map(|e| match e {
            PageEvent::Gone { page: x, reason } if *x == page => Some(reason.clone()),
            _ => None,
        });
        assert!(matches!(&gone, Some(GoneReason::Killed(w)) if w.contains(why)), "{scenario}: {gone:?}");
    }
    let (mut p, page) = hostile("legitimo");
    pump_until(&mut p, Duration::from_secs(20), |_| false);
    let log = p.console(page);
    assert!(
        log.iter().any(|l| l.contains("respuesta 102")) && log.iter().any(|l| l.contains("respuesta 100")) && log.iter().any(|l| l.contains("terminado")),
        "{log:?}"
    );
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}
