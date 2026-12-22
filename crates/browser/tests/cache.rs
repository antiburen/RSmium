//! Cache Storage con procesos reales: el broker atiende la corriente de un renderer en sandbox con
//! la particion que fija el navegador, guarda en disco sellado con DPAPI, sobrevive a un reinicio y
//! expulsa al renderer que manda algo que un renderer correcto no manda.
//!
//! El renderer es este mismo binario (`hostile_cache_entry`), que habla el protocolo a mano: la API
//! de la pagina llega en el paso siguiente.
#![forbid(unsafe_code)]

use rsm_cache_wire::{BatchOp, Call, Mode, Options, Outcome, Reply, Request, Response, ResponseType, Target};
use rsm_idb::tlv::{Item, Stream, frame};
use rsm_net::{Client, Config, Request as NetRequest};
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
fn hostile_cache_entry() {
    if sandbox::is_sandboxed_child() {
        renderer_main();
    }
}

/// Cuerpo de prueba que no debe aparecer en claro en el disco.
const SECRET: &[u8] = b"cuerpo-de-cache-que-no-debe-verse-en-disco";

fn stream(items: &[Item]) -> Vec<u8> {
    let mut out = Vec::new();
    for i in items {
        frame(i, &mut out);
    }
    out
}

fn rq(url: &str) -> Request {
    Request { url: url.into(), method: "GET".into(), headers: vec![] }
}

fn renderer_main() -> ! {
    if sandbox::verify_current().is_err() {
        std::process::exit(2);
    }
    let chan = sandbox::child_channel(rsmium::renderer::channel_limits()).unwrap();
    let scenario = std::env::var("RSM_HOSTIL_CACHE").unwrap_or_default();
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
    let cache = |data: Vec<u8>| send(&ToBrowser::Cache { page, doc, ctx: 0, data: Bytes(data) });
    let report = |text: String| send(&ToBrowser::Console { page, doc, level: ConsoleLevel::Log, message: text, source: String::new(), line: 0 });
    // Espera `n` respuestas y las devuelve.
    let replies = |n: usize| {
        let mut st = Stream::default();
        let mut out = Vec::new();
        while out.len() < n {
            let Ok(b) = chan.recv() else { break };
            if let Ok(ToRenderer::Cache { data, .. }) = ToRenderer::decode(&b) {
                for it in st.push(&data.0).unwrap_or_default() {
                    out.push(Reply::decode(&it).map(|r| r.outcome));
                }
            }
        }
        out
    };
    let name: Vec<u16> = "v1".encode_utf16().collect();
    match scenario.as_str() {
        "basura" => {
            cache(vec![5, 0, 0, 0, 99, 1, 2, 3, 4]);
        }
        "enorme" => {
            cache(u32::MAX.to_le_bytes().to_vec());
        }
        "mal_formado" => {
            // Bien enmarcado, pero no es una peticion de Cache Storage.
            cache(stream(&[Item::List(vec![Item::Num(1.0), Item::Num(1.0), Item::Num(3.0)])]));
        }
        "manejador_ajeno" => {
            let q = Call::Match { target: Target::Handle(42), query: None, options: Options::default(), mode: Mode::All, skip: 0 };
            cache(stream(&[q.encode(1)]));
        }
        "otro_documento" => {
            send(&ToBrowser::Cache { page, doc: doc + 3, ctx: 0, data: Bytes(stream(&[Call::Names.encode(1)])) });
        }
        "escribir" => {
            cache(stream(&[Call::Open { name: name.clone() }.encode(1)]));
            let h = match replies(1).first() {
                Some(Some(Outcome::Handle(h))) => *h,
                other => {
                    report(format!("abrir fallo {other:?}"));
                    std::process::exit(0);
                }
            };
            let resp = Response {
                kind: ResponseType::Basic,
                status: 200,
                status_text: "OK".into(),
                headers: vec![("content-type".into(), "text/plain".into())],
                url_list: vec![],
                body: SECRET.to_vec(),
            };
            cache(stream(&[Call::Batch { handle: h, ops: vec![BatchOp::Put(rq("http://127.0.0.1/clave"), resp)] }.encode(2)]));
            let r = replies(1);
            report(format!("escrito {:?}", r.first()));
        }
        "leer" => {
            let q = Call::Match {
                target: Target::Storage { cache_name: None },
                query: Some(rq("http://127.0.0.1/clave")),
                options: Options::default(),
                mode: Mode::First,
                skip: 0,
            };
            cache(stream(&[Call::Names.encode(1), q.encode(2)]));
            let r = replies(2);
            let names = matches!(r.first(), Some(Some(Outcome::Names(n))) if *n == vec![name.clone()]);
            let body = match r.get(1) {
                Some(Some(Outcome::Entries { entries, .. })) => entries.first().and_then(|e| e.1.as_ref()).map(|x| x.body == SECRET),
                _ => None,
            };
            report(format!("leido {names} {body:?}"));
        }
        _ => {}
    }
    report("terminado".into());
    while chan.recv().is_ok() {}
    std::process::exit(0);
}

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
                let body = "<!DOCTYPE html><title>vacia</title>";
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(body.as_bytes());
            });
        }
    });
    port
}

fn net() -> NetContext {
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: false }
}

fn processes(scenario: &str) -> Processes {
    let cfg = HostConfig {
        launch_args: ["hostile_cache_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        launch_env: vec![(OsString::from("RSM_HOSTIL_CACHE"), OsString::from(scenario))],
        ping_interval: Duration::from_millis(300),
        hang_timeout: Duration::from_secs(5),
        ..HostConfig::default()
    };
    Processes::new(cfg, fonts(), Arc::new(|| {}))
}

fn load(p: &mut Processes, port: u16) -> u32 {
    let net = net();
    let (head, body, _) = net.client.fetch(NetRequest::navigate(Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap())).collect().unwrap();
    let page = p
        .create_page(PageOptions { key: SiteKey::for_url(&head.url, false), net: net.clone(), width: 640, height: 400, scale: 1.0, zoom: 1.0, visible: true })
        .unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, body.as_ref()));
    p.document_end(page, doc, None);
    page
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

#[test]
fn hostile_renderer_is_killed() {
    for (scenario, why) in [
        ("basura", "Cache Storage"),
        ("enorme", "Cache Storage"),
        ("mal_formado", "mal formado"),
        ("manejador_ajeno", "manejador"),
        ("otro_documento", "documento"),
    ] {
        let port = server();
        let mut p = processes(scenario);
        let page = load(&mut p, port);
        let evs = pump_until(&mut p, Duration::from_secs(20), |e| matches!(e, PageEvent::Gone { .. }));
        let gone = evs.iter().find_map(|e| match e {
            PageEvent::Gone { page: x, reason } if *x == page => Some(reason.clone()),
            _ => None,
        });
        assert!(matches!(&gone, Some(GoneReason::Killed(w)) if w.contains(why)), "{scenario}: {gone:?}");
    }
}

#[test]
fn persists_sealed_across_restart() {
    let dir = std::env::temp_dir().join(format!("rsm-cache-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let port = server();
    let run = |scenario: &str| -> Vec<String> {
        let mut p = processes(scenario);
        p.cache.open_profile(&dir, true);
        let page = load(&mut p, port);
        let end = Instant::now() + Duration::from_secs(30);
        while Instant::now() < end && !p.console(page).iter().any(|l| l.contains("terminado")) {
            pump_until(&mut p, Duration::from_millis(200), |_| false);
        }
        assert!(p.violations.is_empty(), "{:?}", p.violations);
        p.cache.flush_wait();
        p.console(page)
    };
    let log = run("escribir");
    assert!(log.iter().any(|l| l.contains("escrito Some(Some(Batch([true])))")), "{log:?}");
    // En disco, sellado: ni el cuerpo ni la URL en claro.
    let mut n = 0;
    for d in std::fs::read_dir(&dir).unwrap().flatten() {
        for f in std::fs::read_dir(d.path()).unwrap().flatten() {
            let raw = std::fs::read(f.path()).unwrap();
            assert!(!raw.windows(SECRET.len()).any(|w| w == SECRET) && !raw.windows(9).any(|w| w == b"127.0.0.1"), "{:?}", f.path());
            n += 1;
        }
    }
    assert!(n >= 2, "indice y cuerpo en disco");
    // Otro navegador con el mismo perfil lo encuentra.
    let log = run("leer");
    assert!(log.iter().any(|l| l.contains("leido true Some(true)")), "{log:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
