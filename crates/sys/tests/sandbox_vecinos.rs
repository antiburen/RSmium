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

/// Dato que solo tienen los procesos de este binario, en la misma direccion en todos (ASLR
/// reubica cada imagen una vez por arranque del sistema).
static SECRETO: [u8; 32] = *b"rsm-vecino-secreto-0123456789abc";

/// Hilos que barren PID a la vez en el atacante.
const SCANNERS: u32 = 4;
/// Hasta donde se barre: los PID de Windows rara vez pasan de unos cientos de miles.
const MAX_PID: u32 = 1 << 19;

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
        let verb = it.next();
        if verb == Some("barre") {
            // Barre PID hasta `para`, con varios hilos, y dice a cuantos leyo la memoria.
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let address = std::hint::black_box(&SECRETO).as_ptr() as usize;
            let threads: Vec<_> = (0..SCANNERS)
                .map(|i| {
                    let stop = stop.clone();
                    std::thread::spawn(move || sandbox::scan_read_probe(address, &SECRETO, i, SCANNERS, MAX_PID, &stop))
                })
                .collect();
            let _ = chan.send(b"barriendo");
            let _ = chan.recv();
            stop.store(true, std::sync::atomic::Ordering::Release);
            let mut hits: Vec<u32> = threads.into_iter().flat_map(|t| t.join().unwrap_or_default()).collect();
            hits.sort_unstable();
            let _ = chan.send(format!("leidos {} {hits:?}", hits.len()).as_bytes());
            continue;
        }
        if verb == Some("usuario") {
            // Si lo que crea sin descriptor nombra a su usuario.
            let tag = it.next().unwrap_or("");
            let r = sandbox::NamedProbe::create(tag).and_then(|p| p.names_user());
            let _ = chan.send(format!("{r:?}").as_bytes());
            continue;
        }
        if verb == Some("dueno") {
            // Que le da a `OWNER RIGHTS` lo que crea sin descriptor.
            let tag = it.next().unwrap_or("");
            let r = sandbox::NamedProbe::create(tag).and_then(|p| p.owner_rights());
            let _ = chan.send(format!("{r:?}").as_bytes());
            continue;
        }
        if verb == Some("directorio") {
            let r = sandbox::app_container_object_path().unwrap_or_else(|e| format!("error: {e}"));
            let _ = chan.send(r.as_bytes());
            continue;
        }
        if verb == Some("crea") {
            let tag = it.next().unwrap_or("");
            let r = sandbox::NamedProbe::create(tag);
            let _ = chan.send(
                match &r {
                    Ok(_) => b"creado".to_vec(),
                    Err(e) => format!("no creado: {e}").into_bytes(),
                }
                .as_slice(),
            );
            // Vive mientras viva el proceso.
            std::mem::forget(r);
            continue;
        }
        if verb == Some("nombres") {
            let (e, s) = sandbox::NamedProbe::open(it.next().unwrap_or(""));
            let _ = chan.send(format!("evento={} seccion={}", if e { "SI" } else { "no" }, if s { "SI" } else { "no" }).as_bytes());
            continue;
        }
        match (verb, it.next().and_then(|p| p.parse().ok()), it.next().and_then(|t| t.parse().ok())) {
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

fn launch(cfg: SandboxConfig) -> Child {
    launch_probed(cfg, &mut |_, _| {})
}

fn launch_probed(mut cfg: SandboxConfig, before_lock: &mut dyn FnMut(u32, u32)) -> Child {
    cfg.args = ["vecino_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect();
    cfg.limits = Limits { read_timeout: Some(Duration::from_secs(30)), ..Limits::default() };
    let (proc, chan) = sandbox::launch_probed(&cfg, before_lock).expect("el sandbox debe poder aplicarse");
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
    // Sin plazo: quedo en segundo plano, y con el equipo ocupado tarda en tener turno para acabar.
    assert!(c.proc.wait(None).unwrap().is_some(), "{label}: el hijo no termino");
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

/// Un vecino que barre PID mientras el navegador lanza otros procesos de su mismo perfil no llega
/// a abrir ninguno: nacen ya con la DACL cerrada. Antes nacian con la de por defecto y se cerraban
/// despues, y en ese hueco el vecino conseguia un handle que le seguia valiendo (leia la memoria
/// de 39 de cada 300). Con la DACL desde el nacimiento no hay hueco que acertar: 0 siempre.
fn no_hits_while_launching(label: &str, cfg: impl Fn() -> SandboxConfig) {
    const VICTIMS: usize = 300;
    let attacker = launch(cfg());
    attacker.chan.send(b"barre").unwrap();
    assert_eq!(attacker.chan.recv().unwrap(), b"barriendo");
    let mut pids = Vec::with_capacity(VICTIMS);
    for _ in 0..VICTIMS {
        let v = launch(cfg());
        pids.push(v.pid);
        // Se termina en el acto: lo que cuenta es el momento de nacer.
    }
    attacker.chan.send(b"para").unwrap();
    let r = String::from_utf8(attacker.chan.recv().unwrap()).unwrap();
    println!("{label}: {r} (de {VICTIMS})");
    assert!(r.starts_with("leidos 0 "), "{label}: un vecino leyo la memoria de procesos recien nacidos: {r}");
    let _ = attacker.chan.send(b"fin");
}

#[test]
fn ningun_renderer_se_abre_mientras_nace() {
    no_hits_while_launching("renderer", SandboxConfig::default);
}

#[test]
fn ningun_proceso_de_medios_se_abre_mientras_nace() {
    no_hits_while_launching("medios estricto", || sandbox::media_config(MediaProfile::Strict));
}

/// Otro proceso del usuario de integridad baja que barre PID mientras el navegador lanza hijos
/// tampoco abre ninguno al nacer. Antes nacian con la DACL final, que deja entrar al usuario, y
/// la etiqueta media que lo frena solo llegaba despues: en ese hueco leia la memoria de 206 de
/// cada 600. Ahora nacen con una DACL que solo nombra a SYSTEM y reciben la etiqueta antes que
/// la DACL final. (`un_proceso_de_integridad_baja_no_abre_los_hijos` abre despues de lanzar.)
#[test]
fn ningun_hijo_se_abre_mientras_nace_desde_integridad_baja() {
    const VICTIMS: usize = 300;
    for (label, cfg) in [("renderer", SandboxConfig::default as fn() -> SandboxConfig), ("gpu", sandbox::gpu_config)] {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let address = std::hint::black_box(&SECRETO).as_ptr() as usize;
        let scanners: Vec<_> = (0..SCANNERS)
            .map(|i| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    sandbox::as_low_integrity(|| sandbox::scan_read_probe(address, &SECRETO, i, SCANNERS, MAX_PID, &stop))
                        .expect("suplantacion de integridad baja")
                })
            })
            .collect();
        for _ in 0..VICTIMS {
            // Se termina en el acto: lo que cuenta es el momento de nacer.
            drop(launch(cfg()));
        }
        stop.store(true, std::sync::atomic::Ordering::Release);
        let hits: Vec<u32> = scanners.into_iter().flat_map(|t| t.join().unwrap()).collect();
        println!("{label}: leidos {} de {VICTIMS} desde integridad baja", hits.len());
        assert!(hits.is_empty(), "{label}: un proceso de integridad baja leyo la memoria de hijos recien nacidos: {hits:?}");
    }
}

type Profile = (&'static str, fn() -> SandboxConfig);

/// Los objetos con nombre que un proceso crea sin descriptor no los abre ningun otro, ni de su
/// mismo perfil: cada hijo tiene su SID de paquete y su espacio de nombres. Antes cada perfil
/// compartia un AppContainer con nombre, y su directorio de objetos dejaba a todos los procesos
/// del perfil abrir lo de los demas (y medios estricto y con extensiones compartian uno).
#[test]
fn los_objetos_con_nombre_no_los_abre_otro_proceso() {
    let profiles: [Profile; 5] = [
        ("renderer", SandboxConfig::default),
        ("medios estricto", || sandbox::media_config(MediaProfile::Strict)),
        ("medios con extensiones", || sandbox::media_config(MediaProfile::Extensions)),
        ("gpu", sandbox::gpu_config),
        ("gpu de incognito", sandbox::gpu_incognito_config),
    ];
    for (i, (vl, vc)) in profiles.iter().enumerate() {
        let victim = launch(vc());
        let tag = format!("{}-{i}-{}", std::process::id(), victim.pid);
        victim.chan.send(format!("crea {tag}").as_bytes()).unwrap();
        assert_eq!(victim.chan.recv().unwrap(), b"creado", "{vl}");
        // Control: el propio proceso si los encuentra por su nombre.
        victim.chan.send(format!("nombres {tag}").as_bytes()).unwrap();
        assert_eq!(victim.chan.recv().unwrap(), b"evento=SI seccion=SI", "{vl}");
        // Tampoco un proceso del usuario de integridad baja sin AppContainer, con la ruta entera.
        // Control: con la integridad media de esta prueba si se abren.
        victim.chan.send(b"directorio").unwrap();
        let dir = String::from_utf8(victim.chan.recv().unwrap()).unwrap();
        assert_eq!(sandbox::NamedProbe::open_in(&dir, &tag), (true, true), "{vl}: el control no los encuentra en {dir}");
        let low = sandbox::as_low_integrity(|| sandbox::NamedProbe::open_in(&dir, &tag)).expect("suplantacion de integridad baja");
        assert_eq!(low, (false, false), "{vl}: un proceso de integridad baja abre los objetos con nombre del hijo");
        for (j, (al, ac)) in profiles.iter().enumerate() {
            let attacker = launch(ac());
            attacker.chan.send(format!("nombres {tag}").as_bytes()).unwrap();
            let r = String::from_utf8(attacker.chan.recv().unwrap()).unwrap();
            let _ = attacker.chan.send(b"fin");
            println!("{vl} -> {al}{}: {r}", if i == j { " (mismo perfil)" } else { "" });
            assert_eq!(r, "evento=no seccion=no", "{al} abre los objetos con nombre de {vl}");
        }
        let _ = victim.chan.send(b"fin");
    }
}

/// Lo que un hijo crea sin descriptor no nombra al usuario: solo SYSTEM, el SID de logon y su SID
/// de paquete (`los_objetos_con_nombre_no_los_abre_otro_proceso` comprueba que, aun asi, el
/// propio hijo lo vuelve a abrir por su nombre). Antes el directorio tambien hacia heredar una
/// entrada para el usuario, que dejaba entrar a un proceso suyo de otra sesion de logon.
#[test]
fn lo_que_crea_un_hijo_no_nombra_al_usuario() {
    let profiles: [Profile; 5] = [
        ("renderer", SandboxConfig::default),
        ("medios estricto", || sandbox::media_config(MediaProfile::Strict)),
        ("medios con extensiones", || sandbox::media_config(MediaProfile::Extensions)),
        ("gpu", sandbox::gpu_config),
        ("gpu de incognito", sandbox::gpu_incognito_config),
    ];
    for (i, (label, cfg)) in profiles.iter().enumerate() {
        let c = launch(cfg());
        c.chan.send(format!("usuario {}-u{i}", std::process::id()).as_bytes()).unwrap();
        let r = String::from_utf8(c.chan.recv().unwrap()).unwrap();
        assert_eq!(r, "Ok(false)", "{label}: lo que crea el hijo nombra al usuario");
        // Y hereda la entrada de `OWNER RIGHTS` sin derechos: su dueno (el usuario) no recibe los
        // implicitos.
        c.chan.send(format!("dueno {}-d{i}", std::process::id()).as_bytes()).unwrap();
        let r = String::from_utf8(c.chan.recv().unwrap()).unwrap();
        let _ = c.chan.send(b"fin");
        assert_eq!(r, "Ok(Some(0))", "{label}: lo que crea el hijo deja al dueno sus derechos");
    }
}

/// Otro proceso del usuario de integridad baja (sin AppContainer: un navegador ajeno en modo
/// protegido, un visor con sandbox flojo) no abre los hijos para nada que importe, aunque la
/// DACL deje pasar al usuario: el proceso y su hilo inicial llevan la etiqueta media con
/// `NO_READ_UP | NO_WRITE_UP | NO_EXECUTE_UP`. Sin ella heredarian la baja del token del hijo.
#[test]
fn un_proceso_de_integridad_baja_no_abre_los_hijos() {
    const HARMLESS: [&str; 2] = ["consultar_poco", "esperar_y_leer_permisos"];
    for (label, cfg) in [
        ("renderer", SandboxConfig::default()),
        ("medios estricto", sandbox::media_config(MediaProfile::Strict)),
        ("medios con extensiones", sandbox::media_config(MediaProfile::Extensions)),
        ("gpu", sandbox::gpu_config()),
        ("gpu de incognito", sandbox::gpu_incognito_config()),
    ] {
        let victim = launch(cfg);
        for (what, id, thread) in [("proceso", victim.pid, false), ("hilo inicial", victim.main_tid, true)] {
            let r = sandbox::open_probe_low_integrity(id, thread).expect("suplantacion de integridad baja");
            println!("{label} {what}: {r:?}");
            let opened: Vec<_> = r.iter().filter(|(n, ok)| *ok && !HARMLESS.contains(n)).map(|(n, _)| *n).collect();
            assert!(opened.is_empty(), "{label}: un proceso de integridad baja abre su {what} con {opened:?}");
        }
        // Y la prueba no es vacia: el mismo proceso, sin bajar su integridad, si lo abre.
        assert!(sandbox::open_probe(victim.pid, false).iter().any(|(n, ok)| *n == "todo" && *ok), "{label}");
        let _ = victim.chan.send(b"fin");
    }
}

/// Ni los permisos: un proceso del usuario de integridad baja no consigue leer la DACL, cambiarla
/// ni cambiar el dueno de un hijo, ni recien nacido (antes de `lock_child`, en un punto fijo, sin
/// carreras) ni despues. Al nacer, y sobre un hilo que cree luego, ningun derecho. El dueno de los objetos es el usuario y Windows le da `READ_CONTROL` y
/// `WRITE_DAC` aunque la DACL no lo nombre; lo que conseguia en ese hueco le seguia valiendo.
#[test]
fn integridad_baja_no_toca_los_permisos_de_un_hijo() {
    const PERMISSIONS: [&str; 3] = ["leer_permisos", "cambiar_permisos", "cambiar_dueno"];
    // `all`: todos los derechos que se prueban; si no, los de permisos (ya cerrado el hijo, la
    // etiqueta deja esperarlo y consultar lo poco).
    let refused = |when: String, id: u32, thread: bool, all: bool| {
        let r = sandbox::open_probe_low_integrity(id, thread).expect("suplantacion de integridad baja");
        let asked: Vec<_> = r.into_iter().filter(|(n, _)| all || PERMISSIONS.contains(n)).collect();
        assert_eq!(asked.len(), if all { 15 } else { PERMISSIONS.len() });
        asked.into_iter().filter(|(_, ok)| *ok).map(|(n, _)| format!("{when}: {n}")).collect::<Vec<_>>()
    };
    let profiles: [Profile; 5] = [
        ("renderer", SandboxConfig::default),
        ("medios estricto", || sandbox::media_config(MediaProfile::Strict)),
        ("medios con extensiones", || sandbox::media_config(MediaProfile::Extensions)),
        ("gpu", sandbox::gpu_config),
        ("gpu de incognito", sandbox::gpu_incognito_config),
    ];
    let mut opened = Vec::new();
    for (label, cfg) in profiles {
        let mut born = None;
        let victim = launch_probed(cfg(), &mut |pid, tid| {
            born = Some(pid);
            opened.extend(refused(format!("{label}, proceso al nacer"), pid, false, true));
            opened.extend(refused(format!("{label}, hilo inicial al nacer"), tid, true, true));
        });
        assert_eq!(born, Some(victim.pid), "{label}: no se miro al hijo antes de cerrarlo");
        opened.extend(refused(format!("{label}, proceso"), victim.pid, false, false));
        opened.extend(refused(format!("{label}, hilo inicial"), victim.main_tid, true, false));
        // Los hilos que crea el hijo salen con la DACL por defecto de su token.
        opened.extend(refused(format!("{label}, hilo creado por el hijo"), victim.tid, true, true));
        // Y la prueba no es vacia: sin bajar la integridad si se abren.
        assert!(sandbox::open_probe(victim.pid, false).iter().any(|(n, ok)| *n == "todo" && *ok), "{label}");
        let _ = victim.chan.send(b"fin");
    }
    assert!(opened.is_empty(), "un proceso de integridad baja consigue: {opened:#?}");
}
