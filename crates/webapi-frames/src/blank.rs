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
//! Sus imagenes y hojas se piden con su CSP (ver `loads.rs`).
//!
//! No soportado: este documento no se pinta (el que se ve es el `about:blank` que carga el
//! integrador, siempre vacio), no tiene layout (la geometria da ceros), no descarga fuentes ni medios ni crea
//! workers, y `requestAnimationFrame` no avanza. Los nodos que pasan de una ventana a otra:
//! ver `transplant.rs`.

use rsm_dom::{Document, NodeId};
use rsm_js::{RealmId, Runtime, Value};
use rsm_webapi_core::blank::{Child, adopt, children, close, forward, in_realm, is_blank_frame, is_retired, kid, kid_nodes, up};
use rsm_webapi_core::cx::{Cx, DocSlot, Res};
use rsm_webapi_core::global::Install;
use rsm_webapi_host::host::{
    ConsoleLevel, Destination, FetchRequest, HistoryCommand, Host, ImageState, NavigationRequest, RequestId, StorageError, StorageKind, WindowRef,
};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// Documentos en blanco vivos por ventana.
const MAX_BLANK: usize = 32;
/// Profundidad maxima del arbol de marcos (la misma que aplica el navegador).
const MAX_DEPTH: u8 = 12;

/// El elemento es un marco conectado que muestra su documento inicial, del mismo origen.
fn shows_blank(cx: &Cx, n: NodeId) -> bool {
    let d = cx.doc();
    let Some(e) = d.element(n).filter(|e| rsm_webapi_core::frames::hosts_frame(e)) else { return false };
    if !d.is_connected(n) || e.attr("srcdoc").is_some() {
        return false;
    }
    // Aislado sin `allow-same-origin`: su origen es opaco y se ve como de otro origen. Si es
    // el documento el que lo esta (su CSP, o heredado, tambien uno `data:`), su marco tiene
    // otro origen opaco. Uno `data:` sin aislar si comparte el suyo.
    if cx.page.borrow().sandboxed_origin {
        return false;
    }
    if e.attr("sandbox").is_some_and(|s| !s.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case("allow-same-origin"))) {
        return false;
    }
    let src = e.attr("src").map(str::trim);
    let blank =
        e.attr("srcdoc").is_none() && src.is_none_or(|s| s.is_empty() || s.eq_ignore_ascii_case("about:blank") || crate::javascript::url_of(s).is_some());
    blank || pending(cx, &d, n)
}

/// El marco aun carga su primer documento y este sera del mismo origen (`srcdoc`, o un `src`
/// de ese origen): hasta entonces muestra el inicial, como en los navegadores. Si el `src` es de
/// otro origen no, para que lo que la pagina guarde de `contentWindow` siga sirviendo (no hay
/// `WindowProxy`).
fn pending(cx: &Cx, d: &rsm_dom::Document, n: NodeId) -> bool {
    let Some(e) = d.element(n) else { return false };
    if cx.dead.get() || is_blank_frame(cx) || cx.page.borrow().frame.loaded.contains(&n) {
        return false;
    }
    if crate::frames::member_loaded(cx, n) {
        return false;
    }
    if e.attr("srcdoc").is_some() {
        return true;
    }
    let Some(src) = e.attr("src").map(str::trim).filter(|s| !s.is_empty()) else { return false };
    let page = cx.page.borrow();
    let base = page.frame.base.as_ref().unwrap_or(&page.url);
    base.join(src).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.origin().same_origin(&page.origin()))
}

/// El documento de `n` con el que se esta, `c`, aun espera al que carga: lo que le manden va
/// por el navegador al marco.
fn mark_forward(cx: &Cx, n: NodeId, c: &Child) {
    let waiting = pending(cx, &cx.doc(), n);
    c.cx.page.borrow_mut().frame.forward = waiting.then(|| rsm_webapi_core::frames::frame_key(n));
}

/// Ventana en blanco del marco `n`, creada si hace falta. `None` si el marco no muestra su
/// documento inicial o no se puede crear (limites).
#[doc(hidden)] // para rsm-webapi
pub fn child(cx: &Cx, rt: &mut Runtime, n: NodeId) -> Res<Option<Child>> {
    if !shows_blank(cx, n) {
        close(cx, rt, n);
        return Ok(None);
    }
    if let Some(c) = kid(cx, n) {
        mark_forward(cx, n, &c);
        return Ok(Some(c));
    }
    if kid_nodes(cx).len() >= MAX_BLANK || cx.page.borrow().frame.depth >= MAX_DEPTH || cx.realm.get().is_none() {
        return Ok(None);
    }
    let Some(realm) = rt.create_realm() else { return Ok(None) };
    let base = rsm_webapi_core::page::base_url(cx);
    let (o, origin) = {
        let p = cx.page.borrow();
        let name = cx.doc().element(n).and_then(|e| e.attr("name")).unwrap_or_default().to_string();
        let o = rsm_webapi_core::global::WindowOptions {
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
    let me: Rc<RefCell<Weak<Cx>>> = Rc::default();
    let host = Box::new(BlankHost { up: cx.me.borrow().clone(), me: me.clone(), realm });
    let terminate = cx.hp().terminate;
    // Su `import()` lo atiende el documento de verdad que la contiene.
    let mut owner = cx.self_rc();
    while let Some((p, _)) = up(&owner) {
        owner = p;
    }
    let made = in_realm(rt, realm, |rt| -> Result<Rc<Cx>, String> {
        let c = rsm_webapi_core::global::install(rt, host, &o, doc, false, Install::Blank(terminate))?;
        rsm_webapi_core::modules::install(&owner, rt);
        rsm_webapi_core::canvas::hide_if_unsupported(&c, rt).map_err(|v| rt.to_js_error(v).to_string())?;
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
        // Aislado sin `allow-scripts`: en el no corre nada, tampoco lo que le escriban o inserten
        // desde fuera. Queda asi aunque despues cambie el atributo.
        if cx.doc().element(n).and_then(|e| e.attr("sandbox")).is_some_and(|s| !s.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case("allow-scripts"))) {
            p.scripts.policies.extend(rsm_webapi_core::CspPolicy::parse_list("script-src 'none'"));
        }
    }
    *me.borrow_mut() = c.me.borrow().clone();
    let ch = Child { cx: c, realm };
    adopt(cx, n, ch.clone());
    mark_forward(cx, n, &ch);
    Ok(Some(ch))
}

/// Retira las ventanas de marcos que ya no muestran su documento inicial.
#[doc(hidden)] // para rsm-webapi
pub fn prune(cx: &Cx, rt: &mut Runtime) {
    for n in kid_nodes(cx) {
        if !shows_blank(cx, n) {
            close(cx, rt, n);
        }
    }
    for k in children(cx) {
        prune(&k.cx, rt);
    }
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

/// `iframe.contentDocument`.
#[doc(hidden)] // para rsm-webapi
pub fn content_document(cx: &Cx, rt: &mut Runtime, n: NodeId) -> Res<Value> {
    // El documento del agente que ya cargo en el marco.
    let key = rsm_webapi_core::frames::frame_key(n);
    if cx.doc().is_connected(n)
        && let Some(page) = crate::frames::member_page(cx, &rsm_webapi_host::host::WindowRef::Child(key))
        && let Some(m) = rsm_webapi_core::agent::member(cx, page)
    {
        let root = m.cx.doc().root();
        return in_realm(rt, m.realm, |rt| m.cx.wrap(rt, root));
    }
    let Some(c) = child(cx, rt, n)? else { return Ok(Value::NULL) };
    let root = c.cx.doc().root();
    in_realm(rt, c.realm, |rt| c.cx.wrap(rt, root))
}

/// Integrador de un documento en blanco: lo poco que necesita se lo pide a quien lo contiene,
/// que es del mismo origen. No tiene vista: nada de geometria ni avisos de mutacion.
struct BlankHost {
    up: Weak<Cx>,
    /// La ventana en blanco a la que sirve, y su realm.
    me: Rc<RefCell<Weak<Cx>>>,
    realm: RealmId,
}

impl BlankHost {
    fn want(&mut self, node: NodeId, forced: bool) {
        let Some(cx) = self.me.borrow().upgrade().filter(|cx| !is_retired(cx)) else { return };
        rsm_webapi_core::blank::want_resource(&cx, node, forced);
        self.with((), |h| h.blank_changed());
    }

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
    /// Navegar el documento inicial de un marco que aun carga es navegar el marco.
    fn navigate(&mut self, request: NavigationRequest) {
        let key = self.me.borrow().upgrade().and_then(|cx| cx.page.borrow().frame.forward);
        if let Some(key) = key.filter(|_| request.method == "GET") {
            self.with((), |h| h.navigate_window(WindowRef::Child(key), &request.url, request.replace, request.user_gesture));
        }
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
    /// Imagenes y hojas: se apuntan en su documento y las pide quien tiene red.
    fn resource_element_changed(&mut self, doc: &Document, node: NodeId) {
        if doc.element(node).is_some_and(|e| e.is_html("img") || e.is_html("link")) {
            self.want(node, false);
        }
    }
    fn image_changed(&mut self, _doc: &Document, node: NodeId, forced: bool) {
        self.want(node, forced);
    }
    fn image_state(&mut self, _doc: &Document, node: NodeId) -> ImageState {
        self.me.borrow().upgrade().and_then(|cx| rsm_webapi_core::blank::resource(&cx, node)).unwrap_or_default()
    }
    fn blank_changed(&mut self) {
        self.with((), |h| h.blank_changed());
    }
    /// `stop()` en el documento inicial de un marco que aun carga: deja de cargarse.
    fn history_command(&mut self, command: HistoryCommand) {
        let key = self.me.borrow().upgrade().and_then(|cx| cx.page.borrow().frame.forward);
        if let Some(frame) = key.filter(|_| command == HistoryCommand::Stop) {
            self.with((), |h| h.history_command(HistoryCommand::StopFrame { frame }));
        }
    }
    /// Solo scripts (los que escribe `document.write` o inserta la pagina): los pide quien lo
    /// contiene, y la respuesta le llega a el. Una ventana ya retirada no pide nada.
    fn fetch(&mut self, request: FetchRequest) -> Option<RequestId> {
        let cx = self.me.borrow().upgrade()?;
        if request.destination != Destination::Script || is_retired(&cx) {
            return None;
        }
        let parent = self.up.upgrade()?;
        let id = parent.host.try_borrow_mut().ok()?.fetch(request)?;
        forward(&parent, id, Child { cx, realm: self.realm });
        Some(id)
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
