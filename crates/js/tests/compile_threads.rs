//! Quien compila que: los hilos de [`rsm_js::spawn_compile`] no ejecutan lo que baja la
//! prioridad. En su propio binario: los hilos son del proceso y se crean una sola vez.
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::sync::mpsc;

thread_local! {
    static LOWERED: Cell<bool> = const { Cell::new(false) };
}

#[test]
fn lo_que_alguien_espera_no_compila_en_hilos_de_fondo() {
    rsm_js::set_compile_thread_init(Box::new(|| LOWERED.set(true)));
    let (tx, rx) = mpsc::channel();
    for _ in 0..64 {
        let tx = tx.clone();
        let job = move || {
            let _ = tx.send(LOWERED.get());
        };
        assert!(rsm_js::spawn_compile(Box::new(job)));
    }
    drop(tx);
    assert_eq!(rx.iter().collect::<Vec<_>>(), [false; 64]);
}
