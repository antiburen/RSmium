//! SIMD de 128 bits (y relaxed SIMD con la semantica determinista de la version no relajada), por
//! carriles y en codigo portable. Los v128 ocupan dos ranuras: la baja primero.

use crate::exec::FRAME_WINDOW;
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

// ---------- ranuras directas (`Ins::V`) ----------
//
// Los v128 como `u128` y los carriles como arrays: el compilador lo vectoriza. Las operaciones
// poco frecuentes van por `exec` con los operandos copiados a ranuras seguidas.

type R = [u64; FRAME_WINDOW];

#[inline(always)]
fn at(x: u16, k: usize) -> usize {
    (x as usize + k) & (FRAME_WINDOW - 1)
}

#[inline(always)]
pub(crate) fn rv(r: &R, x: u16) -> u128 {
    r[at(x, 0)] as u128 | (r[at(x, 1)] as u128) << 64
}

#[inline(always)]
pub(crate) fn wv(r: &mut R, x: u16, v: u128) {
    r[at(x, 0)] = v as u64;
    r[at(x, 1)] = (v >> 64) as u64;
}

/// Carril de un v128: se lee de los bits bajos y se devuelve extendido con ceros.
trait Lane: Copy {
    const BITS: u32;
    fn from(v: u128) -> Self;
    fn bits(self) -> u128;
}

macro_rules! int_lane {
    ($t:ty, $u:ty) => {
        impl Lane for $t {
            const BITS: u32 = <$u>::BITS;
            #[inline(always)]
            fn from(v: u128) -> Self {
                v as $u as $t
            }
            #[inline(always)]
            fn bits(self) -> u128 {
                self as $u as u128
            }
        }
    };
}
int_lane!(i8, u8);
int_lane!(u8, u8);
int_lane!(i16, u16);
int_lane!(u16, u16);
int_lane!(i32, u32);
int_lane!(u32, u32);
int_lane!(i64, u64);
int_lane!(u64, u64);

impl Lane for f32 {
    const BITS: u32 = 32;
    #[inline(always)]
    fn from(v: u128) -> Self {
        f32::from_bits(v as u32)
    }
    #[inline(always)]
    fn bits(self) -> u128 {
        self.to_bits() as u128
    }
}

impl Lane for f64 {
    const BITS: u32 = 64;
    #[inline(always)]
    fn from(v: u128) -> Self {
        f64::from_bits(v as u64)
    }
    #[inline(always)]
    fn bits(self) -> u128 {
        self.to_bits() as u128
    }
}

#[inline(always)]
fn split<T: Lane, const N: usize>(v: u128) -> [T; N] {
    std::array::from_fn(|k| T::from(v >> (k as u32 * T::BITS)))
}

#[inline(always)]
fn join<T: Lane, const N: usize>(a: [T; N]) -> u128 {
    let mut v = 0u128;
    for (k, x) in a.into_iter().enumerate() {
        v |= x.bits() << (k as u32 * T::BITS);
    }
    v
}

#[inline(always)]
fn z<T: Lane, const N: usize>(a: u128, b: u128, f: impl Fn(T, T) -> T) -> u128 {
    let (x, y) = (split::<T, N>(a), split::<T, N>(b));
    join::<T, N>(std::array::from_fn(|k| f(x[k], y[k])))
}

#[inline(always)]
fn m1<T: Lane, const N: usize>(a: u128, f: impl Fn(T) -> T) -> u128 {
    join::<T, N>(split::<T, N>(a).map(f))
}

#[inline(always)]
fn cmp<T: Lane, const N: usize>(a: u128, b: u128, f: impl Fn(T, T) -> bool) -> u128 {
    let (x, y) = (split::<T, N>(a), split::<T, N>(b));
    let ones = u128::MAX >> (128 - T::BITS);
    let mut v = 0u128;
    for k in 0..N {
        if f(x[k], y[k]) {
            v |= ones << (k as u32 * T::BITS);
        }
    }
    v
}

#[inline(always)]
fn splat<T: Lane, const N: usize>(x: T) -> u128 {
    join::<T, N>([x; N])
}

/// Carriles `T` a `U` (de la mitad baja o alta) con extension: `f` hace la conversion.
#[inline(always)]
fn widen<T: Lane, U: Lane, const N: usize, const M: usize>(a: u128, high: bool, f: impl Fn(T) -> U) -> u128 {
    let x = split::<T, N>(a);
    let off = if high { M } else { 0 };
    join::<U, M>(std::array::from_fn(|k| f(x[off + k])))
}

/// Dos v128 de carriles `T` en uno de carriles `U` de la mitad de ancho, con saturacion.
#[inline(always)]
fn narrow<T: Lane, U: Lane, const N: usize, const M: usize>(a: u128, b: u128, f: impl Fn(T) -> U) -> u128 {
    let (x, y) = (split::<T, N>(a), split::<T, N>(b));
    join::<U, M>(std::array::from_fn(|k| if k < N { f(x[k]) } else { f(y[k - N]) }))
}

/// Productos de las mitades (baja o alta) con extension: `extmul`.
#[inline(always)]
fn extmul<T: Lane, U: Lane, const N: usize, const M: usize>(a: u128, b: u128, high: bool, f: impl Fn(T, T) -> U) -> u128 {
    let (x, y) = (split::<T, N>(a), split::<T, N>(b));
    let off = if high { M } else { 0 };
    join::<U, M>(std::array::from_fn(|k| f(x[off + k], y[off + k])))
}

/// Suma de pares vecinos con extension: `extadd_pairwise`.
#[inline(always)]
fn pairs<T: Lane, U: Lane, const N: usize, const M: usize>(a: u128, f: impl Fn(T, T) -> U) -> u128 {
    let x = split::<T, N>(a);
    join::<U, M>(std::array::from_fn(|k| f(x[2 * k], x[2 * k + 1])))
}

#[inline(always)]
fn bitmask<T: Lane + PartialOrd + Default, const N: usize>(a: u128) -> u64 {
    let x = split::<T, N>(a);
    let mut m = 0u64;
    for (k, v) in x.into_iter().enumerate() {
        m |= ((v < T::default()) as u64) << k;
    }
    m
}

#[inline(always)]
fn all_true<T: Lane + PartialEq + Default, const N: usize>(a: u128) -> u64 {
    split::<T, N>(a).iter().all(|v| *v != T::default()) as u64
}

/// Operaciones de dos v128 que dan un v128 (en el despacho principal: `bin_ops!`).
#[inline(always)]
pub(crate) fn bin(op: u16, x: u128, y: u128) -> u128 {
    match op {
        14 => {
            let (p, q) = (x.to_le_bytes(), y.to_le_bytes());
            u128::from_le_bytes(std::array::from_fn(|i| {
                let k = q[i] as usize;
                if k < 16 { p[k] } else { 0 }
            }))
        }
        35 => cmp::<u8, 16>(x, y, |p, q| p == q),
        36 => cmp::<u8, 16>(x, y, |p, q| p != q),
        37 => cmp::<i8, 16>(x, y, |p, q| p < q),
        38 => cmp::<u8, 16>(x, y, |p, q| p < q),
        39 => cmp::<i8, 16>(x, y, |p, q| p > q),
        40 => cmp::<u8, 16>(x, y, |p, q| p > q),
        41 => cmp::<i8, 16>(x, y, |p, q| p <= q),
        42 => cmp::<u8, 16>(x, y, |p, q| p <= q),
        43 => cmp::<i8, 16>(x, y, |p, q| p >= q),
        44 => cmp::<u8, 16>(x, y, |p, q| p >= q),
        45 => cmp::<u16, 8>(x, y, |p, q| p == q),
        46 => cmp::<u16, 8>(x, y, |p, q| p != q),
        47 => cmp::<i16, 8>(x, y, |p, q| p < q),
        48 => cmp::<u16, 8>(x, y, |p, q| p < q),
        49 => cmp::<i16, 8>(x, y, |p, q| p > q),
        50 => cmp::<u16, 8>(x, y, |p, q| p > q),
        51 => cmp::<i16, 8>(x, y, |p, q| p <= q),
        52 => cmp::<u16, 8>(x, y, |p, q| p <= q),
        53 => cmp::<i16, 8>(x, y, |p, q| p >= q),
        54 => cmp::<u16, 8>(x, y, |p, q| p >= q),
        55 => cmp::<u32, 4>(x, y, |p, q| p == q),
        56 => cmp::<u32, 4>(x, y, |p, q| p != q),
        57 => cmp::<i32, 4>(x, y, |p, q| p < q),
        58 => cmp::<u32, 4>(x, y, |p, q| p < q),
        59 => cmp::<i32, 4>(x, y, |p, q| p > q),
        60 => cmp::<u32, 4>(x, y, |p, q| p > q),
        61 => cmp::<i32, 4>(x, y, |p, q| p <= q),
        62 => cmp::<u32, 4>(x, y, |p, q| p <= q),
        63 => cmp::<i32, 4>(x, y, |p, q| p >= q),
        64 => cmp::<u32, 4>(x, y, |p, q| p >= q),
        78 => x & y,
        79 => x & !y,
        80 => x | y,
        81 => x ^ y,
        101 => narrow::<i16, i8, 8, 16>(x, y, |p| p.clamp(-128, 127) as i8),
        102 => narrow::<i16, u8, 8, 16>(x, y, |p| p.clamp(0, 255) as u8),
        110 => z::<u8, 16>(x, y, |p, q| p.wrapping_add(q)),
        111 => z::<i8, 16>(x, y, |p, q| p.saturating_add(q)),
        112 => z::<u8, 16>(x, y, |p, q| p.saturating_add(q)),
        113 => z::<u8, 16>(x, y, |p, q| p.wrapping_sub(q)),
        114 => z::<i8, 16>(x, y, |p, q| p.saturating_sub(q)),
        115 => z::<u8, 16>(x, y, |p, q| p.saturating_sub(q)),
        118 => z::<i8, 16>(x, y, |p, q| p.min(q)),
        119 => z::<u8, 16>(x, y, |p, q| p.min(q)),
        120 => z::<i8, 16>(x, y, |p, q| p.max(q)),
        121 => z::<u8, 16>(x, y, |p, q| p.max(q)),
        123 => z::<u8, 16>(x, y, |p, q| ((p as u16 + q as u16 + 1) >> 1) as u8),
        130 => z::<i16, 8>(x, y, |p, q| ((p as i32 * q as i32 + 0x4000) >> 15).clamp(-32768, 32767) as i16),
        133 => narrow::<i32, i16, 4, 8>(x, y, |p| p.clamp(-32768, 32767) as i16),
        134 => narrow::<i32, u16, 4, 8>(x, y, |p| p.clamp(0, 65535) as u16),
        142 => z::<u16, 8>(x, y, |p, q| p.wrapping_add(q)),
        143 => z::<i16, 8>(x, y, |p, q| p.saturating_add(q)),
        144 => z::<u16, 8>(x, y, |p, q| p.saturating_add(q)),
        145 => z::<u16, 8>(x, y, |p, q| p.wrapping_sub(q)),
        146 => z::<i16, 8>(x, y, |p, q| p.saturating_sub(q)),
        147 => z::<u16, 8>(x, y, |p, q| p.saturating_sub(q)),
        149 => z::<u16, 8>(x, y, |p, q| p.wrapping_mul(q)),
        150 => z::<i16, 8>(x, y, |p, q| p.min(q)),
        151 => z::<u16, 8>(x, y, |p, q| p.min(q)),
        152 => z::<i16, 8>(x, y, |p, q| p.max(q)),
        153 => z::<u16, 8>(x, y, |p, q| p.max(q)),
        155 => z::<u16, 8>(x, y, |p, q| ((p as u32 + q as u32 + 1) >> 1) as u16),
        156 => extmul::<i8, i16, 16, 8>(x, y, false, |p, q| p as i16 * q as i16),
        157 => extmul::<i8, i16, 16, 8>(x, y, true, |p, q| p as i16 * q as i16),
        158 => extmul::<u8, u16, 16, 8>(x, y, false, |p, q| p as u16 * q as u16),
        159 => extmul::<u8, u16, 16, 8>(x, y, true, |p, q| p as u16 * q as u16),
        174 => z::<u32, 4>(x, y, |p, q| p.wrapping_add(q)),
        177 => z::<u32, 4>(x, y, |p, q| p.wrapping_sub(q)),
        181 => z::<u32, 4>(x, y, |p, q| p.wrapping_mul(q)),
        182 => z::<i32, 4>(x, y, |p, q| p.min(q)),
        183 => z::<u32, 4>(x, y, |p, q| p.min(q)),
        184 => z::<i32, 4>(x, y, |p, q| p.max(q)),
        185 => z::<u32, 4>(x, y, |p, q| p.max(q)),
        186 => {
            let (p, q) = (split::<i16, 8>(x), split::<i16, 8>(y));
            join::<i32, 4>(std::array::from_fn(|k| (p[2 * k] as i32 * q[2 * k] as i32).wrapping_add(p[2 * k + 1] as i32 * q[2 * k + 1] as i32)))
        }
        188 => extmul::<i16, i32, 8, 4>(x, y, false, |p, q| p as i32 * q as i32),
        189 => extmul::<i16, i32, 8, 4>(x, y, true, |p, q| p as i32 * q as i32),
        190 => extmul::<u16, u32, 8, 4>(x, y, false, |p, q| p as u32 * q as u32),
        191 => extmul::<u16, u32, 8, 4>(x, y, true, |p, q| p as u32 * q as u32),
        206 => z::<u64, 2>(x, y, |p, q| p.wrapping_add(q)),
        209 => z::<u64, 2>(x, y, |p, q| p.wrapping_sub(q)),
        213 => z::<u64, 2>(x, y, |p, q| p.wrapping_mul(q)),
        228 => z::<f32, 4>(x, y, |p, q| p + q),
        229 => z::<f32, 4>(x, y, |p, q| p - q),
        230 => z::<f32, 4>(x, y, |p, q| p * q),
        231 => z::<f32, 4>(x, y, |p, q| p / q),
        _ => 0,
    }
}

/// Operaciones de un v128 que dan un v128.
#[inline(always)]
pub(crate) fn un(op: u16, x: u128) -> u128 {
    match op {
        77 => !x,
        96 => m1::<i8, 16>(x, |p| p.wrapping_abs()),
        97 => m1::<i8, 16>(x, |p| p.wrapping_neg()),
        98 => m1::<u8, 16>(x, |p| p.count_ones() as u8),
        124 => pairs::<i8, i16, 16, 8>(x, |p, q| p as i16 + q as i16),
        125 => pairs::<u8, u16, 16, 8>(x, |p, q| p as u16 + q as u16),
        126 => pairs::<i16, i32, 8, 4>(x, |p, q| p as i32 + q as i32),
        127 => pairs::<u16, u32, 8, 4>(x, |p, q| p as u32 + q as u32),
        128 => m1::<i16, 8>(x, |p| p.wrapping_abs()),
        129 => m1::<i16, 8>(x, |p| p.wrapping_neg()),
        135 => widen::<i8, i16, 16, 8>(x, false, |p| p as i16),
        136 => widen::<i8, i16, 16, 8>(x, true, |p| p as i16),
        137 => widen::<u8, u16, 16, 8>(x, false, |p| p as u16),
        138 => widen::<u8, u16, 16, 8>(x, true, |p| p as u16),
        160 => m1::<i32, 4>(x, |p| p.wrapping_abs()),
        161 => m1::<i32, 4>(x, |p| p.wrapping_neg()),
        167 => widen::<i16, i32, 8, 4>(x, false, |p| p as i32),
        168 => widen::<i16, i32, 8, 4>(x, true, |p| p as i32),
        169 => widen::<u16, u32, 8, 4>(x, false, |p| p as u32),
        170 => widen::<u16, u32, 8, 4>(x, true, |p| p as u32),
        192 => m1::<i64, 2>(x, |p| p.wrapping_abs()),
        193 => m1::<i64, 2>(x, |p| p.wrapping_neg()),
        199 => widen::<i32, i64, 4, 2>(x, false, |p| p as i64),
        200 => widen::<i32, i64, 4, 2>(x, true, |p| p as i64),
        201 => widen::<u32, u64, 4, 2>(x, false, |p| p as u64),
        202 => widen::<u32, u64, 4, 2>(x, true, |p| p as u64),
        248 => join::<i32, 4>(split::<f32, 4>(x).map(|p| p as i32)),
        249 => join::<u32, 4>(split::<f32, 4>(x).map(|p| p as u32)),
        250 => join::<f32, 4>(split::<i32, 4>(x).map(|p| p as f32)),
        251 => join::<f32, 4>(split::<u32, 4>(x).map(|p| p as f32)),
        _ => 0,
    }
}

/// Desplazamientos por carril: un v128 y la cuenta escalar.
#[inline(always)]
pub(crate) fn shift(op: u16, x: u128, sh: u32) -> u128 {
    match op {
        107 => m1::<u8, 16>(x, |p| p.wrapping_shl(sh & 7)),
        108 => m1::<i8, 16>(x, |p| p.wrapping_shr(sh & 7)),
        109 => m1::<u8, 16>(x, |p| p.wrapping_shr(sh & 7)),
        139 => m1::<u16, 8>(x, |p| p.wrapping_shl(sh & 15)),
        140 => m1::<i16, 8>(x, |p| p.wrapping_shr(sh & 15)),
        141 => m1::<u16, 8>(x, |p| p.wrapping_shr(sh & 15)),
        171 => m1::<u32, 4>(x, |p| p.wrapping_shl(sh & 31)),
        172 => m1::<i32, 4>(x, |p| p.wrapping_shr(sh & 31)),
        173 => m1::<u32, 4>(x, |p| p.wrapping_shr(sh & 31)),
        203 => m1::<u64, 2>(x, |p| p.wrapping_shl(sh & 63)),
        204 => m1::<i64, 2>(x, |p| p.wrapping_shr(sh & 63)),
        205 => m1::<u64, 2>(x, |p| p.wrapping_shr(sh & 63)),
        _ => 0,
    }
}

/// `i8x16.shuffle`: bytes de `x` (0..16) o de `y` (16..32) segun `l`.
#[inline(always)]
pub(crate) fn shuffle(x: u128, y: u128, l: u128) -> u128 {
    let l = l.to_le_bytes();
    let mut t = [0u8; 32];
    t[..16].copy_from_slice(&x.to_le_bytes());
    t[16..].copy_from_slice(&y.to_le_bytes());
    u128::from_le_bytes(std::array::from_fn(|i| t[l[i] as usize & 31]))
}

// ---------- `shuffle` con forma conocida ----------
//
// El traductor reconoce los patrones de carriles frecuentes y los cambia por una operacion propia
// (`SHUF_UNPACK_LO`...: subopcodes internos por encima de los de 0xfd) con su parametro en `imm`; cada
// una hace lo mismo que `shuffle` con esos carriles (`shuffle_lanes` da los carriles de cada una).

/// Carriles bajos de `x` y de `y` intercalados; `imm`, el ancho del carril en bytes.
pub(crate) const SHUF_UNPACK_LO: u16 = 0x200;
/// Lo mismo con los carriles altos.
pub(crate) const SHUF_UNPACK_HI: u16 = 0x201;
/// Los carriles pares (o impares, `imm` & 0x100) de `x` y luego los de `y`; ancho en `imm` & 0xff.
pub(crate) const SHUF_UNZIP: u16 = 0x202;
/// Bytes `imm..imm+16` de `x` seguido de `y` (`alignr`).
pub(crate) const SHUF_ALIGN: u16 = 0x203;
/// Bytes de `x` girados: el byte `i` es el `(i + imm) % 16`.
pub(crate) const SHUF_ROTATE: u16 = 0x204;
/// Un carril de `x` repetido: ancho en `imm` & 0xff, carril en `imm >> 8`.
pub(crate) const SHUF_BROADCAST: u16 = 0x205;

/// Carriles de `shuffle` equivalentes a una operacion con forma conocida (para reconocerla y para
/// las pruebas).
pub(crate) fn shuffle_lanes(op: u16, imm: u32) -> Option<[u8; 16]> {
    let w = (imm & 0xff) as usize;
    let ok_w = matches!(w, 1 | 2 | 4 | 8);
    Some(match op {
        SHUF_UNPACK_LO | SHUF_UNPACK_HI if ok_w => {
            let base = if op == SHUF_UNPACK_HI { 8 } else { 0 };
            std::array::from_fn(|i| {
                let (lane, byte) = (i / w, i % w);
                let src = if lane % 2 == 0 { 0 } else { 16 };
                (src + base + (lane / 2) * w + byte) as u8
            })
        }
        SHUF_UNZIP if ok_w && w < 16 => {
            let odd = (imm >> 8) & 1 != 0;
            let per = 8 / w;
            std::array::from_fn(|i| {
                let (lane, byte) = (i / w, i % w);
                let src = if lane < per { 0 } else { 16 };
                let k = lane % per;
                (src + (2 * k + odd as usize) * w + byte) as u8
            })
        }
        SHUF_ALIGN if (1..16).contains(&imm) => std::array::from_fn(|i| (i + imm as usize) as u8),
        SHUF_ROTATE if (1..16).contains(&imm) => std::array::from_fn(|i| ((i + imm as usize) % 16) as u8),
        SHUF_BROADCAST if ok_w && ((imm >> 8) as usize) < 16 / w => {
            let l = (imm >> 8) as usize;
            std::array::from_fn(|i| (l * w + i % w) as u8)
        }
        _ => return None,
    })
}

/// La operacion con forma conocida que hace estos carriles, si la hay.
pub(crate) fn shuffle_kind(l: &[u8; 16]) -> Option<(u16, u32)> {
    let mut cands: Vec<(u16, u32)> = Vec::new();
    for w in [1u32, 2, 4, 8] {
        cands.push((SHUF_UNPACK_LO, w));
        cands.push((SHUF_UNPACK_HI, w));
        cands.push((SHUF_UNZIP, w));
        cands.push((SHUF_UNZIP, w | 0x100));
        for lane in 0..16 / w {
            cands.push((SHUF_BROADCAST, w | lane << 8));
        }
    }
    for k in 1..16 {
        cands.push((SHUF_ALIGN, k));
        cands.push((SHUF_ROTATE, k));
    }
    cands.into_iter().find(|&(op, imm)| shuffle_lanes(op, imm).as_ref() == Some(l))
}

/// Las operaciones `SHUF_*` (en el despacho principal).
#[inline(always)]
pub(crate) fn shuffle_op(op: u16, x: u128, y: u128, imm: u32) -> u128 {
    let w = imm & 0xff;
    match (op, w) {
        (SHUF_UNPACK_LO | SHUF_UNPACK_HI, 1) => unpack::<u8, 16>(x, y, op == SHUF_UNPACK_HI),
        (SHUF_UNPACK_LO | SHUF_UNPACK_HI, 2) => unpack::<u16, 8>(x, y, op == SHUF_UNPACK_HI),
        (SHUF_UNPACK_LO | SHUF_UNPACK_HI, 4) => unpack::<u32, 4>(x, y, op == SHUF_UNPACK_HI),
        (SHUF_UNPACK_LO, _) => (x & u64::MAX as u128) | (y << 64),
        (SHUF_UNPACK_HI, _) => (x >> 64) | (y >> 64 << 64),
        (SHUF_UNZIP, 1) => unzip::<u8, 16>(x, y, imm & 0x100 != 0),
        (SHUF_UNZIP, 2) => unzip::<u16, 8>(x, y, imm & 0x100 != 0),
        (SHUF_UNZIP, 4) => unzip::<u32, 4>(x, y, imm & 0x100 != 0),
        (SHUF_UNZIP, _) => {
            if imm & 0x100 != 0 {
                (x >> 64) | (y >> 64 << 64)
            } else {
                (x & u64::MAX as u128) | (y << 64)
            }
        }
        (SHUF_ALIGN, _) => {
            let k = (imm & 15) * 8;
            if k == 0 { x } else { (x >> k) | (y << (128 - k)) }
        }
        (SHUF_ROTATE, _) => x.rotate_right((imm & 15) * 8),
        (_, 1) => splat::<u8, 16>(split::<u8, 16>(x)[(imm >> 8) as usize & 15]),
        (_, 2) => splat::<u16, 8>(split::<u16, 8>(x)[(imm >> 8) as usize & 7]),
        (_, 4) => splat::<u32, 4>(split::<u32, 4>(x)[(imm >> 8) as usize & 3]),
        _ => splat::<u64, 2>(split::<u64, 2>(x)[(imm >> 8) as usize & 1]),
    }
}

#[inline(always)]
fn unpack<T: Lane, const N: usize>(x: u128, y: u128, high: bool) -> u128 {
    let (p, q) = (split::<T, N>(x), split::<T, N>(y));
    let base = if high { N / 2 } else { 0 };
    join::<T, N>(std::array::from_fn(|i| if i % 2 == 0 { p[base + i / 2] } else { q[base + i / 2] }))
}

#[inline(always)]
fn unzip<T: Lane, const N: usize>(x: u128, y: u128, odd: bool) -> u128 {
    let (p, q) = (split::<T, N>(x), split::<T, N>(y));
    let o = odd as usize;
    join::<T, N>(std::array::from_fn(|i| if i < N / 2 { p[2 * i + o] } else { q[2 * (i - N / 2) + o] }))
}

macro_rules! shuf_ops {
    () => {
        0x200..=0x205
    };
}

/// `splat` de un escalar.
#[inline(always)]
pub(crate) fn splat_of(op: u16, s: u64) -> u128 {
    match op {
        15 => splat::<u8, 16>(s as u8),
        16 => splat::<u16, 8>(s as u16),
        17 | 19 => splat::<u32, 4>(s as u32),
        _ => splat::<u64, 2>(s),
    }
}

/// `extract_lane` (resultado escalar).
#[inline(always)]
pub(crate) fn extract(op: u16, x: u128, lane: u32) -> u64 {
    match op {
        21 => (x >> ((lane & 15) * 8)) as u8 as i8 as i32 as u32 as u64,
        22 => (x >> ((lane & 15) * 8)) as u8 as u64,
        24 => (x >> ((lane & 7) * 16)) as u16 as i16 as i32 as u32 as u64,
        25 => (x >> ((lane & 7) * 16)) as u16 as u64,
        27 | 31 => (x >> ((lane & 3) * 32)) as u32 as u64,
        _ => (x >> ((lane & 1) * 64)) as u64,
    }
}

/// `replace_lane`.
#[inline(always)]
pub(crate) fn replace(op: u16, x: u128, v: u64, lane: u32) -> u128 {
    let (bits, n) = match op {
        23 => (8, 15),
        26 => (16, 7),
        28 | 32 => (32, 3),
        _ => (64, 1),
    };
    let s = (lane & n) * bits;
    let m = (u128::MAX >> (128 - bits)) << s;
    (x & !m) | (((v as u128) << s) & m)
}

macro_rules! splat_ops {
    () => {
        15..=20
    };
}
macro_rules! extract_ops {
    () => {
        21 | 22 | 24 | 25 | 27 | 29 | 31 | 33
    };
}
macro_rules! replace_ops {
    () => {
        23 | 26 | 28 | 30 | 32 | 34
    };
}

macro_rules! bin_ops {
    () => {
        14 | 35
            | 36
            | 37
            | 38
            | 39
            | 40
            | 41
            | 42
            | 43
            | 44
            | 45
            | 46
            | 47
            | 48
            | 49
            | 50
            | 51
            | 52
            | 53
            | 54
            | 55
            | 56
            | 57
            | 58
            | 59
            | 60
            | 61
            | 62
            | 63
            | 64
            | 78
            | 79
            | 80
            | 81
            | 101
            | 102
            | 110
            | 111
            | 112
            | 113
            | 114
            | 115
            | 118
            | 119
            | 120
            | 121
            | 123
            | 130
            | 133
            | 134
            | 142
            | 143
            | 144
            | 145
            | 146
            | 147
            | 149
            | 150
            | 151
            | 152
            | 153
            | 155
            | 156
            | 157
            | 158
            | 159
            | 174
            | 177
            | 181
            | 182
            | 183
            | 184
            | 185
            | 186
            | 188
            | 189
            | 190
            | 191
            | 206
            | 209
            | 213
            | 228
            | 229
            | 230
            | 231
    };
}
macro_rules! un_ops {
    () => {
        77 | 96
            | 97
            | 98
            | 124
            | 125
            | 126
            | 127
            | 128
            | 129
            | 135
            | 136
            | 137
            | 138
            | 160
            | 161
            | 167
            | 168
            | 169
            | 170
            | 192
            | 193
            | 199
            | 200
            | 201
            | 202
            | 248
            | 249
            | 250
            | 251
    };
}
macro_rules! shift_ops {
    () => {
        107 | 108 | 109 | 139 | 140 | 141 | 171 | 172 | 173 | 203 | 204 | 205
    };
}
pub(crate) use {bin_ops, extract_ops, replace_ops, shift_ops, shuf_ops, splat_ops, un_ops};

/// Operacion SIMD sin memoria con los operandos en sus ranuras (`Ins::V`): los v128 se leen enteros
/// antes de escribir `d`, que puede ser una de ellas.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fast(op: u16, r: &mut R, d: u16, a: u16, b: u16, c: u16, imm: u32, consts: &[u128]) -> Result<(), Trap> {
    let x = rv(r, a);
    let y = rv(r, b);
    let sa = r[at(a, 0)];
    let sb = r[at(b, 0)];
    let sh = sb as u32;
    let scalar = |r: &mut R, v: u64| r[at(d, 0)] = v;
    let out: u128 = match op {
        bin_ops!() => bin(op, x, y),
        un_ops!() => un(op, x),
        shift_ops!() => shift(op, x, sh),
        12 => consts.get(imm as usize).copied().unwrap_or(0),
        13 => shuffle(x, y, consts.get(imm as usize).copied().unwrap_or(0)),
        shuf_ops!() => shuffle_op(op, x, y, imm),
        splat_ops!() => splat_of(op, sa),
        extract_ops!() => {
            r[at(d, 0)] = extract(op, x, imm);
            return Ok(());
        }
        replace_ops!() => replace(op, x, sb, imm),
        65 => cmp::<f32, 4>(x, y, |p, q| p == q),
        66 => cmp::<f32, 4>(x, y, |p, q| p != q),
        67 => cmp::<f32, 4>(x, y, |p, q| p < q),
        68 => cmp::<f32, 4>(x, y, |p, q| p > q),
        69 => cmp::<f32, 4>(x, y, |p, q| p <= q),
        70 => cmp::<f32, 4>(x, y, |p, q| p >= q),
        82 => {
            let m = rv(r, c);
            (x & m) | (y & !m)
        }
        83 => {
            scalar(r, (x != 0) as u64);
            return Ok(());
        }
        99 | 131 | 163 | 195 | 100 | 132 | 164 | 196 => {
            let v = match op {
                99 => all_true::<u8, 16>(x),
                131 => all_true::<u16, 8>(x),
                163 => all_true::<u32, 4>(x),
                195 => all_true::<u64, 2>(x),
                100 => bitmask::<i8, 16>(x),
                132 => bitmask::<i16, 8>(x),
                164 => bitmask::<i32, 4>(x),
                _ => bitmask::<i64, 2>(x),
            };
            scalar(r, v);
            return Ok(());
        }
        214 => cmp::<i64, 2>(x, y, |p, q| p == q),
        215 => cmp::<i64, 2>(x, y, |p, q| p != q),
        216 => cmp::<i64, 2>(x, y, |p, q| p < q),
        217 => cmp::<i64, 2>(x, y, |p, q| p > q),
        218 => cmp::<i64, 2>(x, y, |p, q| p <= q),
        219 => cmp::<i64, 2>(x, y, |p, q| p >= q),
        232 => z::<f32, 4>(x, y, fmin32),
        233 => z::<f32, 4>(x, y, fmax32),
        240 => z::<f64, 2>(x, y, |p, q| p + q),
        241 => z::<f64, 2>(x, y, |p, q| p - q),
        242 => z::<f64, 2>(x, y, |p, q| p * q),
        243 => z::<f64, 2>(x, y, |p, q| p / q),
        _ => return slow(op, r, d, [a, b, c], imm, consts),
    };
    wv(r, d, out);
    Ok(())
}

/// Resultado escalar (una ranura) en vez de v128.
fn scalar_result(op: u16) -> bool {
    matches!(op, 21 | 22 | 24 | 25 | 27 | 29 | 31 | 33 | 83 | 99 | 100 | 131 | 132 | 163 | 164 | 195 | 196)
}

/// Las demas: operandos a ranuras seguidas y `exec`.
#[cold]
#[inline(never)]
fn slow(op: u16, r: &mut R, d: u16, src: [u16; 3], imm: u32, consts: &[u128]) -> Result<(), Trap> {
    let mut t = [0u64; 6];
    for (k, x) in src.into_iter().enumerate() {
        t[2 * k] = r[at(x, 0)];
        t[2 * k + 1] = r[at(x, 1)];
    }
    exec(op, &mut t, 0, imm, consts)?;
    r[at(d, 0)] = t[0];
    if !scalar_result(op) {
        r[at(d, 1)] = t[1];
    }
    Ok(())
}
