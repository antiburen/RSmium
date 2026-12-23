//! Cuando dar por colgado a un proceso que no contesta. Un plazo de reloj no basta: con el equipo
//! dormido o el navegador parado nadie ha podido contestar, y con el equipo saturado un proceso
//! sano puede tardar mucho mas que el plazo en tener turno. Cuenta el tiempo que corre el navegador
//! y, pasado el plazo, se mira si el proceso tambien lo ha tenido (como en [`crate::startup`]):
//! gasto un plazo entero de CPU sin contestar (un bucle) o no gasta nada (bloqueado). Uno que
//! avanza poco a poco sigue teniendo tiempo, hasta un tope de varios plazos.
//!
//! Donde darlo por colgado es matarlo sin preguntar, no gastar nada no basta: uno sin turno o
//! paginando tampoco gasta (ver [`Silence::lost`]).
//!
//! Una pagina de pestana no se mata sola ni se avisa de ella por un latido: como en Chrome, se la vigila desde
//! que el usuario le manda algo ([`Unacked`]) y lo mas que pasa es que se pregunte.

use crate::startup::PROGRESS;
use rsm_protocol::PageId;
use rsm_sys::ipc::Patience;
use rsm_sys::sandbox::SandboxedProcess;
use std::time::{Duration, Instant};

/// Lo que cuenta como mucho cada mirada. Si entre dos pasa bastante mas, el navegador estuvo
/// parado y la cuenta empieza de nuevo (ver [`Patience`]).
const STEP: Duration = Duration::from_secs(1);
/// Menos que esto sin gastar CPU no dice nada: un proceso listo para correr puede estar unos
/// segundos sin turno.
const MIN_QUIET: Duration = Duration::from_secs(5);
/// Plazos que tiene, como mucho, un proceso que avanza sin contestar.
const MAX_LIMITS: u32 = 6;

/// CPU que lleva gastada `process`.
pub(crate) fn cpu(process: &SandboxedProcess) -> Option<Duration> {
    crate::startup::Child::cpu(process)
}

/// Lo que se lleva esperando una respuesta de un proceso.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Silence {
    clock: Patience,
    last: Instant,
    waited: Duration,
    /// Tiempo desde la ultima vez que gasto CPU.
    quiet: Duration,
    /// CPU que llevaba gastada a la primera mirada y a la ultima en que avanzo.
    cpu: Option<(Duration, Duration)>,
}

impl Silence {
    /// Se pide algo en `now`.
    pub fn new(now: Instant) -> Silence {
        Silence { clock: Patience::new(now), last: now, waited: Duration::ZERO, quiet: Duration::ZERO, cpu: None }
    }

    /// Sigue sin contestar en `now`, habiendo gastado `cpu` (`None` si no se sabe).
    pub fn look(&mut self, now: Instant, cpu: Option<Duration>) {
        let step = now.saturating_duration_since(self.last).min(STEP);
        self.last = now;
        let before = self.waited;
        self.waited = self.clock.round(step, now);
        if self.waited < before + step {
            (self.quiet, self.cpu) = (Duration::ZERO, cpu.map(|c| (c, c)));
            return;
        }
        match (&mut self.cpu, cpu) {
            (None, Some(c)) => self.cpu = Some((c, c)),
            (Some((_, seen)), Some(c)) if c >= *seen + PROGRESS => {
                (*seen, self.quiet) = (c, Duration::ZERO);
                return;
            }
            _ => {}
        }
        self.quiet += step;
    }

    /// Paso `limit` sin respuesta.
    pub fn overdue(&self, limit: Duration) -> bool {
        self.waited >= limit
    }

    /// Hay que darlo por colgado: paso `limit` y ademas lleva ese rato sin gastar CPU, o ha gastado
    /// tanta sin contestar, o van ya demasiados plazos.
    pub fn hung(&self, limit: Duration) -> bool {
        self.overdue(limit) && (self.quiet >= limit.max(MIN_QUIET) || self.spent(limit) || self.waited >= limit * MAX_LIMITS)
    }

    /// Como [`Silence::hung`] donde se le mata sin preguntar (el proceso que solo aloja marcos, el
    /// saludo): paso `limit` y ademas gasto tanta CPU sin contestar (un bucle) o van `cap` de
    /// espera. No gastar CPU, por si solo, no cuenta.
    pub fn lost(&self, limit: Duration, cap: Duration) -> bool {
        self.overdue(limit) && (self.spent(limit) || self.waited >= cap.max(limit))
    }

    fn spent(&self, limit: Duration) -> bool {
        self.cpu.is_some_and(|(first, seen)| seen - first >= limit)
    }
}

/// Entrada del usuario que el proceso de una pagina aun no ha confirmado haber atendido. Detras de
/// la entrada va un `Ping`: su `Pong` la confirma. Pasado el plazo sin el, se comprueba el hilo
/// principal con otro, y si tampoco contesta en su propio plazo, la pagina no responde.
#[derive(Debug)]
pub(crate) struct Unacked {
    /// Pestana a la que iba la entrada.
    pub page: PageId,
    seq: u32,
    /// El `Ping` de comprobacion y lo esperado al mandarlo.
    probe: Option<(u32, Duration)>,
    /// Llego mas entrada detras de ese `Ping`: al confirmarlo hay que seguir vigilando.
    pub more: bool,
    silence: Silence,
}

/// Que toca hacer con una entrada sin confirmar.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Wait,
    /// Mandar el `Ping` de comprobacion (ver [`Unacked::probed`]).
    Probe,
    Hung,
}

impl Unacked {
    /// Se mando entrada a `page` y, detras, el `Ping` `seq`.
    pub fn new(page: PageId, seq: u32, now: Instant) -> Unacked {
        Unacked { page, seq, probe: None, more: false, silence: Silence::new(now) }
    }

    /// Sigue sin confirmar en `now`: solo cuenta el tiempo que corre el navegador.
    pub fn look(&mut self, now: Instant, limit: Duration, probe_limit: Duration) -> Verdict {
        self.silence.look(now, None);
        match self.probe {
            None if self.silence.overdue(limit) => Verdict::Probe,
            Some((_, at)) if self.silence.overdue(at + probe_limit) => Verdict::Hung,
            _ => Verdict::Wait,
        }
    }

    pub fn probed(&mut self, seq: u32) {
        self.probe = Some((seq, self.silence.waited));
    }

    /// Si el `Pong` `seq` contesta a esta vigilancia.
    pub fn answers(&self, seq: u32) -> bool {
        seq == self.seq || self.probe.is_some_and(|(p, _)| p == seq)
    }

    /// Vuelve a contar desde cero (el usuario prefiere esperar, o la espera no era culpa suya).
    pub fn restart(&mut self, now: Instant) {
        self.probe = None;
        self.silence = Silence::new(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: Duration = Duration::from_secs(8);
    const LOOK: Duration = Duration::from_millis(250);

    /// Mira cada 250 ms un proceso que ha gastado `cpu(t)` a los `t` de la peticion, con un reloj
    /// falso que ademas salta lo que diga `stop(t)`. Devuelve cuanto se espero (sin las paradas)
    /// hasta darlo por colgado.
    fn until_hung(cpu: impl Fn(Duration) -> Duration, stop: impl Fn(Duration) -> Duration) -> Duration {
        until(cpu, stop, |s| s.hung(LIMIT))
    }

    fn until(cpu: impl Fn(Duration) -> Duration, stop: impl Fn(Duration) -> Duration, done: impl Fn(&Silence) -> bool) -> Duration {
        let start = Instant::now();
        let (mut now, mut ran) = (start, Duration::ZERO);
        let mut s = Silence::new(start);
        while !done(&s) {
            ran += LOOK;
            now += LOOK + stop(ran);
            s.look(now, Some(cpu(ran)));
            assert!(ran < Duration::from_secs(600), "nunca se da por colgado");
        }
        ran
    }

    fn close(a: Duration, b: Duration) -> bool {
        a.abs_diff(b) <= Duration::from_millis(500)
    }

    /// Un bucle (gasta toda la CPU) y un bloqueo (no gasta nada) se notan al pasar el plazo.
    #[test]
    fn a_busy_or_blocked_process_is_hung_at_the_limit() {
        let none = |_| Duration::ZERO;
        assert!(close(until_hung(|t| t, none), LIMIT));
        assert!(close(until_hung(none, none), LIMIT));
    }

    /// Sin turno casi todo el tiempo (30 ms de CPU cada 3 s): no esta colgado hasta el tope.
    #[test]
    fn a_starved_process_is_given_more_than_the_limit() {
        let starved = |t: Duration| Duration::from_millis(30) * (t.as_secs() / 3) as u32;
        assert!(close(until_hung(starved, |_| Duration::ZERO), LIMIT * MAX_LIMITS));
    }

    /// Donde se mata sin preguntar: un bucle se nota al pasar el plazo; quien no gasta nada o va
    /// poco a poco, solo en el tope; y el tope no acorta un plazo mas largo que el.
    #[test]
    fn killing_without_asking_waits_the_cap_for_a_process_without_cpu() {
        let cap = Duration::from_secs(60);
        let (none, awake) = (|_| Duration::ZERO, |_| Duration::ZERO);
        let lost = |s: &Silence| s.lost(LIMIT, cap);
        assert!(close(until(|t| t, awake, lost), LIMIT));
        assert!(close(until(none, awake, lost), cap));
        let starved = |t: Duration| Duration::from_millis(30) * (t.as_secs() / 3) as u32;
        assert!(close(until(starved, awake, lost), cap));
        assert!(close(until(none, awake, |s| s.lost(LIMIT, Duration::from_secs(1))), LIMIT));
    }

    /// El tiempo que el equipo estuvo dormido no cuenta: despues hace falta el plazo entero.
    #[test]
    fn time_asleep_does_not_count() {
        let night = |t: Duration| if t == Duration::from_secs(7) { Duration::from_secs(8 * 3600) } else { Duration::ZERO };
        assert!(close(until_hung(|_| Duration::ZERO, night), Duration::from_secs(7) + LIMIT));
    }

    /// Una entrada sin confirmar: a los 15 s de navegador corriendo se comprueba, 1 s despues se
    /// pregunta; confirmar o comprobar valen; volver a empezar pide otra vez el plazo entero.
    #[test]
    fn unacknowledged_input_is_probed_and_then_reported() {
        let (limit, probe) = (Duration::from_secs(15), Duration::from_secs(1));
        let start = Instant::now();
        let mut u = Unacked::new(1, 7, start);
        let mut now = start;
        let mut until = |u: &mut Unacked, want: Verdict| {
            let from = now;
            loop {
                now += LOOK;
                if u.look(now, limit, probe) == want {
                    return (now - from, now);
                }
                assert!(now - from < Duration::from_secs(600), "nunca {want:?}");
            }
        };
        let (waited, _) = until(&mut u, Verdict::Probe);
        assert!(close(waited, limit), "{waited:?}");
        assert!(u.answers(7) && !u.answers(8));
        u.probed(8);
        assert!(u.answers(7) && u.answers(8));
        let (waited, at) = until(&mut u, Verdict::Hung);
        assert!(close(waited, probe), "{waited:?}");
        u.restart(at);
        assert!(!u.answers(8));
        let (waited, _) = until(&mut u, Verdict::Probe);
        assert!(close(waited, limit), "{waited:?}");
    }

    /// Con un plazo corto, unos segundos sin turno tampoco son un bloqueo.
    #[test]
    fn a_short_limit_still_allows_a_few_seconds_without_a_turn() {
        let start = Instant::now();
        let mut s = Silence::new(start);
        for i in 1..=19 {
            s.look(start + LOOK * i, Some(Duration::ZERO));
        }
        let short = Duration::from_secs(1);
        assert!(s.overdue(short) && !s.hung(short));
        s.look(start + LOOK * 21, Some(Duration::ZERO));
        assert!(s.hung(short));
    }
}
