//! Lo del perfil que estaba y no se pudo leer (tomado por otro programa, o sin descifrar): no se
//! escribe encima, se vuelve a intentar y, al leerlo, se junta con lo de esta sesion. Lo que se
//! borro mientras tanto se aplica antes de juntar, y se recuerda entre arranques.
//!
//! Lo nuevo de mientras tanto se guarda al lado ([`rsm_sys::replace::beside`]) y se carga al
//! arrancar, asi que no se olvida aunque lo de antes no se lea nunca. En cuanto este se lee (o se
//! da por perdido y se aparta) y lo junto queda escrito en su sitio, el de al lado sobra.

use super::*;
use crate::pending::{self, Backoff, Note, Notes};
use crate::storage::LocalStorage;
use std::cell::Cell;

/// Clases de borrado apuntado: una direccion, lo de desde `since`, los permisos de una clave y
/// «restablecer permisos».
const URL: u8 = 1;
const SINCE: u8 = 2;
pub(super) const PERMISSIONS: u8 = 3;
pub(super) const SITES: u8 = 4;

/// Los archivos de las pestanas de la sesion, como bits.
pub(super) const BACK: u8 = 1;
pub(super) const FORMS: u8 = 2;
pub(super) const AREAS: u8 = 4;
pub(super) const SCROLL: u8 = 8;

/// Los demas archivos que pueden tener algo guardado al lado.
pub(super) const HISTORY: u16 = 16;
pub(super) const BOOKMARKS: u16 = 32;
pub(super) const DOWNLOADS: u16 = 64;
pub(super) const SESSION: u16 = 128;
pub(super) const STORAGE: u16 = 256;

/// Quita de unos permisos las decisiones de los sitios.
pub type ResetSites = fn(&mut Vec<(String, u32)>);

#[derive(Default)]
pub(super) struct Unread {
    /// Con `Some`, no se ha leido todavia; dentro, lo que se le ha borrado desde entonces.
    pub settings: Option<Notes>,
    /// Con los ajustes sin leer, los de la copia de los que partio la sesion.
    pub base: Option<Settings>,
    pub history: Option<Notes>,
    pub bookmarks: Option<Notes>,
    pub downloads: Option<Notes>,
    /// La sesion guardada: ni se restaura ni se escribe encima.
    pub session: Option<Notes>,
    /// Lo escrito en formularios que se mando borrar y aun no se ha podido.
    pub forms: Option<Notes>,
    /// `localStorage`, que vive en [`LocalStorage`].
    storage: Option<Notes>,
    storage_retry: Backoff,
    /// Los de las pestanas que no se han podido leer: no se reescriben.
    pub tabs: Cell<u8>,
    /// Los que tienen lo nuevo guardado al lado.
    pub beside: Cell<u16>,
    /// Los de al lado que no se han podido leer: tampoco esos se reescriben.
    pub blocked: Cell<u16>,
    /// La sesion de antes, leida cuando ya habia otra mas nueva al lado.
    pub older: Vec<SessionWindow>,
    pub reset: Option<ResetSites>,
    retry: Backoff,
    /// Esperar a quien tenga tomado un archivo: al arrancar y al salir, no a media sesion.
    pub patient: bool,
}

impl Unread {
    pub(super) fn all(dir: &Path, reset: Option<ResetSites>) -> Unread {
        let notes = |file| Some(Notes::open(&dir.join(file)));
        Unread {
            settings: notes(F_SETTINGS),
            history: notes(F_HISTORY),
            bookmarks: notes(F_BOOKMARKS),
            downloads: notes(F_DOWNLOADS),
            session: notes(F_SESSION),
            forms: notes(F_SESSION_FORMS).filter(Notes::all),
            patient: true,
            reset,
            ..Unread::default()
        }
    }

    fn any(&self) -> bool {
        [&self.settings, &self.history, &self.bookmarks, &self.downloads, &self.session, &self.forms].iter().any(|n| n.is_some())
    }
}

/// Lo que se ha leido y el navegador tiene que poner en su sitio.
#[derive(Default)]
pub struct Recovered {
    pub settings: bool,
    /// La sesion guardada.
    pub session: Vec<SessionWindow>,
    /// Las descargas guardadas, con los numeros que tenian.
    pub downloads: Vec<DownloadRecord>,
}

/// Lee y decodifica un archivo; dentro, `None` si no esta (o estaba danado y se ha apartado).
/// `None`: ahora no se puede.
pub(super) fn read_state<T>(path: &Path, entropy: Option<&[u8]>, patient: bool, decode: impl Fn(&[u8]) -> Option<T>) -> Option<Option<T>> {
    let read = if patient { read_file } else { read_file_now };
    let value = match read(path, entropy) {
        Stored::Value(data) => decode(&data),
        Stored::Missing => return Some(None),
        Stored::Unread => return None,
        Stored::Damaged => None,
    };
    match value {
        Some(v) => Some(Some(v)),
        None => pending::set_aside(path).then_some(None),
    }
}

/// [`read_state`] de un archivo con sus borrados apuntados: el que se mando borrar entero no se
/// lee, se borra.
fn saved<T>(notes: &mut Notes, path: &Path, entropy: Option<&[u8]>, patient: bool, decode: impl Fn(&[u8]) -> Option<T>) -> Option<Option<T>> {
    if !notes.ready(patient) {
        return None;
    }
    if notes.all() {
        return notes.erase(path).then_some(None);
    }
    read_state(path, entropy, patient, decode)
}

/// Cumple en `settings` los borrados apuntados.
pub(super) fn apply_notes(settings: &mut Settings, notes: &Notes, reset: Option<ResetSites>) {
    for note in notes.list() {
        match (note.kind, reset) {
            (PERMISSIONS, _) => settings.permissions.retain(|(k, _)| *k != note.what),
            (SITES, Some(reset)) => reset(&mut settings.permissions),
            _ => {}
        }
    }
}

fn set(bits: &Cell<u16>, bit: u16, on: bool) {
    bits.set(if on { bits.get() | bit } else { bits.get() & !bit });
}

impl Profile {
    /// Lo que se guardo al lado de `name` mientras no se podia leer (`bit` lo identifica).
    pub(super) fn read_beside<T>(&self, name: &str, entropy: &[u8], bit: u16, decode: impl Fn(&[u8]) -> Option<T>) -> Option<T> {
        let path = rsm_sys::replace::beside(&self.dir.as_ref()?.join(name));
        match read_state(&path, Some(entropy), true, decode) {
            Some(value) => {
                set(&self.unread.beside, bit, value.is_some());
                value
            }
            None => {
                set(&self.unread.blocked, bit, true);
                None
            }
        }
    }

    /// Guarda lo de `name`: en su sitio o, sin haber leido lo que habia (`unread`), al lado. `None`
    /// borra el archivo. `false` si no se ha podido.
    pub(super) fn put(&self, name: &str, entropy: &[u8], bit: u16, unread: bool, data: Option<Vec<u8>>) -> bool {
        let Some(dir) = &self.dir else { return true };
        let path = dir.join(name);
        let side = rsm_sys::replace::beside(&path);
        let blocked = self.unread.blocked.get() & bit != 0;
        if unread {
            let written = !blocked && put_file(&side, entropy, data);
            if written {
                set(&self.unread.beside, bit, true);
            }
            return written;
        }
        let written = put_file(&path, entropy, data);
        // Lo de al lado ya esta junto con lo escrito.
        if written && !blocked && rsm_sys::replace::remove(&side).is_ok() {
            set(&self.unread.beside, bit, false);
        }
        written
    }

    /// La sesion de antes, ya leida al abrir cuando habia otra mas nueva al lado: la restaurada es
    /// esta otra.
    pub fn take_older(&mut self) -> Vec<SessionWindow> {
        std::mem::take(&mut self.unread.older)
    }

    /// Hay algo que solo esta al lado, porque lo de antes sigue sin leer.
    pub(super) fn only_beside(&self) -> bool {
        let u = &self.unread;
        let waiting = [(&u.history, HISTORY), (&u.bookmarks, BOOKMARKS), (&u.downloads, DOWNLOADS), (&u.session, SESSION)];
        waiting.iter().any(|(notes, bit)| notes.is_some() && u.beside.get() & bit != 0)
    }

    /// Antes de leer: lo que quedo al lado en arranques anteriores.
    pub(super) fn read_all_beside(&mut self) {
        if let Some(entries) = self.read_beside(F_HISTORY, E_HISTORY, HISTORY, |d| decode_chunks::<HistoryEntry>(d, MAX_HISTORY)) {
            self.history = History::from_entries(entries);
        }
        if let Some(bookmarks) = self.read_beside(F_BOOKMARKS, E_BOOKMARKS, BOOKMARKS, |d| decode_chunks::<Bookmark>(d, MAX_BOOKMARKS)) {
            self.bookmarks = bookmarks;
        }
        if let Some(mut downloads) = self.read_beside(F_DOWNLOADS, E_DOWNLOADS, DOWNLOADS, |d| decode::<Vec<DownloadRecord>>(d).ok()) {
            for r in downloads.iter_mut().filter(|r| r.state == DL_IN_PROGRESS) {
                r.state = DL_FAILED;
            }
            self.downloads = downloads;
        }
        if let Some(windows) = self.read_beside(F_SESSION, E_SESSION, SESSION, |d| decode::<Vec<SessionWindow>>(d).ok()) {
            self.session = windows;
        }
    }

    /// Junta lo leido al arrancar (`saved`) con lo que habia al lado, ya puesto.
    pub(super) fn join_saved(&mut self, saved: Recovered) {
        let mut fresh = std::mem::take(&mut self.downloads);
        self.downloads = saved.downloads;
        fresh.retain(|f| !self.downloads.iter().any(|d| d.url == f.url && d.path == f.path && d.started == f.started));
        let mut id = self.downloads.iter().map(|d| d.id).max().unwrap_or(0);
        for mut r in fresh {
            id = id.saturating_add(1);
            r.id = id;
            self.downloads.push(r);
        }
        if self.unread.beside.get() & SESSION != 0 {
            // La de al lado es la mas nueva: se restaura ella; la de antes, a las cerradas.
            self.unread.older = saved.session;
            self.session_unsaved = self.unread.session.is_none();
        } else {
            self.session = saved.session;
        }
    }

    /// Carga en `storage` el `localStorage` guardado. Si no se puede leer queda retenido: no se
    /// escribe encima y lo que se borre se apunta.
    pub fn open_storage(&mut self, storage: &LocalStorage) {
        let Some(dir) = &self.dir else { return };
        self.unread.storage = Some(Notes::open(&dir.join(F_STORAGE)));
        storage.hold();
        if let Some(items) = self.read_beside(F_STORAGE, E_STORAGE, STORAGE, decode_storage) {
            storage.load(items);
        }
        self.reread_storage(storage, true, |_| false);
    }

    /// Lo que se pueda hacer con el `localStorage` retenido (`now`: aunque aun no toque). `goes`:
    /// los origenes que no pasan de una sesion a otra.
    pub fn reread_storage(&mut self, storage: &LocalStorage, now: bool, goes: impl Fn(&str) -> bool) {
        let Some(path) = self.dir.as_ref().map(|d| d.join(F_STORAGE)) else { return };
        let Some(mut notes) = self.unread.storage.take() else { return };
        let gone = storage.take_gone();
        if gone.iter().any(|n| n.kind == pending::ALL) {
            // Borrarlo todo no necesita leerlo; si no se deja, queda apuntado.
            let _ = notes.erase(&path);
        }
        notes.add_all(gone);
        let read = if now || self.unread.storage_retry.ready() { saved(&mut notes, &path, Some(E_STORAGE), now, decode_storage) } else { None };
        let Some(saved) = read else {
            self.unread.storage = Some(notes);
            return;
        };
        let mut items = saved.unwrap_or_default();
        items.retain(|(_, origin, ..)| !goes(origin));
        storage.release(items, notes.list());
        notes.done();
    }

    /// Lee lo que falte y lo junta con lo que hay.
    pub(super) fn read_pending(&mut self) -> Recovered {
        let mut got = Recovered::default();
        let Some(dir) = self.dir.clone() else { return got };
        self.read_settings(&dir, &mut got);
        self.read_history(&dir);
        self.read_bookmarks(&dir);
        self.read_downloads(&dir, &mut got);
        self.read_session(&dir, &mut got);
        if let Some(mut notes) = self.unread.forms.take() {
            if notes.erase(&dir.join(F_SESSION_FORMS)) {
                notes.done();
            } else {
                self.unread.forms = Some(notes);
            }
        }
        got
    }

    fn read_session(&mut self, dir: &Path, got: &mut Recovered) {
        let Some(mut notes) = self.unread.session.take() else { return };
        // Sin saber los ajustes no se sabe si habia que restaurarla; borrarla no los necesita.
        let waits = self.settings_unread() && !notes.all();
        let decode = |d: &[u8]| decode::<Vec<SessionWindow>>(d).ok();
        let read = if waits { None } else { saved(&mut notes, &dir.join(F_SESSION), Some(E_SESSION), self.unread.patient, decode) };
        match read {
            Some(windows) => {
                got.session = windows.unwrap_or_default();
                notes.done();
            }
            None => self.unread.session = Some(notes),
        }
    }

    fn read_history(&mut self, dir: &Path) {
        let Some(mut notes) = self.unread.history.take() else { return };
        let decode = |d: &[u8]| decode_chunks::<HistoryEntry>(d, MAX_HISTORY);
        let read = saved(&mut notes, &dir.join(F_HISTORY), Some(E_HISTORY), self.unread.patient, decode);
        let Some(saved) = read else {
            self.unread.history = Some(notes);
            return;
        };
        if let Some(saved) = saved {
            let mut disk = History::from_entries(saved);
            for note in notes.list() {
                match note.kind {
                    URL => disk.remove(&note.what),
                    SINCE => disk.clear_since(note.since),
                    _ => {}
                }
            }
            self.dirty_history |= !notes.list().is_empty();
            disk.absorb(std::mem::take(&mut self.history));
            self.history = disk;
        }
        self.dirty_history |= self.unread.beside.get() & HISTORY != 0;
        notes.done();
    }

    fn read_bookmarks(&mut self, dir: &Path) {
        let Some(mut notes) = self.unread.bookmarks.take() else { return };
        let decode = |d: &[u8]| decode_chunks::<Bookmark>(d, MAX_BOOKMARKS);
        let read = saved(&mut notes, &dir.join(F_BOOKMARKS), Some(E_BOOKMARKS), self.unread.patient, decode);
        let Some(saved) = read else {
            self.unread.bookmarks = Some(notes);
            return;
        };
        if let Some(mut disk) = saved {
            disk.retain(|b| !notes.list().iter().any(|n| n.kind == URL && n.what == b.url));
            self.dirty_bookmarks |= !notes.list().is_empty();
            for new in std::mem::take(&mut self.bookmarks) {
                if disk.len() < MAX_BOOKMARKS && !disk.iter().any(|b| b.url == new.url) {
                    disk.push(new);
                }
            }
            self.bookmarks = disk;
        }
        self.dirty_bookmarks |= self.unread.beside.get() & BOOKMARKS != 0;
        notes.done();
    }

    fn read_downloads(&mut self, dir: &Path, got: &mut Recovered) {
        let Some(mut notes) = self.unread.downloads.take() else { return };
        let decode = |d: &[u8]| decode::<Vec<DownloadRecord>>(d).ok();
        let read = saved(&mut notes, &dir.join(F_DOWNLOADS), Some(E_DOWNLOADS), self.unread.patient, decode);
        let Some(saved) = read else {
            self.unread.downloads = Some(notes);
            return;
        };
        let mut disk = saved.unwrap_or_default();
        for note in notes.list().iter().filter(|n| n.kind == SINCE) {
            disk.retain(|d| d.started < note.since);
        }
        self.dirty_downloads |= !notes.list().is_empty() || self.unread.beside.get() & DOWNLOADS != 0;
        // Lo que quedo a medias en otra sesion ya no sigue.
        for r in disk.iter_mut().filter(|r| r.state == DL_IN_PROGRESS) {
            r.state = DL_FAILED;
        }
        got.downloads = disk;
        notes.done();
    }

    /// Vuelve a intentar lo que no se pudo leer, si ya toca (`now`: aunque no toque). Las descargas
    /// recuperadas las pone quien llama, con sus numeros.
    pub fn reread(&mut self, now: bool) -> Recovered {
        if !self.unread.any() || (!self.unread.retry.ready() && !now) {
            return Recovered::default();
        }
        let had_session = self.unread.session.is_some();
        self.unread.patient = now;
        let got = self.read_pending();
        // La sesion de ahora ya se puede escribir.
        if had_session && self.unread.session.is_none() {
            self.session_unsaved = !self.session.is_empty();
        }
        got
    }

    /// El archivo de pestanas `name`; si no se puede leer, no se reescribe en esta sesion.
    pub(super) fn tabs_file(&self, name: &str, entropy: &[u8], bit: u8) -> Option<Vec<u8>> {
        let path = self.dir.as_ref()?.join(name);
        let own = match read_file(&path, Some(entropy)) {
            Stored::Value(data) => Some(data),
            Stored::Unread => {
                self.unread.tabs.set(self.unread.tabs.get() | bit);
                None
            }
            Stored::Damaged => {
                if !pending::set_aside(&path) {
                    self.unread.tabs.set(self.unread.tabs.get() | bit);
                }
                None
            }
            Stored::Missing => None,
        };
        // Lo de al lado, si lo hay, es lo mas nuevo.
        let side = rsm_sys::replace::beside(&path);
        match read_file(&side, Some(entropy)) {
            Stored::Value(data) => return Some(data),
            Stored::Unread => set(&self.unread.blocked, bit.into(), true),
            Stored::Damaged => {
                pending::set_aside(&side);
            }
            Stored::Missing => {}
        }
        own
    }

    /// Si el archivo de pestanas `bit` es el de una sesion que no se ha leido.
    pub(super) fn keeps_tabs_file(&self, bit: u8) -> bool {
        self.unread.session.is_some() || self.unread.tabs.get() & bit != 0
    }

    /// Borra lo apartado y los temporales de `names`: pueden tener lo que se esta borrando.
    fn purge(&self, names: &[&str]) {
        if let Some(dir) = &self.dir {
            for name in names {
                rsm_sys::replace::purge(&dir.join(name));
            }
        }
    }

    /// Quita `url` del historial.
    pub fn remove_history(&mut self, url: &str) {
        self.history.remove(url);
        self.dirty_history = true;
        self.purge(&[F_HISTORY]);
        if let Some(notes) = &mut self.unread.history {
            notes.add(Note { kind: URL, what: url.into(), since: 0 });
        }
    }

    /// Borra el historial desde `since`, haya podido leerse o no.
    pub fn clear_history_since(&mut self, since: i64) {
        self.history.clear_since(since);
        self.dirty_history = true;
        self.purge(&[F_HISTORY, F_SESSION, F_SESSION_BACK, F_SESSION_FORMS, F_SESSION_STORAGE, F_SESSION_SCROLL]);
        let Some(dir) = self.dir.clone() else { return };
        if let Some(mut notes) = self.unread.history.take() {
            // Si alcanza a todo lo que pueda haber, se cumple sin leerlo.
            if since > now() - HISTORY_MAX_AGE {
                notes.add(Note { kind: SINCE, what: String::new(), since });
                self.unread.history = Some(notes);
            } else if notes.erase(&dir.join(F_HISTORY)) {
                notes.done();
            } else {
                self.unread.history = Some(notes);
            }
        }
        // La sesion anterior sin leer lleva direcciones: se va entera, con lo de sus pestanas.
        if let Some(mut notes) = self.unread.session.take() {
            for name in [F_SESSION_BACK, F_SESSION_FORMS, F_SESSION_STORAGE, F_SESSION_SCROLL] {
                let _ = rsm_sys::replace::remove(&dir.join(name));
            }
            if notes.erase(&dir.join(F_SESSION)) {
                notes.done();
                self.session_unsaved = !self.session.is_empty();
            } else {
                self.unread.session = Some(notes);
            }
        }
    }

    pub fn remove_bookmark(&mut self, url: &str) {
        self.bookmarks.retain(|b| b.url != url);
        self.dirty_bookmarks = true;
        self.purge(&[F_BOOKMARKS]);
        if let Some(notes) = &mut self.unread.bookmarks {
            notes.add(Note { kind: URL, what: url.into(), since: 0 });
        }
    }

    /// Olvida las descargas empezadas desde `since`; con 0 o menos, todas.
    pub fn forget_downloads(&mut self, since: i64) {
        self.downloads.retain(|d| d.started < since);
        self.dirty_downloads = true;
        self.purge(&[F_DOWNLOADS]);
        let Some(dir) = self.dir.clone() else { return };
        if let Some(mut notes) = self.unread.downloads.take() {
            if since > 0 {
                notes.add(Note { kind: SINCE, what: String::new(), since });
                self.unread.downloads = Some(notes);
            } else if notes.erase(&dir.join(F_DOWNLOADS)) {
                notes.done();
            } else {
                self.unread.downloads = Some(notes);
            }
        }
    }

    /// Borra lo escrito en formularios de la sesion guardada, se haya podido leer o no.
    pub fn forget_session_forms(&mut self) {
        self.purge(&[F_SESSION_FORMS]);
        let Some(path) = self.dir.as_ref().map(|d| d.join(F_SESSION_FORMS)) else { return };
        let mut notes = self.unread.forms.take().unwrap_or_else(|| Notes::open(&path));
        if notes.erase(&path) {
            notes.done();
            self.session_forms_file = false;
        } else {
            self.unread.forms = Some(notes);
        }
    }
}

#[cfg(all(test, windows))]
mod tests;
