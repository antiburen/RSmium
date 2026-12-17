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
        let t = Instant::now();
        let r = sandbox::try_load_system_dll(&name);
        let _ = chan.send(format!("carga|{}|{}|{}", r.is_ok(), r.err().map(|e| e.to_string()).unwrap_or_default(), t.elapsed().as_millis()).as_bytes());
    }
    let _ = chan.send(b"fin");
    let _ = chan.recv();
    std::process::exit(0);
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
            limits: Limits { read_timeout: Some(Duration::from_secs(30)), ..Limits::default() },
            ..base
        };
        let (child, chan) = sandbox::launch(&cfg).expect("el sandbox debe poder aplicarse");
        let quiet = String::from_utf8_lossy(&chan.recv().unwrap()).into_owned();
        assert_eq!(quiet, "silencioso|true", "{label}: el hijo debe heredar el modo de error silencioso");
        chan.send(name.as_bytes()).unwrap();
        let load = String::from_utf8_lossy(&chan.recv().unwrap()).into_owned();
        println!("{label}: {name}: {load}");
        let f: Vec<&str> = load.split('|').collect();
        assert_eq!(f[1], "false", "{label}: una DLL que no firma Microsoft no debe cargar");
        // Con dialogo, la carga esperaria a que alguien pulsara Aceptar. Sin el tarda decimas
        // (la primera comprobacion de firma de la sesion, en frio, se ha visto tardar 10 s).
        assert!(f[3].parse::<u64>().unwrap() < 30_000, "{label}: la carga tardo demasiado: {load}");
        assert_eq!(chan.recv().unwrap(), b"fin");
        let _ = chan.send(b"adios");
        assert_eq!(child.wait(Some(Duration::from_secs(10))).unwrap(), Some(0));
    }
}
