//! `navigator.connection` (Network Information) como Chrome de escritorio: `effectiveType`, `rtt`,
//! `downlink` y `saveData`, sin `type` ni `downlinkMax` (Chrome solo los da en moviles y ChromeOS).
//!
//! Los valores salen de lo que mide la red de este proceso, como el estimador de calidad de red de
//! Chrome: el RTT de HTTP (de pedir a la cabecera de la respuesta) y el caudal de los cuerpos
//! grandes, la mediana de las ultimas observaciones, y solo de respuestas cuyos tiempos ya ve la
//! pagina (las que pasan `Timing-Allow-Origin`). Se dan como Chrome (`NetworkStateNotifier`):
//! multiplicados por un ruido de 0,90 a 1,10 en pasos de 0,01 que depende del host y de una sal
//! del proceso (1 a 20), y redondeados: el RTT al multiplo de 50 ms mas cercano, como mucho 3000;
//! el caudal al multiplo de 50 kbit/s mas cercano, como mucho 10 Mbit/s. `effectiveType` sale
//! solo del RTT de HTTP, con los umbrales de Chrome. Sin observaciones, los valores por defecto de
//! Chrome para una conexion de tipo desconocido (115 ms y 1961 kbit/s).
//!
//! Lo usan reproductores como el de YouTube: sin `downlink` su estimador de ancho de banda arranca
//! sin dato y no lo manda al servidor de video.
//!
//! Pendiente: el evento `change` (los valores cambian con las observaciones, pero no se avisa).

use std::sync::Mutex;

/// Observaciones que se guardan de cada clase (las mas viejas se olvidan).
pub const MAX_SAMPLES: usize = 20;
/// Peticiones esperando su cuerpo a la vez como mucho (las demas no dan caudal).
pub const MAX_PENDING: usize = 256;
/// Cuerpo minimo para medir caudal: con menos, manda la latencia y no el ancho de banda.
pub const MIN_THROUGHPUT_BYTES: u64 = 32 * 1024;
/// Sin observaciones: RTT de HTTP (ms) y caudal (kbit/s), los de Chrome para una conexion de tipo
/// desconocido (`network_quality_estimator_params.cc`).
pub const DEFAULT_RTT_MS: f64 = 115.0;
pub const DEFAULT_KBPS: f64 = 1961.0;
/// Topes y pasos de lo que se da (los de Chrome).
pub const MAX_RTT_MS: f64 = 3000.0;
pub const RTT_STEP_MS: f64 = 50.0;
pub const MAX_KBPS: f64 = 10_000.0;
pub const KBPS_STEP: f64 = 50.0;

/// Lo que da `navigator.connection`, ya redondeado.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quality {
    pub effective_type: &'static str,
    /// Milisegundos.
    pub rtt: f64,
    /// Mbit/s.
    pub downlink: f64,
}

/// Estimador: las ultimas observaciones de RTT y de caudal, y las peticiones con cabecera que aun
/// esperan el fin de su cuerpo.
#[derive(Debug, Default)]
pub struct Estimator {
    rtts: Vec<f64>,
    kbps: Vec<f64>,
    /// (peticion, instante de la cabecera en ms desde que empezo).
    pending: Vec<(u64, f64)>,
}

fn keep(v: &mut Vec<f64>, x: f64) {
    if v.len() >= MAX_SAMPLES {
        v.remove(0);
    }
    v.push(x);
}

fn median(v: &[f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let n = s.len();
    Some(if n % 2 == 1 { s[n / 2] } else { (s[n / 2 - 1] + s[n / 2]) / 2.0 })
}

/// Tipo efectivo segun el RTT de HTTP, con los umbrales de Chrome
/// (`kHttpRttEffectiveConnectionTypeThresholds`; el caudal no cuenta).
pub fn effective_type(rtt_ms: f64) -> &'static str {
    if rtt_ms >= 2010.0 {
        "slow-2g"
    } else if rtt_ms >= 1420.0 {
        "2g"
    } else if rtt_ms >= 272.0 {
        "3g"
    } else {
        "4g"
    }
}

/// Ruido de Chrome para `host` con la sal `salt`: de 0,90 a 1,10 en pasos de 0,01, el mismo para
/// un host mientras viva el proceso. Sin host, ninguno. (Chrome usa el hash de cadenas de WTF;
/// aqui FNV-1a: otro reparto, el mismo rango.)
pub fn noise(host: &str, salt: u8) -> f64 {
    if host.is_empty() {
        return 1.0;
    }
    let hash = host.bytes().fold(0x811C_9DC5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    0.9 + f64::from(hash.wrapping_add(u32::from(salt)) % 21) * 0.01
}

/// RTT y caudal tal como los da Chrome: con el ruido, el tope y el redondeo.
pub fn rounded(rtt_ms: f64, kbps: f64, multiplier: f64) -> (f64, f64) {
    let rtt = ((rtt_ms * multiplier).min(MAX_RTT_MS) / RTT_STEP_MS).round() * RTT_STEP_MS;
    let kbps = ((kbps * multiplier).min(MAX_KBPS) / KBPS_STEP).round() * KBPS_STEP;
    (rtt.max(0.0), kbps.max(0.0) / 1000.0)
}

impl Estimator {
    /// Cabecera de una respuesta: `request_start` y `response_start` en ms desde que empezo la
    /// peticion. Si no hay tiempos (opacos, de la cache o sin red) no cuenta.
    pub fn head(&mut self, id: u64, request_start: f64, response_start: f64, from_cache: bool) {
        self.pending.retain(|p| p.0 != id);
        if from_cache || !(request_start > 0.0 && response_start >= request_start) || !response_start.is_finite() {
            return;
        }
        keep(&mut self.rtts, response_start - request_start);
        if self.pending.len() >= MAX_PENDING {
            self.pending.remove(0);
        }
        self.pending.push((id, response_start));
    }

    /// Fin del cuerpo de una respuesta con [`Estimator::head`]: `response_end` en ms desde que
    /// empezo la peticion y los bytes que llegaron por la red.
    pub fn body(&mut self, id: u64, response_end: f64, transfer_size: u64) {
        let Some(i) = self.pending.iter().position(|p| p.0 == id) else { return };
        let (_, start) = self.pending.remove(i);
        let ms = response_end - start;
        // Por debajo de 1 ms el reloj no da para medir (y el caudal saldria infinito).
        if transfer_size >= MIN_THROUGHPUT_BYTES && ms.is_finite() && ms >= 1.0 {
            // bits por milisegundo son kbit/s.
            keep(&mut self.kbps, transfer_size as f64 * 8.0 / ms);
        }
    }

    /// Lo que ve una pagina de `host` con el ruido `multiplier` (ver [`noise`]).
    pub fn quality(&self, multiplier: f64) -> Quality {
        let rtt = median(&self.rtts).unwrap_or(DEFAULT_RTT_MS);
        let kbps = median(&self.kbps).unwrap_or(DEFAULT_KBPS);
        let (shown_rtt, downlink) = rounded(rtt, kbps, multiplier);
        Quality { effective_type: effective_type(rtt), rtt: shown_rtt, downlink }
    }
}

/// El estimador del proceso (lo comparten todas sus paginas y workers, como el de Chrome).
static ESTIMATOR: Mutex<Estimator> = Mutex::new(Estimator { rtts: Vec::new(), kbps: Vec::new(), pending: Vec::new() });

/// Sal del ruido de este proceso (de 1 a 20, como en Chrome); la fija el proceso al arrancar.
static SALT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);

/// Fija la sal del ruido (se lleva a 1..=20).
pub fn set_salt(salt: u8) {
    SALT.store(salt % 20 + 1, std::sync::atomic::Ordering::Relaxed);
}

fn with<R>(f: impl FnOnce(&mut Estimator) -> R) -> R {
    let mut e = ESTIMATOR.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    f(&mut e)
}

/// Cabecera de una respuesta de la red de este proceso (ver [`Estimator::head`]).
pub fn observe_head(id: u64, request_start: f64, response_start: f64, from_cache: bool) {
    with(|e| e.head(id, request_start, response_start, from_cache));
}

/// Fin del cuerpo de esa respuesta (ver [`Estimator::body`]).
pub fn observe_body(id: u64, response_end: f64, transfer_size: u64) {
    with(|e| e.body(id, response_end, transfer_size));
}

/// Lo que da ahora `navigator.connection` a una pagina o worker de `host`.
pub fn quality(host: &str) -> Quality {
    let m = noise(host, SALT.load(std::sync::atomic::Ordering::Relaxed));
    with(|e| e.quality(m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_before_any_observation() {
        // Los de Chrome para una conexion desconocida: 115 ms -> 100; 1961 kbit/s -> 1950.
        let q = Estimator::default().quality(1.0);
        assert_eq!(q, Quality { effective_type: "4g", rtt: 100.0, downlink: 1.95 });
    }

    /// El redondeo de Chrome (`RoundRtt` y `RoundMbps`): al multiplo mas cercano de 50 ms y de
    /// 50 kbit/s, despues del ruido y del tope.
    #[test]
    fn rounding_like_chrome() {
        assert_eq!(rounded(0.0, 0.0, 1.0), (0.0, 0.0));
        assert_eq!(rounded(24.9, 24.9, 1.0), (0.0, 0.0));
        assert_eq!(rounded(25.0, 25.0, 1.0), (50.0, 0.05));
        assert_eq!(rounded(74.9, 74.9, 1.0), (50.0, 0.05));
        assert_eq!(rounded(75.0, 75.0, 1.0), (100.0, 0.1));
        assert_eq!(rounded(2974.0, 9974.0, 1.0), (2950.0, 9.95));
        assert_eq!(rounded(2976.0, 9976.0, 1.0), (3000.0, 10.0));
        assert_eq!(rounded(90_000.0, 1e9, 1.0), (3000.0, 10.0));
        // El ruido se aplica antes del redondeo y del tope.
        assert_eq!(rounded(100.0, 1000.0, 1.1), (100.0, 1.1));
        assert_eq!(rounded(240.0, 2000.0, 0.9), (200.0, 1.8));
        assert_eq!(rounded(2800.0, 9500.0, 1.1), (3000.0, 10.0));
    }

    /// El ruido: de 0,90 a 1,10 en pasos de 0,01, fijo por host y sal; sin host, ninguno.
    #[test]
    fn noise_like_chrome() {
        assert_eq!(noise("", 7), 1.0);
        let mut seen = std::collections::BTreeSet::new();
        for i in 0..2000 {
            let host = format!("h{i}.example");
            let m = noise(&host, 3);
            assert!((0.9 - 1e-9..=1.1 + 1e-9).contains(&m), "{m}");
            assert!(((m - 0.9) * 100.0 - ((m - 0.9) * 100.0).round()).abs() < 1e-6, "{m}");
            assert_eq!(noise(&host, 3), m);
            seen.insert(((m - 0.9) * 100.0).round() as i32);
        }
        assert_eq!(seen.len(), 21);
        // La sal cambia el ruido de un host (un paso por unidad, dando la vuelta a los 21).
        let a = ((noise("www.youtube.com", 1) - 0.9) * 100.0).round() as i32;
        let b = ((noise("www.youtube.com", 2) - 0.9) * 100.0).round() as i32;
        assert_eq!(b, (a + 1) % 21);
    }

    /// RTT de la mediana; caudal de los cuerpos grandes; el tipo solo por el RTT.
    #[test]
    fn median_of_the_observations() {
        let mut e = Estimator::default();
        // RTT 30, 80 y 140: mediana 80 -> 100.
        e.head(1, 10.0, 40.0, false);
        e.head(2, 10.0, 90.0, false);
        e.head(3, 10.0, 150.0, false);
        // 400 KB en 100 ms: 32768 kbit/s, tope 10 Mbit/s.
        e.body(1, 140.0, 409_600);
        assert_eq!(e.quality(1.0), Quality { effective_type: "4g", rtt: 100.0, downlink: 10.0 });
        // Dos mas lentas: 64 KiB en 1000 ms (524,288 kbit/s) dos veces: mediana -> 0,5. Un caudal
        // bajo no cambia el tipo (Chrome solo mira el RTT).
        e.body(2, 1090.0, 65_536);
        e.body(3, 1150.0, 65_536);
        assert_eq!(e.quality(1.0), Quality { effective_type: "4g", rtt: 100.0, downlink: 0.5 });
        assert_eq!(e.quality(1.1), Quality { effective_type: "4g", rtt: 100.0, downlink: 0.6 });
    }

    /// Lo opaco, lo de la cache, los cuerpos pequenos o instantaneos y los fines sin cabecera no
    /// cuentan.
    #[test]
    fn what_does_not_count() {
        let mut e = Estimator::default();
        e.head(1, 0.0, 0.0, false);
        e.head(2, 5.0, 900.0, true);
        e.head(3, 5.0, 3.0, false);
        e.body(1, 2000.0, 1 << 20);
        e.body(9, 2000.0, 1 << 20);
        assert_eq!(e.quality(1.0), Estimator::default().quality(1.0));
        e.head(4, 5.0, 2505.0, false);
        e.body(4, 3505.0, 1000);
        e.head(5, 5.0, 2505.0, false);
        e.body(5, 2505.5, 1 << 20);
        let q = e.quality(1.0);
        // Solo cuentan sus RTT (2500 ms): "slow-2g"; el caudal sigue el de por defecto.
        assert_eq!((q.rtt, q.downlink, q.effective_type), (2500.0, 1.95, "slow-2g"));
        // Un segundo fin de la misma peticion no cuenta otra vez.
        e.head(6, 5.0, 2505.0, false);
        e.body(6, 3505.0, 1 << 20);
        e.body(6, 3505.0, 1);
        assert_eq!(e.kbps.len(), 1);
    }

    #[test]
    fn only_the_last_samples_are_kept() {
        let mut e = Estimator::default();
        for i in 0..(MAX_SAMPLES as u64 + 5) {
            e.head(i, 1.0, 3001.0, false);
        }
        for i in 0..MAX_SAMPLES as u64 {
            e.head(100 + i, 1.0, 21.0, false);
        }
        assert_eq!(e.rtts.len(), MAX_SAMPLES);
        assert_eq!(e.quality(1.0).rtt, 0.0);
        for i in 0..(MAX_PENDING as u64 + 10) {
            e.head(1000 + i, 1.0, 2.0, false);
        }
        assert_eq!(e.pending.len(), MAX_PENDING);
    }

    #[test]
    fn effective_type_thresholds() {
        assert_eq!(effective_type(271.9), "4g");
        assert_eq!(effective_type(272.0), "3g");
        assert_eq!(effective_type(1419.0), "3g");
        assert_eq!(effective_type(1420.0), "2g");
        assert_eq!(effective_type(2010.0), "slow-2g");
    }

    #[test]
    fn salt_stays_in_chromes_range() {
        for (given, kept) in [(0u8, 1u8), (19, 20), (20, 1), (255, 16)] {
            set_salt(given);
            assert_eq!(SALT.load(std::sync::atomic::Ordering::Relaxed), kept);
        }
    }
}
