//! Aplicacion de GSUB: simples, multiples, alternativas, ligaduras, contextuales,
//! encadenadas, extension y encadenada inversa.

use super::layout::*;
use super::reader::*;

/// Aplica una consulta a todo el buffer.
pub fn apply_lookup(ctx: &Ctx, buf: &mut Buffer, lookup: u16, mask: u32, value: u32) {
    let Some((ty, flags, mut subs)) = read_lookup(ctx.d, ctx.lookup_list, lookup) else { return };
    let ty = resolve_extension(ctx.d, ty, 7, &mut subs);
    if ty == 8 {
        let mut i = buf.len();
        while i > 0 {
            i -= 1;
            if !buf.tick() {
                return;
            }
            let info = buf.info[i];
            if info.mask & mask == 0 || flags.skip(&ctx.gdef, &info) {
                continue;
            }
            for &s in &subs {
                if s != usize::MAX && reverse_chain(ctx, buf, &flags, s, i).is_some() {
                    break;
                }
            }
        }
        return;
    }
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
        match apply_subtables(ctx, buf, ty, &flags, &subs, i, value, 0) {
            Some(next) => i = next.max(i + 1),
            None => i += 1,
        }
    }
}

/// Aplica una consulta en una posicion (para consultas anidadas). Devuelve true si aplico.
fn apply_at(ctx: &Ctx, buf: &mut Buffer, lookup: u16, i: usize, depth: u32) -> bool {
    if depth > MAX_NESTING || i >= buf.len() {
        return false;
    }
    let Some((ty, flags, mut subs)) = read_lookup(ctx.d, ctx.lookup_list, lookup) else { return false };
    let ty = resolve_extension(ctx.d, ty, 7, &mut subs);
    if flags.skip(&ctx.gdef, &buf.info[i]) {
        return false;
    }
    if ty == 8 {
        return subs.iter().any(|&s| s != usize::MAX && reverse_chain(ctx, buf, &flags, s, i).is_some());
    }
    apply_subtables(ctx, buf, ty, &flags, &subs, i, 1, depth).is_some()
}

#[allow(clippy::too_many_arguments)]
fn apply_subtables(ctx: &Ctx, buf: &mut Buffer, ty: u16, flags: &LookupFlags, subs: &[usize], i: usize, value: u32, depth: u32) -> Option<usize> {
    for &s in subs {
        if s == usize::MAX {
            continue;
        }
        let r = match ty {
            1 => single(ctx, buf, s, i),
            2 => multiple(ctx, buf, s, i),
            3 => alternate(ctx, buf, s, i, value),
            4 => ligature(ctx, buf, flags, s, i),
            5 => context(ctx, buf, flags, s, i, false, depth),
            6 => context(ctx, buf, flags, s, i, true, depth),
            _ => None,
        };
        if r.is_some() {
            return r;
        }
    }
    None
}

fn set_glyph(ctx: &Ctx, info: &mut GlyphInfo, g: u16) {
    info.glyph = g;
    info.substituted = true;
    if ctx.gdef.has_classes() {
        info.class = ctx.gdef.glyph_class(g);
        info.mark_class = ctx.gdef.mark_attach_class(g);
    }
}

fn single(ctx: &Ctx, buf: &mut Buffer, s: usize, i: usize) -> Option<usize> {
    let d = ctx.d;
    let g = buf.info[i].glyph;
    let ci = coverage(d, off16(d, s, s + 2)?, g)?;
    let ng = match u16_at(d, s)? {
        1 => g.wrapping_add(u16_at(d, s + 4)?),
        2 => {
            if ci >= u16_at(d, s + 4)? {
                return None;
            }
            u16_at(d, s + 6 + ci as usize * 2)?
        }
        _ => return None,
    };
    set_glyph(ctx, &mut buf.info[i], ng);
    Some(i + 1)
}

fn multiple(ctx: &Ctx, buf: &mut Buffer, s: usize, i: usize) -> Option<usize> {
    let d = ctx.d;
    if u16_at(d, s)? != 1 {
        return None;
    }
    let ci = coverage(d, off16(d, s, s + 2)?, buf.info[i].glyph)?;
    if ci >= u16_at(d, s + 4)? {
        return None;
    }
    let so = off16(d, s, s + 6 + ci as usize * 2)?;
    let n = u16_at(d, so)? as usize;
    if n == 0 {
        // Borrado: se mantiene el cluster uniendolo al vecino.
        buf.info.remove(i);
        return Some(i);
    }
    if buf.len() + n - 1 > buf.max_len {
        return None;
    }
    let base = buf.info[i];
    let mut new = Vec::with_capacity(n);
    for k in 0..n {
        let mut info = base;
        set_glyph(ctx, &mut info, u16_at(d, so + 2 + k * 2)?);
        if !ctx.gdef.has_classes() && info.class == CLASS_LIG {
            info.class = CLASS_BASE;
        }
        info.lig_comp = if n > 1 { (k as u8).wrapping_add(1) } else { 0 };
        new.push(info);
    }
    buf.info.splice(i..=i, new);
    Some(i + n)
}

fn alternate(ctx: &Ctx, buf: &mut Buffer, s: usize, i: usize, value: u32) -> Option<usize> {
    let d = ctx.d;
    let ci = coverage(d, off16(d, s, s + 2)?, buf.info[i].glyph)?;
    if ci >= u16_at(d, s + 4)? {
        return None;
    }
    let ao = off16(d, s, s + 6 + ci as usize * 2)?;
    let n = u16_at(d, ao)? as u32;
    if n == 0 {
        return None;
    }
    let k = value.clamp(1, n) - 1;
    let g = u16_at(d, ao + 2 + k as usize * 2)?;
    set_glyph(ctx, &mut buf.info[i], g);
    Some(i + 1)
}

fn ligature(ctx: &Ctx, buf: &mut Buffer, flags: &LookupFlags, s: usize, i: usize) -> Option<usize> {
    let d = ctx.d;
    let ci = coverage(d, off16(d, s, s + 2)?, buf.info[i].glyph)?;
    if ci >= u16_at(d, s + 4)? {
        return None;
    }
    let ls = off16(d, s, s + 6 + ci as usize * 2)?;
    let n = u16_at(d, ls)? as usize;
    'lig: for k in 0..n {
        let Some(lo) = off16(d, ls, ls + 2 + k * 2) else { continue };
        let Some(lig) = u16_at(d, lo) else { continue };
        let Some(cc) = u16_at(d, lo + 2) else { continue };
        let cc = cc as usize;
        if cc == 0 {
            continue;
        }
        let mut pos = Vec::with_capacity(cc);
        pos.push(i);
        let mut j = i;
        for c in 1..cc {
            let Some(nj) = next_unskipped(buf, ctx, flags, j) else { continue 'lig };
            if u16_at(d, lo + 4 + (c - 1) * 2) != Some(buf.info[nj].glyph) {
                continue 'lig;
            }
            pos.push(nj);
            j = nj;
        }
        // Forma la ligadura.
        let last = *pos.last()?;
        let lig_id = if cc > 1 { buf.new_lig_id() } else { 0 };
        let is_mark_lig = pos.iter().all(|&p| buf.info[p].class == CLASS_MARK);
        merge_clusters(buf, i, last);
        let first = &mut buf.info[i];
        set_glyph(ctx, first, lig);
        if !ctx.gdef.has_classes() {
            first.class = if is_mark_lig { CLASS_MARK } else { CLASS_LIG };
        }
        first.lig_id = lig_id;
        first.lig_comp = 0;
        first.lig_count = cc.min(255) as u8;
        // Las marcas intermedias reciben el componente al que siguen.
        let mut comp = 1u8;
        let mut next_comp = 1usize;
        for (p, info) in buf.info.iter_mut().enumerate().take(last + 1).skip(i + 1) {
            if next_comp < pos.len() && p == pos[next_comp] {
                next_comp += 1;
                comp = comp.saturating_add(1);
                continue;
            }
            if info.class == CLASS_MARK && lig_id != 0 {
                info.lig_id = lig_id;
                info.lig_comp = comp;
            }
        }
        for &p in pos[1..].iter().rev() {
            buf.info.remove(p);
        }
        let removed = pos.len() - 1;
        // Marcas que siguen a la ligadura apuntan al ultimo componente.
        let mut q = last - removed + 1;
        while q < buf.len() && buf.info[q].class == CLASS_MARK && lig_id != 0 {
            if buf.info[q].lig_id == 0 {
                buf.info[q].lig_id = lig_id;
                buf.info[q].lig_comp = cc.min(255) as u8;
            }
            q += 1;
        }
        return Some(i + 1);
    }
    None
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
    let (mut pos, rec, rc) = found?;
    apply_records(ctx, buf, &mut pos, rec, rc, depth);
    Some(pos.last().map(|&p| p + 1).unwrap_or(i + 1))
}

/// Aplica los SequenceLookupRecord ajustando posiciones si cambia la longitud.
fn apply_records(ctx: &Ctx, buf: &mut Buffer, pos: &mut [usize], rec: usize, rc: usize, depth: u32) {
    for r in 0..rc.min(64) {
        let (Some(si), Some(li)) = (u16_at(ctx.d, rec + r * 4), u16_at(ctx.d, rec + r * 4 + 2)) else { return };
        let si = si as usize;
        if si >= pos.len() || !buf.tick() {
            continue;
        }
        let before = buf.len();
        let at = pos[si];
        if !apply_at(ctx, buf, li, at, depth + 1) {
            continue;
        }
        let delta = buf.len() as isize - before as isize;
        if delta != 0 {
            for p in pos.iter_mut().skip(si + 1) {
                *p = (*p as isize + delta).max(at as isize) as usize;
            }
        }
        for p in pos.iter_mut() {
            if *p >= buf.len() {
                *p = buf.len().saturating_sub(1);
            }
        }
    }
}

fn reverse_chain(ctx: &Ctx, buf: &mut Buffer, flags: &LookupFlags, s: usize, i: usize) -> Option<()> {
    let d = ctx.d;
    if u16_at(d, s)? != 1 {
        return None;
    }
    let ci = coverage(d, off16(d, s, s + 2)?, buf.info[i].glyph)?;
    let bc = u16_at(d, s + 4)? as usize;
    let mut b = i;
    for k in 0..bc {
        b = prev_unskipped(buf, ctx, flags, b)?;
        if !seq_match(d, SeqKind::Coverage(s), s + 6 + k * 2, buf.info[b].glyph) {
            return None;
        }
    }
    let p = s + 6 + bc * 2;
    let lc = u16_at(d, p)? as usize;
    let mut l = i;
    for k in 0..lc {
        l = next_unskipped(buf, ctx, flags, l)?;
        if !seq_match(d, SeqKind::Coverage(s), p + 2 + k * 2, buf.info[l].glyph) {
            return None;
        }
    }
    let p = p + 2 + lc * 2;
    let gc = u16_at(d, p)?;
    if ci >= gc {
        return None;
    }
    let g = u16_at(d, p + 2 + ci as usize * 2)?;
    set_glyph(ctx, &mut buf.info[i], g);
    Some(())
}
