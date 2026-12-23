//! `navigation.js` se carga cuando la pagina ya ha corrido: ni usa nada que ella pueda cambiar
//! ni deja que elija los objetos con los que trabaja.
#![forbid(unsafe_code)]

mod common;
use common::*;

/// La lista amplia de chivatos (la misma que usan los scripts internos en `l6-permisos-api`).
const TRAPS: &str = include_str!("common/traps.js");

fn page() -> Test {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><meta charset=utf-8><body>");
    t
}

/// La pagina cambia de que heredan las interfaces: los eventos y las entradas que crea el
/// navegador siguen siendo suyos y no van a parar a otro objeto.
#[test]
fn the_page_cannot_choose_what_the_browser_creates() {
    let mut t = page();
    t.js("var calls = 0, got = '', leaked = '';
        navigation.entries();
        function Evil() { calls++; return window; }
        for (const C of [Navigation, NavigationHistoryEntry, NavigateEvent, NavigationCurrentEntryChangeEvent]) Object.setPrototypeOf(C, Evil);
        for (const ty of ['navigate', 'dispose', 'currententrychange']) window.addEventListener(ty, e => leaked += ty + ' ');
        navigation.onnavigate = e => { got += (e instanceof NavigateEvent) && e.isTrusted ? 'n' : 'x'; };
        navigation.oncurrententrychange = e => { got += (e instanceof NavigationCurrentEntryChangeEvent) && e.from instanceof NavigationHistoryEntry ? 'c' : 'x'; };
        navigation.currentEntry.ondispose = e => got += 'd';
        history.replaceState(null, '', '#a');
        history.pushState(null, '', '#b');
        navigation.updateCurrentEntry({ state: 1 }); ''");
    t.settle();
    assert_eq!(t.js("calls + '|' + got + '|' + leaked + '|' + (navigation.currentEntry instanceof NavigationHistoryEntry)"), "0|ncdncc||true");
}

/// Ni los setters de `Array.prototype` ni su iterador ven las listas internas.
#[test]
fn internal_lists_are_not_seen_by_the_page() {
    let mut t = page();
    t.js("var hits = 0, done = '', it = Array.prototype[Symbol.iterator], dp = Object.defineProperty, then = Promise.prototype.then;
        for (let i = 0; i < 8; i++) dp(Array.prototype, i, { __proto__: null, configurable: true, get() { hits++; }, set(v) { hits++; } });
        Array.prototype[Symbol.iterator] = function () { hits++; return it.call(this); };
        navigation.onnavigate = e => e.intercept({ handler() {} });
        then.call(navigation.navigate('#a', { state: 2 }).finished, () => {
            navigation.onnavigate = null;
            history.pushState(null, '', '#b');
            history.replaceState(null, '', '#c');
            navigation.updateCurrentEntry({ state: 1 });
            done = '';
            const all = navigation.entries();
            for (let i = 0; i < all.length; i++) done += all[i].url.slice(-1) + all[i].index;
        }); ''");
    t.settle();
    assert_eq!(t.js("hits + ' ' + done"), "0 l0a1c2");
}

/// Con todo lo de fabrica cambiado (los mismos chivatos que las demas pruebas de scripts
/// internos), navegar, interceptar y recorrer las entradas no llama a nada de la pagina.
#[test]
fn nothing_in_navigation_goes_through_the_page() {
    let mut t = page();
    t.js(TRAPS);
    t.js("var log = '', P_then = Promise.prototype.then, listen = EventTarget.prototype.addEventListener;
        var then = (p, f) => { on = false; Ap(P_then, p, [f, e => { log += 'E' + e; }]); on = true; };
        var go = () => {
            spy();
            // Poner mas chivatos no es usarlos.
            on = false;
            trap(Map.prototype, 'Map'); trap(AbortController.prototype, 'AbortController'); trap(FormData.prototype, 'FormData');
            trap(window, 'window', ['Event', 'ErrorEvent', 'EventTarget', 'AbortController', 'FormData', 'DOMException']);
            on = true;
            navigation.onnavigate = e => { log += e.navigationType[0]; e.intercept({ handler() { log += 'h'; } }); };
            navigation.oncurrententrychange = () => { log += 'c'; };
            navigation.onnavigatesuccess = () => { log += 's'; };
            const r = navigation.navigate('#a', { state: 1, info: 2 });
            then(r.finished, () => { log += 'f'; navigation.onnavigate = null; history.pushState(null, '', '#b'); navigation.updateCurrentEntry({ state: 3 }); log += navigation.currentEntry.getState() + navigation.currentEntry.index; then(navigation.navigate('http://[', {}).committed, () => {}); });
        };
        go(); ''");
    for _ in 0..5 {
        t.tick(20).settle();
    }
    t.js("on = false; ''");
    let log = t.js("log");
    assert!(log.starts_with("pchs") && log.contains("fcc5"), "{log}");
    assert_eq!(t.js("seen.filter(k => k !== 'Object.prototype.then').join(' ')"), "");
}
