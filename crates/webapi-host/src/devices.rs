//! Dispositivos del equipo: lo que la API web pide al integrador ([`crate::host::Host::device_send`])
//! y lo que este contesta (`Window::device_event`). La pagina solo dice lo que quiere: quien puede
//! tenerlo lo decide el navegador.

/// Una posicion, en grados, metros, metros por segundo y milisegundos desde 1970.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fix {
    pub latitude: f64,
    pub longitude: f64,
    pub accuracy: f64,
    pub altitude: Option<f64>,
    pub altitude_accuracy: Option<f64>,
    pub heading: Option<f64>,
    pub speed: Option<f64>,
    pub timestamp_ms: u64,
}

/// Por que no hay posicion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocationError {
    Denied,
    Insecure,
    Policy,
    Unavailable,
}

/// `id` lo elige la API web, unico en su documento.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DeviceOp {
    /// Una posicion (`watch` falso) o todas hasta `StopLocating`. Vale una ya conocida de hace
    /// `maximum_age_ms` como mucho.
    Locate {
        id: u32,
        high_accuracy: bool,
        watch: bool,
        maximum_age_ms: u32,
    },
    StopLocating {
        id: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DeviceEvent {
    /// La peticion `id` esta concedida: desde ahora corre su plazo.
    Locating {
        id: u32,
    },
    Position {
        id: u32,
        fix: Fix,
    },
    LocationFailed {
        id: u32,
        error: LocationError,
    },
}
