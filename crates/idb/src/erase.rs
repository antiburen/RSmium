//! Borrados que el sistema no deja hacer (otro programa tiene abierto el archivo). Lo que se pidio
//! borrar no vuelve: la carpeta guarda, sellada, la lista de los archivos pendientes (solo sus
//! nombres), el borrado se reintenta, y al abrirla se borran antes de leer nada. Lo que siga en la
//! lista no se lee. La usan los almacenes del perfil, cada uno en su carpeta. Los reintentos se
//! espacian (de un segundo a un minuto) para no despertar el disco, y al cerrar se hace uno mas.
//!
//! Sin poder leer la lista no se sabe que esta borrado y no se lee nada. Si esta entera pero el
//! sistema no la descifra, lo escrito despues que ella si se lee: no puede estar anotado.
//!
//! Formato de la lista: firma, `u32` de CRC-32 y contenido (cifrado si el perfil cifra).

use crate::disk::Cipher;
use crate::tlv::Item;
use std::collections::BTreeSet;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// La lista y su temporal: ningun almacen usa estos nombres.
const LIST: &str = "pendientes";
const TEMP: &str = "pendientes.temporal";
/// Lo que se pide borrar mientras la lista no se puede leer, para no pisarla.
const MORE: &str = "pendientes.mas";
const MAGIC: &[u8; 8] = b"RSMDEL\x01\x00";
/// Primera y mas larga espera entre reintentos.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(60);
/// Lecturas de la lista al abrir, y lo que se espera entre ellas: 100 ms como mucho.
const OPEN_TRIES: u32 = 10;
const OPEN_PAUSE: Duration = Duration::from_millis(10);

/// La espera que sigue a `last`.
fn next_wait(last: Duration) -> Duration {
    (last * 2).clamp(FIRST_WAIT, LONGEST_WAIT)
}

/// Los archivos de una carpeta que faltan por borrar. Los nombres son rutas dentro de ella,
/// separadas por `/`.
pub struct Erase {
    root: PathBuf,
    cipher: Option<Arc<dyn Cipher>>,
    pending: BTreeSet<String>,
    /// La lista en disco no dice lo mismo que `pending`.
    stale: bool,
    /// La lista esta pero no se puede leer ahora: no se sabe que esta borrado, y no se lee nada
    /// de lo que habia. Dentro, lo escrito desde entonces.
    unread: Option<BTreeSet<String>>,
    /// De cuando es la lista que no se descifra.
    sealed_at: Option<SystemTime>,
    /// Cuando toca el siguiente reintento (`None`: ya) y la ultima espera.
    due: Option<Instant>,
    wait: Duration,
}

/// Por que no se ha leido una lista.
enum Unreadable {
    /// Ahora no se deja leer.
    Busy,
    /// Entera, de esta fecha, y sin descifrar.
    Sealed(Option<SystemTime>),
}

/// Un nombre de los que escriben los almacenes, que no puede salir de su carpeta.
fn inside(name: &str) -> bool {
    name.split('/').all(|p| !matches!(p, "" | "." | "..") && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b)))
}

impl Erase {
    /// Borra lo que quedo anotado: antes de leer nada de `root`.
    pub fn open(root: &Path, cipher: Option<Arc<dyn Cipher>>) -> Erase {
        let mut e = Erase {
            root: root.to_path_buf(),
            cipher,
            pending: BTreeSet::new(),
            stale: false,
            unread: Some(BTreeSet::new()),
            sealed_at: None,
            due: None,
            wait: Duration::ZERO,
        };
        e.pending.extend(e.read(MORE).unwrap_or_default());
        // Quien la tenga tomada un momento no deja el almacen sin leer.
        for _ in 1..OPEN_TRIES {
            if !matches!(e.read(LIST), Err(Unreadable::Busy)) {
                break;
            }
            std::thread::sleep(OPEN_PAUSE);
        }
        e.attempt();
        e
    }

    /// Borra el archivo, o la carpeta con lo que tenga.
    pub fn remove(&mut self, name: &str) {
        self.delete(name);
        self.save();
    }

    /// Como [`Self::remove`], de muchos: la lista se escribe una vez.
    pub fn remove_all<'a>(&mut self, names: impl IntoIterator<Item = &'a str>) {
        for name in names {
            self.delete(name);
        }
        self.save();
    }

    /// La lista esta y no se ha podido leer: [`Self::hides`] esconde lo que habia.
    pub fn unread(&self) -> bool {
        self.unread.is_some()
    }

    /// La lista la tiene otro y puede que luego se lea; no es que no se descifre.
    pub fn busy(&self) -> bool {
        self.unread.is_some() && self.sealed_at.is_none()
    }

    /// Lo que habia en `name` se ha sustituido entero: ya no hay nada viejo que borrar ahi.
    pub fn written(&mut self, name: &str) {
        self.stale |= self.pending.remove(name);
        if let Some(fresh) = &mut self.unread {
            fresh.insert(name.to_string());
        }
        self.save();
    }

    /// Si lo que hay en `name` no se debe leer.
    pub fn hides(&self, name: &str) -> bool {
        match &self.unread {
            Some(fresh) => !fresh.contains(name) && !self.newer_than_list(name),
            None => self.lists(name),
        }
    }

    /// El archivo se escribio despues que la lista que no se descifra. De una carpeta no se sabe:
    /// borrar lo de dentro tambien le cambia la fecha.
    fn newer_than_list(&self, name: &str) -> bool {
        self.sealed_at
            .is_some_and(|list| std::fs::metadata(self.root.join(name)).is_ok_and(|m| m.is_file() && m.modified().is_ok_and(|written| written > list)))
    }

    /// Si `name`, o una carpeta suya, esta anotado.
    pub fn lists(&self, name: &str) -> bool {
        self.pending.contains(name) || name.match_indices('/').any(|(i, _)| self.pending.contains(&name[..i]))
    }

    /// Queda algo que reintentar.
    pub fn pending(&self) -> bool {
        !self.pending.is_empty() || self.stale || self.unread.is_some()
    }

    /// Reintenta lo que falta, si ya toca.
    pub fn retry(&mut self) {
        let now = Instant::now();
        if !self.pending() || self.due.is_some_and(|due| now < due) {
            return;
        }
        self.attempt();
        self.wait = next_wait(self.wait);
        self.due = Some(now + self.wait);
    }

    /// Reintenta sin esperar: al cerrar.
    pub fn retry_now(&mut self) {
        if self.pending() {
            self.attempt();
        }
    }

    fn attempt(&mut self) {
        if let Some(fresh) = &self.unread {
            let listed = match self.read(LIST) {
                Ok(listed) => listed,
                Err(why) => {
                    self.sealed_at = match why {
                        Unreadable::Sealed(date) => date,
                        Unreadable::Busy => None,
                    };
                    return;
                }
            };
            let listed: Vec<String> = listed.into_iter().filter(|n| !fresh.contains(n)).collect();
            self.pending.extend(listed);
            self.unread = None;
            self.sealed_at = None;
            // Lo anotado aparte pasa a la lista.
            self.stale = !self.pending.is_empty() || self.root.join(MORE).exists();
        }
        for name in self.pending.clone() {
            self.delete(&name);
            // La carpeta, si se ha quedado vacia.
            if let Some((dir, _)) = name.rsplit_once('/') {
                let _ = std::fs::remove_dir(self.root.join(dir));
            }
        }
        self.save();
    }

    fn delete(&mut self, name: &str) {
        // Un nombre que no es de la carpeta (o vacio, que seria la carpeta entera) no se toca.
        if !inside(name) {
            return;
        }
        let path = self.root.join(name);
        let gone = |e: std::io::Error| e.kind() == ErrorKind::NotFound;
        let done = match std::fs::symlink_metadata(&path) {
            // Las carpetas de un almacen solo tienen archivos: no se baja de la primera.
            Ok(m) if m.is_dir() && !name.contains('/') => match std::fs::read_dir(&path) {
                Ok(entries) => {
                    for e in entries.flatten() {
                        if let Some(child) = e.file_name().to_str() {
                            self.delete(&format!("{name}/{child}"));
                        }
                    }
                    let _ = std::fs::remove_dir(&path);
                    true
                }
                Err(e) => gone(e),
            },
            Ok(_) => std::fs::remove_file(&path).map_or_else(gone, |()| true),
            Err(e) => gone(e),
        };
        self.stale |= if done { self.pending.remove(name) } else { self.pending.insert(name.to_string()) };
    }

    /// Lo anotado en `list`. Una danada no dice nada y se quita.
    fn read(&self, list: &str) -> Result<Vec<String>, Unreadable> {
        let path = self.root.join(list);
        let data = match std::fs::read(&path) {
            Ok(data) => data,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(Unreadable::Busy),
        };
        let whole = data.strip_prefix(MAGIC).and_then(|d| d.split_at_checked(4)).filter(|(crc, body)| *crc == rsm_codec::crc32(body).to_le_bytes());
        let Some((_, body)) = whole else {
            let _ = std::fs::remove_file(&path);
            return Ok(Vec::new());
        };
        let plain = match &self.cipher {
            Some(c) => c.open(body).ok_or_else(|| Unreadable::Sealed(std::fs::metadata(&path).and_then(|m| m.modified()).ok()))?,
            None => body.to_vec(),
        };
        let items = Item::decode(&plain).and_then(Item::into_list).unwrap_or_default();
        Ok(items.iter().filter_map(Item::as_str).filter_map(|s| String::from_utf16(s).ok()).filter(|n| inside(n)).collect())
    }

    fn save(&mut self) {
        if !self.stale {
            return;
        }
        // Sin haber leido la lista no se puede pisar: se anota aparte.
        let path = self.root.join(if self.unread.is_some() { MORE } else { LIST });
        let gone = |p: &Path| std::fs::remove_file(p).map_or_else(|e| e.kind() == ErrorKind::NotFound, |()| true);
        let mut done = if self.pending.is_empty() { gone(&path) } else { self.write(&path).is_some() };
        if done && self.unread.is_none() {
            done = gone(&self.root.join(MORE));
        }
        self.stale = !done;
    }

    fn write(&self, path: &Path) -> Option<()> {
        let plain = Item::List(self.pending.iter().map(|n| Item::str(n)).collect()).to_bytes();
        let body = match &self.cipher {
            Some(c) => c.seal(&plain)?,
            None => plain,
        };
        let temp = self.root.join(TEMP);
        let mut f = std::fs::File::create(&temp).ok()?;
        f.write_all(MAGIC).ok()?;
        f.write_all(&rsm_codec::crc32(&body).to_le_bytes()).ok()?;
        f.write_all(&body).ok()?;
        f.sync_all().ok()?;
        drop(f);
        std::fs::rename(&temp, path).ok()
    }
}

impl Drop for Erase {
    fn drop(&mut self) {
        self.retry_now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Solo nombres de lo que hay dentro de la carpeta: nada que salga de ella ni que la nombre
    /// entera.
    #[test]
    fn solo_vale_lo_de_dentro() {
        for name in ["a.idb", "0f3c-1.sw", "0123abcd/index", "0123abcd/b12"] {
            assert!(inside(name), "{name}");
        }
        for name in ["", ".", "..", "/", "a/", "/a", "a//b", "../a", "a/../b", "a\\b", "c:a", "a b"] {
            assert!(!inside(name), "{name:?}");
        }
    }

    #[test]
    fn los_reintentos_se_espacian_hasta_un_minuto() {
        let mut wait = Duration::ZERO;
        let waits: Vec<u64> = std::iter::from_fn(|| {
            wait = next_wait(wait);
            Some(wait.as_secs())
        })
        .take(9)
        .collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
    }

    /// Con la lista entera y sin descifrar se lee lo escrito despues que ella, y nada de antes.
    #[test]
    fn con_la_lista_sin_descifrar_se_lee_lo_posterior() {
        struct Never;
        impl Cipher for Never {
            fn seal(&self, plain: &[u8]) -> Option<Vec<u8>> {
                Some(plain.to_vec())
            }
            fn open(&self, _: &[u8]) -> Option<Vec<u8>> {
                None
            }
        }
        let d = std::env::temp_dir().join(format!("rsm-erase-cifrada-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("carpeta")).unwrap();
        let at = |name: &str, secs: u64| {
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(d.join(name))
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
                .unwrap();
        };
        let mut list = MAGIC.to_vec();
        list.extend_from_slice(&rsm_codec::crc32(b"x").to_le_bytes());
        list.push(b'x');
        std::fs::write(d.join(LIST), list).unwrap();
        at(LIST, 2000);
        at("antes.sw", 1000);
        at("igual.sw", 2000);
        at("despues.sw", 3000);
        let mut e = Erase::open(&d, Some(Arc::new(Never)));
        assert!(e.unread() && e.hides("antes.sw") && e.hides("igual.sw") && !e.hides("despues.sw"));
        assert!(e.hides("carpeta"), "de una carpeta no se sabe");
        e.retry_now();
        assert!(!e.hides("despues.sw") && d.join(LIST).exists() && d.join("antes.sw").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Con la lista tomada sin compartir ni la lectura no se sabe que esta borrado: no se lee nada
    /// de lo que habia, y al poder leerla se cumple.
    #[cfg(windows)]
    #[test]
    fn sin_poder_leer_la_lista_no_se_lee_nada() {
        use std::os::windows::fs::OpenOptionsExt;
        // Comparte solo `share`: 1 leer, 2 escribir, 4 borrar.
        let hold = |path: &Path, share: u32| std::fs::OpenOptions::new().read(true).share_mode(share).open(path).unwrap();
        let d = std::env::temp_dir().join(format!("rsm-erase-lista-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("uno.sw"), b"1").unwrap();
        std::fs::write(d.join("otro.sw"), b"2").unwrap();
        let held = hold(&d.join("uno.sw"), 1 | 2);
        Erase::open(&d, None).remove("uno.sw");
        let exclusive = hold(&d.join(LIST), 0);
        let mut e = Erase::open(&d, None);
        assert!(e.hides("uno.sw") && e.hides("otro.sw") && e.pending());
        // Lo que se escriba desde entonces si se lee, y la lista no se pisa.
        std::fs::write(d.join("nuevo.sw"), b"3").unwrap();
        e.written("nuevo.sw");
        assert!(!e.hides("nuevo.sw"));
        // Lo que se pida borrar entonces se anota aparte y tampoco vuelve.
        std::fs::write(d.join("tres.sw"), b"3").unwrap();
        let held_too = hold(&d.join("tres.sw"), 1 | 2);
        e.remove("tres.sw");
        assert!(d.join(MORE).exists() && d.join("tres.sw").exists());
        drop(e);
        let mut e = Erase::open(&d, None);
        assert!(e.unread() && e.hides("tres.sw"));
        drop(exclusive);
        e.retry_now();
        assert!(e.hides("uno.sw") && e.hides("tres.sw") && !e.hides("otro.sw") && !d.join(MORE).exists());
        drop(held);
        drop(held_too);
        e.retry_now();
        assert!(!e.pending() && !d.join("uno.sw").exists() && !d.join("tres.sw").exists() && !d.join(LIST).exists());
        assert!(d.join("otro.sw").exists() && d.join("nuevo.sw").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
