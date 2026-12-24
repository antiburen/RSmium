//! Mandos de juego, con XInput de Windows (los de la familia Xbox; hasta cuatro). El proveedor
//! esta detras de [`Pads`]; el de Windows es [`system`] y las pruebas ponen otro.

use std::sync::Arc;

#[cfg(windows)]
mod system;

/// Puestos que se miran.
pub const SLOTS: usize = 4;

/// Lo que dice un mando ahora, en el orden de XInput.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pad {
    /// Bits `XINPUT_GAMEPAD_*`.
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    /// Palancas: hacia arriba y hacia la derecha, positivo.
    pub left_x: i16,
    pub left_y: i16,
    pub right_x: i16,
    pub right_y: i16,
}

pub trait Pads: Send + Sync + std::fmt::Debug {
    /// El mando del puesto `slot`, si hay uno.
    fn read(&self, slot: usize) -> Option<Pad>;
    /// Vibracion de los dos motores (0 a 65535), hasta la siguiente orden.
    fn rumble(&self, slot: usize, strong: u16, weak: u16);
}

/// XInput.
pub fn system() -> Option<Arc<dyn Pads>> {
    #[cfg(windows)]
    return system::XInput::load().map(|x| Arc::new(x) as Arc<dyn Pads>);
    #[cfg(not(windows))]
    None
}
