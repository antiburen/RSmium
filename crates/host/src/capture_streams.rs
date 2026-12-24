//! `getUserMedia` en el navegador, del lado de las paginas: la pregunta, el indicador y lo que
//! se le manda a cada documento. El orden y el estado de cada peticion los lleva
//! `rsm_capture::sessions`.
//!
//! Lo contestado a la pregunta del microfono no se guarda: vale mientras dure el documento.

use crate::host::Processes;
use crate::page_events::PageEvent;
use rsm_capture::listing::Listing;
use rsm_capture::sessions::Act;
use rsm_capture::{CaptureError, Device};
use rsm_net::permissions_policy::Feature;
use rsm_protocol::capture::CaptureEvent;
use rsm_protocol::{DocumentId, PageId, ToRenderer};
use std::collections::HashSet;

/// Preguntas cerradas sin contestar tras las que un documento deja de preguntar.
const MAX_DISMISSALS: u8 = 3;

/// Un documento: (pagina, documento).
type Who = (PageId, DocumentId);

impl Processes {
    pub(crate) fn on_capture_open(&mut self, who: Who, request: u32, exact: String, ideal: String) {
        let (page, doc) = who;
        let offered = self.cfg.capture.as_ref().is_some_and(|c| c.source.captures());
        let granted = self.captures.grants.get(&who).copied();
        if !offered || granted == Some(false) || !self.may_use(page, Feature::Microphone) {
            let event = CaptureEvent::Failed { request, error: CaptureError::NotAllowed };
            self.send_page(page, ToRenderer::Capture { page, doc, event });
            return;
        }
        let mut acts = self.captures.sessions.start(who, request, exact, ideal);
        if let (Some(true), [Act::Ask { token, .. }]) = (granted, acts.as_slice()) {
            // Este documento ya lo tiene permitido: no se vuelve a preguntar.
            acts = self.captures.sessions.answer(*token, true);
        }
        self.apply_captures(acts);
        self.tick_capture();
    }

    pub(crate) fn on_capture_stop(&mut self, who: Who, stream: u32) {
        let Some(mut listing) = self.captures.listing.take() else { return };
        let acts = self.captures.sessions.stop(who, stream, &mut listing);
        self.captures.listing = Some(listing);
        self.apply_captures(acts);
    }

    /// La respuesta del usuario (o lo ya decidido para el sitio) a la pregunta `token`
    /// ([`PageEvent::CapturePermission`]). `None`: la cerro sin contestar.
    pub fn capture_permission(&mut self, token: u64, granted: Option<bool>) {
        let Some(who) = self.captures.sessions.asking(token) else { return };
        // A un documento que cierra la pregunta una y otra vez se le acaba como bloqueandola.
        let decided = granted.or_else(|| {
            let count = self.captures.dismissals.entry(who).or_default();
            *count = count.saturating_add(1);
            (*count >= MAX_DISMISSALS).then_some(false)
        });
        if let Some(decided) = decided {
            self.captures.grants.insert(who, decided);
            self.send_permission_states(who.0);
        }
        let acts = self.captures.sessions.answer(token, granted == Some(true));
        self.apply_captures(acts);
        self.tick_capture();
    }

    /// La interfaz dice si el indicador de `token` ([`PageEvent::CaptureIndicator`]) se ve. Solo
    /// si se ve se abre el dispositivo.
    pub fn capture_indicator(&mut self, token: u64, shown: bool) {
        let Some(mut listing) = self.captures.listing.take() else { return };
        let acts = self.captures.sessions.indicated(token, shown, &mut listing);
        self.captures.listing = Some(listing);
        self.apply_captures(acts);
    }

    /// Si algun documento de la pestana `tab` captura o esta por hacerlo.
    pub fn capturing(&self, tab: PageId) -> bool {
        self.captures.sessions.indicating(|(page, _)| self.top_of(page) == tab)
    }

    /// El usuario detiene lo que captura la pestana `tab` (o deja de poder ensenar que lo
    /// hace). Se olvida tambien lo concedido: para volver a capturar hay que preguntar.
    pub fn stop_capture(&mut self, tab: PageId) {
        let pages: HashSet<PageId> = self.pages.keys().copied().filter(|&p| self.top_of(p) == tab).collect();
        self.captures.grants.retain(|(page, _), granted| !*granted || !pages.contains(page));
        self.revoke_documents(&pages);
        for page in pages {
            self.send_permission_states(page);
        }
    }

    /// Retira el microfono a los documentos de `origin`: lo que capturan se cierra y lo que
    /// contestaron se olvida.
    pub fn revoke_capture(&mut self, incognito: bool, origin: &str) {
        let pages = self.forget_capture_answers(incognito, origin);
        self.revoke_documents(&pages);
    }

    /// Olvida lo contestado en los documentos de `origin` y devuelve sus paginas.
    pub(crate) fn forget_capture_answers(&mut self, incognito: bool, origin: &str) -> HashSet<PageId> {
        let pages: HashSet<PageId> = self
            .pages
            .iter()
            .filter(|(_, p)| p.net.incognito == incognito && p.ctx.as_ref().is_some_and(|c| c.top_origin.serialize() == origin))
            .map(|(&id, _)| id)
            .collect();
        self.captures.grants.retain(|(page, _), _| !pages.contains(page));
        self.captures.dismissals.retain(|(page, _), _| !pages.contains(page));
        pages
    }

    fn send_permission_states(&mut self, page: PageId) {
        let permissions = self.page_permissions(page);
        self.send_page(page, ToRenderer::PermissionStates { page, permissions });
    }

    fn revoke_documents(&mut self, pages: &HashSet<PageId>) {
        let acts = self.captures.sessions.revoke(|(page, _)| pages.contains(&page), self.captures.listing.as_mut());
        self.apply_captures(acts);
    }

    /// Lo que sigue en marcha tras leer del proceso de captura: olvida a quien ya no esta y
    /// avanza las demas peticiones.
    pub(crate) fn advance_captures(&mut self, listing: &mut Listing<Who>) -> Vec<Act<Who>> {
        let pages = &self.pages;
        let alive = |(page, doc): Who| pages.get(&page).is_some_and(|p| p.doc == doc);
        self.captures.grants.retain(|&who, _| alive(who));
        self.captures.dismissals.retain(|&who, _| alive(who));
        if self.captures.sessions.is_empty() {
            return Vec::new();
        }
        let mut acts = self.captures.sessions.retain(alive, Some(listing));
        if self.captures.private_key.is_none() {
            self.captures.private_key = rsm_capture::IdKey::random();
        }
        let mut sessions = std::mem::take(&mut self.captures.sessions);
        acts.extend(sessions.advance(listing, |(page, _), devices: &[Device], exact, ideal| {
            let (key, origin) = self.identity(page).ok_or(CaptureError::NotReadable)?;
            rsm_capture::choose(devices, exact, ideal, &key, &origin).cloned()
        }));
        self.captures.sessions = sessions;
        acts
    }

    pub(crate) fn apply_captures(&mut self, acts: Vec<Act<Who>>) {
        for act in acts {
            match act {
                Act::Ask { who: (page, _), token } => {
                    let Some(origin) = self.pages.get(&page).and_then(|p| p.ctx.as_ref()).map(|c| c.top_origin.clone()) else { continue };
                    let page = self.top_of(page);
                    self.defer(PageEvent::CapturePermission { page, token, origin });
                }
                Act::Indicate { who, token } => {
                    let tab = self.top_of(who.0);
                    self.captures.indicated.insert(who, tab);
                    self.defer(PageEvent::CaptureIndicator { page: tab, token: Some(token) });
                }
                Act::Opened { who, request, stream, device } => self.capture_opened(who, request, stream, device),
                Act::Failed { who: (page, doc), request, error } => {
                    self.send_page(page, ToRenderer::Capture { page, doc, event: CaptureEvent::Failed { request, error } });
                }
                Act::Ended { who: (page, doc), stream } => {
                    self.send_page(page, ToRenderer::Capture { page, doc, event: CaptureEvent::Ended { stream } });
                }
                Act::Idle { who } => {
                    // La pestana puede tener otros documentos capturando.
                    let Some(tab) = self.captures.indicated.remove(&who) else { continue };
                    let others = &self.captures.indicated;
                    if !self.captures.sessions.indicating(|w| others.get(&w) == Some(&tab)) {
                        self.defer(PageEvent::CaptureIndicator { page: tab, token: None });
                    }
                }
            }
        }
    }

    /// El dispositivo ya captura: al documento le llega el anillo, de solo lectura.
    fn capture_opened(&mut self, who: Who, request: u32, stream: u32, device: Device) {
        let (page, doc) = who;
        // La ultima entrada de audio es el propio aparato (antes va el alias `default`).
        let shown = self.device_view(page, (true, false), std::slice::from_ref(&device)).pop();
        let shared = self
            .pages
            .get(&page)
            .and_then(|p| self.hosts.get(&p.host))
            .and_then(|h| self.captures.listing.as_mut().and_then(|l| l.broker().share(stream, &h.process)));
        match (shown, shared) {
            (Some(device), Some((handle, len))) => {
                let event = CaptureEvent::Opened { request, stream, device, handle, len };
                self.send_page(page, ToRenderer::Capture { page, doc, event });
            }
            _ => {
                self.on_capture_stop(who, stream);
                let event = CaptureEvent::Failed { request, error: CaptureError::NotReadable };
                self.send_page(page, ToRenderer::Capture { page, doc, event });
            }
        }
    }

    /// Un aviso a la interfaz fuera de [`Processes::poll`]: sale en el siguiente.
    fn defer(&mut self, event: PageEvent) {
        self.deferred.push(event);
        self.inbox.wake();
    }

    /// Pruebas: guarda otra vista de cada anillo abierto ahora.
    #[cfg(feature = "pruebas")]
    pub fn watch_capture_rings(&mut self) {
        if let Some(listing) = &mut self.captures.listing {
            self.captures.watched = listing.broker().watch_rings();
        }
    }

    /// Pruebas: tramas escritas en cada anillo guardado.
    #[cfg(feature = "pruebas")]
    pub fn watched_capture_rings(&self) -> Vec<u64> {
        self.captures.watched.iter().map(|m| m.load_u64(rsm_media::shared::LIVE_WRITTEN).unwrap_or(0)).collect()
    }
}
