//! El historial del documento: la copia de sus entradas (`rsm_webapi_host::history`), los
//! estados serializados y el aviso al navegador. `history`, `location`, los enlaces, los
//! formularios y la Navigation API cambian de entrada solo por aqui.

use rsm_dom::NodeId;
use rsm_js::{Runtime, Value};
use rsm_url::Url;
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::events::{self, Tgt};
use rsm_webapi_core::exc::dom_err;
use rsm_webapi_core::{HistoryCommand, HistoryUpdate, eventloop, message, page, window_api, worker};
use rsm_webapi_host::history::MAX_STATE_BYTES;
pub use rsm_webapi_host::history::{HistoryEntry, HistoryList};

/// `NavigationType`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NavKind {
    Push,
    Replace,
    Reload,
    Traverse,
}

impl NavKind {
    pub fn name(self) -> &'static str {
        match self {
            NavKind::Push => "push",
            NavKind::Replace => "replace",
            NavKind::Reload => "reload",
            NavKind::Traverse => "traverse",
        }
    }
}

/// Lo que decide el evento `navigate`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    /// Sigue su curso.
    Proceed,
    /// `preventDefault()`: no ocurre.
    Cancel,
    /// `intercept()`: se hace dentro del documento.
    Intercept,
    /// `intercept()` con `precommitHandler`: el cambio lo hace `navigation.js` cuando cumplan.
    Deferred,
}

/// Una navegacion que se anuncia antes de hacerla.
pub struct Announce<'a> {
    pub kind: NavKind,
    pub url: &'a str,
    /// `destination.sameDocument`.
    pub same_document: bool,
    pub hash_change: bool,
    pub user_initiated: bool,
    pub cancelable: bool,
    pub can_intercept: bool,
    /// La entrada de destino de un recorrido.
    pub destination: Option<HistoryEntry>,
    /// Estado de la Navigation API del destino, serializado.
    pub state: &'a [u8],
    /// `sourceElement`: el enlace o el formulario.
    pub source: Option<NodeId>,
    /// Los pares de un envio `POST` (`formData`).
    pub form: Option<&'a [(String, String)]>,
    /// Lo que hara falta si el cambio se aplaza (`precommitHandler`).
    pub held: Held<'a>,
}

/// Lo que un cambio aplazado necesita y no esta en el evento.
#[derive(Clone, Copy)]
pub struct Held<'a> {
    /// La entrada de un recorrido, entre las del documento.
    pub index: u32,
    /// A un fragmento: `popstate` al hacerlo.
    pub popstate: bool,
    /// `history.state` de `pushState`, y su forma serializada.
    pub value: Value,
    pub bytes: &'a [u8],
}

impl Default for Held<'_> {
    fn default() -> Self {
        Held { index: 0, popstate: false, value: Value::NULL, bytes: &[] }
    }
}

impl Announce<'_> {
    /// Una navegacion a otro documento pedida por la pagina.
    pub fn new(kind: NavKind, url: &str) -> Announce<'_> {
        Announce {
            kind,
            url,
            same_document: false,
            hash_change: false,
            user_initiated: false,
            cancelable: true,
            can_intercept: false,
            destination: None,
            state: &[],
            source: None,
            form: None,
            held: Held::default(),
        }
    }
}

/// `destination` puede cambiarse dentro del documento (`pushState`, `intercept`).
pub fn rewritable(cur: &Url, to: &Url) -> bool {
    matches!(to.scheme(), "http" | "https")
        && to.scheme() == cur.scheme()
        && to.host_str() == cur.host_str()
        && to.port_or_default() == cur.port_or_default()
        && to.username() == cur.username()
        && to.password() == cur.password()
}

/// Carga la copia del historial la primera vez que se usa.
pub fn ensure(cx: &Cx) {
    if cx.page.borrow().history_loaded {
        return;
    }
    let list = cx.host().history_list();
    // Sin entradas del integrador (marcos, origenes opacos, motor suelto), la del documento.
    let own = list.entries.is_empty().then(|| {
        let url = page::doc_url(cx).as_str().to_string();
        HistoryEntry { key: fresh_id(cx), id: fresh_id(cx), url, same_document: true, state: Vec::new() }
    });
    let mut p = cx.page.borrow_mut();
    p.history_loaded = true;
    if let Some(entry) = own {
        p.history.start(entry);
    }
    p.history.load(list);
}

/// Un identificador de entrada (UUID v4).
pub fn fresh_id(cx: &Cx) -> String {
    let mut b = [0u8; 16];
    cx.host().random_bytes(&mut b);
    window_api::uuid(b)
}

/// Serializa un estado para guardarlo en el historial.
pub fn serialize(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Vec<u8>> {
    let clone = eventloop::structured_clone_for_storage(cx, rt, v)?;
    let mut items = worker::serialize(cx, rt, clone, Value::UNDEFINED)?;
    message::materialize(cx, &mut items).map_err(|m| dom_err(cx, rt, "DataCloneError", m))?;
    match message::encode(&items, MAX_STATE_BYTES) {
        Ok((bytes, ports)) if ports.is_empty() && bytes.len() <= MAX_STATE_BYTES => Ok(bytes),
        _ => Err(dom_err(cx, rt, "DataCloneError", "The state object is too large or cannot be stored.")),
    }
}

/// El valor de un estado guardado; `empty` si no hay o no se entiende.
pub fn deserialize(cx: &Cx, rt: &mut Runtime, bytes: &[u8], empty: Value) -> Res<Value> {
    if bytes.is_empty() {
        return Ok(empty);
    }
    match message::decode(bytes, &[]) {
        Some(items) => Ok(worker::deserialize_ports(cx, rt, items)?.0),
        None => Ok(empty),
    }
}

/// `history.state`: el mismo objeto hasta que cambie la entrada.
pub fn state_value(cx: &Cx, rt: &mut Runtime) -> Res<Value> {
    ensure(cx);
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, "historyState")?;
    if !v.is_undefined() {
        return Ok(v);
    }
    let bytes = cx.page.borrow().history.current().history_state.clone();
    let v = deserialize(cx, rt, &bytes, Value::NULL)?;
    cx.slot_set(rt, g, "historyState", v)?;
    Ok(v)
}

/// Anuncia una navegacion (`navigate`); sin Navigation API en uso no hay a quien.
pub fn announce(cx: &Cx, rt: &mut Runtime, a: &Announce) -> Res<Outcome> {
    ensure(cx);
    crate::announce(cx, rt, a)
}

/// Un cambio de entrada dentro del documento.
pub struct Commit {
    pub kind: NavKind,
    pub url: Url,
    /// Estado de la Navigation API de la entrada nueva, serializado.
    pub state: Vec<u8>,
    /// `history.state`: serializado, y el valor que ya lo representa.
    pub history_state: Vec<u8>,
    pub history_value: Value,
    /// La vista va al fragmento.
    pub scroll: bool,
}

/// Hace el cambio: la copia, `location`, el navegador y la Navigation API.
pub fn commit(cx: &Cx, rt: &mut Runtime, c: Commit) -> Res<()> {
    ensure(cx);
    let url = c.url.as_str().to_string();
    let replace = c.kind != NavKind::Push;
    let (key, id) = {
        let p = cx.page.borrow();
        let cur = &p.history.current().entry;
        match c.kind {
            NavKind::Push => (fresh_id(cx), fresh_id(cx)),
            NavKind::Replace => (cur.key.clone(), fresh_id(cx)),
            _ => (cur.key.clone(), cur.id.clone()),
        }
    };
    let entry = HistoryEntry { key: key.clone(), id: id.clone(), url: url.clone(), same_document: true, state: c.state.clone() };
    {
        let mut p = cx.page.borrow_mut();
        // En un marco no hay entradas propias: la pestaña no las lleva.
        if c.kind == NavKind::Push && p.frame.depth == 0 {
            p.history.push(entry, c.history_state.clone());
        } else {
            p.history.replace(entry, c.history_state.clone());
        }
        p.url = c.url;
        // Sin `<base>`, las URL relativas se resuelven contra la del documento.
        p.base_cache = None;
    }
    let g = rt.global_object();
    cx.slot_set(rt, g, "historyState", c.history_value)?;
    let left_at = (!replace).then(|| cx.host().viewport()).map(|v| (v.scroll_x as f32, v.scroll_y as f32));
    cx.host().history_update(HistoryUpdate { url, replace, scroll: c.scroll, key, id, state: c.state, history_state: c.history_state, left_at });
    crate::changed(cx, rt, c.kind)?;
    Ok(())
}

/// `navigation.updateCurrentEntry`: solo cambia el estado de la entrada actual.
pub fn update_state(cx: &Cx, state: Vec<u8>) {
    ensure(cx);
    let url = page::doc_url(cx).as_str().to_string();
    let update = {
        let mut p = cx.page.borrow_mut();
        p.history.set_state(state.clone());
        let slot = p.history.current();
        HistoryUpdate {
            url,
            replace: true,
            scroll: false,
            key: slot.entry.key.clone(),
            id: slot.entry.id.clone(),
            state,
            history_state: slot.history_state.clone(),
            left_at: None,
        }
    };
    cx.host().history_update(update);
}

/// Pide a la pestaña ir a una entrada; el recorrido a otro documento se anuncia antes (a uno
/// del mismo, cuando el navegador contesta).
pub fn traverse(cx: &Cx, rt: &mut Runtime, delta: i32) -> Res<()> {
    ensure(cx);
    let target = {
        let p = cx.page.borrow();
        let at = p.history.current_index() as i64 + i64::from(delta);
        usize::try_from(at).ok().and_then(|i| p.history.slots().get(i)).map(|s| s.entry.clone())
    };
    if let Some(entry) = target.filter(|e| !e.same_document) {
        let url = entry.url.clone();
        let mut a = Announce::new(NavKind::Traverse, &url);
        a.cancelable = false;
        a.state = &entry.state;
        a.destination = Some(entry.clone());
        announce(cx, rt, &a)?;
    }
    cx.host().history_go(delta);
    Ok(())
}

/// El navegador recorre a otra entrada de este documento: `navigate` antes de moverse. Falso si
/// la pagina lo cancela (y la pestaña se queda donde estaba).
pub fn traverse_announce(cx: &Cx, rt: &mut Runtime, url: &str, index: u32, list: Option<&HistoryList>, user: bool, cancelable: bool) -> Res<Outcome> {
    ensure(cx);
    let entry = match list {
        Some(l) => l.entries.get(l.current as usize).cloned(),
        None => {
            let mut h = cx.page.borrow().history.clone();
            h.traverse_in_document(index);
            Some(h.current().entry.clone())
        }
    };
    let Some(entry) = entry else { return Ok(Outcome::Proceed) };
    let cur = page::doc_url(cx);
    let hash_change = Url::parse(url).is_ok_and(|u| u.without_fragment() == cur.without_fragment() && u.fragment() != cur.fragment());
    let mut a = Announce::new(NavKind::Traverse, url);
    a.same_document = true;
    a.hash_change = hash_change;
    a.user_initiated = user;
    a.cancelable = cancelable;
    a.can_intercept = true;
    a.state = &entry.state;
    a.destination = Some(entry.clone());
    a.held.index = index;
    let outcome = announce(cx, rt, &a)?;
    if outcome == Outcome::Cancel {
        cx.host().history_command(HistoryCommand::CancelTraverse { key: entry.key.clone() });
    }
    Ok(outcome)
}

/// El recorrido ya hecho: la copia, `location`, `history.state`, `currententrychange`,
/// `popstate` y `hashchange`.
pub fn traversed(cx: &Cx, rt: &mut Runtime, url: &str, index: u32, list: Option<HistoryList>) -> Res<()> {
    ensure(cx);
    let old = page::doc_url(cx);
    let Ok(new) = Url::parse(url) else { return Ok(()) };
    {
        let mut p = cx.page.borrow_mut();
        match list {
            Some(l) => p.history.load(l),
            None => p.history.traverse_in_document(index),
        }
        p.url = new.clone();
        // Sin `<base>`, las URL relativas se resuelven contra la del documento.
        p.base_cache = None;
    }
    let bytes = cx.page.borrow().history.current().history_state.clone();
    let state = deserialize(cx, rt, &bytes, Value::NULL)?;
    let g = rt.global_object();
    cx.slot_set(rt, g, "historyState", state)?;
    let intercepted = crate::changed(cx, rt, NavKind::Traverse)?;
    popstate(cx, rt, state)?;
    // Como Chrome: interceptado, el recorrido no dispara `hashchange`.
    if !intercepted {
        hash_changed(cx, &old, &new);
    }
    Ok(())
}

/// Se abandona la navegacion en curso (ver `window.stop()`).
pub fn stopped(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    crate::stop(cx, rt)
}

/// El usuario deja el documento desde la interfaz hacia la entrada `key`: `navigate`, sin
/// poder impedirlo. De una entrada que no ve (de otro origen) no se entera.
pub fn leaving(cx: &Cx, rt: &mut Runtime, key: &str) -> Res<()> {
    ensure(cx);
    let entry = cx.page.borrow().history.slots().iter().map(|s| &s.entry).find(|e| e.key == key && !e.same_document).cloned();
    let Some(entry) = entry else { return Ok(()) };
    let url = entry.url.clone();
    let mut a = Announce::new(NavKind::Traverse, &url);
    a.user_initiated = true;
    a.cancelable = false;
    a.state = &entry.state;
    a.destination = Some(entry.clone());
    announce(cx, rt, &a)?;
    Ok(())
}

/// Despacha `popstate` con ese estado.
pub fn popstate(cx: &Cx, rt: &mut Runtime, state: Value) -> Res<()> {
    let (ev, d) = events::new_event(cx, rt, "PopStateEvent", "popstate", false, false)?;
    events::with_event(cx, d, |e| {
        e.trusted = true;
    });
    cx.slot_set(rt, ev, "state", state)?;
    let g = rt.global_object();
    events::dispatch(cx, rt, Tgt::Window, g, ev, d)?;
    Ok(())
}

/// Encola `hashchange` si solo cambia el fragmento.
pub fn hash_changed(cx: &Cx, old: &Url, new: &Url) {
    if old.fragment() == new.fragment() || old.without_fragment() != new.without_fragment() {
        return;
    }
    let r = (old.as_str().to_string(), new.as_str().to_string());
    eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let (ev, d) = events::new_event(cx, rt, "HashChangeEvent", "hashchange", false, false)?;
            events::with_event(cx, d, |e| {
                e.trusted = true;
                e.set_str("oldURL", Some(r.0.as_str().into()));
                e.set_str("newURL", Some(r.1.as_str().into()));
            });
            let g = rt.global_object();
            events::dispatch(cx, rt, Tgt::Window, g, ev, d)?;
            Ok(())
        }),
    );
}
