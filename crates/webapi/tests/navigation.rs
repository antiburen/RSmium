//! Navigation API: la forma de `navigation`, las entradas, `navigate` e `intercept()`, los
//! estados y lo que dice el navegador del historial.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::*;
use std::cell::Cell;
use std::rc::Rc;

/// Deja correr las tareas y las microtareas pendientes.
fn settle(w: &mut Window) {
    w.run_tasks(20);
}

fn entry(key: &str, url: &str, same_document: bool) -> HistoryEntry {
    HistoryEntry { key: key.into(), id: format!("id-{key}"), url: url.into(), same_document, state: Vec::new() }
}

/// Ventana a la que el navegador cuenta `list` del historial.
fn window_listed(list: HistoryList) -> (Window, Rc<Shared>) {
    let shared = Rc::new(Shared { seed: Cell::new(0x9e3779b97f4a7c15), ..Default::default() });
    *shared.history_list.borrow_mut() = Some(list);
    let opts = WindowOptions { url: "https://example.test/dir/page.html".into(), ..Default::default() };
    window_with_shared("<!DOCTYPE html><title>t</title><body></body>", opts, shared)
}

fn three() -> HistoryList {
    HistoryList {
        entries: vec![
            entry("a", "https://example.test/a", false),
            entry("b", "https://example.test/dir/page.html", true),
            entry("c", "https://example.test/c", false),
        ],
        current: 1,
        position: 4,
        length: 6,
        ..Default::default()
    }
}

#[test]
fn shape_and_brand_checks() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const d = Object.getOwnPropertyDescriptor(window, 'navigation');
        eq(typeof d.get, 'function'); eq(typeof d.set, 'function'); eq(d.enumerable, true); eq(d.configurable, true);
        eq(navigation, navigation); eq(Object.prototype.toString.call(navigation), '[object Navigation]');
        eq(navigation instanceof Navigation, true); eq(navigation instanceof EventTarget, true);
        for (const C of [Navigation, NavigationHistoryEntry, NavigationDestination, NavigationTransition, NavigationActivation]) throws(() => new C(), 'TypeError', C.name);
        throws(() => new NavigateEvent('navigate'), 'TypeError');
        throws(() => new NavigateEvent('navigate', {}), 'TypeError');
        throws(() => new NavigationCurrentEntryChangeEvent('currententrychange', {}), 'TypeError');
        throws(() => Navigation.prototype.entries.call({}), 'TypeError');
        eq(Object.keys(Navigation.prototype).includes('navigate'), true);
        eq(navigation.entries().length, 1); eq(navigation.currentEntry.index, 0); eq(navigation.currentEntry.url, location.href);
        eq(navigation.currentEntry.key.length, 36); eq(navigation.currentEntry.sameDocument, true);
        eq(navigation.currentEntry.getState(), undefined);
        eq(navigation.canGoBack, false); eq(navigation.canGoForward, false); eq(navigation.transition, null);
        eq(navigation.entries() !== navigation.entries(), true); eq(navigation.entries()[0], navigation.currentEntry);
        const e = new NavigateEvent('navigate', { destination: null === 1 ? 0 : (() => { let x; navigation.onnavigate = ev => { x = ev.destination; ev.preventDefault(); }; location.hash = 'x'; navigation.onnavigate = null; return x; })(), signal: new AbortController().signal });
        eq(e.canIntercept, false); throws(() => e.intercept(), 'SecurityError', 'sintetico'); eq(location.hash, '');
        "#,
    );
}

#[test]
fn push_and_replace_keep_entries_and_fire_events() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        window.log = [];
        const first = navigation.currentEntry;
        navigation.addEventListener('currententrychange', e => log.push('change:' + e.navigationType + ':' + (e.from === first)));
        navigation.onnavigate = e => log.push('navigate:' + e.navigationType + ':' + e.destination.sameDocument + ':' + e.canIntercept + ':' + e.userInitiated);
        history.pushState({ n: 1 }, '', '?one');
        eq(navigation.entries().length, 2); eq(navigation.currentEntry.index, 1); eq(navigation.canGoBack, true);
        eq(navigation.currentEntry.url, location.href); eq(navigation.entries()[0], first);
        const second = navigation.currentEntry;
        second.ondispose = () => log.push('dispose');
        history.replaceState({ n: 2 }, '', '?two');
        eq(navigation.entries().length, 2);
        eq(navigation.currentEntry !== second, true); eq(navigation.currentEntry.key, second.key);
        eq(navigation.currentEntry.id !== second.id, true); eq(second.index, -1);
        eq(navigation.currentEntry.getState(), undefined); eq(history.state.n, 2);
        eq(history.length, 2);
        "#,
    );
    settle(&mut w);
    let log = js(&mut w, "log.join(' ')");
    assert_eq!(log, "navigate:push:true:true:false change:push:true navigate:replace:true:true:false change:replace:false dispose");
    let updates = sh.history_updates.borrow();
    assert_eq!(updates.len(), 2);
    assert!(!updates[0].replace && updates[1].replace && updates[0].key == updates[1].key && updates[0].id != updates[1].id);
    assert!(!updates[1].history_state.is_empty() && updates[1].state.is_empty() && !updates[1].scroll);
}

#[test]
fn navigation_state_is_cloned_and_capped() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        window.n = 0;
        navigation.oncurrententrychange = e => { n++; eq(e.navigationType, null); };
        navigation.updateCurrentEntry({ state: { list: [1, 2], at: new Date(0) } });
        const a = navigation.currentEntry.getState(), b = navigation.currentEntry.getState();
        eq(a !== b, true); eq(a.list[1], 2); eq(a.at.getTime(), 0); eq(n, 1);
        throws(() => navigation.updateCurrentEntry(), 'TypeError');
        throws(() => navigation.updateCurrentEntry({}), 'TypeError');
        throws(() => navigation.updateCurrentEntry({ state: () => 1 }), 'DataCloneError');
        throws(() => navigation.updateCurrentEntry({ state: new Uint8Array(1 << 21) }), 'DataCloneError', 'tope');
        throws(() => history.pushState(new Uint8Array(1 << 21), ''), 'DataCloneError', 'tope de history.state');
        eq(navigation.currentEntry.getState().list.length, 2); eq(navigation.entries().length, 1);
        "#,
    );
    let updates = sh.history_updates.borrow();
    assert!(updates.len() == 1 && updates[0].replace && !updates[0].state.is_empty());
}

#[test]
fn intercept_commits_in_the_document_and_orders_events_like_the_spec() {
    let (mut w, sh) = window();
    // Antes de la carga, `navigate` sustituye la entrada.
    check(&mut w, "navigation.navigate('#antes'); eq(navigation.entries().length, 1);");
    w.fire_load();
    settle(&mut w);
    sh.history_updates.borrow_mut().clear();
    check(
        &mut w,
        r#"
        window.log = [];
        const note = s => log.push(s + (navigation.transition ? '+t' : ''));
        const start = navigation.currentEntry;
        navigation.addEventListener('navigate', e => {
          note('navigate:' + location.hash);
          e.intercept({ handler() { note('handler:' + location.hash); } });
          throws(() => e.intercept({ focusReset: 'no' }), 'TypeError');
        });
        navigation.addEventListener('currententrychange', () => note('change'));
        navigation.addEventListener('navigatesuccess', () => note('success'));
        addEventListener('hashchange', () => note('hashchange'));
        const r = navigation.navigate('#1', { state: { a: 1 }, info: 'x' });
        r.committed.then(e => { note('committed'); eq(e, navigation.currentEntry); });
        r.finished.then(() => note('finished'));
        Promise.resolve().then(() => note('micro'));
        eq(navigation.currentEntry.getState().a, 1);
        eq(navigation.transition.navigationType, 'push'); eq(navigation.transition.from, start);
        "#,
    );
    settle(&mut w);
    assert_eq!(js(&mut w, "log.join(' ')"), "navigate:#antes change+t handler:#1+t success+t committed micro finished");
    assert_eq!(sh.navigations.borrow().len(), 0);
    let updates = sh.history_updates.borrow();
    assert!(updates.len() == 1 && !updates[0].replace && !updates[0].scroll);
    drop(updates);
    let commands = sh.history_commands.borrow();
    assert!(commands.contains(&HistoryCommand::Scroll(HistoryScroll::Fragment)), "{commands:?}");
}

#[test]
fn cross_document_navigations_can_be_cancelled_or_taken_over() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        window.log = [];
        navigation.onnavigate = e => {
          log.push(e.destination.url.slice(8) + ':' + e.canIntercept + ':' + e.destination.sameDocument);
          if (e.destination.url.includes('stop')) e.preventDefault();
          if (e.destination.url.includes('mine')) e.intercept();
          if (!e.canIntercept) throws(() => e.intercept(), 'SecurityError');
        };
        location.href = '/stop';
        location.href = '/mine';
        eq(location.pathname, '/mine');
        location.assign('/go');
        location.href = 'https://other.test/away';
        "#,
    );
    let sent: Vec<String> = sh.navigations.borrow().iter().map(|n| n.url.clone()).collect();
    assert_eq!(sent, ["https://example.test/go", "https://other.test/away"]);
    assert_eq!(js(&mut w, "log.join(' ')"), "example.test/stop:true:false example.test/mine:true:false example.test/go:true:false other.test/away:false:false");
}

#[test]
fn failed_handler_reports_navigateerror_and_a_new_navigation_aborts_the_previous() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        window.log = [];
        let fail = true;
        navigation.onnavigate = e => {
          e.signal.onabort = () => log.push('abort:' + e.destination.url.slice(-2) + ':' + e.signal.reason.name);
          e.intercept({ handler: () => fail ? Promise.reject(new TypeError('boom')) : new Promise(() => {}) });
        };
        navigation.onnavigateerror = e => log.push('error:' + e.message);
        navigation.navigate('#a').finished.catch(e => log.push('finished:' + e.name));
        "#,
    );
    settle(&mut w);
    assert_eq!(js(&mut w, "log.join(' ')"), "abort:#a:TypeError error:Uncaught TypeError: boom finished:TypeError");
    check(
        &mut w,
        r#"
        log.length = 0;
        fail = false;
        navigation.onnavigate = e => e.intercept({ handler: () => new Promise(() => {}) });
        const r = navigation.navigate('#b');
        r.finished.catch(e => log.push('b:' + e.name));
        navigation.navigate('#c');
        "#,
    );
    settle(&mut w);
    // Como Chrome, el abandono no lleva texto (el error va en `e.error`).
    assert_eq!(js(&mut w, "log.join(' ')"), "error:Uncaught  b:AbortError");
}

#[test]
fn the_browser_list_gives_entries_length_and_state() {
    let list = HistoryList { from: Some(entry("a", "https://example.test/a", false)), kind: 0, ..three() };
    let (mut w, sh) = window_listed(list);
    check(
        &mut w,
        r#"
        eq(history.length, 6);
        eq(navigation.entries().map(e => e.key).join(), 'a,b,c'); eq(navigation.currentEntry.key, 'b'); eq(navigation.currentEntry.index, 1);
        eq(navigation.entries()[0].sameDocument, false); eq(navigation.canGoBack, true); eq(navigation.canGoForward, true);
        eq(navigation.activation.navigationType, 'push'); eq(navigation.activation.entry, navigation.currentEntry);
        eq(navigation.activation.from, navigation.entries()[0]);
        history.pushState(null, '', '?next');
        eq(history.length, 6, 'las de delante desaparecen'); eq(navigation.entries().length, 3); eq(navigation.canGoForward, false);
        window.results = [];
        navigation.traverseTo('nope').committed.catch(e => results.push(e.name));
        navigation.forward().committed.catch(e => results.push(e.name));
        navigation.back({ info: 1 });
        "#,
    );
    settle(&mut w);
    assert_eq!(js(&mut w, "results.join()"), "InvalidStateError,InvalidStateError");
    assert!(sh.history_commands.borrow().contains(&HistoryCommand::Traverse { key: "b".into() }));
}

/// Lo mismo que hace Chrome: ir a un fragmento dispara `popstate` al momento y `hashchange`
/// despues; `pushState` no es un cambio de fragmento.
#[test]
fn fragment_navigations_fire_popstate_and_push_state_is_not_a_hash_change() {
    let (mut w, _) = window_listed(three());
    check(
        &mut w,
        r#"
        window.log = [];
        navigation.addEventListener('navigate', e => log.push('navigate:' + e.hashChange));
        navigation.addEventListener('currententrychange', () => log.push('change'));
        addEventListener('popstate', e => log.push('popstate:' + e.state));
        addEventListener('hashchange', () => log.push('hashchange'));
        history.pushState(1, '', '#pushed');
        location.hash = 'h';
        log.push('now');
        const on = Object.getOwnPropertyDescriptor(Navigation.prototype, 'onnavigate');
        eq(on.get.name, 'get onnavigate'); eq(on.set.name, 'set onnavigate');
        for (const C of [NavigationActivation, NavigationDestination, NavigationTransition]) { eq(C.length, 0, C.name); throws(() => new C(), 'TypeError'); }
        "#,
    );
    settle(&mut w);
    assert_eq!(js(&mut w, "log.join(' ')"), "navigate:false change navigate:true change popstate:null now hashchange");
}

#[test]
fn traversals_announce_before_moving_and_can_be_cancelled_or_intercepted() {
    let (mut w, sh) = window_listed(three());
    check(
        &mut w,
        r#"
        window.log = [];
        window.stop = true;
        navigation.addEventListener('navigate', e => {
          if (e.navigationType !== 'traverse') return;
          log.push('navigate:' + e.navigationType + ':' + e.destination.key + ':' + e.userInitiated + ':' + e.cancelable + ':' + location.search);
          if (stop) e.preventDefault(); else e.intercept({ handler() { log.push('handler:' + location.search); } });
        });
        navigation.addEventListener('currententrychange', () => log.push('change:' + location.search));
        addEventListener('popstate', e => log.push('popstate:' + e.state));
        history.pushState(1, '', '?x');
        "#,
    );
    // Lo que el navegador contesta a un `history.back()`: la entrada `b` otra vez.
    let back = HistoryList {
        entries: vec![entry("a", "https://example.test/a", false), entry("b", "https://example.test/dir/page.html", true)],
        current: 1,
        position: 4,
        length: 6,
        ..Default::default()
    };
    let url = "https://example.test/dir/page.html";
    assert_eq!(w.history_traverse_announce(url, 0, Some(&back), true, true), NavigateOutcome::Cancel);
    assert_eq!(js(&mut w, "location.search + navigation.currentEntry.index"), "?x2");
    assert!(sh.history_commands.borrow().contains(&HistoryCommand::CancelTraverse { key: "b".into() }));
    js(&mut w, "stop = false; log.length = 0;");
    assert_eq!(w.history_traverse_announce(url, 0, Some(&back), false, true), NavigateOutcome::Intercept);
    w.history_traversed(url, 0, Some(back));
    settle(&mut w);
    assert_eq!(js(&mut w, "log.join(' ')"), "navigate:traverse:b:false:true:?x change: handler: popstate:null");
    assert!(sh.history_commands.borrow().contains(&HistoryCommand::Scroll(HistoryScroll::Restore)));
}

#[test]
fn opaque_origins_and_frames_see_no_more_than_their_entry() {
    let (mut w, _) = window_with("<!DOCTYPE html><body></body>", WindowOptions { url: "data:text/html,x".into(), ..Default::default() });
    check(
        &mut w,
        r#"
        eq(navigation.entries().length, 0); eq(navigation.currentEntry, null); eq(navigation.activation, null);
        eq(navigation.canGoBack, false); eq(navigation.canGoForward, false);
        window.fired = 0; navigation.onnavigate = () => fired++;
        location.hash = 'a'; history.pushState(null, ''); eq(fired, 0);
        throws(() => navigation.updateCurrentEntry({ state: 1 }), 'InvalidStateError');
        "#,
    );
    let (mut w, _) = window_with("<!DOCTYPE html><body></body>", WindowOptions { url: "https://example.test/f".into(), frame_depth: 1, ..Default::default() });
    check(
        &mut w,
        r#"
        history.pushState(null, '', '?a'); history.pushState(null, '', '?b');
        eq(navigation.entries().length, 1); eq(navigation.canGoBack, false); eq(navigation.currentEntry.url, location.href);
        "#,
    );
}

/// Lo que la pagina cambie en los objetos del lenguaje no llega al modulo, que se evalua despues.
#[test]
fn page_patches_do_not_reach_the_late_module() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const P = Promise, then = P.prototype.then;
        window.Promise = function () { throw new Error('parche'); };
        P.prototype.then = () => { throw new Error('parche'); };
        Map.prototype.get = () => { throw new Error('parche'); };
        window.EventTarget = window.Event = window.AbortController = null;
        Object.prototype.__defineGetter__('then', function () { return undefined; });
        eq(navigation.entries().length, 1);
        navigation.onnavigate = e => e.intercept({ handler() {} });
        window.done = false;
        navigation.navigate('#p');
        navigation.addEventListener('navigatesuccess', () => { done = true; });
        "#,
    );
    settle(&mut w);
    assert_eq!(js(&mut w, "done + location.hash"), "true#p");
}
