//! WASAPI de verdad, pero en silencio: la sesion de audio de la prueba se pone a volumen cero
//! y silenciada ANTES de arrancar, y se comprueba con las cifras del propio dispositivo
//! (reloj y tramas consumidas), no escuchando. No toca el volumen ni el dispositivo del sistema.

use rsm_sys::media::audio::AudioOutput;
use std::time::{Duration, Instant};

/// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
/// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
fn omitida(motivo: impl std::fmt::Display) {
    let prueba = std::thread::current().name().unwrap_or("?").to_string();
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
}

/// Sesion de audio exclusiva de esta prueba: su volumen no afecta a ninguna otra.
const TEST_SESSION: [u8; 16] = *b"rsm-prueba-audio";

#[test]
fn plays_silently_and_the_clock_advances() {
    let out = match AudioOutput::open(48_000, 2, 200, Some(TEST_SESSION)) {
        Ok(o) => o,
        Err(e) => {
            // Equipo sin dispositivo de salida: no hay nada que probar.
            omitida(format_args!("sin dispositivo de audio: {e}"));
            return;
        }
    };
    out.set_session_mute(true).unwrap();
    out.set_session_volume(0.0).unwrap();
    assert_eq!(out.session_volume().unwrap(), 0.0);
    assert!(out.session_muted().unwrap());
    assert!(out.buffer_frames() >= 4800);

    let tone: Vec<f32> = (0..48_000u32)
        .flat_map(|i| {
            let v = (f64::from(i) / 48_000.0 * 440.0 * std::f64::consts::TAU).sin() as f32 * 0.25;
            [v, v]
        })
        .collect();
    let mut written = out.write(&tone).unwrap();
    assert!(written > 0);
    out.start().unwrap();
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(500) {
        std::thread::sleep(Duration::from_millis(10));
        written += out.write(&tone[(written * 2).min(tone.len())..]).unwrap();
    }
    let played = out.played_frames().unwrap();
    let queued = out.queued_frames().unwrap();
    out.stop().unwrap();
    println!(
        "escritas {written}, reproducidas {played}, en cola {queued}; volumen {} silencio {}",
        out.session_volume().unwrap(),
        out.session_muted().unwrap()
    );
    // Medio segundo a 48 kHz: el reloj del dispositivo debe haber avanzado en torno a 24 000 tramas.
    assert!((12_000..=40_000).contains(&played), "reloj {played}");
    assert!(written as u64 >= played);
    // Sigue en silencio al acabar.
    assert_eq!(out.session_volume().unwrap(), 0.0);
    assert!(out.session_muted().unwrap());
    out.reset().unwrap();
    assert_eq!(out.queued_frames().unwrap(), 0);
}

#[test]
fn rejects_bad_formats() {
    assert!(AudioOutput::open(0, 2, 100, None).is_err());
    assert!(AudioOutput::open(48_000, 9, 100, None).is_err());
    assert!(AudioOutput::open(48_000, 2, 1, None).is_err());
}
