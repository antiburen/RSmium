//! Cache de ida y vuelta: al salir de un documento, su pagina queda viva y congelada en su
//! renderer (sin tareas, temporizadores ni red) y volver atras o adelante la muestra al momento.
//!
//! Que documento lo admite lo decide el renderer (ver `rsm_engine::Page::freeze`); aqui se
//! descartan antes los que no son HTTP(S) o llegaron con `Cache-Control: no-store`. Cada pagina
//! sigue en el proceso de su sitio, y la cache es de la pestana y solo vive en memoria: cerrar
//! la pestana o la ventana (tambien la de incognito) o borrar los datos la vacia.
//!
//! Presupuesto: las [`MAX_PER_TAB`] mas recientes por pestana y [`MAX_TOTAL`] en todo el
//! navegador, durante [`MAX_AGE`], y ninguna si falta memoria ([`memory_allows`]). En modo
//! prueba la memoria que usa el resto de la maquina no cuenta: lo que se guarda no depende de
//! la carga (NORMAS, regla 9).

use super::App;
use super::tab::{Cached, View};
use rsm_protocol::PageId;
use std::time::{Duration, Instant};

/// Paginas congeladas por pestana.
pub const MAX_PER_TAB: usize = 2;
/// Paginas congeladas en total.
pub const MAX_TOTAL: usize = 6;
/// Tiempo maximo en la cache.
pub const MAX_AGE: Duration = Duration::from_secs(600);
/// Memoria fisica libre por debajo de la cual no se guarda nada.
const MIN_FREE: u64 = 1 << 30;
/// Porcentaje de memoria en uso a partir del cual no se guarda nada.
const MAX_LOAD: u32 = 80;

/// Hay memoria para guardar paginas (en modo prueba, siempre).
pub fn memory_allows(test: bool) -> bool {
    test || rsm_sys::system::memory_status().map_or(true, |m| m.available_physical >= MIN_FREE && m.load_percent < MAX_LOAD)
}

impl App {
    /// Congela la pagina de la pestana en vez de cerrarla o reutilizarla, si su documento es
    /// candidato. Devuelve `true` si la pestana se quedo sin pagina.
    pub(super) fn park_current(&mut self, w: usize, t: usize) -> bool {
        if !memory_allows(self.s.test) {
            return false;
        }
        let tab = &mut self.windows[w].tabs[t];
        let (Some(page), Some(i)) = (tab.page, tab.index) else { return false };
        let Some(doc) = self.s.procs.page_doc(page) else { return false };
        // Con un permiso sin contestar no se congela: el documento se va y nada se queda esperando.
        // Ni mientras capta: en la cache no tendria indicador.
        if tab.awaits_permission() || self.s.procs.capturing(page) {
            return false;
        }
        if !matches!(tab.view, View::Web) || !tab.cacheable || tab.entries.get(i).and_then(|e| e.doc) != Some((page, doc)) || self.s.procs.has_frames(page) {
            return false;
        }
        self.s.procs.freeze(page);
        tab.bfcache.push(Cached {
            page,
            doc,
            entry: i,
            security: tab.security.clone(),
            address_space: tab.address_space,
            zoom: tab.zoom,
            at: Instant::now(),
            confirmed: false,
        });
        tab.page = None;
        tab.audible = false;
        tab.locating = false;
        true
    }

    /// Vuelve a la entrada `j` desde la cache, si su documento esta en ella.
    pub(super) fn restore_cached(&mut self, w: usize, t: usize, j: usize, user: bool) -> bool {
        let tab = &self.windows[w].tabs[t];
        let Some((page, doc)) = tab.entries.get(j).and_then(|e| e.doc) else { return false };
        // Sin la confirmacion del renderer todavia, no se sabe si la pagina se congelo.
        if !tab.bfcache.iter().any(|c| c.page == page && c.doc == doc && c.confirmed) {
            return false;
        }
        if !self.s.procs.has_page(page) || self.s.procs.page_doc(page) != Some(doc) {
            self.windows[w].tabs[t].bfcache.retain(|c| c.page != page);
            self.s.procs.close_page(page);
            return false;
        }
        self.cancel_nav(w, t);
        let held = self.windows[w].tabs[t].page.and_then(|p| self.s.procs.content(p).cloned());
        if !self.park_current(w, t)
            && let Some(p) = self.windows[w].tabs[t].page.take()
        {
            self.s.procs.close_page(p);
        }
        let bm = self.s.profile.settings.show_bookmarks_bar;
        let home = self.s.profile.settings.show_home_button;
        let win = &mut self.windows[w];
        let dl = self.s.has_downloads(win.incognito);
        win.compute_layout(bm, home, dl);
        let (_, _, cw, ch) = win.layout.content_px;
        let (visible, scale) = (t == win.active, win.scale);
        let tab = &mut win.tabs[t];
        let Some(k) = tab.bfcache.iter().position(|c| c.page == page) else { return false };
        let c = tab.bfcache.remove(k);
        tab.held = held.map(|i| (i, Instant::now()));
        let held_shown = tab.held.is_some();
        tab.page = Some(page);
        self.s.procs.tab_page(tab.id, page);
        tab.view = View::Web;
        tab.security = c.security;
        tab.address_space = c.address_space;
        // El zoom que rige ahora para su sitio, que puede haber cambiado desde que se dejo.
        let host = tab.entries[j].url.host_str().unwrap_or("").to_string();
        let zoom = self.s.zoom_for(win.incognito, &host);
        tab.zoom = zoom;
        tab.loading = false;
        tab.progress = 1.0;
        tab.index = Some(j);
        tab.activated = false;
        tab.cacheable = true;
        tab.hover_url = None;
        tab.find_result = (0, 0);
        tab.hung = false;
        tab.dialog = None;
        tab.drop_permissions();
        if let Some(p) = tab.download_prompt.take() {
            p.reject();
        }
        tab.opener_popup_blocked = None;
        let url = tab.entries[j].url.clone();
        // Se dejo en otra entrada de su historial: ademas, `popstate` hasta esta.
        let same = (c.entry != j).then(|| tab.same_document_index(j)).flatten();
        self.s.procs.set_zoom(page, zoom);
        if visible {
            self.s.procs.resize(page, cw, ch, scale);
            self.s.procs.set_visible(page, true);
        }
        if held_shown {
            self.s.procs.hold_input(page);
        }
        self.s.procs.thaw(page);
        let view = self.windows[w].tabs[t].history_view();
        match same {
            // El documento estaba congelado: no se le puede cancelar.
            Some((p, d, index)) => {
                self.s.procs.restore_same_document(p, d, &url, index, view, crate::host::Traversal { user, cancelable: false });
            }
            None => self.s.procs.history_listed(page, c.doc, view),
        }
        let win = &mut self.windows[w];
        if visible {
            win.close_find();
            win.win.set_title(&win.tabs[t].window_title());
        }
        win.redraw();
        self.prune_bfcache();
        true
    }

    /// Paginas de la pestana ya congeladas (con la confirmacion del renderer).
    pub fn cached_pages(&self, w: usize, t: usize) -> usize {
        self.windows[w].tabs[t].bfcache.iter().filter(|c| c.confirmed).count()
    }

    /// Respuesta del renderer a una congelacion.
    pub(super) fn on_frozen(&mut self, page: PageId, ok: bool) {
        for win in &mut self.windows {
            for tab in &mut win.tabs {
                if let Some(k) = tab.bfcache.iter().position(|c| c.page == page) {
                    if ok {
                        tab.bfcache[k].confirmed = true;
                    } else {
                        tab.bfcache.remove(k);
                        self.s.procs.close_page(page);
                    }
                    return;
                }
            }
        }
    }

    /// Aplica el presupuesto: fuera lo caducado, lo que ya no esta en el historial, lo que
    /// sobra y, si falta memoria, todo.
    pub(super) fn prune_bfcache(&mut self) {
        let low = !memory_allows(self.s.test);
        let mut close = Vec::new();
        let mut all: Vec<(Instant, PageId)> = Vec::new();
        let procs = &self.s.procs;
        for win in &mut self.windows {
            for tab in &mut win.tabs {
                let entries = &tab.entries;
                tab.bfcache.retain(|c| {
                    let keep = !low && c.at.elapsed() < MAX_AGE && procs.has_page(c.page) && entries.iter().any(|e| e.doc == Some((c.page, c.doc)));
                    if !keep {
                        close.push(c.page);
                    }
                    keep
                });
                tab.bfcache.sort_by_key(|c| std::cmp::Reverse(c.at));
                let extra = tab.bfcache.len().saturating_sub(MAX_PER_TAB);
                close.extend(tab.bfcache.drain(tab.bfcache.len() - extra..).map(|c| c.page));
                all.extend(tab.bfcache.iter().map(|c| (c.at, c.page)));
            }
        }
        if all.len() > MAX_TOTAL {
            all.sort_by_key(|a| a.0);
            let old: Vec<PageId> = all[..all.len() - MAX_TOTAL].iter().map(|a| a.1).collect();
            for win in &mut self.windows {
                for tab in &mut win.tabs {
                    tab.bfcache.retain(|c| !old.contains(&c.page));
                }
            }
            close.extend(old);
        }
        for p in close {
            self.s.procs.close_page(p);
        }
    }

    /// Vacia la cache de una pestana.
    pub(super) fn evict_tab_bfcache(&mut self, w: usize, t: usize) {
        for c in std::mem::take(&mut self.windows[w].tabs[t].bfcache) {
            self.s.procs.close_page(c.page);
        }
    }

    /// Vacia todas las caches (al borrar datos o con poca memoria).
    pub(crate) fn evict_all_bfcache(&mut self) {
        for w in 0..self.windows.len() {
            for t in 0..self.windows[w].tabs.len() {
                self.evict_tab_bfcache(w, t);
            }
        }
    }
}
