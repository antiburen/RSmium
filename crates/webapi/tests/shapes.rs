//! La forma que Chrome 159 da a lo que ya existe: `console`, los iteradores de las colecciones,
//! `@@unscopables`, `Element.part`, los descriptores y `length` de la IDL y lo que solo hay en
//! contexto seguro.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::WindowOptions;

#[test]
fn console_keeps_its_methods_on_the_object_itself() {
    let (mut w, shared) = window();
    check(
        &mut w,
        r#"
        eq(Object.keys(console).join(), 'debug,error,info,log,warn,dir,dirxml,table,trace,group,groupCollapsed,groupEnd,clear,count,countReset,assert,profile,profileEnd,time,timeLog,timeEnd,timeStamp,context,createTask');
        const p = Object.getPrototypeOf(console);
        eq(Object.getOwnPropertyNames(p).length, 0); eq(Object.getOwnPropertySymbols(p).length, 0);
        eq(Object.getPrototypeOf(p), Object.prototype);
        eq(String(console), '[object console]'); eq(typeof Console, 'undefined');
        eq(String(console.log), 'function log() { [native code] }'); eq(console.log.length, 0);
        const d = Object.getOwnPropertyDescriptor(console, 'log');
        assert(d.writable && d.enumerable && d.configurable);
        const g = Object.getOwnPropertyDescriptor(window, 'console');
        assert(g.value === console && g.writable && !g.enumerable && g.configurable);
        const tag = Object.getOwnPropertyDescriptor(console, Symbol.toStringTag);
        assert(tag.value === 'console' && !tag.writable && !tag.enumerable && tag.configurable);
        const ctx = console.context('parte');
        eq(Object.keys(ctx).join(), 'dir,dirxml,table,groupEnd,clear,count,countReset,profile,profileEnd,debug,error,info,log,warn,trace,group,groupCollapsed,time,timeLog,timeEnd,timeStamp,assert');
        eq(console.context.length, 1);
        // Sin herramientas de desarrollo no hacen nada, pero se pueden llamar.
        for (const n of ['profile', 'profileEnd', 'timeStamp']) { eq(console[n]('marca'), undefined, n); eq(console[n].name, n); eq(console[n].length, 0); eq(ctx[n](), undefined); }
        ctx.log('desde el contexto');
        "#,
    );
    assert!(shared.console.borrow().iter().any(|c| c.1 == "desde el contexto"));
}

#[test]
fn a_console_task_runs_what_it_is_given() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const t = console.createTask('pintar');
        eq(console.createTask.length, 0);
        eq(t.run(function () { 'use strict'; eq(this, undefined); return 7; }), 7);
        throws(() => t.run(() => { throw new RangeError('x'); }), 'RangeError');
        eq(String(t.run), 'function run() { [native code] }');
        for (const bad of [() => console.createTask(), () => console.createTask(''), () => console.createTask(1)]) {
            let m = ''; try { bad(); } catch (e) { m = e.constructor.name + ': ' + e.message; }
            eq(m, 'Error: First argument must be a non-empty string.');
        }
        let m = ''; try { t.run(); } catch (e) { m = e.message; }
        eq(m, 'First argument must be a function.');
        throws(() => t.run.call({}, () => 1), 'TypeError');
        eq(t.run.call(console.createTask('otra'), () => 5), 5);
        eq(Object.keys(t).join(), 'run');
        "#,
    );
}

/// Dar forma a lo que hay no puede costarle memoria a quien no lo usa: abrir una ventana no
/// construye estas interfaces.
#[test]
fn shaping_builds_no_interface_when_a_window_opens() {
    let (mut w, _) = window();
    let rt = w.runtime();
    let global = rt.global_object();
    for name in ["HTMLFormElement", "HTMLSelectElement", "HTMLAllCollection", "CSSKeyframesRule", "SourceBufferList", "TouchList", "DocumentType"] {
        assert!(rt.unbuilt_class(global, name).is_some(), "{name}");
    }
    // Ni `console`: es una propiedad de datos que nadie ha leido todavia.
    assert!(rt.own_data_property(global, "console").is_none());
    js(&mut w, "console");
    assert!(w.runtime().own_data_property(global, "console").is_some());
}

/// Y en un marco en blanco cada cosa es la de su realm.
#[test]
fn a_blank_frame_takes_the_same_shape() {
    let (mut w, shared) = window();
    check(
        &mut w,
        r#"
        const f = document.body.appendChild(document.createElement('iframe')), v = f.contentWindow;
        assert(v.console !== console); assert(v.console === v.console);
        eq(Object.keys(v.console).length, 24);
        const values = v.Array.prototype.values;
        assert(v.HTMLFormElement.prototype[Symbol.iterator] === values && values !== [].values);
        eq(Object.keys(v.Element.prototype[Symbol.unscopables]).length, 8);
        v.console.log('desde el marco');
        "#,
    );
    assert!(shared.console.borrow().iter().any(|c| c.1 == "desde el marco"));
}

#[test]
fn console_is_made_whole_under_gc_stress() {
    let (mut w, _) = window();
    w.runtime().set_gc_stress(true);
    check(
        &mut w,
        r#"
        eq(console.createTask('a').run(() => 1), 1);
        eq(Object.keys(console.context()).length, 22);
        for (const k of Object.keys(console)) eq(typeof console[k], 'function', k);
        "#,
    );
}

#[test]
fn collections_are_iterable_with_the_array_iterator() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const values = [][Symbol.iterator];
        for (const C of [HTMLFormElement, HTMLSelectElement, HTMLAllCollection, CSSKeyframesRule, SourceBufferList, TouchList, DataTransferItemList]) {
            const d = Object.getOwnPropertyDescriptor(C.prototype, Symbol.iterator);
            assert(d && d.value === values && d.writable && !d.enumerable && d.configurable, C.name);
        }
        const form = document.body.appendChild(document.createElement('form'));
        form.innerHTML = '<input name=a><select name=s><option>1<option>2</select>';
        eq([...form].map(e => e.name).join(), 'a,s');
        eq([...form.elements.s].map(o => o.text).join(), '1,2');
        const sheet = new CSSStyleSheet();
        sheet.replaceSync('@keyframes k { from { color: red } to { color: blue } }');
        eq([...sheet.cssRules[0]].map(r => r.keyText).join(), '0%,100%');
        const data = new DataTransfer();
        data.items.add('uno', 'text/plain'); data.items.add('<b>', 'text/html');
        eq([...data.items].map(i => i.type).join(), 'text/plain,text/html');
        const m = Object.getOwnPropertyDescriptor(AudioParamMap.prototype, Symbol.iterator);
        eq(m.value, AudioParamMap.prototype.entries);
        "#,
    );
}

#[test]
fn unscopables_keep_dom_methods_out_of_with() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        for (const [C, names] of [
            [Element, 'after,append,before,prepend,remove,replaceChildren,replaceWith,slot'],
            [CharacterData, 'after,before,remove,replaceWith'],
            [DocumentType, 'after,before,remove,replaceWith'],
            [Document, 'append,fullscreen,prepend,replaceChildren'],
            [DocumentFragment, 'append,prepend,replaceChildren'],
        ]) {
            const d = Object.getOwnPropertyDescriptor(C.prototype, Symbol.unscopables);
            assert(!d.writable && !d.enumerable && d.configurable, C.name);
            eq(Object.getPrototypeOf(d.value), null);
            eq(Object.keys(d.value).join(), names, C.name);
        }
        window.remove = () => 'global';
        window.seen = '';
        const b = document.body.appendChild(document.createElement('button'));
        b.setAttribute('onclick', 'seen = remove()');
        b.click();
        eq(window.seen, 'global'); eq(b.isConnected, true);
        "#,
    );
}

#[test]
fn part_reflects_the_attribute_as_a_token_list() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const d = document.createElement('div');
        d.setAttribute('part', 'a  b a');
        const list = d.part;
        assert(list instanceof DOMTokenList); eq(d.part, list);
        eq(list.length, 2); assert(list.contains('b'));
        list.add('c'); eq(d.getAttribute('part'), 'a b c');
        d.part = 'x'; eq(d.getAttribute('part'), 'x'); eq(d.part, list);
        throws(() => list.supports('x'), 'TypeError');
        const x = Object.getOwnPropertyDescriptor(Element.prototype, 'part');
        assert(x.enumerable && x.configurable && x.set);
        throws(() => x.get.call({}), 'TypeError');
        "#,
    );
}

#[test]
fn idl_lengths_and_descriptors_are_those_of_chrome() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const lengths = (o, list) => eq(list.split(' ').map(x => x.split(':')[0]).map(n => n + ':' + o[n].length).join(' '), list);
        lengths(IDBObjectStore.prototype, 'add:1 count:0 createIndex:2 getAll:0 getAllKeys:0 getAllRecords:0 openCursor:0 openKeyCursor:0 put:1');
        lengths(IDBIndex.prototype, 'count:0 getAll:0 getAllKeys:0 getAllRecords:0 openCursor:0 openKeyCursor:0');
        lengths(IDBKeyRange, 'bound:2 lowerBound:1 only:1 upperBound:1');
        lengths(IDBDatabase.prototype, 'createObjectStore:1 transaction:1');
        lengths(IDBFactory.prototype, 'open:1'); lengths(IDBCursor.prototype, 'continue:0');
        lengths(LockManager.prototype, 'query:0 request:2');
        for (const n of ['IDBObjectStore', 'IDBIndex', 'IDBKeyRange', 'IDBFactory', 'IDBDatabase', 'IDBTransaction', 'IDBRequest', 'IDBCursor']) eq(window[n].length, 0, n);
        eq(WebGLContextEvent.length, 1); eq(PictureInPictureEvent.length, 2); eq(SharedWorker.length, 1);
        for (const n of ['AudioNode', 'AudioParam', 'BaseAudioContext', 'AudioListener', 'AudioDestinationNode', 'AudioParamMap', 'Cache', 'CacheStorage', 'StorageManager', 'ServiceWorker', 'ServiceWorkerContainer', 'ServiceWorkerRegistration']) {
            if (window[n]) eq(window[n].length, 0, n);
        }
        assert(typeof AudioNode === 'function' && typeof Cache === 'function');
        const enumerable = (o, k) => Object.getOwnPropertyDescriptor(o, k).enumerable;
        for (const k of ['only', 'lowerBound', 'upperBound', 'bound']) assert(enumerable(IDBKeyRange, k), k);
        for (const k of ['name', 'close', 'postMessage']) assert(enumerable(BroadcastChannel.prototype, k), k);
        for (const k of ['name', 'mode']) assert(enumerable(Lock.prototype, k), k);
        for (const k of ['request', 'query']) assert(enumerable(LockManager.prototype, k), k);
        for (const k of ['captureEvents', 'releaseEvents', 'webkitRequestAnimationFrame', 'webkitCancelAnimationFrame']) assert(enumerable(window, k), k);
        "#,
    );
}

#[test]
fn what_needs_a_secure_context_is_missing_without_one() {
    for (url, secure) in [("https://example.test/", true), ("http://example.test/", false)] {
        let (mut w, _) = window_with("<!DOCTYPE html><body>", WindowOptions { url: url.into(), ..Default::default() });
        let got = js(&mut w, "[isSecureContext, 'randomUUID' in crypto, 'getCoalescedEvents' in PointerEvent.prototype, typeof crypto.getRandomValues].join()");
        assert_eq!(got, format!("{secure},{secure},{secure},function"), "{url}");
    }
}
