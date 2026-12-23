//! Un proceso aislado nunca abre dialogos de error de Windows en el escritorio del usuario.
//!
//! Caso real: la captura de pantalla de un controlador (p. ej. `nvspcap64.dll` de NVIDIA) se
//! inyecta en todo proceso que usa Direct3D; la politica «solo binarios de Microsoft» la
//! bloquea (bien), y sin modo de error silencioso Windows mostraba «Imagen incorrecta» con
//! 0xC0000428. El hijo comprueba primero que hereda el modo silencioso y solo entonces intenta
//! cargar una DLL de otro fabricante: si el modo faltara, la prueba falla sin intentarlo, para no
//! abrir el dialogo.

use rsm_sys::ipc::Limits;
use rsm_sys::sandbox::{self, SandboxConfig};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
/// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
fn omitida(motivo: impl std::fmt::Display) {
    let prueba = std::thread::current().name().unwrap_or("?").to_string();
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
}

/// DLL de System32 que no firma Microsoft, de los fabricantes habituales.
const CANDIDATES: &[&str] =
    &["nvspcap64.dll", "nvapi64.dll", "nvcuda.dll", "igdumdim64.dll", "igd10iumd64.dll", "atiadlxx.dll", "amdihk64.dll", "aticfx64.dll"];

#[test]
fn dialogs_child_entry() {
    if !sandbox::is_sandboxed_child() {
        return;
    }
    let chan = match sandbox::child_channel(Limits::default()) {
        Ok(c) => c,
        Err(_) => std::process::exit(3),
    };
    let status = sandbox::current_status();
    let quiet = status.as_ref().is_ok_and(|s| s.quiet_errors);
    let _ = chan.send(format!("silencioso|{quiet}").as_bytes());
    if quiet {
        let name = String::from_utf8_lossy(&chan.recv().unwrap_or_default()).into_owned();
        // Calentamiento: la misma carga una vez sin medir, para que el arranque en frio (antivirus
        // con un binario recien compilado, primera comprobacion de firmas) no cuente. Tampoco
        // puede abrir un dialogo: si lo abriera, el padre lo detecta mientras espera.
        let r = sandbox::try_load_system_dll(&name);
        let _ = chan.send(format!("calentamiento|{}", r.is_ok()).as_bytes());
        let t = Instant::now();
        let r = sandbox::try_load_system_dll(&name);
        let _ = chan.send(format!("carga|{}|{}|{}", r.is_ok(), r.err().map(|e| e.to_string()).unwrap_or_default(), t.elapsed().as_millis()).as_bytes());
    }
    let _ = chan.send(b"fin");
    let _ = chan.recv();
    std::process::exit(0);
}

/// Titulos de los dialogos de error de carga de Windows (en espanol y en ingles).
const DIALOG_TITLES: &[&str] = &["Imagen incorrecta", "Bad Image", "dialogs-"];

/// Recibe del hijo sin plazo de reloj: lo que demuestra la prueba no depende de lo que tarde el
/// arranque en frio con el equipo cargado. Mientras se espera, un vigilante mira el escritorio:
/// si aparece un dialogo de error, lo apunta y termina al hijo (el canal se rompe y la prueba
/// falla diciendo cual era).
fn recv_watched(chan: &rsm_sys::ipc::Channel, child: &sandbox::SandboxedProcess, label: &str, step: &str) -> Vec<u8> {
    let done = AtomicBool::new(false);
    let seen: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let r = std::thread::scope(|s| {
        s.spawn(|| {
            while !done.load(Ordering::Acquire) {
                let dialogs = rsm_sys::window::visible_window_titles(DIALOG_TITLES).unwrap_or_default();
                if !dialogs.is_empty() {
                    *seen.lock().unwrap_or_else(|p| p.into_inner()) = dialogs;
                    let _ = child.kill();
                    return;
                }
                if child.wait(Some(Duration::from_millis(250))).ok().flatten().is_some() {
                    return;
                }
            }
        });
        let r = chan.recv();
        done.store(true, Ordering::Release);
        r
    });
    let dialogs = seen.into_inner().unwrap_or_else(|p| p.into_inner());
    assert!(dialogs.is_empty(), "{label}: HAY DIALOGOS DE ERROR en el paso «{step}»: {dialogs:?}");
    r.unwrap_or_else(|e| panic!("{label}: el hijo termino en el paso «{step}» sin responder ({e}); no hubo dialogos"))
}

#[test]
fn sandboxed_child_never_shows_error_dialogs() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let sysdir = rsm_sys::system::system_directory().unwrap();
    let Some(name) = CANDIDATES.iter().find(|n| sysdir.join(n).exists()) else {
        omitida("no hay ninguna DLL de controlador conocida en System32");
        return;
    };
    // Las tres configuraciones que se lanzan de verdad: renderer, medios y GPU.
    for (label, base) in
        [("renderer", SandboxConfig::default()), ("medios", sandbox::media_config(sandbox::MediaProfile::Strict)), ("gpu", sandbox::gpu_config())]
    {
        let cfg = SandboxConfig {
            args: ["dialogs_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
            limits: Limits::default(),
            ..base
        };
        let (child, chan) = sandbox::launch(&cfg).expect("el sandbox debe poder aplicarse");
        // El arranque del hijo (que con un binario nuevo y el equipo cargado puede ser lento) no
        // cuenta: se espera lo que haga falta, vigilando que no aparezca ningun dialogo.
        let quiet = String::from_utf8_lossy(&recv_watched(&chan, &child, label, "arranque")).into_owned();
        assert_eq!(quiet, "silencioso|true", "{label}: el hijo debe heredar el modo de error silencioso");
        chan.send(name.as_bytes()).unwrap();
        let warm = String::from_utf8_lossy(&recv_watched(&chan, &child, label, "carga en frio")).into_owned();
        assert_eq!(warm, "calentamiento|false", "{label}: una DLL que no firma Microsoft no debe cargar");
        let load = String::from_utf8_lossy(&recv_watched(&chan, &child, label, "carga bloqueada")).into_owned();
        println!("{label}: {name}: {load}");
        let f: Vec<&str> = load.split('|').collect();
        assert_eq!(f[1], "false", "{label}: una DLL que no firma Microsoft no debe cargar");
        assert!(f[2].contains("577"), "{label}: la carga se rechaza por la firma (error 577): {load}");
        // Con dialogo, la carga esperaria a que alguien pulsara Aceptar: el vigilante lo habria
        // visto. Sin el, la carga vuelve sola, tarde lo que tarde.
        assert_eq!(recv_watched(&chan, &child, label, "fin"), b"fin");
        let _ = chan.send(b"adios");
        assert_eq!(child.wait(None).unwrap(), Some(0));
    }
}
