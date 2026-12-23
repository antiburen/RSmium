//! Registro en disco: un archivo por particion y origen.
//!
//! Formato: firma `RSMIDB` con version, un byte de cifrado y registros `u32` de longitud,
//! `u32` de CRC-32 y contenido (cifrado si el perfil cifra). El primer registro dice de que
//! particion y origen es el archivo; los demas son lotes de mutaciones confirmadas. Un lote
//! se escribe entero o no cuenta: al leer, el primer registro roto o incompleto termina el
//! archivo (y lo que sigue se descarta en la siguiente compactacion).
//!
//! Compactar es escribir el estado actual en un archivo temporal, forzarlo a disco y
//! renombrarlo encima del anterior: el archivo siempre es el viejo o el nuevo entero.

use crate::engine::{Origin, OriginKey, snapshot};
use crate::erase::Erase;
use crate::tlv::Item;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAGIC: &[u8; 8] = b"RSMIDB\x01\x00";
const HEADER: u32 = 0;
const BATCH: u32 = 1;
/// Archivo maximo que se lee.
const MAX_FILE: u64 = 4 << 30;
/// Contenido maximo de un registro al escribir (los lotes grandes se parten).
const RECORD_TARGET: usize = 4 << 20;
/// Registro maximo al leer.
const MAX_RECORD: usize = 256 << 20;

/// Cifrado del contenido (DPAPI en el navegador).
pub trait Cipher: Send + Sync {
    fn seal(&self, plain: &[u8]) -> Option<Vec<u8>>;
    fn open(&self, sealed: &[u8]) -> Option<Vec<u8>>;
}

struct FileInfo {
    path: PathBuf,
    size: u64,
    modified: i64,
}

pub struct Disk {
    dir: PathBuf,
    cipher: Option<Arc<dyn Cipher>>,
    files: HashMap<OriginKey, FileInfo>,
    /// Los borrados que no se han podido hacer.
    erase: Erase,
    /// Los que no se leen porque no se sabe si estan borrados.
    hidden: Vec<FileInfo>,
}

fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn mtime(meta: &std::fs::Metadata) -> i64 {
    meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64)
}

impl Disk {
    /// Abre la carpeta (creandola) y lee la cabecera de cada archivo.
    pub fn open(dir: &Path, cipher: Option<Arc<dyn Cipher>>) -> Disk {
        let _ = std::fs::create_dir_all(dir);
        let erase = Erase::open(dir, cipher.clone());
        let mut d = Disk { dir: dir.to_path_buf(), cipher, files: HashMap::new(), erase, hidden: Vec::new() };
        let Ok(rd) = std::fs::read_dir(dir) else { return d };
        for e in rd.flatten() {
            let p = e.path();
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with('.') && name.ends_with(".tmp") {
                // Restos de una compactacion interrumpida.
                let _ = std::fs::remove_file(&p);
                continue;
            }
            if !name.ends_with(".idb") {
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            if d.erase.hides(name) {
                if d.erase.unread() {
                    d.hidden.push(FileInfo { path: p, size: meta.len(), modified: mtime(&meta) });
                }
                continue;
            }
            if let Some(ok) = d.header(&p) {
                d.keep_newest(ok, FileInfo { path: p, size: meta.len(), modified: mtime(&meta) });
            }
        }
        d
    }

    /// Un origen con dos archivos (se creo otro mientras el primero no se podia leer): vale el
    /// ultimo que cambio y el otro se borra, para que no reaparezca al borrar el origen.
    fn keep_newest(&mut self, ok: OriginKey, found: FileInfo) {
        let older = match self.files.get(&ok) {
            Some(have) if have.modified > found.modified => Some(found),
            _ => self.files.insert(ok, found),
        };
        if let Some(name) = older.and_then(|f| f.path.file_name().and_then(|n| n.to_str()).map(str::to_string)) {
            self.erase.remove(&name);
        }
    }

    /// Borra, de los que no se leen, los que cumplen `pred` (particion, origen, ultimo cambio). Leer
    /// de quien son no es usar lo que guardan; si no se puede saber, origen vacio.
    pub(crate) fn clear_hidden(&mut self, pred: impl Fn(&str, &str, i64) -> bool) {
        let mut gone = Vec::new();
        for f in std::mem::take(&mut self.hidden) {
            let (partition, origin) = self.header(&f.path).unwrap_or_default();
            if !pred(&partition, &origin, f.modified) {
                self.hidden.push(f);
            } else if let Some(name) = f.path.file_name().and_then(|n| n.to_str()) {
                gone.push(name.to_string());
            }
        }
        self.erase.remove_all(gone.iter().map(String::as_str));
    }

    fn header(&self, p: &Path) -> Option<OriginKey> {
        let mut f = File::open(p).ok()?;
        let mut head = [0u8; 9 + 8];
        std::io::Read::read_exact(&mut f, &mut head).ok()?;
        if &head[..8] != MAGIC {
            return None;
        }
        let len = u32::from_le_bytes(head[9..13].try_into().ok()?) as usize;
        if len > MAX_RECORD {
            return None;
        }
        let mut body = vec![0; len];
        std::io::Read::read_exact(&mut f, &mut body).ok()?;
        let crc = u32::from_le_bytes(head[13..17].try_into().ok()?);
        if rsm_codec::crc32(&body) != crc {
            return None;
        }
        let it = self.unseal(head[8], &body)?;
        parse_header(&it)
    }

    fn unseal(&self, flag: u8, body: &[u8]) -> Option<Item> {
        let plain = match (flag, &self.cipher) {
            (1, Some(c)) => c.open(body)?,
            (0, None) => body.to_vec(),
            _ => return None,
        };
        Item::decode(&plain)
    }

    fn flag(&self) -> u8 {
        u8::from(self.cipher.is_some())
    }

    fn record(&self, it: &Item, out: &mut Vec<u8>) -> Option<()> {
        let plain = it.to_bytes();
        let body = match &self.cipher {
            Some(c) => c.seal(&plain)?,
            None => plain,
        };
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&rsm_codec::crc32(&body).to_le_bytes());
        out.extend_from_slice(&body);
        Some(())
    }

    /// Origenes con datos en disco y su tamano.
    pub fn known(&self) -> Vec<(OriginKey, u64)> {
        self.files.iter().map(|(k, f)| (k.clone(), f.size)).collect()
    }

    /// Origenes con datos en disco y su ultimo cambio.
    pub fn listing(&self) -> Vec<(OriginKey, i64)> {
        self.files.iter().map(|(k, f)| (k.clone(), f.modified)).collect()
    }

    pub fn modified(&self, ok: &OriginKey) -> i64 {
        self.files.get(ok).map_or(0, |f| f.modified)
    }

    /// Mutaciones guardadas de un origen.
    pub fn load(&mut self, ok: &OriginKey) -> Option<Vec<Item>> {
        let f = self.files.get(ok)?;
        if std::fs::metadata(&f.path).ok()?.len() > MAX_FILE {
            return None;
        }
        let data = std::fs::read(&f.path).ok()?;
        if data.len() < 9 || &data[..8] != MAGIC {
            return None;
        }
        let flag = data[8];
        let mut pos = 9;
        let mut out = Vec::new();
        let mut first = true;
        while pos + 8 <= data.len() {
            let len = u32::from_le_bytes(data[pos..pos + 4].try_into().ok()?) as usize;
            let crc = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().ok()?);
            let Some(body) = data.get(pos + 8..pos + 8 + len) else { break };
            if len > MAX_RECORD || rsm_codec::crc32(body) != crc {
                break;
            }
            let Some(it) = self.unseal(flag, body) else { break };
            pos += 8 + len;
            if first {
                if parse_header(&it).as_ref() != Some(ok) {
                    return None;
                }
                first = false;
                continue;
            }
            let Some(l) = it.list() else { break };
            if l.first().and_then(Item::u32) != Some(BATCH) {
                break;
            }
            if let Some(m) = l.get(1).and_then(Item::list) {
                out.extend(m.iter().cloned());
            }
        }
        if pos < data.len() {
            // Cola rota (corte de luz a mitad de un lote): se queda fuera.
            if let Ok(fh) = OpenOptions::new().write(true).open(&f.path) {
                let _ = fh.set_len(pos as u64);
            }
        }
        Some(out)
    }

    fn new_path(&self, ok: &OriginKey) -> PathBuf {
        let base = format!("{:016x}", fnv(&format!("{}\n{}", ok.0, ok.1)));
        let mut n = 0;
        loop {
            let name = if n == 0 { format!("{base}.idb") } else { format!("{base}-{n}.idb") };
            let p = self.dir.join(&name);
            if !p.exists() && !self.erase.lists(&name) && !self.files.values().any(|f| f.path == p) {
                return p;
            }
            n += 1;
        }
    }

    fn header_item(ok: &OriginKey) -> Item {
        Item::List(vec![Item::Num(f64::from(HEADER)), Item::str(&ok.0), Item::str(&ok.1)])
    }

    /// Lotes de como mucho [`RECORD_TARGET`] bytes.
    fn batches(&self, muts: &[Item], out: &mut Vec<u8>) -> Option<()> {
        let mut cur = Vec::new();
        let mut size = 0;
        for m in muts {
            size += m.size();
            cur.push(m.clone());
            if size >= RECORD_TARGET {
                self.record(&Item::List(vec![Item::Num(f64::from(BATCH)), Item::List(std::mem::take(&mut cur))]), out)?;
                size = 0;
            }
        }
        if !cur.is_empty() {
            self.record(&Item::List(vec![Item::Num(f64::from(BATCH)), Item::List(cur)]), out)?;
        }
        Some(())
    }

    /// Anade mutaciones confirmadas; compacta si el archivo crecio mucho mas que los datos.
    pub(crate) fn append(&mut self, ok: &OriginKey, muts: &[Item], org: &Origin) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let live = org.bytes + 64 * 1024;
        let compact = match self.files.get(ok) {
            None => true,
            Some(f) => f.size > 2 * live + (1 << 20),
        };
        if compact {
            self.compact(ok, org);
            return;
        }
        let mut buf = Vec::new();
        if self.batches(muts, &mut buf).is_none() {
            return;
        }
        let Some(f) = self.files.get_mut(ok) else { return };
        let ok_write = (|| -> std::io::Result<()> {
            let mut fh = OpenOptions::new().append(true).open(&f.path)?;
            fh.write_all(&buf)?;
            fh.sync_data()
        })();
        if ok_write.is_ok() {
            f.size += buf.len() as u64;
            f.modified = now;
        } else {
            // Si no se pudo anadir, se reescribe entero.
            self.compact(ok, org);
        }
    }

    /// Reescribe el archivo con el estado actual (o lo borra si no queda nada).
    pub(crate) fn compact(&mut self, ok: &OriginKey, org: &Origin) {
        let muts = snapshot(org);
        if muts.is_empty() {
            self.remove(ok);
            return;
        }
        let path = match self.files.get(ok) {
            Some(f) => f.path.clone(),
            None => self.new_path(ok),
        };
        let mut buf = MAGIC.to_vec();
        buf.push(self.flag());
        if self.record(&Disk::header_item(ok), &mut buf).is_none() || self.batches(&muts, &mut buf).is_none() {
            return;
        }
        if write_atomic(&path, &buf).is_ok() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                self.erase.written(name);
            }
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
            self.files.insert(ok.clone(), FileInfo { path, size: buf.len() as u64, modified: now });
        }
    }

    pub fn remove(&mut self, ok: &OriginKey) {
        if let Some(f) = self.files.remove(ok)
            && let Some(name) = f.path.file_name().and_then(|n| n.to_str())
        {
            self.erase.remove(name);
        }
    }

    /// Reintenta los borrados que faltan.
    pub(crate) fn retry(&mut self) {
        if self.erase.pending() {
            self.erase.retry();
        }
    }

    /// Queda algun borrado por hacer.
    pub(crate) fn erasing(&self) -> bool {
        self.erase.pending()
    }
}

fn parse_header(it: &Item) -> Option<OriginKey> {
    let l = it.list()?;
    if l.first()?.u32()? != HEADER {
        return None;
    }
    let s = |i: usize| l.get(i).and_then(Item::as_str).and_then(|s| String::from_utf16(s).ok());
    Some((s(1)?, s(2)?))
}

/// Escritura atomica: temporal en la misma carpeta, a disco, y renombrado encima.
fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("idb");
    let tmp = dir.join(format!(".{name}.{:x}.tmp", std::process::id() as u64 ^ fnv(&format!("{:?}", std::time::Instant::now()))));
    let r = (|| {
        let mut f = File::create_new(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}
