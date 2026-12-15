//! Fuentes variables: fvar, avar, gvar, HVAR y almacenes de variacion (ItemVariationStore).

use super::Axis;
use super::reader::*;

/// Maximo de ejes que se aceptan.
pub const MAX_AXES: usize = 64;
/// Maximo de regiones por almacen.
const MAX_REGIONS: usize = 4096;

pub fn parse_axes(t: &[u8]) -> Vec<Axis> {
    let mut v = Vec::new();
    let (Some(arr), Some(n), Some(size)) = (u16_at(t, 4), u16_at(t, 8), u16_at(t, 10)) else { return v };
    if size < 20 {
        return v;
    }
    for i in 0..(n as usize).min(MAX_AXES) {
        let r = arr as usize + i * size as usize;
        let (Some(tag), Some(min), Some(def), Some(max), Some(flags)) =
            (tag_at(t, r), fixed_at(t, r + 4), fixed_at(t, r + 8), fixed_at(t, r + 12), u16_at(t, r + 16))
        else {
            break;
        };
        if !(min <= def && def <= max) {
            return Vec::new();
        }
        v.push(Axis { tag, min, default: def, max, hidden: flags & 1 != 0 });
    }
    v
}

/// Instancias con nombre de fvar: (id de nombre, coordenadas de usuario).
pub fn named_instances(t: &[u8]) -> Vec<(u16, Vec<f32>)> {
    let mut v = Vec::new();
    let (Some(arr), Some(na), Some(asz), Some(ni), Some(isz)) = (u16_at(t, 4), u16_at(t, 8), u16_at(t, 10), u16_at(t, 12), u16_at(t, 14)) else {
        return v;
    };
    let na = (na as usize).min(MAX_AXES);
    let base = arr as usize + na * asz as usize;
    for i in 0..(ni as usize).min(256) {
        let r = base + i * isz as usize;
        let Some(nid) = u16_at(t, r) else { break };
        let c: Option<Vec<f32>> = (0..na).map(|a| fixed_at(t, r + 4 + a * 4)).collect();
        match c {
            Some(c) => v.push((nid, c)),
            None => break,
        }
    }
    v
}

fn avar_segments(avar: &[u8], axis: usize) -> Option<(usize, usize)> {
    let n = u16_at(avar, 6)? as usize;
    if axis >= n {
        return None;
    }
    let mut p = 8;
    for _ in 0..axis {
        let c = u16_at(avar, p)? as usize;
        p += 2 + c * 4;
    }
    let c = u16_at(avar, p)? as usize;
    Some((p + 2, c))
}

/// Aplica avar (v1) a una coordenada normalizada.
pub(crate) fn avar_map(avar: Option<&[u8]>, axis: usize, v: f32) -> f32 {
    let Some(a) = avar else { return v };
    let Some((p, c)) = avar_segments(a, axis) else { return v };
    map_segments(a, p, c, v, false)
}

pub(crate) fn avar_inverse(avar: Option<&[u8]>, axis: usize, v: f32) -> f32 {
    let Some(a) = avar else { return v };
    let Some((p, c)) = avar_segments(a, axis) else { return v };
    map_segments(a, p, c, v, true)
}

fn map_segments(a: &[u8], p: usize, c: usize, v: f32, inv: bool) -> f32 {
    let get = |i: usize| -> Option<(f32, f32)> {
        let f = f2dot14_at(a, p + i * 4)?;
        let t = f2dot14_at(a, p + i * 4 + 2)?;
        Some(if inv { (t, f) } else { (f, t) })
    };
    if c < 2 {
        return v;
    }
    let Some(mut prev) = get(0) else { return v };
    if v <= prev.0 {
        return prev.1;
    }
    for i in 1..c.min(256) {
        let Some(cur) = get(i) else { return v };
        if v <= cur.0 {
            let span = cur.0 - prev.0;
            if span <= 0.0 {
                return cur.1;
            }
            return prev.1 + (v - prev.0) / span * (cur.1 - prev.1);
        }
        prev = cur;
    }
    prev.1
}

/// Escalar de una region para las coordenadas dadas.
fn axis_scalar(start: f32, peak: f32, end: f32, c: f32) -> f32 {
    if peak == 0.0 || start > peak || peak > end || (start < 0.0 && end > 0.0) {
        return 1.0;
    }
    if c == peak {
        return 1.0;
    }
    if c <= start || c >= end {
        return 0.0;
    }
    if c < peak { (c - start) / (peak - start) } else { (end - c) / (end - peak) }
}

/// Almacen de variacion de elementos (HVAR, GDEF, CFF2, COLR).
#[derive(Clone, Copy)]
pub struct ItemVariationStore<'a> {
    d: &'a [u8],
    base: usize,
}

impl<'a> ItemVariationStore<'a> {
    pub fn new(d: &'a [u8], base: usize) -> Option<Self> {
        if u16_at(d, base)? != 1 {
            return None;
        }
        Some(ItemVariationStore { d, base })
    }

    fn region_scalar(&self, region: usize, coords: &[f32]) -> f32 {
        let d = self.d;
        let Some(rl) = off32(d, self.base, self.base + 2) else { return 0.0 };
        let (Some(axes), Some(nreg)) = (u16_at(d, rl), u16_at(d, rl + 2)) else { return 0.0 };
        if region >= nreg as usize || region >= MAX_REGIONS {
            return 0.0;
        }
        let axes = axes as usize;
        let mut s = 1.0;
        for a in 0..axes.min(MAX_AXES) {
            let r = rl + 4 + (region * axes + a) * 6;
            let (Some(st), Some(pk), Some(en)) = (f2dot14_at(d, r), f2dot14_at(d, r + 2), f2dot14_at(d, r + 4)) else {
                return 0.0;
            };
            let c = coords.get(a).copied().unwrap_or(0.0);
            s *= axis_scalar(st, pk, en, c);
            if s == 0.0 {
                return 0.0;
            }
        }
        s
    }

    /// Numero de regiones de un ItemVariationData (para el operador blend de CFF2).
    pub fn region_count(&self, outer: u16) -> Option<u16> {
        let d = self.d;
        let n = u16_at(d, self.base + 6)?;
        if outer >= n {
            return None;
        }
        let ivd = off32(d, self.base, self.base + 8 + outer as usize * 4)?;
        u16_at(d, ivd + 4)
    }

    /// Escalares de todas las regiones de un ItemVariationData.
    pub fn scalars(&self, outer: u16, coords: &[f32], out: &mut Vec<f32>) -> Option<()> {
        out.clear();
        let d = self.d;
        let n = u16_at(d, self.base + 6)?;
        if outer >= n {
            return None;
        }
        let ivd = off32(d, self.base, self.base + 8 + outer as usize * 4)?;
        let rc = u16_at(d, ivd + 4)? as usize;
        for i in 0..rc.min(MAX_REGIONS) {
            let ri = u16_at(d, ivd + 6 + i * 2)? as usize;
            out.push(self.region_scalar(ri, coords));
        }
        Some(())
    }

    /// Delta total de (outer, inner).
    pub fn delta(&self, outer: u16, inner: u16, coords: &[f32]) -> Option<f32> {
        if coords.iter().all(|&c| c == 0.0) {
            return Some(0.0);
        }
        let d = self.d;
        let n = u16_at(d, self.base + 6)?;
        if outer >= n {
            return None;
        }
        let ivd = off32(d, self.base, self.base + 8 + outer as usize * 4)?;
        let items = u16_at(d, ivd)?;
        if inner >= items {
            return None;
        }
        let wdc = u16_at(d, ivd + 2)?;
        let long = wdc & 0x8000 != 0;
        let words = (wdc & 0x7FFF) as usize;
        let rc = u16_at(d, ivd + 4)? as usize;
        if words > rc {
            return None;
        }
        let (wsz, ssz) = if long { (4, 2) } else { (2, 1) };
        let row = words * wsz + (rc - words) * ssz;
        let start = ivd + 6 + rc * 2 + inner as usize * row;
        let mut sum = 0.0f32;
        for i in 0..rc.min(MAX_REGIONS) {
            let ri = u16_at(d, ivd + 6 + i * 2)? as usize;
            let delta = if i < words {
                let o = start + i * wsz;
                if long { i32_at(d, o)? as f32 } else { i16_at(d, o)? as f32 }
            } else {
                let o = start + words * wsz + (i - words) * ssz;
                if long { i16_at(d, o)? as f32 } else { u8_at(d, o)? as i8 as f32 }
            };
            if delta != 0.0 {
                sum += delta * self.region_scalar(ri, coords);
            }
        }
        Some(sum)
    }
}

/// DeltaSetIndexMap: devuelve (outer, inner).
pub(crate) fn delta_set_index(d: &[u8], off: usize, idx: u32) -> Option<(u16, u16)> {
    let fmt = u8_at(d, off)?;
    let ef = u8_at(d, off + 1)?;
    let (count, data) = if fmt == 0 { (u16_at(d, off + 2)? as u32, off + 4) } else { (u32_at(d, off + 2)?, off + 6) };
    if count == 0 {
        return None;
    }
    let idx = idx.min(count - 1) as usize;
    let size = (((ef >> 4) & 3) + 1) as usize;
    let inner_bits = (ef & 0xF) + 1;
    let p = data + idx * size;
    let mut e = 0u32;
    for i in 0..size {
        e = (e << 8) | u8_at(d, p + i)? as u32;
    }
    Some(((e >> inner_bits) as u16, (e & ((1u32 << inner_bits) - 1)) as u16))
}

pub(crate) fn hvar_advance_delta(h: &[u8], gid: u16, coords: &[f32]) -> Option<f32> {
    let store = ItemVariationStore::new(h, off32(h, 0, 4)?)?;
    let (outer, inner) = match off32(h, 0, 8) {
        Some(m) => delta_set_index(h, m, gid as u32)?,
        None => (0, gid),
    };
    store.delta(outer, inner, coords)
}

// ---------- gvar ----------

fn read_points(d: &[u8], p: &mut usize, total: usize) -> Option<Option<Vec<u16>>> {
    let b0 = u8_at(d, *p)?;
    *p += 1;
    if b0 == 0 {
        return Some(None);
    }
    let count = if b0 & 0x80 != 0 {
        let b1 = u8_at(d, *p)?;
        *p += 1;
        (((b0 & 0x7F) as usize) << 8) | b1 as usize
    } else {
        b0 as usize
    };
    if count > total.max(1) * 2 + 16 {
        return None;
    }
    let mut v = Vec::with_capacity(count);
    let mut last = 0u16;
    while v.len() < count {
        let c = u8_at(d, *p)?;
        *p += 1;
        let words = c & 0x80 != 0;
        let n = (c & 0x7F) as usize + 1;
        for _ in 0..n {
            if v.len() >= count {
                break;
            }
            let delta = if words {
                let x = u16_at(d, *p)?;
                *p += 2;
                x
            } else {
                let x = u8_at(d, *p)? as u16;
                *p += 1;
                x
            };
            last = last.wrapping_add(delta);
            v.push(last);
        }
    }
    Some(Some(v))
}

pub(crate) fn read_deltas(d: &[u8], p: &mut usize, count: usize, out: &mut Vec<f32>) -> Option<()> {
    out.clear();
    while out.len() < count {
        let c = u8_at(d, *p)?;
        *p += 1;
        let n = (c & 0x3F) as usize + 1;
        for _ in 0..n {
            if out.len() >= count {
                break;
            }
            let v = match c & 0xC0 {
                0x80 => 0.0,
                0x40 => {
                    let x = i16_at(d, *p)?;
                    *p += 2;
                    x as f32
                }
                0xC0 => {
                    let x = i32_at(d, *p)?;
                    *p += 4;
                    x as f32
                }
                _ => {
                    let x = u8_at(d, *p)? as i8;
                    *p += 1;
                    x as f32
                }
            };
            out.push(v);
        }
    }
    Some(())
}

/// Calcula los deltas de gvar para un glifo. `points` incluye los 4 fantasma al final.
/// `ends` son los finales de contorno (vacio para compuestos: sin IUP).
pub(crate) fn gvar_deltas(gvar: &[u8], gid: u16, coords: &[f32], points: &[(f32, f32)], ends: &[u16]) -> Option<Vec<(f32, f32)>> {
    let axes = u16_at(gvar, 4)? as usize;
    if axes != coords.len() || axes > MAX_AXES {
        return None;
    }
    let shared_count = u16_at(gvar, 6)? as usize;
    let shared_off = u32_at(gvar, 8)? as usize;
    let glyph_count = u16_at(gvar, 12)?;
    let flags = u16_at(gvar, 14)?;
    let data_arr = u32_at(gvar, 16)? as usize;
    if gid >= glyph_count {
        return None;
    }
    let (g0, g1) = if flags & 1 != 0 {
        (u32_at(gvar, 20 + gid as usize * 4)? as usize, u32_at(gvar, 24 + gid as usize * 4)? as usize)
    } else {
        (u16_at(gvar, 20 + gid as usize * 2)? as usize * 2, u16_at(gvar, 22 + gid as usize * 2)? as usize * 2)
    };
    if g1 <= g0 {
        return None;
    }
    let gd = slice(gvar, data_arr + g0, g1 - g0)?;
    let tc = u16_at(gd, 0)?;
    let ntuples = (tc & 0x0FFF) as usize;
    let mut serial = u16_at(gd, 2)? as usize;
    let n = points.len();
    let shared_points = if tc & 0x8000 != 0 { read_points(gd, &mut serial, n)? } else { None };
    let mut out = vec![(0.0f32, 0.0f32); n];
    let mut hp = 4usize;
    let mut peak = vec![0.0f32; axes];
    let mut start = vec![0.0f32; axes];
    let mut end = vec![0.0f32; axes];
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    for _ in 0..ntuples {
        let size = u16_at(gd, hp)? as usize;
        let idx = u16_at(gd, hp + 2)?;
        hp += 4;
        if idx & 0x8000 != 0 {
            for (a, pk) in peak.iter_mut().enumerate() {
                *pk = f2dot14_at(gd, hp + a * 2)?;
            }
            hp += axes * 2;
        } else {
            let ti = (idx & 0x0FFF) as usize;
            if ti >= shared_count {
                return None;
            }
            for (a, pk) in peak.iter_mut().enumerate() {
                *pk = f2dot14_at(gvar, shared_off + (ti * axes + a) * 2)?;
            }
        }
        let inter = idx & 0x4000 != 0;
        if inter {
            for a in 0..axes {
                start[a] = f2dot14_at(gd, hp + a * 2)?;
                end[a] = f2dot14_at(gd, hp + axes * 2 + a * 2)?;
            }
            hp += axes * 4;
        }
        let this_serial = serial;
        serial += size;
        // Escalar de la tupla.
        let mut scalar = 1.0f32;
        for a in 0..axes {
            let pk = peak[a];
            if pk == 0.0 {
                continue;
            }
            let c = coords[a];
            if c == 0.0 {
                scalar = 0.0;
                break;
            }
            let (s, e) = if inter { (start[a], end[a]) } else { (pk.min(0.0), pk.max(0.0)) };
            if inter && (s > pk || pk > e || (s < 0.0 && e > 0.0)) {
                continue;
            }
            if c < s || c > e {
                scalar = 0.0;
                break;
            }
            if c == pk {
                continue;
            }
            scalar *= if c < pk { (c - s) / (pk - s) } else { (e - c) / (e - pk) };
        }
        if scalar == 0.0 {
            continue;
        }
        let mut p = this_serial;
        let pts = if idx & 0x2000 != 0 { read_points(gd, &mut p, n)? } else { shared_points.clone() };
        let count = pts.as_ref().map(|v| v.len()).unwrap_or(n);
        read_deltas(gd, &mut p, count, &mut xs)?;
        read_deltas(gd, &mut p, count, &mut ys)?;
        match pts {
            None => {
                for i in 0..n {
                    out[i].0 += xs[i] * scalar;
                    out[i].1 += ys[i] * scalar;
                }
            }
            Some(list) => {
                let mut touched = vec![false; n];
                let mut dx = vec![0.0f32; n];
                let mut dy = vec![0.0f32; n];
                for (k, &pi) in list.iter().enumerate() {
                    let pi = pi as usize;
                    if pi < n {
                        touched[pi] = true;
                        dx[pi] = xs[k];
                        dy[pi] = ys[k];
                    }
                }
                if !ends.is_empty() {
                    iup(points, ends, &touched, &mut dx, &mut dy);
                }
                for i in 0..n {
                    out[i].0 += dx[i] * scalar;
                    out[i].1 += dy[i] * scalar;
                }
            }
        }
    }
    Some(out)
}

/// Interpolacion de puntos no tocados (IUP) contorno a contorno.
fn iup(points: &[(f32, f32)], ends: &[u16], touched: &[bool], dx: &mut [f32], dy: &mut [f32]) {
    let mut start = 0usize;
    for &e in ends {
        let end = e as usize;
        if end >= points.len() || end < start {
            return;
        }
        let idx: Vec<usize> = (start..=end).filter(|&i| touched[i]).collect();
        if idx.is_empty() {
            start = end + 1;
            continue;
        }
        if idx.len() == 1 {
            let (x, y) = (dx[idx[0]], dy[idx[0]]);
            for i in start..=end {
                if !touched[i] {
                    dx[i] = x;
                    dy[i] = y;
                }
            }
            start = end + 1;
            continue;
        }
        for k in 0..idx.len() {
            let a = idx[k];
            let b = idx[(k + 1) % idx.len()];
            // Puntos entre a y b (circularmente).
            let mut i = if a == end { start } else { a + 1 };
            let mut guard = 0;
            while i != b && guard <= end - start {
                guard += 1;
                for axis in 0..2 {
                    let (pa, pb, pi) = if axis == 0 { (points[a].0, points[b].0, points[i].0) } else { (points[a].1, points[b].1, points[i].1) };
                    let (da, db) = if axis == 0 { (dx[a], dx[b]) } else { (dy[a], dy[b]) };
                    let v = if pa == pb {
                        if da == db { da } else { 0.0 }
                    } else {
                        let (lo_p, lo_d, hi_p, hi_d) = if pa < pb { (pa, da, pb, db) } else { (pb, db, pa, da) };
                        if pi <= lo_p {
                            lo_d
                        } else if pi >= hi_p {
                            hi_d
                        } else {
                            lo_d + (pi - lo_p) / (hi_p - lo_p) * (hi_d - lo_d)
                        }
                    };
                    if axis == 0 { dx[i] = v } else { dy[i] = v }
                }
                i = if i == end { start } else { i + 1 };
            }
        }
        start = end + 1;
    }
}
