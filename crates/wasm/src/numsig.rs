//! Firmas de las instrucciones numericas y vectoriales sin inmediatos (`Op::Num`).
//!
//! Codigos: el byte del opcode para los de un byte (0x45..=0xc4), `SAT + n` para `0xfc n` (n < 8) y
//! `SIMD + n` para `0xfd n` sin inmediatos.

use crate::types::ValType::{self, F32, F64, I32, I64, V128};

pub const SAT: u16 = 0x1000;
pub const SIMD: u16 = 0x2000;

/// Firma de una instruccion simple: parametros y un unico resultado.
#[derive(Clone, Copy, Debug)]
pub struct Sig {
    pub params: &'static [ValType],
    pub result: ValType,
}

const fn s(params: &'static [ValType], result: ValType) -> Option<Sig> {
    Some(Sig { params, result })
}

const V_V: Option<Sig> = s(&[V128], V128);
const VV_V: Option<Sig> = s(&[V128, V128], V128);
const VVV_V: Option<Sig> = s(&[V128, V128, V128], V128);
const V_I: Option<Sig> = s(&[V128], I32);
const VI_V: Option<Sig> = s(&[V128, I32], V128);

/// Firma de `code`, o `None` si no es una instruccion simple conocida.
pub fn num_sig(code: u16) -> Option<Sig> {
    match code {
        0x45 => s(&[I32], I32),
        0x46..=0x4f => s(&[I32, I32], I32),
        0x50 => s(&[I64], I32),
        0x51..=0x5a => s(&[I64, I64], I32),
        0x5b..=0x60 => s(&[F32, F32], I32),
        0x61..=0x66 => s(&[F64, F64], I32),
        0x67..=0x69 => s(&[I32], I32),
        0x6a..=0x78 => s(&[I32, I32], I32),
        0x79..=0x7b => s(&[I64], I64),
        0x7c..=0x8a => s(&[I64, I64], I64),
        0x8b..=0x91 => s(&[F32], F32),
        0x92..=0x98 => s(&[F32, F32], F32),
        0x99..=0x9f => s(&[F64], F64),
        0xa0..=0xa6 => s(&[F64, F64], F64),
        0xa7 => s(&[I64], I32),
        0xa8 | 0xa9 => s(&[F32], I32),
        0xaa | 0xab => s(&[F64], I32),
        0xac | 0xad => s(&[I32], I64),
        0xae | 0xaf => s(&[F32], I64),
        0xb0 | 0xb1 => s(&[F64], I64),
        0xb2 | 0xb3 => s(&[I32], F32),
        0xb4 | 0xb5 => s(&[I64], F32),
        0xb6 => s(&[F64], F32),
        0xb7 | 0xb8 => s(&[I32], F64),
        0xb9 | 0xba => s(&[I64], F64),
        0xbb => s(&[F32], F64),
        0xbc => s(&[F32], I32),
        0xbd => s(&[F64], I64),
        0xbe => s(&[I32], F32),
        0xbf => s(&[I64], F64),
        0xc0 | 0xc1 => s(&[I32], I32),
        0xc2..=0xc4 => s(&[I64], I64),
        c if (SAT..SAT + 8).contains(&c) => match c - SAT {
            0 | 1 => s(&[F32], I32),
            2 | 3 => s(&[F64], I32),
            4 | 5 => s(&[F32], I64),
            _ => s(&[F64], I64),
        },
        c if (SIMD..SIMD + 0x114).contains(&c) => simd_sig(c - SIMD),
        _ => None,
    }
}

fn simd_sig(n: u16) -> Option<Sig> {
    match n {
        14 => VV_V,
        15..=17 => s(&[I32], V128),
        18 => s(&[I64], V128),
        19 => s(&[F32], V128),
        20 => s(&[F64], V128),
        35..=76 => VV_V,
        77 => V_V,
        78..=81 => VV_V,
        82 => VVV_V,
        83 => V_I,
        94 | 95 => V_V,
        96..=98 => V_V,
        99 | 100 => V_I,
        101 | 102 => VV_V,
        103..=106 => V_V,
        107..=109 => VI_V,
        110..=115 => VV_V,
        116 | 117 => V_V,
        118..=121 => VV_V,
        122 => V_V,
        123 => VV_V,
        124..=127 => V_V,
        128 | 129 => V_V,
        130 => VV_V,
        131 | 132 => V_I,
        133 | 134 => VV_V,
        135..=138 => V_V,
        139..=141 => VI_V,
        142..=147 => VV_V,
        148 => V_V,
        149..=153 => VV_V,
        155..=159 => VV_V,
        160 | 161 => V_V,
        163 | 164 => V_I,
        167..=170 => V_V,
        171..=173 => VI_V,
        174 | 177 | 181..=186 | 188..=191 => VV_V,
        192 | 193 => V_V,
        195 | 196 => V_I,
        199..=202 => V_V,
        203..=205 => VI_V,
        206 | 209 | 213..=223 => VV_V,
        224 | 225 | 227 => V_V,
        228..=235 => VV_V,
        236 | 237 | 239 => V_V,
        240..=247 => VV_V,
        248..=255 => V_V,
        // Relaxed SIMD.
        0x100 => VV_V,
        0x101..=0x104 => V_V,
        0x105..=0x10c => VVV_V,
        0x10d..=0x112 => VV_V,
        0x113 => VVV_V,
        _ => None,
    }
}
