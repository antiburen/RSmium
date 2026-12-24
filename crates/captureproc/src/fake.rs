//! Fuente de prueba: un microfono, una salida de audio y las camaras que se le pidan. No toca
//! ningun aparato.

use rsm_protocol::capture::DeviceKind;
use rsm_protocol::captureproc::Device;

pub struct Fake {
    cameras: u32,
}

impl Default for Fake {
    fn default() -> Fake {
        Fake { cameras: 1 }
    }
}

fn device(kind: DeviceKind, id: &str, label: &str, default: bool) -> Device {
    Device { kind, system_id: id.into(), label: label.into(), group: String::new(), default }
}

impl Fake {
    pub fn set_cameras(&mut self, count: u32) {
        self.cameras = count.min(16);
    }

    pub fn devices(&self) -> Vec<Device> {
        let mut out = vec![device(DeviceKind::AudioInput, "micro-1", "Microfono de prueba", true)];
        for i in 1..=self.cameras {
            out.push(device(DeviceKind::VideoInput, &format!("camara-{i}"), &format!("Camara de prueba {i}"), i == 1));
        }
        out.push(device(DeviceKind::AudioOutput, "altavoz-1", "Altavoces de prueba", true));
        out
    }
}
