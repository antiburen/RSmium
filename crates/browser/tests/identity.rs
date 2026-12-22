//! Identidad de extremo a extremo con procesos reales: con cada `--ua` la cabecera `User-Agent`
//! de la navegacion, de `fetch` y de la carga de un worker, y `navigator.userAgent` y
//! `appVersion` de la pagina y del worker dicen lo mismo, y tambien sin opciones; la pagina ve un
//! `window.chrome` de Chrome por defecto (`app`, `loadTimes` y `csi`, sin `runtime`; el worker
//! no lo tiene), y `--window-chrome=no` lo quita.
//!
//! El mismo binario de prueba hace de renderer (`engine_child_entry`).
#![forbid(unsafe_code)]

use rsm_net::{Client, Config, Request};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey};
use rsmium::identity::{ClientHints, UaVariant, net_client_hints, platform_version, renderer_env};
use rsmium::storage::LocalStorage;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[test]
fn engine_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::renderer::child_main(rsmium::renderer::ENGINE);
    }
}

/// `navigator.userAgentData` y sus valores de alta entropia, o `no` si no existe.
const UAD: &str = "const uad = async () => { const u = navigator.userAgentData; if (!u) return 'no';
  const h = await u.getHighEntropyValues(['fullVersionList', 'platformVersion', 'architecture', 'bitness', 'uaFullVersion', 'model', 'wow64', 'formFactors', 'otra']);
  return JSON.stringify(u) + '|' + JSON.stringify(h) + '|' + Object.prototype.toString.call(u); };";

const PAGE: &str = "<!DOCTYPE html><title>espera</title><script src=/uad.js></script><script>
uad().then(d => {
  const yo = { ua: navigator.userAgent, av: navigator.appVersion, chrome: typeof window.chrome === 'object' ? JSON.stringify(window.chrome) : 'no', uad: d };
  fetch('/eco').then(r => r.text()).then(() => {
    const w = new Worker('/w.js');
    // El resultado no cabe en un titulo: va al servidor y el titulo solo avisa.
    w.onmessage = e => fetch('/fin?' + encodeURIComponent(JSON.stringify({ yo, worker: e.data }))).then(() => { document.title = 'hecho'; });
    w.onerror = () => { document.title = 'error del worker'; };
  });
});
</script>";

const WORKER: &str = "importScripts('/uad.js'); fetch('/eco-worker').then(uad).then(d => postMessage({ ua: navigator.userAgent, av: navigator.appVersion, chrome: typeof self.chrome, uad: d }));";

/// Ruta, `User-Agent` y `Sec-CH-UA|Sec-CH-UA-Platform-Version` (vacias si no vinieron) de cada
/// peticion que recibe el servidor. La pagina pide la version de la plataforma con `Accept-CH`.
type Log = Arc<Mutex<Vec<(String, String, String)>>>;

/// Servidor en 127.0.0.1 que apunta la ruta y el `User-Agent` de cada peticion.
fn server() -> (String, Log) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
    let log: Log = Arc::default();
    let log2 = log.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let log = log2.clone();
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
                let header = |name: &str| {
                    req.lines()
                        .find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()))
                        .unwrap_or_default()
                };
                let ch = format!("{}|{}", header("sec-ch-ua"), header("sec-ch-ua-platform-version"));
                log.lock().unwrap().push((path.clone(), header("user-agent"), ch));
                let (ty, body) = match path.as_str() {
                    "/" => ("text/html; charset=utf-8", PAGE),
                    "/w.js" => ("text/javascript", WORKER),
                    "/uad.js" => ("text/javascript", UAD),
                    _ => ("text/plain", "ok"),
                };
                let accept_ch = if path == "/" { "Accept-CH: Sec-CH-UA-Platform-Version\r\n" } else { "" };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ty}\r\nContent-Length: {}\r\n{accept_ch}Connection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(body.as_bytes());
            });
        }
    });
    (base, log)
}

/// Carga la pagina con esta identidad y devuelve el titulo final y lo que vio el servidor.
fn run(ua: Option<UaVariant>, window_chrome: Option<bool>, hints: Option<ClientHints>) -> (String, Vec<(String, String, String)>) {
    let (base, log) = server();
    let user_agent = ua.map_or_else(rsm_net::default_user_agent, UaVariant::user_agent);
    let client = Client::new(Config { incognito: true, user_agent, client_hints: hints.map(net_client_hints), ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    let net = NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: true };
    let cfg = HostConfig {
        launch_args: ["engine_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        launch_env: renderer_env(ua, window_chrome, hints),
        log_console: true,
        ..HostConfig::default()
    };
    let fonts = Arc::new(FontShare::system());
    let mut p = Processes::new(cfg, fonts, Arc::new(|| {}));
    let url = format!("{base}/");
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(&url).unwrap())).collect().unwrap();
    let page = p
        .create_page(PageOptions { key: SiteKey::for_url(&head.url, true), net: net.clone(), width: 400, height: 300, scale: 1.0, zoom: 1.0, visible: true })
        .unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, &body));
    p.document_end(page, doc, None);
    let end = Instant::now() + Duration::from_secs(60);
    let mut title = String::new();
    while title != "hecho" && Instant::now() < end {
        let mut out = Vec::new();
        p.poll(&mut out);
        for e in out {
            if let PageEvent::Title { title: t, .. } = e {
                title = t;
            }
        }
        p.wait(Duration::from_millis(30));
    }
    assert_eq!(title, "hecho", "titulo {title:?}; consola: {:#?}", p.console(page));
    let seen = log.lock().unwrap().clone();
    let fin = seen.iter().find_map(|(p, _, _)| p.strip_prefix("/fin?")).map(percent_decode).unwrap_or_default();
    (format!("{title} {fin}"), seen)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

/// Lo que debe dar `uad()` en la pagina y en el worker con estas marcas.
fn expected_uad(hints: Option<ClientHints>) -> String {
    let Some(h) = hints else { return "no".into() };
    let list = |full: bool| {
        let v: Vec<String> = h.brands().iter().map(|(b, m, f)| format!("{{\"brand\":\"{b}\",\"version\":\"{}\"}}", if full { f } else { m })).collect();
        format!("[{}]", v.join(","))
    };
    let low = format!("\"brands\":{},\"mobile\":false,\"platform\":\"Windows\"", list(false));
    let high = format!(
        "{{{low},\"fullVersionList\":{},\"platformVersion\":\"{}\",\"architecture\":\"x86\",\"bitness\":\"64\",\"uaFullVersion\":\"{}.0.0.0\",\"model\":\"\",\"wow64\":false,\"formFactors\":[\"Desktop\"]}}",
        list(true),
        platform_version(),
        rsm_net::CHROME_MAJOR
    );
    format!("{{{low}}}|{high}|[object NavigatorUAData]")
}

fn check(ua: Option<UaVariant>, window_chrome: Option<bool>, hints: Option<ClientHints>, page_ua: &str, chrome: &str) {
    let (title, seen) = run(ua, window_chrome, hints);
    let net_ua = ua.map_or_else(rsm_net::default_user_agent, UaVariant::user_agent);
    // Las de baja entropia en todas; la version de la plataforma (alta entropia) solo despues de
    // que la pagina la pidiera con `Accept-CH`: no en su propia navegacion.
    let want_ch = |path: &str| {
        let low = hints.map(ClientHints::header).unwrap_or_default();
        let pv = if hints.is_some() && path != "/" { format!("\"{}\"", platform_version()) } else { String::new() };
        format!("{low}|{pv}")
    };
    // La red: la navegacion, el `fetch` de la pagina, el script del worker y su `fetch`.
    for (path, u, c) in &seen {
        assert_eq!((u.as_str(), c.as_str()), (net_ua.as_str(), want_ch(path).as_str()), "{path}");
    }
    for path in ["/", "/eco", "/w.js", "/eco-worker"] {
        let got: Vec<&str> = seen.iter().filter(|(p, _, _)| p == path).map(|(_, u, _)| u.as_str()).collect();
        assert_eq!(got, vec![net_ua.as_str()], "{path}: {seen:?}");
    }
    let av = page_ua.strip_prefix("Mozilla/").unwrap_or(page_ua);
    let uad = expected_uad(hints).replace('\\', "\\\\").replace('"', "\\\"");
    let chrome = chrome.replace('\\', "\\\\").replace('"', "\\\"");
    let want = format!(
        "hecho {{\"yo\":{{\"ua\":\"{page_ua}\",\"av\":\"{av}\",\"chrome\":\"{chrome}\",\"uad\":\"{uad}\"}},\"worker\":{{\"ua\":\"{page_ua}\",\"av\":\"{av}\",\"chrome\":\"undefined\",\"uad\":\"{uad}\"}}}}"
    );
    assert_eq!(title, want);
}

/// Con `--ua`, todas las superficies dicen lo mismo, sea cual sea la variante.
#[test]
fn every_surface_says_the_same_user_agent() {
    for v in [UaVariant::Chrome, UaVariant::Own, UaVariant::Minimal, UaVariant::Hybrid] {
        let ua = v.user_agent();
        check(Some(v), Some(false), None, &ua, "no");
    }
}

/// `JSON.stringify(window.chrome)` en Chrome fuera de las extensiones: las funciones no salen,
/// `app` si.
const CHROME_JSON: &str = r#"{"app":{"isInstalled":false,"InstallState":{"DISABLED":"disabled","INSTALLED":"installed","NOT_INSTALLED":"not_installed"},"RunningState":{"CANNOT_RUN":"cannot_run","READY_TO_RUN":"ready_to_run","RUNNING":"running"}}}"#;

/// `--window-chrome=si`: el `window.chrome` de Chrome en la ventana, nada en el worker.
#[test]
fn window_chrome_is_chromes() {
    let ua = UaVariant::Chrome.user_agent();
    check(Some(UaVariant::Chrome), Some(true), None, &ua, CHROME_JSON);
}

/// Sin opciones, la red y la pagina dicen el mismo agente de Chrome, con la misma version (antes
/// la red decia 143 y `navigator` 140), y la ventana tiene el `window.chrome` de Chrome.
#[test]
fn defaults_are_coherent() {
    assert_eq!(rsm_net::default_user_agent(), rsm_webapi::USER_AGENT);
    assert!(rsm_webapi::USER_AGENT.contains(&format!(" Chrome/{}.0.0.0 ", rsm_net::CHROME_MAJOR)));
    check(None, None, None, rsm_webapi::USER_AGENT, CHROME_JSON);
}

/// `--client-hints`: las cabeceras de baja entropia en cada peticion y `navigator.userAgentData`
/// con las mismas marcas en la pagina y en el worker, junto al agente hibrido.
#[test]
fn client_hints_match_everywhere() {
    let ua = UaVariant::Hybrid.user_agent();
    for h in [ClientHints::Own, ClientHints::WithChromium] {
        check(Some(UaVariant::Hybrid), None, Some(h), &ua, CHROME_JSON);
    }
}
