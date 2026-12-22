//! Memoria real al leer una configuracion de Vorbis hostil, medida con un asignador que cuenta:
//! un libro de 2^23 entradas cabe en unos bytes, y lo que pide por entrada se tiene que descontar
//! del presupuesto antes de reservarlo. Va en su propio binario, con una sola prueba: el asignador
//! cuenta todos los hilos.
#![forbid(unsafe_code)]
use rsm_codecs::vorbis::{Error, Ident, MAX_SETUP_BYTES, Setup};
use rsm_sys::alloc::{Counting, live, peak, reset_peak};

#[global_allocator]
static A: Counting = Counting;

/// Escritor de bits de Vorbis (del menos significativo al mas).
#[derive(Default)]
struct W {
    out: Vec<u8>,
    bit: usize,
}

impl W {
    fn put(&mut self, v: u64, n: u32) {
        for i in 0..n {
            if self.bit.is_multiple_of(8) {
                self.out.push(0);
            }
            if (v >> i) & 1 == 1 {
                *self.out.last_mut().unwrap() |= 1 << (self.bit % 8);
            }
            self.bit += 1;
        }
    }
}

#[test]
fn a_huge_codebook_is_refused_before_it_is_built() {
    let mut id = b"\x01vorbis\0\0\0\0\x01".to_vec();
    id.extend(44_100u32.to_le_bytes());
    id.extend([0; 12]);
    id.extend([0x66, 1]);
    let ident = Ident::parse(&id).unwrap();
    // Un libro de 2^23 entradas de 23 bits (un arbol completo) en modo ordenado: unos bytes.
    let mut w = W::default();
    for &b in b"\x05vorbis" {
        w.put(u64::from(b), 8);
    }
    w.put(0, 8);
    w.put(0x56_4342, 24);
    w.put(1, 16);
    w.put(1 << 23, 24);
    w.put(1, 1);
    w.put(22, 5);
    w.put(1 << 23, 24);
    w.put(0, 4);
    w.put(0, 64);
    assert!(w.out.len() < 40);
    let base = live();
    reset_peak();
    // Las longitudes (8 MiB) caben; la lista de palabras largas (12 bytes cada una) no.
    assert_eq!(Setup::parse(&ident, &w.out).err(), Some(Error::TooLarge));
    let used = peak() - base;
    assert!(used <= MAX_SETUP_BYTES, "{used} bytes");
    assert!(used >= 8 << 20, "{used} bytes");
}
