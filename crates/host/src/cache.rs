//! Cache Storage del navegador: un motor `rsm_cache` por perfil (el normal, en disco y sellado con
//! DPAPI con su propia entropia; el de incognito, solo en memoria) y la corriente de cada documento
//! o worker de los renderers.
//!
//! El renderer elige los numeros de sus peticiones, pero no su particion: la pone el navegador a
//! partir de lo que sabe del documento. Lo que el motor da por violacion expulsa al renderer.

use rsm_cache::{DiskStore, Engine};
use rsm_idb::disk::Cipher;
use rsm_idb::tlv::{Stream, frame};
use rsm_idb::{Client, OriginKey};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Entropia de DPAPI de Cache Storage (distinta de la de IndexedDB).
const E_CACHE: &[u8] = b"rsmium-cache-storage-v1";
/// Cada cuanto se guardan los indices cambiados (los cuerpos van a disco al momento).
const FLUSH_EVERY: Duration = Duration::from_secs(1);
/// Bytes de un elemento a medias por cliente (una entrada grande que llega troceada).
const MAX_PARTIAL: usize = rsm_cache_wire::MAX_BODY + (2 << 20);

struct Dpapi;
impl Cipher for Dpapi {
    fn seal(&self, plain: &[u8]) -> Option<Vec<u8>> {
        rsm_sys::crypto::protect(plain, E_CACHE).ok()
    }
    fn open(&self, sealed: &[u8]) -> Option<Vec<u8>> {
        rsm_sys::crypto::unprotect(sealed, E_CACHE).ok()
    }
}

pub struct CacheHub {
    normal: Engine,
    incognito: Engine,
    /// Corriente de cada cliente y la particion que se le fijo al empezar.
    streams: HashMap<(bool, Client), (Stream, OriginKey)>,
    out: Vec<(Client, Vec<u8>)>,
    last_flush: Instant,
}

impl Default for CacheHub {
    fn default() -> Self {
        CacheHub::new()
    }
}

impl CacheHub {
    /// Los dos perfiles en memoria (hasta que se abra el del disco).
    pub fn new() -> CacheHub {
        CacheHub { normal: Engine::new(), incognito: Engine::new(), streams: HashMap::new(), out: Vec::new(), last_flush: Instant::now() }
    }

    /// El perfil normal pasa a guardar en `dir` (sellado si `encrypt`).
    pub fn open_profile(&mut self, dir: &Path, encrypt: bool) {
        let cipher: Option<Arc<dyn Cipher>> = if encrypt { Some(Arc::new(Dpapi)) } else { None };
        self.normal = Engine::with_store(Box::new(DiskStore::open(dir, cipher)));
    }

    fn of(&mut self, incognito: bool) -> &mut Engine {
        if incognito { &mut self.incognito } else { &mut self.normal }
    }

    /// Trozo de la corriente de un cliente. `Err`: violacion del protocolo.
    pub fn receive(&mut self, incognito: bool, client: Client, part: &OriginKey, data: &[u8]) -> Result<(), String> {
        let (st, fixed) = self.streams.entry((incognito, client)).or_insert_with(|| (Stream::default(), part.clone()));
        if st.pending() + data.len() > MAX_PARTIAL {
            return Err("Cache Storage: elemento demasiado grande".into());
        }
        let frames = st.push(data).map_err(|_| "Cache Storage: corriente mal formada".to_string())?;
        let part = fixed.clone();
        for f in frames {
            let reply = self.of(incognito).handle(client, &part, &f).map_err(|e| format!("Cache Storage: {}", e.0))?;
            if let Some(r) = reply {
                let mut bytes = Vec::new();
                frame(&r, &mut bytes);
                self.out.push((client, bytes));
            }
        }
        Ok(())
    }

    /// Respuestas pendientes, ya troceadas en mensajes para cada cliente.
    pub fn messages(&mut self) -> Vec<(Client, rsm_protocol::ToRenderer)> {
        let mut v = Vec::new();
        for (c, bytes) in std::mem::take(&mut self.out) {
            for chunk in bytes.chunks(rsm_protocol::limits::MAX_CACHE_CHUNK) {
                v.push((c, rsm_protocol::ToRenderer::Cache { page: c.page, doc: c.doc, ctx: c.ctx, data: rsm_protocol::Bytes(chunk.to_vec()) }));
            }
        }
        v
    }

    pub fn has_out(&self) -> bool {
        !self.out.is_empty()
    }

    /// Los clientes que cumplen `pred` ya no existen: se sueltan sus caches abiertas.
    pub fn gone(&mut self, pred: impl Fn(&Client) -> bool) {
        self.streams.retain(|(_, c), _| !pred(c));
        self.out.retain(|(c, _)| !pred(c));
        self.normal.clients_gone(&pred);
        self.incognito.clients_gone(&pred);
    }

    /// Borra los datos de las particiones de un perfil que cumplen `pred` (particion, origen,
    /// ultimo cambio en segundos desde 1970).
    pub fn clear(&mut self, incognito: bool, pred: impl Fn(&str, &str, i64) -> bool) {
        self.of(incognito).clear(pred);
    }

    /// Los indices cambiados van a disco como mucho cada [`FLUSH_EVERY`].
    pub fn tick(&mut self) {
        if self.normal.dirty() && self.last_flush.elapsed() >= FLUSH_EVERY {
            self.flush();
        }
    }

    pub fn flush(&mut self) {
        self.last_flush = Instant::now();
        self.normal.flush();
    }

    /// Bytes de Cache Storage cargados en memoria.
    pub fn memory(&self) -> u64 {
        self.normal.memory() + self.incognito.memory()
    }
}
