//! Un contexto WebGL en el proceso de GPU: recibe los mensajes de `ToGpu::GlCommands`
//! (formato de [`rsm_webgl::gl::remote`]) y devuelve el contenido de `FromGpu::GlReply`.

use crate::Executor;
use rsm_sys::webgl::Driver;
use rsm_webgl::gl::formats::Storage;
use rsm_webgl::gl::remote::{Assembler, PixelFormat, Reply, Request};

pub struct Server {
    driver: Driver,
    exec: Option<Executor>,
    asm: Assembler,
}

fn format(s: Storage) -> PixelFormat {
    match s {
        Storage::Rgba32F => PixelFormat::Rgba32F,
        Storage::Rgba16F => PixelFormat::Rgba16F,
        _ => PixelFormat::Rgba8,
    }
}

impl Server {
    /// Contexto nuevo. Si el dispositivo no se crea, todo responde `Lost`.
    pub fn new(driver: Driver) -> Server {
        Server { driver, exec: Executor::new(driver).ok(), asm: Assembler::default() }
    }

    /// Atiende un mensaje del renderer. Cualquier cosa mal formada pierde el contexto.
    pub fn handle(&mut self, msg: &[u8]) -> Vec<u8> {
        self.reply(msg).encode()
    }

    fn reply(&mut self, msg: &[u8]) -> Reply {
        let Ok(req) = Request::decode(msg) else {
            self.lose("mensaje mal formado");
            return Reply::Lost;
        };
        if let Request::Reset = req {
            self.exec = Executor::new(self.driver).ok();
            self.asm = Assembler::default();
            return if self.exec.is_some() { Reply::Ok } else { Reply::Lost };
        }
        let Some(e) = self.exec.as_mut() else { return Reply::Lost };
        if e.is_lost() {
            return Reply::Lost;
        }
        match req {
            Request::Commands(chunk) => match self.asm.push(&chunk) {
                Ok(cmds) => match e.run_cmds(&cmds) {
                    Ok(()) => Reply::Ok,
                    Err(_) => Reply::Lost,
                },
                Err(_) => {
                    e.mark_lost("flujo de ordenes mal formado");
                    Reply::Lost
                }
            },
            Request::ReadPixels { x, y, w, h } => {
                let st = e.state().read_format().map_or(Storage::Rgba8, |r| r.0);
                if (w as u64) * (h as u64) * (format(st).bytes() as u64) > rsm_webgl::gl::remote::MAX_PIXELS as u64 {
                    e.mark_lost("lectura demasiado grande");
                    return Reply::Lost;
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
            Request::Reset => unreachable!(),
        }
    }

    fn lose(&mut self, why: &str) {
        if let Some(e) = self.exec.as_mut() {
            e.mark_lost(why);
        }
    }
}
