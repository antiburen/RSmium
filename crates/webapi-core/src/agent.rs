//! El agente: los documentos de paginas distintas de una pestana que comparten runtime porque
//! el navegador dice que son del mismo origen y aislamiento. Cada uno sigue siendo una ventana
//! con su realm, su `Cx` y su arbol; aqui se sabe cuales hay, para que un objeto de una alcance
//! a las demas, y que queda de las que se retiran.
//!
//! Una ventana retirada (su marco se navego o se quito) conserva lo suyo mientras algo lo
//! alcance, como en los navegadores, pero queda **inerte**: su `Host` se cambia por uno que no
//! hace nada, sus workers se terminan y ninguna tarea suya vuelve a correr.

use crate::cx::Cx;
use crate::host::Host;
use rsm_js::{RealmId, Runtime};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

#[derive(Clone)]
#[doc(hidden)] // interno de rsm-webapi
pub struct Member {
    pub page: u32,
    pub realm: RealmId,
    pub cx: Rc<Cx>,
}

#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct Registry {
    live: RefCell<Vec<Member>>,
    /// Ya no estan en el agente: duran (con su arbol) mientras el runtime no suelte su realm.
    retired: RefCell<Vec<Member>>,
    /// Realms de ventanas que se soltaron sin el runtime a mano: se retiran en la siguiente tarea.
    orphans: RefCell<Vec<RealmId>>,
}

impl Registry {
    /// Apunta la ventana `cx`, ya instalada, como el documento de la pagina `page`.
    pub fn join(self: &Rc<Self>, page: u32, cx: &Rc<Cx>) {
        let Some(realm) = cx.realm.get() else { return };
        *cx.agent.borrow_mut() = Some((Rc::downgrade(self), page));
        self.live.borrow_mut().push(Member { page, realm, cx: cx.clone() });
    }
    /// Los documentos vivos del agente.
    pub fn live(&self) -> Vec<Member> {
        self.live.borrow().clone()
    }
    pub fn page(&self, page: u32) -> Option<Member> {
        self.live.borrow().iter().find(|m| m.page == page).cloned()
    }
    /// La ventana (un documento del agente o uno en blanco suyo) del realm `realm`.
    pub fn window(&self, realm: RealmId) -> Option<(u32, Rc<Cx>)> {
        self.live.borrow().iter().find_map(|m| {
            let found =
                if m.realm == realm { Some(m.cx.clone()) } else { crate::blank::descendants(&m.cx).into_iter().find(|c| c.realm == realm).map(|c| c.cx) };
            found.map(|cx| (m.page, cx))
        })
    }
    /// `realm` es el de un documento del agente que ya se retiro.
    pub fn is_retired(&self, realm: RealmId) -> bool {
        self.retired.borrow().iter().any(|m| m.realm == realm)
    }
    /// Los documentos retirados que aun se conservan.
    pub fn retired(&self) -> Vec<Member> {
        self.retired.borrow().clone()
    }
    /// El runtime solto `realms` (ver `Runtime::take_released_realms`): se tira lo que habia.
    pub fn released(&self, realms: &[RealmId]) {
        if !realms.is_empty() {
            self.retired.borrow_mut().retain(|m| !realms.contains(&m.realm));
        }
    }
    /// Los realms pendientes de retirar.
    pub fn take_orphans(&self) -> Vec<RealmId> {
        std::mem::take(&mut self.orphans.borrow_mut())
    }
}

/// El agente de `cx` y su pagina, si comparte runtime con otras.
#[doc(hidden)] // interno de rsm-webapi
pub fn of(cx: &Cx) -> Option<(Rc<Registry>, u32)> {
    cx.agent.borrow().as_ref().and_then(|(r, p)| Some((r.upgrade()?, *p)))
}

/// El documento vivo de la pagina `page` en el agente de `cx`. Una ventana retirada no alcanza
/// a ninguno.
#[doc(hidden)] // para rsm-webapi-frames
pub fn member(cx: &Cx, page: u32) -> Option<Member> {
    if cx.dead.get() {
        return None;
    }
    of(cx)?.0.page(page).filter(|m| !m.cx.dead.get())
}

/// Lo que queda de `Host` a un documento retirado: nada sale. Solo sigue dando la hora y bytes
/// aleatorios, que no dicen nada a nadie y que dar a cero seria peligroso.
struct DeadHost(Rc<RefCell<Box<dyn Host>>>);

impl Host for DeadHost {
    fn now(&mut self) -> f64 {
        self.0.try_borrow_mut().map_or(0.0, |mut h| h.now())
    }
    fn random_bytes(&mut self, out: &mut [u8]) {
        if let Ok(mut h) = self.0.try_borrow_mut() {
            h.random_bytes(out);
        }
    }
}

/// Deja inerte el documento `cx` (y sus documentos en blanco) sin soltar aun su realm: lo que
/// un codigo del agente le pida ya no sale. Se puede deshacer con [`revive`] para sus oyentes de
/// salida.
#[doc(hidden)] // interno de rsm-webapi
pub fn detach(cx: &Cx) {
    if cx.dead.replace(true) {
        return;
    }
    crate::worker::terminate_all(cx);
    if let Ok(mut host) = cx.host.try_borrow_mut() {
        // Un sitio provisional mientras se mueve el de verdad al compartido.
        let old = std::mem::replace(&mut *host, Box::new(Gone));
        let old = Rc::new(RefCell::new(old));
        *host = Box::new(DeadHost(old.clone()));
        *cx.parked.borrow_mut() = Some(old);
    }
}

/// Devuelve el `Host` a un documento apartado con [`detach`], para sus oyentes de salida.
#[doc(hidden)] // interno de rsm-webapi
pub fn revive(cx: &Cx) {
    let Some(old) = cx.parked.borrow_mut().take() else { return };
    if let Ok(mut host) = cx.host.try_borrow_mut() {
        *host = Box::new(Gone);
        match Rc::try_unwrap(old) {
            Ok(old) => {
                *host = old.into_inner();
                cx.dead.set(false);
            }
            Err(old) => *host = Box::new(DeadHost(old)),
        }
    }
}

/// Un `Host` sin nada, para los instantes en que se cambia el de una ventana.
struct Gone;

impl Host for Gone {
    fn now(&mut self) -> f64 {
        0.0
    }
    fn random_bytes(&mut self, _out: &mut [u8]) {}
}

/// Retira del agente el documento `cx`: queda inerte, sale del registro y se suelta su realm
/// (su codigo sigue funcionando mientras algo alcance sus objetos).
#[doc(hidden)] // interno de rsm-webapi
pub fn retire(cx: &Cx, rt: &mut Runtime) {
    detach(cx);
    cx.parked.borrow_mut().take();
    for n in crate::blank::kid_nodes(cx) {
        crate::blank::close(cx, rt, n);
    }
    forget(cx);
    if let Some(realm) = cx.realm.get() {
        rt.remove_realm(realm);
    }
}

/// Saca el documento `cx` de los vivos.
fn forget(cx: &Cx) -> Option<RealmId> {
    // Lo sujeto por tener actividad: sin documento ya no la hay, y sus raices retendrian el realm.
    let held = std::mem::take(&mut cx.page.borrow_mut().media.held);
    drop(held);
    let (reg, _) = of(cx)?;
    let at = reg.live.borrow().iter().position(|m| std::ptr::eq(Rc::as_ptr(&m.cx), cx))?;
    let m = reg.live.borrow_mut().remove(at);
    let realm = m.realm;
    reg.retired.borrow_mut().push(m);
    Some(realm)
}

/// La ventana se suelta sin el runtime a mano (no deberia pasar): queda inerte y su realm se
/// retira en la siguiente tarea del agente.
#[doc(hidden)] // interno de rsm-webapi
pub fn orphan(cx: &Cx) {
    let registry = of(cx).map(|x| x.0);
    detach(cx);
    if let Some(realm) = forget(cx)
        && let Some(r) = registry
    {
        r.orphans.borrow_mut().push(realm);
    }
}

/// Una referencia debil al registro, para quien no debe mantenerlo vivo.
pub(crate) type AgentLink = RefCell<Option<(Weak<Registry>, u32)>>;
