//! Cache Storage en disco: una carpeta por particion con un indice (caches, entradas sin cuerpo,
//! relleno y la clave del relleno) y un archivo por cuerpo. Todo va sellado con el `Cipher` del
//! perfil (DPAPI en el navegador, con su propia entropia).
//!
//! El nombre de la carpeta es un resumen de la particion; dentro del indice y de cada cuerpo va la
//! particion (y el numero del cuerpo), que se comprueban al leer: un archivo movido de carpeta o
//! cambiado de nombre no se acepta. Lo que no se puede leer se trata como ausente (nunca se
//! confia en el disco: se valida como un mensaje del renderer).
//!
//! Escritura atomica: temporal, a disco y renombrado encima. Un cuerpo se escribe antes que el
//! indice que lo cita; los cuerpos que ningun indice cita se borran al cargar la particion.

use rsm_idb::disk::Cipher;
use rsm_idb::engine::OriginKey;
use rsm_idb::tlv::Item;
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Mayor indice que se lee.
const MAX_INDEX: u64 = 512 << 20;
/// Memoria de estructura al leer un indice: lo que el motor deja escribir.
const INDEX_BUDGET: usize = (crate::engine::INDEX_DECODE_BUDGET + crate::engine::INDEX_DECODE_OVERHEAD) as usize;
/// Mayor cuerpo que se lee (el limite de una entrada y lo que anade el sellado).
const MAX_BODY_FILE: u64 = rsm_cache_wire::MAX_BODY as u64 + (1 << 20);
const INDEX: &str = "index";
/// Archivo vacio cuya fecha es el ultimo uso de la particion.
const USED: &str = "uso";

/// Donde guarda el motor (el perfil normal: disco; el de incognito: ninguno).
pub trait Store: Send {
    /// Indice de la particion, si lo hay y se puede leer.
    fn load(&mut self, part: &OriginKey) -> Option<Item>;
    /// Guarda el indice (atomico).
    fn save(&mut self, part: &OriginKey, index: &Item) -> bool;
    fn put_body(&mut self, part: &OriginKey, id: u64, body: &[u8]) -> bool;
    fn get_body(&mut self, part: &OriginKey, id: u64) -> Option<Vec<u8>>;
    fn remove_body(&mut self, part: &OriginKey, id: u64);
    /// Borra los cuerpos de la particion que no estan en `keep`.
    fn sweep(&mut self, part: &OriginKey, keep: &HashSet<u64>);
    fn remove(&mut self, part: &OriginKey);
    /// Particiones guardadas y su ultima modificacion (segundos desde 1970).
    fn list(&mut self) -> Vec<(OriginKey, i64)>;
    /// Bytes que ocupa en disco una particion (o todas).
    fn size(&self, part: Option<&OriginKey>) -> u64;
    /// Hay un indice de la particion (aunque no se pueda leer).
    fn exists(&self, _part: &OriginKey) -> bool {
        false
    }
    /// Ultimo cambio guardado de la particion, en segundos desde 1970.
    fn modified(&self, _part: &OriginKey) -> Option<i64> {
        None
    }
    /// Ultimo uso guardado de la particion, en segundos desde 1970.
    fn used(&self, _part: &OriginKey) -> Option<i64> {
        None
    }
    /// Apunta que la particion se usa ahora.
    fn touch_used(&mut self, _part: &OriginKey) {}
    /// Tope de memoria de estructura de los indices que escribe el motor (sin la parte fija).
    fn set_index_budget(&mut self, _bytes: u64) {}
    /// Bytes libres del disco donde se guarda (`None`: sin disco o sin saberlo).
    fn free_space(&self) -> Option<u64> {
        None
    }
    /// Carpetas de particiones que no se pueden atribuir (indice ilegible o sin indice): nombre y
    /// fecha del indice (0 si no hay).
    fn unreadable(&mut self) -> Vec<(String, i64)> {
        Vec::new()
    }
    /// Borra una de las de [`Store::unreadable`].
    fn remove_unreadable(&mut self, _name: &str) {}
}

/// Disco sellado.
pub struct DiskStore {
    root: PathBuf,
    cipher: Option<Arc<dyn Cipher>>,
    /// Memoria de estructura al leer un indice: lo que el motor deja escribir.
    index_budget: usize,
}

fn dir_size(dir: &Path) -> u64 {
    std::fs::read_dir(dir).map_or(0, |rd| rd.flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum())
}

impl DiskStore {
    /// Abre (creando) la carpeta. Sin `cipher`, sin sellar (solo para pruebas).
    pub fn open(root: &Path, cipher: Option<Arc<dyn Cipher>>) -> DiskStore {
        let _ = std::fs::create_dir_all(root);
        // Temporales de una escritura interrumpida.
        if let Ok(rd) = std::fs::read_dir(root) {
            for d in rd.flatten() {
                if let Ok(files) = std::fs::read_dir(d.path()) {
                    for f in files.flatten() {
                        if f.file_name().to_string_lossy().ends_with(".tmp") {
                            let _ = std::fs::remove_file(f.path());
                        }
                    }
                }
            }
        }
        DiskStore { root: root.to_path_buf(), cipher, index_budget: INDEX_BUDGET }
    }

    fn dir(&self, part: &OriginKey) -> PathBuf {
        let key = format!("{}\n{}", part.0, part.1);
        let h = rsm_sys::crypto::sha256(key.as_bytes()).unwrap_or([0; 32]);
        let name: String = h[..16].iter().map(|b| format!("{b:02x}")).collect();
        self.root.join(name)
    }

    fn seal(&self, plain: &[u8]) -> Option<Vec<u8>> {
        match &self.cipher {
            Some(c) => c.seal(plain),
            None => Some(plain.to_vec()),
        }
    }

    fn unseal(&self, data: &[u8]) -> Option<Vec<u8>> {
        match &self.cipher {
            Some(c) => c.open(data),
            None => Some(data.to_vec()),
        }
    }

    fn write_atomic(path: &Path, data: &[u8]) -> bool {
        let tmp = path.with_extension("tmp");
        let ok = (|| -> std::io::Result<()> {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(data)?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, path)
        })();
        if ok.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        ok.is_ok()
    }

    fn read_sealed(&self, path: &Path, max: u64, budget: usize) -> Option<Item> {
        let meta = std::fs::metadata(path).ok()?;
        if meta.len() > max {
            return None;
        }
        let raw = std::fs::read(path).ok()?;
        let plain = self.unseal(&raw)?;
        Item::decode_with_budget(&plain, budget)
    }

    /// Particion que dice el indice de una carpeta.
    fn index_part(&self, dir: &Path) -> Option<OriginKey> {
        let it = self.read_sealed(&dir.join(INDEX), MAX_INDEX, self.index_budget)?;
        crate::persist::partition_of(&it)
    }
}

/// Fecha de cambio de un archivo, en segundos desde 1970.
fn file_time(p: &Path) -> Option<i64> {
    let t = std::fs::metadata(p).and_then(|m| m.modified()).ok()?;
    Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64)
}

fn bytes(i: &Item) -> Option<&[u8]> {
    match i {
        Item::Bytes(b) => Some(b),
        _ => None,
    }
}

impl Store for DiskStore {
    fn load(&mut self, part: &OriginKey) -> Option<Item> {
        let it = self.read_sealed(&self.dir(part).join(INDEX), MAX_INDEX, self.index_budget)?;
        (crate::persist::partition_of(&it).as_ref() == Some(part)).then_some(it)
    }

    fn save(&mut self, part: &OriginKey, index: &Item) -> bool {
        let d = self.dir(part);
        let _ = std::fs::create_dir_all(&d);
        let Some(sealed) = self.seal(&index.to_bytes()) else { return false };
        DiskStore::write_atomic(&d.join(INDEX), &sealed)
    }

    fn put_body(&mut self, part: &OriginKey, id: u64, body: &[u8]) -> bool {
        let d = self.dir(part);
        let _ = std::fs::create_dir_all(&d);
        let item = Item::List(vec![
            Item::Bytes(part.0.as_bytes().to_vec()),
            Item::Bytes(part.1.as_bytes().to_vec()),
            Item::Num(id as f64),
            Item::Bytes(body.to_vec()),
        ]);
        let Some(sealed) = self.seal(&item.to_bytes()) else { return false };
        DiskStore::write_atomic(&d.join(format!("b{id}")), &sealed)
    }

    fn get_body(&mut self, part: &OriginKey, id: u64) -> Option<Vec<u8>> {
        let it = self.read_sealed(&self.dir(part).join(format!("b{id}")), MAX_BODY_FILE, rsm_idb::tlv::MAX_DECODED)?;
        let l = it.into_list()?;
        let [t, o, n, b] = l.as_slice() else { return None };
        let same = bytes(t)? == part.0.as_bytes() && bytes(o)? == part.1.as_bytes() && n.uint()? == id;
        same.then(|| bytes(b).map(<[u8]>::to_vec)).flatten()
    }

    fn remove_body(&mut self, part: &OriginKey, id: u64) {
        let _ = std::fs::remove_file(self.dir(part).join(format!("b{id}")));
    }

    fn sweep(&mut self, part: &OriginKey, keep: &HashSet<u64>) {
        let Ok(rd) = std::fs::read_dir(self.dir(part)) else { return };
        for f in rd.flatten() {
            let name = f.file_name().to_string_lossy().to_string();
            if let Some(id) = name.strip_prefix('b').and_then(|n| n.parse::<u64>().ok())
                && !keep.contains(&id)
            {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }

    fn remove(&mut self, part: &OriginKey) {
        let _ = std::fs::remove_dir_all(self.dir(part));
    }

    fn exists(&self, part: &OriginKey) -> bool {
        self.dir(part).join(INDEX).exists()
    }

    fn modified(&self, part: &OriginKey) -> Option<i64> {
        file_time(&self.dir(part).join(INDEX))
    }

    fn used(&self, part: &OriginKey) -> Option<i64> {
        file_time(&self.dir(part).join(USED))
    }

    fn touch_used(&mut self, part: &OriginKey) {
        // Un archivo vacio: solo cuenta su fecha.
        let _ = std::fs::write(self.dir(part).join(USED), b"");
    }

    fn set_index_budget(&mut self, bytes: u64) {
        self.index_budget = (bytes + crate::engine::INDEX_DECODE_OVERHEAD) as usize;
    }

    fn free_space(&self) -> Option<u64> {
        rsm_sys::system::disk_space(&self.root).ok().map(|(free, _)| free)
    }

    fn list(&mut self) -> Vec<(OriginKey, i64)> {
        let Ok(rd) = std::fs::read_dir(&self.root) else { return Vec::new() };
        let mut out = Vec::new();
        for d in rd.flatten() {
            let p = d.path();
            if !p.is_dir() {
                continue;
            }
            let Some(modified) = file_time(&p.join(INDEX)) else { continue };
            // Solo las carpetas cuyo indice se lee y corresponde a su nombre (una que no se puede
            // abrir se deja: quiza el sellado falla ahora y no despues).
            if let Some(k) = self.index_part(&p)
                && self.dir(&k) == p
            {
                out.push((k, modified));
            }
        }
        out
    }

    fn unreadable(&mut self) -> Vec<(String, i64)> {
        let Ok(rd) = std::fs::read_dir(&self.root) else { return Vec::new() };
        let mut out = Vec::new();
        for d in rd.flatten() {
            let p = d.path();
            if !p.is_dir() {
                continue;
            }
            let ok = self.index_part(&p).is_some_and(|k| self.dir(&k) == p);
            if !ok {
                out.push((d.file_name().to_string_lossy().into_owned(), file_time(&p.join(INDEX)).unwrap_or(0)));
            }
        }
        out
    }

    fn remove_unreadable(&mut self, name: &str) {
        // Solo un nombre de carpeta de particion (hexadecimal), nunca una ruta.
        if !name.is_empty() && name.bytes().all(|b| b.is_ascii_hexdigit()) {
            let _ = std::fs::remove_dir_all(self.root.join(name));
        }
    }

    fn size(&self, part: Option<&OriginKey>) -> u64 {
        match part {
            Some(p) => dir_size(&self.dir(p)),
            None => std::fs::read_dir(&self.root).map_or(0, |rd| rd.flatten().map(|d| dir_size(&d.path())).sum()),
        }
    }
}
