//! Entrega de mensajes a renderers que no los recogen: el navegador no se bloquea, expulsa a quien
//! toca (el que no recoge o el que hace esperar a otros) y no da por dicho lo que no salio.
//!
//! El mismo binario de prueba hace de renderer (`deaf_entry`, `engine_entry`). Que un renderer no
//! recoja se finge con los ganchos `pruebas` del host, con topes pequenos.
#![forbid(unsafe_code)]

use rsm_net::{Client, Config};
use rsm_protocol::{InputEvent, Modifiers, ToBrowser};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{GoneReason, HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey, TestDelivery, media};
use rsmium::storage::LocalStorage;
use std::io::{Read, Write};
use std::net::TcpListener;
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

#[test]
fn engine_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::renderer::child_main(rsmium::renderer::ENGINE);
    }
}

/// Un servidor en 127.0.0.1 que da como HTML lo que diga `page` de cada ruta (como JavaScript, las
/// `.js`). Las que acaban en `?pon=<c>` fijan ademas la cookie `<c>=1`; `/dime` devuelve las que
/// trae la peticion. Deja la conexion abierta para la peticion siguiente.
fn serve(page: fn(&str, u16) -> &'static str) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                // Las peticiones de estas paginas no llevan cuerpo: cada una acaba en su linea vacia.
                loop {
                    let end = loop {
                        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break at + 4;
                        }
                        match s.read(&mut b) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&b[..n]),
                        }
                    };
                    let req = String::from_utf8_lossy(&buf[..end]).into_owned();
                    buf.drain(..end);
                    let path = req.split_whitespace().nth(1).unwrap_or("/");
                    let cookie = path.split_once("?pon=").map_or(String::new(), |(_, c)| {
                        let value = if c.contains('=') { "" } else { "=1" };
                        format!("Set-Cookie: {c}{value}; Path=/\r\n")
                    });
                    let sent = req.lines().find_map(|l| l.split_once(": ").filter(|h| h.0.eq_ignore_ascii_case("cookie"))).map_or("", |h| h.1);
                    let body = if path == "/dime" { sent.to_string() } else { page(path, port).replace("PUERTO", &port.to_string()) };
                    let ty = if path.ends_with(".js") { "text/javascript" } else { "text/html" };
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ty}\r\nContent-Length: {}\r\n{cookie}\r\n", body.len());
                    if s.write_all(&[head.as_bytes(), body.as_bytes()].concat()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

/// El navegador con su red, para paginas de un servidor local.
struct Browser {
    p: Processes,
    net: NetContext,
    events: Vec<PageEvent>,
}

impl Browser {
    fn new() -> Browser {
        Browser::with(|_| {})
    }

    fn with(tune: impl FnOnce(&mut HostConfig)) -> Browser {
        let mut cfg = HostConfig {
            launch_args: ["engine_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
            media: media::MediaConfig { null_audio: true, ..Default::default() },
            ..HostConfig::default()
        };
        tune(&mut cfg);
        let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
        client.allow_http("127.0.0.1");
        client.allow_http("localhost");
        let net = NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: true };
        Browser { p: Processes::new(cfg, Arc::new(FontShare::system()), Arc::new(|| {})), net, events: Vec::new() }
    }

    /// Carga `url` en una pestana nueva. Con `apart`, en un renderer propio aunque sea del mismo
    /// sitio que otra.
    fn open(&mut self, url: &str, apart: &str) -> u32 {
        let (head, body, _) = self.net.client.fetch(rsm_net::Request::navigate(Url::parse(url).unwrap())).collect().unwrap();
        let mut key = SiteKey::for_url(&head.url, true);
        key.site.push_str(apart);
        let options = PageOptions { key, net: self.net.clone(), width: 320, height: 200, scale: 1.0, zoom: 1.0, visible: true };
        let page = self.p.create_page(options).unwrap();
        let doc = self.p.load_document(page, &head, String::new(), 1).unwrap();
        assert!(self.p.document_data(page, doc, &body));
        self.p.document_end(page, doc, None);
        page
    }

    /// Bombea hasta que se cumpla `done`. El plazo solo protege de un cuelgue.
    fn until(&mut self, what: &str, mut done: impl FnMut(&Processes, &[PageEvent]) -> bool) {
        let end = Instant::now() + Duration::from_secs(60);
        while !done(&self.p, &self.events) {
            assert!(Instant::now() < end, "{what}: {:?} {:?}", self.p.violations, self.events);
            self.p.wait(Duration::from_millis(20));
            let mut out = Vec::new();
            self.p.poll(&mut out);
            self.events.extend(out);
        }
    }

    fn title(&mut self, page: u32, title: &str) {
        self.until(title, |_, evs| evs.iter().any(|e| matches!(e, PageEvent::Title { page: p, title: t } if *p == page && t == title)));
    }

    fn key(&mut self, page: u32, key: u16) {
        self.p.input(page, InputEvent::Key { key, scancode: 0, pressed: true, repeat: false, mods: Modifiers::default() });
    }

    fn gone(&self, page: u32) -> bool {
        self.events.iter().any(|e| matches!(e, PageEvent::Gone { page: p, .. } if *p == page))
    }
}

fn channel_pages(path: &str, _: u16) -> &'static str {
    match path {
        "/oye" => {
            "<script>const c = new BroadcastChannel('c'); c.onmessage = e => { if (e.data === 'fin') document.title = 'oida'; }; \
             onkeydown = () => document.title = 'viva'; document.title = 'oye';</script>"
        }
        "/grita" => "<script>const c = new BroadcastChannel('c'); const s = 'x'.repeat(100000); setInterval(() => c.postMessage(s), 5);</script>",
        _ => "<script>new BroadcastChannel('c').postMessage('fin');</script>",
    }
}

/// Lo que un renderer manda por `BroadcastChannel` a otro que no recoge lo paga quien lo manda: se
/// expulsa a ese, y quien escuchaba sigue, con su cupo del canal devuelto.
#[test]
fn quien_inunda_un_canal_se_expulsa_y_no_quien_escucha() {
    let port = serve(channel_pages);
    let url = |path: &str| format!("http://127.0.0.1:{port}{path}");
    let mut b = Browser::new();
    let victim = b.open(&url("/oye"), "");
    b.title(victim, "oye");
    b.p.set_queue_limits(1 << 20, 64 << 20);
    b.p.set_delivery(victim, TestDelivery::Stalled);
    let flooder = b.open(&url("/grita"), "#grita");
    b.until("expulsion", |p, _| !p.violations.is_empty());
    b.until("aviso", |_, evs| evs.iter().any(|e| matches!(e, PageEvent::Gone { page, .. } if *page == flooder)));
    assert!(b.p.violations.iter().all(|v| v.contains("hace esperar")), "{:?}", b.p.violations);
    assert!(!b.gone(victim));
    assert_eq!(b.p.broadcast_pending(victim), 0, "lo descartado no queda pendiente de quien escuchaba");
    b.p.set_delivery(victim, TestDelivery::Normal);
    b.key(victim, 0x41);
    b.title(victim, "viva");
    b.open(&url("/fin"), "#fin");
    b.title(victim, "oida");
    assert_eq!(b.p.violations.len(), 1, "{:?}", b.p.violations);
}

fn window_pages(path: &str, _: u16) -> &'static str {
    match path {
        "/padre" => {
            "<iframe src=\"http://localhost:PUERTO/grita\"></iframe><script>let n = 0; onmessage = () => { if (!n++) document.title = 'oye'; }; \
             onkeydown = () => document.title = 'viva';</script>"
        }
        _ => "<script>const s = 'x'.repeat(100000); setInterval(() => parent.postMessage(s, '*'), 5);</script>",
    }
}

/// Lo mismo con `postMessage` desde un marco de otro sitio: cae el renderer del marco, no el de la
/// pagina que lo contiene.
#[test]
fn quien_inunda_con_post_message_se_expulsa_y_no_quien_recibe() {
    let port = serve(window_pages);
    let mut b = Browser::new();
    let victim = b.open(&format!("http://127.0.0.1:{port}/padre"), "");
    b.title(victim, "oye");
    b.p.set_queue_limits(1 << 20, 64 << 20);
    b.p.set_delivery(victim, TestDelivery::Stalled);
    b.until("expulsion", |p, _| !p.violations.is_empty());
    assert!(b.p.violations.iter().all(|v| v.contains("hace esperar")), "{:?}", b.p.violations);
    assert!(!b.gone(victim));
    b.p.set_delivery(victim, TestDelivery::Normal);
    b.key(victim, 0x41);
    b.title(victim, "viva");
    assert_eq!(b.p.violations.len(), 1, "{:?}", b.p.violations);
}

fn tree_pages(path: &str, _: u16) -> &'static str {
    match path {
        "/arbol" => {
            "<iframe src=\"http://localhost:PUERTO/mira\"></iframe><script>onmessage = e => document.title = e.data; \
             onkeydown = e => { if (e.key === 'a') { const f = document.createElement('iframe'); f.onload = () => document.title = 'puesto'; \
             f.src = '/uno'; document.body.append(f); } else { const f = document.querySelectorAll('iframe')[1]; \
             f.onload = () => document.title = 'movido'; f.src = '/dos'; } };</script>"
        }
        "/mira" => "<script>let n; setInterval(() => { if (parent.length !== n) parent.postMessage('marcos ' + (n = parent.length), '*'); }, 20);</script>",
        _ => "<p>nada</p>",
    }
}

/// Un arbol de marcos que no se admite no se da por dicho: se repite en el siguiente cambio aunque
/// para esa pagina no haya cambiado nada desde el que se perdio.
#[test]
fn un_arbol_de_marcos_no_admitido_se_repite() {
    let port = serve(tree_pages);
    let mut b = Browser::new();
    let top = b.open(&format!("http://127.0.0.1:{port}/arbol"), "");
    b.title(top, "marcos 1");
    let child = b.p.frame_pages(top)[0].0;
    b.p.set_delivery(child, TestDelivery::NoFrameTrees);
    b.key(top, 0x41);
    b.title(top, "puesto");
    b.p.set_delivery(child, TestDelivery::Normal);
    // Otro documento en el segundo marco: lo que sabe el primero del arbol no cambia.
    b.key(top, 0x42);
    b.title(top, "movido");
    b.title(top, "marcos 2");
    assert!(b.p.violations.is_empty(), "{:?}", b.p.violations);
}

/// Cada respuesta fija una cookie y quien se entera de ella la busca en seguida en
/// `document.cookie`; al final, otro documento escribe la suya. El titulo dice que falto.
fn reading_pages(path: &str, _: u16) -> &'static str {
    match path {
        // Cada respuesta del marco, de otro sitio y por tanto de otro proceso, es un turno del motor.
        "/lee" => {
            r#"<!DOCTYPE html><body><script>
const marco = document.createElement('iframe');
marco.src = 'http://localhost:PUERTO/eco';
const otra = () => marco.contentWindow.postMessage(0, '*');
const mira = () => { if (document.cookie.includes('x=1')) document.title = 'vista'; else setTimeout(mira, 10); };
let n = 0;
onmessage = () => {
  document.cookie;
  if (++n % 500 === 0) document.title = 'van ' + n;
  if (n < 3000) otra(); else mira();
};
marco.onload = otra;
document.body.appendChild(marco);
</script>"#
        }
        "/eco" => "<!DOCTYPE html><script>onmessage = e => parent.postMessage(e.data, '*')</script>",
        "/escribe" => "<!DOCTYPE html><body><script>document.cookie = 'x=1; path=/'</script>",
        _ => "",
    }
}

/// Leer `document.cookie` en cada tarea no cuesta mensajes mientras nada cambie: una pagina que lo
/// hace miles de veces no gasta su cupo. Y lo que cambie desde otro proceso lo ve sin que le
/// llegue ninguna otra cosa.
#[test]
fn reading_cookies_over_and_over_asks_only_after_a_change() {
    let port = serve(reading_pages);
    // Un cupo que no se repone: con un mensaje por lectura no llegaria.
    let mut b = Browser::with(|cfg| (cfg.message_burst, cfg.message_rate) = (1000, 0));
    let reader = b.open(&format!("http://127.0.0.1:{port}/lee"), "");
    for done in (500..=3000).step_by(500) {
        b.title(reader, &format!("van {done}"));
    }
    b.open(&format!("http://127.0.0.1:{port}/escribe"), "aparte");
    b.title(reader, "vista");
}

fn repeated_pages(path: &str, _: u16) -> &'static str {
    if path != "/mil" {
        return "";
    }
    r#"<!DOCTYPE html><body><script>
(async () => {
  document.cookie;
  for (let i = 0; i < 1000; i++) {
    await fetch('/nada?pon=v=' + i);
    if (document.cookie !== 'v=' + i) return document.title = 'en ' + i + ': ' + document.cookie;
    if (i % 50 === 49) document.title = 'van ' + (i + 1);
  }
})();
</script>"#
}

/// El aviso de que las cookies cambiaron sale antes que la cabecera de la respuesta que las cambio:
/// mil veces seguidas, lo que se lee en su `then` es lo de esa respuesta.
#[test]
fn a_thousand_responses_in_a_row_are_each_read_at_once() {
    let port = serve(repeated_pages);
    let mut b = Browser::new();
    let page = b.open(&format!("http://127.0.0.1:{port}/mil"), "");
    // De cincuenta en cincuenta: el plazo de cada espera es contra un cuelgue, no contra una maquina lenta.
    for done in (50..=1000).step_by(50) {
        b.title(page, &format!("van {done}"));
    }
}

fn sent_pages(path: &str, _: u16) -> &'static str {
    match path {
        "/obrero.js" => {
            "onmessage = () => { const x = new XMLHttpRequest(); x.open('GET', '/dime', false); x.send(); postMessage(x.responseText); };\
             postMessage('listo');"
        }
        "/obrero" => {
            r#"<!DOCTYPE html><body><script>
const w = new Worker('/obrero.js');
w.onmessage = e => {
  if (e.data === 'listo') { document.cookie = 'w=1; path=/'; w.postMessage(0); }
  else document.title = e.data.includes('w=1') ? 'obrero bien' : 'obrero ' + e.data;
};
</script>"#
        }
        "/dialogo" => "<!DOCTYPE html><body><script>onload = () => { document.cookie = 'd=1; path=/'; alert('ya'); };</script>",
        _ => "",
    }
}

/// Lo que un script escribe ya esta en la peticion de un worker al que avisa despues (con el
/// `XMLHttpRequest` sincrono, que la ventana no tiene) y en el navegador cuando el script se queda
/// parado en un dialogo.
#[test]
fn what_a_script_writes_is_sent_before_a_worker_or_a_wait_needs_it() {
    let port = serve(sent_pages);
    let mut b = Browser::new();
    let at = |path: &str| format!("http://127.0.0.1:{port}/{path}");
    let worker = b.open(&at("obrero"), "");
    b.title(worker, "obrero bien");
    let dialog = b.open(&at("dialogo"), "c");
    b.until("dialogo", |_, evs| evs.iter().any(|e| matches!(e, PageEvent::Dialog { page, .. } if *page == dialog)));
    // El script sigue parado en `alert`: lo que escribio ya esta en el navegador.
    assert!(b.net.client.cookies().all().iter().any(|c| c.name == "d"));
}

fn cookie_pages(path: &str, _: u16) -> &'static str {
    if path != "/vuelta" {
        return "";
    }
    r#"<!DOCTYPE html><body><script>
const mal = [];
const ve = c => { if (!document.cookie.split('; ').includes(c + '=1')) mal.push(c + ' en [' + document.cookie + ']'); };
document.cookie;
const luego = (etiqueta, c) => new Promise(fin => {
  const e = document.createElement(etiqueta);
  e.onload = e.onerror = () => { ve(c); fin(e); };
  e.src = '/nada?pon=' + c;
  document.body.appendChild(e);
});
fetch('/nada?pon=f').then(() => {
  ve('f');
  const x = new XMLHttpRequest();
  x.onload = async () => {
    ve('x');
    await luego('img', 'i');
    await luego('script', 's');
    const marco = await luego('iframe', 'm');
    marco.contentDocument.cookie = 'd=1';
    ve('d');
    document.title = 'vuelta ' + (mal.join(', ') || 'bien');
  };
  x.open('GET', '/nada?pon=x');
  x.send();
});
</script>"#
}

/// Un script lee en `document.cookie` lo que una respuesta acaba de fijar, sea cual sea el camino
/// por el que se entere de ella, y lo que acaba de escribir otro documento de su proceso.
#[test]
fn a_script_reads_the_cookies_of_a_response_as_soon_as_it_learns_of_it() {
    let port = serve(cookie_pages);
    let mut b = Browser::new();
    let page = b.open(&format!("http://127.0.0.1:{port}/vuelta"), "");
    b.until("vuelta", |_, evs| evs.iter().any(|e| matches!(e, PageEvent::Title { page: p, title } if *p == page && title.starts_with("vuelta "))));
    let got = b.events.iter().find_map(|e| match e {
        PageEvent::Title { title, .. } if title.starts_with("vuelta ") => Some(title.clone()),
        _ => None,
    });
    assert_eq!(got.as_deref(), Some("vuelta bien"));
}

fn area_pages(path: &str, _: u16) -> &'static str {
    if !path.starts_with("/area") {
        return "";
    }
    r#"<!DOCTYPE html><body><script>
let n = 0;
const corto = v => v && v.length > 20 ? v.length : v;
onstorage = e => {
  n++;
  document.title = ['ev', n, e.key, corto(e.oldValue), corto(e.newValue), e.url.split('/').pop(), e.storageArea === localStorage, e.isTrusted].join('|');
};
// Lee la copia del proceso hasta que tenga `k`: llega cuando el navegador lo cuenta.
function cuando(k, f) { localStorage.getItem(k) ? f() : setTimeout(cuando, 5, k, f); }
document.title = 'listo';
</script>"#
}

impl Browser {
    /// Dos pestanas de la misma area en renderers distintos.
    fn two_in_one_area(tune: impl FnOnce(&mut HostConfig)) -> (Browser, u32, u32) {
        let port = serve(area_pages);
        let mut b = Browser::with(tune);
        let one = b.open(&format!("http://127.0.0.1:{port}/area?a"), "");
        let two = b.open(&format!("http://127.0.0.1:{port}/area?b"), "aparte");
        b.title(one, "listo");
        b.title(two, "listo");
        (b, one, two)
    }

    fn eval(&mut self, page: u32, code: &str) {
        self.p.test_eval(page, code);
    }

    /// El primer titulo de `page` que empiece por `prefix`.
    fn answer(&mut self, page: u32, prefix: &str) -> String {
        let find = |evs: &[PageEvent]| {
            evs.iter().find_map(|e| match e {
                PageEvent::Title { page: p, title } if *p == page && title.starts_with(prefix) => Some(title.clone()),
                _ => None,
            })
        };
        self.until(prefix, |_, evs| find(evs).is_some());
        find(&self.events).unwrap_or_default()
    }
}

/// Lo que escribe un documento lo leen los de su area en otro proceso, que reciben el evento
/// `storage`; quien escribe, no.
#[test]
fn what_one_process_stores_the_others_of_its_area_hear_of() {
    let (mut b, one, two) = Browser::two_in_one_area(|_| {});
    b.eval(one, "localStorage.setItem('k', '1')");
    b.title(two, "ev|1|k||1|area?a|true|true");
    b.eval(two, "document.title = 'lee ' + localStorage.getItem('k'); localStorage.setItem('k', '2')");
    b.title(two, "lee 1");
    b.title(one, "ev|1|k|1|2|area?b|true|true");
    b.eval(one, "localStorage.removeItem('k')");
    b.title(two, "ev|2|k|2||area?a|true|true");
    b.eval(one, "localStorage.setItem('j', 'x'); localStorage.clear()");
    b.title(two, "ev|4||||area?a|true|true");
    // Quien escribio no oyo lo suyo: solo lo de `two`.
    b.eval(one, "setTimeout(() => document.title = 'oidos ' + n + ' ' + localStorage.length)");
    b.title(one, "oidos 1 0");
}

/// Dos procesos que escriben a la vez la misma clave acaban viendo lo mismo.
#[test]
fn two_processes_writing_at_once_end_with_the_same_value() {
    let (mut b, one, two) = Browser::two_in_one_area(|_| {});
    let write = |me: &str, other: &str| {
        format!(
            "onstorage = null; for (let i = 0; i < 300; i++) localStorage.setItem('k', '{me}' + i); localStorage.setItem('fin-{me}', '1'); \
             cuando('fin-{other}', () => {{ localStorage.setItem('tras-{me}', '1'); cuando('tras-{other}', () => document.title = 'queda ' + localStorage.getItem('k')); }});"
        )
    };
    b.eval(one, &write("a", "b"));
    b.eval(two, &write("b", "a"));
    let (seen_one, seen_two) = (b.answer(one, "queda "), b.answer(two, "queda "));
    assert_eq!(seen_one, seen_two);
    assert!(seen_one.ends_with("299"), "{seen_one}");
}

/// Dos escrituras que caben cada una pero no juntas: la que el navegador rechaza se deshace en el
/// proceso que la hizo, y los dos quedan con lo que el navegador guarda.
#[test]
fn a_write_over_the_quota_between_two_processes_is_undone_where_it_was_made() {
    let (mut b, one, two) = Browser::two_in_one_area(|_| {});
    let write = |me: &str, other: &str| {
        format!(
            "onstorage = null; localStorage.setItem('{me}', 'x'.repeat(3 << 20)); localStorage.setItem('fin-{me}', '1'); \
             cuando('fin-{other}', () => {{ localStorage.setItem('tras-{me}', '1'); \
             cuando('tras-{other}', () => document.title = 'quedan ' + ['a', 'b'].filter(k => localStorage.getItem(k)).join()); }});"
        )
    };
    // Las dos ordenes salen antes de que el navegador atienda ninguna escritura.
    b.eval(one, &write("a", "b"));
    b.eval(two, &write("b", "a"));
    let (seen_one, seen_two) = (b.answer(one, "quedan "), b.answer(two, "quedan "));
    assert_eq!(seen_one, seen_two);
    assert!(seen_one == "quedan a" || seen_one == "quedan b", "{seen_one}");
}

/// Al borrar los datos, las copias de los procesos se vacian; lo que escribe una pagina al cerrarse
/// llega a las demas, y una congelada se pone al dia sin eventos.
#[test]
fn clearing_closing_and_freezing_keep_every_copy_up_to_date() {
    let (mut b, one, two) = Browser::two_in_one_area(|_| {});
    b.eval(one, "localStorage.setItem('k', '1')");
    b.title(two, "ev|1|k||1|area?a|true|true");

    b.net.storage.clear_origins(|_| true);
    // El borrado sale en la siguiente vuelta, delante de la orden de despues.
    let mut out = Vec::new();
    b.p.poll(&mut out);
    b.events.extend(out);
    b.eval(two, "document.title = 'borrado ' + localStorage.length + ' ' + n");
    b.title(two, "borrado 0 1");

    b.p.freeze(two);
    b.until("congelada", |_, evs| evs.iter().any(|e| matches!(e, PageEvent::Frozen { page, ok: true } if *page == two)));
    b.eval(one, "localStorage.setItem('k', 'mientras'); onpagehide = () => localStorage.setItem('adios', 'si'); document.title = 'puesto'");
    b.title(one, "puesto");
    b.p.set_visible(two, true);
    b.p.thaw(two);
    b.eval(two, "setTimeout(() => document.title = 'vuelve ' + localStorage.getItem('k') + ' ' + n)");
    b.title(two, "vuelve mientras 1");

    b.p.close_page(one);
    b.title(two, "ev|2|adios||si|area?a|true|true");
}

/// El que mas escribe sin saltarse su cupo de bytes (claves de 4 MiB una tras otra) no hace que el
/// navegador expulse a nadie, y todo llega.
#[test]
fn the_heaviest_writer_that_keeps_to_its_budget_is_not_expelled() {
    let (mut b, one, two) = Browser::two_in_one_area(|_| {});
    b.eval(one, "const v = 'x'.repeat(4 << 20); for (let i = 0; i < 40; i++) { localStorage.setItem('k', v.slice(i)); }");
    // De cinco en cinco: el plazo de cada espera es contra un cuelgue, no contra una maquina lenta.
    for done in (5..=40).step_by(5) {
        b.answer(two, &format!("ev|{done}|k|"));
    }
    assert!(b.p.violations.is_empty() && !b.gone(one) && !b.gone(two), "{:?}", b.p.violations);
    b.eval(two, "document.title = 'largo ' + localStorage.getItem('k').length");
    b.title(two, &format!("largo {}", (4 << 20) - 39));
}

fn area_of_tab(path: &str, _: u16) -> &'static str {
    match path {
        // La pestana: escribe, pone un marco de su origen y atiende lo que el escriba.
        "/pestana" => {
            r#"<!DOCTYPE html><body><script>
let oidos = [];
sessionStorage.setItem('arriba', 'si');
onstorage = e => oidos.push([e.key, e.newValue, e.storageArea === sessionStorage].join());
onmessage = e => setTimeout(function espera() {
  if (!oidos.length) return setTimeout(espera, 5);
  document.title = ['hecho', e.data, sessionStorage.getItem('marco'), oidos.join(';')].join('|');
}, 0);
document.body.appendChild(document.createElement('iframe')).src = '/marco';
</script>"#
        }
        "/marco" => {
            r#"<script>let n = 0; onstorage = () => n++;
const antes = sessionStorage.getItem('arriba');
sessionStorage.setItem('marco', 'tambien');
parent.postMessage(antes + ',' + n, '*');</script>"#
        }
        "/otra" => "<script>document.title = 'otra ' + sessionStorage.length</script>",
        // Escribe al irse; `/llega` lo lee al cargar.
        "/sale" => {
            "<script>onpagehide = () => { sessionStorage.setItem('s', 'sesion'); localStorage.setItem('l', 'local') }; document.title = 'puesto'</script>"
        }
        "/llega" => "<script>document.title = ['llega', sessionStorage.getItem('s'), localStorage.getItem('l')].join(' ')</script>",
        _ => "",
    }
}

impl Browser {
    /// Abre `url` en una pestana con su `sessionStorage`.
    fn open_tab(&mut self, url: &str, apart: &str) -> u32 {
        let mut key = SiteKey::for_url(&Url::parse(url).unwrap(), true);
        key.site.push_str(apart);
        let options = PageOptions { key, net: self.net.clone(), width: 320, height: 200, scale: 1.0, zoom: 1.0, visible: true };
        let page = self.p.create_page(options).unwrap();
        self.p.set_session_storage(page, Arc::new(LocalStorage::new()));
        self.load(page, url);
        page
    }

    fn load(&mut self, page: u32, url: &str) {
        let (head, body, _) = self.net.client.fetch(rsm_net::Request::navigate(Url::parse(url).unwrap())).collect().unwrap();
        let doc = self.p.load_document(page, &head, String::new(), 1).unwrap();
        assert!(self.p.document_data(page, doc, &body));
        self.p.document_end(page, doc, None);
    }
}

/// Los documentos de una pestana con el mismo origen comparten `sessionStorage`, tambien en marcos,
/// con su evento; otra pestana no lo ve.
#[test]
fn the_frames_of_a_tab_share_its_session_storage() {
    let port = serve(area_of_tab);
    let url = |path: &str| format!("http://127.0.0.1:{port}{path}");
    let mut b = Browser::new();
    let tab = b.open_tab(&url("/pestana"), "");
    // El marco leyo lo de arriba sin oir lo suyo; la pestana lee lo del marco y recibe su evento.
    b.title(tab, "hecho|si,0|tambien|marco,tambien,true");
    let other = b.open_tab(&url("/otra"), "aparte");
    b.title(other, "otra 0");
}

/// Lo que un documento escribe al irse lo ve el que llega, aunque su contexto saliera antes.
#[test]
fn what_a_document_writes_while_leaving_is_there_for_the_next_one() {
    let port = serve(area_of_tab);
    let mut b = Browser::new();
    let tab = b.open_tab(&format!("http://127.0.0.1:{port}/sale"), "");
    b.title(tab, "puesto");
    b.load(tab, &format!("http://127.0.0.1:{port}/llega"));
    b.title(tab, "llega sesion local");
}

/// Un proceso que no lee no paga los cambios que otro provoca: se expulsa a quien escribe, y lo que
/// el navegador ya aplico le llega igual.
#[test]
fn a_process_that_does_not_read_does_not_pay_for_what_another_stores() {
    let port = serve(area_pages);
    let mut b = Browser::new();
    let origin = format!("http://127.0.0.1:{port}");
    let one = b.open(&format!("{origin}/area?a"), "");
    let two = b.open(&format!("{origin}/area?b"), "aparte");
    b.title(one, "listo");
    b.title(two, "listo");
    b.p.set_queue_limits(1 << 20, 64 << 20);
    b.p.set_delivery(two, TestDelivery::Stalled);
    b.eval(one, "for (let i = 10; i < 25; i++) localStorage.setItem('k', i + 'x'.repeat(100000));");
    b.until("expulsion", |p, _| !p.violations.is_empty());
    b.until("aviso", |_, evs| evs.iter().any(|e| matches!(e, PageEvent::Gone { page, .. } if *page == one)));
    assert!(b.p.violations.iter().all(|v| v.contains("hace esperar")), "{:?}", b.p.violations);
    assert!(!b.gone(two));
    let stored = b.net.storage.area("http://127.0.0.1", &origin);
    let last: u32 = stored[0].1[..2].parse().unwrap();
    b.p.set_delivery(two, TestDelivery::Normal);
    b.eval(two, "setTimeout(() => document.title = 'queda ' + localStorage.getItem('k').slice(0, 2) + ' ' + n)");
    // Tambien lo que esperaba a cargo del expulsado: un evento por cada escritura que llego.
    b.answer(two, "queda ");
    b.title(two, &format!("queda {last} {}", last - 9));
    assert_eq!(b.p.violations.len(), 1, "{:?}", b.p.violations);
}

/// Los cambios seguidos de una clave que esperan a un proceso sin evento que dar (su pagina esta
/// congelada) se funden en el ultimo: quien escribe mucho no llega a hacer esperar demasiado.
#[test]
fn what_waits_for_a_frozen_document_is_only_the_last_value() {
    let (mut b, one, two) = Browser::two_in_one_area(|_| {});
    b.p.freeze(two);
    b.until("congelada", |_, evs| evs.iter().any(|e| matches!(e, PageEvent::Frozen { page, ok: true } if *page == two)));
    b.p.set_queue_limits(1 << 20, 64 << 20);
    b.p.set_delivery(two, TestDelivery::Stalled);
    b.eval(one, "for (let i = 10; i < 50; i++) localStorage.setItem('k', i + 'x'.repeat(100000)); document.title = 'escrito';");
    b.title(one, "escrito");
    assert!(b.p.violations.is_empty() && !b.gone(one), "{:?}", b.p.violations);
    assert!(b.p.queued_total() < 300 << 10, "{}", b.p.queued_total());
    b.p.set_delivery(two, TestDelivery::Normal);
    b.p.set_visible(two, true);
    b.p.thaw(two);
    b.eval(two, "setTimeout(() => document.title = 'vuelve ' + localStorage.getItem('k').slice(0, 2) + ' ' + n)");
    b.title(two, "vuelve 49 0");
}
