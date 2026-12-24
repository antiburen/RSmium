//! El navegador entero, con el renderer real en su sandbox: la sesion de «continuar donde lo
//! dejaste» queda como en Chrome al cerrar ventanas y pestanas, al salir y tras un corte, y lo de
//! incognito nunca va a disco.
//!
//! Servidor solo en 127.0.0.1.
#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use rsmium::profile::Profile;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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

/// Las consultas pedidas al servidor, en orden.
type Asked = Arc<Mutex<Vec<String>>>;

fn server() -> (u16, Asked) {
    const PAGE: &str = "<!doctype html><title>lista</title>";
    // Apuntan en `sessionStorage`; la primera y la segunda lo cambian ademas al irse.
    const STORE: &str = "<!doctype html><title>apunta</title><script>sessionStorage.setItem('k', 'puesto'); \
        addEventListener('pagehide', () => sessionStorage.setItem('k', 'al_irse')); document.title = 'lista'</script>";
    const LEAVE: &str = "<!doctype html><title>sale</title><script>sessionStorage.setItem('k', 'puesto'); \
        addEventListener('unload', () => sessionStorage.setItem('k', 'al_salir')); document.title = 'lista'</script>";
    const FIXED: &str = "<!doctype html><title>fijo</title><script>sessionStorage.setItem('k', 'fijo'); document.title = 'lista'</script>";
    const STORED: &str = "<!doctype html><title>almacen</title><script>function ver() { document.title = 's_' + (sessionStorage.getItem('k') || 'nada') } \
        addEventListener('pageshow', ver); ver()</script>";
    // Alta. Va poniendo en el titulo `history.state.n`, el desplazamiento, las entradas que ve, el
    // estado de la actual y si su clave es la que la pagina apunto.
    const TALL: &str = "<!doctype html><title>alta</title><body style='height:5000px'><script>setInterval(function () { \
        var e = navigation.currentEntry, s = history.state; document.title = [s ? s.n : 'nada', Math.round(scrollY), \
        navigation.entries().length, e.getState() || '-', s && s.k === e.key ? 'k' : '-'].join('_') }, 20)</script>";
    // Un formulario con un campo arriba a la izquierda, lo que nunca se guarda y uno que fue de
    // contrasena. En el titulo, lo que tienen.
    const FORM: &str = "<!doctype html><title>formulario</title><body style='margin:0'>\
        <form action=/enviar><input name=nombre style='position:absolute;left:0;top:0;width:300px;height:30px'>\
        <br><br><textarea name=nota></textarea><input type=checkbox name=casilla><input type=radio name=r value=a checked>\
        <input type=radio name=r value=b><select name=lista><option value=1>uno<option value=2>dos</select>\
        <input type=password name=clave><input type=password name=vista><input name=apagado autocomplete=off>\
        <input name=tarjeta autocomplete=cc-number><input name=codigo autocomplete=one-time-code>\
        <input autocomplete=new-password name=nueva><input type=hidden name=oculto></form>\
        <form autocomplete=off><input name=en_apagado></form><input name=suelto><form><input name=numero><input name=cad></form>\
        <input name=cardCvc><script>\
        function q(n) { return document.querySelector('[name=' + n + ']') } q('vista').type = 'text'; addEventListener('unload', function () {}); \
        setInterval(function () { document.title = ['f', q('nombre').value, q('nota').value, +q('casilla').checked, \
        document.querySelector('[name=r]:checked').value, q('lista').value, q('suelto').value, q('clave').value + q('vista').value].join('_') }, 20)</script>";
    // Alta. En el titulo, cuantas veces se ha cargado un documento en la pestana, la parte de la
    // direccion, `history.state.p` y el desplazamiento.
    const DOC: &str = "<!doctype html><title>doc</title><body style='height:5000px'><script>\
        var n = +(sessionStorage.getItem('c') || 0) + 1; sessionStorage.setItem('c', n); setInterval(function () { \
        document.title = ['d', n, location.pathname.slice(5) || 'a', history.state ? history.state.p : '-', Math.round(scrollY)].join('_') }, 20)</script>";
    // En el titulo, si se ha cargado o ha recibido `popstate`, su origen, `history.state.p` y la ultima
    // parte de su direccion.
    const CAGE: &str = "<!doctype html><title>caja</title><script>function ver(como) { document.title = [como, \
        origin === 'null' ? 'opaco' : 'sitio', history.state ? history.state.p : '-', location.pathname.split('/').pop()].join('_') } \
        onpopstate = function () { ver('pop') }; ver('carga')</script>";
    const POSTS: &str = "<!doctype html><title>publica</title><form method=post action='/?enviado'><input name=a value=1></form>";
    // Las respuestas a `/?enviado` y a `/?r-...`; estas ponen en el titulo si son opacas y lo que
    // ven en las cookies.
    const RECEIVED: &str = "<!doctype html><title>recibido</title>";
    const RESULT: &str = "<!doctype html><title>recibido</title><script>document.title = \
        'r_' + (origin === 'null' ? 'opaco' : document.cookie || 'nada')</script>";
    // Un campo arriba a la izquierda dentro de un arbol en sombra. En el titulo, lo que tiene.
    const SHADOW: &str = "<!doctype html><title>sombra</title><body style='margin:0'><x-campo><template shadowrootmode=open>\
        <input name=q style='position:absolute;left:0;top:0;width:300px;height:30px'></template></x-campo><script>\
        setInterval(function () { document.title = 's_' + document.querySelector('x-campo').shadowRoot.querySelector('input').value }, 20)</script>";
    // Tres marcos (`a`, del mismo sitio; `b`, de otro; `c`, del mismo y con `no-store`) y un campo
    // propio. El titulo dice cuantos han hablado y que hay en cada campo.
    const FRAMES: &str = "<!doctype html><title>marcos</title><body style='margin:0'>\
        <input name=arriba style='position:absolute;left:0;top:0;width:300px;height:30px'><style>\
        iframe{position:absolute;left:0;width:400px;height:60px;border:0}</style><iframe name=a src=/campo style='top:100px'></iframe>\
        <iframe name=b style='top:200px'></iframe><iframe name=c src=/campo/privado style='top:300px'></iframe><script>\
        var got = {}; document.querySelector('[name=b]').src = 'http://localhost:' + location.port + '/campo';\
        onmessage = function (e) { var p = e.data.split(':'); got[p[0]] = p[1] };\
        setInterval(function () { var n = Object.keys(got).length; if (n == document.querySelectorAll('iframe').length)\
        document.title = 'm' + n + '_' + document.querySelector('[name=arriba]').value + '_' + ['a','b','c'].map(function (k) {\
        return got[k] === undefined ? '-' : got[k] }).join('_') }, 20)</script>";
    // Un marco solo, cuya direccion redirige a otra la segunda vez que se pide.
    const MOVED: &str = "<!doctype html><title>mudado</title><body style='margin:0'><style>iframe{position:absolute;left:0;\
        width:400px;height:60px;border:0}</style><iframe name=a src=/campo/mudado style='top:100px'></iframe><script>var got = {};\
        onmessage = function (e) { var p = e.data.split(':'); got[p[0]] = p[1]; document.title = 'u_' + got.a + '_' + p[2] }</script>";
    const FIELD: &str = "<!doctype html><title>campo</title><body style='margin:0'>\
        <input name=q style='position:absolute;left:0;top:0;width:300px;height:30px'><script>\
        setInterval(function () { parent.postMessage(name + ':' + document.querySelector('input').value + ':' + location.pathname, '*') }, 20)\
        </script>";
    // Crea su marco solo cuando se le pide, y pone en el titulo lo escrito en el.
    const LATE: &str = "<!doctype html><title>tarde</title><body style='margin:0'><style>iframe{position:absolute;left:0;\
        top:100px;width:400px;height:60px;border:0}</style><script>function pon() {\
        document.body.appendChild(document.createElement('iframe')).src = '/campo' }\
        onmessage = function (e) { document.title = 'p_' + e.data.split(':')[1] + '|' }</script>";
    // Pone en el titulo las cookies que ve.
    const COOKIE: &str = "<!doctype html><title>galleta</title><script>document.title = 'c_' + (document.cookie || 'ninguna')</script>";
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let asked: Asked = Arc::default();
    let log = asked.clone();
    let caged = Arc::new(AtomicUsize::new(0));
    let moved = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let log = log.clone();
            let caged = caged.clone();
            let moved = moved.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                let mut served = 0;
                loop {
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match s.read(&mut b) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&b[..n]),
                        }
                    }
                    // `/?r-corta` en una conexion reutilizada: el cliente la repite en otra, como
                    // Chrome. Se cierra sin apuntarla, para contar los intentos.
                    if served > 0 && buf.starts_with(b"POST /?r-corta ") {
                        return;
                    }
                    served += 1;
                    // Una peticion con cuerpo se apunta con su metodo y cierra la conexion: el cuerpo no se lee.
                    let post = buf.starts_with(b"POST ");
                    let query = String::from_utf8_lossy(&buf).split_whitespace().nth(1).and_then(|p| p.strip_prefix("/?")).map(str::to_string);
                    if let Some(q) = query {
                        let line = match q.as_str() {
                            "r-eco" if post => echo(&mut s, &mut buf),
                            _ if post => format!("POST {q}"),
                            _ => q,
                        };
                        log.lock().unwrap().push(line);
                    }
                    // `/?r-corta` cierra sin contestar.
                    if buf.starts_with(b"POST /?r-corta ") {
                        return;
                    }
                    let asks = |path: &str| buf.starts_with(format!("GET {path} ").as_bytes());
                    // Una cookie de sesion.
                    let sent = |q: &str| buf.starts_with(format!("POST /?{q} ").as_bytes());
                    let set = if sent("r-galleta") {
                        "Set-Cookie: c=envio; Path=/\r\nConnection: close\r\n"
                    } else if sent("r-caja") {
                        "Content-Security-Policy: sandbox allow-scripts\r\nConnection: close\r\n"
                    } else if sent("r-nostore") {
                        "Cache-Control: no-store\r\nConnection: close\r\n"
                    } else if asks("/galleta/poner") {
                        "Set-Cookie: sesion=abc; Path=/\r\n"
                    } else if asks("/formulario/privado") || asks("/campo/privado") {
                        "Cache-Control: no-store\r\n"
                    } else if (asks("/caja") || asks("/caja/dos")) && caged.fetch_add(1, Ordering::Relaxed) > 0 {
                        // Solo la primera respuesta llega sin encerrar.
                        "Content-Security-Policy: sandbox allow-scripts\r\n"
                    } else if post {
                        "Connection: close\r\n"
                    } else {
                        ""
                    };
                    let body = if sent("enviado") {
                        RECEIVED
                    } else if post && buf.starts_with(b"POST /?r-") {
                        RESULT
                    } else if asks("/galleta/ver") {
                        COOKIE
                    } else if asks("/almacen/poner") {
                        STORE
                    } else if asks("/almacen/salir") {
                        LEAVE
                    } else if asks("/almacen/fijo") {
                        FIXED
                    } else if asks("/almacen/ver") {
                        STORED
                    } else if asks("/formulario") || asks("/formulario/privado") {
                        FORM
                    } else if asks("/doc") || asks("/doc/b") || asks("/doc/c") {
                        DOC
                    } else if asks("/caja") || asks("/caja/dos") {
                        CAGE
                    } else if asks("/tarde") {
                        LATE
                    } else if asks("/marcos") {
                        FRAMES
                    } else if asks("/marcos/mudado") {
                        MOVED
                    } else if asks("/campo") || asks("/campo/privado") || asks("/campo/mudado") || asks("/campo/otro") {
                        FIELD
                    } else if asks("/sombra") {
                        SHADOW
                    } else if asks("/publica") {
                        POSTS
                    } else if asks("/alta") || asks("/alta/dos") {
                        TALL
                    } else {
                        PAGE
                    };
                    // `/?r-grande` pasa de lo que se guarda de una respuesta.
                    let filler = if sent("r-grande") { format!("<!--{}-->", "x".repeat(2 << 20)) } else { String::new() };
                    // `/?salta303` y `/?salta307` redirigen a `/?llegada`.
                    let jump = ["303", "307"].into_iter().find(|code| buf.starts_with(format!("POST /?salta{code} ").as_bytes()));
                    let gone = asks("/campo/mudado") && moved.fetch_add(1, Ordering::Relaxed) > 0;
                    buf.clear();
                    if gone {
                        let _ = s.write_all(b"HTTP/1.1 302 Sigue\r\nLocation: /campo/otro\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        return;
                    }
                    let out = match jump {
                        Some(code) => format!("HTTP/1.1 {code} Sigue\r\nLocation: /?llegada\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
                        None => {
                            let length = body.len() + filler.len();
                            format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{set}Content-Length: {length}\r\n\r\n{body}{filler}")
                        }
                    };
                    if s.write_all(out.as_bytes()).is_err() {
                        return;
                    }
                    if post {
                        // El cuerpo se lee antes de cerrar: cerrar con datos sin leer corta la respuesta.
                        let _ = s.shutdown(std::net::Shutdown::Write);
                        let _ = std::io::copy(&mut s, &mut std::io::sink());
                        return;
                    }
                }
            });
        }
    });
    (port, asked)
}

/// La peticion de `/?r-eco` en una linea: con su `Origin`, sus cookies y el cuerpo entero.
fn echo(s: &mut TcpStream, buf: &mut Vec<u8>) -> String {
    let end = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let field = |name: &str| {
        let value = head.lines().filter_map(|l| l.split_once(": ")).find(|(n, _)| n.eq_ignore_ascii_case(name));
        value.map(|(_, v)| v.to_string()).unwrap_or_default()
    };
    let length: usize = field("content-length").parse().unwrap_or(0);
    let mut chunk = [0u8; 4096];
    while buf.len() < end + length {
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    format!("POST r-eco origin={} cookie={} body={}", field("origin"), field("cookie"), String::from_utf8_lossy(&buf[end..]))
}

/// Un perfil propio y el servidor de sus paginas.
struct Browser {
    dir: PathBuf,
    port: u16,
    asked: Asked,
}

/// Espera a que las ventanas abiertas sean `want`, las anota en `pestanas.txt` y sale.
fn seen(want: &str) -> String {
    format!("esperar_pestanas 180 {want}\npestanas pestanas.txt\nsalir\n")
}

impl Browser {
    fn new(tag: &str) -> Browser {
        let dir = std::env::temp_dir().join(format!("rsmium-sesion-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (port, asked) = server();
        Browser { dir, port, asked }
    }

    /// Lo que se ha pedido al servidor desde la llamada anterior.
    fn take_asked(&self) -> Vec<String> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }

    /// Carga la pagina `n` en la pestana activa.
    fn go(&self, n: &str) -> String {
        format!("navegar {}\nesperar_carga\nesperar_titulo lista 180\n", self.url(n))
    }

    /// Las pestanas `a`, `b`... de la primera ventana, con «continuar donde lo dejaste».
    fn tabs(&self, names: &[&str]) -> String {
        let mut script = "orden inicio_continuar\n".to_string();
        for (i, n) in names.iter().enumerate() {
            script += if i == 0 { "" } else { "tecla ctrl+t\nesperar 200\n" };
            script += &self.go(n);
        }
        script
    }

    fn url(&self, n: &str) -> String {
        format!("http://127.0.0.1:{}/?{n}", self.port)
    }

    /// Arranca sin URLs (con la sesion, si la hay) y ejecuta el guion hasta que sale. Devuelve las
    /// lineas de `pestanas.txt`.
    fn run(&self, script: &str) -> Vec<String> {
        self.start(script, false, &[])
    }

    /// Como [`Browser::run`], pidiendo lo que se pediria en la linea de ordenes.
    fn start(&self, script: &str, incognito: bool, urls: &[&str]) -> Vec<String> {
        std::fs::write(self.dir.join("guion.txt"), script).unwrap();
        let _ = std::fs::remove_file(self.dir.join("pestanas.txt"));
        let urls = urls.iter().map(|n| self.url(n)).collect();
        assert_eq!(rsmium::app::run(Options { incognito, urls, ..options(&self.dir, "guion.txt") }, Instant::now()), 0);
        let log = std::fs::read_to_string(self.dir.join("prueba.log")).unwrap_or_default();
        assert!(log.is_empty(), "{log}");
        std::fs::read_to_string(self.dir.join("pestanas.txt")).unwrap_or_default().lines().map(str::to_string).collect()
    }

    /// Las ventanas con las que arranca el navegador, anotadas cuando son `want` (o al rendirse).
    fn restored(&self, want: &str) -> String {
        self.run(&seen(want)).join("\n")
    }

    /// Nada de lo que se vio en incognito (`secreto`) esta en el perfil.
    fn assert_no_incognito_on_disk(&self) {
        let p = Profile::open(&self.dir.join("perfil"));
        let history: Vec<&str> = p.history.entries().iter().map(|e| e.url.as_str()).collect();
        let kept = format!("{:?} {history:?} {:?}", p.session, p.load_storage());
        assert!(kept.contains("127.0.0.1") && !kept.contains("secreto"), "{kept}");
    }

    fn remove(self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn options(dir: &Path, script: &str) -> Options {
    Options {
        profile_dir: Some(dir.join("perfil")),
        custom_profile: true,
        test_script: Some(dir.join(script)),
        window_size: Some((900, 600)),
        child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
        no_gpu: true,
        // Los nombres de las paginas internas cambian con el idioma.
        lang: rsm_strings::Lang::parse("es"),
        ..Options::default()
    }
}

/// Las pruebas que lanzan otro navegador, de una en una: un arranque busca ventanas de su mismo
/// ejecutable, y la del que lanzo otra prueba le pareceria una version anterior con el perfil.
static OTHER_BROWSERS: Mutex<()> = Mutex::new(());

/// La prueba se lanza a si misma para hacer de otro navegador. `sandbox::launch` no sirve: el
/// navegador tiene que poder lanzar a su vez sus renderers.
#[allow(clippy::disallowed_methods)]
fn another_process(entry: &str, env: &[(&str, &std::ffi::OsStr)]) -> std::process::Child {
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command.args(args(entry)).envs(env.iter().copied()).stdout(std::process::Stdio::null()).spawn().unwrap()
}

const INCOGNITO: &str = "tecla ctrl+shift+n\nventana 1\nesperar 300\n";

#[test]
fn closing_the_only_window_keeps_its_pinned_tabs_order_and_active_tab() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("una");
    // Se fija la primera, la ultima pasa delante de la segunda y queda activa. `cerrar_ventana`
    // hace lo que la X de la ventana.
    let script = [b.tabs(&["a", "b", "c"]), "tecla ctrl+1\norden fijar\ntecla ctrl+3\ntecla ctrl+shift+pageup\ncerrar_ventana\n".into()].concat();
    b.run(&script);
    assert_eq!(b.restored("^a c* b"), "^a c* b");
    b.remove();
}

#[test]
fn of_several_windows_closed_one_after_another_the_last_one_comes_back() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("varias");
    let new_window = |n: u32| format!("orden nueva_ventana\nventana {n}\nesperar 300\n");
    let script = [b.tabs(&["a"]), new_window(1), b.go("b"), new_window(2), b.go("c"), "ventana 0\n".into(), "cerrar_ventana\n".repeat(3)].concat();
    b.run(&script);
    assert_eq!(b.restored("c*"), "c*");
    b.remove();
}

#[test]
fn closing_the_last_normal_window_keeps_its_session_while_incognito_stays_open() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("incognito");
    let script =
        [b.tabs(&["a", "b"]), INCOGNITO.into(), b.go("secreto"), "ventana 0\ncerrar_ventana\nventana 0\nesperar_sesion 180 a b*\ncerrar_ventana\n".into()]
            .concat();
    b.run(&script);
    b.assert_no_incognito_on_disk();
    assert_eq!(b.restored("a b*"), "a b*");
    // Y una ventana normal nueva mientras sigue incognito la trae de vuelta, como Chrome.
    let script =
        [INCOGNITO.to_string(), b.go("secreto"), "ventana 0\ncerrar_ventana\nventana 0\norden nueva_ventana\n".into(), seen("incognito: secreto* | a b*")]
            .concat();
    assert_eq!(b.run(&script), ["incognito: secreto* | a b*"]);
    b.assert_no_incognito_on_disk();
    assert_eq!(b.restored("a b*"), "a b*");
    b.remove();
}

#[test]
fn quitting_from_the_menu_keeps_the_normal_windows() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("menu");
    // Solo queda incognito: la sesion es la de la ventana que se cerro antes.
    let script = [b.tabs(&["a"]), INCOGNITO.into(), b.go("secreto"), "ventana 0\ncerrar_ventana\nventana 0\norden salir_navegador\n".into()].concat();
    b.run(&script);
    assert_eq!(b.restored("a*"), "a*");
    b.assert_no_incognito_on_disk();
    // Con dos ventanas normales e incognito, las dos normales.
    let script = [
        "orden nueva_ventana\nventana 1\nesperar 300\n".into(),
        b.go("b"),
        "tecla ctrl+shift+n\nventana 2\nesperar 300\n".into(),
        b.go("secreto"),
        "orden salir_navegador\n".into(),
    ]
    .concat();
    b.run(&script);
    assert_eq!(b.restored("a* | b*"), "a* | b*");
    b.assert_no_incognito_on_disk();
    b.remove();
}

/// Las pestanas cerradas una a una no vuelven, tampoco la ultima (con Ctrl+W o con su X): como
/// Chrome, el siguiente arranque abre una pestana nueva.
#[test]
fn closing_the_last_tab_leaves_nothing_to_restore() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("pestanas");
    // La X de la unica pestana de la ventana.
    for close_last in ["tecla ctrl+w\n", "clic 229 25\n"] {
        // La sesion ya las tenia guardadas antes de cerrarlas.
        let script = [b.tabs(&["a", "b"]), "esperar_sesion 180 a b*\ntecla ctrl+w\n".into(), close_last.into()].concat();
        b.run(&script);
        assert_eq!(b.restored("nueva-pestana*"), "nueva-pestana*", "{close_last:?}");
    }
    b.remove();
}

/// Espera (como mucho diez minutos) a que aparezca el archivo que escribe otro proceso.
fn wait_for(file: &Path, mut alive: impl FnMut() -> bool) -> bool {
    let ceiling = Instant::now() + Duration::from_secs(600);
    while !file.exists() {
        if !alive() || Instant::now() > ceiling {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// Variable con la carpeta de la sesion que otro proceso va a cortar.
const CUT: &str = "RSM_PRUEBA_CORTE";

/// El navegador que se corta: lo ejecuta [`a_cut_browser_comes_back_as_it_was`] en su propio
/// proceso. Sin la variable no hace nada.
#[test]
fn cut_session_child() {
    let Some(dir) = std::env::var_os(CUT).filter(|_| !sandbox::is_sandboxed_child()) else { return };
    rsmium::app::run(options(Path::new(&dir), "guion.txt"), Instant::now());
}

#[test]
fn a_cut_browser_comes_back_as_it_was() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let _alone = OTHER_BROWSERS.lock().unwrap_or_else(|p| p.into_inner());
    let b = Browser::new("corte");
    // Nada se guarda a proposito: lo hace solo, y tambien lo que no abre ni cierra nada (cambiar de
    // pestana, moverla).
    let script = [
        b.tabs(&["a", "b", "c"]),
        INCOGNITO.into(),
        b.go("secreto"),
        "ventana 0\ntecla ctrl+1\norden fijar\ntecla ctrl+3\nesperar_sesion 60 ^a b c*\n".into(),
        "tecla ctrl+2\ntecla ctrl+shift+pagedown\nesperar_sesion 60 ^a c b*\n".into(),
        // Solo cambiar de pestana.
        "tecla ctrl+1\nesperar_sesion 60 ^a* c b\ntitulo listo.txt\nesperar_titulo nunca 600\n".into(),
    ]
    .concat();
    std::fs::write(b.dir.join("guion.txt"), script).unwrap();
    let mut child = another_process("cut_session_child", &[(CUT, b.dir.as_os_str())]);
    let ready = wait_for(&b.dir.join("listo.txt"), || matches!(child.try_wait(), Ok(None)));
    let _ = child.kill();
    let _ = child.wait();
    let log = std::fs::read_to_string(b.dir.join("prueba.log")).unwrap_or_default();
    assert!(ready, "{log}");
    b.assert_no_incognito_on_disk();
    assert_eq!(b.restored("^a* c b"), "^a* c b");
    b.remove();
}

#[test]
fn addresses_on_the_command_line_are_added_to_the_restored_session() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("direcciones");
    // Dos ventanas; la primera es la usada por ultima vez.
    let script =
        [b.tabs(&["a"]), "orden nueva_ventana\nventana 1\nesperar 300\n".into(), b.go("b"), "ventana 0\nenfocar\norden salir_navegador\n".into()].concat();
    b.run(&script);
    assert_eq!(b.start(&seen("b* | a x* y"), false, &["x", "y"]), ["b* | a x* y"]);
    // Y quedan en la sesion.
    assert_eq!(b.restored("b* | a x* y"), "b* | a x* y");
    b.remove();
}

#[test]
fn starting_in_incognito_neither_restores_nor_touches_the_session() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("arranque-incognito");
    b.run(&[b.tabs(&["a", "b"]), "salir\n".into()].concat());
    let session = || std::fs::read(b.dir.join("perfil").join("sesion.bin")).unwrap();
    let saved = session();
    // La pestana no tiene direccion hasta que su carga se confirma: se espera a verla, no un rato.
    for (urls, tabs) in [(&[][..], "incognito: nueva-pestana*"), (&["secreto"][..], "incognito: secreto*")] {
        assert_eq!(b.start(&seen(tabs), true, urls), [tabs]);
    }
    assert_eq!(session(), saved);
    b.assert_no_incognito_on_disk();
    assert_eq!(b.restored("a b*"), "a b*");
    b.remove();
}

/// Variables del arranque que hace de segundo: la carpeta y lo que pide.
const SECOND: &str = "RSM_PRUEBA_SEGUNDO";
const ASKED: &str = "RSM_PRUEBA_PEDIDO";

/// El segundo arranque de [`another_start_hands_over_to_the_running_browser`], en su propio proceso.
/// Sin las variables no hace nada.
#[test]
fn second_start_child() {
    let Some(dir) = std::env::var_os(SECOND).filter(|_| !sandbox::is_sandboxed_child()) else { return };
    let asked = std::env::var(ASKED).unwrap();
    let mut words = asked.split_whitespace();
    let incognito = words.next() == Some("incognito");
    let urls = words.map(str::to_string).collect();
    // Con guion, por si el otro no estuviera: no quitaria el foco a nadie.
    let opts = Options { handoff_in_test: true, incognito, urls, ..options(Path::new(&dir), "segundo.txt") };
    assert_eq!(rsmium::app::run(opts, Instant::now()), 0);
}

#[test]
fn another_start_hands_over_to_the_running_browser() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let _alone = OTHER_BROWSERS.lock().unwrap_or_else(|p| p.into_inner());
    let b = Browser::new("segundo");
    std::fs::write(b.dir.join("segundo.txt"), "salir\n").unwrap();
    // Lo que pide cada arranque y lo que tiene que haber despues en el que ya estaba abierto.
    let asked = [
        (format!("normal {}", b.url("x")), "a x*"),
        ("normal".to_string(), "a x* | nueva-pestana*"),
        (format!("incognito {}", b.url("secreto")), "a x* | nueva-pestana* | incognito: secreto*"),
        (format!("incognito {}", b.url("mas")), "a x* | nueva-pestana* | incognito: secreto mas*"),
        // A la ventana usada por ultima vez, que no es la mas nueva.
        (format!("normal {}", b.url("y")), "a x y* | nueva-pestana* | incognito: secreto mas*"),
    ];
    let mut script = b.tabs(&["a"]);
    for (i, (_, expected)) in asked.iter().enumerate() {
        if i == asked.len() - 1 {
            script += "ventana 0\nenfocar\n";
        }
        script += &format!("titulo listo{i}.txt\nesperar_pestanas 120 {expected}\n");
    }
    // Lo de incognito no esta en la sesion.
    script += "esperar_sesion 60 nueva-pestana* | a x y*\nsalir\n";
    let (dir, requests): (PathBuf, Vec<String>) = (b.dir.clone(), asked.iter().map(|(r, _)| r.clone()).collect());
    let others = std::thread::spawn(move || {
        for (i, asked) in requests.iter().enumerate() {
            let ceiling = Instant::now() + Duration::from_secs(300);
            while !dir.join(format!("listo{i}.txt")).exists() {
                assert!(Instant::now() < ceiling, "el primero no llego al paso {i}");
                std::thread::sleep(Duration::from_millis(50));
            }
            let mut second = another_process("second_start_child", &[(SECOND, dir.as_os_str()), (ASKED, asked.as_ref())]);
            assert!(second.wait().unwrap().success(), "el arranque {i}");
        }
    });
    b.run(&script);
    others.join().unwrap();
    b.remove();
}

#[test]
fn restoring_loads_the_tab_in_front_and_the_rest_when_selected() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("carga");
    b.run(&[b.tabs(&["a", "b", "c"]), "tecla ctrl+2\nsalir\n".into()].concat());
    b.take_asked();
    let loaded = "esperar_carga\nesperar_titulo lista 180\n";
    b.run(&[loaded, "salir\n"].concat());
    assert_eq!(b.take_asked(), ["b"]);
    b.run(&[loaded, "tecla ctrl+3\n", loaded, "salir\n"].concat());
    assert_eq!(b.take_asked(), ["b", "c"]);
    // Con una direccion delante, la que estaba activa espera a que se elija.
    b.start(&[loaded, "salir\n"].concat(), false, &["x"]);
    assert_eq!(b.take_asked(), ["x"]);
    b.remove();
}

#[test]
fn after_a_crash_while_loading_nothing_loads_by_itself() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("marca");
    b.run(&[b.tabs(&["a"]), "salir\n".into()].concat());
    b.take_asked();
    // La marca que deja quien se cae mientras carga lo restaurado.
    let marker = b.dir.join("perfil").join("restaurando");
    std::fs::write(&marker, b"").unwrap();
    b.run("informe informe.txt\npestanas pestanas.txt\nsalir\n");
    let report = std::fs::read_to_string(b.dir.join("informe.txt")).unwrap();
    assert!(report.contains("vista=Unloaded"), "{report}");
    assert_eq!(b.take_asked(), [""; 0]);
    // Y la siguiente vez vuelve a cargar; con la carga acabada no queda marca.
    b.run("esperar_carga\nesperar_titulo lista 180\nsalir\n");
    assert_eq!(b.take_asked(), ["a"]);
    assert!(!marker.exists());
    b.remove();
}

#[test]
fn a_hung_browser_is_only_closed_if_the_user_asks() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let _alone = OTHER_BROWSERS.lock().unwrap_or_else(|p| p.into_inner());
    let b = Browser::new("colgado");
    std::fs::write(b.dir.join("guion.txt"), [b.tabs(&["a"]), "esperar_sesion 60 a*\ncolgar listo.txt\n".into()].concat()).unwrap();
    std::fs::write(b.dir.join("segundo.txt"), "pestanas pestanas.txt\nsalir\n").unwrap();
    let mut hung = another_process("cut_session_child", &[(CUT, b.dir.as_os_str())]);
    let ready = wait_for(&b.dir.join("listo.txt"), || matches!(hung.try_wait(), Ok(None)));
    let start = |answer| {
        let opts = Options { handoff_in_test: true, profile_answer: Some(answer), ..options(&b.dir, "segundo.txt") };
        rsmium::app::run(opts, Instant::now())
    };
    // No quiere cerrarlo: este no se abre y el otro sigue.
    let declined = ready.then(|| start(false));
    let spared = matches!(hung.try_wait(), Ok(None));
    // Quiere: el colgado se cierra y este ocupa su sitio, con la sesion.
    let accepted = ready.then(|| start(true));
    let closed = !matches!(hung.try_wait(), Ok(None));
    let _ = hung.kill();
    let _ = hung.wait();
    assert_eq!((ready, declined, spared, accepted, closed), (true, Some(5), true, Some(0), true));
    assert_eq!(std::fs::read_to_string(b.dir.join("pestanas.txt")).unwrap().trim_end(), "a*");
    b.remove();
}

/// Variable con la carpeta del navegador que hace de version anterior.
const OLDER: &str = "RSM_PRUEBA_ANTERIOR";

/// Un navegador como los de antes: una ventana a la vista y sin anunciarse. Sin la variable no hace
/// nada.
#[test]
fn older_browser_child() {
    use rsm_sys::window::{Event, EventLoop, Window, WindowAttributes};
    let Some(dir) = std::env::var_os(OLDER).map(PathBuf::from).filter(|_| !sandbox::is_sandboxed_child()) else { return };
    let el = EventLoop::new().unwrap();
    let attrs = WindowAttributes { title: "anterior".into(), size: (200, 120), position: Some((40, 40)), visible: true, activate: false, ..Default::default() };
    let _window = Window::new(&el, &attrs).unwrap();
    el.set_timer(Duration::from_millis(50)).unwrap();
    std::fs::write(dir.join("listo.txt"), b"").unwrap();
    let ceiling = Instant::now() + Duration::from_secs(600);
    el.run(|ev| {
        if matches!(ev, Event::Timer(_)) && (dir.join("fin.txt").exists() || Instant::now() > ceiling) {
            el.exit();
        }
    })
    .unwrap();
}

#[test]
fn the_profile_is_not_shared_with_an_older_browser_left_open() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let _alone = OTHER_BROWSERS.lock().unwrap_or_else(|p| p.into_inner());
    let b = Browser::new("anterior");
    std::fs::write(b.dir.join("segundo.txt"), "salir\n").unwrap();
    let mut older = another_process("older_browser_child", &[(OLDER, b.dir.as_os_str())]);
    let ready = wait_for(&b.dir.join("listo.txt"), || matches!(older.try_wait(), Ok(None)));
    // Como con el perfil de siempre, que es el que las versiones anteriores pueden tener.
    let start = || {
        let opts = Options { custom_profile: false, handoff_in_test: true, profile_answer: Some(false), ..options(&b.dir, "segundo.txt") };
        rsmium::app::run(opts, Instant::now())
    };
    let with_it = ready.then(start);
    std::fs::write(b.dir.join("fin.txt"), b"").unwrap();
    let _ = older.wait();
    assert_eq!((ready, with_it, start()), (true, Some(5), 0));
    b.remove();
}

/// Las cookies de sesion pasan a la siguiente sesion solo con «continuar donde lo dejaste», y al
/// quitar la opcion salen del disco.
#[test]
fn session_cookies_come_back_only_with_continue_where_you_left_off() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("galletas");
    let go = |path: &str, title: &str| format!("navegar http://127.0.0.1:{}/{path}\nesperar_carga\nesperar_titulo {title} 180\n", b.port);
    // La pestana que se restaura es la que solo mira.
    let set_and_see = || go("galleta/poner", "lista") + &go("galleta/ver", "c_sesion=abc");
    b.run(&["orden inicio_continuar\n".into(), set_and_see(), "salir\n".into()].concat());
    b.run("esperar_titulo c_sesion=abc 180\nsalir\n");
    b.run("esperar_titulo c_sesion=abc 180\norden inicio_nueva\nsalir\n");
    b.run(&[go("galleta/ver", "c_ninguna"), "orden inicio_continuar\n".into(), set_and_see(), "salir\n".into()].concat());
    b.run(&["esperar_titulo c_sesion=abc 180\norden inicio_nueva\n".into(), set_and_see(), "salir\n".into()].concat());
    b.run(&[go("galleta/ver", "c_ninguna"), "salir\n".into()].concat());
    b.remove();
}

/// El `sessionStorage` es de la pestana: sigue al pasar por otro sitio (otro proceso) y al volver
/// atras, vuelve con ella al restaurar y sale del disco para los sitios que se borran al salir.
#[test]
fn session_storage_comes_back_with_its_tab() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("almacen");
    let go = |host: &str, path: &str, title: &str| format!("navegar http://{host}:{}/{path}\nesperar_carga\nesperar_titulo {title} 180\n", b.port);
    let here = |path: &str, title: &str| go("127.0.0.1", path, title);
    // Otro sitio; lo que la pagina dejada escriba al irse llega despues de que este cargue.
    let away = |left: &str| go("localhost", "?fuera", "lista") + &format!("esperar_almacen {left}\n");
    let file = b.dir.join("perfil").join("sesion-almacen.bin");
    b.run(
        &[
            "orden inicio_continuar\n".into(),
            here("almacen/poner", "lista"),
            away("al_irse"),
            here("almacen/ver", "s_al_irse"),
            here("almacen/salir", "lista"),
            away("al_salir"),
            here("almacen/ver", "s_al_salir"),
            // Lo que escribe la siguiente lo ve la anterior al volver atras.
            here("almacen/fijo", "lista"),
            "esperar_almacen fijo\ntecla alt+left\nesperar_titulo s_fijo 180\n".into(),
            // Otra pestana no lo ve.
            "tecla ctrl+t\nesperar_titulo Nueva 180\n".into(),
            here("almacen/ver", "s_nada"),
            "tecla ctrl+1\nsalir\n".into(),
        ]
        .concat(),
    );
    assert!(file.exists());
    b.run("esperar_titulo s_fijo 180\ntecla ctrl+2\nesperar_titulo s_nada 180\ntecla ctrl+1\nsalir\n");
    // Con el sitio marcado para borrar sus datos al salir no queda en disco; al quitarlo, vuelve.
    b.run("esperar_titulo s_fijo 180\norden borrar_al_salir_sitio\nsalir\n");
    assert!(!file.exists());
    b.run("esperar_titulo s_nada 180\nsalir\n");
    let note = here("almacen/fijo", "lista") + &here("almacen/ver", "s_fijo");
    b.run(&["esperar_titulo s_nada 180\norden borrar_al_salir_sitio\n".into(), note, "salir\n".into()].concat());
    assert!(file.exists());
    b.run("esperar_titulo s_fijo 180\nsalir\n");
    b.remove();
}

#[test]
fn session_storage_leaves_the_disk_with_the_data_and_with_the_setting() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("almacen-borrado");
    let go = |path: &str, title: &str| format!("navegar http://127.0.0.1:{}/{path}\nesperar_carga\nesperar_titulo {title} 180\n", b.port);
    let file = b.dir.join("perfil").join("sesion-almacen.bin");
    let note = || go("almacen/fijo", "lista") + &go("almacen/ver", "s_fijo");
    b.run(&["orden inicio_continuar\n".into(), note(), "salir\n".into()].concat());
    assert!(file.exists());
    b.run("esperar_titulo s_fijo 180\ntecla ctrl+shift+del\norden borrar_datos\nsalir\n");
    assert!(!file.exists());
    b.run(&["esperar_titulo s_nada 180\n".into(), note(), "salir\n".into()].concat());
    assert!(file.exists());
    b.run("esperar_titulo s_fijo 180\norden inicio_nueva\nsalir\n");
    assert!(!file.exists());
    b.remove();
}

/// El atras y adelante de cada pestana vuelve con ella: `history.state`, lo de la Navigation API
/// y el desplazamiento. El estado no queda en disco para los sitios que se borran al salir, ni
/// nada de ello tras borrar los datos o sin «continuar».
#[test]
fn restoring_brings_back_the_history_of_each_tab() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("historial");
    let file = b.dir.join("perfil").join("sesion-historial.bin");
    let first = [
        "orden inicio_continuar\n".to_string(),
        format!("navegar http://127.0.0.1:{}/alta\nesperar_carga\nesperar_titulo nada_0_1_-_- 180\n", b.port),
        "js scrollTo(0, 100)\nesperar_desplazamiento 100 180\n".into(),
        // Con un gesto: sin el, atras de la interfaz se saltaria la entrada que deja atras.
        "clic 200 300\njs navigation.updateCurrentEntry({ state: 'a' }); history.pushState({ n: 1 }, '', '/alta/dos'); history.replaceState({ n: 1, k: navigation.currentEntry.key }, ''); navigation.updateCurrentEntry({ state: 'b' }); scrollTo(0, 300)\n".into(),
        "esperar_titulo 1_300_2_b_k 180\nesperar_desplazamiento 300 180\nsalir\n".into(),
    ];
    b.run(&first.concat());
    assert!(file.exists());
    // La pestana vuelve como estaba; atras, la entrada anterior donde se dejo, y otra vez adelante.
    let second = [
        "esperar_titulo 1_300_2_b_k 180\n",
        "tecla alt+left\nesperar_titulo nada_100_2_a_- 180\n",
        "tecla alt+right\nesperar_titulo 1_300_2_b_k 180\n",
        "orden borrar_al_salir_sitio\nsalir\n",
    ];
    b.run(&second.concat());
    // De un sitio que se borra al salir quedan las entradas y el desplazamiento, sin su estado.
    let third = [
        "esperar_titulo nada_300_2_-_- 180\n",
        "tecla alt+left\nesperar_titulo nada_100_2_-_- 180\n",
        "orden borrar_al_salir_sitio\n",
        "tecla alt+right\nesperar_titulo nada_300_2_-_- 180\n",
        "js history.replaceState({ n: 2 }, '')\nesperar_titulo 2_300_2_-_- 180\n",
        // Se borran los datos desde otra pestana.
        "tecla ctrl+t\nesperar_titulo Nueva 180\norden borrar_datos\ntecla ctrl+1\nsalir\n",
    ];
    b.run(&third.concat());
    b.run("esperar_titulo nada_300_1_-_- 180\norden inicio_nueva\nsalir\n");
    // Sin «continuar», el atras y adelante no se deja en disco.
    assert!(!file.exists());
    b.remove();
}

/// Lo escrito a medias en un formulario vuelve al restaurar la sesion y al volver atras, cifrado en
/// disco, sin nada de lo que no se guarda, y se va al apagar el ajuste.
#[test]
fn typed_form_text_comes_back_without_secrets() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("formularios");
    let perfil = b.dir.join("perfil");
    let file = perfil.join("sesion-formularios.bin");
    let fill = "js q('nota').value = 'hola'; q('casilla').checked = true; document.querySelectorAll('[name=r]')[1].checked = true; \
        q('lista').value = '2'; for (var n of ['clave', 'vista', 'apagado', 'tarjeta', 'codigo', 'nueva', 'oculto', 'en_apagado']) \
        q(n).value = 'SECRETO'; q('numero').value = '4111-1111 1111 1111'; q('cad').value = 'CADUCA'; q('cardCvc').value = 'SECRETO'; \
        q('suelto').value = 'ultimo'\n";
    let filled = "esperar_titulo f_Ana_hola_1_b_2_ultimo_SECRETOSECRETO 180\n";
    // Tras volver, lo que no se guarda esta vacio.
    let back = "esperar_titulo f_Ana_hola_1_b_2_ultimo_ 180\n";
    let first = [
        "orden inicio_continuar\n".to_string(),
        format!("navegar http://127.0.0.1:{}/formulario\nesperar_carga\nesperar_titulo f___0_a_1__ 180\n", b.port),
        format!("clic 50 100\nteclear Ana\n{fill}{filled}esperar_formulario ultimo 180\nesperar_formulario Ana 180\nsalir\n"),
    ];
    b.run(&first.concat());
    let kept = format!("{:?}", Profile::open(&perfil).read_session_forms());
    assert!(["Ana", "hola", "ultimo", "\"on\""].iter().all(|v| kept.contains(v)) && !kept.contains("SECRETO"), "{kept}");
    let bytes = std::fs::read(&file).unwrap();
    assert!(!bytes.windows(6).any(|w| w == b"ultimo"), "en claro");
    // Ni el numero de tarjeta que la pagina no marca ni lo que va con el.
    assert!(!kept.contains("4111") && !kept.contains("CADUCA"), "{kept}");
    // Restaurada, y luego yendo a otra pagina y volviendo.
    let second = [back, &b.go("otra"), "tecla alt+left\n", back, "salir\n"];
    b.run(&second.concat());
    // Borrar los datos de navegacion lo quita del disco.
    assert!(file.exists());
    b.run(&[back, "orden borrar_datos\nsalir\n"].concat());
    assert!(!file.exists());
    // Escrito otra vez, al apagar el ajuste se borra, y la sesion vuelve sin ello.
    let again = "esperar_titulo f___0_a_1__ 180\nclic 50 100\nteclear Eva\nesperar_formulario Eva 180\nsalir\n";
    b.run(again);
    assert!(file.exists());
    b.run("esperar_titulo f_Eva__0_a_1__ 180\norden no_guardar_formularios\nsalir\n");
    assert!(!file.exists());
    b.run("esperar_titulo f___0_a_1__ 180\nsalir\n");
    assert!(!file.exists());
    b.remove();
}

/// Lo escrito justo antes de cerrar la ventana o de ir a otra direccion tambien se guarda: la
/// pagina lo cuenta a ritmo, pero antes de dejarla desde la interfaz se le pide.
#[test]
fn typed_form_text_just_before_leaving_is_kept() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("cerrando");
    // El guion no acaba antes que la ventana: al cerrarse, el navegador sale.
    let close = "cerrar_ventana\nesperar_titulo cerrada 180\n";
    let first = [
        "orden inicio_continuar\n".to_string(),
        format!("navegar http://127.0.0.1:{}/formulario\nesperar_carga\nesperar_titulo f___0_a_1__ 180\n", b.port),
        "clic 50 100\nteclear Ana\n".into(),
        close.into(),
    ];
    b.run(&first.concat());
    let second = ["esperar_titulo f_Ana__0_a_1__ 180\nclic 50 100\nteclear x\n", &b.go("otra"), close];
    b.run(&second.concat());
    b.run("esperar_titulo lista 180\ntecla alt+left\nesperar_titulo f_Anax__0_a_1__ 180\nsalir\n");
    b.remove();
}

/// Lo escrito en una pagina con `Cache-Control: no-store` se recuerda para atras y adelante, pero
/// no llega al disco.
#[test]
fn typed_form_text_of_a_no_store_page_stays_in_memory() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("privado");
    let file = b.dir.join("perfil").join("sesion-formularios.bin");
    let first = [
        "orden inicio_continuar\n".to_string(),
        format!("navegar http://127.0.0.1:{}/formulario/privado\nesperar_carga\nesperar_titulo f___0_a_1__ 180\n", b.port),
        "clic 50 100\nteclear Ana\nesperar_formulario Ana 180\n".into(),
        b.go("otra"),
        "tecla alt+left\nesperar_titulo f_Ana__0_a_1__ 180\nsalir\n".into(),
    ];
    b.run(&first.concat());
    assert!(!file.exists());
    b.run("esperar_titulo f___0_a_1__ 180\nsalir\n");
    assert!(!file.exists());
    b.remove();
}

/// Restaurada o duplicada, la pestana recorre las entradas de un mismo documento sin volver a
/// cargarlo, y el menu de atras y adelante las lista y lleva a la elegida.
#[test]
fn a_restored_or_duplicated_tab_goes_back_within_its_document_without_loading_it_again() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("documento");
    let first = [
        "orden inicio_continuar\n".to_string(),
        format!("navegar http://127.0.0.1:{}/doc\nesperar_carga\nesperar_titulo d_1_a_-_0 180\n", b.port),
        // Cada desplazamiento, ya anotado por el navegador antes de seguir.
        "clic 200 300\njs scrollTo(0, 100)\nesperar_desplazamiento 100 180\n".into(),
        "js history.pushState({ p: 2 }, '', '/doc/b'); scrollTo(0, 200)\nesperar_titulo d_1_b_2_200 180\nesperar_desplazamiento 200 180\n".into(),
        "clic 200 300\njs history.pushState({ p: 3 }, '', '/doc/c'); scrollTo(0, 300)\nesperar_titulo d_1_c_3_300 180\nesperar_desplazamiento 300 180\nsalir\n"
            .into(),
    ];
    b.run(&first.concat());
    // Los botones de atras (23, 65) y adelante (59, 65); la primera entrada del menu, en (60, 110).
    // Delante de `/doc` (entrada 1) queda la de pestana nueva (0).
    let second = [
        "esperar_titulo d_2_c_3_300 180\n",
        "tecla alt+left\nesperar_titulo d_2_b_2_200 180\n",
        "tecla alt+left\nesperar_titulo d_2_a_-_100 180\n",
        "tecla alt+right\nesperar_titulo d_2_b_2_200 180\n",
        // Boton derecho.
        "clic 23 65 derecho\nmenu atras.txt\nclic_menu GoToEntry(1,\nesperar_titulo d_2_a_-_100 180\n",
        "clic 59 65 derecho\nmenu adelante.txt\nclic_menu GoToEntry(3,\nesperar_titulo d_2_c_3_300 180\n",
        // Mantener apretado, bajar hasta una entrada y soltar en ella.
        "pulsar 23 65\nreloj 600\nsoltar 60 110\nesperar_titulo d_2_b_2_200 180\n",
        // Mantener apretado y soltar en el boton: el menu se queda y no se va atras.
        "pulsar 23 65\nreloj 600\nsoltar 23 65\nmenu largo.txt\ntecla escape\n",
        // La copia tiene las mismas entradas; la original no se mueve.
        "orden duplicar\nesperar_titulo d_3_b_2_200 180\n",
        "tecla alt+right\nesperar_titulo d_3_c_3_300 180\n",
        "tecla alt+left\nesperar_titulo d_3_b_2_200 180\n",
        "tecla ctrl+1\nesperar_titulo d_2_b_2_200 180\nsalir\n",
    ];
    b.run(&second.concat());
    let menu = |name: &str| -> Vec<String> {
        let text = std::fs::read_to_string(b.dir.join(name)).unwrap_or_default();
        text.lines().map(|l| l.split([',', ' ']).next().unwrap_or_default().to_string()).collect()
    };
    let (sep, all) = ("None", "Some(Show(History))");
    assert_eq!(menu("atras.txt"), ["Some(GoToEntry(1", "Some(GoToEntry(0", sep, all]);
    assert_eq!(menu("adelante.txt"), ["Some(GoToEntry(2", "Some(GoToEntry(3", sep, all]);
    assert_eq!(menu("largo.txt"), ["Some(GoToEntry(1", "Some(GoToEntry(0", sep, all]);
    b.remove();
}

/// Una recarga que llega encerrada (CSP `sandbox`) es un documento de otro origen: ni recibe el estado del
/// anterior ni las demas entradas de aquel pasan a ser suyas.
#[test]
fn a_reload_that_comes_back_sandboxed_gets_none_of_the_state_of_the_old_document() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("caja");
    b.run(
        &[
            format!("navegar http://127.0.0.1:{}/caja\nesperar_carga\nesperar_titulo carga_sitio_-_caja 180\n", b.port),
            "clic 200 300\njs history.replaceState({ p: 1 }, ''); history.pushState({ p: 2 }, '', '/caja/dos'); document.title = 'puestas'\n".into(),
            "esperar_titulo puestas 180\ntecla f5\nesperar_titulo carga_opaco_-_dos 180\n".into(),
            // Dentro del documento encerrado se sigue yendo y viniendo sin cargar; a la entrada del anterior se
            // carga.
            "clic 200 300\njs history.pushState({ p: 3 }, ''); document.title = 'tres'\nesperar_titulo tres 180\n".into(),
            "tecla alt+left\nesperar_titulo pop_opaco_-_dos 180\ntecla alt+right\nesperar_titulo pop_opaco_3_dos 180\n".into(),
            "tecla alt+left\nesperar_titulo pop_opaco_-_dos 180\ntecla alt+left\nesperar_titulo carga_opaco_-_caja 180\nsalir\n".into(),
        ]
        .concat(),
    );
    b.remove();
}

/// Lo que llego de enviar un formulario no se vuelve a pedir: ni reenviandolo ni con un GET, que puede
/// ser otra pagina. Se ve que no se ha reenviado, con la direccion como titulo.
#[test]
fn the_answer_to_a_form_is_never_requested_again() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("envio");
    // La pagina de reenvio tiene de titulo su direccion, sin el esquema.
    let held = format!("esperar_titulo 127.0.0.1:{}/?enviado 180\n", b.port);
    // Con pulsaciones, para que atras no se salte lo que anade la pagina.
    let send = "clic 200 300\njs document.forms[0].submit()\nesperar_titulo recibido 180\n";
    let publica = format!("navegar http://127.0.0.1:{}/publica\nesperar_carga\nesperar_titulo publica 180\n", b.port);
    let first = [
        "orden inicio_continuar\n",
        &publica,
        send,
        // La recarga que pide la pagina pregunta; tras un «no», las suyas se ignoran, tambien despues
        // de ir a un fragmento. El usuario puede volver a pedirlo.
        "js location.reload()\nesperar_dialogo 120\nreloj 500\ntecla escape\n",
        "js location.reload()\njs document.title = 'sigue'\nesperar_titulo sigue 180\n",
        "clic 200 300\njs location.hash = 'abajo'; document.title = 'fragmento'\nesperar_titulo fragmento 180\n",
        "js location.reload()\njs document.title = 'sigue2'\nesperar_titulo sigue2 180\n",
        "tecla f5\nesperar_dialogo 120\nreloj 500\ntecla escape\n",
        // A otra entrada y vuelta (el documento sigue vivo), y duplicada: la guardada. Sin pedir nada.
        &b.go("otra"),
        "tecla alt+left\nesperar_titulo sigue2 180\n",
        // Esta es del mismo documento: sigue vivo (la pestana ensena el titulo que tenia la entrada).
        "tecla alt+left\njs document.title = 'viva'\nesperar_titulo viva 180\n",
        "tecla alt+left\nesperar_titulo publica 180\ntecla alt+right\nesperar_titulo viva 180\n",
        "orden duplicar\nesperar_carga\nesperar_titulo recibido 180\n",
        // Cerrar la copia la suelta: reabierta, ya no esta.
        "tecla ctrl+w\ntecla ctrl+shift+t\nesperar_carga\n",
        &held,
        "tecla ctrl+w\nesperar_titulo viva 180\n",
        "salir\n",
    ];
    b.run(&first.concat());
    let sent = |b: &Browser| b.take_asked().into_iter().filter(|q| q.contains("enviado")).collect::<Vec<_>>();
    assert_eq!(sent(&b), ["POST enviado"]);
    // Restaurada tampoco se pide.
    b.run(&[held.as_str(), "salir\n"].concat());
    assert!(sent(&b).is_empty());
    // Lo que la pagina convierte con `pushState` es otra entrada: esa se pide como cualquiera.
    let pushed = [
        &publica,
        send,
        "js history.pushState(null, '', '/?otra'); document.title = 'puesta'\nesperar_titulo puesta 180\ntecla f5\nesperar_titulo lista 180\nsalir\n",
    ];
    b.run(&pushed.concat());
    assert_eq!(b.take_asked().into_iter().filter(|q| q.contains("otra")).count(), 1);
    b.remove();
}

/// Volver a la respuesta de un formulario, o duplicarla, la ensena sin mandar nada: la guardada, con
/// sus cabeceras, y las cookies que puso no se vuelven a poner. Lo que no se guarda (`no-store`, lo
/// muy grande, lo borrado con los datos) se ve que no se ha reenviado.
#[test]
fn the_kept_answer_to_a_form_is_shown_again_without_sending_it() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("guardada");
    let send = |q: &str, title: &str| {
        format!(
            "navegar http://127.0.0.1:{}/publica\nesperar_carga\nesperar_titulo publica 180\nclic 200 300\n\
             js document.forms[0].action = '/?{q}'; document.forms[0].submit()\nesperar_titulo {title} 180\n",
            b.port
        )
    };
    // Con otro titulo antes de duplicar, para que el de la copia diga lo que ha cargado ella.
    let copy = "js document.title = 'marca'\nesperar_titulo marca 180\norden duplicar\n";
    let held = |q: &str| format!("esperar_titulo 127.0.0.1:{}/?{q} 180\n", b.port);
    let script = [
        send("r-galleta", "r_c=envio"),
        "js document.cookie = 'c=despues'; document.title = 'puesta'\nesperar_titulo puesta 180\n".into(),
        b.go("a"),
        b.go("b"),
        b.go("c"),
        // Tres atras de golpe: la cache de ida y vuelta ya no la tiene.
        "js history.go(-3)\nesperar_titulo r_c=despues 180\n".into(),
        "js document.cookie = 'c=copia'\n".into(),
        copy.into(),
        "esperar_titulo r_c=copia 180\n".into(),
        // Recargar no es volver: no se ensena la guardada, se pregunta.
        "tecla f5\nesperar_dialogo 120\nreloj 500\ntecla escape\n".into(),
        // Sus cabeceras rigen como al llegar.
        send("r-caja", "r_opaco"),
        copy.into(),
        "esperar_titulo r_opaco 180\n".into(),
        send("r-nostore", "r_"),
        copy.into(),
        held("r-nostore"),
        // El boton de esa pagina pregunta y, con un si, lo reenvia.
        "reloj 500\nclic 255 364\nesperar_dialogo 120\nreloj 500\ntecla enter\nesperar_titulo r_ 180\n".into(),
        send("r-grande", "r_"),
        copy.into(),
        held("r-grande"),
        send("r-caja", "r_opaco"),
        "orden borrar_datos\n".into(),
        copy.into(),
        held("r-caja"),
        "salir\n".into(),
    ];
    b.run(&script.concat());
    let posts: Vec<String> = b.take_asked().into_iter().filter(|q| q.contains("r-")).collect();
    assert_eq!(posts, ["POST r-galleta", "POST r-caja", "POST r-nostore", "POST r-nostore", "POST r-grande", "POST r-caja"]);
    b.remove();
}

/// «Borrar los datos de este sitio» suelta las respuestas y los envios guardados de ese sitio, y las
/// paginas congeladas: volver ya no las ensena ni hay nada que reenviar. Las de otro sitio siguen.
#[test]
fn clearing_a_sites_data_releases_its_kept_answers_and_sends() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("sitio");
    let send = |host: &str, q: &str, title: &str| {
        format!(
            "navegar http://{host}:{}/publica\nesperar_carga\nesperar_titulo publica 180\nclic 200 300\n\
             js document.forms[0].action = '/?{q}'; document.forms[0].submit()\nesperar_titulo {title} 180\n",
            b.port
        )
    };
    let held = format!("esperar_titulo 127.0.0.1:{}/?r-galleta 180\n", b.port);
    let script = [
        send("127.0.0.1", "r-galleta", "r_c=envio"),
        b.go("a"),
        "tecla ctrl+t\n".into(),
        send("localhost", "r-otro", "r_"),
        "tecla ctrl+1\norden borrar_sitio\ntecla alt+left\n".into(),
        held.clone(),
        "tecla f5\n".into(),
        held.clone(),
        "informe borrado.txt\n".into(),
        // El otro sitio conserva la suya y lo que envio.
        "tecla ctrl+2\njs document.title = 'marca'\nesperar_titulo marca 180\norden duplicar\nesperar_carga\nesperar_titulo r_ 180\n".into(),
        "tecla f5\nesperar_dialogo 120\nreloj 500\ntecla escape\nsalir\n".into(),
    ];
    b.run(&script.concat());
    let posts: Vec<String> = b.take_asked().into_iter().filter(|q| q.contains("r-")).collect();
    assert_eq!(posts, ["POST r-galleta", "POST r-otro"]);
    let report = std::fs::read_to_string(b.dir.join("borrado.txt")).unwrap();
    assert!(!report.contains("dialogo=true"), "{report}");
    b.remove();
}

/// Lo escrito en un marco del mismo sitio vuelve con la sesion y al duplicar la pestana; lo de un
/// marco de otro sitio o con `no-store` no se guarda.
#[test]
fn text_in_same_site_frames_comes_back_with_the_session() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("marcos");
    let first = [
        "orden inicio_continuar\n".to_string(),
        format!("navegar http://127.0.0.1:{}/marcos\nesperar_carga\nesperar_titulo m3____ 180\n", b.port),
        "clic 50 100\nteclear Ana\nesperar_titulo m3_Ana___ 180\nclic 50 200\nteclear Marco\nesperar_titulo m3_Ana_Marco__ 180\n".into(),
        "clic 50 300\nteclear Ajeno\nesperar_titulo m3_Ana_Marco_Ajeno_ 180\nclic 50 400\nteclear Privado\n".into(),
        "esperar_titulo m3_Ana_Marco_Ajeno_Privado 180\nesperar_formulario Ana 180\nesperar_formulario Marco 180\nsalir\n".into(),
    ];
    b.run(&first.concat());
    let kept = format!("{:?}", Profile::open(&b.dir.join("perfil")).read_session_forms());
    assert!(kept.contains("Ana") && kept.contains("Marco") && kept.contains("frame: [0]"), "{kept}");
    assert!(!kept.contains("Ajeno") && !kept.contains("Privado"), "{kept}");
    // La sesion restaurada los tiene; y una copia de la pestana, que carga documentos nuevos, tambien
    // (lo que se teclea en la copia dice que el titulo es el suyo).
    b.run("esperar_titulo m3_Ana_Marco__ 180\norden duplicar\nesperar_carga\nclic 50 100\nteclear x\nesperar_titulo m3_Anax_Marco__ 180\nsalir\n");
    b.remove();
}

/// Un marco que navega por su cuenta suelta lo escrito en el; el que al volver acaba en otra
/// direccion (una redireccion) no recibe lo de la suya.
#[test]
fn a_frame_showing_another_document_gets_none_of_the_saved_text() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("marcos-otros");
    let open = |path: &str, title: &str| format!("navegar http://127.0.0.1:{}{path}\nesperar_carga\nesperar_titulo {title} 180\n", b.port);
    let own = [
        "orden inicio_continuar\n".to_string(),
        open("/marcos", "m3____"),
        "clic 50 200\nteclear Marco\nesperar_titulo m3__Marco__ 180\nesperar_formulario Marco 180\n".into(),
        "js frames[0].location.replace('/campo/otro')\nesperar_titulo m3____ 180\n".into(),
        // En la copia, el marco vuelve a `/campo`: lo escrito alli antes de irse ya no esta.
        "orden duplicar\nesperar_carga\nesperar_titulo m3____ 180\nclic 50 100\nteclear Z\nesperar_titulo m3_Z___ 180\nsalir\n".into(),
    ];
    b.run(&own.concat());
    let moved = [
        open("/marcos/mudado", "u__/campo/mudado"),
        "clic 50 200\nteclear Marco\nesperar_titulo u_Marco_/campo/mudado 180\nesperar_formulario Marco 180\nsalir\n".into(),
    ];
    b.run(&moved.concat());
    b.run("esperar_titulo u__/campo/otro 180\nsalir\n");
    b.remove();
}

/// Lo borrado no vuelve: tampoco a un marco que la pagina cree despues de borrar.
#[test]
fn a_frame_created_after_clearing_gets_none_of_what_was_typed() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("marco-tarde");
    let typed = [
        "orden inicio_continuar\n".to_string(),
        format!("navegar http://127.0.0.1:{}/tarde\nesperar_carga\nesperar_titulo tarde 180\n", b.port),
        "js pon()\nesperar_titulo p_| 180\nclic 50 200\nteclear Marco\nesperar_titulo p_Marco| 180\nesperar_formulario Marco 180\nsalir\n".into(),
    ]
    .concat();
    b.run(&typed);
    // Restaurado, el marco lo recibe al crearse; borrando antes (del sitio o de todo), no.
    b.run("esperar_carga\njs pon()\nesperar_titulo p_Marco| 180\nsalir\n");
    for order in ["borrar_sitio", "borrar_datos"] {
        b.run(&typed);
        b.run(&format!("esperar_carga\norden {order}\njs pon()\nesperar_titulo p_| 180\nclic 50 200\nteclear Z\nesperar_titulo p_Z| 180\nsalir\n"));
        let kept = format!("{:?}", Profile::open(&b.dir.join("perfil")).read_session_forms());
        assert!(!kept.contains("Marco"), "{order}: {kept}");
    }
    b.remove();
}

/// De los marcos no va al disco nada de una pagina con una tarjeta en cualquiera de sus documentos
/// (ni los campos sueltos del de arriba), ni lo de un marco quitado, ni lo de un sitio que se borra al
/// salir.
#[test]
fn what_is_typed_in_frames_stays_off_the_disk_when_it_must() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    // Teclea arriba y en el marco del mismo sitio, con `before` antes y `after` despues, y devuelve lo
    // que el perfil se queda de los formularios.
    let kept = |tag: &str, before: &str, top: &str, frame: &str, after: &str| {
        let b = Browser::new(tag);
        let script = [
            "orden inicio_continuar\n".to_string(),
            format!("navegar http://127.0.0.1:{}/marcos\nesperar_carga\nesperar_titulo m3____ 180\n{before}", b.port),
            format!("clic 50 200\nteclear {frame}\nesperar_titulo m3__{frame}__ 180\nesperar_formulario {frame} 180\n"),
            format!("clic 50 100\nteclear {top}\nesperar_formulario {top} 180\n{after}salir\n"),
        ];
        b.run(&script.concat());
        let kept = format!("{:?}", Profile::open(&b.dir.join("perfil")).read_session_forms());
        b.remove();
        kept
    };
    let control = kept("marcos-control", "", "Ana", "Marco", "");
    assert!(control.contains("Ana") && control.contains("Marco"), "{control}");
    for (tag, top, frame) in [("marcos-tarjeta", "Ana", "4111111111111111"), ("marcos-tarjeta-arriba", "4111111111111111", "Marco")] {
        let card = kept(tag, "", top, frame, "");
        assert!(!card.contains("4111") && !card.contains("Ana") && !card.contains("Marco"), "{card}");
    }
    // Quitado el marco, lo tecleado arriba despues llega cuando el navegador ya lo sabe.
    let gone = "js document.querySelector('[name=a]').remove()\nclic 50 100\nteclear x\nesperar_formulario Anax 180\n";
    let removed = kept("marcos-quitado", "", "Ana", "Marco", gone);
    assert!(removed.contains("Anax") && !removed.contains("Marco"), "{removed}");
    let cleared = kept("marcos-al-salir", "orden borrar_al_salir_sitio\n", "Ana", "Marco", "");
    assert!(!cleared.contains("Ana") && !cleared.contains("Marco"), "{cleared}");
}

/// Un 303 deja el envio en un GET: su respuesta se vuelve a pedir como cualquiera. Un 307 lo repite:
/// recargar pregunta, y reenviar manda lo mismo a la primera direccion.
#[test]
fn a_redirected_form_is_held_only_when_the_redirect_keeps_the_post() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("redirigido");
    let send = |how: &str| {
        format!(
            "navegar http://127.0.0.1:{}/publica\nesperar_carga\nesperar_titulo publica 180\n\
             js document.forms[0].action = '/?salta{how}'; document.forms[0].submit()\nesperar_titulo lista 180\n",
            b.port
        )
    };
    b.run(&[send("303"), "tecla f5\nesperar 300\nesperar_carga\njs document.title = 'recargada'\nesperar_titulo recargada 180\nsalir\n".into()].concat());
    assert_eq!(b.take_asked(), ["POST salta303", "llegada", "llegada"]);
    let again =
        "js document.title = 'marca'\nesperar_titulo marca 180\ntecla f5\nesperar_dialogo 120\nreloj 500\ntecla enter\nesperar_titulo lista 180\nsalir\n";
    b.run(&[send("307"), again.into()].concat());
    assert_eq!(b.take_asked(), ["POST salta307", "POST llegada", "POST salta307", "POST llegada"]);
    b.remove();
}

/// Recargar lo que llego de un formulario pregunta; solo con «Reenviar» se manda, y va lo mismo que
/// la primera vez. Las recargas que pida la pagina abren como mucho una pregunta, y ninguna tras un
/// «no». Nada de lo enviado queda en el perfil.
#[test]
fn a_form_is_sent_again_only_when_the_user_says_so() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("reenvio");
    let publica = format!("navegar http://127.0.0.1:{}/publica\nesperar_carga\nesperar_titulo publica 180\n", b.port);
    let ask = "tecla f5\nesperar_dialogo 120\nreloj 500\n";
    let loops = "js n = 0; setInterval(function () { location.reload(); document.title = ++n > 20 ? 'muchas' : 'pocas' }, 5)\nesperar_titulo muchas 180\n";
    let more = "js n = 0; document.title = 'pocas'\nesperar_titulo muchas 180\n";
    let script = [
        "orden inicio_continuar\n",
        &publica,
        "js document.cookie = 's=1'; var f = document.forms[0]; var i = document.createElement('input'); i.type = 'hidden'; \
         i.name = 'c'; i.value = 'muy-secreto'; f.appendChild(i); f.action = '/?r-eco'; f.submit()\nesperar_titulo r_s=1 180\n",
        // Que no.
        ask,
        "tecla escape\n",
        loops,
        "informe tras_no.txt\n",
        // Que si: el usuario puede volver a pedirlo.
        ask,
        "tecla enter\nesperar_titulo r_s=1 180\n",
        // La pagina que se recarga sola: una pregunta.
        loops,
        "esperar_dialogo 120\ninforme en_bucle.txt\nreloj 500\ntecla escape\n",
        more,
        "informe tras_bucle.txt\nsalir\n",
    ];
    b.run(&script.concat());
    let sent = |b: &Browser| b.take_asked().into_iter().filter(|q| q.contains("r-eco")).collect::<Vec<_>>();
    let line = format!("POST r-eco origin=http://127.0.0.1:{} cookie=s=1 body=a=1&c=muy-secreto", b.port);
    assert_eq!(sent(&b), [line.clone(), line]);
    let asking = |name: &str| std::fs::read_to_string(b.dir.join(name)).unwrap().contains("dialogo=true");
    assert_eq!([asking("tras_no.txt"), asking("en_bucle.txt"), asking("tras_bucle.txt")], [false, true, false]);
    // Restaurada no hay nada que reenviar: ni pregunta ni pide.
    let held = format!("esperar_titulo 127.0.0.1:{}/?r-eco 180\n", b.port);
    b.run(&[held.as_str(), "tecla f5\n", &held, "informe restaurada.txt\nsalir\n"].concat());
    assert!(sent(&b).is_empty());
    assert!(!asking("restaurada.txt"));
    let mut dirs = vec![b.dir.join("perfil")];
    let mut files = 0;
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            files += 1;
            let data = std::fs::read(&path).unwrap();
            assert!(!data.windows(11).any(|w| w == b"muy-secreto"), "{}", path.display());
        }
    }
    assert!(files > 0);
    b.remove();
}

/// El envio que fallo sin respuesta tambien se puede reenviar, y solo preguntando.
#[test]
fn a_form_that_got_no_answer_is_sent_again_only_when_the_user_says_so() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("sin_respuesta");
    let ask = "tecla f5\nesperar_dialogo 120\nreloj 500\n";
    let script = [
        &format!("navegar http://127.0.0.1:{}/publica\nesperar_carga\nesperar_titulo publica 180\n", b.port),
        "js document.forms[0].action = '/?r-corta'; document.forms[0].submit()\nesperar_titulo 127.0.0.1 180\nesperar_carga\n",
        ask,
        "tecla escape\n",
        ask,
        "tecla enter\nesperar_carga\n",
        // Fallado otra vez, sigue preguntando.
        ask,
        "tecla escape\nsalir\n",
    ];
    b.run(&script.concat());
    assert_eq!(b.take_asked().into_iter().filter(|q| q.contains("r-")).collect::<Vec<_>>(), ["POST r-corta", "POST r-corta"]);
    b.remove();
}

/// La entrada que se deja guarda donde estaba al anadir la otra, aunque el script siga desplazando despues.
#[test]
fn an_entry_left_by_push_state_keeps_where_it_was_at_that_moment() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("dejada");
    b.run(
        &[
            format!("navegar http://127.0.0.1:{}/doc\nesperar_carga\nesperar_titulo d_1_a_-_0 180\n", b.port),
            // Dos cambios de entrada y tres desplazamientos en el mismo guion, sin dejar que se anote nada en medio.
            "clic 200 300\njs scrollTo(0, 100); history.pushState({ p: 2 }, '', '/doc/b'); scrollTo(0, 200); history.pushState({ p: 3 }, '', '/doc/c'); scrollTo(0, 300)\n".into(),
            "esperar_titulo d_1_c_3_300 180\nesperar_desplazamiento 300 180\n".into(),
            "tecla alt+left\nesperar_titulo d_1_b_2_200 180\ntecla alt+left\nesperar_titulo d_1_a_-_100 180\n".into(),
            "tecla alt+right\nesperar_titulo d_1_b_2_200 180\n".into(),
            // La copia lo sabe por el navegador, no por el documento.
            "orden duplicar\nesperar_titulo d_2_b_2_200 180\ntecla alt+left\nesperar_titulo d_2_a_-_100 180\nsalir\n".into(),
        ]
        .concat(),
    );
    b.remove();
}

#[test]
fn text_typed_inside_a_shadow_tree_comes_back_with_the_session() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("sombra");
    let first = [
        "orden inicio_continuar\n".to_string(),
        format!("navegar http://127.0.0.1:{}/sombra\nesperar_carga\nesperar_titulo s_ 180\n", b.port),
        "clic 50 100\nteclear Ana\nesperar_titulo s_Ana 180\nesperar_formulario Ana 180\nsalir\n".into(),
    ];
    b.run(&first.concat());
    b.run("esperar_titulo s_Ana 180\nsalir\n");
    b.remove();
}

/// Un perfil copiado de otra cuenta: la sesion de antes no se descifra. La de ahora se restaura
/// desde lo guardado al lado y, cuando la de antes vuelve a leerse, sus pestanas quedan en las
/// cerradas.
#[test]
fn a_session_kept_beside_an_unreadable_one_comes_back_with_its_windows() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let b = Browser::new("al-lado");
    b.run(&[b.tabs(&["vieja"]), "cerrar_ventana\n".into()].concat());
    // Como copiada: todo lo de la sesion esta y no se descifra.
    let perfil = b.dir.join("perfil");
    let sealed: Vec<(PathBuf, Vec<u8>)> = ["sesion.bin", "sesion-historial.bin"]
        .iter()
        .map(|name| {
            let path = perfil.join(name);
            let own = std::fs::read(&path).unwrap();
            let mut other = own.clone();
            *other.last_mut().unwrap() ^= 1;
            std::fs::write(&path, other).unwrap();
            (path, own)
        })
        .collect();
    let script = [b.tabs(&["a", "b"]), "orden nueva_ventana\nventana 1\nesperar 300\n".into(), b.go("c"), "orden salir_navegador\n".into()];
    b.run(&script.concat());
    assert!(perfil.join("sesion.bin.entretanto").exists());
    assert_eq!(b.restored("a b* | c*"), "a b* | c*");

    for (path, own) in &sealed {
        std::fs::write(path, own).unwrap();
    }
    let script = ["esperar_pestanas 180 a b* | c*\nventana 0\nenfocar\ntecla ctrl+shift+t\n".to_string(), seen("a b vieja* | c*")];
    assert_eq!(b.run(&script.concat()), ["a b vieja* | c*"]);
    assert!(!perfil.join("sesion.bin.entretanto").exists(), "ya esta en su sitio");
    b.remove();
}
