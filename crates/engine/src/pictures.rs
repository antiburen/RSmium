//! Imagenes de los elementos: cual toca, cuando se pide y que se avisa.
//!
//! Sigue "update the image data" de HTML, tambien para los `<img>` que no estan en el
//! documento. Cada cambio de los atributos que eligen la imagen la vuelve a cargar y anula el
//! aviso que estuviera pendiente; insertar un elemento cuya imagen ya es la que toca no repite
//! nada. Mientras la nueva llega se sigue mostrando la anterior. `load` o `error` se encolan
//! cuando la imagen se resuelve, aunque ya estuviera en memoria.
//!
//! Una imagen que no usa ningun elemento ni ningun estilo se descarta: los `<img>` sueltos que
//! los scripts abandonan se van con la recoleccion de basura.

use crate::host::{Host, Priority};
use crate::images::Status;
use crate::limits::*;
use crate::page::Doc;
use crate::util::trim;
use crate::view::{NodeImage, View, allowed, pick_source};
use rsm_dom::{Document, Namespace, NodeId};
use rsm_url::Url;
use rsm_webapi as w;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Bytes de imagenes sueltas a partir de los que se adelanta la recoleccion de basura.
const LOOSE_BYTES: usize = 12 << 20;
/// Separacion minima entre dos recolecciones adelantadas.
const LOOSE_PERIOD: Duration = Duration::from_secs(3);

/// Que paso al elegir la imagen de un elemento.
enum Update {
    /// Ya era esa.
    Same,
    /// No declara ninguna.
    None,
    /// La que declara no es valida.
    Invalid,
    /// Es diferida y esta lejos.
    Deferred,
    Set(Rc<str>),
}

impl View {
    /// Imagen que toca a un elemento: (clave, densidad). `Err(true)` si declara una no valida.
    fn choose(&mut self, doc: &Document, n: NodeId, base: &Url) -> Result<(Rc<str>, f32), bool> {
        let Some(e) = doc.element(n) else { return Err(false) };
        let picked = if e.namespace == Namespace::Svg {
            svg_href(e).map(|s| (s.to_string(), 1.0))
        } else if e.is_html("img") {
            pick_source(doc, n, &mut self.styles)
        } else if e.is_html("object") || e.is_html("embed") {
            object_image(e).map(|s| (s.to_string(), 1.0))
        } else {
            let a = if e.is_html("video") { "poster" } else { "src" };
            e.attr(a).map(|s| (s.to_string(), 1.0))
        };
        let (s, density) = picked.ok_or(false)?;
        let s = trim(&s);
        if s.is_empty() {
            return Err(true);
        }
        let mut u = base.join(s).map_err(|_| true)?;
        u.set_fragment(None);
        if !allowed(&u) && u.scheme() != "blob" {
            return Err(true);
        }
        Ok((Rc::from(u.as_str()), density))
    }

    fn update_picture(&mut self, doc: &Document, n: NodeId, base: &Url, near: bool, forced: bool) -> Update {
        self.shared.dirty_images.borrow_mut().remove(&n);
        let (key, density) = match self.choose(doc, n, base) {
            Ok(v) => v,
            Err(declared) => {
                let old = self.shared.nodes.borrow_mut().remove(&n);
                if let Some(old) = old {
                    self.leave_images(old, None);
                    self.content_resized(doc, n);
                }
                return if declared { Update::Invalid } else { Update::None };
            }
        };
        let old = self.shared.nodes.borrow().get(&n).cloned();
        if !forced && old.as_ref().is_some_and(|o| o.next.as_ref().map_or((&o.key, o.density), |x| (&x.0, x.1)) == (&key, density)) {
            return Update::Same;
        }
        // `loading` es solo de HTML.
        let html = doc.element(n).is_some_and(|e| e.namespace == Namespace::Html);
        let lazy = html && doc.attr(n, "loading").is_some_and(|l| trim(l).eq_ignore_ascii_case("lazy"));
        if lazy && !near && !self.shared.images.borrow().contains(&key) {
            return Update::Deferred;
        }
        let cors = doc.attr(n, "crossorigin").map(str::to_string);
        // Volver a pedir algo que fallo merece otro intento.
        if self.shared.images.borrow_mut().add(&key, forced) {
            let policy = doc.attr(n, "referrerpolicy").map(str::to_string);
            let priority = Priority::hint(doc.attr(n, "fetchpriority")).unwrap_or_default();
            self.want_images.push((key.clone(), cors, policy, priority));
        }
        let status = |k: &str| self.shared.images.borrow().info(k).map(|i| i.0);
        let keep = old.filter(|o| o.key != key && status(&o.key) == Some(Status::Ready) && status(&key) == Some(Status::Loading));
        let new = match keep {
            Some(o) => NodeImage { next: Some((key.clone(), density)), ..o },
            None => NodeImage { key: key.clone(), density, next: None },
        };
        let shown = new.next.is_none();
        let old = self.shared.nodes.borrow_mut().insert(n, new);
        if let Some(old) = old {
            self.leave_images(old, Some(&key));
        }
        if shown {
            self.content_resized(doc, n);
        }
        Update::Set(key)
    }

    /// Un elemento deja las imagenes que tenia por `now`: como en Chrome, `load` deja de
    /// esperarlas (quitar el elemento, en cambio, no las suelta).
    fn leave_images(&mut self, old: NodeImage, now: Option<&str>) {
        for key in std::iter::once(old.key).chain(old.next.map(|x| x.0)) {
            if now != Some(&*key) && self.left_images.len() < MAX_IMAGES {
                self.left_images.insert(key);
            }
        }
    }

    /// El `load` de la ventana espera a esta imagen: nadie la dejo, o alguien la sigue usando.
    pub(crate) fn image_awaited(&self, key: &str) -> bool {
        !self.left_images.contains(key) || self.shared.nodes.borrow().values().any(|i| &*i.key == key || i.next.as_ref().is_some_and(|x| &*x.0 == key))
    }

    /// Estado de la imagen de un `<img>` tal como lo ven los scripts, aunque el cambio que
    /// acaban de hacer aun no se haya atendido.
    pub fn picture_state(&mut self, doc: &Document, n: NodeId) -> w::ImageState {
        let natural = |v: &View, key: &str, density: f32| {
            let images = v.shared.images.borrow();
            let (_, size) = images.info(key).filter(|i| i.0 == Status::Ready)?;
            let (w, h) = size?.concrete();
            Some(((w / density).round() as u32, (h / density).round() as u32))
        };
        if self.shared.dirty_images.borrow().contains(&n) {
            let base = self.shared.base();
            return match self.choose(doc, n, &base) {
                Ok((key, density)) => {
                    let natural = natural(self, &key, density);
                    w::ImageState { natural, current_src: key.to_string(), complete: natural.is_some() }
                }
                Err(_) => w::ImageState::default(),
            };
        }
        let Some(i) = self.shared.nodes.borrow().get(&n).cloned() else {
            // Sin imagen: o no es valida, y entonces ya termino, o es diferida.
            let lazy = doc.attr(n, "loading").is_some_and(|l| trim(l).eq_ignore_ascii_case("lazy"));
            return w::ImageState { complete: !lazy, ..w::ImageState::default() };
        };
        let loading = self.shared.images.borrow().info(&i.key).is_some_and(|x| x.0 == Status::Loading);
        w::ImageState { natural: natural(self, &i.key, i.density), current_src: i.key.to_string(), complete: !loading && i.next.is_none() }
    }

    /// Descarta las imagenes que ya no usa nadie y las de los elementos que ya no existen.
    pub fn drop_unused_pictures(&mut self, doc: &Document) {
        let mut nodes = self.shared.nodes.borrow_mut();
        nodes.retain(|n, _| doc.get(*n).is_some());
        self.shared.dirty_images.borrow_mut().retain(|n| doc.get(*n).is_some());
        let used = nodes.values().flat_map(|i| std::iter::once(&i.key).chain(i.next.as_ref().map(|x| &x.0))).cloned().collect();
        self.shared.images.borrow_mut().keep(&used);
    }

    /// Bytes de las imagenes que solo usan elementos que no estan en el documento.
    fn loose_bytes(&self, doc: &Document) -> usize {
        let nodes = self.shared.nodes.borrow();
        let images = self.shared.images.borrow();
        nodes.iter().filter(|(n, _)| !doc.is_connected(**n)).map(|(_, i)| images.bytes_of(&i.key)).sum()
    }
}

/// `href` de un elemento SVG, o `xlink:href` si no lo hay.
pub(crate) fn svg_href(e: &rsm_dom::Element) -> Option<&str> {
    let href = || e.attributes.iter().filter(|a| a.name == *"href");
    href().find(|a| a.prefix.is_none()).or_else(|| href().find(|a| a.prefix.as_ref().is_some_and(|p| *p == *"xlink"))).map(|a| &*a.value)
}

/// URL de un `<object>` o `<embed>` que se muestra como imagen. Sin complementos ni documentos anidados, es
/// lo unico que puede mostrar: el resto usa su contenido alternativo, como cuando falla la
/// imagen. Su `type` (o el de una URL `data:`) debe ser de imagen; sin tipo, vale la extension.
pub(crate) fn object_image(e: &rsm_dom::Element) -> Option<&str> {
    let data = e.attr(if e.is_html("embed") { "src" } else { "data" })?;
    let image = |t: &str| trim(t).to_ascii_lowercase().starts_with("image/");
    if let Some(t) = e.attr("type").filter(|t| !trim(t).is_empty()) {
        return image(t).then_some(data);
    }
    let d = trim(data);
    if d.len() >= 5 && d[..5].eq_ignore_ascii_case("data:") {
        return image(d[5..].split([';', ',']).next().unwrap_or("")).then_some(data);
    }
    let path = d.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    let ext = path.rsplit_once('.').map_or("", |(_, x)| x);
    matches!(ext, "png" | "apng" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "bmp" | "ico" | "svg").then_some(data)
}

impl View {
    /// La imagen que toca ahora a `n` ya no es la que tiene.
    fn picks_another(&mut self, doc: &Document, n: NodeId, base: &Url) -> bool {
        // Con atributos recien cambiados ya esta en la cola.
        if self.shared.dirty_images.borrow().contains(&n) {
            return false;
        }
        let picked = self.choose(doc, n, base);
        match (picked, self.shared.nodes.borrow().get(&n)) {
            (Ok((key, density)), Some(o)) => o.next.as_ref().map_or((&o.key, o.density), |x| (&x.0, x.1)) != (&key, density),
            (Ok(_), None) => true,
            (Err(_), old) => old.is_some(),
        }
    }
}

impl Doc {
    /// Cambio el entorno: el `media` de los `<source>` puede elegir ya otra imagen.
    pub(crate) fn repick_pictures(&mut self, host: &mut dyn Host) {
        let doc = self.dom.doc();
        let images: Vec<NodeId> = std::iter::once(doc.root())
            .chain(doc.shadow_roots())
            .flat_map(|r| doc.descendants(r))
            .filter(|n| doc.element(*n).is_some_and(|e| e.is_html("img")) && rsm_css::picks_by_media(doc, *n))
            .collect();
        for n in images {
            if self.view.picks_another(self.dom.doc(), n, &self.base) {
                self.picture(host, n, false);
            }
        }
    }

    /// Revisa la imagen de un elemento. `forced`: un script cambio los atributos que la eligen.
    pub(crate) fn picture(&mut self, host: &mut dyn Host, n: NodeId, forced: bool) {
        let doc = self.dom.doc();
        let near = self.painted && self.view.near_viewport(n);
        let update = self.view.update_picture(doc, n, &self.base, near, forced);
        if matches!(update, Update::Same) {
            return;
        }
        // Lo que se fuera a avisar era de la imagen anterior.
        self.loads.retain(|l| l.0 != n);
        self.lazy.retain(|l| *l != n);
        let idle = match update {
            Update::Same => return,
            Update::Deferred => {
                if doc.is_connected(n) && self.lazy.len() < MAX_IMAGES {
                    self.lazy.push(n);
                }
                true
            }
            Update::None => true,
            Update::Invalid => {
                self.picture_done(n, false);
                false
            }
            Update::Set(key) => {
                let status = self.view.shared.images.borrow().info(&key).map(|i| i.0);
                if status != Some(Status::Loading) {
                    self.picture_done(n, status == Some(Status::Ready));
                }
                false
            }
        };
        if idle {
            self.js(move |w| w.image_idle(n));
        }
        self.start_wanted(host);
    }

    fn picture_done(&mut self, n: NodeId, ok: bool) {
        if self.dom.scripted() && self.loads.len() < MAX_IMAGES {
            self.loads.push((n, ok));
        }
    }

    /// Una imagen cambio de estado o de tamano: sus elementos se recolocan y, si ya se resolvio,
    /// se les avisa.
    pub(crate) fn image_changed(&mut self, key: &str) {
        let status = self.view.shared.images.borrow().info(key).map(|i| i.0);
        let over = status != Some(Status::Loading);
        let mut moved = Vec::new();
        let mut done = Vec::new();
        for (n, i) in self.view.shared.nodes.borrow_mut().iter_mut() {
            if let Some((_, density)) = i.next.as_ref().filter(|x| &*x.0 == key && over) {
                *i = NodeImage { key: key.into(), density: *density, next: None };
                done.push(*n);
                moved.push(*n);
            } else if &*i.key == key {
                moved.push(*n);
                if over && i.next.is_none() {
                    done.push(*n);
                }
            }
        }
        let doc = self.dom.doc();
        done.sort_unstable();
        for n in moved {
            self.view.content_resized(doc, n);
        }
        for n in done {
            self.picture_done(n, status == Some(Status::Ready));
        }
        // Tambien puede ser un fondo, una vineta o contenido generado.
        self.view.layout_images_changed();
    }

    /// Libera las imagenes que ya no se usan: tras una recoleccion de basura, tras quitar nodos
    /// (`removed`) o provocandola si las sueltas pesan mucho.
    pub(crate) fn sweep_pictures(&mut self, now: Instant, removed: bool) {
        let count = self.dom.script().map_or(0, |s| s.window.gc_count());
        let mut due = removed || count != self.swept.0;
        if !due && now >= self.swept.1 + LOOSE_PERIOD && self.view.loose_bytes(self.dom.doc()) > LOOSE_BYTES {
            self.js(|w| w.collect_garbage());
            due = true;
        }
        if !due {
            return;
        }
        self.swept = (self.dom.script().map_or(0, |s| s.window.gc_count()), now);
        let doc = self.dom.doc();
        self.view.drop_unused_pictures(doc);
    }
}
