//! La ubicacion del equipo, del proveedor de Windows (`Windows.Devices.Geolocation`): nunca de un
//! servicio de terceros. Quien llama ya ha decidido que se puede preguntar.
//!
//! El proveedor esta detras de [`Provider`]; el de Windows es [`system`] y las pruebas ponen otro.
//! La primera llamada puede hacer que Windows ensene un aviso suyo: las pruebas no la hacen nunca.

use std::sync::Arc;

#[cfg(windows)]
mod system;

/// Una posicion. Grados, metros, metros por segundo y milisegundos desde 1970.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fix {
    pub latitude: f64,
    pub longitude: f64,
    /// Radio de error en metros.
    pub accuracy: f64,
    pub altitude: Option<f64>,
    pub altitude_accuracy: Option<f64>,
    /// Grados desde el norte.
    pub heading: Option<f64>,
    pub speed: Option<f64>,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// Windows no deja a la aplicacion saber la ubicacion.
    Denied,
    /// No se pudo averiguar.
    Unavailable,
}

/// Recibe las posiciones (y los fallos) desde un hilo del proveedor.
pub type Report = Box<dyn Fn(Result<Fix, Failure>) + Send + Sync>;

/// Una suscripcion en marcha: al soltarla dejan de llegar posiciones (puede quedar alguna de
/// camino).
pub trait Subscription: Send {}

pub trait Provider: Send + Sync + std::fmt::Debug {
    /// Avisa de la posicion actual en cuanto se sabe y despues cada vez que cambia.
    fn watch(&self, high_accuracy: bool, report: Report) -> Box<dyn Subscription>;
}

/// El proveedor de Windows.
pub fn system() -> Option<Arc<dyn Provider>> {
    #[cfg(windows)]
    return Some(Arc::new(system::Windows));
    #[cfg(not(windows))]
    None
}
