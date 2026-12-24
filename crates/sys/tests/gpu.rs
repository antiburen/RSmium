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

/// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
/// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
fn omitida(motivo: impl std::fmt::Display) {
    let prueba = std::thread::current().name().unwrap_or("?").to_string();
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
}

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
fn hardware() -> Option<Device> {
    match Device::create(Driver::Hardware, false) {
        Ok(d) if !d.adapter().is_ok_and(|a| a.software) => Some(d),
        Ok(_) => {
            omitida("el unico adaptador es de software");
            None
        }
        Err(e) => {
            omitida(format_args!("sin GPU de hardware ({e})"));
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
    let Some(dev) = hardware() else { return };
    println!("adaptador: {:?}, nivel 0x{:x}", dev.adapter().unwrap(), dev.feature_level());
    assert!(draw_roundtrip(&dev).unwrap());
}

/// El compositor mezcla con alfa premultiplicado y respeta el recorte.
#[test]
fn compositor_blends_and_clips() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let dev = Device::create(Driver::Warp, false).unwrap();
    let comp = gpu::Compositor::new(&dev).unwrap();
    let src = dev.create_texture(4, 4).unwrap();
    // BGRA premultiplicado: rojo al 50 %.
    dev.upload(&src, &[0, 0, 128, 128].repeat(16), 16).unwrap();
    let dst = dev.create_texture(8, 8).unwrap();
    let q = gpu::Quad { source: gpu::Source::Rgba(&src), uv: [0.0, 0.0, 1.0, 1.0], dst: [0.0, 0.0, 8.0, 8.0], clip: Some([0, 0, 4, 8]), blend: true };
    comp.draw(&dev, &dst, Some([0.0, 0.0, 1.0, 1.0]), &[q]).unwrap();
    let px = dev.read_back(&dst).unwrap();
    let at = |x: usize, y: usize| &px[(y * 8 + x) * 4..(y * 8 + x) * 4 + 4];
    // Dentro del recorte: rojo sobre azul a medias; fuera: azul.
    assert!(close(at(1, 1), &[127, 0, 128, 255]), "{:?}", at(1, 1));
    assert_eq!(at(6, 1), &[255, 0, 0, 255]);
}

/// Un lienzo WebGL opaco se compone volteado (esta abajo primero) y con alfa 1 aunque su
/// textura diga otra cosa; uno de otro dispositivo, con varias muestras o que no se muestrea no
/// se acepta, y su dibujo falla sin tocar nada.
#[test]
fn compositor_draws_opaque_webgl_canvas() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    use gpu::gl::{Format, TextureDesc};
    let dev = Device::create(Driver::Warp, false).unwrap();
    let comp = gpu::Compositor::new(&dev).unwrap();
    let gl = gpu::gl::Device::share(&dev).unwrap();
    let tex = gl.texture(TextureDesc::plain(2, 2, Format::Rgba8)).unwrap();
    // RGBA, la fila de abajo (roja) primero, alfa 0: el alfa de un lienzo opaco no cuenta.
    gl.write_texture(&tex, 0, 0, [0, 0, 2, 2], &[[255, 0, 0, 0], [255, 0, 0, 0], [0, 255, 0, 0], [0, 255, 0, 0]].concat(), 8).unwrap();
    assert!(gpu::gl_layer_usable(&dev, &tex));
    let dst = dev.create_texture(2, 4).unwrap();
    let q = |t| gpu::Quad {
        source: gpu::Source::Gl(t, gpu::GlAlpha::Opaque),
        uv: [0.0, 1.0, 1.0, 0.0],
        dst: [0.0, 0.0, 2.0, 2.0],
        clip: Some([0, 0, 2, 2]),
        blend: false,
    };
    comp.draw(&dev, &dst, Some([0.0, 0.0, 1.0, 1.0]), &[q(&tex)]).unwrap();
    let px = dev.read_back(&dst).unwrap();
    let at = |x: usize, y: usize| &px[(y * 2 + x) * 4..(y * 2 + x) * 4 + 4];
    // BGRA: arriba verde, debajo rojo, opacos; fuera del recorte, el azul del fondo.
    assert_eq!(at(0, 0), &[0, 255, 0, 255]);
    assert_eq!(at(1, 1), &[0, 0, 255, 255]);
    assert_eq!(at(0, 3), &[255, 0, 0, 255]);
    // Un recorte mas ancho que el destino (y que la textura) no dibuja fuera del destino.
    let wide = gpu::Quad { clip: Some([-5, -5, 100, 100]), ..q(&tex) };
    comp.draw(&dev, &dst, Some([0.0, 0.0, 1.0, 1.0]), &[wide]).unwrap();
    let px = dev.read_back(&dst).unwrap();
    let at = |x: usize, y: usize| &px[(y * 2 + x) * 4..(y * 2 + x) * 4 + 4];
    assert_eq!(at(0, 0), &[0, 255, 0, 255]);
    assert_eq!(at(1, 2), &[255, 0, 0, 255], "debajo del destino, el fondo");
    let other = gpu::gl::Device::new(Driver::Warp).unwrap();
    let foreign = other.texture(TextureDesc::plain(2, 2, Format::Rgba8)).unwrap();
    let msaa = gl.texture(TextureDesc { samples: 4, sampled: false, ..TextureDesc::plain(2, 2, Format::Rgba8) }).unwrap();
    let hidden = gl.texture(TextureDesc { sampled: false, ..TextureDesc::plain(2, 2, Format::Rgba8) }).unwrap();
    // Con varias muestras aunque se pueda muestrear (Direct3D lo permite, como Texture2DMS): el
    // sombreador de la composicion lee una sola.
    let msaa_sampled = gl.texture(TextureDesc { samples: 4, sampled: true, ..TextureDesc::plain(2, 2, Format::Rgba8) }).unwrap();
    for t in [&foreign, &msaa, &hidden, &msaa_sampled] {
        assert!(!gpu::gl_layer_usable(&dev, t));
        assert!(comp.draw(&dev, &dst, Some([0.0, 0.0, 0.0, 1.0]), &[q(t)]).is_err());
    }
    assert_eq!(dev.read_back(&dst).unwrap()[..4], [0, 255, 0, 255], "un dibujo rechazado no borra");
}

/// Un lienzo WebGL con alfa se mezcla sobre lo que hay debajo (aqui un color liso, como el fondo
/// de la pagina que pone el proceso de GPU): premultiplicado tal cual, sin premultiplicar
/// multiplicando antes por su alfa.
#[test]
fn compositor_blends_webgl_canvas_with_alpha() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    use gpu::gl::{Format, TextureDesc};
    let dev = Device::create(Driver::Warp, false).unwrap();
    let comp = gpu::Compositor::new(&dev).unwrap();
    let gl = gpu::gl::Device::share(&dev).unwrap();
    let tex = gl.texture(TextureDesc::plain(1, 1, Format::Rgba8)).unwrap();
    let dst = dev.create_texture(1, 1).unwrap();
    let draw = |px: [u8; 4], alpha| {
        gl.write_texture(&tex, 0, 0, [0, 0, 1, 1], &px, 4).unwrap();
        let back = gpu::Quad { source: gpu::Source::Color([0.0, 0.0, 1.0, 1.0]), uv: [0.0; 4], dst: [0.0, 0.0, 1.0, 1.0], clip: None, blend: false };
        let canvas = gpu::Quad { source: gpu::Source::Gl(&tex, alpha), uv: [0.0, 1.0, 1.0, 0.0], dst: [0.0, 0.0, 1.0, 1.0], clip: None, blend: true };
        comp.draw(&dev, &dst, Some([0.0; 4]), &[back, canvas]).unwrap();
        dev.read_back(&dst).unwrap()
    };
    // BGRA. Rojo premultiplicado al 50 % sobre azul: medio rojo y medio azul.
    assert!(close(&draw([128, 0, 0, 128], gpu::GlAlpha::Premultiplied), &[127, 0, 128, 255]));
    // El mismo rojo sin premultiplicar (255 con alfa 128) da lo mismo.
    assert!(close(&draw([255, 0, 0, 128], gpu::GlAlpha::Straight), &[127, 0, 128, 255]));
    // Transparente: queda el azul de debajo.
    assert!(close(&draw([0, 0, 0, 0], gpu::GlAlpha::Premultiplied), &[255, 0, 0, 255]));
    assert!(close(&draw([255, 255, 255, 0], gpu::GlAlpha::Straight), &[255, 0, 0, 255]));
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
    let producer = hardware().unwrap_or_else(|| Device::create(Driver::Warp, false).unwrap());
    let consumer =
        if producer.adapter().unwrap().software { Device::create(Driver::Warp, false).unwrap() } else { Device::create(Driver::Hardware, false).unwrap() };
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
    let dev = hardware().unwrap_or_else(|| Device::create(Driver::Warp, false).unwrap());
    let el = EventLoop::new().unwrap();
    let attrs = WindowAttributes {
        title: "rsm-gpu-prueba".into(),
        size: (320, 200),
        position: Some((40, 40)),
        visible: true,
        activate: false,
        ..WindowAttributes::default()
    };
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
    // Lo presentado, leido de la cadena de intercambio: no depende de que la ventana se vea (una
    // captura de DWM no la ve si otra ventana la tapa). El centro del patron escalado.
    let shown = presenter.presented().unwrap();
    let (sw, sh) = (shown.width(), shown.height());
    let px = dev.read_back(&shown).unwrap();
    let o = ((sh / 2 * sw + sw / 2) * 4) as usize;
    let c = u32::from_le_bytes([px[o], px[o + 1], px[o + 2], px[o + 3]]);
    println!("presentado {sw}x{sh}, centro 0x{c:08x}");
    assert!(c & 0xFF > 0xC0 && (c >> 8) & 0xFF > 0x80, "no se presento la textura: 0x{c:08x}");
    drop(shown);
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
    let dev = hardware().unwrap_or_else(|| Device::create(Driver::Warp, false).unwrap());
    let el = EventLoop::new().unwrap();
    let attrs = WindowAttributes {
        title: "rsm-gpu-superficie".into(),
        size: (320, 200),
        position: Some((80, 80)),
        visible: true,
        activate: false,
        ..WindowAttributes::default()
    };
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
    if rsm_sys::system::session_disconnected() {
        omitida("sesion desconectada: no se comprueba que Windows componga la superficie");
    } else {
        let img = win.capture().unwrap();
        let c = img.pixels[(img.height / 2 * img.width + img.width / 2) as usize];
        println!("captura {}x{}, centro 0x{c:08x}", img.width, img.height);
        assert!(same_color(c, 0xFF00_7FFF), "no se ve la superficie: 0x{c:08x}");
    }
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
                    // El camino del proceso de GPU: copia a una textura propia y conversion
                    // NV12 a RGB con el compositor, sin pasar por la CPU.
                    let vt = dev.create_video_texture(fmt.coded_width & !1, fmt.coded_height & !1)?;
                    f.copy_to_gpu(dev, &vt)?;
                    let out = dev.create_texture(fmt.width, fmt.height)?;
                    let comp = gpu::Compositor::new(dev)?;
                    let (cw, ch) = (vt.width() as f32, vt.height() as f32);
                    let uv = [fmt.crop_x as f32 / cw, fmt.crop_y as f32 / ch, (fmt.crop_x + fmt.width) as f32 / cw, (fmt.crop_y + fmt.height) as f32 / ch];
                    let q = gpu::Quad {
                        source: gpu::Source::Nv12(&vt, gpu::yuv_matrix(0, false)),
                        uv,
                        dst: [0.0, 0.0, fmt.width as f32, fmt.height as f32],
                        clip: None,
                        blend: false,
                    };
                    comp.draw(dev, &out, Some([0.0; 4]), &[q])?;
                    let px = dev.read_back(&out)?;
                    let row = (fmt.height / 2) as usize * fmt.width as usize * 4;
                    let g: u32 = (0..fmt.width as usize).map(|x| u32::from(px[row + x * 4 + 1])).sum::<u32>() / fmt.width;
                    let y = mid(&d, w as usize);
                    let expect = ((f64::from(y) - 16.0) * 255.0 / 219.0).clamp(0.0, 255.0) as u32;
                    if g.abs_diff(expect) > 4 {
                        return Err(std::io::Error::other(format!("NV12 compuesto: verde {g}, esperado {expect}")));
                    }
                    y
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
    let Some(_) = hardware() else { return };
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

/// Fotogramas que da un decodificador H.264 de configuracion (el de Media Source Extensions y
/// el del proceso de GPU) con todas las muestras dentro y sin vaciarlo: lo que veria el
/// reproductor al acabarse lo que la pagina ha anadido. Se espera a que salgan, no un plazo:
/// el limite solo corta un decodificador que no los da nunca.
fn frames_without_draining(device: Option<&Device>, low_latency: bool) -> u32 {
    let demux = Demuxer::open(Arc::new(Mem(make_mp4())), Container::Mp4, Duration::from_secs(20)).unwrap();
    let v = demux.streams().iter().find(|s| s.kind == StreamKind::Video).map(|s| s.index).unwrap();
    demux.select(v, true).unwrap();
    let (_, w, h, header) = demux.video_config(v).unwrap();
    let mut dec = match device {
        Some(d) => rsm_sys::media::VideoDecoder::h264_gpu(w, h, &header, d, low_latency).unwrap(),
        None => rsm_sys::media::VideoDecoder::h264(w, h, &header, low_latency).unwrap(),
    };
    let mut frames = 0;
    loop {
        match demux.read().unwrap() {
            Demuxed::Packet(p) => {
                while !dec.push(&p).unwrap() {
                    frames += u32::from(dec.pull().unwrap().is_some());
                }
            }
            Demuxed::StreamEnd(_) => break,
            _ => {}
        }
        while dec.pull().unwrap().is_some() {
            frames += 1;
        }
    }
    let give_up = std::time::Instant::now() + Duration::from_secs(20);
    while frames < VFRAMES && std::time::Instant::now() < give_up {
        match dec.pull().unwrap() {
            Some(_) => frames += 1,
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    frames
}

/// Con baja latencia, el decodificador no se guarda fotogramas: sin ella, el de software retiene
/// unos 15 y el reloj de Media Source Extensions se paraba medio segundo antes del final de lo
/// anadido (Chrome llega al final).
#[test]
fn low_latency_h264_gives_every_frame_without_draining() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    assert_eq!(frames_without_draining(None, true), VFRAMES, "por software");
    let Some(_) = hardware() else { return };
    let dev = Device::create(Driver::Hardware, true).unwrap();
    assert_eq!(frames_without_draining(Some(&dev), true), VFRAMES, "por DXVA");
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
    step(
        chan,
        "dispositivo_gpu",
        hw.as_ref().map_err(|x| x.to_string()).and_then(|d| d.adapter().map(|a| format!("{} (0x{:04x})", a.description, a.vendor_id)).map_err(e)),
    );
    let warp = Device::create(Driver::Warp, false);
    step(chan, "dispositivo_warp", warp.as_ref().map(|_| String::new()).map_err(|x| x.to_string()));
    step(
        chan,
        "compilar_hlsl",
        gpu::compile(gpu::BLIT_HLSL, "vs", ShaderStage::Vertex)
            .and_then(|v| gpu::compile(gpu::BLIT_HLSL, "ps", ShaderStage::Pixel).map(|p| format!("{} + {} bytes", v.len(), p.len()))),
    );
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
        (Ok(d), Ok(m)) => decode(Arc::new(Shared(m, len)), Some(&d))
            .map_err(e)
            .and_then(|(n, g, _)| if g { Ok(format!("{n} fotogramas en la GPU")) } else { Err(format!("{n} fotogramas, no en la GPU")) }),
        (Err(x), _) => Err(e(x)),
        (_, Err(x)) => Err(format!("memoria compartida: {x}")),
    };
    step(chan, "decodificar_dxva", dxva);
    let _ = chan.send(format!("estado_final|{:?}", sandbox::current_status()).as_bytes());
    let _ = chan.send(format!("verificado_gpu|{}", if sandbox::verify_current_gpu().is_ok() { "ok" } else { "no" }).as_bytes());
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
    /// No se miro la ventana: la sesion esta desconectada.
    surface_skipped: bool,
    leaked: bool,
}

fn run_child(data: &[u8], base: SandboxConfig, consumer: Option<&Device>, el: &rsm_sys::window::EventLoop) -> Run {
    // Una ventana por hijo: DirectComposition admite un solo objetivo por ventana.
    let attrs = rsm_sys::window::WindowAttributes {
        title: "rsm-gpu-sandbox".into(),
        size: (200, 120),
        position: Some((120, 120)),
        visible: true,
        activate: false,
        ..Default::default()
    };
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
    let (child, chan) = match sandbox::launch(&cfg) {
        Ok(x) => x,
        Err(e) => {
            // Falla cerrado: ni siquiera arranco. Lo decide `run_child_retrying`.
            let _ = std::fs::remove_file(&secret);
            return Run { lines: vec![format!("canal|lanzamiento: {e}")], shared_ok: None, surface_ok: None, surface_skipped: false, leaked: false };
        }
    };
    let shm = SharedMemory::create(data.len()).unwrap();
    shm.write(0, data).unwrap();
    let h = shm.share_with(child.as_handle(), SharedAccess::ReadOnly).unwrap();
    let params =
        format!("{}\n{}\n{}\n{}\n{}", h.0, data.len(), tcp.local_addr().unwrap(), secret.display(), rsm_sys::system::system_directory().unwrap().display());
    let mut run = Run { lines: Vec::new(), shared_ok: None, surface_ok: None, surface_skipped: false, leaked: false };
    let mut view: Option<gpu::SurfaceView> = None;
    // El canal se lee en otro hilo y este atiende los mensajes de la ventana mientras espera: con
    // el equipo cargado el hijo tarda, y una ventana sin atender 5 s pasa a «no responde» y DWM
    // la sustituye por un fantasma blanco, que es lo que se capturaba (no la superficie).
    let chan = std::sync::Arc::new(chan);
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = chan.clone();
    std::thread::spawn(move || {
        loop {
            let m = reader.recv();
            let end = m.is_err();
            if tx.send(m).is_err() || end {
                return;
            }
        }
    });
    loop {
        let m = loop {
            el.pump();
            match rx.recv_timeout(Duration::from_millis(15)) {
                Ok(m) => break m,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break Err(rsm_sys::ipc::IpcError::Disconnected),
            }
        };
        let m = match m {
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
            // Con la sesion desconectada no se puede saber si se ve: queda sin comprobar.
            run.surface_skipped = view.is_some() && rsm_sys::system::session_disconnected();
            if view.is_some() && !run.surface_skipped {
                let mut last = 0;
                // DWM tarda unos fotogramas en componer por primera vez una superficie ajena, y
                // mucho mas con el equipo cargado: hasta 10 s de reloj.
                let until = std::time::Instant::now() + Duration::from_secs(10);
                let seen = std::iter::from_fn(|| (std::time::Instant::now() < until).then_some(())).any(|_| {
                    el.pump();
                    let _ = rsm_sys::window::wait_for_vblank();
                    std::thread::sleep(Duration::from_millis(10));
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

/// El padre vio en su ventana la superficie del hijo (o no pudo mirar, y tampoco fallo).
fn surface_seen(run: &Run) -> bool {
    run.surface_ok == Some(true) || (run.surface_skipped && run.surface_ok.is_none())
}

/// Con el equipo muy cargado un hijo puede no llegar a arrancar, perder el canal o tardar mas
/// de la cuenta en que DWM componga: se repite hasta tres veces. Lo que importa no se relaja:
/// cada intento que llega al final se comprueba entero (aislamiento incluido), y para el perfil
/// que debe funcionar se exige que al menos uno lo haga todo.
fn run_child_retrying(data: &[u8], cfg: &SandboxConfig, consumer: Option<&Device>, el: &rsm_sys::window::EventLoop, must_work: bool) -> Run {
    let mut last = None;
    for attempt in 1..=3 {
        let run = run_child(data, cfg.clone(), consumer, el);
        let broken = field(&run.lines, "canal|").is_some() || field(&run.lines, "red|").is_none();
        let incomplete = must_work && consumer.is_some() && (run.shared_ok != Some(true) || !surface_seen(&run) || !ok(&run.lines, "decodificar_dxva"));
        if !broken {
            // Aunque se repita, el aislamiento de este intento debe ser completo.
            for k in ["red|", "archivo|", "listar|", "proceso|"] {
                assert_eq!(field(&run.lines, k), Some("bloqueado"), "{k} (intento {attempt})");
            }
            assert!(!run.leaked, "el hijo no debe llegar al puerto local (intento {attempt})");
        }
        if !broken && !incomplete {
            return run;
        }
        println!(
            "   intento {attempt} incompleto (equipo cargado?): {:?}",
            run.lines.iter().filter(|l| l.contains("FALLA") || l.starts_with("canal|")).collect::<Vec<_>>()
        );
        last = Some(run);
    }
    last.expect("al menos un intento")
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
    // El que usa de verdad el navegador.
    sandbox::gpu_config()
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
        omitida("sin GPU de hardware: solo se comprueba el aislamiento y WARP");
    }
    let data = make_mp4();
    let el = rsm_sys::window::EventLoop::new().unwrap();
    let profiles: Vec<(&str, SandboxConfig)> = vec![
        ("renderer (todo cerrado)", SandboxConfig::default()),
        ("medios estricto (renderer + registryRead + lpacAppExperience)", base()),
        ("+ binarios no Microsoft", with(|c| c.relax.non_microsoft_binaries = true)),
        ("+ codigo dinamico", with(|c| c.relax.dynamic_code = true)),
        ("+ AppContainer normal (no LPAC)", with(|c| c.less_privileged = false)),
        ("+ token sin restringir", with(|c| c.relax.unrestricted_token = true)),
        (
            "todo relajado salvo win32k",
            with(|c| {
                c.relax = Relax {
                    capabilities: vec!["registryRead".into()],
                    unrestricted_token: true,
                    win32k: false,
                    dynamic_code: true,
                    non_microsoft_binaries: true,
                };
                c.less_privileged = false;
            }),
        ),
        ("propuesto: medios estricto + win32k", proposed()),
        ("renderer + win32k (sin registryRead)", {
            let mut c = proposed();
            c.relax.capabilities.clear();
            c
        }),
        (
            "todo relajado",
            with(|c| {
                c.relax = Relax {
                    capabilities: vec!["registryRead".into()],
                    unrestricted_token: true,
                    win32k: true,
                    dynamic_code: true,
                    non_microsoft_binaries: true,
                };
                c.less_privileged = false;
            }),
        ),
    ];
    let steps =
        ["d3d11.dll", "d3dcompiler_47.dll", "dispositivo_gpu", "dispositivo_warp", "compilar_hlsl", "dibujar_gpu", "dibujar_warp", "dcomp", "decodificar_dxva"];
    let mut table = Vec::new();
    for (name, cfg) in profiles {
        let must = name.starts_with("propuesto:");
        let run = run_child_retrying(&data, &cfg, host.as_ref(), &el, must);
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
        if p.surface_skipped {
            omitida("sesion desconectada: no se comprueba que se vea la superficie del proceso de GPU");
        }
        assert!(surface_seen(p), "el navegador debe poder mostrar la superficie del proceso de GPU");
        assert_eq!(field(&p.lines, "registro_usuario|"), Some("bloqueado"));
        assert_eq!(field(&p.lines, "verificado_gpu|"), Some("ok"), "el hijo pasa la verificacion del proceso de GPU tras usar la GPU");
        let parent_has_text = rsm_sys::window::clipboard::get_text().is_ok_and(|t| t.is_some_and(|t| !t.is_empty()));
        let clip = field(&p.lines, "portapapeles|").unwrap_or("");
        println!("portapapeles en el perfil propuesto: {clip} (el padre ve texto: {parent_has_text})");
        assert!(clip.starts_with("bloqueado"), "el proceso de GPU no debe leer el portapapeles: {clip}");
    }
}
