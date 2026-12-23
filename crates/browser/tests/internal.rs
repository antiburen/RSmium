//! Los scripts internos que se cargan cuando la pagina ya ha corrido (IndexedDB, Cache Storage,
//! locks y `BroadcastChannel`, Web Audio), en el navegador entero: la pagina cambia todo lo que
//! puede antes de usar cada uno por primera vez y ninguno la llama ni le da nada suyo.
//!
//! El mismo binario de prueba hace de renderer. Servidor solo en 127.0.0.1.
#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Instant;

#[test]
fn engine_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::renderer::child_main(rsmium::renderer::ENGINE);
    }
}

#[test]
fn media_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::media::child_entry();
    }
}

#[test]
fn gpu_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::gpu::child_entry();
    }
}

fn args(entry: &str) -> Vec<OsString> {
    [entry, "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect()
}

/// Los chivatos, los mismos que usan las pruebas del motor.
// Se leen al ejecutar: el archivo es de las pruebas de `rsm-engine`.
fn traps() -> String {
    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../engine/tests/common/traps.js")).unwrap()
}

/// La pagina: `go()` pone los chivatos y usa por primera vez lo que diga la ruta. Cada paso anota
/// una letra en `log`; con todas, el titulo dice por donde paso y a que se llamo. Lo que usa la
/// pagina despues de poner los chivatos lo guardo antes.
const PAGE: &str = r#"
var log = '', want = 0;
const P_ = Promise.prototype.then, setTitle = gopd(Document.prototype, 'title').set, later = setTimeout.bind(window), path = location.pathname.slice(1), text = Response.prototype.text;
const then = (p, f) => { on = false; Ap(P_, p, [f]); on = true; };
function report() {
  on = false;
  const called = seen.filter(k => k !== 'Object.prototype.then');
  Ap(setTitle, document, ['fin ' + path + ' log=' + log + ' seen=' + called.join(' ')]);
}
// El ultimo paso deja correr lo que quede en cola antes de dar el resultado.
function step(c) { log += c; if (log.length === want) later(report, 100); }

const RUN = {
  // El simbolo se guarda antes de poner los chivatos, que envuelven `Symbol`.
  si: Symbol.iterator,
  streams() {
    want = 6;
    const rs = new ReadableStream({ __proto__: null, start(c) { c.enqueue('a'); c.close(); } });
    const two = rs.tee();
    then(two[0].getReader().read(), () => step('r'));
    then(two[1].pipeTo(new WritableStream({ __proto__: null, write() { step('w'); } })), () => step('p'));
    const enc = new TextEncoderStream(), out = enc.readable.pipeThrough(new CompressionStream('gzip')).pipeThrough(new DecompressionStream('gzip')).pipeThrough(new TextDecoderStream());
    then(out.getReader().read(), () => step('z'));
    const w = enc.writable.getWriter(); w.write('b'); w.close();
    const body = new Response(new ReadableStream({ __proto__: null, start(c) { c.enqueue(new TextEncoder().encode('h')); c.close(); } }));
    then(Ap(text, body, []), () => step('t'));
    const sent = new ReadableStream({ __proto__: null, start(c) { c.enqueue('s'); c.close(); } });
    window.onmessage = e => { then(e.data.getReader().read(), () => step('m')); };
    // Con un iterador propio: la conversion de la lista de transferencia llama al de la lista, como Chrome.
    const list = [sent];
    list[RUN.si] = () => { let done = false; return { __proto__: null, next() { const r = { __proto__: null, done, value: done ? undefined : sent }; done = true; return r; } }; };
    postMessage(sent, '*', list);
  },
  idb() {
    want = 9;
    const o = indexedDB.open('db', 2);
    o.onupgradeneeded = () => { const s = o.result.createObjectStore('s', { keyPath: 'k', autoIncrement: true }); s.createIndex('i', 'v'); step('u'); };
    o.onsuccess = () => {
      const db = o.result; step('o');
      const tx = db.transaction('s', 'readwrite'), s = tx.objectStore('s');
      s.put({ __proto__: null, k: 1, v: 'a' }); s.add({ __proto__: null, k: 2, v: 'b' });
      s.get(1).onsuccess = () => step('g');
      s.getAll(); s.getAllKeys(); s.count().onsuccess = () => step('n');
      s.index('i').get('b').onsuccess = () => step('i');
      const c = s.openCursor(); let n = 0;
      c.onsuccess = () => {
        const r = c.result;
        if (!r) { step('c'); return; }
        if (n++ === 0) r.continue(); else { r.update({ __proto__: null, k: 2, v: 'z' }); r.advance(1); }
      };
      s.delete(1); s.clear();
      tx.oncomplete = () => {
        step('t'); db.close(); indexedDB.cmp(1, 2);
        then(indexedDB.databases(), () => step('l'));
        indexedDB.deleteDatabase('db').onsuccess = () => step('d');
      };
    };
  },
  cache() {
    want = 9;
    const at = location.origin + '/x';
    then(caches.open('a'), c => {
      step('o');
      then(c.put(at, new Response('x')), () => {
        then(c.match(at), r => { step('m'); then(Ap(text, r, []), () => step('t')); });
        then(c.matchAll(), () => step('a'));
        then(c.keys(), () => step('k'));
        then(caches.match(at), () => {
          step('g');
          then(c.delete(at), () => { step('d'); then(caches.has('a'), () => then(caches.keys(), () => then(caches.delete('a'), () => step('z')))); });
        });
      });
    });
    then(navigator.storage.estimate(), () => step('e'));
  },
  coord() {
    want = 4;
    const a = new BroadcastChannel('c'), b = new BroadcastChannel('c');
    b.onmessage = e => { step('m'); b.close(); a.close(); };
    a.postMessage(1);
    then(navigator.locks.request('l', () => { step('l'); return 2; }), () => step('r'));
    then(navigator.locks.query(), () => step('q'));
  },
  audio() {
    want = 4;
    const c = new OfflineAudioContext(1, 4096, 44100);
    const o = c.createOscillator(), g = c.createGain(), an = c.createAnalyser(), bq = c.createBiquadFilter();
    const p = c.createStereoPanner(), sh = c.createWaveShaper(), dl = c.createDelay(), co = c.createDynamicsCompressor();
    o.connect(g); g.connect(an); an.connect(bq); bq.connect(p); p.connect(sh); sh.connect(dl); dl.connect(co); co.connect(c.destination);
    g.gain.setValueAtTime(0.5, 0); g.gain.linearRampToValueAtTime(1, 0.001); o.frequency.value = 220;
    const buf = c.createBuffer(1, 64, 44100), src = c.createBufferSource();
    src.buffer = buf; src.connect(c.destination); buf.getChannelData(0);
    o.onended = () => step('e');
    c.oncomplete = () => step('c');
    o.start(); o.stop(0.002); src.start();
    then(c.startRendering(), r => { step('r'); r.getChannelData(0); });
    const live = new AudioContext();
    live.resume();
    then(live.close(), () => step('x'));
  },
  navigation() {
    want = 4;
    navigation.onnavigate = e => e.intercept({ __proto__: null, handler() { step('h'); } });
    then(navigation.navigate('#a', { __proto__: null, state: 1 }).finished, () => {
      step('f');
      navigation.onnavigate = null;
      navigation.oncurrententrychange = () => { navigation.oncurrententrychange = null; step('c'); };
      history.pushState(null, '', '#b');
      navigation.updateCurrentEntry({ __proto__: null, state: 2 });
      if (navigation.entries().length >= 3) step('e');
    });
  },
};
window.go = () => {
  spy();
  try { RUN[path](); } catch (e) { log = 'ERR ' + e.stack; report(); }
};
window.report = report;
Ap(setTitle, document, ['listo']);
"#;

fn server(page: String) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let page = page.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 1024];
                loop {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        buf.clear();
                        let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\r\n{page}", page.len());
                        if s.write_all(out.as_bytes()).is_err() {
                            return;
                        }
                    }
                    if buf.len() > 65536 {
                        return;
                    }
                }
            });
        }
    });
    port
}

/// Una carga nueva por cada cosa: los chivatos se ponen antes de su primer uso.
#[test]
fn nothing_loaded_late_goes_through_the_page() {
    let port = server(format!("<!doctype html><meta charset=utf-8><title>cargando</title><body><script>{}</script><script>{PAGE}</script>", traps()));
    let parts = ["streams", "idb", "cache", "coord", "audio", "navigation"];
    let script: String = parts
        .iter()
        .map(|p| {
            format!(
                "navegar http://127.0.0.1:{port}/{p}\nesperar_carga\nesperar_titulo listo 60\njs go()\nesperar_titulo fin 30\njs report()\ntitulo titulos.txt\n"
            )
        })
        .chain(["salir\n".to_string()])
        .collect();
    let dir = std::env::temp_dir().join(format!("rsmium-internos-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("guion.txt"), script).unwrap();
    let opts = Options {
        profile_dir: Some(dir.join("perfil")),
        custom_profile: true,
        test_script: Some(dir.join("guion.txt")),
        window_size: Some((900, 600)),
        child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
        no_gpu: true,
        urls: vec!["rsm://ajustes/".into()],
        ..Options::default()
    };
    assert_eq!(rsmium::app::run(opts, Instant::now()), 0);
    let titles = std::fs::read_to_string(dir.join("titulos.txt")).unwrap_or_default();
    let log = std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    let got: Vec<&str> = titles.lines().collect();
    assert_eq!(got.len(), parts.len(), "{titles} registro: {log}");
    let mut bad = String::new();
    for (p, line) in parts.iter().zip(got) {
        let (path, seen) = line.split_once(" seen=").unwrap_or((line, "?"));
        let done = path.strip_prefix(&format!("fin {p} log=")).unwrap_or("");
        let want = match *p {
            "streams" => 6,
            "idb" => 9,
            "cache" => 9,
            _ => 4,
        };
        if done.len() != want || !seen.is_empty() {
            bad.push_str(&format!("\n{line}"));
        }
    }
    assert_eq!(bad, "", "registro: {log}");
}
