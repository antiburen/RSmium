//! Contexto con el que se interpreta un valor.
//!
//! Hay un solo analizador por tipo, que produce directamente valores computados. Al leer la hoja
//! no se conoce el elemento: si el valor consulta algo que depende de el (tamano de fuente,
//! viewport, esquema de color...), se marca como dependiente y se vuelve a interpretar en la
//! cascada con un [`ElementCx`] real.

use crate::device::Device;
use crate::properties::Font;
use std::cell::Cell;
use std::rc::Rc;

/// Datos del elemento para resolver unidades y palabras clave relativas.
pub struct ElementCx<'a> {
    pub device: &'a Device,
    /// Fuente respecto a la que se resuelven `em`, `ex`, `ch`... (la del padre al calcular
    /// `font-size`).
    pub font: &'a Font,
    pub root_font: &'a Font,
    pub parent_font: &'a Font,
    /// El eje en linea es vertical.
    pub vertical: bool,
    pub dark: bool,
    /// La familia de fuente es solo `monospace`.
    pub monospace: bool,
    /// Se activa si algun valor consulta el tamano del viewport.
    pub viewport_used: Cell<bool>,
    /// Tamano del contenedor de consultas mas cercano en cada eje fisico.
    pub container: (Option<f32>, Option<f32>),
}

/// Hace absoluta la URL de un `url()`, escrita en la hoja `base` (`None`: en el documento).
pub type ResolveUrl = dyn Fn(&str, Option<&str>) -> Option<String>;

pub struct Ctx<'a> {
    pub element: Option<&'a ElementCx<'a>>,
    /// Longitudes sin unidad y colores sin `#`, solo en las propiedades que lo admiten.
    pub quirks: bool,
    /// URL de la hoja, respecto a la que se resuelven sus `url()`.
    pub base: Option<&'a Rc<str>>,
    /// Para los valores que se computan con la URL ya absoluta.
    pub(crate) resolve: Option<&'a ResolveUrl>,
    dependent: Cell<bool>,
    /// Canales del color de origen que puede nombrar un color relativo (`rgb(from ...)`).
    channels: Option<Channels>,
}

/// Nombres y valores de los tres canales y, el cuarto, `alpha`.
#[derive(Clone, Copy)]
pub(crate) struct Channels {
    pub names: [&'static str; 3],
    pub values: [f32; 4],
}

impl<'a> Ctx<'a> {
    pub fn parse_time(quirks: bool, base: Option<&'a Rc<str>>) -> Self {
        Self { element: None, quirks, base, resolve: None, dependent: Cell::new(false), channels: None }
    }

    pub fn computed(element: &'a ElementCx<'a>, quirks: bool, base: Option<&'a Rc<str>>) -> Self {
        Self { element: Some(element), quirks, base, resolve: None, dependent: Cell::new(false), channels: None }
    }

    /// Marca el valor como dependiente del elemento y devuelve sus datos, si se conocen.
    pub fn depend(&self) -> Option<&'a ElementCx<'a>> {
        self.dependent.set(true);
        self.element
    }

    /// Mismo contexto sin las tolerancias del modo quirks.
    pub(crate) fn strict(&self) -> Ctx<'a> {
        Ctx { element: self.element, quirks: false, base: self.base, resolve: self.resolve, dependent: Cell::new(false), channels: self.channels }
    }

    /// Mismo contexto en el que los canales dados tienen nombre.
    pub(crate) fn with_channels(&self, channels: Channels) -> Ctx<'a> {
        Ctx { element: self.element, quirks: false, base: self.base, resolve: self.resolve, dependent: Cell::new(false), channels: Some(channels) }
    }

    /// Valor del canal `name` si estamos dentro de un color relativo que lo tiene.
    pub(crate) fn channel(&self, name: &str) -> Option<f32> {
        let c = self.channels.as_ref()?;
        let i = c.names.iter().position(|n| n.eq_ignore_ascii_case(name)).or_else(|| name.eq_ignore_ascii_case("alpha").then_some(3))?;
        Some(c.values[i])
    }

    pub(crate) fn take_dependent(&self) -> bool {
        self.dependent.replace(false)
    }

    /// Pixeles por unidad de longitud.
    pub fn px_per_unit(&self, unit: &str) -> Option<f32> {
        let mut buf = [0u8; 8];
        let unit = {
            let b = buf.get_mut(..unit.len())?;
            b.copy_from_slice(unit.as_bytes());
            b.make_ascii_lowercase();
            std::str::from_utf8(b).ok()?
        };
        Some(match unit {
            "px" => 1.0,
            "in" => 96.0,
            "cm" => 96.0 / 2.54,
            "mm" => 96.0 / 25.4,
            "q" => 96.0 / 101.6,
            "pt" => 96.0 / 72.0,
            "pc" => 16.0,
            "em" | "rem" | "ex" | "rex" | "ch" | "rch" | "cap" | "rcap" | "ic" | "ric" | "lh" | "rlh" => self.depend().map_or(16.0, |e| e.font_unit(unit)),
            "cqw" | "cqh" | "cqi" | "cqb" | "cqmin" | "cqmax" => self.depend().map_or(1.0, |e| e.container_unit(&unit[2..])),
            _ => {
                let axis = match unit.strip_prefix(['s', 'l', 'd']) {
                    Some(r) if r.starts_with('v') => r,
                    _ => unit,
                };
                if !matches!(axis, "vw" | "vh" | "vi" | "vb" | "vmin" | "vmax") {
                    return None;
                }
                self.depend().map_or(1.0, |e| {
                    e.viewport_used.set(true);
                    e.axis_unit(&axis[1..], e.device.width, e.device.height)
                })
            }
        })
    }
}

impl ElementCx<'_> {
    fn font_unit(&self, unit: &str) -> f32 {
        let (font, unit) = match unit.strip_prefix('r') {
            Some(u) => (self.root_font, u),
            None => (self.font, unit),
        };
        let metrics = || match &self.device.font_metrics {
            Some(m) => m.metrics(font),
            None => FontMetrics::fallback(font.font_size.0),
        };
        match unit {
            "ex" => metrics().ex,
            "ch" => metrics().ch,
            "cap" => metrics().cap,
            "ic" => metrics().ic,
            "lh" => font.line_height.resolve(font.font_size.0, || metrics().normal_line_height),
            _ => font.font_size.0,
        }
    }

    fn axis_unit(&self, axis: &str, w: f32, h: f32) -> f32 {
        let (inline, block) = if self.vertical { (h, w) } else { (w, h) };
        0.01 * match axis {
            "w" => w,
            "h" => h,
            "i" => inline,
            "b" => block,
            "min" => w.min(h),
            _ => w.max(h),
        }
    }

    fn container_unit(&self, axis: &str) -> f32 {
        let w = self.container.0.unwrap_or(self.device.width);
        let h = self.container.1.unwrap_or(self.device.height);
        self.axis_unit(axis, w, h)
    }
}

/// Medidas en px de una fuente a un tamano concreto.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
    pub ex: f32,
    pub ch: f32,
    pub cap: f32,
    pub ic: f32,
    pub normal_line_height: f32,
}

impl FontMetrics {
    /// Aproximacion cuando no hay acceso a la fuente.
    pub fn fallback(size: f32) -> Self {
        Self { ex: size * 0.5, ch: size * 0.5, cap: size * 0.7, ic: size, normal_line_height: size * 1.2 }
    }
}

/// Lo implementa quien tiene las fuentes, para resolver `ex`, `ch`, `cap`, `ic` y `lh`.
pub trait FontMetricsProvider {
    fn metrics(&self, font: &Font) -> FontMetrics;
}
