//! Las areas de `localStorage` y de `sessionStorage` de los documentos de este proceso. Los de un
//! mismo origen, en pestanas o en marcos (en `sessionStorage`, de la misma pestana), comparten la
//! suya: lo que uno escribe los demas lo leen en el acto, como en Chrome. Lo que escriben otros procesos lo cuenta el navegador, que pone las escrituras en orden
//! (`StorageChanged`). Lo escrito aqui y aun sin contestar manda sobre lo que llegue, que el
//! navegador aplico antes: por eso cada escritura lleva un numero.

use rsm_engine::host as e;
use rsm_protocol::{PageId, RequestId, StorageChange, StorageOp};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};
use std::time::Instant;

/// Bytes de claves y valores que admite un area.
pub(crate) const QUOTA: usize = 5 << 20;
/// Bytes de claves y valores que los scripts de este proceso mandan de golpe.
pub(crate) const BYTE_BURST: u32 = 32 << 20;
/// Los que se reponen por segundo.
const BYTE_RATE: u32 = 8 << 20;
/// Los que se adelantan cuando lo escrito tiene que salir antes que una peticion. El navegador
/// expulsa muy por encima de la suma.
pub(crate) const BYTE_DEBT: u32 = BYTE_BURST;

#[derive(Default)]
pub(crate) struct Area {
    pub(crate) items: BTreeMap<String, String>,
    pub(crate) bytes: usize,
    /// Por clave, la ultima escritura de este proceso sin contestar.
    pending: BTreeMap<String, RequestId>,
    /// El ultimo `clear` sin contestar.
    clearing: Option<RequestId>,
}

impl Area {
    /// Pone la clave en `value`; con `None` la quita.
    fn put(&mut self, key: &str, value: Option<&str>) {
        let old = match value {
            Some(v) => {
                self.bytes += key.len() + v.len();
                self.items.insert(key.to_string(), v.to_string())
            }
            None => self.items.remove(key),
        };
        if let Some(old) = old {
            self.bytes -= key.len() + old.len();
        }
    }

    /// Se escribio aqui, con el numero `n`; con `key` `None`, un `clear`.
    pub(crate) fn wrote(&mut self, n: RequestId, key: Option<&str>) {
        match key {
            Some(k) => {
                self.pending.insert(k.to_string(), n);
            }
            None => {
                self.pending.clear();
                self.clearing = Some(n);
            }
        }
    }

    /// La escritura `n` ya esta contestada, o no va a salir.
    fn settle(&mut self, n: RequestId) {
        self.pending.retain(|_, m| *m != n);
        if self.clearing == Some(n) {
            self.clearing = None;
        }
    }

    /// Lo que el navegador dice que vale ahora `key` (`None`: se vacio el area).
    pub(crate) fn remote(&mut self, key: Option<&str>, new: Option<&str>) {
        if self.clearing.is_some() {
            return;
        }
        match key {
            Some(k) => {
                if !self.pending.contains_key(k) {
                    self.put(k, new);
                }
            }
            None => {
                self.items.retain(|k, _| self.pending.contains_key(k));
                self.count();
            }
        }
    }

    /// Aplica lo que cuenta el navegador y devuelve el valor que la clave tenia antes del cambio.
    pub(crate) fn changed(&mut self, change: &StorageChange) -> Option<String> {
        let key = change.key.as_deref();
        let old = match key {
            Some(k) if change.old_omitted => self.items.get(k).cloned(),
            _ => change.old.clone(),
        };
        self.remote(key, change.new.as_deref());
        old
    }

    /// Lo que el navegador tenia guardado al cargar un documento, sin pisar lo que aun no sabe.
    pub(crate) fn load(&mut self, stored: Vec<(String, String)>) {
        let mine: Vec<(String, Option<String>)> = self.pending.keys().map(|k| (k.clone(), self.items.get(k).cloned())).collect();
        self.items = if self.clearing.is_some() { BTreeMap::new() } else { stored.into_iter().collect() };
        self.count();
        for (key, value) in mine {
            self.put(&key, value.as_deref());
        }
    }

    fn count(&mut self) {
        self.bytes = self.items.iter().map(|(k, v)| k.len() + v.len()).sum();
    }
}

pub(crate) type Shared = Rc<RefCell<Area>>;

/// Por pestana (`None`: `localStorage`), particion y origen.
type Areas = HashMap<(Option<PageId>, String, String), Weak<RefCell<Area>>>;

thread_local! {
    static AREAS: RefCell<Areas> = RefCell::default();
    static NUMBER: Cell<RequestId> = const { Cell::new(0) };
    /// Bytes que quedan por mandar y cuando se repuso.
    static BUDGET: Cell<(f64, Option<Instant>)> = const { Cell::new((0.0, None)) };
}

/// El `localStorage` de `origin` para un documento que carga, con lo que el navegador tiene guardado.
/// Un marco de terceros con las cookies bloqueadas (`third_party`) tiene otra particion.
pub(crate) fn open(origin: &str, third_party: bool, stored: Vec<(String, String)>) -> Shared {
    opened((None, if third_party { "3p".into() } else { String::new() }, origin.to_string()), stored)
}

/// El `sessionStorage` de la pestana `tab` para `origin` y `partition` (ver `SessionStorageView`).
pub(crate) fn open_session(tab: PageId, partition: String, origin: &str, stored: Vec<(String, String)>) -> Shared {
    opened((Some(tab), partition, origin.to_string()), stored)
}

fn opened(key: (Option<PageId>, String, String), stored: Vec<(String, String)>) -> Shared {
    AREAS.with_borrow_mut(|areas| {
        areas.retain(|_, a| a.strong_count() > 0);
        let area = areas.get(&key).and_then(Weak::upgrade).unwrap_or_default();
        area.borrow_mut().load(stored);
        areas.insert(key, Rc::downgrade(&area));
        area
    })
}

/// Lo que `op`, de un script, hace en una copia: lo que se le contesta y, si cambio algo, lo que hay
/// que contar.
pub(crate) fn run(
    items: &mut BTreeMap<String, String>,
    bytes: &mut usize,
    op: e::StorageOp<'_>,
) -> Result<(e::StorageReply, Option<StorageOp>), e::StorageError> {
    let done = e::StorageReply::Done;
    let change = match op {
        e::StorageOp::Get(k) => return Ok((e::StorageReply::Value(items.get(k).cloned()), None)),
        e::StorageOp::Keys => return Ok((e::StorageReply::Keys(items.keys().cloned().collect()), None)),
        e::StorageOp::Set(k, v) => {
            let old = items.get(k).map_or(0, |o| k.len() + o.len());
            let new = *bytes - old + k.len() + v.len();
            if new > QUOTA {
                return Err(e::StorageError::Quota);
            }
            if items.get(k).map(String::as_str) == Some(v) {
                return Ok((done, None));
            }
            items.insert(k.to_string(), v.to_string());
            *bytes = new;
            StorageOp::Set { key: k.to_string(), value: v.to_string() }
        }
        e::StorageOp::Remove(k) => {
            let Some(v) = items.remove(k) else { return Ok((done, None)) };
            *bytes -= k.len() + v.len();
            StorageOp::Remove { key: k.to_string() }
        }
        e::StorageOp::Clear => {
            if items.is_empty() {
                return Ok((done, None));
            }
            items.clear();
            *bytes = 0;
            StorageOp::Clear {}
        }
    };
    Ok((done, Some(change)))
}

/// Aplica un cambio a la copia con la que un documento que aun carga va a empezar.
pub(crate) fn patch(items: &mut Vec<(String, String)>, change: &StorageChange) {
    let key = change.key.as_deref();
    items.retain(|i| key.is_some_and(|k| i.0 != k));
    if let (Some(k), Some(v)) = (key, &change.new) {
        items.push((k.to_string(), v.clone()));
    }
}

/// La escritura `n` ya esta contestada, o no va a salir. No puede llamarse con un area prestada.
pub(crate) fn settle(n: RequestId) {
    // Al acabar el hilo ya no hay areas.
    let _ = AREAS.try_with(|areas| {
        for area in areas.borrow().values().filter_map(Weak::upgrade) {
            area.borrow_mut().settle(n);
        }
    });
}

/// Gasta `len` bytes del cupo del proceso si no lo deja por debajo de `-debt`.
pub(crate) fn spend(len: usize, debt: u32, now: Instant) -> bool {
    if len == 0 {
        return true;
    }
    let (left, at) = BUDGET.get();
    let left = match at {
        Some(at) => (left + now.saturating_duration_since(at).as_secs_f64() * f64::from(BYTE_RATE)).min(f64::from(BYTE_BURST)),
        None => f64::from(BYTE_BURST),
    };
    let after = left - len as f64;
    let ok = after >= -f64::from(debt);
    BUDGET.set((if ok { after } else { left }, Some(now)));
    ok
}

/// Una escritura que aun no salio. Si se descarta sin salir, deja de mandar sobre
/// lo que llegue.
pub(crate) struct Write {
    pub(crate) n: RequestId,
    pub(crate) op: StorageOp,
    pub(crate) sent: Cell<bool>,
}

impl Write {
    /// Numera `op`, que acaba de aplicarse en `area`.
    pub(crate) fn new(area: &Shared, op: StorageOp) -> Write {
        let n = NUMBER.get().checked_add(1).unwrap_or(1);
        NUMBER.set(n);
        let key = match &op {
            StorageOp::Set { key, .. } | StorageOp::Remove { key } => Some(key.as_str()),
            _ => None,
        };
        area.borrow_mut().wrote(n, key);
        Write { n, op, sent: Cell::new(false) }
    }
}

impl Drop for Write {
    fn drop(&mut self) {
        if !self.sent.get() {
            settle(self.n);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(a: &Shared) -> Vec<(String, String)> {
        let a = a.borrow();
        assert_eq!(a.bytes, a.items.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>(), "cuenta de bytes");
        a.items.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn set(a: &Shared, key: &str, value: &str) -> Write {
        a.borrow_mut().put(key, Some(value));
        Write::new(a, StorageOp::Set { key: key.into(), value: value.into() })
    }

    /// Lo escrito y sin contestar no lo pisa lo ajeno, que el navegador aplico antes; con dos
    /// escrituras de una clave, la contestacion de la primera no libera la segunda.
    #[test]
    fn unanswered_writes_win_until_the_last_one_is_answered() {
        let a = open("https://uno.test", false, pairs(&[("k", "0")]));
        let (first, second) = (set(&a, "k", "1"), set(&a, "k", "2"));
        a.borrow_mut().remote(Some("k"), Some("ajeno"));
        a.borrow_mut().remote(Some("j"), Some("de otro"));
        assert_eq!(items(&a), pairs(&[("j", "de otro"), ("k", "2")]));
        settle(first.n);
        a.borrow_mut().remote(Some("k"), Some("ajeno"));
        assert_eq!(items(&a)[1].1, "2", "la segunda sigue sin contestar");
        // La contestacion de la segunda, rechazada: trae lo que manda.
        settle(second.n);
        a.borrow_mut().remote(Some("k"), Some("del navegador"));
        assert_eq!(items(&a)[1].1, "del navegador");
    }

    /// Un `clear` sin contestar ignora lo ajeno; lo escrito despues sobrevive a un borrado ajeno y a
    /// la copia de un documento que carga; una escritura que no sale deja de mandar.
    #[test]
    fn clears_loads_and_discarded_writes() {
        let a = open("https://dos.test", false, pairs(&[("k", "0")]));
        a.borrow_mut().items.clear();
        a.borrow_mut().count();
        let clear = Write::new(&a, StorageOp::Clear {});
        a.borrow_mut().remote(Some("x"), Some("antes del clear"));
        assert_eq!(items(&a), []);
        let after = set(&a, "k", "1");
        let same = open("https://dos.test", false, pairs(&[("viejo", "v")]));
        assert_eq!(items(&same), pairs(&[("k", "1")]));
        clear.sent.set(true);
        settle(clear.n);
        a.borrow_mut().remote(None, None);
        assert_eq!(items(&a), pairs(&[("k", "1")]));
        let _ = open("https://dos.test", false, pairs(&[("j", "2")]));
        assert_eq!(items(&a), pairs(&[("j", "2"), ("k", "1")]));
        drop(after);
        a.borrow_mut().remote(Some("k"), Some("ajeno"));
        assert_eq!(items(&a)[1].1, "ajeno");
    }

    /// El cupo de bytes deja salir una rafaga y luego frena, salvo lo que tiene que adelantarse.
    #[test]
    fn bytes_have_a_budget_with_a_bounded_debt() {
        let (now, burst, debt) = (Instant::now(), BYTE_BURST as usize, BYTE_DEBT as usize);
        assert!(spend(burst, 0, now));
        assert!(!spend(1, 0, now));
        assert!(spend(0, 0, now));
        assert!(spend(debt / 2, BYTE_DEBT, now));
        assert!(!spend(debt, BYTE_DEBT, now));
        // Un segundo despues se ha repuesto lo de un segundo, no mas.
        let later = now + std::time::Duration::from_secs(1);
        assert!(!spend(BYTE_RATE as usize, 0, later), "antes hay que pagar la deuda");
        assert!(spend(BYTE_RATE as usize, BYTE_DEBT, later));
    }
}
