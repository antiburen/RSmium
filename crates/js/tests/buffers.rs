//! Buffers redimensionables y transferencias, `Float16Array`, base64/hex de `Uint8Array` y
//! `Atomics.waitAsync`.
#![forbid(unsafe_code)]

mod common;
use common::{check, ev_in, runtime};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Un buffer redimensionable de 4 bytes (max. 16) y vistas fijas y que lo siguen.
const RAB: &str = "const ab = new ArrayBuffer(4, {maxByteLength: 16}); const ta = new Uint8Array(ab), fx = new Uint8Array(ab, 0, 4), \
     w = new Uint16Array(ab, 2), dv = new DataView(ab); const n = () => [ta.length, fx.length, w.length, dv.byteLength].join(); ";

#[test]
fn vistas_de_un_buffer_redimensionable() {
    let rab = |tail: &str| format!("{RAB}{tail}");
    let cases = [
        (rab("[ab.resizable, ab.maxByteLength, n()].join(';')"), "true;16;4,4,1,4"),
        (rab("ab.resize(10); n()"), "10,4,4,10"),
        // Encoger deja fuera las fijas (todo, no solo lo que sobra) y recorta las que siguen.
        (rab("fx[0] = 7; ta[2] = 9; ab.resize(3); [n(), fx.byteOffset, fx[0], ta[2], Object.keys(fx).length].join(';')"), "3,0,0,3;0;;9;0"),
        (rab("ab.resize(0); [n(), w.byteOffset, dv.byteOffset].join(';')"), "0,0,0,0;0;0"),
        // Lo que reaparece al volver a crecer esta a cero.
        (rab("ta[3] = 5; ab.resize(1); ab.resize(4); ta.join()"), "0,0,0,0"),
        (rab("ab.resize(2); try { dv.getUint8(2) } catch (e) { e.name }"), "RangeError"),
        (rab("ab.resize(0); try { dv.getUint8(0) } catch (e) { e.name }"), "RangeError"),
        (rab("try { ab.resize(17) } catch (e) { e.name }"), "RangeError"),
        (rab("[...ta.subarray(2)].length + ',' + (ab.resize(8), ta.subarray(2).length) + ',' + ta.subarray(0, 2).length"), "2,6,2"),
    ];
    let cases: Vec<(&str, &str)> = cases.iter().map(|(s, w)| (s.as_str(), *w)).collect();
    check(&cases);
    check(&[
        ("try { new ArrayBuffer(8, {maxByteLength: 4}) } catch (e) { e.name }", "RangeError"),
        ("try { Object.preventExtensions(new Uint8Array(new ArrayBuffer(0, {maxByteLength: 1}))) } catch (e) { e.name }", "TypeError"),
        ("Object.isFrozen(Object.freeze(new Uint8Array(0)))", "true"),
        ("try { new ArrayBuffer(2).resize(1) } catch (e) { e.name }", "TypeError"),
    ]);
}

/// El script encoge o separa el buffer a mitad de un metodo nativo: nunca lee ni escribe fuera.
#[test]
fn encoger_a_mitad_de_un_metodo() {
    let rab = |tail: &str| format!("{RAB}ta.set([1, 2, 3, 4]); const shrink = (n, r) => ({{ valueOf() {{ ab.resize(n); return r; }} }}); {tail}");
    let cases = [
        (rab("ta.indexOf(4, shrink(2, 0))"), "-1"),
        (rab("ta.includes(undefined, shrink(2, 0))"), "true"),
        (rab("ta.lastIndexOf(2, shrink(2, 3))"), "1"),
        (rab("ta.fill(shrink(2, 9)); ta.join()"), "9,9"),
        (rab("try { fx.fill(shrink(2, 9)) } catch (e) { e.name }"), "TypeError"),
        (rab("ta.copyWithin(2, shrink(3, 0)); ta.join()"), "1,2,1"),
        (rab("try { fx.with(1, shrink(2, 9)).join() } catch (e) { e.name }"), "RangeError"),
        (rab("ta.with(1, shrink(2, 9)).join()"), "1,9,0,0"),
        (rab("const out = []; ta.forEach(x => { out.push(x); ab.resize(2) }); out.join()"), "1,2,,"),
        (rab("ta.sort((a, b) => { ab.resize(2); return b - a }); ta.join()"), "4,3"),
        (rab("ta.join(shrink(2, 0) && { toString() { ab.resize(2); return '-' } })"), "1-2--"),
        (rab("ta.slice(shrink(2, 1)).join()"), "2,0,0"),
        (rab("try { new DataView(ab, 0, 4).setUint8(3, shrink(2, 1)) } catch (e) { e.name }"), "TypeError"),
    ];
    let cases: Vec<(&str, &str)> = cases.iter().map(|(s, w)| (s.as_str(), *w)).collect();
    check(&cases);
    check(&[
        ("const a = new Uint8Array([1, 2, 3]); a.indexOf(3, { valueOf() { a.buffer.transfer(); return 0 } })", "-1"),
        ("const a = new BigInt64Array(2); try { a.with(0, { valueOf() { a.buffer.transfer(); return 0n } }) } catch (e) { e.name }", "RangeError"),
    ]);
}

#[test]
fn transferencias() {
    check(&[
        (
            "const a = new ArrayBuffer(4); new Uint8Array(a)[1] = 7; const b = a.transfer(6); [a.detached, a.byteLength, new Uint8Array(b).join(), b.resizable].join(';')",
            "true;0;0,7,0,0,0,0;false",
        ),
        (
            "const a = new ArrayBuffer(4, {maxByteLength: 8}); const b = a.transfer(2); [b.byteLength, b.resizable, b.maxByteLength, b.transferToFixedLength().resizable].join()",
            "2,true,8,false",
        ),
        ("const a = new ArrayBuffer(4, {maxByteLength: 8}); try { a.transfer(9) } catch (e) { e.name + a.detached }", "RangeErrorfalse"),
        ("const a = new ArrayBuffer(4); a.transfer(); try { a.transfer() } catch (e) { e.name }", "TypeError"),
        ("const a = new ArrayBuffer(4); a.transfer(); [a.maxByteLength, a.resizable, a.detached].join()", "0,false,true"),
    ]);
}

#[test]
fn float16() {
    check(&[
        (
            "Array.from(new Float16Array([1.337, 65504, 65519.99, 65520, 2 ** -24, 2 ** -25, NaN, -Infinity])).join()",
            "1.3369140625,65504,65504,Infinity,5.960464477539063e-8,0,NaN,-Infinity",
        ),
        (
            "Object.is(Math.f16round(-0), -0) + ',' + Math.f16round(5.5) + ',' + Math.f16round(5.00146484375001) + ',' + Math.f16round(0.1)",
            "true,5.5,5,0.0999755859375",
        ),
        // Un solo redondeo desde el double: pasar por f32 daria 5.
        ("Math.f16round(5.001953125000001)", "5.00390625"),
        (
            "const d = new DataView(new ArrayBuffer(2)); d.setFloat16(0, 3.1415926); d.getUint16(0) + ',' + d.getFloat16(0) + ',' + d.getFloat16(0, true)",
            "16968,3.140625,8.515625",
        ),
        ("new Uint8Array(new Float16Array([-NaN]).buffer).join()", "0,126"),
        ("new Float16Array([3, 1, -0, 0, NaN]).sort().join() + Object.is(new Float16Array([0, -0]).sort()[0], -0)", "0,0,1,3,NaNtrue"),
        ("new Float16Array([1, NaN]).includes(NaN) + ',' + new Float16Array([1, NaN]).indexOf(NaN)", "true,-1"),
        ("try { Atomics.load(new Float16Array(1), 0) } catch (e) { e.name }", "TypeError"),
    ]);
}

#[test]
fn metodos_que_recorren() {
    check(&[
        (
            "const a = new Int32Array([5, -3, 1, 4, 2]); [a.toSorted(), a.toReversed(), a.with(-1, 9), a.indexOf(4), a.lastIndexOf(5), a.includes(2), a.join()].join(';')",
            "-3,1,2,4,5;2,4,1,-3,5;5,-3,1,4,9;3;0;true;5,-3,1,4,2",
        ),
        (
            "new Int16Array([3, 1, 2]).reverse().join() + new BigInt64Array([3n, -1n, 2n]).sort().join() + new BigUint64Array([-1n, 2n]).sort().join()",
            "2,1,3-1,2,32,18446744073709551615",
        ),
        ("const a = new BigInt64Array([3n, -1n]); [a.indexOf(-1n), a.includes(2n ** 64n - 1n), a.indexOf(-1)].join()", "1,false,-1"),
        (
            "const a = new Uint8Array([1, 2, 3]); [a.reduce((s, x) => s + x), a.reduceRight((s, x) => s + x, ''), a.find(x => x > 1), a.findLastIndex(x => x < 3), a.some(x => x > 2), a.every(x => x > 1)].join()",
            "6,321,2,1,true,false",
        ),
    ]);
}

#[test]
fn base64_y_hex() {
    check(&[
        (
            "new Uint8Array([72, 101, 108, 108, 111, 251]).toBase64() + ' ' + new Uint8Array([251, 255]).toBase64({alphabet: 'base64url', omitPadding: true}) + ' ' + new Uint8Array([0, 255, 16]).toHex()",
            "SGVsbG/7 -_8 00ff10",
        ),
        ("Uint8Array.fromBase64(' SGVs\\nbG8 = ').join()", "72,101,108,108,111"),
        ("Uint8Array.fromBase64('SGVsbG8', {lastChunkHandling: 'stop-before-partial'}).join()", "72,101,108"),
        ("try { Uint8Array.fromBase64('SGVsbG9=', {lastChunkHandling: 'strict'}) } catch (e) { e.name }", "SyntaxError"),
        ("try { Uint8Array.fromBase64(12) } catch (e) { e.name }", "TypeError"),
        ("Uint8Array.fromHex('00FFa0').join()", "0,255,160"),
        ("const a = new Uint8Array(4); const r = a.setFromBase64('SGVsbG8='); [r.read, r.written, a.join()].join(';')", "4;3;72,101,108,0"),
        ("const a = new Uint8Array(3); try { a.setFromHex('01zz') } catch (e) { e.name + a.join() }", "SyntaxError1,0,0"),
        ("try { Uint8Array.prototype.toHex.call(new Int8Array(1)) } catch (e) { e.name }", "TypeError"),
    ]);
}

#[test]
fn wait_async_se_resuelve_como_tarea() {
    let mut rt = runtime();
    rt.expose_shared_array_buffer();
    let woke = Arc::new(AtomicUsize::new(0));
    let w = woke.clone();
    rt.set_async_waker(Arc::new(move || {
        w.fetch_add(1, Ordering::SeqCst);
    }));
    let r = ev_in(
        &mut rt,
        "const a = new Int32Array(new SharedArrayBuffer(16)); globalThis.log = [];
         const x = Atomics.waitAsync(a, 0, 1), y = Atomics.waitAsync(a, 0, 0, 0), z = Atomics.waitAsync(a, 0, 0);
         z.value.then(v => log.push('z ' + v));
         const n = Atomics.notify(a, 0);
         [x.async, x.value, y.async, y.value, z.async, z.value instanceof Promise, n].join()",
    );
    assert_eq!(r, "false,not-equal,false,timed-out,true,true,1");
    assert_eq!(woke.load(Ordering::SeqCst), 1);
    // Hasta que el anfitrion no la resuelve, sigue pendiente.
    assert_eq!(ev_in(&mut rt, "log.join()"), "");
    assert!(rt.has_async_waits());
    assert_eq!(rt.async_wait_timeout(), Some(std::time::Duration::ZERO));
    assert!(rt.settle_async_waits());
    rt.run_microtasks().unwrap();
    assert_eq!(ev_in(&mut rt, "log.join()"), "z ok");
    assert!(!rt.has_async_waits() && !rt.settle_async_waits());
    // Vencida: el plazo de cero milisegundos ya lo responde al pedirla; uno corto, al recogerla.
    ev_in(&mut rt, "Atomics.waitAsync(a, 1, 0, 1).value.then(v => log.push(v))");
    while !rt.settle_async_waits() {
        std::thread::yield_now();
    }
    rt.run_microtasks().unwrap();
    assert_eq!(ev_in(&mut rt, "log.join() + Atomics.notify(a, 1)"), "z ok,timed-out0");
}
