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

/// Lo que pide el documento (ver [`Host::capture_send`](crate::host::Host::capture_send)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureOp {
    /// `enumerateDevices()`; se contesta con [`CaptureEvent::Devices`] y el mismo `request`.
    Enumerate { request: u32 },
    /// El documento tiene `navigator.mediaDevices`: hay que avisarle de `devicechange`.
    Watch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureEvent {
    Devices {
        request: u32,
        devices: Vec<MediaDevice>,
    },
    /// Cambio lo que el documento puede ver.
    Changed,
}
