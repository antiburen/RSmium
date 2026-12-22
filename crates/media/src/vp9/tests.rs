//! Pruebas del analizador de VP9 para hardware: cabeceras escritas a mano, supertramas, el
//! estado entre fotogramas y entradas hostiles. La conformidad con el hardware la prueban los
//! vectores oficiales en `crates/browser/tests/vp9.rs`.

use super::header::{Header, Persist, returns_picture, superframe};
use super::*;

/// Escritor de bits del mas significativo al menos.
#[derive(Default)]
struct Bits {
    out: Vec<u8>,
    n: usize,
}

impl Bits {
    fn put(&mut self, v: u32, bits: u32) -> &mut Self {
        for i in (0..bits).rev() {
            if self.n.is_multiple_of(8) {
                self.out.push(0);
            }
            if (v >> i) & 1 == 1 {
                *self.out.last_mut().unwrap() |= 0x80 >> (self.n % 8);
            }
            self.n += 1;
        }
        self
    }
    /// `su(n)`.
    fn su(&mut self, v: i32, bits: u32) -> &mut Self {
        self.put(v.unsigned_abs(), bits).put(u32::from(v < 0), 1)
    }
}

/// Lo comun a toda cabecera desde `refresh_frame_context`: filtro con deltas, cuantizador con
/// un delta de luma, segmentos con datos, sin teselas extra y cabecera comprimida de 5 bytes.
fn tail(b: &mut Bits, ctx: u32) {
    tail_with(b, ctx, false);
}

/// Como [`tail`]; `wide`: el ancho admite columnas de teselas y hay que decir que no se suman.
fn tail_with(b: &mut Bits, ctx: u32, wide: bool) {
    b.put(1, 1).put(0, 1).put(ctx, 2); // refresh_frame_context, frame_parallel, frame_context_idx
    b.put(10, 6).put(2, 3); // filter_level, sharpness
    b.put(1, 1).put(1, 1); // lf delta enabled, update
    b.put(1, 1).su(5, 6).put(0, 1).put(0, 1).put(1, 1).su(-2, 6); // ref_deltas[0] = 5, [3] = -2
    b.put(0, 1).put(1, 1).su(3, 6); // mode_deltas[1] = 3
    b.put(60, 8); // base_q_idx
    b.put(1, 1).su(-3, 4).put(0, 1).put(0, 1); // delta_q_y_dc = -3
    b.put(1, 1); // segmentation_enabled
    b.put(1, 1); // update_map
    for p in [10, 20, 30, 40, 50, 60, 70] {
        b.put(1, 1).put(p, 8);
    }
    b.put(0, 1); // temporal_update
    b.put(1, 1).put(1, 1); // update_data, abs_delta
    for seg in 0..8 {
        for f in 0..4 {
            if seg == 1 && f == 0 {
                b.put(1, 1).put(40, 8).put(1, 1); // segmento 1: cuantizador -40
            } else if seg == 2 && f == 3 {
                b.put(1, 1); // segmento 2: saltar
            } else {
                b.put(0, 1);
            }
        }
    }
    // tile_info: 352 de ancho no permite columnas extra; filas: 0.
    if wide {
        b.put(0, 1);
    }
    b.put(0, 1);
    b.put(5, 16); // header_size_in_bytes
}

const W: u32 = 352;
const H: u32 = 288;

/// Fotograma clave de 352x288 con su cabecera comprimida y algo de datos de teselas.
fn key_frame() -> Vec<u8> {
    let mut b = Bits::default();
    b.put(2, 2).put(0, 1).put(0, 1); // frame_marker, perfil 0
    b.put(0, 1).put(0, 1).put(1, 1).put(0, 1); // show_existing, key, show_frame, error_res
    b.put(0x49_83_42, 24); // sync
    b.put(2, 3).put(0, 1); // color_space BT.709, color_range
    b.put(W - 1, 16).put(H - 1, 16).put(0, 1);
    tail(&mut b, 2);
    let mut v = b.out;
    v.extend_from_slice(&[0xAA; 5]);
    v.extend_from_slice(&[0x55; 20]);
    v
}

/// Fotograma inter que refresca las ranuras de `refresh` y usa las ranuras 0, 1 y 2.
fn inter_frame(refresh: u32, show: bool) -> Vec<u8> {
    let mut b = Bits::default();
    b.put(2, 2).put(0, 1).put(0, 1);
    b.put(0, 1).put(1, 1).put(u32::from(show), 1).put(0, 1);
    if !show {
        b.put(0, 1); // intra_only
    }
    b.put(1, 2); // reset_frame_context
    b.put(refresh, 8);
    for i in 0..3 {
        b.put(i, 3).put(u32::from(i == 2), 1);
    }
    b.put(1, 1); // tamano de la primera referencia
    b.put(0, 1); // render_size
    b.put(1, 1); // allow_high_precision_mv
    b.put(0, 1).put(0, 2); // interp_filter literal 0: EIGHTTAP_SMOOTH (1)
    tail(&mut b, 1);
    let mut v = b.out;
    v.extend_from_slice(&[0xAA; 5]);
    v.extend_from_slice(&[0x33; 10]);
    v
}

/// Inter visible de `w` x `h` dicho en la cabecera (no tomado de una referencia) sobre las
/// ranuras 0, 1 y 2.
fn inter_sized(w: u32, h: u32) -> Vec<u8> {
    let mut b = Bits::default();
    b.put(2, 2).put(0, 1).put(0, 1);
    b.put(0, 1).put(1, 1).put(1, 1).put(0, 1);
    b.put(1, 2).put(0, 8);
    for i in 0..3 {
        b.put(i, 3).put(0, 1);
    }
    b.put(0, 3); // ningun tamano de referencia
    b.put(w - 1, 16).put(h - 1, 16).put(0, 1);
    b.put(1, 1).put(0, 1).put(0, 2);
    tail(&mut b, 1);
    let mut v = b.out;
    v.extend_from_slice(&[0xAA; 5]);
    v.extend_from_slice(&[0x33; 10]);
    v
}

/// Solo intra de perfil 0, oculto, de `w` x `h`, que refresca las ranuras de `refresh`.
fn intra_only(w: u32, h: u32, refresh: u32) -> Vec<u8> {
    let mut b = Bits::default();
    b.put(2, 2).put(0, 1).put(0, 1);
    b.put(0, 1).put(1, 1).put(0, 1).put(0, 1); // no clave, oculto
    b.put(1, 1).put(0, 2).put(0x49_83_42, 24); // intra_only, reset_frame_context, sync
    b.put(refresh, 8).put(w - 1, 16).put(h - 1, 16).put(0, 1);
    tail(&mut b, 0);
    let mut v = b.out;
    v.extend_from_slice(&[0xAA; 5]);
    v.extend_from_slice(&[0x55; 10]);
    v
}

/// Seccion 7.2: cada referencia de un inter, entre 1/16 y el doble del fotograma. Se comprueba
/// en las tres, se usen o no: el controlador no sabe cuales y fuera de eso no esta definido.
#[test]
fn reference_scaling_is_bounded() {
    let mut d = Decoder::new();
    d.feed(&key_frame(), 0, 1).unwrap();
    // La ranura 0 pasa a 16x16; la 1 y la 2 siguen en 352x288.
    assert!(d.feed(&intra_only(16, 16, 1), 1, 1).is_ok());
    assert_eq!(d.feed(&inter_sized(W, H), 2, 1), Err(Error::Invalid("referencia con una escala fuera de 1/16 a 2")), "352 > 16 * 16");
    // Y al reves: 16x16 sobre referencias de 352 (mas del doble).
    let mut d = Decoder::new();
    d.feed(&key_frame(), 0, 1).unwrap();
    d.feed(&intra_only(16, 16, 1), 1, 1).unwrap();
    assert_eq!(d.feed(&inter_frame(0, true), 2, 1), Err(Error::Invalid("referencia con una escala fuera de 1/16 a 2")));
    // Dentro de los limites (mitad), bien.
    let mut d = Decoder::new();
    d.feed(&key_frame(), 0, 1).unwrap();
    assert!(d.feed(&inter_sized(W / 2, H / 2), 1, 1).is_ok());
}

/// Un inter mayor que las superficies reservadas no se decodifica (haria falta otra
/// configuracion, que solo trae un fotograma clave o uno solo intra).
#[test]
fn inter_larger_than_the_surfaces_is_an_error() {
    let mut d = Decoder::new();
    d.feed(&key_frame(), 0, 1).unwrap();
    assert_eq!(d.feed(&inter_sized(W * 2, H * 2), 1, 1), Err(Error::Invalid("fotograma mayor que las superficies sin fotograma clave")));
}

fn show_existing(slot: u32) -> Vec<u8> {
    Bits::default().put(2, 2).put(0, 2).put(1, 1).put(slot, 3).out.clone()
}

#[test]
fn key_frame_header() {
    let mut p = Persist::default();
    let data = key_frame();
    let h = header::parse(&data, &mut p).unwrap();
    assert_eq!((h.width, h.height, h.frame_type, h.show_frame, h.intra()), (W, H, 0, true, true));
    assert_eq!((h.lf_level, h.lf_sharpness, h.lf_delta_enabled, h.lf_delta_update), (10, 2, true, true));
    assert_eq!(p.ref_deltas, [5, 0, -1, -2]);
    assert_eq!(p.mode_deltas, [0, 3]);
    assert_eq!((h.base_q_idx, h.delta_q_y_dc, h.delta_q_uv_dc, h.delta_q_uv_ac), (60, -3, 0, 0));
    assert_eq!((h.seg_enabled, h.seg_update_map, h.seg_temporal_update, p.seg_abs_delta), (true, true, false, true));
    assert_eq!(h.seg_tree_probs, [10, 20, 30, 40, 50, 60, 70]);
    assert_eq!(h.seg_pred_probs, [255; 3]);
    assert_eq!((p.feature_enabled[1][0], p.feature_data[1][0], p.feature_enabled[2][3]), (true, -40, true));
    assert_eq!((h.tile_cols_log2, h.tile_rows_log2, h.compressed_size), (0, 0, 5));
    assert_eq!((h.refresh_frame_context, h.frame_context_idx), (true, 2));
    assert_eq!((h.color_space, p.bit_depth, p.subsampling), (2, 8, (1, 1)));
    // 2+2+4+24+4+33 bits de antes de `refresh_frame_context`, y lo de `tail`.
    assert_eq!(h.uncompressed_size, data.len() - 25);
    // Un fotograma clave parte de los valores por defecto (setup_past_independence): lo que el
    // flujo no cambia no se arrastra del fotograma anterior.
    let mut old = Persist { ref_deltas: [9; 4], mode_deltas: [9; 2], ..Persist::default() };
    old.feature_enabled[5] = [true; 4];
    old.feature_data[5] = [7; 4];
    header::parse(&data, &mut old).unwrap();
    assert_eq!((old.ref_deltas, old.mode_deltas), ([5, 0, -1, -2], [0, 3]));
    assert_eq!((old.feature_enabled[5], old.feature_data[5]), ([false; 4], [0; 4]));
}

/// Los campos de `DXVA_PicParams_VP9` en su sitio (los desplazamientos de `dxva.h`).
#[test]
fn pic_params_layout() {
    let mut p = Persist::default();
    let h = header::parse(&key_frame(), &mut p).unwrap();
    let s = dxva::Surfaces { current: 3, ref_map: [dxva::NO_PIC; 8], ref_size: [(0, 0); 8], use_prev_mvs: false, feedback: 0x0102_0304 };
    let b = dxva::pic_params(&h, &p, &s);
    assert_eq!(b.len(), dxva::PIC_PARAMS_LEN);
    let u16_at = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
    let u32_at = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    assert_eq!((b[0], b[1]), (3, 0));
    // frame_type 0, show_frame, subsampling x e y, refresh_frame_context; frame_context_idx 0
    // aunque la cabecera diga 2 (fotograma clave).
    assert_eq!(u16_at(2), 0b10 | 0b1000 | 0b1_0000 | 0b100_0000);
    assert_eq!((u32_at(4), u32_at(8)), (W, H));
    assert_eq!(&b[12..16], &[0, 0, 0, 0]);
    assert_eq!(&b[16..24], &[dxva::NO_PIC; 8]);
    assert_eq!(&b[88..91], &[dxva::NO_PIC; 3]);
    assert_eq!((b[95], b[96], b[97]), (10, 2, 0b11));
    assert_eq!(&b[98..104], &[5, 0, 0xFF, 0xFE, 0, 3]);
    assert_eq!((u16_at(104), b[106] as i8, b[107], b[108]), (60, -3, 0, 0));
    assert_eq!(b[109], 0b1011);
    assert_eq!(&b[110..117], &[10, 20, 30, 40, 50, 60, 70]);
    assert_eq!(&b[117..120], &[255; 3]);
    // feature_data[1][0] = -40; feature_mask del segmento 1 (cuantizador) y del 2 (saltar).
    assert_eq!(i16::from_le_bytes([b[128], b[129]]), -40);
    assert_eq!((b[185], b[186]), (0b0001, 0b1000));
    assert_eq!((b[192], b[193]), (0, 0));
    assert_eq!(usize::from(u16_at(194)), h.uncompressed_size);
    assert_eq!(u16_at(196), 5);
    assert_eq!(u32_at(204), 0x0102_0304);
    assert_eq!(dxva::slice(77), [0, 0, 0, 0, 77, 0, 0, 0, 0, 0]);
}

#[test]
fn decoder_events_and_references() {
    let mut d = Decoder::new();
    assert_eq!(d.surfaces(), 0);
    let key = key_frame();
    let ev = d.feed(&key, 100, 33).unwrap();
    assert_eq!(ev[0], Event::Configure { width: W, height: H, ten_bit: false, surfaces: SURFACES });
    let Event::Decode(job) = &ev[1] else { panic!("{ev:?}") };
    assert_eq!((job.slot, job.bitstream.as_slice(), job.qmatrix.is_none()), (0, key.as_slice(), true));
    assert_eq!(job.slices, dxva::slice(key.len() as u32));
    assert_eq!(ev[2], Event::Output { slot: 0, time: 100, duration: 33, crop: (0, 0, W, H), color: Default::default() });
    assert_eq!(ev.len(), 3);
    // Un inter oculto que refresca la ranura 1 y otro visible que no refresca nada, en una
    // supertrama: se decodifican los dos y solo se entrega el visible.
    let hidden = inter_frame(0b10, false);
    let shown = inter_frame(0, true);
    let ev = d.feed(&superframe_of(&[&hidden, &shown]), 133, 33).unwrap();
    let jobs: Vec<&Job> = ev
        .iter()
        .filter_map(|e| match e {
            Event::Decode(j) => Some(j),
            _ => None,
        })
        .collect();
    assert_eq!(jobs.len(), 2);
    assert_eq!((jobs[0].slot, jobs[1].slot), (1, 2));
    // Antes del oculto todas las ranuras apuntan a la superficie 0; despues, la 1 a la 1.
    assert_eq!(&jobs[0].pic_params[16..24], &[0; 8]);
    assert_eq!(&jobs[1].pic_params[16..24], &[0, 1, 0, 0, 0, 0, 0, 0]);
    // frame_refs (ranuras 0, 1 y 2), signo de la tercera, tamanos de las ranuras y filtro.
    assert_eq!(&jobs[1].pic_params[88..95], &[0, 1, 0, 0, 0, 0, 1]);
    assert_eq!(u32::from_le_bytes(jobs[1].pic_params[24..28].try_into().unwrap()), W);
    assert_eq!(jobs[1].pic_params[14], 1);
    // use_prev_in_find_mvs: tras el oculto no (no se mostro); tras la clave visible, si.
    assert_eq!((jobs[0].pic_params[97] & 0b100, jobs[1].pic_params[97] & 0b100), (0b100, 0));
    assert_eq!(ev.last(), Some(&Event::Output { slot: 2, time: 133, duration: 33, crop: (0, 0, W, H), color: Default::default() }));
    // show_existing_frame de la ranura 1: la superficie 1, sin decodificar.
    assert_eq!(
        d.feed(&show_existing(1), 166, 33).unwrap(),
        [Event::Output { slot: 1, time: 166, duration: 33, crop: (0, 0, W, H), color: Default::default() }]
    );
}

/// Indice de supertrama (anexo B) con tamanos de 2 bytes.
fn superframe_of(frames: &[&[u8]]) -> Vec<u8> {
    let marker = 0xC0 | (1 << 3) | (frames.len() as u8 - 1);
    let mut v: Vec<u8> = frames.concat();
    v.push(marker);
    for f in frames {
        v.extend_from_slice(&(f.len() as u16).to_le_bytes());
    }
    v.push(marker);
    v
}

/// El proceso de medios cuenta fotogramas por llegar solo por los paquetes que devuelven imagen:
/// contado otro (un oculto suelto, o lo anterior al primer fotograma clave) llenaria el cupo para
/// siempre. Se compara con lo que hace el decodificador, tambien tras un salto.
#[test]
fn which_packets_return_a_picture() {
    let (hidden, shown, key) = (inter_frame(0b10, false), inter_frame(0, true), key_frame());
    let before_key = [shown.clone(), show_existing(0), hidden.clone(), superframe_of(&[&hidden, &shown])];
    let after_key = [
        key.clone(),
        shown.clone(),
        hidden.clone(),
        show_existing(1),
        superframe_of(&[&hidden, &shown]),
        superframe_of(&[&hidden, &show_existing(1)]),
        superframe_of(&[&hidden, &hidden]),
    ];
    let (mut d, mut need_key) = (Decoder::new(), true);
    let check = |d: &mut Decoder, need_key: &mut bool, packets: &[Vec<u8>]| -> Vec<bool> {
        packets
            .iter()
            .map(|p| {
                let out = d.feed(p, 0, 1).unwrap().iter().any(|e| matches!(e, Event::Output { .. }));
                assert_eq!(returns_picture(p, need_key), out, "{:02x?}", &p[..p.len().min(4)]);
                out
            })
            .collect()
    };
    assert_eq!(check(&mut d, &mut need_key, &before_key), [false; 4]);
    assert_eq!(check(&mut d, &mut need_key, &after_key), [true, true, false, true, true, true, false]);
    // Tras un salto, otra vez nada hasta el fotograma clave.
    d.flush();
    need_key = true;
    assert_eq!(check(&mut d, &mut need_key, &before_key), [false; 4]);
    assert_eq!(check(&mut d, &mut need_key, &[superframe_of(&[&key, &shown])]), [true]);
    // Un solo intra (oculto, perfil 0) tambien arranca.
    let intra = Bits::default().put(2, 2).put(0, 2).put(0, 1).put(1, 1).put(0, 1).put(0, 1).put(1, 1).out.clone();
    let mut need_key = true;
    assert!(!returns_picture(&intra, &mut need_key) && !need_key);
    // Perfil 3: un bit reservado antes de show_existing_frame.
    let p3 = Bits::default().put(2, 2).put(1, 1).put(1, 1).put(0, 1).put(1, 1).put(0, 3).out.clone();
    assert!(returns_picture(&p3, &mut false));
    let p3_hidden = Bits::default().put(2, 2).put(1, 1).put(1, 1).put(0, 1).put(0, 1).put(1, 1).put(0, 1).out.clone();
    assert!(!returns_picture(&p3_hidden, &mut false));
    // Sin marca de fotograma o truncado: nada, sin panico.
    assert!(!returns_picture(&[0x00], &mut false));
    assert!(!returns_picture(&[], &mut false));
}

#[test]
#[allow(clippy::single_range_in_vec_init)] // tramos de bytes, no sus indices
fn superframe_index() {
    let (a, b) = (vec![1u8; 7], vec![2u8; 300]);
    let sf = superframe_of(&[&a, &b]);
    assert_eq!(superframe(&sf), [0..7, 7..307]);
    // Sin indice, o con uno que no cuadra: el paquete entero.
    assert_eq!(superframe(&a), [0..7]);
    let mut bad = sf.clone();
    let n = bad.len();
    bad[n - 6] ^= 1;
    assert_eq!(superframe(&bad), [0..n]);
    let mut long = sf.clone();
    long[n - 4] = 0xFF;
    long[n - 3] = 0xFF;
    assert_eq!(superframe(&long), [0..n]);
    // Un tamano 0 no es un fotograma.
    assert_eq!(superframe(&superframe_of(&[&a, &[], &b])), [0..7, 7..307]);
    assert!(superframe(&[]).is_empty());
}

#[test]
fn waits_for_a_key_frame_after_an_error_or_a_flush() {
    let mut d = Decoder::new();
    // Sin clave aun, un inter se salta sin error.
    assert_eq!(d.feed(&inter_frame(1, true), 0, 1), Ok(vec![]));
    d.feed(&key_frame(), 0, 1).unwrap();
    assert_eq!(d.feed(&inter_frame(1, true), 1, 1).unwrap().len(), 2);
    // Truncado: error, y lo que sigue se salta hasta la siguiente clave.
    let key = key_frame();
    assert!(d.feed(&key[..10], 2, 1).is_err());
    assert_eq!(d.feed(&inter_frame(1, true), 3, 1), Ok(vec![]));
    let ev = d.feed(&key, 4, 1).unwrap();
    assert!(matches!(ev[0], Event::Decode(_)), "mismo tamano: sin reconfigurar: {ev:?}");
    d.flush();
    assert_eq!(d.feed(&inter_frame(1, true), 5, 1), Ok(vec![]));
    assert_eq!(d.feed(&show_existing(0), 6, 1), Ok(vec![]));
}

#[test]
fn rejects_what_the_hardware_does_not_do() {
    // Perfil 1 (4:4:4 a 8 bits) en un fotograma clave.
    let mut b = Bits::default();
    b.put(2, 2).put(1, 1).put(0, 1).put(0, 1).put(0, 1).put(1, 1).put(0, 1).put(0x49_83_42, 24);
    b.put(2, 3).put(0, 1).put(0, 1).put(0, 1).put(0, 1); // 4:4:4
    b.put(W - 1, 16).put(H - 1, 16).put(0, 1);
    tail(&mut b, 0);
    let mut v = b.out.clone();
    v.extend_from_slice(&[0; 8]);
    assert!(matches!(Decoder::new().feed(&v, 0, 1), Err(Error::Unsupported(_))));
    // Perfil 1 con 4:2:0: no existe (los perfiles 1 y 3 son los que no son 4:2:0).
    let mut b = Bits::default();
    b.put(2, 2).put(1, 1).put(0, 1).put(0, 1).put(0, 1).put(1, 1).put(0, 1).put(0x49_83_42, 24);
    b.put(2, 3).put(0, 1).put(1, 1).put(1, 1).put(0, 1); // 4:2:0
    b.put(W - 1, 16).put(H - 1, 16).put(0, 1);
    tail(&mut b, 0);
    let mut v = b.out.clone();
    v.extend_from_slice(&[0; 8]);
    assert_eq!(Decoder::new().feed(&v, 0, 1), Err(Error::Invalid("4:2:0 en un perfil 1 o 3")));
    // Un inter de otro perfil sobre superficies de perfil 0.
    let mut d = Decoder::new();
    d.feed(&key_frame(), 0, 1).unwrap();
    let mut other = inter_frame(0, true);
    other[0] |= 0b0010_0000; // profile_low_bit = 1
    assert_eq!(d.feed(&other, 1, 1), Err(Error::Invalid("fotograma inter de otro perfil")));
    // Mas pixeles de los que se decodifican, aunque cada lado quepa.
    let mut b = Bits::default();
    b.put(2, 2).put(0, 1).put(0, 1).put(0, 1).put(0, 1).put(1, 1).put(0, 1).put(0x49_83_42, 24);
    b.put(2, 3).put(0, 1);
    b.put(8191, 16).put(8191, 16).put(0, 1);
    tail_with(&mut b, 0, true);
    let mut v = b.out.clone();
    v.extend_from_slice(&[0; 8]);
    assert_eq!(Decoder::new().feed(&v, 0, 1), Err(Error::Unsupported("fotograma demasiado grande para el hardware")));
    // Una cabecera comprimida que no cabe.
    let mut key = key_frame();
    key.truncate(key.len() - 21);
    assert!(matches!(Decoder::new().feed(&key, 0, 1), Err(Error::Invalid(_))));
    // Marca de fotograma mala.
    assert!(matches!(Decoder::new().feed(&[0x00; 40], 0, 1), Err(Error::Invalid(_))));
}

/// Entradas mutadas con semilla fija: nunca un panico, nunca mas eventos de los que caben y las
/// superficies siempre dentro de las reservadas.
#[test]
fn hostile_input_is_bounded() {
    let mut seed = 0x5EED_0F0Cu64;
    let mut next = || {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize
    };
    let base = [key_frame(), inter_frame(0b101, false), inter_frame(0, true), show_existing(2), intra_only(16, 16, 1), inter_sized(W / 2, H / 2)];
    let mut d = Decoder::new();
    let mut configured = (0, 0);
    for round in 0..3000 {
        let mut p = base[round % base.len()].clone();
        for _ in 0..next() % 6 {
            let at = next() % p.len();
            p[at] ^= 1 << (next() % 8);
        }
        if next() % 7 == 0 {
            p.truncate(next() % (p.len() + 1));
        }
        if let Ok(ev) = d.feed(&p, round as i64, 1) {
            assert!(ev.len() <= 1 + 2 * 8, "{ev:?}");
            for e in ev {
                match e {
                    Event::Decode(j) => {
                        assert!(j.slot < SURFACES);
                        // Nunca un fotograma mayor que las superficies de la ultima configuracion.
                        let (w, h) = (u32::from_le_bytes(j.pic_params[4..8].try_into().unwrap()), u32::from_le_bytes(j.pic_params[8..12].try_into().unwrap()));
                        assert!(w <= configured.0 && h <= configured.1, "{w}x{h} con superficies de {configured:?}");
                        assert_eq!(j.pic_params.len(), dxva::PIC_PARAMS_LEN);
                        assert!(j.pic_params[16..24].iter().all(|&s| s < SURFACES || s == dxva::NO_PIC));
                    }
                    Event::Output { slot, crop, .. } => {
                        assert!(slot < SURFACES);
                        assert!(crop.2 >= 1 && crop.3 >= 1 && crop.2 <= MAX_SIDE && crop.3 <= MAX_SIDE);
                    }
                    Event::Configure { width, height, surfaces, .. } => {
                        assert!(width <= MAX_SIDE && height <= MAX_SIDE && surfaces == SURFACES);
                        assert!(u64::from(width) * u64::from(height) <= crate::MAX_VIDEO_PIXELS);
                        configured = (width, height);
                    }
                }
            }
        }
    }
    let _ = Header::default();
}
