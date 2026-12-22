//! SIMD con ranuras directas (`Ins::V`, `V128Load`, `V128Store`) contra la traduccion de antes
//! (operandos copiados a ranuras seguidas, todo por `simd::exec` y `MemOp`): funciones al azar con
//! semilla fija dan el mismo resultado, la misma trampa y la misma memoria.

use crate::compile::OLD_SIMD;
use crate::store::{Host, Store, Trap, TrapKind, Val};
use crate::{Extern, compile};

struct H;

impl Host for H {
    fn call(&mut self, _: &mut Store, _: u32, _: &[Val]) -> Result<Vec<Val>, Trap> {
        Ok(vec![])
    }
    fn check_interrupt(&mut self) -> Result<(), Trap> {
        Err(Trap::new(TrapKind::Interrupted))
    }
}

const BIN: &[&str] = &[
    "v128.and",
    "v128.andnot",
    "v128.or",
    "v128.xor",
    "i8x16.swizzle",
    "i8x16.add",
    "i8x16.sub",
    "i8x16.add_sat_s",
    "i8x16.add_sat_u",
    "i8x16.sub_sat_s",
    "i8x16.sub_sat_u",
    "i8x16.min_s",
    "i8x16.min_u",
    "i8x16.max_s",
    "i8x16.max_u",
    "i8x16.avgr_u",
    "i8x16.eq",
    "i8x16.ne",
    "i8x16.lt_s",
    "i8x16.lt_u",
    "i8x16.gt_s",
    "i8x16.gt_u",
    "i8x16.le_s",
    "i8x16.le_u",
    "i8x16.ge_s",
    "i8x16.ge_u",
    "i8x16.narrow_i16x8_s",
    "i8x16.narrow_i16x8_u",
    "i16x8.add",
    "i16x8.sub",
    "i16x8.mul",
    "i16x8.add_sat_s",
    "i16x8.add_sat_u",
    "i16x8.sub_sat_s",
    "i16x8.sub_sat_u",
    "i16x8.min_s",
    "i16x8.min_u",
    "i16x8.max_s",
    "i16x8.max_u",
    "i16x8.avgr_u",
    "i16x8.q15mulr_sat_s",
    "i16x8.eq",
    "i16x8.ne",
    "i16x8.lt_s",
    "i16x8.lt_u",
    "i16x8.gt_s",
    "i16x8.gt_u",
    "i16x8.le_s",
    "i16x8.le_u",
    "i16x8.ge_s",
    "i16x8.ge_u",
    "i16x8.narrow_i32x4_s",
    "i16x8.narrow_i32x4_u",
    "i16x8.extmul_low_i8x16_s",
    "i16x8.extmul_high_i8x16_s",
    "i16x8.extmul_low_i8x16_u",
    "i16x8.extmul_high_i8x16_u",
    "i32x4.add",
    "i32x4.sub",
    "i32x4.mul",
    "i32x4.min_s",
    "i32x4.min_u",
    "i32x4.max_s",
    "i32x4.max_u",
    "i32x4.dot_i16x8_s",
    "i32x4.eq",
    "i32x4.ne",
    "i32x4.lt_s",
    "i32x4.lt_u",
    "i32x4.gt_s",
    "i32x4.gt_u",
    "i32x4.le_s",
    "i32x4.le_u",
    "i32x4.ge_s",
    "i32x4.ge_u",
    "i32x4.extmul_low_i16x8_s",
    "i32x4.extmul_high_i16x8_s",
    "i32x4.extmul_low_i16x8_u",
    "i32x4.extmul_high_i16x8_u",
    "i64x2.add",
    "i64x2.sub",
    "i64x2.mul",
    "i64x2.eq",
    "i64x2.ne",
    "i64x2.lt_s",
    "i64x2.gt_s",
    "i64x2.le_s",
    "i64x2.ge_s",
    "i64x2.extmul_low_i32x4_s",
    "i64x2.extmul_high_i32x4_u",
    "i64x2.extmul_low_i32x4_u",
    "i64x2.extmul_high_i32x4_s",
    "i8x16.relaxed_swizzle",
    "f32x4.relaxed_min",
    "f32x4.relaxed_max",
    "f64x2.relaxed_min",
    "f64x2.relaxed_max",
    "i16x8.relaxed_q15mulr_s",
    "i16x8.relaxed_dot_i8x16_i7x16_s",
    "f32x4.add",
    "f32x4.sub",
    "f32x4.mul",
    "f32x4.div",
    "f32x4.min",
    "f32x4.max",
    "f32x4.pmin",
    "f32x4.pmax",
    "f32x4.eq",
    "f32x4.ne",
    "f32x4.lt",
    "f32x4.gt",
    "f32x4.le",
    "f32x4.ge",
    "f64x2.add",
    "f64x2.sub",
    "f64x2.mul",
    "f64x2.div",
    "f64x2.min",
    "f64x2.max",
    "f64x2.pmin",
    "f64x2.pmax",
    "f64x2.eq",
    "f64x2.ne",
    "f64x2.lt",
    "f64x2.gt",
    "f64x2.le",
    "f64x2.ge",
];

const UN: &[&str] = &[
    "v128.not",
    "i8x16.abs",
    "i8x16.neg",
    "i8x16.popcnt",
    "i16x8.abs",
    "i16x8.neg",
    "i16x8.extend_low_i8x16_s",
    "i16x8.extend_high_i8x16_s",
    "i16x8.extend_low_i8x16_u",
    "i16x8.extend_high_i8x16_u",
    "i16x8.extadd_pairwise_i8x16_s",
    "i16x8.extadd_pairwise_i8x16_u",
    "i32x4.abs",
    "i32x4.neg",
    "i32x4.extend_low_i16x8_s",
    "i32x4.extend_high_i16x8_s",
    "i32x4.extend_low_i16x8_u",
    "i32x4.extend_high_i16x8_u",
    "i32x4.extadd_pairwise_i16x8_s",
    "i32x4.extadd_pairwise_i16x8_u",
    "i32x4.trunc_sat_f32x4_s",
    "i32x4.trunc_sat_f32x4_u",
    "i32x4.trunc_sat_f64x2_s_zero",
    "i32x4.trunc_sat_f64x2_u_zero",
    "i64x2.abs",
    "i64x2.neg",
    "i64x2.extend_low_i32x4_s",
    "i64x2.extend_high_i32x4_s",
    "i64x2.extend_low_i32x4_u",
    "i64x2.extend_high_i32x4_u",
    "f32x4.abs",
    "f32x4.neg",
    "f32x4.sqrt",
    "f32x4.ceil",
    "f32x4.floor",
    "f32x4.trunc",
    "f32x4.nearest",
    "f32x4.convert_i32x4_s",
    "f32x4.convert_i32x4_u",
    "f32x4.demote_f64x2_zero",
    "f64x2.abs",
    "f64x2.neg",
    "f64x2.sqrt",
    "f64x2.ceil",
    "f64x2.floor",
    "f64x2.trunc",
    "f64x2.nearest",
    "f64x2.promote_low_f32x4",
    "f64x2.convert_low_i32x4_s",
    "f64x2.convert_low_i32x4_u",
    "i32x4.relaxed_trunc_f32x4_s",
    "i32x4.relaxed_trunc_f32x4_u",
    "i32x4.relaxed_trunc_f64x2_s_zero",
    "i32x4.relaxed_trunc_f64x2_u_zero",
];

/// Relaxed SIMD de tres operandos.
const TERN: &[&str] = &[
    "f32x4.relaxed_madd",
    "f32x4.relaxed_nmadd",
    "f64x2.relaxed_madd",
    "f64x2.relaxed_nmadd",
    "i8x16.relaxed_laneselect",
    "i16x8.relaxed_laneselect",
    "i32x4.relaxed_laneselect",
    "i64x2.relaxed_laneselect",
    "i32x4.relaxed_dot_i8x16_i7x16_add_s",
];

/// Constantes de borde de f64 (bits): infinitos, ceros, 1, maximo, subnormales y NaN.
const F64_EDGES: &[u64] = &[
    0x7ff0_0000_0000_0000,
    0xfff0_0000_0000_0000,
    0x8000_0000_0000_0000,
    0,
    0x3ff0_0000_0000_0000,
    0xbff8_0000_0000_0000,
    0x7fef_ffff_ffff_ffff,
    0xffef_ffff_ffff_ffff,
    1,
    0x000f_ffff_ffff_ffff,
    0x0010_0000_0000_0000,
    0x7ff8_0000_0000_0000,
    0x41e0_0000_0000_0000,
    0xc1e0_0000_0020_0000,
];

const SHIFT: &[&str] = &[
    "i8x16.shl",
    "i8x16.shr_s",
    "i8x16.shr_u",
    "i16x8.shl",
    "i16x8.shr_s",
    "i16x8.shr_u",
    "i32x4.shl",
    "i32x4.shr_s",
    "i32x4.shr_u",
    "i64x2.shl",
    "i64x2.shr_s",
    "i64x2.shr_u",
];

/// (prefijo, carriles, extraccion que deja un i32).
const LANES: &[(&str, u64, &str)] = &[
    ("i8x16", 16, "i8x16.extract_lane_s"),
    ("i8x16", 16, "i8x16.extract_lane_u"),
    ("i16x8", 8, "i16x8.extract_lane_s"),
    ("i16x8", 8, "i16x8.extract_lane_u"),
    ("i32x4", 4, "i32x4.extract_lane"),
    ("i64x2", 2, "i64x2.extract_lane"),
    ("f32x4", 4, "f32x4.extract_lane"),
    ("f64x2", 2, "f64x2.extract_lane"),
];

/// Con dos NaN de entrada, la carga util del NaN de una operacion flotante depende del orden en que
/// el compilador ponga los operandos (la especificacion la deja libre): esos carriles se llevan al NaN
/// canonico antes de comparar.
fn canon(op: &str, e: String) -> String {
    let arith = [
        "add",
        "sub",
        "mul",
        "div",
        "min",
        "max",
        "sqrt",
        "ceil",
        "floor",
        "trunc",
        "nearest",
        "demote_f64x2_zero",
        "promote_low_f32x4",
        "relaxed_min",
        "relaxed_max",
        "relaxed_madd",
        "relaxed_nmadd",
    ];
    let Some((ty, name)) = op.split_once('.') else { return e };
    if !matches!(ty, "f32x4" | "f64x2") || !arith.contains(&name) {
        return e;
    }
    let (eq, nan) = match ty {
        "f32x4" if name != "promote_low_f32x4" => ("f32x4.eq", "i32x4 0x7fc00000 0x7fc00000 0x7fc00000 0x7fc00000"),
        "f64x2" if name != "demote_f64x2_zero" => ("f64x2.eq", "i64x2 0x7ff8000000000000 0x7ff8000000000000"),
        "f32x4" => ("f64x2.eq", "i64x2 0x7ff8000000000000 0x7ff8000000000000"),
        _ => ("f32x4.eq", "i32x4 0x7fc00000 0x7fc00000 0x7fc00000 0x7fc00000"),
    };
    format!("(v128.bitselect (local.tee $t {e}) (v128.const {nan}) ({eq} (local.get $t) (local.get $t)))")
}

use crate::simd::{SHUF_ALIGN, SHUF_BROADCAST, SHUF_ROTATE, SHUF_UNPACK_HI, SHUF_UNPACK_LO, SHUF_UNZIP};

/// Formas de `shuffle` que reconoce el traductor (operacion y parametro).
const KINDS: &[(u16, u32)] = &[
    (SHUF_UNPACK_LO, 1),
    (SHUF_UNPACK_LO, 2),
    (SHUF_UNPACK_LO, 4),
    (SHUF_UNPACK_LO, 8),
    (SHUF_UNPACK_HI, 1),
    (SHUF_UNPACK_HI, 2),
    (SHUF_UNPACK_HI, 4),
    (SHUF_UNPACK_HI, 8),
    (SHUF_UNZIP, 1),
    (SHUF_UNZIP, 2),
    (SHUF_UNZIP, 4),
    (SHUF_UNZIP, 8),
    (SHUF_UNZIP, 0x101),
    (SHUF_UNZIP, 0x102),
    (SHUF_UNZIP, 0x104),
    (SHUF_UNZIP, 0x108),
    (SHUF_ALIGN, 1),
    (SHUF_ALIGN, 4),
    (SHUF_ALIGN, 8),
    (SHUF_ALIGN, 15),
    (SHUF_ROTATE, 2),
    (SHUF_ROTATE, 8),
    (SHUF_ROTATE, 13),
    (SHUF_BROADCAST, 1 | 5 << 8),
    (SHUF_BROADCAST, 2 | 7 << 8),
    (SHUF_BROADCAST, 4 | 2 << 8),
    (SHUF_BROADCAST, 8 | 1 << 8),
];

struct Gen {
    seed: u64,
    /// La memoria `$m0` es de 64 bits (direcciones i64).
    m64: bool,
}

impl Gen {
    fn next(&mut self) -> u64 {
        self.seed ^= self.seed >> 12;
        self.seed ^= self.seed << 25;
        self.seed ^= self.seed >> 27;
        self.seed.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn pick(&mut self, n: u64) -> u64 {
        (self.next() >> 16) % n
    }

    fn of<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.pick(xs.len() as u64) as usize]
    }

    /// Bytes con valores de borde a menudo (0, -1, minimos y maximos de cada ancho, NaN).
    fn bytes(&mut self) -> String {
        let mut v = [0u8; 16];
        for c in v.chunks_mut(4) {
            let w: u32 = match self.pick(15) {
                0 => 0,
                1 => u32::MAX,
                2 => 0x8000_0000,
                3 => 0x7fff_ffff,
                4 => 0x7fc0_0000,
                5 => 0x0080_ff7f,
                // Bordes de f32: infinitos, 1.0, maximo, subnormales minimo y maximo, -1.5.
                6 => 0x7f80_0000,
                7 => 0xff80_0000,
                8 => 0x3f80_0000,
                9 => 0x7f7f_ffff,
                10 => 1,
                11 => 0x007f_ffff,
                12 => 0xbfc0_0000,
                _ => self.next() as u32,
            };
            c.copy_from_slice(&w.to_le_bytes());
        }
        v.iter().map(|b| format!("0x{b:02x}")).collect::<Vec<_>>().join(" ")
    }

    /// Memoria, desplazamiento y direccion de un acceso: casi siempre `$m0` (la que va por el camino
    /// rapido si es de 32 bits), a veces `$m1`; a veces fuera de la memoria (la trampa tambien tiene
    /// que coincidir) o, en la de 64 bits, con un desplazamiento de mas de 32 bits.
    fn mem(&mut self, depth: u32) -> (String, String) {
        let m1 = self.pick(5) == 0;
        let off = if !m1 && self.m64 && self.pick(8) == 0 { 1u64 << 32 } else { self.pick(3) * 8 };
        let a = match self.pick(8) {
            0 if depth < 3 => format!("(i32.and {} (i32.const 0x1f0))", self.int(depth + 1)),
            1 => format!("(i32.const {})", 65536 - 16 + self.pick(16) as i64 - 8),
            _ => format!("(i32.const {})", self.pick(4) * 16 + self.pick(3)),
        };
        let a = match (self.m64 && !m1, self.pick(8)) {
            // Una direccion de 64 bits de verdad: tiene que dar trampa, no leer la direccion truncada.
            (true, 0) => format!("(i64.const 0x1_0000_{:04x})", self.pick(64) * 16),
            (true, _) => format!("(i64.extend_i32_u {a})"),
            _ => a,
        };
        (format!("{} offset={off}", if m1 { "$m1" } else { "$m0" }), a)
    }

    /// Direccion fija en `$m0`.
    fn at(&self, a: u32) -> String {
        if self.m64 { format!("(i64.const {a})") } else { format!("(i32.const {a})") }
    }

    /// Una expresion i32 (a veces sacada de un v128).
    fn int(&mut self, depth: u32) -> String {
        if depth > 3 {
            return format!("(local.get $i{})", self.pick(3));
        }
        match self.pick(7) {
            0 | 1 => format!("(local.get $i{})", self.pick(3)),
            2 => {
                let k = [0, 1, -1, 7, 8, 15, 16, 31, 32, 63, 64, 127, 128, 255, -128, 0x7fff, -32768, i32::MAX, i32::MIN][self.pick(19) as usize];
                format!("(i32.const {k})")
            }
            3 => {
                let (_, n, op) = LANES[self.pick(LANES.len() as u64) as usize];
                let l = self.pick(n);
                let e = format!("({op} {l} {})", self.vec(depth + 1));
                match op {
                    "i64x2.extract_lane" => format!("(i32.wrap_i64 {e})"),
                    "f32x4.extract_lane" => format!("(i32.reinterpret_f32 {e})"),
                    "f64x2.extract_lane" => format!("(i32.wrap_i64 (i64.reinterpret_f64 {e}))"),
                    _ => e,
                }
            }
            4 => {
                let op = self.of(&[
                    "v128.any_true",
                    "i8x16.all_true",
                    "i16x8.all_true",
                    "i32x4.all_true",
                    "i64x2.all_true",
                    "i8x16.bitmask",
                    "i16x8.bitmask",
                    "i32x4.bitmask",
                    "i64x2.bitmask",
                ]);
                format!("({op} {})", self.vec(depth + 1))
            }
            5 => format!("(i32.add {} {})", self.int(depth + 1), self.int(depth + 1)),
            _ => format!("(local.tee $i{} {})", self.pick(3), self.int(depth + 1)),
        }
    }

    /// Una expresion v128.
    fn vec(&mut self, depth: u32) -> String {
        if depth > 4 {
            return format!("(local.get $v{})", self.pick(4));
        }
        match self.pick(22) {
            0..=2 => format!("(local.get $v{})", self.pick(4)),
            16 => {
                let e = F64_EDGES;
                let (p, q) = (e[self.pick(e.len() as u64) as usize], e[self.pick(e.len() as u64) as usize]);
                format!("(v128.const i64x2 0x{p:x} 0x{q:x})")
            }
            17 => {
                let op = self.of(TERN);
                canon(op, format!("({op} {} {} {})", self.vec(depth + 1), self.vec(depth + 1), self.vec(depth + 1)))
            }
            // v128 como resultado de bloques, argumento de llamada y en `select`.
            18 => match self.pick(3) {
                0 => format!("(block (result v128) (drop (br_if 0 {} {})) {})", self.vec(depth + 1), self.int(depth + 1), self.vec(depth + 1)),
                1 => format!("(if (result v128) {} (then {}) (else {}))", self.int(depth + 1), self.vec(depth + 1), self.vec(depth + 1)),
                _ => format!("(loop (result v128) {})", self.vec(depth + 1)),
            },
            19 => format!("(call $g {} {})", self.vec(depth + 1), self.vec(depth + 1)),
            20 => {
                let (a, b, c) = (self.vec(depth + 1), self.vec(depth + 1), self.int(depth + 1));
                if self.pick(2) == 0 { format!("(select (result v128) {a} {b} {c})") } else { format!("(select {a} {b} {c})") }
            }
            3 => format!("(v128.const i8x16 {})", self.bytes()),
            4 => {
                let op = self.of(&["v128.load", "v128.load", "v128.load8x8_s", "v128.load16x4_u", "v128.load32_splat", "v128.load64_zero"]);
                let (m, a) = self.mem(depth + 1);
                format!("({op} {m} {a})")
            }
            5..=7 => {
                let op = self.of(BIN);
                canon(op, format!("({op} {} {})", self.vec(depth + 1), self.vec(depth + 1)))
            }
            8 => {
                let op = self.of(UN);
                canon(op, format!("({op} {})", self.vec(depth + 1)))
            }
            9 => {
                let op = self.of(SHIFT);
                format!("({op} {} {})", self.vec(depth + 1), self.int(depth + 1))
            }
            10 => {
                let i = self.int(depth + 1);
                match self.pick(6) {
                    0 => format!("(i8x16.splat {i})"),
                    1 => format!("(i16x8.splat {i})"),
                    2 => format!("(i32x4.splat {i})"),
                    3 => format!("(i64x2.splat (i64.extend_i32_s {i}))"),
                    4 => format!("(f32x4.splat (f32.reinterpret_i32 {i}))"),
                    _ => format!("(f64x2.splat (f64.reinterpret_i64 (i64.extend_i32_u {i})))"),
                }
            }
            11 => {
                let (p, n, _) = LANES[self.pick(LANES.len() as u64) as usize];
                let l = self.pick(n);
                let v = self.vec(depth + 1);
                let i = self.int(depth + 1);
                let s = match p {
                    "i64x2" => format!("(i64.extend_i32_s {i})"),
                    "f32x4" => format!("(f32.reinterpret_i32 {i})"),
                    "f64x2" => format!("(f64.reinterpret_i64 (i64.extend_i32_s {i}))"),
                    _ => i,
                };
                format!("({p}.replace_lane {l} {v} {s})")
            }
            12 => {
                // La mitad de las veces, un patron con forma conocida (o casi: un carril cambiado).
                let mut l: Vec<u64> = (0..16).map(|_| self.pick(32)).collect();
                if self.pick(2) == 0 {
                    let (op, imm) = KINDS[self.pick(KINDS.len() as u64) as usize];
                    if let Some(k) = crate::simd::shuffle_lanes(op, imm) {
                        l = k.iter().map(|&x| x as u64).collect();
                        if self.pick(4) == 0 {
                            let i = self.pick(16) as usize;
                            l[i] = self.pick(32);
                        }
                    }
                }
                let l: Vec<String> = l.iter().map(|x| x.to_string()).collect();
                format!("(i8x16.shuffle {} {} {})", l.join(" "), self.vec(depth + 1), self.vec(depth + 1))
            }
            13 => format!("(v128.bitselect {} {} {})", self.vec(depth + 1), self.vec(depth + 1), self.vec(depth + 1)),
            14 => format!("(local.tee $v{} {})", self.pick(4), self.vec(depth + 1)),
            _ => {
                let (m, a) = self.mem(depth + 1);
                format!("(v128.load8_lane {m} {} {a} {})", self.pick(16), self.vec(depth + 1))
            }
        }
    }

    fn stmt(&mut self) -> String {
        match self.pick(7) {
            0..=2 => format!("(local.set $v{} {})", self.pick(4), self.vec(0)),
            3 => {
                let (m, a) = self.mem(0);
                format!("(v128.store {m} {a} {})", self.vec(0))
            }
            4 => format!("(local.set $i{} {})", self.pick(3), self.int(0)),
            5 => format!("(block (br_if 0 {}) {})", self.int(1), self.stmt()),
            _ => {
                let (m, a) = self.mem(0);
                format!("(v128.store32_lane {m} {} {a} {})", self.pick(4), self.vec(0))
            }
        }
    }

    fn module(&mut self) -> String {
        self.m64 = self.pick(4) == 0;
        let body: Vec<String> = (0..2 + self.pick(8)).map(|_| self.stmt()).collect();
        let st: Vec<String> = (0..4).map(|k| format!("(v128.store $m0 {} (local.get $v{k}))", self.at(512 + 16 * k))).collect();
        format!(
            r#"(module (memory $m0 (export "m0") {} 1) (memory $m1 (export "m1") 1)
              (data (memory $m0) ({}.const 0) "\01\80\ff\7f\00\00\c0\7f\fe\ff\ff\ff\00\00\00\80\10\20\30\40\50\60\70\80\90\a0\b0\c0\d0\e0\f0\00")
              (data (memory $m1) (i32.const 0) "\ff\fe\fd\fc\03\02\01\00\00\00\80\3f\00\00\80\bf")
              (func $g (param v128 v128) (result v128)
                (i32x4.add (local.get 0) (i8x16.swizzle (local.get 1) (local.get 0))))
              (func (export "f") (param $i0 i32) (param $i1 i32) (param $i2 i32) (result i32)
                (local $v0 v128) (local $v1 v128) (local $v2 v128) (local $v3 v128) (local $t v128)
                (local.set $v1 (v128.load $m0 {}))
                (local.set $v2 (v128.load $m0 {}))
                {}
                {}
                (i32.xor (local.get $i0) (i32.xor (local.get $i1) (local.get $i2)))))"#,
            if self.m64 { "i64" } else { "i32" },
            if self.m64 { "i64" } else { "i32" },
            self.at(0),
            self.at(16),
            body.join("\n"),
            st.join("\n")
        )
    }
}

fn wasm(text: &str) -> Vec<u8> {
    let v = crate::sexp::parse(text.as_bytes()).expect("texto");
    let l = v[0].list().expect("modulo");
    crate::wat::Module::build(&l[1..]).expect("wat")
}

type Run = Vec<(Result<Vec<Val>, Trap>, Vec<u8>)>;

fn run(bytes: &[u8], old: bool) -> Run {
    OLD_SIMD.with(|c| c.set(old));
    let cm = compile(bytes);
    OLD_SIMD.with(|c| c.set(false));
    let cm = cm.expect("compila");
    let mut s = Store::new();
    let i = s.instantiate(&cm, &[], &mut H).expect("instancia");
    let Some(Extern::Func(f)) = s.export(i, "f") else { panic!("f") };
    let mem = |s: &Store, n: &str| match s.export(i, n) {
        Some(Extern::Memory(m)) => s.memory(m).map(|d| d[..1024].to_vec()).unwrap_or_default(),
        _ => panic!("{n}"),
    };
    let mut out = Vec::new();
    for args in [[0, 1, 2], [-1, 0x7fff, 16], [5, -32768, 0x1f0]] {
        let r = s.call(f, &args.map(Val::I32), &mut H);
        let mut m = mem(&s, "m0");
        m.extend(mem(&s, "m1"));
        out.push((r, m));
    }
    out
}

/// Unos 600 modulos con semilla fija: la traduccion nueva y la de antes coinciden en resultado,
/// trampa y memoria.
#[test]
fn simd_direct_slots_agree_with_old_translation() {
    let mut g = Gen { seed: 0x513d_f00d, m64: false };
    let mut ok = 0;
    for n in 0..600 {
        let text = g.module();
        let bytes = wasm(&text);
        let (a, b) = (run(&bytes, false), run(&bytes, true));
        assert_eq!(a, b, "modulo {n}:\n{text}");
        ok += a.iter().filter(|(r, _)| r.is_ok()).count();
    }
    assert!(ok > 600, "solo {ok} llamadas sin trampa");
}

/// Cada forma reconocida de `shuffle` da lo mismo que `shuffle` con sus carriles, y el traductor
/// la reconoce a partir de esos carriles.
#[test]
fn shuffle_kinds_match_their_lanes() {
    let mut g = Gen { seed: 0x5_4bff, m64: false };
    let mut n = 0;
    for op in crate::simd::SHUF_UNPACK_LO..=crate::simd::SHUF_BROADCAST {
        for imm in 0..0x1000u32 {
            let Some(l) = crate::simd::shuffle_lanes(op, imm) else { continue };
            let (kop, kimm) = crate::simd::shuffle_kind(&l).expect("reconocida");
            assert_eq!(crate::simd::shuffle_lanes(kop, kimm), Some(l));
            for _ in 0..8 {
                let (x, y) = ((g.next() as u128) << 64 | g.next() as u128, (g.next() as u128) << 64 | g.next() as u128);
                let want = crate::simd::shuffle(x, y, u128::from_le_bytes(l));
                assert_eq!(crate::simd::shuffle_op(op, x, y, imm), want, "{op:#x} {imm:#x}");
            }
            n += 1;
        }
    }
    assert!(n >= 60, "{n}");
}

/// Resultados conocidos de operaciones cuyos fallos darian lo mismo con las dos traducciones (las
/// dos usan las mismas funciones de carriles): redondeo de `q15mulr`, `any_true` con un solo bit en
/// la mitad baja, `swizzle` con el indice 15.
#[test]
fn simd_known_results() {
    let text = r#"(module (memory 1)
      (func (export "q15") (result i32)
        (local $v v128)
        (local.set $v (i16x8.q15mulr_sat_s (i16x8.splat (i32.const 1)) (i16x8.splat (i32.const 16384))))
        (i32.and (i32.and (i32.eq (i16x8.extract_lane_s 0 (local.get $v)) (i32.const 1))
                          (i32.eq (i16x8.extract_lane_s 3 (local.get $v)) (i32.const 1)))
                 (i32.and (i32.eq (i8x16.bitmask (i16x8.eq (local.get $v) (i16x8.splat (i32.const 1)))) (i32.const 0xffff))
                          (i32.eq (i16x8.extract_lane_s 7 (local.get $v)) (i32.const 1)))))
      (func (export "rq15") (result i32)
        (i8x16.bitmask (i16x8.eq (i16x8.relaxed_q15mulr_s (i16x8.splat (i32.const 1)) (i16x8.splat (i32.const 16384))) (i16x8.splat (i32.const 1)))))
      (func (export "any") (result i32) (v128.any_true (v128.const i64x2 1 0)))
      (func (export "anyhi") (result i32) (v128.any_true (v128.const i64x2 0 0x8000000000000000)))
      (func (export "none") (result i32) (v128.any_true (v128.const i64x2 0 0)))
      (func (export "swz") (result i32)
        (i8x16.extract_lane_u 0 (i8x16.swizzle
          (v128.const i8x16 0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 0x9f)
          (v128.const i8x16 15 16 0 0 0 0 0 0 0 0 0 0 0 0 0 0))))
      (func (export "swz16") (result i32)
        (i8x16.extract_lane_u 1 (i8x16.swizzle
          (v128.const i8x16 0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 0x9f)
          (v128.const i8x16 15 16 0 0 0 0 0 0 0 0 0 0 0 0 0 0))))
      (func (export "rswz") (result i32)
        (i8x16.extract_lane_u 0 (i8x16.relaxed_swizzle
          (v128.const i8x16 0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 0x9f)
          (v128.const i8x16 15 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0)))))"#;
    let bytes = wasm(text);
    for old in [false, true] {
        OLD_SIMD.with(|c| c.set(old));
        let cm = compile(&bytes);
        OLD_SIMD.with(|c| c.set(false));
        let cm = cm.expect("compila");
        let mut s = Store::new();
        let i = s.instantiate(&cm, &[], &mut H).expect("instancia");
        for (name, want) in [("q15", 1), ("rq15", 0xffff), ("any", 1), ("anyhi", 1), ("none", 0), ("swz", 0x9f), ("swz16", 0), ("rswz", 0x9f)] {
            let Some(Extern::Func(f)) = s.export(i, name) else { panic!("{name}") };
            assert_eq!(s.call(f, &[], &mut H).expect(name), vec![Val::I32(want)], "{name} (traduccion de antes: {old})");
        }
    }
}
