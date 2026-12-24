//! Archivos del perfil que se reescriben enteros. Si el bueno no se deja sustituir (otro programa
//! lo tiene abierto sin permitirlo), lo nuevo no se pierde ni vuelve lo borrado: queda al lado, en
//! `<archivo>.nuevo`, que siempre esta entero (se renombra un temporal ya en disco) y es el que se
//! lee. Un `.nuevo` vacio dice que el archivo se borro y no se dejo quitar.
//!
//! Lo que hay y no se puede leer ahora ([`Stored::Unread`]) no es lo mismo que no tener nada: quien
//! lo lee no debe escribir encima. Lo que se lee y no se entiende se aparta en
//! `<archivo>.apartado` ([`set_aside`]) en vez de perderse.
//!
//! Lo nuevo de un archivo que no se puede leer se guarda en otro ([`beside`]), que se carga al
//! arrancar y se junta con el de antes cuando este vuelve a leerse. Sin eso, en un perfil copiado
//! a otro equipo (no se descifrara nunca) lo del primer dia se olvidaria en cada cierre.
//!
//! [`load`] espera un momento a quien tenga el archivo tomado; [`load_now`] no, para los
//! reintentos que se hacen en el hilo de la interfaz. Con [`share_wait`], las esperas de varias
//! lecturas seguidas (las del arranque) tienen un plazo comun.

use crate::system::{rename_over, write_temp};
use std::cell::Cell;
use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Lecturas de un archivo que otro tiene tomado, y la espera entre ellas: 100 ms como mucho.
const TRIES: u32 = 10;
const PAUSE: Duration = Duration::from_millis(10);

/// Arranques sin poder descifrar los mismos bytes, y tiempo desde el primero, para darlos por
/// perdidos.
const STARTS: u32 = 3;
const LOST_AFTER: u64 = 24 * 60 * 60;

thread_local! {
    /// Hasta cuando esperan las lecturas de este hilo (ver [`share_wait`]).
    static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Mientras vive, las lecturas de este hilo no esperan entre todas mas del plazo pedido.
pub struct SharedWait(Option<Instant>);

/// Reparte `total` entre las esperas de las lecturas que se hagan en este hilo mientras viva lo
/// que devuelve: con muchos archivos tomados no se suman las de cada uno.
pub fn share_wait(total: Duration) -> SharedWait {
    SharedWait(DEADLINE.replace(Some(Instant::now() + total)))
}

impl Drop for SharedWait {
    fn drop(&mut self) {
        DEADLINE.set(self.0);
    }
}

/// Por que no vale lo leido de un archivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bad {
    /// No ahora: el sistema no lo descifra.
    Unread,
    /// No es lo que deberia.
    Damaged,
}

/// Lo que hay guardado.
#[derive(Debug, PartialEq, Eq)]
pub enum Stored<T> {
    Missing,
    Value(T),
    /// Hay algo y no se ha podido leer o descifrar: no se escribe encima.
    Unread,
    /// Se ha leido y no es lo que deberia: se aparta ([`set_aside`]).
    Damaged,
}

impl<T> Stored<T> {
    pub fn value(self) -> Option<T> {
        match self {
            Stored::Value(v) => Some(v),
            _ => None,
        }
    }
}

fn with(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Donde se guarda lo nuevo de `path` mientras lo que hay no se puede leer. Es un archivo como
/// cualquier otro (se escribe con [`write`] y se lee con [`load`]); borrar o purgar `path` se lo
/// lleva, apartar `path` no.
pub fn beside(path: &Path) -> PathBuf {
    with(path, ".entretanto")
}

/// Donde queda lo nuevo de `path`.
fn aside(path: &Path) -> PathBuf {
    with(path, ".nuevo")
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

enum Contents {
    Missing,
    Unread,
    TooBig,
    Data(Vec<u8>),
}

/// Si quedando `left` intentos se vuelve a esperar: no, con el plazo comun gastado.
fn again(left: u32) -> bool {
    left > 0 && DEADLINE.get().is_none_or(|d| Instant::now() < d)
}

/// El contenido, si no pasa de `max`; lo intenta `tries` veces si otro lo tiene tomado, mientras
/// quede plazo comun.
fn contents(path: &Path, max: u64, tries: u32) -> Contents {
    for left in (0..tries).rev() {
        match std::fs::metadata(path).and_then(|m| if m.len() > max { Ok(None) } else { std::fs::read(path).map(Some) }) {
            Ok(data) => return data.map_or(Contents::TooBig, Contents::Data),
            Err(e) if e.kind() == ErrorKind::NotFound => return Contents::Missing,
            Err(_) if !again(left) => break,
            Err(_) => std::thread::sleep(PAUSE),
        }
    }
    Contents::Unread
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

/// Cuenta un arranque mas sin poder descifrar `data` (lo de `path`) en `<archivo>.fallos`; `true`
/// si ya van [`STARTS`] y han pasado [`LOST_AFTER`] segundos desde el primero: no se va a poder
/// nunca. Un reloj atrasado respecto al primero vuelve a empezar la cuenta del tiempo.
fn failed_again(path: &Path, data: &[u8], now: u64, start: u64) -> bool {
    let mark = data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    let file = with(path, ".fallos");
    let before = std::fs::read_to_string(&file).unwrap_or_default();
    let fields: Vec<u64> = before.split_whitespace().filter_map(|f| f.parse().ok()).collect();
    let (starts, first, last) = match fields[..] {
        [m, starts, first, last] if m == mark => (starts, first, last),
        _ => (0, now, start.wrapping_add(1)),
    };
    let starts = starts + u64::from(last != start);
    let first = first.min(now);
    let _ = std::fs::write(&file, format!("{mark} {starts} {first} {start}"));
    starts >= u64::from(STARTS) && now - first >= LOST_AFTER
}

/// Apunta que lo de `path` (`data`, o su principio) no se ha podido descifrar; `true` si ya se da
/// por perdido (ver [`failed_again`]). Para quien lee sus archivos sin [`load`].
pub fn lost(path: &Path, data: &[u8]) -> bool {
    static START: OnceLock<u64> = OnceLock::new();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let start = *START.get_or_init(|| now.as_nanos() as u64);
    failed_again(path, data, now.as_secs(), start)
}

/// Lo de `path` se ha descifrado, o se borra: se olvida la cuenta de [`lost`].
pub fn found(path: &Path) {
    let _ = gone(&with(path, ".fallos"));
}

/// Lo que dice `parse` de lo de `path`, llevando la cuenta de lo que no se descifra.
fn understood<T>(path: &Path, data: &[u8], parse: &impl Fn(&[u8]) -> Result<T, Bad>) -> Result<T, Bad> {
    let value = parse(data);
    match value {
        Err(Bad::Unread) if lost(path, data) => Err(Bad::Damaged),
        Err(Bad::Unread) => value,
        _ => {
            found(path);
            value
        }
    }
}

/// Lo vigente, segun lo entienda `parse`: lo de al lado si lo hay, es posterior y vale (y se pone en
/// su sitio si ya deja); si no, lo del archivo. Si lo de al lado esta y no se puede leer no se da
/// por bueno lo de antes. No se lee nada de mas de `max` bytes.
pub fn load<T>(path: &Path, max: u64, parse: impl Fn(&[u8]) -> Result<T, Bad>) -> Stored<T> {
    load_trying(path, max, TRIES, parse)
}

/// Como [`load`], con una sola lectura: tomado es [`Stored::Unread`] en el acto.
pub fn load_now<T>(path: &Path, max: u64, parse: impl Fn(&[u8]) -> Result<T, Bad>) -> Stored<T> {
    load_trying(path, max, 1, parse)
}

fn load_trying<T>(path: &Path, max: u64, tries: u32, parse: impl Fn(&[u8]) -> Result<T, Bad>) -> Stored<T> {
    let new = aside(path);
    let pending = newer(path);
    if pending == Some(0) {
        // Borrado.
        if gone(path).is_ok() {
            let _ = gone(&new);
        }
        return Stored::Missing;
    }
    let mut damaged = false;
    if pending.is_some() {
        match contents(&new, max, tries) {
            Contents::Data(data) => match understood(path, &data, &parse) {
                Ok(value) => {
                    let _ = rename_over(&new, path);
                    return Stored::Value(value);
                }
                Err(Bad::Unread) => return Stored::Unread,
                Err(Bad::Damaged) => damaged = true,
            },
            Contents::Unread => return Stored::Unread,
            Contents::TooBig => damaged = true,
            Contents::Missing => {}
        }
    }
    let old = match contents(path, max, tries) {
        Contents::Data(data) => match understood(path, &data, &parse) {
            Ok(value) => Stored::Value(value),
            Err(Bad::Unread) => Stored::Unread,
            Err(Bad::Damaged) => Stored::Damaged,
        },
        Contents::Missing if damaged => Stored::Damaged,
        Contents::Missing => Stored::Missing,
        Contents::TooBig => Stored::Damaged,
        Contents::Unread => Stored::Unread,
    };
    // Lo de al lado esta danado y el archivo vale: se quita.
    if damaged && matches!(old, Stored::Value(_)) {
        let _ = gone(&new);
    }
    old
}

/// Lo apartado: el primero que se aparto y el ultimo.
const KEPT: [&str; 2] = [".apartado", ".apartado-ultimo"];

/// Aparta lo que no se entiende, y `path` queda sin nada: el primero en `<archivo>.apartado` y los
/// siguientes, cada uno sobre el anterior, en `<archivo>.apartado-ultimo`.
pub fn set_aside(path: &Path) -> io::Result<()> {
    let [first, last] = KEPT.map(|k| with(path, k));
    let from = if path.exists() { path.to_path_buf() } else { aside(path) };
    rename_over(&from, if first.exists() { &last } else { &first })?;
    let _ = gone(&with(path, ".fallos"));
    remove_one(path)
}

/// Borra lo que queda de `path` fuera de el: lo apartado, la cuenta de fallos y los temporales que
/// un corte dejo, tambien los de [`beside`]. Para quien borra datos; `false` si algo no se deja.
pub fn purge(path: &Path) -> bool {
    let side = purge_one(&beside(path));
    purge_one(path) && side
}

fn purge_one(path: &Path) -> bool {
    let mut clean = gone(&with(path, ".fallos")).is_ok();
    for kept in KEPT {
        clean &= gone(&with(path, kept)).is_ok();
    }
    let Some((dir, name)) = path.parent().zip(path.file_name().and_then(|n| n.to_str())) else { return clean };
    let prefix = format!(".{name}.");
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_name().to_str().is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".tmp")) {
            clean &= gone(&e.path()).is_ok();
        }
    }
    clean
}

/// Si hay algo guardado, en su sitio o al lado.
pub fn exists(path: &Path) -> bool {
    let side = beside(path);
    [path, &side].iter().any(|p| p.exists() || aside(p).exists())
}

/// Borra el archivo y lo que haya al lado, tambien [`beside`]. Si no se deja, queda un `.nuevo`
/// vacio; `Err`: ni eso.
pub fn remove(path: &Path) -> io::Result<()> {
    let (file, side) = (remove_one(path), remove_one(&beside(path)));
    file.and(side)
}

fn remove_one(path: &Path) -> io::Result<()> {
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

    /// Vale lo que empieza por `v`; lo que empieza por `?` no se descifra.
    fn text(path: &Path) -> Option<String> {
        stored(path).value()
    }

    fn stored(path: &Path) -> Stored<String> {
        load(path, 100, |d| match d.first() {
            Some(b'v') => String::from_utf8(d.to_vec()).map_err(|_| Bad::Damaged),
            Some(b'?') => Err(Bad::Unread),
            _ => Err(Bad::Damaged),
        })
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
        // Uno que solo esta tomado (se deja borrar, no leer) no esta danado, ni vale lo de antes.
        std::fs::write(aside(&f), b"v2").unwrap();
        let held = hold(&aside(&f), 4);
        assert_eq!(stored(&f), Stored::Unread);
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
    fn se_distingue_lo_que_falta_lo_tomado_y_lo_danado() {
        let d = folder("estados");
        let f = d.join("datos");
        assert_eq!(stored(&f), Stored::Missing);
        write(&f, b"v1").unwrap();
        assert_eq!(stored(&f), Stored::Value("v1".into()));
        let held = hold(&f, 0);
        assert_eq!(stored(&f), Stored::Unread);
        drop(held);
        write(&f, b"?cifrado").unwrap();
        assert_eq!(stored(&f), Stored::Unread);
        assert!(with(&f, ".fallos").exists());
        write(&f, b"basura").unwrap();
        assert_eq!(stored(&f), Stored::Damaged);
        assert!(!with(&f, ".fallos").exists(), "lo que se descifra olvida la cuenta");
        assert_eq!(load(&f, 3, |_| Ok(())), Stored::Damaged, "demasiado grande");
        // Se aparta; se guardan el primero y el ultimo.
        set_aside(&f).unwrap();
        assert!(stored(&f) == Stored::Missing && std::fs::read(with(&f, ".apartado")).unwrap() == b"basura");
        for later in [&b"otra basura"[..], b"la ultima"] {
            write(&f, later).unwrap();
            set_aside(&f).unwrap();
            assert!(stored(&f) == Stored::Missing && std::fs::read(with(&f, ".apartado-ultimo")).unwrap() == later);
        }
        assert_eq!(std::fs::read(with(&f, ".apartado")).unwrap(), b"basura");
        // Borrar datos se lo lleva, con los temporales sueltos.
        std::fs::write(d.join(".datos.0123.tmp"), b"v").unwrap();
        std::fs::write(d.join(".otros.0123.tmp"), b"v").unwrap();
        assert!(purge(&f));
        assert!(!with(&f, ".apartado").exists() && !with(&f, ".apartado-ultimo").exists());
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1, "solo el temporal de otro");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn lo_que_no_se_descifra_en_tres_arranques_de_un_dia_entero_se_da_por_perdido() {
        let d = folder("fallos");
        let f = d.join("datos");
        let (t, day) = (1_000_000, LOST_AFTER);
        // Muchos intentos en un arranque son uno.
        for _ in 0..5 {
            assert!(!failed_again(&f, b"x", t, 1));
        }
        assert!(!failed_again(&f, b"x", t, 2));
        assert!(!failed_again(&f, b"x", t + day - 1, 3), "tres arranques en menos de un dia");
        assert!(failed_again(&f, b"x", t + day, 4));
        // Con otros bytes se cuenta de nuevo, y hacen falta los tres arranques.
        assert!(!failed_again(&f, b"y", t, 5) && !failed_again(&f, b"y", t + 2 * day, 6));
        assert!(failed_again(&f, b"y", t + 2 * day, 7));
        // Con el reloj atrasado no ha pasado nada: el dia empieza desde esa hora.
        assert!(!failed_again(&f, b"z", t, 8) && !failed_again(&f, b"z", t - 3 * day, 9));
        assert!(!failed_again(&f, b"z", t - 3 * day + day - 1, 10));
        assert!(failed_again(&f, b"z", t - 2 * day, 11));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn las_esperas_de_varias_lecturas_comparten_un_plazo() {
        assert!(again(1) && !again(0));
        let long = share_wait(Duration::from_secs(3600));
        assert!(again(1) && !again(0));
        {
            // Gastado el plazo, no se vuelve a esperar por ningun archivo; la lectura se intenta.
            let _spent = share_wait(Duration::ZERO);
            assert!(!again(TRIES));
            let d = folder("plazo");
            let f = d.join("datos");
            write(&f, b"v1").unwrap();
            assert_eq!(stored(&f), Stored::Value("v1".into()));
            std::fs::remove_dir_all(&d).unwrap();
        }
        assert!(again(1), "vuelve el plazo de fuera");
        drop(long);
        assert_eq!(DEADLINE.get(), None);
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

    #[test]
    fn lo_guardado_mientras_tanto_se_borra_con_el_archivo_y_no_se_aparta_con_el() {
        let d = folder("entretanto");
        let f = d.join("datos");
        let side = beside(&f);
        write(&side, b"v-nuevo").unwrap();
        assert!(exists(&f) && !f.exists());
        write(&f, b"?viejo").unwrap();
        set_aside(&f).unwrap();
        assert_eq!(text(&side).as_deref(), Some("v-nuevo"), "apartar no se lo lleva");
        write(&f, b"v1").unwrap();
        remove(&f).unwrap();
        assert!(!f.exists() && !side.exists() && !exists(&f));
        // Purgar quita lo apartado de los dos, no lo vigente.
        write(&side, b"?otro").unwrap();
        set_aside(&side).unwrap();
        write(&side, b"v2").unwrap();
        assert!(purge(&f));
        assert!(!with(&side, ".apartado").exists() && !with(&f, ".apartado").exists() && side.exists());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
