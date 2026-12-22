use super::bits::Bits;
use super::codebook::{Codebook, float32_unpack, lookup1_values};
use super::floor::inverse_db as floor1_inverse_db;
use super::mdct::Mdct;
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
    decouple(&[(0, 1), (1, 0)], &mut cur, 2);
    // (0, 1): [3, -2] y [2, 3]; luego (1, 0): [-1, 3] y [2, 1]. Del ultimo al primero, como dice
    // la norma, saldria [-2, ...] y [1, ...].
    assert_eq!(cur, [vec![-1.0, 3.0], vec![2.0, 1.0]]);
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
