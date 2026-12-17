//! El navegador entero con el proceso de GPU real, en su sandbox, y con cada forma de fallar:
//! colgado, hostil, que se cae, que pierde el dispositivo, que intenta escribir en los pixeles
//! de las ventanas o nombrar superficies ajenas, sin GPU y con el controlador en la lista de
//! bloqueo. En todos los casos la ventana sigue pintada (por GDI si hace falta), la aplicacion
//! termina su guion a tiempo y el aislamiento no se relaja.
//!
//! La aplicacion corre en el hilo de cada prueba con su propio binario como renderer, proceso de
//! medios y proceso de GPU; las ventanas se muestran sin activarse. Las pruebas que necesitan una
//! GPU de hardware se omiten (y lo dicen) si no la hay.

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use std::path::PathBuf;
use std::sync::Mutex;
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

/// Una aplicacion cada vez: cada una lanza sus procesos y su ventana.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn args(entry: &str) -> Vec<std::ffi::OsString> {
    [entry, "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect()
}

fn hardware() -> Option<(u32, String)> {
    let d = rsm_sys::gpu::Device::create(rsm_sys::gpu::Driver::Hardware, false).ok()?;
    let a = d.adapter().ok().filter(|a| !a.software)?;
    Some((a.vendor_id, a.description))
}

struct Outcome {
    dir: PathBuf,
    code: i32,
    elapsed: Duration,
}

impl Outcome {
    /// Bloques de la orden `gpu`, en orden.
    fn reports(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("gpu.txt")).unwrap_or_default().split("estado ").filter(|s| !s.is_empty()).map(|s| format!("estado {s}")).collect()
    }

    /// La captura muestra una ventana pintada: ni negra, ni blanca, ni de un solo color.
    fn painted(&self, name: &str) -> bool {
        let Ok(data) = std::fs::read(self.dir.join(name)) else { return false };
        let limits = rsm_image::Limits { max_pixels: 1 << 26, max_bytes: 1 << 28, max_dimension: 1 << 14 };
        let Ok(img) = rsm_image::decode(&data, &limits) else { return false };
        let mut colors = std::collections::HashSet::new();
        for px in img.rgba.as_chunks::<4>().0.iter().step_by(97) {
            colors.insert([px[0] >> 3, px[1] >> 3, px[2] >> 3]);
        }
        img.width > 100 && colors.len() >= 3
    }
}

fn run_app(tag: &str, script: &str, gpu_test: Option<&str>, block: Option<u32>, incognito_too: bool) -> Outcome {
    let dir = std::env::temp_dir().join(format!("rsmium-gpu-{}-{tag}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::remove_file(dir.join("gpu.txt"));
    let mut full = String::from(script);
    if incognito_too {
        full = full.replace("#incognito", "tecla ctrl+shift+n");
    }
    std::fs::write(dir.join("guion.txt"), full).unwrap();
    let opts = Options {
        profile_dir: Some(dir.join("perfil")),
        custom_profile: true,
        test_script: Some(dir.join("guion.txt")),
        window_size: Some((900, 600)),
        child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
        gpu_test: gpu_test.map(Into::into),
        gpu_block_vendor: block,
        urls: vec!["rsm://ajustes/".into()],
        ..Options::default()
    };
    let _g = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let t = Instant::now();
    let code = rsmium::app::run(opts, Instant::now());
    Outcome { dir, code, elapsed: t.elapsed() }
}

impl Drop for Outcome {
    fn drop(&mut self) {
        // Si la prueba fallo se conserva todo para mirarlo.
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// Suma de las esperas del guion: lo que tarda si nada se cuelga.
fn script_time(script: &str) -> Duration {
    Duration::from_millis(script.lines().filter_map(|l| l.trim().strip_prefix("esperar ")).filter_map(|v| v.trim().parse::<u64>().ok()).sum())
}

/// La aplicacion no puede tardar mucho mas que sus esperas: el hilo de la interfaz nunca se
/// queda esperando al proceso de GPU.
fn assert_not_hung(o: &Outcome, script: &str) {
    assert_eq!(o.code, 0, "la aplicacion debe terminar bien");
    let gpu_waits = script.lines().filter(|l| l.trim() == "esperar_gpu").count() as u32;
    let budget = script_time(script) + Duration::from_secs(20) + Duration::from_secs(40) * gpu_waits;
    assert!(o.elapsed < budget, "la interfaz se bloqueo: {:?} con {:?} de esperas", o.elapsed, script_time(script));
}

/// Capturas frecuentes mientras el proceso de GPU falla: ninguna sale sin pintar. Al final se
/// espera a que la GPU quede en uso o desactivada (lanzar un binario recien compilado puede
/// tardar: el antivirus lo examina la primera vez).
const FAILING: &str = "esperar 1500
gpu gpu.txt
capturar a.png
esperar 1500
capturar b.png
esperar 1500
capturar c.png
esperar 1500
capturar d.png
esperar 3000
capturar e.png
esperar 3000
capturar f.png
esperar 3000
capturar g.png
esperar_gpu
gpu gpu.txt
capturar h.png
salir
";

/// Mayor tiempo que la interfaz estuvo sin atender eventos entre dos ordenes `gpu`, sin contar
/// el arranque (antes de la primera).
fn max_block(o: &Outcome) -> u64 {
    o.reports().iter().skip(1).filter_map(|r| r.lines().find_map(|l| l.strip_prefix("bloqueo_max ")?.parse::<u64>().ok())).max().unwrap_or(0)
}

/// Un instante: lo que puede tardar una presentacion que no llega (300 ms) mas un repintado por
/// GDI, con margen para un equipo cargado.
const MAX_BLOCK_MS: u64 = 1500;

fn assert_always_painted(o: &Outcome) {
    for n in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        assert!(o.painted(&format!("{n}.png")), "captura {n} sin pintar en {}", o.dir.display());
    }
}

#[test]
fn presents_by_gpu_and_falls_back_on_crash() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let Some((_, name)) = hardware() else {
        println!("OMITIDA: sin GPU de hardware");
        return;
    };
    let script = "esperar_gpu
gpu gpu.txt
capturar gpu.png
gpu_matar
esperar 200
capturar tras-caida.png
gpu gpu.txt
esperar 1000
esperar_gpu
gpu gpu.txt
capturar relanzado.png
#incognito
esperar 1000
esperar_gpu
gpu gpu.txt
salir
";
    let o = run_app("normal", script, None, None, true);
    assert_not_hung(&o, script);
    let r = o.reports();
    println!("{r:#?}");
    assert_eq!(r.len(), 4);
    assert!(r[0].contains("Running") && r[0].contains(&name), "{}", r[0]);
    assert!(r[0].contains("ventana 0 normal gpu"), "la ventana debe presentarse por GPU: {}", r[0]);
    assert!(r[1].contains("ventana 0 normal gdi"), "tras la caida, GDI en el acto: {}", r[1]);
    assert!(r[2].contains("ventana 0 normal gpu"), "relanzado, de vuelta a la GPU: {}", r[2]);
    let pid = |s: &str, w: usize| s.lines().find(|l| l.starts_with(&format!("ventana {w} "))).and_then(|l| l.rsplit(' ').next()?.parse::<u32>().ok());
    assert_ne!(pid(&r[0], 0), pid(&r[2], 0), "debe ser otro proceso");
    // Incognito tiene su propio proceso de GPU: el normal nunca ve sus pixeles.
    assert!(r[3].contains("ventana 1 incognito gpu"), "{}", r[3]);
    assert_ne!(pid(&r[3], 0), pid(&r[3], 1), "incognito no comparte proceso de GPU");
    assert!(max_block(&o) < MAX_BLOCK_MS, "la interfaz se bloqueo {} ms", max_block(&o));
    for n in ["gpu.png", "tras-caida.png", "relanzado.png"] {
        assert!(o.painted(n), "{n} sin pintar");
    }
}

/// Cada modo de fallo acaba desactivando la GPU (tres caidas) o la deja funcionando, pero la
/// ventana nunca deja de verse y la interfaz no se cuelga.
#[test]
fn failing_gpu_process_never_leaves_the_window_unpainted() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        println!("OMITIDA: sin GPU de hardware");
        return;
    }
    for mode in ["colgado", "hostil", "caida", "perdida", "ajeno", "handle"] {
        let o = run_app(mode, FAILING, Some(mode), None, false);
        let r = o.reports();
        println!("{mode}: {:?} {r:?}", o.elapsed);
        assert_not_hung(&o, FAILING);
        assert_always_painted(&o);
        assert!(max_block(&o) < MAX_BLOCK_MS, "{mode}: la interfaz se bloqueo {} ms", max_block(&o));
        let last = r.last().cloned().unwrap_or_default();
        assert!(last.contains("Unavailable") && last.contains("caidas"), "{mode}: tres caidas desactivan la GPU: {last}");
        assert!(last.contains("ventana 0 normal gdi"), "{mode}: {last}");
    }
}

/// Un proceso de GPU que intenta escribir en los pixeles de la ventana no puede: la memoria se
/// le entrega de solo lectura (si pudiera, terminaria con 77 y contaria como caida).
#[test]
fn gpu_process_cannot_write_window_pixels() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        println!("OMITIDA: sin GPU de hardware");
        return;
    }
    let script = "esperar_gpu
gpu gpu.txt
capturar a.png
esperar 2000
gpu gpu.txt
salir
";
    let o = run_app("escritor", script, Some("escritor"), None, false);
    assert_not_hung(&o, script);
    let r = o.reports();
    println!("{r:?}");
    assert!(r[0].contains("ventana 0 normal gpu"), "{}", r[0]);
    assert_eq!(r[0].lines().nth(1), r[1].lines().nth(1), "el mismo proceso, sin caidas");
    assert!(o.painted("a.png"));
}

/// Sin GPU de hardware, con el controlador bloqueado o con el ajuste apagado: GDI desde el
/// principio, sin caidas que contar.
#[test]
fn without_gpu_everything_stays_in_software() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let script = "esperar_gpu
capturar a.png
gpu gpu.txt
salir
";
    let o = run_app("sin-gpu", script, Some("sin-gpu"), None, false);
    assert_not_hung(&o, script);
    let r = o.reports();
    assert!(r[0].contains("Unavailable") && r[0].contains("sin dispositivo"), "{}", r[0]);
    assert!(r[0].contains("ventana 0 normal gdi"));
    assert!(o.painted("a.png"));
    if let Some((vendor, _)) = hardware() {
        let o = run_app("bloqueada", script, None, Some(vendor), false);
        assert_not_hung(&o, script);
        let r = o.reports();
        assert!(r[0].contains("lista de bloqueo"), "{}", r[0]);
        assert!(r[0].contains("ventana 0 normal gdi"));
        assert!(o.painted("a.png"));
    }
}

