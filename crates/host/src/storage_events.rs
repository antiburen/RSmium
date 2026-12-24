//! `localStorage` y `sessionStorage` entre procesos. El navegador pone en orden las escrituras de
//! todos los documentos de un area (particion y origen, de un perfil o de una pestana) y cuenta cada
//! cambio a los procesos que la tienen.
//! A quien escribe se le contesta siempre, con el numero de su escritura; a los demas, solo si algo
//! cambio. Todo va en orden con los documentos: lo que un proceso oye despues del contexto de uno es
//! posterior a la copia con la que este empieza. Lo que se cuenta a otros procesos lo paga quien
//! escribe mientras espera (ver `delivery`).

use crate::delivery::Payer;
use crate::frames::storage_access::storage_partition;
use crate::host::{DocContext, Frozen, MessageQuota, PageState, Processes};
use crate::storage::LocalStorage;
use rsm_protocol::wire::MAX_LIST;
use rsm_protocol::{DocumentId, PageId, RequestId, SessionStorageView, StorageChange, StorageItems, StorageOp, ToBrowser, ToRenderer};
use rsm_url::Site;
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
    /// Escribe en el `sessionStorage` de su pestana.
    pub session: bool,
}

/// Si `op` cambia el area (lo demas son lecturas).
pub(crate) fn is_write(op: &StorageOp) -> bool {
    matches!(op, StorageOp::Set { .. } | StorageOp::Remove { .. } | StorageOp::Clear {})
}

/// Particion del `sessionStorage` de un marco de otro sitio que su pestana: no comparte el de los
/// documentos de ese origen que si son del sitio de arriba. Los demas, vacia.
pub(crate) fn session_partition(framed: bool, c: &DocContext) -> String {
    if framed && Site::from_origin(&c.origin) != c.top_site { c.top_site.serialize() } else { String::new() }
}

impl PageState {
    /// El almacen del area de su documento (`session`: el de la pestana), su particion en el y el
    /// documento. `None`: no tiene.
    pub(crate) fn area_of(&self, session: bool) -> Option<(&Arc<LocalStorage>, String, &DocContext)> {
        let c = self.ctx.as_ref().filter(|c| !c.origin.is_opaque() && !self.data_blocked)?;
        if session {
            Some((self.session_storage.as_ref()?, session_partition(self.tree.link.is_some(), c), c))
        } else {
            Some((&self.net.storage, storage_partition(c, &self.net), c))
        }
    }

    /// El `sessionStorage` que ve su documento.
    pub(crate) fn session_area(&self) -> Option<StorageItems> {
        let (store, partition, c) = self.area_of(true)?;
        Some(store.area(&partition, &c.origin.serialize()))
    }

    /// Lo que va en el contexto de su documento.
    pub(crate) fn session_view(&self) -> Option<SessionStorageView> {
        let (store, partition, c) = self.area_of(true)?;
        let items = store.area(&partition, &c.origin.serialize());
        Some(SessionStorageView { kept: true, partition, items })
    }
}

impl MessageQuota {
    /// Cobra los bytes de `m`, leido del canal en `at`, si es de almacenamiento.
    pub(crate) fn storage(&mut self, m: &ToBrowser, bytes: usize, at: Instant) -> bool {
        !matches!(m, ToBrowser::Storage { .. } | ToBrowser::SessionStorage { .. }) || self.spend(bytes as f64, at, STORAGE_BURST, STORAGE_RATE)
    }
}

impl Processes {
    /// La escritura `request` que `host` manda en nombre del documento actual de `page`.
    pub(crate) fn storage_message(&mut self, host: u32, page: PageId, session: bool, request: RequestId, op: &StorageOp) {
        if is_write(op) {
            let from = self.storage_writer(page, session);
            self.storage_write(host, from, request, op);
        }
    }

    /// La escritura `request` que `host` manda en nombre de `from`; con `None`, la de un documento
    /// que ya no puede escribir: se contesta sin aplicarla.
    pub(crate) fn storage_write(&mut self, host: u32, from: Option<Writer>, request: RequestId, op: &StorageOp) {
        // Un borrado anterior se cuenta antes que lo que venga despues de el.
        self.storage_cleared();
        let Some(from) = from else {
            if request != 0 {
                self.send_change(host, &[], StorageChange { write: request, ..StorageChange::default() }, Payer::Receiver(host));
            }
            return;
        };
        let key = match op {
            StorageOp::Set { key, .. } | StorageOp::Remove { key } => Some(key.clone()),
            _ => None,
        };
        let done = from.store.write(&from.partition, &from.origin, op);
        let mut change =
            StorageChange { key, old: done.old, new: done.new, url: from.url, event: done.changed, session: from.session, ..StorageChange::default() };
        let len = |s: &Option<String>| s.as_ref().map_or(0, String::len);
        if len(&change.key) + len(&change.old) + len(&change.new) > WITH_OLD {
            (change.old, change.old_omitted) = (None, true);
        }
        let mut to = self.area_documents(&from.store, &from.partition, &from.origin, from.session);
        let docs = to.remove(&host).unwrap_or_default();
        self.send_change(host, &docs, StorageChange { write: request, writer: from.doc, ..change.clone() }, Payer::Receiver(host));
        if done.changed {
            for (other, docs) in to {
                // Sin evento que dar (todos congelados), lo que espere se puede fundir con lo nuevo.
                let frozen = docs.iter().all(|(page, _)| self.pages.get(page).is_some_and(|p| p.frozen == Frozen::Yes));
                self.send_change(other, &docs, StorageChange { event: !frozen, ..change.clone() }, Payer::Sender(host));
            }
        }
    }

    /// Un mensaje de un documento que ya se fue, con lo que `writer` dice que aun puede escribir.
    pub(crate) fn late_storage(&mut self, host: u32, writer: Option<Writer>, m: &ToBrowser) {
        if let ToBrowser::Storage { request, op, .. } | ToBrowser::SessionStorage { request, op, .. } = m
            && is_write(op)
        {
            self.storage_write(host, writer, *request, op);
        }
    }

    /// Quien escribe con el documento que `page` tiene ahora; `None` si no tiene `localStorage`.
    fn storage_writer(&self, page: PageId, session: bool) -> Option<Writer> {
        let p = self.pages.get(&page)?;
        let (store, partition, c) = p.area_of(session)?;
        Some(Writer { doc: p.doc, store: store.clone(), partition, origin: c.origin.serialize(), url: c.url.as_str().to_string(), session })
    }

    /// Cuenta lo que el usuario haya borrado desde la ultima vez: las copias se vacian, sin evento.
    pub(crate) fn storage_cleared(&mut self) {
        let mut stores: Vec<(Arc<LocalStorage>, bool)> = Vec::new();
        for p in self.pages.values() {
            for (store, session) in [(Some(&p.net.storage), false), (p.session_storage.as_ref(), true)] {
                if let Some(store) = store
                    && !stores.iter().any(|(s, _)| Arc::ptr_eq(s, store))
                {
                    stores.push((store.clone(), session));
                }
            }
        }
        for (store, session) in stores {
            for (partition, origin) in store.take_cleared() {
                for (host, docs) in self.area_documents(&store, &partition, &origin, session) {
                    self.send_change(host, &docs, StorageChange { session, ..StorageChange::default() }, Payer::Receiver(host));
                }
            }
        }
    }

    /// Los documentos que tienen el area, por renderer.
    fn area_documents(&self, store: &Arc<LocalStorage>, partition: &str, origin: &str, session: bool) -> BTreeMap<u32, Vec<(PageId, DocumentId)>> {
        let mut to: BTreeMap<u32, Vec<(PageId, DocumentId)>> = BTreeMap::new();
        for (&page, p) in &self.pages {
            let Some((mine, part, c)) = p.area_of(session) else { continue };
            if Arc::ptr_eq(mine, store) && part == partition && c.origin.serialize() == origin {
                to.entry(p.host).or_default().push((page, p.doc));
            }
        }
        to
    }

    fn send_change(&mut self, host: u32, docs: &[(PageId, DocumentId)], change: StorageChange, payer: Payer) {
        let mut chunks = docs.chunks(MAX_LIST);
        let mut to = chunks.next().unwrap_or_default();
        loop {
            let message = ToRenderer::StorageChanged { to: to.to_vec(), change: Box::new(change.clone()) };
            // Si quien escribe ya no puede pagar (y se va a expulsar), la copia no se pierde: espera
            // a cargo de quien la recibe, sin culparle.
            let _ = self.deliver(host, &message, payer) || self.deliver(host, &message, Payer::Receiver(host));
            match chunks.next() {
                Some(more) => to = more,
                None => break,
            }
        }
    }
}
