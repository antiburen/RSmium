//! `BroadcastChannel` y Web Locks con procesos reales: los mensajes y los locks se reparten entre
//! pestanas del mismo origen y la misma particion, nunca entre origenes ni con incognito, y lo que
//! tenia una pestana se suelta al cerrarla.
//!
//! El mismo binario de prueba hace de renderer (`engine_child_entry`).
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
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

#[test]
fn engine_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::renderer::child_main(rsmium::renderer::ENGINE);
    }
}

/// Escucha en el canal `c`; el titulo dice lo ultimo recibido. Avisa de que ya escucha tras una
/// ida y vuelta al navegador (la consulta de locks va detras de la apertura del canal).
const LISTEN: &str = "<!DOCTYPE html><title>empezando</title><script>
const c = new BroadcastChannel('c');
c.onmessage = e => { document.title = 'recibido ' + e.data; };
navigator.locks.query().then(() => { document.title = 'escuchando'; });
</script>";

/// Envia su `host` por el canal `c`.
const SEND: &str = "<!DOCTYPE html><title>empezando</title><script>
const c = new BroadcastChannel('c');
c.postMessage(location.host);
document.title = 'enviado';
</script>";

/// Escucha en el canal `c` 41 mensajes numerados y comprueba el orden y el ultimo, de 6 MiB.
const LISTEN_MANY: &str = "<!DOCTYPE html><title>empezando</title><script>
const c = new BroadcastChannel('c');
let n = 0, mal = '';
c.onmessage = e => {
  if (e.data.i !== n) mal += ' orden ' + e.data.i + '/' + n;
  if (e.data.i === 40 && (e.data.d.length !== 6 << 20 || e.data.d[(6 << 20) - 1] !== 7)) mal += ' datos';
  if (++n === 20) document.title = 'veinte';
  if (n === 41) document.title = 'recibidos' + mal;
};
navigator.locks.query().then(() => { document.title = 'escuchando'; });
</script>";

/// Envia de una vez mas de lo que cabe en vuelo hacia quien escucha, y un mensaje de 6 MiB.
const SEND_MANY: &str = "<!DOCTYPE html><title>empezando</title><script>
const c = new BroadcastChannel('c');
for (let i = 0; i < 40; i++) c.postMessage({ i, d: new Uint8Array(1 << 20) });
c.postMessage({ i: 40, d: new Uint8Array(6 << 20).fill(7) });
document.title = 'enviado';
</script>";

/// Toma el lock `l` y no lo suelta nunca.
const HOLD: &str = "<!DOCTYPE html><title>empezando</title><script>
navigator.locks.request('l', () => { document.title = 'tomado'; return new Promise(() => {}); });
</script>";

/// Mira si el lock `l` esta libre y que hay en el gestor.
const PROBE: &str = "<!DOCTYPE html><title>empezando</title><script>
navigator.locks.request('l', { ifAvailable: true }, async l => {
  const s = await navigator.locks.query();
  document.title = (l ? 'libre' : 'ocupado') + ' ' + s.held.length + ' ' + s.pending.length;
}).catch(e => { document.title = 'error ' + e; });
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
                    "/escucha" => LISTEN,
                    "/emite" => SEND,
                    "/escucha-muchos" => LISTEN_MANY,
                    "/emite-muchos" => SEND_MANY,
                    "/bloquea" => HOLD,
                    "/mira" => PROBE,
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

/// Contexto de red sin disco; `incognito` cambia el ambito.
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

/// Las pestanas y todos los titulos que fueron teniendo.
struct Tabs {
    p: Processes,
    titles: HashMap<u32, Vec<String>>,
}

impl Tabs {
    fn load(&mut self, net: &NetContext, url: &str) -> u32 {
        let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(url).unwrap())).collect().unwrap();
        let page = self
            .p
            .create_page(PageOptions {
                key: SiteKey::for_url(&head.url, net.incognito),
                net: net.clone(),
                width: 320,
                height: 200,
                scale: 1.0,
                zoom: 1.0,
                visible: true,
            })
            .unwrap();
        let doc = self.p.load_document(page, &head, String::new(), 1).unwrap();
        assert!(self.p.document_data(page, doc, body.as_ref()));
        self.p.document_end(page, doc, None);
        page
    }

    /// Atiende hasta que la pestana `page` tenga el titulo `want` (tope de 30 s).
    fn wait(&mut self, page: u32, want: &str) {
        let end = Instant::now() + Duration::from_secs(30);
        while self.titles.get(&page).and_then(|t| t.last()).map(String::as_str) != Some(want) {
            assert!(Instant::now() < end, "esperaba {want:?} en {page}; titulos: {:?}; violaciones: {:?}", self.titles, self.p.violations);
            self.pump();
        }
    }

    fn pump(&mut self) {
        self.p.wait(Duration::from_millis(20));
        let mut out = Vec::new();
        self.p.poll(&mut out);
        for e in out {
            if let PageEvent::Title { page, title } = e {
                self.titles.entry(page).or_default().push(title);
            }
        }
    }
}

/// Un mensaje llega a las pestanas del mismo origen y la misma particion, nada mas: ni a otro
/// origen del mismo servidor ni desde incognito. Cuando el mensaje de su propio origen llega, lo de
/// los otros ya habria llegado (cada pestana envia antes de cambiar el titulo, y el navegador
/// reparte en orden de llegada).
#[test]
fn broadcast_stays_within_origin_and_profile() {
    let port = server();
    let mut t = Tabs { p: processes(), titles: HashMap::new() };
    let a = format!("http://127.0.0.1:{port}");
    let listen = t.load(&net(false), &format!("{a}/escucha"));
    t.wait(listen, "escuchando");
    let other = t.load(&net(false), &format!("http://localhost:{port}/emite"));
    t.wait(other, "enviado");
    let private = t.load(&net(true), &format!("{a}/emite"));
    t.wait(private, "enviado");
    // Otra escucha en incognito, que si oye a su par de incognito.
    let private_listen = t.load(&net(true), &format!("{a}/escucha"));
    t.wait(private_listen, "escuchando");
    let private2 = t.load(&net(true), &format!("{a}/emite"));
    t.wait(private2, "enviado");
    t.wait(private_listen, &format!("recibido 127.0.0.1:{port}"));
    let same = t.load(&net(false), &format!("{a}/emite"));
    t.wait(same, "enviado");
    t.wait(listen, &format!("recibido 127.0.0.1:{port}"));
    // El navegador puede avisar dos veces del mismo titulo: cuentan los distintos.
    let seen = |t: &Tabs, page: u32| {
        let mut v: Vec<String> = t.titles[&page].iter().filter(|s| *s != "empezando").cloned().collect();
        v.dedup();
        v
    };
    assert_eq!(seen(&t, listen), ["escuchando".to_string(), format!("recibido 127.0.0.1:{port}")], "solo su origen y su perfil");
    assert_eq!(seen(&t, private_listen), ["escuchando".to_string(), format!("recibido 127.0.0.1:{port}")]);
    assert!(t.p.violations.is_empty(), "{:?}", t.p.violations);
}

/// Lo que pasa de lo que puede haber en vuelo hacia una pestana espera: llega todo, en orden,
/// tambien lo mayor que un mensaje del canal entre el navegador y el renderer, y aunque la pestana
/// que lo mando se cierre antes de que salga.
#[test]
fn broadcast_beyond_the_window_all_arrives() {
    let port = server();
    let mut t = Tabs { p: processes(), titles: HashMap::new() };
    let a = format!("http://127.0.0.1:{port}");
    let listen = t.load(&net(false), &format!("{a}/escucha-muchos"));
    t.wait(listen, "escuchando");
    let send = t.load(&net(false), &format!("{a}/emite-muchos"));
    // Los datos del vigesimo mensaje van despues de anunciar todos los que esperan: cuando llega,
    // el navegador ya sabe a quien van los que faltan.
    let end = Instant::now() + Duration::from_secs(30);
    while !t.titles.get(&listen).is_some_and(|v| v.iter().any(|s| s == "veinte")) {
        assert!(Instant::now() < end, "titulos: {:?}; violaciones: {:?}", t.titles, t.p.violations);
        t.pump();
    }
    t.p.close_page(send);
    t.wait(listen, "recibidos");
    assert!(t.p.violations.is_empty(), "{:?}", t.p.violations);
}

/// Un lock tomado en una pestana se ve ocupado desde otra del mismo origen, libre desde otro
/// origen, y vuelve a estar libre al cerrar la pestana que lo tenia.
#[test]
fn locks_are_shared_per_origin_and_released_with_the_tab() {
    let port = server();
    let mut t = Tabs { p: processes(), titles: HashMap::new() };
    let a = format!("http://127.0.0.1:{port}");
    let holder = t.load(&net(false), &format!("{a}/bloquea"));
    t.wait(holder, "tomado");
    let probe = t.load(&net(false), &format!("{a}/mira"));
    t.wait(probe, "ocupado 1 0");
    let elsewhere = t.load(&net(false), &format!("http://localhost:{port}/mira"));
    t.wait(elsewhere, "libre 1 0");
    let private = t.load(&net(true), &format!("{a}/mira"));
    t.wait(private, "libre 1 0");
    t.p.close_page(holder);
    let again = t.load(&net(false), &format!("{a}/mira"));
    t.wait(again, "libre 1 0");
    assert!(t.p.violations.is_empty(), "{:?}", t.p.violations);
}
