//! Contornos TrueType (glyf/loca), compuestos y variaciones gvar.

use super::reader::*;
use super::{Font, OutlineSink, var};

/// Profundidad maxima de glifos compuestos.
const MAX_DEPTH: u32 = 8;
/// Maximo de puntos por glifo (tras componer).
const MAX_POINTS: usize = 1 << 16;
/// Maximo de componentes por glifo compuesto.
const MAX_COMPONENTS: usize = 1024;

#[derive(Default)]
pub(crate) struct Points {
    pub pts: Vec<(f32, f32)>,
    pub on: Vec<bool>,
    pub ends: Vec<u16>,
}

fn glyph_data(font: &Font, gid: u16) -> Option<&[u8]> {
    let loca = font.t(b"loca")?;
    let glyf = font.t(b"glyf")?;
    let i = gid as usize;
    let (a, b) = if font.loca_long {
        (u32_at(loca, i * 4)? as usize, u32_at(loca, i * 4 + 4)? as usize)
    } else {
        (u16_at(loca, i * 2)? as usize * 2, u16_at(loca, i * 2 + 2)? as usize * 2)
    };
    if b < a {
        return None;
    }
    if b == a {
        return Some(&[]);
    }
    slice(glyf, a, b - a)
}

fn phantoms(font: &Font, gid: u16, x_min: f32) -> [(f32, f32); 4] {
    let (adv, lsb) = font.hmtx(gid);
    let x0 = x_min - lsb as f32;
    [(x0, 0.0), (x0 + adv as f32, 0.0), (0.0, 0.0), (0.0, 0.0)]
}

/// Carga los puntos (ya variados) de un glifo; devuelve sus puntos fantasma.
pub(crate) fn load(font: &Font, gid: u16, depth: u32, out: &mut Points) -> Option<[(f32, f32); 4]> {
    if depth > MAX_DEPTH || gid >= font.num_glyphs {
        return None;
    }
    let g = glyph_data(font, gid)?;
    let gvar = if font.has_coords() { font.t(b"gvar") } else { None };
    if g.is_empty() {
        let mut ph = phantoms(font, gid, 0.0);
        if let Some(gv) = gvar
            && let Some(d) = var::gvar_deltas(gv, gid, font.coords(), &ph, &[])
        {
            for (p, dd) in ph.iter_mut().zip(d) {
                p.0 += dd.0;
                p.1 += dd.1;
            }
        }
        return Some(ph);
    }
    let nc = i16_at(g, 0)?;
    let x_min = i16_at(g, 2)? as f32;
    if nc >= 0 {
        let nc = nc as usize;
        let base = out.pts.len();
        let mut ends = Vec::with_capacity(nc);
        let mut last: i32 = -1;
        for i in 0..nc {
            let e = u16_at(g, 10 + i * 2)? as i32;
            if e < last {
                return None;
            }
            last = e;
            ends.push(e as u16);
        }
        let npts = (last + 1) as usize;
        if base + npts > MAX_POINTS {
            return None;
        }
        let ilen = u16_at(g, 10 + nc * 2)? as usize;
        let mut p = 12 + nc * 2 + ilen;
        let mut flags = Vec::with_capacity(npts);
        while flags.len() < npts {
            let f = u8_at(g, p)?;
            p += 1;
            flags.push(f);
            if f & 8 != 0 {
                let r = u8_at(g, p)?;
                p += 1;
                for _ in 0..r {
                    if flags.len() >= npts {
                        break;
                    }
                    flags.push(f);
                }
            }
        }
        let mut xs = Vec::with_capacity(npts);
        let mut v = 0i32;
        for &f in &flags {
            if f & 2 != 0 {
                let d = u8_at(g, p)? as i32;
                p += 1;
                v += if f & 16 != 0 { d } else { -d };
            } else if f & 16 == 0 {
                v += i16_at(g, p)? as i32;
                p += 2;
            }
            xs.push(v as f32);
        }
        v = 0;
        let mut local: Vec<(f32, f32)> = Vec::with_capacity(npts + 4);
        for (i, &f) in flags.iter().enumerate() {
            if f & 4 != 0 {
                let d = u8_at(g, p)? as i32;
                p += 1;
                v += if f & 32 != 0 { d } else { -d };
            } else if f & 32 == 0 {
                v += i16_at(g, p)? as i32;
                p += 2;
            }
            local.push((xs[i], v as f32));
        }
        let ph = phantoms(font, gid, x_min);
        local.extend_from_slice(&ph);
        if let Some(gv) = gvar
            && let Some(d) = var::gvar_deltas(gv, gid, font.coords(), &local, &ends)
        {
            for (p, dd) in local.iter_mut().zip(d) {
                p.0 += dd.0;
                p.1 += dd.1;
            }
        }
        let ph = [local[npts], local[npts + 1], local[npts + 2], local[npts + 3]];
        out.pts.extend_from_slice(&local[..npts]);
        out.on.extend(flags.iter().map(|f| f & 1 != 0));
        out.ends.extend(ends.iter().map(|e| (*e as usize + base) as u16));
        return Some(ph);
    }
    // Compuesto.
    struct Comp {
        gid: u16,
        flags: u16,
        a1: i32,
        a2: i32,
        m: [f32; 4],
    }
    let mut comps = Vec::new();
    let mut p = 10;
    loop {
        let flags = u16_at(g, p)?;
        let cg = u16_at(g, p + 2)?;
        p += 4;
        let (a1, a2) = if flags & 1 != 0 {
            let r = (i16_at(g, p)? as i32, i16_at(g, p + 2)? as i32);
            p += 4;
            r
        } else if flags & 2 != 0 {
            let r = (u8_at(g, p)? as i8 as i32, u8_at(g, p + 1)? as i8 as i32);
            p += 2;
            r
        } else {
            let r = (u8_at(g, p)? as i32, u8_at(g, p + 1)? as i32);
            p += 2;
            r
        };
        let mut m = [1.0, 0.0, 0.0, 1.0];
        if flags & 8 != 0 {
            let s = f2dot14_at(g, p)?;
            m = [s, 0.0, 0.0, s];
            p += 2;
        } else if flags & 0x40 != 0 {
            m = [f2dot14_at(g, p)?, 0.0, 0.0, f2dot14_at(g, p + 2)?];
            p += 4;
        } else if flags & 0x80 != 0 {
            m = [f2dot14_at(g, p)?, f2dot14_at(g, p + 2)?, f2dot14_at(g, p + 4)?, f2dot14_at(g, p + 6)?];
            p += 8;
        }
        comps.push(Comp { gid: cg, flags, a1, a2, m });
        if comps.len() > MAX_COMPONENTS {
            return None;
        }
        if flags & 0x20 == 0 {
            break;
        }
    }
    // Deltas de los desplazamientos de componentes.
    let mut offs: Vec<(f32, f32)> = comps.iter().map(|c| if c.flags & 2 != 0 { (c.a1 as f32, c.a2 as f32) } else { (0.0, 0.0) }).collect();
    let mut ph = phantoms(font, gid, x_min);
    if let Some(gv) = gvar {
        let mut all = offs.clone();
        all.extend_from_slice(&ph);
        if let Some(d) = var::gvar_deltas(gv, gid, font.coords(), &all, &[]) {
            for (i, dd) in d.iter().enumerate() {
                if i < offs.len() {
                    if comps[i].flags & 2 != 0 {
                        offs[i].0 += dd.0;
                        offs[i].1 += dd.1;
                    }
                } else {
                    ph[i - offs.len()].0 += dd.0;
                    ph[i - offs.len()].1 += dd.1;
                }
            }
        }
    }
    for (ci, c) in comps.iter().enumerate() {
        let mut sub = Points::default();
        let cph = load(font, c.gid, depth + 1, &mut sub)?;
        if out.pts.len() + sub.pts.len() > MAX_POINTS {
            return None;
        }
        let [a, b, cc, d] = c.m;
        for pt in sub.pts.iter_mut() {
            let (x, y) = *pt;
            *pt = (a * x + cc * y, b * x + d * y);
        }
        let (dx, dy) = if c.flags & 2 != 0 {
            let (mut ox, mut oy) = offs[ci];
            // SCALED_COMPONENT_OFFSET (0x800) aplica la matriz al desplazamiento.
            if c.flags & 0x800 != 0 {
                let (x, y) = (ox, oy);
                ox = a * x + cc * y;
                oy = b * x + d * y;
            }
            if c.flags & 4 != 0 {
                ox = ox.round();
                oy = oy.round();
            }
            (ox, oy)
        } else {
            // Coincidencia de puntos: el punto a1 del padre con el a2 del hijo.
            let pp = out.pts.get(c.a1 as usize).copied()?;
            let cp = sub.pts.get(c.a2 as usize).copied()?;
            (pp.0 - cp.0, pp.1 - cp.1)
        };
        let base = out.pts.len();
        out.pts.extend(sub.pts.iter().map(|&(x, y)| (x + dx, y + dy)));
        out.on.extend_from_slice(&sub.on);
        for e in sub.ends {
            let v = e as usize + base;
            if v > u16::MAX as usize {
                return None;
            }
            out.ends.push(v as u16);
        }
        if c.flags & 0x200 != 0 {
            ph = [(cph[0].0 + dx, cph[0].1), (cph[1].0 + dx, cph[1].1), cph[2], cph[3]];
        }
    }
    Some(ph)
}

pub(crate) fn phantom_points(font: &Font, gid: u16) -> Option<[(f32, f32); 4]> {
    let mut pts = Points::default();
    load(font, gid, 0, &mut pts)
}

/// Emite los contornos cuadraticos.
pub(crate) fn outline(font: &Font, gid: u16, sink: &mut dyn OutlineSink) -> bool {
    let mut p = Points::default();
    if load(font, gid, 0, &mut p).is_none() {
        return false;
    }
    emit(&p, sink);
    true
}

pub(crate) fn emit(p: &Points, sink: &mut dyn OutlineSink) {
    let mut start = 0usize;
    for &e in &p.ends {
        let end = e as usize;
        if end >= p.pts.len() || end < start {
            break;
        }
        let n = end - start + 1;
        let pt = |i: usize| p.pts[start + i % n];
        let on = |i: usize| p.on[start + i % n];
        if n < 2 {
            start = end + 1;
            continue;
        }
        // Punto inicial: el primero sobre la curva o el punto medio.
        let (first, sx, sy) = match (0..n).find(|&i| on(i)) {
            Some(i) => (i, pt(i).0, pt(i).1),
            None => {
                let a = pt(0);
                let b = pt(1);
                (0, (a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)
            }
        };
        sink.move_to(sx, sy);
        let mut ctrl: Option<(f32, f32)> = None;
        for k in 1..=n {
            let i = (first + k) % n;
            let q = pt(i);
            let is_on = on(i);
            if is_on {
                match ctrl.take() {
                    Some(c) => sink.quad_to(c.0, c.1, q.0, q.1),
                    None => sink.line_to(q.0, q.1),
                }
            } else {
                if let Some(c) = ctrl {
                    let m = ((c.0 + q.0) / 2.0, (c.1 + q.1) / 2.0);
                    sink.quad_to(c.0, c.1, m.0, m.1);
                }
                ctrl = Some(q);
            }
        }
        if let Some(c) = ctrl {
            sink.quad_to(c.0, c.1, sx, sy);
        }
        sink.close();
        start = end + 1;
    }
}
