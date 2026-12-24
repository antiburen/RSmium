//! Casillas de un anfitrion: lo que guarda sin retenerlo lo decide el en cada recoleccion completa, a la vez
//! que el script, tambien en ciclos entre los dos.
#![forbid(unsafe_code)]

mod common;
use common::{ev_in, runtime};
use rsm_js::{Embedder, Runtime, Slot, Value};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Default)]
struct State {
    /// Si el script alcanza la primera, la segunda vive.
    edges: Vec<(Slot, Slot)>,
    busy: bool,
    gone: bool,
    swept: u32,
}

struct Host(Rc<RefCell<State>>);

impl Embedder for Host {
    fn begin(&mut self) -> bool {
        !self.0.borrow().busy
    }

    fn trace(&mut self, marked: &dyn Fn(Slot) -> bool, keep: &mut Vec<Slot>) {
        keep.extend(self.0.borrow().edges.iter().filter(|e| marked(e.0)).map(|e| e.1));
    }

    fn sweep(&mut self, _: &dyn Fn(Slot) -> bool, _: &mut Vec<Slot>) {
        self.0.borrow_mut().swept += 1;
    }

    fn gone(&self) -> bool {
        self.0.borrow().gone
    }
}

/// El valor de `globalThis[name]`, que deja de estarlo.
fn take(rt: &mut Runtime, name: &str) -> Value {
    let g = rt.global_object();
    let v = rt.get_property(g, name).expect("global");
    assert!(v.is_object(), "{name}");
    rt.set_property(g, name, Value::UNDEFINED).expect("quitar");
    v
}

/// Un runtime con un anfitrion registrado y los objetos de `objects`.
fn setup(objects: &str) -> (Runtime, rsm_js::EmbedderId, Rc<RefCell<State>>) {
    let mut rt = runtime();
    let state = Rc::new(RefCell::new(State::default()));
    let id = rt.add_embedder(Box::new(Host(state.clone())));
    ev_in(&mut rt, objects);
    (rt, id, state)
}

#[test]
fn a_slot_nothing_reaches_is_released_and_never_yields_another_value() {
    let (mut rt, id, state) = setup("var a = {n: 1}; var b = {n: 2}");
    let va = take(&mut rt, "a");
    let a = rt.embed(id, va);
    let g = rt.global_object();
    let vb = rt.get_property(g, "b").expect("b");
    let b = rt.embed(id, vb);
    assert_eq!(rt.embedded_count(), 2);
    rt.collect_garbage();
    assert_eq!(rt.embedded(a), None);
    assert!(rt.embedded(b).is_some(), "el script lo alcanza");
    // Con el recolector en cada punto seguro hay mas recogidas: se cuentan al menos.
    assert_eq!(rt.embedded_count(), 1);
    assert!(state.borrow().swept >= 1);
    // El hueco se reutiliza, pero la casilla vieja no vale.
    let o = rt.object();
    let c = rt.embed(id, o);
    assert_ne!(a, c);
    assert_eq!(rt.embedded(a), None);
}

#[test]
fn the_host_retains_from_what_the_script_reaches_and_cycles_fall() {
    let (mut rt, id, state) = setup("var root = {}; var x = {}; var y = {}; var p = {}; var q = {}; p.q = q; q.p = p");
    let g = rt.global_object();
    let root_v = rt.get_property(g, "root").expect("root");
    let root = rt.embed(id, root_v);
    let (xv, yv) = (take(&mut rt, "x"), take(&mut rt, "y"));
    let (x, y) = (rt.embed(id, xv), rt.embed(id, yv));
    let (pv, qv) = (take(&mut rt, "p"), take(&mut rt, "q"));
    let (p, q) = (rt.embed(id, pv), rt.embed(id, qv));
    // root -> x -> y; p y q solo se retienen entre ellos.
    state.borrow_mut().edges = vec![(x, y), (root, x), (p, q), (q, p)];
    rt.collect_garbage();
    assert!(rt.embedded(x).is_some() && rt.embedded(y).is_some());
    assert_eq!((rt.embedded(p), rt.embedded(q)), (None, None));
}

#[test]
fn weak_collections_are_resolved_after_the_host_has_spoken() {
    let (mut rt, id, state) = setup(
        "var holder = {}; var kept = {n: 1}; var lost = {n: 2}; var wk = new WeakRef(kept), wl = new WeakRef(lost); var m = new WeakMap([[kept, {v: 'val'}]])",
    );
    let g = rt.global_object();
    let h = rt.get_property(g, "holder").expect("holder");
    let holder = rt.embed(id, h);
    let kv = take(&mut rt, "kept");
    let kept = rt.embed(id, kv);
    let lv = take(&mut rt, "lost");
    rt.embed(id, lv);
    state.borrow_mut().edges = vec![(holder, kept)];
    // Fin del trabajo: `WeakRef` deja de retener sus objetivos.
    rt.run_microtasks().expect("trabajos");
    rt.collect_garbage();
    let r = ev_in(&mut rt, "[wk.deref()?.n, wl.deref(), m.get(wk.deref())?.v].join()");
    assert_eq!(r, "1,,val");
}

#[test]
fn a_host_that_cannot_look_keeps_everything_and_a_gone_one_releases_it() {
    let (mut rt, id, state) = setup("var a = {}");
    let va = take(&mut rt, "a");
    let a = rt.embed(id, va);
    state.borrow_mut().busy = true;
    let swept = state.borrow().swept;
    rt.collect_garbage();
    assert!(rt.embedded(a).is_some());
    assert_eq!(state.borrow().swept, swept);
    state.borrow_mut().gone = true;
    rt.collect_garbage();
    assert_eq!((rt.embedded(a), rt.embedded_count()), (None, 0));
}
