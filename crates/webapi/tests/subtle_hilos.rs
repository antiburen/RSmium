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

/// Con varias ventanas pidiendo a la vez, los hilos de WebCrypto del proceso no pasan del tope.
#[test]
fn tope_de_hilos_por_proceso() {
    let cap = rsm_webapi_crypto::jobs::max_process_threads();
    let mut ws = Vec::new();
    for _ in 0..5 {
        let (mut w, _) = window_with("<!DOCTYPE html><body>", rsm_webapi::WindowOptions { url: "https://example.test/a.html".into(), ..Default::default() });
        js(
            &mut w,
            r#"
            var log = [];
            (async () => {
              const k = await crypto.subtle.importKey('raw', new Uint8Array(8), 'PBKDF2', false, ['deriveBits']);
              const alg = { name: 'PBKDF2', hash: 'SHA-256', salt: new Uint8Array(8), iterations: 100000 };
              const ps = [];
              for (let i = 0; i < 12; i++) ps.push(crypto.subtle.deriveBits(alg, k, 256));
              await Promise.all(ps);
              log.push('hecho');
            })().catch(e => log.push('fallo ' + e));
            "#,
        );
        ws.push(w);
    }
    let mut peak = 0;
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        peak = peak.max(rsm_webapi_crypto::jobs::live_threads());
        let mut all = true;
        for w in &mut ws {
            w.run_tasks(100);
            if js(w, "log.join()") != "hecho" {
                all = false;
            }
        }
        if all {
            break;
        }
        assert!(Instant::now() < end, "no terminaron");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(peak >= 1 && peak <= cap, "hilos a la vez: {peak}, tope {cap}");
}
