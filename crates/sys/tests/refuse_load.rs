//! `refuse_library_load`: este ejecutable de prueba hace de «controlador» (importa las cuatro
//! `LoadLibrary*`), y donde hay un controlador de NVIDIA se comprueba en un proceso aislado como
//! el de GPU que el sistema ya no rechaza ninguna carga al crear el dispositivo.

use rsm_sys::gpu::{self, Device, Driver};
use rsm_sys::ipc::{Channel, Limits};
use rsm_sys::sandbox::{self, SandboxConfig};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
/// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
fn omitida(motivo: impl std::fmt::Display) {
    let prueba = std::thread::current().name().unwrap_or("?").to_string();
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn LoadLibraryExA(name: *const u8, file: *mut c_void, flags: u32) -> *mut c_void;
    fn LoadLibraryA(name: *const u8) -> *mut c_void;
    safe fn SetLastError(code: u32);
    safe fn GetLastError() -> u32;
    safe fn SetErrorMode(mode: u32) -> u32;
}

const NOT_FOUND: u32 = 126;
const UNTOUCHED: u32 = 4242;

fn wide(s: &Path) -> Vec<u16> {
    s.as_os_str().encode_wide().chain([0]).collect()
}

/// Carga `path` con cada una de las cuatro funciones: si entro y el ultimo error que quedo.
fn loads(path: Option<&Path>) -> [(bool, u32); 4] {
    let w = path.map(wide);
    let a: Option<Vec<u8>> = path.map(|p| p.to_str().expect("ruta ASCII").bytes().chain([0]).collect());
    let w = w.as_ref().map_or(std::ptr::null(), |w| w.as_ptr());
    let a = a.as_ref().map_or(std::ptr::null(), |a| a.as_ptr());
    let one = |f: &dyn Fn() -> *mut c_void| {
        SetLastError(UNTOUCHED);
        let m = f();
        let error = GetLastError();
        (!m.is_null(), error)
    };
    // SAFETY: cadenas nulas o terminadas en cero que viven durante las llamadas; las bibliotecas
    // del sistema que entran se quedan cargadas.
    unsafe {
        [
            one(&|| LoadLibraryExW(w, std::ptr::null_mut(), 0)),
            one(&|| LoadLibraryW(w)),
            one(&|| LoadLibraryExA(a, std::ptr::null_mut(), 0)),
            one(&|| LoadLibraryA(a)),
        ]
    }
}

/// La ruta completa negada se contesta con «no encontrado»; todo lo demas, con exito o sin el,
/// queda igual que antes de poner la regla, ultimo error incluido.
#[test]
fn only_the_exact_path_is_refused_and_the_rest_passes_through() {
    SetErrorMode(sandbox::QUIET_ERROR_MODE);
    let system = rsm_sys::system::system_directory().unwrap();
    let dir = std::env::temp_dir().join(format!("rsm-sys-carga-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let not_an_image = dir.join("no-es-imagen.dll");
    std::fs::write(&not_an_image, b"texto").unwrap();
    let refused = system.join("fontsub.dll");
    let shouted = PathBuf::from(refused.to_str().unwrap().to_uppercase());
    let others: Vec<Option<PathBuf>> = vec![
        Some("fontsub.dll".into()),
        Some(system.join("msimg32.dll")),
        Some(system.join("fontsub.dllx")),
        Some(system.join("fontsub.dl")),
        Some(PathBuf::from(refused.to_str().unwrap().replace('\\', "/"))),
        Some(dir.join("fontsub.dll")),
        Some(not_an_image),
        None,
    ];
    // Una vuelta antes, para que lo que entra ya este cargado en las dos que se comparan.
    let run = || others.iter().map(|p| loads(p.as_deref())).collect::<Vec<_>>();
    let _ = (run(), loads(Some(&refused)));
    let before = run();
    assert_eq!(loads(Some(&refused)).map(|r| r.0), [true; 4]);
    assert!(before.iter().flatten().any(|r| !r.0 && r.1 != NOT_FOUND), "hace falta un fallo distinto del propio: {before:?}");

    let exe = std::env::current_exe().unwrap();
    gpu::refuse_library_load(exe.file_name().unwrap().to_str().unwrap(), "FontSub.dll").unwrap();

    for path in [&refused, &shouted] {
        assert_eq!(loads(Some(path)), [(false, NOT_FOUND); 4], "{}", path.display());
    }
    assert_eq!(run(), before);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------
// Con un controlador de NVIDIA, en un proceso aislado como el de GPU
// ---------------------------------------------------------------------------------------

const HOOK: &str = "nvspcap64.dll";

fn child_main() -> ! {
    let chan = sandbox::child_channel(Limits { read_timeout: Some(Duration::from_secs(600)), ..Limits::default() }).expect("canal");
    let order = String::from_utf8_lossy(&chan.recv().unwrap_or_default()).into_owned();
    let reply = if order == "control" {
        let path = rsm_sys::system::system_directory().unwrap().join(HOOK);
        // SAFETY: cadena terminada en cero.
        let m = unsafe { LoadLibraryExW(wide(&path).as_ptr(), std::ptr::null_mut(), 0) };
        format!("{}", u8::from(!m.is_null()))
    } else {
        // Como el proceso de GPU: la regla antes de crear el dispositivo.
        match gpu::refuse_library_load("nvwgf2umx.dll", HOOK).map_err(|e| e.to_string()).and_then(|()| {
            let d = Device::create(Driver::Hardware, true).map_err(|e| e.to_string())?;
            Ok(d.adapter().map_err(|e| e.to_string())?.vendor_id)
        }) {
            Ok(vendor) => format!("{vendor}"),
            Err(e) => format!("error: {e}"),
        }
    };
    let _ = chan.send(reply.as_bytes());
    let _ = chan.recv();
    std::process::exit(0);
}

#[test]
fn rejected_load_child() {
    if sandbox::is_sandboxed_child() {
        child_main();
    }
}

/// Lanza el hijo, le da la orden y devuelve su respuesta y su identificador, ya terminado.
fn child(order: &str) -> (String, u32) {
    let cfg = SandboxConfig {
        args: ["rejected_load_child", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        memory_limit: 2 << 30,
        limits: Limits { read_timeout: Some(Duration::from_secs(600)), ..Limits::default() },
        ..sandbox::gpu_config()
    };
    let (process, chan): (_, Channel) = sandbox::launch(&cfg).expect("lanzar el proceso aislado");
    chan.send(order.as_bytes()).unwrap();
    let reply = String::from_utf8_lossy(&chan.recv().expect("respuesta del hijo")).into_owned();
    let pid = process.pid();
    let _ = chan.send(b"adios");
    (reply, pid)
}

/// Cargas que Code Integrity le ha rechazado a `pid` en el ultimo cuarto de hora.
#[allow(clippy::disallowed_methods)] // herramienta del sistema para leer el registro; aqui no hay renderers
fn rejections(pid: u32) -> Result<usize, String> {
    let tool = rsm_sys::system::system_directory().unwrap().join("wevtutil.exe");
    let query = format!("/q:*[System[(EventID=3033) and Execution[@ProcessID={pid}] and TimeCreated[timediff(@SystemTime) <= 900000]]]");
    let out = Command::new(tool).args(["qe", "Microsoft-Windows-CodeIntegrity/Operational", &query, "/c:50", "/f:xml"]).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).matches("<EventID>3033</EventID>").count())
}

/// Espera a que el registro tenga el rechazo de `pid` (lo escribe otro servicio, mas tarde).
fn logged(pid: u32) -> Result<bool, String> {
    let start = Instant::now();
    loop {
        if rejections(pid)? > 0 {
            return Ok(true);
        }
        // Tope para no colgarse donde el registro no anota nada; no decide ningun resultado verde.
        if start.elapsed() > Duration::from_secs(300) {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Sin la regla el sistema rechaza el gancho (control: el registro lo anota); con ella, crear el
/// dispositivo no deja ningun rechazo. Un segundo control despues hace de barrera: cuando su
/// rechazo ya esta anotado, los anteriores tambien lo estarian.
#[test]
fn creating_the_device_leaves_no_rejected_load() {
    let system = rsm_sys::system::system_directory().unwrap();
    if !system.join(HOOK).is_file() {
        omitida(format_args!("no hay {HOOK} (sin controlador de NVIDIA)"));
        return;
    }
    let (loaded, control) = child("control");
    if loaded != "0" {
        omitida(format_args!("el sistema no rechaza {HOOK} en un proceso aislado"));
        return;
    }
    match logged(control) {
        Ok(true) => {}
        Ok(false) => {
            omitida("el rechazo no aparece en el registro de Code Integrity");
            return;
        }
        Err(e) => {
            omitida(format_args!("no se puede leer el registro de Code Integrity ({e})"));
            return;
        }
    }
    let (vendor, ruled) = child("regla");
    if vendor != "4318" {
        omitida(format_args!("el adaptador no es de NVIDIA o no hay dispositivo ({vendor})"));
        return;
    }
    let (loaded, barrier) = child("control");
    assert_eq!(loaded, "0");
    assert_eq!(logged(barrier), Ok(true));
    assert_eq!(rejections(ruled), Ok(0), "el proceso con la regla tuvo cargas rechazadas");
}
