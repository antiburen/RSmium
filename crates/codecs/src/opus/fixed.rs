//! Aritmetica de punto fijo de SILK con el redondeo exacto que exige la especificacion. Todo es
//! envolvente: un flujo hostil puede desbordar y el resultado solo tiene que ser determinista.
#![allow(dead_code)]

#[inline(always)]
pub fn smulwb(a: i32, b: i32) -> i32 {
    ((i64::from(a) * i64::from(b as i16)) >> 16) as i32
}

#[inline(always)]
pub fn smlawb(a: i32, b: i32, c: i32) -> i32 {
    a.wrapping_add(smulwb(b, c))
}

#[inline(always)]
pub fn smulwt(a: i32, b: i32) -> i32 {
    ((i64::from(a) * i64::from(b >> 16)) >> 16) as i32
}

#[inline(always)]
pub fn smulbb(a: i32, b: i32) -> i32 {
    i32::from(a as i16) * i32::from(b as i16)
}

#[inline(always)]
pub fn smlabb(a: i32, b: i32, c: i32) -> i32 {
    a.wrapping_add(smulbb(b, c))
}

#[inline(always)]
pub fn rshift_round(a: i32, shift: u32) -> i32 {
    if shift == 1 { (a >> 1).wrapping_add(a & 1) } else { ((a >> (shift - 1)).wrapping_add(1)) >> 1 }
}

#[inline(always)]
pub fn rshift_round64(a: i64, shift: u32) -> i64 {
    if shift == 1 { (a >> 1) + (a & 1) } else { ((a >> (shift - 1)) + 1) >> 1 }
}

#[inline(always)]
pub fn smulww(a: i32, b: i32) -> i32 {
    smulwb(a, b).wrapping_add(a.wrapping_mul(rshift_round(b, 16)))
}

#[inline(always)]
pub fn smlaww(a: i32, b: i32, c: i32) -> i32 {
    smlawb(a, b, c).wrapping_add(b.wrapping_mul(rshift_round(c, 16)))
}

#[inline(always)]
pub fn smmul(a: i32, b: i32) -> i32 {
    ((i64::from(a) * i64::from(b)) >> 32) as i32
}

#[inline(always)]
pub fn sat16(a: i32) -> i32 {
    a.clamp(i32::from(i16::MIN), i32::from(i16::MAX))
}

#[inline(always)]
pub fn add_sat32(a: i32, b: i32) -> i32 {
    a.saturating_add(b)
}

#[inline(always)]
pub fn sub_sat32(a: i32, b: i32) -> i32 {
    a.saturating_sub(b)
}

#[inline(always)]
pub fn lshift_sat32(a: i32, shift: u32) -> i32 {
    a.clamp(i32::MIN >> shift, i32::MAX >> shift).wrapping_shl(shift)
}

/// Division entera de C (trunca hacia cero); un divisor 0 da 0 en vez de fallar.
#[inline(always)]
pub fn div32(a: i32, b: i32) -> i32 {
    if b == 0 { 0 } else { a.wrapping_div(b) }
}

#[inline(always)]
pub fn clz32(a: i32) -> i32 {
    (a as u32).leading_zeros() as i32
}

#[inline(always)]
pub fn ror32(a: i32, rot: i32) -> i32 {
    let x = a as u32;
    if rot >= 0 { x.rotate_right(rot as u32 & 31) as i32 } else { x.rotate_left((-rot) as u32 & 31) as i32 }
}

/// Ceros a la izquierda y los 7 bits que siguen al primer uno.
#[inline(always)]
pub fn clz_frac(a: i32) -> (i32, i32) {
    let lz = clz32(a);
    (lz, ror32(a, 24 - lz) & 0x7F)
}

pub fn sqrt_approx(x: i32) -> i32 {
    if x <= 0 {
        return 0;
    }
    let (lz, frac) = clz_frac(x);
    let mut y: i32 = if lz & 1 != 0 { 32768 } else { 46214 };
    y >>= lz >> 1;
    smlawb(y, y, smulbb(213, frac))
}

/// Aproximacion de `(a << qres) / b`.
pub fn div32_varq(a: i32, b: i32, qres: i32) -> i32 {
    if b == 0 {
        return 0;
    }
    let a_headrm = clz32(a.wrapping_abs()) - 1;
    let a_nrm = a.wrapping_shl(a_headrm as u32);
    let b_headrm = clz32(b.wrapping_abs()) - 1;
    let b_nrm = b.wrapping_shl(b_headrm as u32);
    let b_inv = div32(i32::MAX >> 2, b_nrm >> 16);
    let mut result = smulwb(a_nrm, b_inv);
    let a_nrm = a_nrm.wrapping_sub(smmul(b_nrm, result).wrapping_shl(3));
    result = smlawb(result, a_nrm, b_inv);
    let lshift = 29 + a_headrm - b_headrm - qres;
    if lshift < 0 {
        lshift_sat32(result, (-lshift) as u32)
    } else if lshift < 32 {
        result >> lshift
    } else {
        0
    }
}

/// Aproximacion de `(1 << qres) / b`.
pub fn inverse32_varq(b: i32, qres: i32) -> i32 {
    if b == 0 {
        return i32::MAX;
    }
    let b_headrm = clz32(b.wrapping_abs()) - 1;
    let b_nrm = b.wrapping_shl(b_headrm as u32);
    let b_inv = div32(i32::MAX >> 2, b_nrm >> 16);
    let mut result = b_inv.wrapping_shl(16);
    let err = ((1i32 << 29).wrapping_sub(smulwb(b_nrm, b_inv))).wrapping_shl(3);
    result = smlaww(result, err, b_inv);
    let lshift = 61 - b_headrm - qres;
    if lshift <= 0 {
        lshift_sat32(result, (-lshift) as u32)
    } else if lshift < 32 {
        result >> lshift
    } else {
        0
    }
}

pub fn log2lin(in_log_q7: i32) -> i32 {
    if in_log_q7 < 0 {
        return 0;
    }
    if in_log_q7 >= 31 << 7 {
        return i32::MAX;
    }
    let out = 1i32 << (in_log_q7 >> 7);
    let frac = in_log_q7 & 0x7F;
    let t = smlawb(frac, smulbb(frac, 128 - frac), -174);
    if in_log_q7 < 2048 {
        out.wrapping_add(out.wrapping_mul(t) >> 7)
    } else {
        out.wrapping_add((out >> 7).wrapping_mul(t))
    }
}

pub fn lin2log(in_lin: i32) -> i32 {
    let (lz, frac) = clz_frac(in_lin);
    ((31 - lz) << 7).wrapping_add(smlawb(frac, frac.wrapping_mul(128 - frac), 179))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(smulwb(1 << 20, 3), 48);
        assert_eq!(smulwb(-(1 << 20), 3), -48);
        assert_eq!(rshift_round(5, 1), 3);
        assert_eq!(rshift_round(-5, 2), -1);
        assert_eq!(log2lin(7 << 7), 128);
        assert_eq!(lin2log(128), 7 << 7);
        assert!(inverse32_varq(1 << 16, 47) > 0);
        assert_eq!(sqrt_approx(0), 0);
        assert!((sqrt_approx(1 << 20) - 1024).abs() < 16);
        let q = div32_varq(1 << 20, 3 << 10, 16);
        assert!((q - ((1i64 << 36) / (3 << 10)) as i32).abs() < 64);
    }
}
