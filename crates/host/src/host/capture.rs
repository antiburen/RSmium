//! Camara y microfono (`navigator.mediaDevices`) y lo decidido sobre los permisos de cada sitio.
//!
//! El navegador guarda por origen superior lo que el usuario decidio
//! ([`Processes::set_site_permissions`]) y a cada documento le manda solo lo que puede ver: en la
//! pestana, todo; en un marco, lo que la politica de permisos puede delegar. La lista de
//! dispositivos la da el proceso de captura, sin que este hilo la espere, y se filtra aqui: al
//! renderer no le llega el nombre ni el identificador de nada que su documento no pueda ensenar.

use super::Processes;
use rsm_capture::broker::{Broker, Source};
use rsm_capture::listing::{Exposure, Listing};
use rsm_capture::{Device, IdKey};
use rsm_net::permissions_policy::Feature;
use rsm_protocol::capture::{CaptureEvent, CaptureOp, MediaDevice};
use rsm_protocol::{DocumentId, PageId, PermissionKind, ToRenderer, decisions};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::sync::Arc;

/// De donde salen los dispositivos y con que clave se hacen los identificadores de los sitios.
#[derive(Clone)]
pub struct Config {
    pub source: Source,
    /// La del perfil: la guarda quien lo abre.
    pub key: IdKey,
    /// Argumentos del proceso de captura si no es el ejecutable del navegador (pruebas).
    pub launch_args: Option<Vec<OsString>>,
}

impl std::fmt::Debug for Config {
    /// Sin la clave.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("capture::Config")
    }
}

#[derive(Default)]
pub(crate) struct Captures {
    /// La lista de dispositivos y quien la espera. Se crea al primer uso.
    listing: Option<Listing<(PageId, DocumentId)>>,
    /// La clave de las ventanas de incognito. Dura lo que sus cookies.
    private_key: Option<IdKey>,
    /// Lo decidido, por (incognito, origen superior), de los sitios con documentos (y del que se
    /// va a cargar). Sin entrada, nada.
    sites: HashMap<(bool, String), u32>,
}

impl Processes {
    /// Lo decidido sobre los permisos de `origin` (ver `rsm_protocol::decisions`), en la ventana
    /// normal o en incognito. Se manda con los documentos que se carguen y, si cambia, a los que
    /// ya estan.
    pub fn set_site_permissions(&mut self, incognito: bool, origin: &str, permissions: u32) {
        // Un cambio de aparatos aun sin avisar se juzga con lo que se veia hasta ahora.
        self.tick_capture();
        let key = (incognito, origin.to_string());
        // De un sitio sin documentos no se guarda nada: se vuelve a mandar al cargar uno.
        let open: HashSet<(bool, String)> = self.pages.values().filter_map(|p| p.ctx.as_ref().map(|c| (p.net.incognito, c.top_origin.serialize()))).collect();
        self.captures.sites.retain(|k, _| *k == key || open.contains(k));
        let old = match permissions {
            0 => self.captures.sites.remove(&key),
            _ => self.captures.sites.insert(key, permissions),
        };
        if old.unwrap_or(0) == permissions {
            return;
        }
        let pages: Vec<PageId> = self
            .pages
            .iter()
            .filter(|(_, p)| p.net.incognito == incognito && p.ctx.as_ref().is_some_and(|c| c.top_origin.serialize() == origin))
            .map(|(&id, _)| id)
            .collect();
        for page in pages {
            let permissions = self.page_permissions(page);
            self.send_page(page, ToRenderer::PermissionStates { page, permissions });
        }
    }

    /// Los origenes superiores de los documentos que hay: (incognito, origen).
    pub fn permission_sites(&self) -> Vec<(bool, String)> {
        let mut out: Vec<(bool, String)> = self
            .pages
            .values()
            .filter_map(|p| p.ctx.as_ref().filter(|c| !c.top_origin.is_opaque()).map(|c| (p.net.incognito, c.top_origin.serialize())))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Los identificadores que ven las ventanas de incognito pasan a ser otros: se borraron sus
    /// cookies o se cerro la ultima.
    pub fn new_private_capture_key(&mut self) {
        self.captures.private_key = None;
    }

    /// Se cerro la sesion de incognito: ni lo decidido en ella ni sus identificadores quedan.
    pub(super) fn forget_private_capture(&mut self) {
        self.new_private_capture_key();
        self.captures.sites.retain(|(incognito, _), _| !incognito);
    }

    /// De cuantos sitios se guarda algo decidido (pruebas).
    #[cfg(feature = "pruebas")]
    pub fn decided_sites(&self) -> usize {
        self.captures.sites.len()
    }

    /// Lo decidido que ve el documento de `page`.
    pub(crate) fn page_permissions(&self, page: PageId) -> u32 {
        let Some(p) = self.pages.get(&page) else { return 0 };
        let Some(c) = &p.ctx else { return 0 };
        let site = self.captures.sites.get(&(p.net.incognito, c.top_origin.serialize())).copied().unwrap_or(0);
        if p.tree.link.is_some() {
            return site & decisions::DELEGABLE;
        }
        // Con un origen opaco, lo decidido para el del sitio no vale.
        if c.origin.is_opaque() {
            return decisions::with(decisions::with(0, PermissionKind::Notifications, Some(false)), PermissionKind::ClipboardRead, Some(false));
        }
        site
    }

    /// Pruebas del navegador entero: cambia las camaras de la fuente inventada.
    #[cfg(feature = "pruebas")]
    pub fn simulate_cameras(&mut self, count: u32) {
        if let Some(listing) = self.listing() {
            listing.simulate_cameras(count);
        }
    }

    /// Cambia la clave de los identificadores (al borrar las cookies).
    pub fn set_capture_key(&mut self, key: IdKey) {
        if let Some(c) = &mut self.cfg.capture {
            c.key = key;
        }
    }

    pub(super) fn on_capture(&mut self, page: PageId, doc: DocumentId, op: CaptureOp) {
        if self.pages.get(&page).is_none_or(|p| p.doc != doc) {
            return;
        }
        let Some(listing) = self.listing() else { return };
        match op {
            CaptureOp::Watch {} => listing.watch((page, doc)),
            CaptureOp::Enumerate { request } => {
                if let Some(devices) = listing.enumerate((page, doc), request) {
                    self.answer_devices(page, doc, request, &devices);
                }
            }
        }
    }

    /// La lista de dispositivos, si las paginas pueden capturar.
    fn listing(&mut self) -> Option<&mut Listing<(PageId, DocumentId)>> {
        let config = self.cfg.capture.as_ref()?;
        let inbox = self.inbox.clone();
        let new = || Listing::new(Broker::new(config.source, config.launch_args.clone()), Arc::new(move || inbox.wake()));
        Some(self.captures.listing.get_or_insert_with(new))
    }

    fn answer_devices(&mut self, page: PageId, doc: DocumentId, request: u32, devices: &[Device]) {
        if self.pages.get(&page).is_none_or(|p| p.doc != doc) {
            return;
        }
        let devices = self.device_view(page, self.exposure(page), devices);
        self.send_page(page, ToRenderer::Capture { page, doc, event: CaptureEvent::Devices { request, devices } });
    }

    /// Las clases que el documento de `page` puede ver ahora.
    fn exposure(&self, page: PageId) -> Exposure {
        let states = self.page_permissions(page);
        let Some(c) = self.pages.get(&page).and_then(|p| p.ctx.as_ref()) else { return (false, false) };
        let secure = c.top_origin.is_potentially_trustworthy() && !c.origin.is_opaque() && c.origin.is_potentially_trustworthy();
        let shown = |kind, feature| secure && c.policy.enabled(feature) && decisions::get(states, kind) == Some(true);
        (shown(PermissionKind::Microphone, Feature::Microphone), shown(PermissionKind::Camera, Feature::Camera))
    }

    /// Lo que el documento de `page` ve de `devices` pudiendo ver esas clases.
    fn device_view(&mut self, page: PageId, (audio, video): Exposure, devices: &[Device]) -> Vec<MediaDevice> {
        let Some(p) = self.pages.get(&page) else { return Vec::new() };
        let Some(c) = &p.ctx else { return Vec::new() };
        // Partidos por el sitio de la pestana: un marco no ve los mismos en dos sitios.
        let origin = format!("{} {}", c.top_origin.serialize(), c.origin.serialize());
        let key = if p.net.incognito {
            if self.captures.private_key.is_none() {
                self.captures.private_key = IdKey::random();
            }
            self.captures.private_key.clone()
        } else {
            self.cfg.capture.as_ref().map(|c| c.key.clone())
        };
        match key {
            Some(key) => rsm_capture::view(devices, audio, video, &key, &origin),
            None => Vec::new(),
        }
    }

    /// Recoge lo que haya llegado del proceso de captura: contesta a quien lo esperaba y avisa de
    /// `devicechange` a quien le cambie lo que ve.
    pub(super) fn tick_capture(&mut self) {
        let Some(mut listing) = self.captures.listing.take() else { return };
        listing.retain(|(page, doc)| self.pages.get(page).is_some_and(|p| p.doc == *doc));
        let update = listing.poll(|(page, _)| self.exposure(page));
        self.captures.listing = Some(listing);
        for ((page, doc), request) in update.answers {
            self.answer_devices(page, doc, request, &update.devices);
        }
        for ((page, doc), seen) in update.changed {
            if self.device_view(page, seen, &update.before) != self.device_view(page, seen, &update.devices) {
                self.send_page(page, ToRenderer::Capture { page, doc, event: CaptureEvent::Changed {} });
            }
        }
    }
}
