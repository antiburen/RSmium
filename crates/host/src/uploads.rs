//! Cuerpos de peticion que no caben en su mensaje: llegan detras en trozos (`UploadChunk`), a
//! medida que el navegador los admite (`UploadCredit`; ver [`rsm_net::uploads`]), y la peticion no
//! se atiende hasta tenerlos enteros.

use crate::host::{PageEvent, Processes, push_console};
use crate::network::broker;
use rsm_net::Body;
use rsm_net::uploads::{Chunk, Dropped};
use rsm_protocol::{Disposition, DocumentId, NetErrorCode, PageId, RequestId, ToBrowser, ToRenderer};
use rsm_url::Site;

/// Bytes de cuerpos guardados entre todos los renderers.
pub(crate) const BUDGET: u64 = 512 << 20;

/// La peticion que espera su cuerpo.
pub(crate) struct Waiting {
    doc: DocumentId,
    message: ToBrowser,
    /// Habia una pulsacion reciente al pedirla: la subida no la hace caducar.
    gesture: bool,
}

/// Lo que trae la peticion que ya tiene su cuerpo.
pub(crate) struct Arrived {
    pub body: Body,
    pub gesture: bool,
}

pub(crate) type Uploads = rsm_net::uploads::Uploads<(PageId, RequestId), Waiting>;

/// Si es una navegacion del propio documento en su pestana.
fn in_place(m: &ToBrowser) -> bool {
    matches!(m, ToBrowser::Navigate { disposition: Disposition::CurrentTab, .. })
}

/// Saca de la peticion el anuncio de que su cuerpo viene detras.
pub(crate) fn take_announced(m: &mut ToBrowser) -> Option<(RequestId, u64)> {
    match m {
        ToBrowser::Fetch { upload, .. } | ToBrowser::Navigate { upload, .. } | ToBrowser::NavigateFrame { upload, .. } => upload.take(),
        _ => None,
    }
}

impl Processes {
    /// Llego una peticion (de un documento actual) cuyo cuerpo viene detras.
    pub(crate) fn upload_begin(
        &mut self,
        host: u32,
        page: PageId,
        doc: DocumentId,
        message: ToBrowser,
        (request, length): (RequestId, u64),
        out: &mut Vec<PageEvent>,
    ) {
        let key = (page, request);
        let Some(p) = self.pages.get(&page) else { return };
        if self.uploads.contains(key) || p.fetches.contains_key(&request) {
            return self.violation(host, format!("subida {request} repetida"), out);
        }
        let Some(ctx) = &p.ctx else { return };
        let site = Site::from_origin(&ctx.origin);
        let gesture = p.last_input.is_some_and(|t| t.elapsed() < self.cfg.user_activation);
        if self.uploads.count(|k| k.0 == page) >= broker::MAX_FETCHES_PER_PAGE || !self.uploads.fits(length) {
            return self.upload_refused(host, key, &message, "demasiado grande o demasiadas a la vez");
        }
        self.uploads.push(key, host, site, length, Waiting { doc, message, gesture });
        self.uploads_admit();
    }

    /// Se le dice al renderer que suelte el cuerpo y, si era un `fetch`, que fallo.
    fn upload_refused(&mut self, host: u32, (page, request): (PageId, RequestId), message: &ToBrowser, why: &str) {
        let _ = self.send(host, ToRenderer::UploadCredit { page, request, bytes: 0 });
        if matches!(message, ToBrowser::Fetch { .. }) {
            let _ = self.send(host, ToRenderer::NetEnd { page, request, error: Some(NetErrorCode::Failed), body: None });
        }
        if let Some(p) = self.pages.get_mut(&page) {
            push_console(p, format!("subida rechazada: {why}"));
        }
    }

    fn upload_grant(&mut self, host: u32, (page, request): (PageId, RequestId), bytes: u64) {
        if bytes > 0 {
            let _ = self.send(host, ToRenderer::UploadCredit { page, request, bytes: u32::try_from(bytes).unwrap_or(u32::MAX) });
        }
    }

    /// Suelta lo de los documentos, paginas y renderers que ya no estan y da sitio a las que caben.
    fn uploads_admit(&mut self) {
        let pages = &self.pages;
        self.uploads.remove(|key, w| pages.get(&key.0).is_none_or(|p| p.doc != w.doc));
        let hosts = &self.hosts;
        self.uploads.forget_peers(|host| hosts.contains_key(&host));
        for g in self.uploads.admit() {
            self.upload_grant(g.peer, g.key, g.bytes);
        }
    }

    pub(crate) fn upload_chunk(&mut self, host: u32, page: PageId, request: RequestId, offset: u64, data: &[u8], out: &mut Vec<PageEvent>) {
        match self.uploads.chunk((page, request), host, offset, data) {
            Chunk::More { grant } => self.upload_grant(host, (page, request), grant),
            // Entero: la peticion sigue su camino, con las comprobaciones de siempre.
            Chunk::Done(Waiting { message, gesture, .. }, body) => {
                self.arrived = Some(Arrived { body, gesture });
                self.on_page_message(host, message, None, out);
                self.arrived = None;
                self.uploads_admit();
            }
            Chunk::NoMemory(Waiting { message, .. }) => {
                self.upload_refused(host, (page, request), &message, "sin memoria");
                self.uploads_admit();
            }
            Chunk::Late => {}
            Chunk::Refused => self.violation(host, format!("trozo de una subida que no se pidio, fuera de orden o de mas ({request})"), out),
        }
    }

    /// La pagina la abandono.
    pub(crate) fn upload_cancel(&mut self, page: PageId, request: RequestId) {
        if self.uploads.cancel((page, request)) {
            self.uploads_admit();
        }
    }

    /// Suelta las navegaciones de `page` que aun esperan su cuerpo y cumplen `which`: otra
    /// posterior las sustituye, y no puede llegar despues de ella.
    fn drop_navigations(&mut self, page: PageId, which: impl Fn(&ToBrowser) -> bool) {
        let gone = self.uploads.remove(|k, w| k.0 == page && which(&w.message));
        for Dropped { key, peer, .. } in gone {
            let _ = self.send(peer, ToRenderer::UploadCredit { page: key.0, request: key.1, bytes: 0 });
        }
        self.uploads_admit();
    }

    /// El navegador empezo otra navegacion de la pestana (o la paro).
    pub fn drop_navigation_uploads(&mut self, page: PageId) {
        self.drop_file_navigation(page);
        if !self.uploads.is_empty() {
            self.drop_navigations(page, in_place);
        }
    }

    /// Llego del renderer otra navegacion, que sustituye a la que aun sube.
    pub(crate) fn uploads_superseded(&mut self, page: PageId, next: &ToBrowser) {
        match next {
            m if in_place(m) => self.drop_navigation_uploads(page),
            // Cada envio a `_blank` abre lo suyo.
            ToBrowser::NavigateFrame { window, name, .. } if !name.eq_ignore_ascii_case("_blank") => {
                self.drop_navigations(page, |m| matches!(m, ToBrowser::NavigateFrame { window: w, name: n, .. } if w == window && n == name));
            }
            _ => {}
        }
    }

    /// En cada vuelta: con alguien esperando sitio, se corta a quien lo tiene y lleva demasiado sin
    /// mandar nada.
    pub(crate) fn uploads_tick(&mut self) {
        if self.uploads.is_empty() {
            return;
        }
        for Dropped { key, peer, tag } in self.uploads.stalled(self.cfg.upload_stall) {
            self.upload_refused(peer, key, &tag.message, "parada mientras otras esperan");
        }
        self.uploads_admit();
    }
}
