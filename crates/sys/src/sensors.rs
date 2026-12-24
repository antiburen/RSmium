//! Sensores de movimiento y orientacion (WinRT, `Windows.Devices.Sensors`). El proveedor esta
//! detras de [`Sensors`]; el de Windows es [`system`] y las pruebas ponen otro. Las unidades y los
//! signos son los de la web.

use std::sync::Arc;

#[cfg(windows)]
mod system;

/// Que se mide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Aceleracion con la gravedad, en m/s^2.
    Accelerometer,
    /// Velocidad angular, en radianes por segundo.
    Gyroscope,
    /// Orientacion respecto a la Tierra: cuaternion (x, y, z, w).
    AbsoluteOrientation,
    /// Orientacion respecto a la de partida: cuaternion (x, y, z, w).
    RelativeOrientation,
}

/// Una lectura: `x`, `y`, `z` y, en las orientaciones, `w`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Reading {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub w: f64,
}

pub type Report = Box<dyn Fn(Reading) + Send + Sync>;

/// Suelta el sensor al soltarla.
pub trait Subscription: Send {}

pub trait Sensors: Send + Sync + std::fmt::Debug {
    /// Lee `kind` cada `interval_ms` (o lo mas cerca que pueda) hasta que se suelte; `None`, el
    /// equipo no tiene ese sensor. Puede tardar: no se llama desde el hilo de la interfaz.
    fn watch(&self, kind: Kind, interval_ms: u32, report: Report) -> Option<Box<dyn Subscription>>;
}

/// Los sensores de Windows.
pub fn system() -> Option<Arc<dyn Sensors>> {
    #[cfg(windows)]
    return Some(Arc::new(system::Windows));
    #[cfg(not(windows))]
    None
}
