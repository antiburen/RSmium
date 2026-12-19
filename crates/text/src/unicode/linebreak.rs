//! Oportunidades de salto de linea (UAX 14, reglas por defecto).

use super::{gc, general_category, is_east_asian, is_extended_pictographic, lb, line_break};

/// Una oportunidad de salto antes del byte `pos`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Break {
    pub pos: usize,
    /// Salto obligatorio (fin de linea forzado).
    pub mandatory: bool,
}

#[derive(Clone, Copy)]
struct Unit {
    start: usize,
    cls: u8,
    cp: u32,
    gc: u8,
    ea: bool,
    pict_cn: bool,
    ends_zwj: bool,
}

fn resolve(c: u32) -> u8 {
    match line_break(c) {
        lb::AI | lb::SG | lb::XX => lb::AL,
        lb::SA => {
            if matches!(general_category(c), gc::MN | gc::MC) {
                lb::CM
            } else {
                lb::AL
            }
        }
        lb::CJ => lb::NS,
        x => x,
    }
}

/// Calcula todas las oportunidades de salto (la ultima es el final del texto, obligatoria).
pub fn line_breaks(text: &str) -> Vec<Break> {
    let mut units: Vec<Unit> = Vec::with_capacity(text.len());
    for (i, ch) in text.char_indices() {
        let c = ch as u32;
        let cls = resolve(c);
        if matches!(cls, lb::CM | lb::ZWJ)
            && let Some(last) = units.last_mut()
            && !matches!(last.cls, lb::BK | lb::CR | lb::LF | lb::NL | lb::SP | lb::ZW)
        {
            last.ends_zwj = cls == lb::ZWJ;
            continue;
        }
        let (cls, gcv, ea, pict) = if matches!(cls, lb::CM | lb::ZWJ) {
            (lb::AL, gc::LU, false, false)
        } else {
            let g = general_category(c);
            (cls, g, is_east_asian(c), is_extended_pictographic(c) && g == gc::CN)
        };
        units.push(Unit { start: i, cls, cp: c, gc: gcv, ea, pict_cn: pict, ends_zwj: matches!(resolve(c), lb::ZWJ) });
    }
    let n = units.len();
    let mut out = Vec::new();
    let c = |k: usize| units[k].cls;
    // Ultimo indice antes de k que no es SP (o None).
    let skip_sp_back = |k: usize| -> Option<usize> {
        let mut j = k;
        loop {
            if units[j].cls != lb::SP {
                return Some(j);
            }
            if j == 0 {
                return None;
            }
            j -= 1;
        }
    };
    let mut ri_run = 0u32;
    for u in 1..n {
        let a = c(u - 1);
        let b = c(u);
        if a == lb::RI {
            ri_run += 1;
        } else {
            ri_run = 0;
        }
        // None = sin salto; Some(true) obligatorio; Some(false) oportunidad.
        let r: Option<bool> = 'r: {
            if a == lb::BK {
                break 'r Some(true);
            }
            if a == lb::CR && b == lb::LF {
                break 'r None;
            }
            if matches!(a, lb::CR | lb::LF | lb::NL) {
                break 'r Some(true);
            }
            if matches!(b, lb::BK | lb::CR | lb::LF | lb::NL | lb::SP | lb::ZW) {
                break 'r None;
            }
            if let Some(j) = skip_sp_back(u - 1)
                && c(j) == lb::ZW
            {
                break 'r Some(false);
            }
            if units[u - 1].ends_zwj {
                break 'r None;
            }
            if a == lb::WJ || b == lb::WJ || a == lb::GL {
                break 'r None;
            }
            if b == lb::GL && !matches!(a, lb::SP | lb::BA | lb::HY | lb::HH) {
                break 'r None;
            }
            if matches!(b, lb::CL | lb::CP | lb::EX | lb::SY) {
                break 'r None;
            }
            let back = skip_sp_back(u - 1);
            if back.is_some_and(|j| c(j) == lb::OP) {
                break 'r None;
            }
            // LB15a
            if let Some(j) = back
                && c(j) == lb::QU
                && units[j].gc == gc::PI
                && (j == 0 || matches!(c(j - 1), lb::BK | lb::CR | lb::LF | lb::NL | lb::OP | lb::QU | lb::GL | lb::SP | lb::ZW))
            {
                break 'r None;
            }
            // LB15b
            if b == lb::QU
                && units[u].gc == gc::PF
                && (u + 1 >= n
                    || matches!(
                        c(u + 1),
                        lb::SP | lb::GL | lb::WJ | lb::CL | lb::QU | lb::CP | lb::EX | lb::IS | lb::SY | lb::BK | lb::CR | lb::LF | lb::NL | lb::ZW
                    ))
            {
                break 'r None;
            }
            if a == lb::SP && b == lb::IS && u + 1 < n && c(u + 1) == lb::NU {
                break 'r Some(false);
            }
            if b == lb::IS {
                break 'r None;
            }
            if b == lb::NS && back.is_some_and(|j| matches!(c(j), lb::CL | lb::CP)) {
                break 'r None;
            }
            if b == lb::B2 && back.is_some_and(|j| c(j) == lb::B2) {
                break 'r None;
            }
            if a == lb::SP {
                break 'r Some(false);
            }
            if b == lb::QU && units[u].gc != gc::PI {
                break 'r None;
            }
            if a == lb::QU && units[u - 1].gc != gc::PF {
                break 'r None;
            }
            // LB19a
            if b == lb::QU && !units[u - 1].ea {
                break 'r None;
            }
            if b == lb::QU && (u + 1 >= n || !units[u + 1].ea) {
                break 'r None;
            }
            if a == lb::QU && !units[u].ea {
                break 'r None;
            }
            if a == lb::QU && (u < 2 || !units[u - 2].ea) {
                break 'r None;
            }
            if a == lb::CB || b == lb::CB {
                break 'r Some(false);
            }
            if matches!(a, lb::HY | lb::HH)
                && matches!(b, lb::AL | lb::HL)
                && (u < 2 || matches!(c(u - 2), lb::BK | lb::CR | lb::LF | lb::NL | lb::SP | lb::ZW | lb::CB | lb::GL))
            {
                break 'r None;
            }
            if matches!(b, lb::BA | lb::HH | lb::HY | lb::NS) || a == lb::BB {
                break 'r None;
            }
            if matches!(a, lb::HY | lb::HH) && u >= 2 && c(u - 2) == lb::HL && b != lb::HL {
                break 'r None;
            }
            if a == lb::SY && b == lb::HL {
                break 'r None;
            }
            if b == lb::IN {
                break 'r None;
            }
            let alhl = |x: u8| x == lb::AL || x == lb::HL;
            if alhl(a) && b == lb::NU || a == lb::NU && alhl(b) {
                break 'r None;
            }
            if a == lb::PR && matches!(b, lb::ID | lb::EB | lb::EM) || matches!(a, lb::ID | lb::EB | lb::EM) && b == lb::PO {
                break 'r None;
            }
            if matches!(a, lb::PR | lb::PO) && alhl(b) || alhl(a) && matches!(b, lb::PR | lb::PO) {
                break 'r None;
            }
            // LB25
            if matches!(b, lb::PO | lb::PR) {
                let mut j = u - 1;
                if matches!(c(j), lb::CL | lb::CP) && j > 0 {
                    j -= 1;
                }
                while matches!(c(j), lb::SY | lb::IS) && j > 0 {
                    j -= 1;
                }
                if c(j) == lb::NU {
                    break 'r None;
                }
            }
            if matches!(a, lb::PO | lb::PR) {
                if b == lb::NU {
                    break 'r None;
                }
                if b == lb::OP && u + 1 < n && (c(u + 1) == lb::NU || c(u + 1) == lb::IS && u + 2 < n && c(u + 2) == lb::NU) {
                    break 'r None;
                }
            }
            if matches!(a, lb::HY | lb::IS) && b == lb::NU {
                break 'r None;
            }
            if b == lb::NU {
                let mut j = u - 1;
                while matches!(c(j), lb::SY | lb::IS) && j > 0 {
                    j -= 1;
                }
                if c(j) == lb::NU {
                    break 'r None;
                }
            }
            // LB26, LB27
            if a == lb::JL && matches!(b, lb::JL | lb::JV | lb::H2 | lb::H3)
                || matches!(a, lb::JV | lb::H2) && matches!(b, lb::JV | lb::JT)
                || matches!(a, lb::JT | lb::H3) && b == lb::JT
            {
                break 'r None;
            }
            let hang = |x: u8| matches!(x, lb::JL | lb::JV | lb::JT | lb::H2 | lb::H3);
            if hang(a) && b == lb::PO || a == lb::PR && hang(b) {
                break 'r None;
            }
            if alhl(a) && alhl(b) {
                break 'r None;
            }
            // LB28a
            let akd = |k: usize| c(k) == lb::AK || units[k].cp == 0x25CC;
            let akds = |k: usize| akd(k) || c(k) == lb::AS;
            if a == lb::AP && akds(u) {
                break 'r None;
            }
            if akds(u - 1) && matches!(b, lb::VF | lb::VI) {
                break 'r None;
            }
            if a == lb::VI && u >= 2 && akds(u - 2) && akd(u) {
                break 'r None;
            }
            if akds(u - 1) && akds(u) && u + 1 < n && c(u + 1) == lb::VF {
                break 'r None;
            }
            if a == lb::IS && alhl(b) {
                break 'r None;
            }
            if matches!(a, lb::AL | lb::HL | lb::NU) && b == lb::OP && !units[u].ea || a == lb::CP && !units[u - 1].ea && matches!(b, lb::AL | lb::HL | lb::NU)
            {
                break 'r None;
            }
            if a == lb::RI && b == lb::RI && ri_run % 2 == 1 {
                break 'r None;
            }
            if b == lb::EM && (a == lb::EB || units[u - 1].pict_cn) {
                break 'r None;
            }
            Some(false)
        };
        if let Some(m) = r {
            out.push(Break { pos: units[u].start, mandatory: m });
        }
    }
    if !text.is_empty() {
        out.push(Break { pos: text.len(), mandatory: true });
    }
    out
}
