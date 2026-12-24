//! La copia de `document.cookie` de un documento.
//!
//! La verdad la tiene el navegador, que la cambia con cada respuesta de la red y con lo que
//! escriben otros documentos, de este proceso o de otro. Lo que contesta a una lectura vale hasta
//! que avisa de que pudo cambiar (`CookiesChanged`, una vez por lectura), alguien escribe en este
//! proceso o caduca una de sus cookies; entonces la siguiente lectura pregunta y espera, como
//! Chrome. Preguntar tiene un tope, por debajo de lo que el navegador admite a un renderer: pasado
//! (una pagina que escribe y lee en bucle), se lee la copia que hay.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Cuantas veces pudo cambiar lo de alguna copia. Lo cuentan el hilo que lee del navegador y el
/// del motor.
static CHANGES: AtomicU64 = AtomicU64::new(1);

pub(crate) fn changed() {
    CHANGES.fetch_add(1, Ordering::Release);
}

pub(crate) fn changes() -> u64 {
    CHANGES.load(Ordering::Acquire)
}

/// Preguntas de golpe y por segundo que hace el proceso. Con sus escrituras (800 y 400) queda
/// lejos de los 20 000 mensajes y 2 000 por segundo que el navegador admite.
const ASK_BURST: u32 = 1000;
const ASK_RATE: u32 = 500;

/// Lo que queda del cupo de preguntas.
struct Asks {
    left: f64,
    at: Option<Instant>,
}

impl Asks {
    const fn new() -> Asks {
        Asks { left: ASK_BURST as f64, at: None }
    }

    fn take(&mut self, now: Instant) -> bool {
        let elapsed = self.at.map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f64());
        self.at = Some(now);
        self.left = (self.left + elapsed * f64::from(ASK_RATE)).min(f64::from(ASK_BURST));
        if self.left < 1.0 {
            return false;
        }
        self.left -= 1.0;
        true
    }
}

thread_local! {
    static ASKS: RefCell<Asks> = const { RefCell::new(Asks::new()) };
}

/// Gasta una pregunta del cupo; `false` si no queda.
pub(crate) fn may_ask(now: Instant) -> bool {
    ASKS.with_borrow_mut(|a| a.take(now))
}

/// La marca de una copia que hay que preguntar y la de una que ya no se vuelve a preguntar.
const STALE: u64 = 0;
const HELD: u64 = u64::MAX;

#[derive(Default)]
pub(crate) struct Jar {
    value: String,
    /// [`changes`] cuando se pregunto.
    seen: u64,
    /// Cuando caduca la primera de sus cookies.
    until: Option<Instant>,
}

impl Jar {
    /// Lo que llega con el documento. La primera lectura pregunta, que es lo que apunta a este
    /// proceso para que se le avise.
    pub(crate) fn load(&mut self, value: String) {
        (self.value, self.seen) = (value, STALE);
    }

    /// El documento se va: sus oyentes de salida leen lo que habia, sin esperar a nadie.
    pub(crate) fn hold(&mut self) {
        self.seen = HELD;
    }

    /// Un script escribe `line`, que la copia recoge ya; la proxima lectura pregunta, en este
    /// documento y en los demas.
    pub(crate) fn write(&mut self, line: &str) {
        self.value = apply_cookie(&self.value, line);
        if self.seen != HELD {
            self.seen = STALE;
        }
        changed();
    }

    /// Lo que lee un script. `ask` pregunta al navegador y dice cuantos segundos vale como mucho;
    /// `None` si no se puede. `changes` es [`changes`] antes de preguntar.
    pub(crate) fn read(&mut self, changes: u64, now: Instant, ask: impl FnOnce() -> Option<(String, u32)>) -> &str {
        if self.seen != HELD
            && (self.seen != changes || self.until.is_some_and(|t| t <= now))
            && let Some((value, fresh_for)) = ask()
        {
            (self.value, self.seen) = (value, changes);
            self.until = (fresh_for != u32::MAX).then(|| now + Duration::from_secs(fresh_for.into()));
        }
        &self.value
    }
}

/// La linea `Set-Cookie` lleva el atributo `Partitioned`.
pub(crate) fn is_partitioned(line: &str) -> bool {
    line.split(';').skip(1).any(|a| a.split('=').next().unwrap_or("").trim().eq_ignore_ascii_case("partitioned"))
}

/// Aplica a la copia lo que `document.cookie = line` haria en el navegador, para cuando no se le
/// puede preguntar. Las reglas de verdad (dominio, `Secure`, terceros) las aplica el.
fn apply_cookie(jar: &str, line: &str) -> String {
    let mut parts = line.split(';');
    let pair = parts.next().unwrap_or("").trim();
    let (name, value) = pair.split_once('=').map_or(("", pair), |(n, v)| (n.trim(), v.trim()));
    if name.is_empty() && value.is_empty() {
        return jar.to_string();
    }
    let mut expired = false;
    for attr in parts {
        let (k, v) = attr.split_once('=').map_or((attr.trim(), ""), |(k, v)| (k.trim(), v.trim()));
        if k.eq_ignore_ascii_case("max-age") {
            expired |= v.parse::<i64>().is_ok_and(|n| n <= 0);
        } else if k.eq_ignore_ascii_case("expires") {
            // Las fechas de borrado habituales son de 1970.
            expired |= v.contains("1970") || v.contains(" 0000 ") || v.contains("-70 ");
        } else if k.eq_ignore_ascii_case("httponly") {
            // Un script no puede crear cookies `HttpOnly`.
            return jar.to_string();
        }
    }
    let same = |c: &&str| c.split_once('=').map_or(name.is_empty() && *c == value, |(n, _)| n == name);
    let mut all: Vec<&str> = jar.split("; ").filter(|c| !c.is_empty() && !same(c)).collect();
    let new = if name.is_empty() { value.to_string() } else { format!("{name}={value}") };
    if !expired {
        all.push(&new);
    }
    all.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_copy_follows_script_writes() {
        assert_eq!(apply_cookie("", "a=1; path=/"), "a=1");
        assert_eq!(apply_cookie("a=1; b=2", "a=3"), "b=2; a=3");
        assert_eq!(apply_cookie("a=1; b=2", "a=; Max-Age=0"), "b=2");
        assert_eq!(apply_cookie("a=1; b=2", "b=x; expires=Thu, 01 Jan 1970 00:00:00 GMT"), "a=1");
        assert_eq!(apply_cookie("a=1", "h=1; HttpOnly"), "a=1");
        assert_eq!(apply_cookie("a=1", ""), "a=1");
        assert_eq!(apply_cookie("a=1", "suelta"), "a=1; suelta");
        assert!(is_partitioned("c=1; Secure; partitioned") && is_partitioned("c=1;Partitioned=x"));
        assert!(!is_partitioned("Partitioned=1; Secure") && !is_partitioned("c=Partitioned"));
    }

    #[test]
    fn a_copy_lasts_until_something_changes_or_a_cookie_expires() {
        let start = Instant::now();
        let later = |s| start + Duration::from_secs(s);
        let mut jar = Jar::default();
        jar.load("a=0".into());
        assert_eq!(jar.read(7, start, || None), "a=0", "si no se puede preguntar, la que habia");
        assert_eq!(jar.read(7, start, || Some(("a=1".into(), 60))), "a=1");
        assert_eq!(jar.read(7, later(59), || panic!("vale aun")), "a=1");
        assert_eq!(jar.read(7, later(60), || Some(("a=2".into(), u32::MAX))), "a=2", "caduco una");
        assert_eq!(jar.read(7, later(9999), || panic!("nada cambio")), "a=2");
        assert_eq!(jar.read(8, start, || Some(("a=3".into(), u32::MAX))), "a=3", "pudo cambiar");
        jar.write("b=1");
        assert_eq!(jar.read(8, start, || Some(("a=3".into(), u32::MAX))), "a=3", "el navegador pudo no admitirla");
        jar.hold();
        jar.write("c=1");
        assert_eq!(jar.read(99, start, || panic!("el documento se va")), "a=3; c=1");
    }

    #[test]
    fn asking_has_a_budget() {
        let start = Instant::now();
        let mut asks = Asks::new();
        assert!((0..ASK_BURST).all(|_| asks.take(start)));
        assert!(!asks.take(start));
        let later = start + Duration::from_secs(1);
        assert!((0..ASK_RATE).all(|_| asks.take(later)));
        assert!(!asks.take(later));
    }
}
