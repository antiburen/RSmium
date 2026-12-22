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
esperar_gpu_desactivada
gpu gpu.txt
capturar h.png
salir
";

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
    assert_not_hung(&o);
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
    // Sin ventanas de incognito su proceso de GPU no existe (no gasta memoria).
    assert!(r[2].contains("incognito Idle None"), "{}", r[2]);
    assert!(r[3].contains("ventana 1 incognito gpu"), "{}", r[3]);
    assert_ne!(pid(&r[3], 0), pid(&r[3], 1), "incognito no comparte proceso de GPU");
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
        assert_not_hung(&o);
        assert_always_painted(&o);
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
        println!("OMITIDA: sin GPU de hardware");
        return;
    }
    let port = video_server(clip());
    // Sin esperas fijas alrededor de la caida: el relanzamiento y el regreso a la GPU pueden
    // tardar menos de un segundo o varios (proceso nuevo en frio, siguiente fotograma clave, 2 s
    // de margen entre cambios), asi que se espera a cada estado con un plazo.
    let script = "esperar_gpu
esperar_video_gpu 1
esperar 2000
gpu gpu.txt
capturar a.png
esperar 1000
gpu gpu.txt
esperar 4500
gpu gpu.txt
gpu_matar
esperar_video_gpu 0 120
gpu gpu.txt
esperar 300
capturar b.png
esperar_video_gpu 1 180
esperar 1500
gpu gpu.txt
capturar c.png
salir
";
    let dir = std::env::temp_dir().join(format!("rsmium-gpu-{}-video", std::process::id()));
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
    // Tras la caida, por software en el acto (videos_gpu 0) y la ventana pintada; luego vuelve a
    // la GPU, y sigue mostrando fotogramas alli.
    // Pasado el final del video (4 s, en bucle) sigue en la GPU: volver al principio no es un
    // cambio de formato.
    assert!(r[2].contains("videos_gpu 1") && counters(&r[2])[2] > c1[2], "tras dar la vuelta, sigue en la GPU: {}", r[2]);
    assert!(r[3].contains("videos_gpu 0"), "tras la caida, por software: {}", r[3]);
    assert!(r[4].contains("videos_gpu 1"), "relanzado, el video vuelve a la GPU: {}", r[4]);
    assert!(counters(&r[4])[2] > counters(&r[3])[2], "de vuelta en la GPU, muestra fotogramas: {} -> {}", r[3], r[4]);
    for n in ["a.png", "b.png", "c.png"] {
        assert!(o.painted(n), "{n} sin pintar");
    }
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
        println!("OMITIDA: sin codificador o decodificador HEVC de hardware");
        return;
    };
    let script = "setInterval(() => console.log('hevc ' + document.querySelector('video').canPlayType('video/mp4; codecs=\"hvc1.1.6.L93.B0\"')), 300);";
    let port = video_server_with(data, script);
    let run = |no_gpu: bool, tag: &str| {
        // Sin GPU no hay video en ella que esperar: solo a que la pagina diga lo suyo.
        let script = if no_gpu {
            "esperar 3000\ngpu gpu.txt\nconsola consola.txt\nsalir\n"
        } else {
            "esperar_gpu\nesperar_video_gpu 1\nesperar 2500\ngpu gpu.txt\nconsola consola.txt\ncapturar a.png\nsalir\n"
        };
        let dir = std::env::temp_dir().join(format!("rsmium-gpu-{}-{tag}", std::process::id()));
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
        println!("OMITIDA: sin GPU de hardware");
        return;
    }
    let port = leak_server(clip());
    // Tras cada navegacion se espera a que cargue: antes se ve, con razon, la pagina anterior.
    let mut script = format!("capturar rojo0.png\nesperar_gpu\nesperar 500\ncapturar rojo1.png\nnavegar http://127.0.0.1:{port}/\nesperar_carga\n");
    for i in 0..12 {
        script.push_str(&format!("esperar 250\ncapturar carga{i}.png\n"));
    }
    // Pasado el margen con que un video deja la GPU si no se compone alli (1 s), sigue en ella:
    // la pagina abre el hueco aunque el video empezara directamente en la GPU, sin ningun
    // fotograma en la memoria de la CPU.
    script.push_str("esperar_video_gpu 1\nesperar 3000\ngpu gpu.txt\ncapturar video.png\n");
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
        println!("OMITIDA: sin GPU de hardware");
        return;
    }
    let script = "esperar_gpu\ngpu gpu.txt\nsalir\n";
    let o = run_app("lento", script, Some("lento"), None, false);
    assert_not_hung(&o);
    let r = o.reports();
    println!("{r:?}");
    assert!(r[0].contains("Running") && r[0].contains("caidas []"), "lento pero vivo: sin caidas: {}", r[0]);
    let script = "esperar_gpu_desactivada\ngpu gpu.txt\nsalir\n";
    let o = run_app("dormido", script, Some("dormido"), None, false);
    assert_not_hung(&o);
    let r = o.reports();
    println!("{r:?}");
    assert!(r[0].contains("Unavailable") && r[0].contains("no arranco"), "sin avanzar: cuenta como caida: {}", r[0]);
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
        println!("OMITIDA: sin GPU de hardware");
        return;
    }
    let port = leak_server(clip());
    let mut script = String::from("esperar_gpu\nesperar_video_gpu 1\n");
    for i in 0..12 {
        script.push_str(&format!("esperar 300\ncapturar c{i}.png\n"));
    }
    script.push_str("gpu gpu.txt\nsalir\n");
    let dir = std::env::temp_dir().join(format!("rsmium-gpu-{}-capa", std::process::id()));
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
        // El video empieza en x = 20 del contenido (que va de lado a lado) y en la primera fila
        // no blanca bajo la barra; la capa, 280 filas mas abajo, de x = 220 a 340.
        let px = |x: usize, y: usize| img.rgba[(y * img.width as usize + x) * 4 + 1];
        let x = 280;
        let Some(top) = (100..img.height as usize - 380).find(|&y| px(x, y) < 230 && px(x, y + 1) < 230) else {
            bad.push((name, "no se encuentra la caja del video".to_string()));
            continue;
        };
        let (inside, above) = (u32::from(px(x, top + 305)), u32::from(px(x, top + 270)));
        if inside.abs_diff(above / 2) > 14 {
            bad.push((name, format!("dentro {inside}, encima {above}")));
        }
    }
    assert!(bad.is_empty(), "la capa semitransparente no oscurece el fotograma de ahora: {bad:?} (capturas en {})", o.dir.display());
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
/// inicializacion, y mira cada fotograma que se ve (al empezar, reproduciendo y tras saltar).
const QUALITY_PAGE: &str = "<!doctype html><body style='margin:0'><video muted width=640 height=360></video><script>
const LA = [40, 90, 140, 190], LB = [60, 110, 160, 210], XS = [4, 12, 20, 28], YS = [2, 7, 11, 16];
const lv = y => ((y - 16) * 298 + 128) >> 8;
const v = document.querySelector('video'), c = document.createElement('canvas'); c.width = 32; c.height = 18;
const g = c.getContext('2d', { willReadFrequently: true });
const sleep = ms => new Promise(r => setTimeout(r, ms));
const when = n => new Promise(r => v.addEventListener(n, r, { once: true }));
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
  const look = () => { if (v.readyState < 2) return; const k = kind(); if (k == 'n') return; seen.add(k[0]); if (k[0] == 'x' && bad.length < 6) bad.push(v.currentTime.toFixed(2) + ':' + k); };
  try {
    const ms = new MediaSource(); v.src = URL.createObjectURL(ms);
    await new Promise(r => ms.addEventListener('sourceopen', r, { once: true }));
    const sb = ms.addSourceBuffer('video/mp4; codecs=\"avc1.42E01E\"');
    const add = async (u, off) => { sb.timestampOffset = off; sb.appendBuffer(await (await fetch(u)).arrayBuffer()); await new Promise(r => sb.addEventListener('updateend', r, { once: true })); };
    await add('/baja.mp4', 0); await add('/alta.mp4', 2); ms.endOfStream();
    let first = 'n';
    for (const end = performance.now() + 20000; first == 'n' && performance.now() < end; await sleep(20)) if (v.readyState >= 2) first = kind();
    look();
    const iv = setInterval(look, 30); await v.play(); await when('ended'); clearInterval(iv);
    const at = async (t, want) => {
      v.currentTime = t; await when('seeked'); const end = performance.now() + 20000; let k;
      do { await sleep(40); k = kind(); if (k[0] == 'x' && bad.length < 6) bad.push('salto ' + t + ':' + k); } while (k != want && performance.now() < end);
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
        let script = format!("{wait_gpu}navegar http://127.0.0.1:{port}/\nesperar_titulo mse: 120\ntitulo titulos.txt\ngpu gpu.txt\nsalir\n");
        let dir = std::env::temp_dir().join(format!("rsmium-gpu-{}-{tag}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::remove_file(dir.join("titulos.txt"));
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
/// al acabarse la imagen (`waiting`) y seguir cuando llega el resto.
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
    await v.play();
    for (const end = performance.now() + 30000; !waited && performance.now() < end; ) await sleep(20);
    const at = v.currentTime; await sleep(1000); const later = v.currentTime;
    await add(sv, '/alta.mp4', 2); ms.endOfStream();
    for (const end = performance.now() + 30000; !v.ended && performance.now() < end; ) await sleep(20);
    const b = v.buffered, ranges = [...Array(b.length).keys()].map(i => b.start(i).toFixed(2) + '-' + b.end(i).toFixed(2)).join(' ');
    // Lo de detras de «fin» explica un fallo: tiempos, estado y lo almacenado.
    document.title = 'mse: espera ' + waited + ' ' + (at <= 2.1) + ' ' + (later <= 2.1) + ' fin ' + v.ended + ' | ' + [at, later, v.currentTime].map(t => t.toFixed(2)) + ' rs ' + v.readyState + ' [' + ranges + '] ' + (v.error ? 'error ' + v.error.code : '');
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
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::remove_file(dir.join("titulos.txt"));
    std::fs::write(dir.join("guion.txt"), format!("navegar http://127.0.0.1:{port}/\nesperar_titulo mse: 120\ntitulo titulos.txt\nsalir\n")).unwrap();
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
/// el estilo.
const ROTATE_SCRIPT: &str = "
const v = document.querySelector('video'); v.playbackRate = 0.25; const c = document.createElement('canvas'); c.width = 64; c.height = 36;
const g = c.getContext('2d', { willReadFrequently: true });
let good = 0, bad = 0, jumps = 0, last = -1, reached = 0;
const timer = setInterval(() => {
  if (!v.style.transform) return;
  const t = v.currentTime; if (last >= 0 && t - last > 0.3) jumps++; last = t;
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
        println!("OMITIDA: sin GPU de hardware");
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
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::remove_file(dir.join("titulos.txt"));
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

/// Un video que deja de componerse en la GPU (aqui, girado; con el equipo cargado basta un rato
/// sin presentar) pasa a software, y al volver a componerse vuelve a la GPU en su siguiente
/// fotograma clave.
#[test]
fn video_returns_to_the_gpu_after_falling_to_software() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    if hardware().is_none() {
        println!("OMITIDA: sin GPU de hardware");
        return;
    }
    let port = video_server(clip());
    let v = "document.querySelector('video').style.transform";
    let script = format!(
        "esperar_gpu\nnavegar http://127.0.0.1:{port}/\nesperar_video_gpu 1\njs {v} = 'rotate(1deg)'\nesperar_video_gpu 0 60\ngpu gpu.txt\njs {v} = ''\nesperar_video_gpu 1 60\ngpu gpu.txt\nsalir\n"
    );
    let dir = std::env::temp_dir().join(format!("rsmium-gpu-{}-vuelta", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::remove_file(dir.join("gpu.txt"));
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
        println!("OMITIDA: sin RSM_VP9_VECTORES");
        return;
    };
    if !rsm_sys::gpu::Device::create(rsm_sys::gpu::Driver::Hardware, true).is_ok_and(|d| d.hw_codec_max(rsm_sys::gpu::HwCodec::Vp9Profile0).is_some()) {
        println!("OMITIDA: sin VP9 por hardware");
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
    // Los contadores son de todo el proceso de pruebas: se mira lo que cambia en cada video.
    let before = rsmium::host::media::gpu_stats();
    // 352x288: por la GPU, sus 2 fotogramas.
    let (title, r) = run("vp90-2-03-size-352x288.webm", false, false);
    assert_eq!(title, "fin 2 352x288", "{r}");
    let c = counters(&r);
    assert!(c[1] - before[1] >= 2 && c[3] == before[3], "se decodifica en el proceso de GPU sin perdidas: {before:?} -> {c:?} {r}");
    let (normal, private) = frames_by_process(&r);
    assert!(normal >= 2 && private == 0, "en el proceso de GPU normal: {normal} {private} {r}");
    // En incognito igual, en su propio proceso de GPU: lo que anuncia es lo que reproduce, y
    // la pagina no distingue el perfil.
    let (title, r) = run("vp90-2-03-size-352x288.webm", true, false);
    assert_eq!(title, "fin 2 352x288", "{r}");
    let i = counters(&r);
    // Solo lo que crece: los contadores son de todo el binario y otra prueba en paralelo puede
    // sumar perdidas (la de la caida del proceso de GPU).
    assert!(i[1] - c[1] >= 2, "incognito decodifica en su proceso de GPU: {c:?} -> {i:?} {r}");
    assert!(r.contains("incognito Running"), "{r}");
    // Por pid, de esta ejecucion: los fotogramas salen del de incognito y el normal no suma.
    let (normal, private) = frames_by_process(&r);
    assert!(private >= 2 && normal == 0, "en el proceso de GPU de incognito: {normal} {private} {r}");
    let c = i;
    // 66x66: el controlador no tiene configuracion; se pasa al VP9 propio y llega al final.
    let (title, r) = run("vp90-2-02-size-66x66.webm", false, false);
    assert_eq!(title, "fin 10 66x66", "{r}");
    assert!(counters(&r)[3] > c[3] && r.contains("no decodifica este tamano"), "la GPU lo rechaza: {r}");
    // Con el proceso de GPU arrancando 3 s tarde, `isTypeSupported` espera a saber que decodifica
    // en vez de negar el VP9 (por donde se decodifique luego, segun llegue la presentacion por
    // GPU).
    let (title, r) = run("vp90-2-03-size-352x288.webm", false, true);
    assert_eq!(title, "fin 2 352x288", "{r}");
}
