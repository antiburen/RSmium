//! El historial de sesion de una pestaña como lo ven los documentos (`history`, Navigation API):
//! la identidad y los estados de cada entrada, el tramo del mismo origen que se le cuenta a un
//! documento y los recorridos que puede cancelar. Lo que de ellas va a disco lo lleva
//! `session_store`.

use crate::app::tab::{Entry, Tab, Transition};
use rsm_host::frame_forms::{self, FrameForm};
use rsm_protocol::{Bytes, DocumentId, FormState, HistoryItem, HistoryView, PageId};
use rsm_url::{Origin, Url};
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

/// Entradas de una pestaña.
pub const MAX_ENTRIES: usize = 200;
/// Lo que ocupan juntos los estados de las entradas de una pestaña.
const MAX_TAB_STATE: usize = 4 << 20;
/// Lo que ocupan juntas las direcciones y los estados que se le cuentan a un documento, sin
/// contar la entrada actual (el mensaje que lo lleva tiene su propio tope).
const MAX_VIEW: usize = 2 << 20;
/// El estado de `navigation.activation.from` que se cuenta.
const MAX_FROM_STATE: usize = 256 << 10;

/// Lo que la pagina guarda en una entrada y con lo que se la nombra.
#[derive(Clone, Debug, Default)]
pub struct EntryState {
    /// `NavigationHistoryEntry.key` e `id` (vacios hasta que se confirma).
    pub key: String,
    pub id: String,
    /// Origen del documento que la cargo (`None`: el de su URL).
    pub origin: Option<Origin>,
    /// Estado de la Navigation API y `history.state`, serializados.
    pub state: Vec<u8>,
    pub history_state: Vec<u8>,
    /// Atras y adelante de la interfaz no se paran en ella: la pagina anadio otra entrada sin que
    /// el usuario hubiera hecho nada en su documento (como Chrome, contra quien atrapa el boton).
    pub skip: bool,
    /// Desplazamiento del documento, para volver a el.
    pub scroll: (f32, f32),
    /// Cuando se confirmo por ultima vez (segundos Unix): al borrar historial de un periodo se
    /// van las de ese periodo.
    pub visited: i64,
    /// Lo escrito sin enviar en sus formularios, para devolverlo al volver a ella.
    pub form: Option<Arc<FormState>>,
    /// Lo mismo de sus marcos del mismo sitio.
    pub frames: Arc<Vec<FrameForm>>,
    /// Su documento llego con `Cache-Control: no-store`: lo escrito en el no va a disco.
    pub no_store: bool,
    /// Las entradas de un mismo documento comparten numero (0: aun sin confirmar), como el
    /// `document sequence number` de Chrome. Se guarda: al volver a cargar el documento de una,
    /// las demas vuelven a ser suyas.
    pub group: u64,
    /// La respuesta, si llego al enviar un formulario (ver `repost`). Solo en memoria.
    pub saved: Option<Arc<crate::repost::Saved>>,
    /// Lo que se envio para recibirlo, para reenviarlo si el usuario quiere. Solo en memoria.
    pub sent: Option<Arc<crate::repost::Sent>>,
    /// El usuario dijo que no a reenviarlo: las recargas que pida este documento se ignoran.
    pub declined: bool,
}

/// Las entradas de una pestana. Lo que se guarda de ellas en disco solo se rehace cuando sus
/// contadores cambian: `version` sube cada vez que se piden para cambiarlas (`DerefMut`), y
/// `scrolls` cuando solo cambia un desplazamiento.
#[derive(Default)]
pub struct Entries {
    list: Vec<Entry>,
    version: u64,
    scrolls: u64,
    forms: u64,
}

impl Deref for Entries {
    type Target = Vec<Entry>;

    fn deref(&self) -> &Vec<Entry> {
        &self.list
    }
}

impl DerefMut for Entries {
    fn deref_mut(&mut self) -> &mut Vec<Entry> {
        self.version += 1;
        &mut self.list
    }
}

impl<'a> IntoIterator for &'a mut Entries {
    type Item = &'a mut Entry;
    type IntoIter = std::slice::IterMut<'a, Entry>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl<'a> IntoIterator for &'a Entries {
    type Item = &'a Entry;
    type IntoIter = std::slice::Iter<'a, Entry>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl Entries {
    pub(crate) fn version(&self) -> u64 {
        self.version
    }

    pub(crate) fn scrolls(&self) -> u64 {
        self.scrolls
    }

    pub(crate) fn forms(&self) -> u64 {
        self.forms
    }

    fn set_form(&mut self, i: usize, form: Option<Arc<FormState>>) {
        if let Some(e) = self.list.get_mut(i).filter(|e| e.state.form != form) {
            e.state.form = form;
            self.forms += 1;
        }
    }

    fn set_frame(&mut self, i: usize, frame: FrameForm, fresh: bool) {
        if self.list.get_mut(i).is_some_and(|e| frame_forms::keep(&mut e.state.frames, frame, fresh)) {
            self.forms += 1;
        }
    }

    fn scroll_to(&mut self, i: usize, at: (f32, f32)) {
        if let Some(e) = self.list.get_mut(i).filter(|e| e.state.scroll != at) {
            e.state.scroll = at;
            self.scrolls += 1;
        }
    }

    /// El icono no se guarda: no cuenta como cambio.
    pub(crate) fn set_favicon(&mut self, i: usize, image: Arc<rsm_gfx::Image>) {
        if let Some(e) = self.list.get_mut(i) {
            e.favicon = Some(image);
        }
    }
}

/// El recorrido que se le ha pedido a un documento y aun puede cancelar.
#[derive(Clone, Debug)]
pub struct PendingTraversal {
    pub from: usize,
    pub to: usize,
    pub key: String,
    pub cancelable: bool,
    /// Lo pidio el usuario desde la interfaz.
    pub user: bool,
}

/// Origen de una entrada; `None` si es opaco (no comparte entradas con nadie).
fn origin_of(e: &Entry) -> Option<Origin> {
    Some(e.state.origin.clone().unwrap_or_else(|| e.url.origin())).filter(|o| !o.is_opaque())
}

fn same_origin(a: &Entry, b: &Entry) -> bool {
    matches!((origin_of(a), origin_of(b)), (Some(x), Some(y)) if x.same_origin(&y))
}

/// Un identificador de entrada (UUID v4).
pub(crate) fn new_id() -> String {
    let mut b = [0u8; 16];
    // Sin azar del sistema no se inventa: la entrada queda sin nombre.
    if rsm_sys::crypto::random_bytes(&mut b).is_err() {
        return String::new();
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: Vec<String> = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", h[0..4].concat(), h[4..6].concat(), h[6..8].concat(), h[8..10].concat(), h[10..16].concat())
}

impl Tab {
    /// Pone a `e` la identidad y los estados que le tocan al confirmarla asi. No cambia los que
    /// ya trae.
    pub fn prepare_entry(&self, e: &mut Entry, transition: Transition, replace: bool) {
        let old = match transition {
            Transition::BackForward(i) => self.entries.get(i),
            Transition::Reload => self.entry(),
            _ if replace => self.entry(),
            _ => None,
        };
        let reload = matches!(transition, Transition::Reload | Transition::BackForward(_));
        // Volver a la misma direccion devuelve donde se estaba, tenga o no origen.
        if let Some(old) = old.filter(|old| reload && old.url == e.url) {
            e.state.scroll = old.state.scroll;
            // El documento que se cargue sigue siendo el de las entradas que compartian el suyo
            // solo si llega con el mismo origen: con otro, o uno opaco, estrena grupo. `file:` es
            // opaco, pero sin `sandbox` la misma direccion es el mismo documento, como en Chrome.
            let file = e.url.scheme() == "file" && old.state.origin.is_none() && e.state.origin.is_none();
            if same_origin(old, e) || file {
                e.state.group = old.state.group;
            }
            // Lo escrito, al recorrer el historial y al cargar una entrada restaurada o
            // descartada; recargar a la vista empieza de cero, como en Chrome.
            let loaded = old.doc.is_some_and(|d| Some(d.0) == self.page);
            if matches!(transition, Transition::BackForward(_)) || !loaded {
                e.state.form.clone_from(&old.state.form);
                e.state.frames.clone_from(&old.state.frames);
            }
        }
        if let Some(old) = old.filter(|old| same_origin(old, e))
            && e.state.key.is_empty()
        {
            e.state.key.clone_from(&old.state.key);
            // Un reemplazo conserva la clave, no la identidad ni los estados.
            if reload {
                e.state.id.clone_from(&old.state.id);
                // Con otra direccion (una redireccion) los estados ya no son suyos.
                if old.url == e.url {
                    e.state.state.clone_from(&old.state.state);
                    e.state.history_state.clone_from(&old.state.history_state);
                }
            }
        }
        if e.state.key.is_empty() {
            e.state.key = new_id();
        }
        if e.state.id.is_empty() {
            e.state.id = new_id();
        }
        if let Some((origin, state)) = &self.pending_state
            && e.state.state.is_empty()
            && origin_of(e).is_some_and(|o| o.same_origin(origin))
        {
            e.state.state.clone_from(state);
        }
    }

    /// La entrada de un cambio dentro del documento (`pushState`, un fragmento, `intercept()`),
    /// con lo que dice el renderer de ella.
    pub(crate) fn same_document_entry(&self, url: Url, replace: bool, mut state: EntryState) -> Entry {
        let current = self.entry();
        let title = current.map(|e| e.title.clone()).unwrap_or_default();
        state.origin = current.and_then(|e| e.state.origin.clone());
        // Sigue donde estaba, en el mismo documento y con lo que hubiera escrito.
        state.form = current.and_then(|e| e.state.form.clone());
        state.frames = current.map(|e| e.state.frames.clone()).unwrap_or_default();
        state.no_store = current.is_some_and(|e| e.state.no_store);
        state.scroll = current.map_or((0.0, 0.0), |e| e.state.scroll);
        state.group = current.map_or(0, |e| e.state.group);
        match current {
            // Al sustituir, la clave es la de la entrada; una nueva no repite la de otra.
            Some(e) if replace => state.key.clone_from(&e.state.key),
            _ if self.entries.iter().any(|e| e.state.key == state.key) => state.key.clear(),
            _ => {}
        }
        // Como en Chrome, ir a un fragmento conserva que llego de un envio; `pushState` y
        // `replaceState` no.
        let post = current.is_some_and(|c| c.post && url.fragment().is_some() && c.url.without_fragment() == url.without_fragment());
        state.saved = current.filter(|_| post).and_then(|c| c.state.saved.clone());
        state.sent = current.filter(|_| post).and_then(|c| c.state.sent.clone());
        state.declined = current.is_some_and(|c| c.state.declined);
        Entry { url, title, favicon: self.favicon().cloned(), post, doc: current.and_then(|e| e.doc), state }
    }

    /// Guarda el estado de la navegacion que pide la pagina actual, para la entrada que cree.
    pub fn hold_navigation_state(&mut self, state: Vec<u8>) {
        self.pending_state = self.entry().and_then(origin_of).map(|o| (o, state));
    }

    /// Los estados que pasan del tope de la pestaña se olvidan, empezando por los mas lejanos.
    pub(crate) fn trim_states(&mut self) {
        let Some(at) = self.index else { return };
        let mut order: Vec<usize> = (0..self.entries.len()).collect();
        order.sort_by_key(|&i| i.abs_diff(at));
        let mut used = 0;
        for i in order {
            let s = &mut self.entries[i].state;
            used += s.state.len() + s.history_state.len() + s.form.as_ref().map_or(0, |f| f.size());
            used += s.frames.iter().map(|f| f.form.size()).sum::<usize>();
            if used > MAX_TAB_STATE && i != at {
                s.state = Vec::new();
                s.history_state = Vec::new();
                s.form = None;
                s.frames = Arc::default();
            }
        }
    }

    /// Lo que se le cuenta del historial al documento de la entrada `at` de `entries`: solo las
    /// contiguas de su origen.
    fn view_of(entries: &[Entry], at: usize) -> HistoryView {
        let Some(current) = entries.get(at) else { return HistoryView::default() };
        let mut view = HistoryView {
            position: at as u32,
            length: entries.len().clamp(1, 50) as u32,
            history_state: Bytes(current.state.history_state.clone()),
            ..Default::default()
        };
        if origin_of(current).is_none() {
            return view;
        }
        let size = |e: &Entry| e.url.as_str().len() + e.state.state.len();
        let (mut low, mut high, mut used) = (at, at, 0);
        // Hacia atras y hacia delante a la vez: si no caben todas, las mas cercanas.
        let (mut back, mut forward) = (true, true);
        while back || forward {
            back = back && low > 0 && same_origin(&entries[low - 1], current) && used + size(&entries[low - 1]) <= MAX_VIEW;
            if back {
                low -= 1;
                used += size(&entries[low]);
            }
            forward = forward && high + 1 < entries.len() && same_origin(&entries[high + 1], current) && used + size(&entries[high + 1]) <= MAX_VIEW;
            if forward {
                high += 1;
                used += size(&entries[high]);
            }
        }
        view.entries = entries[low..=high].iter().map(|e| item(e, e.doc.is_some() && e.doc == current.doc)).collect();
        view.current = (at - low) as u32;
        view
    }

    /// El documento de `page` esta desplazado hasta `at`: es lo de la entrada actual.
    pub(crate) fn note_scroll(&mut self, page: PageId, at: (f32, f32)) {
        if let Some(i) = self.index.filter(|&i| self.entries.get(i).is_some_and(|e| e.doc.is_some_and(|d| d.0 == page))) {
            self.entries.scroll_to(i, at);
        }
    }

    /// Lo escrito en los formularios del documento de `page`: es de la entrada actual, si es de su
    /// direccion.
    pub(crate) fn note_forms(&mut self, page: PageId, form: FormState) {
        let current = |i: &usize| self.entries.get(*i).is_some_and(|e| e.doc.is_some_and(|d| d.0 == page) && e.url.as_str() == form.url);
        if let Some(i) = self.index.filter(current) {
            self.entries.set_form(i, (!form.controls.is_empty()).then(|| Arc::new(form)));
        }
    }

    /// Lo escrito en un marco del documento `doc`: es de la entrada actual, si es la suya.
    pub(crate) fn note_frame_form(&mut self, doc: (PageId, DocumentId), frame: FrameForm, fresh: bool) {
        if let Some(i) = self.index.filter(|&i| self.entries.get(i).is_some_and(|e| e.doc == Some(doc))) {
            self.entries.set_frame(i, frame, fresh);
        }
    }

    /// La pestana recien creada como copia de `from` (duplicar, como Chrome): las mismas
    /// entradas, con sus claves, ids, estados y desplazamiento, todavia sin documento, y una copia
    /// de su `sessionStorage`.
    pub(crate) fn duplicate_from(&mut self, from: &Tab) {
        self.storage.copy_from(&from.storage);
        self.entries.clear();
        self.entries.extend(from.entries.iter().map(|e| Entry { doc: None, ..e.clone() }));
        self.index = from.index;
    }

    /// Quita del atras y adelante las entradas que no son la actual y cumplen `gone`.
    pub(crate) fn forget_entries(&mut self, gone: impl Fn(&Entry) -> bool) {
        let Some(at) = self.index else { return };
        let (mut i, mut before) = (0, 0);
        self.entries.retain(|e| {
            let keep = i == at || !gone(e);
            before += usize::from(keep && i < at);
            i += 1;
            keep
        });
        self.index = Some(before);
    }

    /// Borrar el historial desde `since` (segundos Unix) quita las entradas confirmadas desde
    /// entonces, sea cual sea su direccion, y deja las anteriores (como Chrome).
    pub(crate) fn forget_since(&mut self, since: i64) {
        self.forget_entries(|e| e.state.visited >= since);
    }

    /// El historial tal como lo ve el documento actual.
    pub(crate) fn history_view(&self) -> HistoryView {
        self.index.map_or_else(HistoryView::default, |i| Tab::view_of(&self.entries, i))
    }

    /// El historial que vera el documento de la entrada `j`, al volver a ella, con donde estaba
    /// desplazada: tras restaurar, el documento no lo sabe.
    pub fn history_view_at(&self, j: usize) -> HistoryView {
        let mut view = Tab::view_of(&self.entries, j);
        view.scroll = self.entries.get(j).map(|e| e.state.scroll).filter(|at| *at != (0.0, 0.0));
        view
    }

    /// Con la entrada actual recien confirmada: si es nueva, estrena grupo; y las de su grupo
    /// pasan a ser de su documento.
    pub(crate) fn settle_document(&mut self) {
        let Some(at) = self.index.filter(|&i| i < self.entries.len()) else { return };
        let mut group = self.entries[at].state.group;
        if group == 0 {
            group = 1 + self.entries.iter().map(|e| e.state.group).max().unwrap_or(0);
            self.entries[at].state.group = group;
        }
        let (Some(doc), no_store) = (self.entries[at].doc, self.entries[at].state.no_store) else { return };
        if self.entries.iter().any(|e| e.state.group == group && e.doc != Some(doc)) {
            for e in self.entries.iter_mut().filter(|e| e.state.group == group) {
                (e.doc, e.state.no_store) = (Some(doc), no_store);
            }
        }
    }

    /// Lo que vera el documento nuevo de `e`, ya preparada, antes de confirmarla.
    pub fn history_view_after(&self, e: &Entry, transition: Transition, replace: bool) -> HistoryView {
        let mut entries = self.entries.clone();
        let mut index = self.index;
        place(&mut entries, &mut index, e.clone(), transition, replace);
        let Some(at) = index else { return HistoryView::default() };
        // El documento aun no tiene identidad: son suyas la entrada nueva y las que ya compartian
        // el documento que se vuelve a cargar.
        let mut view = Tab::view_of(&entries, at);
        if let Some(form) = entries[at].state.form.as_deref().filter(|f| f.url == e.url.as_str()) {
            view.form = form.clone();
        }
        let low = at - view.current as usize;
        for (i, item) in view.entries.iter_mut().enumerate() {
            item.same_document = i == view.current as usize || e.state.group != 0 && entries[low + i].state.group == e.state.group;
        }
        view.scroll = matches!(transition, Transition::Reload | Transition::BackForward(_)).then_some(e.state.scroll);
        view.kind = match transition {
            Transition::BackForward(_) => 3,
            Transition::Reload => 2,
            _ if replace => 1,
            _ => 0,
        };
        view.from = self.entry().filter(|from| same_origin(from, e)).map(|from| {
            let mut from = item(from, false);
            if from.state.0.len() > MAX_FROM_STATE {
                from.state = Bytes(Vec::new());
            }
            from
        });
        view
    }

    /// La entrada de clave `key` entre las que ve el documento actual.
    pub fn entry_with_key(&self, key: &str) -> Option<usize> {
        let view = self.history_view();
        let at = self.index?;
        let found = view.entries.iter().position(|e| e.key == key)?;
        (at + found).checked_sub(view.current as usize)
    }

    /// El usuario hizo algo en la pagina: sus entradas vuelven a contar para atras y adelante.
    pub(crate) fn user_activates(&mut self) {
        self.activated = true;
        self.set_skip(false);
    }

    /// La pagina va a anadir una entrada (no a sustituir la actual). Si el usuario no ha hecho
    /// nada en su documento, las que deja en el quedan fuera de atras y adelante.
    pub(crate) fn page_adds_entry(&mut self) {
        if !self.activated {
            self.set_skip(true);
        }
    }

    /// La entrada actual y las de su mismo documento.
    fn set_skip(&mut self, skip: bool) {
        let Some(at) = self.index else { return };
        let doc = self.entries.get(at).and_then(|e| e.doc);
        let goes = |i: usize, e: &Entry| (i == at || doc.is_some() && e.doc == doc) && e.state.skip != skip;
        // Cada pulsacion pasa por aqui: sin nada que cambiar no se tocan.
        if !self.entries.iter().enumerate().any(|(i, e)| goes(i, e)) {
            return;
        }
        for (i, e) in self.entries.iter_mut().enumerate() {
            if goes(i, e) {
                e.state.skip = skip;
            }
        }
    }

    /// A donde van atras (`-1`) y adelante (`1`) desde la interfaz: la primera entrada de ese
    /// lado que no se salte. `history.back()` y compania no miran esto.
    pub(crate) fn interface_target(&self, delta: i32) -> Option<usize> {
        let mut at = self.index?;
        loop {
            at = at.checked_add_signed(delta.signum() as isize)?;
            if !self.entries.get(at)?.state.skip {
                return Some(at);
            }
        }
    }

    /// El usuario (o la pagina) pide ir de la entrada actual a `to`, del mismo documento:
    /// devuelve si puede cancelarlo. Desde la interfaz, solo si el usuario hizo algo en la
    /// pagina desde la ultima vez que ella cancelo uno: nunca dos seguidos.
    pub fn ask_traversal(&mut self, to: usize, user: bool) -> bool {
        let cancelable = !user || self.input_seq != self.canceled_at;
        self.pending_traversal =
            self.index.zip(self.entries.get(to)).map(|(from, e)| PendingTraversal { from, to, key: e.state.key.clone(), cancelable, user });
        cancelable
    }

    /// La pagina cancelo el recorrido a la entrada `key`: la pestaña vuelve donde estaba, si
    /// podia cancelarlo y no ha pasado nada entretanto. Devuelve la direccion de vuelta.
    pub fn cancel_traversal(&mut self, key: &str) -> Option<Url> {
        let p = self.pending_traversal.take()?;
        if !p.cancelable || p.key != key || self.index != Some(p.to) || self.entries.get(p.from)?.doc != self.entries.get(p.to)?.doc {
            return None;
        }
        if p.user {
            self.canceled_at = self.input_seq;
        }
        self.index = Some(p.from);
        self.url().cloned()
    }
}

/// Pone la entrada confirmada en su sitio.
pub(crate) fn place(entries: &mut Vec<Entry>, index: &mut Option<usize>, e: Entry, transition: Transition, replace: bool) {
    let current = index.filter(|&i| i < entries.len());
    match (transition, current) {
        (Transition::BackForward(i), _) if i < entries.len() => {
            // Volver a una entrada no cambia si se salta.
            let skip = entries[i].state.skip;
            entries[i] = e;
            entries[i].state.skip = skip;
            *index = Some(i);
        }
        (Transition::Reload, Some(at)) => {
            let cur = &mut entries[at];
            cur.url = e.url;
            cur.post = e.post;
            cur.doc = e.doc;
            let skip = cur.state.skip;
            cur.state = e.state;
            cur.state.skip = skip;
        }
        (_, Some(at)) if replace => {
            // Sustituida dentro de su documento, sigue como estaba.
            let skip = entries[at].state.skip && e.doc.is_some() && entries[at].doc == e.doc;
            entries[at] = e;
            entries[at].state.skip = skip;
        }
        _ => {
            let at = current.map_or(0, |i| i + 1);
            entries.truncate(at);
            entries.push(e);
            if entries.len() > MAX_ENTRIES {
                entries.remove(0);
            }
            *index = Some(entries.len() - 1);
        }
    }
}

fn item(e: &Entry, same_document: bool) -> HistoryItem {
    HistoryItem { key: e.state.key.clone(), id: e.state.id.clone(), url: e.url.as_str().into(), same_document, state: Bytes(e.state.state.clone()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(url: &str, doc: u64) -> Entry {
        Entry { url: Url::parse(url).unwrap(), title: String::new(), favicon: None, post: false, doc: Some((1, doc)), state: Default::default() }
    }

    fn tab(urls: &[&str]) -> Tab {
        let mut t = Tab::new(1);
        for (i, u) in urls.iter().enumerate() {
            t.commit_entry(entry(u, i as u64 + 1), Transition::Link, false);
        }
        t
    }

    fn seen(v: &HistoryView) -> Vec<&str> {
        v.entries.iter().map(|e| e.url.as_str()).collect()
    }

    #[test]
    fn typed_form_text_follows_the_history_but_not_a_reload() {
        let (one, two) = ("https://a.test/1", "https://a.test/2");
        let mut t = tab(&[one, two]);
        t.page = Some(1);
        let form = |url: &str| {
            let (name, kind, values) = ("q".into(), "text".into(), vec!["x".into()]);
            let control = rsm_protocol::SavedControl { form: "No owner".into(), name, kind, nth: 0, values, card_code: false };
            FormState { url: url.into(), controls: vec![control] }
        };
        // De otra pagina o de otra direccion no es de la entrada.
        t.note_forms(2, form(two));
        t.note_forms(1, form(one));
        assert!(t.entries.iter().all(|e| e.state.form.is_none()));
        t.note_forms(1, form(two));
        t.index = Some(0);
        t.note_forms(1, form(one));
        t.index = Some(1);
        // Si la entrada lo lleva, y si el documento que se cargue lo recibe.
        let after = |t: &Tab, url: &str, how: Transition| {
            let mut e = entry(url, 9);
            e.doc = None;
            t.prepare_entry(&mut e, how, false);
            (e.state.form.is_some(), !t.history_view_after(&e, how, false).form.controls.is_empty())
        };
        assert_eq!(after(&t, two, Transition::Reload), (false, false));
        assert_eq!(after(&t, one, Transition::BackForward(0)), (true, true));
        assert_eq!(after(&t, "https://b.test/1", Transition::BackForward(0)), (false, false));
        // Descartada (sin pagina) o restaurada (sin documento), recargar es cargarla.
        t.page = None;
        assert_eq!(after(&t, two, Transition::Reload), (true, true));
        t.page = Some(1);
        t.entries[1].doc = None;
        assert_eq!(after(&t, two, Transition::Reload), (true, true));
        // Borrado en la pagina, se olvida.
        t.entries[1].doc = Some((1, 2));
        t.note_forms(1, FormState { url: two.into(), controls: Vec::new() });
        assert!(t.entries[1].state.form.is_none());
    }

    #[test]
    fn a_document_sees_only_the_contiguous_entries_of_its_origin() {
        let urls = ["https://a.test/1", "https://a.test/2", "https://b.test/", "https://a.test/3", "http://a.test/4", "https://a.test:8443/5"];
        let mut t = tab(&urls);
        assert_eq!(seen(&t.history_view_at(1)), ["https://a.test/1", "https://a.test/2"]);
        assert_eq!(seen(&t.history_view_at(3)), ["https://a.test/3"]);
        assert_eq!((t.history_view_at(3).current, t.history_view_at(3).position, t.history_view_at(3).length), (0, 3, 6));
        assert_eq!(seen(&t.history_view_at(5)), ["https://a.test:8443/5"]);
        // La clave de una entrada de otro tramo no sirve, aunque sea del mismo origen.
        t.index = Some(1);
        let (near, far) = (t.entries[0].state.key.clone(), t.entries[3].state.key.clone());
        assert_eq!((t.entry_with_key(&near), t.entry_with_key(&far)), (Some(0), None));
        // Un reemplazo (o una redireccion que acaba) en otro origen corta el tramo y no hereda nada.
        t.entries[1].state.state = vec![7];
        let old = t.entries[1].state.key.clone();
        t.commit_entry(entry("https://c.test/", 9), Transition::Link, true);
        assert!(t.entries[1].state.key != old && t.entries[1].state.state.is_empty());
        assert_eq!(seen(&t.history_view()), ["https://c.test/"]);
        assert_eq!(seen(&t.history_view_at(0)), ["https://a.test/1"]);
        let mut e = entry("https://d.test/", 10);
        e.state.state = Vec::new();
        t.prepare_entry(&mut e, Transition::Reload, false);
        assert!(e.state.key != t.entries[1].state.key);
        let view = t.history_view_after(&e, Transition::Reload, false);
        assert_eq!(seen(&view), ["https://d.test/"]);
        assert!(view.from.is_none(), "no se cuenta de donde viene si es de otro origen");
    }

    /// Cargada otra vez, la entrada solo sigue siendo del documento de sus vecinas si llega con su mismo origen.
    #[test]
    fn a_document_of_another_origin_does_not_join_the_entries_of_the_old_one() {
        let opaque = || Some(Url::parse("data:text/html,x").unwrap().origin());
        for (before, after, joins) in [(None, None, true), (None, opaque(), false), (opaque(), None, false), (opaque(), opaque(), false)] {
            let mut t = tab(&["https://a.test/"]);
            t.page = Some(1);
            t.entries[0].state.origin = before;
            let state = EntryState { history_state: vec![7], ..Default::default() };
            let pushed = t.same_document_entry(Url::parse("https://a.test/b").unwrap(), false, state);
            t.commit_entry(pushed, Transition::Link, false);
            let mut e = entry("https://a.test/b", 9);
            e.state.origin = after;
            t.prepare_entry(&mut e, Transition::Reload, false);
            let view = t.history_view_after(&e, Transition::Reload, false);
            assert_eq!(!view.history_state.0.is_empty(), joins);
            assert_eq!(view.entries.iter().filter(|e| e.same_document).count() == 2, joins);
            t.commit_entry(e, Transition::Reload, false);
            // Lo que se dijo al documento es lo que queda apuntado.
            assert_eq!(t.entries[0].doc == t.entries[1].doc, joins);
            assert_eq!(t.entries[0].state.group == t.entries[1].state.group, joins);
        }
    }

    /// `file:` es opaco, pero la misma direccion sin `sandbox` es el mismo documento (como en Chrome).
    #[test]
    fn a_reloaded_file_keeps_its_entries_unless_it_comes_back_sandboxed() {
        let sandboxed = Some(Url::parse("data:text/html,x").unwrap().origin());
        for (after, joins) in [(None, true), (sandboxed, false)] {
            let mut t = tab(&["file:///c:/doc.html"]);
            t.page = Some(1);
            let pushed = t.same_document_entry(Url::parse("file:///c:/doc.html#b").unwrap(), false, EntryState::default());
            t.commit_entry(pushed, Transition::Link, false);
            let mut e = entry("file:///c:/doc.html#b", 9);
            e.state.origin = after;
            t.prepare_entry(&mut e, Transition::Reload, false);
            t.commit_entry(e, Transition::Reload, false);
            assert_eq!(t.entries[0].doc == t.entries[1].doc, joins);
        }
    }

    #[test]
    fn opaque_origins_see_nothing_and_share_with_nobody() {
        let t = tab(&["data:text/html,a", "data:text/html,b"]);
        let v = t.history_view();
        assert!(v.entries.is_empty() && v.length == 2);
        // Un documento aislado de una direccion normal tampoco: manda su origen.
        let mut t = tab(&["https://a.test/1", "https://a.test/2"]);
        t.entries[1].state.origin = Some(Url::parse("data:text/html,x").unwrap().origin());
        assert!(t.history_view().entries.is_empty());
        assert_eq!(seen(&t.history_view_at(0)), ["https://a.test/1"]);
    }

    /// Las direcciones que quedan al ir atras desde la interfaz, desde donde esta.
    fn back_path(t: &mut Tab) -> Vec<String> {
        let at = t.index;
        let mut path = Vec::new();
        while let Some(j) = t.interface_target(-1) {
            t.index = Some(j);
            path.push(t.entries[j].url.path().to_string() + t.entries[j].url.fragment().unwrap_or(""));
        }
        t.index = at;
        path
    }

    /// La pagina anade una entrada en su documento, como con `pushState`.
    fn push(t: &mut Tab, url: &str, doc: u64) {
        t.page_adds_entry();
        t.commit_entry(entry(url, doc), Transition::Link, false);
    }

    #[test]
    fn entries_a_page_adds_without_a_gesture_are_skipped() {
        let mut t = Tab::new(1);
        t.commit_entry(entry("https://a.test/start", 1), Transition::Typed, false);
        t.commit_entry(entry("https://b.test/in", 2), Transition::Typed, false);
        push(&mut t, "https://b.test/in#1", 2);
        push(&mut t, "https://b.test/in#2", 2);
        // La ultima no la ha dejado todavia: atras salta las dos del mismo documento.
        assert_eq!(back_path(&mut t), ["/start"]);
        // Un gesto las devuelve, y con el la pagina puede anadir las que quiera.
        t.user_activates();
        assert_eq!(back_path(&mut t), ["/in1", "/in", "/start"]);
        push(&mut t, "https://b.test/in#3", 2);
        assert_eq!(back_path(&mut t), ["/in2", "/in1", "/in", "/start"]);
        // Otro documento empieza sin gestos.
        t.commit_entry(entry("https://c.test/trap", 3), Transition::Link, false);
        push(&mut t, "https://c.test/trap#x", 3);
        assert_eq!(back_path(&mut t), ["/in3", "/in2", "/in1", "/in", "/start"]);
    }

    #[test]
    fn the_interface_skips_both_ways_and_stops_when_nothing_is_left() {
        let mut t = Tab::new(1);
        t.commit_entry(entry("https://a.test/in", 1), Transition::Typed, false);
        t.page_adds_entry();
        t.commit_entry(entry("https://b.test/out", 2), Transition::Link, false);
        assert_eq!((t.interface_target(-1), t.interface_target(1)), (None, None));
        t.commit_entry(entry("https://c.test/end", 3), Transition::Typed, false);
        assert_eq!(t.interface_target(-1), Some(1));
        t.index = Some(1);
        assert_eq!((t.interface_target(-1), t.interface_target(1)), (None, Some(2)));
        // Volver a ella (con `history.back()`) no cambia que se salte, ni sustituirla.
        t.commit_entry(entry("https://a.test/in", 4), Transition::BackForward(0), false);
        assert!(t.entries[0].state.skip);
        t.commit_entry(entry("https://a.test/in#r", 4), Transition::Link, true);
        assert!(t.entries[0].state.skip);
        t.commit_entry(entry("https://a.test/other", 5), Transition::Link, true);
        assert!(!t.entries[0].state.skip, "otro documento en su sitio es otra entrada");
    }

    #[test]
    fn a_page_cancels_at_most_one_traversal_per_user_gesture() {
        let mut t = tab(&["https://a.test/1", "https://a.test/2", "https://a.test/3"]);
        for e in &mut t.entries {
            e.doc = Some((1, 1));
        }
        let key = |t: &Tab, i: usize| t.entries[i].state.key.clone();
        let go = |t: &mut Tab, to: usize, user: bool| {
            let cancelable = t.ask_traversal(to, user);
            t.index = Some(to);
            cancelable
        };
        // Sin gesto desde que se abrio, atras no se cancela; insistir tampoco sirve.
        assert!(!go(&mut t, 1, true));
        assert_eq!(t.cancel_traversal(&key(&t, 1)), None);
        assert_eq!(t.index, Some(1));
        // Con un gesto, una vez.
        t.input_seq += 1;
        assert!(go(&mut t, 0, true));
        assert_eq!(t.cancel_traversal(&key(&t, 0)).map(|u| u.path().to_string()), Some("/2".into()));
        assert_eq!(t.index, Some(1));
        assert!(!go(&mut t, 0, true));
        assert_eq!(t.cancel_traversal(&key(&t, 0)), None);
        assert_eq!(t.index, Some(0));
        // Una cancelacion con otra clave, tarde o repetida no mueve la pestaña.
        t.input_seq += 1;
        assert!(go(&mut t, 1, true));
        assert_eq!(t.cancel_traversal(&key(&t, 2)), None);
        assert_eq!(t.cancel_traversal(&key(&t, 1)), None);
        assert_eq!(t.index, Some(1));
    }

    #[test]
    fn scroll_returns_only_to_the_same_address_and_forgetting_keeps_the_current_entry() {
        let mut t = tab(&["https://a.test/1", "https://a.test/2", "https://a.test/3"]);
        t.note_scroll(1, (0.0, 30.0));
        assert_eq!(t.entries[2].state.scroll, (0.0, 30.0));
        // Lo que diga otra pagina no es de la entrada actual.
        t.note_scroll(7, (0.0, 99.0));
        assert_eq!(t.entries[2].state.scroll, (0.0, 30.0));
        let back = t.history_view_after(&entry("https://a.test/3", 4), Transition::Reload, false);
        assert_eq!(back.scroll, Some((0.0, 0.0)), "sin preparar no hereda nada");
        let mut same = entry("https://a.test/3", 4);
        t.prepare_entry(&mut same, Transition::Reload, false);
        assert_eq!(t.history_view_after(&same, Transition::Reload, false).scroll, Some((0.0, 30.0)));
        assert_eq!(t.history_view_after(&same, Transition::Link, false).scroll, None);
        // Redirigida a otra direccion, empieza arriba.
        let mut other = entry("https://a.test/4", 5);
        t.prepare_entry(&mut other, Transition::Reload, false);
        assert_eq!(other.state.scroll, (0.0, 0.0));
        t.index = Some(1);
        t.forget_entries(|_| true);
        assert_eq!((t.entries.len(), t.index), (1, Some(0)));
        assert_eq!(t.entries[0].url.as_str(), "https://a.test/2");
    }

    #[test]
    fn states_are_capped_per_tab_keeping_the_nearest() {
        let mut t = tab(&["https://a.test/0", "https://a.test/1", "https://a.test/2", "https://a.test/3", "https://a.test/4", "https://a.test/5"]);
        for e in &mut t.entries {
            e.state.state = vec![0; 1 << 20];
        }
        t.trim_states();
        let kept: Vec<bool> = t.entries.iter().map(|e| !e.state.state.is_empty()).collect();
        assert_eq!(kept, [false, false, true, true, true, true]);
        // Lo que se le cuenta a un documento tambien tiene tope; la actual va siempre.
        let v = t.history_view();
        assert!(v.entries.len() <= 3 && v.entries[v.current as usize].url == "https://a.test/5", "{}", v.entries.len());
    }
}
