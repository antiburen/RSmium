//! Salidas de los `AudioContext` de la pagina hacia el mezclador del navegador.
//!
//! Cada salida es un reproductor mas (mismo espacio de numeros que los de `<video>` y `<audio>`):
//! el motor pide abrirla con [`crate::host::Host::audio_open`] y el navegador devuelve un bloque
//! de control (solo lectura, con el reloj de lo que ya sono) y un anillo de muestras que escribe
//! la pagina. Sin anillo (aun no llego, o el navegador no lo dio) las muestras no se aceptan y el
//! contexto sigue con su propio reloj.

use rsm_media::TICKS;
use rsm_media::shared::{Control, RingWriter, SharedBytes};
use std::collections::HashMap;

type Mem = Box<dyn SharedBytes>;

/// Salidas abiertas a la vez en un documento (las de `AudioContext` tienen su propio tope).
pub const MAX_OUTPUTS: usize = 64;

struct Output {
    rate: u32,
    channels: u32,
    control: Option<Control<Mem>>,
    ring: Option<RingWriter<Mem>>,
    /// Estereo entrelazado para el anillo.
    scratch: Vec<f32>,
}

/// Lo que el motor tiene que pedir al anfitrion.
#[derive(Debug, PartialEq)]
pub(crate) enum AudioOrder {
    Open { player: u32, rate: u32 },
    Play(u32, bool),
    Close(u32),
}

#[derive(Default)]
pub(crate) struct Outputs {
    map: HashMap<u32, Output>,
    pub orders: Vec<AudioOrder>,
    /// El documento se va: no se abren mas.
    shut: bool,
}

impl Outputs {
    /// Abre una salida con el numero de reproductor `player` (ya reservado por quien llama).
    pub fn open(&mut self, player: u32, rate: f32, channels: u32) -> bool {
        let rate = rate as u32;
        if self.shut || self.map.len() >= MAX_OUTPUTS || !(3000..=768_000).contains(&rate) || channels == 0 {
            return false;
        }
        self.map.insert(player, Output { rate, channels, control: None, ring: None, scratch: Vec::new() });
        self.orders.push(AudioOrder::Open { player, rate });
        self.orders.push(AudioOrder::Play(player, true));
        true
    }

    pub fn owns(&self, player: u32) -> bool {
        self.map.contains_key(&player)
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// El documento se destruye: suelta todas las salidas (y su memoria compartida), olvida las
    /// ordenes sin enviar y no abre mas. Devuelve los numeros a cerrar en el navegador.
    pub fn close_all(&mut self) -> Vec<u32> {
        self.shut = true;
        self.orders.clear();
        let mut gone: Vec<u32> = self.map.drain().map(|(p, _)| p).collect();
        gone.sort_unstable();
        gone
    }

    /// Bloque de control que dio el navegador.
    pub fn set_control(&mut self, player: u32, mem: Mem) {
        if let Some(o) = self.map.get_mut(&player) {
            o.control = Some(Control(mem)).filter(Control::valid);
        }
    }

    /// Anillo que dio el navegador: lo siguiente que se escriba empieza en el tiempo 0.
    pub fn set_ring(&mut self, player: u32, mem: Mem) {
        if let Some(o) = self.map.get_mut(&player) {
            o.ring = RingWriter::new(mem);
            if let Some(r) = &mut o.ring {
                r.begin(o.rate, 0);
            }
        }
    }

    /// Escribe muestras entrelazadas de `channels` canales; devuelve las tramas aceptadas. Al
    /// anillo van en estereo: mono se duplica y de mas de dos canales quedan los dos primeros.
    pub fn write(&mut self, player: u32, samples: &[f32]) -> usize {
        let Some(o) = self.map.get_mut(&player) else { return 0 };
        let Some(ring) = &mut o.ring else { return 0 };
        let ch = o.channels as usize;
        let frames = (samples.len() / ch).min(ring.free());
        o.scratch.clear();
        for f in samples.chunks_exact(ch).take(frames) {
            let (l, r) = (f[0], if ch > 1 { f[1] } else { f[0] });
            o.scratch.push(if l.is_finite() { l } else { 0.0 });
            o.scratch.push(if r.is_finite() { r } else { 0.0 });
        }
        ring.write(&o.scratch)
    }

    /// Segundos ya sonados de lo que acepto el anillo.
    pub fn position(&self, player: u32) -> Option<f64> {
        let o = self.map.get(&player)?;
        o.ring.as_ref()?;
        let clock = o.control.as_ref()?.clock();
        Some(clock.max(0) as f64 / TICKS as f64)
    }

    pub fn pause(&mut self, player: u32, paused: bool) {
        if self.owns(player) {
            self.orders.push(AudioOrder::Play(player, !paused));
        }
    }

    pub fn close(&mut self, player: u32) {
        if self.map.remove(&player).is_some() {
            self.orders.push(AudioOrder::Close(player));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_media::shared::{CONTROL_LEN, LocalBytes, RingReader, ring_len};

    fn mem(len: usize) -> (Mem, std::sync::Arc<LocalBytes>) {
        let m = std::sync::Arc::new(LocalBytes::new(len));
        (Box::new(m.clone()), m)
    }

    #[test]
    fn samples_reach_the_ring_in_stereo() {
        let mut o = Outputs::default();
        assert!(o.open(5, 48_000.0, 1));
        assert_eq!(o.orders, [AudioOrder::Open { player: 5, rate: 48_000 }, AudioOrder::Play(5, true)]);
        // Sin anillo no se acepta nada ni hay reloj.
        assert_eq!(o.write(5, &[0.5; 256]), 0);
        assert_eq!(o.position(5), None);
        let (ring, theirs) = mem(ring_len(100));
        o.set_ring(5, ring);
        let (control, _) = mem(CONTROL_LEN);
        o.set_control(5, control);
        // Solo cabe lo que hay sitio: el contexto sabe cuanto se quedo fuera.
        assert_eq!(o.write(5, &[0.5, f32::NAN, -0.25].repeat(50)), 100);
        let mut r = RingReader::new(theirs).unwrap();
        let (seg, _) = r.segment();
        assert_eq!((seg.rate, seg.start), (48_000, 0));
        let mut out = Vec::new();
        assert_eq!(r.read(&mut out, 3), 3);
        assert_eq!(out, [0.5, 0.5, 0.0, 0.0, -0.25, -0.25]);
        assert_eq!(o.position(5), Some(0.0));
    }

    #[test]
    fn hostile_requests_are_bounded() {
        let mut o = Outputs::default();
        assert!(!o.open(1, f32::NAN, 2) && !o.open(1, 1e9, 2) && !o.open(1, 48_000.0, 0));
        for p in 0..MAX_OUTPUTS as u32 {
            assert!(o.open(p, 44_100.0, 2));
        }
        assert!(!o.open(1000, 44_100.0, 2));
        // Otro numero no toca nada.
        assert_eq!(o.write(4242, &[0.0; 4]), 0);
        o.close(3);
        o.close(3);
        assert_eq!(o.orders.iter().filter(|x| **x == AudioOrder::Close(3)).count(), 1);
    }

    /// Al destruirse el documento se sueltan todas las salidas, lo que no se llego a pedir no se
    /// pide, y ya no se abre ninguna (un oyente de `unload` no deja una sonando).
    #[test]
    fn a_destroyed_document_releases_its_outputs() {
        let mut o = Outputs::default();
        assert!(o.open(7, 48_000.0, 2) && o.open(2, 48_000.0, 2));
        let (ring, _) = mem(ring_len(100));
        o.set_ring(7, ring);
        assert_eq!(o.close_all(), [2, 7]);
        assert!(o.orders.is_empty() && o.is_empty());
        assert_eq!(o.write(7, &[0.5; 4]), 0);
        assert!(!o.open(9, 48_000.0, 2));
        assert!(o.orders.is_empty() && o.close_all().is_empty());
    }
}
