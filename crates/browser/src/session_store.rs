//! El `sessionStorage` de las pestanas. Lo guarda el navegador, una copia por pestana, para que
//! cambiar de sitio (y de proceso) no lo pierda; con «continuar donde lo dejaste» pasa a la
//! siguiente sesion, cifrado, menos el de los sitios cuyos datos se borran al salir.

use crate::app::App;
use crate::app::tab::Tab;
use crate::app::window::BrowserWindow;
use crate::profile::{self, SessionArea};
use rsm_url::Url;

/// Bytes que se guardan como mucho de una pestana y de todas. Un origen que no quepa entero no se
/// guarda.
const MAX_SAVED_TAB: usize = 5 << 20;
const MAX_SAVED: usize = 16 << 20;

/// Lo que habia de una pestana al guardar: mientras no cambie, el archivo no se rehace.
#[derive(PartialEq, Eq)]
pub(crate) struct Stamp {
    window: u32,
    tab: u32,
    id: u64,
    url: String,
    version: u64,
    origins: Vec<String>,
}

impl App {
    /// Las ventanas normales en el orden en que se guardan y, de cada una, las pestanas que
    /// vuelven: las que tienen direccion.
    pub(crate) fn kept_tabs(&self) -> Vec<(&BrowserWindow, Vec<&Tab>)> {
        let mut normal: Vec<&BrowserWindow> = self.windows.iter().filter(|w| !w.incognito).collect();
        // La usada por ultima vez, al final: al restaurar queda encima y recibe lo que se abra.
        normal.sort_by_key(|w| w.focus_seq);
        // Sin pestanas (se cerro la ultima) la ventana no vuelve.
        let kept = normal.into_iter().map(|w| (w, w.tabs.iter().filter(|t| t.url().is_some()).collect::<Vec<_>>()));
        kept.filter(|w| !w.1.is_empty()).collect()
    }

    pub(crate) fn save_tab_storage(&mut self) {
        let mut stamps = Vec::new();
        let mut stores = Vec::new();
        if self.s.profile.settings.startup == profile::STARTUP_CONTINUE {
            let cookies = self.s.normal.client.cookies();
            let stays = |origin: &str| Url::parse(origin).ok().and_then(|u| u.host_str().map(|h| !cookies.clears_on_exit(h))) == Some(true);
            for (w, (_, tabs)) in self.kept_tabs().into_iter().enumerate() {
                for (i, tab) in tabs.into_iter().enumerate() {
                    let mut origins = tab.storage.origins();
                    origins.retain(|o| stays(o));
                    let Some(url) = tab.url().filter(|_| !origins.is_empty()) else { continue };
                    stamps.push(Stamp { window: w as u32, tab: i as u32, id: tab.id, url: url.as_str().into(), version: tab.storage.version(), origins });
                    stores.push(tab.storage.clone());
                }
            }
        }
        // Al arrancar no hay marcas: un archivo que ya no toca tener tambien se borra.
        if stamps == self.storage_stamps && !(stamps.is_empty() && !self.s.profile.session_storage.is_empty()) {
            return;
        }
        let mut room = MAX_SAVED;
        let areas = stamps.iter().zip(&stores).filter_map(|(stamp, store)| {
            let mut items = Vec::new();
            let mut left = MAX_SAVED_TAB.min(room);
            for origin in &stamp.origins {
                let area = store.area("", origin);
                let size: usize = area.iter().map(|(k, v)| origin.len() + k.len() + v.len()).sum();
                if size <= left && items.len() + area.len() <= rsm_protocol::wire::MAX_LIST {
                    left -= size;
                    room -= size;
                    items.extend(area.into_iter().map(|item| (origin.clone(), item)));
                }
            }
            (!items.is_empty()).then(|| SessionArea { window: stamp.window, tab: stamp.tab, url: stamp.url.clone(), items })
        });
        let areas = areas.collect();
        self.s.profile.save_session_storage(areas);
        self.storage_stamps = stamps;
    }
}

/// Devuelve a la pestana restaurada lo que tenia: es la `tab` de la ventana `window` de la sesion
/// guardada, en `url`.
pub(crate) fn restore(tab: &Tab, saved: &[SessionArea], window: usize, index: usize, url: &str) {
    let found = saved.iter().find(|a| a.window as usize == window && a.tab as usize == index && a.url == url);
    if let Some(a) = found {
        tab.storage.load(a.items.iter().map(|(o, (k, v))| (String::new(), o.clone(), k.clone(), v.clone())).collect());
    }
}
