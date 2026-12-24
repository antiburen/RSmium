//! De una respuesta a un archivo en la carpeta de descargas: que respuestas se descargan, cuando
//! se pregunta antes (una pulsacion, una descarga), cuando hay que esperar turno y como empieza.

use crate::app::nav::{self, Decision};
use crate::app::window::{BrowserWindow, Overlay};
use crate::app::{App, Download, permissions, tab};
use crate::download_queue::{self, Held, Waiting};
use crate::profile::{self, DownloadRecord};
use crate::strings as s;
use rsm_net::{Canceller, Request};
use rsm_url::Url;
use std::path::PathBuf;

/// Origenes que recuerda cada pestana como ya descargados sin gesto del usuario.
const MAX_AUTO_DOWNLOAD_SITES: usize = 64;

impl App {
    /// Si la respuesta se descarga en vez de mostrarse. Los PDF se muestran en el visor salvo
    /// que el usuario prefiera descargarlos (`pdf_viewer`).
    pub(crate) fn should_download(head: &rsm_net::ResponseHead, pdf_viewer: bool) -> bool {
        if head.headers.get("content-disposition").is_some_and(crate::downloads::is_attachment) {
            return true;
        }
        let ct = head.headers.get("content-type").unwrap_or("");
        if crate::host::broker::is_pdf_mime(ct) {
            return !pdf_viewer;
        }
        let m = crate::host::broker::mime_essence(ct);
        let render = m.is_empty()
            || m.starts_with("text/")
            || m.starts_with("image/")
            || matches!(
                m.as_str(),
                "application/json"
                    | "application/xml"
                    | "application/xhtml+xml"
                    | "application/javascript"
                    | "application/ld+json"
                    | "application/rss+xml"
                    | "application/atom+xml"
            );
        !render
    }

    /// Donde guardar una descarga llamada `name`: la carpeta de descargas (con el nombre ya
    /// reservado) o lo que elija el usuario si quiere que se le pregunte (`None` si cancela).
    pub(crate) fn download_path(&self, w: usize, name: &str) -> Option<PathBuf> {
        let dir = self.s.profile.download_dir(self.s.custom_profile);
        // Sin los ajustes no se sabe si queria que se le preguntara: se le pregunta.
        if (self.s.profile.settings.ask_download_location || self.s.profile.settings_unread()) && !self.s.test {
            match rsm_sys::window::dialog::save_file_in(Some(&self.windows[w].win), s::SAVE_AS, &[], name, Some(&dir)) {
                Ok(Some(p)) => Some(p),
                _ => None,
            }
        } else {
            let _ = std::fs::create_dir_all(&dir);
            nav::reserve_download_path(&dir, name).ok()
        }
    }

    /// Descarga `url` sin navegar (boton «Descargar» del visor de PDF). La peticion sale del
    /// navegador, con las cookies del perfil de la ventana, como al reanudar una descarga.
    pub(crate) fn download_url(&mut self, w: usize, url: Url) {
        let incog = self.windows[w].incognito;
        let name = crate::downloads::suggested_name(None, &url, "application/pdf");
        if self.download_must_wait(incog) {
            return self.waiting.push_url(incog, url, name);
        }
        self.fetch_download(w, url, name, None);
    }

    /// Empieza una descarga pidiendola desde el navegador, con las cookies del perfil de la ventana.
    pub(crate) fn fetch_download(&mut self, w: usize, url: Url, name: String, validator: Option<String>) {
        let incog = self.windows[w].incognito;
        let Some(path) = self.download_path(w, &name) else { return };
        let id = self.s.id();
        let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name);
        let rec = DownloadRecord {
            id,
            url: url.as_str().chars().take(2048).collect(),
            path: path.display().to_string(),
            name: file,
            received: 0,
            total: 0,
            state: profile::DL_IN_PROGRESS,
            started: profile::now(),
        };
        // Si se pidio por HTTP es que el usuario ya lo habia aceptado.
        let mut req = Request::get(url);
        req.allow_http_fallback = req.url.scheme() == "http";
        let fetch = self.s.ctx(incog).client.fetch(req);
        let cancel = fetch.canceller();
        self.s.downloads.push(Download { id, incognito: incog, rec, cancel: Some(cancel), validator, partial: None, reason: None });
        nav::spawn_resume(fetch, self.s.inbox.clone(), id, path, 0);
        if let Some(win) = self.windows.get_mut(w) {
            win.overlay = Some(Overlay::Downloads);
            win.redraw();
        }
    }

    /// La navegacion en curso de la pestana acaba en descarga: deja de serlo y suelta su
    /// cancelador.
    pub(crate) fn detach_nav(&mut self, w: usize, t: usize) -> Option<Canceller> {
        let tb = &mut self.windows[w].tabs[t];
        let cancel = tb.nav.as_mut().and_then(|n| n.cancel.take());
        tb.nav = None;
        tb.loading = false;
        cancel
    }

    /// Descarga que sale de una navegacion. Sin gesto del usuario, cada sitio tiene una por
    /// pestana; las siguientes esperan su permiso («descargar varios archivos», recordado en el
    /// perfil salvo en incognito), como en Chrome. Una pagina que navega sin parar a archivos
    /// adjuntos no abre descargas sin limite.
    pub(crate) fn automatic_download(&mut self, w: usize, t: usize, head: rsm_net::ResponseHead, decide: std::sync::mpsc::Sender<Decision>) {
        let tb = &self.windows[w].tabs[t];
        let Some(n) = tb.nav.as_ref() else { return };
        let (id, gesture, idempotent) = (n.id, n.gesture, n.idempotent);
        // Una pulsacion, una descarga: la que ya dio la suya, con gesto o gratis, no da otra por
        // ninguno de los dos caminos, la pida la pagina, sus marcos o las ventanas que abrio.
        let click = n.click;
        let spent = click.is_some_and(|(id, seq)| self.find_tab(id).is_some_and(|(cw, ct)| self.windows[cw].tabs[ct].download_click == Some(seq)));
        let origin = tb
            .url()
            .filter(|u| matches!(u.scheme(), "http" | "https"))
            .map(|u| u.origin().serialize())
            .or_else(|| n.initiator.clone())
            .unwrap_or_else(|| head.url.origin().serialize());
        let incog = self.windows[w].incognito;
        let kind = profile::PERMISSION_AUTO_DOWNLOADS;
        let saved = permissions::saved(&self.s.profile.settings, &self.s.incog_permissions, incog, &origin, kind);
        // Con la lista llena, un origen nuevo ya no tiene descarga gratis: pregunta.
        let list = &self.s.auto_downloads[incog as usize];
        // La que espera turno ya tiene apartada la gratis de su sitio.
        let first = !spent && !list.contains(&origin) && !self.waiting.reserves(incog, &origin) && list.len() < MAX_AUTO_DOWNLOAD_SITES;
        let earlier = self.asked_before(incog, id, &origin, click, !gesture);
        if earlier && !gesture && saved.is_none() && first {
            // Antes, la que el usuario pidio antes: la gratis es suya si acaba en descarga.
            if let Some(n) = &mut self.windows[w].tabs[t].nav {
                n.held = Some((Box::new(head), origin));
            }
            return;
        }
        let first = first && !(earlier && gesture);
        let cancel = self.detach_nav(w, t);
        let tb = &mut self.windows[w].tabs[t];
        if saved == Some(true) || (gesture && !spent) || (saved.is_none() && first) {
            // Tambien con gesto: despues, el sitio necesita otro gesto (o permiso), como en Chrome.
            // La pulsacion ya dio su descarga, tambien si espera turno.
            if let Some((id, seq)) = click
                && let Some((cw, ct)) = self.find_tab(id)
            {
                self.windows[cw].tabs[ct].download_click = Some(seq);
            }
            // Se gasta al empezar la descarga, no si solo espera turno.
            return self.start_download(w, t, Held { head: Box::new(head), decide, cancel, idempotent }, first.then_some(origin));
        }
        let held = tab::DownloadPrompt { origin, head: Box::new(head), decide, cancel, idempotent };
        // Bloqueado, o ya hay una pregunta (o un permiso) en pantalla: se descarta.
        if saved == Some(false) || tb.download_prompt.is_some() || tb.permission.is_some() {
            held.reject();
            self.windows[w].redraw();
            return;
        }
        // Una pestana abierta solo para la descarga se cierra, como en Chrome, tambien si aun hay
        // que preguntar: la pregunta pasa a la pestana de la pulsacion que la abrio, si esta libre.
        let opener = click.and_then(|(id, _)| self.find_tab(id).map(|x| (id, x))).filter(|&(_, (cw, ct))| {
            let o = &self.windows[cw].tabs[ct];
            (cw, ct) != (w, t) && o.download_prompt.is_none() && o.permission.is_none()
        });
        let (mut w, mut t) = (w, t);
        if let Some((id, _)) = opener
            && self.windows[w].tabs[t].entries.is_empty()
            && self.windows[w].tabs.len() > 1
        {
            let was_active = self.windows[w].active == t;
            self.close_tab(w, t);
            // Cerrar movio los indices.
            let Some(at) = self.find_tab(id) else { return held.reject() };
            (w, t) = at;
            if was_active {
                self.activate_tab(w, t);
            }
        }
        self.windows[w].tabs[t].download_prompt = Some(held);
        self.windows[w].redraw();
    }

    /// Ver `download_queue::asked_before`, entre las pestanas del perfil.
    pub(crate) fn asked_before(&self, incog: bool, id: u64, site: &str, click: Option<(u64, u64)>, gesture: bool) -> bool {
        let tabs = self.windows.iter().filter(|w| w.incognito == incog).flat_map(|w| &w.tabs);
        download_queue::asked_before(tabs.filter_map(|t| t.nav.as_ref()), id, site, click, gesture)
    }

    /// Las respuestas retenidas cuya descarga anterior ya se decidio.
    pub(crate) fn release_held_downloads(&mut self) {
        let ready = |w: &BrowserWindow| {
            w.tabs.iter().find_map(|t| {
                let n = t.nav.as_ref()?;
                let (_, site) = n.held.as_ref()?;
                (!self.asked_before(w.incognito, n.id, site, n.click, true)).then_some((t.id, n.id))
            })
        };
        let Some((tab, nav)) = self.windows.iter().find_map(ready) else { return };
        let Some((w, t)) = self.find_tab(tab) else { return };
        if let Some((head, _)) = self.windows[w].tabs[t].nav.as_mut().and_then(|n| n.held.take()) {
            self.on_nav_head(tab, nav, *head);
        }
    }

    /// Respuesta del usuario a la pregunta de descargas automaticas de la pestana activa.
    pub(crate) fn download_prompt_reply(&mut self, w: usize, allow: bool) {
        let incog = self.windows[w].incognito;
        let t = self.windows[w].active;
        let Some(p) = self.windows[w].tabs[t].download_prompt.take() else { return };
        let (normal, private) = (&mut self.s.profile.settings, &mut self.s.incog_permissions);
        self.s.profile.dirty_settings |= permissions::remember(normal, private, incog, &p.origin, profile::PERMISSION_AUTO_DOWNLOADS, allow);
        if allow {
            let tab::DownloadPrompt { head, decide, cancel, idempotent, .. } = p;
            self.start_download(w, t, Held { head, decide, cancel, idempotent }, None);
        } else {
            p.reject();
        }
        if let Some(win) = self.windows.get_mut(w) {
            win.redraw();
        }
    }

    /// Descargas en curso del perfil (normal o incognito) y cuantas puede haber a la vez: como
    /// mucho 8, y nunca mas de una fraccion de los hilos de red (cada una tiene uno mientras dura).
    pub(crate) fn download_slots(&self, incog: bool) -> (usize, usize) {
        let active = self.s.downloads.iter().filter(|d| d.incognito == incog && d.rec.state == profile::DL_IN_PROGRESS).count();
        (active, (self.s.ctx(incog).client.config().max_workers / 4).clamp(1, 8))
    }

    /// Si una descarga nueva del perfil tiene que esperar turno: no hay plaza, o ya hay otras
    /// esperando (van por orden de llegada).
    pub(crate) fn download_must_wait(&self, incog: bool) -> bool {
        let (active, max) = self.download_slots(incog);
        active >= max || self.waiting.has(incog)
    }

    /// Empieza las descargas que esperaban turno mientras haya plaza.
    pub(crate) fn start_queued_downloads(&mut self) {
        loop {
            let room = [false, true].map(|i| self.download_slots(i).0 < self.download_slots(i).1);
            let Some(q) = self.waiting.take(room) else { return };
            // Sin ventana de su perfil no hay donde empezarla (incognito ya lo olvida al cerrar).
            let Some(w) = self.windows.iter().position(|x| x.incognito == q.incognito) else { continue };
            download_queue::spend_free(&mut self.s.auto_downloads[q.incognito as usize], q.free, MAX_AUTO_DOWNLOAD_SITES);
            match q.what {
                Waiting::Again { url, name, validator } => self.fetch_download(w, url, name, validator),
                Waiting::Paused(held) => self.begin_download(w, held),
            }
        }
    }

    /// Descarga que sale de una navegacion: empieza o, sin plaza, espera turno.
    pub(crate) fn start_download(&mut self, w: usize, t: usize, held: Held, free: Option<String>) {
        let incog = self.windows[w].incognito;
        if !self.download_must_wait(incog) {
            download_queue::spend_free(&mut self.s.auto_downloads[incog as usize], free, MAX_AUTO_DOWNLOAD_SITES);
            self.begin_download(w, held);
        } else if let Err(held) = self.waiting.push(incog, held, free) {
            // No se puede pedir de nuevo y no cabe en pausa: falla a la vista, no en silencio.
            let id = self.s.id();
            self.s.downloads.push(download_queue::refused(id, incog, held));
            self.windows[w].overlay = Some(Overlay::Downloads);
            self.windows[w].redraw();
        }
        // Una pestana abierta solo para la descarga se cierra.
        if self.windows.get(w).is_some_and(|x| x.tabs.get(t).is_some_and(|tb| tb.entries.is_empty()) && x.tabs.len() > 1) {
            self.close_tab(w, t);
        }
    }

    /// Empieza a escribir la respuesta retenida de una navegacion.
    pub(crate) fn begin_download(&mut self, w: usize, held: Held) {
        let incog = self.windows[w].incognito;
        let Held { head, decide, cancel, .. } = held;
        let name = download_queue::suggested_name(&head);
        let Some(path) = self.download_path(w, &name) else {
            let _ = decide.send(Decision::Cancel);
            return;
        };
        let id = self.s.id();
        let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name);
        let rec = DownloadRecord {
            id,
            url: head.url.as_str().chars().take(2048).collect(),
            path: path.display().to_string(),
            name: file,
            received: 0,
            total: head.content_length.unwrap_or(0),
            state: profile::DL_IN_PROGRESS,
            started: profile::now(),
        };
        if decide.send(Decision::Download { id, path: path.clone() }).is_err() {
            // La navegacion ya no existe: se suelta el nombre reservado.
            let _ = std::fs::remove_file(crate::downloads::partial(&path));
            return;
        }
        let validator = download_queue::validator(&head);
        self.s.downloads.push(Download { id, incognito: incog, rec, cancel, validator, partial: None, reason: None });
        if let Some(win) = self.windows.get_mut(w) {
            win.overlay = Some(Overlay::Downloads);
            win.redraw();
        }
    }

    /// Reanuda una descarga interrumpida desde lo que ya hay en su archivo temporal.
    pub(crate) fn resume_download(&mut self, id: u64) {
        let Some(d) = self.s.downloads.iter().find(|d| d.id == id && d.resumable()) else { return };
        let (incog, path, validator) = (d.incognito, PathBuf::from(&d.rec.path), d.validator.clone());
        if self.download_slots(incog).0 >= self.download_slots(incog).1 {
            return;
        }
        let Ok(url) = Url::parse(&d.rec.url) else { return };
        let offset = std::fs::metadata(crate::downloads::partial(&path)).map_or(0, |m| m.len());
        // Si se descargo por HTTP es que el usuario ya lo habia aceptado.
        let http = url.scheme() == "http";
        let mut req = Request::get(url);
        req.allow_http_fallback = http;
        if offset > 0 {
            req = req.with_range(offset, None, validator.as_deref());
        }
        let fetch = self.s.ctx(incog).client.fetch(req);
        let cancel = fetch.canceller();
        let Some(d) = self.s.downloads.iter_mut().find(|d| d.id == id) else { return };
        d.cancel = Some(cancel);
        d.partial = None;
        d.rec.state = profile::DL_IN_PROGRESS;
        d.rec.received = offset;
        nav::spawn_resume(fetch, self.s.inbox.clone(), id, path, offset);
        for w in &mut self.windows {
            w.redraw();
        }
    }
}
