//! El navegador entero con el proceso de GPU real, en su sandbox, y con cada forma de fallar:
//! colgado, hostil, que se cae, que pierde el dispositivo, que intenta escribir en los pixeles
//! de las ventanas o nombrar superficies ajenas, sin GPU y con el controlador en la lista de
//! bloqueo. En todos los casos la ventana sigue pintada (por GDI si hace falta), la aplicacion
//! termina su guion a tiempo y el aislamiento no se relaja.
//!
//! La aplicacion corre en el hilo de cada prueba con su propio binario como renderer, proceso de
//! medios y proceso de GPU; las ventanas se muestran sin activarse. Las pruebas que necesitan una
//! GPU de hardware se omiten (y lo dicen) si no la hay.
#![forbid(unsafe_code)]

use rsm_host::host::gpu::{GpuConfig, GpuHost, GpuStatus};
use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
/// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
fn omitida(motivo: impl std::fmt::Display) {
    let prueba = std::thread::current().name().unwrap_or("?").to_string();
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
}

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
        std::fs::read_to_string(self.dir.join("gpu.txt"))
            .unwrap_or_default()
            .split("estado ")
            .filter(|s| !s.is_empty())
            .map(|s| format!("estado {s}"))
            .collect()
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

    /// Luz (verde medio de un cuadro de 8x8) en (300, 300) de la captura: dentro del video de
    /// 640x360 que la pagina pone arriba a la izquierda, debajo de la barra.
    fn video_luma(&self, name: &str) -> Option<u32> {
        let data = std::fs::read(self.dir.join(name)).ok()?;
        let limits = rsm_image::Limits { max_pixels: 1 << 26, max_bytes: 1 << 28, max_dimension: 1 << 14 };
        let img = rsm_image::decode(&data, &limits).ok()?;
        let w = img.width as usize;
        let sum: u32 = (300..308).flat_map(|y| (300..308).map(move |x| (x, y))).map(|(x, y)| u32::from(img.rgba[(y * w + x) * 4 + 1])).sum();
        Some(sum / 64)
    }
}

fn run_app(tag: &str, script: &str, gpu_test: Option<&str>, block: Option<u32>, incognito_too: bool) -> Outcome {
    run_app_with(tag, script, gpu_test, block, incognito_too, |_| {})
}

/// Como [`run_app`], con `tweak` para cambiar alguna opcion mas.
fn run_app_with(tag: &str, script: &str, gpu_test: Option<&str>, block: Option<u32>, incognito_too: bool, tweak: impl FnOnce(&mut Options)) -> Outcome {
    let dir = std::env::temp_dir().join(format!("rsmium-gpu-{}-{tag}", std::process::id()));
    // Lo que dejo una prueba fallida de otro proceso con el mismo numero no cuenta.
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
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
    let mut opts = opts;
    tweak(&mut opts);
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

/// La aplicacion termina bien y su interfaz nunca se quedo esperando al proceso de GPU: la
/// unica espera es la de cada fotograma, acotada a 300 ms (`PRESENT_TIMEOUT`); lo que pase de
/// ahi es el hilo sin turno en un equipo cargado, no una espera. No se mide el tiempo total ni
/// los huecos entre eventos: con el equipo saturado crecen sin que la interfaz espere a nadie.
fn assert_not_hung(o: &Outcome) {
    assert_eq!(o.code, 0, "la aplicacion debe terminar bien");
    let waited = o.reports().iter().filter_map(|r| r.lines().find_map(|l| l.strip_prefix("espera_gpu_max ")?.parse::<u64>().ok())).max().unwrap_or(0);
    assert!(waited < MAX_GPU_WAIT_MS, "la interfaz espero {waited} ms al proceso de GPU");
}

/// 300 ms de plazo mas margen para que el hilo vuelva a tener turno.
const MAX_GPU_WAIT_MS: u64 = 1500;

/// Capturas frecuentes mientras el proceso de GPU falla: ninguna sale sin pintar. Al final se
/// espera a que tres caidas desactiven la GPU, sin plazo fijo: cada ciclo de lanzar el proceso
/// y verlo fallar puede llevar del orden de un segundo o, con el equipo saturado, decenas
/// (arranque de 30 s como mucho, latido de 10 s). La interfaz no espera nada de eso.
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
esperar_gpu_desactivada 600
gpu gpu.txt
capturar h.png
salir
";

/// Las tres caidas cuentan juntas tarden lo que tarden: con el equipo saturado cada arranque pasa
/// de los 100 s y en la ventana de siempre (5 min) no caben, y la GPU no se desactivaria nunca.
fn count_all_crashes(o: &mut Options) {
    o.gpu_crash_window = Some(Duration::from_secs(24 * 3600));
}

fn assert_always_painted(o: &Outcome) {
    for n in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        assert!(o.painted(&format!("{n}.png")), "captura {n} sin pintar en {}", o.dir.display());
    }
}

/// Una pagina de dos colores: un repintado a medias se nota en la captura.
const TWO_COLOURS: &str = "data:text/html,<body style='margin:0;background:%23258'><div style='width:50vw;height:50vh;background:%23c62'>";

/// Bytes de la superficie de GDI y de la copia que se sube a la GPU, segun una orden `gpu`.
fn window_pixels(report: &str) -> (u64, u64) {
    let line = report.lines().find_map(|l| l.strip_prefix("pixeles 0 superficie ")).unwrap_or_else(|| panic!("sin pixeles en {report}"));
    let (surface, copy) = line.split_once(" copia ").unwrap();
    (surface.parse().unwrap(), copy.parse().unwrap())
}

/// Una medida en DIP, en los pixeles de una captura de la ventana de 900 DIP de ancho que usan
/// estas pruebas (con la pantalla al 200 %, el doble).
fn dip(img_width: u32, v: usize) -> usize {
    (v as f64 * f64::from(img_width) / 900.0).round() as usize
}

/// Parte de la ventana en que dos capturas difieren.
fn difference(o: &Outcome, a: &str, b: &str) -> f64 {
    let limits = rsm_image::Limits { max_pixels: 1 << 26, max_bytes: 1 << 28, max_dimension: 1 << 14 };
    let read = |n: &str| rsm_image::decode(&std::fs::read(o.dir.join(n)).unwrap_or_else(|e| panic!("{n}: {e}")), &limits).unwrap();
    let (a, b) = (read(a), read(b));
    assert_eq!((a.width, a.height), (b.width, b.height));
    let pairs = a.rgba.as_chunks::<4>().0.iter().zip(b.rgba.as_chunks::<4>().0);
    let different = pairs.clone().filter(|(x, y)| x.iter().zip(*y).any(|(x, y)| x.abs_diff(*y) > 16)).count();
    different as f64 / pairs.count() as f64
}

/// Minimizada, la ventana suelta sus pixeles; al restaurar se pinta entera, sin que nada se lo
/// pida aparte, y se ve lo mismo que antes.
#[test]
fn minimized_window_releases_its_pixels() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let script = "esperar_carga
capturar antes.png
gpu gpu.txt
minimizar
gpu gpu.txt
restaurar
esperar_pixeles gdi
capturar_tal_cual restaurada.png
gpu gpu.txt
salir
";
    let o = run_app_with("minimizada", script, Some("sin-gpu"), None, false, |o| o.urls = vec![TWO_COLOURS.into()]);
    assert_eq!(o.code, 0);
    let r = o.reports();
    assert_eq!(r.len(), 3);
    assert!(window_pixels(&r[0]).0 > 0, "{}", r[0]);
    assert_eq!(window_pixels(&r[1]), (0, 0), "{}", r[1]);
    assert!(window_pixels(&r[2]).0 > 0, "{}", r[2]);
    assert!(o.painted("antes.png"));
    let changed = difference(&o, "antes.png", "restaurada.png");
    assert!(changed < 0.02, "al restaurar cambia {changed} de la ventana: {}", o.dir.display());
}

/// Con la pagina colgada desde antes de minimizar, la ventana restaurada se vuelve a pintar: el
/// compositor del renderer atiende la superficie nueva aunque el script no suelte su hilo.
#[test]
fn restored_window_with_a_hung_page_is_painted_again() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let script = "esperar_carga
capturar antes.png
js for(;;);
minimizar
gpu gpu.txt
restaurar
esperar_restaurada
gpu gpu.txt
salir
";
    // De un servidor: los documentos `data:` no ejecutan scripts.
    let url = format!("http://127.0.0.1:{}/", page_server("<body style='background:#258'>", &[]));
    let o = run_app_with("restaurar-colgada", script, Some("sin-gpu"), None, false, |o| o.urls = vec![url]);
    assert_eq!(o.code, 0);
    let r = o.reports();
    assert_eq!(r.len(), 2);
    assert_eq!(window_pixels(&r[0]), (0, 0), "{}", r[0]);
    assert!(window_pixels(&r[1]).0 > 0, "{}", r[1]);
}

/// Presentando por GPU no se guarda la superficie de GDI (minimizada, tampoco la copia que se
/// sube). Si el proceso de GPU cae, GDI la vuelve a crear y la pinta entera: sin forzar un
/// repintado, la ventana se ve como antes.
#[test]
fn gpu_window_keeps_no_gdi_surface_and_repaints_it_whole_on_fallback() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let Some(_) = hardware() else {
        omitida("sin GPU de hardware");
        return;
    };
    let script = "esperar_gpu
esperar_carga
capturar antes.png
esperar_pixeles gpu
gpu gpu.txt
minimizar
gpu gpu.txt
restaurar
esperar_pixeles gpu
capturar_tal_cual restaurada.png
gpu gpu.txt
gpu_matar
esperar_pixeles gdi
capturar_tal_cual tras-caida.png
gpu gpu.txt
salir
";
    let o = run_app_with("sin-superficie", script, None, None, false, |o| o.urls = vec![TWO_COLOURS.into()]);
    assert_not_hung(&o);
    let r = o.reports();
    assert_eq!(r.len(), 4);
    for (i, copy) in [(0, true), (1, false), (2, true)] {
        let (surface, bytes) = window_pixels(&r[i]);
        assert!(r[i].contains("ventana 0 normal gpu"), "{}", r[i]);
        assert_eq!(surface, 0, "{}", r[i]);
        assert_eq!(bytes > 0, copy, "{}", r[i]);
    }
    assert!(r[3].contains("ventana 0 normal gdi"), "{}", r[3]);
    assert!(window_pixels(&r[3]).0 > 0, "{}", r[3]);
    assert!(o.painted("antes.png"));
    for after in ["restaurada.png", "tras-caida.png"] {
        let changed = difference(&o, "antes.png", after);
        assert!(changed < 0.02, "{after} cambia {changed} de la ventana: {}", o.dir.display());
    }
}

#[test]
fn presents_by_gpu_and_falls_back_on_crash() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let Some((_, name)) = hardware() else {
        omitida("sin GPU de hardware");
        return;
    };
    // Ademas de lo que presenta la GPU (`capturar`), que Windows lo componga en la ventana: solo se
    // puede mirar con la sesion conectada.
    let composed = !rsm_sys::system::session_disconnected();
    if !composed {
        omitida("sesion desconectada: no se comprueba que Windows componga la ventana");
    }
    let script = "esperar_gpu
gpu gpu.txt
capturar gpu.png
#compuesta
gpu_matar
esperar_gdi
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
    let check = if composed { "esperar_compuesta 120\ncapturar_ventana compuesta.png" } else { "" };
    let o = run_app("normal", &script.replace("#compuesta", check), None, None, true);
    assert_not_hung(&o);
    let r = o.reports();
    println!("{r:#?}");
    assert_eq!(r.len(), 4);
    assert!(r[0].contains("Running") && r[0].contains(&name), "{}", r[0]);
    assert!(r[0].contains("ventana 0 normal gpu"), "la ventana debe presentarse por GPU: {}", r[0]);
    // Tras la caida, GDI en el acto. El proceso nuevo puede llegar antes de mirar: se cuentan las
    // pinturas, no donde esta la ventana en ese momento.
    let gdi = |s: &str| s.lines().find_map(|l| l.strip_prefix("pinturas_gdi ")?.parse::<u64>().ok()).unwrap();
    assert!(gdi(&r[1]) > gdi(&r[0]), "tras la caida, GDI en el acto: {} y {}", r[0], r[1]);
    assert!(r[2].contains("ventana 0 normal gpu"), "relanzado, de vuelta a la GPU: {}", r[2]);
    let pid = |s: &str, w: usize| s.lines().find(|l| l.starts_with(&format!("ventana {w} "))).and_then(|l| l.rsplit(' ').next()?.parse::<u32>().ok());
    assert_ne!(pid(&r[0], 0), pid(&r[1], 0), "la ventana no sigue en el proceso muerto");
    assert_ne!(pid(&r[0], 0), pid(&r[2], 0), "debe ser otro proceso");
    // Incognito tiene su propio proceso de GPU: el normal nunca ve sus pixeles.
    // Sin ventanas de incognito su proceso de GPU no existe (no gasta memoria).
    assert!(r[2].contains("incognito Idle None"), "{}", r[2]);
    assert!(r[3].contains("ventana 1 incognito gpu"), "{}", r[3]);
    assert_ne!(pid(&r[3], 0), pid(&r[3], 1), "incognito no comparte proceso de GPU");
    for n in ["gpu.png", "tras-caida.png", "relanzado.png"] {
        assert!(o.painted(n), "{n} sin pintar");
    }
    if composed {
        let changed = difference(&o, "gpu.png", "compuesta.png");
        assert!(changed < 0.02, "la ventana no muestra lo presentado ({changed}): {}", o.dir.display());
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
        omitida("sin GPU de hardware");
        return;
    }
    for mode in ["colgado", "hostil", "caida", "perdida", "ajeno", "handle"] {
        let o = run_app_with(mode, FAILING, Some(mode), None, false, count_all_crashes);
        let r = o.reports();
        println!("{mode}: {:?} {r:?}", o.elapsed);
        assert_not_hung(&o);
        assert_always_painted(&o);
        let last = r.last().cloned().unwrap_or_default();
        assert!(last.contains("Unavailable") && last.contains("caidas"), "{mode}: tres caidas desactivan la GPU: {last}");
        assert!(last.contains("ventana 0 normal gdi"), "{mode}: {last}");
    }
}

/// Un proceso de GPU honrado que no puede crear superficies (sin memoria de video) contesta
/// `SurfaceFailed`: la ventana sigue por GDI y el proceso sigue vivo, aunque se le pidan y se
/// abandonen muchas mas superficies de las que se toleran sin respuesta (64). Antes se callaba,
/// cada reintento de la ventana dejaba una superficie abandonada para siempre y al llegar a 65 se
/// le mataba por «no entrega superficies» (tres veces, y la GPU quedaba desactivada).
#[test]
fn gpu_process_that_cannot_create_surfaces_is_not_killed() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    // Dos tandas de 40: juntas pasan del tope, pero cada una se contesta antes de la siguiente.
    let script = "superficies_abandonadas 40
superficies_abandonadas 40
capturar a.png
gpu gpu.txt
salir
";
    let o = run_app("sin-superficies", script, Some("sin-superficies"), None, false);
    assert_not_hung(&o);
    let r = o.reports();
    println!("{r:?}");
    let r = r.first().cloned().unwrap_or_default();
    assert!(r.contains("estado Running") && r.contains("caidas []"), "sigue en marcha, sin caidas: {r}");
    assert!(r.contains("ventana 0 normal gdi"), "{r}");
    assert!(o.painted("a.png"));
}

/// Una superficie que el proceso de GPU creo y la ventana dejo sin recoger se le pide soltar: si
/// no, se acumularian y, pasado su tope (64), ya no podria crear ninguna. Dos tandas de 40, todas
/// contestadas antes de soltarlas: juntas pasan del tope. Y una mas grande de lo que admite el
/// proceso no se llega a pedir (la descartaria sin contestar).
#[test]
fn unclaimed_surfaces_are_released_and_oversized_ones_never_asked() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    let script = "esperar_gpu
superficies_sin_recoger 40
superficies_sin_recoger 40
superficie_enorme
gpu gpu.txt
salir
";
    let o = run_app("sin-recoger", script, None, None, false);
    assert_not_hung(&o);
    let r = o.reports();
    println!("{r:?}");
    let r = r.first().cloned().unwrap_or_default();
    assert!(r.contains("estado Running") && r.contains("caidas []"), "sigue en marcha, sin caidas: {r}");
    assert!(r.contains("superficies_fallidas 0\n"), "las sin recoger se liberan: {r}");
    assert!(r.contains("superficie_enorme_pedida Some(false)"), "la enorme no se pide: {r}");
}

/// Un proceso de GPU que intenta escribir en los pixeles de la ventana no puede: la memoria se
/// le entrega de solo lectura (si pudiera, terminaria con 77 y contaria como caida).
#[test]
fn gpu_process_cannot_write_window_pixels() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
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
    assert_not_hung(&o);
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
    assert_not_hung(&o);
    let r = o.reports();
    assert!(r[0].contains("Unavailable") && r[0].contains("sin dispositivo"), "{}", r[0]);
    assert!(r[0].contains("ventana 0 normal gdi"));
    assert!(o.painted("a.png"));
    if let Some((vendor, _)) = hardware() {
        let o = run_app("bloqueada", script, None, Some(vendor), false);
        assert_not_hung(&o);
        let r = o.reports();
        assert!(r[0].contains("lista de bloqueo"), "{}", r[0]);
        assert!(r[0].contains("ventana 0 normal gdi"));
        assert!(o.painted("a.png"));
    }
}

// ---------------------------------------------------------------------------------------
// Video por DXVA en el proceso de GPU
// ---------------------------------------------------------------------------------------

/// Video H.264 de 4 s, 640x360, que cambia de brillo cada segundo (sin audio).
fn clip() -> Vec<u8> {
    use rsm_sys::media::{MediaWriter, TICKS_PER_SECOND};
    // Cada llamada en su carpeta: varias pruebas lo generan a la vez.
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("rsmium-gpu-video-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("clip.mp4");
    let mut w = MediaWriter::create(&path).unwrap();
    let v = w.add_h264(640, 360, 30, 1_500_000).unwrap();
    let dur = TICKS_PER_SECOND / 30;
    for f in 0..120u32 {
        let mut frame = vec![128u8; 640 * 360 * 3 / 2];
        for (i, p) in frame[..640 * 360].iter_mut().enumerate() {
            *p = (60 + (f / 30) * 40) as u8 + ((i % 640) / 64) as u8;
        }
        w.write(v, &frame, i64::from(f) * dur, dur).unwrap();
    }
    w.finish().unwrap();
    let data = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    data
}

/// Con `window.mark` (la posicion del video en un momento dado), para el video cuando ya va 1,2 s
/// mas alla (en un bucle de 4 s: otro tramo de [`clip`]) y pone el titulo `avanza`.
const ADVANCE_SCRIPT: &str = "
const v = document.querySelector('video');
setInterval(() => { if (typeof window.mark === 'number' && (v.currentTime - window.mark + 4) % 4 > 1.2) { v.pause(); window.mark = undefined; document.title = 'avanza ' + v.currentTime; } }, 50);
";

/// Servidor local con una pagina que reproduce el video en bucle y en silencio.
fn video_server(data: Vec<u8>) -> u16 {
    video_server_with(data, "")
}

/// Como [`video_server`], con un script mas en la pagina.
fn video_server_with(data: Vec<u8>, script: &'static str) -> u16 {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let data = std::sync::Arc::new(data);
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let data = data.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let range = req
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("range: bytes=").map(str::to_string))
                    .and_then(|r| r.split('-').next()?.parse::<usize>().ok());
                let (ct, body): (&str, &[u8]) = if path == "/v.mp4" {
                    ("video/mp4", &data[..])
                } else {
                    ("text/html; charset=utf-8", format!("<!doctype html><body style='margin:0'><video src='/v.mp4' autoplay muted loop width=640 height=360></video><script>{script}</script></body>").into_bytes().leak() as &[u8])
                };
                let head = match range.filter(|r| ct == "video/mp4" && *r < body.len()) {
                    Some(r) => format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Type: {ct}\r\nContent-Range: bytes {r}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len() - 1,
                        body.len(),
                        body.len() - r
                    ),
                    None => format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()),
                };
                let from = range.filter(|_| ct == "video/mp4").unwrap_or(0).min(body.len());
                let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(&body[from..]));
            });
        }
    });
    port
}

/// Fotogramas que decodifico el proceso de GPU normal y el de incognito de esta ejecucion (por
/// su pid: los de otras pruebas en paralelo no cuentan).
fn frames_by_process(report: &str) -> (u32, u32) {
    let pid = |prefix: &str| {
        report
            .lines()
            .find_map(|l| l.strip_prefix(prefix))
            .and_then(|l| l.rsplit(' ').next())
            .and_then(|p| p.strip_prefix("Some(")?.strip_suffix(')')?.parse::<u32>().ok())
    };
    let list = report.lines().find_map(|l| l.strip_prefix("video_gpu_fotogramas_por_pid ")).unwrap_or("[]");
    let frames = |pid: Option<u32>| {
        pid.and_then(|pid| {
            list.trim_matches(|c| c == '[' || c == ']').split("), (").find_map(|e| {
                let (p, n) = e.trim_matches(|c| c == '(' || c == ')').split_once(", ")?;
                (p.parse::<u32>().ok()? == pid).then(|| n.parse::<u32>().ok())?
            })
        })
        .unwrap_or(0)
    };
    (frames(pid("pid ")), frames(pid("incognito ")))
}

fn counters(report: &str) -> [u32; 4] {
    let line = report.lines().find_map(|l| l.strip_prefix("video_gpu_paquetes_fotogramas_mostrados_perdidas ")).unwrap_or("[0, 0, 0, 0]");
    let v: Vec<u32> = line.trim_matches(|c| c == '[' || c == ']').split(", ").filter_map(|x| x.parse().ok()).collect();
    [v.first().copied().unwrap_or(0), v.get(1).copied().unwrap_or(0), v.get(2).copied().unwrap_or(0), v.get(3).copied().unwrap_or(0)]
}

/// El video H.264 se decodifica en el proceso de GPU y se compone alli, sin pasar por la CPU;
/// si el proceso de GPU muere, el reproductor sigue por software y la imagen no se va.
#[test]
fn video_decodes_on_gpu_and_survives_its_crash() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = video_server_with(clip(), ADVANCE_SCRIPT);
    // Sin esperas fijas alrededor de la caida: el relanzamiento y el regreso a la GPU pueden
    // tardar menos de un segundo o varios (proceso nuevo en frio, siguiente fotograma clave, 2 s
    // de margen entre cambios), asi que se espera a cada estado con un plazo.
    let script = "esperar_gpu
esperar_video_gpu 1
esperar 2000
gpu gpu.txt
capturar a.png
esperar_fotogramas_gpu 10
gpu gpu.txt
esperar 4500
esperar_fotogramas_gpu 1
gpu gpu.txt
gpu_matar
esperar_video_perdido 120
gpu gpu.txt
js { const x = document.querySelector('video'); x.pause(); window.mark = x.currentTime; document.title = 'parado ' + x.currentTime; }
esperar_titulo parado 120
titulo titulos.txt
esperar_videos_quietos
capturar b.png
js document.querySelector('video').play()
esperar_titulo avanza 120
titulo titulos.txt
esperar_videos_quietos
capturar b2.png
js document.querySelector('video').play()
esperar_video_gpu 1 180
esperar_video_compuesto 180
esperar 1500
gpu gpu.txt
capturar c.png
salir
";
    let dir = std::env::temp_dir().join(format!("rsmium-gpu-{}-video", std::process::id()));
    // Lo que dejo una prueba fallida de otro proceso con el mismo numero no cuenta.
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(dir.join("guion.txt"), script).unwrap();
    let opts = Options {
        profile_dir: Some(dir.join("perfil")),
        custom_profile: true,
        test_script: Some(dir.join("guion.txt")),
        window_size: Some((900, 600)),
        child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
        urls: vec![format!("http://127.0.0.1:{port}/")],
        ..Options::default()
    };
    let _g = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let t = Instant::now();
    let code = rsmium::app::run(opts, Instant::now());
    let o = Outcome { dir, code, elapsed: t.elapsed() };
    drop(_g);
    assert_not_hung(&o);
    let r = o.reports();
    println!("{r:#?}");
    assert_eq!(r.len(), 5);
    let (c0, c1) = (counters(&r[0]), counters(&r[1]));
    assert!(r[0].contains("videos_gpu 1"), "el video debe decodificarse en el proceso de GPU: {}", r[0]);
    assert!(c1[1] > c0[1] && c1[2] > c0[2], "debe seguir decodificando y mostrando en la GPU: {c0:?} -> {c1:?}");
    // Tras la caida, deja la GPU y la ventana sigue pintada; luego vuelve a
    // la GPU, y sigue mostrando fotogramas alli.
    // Pasado el final del video (4 s, en bucle) sigue en la GPU: volver al principio no es un
    // cambio de formato.
    assert!(r[2].contains("videos_gpu 1") && counters(&r[2])[2] > c1[2], "tras dar la vuelta, sigue en la GPU: {}", r[2]);
    // Deja la GPU al caer esta (`perdidas` sube). Con el equipo cargado puede volver a ella antes
    // de que la interfaz llegue a mirar, asi que `videos_gpu 0` no siempre se llega a ver.
    assert!(counters(&r[3])[3] > counters(&r[2])[3], "tras la caida, deja la GPU: {} -> {}", r[2], r[3]);
    // Estar en la GPU no es verse: el reproductor vuelve a decodificar desde el fotograma clave
    // antes de mandar mostrar, por eso el guion espera a que la ventana lo componga.
    assert!(r[4].contains("videos_gpu 1"), "relanzado, el video vuelve a la GPU: {}", r[4]);
    assert!(counters(&r[4])[2] > counters(&r[3])[2], "de vuelta en la GPU, muestra fotogramas: {} -> {}", r[3], r[4]);
    for n in ["a.png", "b.png", "b2.png", "c.png"] {
        assert!(o.painted(n), "{n} sin pintar");
    }
    // Tras la caida la imagen sigue, vaya por donde vaya (software o la GPU de vuelta): parado en
    // un punto (b) y otra vez mas de 1,2 s mas alla (b2), la ventana muestra el tramo del clip de
    // ese instante (cada segundo, otro gris). Un video congelado hasta que vuelva la GPU mostraria
    // un tramo anterior. La pausa llega al reproductor algo despues de que la pagina anote la
    // posicion (con el equipo cargado, decimas de segundo mas alla): el navegador vuelve a ella
    // (`esperar_videos_quietos`, hasta que esa vuelta acaba) y la imagen parada es la de
    // `currentTime`. Antes se veia la de hasta medio segundo despues.
    let titles = std::fs::read_to_string(o.dir.join("titulos.txt")).unwrap_or_default();
    let times: Vec<f64> = titles.lines().filter_map(|l| l.split_whitespace().nth(1)?.parse().ok()).collect();
    assert_eq!(times.len(), 2, "{titles}");
    for (shot, t) in [("b.png", times[0]), ("b2.png", times[1])] {
        // Gris del tramo (Y = 64 + 40 k en x = 300, sin color): G = (Y - 16) * 1,164. En el borde
        // entre tramos, cualquiera de los dos.
        let expect = |t: f64| ((t.rem_euclid(4.0)).floor() * 40.0 + 48.0) * 1.164;
        let luma = o.video_luma(shot).map(f64::from);
        let ok = luma.is_some_and(|l| [t - 0.05, t, t + 0.05].iter().any(|&x| (l - expect(x)).abs() <= 15.0));
        assert!(ok, "tras la caida, {shot} muestra el instante {t}: luz {luma:?}, {titles}");
    }
}

/// Para en cuanto pasa de 1,5 s y deja ocupada la pagina 700 ms antes de anotar el instante en el
/// titulo: la orden de parar llega al reproductor mucho despues de que la pagina fije la posicion,
/// como con el equipo cargado.
const PAUSE_LATE_SCRIPT: &str = "
const v = document.querySelector('video');
const iv = setInterval(() => { if (v.currentTime >= 1.5) { clearInterval(iv); v.pause(); const t = v.currentTime; const end = performance.now() + 700; while (performance.now() < end); document.title = 'parado ' + t; } }, 20);
";

/// La imagen de un video parado es la de su `currentTime`, aunque la orden de parar llegue tarde
/// al reproductor y su reloj haya seguido: el navegador vuelve a la posicion que vio la pagina.
/// Antes se quedaba la de hasta medio segundo despues (con el equipo cargado), otro tramo del clip.
#[test]
fn paused_video_shows_the_frame_of_its_current_time() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = video_server_with(clip(), PAUSE_LATE_SCRIPT);
    let script = format!("navegar http://127.0.0.1:{port}/\nesperar_titulo parado 120\ntitulo titulos.txt\nesperar_videos_quietos\ncapturar a.png\nsalir\n");
    let o = run_app("pausa-tarde", &script, Some("sin-gpu"), None, false);
    assert_not_hung(&o);
    let title = std::fs::read_to_string(o.dir.join("titulos.txt")).unwrap_or_default();
    let t: f64 = title.split_whitespace().nth(1).and_then(|x| x.parse().ok()).expect("instante en el titulo");
    // Gris del tramo, como en `video_decodes_on_gpu_and_survives_its_crash`.
    let expect = |t: f64| ((t.rem_euclid(4.0)).floor() * 40.0 + 48.0) * 1.164;
    let luma = o.video_luma("a.png").map(f64::from);
    println!("{title} luz {luma:?}");
    let ok = luma.is_some_and(|l| [t - 0.05, t, t + 0.05].iter().any(|&x| (l - expect(x)).abs() <= 15.0));
    assert!(ok, "parado en {t}: la imagen es de otro instante (luz {luma:?})");
}

/// Para en el tercer tramo de [`clip`] cuando la prueba lo pide (`window.armed`).
const PAUSE_WHEN_ASKED_SCRIPT: &str = "
const v = document.querySelector('video');
setInterval(() => { if (window.armed && v.currentTime >= 2.2 && v.currentTime < 2.6) { window.armed = false; v.pause(); document.title = 'parado ' + v.currentTime; } }, 20);
";

/// Un video parado en la GPU sigue mostrando la imagen de su `currentTime` cuando su proceso muere.
/// Antes, con la cola de fotogramas llena, el reproductor no mandaba nada mas a la GPU ni se
/// enteraba: quedaba en negro, o con la imagen de antes de pasar a la GPU, hasta reproducirlo.
#[test]
fn paused_video_keeps_its_picture_when_the_gpu_dies() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = video_server_with(clip(), PAUSE_WHEN_ASKED_SCRIPT);
    // La espera tras parar deja que el reproductor llene su cola y se quede quieto.
    let script = format!(
        "esperar_gpu
navegar http://127.0.0.1:{port}/
esperar_video_gpu 1
js window.armed = true
esperar_titulo parado 180
titulo titulos.txt
esperar_videos_quietos
esperar 1000
gpu_matar
esperar_video_perdido 120
esperar_videos_quietos
capturar a.png
salir
"
    );
    let o = run_app("parado-sin-gpu", &script, None, None, false);
    assert_not_hung(&o);
    let title = std::fs::read_to_string(o.dir.join("titulos.txt")).unwrap_or_default();
    let t: f64 = title.split_whitespace().nth(1).and_then(|x| x.parse().ok()).expect("instante en el titulo");
    // Gris del tramo, como en `video_decodes_on_gpu_and_survives_its_crash`.
    let expect = |t: f64| ((t.rem_euclid(4.0)).floor() * 40.0 + 48.0) * 1.164;
    let luma = o.video_luma("a.png").map(f64::from);
    println!("{title} luz {luma:?}");
    let ok = luma.is_some_and(|l| [t - 0.05, t, t + 0.05].iter().any(|&x| (l - expect(x)).abs() <= 15.0));
    assert!(ok, "parado en {t} y sin proceso de GPU: la imagen es de otro instante (luz {luma:?})");
}

/// En incognito el video H.264 se decodifica en su propio proceso de GPU y alli se queda (antes
/// la ventana de incognito no contaba como compuesta por GPU y el video pasaba a software al
/// segundo). Al cerrar la ultima ventana de incognito su proceso de GPU se cierra, y la siguiente
/// sesion de incognito tiene uno nuevo.
#[test]
fn incognito_video_stays_on_its_gpu_and_the_process_closes_with_the_last_window() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = video_server(clip());
    let script = format!(
        "esperar_gpu
tecla ctrl+shift+n
esperar 1000
ventana 1
navegar http://127.0.0.1:{port}/
esperar_gpu
esperar_video_gpu 1
esperar 3500
gpu gpu.txt
cerrar_ventana
ventana 0
esperar_incognito_sin_gpu
gpu gpu.txt
tecla ctrl+shift+n
esperar 1000
ventana 1
esperar_gpu
gpu gpu.txt
salir
"
    );
    let o = run_app("incognito-video", &script, None, None, false);
    assert_not_hung(&o);
    let r = o.reports();
    println!("{r:#?}");
    assert_eq!(r.len(), 3);
    assert!(r[0].contains("videos_gpu 1"), "el video de incognito sigue en la GPU: {}", r[0]);
    assert!(r[0].contains("flujos_gpu 0 1"), "lo decodifica el proceso de GPU de incognito, no el normal: {}", r[0]);
    let incognito_pid = |s: &str| s.lines().find_map(|l| l.strip_prefix("incognito ")).map(str::to_string).unwrap_or_default();
    let first = incognito_pid(&r[0]);
    assert!(first.contains("Some("), "{first}");
    assert!(r[1].contains("incognito Idle None"), "sin ventanas de incognito su proceso de GPU se cierra: {}", r[1]);
    let second = incognito_pid(&r[2]);
    assert!(second.contains("Running") && second.contains("Some("), "{second}");
    assert_ne!(first.rsplit(' ').next(), second.rsplit(' ').next(), "la nueva sesion de incognito tiene otro proceso de GPU");
}

/// HEVC (`hvc1`), solo por hardware: el proceso de GPU lo decodifica con el analizador propio y
/// DXVA, se ve en la ventana y `canPlayType` lo anuncia; sin GPU, `canPlayType` no lo anuncia.
#[test]
fn hevc_plays_only_on_gpu() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    use rsm_sys::media::{MediaWriter, TICKS_PER_SECOND};
    let decodes = rsm_sys::gpu::Device::create(rsm_sys::gpu::Driver::Hardware, true).is_ok_and(|d| d.supports_hw_codec(rsm_sys::gpu::HwCodec::HevcMain));
    let dir = std::env::temp_dir().join(format!("rsmium-gpu-hevc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("h.mp4");
    let made = (|| -> std::io::Result<Vec<u8>> {
        let mut w = MediaWriter::create_with_hardware(&path)?;
        let v = w.add_hevc(640, 360, 30, 1_500_000)?;
        let dur = TICKS_PER_SECOND / 30;
        for f in 0..90u32 {
            let mut frame = vec![128u8; 640 * 360 * 3 / 2];
            for (i, p) in frame[..640 * 360].iter_mut().enumerate() {
                *p = (60 + (f / 30) * 50) as u8 + ((i % 640) / 64) as u8;
            }
            w.write(v, &frame, i64::from(f) * dur, dur)?;
        }
        w.finish()?;
        std::fs::read(&path)
    })();
    let _ = std::fs::remove_dir_all(&dir);
    let (Ok(data), true) = (made, decodes) else {
        omitida("sin codificador o decodificador HEVC de hardware");
        return;
    };
    // En la consola y en el titulo, para poder esperarlo.
    let script = "setInterval(() => { const t = 'hevc ' + document.querySelector('video').canPlayType('video/mp4; codecs=\"hvc1.1.6.L93.B0\"'); console.log(t); document.title = t; }, 300);";
    let port = video_server_with(data, script);
    let run = |no_gpu: bool, tag: &str| {
        // Sin GPU no hay video en ella que esperar: solo a que la pagina diga lo suyo.
        // Con GPU: a que muestre fotogramas de verdad (no un plazo fijo, que con el equipo cargado
        // no alcanzaba) y a que el video siga en la GPU al tomar el informe.
        let script = if no_gpu {
            "esperar_titulo hevc 120\ngpu gpu.txt\nconsola consola.txt\nsalir\n"
        } else {
            "esperar_gpu\nesperar_video_gpu 1\nesperar_fotogramas_gpu 60\nesperar_video_gpu 1\ngpu gpu.txt\nconsola consola.txt\ncapturar a.png\nsalir\n"
        };
        let dir = std::env::temp_dir().join(format!("rsmium-gpu-{}-{tag}", std::process::id()));
        // Lo que dejo una prueba fallida de otro proceso con el mismo numero no cuenta.
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("guion.txt"), script).unwrap();
        let opts = Options {
            profile_dir: Some(dir.join("perfil")),
            custom_profile: true,
            test_script: Some(dir.join("guion.txt")),
            window_size: Some((900, 600)),
            no_gpu,
            child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
            urls: vec![format!("http://127.0.0.1:{port}/")],
            ..Options::default()
        };
        let _g = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
        let t = Instant::now();
        let code = rsmium::app::run(opts, Instant::now());
        let o = Outcome { dir, code, elapsed: t.elapsed() };
        let console = std::fs::read_to_string(o.dir.join("consola.txt")).unwrap_or_default();
        (o, console)
    };
    let (o, console) = run(false, "hevc");
    let r = o.reports();
    println!("{r:?}");
    assert_eq!(o.code, 0);
    assert!(console.contains("hevc probably"), "con GPU, canPlayType anuncia HEVC: {console}");
    assert!(r[0].contains("videos_gpu 1"), "el HEVC se decodifica en el proceso de GPU: {}", r[0]);
    let c = counters(&r[0]);
    assert!(c[1] > 0 && c[2] > 0, "decodifica y muestra fotogramas: {c:?}");
    assert!(o.painted("a.png"));
    // Y se ve: la pagina abre el hueco aunque ningun fotograma pase por la memoria de la CPU
    // (con HEVC nunca pasa ninguno). Grises del video en la caja, no la pagina en blanco.
    let data = std::fs::read(o.dir.join("a.png")).unwrap_or_default();
    let limits = rsm_image::Limits { max_pixels: 1 << 26, max_bytes: 1 << 28, max_dimension: 1 << 14 };
    let gray = rsm_image::decode(&data, &limits).map_or(0, |img| {
        img.rgba.as_chunks::<4>().0.iter().filter(|p| (40..235).contains(&p[1]) && p[0].abs_diff(p[1]) < 12 && p[2].abs_diff(p[1]) < 12).count()
    });
    assert!(gray > 100_000, "el HEVC se ve en su caja: {gray} pixeles grises");
    let (o, console) = run(true, "hevc-sin-gpu");
    assert_eq!(o.code, 0);
    assert!(console.contains("hevc ") && !console.contains("hevc probably") && !console.contains("hevc maybe"), "sin GPU no se anuncia: {console}");
}

/// Servidor para [`video_box_never_shows_other_content`]: `/rojo` es una pagina magenta (un
/// color que ni el video ni la interfaz tienen); `/` y `/otra` tienen el video, que se sirve
/// con 1,5 s de retraso para que la caja exista un rato sin fotogramas.
fn leak_server(data: Vec<u8>) -> u16 {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let data = std::sync::Arc::new(data);
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let data = data.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let range = req
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("range: bytes=").map(str::to_string))
                    .and_then(|r| r.split('-').next()?.parse::<usize>().ok());
                let page = |body: &str| format!("<!doctype html><body style='margin:0;background:#fff'>{body}</body>").into_bytes();
                let (ct, body): (&str, Vec<u8>) = match path.as_str() {
                    "/v.mp4" => {
                        std::thread::sleep(Duration::from_millis(1500));
                        ("video/mp4", data.to_vec())
                    }
                    "/rojo" => ("text/html; charset=utf-8", page("<div style='width:100vw;height:100vh;background:#ff00ff'></div>")),
                    // El video sin retraso y, encima, una capa negra al 50 % (como los controles).
                    "/capa" => (
                        "text/html; charset=utf-8",
                        page(
                            "<div style='position:relative;margin:20px;width:640px;height:360px'><video src='/rapido.mp4' autoplay muted loop width=640 height=360></video><div style='position:absolute;left:200px;top:280px;width:120px;height:50px;background:rgba(0,0,0,0.5)'></div></div>",
                        ),
                    ),
                    "/rapido.mp4" => ("video/mp4", data.to_vec()),
                    _ => (
                        "text/html; charset=utf-8",
                        page("<video src='/v.mp4' autoplay muted loop width=640 height=360 style='margin:20px'></video><p>texto</p>"),
                    ),
                };
                let head = match range.filter(|r| ct == "video/mp4" && *r < body.len()) {
                    Some(r) => format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Type: {ct}\r\nContent-Range: bytes {r}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len() - 1,
                        body.len(),
                        body.len() - r
                    ),
                    None => format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()),
                };
                let from = range.filter(|_| ct == "video/mp4").unwrap_or(0).min(body.len());
                let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(&body[from..]));
            });
        }
    });
    port
}

/// Pixeles magenta de una captura.
fn magenta(o: &Outcome, name: &str) -> usize {
    let Ok(data) = std::fs::read(o.dir.join(name)) else { return usize::MAX };
    let limits = rsm_image::Limits { max_pixels: 1 << 26, max_bytes: 1 << 28, max_dimension: 1 << 14 };
    let Ok(img) = rsm_image::decode(&data, &limits) else { return usize::MAX };
    img.rgba.as_chunks::<4>().0.iter().filter(|p| p[0] > 200 && p[1] < 60 && p[2] > 200).count()
}

/// La caja de un video compuesto por la GPU nunca deja ver otra cosa que su video o la pagina:
/// ni lo que la ventana pinto antes (otra pagina, otra pestana), ni memoria sin iniciar. Se pinta
/// primero una pagina magenta (por GDI, antes de que arranque la GPU, y luego por la GPU), se va
/// a una pagina con un video que tarda en llegar y se captura la ventana compuesta (lo que ve el
/// usuario) mientras carga, mientras se reproduce, al cambiar de pestana y al volver.
#[test]
fn video_box_never_shows_other_content() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = leak_server(clip());
    // Tras cada navegacion se espera a que cargue: antes se ve, con razon, la pagina anterior.
    let mut script =
        format!("capturar rojo0.png\nesperar_gpu\nesperar_color ff00ff 10001\ncapturar rojo1.png\nnavegar http://127.0.0.1:{port}/\nesperar_carga\n");
    for i in 0..12 {
        script.push_str(&format!("esperar 250\ncapturar carga{i}.png\n"));
    }
    // Pasado el margen con que un video deja la GPU si no se compone alli (1 s), sigue en ella:
    // la pagina abre el hueco aunque el video empezara directamente en la GPU, sin ningun
    // fotograma en la memoria de la CPU.
    script.push_str("esperar_video_gpu 1\nesperar_video_compuesto\nesperar 3000\ngpu gpu.txt\ncapturar video.png\n");
    script.push_str("tecla ctrl+t\nesperar 800\ncapturar nueva.png\ntecla ctrl+shift+tab\n");
    for i in 0..6 {
        script.push_str(&format!("esperar 150\ncapturar vuelta{i}.png\n"));
    }
    script.push_str(&format!("navegar http://127.0.0.1:{port}/rojo\nesperar_carga\nesperar 1000\nnavegar http://127.0.0.1:{port}/otra\nesperar_carga\n"));
    for i in 0..10 {
        script.push_str(&format!("esperar 250\ncapturar otra{i}.png\n"));
    }
    script.push_str("gpu gpu.txt\nsalir\n");
    let dir = std::env::temp_dir().join(format!("rsmium-gpu-{}-fuga", std::process::id()));
    // Lo que dejo una prueba fallida de otro proceso con el mismo numero no cuenta.
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(dir.join("guion.txt"), &script).unwrap();
    let opts = Options {
        profile_dir: Some(dir.join("perfil")),
        custom_profile: true,
        test_script: Some(dir.join("guion.txt")),
        window_size: Some((900, 600)),
        child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
        urls: vec![format!("http://127.0.0.1:{port}/rojo")],
        ..Options::default()
    };
    let _g = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let t = Instant::now();
    let code = rsmium::app::run(opts, Instant::now());
    let o = Outcome { dir, code, elapsed: t.elapsed() };
    drop(_g);
    assert_not_hung(&o);
    let r = o.reports();
    println!("{r:#?}");
    assert!(r[0].contains("videos_gpu 1"), "el video debe componerse en la GPU: {}", r[0]);
    assert!(magenta(&o, "rojo1.png") > 10_000, "la pagina magenta se ve: {}", magenta(&o, "rojo1.png"));
    let mut bad = Vec::new();
    for n in (0..12)
        .map(|i| format!("carga{i}.png"))
        .chain(["video.png".into(), "nueva.png".into()])
        .chain((0..6).map(|i| format!("vuelta{i}.png")))
        .chain((0..10).map(|i| format!("otra{i}.png")))
    {
        let m = magenta(&o, &n);
        if m > 50 {
            bad.push((n, m));
        }
    }
    assert!(bad.is_empty(), "contenido de otra pagina en la ventana: {bad:?} (capturas en {})", o.dir.display());
    // Y la caja muestra el video (grises del clip), no un agujero negro.
    let gray = |name: &str| {
        let data = std::fs::read(o.dir.join(name)).unwrap_or_default();
        let limits = rsm_image::Limits { max_pixels: 1 << 26, max_bytes: 1 << 28, max_dimension: 1 << 14 };
        rsm_image::decode(&data, &limits).map_or(0, |img| {
            img.rgba.as_chunks::<4>().0.iter().filter(|p| (40..220).contains(&p[1]) && p[0].abs_diff(p[1]) < 12 && p[2].abs_diff(p[1]) < 12).count()
        })
    };
    assert!(gray("video.png") > 100_000, "el video se ve en su caja: {} pixeles grises", gray("video.png"));
}

/// Sirve en 127.0.0.1 los `files` (ruta y contenido) como MP4, y `html` a lo demas.
fn page_server(html: &'static str, files: &'static [(&'static str, &'static [u8])]) -> u16 {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let req = String::from_utf8_lossy(&buf);
                let path = req.split_whitespace().nth(1).unwrap_or("/");
                let (ct, body) = files.iter().find(|f| f.0 == path).map_or(("text/html; charset=utf-8", html.as_bytes()), |f| ("video/mp4", f.1));
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body));
            });
        }
    });
    port
}

/// Un lienzo dibujado una sola vez. La pagina sigue con sus tareas y mira, sin esperar, si lo
/// dibujado ya salio: su objeto de sincronizacion se cumple al presentarlo.
const DRAW_ONCE: &str = "<!doctype html><body style='margin:0'><canvas id=c width=200 height=200></canvas><script>
const g = document.getElementById('c').getContext('webgl2');
g.clearColor(1, 0, 1, 1); g.clear(g.COLOR_BUFFER_BIT); g.flush(); g.flush();
const s = g.fenceSync(g.SYNC_GPU_COMMANDS_COMPLETE, 0);
let n = 0;
const t = () => {
  if (g.getSyncParameter(s, g.SYNC_STATUS) === g.SIGNALED) { document.title = n < 5 ? 'pronto' : 'presentado'; return; }
  if (++n === 5) document.title = 'vivo';
  setTimeout(t, 20);
};
setTimeout(t, 20);
</script>";

/// Con el proceso de GPU arrancando, presentar el lienzo al acabar una tarea no para la pagina:
/// sus tareas siguen antes de que arranque, y lo dibujado sale cuando llega sin que la pagina
/// vuelva a dibujar.
#[test]
fn a_starting_gpu_process_does_not_stop_the_page() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    let url = format!("http://127.0.0.1:{}/", page_server(DRAW_ONCE, &[]));
    let script = "esperar_titulo vivo 300\ngpu gpu.txt\nesperar_titulo presentado 600\nesperar_gpu 600\nesperar_color ff00ff 20001\ncapturar a.png\ngpu gpu.txt\nsalir\n";
    let o = run_app_with("sin-esperar", script, Some("lento"), None, false, |opts| opts.urls = vec![url]);
    assert_not_hung(&o);
    let r = o.reports();
    assert!(r[0].starts_with("estado Starting"), "las tareas de la pagina corren mientras arranca: {}", r[0]);
    assert!(r[1].starts_with("estado Running") && r[1].contains("colgadas 0"), "{}", r[1]);
    assert!(o.painted("a.png"));
    assert!(magenta(&o, "a.png") > 20_000, "lo dibujado antes de arrancar se ve: {} pixeles", magenta(&o, "a.png"));
}

/// Un dato pedido antes de que arranque el proceso de GPU.
const READ_AT_ONCE: &str = "<!doctype html><canvas id=c width=4 height=4></canvas><script>
const g = document.getElementById('c').getContext('webgl');
g.clearColor(1, 0, 1, 1); g.clear(g.COLOR_BUFFER_BIT);
const p = new Uint8Array(4); g.readPixels(0, 0, 1, 1, g.RGBA, g.UNSIGNED_BYTE, p);
document.title = 'leido ' + p.join();
</script>";

/// `readPixels` si espera al arranque, como en Chrome, y esa espera (mas larga que el plazo de
/// pagina colgada) no es de la pagina: no se la da por colgada.
#[test]
fn a_read_waits_for_a_starting_gpu_process_without_a_hang() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    let url = format!("http://127.0.0.1:{}/", page_server(READ_AT_ONCE, &[]));
    // La pulsacion llega con la pagina parada en la lectura (se espera a que el renderer lo diga):
    // sin confirmarla pasa mas que el plazo.
    let script = "esperar_aviso 300\nclic 400 300\nesperar_titulo leido 300\ntitulo titulo.txt\nesperar 500\ngpu gpu.txt\nsalir\n";
    let o = run_app_with("lectura-lenta", script, Some("lento"), None, false, |opts| {
        opts.urls = vec![url];
        opts.input_hang_timeout = Some(Duration::from_secs(5));
    });
    assert_not_hung(&o);
    let r = o.reports();
    // El magenta leido, con la perturbacion de `readPixels`: 1 como mucho en cada canal.
    let title = std::fs::read_to_string(o.dir.join("titulo.txt")).unwrap_or_default();
    let read: Vec<i32> = title.trim().trim_start_matches("leido ").split(',').filter_map(|v| v.parse().ok()).collect();
    assert!(read.len() == 4 && read.iter().zip([255, 0, 255, 255]).all(|(a, b)| (a - b).abs() <= 1), "{title}");
    assert!(r[0].starts_with("estado Running") && r[0].contains("colgadas 0"), "{}", r[0]);
    assert!(!o.dir.join("perfil").join("gpu-formats").exists(), "con un interruptor de pruebas no se apunta nada");
}

/// Lo que dice la pagina de HEVC y VP9 en Media Source, en el titulo.
const DECODERS: &str = "<!doctype html><script>
const t = ['video/mp4; codecs=\"hvc1.1.6.L93.B0\"', 'video/webm; codecs=\"vp9\"'];
document.title = 'dice ' + t.map(m => MediaSource.isTypeSupported(m) + ':' + document.createElement('video').canPlayType(m)).join(' ');
</script>";

/// La segunda sesion del perfil contesta lo mismo que la primera sin esperar a que arranque su
/// proceso de GPU.
#[test]
fn the_next_session_answers_about_decoders_before_the_gpu_starts() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    let url = format!("http://127.0.0.1:{}/", page_server(DECODERS, &[]));
    let profile = std::env::temp_dir().join(format!("rsmium-gpu-{}-recordado", std::process::id()));
    let _ = std::fs::remove_dir_all(&profile);
    let run = |tag: &str, script: &str, gpu_test: Option<&str>| {
        let (url, profile) = (url.clone(), profile.clone());
        let o = run_app_with(tag, script, gpu_test, None, false, |opts| {
            opts.urls = vec![url];
            opts.profile_dir = Some(profile);
        });
        assert_not_hung(&o);
        let title = std::fs::read_to_string(o.dir.join("titulo.txt")).unwrap_or_default();
        (o.reports(), title.trim().to_string())
    };
    let (_, first) = run("primera", "esperar_gpu 600\nesperar_titulo dice 300\ntitulo titulo.txt\ngpu gpu.txt\nsalir\n", None);
    assert!(first.starts_with("dice "), "{first}");
    let (r, second) = run("segunda", "esperar_titulo dice 300\ntitulo titulo.txt\ngpu gpu.txt\nsalir\n", Some("lento"));
    let _ = std::fs::remove_dir_all(&profile);
    assert!(r[0].starts_with("estado Starting"), "contesta sin esperar al arranque: {}", r[0]);
    assert_eq!(second, first, "y lo mismo que con el arrancado");
}

/// Una pagina que cree lo recordado y abre HEVC, como archivo y por Media Source.
const BELIEVES: &str = "<!doctype html><video id=v muted autoplay></video><video id=w muted autoplay></video><script>
const T = 'video/mp4; codecs=\"hvc1.1.6.L93.B0\"';
const early = MediaSource.isTypeSupported(T), r = {};
const done = (k, x) => { r[k] ??= x; if (r.src && r.mse) document.title = 'fin ' + early + ' ' + r.src + ' ' + r.mse; };
const watch = (e, k) => { e.onerror = () => done(k, 'error' + e.error.code); e.onplaying = () => done(k, 'suena'); };
const v = document.getElementById('v'), w = document.getElementById('w');
watch(v, 'src'); watch(w, 'mse');
v.src = '/v.mp4';
const ms = new MediaSource();
ms.onsourceopen = async () => {
  try { ms.addSourceBuffer(T).appendBuffer(await (await fetch('/f.mp4')).arrayBuffer()); } catch (e) { done('mse', e.name); }
};
w.src = URL.createObjectURL(ms);
</script>";

/// Se recordaba "hay HEVC" y esta vez el proceso de GPU dice que no (otra tarjeta, un controlador
/// roto): los videos de la pagina que lo creyo acaban con su evento de error, y lo recordado no
/// pasa a la siguiente sesion.
#[test]
fn a_remembered_decoder_that_is_gone_ends_in_an_error_and_is_forgotten() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let Some((vendor, _)) = hardware() else {
        omitida("sin GPU de hardware");
        return;
    };
    if !rsm_sys::gpu::Device::create(rsm_sys::gpu::Driver::Hardware, true).is_ok_and(|d| d.supports_hw_codec(rsm_sys::gpu::HwCodec::HevcMain)) {
        omitida("la GPU no decodifica HEVC");
        return;
    }
    const CLIPS: &[(&str, &[u8])] = &[("/v.mp4", include_bytes!("data/hevc-gris-40.mp4")), ("/f.mp4", include_bytes!("data/hevc-gris-frag.mp4"))];
    let url = format!("http://127.0.0.1:{}/", page_server(BELIEVES, CLIPS));
    let profile = std::env::temp_dir().join(format!("rsmium-gpu-{}-perdido", std::process::id()));
    let _ = std::fs::remove_dir_all(&profile);
    let memory = profile.join("gpu-formats");
    // Primera sesion: se aprende que hay HEVC.
    let shared = profile.clone();
    let o = run_app_with("aprende", "esperar_gpu 600\nesperar 500\nsalir\n", None, None, false, |opts| opts.profile_dir = Some(shared));
    assert_not_hung(&o);
    assert!(std::fs::read(&memory).is_ok_and(|d| d.windows(6).any(|w| w == b"hevc=1")), "se apunta lo que hay");
    // Segunda: el proceso de GPU tarda y acaba rechazado.
    let shared = profile.clone();
    let script = "esperar_titulo fin 600\ntitulo titulo.txt\ngpu gpu.txt\nsalir\n";
    let o = run_app_with("sin-ella", script, Some("lento"), Some(vendor), false, |opts| {
        opts.urls = vec![url];
        opts.profile_dir = Some(shared);
    });
    assert_not_hung(&o);
    let title = std::fs::read_to_string(o.dir.join("titulo.txt")).unwrap_or_default();
    let words: Vec<&str> = title.split_whitespace().collect();
    assert!(matches!(words[..], ["fin", "true", a, b] if a.starts_with("error") && b.starts_with("error")), "cada video acaba en error: {title}");
    assert!(o.reports()[0].starts_with("estado Unavailable"), "{}", o.reports()[0]);
    assert!(!memory.exists(), "lo recordado se olvida");
    let _ = std::fs::remove_dir_all(&profile);
}

/// Un arranque lento no es una caida mientras el proceso avance (gasta CPU): con el equipo
/// saturado o el antivirus revisando el binario puede tardar decenas de segundos, y contarlo
/// desactivaria la GPU toda la sesion. Uno que no avanza (duerme) si cuenta. Con el plazo sin
/// avanzar de siempre (15 s): `lento` trabaja 20 s antes de saludar y `dormido` duerme 60 s.
/// Regla 9: antes el plazo de la prueba era de 2 s y, con el equipo cargado, crear el dispositivo
/// tras el saludo ya pasaba 2 s sin gastar CPU (esperando al controlador): se contaba como caida.
#[test]
fn slow_gpu_start_is_not_a_crash_but_a_stuck_one_is() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    // Los topes de estas esperas solo protegen de un cuelgue: con el equipo saturado un arranque
    // sano (o tres que fallan) pasa de los de por omision (180 y 280 s).
    let script = "esperar_gpu 600\ngpu gpu.txt\nsalir\n";
    let o = run_app("lento", script, Some("lento"), None, false);
    assert_not_hung(&o);
    let r = o.reports();
    println!("{r:?}");
    assert!(r[0].contains("Running") && r[0].contains("caidas []"), "lento pero vivo: sin caidas: {}", r[0]);
    let script = "esperar_gpu_desactivada 600\ngpu gpu.txt\nsalir\n";
    let o = run_app_with("dormido", script, Some("dormido"), None, false, count_all_crashes);
    assert_not_hung(&o);
    let r = o.reports();
    println!("{r:?}");
    assert!(r[0].contains("Unavailable") && r[0].contains("no arranco"), "sin avanzar: cuenta como caida: {}", r[0]);
}

/// Uno que no deja de trabajar pero nunca termina de arrancar (perdido en un bucle) si es una
/// caida: el tope es de CPU propia gastada (aqui 2 s en vez de 60 s), no de reloj.
#[test]
fn gpu_start_that_burns_cpu_without_finishing_is_a_crash() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    let script = "esperar_gpu_desactivada\ngpu gpu.txt\nsalir\n";
    let o = run_app_with("vueltas", script, Some("vueltas"), None, false, |opts| opts.gpu_start_cpu = Some(Duration::from_secs(2)));
    assert_not_hung(&o);
    let r = o.reports();
    println!("{r:?}");
    let r = r.first().cloned().unwrap_or_default();
    assert!(r.contains("Unavailable") && r.contains("no arranco"), "gastar CPU sin terminar cuenta como caida: {r}");
}

/// Si se cierra el navegador mientras arranca su proceso de GPU, el arranque se deja y el proceso
/// se termina: esperarlo (`vueltas` no acaba nunca, y aqui sin tope de CPU) lo dejaba vivo, y con
/// el equipo cargado se juntaban decenas ahogandose entre si.
#[test]
fn a_gpu_start_nobody_needs_is_abandoned() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let cfg = GpuConfig {
        enabled: true,
        launch_args: Some(["gpu_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect()),
        launch_env: vec![(rsmium::gpu::ENV_TEST.into(), "vueltas".into())],
        start_cpu_limit: Some(Duration::from_secs(36_000)),
        ..GpuConfig::default()
    };
    // El aviso vive mientras viva el anfitrion, y a este solo lo sujeta ya el hilo que arranca.
    let held = std::sync::Arc::new(());
    let (alive, inside) = (std::sync::Arc::downgrade(&held), held);
    let host = GpuHost::new(
        cfg,
        std::sync::Arc::new(move || {
            let _ = &inside;
        }),
        true,
    );
    // Que haya proceso que abandonar (si no hubiera dado tiempo, se abandona antes de crearlo).
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(host.status(), GpuStatus::Starting);
    drop(host);
    while alive.upgrade().is_some() {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Un proceso de GPU que muere al nacer, sin llegar a saludar (con el equipo saturado el sistema a
/// veces no puede cargarlo: 0xC0000142), no dice nada de la GPU: se relanza sin contarlo como caida.
/// Antes contaba, y tres en cinco minutos desactivaban la GPU toda la sesion.
#[test]
fn gpu_process_that_dies_at_birth_is_relaunched_without_a_crash() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    let o = run_app("nace-muerto", "esperar_gpu\ngpu gpu.txt\nsalir\n", Some("nace-muerto"), None, false);
    assert_not_hung(&o);
    let r = o.reports();
    println!("{r:?}");
    let r = r.first().cloned().unwrap_or_default();
    assert!(r.contains("Running") && r.contains("caidas []"), "relanzado sin caidas: {r}");
}

/// Lo que la pagina pinta semitransparente encima de un video de la GPU (los controles de un
/// reproductor) se mezcla con el fotograma de ahora, nunca con uno viejo que quedo en la memoria
/// de la ventana. El video empieza por software (la ventana aun pinta por GDI, con el fotograma
/// mezclado en la CPU) y pasa a la GPU: la capa al 50 % tiene que seguir oscureciendo el video
/// que hay debajo en cada captura (dentro, la mitad de luz que justo encima).
#[test]
fn translucent_page_over_gpu_video_blends_with_the_current_frame() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = leak_server(clip());
    // Que el video pase a la GPU no es que ya se vea: se espera a que la ventana presente su primer
    // fotograma compuesto. Entre capturas, en vez de una pausa fija (con el equipo cargado podia
    // no haber pasado nada), a que la GPU muestre 9 fotogramas mas (unos 300 ms a 30 fps): cada
    // captura es de otro fotograma.
    let mut script = String::from("esperar_gpu\nesperar_video_gpu 1\nesperar_video_compuesto\nesperar_fotogramas_gpu 3\n");
    for i in 0..12 {
        script.push_str(&format!("esperar_fotogramas_gpu 9\ncapturar c{i}.png\n"));
    }
    script.push_str("gpu gpu.txt\nsalir\n");
    let dir = std::env::temp_dir().join(format!("rsmium-gpu-{}-capa", std::process::id()));
    // Lo que dejo una prueba fallida de otro proceso con el mismo numero no cuenta.
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(dir.join("guion.txt"), &script).unwrap();
    let opts = Options {
        profile_dir: Some(dir.join("perfil")),
        custom_profile: true,
        test_script: Some(dir.join("guion.txt")),
        window_size: Some((900, 600)),
        child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
        urls: vec![format!("http://127.0.0.1:{port}/capa")],
        ..Options::default()
    };
    let _g = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let t = Instant::now();
    let code = rsmium::app::run(opts, Instant::now());
    let o = Outcome { dir, code, elapsed: t.elapsed() };
    drop(_g);
    assert_not_hung(&o);
    let r = o.reports();
    assert!(r[0].contains("videos_gpu 1"), "el video se compone en la GPU: {}", r[0]);
    let limits = rsm_image::Limits { max_pixels: 1 << 26, max_bytes: 1 << 28, max_dimension: 1 << 14 };
    let mut bad = Vec::new();
    for i in 0..12 {
        let name = format!("c{i}.png");
        let img = rsm_image::decode(&std::fs::read(o.dir.join(&name)).unwrap(), &limits).unwrap();
        // El video mide 640 DIP, empieza en x = 20 del contenido (que va de lado a lado) y en la
        // primera fila no blanca bajo la barra; la capa, 280 filas mas abajo, de x = 220 a 340. La
        // escala de la captura sale del ancho del video (con la pantalla al 200 %, el doble).
        let px = |x: usize, y: usize| img.rgba[(y * img.width as usize + x) * 4 + 1];
        let width = img.width as usize;
        let start = dip(img.width, 100);
        let Some(top) = (start..img.height as usize / 2).find(|&y| px(width / 4, y) < 230 && px(width / 4, y + 1) < 230) else {
            bad.push((name, "no se encuentra la caja del video".to_string()));
            continue;
        };
        let left = (0..width).find(|&x| px(x, top + 1) < 230).unwrap_or(0);
        let right = (left..width).find(|&x| px(x, top + 1) >= 230).unwrap_or(width);
        let at = |v: usize| (v * (right - left) + 320) / 640;
        if top + at(330) >= img.height as usize {
            bad.push((name, format!("la caja del video no cabe: {left}..{right} desde {top}")));
            continue;
        }
        let x = left + at(260);
        let (inside, above) = (u32::from(px(x, top + at(305))), u32::from(px(x, top + at(270))));
        // Encima tiene que haber video (los grises de [`clip`]): una ventana en blanco o en negro
        // no vale.
        if !(40..=220).contains(&above) || inside.abs_diff(above / 2) > 14 {
            bad.push((name, format!("dentro {inside}, encima {above}")));
        }
    }
    assert!(bad.is_empty(), "la capa semitransparente no oscurece el fotograma de ahora: {bad:?} (capturas en {})", o.dir.display());
}

/// Cuando el guion pone `window.parar`, para el video en un tramo de gris claro y conocido; con
/// un clic lo pone a pantalla completa. No antes: un video parado por software no pasa a la GPU
/// hasta que vuelve a reproducirse, y arrancar su proceso puede tardar mas que ese tramo.
/// Al parar salta a donde esta: `esperar_videos_quietos` espera entonces a la imagen de ese
/// instante. Con el equipo cargado el decodificador va por detras del reloj y, sin el salto, la
/// captura podia mostrar la de un segundo antes.
const FULL_SCRIPT: &str = "
const v = document.querySelector('video');
v.onclick = () => v.requestFullscreen().then(() => document.title = 'dentro');
const iv = setInterval(() => { if (window.parar && v.currentTime > 2.2 && v.currentTime < 3.5) { clearInterval(iv); v.pause(); v.currentTime = v.currentTime; document.title = 'listo'; } }, 20);
";

/// El aviso de pantalla completa queda encima de un video que compone el proceso de GPU debajo
/// de la ventana: la ventana solo se deja transparente donde no esta el aviso. La pantalla
/// completa de una prueba no tapa la del equipo (la ventana no cambia de tamano).
#[test]
fn fullscreen_notice_stays_above_a_gpu_video() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = video_server_with(clip(), FULL_SCRIPT);
    // Se para con el video ya mostrado por la GPU. El reloj de los avisos se para antes de
    // entrar: el aviso sigue a la vista hasta la captura, tarde lo que tarde.
    let script = "esperar_gpu
esperar_video_gpu 1
esperar_video_compuesto
esperar_fotogramas_gpu 3
js window.parar = true
esperar_titulo listo 180
reloj 0
clic 300 200
esperar_titulo dentro 180
esperar_videos_quietos
esperar_video_gpu 1
esperar_video_compuesto
capturar a.png
gpu gpu.txt
pantalla pantalla.txt
salir
";
    let url = format!("http://127.0.0.1:{port}/");
    let o = run_app_with("aviso", script, None, None, false, |opts| opts.urls = vec![url]);
    assert_not_hung(&o);
    let r = o.reports();
    assert!(r[0].contains("videos_gpu 1") && r[0].contains("ventana 0 normal gpu "), "el video se compone en la GPU: {}", r[0]);
    let screen = std::fs::read_to_string(o.dir.join("pantalla.txt")).unwrap_or_default();
    assert!(screen.starts_with("pagina http://127.0.0.1") && screen.contains(" con_aviso sin_barras"), "{screen}");
    let limits = rsm_image::Limits { max_pixels: 1 << 26, max_bytes: 1 << 28, max_dimension: 1 << 14 };
    let img = rsm_image::decode(&std::fs::read(o.dir.join("a.png")).unwrap(), &limits).unwrap();
    let w = img.width as usize;
    let px = |x: usize, y: usize| <[u8; 3]>::try_from(&img.rgba[(y * w + x) * 4..][..3]).unwrap();
    // El fondo del aviso (opaco, #202124): filas de arriba con un buen tramo de ese color.
    let box_color = |p: [u8; 3]| p[0].abs_diff(0x20) <= 3 && p[1].abs_diff(0x21) <= 3 && p[2].abs_diff(0x24) <= 3;
    let at = |v| dip(img.width, v);
    let rows: Vec<usize> = (0..at(140)).filter(|&y| (0..w).filter(|&x| box_color(px(x, y))).count() > at(150)).collect();
    assert!(rows.len() >= 10, "no se ve el aviso: filas {rows:?} ({})", o.dir.display());
    let (first, last) = (rows[0], rows[rows.len() - 1]);
    // Con su texto, en blanco.
    assert!((first..=last).any(|y| (w / 4..w * 3 / 4).any(|x| px(x, y).iter().all(|&c| c > 220))), "aviso sin texto ({})", o.dir.display());
    // Y el video, gris claro, a sus lados y debajo: el aviso esta encima de el. El video, con sus
    // bandas negras, empieza por dentro de las filas del aviso.
    let low = last - at(4);
    for (x, y) in [(at(20), low), (w - at(20), low), (w / 2, last + at(40))] {
        let p = px(x, y);
        assert!((120..=220).contains(&p[1]) && p[0].abs_diff(p[1]) <= 12, "no hay video en ({x}, {y}): {p:?} ({})", o.dir.display());
    }
    // Junto a la caja, el video tal cual: sin restos de otra cosa alrededor del aviso.
    let left = (0..w).find(|&x| box_color(px(x, low))).unwrap();
    for (near, far) in [((left - at(6), low), (left - at(40), low)), ((w / 2, last + at(6)), (w / 2, last + at(40)))] {
        let (a, b) = (px(near.0, near.1), px(far.0, far.1));
        assert!(a[1].abs_diff(b[1]) <= 8, "junto al aviso, en {near:?}, {a:?}; video {b:?} ({})", o.dir.display());
    }
    // Tambien las esquinas de abajo de su caja, fuera del borde redondeado (antes quedaba alli la
    // pagina en memoria: otro fotograma, o negro). Los lados de la caja se miran a media altura,
    // donde alrededor hay banda negra; el pie, por el centro.
    let mid = (first + last) / 2;
    let lit = |x: usize| px(x, mid)[1] > 16;
    let (west, east) = ((0..w).find(|&x| lit(x)).unwrap(), (0..w).rfind(|&x| lit(x)).unwrap());
    let foot = (last..last + at(8)).rfind(|&y| px(w / 2, y)[1].abs_diff(px(at(20), y)[1]) > 8).unwrap_or(last) - 1;
    for (corner, side) in [(west + 1, west - at(6)), (east - 1, east + at(6))] {
        let (a, b) = (px(corner, foot), px(side, foot));
        assert!(a[1].abs_diff(b[1]) <= 8, "esquina del aviso en ({corner}, {foot}), {a:?}; video {b:?} ({})", o.dir.display());
    }
}

// ---------------------------------------------------------------------------------------
// Media Source Extensions: cambio de calidad a mitad (como YouTube)
// ---------------------------------------------------------------------------------------

/// Grises de cada calidad: la baja en franjas verticales, la alta en franjas horizontales. Un
/// fotograma decodificado con los SPS/PPS de la otra calidad no cuadra con ninguna.
const LOW_BANDS: [u8; 4] = [40, 90, 140, 190];
const HIGH_BANDS: [u8; 4] = [60, 110, 160, 210];

/// MP4 fragmentado de 2 s (30 fps, sin audio) con su patron de franjas.
fn quality(width: u32, height: u32, vertical: bool) -> Vec<u8> {
    use rsm_sys::media::{MediaWriter, TICKS_PER_SECOND};
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("rsmium-gpu-calidad-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v.mp4");
    let mut w = MediaWriter::create_fragmented(&path).unwrap();
    let v = w.add_h264(width, height, 30, 1_000_000).unwrap();
    let (wu, hu) = (width as usize, height as usize);
    let mut frame = vec![128u8; wu * hu * 3 / 2];
    for (i, p) in frame[..wu * hu].iter_mut().enumerate() {
        *p = if vertical { LOW_BANDS[(i % wu) * 4 / wu] } else { HIGH_BANDS[(i / wu) * 4 / hu] };
    }
    let dur = TICKS_PER_SECOND / 30;
    for f in 0..60u32 {
        w.write(v, &frame, i64::from(f) * dur, dur).unwrap();
    }
    w.finish().unwrap();
    let data = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    data
}

/// Pagina que anade la calidad baja (0-2 s) y, por delante, la alta (2-4 s) con otro segmento de
/// inicializacion, y mira cada fotograma que se ve (al empezar, reproduciendo y tras saltar). Sin
/// plazos propios: deja en el titulo por donde va y la prueba solo se rinde si deja de avanzar.
const QUALITY_PAGE: &str = "<!doctype html><body style='margin:0'><video muted width=640 height=360></video><script>
const LA = [40, 90, 140, 190], LB = [60, 110, 160, 210], XS = [4, 12, 20, 28], YS = [2, 7, 11, 16];
const lv = y => ((y - 16) * 298 + 128) >> 8;
const v = document.querySelector('video'), c = document.createElement('canvas'); c.width = 32; c.height = 18;
const g = c.getContext('2d', { willReadFrequently: true });
const sleep = ms => new Promise(r => setTimeout(r, ms));
const when = n => new Promise(r => v.addEventListener(n, r, { once: true }));
const step = t => { t = 'avance ' + t; if (document.title != t) document.title = t; };
function kind() {
  g.drawImage(v, 0, 0, 32, 18); const d = g.getImageData(0, 0, 32, 18).data; let a = true, b = true; const px = [];
  for (let j = 0; j < 4; j++) for (let i = 0; i < 4; i++) {
    const y = d[(YS[j] * 32 + XS[i]) * 4 + 1]; px.push(y);
    if (Math.abs(y - lv(LA[i])) > 14) a = false;
    if (Math.abs(y - lv(LB[j])) > 14) b = false;
  }
  // Sin pixeles: el fotograma aun no se puede leer (en la GPU tarda un poco mas que en verse).
  return a ? 'a' : b ? 'b' : px.every(y => y == 0) ? 'n' : 'x' + px.join('.');
}
(async () => {
  const bad = [], seen = new Set();
  const look = () => { if (v.readyState < 2) return; const k = kind(); if (k == 'n') return; seen.add(k[0]); if (k[0] == 'x' && bad.length < 6) bad.push(v.currentTime.toFixed(2) + ':' + k); step('viendo ' + v.currentTime.toFixed(1) + ' ' + k[0]); };
  try {
    const ms = new MediaSource(); v.src = URL.createObjectURL(ms);
    await new Promise(r => ms.addEventListener('sourceopen', r, { once: true })); step('abierto');
    const sb = ms.addSourceBuffer('video/mp4; codecs=\"avc1.42E01E\"');
    const add = async (u, off) => { sb.timestampOffset = off; sb.appendBuffer(await (await fetch(u)).arrayBuffer()); await new Promise(r => sb.addEventListener('updateend', r, { once: true })); };
    await add('/baja.mp4', 0); step('baja'); await add('/alta.mp4', 2); step('alta'); ms.endOfStream();
    let first = 'n';
    for (; first == 'n'; await sleep(20)) if (v.readyState >= 2) first = kind();
    step('inicio ' + first); look();
    const iv = setInterval(look, 30); await v.play(); await when('ended'); clearInterval(iv);
    const at = async (t, want) => {
      v.currentTime = t; await when('seeked'); step('saltado ' + t); let k;
      do { await sleep(40); k = kind(); if (k[0] == 'x' && bad.length < 6) bad.push('salto ' + t + ':' + k); step('salto ' + t + ' ' + k); } while (k != want);
      return k;
    };
    const s3 = await at(3, 'b'), s1 = await at(1, 'a'), s35 = await at(3.5, 'b');
    document.title = 'mse: inicio ' + first + ' vistos ' + [...seen].sort().join('') + ' saltos ' + s3 + s1 + s35 + ' malos ' + bad.join(',') + ' fin';
  } catch (e) { document.title = 'mse: excepcion ' + e; }
})();
</script></body>";

/// Servidor de [`mse_quality_switch_decodes_each_part_with_its_own_parameters`].
fn quality_server(low: Vec<u8>, high: Vec<u8>) -> u16 {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let files = std::sync::Arc::new((low, high));
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let files = files.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                let (ct, body): (&str, &[u8]) = match req.split_whitespace().nth(1).unwrap_or("/") {
                    "/baja.mp4" => ("video/mp4", &files.0),
                    "/alta.mp4" => ("video/mp4", &files.1),
                    _ => ("text/html; charset=utf-8", QUALITY_PAGE.as_bytes()),
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body));
            });
        }
    });
    port
}

/// YouTube empieza en una calidad y, mientras reproduce, anade por delante otra con su propio
/// segmento de inicializacion (otro tamano y otros SPS/PPS). Cada fotograma se decodifica con
/// los parametros de su calidad: nada de imagen rota ni al empezar, ni al pasar de una a otra, ni
/// tras saltar adelante y atras por las dos. Con el proceso de GPU (DXVA) y sin el.
#[test]
fn mse_quality_switch_decodes_each_part_with_its_own_parameters() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = quality_server(quality(320, 180, true), quality(640, 360, false));
    let mut failed = Vec::new();
    for no_gpu in [false, true] {
        let tag = if no_gpu { "calidad-sin-gpu" } else { "calidad" };
        let wait_gpu = if no_gpu { "" } else { "esperar_gpu\n" };
        let script = format!("{wait_gpu}navegar http://127.0.0.1:{port}/\nesperar_titulo mse: 120 avance\ntitulo titulos.txt\ngpu gpu.txt\nsalir\n");
        let dir = std::env::temp_dir().join(format!("rsmium-gpu-{}-{tag}", std::process::id()));
        // Lo que dejo una prueba fallida de otro proceso con el mismo numero no cuenta.
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("guion.txt"), script).unwrap();
        let opts = Options {
            profile_dir: Some(dir.join("perfil")),
            custom_profile: true,
            test_script: Some(dir.join("guion.txt")),
            window_size: Some((900, 600)),
            no_gpu,
            child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
            urls: vec!["rsm://ajustes/".into()],
            ..Options::default()
        };
        let _g = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
        let t = Instant::now();
        let code = rsmium::app::run(opts, Instant::now());
        let o = Outcome { dir, code, elapsed: t.elapsed() };
        drop(_g);
        let title = std::fs::read_to_string(o.dir.join("titulos.txt")).unwrap_or_default();
        println!("{tag}: {title} {:?}", o.reports());
        // El titulo junta los espacios: sin fotogramas malos, «malos fin».
        if o.code != 0 || !title.starts_with("mse: inicio a vistos ab saltos bab malos fin") {
            failed.push(format!("{tag} ({}): {title}", o.code));
        }
        // Con GPU de hardware, las dos calidades pasan por el proceso de GPU.
        let r = o.reports();
        if !no_gpu && hardware().is_some() && !r.first().is_some_and(|r| r.contains("videos_gpu 1") && counters(r)[1] > 100) {
            failed.push(format!("{tag}: no se decodifico en la GPU: {r:?}"));
        }
    }
    assert!(failed.is_empty(), "cada calidad con sus parametros: {failed:#?}");
}

/// Audio AAC fragmentado de `seconds` s, en silencio (nada que oir aunque se abriera un dispositivo).
fn silent_aac(seconds: u32) -> Vec<u8> {
    use rsm_sys::media::{MediaWriter, TICKS_PER_SECOND};
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("rsmium-gpu-aac-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.mp4");
    let mut w = MediaWriter::create_fragmented(&path).unwrap();
    let a = w.add_aac(48_000, 2).unwrap();
    let chunk = vec![0u8; 4800 * 4];
    let dur = TICKS_PER_SECOND / 10;
    for i in 0..seconds * 10 {
        w.write(a, &chunk, i64::from(i) * dur, dur).unwrap();
    }
    w.finish().unwrap();
    let data = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    data
}

/// Pagina con audio de 4 s y solo los 2 primeros segundos de video: el reloj tiene que pararse
/// al acabarse la imagen (`waiting`), como en Chrome justo en su final (2 s, no antes: se espera
/// a que llegue, sin plazo que dependa de la carga) y seguir cuando llega el resto.
const SHORT_VIDEO_PAGE: &str = "<!doctype html><body style='margin:0'><video muted width=640 height=360></video><script>
const v = document.querySelector('video'), sleep = ms => new Promise(r => setTimeout(r, ms));
(async () => {
  try {
    const ms = new MediaSource(); v.src = URL.createObjectURL(ms);
    await new Promise(r => ms.addEventListener('sourceopen', r, { once: true }));
    const sv = ms.addSourceBuffer('video/mp4; codecs=\"avc1.42E01E\"'), sa = ms.addSourceBuffer('audio/mp4; codecs=\"mp4a.40.2\"');
    const add = async (sb, u, off) => { sb.timestampOffset = off; sb.appendBuffer(await (await fetch(u)).arrayBuffer()); await new Promise(r => sb.addEventListener('updateend', r, { once: true })); };
    await add(sv, '/baja.mp4', 0); await add(sa, '/audio.mp4', 0);
    let waited = false; v.addEventListener('waiting', () => { if (v.currentTime > 1) waited = true; });
    // Sin plazo propio: lo que avanza queda en el titulo y el guion solo corta si deja de cambiar.
    // Un equipo sin GPU y cargado decodifica a pocos fotogramas por segundo, y el final llega mucho
    // despues de que el reloj (que sigue al sonido) alcance la duracion.
    const progress = () => 'avance ' + [v.currentTime.toFixed(2), v.readyState, v.getVideoPlaybackQuality().totalVideoFrames];
    const until = async done => { while (!done() && !v.error) { document.title = progress(); await sleep(100); } };
    await v.play();
    // Si el reloj pasa de la imagen que hay, ya no va a esperar: se sigue y el titulo lo cuenta.
    await until(() => (waited && v.currentTime >= 1.9) || v.currentTime > 2.5);
    const at = v.currentTime; await sleep(1000); const later = v.currentTime;
    await add(sv, '/alta.mp4', 2); ms.endOfStream();
    await until(() => v.ended);
    const b = v.buffered, ranges = [...Array(b.length).keys()].map(i => b.start(i).toFixed(2) + '-' + b.end(i).toFixed(2)).join(' ');
    // Lo de detras de «fin» explica un fallo: tiempos, estado y lo almacenado.
    document.title = 'mse: espera ' + waited + ' ' + (at >= 1.9 && at <= 2.1) + ' ' + (later <= 2.1) + ' fin ' + v.ended + ' | ' + [at, later, v.currentTime].map(t => t.toFixed(2)) + ' rs ' + v.readyState + ' [' + ranges + '] ' + (v.error ? 'error ' + v.error.code : '');
  } catch (e) { document.title = 'mse: excepcion ' + e; }
})();
</script></body>";

/// Media Source Extensions con el audio por delante del video: como Chrome, el reloj se para
/// al final de la imagen que hay (y la pagina recibe `waiting`) en vez de seguir solo con el
/// sonido mas alla de `buffered`; al anadir el resto, sigue hasta el final.
#[test]
fn mse_clock_waits_for_video_when_audio_runs_ahead() {
    use std::io::{Read, Write};
    if sandbox::is_sandboxed_child() {
        return;
    }
    let files = std::sync::Arc::new((quality(320, 180, true), quality(640, 360, false), silent_aac(4)));
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let files = files.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                let (ct, body): (&str, &[u8]) = match req.split_whitespace().nth(1).unwrap_or("/") {
                    "/baja.mp4" => ("video/mp4", &files.0),
                    "/alta.mp4" => ("video/mp4", &files.1),
                    "/audio.mp4" => ("audio/mp4", &files.2),
                    _ => ("text/html; charset=utf-8", SHORT_VIDEO_PAGE.as_bytes()),
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body));
            });
        }
    });
    let dir = std::env::temp_dir().join(format!("rsmium-gpu-{}-mse-espera", std::process::id()));
    // Lo que dejo una prueba fallida de otro proceso con el mismo numero no cuenta.
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(dir.join("guion.txt"), format!("navegar http://127.0.0.1:{port}/\nesperar_titulo mse: 120 avance\ntitulo titulos.txt\nsalir\n")).unwrap();
    let opts = Options {
        profile_dir: Some(dir.join("perfil")),
        custom_profile: true,
        test_script: Some(dir.join("guion.txt")),
        window_size: Some((900, 600)),
        child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
        urls: vec!["rsm://ajustes/".into()],
        ..Options::default()
    };
    let _g = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let t = Instant::now();
    let code = rsmium::app::run(opts, Instant::now());
    let o = Outcome { dir, code, elapsed: t.elapsed() };
    drop(_g);
    let title = std::fs::read_to_string(o.dir.join("titulos.txt")).unwrap_or_default();
    assert_eq!(o.code, 0);
    assert!(title.starts_with("mse: espera true true true fin true"), "el reloj espera a la imagen: {title}");
}

/// MP4 de 1,9 s a 10 fps con un solo fotograma clave (el codificador pone uno cada 2 s), como las
/// animaciones de Apple (que se ven a un cuarto de velocidad): cada 0,4 s, un gris, con franjas de 40 pixeles que se invierten en cada
/// fotograma (sin su referencia, un fotograma P no sale bien).
fn one_keyframe_clip() -> Vec<u8> {
    use rsm_sys::media::{MediaWriter, TICKS_PER_SECOND};
    let dir = std::env::temp_dir().join(format!("rsmium-gpu-clave-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v.mp4");
    let mut w = MediaWriter::create(&path).unwrap();
    let v = w.add_h264(640, 360, 10, 1_000_000).unwrap();
    let dur = TICKS_PER_SECOND / 10;
    for f in 0..19u32 {
        let base = 40 + (f / 4) * 20;
        let mut frame: Vec<u8> = (0..640 * 360).map(|i| (base + if ((i % 640) / 40 + f as usize).is_multiple_of(2) { 0 } else { 60 }) as u8).collect();
        frame.resize(640 * 360 * 3 / 2, 128);
        w.write(v, &frame, i64::from(f) * dur, dur).unwrap();
    }
    w.finish().unwrap();
    let data = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    data
}

/// A un cuarto de velocidad, mira el video cada 50 ms desde que se gira: gris del tramo en curso
/// (o del de al lado), hasta el ultimo tramo y sin saltos del reloj. La pagina no sabe cuando lo gira la prueba: lo ve en
/// el estilo. Un salto es que el reloj avance mas de 0,3 s por encima de lo que toca por el tiempo
/// pasado: con el equipo cargado el temporizador de la pagina puede tardar segundos en volver, y
/// entonces el reloj avanzo con razon.
const ROTATE_SCRIPT: &str = "
const v = document.querySelector('video'); v.playbackRate = 0.25; const c = document.createElement('canvas'); c.width = 64; c.height = 36;
const g = c.getContext('2d', { willReadFrequently: true });
let good = 0, bad = 0, jumps = 0, last = -1, lastAt = 0, reached = 0;
const timer = setInterval(() => {
  if (!v.style.transform) return;
  const t = v.currentTime, at = performance.now();
  if (last >= 0 && t - last - 0.25 * (at - lastAt) / 1000 > 0.3) jumps++;
  last = t; lastAt = at;
  // Dos franjas vecinas (4 pixeles cada una en el lienzo): una con el gris del segundo y otra 60 mas.
  g.drawImage(v, 0, 0, 64, 36); const d = g.getImageData(0, 18, 64, 1).data; const a = d[2 * 4 + 1], b = d[6 * 4 + 1];
  const lv = y => ((y - 16) * 298 + 128) >> 8, near = (x, y) => Math.abs(x - lv(y)) <= 14;
  const s = Math.min(4, Math.floor(t / 0.4)); let ok = false;
  for (const k of [s - 1, s, s + 1]) { const base = 40 + k * 20; if (k >= 0 && k <= 4 && ((near(a, base) && near(b, base + 60)) || (near(b, base) && near(a, base + 60)))) ok = true; }
  if (ok) { good++; reached = Math.max(reached, t); } else bad++;
}, 50);
v.addEventListener('ended', () => { clearInterval(timer); document.title = 'gpu: bien ' + (good >= 10) + ' hasta el final ' + (reached >= 1.5) + ' saltos ' + jumps + ' girado ' + !!v.style.transform + ' (' + good + '/' + bad + ')'; });
";

/// Un video que empieza en la GPU y deja de componerse alli (dentro de un giro) pasa a software.
/// Si no le queda ningun fotograma clave por delante (uno solo al principio), vuelve al anterior
/// y decodifica sin mostrar hasta el instante actual: la imagen sigue y el reloj no salta.
#[test]
fn gpu_to_software_without_a_keyframe_ahead_keeps_playing() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    let clip = one_keyframe_clip();
    // Que de verdad tenga un solo fotograma clave: la tabla `stss` con una entrada.
    let stss = clip.windows(4).position(|w| w == b"stss").expect("sin tabla de fotogramas clave");
    let keys = u32::from_be_bytes(clip[stss + 8..stss + 12].try_into().unwrap());
    let first: Vec<u32> = (0..keys.min(8) as usize).map(|i| u32::from_be_bytes(clip[stss + 12 + i * 4..stss + 16 + i * 4].try_into().unwrap())).collect();
    assert_eq!(keys, 1, "el clip debe tener un solo fotograma clave: {first:?}");
    let port = video_server_with(clip, ROTATE_SCRIPT);
    let script = format!(
        "esperar_gpu\nnavegar http://127.0.0.1:{port}/\nesperar_video_gpu 1\njs document.querySelector('video').loop = false, document.querySelector('video').style.transform = 'rotate(1deg)'\nesperar_video_gpu 0 60\ngpu gpu.txt\nesperar_titulo gpu: 60\ntitulo titulos.txt\nsalir\n"
    );
    let dir = std::env::temp_dir().join(format!("rsmium-gpu-{}-clave", std::process::id()));
    // Lo que dejo una prueba fallida de otro proceso con el mismo numero no cuenta.
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(dir.join("guion.txt"), script).unwrap();
    let opts = Options {
        profile_dir: Some(dir.join("perfil")),
        custom_profile: true,
        test_script: Some(dir.join("guion.txt")),
        window_size: Some((900, 600)),
        child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
        urls: vec!["rsm://ajustes/".into()],
        ..Options::default()
    };
    let _g = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let t = Instant::now();
    let code = rsmium::app::run(opts, Instant::now());
    let o = Outcome { dir, code, elapsed: t.elapsed() };
    drop(_g);
    let title = std::fs::read_to_string(o.dir.join("titulos.txt")).unwrap_or_default();
    println!("{title} {:?}", o.reports());
    assert_eq!(o.code, 0);
    assert!(o.reports().first().is_some_and(|r| r.contains("videos_gpu 0")), "girado, por software: {:?}", o.reports());
    assert!(title.starts_with("gpu: bien true hasta el final true saltos 0 girado true"), "la imagen sigue tras pasar a software: {title}");
}

/// Vuelve a poner desde el principio un video que ya termino (para `repetir_hasta_vaciado`).
const REPLAY: &str = "{ const x = document.querySelector('video'); if (x.ended) { document.title = 'avance'; x.currentTime = 0; x.play(); } }";

/// Un proceso de GPU que contesta al latido pero no al vaciado del final de un video dejaria al
/// reproductor esperando para siempre (sin plazo de reloj): el navegador lleva la cuenta de las
/// respuestas de video que debe (tambien las de los vaciados) y, al llegar un latido que las deja
/// atras, lo expulsa. El video sigue y llega al final (sin volver atras: ya se habia leido todo, y
/// saltar al final de nuevo daba un error del video).
#[test]
fn gpu_that_leaves_a_drain_unanswered_is_expelled_and_the_video_ends() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = video_server(clip());
    let script = format!(
        "esperar_gpu\nnavegar http://127.0.0.1:{port}/\nesperar_video_gpu 1\njs {{ const x = document.querySelector('video'); x.loop = false; x.addEventListener('ended', () => document.title = 'fin: terminado'); x.addEventListener('error', () => document.title = 'fin: error ' + x.error.code + ' ' + x.error.message); setInterval(() => {{ if (!document.title.startsWith('fin:')) document.title = 'avance ' + x.currentTime.toFixed(1) + ' ' + x.readyState + ' ' + x.paused; }}, 200); }}\nrepetir_hasta_vaciado {REPLAY}\nesperar_titulo fin: 60 avance\ntitulo titulos.txt\nesperar_caida deja sin respuesta a WebGL o al video\ngpu gpu.txt\nsalir\n"
    );
    let o = run_app("vaciado-mudo", &script, Some("vaciado-mudo"), None, false);
    assert_not_hung(&o);
    let title = std::fs::read_to_string(o.dir.join("titulos.txt")).unwrap_or_default();
    let r = o.reports();
    println!("{title} {r:?}");
    assert!(title.starts_with("fin: terminado"), "el video llega al final: {title}");
    let r = r.first().cloned().unwrap_or_default();
    assert!(r.contains("deja sin respuesta a WebGL o al video"), "expulsado por el vaciado sin respuesta: {r}");
}

/// Un proceso de GPU que se cuelga al recibir el vaciado del final deja de presentar: la ventana
/// vuelve a GDI (2 s sin presentar) y el video pasa a software con todo leido y el reloj ya en el
/// final. Lo que retenia la GPU se pierde y no hay adonde volver (el sistema no deja saltar al
/// final): el video termina, sin error. Antes acababa en error 3.
#[test]
fn gpu_that_hangs_at_the_final_drain_lets_the_video_end() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = video_server(clip());
    let script = format!(
        "esperar_gpu\nnavegar http://127.0.0.1:{port}/\nesperar_video_gpu 1\njs {{ const x = document.querySelector('video'); x.loop = false; x.addEventListener('ended', () => document.title = 'fin: terminado ' + x.currentTime.toFixed(2) + ' ' + x.duration.toFixed(2)); x.addEventListener('error', () => document.title = 'fin: error ' + x.error.code + ' ' + x.error.message); setInterval(() => {{ if (!document.title.startsWith('fin:')) document.title = 'avance ' + x.currentTime.toFixed(1) + ' ' + x.readyState + ' ' + x.paused; }}, 200); }}\nrepetir_hasta_vaciado {REPLAY}\nesperar_titulo fin: 60 avance\ntitulo titulos.txt\ngpu gpu.txt\nesperar_caida no responde\ngpu gpu.txt\nsalir\n"
    );
    let o = run_app("colgado-al-vaciar", &script, Some("colgado-al-vaciar"), None, false);
    assert_not_hung(&o);
    let title = std::fs::read_to_string(o.dir.join("titulos.txt")).unwrap_or_default();
    let r = o.reports();
    println!("{title} {r:?}");
    assert!(title.starts_with("fin: terminado"), "el video llega al final: {title}");
    // El proceso que recibio el vaciado se colgo de verdad: el latido lo expulsa.
    assert!(r.last().is_some_and(|r| r.contains("no responde")), "expulsado por colgado: {r:?}");
    let r = r.first().cloned().unwrap_or_default();
    assert!(r.contains("videos_gpu 0"), "el video dejo la GPU: {r}");
}

/// Un video que deja de componerse en la GPU (aqui, girado; con el equipo cargado basta un rato
/// sin presentar) pasa a software, y al volver a componerse vuelve a la GPU en su siguiente
/// fotograma clave.
#[test]
fn video_returns_to_the_gpu_after_falling_to_software() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        omitida("sin GPU de hardware");
        return;
    }
    let port = video_server(clip());
    let v = "document.querySelector('video').style.transform";
    let script = format!(
        "esperar_gpu\nnavegar http://127.0.0.1:{port}/\nesperar_video_gpu 1\njs {v} = 'rotate(1deg)'\nesperar_video_gpu 0 60\ngpu gpu.txt\njs {v} = ''\nesperar_video_gpu 1 60\ngpu gpu.txt\nsalir\n"
    );
    let dir = std::env::temp_dir().join(format!("rsmium-gpu-{}-vuelta", std::process::id()));
    // Lo que dejo una prueba fallida de otro proceso con el mismo numero no cuenta.
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(dir.join("guion.txt"), script).unwrap();
    let opts = Options {
        profile_dir: Some(dir.join("perfil")),
        custom_profile: true,
        test_script: Some(dir.join("guion.txt")),
        window_size: Some((900, 600)),
        child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
        urls: vec!["rsm://ajustes/".into()],
        ..Options::default()
    };
    let _g = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let t = Instant::now();
    let code = rsmium::app::run(opts, Instant::now());
    let o = Outcome { dir, code, elapsed: t.elapsed() };
    drop(_g);
    assert_eq!(o.code, 0);
    let r = o.reports();
    println!("{r:?}");
    assert_eq!(r.len(), 2);
    assert!(r[0].contains("videos_gpu 0"), "girado, por software: {}", r[0]);
    assert!(r[1].contains("videos_gpu 1"), "de nuevo sin girar, vuelve a la GPU: {}", r[1]);
}

/// Servidor de una pagina que mete `/v.webm` en un `SourceBuffer` de `video/webm; codecs="vp9"`
/// y pone en el titulo como acaba. Pregunta `isTypeSupported` nada mas cargar: como en Chrome,
/// la respuesta espera a que el navegador sepa que decodifica el proceso de GPU.
fn vp9_mse_server(webm: Vec<u8>) -> u16 {
    use std::io::{Read, Write};
    const PAGE: &str = r#"<!doctype html><body style='margin:0'><video muted autoplay width=320 height=240></video><script>
const v = document.querySelector('video'), type = 'video/webm; codecs="vp9"';
const end = (t) => { const q = v.getVideoPlaybackQuality(); document.title = t + ' ' + q.totalVideoFrames + ' ' + v.videoWidth + 'x' + v.videoHeight; };
v.onerror = () => end('error ' + v.error.message);
v.onended = () => end('fin');
const go = () => {
  if (!MediaSource.isTypeSupported(type)) return end('no admitido');
  const ms = new MediaSource();
  v.src = URL.createObjectURL(ms);
  ms.onsourceopen = async () => {
    const sb = ms.addSourceBuffer(type);
    sb.appendBuffer(await (await fetch('/v.webm')).arrayBuffer());
    sb.onupdateend = () => ms.endOfStream();
  };
};
go();
</script>"#;
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let webm = std::sync::Arc::new(webm);
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let webm = webm.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let video = String::from_utf8_lossy(&buf).split_whitespace().nth(1) == Some("/v.webm");
                let (ct, body) = if video { ("video/webm", &webm[..]) } else { ("text/html; charset=utf-8", PAGE.as_bytes()) };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body));
            });
        }
    });
    port
}

/// VP9 en Media Source Extensions: se decodifica en el proceso de GPU con el analizador propio,
/// tambien en incognito (en el suyo); en un tamano que el controlador no decodifica (66x66 en
/// una RTX 2060) sigue por el VP9 propio por software, e `isTypeSupported` espera al proceso de
/// GPU aunque arranque tarde. Con los vectores oficiales de `RSM_VP9_VECTORES`, como
/// `vp9_dxva_official_vectors`.
#[test]
fn vp9_mse_plays_on_gpu_and_falls_back_to_software() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let Ok(dir) = std::env::var("RSM_VP9_VECTORES") else {
        omitida("sin RSM_VP9_VECTORES");
        return;
    };
    if !rsm_sys::gpu::Device::create(rsm_sys::gpu::Driver::Hardware, true).is_ok_and(|d| d.hw_codec_max(rsm_sys::gpu::HwCodec::Vp9Profile0).is_some()) {
        omitida("sin VP9 por hardware");
        return;
    }
    // `late`: el proceso de GPU arranca 3 s tarde y la pagina pregunta antes. Si no, la pagina
    // se abre cuando la ventana ya se presenta por GPU: con un video de dos fotogramas no hay
    // otro clave en el que pasar de software a la GPU.
    let run = |name: &str, incognito: bool, late: bool| {
        let data = std::fs::read(format!("{dir}/{name}")).expect("vector");
        let port = vp9_mse_server(data);
        let dir = std::env::temp_dir().join(format!("rsmium-gpu-{}-vp9-{name}-{incognito}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let url = format!("http://127.0.0.1:{port}/");
        let open = if late { String::new() } else { format!("esperar_gpu\nnavegar {url}\n") };
        std::fs::write(dir.join("guion.txt"), format!("{open}esperar_titulo fin 60\ntitulo titulo.txt\ngpu gpu.txt\nsalir\n")).unwrap();
        let opts = Options {
            profile_dir: Some(dir.join("perfil")),
            custom_profile: true,
            test_script: Some(dir.join("guion.txt")),
            window_size: Some((900, 600)),
            child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
            urls: vec![if late { url } else { "rsm://ajustes/".into() }],
            gpu_test: late.then(|| "tarde".into()),
            incognito,
            ..Options::default()
        };
        let _g = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
        let t = Instant::now();
        let code = rsmium::app::run(opts, Instant::now());
        let o = Outcome { dir, code, elapsed: t.elapsed() };
        assert_eq!(o.code, 0);
        let title = std::fs::read_to_string(o.dir.join("titulo.txt")).unwrap_or_default().trim().to_string();
        (title, o.reports().pop().unwrap_or_default())
    };
    // Los contadores de cada informe son solo los de su navegador.
    // 352x288: por la GPU, sus 2 fotogramas.
    let (title, r) = run("vp90-2-03-size-352x288.webm", false, false);
    assert_eq!(title, "fin 2 352x288", "{r}");
    let c = counters(&r);
    assert!(c[1] >= 2 && c[3] == 0, "se decodifica en el proceso de GPU sin perdidas: {c:?} {r}");
    let (normal, private) = frames_by_process(&r);
    assert!(normal >= 2 && private == 0, "en el proceso de GPU normal: {normal} {private} {r}");
    // En incognito igual, en su propio proceso de GPU: lo que anuncia es lo que reproduce, y
    // la pagina no distingue el perfil.
    let (title, r) = run("vp90-2-03-size-352x288.webm", true, false);
    assert_eq!(title, "fin 2 352x288", "{r}");
    let i = counters(&r);
    assert!(i[1] >= 2, "incognito decodifica en su proceso de GPU: {i:?} {r}");
    assert!(r.contains("incognito Running"), "{r}");
    // Por pid, de esta ejecucion: los fotogramas salen del de incognito y el normal no suma.
    let (normal, private) = frames_by_process(&r);
    assert!(private >= 2 && normal == 0, "en el proceso de GPU de incognito: {normal} {private} {r}");
    // 66x66: el controlador no tiene configuracion; se pasa al VP9 propio y llega al final.
    let (title, r) = run("vp90-2-02-size-66x66.webm", false, false);
    assert_eq!(title, "fin 10 66x66", "{r}");
    assert!(counters(&r)[3] > 0 && r.contains("no decodifica este tamano"), "la GPU lo rechaza: {r}");
    // Con el proceso de GPU arrancando 3 s tarde, `isTypeSupported` espera a saber que decodifica
    // en vez de negar el VP9 (por donde se decodifique luego, segun llegue la presentacion por
    // GPU).
    let (title, r) = run("vp90-2-03-size-352x288.webm", false, true);
    assert_eq!(title, "fin 2 352x288", "{r}");
}

/// Variable con la que este binario hace de navegador (ver `fake_browser_entry`).
const FAKE_BROWSER: &str = "RSM_NAVEGADOR_FALSO";

/// Hace de navegador: lanza el proceso de GPU como lo hace el navegador, dice su pid y espera a
/// que lo maten.
#[test]
fn fake_browser_entry() {
    if std::env::var_os(FAKE_BROWSER).is_none() || sandbox::is_sandboxed_child() {
        return;
    }
    let mut cfg = sandbox::gpu_config();
    cfg.args = args("gpu_child_entry");
    // `dormido`: duerme un minuto antes de saludar, sin leer el canal, asi que cerrarse este no lo
    // termina: solo el job. No llega a tocar el controlador: vale en un equipo sin GPU.
    cfg.env = vec![(rsmium::gpu::ENV.into(), "1".into()), (rsmium::gpu::ENV_TEST.into(), "dormido".into())];
    cfg.limits = rsmium::gpu::channel_limits();
    let (process, _channel) = sandbox::launch(&cfg).unwrap();
    println!("GPU-PID {}", process.pid());
    std::thread::sleep(Duration::from_secs(120));
}

/// Si el navegador muere de golpe, su proceso de GPU termina aunque no este leyendo el canal: lo
/// termina el sistema al cerrarse el job, cuyo unico handle tenia el navegador.
#[test]
fn gpu_process_ends_with_an_abruptly_killed_browser() {
    use rsm_sys::process::{Process, ProcessAccess};
    use std::io::BufRead;
    struct Browser(std::process::Child);
    impl Drop for Browser {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    if sandbox::is_sandboxed_child() {
        return;
    }
    // La prueba se lanza a si misma para hacer de navegador. `sandbox::launch` no sirve: el navegador
    // tiene que poder lanzar a su vez su proceso de GPU.
    #[allow(clippy::disallowed_methods)]
    let mut browser = Browser(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["fake_browser_entry", "--exact", "--nocapture", "--test-threads=1"])
            .env(FAKE_BROWSER, "1")
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let out = std::io::BufReader::new(browser.0.stdout.take().unwrap());
    let pid: u32 = out
        .lines()
        .map_while(Result::ok)
        .find_map(|l| l.split_once("GPU-PID ").and_then(|(_, p)| p.trim().parse().ok()))
        .expect("el navegador falso no lanzo el proceso de GPU");
    // Un proceso terminado no deja abrirse o ya no tiene memoria.
    let alive = || Process::open(pid, ProcessAccess::QueryLimited).and_then(|p| p.memory_usage()).is_ok_and(|m| m.working_set > 0);
    assert!(alive(), "el proceso de GPU {pid} no estaba vivo antes de matar al navegador");
    // `TerminateProcess`: el navegador no ejecuta nada mas.
    browser.0.kill().unwrap();
    browser.0.wait().unwrap();
    // El plazo solo corta el fallo: dormido, el proceso acabaria solo pasado un minuto.
    let end = Instant::now() + Duration::from_secs(30);
    while alive() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!alive(), "el proceso de GPU {pid} sigue vivo sin su navegador");
}
