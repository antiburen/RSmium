//! La tabla «tipo por camino» del clonado estructurado (`clone_table.js`): cada objeto
//! serializable por `structuredClone`, `postMessage`, `MessageChannel`, `BroadcastChannel`, el
//! historial, IndexedDB, otro marco del mismo origen y un worker. Lo esperado es lo que hace
//! Chrome con el mismo script.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_idb::tlv::Stream;
use rsm_idb::{Backend, Client};
use rsm_webapi::*;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

const TABLE: &str = include_str!("clone_table.js");
const ORIGIN: &str = "https://example.test";
const PATHS: [&str; 15] = [
    "clone",
    "window",
    "channel",
    "broadcast",
    "history",
    "idb",
    "clone_in_frame",
    "clone_of_frame",
    "to_frame",
    "of_frame",
    "frame_port",
    "channel_of_frame",
    "history_of_frame",
    "idb_of_frame",
    "worker",
];
const SERIALIZABLE: [&str; 20] = [
    "Blob",
    "File",
    "FileList",
    "ImageData",
    "ImageBitmap",
    "DOMRect",
    "DOMRectReadOnly",
    "DOMPoint",
    "DOMPointReadOnly",
    "DOMQuad",
    "DOMMatrix",
    "DOMMatrixReadOnly",
    "DOMMatrix3D",
    "CryptoKey",
    "DOMException",
    "Error",
    "TypeError",
    "ErrorCause",
    "AggregateError",
    "Nested",
];
const NOT_CLONEABLE: [&str; 8] = ["Function", "Node", "Window", "Headers", "MessagePort", "WeakMap", "HeadersInside", "NodeInside"];
/// Interfaces que Chrome tiene y RSmium aun no: no hay nada que clonar.
const MISSING: [&str; 2] = ["FileList", "DOMQuad"];

/// El navegador de mentira: IndexedDB en el mismo hilo, el reparto de `BroadcastChannel` y el
/// script del worker.
struct Browser {
    idb: Backend,
    streams: HashMap<u32, Stream>,
    channels: Vec<(u32, u32, String)>,
    served: usize,
}

impl Browser {
    fn serve(&mut self, w: &mut Window, sh: &Shared) {
        let origin = (ORIGIN.to_string(), ORIGIN.to_string());
        for (ctx, data) in std::mem::take(&mut *sh.idb.borrow_mut()) {
            for f in self.streams.entry(ctx).or_default().push(&data).expect("corriente valida") {
                self.idb.handle(Client { host: 1, page: 1, doc: 1, ctx }, &origin, f).expect("mensaje valido");
            }
        }
        for (c, bytes) in self.idb.take_out() {
            w.idb_message(c.ctx, &bytes);
        }
        for (ctx, op) in std::mem::take(&mut *sh.coord.borrow_mut()) {
            match op {
                CoordOp::Open { channel, name } => self.channels.push((ctx, channel, name)),
                CoordOp::Close { channel } => self.channels.retain(|c| (c.0, c.1) != (ctx, channel)),
                CoordOp::Post { channel, data } => {
                    let name = self.channels.iter().find(|c| (c.0, c.1) == (ctx, channel)).map(|c| c.2.clone()).expect("canal abierto");
                    let to: Vec<u32> = self.channels.iter().filter(|c| c.0 == ctx && c.1 != channel && c.2 == name).map(|c| c.1).collect();
                    w.coord_event(ctx, CoordEvent::Message { channels: to, data });
                }
                _ => {}
            }
        }
        let requests: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow()[self.served..].to_vec();
        self.served += requests.len();
        let script = format!("{TABLE}\ncloneWorker();");
        for (id, r) in requests {
            let head = ResponseHead {
                url: r.url.clone(),
                status: 200,
                status_text: "OK".into(),
                headers: vec![("Content-Type".into(), "text/javascript".into())],
                response_type: "basic".into(),
                redirected: false,
            };
            w.fetch_response(id, &head);
            w.fetch_data(id, script.as_bytes());
            w.fetch_finished(id, true);
        }
    }
}

#[test]
fn tabla_tipo_por_camino() {
    let shared = Rc::new(Shared::default());
    shared.canvas.set(true);
    shared.threads.canvas.store(true, std::sync::atomic::Ordering::Relaxed);
    let (mut w, sh) = window_with_shared("<!DOCTYPE html><body>", WindowOptions { url: format!("{ORIGIN}/dir/page.html"), ..Default::default() }, shared);
    let mut idb = Backend::new(idb_extractor());
    idb.set_injector(idb_injector());
    let mut browser = Browser { idb, streams: HashMap::new(), channels: Vec::new(), served: 0 };
    js(&mut w, TABLE);
    js(
        &mut w,
        "self.result = null; cloneTable('w.js').then(o => { result = o.join('\\n'); }, e => { result = 'EXC ' + e.name + ': ' + e.message + e.stack; }); 'ok'",
    );
    // El tope solo corta un cuelgue: con el recolector en estres la tabla tarda minutos.
    let end = Instant::now() + Duration::from_secs(1200);
    let result = loop {
        w.run_tasks(1000);
        browser.serve(&mut w, &sh);
        let result = js(&mut w, "result === null ? '' : result");
        if !result.is_empty() {
            break result;
        }
        assert!(Instant::now() < end, "la tabla no acaba; consola: {:?}", sh.console.borrow());
        if w.next_wakeup().is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let mut expected = Vec::new();
    for name in SERIALIZABLE.iter().chain(&NOT_CLONEABLE) {
        for path in PATHS {
            let outcome = if MISSING.contains(name) {
                "sin interfaz"
            } else if NOT_CLONEABLE.contains(name) {
                "DataCloneError"
            } else {
                "ok"
            };
            expected.push(format!("{name} {path}: {outcome}"));
        }
    }
    let got: Vec<&str> = result.lines().collect();
    if let Ok(path) = std::env::var("RSM_TABLA_CLONADO") {
        std::fs::write(path, &result).expect("se escribe la tabla");
    }
    let wrong: Vec<String> = expected
        .iter()
        .filter(|e| !got.contains(&e.as_str()))
        .map(|e| {
            let cell = e.split(':').next().unwrap_or_default();
            got.iter().find(|g| g.split(':').next() == Some(cell)).map_or(format!("{cell}: no se ejecuto"), |g| g.to_string())
        })
        .collect();
    assert!(wrong.is_empty(), "{} casillas no cuadran:\n{}", wrong.len(), wrong.join("\n"));
    assert_eq!(got.len(), expected.len(), "{result}");
}

/// Un puerto que pasa de una ventana al documento en blanco de un marco, o al reves, sigue
/// comunicando en los dos sentidos, tambien lo que se le mando mientras viajaba.
#[test]
fn puertos_transferidos_entre_marcos() {
    let (mut w, _) = window();
    js(
        &mut w,
        "const marco = document.createElement('iframe'); document.body.appendChild(marco); const F = marco.contentWindow;
         self.log = [];
         const viaje = (desde, hacia, n) => {
           const c = new desde.MessageChannel();
           c.port1.onmessage = e => log.push(n + ' vuelta ' + e.data);
           hacia.onmessage = e => {
             const p = e.ports[0];
             p.onmessage = m => { log.push(n + ' ida ' + m.data); p.postMessage('r' + m.data); };
           };
           c.port1.postMessage('antes');
           hacia.postMessage('puerto', '*', [c.port2]);
           c.port1.postMessage('viajando');
           setTimeout(() => c.port1.postMessage('despues'));
         };
         viaje(self, F, 'a');
         'ok'",
    );
    for _ in 0..20 {
        w.run_tasks(1000);
    }
    js(&mut w, "viaje(F, self, 'b'); 'ok'");
    for _ in 0..20 {
        w.run_tasks(1000);
    }
    let log = js(&mut w, "log.sort().join()");
    let mut expected = Vec::new();
    for n in ["a", "b"] {
        for m in ["antes", "despues", "viajando"] {
            expected.push(format!("{n} ida {m}"));
            expected.push(format!("{n} vuelta r{m}"));
        }
    }
    expected.sort();
    assert_eq!(log, expected.join(","));
}
