//! WebCrypto en la pagina: `this` de `SubtleCrypto` y claves de otros realms.
#![forbid(unsafe_code)]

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
/// realm tiene su tabla de objetos y la otra no es suya. Usarla se rechaza (`TypeError`) en las dos
/// direcciones; clonarla da una clave de la ventana que la pide.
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
          // Clonarla si se puede, como en Chrome: la copia es de la ventana de destino.
          try { const c = structuredClone(k); log.push('clon ' + (c instanceof CryptoKey)); } catch (e) { log.push('clon ' + e.name); }
          try { const c = cw.structuredClone(mine); log.push('clon en marco ' + (c instanceof cw.CryptoKey)); } catch (e) { log.push('clon marco ' + e.name); }
          try { const s = await crypto.subtle.sign.call(cw.crypto.subtle, 'HMAC', mine, new Uint8Array([1])); log.push('this ajeno ' + s.byteLength); } catch (e) { log.push('this ajeno ' + e.name); }
        })().catch(e => log.push('fallo ' + e));
        "#,
    );
    let r = pump(&mut w, 7);
    assert_eq!(r, "false true|TypeError|TypeError|marco TypeError|clon true|clon en marco true|this ajeno TypeError");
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

/// Lo costoso va a otros hilos: la llamada vuelve enseguida con la promesa pendiente, el resultado
/// llega por el bucle de eventos y las promesas se resuelven en el orden en que se pidieron, aunque
/// la segunda (barata) acabe antes.
#[test]
fn operaciones_en_hilos_en_orden() {
    let (mut w, _) = secure();
    js(
        &mut w,
        r#"
        var log = [];
        const s = crypto.subtle;
        s.generateKey({ name: 'RSA-PSS', modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: 'SHA-256' }, false, ['sign', 'verify'])
          .then(k => { log.push('rsa ' + k.privateKey.type); return s.sign({ name: 'RSA-PSS', saltLength: 32 }, k.privateKey, new Uint8Array(1)); })
          .then(sig => log.push('firma ' + sig.byteLength), e => log.push('error ' + e.name));
        s.digest('SHA-256', new Uint8Array(1)).then(d => log.push('resumen ' + d.byteLength));
        log.push('sincrono');
        "#,
    );
    let r = pump(&mut w, 4);
    assert_eq!(r, "sincrono|rsa private|resumen 32|firma 256");
}

/// Si nada esta pendiente, lo barato se resuelve en la misma llamada (sin esperar a otro hilo).
#[test]
fn lo_barato_no_espera() {
    let (mut w, _) = secure();
    js(&mut w, "var log = []; crypto.subtle.digest('SHA-256', new Uint8Array(1)).then(d => log.push(d.byteLength));");
    assert_eq!(js(&mut w, "log.join()"), "32");
}

/// Hay un maximo de operaciones pendientes por ventana: la siguiente se rechaza con
/// `OperationError`. Cerrar la ventana con operaciones en curso no deja nada colgado.
#[test]
fn limite_y_cierre_con_operaciones_en_curso() {
    let (mut w, _) = secure();
    js(
        &mut w,
        r#"
        var log = [];
        (async () => {
          const k = await crypto.subtle.importKey('raw', new Uint8Array(8), 'PBKDF2', false, ['deriveBits']);
          const alg = { name: 'PBKDF2', hash: 'SHA-1', salt: new Uint8Array(8), iterations: 10001 };
          // Una RSA grande en curso al cerrar, y la cola llena detras.
          crypto.subtle.generateKey({ name: 'RSA-OAEP', modulusLength: 4096, publicExponent: new Uint8Array([1, 0, 1]), hash: 'SHA-256' }, false, ['decrypt']);
          for (let i = 0; i < 4095; i++) crypto.subtle.deriveBits(alg, k, 64);
          crypto.subtle.deriveBits(alg, k, 64).then(() => log.push('aceptada'), e => log.push(e.name + ': ' + e.message));
        })();
        "#,
    );
    let r = pump(&mut w, 1);
    assert_eq!(r, "OperationError: Too many cryptographic operations in progress");
    // Se suelta la ventana con miles de operaciones pendientes: los hilos tiran lo que tenian.
    drop(w);
}

/// Tambien hay un tope de bytes retenidos por las operaciones pendientes (256 MiB, contando datos y
/// la cota del resultado): con datos de 8 MiB, la operacion 32 se rechaza con `OperationError`; las
/// anteriores terminan bien.
#[test]
fn tope_de_bytes_pendientes() {
    let (mut w, _) = secure();
    js(
        &mut w,
        r#"
        var log = [];
        const big = new Uint8Array(8 << 20);
        let ok = 0;
        for (let i = 0; i < 31; i++) crypto.subtle.digest('SHA-256', big).then(() => { if (++ok === 31) log.push('31 bien'); });
        crypto.subtle.digest('SHA-256', big).then(() => log.push('aceptada'), e => log.push(e.name + ': ' + e.message));
        "#,
    );
    let r = pump(&mut w, 2);
    assert_eq!(r, "OperationError: Too much data in pending cryptographic operations|31 bien");
}

/// Los resultados cuentan contra el tope de bytes: PBKDF2 de 32 KiB detras de 248 MiB de datos llena
/// lo que queda y la siguiente se rechaza (antes solo contaba la sal y no se rechazaba ninguna).
/// Una clave HMAC enorme se rechaza sin reservarla.
#[test]
fn resultados_cuentan_y_claves_hmac_acotadas() {
    let (mut w, _) = secure();
    js(
        &mut w,
        r#"
        var log = [];
        (async () => {
          try { await crypto.subtle.generateKey({ name: 'HMAC', hash: 'SHA-256', length: 0xFFFFFFF8 }, false, ['sign']); log.push('hmac enorme aceptada'); }
          catch (e) { log.push('hmac ' + e.name); }
          const k = await crypto.subtle.importKey('raw', new Uint8Array(8), 'PBKDF2', false, ['deriveBits']);
          const big = new Uint8Array(8 << 20);
          for (let i = 0; i < 31; i++) crypto.subtle.digest('SHA-256', big);
          const alg = { name: 'PBKDF2', hash: 'SHA-256', salt: new Uint8Array(8), iterations: 10001 };
          let first = -1;
          const ps = [];
          for (let i = 0; i < 400; i++) {
            ps.push(crypto.subtle.deriveBits(alg, k, 32 * 1024 * 8).then(() => {}, e => { if (first < 0 && e.message.includes('Too much data')) first = i; }));
          }
          // Los rechazos se resuelven en la llamada: basta un turno de microtareas.
          await Promise.resolve();
          await null;
          log.push('rechazo en ' + first);
        })().catch(e => log.push('fallo ' + e));
        "#,
    );
    let r = pump(&mut w, 2);
    let mut it = r.split('|');
    assert_eq!(it.next(), Some("hmac OperationError"), "{r}");
    let first: i64 = it.next().and_then(|x| x.strip_prefix("rechazo en ")).and_then(|x| x.parse().ok()).unwrap_or(-1);
    assert!((200..=256).contains(&first), "{r}");
}

/// Generacion RSA lenta delante: todo lo que se pide detras va por los hilos (no por la llamada).
const LENTA: &str =
    "crypto.subtle.generateKey({ name: 'RSA-PSS', modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: 'SHA-256' }, false, ['sign']);";

/// Importar un JWK cuenta el texto que retiene y lo que pasa de 1 MiB se rechaza; una clave HMAC
/// en bruto de mas de 64 KiB tambien. Por el camino de los hilos.
#[test]
fn importar_jwk_y_hmac_grandes() {
    let (mut w, _) = secure();
    js(
        &mut w,
        &format!(
            r#"
        var log = [];
        {LENTA}
        const alg = {{ name: 'HMAC', hash: 'SHA-256' }};
        const enorme = 'A'.repeat(2 << 20);
        crypto.subtle.importKey('jwk', {{ kty: 'oct', k: enorme }}, alg, false, ['sign']).then(() => log.push('jwk enorme aceptado'), e => log.push('jwk enorme ' + e.name));
        crypto.subtle.importKey('raw', new Uint8Array((64 << 10) + 1), alg, false, ['sign']).then(() => log.push('hmac grande aceptada'), e => log.push('hmac grande ' + e.name));
        const medio = 'A'.repeat(900 << 10);
        let first = -1;
        for (let i = 0; i < 400; i++) {{
          crypto.subtle.importKey('jwk', {{ kty: 'oct', k: medio }}, alg, false, ['sign']).then(() => {{}}, e => {{ if (first < 0 && e.message.includes('Too much data')) first = i; }});
        }}
        Promise.resolve().then(() => log.push('rechazo en ' + first));
        "#
        ),
    );
    let r = pump(&mut w, 3);
    let mut parts: Vec<&str> = r.split('|').collect();
    parts.sort();
    assert_eq!(&parts[..2], ["hmac grande DataError", "jwk enorme DataError"], "{r}");
    let first: i64 = parts[2].strip_prefix("rechazo en ").and_then(|x| x.parse().ok()).unwrap_or(-1);
    // Cada uno retiene unos 1,8 MiB de los 256: entre 130 y 150 caben.
    assert!((130..=150).contains(&first), "{r}");
}

/// Exportar cuenta el tamano real de la clave: con una HMAC de 64 KiB, unas 1980 exportaciones
/// pendientes llenan los 256 MiB (antes contaba 16 KiB y llegaba al tope de 4096 operaciones).
#[test]
fn exportar_cuenta_el_tamano_de_la_clave() {
    let (mut w, _) = secure();
    js(
        &mut w,
        &format!(
            r#"
        var log = [];
        (async () => {{
          const k = await crypto.subtle.importKey('raw', new Uint8Array(64 << 10), {{ name: 'HMAC', hash: 'SHA-256' }}, true, ['sign']);
          {LENTA}
          let first = -1, msg = '';
          for (let i = 0; i < 4000; i++) {{
            crypto.subtle.exportKey('jwk', k).then(() => {{}}, e => {{ if (first < 0) {{ first = i; msg = e.message; }} }});
          }}
          await null;
          log.push(first + ' ' + msg);
        }})();
        "#
        ),
    );
    let r = pump(&mut w, 1);
    let (n, msg) = r.split_once(' ').unwrap_or(("", ""));
    let n: i64 = n.parse().unwrap_or(-1);
    assert!((1900..=2000).contains(&n) && msg.contains("Too much data"), "{r}");
}

/// La primera operacion pendiente pasa aunque supere el tope de bytes (como sin hilos): una PBKDF2
/// cuya salida pedida pasa de 256 MiB llega a `rsm-crypto`, que la rechaza por su propio tope, en vez
/// de rechazarse por el de bytes pendientes.
#[test]
fn la_primera_pendiente_siempre_pasa() {
    let (mut w, _) = secure();
    js(
        &mut w,
        r#"
        var log = [];
        (async () => {
          const k = await crypto.subtle.importKey('raw', new Uint8Array(8), 'PBKDF2', false, ['deriveBits']);
          const alg = { name: 'PBKDF2', hash: 'SHA-256', salt: new Uint8Array(8), iterations: 20000 };
          try { await crypto.subtle.deriveBits(alg, k, 0xFFFFFFF8); log.push('aceptada'); } catch (e) { log.push(e.name + ': ' + e.message); }
        })();
        "#,
    );
    assert_eq!(pump(&mut w, 1), "OperationError: The PBKDF2 parameters are too large");
}
