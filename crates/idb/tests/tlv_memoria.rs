//! Una lista de 32 MiB de NULL (un byte cada uno en el formato) no puede hacer que quien la lee
//! reserve un elemento de memoria por cada byte: antes, 32 MiB de entrada eran mas de 1 GiB. En su
//! propio binario de pruebas, porque mide la memoria del proceso.
#![forbid(unsafe_code)]

use rsm_idb::tlv::{Item, Stream};

fn lista_de_nulls(n: usize) -> Vec<u8> {
    let mut b = vec![8u8];
    b.extend_from_slice(&(n as u32).to_le_bytes());
    b.resize(5 + n, 1);
    b
}

#[test]
fn lista_enorme_con_pico_de_memoria_acotado() {
    let n = 32 << 20;
    let data = lista_de_nulls(n);
    // La misma lista enmarcada, como llega por la corriente de IndexedDB o Cache Storage.
    let mut framed = Vec::with_capacity(data.len() + 4);
    framed.extend_from_slice(&(data.len() as u32).to_le_bytes());
    framed.extend_from_slice(&data);
    let before = rsm_sys::process::current_memory_usage().unwrap().peak_working_set;
    assert!(Item::decode(&data).is_none());
    assert!(Stream::default().push(&framed).is_err());
    let after = rsm_sys::process::current_memory_usage().unwrap().peak_working_set;
    // Lo que crea la lectura esta acotado por `MAX_DECODED` (64 MiB) y algo de holgura; sin el
    // arreglo pasaba de 1 GiB.
    let grown = after.saturating_sub(before);
    assert!(grown < 160 << 20, "el pico crecio {} MiB", grown >> 20);
}
