//! VP9 para decodificacion por hardware (DXVA): lo que el anfitrion tiene que hacer, en Rust
//! seguro y sin nada del sistema.
//!
//! El hardware lee la cabecera comprimida y las teselas, y guarda las probabilidades entre
//! fotogramas. Aqui se divide cada paquete en fotogramas (supertramas), se lee la cabecera sin
//! comprimir ([`header`]), se lleva el estado que se conserva entre fotogramas y se decide en que
//! superficie va cada uno, cual hace de referencia y cual se muestra. [`Decoder::feed`] devuelve
//! la misma lista de eventos que el de HEVC ([`crate::hevc::Event`]), con las estructuras de
//! [`dxva`] ya escritas.
//!
//! Entrada hostil: todo esta acotado; un fotograma que no se entiende da un error y se espera al
//! siguiente fotograma clave.

pub mod dxva;
pub mod header;

pub use crate::hevc::{Event, Job};
use header::{HeaderError, Persist};

/// Superficies: las 8 ranuras de referencia, la actual y una de margen para lo que se esta
/// entregando.
pub const SURFACES: u8 = 10;
/// Bytes de un fotograma como mucho (un fotograma clave de 8K de mucha calidad cabe de sobra).
pub const MAX_FRAME_BYTES: usize = 16 << 20;
/// Lado de fotograma como mucho: el de todo el video ([`crate::MAX_VIDEO_SIDE`]).
pub const MAX_SIDE: u32 = crate::MAX_VIDEO_SIDE;

/// Por que no se puede decodificar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Fuera de lo que se hace por hardware (4:4:4, 12 bits, perfiles 1 y 3).
    Unsupported(&'static str),
    /// El fotograma no cumple la especificacion o depende de algo que falta: se salta y se
    /// espera al siguiente fotograma clave.
    Invalid(&'static str),
}

impl From<HeaderError> for Error {
    fn from(e: HeaderError) -> Self {
        match e {
            HeaderError::Invalid(m) => Error::Invalid(m),
            HeaderError::Unsupported(m) => Error::Unsupported(m),
            HeaderError::NoReference => Error::Invalid("referencia vacia"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Config {
    width: u32,
    height: u32,
    ten_bit: bool,
    /// El perfil queda fijado hasta la siguiente configuracion: un fotograma de otro perfil sobre
    /// estas superficies no es valido.
    profile: u8,
}

/// Lo mas grande que se decodifica por software en Media Source Extensions (el decodificador
/// propio de `rsm-codecs`): 1080p en cualquier orientacion. Lo que el hardware no hace y pasa de
/// aqui no se reproduce, para no prometer lo que no se puede mantener.
pub const SOFTWARE_MAX: (u32, u32) = (1920, 1088);

/// Si un fotograma de `width` x `height` se decodifica por software.
pub fn software_ok(width: u32, height: u32) -> bool {
    let (big, small) = (width.max(height), width.min(height));
    big <= SOFTWARE_MAX.0 && small <= SOFTWARE_MAX.1
}

/// Estado del decodificador.
pub struct Decoder {
    persist: Persist,
    config: Option<Config>,
    /// Superficie de cada ranura de referencia.
    refs: [Option<u8>; 8],
    /// Tamano del fotograma de cada superficie.
    sizes: [(u32, u32); SURFACES as usize],
    /// Hasta el siguiente fotograma clave no se decodifica nada (inicio, salto o error).
    need_key: bool,
    last_size: (u32, u32),
    last_show_frame: bool,
    last_intra_only: bool,
    /// La siguiente superficie que se prueba para un fotograma nuevo.
    next_surface: u8,
    feedback: u32,
    /// `color_space` y `color_range` del ultimo fotograma intra.
    color: (u8, u8),
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    pub fn new() -> Self {
        Decoder {
            persist: Persist::default(),
            config: None,
            refs: [None; 8],
            sizes: [(0, 0); SURFACES as usize],
            need_key: true,
            last_size: (0, 0),
            last_show_frame: false,
            last_intra_only: false,
            next_surface: 0,
            feedback: 0,
            color: (0, 0),
        }
    }

    /// Matriz de color (0 BT.601, 1 BT.709, 2 BT.2020) y rango completo de lo que se decodifica,
    /// segun la cabecera; sin espacio de color declarado, BT.709 en alta definicion y BT.601 si no.
    pub fn color(&self) -> (u8, bool) {
        let matrix = match self.color.0 {
            header::CS_BT_601 | header::CS_SMPTE_170 => 0,
            header::CS_BT_709 | header::CS_SMPTE_240 => 1,
            header::CS_BT_2020 => 2,
            _ => u8::from(self.config.is_some_and(|c| c.height >= 720)),
        };
        (matrix, self.color.1 == 1)
    }

    /// Superficies que hace falta reservar ahora (0 si aun no se sabe).
    pub fn surfaces(&self) -> u8 {
        if self.config.is_some() { SURFACES } else { 0 }
    }

    /// Una superficie que no sea referencia de ninguna ranura.
    fn free_surface(&mut self) -> u8 {
        for k in 0..SURFACES {
            let s = (self.next_surface + k) % SURFACES;
            if !self.refs.contains(&Some(s)) {
                self.next_surface = (s + 1) % SURFACES;
                return s;
            }
        }
        // Con 8 ranuras y 10 superficies siempre hay una libre.
        0
    }

    /// Un paquete (quiza una supertrama) con su tiempo. Si trae varios fotogramas visibles, se
    /// entrega el ultimo (como libvpx en Chrome). Un error deja el decodificador esperando al
    /// siguiente fotograma clave.
    pub fn feed(&mut self, packet: &[u8], time: i64, duration: i64) -> Result<Vec<Event>, Error> {
        let mut out = Vec::new();
        let mut shown = None;
        for range in header::superframe(packet) {
            match self.frame(&packet[range], &mut out) {
                Ok(Some(slot)) => shown = Some(slot),
                Ok(None) => {}
                Err(e) => {
                    self.need_key = true;
                    return Err(e);
                }
            }
        }
        if let Some(slot) = shown {
            let (w, h) = self.sizes[usize::from(slot)];
            out.push(Event::Output { slot, time, duration, crop: (0, 0, w, h), color: Default::default() });
        }
        Ok(out)
    }

    /// Un fotograma: lo que hay que decodificar y, si se muestra, su superficie.
    fn frame(&mut self, data: &[u8], out: &mut Vec<Event>) -> Result<Option<u8>, Error> {
        if data.len() > MAX_FRAME_BYTES {
            return Err(Error::Invalid("fotograma demasiado grande"));
        }
        // La cabecera se lee sobre una copia del estado: si falla, nada cambia a medias.
        let mut p = self.persist.clone();
        for (i, r) in self.refs.iter().enumerate() {
            if r.is_none() {
                p.ref_size[i] = (0, 0);
            }
        }
        let h = match header::parse(data, &mut p) {
            Ok(h) => h,
            // Esperando un fotograma clave, lo que depende de referencias que faltan se salta.
            Err(HeaderError::NoReference) if self.need_key => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if h.show_existing_frame {
            if self.need_key {
                return Ok(None);
            }
            let slot = self.refs[usize::from(h.frame_to_show)].ok_or(Error::Invalid("fotograma a mostrar vacio"))?;
            return Ok(Some(slot));
        }
        // Se empieza por un fotograma clave o por uno solo intra (que no usa referencias).
        if self.need_key && !h.intra() {
            return Ok(None);
        }
        if h.width > MAX_SIDE || h.height > MAX_SIDE || u64::from(h.width) * u64::from(h.height) > crate::MAX_VIDEO_PIXELS {
            return Err(Error::Unsupported("fotograma demasiado grande para el hardware"));
        }
        let ten_bit = p.bit_depth == 10;
        if !h.intra() && self.config.is_some_and(|c| c.profile != h.profile) {
            return Err(Error::Invalid("fotograma inter de otro perfil"));
        }
        let fits = self.config.is_some_and(|c| c.ten_bit == ten_bit && c.profile == h.profile && h.width <= c.width && h.height <= c.height);
        if h.frame_type == header::KEY_FRAME || (h.intra_only && !fits) {
            let want = Config { width: h.width, height: h.height, ten_bit, profile: h.profile };
            if self.config != Some(want) {
                // Superficies nuevas: las referencias de antes dejan de valer.
                self.config = Some(want);
                self.refs = [None; 8];
                p.ref_size = [(0, 0); 8];
                self.next_surface = 0;
                out.push(Event::Configure { width: h.width, height: h.height, ten_bit, surfaces: SURFACES });
            }
        } else if !fits {
            return Err(Error::Invalid("fotograma mayor que las superficies sin fotograma clave"));
        }
        let current = self.free_surface();
        let use_prev_mvs = !h.error_resilient && (h.width, h.height) == self.last_size && self.last_show_frame && !self.last_intra_only;
        self.feedback = self.feedback.wrapping_add(1);
        let surfaces =
            dxva::Surfaces { current, ref_map: self.refs.map(|r| r.unwrap_or(dxva::NO_PIC)), ref_size: p.ref_size, use_prev_mvs, feedback: self.feedback };
        let pic_params = dxva::pic_params(&h, &p, &surfaces);
        // La cabecera lo dice en los fotogramas clave y en los solo intra de perfil 1 a 3.
        if h.frame_type == header::KEY_FRAME || (h.intra_only && h.profile > 0) {
            self.color = (h.color_space, h.color_range);
        }
        self.sizes[usize::from(current)] = (h.width, h.height);
        out.push(Event::Decode(Job { slot: current, pic_params, qmatrix: None, bitstream: data.to_vec(), slices: dxva::slice(data.len() as u32) }));
        for i in 0..8 {
            if (h.refresh_frame_flags >> i) & 1 == 1 {
                self.refs[i] = Some(current);
                p.ref_size[i] = (h.width, h.height);
            }
        }
        self.persist = p;
        self.need_key = false;
        self.last_size = (h.width, h.height);
        self.last_show_frame = h.show_frame;
        self.last_intra_only = h.intra_only;
        Ok(h.show_frame.then_some(current))
    }

    /// Salto: se olvida todo; se espera al siguiente fotograma clave.
    pub fn flush(&mut self) {
        self.refs = [None; 8];
        self.need_key = true;
        self.last_show_frame = false;
    }
}

#[cfg(test)]
mod tests;
