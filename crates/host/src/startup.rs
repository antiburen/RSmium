//! Espera al arranque de un proceso hijo (GPU, medios) sin tope de reloj.
//!
//! Mientras avance (llegan mensajes o gasta CPU) no es una caida, aunque tarde: con el equipo
//! saturado (otros procesos usando la CPU y la GPU) un arranque sano llego a pasar de 3 minutos
//! con solo unos 5 s de CPU, y un tope de reloj lo contaba como caida. Sin avanzar en `stall`,
//! o gastados `cpu_limit` de CPU propia sin terminar (uno perdido en un bucle), si lo es.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Tiempo de CPU que cuenta como avance.
pub(crate) const PROGRESS: Duration = Duration::from_millis(20);
/// Cada cuanto se mira el proceso mientras no llega nada.
const POLL: Duration = Duration::from_millis(250);

/// Topes de un arranque.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// Lo que puede pasar sin avanzar.
    pub stall: Duration,
    /// CPU propia que puede gastar.
    pub cpu_limit: Duration,
}

/// Lo que se sabe del proceso mientras arranca.
pub(crate) trait Child {
    /// CPU gastada hasta ahora.
    fn cpu(&self) -> Option<Duration>;
    /// Ya termino.
    fn exited(&self) -> bool;
}

impl Child for rsm_sys::sandbox::SandboxedProcess {
    fn cpu(&self) -> Option<Duration> {
        rsm_sys::process::cpu_time(std::os::windows::io::AsHandle::as_handle(self)).ok()
    }
    fn exited(&self) -> bool {
        self.wait(Some(Duration::ZERO)).ok().flatten().is_some()
    }
}

/// Espera `want` mensajes de `rx`. Devuelve los que llegaron y, para el registro, por que se
/// dejo de esperar. Deja de esperar tambien cuando `wanted` dice que ya no hace falta.
pub(crate) fn wait<T>(rx: &Receiver<T>, child: &dyn Child, want: usize, limits: Limits, wanted: &dyn Fn() -> bool) -> (Vec<T>, String) {
    wait_polling(rx, child, want, limits, POLL, wanted)
}

fn wait_polling<T>(rx: &Receiver<T>, child: &dyn Child, want: usize, limits: Limits, poll: Duration, wanted: &dyn Fn() -> bool) -> (Vec<T>, String) {
    let (start, mut last) = (Instant::now(), Instant::now());
    let mut cpu = child.cpu().unwrap_or_default();
    let mut got = Vec::new();
    let mut why = "";
    while got.len() < want {
        match rx.recv_timeout(poll) {
            Ok(m) => {
                got.push(m);
                last = Instant::now();
            }
            Err(RecvTimeoutError::Disconnected) => {
                why = "canal cerrado";
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                if !wanted() {
                    why = "ya no hace falta";
                    break;
                }
                if child.exited() {
                    why = "termino";
                    break;
                }
                let now = child.cpu().unwrap_or_default();
                if now >= cpu + PROGRESS {
                    (cpu, last) = (now, Instant::now());
                }
                if now >= limits.cpu_limit {
                    why = "tope de CPU";
                    break;
                }
                if last.elapsed() >= limits.stall {
                    why = "sin avanzar";
                    break;
                }
            }
        }
    }
    let reason = format!(
        "{} de {want} mensajes, {} ms de CPU, {} ms sin avanzar, {} ms en total{}{why}",
        got.len(),
        cpu.as_millis(),
        last.elapsed().as_millis(),
        start.elapsed().as_millis(),
        if why.is_empty() { "" } else { ": " }
    );
    (got, reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::mpsc::channel;

    /// Proceso de mentira: gasta `step` de CPU cada vez que se mira (las primeras `busy` veces,
    /// si se da) y saluda (por `tx`) a la vez numero `hello`.
    struct Fake {
        spent: Cell<Duration>,
        step: Duration,
        busy: Option<u32>,
        looks: Cell<u32>,
        hello: Option<(u32, std::sync::mpsc::Sender<u32>)>,
        exits_at: Option<u32>,
    }

    impl Child for Fake {
        fn cpu(&self) -> Option<Duration> {
            let n = self.looks.get() + 1;
            self.looks.set(n);
            if let Some((at, tx)) = &self.hello
                && n == *at
            {
                let _ = tx.send(7);
            }
            if self.busy.is_none_or(|b| n <= b) {
                self.spent.set(self.spent.get() + self.step);
            }
            Some(self.spent.get())
        }
        fn exited(&self) -> bool {
            self.exits_at.is_some_and(|n| self.looks.get() >= n)
        }
    }

    const POLL: Duration = Duration::from_millis(5);

    fn fake(step_ms: u64, hello: Option<u32>, exits_at: Option<u32>) -> (Fake, Receiver<u32>) {
        let (tx, rx) = channel();
        let f = Fake {
            spent: Cell::new(Duration::ZERO),
            step: Duration::from_millis(step_ms),
            busy: None,
            looks: Cell::new(0),
            hello: hello.map(|n| (n, tx.clone())),
            exits_at,
        };
        // El emisor queda vivo en `f` (o se suelta aqui si no saluda nunca: canal abierto igual).
        std::mem::forget(tx);
        (f, rx)
    }

    /// Lento pero avanzando: llega a saludar aunque pase mucho mas reloj que `stall`.
    #[test]
    fn slow_start_that_progresses_is_not_a_crash() {
        let (f, rx) = fake(30, Some(200), None);
        // 200 vistas de 5 ms son 1 s de reloj, 20 veces el plazo sin avanzar (50 ms).
        let limits = Limits { stall: Duration::from_millis(50), cpu_limit: Duration::from_secs(3600) };
        let (got, why) = wait_polling(&rx, &f, 1, limits, POLL, &|| true);
        assert_eq!(got, vec![7], "{why}");
    }

    /// Sin gastar CPU ni mandar nada: se deja de esperar por no avanzar.
    #[test]
    fn asleep_is_a_crash() {
        let (f, rx) = fake(0, None, None);
        let limits = Limits { stall: Duration::from_millis(50), cpu_limit: Duration::from_secs(3600) };
        let (got, why) = wait_polling(&rx, &f, 1, limits, POLL, &|| true);
        assert!(got.is_empty());
        assert!(why.ends_with("sin avanzar"), "{why}");
    }

    /// Gastando CPU sin terminar: el tope es de CPU, por mucho que avance.
    #[test]
    fn burning_cpu_without_finishing_is_a_crash() {
        // Deja de gastar tras 4 s de CPU: sin el tope (2 s) la espera acabaria igual, por no
        // avanzar, y la prueba fallaria en vez de quedarse colgada.
        let (mut f, rx) = fake(100, None, None);
        f.busy = Some(40);
        let limits = Limits { stall: Duration::from_secs(2), cpu_limit: Duration::from_secs(2) };
        let (got, why) = wait_polling(&rx, &f, 1, limits, POLL, &|| true);
        assert!(got.is_empty());
        assert!(why.ends_with("tope de CPU"), "{why}");
        assert!(f.looks.get() <= 25, "se paro al pasar el tope: {} vistas", f.looks.get());
    }

    /// Quien lo pidio ya no esta: no se espera a que arranque, aunque avance.
    #[test]
    fn an_unwanted_start_stops_the_wait() {
        let (f, rx) = fake(30, None, None);
        let limits = Limits { stall: Duration::from_secs(3600), cpu_limit: Duration::from_secs(3600) };
        let asked = Cell::new(0);
        let wanted = || {
            asked.set(asked.get() + 1);
            asked.get() < 3
        };
        let (got, why) = wait_polling(&rx, &f, 1, limits, POLL, &wanted);
        assert!(got.is_empty());
        assert!(why.ends_with("ya no hace falta"), "{why}");
    }

    /// Uno que termina sin saludar se deja de esperar en el acto.
    #[test]
    fn exit_stops_the_wait() {
        let (f, rx) = fake(0, None, Some(1));
        let limits = Limits { stall: Duration::from_secs(3600), cpu_limit: Duration::from_secs(3600) };
        let (got, why) = wait_polling(&rx, &f, 1, limits, POLL, &|| true);
        assert!(got.is_empty());
        assert!(why.ends_with("termino"), "{why}");
    }
}
