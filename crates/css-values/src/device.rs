//! Entorno en el que se muestra el documento: viewport, pantalla y preferencias del usuario.

use crate::context::FontMetricsProvider;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum MediaType {
    #[default]
    Screen,
    Print,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Contrast {
    #[default]
    NoPreference,
    More,
    Less,
    Custom,
}

#[derive(Clone)]
pub struct Device {
    pub media: MediaType,
    /// Viewport en px CSS.
    pub width: f32,
    pub height: f32,
    pub screen_width: f32,
    pub screen_height: f32,
    /// Pixeles fisicos por px CSS.
    pub dppx: f32,
    pub prefers_dark: bool,
    pub prefers_reduced_motion: bool,
    pub prefers_reduced_transparency: bool,
    pub prefers_contrast: Contrast,
    pub forced_colors: bool,
    /// El puntero principal puede pasar por encima de elementos.
    pub hover: bool,
    /// El puntero principal es preciso (raton) y no tactil.
    pub fine_pointer: bool,
    pub scripting: bool,
    pub default_font_size: f32,
    pub default_monospace_size: f32,
    pub font_metrics: Option<Rc<dyn FontMetricsProvider>>,
    /// Ancho en px CSS de una barra de desplazamiento clasica (0 si flotan): las unidades de
    /// viewport lo descuentan cuando la raiz la tiene siempre.
    pub scrollbar_width: f32,
}

impl Default for Device {
    fn default() -> Self {
        Self {
            media: MediaType::Screen,
            width: 1280.0,
            height: 720.0,
            screen_width: 1920.0,
            screen_height: 1080.0,
            dppx: 1.0,
            prefers_dark: false,
            prefers_reduced_motion: false,
            prefers_reduced_transparency: false,
            prefers_contrast: Contrast::NoPreference,
            forced_colors: false,
            hover: true,
            fine_pointer: true,
            scripting: true,
            default_font_size: 16.0,
            default_monospace_size: 13.0,
            font_metrics: None,
            scrollbar_width: 0.0,
        }
    }
}
