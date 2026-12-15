//! Animacion bajo demanda: un unico lienzo reutilizado; ningun fotograma se guarda.

use crate::common::{Image, Limits};
use crate::{Error, Format, detect, gif, png, webp};

/// Fotograma compuesto: lienzo completo RGBA8 premultiplicado.
#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    pub rgba: &'a [u8],
    pub width: u32,
    pub height: u32,
    /// Duracion en milisegundos (0 si no hay).
    pub delay_ms: u32,
}

enum Inner<'a> {
    Png(png::Anim<'a>),
    Gif(gif::Anim<'a>),
    WebP(webp::Anim<'a>),
    Still { img: Image, shown: bool },
}

/// Decodificador de fotogramas. Para imagenes fijas produce un unico fotograma.
pub struct Animation<'a> {
    inner: Inner<'a>,
}

impl<'a> Animation<'a> {
    pub fn new(data: &'a [u8], limits: &Limits) -> Result<Animation<'a>, Error> {
        let inner = match detect(data).ok_or(Error::UnknownFormat)? {
            Format::Png => Inner::Png(png::Anim::new(data, limits)?),
            Format::Gif => Inner::Gif(gif::Anim::new(data, limits)?),
            Format::WebP => Inner::WebP(webp::Anim::new(data, limits)?),
            _ => Inner::Still { img: crate::decode(data, limits)?, shown: false },
        };
        Ok(Animation { inner })
    }

    pub fn width(&self) -> u32 {
        match &self.inner {
            Inner::Png(a) => a.width(),
            Inner::Gif(a) => a.width(),
            Inner::WebP(a) => a.width(),
            Inner::Still { img, .. } => img.width,
        }
    }

    pub fn height(&self) -> u32 {
        match &self.inner {
            Inner::Png(a) => a.height(),
            Inner::Gif(a) => a.height(),
            Inner::WebP(a) => a.height(),
            Inner::Still { img, .. } => img.height,
        }
    }

    /// Veces que se repite la animacion (0 = infinitamente; 1 = una sola pasada).
    pub fn loop_count(&self) -> u32 {
        match &self.inner {
            Inner::Png(a) => a.loop_count(),
            Inner::Gif(a) => a.loop_count(),
            Inner::WebP(a) => a.loop_count(),
            Inner::Still { .. } => 1,
        }
    }

    /// Siguiente fotograma, o `None` al terminar (tambien si la entrada se trunca despues
    /// del primero). Un fallo antes de producir ningun fotograma devuelve el error.
    pub fn next_frame(&mut self) -> Result<Option<Frame<'_>>, Error> {
        let (delay, w, h) = match &mut self.inner {
            Inner::Png(a) => (a.next()?, a.width(), a.height()),
            Inner::Gif(a) => (a.next()?, a.width(), a.height()),
            Inner::WebP(a) => (a.next()?, a.width(), a.height()),
            Inner::Still { img, shown } => {
                if *shown {
                    (None, img.width, img.height)
                } else {
                    *shown = true;
                    (Some(0), img.width, img.height)
                }
            }
        };
        let Some(delay_ms) = delay else { return Ok(None) };
        let rgba: &[u8] = match &self.inner {
            Inner::Png(a) => a.canvas(),
            Inner::Gif(a) => a.canvas(),
            Inner::WebP(a) => a.canvas(),
            Inner::Still { img, .. } => &img.rgba,
        };
        Ok(Some(Frame { rgba, width: w, height: h, delay_ms }))
    }

    /// Vuelve al primer fotograma.
    pub fn rewind(&mut self) {
        match &mut self.inner {
            Inner::Png(a) => a.rewind(),
            Inner::Gif(a) => a.rewind(),
            Inner::WebP(a) => a.rewind(),
            Inner::Still { shown, .. } => *shown = false,
        }
    }
}
