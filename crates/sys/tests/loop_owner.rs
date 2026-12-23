//! Cerrar por la fuerza el proceso dueno de un bucle que escucha y no contesta.

use rsm_sys::window::{EventLoop, end_loop_owner, send_to_loop};
use std::time::{Duration, Instant};

const NAME: &str = "RSM_SYS_BUCLE_COLGADO";

/// Un bucle que escucha y no atiende a nadie. Sin la variable no hace nada.
#[test]
fn hung_loop_child() {
    if let Ok(name) = std::env::var(NAME) {
        let el = EventLoop::new().unwrap();
        el.listen(&name);
        std::thread::sleep(Duration::from_secs(600));
    }
}

#[test]
fn only_a_hung_loop_of_the_same_program_is_closed() {
    let name = format!("rsm-sys.colgado.{}", std::process::id());
    #[allow(clippy::disallowed_methods)] // hace falta otro proceso, sin aislar
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["hung_loop_child", "--exact", "-q"])
        .env(NAME, &name)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let ceiling = Instant::now() + Duration::from_secs(120);
    let error = loop {
        let error = send_to_loop(&name, b"hola", Duration::from_secs(1)).unwrap_err().kind();
        if error != std::io::ErrorKind::NotFound || Instant::now() > ceiling {
            break error;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // Pasado un rato (medio minuto) Windows lo da por colgado y contesta al momento, sin decir por
    // que: tiene que seguir siendo lo mismo, aunque lo ultimo que fallo en este hilo fuera un
    // permiso (abrir una carpeta como archivo).
    let wait = Duration::from_secs(2);
    let (before, later, at_once) = loop {
        let before = std::fs::File::open(std::env::current_dir().unwrap()).map(|_| ()).map_err(|e| e.raw_os_error());
        let asked = Instant::now();
        let later = send_to_loop(&name, b"hola", wait).unwrap_err().kind();
        let at_once = asked.elapsed() < wait / 2;
        if at_once || later != std::io::ErrorKind::TimedOut || Instant::now() > ceiling {
            break (before, later, at_once);
        }
    };
    let other = std::env::var_os("SystemRoot").map(|r| std::path::PathBuf::from(r).join("explorer.exe")).unwrap();
    let refused = end_loop_owner(&name, &other).map_err(|e| e.kind());
    let alive = matches!(child.try_wait(), Ok(None));
    let closed = end_loop_owner(&name, &std::env::current_exe().unwrap()).map_err(|e| e.kind());
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!((before, at_once), (Err(Some(5)), true));
    assert_eq!((error, later), (std::io::ErrorKind::TimedOut, std::io::ErrorKind::TimedOut));
    assert_eq!(refused, Err(std::io::ErrorKind::PermissionDenied));
    assert!(alive, "se ha cerrado un programa que no era");
    assert_eq!(closed, Ok(()));
}
