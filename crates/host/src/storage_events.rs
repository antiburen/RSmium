//! `localStorage` entre procesos. El navegador pone en orden las escrituras de todos los documentos
//! de un area (particion y origen, de un perfil) y cuenta cada cambio a los procesos que la tienen.
//! A quien escribe se le contesta siempre, con el numero de su escritura; a los demas, solo si algo
//! cambio. Todo va en orden con los documentos: lo que un proceso oye despues del contexto de uno es
//! posterior a la copia con la que este empieza.

use crate::frames::storage_access::storage_partition;
use crate::host::{MessageQuota, Processes};
use crate::storage::LocalStorage;
use rsm_protocol::wire::MAX_LIST;
use rsm_protocol::{DocumentId, PageId, RequestId, StorageChange, StorageOp, ToBrowser, ToRenderer};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

/// Bytes de escrituras de `localStorage` y `sessionStorage` que un renderer puede mandar de golpe, y
/// por segundo. El renderer se frena en 32 MiB y 8 MiB/s, con otros 32 de deuda cuando lo escrito
/// tiene que salir antes que una peticion: quien cumple no llega nunca a esto.
pub(crate) const STORAGE_BURST: u32 = 128 << 20;
const STORAGE_RATE: u32 = 16 << 20;

/// Bytes de clave y valores que un mensaje lleva con el valor anterior incluido; con mas, quien
/// lo recibe usa el que tenia.
const WITH_OLD: usize = 7 << 20;

/// Un documento que escribe en su area.
pub(crate) struct Writer {
    pub doc: DocumentId,
    pub store: Arc<LocalStorage>,
    pub partition: String,
    pub origin: String,
    pub url: String,
}

/// Si `op` cambia el area (lo demas son lecturas).
pub(crate) fn is_write(op: &StorageOp) -> bool {
    matches!(op, StorageOp::Set { .. } | StorageOp::Remove { .. } | StorageOp::Clear {})
}

impl MessageQuota {
    /// Cobra los bytes de `m`, leido del canal en `at`, si es de almacenamiento.
    pub(crate) fn storage(&mut self, m: &ToBrowser, bytes: usize, at: Instant) -> bool {
        !matches!(m, ToBrowser::Storage { .. } | ToBrowser::SessionStorage { .. }) || self.spend(bytes as f64, at, STORAGE_BURST, STORAGE_RATE)
    }
}

impl Processes {
    /// La escritura `request` que `host` manda en nombre del documento actual de `page`.
    pub(crate) fn storage_message(&mut self, host: u32, page: PageId, request: RequestId, op: &StorageOp) {
        let from = self.storage_writer(page);
        self.storage_write(host, from, request, op);
    }

    /// La escritura `request` que `host` manda en nombre de `from`; con `None`, la de un documento
    /// que ya no puede escribir: se contesta sin aplicarla.
    pub(crate) fn storage_write(&mut self, host: u32, from: Option<Writer>, request: RequestId, op: &StorageOp) {
        // Un borrado anterior se cuenta antes que lo que venga despues de el.
        self.storage_cleared();
        let Some(from) = from else {
            if request != 0 {
                self.send_change(host, &[], StorageChange { write: request, ..StorageChange::default() });
            }
            return;
        };
        let key = match op {
            StorageOp::Set { key, .. } | StorageOp::Remove { key } => Some(key.clone()),
            _ => None,
        };
        let done = from.store.write(&from.partition, &from.origin, op);
        let mut change =
            StorageChange { write: 0, writer: 0, key, old: done.old, old_omitted: false, new: done.new, url: from.url.clone(), event: done.changed };
        let len = |s: &Option<String>| s.as_ref().map_or(0, String::len);
        if len(&change.key) + len(&change.old) + len(&change.new) > WITH_OLD {
            (change.old, change.old_omitted) = (None, true);
        }
        let mut to = self.area_documents(&from.store, &from.partition, &from.origin);
        let docs = to.remove(&host).unwrap_or_default();
        self.send_change(host, &docs, StorageChange { write: request, writer: from.doc, ..change.clone() });
        if change.event {
            for (other, docs) in to {
                self.send_change(other, &docs, change.clone());
            }
        }
    }

    /// Un mensaje de un documento que ya se fue, con lo que `writer` dice que aun puede escribir.
    pub(crate) fn late_storage(&mut self, host: u32, writer: Option<Writer>, m: &ToBrowser) {
        if let ToBrowser::Storage { request, op, .. } = m
            && is_write(op)
        {
            self.storage_write(host, writer, *request, op);
        }
    }

    /// Quien escribe con el documento que `page` tiene ahora; `None` si no tiene `localStorage`.
    fn storage_writer(&self, page: PageId) -> Option<Writer> {
        let p = self.pages.get(&page)?;
        let c = p.ctx.as_ref().filter(|c| !c.origin.is_opaque() && !p.data_blocked)?;
        Some(Writer {
            doc: p.doc,
            store: p.net.storage.clone(),
            partition: storage_partition(c, &p.net),
            origin: c.origin.serialize(),
            url: c.url.as_str().to_string(),
        })
    }

    /// Cuenta lo que el usuario haya borrado desde la ultima vez: las copias se vacian, sin evento.
    pub(crate) fn storage_cleared(&mut self) {
        let mut stores: Vec<Arc<LocalStorage>> = Vec::new();
        for p in self.pages.values() {
            if !stores.iter().any(|s| Arc::ptr_eq(s, &p.net.storage)) {
                stores.push(p.net.storage.clone());
            }
        }
        for store in stores {
            for (partition, origin) in store.take_cleared() {
                for (host, docs) in self.area_documents(&store, &partition, &origin) {
                    self.send_change(host, &docs, StorageChange::default());
                }
            }
        }
    }

    /// Los documentos que tienen el area, por renderer.
    fn area_documents(&self, store: &Arc<LocalStorage>, partition: &str, origin: &str) -> BTreeMap<u32, Vec<(PageId, DocumentId)>> {
        let mut to: BTreeMap<u32, Vec<(PageId, DocumentId)>> = BTreeMap::new();
        for (&page, p) in &self.pages {
            let Some(c) = p.ctx.as_ref().filter(|_| !p.data_blocked && Arc::ptr_eq(&p.net.storage, store)) else { continue };
            if !c.origin.is_opaque() && c.origin.serialize() == origin && storage_partition(c, &p.net) == partition {
                to.entry(p.host).or_default().push((page, p.doc));
            }
        }
        to
    }

    fn send_change(&mut self, host: u32, docs: &[(PageId, DocumentId)], change: StorageChange) {
        let mut chunks = docs.chunks(MAX_LIST);
        let mut to = chunks.next().unwrap_or_default();
        loop {
            let _ = self.send(host, ToRenderer::StorageChanged { to: to.to_vec(), change: Box::new(change.clone()) });
            match chunks.next() {
                Some(more) => to = more,
                None => break,
            }
        }
    }
}
