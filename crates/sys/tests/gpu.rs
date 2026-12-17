//! GPU por Direct3D 11: dispositivo, sombreadores del compilador del sistema, texturas
//! compartidas, presentacion por DirectComposition en una ventana propia y decodificacion DXVA.
//!
//! Las pruebas que necesitan una GPU real se omiten (y lo dicen) si no la hay; las de WARP
//! corren siempre. `gpu_sandbox_matrix` lanza hijos aislados con cada relajacion del sandbox y
//! anota que funciona en cada uno: es la medida en que se apoya `docs/GPU.md`.

use rsm_sys::gpu::{self, Device, Driver, Program, ShaderStage};
use rsm_sys::ipc::{Channel, Limits, SharedAccess, SharedHandle, SharedMemory};
use rsm_sys::media::{ByteSource, Container, Demuxed, Demuxer, MediaWriter, StreamKind, TICKS_PER_SECOND};
use rsm_sys::sandbox::{self, MediaProfile, Relax, SandboxConfig};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::windows::io::{AsHandle, AsRawHandle};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

fn pattern(w: u32, h: u32, seed: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            v.extend_from_slice(&[(x * 7 + seed) as u8, (y * 5) as u8, ((x ^ y) + seed) as u8, 255]);
        }
    }
    v
}

fn same_color(a: u32, b: u32) -> bool {
    (0..4).all(|i| ((a >> (i * 8)) & 0xFF).abs_diff((b >> (i * 8)) & 0xFF) <= 2)
}

/// Color con que el hijo aislado rellena la superficie que muestra el padre.
const CHILD_COLOR: [f32; 4] = [1.0, 0.25, 0.0, 1.0];
const CHILD_PIXEL: u32 = 0xFFFF_4000;

fn close(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.abs_diff(*y) <= 1)
}

/// Dispositivo de la GPU real, o `None` diciendo por que se omite la prueba.
fn hardware(test: &str) -> Option<Device> {
    match Device::create(Driver::Hardware, false) {
        Ok(d) if !d.adapter().is_ok_and(|a| a.software) => Some(d),
        Ok(_) => {
            println!("OMITIDA {test}: el unico adaptador es de software");
            None
        }
        Err(e) => {
            println!("OMITIDA {test}: sin GPU de hardware ({e})");
            None
        }
    }
}

fn draw_roundtrip(dev: &Device) -> std::io::Result<bool> {
    let program = Program::blit(dev)?;
    let (w, h) = (64, 48);
    let src = dev.create_texture(w, h)?;
    let px = pattern(w, h, 3);
    dev.upload(&src, &px, w as usize * 4)?;
    let dst = dev.create_texture(w, h)?;
    dev.clear(&dst, [1.0, 0.0, 0.0, 1.0])?;
    dev.draw(&program, &src, &dst)?;
    Ok(close(&dev.read_back(&dst)?, &px))
}

#[test]
fn warp_draws_with_system_compiler() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let dev = Device::create(Driver::Warp, false).expect("WARP existe en todo Windows 10/11");
    let a = dev.adapter().unwrap();
    assert!(a.software, "{a:?}");
    assert!(draw_roundtrip(&dev).unwrap(), "el sombreador debe copiar la textura tal cual");
    assert!(dev.removed_reason().is_none());
}

#[test]
fn hardware_draws_with_system_compiler() {
    let Some(dev) = hardware("hardware_draws_with_system_compiler") else { return };
    println!("adaptador: {:?}, nivel 0x{:x}", dev.adapter().unwrap(), dev.feature_level());
    assert!(draw_roundtrip(&dev).unwrap());
}

#[test]
fn compiler_rejects_bad_input() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let e = gpu::compile("float4 ps() : SV_Target { return undefined_name; }", "ps", ShaderStage::Pixel).unwrap_err();
    assert!(e.contains("undefined_name"), "{e}");
    assert!(gpu::compile(gpu::BLIT_HLSL, "ps\"; x", ShaderStage::Pixel).is_err());
    assert!(gpu::compile(&"a".repeat(gpu::MAX_SHADER_SOURCE + 1), "ps", ShaderStage::Pixel).is_err());
    let dev = Device::create(Driver::Warp, false).unwrap();
    // Codigo que no es de un sombreador: el runtime lo rechaza sin leer fuera.
    assert!(dev.program(b"DXBC basura", b"").is_err());
    assert!(dev.create_texture(0, 1).is_err());
    assert!(dev.create_texture(gpu::MAX_TEXTURE_SIDE + 1, 1).is_err());
    let t = dev.create_texture(4, 4).unwrap();
    assert!(dev.upload(&t, &[0; 63], 16).is_err());
}

#[test]
fn shared_texture_crosses_devices() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let producer = hardware("shared_texture_crosses_devices (GPU)").unwrap_or_else(|| Device::create(Driver::Warp, false).unwrap());
    let consumer = if producer.adapter().unwrap().software { Device::create(Driver::Warp, false).unwrap() } else { Device::create(Driver::Hardware, false).unwrap() };
    let shared = producer.create_shared_texture(96, 64).unwrap();
    let px = pattern(96, 64, 11);
    producer.upload(&shared.texture, &px, 96 * 4).unwrap();
    producer.flush();
    // Igual que haria el navegador con el valor que le da el proceso de GPU.
    let value = shared.handle.as_raw_handle() as usize as u64;
    let received = gpu::receive_shared_handle(rsm_sys::process::current_process(), value).unwrap();
    let opened = consumer.open_shared(received.as_handle()).unwrap();
    assert_eq!((opened.width(), opened.height()), (96, 64));
    assert!(close(&consumer.read_back(&opened).unwrap(), &px));
    // Un handle que no es una textura compartida no se abre.
    let shm = SharedMemory::create(4096).unwrap();
    let bogus = shm.share_with(rsm_sys::process::current_process(), SharedAccess::ReadOnly).unwrap();
    let bogus = gpu::receive_shared_handle(rsm_sys::process::current_process(), bogus.0).unwrap();
    assert!(consumer.open_shared(bogus.as_handle()).is_err());
    assert!(gpu::receive_shared_handle(rsm_sys::process::current_process(), 0).is_err());
}

#[test]
fn presents_texture_in_own_window() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    use rsm_sys::window::{Event, EventLoop, Window, WindowAttributes};
    let dev = hardware("presents_texture_in_own_window (GPU)").unwrap_or_else(|| Device::create(Driver::Warp, false).unwrap());
    let el = EventLoop::new().unwrap();
    let attrs = WindowAttributes { title: "rsm-gpu-prueba".into(), size: (320, 200), position: Some((40, 40)), visible: true, activate: false, ..WindowAttributes::default() };
    let win = Window::new(&el, &attrs).unwrap();
    let (w, h) = win.inner_size();
    let presenter = gpu::Presenter::new(&dev, &win, w, h).unwrap();
    let program = Program::blit(&dev).unwrap();
    let src = dev.create_texture(64, 64).unwrap();
    dev.upload(&src, &pattern(64, 64, 0), 256).unwrap();
    let mut frames = 0;
    let timer = el.set_timer(Duration::from_millis(16)).unwrap();
    el.run(|e| {
        if let Event::Timer(_) = e {
            let back = presenter.back_buffer().unwrap();
            dev.draw(&program, &src, &back).unwrap();
            presenter.present(true).unwrap();
            frames += 1;
            if frames == 10 {
                el.exit();
            }
        }
    })
    .unwrap();
    el.kill_timer(timer);
    assert_eq!(frames, 10);
    // La captura de DWM incluye lo que compone DirectComposition: el centro del patron escalado.
    let img = win.capture().unwrap();
    let c = img.pixels[(img.height / 2 * img.width + img.width / 2) as usize];
    println!("captura {}x{}, centro 0x{c:08x}", img.width, img.height);
    assert!(c & 0xFF > 0xC0 && (c >> 8) & 0xFF > 0x80, "no se ve la textura: 0x{c:08x}");
    assert!(dev.removed_reason().is_none());
    drop(presenter);
    drop(win);
}

/// El reparto que se propone: un proceso dibuja (el de GPU) y otro, sin dispositivo Direct3D,
/// muestra la superficie en su ventana (el navegador). Aqui ambos lados en el mismo proceso.
#[test]
fn surface_handle_shows_foreign_drawing() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    use rsm_sys::window::{Event, EventLoop, Window, WindowAttributes};
    let dev = hardware("surface_handle_shows_foreign_drawing (GPU)").unwrap_or_else(|| Device::create(Driver::Warp, false).unwrap());
    let el = EventLoop::new().unwrap();
    let attrs = WindowAttributes { title: "rsm-gpu-superficie".into(), size: (320, 200), position: Some((80, 80)), visible: true, activate: false, ..WindowAttributes::default() };
    let win = Window::new(&el, &attrs).unwrap();
    let (w, h) = win.inner_size();
    let producer = gpu::SurfaceProducer::new(&dev, w, h).unwrap();
    let received = gpu::receive_shared_handle(rsm_sys::process::current_process(), producer.handle().as_raw_handle() as usize as u64).unwrap();
    let view = gpu::SurfaceView::new(&win, received.as_handle()).unwrap();
    let mut frames = 0;
    let timer = el.set_timer(Duration::from_millis(16)).unwrap();
    el.run(|e| {
        if let Event::Timer(_) = e {
            let back = producer.back_buffer().unwrap();
            dev.clear(&back, [0.0, 0.5, 1.0, 1.0]).unwrap();
            producer.present(true).unwrap();
            frames += 1;
            if frames == 10 {
                el.exit();
            }
        }
    })
    .unwrap();
    el.kill_timer(timer);
    let img = win.capture().unwrap();
    let c = img.pixels[(img.height / 2 * img.width + img.width / 2) as usize];
    println!("captura {}x{}, centro 0x{c:08x}", img.width, img.height);
    assert!(same_color(c, 0xFF00_7FFF), "no se ve la superficie: 0x{c:08x}");
    drop(view);
    drop(win);
}

// ---------------------------------------------------------------------------------------
// Decodificacion por la GPU
// ---------------------------------------------------------------------------------------

struct Mem(Vec<u8>);

impl ByteSource for Mem {
    fn len(&self) -> Option<u64> {
        Some(self.0.len() as u64)
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let pos = (pos as usize).min(self.0.len());
        let n = buf.len().min(self.0.len() - pos);
        buf[..n].copy_from_slice(&self.0[pos..pos + n]);
        Ok(n)
    }
}

struct Shared(SharedMemory, usize);

impl ByteSource for Shared {
    fn len(&self) -> Option<u64> {
        Some(self.1 as u64)
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let pos = (pos as usize).min(self.1);
        let n = buf.len().min(self.1 - pos);
        self.0.read(pos, &mut buf[..n])?;
        Ok(n)
    }
}

const VW: u32 = 640;
const VH: u32 = 360;
const VFRAMES: u32 = 30;

fn make_mp4() -> Vec<u8> {
    let dir = std::env::temp_dir().join(format!("rsm-sys-gpu-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let path = dir.join(format!("{}-prueba.mp4", N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let mut w = MediaWriter::create(&path).unwrap();
    let v = w.add_h264(VW, VH, 30, 1_000_000).unwrap();
    let dur = TICKS_PER_SECOND / 30;
    let (uw, uh) = (VW as usize, VH as usize);
    for f in 0..VFRAMES {
        let mut d = vec![128u8; uw * uh * 3 / 2];
        for y in 0..uh {
            for x in 0..uw {
                d[y * uw + x] = ((x + y + f as usize * 4) & 0xFF) as u8;
            }
        }
        w.write(v, &d, i64::from(f) * dur, dur).unwrap();
    }
    w.finish().unwrap();
    let data = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(&dir);
    data
}

/// Decodifica todo el video; `device` = por la GPU. Devuelve (fotogramas, en GPU, luma media
/// de la fila central del primer fotograma).
fn decode(source: Arc<dyn ByteSource>, device: Option<&Device>) -> std::io::Result<(u32, bool, u32)> {
    let demux = Demuxer::open(source, Container::Mp4, Duration::from_secs(20))?;
    let v = demux.streams().iter().find(|s| s.kind == StreamKind::Video).map(|s| s.index).ok_or_else(|| std::io::Error::other("sin video"))?;
    demux.select(v, true)?;
    let mut dec = match device {
        Some(d) => demux.video_decoder_gpu(v, d)?,
        None => demux.video_decoder(v)?,
    };
    let (mut frames, mut on_gpu, mut luma) = (0u32, false, 0u32);
    let mut take = |f: rsm_sys::media::VideoFrame, frames: &mut u32| -> std::io::Result<()> {
        if *frames == 0 {
            on_gpu = f.on_gpu();
            let fmt = f.format;
            let mid = |d: &[u8], stride: usize| {
                let row = (fmt.crop_y + fmt.height / 2) as usize * stride;
                let s: u32 = d[row + fmt.crop_x as usize..row + (fmt.crop_x + fmt.width) as usize].iter().map(|&b| u32::from(b)).sum();
                s / fmt.width
            };
            luma = match device {
                Some(dev) => {
                    let (d, w, _) = f.read_back_gpu(dev)?;
                    mid(&d, w as usize)
                }
                None => f.with_data(|d| mid(d, fmt.stride as usize))?,
            };
        }
        *frames += 1;
        Ok(())
    };
    loop {
        match demux.read()? {
            Demuxed::Packet(p) => loop {
                let pushed = dec.push(&p)?;
                while let Some(f) = dec.pull()? {
                    take(f, &mut frames)?;
                }
                if pushed {
                    break;
                }
            },
            Demuxed::StreamEnd(_) => break,
            _ => {}
        }
    }
    dec.drain();
    while let Some(f) = dec.pull()? {
        take(f, &mut frames)?;
    }
    Ok((frames, on_gpu, luma))
}

#[test]
fn dxva_decodes_like_software() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let Some(_) = hardware("dxva_decodes_like_software") else { return };
    let data = make_mp4();
    let sw = decode(Arc::new(Mem(data.clone())), None).unwrap();
    let dev = Device::create(Driver::Hardware, true).unwrap();
    let hw = decode(Arc::new(Mem(data)), Some(&dev)).unwrap();
    println!("software {sw:?}, DXVA {hw:?}");
    assert_eq!(sw.0, VFRAMES);
    assert_eq!(hw.0, VFRAMES);
    assert!(hw.1, "los fotogramas deben quedarse en la GPU");
    assert!(!sw.1);
    assert!(sw.2.abs_diff(hw.2) <= 2, "la imagen debe coincidir: {} frente a {}", sw.2, hw.2);
}

// ---------------------------------------------------------------------------------------
// Dentro del sandbox
// ---------------------------------------------------------------------------------------

fn child_main() -> ! {
    let chan = match sandbox::child_channel(Limits { read_timeout: Some(Duration::from_secs(60)), ..Limits::default() }) {
        Ok(c) => c,
        Err(_) => std::process::exit(3),
    };
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| child_body(&chan)));
    if r.is_err() {
        let _ = chan.send(b"panico|si");
    }
    let _ = chan.send(b"fin");
    let _ = chan.recv();
    std::process::exit(0);
}

fn step(chan: &Channel, name: &str, r: Result<String, String>) {
    let line = match r {
        Ok(s) => format!("{name}|ok|{s}"),
        Err(e) => format!("{name}|FALLA|{e}"),
    };
    let _ = chan.send(line.as_bytes());
}

fn child_body(chan: &Channel) {
    let _ = chan.send(format!("estado|{:?}", sandbox::current_status()).as_bytes());
    let params = String::from_utf8_lossy(&chan.recv().unwrap_or_default()).into_owned();
    let mut it = params.split('\n');
    let mut next = || it.next().unwrap_or("").to_string();
    let (h, len, tcp, secret, sysdir) = (next(), next(), next(), next(), next());
    let len: usize = len.parse().unwrap_or(0);
    for (k, v) in gpu::library_steps() {
        step(chan, k, if v == "ok" { Ok(String::new()) } else { Err(v) });
    }
    let e = |e: std::io::Error| format!("{e}");
    let hw = Device::create(Driver::Hardware, false);
    step(chan, "dispositivo_gpu", hw.as_ref().map_err(|x| x.to_string()).and_then(|d| d.adapter().map(|a| format!("{} (0x{:04x})", a.description, a.vendor_id)).map_err(e)));
    let warp = Device::create(Driver::Warp, false);
    step(chan, "dispositivo_warp", warp.as_ref().map(|_| String::new()).map_err(|x| x.to_string()));
    step(chan, "compilar_hlsl", gpu::compile(gpu::BLIT_HLSL, "vs", ShaderStage::Vertex).and_then(|v| gpu::compile(gpu::BLIT_HLSL, "ps", ShaderStage::Pixel).map(|p| format!("{} + {} bytes", v.len(), p.len()))));
    let draw = |d: &Device| draw_roundtrip(d).map_err(e).and_then(|ok| if ok { Ok(String::new()) } else { Err("pixeles distintos".into()) });
    step(chan, "dibujar_gpu", hw.as_ref().map_err(|x| x.to_string()).and_then(draw));
    step(chan, "dibujar_warp", warp.as_ref().map_err(|x| x.to_string()).and_then(draw));
    // Textura compartida con el padre por handle NT: la crea este proceso, el padre la abre.
    if let Ok(d) = &hw {
        match d.create_shared_texture(32, 32) {
            Ok(s) => {
                let _ = d.upload(&s.texture, &pattern(32, 32, 5), 128);
                d.flush();
                let _ = chan.send(format!("compartida|{}", s.handle.as_raw_handle() as usize).as_bytes());
                let _ = chan.recv();
            }
            Err(x) => step(chan, "textura_compartida", Err(e(x))),
        }
    }
    step(chan, "dcomp", hw.as_ref().map_err(|x| x.to_string()).and_then(|d| gpu::composition_device(d).map(|_| String::new()).map_err(e)));
    // Superficie de composicion que muestra el padre en su ventana sin cargar el controlador.
    if let Ok(d) = &hw {
        match gpu::SurfaceProducer::new(d, 64, 64) {
            Ok(p) => {
                let _ = chan.send(format!("superficie|{}", p.handle().as_raw_handle() as usize).as_bytes());
                // El padre ya la tiene en su ventana: se dibuja unos fotogramas.
                let _ = chan.recv();
                let r = (0..5).try_for_each(|_| {
                    let back = p.back_buffer()?;
                    d.clear(&back, CHILD_COLOR)?;
                    p.present(true)
                });
                step(chan, "superficie_dcomp", r.map(|_| String::new()).map_err(e));
                let _ = chan.send(b"presentada");
                let _ = chan.recv();
            }
            Err(x) => step(chan, "superficie_dcomp", Err(e(x))),
        }
    }
    let shm = SharedMemory::open_received(SharedHandle(h.parse().unwrap_or(0)), len, SharedAccess::ReadOnly);
    let dxva = match (Device::create(Driver::Hardware, true), shm) {
        (Ok(d), Ok(m)) => decode(Arc::new(Shared(m, len)), Some(&d)).map_err(e).and_then(|(n, g, _)| if g { Ok(format!("{n} fotogramas en la GPU")) } else { Err(format!("{n} fotogramas, no en la GPU")) }),
        (Err(x), _) => Err(e(x)),
        (_, Err(x)) => Err(format!("memoria compartida: {x}")),
    };
    step(chan, "decodificar_dxva", dxva);
    let _ = chan.send(format!("estado_final|{:?}", sandbox::current_status()).as_bytes());
    let addr: SocketAddr = tcp.parse().unwrap_or(SocketAddr::from(([127, 0, 0, 1], 9)));
    let net = std::panic::catch_unwind(|| TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_ok()).unwrap_or(false);
    let _ = chan.send(format!("red|{}", if net { "PERMITIDO" } else { "bloqueado" }).as_bytes());
    let file = std::fs::read(&secret).is_ok();
    let _ = chan.send(format!("archivo|{}", if file { "PERMITIDO" } else { "bloqueado" }).as_bytes());
    let list = std::fs::read_dir(PathBuf::from(&secret).parent().unwrap_or(std::path::Path::new("C:\\"))).is_ok();
    let _ = chan.send(format!("listar|{}", if list { "PERMITIDO" } else { "bloqueado" }).as_bytes());
    #[allow(clippy::disallowed_methods)] // se comprueba justo que aqui falla
    let spawned = std::process::Command::new(PathBuf::from(sysdir).join("cmd.exe")).args(["/c", "exit", "0"]).spawn().map(|mut c| {
        let _ = c.kill();
        let _ = c.wait();
    });
    let _ = chan.send(format!("proceso|{}", if spawned.is_ok() { "PERMITIDO" } else { "bloqueado" }).as_bytes());
    let _ = chan.send(format!("registro_usuario|{}", if sandbox::can_read_registry(true) { "PERMITIDO" } else { "bloqueado" }).as_bytes());
    // Con win32k el proceso puede cargar user32 y abrir el portapapeles; el job (sin lectura
    // del portapapeles) debe impedir que lea su contenido. Solo se informa de la longitud.
    let clip = match rsm_sys::window::clipboard::get_text() {
        Ok(Some(t)) if !t.is_empty() => format!("PERMITIDO ({} caracteres)", t.chars().count()),
        Ok(_) => "bloqueado (abre, pero no hay texto que leer)".to_string(),
        Err(x) => format!("bloqueado ({x})"),
    };
    let _ = chan.send(format!("portapapeles|{clip}").as_bytes());
}

#[test]
fn gpu_child_entry() {
    if sandbox::is_sandboxed_child() {
        child_main();
    }
}

struct Run {
    lines: Vec<String>,
    shared_ok: Option<bool>,
    surface_ok: Option<bool>,
    leaked: bool,
}

fn run_child(data: &[u8], base: SandboxConfig, consumer: Option<&Device>, el: &rsm_sys::window::EventLoop) -> Run {
    // Una ventana por hijo: DirectComposition admite un solo objetivo por ventana.
    let attrs = rsm_sys::window::WindowAttributes { title: "rsm-gpu-sandbox".into(), size: (200, 120), position: Some((120, 120)), visible: true, activate: false, ..Default::default() };
    let window = &rsm_sys::window::Window::new(el, &attrs).unwrap();
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    tcp.set_nonblocking(true).unwrap();
    let dir = std::env::temp_dir().join(format!("rsm-sys-gpu-secreto-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let secret = dir.join("secreto.txt");
    std::fs::write(&secret, b"secreto").unwrap();
    let cfg = SandboxConfig {
        args: ["gpu_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        memory_limit: 2 << 30,
        limits: Limits { read_timeout: Some(Duration::from_secs(90)), ..Limits::default() },
        ..base
    };
    let (child, chan) = sandbox::launch(&cfg).expect("el sandbox debe poder aplicarse");
    let shm = SharedMemory::create(data.len()).unwrap();
    shm.write(0, data).unwrap();
    let h = shm.share_with(child.as_handle(), SharedAccess::ReadOnly).unwrap();
    let params = format!("{}\n{}\n{}\n{}\n{}", h.0, data.len(), tcp.local_addr().unwrap(), secret.display(), rsm_sys::system::system_directory().unwrap().display());
    let mut run = Run { lines: Vec::new(), shared_ok: None, surface_ok: None, leaked: false };
    let mut view: Option<gpu::SurfaceView> = None;
    loop {
        let m = match chan.recv() {
            Ok(m) => String::from_utf8_lossy(&m).into_owned(),
            Err(e) => {
                run.lines.push(format!("canal|{e}"));
                break;
            }
        };
        if m == "fin" {
            let _ = chan.send(b"adios");
            break;
        }
        if m.starts_with("estado|") {
            chan.send(params.as_bytes()).unwrap();
        }
        if let Some(v) = m.strip_prefix("compartida|") {
            // El navegador recibiria este valor de un proceso hostil: se duplica y se valida.
            let ok = consumer.map(|dev| {
                v.parse::<u64>()
                    .ok()
                    .and_then(|v| gpu::receive_shared_handle(child.as_handle(), v).ok())
                    .and_then(|h| dev.open_shared(h.as_handle()).ok())
                    .and_then(|t| dev.read_back(&t).ok())
                    .is_some_and(|px| close(&px, &pattern(32, 32, 5)))
            });
            run.shared_ok = ok;
            let _ = chan.send(b"leida");
            continue;
        }
        if let Some(v) = m.strip_prefix("superficie|") {
            // El navegador muestra la superficie del proceso de GPU sin dispositivo Direct3D.
            let r = v
                .parse::<u64>()
                .map_err(|x| x.to_string())
                .and_then(|v| gpu::receive_shared_handle(child.as_handle(), v).map_err(|x| format!("duplicar: {x}")))
                .and_then(|h| gpu::SurfaceView::new(window, h.as_handle()).map_err(|x| format!("vista: {x}")));
            match r {
                Ok(v) => view = Some(v),
                Err(x) => {
                    run.lines.push(format!("vista_padre|FALLA|{x}"));
                    run.surface_ok = Some(false);
                }
            }
            let _ = chan.send(b"vista");
            continue;
        }
        if m == "presentada" {
            if view.is_some() {
                let mut last = 0;
                // DWM tarda unos fotogramas en componer por primera vez una superficie ajena (mas si el
                // equipo esta ocupado): hasta 3 s.
                let seen = (0..180).any(|_| {
                    let _ = rsm_sys::window::wait_for_vblank();
                    window.capture().is_ok_and(|img| {
                        last = img.pixels[(16 * img.width + 16) as usize];
                        same_color(last, CHILD_PIXEL)
                    })
                });
                if !seen {
                    run.lines.push(format!("vista_padre|FALLA|se ve 0x{last:08x}"));
                }
                run.surface_ok = Some(seen);
            }
            view = None;
            let _ = chan.send(b"ok");
            continue;
        }
        run.lines.push(m);
    }
    let _ = child.wait(Some(Duration::from_secs(10)));
    let _ = std::fs::remove_file(&secret);
    let _ = std::fs::remove_dir(&dir);
    run.leaked = tcp.accept().is_ok();
    run
}

fn field<'a>(lines: &'a [String], k: &str) -> Option<&'a str> {
    lines.iter().find_map(|l| l.strip_prefix(k))
}

fn ok(lines: &[String], step: &str) -> bool {
    field(lines, &format!("{step}|")).is_some_and(|v| v.starts_with("ok"))
}

fn base() -> SandboxConfig {
    sandbox::media_config(MediaProfile::Strict)
}

fn with(f: impl FnOnce(&mut SandboxConfig)) -> SandboxConfig {
    let mut c = base();
    f(&mut c);
    c
}

/// Perfil que se propone para el proceso de GPU (ver `docs/GPU.md`): el de medios estricto
/// (sandbox del renderer mas `registryRead`) con win32k. Direct3D habla con el nucleo grafico
/// por llamadas al sistema de win32k (`NtGdiDdDDI*`): sin ellas no se crea ni WARP.
fn proposed() -> SandboxConfig {
    with(|c| {
        c.app_container = "RSmium.Gpu".into();
        c.relax.win32k = true;
    })
}

/// Lo que funciona y lo que no con cada restriccion del sandbox. Imprime la tabla de
/// `docs/GPU.md`; exige que todos los perfiles sigan sin red, sin archivos del usuario y sin
/// procesos, y que el propuesto haga todo lo que el proceso de GPU necesita.
#[test]
fn gpu_sandbox_matrix() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let host = Device::create(Driver::Hardware, false).ok().filter(|d| !d.adapter().is_ok_and(|a| a.software));
    if host.is_none() {
        println!("sin GPU de hardware: solo se comprueba el aislamiento y WARP");
    }
    let data = make_mp4();
    let el = rsm_sys::window::EventLoop::new().unwrap();
    let profiles: Vec<(&str, SandboxConfig)> = vec![
        ("renderer (todo cerrado)", SandboxConfig::default()),
        ("medios estricto (renderer + registryRead)", base()),
        ("+ binarios no Microsoft", with(|c| c.relax.non_microsoft_binaries = true)),
        ("+ codigo dinamico", with(|c| c.relax.dynamic_code = true)),
        ("+ AppContainer normal (no LPAC)", with(|c| c.less_privileged = false)),
        ("+ token sin restringir", with(|c| c.relax.unrestricted_token = true)),
        ("todo relajado salvo win32k", with(|c| {
            c.relax = Relax { capabilities: vec!["registryRead".into()], unrestricted_token: true, win32k: false, dynamic_code: true, non_microsoft_binaries: true };
            c.less_privileged = false;
        })),
        ("propuesto: medios estricto + win32k", proposed()),
        ("renderer + win32k (sin registryRead)", {
            let mut c = proposed();
            c.relax.capabilities.clear();
            c
        }),
        ("todo relajado", with(|c| {
            c.relax = Relax { capabilities: vec!["registryRead".into()], unrestricted_token: true, win32k: true, dynamic_code: true, non_microsoft_binaries: true };
            c.less_privileged = false;
        })),
    ];
    let steps = ["d3d11.dll", "d3dcompiler_47.dll", "dispositivo_gpu", "dispositivo_warp", "compilar_hlsl", "dibujar_gpu", "dibujar_warp", "dcomp", "decodificar_dxva"];
    let mut table = Vec::new();
    for (name, cfg) in profiles {
        let run = run_child(&data, cfg, host.as_ref(), &el);
        println!("== {name}");
        for l in &run.lines {
            println!("   {l}");
        }
        println!("   textura compartida leida por el padre: {:?}", run.shared_ok);
        println!("   superficie del hijo vista en la ventana del padre: {:?}", run.surface_ok);
        for k in ["red|", "archivo|", "listar|", "proceso|"] {
            assert_eq!(field(&run.lines, k), Some("bloqueado"), "{name}: {k}");
        }
        assert!(!run.leaked, "{name}: el hijo no debe llegar al puerto local");
        assert!(field(&run.lines, "panico|").is_none(), "{name}: el hijo entro en panico");
        let mut row = format!("| {name} |");
        for s in steps {
            row.push_str(if ok(&run.lines, s) { " si |" } else { " no |" });
        }
        for r in [run.shared_ok, run.surface_ok] {
            row.push_str(match r {
                Some(true) => " si |",
                Some(false) => " no |",
                None => " - |",
            });
        }
        table.push((name, row, run));
    }
    println!("\n| perfil | {} | textura al padre | superficie al padre |", steps.join(" | "));
    println!("|---|{}---|---|", "---|".repeat(steps.len()));
    for (_, row, _) in &table {
        println!("{row}");
    }
    // El renderer sigue sin poder abrir la GPU: ni siquiera carga d3d11.dll de forma util.
    let renderer = &table[0].2;
    assert!(!ok(&renderer.lines, "dispositivo_gpu"));
    if host.is_some() {
        let p = &table.iter().find(|(n, _, _)| n.starts_with("propuesto:")).unwrap().2;
        for s in ["dispositivo_gpu", "compilar_hlsl", "dibujar_gpu", "decodificar_dxva"] {
            assert!(ok(&p.lines, s), "perfil propuesto: {s} = {:?}", field(&p.lines, &format!("{s}|")));
        }
        assert_eq!(p.shared_ok, Some(true), "el navegador debe poder leer la textura del proceso de GPU");
        assert_eq!(p.surface_ok, Some(true), "el navegador debe poder mostrar la superficie del proceso de GPU");
        assert_eq!(field(&p.lines, "registro_usuario|"), Some("bloqueado"));
        let parent_has_text = rsm_sys::window::clipboard::get_text().is_ok_and(|t| t.is_some_and(|t| !t.is_empty()));
        let clip = field(&p.lines, "portapapeles|").unwrap_or("");
        println!("portapapeles en el perfil propuesto: {clip} (el padre ve texto: {parent_has_text})");
        assert!(clip.starts_with("bloqueado"), "el proceso de GPU no debe leer el portapapeles: {clip}");
    }
}
