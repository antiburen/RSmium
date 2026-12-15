//! Aplicacion de GPOS: simple, pares (kerning), cursiva, marca a base, a ligadura y a marca,
//! contextuales y encadenadas.

use super::layout::*;
use super::reader::*;

pub const ATTACH_MARK: u8 = 1;
pub const ATTACH_CURSIVE: u8 = 2;

fn device_delta(ctx: &Ctx, d: &[u8], off: Option<usize>) -> f32 {
    let Some(o) = off else { return 0.0 };
    if ctx.coords.iter().all(|&c| c == 0.0) {
        return 0.0;
    }
    // Solo tablas VariationIndex (0x8000); las de hinting se ignoran.
    if u16_at(d, o + 4) != Some(0x8000) {
        return 0.0;
    }
    let (Some(outer), Some(inner)) = (u16_at(d, o), u16_at(d, o + 2)) else { return 0.0 };
    ctx.gdef.var_store().and_then(|s| s.delta(outer, inner, ctx.coords)).unwrap_or(0.0)
}

fn value_size(fmt: u16) -> usize {
    (fmt & 0xFF).count_ones() as usize * 2
}

/// Lee un ValueRecord y lo suma a `p`.
fn apply_value(ctx: &Ctx, base: usize, at: usize, fmt: u16, p: &mut GlyphPos) -> Option<()> {
    let d = ctx.d;
    let mut o = at;
    let mut rd = |bit: u16| -> Option<i16> {
        if fmt & bit != 0 {
            let v = i16_at(d, o)?;
            o += 2;
            Some(v)
        } else {
            Some(0)
        }
    };
    let xp = rd(1)? as f32;
    let yp = rd(2)? as f32;
    let xa = rd(4)? as f32;
    let ya = rd(8)? as f32;
    let mut dev = [0.0f32; 4];
    for (k, bit) in [0x10u16, 0x20, 0x40, 0x80].iter().enumerate() {
        if fmt & bit != 0 {
            let off = u16_at(d, o)?;
            o += 2;
            if off != 0 {
                dev[k] = device_delta(ctx, d, Some(base + off as usize));
            }
        }
    }
    p.x_offset += xp + dev[0];
    p.y_offset += yp + dev[1];
    p.x_advance += xa + dev[2];
    p.y_advance += ya + dev[3];
    Some(())
}

fn anchor(ctx: &Ctx, o: usize) -> Option<(f32, f32)> {
    let d = ctx.d;
    let fmt = u16_at(d, o)?;
    let x = i16_at(d, o + 2)? as f32;
    let y = i16_at(d, o + 4)? as f32;
    if fmt == 3 {
        let dx = device_delta(ctx, d, off16(d, o, o + 6));
        let dy = device_delta(ctx, d, off16(d, o, o + 8));
        return Some((x + dx, y + dy));
    }
    Some((x, y))
}

/// Aplica una consulta GPOS a todo el buffer.
pub fn apply_lookup(ctx: &Ctx, buf: &mut Buffer, lookup: u16, mask: u32) {
    let Some((ty, flags, mut subs)) = read_lookup(ctx.d, ctx.lookup_list, lookup) else { return };
    let ty = resolve_extension(ctx.d, ty, 9, &mut subs);
    let mut i = 0;
    while i < buf.len() {
        if !buf.tick() {
            return;
        }
        let info = buf.info[i];
        if info.mask & mask == 0 || flags.skip(&ctx.gdef, &info) {
            i += 1;
            continue;
        }
        match apply_subtables(ctx, buf, ty, &flags, &subs, i, 0) {
            Some(n) => i = n.max(i + 1),
            None => i += 1,
        }
    }
}

fn apply_at(ctx: &Ctx, buf: &mut Buffer, lookup: u16, i: usize, depth: u32) -> bool {
    if depth > MAX_NESTING || i >= buf.len() {
        return false;
    }
    let Some((ty, flags, mut subs)) = read_lookup(ctx.d, ctx.lookup_list, lookup) else { return false };
    let ty = resolve_extension(ctx.d, ty, 9, &mut subs);
    if flags.skip(&ctx.gdef, &buf.info[i]) {
        return false;
    }
    apply_subtables(ctx, buf, ty, &flags, &subs, i, depth).is_some()
}

fn apply_subtables(ctx: &Ctx, buf: &mut Buffer, ty: u16, flags: &LookupFlags, subs: &[usize], i: usize, depth: u32) -> Option<usize> {
    for &s in subs {
        if s == usize::MAX {
            continue;
        }
        let r = match ty {
            1 => single(ctx, buf, s, i),
            2 => pair(ctx, buf, flags, s, i),
            3 => cursive(ctx, buf, flags, s, i),
            4 => mark_base(ctx, buf, s, i),
            5 => mark_lig(ctx, buf, s, i),
            6 => mark_mark(ctx, buf, flags, s, i),
            7 => context(ctx, buf, flags, s, i, false, depth),
            8 => context(ctx, buf, flags, s, i, true, depth),
            _ => None,
        };
        if r.is_some() {
            return r;
        }
    }
    None
}

fn single(ctx: &Ctx, buf: &mut Buffer, s: usize, i: usize) -> Option<usize> {
    let d = ctx.d;
    let ci = coverage(d, off16(d, s, s + 2)?, buf.info[i].glyph)?;
    let vf = u16_at(d, s + 4)?;
    let at = match u16_at(d, s)? {
        1 => s + 6,
        2 => {
            if ci >= u16_at(d, s + 6)? {
                return None;
            }
            s + 8 + ci as usize * value_size(vf)
        }
        _ => return None,
    };
    apply_value(ctx, s, at, vf, &mut buf.pos[i])?;
    Some(i + 1)
}

fn pair(ctx: &Ctx, buf: &mut Buffer, flags: &LookupFlags, s: usize, i: usize) -> Option<usize> {
    let d = ctx.d;
    let g1 = buf.info[i].glyph;
    let ci = coverage(d, off16(d, s, s + 2)?, g1)?;
    let j = next_unskipped(buf, ctx, flags, i)?;
    let g2 = buf.info[j].glyph;
    let vf1 = u16_at(d, s + 4)?;
    let vf2 = u16_at(d, s + 6)?;
    let (s1, s2) = (value_size(vf1), value_size(vf2));
    match u16_at(d, s)? {
        1 => {
            if ci >= u16_at(d, s + 8)? {
                return None;
            }
            let ps = off16(d, s, s + 10 + ci as usize * 2)?;
            let n = u16_at(d, ps)? as usize;
            let rec = 2 + s1 + s2;
            let (mut lo, mut hi) = (0usize, n);
            while lo < hi {
                let mid = (lo + hi) / 2;
                let r = ps + 2 + mid * rec;
                let sg = u16_at(d, r)?;
                if g2 < sg {
                    hi = mid;
                } else if g2 > sg {
                    lo = mid + 1;
                } else {
                    apply_value(ctx, ps, r + 2, vf1, &mut buf.pos[i])?;
                    apply_value(ctx, ps, r + 2 + s1, vf2, &mut buf.pos[j])?;
                    return Some(if vf2 != 0 { j + 1 } else { j });
                }
            }
            None
        }
        2 => {
            let cd1 = off16(d, s, s + 8)?;
            let cd2 = off16(d, s, s + 10)?;
            let c1n = u16_at(d, s + 12)?;
            let c2n = u16_at(d, s + 14)?;
            let c1 = class_def(d, cd1, g1);
            let c2 = class_def(d, cd2, g2);
            if c1 >= c1n || c2 >= c2n {
                return None;
            }
            let r = s + 16 + (c1 as usize * c2n as usize + c2 as usize) * (s1 + s2);
            apply_value(ctx, s, r, vf1, &mut buf.pos[i])?;
            apply_value(ctx, s, r + s1, vf2, &mut buf.pos[j])?;
            Some(if vf2 != 0 { j + 1 } else { j })
        }
        _ => None,
    }
}

fn cursive(ctx: &Ctx, buf: &mut Buffer, flags: &LookupFlags, s: usize, i: usize) -> Option<usize> {
    let d = ctx.d;
    if u16_at(d, s)? != 1 {
        return None;
    }
    let cov = off16(d, s, s + 2)?;
    let n = u16_at(d, s + 4)?;
    let ci = coverage(d, cov, buf.info[i].glyph)?;
    if ci >= n {
        return None;
    }
    let exit = anchor(ctx, off16(d, s, s + 6 + ci as usize * 4 + 2)?)?;
    let j = next_unskipped(buf, ctx, flags, i)?;
    let cj = coverage(d, cov, buf.info[j].glyph)?;
    if cj >= n {
        return None;
    }
    let entry = anchor(ctx, off16(d, s, s + 6 + cj as usize * 4)?)?;
    if !buf.rtl {
        buf.pos[i].x_advance = exit.0 + buf.pos[i].x_offset;
        let dd = entry.0 + buf.pos[j].x_offset;
        buf.pos[j].x_advance -= dd;
        buf.pos[j].x_offset -= dd;
    } else {
        let dd = exit.0 + buf.pos[i].x_offset;
        buf.pos[i].x_advance -= dd;
        buf.pos[i].x_offset -= dd;
        buf.pos[j].x_advance = entry.0 + buf.pos[j].x_offset;
    }
    let (child, parent, yoff) = if flags.flags & LookupFlags::RIGHT_TO_LEFT != 0 { (i, j, entry.1 - exit.1) } else { (j, i, exit.1 - entry.1) };
    // Evita ciclos: si el padre ya cuelga del hijo, se rompe ese enganche.
    if buf.pos[parent].attach_type == ATTACH_CURSIVE && parent as i64 + buf.pos[parent].attach_chain as i64 == child as i64 {
        buf.pos[parent].attach_chain = 0;
        buf.pos[parent].attach_type = 0;
    }
    buf.pos[child].attach_type = ATTACH_CURSIVE;
    buf.pos[child].attach_chain = parent as i32 - child as i32;
    buf.pos[child].y_offset = yoff;
    Some(j)
}

fn attach_mark(ctx: &Ctx, buf: &mut Buffer, mark_array: usize, mark_index: u16, base_anchor_off: Option<usize>, i: usize, j: usize) -> Option<usize> {
    let d = ctx.d;
    let mc = u16_at(d, mark_array)?;
    if mark_index >= mc {
        return None;
    }
    let r = mark_array + 2 + mark_index as usize * 4;
    let ma = anchor(ctx, off16(d, mark_array, r + 2)?)?;
    let ba = anchor(ctx, base_anchor_off?)?;
    let p = &mut buf.pos[i];
    p.x_offset = ba.0 - ma.0;
    p.y_offset = ba.1 - ma.1;
    p.attach_type = ATTACH_MARK;
    p.attach_chain = j as i32 - i as i32;
    Some(i + 1)
}

fn mark_class(d: &[u8], mark_array: usize, mark_index: u16) -> Option<u16> {
    u16_at(d, mark_array + 2 + mark_index as usize * 4)
}

fn mark_base(ctx: &Ctx, buf: &mut Buffer, s: usize, i: usize) -> Option<usize> {
    let d = ctx.d;
    if u16_at(d, s)? != 1 {
        return None;
    }
    let mi = coverage(d, off16(d, s, s + 2)?, buf.info[i].glyph)?;
    // Busca la base hacia atras saltando marcas.
    let mut j = i;
    loop {
        if j == 0 {
            return None;
        }
        j -= 1;
        let c = buf.info[j].class;
        if c != CLASS_MARK {
            break;
        }
    }
    let bi = coverage(d, off16(d, s, s + 4)?, buf.info[j].glyph)?;
    let cc = u16_at(d, s + 6)?;
    let ma = off16(d, s, s + 8)?;
    let ba = off16(d, s, s + 10)?;
    if bi >= u16_at(d, ba)? {
        return None;
    }
    let class = mark_class(d, ma, mi)?;
    if class >= cc {
        return None;
    }
    let ao = off16(d, ba, ba + 2 + (bi as usize * cc as usize + class as usize) * 2);
    attach_mark(ctx, buf, ma, mi, ao, i, j)
}

fn mark_lig(ctx: &Ctx, buf: &mut Buffer, s: usize, i: usize) -> Option<usize> {
    let d = ctx.d;
    if u16_at(d, s)? != 1 {
        return None;
    }
    let mi = coverage(d, off16(d, s, s + 2)?, buf.info[i].glyph)?;
    let mut j = i;
    loop {
        if j == 0 {
            return None;
        }
        j -= 1;
        if buf.info[j].class != CLASS_MARK {
            break;
        }
    }
    let li = coverage(d, off16(d, s, s + 4)?, buf.info[j].glyph)?;
    let cc = u16_at(d, s + 6)?;
    let ma = off16(d, s, s + 8)?;
    let la = off16(d, s, s + 10)?;
    if li >= u16_at(d, la)? {
        return None;
    }
    let lat = off16(d, la, la + 2 + li as usize * 2)?;
    let comps = u16_at(d, lat)?;
    if comps == 0 {
        return None;
    }
    let mark = buf.info[i];
    let lig = buf.info[j];
    let comp = if lig.lig_id != 0 && mark.lig_id == lig.lig_id && mark.lig_comp > 0 { (mark.lig_comp as u16).min(comps) - 1 } else { comps - 1 };
    let class = mark_class(d, ma, mi)?;
    if class >= cc {
        return None;
    }
    let ao = off16(d, lat, lat + 2 + (comp as usize * cc as usize + class as usize) * 2);
    attach_mark(ctx, buf, ma, mi, ao, i, j)
}

fn mark_mark(ctx: &Ctx, buf: &mut Buffer, flags: &LookupFlags, s: usize, i: usize) -> Option<usize> {
    let d = ctx.d;
    if u16_at(d, s)? != 1 {
        return None;
    }
    let m1 = coverage(d, off16(d, s, s + 2)?, buf.info[i].glyph)?;
    let j = prev_unskipped(buf, ctx, flags, i)?;
    if buf.info[j].class != CLASS_MARK {
        return None;
    }
    // Ambas marcas deben pertenecer al mismo componente de ligadura.
    let (a, b) = (buf.info[i], buf.info[j]);
    if a.lig_id != b.lig_id || (a.lig_id != 0 && a.lig_comp != b.lig_comp) {
        return None;
    }
    let m2 = coverage(d, off16(d, s, s + 4)?, buf.info[j].glyph)?;
    let cc = u16_at(d, s + 6)?;
    let ma = off16(d, s, s + 8)?;
    let m2a = off16(d, s, s + 10)?;
    if m2 >= u16_at(d, m2a)? {
        return None;
    }
    let class = mark_class(d, ma, m1)?;
    if class >= cc {
        return None;
    }
    let ao = off16(d, m2a, m2a + 2 + (m2 as usize * cc as usize + class as usize) * 2);
    attach_mark(ctx, buf, ma, m1, ao, i, j)
}

fn context(ctx: &Ctx, buf: &mut Buffer, flags: &LookupFlags, s: usize, i: usize, chained: bool, depth: u32) -> Option<usize> {
    let mut found: Option<(Vec<usize>, usize, usize)> = None;
    for_each_context_rule(ctx.d, s, chained, buf, i, &mut |rule| {
        if let Some(p) = match_rule(buf, ctx, flags, i, rule) {
            found = Some((p, rule.records, rule.record_count));
            true
        } else {
            false
        }
    })?;
    let (pos, rec, rc) = found?;
    for r in 0..rc.min(64) {
        let (Some(si), Some(li)) = (u16_at(ctx.d, rec + r * 4), u16_at(ctx.d, rec + r * 4 + 2)) else { break };
        if let Some(&p) = pos.get(si as usize)
            && buf.tick()
        {
            apply_at(ctx, buf, li, p, depth + 1);
        }
    }
    Some(pos.last().map(|&p| p + 1).unwrap_or(i + 1))
}

/// Propaga desplazamientos de enganches (marcas y cursivos) tras aplicar GPOS.
pub fn propagate_attachments(buf: &mut Buffer) {
    let n = buf.len();
    let mut done = vec![false; n];
    for i in 0..n {
        propagate(buf, i, &mut done, 0);
    }
}

fn propagate(buf: &mut Buffer, i: usize, done: &mut [bool], depth: u32) {
    if done[i] {
        return;
    }
    done[i] = true;
    let chain = buf.pos[i].attach_chain;
    let ty = buf.pos[i].attach_type;
    if chain == 0 || depth > 64 {
        return;
    }
    let j = i as i64 + chain as i64;
    if j < 0 || j as usize >= buf.len() {
        buf.pos[i].attach_chain = 0;
        return;
    }
    let j = j as usize;
    propagate(buf, j, done, depth + 1);
    let pj = buf.pos[j];
    buf.pos[i].y_offset += pj.y_offset;
    if ty == ATTACH_CURSIVE {
        return;
    }
    buf.pos[i].x_offset += pj.x_offset;
    if j < i {
        if !buf.rtl {
            for k in j..i {
                buf.pos[i].x_offset -= buf.pos[k].x_advance;
            }
        } else {
            for k in j + 1..=i {
                buf.pos[i].x_offset += buf.pos[k].x_advance;
            }
        }
    } else if !buf.rtl {
        for k in i..j {
            buf.pos[i].x_offset += buf.pos[k].x_advance;
        }
    } else {
        for k in i + 1..=j {
            buf.pos[i].x_offset -= buf.pos[k].x_advance;
        }
    }
}
