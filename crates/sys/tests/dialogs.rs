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
use std::time::{Duration, Instant};

/// DLL de System32 que no firma Microsoft, de los fabricantes habituales.
const CANDIDATES: &[&str] = &["nvspcap64.dll", "nvapi64.dll", "nvcuda.dll", "igdumdim64.dll", "igd10iumd64.dll", "atiadlxx.dll", "amdihk64.dll", "aticfx64.dll"];

#[test]
fn dialogs_child_entry() {
    if !sandbox::is_sandboxed_child() {
        return;
    }
    let chan = match sandbox::child_channel(Limits { read_timeout: Some(Duration::from_secs(30)), ..Limits::default() }) {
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

/// Recibe del hijo; si vence el plazo, dice si hay un dialogo de error abierto en el escritorio
/// (que explicaria la espera) o no (arranque lento).
fn recv_or_explain(chan: &rsm_sys::ipc::Channel, label: &str, step: &str) -> Vec<u8> {
    match chan.recv() {
        Ok(m) => m,
        Err(e) => {
            let dialogs = rsm_sys::window::visible_window_titles(DIALOG_TITLES).unwrap_or_default();
            if dialogs.is_empty() {
                panic!("{label}: el hijo no respondio en el paso «{step}» ({e}); no hay ningun dialogo de error en el escritorio: arranque lento, no un dialogo");
            }
            panic!("{label}: el hijo no respondio en el paso «{step}» ({e}) y HAY DIALOGOS ABIERTOS: {dialogs:?}");
        }
    }
}

#[test]
fn sandboxed_child_never_shows_error_dialogs() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let sysdir = rsm_sys::system::system_directory().unwrap();
    let Some(name) = CANDIDATES.iter().find(|n| sysdir.join(n).exists()) else {
        println!("OMITIDA la carga: no hay ninguna DLL de controlador conocida en System32");
        return;
    };
    // Las tres configuraciones que se lanzan de verdad: renderer, medios y GPU.
    for (label, base) in [("renderer", SandboxConfig::default()), ("medios", sandbox::media_config(sandbox::MediaProfile::Strict)), ("gpu", sandbox::gpu_config())] {
        let cfg = SandboxConfig {
            args: ["dialogs_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
            limits: Limits { read_timeout: Some(Duration::from_secs(60)), ..Limits::default() },
            ..base
        };
        let (child, chan) = sandbox::launch(&cfg).expect("el sandbox debe poder aplicarse");
        // El arranque del hijo (que con un binario nuevo y el equipo cargado puede ser lento) no
        // cuenta: su canal espera lo que haga falta hasta el saludo y el calentamiento.
        let quiet = String::from_utf8_lossy(&recv_or_explain(&chan, label, "arranque")).into_owned();
        assert_eq!(quiet, "silencioso|true", "{label}: el hijo debe heredar el modo de error silencioso");
        chan.send(name.as_bytes()).unwrap();
        let warm = String::from_utf8_lossy(&recv_or_explain(&chan, label, "carga en frio")).into_owned();
        assert_eq!(warm, "calentamiento|false", "{label}: una DLL que no firma Microsoft no debe cargar");
        let load = String::from_utf8_lossy(&recv_or_explain(&chan, label, "carga bloqueada")).into_owned();
        println!("{label}: {name}: {load}");
        let f: Vec<&str> = load.split('|').collect();
        assert_eq!(f[1], "false", "{label}: una DLL que no firma Microsoft no debe cargar");
        // Con dialogo, la carga esperaria a que alguien pulsara Aceptar. Sin el, y ya en caliente,
        // tarda decimas. Si tardase, se dice si habia un dialogo.
        let ms = f[3].parse::<u64>().unwrap();
        if ms >= 10_000 {
            let dialogs = rsm_sys::window::visible_window_titles(DIALOG_TITLES).unwrap_or_default();
            panic!("{label}: la carga tardo {ms} ms; dialogos de error en el escritorio: {dialogs:?}");
        }
        assert_eq!(chan.recv().unwrap(), b"fin");
        let _ = chan.send(b"adios");
        assert_eq!(child.wait(Some(Duration::from_secs(10))).unwrap(), Some(0));
    }
}
