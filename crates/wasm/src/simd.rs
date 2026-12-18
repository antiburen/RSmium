//! SIMD de 128 bits (y relaxed SIMD con la semantica determinista de la version no relajada), por
//! carriles y en codigo portable. Los v128 ocupan dos ranuras: la baja primero.

use crate::exec::{f32_max as fmax32, f32_min as fmin32, f64_max as fmax64, f64_min as fmin64};
use crate::store::{Trap, TrapKind};

type V = [u8; 16];

fn get(r: &[u64], i: usize) -> V {
    let v = r[i] as u128 | ((r[i + 1] as u128) << 64);
    v.to_le_bytes()
}

fn set(r: &mut [u64], i: usize, v: V) {
    let x = u128::from_le_bytes(v);
    r[i] = x as u64;
    r[i + 1] = (x >> 64) as u64;
}

macro_rules! lanes {
    ($name:ident, $from:ident, $t:ty, $n:literal, $w:literal) => {
        fn $name(v: &V) -> [$t; $n] {
            let mut o = [<$t>::default(); $n];
            for (i, x) in o.iter_mut().enumerate() {
                let mut b = [0u8; $w];
                b.copy_from_slice(&v[i * $w..i * $w + $w]);
                *x = <$t>::from_le_bytes(b);
            }
            o
        }
        fn $from(a: [$t; $n]) -> V {
            let mut v = [0u8; 16];
            for (i, x) in a.iter().enumerate() {
                v[i * $w..i * $w + $w].copy_from_slice(&x.to_le_bytes());
            }
            v
        }
    };
}

lanes!(i8s, from_i8, i8, 16, 1);
lanes!(u8s, from_u8, u8, 16, 1);
lanes!(i16s, from_i16, i16, 8, 2);
lanes!(u16s, from_u16, u16, 8, 2);
lanes!(i32s, from_i32, i32, 4, 4);
lanes!(u32s, from_u32, u32, 4, 4);
lanes!(i64s, from_i64, i64, 2, 8);
lanes!(u64s, from_u64, u64, 2, 8);
lanes!(f32s, from_f32, f32, 4, 4);
lanes!(f64s, from_f64, f64, 2, 8);

fn map<T: Copy, const N: usize>(a: [T; N], f: impl Fn(T) -> T) -> [T; N] {
    a.map(f)
}

fn zip<T: Copy + Default, const N: usize>(a: [T; N], b: [T; N], f: impl Fn(T, T) -> T) -> [T; N] {
    let mut o = [T::default(); N];
    for i in 0..N {
        o[i] = f(a[i], b[i]);
    }
    o
}

fn mask<T: Copy, const N: usize, M: Copy + Default>(a: [T; N], b: [T; N], f: impl Fn(T, T) -> bool, on: M) -> [M; N] {
    let mut o = [M::default(); N];
    for i in 0..N {
        if f(a[i], b[i]) {
            o[i] = on;
        }
    }
    o
}

fn sat_i8(x: i32) -> i8 {
    x.clamp(-128, 127) as i8
}
fn sat_u8(x: i32) -> u8 {
    x.clamp(0, 255) as u8
}
fn sat_i16(x: i32) -> i16 {
    x.clamp(-32768, 32767) as i16
}
fn sat_u16(x: i32) -> u16 {
    x.clamp(0, 65535) as u16
}

fn trunc_sat_i32(x: f64) -> i32 {
    x as i32
}
fn trunc_sat_u32(x: f64) -> u32 {
    x as u32
}

/// Operacion SIMD sin acceso a memoria; operandos desde `b`, resultado en `b`.
pub(crate) fn exec(op: u16, r: &mut [u64], b: usize, imm: u32, consts: &[u128]) -> Result<(), Trap> {
    let s = |k: usize| r[b + k];
    match op {
        12 => {
            let c = consts.get(imm as usize).copied().unwrap_or(0);
            set(r, b, c.to_le_bytes());
            return Ok(());
        }
        13 => {
            let a = get(r, b);
            let c = get(r, b + 2);
            let l = consts.get(imm as usize).copied().unwrap_or(0).to_le_bytes();
            let mut o = [0u8; 16];
            for i in 0..16 {
                let k = l[i] as usize;
                o[i] = if k < 16 { a[k] } else { c[k & 15] };
            }
            set(r, b, o);
            return Ok(());
        }
        15 => {
            set(r, b, [s(0) as u8; 16]);
            return Ok(());
        }
        16 => {
            set(r, b, from_u16([s(0) as u16; 8]));
            return Ok(());
        }
        17 | 19 => {
            set(r, b, from_u32([s(0) as u32; 4]));
            return Ok(());
        }
        18 | 20 => {
            set(r, b, from_u64([s(0); 2]));
            return Ok(());
        }
        21..=34 => {
            let a = get(r, b);
            let l = imm as usize;
            match op {
                21 => r[b] = i8s(&a)[l] as i32 as u32 as u64,
                22 => r[b] = a[l] as u64,
                24 => r[b] = i16s(&a)[l] as i32 as u32 as u64,
                25 => r[b] = u16s(&a)[l] as u64,
                27 | 31 => r[b] = u32s(&a)[l] as u64,
                29 | 33 => r[b] = u64s(&a)[l],
                23 => {
                    let mut v = a;
                    v[l] = s(2) as u8;
                    set(r, b, v);
                }
                26 => {
                    let mut v = u16s(&a);
                    v[l] = s(2) as u16;
                    set(r, b, from_u16(v));
                }
                28 | 32 => {
                    let mut v = u32s(&a);
                    v[l] = s(2) as u32;
                    set(r, b, from_u32(v));
                }
                _ => {
                    let mut v = u64s(&a);
                    v[l] = s(2);
                    set(r, b, from_u64(v));
                }
            }
            return Ok(());
        }
        _ => {}
    }
    let a = get(r, b);
    // Segundo operando: v128 en b+2 (o escalar en b+2 para los desplazamientos).
    let bv = if r.len() >= b + 4 { get(r, b + 2) } else { [0; 16] };
    let cv = if r.len() >= b + 6 { get(r, b + 4) } else { [0; 16] };
    let sh = if r.len() > b + 2 { r[b + 2] as u32 } else { 0 };
    let out: V = match op {
        14 | 0x100 => {
            let mut o = [0u8; 16];
            for i in 0..16 {
                let k = bv[i] as usize;
                o[i] = if k < 16 { a[k] } else { 0 };
            }
            o
        }
        35..=44 => {
            let (x, y, ux, uy) = (i8s(&a), i8s(&bv), u8s(&a), u8s(&bv));
            let m: [u8; 16] = match op {
                35 => mask(ux, uy, |p, q| p == q, 0xff),
                36 => mask(ux, uy, |p, q| p != q, 0xff),
                37 => mask(x, y, |p, q| p < q, 0xff),
                38 => mask(ux, uy, |p, q| p < q, 0xff),
                39 => mask(x, y, |p, q| p > q, 0xff),
                40 => mask(ux, uy, |p, q| p > q, 0xff),
                41 => mask(x, y, |p, q| p <= q, 0xff),
                42 => mask(ux, uy, |p, q| p <= q, 0xff),
                43 => mask(x, y, |p, q| p >= q, 0xff),
                _ => mask(ux, uy, |p, q| p >= q, 0xff),
            };
            m
        }
        45..=54 => {
            let (x, y, ux, uy) = (i16s(&a), i16s(&bv), u16s(&a), u16s(&bv));
            let m: [u16; 8] = match op {
                45 => mask(ux, uy, |p, q| p == q, 0xffff),
                46 => mask(ux, uy, |p, q| p != q, 0xffff),
                47 => mask(x, y, |p, q| p < q, 0xffff),
                48 => mask(ux, uy, |p, q| p < q, 0xffff),
                49 => mask(x, y, |p, q| p > q, 0xffff),
                50 => mask(ux, uy, |p, q| p > q, 0xffff),
                51 => mask(x, y, |p, q| p <= q, 0xffff),
                52 => mask(ux, uy, |p, q| p <= q, 0xffff),
                53 => mask(x, y, |p, q| p >= q, 0xffff),
                _ => mask(ux, uy, |p, q| p >= q, 0xffff),
            };
            from_u16(m)
        }
        55..=64 => {
            let (x, y, ux, uy) = (i32s(&a), i32s(&bv), u32s(&a), u32s(&bv));
            let m: [u32; 4] = match op {
                55 => mask(ux, uy, |p, q| p == q, u32::MAX),
                56 => mask(ux, uy, |p, q| p != q, u32::MAX),
                57 => mask(x, y, |p, q| p < q, u32::MAX),
                58 => mask(ux, uy, |p, q| p < q, u32::MAX),
                59 => mask(x, y, |p, q| p > q, u32::MAX),
                60 => mask(ux, uy, |p, q| p > q, u32::MAX),
                61 => mask(x, y, |p, q| p <= q, u32::MAX),
                62 => mask(ux, uy, |p, q| p <= q, u32::MAX),
                63 => mask(x, y, |p, q| p >= q, u32::MAX),
                _ => mask(ux, uy, |p, q| p >= q, u32::MAX),
            };
            from_u32(m)
        }
        65..=70 => {
            let (x, y) = (f32s(&a), f32s(&bv));
            let m: [u32; 4] = match op {
                65 => mask(x, y, |p, q| p == q, u32::MAX),
                66 => mask(x, y, |p, q| p != q, u32::MAX),
                67 => mask(x, y, |p, q| p < q, u32::MAX),
                68 => mask(x, y, |p, q| p > q, u32::MAX),
                69 => mask(x, y, |p, q| p <= q, u32::MAX),
                _ => mask(x, y, |p, q| p >= q, u32::MAX),
            };
            from_u32(m)
        }
        71..=76 => {
            let (x, y) = (f64s(&a), f64s(&bv));
            let m: [u64; 2] = match op {
                71 => mask(x, y, |p, q| p == q, u64::MAX),
                72 => mask(x, y, |p, q| p != q, u64::MAX),
                73 => mask(x, y, |p, q| p < q, u64::MAX),
                74 => mask(x, y, |p, q| p > q, u64::MAX),
                75 => mask(x, y, |p, q| p <= q, u64::MAX),
                _ => mask(x, y, |p, q| p >= q, u64::MAX),
            };
            from_u64(m)
        }
        77 => a.map(|x| !x),
        78 => zip(a, bv, |x, y| x & y),
        79 => zip(a, bv, |x, y| x & !y),
        80 => zip(a, bv, |x, y| x | y),
        81 => zip(a, bv, |x, y| x ^ y),
        82 | 0x109..=0x10c => {
            let mut o = [0u8; 16];
            for i in 0..16 {
                o[i] = (a[i] & cv[i]) | (bv[i] & !cv[i]);
            }
            o
        }
        83 => {
            r[b] = (u128::from_le_bytes(a) != 0) as u64;
            return Ok(());
        }
        94 => {
            let x = f64s(&a);
            from_f32([x[0] as f32, x[1] as f32, 0.0, 0.0])
        }
        95 => {
            let x = f32s(&a);
            from_f64([x[0] as f64, x[1] as f64])
        }
        96 => from_i8(map(i8s(&a), |x| x.wrapping_abs())),
        97 => from_i8(map(i8s(&a), |x| x.wrapping_neg())),
        98 => a.map(|x| x.count_ones() as u8),
        99 | 131 | 163 | 195 => {
            let all = match op {
                99 => a.iter().all(|x| *x != 0),
                131 => u16s(&a).iter().all(|x| *x != 0),
                163 => u32s(&a).iter().all(|x| *x != 0),
                _ => u64s(&a).iter().all(|x| *x != 0),
            };
            r[b] = all as u64;
            return Ok(());
        }
        100 | 132 | 164 | 196 => {
            let mut m = 0u32;
            match op {
                100 => i8s(&a).iter().enumerate().for_each(|(i, x)| m |= ((*x < 0) as u32) << i),
                132 => i16s(&a).iter().enumerate().for_each(|(i, x)| m |= ((*x < 0) as u32) << i),
                164 => i32s(&a).iter().enumerate().for_each(|(i, x)| m |= ((*x < 0) as u32) << i),
                _ => i64s(&a).iter().enumerate().for_each(|(i, x)| m |= ((*x < 0) as u32) << i),
            }
            r[b] = m as u64;
            return Ok(());
        }
        101 | 102 => {
            let (x, y) = (i16s(&a), i16s(&bv));
            let mut o = [0u8; 16];
            for i in 0..8 {
                o[i] = if op == 101 { sat_i8(x[i] as i32) as u8 } else { sat_u8(x[i] as i32) };
                o[i + 8] = if op == 101 { sat_i8(y[i] as i32) as u8 } else { sat_u8(y[i] as i32) };
            }
            o
        }
        103 | 104 | 105 | 106 | 224 | 225 | 227 => {
            let x = f32s(&a);
            match op {
                103 => from_f32(map(x, f32::ceil)),
                104 => from_f32(map(x, f32::floor)),
                105 => from_f32(map(x, f32::trunc)),
                106 => from_f32(map(x, f32::round_ties_even)),
                224 => from_u32(map(u32s(&a), |v| v & 0x7fff_ffff)),
                225 => from_u32(map(u32s(&a), |v| v ^ 0x8000_0000)),
                _ => from_f32(map(x, f32::sqrt)),
            }
        }
        107 => from_u8(map(u8s(&a), |x| x.wrapping_shl(sh & 7))),
        108 => from_i8(map(i8s(&a), |x| x.wrapping_shr(sh & 7))),
        109 => from_u8(map(u8s(&a), |x| x.wrapping_shr(sh & 7))),
        110 => zip(a, bv, |x, y| x.wrapping_add(y)),
        111 => from_i8(zip(i8s(&a), i8s(&bv), |x, y| x.saturating_add(y))),
        112 => zip(a, bv, |x, y| x.saturating_add(y)),
        113 => zip(a, bv, |x, y| x.wrapping_sub(y)),
        114 => from_i8(zip(i8s(&a), i8s(&bv), |x, y| x.saturating_sub(y))),
        115 => zip(a, bv, |x, y| x.saturating_sub(y)),
        116 | 117 | 122 | 148 | 236 | 237 | 239 => {
            let x = f64s(&a);
            match op {
                116 => from_f64(map(x, f64::ceil)),
                117 => from_f64(map(x, f64::floor)),
                122 => from_f64(map(x, f64::trunc)),
                148 => from_f64(map(x, f64::round_ties_even)),
                236 => from_u64(map(u64s(&a), |v| v & 0x7fff_ffff_ffff_ffff)),
                237 => from_u64(map(u64s(&a), |v| v ^ 0x8000_0000_0000_0000)),
                _ => from_f64(map(x, f64::sqrt)),
            }
        }
        118 => from_i8(zip(i8s(&a), i8s(&bv), |x, y| x.min(y))),
        119 => zip(a, bv, |x, y| x.min(y)),
        120 => from_i8(zip(i8s(&a), i8s(&bv), |x, y| x.max(y))),
        121 => zip(a, bv, |x, y| x.max(y)),
        123 => zip(a, bv, |x, y| ((x as u16 + y as u16 + 1) >> 1) as u8),
        124 | 125 => {
            let mut o = [0i16; 8];
            for i in 0..8 {
                o[i] = if op == 124 { a[2 * i] as i8 as i16 + a[2 * i + 1] as i8 as i16 } else { a[2 * i] as i16 + a[2 * i + 1] as i16 };
            }
            from_i16(o)
        }
        126 | 127 => {
            let (x, ux) = (i16s(&a), u16s(&a));
            let mut o = [0i32; 4];
            for i in 0..4 {
                o[i] = if op == 126 { x[2 * i] as i32 + x[2 * i + 1] as i32 } else { ux[2 * i] as i32 + ux[2 * i + 1] as i32 };
            }
            from_i32(o)
        }
        128 => from_i16(map(i16s(&a), |x| x.wrapping_abs())),
        129 => from_i16(map(i16s(&a), |x| x.wrapping_neg())),
        130 | 0x111 => from_i16(zip(i16s(&a), i16s(&bv), |x, y| sat_i16((x as i32 * y as i32 + 0x4000) >> 15))),
        133 | 134 => {
            let (x, y) = (i32s(&a), i32s(&bv));
            let mut o = [0u16; 8];
            for i in 0..4 {
                let f = |v: i32| if op == 133 { sat_i16(v) as u16 } else { sat_u16(v) };
                o[i] = f(x[i]);
                o[i + 4] = f(y[i]);
            }
            from_u16(o)
        }
        135..=138 => {
            let off = if op == 135 || op == 137 { 0 } else { 8 };
            let mut o = [0i16; 8];
            for i in 0..8 {
                o[i] = if op <= 136 { a[off + i] as i8 as i16 } else { a[off + i] as i16 };
            }
            from_i16(o)
        }
        139 => from_u16(map(u16s(&a), |x| x.wrapping_shl(sh & 15))),
        140 => from_i16(map(i16s(&a), |x| x.wrapping_shr(sh & 15))),
        141 => from_u16(map(u16s(&a), |x| x.wrapping_shr(sh & 15))),
        142 => from_u16(zip(u16s(&a), u16s(&bv), |x, y| x.wrapping_add(y))),
        143 => from_i16(zip(i16s(&a), i16s(&bv), |x, y| x.saturating_add(y))),
        144 => from_u16(zip(u16s(&a), u16s(&bv), |x, y| x.saturating_add(y))),
        145 => from_u16(zip(u16s(&a), u16s(&bv), |x, y| x.wrapping_sub(y))),
        146 => from_i16(zip(i16s(&a), i16s(&bv), |x, y| x.saturating_sub(y))),
        147 => from_u16(zip(u16s(&a), u16s(&bv), |x, y| x.saturating_sub(y))),
        149 => from_u16(zip(u16s(&a), u16s(&bv), |x, y| x.wrapping_mul(y))),
        150 => from_i16(zip(i16s(&a), i16s(&bv), |x, y| x.min(y))),
        151 => from_u16(zip(u16s(&a), u16s(&bv), |x, y| x.min(y))),
        152 => from_i16(zip(i16s(&a), i16s(&bv), |x, y| x.max(y))),
        153 => from_u16(zip(u16s(&a), u16s(&bv), |x, y| x.max(y))),
        155 => from_u16(zip(u16s(&a), u16s(&bv), |x, y| ((x as u32 + y as u32 + 1) >> 1) as u16)),
        156..=159 => {
            let off = if op == 156 || op == 158 { 0 } else { 8 };
            let mut o = [0i16; 8];
            for i in 0..8 {
                o[i] = if op <= 157 {
                    (a[off + i] as i8 as i16).wrapping_mul(bv[off + i] as i8 as i16)
                } else {
                    (a[off + i] as u16).wrapping_mul(bv[off + i] as u16) as i16
                };
            }
            from_i16(o)
        }
        160 => from_i32(map(i32s(&a), |x| x.wrapping_abs())),
        161 => from_i32(map(i32s(&a), |x| x.wrapping_neg())),
        167..=170 => {
            let (x, ux) = (i16s(&a), u16s(&a));
            let off = if op == 167 || op == 169 { 0 } else { 4 };
            let mut o = [0i32; 4];
            for i in 0..4 {
                o[i] = if op <= 168 { x[off + i] as i32 } else { ux[off + i] as i32 };
            }
            from_i32(o)
        }
        171 => from_u32(map(u32s(&a), |x| x.wrapping_shl(sh & 31))),
        172 => from_i32(map(i32s(&a), |x| x.wrapping_shr(sh & 31))),
        173 => from_u32(map(u32s(&a), |x| x.wrapping_shr(sh & 31))),
        174 => from_u32(zip(u32s(&a), u32s(&bv), |x, y| x.wrapping_add(y))),
        177 => from_u32(zip(u32s(&a), u32s(&bv), |x, y| x.wrapping_sub(y))),
        181 => from_u32(zip(u32s(&a), u32s(&bv), |x, y| x.wrapping_mul(y))),
        182 => from_i32(zip(i32s(&a), i32s(&bv), |x, y| x.min(y))),
        183 => from_u32(zip(u32s(&a), u32s(&bv), |x, y| x.min(y))),
        184 => from_i32(zip(i32s(&a), i32s(&bv), |x, y| x.max(y))),
        185 => from_u32(zip(u32s(&a), u32s(&bv), |x, y| x.max(y))),
        186 => {
            let (x, y) = (i16s(&a), i16s(&bv));
            let mut o = [0i32; 4];
            for i in 0..4 {
                o[i] = (x[2 * i] as i32 * y[2 * i] as i32).wrapping_add(x[2 * i + 1] as i32 * y[2 * i + 1] as i32);
            }
            from_i32(o)
        }
        188..=191 => {
            let (x, y, ux, uy) = (i16s(&a), i16s(&bv), u16s(&a), u16s(&bv));
            let off = if op == 188 || op == 190 { 0 } else { 4 };
            let mut o = [0u32; 4];
            for i in 0..4 {
                o[i] =
                    if op <= 189 { (x[off + i] as i32).wrapping_mul(y[off + i] as i32) as u32 } else { (ux[off + i] as u32).wrapping_mul(uy[off + i] as u32) };
            }
            from_u32(o)
        }
        192 => from_i64(map(i64s(&a), |x| x.wrapping_abs())),
        193 => from_i64(map(i64s(&a), |x| x.wrapping_neg())),
        199..=202 => {
            let (x, ux) = (i32s(&a), u32s(&a));
            let off = if op == 199 || op == 201 { 0 } else { 2 };
            let mut o = [0i64; 2];
            for i in 0..2 {
                o[i] = if op <= 200 { x[off + i] as i64 } else { ux[off + i] as i64 };
            }
            from_i64(o)
        }
        203 => from_u64(map(u64s(&a), |x| x.wrapping_shl(sh & 63))),
        204 => from_i64(map(i64s(&a), |x| x.wrapping_shr(sh & 63))),
        205 => from_u64(map(u64s(&a), |x| x.wrapping_shr(sh & 63))),
        206 => from_u64(zip(u64s(&a), u64s(&bv), |x, y| x.wrapping_add(y))),
        209 => from_u64(zip(u64s(&a), u64s(&bv), |x, y| x.wrapping_sub(y))),
        213 => from_u64(zip(u64s(&a), u64s(&bv), |x, y| x.wrapping_mul(y))),
        214..=219 => {
            let (x, y) = (i64s(&a), i64s(&bv));
            let m: [u64; 2] = match op {
                214 => mask(x, y, |p, q| p == q, u64::MAX),
                215 => mask(x, y, |p, q| p != q, u64::MAX),
                216 => mask(x, y, |p, q| p < q, u64::MAX),
                217 => mask(x, y, |p, q| p > q, u64::MAX),
                218 => mask(x, y, |p, q| p <= q, u64::MAX),
                _ => mask(x, y, |p, q| p >= q, u64::MAX),
            };
            from_u64(m)
        }
        220..=223 => {
            let (x, y, ux, uy) = (i32s(&a), i32s(&bv), u32s(&a), u32s(&bv));
            let off = if op == 220 || op == 222 { 0 } else { 2 };
            let mut o = [0u64; 2];
            for i in 0..2 {
                o[i] =
                    if op <= 221 { (x[off + i] as i64).wrapping_mul(y[off + i] as i64) as u64 } else { (ux[off + i] as u64).wrapping_mul(uy[off + i] as u64) };
            }
            from_u64(o)
        }
        228..=235 | 0x10d | 0x10e => {
            let (x, y) = (f32s(&a), f32s(&bv));
            from_f32(match op {
                228 => zip(x, y, |p, q| p + q),
                229 => zip(x, y, |p, q| p - q),
                230 => zip(x, y, |p, q| p * q),
                231 => zip(x, y, |p, q| p / q),
                232 | 0x10d => zip(x, y, fmin32),
                233 | 0x10e => zip(x, y, fmax32),
                234 => zip(x, y, |p, q| if q < p { q } else { p }),
                _ => zip(x, y, |p, q| if p < q { q } else { p }),
            })
        }
        240..=247 | 0x10f | 0x110 => {
            let (x, y) = (f64s(&a), f64s(&bv));
            from_f64(match op {
                240 => zip(x, y, |p, q| p + q),
                241 => zip(x, y, |p, q| p - q),
                242 => zip(x, y, |p, q| p * q),
                243 => zip(x, y, |p, q| p / q),
                244 | 0x10f => zip(x, y, fmin64),
                245 | 0x110 => zip(x, y, fmax64),
                246 => zip(x, y, |p, q| if q < p { q } else { p }),
                _ => zip(x, y, |p, q| if p < q { q } else { p }),
            })
        }
        248 | 0x101 => from_i32(f32s(&a).map(|x| trunc_sat_i32(x as f64))),
        249 | 0x102 => from_u32(f32s(&a).map(|x| trunc_sat_u32(x as f64))),
        250 => from_f32(i32s(&a).map(|x| x as f32)),
        251 => from_f32(u32s(&a).map(|x| x as f32)),
        252 | 0x103 => {
            let x = f64s(&a);
            from_i32([trunc_sat_i32(x[0]), trunc_sat_i32(x[1]), 0, 0])
        }
        253 | 0x104 => {
            let x = f64s(&a);
            from_u32([trunc_sat_u32(x[0]), trunc_sat_u32(x[1]), 0, 0])
        }
        254 => {
            let x = i32s(&a);
            from_f64([x[0] as f64, x[1] as f64])
        }
        255 => {
            let x = u32s(&a);
            from_f64([x[0] as f64, x[1] as f64])
        }
        0x105 | 0x106 => {
            let (x, y, z) = (f32s(&a), f32s(&bv), f32s(&cv));
            let mut o = [0f32; 4];
            for i in 0..4 {
                o[i] = if op == 0x105 { x[i] * y[i] + z[i] } else { -(x[i] * y[i]) + z[i] };
            }
            from_f32(o)
        }
        0x107 | 0x108 => {
            let (x, y, z) = (f64s(&a), f64s(&bv), f64s(&cv));
            let mut o = [0f64; 2];
            for i in 0..2 {
                o[i] = if op == 0x107 { x[i] * y[i] + z[i] } else { -(x[i] * y[i]) + z[i] };
            }
            from_f64(o)
        }
        0x112 => {
            let (x, y) = (i8s(&a), i8s(&bv));
            let mut o = [0i16; 8];
            for i in 0..8 {
                o[i] = (x[2 * i] as i16 * y[2 * i] as i16).wrapping_add(x[2 * i + 1] as i16 * y[2 * i + 1] as i16);
            }
            from_i16(o)
        }
        0x113 => {
            let (x, y, z) = (i8s(&a), i8s(&bv), i32s(&cv));
            let mut o = [0i32; 4];
            for i in 0..4 {
                let mut acc = z[i];
                for k in 0..4 {
                    acc = acc.wrapping_add(x[4 * i + k] as i32 * y[4 * i + k] as i32);
                }
                o[i] = acc;
            }
            from_i32(o)
        }
        _ => return Err(Trap::new(TrapKind::Unsupported("unknown SIMD instruction"))),
    };
    set(r, b, out);
    Ok(())
}

/// Accesos SIMD a memoria (`MemOp` con `k = 0x100 + sub`). `v` es la ranura del valor (en las de carril,
/// el v128 de entrada; el resultado va una ranura antes, en la base).
pub(crate) fn mem(sub: u16, data: &mut [u8], ea: u64, r: &mut [u64], v: usize, lane: u8) -> Result<(), Trap> {
    let oob = || Trap::new(TrapKind::MemoryOutOfBounds);
    let ea = usize::try_from(ea).map_err(|_| oob())?;
    let rd = |n: usize| -> Result<&[u8], Trap> { data.get(ea..ea.checked_add(n).ok_or_else(oob)?).ok_or_else(oob) };
    let l = lane as usize;
    match sub {
        0 => {
            let mut o = [0u8; 16];
            o.copy_from_slice(rd(16)?);
            set(r, v, o);
        }
        1..=6 => {
            let b = rd(8)?;
            let o = match sub {
                1 => from_i16(std::array::from_fn(|i| b[i] as i8 as i16)),
                2 => from_i16(std::array::from_fn(|i| b[i] as i16)),
                3 => from_i32(std::array::from_fn(|i| i16::from_le_bytes([b[2 * i], b[2 * i + 1]]) as i32)),
                4 => from_i32(std::array::from_fn(|i| u16::from_le_bytes([b[2 * i], b[2 * i + 1]]) as i32)),
                5 => from_i64(std::array::from_fn(|i| i32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]) as i64)),
                _ => from_i64(std::array::from_fn(|i| u32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]) as i64)),
            };
            set(r, v, o);
        }
        7..=10 | 92 | 93 => {
            let n = match sub {
                7 => 1,
                8 => 2,
                9 | 92 => 4,
                _ => 8,
            };
            let b = rd(n)?;
            let mut o = [0u8; 16];
            if sub >= 92 {
                o[..n].copy_from_slice(b);
            } else {
                for k in 0..16 / n {
                    o[k * n..k * n + n].copy_from_slice(b);
                }
            }
            set(r, v, o);
        }
        11 => {
            let x = get(r, v);
            let d = data.get_mut(ea..ea.checked_add(16).ok_or_else(oob)?).ok_or_else(oob)?;
            d.copy_from_slice(&x);
        }
        84..=87 => {
            let n = 1 << (sub - 84);
            let b = rd(n)?;
            let mut x = get(r, v);
            x[l * n..l * n + n].copy_from_slice(b);
            set(r, v - 1, x);
        }
        88..=91 => {
            let n = 1 << (sub - 88);
            let x = get(r, v);
            let d = data.get_mut(ea..ea.checked_add(n).ok_or_else(oob)?).ok_or_else(oob)?;
            d.copy_from_slice(&x[l * n..l * n + n]);
        }
        _ => return Err(Trap::new(TrapKind::Unsupported("unknown SIMD memory instruction"))),
    }
    Ok(())
}
