//! Entrega de mensajes a un renderer en sandbox que no los recoge: el navegador no se bloquea y lo
//! expulsa.
//!
//! El mismo binario de prueba hace de renderer (`deaf_entry`).
#![forbid(unsafe_code)]

use rsm_net::{Client, Config};
use rsm_protocol::{InputEvent, ToBrowser};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{GoneReason, HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey};
use rsmium::storage::LocalStorage;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Saluda y no vuelve a leer su canal.
#[test]
fn deaf_entry() {
    if !sandbox::is_sandboxed_child() {
        return;
    }
    if sandbox::verify_current().is_err() {
        std::process::exit(2);
    }
    let chan = sandbox::child_channel(rsmium::renderer::channel_limits()).unwrap();
    let _ = chan.send(&ToBrowser::Hello { version: rsm_protocol::PROTOCOL_VERSION }.encode());
    std::thread::sleep(Duration::from_secs(600));
    std::process::exit(0);
}

#[test]
fn un_renderer_que_no_recoge_se_expulsa() {
    let cfg = HostConfig { launch_args: ["deaf_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(), ..HostConfig::default() };
    let mut p = Processes::new(cfg, Arc::new(FontShare::system()), Arc::new(|| {}));
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    let net = NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: false };
    let key = SiteKey::for_url(&Url::parse("http://127.0.0.1/").unwrap(), false);
    let page = p.create_page(PageOptions { key, net, width: 64, height: 64, scale: 1.0, zoom: 1.0, visible: true }).unwrap();
    // Se llena el canal con mensajes corrientes y despues la reserva de los que no se pueden perder.
    let code = "x".repeat(rsm_protocol::limits::MAX_TEST_CODE);
    for _ in 0..(64 << 20) / code.len() + 64 {
        p.test_eval(page, &code);
    }
    for _ in 0..200_000 {
        p.input(page, InputEvent::MouseLeave {});
    }
    let end = Instant::now() + Duration::from_secs(60);
    let mut gone = None;
    while gone.is_none() && Instant::now() < end {
        p.wait(Duration::from_millis(20));
        let mut out = Vec::new();
        p.poll(&mut out);
        gone = out.into_iter().find_map(|e| match e {
            PageEvent::Gone { page: x, reason } if x == page => Some(reason),
            _ => None,
        });
    }
    assert!(matches!(&gone, Some(GoneReason::Killed(w)) if w.contains("no recoge")), "{gone:?}");
}
