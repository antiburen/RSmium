//! Proveedor de mentira para las pruebas: un microfono, una salida de audio y las camaras que se
//! le pidan. No toca ningun aparato.

use super::{Device, DeviceKind, Provider};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub struct Fake {
    cameras: AtomicU32,
    generation: AtomicU64,
}

impl Default for Fake {
    fn default() -> Fake {
        Fake { cameras: AtomicU32::new(1), generation: AtomicU64::new(0) }
    }
}

fn device(kind: DeviceKind, id: &str, label: &str, default: bool) -> Device {
    Device { kind, system_id: id.into(), label: label.into(), group: String::new(), default }
}

impl Provider for Fake {
    fn devices(&self) -> Vec<Device> {
        let mut out = vec![device(DeviceKind::AudioInput, "micro-1", "Microfono de prueba", true)];
        for i in 1..=self.cameras.load(Ordering::Acquire).min(16) {
            out.push(device(DeviceKind::VideoInput, &format!("camara-{i}"), &format!("Camara de prueba {i}"), i == 1));
        }
        out.push(device(DeviceKind::AudioOutput, "altavoz-1", "Altavoces de prueba", true));
        out
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    fn simulate_cameras(&self, count: u32) {
        self.cameras.store(count, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
}
