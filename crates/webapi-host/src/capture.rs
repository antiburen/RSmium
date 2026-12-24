//! Camara y microfono: lo que `navigator.mediaDevices` pide al integrador y lo que este le
//! contesta. El integrador decide que ve el documento; aqui no llega nada que no pueda ensenar.

/// Clase de un dispositivo (`MediaDeviceInfo.kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    AudioInput,
    VideoInput,
    AudioOutput,
}

/// Una entrada de `enumerateDevices()`. Sin permiso, las tres cadenas llegan vacias.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaDevice {
    pub kind: DeviceKind,
    pub id: String,
    pub label: String,
    pub group: String,
}

/// Lo capturado por un microfono, tal como va llegando.
pub trait AudioFeed: std::fmt::Debug + Send + Sync {
    /// Tramas por segundo; 0 si aun no se sabe.
    fn rate(&self) -> u32;
    /// Anade a `out` hasta `max` tramas estereo que no se hayan leido ya por este lector y
    /// devuelve cuantas. No espera.
    fn read(&self, out: &mut Vec<f32>, max: usize) -> usize;
    /// Otro lector del mismo flujo, con su propia posicion, que empieza por lo que llegue a
    /// partir de ahora.
    fn reader(&self) -> std::sync::Arc<dyn AudioFeed>;
}

/// La primera pista de audio de un `MediaStream`, para quien usa su sonido.
#[derive(Debug)]
pub enum StreamAudio {
    NotAStream,
    NoAudioTrack,
    Track {
        /// De donde sale; `None` si la pista ya acabo.
        feed: Option<std::sync::Arc<dyn AudioFeed>>,
        /// Si ahora suena: viva y encendida.
        audible: std::sync::Arc<std::sync::atomic::AtomicBool>,
        /// Si alguna pista del flujo sigue viva.
        active: bool,
    },
}

/// Por que no se abrio un dispositivo: el nombre de la excepcion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureError {
    NotAllowed,
    NotFound,
    NotReadable,
    Overconstrained,
}

/// Lo que pide el documento (ver [`Host::capture_send`](crate::host::Host::capture_send)).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureOp {
    /// `enumerateDevices()`; se contesta con [`CaptureEvent::Devices`] y el mismo `request`.
    Enumerate { request: u32 },
    /// El documento tiene `navigator.mediaDevices`: hay que avisarle de `devicechange`.
    Watch,
    /// `getUserMedia({audio})`; `exact` e `ideal`: el `deviceId` pedido asi, o vacio. Se
    /// contesta con [`CaptureEvent::Opened`] o [`CaptureEvent::Failed`].
    Open { request: u32, exact: String, ideal: String },
    /// Ya no queda ninguna pista viva del flujo.
    Stop { stream: u32 },
}

#[derive(Clone, Debug)]
pub enum CaptureEvent {
    Devices {
        request: u32,
        devices: Vec<MediaDevice>,
    },
    /// Cambio lo que el documento puede ver.
    Changed,
    Opened {
        request: u32,
        stream: u32,
        device: MediaDevice,
        feed: std::sync::Arc<dyn AudioFeed>,
    },
    Failed {
        request: u32,
        error: CaptureError,
    },
    /// El integrador cerro el flujo: sus pistas acaban.
    Ended {
        stream: u32,
    },
}
