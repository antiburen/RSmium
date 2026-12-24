//! Camara y microfono entre la API web y el protocolo. El navegador decide que ve cada documento;
//! aqui solo se traduce.

use rsm_protocol::capture as p;
use rsm_webapi::capture as w;

pub(crate) fn to_browser(op: w::CaptureOp) -> p::CaptureOp {
    match op {
        w::CaptureOp::Enumerate { request } => p::CaptureOp::Enumerate { request },
        w::CaptureOp::Watch => p::CaptureOp::Watch {},
    }
}

pub(crate) fn to_page(ev: p::CaptureEvent) -> w::CaptureEvent {
    match ev {
        p::CaptureEvent::Devices { request, devices } => {
            let devices = devices.into_iter().map(|d| w::MediaDevice {
                kind: match d.kind {
                    p::DeviceKind::AudioInput => w::DeviceKind::AudioInput,
                    p::DeviceKind::VideoInput => w::DeviceKind::VideoInput,
                    p::DeviceKind::AudioOutput => w::DeviceKind::AudioOutput,
                },
                id: d.id,
                label: d.label,
                group: d.group,
            });
            w::CaptureEvent::Devices { request, devices: devices.collect() }
        }
        p::CaptureEvent::Changed {} => w::CaptureEvent::Changed,
    }
}
