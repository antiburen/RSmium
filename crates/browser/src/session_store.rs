//! Lo que la sesion guarda de cada pestana ademas de su direccion: su atras y adelante (con
//! `history.state` y el desplazamiento) y su `sessionStorage`. El segundo lo guarda el
//! navegador mientras la pestana vive, para que cambiar de sitio (y de proceso) no lo pierda.
//! A disco solo van con «continuar donde lo dejaste», cifrados, nunca los de incognito ni lo
//! que las paginas guardaron de sitios cuyos datos se borran al salir.

use crate::app::App;
use crate::app::tab::{Entry, Tab, Transition};
use crate::app::window::BrowserWindow;
use crate::form_privacy;
use crate::profile::{self, Profile, SessionArea, SessionBack, SessionEntry, SessionForm, SessionScroll, SessionTab};
use crate::storage::LocalStorage;
use rsm_host::frame_forms::{self, FrameForm};
use rsm_protocol::{Bytes, limits};
use rsm_url::{Origin, Url};
use std::sync::Arc;

/// Entradas del historial que se guardan a cada lado de la actual (como Chrome).
const SAVED_AROUND: usize = 6;
/// Bytes que se guardan como mucho del historial de todas las pestanas.
const MAX_SAVED_HISTORY: usize = 16 << 20;
/// Bytes que se guardan como mucho de lo escrito en formularios, de todas.
const MAX_SAVED_FORMS: usize = 4 << 20;

/// Bytes que se guardan como mucho de una pestana y de todas. Un origen que no quepa entero no se
/// guarda.
const MAX_SAVED_TAB: usize = 5 << 20;
const MAX_SAVED: usize = 16 << 20;

/// Lo que habia de una pestana al guardar: mientras no cambie, el archivo no se rehace.
#[derive(PartialEq, Eq)]
struct Stamp {
    window: u32,
    tab: u32,
    id: u64,
    url: String,
    version: u64,
    origins: Vec<String>,
}

/// Lo que habia del atras y adelante de una pestana al guardarlo.
#[derive(PartialEq, Eq)]
struct BackStamp {
    window: u32,
    tab: u32,
    id: u64,
    version: u64,
    index: Option<usize>,
    /// Que entradas de las que se guardan son de sitios cuyo estado no se guarda.
    forgotten: u16,
}

/// Las marcas de lo que hay escrito en disco de las pestanas.
#[derive(Default)]
pub(crate) struct Written {
    storage: Vec<Stamp>,
    back: Vec<BackStamp>,
    scrolls: Vec<u64>,
    forms: Vec<u64>,
}

/// Lo que hay que escribir del historial de las pestanas (`None`: no ha cambiado) y las marcas
/// que valdran una vez escrito.
struct Pending {
    stamps: Vec<BackStamp>,
    scrolls: Vec<u64>,
    forms: Vec<u64>,
    back: Option<Vec<SessionBack>>,
    moved: Option<Vec<SessionScroll>>,
    typed: Option<Vec<SessionForm>>,
}

impl Written {
    /// El archivo de formularios ya no es el que dicen las marcas.
    pub(crate) fn forget_forms(&mut self) {
        self.forms.clear();
    }

    // Lo que no se pueda escribir (disco lleno, archivo ocupado) se queda sin marcar, y asi se
    // reintenta en la siguiente vuelta.
    fn write_history(&mut self, profile: &mut Profile, pending: Pending) {
        let back = pending.back.is_none_or(|b| profile.save_session_back(&b));
        let moved = pending.moved.is_none_or(|m| profile.save_session_scroll(&m));
        let typed = pending.typed.is_none_or(|t| profile.save_session_forms(&t));
        if back {
            self.back = pending.stamps;
            if moved {
                self.scrolls = pending.scrolls;
            }
        }
        if typed {
            self.forms = pending.forms;
        } else {
            self.forms.clear();
        }
    }

    fn write_storage(&mut self, profile: &mut Profile, stamps: Vec<Stamp>, areas: &[SessionArea]) {
        if profile.save_session_storage(areas) {
            self.storage = stamps;
        }
    }
}

/// Lo guardado de las pestanas, mientras se restauran.
pub(crate) struct SavedTabs {
    storage: Vec<SessionArea>,
    history: Vec<SessionBack>,
    scrolls: Vec<SessionScroll>,
    forms: Vec<SessionForm>,
}

impl SavedTabs {
    /// Devuelve a `tab`, la `index` de la ventana `window` de la sesion guardada, su historial y su
    /// `sessionStorage`. Lo de otra direccion no es suyo (una version anterior puede haber
    /// cambiado la sesion sin tocar lo demas).
    pub(crate) fn restore(&self, tab: &mut Tab, window: usize, index: usize, saved: &SessionTab, url: &Url) {
        let same = |w: u32, t: u32, u: &str| w as usize == window && t as usize == index && u == saved.url;
        if let Some(a) = self.storage.iter().find(|a| same(a.window, a.tab, &a.url)) {
            tab.storage.load(a.items.iter().map(|(o, (k, v))| (String::new(), o.clone(), k.clone(), v.clone())).collect());
        }
        let back = self.history.iter().find(|b| same(b.window, b.tab, &b.url));
        let back = back.filter(|b| b.current as usize <= 2 * SAVED_AROUND);
        let back = back.filter(|b| b.entries.get(b.current as usize).is_some_and(|e| e.url == saved.url));
        let Some(b) = back else {
            let entry = Entry { url: url.clone(), title: saved.title.clone(), favicon: None, post: false, doc: None, state: Default::default() };
            return tab.commit_entry(entry, Transition::Generated, false);
        };
        let mut current = 0;
        for (k, e) in b.entries.iter().enumerate().take(2 * SAVED_AROUND + 1) {
            let Ok(url) = Url::parse(&e.url) else { continue };
            if k == b.current as usize {
                current = tab.entries.len();
            }
            tab.commit_entry(entry_from(e, url), Transition::Generated, false);
            // Restaurar no es volver a visitarla.
            if let Some(restored) = tab.entries.last_mut() {
                restored.state.visited = e.visited;
                let mine = |f: &&SessionForm| same(f.window, f.tab, &f.tab_url) && f.key == e.key && f.form.is_valid();
                let top = self.forms.iter().filter(mine).find(|f| f.frame.is_empty() && f.form.url == e.url);
                restored.state.form = top.map(|f| Arc::new(f.form.clone()));
                for f in self.forms.iter().filter(mine).filter(|f| !f.frame.is_empty()) {
                    frame_forms::keep(&mut restored.state.frames, FrameForm { path: f.frame.clone(), form: f.form.clone() }, false);
                }
            }
        }
        tab.index = Some(current);
        // El desplazamiento que cambio despues de escribir el historial.
        if let Some(s) = self.scrolls.iter().find(|s| same(s.window, s.tab, &s.url))
            && let Some(entry) = tab.entries.get_mut(current)
        {
            entry.state.scroll = (finite(s.at.0), finite(s.at.1));
        }
    }
}

fn finite(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// La entrada guardada. Lo que no quepa en los topes de ahora se deja fuera.
fn entry_from(e: &SessionEntry, url: Url) -> Entry {
    // Uno que no se entiende ("null") es opaco: no comparte nada con nadie.
    let origin = e.origin.as_deref().map(|o| Url::parse(o).map_or_else(|_| Origin::new_opaque(), |u| u.origin()));
    let opaque = origin.as_ref().is_some_and(Origin::is_opaque);
    let name = |n: &String| if n.len() <= limits::MAX_HISTORY_KEY { n.clone() } else { String::new() };
    let state = |s: &Bytes| if !opaque && s.0.len() <= limits::MAX_HISTORY_STATE { s.0.clone() } else { Vec::new() };
    let state = crate::history::EntryState {
        key: name(&e.key),
        id: name(&e.id),
        origin,
        state: state(&e.state),
        history_state: state(&e.history_state),
        scroll: (finite(e.scroll.0), finite(e.scroll.1)),
        skip: e.skip,
        visited: e.visited,
        form: None,
        frames: Arc::default(),
        no_store: false,
        group: e.group,
        saved: None,
        sent: None,
        declined: false,
    };
    Entry { url, title: e.title.clone(), favicon: None, post: e.post, doc: None, state }
}

/// Las entradas de alrededor de la actual. `room`: lo que queda del tope; `forgotten`: los
/// sitios cuyo estado no se guarda. `None` si no cabe ni la actual.
fn back_of(tab: &Tab, room: &mut usize, forgotten: impl Fn(&str) -> bool) -> Option<(Vec<SessionEntry>, u32)> {
    let at = tab.index?;
    let first = at.saturating_sub(SAVED_AROUND);
    let (mut entries, mut current) = (Vec::new(), None);
    for (k, e) in tab.entries.iter().enumerate().skip(first).take(at - first + 1 + SAVED_AROUND) {
        let origin = e.state.origin.as_ref().map(Origin::serialize);
        let base = e.url.as_str().len() + e.title.len();
        if base > *room {
            continue;
        }
        *room -= base;
        let opaque = e.state.origin.clone().unwrap_or_else(|| e.url.origin()).is_opaque();
        let size = e.state.state.len() + e.state.history_state.len();
        let keep = !opaque && !e.url.host_str().is_some_and(&forgotten) && size <= *room;
        let state = |s: &Vec<u8>| Bytes(if keep { s.clone() } else { Vec::new() });
        if keep {
            *room -= size;
        }
        if k == at {
            current = Some(entries.len() as u32);
        }
        entries.push(SessionEntry {
            url: e.url.as_str().into(),
            title: e.title.clone(),
            key: e.state.key.clone(),
            id: e.state.id.clone(),
            origin,
            state: state(&e.state.state),
            history_state: state(&e.state.history_state),
            scroll: e.state.scroll,
            skip: e.state.skip,
            visited: e.state.visited,
            group: e.state.group,
            post: e.post,
        });
    }
    current.map(|c| (entries, c))
}

/// Lo escrito en las entradas que se guardan de cada pestana: la actual de cada una primero y,
/// si queda sitio, las demas. Nada de los sitios cuyos datos se borran al salir.
fn forms_of(stamps: &[BackStamp], tabs: &[&Tab], forgotten: impl Fn(&str) -> bool) -> Vec<SessionForm> {
    let mut room = MAX_SAVED_FORMS;
    let mut out = Vec::new();
    for around in 0..=SAVED_AROUND {
        for (stamp, tab) in stamps.iter().zip(tabs) {
            let (Some(at), Some(url)) = (tab.index, tab.url()) else { continue };
            let sides = [at.checked_sub(around), (around > 0).then(|| at + around)];
            for e in sides.into_iter().flatten().filter_map(|i| tab.entries.get(i)) {
                if e.state.no_store || e.url.host_str().is_some_and(&forgotten) {
                    continue;
                }
                let top = e.state.form.as_deref().filter(|f| f.url == e.url.as_str());
                for (frame, form) in form_privacy::page_for_disk(top, &e.state.frames) {
                    let size = form.size();
                    let gone = !frame.is_empty() && Url::parse(&form.url).is_ok_and(|u| u.host_str().is_some_and(&forgotten));
                    if form.controls.is_empty() || size > room || gone {
                        continue;
                    }
                    room -= size;
                    let (window, tab, tab_url, key) = (stamp.window, stamp.tab, url.as_str().into(), e.state.key.clone());
                    out.push(SessionForm { window, tab, tab_url, key, frame, form });
                }
            }
        }
    }
    out
}

impl Tab {
    /// Su `sessionStorage`, para una pagina nueva. La primera de una ventana abierta por otra
    /// pagina lo estrena con una copia del de ella.
    pub(crate) fn storage_for_page(&mut self) -> Arc<LocalStorage> {
        if let Some(from) = self.opener_storage.take() {
            self.storage.copy_from(&from);
        }
        self.storage.clone()
    }
}

impl App {
    /// Lo guardado en disco: se lee solo para restaurar y no se queda en memoria.
    pub(crate) fn saved_tab_data(&self) -> SavedTabs {
        let profile = &self.s.profile;
        let forms = if profile.keep_form_text { profile.read_session_forms() } else { Vec::new() };
        SavedTabs { storage: profile.read_session_storage(), history: profile.read_session_back(), scrolls: profile.read_session_scroll(), forms }
    }

    /// Pone al dia lo que hay en disco de las pestanas.
    pub(crate) fn save_tab_data(&mut self) {
        self.save_tab_storage();
        self.save_tab_history();
    }

    /// Solo se codifica y se escribe lo que cambio: sin cambios, nada; si solo cambio el
    /// desplazamiento, un archivo pequeno con el de cada entrada actual.
    fn save_tab_history(&mut self) {
        let (mut stamps, mut scrolls, mut forms, mut tabs) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        if self.s.profile.settings.startup == profile::STARTUP_CONTINUE {
            let cookies = self.s.normal.client.cookies();
            for (w, (_, kept)) in self.kept_tabs().into_iter().enumerate() {
                for (i, tab) in kept.into_iter().enumerate() {
                    let first = tab.index.unwrap_or(0).saturating_sub(SAVED_AROUND);
                    let saved = tab.entries.iter().skip(first).take(2 * SAVED_AROUND + 1).enumerate();
                    let forgotten = saved.filter(|(_, e)| e.url.host_str().is_some_and(|h| cookies.clears_on_exit(h))).fold(0, |m, (k, _)| m | 1 << k);
                    stamps.push(BackStamp { window: w as u32, tab: i as u32, id: tab.id, version: tab.entries.version(), index: tab.index, forgotten });
                    scrolls.push(tab.entries.scrolls());
                    forms.push(tab.entries.forms());
                    tabs.push(tab);
                }
            }
        }
        let cookies = self.s.normal.client.cookies();
        let forgotten = |h: &str| cookies.clears_on_exit(h);
        // Al arrancar no hay marcas: un archivo que ya no toca tener tambien se borra.
        let rebuild = stamps != self.written.back || (stamps.is_empty() && self.s.profile.has_session_back());
        // Lo escrito en formularios: su archivo aparte, que se rehace con el historial o cuando
        // cambia algo de lo escrito; sin «continuar» o con el ajuste apagado no hay.
        let keep = self.s.profile.keep_form_text && !stamps.is_empty();
        let typed = if keep && (rebuild || forms != self.written.forms) {
            Some(forms_of(&stamps, &tabs, forgotten))
        } else {
            (!keep && self.s.profile.has_session_forms()).then(Vec::new)
        };
        let back: Option<Vec<SessionBack>> = rebuild.then(|| {
            let mut room = MAX_SAVED_HISTORY;
            stamps
                .iter()
                .zip(&tabs)
                .filter_map(|(stamp, tab)| {
                    let url = tab.url()?.as_str().into();
                    let (entries, current) = back_of(tab, &mut room, forgotten)?;
                    Some(SessionBack { window: stamp.window, tab: stamp.tab, url, entries, current })
                })
                .collect()
        });
        let moved: Option<Vec<SessionScroll>> = (!rebuild && scrolls != self.written.scrolls).then(|| {
            stamps
                .iter()
                .zip(&tabs)
                .filter_map(|(stamp, tab)| {
                    let entry = tab.entry()?;
                    Some(SessionScroll { window: stamp.window, tab: stamp.tab, url: entry.url.as_str().into(), at: entry.state.scroll })
                })
                .collect()
        });
        let pending = Pending { stamps, scrolls, forms, back, moved, typed };
        self.written.write_history(&mut self.s.profile, pending);
    }

    /// Tras borrar el historial desde `since`: lo de ese periodo tampoco queda en el atras y
    /// adelante de las pestanas abiertas, ni en el disco.
    pub(crate) fn forget_tab_history(&mut self, since: i64) {
        for tab in self.normal_tabs_mut() {
            tab.forget_since(since);
            // Lo escrito no tiene fecha: se va todo.
            for e in &mut tab.entries {
                e.state.form = None;
                e.state.frames = Arc::default();
            }
        }
    }

    /// Tras quitar una direccion del historial: tampoco queda en el atras y adelante.
    pub(crate) fn forget_tab_url(&mut self, url: &str) {
        for tab in self.normal_tabs_mut() {
            tab.forget_entries(|e| e.url.as_str() == url);
        }
    }

    fn normal_tabs_mut(&mut self) -> impl Iterator<Item = &mut Tab> {
        self.windows.iter_mut().filter(|w| !w.incognito).flat_map(|w| &mut w.tabs)
    }

    /// Tras borrar los datos de `host`: ni su `sessionStorage` ni el estado de sus entradas.
    pub(crate) fn forget_tab_data(&mut self, incognito: bool, host: &str) {
        for tab in self.windows.iter_mut().filter(|w| w.incognito == incognito).flat_map(|w| &mut w.tabs) {
            tab.storage.clear_host(host);
            for e in tab.entries.iter_mut().filter(|e| e.url.host_str() == Some(host)) {
                (e.state.state, e.state.history_state, e.state.form) = (Vec::new(), Vec::new(), None);
            }
            // Lo de los marcos es del mismo sitio que la entrada: se va con el sitio entero.
            let site = rsm_net::ClearFilter::site(host);
            let framed = |e: &Entry| !e.state.frames.is_empty() && e.url.host_str().is_some_and(|h| site.site_matches(h));
            if tab.entries.iter().any(framed) {
                tab.entries.iter_mut().filter(|e| framed(e)).for_each(|e| e.state.frames = Arc::default());
            }
        }
    }

    /// Tras borrar los datos de todos los sitios.
    pub(crate) fn clear_tab_data(&mut self, incognito: bool) {
        for tab in self.windows.iter_mut().filter(|w| w.incognito == incognito).flat_map(|w| &mut w.tabs) {
            tab.storage.clear();
            for e in &mut tab.entries {
                (e.state.state, e.state.history_state, e.state.form) = (Vec::new(), Vec::new(), None);
                e.state.frames = Arc::default();
            }
        }
    }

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

    fn save_tab_storage(&mut self) {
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
        if stamps == self.written.storage && !(stamps.is_empty() && self.s.profile.has_session_storage()) {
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
        let areas: Vec<SessionArea> = areas.collect();
        self.written.write_storage(&mut self.s.profile, stamps, &areas);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(url: &str, visited: i64) -> SessionEntry {
        SessionEntry {
            url: url.into(),
            title: String::new(),
            key: String::new(),
            id: String::new(),
            origin: None,
            state: Bytes(Vec::new()),
            history_state: Bytes(Vec::new()),
            scroll: (0.0, 0.0),
            skip: false,
            visited,
            group: 0,
            post: false,
        }
    }

    #[test]
    fn deleting_a_period_of_history_keeps_the_older_entries_of_a_restored_tab() {
        let mut entries = vec![saved("data:text/plain,vieja", 100), saved("https://a.test/reciente", 200), saved("https://a.test/actual", 300)];
        entries[1].skip = true;
        let back = SessionBack { window: 0, tab: 0, url: "https://a.test/actual".into(), entries, current: 2 };
        let data = SavedTabs { storage: Vec::new(), history: vec![back], scrolls: Vec::new(), forms: Vec::new() };
        let session = SessionTab { url: "https://a.test/actual".into(), title: String::new(), pinned: false };
        let mut tab = Tab::new(1);
        data.restore(&mut tab, 0, 0, &session, &Url::parse(&session.url).unwrap());
        let urls = |t: &Tab| t.entries.iter().map(|e| e.url.as_str().to_string()).collect::<Vec<_>>();
        assert_eq!(tab.entries.iter().map(|e| e.state.visited).collect::<Vec<_>>(), [100, 200, 300]);
        assert_eq!(tab.interface_target(-1), Some(0), "lo que se saltaba se sigue saltando");
        tab.forget_since(150);
        assert_eq!(urls(&tab), ["data:text/plain,vieja", "https://a.test/actual"]);
        assert_eq!(tab.index, Some(1));
        // Una nueva queda con la hora de ahora, y borrarlo todo no quita la actual.
        let entry =
            Entry { url: Url::parse("https://a.test/nueva").unwrap(), title: String::new(), favicon: None, post: false, doc: None, state: Default::default() };
        tab.commit_entry(entry, Transition::Typed, false);
        assert!(tab.entry().is_some_and(|e| e.state.visited > 300));
        tab.forget_since(i64::MIN);
        assert_eq!(urls(&tab), ["https://a.test/nueva"]);
    }

    #[test]
    fn a_write_that_fails_is_tried_again() {
        let dir = std::env::temp_dir().join(format!("rsm-sesion-reintento-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut profile = Profile::open(&dir);
        // Una carpeta donde va un archivo impide escribirlo.
        let files = ["sesion-historial.bin", "sesion-desplazamiento.bin", "sesion-formularios.bin", "sesion-almacen.bin"].map(|f| dir.join(f));
        let block = |on: bool| {
            for f in &files {
                if on { std::fs::create_dir_all(f).unwrap() } else { std::fs::remove_dir(f).unwrap() }
            }
        };
        let mark = || BackStamp { window: 0, tab: 0, id: 1, version: 1, index: Some(0), forgotten: 0 };
        let stamp = || Stamp { window: 0, tab: 0, id: 1, url: "https://a.test/".into(), version: 1, origins: Vec::new() };
        let entries = || SessionBack { window: 0, tab: 0, url: "https://a.test/".into(), entries: vec![saved("https://a.test/", 100)], current: 0 };
        let area = [SessionArea { window: 0, tab: 0, url: "https://a.test/".into(), items: vec![("https://a.test".into(), ("k".into(), "v".into()))] }];
        let typed = || {
            let form = rsm_protocol::FormState { url: "https://a.test/".into(), controls: Vec::new() };
            SessionForm { window: 0, tab: 0, tab_url: "https://a.test/".into(), key: "k".into(), frame: Vec::new(), form }
        };
        let whole = || Pending { stamps: vec![mark()], scrolls: vec![1], forms: vec![1], back: Some(vec![entries()]), moved: None, typed: Some(vec![typed()]) };
        let scroll = || {
            let at = SessionScroll { window: 0, tab: 0, url: "https://a.test/".into(), at: (0.0, 9.0) };
            Pending { stamps: vec![mark()], scrolls: vec![2], forms: vec![1], back: None, moved: Some(vec![at]), typed: None }
        };
        let mut written = Written::default();
        block(true);
        written.write_history(&mut profile, whole());
        written.write_storage(&mut profile, vec![stamp()], &area);
        assert!(written.back.is_empty() && written.scrolls.is_empty() && written.forms.is_empty() && written.storage.is_empty());
        block(false);
        written.write_history(&mut profile, whole());
        written.write_storage(&mut profile, vec![stamp()], &area);
        assert!(written.back == [mark()] && written.scrolls == [1] && written.forms == [1] && written.storage == [stamp()]);
        assert!(files[0].is_file() && files[2].is_file() && files[3].is_file());
        // Solo el desplazamiento.
        std::fs::create_dir_all(&files[1]).unwrap();
        written.write_history(&mut profile, scroll());
        assert_eq!(written.scrolls, [1]);
        std::fs::remove_dir(&files[1]).unwrap();
        written.write_history(&mut profile, scroll());
        assert_eq!(written.scrolls, [2]);
        assert_eq!(profile.read_session_scroll().len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_later_scroll_wins_and_scrolling_is_not_a_change_of_the_entries() {
        let back = SessionBack { window: 0, tab: 0, url: "https://a.test/".into(), entries: vec![saved("https://a.test/", 100)], current: 0 };
        let later = SessionScroll { window: 0, tab: 0, url: "https://a.test/".into(), at: (0.0, 50.0) };
        let data = SavedTabs { storage: Vec::new(), history: vec![back], scrolls: vec![later], forms: Vec::new() };
        let session = SessionTab { url: "https://a.test/".into(), title: String::new(), pinned: false };
        let mut tab = Tab::new(1);
        data.restore(&mut tab, 0, 0, &session, &Url::parse(&session.url).unwrap());
        assert_eq!(tab.entry().map(|e| e.state.scroll), Some((0.0, 50.0)));
        tab.entries[0].doc = Some((1, 1));
        let was = (tab.entries.version(), tab.entries.scrolls());
        // Ni el mismo desplazamiento ni un gesto sin entradas que devolver cambian nada.
        tab.note_scroll(1, (0.0, 50.0));
        tab.user_activates();
        assert_eq!((tab.entries.version(), tab.entries.scrolls()), was);
        tab.note_scroll(1, (0.0, 80.0));
        assert_eq!((tab.entries.version(), tab.entries.scrolls()), (was.0, was.1 + 1));
    }
}
