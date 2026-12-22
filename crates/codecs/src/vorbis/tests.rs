use super::bits::Bits;
use super::codebook::{Codebook, float32_unpack, lookup1_values};
use super::floor::inverse_db as floor1_inverse_db;
use super::mdct::{Block, Mdct};
use super::*;

#[test]
fn the_floor1_table_matches_the_printed_values() {
    // Seccion 10.1: los dos primeros y los dos ultimos (se calcula con la formula; la tabla impresa
    // difiere como mucho en 1e-6 relativo).
    for (i, want) in [(0, 1.0649863e-07f64), (1, 1.1341951e-07), (254, 0.9389798), (255, 1.0)] {
        let got = f64::from(floor1_inverse_db(i));
        assert!(((got - want) / want).abs() < 1e-6, "{i}: {got} {want}");
    }
}

#[test]
fn the_fast_transform_matches_the_definition() {
    for n in [64usize, 256, 2048] {
        let m = Mdct::new(n);
        let mut s = 0x1234u32;
        let x: Vec<f32> = (0..n / 2)
            .map(|_| {
                s = s.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (s >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            })
            .collect();
        let mut v = vec![0.0f32; n];
        v[..n / 2].copy_from_slice(&x);
        let mut scratch = Vec::new();
        m.inverse(&mut v, n, &mut scratch);
        for (i, &got) in v.iter().enumerate() {
            let want: f64 = (0..n / 2)
                .map(|k| f64::from(x[k]) * (2.0 * std::f64::consts::PI / n as f64 * (i as f64 + 0.5 + n as f64 / 4.0) * (k as f64 + 0.5)).cos())
                .sum();
            assert!((f64::from(got) - want).abs() < 1e-3, "{n} {i}: {got} {want}");
        }
    }
}

#[test]
fn float32_unpack_and_lookup1_values() {
    assert_eq!(float32_unpack(0), 0.0);
    // Mantisa 1, exponente 788: 1.
    assert_eq!(float32_unpack(788 << 21 | 1), 1.0);
    assert_eq!(float32_unpack(0x8000_0000 | 789 << 21 | 3), -6.0);
    assert_eq!(lookup1_values(81, 4), 3);
    assert_eq!(lookup1_values(80, 4), 2);
    assert_eq!(lookup1_values(1, 1), 1);
    assert_eq!(lookup1_values(1 << 24, 1), 1 << 24);
}

/// Escritor de bits (del menos significativo al mas).
#[derive(Default)]
pub(super) struct W {
    pub(super) out: Vec<u8>,
    bit: usize,
}

impl W {
    pub(super) fn put(&mut self, v: u64, n: u32) {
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
fn codewords_are_assigned_lowest_first() {
    // El ejemplo de la seccion 3.2.1: longitudes 2 4 4 4 4 2 3 3.
    let lengths = [2u32, 4, 4, 4, 4, 2, 3, 3];
    let mut w = W::default();
    w.put(0x56_4342, 24);
    w.put(1, 16);
    w.put(8, 24);
    w.put(0, 1);
    w.put(0, 1);
    for l in lengths {
        w.put(u64::from(l - 1), 5);
    }
    w.put(0, 4);
    let mut budget = 1 << 20;
    let book = Codebook::parse(&mut Bits::new(&w.out), &mut budget).unwrap();
    // Palabras: 00 0100 0101 0110 0111 10 110 111 (el primer bit es el de mas a la izquierda).
    let words = ["00", "0100", "0101", "0110", "0111", "10", "110", "111"];
    for (e, word) in words.iter().enumerate() {
        let mut w = W::default();
        for c in word.chars() {
            w.put(u64::from(c == '1'), 1);
        }
        w.put(0, 16);
        let mut r = Bits::new(&w.out);
        assert_eq!(book.decode(&mut r), Some(e), "{word}");
    }
}

#[test]
fn only_complete_trees_are_taken_and_single_entries_sink_one_bit() {
    let book = |lengths: &[Option<u32>]| {
        let mut w = W::default();
        w.put(0x56_4342, 24);
        w.put(1, 16);
        w.put(lengths.len() as u64, 24);
        w.put(0, 1);
        w.put(1, 1);
        for l in lengths {
            match l {
                Some(l) => {
                    w.put(1, 1);
                    w.put(u64::from(l - 1), 5);
                }
                None => w.put(0, 1),
            }
        }
        w.put(0, 4);
        let mut budget = 1 << 20;
        Codebook::parse(&mut Bits::new(&w.out), &mut budget)
    };
    assert!(book(&[Some(1), Some(1), Some(1)]).is_err());
    assert!(book(&[Some(1), Some(2), None, Some(2)]).is_ok());
    // Como Chrome (medido): sin palabras sobrantes, y una entrada sola solo con longitud 1.
    assert!(book(&[Some(1), Some(2)]).is_err());
    assert!(book(&[Some(2), Some(2), Some(2)]).is_err());
    assert!(book(&[None, Some(2), None]).is_err());
    assert!(book(&[None, Some(5), None]).is_err());
    let single = book(&[None, Some(1), None]).unwrap();
    let data = [0xFFu8];
    let mut r = Bits::new(&data);
    for _ in 0..8 {
        assert_eq!(single.decode(&mut r), Some(1));
    }
    assert_eq!(single.decode(&mut r), None);
}

use super::residue::partition;
use super::synthetic::{Opts, Rng, Stream, stream};

/// Lo que da nuestro decodificador: muestras entrelazadas y las de cada paquete (uno que no se
/// puede decodificar no da ninguna).
pub(super) fn decode_stream(s: &Stream) -> Result<(Vec<f32>, Vec<usize>), Error> {
    let id = Ident::parse(&s.headers[0]).ok_or(Error::InvalidHeader)?;
    assert!(is_comment(&s.headers[1]));
    let setup = Setup::parse(&id, &s.headers[2])?;
    let mut d = Decoder::new(id, setup);
    let mut out = Vec::new();
    let mut counts = Vec::new();
    for p in &s.packets {
        let n = d.decode(p).unwrap_or(0);
        counts.push(n);
        for i in 0..n {
            for c in 0..s.channels {
                out.push(d.channel(c)[i]);
            }
        }
    }
    Ok((out, counts))
}

/// Flujos al azar: canales, suelos, tipos de residuo que se usan (bits) y paquetes cortados.
pub(super) const CASES: [(&str, Opts); 8] = [
    ("suelo1_res1_mono", Opts { channels: 1, floor0: false, floor1: true, residues: 2, cut: false }),
    ("suelo1_res2_estereo", Opts { channels: 2, floor0: false, floor1: true, residues: 4, cut: false }),
    ("suelo0_mono", Opts { channels: 1, floor0: true, floor1: false, residues: 2, cut: false }),
    ("suelo0_estereo_res0", Opts { channels: 2, floor0: true, floor1: false, residues: 1, cut: false }),
    ("res0_estereo", Opts { channels: 2, floor0: false, floor1: true, residues: 1, cut: false }),
    ("seis_canales", Opts { channels: 6, floor0: false, floor1: true, residues: 7, cut: false }),
    ("tres_canales_mixto", Opts { channels: 3, floor0: true, floor1: true, residues: 7, cut: false }),
    ("cortados", Opts { channels: 2, floor0: true, floor1: true, residues: 7, cut: true }),
];

fn seed(case: usize, seed: u64) -> Rng {
    Rng(0x5EED + 1000 * case as u64 + seed)
}

/// Lo que da `decodeAudioData` de Chrome con estos flujos en Ogg (granulos con nuestras muestras
/// por paquete), por caso, semilla, muestras y canal de Vorbis: la suma de los cuadrados y la de
/// cada muestra por un peso `(i % 97 + 1) / 97`. Solo los que dan valores finitos y menores que
/// 1e4, y sin los de `cortados` que tienen dos paquetes vacios (Chrome acaba en el segundo, y su
/// ultimo paquete no sale igual).
const CHROME: [Fixture; FIXTURES] = [
    (0, 0, 3584, &[(4.162662759397291e3, 2.1670823614408736e1)]),
    (0, 1, 13952, &[(1.0670622587126536e5, -2.6842567289777364e1)]),
    (0, 2, 14592, &[(1.9060337343416008e5, 5.391687729588406e0)]),
    (0, 3, 4224, &[(3.201836571573865e2, 2.2137015662460464e0)]),
    (0, 4, 8192, &[(1.0157106957961052e4, -6.869475287945224e0)]),
    (1, 0, 5296, &[(3.40722084752866e0, -4.900780254881893e-1), (1.398645551415022e3, -1.3928993000312626e0)]),
    (1, 1, 2016, &[(3.3973000778076096e2, 2.146504209172133e-2), (5.686385066991523e2, -2.20193187299733e0)]),
    (1, 2, 2320, &[(1.454512434362994e2, -4.306585627544633e0), (6.640766966315824e0, -2.361228811444639e0)]),
    (1, 3, 6176, &[(1.4500981238769916e2, -1.199095387486227e1), (1.0980183679327392e3, -4.65862641613622e-1)]),
    (1, 4, 992, &[(0e0, 0e0), (0e0, 0e0)]),
    (4, 0, 3648, &[(3.112653050241914e4, 1.0735630629217829e1), (6.189219012982078e2, 6.40381582832322e-1)]),
    (4, 1, 3872, &[(1.456163664528853e3, -4.7378841383623165e0), (3.265929885653217e2, -8.607900444620109e0)]),
    (4, 2, 2528, &[(8.262050636285458e3, -1.4939662053429368e0), (1.4147480365230697e3, -2.554509909933582e0)]),
    (4, 3, 2416, &[(9.823678523309497e-3, 1.6737825957302305e-2), (1.7773141441935182e4, 3.646570356976478e0)]),
    (4, 4, 12512, &[(2.1274325974871615e4, 6.116732323564326e1), (3.409771246049947e2, 1.8133479531977819e0)]),
    (
        5,
        0,
        11904,
        &[
            (4.777897722246266e5, 1.4224228832525533e1),
            (9.028865381952623e5, -7.725750258197128e1),
            (9.466497274981672e3, -5.20788832767596e0),
            (1.874690579154989e5, 6.42777470112584e0),
            (2.1833879819274228e5, -7.07303770835131e1),
            (4.7483316129012375e4, -4.903621524134198e0),
        ],
    ),
    (
        5,
        2,
        5056,
        &[
            (9.075297708807041e2, 4.139836599248648e0),
            (1.2980290806649714e3, 1.784013812653327e0),
            (2.413033365128652e3, -2.2918835916103037e0),
            (1.3022535049130527e3, 4.565600505237062e0),
            (4.302734432998899e2, 1.6264272456472744e0),
            (1.8601199938575062e3, 3.852132595691291e0),
        ],
    ),
    (
        5,
        3,
        9088,
        &[
            (2.4660938396772588e4, -1.5420194971609234e1),
            (7.534561861954331e2, 4.8017032316327155e0),
            (1.0547086179139146e3, 9.41198701821189e0),
            (9.652090782300031e2, -1.3471109850963716e1),
            (1.2614001840784689e5, -2.386038450136605e1),
            (1.1961428667306662e4, -7.24210228010343e0),
        ],
    ),
    (
        5,
        4,
        6784,
        &[
            (1.3377635618935797e3, -1.064845545019776e0),
            (3.0692510051658533e3, -4.166523694061527e0),
            (4.4447057788816455e4, 1.825455598151266e1),
            (1.0215310543477435e4, -2.4576611991870873e1),
            (2.865273691942707e4, 4.2107325083704616e1),
            (5.226064218657574e2, 2.054329643455949e0),
        ],
    ),
    (6, 0, 15120, &[(9.556826399950047e3, 1.180355135407663e1), (1.3115521068690042e5, -1.0859364285096783e1), (4.717517171172611e4, -1.4061557233579425e1)]),
    (6, 1, 2560, &[(4.7607168852115e2, -1.6374047531954088e0), (1.5582155735558435e3, -1.4342061455750503e0), (2.2193399682729583e2, 9.026422469321976e-2)]),
    (6, 3, 12352, &[(1.5601738438078588e7, 1.7271895944019647e1), (1.9568001957646668e7, 4.012662032107104e2), (2.142875847421337e5, -1.0570059969764725e2)]),
    (7, 2, 1408, &[(4.022952020663405e2, -9.604169509792081e-1), (9.992909612619074e3, -1.651238696689756e0)]),
    (7, 3, 832, &[(0e0, 0e0), (0e0, 0e0)]),
];
const FIXTURES: usize = 24;
/// Caso, semilla, muestras y (suma de cuadrados, suma con peso) de cada canal.
type Fixture = (usize, u64, usize, &'static [(f64, f64)]);

#[test]
fn synthetic_streams_match_chrome() {
    for &(case, s_, len, sums) in &CHROME {
        let (name, o) = CASES[case];
        let s = stream(&mut seed(case, s_), o, 24);
        let (out, _) = decode_stream(&s).unwrap();
        assert!(out.len() / s.channels >= len, "{name} {s_}");
        assert_eq!(sums.len(), s.channels);
        for (c, &(e, w)) in sums.iter().enumerate() {
            let (mut ge, mut gw) = (0f64, 0f64);
            for i in 0..len {
                let v = f64::from(out[i * s.channels + c]);
                ge += v * v;
                gw += v * ((i % 97) + 1) as f64 / 97.0;
            }
            assert!((ge - e).abs() <= 1e-5 * e.max(1.0), "{name} {s_} canal {c}: {ge} {e}");
            assert!((gw - w).abs() <= 1e-5 * e.sqrt().max(1.0), "{name} {s_} canal {c}: {gw} {w}");
        }
    }
}

#[test]
fn synthetic_streams_decode_within_their_work() {
    for (k, (name, o)) in CASES.iter().enumerate() {
        for s_ in 0..20u64 {
            let s = stream(&mut seed(k, s_), *o, 24);
            let id = Ident::parse(&s.headers[0]).unwrap();
            assert_eq!((id.channels, id.sample_rate), (s.channels, s.rate));
            let setup = Setup::parse(&id, &s.headers[2]).unwrap_or_else(|e| panic!("{name} {s_}: {e:?}"));
            assert!(setup.bytes() > 0);
            let mut d = Decoder::new(id, setup);
            for p in &s.packets {
                let n = d.decode(p).unwrap_or(0);
                assert!(n <= MAX_PACKET_SAMPLES);
                // Al menos el paquete; si es de audio, cada muestra de cada canal del bloque.
                assert!(d.work() >= p.len());
                if n > 0 {
                    assert!(d.work() >= p.len() + id.channels * id.blocksize[0] / 2, "{name} {s_}");
                }
            }
        }
    }
}

#[test]
fn broken_headers_and_packets_never_panic() {
    let o = CASES[6].1;
    for s_ in 0..40u64 {
        let s = stream(&mut seed(6, s_), o, 12);
        let mut r = Rng(s_ * 7 + 1);
        for _ in 0..20 {
            let mut setup = s.headers[2].clone();
            for _ in 0..1 + r.below(4) {
                let i = r.below(setup.len() as u32) as usize;
                setup[i] ^= 1 << r.below(8);
            }
            let id = Ident::parse(&s.headers[0]).unwrap();
            let Ok(setup) = Setup::parse(&id, &setup) else { continue };
            let mut d = Decoder::new(id, setup);
            for p in &s.packets {
                let mut p = p.clone();
                if !p.is_empty() && r.chance(2) {
                    let i = r.below(p.len() as u32) as usize;
                    p[i] ^= 1 << r.below(8);
                }
                if let Ok(n) = d.decode(&p) {
                    assert!(n <= MAX_PACKET_SAMPLES);
                }
            }
        }
    }
}

#[test]
fn coupling_runs_from_the_first_step_like_chrome() {
    let mut cur = vec![vec![3.0f32, -2.0], vec![1.0, 5.0]];
    decouple(&[(0, 1), (1, 0)], &mut cur, 2, &[true, true]);
    // (0, 1): [3, -2] y [2, 3]; luego (1, 0): [-1, 3] y [2, 1]. Del ultimo al primero, como dice
    // la norma, saldria [-2, ...] y [1, ...].
    assert_eq!(cur, [vec![-1.0, 3.0], vec![2.0, 1.0]]);
}

#[test]
fn coupling_counts_its_steps_and_skips_unused_channels() {
    let steps = [(0, 1); 256];
    let mut cur = vec![vec![1.0f32; 4], vec![2.0; 4]];
    let before = STEPS.with(|s| s.get());
    assert_eq!(decouple(&steps, &mut cur, 4, &[true, true]), 256 * 5);
    assert_eq!(STEPS.with(|s| s.get()) - before, 256 * 4);
    // Sin usar (a cero), no se toca nada y solo cuenta cada paso.
    let mut zero = vec![vec![0.0f32; 4]; 2];
    let before = STEPS.with(|s| s.get());
    assert_eq!(decouple(&steps, &mut zero, 4, &[false, false]), 256);
    assert_eq!(STEPS.with(|s| s.get()), before);
    assert_eq!(zero, vec![vec![0.0f32; 4]; 2]);
}

#[test]
fn partitions_take_whole_vectors_like_chrome() {
    // Libro de dos dimensiones: entrada 0 = (1, 2), entrada 1 = (3, 0).
    let mut w = W::default();
    w.put(0x56_4342, 24);
    w.put(2, 16);
    w.put(2, 24);
    w.put(0, 1);
    w.put(0, 1);
    w.put(0, 5);
    w.put(0, 5);
    w.put(2, 4);
    w.put(0, 32);
    // delta 1: mantisa 1 y exponente 788.
    w.put(788 << 21 | 1, 32);
    w.put(1, 4);
    w.put(0, 1);
    for v in [1, 2, 3, 0] {
        w.put(v, 2);
    }
    let mut budget = 1 << 20;
    let book = Codebook::parse(&mut Bits::new(&w.out), &mut budget).unwrap();
    // Palabras: 0 (entrada 0), 1 (entrada 1), y mas bits que no se deben leer.
    let data = [0b1111_1110u8];
    let mut tmp = [0.0f32; 2];
    // Tipo 1 con particion de 5: dos vectores, el ultimo valor a cero (la norma leeria un tercero).
    let mut r = Bits::new(&data);
    let mut v = [0.0f32; 5];
    assert!(partition(&mut r, &book, &mut v, &mut tmp, 1));
    assert_eq!(v, [1.0, 2.0, 3.0, 0.0, 0.0]);
    assert_eq!(r.left(), 6);
    // Tipo 0: los mismos dos vectores, entrelazados de dos en dos.
    let mut r = Bits::new(&data);
    let mut v = [0.0f32; 5];
    assert!(partition(&mut r, &book, &mut v, &mut tmp, 0));
    assert_eq!(v, [1.0, 3.0, 2.0, 0.0, 0.0]);
    assert_eq!(r.left(), 6);
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

/// Cabecera de identificacion de un canal con bloques de 64.
fn mono_ident() -> Vec<u8> {
    let mut id = b"\x01vorbis\0\0\0\0\x01".to_vec();
    id.extend(44_100u32.to_le_bytes());
    id.extend([0; 12]);
    id.extend([0x66, 1]);
    id
}

/// Configuracion con un libro de `2^len` palabras de `len` bits (todas largas) que usa un suelo 1
/// de ocho puntos, y paquetes que leen siempre la ultima palabra.
fn long_codeword_stream(len: u32, packets: usize) -> (Vec<u8>, Vec<u8>, Vec<Vec<u8>>) {
    let mut w = W::default();
    for &b in b"\x05vorbis" {
        w.put(u64::from(b), 8);
    }
    w.put(0, 8);
    w.put(0x56_4342, 24);
    w.put(1, 16);
    w.put(1 << len, 24);
    w.put(1, 1);
    w.put(u64::from(len - 1), 5);
    w.put(1 << len, len + 1);
    w.put(0, 4);
    w.put(0, 6);
    w.put(0, 16);
    // Suelo 1: una particion de la clase 0, de 8 puntos con el libro 0.
    w.put(0, 6);
    w.put(1, 16);
    w.put(1, 5);
    w.put(0, 4);
    w.put(7, 3);
    w.put(0, 2);
    w.put(1, 8);
    w.put(0, 2);
    w.put(6, 4);
    for x in 2..10 {
        w.put(x, 6);
    }
    // Residuo vacio, un mapeo y un modo corto.
    w.put(0, 6);
    w.put(0, 16);
    w.put(0, 24);
    w.put(0, 24);
    w.put(0, 24);
    w.put(0, 6);
    w.put(0, 8);
    w.put(0, 4);
    w.put(0, 6);
    w.put(0, 16);
    w.put(0, 4);
    w.put(0, 24);
    w.put(0, 6);
    w.put(0, 33);
    w.put(0, 8);
    w.put(1, 1);
    let packet = {
        let mut p = W::default();
        p.put(0, 1);
        p.put(1, 1);
        p.put(100, 8);
        p.put(100, 8);
        for _ in 0..8 {
            p.put(u64::MAX, len);
        }
        p.out
    };
    (mono_ident(), w.out, vec![packet; packets])
}

/// Decodifica los paquetes comprobando que los pasos internos de cada uno no pasan de 8 por
/// unidad de trabajo contada. Da las muestras.
fn decode_within_work(ident: &[u8], setup: &[u8], packets: &[Vec<u8>]) -> Result<usize, Error> {
    let id = Ident::parse(ident).ok_or(Error::InvalidHeader)?;
    let mut d = Decoder::new(id, Setup::parse(&id, setup)?);
    let mut total = 0;
    for p in packets {
        let before = STEPS.with(|s| s.get());
        let n = d.decode(p).unwrap_or(0);
        let steps = STEPS.with(|s| s.get()) - before;
        // Medido: como mucho unos 4 pasos por unidad.
        assert!(steps <= 8 * d.work(), "{steps} pasos con {} de trabajo", d.work());
        total += n;
    }
    Ok(total)
}

#[test]
fn long_codewords_are_found_by_bisection() {
    // Con 2^14 palabras largas, recorrer la lista cuesta miles de pasos por palabra.
    let (id, setup, packets) = long_codeword_stream(14, 50);
    assert_eq!(decode_within_work(&id, &setup, &packets), Ok(49 * 32));
    // Cada palabra del suelo cuenta: el paquete, el bloque y las 8 palabras como poco.
    let ident = Ident::parse(&id).unwrap();
    let mut d = Decoder::new(ident, Setup::parse(&ident, &setup).unwrap());
    d.decode(&packets[0]).unwrap();
    assert!(d.work() >= packets[0].len() + 32 + 8, "{}", d.work());
    // Y cada palabra se encuentra: la ultima de 14 unos y otras al azar de un libro mas corto.
    let (_, setup, _) = long_codeword_stream(12, 0);
    let ident = Ident::parse(&id).unwrap();
    let s = Setup::parse(&ident, &setup).unwrap();
    let mut r = Rng(5);
    for _ in 0..2000 {
        let e = r.below(1 << 12) as u64;
        let mut w = W::default();
        // La palabra de la entrada `e` es `e` en binario, del bit alto al bajo.
        w.put(u64::from((e as u32).reverse_bits() >> 20), 12);
        w.put(0, 40);
        assert_eq!(s.books[0].decode(&mut Bits::new(&w.out)), Some(e as usize));
    }
}

#[test]
fn class_words_take_only_their_digits() {
    // De la revision: libro de clases de 65 535 dimensiones con una sola clasificacion.
    let id = hex("01766f72626973000000000244ac00000000000000000000000000006601");
    let setup =
        hex("05766f7262697301424356ffff0200000000424356ffff0200000010000000000000000000000000040000100800000000f8ffffff000000002200000000000000000000000040");
    let packet = hex("9291252303");
    let ident = Ident::parse(&id).unwrap();
    assert!(Setup::parse(&ident, &setup).is_ok());
    assert!(decode_within_work(&id, &setup, &vec![packet; 20]).is_ok());
    // Con mas de una clasificacion, `classifications^dims` tiene que caber en las entradas del
    // libro de clases (4): con 2 clasificaciones, 2 dimensiones si y 3 no.
    let id = mono_ident();
    let ident = Ident::parse(&id).unwrap();
    assert!(Setup::parse(&ident, &class_setup(2, 2)).is_ok());
    assert_eq!(Setup::parse(&ident, &class_setup(3, 2)).err(), Some(Error::InvalidSetup));
    assert!(Setup::parse(&ident, &class_setup(40, 1)).is_ok());
}

/// Configuracion con un libro de 4 entradas de `dims` dimensiones como libro de clases de un
/// residuo con `classes` clasificaciones (sin libros por pasada) y un suelo 1 sin particiones.
fn class_setup(dims: u64, classes: u64) -> Vec<u8> {
    class_setup_with(dims, classes, 1)
}

/// Como [`class_setup`], con `floors` suelos iguales.
fn class_setup_with(dims: u64, classes: u64, floors: u64) -> Vec<u8> {
    let mut w = W::default();
    for &b in b"\x05vorbis" {
        w.put(u64::from(b), 8);
    }
    w.put(0, 8);
    w.put(0x56_4342, 24);
    w.put(dims, 16);
    w.put(4, 24);
    w.put(0, 2);
    for _ in 0..4 {
        w.put(1, 5);
    }
    w.put(0, 4);
    w.put(0, 6);
    w.put(0, 16);
    w.put(floors - 1, 6);
    for _ in 0..floors {
        w.put(1, 16);
        w.put(0, 5);
        w.put(0, 2);
        w.put(6, 4);
    }
    w.put(0, 6);
    w.put(0, 16);
    w.put(0, 24);
    w.put(32, 24);
    w.put(0, 24);
    w.put(classes - 1, 6);
    w.put(0, 8);
    for _ in 0..classes {
        w.put(0, 4);
    }
    w.put(0, 6);
    w.put(0, 16);
    w.put(0, 4);
    w.put(0, 24);
    w.put(0, 6);
    w.put(0, 33);
    w.put(0, 8);
    w.put(1, 1);
    w.out
}

#[test]
fn synthetic_and_broken_streams_stay_within_their_work() {
    for (k, (_, o)) in CASES.iter().enumerate() {
        for s_ in 0..6u64 {
            let s = stream(&mut seed(k, s_), *o, 16);
            decode_within_work(&s.headers[0], &s.headers[2], &s.packets).unwrap();
            let mut r = Rng(s_ + 99);
            for _ in 0..10 {
                let mut setup = s.headers[2].clone();
                let i = r.below(setup.len() as u32) as usize;
                setup[i] ^= 1 << r.below(8);
                let packets: Vec<Vec<u8>> = s
                    .packets
                    .iter()
                    .map(|p| {
                        let mut p = p.clone();
                        if !p.is_empty() {
                            let i = r.below(p.len() as u32) as usize;
                            p[i] ^= 1 << r.below(8);
                        }
                        p
                    })
                    .collect();
                let _ = decode_within_work(&s.headers[0], &setup, &packets);
            }
        }
    }
}

#[test]
fn setups_beyond_the_budget_are_too_large() {
    let s = stream(&mut seed(6, 3), CASES[6].1, 2);
    let id = Ident::parse(&s.headers[0]).unwrap();
    let full = Setup::parse(&id, &s.headers[2]).unwrap();
    // Cuenta los suelos, residuos y mapeos que crea, no solo los libros.
    let parts = full.floors.len() * FLOOR_BYTES + full.residues.len() * RESIDUE_BYTES + full.mappings.len() * MAPPING_BYTES;
    assert!(full.bytes() > parts, "{} {parts}", full.bytes());
    // Todo lo que ocupa se ha descontado: con eso justo cabe y con un byte menos no.
    assert_eq!(Setup::parse_within(&id, &s.headers[2], full.bytes()).map(|x| x.bytes()), Ok(full.bytes()));
    assert_eq!(Setup::parse_within(&id, &s.headers[2], full.bytes() - 1).err(), Some(Error::TooLarge));
    assert_eq!(Setup::parse_within(&id, &s.headers[2], 100).err(), Some(Error::TooLarge));
    // Cada suelo cuenta lo suyo.
    let ident = Ident::parse(&mono_ident()).unwrap();
    let bytes = |floors| Setup::parse(&ident, &class_setup_with(1, 1, floors)).unwrap().bytes();
    assert_eq!(bytes(3) - bytes(1), 2 * FLOOR_BYTES);
}

#[test]
fn ident_checks_block_sizes_and_rate() {
    let id = mono_ident();
    assert!(Ident::parse(&id).is_some());
    let with = |at: usize, v: u8| {
        let mut x = id.clone();
        x[at] = v;
        Ident::parse(&x)
    };
    // Bloque corto mayor que el largo, fuera de 64..8192, o sin el bit final.
    assert!(with(28, 0x67).is_none());
    assert!(with(28, 0x76).is_some());
    assert!(with(28, 0x55).is_none());
    assert!(with(28, 0xEE).is_none());
    assert!(with(29, 0).is_none());
    // Frecuencia: de 1 a 655 350 Hz.
    let rate = |r: u32| {
        let mut x = id.clone();
        x[12..16].copy_from_slice(&r.to_le_bytes());
        Ident::parse(&x).map(|i| i.sample_rate)
    };
    assert_eq!(rate(MAX_RATE), Some(MAX_RATE));
    assert_eq!(rate(MAX_RATE + 1), None);
    assert_eq!(rate(0), None);
}

/// `lookup1_values` con muchas dimensiones (hasta 65 535) no da una vuelta por dimension cuando
/// `r` es 0 o 1: 256 libros de una entrada y 65 535 dimensiones costaban unos 100 ms con una
/// configuracion de 4,8 KB. Los pasos quedan acotados por lo que se cobra (`bytes() / 16`).
#[test]
fn lookup1_values_with_many_dimensions_is_cheap() {
    let mut w = W::default();
    for &b in b"\x05vorbis" {
        w.put(u64::from(b), 8);
    }
    w.put(255, 8);
    for _ in 0..256 {
        w.put(0x56_4342, 24);
        w.put(65_535, 16);
        w.put(1, 24);
        w.put(0, 2);
        w.put(0, 5);
        // Tipo 1: minimo, delta, 1 bit por valor, sin secuencia y el unico valor.
        w.put(1, 4);
        w.put(0, 32);
        w.put(0, 32);
        w.put(0, 4);
        w.put(0, 1);
        w.put(0, 1);
    }
    let rest = class_setup(1, 1);
    // Lo que va tras los libros en `class_setup` (desde la cuenta de tiempos), bit a bit.
    let mut r = W::default();
    let skip = 8 * 7 + 8 + 24 + 16 + 24 + 2 + 4 * 5 + 4;
    for i in skip..rest.len() * 8 {
        r.put(u64::from((rest[i / 8] >> (i % 8)) & 1), 1);
    }
    let total = r.bit;
    for i in 0..total {
        w.put(u64::from((r.out[i / 8] >> (i % 8)) & 1), 1);
    }
    let setup = w.out;
    assert_eq!(lookup1_values(1, 65_535), 1);
    assert_eq!(lookup1_values(4, 65_535), 1);
    assert_eq!(lookup1_values(0, 3), 0);
    let ident = Ident::parse(&mono_ident()).unwrap();
    let before = STEPS.with(|s| s.get());
    let parsed = Setup::parse(&ident, &setup);
    let steps = STEPS.with(|s| s.get()) - before;
    let s = parsed.unwrap();
    assert!(steps <= 8 * (s.bytes() / 16), "{steps} pasos, {} bytes", s.bytes());
}

/// Valores entre -0,5 y 0,5 al azar.
fn noise(r: &mut Rng, n: usize) -> Vec<f32> {
    (0..n).map(|_| (r.next() >> 8) as f32 / (1u32 << 24) as f32 - 0.5).collect()
}

fn bits_of(v: &[f32]) -> Vec<u32> {
    v.iter().map(|x| x.to_bits()).collect()
}

/// Suelo, transformada y ventana dan las mismas muestras, bit a bit, con AVX2 y sin el, en todos
/// los tamanos de bloque (sin AVX2 en la CPU se compara la version escalar consigo misma).
#[test]
fn the_vectorized_synthesis_matches_the_scalar_one() {
    let mut r = Rng(0x5eed);
    let mut scratch = Vec::new();
    for n in [64usize, 128, 256, 512, 1024, 2048, 4096, 8192] {
        let m = Mdct::new(n);
        let (curve, rise, fall) = (noise(&mut r, n / 2), noise(&mut r, n / 4), noise(&mut r, n / 8));
        for used in [true, false] {
            let block = Block { curve: used.then_some(&curve[..]), rise: (n / 8, &rise), fall: (n / 2 + n / 16, &fall) };
            let input = noise(&mut r, n);
            let (mut scalar, mut wide) = (input.clone(), input);
            m.synthesize(&mut scalar, &block, &mut scratch, None);
            m.synthesize(&mut wide, &block, &mut scratch, Avx2::detect());
            assert_eq!(bits_of(&scalar), bits_of(&wide), "n={n} used={used}");
        }
    }
}

/// Los vectores calculados al leer la configuracion son los que se calcularian al leer cada
/// palabra, bit a bit, y los tienen los libros de residuo que caben.
#[test]
fn precomputed_vectors_match_the_computed_ones() {
    let mut rows = 0usize;
    for seed in 1..60u64 {
        let mut r = Rng(seed);
        let o = Opts { channels: 2, floor0: false, floor1: true, residues: 7, cut: false };
        let s = stream(&mut r, o, 0);
        let ident = Ident::parse(&s.headers[0]).unwrap();
        let mut setup = Setup::parse(&ident, &s.headers[2]).unwrap();
        let before = setup.bytes();
        assert_eq!(setup.precompute_vectors(0), 0);
        let used = setup.precompute_vectors(usize::MAX);
        assert_eq!(setup.bytes(), before + used);
        // Otra vez no calcula ni cuenta nada.
        assert_eq!(setup.precompute_vectors(usize::MAX), 0);
        for book in setup.books.iter().filter(|b| b.has_table()) {
            let mut want = vec![0.0f32; book.dims];
            for e in 0..book.entries {
                book.vector(e, &mut want);
                assert_eq!(bits_of(book.row(e).unwrap()), bits_of(&want), "semilla {seed} entrada {e}");
                rows += 1;
            }
            assert!(book.row(book.entries).is_none());
        }
    }
    assert!(rows > 0);
}

/// `render_line` (seccion 9.2.7) da los mismos puntos que el algoritmo de la norma, tambien cuando
/// la linea se sale de la curva o de la tabla.
#[test]
fn floor_lines_follow_the_specification() {
    let mut r = Rng(0x11e5);
    for _ in 0..4000 {
        let n = 1 + r.below(200) as usize;
        let (x0, x1) = (r.below(220) as i32, r.below(260) as i32);
        let (y0, y1) = (r.below(600) as i32 - 100, r.below(600) as i32 - 100);
        let mut got = vec![-1.0f32; n];
        super::floor::render_line(x0, y0, x1, y1, &mut got);
        let mut want = vec![-1.0f32; n];
        let (dy, adx) = (y1 - y0, x1 - x0);
        if adx > 0 {
            let base = dy / adx;
            let sy = if dy < 0 { base - 1 } else { base + 1 };
            let ady = dy.abs() - base.abs() * adx;
            let (mut y, mut err) = (y0, 0);
            for x in x0..x1.min(n as i32) {
                if x > x0 {
                    err += ady;
                    if err >= adx {
                        err -= adx;
                        y += sy;
                    } else {
                        y += base;
                    }
                }
                want[x as usize] = floor1_inverse_db(y.clamp(0, 255) as usize);
            }
        }
        assert_eq!(bits_of(&got), bits_of(&want), "{x0},{y0} a {x1},{y1} en {n}");
    }
}

/// El residuo de tipo 2 se reparte como dice la norma, con cualquier numero de canales.
#[test]
fn type_2_residue_is_deinterleaved_by_channel() {
    for ch in [1usize, 2, 3, 6] {
        let half = 37;
        let v: Vec<f32> = (0..half * ch).map(|i| i as f32).collect();
        let mut out = vec![vec![0.0f32; half]; ch];
        let mut vs: Vec<&mut [f32]> = out.iter_mut().map(Vec::as_mut_slice).collect();
        super::residue::deinterleave(&v, &mut vs);
        for (i, &x) in v.iter().enumerate() {
            assert_eq!(out[i % ch][i / ch], x, "{ch} canales, valor {i}");
        }
    }
}
