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
use std::net::TcpListener;
use std::path::{Path, PathBuf};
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

fn server() -> u16 {
    const PAGE: &str = "<!doctype html><title>lista</title>";
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                loop {
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match s.read(&mut b) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&b[..n]),
                        }
                    }
                    buf.clear();
                    let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{PAGE}", PAGE.len());
                    if s.write_all(out.as_bytes()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

/// Un perfil propio y el servidor de sus paginas.
struct Browser {
    dir: PathBuf,
    port: u16,
}

impl Browser {
    fn new(tag: &str) -> Browser {
        let dir = std::env::temp_dir().join(format!("rsmium-sesion-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Browser { dir, port: server() }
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

    /// Las ventanas con las que arranca el navegador.
    fn restored(&self) -> String {
        self.run("esperar 300\npestanas pestanas.txt\nsalir\n").join("\n")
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
    assert_eq!(b.restored(), "^a c* b");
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
    assert_eq!(b.restored(), "c*");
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
    assert_eq!(b.restored(), "a b*");
    // Y una ventana normal nueva mientras sigue incognito la trae de vuelta, como Chrome.
    let script = [
        INCOGNITO.to_string(),
        b.go("secreto"),
        "ventana 0\ncerrar_ventana\nventana 0\norden nueva_ventana\nesperar 300\npestanas pestanas.txt\nsalir\n".into(),
    ]
    .concat();
    assert_eq!(b.run(&script), ["incognito: secreto* | a b*"]);
    b.assert_no_incognito_on_disk();
    assert_eq!(b.restored(), "a b*");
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
    assert_eq!(b.restored(), "a*");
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
    assert_eq!(b.restored(), "a* | b*");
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
        assert_eq!(b.restored(), "nueva-pestana*", "{close_last:?}");
    }
    b.remove();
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
    let ceiling = Instant::now() + Duration::from_secs(600);
    let ready = loop {
        if b.dir.join("listo.txt").exists() {
            break true;
        }
        if !matches!(child.try_wait(), Ok(None)) || Instant::now() > ceiling {
            break false;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let _ = child.kill();
    let _ = child.wait();
    let log = std::fs::read_to_string(b.dir.join("prueba.log")).unwrap_or_default();
    assert!(ready, "{log}");
    b.assert_no_incognito_on_disk();
    assert_eq!(b.restored(), "^a* c b");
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
    let seen = "esperar 300\npestanas pestanas.txt\nsalir\n";
    assert_eq!(b.start(seen, false, &["x", "y"]), ["b* | a x* y"]);
    // Y quedan en la sesion.
    assert_eq!(b.restored(), "b* | a x* y");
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
    let seen = "esperar 300\npestanas pestanas.txt\nsalir\n";
    assert_eq!(b.start(seen, true, &[]), ["incognito: nueva-pestana*"]);
    assert_eq!(b.start(seen, true, &["secreto"]), ["incognito: secreto*"]);
    assert_eq!(session(), saved);
    b.assert_no_incognito_on_disk();
    assert_eq!(b.restored(), "a b*");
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
