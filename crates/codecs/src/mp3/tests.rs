use super::*;
use rsm_sys::media::{ByteSource, Container, Demuxed, Demuxer, MediaWriter, StreamKind, TICKS_PER_SECOND};
use std::sync::Arc;
use std::time::Duration;

/// Escribe bits del mas significativo al menos.
#[derive(Default)]
struct BitWriter {
    out: Vec<u8>,
    n: usize,
}

impl BitWriter {
    fn put(&mut self, v: u32, bits: u32) {
        for i in (0..bits).rev() {
            if self.n.is_multiple_of(8) {
                self.out.push(0);
            }
            let last = self.out.len() - 1;
            self.out[last] |= (((v >> i) & 1) as u8) << (7 - (self.n % 8));
            self.n += 1;
        }
    }
}

#[test]
fn headers_of_all_versions() {
    // MPEG-1 128 kb/s 44,1 kHz estereo conjunto, sin CRC, con relleno.
    let h = Header::parse(&[0xFF, 0xFB, 0x92, 0x64]).unwrap();
    assert_eq!((h.version, h.sample_rate, h.bitrate_kbps, h.mode, h.mode_ext, h.crc, h.len), (Version::Mpeg1, 44_100, 128, Mode::JointStereo, 2, false, 418));
    assert_eq!((h.channels(), h.samples(), h.side_len()), (2, 1152, 32));
    // MPEG-2 64 kb/s 22,05 kHz mono con CRC; MPEG-2.5 32 kb/s 11,025 kHz mono.
    let h = Header::parse(&[0xFF, 0xF2, 0x80, 0xC0]).unwrap();
    assert_eq!((h.version, h.sample_rate, h.crc, h.len, h.samples(), h.side_len()), (Version::Mpeg2, 22_050, true, 208, 576, 9));
    let h = Header::parse(&[0xFF, 0xE3, 0x40, 0xC0]).unwrap();
    assert_eq!((h.version, h.sample_rate, h.len), (Version::Mpeg25, 11_025, 208));
    // Capas I y II, formato libre, tasa 15, frecuencia 3 y version reservada: no.
    for b in [[0xFF, 0xFF, 0x90, 0], [0xFF, 0xFD, 0x90, 0], [0xFF, 0xFB, 0x00, 0], [0xFF, 0xFB, 0xF0, 0], [0xFF, 0xFB, 0x9C, 0], [0xFF, 0xEB, 0x90, 0]] {
        assert_eq!(Header::parse(&b), None, "{b:x?}");
    }
}

#[test]
fn side_info_mpeg1_stereo() {
    let h = Header::parse(&[0xFF, 0xFB, 0x90, 0x44]).unwrap();
    let mut w = BitWriter::default();
    w.put(300, 9); // main_data_begin
    w.put(0, 3);
    w.put(0b1010, 4); // scfsi canal 0
    w.put(0b0101, 4);
    for gr in 0..2 {
        for ch in 0..2u32 {
            w.put(1000 + ch, 12);
            w.put(200, 9);
            w.put(150, 8);
            w.put(7, 4);
            if gr == 1 && ch == 1 {
                // Bloques cortos mezclados.
                w.put(1, 1);
                w.put(2, 2);
                w.put(1, 1);
                w.put(5, 5);
                w.put(6, 5);
                for g in [1, 2, 3] {
                    w.put(g, 3);
                }
            } else {
                w.put(0, 1);
                for t in [1, 2, 3] {
                    w.put(t, 5);
                }
                w.put(9, 4);
                w.put(5, 3);
            }
            w.put(1, 1);
            w.put(0, 1);
            w.put(1, 1);
        }
    }
    assert_eq!(w.out.len(), 32);
    let s = SideInfo::parse(&h, &w.out).unwrap();
    assert_eq!(s.main_data_begin, 300);
    assert_eq!(s.scfsi, [[true, false, true, false], [false, true, false, true]]);
    let g = s.granules[0][1];
    assert_eq!((g.part2_3_length, g.big_values, g.global_gain, g.scalefac_compress, g.block_type), (1001, 200, 150, 7, 0));
    assert_eq!((g.table_select, g.region0_count, g.region1_count, g.preflag, g.scalefac_scale, g.count1table_select), ([1, 2, 3], 9, 5, true, false, true));
    let g = s.granules[1][1];
    assert_eq!(
        (g.block_type, g.mixed_block, g.table_select[..2].to_vec(), g.subblock_gain, g.region0_count, g.region1_count),
        (2, true, vec![5, 6], [1, 2, 3], 7, 13)
    );
    // Corto, y uno que no lo es.
    assert_eq!(SideInfo::parse(&h, &w.out[..31]), Err(Error::InvalidFrame));
}

#[test]
fn side_info_rejects_what_cannot_be() {
    let h = Header::parse(&[0xFF, 0xF3, 0x80, 0xC0]).unwrap();
    // MPEG-2 mono: 8 + 1 bits, un granulo con `scalefac_compress` de 9 bits.
    let side = |big: u32, wsf: bool, block: u32, table: u32| {
        let mut w = BitWriter::default();
        w.put(0, 9);
        w.put(10, 12);
        w.put(big, 9);
        w.put(0, 8);
        w.put(300, 9);
        w.put(u32::from(wsf), 1);
        if wsf {
            w.put(block, 2);
            w.put(0, 1);
            w.put(table, 5);
            w.put(table, 5);
            w.put(0, 9);
        } else {
            w.put(table, 5);
            w.put(table, 5);
            w.put(table, 5);
            w.put(0, 7);
        }
        w.put(0, 2);
        w.out.resize(9, 0);
        SideInfo::parse(&h, &w.out)
    };
    let ok = side(288, false, 0, 1).unwrap();
    assert_eq!((ok.granules[0][0].scalefac_compress, ok.granules[0][0].big_values), (300, 288));
    assert_eq!(side(289, false, 0, 1), Err(Error::InvalidFrame));
    assert_eq!(side(10, false, 0, 4), Err(Error::InvalidFrame));
    assert_eq!(side(10, false, 0, 14), Err(Error::InvalidFrame));
    assert_eq!(side(10, true, 0, 1), Err(Error::InvalidFrame));
    assert!(side(10, true, 2, 1).is_ok());
}

#[test]
fn the_reservoir_joins_frames_and_forgets_after_a_gap() {
    let mut r = Reservoir::default();
    let mut out = Vec::new();
    // La primera trama no puede pedir nada.
    assert_eq!(r.assemble(1, &[1, 2, 3], &mut out), Err(Error::MissingReservoir));
    r.clear();
    r.assemble(0, &[1, 2, 3], &mut out).unwrap();
    assert_eq!(out, [1, 2, 3]);
    r.assemble(2, &[4, 5], &mut out).unwrap();
    assert_eq!(out, [2, 3, 4, 5]);
    // Mas de lo que hay.
    assert_eq!(r.assemble(6, &[6], &mut out), Err(Error::MissingReservoir));
    // Lo de esa trama si se guarda: la siguiente puede usarlo.
    r.assemble(6, &[7], &mut out).unwrap();
    assert_eq!(out, [1, 2, 3, 4, 5, 6, 7]);
    // Nunca guarda mas de lo que se puede pedir.
    r.assemble(0, &vec![9; 3000], &mut out).unwrap();
    assert_eq!(r.buf.len(), MAX_MAIN_DATA_BEGIN);
    r.assemble(MAX_MAIN_DATA_BEGIN, &[], &mut out).unwrap();
    assert_eq!(out.len(), MAX_MAIN_DATA_BEGIN);
    r.clear();
    assert_eq!(r.assemble(1, &[], &mut out), Err(Error::MissingReservoir));
}

#[test]
fn bits_past_the_end_are_zero() {
    let mut b = Bits::new(&[0b1010_0000]);
    assert_eq!(b.read(3), 0b101);
    assert_eq!(b.read(10), 0);
    assert_eq!(b.pos(), 13);
    assert_eq!(b.peek(32), 0);
}

/// Todas las tramas seguidas de `data` con un decodificador nuevo: canales y muestras
/// entrelazadas.
fn decode_all(data: &[u8]) -> (usize, Vec<f32>) {
    let mut d = Decoder::new();
    let (mut pos, mut ch) = (0, 1);
    let mut out = Vec::new();
    let mut pcm = vec![0f32; MAX_FRAME_SAMPLES * 2];
    while let Some(h) = data.get(pos..).and_then(Header::parse) {
        ch = h.channels();
        let n = d.decode(&data[pos..], &mut pcm).unwrap();
        out.extend_from_slice(&pcm[..n * ch]);
        pos += h.len;
    }
    (ch, out)
}

/// Cada par de valores de cada tabla de Huffman, escrito con su codigo, se lee igual (con los
/// bits de `linbits` y el signo), y los cuartetos de las dos tablas tambien.
#[test]
fn every_huffman_code_reads_back() {
    use super::tables::{LINBITS, PAIRS, QUAD_A};
    let luts = huffman::pairs();
    for (t, table) in PAIRS.iter().enumerate() {
        let Some(table) = table else {
            assert!(luts[t].is_none(), "tabla {t}");
            continue;
        };
        let lut = luts[t].as_ref().unwrap();
        let mut w = BitWriter::default();
        let mut want = Vec::new();
        for x in 0..table.n {
            for y in 0..table.n {
                let (code, len) = table.codes[x * table.n + y];
                w.put(code, u32::from(len));
                want.push((x as u16) << 4 | y as u16);
            }
        }
        // Algo detras, para que la ultima lectura no dependa de los ceros del final.
        w.put(0x5A5A, 16);
        let bytes = w.out;
        let mut r = Bits::new(&bytes);
        for &v in &want {
            assert_eq!(lut.decode(&mut r), v, "tabla {t}");
        }
        assert_eq!(r.read(16), 0x5A5A, "tabla {t}: bits de mas o de menos");
        let _ = LINBITS[t];
    }
    let quad = huffman::quad_a();
    let mut w = BitWriter::default();
    for &(code, len) in &QUAD_A {
        w.put(u32::from(code), u32::from(len));
    }
    w.put(0x5A5A, 16);
    let bytes = w.out;
    let mut r = Bits::new(&bytes);
    for v in 0..16 {
        assert_eq!(quad.decode(&mut r), v);
    }
    assert_eq!(r.read(16), 0x5A5A);
}

/// La ventana de sintesis sale de la mitad guardada con la simetria de la norma (tabla B.3 de
/// 11172-3): algunos valores de las dos mitades, y su forma (crece hasta el centro).
#[test]
fn the_synthesis_window_keeps_the_symmetry_of_the_standard() {
    let d = synth::window();
    assert_eq!(d.len(), 512);
    for (i, want) in
        [(0, 0.0), (1, -0.000015259), (64, 0.003250122), (128, 0.031082153), (256, 1.144989014), (384, 0.031082153), (448, 0.003250122), (511, 0.000015259)]
    {
        assert!((f64::from(d[i]) - want).abs() < 1e-8, "D[{i}] = {} y no {want}", d[i]);
    }
    for i in 1..256 {
        let mirror = if i % 64 == 0 { d[512 - i] } else { -d[512 - i] };
        assert_eq!(d[i], mirror, "{i}");
    }
}

/// Valores al azar en [-amp, amp] (generador congruencial).
fn noise(seed: &mut u64, amp: f32) -> f32 {
    *seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
    ((*seed >> 40) as f32 / (1u64 << 23) as f32 - 1.0) * amp
}

/// La matriz de la sintesis por la DCT rapida da lo mismo que por su definicion (con entradas de
/// todo tamano, tambien una sola subbanda y todas iguales).
#[test]
fn the_fast_synthesis_matrix_matches_its_definition() {
    let mut seed = 1;
    let mut cases: Vec<[f32; 32]> = (0..200).map(|i| std::array::from_fn(|_| noise(&mut seed, [1.0, 1e-3, 30.0][i % 3]))).collect();
    cases.extend((0..32).map(|k| std::array::from_fn(|j| f32::from(u8::from(j == k)))));
    cases.push([1.0; 32]);
    for s in &cases {
        let amp = s.iter().fold(0f32, |m, v| m.max(v.abs()));
        let (fast, slow) = (synth::matrix_fast(s), synth::matrix_by_definition(s));
        for i in 0..64 {
            assert!((fast[i] - slow[i]).abs() <= 2e-6 * 32.0 * amp, "V[{i}]: {} y {}", fast[i], slow[i]);
        }
    }
}

/// Las IMDCT larga y corta rapidas dan lo mismo que por su definicion.
#[test]
fn the_fast_imdct_matches_its_definition() {
    let mut seed = 7;
    for n in [18, 6] {
        let mut cases: Vec<Vec<f32>> = (0..300).map(|i| (0..n).map(|_| noise(&mut seed, [1.0, 1e-3, 30.0][i % 3])).collect()).collect();
        cases.extend((0..n).map(|k| (0..n).map(|j| f32::from(u8::from(j == k))).collect()));
        for x in &cases {
            let amp = x.iter().fold(0f32, |m, v| m.max(v.abs()));
            let (fast, slow) = (layer3::imdct_fast(x), layer3::imdct_by_definition(x));
            assert_eq!(fast.len(), 2 * n);
            for i in 0..2 * n {
                assert!((fast[i] - slow[i]).abs() <= 2e-6 * n as f32 * amp, "{n}: [{i}] {} y {}", fast[i], slow[i]);
            }
        }
    }
}

/// Lo que Chrome da con flujos sinteticos en los casos en que Chrome no sigue la norma o Media
/// Foundation hace otra cosa (y que nosotros hacemos como Chrome): la posicion de intensidad de
/// la ultima banda (la de la anterior), las posiciones que la norma da por no validas en MPEG-2
/// (validas), el estereo con tipos de bloque distintos en los dos canales (antes de reordenar),
/// las regiones de Huffman que pasan de las bandas (acaban en la ultima) y los bloques mixtos a
/// 8 kHz. Medido con `decodeAudioData` de Chrome; por canal, la energia y una suma ponderada.
#[test]
fn matches_chrome_where_others_differ() {
    use super::synthetic::{Opts, Rng, stream};
    let o = Opts::new;
    // Nombre, flujo y, por canal, energia y suma ponderada de Chrome.
    type Case = (&'static str, Opts, &'static [(f64, f64)]);
    let cases: [Case; 7] = [
        (
            "intensidad_v1",
            Opts { mode_ext: Some(1), long_only: true, same_blocks: true, ..o(1, 1, 1) },
            &[(1.9624074565427079, -1.604968538471897), (2.0520379635311286, 0.20008944665573283)],
        ),
        (
            "intensidad_v2",
            Opts { mode_ext: Some(1), long_only: true, ..o(2, 0, 1) },
            &[(0.5137632944964673, 0.07506445545659989), (0.9902897996326251, -2.4800749778462765)],
        ),
        (
            "intensidad_v2_cortos",
            Opts { mode_ext: Some(1), same_blocks: true, mixed: false, ..o(2, 2, 1) },
            &[(0.3309674245040946, -0.7557737306880201), (0.025215735203353854, -0.1498199130225985)],
        ),
        (
            "ms_bloques_distintos",
            Opts { mode_ext: Some(2), mixed: false, ..o(1, 0, 1) },
            &[(4.083214489467993, 0.6988933702092074), (4.1196799224369265, -0.8009243160859837)],
        ),
        ("conjunto_v2", Opts { mixed: false, crc: true, ..o(2, 1, 1) }, &[(1.1644531542634715, 1.6161405960364426), (0.8862029807410865, -1.3416344969146687)]),
        ("regiones_fuera", Opts { region_overflow: true, long_only: true, ..o(1, 0, 3) }, &[(2.4478029016953244, 0.5865675531284945)]),
        ("mixtos_8k", o(25, 2, 3), &[(2.3576573961437313, 0.38321503653916816)]),
    ];
    for (k, (name, opts, want)) in cases.into_iter().enumerate() {
        let mut r = Rng(0x5EED + k as u64);
        let (ch, pcm) = decode_all(&stream(&mut r, opts, 12));
        assert_eq!(ch, want.len(), "{name}");
        for (c, &(energy, weighted)) in want.iter().enumerate() {
            let (mut e, mut w) = (0f64, 0f64);
            for (i, v) in pcm.iter().skip(c).step_by(ch).enumerate() {
                let v = f64::from(*v);
                e += v * v;
                w += v * ((i % 97) as f64 + 1.0) / 97.0;
            }
            assert!((e - energy).abs() < 1e-5 * energy && (w - weighted).abs() < 1e-4, "{name}, canal {c}: {e} {w} y no {energy} {weighted}");
        }
    }
}

/// Flujos sinteticos que pasan por cada camino de la sintaxis (las tres versiones, las nueve
/// frecuencias, los cuatro modos, CRC, `scfsi`, bloques cortos y mixtos, medio/lado,
/// `preflag` y un ultimo cuarteto que se sale del granulo, que no se usa) dan lo mismo que el decodificador de Windows, que saca 16 bits: como mucho un
/// paso de 16 bits de diferencia, con lo propio recortado a [-1, 1]. Sin estereo intensidad ni
/// tipos de bloque distintos en estereo conjunto ni bloques mixtos a 8 kHz, en los que Media
/// Foundation hace otra cosa (y Chrome lo que nosotros: ver la prueba anterior).
#[test]
fn matches_media_foundation_on_every_syntax_path() {
    use super::synthetic::{Opts, Rng, stream};
    let mut k = 0u64;
    for version in [1u8, 2, 25] {
        for rate in 0..3 {
            for (mode, mode_ext) in [(0, None), (1, Some(0)), (1, Some(2)), (2, None), (3, None)] {
                k += 1;
                let opts = Opts {
                    mode_ext,
                    crc: k.is_multiple_of(2),
                    cut_quad: k.is_multiple_of(3),
                    same_blocks: true,
                    mixed: !(version == 25 && rate == 2),
                    ..Opts::new(version, rate, mode)
                };
                let mut r = Rng(0xD1F + k);
                let data = stream(&mut r, opts, 16);
                let (_, ch, theirs) = mf_decode(&data).unwrap();
                let (c, mine) = decode_all(&data);
                assert_eq!(ch, c, "{opts:?}");
                // Windows quita el retardo del decodificador (528 muestras).
                let off = 528 * ch;
                assert_eq!(theirs.len() + off, mine.len(), "{opts:?}");
                let worst = theirs.iter().zip(&mine[off..]).map(|(a, b)| (a - b.clamp(-1.0, 1.0)).abs()).fold(0f32, f32::max) * 32768.0;
                assert!(worst < 1.5, "{opts:?}: {worst} pasos de 16 bits");
            }
        }
    }
}

/// Posiciones de intensidad: en MPEG-1, de 0 a 6 (con 7 o mas la banda no es de intensidad); en
/// MPEG-2 todas, tambien la mas alta que la norma da por no valida (como Chrome), con su factor; y
/// la banda 21, sin factor propio, usa el de la 20.
#[test]
fn intensity_positions() {
    let run = |head: [u8; 4], l: [u8; 22], intensity_scale: bool| -> [[f32; GRANULE]; 2] {
        let h = Header::parse(&head).unwrap();
        let g = Granule::default();
        let layout = Layout::new(h.rate_index, &g);
        let sf = Scalefactors { l, intensity_scale, ..Scalefactors::default() };
        let mut xr = [[1f32; GRANULE], [0f32; GRANULE]];
        layer3::stereo(&h, &sf, &layout, &mut xr);
        xr
    };
    let band = |h: [u8; 4], sfb: usize| -> usize {
        let h = Header::parse(&h).unwrap();
        Layout::new(h.rate_index, &Granule::default()).long().nth(sfb).unwrap().0
    };
    // MPEG-1, 44,1 kHz, estereo conjunto con intensidad.
    let v1 = [0xFF, 0xFB, 0x90, 0x50];
    let mut l = [7u8; 22];
    l[3] = 2;
    l[5] = 9;
    l[20] = 2;
    let xr = run(v1, l, false);
    let t = (2.0 * std::f64::consts::PI / 12.0).tan();
    let (kl, kr) = ((t / (1.0 + t)) as f32, (1.0 / (1.0 + t)) as f32);
    assert_eq!((xr[0][band(v1, 3)], xr[1][band(v1, 3)]), (kl, kr));
    for sfb in [0, 5] {
        assert_eq!((xr[0][band(v1, sfb)], xr[1][band(v1, sfb)]), (1.0, 0.0), "banda {sfb}");
    }
    assert_eq!((xr[0][band(v1, 21)], xr[1][band(v1, 21)]), (kl, kr));
    // MPEG-2, 22,05 kHz: la posicion 15 vale (`intensity_scale` 1: io = 1/raiz de 2).
    let v2 = [0xFF, 0xF3, 0x80, 0x50];
    let mut l = [0u8; 22];
    l[4] = 15;
    l[6] = 4;
    l[20] = 3;
    let xr = run(v2, l, true);
    let io = std::f64::consts::FRAC_1_SQRT_2;
    assert_eq!((xr[0][band(v2, 4)], xr[1][band(v2, 4)]), (io.powi(8) as f32, 1.0));
    assert_eq!((xr[0][band(v2, 6)], xr[1][band(v2, 6)]), (1.0, io.powi(2) as f32));
    assert_eq!((xr[0][band(v2, 0)], xr[1][band(v2, 0)]), (1.0, 1.0));
    assert_eq!((xr[0][band(v2, 21)], xr[1][band(v2, 21)]), (io.powi(2) as f32, 1.0));
}

/// Archivos del codificador MP3 de Windows (tono y golpes, que dan bloques cortos y medio/lado)
/// se decodifican como los decodifica Windows.
#[test]
fn matches_media_foundation_on_encoded_files() {
    for (rate, channels) in [(44_100, 2), (48_000, 1), (32_000, 2), (44_100, 1)] {
        let mp3 = encode(rate, channels, 20).unwrap();
        let (_, ch, theirs) = mf_decode(&mp3).unwrap();
        let mut demux = rsm_media::mp3::Demuxer::open(&mp3).unwrap();
        let mut d = Decoder::new();
        let mut pcm = vec![0f32; MAX_FRAME_SAMPLES * 2];
        let mut mine = Vec::new();
        loop {
            match demux.next(&mp3) {
                rsm_media::mp3::Event::Frame { range, .. } => {
                    let n = d.decode(&mp3[range], &mut pcm).unwrap();
                    mine.extend_from_slice(&pcm[..n * ch]);
                }
                rsm_media::mp3::Event::Progress => {}
                rsm_media::mp3::Event::End => break,
            }
        }
        let off = 528 * ch;
        assert_eq!(theirs.len() + off, mine.len(), "{rate} {channels}");
        let worst = theirs.iter().zip(&mine[off..]).map(|(a, b)| (a - b.clamp(-1.0, 1.0)).abs()).fold(0f32, f32::max) * 32768.0;
        assert!(worst < 1.5, "{rate} {channels}: {worst} pasos de 16 bits");
    }
}

/// Tramas validas con bytes cambiados al azar, o bytes al azar con cabeceras validas: ni
/// panicos ni valores no finitos, y cada trama da sus muestras.
#[test]
fn hostile_frames_decode_to_finite_samples() {
    use super::synthetic::{Opts, Rng, stream};
    let mut r = Rng(0xBAD);
    let mut pcm = vec![0f32; MAX_FRAME_SAMPLES * 2];
    for round in 0..300u32 {
        let opts = Opts { crc: round % 3 == 0, ..Opts::new([1, 2, 25][(round % 3) as usize], round / 3 % 3, round / 9 % 4) };
        let mut data = stream(&mut r, opts, 4);
        let flips = 1 + r.next() % 40;
        for _ in 0..flips {
            let i = 4 + (r.next() as usize) % (data.len() - 4);
            if round % 2 == 0 {
                data[i] ^= 1 << (r.next() % 8);
            } else {
                data[i] = r.next() as u8;
            }
        }
        let mut d = Decoder::new();
        let mut pos = 0;
        while let Some(h) = data.get(pos..).and_then(Header::parse) {
            match d.decode(&data[pos..], &mut pcm) {
                Ok(n) => {
                    assert_eq!(n, h.samples());
                    assert!(pcm[..n * h.channels()].iter().all(|v| v.is_finite()), "ronda {round}");
                }
                Err(e) => assert_eq!(e, Error::InvalidFrame, "ronda {round}"),
            }
            pos += h.len.max(1);
        }
    }
}

/// Sin el deposito que pide (a mitad de flujo) la trama sale en silencio con todas sus
/// muestras, y las siguientes, que ya lo tienen, se decodifican.
#[test]
fn a_frame_without_its_reservoir_is_silent() {
    let mp3 = encode(44_100, 1, 10).unwrap();
    let mut demux = rsm_media::mp3::Demuxer::open(&mp3).unwrap();
    let mut frames = Vec::new();
    loop {
        match demux.next(&mp3) {
            rsm_media::mp3::Event::Frame { range, .. } => frames.push(range),
            rsm_media::mp3::Event::Progress => {}
            rsm_media::mp3::Event::End => break,
        }
    }
    // La primera trama que pide algo del deposito.
    let k = frames.iter().position(|f| SideInfo::parse(&Header::parse(&mp3[f.clone()]).unwrap(), &mp3[f.start + 4..]).unwrap().main_data_begin > 0).unwrap();
    let mut d = Decoder::new();
    let mut pcm = vec![1f32; MAX_FRAME_SAMPLES];
    assert_eq!(d.decode(&mp3[frames[k].clone()], &mut pcm), Ok(1152));
    assert!(pcm.iter().all(|&v| v == 0.0));
    let mut loud = false;
    for f in &frames[k + 1..k + 6] {
        assert_eq!(d.decode(&mp3[f.clone()], &mut pcm), Ok(1152));
        loud |= pcm.iter().any(|v| v.abs() > 0.01);
    }
    assert!(loud);
    // Sin sitio o trama cortada.
    let f = &mp3[frames[k].clone()];
    assert_eq!(d.decode(f, &mut pcm[..100]), Err(Error::BufferTooSmall));
    assert_eq!(d.decode(&f[..f.len() - 1], &mut pcm), Err(Error::InvalidFrame));
}

// Comprobacion cruzada con el decodificador de Windows (Media Foundation): solo en pruebas, el
// decodificador propio no depende del sistema. Los archivos los genera el codificador MP3 del
// sistema a partir de senales propias.

/// Senal de prueba: un tono por canal y golpes secos cada cuarto de segundo (bloques cortos).
fn signal(rate: u32, channels: u32, frames: u32) -> Vec<i16> {
    let mut out = Vec::with_capacity((frames * channels) as usize);
    for i in 0..frames {
        let t = f64::from(i) / f64::from(rate);
        for c in 0..channels {
            let f = 440.0 * (1.0 + 0.5 * f64::from(c));
            let mut v = 0.4 * (std::f64::consts::TAU * f * t).sin();
            if i % (rate / 4) < 40 {
                v += if (i / 3) % 2 == 0 { 0.5 } else { -0.5 };
            }
            out.push((v * 32767.0) as i16);
        }
    }
    out
}

/// MP3 de `seconds` decimas de segundo de la senal, con el codificador del sistema.
fn encode(rate: u32, channels: u32, tenths: u32) -> std::io::Result<Vec<u8>> {
    // Una carpeta por llamada: las pruebas corren a la vez y cada una borra la suya.
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("rsm-codecs-mp3-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{rate}-{channels}.mp3"));
    let per = rate / 10;
    let pcm = signal(rate, channels, per * tenths);
    let r = (|| {
        let mut w = MediaWriter::create(&path)?;
        let a = w.add_mp3(rate, channels)?;
        for (i, chunk) in pcm.chunks((per * channels) as usize).enumerate() {
            let bytes: Vec<u8> = chunk.iter().flat_map(|s| s.to_le_bytes()).collect();
            w.write(a, &bytes, i as i64 * TICKS_PER_SECOND / 10, TICKS_PER_SECOND / 10)?;
        }
        w.finish()?;
        std::fs::read(&path)
    })();
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(&dir);
    r
}

struct Mem(Vec<u8>);

impl ByteSource for Mem {
    fn len(&self) -> Option<u64> {
        Some(self.0.len() as u64)
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let pos = (pos as usize).min(self.0.len());
        let n = buf.len().min(self.0.len() - pos);
        buf[..n].copy_from_slice(&self.0[pos..pos + n]);
        Ok(n)
    }
}

/// Lo que decodifica Windows: frecuencia, canales y muestras entrelazadas.
fn mf_decode(data: &[u8]) -> std::io::Result<(u32, usize, Vec<f32>)> {
    let demux = Demuxer::open(Arc::new(Mem(data.to_vec())), Container::Mp3, Duration::from_secs(20))?;
    let audio = demux.streams().iter().find(|s| s.kind == StreamKind::Audio).map(|s| s.index).ok_or(std::io::ErrorKind::InvalidData)?;
    demux.select(audio, true)?;
    let mut dec = demux.audio_decoder(audio)?;
    let mut all = Vec::new();
    let mut pcm = Vec::new();
    let mut pull = |d: &mut rsm_sys::media::AudioDecoder, all: &mut Vec<f32>| -> std::io::Result<()> {
        while d.pull(&mut pcm)?.is_some() {
            all.append(&mut pcm);
        }
        Ok(())
    };
    loop {
        match demux.read()? {
            Demuxed::Packet(p) if p.stream == audio => {
                while !dec.push(&p)? {
                    pull(&mut dec, &mut all)?;
                }
                pull(&mut dec, &mut all)?;
            }
            Demuxed::StreamEnd(_) => break,
            _ => {}
        }
    }
    dec.drain();
    pull(&mut dec, &mut all)?;
    Ok((dec.sample_rate(), dec.channels() as usize, all))
}

/// `2^(e/4)` por tabla y potencia entera da lo mismo que con `powf`.
#[test]
fn gains_match_powf() {
    layer3::exp2_q2_matches_powf();
}
