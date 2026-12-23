//! Borrados que el sistema no deja hacer (otro programa tiene abierto el archivo). Lo que se pidio
//! borrar no vuelve: la carpeta guarda, sellada, la lista de los archivos pendientes (solo sus
//! nombres), el borrado se reintenta, y al abrirla se borran antes de leer nada. Lo que siga en la
//! lista no se lee. La usan los almacenes del perfil, cada uno en su carpeta.
//!
//! Formato de la lista: firma, `u32` de CRC-32 y contenido (cifrado si el perfil cifra).

use crate::disk::Cipher;
use crate::tlv::Item;
use std::collections::BTreeSet;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// La lista y su temporal: ningun almacen usa estos nombres.
const LIST: &str = "pendientes";
const TEMP: &str = "pendientes.nuevo";
const MAGIC: &[u8; 8] = b"RSMDEL\x01\x00";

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
}

/// Un nombre de los que escriben los almacenes, que no puede salir de su carpeta.
fn inside(name: &str) -> bool {
    name.split('/').all(|p| !matches!(p, "" | "." | "..") && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b)))
}

impl Erase {
    /// Borra lo que quedo anotado: antes de leer nada de `root`.
    pub fn open(root: &Path, cipher: Option<Arc<dyn Cipher>>) -> Erase {
        let mut e = Erase { root: root.to_path_buf(), cipher, pending: BTreeSet::new(), stale: false, unread: Some(BTreeSet::new()) };
        e.retry();
        e
    }

    /// Borra el archivo, o la carpeta con lo que tenga.
    pub fn remove(&mut self, name: &str) {
        self.delete(name);
        self.save();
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
            Some(fresh) => !fresh.contains(name),
            None => self.lists(name),
        }
    }

    /// Si `name`, o una carpeta suya, esta anotado.
    pub fn lists(&self, name: &str) -> bool {
        self.pending.contains(name) || name.match_indices('/').any(|(i, _)| self.pending.contains(&name[..i]))
    }

    /// Queda algo que reintentar.
    pub fn pending(&self) -> bool {
        !self.pending.is_empty() || self.stale || self.unread.is_some()
    }

    pub fn retry(&mut self) {
        if let Some(fresh) = &self.unread {
            let Some(listed) = self.read() else { return };
            let listed: Vec<String> = listed.into_iter().filter(|n| !fresh.contains(n)).collect();
            self.pending.extend(listed);
            self.unread = None;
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

    /// Lo anotado; `None` si la lista no se puede leer ahora. Una danada no dice nada y se quita.
    fn read(&self) -> Option<Vec<String>> {
        let path = self.root.join(LIST);
        let data = match std::fs::read(&path) {
            Ok(data) => data,
            Err(e) => return (e.kind() == ErrorKind::NotFound).then(Vec::new),
        };
        let whole = data.strip_prefix(MAGIC).and_then(|d| d.split_at_checked(4)).filter(|(crc, body)| *crc == rsm_codec::crc32(body).to_le_bytes());
        let Some((_, body)) = whole else {
            let _ = std::fs::remove_file(&path);
            return Some(Vec::new());
        };
        let plain = match &self.cipher {
            Some(c) => c.open(body)?,
            None => body.to_vec(),
        };
        let items = Item::decode(&plain).and_then(Item::into_list).unwrap_or_default();
        Some(items.iter().filter_map(Item::as_str).filter_map(|s| String::from_utf16(s).ok()).filter(|n| inside(n)).collect())
    }

    fn save(&mut self) {
        // Sin haber leido la lista no se puede pisar.
        if !self.stale || self.unread.is_some() {
            return;
        }
        let path = self.root.join(LIST);
        let done = if self.pending.is_empty() {
            std::fs::remove_file(&path).map_or_else(|e| e.kind() == ErrorKind::NotFound, |()| true)
        } else {
            self.write(&path).is_some()
        };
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
        drop(exclusive);
        e.retry();
        assert!(e.hides("uno.sw") && !e.hides("otro.sw") && !e.hides("nuevo.sw"));
        drop(held);
        e.retry();
        assert!(!e.pending() && !d.join("uno.sw").exists() && !d.join(LIST).exists());
        assert!(d.join("otro.sw").exists() && d.join("nuevo.sw").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
