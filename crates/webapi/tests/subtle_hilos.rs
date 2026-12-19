//! Hilos de WebCrypto: cada operacion tiene su trabajo acotado y al soltar la ventana los hilos
//! terminan. En su propio binario de pruebas, porque mira los hilos de todo el proceso.

mod common;
use common::*;
use std::time::{Duration, Instant};

/// Una PBKDF2 de 2^32 iteraciones se rechaza; con la mayor permitida en curso, al soltar la ventana
/// los hilos del grupo acaban en un tiempo acotado (antes seguian minutos o para siempre).
#[test]
fn al_soltar_la_ventana_los_hilos_terminan() {
    let (mut w, _) = window_with("<!DOCTYPE html><body>", rsm_webapi::WindowOptions { url: "https://example.test/a.html".into(), ..Default::default() });
    js(
        &mut w,
        r#"
        var log = [];
        (async () => {
          const k = await crypto.subtle.importKey('raw', new Uint8Array(8), 'PBKDF2', false, ['deriveBits']);
          const alg = it => ({ name: 'PBKDF2', hash: 'SHA-1', salt: new Uint8Array(8), iterations: it });
          crypto.subtle.deriveBits(alg(0xFFFFFFFF), k, 160).then(() => log.push('enorme aceptada'), e => log.push('enorme ' + e.name));
          for (let i = 0; i < 6; i++) crypto.subtle.deriveBits(alg(1 << 24), k, 160);
        })().catch(e => log.push('fallo ' + e));
        "#,
    );
    let end = Instant::now() + Duration::from_secs(60);
    while js(&mut w, "String(log.length)") != "1" {
        assert!(Instant::now() < end, "sin respuesta: {}", js(&mut w, "log.join()"));
        w.run_tasks(100);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(js(&mut w, "log.join()"), "enorme OperationError");
    assert!(rsm_webapi_crypto::jobs::live_threads() > 0, "las operaciones grandes deberian estar en curso");
    drop(w);
    // Cada operacion esta acotada (unos segundos de CPU): el plazo es generoso y no depende de la carga
    // salvo en lo que tarda, que es lo que se comprueba que termina.
    let end = Instant::now() + Duration::from_secs(120);
    while rsm_webapi_crypto::jobs::live_threads() > 0 {
        assert!(Instant::now() < end, "los hilos de WebCrypto siguen vivos tras soltar la ventana");
        std::thread::sleep(Duration::from_millis(20));
    }
}
