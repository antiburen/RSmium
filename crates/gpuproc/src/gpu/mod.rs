//! Proceso de GPU: el unico con el controlador del fabricante cargado.
//!
//! Lo lanza el navegador con [`rsm_sys::sandbox::gpu_config`] (el sandbox del proceso de medios
//! mas win32k, que Direct3D necesita; ver `docs/GPU.md`) y solo habla con el. Compone cada
//! ventana a partir de sus pixeles en memoria compartida y de los videos que decodifica aqui
//! mismo con DXVA, y presenta en una superficie de composicion que el navegador muestra sin
//! cargar Direct3D. Los fotogramas de video no salen nunca de la GPU.
//!
//! Un solo hilo atiende el canal: el contexto de Direct3D no admite varios a la vez, y asi una
//! orden no puede pisar a otra.

mod video;

use rsm_protocol::Rect;
use rsm_protocol::gpu::{FromGpu, GPU_PROTOCOL_VERSION, GlLayer, MAX_GPU_DAMAGE, MAX_GPU_MESSAGE, ToGpu, VideoLayer};
use rsm_sys::gpu::{Compositor, Device, Driver, GlAlpha, Quad, Source, SurfaceProducer, Texture};
use rsm_sys::ipc::{Limits, SharedAccess, SharedHandle, SharedMemory};
use rsm_sys::sandbox;
use std::collections::HashMap;
use std::os::windows::io::AsRawHandle;
use std::time::Duration;
use video::Videos;

/// Argumento con el que el navegador lanza este proceso.
pub const ARG: &str = "--gpu";
/// Variable de entorno equivalente, para lanzarlo desde un binario de pruebas.
pub const ENV: &str = "RSM_GPU";
/// Comportamiento de prueba, que solo puede fijar el navegador (el entorno del hijo es una lista
/// cerrada): `colgado`, `hostil` (basura tras el saludo), `caida`, `sin-gpu`, `perdida` (pierde
/// el dispositivo en la primera presentacion), `escritor` (intenta escribir en los pixeles de las
/// ventanas; si pudiera, terminaria con 77), `ajeno` (contesta con superficies que no se pidieron)
/// `handle` (entrega un handle que no es una superficie), `caida-gl` (termina al recibir ordenes
/// de WebGL, como si el controlador fallara en mitad de un dibujo), `gl-lento` (tarda 5 s en
/// contestar cada `readPixels`: la respuesta esta en camino mucho tiempo), `sin-superficies`
/// (no puede crear ninguna superficie: contesta `SurfaceFailed`), `nace-muerto` (el primer intento
/// de lanzarlo muere al nacer, como si el sistema no pudiera cargarlo), `vaciado-mudo` (no contesta a los
/// vaciados de video pero si al latido: deja a un reproductor esperando para siempre),
/// `colgado-al-vaciar` (deja de contestar a todo, latido incluido, al recibir un vaciado de video),
/// `lento` (trabaja 20 s antes de
/// saludar), `dormido` (duerme 60 s antes de saludar) y `vueltas` (trabaja sin parar y nunca saluda).
pub const ENV_TEST: &str = "RSM_GPU_PRUEBA";
/// Solo en pruebas (con [`ENV_TEST`]): numero de intento de lanzamiento (0 el primero), para
/// el modo `nace-muerto`.
pub const ENV_ATTEMPT: &str = "RSM_GPU_INTENTO";
/// Superficies (ventanas) por proceso.
const MAX_SURFACES: usize = 64;
/// Codigos de `rsm_webgl::gl::remote::Request` que atiende el proceso de GPU fuera de los contextos.
const GL_VIDEO_TEXTURE_AT: u8 = 7;
const GL_VIDEO_PIXELS_AT: u8 = 8;
const GL_READ_PIXELS: u8 = 1;

/// Contextos WebGL por proceso (el navegador limita ademas los de cada pagina).
pub const MAX_GL_CONTEXTS: usize = 256;

pub fn channel_limits() -> Limits {
    Limits { max_message: MAX_GPU_MESSAGE, max_queued_bytes: 64 << 20, write_timeout: Some(Duration::from_secs(10)), read_timeout: None }
}

/// Si este proceso aislado se lanzo como proceso de GPU, lo ejecuta y no vuelve.
pub fn child_entry() {
    let by_arg = std::env::args().nth(1).as_deref() == Some(ARG);
    if by_arg || std::env::var_os(ENV).is_some() {
        child_main(std::env::var(ENV_TEST).ok());
    }
}

fn child_main(test: Option<String>) -> ! {
    // Prueba `nace-muerto`: el primer intento muere al nacer, sin decir nada, como cuando el
    // sistema no puede cargar el proceso (con el equipo saturado: 0xC0000142).
    if test.as_deref() == Some("nace-muerto") && std::env::var(ENV_ATTEMPT).ok().as_deref() == Some("0") {
        std::process::exit(0xC000_0142_u32 as i32);
    }
    // Como `main_entry`, para quien entre por aqui sin pasar por el (los binarios de prueba): el
    // modo de error heredado es global en el padre, y otro hilo suyo puede cambiarlo mientras crea
    // este proceso, que entonces no pasaria la comprobacion.
    sandbox::quiet_errors();
    // Antes de nada: sin el aislamiento previsto no se carga el controlador.
    if sandbox::verify_current_gpu().is_err() {
        std::process::exit(2);
    }
    let chan = match sandbox::child_channel(channel_limits()) {
        Ok(c) => c,
        Err(_) => std::process::exit(3),
    };
    let send = |m: FromGpu| chan.send(&m.encode()).is_ok();
    // Pruebas de arranque lento, con el plazo sin avanzar de siempre (15 s): `lento` trabaja 20 s
    // antes de saludar (avanza, como con el equipo saturado), `dormido` duerme 60 s (no avanza,
    // como uno colgado) y `tarde` duerme 3 s (llega despues de que la pagina pregunte).
    match std::env::var(ENV_TEST).ok().as_deref() {
        Some("lento") => {
            let t = std::time::Instant::now();
            let mut x = 0u64;
            while t.elapsed() < Duration::from_secs(20) {
                x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1));
            }
        }
        Some("dormido") => std::thread::sleep(Duration::from_secs(60)),
        // `vueltas`: no deja de trabajar y nunca saluda (como uno perdido en un bucle).
        Some("vueltas") => {
            let mut x = 0u64;
            loop {
                x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1));
            }
        }
        Some("tarde") => std::thread::sleep(Duration::from_secs(3)),
        _ => {}
    }
    if !send(FromGpu::Hello { version: GPU_PROTOCOL_VERSION }) {
        std::process::exit(4);
    }
    let test = test.as_deref();
    if test == Some("hostil") {
        let _ = chan.send(&[0xFF, 0xFF, 0xFF]);
        let _ = chan.send(&FromGpu::SurfaceReady { surface: 999, handle: 4 }.encode());
    }
    let info = |error: String| FromGpu::Info {
        description: String::new(),
        vendor: 0,
        device: 0,
        driver: 0,
        software: false,
        dxva_h264: false,
        dxva_hevc: false,
        dxva_vp9: (0, 0),
        dxva_vp9_10: (0, 0),
        error,
    };
    // `sin-gpu` ni toca el controlador: como un equipo sin GPU (antes creaba el dispositivo igual, y
    // con la GPU ocupada por otros procesos eso podia tardar minutos).
    let device = match test {
        Some("sin-gpu") => Err("sin GPU (prueba)".to_string()),
        _ => {
            // El controlador de NVIDIA pide, dos veces por dispositivo, su gancho de captura, que
            // no es de Microsoft: el sistema lo rechaza pero puede tardar minutos en hacerlo
            // (docs/GPU.md). Se contesta antes que no esta. Si no se puede, sigue como antes.
            let _ = rsm_sys::gpu::refuse_library_load("nvwgf2umx.dll", "nvspcap64.dll");
            Device::create(Driver::Hardware, true).map_err(|e| e.to_string())
        }
    };
    let device = match device {
        Ok(d) => d,
        Err(e) => {
            send(info(clip(&e)));
            std::process::exit(0);
        }
    };
    let adapter = device.adapter().ok();
    let compositor = Compositor::new(&device);
    // Pruebas: `sin-dxva` hace como si la GPU no decodificara video (se decodifica en el proceso de medios).
    let sin_dxva = test == Some("sin-dxva");
    let dxva_h264 = !sin_dxva && rsm_sys::media::VideoDecoder::h264_gpu(1280, 720, &[], &device, true).is_ok();
    let dxva_hevc = !sin_dxva && device.supports_hw_codec(rsm_sys::gpu::HwCodec::HevcMain);
    let vp9_max = |c| if sin_dxva { (0, 0) } else { device.hw_codec_max(c).unwrap_or((0, 0)) };
    let (dxva_vp9, dxva_vp9_10) = (vp9_max(rsm_sys::gpu::HwCodec::Vp9Profile0), vp9_max(rsm_sys::gpu::HwCodec::Vp9Profile2));
    let error = match (&adapter, &compositor) {
        (None, _) => "adaptador desconocido".to_string(),
        (_, Err(e)) => format!("compositor: {e}"),
        _ => String::new(),
    };
    let a = adapter.unwrap_or(rsm_sys::gpu::AdapterInfo {
        description: String::new(),
        vendor_id: 0,
        device_id: 0,
        dedicated_video_memory: 0,
        software: true,
        driver_version: 0,
    });
    send(FromGpu::Info {
        description: clip(&a.description),
        vendor: a.vendor_id,
        device: a.device_id,
        driver: a.driver_version,
        software: a.software,
        dxva_h264,
        dxva_hevc,
        dxva_vp9,
        dxva_vp9_10,
        error: error.clone(),
    });
    let Ok(compositor) = compositor.map_err(|_| ()).and_then(|c| if error.is_empty() { Ok(c) } else { Err(()) }) else { std::process::exit(0) };
    match test {
        Some("colgado") => loop {
            std::thread::sleep(Duration::from_secs(3600));
        },
        Some("caida") => std::process::exit(9),
        _ => {}
    }
    let mode = match test {
        Some("perdida") => Mode::Lose,
        Some("escritor") => Mode::Writer,
        Some("ajeno") => Mode::Foreign,
        Some("handle") => Mode::BadHandle,
        Some("caida-gl") => Mode::GlCrash,
        Some("gl-lento") => Mode::GlSlow,
        Some("sin-superficies") => Mode::NoSurfaces,
        Some("vaciado-mudo") => Mode::DrainMute,
        Some("colgado-al-vaciar") => Mode::DrainHang,
        _ => Mode::Normal,
    };
    let mut gpu = Gpu {
        device,
        compositor,
        surfaces: HashMap::new(),
        videos: Videos::default(),
        gl: HashMap::new(),
        gl_budget: rsm_webgl_gpu::Budget::new(rsm_webgl_gpu::DEFAULT_BUDGET),
        mode,
        pixel_target: None,
    };
    loop {
        let Ok(bytes) = chan.recv() else { std::process::exit(0) };
        // El navegador no deberia mandar nada invalido; si lo hace, se ignora.
        let Ok(m) = ToGpu::decode(&bytes) else { continue };
        if gpu.mode == Mode::DrainHang && matches!(m, ToGpu::VideoDrain { .. }) {
            gpu.mode = Mode::Hung;
        }
        if gpu.mode == Mode::Hung {
            continue;
        }
        let mut replies = gpu.handle(m);
        // Prueba `vaciado-mudo`: contesta a todo menos a los vaciados de video.
        if gpu.mode == Mode::DrainMute {
            replies.retain(|r| !matches!(r, FromGpu::VideoDrained { .. }));
        }
        for r in replies {
            if !send(r) {
                std::process::exit(0);
            }
        }
        if let Some(e) = gpu.device.removed_reason() {
            send(FromGpu::DeviceLost { reason: clip(&e.to_string()) });
            std::process::exit(0);
        }
    }
}

fn clip(s: &str) -> String {
    s.chars().take(200).collect()
}

struct Surface {
    producer: SurfaceProducer,
    width: u32,
    height: u32,
    content: Texture,
    pixels: Option<(SharedMemory, u32, u32)>,
    /// El contenido no se ha subido entero desde que se creo o cambio de tamano.
    stale: bool,
    /// Se ha presentado algo con este tamano (lo mira `ReadSurface`).
    #[cfg_attr(not(feature = "pruebas"), allow(dead_code))]
    shown: bool,
}

/// Comportamiento de prueba (ver [`ENV_TEST`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    Lose,
    Writer,
    Foreign,
    BadHandle,
    GlCrash,
    GlSlow,
    /// Ninguna superficie se puede crear (como sin memoria de video): contesta `SurfaceFailed`.
    NoSurfaces,
    /// No contesta a los vaciados de video (`VideoDrained`); al latido, si.
    DrainMute,
    /// Al recibir un vaciado de video pasa a [`Mode::Hung`].
    DrainHang,
    /// No contesta a nada (como colgado): el latido del navegador lo expulsa.
    Hung,
}

struct Gpu {
    device: Device,
    compositor: Compositor,
    surfaces: HashMap<u32, Surface>,
    videos: Videos,
    /// Contextos WebGL, por el numero que les da el navegador. Usan el mismo dispositivo y el
    /// mismo hilo que la composicion.
    gl: HashMap<u32, rsm_webgl_gpu::Server>,
    /// Memoria de video de los lienzos de todos los contextos de este proceso.
    gl_budget: std::sync::Arc<rsm_webgl_gpu::Budget>,
    mode: Mode,
    /// Destino de la ultima lectura de un fotograma de video (se reutiliza si el tamano no
    /// cambia: cada lectura no crea una textura nueva).
    pixel_target: Option<(u32, u32, Texture)>,
}

impl Gpu {
    fn handle(&mut self, m: ToGpu) -> Vec<FromGpu> {
        match m {
            ToGpu::Ping { seq } => vec![FromGpu::Pong { seq }],
            ToGpu::CreateSurface { surface, width, height } => {
                // Sin superficie se contesta igual: el navegador cuenta las que se quedan sin
                // respuesta y, con muchas, da el proceso por roto.
                if self.mode == Mode::NoSurfaces || (self.surfaces.len() >= MAX_SURFACES && !self.surfaces.contains_key(&surface)) {
                    return vec![FromGpu::SurfaceFailed { surface }];
                }
                let made = SurfaceProducer::new(&self.device, width, height).and_then(|p| Ok((p, self.device.create_texture(width, height)?)));
                match made {
                    Ok((producer, content)) => {
                        let mut handle = producer.handle().as_raw_handle() as usize as u64;
                        let mut reply = surface;
                        match self.mode {
                            Mode::Foreign => reply = surface.wrapping_add(1000),
                            Mode::BadHandle => handle = 4,
                            _ => {}
                        }
                        if reply != surface {
                            return vec![FromGpu::SurfaceReady { surface: reply, handle }];
                        }
                        self.surfaces.insert(surface, Surface { producer, width, height, content, pixels: None, stale: true, shown: false });
                        vec![FromGpu::SurfaceReady { surface, handle }]
                    }
                    Err(_) => vec![FromGpu::SurfaceFailed { surface }],
                }
            }
            ToGpu::Pixels { surface, handle, len, width, height } => {
                if self.mode == Mode::Writer
                    && let Some(m) =
                        usize::try_from(len).ok().and_then(|len| SharedMemory::open_received(SharedHandle(handle), len, SharedAccess::ReadWrite).ok())
                {
                    // Un handle de solo lectura no deberia mapearse para escribir.
                    if m.write(0, &[0xEE; 64]).is_ok() {
                        std::process::exit(77);
                    }
                    std::mem::forget(m);
                }
                let shm = usize::try_from(len).ok().and_then(|len| SharedMemory::open_received(SharedHandle(handle), len, SharedAccess::ReadOnly).ok());
                if let (Some(s), Some(shm)) = (self.surfaces.get_mut(&surface), shm) {
                    s.pixels = Some((shm, width, height));
                    s.stale = true;
                }
                vec![]
            }
            ToGpu::Present { surface, seq, width, height, full, damage, videos, gl } => {
                if self.mode == Mode::Lose {
                    // Prueba: como si el controlador se hubiera reiniciado.
                    return vec![FromGpu::DeviceLost { reason: "dispositivo perdido (prueba)".into() }];
                }
                let _ = self.present(surface, width, height, full, &damage, &videos, &gl);
                vec![FromGpu::Presented { surface, seq }]
            }
            ToGpu::DestroySurface { surface } => {
                self.surfaces.remove(&surface);
                vec![]
            }
            // Solo el binario de las pruebas lee lo presentado; el publicado no contesta.
            #[cfg(feature = "pruebas")]
            ToGpu::ReadSurface { surface } => self.read_surface(surface),
            #[cfg(not(feature = "pruebas"))]
            ToGpu::ReadSurface { .. } => vec![],
            ToGpu::GlCommands { context, data } => {
                if self.mode == Mode::GlCrash {
                    std::process::exit(9);
                }
                // Sin datos: el navegador cierra el contexto (no hay respuesta).
                if data.0.is_empty() {
                    self.gl.remove(&context);
                    return vec![];
                }
                // Lectura de un fotograma de video (la pide el navegador, nunca el renderer): no
                // es de ningun contexto.
                let tag = data.0.first().copied();
                // Prueba `gl-lento`.
                if self.mode == Mode::GlSlow && tag == Some(GL_READ_PIXELS) {
                    std::thread::sleep(Duration::from_secs(5));
                }
                if tag == Some(GL_VIDEO_PIXELS_AT) {
                    let reply = self.video_pixels(&data.0);
                    return vec![FromGpu::GlReply { context, data: rsm_protocol::Bytes(reply) }];
                }
                if !self.gl.contains_key(&context) {
                    if self.gl.len() >= MAX_GL_CONTEXTS {
                        let lost = rsm_webgl::gl::remote::Reply::Lost.encode();
                        return vec![FromGpu::GlReply { context, data: rsm_protocol::Bytes(lost) }];
                    }
                    self.gl.insert(context, rsm_webgl_gpu::Server::shared(&self.device, self.gl_budget.clone()));
                }
                let server = self.gl.get_mut(&context).expect("creado");
                let reply = if tag == Some(GL_VIDEO_TEXTURE_AT) {
                    // `texImage2D(video)`: el fotograma se dibuja en la textura sin salir de la GPU.
                    let (videos, compositor, device) = (&self.videos, &self.compositor, &self.device);
                    server.handle_with_video(&data.0, &mut |stream, frame, rtv, w, h, flip| match videos.frame_for_read(stream, frame) {
                        Some((tex, uv, m)) => compositor.draw_video(device, rtv, w, h, tex, uv, m, flip).is_ok(),
                        None => false,
                    })
                } else {
                    server.handle(&data.0)
                };
                vec![FromGpu::GlReply { context, data: rsm_protocol::Bytes(reply) }]
            }
            m => self.videos.handle(&self.device, m),
        }
    }

    /// Fotograma `frame` del flujo `stream` en BGRA (reducido a [`rsm_webgl::gl::remote::MAX_VIDEO_PIXELS`]):
    /// respuesta `Bytes` con ancho y alto delante, o `NoPixels`.
    fn video_pixels(&mut self, data: &[u8]) -> Vec<u8> {
        use rsm_webgl::gl::remote::{MAX_VIDEO_PIXELS, Reply, Request};
        let Ok(Request::VideoPixelsAt { stream, frame }) = Request::decode(data) else { return Reply::NoPixels.encode() };
        let Some((tex, uv, m)) = self.videos.frame_for_read(stream, frame) else { return Reply::NoPixels.encode() };
        // El compositor salta los cuadros con coordenadas no finitas: la textura reutilizada
        // conservaria la lectura anterior (quiza de otra pagina).
        if !uv.iter().all(|v| v.is_finite()) {
            return Reply::NoPixels.encode();
        }
        let w = ((uv[2] - uv[0]) * tex.width() as f32).round().max(1.0);
        let h = ((uv[3] - uv[1]) * tex.height() as f32).round().max(1.0);
        let k = (MAX_VIDEO_PIXELS as f32 / (w * h)).sqrt().min(1.0);
        let (w, h) = (((w * k) as u32).max(1), ((h * k) as u32).max(1));
        if self.pixel_target.as_ref().is_none_or(|t| (t.0, t.1) != (w, h)) {
            self.pixel_target = None;
            match self.device.create_texture(w, h) {
                Ok(t) => self.pixel_target = Some((w, h, t)),
                Err(_) => return Reply::NoPixels.encode(),
            }
        }
        let Some((_, _, target)) = &self.pixel_target else { return Reply::NoPixels.encode() };
        let read = || -> std::io::Result<Vec<u8>> {
            let q = Quad { source: Source::Nv12(tex, m), uv, dst: [0.0, 0.0, w as f32, h as f32], clip: None, blend: false };
            // Se borra antes: nada de una lectura anterior puede quedar en la respuesta.
            self.compositor.draw(&self.device, target, Some([0.0, 0.0, 0.0, 1.0]), &[q])?;
            self.device.read_back(target)
        };
        match read() {
            Ok(px) if px.len() == w as usize * h as usize * 4 => {
                let mut out = Vec::with_capacity(8 + px.len());
                out.extend_from_slice(&w.to_le_bytes());
                out.extend_from_slice(&h.to_le_bytes());
                out.extend_from_slice(&px);
                Reply::Bytes(out).encode()
            }
            _ => Reply::NoPixels.encode(),
        }
    }

    /// Lo presentado en `surface`, en trozos de filas enteras que quepan en un mensaje.
    #[cfg(feature = "pruebas")]
    fn read_surface(&mut self, surface: u32) -> Vec<FromGpu> {
        let read = self.surfaces.get(&surface).filter(|s| s.shown).and_then(|s| {
            let pixels = s.producer.presented().and_then(|t| self.device.read_back(&t)).ok()?;
            Some((s.width, s.height, pixels))
        });
        let Some((width, height, pixels)) = read else {
            return vec![FromGpu::SurfacePixels { surface, y: 0, width: 1, height: 1, data: rsm_protocol::Bytes(vec![]) }];
        };
        let row = width as usize * 4;
        let rows = (rsm_protocol::gpu::MAX_GPU_PACKET / row).max(1);
        let chunk = |(i, c): (usize, &[u8])| FromGpu::SurfacePixels { surface, y: (i * rows) as u32, width, height, data: rsm_protocol::Bytes(c.to_vec()) };
        pixels.chunks(rows * row).enumerate().map(chunk).collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn present(&mut self, surface: u32, width: u32, height: u32, full: bool, damage: &[Rect], videos: &[VideoLayer], gl: &[GlLayer]) -> std::io::Result<()> {
        let Some(s) = self.surfaces.get_mut(&surface) else { return Ok(()) };
        // Sin los pixeles de este tamano no se toca nada: redimensionar antes dejaria en pantalla
        // memoria sin iniciar.
        let Some((shm, pw, ph)) = &s.pixels else { return Ok(()) };
        if (*pw, *ph) != (width, height) {
            return Ok(());
        }
        if (s.width, s.height) != (width, height) {
            s.producer.resize(width, height)?;
            s.content = self.device.create_texture(width, height)?;
            (s.width, s.height, s.stale, s.shown) = (width, height, true, false);
        }
        let full = s.stale || full || damage.len() > MAX_GPU_DAMAGE;
        let rects: Vec<Rect> =
            if full { vec![Rect::new(0, 0, width as i32, height as i32)] } else { damage.iter().filter_map(|r| r.clip(width, height)).collect() };
        for r in &rects {
            self.device.upload_rect_shared(&s.content, shm, 0, width as usize * 4, r.x as u32, r.y as u32, r.width as u32, r.height as u32)?;
        }
        s.stale = false;
        let back = s.producer.back_buffer()?;
        // Lienzos WebGL: solo contextos de este proceso con una imagen presentada (ver
        // `Server::layer`, que dice tambien como lleva el alfa segun el propio contexto) y que esta
        // composicion puede muestrear; el navegador solo nombra los de la pagina de la ventana.
        // Uno con alfa va sobre el color liso que la pagina tiene debajo (si no lo hay, no va). La
        // imagen esta abajo primero: se voltea. Lo que quede fuera de la superficie lo recorta el
        // dibujo.
        let device = &self.device;
        let canvas = |l: &GlLayer| -> Vec<Quad<'_>> {
            let Some((tex, alpha)) = self.gl.get(&l.context).and_then(|s| s.layer()).filter(|(t, _)| rsm_sys::gpu::gl_layer_usable(device, t)) else {
                return Vec::new();
            };
            let clip = Some([l.area.x, l.area.y, l.area.width, l.area.height]);
            let mut out = Vec::with_capacity(2);
            if alpha != GlAlpha::Opaque {
                if l.backdrop & 0xFF != 0xFF {
                    return Vec::new();
                }
                let c = |k: u32| f32::from((l.backdrop >> k) as u8) / 255.0;
                let a = l.area;
                out.push(Quad {
                    source: Source::Color([c(24), c(16), c(8), 1.0]),
                    uv: [0.0; 4],
                    dst: [a.x as f32, a.y as f32, a.width as f32, a.height as f32],
                    clip,
                    blend: false,
                });
            }
            let d = l.dest;
            out.push(Quad {
                source: Source::Gl(tex, alpha),
                uv: [0.0, 1.0, 1.0, 0.0],
                dst: [d.x as f32, d.y as f32, d.width as f32, d.height as f32],
                clip,
                blend: alpha != GlAlpha::Opaque,
            });
            out
        };
        // En el orden de la pagina: cada lienzo encima de los videos que tiene debajo (`after`).
        let mut quads = Vec::new();
        for i in 0..=videos.len() {
            for l in gl.iter().filter(|l| usize::from(l.after) == i) {
                quads.extend(canvas(l));
            }
            let Some(v) = videos.get(i) else { break };
            if let Some((tex, uv, m)) = self.videos.frame(v.stream, v.frame) {
                let d = v.dest;
                quads.push(Quad {
                    source: Source::Nv12(tex, m),
                    uv,
                    dst: [d.x as f32, d.y as f32, d.width as f32, d.height as f32],
                    clip: Some([v.area.x, v.area.y, v.area.width, v.area.height]),
                    blend: false,
                });
            }
        }
        if quads.is_empty() {
            self.device.copy(&back, &s.content)?;
        } else {
            quads.push(Quad {
                source: Source::Rgba(&s.content),
                uv: [0.0, 0.0, 1.0, 1.0],
                dst: [0.0, 0.0, width as f32, height as f32],
                clip: None,
                blend: true,
            });
            self.compositor.draw(&self.device, &back, Some([0.0; 4]), &quads)?;
        }
        drop(back);
        s.producer.present(true)?;
        s.shown = true;
        for v in videos {
            self.videos.shown(v.stream, v.frame);
        }
        Ok(())
    }
}
