//! Las areas de `localStorage` de los documentos de este proceso. Los de un mismo origen, en
//! pestanas o en marcos, comparten la suya: lo que uno escribe los demas lo leen en el acto, como en
//! Chrome. El navegador pone en un mismo proceso a los que comparten particion; con los de otro no
//! hay aviso, y ven lo ajeno al cargar.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};

#[derive(Default)]
pub(crate) struct Area {
    pub(crate) items: BTreeMap<String, String>,
    pub(crate) bytes: usize,
}

pub(crate) type Shared = Rc<RefCell<Area>>;

type Areas = HashMap<(String, bool), Weak<RefCell<Area>>>;

thread_local! {
    /// Por origen y por si es un marco de terceros con las cookies bloqueadas (otra particion).
    static AREAS: RefCell<Areas> = RefCell::default();
}

/// El area de `origin` para un documento que carga. `stored`, lo que el navegador tiene guardado,
/// sustituye a lo que los demas tuvieran (pudo borrarse desde fuera).
pub(crate) fn open(origin: &str, third_party: bool, stored: Vec<(String, String)>) -> Shared {
    AREAS.with_borrow_mut(|areas| {
        areas.retain(|_, a| a.strong_count() > 0);
        let key = (origin.to_string(), third_party);
        let area = areas.get(&key).and_then(Weak::upgrade).unwrap_or_default();
        let bytes = stored.iter().map(|i| i.0.len() + i.1.len()).sum();
        *area.borrow_mut() = Area { items: stored.into_iter().collect(), bytes };
        areas.insert(key, Rc::downgrade(&area));
        area
    })
}
