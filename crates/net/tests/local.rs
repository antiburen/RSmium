//! Pruebas con servidores locales propios sobre `std::net`, incluidas respuestas hostiles.
#![forbid(unsafe_code)]

use rsm_net::*;
use rsm_url::{Site, Url};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Peticion recibida por el servidor de pruebas.
#[derive(Debug, Clone)]
struct Req {
    head: String,
    body: Vec<u8>,
}

impl Req {
    fn line(&self) -> &str {
        self.head.lines().next().unwrap_or("")
    }
    fn header(&self, name: &str) -> Option<String> {
        self.head.lines().skip(1).find_map(|l| {
            let (n, v) = l.split_once(':')?;
            n.eq_ignore_ascii_case(name).then(|| v.trim().to_string())
        })
    }
}

fn read_req(s: &mut TcpStream) -> Option<Req> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(1) => buf.push(b[0]),
            _ => return None,
        }
        if buf.len() == 1 && buf[0] == 0x16 {
            // ClientHello de TLS contra un servidor en claro: se corta.
            return None;
        }
        if buf.len() > 1 << 20 {
            return None;
        }
    }
    let head = String::from_utf8_lossy(&buf).to_string();
    let len = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
    let mut body = vec![0u8; len];
    s.read_exact(&mut body).ok()?;
    Some(Req { head, body })
}

type Handler = dyn Fn(&mut TcpStream, &Req, usize) -> bool + Send + Sync;

struct Server {
    addr: SocketAddr,
    reqs: Arc<Mutex<Vec<Req>>>,
    conns: Arc<AtomicUsize>,
}

impl Server {
    fn url(&self, path: &str) -> Url {
        Url::parse(&format!("http://{}{}", self.addr, path)).unwrap()
    }
    fn count(&self) -> usize {
        self.reqs.lock().unwrap().len()
    }
}

/// Servidor HTTP/1.1: `handler(stream, req, indice)` responde; devuelve si mantener la conexion.
fn serve(handler: impl Fn(&mut TcpStream, &Req, usize) -> bool + Send + Sync + 'static) -> Server {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let reqs = Arc::new(Mutex::new(Vec::new()));
    let conns = Arc::new(AtomicUsize::new(0));
    let handler: Arc<Handler> = Arc::new(handler);
    let (r2, c2) = (reqs.clone(), conns.clone());
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            c2.fetch_add(1, Ordering::SeqCst);
            let (h, r) = (handler.clone(), r2.clone());
            std::thread::spawn(move || {
                while let Some(req) = read_req(&mut s) {
                    let idx = {
                        let mut g = r.lock().unwrap();
                        g.push(req.clone());
                        g.len() - 1
                    };
                    if !h(&mut s, &req, idx) {
                        break;
                    }
                }
            });
        }
    });
    Server { addr, reqs, conns }
}

fn respond(s: &mut TcpStream, status: &str, headers: &[(&str, &str)], body: &[u8]) -> bool {
    let mut out = format!("HTTP/1.1 {status}\r\n");
    for (n, v) in headers {
        out.push_str(&format!("{n}: {v}\r\n"));
    }
    out.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    let mut data = out.into_bytes();
    data.extend_from_slice(body);
    s.write_all(&data).is_ok()
}

fn client() -> Client {
    Client::new(Config { response_timeout: Duration::from_secs(5), read_timeout: Duration::from_secs(5), ..Config::default() }).unwrap()
}

/// Cliente que ya autorizo HTTP en 127.0.0.1.
fn http_client() -> Client {
    let c = client();
    c.allow_http("127.0.0.1");
    c
}

/// Peticion de una pagina de `doc` a `url`, como las de sus subrecursos en una red local.
fn from_page(url: Url, doc: &Url, top: &Url) -> Request {
    let mut r = Request::subresource(url, doc, Destination::Empty, Site::from_url(top));
    r.initiator_address_space = AddressSpace::Local;
    r
}

/// Espera a que un `preconnect` acabe (el plazo solo evita que la prueba se cuelgue).
fn prepared(p: Preconnect) {
    assert!(p.wait(Duration::from_secs(60)), "el preconnect no acaba");
}

/// Origenes que aceptan TCP y no negocian: sus `preconnect` van en hilos propios, seis como mucho,
/// una peticion normal sale aun con un solo hilo de red, y cortarlos termina la negociacion.
#[test]
fn stalled_preconnects_are_bounded_and_do_not_hold_up_requests() {
    let srv = serve(|s, _, _| respond(s, "200 OK", &[], b"hola"));
    // Un plazo que la prueba no alcanza: lo que acabe, acaba porque no se hizo o porque se corta.
    let c = Client::new(Config { max_workers: 1, preconnect_timeout: Duration::from_secs(600), ..Config::default() }).unwrap();
    c.allow_http("127.0.0.1");
    let page = srv.url("/");
    let stalled: Vec<(TcpListener, Preconnect)> = (0..8)
        .map(|_| {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = Url::parse(&format!("https://{}/", l.local_addr().unwrap())).unwrap();
            let p = c.preconnect(from_page(url, &page, &page), false);
            (l, p)
        })
        .collect();
    assert_eq!(stalled.iter().filter(|(_, p)| p.is_done()).count(), 2, "los que no caben no se encolan");
    let (_, body, _) = c.fetch(from_page(srv.url("/a"), &page, &page)).collect().unwrap();
    assert_eq!(body, b"hola");
    assert_eq!(stalled.iter().filter(|(_, p)| !p.is_done()).count(), 6, "los demas siguen a la espera");
    for (_, p) in stalled {
        p.cancel();
        prepared(p);
    }
}

/// Una pestana con muchas peticiones que no acaban no deja sin hilos de red a las demas ni a los
/// documentos: las que no caben esperan sin enviarse.
#[test]
fn a_tab_cannot_take_all_the_request_threads() {
    let (free, arrived) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
    let (f, a) = (free.clone(), arrived.clone());
    let srv = serve(move |s, req, _| {
        if req.line().contains("/larga") {
            a.fetch_add(1, Ordering::SeqCst);
            // Hasta que la prueba la suelta (el plazo solo evita que se cuelgue).
            let end = Instant::now() + Duration::from_secs(60);
            while !f.load(Ordering::SeqCst) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        respond(s, "200 OK", &[], b"ok")
    });
    // 16 hilos: una pestana usa 8 como mucho, todas juntas 15.
    let c = Client::new(Config { max_workers: 16, max_connections_per_host: 64, ..Config::default() }).unwrap();
    c.allow_http("127.0.0.1");
    let page = srv.url("/");
    let get = |path: &str| from_page(srv.url(path), &page, &page);
    let long = |tab: u64, n: usize| (0..n).map(|i| c.fetch_for(tab, get(&format!("/larga?{tab}-{i}")))).collect::<Vec<_>>();
    let mut first = long(1, 30);
    c.fetch_for(9, get("/a")).collect().unwrap();
    c.fetch(get("/b")).collect().unwrap();
    assert!(arrived.load(Ordering::SeqCst) <= 8, "{arrived:?}");
    // Con varias pestanas llenas, los documentos siguen teniendo sitio.
    let others = [long(2, 10), long(3, 10)];
    c.fetch(get("/c")).collect().unwrap();
    assert!(arrived.load(Ordering::SeqCst) <= 15, "{arrived:?}");
    // Lo cancelado que aun esperaba sale sin hueco propio.
    let waiting = first.split_off(20);
    waiting.iter().for_each(|w| w.canceller().cancel());
    c.fetch(get("/d")).collect().unwrap();
    for w in waiting {
        assert!(matches!(w.collect(), Err(NetError::Cancelled)));
    }
    assert!(arrived.load(Ordering::SeqCst) <= 15, "{arrived:?}");
    free.store(true, Ordering::SeqCst);
    for r in first.into_iter().chain(others.into_iter().flatten()) {
        r.collect().unwrap();
    }
}

#[test]
fn preconnect_opens_one_connection_that_the_request_reuses() {
    let srv = serve(|s, _, _| respond(s, "200 OK", &[], b"hola"));
    let c = http_client();
    let page = srv.url("/");
    prepared(c.preconnect(from_page(srv.url("/"), &page, &page), false));
    prepared(c.preconnect(from_page(srv.url("/"), &page, &page), false));
    assert_eq!(srv.count(), 0, "preconnect no envia peticiones");
    let (_, body, _) = c.fetch(from_page(srv.url("/a"), &page, &page)).collect().unwrap();
    assert_eq!(body, b"hola");
    assert_eq!(srv.conns.load(Ordering::SeqCst), 1);
}

/// Las conexiones con y sin credenciales no se comparten, y el preflight va por la de sin ellas.
#[test]
fn connections_with_and_without_credentials_are_not_shared() {
    let srv = serve(|s, _, _| {
        let cors =
            [("Access-Control-Allow-Origin", "http://pagina.test"), ("Access-Control-Allow-Credentials", "true"), ("Access-Control-Allow-Headers", "x-a")];
        respond(s, "200 OK", &cors, b"")
    });
    let c = http_client();
    let page = Url::parse("http://pagina.test/").unwrap();
    let get = |path: &str, credentials, header: bool| {
        let mut r = from_page(srv.url(path), &page, &page);
        r.mode = Mode::Cors;
        r.credentials = credentials;
        if header {
            r.headers.append("x-a", "1");
        }
        c.fetch(r).collect().unwrap();
    };
    get("/a", CredentialsMode::Omit, false);
    get("/b", CredentialsMode::Include, false);
    assert_eq!(srv.conns.load(Ordering::SeqCst), 2);
    // El preflight va por la conexion sin credenciales y la peticion por la de con ellas.
    get("/c", CredentialsMode::Include, true);
    assert_eq!((srv.count(), srv.conns.load(Ordering::SeqCst)), (4, 2));
}

/// La conexion del preflight sirve para la peticion que va detras: sin cuerpo (204) o con uno
/// pequeno, que se lee. Con uno grande se cierra, sin leerlo entero.
#[test]
fn the_preflight_connection_is_reused() {
    for (status, length, connections) in [("204 No Content", 0, 1), ("200 OK", 2, 1), ("200 OK", 4096, 1), ("200 OK", 4097, 2)] {
        let srv = serve(move |s, req, _| {
            let cors = [("Access-Control-Allow-Origin", "http://pagina.test"), ("Access-Control-Allow-Headers", "x-a")];
            if req.line().starts_with("OPTIONS") {
                return respond(s, status, &cors, &vec![b'x'; length]);
            }
            respond(s, "200 OK", &cors, b"ok")
        });
        let page = Url::parse("http://pagina.test/").unwrap();
        let mut r = from_page(srv.url("/a"), &page, &page);
        r.mode = Mode::Cors;
        r.credentials = CredentialsMode::Omit;
        r.headers.append("x-a", "1");
        let (_, body, _) = http_client().fetch(r).collect().unwrap();
        assert_eq!(body, b"ok");
        assert_eq!((srv.count(), srv.conns.load(Ordering::SeqCst)), (2, connections), "{status} {length}");
    }
}

/// Un preflight que anuncia un cuerpo pequeno y no lo manda no retiene la peticion que va detras:
/// se suelta su conexion y esa va por otra.
#[test]
fn a_preflight_body_that_never_arrives_does_not_hold_the_request() {
    let srv = serve(|s, req, _| {
        let cors = [("Access-Control-Allow-Origin", "http://pagina.test"), ("Access-Control-Allow-Headers", "x-a")];
        if !req.line().starts_with("OPTIONS") {
            return respond(s, "200 OK", &cors, b"ok");
        }
        let head: String = cors.iter().map(|(n, v)| format!("{n}: {v}\r\n")).collect();
        s.write_all(format!("HTTP/1.1 200 OK\r\n{head}Content-Length: 2\r\n\r\n").as_bytes()).unwrap();
        // Calla hasta que el cliente cierre. El tope solo evita que la prueba se cuelgue si vuelve a
        // esperar: entonces manda el cuerpo y la peticion va por esta misma conexion.
        s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        match s.read(&mut [0]) {
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => s.write_all(b"ok").is_ok(),
            _ => false,
        }
    });
    let patient = Duration::from_secs(600);
    let c = Client::new(Config { response_timeout: patient, read_timeout: patient, ..Config::default() }).unwrap();
    c.allow_http("127.0.0.1");
    let page = Url::parse("http://pagina.test/").unwrap();
    let mut r = from_page(srv.url("/a"), &page, &page);
    r.mode = Mode::Cors;
    r.credentials = CredentialsMode::Omit;
    r.headers.append("x-a", "1");
    let (_, body, _) = c.fetch(r).collect().unwrap();
    assert_eq!(body, b"ok");
    assert_eq!((srv.count(), srv.conns.load(Ordering::SeqCst)), (2, 2));
}

#[test]
fn a_preconnect_without_credentials_serves_only_requests_without_them() {
    let srv = serve(|s, _, _| {
        let cors = [("Access-Control-Allow-Origin", "http://pagina.test"), ("Access-Control-Allow-Credentials", "true")];
        respond(s, "200 OK", &cors, b"")
    });
    let c = http_client();
    let page = Url::parse("http://pagina.test/").unwrap();
    let request = |path: &str, credentials| {
        let mut r = from_page(srv.url(path), &page, &page);
        r.mode = Mode::Cors;
        r.credentials = credentials;
        r
    };
    prepared(c.preconnect(request("/", CredentialsMode::SameOrigin), false));
    c.fetch(request("/a", CredentialsMode::Omit)).collect().unwrap();
    assert_eq!(srv.conns.load(Ordering::SeqCst), 1);
    c.fetch(request("/b", CredentialsMode::Include)).collect().unwrap();
    assert_eq!(srv.conns.load(Ordering::SeqCst), 2);
}

#[test]
fn preconnect_keeps_the_partition_and_dns_prefetch_does_not_connect() {
    let srv = serve(|s, _, _| respond(s, "200 OK", &[], b""));
    let c = http_client();
    let (page, other) = (srv.url("/"), Url::parse("http://otro.test/").unwrap());
    prepared(c.preconnect(from_page(srv.url("/"), &page, &page), true));
    prepared(c.preconnect(from_page(srv.url("/"), &page, &other), false));
    c.fetch(from_page(srv.url("/a"), &page, &page)).collect().unwrap();
    // La del otro sitio de nivel superior no le sirve, y la resolucion no abrio ninguna.
    assert_eq!(srv.conns.load(Ordering::SeqCst), 2);
}

/// Una pagina publica no llega a la red local ni para preparar la conexion.
#[test]
fn preconnect_from_a_public_page_never_reaches_the_local_network() {
    let srv = serve(|s, _, _| respond(s, "200 OK", &[], b""));
    let c = http_client();
    let page = Url::parse("http://publica.test/").unwrap();
    let mut public = from_page(srv.url("/"), &page, &page);
    public.initiator_address_space = AddressSpace::Public;
    prepared(c.preconnect(public, false));
    // La conexion siguiente es la primera que ve el servidor (las acepta en orden).
    let own = srv.url("/");
    c.fetch(from_page(srv.url("/a"), &own, &page)).collect().unwrap();
    assert_eq!(srv.conns.load(Ordering::SeqCst), 1);
}

#[test]
fn get_keepalive_and_headers() {
    let srv = serve(|s, _, _| respond(s, "200 OK", &[("Content-Type", "text/plain")], b"hola"));
    let c = http_client();
    for _ in 0..3 {
        let (head, body, _) = c.fetch(Request::navigate(srv.url("/a?b=1"))).collect().unwrap();
        assert_eq!(head.status, 200);
        assert_eq!(body, b"hola");
        assert_eq!(head.version, HttpVersion::Http11);
        assert_eq!(head.address_space, AddressSpace::Local);
        assert!(head.security.tls.is_none());
    }
    assert_eq!(srv.conns.load(Ordering::SeqCst), 1, "keep-alive debe reutilizar la conexion");
    let r = &srv.reqs.lock().unwrap()[0];
    assert_eq!(r.line(), "GET /a?b=1 HTTP/1.1");
    let ua = r.header("user-agent").unwrap();
    assert!(ua.starts_with("Mozilla/5.0 (Windows NT 10.0; Win64; x64)") && ua.contains("Chrome/"));
    assert_eq!(r.header("accept-encoding").as_deref(), Some("gzip, deflate, br, zstd"));
    assert_eq!(r.header("upgrade-insecure-requests").as_deref(), Some("1"));
    // Sin metadatos Sec-Fetch para destinos no confiables... 127.0.0.1 si es confiable.
    assert_eq!(r.header("sec-fetch-site").as_deref(), Some("none"));
}

/// Las cabeceras de una navegacion en el orden de Chrome, con las Client Hints de baja entropia
/// (el origen es confiable) y sin `priority`, que Chrome solo manda en HTTP/2 y HTTP/3.
#[test]
fn navigation_headers_in_chrome_order() {
    let srv = serve(|s, _, _| respond(s, "200 OK", &[("Set-Cookie", "a=1")], b"x"));
    let ch = ClientHints { brands: "\"B\";v=\"1\"".into(), full_version_list: String::new(), full_version: String::new(), platform_version: String::new() };
    let c = Client::new(Config { response_timeout: Duration::from_secs(5), client_hints: Some(ch), ..Config::default() }).unwrap();
    c.allow_http("127.0.0.1");
    c.fetch(Request::navigate(srv.url("/"))).collect().unwrap();
    let mut r = Request::navigate(srv.url("/b"));
    r.user_activated = true;
    r.referrer = Some(srv.url("/"));
    c.fetch(r).collect().unwrap();
    let req = srv.reqs.lock().unwrap()[1].clone();
    let names: Vec<String> = req.head.lines().skip(1).filter_map(|l| l.split_once(':')).map(|(n, _)| n.to_string()).collect();
    let chrome = [
        "host",
        "sec-ch-ua",
        "sec-ch-ua-mobile",
        "sec-ch-ua-platform",
        "upgrade-insecure-requests",
        "user-agent",
        "accept",
        "sec-fetch-site",
        "sec-fetch-mode",
        "sec-fetch-user",
        "sec-fetch-dest",
        "referer",
        "accept-encoding",
        "accept-language",
        "cookie",
    ];
    assert_eq!(names, chrome);
    assert_eq!(req.header("sec-ch-ua").as_deref(), Some("\"B\";v=\"1\""));
    assert_eq!(req.header("sec-ch-ua-platform").as_deref(), Some("\"Windows\""));
}

fn hints() -> ClientHints {
    ClientHints { brands: "\"B\";v=\"1\"".into(), full_version_list: String::new(), full_version: String::new(), platform_version: String::new() }
}

/// Las Client Hints de alta entropia, como Chrome: las pide con `Accept-CH` la respuesta a una
/// navegacion de nivel superior (no un subrecurso ni un marco), se olvidan con una navegacion sin
/// la cabecera y solo van al origen de nivel superior: ni a otro origen del mismo sitio ni a
/// terceros, aunque ellos tambien las hayan pedido.
#[test]
fn high_entropy_hints_only_to_the_top_level_origin() {
    // Responde pidiendo la arquitectura si la ruta empieza por /ch y el numero de bits si por /bits.
    let handler = |s: &mut TcpStream, req: &Req, _: usize| {
        let path = req.line().split(' ').nth(1).unwrap_or("").to_string();
        let h: &[(&str, &str)] = if path.starts_with("/ch") {
            &[("Accept-CH", "Sec-CH-UA-Arch")]
        } else if path.starts_with("/bits") {
            &[("Accept-CH", "Sec-CH-UA-Bitness")]
        } else {
            &[]
        };
        respond(s, "200 OK", h, b"x")
    };
    let (a, b) = (serve(handler), serve(handler));
    let c = Client::new(Config { response_timeout: Duration::from_secs(5), client_hints: Some(hints()), ..Config::default() }).unwrap();
    c.allow_http("127.0.0.1");
    let last = |srv: &Server| srv.reqs.lock().unwrap().last().cloned().unwrap();
    let arch = |srv: &Server| last(srv).header("sec-ch-ua-arch");
    let bits = |srv: &Server| last(srv).header("sec-ch-ua-bitness");
    let sub = |url: Url, top: &Url, dest: Destination| {
        let mut r = Request::subresource(url, top, dest, Site::from_url(top));
        r.top_level_origin = Some(top.origin());
        r.allow_local_network = true;
        c.fetch(r).collect().unwrap();
    };
    // Los dos origenes (mismo sitio: 127.0.0.1 con otro puerto) piden la arquitectura.
    c.fetch(Request::navigate(a.url("/ch"))).collect().unwrap();
    c.fetch(Request::navigate(b.url("/ch"))).collect().unwrap();
    c.fetch(Request::navigate(a.url("/x"))).collect().unwrap();
    assert_eq!(arch(&a).as_deref(), Some("\"x86\""));
    c.fetch(Request::navigate(a.url("/ch"))).collect().unwrap();
    // Con A arriba: a A si; a B (mismo sitio, otro origen) no, aunque B la pidiera.
    let top = a.url("/");
    sub(a.url("/img"), &top, Destination::Image);
    assert_eq!(arch(&a).as_deref(), Some("\"x86\""));
    sub(b.url("/img"), &top, Destination::Image);
    assert_eq!(arch(&b), None);
    assert_eq!(last(&b).header("sec-ch-ua").as_deref(), Some("\"B\";v=\"1\""));
    // Con un tercero arriba (otro sitio), tampoco a A.
    sub(a.url("/img"), &Url::parse("http://127.0.0.2/").unwrap(), Destination::Image);
    assert_eq!(arch(&a), None);
    // Sin origen de nivel superior en un subrecurso, ninguna.
    let mut r = Request::subresource(a.url("/img"), &top, Destination::Image, Site::from_url(&top));
    r.allow_local_network = true;
    c.fetch(r).collect().unwrap();
    assert_eq!(arch(&a), None);
    // El Accept-CH de un subrecurso o de un marco no cuenta.
    sub(a.url("/bits"), &top, Destination::Image);
    let mut f = Request::navigate(a.url("/bits"));
    f.destination = Destination::Iframe;
    f.top_level_site = Some(Site::from_url(&top));
    f.top_level_origin = Some(top.origin());
    c.fetch(f).collect().unwrap();
    c.fetch(Request::navigate(a.url("/x"))).collect().unwrap();
    assert_eq!((arch(&a).as_deref(), bits(&a)), (Some("\"x86\""), None));
    // Una navegacion sin Accept-CH olvida lo pedido.
    c.fetch(Request::navigate(a.url("/x"))).collect().unwrap();
    assert_eq!(arch(&a), None);
}

/// Sin origen confiable (HTTP fuera de loopback) no hay Client Hints, ni las de baja entropia.
#[test]
fn no_client_hints_over_insecure_http() {
    let srv = serve(|s, req, _| {
        if req.line().starts_with("CONNECT") {
            return respond(s, "502 Bad Gateway", &[], b"");
        }
        respond(s, "200 OK", &[], b"x")
    });
    let c = Client::new(Config {
        proxy: Some(Proxy { host: "127.0.0.1".into(), port: srv.addr.port() }),
        response_timeout: Duration::from_secs(5),
        client_hints: Some(hints()),
        ..Config::default()
    })
    .unwrap();
    let mut r = Request::navigate(Url::parse("http://sitio.example/").unwrap());
    r.allow_http_fallback = true;
    c.fetch(r).collect().unwrap();
    let req = srv.reqs.lock().unwrap().last().cloned().unwrap();
    assert!(req.line().starts_with("GET http://sitio.example/"), "{}", req.line());
    assert_eq!(req.header("sec-ch-ua"), None);
    assert!(req.header("user-agent").is_some());
}

/// Cliente que sale por un proxy local: asi un host cualquiera llega al servidor de pruebas
/// sin ser de loopback.
fn proxied(srv: &Server, https_upgrade_timeout: Duration) -> Client {
    Client::new(Config {
        proxy: Some(Proxy { host: "127.0.0.1".into(), port: srv.addr.port() }),
        response_timeout: Duration::from_secs(5),
        https_upgrade_timeout,
        ..Config::default()
    })
    .unwrap()
}

#[test]
fn https_first_requires_authorization() {
    // El proxy rechaza el CONNECT: el intento por HTTPS falla.
    let srv = serve(|s, req, _| {
        if req.line().starts_with("CONNECT") {
            return respond(s, "502 Bad Gateway", &[], b"");
        }
        respond(s, "200 OK", &[], b"x")
    });
    let c = proxied(&srv, Duration::from_secs(3));
    let url = Url::parse("http://sitio.example/").unwrap();
    let e = c.fetch(Request::navigate(url.clone())).collect().unwrap_err();
    assert!(matches!(e, NetError::HttpsUpgradeFailed(_)), "{e:?}");
    // El destino del tunel lleva el puerto aunque sea el de su esquema.
    let first = srv.reqs.lock().unwrap().first().map(|r| r.line().to_string());
    assert_eq!(first.as_deref(), Some("CONNECT sitio.example:443 HTTP/1.1"));
    // Con permiso para esta peticion: HTTPS falla y se vuelve a HTTP.
    let mut r = Request::navigate(url);
    r.allow_http_fallback = true;
    let (head, body, _) = c.fetch(r).collect().unwrap();
    assert_eq!(body, b"x");
    assert!(head.security.http_fallback);
}

#[test]
fn https_first_skips_loopback() {
    let srv = serve(|s, _, _| respond(s, "200 OK", &[], b"x"));
    let c = client();
    // Sin autorizar HTTP: 127.0.0.1 no se intenta por HTTPS.
    let (head, body, _) = c.fetch(Request::navigate(srv.url("/"))).collect().unwrap();
    assert_eq!(body, b"x");
    assert!(!head.security.https_first_upgraded && !head.security.http_fallback);
    assert!(head.security.tls.is_none());
    // `localhost` tampoco.
    let url = Url::parse(&format!("http://localhost:{}/", srv.addr.port())).unwrap();
    let (_, body, _) = c.fetch(Request::navigate(url)).collect().unwrap();
    assert_eq!(body, b"x");
}

#[test]
fn https_upgrade_has_its_own_short_timeout() {
    // El proxy acepta el CONNECT y no contesta nunca: el intento debe abandonarse pronto.
    let srv = serve(|s, req, _| {
        if req.line().starts_with("CONNECT") {
            std::thread::sleep(Duration::from_secs(10));
            return false;
        }
        respond(s, "200 OK", &[], b"x")
    });
    let c = proxied(&srv, Duration::from_millis(400));
    assert_eq!(c.config().connect_timeout, Duration::from_secs(30), "las conexiones normales no se acortan");
    let mut r = Request::navigate(Url::parse("http://lento.example/").unwrap());
    r.allow_http_fallback = true;
    let start = std::time::Instant::now();
    let (head, body, _) = c.fetch(r).collect().unwrap();
    assert_eq!(body, b"x");
    assert!(head.security.http_fallback);
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
}

#[test]
fn range_requests_resume_and_skip_cache() {
    let full: Vec<u8> = (0..100u8).collect();
    let data = full.clone();
    let srv = serve(move |s, req, _| {
        let cc = ("Cache-Control", "max-age=600");
        match req.header("range") {
            Some(r) if req.header("if-range").is_none_or(|v| v == "\"v1\"") => {
                let start: usize = r.trim_start_matches("bytes=").trim_end_matches('-').parse().unwrap();
                let cr = format!("bytes {start}-99/100");
                respond(s, "206 Partial Content", &[cc, ("ETag", "\"v1\""), ("Content-Range", &cr)], &data[start..])
            }
            _ => respond(s, "200 OK", &[cc, ("ETag", "\"v1\"")], &data),
        }
    });
    let c = http_client();
    let url = srv.url("/archivo");
    let (head, body, _) = c.fetch(Request::get(url.clone()).with_range(60, None, Some("\"v1\""))).collect().unwrap();
    assert_eq!(head.status, 206);
    assert_eq!(body, &full[60..]);
    assert_eq!(head.content_range(), Some(ContentRange { start: 60, end: 99, total: Some(100) }));
    {
        let reqs = srv.reqs.lock().unwrap();
        assert_eq!(reqs[0].header("range").as_deref(), Some("bytes=60-"));
        assert_eq!(reqs[0].header("if-range").as_deref(), Some("\"v1\""));
        assert_eq!(reqs[0].header("accept-encoding").as_deref(), Some("identity"));
    }
    // La 206 no se guardo: la peticion normal va a la red y recibe todo.
    let (head, body, _) = c.fetch(Request::get(url.clone())).collect().unwrap();
    assert_eq!((head.status, head.from_cache), (200, false));
    assert_eq!(body, full);
    assert_eq!(head.content_range(), None);
    // Y un rango no se sirve de la cache aunque ya este el recurso entero.
    let (head, body, _) = c.fetch(Request::get(url.clone()).with_range(90, None, None)).collect().unwrap();
    assert_eq!((head.status, head.from_cache), (206, false));
    assert_eq!(body, &full[90..]);
    // Con otro validador el servidor manda el recurso entero.
    let (head, body, _) = c.fetch(Request::get(url).with_range(90, None, Some("\"v2\""))).collect().unwrap();
    assert_eq!(head.status, 200);
    assert_eq!(body.len(), 100);
    assert_eq!(srv.count(), 4);
}

#[test]
fn content_range_parsing() {
    assert_eq!(ContentRange::parse("bytes 0-9/10"), Some(ContentRange { start: 0, end: 9, total: Some(10) }));
    assert_eq!(ContentRange::parse("bytes 5-9/*"), Some(ContentRange { start: 5, end: 9, total: None }));
    for bad in ["bytes */10", "bytes 9-5/10", "bytes 0-10/10", "items 0-1/2", "bytes -1-2/3", "bytes 0-1/x"] {
        assert_eq!(ContentRange::parse(bad), None, "{bad}");
    }
}

#[test]
fn chunked_trailers_and_gzip() {
    let srv = serve(|s, req, _| {
        if req.line().contains("/gz") {
            let gz = rsm_codec::deflate::gzip_compress(&b"comprimido ".repeat(1000));
            return respond(s, "200 OK", &[("Content-Encoding", "gzip")], &gz);
        }
        let body = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: x-t\r\n\r\n5;ext=1\r\nhello\r\n6\r\n world\r\n0\r\nx-t: fin\r\n\r\n";
        s.write_all(body).is_ok()
    });
    let c = http_client();
    let (_, body, trailers) = c.fetch(Request::get(srv.url("/ch"))).collect().unwrap();
    assert_eq!(body, b"hello world");
    assert_eq!(trailers.get("x-t"), Some("fin"));
    let (_, body, _) = c.fetch(Request::get(srv.url("/gz"))).collect().unwrap();
    assert_eq!(body, b"comprimido ".repeat(1000));
    // La conexion siguio viva tras chunked.
    assert_eq!(srv.conns.load(Ordering::SeqCst), 1);
}

/// Datos de prueba de rsm-codec, leidos al ejecutar.
fn codec_data(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../codec/tests/data").join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn zstd_bodies() {
    // Trama de libzstd (nivel 19, con suma) y bomba de bloques RLE de 128 KiB (4 bytes cada uno).
    let zst = codec_data("text1.l19.zst");
    let mut bomb = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x58];
    for i in 0..4096u32 {
        let h = (128u32 << 10) << 3 | 1 << 1 | u32::from(i == 4095);
        bomb.extend_from_slice(&h.to_le_bytes()[..3]);
        bomb.push(0);
    }
    let srv = serve(move |s, req, _| {
        let body = if req.line().contains("/bomb") { &bomb[..] } else { &zst[..] };
        respond(s, "200 OK", &[("Content-Encoding", "zstd")], body)
    });
    let c = Client::new(Config { max_body_bytes: 4 << 20, ..Config::default() }).unwrap();
    c.allow_http("127.0.0.1");
    let (_, body, _) = c.fetch(Request::get(srv.url("/t"))).collect().unwrap();
    assert_eq!(body, codec_data("text1.raw"));
    let e = c.fetch(Request::get(srv.url("/bomb"))).collect().unwrap_err();
    assert!(matches!(e, NetError::TooLarge(_)), "{e:?}");
}

#[test]
fn hostile_infinite_headers() {
    let srv = serve(|s, _, _| {
        let _ = s.write_all(b"HTTP/1.1 200 OK\r\n");
        let line = format!("X-Junk: {}\r\n", "a".repeat(1000));
        for _ in 0..10_000 {
            if s.write_all(line.as_bytes()).is_err() {
                break;
            }
        }
        false
    });
    let e = http_client().fetch(Request::get(srv.url("/"))).collect().unwrap_err();
    assert!(matches!(e, NetError::TooLarge(_)), "{e:?}");
}

#[test]
fn hostile_many_small_headers() {
    let srv = serve(|s, _, _| {
        let mut out = b"HTTP/1.1 200 OK\r\n".to_vec();
        for i in 0..5000 {
            out.extend_from_slice(format!("h{i}: v\r\n").as_bytes());
        }
        out.extend_from_slice(b"\r\n");
        let _ = s.write_all(&out);
        false
    });
    let e = http_client().fetch(Request::get(srv.url("/"))).collect().unwrap_err();
    assert!(matches!(e, NetError::TooLarge(_)), "{e:?}");
}

/// Regresion: tras el fin de un gzip, lo que sigue se ignora (como Chrome) pero se leia sin
/// tope: `max_body_bytes` solo contaba sin codificacion.
#[test]
fn hostile_trailing_data_after_gzip_is_bounded() {
    let mut body = rsm_codec::deflate::gzip_compress(b"hola");
    body.resize(body.len() + (8 << 20), b'x');
    let body = Arc::new(body);
    let b2 = body.clone();
    let srv = serve(move |s, _, _| respond(s, "200 OK", &[("Content-Encoding", "gzip")], &b2));
    let c = Client::new(Config { max_body_bytes: 4 << 20, ..Config::default() }).unwrap();
    c.allow_http("127.0.0.1");
    let e = c.fetch(Request::get(srv.url("/"))).collect().unwrap_err();
    assert!(matches!(e, NetError::TooLarge(_)), "{e:?}");
}

#[test]
fn hostile_compression_bomb() {
    let zeros = vec![0u8; 64 << 20];
    let gz = Arc::new(rsm_codec::deflate::gzip_compress(&zeros));
    let g2 = gz.clone();
    let srv = serve(move |s, _, _| respond(s, "200 OK", &[("Content-Encoding", "gzip")], &g2));
    let c = Client::new(Config { max_body_bytes: 4 << 20, ..Config::default() }).unwrap();
    c.allow_http("127.0.0.1");
    let e = c.fetch(Request::get(srv.url("/"))).collect().unwrap_err();
    assert!(matches!(e, NetError::TooLarge(_)), "{e:?}");
    assert!(gz.len() < 1 << 20);
}

#[test]
fn hostile_bad_framing() {
    let srv = serve(|s, req, _| {
        let raw: &[u8] = if req.line().contains("/cl") {
            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab"
        } else if req.line().contains("/short") {
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nabc"
        } else if req.line().contains("/chunk") {
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n"
        } else if req.line().contains("/status") {
            b"HTTP/1.1 2000 OK\r\n\r\n"
        } else {
            b"\x00\x01garbage\r\n\r\n"
        };
        let _ = s.write_all(raw);
        false
    });
    let c = http_client();
    for p in ["/cl", "/short", "/chunk", "/status", "/garbage"] {
        let r = c.fetch(Request::get(srv.url(p))).collect();
        assert!(r.is_err(), "{p}");
    }
}

#[test]
fn slow_server_times_out() {
    let srv = serve(|s, _, _| {
        // No contesta nunca: se queda leyendo hasta que el cliente se rinde y cierra.
        let _ = s.set_read_timeout(Some(Duration::from_secs(60)));
        let mut b = [0u8; 512];
        while matches!(s.read(&mut b), Ok(n) if n > 0) {}
        false
    });
    let c = Client::new(Config { response_timeout: Duration::from_millis(500), ..Config::default() }).unwrap();
    c.allow_http("127.0.0.1");
    let e = c.fetch(Request::get(srv.url("/"))).collect().unwrap_err();
    assert!(matches!(e, NetError::Timeout(TimeoutPhase::Response)), "{e:?}");
}

#[test]
fn redirects_follow_fetch_rules() {
    let srv = serve(|s, req, _| {
        let line = req.line().to_string();
        if line.starts_with("POST /r302") {
            respond(s, "302 Found", &[("Location", "/final")], b"")
        } else if line.contains("/loop") {
            respond(s, "301 Moved", &[("Location", "/loop")], b"")
        } else if line.contains("/todata") {
            respond(s, "302 Found", &[("Location", "data:,x")], b"")
        } else {
            respond(s, "200 OK", &[], line.as_bytes())
        }
    });
    let c = http_client();
    let mut r = Request::get(srv.url("/r302"));
    r.method = Method::Post;
    r.body = Body::from("a=1");
    r.headers.append("content-type", "application/x-www-form-urlencoded");
    let (head, body, _) = c.fetch(r).collect().unwrap();
    assert_eq!(body, b"GET /final HTTP/1.1");
    assert_eq!(head.url_list.len(), 2);
    {
        let reqs = srv.reqs.lock().unwrap();
        assert_eq!(reqs[0].body, b"a=1");
        assert!(reqs[1].body.is_empty() && reqs[1].header("content-type").is_none());
    }
    let e = c.fetch(Request::get(srv.url("/loop"))).collect().unwrap_err();
    assert!(matches!(e, NetError::TooManyRedirects));
    let e = c.fetch(Request::get(srv.url("/todata"))).collect().unwrap_err();
    assert!(matches!(e, NetError::Blocked(BlockReason::Scheme)));
    let mut m = Request::get(srv.url("/loop"));
    m.redirect = RedirectMode::Manual;
    let (head, _, _) = c.fetch(m).collect().unwrap();
    assert_eq!(head.response_type, ResponseType::OpaqueRedirect);
    let mut er = Request::get(srv.url("/loop"));
    er.redirect = RedirectMode::Error;
    assert!(matches!(c.fetch(er).collect(), Err(NetError::RedirectNotAllowed)));
}

/// Fetch, "HTTP-redirect fetch": con la respuesta ya contaminada por CORS no se sigue a una URL
/// con usuario, tampoco si vuelve al origen de la pagina.
#[test]
fn a_cors_tainted_redirect_to_a_url_with_credentials_is_refused_even_back_home() {
    let back: Arc<Mutex<String>> = Arc::default();
    let to = back.clone();
    let other = serve(move |s, _, _| respond(s, "302 Found", &[("Location", to.lock().unwrap().as_str()), ("Access-Control-Allow-Origin", "*")], b""));
    let hop = other.url("/salto");
    let home = serve(move |s, req, _| {
        if req.line().contains("/inicio") {
            respond(s, "302 Found", &[("Location", hop.as_str())], b"")
        } else {
            respond(s, "200 OK", &[("Access-Control-Allow-Origin", "*")], b"llego")
        }
    });
    let c = http_client();
    let page = Url::parse(home.url("/").as_str()).unwrap();
    let get = || {
        let mut r = Request::subresource(home.url("/inicio"), &page, Destination::Empty, Site::from_url(&page));
        r.initiator_address_space = AddressSpace::Local;
        r.mode = Mode::Cors;
        c.fetch(r).collect()
    };
    // Sin usuario, la vuelta a casa se sigue.
    *back.lock().unwrap() = home.url("/final").as_str().to_string();
    assert_eq!(get().unwrap().1, b"llego");
    let before = home.count();
    *back.lock().unwrap() = home.url("/final").as_str().replace("http://", "http://u:p@");
    let e = get().map(|(_, b, _)| b).unwrap_err();
    assert!(matches!(e, NetError::Blocked(BlockReason::UrlCredentials)), "{e:?}");
    assert_eq!(home.count(), before + 1, "no se pide la URL con usuario");
}

/// `redirect_check` decide antes de conectar con el destino de cada salto: el destino negado no
/// recibe ni una conexion; uno permitido, si.
#[test]
fn redirect_check_runs_before_connecting() {
    let target = serve(|s, _, _| respond(s, "200 OK", &[], b"destino"));
    let to = target.url("/dato");
    let srv = serve(move |s, _, _| respond(s, "302 Found", &[("Location", to.as_str())], b""));
    let c = http_client();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let deny = |allow: bool, seen: Arc<Mutex<Vec<String>>>| {
        RedirectCheck(Arc::new(move |u: &Url| {
            seen.lock().unwrap().push(u.as_str().to_string());
            allow
        }))
    };
    let mut r = Request::get(srv.url("/r"));
    r.redirect_check = Some(deny(false, seen.clone()));
    let e = c.fetch(r).collect().unwrap_err();
    assert!(matches!(e, NetError::Blocked(BlockReason::Csp)), "{e:?}");
    assert_eq!(*seen.lock().unwrap(), [target.url("/dato").as_str()]);
    assert_eq!(target.conns.load(Ordering::SeqCst), 0, "el destino negado recibio una conexion");
    assert_eq!(target.count(), 0);
    let mut r = Request::get(srv.url("/r"));
    r.redirect_check = Some(deny(true, seen.clone()));
    let (_, body, _) = c.fetch(r).collect().unwrap();
    assert_eq!(body, b"destino");
    assert_eq!(target.count(), 1);
}

#[test]
fn cookies_roundtrip_and_third_party_block() {
    let srv = serve(|s, req, _| {
        if req.line().contains("/set") {
            respond(s, "200 OK", &[("Set-Cookie", "sid=abc; Path=/; HttpOnly"), ("Set-Cookie", "bad=1; Domain=com")], b"")
        } else {
            let c = req.header("cookie").unwrap_or_default();
            respond(s, "200 OK", &[], c.as_bytes())
        }
    });
    let c = http_client();
    c.fetch(Request::navigate(srv.url("/set"))).collect().unwrap();
    let (_, body, _) = c.fetch(Request::navigate(srv.url("/get"))).collect().unwrap();
    assert_eq!(body, b"sid=abc");
    // Peticion de terceros: el sitio de nivel superior es otro.
    let doc = Url::parse("https://news.example/").unwrap();
    let mut r = Request::subresource(srv.url("/get"), &doc, Destination::Image, Site::from_url(&doc));
    r.credentials = CredentialsMode::Include;
    r.allow_local_network = true;
    let (_, body, _) = c.fetch(r).collect().unwrap();
    assert_eq!(body, b"", "las cookies de terceros no se envian");
}

#[test]
fn http_cache_fresh_and_revalidation() {
    let srv = serve(|s, req, _| {
        if req.line().contains("/fresh") {
            respond(s, "200 OK", &[("Cache-Control", "max-age=600")], b"fresh")
        } else if req.header("if-none-match").as_deref() == Some("\"v1\"") {
            let _ = s.write_all(b"HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\n\r\n");
            true
        } else {
            respond(s, "200 OK", &[("ETag", "\"v1\""), ("Cache-Control", "no-cache")], b"etag")
        }
    });
    let c = http_client();
    for _ in 0..3 {
        let (_, b, _) = c.fetch(Request::get(srv.url("/fresh"))).collect().unwrap();
        assert_eq!(b, b"fresh");
    }
    assert_eq!(srv.count(), 1);
    let (h1, b1, _) = c.fetch(Request::get(srv.url("/e"))).collect().unwrap();
    let (_, b2, _) = c.fetch(Request::get(srv.url("/e"))).collect().unwrap();
    assert_eq!((b1.as_slice(), b2.as_slice()), (&b"etag"[..], &b"etag"[..]));
    assert!(!h1.from_cache);
    assert_eq!(srv.count(), 3);
    // Otra particion (otro sitio de nivel superior) no comparte cache.
    let doc = Url::parse("https://other.example/").unwrap();
    let mut r = Request::subresource(srv.url("/fresh"), &doc, Destination::Image, Site::from_url(&doc));
    r.allow_local_network = true;
    c.fetch(r).collect().unwrap();
    assert_eq!(srv.count(), 4);
    let mut oc = Request::get(srv.url("/nada"));
    oc.cache = CacheMode::OnlyIfCached;
    assert!(matches!(c.fetch(oc).collect(), Err(NetError::NotInCache)));
}

/// Cada respuesta de la red tiene su numero; al servirla de la cache, tambien tras un 304, es el
/// mismo.
#[test]
fn each_network_response_has_its_own_number_and_the_cache_keeps_it() {
    let srv = serve(|s, req, _| {
        if req.line().contains("/fresh") {
            respond(s, "200 OK", &[("Cache-Control", "max-age=600")], b"igual")
        } else if req.header("if-none-match").as_deref() == Some("\"v1\"") {
            let _ = s.write_all(b"HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\n\r\n");
            true
        } else {
            respond(s, "200 OK", &[("ETag", "\"v1\""), ("Cache-Control", "no-cache")], b"igual")
        }
    });
    let c = http_client();
    let number = |path: &str, mode: CacheMode| {
        let mut r = Request::get(srv.url(path));
        r.cache = mode;
        c.fetch(r).collect().unwrap().0.identity
    };
    let first = number("/fresh", CacheMode::Default);
    assert_eq!(number("/fresh", CacheMode::Default), first);
    assert_ne!(number("/fresh", CacheMode::NoStore), first, "otra respuesta, aunque sea igual");
    let validated = number("/e", CacheMode::Default);
    assert_eq!(number("/e", CacheMode::Default), validated, "304");
    assert_ne!(validated, first);
}

#[test]
fn local_network_protection() {
    let srv = serve(|s, _, _| respond(s, "200 OK", &[("Access-Control-Allow-Origin", "*")], b"ok"));
    let c = http_client();
    let doc = Url::parse("https://public.example/page").unwrap();
    let r = Request::subresource(srv.url("/"), &doc, Destination::Image, Site::from_url(&doc));
    let e = c.fetch(r.clone()).collect().unwrap_err();
    assert!(matches!(e, NetError::Blocked(BlockReason::LocalNetwork)), "{e:?}");
    assert_eq!(srv.count(), 0, "no debe salir ni una peticion");
    // Un documento que ya es local si puede.
    let mut local = r.clone();
    local.initiator_address_space = AddressSpace::Local;
    assert!(c.fetch(local).collect().is_ok());
    // Autorizacion del integrador.
    c.allow_local_network(&doc.origin());
    assert!(c.fetch(r).collect().is_ok());
}

/// Regresion: el espacio de direcciones de un documento no se pierde. Una pagina publica que se
/// carga de la cache sigue siendo publica (antes pasaba a local y alcanzaba la red local: CSRF
/// contra el router), y `data:` hereda el de quien lo crea (publico si nadie).
#[test]
fn cached_and_inherited_documents_keep_their_address_space() {
    let public = serve(|s, _, _| respond(s, "200 OK", &[("Content-Type", "text/html"), ("Cache-Control", "max-age=600")], b"<p>publica"));
    rsm_net::test_public_port(public.addr.port());
    let router = serve(|s, _, _| respond(s, "200 OK", &[], b"router"));
    let c = http_client();
    let page = public.url("/");
    let (first, _, _) = c.fetch(Request::navigate(page.clone())).collect().unwrap();
    assert!(!first.from_cache);
    assert_eq!(first.address_space, AddressSpace::Public);
    let (cached, _, _) = c.fetch(Request::navigate(page.clone())).collect().unwrap();
    assert!(cached.from_cache, "segunda carga de la cache");
    assert_eq!(cached.address_space, AddressSpace::Public);
    // Lo que esa pagina pide a la red local no sale (POST sin CORS incluido).
    let mut post = Request::subresource(router.url("/"), &page, Destination::Empty, Site::from_url(&page));
    post.method = Method::Post;
    post.body = Body::from(b"x".to_vec());
    post.initiator_address_space = cached.address_space;
    let e = c.fetch(post).collect().unwrap_err();
    assert!(matches!(e, NetError::Blocked(BlockReason::LocalNetwork)), "{e:?}");
    assert_eq!(router.count(), 0, "no sale ni una peticion");
    // `data:` y `about:blank`: el de quien los crea.
    let data = Url::parse("data:text/html,x").unwrap();
    let blank = Url::parse("about:blank").unwrap();
    for (url, creator) in [(data.clone(), AddressSpace::Public), (blank, AddressSpace::Public), (data.clone(), AddressSpace::Local)] {
        let mut r = Request::navigate(url);
        r.initiator = Some(page.origin());
        r.initiator_address_space = creator;
        assert_eq!(c.fetch(r).collect().unwrap().0.address_space, creator);
    }
    // Sin nadie que lo cree (escrito por el usuario): publico, nunca local.
    assert_eq!(c.fetch(Request::navigate(data)).collect().unwrap().0.address_space, AddressSpace::Public);
}

#[test]
fn cors_and_preflight() {
    let srv = serve(|s, req, _| {
        let line = req.line().to_string();
        if line.starts_with("OPTIONS") {
            return respond(
                s,
                "204 No Content",
                &[("Access-Control-Allow-Origin", "https://app.example"), ("Access-Control-Allow-Methods", "PUT"), ("Access-Control-Allow-Headers", "x-token")],
                b"",
            );
        }
        if line.contains("/open") || line.starts_with("PUT") {
            respond(s, "200 OK", &[("Access-Control-Allow-Origin", "https://app.example")], b"ok")
        } else {
            respond(s, "200 OK", &[], b"secret")
        }
    });
    let c = http_client();
    let doc = Url::parse("https://app.example/").unwrap();
    let mk = |m: Method, p: &str| {
        let mut r = Request::cors(m, srv.url(p), &doc, Site::from_url(&doc));
        r.allow_local_network = true;
        r
    };
    assert!(matches!(c.fetch(mk(Method::Get, "/closed")).collect(), Err(NetError::Blocked(BlockReason::Cors(_)))));
    let (h, b, _) = c.fetch(mk(Method::Get, "/open")).collect().unwrap();
    assert_eq!((h.response_type, b.as_slice()), (ResponseType::Cors, &b"ok"[..]));
    // La peticion CORS lleva su origen (no solo la comprobacion previa).
    let open = srv.reqs.lock().unwrap().iter().rfind(|r| r.line().contains("/open")).cloned().unwrap();
    assert_eq!(open.header("origin").as_deref(), Some("https://app.example"));
    let mut put = mk(Method::Put, "/x");
    put.headers.append("x-token", "1");
    assert!(c.fetch(put).collect().is_ok());
    let reqs = srv.reqs.lock().unwrap().clone();
    let pre = reqs.iter().find(|r| r.line().starts_with("OPTIONS")).unwrap();
    assert_eq!(pre.header("access-control-request-method").as_deref(), Some("PUT"));
    assert_eq!(pre.header("origin").as_deref(), Some("https://app.example"));
    assert!(pre.header("cookie").is_none());
    let mut bad = mk(Method::Put, "/x");
    bad.headers.append("x-other", "1");
    assert!(matches!(c.fetch(bad).collect(), Err(NetError::Blocked(BlockReason::Cors(_)))));
}

#[test]
fn nosniff_and_corp() {
    let srv = serve(|s, req, _| {
        if req.line().contains("/corp") {
            respond(s, "200 OK", &[("Cross-Origin-Resource-Policy", "same-origin")], b"x")
        } else {
            respond(s, "200 OK", &[("Content-Type", "text/html"), ("X-Content-Type-Options", "nosniff")], b"<p>")
        }
    });
    let c = http_client();
    let doc = Url::parse("https://app.example/").unwrap();
    let mut s = Request::subresource(srv.url("/js"), &doc, Destination::Script, Site::from_url(&doc));
    s.allow_local_network = true;
    assert!(matches!(c.fetch(s).collect(), Err(NetError::Blocked(BlockReason::Nosniff))));
    let mut i = Request::subresource(srv.url("/corp"), &doc, Destination::Image, Site::from_url(&doc));
    i.allow_local_network = true;
    assert!(matches!(c.fetch(i).collect(), Err(NetError::Blocked(BlockReason::Corp))));
}

/// COEP del documento que pide: `require-corp` exige CORP a lo `no-cors` de otro origen;
/// `credentialless` lo deja pasar sin cookies; el guion de un worker tiene que traer COEP.
#[test]
fn embedder_policy_corp_credentials_and_workers() {
    use rsm_net::isolation::Coep;
    let srv = serve(|s, req, _| {
        let line = req.line().to_string();
        let cookie = req.header("cookie").unwrap_or_default();
        if line.contains("/set") {
            respond(s, "200 OK", &[("Set-Cookie", "sid=abc; Path=/")], b"")
        } else if line.contains("/salta-corp") {
            respond(s, "302 Found", &[("Location", "/corp"), ("Cross-Origin-Resource-Policy", "cross-origin")], b"")
        } else if line.contains("/salta") {
            respond(s, "302 Found", &[("Location", "/corp")], b"")
        } else if line.contains("/corp") {
            respond(s, "200 OK", &[("Cross-Origin-Resource-Policy", "cross-origin")], cookie.as_bytes())
        } else if line.contains("/w-coep") {
            respond(s, "200 OK", &[("Content-Type", "text/javascript"), ("Cross-Origin-Embedder-Policy", "credentialless")], b"1")
        } else if line.contains("/w") {
            respond(s, "200 OK", &[("Content-Type", "text/javascript")], b"1")
        } else {
            respond(s, "200 OK", &[], cookie.as_bytes())
        }
    });
    let c = http_client();
    c.fetch(Request::navigate(srv.url("/set"))).collect().unwrap();
    let own = srv.url("/");
    // Otro origen del mismo sitio: las cookies irian.
    let other = Url::parse(&format!("http://127.0.0.1:{}/", own.port().unwrap().wrapping_add(1).max(1))).unwrap();
    let img = |doc: &Url, path: &str, coep: Coep| {
        let mut r = Request::subresource(srv.url(path), doc, Destination::Image, Site::from_url(doc));
        r.credentials = CredentialsMode::Include;
        r.allow_local_network = true;
        r.embedder_policy = coep;
        c.fetch(r).collect().map(|(_, b, _)| b)
    };
    assert_eq!(img(&other, "/img", Coep::UnsafeNone).unwrap(), b"sid=abc");
    assert!(matches!(img(&other, "/img", Coep::RequireCorp), Err(NetError::Blocked(BlockReason::Corp))));
    assert_eq!(img(&other, "/corp", Coep::RequireCorp).unwrap(), b"sid=abc");
    assert_eq!(img(&other, "/img", Coep::Credentialless).unwrap(), b"", "sin cookies");
    assert_eq!(img(&other, "/corp", Coep::Credentialless).unwrap(), b"");
    // Del mismo origen no cambia nada.
    assert_eq!(img(&own, "/img", Coep::RequireCorp).unwrap(), b"sid=abc");
    assert_eq!(img(&own, "/img", Coep::Credentialless).unwrap(), b"sid=abc");
    let worker = |path: &str, coep: Coep| {
        let mut r = Request::subresource(srv.url(path), &own, Destination::Worker, Site::from_url(&own));
        r.mode = Mode::SameOrigin;
        r.allow_local_network = true;
        r.embedder_policy = coep;
        c.fetch(r).collect().map(|_| ())
    };
    // CORP en cada salto: una redireccion de otro origen sin CORP no deja pasar aunque el destino
    // final lo traiga.
    assert_eq!(img(&other, "/salta-corp", Coep::RequireCorp).unwrap(), b"sid=abc");
    assert!(matches!(img(&other, "/salta", Coep::RequireCorp), Err(NetError::Blocked(BlockReason::Corp))));
    assert!(worker("/w", Coep::UnsafeNone).is_ok());
    assert!(matches!(worker("/w", Coep::RequireCorp), Err(NetError::Blocked(BlockReason::Coep))));
    assert!(worker("/w-coep", Coep::RequireCorp).is_ok());
    // El `import` estatico de un worker de modulo lleva el mismo destino, va con CORS y no la necesita.
    let mut import = Request::subresource(srv.url("/w"), &own, Destination::Worker, Site::from_url(&own));
    import.mode = Mode::Cors;
    import.allow_local_network = true;
    import.embedder_policy = Coep::RequireCorp;
    assert!(c.fetch(import).collect().is_ok());
}

/// La cache HTTP separa lo pedido con credenciales de lo pedido sin ellas: una respuesta
/// personalizada con cookies no llega despues a un documento `credentialless`.
#[test]
fn cache_is_split_by_credentials() {
    use rsm_net::isolation::Coep;
    let hits = Arc::new(AtomicUsize::new(0));
    let h2 = hits.clone();
    let srv = serve(move |s, req, _| {
        let line = req.line().to_string();
        let cookie = req.header("cookie").unwrap_or_default();
        if line.contains("/set") {
            return respond(s, "200 OK", &[("Set-Cookie", "sid=abc; Path=/")], b"");
        }
        h2.fetch_add(1, Ordering::SeqCst);
        respond(s, "200 OK", &[("Cache-Control", "max-age=600"), ("Content-Type", "image/png")], format!("hola {cookie}").as_bytes())
    });
    let c = http_client();
    c.fetch(Request::navigate(srv.url("/set"))).collect().unwrap();
    let own = srv.url("/");
    let other = Url::parse(&format!("http://127.0.0.1:{}/", own.port().unwrap().wrapping_add(1).max(1))).unwrap();
    let img = |coep: Coep| {
        let mut r = Request::subresource(srv.url("/img"), &other, Destination::Image, Site::from_url(&other));
        r.credentials = CredentialsMode::Include;
        r.allow_local_network = true;
        r.embedder_policy = coep;
        let (h, b, _) = c.fetch(r).collect().unwrap();
        (String::from_utf8(b).unwrap(), h.from_cache)
    };
    assert_eq!(img(Coep::UnsafeNone), ("hola sid=abc".to_string(), false));
    assert_eq!(img(Coep::UnsafeNone), ("hola sid=abc".to_string(), true), "con credenciales, de la cache");
    assert_eq!(img(Coep::Credentialless), ("hola ".to_string(), false), "sin credenciales, a la red y sin la personalizada");
    assert_eq!(img(Coep::Credentialless), ("hola ".to_string(), true));
    assert_eq!(img(Coep::UnsafeNone), ("hola sid=abc".to_string(), true));
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    // Un POST a la URL invalida las dos entradas, tambien la de sin credenciales.
    let mut post = Request::subresource(srv.url("/img"), &other, Destination::Empty, Site::from_url(&other));
    post.method = Method::Post;
    post.body = Body::from(b"x".to_vec());
    post.allow_local_network = true;
    c.fetch(post).collect().unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    assert_eq!(img(Coep::Credentialless), ("hola ".to_string(), false), "sin credenciales, invalidada");
    assert_eq!(img(Coep::UnsafeNone), ("hola sid=abc".to_string(), false), "con credenciales, invalidada");
    assert_eq!(hits.load(Ordering::SeqCst), 5);
}

/// `credentialless`: una cadena de redirecciones mismo origen -> otro -> mismo origen queda
/// marcada (`tainted`), asi que el ultimo salto, aunque sea del mismo origen, va sin cookies.
#[test]
fn credentialless_redirect_chain_through_other_origin_is_tainted() {
    use rsm_net::isolation::Coep;
    let b = serve(|s, req, _| {
        let back = req.line().split_once("?a=").map(|x| x.1.split(' ').next().unwrap_or("").to_string()).unwrap_or_default();
        respond(s, "302 Found", &[("Location", &format!("http://127.0.0.1:{back}/final"))], b"")
    });
    let b_url = b.url("/r2");
    let a = serve(move |s, req, _| {
        let line = req.line().to_string();
        let cookie = req.header("cookie").unwrap_or_default();
        if line.contains("/set") {
            respond(s, "200 OK", &[("Set-Cookie", "sid=abc; Path=/")], b"")
        } else if line.contains("/r1") {
            let port = line.split_once("?p=").map(|x| x.1.split(' ').next().unwrap_or("").to_string()).unwrap_or_default();
            respond(s, "302 Found", &[("Location", &format!("{b_url}?a={port}"))], b"")
        } else if line.contains("/final") {
            respond(s, "200 OK", &[("Content-Type", "image/png")], format!("fin {cookie}").as_bytes())
        } else {
            respond(s, "404 Not Found", &[], b"")
        }
    });
    let c = http_client();
    c.fetch(Request::navigate(a.url("/set"))).collect().unwrap();
    let own = a.url("/");
    let port = own.port().unwrap();
    let get = |path: &str, coep: Coep| {
        let mut r = Request::subresource(a.url(path), &own, Destination::Image, Site::from_url(&own));
        r.credentials = CredentialsMode::Include;
        r.allow_local_network = true;
        r.embedder_policy = coep;
        String::from_utf8(c.fetch(r).collect().unwrap().1).unwrap()
    };
    let chain = format!("/r1?p={port}");
    assert_eq!(get("/final", Coep::Credentialless), "fin sid=abc", "mismo origen sin saltos: con cookies");
    assert_eq!(get(&chain, Coep::UnsafeNone), "fin sid=abc");
    assert_eq!(get(&chain, Coep::Credentialless), "fin ", "tras pasar por otro origen: sin cookies");
}

#[test]
fn mixed_content_blocked() {
    let c = client();
    c.allow_http("insecure.example");
    let doc = Url::parse("https://secure.example/").unwrap();
    let r = Request::subresource(Url::parse("http://insecure.example/a.js").unwrap(), &doc, Destination::Script, Site::from_url(&doc));
    assert!(matches!(c.fetch(r).collect(), Err(NetError::Blocked(BlockReason::MixedContent))));
}

#[test]
fn data_and_file_schemes() {
    let c = client();
    let (h, b, _) = c.fetch(Request::get(Url::parse("data:text/plain;base64,aG9sYQ==").unwrap())).collect().unwrap();
    assert_eq!(b, b"hola");
    assert_eq!(h.headers.get("content-type"), Some("text/plain"));
    let dir = std::env::temp_dir().join(format!("rsm-net-file-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("t.txt");
    std::fs::write(&f, b"local").unwrap();
    let url = Url::parse(&format!("file:///{}", f.to_string_lossy().replace('\\', "/"))).unwrap();
    let (_, b, _) = c.fetch(Request::navigate(url.clone())).collect().unwrap();
    assert_eq!(b, b"local");
    // Una pagina no puede leer archivos locales.
    let doc = Url::parse("https://evil.example/").unwrap();
    let r = Request::subresource(url, &doc, Destination::Image, Site::from_url(&doc));
    assert!(matches!(c.fetch(r).collect(), Err(NetError::Blocked(BlockReason::FileNotAllowed))));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cancellation_stops_transfer() {
    let srv = serve(|s, _, _| {
        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100000000\r\n\r\n");
        let chunk = vec![b'a'; 65536];
        while s.write_all(&chunk).is_ok() {}
        false
    });
    let c = http_client();
    let mut f = c.fetch(Request::get(srv.url("/")));
    let mut got = 0;
    while let Some(ev) = f.recv() {
        if let Event::Data(d) = ev {
            got += d.len();
            if got > 200_000 {
                break;
            }
        }
    }
    let canceller = f.canceller();
    canceller.cancel();
    drop(f);
    // La siguiente peticion no queda bloqueada por la cancelada.
    let srv2 = serve(|s, _, _| respond(s, "200 OK", &[], b"ok"));
    assert!(c.fetch(Request::get(srv2.url("/"))).collect().is_ok());
}

#[test]
fn progress_events() {
    let srv = serve(|s, _, _| respond(s, "200 OK", &[], &vec![b'z'; 100_000]));
    let c = http_client();
    let mut f = c.fetch(Request::get(srv.url("/")));
    let mut last = 0;
    let mut total = None;
    while let Some(ev) = f.recv() {
        if let Event::Progress { received, total: t } = ev {
            last = received;
            total = t;
        }
    }
    assert_eq!((last, total), (100_000, Some(100_000)));
}

#[test]
fn persistence_and_incognito() {
    let base = std::env::temp_dir().join(format!("rsm-net-prof-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let srv = serve(|s, req, _| {
        if req.line().contains("/set") {
            respond(s, "200 OK", &[("Set-Cookie", "keep=1; Max-Age=3600"), ("Cache-Control", "max-age=600")], b"")
        } else {
            let c = req.header("cookie").unwrap_or_default();
            respond(s, "200 OK", &[], c.as_bytes())
        }
    });
    {
        let c = Client::new(Config { profile_dir: Some(base.join("p")), ..Config::default() }).unwrap();
        c.allow_http("127.0.0.1");
        c.fetch(Request::navigate(srv.url("/set"))).collect().unwrap();
        c.flush().unwrap();
    }
    let raw = std::fs::read(base.join("p").join("cookies.bin")).unwrap();
    assert!(!raw.windows(6).any(|w| w == b"keep=1" || w == b"keep\t1"), "las cookies van cifradas");
    {
        let c = Client::new(Config { profile_dir: Some(base.join("p")), ..Config::default() }).unwrap();
        c.allow_http("127.0.0.1");
        let (_, b, _) = c.fetch(Request::navigate(srv.url("/get"))).collect().unwrap();
        assert_eq!(b, b"keep=1");
    }
    {
        let c = Client::new(Config { profile_dir: Some(base.join("inc")), incognito: true, ..Config::default() }).unwrap();
        c.allow_http("127.0.0.1");
        c.fetch(Request::navigate(srv.url("/set"))).collect().unwrap();
        c.flush().unwrap();
    }
    assert!(!base.join("inc").exists(), "incognito no escribe en disco");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn explicit_proxy_absolute_form() {
    let srv = serve(|s, req, _| respond(s, "200 OK", &[], req.line().as_bytes()));
    let c = Client::new(Config { proxy: Some(Proxy { host: "127.0.0.1".into(), port: srv.addr.port() }), ..Config::default() }).unwrap();
    c.allow_http("origin.example");
    let (_, b, _) = c.fetch(Request::get(Url::parse("http://origin.example/p?q").unwrap())).collect().unwrap();
    assert_eq!(b, b"GET http://origin.example/p?q HTTP/1.1");
}

#[test]
fn many_parallel_requests_bounded() {
    let srv = serve(|s, _, _| {
        std::thread::sleep(Duration::from_millis(20));
        respond(s, "200 OK", &[], b"p")
    });
    let c = Client::new(Config { max_workers: 4, ..Config::default() }).unwrap();
    c.allow_http("127.0.0.1");
    let fetches: Vec<_> = (0..40).map(|i| c.fetch(Request::get(srv.url(&format!("/{i}"))))).collect();
    for f in fetches {
        assert_eq!(f.collect().unwrap().1, b"p");
    }
    assert!(srv.conns.load(Ordering::SeqCst) <= 6, "maximo 6 conexiones por host");
}

/// Conexiones de un servidor de prueba que el cliente aun no ha cerrado: las cerradas leen 0 (o
/// fallan) sin esperar.
fn still_open(conns: &Mutex<Vec<TcpStream>>) -> usize {
    let mut g = conns.lock().unwrap();
    g.retain(|o| {
        let _ = o.set_nonblocking(true);
        let mut b = [0u8; 1];
        let alive = match o.peek(&mut b) {
            Err(e) => e.kind() == std::io::ErrorKind::WouldBlock,
            Ok(n) => n > 0,
        };
        let _ = o.set_nonblocking(false);
        alive
    });
    g.len()
}

/// Espera a `what` (el plazo solo es un tope contra cuelgues de la prueba).
fn wait_for(what: &mut dyn FnMut() -> bool, msg: &str) {
    let end = std::time::Instant::now() + Duration::from_secs(60);
    while !what() {
        assert!(std::time::Instant::now() < end, "{msg}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// El tope de conexiones por host (6) se cumple con navegaciones que acaban en descargas largas
/// y con peticiones de documentos del mismo sitio, tambien tras muchas cancelaciones (antes o
/// despues de la cabecera): las canceladas se cierran todas, y despues el servidor nunca tiene
/// mas de 6 abiertas a la vez. Se cuentan las conexiones que el cliente no ha cerrado, no los
/// hilos del servidor (que tardan en enterarse del cierre y darian mas).
#[test]
fn per_host_limit_with_long_downloads_and_cancellations() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let conns = Arc::new(Mutex::new(Vec::<TcpStream>::new()));
    let c2 = conns.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            c2.lock().unwrap().push(s.try_clone().unwrap());
            std::thread::spawn(move || {
                if read_req(&mut s).is_some() {
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=x.bin\r\nContent-Length: 100000000\r\n\r\n");
                    // Cuerpo lento hasta que el cliente cierre.
                    let chunk = [b'a'; 1024];
                    while s.write_all(&chunk).is_ok() {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
            });
        }
    });
    let c = Client::new(Config { response_timeout: Duration::from_secs(5), max_workers: 64, ..Config::default() }).unwrap();
    c.allow_http("127.0.0.1");
    let doc = Url::parse(&format!("http://{addr}/")).unwrap();
    let fetch = |i: usize| {
        let url = Url::parse(&format!("http://{addr}/d{i}")).unwrap();
        if i % 3 == 2 { c.fetch(Request::subresource(url, &doc, Destination::Image, Site::from_url(&doc))) } else { c.fetch(Request::navigate(url)) }
    };
    let head = |f: &mut Fetch| {
        while let Some(ev) = f.recv() {
            if matches!(ev, Event::Head(_)) {
                return;
            }
        }
    };
    // Cancelaciones: tras la cabecera (la siguiente navegacion la sustituye) y enseguida.
    for i in 0..30 {
        let mut f = fetch(i);
        head(&mut f);
        f.canceller().cancel();
        drop(f);
    }
    for i in 30..60 {
        let f = fetch(i);
        f.canceller().cancel();
        drop(f);
    }
    wait_for(&mut || still_open(&conns) == 0, "las canceladas se cierran");
    // Muchas a la vez que se quedan descargando: 6 conexiones y las demas esperan.
    let mut held: Vec<(Fetch, bool)> = (60..85).map(|i| (fetch(i), false)).collect();
    let heads = |held: &mut Vec<(Fetch, bool)>| {
        for (f, got) in held.iter_mut() {
            while let Some(ev) = f.try_recv() {
                *got |= matches!(ev, Event::Head(_));
            }
        }
        held.iter().filter(|h| h.1).count()
    };
    wait_for(&mut || heads(&mut held) >= 6, "6 descargas empiezan");
    // Si el tope no se aplicara, mas conexiones llegarian en este rato.
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(heads(&mut held), 6, "solo 6 empiezan");
    assert_eq!(still_open(&conns), 6, "6 conexiones abiertas");
    // Se sueltan las que descargaban: entran otras 6, y siguen siendo 6.
    held.retain(|h| !h.1);
    wait_for(&mut || heads(&mut held) >= 6, "entran las que esperaban");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(heads(&mut held), 6, "otra vez 6");
    assert_eq!(still_open(&conns), 6, "6 conexiones abiertas");
}

/// Cabecera y fin (tiempos y tamanos) de una peticion.
fn timed(c: &Client, r: Request) -> (ResponseHead, BodyTiming) {
    let mut f = c.fetch(r);
    let mut head = None;
    while let Some(ev) = f.recv() {
        match ev {
            Event::Head(h) => head = Some(*h),
            Event::Done { timing, .. } => return (head.unwrap(), timing),
            Event::Error(e) => panic!("{e:?}"),
            _ => {}
        }
    }
    panic!("sin fin")
}

/// Fetch: un GET o HEAD al mismo origen no lleva `Origin` aunque sea en modo `cors`; un POST al
/// mismo origen si.
#[test]
fn same_origin_get_and_head_send_no_origin() {
    let srv = serve(|s, _, _| respond(s, "200 OK", &[], b""));
    let c = http_client();
    let page = srv.url("/");
    for (method, path, origin) in [(Method::Get, "/g", false), (Method::Head, "/h", false), (Method::Post, "/p", true)] {
        let mut r = Request::cors(method, srv.url(path), &page, Site::from_url(&page));
        r.allow_local_network = true;
        assert!(c.fetch(r).collect().is_ok());
        let sent = srv.reqs.lock().unwrap().iter().rfind(|r| r.line().contains(path)).cloned().unwrap();
        assert_eq!(sent.header("origin"), origin.then(|| page.origin().serialize()), "{path}");
    }
}

/// Con un nombre que hay que resolver (un literal IP no se resuelve), la conexion empieza cuando
/// acaba la resolucion: con los tiempos desordenados el renderer rechaza la respuesta y se cierra.
#[test]
fn resource_timing_orders_name_resolution_before_connect() {
    let srv = serve(|s, _, _| respond(s, "200 OK", &[], b"x"));
    let url = Url::parse(&format!("http://localhost:{}/", srv.addr.port())).unwrap();
    let (h, _) = timed(&http_client(), Request::get(url));
    let t = h.timing;
    assert!(t.timing_allow_passed);
    let seq = [t.fetch_start, t.domain_lookup_start, t.domain_lookup_end, t.connect_start, t.connect_end, t.request_start, t.response_start];
    assert!(seq.windows(2).all(|w| w[0] <= w[1]), "{t:?}");
}

/// Resource Timing desde la red: tiempos en orden y tamanos del estandar en el mismo origen;
/// de otro origen, solo con `Timing-Allow-Origin` (tambien en cada salto de una redireccion); si
/// no, opacos y con los tamanos a 0. La cache da `transferSize` 0.
#[test]
fn resource_timing_and_timing_allow_origin() {
    let srv = serve(|s, req, _| {
        let line = req.line().to_string();
        if line.contains("/redir-sin-tao") {
            return respond(s, "302 Found", &[("Location", "/tao")], b"");
        }
        if line.contains("/redir-tao") {
            return respond(s, "302 Found", &[("Location", "/tao"), ("Timing-Allow-Origin", "*")], b"");
        }
        let gz = rsm_codec::deflate::gzip_compress(&b"comprimido ".repeat(1000));
        let mut h = vec![("Content-Encoding", "gzip"), ("Cache-Control", "max-age=600")];
        if line.contains("/tao") {
            h.push(("Timing-Allow-Origin", "https://otro.example, https://pagina.example"));
        }
        respond(s, "200 OK", &h, &gz)
    });
    let c = http_client();
    let same = srv.url("/");
    let req = |path: &str, initiator: &Url| {
        let mut r = Request::subresource(srv.url(path), initiator, Destination::Script, Site::from_url(initiator));
        r.initiator_address_space = AddressSpace::Local;
        r.cache = CacheMode::NoStore;
        r
    };
    let gz_len = rsm_codec::deflate::gzip_compress(&b"comprimido ".repeat(1000)).len() as u64;
    // Mismo origen.
    let (h, b) = timed(&c, req("/a", &same));
    assert!(h.timing.timing_allow_passed);
    assert_eq!(h.timing.next_hop_protocol, "http/1.1");
    let m = h.timing.marks();
    let seq = [m[2], m[3], m[4], m[5], m[6], m[8], m[10]];
    assert!(seq.windows(2).all(|w| w[0] <= w[1]), "{m:?}");
    assert!(b.response_end >= h.timing.response_start);
    assert_eq!((b.encoded_body_size, b.decoded_body_size, b.transfer_size), (gz_len, 11_000, gz_len + 300));
    // Otro origen sin TAO: opaco; con TAO (en una lista): detalle.
    let other = Url::parse("https://pagina.example/").unwrap();
    let (h, b) = timed(&c, req("/a", &other));
    assert!(!h.timing.timing_allow_passed);
    assert_eq!(h.timing.marks(), [0; rsm_net::timing::MARKS]);
    assert_eq!(h.timing.next_hop_protocol, "");
    assert_eq!((b.encoded_body_size, b.decoded_body_size, b.transfer_size), (0, 0, 0));
    let (h, _) = timed(&c, req("/tao", &other));
    assert!(h.timing.timing_allow_passed);
    // La respuesta opaca (sin CORS) no mide su cuerpo aunque pase TAO.
    let (_, b) = timed(&c, req("/tao", &other));
    assert_eq!(b.encoded_body_size, 0);
    // Una redireccion sin TAO lo estropea para siempre; con TAO en todos los saltos, no.
    let (h, _) = timed(&c, req("/redir-sin-tao", &other));
    assert!(!h.timing.timing_allow_passed);
    let (h, _) = timed(&c, req("/redir-tao", &other));
    assert!(h.timing.timing_allow_passed);
    assert!(h.timing.redirect_start <= h.timing.redirect_end && h.timing.redirect_end <= h.timing.fetch_start && h.timing.redirect_end > 0);
    // De la cache: sin transferencia.
    let mut cached = Request::get(srv.url("/cache"));
    cached.cache = CacheMode::Default;
    let _ = timed(&c, cached.clone());
    let (h, b) = timed(&c, cached);
    assert!(h.timing.from_cache && h.from_cache);
    assert_eq!(b.transfer_size, 0);
    assert_eq!(b.decoded_body_size, 11_000);
}

/// `Authorization` no cruza de origen: se quita en la redireccion a otro origen (en cualquier
/// modo) y el comodin `*` de `Access-Control-Allow-Headers` no la cubre.
#[test]
fn rev_authorization() {
    let b = serve(|s, req, _| {
        let line = req.line().to_string();
        let origin = req.header("origin").unwrap_or_default();
        if line.starts_with("OPTIONS") {
            let allow = if line.contains("/star") { "*" } else { "authorization, x-a" };
            return respond(
                s,
                "204 No Content",
                &[("Access-Control-Allow-Origin", &origin), ("Access-Control-Allow-Methods", "GET"), ("Access-Control-Allow-Headers", allow)],
                b"",
            );
        }
        respond(s, "200 OK", &[("Access-Control-Allow-Origin", &origin)], b"b")
    });
    let b_addr = b.addr;
    let a = serve(move |s, req, _| {
        let line = req.line().to_string();
        if line.contains("/redir") {
            respond(s, "307 Temporary Redirect", &[("Location", &format!("http://{b_addr}/final"))], b"")
        } else if line.contains("/tostar") {
            respond(s, "307 Temporary Redirect", &[("Location", &format!("http://{b_addr}/star"))], b"")
        } else {
            respond(s, "200 OK", &[], b"a")
        }
    });
    let c = http_client();
    let doc = a.url("/");
    let mk = |url: Url, mode: Mode| {
        let mut r = Request::cors(Method::Get, url, &doc, Site::from_url(&doc));
        r.mode = mode;
        r.allow_local_network = true;
        r.headers.append("authorization", "Bearer secreto");
        r.headers.append("x-a", "1");
        r
    };
    let at_b = |from: usize| b.reqs.lock().unwrap()[from..].to_vec();
    let leaked = |reqs: &[Req]| reqs.iter().any(|r| r.header("authorization").is_some());

    // CORS a A que redirige a B: B no ve la cabecera, ni en el preflight ni en el GET.
    let _ = c.fetch(mk(a.url("/redir"), Mode::Cors)).collect();
    let seen = at_b(0);
    assert!(!seen.is_empty(), "la redireccion llega a B");
    assert!(!leaked(&seen), "{seen:?}");

    // CORS a A que redirige a B/star: tras quitarla, `*` cubre `x-a` y la peticion sigue sin ella.
    let from = b.count();
    let _ = c.fetch(mk(a.url("/tostar"), Mode::Cors)).collect();
    let seen = at_b(from);
    assert!(!seen.is_empty() && !leaked(&seen), "{seen:?}");

    // CORS directo a B con `*`: el comodin no cubre `authorization`; sin GET.
    let from = b.count();
    let e = c.fetch(mk(b.url("/star"), Mode::Cors)).collect().unwrap_err();
    assert!(matches!(e, NetError::Blocked(BlockReason::Cors(_))), "{e:?}");
    assert!(at_b(from).iter().all(|r| !r.line().starts_with("GET")), "{:?}", at_b(from));

    // Mismo origen: la redireccion a otro origen falla sin tocar B.
    let from = b.count();
    assert!(c.fetch(mk(a.url("/redir"), Mode::SameOrigin)).collect().is_err());
    assert_eq!(b.count(), from);

    // Sin CORS: la redireccion tambien quita la cabecera.
    let from = b.count();
    let _ = c.fetch(mk(a.url("/redir"), Mode::NoCors)).collect();
    let seen = at_b(from);
    assert!(!seen.is_empty(), "la redireccion llega a B");
    assert!(!leaked(&seen), "{seen:?}");
}

/// Plazos que solo evitan que la prueba cuelgue.
fn patient_client() -> Client {
    let c = Client::new(Config { response_timeout: Duration::from_secs(60), read_timeout: Duration::from_secs(60), ..Config::default() }).unwrap();
    c.allow_http("127.0.0.1");
    c
}

fn send(c: &Client, url: Url, method: Method) -> Result<u16, NetError> {
    let mut r = Request::navigate(url);
    if method == Method::Post {
        r.body = Body::from("a=1");
    }
    r.method = method;
    c.fetch(r).collect().map(|x| x.0.status)
}

/// Una conexion reutilizada que se cierra al pedir: como Chrome, la peticion se repite en otra, sea
/// GET o POST, si no llego nada de la respuesta; el servidor la recibe entonces dos veces, y una
/// sola si llego algo.
#[test]
fn a_reused_connection_that_closes_is_retried_only_without_a_response() {
    for method in [Method::Get, Method::Post] {
        for (last_words, ok, times) in [
            ("", true, 2),
            ("HTTP/1.1 408 Request Timeout\r\nContent-Length: 0\r\n\r\n", true, 2),
            ("HTTP/1.1 200 OK\r\nX-A: 1", false, 1),
            ("HTTP/1.1 100 Continue\r\n\r\n", false, 1),
        ] {
            // La segunda peticion del servidor recibe `last_words` y el cierre.
            let srv = serve(move |s, _, i| {
                if i == 1 {
                    let _ = s.write_all(last_words.as_bytes());
                    return false;
                }
                respond(s, "200 OK", &[], b"ok")
            });
            let c = patient_client();
            assert_eq!(send(&c, srv.url("/warm"), Method::Get).unwrap(), 200);
            let r = send(&c, srv.url("/x"), method.clone());
            assert_eq!(r.is_ok(), ok, "{method:?} {last_words:?}: {r:?}");
            assert_eq!(srv.count(), 1 + times, "{method:?} {last_words:?}");
        }
    }
}

#[test]
fn retries_are_bounded_and_a_new_connection_is_not_retried() {
    // Siempre cierra: en una conexion nueva no se repite.
    let srv = serve(|_, _, _| false);
    assert!(send(&patient_client(), srv.url("/x"), Method::Post).is_err());
    assert_eq!(srv.count(), 1);
    // En una reutilizada se repite en una nueva, y ahi se acaba.
    let srv = serve(|s, _, i| i == 0 && respond(s, "200 OK", &[], b"ok"));
    let c = patient_client();
    assert_eq!(send(&c, srv.url("/warm"), Method::Get).unwrap(), 200);
    assert!(send(&c, srv.url("/x"), Method::Post).is_err());
    assert_eq!(srv.count(), 3);
    // Un 408 en una conexion nueva es una respuesta como las demas.
    let srv = serve(|s, _, _| respond(s, "408 Request Timeout", &[], b""));
    assert_eq!(send(&patient_client(), srv.url("/x"), Method::Post).unwrap(), 408);
    assert_eq!(srv.count(), 1);
}

/// Cortada con RST (se cierra con datos sin leer), como con FIN.
#[test]
fn a_reused_connection_reset_by_the_server_is_retried() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut first, _) = l.accept().unwrap();
        read_req(&mut first).unwrap();
        assert!(respond(&mut first, "200 OK", &[], b"ok"));
        assert_eq!(first.read(&mut [0u8; 1]).unwrap(), 1);
        drop(first);
        let (mut second, _) = l.accept().unwrap();
        let req = read_req(&mut second).unwrap();
        assert!(respond(&mut second, "200 OK", &[], b"ok"));
        req.body
    });
    let c = patient_client();
    let url = Url::parse(&format!("http://{addr}/")).unwrap();
    assert_eq!(send(&c, url.clone(), Method::Get).unwrap(), 200);
    assert_eq!(send(&c, url, Method::Post).unwrap(), 200);
    assert_eq!(server.join().unwrap(), b"a=1");
}

/// Bytes reconocibles: con uno cambiado, de sitio o de mas, la suma no sale.
fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i.wrapping_mul(31) % 251) as u8).collect()
}

fn checksum(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

/// Lee la cabecera de una peticion, sin tocar su cuerpo.
fn read_request_head(s: &mut TcpStream) -> String {
    let (mut head, mut b) = (Vec::new(), [0u8; 1]);
    while !head.ends_with(b"\r\n\r\n") && matches!(s.read(&mut b), Ok(1)) {
        head.push(b[0]);
    }
    String::from_utf8_lossy(&head).into_owned()
}

fn post(url: Url, body: Vec<u8>, sent: &Arc<Mutex<Vec<u64>>>) -> Request {
    let mut r = Request::navigate(url);
    r.method = Method::Post;
    r.body = Body::from(body);
    let sent = sent.clone();
    r.upload_progress = Some(UploadProgress(Arc::new(move |n| sent.lock().unwrap().push(n))));
    r
}

#[test]
fn large_bodies_arrive_whole_and_report_what_was_sent() {
    let srv = serve(|s, r, _| {
        let answer = format!("{} {}", r.body.len(), checksum(&r.body));
        respond(s, "200 OK", &[], answer.as_bytes())
    });
    let c = http_client();
    for len in [5 << 20, 50 << 20, 200 << 20] {
        let body = pattern(len);
        let want = format!("{len} {}", checksum(&body));
        let sent = Arc::new(Mutex::new(Vec::new()));
        let (head, got, _) = c.fetch(post(srv.url("/subida"), body, &sent)).collect().unwrap();
        assert_eq!((head.status, String::from_utf8_lossy(&got).into_owned()), (200, want), "{len}");
        let sent = sent.lock().unwrap();
        assert!(sent.len() > 1 && sent.is_sorted() && sent.last() == Some(&(len as u64)), "{len}: {:?}", sent.last());
        // El servidor guarda cada cuerpo: no se acumulan.
        srv.reqs.lock().unwrap().clear();
    }
}

/// Un 413 o un 401 que llega con el cuerpo a medias es la respuesta de la peticion.
#[test]
fn an_answer_before_the_body_is_read_reaches_the_page() {
    for status in ["413 Payload Too Large", "401 Unauthorized"] {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            read_request_head(&mut s);
            assert!(respond(&mut s, status, &[("Connection", "close")], b"no"));
            // Lee lo que aun llegue, sin guardarlo, hasta que el cliente cierre.
            let (mut b, mut total) = (vec![0u8; 64 << 10], 0usize);
            while let Ok(n @ 1..) = s.read(&mut b) {
                total += n;
            }
            total
        });
        let sent = Arc::new(Mutex::new(Vec::new()));
        let url = Url::parse(&format!("http://{addr}/")).unwrap();
        let c = http_client();
        let (head, body, _) = c.fetch(post(url, pattern(64 << 20), &sent)).collect().unwrap();
        assert_eq!((head.status.to_string(), body), (status[..3].to_string(), b"no".to_vec()));
        // La conexion no vuelve al pool: el servidor la ve cerrarse sin el cuerpo entero.
        assert!(server.join().unwrap() < 64 << 20);
    }
}

#[test]
fn cancelling_an_upload_closes_the_connection_with_the_body_unfinished() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        read_request_head(&mut s);
        // Lee el primer MiB y despacio: la peticion se cancela entretanto.
        let (mut b, mut total) = (vec![0u8; 64 << 10], 0usize);
        while let Ok(n @ 1..) = s.read(&mut b) {
            total += n;
            if total >= 1 << 20 {
                let _ = wait.recv_timeout(Duration::from_secs(60));
            }
        }
        total
    });
    let sent = Arc::new(Mutex::new(Vec::new()));
    let url = Url::parse(&format!("http://{addr}/")).unwrap();
    let c = http_client();
    let fetch = c.fetch(post(url, pattern(128 << 20), &sent));
    let end = Instant::now() + Duration::from_secs(60);
    while sent.lock().unwrap().is_empty() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(fetch);
    drop(go);
    assert!(server.join().unwrap() < 128 << 20);
}

/// Un cuerpo que dice cuando lo sueltan.
#[derive(Debug)]
struct Watched(Vec<u8>, Arc<AtomicBool>);

impl BodyStore for Watched {
    fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.1.store(true, Ordering::SeqCst);
    }
}

/// Con un servidor que no lee, abandonar la peticion suelta el cuerpo sin esperar a que la escritura
/// venza.
#[test]
fn cancelling_an_upload_the_server_does_not_read_releases_the_body() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        read_request_head(&mut s);
        let _ = wait.recv_timeout(Duration::from_secs(600));
    });
    // El plazo de escritura, tan largo que solo cancelar puede soltarlo antes de que la prueba acabe.
    let c = Client::new(Config { connect_timeout: Duration::from_secs(600), ..Config::default() }).unwrap();
    c.allow_http("127.0.0.1");
    let (dropped, sent) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
    let mut r = Request::navigate(Url::parse(&format!("http://127.0.0.1:{}/subida", addr.port())).unwrap());
    r.method = Method::Post;
    r.body = Body::Stored(Arc::new(Watched(vec![7; 64 << 20], dropped.clone())));
    let count = sent.clone();
    r.upload_progress = Some(UploadProgress(Arc::new(move |n| count.store(n, Ordering::SeqCst))));
    let fetch = c.fetch(r);
    let cancel = fetch.canceller();
    let reader = std::thread::spawn(move || {
        let mut fetch = fetch;
        while fetch.recv().is_some() {}
    });
    // Parada: lo enviado deja de crecer al llenarse los buferes.
    let end = Instant::now() + Duration::from_secs(60);
    let mut last = 0;
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let now = sent.load(Ordering::SeqCst);
        if (now > 0 && now == last) || Instant::now() >= end {
            break;
        }
        last = now;
    }
    cancel.cancel();
    let end = Instant::now() + Duration::from_secs(120);
    while !dropped.load(Ordering::SeqCst) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(dropped.load(Ordering::SeqCst), "el cuerpo sigue en memoria: {} bytes enviados", sent.load(Ordering::SeqCst));
    reader.join().unwrap();
    let _ = done.send(());
    server.join().unwrap();
}

/// Un cuerpo que no esta en memoria: se hace al leerlo, con los bytes de [`pattern`].
#[derive(Debug)]
struct Made {
    len: u64,
    /// Lo que de verdad da: menos que `len` es un archivo que encogio.
    gives: u64,
    opened: Arc<AtomicUsize>,
    released: Arc<AtomicUsize>,
}

impl Made {
    fn new(len: u64, gives: u64) -> Arc<Made> {
        Arc::new(Made { len, gives, opened: Arc::default(), released: Arc::default() })
    }
}

impl BodySource for Made {
    fn len(&self) -> u64 {
        self.len
    }

    fn open(&self) -> std::io::Result<Box<dyn Read + Send>> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(MadeReader { at: 0, end: self.gives, released: self.released.clone() }))
    }
}

struct MadeReader {
    at: u64,
    end: u64,
    released: Arc<AtomicUsize>,
}

impl Read for MadeReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = out.len().min((self.end - self.at) as usize);
        for b in &mut out[..n] {
            *b = ((self.at as usize).wrapping_mul(31) % 251) as u8;
            self.at += 1;
        }
        Ok(n)
    }
}

impl Drop for MadeReader {
    fn drop(&mut self) {
        self.released.fetch_add(1, Ordering::SeqCst);
    }
}

fn streamed(url: Url, source: &Arc<Made>, sent: &Arc<Mutex<Vec<u64>>>) -> Request {
    let mut r = post(url, Vec::new(), sent);
    r.body = Body::Stream(source.clone());
    r
}

#[test]
fn a_body_read_as_it_leaves_arrives_whole_and_is_read_again_to_repeat_it() {
    let srv = serve(|s, r, _| {
        if r.line().contains("/aqui") {
            return respond(s, "307 Temporary Redirect", &[("Location", "/alli")], b"");
        }
        let answer = format!("{} {} {}", r.header("content-length").unwrap(), r.body.len(), checksum(&r.body));
        respond(s, "200 OK", &[], answer.as_bytes())
    });
    let c = http_client();
    let len = 50 << 20;
    let want = format!("{len} {len} {}", checksum(&pattern(len)));
    for (path, times) in [("/alli", 1), ("/aqui", 2)] {
        let (source, sent) = (Made::new(len as u64, len as u64), Arc::default());
        let (head, got, _) = c.fetch(streamed(srv.url(path), &source, &sent)).collect().unwrap();
        assert_eq!((head.status, String::from_utf8_lossy(&got).into_owned()), (200, want.clone()), "{path}");
        assert_eq!(source.opened.load(Ordering::SeqCst), times, "{path}");
        assert_eq!(sent.lock().unwrap().last(), Some(&(len as u64)), "{path}");
        srv.reqs.lock().unwrap().clear();
    }
}

/// Lo que ya no se puede leer corta la peticion: ni se rellena ni se repite, aunque fuera una
/// conexion reutilizada.
#[test]
fn a_body_that_cannot_be_read_whole_fails_the_request_and_is_not_repeated() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        read_req(&mut s).unwrap();
        assert!(respond(&mut s, "200 OK", &[], b"ok"));
        let head = read_request_head(&mut s);
        let (mut b, mut total) = (vec![0u8; 64 << 10], 0usize);
        while let Ok(n @ 1..) = s.read(&mut b) {
            total += n;
        }
        (head, total)
    });
    let c = patient_client();
    let url = Url::parse(&format!("http://{addr}/")).unwrap();
    assert_eq!(send(&c, url.clone(), Method::Get).unwrap(), 200);
    let source = Made::new(8 << 20, 3 << 20);
    assert!(c.fetch(streamed(url, &source, &Arc::default())).collect().is_err());
    let (head, total) = server.join().unwrap();
    assert!(head.to_ascii_lowercase().contains("content-length: 8388608\r\n"), "{head}");
    assert!(total <= 3 << 20, "{total}");
    assert_eq!((source.opened.load(Ordering::SeqCst), source.released.load(Ordering::SeqCst)), (1, 1));
}

/// Abandonar la peticion suelta la fuente (el archivo que tuviera abierto), aunque el servidor no lea.
#[test]
fn cancelling_a_streamed_upload_releases_its_source() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        read_request_head(&mut s);
        let _ = wait.recv_timeout(Duration::from_secs(600));
    });
    let c = Client::new(Config { connect_timeout: Duration::from_secs(600), ..Config::default() }).unwrap();
    c.allow_http("127.0.0.1");
    let (source, sent) = (Made::new(1 << 30, 1 << 30), Arc::new(Mutex::new(Vec::new())));
    let url = Url::parse(&format!("http://127.0.0.1:{}/subida", addr.port())).unwrap();
    let mut fetch = c.fetch(streamed(url, &source, &sent));
    let cancel = fetch.canceller();
    let reader = std::thread::spawn(move || while fetch.recv().is_some() {});
    let end = Instant::now() + Duration::from_secs(120);
    while sent.lock().unwrap().is_empty() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    cancel.cancel();
    while source.released.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < end, "la fuente sigue abierta");
        std::thread::sleep(Duration::from_millis(5));
    }
    reader.join().unwrap();
    let _ = done.send(());
    server.join().unwrap();
}
