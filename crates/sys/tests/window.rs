//! Bucle de eventos en hilos sucesivos, en un proceso propio: ninguna otra prueba tiene ventanas
//! abiertas mientras tanto.

/// Windows borra las clases de ventana del proceso cuando termina su ultimo hilo con ventanas.
/// Un bucle de eventos en un hilo nuevo despues de eso (la aplicacion ejecutada dos veces, como en
/// las pruebas de una en una) fallaba con «No se ha encontrado la clase de ventana».
#[test]
fn an_event_loop_works_after_the_last_window_thread_ended() {
    for i in 0..3 {
        let r = std::thread::spawn(|| rsm_sys::window::EventLoop::new().map(drop)).join().unwrap();
        assert!(r.is_ok(), "bucle {i}: {r:?}");
    }
}
