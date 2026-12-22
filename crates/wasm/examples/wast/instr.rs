//! Instrucciones del formato de texto, planas y plegadas, a binario.

use crate::nums;
use crate::sexp::Sexp;
use crate::wat::{FuncSig, Module, R, leb_s, leb_u};
use std::collections::HashMap;

#[derive(Default)]
pub struct FuncCtx {
    pub locals: HashMap<String, u32>,
    pub labels: Vec<Option<String>>,
}

impl FuncCtx {
    fn label(&self, s: &Sexp) -> R<u32> {
        let a = s.atom().ok_or("etiqueta esperada")?;
        if a.starts_with('$') {
            let n = self.labels.len();
            for (d, l) in self.labels.iter().rev().enumerate() {
                if l.as_deref() == Some(a) {
                    return Ok(d as u32);
                }
            }
            let _ = n;
            return Err(format!("etiqueta desconocida {a}"));
        }
        nums::parse_u32(a).ok_or_else(|| format!("etiqueta no valida {a}"))
    }

    fn local(&self, s: &Sexp) -> R<u32> {
        let a = s.atom().ok_or("local esperada")?;
        if a.starts_with('$') {
            return self.locals.get(a).copied().ok_or_else(|| format!("local desconocida {a}"));
        }
        nums::parse_u32(a).ok_or_else(|| format!("local no valida {a}"))
    }
}

/// Expresion constante o de inicializacion: instrucciones y `end`.
pub fn encode_expr(m: &mut Module, items: &[Sexp], out: &mut Vec<u8>) -> R<()> {
    let mut ctx = FuncCtx::default();
    encode_body(m, &mut ctx, items, out)?;
    out.push(0x0b);
    Ok(())
}

/// Secuencia de instrucciones (sin el `end` final).
pub fn encode_body(m: &mut Module, ctx: &mut FuncCtx, items: &[Sexp], out: &mut Vec<u8>) -> R<()> {
    let mut i = 0;
    while i < items.len() {
        match &items[i] {
            Sexp::List(..) => {
                folded(m, ctx, &items[i], out)?;
                i += 1;
            }
            Sexp::Atom(..) => i = plain(m, ctx, items, i, out)?,
            Sexp::Str(_, l) => return Err(format!("cadena inesperada en la linea {l}")),
        }
    }
    Ok(())
}

fn is_index(s: Option<&Sexp>) -> bool {
    s.and_then(|s| s.atom()).is_some_and(|a| a.starts_with('$') || a.as_bytes()[0].is_ascii_digit())
}

/// Etiqueta opcional de un bloque.
fn block_label(items: &[Sexp], i: &mut usize) -> Option<String> {
    if items.get(*i).is_some_and(|s| s.is_id()) {
        *i += 1;
        return items[*i - 1].atom().map(|s| s.to_string());
    }
    None
}

/// Tipo de bloque: `(type $t)? (param)* (result)*`.
fn block_type(m: &mut Module, items: &[Sexp], i: &mut usize, out: &mut Vec<u8>) -> R<()> {
    let has_type = items.get(*i).is_some_and(|s| s.is_list("type"));
    let start = *i;
    let (sig, _) = if has_type {
        *i += 1;
        m.params_results(items, i)?
    } else {
        m.params_results(items, i)?
    };
    if has_type {
        let l = items[start].list().unwrap_or(&[]);
        let t = m.types.resolve(l.get(1).ok_or("type vacio")?)?;
        leb_s(out, t as i64);
        return Ok(());
    }
    if sig.params.is_empty() && sig.results.is_empty() {
        out.push(0x40);
    } else if sig.params.is_empty() && sig.results.len() == 1 {
        out.extend_from_slice(&sig.results[0]);
    } else {
        let t = m.find_or_add_type(&FuncSig { params: sig.params, results: sig.results });
        leb_s(out, t as i64);
    }
    Ok(())
}

fn memarg(m: &Module, items: &[Sexp], i: &mut usize, natural: u32, lane_op: bool, out: &mut Vec<u8>) -> R<()> {
    let mut mem = 0;
    let mut explicit_mem = false;
    if is_index(items.get(*i)) {
        // Indice de memoria; en un load_lane, un numero solo es el carril.
        let next_is_num = items.get(*i + 1).and_then(|s| s.atom()).is_some_and(|a| a.contains('=') || a.as_bytes()[0].is_ascii_digit());
        if items[*i].is_id() || !lane_op || next_is_num {
            mem = m.mems.resolve(&items[*i])?;
            explicit_mem = true;
            *i += 1;
        }
    }
    let mut offset: u64 = 0;
    let mut align = natural;
    while let Some(a) = items.get(*i).and_then(|s| s.atom()) {
        if let Some(v) = a.strip_prefix("offset=") {
            offset = nums::parse_u64(v).ok_or_else(|| format!("offset no valido {v}"))?;
        } else if let Some(v) = a.strip_prefix("align=") {
            let n = nums::parse_u64(v).ok_or_else(|| format!("align no valido {v}"))?;
            if n == 0 || !n.is_power_of_two() {
                return Err(format!("alignment {n}"));
            }
            align = n.trailing_zeros();
        } else {
            break;
        }
        *i += 1;
    }
    if explicit_mem && mem != 0 {
        leb_u(out, (align | 0x40) as u64);
        leb_u(out, mem as u64);
    } else {
        leb_u(out, align as u64);
    }
    leb_u(out, offset);
    Ok(())
}

fn opt_index(items: &[Sexp], i: &mut usize, resolve: impl Fn(&Sexp) -> R<u32>) -> R<u32> {
    if is_index(items.get(*i)) {
        *i += 1;
        return resolve(&items[*i - 1]);
    }
    Ok(0)
}

fn v128_const(items: &[Sexp], i: &mut usize, out: &mut Vec<u8>) -> R<()> {
    let shape = items.get(*i).and_then(|s| s.atom()).ok_or("forma de v128 esperada")?;
    *i += 1;
    let (n, size) = match shape {
        "i8x16" => (16, 1),
        "i16x8" => (8, 2),
        "i32x4" | "f32x4" => (4, 4),
        "i64x2" | "f64x2" => (2, 8),
        _ => return Err(format!("forma desconocida {shape}")),
    };
    for _ in 0..n {
        let a = items.get(*i).and_then(|s| s.atom()).ok_or("carril esperado")?;
        *i += 1;
        let bytes: Vec<u8> = match shape {
            "i8x16" => {
                let v = nums::parse_i32(a).filter(|v| (-128..=255).contains(v)).ok_or_else(|| format!("i8 no valido {a}"))?;
                vec![v as u8]
            }
            "i16x8" => {
                let v = nums::parse_i32(a).filter(|v| (-32768..=65535).contains(v)).ok_or_else(|| format!("i16 no valido {a}"))?;
                (v as u16).to_le_bytes().to_vec()
            }
            "i32x4" => nums::parse_i32(a).ok_or_else(|| format!("i32 no valido {a}"))?.to_le_bytes().to_vec(),
            "i64x2" => nums::parse_i64(a).ok_or_else(|| format!("i64 no valido {a}"))?.to_le_bytes().to_vec(),
            "f32x4" => nums::parse_f32(a).ok_or_else(|| format!("f32 no valido {a}"))?.to_le_bytes().to_vec(),
            _ => nums::parse_f64(a).ok_or_else(|| format!("f64 no valido {a}"))?.to_le_bytes().to_vec(),
        };
        debug_assert_eq!(bytes.len(), size);
        out.extend(bytes);
    }
    Ok(())
}

/// Instruccion plegada: `(op inmediatos* operandos-plegados*)` o las formas de bloque.
fn folded(m: &mut Module, ctx: &mut FuncCtx, s: &Sexp, out: &mut Vec<u8>) -> R<()> {
    let l = s.list().ok_or("instruccion esperada")?;
    let op = l.first().and_then(|a| a.atom()).ok_or_else(|| format!("instruccion plegada vacia en la linea {}", s.line()))?;
    match op {
        "block" | "loop" => {
            let mut i = 1;
            let lab = block_label(l, &mut i);
            out.push(if op == "block" { 0x02 } else { 0x03 });
            block_type(m, l, &mut i, out)?;
            ctx.labels.push(lab);
            encode_body(m, ctx, &l[i..], out)?;
            ctx.labels.pop();
            out.push(0x0b);
        }
        "if" => {
            let mut i = 1;
            let lab = block_label(l, &mut i);
            let mut bt = Vec::new();
            block_type(m, l, &mut i, &mut bt)?;
            // Condicion: todo lo plegado antes de `then`.
            while i < l.len() && !l[i].is_list("then") {
                folded(m, ctx, &l[i], out)?;
                i += 1;
            }
            out.push(0x04);
            out.extend(bt);
            ctx.labels.push(lab);
            if let Some(t) = l.get(i) {
                encode_body(m, ctx, &t.list().unwrap_or(&[])[1..], out)?;
                i += 1;
            }
            if let Some(e) = l.get(i)
                && e.is_list("else")
            {
                out.push(0x05);
                encode_body(m, ctx, &e.list().unwrap_or(&[])[1..], out)?;
            }
            ctx.labels.pop();
            out.push(0x0b);
        }
        "try_table" => {
            let mut i = 1;
            let lab = block_label(l, &mut i);
            out.push(0x1f);
            block_type(m, l, &mut i, out)?;
            catches(m, ctx, l, &mut i, out)?;
            ctx.labels.push(lab);
            encode_body(m, ctx, &l[i..], out)?;
            ctx.labels.pop();
            out.push(0x0b);
        }
        "try" => {
            let mut i = 1;
            let lab = block_label(l, &mut i);
            out.push(0x06);
            block_type(m, l, &mut i, out)?;
            ctx.labels.push(lab);
            let mut delegated = false;
            for part in &l[i..] {
                let pl = part.list().ok_or("parte de try esperada")?;
                match pl.first().and_then(|a| a.atom()) {
                    Some("do") => encode_body(m, ctx, &pl[1..], out)?,
                    Some("catch") => {
                        out.push(0x07);
                        leb_u(out, m.tags.resolve(pl.get(1).ok_or("etiqueta esperada")?)? as u64);
                        encode_body(m, ctx, &pl[2..], out)?;
                    }
                    Some("catch_all") => {
                        out.push(0x19);
                        encode_body(m, ctx, &pl[1..], out)?;
                    }
                    Some("delegate") => {
                        ctx.labels.pop();
                        out.push(0x18);
                        leb_u(out, ctx.label(pl.get(1).ok_or("etiqueta esperada")?)? as u64);
                        delegated = true;
                    }
                    _ => return Err("parte de try desconocida".into()),
                }
            }
            if !delegated {
                ctx.labels.pop();
                out.push(0x0b);
            }
        }
        _ => {
            // Inmediatos con el mismo codigo que la forma plana; lo que sobra son operandos plegados.
            let mut code = Vec::new();
            let mut flat: Vec<Sexp> = Vec::with_capacity(l.len());
            flat.extend_from_slice(l);
            let next = plain(m, ctx, &flat, 0, &mut code)?;
            for operand in &l[next..] {
                if operand.list().is_none() {
                    return Err(format!("operando no plegado en la linea {}", operand.line()));
                }
                folded(m, ctx, operand, out)?;
            }
            out.extend(code);
        }
    }
    Ok(())
}

fn catches(m: &Module, ctx: &FuncCtx, l: &[Sexp], i: &mut usize, out: &mut Vec<u8>) -> R<()> {
    let mut cs = Vec::new();
    while let Some(c) = l.get(*i) {
        let Some(cl) = c.list() else { break };
        let kind = match cl.first().and_then(|a| a.atom()) {
            Some("catch") => 0,
            Some("catch_ref") => 1,
            Some("catch_all") => 2,
            Some("catch_all_ref") => 3,
            _ => break,
        };
        let mut b = vec![kind];
        if kind < 2 {
            leb_u(&mut b, m.tags.resolve(cl.get(1).ok_or("etiqueta esperada")?)? as u64);
            leb_u(&mut b, ctx.label(cl.get(2).ok_or("destino esperado")?)? as u64);
        } else {
            leb_u(&mut b, ctx.label(cl.get(1).ok_or("destino esperado")?)? as u64);
        }
        cs.push(b);
        *i += 1;
    }
    leb_u(out, cs.len() as u64);
    cs.into_iter().for_each(|c| out.extend(c));
    Ok(())
}

fn lane(items: &[Sexp], i: &mut usize) -> R<u8> {
    let a = items.get(*i).and_then(|s| s.atom()).ok_or("carril esperado")?;
    *i += 1;
    nums::parse_u32(a).filter(|v| *v < 256).map(|v| v as u8).ok_or_else(|| format!("carril no valido {a}"))
}

fn ref_type_imm(m: &Module, s: &Sexp) -> R<(bool, Vec<u8>)> {
    // Devuelve (nullable, tipo de monton).
    let mut b = Vec::new();
    m.ref_type(s, &mut b)?;
    match b[0] {
        0x64 => Ok((false, b[1..].to_vec())),
        0x63 => Ok((true, b[1..].to_vec())),
        x => Ok((true, vec![x])),
    }
}

fn simd_mem(name: &str) -> Option<(u32, u32)> {
    // (subopcode, alineacion natural)
    Some(match name {
        "v128.load" => (0, 4),
        "v128.load8x8_s" => (1, 3),
        "v128.load8x8_u" => (2, 3),
        "v128.load16x4_s" => (3, 3),
        "v128.load16x4_u" => (4, 3),
        "v128.load32x2_s" => (5, 3),
        "v128.load32x2_u" => (6, 3),
        "v128.load8_splat" => (7, 0),
        "v128.load16_splat" => (8, 1),
        "v128.load32_splat" => (9, 2),
        "v128.load64_splat" => (10, 3),
        "v128.store" => (11, 4),
        "v128.load32_zero" => (92, 2),
        "v128.load64_zero" => (93, 3),
        _ => return None,
    })
}

fn scalar_mem(name: &str) -> Option<(u8, u32)> {
    Some(match name {
        "i32.load" => (0x28, 2),
        "i64.load" => (0x29, 3),
        "f32.load" => (0x2a, 2),
        "f64.load" => (0x2b, 3),
        "i32.load8_s" => (0x2c, 0),
        "i32.load8_u" => (0x2d, 0),
        "i32.load16_s" => (0x2e, 1),
        "i32.load16_u" => (0x2f, 1),
        "i64.load8_s" => (0x30, 0),
        "i64.load8_u" => (0x31, 0),
        "i64.load16_s" => (0x32, 1),
        "i64.load16_u" => (0x33, 1),
        "i64.load32_s" => (0x34, 2),
        "i64.load32_u" => (0x35, 2),
        "i32.store" => (0x36, 2),
        "i64.store" => (0x37, 3),
        "f32.store" => (0x38, 2),
        "f64.store" => (0x39, 3),
        "i32.store8" => (0x3a, 0),
        "i32.store16" => (0x3b, 1),
        "i64.store8" => (0x3c, 0),
        "i64.store16" => (0x3d, 1),
        "i64.store32" => (0x3e, 2),
        _ => return None,
    })
}

/// Atomica de hilos (prefijo 0xfe): subopcode y alineacion natural.
fn atomic_mem(name: &str) -> Option<(u8, u32)> {
    match name {
        "memory.atomic.notify" => return Some((0, 2)),
        "memory.atomic.wait32" => return Some((1, 2)),
        "memory.atomic.wait64" => return Some((2, 3)),
        _ => {}
    }
    // Cada grupo de 7 por anchos: i32, i64, i32 8, i32 16, i64 8, i64 16, i64 32.
    const W: [(&str, &str, u32); 7] = [("i32", "", 2), ("i64", "", 3), ("i32", "8", 0), ("i32", "16", 1), ("i64", "8", 0), ("i64", "16", 1), ("i64", "32", 2)];
    let (ty, rest) = name.split_once(".atomic.")?;
    for (k, (t, w, nat)) in W.iter().enumerate() {
        if *t != ty {
            continue;
        }
        let u = if w.is_empty() { "" } else { "_u" };
        if rest == format!("load{w}{u}") {
            return Some((0x10 + k as u8, *nat));
        }
        if rest == format!("store{w}") {
            return Some((0x17 + k as u8, *nat));
        }
        for (g, op) in ["add", "sub", "and", "or", "xor", "xchg", "cmpxchg"].iter().enumerate() {
            if rest == format!("rmw{w}.{op}{u}") {
                return Some((0x1e + (g * 7 + k) as u8, *nat));
            }
        }
    }
    None
}

fn lane_op(name: &str) -> Option<u32> {
    Some(match name {
        "i8x16.extract_lane_s" => 21,
        "i8x16.extract_lane_u" => 22,
        "i8x16.replace_lane" => 23,
        "i16x8.extract_lane_s" => 24,
        "i16x8.extract_lane_u" => 25,
        "i16x8.replace_lane" => 26,
        "i32x4.extract_lane" => 27,
        "i32x4.replace_lane" => 28,
        "i64x2.extract_lane" => 29,
        "i64x2.replace_lane" => 30,
        "f32x4.extract_lane" => 31,
        "f32x4.replace_lane" => 32,
        "f64x2.extract_lane" => 33,
        "f64x2.replace_lane" => 34,
        _ => return None,
    })
}

fn lane_mem(name: &str) -> Option<(u32, u32)> {
    Some(match name {
        "v128.load8_lane" => (84, 0),
        "v128.load16_lane" => (85, 1),
        "v128.load32_lane" => (86, 2),
        "v128.load64_lane" => (87, 3),
        "v128.store8_lane" => (88, 0),
        "v128.store16_lane" => (89, 1),
        "v128.store32_lane" => (90, 2),
        "v128.store64_lane" => (91, 3),
        _ => return None,
    })
}

fn gc_type_op(name: &str) -> Option<u32> {
    Some(match name {
        "struct.new" => 0,
        "struct.new_default" => 1,
        "array.new" => 6,
        "array.new_default" => 7,
        "array.get" => 11,
        "array.get_s" => 12,
        "array.get_u" => 13,
        "array.set" => 14,
        "array.fill" => 16,
        _ => return None,
    })
}

/// Instruccion plana que empieza en `items[i]`; devuelve el indice siguiente.
fn plain(m: &mut Module, ctx: &mut FuncCtx, items: &[Sexp], mut i: usize, out: &mut Vec<u8>) -> R<usize> {
    let op = items[i].atom().ok_or("instruccion esperada")?.to_string();
    let line = items[i].line();
    i += 1;
    let op = op.as_str();
    if let Some(code) = crate::names::simple(op) {
        out.extend(code);
        return Ok(i);
    }
    if let Some((code, nat)) = scalar_mem(op) {
        out.push(code);
        memarg(m, items, &mut i, nat, false, out)?;
        return Ok(i);
    }
    if let Some((code, nat)) = atomic_mem(op) {
        out.push(0xfe);
        leb_u(out, code as u64);
        memarg(m, items, &mut i, nat, false, out)?;
        return Ok(i);
    }
    if op == "atomic.fence" {
        out.extend([0xfe, 0x03, 0x00]);
        return Ok(i);
    }
    if let Some((code, nat)) = simd_mem(op) {
        out.push(0xfd);
        leb_u(out, code as u64);
        memarg(m, items, &mut i, nat, false, out)?;
        return Ok(i);
    }
    if let Some((code, nat)) = lane_mem(op) {
        out.push(0xfd);
        leb_u(out, code as u64);
        memarg(m, items, &mut i, nat, true, out)?;
        out.push(lane(items, &mut i)?);
        return Ok(i);
    }
    if let Some(code) = lane_op(op) {
        out.push(0xfd);
        leb_u(out, code as u64);
        out.push(lane(items, &mut i)?);
        return Ok(i);
    }
    if let Some(code) = gc_type_op(op) {
        out.push(0xfb);
        leb_u(out, code as u64);
        leb_u(out, m.types.resolve(items.get(i).ok_or("tipo esperado")?)? as u64);
        return Ok(i + 1);
    }
    let arg = |i: usize| items.get(i).ok_or_else(|| format!("falta un inmediato de {op} en la linea {line}"));
    match op {
        "unreachable" => out.push(0x00),
        "nop" => out.push(0x01),
        "block" | "loop" | "if" | "try" => {
            let lab = block_label(items, &mut i);
            out.push(match op {
                "block" => 0x02,
                "loop" => 0x03,
                "if" => 0x04,
                _ => 0x06,
            });
            block_type(m, items, &mut i, out)?;
            ctx.labels.push(lab);
        }
        "try_table" => {
            let lab = block_label(items, &mut i);
            out.push(0x1f);
            block_type(m, items, &mut i, out)?;
            catches(m, ctx, items, &mut i, out)?;
            ctx.labels.push(lab);
        }
        "else" | "end" | "catch_all" => {
            block_label(items, &mut i);
            match op {
                "else" => out.push(0x05),
                "catch_all" => out.push(0x19),
                _ => {
                    ctx.labels.pop();
                    out.push(0x0b);
                }
            }
        }
        "catch" => {
            out.push(0x07);
            leb_u(out, m.tags.resolve(arg(i)?)? as u64);
            i += 1;
        }
        "delegate" => {
            ctx.labels.pop();
            out.push(0x18);
            leb_u(out, ctx.label(arg(i)?)? as u64);
            i += 1;
        }
        "br" | "br_if" | "br_on_null" | "br_on_non_null" | "rethrow" => {
            out.push(match op {
                "br" => 0x0c,
                "br_if" => 0x0d,
                "br_on_null" => 0xd5,
                "br_on_non_null" => 0xd6,
                _ => 0x09,
            });
            leb_u(out, ctx.label(arg(i)?)? as u64);
            i += 1;
        }
        "br_table" => {
            let mut ls = Vec::new();
            while is_index(items.get(i)) {
                ls.push(ctx.label(&items[i])?);
                i += 1;
            }
            let d = ls.pop().ok_or("br_table sin destinos")?;
            out.push(0x0e);
            leb_u(out, ls.len() as u64);
            ls.iter().for_each(|l| leb_u(out, *l as u64));
            leb_u(out, d as u64);
        }
        "return" => out.push(0x0f),
        "call" | "return_call" => {
            out.push(if op == "call" { 0x10 } else { 0x12 });
            leb_u(out, m.funcs.resolve(arg(i)?)? as u64);
            i += 1;
        }
        "call_indirect" | "return_call_indirect" => {
            let t = opt_index(items, &mut i, |s| m.tables.resolve(s))?;
            let (ty, _) = m.type_use(items, &mut i)?;
            out.push(if op == "call_indirect" { 0x11 } else { 0x13 });
            leb_u(out, ty as u64);
            leb_u(out, t as u64);
        }
        "call_ref" | "return_call_ref" => {
            out.push(if op == "call_ref" { 0x14 } else { 0x15 });
            leb_u(out, m.types.resolve(arg(i)?)? as u64);
            i += 1;
        }
        "throw" => {
            out.push(0x08);
            leb_u(out, m.tags.resolve(arg(i)?)? as u64);
            i += 1;
        }
        "throw_ref" => out.push(0x0a),
        "drop" => out.push(0x1a),
        "select" => {
            let mut ts = Vec::new();
            let mut any = false;
            while items.get(i).is_some_and(|s| s.is_list("result")) {
                any = true;
                for t in &items[i].list().unwrap_or(&[])[1..] {
                    ts.push(m.val_type_bytes(t)?);
                }
                i += 1;
            }
            if any {
                out.push(0x1c);
                leb_u(out, ts.len() as u64);
                ts.into_iter().for_each(|t| out.extend(t));
            } else {
                out.push(0x1b);
            }
        }
        "local.get" | "local.set" | "local.tee" => {
            out.push(match op {
                "local.get" => 0x20,
                "local.set" => 0x21,
                _ => 0x22,
            });
            leb_u(out, ctx.local(arg(i)?)? as u64);
            i += 1;
        }
        "global.get" | "global.set" => {
            out.push(if op == "global.get" { 0x23 } else { 0x24 });
            leb_u(out, m.globals.resolve(arg(i)?)? as u64);
            i += 1;
        }
        "table.get" | "table.set" => {
            let t = opt_index(items, &mut i, |s| m.tables.resolve(s))?;
            out.push(if op == "table.get" { 0x25 } else { 0x26 });
            leb_u(out, t as u64);
        }
        "table.size" | "table.grow" | "table.fill" => {
            let t = opt_index(items, &mut i, |s| m.tables.resolve(s))?;
            out.push(0xfc);
            out.push(match op {
                "table.grow" => 15,
                "table.size" => 16,
                _ => 17,
            });
            leb_u(out, t as u64);
        }
        "table.copy" => {
            let a = opt_index(items, &mut i, |s| m.tables.resolve(s))?;
            let b = opt_index(items, &mut i, |s| m.tables.resolve(s))?;
            out.extend([0xfc, 14]);
            leb_u(out, a as u64);
            leb_u(out, b as u64);
        }
        "table.init" => {
            let first = arg(i)?.clone();
            i += 1;
            let (t, e) = if is_index(items.get(i)) {
                let e = m.elems.resolve(&items[i])?;
                i += 1;
                (m.tables.resolve(&first)?, e)
            } else {
                (0, m.elems.resolve(&first)?)
            };
            out.extend([0xfc, 12]);
            leb_u(out, e as u64);
            leb_u(out, t as u64);
        }
        "elem.drop" => {
            out.extend([0xfc, 13]);
            leb_u(out, m.elems.resolve(arg(i)?)? as u64);
            i += 1;
        }
        "memory.size" | "memory.grow" => {
            let mi = opt_index(items, &mut i, |s| m.mems.resolve(s))?;
            out.push(if op == "memory.size" { 0x3f } else { 0x40 });
            leb_u(out, mi as u64);
        }
        "memory.fill" => {
            let mi = opt_index(items, &mut i, |s| m.mems.resolve(s))?;
            out.extend([0xfc, 11]);
            leb_u(out, mi as u64);
        }
        "memory.copy" => {
            let a = opt_index(items, &mut i, |s| m.mems.resolve(s))?;
            let b = opt_index(items, &mut i, |s| m.mems.resolve(s))?;
            out.extend([0xfc, 10]);
            leb_u(out, a as u64);
            leb_u(out, b as u64);
        }
        "memory.init" => {
            let first = arg(i)?.clone();
            i += 1;
            let (mi, d) = if is_index(items.get(i)) {
                let d = m.datas.resolve(&items[i])?;
                i += 1;
                (m.mems.resolve(&first)?, d)
            } else {
                (0, m.datas.resolve(&first)?)
            };
            out.extend([0xfc, 8]);
            leb_u(out, d as u64);
            leb_u(out, mi as u64);
        }
        "data.drop" => {
            out.extend([0xfc, 9]);
            leb_u(out, m.datas.resolve(arg(i)?)? as u64);
            i += 1;
        }
        "i32.const" => {
            let a = arg(i)?.atom().ok_or("i32 esperado")?;
            out.push(0x41);
            leb_s(out, nums::parse_i32(a).ok_or_else(|| format!("i32 no valido {a}"))? as i64);
            i += 1;
        }
        "i64.const" => {
            let a = arg(i)?.atom().ok_or("i64 esperado")?;
            out.push(0x42);
            leb_s(out, nums::parse_i64(a).ok_or_else(|| format!("i64 no valido {a}"))?);
            i += 1;
        }
        "f32.const" => {
            let a = arg(i)?.atom().ok_or("f32 esperado")?;
            out.push(0x43);
            out.extend(nums::parse_f32(a).ok_or_else(|| format!("f32 no valido {a}"))?.to_le_bytes());
            i += 1;
        }
        "f64.const" => {
            let a = arg(i)?.atom().ok_or("f64 esperado")?;
            out.push(0x44);
            out.extend(nums::parse_f64(a).ok_or_else(|| format!("f64 no valido {a}"))?.to_le_bytes());
            i += 1;
        }
        "v128.const" => {
            out.extend([0xfd, 12]);
            v128_const(items, &mut i, out)?;
        }
        "i8x16.shuffle" => {
            out.extend([0xfd, 13]);
            for _ in 0..16 {
                out.push(lane(items, &mut i)?);
            }
        }
        "ref.null" => {
            out.push(0xd0);
            m.heap_type(arg(i)?, out)?;
            i += 1;
        }
        "ref.is_null" => out.push(0xd1),
        "ref.func" => {
            out.push(0xd2);
            leb_u(out, m.funcs.resolve(arg(i)?)? as u64);
            i += 1;
        }
        "ref.eq" => out.push(0xd3),
        "ref.as_non_null" => out.push(0xd4),
        "ref.test" | "ref.cast" => {
            let (null, ht) = ref_type_imm(m, arg(i)?)?;
            i += 1;
            out.push(0xfb);
            let base = if op == "ref.test" { 20 } else { 22 };
            out.push(base + null as u8);
            out.extend(ht);
        }
        "br_on_cast" | "br_on_cast_fail" => {
            let l = ctx.label(arg(i)?)?;
            let (n1, h1) = ref_type_imm(m, arg(i + 1)?)?;
            let (n2, h2) = ref_type_imm(m, arg(i + 2)?)?;
            i += 3;
            out.extend([0xfb, if op == "br_on_cast" { 24 } else { 25 }]);
            out.push(n1 as u8 | ((n2 as u8) << 1));
            leb_u(out, l as u64);
            out.extend(h1);
            out.extend(h2);
        }
        "struct.get" | "struct.get_s" | "struct.get_u" | "struct.set" => {
            let t = m.types.resolve(arg(i)?)?;
            let fs = arg(i + 1)?;
            let f = match fs.atom() {
                Some(a) if a.starts_with('$') => *m.type_defs.get(t as usize).and_then(|d| d.fields.get(a)).ok_or_else(|| format!("campo desconocido {a}"))?,
                Some(a) => nums::parse_u32(a).ok_or("campo no valido")?,
                None => return Err("campo esperado".into()),
            };
            i += 2;
            out.push(0xfb);
            out.push(match op {
                "struct.get" => 2,
                "struct.get_s" => 3,
                "struct.get_u" => 4,
                _ => 5,
            });
            leb_u(out, t as u64);
            leb_u(out, f as u64);
        }
        "array.new_fixed" => {
            let t = m.types.resolve(arg(i)?)?;
            let n = nums::parse_u32(arg(i + 1)?.atom().ok_or("cuenta esperada")?).ok_or("cuenta no valida")?;
            i += 2;
            out.extend([0xfb, 8]);
            leb_u(out, t as u64);
            leb_u(out, n as u64);
        }
        "array.new_data" | "array.init_data" | "array.new_elem" | "array.init_elem" => {
            let t = m.types.resolve(arg(i)?)?;
            let data = op.ends_with("data");
            let x = if data { m.datas.resolve(arg(i + 1)?)? } else { m.elems.resolve(arg(i + 1)?)? };
            i += 2;
            out.push(0xfb);
            out.push(match op {
                "array.new_data" => 9,
                "array.new_elem" => 10,
                "array.init_data" => 18,
                _ => 19,
            });
            leb_u(out, t as u64);
            leb_u(out, x as u64);
        }
        "array.copy" => {
            let a = m.types.resolve(arg(i)?)?;
            let b = m.types.resolve(arg(i + 1)?)?;
            i += 2;
            out.extend([0xfb, 17]);
            leb_u(out, a as u64);
            leb_u(out, b as u64);
        }
        "array.len" => out.extend([0xfb, 15]),
        "any.convert_extern" => out.extend([0xfb, 26]),
        "extern.convert_any" => out.extend([0xfb, 27]),
        "ref.i31" => out.extend([0xfb, 28]),
        "i31.get_s" => out.extend([0xfb, 29]),
        "i31.get_u" => out.extend([0xfb, 30]),
        _ => return Err(format!("instruccion desconocida {op} en la linea {line}")),
    }
    Ok(i)
}
