//! Hilos de WebCrypto: cada operacion tiene su trabajo acotado y al soltar la ventana los hilos
//! terminan. En su propio binario de pruebas, porque mira los hilos de todo el proceso.

mod common;
use common::*;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Las pruebas de este archivo miran el grupo de hilos de todo el proceso: van de una en una.
fn solo() -> MutexGuard<'static, ()> {
    static M: Mutex<()> = Mutex::new(());
    M.lock().unwrap_or_else(|e| e.into_inner())
}

/// Una PBKDF2 de 2^32 iteraciones se rechaza; con la mayor permitida en curso, al soltar la ventana
/// los hilos del grupo acaban en un tiempo acotado (antes seguian minutos o para siempre).
#[test]
fn al_soltar_la_ventana_los_hilos_terminan() {
    let _solo = solo();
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

/// Una ventana no pasa de su tope de operaciones a la vez (menor que el del grupo) y otra ventana
/// avanza mientras la primera tiene cola. Se mide con las operaciones que se estan ejecutando, no con
/// los contadores que deciden.
#[test]
fn tope_por_ventana_y_turnos_entre_ventanas() {
    let _solo = solo();
    let opts = || rsm_webapi::WindowOptions { url: "https://example.test/a.html".into(), ..Default::default() };
    const PEDIR: &str = r#"
        var log = [], hechas = 0;
        (async () => {
          const k = await crypto.subtle.importKey('raw', new Uint8Array(8), 'PBKDF2', false, ['deriveBits']);
          const alg = { name: 'PBKDF2', hash: 'SHA-256', salt: new Uint8Array(8), iterations: 1 << 20 };
          for (let i = 0; i < N; i++) crypto.subtle.deriveBits(alg, k, 256).then(() => { if (++hechas === N) log.push('hecho'); });
        })().catch(e => log.push('fallo ' + e));
    "#;
    let (mut a, _) = window_with("<!DOCTYPE html><body>", opts());
    // Una cola que la primera ventana no puede vaciar mientras la segunda hace una sola: con 24
    // (6 turnos de 4) bastaba que el equipo cargado retrasara un poco el hilo de `b` para que `a`
    // acabara antes; con 400 harian falta 100 turnos seguidos sin atender a `b`, que es justo el
    // fallo que se busca. Al soltar `a` lo que no empezo se descarta.
    js(&mut a, &PEDIR.replace('N', "400"));
    // Solo `a`: lo que se ejecuta a la vez no pasa del tope por ventana, que es menor que el del grupo.
    let cap = rsm_webapi_crypto::jobs::max_process_threads();
    let mut peak = 0;
    let end = Instant::now() + Duration::from_secs(120);
    while peak < 1 || Instant::now() < end && js(&mut a, "String(hechas)").parse::<u32>().unwrap_or(0) < 4 {
        peak = peak.max(rsm_webapi_crypto::jobs::executing());
        a.run_tasks(100);
        assert!(Instant::now() < end, "la primera ventana no avanza");
        std::thread::sleep(Duration::from_millis(1));
    }
    let per_window = 4.min(cap - 1).max(1);
    assert!(peak <= per_window, "una ventana ejecuto {peak} a la vez (tope {per_window}, grupo {cap})");
    // `b` pide una mientras `a` tiene cola: termina antes que `a`.
    let (mut b, _) = window_with("<!DOCTYPE html><body>", opts());
    js(&mut b, &PEDIR.replace('N', "1"));
    loop {
        a.run_tasks(100);
        b.run_tasks(100);
        if js(&mut b, "log.join()") == "hecho" {
            break;
        }
        assert!(Instant::now() < end, "la segunda ventana no avanza");
        std::thread::sleep(Duration::from_millis(1));
    }
    let hechas_a: u32 = js(&mut a, "String(hechas)").parse().unwrap_or(999);
    assert!(hechas_a < 400, "la segunda ventana espero a que la primera acabara ({hechas_a} de 400)");
}
