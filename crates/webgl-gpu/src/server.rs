//! Un contexto WebGL en el proceso de GPU: recibe los mensajes de `ToGpu::GlCommands`
//! (formato de [`rsm_webgl::gl::remote`]) y devuelve el contenido de `FromGpu::GlReply`.

use crate::Executor;
use rsm_sys::gpu::gl::Driver;
use rsm_webgl::gl::formats::Storage;
use rsm_webgl::gl::remote::{Assembler, PixelFormat, Reply, Request};

/// Dibuja un fotograma de video: (flujo, fotograma, destino, ancho, alto, voltear) -> hecho.
pub type VideoDraw<'a> = dyn FnMut(u32, u32, &rsm_sys::gpu::gl::Rtv, u32, u32, bool) -> bool + 'a;

pub struct Server {
    make: Box<dyn FnMut() -> Option<Executor>>,
    exec: Option<Executor>,
    asm: Assembler,
}

fn format(s: Storage) -> PixelFormat {
    match s {
        Storage::Rgba32F => PixelFormat::Rgba32F,
        Storage::Rgba16F => PixelFormat::Rgba16F,
        Storage::Rgba8 | Storage::Depth16 | Storage::Depth24Stencil8 => PixelFormat::Rgba8,
        s => PixelFormat::Raw(s.bytes() as u8),
    }
}

impl Server {
    /// Contexto con dispositivo propio. Si el dispositivo no se crea, todo responde `Lost`.
    /// Con WARP (el rasterizador por software de Direct3D), para pruebas.
    pub fn warp() -> Server {
        Server::new(Driver::Warp)
    }

    pub fn new(driver: Driver) -> Server {
        Server::with_factory(Box::new(move || Executor::new(driver).ok()))
    }

    /// Contexto sobre el dispositivo de la composicion (mismo dispositivo y contexto inmediato,
    /// mismo hilo), con la memoria de video contada en `budget` (el del proceso). `Reset` crea el
    /// ejecutor de nuevo sobre el mismo dispositivo.
    pub fn shared(dev: &rsm_sys::gpu::Device, budget: std::sync::Arc<crate::Budget>) -> Server {
        let gl = rsm_sys::gpu::gl::Device::share(dev).ok();
        Server::with_factory(Box::new(move || gl.as_ref().and_then(|g| Executor::with_budget(g.clone(), budget.clone()).ok())))
    }

    /// Contexto con dispositivo propio, con la memoria de video contada en `budget`.
    pub fn with_budget(driver: Driver, budget: std::sync::Arc<crate::Budget>) -> Server {
        Server::with_factory(Box::new(move || rsm_sys::gpu::gl::Device::new(driver).and_then(|d| Executor::with_budget(d, budget.clone())).ok()))
    }

    fn with_factory(mut make: Box<dyn FnMut() -> Option<Executor>>) -> Server {
        let exec = make();
        Server { make, exec, asm: Assembler::default() }
    }

    /// Imagen presentada que el proceso de GPU compone bajo la pagina (ver
    /// [`Request::Snapshot`]) y como lleva el alfa, segun los atributos del propio contexto (no
    /// los que diga nadie de fuera). Solo de un contexto vivo.
    pub fn layer(&self) -> Option<(&rsm_sys::gpu::gl::Texture, rsm_sys::gpu::GlAlpha)> {
        let e = self.exec.as_ref()?;
        if e.is_lost() {
            return None;
        }
        let a = e.state().attrs;
        let alpha = match (a.alpha, a.premultiplied_alpha) {
            (false, _) => rsm_sys::gpu::GlAlpha::Opaque,
            (true, true) => rsm_sys::gpu::GlAlpha::Premultiplied,
            (true, false) => rsm_sys::gpu::GlAlpha::Straight,
        };
        Some((e.shown()?, alpha))
    }

    /// El contexto se perdio por ordenes invalidas.
    pub fn rejected(&self) -> bool {
        self.exec.as_ref().is_some_and(Executor::rejected)
    }

    /// Atiende un mensaje del renderer. Cualquier cosa mal formada pierde el contexto.
    pub fn handle(&mut self, msg: &[u8]) -> Vec<u8> {
        self.reply(msg, None).encode()
    }

    /// Como [`Server::handle`], y las copias de video (`VideoTextureAt`, que solo crea el
    /// navegador) las dibuja `draw(stream, frame, destino, ancho, alto, voltear)` en la vista de
    /// destino del nivel pedido; falso si ese fotograma ya no esta.
    pub fn handle_with_video(&mut self, msg: &[u8], draw: &mut VideoDraw<'_>) -> Vec<u8> {
        self.reply(msg, Some(draw)).encode()
    }

    fn reply(&mut self, msg: &[u8], video: Option<&mut VideoDraw<'_>>) -> Reply {
        let Ok(req) = Request::decode(msg) else {
            self.lose("mensaje mal formado");
            return Reply::Rejected;
        };
        if let Request::Reset = req {
            self.exec = (self.make)();
            self.asm = Assembler::default();
            return if self.exec.is_some() { Reply::Ok } else { Reply::Lost };
        }
        let Some(e) = self.exec.as_mut() else { return Reply::Lost };
        if e.is_lost() {
            return if e.rejected() { Reply::Rejected } else { Reply::Lost };
        }
        match req {
            Request::Commands(chunk) => match self.asm.push(&chunk) {
                Ok(cmds) => match e.run_cmds(&cmds) {
                    Ok(()) => Reply::Ok,
                    Err(_) if e.rejected() => Reply::Rejected,
                    Err(_) => Reply::Lost,
                },
                Err(_) => {
                    e.mark_lost("flujo de ordenes mal formado");
                    Reply::Rejected
                }
            },
            Request::ReadPixels { x, y, w, h } => {
                let st = e.state().read_format().map_or(Storage::Rgba8, |r| r.0);
                if (w as u64) * (h as u64) * (format(st).bytes() as u64) > rsm_webgl::gl::remote::MAX_PIXELS as u64 {
                    e.mark_lost("lectura demasiado grande");
                    return Reply::Rejected;
                }
                match e.read_pixels(x, y, w, h) {
                    Some(r) => Reply::Pixels { width: r.width, height: r.height, format: format(r.storage), data: r.data },
                    None => Reply::NoPixels,
                }
            }
            Request::Frame { y, h, last } => {
                let w = e.state().width as u64;
                let r = if w * h as u64 * 4 > rsm_webgl::gl::remote::MAX_PIXELS as u64 { None } else { e.frame_rows(y, h) };
                if last {
                    e.end_frame();
                }
                match r {
                    Some(r) => Reply::Pixels { width: r.width, height: r.height, format: PixelFormat::Rgba8, data: r.data },
                    None => Reply::NoPixels,
                }
            }
            Request::Snapshot => {
                if e.snapshot() {
                    Reply::Ok
                } else if e.is_lost() {
                    Reply::Lost
                } else {
                    Reply::NoPixels
                }
            }
            Request::Shown { y, h } => {
                let w = e.shown().map_or(0, |s| s.desc().width) as u64;
                let r = if w * h as u64 * 4 > rsm_webgl::gl::remote::MAX_PIXELS as u64 { None } else { e.shown_rows(y, h) };
                match r {
                    Some(r) => Reply::Pixels { width: r.width, height: r.height, format: PixelFormat::Rgba8, data: r.data },
                    None => Reply::NoPixels,
                }
            }
            Request::VideoTextureAt { stream, frame, target, level, flip } => {
                let Some(draw) = video else { return Reply::NoPixels };
                match e.video_target(target, level) {
                    Ok(Some((rtv, w, h))) => {
                        if draw(stream, frame, &rtv, w, h, flip) {
                            Reply::Ok
                        } else {
                            Reply::NoPixels
                        }
                    }
                    Ok(None) => Reply::NoPixels,
                    Err(_) => Reply::Lost,
                }
            }
            // Las peticiones de video del renderer las resuelve el navegador: aqui no llegan.
            Request::VideoTexture { .. } | Request::VideoPixels { .. } | Request::VideoPixelsAt { .. } => {
                self.lose("peticion de video sin resolver");
                Reply::Rejected
            }
            Request::ReadBuffer { serial, offset, len } => {
                if len as usize > rsm_webgl::gl::remote::MAX_PIXELS {
                    e.mark_lost("lectura de buffer demasiado grande");
                    return Reply::Rejected;
                }
                match e.buffer_bytes(serial, offset, len) {
                    Some(b) => Reply::Bytes(b),
                    None => Reply::NoPixels,
                }
            }
            Request::Reset => unreachable!(),
        }
    }

    fn lose(&mut self, why: &str) {
        if let Some(e) = self.exec.as_mut() {
            e.mark_lost(why);
        }
    }
}
