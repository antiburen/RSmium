//! Dispositivos del equipo que una pagina puede pedir. El renderer solo dice lo que quiere su
//! documento; quien puede tenerlo lo decide el navegador, que es el unico que habla con Windows.

use crate::{wire_enum, wire_struct, wire_unit_enum};

wire_struct! {
    /// Una posicion, en grados, metros, metros por segundo y milisegundos desde 1970.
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
}

wire_struct! {
    /// Lo que hay en un puesto de mando, como lo da XInput.
    pub struct PadState {
        pub slot: u8,
        pub buttons: u16,
        pub left_trigger: u8,
        pub right_trigger: u8,
        pub left_x: i32,
        pub left_y: i32,
        pub right_x: i32,
        pub right_y: i32,
    }
}

wire_unit_enum! {
    /// Por que no hay posicion. El renderer pone el codigo y el texto.
    pub enum LocationError {
        /// El usuario no lo permite.
        Denied = 0,
        /// El origen no es un contexto seguro (o es opaco).
        Insecure = 1,
        /// La politica de permisos del documento no lo incluye.
        Policy = 2,
        /// No se pudo averiguar.
        Unavailable = 3,
    }
}

wire_enum! {
    /// `navigator.geolocation` del documento. `id` lo elige el renderer, unico en su documento.
    pub enum DeviceOp {
        /// Una posicion (`watch` falso) o todas hasta `StopLocating`. Vale una ya conocida de
        /// hace `maximum_age_ms` como mucho.
        Locate = 1 { id: u32, high_accuracy: bool, watch: bool, maximum_age_ms: u32 },
        StopLocating = 2 { id: u32 },
        /// El documento quiere saber de los mandos de juego.
        WatchPads = 3 {},
        /// Vibrar el mando del puesto `slot`: a los `delay_ms`, durante `duration_ms`.
        Rumble = 4 { slot: u8, delay_ms: u32, duration_ms: u32, strong: u16, weak: u16 },
        /// El documento quiere el sensor `kind` (acelerometro, giroscopo, orientacion absoluta y
        /// relativa) cada `interval_ms`; 0, deja de quererlo.
        Sense = 5 { kind: u8, interval_ms: u32 },
    }
}

wire_enum! {
    pub enum DeviceEvent {
        /// La peticion `id` esta concedida: desde ahora corre su plazo.
        Locating = 1 { id: u32 },
        Position = 2 { id: u32, fix: Fix },
        LocationFailed = 3 { id: u32, error: LocationError },
        /// Los mandos conectados, cuando algo cambia en ellos.
        Pads = 4 { pads: Vec<PadState> },
        /// Una lectura, ya redondeada; sin `available`, el equipo no tiene el sensor.
        Sensed = 5 { kind: u8, available: bool, x: f64, y: f64, z: f64, w: f64 },
    }
}
