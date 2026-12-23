//! El documento en blanco de un marco al que va la entrada del usuario. Mientras esta puesto, lo
//! que el motor despacha se hace en el, en su realm; el resto sigue siendo de la ventana.

use super::Window;
use rsm_dom::NodeId;
use rsm_js::{RealmId, Runtime};
use rsm_webapi_core::blank::{Child, descendants, in_realm, is_retired, kid, kid_nodes};
use rsm_webapi_core::cx::Cx;
use std::rc::Rc;

/// Tiene un oyente de la rueda que puede cancelarla.
fn blocks_wheel(cx: &Cx) -> bool {
    cx.s.borrow().listeners.values().flatten().any(|l| !l.passive && matches!(&*l.ty, "wheel" | "mousewheel"))
}

/// El documento en blanco al final de `path` (marco y numero de documento), si aun se muestra.
fn find(top: &Rc<Cx>, path: &[(NodeId, u32)]) -> Option<Child> {
    let mut at: Option<Child> = None;
    for &(element, document) in path {
        let c = kid(at.as_ref().map_or(top, |c| &c.cx), element)?;
        if c.cx.host.try_borrow_mut().ok()?.input_frame(None) != Some(document) {
            return None;
        }
        at = Some(c);
    }
    at
}

impl Window {
    /// Elige como destino el documento en blanco al final de `path`. `false` si ya no se muestra.
    /// Ver [`Window::unaim_frame`].
    pub fn aim_frame(&mut self, path: &[(NodeId, u32)]) -> bool {
        self.aim = find(&self.cx, path).map(|c| (c.cx, c.realm));
        self.aim.is_some()
    }

    /// La entrada vuelve a ser de la ventana.
    pub fn unaim_frame(&mut self) {
        self.aim = None;
    }

    /// Como [`Window::swap_tree`], con el arbol del documento en blanco al final de `path`.
    pub fn swap_frame_tree(&mut self, path: &[(NodeId, u32)], tree: &mut crate::Tree) -> bool {
        let Some(c) = find(&self.cx, path) else { return false };
        std::mem::swap(&mut *c.cx.doc.borrow_mut(), tree);
        true
    }

    /// El numero del documento en blanco que muestra el marco `element` del destino, con la vista
    /// hecha: la entrada la necesita aunque no dibuje nada.
    pub fn frame_for_input(&mut self, element: NodeId) -> Option<u32> {
        let c = kid(self.aim.as_ref().map_or(&self.cx, |a| &a.0), element)?;
        let doc = c.cx.doc();
        c.cx.host.try_borrow_mut().ok()?.input_frame(Some(&doc))
    }

    /// El boton central sobre `link`, un enlace del destino a `url`: pide abrirlo aparte.
    pub fn open_link(&mut self, url: &str, link: NodeId) {
        let Ok(url) = rsm_url::Url::parse(url) else { return };
        self.run_aimed((), move |cx, rt| {
            let _ = rsm_webapi_core::window_api::navigate_from(cx, rt, url, false, "_blank", Some(link));
        });
    }

    /// Los marcos cuyo documento en blanco, o uno de dentro, puede cancelar la rueda.
    pub fn frame_wheel_blockers(&self) -> Vec<NodeId> {
        let blocks = |n: &NodeId| kid(&self.cx, *n).is_some_and(|c| blocks_wheel(&c.cx) || descendants(&c.cx).iter().any(|d| blocks_wheel(&d.cx)));
        let mut out: Vec<NodeId> = kid_nodes(&self.cx).into_iter().filter(blocks).collect();
        out.sort_unstable();
        out
    }

    /// Como [`Window::run`], en el destino si lo hay. `gone` si ya se retiro.
    pub(super) fn run_aimed<R: Copy + 'static>(&mut self, gone: R, f: impl FnOnce(&Cx, &mut Runtime) -> R + 'static) -> Option<R> {
        let Some((c, realm)): Option<(Rc<Cx>, RealmId)> = self.aim.clone() else { return self.run(f) };
        self.run(move |top, rt| {
            if is_retired(&c) {
                return gone;
            }
            let out = in_realm(rt, realm, |rt| f(&c, rt));
            // Un oyente cortado por tiempo se avisa desde la ventana.
            if c.terminated.replace(false) {
                top.terminated.set(true);
            }
            out
        })
    }
}
