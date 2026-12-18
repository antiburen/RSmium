//! Nombres de las instrucciones numericas y vectoriales sin inmediatos especiales.

const INT_BIN: [&str; 15] = ["add", "sub", "mul", "div_s", "div_u", "rem_s", "rem_u", "and", "or", "xor", "shl", "shr_s", "shr_u", "rotl", "rotr"];
const INT_CMP: [&str; 10] = ["eq", "ne", "lt_s", "lt_u", "gt_s", "gt_u", "le_s", "le_u", "ge_s", "ge_u"];
const F_CMP: [&str; 6] = ["eq", "ne", "lt", "gt", "le", "ge"];
const F_UN: [&str; 7] = ["abs", "neg", "ceil", "floor", "trunc", "nearest", "sqrt"];
const F_BIN: [&str; 7] = ["add", "sub", "mul", "div", "min", "max", "copysign"];

const CONV: [(u8, &str); 30] = [
    (0xa7, "i32.wrap_i64"),
    (0xa8, "i32.trunc_f32_s"),
    (0xa9, "i32.trunc_f32_u"),
    (0xaa, "i32.trunc_f64_s"),
    (0xab, "i32.trunc_f64_u"),
    (0xac, "i64.extend_i32_s"),
    (0xad, "i64.extend_i32_u"),
    (0xae, "i64.trunc_f32_s"),
    (0xaf, "i64.trunc_f32_u"),
    (0xb0, "i64.trunc_f64_s"),
    (0xb1, "i64.trunc_f64_u"),
    (0xb2, "f32.convert_i32_s"),
    (0xb3, "f32.convert_i32_u"),
    (0xb4, "f32.convert_i64_s"),
    (0xb5, "f32.convert_i64_u"),
    (0xb6, "f32.demote_f64"),
    (0xb7, "f64.convert_i32_s"),
    (0xb8, "f64.convert_i32_u"),
    (0xb9, "f64.convert_i64_s"),
    (0xba, "f64.convert_i64_u"),
    (0xbb, "f64.promote_f32"),
    (0xbc, "i32.reinterpret_f32"),
    (0xbd, "i64.reinterpret_f64"),
    (0xbe, "f32.reinterpret_i32"),
    (0xbf, "f64.reinterpret_i64"),
    (0xc0, "i32.extend8_s"),
    (0xc1, "i32.extend16_s"),
    (0xc2, "i64.extend8_s"),
    (0xc3, "i64.extend16_s"),
    (0xc4, "i64.extend32_s"),
];

const SAT: [&str; 8] = [
    "i32.trunc_sat_f32_s",
    "i32.trunc_sat_f32_u",
    "i32.trunc_sat_f64_s",
    "i32.trunc_sat_f64_u",
    "i64.trunc_sat_f32_s",
    "i64.trunc_sat_f32_u",
    "i64.trunc_sat_f64_s",
    "i64.trunc_sat_f64_u",
];

/// SIMD sin inmediatos: (subopcode, nombre).
const SIMD: &[(u32, &str)] = &[
    (14, "i8x16.swizzle"),
    (15, "i8x16.splat"),
    (16, "i16x8.splat"),
    (17, "i32x4.splat"),
    (18, "i64x2.splat"),
    (19, "f32x4.splat"),
    (20, "f64x2.splat"),
    (77, "v128.not"),
    (78, "v128.and"),
    (79, "v128.andnot"),
    (80, "v128.or"),
    (81, "v128.xor"),
    (82, "v128.bitselect"),
    (83, "v128.any_true"),
    (94, "f32x4.demote_f64x2_zero"),
    (95, "f64x2.promote_low_f32x4"),
    (96, "i8x16.abs"),
    (97, "i8x16.neg"),
    (98, "i8x16.popcnt"),
    (99, "i8x16.all_true"),
    (100, "i8x16.bitmask"),
    (101, "i8x16.narrow_i16x8_s"),
    (102, "i8x16.narrow_i16x8_u"),
    (103, "f32x4.ceil"),
    (104, "f32x4.floor"),
    (105, "f32x4.trunc"),
    (106, "f32x4.nearest"),
    (107, "i8x16.shl"),
    (108, "i8x16.shr_s"),
    (109, "i8x16.shr_u"),
    (110, "i8x16.add"),
    (111, "i8x16.add_sat_s"),
    (112, "i8x16.add_sat_u"),
    (113, "i8x16.sub"),
    (114, "i8x16.sub_sat_s"),
    (115, "i8x16.sub_sat_u"),
    (116, "f64x2.ceil"),
    (117, "f64x2.floor"),
    (118, "i8x16.min_s"),
    (119, "i8x16.min_u"),
    (120, "i8x16.max_s"),
    (121, "i8x16.max_u"),
    (122, "f64x2.trunc"),
    (123, "i8x16.avgr_u"),
    (124, "i16x8.extadd_pairwise_i8x16_s"),
    (125, "i16x8.extadd_pairwise_i8x16_u"),
    (126, "i32x4.extadd_pairwise_i16x8_s"),
    (127, "i32x4.extadd_pairwise_i16x8_u"),
    (128, "i16x8.abs"),
    (129, "i16x8.neg"),
    (130, "i16x8.q15mulr_sat_s"),
    (131, "i16x8.all_true"),
    (132, "i16x8.bitmask"),
    (133, "i16x8.narrow_i32x4_s"),
    (134, "i16x8.narrow_i32x4_u"),
    (135, "i16x8.extend_low_i8x16_s"),
    (136, "i16x8.extend_high_i8x16_s"),
    (137, "i16x8.extend_low_i8x16_u"),
    (138, "i16x8.extend_high_i8x16_u"),
    (139, "i16x8.shl"),
    (140, "i16x8.shr_s"),
    (141, "i16x8.shr_u"),
    (142, "i16x8.add"),
    (143, "i16x8.add_sat_s"),
    (144, "i16x8.add_sat_u"),
    (145, "i16x8.sub"),
    (146, "i16x8.sub_sat_s"),
    (147, "i16x8.sub_sat_u"),
    (148, "f64x2.nearest"),
    (149, "i16x8.mul"),
    (150, "i16x8.min_s"),
    (151, "i16x8.min_u"),
    (152, "i16x8.max_s"),
    (153, "i16x8.max_u"),
    (155, "i16x8.avgr_u"),
    (156, "i16x8.extmul_low_i8x16_s"),
    (157, "i16x8.extmul_high_i8x16_s"),
    (158, "i16x8.extmul_low_i8x16_u"),
    (159, "i16x8.extmul_high_i8x16_u"),
    (160, "i32x4.abs"),
    (161, "i32x4.neg"),
    (163, "i32x4.all_true"),
    (164, "i32x4.bitmask"),
    (167, "i32x4.extend_low_i16x8_s"),
    (168, "i32x4.extend_high_i16x8_s"),
    (169, "i32x4.extend_low_i16x8_u"),
    (170, "i32x4.extend_high_i16x8_u"),
    (171, "i32x4.shl"),
    (172, "i32x4.shr_s"),
    (173, "i32x4.shr_u"),
    (174, "i32x4.add"),
    (177, "i32x4.sub"),
    (181, "i32x4.mul"),
    (182, "i32x4.min_s"),
    (183, "i32x4.min_u"),
    (184, "i32x4.max_s"),
    (185, "i32x4.max_u"),
    (186, "i32x4.dot_i16x8_s"),
    (188, "i32x4.extmul_low_i16x8_s"),
    (189, "i32x4.extmul_high_i16x8_s"),
    (190, "i32x4.extmul_low_i16x8_u"),
    (191, "i32x4.extmul_high_i16x8_u"),
    (192, "i64x2.abs"),
    (193, "i64x2.neg"),
    (195, "i64x2.all_true"),
    (196, "i64x2.bitmask"),
    (199, "i64x2.extend_low_i32x4_s"),
    (200, "i64x2.extend_high_i32x4_s"),
    (201, "i64x2.extend_low_i32x4_u"),
    (202, "i64x2.extend_high_i32x4_u"),
    (203, "i64x2.shl"),
    (204, "i64x2.shr_s"),
    (205, "i64x2.shr_u"),
    (206, "i64x2.add"),
    (209, "i64x2.sub"),
    (213, "i64x2.mul"),
    (214, "i64x2.eq"),
    (215, "i64x2.ne"),
    (216, "i64x2.lt_s"),
    (217, "i64x2.gt_s"),
    (218, "i64x2.le_s"),
    (219, "i64x2.ge_s"),
    (220, "i64x2.extmul_low_i32x4_s"),
    (221, "i64x2.extmul_high_i32x4_s"),
    (222, "i64x2.extmul_low_i32x4_u"),
    (223, "i64x2.extmul_high_i32x4_u"),
    (224, "f32x4.abs"),
    (225, "f32x4.neg"),
    (227, "f32x4.sqrt"),
    (228, "f32x4.add"),
    (229, "f32x4.sub"),
    (230, "f32x4.mul"),
    (231, "f32x4.div"),
    (232, "f32x4.min"),
    (233, "f32x4.max"),
    (234, "f32x4.pmin"),
    (235, "f32x4.pmax"),
    (236, "f64x2.abs"),
    (237, "f64x2.neg"),
    (239, "f64x2.sqrt"),
    (240, "f64x2.add"),
    (241, "f64x2.sub"),
    (242, "f64x2.mul"),
    (243, "f64x2.div"),
    (244, "f64x2.min"),
    (245, "f64x2.max"),
    (246, "f64x2.pmin"),
    (247, "f64x2.pmax"),
    (248, "i32x4.trunc_sat_f32x4_s"),
    (249, "i32x4.trunc_sat_f32x4_u"),
    (250, "f32x4.convert_i32x4_s"),
    (251, "f32x4.convert_i32x4_u"),
    (252, "i32x4.trunc_sat_f64x2_s_zero"),
    (253, "i32x4.trunc_sat_f64x2_u_zero"),
    (254, "f64x2.convert_low_i32x4_s"),
    (255, "f64x2.convert_low_i32x4_u"),
    (0x100, "i8x16.relaxed_swizzle"),
    (0x101, "i32x4.relaxed_trunc_f32x4_s"),
    (0x102, "i32x4.relaxed_trunc_f32x4_u"),
    (0x103, "i32x4.relaxed_trunc_f64x2_s_zero"),
    (0x104, "i32x4.relaxed_trunc_f64x2_u_zero"),
    (0x105, "f32x4.relaxed_madd"),
    (0x106, "f32x4.relaxed_nmadd"),
    (0x107, "f64x2.relaxed_madd"),
    (0x108, "f64x2.relaxed_nmadd"),
    (0x109, "i8x16.relaxed_laneselect"),
    (0x10a, "i16x8.relaxed_laneselect"),
    (0x10b, "i32x4.relaxed_laneselect"),
    (0x10c, "i64x2.relaxed_laneselect"),
    (0x10d, "f32x4.relaxed_min"),
    (0x10e, "f32x4.relaxed_max"),
    (0x10f, "f64x2.relaxed_min"),
    (0x110, "f64x2.relaxed_max"),
    (0x111, "i16x8.relaxed_q15mulr_s"),
    (0x112, "i16x8.relaxed_dot_i8x16_i7x16_s"),
    (0x113, "i32x4.relaxed_dot_i8x16_i7x16_add_s"),
];

/// Codificacion de una instruccion sin inmediatos, si `name` lo es.
pub fn simple(name: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    if let Some((ty, op)) = name.split_once('.') {
        let single = |b: u8| Some(vec![b]);
        match ty {
            "i32" | "i64" => {
                let base: u8 = if ty == "i32" { 0x45 } else { 0x50 };
                if op == "eqz" {
                    return single(base);
                }
                if let Some(i) = INT_CMP.iter().position(|x| *x == op) {
                    return single(base + 1 + i as u8);
                }
                let un = if ty == "i32" { 0x67u8 } else { 0x79 };
                if let Some(i) = ["clz", "ctz", "popcnt"].iter().position(|x| *x == op) {
                    return single(un + i as u8);
                }
                if let Some(i) = INT_BIN.iter().position(|x| *x == op) {
                    return single(un + 3 + i as u8);
                }
            }
            "f32" | "f64" => {
                let cmp: u8 = if ty == "f32" { 0x5b } else { 0x61 };
                if let Some(i) = F_CMP.iter().position(|x| *x == op) {
                    return single(cmp + i as u8);
                }
                let un: u8 = if ty == "f32" { 0x8b } else { 0x99 };
                if let Some(i) = F_UN.iter().position(|x| *x == op) {
                    return single(un + i as u8);
                }
                if let Some(i) = F_BIN.iter().position(|x| *x == op) {
                    return single(un + 7 + i as u8);
                }
            }
            _ => {}
        }
    }
    if let Some((b, _)) = CONV.iter().find(|(_, n)| *n == name) {
        return Some(vec![*b]);
    }
    if let Some(i) = SAT.iter().position(|x| *x == name) {
        return Some(vec![0xfc, i as u8]);
    }
    if let Some(i) = INT_SIMD.iter().position(|x| *x == name) {
        out.push(0xfd);
        crate::wat::leb_u(&mut out, 35 + i as u64);
        return Some(out);
    }
    if let Some((c, _)) = SIMD.iter().find(|(_, n)| *n == name) {
        out.push(0xfd);
        crate::wat::leb_u(&mut out, *c as u64);
        return Some(out);
    }
    None
}

/// Comparaciones vectoriales 35..=76, en orden.
const INT_SIMD: [&str; 42] = [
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
    "f32x4.eq",
    "f32x4.ne",
    "f32x4.lt",
    "f32x4.gt",
    "f32x4.le",
    "f32x4.ge",
    "f64x2.eq",
    "f64x2.ne",
    "f64x2.lt",
    "f64x2.gt",
    "f64x2.le",
    "f64x2.ge",
];
