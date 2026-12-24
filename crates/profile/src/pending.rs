//! Lo del perfil que no se ha podido leer: cuando volver a intentarlo, y que hacer con lo que esta
//! danado.

use crate::profile;
use rsm_protocol::wire::{Reader, Wire, Writer};
use rsm_protocol::wire_struct;
use rsm_sys::replace::Stored;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Borrados apuntados por archivo como mucho.
pub const MAX_NOTES: usize = 10_000;
const E_NOTES: &[u8] = b"rsmium-borrados-v1";
/// La clase de borrado que vale en todos los almacenes: se pidio borrarlo todo.
pub const ALL: u8 = 0;

wire_struct! {
    /// Un borrado pedido sin haber podido leer lo guardado.
    pub struct Note {
        pub kind: u8,
        pub what: String,
        pub since: i64,
    }
}

/// Lo que se le ha borrado a un archivo que no se puede leer: se aplica al leerlo, tambien en un
/// arranque posterior. Va cifrado en `<archivo>.borrar`.
pub struct Notes {
    path: PathBuf,
    list: Vec<Note>,
    /// Lo apuntado antes esta y no se puede leer: no se pisa, y sin ello no se junta nada.
    blind: bool,
}

impl Notes {
    pub fn open(file: &Path) -> Notes {
        let mut name = file.as_os_str().to_os_string();
        name.push(".borrar");
        let mut notes = Notes { path: PathBuf::from(name), list: Vec::new(), blind: true };
        notes.ready(true);
        notes
    }

    /// Lee lo apuntado antes, si faltaba (`patient`: esperando a quien lo tenga); `false` si todavia
    /// no se puede.
    pub fn ready(&mut self, patient: bool) -> bool {
        if !self.blind {
            return true;
        }
        let read = if patient { profile::read_file } else { profile::read_file_now };
        let kept = match read(&self.path, Some(E_NOTES)) {
            Stored::Value(data) => {
                let mut r = Reader::new(&data);
                let list = Vec::<Note>::get(&mut r).ok().filter(|_| r.finish().is_ok());
                if list.is_none() {
                    set_aside(&self.path);
                }
                list.unwrap_or_default()
            }
            Stored::Damaged => {
                set_aside(&self.path);
                Vec::new()
            }
            Stored::Missing => Vec::new(),
            Stored::Unread => return false,
        };
        let new = std::mem::replace(&mut self.list, kept);
        self.blind = false;
        if !new.is_empty() {
            for note in new {
                self.push(note);
            }
            self.write();
        }
        true
    }

    pub fn list(&self) -> &[Note] {
        &self.list
    }

    /// Se pidio borrarlo todo y todavia no se ha podido.
    pub fn all(&self) -> bool {
        self.list.iter().any(|n| n.kind == ALL)
    }

    /// Borra `file` sin leerlo. Queda apuntado antes: si no se deja (`false`), se vuelve a borrar en
    /// vez de leerlo, tambien en otro arranque.
    #[must_use]
    pub fn erase(&mut self, file: &Path) -> bool {
        if !self.all() {
            // Lo apuntado antes ya no cuenta.
            self.list.clear();
            self.add(Note { kind: ALL, what: String::new(), since: 0 });
        }
        let done = rsm_sys::replace::remove(file).is_ok();
        if done {
            rsm_sys::replace::purge(file);
        }
        done
    }

    fn push(&mut self, note: Note) -> bool {
        let new = self.list.len() < MAX_NOTES && !self.list.contains(&note);
        if new {
            self.list.push(note);
        }
        new
    }

    pub fn add(&mut self, note: Note) {
        self.add_all(vec![note]);
    }

    pub fn add_all(&mut self, notes: Vec<Note>) {
        let mut new = false;
        for note in notes {
            new |= self.push(note);
        }
        if new && !self.blind {
            self.write();
        }
    }

    fn write(&self) {
        let mut w = Writer::new();
        self.list.put(&mut w);
        if profile::save_file(&self.path, Some(E_NOTES), &w.buf).is_err() {
            eprintln!("rsmium: borrado sin apuntar");
        }
    }

    /// Ya estan aplicados.
    pub fn done(self) {
        let _ = rsm_sys::replace::remove(&self.path);
    }
}

/// Lo guardado al lado de `file` mientras no se podia leer ([`rsm_sys::replace::beside`]), y si
/// esta ahi sin que se pueda leer tampoco: entonces no se escribe encima.
pub fn read_beside<T>(file: &Path, entropy: &[u8], decode: impl Fn(&[u8]) -> Option<T>) -> (Option<T>, bool) {
    let path = rsm_sys::replace::beside(file);
    let value = match profile::read_file(&path, Some(entropy)) {
        Stored::Value(data) => decode(&data),
        Stored::Missing => return (None, false),
        Stored::Unread => return (None, true),
        Stored::Damaged => None,
    };
    let blocked = value.is_none() && !set_aside(&path);
    (value, blocked)
}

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
