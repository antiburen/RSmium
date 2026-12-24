//! Lo escrito en los formularios de los marcos del mismo sitio que la pestana, para devolverlo al
//! volver a su entrada o al restaurar la sesion. Que marco es cada uno lo dice el navegador: el
//! camino hasta el (que numero de orden tuvo cada uno al crearse entre los de su documento) y la
//! URL del documento que fijo en el. Del renderer solo son los controles de un documento suyo.
//!
//! No entran los marcos de otro sitio ni los de origen opaco, `about:blank`, `srcdoc`, `data:` y
//! `blob:`, los de un documento con `no-store` ni lo que hay dentro de ellos.
//!
//! Un marco que cambio su direccion con `pushState` no lo recupera: al volver carga la de partida,
//! que ya no es la guardada, y los marcos no tienen entradas de historial propias con que pedir la
//! otra.

use crate::host::{PageEvent, Processes};
use rsm_protocol::{FormState, PageId, ToRenderer};
use rsm_url::{Site, Url};
use std::sync::Arc;

/// Niveles de un camino.
pub const MAX_DEPTH: usize = 8;
/// Marcos de una entrada con algo escrito.
pub const MAX_FRAMES: usize = 16;
/// Suma de lo escrito en los marcos de una entrada.
pub const MAX_BYTES: usize = 256 << 10;

/// Lo escrito en el documento de un marco.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameForm {
    /// El numero de orden del marco en cada nivel, desde el documento de la pestana.
    pub path: Vec<u32>,
    /// `url`: la del documento del marco, sin fragmento, segun el navegador.
    pub form: FormState,
}

/// Anota en `list` lo de un marco en vez de lo que hubiera suyo; con `fresh` (estrena documento o
/// desaparece) tambien se suelta lo de los que tenia dentro. Lo que no cabe en los topes no se
/// anota. Devuelve si `list` cambia.
pub fn keep(list: &mut Arc<Vec<FrameForm>>, new: FrameForm, fresh: bool) -> bool {
    let gone = |f: &FrameForm| f.path == new.path || fresh && f.path.starts_with(&new.path);
    let others = || list.iter().filter(|f| !gone(f));
    let fits = !new.form.controls.is_empty()
        && !new.path.is_empty()
        && new.path.len() <= MAX_DEPTH
        && new.form.is_valid()
        && others().count() < MAX_FRAMES
        && others().map(|f| f.form.size()).sum::<usize>() + new.form.size() <= MAX_BYTES;
    let mut old = list.iter().filter(|f| gone(f));
    let same = match (old.next(), old.next()) {
        (None, _) => !fits,
        (Some(one), None) => fits && *one == new,
        _ => false,
    };
    if !same {
        let l = Arc::make_mut(list);
        l.retain(|f| !gone(f));
        if fits {
            l.push(new);
        }
    }
    !same
}

/// Lo que el navegador lleva de esto en cada pagina.
#[derive(Default)]
pub(crate) struct State {
    /// Marcos creados en su documento: el numero de orden del siguiente.
    made: u32,
    /// Su documento llego con `no-store`.
    pub(crate) no_store: bool,
    /// En la de una pestana: lo que falta por devolver a los marcos de su documento.
    pending: Vec<FrameForm>,
    /// Lo mismo para su proximo documento.
    next: Vec<FrameForm>,
}

impl State {
    pub(crate) fn next_ordinal(&mut self) -> u32 {
        let n = self.made;
        self.made = n.saturating_add(1);
        n
    }

    /// El documento cambia: lo que nadie reclamo del anterior se tira.
    pub(crate) fn new_document(&mut self) {
        self.made = 0;
        self.no_store = false;
        self.pending = std::mem::take(&mut self.next);
    }
}

pub(crate) fn no_store(headers: &rsm_net::Headers) -> bool {
    headers.get_all("cache-control").any(|v| v.split(',').any(|d| d.trim().eq_ignore_ascii_case("no-store")))
}

/// La URL sin fragmento.
fn without_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

impl Processes {
    /// Lo escrito en los marcos que puede recibir el proximo documento de la pestana `page`, que
    /// vuelve a la entrada en que se guardo.
    pub fn set_frame_forms(&mut self, page: PageId, forms: &[FrameForm]) {
        if let Some(p) = self.pages.get_mut(&page) {
            p.tree.forms.next = forms.iter().take(MAX_FRAMES).cloned().collect();
        }
    }

    /// Se borraron datos del perfil: lo que faltaba por devolver a sus marcos de una direccion que
    /// cumple `goes` ya no se entrega, tampoco a uno que la pagina cree despues.
    pub fn drop_frame_forms(&mut self, incognito: bool, goes: impl Fn(&Url) -> bool) {
        for p in self.pages.values_mut().filter(|p| p.net.incognito == incognito) {
            let kept = |f: &FrameForm| !Url::parse(&f.form.url).is_ok_and(|u| goes(&u));
            p.tree.forms.pending.retain(kept);
            p.tree.forms.next.retain(kept);
        }
    }

    /// El camino hasta el marco que muestra `page`, y la pagina de su pestana.
    fn frame_path(&self, page: PageId) -> Option<(PageId, Vec<u32>)> {
        let (mut at, mut path) = (page, Vec::new());
        while let Some((parent, ordinal)) = self.frame_place(at) {
            if path.len() == MAX_DEPTH {
                return None;
            }
            path.push(ordinal);
            at = parent;
        }
        path.reverse();
        (!path.is_empty()).then_some((at, path))
    }

    /// La URL del documento de `page`, si el, los que lo contienen y la pestana son del mismo sitio
    /// y ninguno de los marcos llego con `no-store`.
    fn same_site_document(&self, page: PageId) -> Option<&Url> {
        let top = self.top_of(page);
        let known = |p: PageId| {
            let c = self.pages.get(&p)?.ctx.as_ref()?;
            (matches!(c.url.scheme(), "http" | "https") && !c.origin.is_opaque()).then_some(c)
        };
        let site = Site::from_origin(&known(top)?.origin);
        let mut at = page;
        while let Some((parent, _)) = self.frame_place(at) {
            if self.pages.get(&at)?.tree.forms.no_store || Site::from_origin(&known(at)?.origin) != site {
                return None;
            }
            at = parent;
        }
        known(page).map(|c| &c.url)
    }

    fn frame_event(&self, top: PageId, path: Vec<u32>, form: FormState, fresh: bool) -> Option<PageEvent> {
        let doc = self.pages.get(&top)?.doc;
        Some(PageEvent::FrameForm { page: top, doc, frame: Box::new(FrameForm { path, form }), fresh })
    }

    /// Lo que dice un renderer de los controles del documento de su marco `page`: la URL la pone
    /// el navegador.
    pub(crate) fn frame_form(&mut self, page: PageId, state: FormState, out: &mut Vec<PageEvent>) {
        let Some((top, path)) = self.frame_path(page) else { return };
        let Some(url) = self.same_site_document(page).map(|u| without_fragment(u.as_str()).to_string()) else { return };
        out.extend(self.frame_event(top, path, FormState { url, controls: state.controls }, false));
    }

    /// El documento del marco `page` acaba de fijarse: si la entrada a la que vuelve la pestana
    /// tenia algo de el, va en su `context`, una sola vez. Lo guardado de otra URL se tira.
    pub(crate) fn frame_document(&mut self, page: PageId, context: &mut ToRenderer) {
        let Some((top, path)) = self.frame_path(page) else { return };
        // El `about:blank` de paso no es todavia el documento que se espera.
        let Some(full) = self.pages.get(&page).and_then(|p| p.ctx.as_ref()).filter(|c| c.url.scheme() != "about").map(|c| c.url.to_string()) else {
            return;
        };
        let url = self.same_site_document(page).map(|u| without_fragment(u.as_str()).to_string());
        let mut due = FormState::default();
        if let Some(t) = self.pages.get_mut(&top)
            && let Some(i) = t.tree.forms.pending.iter().position(|f| f.path == path)
        {
            let saved = t.tree.forms.pending.remove(i);
            if url.as_ref() == Some(&saved.form.url) {
                due = saved.form;
            } else {
                t.tree.forms.pending.retain(|f| !f.path.starts_with(&path));
            }
        }
        if let ToRenderer::ScriptContext { history, .. } = context
            && !due.controls.is_empty()
        {
            // El renderer la compara entera, con su fragmento.
            history.form = FormState { url: full, controls: due.controls.clone() };
        }
        let event = self.frame_event(top, path, due, true);
        self.deferred.extend(event);
    }

    /// La pagina quita el marco que muestra `page`: lo escrito en el se suelta.
    pub(crate) fn frame_gone(&mut self, page: PageId, out: &mut Vec<PageEvent>) {
        if let Some((top, path)) = self.frame_path(page) {
            out.extend(self.frame_event(top, path, FormState::default(), true));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_protocol::SavedControl;

    fn form(path: &[u32], value: &str) -> FrameForm {
        let control = SavedControl { form: "f".into(), name: "n".into(), kind: "text".into(), nth: 0, values: vec![value.into()], card_code: false };
        let controls = if value.is_empty() { Vec::new() } else { vec![control] };
        FrameForm { path: path.to_vec(), form: FormState { url: "https://a.test/m".into(), controls } }
    }

    fn paths(list: &[FrameForm]) -> Vec<Vec<u32>> {
        list.iter().map(|f| f.path.clone()).collect()
    }

    #[test]
    fn each_frame_keeps_its_own_and_the_caps_hold() {
        let mut list = Arc::default();
        assert!(keep(&mut list, form(&[0], "a"), false));
        assert!(keep(&mut list, form(&[0, 1], "b"), false));
        assert!(keep(&mut list, form(&[1], "c"), false));
        // Lo mismo, o nada donde no habia nada: no cambia.
        assert!(!keep(&mut list, form(&[1], "c"), false));
        assert!(!keep(&mut list, form(&[2], ""), true));
        // Vaciar el suyo no toca a los de dentro; estrenar documento, si.
        assert!(keep(&mut list, form(&[0], ""), false));
        assert_eq!(paths(&list), [vec![0, 1], vec![1]]);
        assert!(keep(&mut list, form(&[0], ""), true));
        assert_eq!(paths(&list), [vec![1]]);
        // Ni el documento de la pestana, ni mas hondo, ni mas marcos, ni mas bytes.
        assert!(!keep(&mut list, form(&[], "x"), false));
        assert!(!keep(&mut list, form(&[0; MAX_DEPTH + 1], "x"), false));
        for i in 2..2 * MAX_FRAMES as u32 {
            keep(&mut list, form(&[i], "x"), false);
        }
        assert_eq!(list.len(), MAX_FRAMES);
        let big = "x".repeat(rsm_protocol::limits::MAX_FORM_VALUE);
        let mut list = Arc::default();
        for i in 0..5 {
            keep(&mut list, form(&[i], &big), false);
        }
        assert!(list.len() == 3 && list.iter().map(|f| f.form.size()).sum::<usize>() <= MAX_BYTES, "{}", list.len());
        // Lo que deja de caber no se queda con lo de antes.
        keep(&mut list, form(&[9], "corto"), false);
        assert_eq!(list.len(), 4);
        assert!(keep(&mut list, form(&[9], &big), false));
        assert_eq!(list.len(), 3);
    }
}
