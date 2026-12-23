//! Lo del perfil que no se ha podido leer: cuando volver a intentarlo, y que hacer con lo que esta
//! danado.

use std::path::Path;
use std::time::{Duration, Instant};

/// Primera y mas larga espera entre reintentos.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// Los reintentos de una lectura, cada vez mas espaciados.
#[derive(Default)]
pub struct Backoff {
    due: Option<Instant>,
    wait: Duration,
}

impl Backoff {
    /// Toca intentarlo; si es que si, el siguiente queda mas lejos.
    pub fn ready(&mut self) -> bool {
        self.ready_at(Instant::now())
    }

    fn ready_at(&mut self, now: Instant) -> bool {
        if self.due.is_some_and(|due| now < due) {
            return false;
        }
        self.wait = (self.wait * 2).clamp(FIRST_WAIT, LONGEST_WAIT);
        self.due = Some(now + self.wait);
        true
    }
}

/// Aparta un archivo del perfil que no se entiende, y lo dice (sin la ruta). `false` si no se ha
/// podido: entonces no se puede escribir encima.
pub fn set_aside(path: &Path) -> bool {
    let done = rsm_sys::replace::set_aside(path).is_ok();
    let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    let what = if done { "se ha apartado" } else { "no se ha podido apartar" };
    eprintln!("rsmium: {name} estaba danado y {what}");
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn los_reintentos_se_espacian_hasta_un_minuto() {
        let mut b = Backoff::default();
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        assert!(b.ready_at(start), "el primero, ya");
        let due: Vec<u64> = (1..=200).filter(|&s| b.ready_at(at(s))).collect();
        assert_eq!(due, [1, 3, 7, 15, 31, 63, 123, 183]);
    }
}
