//! Perfil en disco: ajustes, historial, marcadores, sesion, descargas y `localStorage`.
//!
//! Cada archivo: firma `RSMP`, version `u16`, indicador de cifrado y contenido codificado con
//! `rsm_protocol::wire` (decodificacion validada: el disco tambien puede estar danado).
//! Todo salvo los ajustes va cifrado con DPAPI. La escritura es atomica, y si otro programa no deja
//! sustituir un archivo lo nuevo queda al lado (`rsm_sys::replace`). En incognito no hay perfil en
//! disco: nada de esto se escribe.

mod reread;
mod settings_file;

pub use reread::{Recovered, ResetSites};
pub use settings_file::saved_settings;

use crate::storage::LocalStorage;
use rsm_protocol::wire::{DecodeError, Reader, Wire, Writer};
use rsm_protocol::{Bytes, FormState, wire_struct};
use rsm_sys::replace::{Bad, Stored};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 4] = b"RSMP";
const VERSION: u16 = 1;
/// Entradas maximas del historial.
pub const MAX_HISTORY: usize = 50_000;
/// Antiguedad maxima del historial (90 dias, como Chrome).
pub const HISTORY_MAX_AGE: i64 = 90 * 24 * 3600;
pub const MAX_BOOKMARKS: usize = 10_000;
pub const MAX_DOWNLOAD_RECORDS: usize = 1000;
/// Tamano maximo de un archivo del perfil.
const MAX_FILE: u64 = 256 << 20;

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Escribe un archivo del perfil (atomico; cifrado si `entropy` no es `None`). `Ok` si queda en
/// disco, en su sitio o al lado.
pub fn save_file(path: &Path, entropy: Option<&[u8]>, payload: &[u8]) -> std::io::Result<()> {
    let mut out = Vec::with_capacity(payload.len() + 16);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    match entropy {
        Some(e) => {
            out.push(1);
            let enc = rsm_sys::crypto::protect(payload, e).map_err(|e| std::io::Error::other(format!("DPAPI {:#x}", e.0)))?;
            out.extend_from_slice(&enc);
        }
        None => {
            out.push(0);
            out.extend_from_slice(payload);
        }
    }
    rsm_sys::replace::write(path, &out)
}

/// Escribe un archivo cifrado o, sin nada que guardar, lo borra; si el disco queda asi.
fn put_file(path: &Path, entropy: &[u8], data: Option<Vec<u8>>) -> bool {
    match data {
        Some(data) => save_file(path, Some(entropy), &data).is_ok(),
        None => rsm_sys::replace::remove(path).is_ok(),
    }
}

/// Lee un archivo del perfil; `None` si falta o no vale. Quien vaya a escribirlo despues usa
/// [`read_file`], que dice por que.
pub fn load_file(path: &Path, entropy: Option<&[u8]>) -> Option<Vec<u8>> {
    read_file(path, entropy).value()
}

/// Lo que hay en un archivo del perfil. Danado: tambien el de otra version.
pub fn read_file(path: &Path, entropy: Option<&[u8]>) -> Stored<Vec<u8>> {
    rsm_sys::replace::load(path, MAX_FILE, |data| open_file(data, entropy))
}

/// Como [`read_file`] sin esperar a quien lo tenga tomado: para los reintentos.
pub fn read_file_now(path: &Path, entropy: Option<&[u8]>) -> Stored<Vec<u8>> {
    rsm_sys::replace::load_now(path, MAX_FILE, |data| open_file(data, entropy))
}

/// El contenido de un archivo del perfil ya leido.
fn open_file(data: &[u8], entropy: Option<&[u8]>) -> Result<Vec<u8>, Bad> {
    if data.len() < 7 || &data[..4] != MAGIC || u16::from_le_bytes([data[4], data[5]]) != VERSION {
        return Err(Bad::Damaged);
    }
    match (data[6], entropy) {
        (1, Some(e)) => rsm_sys::crypto::unprotect(&data[7..], e).map_err(|_| Bad::Unread),
        (0, None) => Ok(data[7..].to_vec()),
        _ => Err(Bad::Damaged),
    }
}

fn decode<T: Wire>(data: &[u8]) -> Result<T, DecodeError> {
    let mut r = Reader::new(data);
    let v = T::get(&mut r)?;
    r.finish()?;
    Ok(v)
}

fn encode<T: Wire>(v: &T) -> Vec<u8> {
    let mut w = Writer::new();
    v.put(&mut w);
    w.buf
}

/// Listas de mas de `MAX_LIST` elementos se guardan por trozos.
fn encode_chunks<T: Wire + Clone>(items: &[T]) -> Vec<u8> {
    let chunks: Vec<Vec<T>> = items.chunks(rsm_protocol::wire::MAX_LIST).map(|c| c.to_vec()).collect();
    let mut w = Writer::new();
    w.u32(chunks.len() as u32);
    for c in &chunks {
        c.put(&mut w);
    }
    w.buf
}

/// Areas, claves y valores de `localStorage`.
fn decode_storage(data: &[u8]) -> Option<Vec<(String, String, String, String)>> {
    let items = decode_chunks::<((String, String), (String, String))>(data, 1_000_000)?;
    Some(items.into_iter().map(|((a, b), (c, d))| (a, b, c, d)).collect())
}

fn decode_chunks<T: Wire>(data: &[u8], max: usize) -> Option<Vec<T>> {
    let mut r = Reader::new(data);
    let n = r.u32().ok()? as usize;
    let mut out = Vec::new();
    for _ in 0..n.min(max / rsm_protocol::wire::MAX_LIST + 1) {
        let mut v = Vec::<T>::get(&mut r).ok()?;
        out.append(&mut v);
        if out.len() > max {
            return None;
        }
    }
    r.finish().ok()?;
    Some(out)
}

// ------------------------------------------------------------------------------------------
// Ajustes
// ------------------------------------------------------------------------------------------

/// Motores de busqueda predefinidos: (nombre, plantilla con `%s`).
pub const SEARCH_ENGINES: &[(&str, &str)] = &[
    ("DuckDuckGo", "https://duckduckgo.com/?q=%s"),
    ("Brave Search", "https://search.brave.com/search?q=%s"),
    ("Startpage", "https://www.startpage.com/do/search?query=%s"),
    ("Bing", "https://www.bing.com/search?q=%s"),
    ("Ecosia", "https://www.ecosia.org/search?q=%s"),
    ("Qwant", "https://www.qwant.com/?q=%s"),
    ("Wikipedia", "https://es.wikipedia.org/w/index.php?search=%s"),
];

pub const THEME_SYSTEM: u8 = 0;
pub const THEME_LIGHT: u8 = 1;
pub const THEME_DARK: u8 = 2;
/// Tipo, entre los permisos del perfil, de «descargar varios archivos automaticamente» (sin gesto
/// del usuario, tras la primera descarga automatica de un sitio). Lejos de los de
/// `PermissionKind` (0 a 7), con los que comparte la lista.
pub const PERMISSION_AUTO_DOWNLOADS: u32 = 64;

pub const STARTUP_NEW_TAB: u8 = 0;
pub const STARTUP_CONTINUE: u8 = 1;

wire_struct! {
    pub struct Settings {
        pub theme: u8,
        pub show_bookmarks_bar: bool,
        pub show_home_button: bool,
        /// Indice en [`SEARCH_ENGINES`]; `u8::MAX` = plantilla propia.
        pub search_engine: u8,
        pub custom_search: String,
        pub startup: u8,
        pub ask_download_location: bool,
        /// Vacio = carpeta por defecto.
        pub download_dir: String,
        /// Zoom por servidor.
        pub zoom_levels: Vec<(String, f32)>,
        /// Decisiones de permisos: (origen, tipo << 1 | concedido).
        pub permissions: Vec<(String, u32)>,
    }
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            theme: THEME_SYSTEM,
            show_bookmarks_bar: false,
            show_home_button: false,
            search_engine: 0,
            custom_search: String::new(),
            startup: STARTUP_NEW_TAB,
            ask_download_location: false,
            download_dir: String::new(),
            zoom_levels: Vec::new(),
            permissions: Vec::new(),
        }
    }
}

impl Settings {
    /// Nombre y plantilla del motor de busqueda activo.
    pub fn engine(&self) -> (String, String) {
        if self.search_engine == u8::MAX && self.custom_search.contains("%s") && self.custom_search.starts_with("https://") {
            let host = rsm_url::Url::parse(&self.custom_search.replace("%s", "x")).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
            return (host, self.custom_search.clone());
        }
        let (n, t) = SEARCH_ENGINES.get(self.search_engine as usize).copied().unwrap_or(SEARCH_ENGINES[0]);
        (n.to_string(), t.to_string())
    }

    /// URL de busqueda para `query`.
    pub fn search_url(&self, query: &str) -> String {
        let mut q = String::new();
        rsm_url::form_urlencoded::byte_serialize(query, &mut q);
        self.engine().1.replace("%s", &q)
    }

    pub fn zoom_for(&self, host: &str) -> f32 {
        self.zoom_levels.iter().find(|(h, _)| h == host).map_or(1.0, |z| z.1)
    }

    pub fn set_zoom(&mut self, host: &str, z: f32) {
        self.zoom_levels.retain(|(h, _)| h != host);
        if (z - 1.0).abs() > 0.001 && !host.is_empty() {
            self.zoom_levels.push((host.to_string(), z));
            if self.zoom_levels.len() > 2000 {
                self.zoom_levels.remove(0);
            }
        }
    }

    pub fn permission(&self, origin: &str, kind: u32) -> Option<bool> {
        self.permissions.iter().find(|(o, k)| o == origin && k >> 1 == kind).map(|(_, k)| k & 1 == 1)
    }

    pub fn set_permission(&mut self, origin: &str, kind: u32, granted: Option<bool>) {
        self.permissions.retain(|(o, k)| !(o == origin && k >> 1 == kind));
        if let Some(g) = granted {
            self.permissions.push((origin.to_string(), (kind << 1) | u32::from(g)));
        }
    }
}

// ------------------------------------------------------------------------------------------
// Historial
// ------------------------------------------------------------------------------------------

wire_struct! {
    pub struct HistoryEntry {
        pub url: String,
        pub title: String,
        pub visits: u32,
        pub typed: u32,
        pub last_visit: i64,
    }
}

#[derive(Default)]
pub struct History {
    entries: Vec<HistoryEntry>,
    index: HashMap<String, usize>,
}

impl History {
    pub fn from_entries(mut entries: Vec<HistoryEntry>) -> History {
        let limit = now() - HISTORY_MAX_AGE;
        entries.retain(|e| e.last_visit >= limit && e.url.len() <= 8192);
        let mut h = History { entries, index: HashMap::new() };
        h.reindex();
        h
    }

    fn reindex(&mut self) {
        self.index = self.entries.iter().enumerate().map(|(i, e)| (e.url.clone(), i)).collect();
    }

    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }

    pub fn add_visit(&mut self, url: &str, title: &str, typed: bool) {
        if url.len() > 8192 {
            return;
        }
        let t = now();
        if let Some(&i) = self.index.get(url) {
            let e = &mut self.entries[i];
            e.visits = e.visits.saturating_add(1);
            e.typed += u32::from(typed);
            e.last_visit = t;
            if !title.is_empty() {
                e.title = title.to_string();
            }
            return;
        }
        if self.entries.len() >= MAX_HISTORY {
            // Quita la mas antigua.
            if let Some((i, _)) = self.entries.iter().enumerate().min_by_key(|(_, e)| e.last_visit) {
                self.entries.swap_remove(i);
                self.reindex();
            }
        }
        self.index.insert(url.to_string(), self.entries.len());
        self.entries.push(HistoryEntry { url: url.into(), title: title.into(), visits: 1, typed: u32::from(typed), last_visit: t });
    }

    pub fn set_title(&mut self, url: &str, title: &str) {
        if let Some(&i) = self.index.get(url) {
            self.entries[i].title = title.chars().take(512).collect();
        }
    }

    /// Suma las visitas de `session` (lo apuntado sin haber leido lo de antes).
    fn absorb(&mut self, session: History) {
        for new in session.entries {
            match self.index.get(&new.url) {
                Some(&i) => {
                    let e = &mut self.entries[i];
                    e.visits = e.visits.saturating_add(new.visits);
                    e.typed = e.typed.saturating_add(new.typed);
                    e.last_visit = e.last_visit.max(new.last_visit);
                    if !new.title.is_empty() {
                        e.title = new.title;
                    }
                }
                None => {
                    self.index.insert(new.url.clone(), self.entries.len());
                    self.entries.push(new);
                }
            }
        }
        if self.entries.len() > MAX_HISTORY {
            self.entries.sort_by_key(|e| std::cmp::Reverse(e.last_visit));
            self.entries.truncate(MAX_HISTORY);
            self.reindex();
        }
    }

    pub fn remove(&mut self, url: &str) {
        if let Some(i) = self.index.remove(url) {
            self.entries.swap_remove(i);
            self.reindex();
        }
    }

    /// Borra las visitas desde `since` (segundos Unix).
    pub fn clear_since(&mut self, since: i64) {
        self.entries.retain(|e| e.last_visit < since);
        self.reindex();
    }

    /// Mas visitadas (para la pagina de nueva pestana).
    pub fn top_sites(&self, n: usize) -> Vec<&HistoryEntry> {
        let mut v: Vec<&HistoryEntry> = self.entries.iter().filter(|e| e.url.starts_with("http")).collect();
        v.sort_by(|a, b| (b.visits + b.typed * 2).cmp(&(a.visits + a.typed * 2)).then(b.last_visit.cmp(&a.last_visit)));
        let mut seen = std::collections::HashSet::new();
        v.retain(|e| seen.insert(rsm_url::Url::parse(&e.url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default()));
        v.truncate(n);
        v
    }
}

// ------------------------------------------------------------------------------------------
// Marcadores, sesion y descargas
// ------------------------------------------------------------------------------------------

wire_struct! {
    pub struct Bookmark {
        pub title: String,
        pub url: String,
        pub added: i64,
    }
}

wire_struct! {
    pub struct SessionTab {
        pub url: String,
        pub title: String,
        pub pinned: bool,
    }
}

wire_struct! {
    pub struct SessionWindow {
        pub tabs: Vec<SessionTab>,
        pub active: u32,
        pub bounds: (i32, i32),
        pub size: (i32, i32),
        pub maximized: bool,
    }
}

wire_struct! {
    /// El `sessionStorage` de una pestana guardada: la que `sesion.bin` tiene en esa posicion, y
    /// solo si sigue en esa direccion.
    pub struct SessionArea {
        pub window: u32,
        pub tab: u32,
        pub url: String,
        /// (origen, (clave, valor)).
        pub items: Vec<(String, (String, String))>,
    }
}

wire_struct! {
    /// Una entrada del historial de una pestana de la sesion.
    pub struct SessionEntry {
        pub url: String,
        pub title: String,
        /// La identidad que le ve la Navigation API.
        pub key: String,
        pub id: String,
        /// Origen del documento que la cargo, serializado, si no es el de su URL.
        pub origin: Option<String>,
        /// Estado de la Navigation API y `history.state`, serializados: vienen de la pagina y se
        /// tratan como tales al leerlos.
        pub state: Bytes,
        pub history_state: Bytes,
        pub scroll: (f32, f32),
        /// Atras y adelante de la interfaz no se paran en ella.
        pub skip: bool,
        /// Cuando se confirmo por ultima vez (segundos Unix).
        pub visited: i64,
        /// Las de un mismo documento comparten numero.
        pub group: u64,
        /// Llego de enviar un formulario. El cuerpo nunca se guarda.
        pub post: bool,
    }
}

wire_struct! {
    /// Lo escrito en los formularios de una entrada del atras y adelante: de la pestana `tab` de
    /// la ventana `window`, cuya direccion actual es `tab_url`, y de la entrada de clave `key`.
    pub struct SessionForm {
        pub window: u32,
        pub tab: u32,
        pub tab_url: String,
        pub key: String,
        /// El marco en cuyo documento se escribio (su numero de orden en cada nivel); vacio, el de
        /// la pestana.
        pub frame: Vec<u32>,
        pub form: FormState,
    }
}

wire_struct! {
    /// Donde esta desplazada la entrada actual de la pestana `tab` de la ventana `window`, que
    /// esta en `url`: lo que mas cambia, aparte para no rehacer el historial.
    pub struct SessionScroll {
        pub window: u32,
        pub tab: u32,
        pub url: String,
        pub at: (f32, f32),
    }
}

wire_struct! {
    /// Atras y adelante de la pestana `tab` de la ventana `window` de la sesion, que estaba en
    /// `url`: la entrada `current`.
    pub struct SessionBack {
        pub window: u32,
        pub tab: u32,
        pub url: String,
        pub entries: Vec<SessionEntry>,
        pub current: u32,
    }
}

pub const DL_IN_PROGRESS: u8 = 0;
pub const DL_COMPLETE: u8 = 1;
pub const DL_FAILED: u8 = 2;
pub const DL_CANCELLED: u8 = 3;

wire_struct! {
    pub struct DownloadRecord {
        pub id: u64,
        pub url: String,
        pub path: String,
        pub name: String,
        pub received: u64,
        pub total: u64,
        pub state: u8,
        pub started: i64,
    }
}

/// Datos del perfil cargados en memoria.
pub struct Profile {
    /// `None`: sin disco.
    pub dir: Option<PathBuf>,
    pub settings: Settings,
    pub history: History,
    pub bookmarks: Vec<Bookmark>,
    pub downloads: Vec<DownloadRecord>,
    pub session: Vec<SessionWindow>,
    /// La ultima escritura de `session` no se pudo.
    pub session_unsaved: bool,
    /// El atras y adelante y el `sessionStorage` de las pestanas de la sesion van en archivos aparte
    /// que no se quedan en memoria: solo se leen al restaurar. Si hay cada uno.
    session_back_file: bool,
    session_storage_file: bool,
    session_forms_file: bool,
    /// Guardar tambien lo escrito a medias en formularios. Apagado es una marca en disco: los
    /// ajustes de otra version se leen igual.
    pub keep_form_text: bool,
    pub dirty_settings: bool,
    pub dirty_history: bool,
    pub dirty_bookmarks: bool,
    pub dirty_downloads: bool,
    /// Lo que estaba y no se ha podido leer ([`Profile::reread`]).
    unread: reread::Unread,
    settings_file: settings_file::SettingsFile,
}

const F_SETTINGS: &str = "ajustes.bin";
const F_HISTORY: &str = "historial.bin";
const F_BOOKMARKS: &str = "marcadores.bin";
const F_SESSION: &str = "sesion.bin";
const F_DOWNLOADS: &str = "descargas.bin";
const F_SESSION_STORAGE: &str = "sesion-almacen.bin";
const F_SESSION_BACK: &str = "sesion-historial.bin";
/// Formato de ese archivo, delante de su contenido: se cambia con sus campos, y uno de otro
/// formato no se lee (la sesion vuelve sin historial, sin perder pestanas).
const SESSION_BACK_FORMAT: u16 = 4;
/// Los desplazamientos posteriores a ese archivo; se borra al reescribirlo.
const F_SESSION_SCROLL: &str = "sesion-desplazamiento.bin";
const SESSION_SCROLL_FORMAT: u16 = 1;
/// Lo escrito a medias en los formularios de las pestanas de la sesion.
const F_SESSION_FORMS: &str = "sesion-formularios.bin";
const SESSION_FORMS_FORMAT: u16 = 3;
/// Si existe, no se guarda (ver [`Profile::keep_form_text`]).
const F_NO_FORM_TEXT: &str = "sin-formularios";
pub const F_STORAGE: &str = "almacenamiento.bin";
const E_HISTORY: &[u8] = b"rsmium-historial-v1";
const E_BOOKMARKS: &[u8] = b"rsmium-marcadores-v1";
const E_SESSION: &[u8] = b"rsmium-sesion-v1";
const E_DOWNLOADS: &[u8] = b"rsmium-descargas-v1";
const E_SESSION_STORAGE: &[u8] = b"rsmium-sesion-almacen-v1";
const E_SESSION_BACK: &[u8] = b"rsmium-sesion-historial-v1";
const E_SESSION_SCROLL: &[u8] = b"rsmium-sesion-desplazamiento-v1";
const E_SESSION_FORMS: &[u8] = b"rsmium-sesion-formularios-v1";
pub const E_STORAGE: &[u8] = b"rsmium-almacenamiento-v1";

/// Carpeta de perfil por defecto: `<datos locales>\RSmium\Perfil`.
pub fn default_dir() -> Option<PathBuf> {
    rsm_sys::system::local_data_dir().ok().map(|d| d.join("RSmium").join("Perfil"))
}

impl Profile {
    /// Perfil sin disco (pruebas o fallo al abrir la carpeta).
    pub fn memory() -> Profile {
        Profile {
            dir: None,
            settings: Settings::default(),
            history: History::default(),
            bookmarks: Vec::new(),
            downloads: Vec::new(),
            session: Vec::new(),
            session_unsaved: false,
            session_back_file: false,
            session_storage_file: false,
            session_forms_file: false,
            keep_form_text: true,
            dirty_settings: false,
            dirty_history: false,
            dirty_bookmarks: false,
            dirty_downloads: false,
            unread: reread::Unread::default(),
            settings_file: settings_file::SettingsFile::default(),
        }
    }

    pub fn open(dir: &Path) -> Profile {
        Profile::open_with(dir, None)
    }

    /// Como [`Self::open`], sabiendo ademas como se cumple un «restablecer permisos» que se pidio
    /// sin haber podido leer los ajustes.
    pub fn open_with(dir: &Path, reset: Option<ResetSites>) -> Profile {
        let mut p = Profile::memory();
        if std::fs::create_dir_all(dir).is_err() {
            return p;
        }
        p.dir = Some(dir.to_path_buf());
        p.unread = reread::Unread::all(dir, reset);
        p.read_all_beside();
        let saved = p.read_pending();
        p.join_saved(saved);
        p.session_back_file = rsm_sys::replace::exists(&dir.join(F_SESSION_BACK));
        p.session_storage_file = rsm_sys::replace::exists(&dir.join(F_SESSION_STORAGE));
        p.session_forms_file = rsm_sys::replace::exists(&dir.join(F_SESSION_FORMS));
        p.keep_form_text = !dir.join(F_NO_FORM_TEXT).exists();
        p
    }

    pub fn net_dir(&self) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join("red"))
    }

    /// Carpeta de descargas: la de los ajustes, la del perfil alternativo o la del usuario.
    pub fn download_dir(&self, custom_profile: bool) -> PathBuf {
        if !self.settings.download_dir.is_empty() {
            return PathBuf::from(&self.settings.download_dir);
        }
        if custom_profile && let Some(d) = &self.dir {
            return d.join("Descargas");
        }
        std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Downloads")).unwrap_or_else(std::env::temp_dir)
    }

    /// Guarda lo que haya cambiado; `false` si queda algo sin escribir.
    pub fn save(&mut self) -> bool {
        let Some(dir) = self.dir.clone() else { return true };
        // Lo que no se ha leido no se pisa: queda pendiente.
        self.write_settings(&dir);
        if self.dirty_history {
            let data = encode_chunks(self.history.entries());
            self.dirty_history = !self.put(F_HISTORY, E_HISTORY, reread::HISTORY, self.unread.history.is_some(), Some(data));
        }
        if self.dirty_bookmarks {
            let data = encode_chunks(&self.bookmarks);
            self.dirty_bookmarks = !self.put(F_BOOKMARKS, E_BOOKMARKS, reread::BOOKMARKS, self.unread.bookmarks.is_some(), Some(data));
        }
        if self.dirty_downloads {
            let start = self.downloads.len().saturating_sub(MAX_DOWNLOAD_RECORDS.min(rsm_protocol::wire::MAX_LIST));
            let data = encode(&self.downloads[start..].to_vec());
            self.dirty_downloads = !self.put(F_DOWNLOADS, E_DOWNLOADS, reread::DOWNLOADS, self.unread.downloads.is_some(), Some(data));
        }
        if self.session_unsaved {
            let data = encode(&self.session);
            self.session_unsaved = !self.put(F_SESSION, E_SESSION, reread::SESSION, self.unread.session.is_some(), Some(data));
        }
        // Lo que solo esta al lado sigue pendiente de quedar en su sitio.
        !(self.dirty_settings
            || self.settings_file.copy_due()
            || self.dirty_history
            || self.dirty_bookmarks
            || self.dirty_downloads
            || self.session_unsaved
            || self.only_beside())
    }

    pub fn save_session(&mut self, windows: Vec<SessionWindow>) {
        if self.dir.is_none() {
            return;
        }
        let mut windows = windows;
        windows.truncate(64);
        for w in &mut windows {
            w.tabs.truncate(rsm_protocol::wire::MAX_LIST);
        }
        self.session_unsaved = !self.put(F_SESSION, E_SESSION, reread::SESSION, self.unread.session.is_some(), Some(encode(&windows)));
        self.session = windows;
    }

    /// El atras y adelante de las pestanas de la sesion guardada.
    pub fn read_session_back(&self) -> Vec<SessionBack> {
        let data = self.tabs_file(F_SESSION_BACK, E_SESSION_BACK, reread::BACK);
        let file = data.and_then(|d| decode::<(u16, Vec<SessionBack>)>(&d).ok());
        file.filter(|f| f.0 == SESSION_BACK_FORMAT).map(|f| f.1).unwrap_or_default()
    }

    /// Hay archivo del atras y adelante.
    pub fn has_session_back(&self) -> bool {
        self.session_back_file
    }

    /// Guarda el atras y adelante de las pestanas de la sesion, cifrado; vacio, borra el archivo.
    /// Los desplazamientos sueltos que hubiera quedan atras y se borran. Si no se pudo (disco
    /// lleno, archivo ocupado), `false`: queda lo que habia.
    pub fn save_session_back(&mut self, back: &[SessionBack]) -> bool {
        let Some(dir) = self.dir.clone() else { return true };
        let data = (!back.is_empty()).then(|| encode(&(SESSION_BACK_FORMAT, back.to_vec())));
        let keeps = self.keeps_tabs_file(reread::BACK);
        let written = self.put(F_SESSION_BACK, E_SESSION_BACK, reread::BACK.into(), keeps, data);
        if written {
            let scroll = dir.join(F_SESSION_SCROLL);
            let scroll = if self.keeps_tabs_file(reread::SCROLL) { rsm_sys::replace::beside(&scroll) } else { scroll };
            let _ = rsm_sys::replace::remove(&scroll);
            // Lo de antes sin leer sigue ahi aunque lo de ahora este vacio.
            self.session_back_file = !back.is_empty() || keeps && rsm_sys::replace::exists(&dir.join(F_SESSION_BACK));
        }
        written
    }

    pub fn read_session_forms(&self) -> Vec<SessionForm> {
        // Los que se mandaron borrar no se leen.
        let data = if self.unread.forms.is_some() { None } else { self.tabs_file(F_SESSION_FORMS, E_SESSION_FORMS, reread::FORMS) };
        let file = data.and_then(|d| decode::<(u16, Vec<SessionForm>)>(&d).ok());
        file.filter(|f| f.0 == SESSION_FORMS_FORMAT).map(|f| f.1).unwrap_or_default()
    }

    /// Hay archivo de formularios.
    pub fn has_session_forms(&self) -> bool {
        self.session_forms_file
    }

    /// Guarda lo escrito en los formularios, cifrado; vacio, borra el archivo. `false` si no se
    /// pudo.
    pub fn save_session_forms(&mut self, forms: &[SessionForm]) -> bool {
        let Some(dir) = self.dir.clone() else { return true };
        let data = (!forms.is_empty()).then(|| encode(&(SESSION_FORMS_FORMAT, forms.to_vec())));
        let keeps = self.keeps_tabs_file(reread::FORMS);
        let written = self.put(F_SESSION_FORMS, E_SESSION_FORMS, reread::FORMS.into(), keeps, data);
        if written {
            // Lo que faltaba por borrar ya esta sustituido.
            if !keeps && let Some(notes) = self.unread.forms.take() {
                notes.done();
            }
            self.session_forms_file = !forms.is_empty() || keeps && rsm_sys::replace::exists(&dir.join(F_SESSION_FORMS));
        }
        written
    }

    /// El ajuste de guardar lo escrito en formularios; al apagarlo se borra en el acto.
    pub fn set_keep_form_text(&mut self, on: bool) {
        self.keep_form_text = on;
        if !on {
            self.forget_session_forms();
        }
        if let Some(dir) = &self.dir {
            let marker = dir.join(F_NO_FORM_TEXT);
            let _ = if on { std::fs::remove_file(marker) } else { std::fs::write(marker, b"") };
        }
    }

    /// Los desplazamientos que cambiaron despues de guardar el atras y adelante.
    pub fn read_session_scroll(&self) -> Vec<SessionScroll> {
        let data = self.tabs_file(F_SESSION_SCROLL, E_SESSION_SCROLL, reread::SCROLL);
        let file = data.and_then(|d| decode::<(u16, Vec<SessionScroll>)>(&d).ok());
        file.filter(|f| f.0 == SESSION_SCROLL_FORMAT).map(|f| f.1).unwrap_or_default()
    }

    /// `false` si no se pudo escribir.
    pub fn save_session_scroll(&self, scrolls: &[SessionScroll]) -> bool {
        let data = encode(&(SESSION_SCROLL_FORMAT, scrolls.to_vec()));
        self.put(F_SESSION_SCROLL, E_SESSION_SCROLL, reread::SCROLL.into(), self.keeps_tabs_file(reread::SCROLL), Some(data))
    }

    /// El `sessionStorage` de las pestanas de la sesion guardada.
    pub fn read_session_storage(&self) -> Vec<SessionArea> {
        let data = self.tabs_file(F_SESSION_STORAGE, E_SESSION_STORAGE, reread::AREAS);
        data.and_then(|d| decode(&d).ok()).unwrap_or_default()
    }

    pub fn has_session_storage(&self) -> bool {
        self.session_storage_file
    }

    /// Cifrado, como la sesion; sin nada que guardar, el archivo se borra. `false` si no se pudo.
    pub fn save_session_storage(&mut self, areas: &[SessionArea]) -> bool {
        let Some(dir) = self.dir.clone() else { return true };
        let data = (!areas.is_empty()).then(|| encode(&areas.to_vec()));
        let keeps = self.keeps_tabs_file(reread::AREAS);
        let written = self.put(F_SESSION_STORAGE, E_SESSION_STORAGE, reread::AREAS.into(), keeps, data);
        if written {
            self.session_storage_file = !areas.is_empty() || keeps && rsm_sys::replace::exists(&dir.join(F_SESSION_STORAGE));
        }
        written
    }

    /// `false` si no se pudo escribir.
    pub fn save_storage(&self, items: Vec<(String, String, String, String)>) -> bool {
        self.put_storage(items, false)
    }

    fn put_storage(&self, items: Vec<(String, String, String, String)>, unread: bool) -> bool {
        let flat: Vec<((String, String), (String, String))> = items.into_iter().map(|(a, b, c, d)| ((a, b), (c, d))).collect();
        self.put(F_STORAGE, E_STORAGE, reread::STORAGE, unread, Some(encode_chunks(&flat)))
    }

    /// Guarda `localStorage` si cambio; lo que no se pueda escribir sigue pendiente.
    pub fn flush_storage(&self, storage: &LocalStorage) -> bool {
        // Sin haber leido lo que habia, lo nuevo va al lado y sigue pendiente.
        if storage.is_held() {
            if let Some(items) = storage.take_dirty()
                && !self.put_storage(items, true)
            {
                storage.mark_dirty();
            }
            return false;
        }
        let Some(items) = storage.take_dirty() else { return true };
        let written = self.save_storage(items);
        if !written {
            storage.mark_dirty();
        }
        written
    }

    pub fn load_storage(&self) -> Vec<(String, String, String, String)> {
        let Some(dir) = &self.dir else { return Vec::new() };
        let Some(d) = load_file(&dir.join(F_STORAGE), Some(E_STORAGE)) else { return Vec::new() };
        decode_storage(&d).unwrap_or_default()
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        self.bookmarks.iter().any(|b| b.url == url)
    }

    pub fn toggle_bookmark(&mut self, url: &str, title: &str) -> bool {
        self.dirty_bookmarks = true;
        if self.is_bookmarked(url) {
            self.remove_bookmark(url);
            false
        } else {
            if self.bookmarks.len() < MAX_BOOKMARKS {
                let title = if title.is_empty() { url } else { title };
                self.bookmarks.push(Bookmark { title: title.chars().take(256).collect(), url: url.into(), added: now() });
            }
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rsm-perfil-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn roundtrip_encrypted_profile() {
        let d = tmp("ida");
        let mut p = Profile::open(&d);
        p.settings.search_engine = 2;
        p.settings.set_zoom("example.org", 1.25);
        p.dirty_settings = true;
        p.history.add_visit("https://example.org/", "Ejemplo", true);
        p.history.add_visit("https://example.org/", "Ejemplo", false);
        p.dirty_history = true;
        p.toggle_bookmark("https://a.example/", "A");
        p.save();
        p.save_session(vec![SessionWindow {
            tabs: vec![SessionTab { url: "https://a.example/".into(), title: "A".into(), pinned: true }],
            active: 0,
            bounds: (1, 2),
            size: (800, 600),
            maximized: false,
        }]);
        let raw = std::fs::read(d.join(F_HISTORY)).unwrap();
        assert!(!raw.windows(7).any(|w| w == b"example"), "historial cifrado");
        let q = Profile::open(&d);
        assert_eq!(q.settings.search_engine, 2);
        assert_eq!(q.settings.zoom_for("example.org"), 1.25);
        assert_eq!(q.history.entries()[0].visits, 2);
        assert_eq!(q.bookmarks.len(), 1);
        assert!(q.session[0].tabs[0].pinned);
        // Archivo danado: vale su copia; danadas las dos, se ignoran.
        std::fs::write(d.join(F_SETTINGS), b"RSMP\x01\x00\x00\xFF\xFF").unwrap();
        assert_eq!(Profile::open(&d).settings.search_engine, 2);
        for f in [F_SETTINGS, settings_file::F_SETTINGS_COPY] {
            std::fs::write(d.join(f), b"RSMP\x01\x00\x00\xFF\xFF").unwrap();
        }
        assert_eq!(Profile::open(&d).settings.search_engine, 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn rewriting_the_history_file_drops_the_loose_scrolls() {
        let d = tmp("desplazamiento");
        let mut p = Profile::open(&d);
        let entry = SessionEntry {
            url: "https://a.example/".into(),
            title: String::new(),
            key: "k".into(),
            id: "i".into(),
            origin: None,
            state: Bytes(Vec::new()),
            history_state: Bytes(Vec::new()),
            scroll: (0.0, 10.0),
            skip: false,
            visited: 1,
            group: 1,
            post: false,
        };
        let back = [SessionBack { window: 0, tab: 0, url: entry.url.clone(), entries: vec![entry], current: 0 }];
        let at = [SessionScroll { window: 0, tab: 0, url: "https://a.example/".into(), at: (0.0, 20.0) }];
        p.save_session_back(&back);
        p.save_session_scroll(&at);
        let q = Profile::open(&d);
        assert!(q.has_session_back());
        assert_eq!((q.read_session_back(), q.read_session_scroll()), (back.to_vec(), at.to_vec()));
        p.save_session_back(&back);
        assert!(p.read_session_scroll().is_empty());
        p.save_session_scroll(&at);
        p.save_session_back(&[]);
        assert!(!p.has_session_back() && p.read_session_back().is_empty() && p.read_session_scroll().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn search_url_encodes_query() {
        let s = Settings::default();
        assert_eq!(s.search_url("hola mundo & más"), "https://duckduckgo.com/?q=hola+mundo+%26+m%C3%A1s");
    }
}

#[cfg(all(test, windows))]
mod held_tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    /// Como lo tiene un programa que no deja sustituirlo: se comparte leer y escribir, no borrar.
    fn hold(path: &Path) -> std::fs::File {
        std::fs::OpenOptions::new().read(true).share_mode(1 | 2).open(path).unwrap()
    }

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rsm-profile-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn el_historial_borrado_no_vuelve_con_el_archivo_tomado() {
        let d = folder("historial");
        let mut p = Profile::open(&d);
        p.history.add_visit("https://a.example/", "A", false);
        p.dirty_history = true;
        p.save();
        let held = hold(&d.join(F_HISTORY));
        p.history.clear_since(0);
        p.dirty_history = true;
        p.save();
        drop(p);
        assert!(Profile::open(&d).history.entries().is_empty(), "vuelve con el archivo tomado");
        drop(held);
        assert!(Profile::open(&d).history.entries().is_empty(), "vuelve");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `localStorage` que no se pudo escribir ni en su sitio ni aparte sigue pendiente.
    #[test]
    fn el_almacenamiento_que_no_se_pudo_escribir_sigue_pendiente() {
        let d = folder("pendiente");
        let p = Profile::open(&d);
        let storage = LocalStorage::new();
        storage.apply("p", "o", &rsm_protocol::StorageOp::Set { key: "k".into(), value: "v".into() });
        let blocked = [d.join(F_STORAGE), d.join(format!("{F_STORAGE}.nuevo"))];
        for b in &blocked {
            std::fs::create_dir_all(b.join("ocupado")).unwrap();
        }
        assert!(!p.flush_storage(&storage));
        for b in &blocked {
            std::fs::remove_dir_all(b).unwrap();
        }
        assert!(p.flush_storage(&storage));
        assert_eq!(p.load_storage().len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn la_sesion_que_no_se_pudo_escribir_sigue_pendiente() {
        let d = folder("sesion");
        let mut p = Profile::open(&d);
        let blocked = [d.join(F_SESSION), d.join(format!("{F_SESSION}.nuevo"))];
        for b in &blocked {
            std::fs::create_dir_all(b.join("ocupado")).unwrap();
        }
        let window = SessionWindow { tabs: Vec::new(), active: 0, bounds: (0, 0), size: (1, 1), maximized: false };
        p.save_session(vec![window]);
        assert!(!p.save());
        for b in &blocked {
            std::fs::remove_dir_all(b).unwrap();
        }
        assert!(p.save());
        assert_eq!(Profile::open(&d).session.len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Lo que se borra quitando el archivo (formularios, atras y adelante, `sessionStorage`).
    #[test]
    fn los_formularios_borrados_no_vuelven_con_el_archivo_tomado() {
        let d = folder("formularios");
        let mut p = Profile::open(&d);
        let state = rsm_protocol::FormState { url: "https://a.example/".into(), controls: Vec::new() };
        let form = SessionForm { window: 0, tab: 0, tab_url: "https://a.example/".into(), key: "k".into(), frame: Vec::new(), form: state };
        assert!(p.save_session_forms(&[form]));
        let held = hold(&d.join(F_SESSION_FORMS));
        assert!(p.save_session_forms(&[]));
        assert!(!p.has_session_forms());
        drop(p);
        assert!(Profile::open(&d).read_session_forms().is_empty(), "vuelven con el archivo tomado");
        drop(held);
        assert!(Profile::open(&d).read_session_forms().is_empty(), "vuelven");
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0, "queda algo en disco");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn el_almacenamiento_borrado_no_vuelve_con_el_archivo_tomado() {
        let d = folder("almacen");
        let p = Profile::open(&d);
        let item = ("https://a.example".to_string(), "https://a.example".to_string(), "k".to_string(), "v".to_string());
        p.save_storage(vec![item]);
        assert_eq!(p.load_storage().len(), 1);
        let held = hold(&d.join(F_STORAGE));
        p.save_storage(Vec::new());
        assert!(Profile::open(&d).load_storage().is_empty(), "vuelve con el archivo tomado");
        drop(held);
        assert!(Profile::open(&d).load_storage().is_empty(), "vuelve");
        let _ = std::fs::remove_dir_all(&d);
    }
}
