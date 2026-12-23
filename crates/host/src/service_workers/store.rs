//! Registros de service workers en disco: un archivo por particion y origen, sellado como el resto
//! del perfil. Cada escritura es entera (temporal, a disco y renombrado encima), asi que el
//! archivo es el viejo o el nuevo; lo que no se pueda leer se borra y no impide nada: la web
//! vuelve a registrar su service worker.
//!
//! Formato: firma, un byte de cifrado y dos registros (`u32` de longitud, `u32` de CRC-32 y
//! contenido): de que particion y origen es, y sus registros (`rsm_sw`).

use rsm_idb::disk::Cipher;
use rsm_idb::erase::Erase;
use rsm_idb::tlv::Item;
use rsm_sw::Key;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAGIC: &[u8; 8] = b"RSMSW\x01\x00\x00";
/// Entropia de DPAPI de estos archivos.
const E_SW: &[u8] = b"rsmium-serviceworkers-v1";
/// Extension de los archivos, y de los que se estan escribiendo.
const EXT: &str = "sw";
const TEMP: &str = "tmp";
/// Cabecera mas larga que se lee (dos origenes).
const MAX_HEADER: usize = 64 << 10;
/// Archivo mas grande que se lee: por encima de la cuota de un sitio.
const MAX_FILE: u64 = 1 << 30;

/// El cifrado del perfil.
pub(super) struct Dpapi;

impl Cipher for Dpapi {
    fn seal(&self, plain: &[u8]) -> Option<Vec<u8>> {
        rsm_sys::crypto::protect(plain, E_SW).ok()
    }
    fn open(&self, sealed: &[u8]) -> Option<Vec<u8>> {
        rsm_sys::crypto::unprotect(sealed, E_SW).ok()
    }
}

struct Entry {
    path: PathBuf,
    size: u64,
    /// Ultima escritura, en segundos desde 1970.
    modified: i64,
}

pub(super) struct Store {
    dir: PathBuf,
    cipher: Option<Arc<dyn Cipher>>,
    files: HashMap<Key, Entry>,
    /// Los borrados que no se han podido hacer.
    erase: Erase,
    /// Los que no se leen porque no se sabe si estan borrados.
    hidden: Vec<PathBuf>,
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn mtime(meta: &std::fs::Metadata) -> i64 {
    meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64)
}

/// Un registro del principio de `data`, y lo que sigue.
fn record(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let len = u32::from_le_bytes(data.get(..4)?.try_into().ok()?) as usize;
    let crc = u32::from_le_bytes(data.get(4..8)?.try_into().ok()?);
    let body = data.get(8..)?.get(..len)?;
    (rsm_codec::crc32(body) == crc).then(|| (body, &data[8 + len..]))
}

impl Store {
    /// Lee de que es cada archivo de `dir`; la carpeta no se crea hasta que haya que guardar.
    pub fn open(dir: &Path, cipher: Option<Arc<dyn Cipher>>) -> Store {
        let erase = Erase::open(dir, cipher.clone());
        let mut s = Store { dir: dir.to_path_buf(), cipher, files: HashMap::new(), erase, hidden: Vec::new() };
        let Ok(rd) = std::fs::read_dir(dir) else { return s };
        for e in rd.flatten() {
            let path = e.path();
            let ext = path.extension().and_then(|x| x.to_str());
            if ext == Some(TEMP) {
                // Restos de una escritura interrumpida.
                let _ = std::fs::remove_file(&path);
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()).filter(|_| ext == Some(EXT)) else { continue };
            if s.erase.hides(name) {
                if s.erase.unread() {
                    s.hidden.push(path);
                }
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            match s.header(&path) {
                Some(key) => s.keep_newest(key, Entry { path, size: meta.len(), modified: mtime(&meta) }),
                None => {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        s
    }

    /// Una clave con dos archivos (se guardo mientras el primero no se podia leer): vale el ultimo
    /// que cambio y el otro se borra, para que no reaparezca al borrar el sitio.
    fn keep_newest(&mut self, key: Key, found: Entry) {
        let older = match self.files.get(&key) {
            Some(have) if have.modified > found.modified => Some(found),
            _ => self.files.insert(key, found),
        };
        if let Some(e) = older {
            self.delete(&e.path);
        }
    }

    fn delete(&mut self, path: &Path) {
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            self.erase.remove(name);
        }
    }

    /// Las claves escritas antes de `since`, tambien las que no se estan leyendo.
    pub fn older(&self, since: i64) -> HashSet<Key> {
        let hidden = self.hidden.iter().filter(|p| std::fs::metadata(p).is_ok_and(|m| mtime(&m) < since)).filter_map(|p| self.header(p));
        self.listing().filter(|x| x.2 < since).map(|x| x.0.clone()).chain(hidden).collect()
    }

    /// Borra, de los que no se leen, los que cumplen `pred`: saber de quien son no es usar lo que
    /// guardan. Del que no se sepa, clave vacia.
    pub fn clear_hidden(&mut self, pred: impl Fn(&Key) -> bool) {
        for path in std::mem::take(&mut self.hidden) {
            if pred(&self.header(&path).unwrap_or_default()) {
                self.delete(&path);
            } else {
                self.hidden.push(path);
            }
        }
    }

    fn unseal(&self, flag: u8, body: &[u8]) -> Option<Item> {
        let plain = match (flag, &self.cipher) {
            (1, Some(c)) => c.open(body)?,
            (0, None) => body.to_vec(),
            _ => return None,
        };
        Item::decode(&plain)
    }

    fn key_of(&self, flag: u8, body: &[u8]) -> Option<Key> {
        let it = self.unseal(flag, body)?;
        let l = it.list().filter(|l| l.len() == 2)?;
        let s = |i: usize| l[i].as_str().and_then(|s| String::from_utf16(s).ok());
        Some((s(0)?, s(1)?))
    }

    fn header(&self, path: &Path) -> Option<Key> {
        let mut f = File::open(path).ok()?;
        let mut head = [0u8; 9 + 8];
        f.read_exact(&mut head).ok()?;
        let len = u32::from_le_bytes(head[9..13].try_into().ok()?) as usize;
        if &head[..8] != MAGIC || len > MAX_HEADER {
            return None;
        }
        let mut data = head[9..].to_vec();
        data.resize(8 + len, 0);
        f.read_exact(&mut data[8..]).ok()?;
        self.key_of(head[8], record(&data)?.0)
    }

    /// Lo guardado de una clave; vacio si no hay nada o el archivo no vale (y se borra).
    pub fn load(&mut self, key: &Key) -> Vec<Item> {
        let Some(e) = self.files.get(key) else { return Vec::new() };
        let read = || {
            if std::fs::metadata(&e.path).ok()?.len() > MAX_FILE {
                return None;
            }
            let data = std::fs::read(&e.path).ok()?;
            let flag = *data.get(8).filter(|_| data.starts_with(MAGIC))?;
            let (head, rest) = record(&data[9..])?;
            let (body, _) = record(rest)?;
            (self.key_of(flag, head).as_ref() == Some(key)).then_some(())?;
            self.unseal(flag, body)?.list().map(<[Item]>::to_vec)
        };
        match read() {
            Some(items) => items,
            None => {
                self.remove(key);
                Vec::new()
            }
        }
    }

    /// Guarda los registros de una clave, o borra su archivo si no le queda ninguno.
    pub fn save(&mut self, key: &Key, items: &[Item]) {
        if items.is_empty() {
            return self.remove(key);
        }
        let header = Item::List(vec![Item::str(&key.0), Item::str(&key.1)]);
        let mut data = MAGIC.to_vec();
        data.push(u8::from(self.cipher.is_some()));
        for it in [header, Item::List(items.to_vec())] {
            let plain = it.to_bytes();
            let body = match &self.cipher {
                Some(c) => c.seal(&plain),
                None => Some(plain),
            };
            // Sin poder sellar no se escribe nada en claro.
            let Some(body) = body else { return };
            data.extend_from_slice(&(body.len() as u32).to_le_bytes());
            data.extend_from_slice(&rsm_codec::crc32(&body).to_le_bytes());
            data.extend_from_slice(&body);
        }
        let path = self.files.get(key).map_or_else(|| self.new_path(key), |e| e.path.clone());
        if write_atomic(&path, &data).is_ok() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                self.erase.written(name);
            }
            self.files.insert(key.clone(), Entry { path, size: data.len() as u64, modified: now() });
        }
    }

    pub fn remove(&mut self, key: &Key) {
        if let Some(e) = self.files.remove(key) {
            self.delete(&e.path);
        }
    }

    /// Queda algun borrado por hacer.
    pub fn erasing(&self) -> bool {
        self.erase.pending()
    }

    /// Reintenta los borrados que faltan.
    pub fn retry(&mut self) {
        self.erase.retry();
    }

    /// Las claves guardadas, con su tamano y su ultima escritura.
    pub fn listing(&self) -> impl Iterator<Item = (&Key, u64, i64)> {
        self.files.iter().map(|(k, e)| (k, e.size, e.modified))
    }

    fn new_path(&self, key: &Key) -> PathBuf {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in key.0.bytes().chain(*b"\n").chain(key.1.bytes()) {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
        let mut n = 0u32;
        loop {
            let name = format!("{h:016x}-{n}.{EXT}");
            let path = self.dir.join(&name);
            if !path.exists() && !self.erase.lists(&name) {
                return path;
            }
            n += 1;
        }
    }
}

fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension(TEMP);
    let written = File::create(&temp).and_then(|mut f| {
        f.write_all(data)?;
        f.sync_all()
    });
    let done = written.and_then(|()| std::fs::rename(&temp, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sella dando la vuelta a los bytes (nada de DPAPI en una prueba de formato).
    struct Flip;
    impl Cipher for Flip {
        fn seal(&self, plain: &[u8]) -> Option<Vec<u8>> {
            Some(plain.iter().map(|b| !b).collect())
        }
        fn open(&self, sealed: &[u8]) -> Option<Vec<u8>> {
            self.seal(sealed)
        }
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rsm-sw-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn key(origin: &str) -> Key {
        ("https://a.example".into(), origin.into())
    }

    fn files(d: &Path) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(d).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default();
        v.sort();
        v
    }

    #[test]
    fn se_guarda_sellado_y_entero() {
        let d = temp("entero");
        let cipher = || Some(Arc::new(Flip) as Arc<dyn Cipher>);
        let mut s = Store::open(&d, cipher());
        assert!(!d.exists(), "sin nada que guardar no hay carpeta");
        let items = vec![Item::str("secreto-del-script")];
        let (a, b) = (key("https://a.example"), key("https://b.example"));
        s.save(&a, &items);
        s.save(&b, &items);
        s.save(&a, &items);
        assert_eq!(files(&d).len(), 2);
        let raw = std::fs::read(&files(&d)[0]).unwrap();
        let plain = Item::str("secreto-del-script").to_bytes();
        assert!(!raw.windows(plain.len()).any(|w| w == plain), "en claro en el disco");
        let mut s = Store::open(&d, cipher());
        assert_eq!(s.listing().count(), 2);
        assert_eq!(s.load(&a), items);
        s.save(&a, &[]);
        assert_eq!(files(&d).len(), 1);
        assert!(s.load(&a).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn lo_danado_se_borra_y_lo_demas_sigue() {
        let d = temp("danado");
        let mut s = Store::open(&d, None);
        let (a, b, c) = (key("https://a.example"), key("https://b.example"), key("https://c.example"));
        for k in [&a, &b, &c] {
            s.save(k, &[Item::str("x")]);
        }
        let paths: HashMap<Key, PathBuf> = s.files.iter().map(|(k, e)| (k.clone(), e.path.clone())).collect();
        // Cabecera rota, datos cortados, un archivo ajeno y un temporal a medias.
        std::fs::write(&paths[&a], b"basura").unwrap();
        let whole = std::fs::read(&paths[&b]).unwrap();
        std::fs::write(&paths[&b], &whole[..whole.len() - 1]).unwrap();
        std::fs::write(d.join("medio.tmp"), b"x").unwrap();
        let mut s = Store::open(&d, None);
        assert_eq!(s.listing().count(), 2);
        assert!(s.load(&a).is_empty() && s.load(&b).is_empty());
        assert_eq!(s.load(&c), [Item::str("x")]);
        assert_eq!(files(&d), [paths[&c].clone()]);
        // Con otro cifrado no se entiende: fuera.
        let s = Store::open(&d, Some(Arc::new(Flip)));
        assert_eq!(s.listing().count(), 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Un borrado que el sistema no deja hacer (otro programa tiene el archivo sin compartir el
    /// borrado) no vuelve al arrancar, y se hace cuando deja.
    #[test]
    fn lo_borrado_no_vuelve_aunque_no_se_deje_borrar() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = temp("tomado");
        let mut s = Store::open(&d, None);
        let a = key("https://a.example");
        s.save(&a, &[Item::str("x")]);
        let path = files(&d)[0].clone();
        let held = std::fs::OpenOptions::new().read(true).share_mode(1 | 2).open(&path).unwrap();
        s.remove(&a);
        assert!(path.exists(), "no se ha podido borrar");
        let mut s = Store::open(&d, None);
        assert_eq!(s.listing().count(), 0, "vuelve al arrancar");
        assert!(s.load(&a).is_empty());
        drop(held);
        let s = Store::open(&d, None);
        assert_eq!(s.listing().count(), 0);
        assert!(files(&d).is_empty(), "queda algo en disco: {:?}", files(&d));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Con la lista de borrados tomada no se lee nada de lo que habia, y aun asi borrarlo se cumple.
    /// Dos archivos de una clave: vale el ultimo y el otro se va.
    #[test]
    fn lo_que_no_se_lee_se_puede_borrar_y_no_quedan_dos() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = temp("oculto");
        let a = key("https://a.example");
        let mut s = Store::open(&d, None);
        s.save(&a, &[Item::str("vieja")]);
        std::fs::write(d.join("pendientes"), b"sin leer").unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(d.join("pendientes")).unwrap();
        let mut s = Store::open(&d, None);
        assert_eq!(s.listing().count(), 0);
        assert!(s.older(0).is_empty() && s.older(i64::MAX).contains(&a), "tambien tienen fecha");
        s.save(&a, &[Item::str("nueva")]);
        assert_eq!(files(&d).len(), 3);
        drop(held);
        let mut s = Store::open(&d, None);
        assert_eq!(s.load(&a), [Item::str("nueva")]);
        assert_eq!(files(&d).len(), 1, "queda el viejo: {:?}", files(&d));
        std::fs::write(d.join("pendientes"), b"sin leer").unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(d.join("pendientes")).unwrap();
        let mut s = Store::open(&d, None);
        s.clear_hidden(|k| k.1 == "https://otro.example");
        assert_eq!(files(&d).len(), 2);
        s.clear_hidden(|k| *k == a);
        assert_eq!(files(&d), [d.join("pendientes")], "borrar el sitio");
        drop(held);
        let _ = std::fs::remove_dir_all(&d);
    }
}
