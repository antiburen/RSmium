//! Pestana: historial de sesion, navegacion en curso, vista y estado.

use super::nav::{Decision, ErrorKind};
use rsm_net::{Canceller, ConnectionInfo};
use rsm_protocol::{Cursor, DialogKind, DocumentId, PageId, PermissionKind, RequestId};
use rsm_url::{Origin, Url};
use std::sync::{Arc, mpsc};
use std::time::Instant;

/// Paginas internas (dibujadas por el navegador, sin renderer).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Internal {
    NewTab,
    History,
    Bookmarks,
    Downloads,
    Settings,
    ClearData,
    Passwords,
    Addresses,
}

impl Internal {
    pub fn from_url(u: &Url) -> Option<Internal> {
        if u.scheme() != "rsm" {
            return None;
        }
        Some(match u.host_str().unwrap_or("") {
            "nueva-pestana" | "newtab" => Internal::NewTab,
            "historial" | "history" => Internal::History,
            "marcadores" | "bookmarks" => Internal::Bookmarks,
            "descargas" | "downloads" => Internal::Downloads,
            "contrasenas" | "passwords" => Internal::Passwords,
            "ajustes" | "settings" => {
                if u.path().contains("direcciones") {
                    Internal::Addresses
                } else if u.path().contains("borrar") {
                    Internal::ClearData
                } else {
                    Internal::Settings
                }
            }
            _ => return None,
        })
    }

    pub fn url(self) -> &'static str {
        match self {
            Internal::NewTab => "rsm://nueva-pestana/",
            Internal::History => "rsm://historial/",
            Internal::Bookmarks => "rsm://marcadores/",
            Internal::Downloads => "rsm://descargas/",
            Internal::Settings => "rsm://ajustes/",
            Internal::ClearData => "rsm://ajustes/borrar",
            Internal::Passwords => "rsm://contrasenas/",
            Internal::Addresses => "rsm://ajustes/direcciones",
        }
    }
}

#[derive(Clone, Debug)]
pub enum View {
    Blank,
    Web,
    Internal(Internal),
    Error(ErrorKind),
    /// Pestana descartada o restaurada sin cargar.
    Unloaded,
}

#[derive(Clone, Debug)]
pub enum Security {
    None,
    Internal,
    Secure(Box<ConnectionInfo>),
    Insecure,
    Dangerous,
    File,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub url: Url,
    pub title: String,
    pub favicon: Option<Arc<rsm_gfx::Image>>,
    /// Cuerpo de un POST (al volver se repite como GET; ver ESTADO).
    pub post: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transition {
    Typed,
    Link,
    Reload,
    BackForward(usize),
    Generated,
}

pub struct NavInFlight {
    pub id: u64,
    pub url: Url,
    pub transition: Transition,
    pub cancel: Option<Canceller>,
    pub decide: Option<mpsc::Sender<Decision>>,
    /// Navegacion con la respuesta aceptada: llegan los datos.
    pub doc: Option<(PageId, DocumentId)>,
    pub replace: bool,
    pub started: Instant,
    /// Documento que la pidio y su politica, para `document.referrer`.
    pub referrer: Option<(Url, Option<rsm_net::ReferrerPolicy>)>,
}

#[derive(Clone, Debug)]
pub struct PageDialog {
    pub page: PageId,
    pub id: u32,
    pub kind: DialogKind,
    pub message: String,
    pub origin: String,
    pub edit: crate::ui::edit::TextEdit,
}

#[derive(Clone, Debug)]
pub struct PermissionPrompt {
    pub page: PageId,
    pub request: RequestId,
    pub kind: PermissionKind,
    pub origin: Origin,
}

pub struct Tab {
    pub id: u64,
    pub entries: Vec<Entry>,
    pub index: Option<usize>,
    pub nav: Option<NavInFlight>,
    pub page: Option<PageId>,
    pub view: View,
    pub loading: bool,
    pub progress: f32,
    pub load_start: Instant,
    pub security: Security,
    pub zoom: f32,
    pub pinned: bool,
    /// La pagina esta emitiendo sonido, y el usuario la silencio.
    pub audible: bool,
    pub muted: bool,
    pub find_id: u32,
    pub find_result: (u32, u32),
    pub hover_url: Option<String>,
    pub cursor: Cursor,
    pub hung: bool,
    pub last_active: Instant,
    pub dialog: Option<PageDialog>,
    pub permission: Option<PermissionPrompt>,
    /// Desplazamiento de las paginas internas.
    pub scroll: f32,
    pub opener_popup_blocked: Option<Url>,
}

impl Tab {
    pub fn new(id: u64) -> Tab {
        let now = Instant::now();
        Tab {
            id,
            entries: Vec::new(),
            index: None,
            nav: None,
            page: None,
            view: View::Blank,
            loading: false,
            progress: 0.0,
            load_start: now,
            security: Security::None,
            zoom: 1.0,
            pinned: false,
            audible: false,
            muted: false,
            find_id: 0,
            find_result: (0, 0),
            hover_url: None,
            cursor: Cursor::Arrow,
            hung: false,
            last_active: now,
            dialog: None,
            permission: None,
            scroll: 0.0,
            opener_popup_blocked: None,
        }
    }

    pub fn entry(&self) -> Option<&Entry> {
        self.index.and_then(|i| self.entries.get(i))
    }

    pub fn entry_mut(&mut self) -> Option<&mut Entry> {
        self.index.and_then(|i| self.entries.get_mut(i))
    }

    pub fn url(&self) -> Option<&Url> {
        self.entry().map(|e| &e.url)
    }

    /// URL que muestra el omnibox: la pendiente si es escrita, si no la confirmada.
    pub fn display_url(&self) -> Option<&Url> {
        match &self.nav {
            Some(n) if n.transition == Transition::Typed && n.doc.is_none() => Some(&n.url),
            _ => self.url(),
        }
    }

    pub fn title(&self) -> String {
        match self.entry() {
            Some(e) if !e.title.trim().is_empty() => e.title.clone(),
            Some(e) => match Internal::from_url(&e.url) {
                Some(i) => crate::strings::internal_title(i).to_string(),
                None => super::omnibox::display_url(&e.url),
            },
            None => match &self.nav {
                Some(n) => n.url.as_str().to_string(),
                None => crate::strings::NEW_TAB.to_string(),
            },
        }
    }

    pub fn favicon(&self) -> Option<&Arc<rsm_gfx::Image>> {
        self.entry().and_then(|e| e.favicon.as_ref())
    }

    pub fn can_back(&self) -> bool {
        self.index.is_some_and(|i| i > 0)
    }

    pub fn can_forward(&self) -> bool {
        self.index.is_some_and(|i| i + 1 < self.entries.len())
    }

    pub fn is_internal(&self) -> Option<Internal> {
        match &self.view {
            View::Internal(i) => Some(*i),
            _ => None,
        }
    }

    /// Anade (o sustituye) la entrada confirmada.
    /// Entradas que tendra el historial de sesion tras confirmar una navegacion (`history.length`).
    pub fn length_after(&self, transition: Transition, replace: bool) -> u32 {
        let n = match transition {
            Transition::BackForward(_) | Transition::Reload => self.entries.len(),
            _ if replace && self.index.is_some() => self.entries.len(),
            _ => self.index.map_or(0, |i| i + 1) + 1,
        };
        n.clamp(1, 50) as u32
    }

    pub fn commit_entry(&mut self, e: Entry, transition: Transition, replace: bool) {
        match transition {
            Transition::BackForward(i) if i < self.entries.len() => {
                self.entries[i] = e;
                self.index = Some(i);
            }
            Transition::Reload if self.index.is_some() => {
                if let Some(cur) = self.entry_mut() {
                    cur.url = e.url;
                    cur.post = e.post;
                }
            }
            _ if replace && self.index.is_some() => {
                if let Some(cur) = self.entry_mut() {
                    *cur = e;
                }
            }
            _ => {
                let at = self.index.map_or(0, |i| i + 1);
                self.entries.truncate(at);
                self.entries.push(e);
                if self.entries.len() > 200 {
                    self.entries.remove(0);
                }
                self.index = Some(self.entries.len() - 1);
            }
        }
    }
}
