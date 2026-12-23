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
        format!("navegar http://127.0.0.1:{}/?{n}\nesperar_carga\nesperar_titulo lista 180\n", self.port)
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

    /// Arranca sin URLs (con la sesion, si la hay) y ejecuta el guion hasta que sale. Devuelve las
    /// lineas de `pestanas.txt`.
    fn run(&self, script: &str) -> Vec<String> {
        std::fs::write(self.dir.join("guion.txt"), script).unwrap();
        let _ = std::fs::remove_file(self.dir.join("pestanas.txt"));
        run_script(&self.dir);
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

fn run_script(dir: &Path) {
    let opts = Options {
        profile_dir: Some(dir.join("perfil")),
        custom_profile: true,
        test_script: Some(dir.join("guion.txt")),
        window_size: Some((900, 600)),
        child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
        no_gpu: true,
        // Los nombres de las paginas internas cambian con el idioma.
        lang: rsm_strings::Lang::parse("es"),
        ..Options::default()
    };
    assert_eq!(rsmium::app::run(opts, Instant::now()), 0);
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
    run_script(Path::new(&dir));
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
    // La prueba se lanza a si misma para hacer de navegador. `sandbox::launch` no sirve: el navegador
    // tiene que poder lanzar a su vez sus renderers.
    #[allow(clippy::disallowed_methods)]
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(args("cut_session_child"))
        .env(CUT, &b.dir)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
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
