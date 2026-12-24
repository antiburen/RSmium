//! La copia de `document.cookie` de un documento.
//!
//! La verdad la tiene el navegador, que la cambia con cada respuesta de la red y con lo que
//! escriben otros documentos, de este proceso o de otro. La copia solo vale dentro del turno del
//! motor en que se tomo: en cualquier otro, la primera lectura pregunta y espera la respuesta,
//! como Chrome. Un turno es lo que el motor hace de una vez (un mensaje del navegador, un tic):
//! lo que cambie fuera no puede notarlo un script hasta el siguiente.

use std::cell::Cell;

thread_local! {
    static TURN: Cell<u64> = const { Cell::new(1) };
}

/// El motor va a correr, o algo se ha escrito: las copias tomadas antes pueden estar atrasadas.
pub(crate) fn next_turn() {
    TURN.set(TURN.get() + 1);
}

/// El turno de una copia que ya no se vuelve a preguntar.
const HELD: u64 = u64::MAX;

#[derive(Default)]
pub(crate) struct Jar {
    value: String,
    turn: u64,
}

impl Jar {
    /// Lo que dice el navegador en este turno.
    pub(crate) fn set(&mut self, value: String) {
        (self.value, self.turn) = (value, TURN.get());
    }

    /// El documento se va: sus oyentes de salida leen lo que habia, sin esperar a nadie.
    pub(crate) fn hold(&mut self) {
        self.turn = HELD;
    }

    /// Un script escribe `line`, que la copia recoge ya; la proxima lectura pregunta, en este
    /// documento y en los demas.
    pub(crate) fn write(&mut self, line: &str) {
        self.value = apply_cookie(&self.value, line);
        next_turn();
    }

    /// Lo que lee un script. `ask` pregunta al navegador; `None` si no se puede.
    pub(crate) fn read(&mut self, ask: impl FnOnce() -> Option<String>) -> &str {
        if self.turn != HELD
            && self.turn != TURN.get()
            && let Some(value) = ask()
        {
            self.set(value);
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
    fn a_copy_is_asked_for_again_in_another_turn_and_never_by_a_leaving_document() {
        let mut jar = Jar::default();
        jar.set("a=1".into());
        assert_eq!(jar.read(|| panic!("es de este turno")), "a=1");
        next_turn();
        assert_eq!(jar.read(|| None), "a=1", "si no se puede preguntar, la que habia");
        assert_eq!(jar.read(|| Some("a=2".into())), "a=2");
        assert_eq!(jar.read(|| panic!("es de este turno")), "a=2");
        jar.write("b=1");
        assert_eq!(jar.read(|| Some("a=2".into())), "a=2", "el navegador pudo no admitirla");
        jar.hold();
        next_turn();
        jar.write("c=1");
        assert_eq!(jar.read(|| panic!("el documento se va")), "a=2; c=1");
    }
}
