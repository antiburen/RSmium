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

/// El titulo es de la entrada en la que se puso: el de antes de una entrada nueva llega delante
/// de ella, y el de despues, detras (comprobado con `Page.getNavigationHistory` de Chrome).
#[test]
fn a_title_stays_with_the_entry_it_was_set_on() {
    let mut t = page();
    for (step, want) in [
        ("document.title = 'a'; history.pushState(null, '', '#1'); document.title = 'b'", "a +#1 b"),
        ("history.pushState(null, '', '#2')", "+#2"),
        ("document.title = 'c'; history.replaceState(null, '', '#3'); document.title = 'd'", "=#3 d"),
        ("onpopstate = () => document.title = 'pop'; onhashchange = () => document.title = 'hc'; location.hash = 'h'", "+#h pop hc"),
        ("onpopstate = onhashchange = null; history.pushState(null, '', '#6'); document.querySelector('title').textContent = 'tf'", "+#6 tf"),
        (
            "document.title = 'g'; history.pushState(null, '', '#7'); document.title = 'h'; history.pushState(null, '', '#8'); document.title = 'i'",
            "g +#7 h +#8 i",
        ),
        ("document.title = 'j'; location.hash = 'k'", "j +#k"),
    ] {
        t.host.entry_log.clear();
        t.js(step);
        t.settle();
        assert_eq!(t.host.entry_log.join(" "), want, "{step}");
    }
}

/// Asignar sobre `navigation` y sobre los nombres de sus interfaces, antes y despues de cargar
/// el modulo, deja la propiedad como en Chrome y no pasa por nada que la pagina haya cambiado.
#[test]
fn assigning_over_the_navigation_names_does_not_go_through_the_page() {
    let mut t = page();
    t.js(TRAPS);
    t.js("var out = '';
        const props = ['navigation', 'NavigationHistoryEntry', 'NavigateEvent', 'Navigation', 'NavigationDestination',
            'NavigationTransition', 'NavigationCurrentEntryChangeEvent', 'NavigationActivation'];
        const flags = n => { const d = gopd(window, n); return ('value' in d ? 'data' : 'accessor') + (d.writable ? ' w' : '') + (d.enumerable ? ' e' : '') + (d.configurable ? ' c' : ''); };
        var go = () => {
            spy();
            // Sin cargar el modulo todavia.
            for (let i = 0; i < 3; i++) window[props[i]] = i;
            // Lo carga uno que no se ha tocado.
            out += typeof NavigationActivation + ';';
            for (let i = 3; i < props.length; i++) window[props[i]] = i;
            for (let i = 0; i < props.length; i++) out += window[props[i]] + ' ' + flags(props[i]) + ';';
        };
        go(); on = false; ''");
    t.settle();
    let want = "function;0 data w e c;1 data w c;2 data w c;3 data w c;4 data w c;5 data w c;6 data w c;7 data w c;";
    assert_eq!(t.js("out"), want);
    assert_eq!(t.js("seen.filter(k => k !== 'Object.prototype.then').join(' ')"), "");
}

/// Como Chrome: interceptada, una navegacion a un fragmento y un recorrido disparan `popstate`
/// pero no `hashchange`; y las URL relativas pasan a resolverse contra la nueva.
#[test]
fn intercepted_navigations_fire_popstate_but_not_hashchange() {
    let mut t = page();
    t.js("var log = '', mode = true;
        onpopstate = () => log += 'p';
        onhashchange = () => log += 'h';
        navigation.onnavigate = e => { if (mode) e.intercept({ handler() { log += 'i'; } }); }; ''");
    for (step, want) in [
        ("location.hash = 'a'", "ip"),
        ("location.replace('#b')", "ip"),
        ("history.pushState(null, '', '#c')", "i"),
        ("navigation.navigate('#d')", "i"),
        ("location.href = '?q'", "i"),
        ("mode = false; location.hash = 'e'", "ph"),
        ("navigation.navigate('#f')", "ph"),
    ] {
        t.js("log = ''");
        t.js(step);
        t.tick(20).settle();
        assert_eq!(t.js("log"), want, "{step}");
    }
    assert_eq!(t.js("document.baseURI"), "https://example.test/dir/page.html?q#f");
    for (intercept, want) in [(true, "ip"), (false, "ph")] {
        t.js(&format!("mode = {intercept}; log = ''"));
        let index = if intercept { 0 } else { 1 };
        let url = if intercept { "https://example.test/dir/page.html" } else { "https://example.test/dir/page.html#a" };
        t.page.restore_same_document(&mut t.host, url, index);
        t.tick(20).settle();
        assert_eq!(t.js("log"), want, "traversal, intercept = {intercept}");
    }
}

/// Con `precommitHandler` nada cambia hasta que cumple; puede cambiar el destino, y `history.state`
/// es el de `pushState`.
#[test]
fn a_precommit_handler_holds_the_change_until_it_settles() {
    let mut t = page();
    t.js("var log = [], go;
        const at = () => (location.hash || '-') + ' ' + navigation.currentEntry.index;
        navigation.onnavigate = e => e.intercept({
            precommitHandler(c) {
                log.push('antes ' + e.navigationType + ' ' + at() + ' ' + (this === e));
                return new Promise(r => go = () => { c.redirect('#r', { history: 'replace' }); r(); });
            },
            handler() { log.push('manejo ' + at() + ' ' + e.navigationType); },
        });
        navigation.onnavigatesuccess = () => log.push('bien');
        history.pushState(7, '', '#p');
        log.push('pedido ' + at()); ''");
    t.settle();
    assert_eq!(t.js("log.join()"), "antes push - 0 true,pedido - 0");
    t.js("log = []; go(); ''");
    t.settle();
    assert_eq!(t.js("log.join() + ' ' + history.state"), "manejo #r 0 replace,bien 7");
}

/// `navigateerror` dice donde fallo, como Chrome: un `Error`, donde se creo; el abandono, la
/// linea en marcha; un `DOMException` o un valor, el documento sin linea y el primero sin texto.
#[test]
fn navigate_errors_say_where_they_happened() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><meta charset=utf-8><body><script>
        var log = [], value;
        navigation.onnavigateerror = e => log.push(e.message + '|' + (e.filename === location.href.split('#')[0]) + '|' + (e.lineno > 0 && e.colno > 0));
        const no = () => {};
        const rechaza = v => {
            navigation.onnavigate = e => e.intercept({ precommitHandler() { return Promise.reject(v()); } });
            navigation.navigate('#x').finished.catch(no);
        };
        const error = () => new TypeError('a message');
        const cancela = () => {
            navigation.onnavigate = e => e.preventDefault();
            navigation.navigate('#y').finished.catch(no);
        };
        </script>",
    );
    for call in ["rechaza(error)", "rechaza(() => new DOMException('m', 'NetworkError'))", "rechaza(() => 5)", "rechaza(() => ({}))", "cancela()"] {
        t.js(&format!("{call}; ''"));
        t.settle();
    }
    assert_eq!(
        t.js("log.join() + ' ' + (location.hash || '-')"),
        "Uncaught TypeError: a message|true|true,Uncaught |true|false,Uncaught 5|true|false,Uncaught #<Object>|true|false,Uncaught |true|true -"
    );
}

/// `window.stop()` abandona la navegacion anunciada, interceptada o no, como Chrome: dentro de
/// `navigate` la deja cancelada, y lo pedido a otro documento y aun sin salir no sale.
#[test]
fn window_stop_abandons_the_navigation_in_progress() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><meta charset=utf-8><body><script>
        var log = [], signal;
        const no = () => {};
        const say = s => log.push(s + (location.hash || '-'));
        navigation.addEventListener('navigate', e => { signal = e.signal; });
        navigation.onnavigateerror = e => say(e.error.name + (navigation.transition === null ? '' : '*'));
        navigation.onnavigatesuccess = () => say('ok');
        const never = () => new Promise(no);
        const go = (url, options, before) => {
            navigation.onnavigate = e => { before && before(); options && e.intercept(options); };
            const r = navigation.navigate(url);
            r.committed.then(() => say('c'), () => say('C'));
            r.finished.catch(() => say('F'));
        };
        </script>",
    );
    for call in ["go('#a', {handler: never}); stop()", "go('#b', {precommitHandler: never}); stop()", "stop()"] {
        t.js(&format!("{call}; ''"));
        t.settle();
    }
    assert_eq!(t.js("log.join()"), "AbortError*#a,c#a,F#a,AbortError*#a,C#a,F#a");
    t.js("log = []; var dp; go('?c', null, () => stop()); navigation.onnavigate = null; location.href = '?d'; stop(); ''");
    t.settle();
    assert_eq!(t.js("log.join() + ' ' + signal.aborted"), "AbortError#a,AbortError#a,C#a,F#a true");
    assert!(t.host.navigations.is_empty(), "{:?}", t.host.navigations.iter().map(|n| &n.url).collect::<Vec<_>>());
}
