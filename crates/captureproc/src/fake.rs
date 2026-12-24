//! Fuente de prueba: un microfono, una salida de audio y las camaras que se le pidan. No toca
//! ningun aparato: el microfono da un tono de 440 Hz.

use crate::writer::{Ring, Writer};
use rsm_media::shared::LiveWriter;
use rsm_protocol::capture::DeviceKind;
use rsm_protocol::captureproc::Device;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const RATE: u32 = 48_000;
const TONE: f32 = 440.0;
const LEVEL: f32 = 0.25;
/// Tramas de cada escritura: 10 ms.
const BLOCK: usize = 480;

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

    /// Escribe el tono en `ring`, al ritmo del reloj.
    pub fn open(&self, device: &str, ring: Ring) -> Result<Writer, bool> {
        if device != "micro-1" {
            return Err(false);
        }
        let mut live = LiveWriter::new(ring, RATE).ok_or(false)?;
        let writer = Writer::spawn(move |stop| {
            let start = Instant::now();
            let mut written = 0u64;
            let mut block = [0.0f32; BLOCK * 2];
            while !stop.load(Ordering::Acquire) {
                // Con el equipo cargado puede haber un retraso: lo muy atrasado no se recupera.
                let due = (start.elapsed().as_secs_f64() * f64::from(RATE)) as u64;
                written = written.max(due.saturating_sub(u64::from(RATE)));
                while written < due {
                    for (i, frame) in block.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                        let t = (written + i as u64) % u64::from(RATE);
                        *frame = [(t as f32 * TONE * std::f32::consts::TAU / RATE as f32).sin() * LEVEL; 2];
                    }
                    live.write(&block);
                    written += BLOCK as u64;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        writer.map_err(|_| false)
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
