//! Estado compartido por todas las funciones del anfitrion de una ventana.
//!
//! # Vida de los envoltorios
//!
//! El motor JS no traza desde el anfitrion, asi que todo valor JS que deba
//! seguir vivo mientras lo este un objeto del anfitrion se guarda en JS, en un
//! campo privado del propio objeto (`#s`, un objeto sin prototipo que el script
//! no puede ver ni alcanzar). Con eso:
//!
//! - Cada nodo con envoltorio pertenece a un *guardian*: el envoltorio de la raiz
//!   de su arbol separado, o un objeto del documento, que guarda los demas
//!   envoltorios del arbol. Cada envoltorio guarda a su guardian. Si el script
//!   alcanza cualquier nodo del arbol, alcanza todos; si no alcanza ninguno, el
//!   GC recoge el ciclo entero y el finalizador de la raiz libera los nodos.
//! - Los oyentes, manejadores y observadores registrados en un objeto viven en
//!   sus ranuras privadas: un oyente que captura su propio nodo forma un ciclo
//!   JS normal y no impide liberar nada.
//! - El guardian del documento principal esta enraizado mientras viva la ventana.
//!
//! El estado Rust de cada objeto (eventos, colecciones, rangos...) vive en una
//! tabla con huecos reutilizables y se libera con el finalizador del objeto.

use crate::host::{ConsoleLevel, Host};
use crate::obj::{NodeListData, ObjData};
use rsm_dom::FastMap;
use rsm_dom::{Document, NodeData, NodeId};
use rsm_html::Parser;
use rsm_js::{ClassId, ErrorType, HostResult, Rooted, Runtime, Value};
use std::cell::{Cell, OnceCell, Ref, RefCell, RefMut};
use std::rc::Rc;

/// Resultado de las operaciones internas: `Err` lleva el valor JS lanzado.
#[doc(hidden)] // interno de rsm-webapi
pub type Res<T> = Result<T, Value>;

/// Etiquetas del dato opaco de los objetos del anfitrion (8 bits altos).
pub(crate) const TAG_NODE: u64 = 1;
pub(crate) const TAG_KEEPER: u64 = 2;
pub(crate) const TAG_OBJ: u64 = 3;

/// Numero de serie de los datos de objetos, uno para todas las ventanas del hilo: las de un mismo
/// origen comparten runtime, y si cada una contara lo suyo dos objetos de ventanas distintas podrian
/// llevar el mismo dato (ver `Runtime::weak_host_data`).
fn next_serial() -> u32 {
    thread_local!(static SERIAL: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });
    SERIAL.with(|s| {
        let n = s.get().wrapping_add(1) & 0x00FF_FFFF;
        s.set(n);
        n
    })
}

pub(crate) fn pack(tag: u64, serial: u32, index: u32) -> u64 {
    (tag << 56) | (((serial & 0x00FF_FFFF) as u64) << 32) | index as u64
}
#[doc(hidden)] // interno de rsm-webapi
pub fn unpack(data: u64) -> (u64, u32, u32) {
    (data >> 56, ((data >> 32) & 0x00FF_FFFF) as u32, data as u32)
}

/// Ranuras privadas de uso comun en `#s`.
pub(crate) mod slot {
    /// Funciones de los oyentes, por id.
    pub const LISTENERS: &str = "l";
    /// Valores de los manejadores `on*`, por tipo de evento.
    pub const HANDLERS: &str = "h";
}

/// Arbol de una ventana: el documento, o el parser que lo esta construyendo.
///
/// Vive en la ventana mientras corre su codigo. Un integrador que necesite leerlo entre
/// llamada y llamada sin pasar por [`crate::Window::document`] puede quedarselo y prestarselo
/// a la ventana solo durante cada llamada, con [`crate::Window::swap_tree`].
pub enum DocSlot {
    Owned(Box<Document>),
    Parsing(Box<Parser>),
}
impl DocSlot {
    /// Arbol vacio, para intercambiarlo por el de una ventana.
    pub fn empty() -> DocSlot {
        DocSlot::Owned(Box::new(Document::new()))
    }
    /// El parser, mientras el documento se esta analizando.
    pub fn parser(&mut self) -> Option<&mut Parser> {
        match self {
            DocSlot::Owned(_) => None,
            DocSlot::Parsing(p) => Some(p),
        }
    }
    pub fn get(&self) -> &Document {
        match self {
            DocSlot::Owned(d) => d,
            DocSlot::Parsing(p) => p.document(),
        }
    }
    pub fn get_mut(&mut self) -> &mut Document {
        match self {
            DocSlot::Owned(d) => d,
            DocSlot::Parsing(p) => p.document_mut(),
        }
    }
}

#[derive(Clone, Copy)]
#[doc(hidden)] // interno de rsm-webapi
pub struct Wrap {
    pub node: Option<NodeId>,
    pub val: Value,
    pub data: u64,
    /// Guarda los demas envoltorios de su arbol (ver "guardianes"): su enlace son ellos.
    pub keeps: bool,
}

/// Tabla de objetos del anfitrion con huecos reutilizables.
#[doc(hidden)] // interno de rsm-webapi
pub struct Slab {
    pub items: Vec<Option<(u32, ObjData)>>,
    free: Vec<u32>,
    /// Solo en depuracion: eventos soltados a mitad de tarea. Buscar uno es haber guardado su id
    /// sin enraizar el objeto.
    #[cfg(debug_assertions)]
    early_events: std::collections::HashSet<u64>,
}
impl Slab {
    fn new() -> Slab {
        Slab {
            items: Vec::new(),
            free: Vec::new(),
            #[cfg(debug_assertions)]
            early_events: Default::default(),
        }
    }
    pub fn insert(&mut self, d: ObjData) -> u64 {
        let s = next_serial();
        let i = match self.free.pop() {
            Some(i) => {
                self.items[i as usize] = Some((s, d));
                i
            }
            None => {
                self.items.push(Some((s, d)));
                (self.items.len() - 1) as u32
            }
        };
        let data = pack(TAG_OBJ, s, i);
        #[cfg(debug_assertions)]
        self.early_events.remove(&data);
        data
    }
    pub fn get(&self, data: u64) -> Option<&ObjData> {
        #[cfg(debug_assertions)]
        debug_assert!(!self.early_events.contains(&data), "evento sin enraizar: su dato ya se solto");
        let (t, s, i) = unpack(data);
        match self.items.get(i as usize) {
            Some(Some((ss, d))) if t == TAG_OBJ && *ss == s => Some(d),
            _ => None,
        }
    }
    pub fn get_mut(&mut self, data: u64) -> Option<&mut ObjData> {
        #[cfg(debug_assertions)]
        debug_assert!(!self.early_events.contains(&data), "evento sin enraizar: su dato ya se solto");
        let (t, s, i) = unpack(data);
        match self.items.get_mut(i as usize) {
            Some(Some((ss, d))) if t == TAG_OBJ && *ss == s => Some(d),
            _ => None,
        }
    }
    pub fn remove(&mut self, data: u64) -> Option<ObjData> {
        let (t, s, i) = unpack(data);
        match self.items.get_mut(i as usize) {
            Some(slot @ Some(_)) if t == TAG_OBJ && slot.as_ref().is_some_and(|x| x.0 == s) => {
                let d = slot.take().map(|x| x.1);
                self.free.push(i);
                d
            }
            _ => None,
        }
    }
    pub fn len(&self) -> usize {
        self.items.len() - self.free.len()
    }
}

/// Si el dato de un objeto muerto es solo dato, sin nada que hacer al soltarlo: puede irse en
/// mitad de una tarea. Lo demas lo suelta [`Cx::collect`] entre tareas. Sin `_`: cada variante
/// nueva obliga a decidir.
fn pure_data(d: &ObjData) -> bool {
    use ObjData as O;
    match d {
        O::DomException { .. }
        | O::NodeList(_)
        | O::Collection(_)
        | O::TokenList { .. }
        | O::Dataset(_)
        | O::Attributes(_)
        | O::Attr(_)
        | O::Event(_)
        | O::Blob(_)
        | O::FileList(_)
        | O::Url(_)
        | O::Origin(_)
        | O::Params(_)
        | O::FormData(_)
        | O::Headers(_)
        | O::TextCodec(_)
        | O::Storage(_)
        | O::Validity(_)
        | O::Rects(_)
        | O::Path2D(_)
        | O::Gradient(_)
        | O::ImageData(..) => true,
        O::Selection
        | O::Range(_)
        | O::MutationObserver(_)
        | O::MutationRecord(_)
        | O::Plain
        | O::Abort(_)
        | O::Port(_)
        | O::Observer(_)
        | O::Request(_)
        | O::Response(_)
        | O::Xhr(_)
        | O::Ws(_)
        | O::Reader(_)
        | O::Mql(_)
        | O::Bitmap(_)
        | O::Offscreen(_)
        | O::Area(_) => false,
    }
}

/// Avisos de los finalizadores, que se atienden fuera del GC.
#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct Finalized {
    pub wraps: Vec<u64>,
    pub objs: Vec<u64>,
    /// De `objs`, los que ya se miraron y esperan a [`Cx::collect`].
    pub late: Vec<u64>,
}

/// Oyente de eventos registrado (la funcion vive en JS).
#[derive(Clone)]
#[doc(hidden)] // interno de rsm-webapi
pub struct Listener {
    pub id: u64,
    pub ty: Rc<str>,
    pub capture: bool,
    pub once: bool,
    pub passive: bool,
    pub removed: Rc<Cell<bool>>,
    /// Ranura del manejador `on*` (no es un oyente de `addEventListener`).
    pub handler: bool,
}

#[doc(hidden)] // interno de rsm-webapi
pub struct State {
    pub wraps: Vec<Wrap>,
    pub wrap_serial: u32,
    pub pending_free: Vec<NodeId>,
    /// Nodos que un `MutationRecord` aun no envuelto mantiene vivos (cuenta).
    pub pins: FastMap<NodeId, u32>,
    /// Rutas de los despachos en curso: `composedPath()` ensena sus nodos aunque se hayan quitado.
    pub(crate) routes: Vec<crate::events::Route>,
    /// Rutas ya recorridas, vacias, para no reservar en cada despacho.
    pub(crate) spare_routes: Vec<crate::events::Route>,
    pub(crate) holds: crate::holds::Holds,
    pub objs: Slab,
    /// Contenido de `<template>` -> la plantilla.
    pub template_of: FastMap<NodeId, NodeId>,
    /// Objetivo (dato del objeto, 0 para la ventana) -> oyentes.
    pub listeners: FastMap<u64, Vec<Listener>>,
    pub listener_serial: u64,
    /// Entradas en la capa superior hasta ahora (dialogos modales y popovers).
    pub layer_entries: u32,
    pub node_extra: FastMap<NodeId, crate::obj::NodeExtra>,
    /// Documentos secundarios (DOMParser, createHTMLDocument...): datos propios.
    pub docs: FastMap<NodeId, crate::obj::DocInfo>,
    /// Documentos secundarios abiertos con `write`/`open`: lo escrito y los bytes ya analizados.
    pub written: FastMap<NodeId, (String, usize)>,
    /// Guiones internos cuyo cuerpo ha corrido (ver `deferred.rs`).
    pub ran: Vec<String>,
    /// Documento propietario de raices separadas que no son del principal.
    pub owner_doc: FastMap<NodeId, NodeId>,
}

impl State {
    /// `n` entra en la capa superior: queda por encima de lo que ya este en ella.
    pub fn enter_layer(&mut self, n: NodeId) {
        self.layer_entries = self.layer_entries.saturating_add(1);
        self.node_extra.entry(n).or_default().layer_entry = self.layer_entries;
    }
}

/// Funciones JS internas y valores fijos.
#[doc(hidden)] // interno de rsm-webapi
pub struct Helpers {
    pub slots: Rooted,
    /// Nombres privados del `target` y el `currentTarget` de los eventos: cambian en cada
    /// despacho y no pasan por el almacen privado.
    pub target: Rooted,
    pub current_target: Rooted,
    pub terminate: Value,
    pub trampoline: Rooted,
    pub misc: RefCell<FastMap<&'static str, Rooted>>,
}

#[doc(hidden)] // interno de rsm-webapi
pub struct Cx {
    pub doc: RefCell<DocSlot>,
    pub host: RefCell<Box<dyn Host>>,
    /// Controles que cambiaron desde la ultima consulta al integrador.
    pub unsynced: RefCell<std::collections::BTreeSet<NodeId>>,
    pub s: RefCell<State>,
    pub fin: Rc<RefCell<Finalized>>,
    pub classes: OnceCell<crate::classes::Classes>,
    pub h: OnceCell<Helpers>,
    pub job: RefCell<Option<Box<dyn FnOnce(&mut Runtime)>>>,
    pub terminated: Cell<bool>,
    pub reporting: Cell<u32>,
    pub page: RefCell<crate::page::PageState>,
    pub ce: crate::custom::Ce,
    pub sh: crate::shadow::ShadowState,
    pub ex: crate::extras::Extras,
    pub wk: crate::worker::Workers,
    pub cv: crate::canvas::CanvasState,
    pub me: RefCell<std::rc::Weak<Cx>>,
    /// Realm de la ventana en su runtime: solo los objetos de este realm son suyos.
    pub realm: Cell<Option<rsm_js::RealmId>>,
    /// `window.event`: el evento cuyo oyente de esta ventana esta en marcha.
    pub(crate) current_event: Cell<rsm_js::Value>,
    pub(crate) reports: RefCell<crate::csp::Reports>,
    /// Documentos iniciales `about:blank` de sus marcos y, si esta ventana es uno, quien la contiene.
    pub blank: crate::blank::Blank,
    /// El agente del que forma parte este documento y su pagina (ver `agent`).
    pub agent: crate::agent::AgentLink,
    /// El documento se retiro: nada suyo vuelve a correr ni a salir.
    pub dead: Cell<bool>,
    /// El `Host` de un documento apartado, por si vuelve para sus oyentes de salida.
    pub parked: RefCell<Option<Rc<RefCell<Box<dyn Host>>>>>,
    /// Estado de las otras ventanas que ve esta; lo maneja `rsm-webapi-frames`.
    pub frames: RefCell<Option<Box<dyn std::any::Any>>>,
    pub idb: crate::areas::IdbState,
    /// Estado de WebCrypto (operaciones en otros hilos); lo maneja `rsm-webapi-crypto`.
    pub crypto: RefCell<Option<Box<dyn std::any::Any>>>,
    /// Estado de Cache Storage; lo maneja `rsm-webapi-cache`.
    pub cache: std::cell::OnceCell<Box<dyn std::any::Any>>,
    /// Estado de los service workers (area `webapi-sw`).
    pub sw: std::cell::OnceCell<Box<dyn std::any::Any>>,
    /// Estado de Web Audio; lo maneja `rsm-webapi-audio`.
    pub audio: std::cell::OnceCell<Box<dyn std::any::Any>>,
    /// Estado de `BroadcastChannel` y Web Locks; lo maneja `rsm-webapi-coord`.
    pub coord: RefCell<Option<Box<dyn std::any::Any>>>,
    /// Estado de `rsm-webapi-devices`.
    pub devices: RefCell<Option<Box<dyn std::any::Any>>>,
    /// Promesas de claves de acceso en espera; las maneja `rsm-webapi-credentials`.
    pub credentials: RefCell<Option<Box<dyn std::any::Any>>>,
    /// Estado de `navigator.mediaDevices`; lo maneja `rsm-webapi-capture`.
    pub capture: RefCell<Option<Box<dyn std::any::Any>>>,
    /// Los `PermissionStatus` entregados, para su `change`; los maneja `rsm-webapi`.
    pub permission_statuses: RefCell<Option<Box<dyn std::any::Any>>>,
}

impl Cx {
    pub fn new(doc: DocSlot, host: Box<dyn Host>, page: crate::page::PageState) -> Cx {
        Cx {
            doc: RefCell::new(doc),
            host: RefCell::new(host),
            unsynced: RefCell::default(),
            s: RefCell::new(State {
                wraps: Vec::new(),
                wrap_serial: 0,
                pending_free: Vec::new(),
                pins: Default::default(),
                routes: Vec::new(),
                spare_routes: Vec::new(),
                holds: Default::default(),
                objs: Slab::new(),
                template_of: Default::default(),
                listeners: Default::default(),
                listener_serial: 0,
                layer_entries: 0,
                node_extra: Default::default(),
                docs: Default::default(),
                written: Default::default(),
                ran: Vec::new(),
                owner_doc: Default::default(),
            }),
            fin: Rc::default(),
            classes: OnceCell::new(),
            h: OnceCell::new(),
            job: RefCell::new(None),
            terminated: Cell::new(false),
            reporting: Cell::new(0),
            page: RefCell::new(page),
            ce: Default::default(),
            sh: Default::default(),
            ex: Default::default(),
            wk: Default::default(),
            cv: Default::default(),
            me: RefCell::new(std::rc::Weak::new()),
            realm: Cell::new(None),
            current_event: Cell::new(rsm_js::Value::UNDEFINED),
            reports: Default::default(),
            blank: Default::default(),
            agent: Default::default(),
            dead: Cell::new(false),
            parked: RefCell::new(None),
            idb: Default::default(),
            crypto: RefCell::new(None),
            cache: std::cell::OnceCell::new(),
            sw: std::cell::OnceCell::new(),
            audio: std::cell::OnceCell::new(),
            coord: RefCell::new(None),
            devices: RefCell::new(None),
            frames: RefCell::new(None),
            credentials: RefCell::new(None),
            capture: RefCell::new(None),
            permission_statuses: RefCell::new(None),
        }
    }

    /// El propio contexto como Rc (para cierres que lo necesiten).
    pub fn self_rc(&self) -> Rc<Cx> {
        self.me.borrow().upgrade().expect("contexto vivo mientras se ejecuta")
    }
    pub fn doc(&self) -> Ref<'_, Document> {
        Ref::map(self.doc.borrow(), |d| d.get())
    }
    pub fn doc_mut(&self) -> RefMut<'_, Document> {
        RefMut::map(self.doc.borrow_mut(), |d| d.get_mut())
    }
    pub fn host(&self) -> RefMut<'_, Box<dyn Host>> {
        self.host.borrow_mut()
    }
    /// Llama al `Host` con el documento prestado.
    pub fn with_host<R>(&self, f: impl FnOnce(&mut dyn Host, &Document) -> R) -> R {
        // Quien mira el estilo o la geometria ve los controles como los dejaron los scripts.
        if self.unsynced.try_borrow().is_ok_and(|u| !u.is_empty()) {
            crate::forms::sync_controls(self);
        }
        let d = self.doc.borrow();
        let mut h = self.host.borrow_mut();
        f(&mut **h, d.get())
    }
    pub fn c(&self) -> &crate::classes::Classes {
        self.classes.get().expect("clases registradas al crear la ventana")
    }
    pub fn hp(&self) -> &Helpers {
        self.h.get().expect("ayudantes creados al crear la ventana")
    }
    pub fn now(&self) -> f64 {
        self.host().now()
    }
    pub fn console(&self, level: ConsoleLevel, msg: &str) {
        self.host().console(level, msg, "", 0)
    }
    pub fn misc(&self, rt: &Runtime, name: &str) -> Value {
        self.hp().misc.borrow().get(name).map_or(Value::UNDEFINED, |r| r.get(rt))
    }
    pub fn set_misc(&self, rt: &mut Runtime, name: &'static str, v: Value) {
        let r = rt.root(v);
        self.hp().misc.borrow_mut().insert(name, r);
    }

    // ---- errores ----
    pub fn is_term(&self, v: Value) -> bool {
        v == self.hp().terminate
    }
    /// Convierte un error del API del motor en el valor a relanzar.
    pub fn jerr(&self, e: rsm_js::JsError) -> Value {
        match e.kind {
            rsm_js::ErrorKind::Thrown => e.value,
            _ => {
                self.terminated.set(true);
                self.hp().terminate
            }
        }
    }

    // ---- ranuras privadas ----
    /// Marca un objeto con su almacen privado y lo devuelve.
    pub fn stamp(&self, rt: &mut Runtime, o: Value) -> Res<Value> {
        let (s, k) = (self.nobj(rt)?, self.hp().slots.get(rt));
        if rt.set_host_slot(o, k, s) { Ok(s) } else { Err(self.type_error(rt, "Cannot initialize private member twice on the same object")) }
    }
    /// Almacen privado de un objeto (`undefined` si no tiene).
    pub fn slots(&self, rt: &mut Runtime, o: Value) -> Res<Value> {
        // Lectura directa del nombre privado de esta ventana: sin entrar en la maquina.
        let k = self.hp().slots.get(rt);
        Ok(rt.host_slot(o, k))
    }
    /// Almacen privado, creandolo si falta.
    pub fn slots_or_stamp(&self, rt: &mut Runtime, o: Value) -> Res<Value> {
        let s = self.slots(rt, o)?;
        if s.is_object() { Ok(s) } else { self.stamp(rt, o) }
    }
    pub fn slot_get(&self, rt: &mut Runtime, o: Value, key: &str) -> Res<Value> {
        let s = self.slots(rt, o)?;
        if !s.is_object() {
            return Ok(Value::UNDEFINED);
        }
        rt.get_property(s, key).map_err(|e| self.jerr(e))
    }
    pub fn slot_set(&self, rt: &mut Runtime, o: Value, key: &str, v: Value) -> Res<()> {
        let s = self.slots_or_stamp(rt, o)?;
        rt.define_property(s, key, v, true).map_err(|e| self.jerr(e))
    }
    /// Objeto sin prototipo, invisible para el script si no se le entrega.
    pub fn nobj(&self, rt: &mut Runtime) -> Res<Value> {
        // Del realm de la ventana (durante la instalacion, el activo), sin entrar en la maquina:
        // lo pide cada envoltorio y cada evento.
        let realm = self.realm.get().unwrap_or_else(|| rt.current_realm());
        Ok(rt.null_object(realm))
    }
    /// Objeto sin prototipo guardado en una ranura, creado si falta.
    pub fn slot_obj(&self, rt: &mut Runtime, o: Value, key: &str) -> Res<Value> {
        let v = self.slot_get(rt, o, key)?;
        if v.is_object() {
            return Ok(v);
        }
        let n = self.nobj(rt)?;
        self.slot_set(rt, o, key, n)?;
        Ok(n)
    }

    // ---- objetos del anfitrion con estado Rust ----
    pub fn new_obj(&self, rt: &mut Runtime, class: ClassId, d: ObjData) -> Res<Value> {
        let data = self.insert_obj(d);
        let v = rt.new_host_object(class, data);
        self.stamp(rt, v)?;
        Ok(v)
    }
    /// Evento nuevo sin almacen privado, que crea la primera ranura que se escriba: la mayoria
    /// de los eventos no escriben ninguna.
    pub(crate) fn new_event_obj(&self, rt: &mut Runtime, class: ClassId, d: ObjData) -> Res<Value> {
        let data = self.insert_obj(d);
        Ok(rt.new_host_object(class, data))
    }
    /// Guarda el dato de un objeto nuevo. Antes suelta los datos puros de los que el recolector ya
    /// dio por muertos: una tarea larga que crea millones de eventos no los acumula hasta acabar.
    pub(crate) fn insert_obj(&self, d: ObjData) -> u64 {
        let mut s = self.s.borrow_mut();
        if let Ok(mut fin) = self.fin.try_borrow_mut()
            && !fin.objs.is_empty()
        {
            let Finalized { objs, late, .. } = &mut *fin;
            for dead in objs.drain(..) {
                match s.objs.get(dead) {
                    Some(o) if pure_data(o) => {
                        #[cfg(debug_assertions)]
                        if matches!(o, ObjData::Event(_)) {
                            s.objs.early_events.insert(dead);
                        }
                        if let Some(ObjData::NodeList(NodeListData::Static(items))) = s.objs.remove(dead) {
                            s.holds.forget_list(dead, &items);
                        }
                        s.listeners.remove(&dead);
                    }
                    _ => late.push(dead),
                }
            }
        }
        s.objs.insert(d)
    }
    /// Como [`Cx::new_obj`] respetando `new.target` (subclases del script).
    pub fn new_obj_for(&self, rt: &mut Runtime, call: &rsm_js::CallInfo, class: ClassId, d: ObjData) -> Res<Value> {
        let data = self.insert_obj(d);
        let v = rt.new_host_object_for(call, class, data)?;
        self.stamp(rt, v)?;
        Ok(v)
    }
    /// Como `new_obj_for`, sin almacen privado (ver `new_event_obj`).
    pub(crate) fn new_obj_for_bare(&self, rt: &mut Runtime, call: &rsm_js::CallInfo, class: ClassId, d: ObjData) -> Res<Value> {
        let data = self.insert_obj(d);
        rt.new_host_object_for(call, class, data)
    }
    /// Dato de un objeto del anfitrion creado en el realm de esta ventana. Los de otras ventanas
    /// del mismo runtime tienen sus propias tablas: aqui no son nada.
    pub fn own_data(&self, rt: &Runtime, v: Value) -> Option<(rsm_js::ClassId, u64)> {
        let d = rt.host_data(v)?;
        match self.realm.get() {
            Some(r) if rt.realm_of(v) != Some(r) => None,
            _ => Some(d),
        }
    }
    pub fn obj_data(&self, rt: &Runtime, v: Value) -> Option<u64> {
        let (_, d) = self.own_data(rt, v)?;
        (unpack(d).0 == TAG_OBJ).then_some(d)
    }

    // ---- nodos y envoltorios ----
    pub fn node_of(&self, rt: &Runtime, v: Value) -> Option<NodeId> {
        let (_, data) = self.own_data(rt, v)?;
        let (tag, _, idx) = unpack(data);
        if tag != TAG_NODE {
            return None;
        }
        let s = self.s.borrow();
        let w = s.wraps.get(idx as usize)?;
        if w.data == data { w.node } else { None }
    }

    fn live_wrapper(&self, rt: &Runtime, n: NodeId) -> Option<Value> {
        let s = self.s.borrow();
        let w = s.wraps.get(n.index())?;
        if w.node != Some(n) {
            return None;
        }
        match rt.weak_host_data(w.val) {
            Some((_, d)) if d == w.data => Some(w.val),
            _ => None,
        }
    }
    /// Envoltorio existente, sin crearlo.
    pub fn existing_wrapper(&self, rt: &Runtime, n: NodeId) -> Option<Value> {
        self.live_wrapper(rt, n)
    }

    /// Envoltorio del nodo: siempre el mismo objeto mientras viva.
    pub fn wrap(&self, rt: &mut Runtime, n: NodeId) -> Res<Value> {
        if let Some(v) = self.live_wrapper(rt, n) {
            return Ok(v);
        }
        let class = {
            let d = self.doc();
            if d.get(n).is_none() {
                return Ok(Value::NULL);
            }
            crate::classes::class_for_node(self, &d, n)
        };
        let data = {
            let mut s = self.s.borrow_mut();
            s.wrap_serial = next_serial();
            let data = pack(TAG_NODE, s.wrap_serial, n.index() as u32);
            if s.wraps.len() <= n.index() {
                let len = n.index() + 1;
                s.wraps.resize(len, Wrap { node: None, val: Value::UNDEFINED, data: 0, keeps: false });
            }
            data
        };
        let v = rt.new_host_object(class, data);
        {
            let mut s = self.s.borrow_mut();
            s.wraps[n.index()] = Wrap { node: Some(n), val: v, data, keeps: false };
        }
        self.join_tree(rt, n, v)?;
        Ok(v)
    }
    /// Hace de `v`, envoltorio de un nodo de otra ventana del runtime, el envoltorio de `n` en
    /// esta: el mismo objeto pasa a ser de este realm, con su prototipo y sus propiedades.
    pub(crate) fn rehome_wrapper(&self, rt: &mut Runtime, n: NodeId, v: Value) -> Res<bool> {
        let Some(realm) = self.realm.get() else { return Ok(false) };
        if self.live_wrapper(rt, n).is_some() {
            return Ok(false);
        }
        let class = {
            let d = self.doc();
            if d.get(n).is_none() {
                return Ok(false);
            }
            crate::classes::class_for_node(self, &d, n)
        };
        let data = {
            let mut s = self.s.borrow_mut();
            s.wrap_serial = next_serial();
            pack(TAG_NODE, s.wrap_serial, n.index() as u32)
        };
        if !rt.rehome_host_object(v, class, data, realm) {
            return Ok(false);
        }
        {
            let mut s = self.s.borrow_mut();
            if s.wraps.len() <= n.index() {
                let len = n.index() + 1;
                s.wraps.resize(len, Wrap { node: None, val: Value::UNDEFINED, data: 0, keeps: false });
            }
            s.wraps[n.index()] = Wrap { node: Some(n), val: v, data, keeps: false };
        }
        self.join_tree(rt, n, v)?;
        Ok(true)
    }
    /// Olvida el envoltorio `v` de `n`, que se lleva otra ventana (ver `rehome_wrapper`): sale
    /// de su guardian y de las tablas de esta, y se vacia su almacen privado.
    pub(crate) fn forget_wrapper(&self, rt: &mut Runtime, n: NodeId, v: Value) -> Res<()> {
        let d = {
            let s = self.s.borrow();
            match s.wraps.get(n.index()) {
                Some(w) if w.node == Some(n) && w.val == v => w.data,
                _ => return Ok(()),
            }
        };
        self.take(rt, v);
        self.leave(rt, v);
        let ws = self.slots(rt, v)?;
        if ws.is_object() {
            for key in rt.own_property_names(ws).map_err(|e| self.jerr(e))? {
                rt.delete_property(ws, &key).map_err(|e| self.jerr(e))?;
            }
            // Y el campo privado que lo guarda, que retendria el realm de esta ventana.
            rt.drop_private_holding(v, ws);
        }
        let mut s = self.s.borrow_mut();
        s.wraps[n.index()] = Wrap { node: None, val: Value::UNDEFINED, data: 0, keeps: false };
        s.listeners.remove(&d);
        Ok(())
    }
    pub fn wrap_opt(&self, rt: &mut Runtime, n: Option<NodeId>) -> Res<Value> {
        match n {
            Some(n) => self.wrap(rt, n),
            None => Ok(Value::NULL),
        }
    }

    /// Raiz del arbol al que pertenece el nodo, atravesando el contenido de las plantillas.
    pub fn tree_root(&self, n: NodeId) -> NodeId {
        let d = self.doc();
        let s = self.s.borrow();
        let mut cur = n;
        // Cada salto de plantilla sube al menos un nivel; el limite evita ciclos imposibles.
        for _ in 0..1_000_000 {
            let mut top = cur;
            while let Some(p) = d.get(top).and_then(|x| x.parent()) {
                top = p;
            }
            match s.template_of.get(&top) {
                Some(&t) if d.get(t).is_some() && t != cur => cur = t,
                // Un arbol de sombra pertenece al arbol de su anfitrion.
                _ => match d.shadow_host(top) {
                    Some(h) if h != cur => cur = h,
                    _ => return top,
                },
            }
        }
        cur
    }

    // ---- guardianes ----
    //
    // Los envoltorios de un arbol viven o mueren juntos. En un arbol separado hace de guardian el envoltorio de la raiz (`Wrap::keeps`): su enlace es el otro
    // envoltorio, o el conjunto de los demas, y el de cada uno de ellos es el; el recolector sigue las dos cosas. Sujetar el guardian (un rango, una lista)
    // sujeta su arbol, y el arbol en el que entre despues. El del documento principal es un objeto aparte, siempre vivo. Un unico envoltorio en la raiz no
    // enlaza con nada, y al morir libera el arbol.

    /// Guardian del arbol con esa raiz. Sujetarlo sujeta el arbol.
    pub fn keeper_for(&self, rt: &mut Runtime, root: NodeId) -> Res<Value> {
        if root == self.doc().root() {
            return Ok(self.misc(rt, "docKeeper"));
        }
        self.wrap(rt, root)
    }
    /// Une el envoltorio `w` de `n` al guardian de su arbol.
    fn join_tree(&self, rt: &mut Runtime, n: NodeId, w: Value) -> Res<()> {
        let root = self.tree_root(n);
        if root != n || n == self.doc().root() {
            let k = self.keeper_for(rt, root)?;
            self.join(rt, k, w);
        }
        Ok(())
    }
    /// La entrada del envoltorio `w`; `None` para el guardian del documento.
    fn with_wrap<R>(&self, rt: &Runtime, w: Value, f: impl FnOnce(&mut Wrap) -> R) -> Option<R> {
        let (_, data) = rt.host_data(w)?;
        let (tag, _, idx) = unpack(data);
        let mut s = self.s.borrow_mut();
        s.wraps.get_mut(idx as usize).filter(|x| tag == TAG_NODE && x.data == data).map(f)
    }
    /// Pone el envoltorio `w`, que no guarda a nadie, bajo el guardian `k`. Nada de aqui puede
    /// recoger memoria.
    fn join(&self, rt: &mut Runtime, k: Value, w: Value) {
        // `k` puede seguir enlazado con el arbol que acaba de dejar.
        self.leave(rt, k);
        if k == w || rt.host_link(w) == k {
            return;
        }
        self.leave(rt, w);
        rt.set_host_link(w, k);
        let mut held = rt.host_link(k);
        if held.is_undefined() {
            rt.set_host_link(k, w);
        } else {
            // Con el segundo ya hace falta un conjunto.
            if rt.host_data(held).is_some() {
                let one = std::mem::replace(&mut held, rt.new_host_set(k));
                rt.host_set_insert(held, one);
                rt.set_host_link(k, held);
            }
            rt.host_set_insert(held, w);
        }
        self.with_wrap(rt, k, |x| x.keeps = true);
    }
    /// Si el envoltorio `w` no guarda a nadie, lo quita de su guardian.
    fn leave(&self, rt: &mut Runtime, w: Value) {
        let k = rt.host_link(w);
        if !k.is_object() || self.with_wrap(rt, w, |x| x.keeps) != Some(false) {
            return;
        }
        rt.set_host_link(w, Value::UNDEFINED);
        let held = rt.host_link(k);
        if held == w {
            rt.set_host_link(k, Value::UNDEFINED);
            self.with_wrap(rt, k, |x| x.keeps = false);
        } else {
            rt.host_set_remove(held, w);
        }
    }
    /// Suelta lo que guardaba `w` y lo devuelve, ya sin guardian.
    fn take(&self, rt: &mut Runtime, w: Value) -> Vec<Value> {
        if self.with_wrap(rt, w, |x| std::mem::take(&mut x.keeps)) != Some(true) {
            return Vec::new();
        }
        let held = rt.host_link(w);
        rt.set_host_link(w, Value::UNDEFINED);
        let all = if rt.host_data(held).is_some() { vec![held] } else { rt.host_set_take(held) };
        for &m in &all {
            rt.set_host_link(m, Value::UNDEFINED);
        }
        all
    }
    /// Envoltorios vivos del subarbol (incluido el contenido de plantillas).
    /// Si algun nodo del subarbol esta sujeto por un `MutationRecord`.
    fn pinned_in(&self, top: NodeId) -> bool {
        let s = self.s.borrow();
        if s.pins.is_empty() {
            return false;
        }
        self.doc().any_in_subtree(top, |n| s.pins.contains_key(&n))
    }

    /// Si la ruta de un despacho en curso pasa por el subarbol.
    fn on_route(&self, top: NodeId) -> bool {
        let s = self.s.borrow();
        if s.routes.is_empty() {
            return false;
        }
        let d = self.doc();
        s.routes.iter().any(|route| route.iter().any(|&(t, _)| matches!(t, crate::events::Tgt::Node(n) if d.holds(top, n))))
    }

    fn wrappers_in(&self, rt: &Runtime, top: NodeId) -> Vec<Value> {
        let s = self.s.borrow();
        let mut out = Vec::new();
        self.doc().any_in_subtree(top, |n| {
            if let Some(w) = s.wraps.get(n.index())
                && w.node == Some(n)
                && rt.weak_host_data(w.val).is_some_and(|x| x.1 == w.data)
            {
                out.push(w.val);
            }
            false
        });
        out
    }

    /// Tras mover `node` (con su subarbol) desde un arbol con raiz `old_root`.
    /// Ajusta los guardianes: los envoltorios del subarbol pasan al guardian
    /// de su arbol nuevo.
    pub fn moved(&self, rt: &mut Runtime, node: NodeId, old_root: NodeId) -> Res<()> {
        self.regroup(rt, node, old_root)?;
        debug_assert!(self.well_kept(rt, node), "guardian equivocado tras mover un nodo");
        Ok(())
    }
    fn regroup(&self, rt: &mut Runtime, node: NodeId, old_root: NodeId) -> Res<()> {
        let new_root = self.tree_root(node);
        if new_root == old_root {
            return Ok(());
        }
        // Un arbol que se va entero sigue sujeto a traves del guardian en el que se funde.
        if old_root != node {
            self.hold_moved(rt, node)?;
        }
        let main = self.doc().root();
        // Un arbol separado que entra entero en otro: su raiz pasa al guardian del destino con
        // lo que guardaba. Sin envoltorio en ella no hay ninguno.
        if old_root == node && old_root != main {
            if let Some(w) = self.live_wrapper(rt, node) {
                let dest = self.keeper_for(rt, new_root)?;
                for m in [w].into_iter().chain(self.take(rt, w)) {
                    self.join(rt, dest, m);
                }
            }
            return Ok(());
        }
        // Lo comun es un nodo sin nada debajo: se resuelve sin juntar una lista.
        let alone = self.doc().is_alone(node);
        let (one, many) = if alone { (self.live_wrapper(rt, node), Vec::new()) } else { (None, self.wrappers_in(rt, node)) };
        let ws: &[Value] = if alone { one.as_slice() } else { &many };
        let detached = new_root == node && node != main;
        if ws.is_empty() {
            if detached {
                // Subarbol separado sin envoltorios: nadie lo alcanza desde JS.
                self.s.borrow_mut().pending_free.push(node);
            }
            return Ok(());
        }
        let dest = self.keeper_for(rt, new_root)?;
        for &w in ws {
            self.join(rt, dest, w);
        }
        Ok(())
    }

    /// Para `debug_assert`: cada envoltorio del subarbol de `top` enlaza con el guardian de su
    /// arbol, y los rangos con algo dentro sujetan los arboles de sus extremos.
    fn well_kept(&self, rt: &mut Runtime, top: NodeId) -> bool {
        let main = self.doc().root();
        let kept = self.wrappers_in(rt, top).into_iter().all(|w| {
            let Some(n) = self.node_of(rt, w) else { return false };
            let (root, link) = (self.tree_root(n), rt.host_link(w));
            if root == main {
                link == self.misc(rt, "docKeeper")
            } else if root != n {
                Some(link) == self.live_wrapper(rt, root)
            } else {
                link.is_undefined() || self.with_wrap(rt, w, |x| x.keeps) == Some(true)
            }
        });
        kept && self.ranges_kept(rt, top)
    }

    /// Atiende los avisos de los finalizadores y libera los arboles que ya
    /// nadie alcanza. Solo se llama fuera de cualquier operacion del DOM.
    pub fn collect(&self, rt: &mut Runtime) {
        let mut fin = std::mem::take(&mut *self.fin.borrow_mut());
        fin.objs.append(&mut fin.late);
        let mut unpinned = Vec::new();
        if !fin.objs.is_empty() {
            crate::worker::finalized(self, &fin.objs);
        }
        let mut handles = Vec::new();
        {
            let mut s = self.s.borrow_mut();
            let doc = self.doc();
            for d in fin.wraps {
                let (_, _, idx) = unpack(d);
                if let Some(w) = s.wraps.get_mut(idx as usize)
                    && w.data == d
                {
                    let node = w.node;
                    *w = Wrap { node: None, val: Value::UNDEFINED, data: 0, keeps: false };
                    // El envoltorio de una raiz separada puede ser lo unico que sujetaba su arbol.
                    if let Some(n) = node.filter(|&n| doc.get(n).is_some_and(|x| x.parent().is_none())) {
                        s.pending_free.push(n);
                    }
                }
                s.listeners.remove(&d);
            }
            drop(doc);
            for d in fin.objs {
                match s.objs.remove(d) {
                    Some(o @ crate::obj::ObjData::Area(_)) => {
                        let areas = crate::areas::areas();
                        if let Some(id) = (areas.constructed_sheet)(&o) {
                            self.sh.forget_sheets(&[id]);
                        } else {
                            handles.extend((areas.media_handle_dropped)(&o));
                        }
                    }
                    Some(crate::obj::ObjData::MutationRecord(r)) => {
                        for n in r.nodes() {
                            if let Some(c) = s.pins.get_mut(&n) {
                                *c -= 1;
                                if *c == 0 {
                                    s.pins.remove(&n);
                                    unpinned.push(n);
                                }
                            }
                        }
                    }
                    Some(crate::obj::ObjData::NodeList(crate::obj::NodeListData::Static(items))) => s.holds.forget_list(d, &items),
                    Some(crate::obj::ObjData::Range(_)) => {
                        s.holds.ranges.remove(&d);
                    }
                    _ => {}
                }
                s.listeners.remove(&d);
            }
        }
        for h in handles {
            crate::worker::media_down(self, h, crate::worker::MediaDown::Drop(h));
        }
        for n in unpinned {
            let root = self.tree_root(n);
            self.s.borrow_mut().pending_free.push(root);
        }
        self.free_pending(rt);
        let _ = crate::window_api::release_mqls(self, rt);
    }

    fn free_pending(&self, rt: &mut Runtime) {
        let mut list = std::mem::take(&mut self.s.borrow_mut().pending_free);
        // La misma raiz llega una vez por cada cosa que la suelta: recorrer su arbol, una.
        list.sort_unstable();
        list.dedup();
        if list.is_empty() {
            return;
        }
        let main = self.doc().root();
        for root in list {
            {
                let d = self.doc();
                let Some(node) = d.get(root) else { continue };
                if node.parent().is_some() || root == main || d.is_shadow_root(root) {
                    continue;
                }
            }
            if self.s.borrow().template_of.contains_key(&root) {
                continue;
            }
            // Sin guardian, su envoltorio es el unico: mientras viva, el arbol tambien.
            if self.live_wrapper(rt, root).is_some() {
                continue;
            }
            if self.pinned_in(root) {
                continue;
            }
            // En la ruta de un despacho: se vuelve a mirar en la siguiente recogida.
            if self.on_route(root) {
                self.s.borrow_mut().pending_free.push(root);
                continue;
            }
            // Si quedara algun envoltorio vivo (p. ej. un nodo que el parser
            // volvio a colgar), se le da un guardian en vez de liberar.
            let alive = if self.doc().is_alone(root) { Vec::new() } else { self.wrappers_in(rt, root) };
            if !alive.is_empty() {
                if let Ok(k) = self.keeper_for(rt, root) {
                    for w in alive {
                        // El que venia guardando a otros los trae.
                        self.take(rt, w).into_iter().chain([w]).for_each(|m| self.join(rt, k, m));
                    }
                }
                continue;
            }
            debug_assert!(self.unreferenced(rt, root), "se iba a liberar un arbol que algo vivo cita");
            self.forget_subtree(root);
            self.doc_mut().free_subtree(root);
        }
    }

    /// Borra el estado lateral de un subarbol que se va a liberar.
    fn forget_subtree(&self, root: NodeId) {
        let d = self.doc();
        let mut s = self.s.borrow_mut();
        // La pila solo reserva memoria si el nodo tiene algo debajo.
        let (mut stack, mut first) = (Vec::new(), Some(root));
        while let Some(n) = first.take().or_else(|| stack.pop()) {
            s.node_extra.remove(&n);
            s.docs.remove(&n);
            s.written.remove(&n);
            s.owner_doc.remove(&n);
            self.ce.forget(n);
            self.cv.forget(n);
            self.sh.forget_root(n);
            stack.extend(d.shadow_root(n));
            if let Some(t) = d.element(n).and_then(|e| e.template_contents) {
                s.template_of.remove(&t);
                stack.push(t);
            }
            stack.extend(d.children(n));
        }
    }

    // ---- llamadas a funciones del script ----
    /// Llama a una funcion del script. Las excepciones se informan (evento
    /// `error` y consola) y se devuelven como `Ok(None)`; solo una terminacion
    /// (tiempo agotado, interrupcion) se propaga como `Err`.
    pub fn invoke(&self, rt: &mut Runtime, f: Value, this: Value, args: &[Value]) -> Res<Option<Value>> {
        match rt.call_raw(f, this, args) {
            Ok(v) => Ok(Some(v)),
            Err(e) if self.is_term(e) => {
                self.terminated.set(true);
                Err(e)
            }
            Err(e) => {
                crate::events::report_exception(self, rt, e)?;
                Ok(None)
            }
        }
    }

    pub fn type_error(&self, rt: &mut Runtime, msg: &str) -> Value {
        rt.new_error(ErrorType::TypeError, msg)
    }
    pub fn range_error(&self, rt: &mut Runtime, msg: &str) -> Value {
        rt.new_error(ErrorType::RangeError, msg)
    }
}

/// Recolector de la clase de nodo: avisa al estado (fuera del GC).
pub(crate) fn wrap_finalizer(fin: Rc<RefCell<Finalized>>) -> impl FnMut(u64) + 'static {
    move |d| {
        if let Ok(mut f) = fin.try_borrow_mut() {
            f.wraps.push(d)
        }
    }
}
pub(crate) fn obj_finalizer(fin: Rc<RefCell<Finalized>>) -> impl FnMut(u64) + 'static {
    move |d| {
        if let Ok(mut f) = fin.try_borrow_mut() {
            f.objs.push(d)
        }
    }
}
/// Atajo para devolver `undefined`.
#[doc(hidden)] // interno de rsm-webapi
pub const UNDEF: HostResult = Ok(Value::UNDEFINED);

/// Tipo de nodo DOM (`nodeType`).
pub fn node_type(doc: &Document, n: NodeId) -> u16 {
    match doc.get(n).map(|x| &x.data) {
        Some(NodeData::Element(_)) => 1,
        Some(NodeData::Text(_)) => 3,
        Some(NodeData::ProcessingInstruction { .. }) => 7,
        Some(NodeData::Comment(_)) => 8,
        Some(NodeData::Document) => 9,
        Some(NodeData::Doctype { .. }) => 10,
        Some(NodeData::DocumentFragment) => 11,
        None => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dos ventanas, que pueden compartir runtime, no ponen el mismo numero a dos objetos.
    #[test]
    fn dos_ventanas_no_repiten_numero() {
        let data = || ObjData::DomException { name: "Error".into(), message: String::new(), quota: None };
        let (mut a, mut b) = (Slab::new(), Slab::new());
        assert_ne!(a.insert(data()), b.insert(data()));
    }
}
