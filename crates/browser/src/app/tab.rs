//! Pestana: historial de sesion, navegacion en curso, vista y estado.

use super::nav::{Decision, ErrorKind};
use rsm_net::{Canceller, ConnectionInfo};
use rsm_protocol::{Cursor, DocumentId, PageId, PermissionKind, RequestId};
use rsm_url::{Origin, Url};
use std::collections::VecDeque;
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
                let path = u.path().to_ascii_lowercase();
                if path.contains("direcciones") || path.contains("addresses") {
                    Internal::Addresses
                } else if path.contains("borrar") || path.contains("clear") {
                    Internal::ClearData
                } else {
                    Internal::Settings
                }
            }
            _ => return None,
        })
    }

    /// Direccion de la pagina en el idioma de la interfaz; [`Internal::from_url`] acepta las dos.
    pub fn url(self) -> &'static str {
        self.url_in(rsm_strings::lang())
    }

    pub fn url_in(self, lang: rsm_strings::Lang) -> &'static str {
        match (self, lang == rsm_strings::Lang::En) {
            (Internal::NewTab, false) => "rsm://nueva-pestana/",
            (Internal::History, false) => "rsm://historial/",
            (Internal::Bookmarks, false) => "rsm://marcadores/",
            (Internal::Downloads, false) => "rsm://descargas/",
            (Internal::Settings, false) => "rsm://ajustes/",
            (Internal::ClearData, false) => "rsm://ajustes/borrar",
            (Internal::Passwords, false) => "rsm://contrasenas/",
            (Internal::Addresses, false) => "rsm://ajustes/direcciones",
            (Internal::NewTab, true) => "rsm://newtab/",
            (Internal::History, true) => "rsm://history/",
            (Internal::Bookmarks, true) => "rsm://bookmarks/",
            (Internal::Downloads, true) => "rsm://downloads/",
            (Internal::Settings, true) => "rsm://settings/",
            (Internal::ClearData, true) => "rsm://settings/clearBrowserData",
            (Internal::Passwords, true) => "rsm://passwords/",
            (Internal::Addresses, true) => "rsm://settings/addresses",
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
    /// Llego de enviar un formulario (POST): no se vuelve a pedir (ver `repost`).
    pub post: bool,
    /// Documento que la creo: volver a otra entrada del mismo documento no lo recarga.
    pub doc: Option<(PageId, DocumentId)>,
    /// Lo que la pagina guarda en ella (`history.state`, Navigation API).
    pub state: crate::history::EntryState,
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
    /// GET o HEAD sin cuerpo: si acaba en descarga y tiene que esperar turno, se puede pedir de nuevo.
    pub(crate) idempotent: bool,
    pub decide: Option<mpsc::Sender<Decision>>,
    /// Navegacion con la respuesta aceptada: llegan los datos.
    pub doc: Option<(PageId, DocumentId)>,
    pub replace: bool,
    pub started: Instant,
    /// La pidio el usuario (interfaz, o la pagina con una pulsacion suya aun sin gastar): si acaba
    /// en descarga, no cuenta como descarga automatica.
    pub gesture: bool,
    /// La pidio una pagina (no la interfaz) y no es recarga ni recorrido.
    pub(crate) from_page: bool,
    /// Pulsacion (pestana, `input_seq`) durante la que la pidio una pagina, con gesto o sin el.
    pub click: Option<(u64, u64)>,
    /// Origen del documento que la pidio (para las descargas automaticas de un sitio).
    pub initiator: Option<String>,
    /// Respuesta ya llegada que espera a que se decida una descarga pedida antes, con el sitio
    /// de su descarga (ver `download_queue::asked_before`).
    pub(crate) held: Option<(Box<rsm_net::ResponseHead>, String)>,
    /// Banderas `sandbox` del documento que la pidio: sin `allow-downloads` no descarga nada.
    pub(crate) sandbox: u32,
    /// Envia un formulario con POST.
    pub(crate) post: bool,
    /// La respuesta a un envio: la que se anota o la guardada que se repite (ver `repost`).
    pub(crate) keep: Option<crate::repost::Keep>,
    /// La peticion, si envia un formulario (ver `repost`).
    pub(crate) sent: Option<Arc<rsm_net::Request>>,
}

/// Un sitio ya hizo su descarga automatica en esta pestana y pide otra sin gesto del usuario:
/// la respuesta espera aqui (sin escribir nada) hasta que el usuario decida.
pub struct DownloadPrompt {
    pub origin: String,
    pub head: Box<rsm_net::ResponseHead>,
    pub decide: mpsc::Sender<Decision>,
    pub cancel: Option<Canceller>,
    pub(crate) idempotent: bool,
}

impl DownloadPrompt {
    /// Descarta la descarga retenida.
    pub fn reject(self) {
        let _ = self.decide.send(Decision::Cancel);
        if let Some(c) = self.cancel {
            c.cancel();
        }
    }
}

pub use crate::dialogs::PageDialog;

#[derive(Clone, Debug)]
pub struct PermissionPrompt {
    pub page: PageId,
    pub request: RequestId,
    pub kind: PermissionKind,
    pub origin: Origin,
    /// La peticion de `getUserMedia`: se contesta aparte y no se recuerda nada.
    pub capture: Option<u64>,
}

/// Pagina congelada en la cache de ida y vuelta de una pestana, con lo que el navegador
/// mostraba de ella.
pub struct Cached {
    pub page: PageId,
    pub doc: DocumentId,
    /// Entrada del historial en la que estaba.
    pub entry: usize,
    pub security: Security,
    pub address_space: rsm_net::AddressSpace,
    pub zoom: f32,
    pub at: Instant,
    /// El renderer confirmo que se congelo.
    pub confirmed: bool,
}

pub struct Tab {
    pub id: u64,
    pub entries: crate::history::Entries,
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
    /// Su `sessionStorage`, que comparte con las paginas que va teniendo (ver `session_store`).
    pub(crate) storage: std::sync::Arc<crate::storage::LocalStorage>,
    /// El de la pestana que la abrio, para copiarlo antes de su primera pagina.
    pub(crate) opener_storage: Option<std::sync::Arc<crate::storage::LocalStorage>>,
    /// La pagina esta emitiendo sonido, y el usuario la silencio.
    pub audible: bool,
    pub muted: bool,
    /// Algun documento suyo esta usando la ubicacion.
    pub locating: bool,
    /// Lo que capta (ver `recording`).
    pub(crate) recording: Option<crate::recording::Recording>,
    pub find_id: u32,
    pub find_result: (u32, u32),
    pub hover_url: Option<Url>,
    pub cursor: Cursor,
    pub hung: bool,
    pub last_active: Instant,
    pub dialog: Option<PageDialog>,
    pub(crate) dialog_log: crate::dialogs::DialogLog,
    pub permission: Option<PermissionPrompt>,
    /// Preguntas que esperan a que se conteste `permission`, por orden de llegada.
    pub(crate) permission_queue: VecDeque<PermissionPrompt>,
    /// Incognito: peticiones que se deniegan sin preguntar a partir de ese instante.
    pub(crate) quiet_denials: Vec<(crate::permission_policy::VisibleDelay, PermissionPrompt)>,
    /// Espacio de direcciones (IP) de donde vino el documento: sus navegaciones lo llevan como el
    /// de quien las pide, como las de sus marcos (proteccion de red local).
    pub address_space: rsm_net::AddressSpace,
    /// Pregunta por las descargas automaticas de un sitio.
    pub download_prompt: Option<DownloadPrompt>,
    /// Pulsaciones del usuario en la pagina (raton, teclas, texto): cada una es un gesto nuevo.
    pub input_seq: u64,
    /// El usuario hizo algo en el documento actual desde que llego o desde el ultimo atras o
    /// adelante de la interfaz (ver `page_adds_entry`).
    pub(crate) activated: bool,
    /// Pulsacion (valor de `input_seq`) que ya se gasto en una navegacion con gesto.
    pub download_gesture: Option<u64>,
    /// Pulsacion (valor de `input_seq`) que ya dio una descarga, con gesto o gratis.
    pub download_click: Option<u64>,
    /// Desplazamiento de las paginas internas.
    pub scroll: f32,
    pub opener_popup_blocked: Option<(Url, u32)>,
    /// Cache de ida y vuelta: paginas anteriores de esta pestana, vivas y congeladas.
    pub bfcache: Vec<Cached>,
    /// El documento actual podria entrar en ella (HTTP(S), sin `Cache-Control: no-store`).
    pub cacheable: bool,
    /// Lo que espera a `beforeunload` (ver `leave`).
    pub leaving: Option<crate::leave::Leave>,
    /// Valor de `input_seq` cuando el usuario se quedo en la pagina ante una pregunta que ella
    /// provoco: hasta otra entrada suya, la pagina no consigue otra (ver `leave`).
    pub leave_refused: Option<u64>,
    /// Ultima imagen del documento anterior, que se sigue viendo hasta el primer fotograma de una
    /// pagina nueva (la del documento anterior quedo congelada o cerrada).
    pub held: Option<(Arc<rsm_gfx::Image>, Instant)>,
    /// Estado de la Navigation API de la navegacion que pidio la pagina, con su origen.
    pub(crate) pending_state: Option<(Origin, Vec<u8>)>,
    /// Recorrido que el documento aun puede cancelar, y el `input_seq` del ultimo cancelado.
    pub(crate) pending_traversal: Option<crate::history::PendingTraversal>,
    pub(crate) canceled_at: u64,
}

impl Tab {
    pub fn new(id: u64) -> Tab {
        let now = Instant::now();
        Tab {
            id,
            entries: Default::default(),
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
            storage: Default::default(),
            opener_storage: None,
            audible: false,
            muted: false,
            locating: false,
            recording: None,
            find_id: 0,
            find_result: (0, 0),
            hover_url: None,
            cursor: Cursor::Arrow,
            hung: false,
            last_active: now,
            dialog: None,
            dialog_log: Default::default(),
            permission: None,
            permission_queue: VecDeque::new(),
            quiet_denials: Vec::new(),
            address_space: rsm_net::AddressSpace::Public,
            download_prompt: None,
            input_seq: 0,
            activated: false,
            download_gesture: None,
            download_click: None,
            scroll: 0.0,
            opener_popup_blocked: None,
            bfcache: Vec::new(),
            cacheable: false,
            leaving: None,
            leave_refused: None,
            held: None,
            pending_state: None,
            pending_traversal: None,
            canceled_at: 0,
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
        if let Some(url) = self.held_title() {
            return url;
        }
        match self.entry() {
            Some(e) if !e.title.trim().is_empty() => e.title.clone(),
            Some(e) => match Internal::from_url(&e.url) {
                Some(i) => crate::strings::internal_title(i).to_string(),
                None => super::omnibox::display_url(&e.url),
            },
            None => match &self.nav {
                Some(n) => super::omnibox::display_url(&n.url),
                None => crate::strings::NEW_TAB.to_string(),
            },
        }
    }

    /// La URL que hace de titulo, si la pagina no tiene uno (o el guardado es su URL).
    pub fn url_title(&self) -> Option<&Url> {
        match self.entry() {
            Some(e) if !e.title.trim().is_empty() && e.title != super::omnibox::display_url(&e.url) => None,
            Some(e) => Internal::from_url(&e.url).is_none().then_some(&e.url),
            None => self.nav.as_ref().map(|n| &n.url),
        }
    }

    /// El titulo de la ventana con esta pestana delante.
    pub(crate) fn window_title(&self) -> String {
        let title = self.url_title().map_or_else(|| self.title(), crate::ui::url_view::short);
        format!("{title} - {}", crate::strings::APP_NAME)
    }

    pub fn favicon(&self) -> Option<&Arc<rsm_gfx::Image>> {
        self.entry().and_then(|e| e.favicon.as_ref())
    }

    /// El icono de la entrada `j` para el menu de atras y adelante. Una restaurada no lo tiene hasta que
    /// se vuelve a ella (no se guarda): se toma el de otra entrada de su origen que ya lo tenga.
    pub(crate) fn entry_icon(&self, j: usize) -> Option<&Arc<rsm_gfx::Image>> {
        let e = self.entries.get(j)?;
        e.favicon.as_ref().or_else(|| {
            let origin = e.url.origin();
            self.entries.iter().filter(|o| o.url.origin().same_origin(&origin)).find_map(|o| o.favicon.as_ref())
        })
    }

    /// Si la entrada `j` es del documento que se esta viendo, la posicion de `j` entre las de
    /// ese documento (0, la que lo cargo).
    pub fn same_document_index(&self, j: usize) -> Option<(PageId, DocumentId, u32)> {
        let d = self.entry()?.doc?;
        if self.entries.get(j)?.doc != Some(d) || self.page != Some(d.0) {
            return None;
        }
        let first = (0..=j).rev().take_while(|&k| self.entries[k].doc == Some(d)).last()?;
        Some((d.0, d.1, (j - first) as u32))
    }

    /// Si atras (o adelante) de la interfaz llevan a alguna parte: lo que se salta no cuenta.
    pub fn can_back(&self) -> bool {
        self.interface_target(-1).is_some()
    }

    pub fn can_forward(&self) -> bool {
        self.interface_target(1).is_some()
    }

    pub fn is_internal(&self) -> Option<Internal> {
        match &self.view {
            View::Internal(i) => Some(*i),
            _ => None,
        }
    }

    /// Un cambio dentro del documento (`pushState`, un fragmento, `intercept()`) que dice su
    /// renderer: entrada nueva o sustituida.
    pub fn commit_same_document(&mut self, url: Url, replace: bool, state: crate::history::EntryState) {
        if !replace {
            self.page_adds_entry();
        }
        let entry = self.same_document_entry(url, replace, state);
        self.commit_entry(entry, Transition::Link, replace);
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

    pub fn commit_entry(&mut self, mut e: Entry, transition: Transition, replace: bool) {
        self.prepare_entry(&mut e, transition, replace);
        (self.pending_state, self.pending_traversal) = (None, None);
        // Con otro documento, lo que el usuario hizo en el anterior no vale.
        let current = self.index.and_then(|i| self.entries.get(i)).and_then(|c| c.doc);
        if e.doc.is_none() || current != e.doc {
            self.activated = false;
        }
        e.state.visited = crate::profile::now();
        crate::history::place(&mut self.entries, &mut self.index, e, transition, replace);
        self.settle_document();
        self.trim_states();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(url: &str, doc: Option<(PageId, DocumentId)>) -> Entry {
        Entry { url: Url::parse(url).unwrap(), title: String::new(), favicon: None, post: false, doc, state: Default::default() }
    }

    /// Las direcciones internas de los dos idiomas llevan a la misma pagina, sea cual sea la interfaz.
    #[test]
    fn internal_urls_round_trip_in_both_languages() {
        use rsm_strings::Lang;
        let all = [
            Internal::NewTab,
            Internal::History,
            Internal::Bookmarks,
            Internal::Downloads,
            Internal::Settings,
            Internal::ClearData,
            Internal::Passwords,
            Internal::Addresses,
        ];
        for i in all {
            for l in [Lang::Es, Lang::En] {
                let u = Url::parse(i.url_in(l)).unwrap();
                assert_eq!(Internal::from_url(&u), Some(i), "{}", i.url_in(l));
            }
        }
    }

    #[test]
    fn an_entry_without_icon_shows_the_one_of_its_site() {
        let mut t = Tab::new(1);
        for url in ["https://a.test/1", "https://a.test/2", "https://b.test/", "data:text/html,x", "data:text/html,y"] {
            t.commit_entry(entry(url, None), Transition::Link, false);
        }
        let icon = rsm_gfx::Image::new(1, 1, vec![0; 4]).unwrap();
        t.entries.set_favicon(1, icon.clone());
        t.entries.set_favicon(3, icon);
        // Ni otro sitio ni un origen opaco toman prestado.
        let shown: Vec<bool> = (0..5).map(|j| t.entry_icon(j).is_some()).collect();
        assert_eq!(shown, [true, true, false, true, false]);
    }

    #[test]
    fn entries_of_the_shown_document_are_found_by_position() {
        let mut t = Tab::new(1);
        t.commit_entry(entry("https://a.test/", Some((1, 1))), Transition::Typed, false);
        t.commit_entry(entry("https://a.test/#x", Some((1, 1))), Transition::Link, false);
        t.commit_entry(entry("https://a.test/b", Some((1, 2))), Transition::Link, false);
        t.commit_entry(entry("https://a.test/b#/media/f", Some((1, 2))), Transition::Link, false);
        t.page = Some(1);
        // Desde la ultima: la anterior es del mismo documento (posicion 0 de las suyas).
        assert_eq!(t.same_document_index(2), Some((1, 2, 0)));
        // Las del documento anterior no: hay que cargarlo (o sacarlo de la cache).
        assert_eq!(t.same_document_index(1), None);
        // Con otra pagina en la pestana, ninguna.
        t.page = Some(7);
        assert_eq!(t.same_document_index(2), None);
        // Al recargar, la entrada pasa a ser del documento nuevo.
        t.page = Some(1);
        t.commit_entry(entry("https://a.test/b#/media/f", Some((1, 3))), Transition::Reload, false);
        assert_eq!(t.entry().unwrap().doc, Some((1, 3)));
        assert_eq!(t.same_document_index(2), None);
    }
}
