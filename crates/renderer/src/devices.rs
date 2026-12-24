//! Dispositivos del equipo entre la API web y el protocolo: aqui solo se traduce. Quien decide es
//! el navegador, que no se fia de este proceso.

use rsm_protocol::devices as p;
use rsm_webapi::devices as w;

pub(crate) fn to_browser(op: w::DeviceOp) -> p::DeviceOp {
    match op {
        w::DeviceOp::Locate { id, high_accuracy, watch, maximum_age_ms } => p::DeviceOp::Locate { id, high_accuracy, watch, maximum_age_ms },
        w::DeviceOp::StopLocating { id } => p::DeviceOp::StopLocating { id },
        w::DeviceOp::WatchPads {} => p::DeviceOp::WatchPads {},
        w::DeviceOp::Sense { kind, interval_ms } => p::DeviceOp::Sense { kind, interval_ms },
        w::DeviceOp::Rumble { slot, delay_ms, duration_ms, strong, weak } => p::DeviceOp::Rumble { slot, delay_ms, duration_ms, strong, weak },
    }
}

pub(crate) fn to_page(ev: p::DeviceEvent) -> w::DeviceEvent {
    match ev {
        p::DeviceEvent::Locating { id } => w::DeviceEvent::Locating { id },
        p::DeviceEvent::Position { id, fix: f } => w::DeviceEvent::Position {
            id,
            fix: w::Fix {
                latitude: f.latitude,
                longitude: f.longitude,
                accuracy: f.accuracy,
                altitude: f.altitude,
                altitude_accuracy: f.altitude_accuracy,
                heading: f.heading,
                speed: f.speed,
                timestamp_ms: f.timestamp_ms,
            },
        },
        p::DeviceEvent::LocationFailed { id, error } => w::DeviceEvent::LocationFailed {
            id,
            error: match error {
                p::LocationError::Denied => w::LocationError::Denied,
                p::LocationError::Insecure => w::LocationError::Insecure,
                p::LocationError::Policy => w::LocationError::Policy,
                p::LocationError::Unavailable => w::LocationError::Unavailable,
            },
        },
        p::DeviceEvent::Sensed { kind, available, x, y, z, w } => w::DeviceEvent::Sensed { kind, available, x, y, z, w },
        p::DeviceEvent::Pads { pads } => w::DeviceEvent::Pads {
            pads: pads
                .into_iter()
                .take(4)
                .map(|p| w::PadState {
                    slot: p.slot,
                    buttons: p.buttons,
                    left_trigger: p.left_trigger,
                    right_trigger: p.right_trigger,
                    left_x: p.left_x,
                    left_y: p.left_y,
                    right_x: p.right_x,
                    right_y: p.right_y,
                })
                .collect(),
        },
    }
}
