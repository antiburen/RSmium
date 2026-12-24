//! Cuando recoger la basura de las paginas sin que se note: tras `load`, solo si la pausa prevista
//! cabe en un hueco; las grandes, cuando su pestana se oculta.

use std::time::Duration;

/// Con menos margen hasta lo siguiente que hacer, el hilo no esta libre para recoger basura.
pub(crate) const IDLE_SLACK: Duration = Duration::from_millis(8);
/// Pausa mas larga que se admite con algo a la vista.
const VISIBLE_PAUSE: Duration = Duration::from_millis(8);
/// Lo que cuesta recoger cada MiB de heap antes de haberlo medido: unos 10 MiB en 8 ms.
const PER_MIB: Duration = Duration::from_micros(800);
/// Con un heap menor, lo medido es sobre todo coste fijo y no dice nada de los grandes.
const MEASURABLE: usize = 4 << 20;
/// Al ocultarse se recoge si desde la ultima vez el heap crecio esto y al menos un cuarto.
const GROWTH: usize = 4 << 20;

/// Lo que tarda recoger cada MiB, segun las ultimas veces.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pace(Duration);

impl Default for Pace {
    fn default() -> Self {
        Pace(PER_MIB)
    }
}

impl Pace {
    /// Si recoger un heap de `bytes` cabe en una pausa que no se note.
    pub(crate) fn unnoticed(self, bytes: usize) -> bool {
        self.0.mul_f64(mib(bytes)) <= VISIBLE_PAUSE
    }

    /// Apunta lo que tardo de verdad.
    pub(crate) fn learn(&mut self, bytes: usize, took: Duration) {
        if bytes >= MEASURABLE {
            self.0 = (self.0 + took.div_f64(mib(bytes))) / 2;
        }
    }
}

fn mib(bytes: usize) -> f64 {
    bytes as f64 / f64::from(1 << 20)
}

/// Si un heap que ocupa `bytes`, y ocupaba `before` tras la ultima recogida, crecio bastante.
pub(crate) fn grown(bytes: usize, before: usize) -> bool {
    bytes >= before + GROWTH.max(before / 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// La prevision sigue a lo medido en los heaps grandes y no a lo de los pequenos.
    #[test]
    fn the_predicted_pause_follows_what_was_measured() {
        let mut pace = Pace::default();
        assert!(pace.unnoticed(10 << 20));
        assert!(!pace.unnoticed(11 << 20));
        pace.learn(1 << 20, Duration::from_millis(50));
        assert_eq!(pace.0, PER_MIB, "un heap pequeno no dice nada");
        pace.learn(8 << 20, Duration::from_millis(32));
        assert_eq!(pace.0, Duration::from_micros(2400));
        assert!(!pace.unnoticed(4 << 20));
    }

    #[test]
    fn a_hidden_heap_is_worth_collecting_once_it_has_grown_enough() {
        assert!(grown(4 << 20, 0) && !grown((4 << 20) - 1, 0));
        assert!(grown(50 << 20, 40 << 20) && !grown(49 << 20, 40 << 20));
    }
}
