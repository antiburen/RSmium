//! Pruebas del decodificador FLAC con un codificador de prueba (todos los tipos de subtrama,
//! decorrelacion estereo, bits desperdiciados, particiones Rice con escape) y comprobacion cruzada
//! con el decodificador de Windows (Media Foundation) sobre los mismos archivos.
#![forbid(unsafe_code)]

use rsm_codecs::flac::*;
use rsm_sys::media::{ByteSource, Container, Demuxed, Demuxer, StreamKind};
use std::sync::Arc;
use std::time::Duration;

/// Coeficientes de los predictores fijos de orden 0 a 4.
const FIXED: [&[i64]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];

/// Escritor de bits para el codificador de prueba.
#[derive(Default)]
struct W {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl W {
    fn put(&mut self, v: u64, bits: u32) {
        for i in (0..bits).rev() {
            self.acc = (self.acc << 1) | ((v >> i) & 1);
            self.n += 1;
            if self.n == 8 {
                self.out.push(self.acc as u8);
                self.acc = 0;
                self.n = 0;
            }
        }
    }

    fn signed(&mut self, v: i64, bits: u32) {
        self.put(v as u64 & ((1u64 << bits) - 1), bits);
    }

    fn unary(&mut self, q: u64) {
        for _ in 0..q {
            self.put(0, 1);
        }
        self.put(1, 1);
    }

    fn bytes(mut self) -> Vec<u8> {
        while self.n != 0 {
            self.put(0, 1);
        }
        self.out
    }
}

/// Como se codifica un subtrama en el codificador de prueba.
#[derive(Clone, Copy, Debug)]
enum Kind {
    Constant,
    Verbatim,
    Fixed(usize),
    /// Orden, precision, desplazamiento.
    Lpc(usize, u32, u32),
}

/// Coeficientes LPC sencillos (de un predictor de orden fijo escalado).
fn lpc_coefs(order: usize, precision: u32, shift: u32) -> Vec<i64> {
    let base = FIXED[order.min(4)];
    let lim = (1i64 << (precision - 1)) - 1;
    (0..order)
        .map(|i| {
            let c = base.get(i).copied().unwrap_or(0) << shift;
            c.clamp(-lim - 1, lim)
        })
        .collect()
}

fn residuals(s: &[i64], order: usize, coefs: &[i64], shift: u32) -> Vec<i64> {
    (order..s.len())
        .map(|i| {
            let mut acc = 0i64;
            for (j, c) in coefs.iter().enumerate() {
                acc = acc.wrapping_add(c.wrapping_mul(s[i - 1 - j]));
            }
            s[i].wrapping_sub(acc >> shift)
        })
        .collect()
}

fn rice(w: &mut W, order: usize, res: &[i64], n: usize, porder: u32) {
    let parts = 1usize << porder;
    let wide = res.iter().any(|&r| r.unsigned_abs() > (1 << 20));
    w.put(u64::from(wide), 2);
    let pbits = if wide { 5 } else { 4 };
    w.put(u64::from(porder), 4);
    let mut i = 0;
    for p in 0..parts {
        let len = n / parts - if p == 0 { order } else { 0 };
        let part = &res[i..i + len];
        i += len;
        // Particion con escape si sus valores son grandes, si no Rice con el mejor k.
        let big = part.iter().map(|r| r.unsigned_abs()).max().unwrap_or(0);
        if big > (1 << 24) || (p == 1 && part.len() > 3) {
            let bits = 64 - (big.leading_zeros()) + 1;
            w.put((1 << pbits) - 1, pbits);
            w.put(u64::from(bits.min(31)), 5);
            for &r in part {
                w.signed(r, bits.min(31));
            }
            continue;
        }
        let mean = part.iter().map(|r| r.unsigned_abs()).sum::<u64>() / part.len().max(1) as u64;
        let k = (64 - mean.leading_zeros()).min((1 << pbits) - 2);
        w.put(u64::from(k), pbits);
        for &r in part {
            let u = ((r << 1) ^ (r >> 63)) as u64;
            w.unary(u >> k);
            w.put(u & ((1 << k) - 1), k);
        }
    }
}

fn subframe(w: &mut W, s: &[i64], bps: u32, kind: Kind, wasted: u32) {
    let s: Vec<i64> = s.iter().map(|v| v >> wasted).collect();
    let bps = bps - wasted;
    w.put(0, 1);
    let code = match kind {
        Kind::Constant => 0,
        Kind::Verbatim => 1,
        Kind::Fixed(o) => 8 + o as u64,
        Kind::Lpc(o, _, _) => 31 + o as u64,
    };
    w.put(code, 6);
    if wasted > 0 {
        w.put(1, 1);
        w.unary(u64::from(wasted - 1));
    } else {
        w.put(0, 1);
    }
    let porder = if s.len().is_multiple_of(4) && s.len() >= 64 { 2 } else { 0 };
    match kind {
        Kind::Constant => w.signed(s[0], bps),
        Kind::Verbatim => s.iter().for_each(|&v| w.signed(v, bps)),
        Kind::Fixed(o) => {
            s[..o].iter().for_each(|&v| w.signed(v, bps));
            rice(w, o, &residuals(&s, o, FIXED[o], 0), s.len(), porder);
        }
        Kind::Lpc(o, precision, shift) => {
            s[..o].iter().for_each(|&v| w.signed(v, bps));
            let coefs = lpc_coefs(o, precision, shift);
            w.put(u64::from(precision - 1), 4);
            w.signed(i64::from(shift), 5);
            coefs.iter().for_each(|&c| w.signed(c, precision));
            rice(w, o, &residuals(&s, o, &coefs, shift), s.len(), porder);
        }
    }
}

fn utf8(mut n: u64) -> Vec<u8> {
    if n < 0x80 {
        return vec![n as u8];
    }
    let mut extra = 1;
    while n >= 1 << (5 * extra + 6) {
        extra += 1;
    }
    let mut out = vec![0; extra + 1];
    for i in (1..=extra).rev() {
        out[i] = 0x80 | (n & 0x3F) as u8;
        n >>= 6;
    }
    out[0] = (0xFF00u16 >> (extra + 1)) as u8 | n as u8;
    out
}

/// Una trama completa.
fn frame(num: u64, chans: &[Vec<i64>], bps: u32, assignment: u8, kinds: &[Kind], wasted: u32) -> Vec<u8> {
    let n = chans[0].len();
    let mut h = vec![0xFF, 0xF8];
    let (bs, tail) = if n == 4096 { (12u8, vec![]) } else { (7, ((n - 1) as u16).to_be_bytes().to_vec()) };
    // Frecuencia de `STREAMINFO`.
    h.push(bs << 4);
    let sc = match bps {
        8 => 1,
        12 => 2,
        16 => 4,
        20 => 5,
        24 => 6,
        32 => 7,
        _ => 0,
    };
    h.push((assignment << 4) | (sc << 1));
    h.extend(utf8(num));
    h.extend(tail);
    h.push(crc8(&h));
    let mut w = W::default();
    let (a, b) = (&chans[0], chans.get(1));
    let coded: Vec<Vec<i64>> = match assignment {
        8 => vec![a.clone(), a.iter().zip(b.unwrap()).map(|(x, y)| x - y).collect()],
        9 => vec![a.iter().zip(b.unwrap()).map(|(x, y)| x - y).collect(), b.unwrap().clone()],
        10 => vec![a.iter().zip(b.unwrap()).map(|(x, y)| (x + y) >> 1).collect(), a.iter().zip(b.unwrap()).map(|(x, y)| x - y).collect()],
        _ => chans.to_vec(),
    };
    for (c, s) in coded.iter().enumerate() {
        let side = matches!((assignment, c), (8, 1) | (9, 0) | (10, 1));
        subframe(&mut w, s, bps + u32::from(side), kinds[c % kinds.len()], wasted);
    }
    h.extend(w.bytes());
    let crc = crc16(&h);
    h.extend(crc.to_be_bytes());
    h
}

fn info(channels: usize, bps: u32) -> StreamInfo {
    StreamInfo { min_block: 16, max_block: 4096, sample_rate: 44_100, channels, bits_per_sample: bps, total_samples: 0 }
}

fn tone(n: usize, bps: u32, seed: u64) -> Vec<i64> {
    let amp = ((1i64 << (bps - 1)) - 1) as f64 * 0.7;
    let mut x = seed;
    (0..n)
        .map(|i| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let noise = ((x >> 40) as i64 % 64) - 32;
            let v = (amp * (i as f64 * 0.031 * (seed as f64 + 1.0)).sin()) as i64 + noise;
            v.clamp(-(1 << (bps - 1)), (1 << (bps - 1)) - 1)
        })
        .collect()
}

fn round_trip(bps: u32, n: usize, assignment: u8, kinds: &[Kind], wasted: u32) {
    let channels = if assignment < 8 { usize::from(assignment) + 1 } else { 2 };
    let chans: Vec<Vec<i64>> = (0..channels).map(|c| tone(n, bps, c as u64 + 3).iter().map(|v| (v >> wasted) << wasted).collect()).collect();
    let f = frame(7, &chans, bps, assignment, kinds, wasted);
    let mut d = Decoder::new(info(channels, bps));
    let mut data = f.clone();
    data.extend([1, 2, 3]);
    assert_eq!(d.decode(&data, true), Ok((f.len(), n)), "{bps} {n} {assignment} {kinds:?}");
    for (c, s) in chans.iter().enumerate() {
        assert_eq!(&d.channel(c)[..n], &s[..], "canal {c}, {bps} bits, {assignment}, {kinds:?}");
    }
}

#[test]
fn crcs_match_known_values() {
    // "123456789": CRC-8 (0x07) = 0xF4 y CRC-16/UMTS (0x8005) = 0xFEE8.
    assert_eq!(crc8(b"123456789"), 0xF4);
    assert_eq!(crc16(b"123456789"), 0xFEE8);
}

#[test]
fn every_subframe_kind_round_trips() {
    for kinds in [
        [Kind::Verbatim],
        [Kind::Fixed(0)],
        [Kind::Fixed(1)],
        [Kind::Fixed(2)],
        [Kind::Fixed(3)],
        [Kind::Fixed(4)],
        [Kind::Lpc(1, 12, 0)],
        [Kind::Lpc(2, 15, 10)],
        [Kind::Lpc(4, 15, 3)],
        [Kind::Lpc(8, 12, 2)],
        [Kind::Lpc(32, 15, 14)],
    ] {
        for bps in [8, 12, 16, 20, 24] {
            round_trip(bps, 4096, 1, &kinds, 0);
            round_trip(bps, 1000, 0, &kinds, 0);
        }
    }
}

#[test]
fn constant_and_wasted_bits_round_trip() {
    let chans = vec![vec![-1234i64; 300], vec![77; 300]];
    let f = frame(0, &chans, 16, 1, &[Kind::Constant], 0);
    let mut d = Decoder::new(info(2, 16));
    assert_eq!(d.decode(&f, true), Ok((f.len(), 300)));
    assert_eq!(&d.channel(0)[..300], &chans[0][..]);
    assert_eq!(&d.channel(1)[..300], &chans[1][..]);
    for wasted in [1, 3, 7] {
        round_trip(16, 512, 1, &[Kind::Fixed(2), Kind::Lpc(3, 14, 4)], wasted);
    }
}

#[test]
fn stereo_decorrelation_round_trips() {
    for assignment in [8, 9, 10] {
        for bps in [8, 16, 24] {
            round_trip(bps, 4096, assignment, &[Kind::Fixed(2), Kind::Lpc(6, 14, 8)], 0);
            round_trip(bps, 333, assignment, &[Kind::Verbatim], 0);
        }
    }
    // Medio y lado con valores extremos: el lado necesita el bit de mas.
    let chans = vec![vec![32767i64, -32768, 32767, -32768], vec![-32768i64, 32767, 0, -1]];
    let f = frame(0, &chans, 16, 10, &[Kind::Verbatim], 0);
    let mut d = Decoder::new(info(2, 16));
    assert_eq!(d.decode(&f, true), Ok((f.len(), 4)));
    assert_eq!(&d.channel(0)[..4], &chans[0][..]);
    assert_eq!(&d.channel(1)[..4], &chans[1][..]);
}

#[test]
fn eight_channels_and_32_bits_round_trip() {
    round_trip(16, 512, 7, &[Kind::Fixed(1), Kind::Verbatim, Kind::Lpc(2, 13, 5)], 0);
    let chans = vec![vec![i64::from(i32::MAX), i64::from(i32::MIN), 5, -5, 0, 1 << 30]; 2];
    for assignment in [1, 8] {
        let f = frame(3, &chans, 32, assignment, &[Kind::Verbatim], 0);
        let mut d = Decoder::new(info(2, 32));
        assert_eq!(d.decode(&f, true), Ok((f.len(), 6)), "{assignment}");
        assert_eq!(&d.channel(0)[..6], &chans[0][..]);
        assert_eq!(&d.channel(1)[..6], &chans[1][..]);
    }
}

#[test]
fn headers_parse_sizes_rates_and_long_numbers() {
    let chans = vec![tone(4096, 16, 1)];
    let f = frame(1 << 30, &chans, 16, 0, &[Kind::Fixed(2)], 0);
    let h = FrameHeader::parse(&f).unwrap();
    assert_eq!((h.block_size, h.sample_rate, h.channels(), h.bits_per_sample), (4096, 0, 1, 16));
    let mut d = Decoder::new(info(1, 16));
    assert_eq!(d.decode(&f, true), Ok((f.len(), 4096)));
    // Codigos de tamano de bloque: fijos y con uno o dos bytes de mas.
    for (code, extra, size) in [
        (1u8, vec![], 192usize),
        (2, vec![], 576),
        (5, vec![], 4608),
        (6, vec![99u8], 100),
        (7, vec![0x12, 0x33], 0x1234),
        (8, vec![], 256),
        (15, vec![], 32_768),
    ] {
        let mut h = vec![0xFF, 0xF8, code << 4, 0x08, 0x00];
        h.extend(extra);
        h.push(crc8(&h));
        let p = FrameHeader::parse(&h).unwrap();
        assert_eq!((p.block_size, p.len), (size, h.len()), "{code}");
    }
    // Codigos de frecuencia con bytes de mas.
    for (code, extra, rate) in [(12u8, vec![48u8], 48_000u32), (13, vec![0x1B, 0x58], 7000), (14, vec![0x96, 0x00], 384_000)] {
        let mut h = vec![0xFF, 0xF8, 0x10 | code, 0x08, 0x00];
        h.extend(extra);
        h.push(crc8(&h));
        let p = FrameHeader::parse(&h).unwrap();
        assert_eq!((p.block_size, p.sample_rate, p.len), (192, rate, h.len()));
    }
}

#[test]
fn bad_frames_are_rejected() {
    let chans = vec![tone(1024, 16, 1), tone(1024, 16, 2)];
    let f = frame(0, &chans, 16, 10, &[Kind::Lpc(4, 14, 6)], 0);
    let mut d = Decoder::new(info(2, 16));
    // Cualquier bit cambiado lo detecta un CRC (o los datos no se pueden leer).
    for i in 0..f.len() {
        for bit in [0, 3, 7] {
            let mut g = f.clone();
            g[i] ^= 1 << bit;
            assert!(d.decode(&g, true).is_err(), "byte {i} bit {bit}");
        }
    }
    // Cortada en cualquier punto.
    for end in 0..f.len() {
        assert!(d.decode(&f[..end], true).is_err(), "{end}");
    }
    // No cuadra con el flujo.
    assert_eq!(Decoder::new(info(1, 16)).decode(&f, true), Err(Error::Mismatch));
    assert_eq!(Decoder::new(info(2, 24)).decode(&f, true), Err(Error::Mismatch));
    let small = StreamInfo { max_block: 512, ..info(2, 16) };
    assert_eq!(Decoder::new(small).decode(&f, true), Err(Error::Mismatch));
    let other_rate = StreamInfo { sample_rate: 48_000, ..info(2, 16) };
    let mut g = f.clone();
    // Frecuencia 44,1 kHz en la cabecera (codigo 9), con su CRC-8 y CRC-16.
    g[2] |= 9;
    let hl = FrameHeader::parse(&f).unwrap().len;
    g[hl - 1] = crc8(&g[..hl - 1]);
    let end = g.len() - 2;
    let crc = crc16(&g[..end]);
    g[end..].copy_from_slice(&crc.to_be_bytes());
    assert_eq!(Decoder::new(other_rate).decode(&g, true), Err(Error::Mismatch));
    assert_eq!(d.decode(&g, true), Ok((g.len(), 1024)));
    assert_eq!(d.decode(&f, true), Ok((f.len(), 1024)));
    // Sin comprobar el CRC-16, una trama con el CRC mal da las mismas muestras.
    let want: Vec<Vec<i64>> = (0..2).map(|c| d.channel(c)[..1024].to_vec()).collect();
    let mut bad = f.clone();
    *bad.last_mut().unwrap() ^= 1;
    assert_eq!(d.decode(&bad, true), Err(Error::BadCrc));
    let mut d2 = Decoder::new(info(2, 16));
    assert_eq!(d2.decode(&bad, false), Ok((f.len(), 1024)));
    assert_eq!(d2.channel(0)[..1024], want[0][..]);
    assert_eq!(d2.channel(1)[..1024], want[1][..]);
}

/// Coeficientes del predictor de cada canal de `lpc_blowup`.
const COEFS: [i64; 2] = [16383, -12345];

/// Trama estereo de `n` muestras con un predictor LPC de orden 1 que multiplica por `COEFS[c]`
/// en cada muestra (precision 15, desplazamiento 0, residuos 0), desde 1: los valores dan la
/// vuelta a i64.
fn lpc_blowup(n: usize, assignment: u8) -> Vec<u8> {
    let mut h = vec![0xFF, 0xF8, 7 << 4, (assignment << 4) | (4 << 1), 0];
    h.extend(((n - 1) as u16).to_be_bytes());
    h.push(crc8(&h));
    let mut w = W::default();
    for (c, &coef) in COEFS.iter().enumerate() {
        let side = matches!((assignment, c), (8, 1) | (9, 0) | (10, 1));
        w.put(0, 1);
        w.put(32, 6);
        w.put(0, 1);
        w.signed(1, 16 + u32::from(side));
        w.put(14, 4);
        w.signed(0, 5);
        w.signed(coef, 15);
        w.put(0, 2);
        w.put(0, 4);
        w.put(0, 4);
        for _ in 1..n {
            w.put(1, 1);
        }
    }
    h.extend(w.bytes());
    let crc = crc16(&h);
    h.extend(crc.to_be_bytes());
    h
}

#[test]
fn hostile_predictors_wrap_instead_of_overflowing() {
    let n = 64;
    // Cada canal codificado: 1, k, k^2... con vuelta en i64.
    let coded = |c: i64| -> Vec<i64> {
        (0..n)
            .scan(1i64, |v, i| {
                if i > 0 {
                    *v = v.wrapping_mul(c);
                }
                Some(*v)
            })
            .collect()
    };
    let (c0, c1) = (coded(COEFS[0]), coded(COEFS[1]));
    for a in [8u8, 9, 10] {
        let f = lpc_blowup(n, a);
        let mut d = Decoder::new(info(2, 16));
        assert_eq!(d.decode(&f, true), Ok((f.len(), n)), "asignacion {a}");
        for i in 0..n {
            let (x, y) = (c0[i], c1[i]);
            let want = match a {
                8 => (x, x.wrapping_sub(y)),
                9 => (x.wrapping_add(y), y),
                _ => {
                    let mid = (x << 1) | (y & 1);
                    (mid.wrapping_add(y) >> 1, mid.wrapping_sub(y) >> 1)
                }
            };
            assert_eq!((d.channel(0)[i], d.channel(1)[i]), want, "asignacion {a}, muestra {i}");
        }
    }
}

#[test]
fn precision_16_and_all_wasted_bits_are_invalid() {
    let chans = vec![tone(256, 16, 3), tone(256, 16, 4)];
    // Precision 15 vale; 16 (el codigo 1111) esta reservado.
    let ok = frame(0, &chans, 16, 1, &[Kind::Lpc(2, 15, 10)], 0);
    assert!(Decoder::new(info(2, 16)).decode(&ok, true).is_ok());
    let f = frame(0, &chans, 16, 1, &[Kind::Lpc(2, 16, 10)], 0);
    assert_eq!(Decoder::new(info(2, 16)).decode(&f, true), Err(Error::InvalidData));
    // Tantos bits desperdiciados como bits por muestra no deja ninguno.
    let zeros = vec![vec![0i64; 256], vec![0i64; 256]];
    let ok = frame(0, &zeros, 16, 1, &[Kind::Constant], 15);
    assert!(Decoder::new(info(2, 16)).decode(&ok, true).is_ok());
    let mut h = frame(0, &zeros, 16, 1, &[Kind::Constant], 15);
    let hl = FrameHeader::parse(&h).unwrap().len;
    // Subtrama constante: 0, tipo 0, bit de desperdicio y 15 ceros y un 1 (unario de 14): se
    // reescribe con 16 bits desperdiciados, sin muestra.
    let mut w = W::default();
    for _ in 0..2 {
        w.put(0, 1);
        w.put(0, 6);
        w.put(1, 1);
        w.unary(15);
    }
    h.truncate(hl);
    h.extend(w.bytes());
    let crc = crc16(&h);
    h.extend(crc.to_be_bytes());
    assert_eq!(Decoder::new(info(2, 16)).decode(&h, true), Err(Error::InvalidData));
}

#[test]
fn metadata_is_parsed_and_checked() {
    let mut si = vec![0x10, 0x00, 0x10, 0x00, 0, 0, 0, 0, 0, 0];
    let packed: u64 = (44_100 << 44) | (1 << 41) | (15 << 36) | 123_456;
    si.extend(packed.to_be_bytes());
    si.extend([0; 16]);
    let mut b = vec![0x00, 0, 0, 34];
    b.extend(&si);
    b.extend([0x04, 0, 0, 3, 1, 2, 3, 0x81, 0, 0, 0]);
    let (info, at) = parse_metadata(&b, 8).unwrap();
    assert_eq!(info, StreamInfo { min_block: 4096, max_block: 4096, sample_rate: 44_100, channels: 2, bits_per_sample: 16, total_samples: 123_456 });
    assert_eq!(at, b.len());
    // Demasiados bloques, cortado, o sin `STREAMINFO` delante.
    assert!(parse_metadata(&b, 2).is_none());
    assert!(parse_metadata(&b[..b.len() - 1], 8).is_none());
    let mut c = b.clone();
    c[0] = 0x04;
    assert!(parse_metadata(&c, 8).is_none());
    // Frecuencia 0 o por encima de la de FLAC.
    for rate in [0u64, 655_351] {
        let mut c = b.clone();
        let p = (rate << 44) | (packed & ((1 << 44) - 1));
        c[14..22].copy_from_slice(&p.to_be_bytes());
        assert!(parse_metadata(&c, 8).is_none(), "{rate}");
    }
}

/// Entradas al azar y tramas validas mutadas: nunca un panico ni un bucle largo.
#[test]
fn hostile_frames_never_panic() {
    let chans = vec![tone(2048, 24, 1), tone(2048, 24, 2)];
    let good = [
        frame(0, &chans, 24, 10, &[Kind::Lpc(12, 15, 12)], 0),
        frame(0, &chans, 24, 1, &[Kind::Fixed(3)], 0),
        frame(0, &chans, 24, 8, &[Kind::Verbatim, Kind::Fixed(1)], 2),
    ];
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let mut d = Decoder::new(StreamInfo { max_block: 65_535, ..info(2, 24) });
    for _ in 0..3000 {
        let mut f = good[(rnd() % 3) as usize].clone();
        // Casi siempre despues de la cabecera, para que se lean los subtramas.
        let start = if rnd() % 8 == 0 { 0 } else { FrameHeader::parse(&f).unwrap().len };
        for _ in 0..1 + rnd() % 8 {
            let i = start + (rnd() as usize) % (f.len() - start);
            f[i] = rnd() as u8;
        }
        if rnd() % 4 == 0 {
            f.truncate((rnd() as usize) % f.len());
        }
        let _ = d.decode(&f, true);
        let n = (rnd() % 64) as usize;
        let mut r: Vec<u8> = vec![0xFF, 0xF8];
        r.extend((0..n).map(|_| rnd() as u8));
        let _ = d.decode(&r, true);
    }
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
    let demux = Demuxer::open(Arc::new(Mem(data.to_vec())), Container::Flac, Duration::from_secs(20))?;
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

/// Archivo `.flac` de `frames` tramas de 4096 muestras, cada una con otra forma de codificarse.
fn file(channels: usize, bps: u32, frames: usize) -> (Vec<u8>, Vec<Vec<i64>>) {
    let n = 4096;
    let chans: Vec<Vec<i64>> = (0..channels).map(|c| tone(n * frames, bps, c as u64 + 5)).collect();
    let mut si = vec![0x10, 0x00, 0x10, 0x00, 0, 0, 0, 0, 0, 0];
    let packed: u64 = (44_100 << 44) | ((channels as u64 - 1) << 41) | (u64::from(bps - 1) << 36) | (n * frames) as u64;
    si.extend(packed.to_be_bytes());
    si.extend([0; 16]);
    let mut f = b"fLaC\x80\x00\x00\x22".to_vec();
    f.extend(si);
    let ways: [(u8, &[Kind]); 8] = [
        (0, &[Kind::Verbatim]),
        (0, &[Kind::Fixed(2)]),
        (0, &[Kind::Lpc(8, 14, 9)]),
        (8, &[Kind::Fixed(1), Kind::Fixed(3)]),
        (9, &[Kind::Lpc(4, 15, 3)]),
        (10, &[Kind::Lpc(12, 12, 6), Kind::Fixed(4)]),
        (0, &[Kind::Lpc(32, 15, 14)]),
        (10, &[Kind::Fixed(0)]),
    ];
    for k in 0..frames {
        let (mut assignment, kinds) = ways[k % ways.len()];
        if channels != 2 {
            assignment = 0;
        }
        let assignment = if assignment == 0 { channels as u8 - 1 } else { assignment };
        let part: Vec<Vec<i64>> = chans.iter().map(|c| c[k * n..(k + 1) * n].to_vec()).collect();
        f.extend(frame(k as u64, &part, bps, assignment, kinds, 0));
    }
    (f, chans)
}

/// Windows decodifica igual los archivos del codificador de prueba: muestra a muestra.
#[test]
fn media_foundation_decodes_the_same() {
    for (channels, bps) in [(2usize, 16u32), (1, 16), (2, 24), (6, 16)] {
        let (f, chans) = file(channels, bps, 8);
        let (rate, ch, pcm) = mf_decode(&f).unwrap();
        assert_eq!((rate, ch), (44_100, channels));
        assert_eq!(pcm.len(), chans[0].len() * channels, "{channels} {bps}");
        // Y el propio, trama a trama.
        let info = parse_metadata(&f[4..], 8).unwrap().0;
        let mut d = Decoder::new(info);
        let mut pos = 4 + 38;
        let mut own = Vec::new();
        while pos < f.len() {
            let (len, n) = d.decode(&f[pos..], true).unwrap();
            pos += len;
            own.extend((0..n).map(|i| (0..channels).map(|c| d.channel(c)[i]).collect::<Vec<_>>()));
        }
        let scale = 1.0 / f64::from(1u32 << (bps - 1));
        let mut worst = 0f64;
        for (i, s) in own.iter().enumerate() {
            for c in 0..channels {
                assert_eq!(s[c], chans[c][i]);
                worst = worst.max((s[c] as f64 * scale - f64::from(pcm[i * channels + c])).abs());
            }
        }
        // Sin perdidas: lo de Windows, en coma flotante, es lo mismo (salvo el redondeo a f32).
        assert!(worst <= scale * 0.5, "{channels} canales, {bps} bits: {worst}");
    }
}

/// El CRC-16 de ocho en ocho bytes da lo mismo que bit a bit, con cualquier longitud.
#[test]
fn crc16_matches_the_bit_by_bit_one() {
    let data: Vec<u8> = (0..4096u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    for len in (0..100).chain([255, 256, 1023, 4096]) {
        let mut want = 0u16;
        for &b in &data[..len] {
            want ^= u16::from(b) << 8;
            for _ in 0..8 {
                want = if want & 0x8000 != 0 { (want << 1) ^ 0x8005 } else { want << 1 };
            }
        }
        assert_eq!(crc16(&data[..len]), want, "longitud {len}");
    }
}
