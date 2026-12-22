//! Memoria agotada en operaciones del anfitrion: nunca quedan a medias.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_js::Limits;
use rsm_webapi::WindowOptions;

fn small() -> (rsm_webapi::Window, std::rc::Rc<Shared>) {
    let opts = WindowOptions { url: "https://example.test/".into(), limits: Limits { heap_bytes: 24 << 20, ..Limits::default() }, ..Default::default() };
    window_with("<!DOCTYPE html><body></body>", opts)
}

/// FileReader sin memoria para el resultado: termina con `error` y `loadend`, estado DONE y el
/// error guardado.
#[test]
fn filereader_sin_memoria() {
    let (mut w, _s) = small();
    js(
        &mut w,
        "window.log = []; var b = new Blob(Array.from({ length: 16 }, () => new Uint8Array(1 << 20))); var fr = new FileReader(); for (const t of ['loadstart', 'load', 'error', 'loadend']) fr.addEventListener(t, () => log.push(t)); fr.readAsText(b); window.fr = fr; 1",
    );
    w.run_tasks(10);
    assert_eq!(
        js(&mut w, "log.join() + '|' + fr.readyState + '|' + (fr.error && fr.error.name) + '|' + fr.result"),
        "loadstart,error,loadend|2|RangeError|null"
    );
}

/// Mensaje a la propia ventana que no cabe al reconstruirlo: `messageerror` en vez de perderlo.
#[test]
fn mensaje_sin_memoria() {
    let (mut w, _s) = small();
    js(
        &mut w,
        "window.ev = ''; addEventListener('message', () => ev += 'm'); addEventListener('messageerror', () => ev += 'e'); window.big = 'x'.repeat(10 << 20); var mc = new MessageChannel(); postMessage({ s: big }, '*', [mc.port1]); 1",
    );
    w.run_tasks(10);
    assert_eq!(js(&mut w, "ev"), "e");
}
