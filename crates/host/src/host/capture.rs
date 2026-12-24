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
use rsm_capture::sessions::Sessions;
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
    pub(crate) listing: Option<Listing<(PageId, DocumentId)>>,
    /// La clave de las ventanas de incognito. Dura lo que sus cookies.
    pub(crate) private_key: Option<IdKey>,
    /// Lo decidido, por (incognito, origen superior), de los sitios con documentos (y del que se
    /// va a cargar). Sin entrada, nada.
    sites: HashMap<(bool, String), u32>,
    /// Lo contestado a la pregunta del microfono: vale solo para ese documento.
    pub(crate) grants: HashMap<(PageId, DocumentId), bool>,
    /// Las veces que cada documento ha visto cerrar la pregunta sin contestarla.
    pub(crate) dismissals: HashMap<(PageId, DocumentId), u8>,
    #[cfg(feature = "pruebas")]
    pub(crate) watched: Vec<rsm_sys::ipc::SharedMemory>,
    /// Los `getUserMedia` en marcha.
    pub(crate) sessions: Sessions<(PageId, DocumentId)>,
    /// La pestana de cada documento con indicador.
    pub(crate) indicated: HashMap<(PageId, DocumentId), PageId>,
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
        }
        .unwrap_or(0);
        if old == permissions {
            return;
        }
        // Bloquear o retirar el microfono corta lo que se este capturando. Cualquier cambio en
        // los ajustes del sitio vale mas que lo contestado antes en un documento.
        let microphone = |p| decisions::get(p, PermissionKind::Microphone);
        let (before, now) = (microphone(old), microphone(permissions));
        if now == Some(false) || (before == Some(true) && now.is_none()) {
            self.revoke_capture(incognito, origin);
        } else if before != now {
            self.forget_capture_answers(incognito, origin);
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
        let mut site = self.captures.sites.get(&(p.net.incognito, c.top_origin.serialize())).copied().unwrap_or(0);
        if let Some(&granted) = self.captures.grants.get(&(page, p.doc))
            && decisions::get(site, PermissionKind::Microphone).is_none()
        {
            site = decisions::with(site, PermissionKind::Microphone, Some(granted));
        }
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
            CaptureOp::Open { request, exact, ideal } => self.on_capture_open((page, doc), request, exact, ideal),
            CaptureOp::Stop { stream } => self.on_capture_stop((page, doc), stream),
            CaptureOp::Watch {} => listing.watch((page, doc)),
            CaptureOp::Enumerate { request } => {
                if let Some(devices) = listing.enumerate((page, doc), request) {
                    self.answer_devices(page, doc, request, &devices);
                }
            }
        }
    }

    /// La lista de dispositivos, si las paginas pueden capturar.
    pub(crate) fn listing(&mut self) -> Option<&mut Listing<(PageId, DocumentId)>> {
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
        let shown = |kind, feature| self.may_use(page, feature) && decisions::get(states, kind) == Some(true);
        (shown(PermissionKind::Microphone, Feature::Microphone), shown(PermissionKind::Camera, Feature::Camera))
    }

    /// Si el documento de `page` es seguro y su politica de permisos admite `feature`.
    pub(crate) fn may_use(&self, page: PageId, feature: Feature) -> bool {
        let Some(c) = self.pages.get(&page).and_then(|p| p.ctx.as_ref()) else { return false };
        let secure = c.top_origin.is_potentially_trustworthy() && !c.origin.is_opaque() && c.origin.is_potentially_trustworthy();
        secure && c.policy.enabled(feature)
    }

    /// Lo que el documento de `page` ve de `devices` pudiendo ver esas clases.
    pub(crate) fn device_view(&mut self, page: PageId, (audio, video): Exposure, devices: &[Device]) -> Vec<MediaDevice> {
        if self.captures.private_key.is_none() && self.pages.get(&page).is_some_and(|p| p.net.incognito) {
            self.captures.private_key = IdKey::random();
        }
        match self.identity(page) {
            Some((key, origin)) => rsm_capture::view(devices, audio, video, &key, &origin),
            None => Vec::new(),
        }
    }

    /// Con que se hacen los identificadores que ve el documento de `page`: (clave, sitio).
    pub(crate) fn identity(&self, page: PageId) -> Option<(IdKey, String)> {
        let p = self.pages.get(&page)?;
        let c = p.ctx.as_ref()?;
        // Partidos por el sitio de la pestana: un marco no ve los mismos en dos sitios.
        let origin = format!("{} {}", c.top_origin.serialize(), c.origin.serialize());
        let key = if p.net.incognito { self.captures.private_key.clone() } else { self.cfg.capture.as_ref().map(|c| c.key.clone()) };
        Some((key?, origin))
    }

    /// Recoge lo que haya llegado del proceso de captura: contesta a quien lo esperaba y avisa de
    /// `devicechange` a quien le cambie lo que ve.
    pub(crate) fn tick_capture(&mut self) {
        let Some(mut listing) = self.captures.listing.take() else { return };
        listing.retain(|(page, doc)| self.pages.get(page).is_some_and(|p| p.doc == *doc));
        let update = listing.poll(|(page, _)| self.exposure(page));
        let acts = self.advance_captures(&mut listing);
        self.captures.listing = Some(listing);
        self.apply_captures(acts);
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
