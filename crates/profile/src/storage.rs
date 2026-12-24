//! `localStorage` particionado por sitio de nivel superior y origen, con cuota por area.

use crate::pending::{self, Note};
use rsm_protocol::{StorageOp, StorageResult};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Mutex;

/// Bytes maximos por area (claves y valores, en UTF-8).
pub const QUOTA: usize = 5 << 20;
/// Areas maximas.
pub const MAX_AREAS: usize = 10_000;

/// Borrados que se apuntan sin haber podido leer lo guardado (ver [`LocalStorage::hold`]).
const HOST: u8 = 20;
const AREA: u8 = 21;
const KEY: u8 = 22;

#[derive(Clone, Default)]
struct Area {
    items: BTreeMap<String, String>,
    bytes: usize,
}

#[derive(Default)]
struct Inner {
    areas: HashMap<(String, String), Area>,
    dirty: bool,
    version: u64,
    /// Con `Some`, retenido: lo guardado no se ha leido y lo que se borre se apunta.
    held: Option<Vec<Note>>,
    /// Las areas con algo que el usuario borro y aun no se han contado (ver [`LocalStorage::take_cleared`]).
    cleared: BTreeSet<(String, String)>,
}

/// En que quedo una escritura (ver [`LocalStorage::write`]).
#[derive(Debug, PartialEq, Eq, Default)]
pub struct Written {
    /// El valor de la clave antes.
    pub old: Option<String>,
    /// El que tiene ahora: con la escritura rechazada, el de antes.
    pub new: Option<String>,
    /// El area cambio.
    pub changed: bool,
}

impl Inner {
    fn changed(&mut self) {
        self.dirty = true;
        self.version += 1;
    }

    /// Quita las areas que `goes`, apuntando las que tenian algo.
    fn drop_areas(&mut self, goes: impl Fn(&str, &str) -> bool) -> bool {
        let before = self.areas.len();
        let cleared = &mut self.cleared;
        self.areas.retain(|key, area| {
            let goes = goes(&key.0, &key.1);
            if goes && !area.items.is_empty() {
                cleared.insert(key.clone());
            }
            !goes
        });
        self.areas.len() != before
    }

    fn note(&mut self, kind: u8, what: impl FnOnce() -> String) {
        if let Some(list) = &mut self.held
            && list.len() < pending::MAX_NOTES
        {
            let note = Note { kind, what: what(), since: 0 };
            if !list.contains(&note) {
                list.push(note);
            }
        }
    }
}

/// Quita de lo guardado lo que `gone` dice que se borro.
fn without(items: &mut Vec<(String, String, String, String)>, gone: &[Note]) {
    for note in gone {
        match note.kind {
            pending::ALL => items.clear(),
            HOST => {
                let pat = format!("://{}", note.what);
                items.retain(|(p, o, ..)| !(o.contains(&pat) || p.contains(&pat)));
            }
            AREA => items.retain(|(p, o, ..)| format!("{p}\t{o}") != note.what),
            KEY => items.retain(|(p, o, k, _)| format!("{p}\t{o}\t{k}") != note.what),
            _ => {}
        }
    }
}

#[derive(Default)]
pub struct LocalStorage {
    inner: Mutex<Inner>,
}

impl LocalStorage {
    pub fn new() -> LocalStorage {
        LocalStorage::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Aplica una operacion en el area (`partition` = sitio de nivel superior, `origin`).
    pub fn apply(&self, partition: &str, origin: &str, op: &StorageOp) -> StorageResult {
        let mut g = self.lock();
        let key = (partition.to_string(), origin.to_string());
        if !g.areas.contains_key(&key) {
            if matches!(op, StorageOp::Get { .. }) {
                return StorageResult::Value { value: None };
            }
            if matches!(op, StorageOp::Keys {}) {
                return StorageResult::Keys { keys: Vec::new() };
            }
            if g.areas.len() >= MAX_AREAS {
                return StorageResult::Failed {};
            }
        }
        let area = g.areas.entry(key).or_default();
        let r = match op {
            StorageOp::Get { key } => return StorageResult::Value { value: area.items.get(key).cloned() },
            StorageOp::Keys {} => return StorageResult::Keys { keys: area.items.keys().take(rsm_protocol::wire::MAX_LIST).cloned().collect() },
            StorageOp::Set { key, value } => {
                let old = area.items.get(key).map_or(0, |v| key.len() + v.len());
                let new = area.bytes - old + key.len() + value.len();
                if new > QUOTA {
                    return StorageResult::Failed {};
                }
                area.items.insert(key.clone(), value.clone());
                area.bytes = new;
                StorageResult::Done {}
            }
            StorageOp::Remove { key } => {
                if let Some(v) = area.items.remove(key) {
                    area.bytes -= key.len() + v.len();
                }
                g.note(KEY, || format!("{partition}\t{origin}\t{key}"));
                StorageResult::Done {}
            }
            StorageOp::Clear {} => {
                area.items.clear();
                area.bytes = 0;
                g.note(AREA, || format!("{partition}\t{origin}"));
                StorageResult::Done {}
            }
        };
        g.changed();
        r
    }

    /// [`apply`](LocalStorage::apply) de una escritura, diciendo ademas en que quedo la clave.
    pub fn write(&self, partition: &str, origin: &str, op: &StorageOp) -> Written {
        let key = match op {
            StorageOp::Set { key, .. } | StorageOp::Remove { key } => Some(key),
            _ => None,
        };
        let value = || {
            let g = self.lock();
            let area = g.areas.get(&(partition.to_string(), origin.to_string()))?;
            match key {
                Some(k) => area.items.get(k).cloned(),
                // Vaciar un area vacia no la cambia.
                None => (!area.items.is_empty()).then(String::new),
            }
        };
        let old = value();
        let accepted = matches!(self.apply(partition, origin, op), StorageResult::Done {});
        let new = value();
        let changed = accepted && old != new;
        match key {
            Some(_) => Written { old, new, changed },
            None => Written { old: None, new: None, changed },
        }
    }

    /// Las areas (particion, origen) que un borrado del usuario dejo sin nada desde la ultima vez.
    pub fn take_cleared(&self) -> Vec<(String, String)> {
        std::mem::take(&mut self.lock().cleared).into_iter().collect()
    }

    /// Cambia cada vez que lo guardado puede haber cambiado.
    pub fn version(&self) -> u64 {
        self.lock().version
    }

    /// Los origenes con algo guardado, ordenados.
    pub fn origins(&self) -> Vec<String> {
        let mut v: Vec<String> = self.lock().areas.iter().filter(|a| !a.1.items.is_empty()).map(|a| a.0.1.clone()).collect();
        v.sort();
        v
    }

    /// Deja aqui una copia de lo que hay en `other`: el `sessionStorage` de una pestana duplicada o
    /// de una ventana que abre otra.
    pub fn copy_from(&self, other: &LocalStorage) {
        let areas = other.lock().areas.clone();
        let mut g = self.lock();
        g.areas = areas;
        g.changed();
    }

    /// Claves y valores del area (`partition`, `origin`).
    pub fn area(&self, partition: &str, origin: &str) -> Vec<(String, String)> {
        let g = self.lock();
        let area = g.areas.get(&(partition.to_string(), origin.to_string()));
        area.map_or_else(Vec::new, |a| a.items.iter().take(rsm_protocol::wire::MAX_LIST).map(|(k, v)| (k.clone(), v.clone())).collect())
    }

    pub fn clear(&self) {
        let mut g = self.lock();
        g.note(pending::ALL, String::new);
        g.drop_areas(|_, _| true);
        g.changed();
    }

    /// Borra las areas de los origenes que cumplen `goes`, esten en la particion que esten.
    pub fn clear_origins(&self, goes: impl Fn(&str) -> bool) {
        let mut g = self.lock();
        if g.drop_areas(|_, origin| goes(origin)) {
            g.changed();
        }
    }

    /// Borra las areas cuyo origen o particion contiene `host` como servidor.
    pub fn clear_host(&self, host: &str) {
        let pat = format!("://{host}");
        let mut g = self.lock();
        g.note(HOST, || host.to_string());
        g.drop_areas(|p, o| o.contains(&pat) || p.contains(&pat));
        g.changed();
    }

    /// Serializa si hubo cambios (para el perfil).
    pub fn take_dirty(&self) -> Option<Vec<(String, String, String, String)>> {
        let mut g = self.lock();
        if !g.dirty {
            return None;
        }
        g.dirty = false;
        let mut v = Vec::new();
        for ((p, o), a) in &g.areas {
            for (k, val) in &a.items {
                v.push((p.clone(), o.clone(), k.clone(), val.clone()));
            }
        }
        Some(v)
    }

    /// Lo ultimo que se tomo para guardar no se pudo escribir.
    pub(crate) fn mark_dirty(&self) {
        self.lock().dirty = true;
    }

    /// Lo guardado esta y no se ha podido leer: desde ahora se apunta lo que se borre.
    pub(crate) fn hold(&self) {
        self.lock().held.get_or_insert_default();
    }

    /// Retenido: lo de aqui no es todo lo guardado, asi que no se escribe.
    pub fn is_held(&self) -> bool {
        self.lock().held.is_some()
    }

    /// Lo borrado desde la ultima vez, para apuntarlo en disco.
    pub(crate) fn take_gone(&self) -> Vec<Note> {
        self.lock().held.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// Junta lo de ahora, que manda, con lo leido menos lo borrado, y deja de estar retenido.
    /// `kept` es lo borrado ya apuntado.
    pub(crate) fn release(&self, mut file: Vec<(String, String, String, String)>, kept: &[Note]) {
        {
            let mut g = self.lock();
            let gone = g.held.take().unwrap_or_default();
            without(&mut file, kept);
            without(&mut file, &gone);
            file.retain(|(p, o, k, _)| g.areas.get(&(p.clone(), o.clone())).is_none_or(|a| !a.items.contains_key(k)));
            if !g.areas.is_empty() || !gone.is_empty() || !kept.is_empty() {
                g.changed();
            }
        }
        self.load(file);
    }

    pub fn load(&self, items: Vec<(String, String, String, String)>) {
        let mut g = self.lock();
        g.version += 1;
        for (p, o, k, v) in items {
            if g.areas.len() >= MAX_AREAS && !g.areas.contains_key(&(p.clone(), o.clone())) {
                continue;
            }
            let a = g.areas.entry((p, o)).or_default();
            if a.bytes + k.len() + v.len() <= QUOTA {
                a.bytes += k.len() + v.len();
                a.items.insert(k, v);
            }
        }
    }

    pub fn bytes(&self) -> usize {
        self.lock().areas.values().map(|a| a.bytes).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partitioned_with_quota() {
        let s = LocalStorage::new();
        let set = |k: &str, v: &str| StorageOp::Set { key: k.into(), value: v.into() };
        assert_eq!(s.apply("https://a.example", "https://a.example", &set("k", "1")), StorageResult::Done {});
        assert_eq!(s.apply("https://b.example", "https://a.example", &StorageOp::Get { key: "k".into() }), StorageResult::Value { value: None });
        assert_eq!(s.apply("https://a.example", "https://a.example", &StorageOp::Get { key: "k".into() }), StorageResult::Value { value: Some("1".into()) });
        let big = "x".repeat(QUOTA);
        assert_eq!(s.apply("p", "o", &set("k", &big)), StorageResult::Failed {});
        assert_eq!(s.apply("p", "o", &set("k", &big[..QUOTA - 1])), StorageResult::Done {});
        s.clear_host("a.example");
        assert_eq!(s.apply("https://a.example", "https://a.example", &StorageOp::Keys {}), StorageResult::Keys { keys: vec![] });
    }

    /// Una escritura dice en que quedo la clave, y lo que borra el usuario se cuenta una vez.
    #[test]
    fn writes_say_what_they_changed_and_clears_are_reported_once() {
        let s = LocalStorage::new();
        let set = |v: &str| StorageOp::Set { key: "k".into(), value: v.into() };
        let done = |old: Option<&str>, new: Option<&str>, changed| Written { old: old.map(Into::into), new: new.map(Into::into), changed };
        assert_eq!(s.write("p", "o", &set("1")), done(None, Some("1"), true));
        assert_eq!(s.write("p", "o", &set("1")), done(Some("1"), Some("1"), false));
        assert_eq!(s.write("p", "o", &set(&"x".repeat(QUOTA))), done(Some("1"), Some("1"), false), "rechazada");
        assert_eq!(s.write("p", "o", &StorageOp::Remove { key: "k".into() }), done(Some("1"), None, true));
        assert_eq!(s.write("p", "o", &StorageOp::Clear {}), done(None, None, false), "ya estaba vacia");
        assert_eq!(s.write("p", "o", &set("2")), done(None, Some("2"), true));
        assert_eq!(s.write("p", "o", &StorageOp::Clear {}), done(None, None, true));
        assert_eq!(s.take_cleared(), [], "lo que vacia un script no es un borrado del usuario");
        s.write("p", "o", &set("3"));
        s.write("p", "otro", &set("3"));
        s.clear_origins(|o| o == "o");
        assert_eq!(s.take_cleared(), [("p".to_string(), "o".to_string())]);
        assert_eq!(s.take_cleared(), []);
    }

    /// Por origen, sin mirar la particion: lo de un origen dentro de otros sitios tambien.
    #[test]
    fn clears_by_origin() {
        let s = LocalStorage::new();
        let set = StorageOp::Set { key: "k".into(), value: "1".into() };
        for (partition, origin) in
            [("https://a.example", "https://a.example"), ("https://b.example", "https://a.example"), ("https://a.example", "https://b.example")]
        {
            s.apply(partition, origin, &set);
        }
        s.take_dirty();
        s.clear_origins(|o| o == "https://c.example");
        assert!(s.take_dirty().is_none(), "sin cambios no hay nada que guardar");
        s.clear_origins(|o| o == "https://a.example");
        let left = s.take_dirty().expect("cambios");
        assert_eq!(left.iter().map(|i| (i.0.as_str(), i.1.as_str())).collect::<Vec<_>>(), [("https://a.example", "https://b.example")]);
    }
}
