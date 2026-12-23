//! Lo que el contexto WebGL pide al integrador: formato de los pixeles leidos y el ejecutor de
//! ordenes en el proceso de GPU ([`WebGlBackend`], y [`RemoteGl`] por mensajes).

use rsm_webgl::gl::{self as gl, remote};

/// Formato de los pixeles leidos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlPixelFormat {
    Rgba8,
    Rgba16F,
    Rgba32F,
    /// El almacenamiento de la textura tal cual (WebGL 2), con sus bytes por pixel.
    Raw(u8),
}

/// Pixeles RGBA, filas seguidas de abajo arriba (orden de GL).
#[derive(Clone, Debug)]
pub struct GlPixels {
    pub width: u32,
    pub height: u32,
    pub format: GlPixelFormat,
    pub data: Vec<u8>,
}

/// Capa que el anfitrion compone con la imagen presentada de un contexto WebGL opaco
/// ([`crate::host::Host::canvas_layer`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CanvasLayer {
    /// Numero del contexto para el anfitrion ([`WebGlBackend::layer`]).
    pub ctx: u32,
    /// Tamano del lienzo por defecto presentado.
    pub width: u32,
    pub height: u32,
    /// Sin alfa (`alpha: false`): tapa lo que tiene debajo. Uno con alfa solo puede ir como capa
    /// sobre un color liso.
    pub opaque: bool,
}

/// Lo que el contexto WebGL pide al integrador: un ejecutor de ordenes en el proceso de GPU.
pub trait WebGlBackend {
    /// Ejecuta un bloque de ordenes. Falso si el contexto se perdio (dispositivo perdido o
    /// el proceso de GPU rechazo las ordenes).
    fn submit(&mut self, cmds: &[u8]) -> bool;
    /// Como [`Self::submit`], para las ordenes de las que la pagina no espera nada (`flush`,
    /// `fenceSync`): puede volver sin saber si el contexto sigue; si se habia perdido, lo dice una
    /// llamada posterior.
    fn post(&mut self, cmds: &[u8]) -> bool {
        self.submit(cmds)
    }
    /// El proceso de GPU ya no esta arrancando: lo que se le envie no espera su arranque. Mientras
    /// sea falso, el final de una tarea no presenta el lienzo (se queda pendiente) y lo que no
    /// pide respuesta se acumula en el renderer.
    fn ready(&self) -> bool {
        true
    }
    /// Rectangulo del destino de lectura actual (tras ejecutar lo enviado).
    fn read_pixels(&mut self, x: i32, y: i32, w: u32, h: u32) -> Option<GlPixels>;
    /// Imagen del lienzo por defecto, para componer (RGBA8). Sin `preserveDrawingBuffer`, el
    /// lienzo queda borrado.
    fn frame(&mut self) -> Option<GlPixels>;
    /// Empieza de cero tras una perdida (restauracion). Falso si no es posible.
    fn reset(&mut self) -> bool;
    /// Bytes de un buffer por su serie (`getBufferSubData`), tras ejecutar lo enviado.
    fn read_buffer(&mut self, _serial: u64, _offset: u32, _len: u32) -> Option<Vec<u8>> {
        None
    }
    /// Copia el fotograma actual del video `player` de la pagina al nivel `level` de la textura
    /// enlazada a `target` (ya definido con el tamano del video), de GPU a GPU. Falso si no se
    /// puede (el video no se decodifica en la GPU): entonces se suben sus pixeles.
    fn video_copy(&mut self, _player: u32, _target: u32, _level: u32, _flip: bool) -> bool {
        false
    }
    /// Imagen actual del lienzo por defecto sin presentarla (no se borra): para usar el lienzo
    /// como fuente de una imagen en la misma tarea en que se dibujo.
    fn peek_frame(&mut self) -> Option<GlPixels> {
        None
    }
    /// Numero con que el anfitrion conoce este contexto para componer su imagen presentada como
    /// una capa ([`crate::host::Host::canvas_layer`]); `None` si no puede.
    fn layer(&self) -> Option<u32> {
        None
    }
    /// Presenta sin leer: la imagen queda en el proceso de GPU para la capa y, sin
    /// `preserveDrawingBuffer`, el lienzo queda borrado. Falso si no se pudo (contexto perdido).
    fn snapshot(&mut self) -> bool {
        false
    }
    /// Lo ultimo presentado con [`Self::snapshot`] (RGBA8, abajo primero), para usar el lienzo
    /// como imagen o pintarlo sin la capa.
    fn shown_frame(&mut self) -> Option<GlPixels> {
        None
    }
}

/// [`WebGlBackend`] que habla con un contexto del proceso de GPU por mensajes
/// (`ToGpu::GlCommands` / `FromGpu::GlReply`, formato de `rsm_webgl::gl::remote`). `send` entrega
/// un mensaje y espera la respuesta; `None` si el canal se cerro.
pub struct RemoteGl {
    send: Box<dyn FnMut(&[u8]) -> Option<Vec<u8>>>,
    post: Option<Box<dyn FnMut(&[u8]) -> bool>>,
    ready: Option<Box<dyn Fn() -> bool>>,
    layer: Option<u32>,
}

impl RemoteGl {
    pub fn new(send: Box<dyn FnMut(&[u8]) -> Option<Vec<u8>>>) -> RemoteGl {
        RemoteGl { send, post: None, ready: None, layer: None }
    }
    /// Con una forma de saber si el proceso de GPU ya arranco ([`WebGlBackend::ready`]).
    pub fn with_ready(mut self, ready: Box<dyn Fn() -> bool>) -> RemoteGl {
        self.ready = Some(ready);
        self
    }
    /// Con una forma de enviar ordenes sin esperar su respuesta ([`WebGlBackend::post`]).
    pub fn with_post(mut self, post: Box<dyn FnMut(&[u8]) -> bool>) -> RemoteGl {
        self.post = Some(post);
        self
    }
    /// Con el numero `ctx` con que el anfitrion compone su capa ([`WebGlBackend::layer`]).
    pub fn with_layer(mut self, ctx: u32) -> RemoteGl {
        self.layer = Some(ctx);
        self
    }
    /// Imagen entera por franjas que caben en una respuesta: `ask(y, h)` pide la franja.
    fn rows(&mut self, ask: impl Fn(u32, u32) -> remote::Request) -> Option<GlPixels> {
        let mut out: Option<GlPixels> = None;
        let mut y = 0u32;
        loop {
            let w = out.as_ref().map_or(16384, |o| o.width);
            let n = remote::rows_per_message(w, remote::PixelFormat::Rgba8);
            match self.ask(&ask(y, n))? {
                remote::Reply::Pixels { width, height, data, .. } if height > 0 && height <= n => {
                    let o = out.get_or_insert(GlPixels { width, height: 0, format: GlPixelFormat::Rgba8, data: Vec::new() });
                    if o.width != width {
                        return None;
                    }
                    o.data.extend_from_slice(&data);
                    o.height += height;
                    y += height;
                    if height < n || o.height >= gl::MAX_CANVAS_SIDE {
                        break;
                    }
                }
                remote::Reply::NoPixels => break,
                _ => return None,
            }
        }
        out
    }
    fn ask(&mut self, r: &remote::Request) -> Option<remote::Reply> {
        let bytes = (self.send)(&r.encode())?;
        remote::Reply::decode(&bytes).ok()
    }
}

fn pixel_format(f: remote::PixelFormat) -> GlPixelFormat {
    match f {
        remote::PixelFormat::Rgba8 => GlPixelFormat::Rgba8,
        remote::PixelFormat::Rgba16F => GlPixelFormat::Rgba16F,
        remote::PixelFormat::Rgba32F => GlPixelFormat::Rgba32F,
        remote::PixelFormat::Raw(b) => GlPixelFormat::Raw(b),
    }
}

impl WebGlBackend for RemoteGl {
    fn submit(&mut self, cmds: &[u8]) -> bool {
        for m in remote::command_messages(cmds) {
            match (self.send)(&m).and_then(|b| remote::Reply::decode(&b).ok()) {
                Some(remote::Reply::Ok) => {}
                _ => return false,
            }
        }
        true
    }
    fn post(&mut self, cmds: &[u8]) -> bool {
        match &mut self.post {
            Some(post) => remote::command_messages(cmds).into_iter().all(|m| post(&m)),
            None => self.submit(cmds),
        }
    }
    fn read_pixels(&mut self, x: i32, y: i32, w: u32, h: u32) -> Option<GlPixels> {
        // Por franjas que caben en una respuesta (formato de peor caso).
        let rows = remote::rows_per_message(w, remote::PixelFormat::Rgba32F);
        let mut out = GlPixels { width: w, height: 0, format: GlPixelFormat::Rgba8, data: Vec::new() };
        let mut done = 0u32;
        while done < h {
            let n = rows.min(h - done);
            let yy = (y as i64 + done as i64).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
            match self.ask(&remote::Request::ReadPixels { x, y: yy, w, h: n })? {
                remote::Reply::Pixels { width, height, format, data } if width == w && height == n => {
                    out.format = pixel_format(format);
                    out.data.extend_from_slice(&data);
                }
                _ => return None,
            }
            done += n;
        }
        out.height = h;
        Some(out)
    }
    fn frame(&mut self) -> Option<GlPixels> {
        let out = self.peek_frame();
        // Cierra la presentacion (borra si no se preserva).
        let _ = self.ask(&remote::Request::Frame { y: u32::MAX, h: 0, last: true });
        out
    }
    fn peek_frame(&mut self) -> Option<GlPixels> {
        self.rows(|y, h| remote::Request::Frame { y, h, last: false })
    }
    fn layer(&self) -> Option<u32> {
        self.layer
    }
    fn ready(&self) -> bool {
        self.ready.as_ref().is_none_or(|r| r())
    }
    fn snapshot(&mut self) -> bool {
        matches!(self.ask(&remote::Request::Snapshot), Some(remote::Reply::Ok))
    }
    fn shown_frame(&mut self) -> Option<GlPixels> {
        self.rows(|y, h| remote::Request::Shown { y, h })
    }
    fn reset(&mut self) -> bool {
        matches!(self.ask(&remote::Request::Reset), Some(remote::Reply::Ok))
    }
    fn video_copy(&mut self, player: u32, target: u32, level: u32, flip: bool) -> bool {
        matches!(self.ask(&remote::Request::VideoTexture { player, target, level, flip }), Some(remote::Reply::Ok))
    }
    fn read_buffer(&mut self, serial: u64, offset: u32, len: u32) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(len as usize);
        let mut done = 0u32;
        while done < len {
            let n = (len - done).min(remote::MAX_PIXELS as u32);
            match self.ask(&remote::Request::ReadBuffer { serial, offset: offset + done, len: n })? {
                remote::Reply::Bytes(b) if b.len() == n as usize => out.extend_from_slice(&b),
                _ => return None,
            }
            done += n;
        }
        Some(out)
    }
}
