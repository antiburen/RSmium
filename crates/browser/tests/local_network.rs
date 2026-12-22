//! Proteccion de red local de extremo a extremo: el navegador entero, con el renderer real en su
//! sandbox. Una pagina "publica" (un servidor de 127.0.0.1 que `rsm_net::test_public_port` hace
//! pasar por publico) no alcanza un "router" de la red local (otro servidor de 127.0.0.1), ni al
//! cargarse de la cache ni desde un marco `data:` que crea ella.
#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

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

fn args(entry: &str) -> Vec<std::ffi::OsString> {
    [entry, "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect()
}

fn read_head(s: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(1) => buf.push(b[0]),
            _ => return None,
        }
        if buf.len() > 65536 {
            return None;
        }
    }
    let head = String::from_utf8_lossy(&buf).into_owned();
    // El cuerpo de un POST se lee y se descarta.
    let len = head
        .lines()
        .find_map(|l| l.split_once(':').filter(|(n, _)| n.eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.trim().parse::<usize>().ok()));
    if let Some(n) = len {
        let mut body = vec![0u8; n.min(1 << 20)];
        s.read_exact(&mut body).ok()?;
    }
    Some(head)
}

/// Sirve `page` en `/` (cacheable diez minutos) y una pagina cualquiera en lo demas; cuenta las
/// peticiones a `/`.
fn server(page: String, extra: &'static str) -> (u16, Arc<AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let h2 = hits.clone();
    let page = Arc::new(page);
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let (hits, page) = (h2.clone(), page.clone());
            std::thread::spawn(move || {
                while let Some(head) = read_head(&mut s) {
                    let path = head.split(' ').nth(1).unwrap_or("/").to_string();
                    let body = if path == "/" { page.as_bytes().to_vec() } else { b"<!doctype html><title>otra</title>".to_vec() };
                    if path == "/" {
                        hits.fetch_add(1, Ordering::SeqCst);
                    }
                    let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n{extra}Content-Length: {}\r\n\r\n", body.len());
                    if s.write_all(out.as_bytes()).and_then(|_| s.write_all(&body)).is_err() {
                        return;
                    }
                }
            });
        }
    });
    (port, hits)
}

/// Servidor de la "red local": cuenta todo lo que le llega.
fn router() -> (u16, Arc<AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let h2 = hits.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let hits = h2.clone();
            std::thread::spawn(move || {
                while read_head(&mut s).is_some() {
                    hits.fetch_add(1, Ordering::SeqCst);
                    if s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 23\r\n\r\n<title>router</title>ok").is_err() {
                        return;
                    }
                }
            });
        }
    });
    (port, hits)
}

/// Regresion: una pagina publica que se vuelve a cargar de la cache seguia publica solo hasta
/// la cache (pasaba a local), y un marco `data:` que creaba tambien era local: los dos llegaban
/// a la red local (CSRF contra el router). Ahora ni sus peticiones (POST sin CORS), ni las del
/// marco, ni su navegacion llegan.
#[test]
fn public_page_from_cache_and_its_data_frame_cannot_reach_the_local_network() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (rport, router_hits) = router();
    let page = format!(
        r#"<!doctype html><title>cargando</title><body><script>
const target = 'http://127.0.0.1:{rport}';
if (!localStorage.getItem('visto')) {{
  localStorage.setItem('visto', '1');
  document.title = 'publica';
}} else (async () => {{
  const r = [];
  try {{ await fetch(target + '/csrf', {{ method: 'POST', mode: 'no-cors', body: 'x' }}); r.push('fetch-llega'); }} catch (e) {{ r.push('fetch-bloqueado'); }}
  const marco = new Promise(res => addEventListener('message', e => res(e.data)));
  const f = document.createElement('iframe');
  f.src = 'data:text/html,' + encodeURIComponent('<script>fetch("' + target + '/marco", {{ method: "POST", mode: "no-cors", body: "x" }}).then(() => parent.postMessage("marco-llega", "*"), () => parent.postMessage("marco-bloqueado", "*"))<' + '/script>');
  document.body.appendChild(f);
  r.push(await marco);
  document.title = 'ataque ' + r.join(' ');
}})();
</script>"#
    );
    let (port, page_hits) = server(page, "Cache-Control: max-age=600\r\n");
    rsm_net::test_public_port(port);
    let dir = std::env::temp_dir().join(format!("rsmium-red-local-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Los plazos solo son topes contra cuelgues de la prueba.
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo publica 120\ntitulo titulos.txt\n\
         navegar http://127.0.0.1:{port}/otra\nesperar_carga\nesperar_titulo otra 120\n\
         navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo ataque 120\ntitulo titulos.txt\n\
         js location.href = 'http://127.0.0.1:{rport}/navegacion'\nesperar_carga\ntitulo titulos.txt\nsalir\n"
    );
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
    assert_eq!(rsmium::app::run(opts, std::time::Instant::now()), 0);
    let titles: Vec<String> = std::fs::read_to_string(dir.join("titulos.txt")).unwrap_or_default().lines().map(str::to_string).collect();
    assert_eq!(page_hits.load(Ordering::SeqCst), 1, "la segunda carga vino de la cache");
    assert_eq!(titles.get(1).map(String::as_str), Some("ataque fetch-bloqueado marco-bloqueado"), "{titles:?}");
    assert_ne!(titles.get(2).map(String::as_str), Some("router"), "{titles:?}");
    assert_eq!(router_hits.load(Ordering::SeqCst), 0, "nada llega a la red local");
    let _ = std::fs::remove_dir_all(&dir);
}
