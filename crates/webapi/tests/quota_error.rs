//! `QuotaExceededError`: interfaz que hereda de `DOMException`, con `quota` y `requested`. Lo que
//! se compara es lo que da Chrome 159.

#![forbid(unsafe_code)]

mod common;

use common::*;

fn run(expression: &str) -> String {
    let (mut w, _) = window();
    check(
        &mut w,
        "self.show = f => { try { const e = f(); return [e.constructor.name, e.name, e.message, e.code, e.quota, e.requested].map(String).join('|'); } catch (x) { return x.constructor.name + ': ' + x.message; } };",
    );
    js(&mut w, expression)
}

#[test]
fn the_interface_has_the_shape_of_chrome() {
    let got = run("const Q = QuotaExceededError, P = Q.prototype, d = Object.getOwnPropertyDescriptor(self, 'QuotaExceededError');
         const q = Object.getOwnPropertyDescriptor(P, 'quota');
         [typeof Q, Q.length, Q.name, Object.getPrototypeOf(Q) === DOMException, Object.getPrototypeOf(P) === DOMException.prototype, Object.getPrototypeOf(DOMException.prototype) === Error.prototype,
          d.writable, d.enumerable, d.configurable, Object.getOwnPropertyNames(P).sort(), P[Symbol.toStringTag], Q.QUOTA_EXCEEDED_ERR,
          q.enumerable, q.configurable, q.set === undefined, q.get.name, q.get.length].join(' ')");
    assert_eq!(
        got,
        "function 0 QuotaExceededError true true true true false true constructor,quota,requested QuotaExceededError 22 true true true get quota 0"
    );
}

#[test]
fn instances_and_the_options_dictionary() {
    let cases = [
        ("new QuotaExceededError()", "QuotaExceededError|QuotaExceededError||22|null|null"),
        ("new QuotaExceededError('m', {quota: 5, requested: '7'})", "QuotaExceededError|QuotaExceededError|m|22|5|7"),
        ("new QuotaExceededError('m', {quota: null, requested: undefined})", "QuotaExceededError|QuotaExceededError|m|22|0|null"),
        ("new QuotaExceededError('m', null)", "QuotaExceededError|QuotaExceededError|m|22|null|null"),
        ("new QuotaExceededError('m', {quota: -1, requested: -2})", "QuotaExceededError|QuotaExceededError|m|22|-1|-2"),
        (
            "new QuotaExceededError('m', {quota: NaN})",
            "TypeError: Failed to construct 'QuotaExceededError': Failed to read the 'quota' property from 'QuotaExceededErrorOptions': The provided double value is non-finite.",
        ),
        (
            "new QuotaExceededError('m', {requested: 1 / 0})",
            "TypeError: Failed to construct 'QuotaExceededError': Failed to read the 'requested' property from 'QuotaExceededErrorOptions': The provided double value is non-finite.",
        ),
        (
            "new QuotaExceededError('m', 5)",
            "TypeError: Failed to construct 'QuotaExceededError': The provided value is not of type 'QuotaExceededErrorOptions'.",
        ),
        (
            "QuotaExceededError('m')",
            "TypeError: Failed to construct 'QuotaExceededError': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        ),
        // Un `DOMException` con ese nombre sigue siendo un `DOMException`.
        ("new DOMException('m', 'QuotaExceededError')", "DOMException|QuotaExceededError|m|22|undefined|undefined"),
    ];
    for (source, expected) in cases {
        assert_eq!(run(&format!("show(() => {source})")), expected, "{source}");
    }
    let got = run(
        "const e = new QuotaExceededError('m'); class X extends QuotaExceededError {}
         let illegal; try { Object.getOwnPropertyDescriptor(QuotaExceededError.prototype, 'quota').get.call(new DOMException('', 'QuotaExceededError')); } catch (x) { illegal = x.name; }
         [String(e), String(new QuotaExceededError()), Object.prototype.toString.call(e), e instanceof DOMException, e instanceof Error, Object.keys(e).length,
          new X('z', {quota: 3}).quota, new X() instanceof X, illegal].join(' ')",
    );
    assert_eq!(got, "QuotaExceededError: m QuotaExceededError [object QuotaExceededError] true true 0 3 true TypeError");
}

#[test]
fn the_browser_throws_it_and_it_survives_cloning() {
    let got = run("show(() => { try { crypto.getRandomValues(new Uint8Array(65537)); } catch (e) { return e; } })");
    assert_eq!(
        got,
        "QuotaExceededError|QuotaExceededError|The ArrayBufferView's byte length (65537) exceeds the number of bytes of entropy available via this API (65536).|22|null|null"
    );
    assert_eq!(
        run("show(() => { try { localStorage.setItem('k', 'x'.repeat(6000)); } catch (e) { return e; } })"),
        "QuotaExceededError|QuotaExceededError|The quota has been exceeded.|22|null|null"
    );
    assert_eq!(run("show(() => structuredClone(new QuotaExceededError('m', {quota: 4, requested: 9})))"), "QuotaExceededError|QuotaExceededError|m|22|4|9");
    assert_eq!(run("show(() => structuredClone(new QuotaExceededError('m')))"), "QuotaExceededError|QuotaExceededError|m|22|null|null");
    // Y por el clonado de los mensajes.
    let (mut w, _) = window();
    check(
        &mut w,
        "const c = new MessageChannel(); c.port2.onmessage = e => { const x = e.data; self.got = [x.constructor.name, x.message, x.quota, x.requested].map(String).join('|'); }; c.port1.postMessage(new QuotaExceededError('p', {requested: 2}));",
    );
    while w.run_tasks(100) > 0 {}
    assert_eq!(js(&mut w, "got"), "QuotaExceededError|p|null|2");
}
