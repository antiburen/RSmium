//! Lo que una pagina hace con sus marcos y con las ventanas que abre, de extremo a extremo con el
//! navegador entero y el renderer en su sandbox. Lo que ven los scripts se sabe por lo que piden
//! despues al servidor.
//!
//! Servidores solo en 127.0.0.1 y 127.0.0.2.
#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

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
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// `dio(...)` deja en el registro del servidor `/dio/a/b/...`.
const DIO: &str = "const dio = (...x) => fetch('/dio/' + x.map(v => encodeURIComponent(String(v))).join('/'), { keepalive: true });";

struct Sites {
    port: u16,
    /// Las rutas pedidas, por orden, con su `Referer` en `/ref`.
    log: Arc<Mutex<Vec<String>>>,
}

impl Sites {
    /// Lo que dieron los scripts, sin `/dio/`, sin `%xx`.
    fn answers(&self) -> Vec<String> {
        self.log.lock().unwrap().iter().filter_map(|p| p.strip_prefix("/dio/").map(decode)).collect()
    }

    fn requests(&self, path: &str) -> Vec<String> {
        self.log.lock().unwrap().iter().filter(|p| p.split(' ').next() == Some(path)).cloned().collect()
    }
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok())).flatten();
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Un enlace o boton que llena la ventana, para pulsarlo en cualquier sitio.
const BIG: &str = "<style>#go{position:fixed;left:0;top:0;width:100%;height:100%}</style>";

/// El documento de cada ruta y sus cabeceras de mas. `a` y `b` son los dos origenes.
fn page(path: &str, a: &str, b: &str) -> (String, &'static str) {
    let name = path.split('?').next().unwrap_or(path);
    let body = match name {
        // Marcos: `src = src`, `location.assign` en el del mismo origen y la `location` ajena.
        "/marcos" => format!(
            r#"<!doctype html><title>cargando</title><body>
<iframe id=f src="/hijo"></iframe><iframe id=g src="{b}/hijo?ajeno"></iframe>
<script>{DIO}
const f = document.getElementById('f'), g = document.getElementById('g');
onload = () => {{
  let n = 0;
  f.onload = () => {{
    n++;
    if (n === 1) {{ f.contentWindow.location.assign('/hijo?asignado'); return; }}
    if (n === 2) {{ f.contentWindow.location.replace('/hijo?sustituido'); return; }}
    let texto, llamada;
    try {{ texto = String(g.contentWindow.location); }} catch (e) {{ texto = e.name; }}
    try {{ llamada = location.toString.call(g.contentWindow.location); }} catch (e) {{ llamada = e.name; }}
    dio('ajena', texto, llamada).then(() => document.title = 'listo');
  }};
  f.src = f.src;
}};
</script>"#
        ),
        "/hijo" => format!("<!doctype html><script>{DIO} dio('hijo', location.search.slice(1));</script>"),
        // Una navegacion de la pagina lleva el referente que diga su politica.
        "/politica" => r#"<!doctype html><title>politica</title><meta name=referrer content=origin><script>location = '/ref?1';</script>"#.into(),
        "/ref" => format!(
            r#"<!doctype html><title>cargando</title>{BIG}<a id=go rel=noreferrer href="/ref?2">seguir</a>
<script>{DIO} dio('referente', location.search.slice(1), document.referrer).then(() => document.title = 'ref' + location.search.slice(1));</script>"#
        ),
        // Un inicio de sesion en una ventana emergente: cruza de origen, vuelve, entrega una
        // ficha a quien la abrio y se cierra.
        "/app" => format!(
            r#"<!doctype html><title>listo</title>{BIG}<button id=go>entrar</button><script>{DIO}
let w;
onmessage = e => dio('mensaje', e.origin, e.data, e.source === w);
go.onclick = () => {{
  w = window.open('/entrar/inicio', 'entrada', 'popup,width=500,height=600');
  dio('abierta', w !== null, w && w.closed, window.opener);
  const t = setInterval(() => {{ if (w.closed) {{ clearInterval(t); dio('cerrada').then(() => document.title = 'fin'); }} }}, 50);
}};
</script>"#
        ),
        "/entrar/inicio" => format!("<!doctype html><script>location = '{b}/proveedor';</script>"),
        "/proveedor" => format!(
            r#"<!doctype html><script>{DIO}
dio('proveedor', opener !== null, opener && opener.closed, name).then(() => location = '{a}/entrar/hecho');
</script>"#
        ),
        "/entrar/hecho" => format!(
            r#"<!doctype html><script>{DIO}
opener.postMessage('a otro origen', '{b}');
opener.postMessage('ficha', '{a}');
dio('hecho', name, opener !== null, opener.location === opener.window.location).then(() => close());
</script>"#
        ),
        // Sin gesto, con `noopener`, enlaces y nombres.
        "/abre" => format!(
            r#"<!doctype html><title>cargando</title>{BIG}<button id=go>abrir</button><script>{DIO}
dio('sin_gesto', window.open('/nada?sin_gesto'));
let paso = 0, w;
go.onclick = () => {{
  paso++;
  if (paso === 1) dio('noopener', window.open('/dice?noopener', '_blank', 'noopener'));
  if (paso === 2) {{
    w = window.open('/dice?primera', 'n');
    dio('doble', window.open('/nada?doble'));
  }}
  if (paso === 3) dio('mismo', window.open('/dice?segunda', 'n') === w);
  if (paso === 4) {{ w.close(); dio('cerrada', w.closed); }}
}};
onload = () => document.title = 'listo';
</script>"#
        ),
        "/dice" => format!(
            r#"<!doctype html><script>{DIO}
dio('dice', location.search.slice(1), opener !== null, name).then(() => document.title = location.search.slice(1));
</script>"#
        ),
        "/enlaces" => format!(
            r#"<!doctype html><title>listo</title>{BIG}<a id=go target=_blank href="/dice?enlace">abrir</a><script>{DIO}
onmessage = () => 0;
onclick = () => setTimeout(() => {{ go.rel = 'opener'; go.href = '/dice?con_opener'; }});
</script>"#
        ),
        // `Cross-Origin-Opener-Policy` corta la relacion; una pestana no abierta no se cierra.
        "/corta" => format!(
            r#"<!doctype html><title>listo</title>{BIG}<button id=go>abrir</button><script>{DIO}
close();
dio('sigo', window.closed);
go.onclick = () => {{
  const w = window.open('/aislada');
  const t = setInterval(() => {{ if (w.closed) {{ clearInterval(t); w.postMessage('hola', '*'); dio('cortada', w.closed).then(() => document.title = 'fin'); }} }}, 50);
}};
</script>"#
        ),
        "/aislada" => format!("<!doctype html><script>{DIO} onmessage = () => dio('recibido'); dio('aislada', opener === null, name).then(() => document.title = 'aislada');</script>"),
        // La cierra el usuario.
        "/mano" => format!(
            r#"<!doctype html><title>listo</title>{BIG}<button id=go>abrir</button><script>{DIO}
go.onclick = () => {{
  const w = window.open('/dice?mano');
  const t = setInterval(() => {{ if (w.closed) {{ clearInterval(t); dio('a_mano', w.closed).then(() => document.title = 'fin'); }} }}, 50);
}};
</script>"#
        ),
        // Un marco aislado sin `allow-popups` no abre ventanas.
        "/aislado" => r#"<!doctype html><title>cargando</title><script>onmessage = () => document.title = 'hecho';</script><iframe sandbox="allow-scripts allow-same-origin" src="/dentro"></iframe>"#.into(),
        "/dentro" => format!(
            "<!doctype html><script>{DIO} dio('aislado', window.open('/nada?aislado')).then(() => parent.postMessage('hecho', '*'));</script>"
        ),
        // Con `allow-popups` y sin escapar, las ventanas que abre heredan su aislamiento.
        "/hereda" => r#"<!doctype html><title>listo</title><style>iframe{position:fixed;left:0;top:0;width:100%;height:100%;border:0}</style><iframe sandbox="allow-scripts allow-popups" src="/botones"></iframe>"#.into(),
        "/botones" => format!(
            r#"<!doctype html>{BIG}<a id=go target=_blank href="/quien?enlace">abrir</a><script>
let n = 0;
onclick = e => {{ if (++n === 1) {{ e.preventDefault(); window.open('/quien?script'); }} }};
</script>"#
        ),
        // `sessionStorage` de las ventanas que abre una pagina.
        "/almacen" => format!(
            r#"<!doctype html><title>listo</title>{BIG}<button id=go>abrir</button><script>{DIO}
sessionStorage.setItem('k', 'a');
let n = 0;
const enlace = (rel, q) => {{ const a = document.createElement('a'); a.href = '/ve?' + q; a.target = '_blank'; a.rel = rel; document.body.append(a); a.click(); }};
go.onclick = () => {{
  n++;
  // Lo escrito justo antes de abrirla tambien va en la copia.
  if (n === 1) {{ sessionStorage.setItem('k', 'b'); window.open('/ve?abierta'); }}
  if (n === 2) window.open('/ve?sin', '_blank', 'noopener');
  if (n === 3) enlace('opener', 'rel');
  if (n === 4) enlace('', 'enlace');
  if (n === 5) dio('ve', 'madre', sessionStorage.getItem('k')).finally(() => document.title = 'madre');
}};
</script>"#
        ),
        // Cuenta lo que ve y lo cambia: es una copia, no lo de la madre.
        "/ve" => format!(
            r#"<!doctype html><title>cargando</title><script>{DIO} const q = location.search.slice(1), v = sessionStorage.getItem('k') || 'nada';
sessionStorage.setItem('k', 'hija'); dio('ve', q, v).finally(() => document.title = q + '_' + v);</script>"#
        ),
        "/quien" => format!(
            r#"<!doctype html><script>{DIO} const q = location.search.slice(1); dio('quien', q, origin).finally(() => document.title = q);</script>"#
        ),
        // Un marco aislado sin `allow-top-navigation` no cierra la ventana por la de verdad de su
        // padre (comparten agente); uno sin aislar, si.
        "/cierra" => format!(
            r#"<!doctype html><title>listo</title>{BIG}<button id=go>abrir</button><script>{DIO}
let w;
onmessage = e => {{
  if (e.data === 'intentado') w.postMessage('sigues', '*');
  else {{
    dio('viva', w.closed);
    w.postMessage('cierra', '*');
    const t = setInterval(() => {{ if (w.closed) {{ clearInterval(t); dio('cerrada').then(() => document.title = 'fin'); }} }}, 50);
  }}
}};
go.onclick = () => w = window.open('/cerrable');
</script>"#
        ),
        "/cerrable" => r#"<!doctype html><iframe sandbox="allow-scripts allow-same-origin" src="/cierra_aislado"></iframe><script>
onmessage = e => {
  if (e.data === 'hecho') opener.postMessage('intentado', '*');
  else if (e.data === 'sigues') opener.postMessage('sigo', '*');
  else if (e.data === 'cierra') document.body.appendChild(document.createElement('iframe')).src = '/cierra_libre';
};
</script>"#
            .into(),
        "/cierra_aislado" => "<!doctype html><script>parent.close(); top.close(); parent.postMessage('hecho', '*');</script>".into(),
        "/cierra_libre" => "<!doctype html><script>top.close();</script>".into(),
        // Con una pregunta nuestra a la vista no sale otra ventana ni pestana que la tape.
        "/pregunta" => format!(
            r#"<!doctype html><title>listo</title>{BIG}<button id=go>abrir</button><script>{DIO}
let paso = 0, w;
onmessage = () => {{ w.focus(); dio('llego').then(() => document.title = 'sigue'); }};
go.onclick = () => {{
  if (++paso === 1) Notification.requestPermission();
  else w = window.open('/avisa', '_blank', 'popup,width=500,height=500,left=-4000,top=-4000');
}};
</script>"#
        ),
        // Un marco de otro origen no navega la ventana que abrio la pagina, ni por su nombre.
        "/con_marco" => format!(
            r#"<!doctype html><title>cargando</title>{BIG}<button id=go>abrir</button><iframe id=f src="{b}/marco_ajeno"></iframe><script>{DIO}
go.onclick = () => window.open('/avisa', 'n');
onmessage = e => {{ if (e.data === 'abierta') f.contentWindow.postMessage('prueba', '*'); else dio('marco', e.data).then(() => document.title = 'fin'); }};
onload = () => document.title = 'listo';
</script>"#
        ),
        "/avisa" => "<!doctype html><title>avisa</title><script>opener.postMessage('abierta', '*');</script>".into(),
        "/marco_ajeno" => format!("<!doctype html><script>onmessage = () => parent.postMessage(String(window.open('{a}/nada?marco', 'n')), '*');</script>"),
        // Dos ventanas con `beforeunload`: la una navega o cierra la otra.
        "/editor" => format!(
            r#"<!doctype html><title>listo</title>{BIG}<button id=go>abrir</button><script>
let w;
onbeforeunload = e => e.preventDefault();
go.onclick = () => w = window.open('/borrador', 'b');
onmessage = e => {{
  if (e.data === 'abre') window.open('/dice?fuera', 'b');
  else if (e.data === 'navega') w.location = '/dice?fuera';
  else w.close();
  setTimeout(() => e.source.postMessage(e.data, '*'));
}};
</script>"#
        ),
        "/borrador" => format!(
            r#"<!doctype html><title>borrador</title>{BIG}<button id=go>seguir</button><script>
let paso = 0;
onbeforeunload = e => e.preventDefault();
onmessage = e => document.title = 'visto-' + e.data;
go.onclick = () => {{
  if (++paso === 1) opener.location = '/dice?fuera';
  else opener.postMessage(paso === 2 ? 'abre' : 'cierra', '*');
}};
</script>"#
        ),
        // Abre una ventana, sondea su direccion y, a cada pulsacion, la manda a un puerto donde
        // no contesta nadie (`p`) o a otro sitio.
        "/direccion" => format!(
            r#"<!doctype html><title>cargando</title><body>{BIG}<button id=go>ir</button><script>
const roto = new URLSearchParams(location.search).get('p');
let w, paso = 0;
const lee = () => {{ try {{ return w.location.pathname; }} catch (e) {{ return e.name; }} }};
go.onclick = () => {{
  if (!w) {{ w = window.open('/direccion_hija'); setInterval(() => document.title = 'ver_' + paso + '_' + lee(), 50); return; }}
  w.location.href = ++paso === 1 ? 'http://127.0.0.1:' + roto + '/x' : '{b}/otra';
}};
document.title = 'listo';
</script>"#
        ),
        "/direccion_hija" => "<!doctype html><title>hija</title><script>onpageshow = e => { if (e.persisted) document.title = 'guardada'; };</script>".into(),
        "/otra" => "<!doctype html><title>otra</title>".into(),
        _ => "<!doctype html><title>nada</title>".into(),
    };
    let more = if name == "/aislada" { "Cross-Origin-Opener-Policy: same-origin\r\n" } else { "" };
    (body, more)
}

/// El mismo contenido en 127.0.0.1 y 127.0.0.2 (dos sitios), en el mismo puerto.
fn sites() -> Sites {
    let first = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = first.local_addr().unwrap().port();
    let second = TcpListener::bind(("127.0.0.2", port)).unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let (a, b) = (format!("http://127.0.0.1:{port}"), format!("http://127.0.0.2:{port}"));
    for l in [first, second] {
        let (log, a, b) = (log.clone(), a.clone(), b.clone());
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let (log, a, b) = (log.clone(), a.clone(), b.clone());
                std::thread::spawn(move || {
                    while let Some(head) = read_head(&mut s) {
                        let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                        let referrer = head.lines().filter_map(|l| l.split_once(':')).find(|h| h.0.eq_ignore_ascii_case("referer"));
                        let entry = if path.starts_with("/ref") { format!("{path} {}", referrer.map_or("-", |h| h.1.trim())) } else { path.clone() };
                        log.lock().unwrap().push(entry);
                        let (page, more) = page(&path, &a, &b);
                        // Las de `/direccion` pueden ir a la cache de ida y vuelta.
                        let store = if path.starts_with("/direccion") { "" } else { "Cache-Control: no-store\r\n" };
                        let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n{store}{more}Content-Length: {}\r\n\r\n", page.len());
                        if s.write_all(out.as_bytes()).and_then(|_| s.write_all(page.as_bytes())).is_err() {
                            return;
                        }
                    }
                });
            }
        });
    }
    Sites { port, log }
}

/// Ejecuta el navegador con `script`; devuelve sus informes y el registro.
fn run(tag: &str, script: &str) -> String {
    let dir = std::env::temp_dir().join(format!("rsmium-ventanas-{tag}-{}", std::process::id()));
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
    assert_eq!(rsmium::app::run(opts, std::time::Instant::now()), 0);
    let report = std::fs::read_to_string(dir.join("informe.txt")).unwrap_or_default();
    let log = std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    for missing in ["no aparecio", "no llego", "plazo agotado"] {
        assert!(!log.contains(missing), "{log}");
    }
    format!("{report}{log}")
}

fn open(port: u16, path: &str, title: &str) -> String {
    format!("navegar http://127.0.0.1:{port}{path}\nesperar_carga\nesperar_titulo {title} 120\n")
}

/// `iframe.src = iframe.src` vuelve a cargar, `location.assign` y `replace` siguen en un marco del
/// mismo origen, la `location` de uno ajeno no se deja convertir a texto y una navegacion de la
/// pagina manda el referente que diga su politica (o la del enlace).
#[test]
fn frames_reload_and_navigations_carry_their_referrer() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let script = [
        open(s.port, "/marcos", "listo"),
        format!("navegar http://127.0.0.1:{}/politica\nesperar_titulo ref1 120\n", s.port),
        "clic 200 300\nesperar_titulo ref2 120\nsalir\n".into(),
    ]
    .concat();
    let log = run("marcos", &script);
    let origin = format!("http://127.0.0.1:{}", s.port);
    assert_eq!(s.requests("/hijo").len(), 2, "{log}");
    assert_eq!(s.requests("/hijo?asignado").len(), 1, "{log}");
    assert_eq!(s.requests("/hijo?sustituido").len(), 1, "{log}");
    assert_eq!(s.requests("/ref?1"), [format!("/ref?1 {origin}/")], "{log}");
    assert_eq!(s.requests("/ref?2"), ["/ref?2 -"], "{log}");
    let answers: Vec<String> = s.answers().into_iter().filter(|a| !a.starts_with("hijo/")).collect();
    assert_eq!(answers, ["ajena/SecurityError/SecurityError".to_string(), format!("referente/1/{origin}/"), "referente/2/".to_string()], "{log}");
}

/// Quien abrio una ventana deja de leer su direccion cuando ella ensena una pagina de error o va
/// a otro sitio, y vuelve a leerla al volver atras, se cargue de nuevo o salga de la cache.
#[test]
fn an_error_page_hides_the_popup_location_and_going_back_shows_it_again() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    // Un puerto en el que no escucha nadie.
    let dead = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let click = "clic 200 300\n";
    let see = |title: &str| format!("tecla ctrl+1\nesperar_titulo {title} 120\n");
    let back = |title: &str, shown: &str| format!("tecla ctrl+2\n{title}\norden volver\nesperar_titulo {shown} 120\n");
    let script = [
        open(s.port, &format!("/direccion?p={dead}"), "listo"),
        format!("{click}esperar_titulo hija 120\n"),
        see("ver_0_/direccion_hija"),
        format!("{click}esperar_titulo ver_1_SecurityError 120\n"),
        // Tras el error se vuelve a cargar.
        back("esperar_carga", "hija"),
        see("ver_1_/direccion_hija"),
        // Una pulsacion en la ventana: sin ella la interfaz se salta, al volver, la entrada que
        // deja sin que la pagina haya tenido gesto.
        format!("tecla ctrl+2\n{click}tecla ctrl+1\n{click}esperar_titulo ver_2_SecurityError 120\n"),
        // Tras otra pagina, el documento sale de la cache de ida y vuelta.
        back("esperar_titulo otra 120", "guardada"),
        see("ver_2_/direccion_hija"),
        "salir\n".into(),
    ]
    .concat();
    let log = run("direccion", &script);
    assert!(s.requests("/otra").len() == 1, "{log}");
}

/// El inicio de sesion de una ventana emergente: la que abre la ve cerrada al final y recibe la
/// ficha de su origen, con `source` igual a lo que devolvio `open`.
#[test]
fn a_sign_in_popup_talks_to_its_opener_across_origins() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let script = [open(s.port, "/app", "listo"), "clic 200 300\nesperar_titulo fin 120\ninforme informe.txt\nsalir\n".into()].concat();
    let log = run("sesion", &script);
    let origin = format!("http://127.0.0.1:{}", s.port);
    let mut answers = s.answers();
    answers.sort();
    let mut expected = vec![
        "abierta/true/false/null".to_string(),
        "cerrada".to_string(),
        "hecho/entrada/true/true".to_string(),
        format!("mensaje/{origin}/ficha/true"),
        "proveedor/true/false/entrada".to_string(),
    ];
    expected.sort();
    assert_eq!(answers, expected, "{log}");
    // La emergente fue a otra ventana y ya no esta.
    assert_eq!(log.lines().filter(|l| l.starts_with("pestana ")).count(), 1, "{log}");
}

/// Sin pulsacion no se abre nada, una pulsacion abre una ventana, `noopener` y `target=_blank` no
/// dan `opener`, un nombre ya abierto se navega sin abrir otra y `close()` la cierra.
#[test]
fn popups_need_a_gesture_and_names_reuse_the_window() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let back = "tecla ctrl+1\n";
    let script = [
        open(s.port, "/abre", "listo"),
        // Cada ventana nueva queda delante: se espera a la suya y se vuelve a la primera.
        format!("clic 200 300\nesperar_titulo noopener 120\n{back}clic 200 300\nesperar_titulo primera 120\n{back}"),
        "clic 200 300\ntecla ctrl+2\nesperar_titulo segunda 120\ninforme informe.txt\n".into(),
        format!("{back}clic 200 300\nesperar_titulo listo 120\ninforme informe.txt\n"),
        open(s.port, "/enlaces", "listo"),
        format!("clic 200 300\nesperar_titulo enlace 120\n{back}clic 200 300\nesperar_titulo con_opener 120\n{back}"),
        open(s.port, "/corta", "listo"),
        "clic 200 300\n".into(),
        format!("esperar_titulo aislada 120\n{back}esperar_titulo fin 120\nsalir\n"),
    ]
    .concat();
    let log = run("nombres", &script);
    let mut answers = s.answers();
    answers.sort();
    let mut expected: Vec<String> = [
        "aislada/true/",
        "cerrada/true",
        "cortada/true",
        "dice/con_opener/true/",
        "dice/enlace/false/",
        "dice/noopener/false/",
        "dice/primera/true/n",
        "dice/segunda/true/n",
        "doble/null",
        "mismo/true",
        "noopener/null",
        "sigo/false",
        "sin_gesto/null",
    ]
    .map(String::from)
    .to_vec();
    expected.sort();
    assert_eq!(answers, expected, "{log}");
    assert!(s.requests("/nada?sin_gesto").is_empty() && s.requests("/nada?doble").is_empty(), "{log}");
}

/// Cerrada a mano, quien la abrio la ve cerrada; un marco aislado sin `allow-popups` recibe `null`
/// y un aviso, sin que se abra nada.
#[test]
fn closed_by_hand_and_refused_to_a_sandboxed_frame() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let script = [
        open(s.port, "/mano", "listo"),
        "clic 200 300\nesperar_titulo mano 120\ntecla ctrl+w\nesperar_titulo fin 120\n".into(),
        format!("navegar http://127.0.0.1:{}/aislado\n", s.port),
        "esperar_titulo hecho 120\nconsola informe.txt\ninforme informe.txt\nsalir\n".into(),
    ]
    .concat();
    let log = run("cerradas", &script);
    let mut answers = s.answers();
    answers.sort();
    assert_eq!(answers, ["a_mano/true", "aislado/null", "dice/mano/true/"], "{log}");
    assert!(s.requests("/nada?aislado").is_empty(), "{log}");
    assert!(log.contains("allow-popups"), "{log}");
    assert_eq!(log.lines().filter(|l| l.starts_with("pestana ")).count(), 1, "{log}");
}

/// La ventana que abre un marco aislado sin `allow-popups-to-escape-sandbox`, con `window.open` o
/// con un enlace, tiene su mismo `sandbox`.
#[test]
fn a_popup_of_a_sandboxed_frame_inherits_its_sandbox() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let script =
        [open(s.port, "/hereda", "listo"), "clic 200 300\nesperar_titulo script 120\ntecla ctrl+1\nclic 200 300\nesperar_titulo enlace 120\nsalir\n".into()]
            .concat();
    let log = run("hereda", &script);
    let mut answers = s.answers();
    answers.sort();
    assert_eq!(answers, ["quien/enlace/null", "quien/script/null"], "{log}");
}

/// Como Chrome: la ventana que conoce a quien la abrio (`window.open`, `rel=opener`) estrena una
/// copia de su `sessionStorage`, y una pestana duplicada tambien; con `noopener`, o desde un
/// enlace a `_blank` sin `rel`, empieza vacia.
#[test]
fn a_window_with_opener_and_a_duplicated_tab_copy_session_storage() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let back = "tecla ctrl+1\nesperar 300\n";
    let script = [
        open(s.port, "/almacen", "listo"),
        format!("clic 200 300\nesperar_titulo abierta_b 120\norden duplicar\nesperar_titulo abierta_hija 120\n{back}"),
        format!("clic 200 300\nesperar_titulo sin_nada 120\n{back}clic 200 300\nesperar_titulo rel_b 120\n{back}"),
        format!("clic 200 300\nesperar_titulo enlace_nada 120\n{back}clic 200 300\nesperar_titulo madre 120\nsalir\n"),
    ];
    let log = run("almacen", &script.concat());
    let mut answers = s.answers();
    answers.sort();
    let want = ["ve/abierta/b", "ve/abierta/hija", "ve/enlace/nada", "ve/madre/b", "ve/rel/b", "ve/sin/nada"];
    assert_eq!(answers, want, "{log}");
}

/// `top.close()` desde un marco del mismo agente lo decide el `sandbox` del marco.
#[test]
fn a_sandboxed_frame_does_not_close_the_window_of_its_agent() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let script = [open(s.port, "/cierra", "listo"), "clic 200 300\nesperar_titulo fin 120\nsalir\n".into()].concat();
    let log = run("cierra", &script);
    assert_eq!(s.answers(), ["viva/false", "cerrada"], "{log}");
}

/// Con una pregunta de permiso a la vista, lo que pide una ventana emergente se abre en una
/// pestana detras, y `focus()` no la trae: nada de la pagina se pone encima de la pregunta.
#[test]
fn a_popup_never_covers_a_permission_question() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let script = [
        open(s.port, "/pregunta", "listo"),
        "clic 200 300\nesperar_permiso 120\nclic 600 500\nesperar_titulo sigue 120\nesperar_permiso 10\ninforme informe.txt\nsalir\n".into(),
    ]
    .concat();
    let log = run("pregunta", &script);
    assert_eq!(s.answers(), ["llego"], "{log}");
    // Los informes son de la primera ventana: la emergente es su segunda pestana.
    assert_eq!(log.lines().filter(|l| l.starts_with("pestana ")).count(), 2, "{log}");
}

/// Lo que puede una ventana no lo heredan sus marcos de otro origen: el nombre de la ventana
/// abierta no les da acceso.
#[test]
fn a_frame_of_another_origin_cannot_reach_the_popup() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let script = [open(s.port, "/con_marco", "listo"), "clic 200 300\nesperar_titulo avisa 120\ntecla ctrl+1\nesperar_titulo fin 120\nsalir\n".into()].concat();
    let log = run("marco", &script);
    assert_eq!(s.answers(), ["marco/null"], "{log}");
    assert!(s.requests("/nada?marco").is_empty(), "{log}");
}

/// Navegar o cerrar otra ventana pregunta antes a su pagina, en los dos sentidos. Si el usuario se
/// queda, lo que la otra ventana vuelva a pedir se descarta hasta que la toque de nuevo.
#[test]
fn another_window_leaves_a_page_only_after_asking_it() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let script = [
        open(s.port, "/editor", "listo"),
        "clic 200 300\nesperar_titulo borrador 120\nsalida cancelar\n".into(),
        // La abierta navega a quien la abrio; despues esa navega a la abierta por su nombre.
        "clic 200 300\nesperar_salida 1 120\nclic 200 300\nesperar_salida 2 120\n".into(),
        // Sin tocarla, otra peticion no pregunta ni navega.
        "js opener.postMessage('navega', '*')\nesperar_titulo visto-navega 120\n".into(),
        "salida salir\nclic 200 300\nesperar_salida 3 120\nesperar_titulo listo 120\nsalidas informe.txt\ninforme informe.txt\nsalir\n".into(),
    ]
    .concat();
    let log = run("salida", &script);
    assert!(log.lines().any(|l| l == "3"), "{log}");
    assert_eq!(log.lines().filter(|l| l.starts_with("pestana ")).count(), 1, "{log}");
}

/// Minimizada, Windows pone la ventana fuera de la pantalla: esa posicion no llega a la pagina (el
/// protocolo no la admite y su proceso se cerraba) y al restaurar sigue viva.
#[test]
fn minimizing_the_window_does_not_close_the_page() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let script = [open(s.port, "/nada", "nada"), "minimizar\nrestaurar\njs document.title='viva'\nesperar_titulo viva 120\nsalir\n".into()].concat();
    run("minimizar", &script);
}
