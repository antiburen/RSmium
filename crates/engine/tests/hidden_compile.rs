//! En que hilos se compila lo de un documento visible y lo de uno que no se ve. En su propio
//! binario: los hilos son del proceso, y lo que ejecutan al empezar se fija una vez.
#![forbid(unsafe_code)]

mod common;
use common::*;
use std::sync::atomic::{AtomicUsize, Ordering};

static BACKGROUND_THREADS: AtomicUsize = AtomicUsize::new(0);

#[test]
fn only_what_nobody_sees_is_compiled_in_the_background() {
    rsm_engine::set_compile_thread_init(Box::new(|| {
        BACKGROUND_THREADS.fetch_add(1, Ordering::SeqCst);
    }));
    // Mas grande que lo que se compila en el acto.
    let pad = format!("/* {} */", "x".repeat(8 << 10));
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/seen.js", "text/javascript", pad.clone() + "console.log('seen')");
    t.resource("https://example.test/dir/hidden.js", "text/javascript", pad + "console.log('hidden')");
    t.load("<!DOCTYPE html><body><script src=seen.js></script>");
    t.tick(20);
    assert_eq!(t.logs(), ["seen"]);
    assert_eq!(BACKGROUND_THREADS.load(Ordering::SeqCst), 0);
    t.page.set_visible(&mut t.host, false);
    t.js("const s = document.createElement('script'); s.src = 'hidden.js'; document.body.append(s)");
    t.tick(20);
    t.settle();
    assert_eq!(t.logs(), ["seen", "hidden"]);
    assert_eq!(BACKGROUND_THREADS.load(Ordering::SeqCst), 1);
}
