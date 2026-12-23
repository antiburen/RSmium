//! Documento inicial `about:blank` de los marcos, con acceso sincrono.
//!
//! Un `<iframe>` sin `src` ni `srcdoc` (o con `about:blank`) muestra un documento vacio del
//! mismo origen que quien lo contiene, y el estandar lo hace accesible al instante:
//! `contentWindow`, `contentDocument`, sus globales y su DOM, y desde dentro `parent`, `top` y
//! `frameElement`. Aqui ese documento es otra ventana en un realm nuevo del mismo runtime, con
//! su propio `Cx` y su propio arbol. Se crea la primera vez que alguien la pide y se retira
//! cuando el elemento sale del documento o el marco pasa a mostrar otra cosa; aun asi, lo que se
//! tomo de ella sigue funcionando mientras se alcance (ver `Runtime::remove_realm`).
//!
//! Sus tareas (temporizadores, mensajes) corren desde el bucle de la ventana que la contiene.
//! Hereda el origen, la URL base, la CSP y el presupuesto de workers y lienzos de esa ventana.
//!
//! No soportado: este documento no se pinta (el que se ve es el `about:blank` que carga el
//! integrador, siempre vacio), no tiene layout (la geometria da ceros), no descarga nada ni crea
//! workers, y `requestAnimationFrame` no avanza. Los nodos que pasan de una ventana a otra:
//! ver `transplant.rs`.

use crate::cx::{Cx, DocSlot, Res};
use crate::host::{ConsoleLevel, Host, StorageError, StorageKind};
use rsm_dom::NodeId;
use rsm_js::{HostResult, RealmId, Runtime, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

/// Documentos en blanco vivos por ventana.
const MAX_BLANK: usize = 32;
/// Profundidad maxima del arbol de marcos (la misma que aplica el navegador).
const MAX_DEPTH: u8 = 12;

#[derive(Clone)]
#[doc(hidden)] // interno de rsm-webapi
pub struct Child {
    pub cx: Rc<Cx>,
    pub realm: RealmId,
}

#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct Blank {
    kids: RefCell<HashMap<NodeId, Child>>,
    /// Si esta ventana es el documento en blanco de un marco: quien la contiene y el elemento.
    up: RefCell<Option<(Weak<Cx>, NodeId)>>,
}

/// Esta ventana es el documento inicial en blanco de un marco.
#[doc(hidden)] // interno de rsm-webapi
pub fn is_blank_frame(cx: &Cx) -> bool {
    cx.blank.up.borrow().is_some()
}

/// Esta ventana era el documento en blanco de un marco que ya se retiro (ella o uno de los que
/// la contienen): no esta activa, aunque alguien conserve sus objetos.
#[doc(hidden)] // interno de rsm-webapi
pub fn is_retired(cx: &Cx) -> bool {
    let Some((up, n)) = cx.blank.up.borrow().clone() else { return false };
    let Some(parent) = up.upgrade() else { return true };
    let shown = parent.blank.kids.borrow().get(&n).is_some_and(|c| std::ptr::eq(Rc::as_ptr(&c.cx), cx));
    !shown || is_retired(&parent)
}

/// Ejecuta `f` con `realm` activo. Si el realm ya no existe, en el activo.
#[doc(hidden)] // interno de rsm-webapi
pub fn in_realm<R>(rt: &mut Runtime, realm: RealmId, f: impl FnOnce(&mut Runtime) -> R) -> R {
    let prev = rt.enter_realm(realm);
    let r = f(rt);
    if let Some(p) = prev {
        rt.enter_realm(p);
    }
    r
}

/// El elemento es un marco conectado que muestra su documento inicial, del mismo origen.
fn shows_blank(cx: &Cx, n: NodeId) -> bool {
    let d = cx.doc();
    let Some(e) = d.element(n).filter(|e| crate::frames::hosts_frame(e)) else { return false };
    if !d.is_connected(n) || e.attr("srcdoc").is_some() {
        return false;
    }
    let blank = e.attr("src").map(str::trim).is_none_or(|s| s.is_empty() || s.eq_ignore_ascii_case("about:blank"));
    // Aislado sin `allow-same-origin`: su origen es opaco y se ve como de otro origen.
    let isolated = e.attr("sandbox").is_some_and(|s| !s.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case("allow-same-origin")));
    blank && !isolated
}

/// Ventana en blanco del marco `n`, creada si hace falta. `None` si el marco no muestra su
/// documento inicial o no se puede crear (limites).
pub(crate) fn child(cx: &Cx, rt: &mut Runtime, n: NodeId) -> Res<Option<Child>> {
    if !shows_blank(cx, n) {
        close(cx, rt, n);
        return Ok(None);
    }
    if let Some(c) = cx.blank.kids.borrow().get(&n) {
        return Ok(Some(c.clone()));
    }
    if cx.blank.kids.borrow().len() >= MAX_BLANK || cx.page.borrow().frame.depth >= MAX_DEPTH || cx.realm.get().is_none() {
        return Ok(None);
    }
    let Some(realm) = rt.create_realm() else { return Ok(None) };
    let base = crate::page::base_url(cx);
    let (o, origin) = {
        let p = cx.page.borrow();
        let name = cx.doc().element(n).and_then(|e| e.attr("name")).unwrap_or_default().to_string();
        let o = crate::WindowOptions {
            url: "about:blank".into(),
            referrer: p.url.as_str().to_string(),
            languages: p.languages.clone(),
            cookies_allowed: p.cookies_allowed,
            data_blocked: p.data_blocked,
            time_origin: p.time_origin,
            cross_origin_isolated: p.cross_origin_isolated,
            frame_depth: p.frame.depth + 1,
            frame_name: name,
            budget: cx.wk.budget.borrow().clone(),
            canvas_noise: !cx.cv.no_noise.get(),
            pdf_viewer: p.pdf_viewer,
            ..Default::default()
        };
        (o, p.origin())
    };
    let doc = DocSlot::Owned(Box::new(rsm_html::parse_document("", rsm_html::ParserOptions { scripting: true, ..Default::default() })));
    let host = Box::new(BlankHost { up: cx.me.borrow().clone() });
    let terminate = cx.hp().terminate;
    let made = in_realm(rt, realm, |rt| -> Result<Rc<Cx>, String> {
        let c = crate::global::install(rt, host, &o, doc, false, Some(terminate))?;
        crate::canvas::hide_if_unsupported(&c, rt).map_err(|v| rt.to_js_error(v).to_string())?;
        Ok(c)
    });
    let c = match made {
        Ok(c) => c,
        Err(e) => {
            rt.remove_realm(realm);
            cx.console(ConsoleLevel::Warn, &format!("The initial document of a frame could not be created: {e}"));
            return Ok(None);
        }
    };
    {
        let mut p = c.page.borrow_mut();
        p.frame.origin = Some(origin);
        p.frame.base = Some(base);
        p.ready_state = "complete";
        // Lo mismo que la CSP de quien lo crea.
        p.scripts.policies = cx.page.borrow().scripts.policies.clone();
    }
    *c.blank.up.borrow_mut() = Some((cx.me.borrow().clone(), n));
    let ch = Child { cx: c, realm };
    cx.blank.kids.borrow_mut().insert(n, ch.clone());
    Ok(Some(ch))
}

/// Retira la ventana en blanco del marco `n`, si la hay.
pub(crate) fn close(cx: &Cx, rt: &mut Runtime, n: NodeId) {
    let gone = cx.blank.kids.borrow_mut().remove(&n);
    if let Some(c) = gone {
        drop_child(rt, c);
    }
}

fn drop_child(rt: &mut Runtime, c: Child) {
    // Primero sus propios marcos.
    let kids: Vec<Child> = c.cx.blank.kids.borrow_mut().drain().map(|(_, k)| k).collect();
    for k in kids {
        drop_child(rt, k);
    }
    rt.remove_realm(c.realm);
}

/// Retira las ventanas de los marcos de esta ventana que han salido del documento.
pub(crate) fn close_disconnected(cx: &Cx, rt: &mut Runtime) {
    let gone: Vec<NodeId> = {
        let kids = cx.blank.kids.borrow();
        if kids.is_empty() {
            return;
        }
        let d = cx.doc();
        kids.keys().copied().filter(|&n| !d.is_connected(n)).collect()
    };
    for n in gone {
        close(cx, rt, n);
    }
}

/// Retira las ventanas de marcos que ya no muestran su documento inicial.
#[doc(hidden)] // interno de rsm-webapi
pub fn prune(cx: &Cx, rt: &mut Runtime) {
    let keys: Vec<NodeId> = cx.blank.kids.borrow().keys().copied().collect();
    for n in keys {
        if !shows_blank(cx, n) {
            close(cx, rt, n);
        }
    }
    for k in children(cx) {
        prune(&k.cx, rt);
    }
}

/// Ventanas en blanco de esta, sin las de sus marcos.
pub(crate) fn children(cx: &Cx) -> Vec<Child> {
    cx.blank.kids.borrow().values().cloned().collect()
}

/// Todas las ventanas en blanco que cuelgan de esta, a cualquier profundidad.
#[doc(hidden)] // interno de rsm-webapi
pub fn descendants(cx: &Cx) -> Vec<Child> {
    let mut out = children(cx);
    let mut i = 0;
    while i < out.len() {
        let more = children(&out[i].cx);
        out.extend(more);
        i += 1;
    }
    out
}

/// Ventana del mismo runtime a la que pertenece `this` si es de otro realm (un documento en
/// blanco o quien lo contiene). Un metodo de la plataforma acepta como `this` cualquier objeto de
/// su interfaz aunque venga de otro realm, asi que se atiende con la ventana duena del objeto; la
/// comprobacion de interfaz la sigue haciendo el propio metodo. Solo realms de este runtime.
#[doc(hidden)] // interno de rsm-webapi
pub fn owner_of(cx: &Cx, rt: &Runtime, this: Value) -> Option<(Rc<Cx>, RealmId)> {
    owner_from(cx, rt, this, false)
}

/// Como [`owner_of`]; con `closed`, tambien desde una ventana cerrada (el `this` de sus metodos).
fn owner_from(cx: &Cx, rt: &Runtime, this: Value, closed: bool) -> Option<(Rc<Cx>, RealmId)> {
    let mine = cx.realm.get()?;
    let r = rt.realm_of(this)?;
    // Una ventana cerrada ya no alcanza a las demas, ni las demas a ella; salvo sus metodos sobre
    // objetos de una abierta: un nodo creado en un marco y movido a la pagina conserva el
    // prototipo del marco aunque este se quite (como en los demas navegadores).
    if r == mine || !(closed || rt.realm_is_alive(mine)) || !rt.realm_is_alive(r) {
        return None;
    }
    let mut root = cx.self_rc();
    while let Some((p, _)) = up(&root) {
        root = p;
    }
    if root.realm.get() == Some(r) {
        return Some((root, r));
    }
    descendants(&root).into_iter().find(|c| c.realm == r).map(|c| (c.cx, r))
}

/// Ejecuta `f` con la ventana duena de `this` (ver [`owner_of`]) y su realm activo.
pub(crate) fn as_owner(cx: &Rc<Cx>, rt: &mut Runtime, this: Value, f: impl FnOnce(&Cx, &mut Runtime) -> HostResult) -> HostResult {
    match owner_from(cx, rt, this, true) {
        Some((other, realm)) => in_realm(rt, realm, |rt| f(&other, rt)),
        None => f(cx, rt),
    }
}

/// La ventana de este agente cuyo global es `v` (esta o un documento en blanco), si lo es.
pub(crate) fn window_of(cx: &Rc<Cx>, rt: &Runtime, v: Value) -> Option<Rc<Cx>> {
    let realm = rt.realm_of(v)?;
    if rt.realm_global(realm) != Some(v) {
        return None;
    }
    if Some(realm) == cx.realm.get() {
        return Some(cx.clone());
    }
    owner_from(cx, rt, v, false).map(|x| x.0)
}

/// Quien contiene a esta ventana, si es un documento en blanco.
fn up(cx: &Cx) -> Option<(Rc<Cx>, NodeId)> {
    let u = cx.blank.up.borrow();
    let (w, n) = u.as_ref()?;
    Some((w.upgrade()?, *n))
}

/// `window.parent` de un documento en blanco.
pub(crate) fn parent(cx: &Cx, rt: &mut Runtime) -> Option<Value> {
    let (p, _) = up(cx)?;
    rt.realm_global(p.realm.get()?)
}

/// `window.top` de un documento en blanco: el de quien lo contiene.
pub(crate) fn top(cx: &Cx, rt: &mut Runtime) -> Option<Res<Value>> {
    let (p, _) = up(cx)?;
    let realm = p.realm.get()?;
    Some(in_realm(rt, realm, |rt| crate::frames::top(&p, rt)))
}

/// `window.frameElement`: el `<iframe>` de quien lo contiene (siempre del mismo origen aqui).
pub(crate) fn frame_element(cx: &Cx, rt: &mut Runtime) -> Res<Value> {
    let Some((p, n)) = up(cx) else { return Ok(Value::NULL) };
    let Some(realm) = p.realm.get() else { return Ok(Value::NULL) };
    in_realm(rt, realm, |rt| p.wrap(rt, n))
}

/// `iframe.contentDocument`.
pub(crate) fn content_document(cx: &Cx, rt: &mut Runtime, n: NodeId) -> Res<Value> {
    let Some(c) = child(cx, rt, n)? else { return Ok(Value::NULL) };
    let root = c.cx.doc().root();
    in_realm(rt, c.realm, |rt| c.cx.wrap(rt, root))
}

/// Integrador de un documento en blanco: lo poco que necesita se lo pide a quien lo contiene,
/// que es del mismo origen. No tiene vista: nada de geometria ni avisos de mutacion.
struct BlankHost {
    up: Weak<Cx>,
}

impl BlankHost {
    fn with<R>(&self, d: R, f: impl FnOnce(&mut dyn Host) -> R) -> R {
        let Some(p) = self.up.upgrade() else { return d };
        let Ok(mut h) = p.host.try_borrow_mut() else { return d };
        f(&mut **h)
    }
}

impl Host for BlankHost {
    fn now(&mut self) -> f64 {
        self.with(0.0, |h| h.now())
    }
    fn random_bytes(&mut self, out: &mut [u8]) {
        let Some(p) = self.up.upgrade() else { return };
        if let Ok(mut h) = p.host.try_borrow_mut() {
            h.random_bytes(out);
        }
    }
    fn console(&mut self, level: ConsoleLevel, message: &str, source: &str, line: u32) {
        self.with((), |h| h.console(level, message, source, line));
    }
    fn storage_get(&mut self, kind: StorageKind, key: &str) -> Result<Option<String>, StorageError> {
        self.with(Err(StorageError::Denied), |h| h.storage_get(kind, key))
    }
    fn storage_set(&mut self, kind: StorageKind, key: &str, value: &str) -> Result<(), StorageError> {
        self.with(Err(StorageError::Denied), |h| h.storage_set(kind, key, value))
    }
    fn storage_remove(&mut self, kind: StorageKind, key: &str) -> Result<(), StorageError> {
        self.with(Err(StorageError::Denied), |h| h.storage_remove(kind, key))
    }
    fn storage_clear(&mut self, kind: StorageKind) -> Result<(), StorageError> {
        self.with(Err(StorageError::Denied), |h| h.storage_clear(kind))
    }
    fn storage_keys(&mut self, kind: StorageKind) -> Result<Vec<String>, StorageError> {
        self.with(Err(StorageError::Denied), |h| h.storage_keys(kind))
    }
    fn passkeys(&mut self) -> bool {
        self.with(false, |h| h.passkeys())
    }
    fn cookie_get(&mut self) -> String {
        self.with(String::new(), |h| h.cookie_get())
    }
    fn cookie_set(&mut self, cookie: &str) {
        self.with((), |h| h.cookie_set(cookie));
    }
}
