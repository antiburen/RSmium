//! Hilos de WebCrypto: cada operacion tiene su trabajo acotado y al soltar la ventana los hilos
//! terminan. En su propio binario de pruebas, porque mira los hilos de todo el proceso.
#![forbid(unsafe_code)]

mod common;
use common::*;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Las pruebas de este archivo miran el grupo de hilos de todo el proceso: van de una en una.
fn solo() -> MutexGuard<'static, ()> {
    static M: Mutex<()> = Mutex::new(());
    M.lock().unwrap_or_else(|e| e.into_inner())
}

/// Espera a que no quede ningun hilo de WebCrypto. A los que hay solo les queda CPU (cada operacion
/// en curso tiene un trabajo acotado), asi que se acota la CPU que gasta el proceso mientras tanto,
/// no lo que tardan en un equipo cargado (RULES, regla 9); el tope de reloj solo protege de un hilo
/// parado, que no gasta nada.
fn sin_hilos(que: &str) {
    let cpu = || rsm_sys::process::current_cpu_time().unwrap();
    let (desde, end) = (cpu(), Instant::now() + Duration::from_secs(900));
    while rsm_webapi_crypto::jobs::live_threads() > 0 {
        let gastada = cpu() - desde;
        assert!(gastada < Duration::from_secs(120) && Instant::now() < end, "{que} (CPU {gastada:?})");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Una PBKDF2 de 2^32 iteraciones se rechaza; con la mayor permitida en curso, al soltar la ventana
/// se corta lo que estaba a medias y los hilos del grupo acaban (antes seguian minutos o para
/// siempre; despues, hasta acabar cada una).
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
    while rsm_webapi_crypto::jobs::executing() == 0 {
        assert!(Instant::now() < end, "ninguna operacion empieza");
        std::thread::sleep(Duration::from_millis(1));
    }
    let cut = rsm_webapi_crypto::jobs::cut_short();
    drop(w);
    sin_hilos("los hilos de WebCrypto siguen vivos tras soltar la ventana");
    assert!(rsm_webapi_crypto::jobs::cut_short() > cut, "las operaciones en curso se acabaron enteras");
}

/// Suelta la retencion de los hilos de WebCrypto aunque la prueba falle a medias.
struct Release;

impl Drop for Release {
    fn drop(&mut self) {
        rsm_webapi_crypto::jobs::release();
    }
}

/// Una ventana no pasa de su tope de operaciones a la vez (menor que el del grupo) y otra ventana
/// recibe turno mientras la primera tiene cola. Los hilos retienen cada operacion que recogen
/// (`jobs::hold`), asi que la cola de la primera no se vacia mientras se mira: lo que se comprueba es
/// que operaciones se eligieron, no cuanto tardan.
#[test]
fn tope_por_ventana_y_turnos_entre_ventanas() {
    use rsm_webapi_crypto::jobs;
    let _solo = solo();
    // El grupo es de todo el proceso: lo que la otra prueba dejara en curso (si ha fallado) ocuparia
    // hilos y contaria en `executing`.
    sin_hilos("quedan operaciones de otra prueba");
    let opts = || rsm_webapi::WindowOptions { url: "https://example.test/a.html".into(), ..Default::default() };
    // PBKDF2 de mas de 10 000 iteraciones: va al grupo de hilos.
    const PEDIR: &str = r#"
        var log = [], hechas = 0;
        (async () => {
          const k = await crypto.subtle.importKey('raw', new Uint8Array(8), 'PBKDF2', false, ['deriveBits']);
          const alg = { name: 'PBKDF2', hash: 'SHA-256', salt: new Uint8Array(8), iterations: 1 << 14 };
          for (let i = 0; i < N; i++) crypto.subtle.deriveBits(alg, k, 256).then(() => { if (++hechas === N) log.push('hecho'); });
        })().catch(e => log.push('fallo ' + e));
    "#;
    let cap = jobs::max_process_threads();
    let per_window = 4.min(cap - 1).max(1);
    // Ventanas con operaciones recogidas y cuantas de cada una, en orden de creacion.
    let by_window = || {
        let mut v: Vec<(u64, usize)> = Vec::new();
        let mut h = jobs::held();
        h.sort_unstable();
        for s in h {
            match v.last_mut() {
                Some((w, n)) if *w == s => *n += 1,
                _ => v.push((s, 1)),
            }
        }
        v
    };
    jobs::hold();
    let _release = Release;
    let end = Instant::now() + Duration::from_secs(120);
    let (mut a, _) = window_with("<!DOCTYPE html><body>", opts());
    js(&mut a, &PEDIR.replace('N', "24"));
    // Solo `a`, con 24 en cola y hilos libres en el grupo: recoge hasta su tope por ventana y ninguna mas.
    while jobs::held().len() < per_window {
        a.run_tasks(100);
        assert!(Instant::now() < end, "la primera ventana no avanza: {:?}", by_window());
        std::thread::sleep(Duration::from_millis(1));
    }
    let first = by_window();
    assert!(first.len() == 1 && first[0].1 == per_window, "una ventana recogio {first:?} a la vez (tope {per_window}, grupo {cap})");
    let wa = first[0].0;
    // `b` pide una mientras `a` tiene en cola las 24 menos las que recogio, ninguna acabada: recibe turno
    // antes de que la cola de `a` avance.
    assert_eq!(js(&mut a, "String(hechas)"), "0");
    let (mut b, _) = window_with("<!DOCTYPE html><body>", opts());
    js(&mut b, &PEDIR.replace('N', "1"));
    loop {
        let now = by_window();
        assert!(now.first() == Some(&(wa, per_window)), "la primera ventana paso de su tope: {now:?} (tope {per_window}, grupo {cap})");
        if now.len() == 2 {
            assert_eq!(now[1].1, 1, "la segunda ventana pidio una sola: {now:?}");
            break;
        }
        a.run_tasks(100);
        b.run_tasks(100);
        assert!(Instant::now() < end, "la segunda ventana no recibe turno mientras la primera tiene cola: {now:?}");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(js(&mut a, "String(hechas)"), "0", "la cola de la primera ventana avanzo con los hilos retenidos");
    // Sueltos, las dos acaban todo.
    jobs::release();
    let mut peak = 0;
    while js(&mut a, "log.join()") != "hecho" || js(&mut b, "log.join()") != "hecho" {
        peak = peak.max(jobs::executing());
        a.run_tasks(100);
        b.run_tasks(100);
        assert!(Instant::now() < end, "no acaban: a {} b {}", js(&mut a, "log.join() + hechas"), js(&mut b, "log.join()"));
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(peak <= per_window + 1, "se ejecutaron {peak} a la vez entre las dos ventanas (tope {per_window} por ventana)");
}
