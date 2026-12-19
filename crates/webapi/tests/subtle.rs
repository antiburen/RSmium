//! WebCrypto en la pagina: `this` de `SubtleCrypto` y claves de otros realms.

mod common;
use common::*;
use std::time::{Duration, Instant};

fn secure() -> (rsm_webapi::Window, std::rc::Rc<Shared>) {
    window_with("<!DOCTYPE html><body>", rsm_webapi::WindowOptions { url: "https://example.test/a.html".into(), ..Default::default() })
}

/// Ejecuta tareas hasta que `log` tenga `n` entradas.
fn pump(w: &mut rsm_webapi::Window, n: usize) -> String {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        w.run_tasks(1000);
        let len: usize = js(w, "String(log.length)").parse().unwrap_or(0);
        if len >= n {
            return js(w, "log.join('|')");
        }
        assert!(Instant::now() < end, "tiempo agotado: {}", js(w, "log.join('|')"));
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Una `CryptoKey` de otro realm (marco en blanco) no se confunde con ninguna de esta ventana: cada
/// realm tiene su tabla de objetos y la otra no es suya. Hoy se rechaza (`TypeError` al usarla,
/// `DataCloneError` al clonarla) en las dos direcciones.
#[test]
fn claves_de_otro_realm() {
    let (mut w, _) = secure();
    js(
        &mut w,
        r#"
        var log = [];
        const f = document.createElement('iframe'); document.body.appendChild(f);
        const cw = f.contentWindow;
        (async () => {
          const k = await cw.crypto.subtle.generateKey({ name: 'HMAC', hash: 'SHA-256' }, true, ['sign']);
          log.push(String(k instanceof CryptoKey) + ' ' + String(k instanceof cw.CryptoKey));
          try { const s = await crypto.subtle.sign('HMAC', k, new Uint8Array([1])); log.push('aceptada ' + s.byteLength); } catch (e) { log.push(e.name); }
          try { const s = await crypto.subtle.exportKey('raw', k); log.push('exportada ' + s.byteLength); } catch (e) { log.push(e.name); }
          const mine = await crypto.subtle.generateKey({ name: 'HMAC', hash: 'SHA-256' }, true, ['sign']);
          try { const s = await cw.crypto.subtle.sign('HMAC', mine, new Uint8Array([1])); log.push('marco acepta la de la ventana ' + s.byteLength); } catch (e) { log.push('marco ' + e.name); }
          try { const c = structuredClone(k); log.push('clon ' + (c instanceof CryptoKey)); } catch (e) { log.push('clon ' + e.name); }
          try { const c = cw.structuredClone(mine); log.push('clon en marco ' + (c instanceof cw.CryptoKey)); } catch (e) { log.push('clon marco ' + e.name); }
          try { const s = await crypto.subtle.sign.call(cw.crypto.subtle, 'HMAC', mine, new Uint8Array([1])); log.push('this ajeno ' + s.byteLength); } catch (e) { log.push('this ajeno ' + e.name); }
        })().catch(e => log.push('fallo ' + e));
        "#,
    );
    let r = pump(&mut w, 7);
    assert_eq!(r, "false true|TypeError|TypeError|marco TypeError|clon DataCloneError|clon marco DataCloneError|this ajeno TypeError");
}

/// Los metodos de `SubtleCrypto` exigen un `SubtleCrypto` como `this`: si no, la promesa se rechaza
/// con «Illegal invocation» y no se hace nada.
#[test]
fn this_de_subtle_crypto() {
    let (mut w, _) = secure();
    js(
        &mut w,
        r#"
        var log = [];
        const s = crypto.subtle, alg = { name: 'AES-GCM', length: 128 };
        const intento = (n, p) => p.then(k => log.push(n + ' ' + Object.prototype.toString.call(k)), e => log.push(n + ' ' + e.name + ':' + e.message));
        intento('null', SubtleCrypto.prototype.generateKey.call(null, alg, false, ['encrypt']));
        intento('objeto', s.generateKey.call({}, alg, false, ['encrypt']));
        intento('crypto', s.digest.call(crypto, 'SHA-256', new Uint8Array(1)));
        intento('prototipo', s.digest.call(SubtleCrypto.prototype, 'SHA-256', new Uint8Array(1)));
        intento('bien', s.generateKey(alg, false, ['encrypt']));
        "#,
    );
    let r = pump(&mut w, 5);
    for n in ["null", "objeto", "crypto", "prototipo"] {
        assert!(r.contains(&format!("{n} TypeError:Illegal invocation")), "{n}: {r}");
    }
    assert!(r.contains("bien [object CryptoKey]"), "{r}");
}

/// Los getters de `CryptoKey` y los metodos de `SubtleCrypto` tratan `this` igual: un objeto falso se
/// rechaza («Illegal invocation») y uno de otro realm se atiende con la ventana duena de ese objeto
/// (como en el resto del nucleo), donde sus argumentos de ese mismo realm valen.
#[test]
fn this_de_getters_y_metodos() {
    let (mut w, _) = secure();
    js(
        &mut w,
        r#"
        var log = [];
        const f = document.createElement('iframe'); document.body.appendChild(f);
        const cw = f.contentWindow;
        (async () => {
          const falsa = Object.create(CryptoKey.prototype);
          for (const n of ['type', 'extractable', 'algorithm', 'usages']) {
            const g = Object.getOwnPropertyDescriptor(CryptoKey.prototype, n).get;
            try { g.call(falsa); log.push(n + ' falsa ok'); } catch (e) { log.push(n + ' falsa ' + e.message); }
            try { g.call({}); log.push(n + ' objeto ok'); } catch (e) { log.push(n + ' objeto ' + e.message); }
          }
          const k2 = await cw.crypto.subtle.generateKey({ name: 'HMAC', hash: 'SHA-256' }, true, ['sign']);
          const t = Object.getOwnPropertyDescriptor(CryptoKey.prototype, 'type').get.call(k2);
          const s = await crypto.subtle.sign.call(cw.crypto.subtle, 'HMAC', k2, new Uint8Array([1]));
          log.push('ajena ' + t + ' ' + s.byteLength);
        })().catch(e => log.push('fallo ' + e.name + ' ' + e.message));
        "#,
    );
    let r = pump(&mut w, 9);
    assert_eq!(
        r,
        "type falsa Illegal invocation|type objeto Illegal invocation|extractable falsa Illegal invocation|extractable objeto Illegal invocation|\
         algorithm falsa Illegal invocation|algorithm objeto Illegal invocation|usages falsa Illegal invocation|usages objeto Illegal invocation|ajena secret 32"
    );
}
