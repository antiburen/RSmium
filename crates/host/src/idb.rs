//! IndexedDB del navegador: un motor `rsm_idb` por perfil (el normal, en disco y cifrado con
//! DPAPI como el resto del perfil; el de incognito, solo en memoria) y la corriente de cada
//! documento o worker de los renderers.
//!
//! El renderer elige identificadores de conexiones, transacciones y peticiones, pero no su
//! particion ni su origen: los pone el navegador a partir de lo que sabe del documento. Lo que
//! el motor da por violacion del protocolo expulsa al renderer.

use crate::cache::SharedUsage;
use rsm_idb::disk::{Cipher, Disk};
use rsm_idb::tlv::Stream;
use rsm_idb::{Backend, Client, OriginKey};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Entropia de DPAPI de los archivos de IndexedDB.
const E_IDB: &[u8] = b"rsmium-indexeddb-v1";
/// Cada cuanto se escribe en disco lo confirmado (durabilidad relajada, como Chrome).
const FLUSH_EVERY: Duration = Duration::from_secs(1);
/// Bytes a medias por renderer, sumando todos sus documentos y workers (un valor grande que llega
/// troceado): el limite es del proceso, no de cada `ctx`, que elige el renderer.
const MAX_PARTIAL: usize = rsm_idb::tlv::MAX_FRAME + 8;
/// Corrientes abiertas por renderer como mucho (documentos y workers).
const MAX_STREAMS: usize = 4096;
/// Bytes de respuestas sin entregar de un renderer a partir de los cuales no se ejecutan mas
/// lecturas suyas (esperan en su transaccion).
const MAX_HOST_OUT: usize = 32 << 20;
/// Lo que no son lecturas (avisos, listas de bases) no se puede retener: un renderer que acumule
/// esto sin recogerlo se expulsa. Sin leer, las lecturas se paran mucho antes.
const MAX_UNSENT: usize = 512 << 20;

/// Servidor de un origen o sitio serializado (`https://a.example:8080` -> `a.example`).
pub fn host_of(origin: &str) -> &str {
    let rest = origin.split_once("://").map_or(origin, |x| x.1);
    let rest = rest.split('/').next().unwrap_or("");
    if let Some(r) = rest.strip_prefix('[') {
        return r.split(']').next().unwrap_or("");
    }
    rest.rsplit_once(':').map_or(rest, |x| x.0)
}

struct Dpapi;
impl Cipher for Dpapi {
    fn seal(&self, plain: &[u8]) -> Option<Vec<u8>> {
        rsm_sys::crypto::protect(plain, E_IDB).ok()
    }
    fn open(&self, sealed: &[u8]) -> Option<Vec<u8>> {
        rsm_sys::crypto::unprotect(sealed, E_IDB).ok()
    }
    fn lost(&self, path: &Path, data: &[u8]) -> bool {
        rsm_sys::replace::lost(path, data)
    }
    fn found(&self, path: &Path) {
        rsm_sys::replace::found(path);
    }
}

fn backend() -> Backend {
    let mut b = Backend::new(rsm_webapi::idb_extractor());
    b.set_injector(rsm_webapi::idb_injector());
    b
}

pub struct IdbHub {
    normal: Backend,
    incognito: Backend,
    /// Uso compartido con Cache Storage de cada perfil (normal, incognito).
    usage: [SharedUsage; 2],
    /// Corriente de cada cliente y la particion y el origen que se le fijaron al empezar (si el
    /// usuario cambia una excepcion, el documento sigue con los suyos hasta que se va).
    streams: HashMap<(bool, Client), (Stream, OriginKey)>,
    last_flush: Instant,
    /// [`MAX_UNSENT`], salvo en pruebas.
    max_unsent: usize,
}

impl Default for IdbHub {
    fn default() -> Self {
        IdbHub::new()
    }
}

impl IdbHub {
    /// Los dos perfiles en memoria (hasta que se abra el del disco).
    pub fn new() -> IdbHub {
        IdbHub::with_usage(SharedUsage::default(), SharedUsage::default())
    }

    /// Con el uso compartido con Cache Storage de cada perfil: lo de una API cuenta en la cuota
    /// del sitio de la otra.
    pub fn with_usage(normal: SharedUsage, incognito: SharedUsage) -> IdbHub {
        let mut h = IdbHub {
            normal: backend(),
            incognito: backend(),
            usage: [normal, incognito],
            streams: HashMap::new(),
            last_flush: Instant::now(),
            max_unsent: MAX_UNSENT,
        };
        h.share(false);
        h.share(true);
        h
    }

    /// Respuestas sin recoger de un renderer a partir de las que se le expulsa.
    pub(crate) fn max_unsent(&self) -> usize {
        self.max_unsent
    }

    /// Baja [`IdbHub::max_unsent`] (pruebas).
    #[doc(hidden)]
    pub fn set_max_unsent(&mut self, bytes: usize) {
        self.max_unsent = bytes;
    }

    /// Conecta un motor con el uso compartido de su perfil.
    fn share(&mut self, incognito: bool) {
        let u = self.usage[incognito as usize].clone();
        let b = self.of(incognito);
        b.set_output_limit(MAX_HOST_OUT);
        let cache = u.clone();
        b.set_other_usage(Box::new(move |k: &OriginKey| cache.cache_of_site(&k.1) + cache.sw_of_site(&rsm_cache::site_of(&k.1))));
        u.replace_idb(b.usages());
    }

    /// El perfil normal pasa a guardar en `dir` (cifrado si `encrypt`).
    pub fn open_profile(&mut self, dir: &Path, encrypt: bool) {
        let cipher: Option<Arc<dyn Cipher>> = if encrypt { Some(Arc::new(Dpapi)) } else { None };
        let mut b = Backend::with_disk(rsm_webapi::idb_extractor(), Disk::open(dir, cipher));
        b.set_injector(rsm_webapi::idb_injector());
        self.normal = b;
        self.share(false);
    }

    /// Se cerro la ultima ventana de incognito: todo lo suyo se olvida.
    pub fn forget_incognito(&mut self) {
        self.streams.retain(|(inc, _), _| !inc);
        self.incognito = backend();
        self.share(true);
    }

    fn of(&mut self, incognito: bool) -> &mut Backend {
        if incognito { &mut self.incognito } else { &mut self.normal }
    }

    /// Trozo de la corriente de un cliente. `Err`: violacion del protocolo.
    pub fn receive(&mut self, incognito: bool, client: Client, origin: &OriginKey, data: &[u8]) -> Result<(), String> {
        let mine = self.streams.keys().filter(|(_, c)| c.host == client.host);
        let (count, pending) = mine.fold((0usize, 0usize), |(n, p), k| (n + 1, p + self.streams.get(k).map_or(0, |s| s.0.pending())));
        if !self.streams.contains_key(&(incognito, client)) && count >= MAX_STREAMS {
            return Err("IndexedDB: demasiadas corrientes".into());
        }
        if pending + data.len() > MAX_PARTIAL {
            return Err("IndexedDB: elemento demasiado grande".into());
        }
        let (st, fixed) = self.streams.entry((incognito, client)).or_insert_with(|| (Stream::default(), origin.clone()));
        let frames = st.push(data).map_err(|_| "IndexedDB: corriente mal formada".to_string())?;
        let origin = fixed.clone();
        let b = self.of(incognito);
        for f in frames {
            b.handle(client, &origin, f).map_err(|e| format!("IndexedDB: {e}"))?;
        }
        let bytes = b.known_usage(&origin);
        self.usage[incognito as usize].set_idb(&origin, bytes);
        Ok(())
    }

    /// Respuestas y avisos pendientes de los dos perfiles.
    pub fn take_out(&mut self) -> Vec<(Client, Vec<u8>)> {
        let mut v = self.normal.take_out();
        v.extend(self.incognito.take_out());
        v
    }

    pub fn has_out(&self) -> bool {
        self.normal.has_out() || self.incognito.has_out()
    }

    /// Bytes de respuestas ya recogidas y aun sin entregar al renderer `host`.
    pub fn set_backlog(&mut self, host: u32, bytes: usize) {
        self.normal.set_backlog(host, bytes);
        self.incognito.set_backlog(host, bytes);
    }

    /// Hay lecturas retenidas que ya se pueden ejecutar.
    pub fn resumable(&self) -> bool {
        self.normal.resumable() || self.incognito.resumable()
    }

    /// Sigue con las lecturas retenidas de los renderers con margen. Devuelve las violaciones, por
    /// renderer.
    pub fn resume(&mut self) -> Vec<(u32, String)> {
        let mut bad = Vec::new();
        for incognito in [false, true] {
            let b = self.of(incognito);
            if !b.resumable() {
                continue;
            }
            bad.extend(b.resume().into_iter().map(|(c, e)| (c.host, format!("IndexedDB: {e}"))));
            // Detras de una lectura retenida pueden ir escrituras: el uso puede haber cambiado.
            let all = b.usages();
            self.usage[incognito as usize].replace_idb(all);
        }
        bad
    }

    /// Los clientes que cumplen `pred` ya no existen (documento descargado, pagina cerrada,
    /// renderer caido): se cierran sus conexiones y se abortan sus transacciones.
    pub fn gone(&mut self, pred: impl Fn(&Client) -> bool) {
        self.streams.retain(|(_, c), _| !pred(c));
        self.normal.clients_gone(&pred);
        self.incognito.clients_gone(&pred);
    }

    /// Borra los datos de los origenes de un perfil que cumplen `pred` (particion, origen,
    /// ultimo cambio en segundos desde 1970).
    pub fn clear(&mut self, incognito: bool, pred: impl Fn(&str, &str, i64) -> bool) {
        let b = self.of(incognito);
        b.clear(pred);
        b.flush();
        let all = b.usages();
        self.usage[incognito as usize].replace_idb(all);
    }

    /// Borra un origen de un perfil, tambien lo que no se pueda leer.
    pub fn forget(&mut self, incognito: bool, key: &(String, String)) {
        let b = self.of(incognito);
        b.forget(key);
        b.flush();
        let all = b.usages();
        self.usage[incognito as usize].replace_idb(all);
    }

    /// Lo confirmado va a disco como mucho cada [`FLUSH_EVERY`].
    pub fn tick(&mut self) {
        if self.normal.dirty() && self.last_flush.elapsed() >= FLUSH_EVERY {
            self.flush();
        }
    }

    pub fn flush(&mut self) {
        self.last_flush = Instant::now();
        self.normal.flush();
    }

    /// Bytes que ocupan los datos de IndexedDB cargados en memoria.
    pub fn memory(&self) -> u64 {
        self.normal.memory() + self.incognito.memory()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(host: u32, ctx: u32) -> Client {
        Client { host, page: 1, doc: 1, ctx }
    }

    fn origin() -> OriginKey {
        ("https://a.example".into(), "https://a.example".into())
    }

    /// Una lista de 32 MiB de NULL por la corriente de IndexedDB: violacion, sin reservar un
    /// elemento por byte.
    #[test]
    fn lista_enorme_es_violacion() {
        let mut hub = IdbHub::new();
        let n = 32 << 20;
        let mut item = vec![8u8];
        item.extend_from_slice(&(n as u32).to_le_bytes());
        item.resize(5 + n, 1);
        let mut data = (item.len() as u32).to_le_bytes().to_vec();
        data.extend_from_slice(&item);
        assert!(hub.receive(false, c(1, 0), &origin(), &data).is_err());
    }

    /// Los bytes a medias y las corrientes se cuentan por renderer, no por `ctx`: repartir un
    /// elemento grande entre muchos `ctx` no da mas memoria.
    #[test]
    fn limites_por_renderer() {
        let mut hub = IdbHub::new();
        // La cabecera de un elemento casi maximo y luego trozos en otros ctx.
        let partial = |len: usize| {
            let mut d = ((rsm_idb::tlv::MAX_FRAME - 1) as u32).to_le_bytes().to_vec();
            d.resize(len, 0);
            d
        };
        let chunk = MAX_PARTIAL / 4;
        let mut res = Ok(());
        for ctx in 0..8 {
            res = hub.receive(false, c(1, ctx), &origin(), &partial(chunk));
            if res.is_err() {
                break;
            }
        }
        assert!(res.is_err(), "un renderer no puede tener mas de MAX_PARTIAL a medias");
        // Otro renderer no se ve afectado.
        assert!(hub.receive(false, c(2, 0), &origin(), &partial(1024)).is_ok());
        // Corrientes por renderer.
        let mut hub = IdbHub::new();
        let mut last = Ok(());
        for ctx in 0..(MAX_STREAMS as u32 + 1) {
            last = hub.receive(false, c(3, ctx), &origin(), &[0, 0]);
            if last.is_err() {
                break;
            }
        }
        assert!(last.is_err(), "demasiadas corrientes");
    }

    /// La cuota de IndexedDB cuenta lo que Cache Storage usa del sitio, y lo que IndexedDB usa
    /// queda a la vista de Cache Storage.
    #[test]
    fn cuota_compartida_con_cache_storage() {
        use rsm_idb::engine::op::*;
        use rsm_idb::tlv::{Item, frame};
        let cache = SharedUsage::default();
        let mut hub = IdbHub::with_usage(cache.clone(), SharedUsage::default());
        hub.normal.set_quota(rsm_idb::Quota { per_origin: 10_000, total: 1 << 30 });
        let n = |x: u32| Item::Num(x as f64);
        let send = |hub: &mut IdbHub, items: Vec<Item>| {
            let mut b = Vec::new();
            frame(&Item::List(items), &mut b);
            hub.receive(false, c(1, 0), &origin(), &b).unwrap();
            let mut st = Stream::default();
            hub.take_out().into_iter().flat_map(|(_, b)| st.push(&b).unwrap()).collect::<Vec<Item>>()
        };
        send(&mut hub, vec![n(OPEN), n(1), Item::str("db"), n(1), n(1), n(1)]);
        send(&mut hub, vec![n(CREATE_STORE), n(1), n(1), Item::str("s"), Item::Null, Item::Bool(false)]);
        send(&mut hub, vec![n(COMMIT), n(1)]);
        send(&mut hub, vec![n(BEGIN), n(1), n(2), n(1), Item::List(vec![n(1)])]);
        let quota = |r: &[Item]| r.iter().any(|m| format!("{m:?}").contains(&format!("{:?}", Item::str("QuotaExceededError"))));
        // Cache Storage ya usa casi toda la cuota del sitio (desde un subdominio).
        cache.set_cache(&("https://a.example".into(), "https://www.a.example".into()), 9_000);
        let r = send(&mut hub, vec![n(PUT), n(2), n(10), n(1), n(1), Item::Bytes(vec![1; 2000]), Item::Bool(true)]);
        assert!(quota(&r), "{r:?}");
        let r = send(&mut hub, vec![n(PUT), n(2), n(11), n(1), n(2), Item::Bytes(vec![1; 100]), Item::Bool(true)]);
        assert!(!quota(&r), "{r:?}");
        assert!(cache.idb_of_site("https://a.example") >= 100);
        // Los scripts de service workers del sitio tambien cuentan.
        cache.set_cache(&("https://a.example".into(), "https://www.a.example".into()), 0);
        cache.set_sw(&("https://a.example".into(), "https://www.a.example".into()), 9_000);
        let r = send(&mut hub, vec![n(PUT), n(2), n(12), n(1), n(3), Item::Bytes(vec![1; 2000]), Item::Bool(true)]);
        assert!(quota(&r), "{r:?}");
        // Y a ellos les cuenta lo de las otras dos, en todo el sitio.
        let mine = ("https://a.example".into(), "https://a.example".into());
        let used = cache.idb_of_site("https://a.example") + 9_000;
        assert!(cache.sw_fits(&mine, 500, used + 500) && !cache.sw_fits(&mine, 501, used + 500));
    }

    /// Al cerrar la ultima ventana de incognito se olvida todo su IndexedDB.
    #[test]
    fn olvidar_incognito() {
        use rsm_idb::engine::op::*;
        use rsm_idb::tlv::{Item, frame};
        let mut hub = IdbHub::new();
        let n = |x: u32| Item::Num(x as f64);
        let mut b = Vec::new();
        frame(&Item::List(vec![n(OPEN), n(1), Item::str("db"), n(1), n(1), n(1)]), &mut b);
        hub.receive(true, c(1, 0), &origin(), &b).unwrap();
        assert!(!hub.incognito.usages().is_empty());
        hub.forget_incognito();
        assert!(hub.incognito.usages().is_empty());
        assert!(hub.streams.keys().all(|(inc, _)| !inc));
    }
}
