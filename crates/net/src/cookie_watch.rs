//! Quien quiere saber que las cookies de un sitio ya no son las que leyo. Cada aviso vale una vez:
//! quien vuelva a leer se apunta de nuevo, asi que nadie recibe mas avisos que lecturas pide.
//!
//! Un aviso solo debe encolar algo: se da con este registro (y puede que con el almacen de cookies)
//! tomado, para que nadie lea lo nuevo y lo cuente antes de que el aviso haya salido.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

type Tell = Box<dyn Fn() + Send>;

#[derive(Default)]
pub(crate) struct Watchers {
    /// Por sitio registrable, y en cada uno por quien se apunto.
    waiting: Mutex<HashMap<String, HashMap<u64, Tell>>>,
    /// Los de los almacenes que heredan las reglas de este: un cambio de reglas tambien es suyo.
    heirs: Mutex<Vec<Weak<Watchers>>>,
}

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Watchers {
    pub(crate) fn add(&self, site: String, who: u64, tell: Tell) {
        guard(&self.waiting).entry(site).or_default().insert(who, tell);
    }

    pub(crate) fn remove(&self, who: u64) {
        guard(&self.waiting).retain(|_, list| {
            list.remove(&who);
            !list.is_empty()
        });
    }

    /// Cambiaron las cookies de `site`.
    pub(crate) fn changed(&self, site: &str) {
        let mut waiting = guard(&self.waiting);
        if let Some(list) = waiting.remove(site) {
            list.values().for_each(|tell| tell());
        }
    }

    /// Pudo cambiar lo de cualquier sitio.
    pub(crate) fn all_changed(&self) {
        let mut waiting = guard(&self.waiting);
        waiting.drain().for_each(|(_, list)| list.values().for_each(|tell| tell()));
    }

    /// Cambiaron las reglas: aqui y en quien las hereda.
    pub(crate) fn rules_changed(&self) {
        self.all_changed();
        guard(&self.heirs).retain(|h| h.upgrade().inspect(|h| h.all_changed()).is_some());
    }

    pub(crate) fn inherited_by(&self, heir: &Arc<Watchers>) {
        guard(&self.heirs).push(Arc::downgrade(heir));
    }
}

impl std::fmt::Debug for Watchers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watchers").field("sites", &guard(&self.waiting).len()).finish()
    }
}
