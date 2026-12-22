//! Memoria real de los decodificadores Opus, medida con un asignador que cuenta, frente a lo que
//! dice `MultiDecoder::bytes_for` (lo que se cuenta en el tope de memoria de la pagina). Va en su
//! propio binario, con una sola prueba: el asignador cuenta todos los hilos.
#![forbid(unsafe_code)]
use rsm_codecs::opus::{Head, MAX_PACKET_SAMPLES, MultiDecoder};
use rsm_sys::alloc::{Counting, live, peak, reset_peak};

#[global_allocator]
static A: Counting = Counting;

#[test]
fn decoders_use_no_more_than_they_count() {
    let mut x = 1u32;
    for (streams, coupled) in [(1usize, 0usize), (1, 1), (2, 1), (8, 0), (4, 4), (8, 8)] {
        let ch = 8.min(streams + coupled);
        let head = Head { channels: ch, pre_skip: 0, output_gain_q8: 0, family: 255, streams, coupled, mapping: (0..ch as u8).collect() };
        let counted = MultiDecoder::bytes_for(&head);
        let mut pcm = vec![0f32; MAX_PACKET_SAMPLES * ch];
        let base = live();
        reset_peak();
        let mut d = MultiDecoder::new(head);
        for k in 0..256u32 {
            // Todos los modos y tamanos: SILK (configuraciones 0 a 11), hibrido (12 a 15) y CELT.
            let mut p = Vec::new();
            for s in 0..streams {
                let body: Vec<u8> = (0..60)
                    .map(|_| {
                        x ^= x << 13;
                        x ^= x >> 17;
                        x ^= x << 5;
                        x as u8
                    })
                    .collect();
                p.push((((k % 32) as u8) << 3) | (u8::from(s < coupled) << 2));
                if s + 1 < streams {
                    // Autodelimitado: la longitud del resto del paquete del flujo.
                    p.push(body.len() as u8);
                }
                p.extend(body);
            }
            let _ = d.decode(&p, &mut pcm);
        }
        let used = peak() - base;
        drop(d);
        assert!(used <= counted, "{streams} flujos ({coupled} acoplados): usa {used}, cuenta {counted}");
        // Y no se cuenta de mas sin medida (menos del doble).
        assert!(counted < used * 2, "{streams} flujos: usa {used}, cuenta {counted}");
    }
}
