//! Archivos del perfil que se reescriben enteros. Si el bueno no se deja sustituir (otro programa
//! lo tiene abierto sin permitirlo), lo nuevo no se pierde ni vuelve lo borrado: queda al lado, en
//! `<archivo>.nuevo`, que siempre esta entero (se renombra un temporal ya en disco) y es el que se
//! lee. Un `.nuevo` vacio dice que el archivo se borro y no se dejo quitar.

use crate::system::{rename_over, write_temp};
use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Lecturas de un archivo que otro tiene tomado, y la espera entre ellas: 100 ms como mucho.
const TRIES: u32 = 10;
const PAUSE: Duration = Duration::from_millis(10);

/// Donde queda lo nuevo de `path`.
fn aside(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".nuevo");
    PathBuf::from(name)
}

fn gone(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Deja `data` en `path`. `Ok` cuando esta entero en disco, en su sitio o al lado.
pub fn write(path: &Path, data: &[u8]) -> io::Result<()> {
    let temp = write_temp(path, data)?;
    let new = aside(path);
    if rename_over(&temp, path).is_ok() {
        // Lo que hubiera al lado ya no vale. Si no se deja quitar, es mas viejo y no se lee.
        let _ = gone(&new);
        return Ok(());
    }
    // Si el bueno ni siquiera se puede leer no se sabe que tenia: no se deja nada que le gane.
    let readable = match File::open(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    };
    let done = readable.and_then(|()| rename_over(&temp, &new));
    if done.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    done
}

/// El contenido, si no pasa de `max`; insiste un momento si otro lo tiene tomado.
fn contents(path: &Path, max: u64) -> Option<Vec<u8>> {
    for left in (0..TRIES).rev() {
        match std::fs::metadata(path).and_then(|m| if m.len() > max { Ok(None) } else { std::fs::read(path).map(Some) }) {
            Ok(data) => return data,
            Err(e) if e.kind() == ErrorKind::NotFound || left == 0 => return None,
            Err(_) => std::thread::sleep(PAUSE),
        }
    }
    None
}

/// El tamano de lo que hay al lado, si es lo vigente. Uno mas viejo que el archivo se quita.
fn newer(path: &Path) -> Option<u64> {
    let new = aside(path);
    let meta = std::fs::metadata(&new).ok()?;
    let stale = std::fs::metadata(path).is_ok_and(|old| matches!((old.modified(), meta.modified()), (Ok(o), Ok(n)) if o > n));
    if stale {
        let _ = gone(&new);
        return None;
    }
    Some(meta.len())
}

/// Lo vigente, segun lo entienda `parse`: lo de al lado si lo hay, es posterior y vale (y se pone en
/// su sitio si ya deja); si no, lo del archivo. No se lee nada de mas de `max` bytes.
pub fn read<T>(path: &Path, max: u64, parse: impl Fn(&[u8]) -> Option<T>) -> Option<T> {
    let new = aside(path);
    let pending = newer(path);
    if pending == Some(0) {
        // Borrado.
        if gone(path).is_ok() {
            let _ = gone(&new);
        }
        return None;
    }
    let mut damaged = false;
    if pending.is_some()
        && let Some(data) = contents(&new, max)
    {
        if let Some(value) = parse(&data) {
            let _ = rename_over(&new, path);
            return Some(value);
        }
        damaged = true;
    }
    let old = contents(path, max).and_then(|d| parse(&d));
    // Lo de al lado esta danado y el archivo vale: se quita. Si solo no se puede leer ahora, no.
    if damaged && old.is_some() {
        let _ = gone(&new);
    }
    old
}

/// Si hay algo guardado, en su sitio o al lado.
pub fn exists(path: &Path) -> bool {
    path.exists() || aside(path).exists()
}

/// Borra el archivo y lo que haya al lado. Si no se deja, queda un `.nuevo` vacio; `Err`: ni eso.
pub fn remove(path: &Path) -> io::Result<()> {
    let new = aside(path);
    let (file, beside) = (gone(path), gone(&new));
    if file.is_ok() && beside.is_ok() {
        return Ok(());
    }
    let temp = write_temp(path, &[])?;
    let done = rename_over(&temp, &new);
    if done.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    /// Abre `path` compartiendo solo `share` (1 leer, 2 escribir, 4 borrar).
    fn hold(path: &Path, share: u32) -> File {
        std::fs::OpenOptions::new().read(true).share_mode(share).open(path).unwrap()
    }

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rsm-sys-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn text(path: &Path) -> Option<String> {
        read(path, 100, |d| String::from_utf8(d.to_vec()).ok().filter(|s| s.starts_with('v')))
    }

    #[test]
    fn lo_nuevo_gana_aunque_el_bueno_este_tomado() {
        let d = folder("aparte");
        let f = d.join("datos");
        write(&f, b"v1").unwrap();
        let held = hold(&f, 1 | 2);
        write(&f, b"v2").unwrap();
        assert!(aside(&f).exists());
        assert_eq!(text(&f).as_deref(), Some("v2"), "con el archivo aun tomado");
        drop(held);
        assert_eq!(text(&f).as_deref(), Some("v2"));
        assert!(!aside(&f).exists() && std::fs::read(&f).unwrap() == b"v2", "se pone en su sitio");
        // Un guardado bueno quita lo de al lado.
        let held = hold(&f, 1 | 2);
        write(&f, b"v3").unwrap();
        drop(held);
        write(&f, b"v4").unwrap();
        assert!(!aside(&f).exists());
        assert_eq!(text(&f).as_deref(), Some("v4"));
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1, "sin temporales sueltos");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn lo_de_al_lado_danado_o_viejo_no_se_lee() {
        let d = folder("danado");
        let f = d.join("datos");
        write(&f, b"v1").unwrap();
        std::fs::write(aside(&f), b"basura").unwrap();
        assert_eq!(text(&f).as_deref(), Some("v1"));
        assert!(!aside(&f).exists(), "se descarta");
        // Uno que solo esta tomado (se deja borrar, no leer) no esta danado.
        std::fs::write(aside(&f), b"v2").unwrap();
        let held = hold(&aside(&f), 4);
        assert_eq!(text(&f).as_deref(), Some("v1"));
        drop(held);
        assert_eq!(text(&f).as_deref(), Some("v2"), "se ha tirado lo nuevo");
        // Uno anterior al archivo (no se pudo quitar en su dia).
        std::fs::write(aside(&f), b"v0").unwrap();
        let old = std::fs::metadata(&f).unwrap().modified().unwrap() - Duration::from_secs(60);
        File::options().write(true).open(aside(&f)).unwrap().set_modified(old).unwrap();
        assert_eq!(text(&f).as_deref(), Some("v2"));
        assert!(!aside(&f).exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn lo_borrado_no_vuelve_y_sin_poder_leer_no_se_pisa() {
        let d = folder("borrado");
        let f = d.join("datos");
        write(&f, b"v1").unwrap();
        let held = hold(&f, 1 | 2);
        remove(&f).unwrap();
        assert!(f.exists() && exists(&f));
        assert_eq!(text(&f), None, "vuelve con el archivo tomado");
        drop(held);
        assert_eq!(text(&f), None);
        assert!(!f.exists() && !aside(&f).exists() && !exists(&f));
        // Sin poder ni leerlo, no se deja al lado nada que le gane.
        write(&f, b"v2").unwrap();
        let held = hold(&f, 0);
        assert!(write(&f, b"v3").is_err());
        assert!(!aside(&f).exists());
        drop(held);
        assert_eq!(text(&f).as_deref(), Some("v2"));
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1, "sin temporales sueltos");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
