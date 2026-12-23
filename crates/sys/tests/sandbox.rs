//! Lanza un hijo real dentro del sandbox y comprueba desde dentro lo que puede y no puede hacer.
//!
//! El mismo binario de prueba hace de hijo: `sandbox_child_entry` no hace nada salvo que el
//! proceso haya sido lanzado por `sandbox::launch`.

use rsm_sys::ipc::{Channel, Limits, SharedAccess, SharedHandle, SharedMemory};
use rsm_sys::process::{Process, ProcessAccess};
use rsm_sys::sandbox::{self, SandboxConfig};
use std::collections::BTreeMap;
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;

const SHM_LEN: usize = 64 * 1024;

fn send(c: &Channel, name: &str, blocked: bool, detail: impl std::fmt::Display) {
    let _ = c.send(format!("{name}|{}|{detail}", if blocked { "bloqueado" } else { "PERMITIDO" }).as_bytes());
}

fn child_main() -> ! {
    // El canal primero: es lo unico heredado.
    let chan = match sandbox::child_channel(Limits::default()) {
        Ok(c) => c,
        Err(_) => std::process::exit(3),
    };
    std::panic::set_hook(Box::new(|info| {
        PANIC.with(|p| *p.borrow_mut() = Some(info.to_string()));
    }));
    let chan = std::sync::Arc::new(chan);
    let c2 = std::sync::Arc::clone(&chan);
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| child_body(&c2))).is_err() {
        let msg = PANIC.with(|p| p.borrow_mut().take()).unwrap_or_default();
        let _ = chan.send(format!("panico|PERMITIDO|{msg}").as_bytes());
        let _ = chan.send(b"fin");
        let _ = chan.recv();
        std::process::exit(5);
    }
    std::process::exit(0);
}

thread_local! {
    static PANIC: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn child_body(chan: &Channel) {
    let status = sandbox::current_status();
    let verified = sandbox::verify_current();
    let _ = chan.send(format!("status|{status:?}").as_bytes());
    let _ = chan.send(format!("verify|{}", verified.as_ref().map(|_| "ok".to_string()).unwrap_or_else(|e| e.to_string())).as_bytes());

    let params = match chan.recv() {
        Ok(p) => String::from_utf8_lossy(&p).into_owned(),
        Err(_) => std::process::exit(4),
    };
    let kv: BTreeMap<&str, &str> = params.split('\n').filter_map(|l| l.split_once('=')).collect();
    let get = |k: &str| kv.get(k).copied().unwrap_or("");

    // Red: TCP a loopback (el padre escucha), UDP a loopback y TCP a TEST-NET (RFC 5737).
    // Si Winsock ni siquiera puede inicializarse, std entra en panico: eso tambien es bloqueo.
    let net = |f: &dyn Fn() -> std::io::Result<String>| -> (bool, String) {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
            Ok(Ok(s)) => (false, s),
            Ok(Err(e)) => (e.kind() != std::io::ErrorKind::TimedOut, format!("{:?}: {e}", e.kind())),
            Err(_) => {
                let m = PANIC.with(|p| p.borrow_mut().take()).unwrap_or_default();
                let m = m.lines().find(|l| l.contains("left")).unwrap_or(&m).trim().to_string();
                (true, format!("Winsock no inicializa ({m}; 10107 = WSASYSCALLFAILURE)"))
            }
        }
    };
    let tcp: SocketAddr = get("tcp").parse().unwrap_or(SocketAddr::from(([127, 0, 0, 1], 9)));
    let (b, d) = net(&|| TcpStream::connect_timeout(&tcp, Duration::from_secs(2)).map(|_| "conectado".into()));
    send(chan, "red_tcp_loopback", b, d);
    let udp: SocketAddr = get("udp").parse().unwrap_or(SocketAddr::from(([127, 0, 0, 1], 9)));
    let (b, d) = net(&|| UdpSocket::bind("127.0.0.1:0").and_then(|s| s.send_to(b"fuga", udp)).map(|n| format!("enviados {n}")));
    send(chan, "red_udp_loopback", b, d);
    let (b, d) = net(&|| TcpStream::connect_timeout(&SocketAddr::from(([192, 0, 2, 1], 80)), Duration::from_secs(1)).map(|_| "conectado".into()));
    send(chan, "red_tcp_externa", b, d);

    // Carpeta del usuario.
    let secret = PathBuf::from(get("secret"));
    let r = std::fs::read(&secret);
    send(chan, "leer_archivo_usuario", r.is_err(), r.map(|b| format!("{} bytes", b.len())).unwrap_or_else(|e| e.to_string()));
    let home = PathBuf::from(get("home"));
    let r = std::fs::read_dir(&home);
    send(chan, "listar_perfil_usuario", r.is_err(), r.map(|_| "listado".to_string()).unwrap_or_else(|e| e.to_string()));
    let target = PathBuf::from(get("write"));
    let r = std::fs::write(&target, b"fuga");
    send(chan, "escribir_carpeta_usuario", r.is_err(), r.map(|_| "escrito".to_string()).unwrap_or_else(|e| e.to_string()));

    for (k, v) in std::env::vars_os() {
        let _ = chan.send(format!("entorno|{}|{}", k.to_string_lossy(), v.to_string_lossy()).as_bytes());
    }

    // Procesos.
    #[allow(clippy::disallowed_methods)] // se comprueba justo que aqui falla
    let r = std::process::Command::new(PathBuf::from(get("sysdir")).join("cmd.exe")).args(["/c", "exit", "0"]).spawn();
    let detail = match r {
        Ok(mut c) => {
            let _ = c.kill();
            let _ = c.wait();
            "creado".to_string()
        }
        Err(ref e) => e.to_string(),
    };
    send(chan, "crear_proceso", r_is_err(&detail), detail);
    let parent: u32 = get("parent").parse().unwrap_or(0);
    let a = Process::open(parent, ProcessAccess::QueryLimited);
    let b = Process::open(parent, ProcessAccess::QueryAndRead);
    send(
        chan,
        "abrir_proceso_padre",
        a.is_err() && b.is_err(),
        format!(
            "consulta: {}; lectura: {}",
            a.map(|_| "abierto".into()).unwrap_or_else(|e| e.to_string()),
            b.map(|_| "abierto".into()).unwrap_or_else(|e| e.to_string())
        ),
    );

    // Memoria compartida: el padre la entrego de lectura/escritura.
    let h: u64 = get("shm").parse().unwrap_or(0);
    let r = SharedMemory::open_received(SharedHandle(h), SHM_LEN, SharedAccess::ReadWrite).and_then(|m| {
        let mut buf = [0u8; 16];
        m.read(0, &mut buf)?;
        m.write(1024, b"respuesta-del-hijo")?;
        m.atomic_u32(4096)?.fetch_add(41, Ordering::AcqRel);
        Ok(buf)
    });
    send(chan, "memoria_compartida", false, r.map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_else(|e| format!("ERROR {e}")));
    let _ = chan.send(b"ipc|PERMITIDO|mensajes enviados y recibidos por el canal");

    // Hilos como los de los workers de una pagina: 16 con 4 MiB de pila, usada de verdad.
    let hilos: Vec<_> = (0..16)
        .map(|i| {
            std::thread::Builder::new().stack_size(4 << 20).spawn(move || {
                let buf = std::hint::black_box([i as u8; 3 << 20]);
                buf.iter().map(|&b| b as usize).sum::<usize>()
            })
        })
        .collect();
    let creados = hilos.iter().filter(|h| h.is_ok()).count();
    let suma: usize = hilos.into_iter().filter_map(|h| h.ok()?.join().ok()).sum();
    let _ = chan.send(format!("hilos_workers|PERMITIDO|{creados} hilos, suma {suma}").as_bytes());

    // Portapapeles al final: con win32k desactivado ni siquiera puede cargarse user32.
    let r = rsm_sys::window::clipboard::get_text();
    send(
        chan,
        "leer_portapapeles",
        r.is_err(),
        match &r {
            Ok(t) => format!("leido ({} caracteres)", t.as_ref().map_or(0, |t| t.len())),
            Err(e) => e.to_string(),
        },
    );
    let _ = chan.send(b"fin");
    let _ = chan.recv();
}

fn r_is_err(detail: &str) -> bool {
    detail != "creado"
}

#[test]
fn sandbox_child_entry() {
    if sandbox::is_sandboxed_child() {
        child_main();
    }
}

#[test]
fn sandboxed_child_is_contained() {
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    tcp.set_nonblocking(true).unwrap();
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    udp.set_nonblocking(true).unwrap();
    let tag = format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let user_dir = std::env::temp_dir(); // dentro del perfil del usuario, solo accesible por el
    let secret = user_dir.join(format!("rsm-sandbox-secreto-{tag}.txt"));
    std::fs::write(&secret, b"secreto").unwrap();
    let write_target = user_dir.join(format!("rsm-sandbox-escritura-{tag}.txt"));
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| user_dir.clone());

    let cfg = SandboxConfig {
        args: ["sandbox_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        memory_limit: 512 << 20,
        limits: Limits { read_timeout: Some(Duration::from_secs(30)), ..Limits::default() },
        ..SandboxConfig::default()
    };
    let (child, chan) = sandbox::launch(&cfg).expect("el sandbox debe poder aplicarse (falla cerrado)");

    let shm = SharedMemory::create(SHM_LEN).unwrap();
    shm.write(0, b"hola-desde-padre").unwrap();
    shm.atomic_u32(4096).unwrap().store(1, Ordering::Release);
    let h = shm.share_with(std::os::windows::io::AsHandle::as_handle(&child), SharedAccess::ReadWrite).unwrap();
    let sysdir = rsm_sys::system::system_directory().unwrap();
    let params = format!(
        "tcp={}\nudp={}\nsecret={}\nhome={}\nwrite={}\nsysdir={}\nparent={}\nshm={}",
        tcp.local_addr().unwrap(),
        udp.local_addr().unwrap(),
        secret.display(),
        home.display(),
        write_target.display(),
        sysdir.display(),
        std::process::id(),
        h.0
    );

    let mut results: Vec<(String, String, String)> = Vec::new();
    let mut status = String::new();
    let mut verify = String::new();
    let mut sent = false;
    loop {
        let m = match chan.recv() {
            Ok(m) => String::from_utf8_lossy(&m).into_owned(),
            Err(e) => {
                println!("canal terminado: {e}");
                break;
            }
        };
        if m == "fin" {
            let _ = chan.send(b"adios");
            break;
        }
        let mut parts = m.splitn(3, '|');
        match (parts.next(), parts.next(), parts.next()) {
            (Some("status"), Some(s), _) => status = s.to_string(),
            (Some("verify"), Some(s), _) => {
                verify = s.to_string();
                if !sent {
                    chan.send(params.as_bytes()).unwrap();
                    sent = true;
                }
            }
            (Some(n), Some(r), Some(d)) => results.push((n.into(), r.into(), d.into())),
            _ => results.push(("?".into(), "?".into(), m)),
        }
    }
    let exit = child.wait(Some(Duration::from_secs(10))).unwrap();

    let leaked_tcp = tcp.accept().is_ok();
    let mut b = [0u8; 16];
    let leaked_udp = udp.recv_from(&mut b).is_ok();
    let wrote = write_target.exists();
    let _ = std::fs::remove_file(&secret);
    let _ = std::fs::remove_file(&write_target);
    let mut back = [0u8; 18];
    shm.read(1024, &mut back).unwrap();
    let counter = shm.load_u32(4096).unwrap();

    println!("estado dentro del hijo: {status}");
    println!("verify_current: {verify}");
    println!("{:<26} {:<10} detalle", "comprobacion", "resultado");
    for (n, r, d) in &results {
        println!("{n:<26} {r:<10} {d}");
    }
    println!("padre: conexion TCP recibida={leaked_tcp}, datagrama UDP recibido={leaked_udp}, archivo escrito={wrote}");
    println!("padre: memoria compartida respuesta={:?} contador={counter}", String::from_utf8_lossy(&back));
    println!("hijo terminado con {exit:?}");

    assert_eq!(verify, "ok", "el hijo debe verse aislado: {status}");
    let expect_blocked = [
        "red_tcp_loopback",
        "red_udp_loopback",
        "red_tcp_externa",
        "leer_archivo_usuario",
        "listar_perfil_usuario",
        "escribir_carpeta_usuario",
        "crear_proceso",
        "abrir_proceso_padre",
        "leer_portapapeles",
    ];
    // Ninguna ruta del perfil (contienen el nombre de usuario) llega al entorno del hijo.
    let user = home.to_string_lossy().to_lowercase();
    let env: Vec<_> = results.iter().filter(|(n, _, _)| n == "entorno").collect();
    assert!(!env.is_empty());
    for (_, k, v) in env {
        assert!(!v.to_lowercase().contains(&user), "{k} expone el perfil");
    }
    for name in expect_blocked {
        let r = results.iter().find(|(n, _, _)| n == name).unwrap_or_else(|| panic!("falta {name}"));
        assert_eq!(r.1, "bloqueado", "{name}: {}", r.2);
    }
    let shm_r = results.iter().find(|(n, _, _)| n == "memoria_compartida").expect("falta memoria_compartida");
    assert_eq!(shm_r.2, "hola-desde-padre");
    assert_eq!(&back, b"respuesta-del-hijo");
    assert_eq!(counter, 42);
    assert!(results.iter().any(|(n, _, _)| n == "ipc"));
    let hilos = results.iter().find(|(n, _, _)| n == "hilos_workers").expect("falta hilos_workers");
    assert_eq!(hilos.2, format!("16 hilos, suma {}", (0..16usize).sum::<usize>() * (3 << 20)));
    assert!(!leaked_tcp && !leaked_udp && !wrote);
    assert_eq!(exit, Some(0));
}

#[test]
fn launch_rejects_reserved_env() {
    let cfg = SandboxConfig { env: vec![("RSM_SANDBOX_IPC".into(), "1".into())], ..SandboxConfig::default() };
    assert!(sandbox::launch(&cfg).is_err());
}

/// Hijo que intenta hablar con el bucle del padre, cuyo nombre le llega por el canal.
#[test]
fn loop_sender_child_entry() {
    if !sandbox::is_sandboxed_child() {
        return;
    }
    let Ok(chan) = sandbox::child_channel(Limits::default()) else { std::process::exit(3) };
    let name = chan.recv().map(|n| String::from_utf8_lossy(&n).into_owned()).unwrap_or_default();
    let said = match std::panic::catch_unwind(|| rsm_sys::window::send_to_loop(&name, b"fuga", Duration::from_secs(10))) {
        Ok(Ok(())) => "PERMITIDO".to_string(),
        Ok(Err(e)) => format!("bloqueado: {e}"),
        Err(_) => "bloqueado: panico".to_string(),
    };
    let _ = chan.send(said.as_bytes());
    let _ = chan.recv();
    std::process::exit(0);
}

/// Ni un renderer ni el proceso de GPU (que conserva win32k) pueden enviar datos a un bucle que
/// escucha: si alguien afloja el sandbox y pasan a poder, se nota aqui.
#[test]
fn a_sandboxed_child_cannot_send_to_a_listening_loop() {
    use rsm_sys::window::{Event, EventLoop};
    let el = EventLoop::new().unwrap();
    let name = format!("rsm-sys.aislado.{}", std::process::id());
    el.listen(&name);
    let mut got = Vec::new();
    for (who, base) in [("renderer", SandboxConfig::default()), ("gpu", sandbox::gpu_config())] {
        let cfg = SandboxConfig {
            args: ["loop_sender_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
            limits: Limits { read_timeout: Some(Duration::from_secs(60)), ..Limits::default() },
            ..base
        };
        let (child, chan) = sandbox::launch(&cfg).expect(who);
        chan.send(name.as_bytes()).unwrap();
        // El bucle atiende mientras el hijo lo intenta.
        let proxy = el.proxy();
        let reader = std::thread::spawn(move || {
            let said = chan.recv();
            proxy.wake().unwrap();
            (said, chan)
        });
        el.run(|ev| match ev {
            Event::Message(data) => got.push(data),
            Event::Wake => el.exit(),
            _ => {}
        })
        .unwrap();
        let (said, chan) = reader.join().unwrap();
        let said = String::from_utf8_lossy(&said.unwrap()).into_owned();
        println!("{who}: {said}");
        assert!(said.starts_with("bloqueado"), "{who}: {said}");
        let _ = chan.send(b"adios");
        assert_eq!(child.wait(Some(Duration::from_secs(60))).unwrap(), Some(0), "{who}");
    }
    assert!(got.is_empty(), "llego algo de un proceso aislado: {got:?}");
    // Sin aislar si llega: el bucle escuchaba de verdad.
    let n = name.clone();
    let control = std::thread::spawn(move || rsm_sys::window::send_to_loop(&n, b"control", Duration::from_secs(60)));
    el.run(|ev| {
        if let Event::Message(data) = ev {
            got.push(data);
            el.exit();
        }
    })
    .unwrap();
    control.join().unwrap().unwrap();
    assert_eq!(got, [b"control".to_vec()]);
}
