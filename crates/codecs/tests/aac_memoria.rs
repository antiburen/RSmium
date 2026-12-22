//! Memoria real del decodificador AAC, medida con un asignador que cuenta, frente a lo que dice
//! `Decoder::bytes_for` (lo que se cuenta en el tope de memoria de la pagina). Va en su propio
//! binario, con una sola prueba: el asignador cuenta todos los hilos.
#![forbid(unsafe_code)]
use rsm_codecs::aac::{Config, Decoder, FRAME, MAX_CHANNELS};
use rsm_sys::alloc::{Counting, live, peak, reset_peak};

#[global_allocator]
static A: Counting = Counting;

/// Bloque 7.1 con todos los canales vacios (`max_sfb` 0).
fn silent_block() -> Vec<u8> {
    let mut bits = Vec::new();
    let mut put = |v: u32, n: u32| (0..n).rev().for_each(|i| bits.push((v >> i) & 1 == 1));
    // `channel_configuration` 7: SCE, tres CPE y LFE.
    for (i, id) in [0u32, 1, 1, 1, 3].into_iter().enumerate() {
        put(id, 3);
        put(i as u32, 4);
        if id == 1 {
            // Sin ventana comun.
            put(0, 1);
        }
        for _ in 0..if id == 1 { 2 } else { 1 } {
            // Ganancia, `ics_info` larga sin bandas, sin pulsos, TNS ni control de ganancia.
            put(100, 8);
            put(0, 11);
            put(0, 3);
        }
    }
    put(7, 3);
    bits.chunks(8).map(|c| c.iter().enumerate().fold(0, |a, (i, &b)| a | (u8::from(b) << (7 - i)))).collect()
}

#[test]
fn a_decoder_uses_no_more_than_it_counts() {
    let block = silent_block();
    // Las tablas comunes, fuera de la cuenta: se construyen una vez por proceso.
    let mut first = Decoder::new(Config::from_adts(2, 3, 7).unwrap());
    first.decode(&block).unwrap();
    drop(first);
    let counted = Decoder::bytes_for(MAX_CHANNELS);
    let base = live();
    reset_peak();
    let mut d = Decoder::new(Config::from_adts(2, 3, 7).unwrap());
    for _ in 0..64 {
        d.decode(&block).unwrap();
    }
    assert_eq!((d.channels(), d.samples()), (MAX_CHANNELS, FRAME));
    let used = peak() - base;
    // El objeto `Decoder` va en la pila; en `decode.rs` va en un `Box` y `bytes_for` lo cuenta.
    assert!(used <= counted, "{used} de {counted}");
    assert!(counted < 128 << 10, "{counted}");
}
