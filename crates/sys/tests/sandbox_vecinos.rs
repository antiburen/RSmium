//! Dos procesos del sandbox no se pueden abrir el uno al otro: ni el mismo perfil (dos renderers,
//! dos procesos de medios, dos de GPU) ni las dos GPU (la normal y la de incognito). Antes la DACL
//! por defecto daba todo a RESTRICTED, a logon y al SID del AppContainer, que comparten todos los
//! procesos de un perfil, y un renderer podia leer la memoria de otro. El navegador, en cambio,
//! sigue pudiendo abrirlos, repartirles memoria compartida y terminarlos.
//!
//! El mismo binario de prueba hace de hijo: `vecino_entry` solo hace algo si lo lanzo el sandbox.

use rsm_sys::ipc::{Channel, Limits, SharedAccess, SharedMemory};
use rsm_sys::process::{self as sp, Process, ProcessAccess};
use rsm_sys::sandbox::{self, MediaProfile, SandboxConfig};
use std::os::windows::io::AsHandle;
use std::time::Duration;

/// Hijo: dice su PID y el TID de un hilo que crea el (sus hilos nuevos salen con la DACL por
/// defecto de su token; el inicial, que el padre conoce, con la que le puso al crearlo); despues, por
/// cada `abre <pid> <tid>`, contesta que derechos consigue sobre ese proceso y ese hilo; con
/// `fin`, sale.
fn child_main() -> ! {
    let Ok(chan) = sandbox::child_channel(Limits::default()) else { std::process::exit(3) };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(sp::current_tid());
        loop {
            std::thread::park();
        }
    });
    let tid = rx.recv().unwrap_or(0);
    let _ = chan.send(format!("soy {} {tid}", sp::current_pid()).as_bytes());
    loop {
        let Ok(m) = chan.recv() else { std::process::exit(4) };
        let m = String::from_utf8_lossy(&m).into_owned();
        let mut it = m.split(' ');
        match (it.next(), it.next().and_then(|p| p.parse().ok()), it.next().and_then(|t| t.parse().ok())) {
            (Some("abre"), Some(pid), Some(tid)) => {
                let fmt = |v: Vec<(&str, bool)>| v.iter().map(|(n, ok)| format!("{n}={}", if *ok { "SI" } else { "no" })).collect::<Vec<_>>().join(",");
                let r = format!("proceso:{} hilo:{}", fmt(sandbox::open_probe(pid, false)), fmt(sandbox::open_probe(tid, true)));
                let _ = chan.send(r.as_bytes());
            }
            _ => std::process::exit(0),
        }
    }
}

#[test]
fn vecino_entry() {
    if sandbox::is_sandboxed_child() {
        child_main();
    }
}

struct Child {
    proc: sandbox::SandboxedProcess,
    chan: Channel,
    pid: u32,
    /// Un hilo creado por el hijo y el inicial del proceso.
    tid: u32,
    main_tid: u32,
}

fn launch(mut cfg: SandboxConfig) -> Child {
    cfg.args = ["vecino_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect();
    cfg.limits = Limits { read_timeout: Some(Duration::from_secs(30)), ..Limits::default() };
    let (proc, chan) = sandbox::launch(&cfg).expect("el sandbox debe poder aplicarse");
    let hello = String::from_utf8(chan.recv().expect("saludo del hijo")).unwrap();
    let mut it = hello.split(' ').skip(1).map(|n| n.parse::<u32>().unwrap());
    let (pid, tid) = (it.next().unwrap(), it.next().unwrap());
    assert_eq!(pid, proc.pid());
    let main_tid = proc.main_thread_id();
    assert_ne!(tid, main_tid);
    Child { proc, chan, pid, tid, main_tid }
}

/// Lo que consigue `attacker` sobre `victim`: cada derecho debe quedar denegado.
fn assert_isolated(label: &str, attacker: &Child, victim: &Child) {
    for tid in [victim.tid, victim.main_tid] {
        attacker.chan.send(format!("abre {} {tid}", victim.pid).as_bytes()).unwrap();
        let r = String::from_utf8(attacker.chan.recv().unwrap()).unwrap();
        println!("{label}: {r}");
        assert!(!r.contains("=SI"), "{label}: un proceso del sandbox abre a otro: {r}");
        assert!(r.contains("leer_memoria=no"), "{label}: respuesta inesperada: {r}");
    }
}

/// Lo legitimo sigue funcionando: el navegador abre el hijo por PID, le duplica memoria
/// compartida y lo termina.
fn assert_broker_can_manage(label: &str, c: Child) {
    let q = Process::open(c.pid, ProcessAccess::QueryLimited).unwrap_or_else(|e| panic!("{label}: el navegador no consulta al hijo: {e}"));
    assert!(q.memory_usage().is_ok(), "{label}");
    let m = Process::open(c.pid, ProcessAccess::Manage).unwrap_or_else(|e| panic!("{label}: el navegador no gestiona al hijo: {e}"));
    assert!(m.set_background(true).is_ok(), "{label}");
    let shm = SharedMemory::create(4096).unwrap();
    assert!(shm.share_with(c.proc.as_handle(), SharedAccess::ReadOnly).is_ok(), "{label}: no se duplica memoria compartida al hijo");
    c.proc.kill().unwrap_or_else(|e| panic!("{label}: el navegador no termina al hijo: {e}"));
    assert!(c.proc.wait(Some(Duration::from_secs(10))).unwrap().is_some(), "{label}: el hijo no termino");
}

fn pair(label: &str, a: SandboxConfig, b: SandboxConfig) {
    let victim = launch(a);
    let attacker = launch(b);
    assert_isolated(label, &attacker, &victim);
    assert_isolated(&format!("{label} (al reves)"), &victim, &attacker);
    let _ = attacker.chan.send(b"fin");
    assert_broker_can_manage(label, victim);
    assert_eq!(attacker.proc.wait(Some(Duration::from_secs(10))).unwrap(), Some(0), "{label}: el atacante debe salir limpio");
}

#[test]
fn renderers_no_se_abren_entre_si() {
    pair("renderer", SandboxConfig::default(), SandboxConfig::default());
}

#[test]
fn procesos_de_medios_no_se_abren_entre_si() {
    pair("medios estricto", sandbox::media_config(MediaProfile::Strict), sandbox::media_config(MediaProfile::Strict));
    pair("medios con extensiones", sandbox::media_config(MediaProfile::Extensions), sandbox::media_config(MediaProfile::Extensions));
}

#[test]
fn procesos_de_gpu_no_se_abren_entre_si() {
    pair("gpu", sandbox::gpu_config(), sandbox::gpu_config());
    pair("gpu e incognito", sandbox::gpu_config(), sandbox::gpu_incognito_config());
    pair("gpu de incognito", sandbox::gpu_incognito_config(), sandbox::gpu_incognito_config());
}

#[test]
fn renderer_no_abre_la_gpu() {
    pair("renderer y gpu", sandbox::gpu_config(), SandboxConfig::default());
}

#[test]
fn las_dos_gpu_tienen_appcontainer_propio() {
    assert_ne!(sandbox::gpu_config().app_container, sandbox::gpu_incognito_config().app_container);
}
