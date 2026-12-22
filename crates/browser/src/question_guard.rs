//! Contestar una pregunta del navegador (un permiso, descargar varios archivos) solo vale si ya
//! estaba a la vista: como Chrome, las pulsaciones sobre una pregunta recien aparecida no
//! cuentan, para que un doble clic o un clic que iba a otra cosa no conteste lo que no se ha
//! llegado a leer. Aqui esta tambien el reloj de esos plazos, que las pruebas paran y adelantan.

use rsm_protocol::{PageId, RequestId};
use std::time::{Duration, Instant};

/// Lo que tiene que llevar pintada una pregunta para poder contestarla.
pub(crate) const ARM_DELAY: Duration = Duration::from_millis(500);

/// El reloj de los plazos de las preguntas: el del sistema, o uno parado que mueve el guion de
/// pruebas.
#[derive(Default)]
pub(crate) struct Clock(Option<Instant>);

impl Clock {
    pub(crate) fn now(&self) -> Instant {
        self.0.unwrap_or_else(Instant::now)
    }

    /// Para el reloj (si no lo estaba) y lo adelanta.
    pub(crate) fn advance(&mut self, by: Duration) {
        self.0 = Some(self.now() + by);
    }
}

/// Que pregunta es: la de una pestana y una peticion concretas.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Question {
    Permission(u64, PageId, RequestId),
    /// Descargar varios archivos: la pestana y el origen.
    Downloads(u64, String),
}

/// La pregunta pintada en una ventana y la que habia al bajar el boton.
#[derive(Default)]
pub(crate) struct QuestionGuard {
    shown: Option<(Question, Instant)>,
    pressed: Option<Question>,
}

impl QuestionGuard {
    /// Lo que se acaba de pintar (`None`: ninguna a la vista). Otra pregunta, o la misma despues
    /// de haber estado tapada, empieza su plazo de nuevo.
    pub(crate) fn painted(&mut self, question: Option<Question>, now: Instant) {
        if self.shown.as_ref().map(|s| &s.0) != question.as_ref() {
            self.shown = question.map(|q| (q, now));
        }
    }

    /// La ventana vuelve a activarse: el plazo empieza de nuevo.
    pub(crate) fn restart(&mut self, now: Instant) {
        self.pressed = None;
        if let Some(s) = &mut self.shown {
            s.1 = now;
        }
    }

    /// Baja el boton: se apunta la pregunta que se podia contestar en ese momento.
    pub(crate) fn press(&mut self, now: Instant) {
        let armed = self.shown.as_ref().filter(|s| now.saturating_duration_since(s.1) >= ARM_DELAY);
        self.pressed = armed.map(|s| s.0.clone());
    }

    /// Se suelta el boton sobre una respuesta: vale si `current`, la pregunta que se contestaria,
    /// es la que habia al bajarlo.
    pub(crate) fn release(&mut self, current: Option<Question>) -> bool {
        let pressed = self.pressed.take();
        pressed.is_some() && pressed == current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(request: u32) -> Option<Question> {
        Some(Question::Permission(1, 1, request))
    }

    fn click(g: &mut QuestionGuard, at: Instant, current: Option<Question>) -> bool {
        g.press(at);
        g.release(current)
    }

    #[test]
    fn a_question_is_answered_only_once_it_has_been_seen() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let mut g = QuestionGuard::default();
        // Sin pintar no hay respuesta, por mucho que pase.
        assert!(!click(&mut g, at(10_000), question(1)));
        g.painted(question(1), at(0));
        assert!(!click(&mut g, at(499), question(1)));
        // Bajar antes de tiempo y soltar despues tampoco.
        g.press(at(400));
        g.painted(question(1), at(900));
        assert!(!g.release(question(1)));
        assert!(click(&mut g, at(500), question(1)));
        // Un doble clic: el segundo ya da con la siguiente, este o no pintada.
        assert!(!click(&mut g, at(600), question(2)));
        g.painted(question(2), at(610));
        assert!(!click(&mut g, at(700), question(2)));
        assert!(click(&mut g, at(1110), question(2)));
    }

    #[test]
    fn the_answer_goes_to_the_question_under_the_button() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let mut g = QuestionGuard::default();
        g.painted(question(1), at(0));
        // Cambia mientras el boton esta bajado.
        g.press(at(600));
        g.painted(question(2), at(700));
        assert!(!g.release(question(2)));
        // Tapada y vuelta a ver.
        g.painted(None, at(2000));
        g.painted(question(2), at(3000));
        assert!(!click(&mut g, at(3100), question(2)));
        // La ventana se activa con un clic encima de la pregunta.
        g.restart(at(5000));
        assert!(!click(&mut g, at(5000), question(2)));
        assert!(click(&mut g, at(5500), question(2)));
        // Activarse con el boton bajado lo anula.
        g.press(at(6000));
        g.restart(at(6000));
        assert!(!g.release(question(2)));
    }

    #[test]
    fn the_clock_can_be_stopped() {
        let mut c = Clock::default();
        c.advance(Duration::ZERO);
        let stopped = c.now();
        assert_eq!(c.now(), stopped);
        c.advance(ARM_DELAY);
        assert_eq!(c.now(), stopped + ARM_DELAY);
    }
}
