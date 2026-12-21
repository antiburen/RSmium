//! Decodificador Brotli (RFC 7932) reanudable. Las cabeceras de meta-bloque y cada
//! comando son unidades atomicas: si falta entrada se restauran el lector de bits,
//! el estado del bloque y la salida al punto de control anterior.

use crate::Error;
use crate::bits::Bits;
use crate::brotli_tables::{LUT0, LUT1, LUT2, TRANSFORMS};
use crate::huff::{HEADER_WORK, Huff, add_work};
use crate::window::Window;

static DICT: &[u8; 122784] = include_bytes!("brotli_dict.bin");
const NDBITS: [u8; 25] = [0, 0, 0, 0, 10, 10, 11, 11, 10, 10, 10, 10, 10, 9, 9, 8, 7, 7, 8, 7, 7, 6, 6, 5, 5];
const FLUSH_AT: usize = 1 << 18;

const BC_BASE: [u32; 26] = [1, 5, 9, 13, 17, 25, 33, 41, 49, 65, 81, 97, 113, 145, 177, 209, 241, 305, 369, 497, 753, 1265, 2289, 4337, 8433, 16625];
const BC_EXTRA: [u8; 26] = [2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 6, 6, 7, 8, 9, 10, 11, 12, 13, 24];
const INS_BASE: [u32; 24] = [0, 1, 2, 3, 4, 5, 6, 8, 10, 14, 18, 26, 34, 50, 66, 98, 130, 194, 322, 578, 1090, 2114, 6210, 22594];
const INS_EXTRA: [u8; 24] = [0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 7, 8, 9, 10, 12, 14, 24];
const COPY_BASE: [u32; 24] = [2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 14, 18, 22, 30, 38, 54, 70, 102, 134, 198, 326, 582, 1094, 2118];
const COPY_EXTRA: [u8; 24] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 7, 8, 9, 10, 24];
// Por celda (cmd >> 6): grupo de insercion y de copia.
const CELL_INS: [u8; 11] = [0, 0, 0, 0, 8, 8, 0, 16, 8, 16, 16];
const CELL_COPY: [u8; 11] = [0, 8, 0, 8, 0, 8, 16, 0, 16, 8, 16];
const CL_ORDER: [usize; 18] = [1, 2, 3, 4, 0, 5, 17, 6, 16, 7, 8, 9, 10, 11, 12, 13, 14, 15];
const CL_PFX_LEN: [u8; 16] = [2, 2, 2, 3, 2, 2, 2, 4, 2, 2, 2, 3, 2, 2, 2, 4];
const CL_PFX_VAL: [u8; 16] = [0, 4, 3, 2, 0, 4, 3, 1, 0, 4, 3, 2, 0, 4, 3, 5];

#[derive(Clone, Copy)]
struct Cur {
    remaining: u32,
    bt: [u32; 3],
    btp: [u32; 3],
    bc: [u32; 3],
    rb: [u32; 4],
}

struct Meta {
    cur: Cur,
    nbl: [u32; 3],
    bt_tree: [Option<Huff>; 3],
    bc_tree: [Option<Huff>; 3],
    modes: Vec<u8>,
    lit_map: Vec<u8>,
    dist_map: Vec<u8>,
    lit: Vec<Huff>,
    cmd: Vec<Huff>,
    dist: Vec<Huff>,
    npostfix: u32,
    ndirect: u32,
}

enum Ph {
    Stream,
    MetaHeader,
    Uncompressed(usize),
    Metadata(usize),
    Commands,
    Done,
}

pub(crate) struct State {
    ph: Ph,
    last: bool,
    window: u64,
    rb: [u32; 4],
    meta: Option<Meta>,
}

enum Hdr {
    End,
    Uncompressed(usize),
    Metadata(usize),
    Compressed(Box<Meta>),
}

impl State {
    pub fn new() -> State {
        State { ph: Ph::Stream, last: false, window: 0, rb: [16, 15, 11, 4], meta: None }
    }

    pub fn run(&mut self, br: &mut Bits, win: &mut Window, out: &mut Vec<u8>, max: u64) -> Result<(), Error> {
        loop {
            match self.ph {
                Ph::Done => return Ok(()),
                Ph::Stream => {
                    let cp = *br;
                    match read_wbits(br) {
                        Ok(w) => {
                            self.window = (1u64 << w) - 16;
                            win.set_keep(self.window as usize);
                            self.ph = Ph::MetaHeader;
                        }
                        Err(e) => return Err(restore(e, br, cp)),
                    }
                }
                Ph::MetaHeader => {
                    let cp = *br;
                    match read_meta_header(br, &mut self.last) {
                        Ok(Hdr::End) => self.ph = Ph::Done,
                        Ok(Hdr::Uncompressed(n)) => self.ph = Ph::Uncompressed(n),
                        Ok(Hdr::Metadata(n)) => self.ph = Ph::Metadata(n),
                        Ok(Hdr::Compressed(mut m)) => {
                            m.cur.rb = self.rb;
                            self.meta = Some(*m);
                            self.ph = Ph::Commands;
                        }
                        Err(e) => return Err(restore(e, br, cp)),
                    }
                }
                Ph::Uncompressed(rem) | Ph::Metadata(rem) => {
                    let keep_out = matches!(self.ph, Ph::Uncompressed(_));
                    let rest = br.rest_bytes();
                    let n = rest.len().min(rem);
                    if keep_out {
                        if win.total() + n as u64 > max {
                            return Err(Error::OutputLimit);
                        }
                        win.buf.extend_from_slice(&rest[..n]);
                        if win.pending() >= FLUSH_AT {
                            win.flush(out);
                        }
                    }
                    br.skip_bytes(n);
                    if n < rem {
                        self.ph = if keep_out { Ph::Uncompressed(rem - n) } else { Ph::Metadata(rem - n) };
                        return Err(Error::Truncated);
                    }
                    self.ph = if self.last { Ph::Done } else { Ph::MetaHeader };
                }
                Ph::Commands => {
                    let Some(meta) = self.meta.as_mut() else {
                        return Err(Error::Corrupt("estado"));
                    };
                    let r = commands(meta, br, win, out, max, self.window);
                    self.rb = meta.cur.rb;
                    r?;
                    self.meta = None;
                    self.ph = if self.last { Ph::Done } else { Ph::MetaHeader };
                }
            }
        }
    }
}

fn restore<'a>(e: Error, br: &mut Bits<'a>, cp: Bits<'a>) -> Error {
    if e == Error::Truncated {
        *br = cp;
    }
    e
}

fn read_wbits(br: &mut Bits) -> Result<u32, Error> {
    if br.take(1)? == 0 {
        return Ok(16);
    }
    let n = br.take(3)?;
    if n != 0 {
        return Ok(17 + n);
    }
    let m = br.take(3)?;
    match m {
        0 => Ok(17),
        1 => Err(Error::Unsupported("ventana grande de brotli")),
        _ => Ok(8 + m),
    }
}

fn read_meta_header(br: &mut Bits, last_out: &mut bool) -> Result<Hdr, Error> {
    // Un meta-bloque de metadatos vacio no produce nada, pero cuesta leerlo.
    add_work(HEADER_WORK);
    let last = br.take(1)? == 1;
    *last_out = last;
    if last && br.take(1)? == 1 {
        return Ok(Hdr::End);
    }
    let mn = br.take(2)?;
    if mn == 3 {
        if br.take(1)? != 0 {
            return Err(Error::Corrupt("bit reservado"));
        }
        let nb = br.take(2)?;
        let mut len = 0usize;
        for i in 0..nb {
            let b = br.take(8)? as usize;
            if i == nb - 1 && nb > 1 && b == 0 {
                return Err(Error::Corrupt("MSKIPLEN"));
            }
            len |= b << (8 * i);
        }
        if nb > 0 {
            len += 1;
        }
        if br.align() != 0 {
            return Err(Error::Corrupt("relleno de metadatos"));
        }
        return Ok(Hdr::Metadata(len));
    }
    let nibbles = 4 + mn;
    let mut mlen = 0u32;
    for i in 0..nibbles {
        let v = br.take(4)?;
        if i == nibbles - 1 && nibbles > 4 && v == 0 {
            return Err(Error::Corrupt("MLEN"));
        }
        mlen |= v << (4 * i);
    }
    mlen += 1;
    if !last && br.take(1)? == 1 {
        if br.align() != 0 {
            return Err(Error::Corrupt("relleno sin comprimir"));
        }
        return Ok(Hdr::Uncompressed(mlen as usize));
    }
    read_compressed_header(br, mlen).map(|m| Hdr::Compressed(Box::new(m)))
}

fn read_varlen(br: &mut Bits) -> Result<u32, Error> {
    if br.take(1)? == 0 {
        return Ok(1);
    }
    let n = br.take(3)?;
    if n == 0 {
        return Ok(2);
    }
    Ok((1 << n) + 1 + br.take(n)?)
}

fn read_compressed_header(br: &mut Bits, mlen: u32) -> Result<Meta, Error> {
    let mut nbl = [1u32; 3];
    let mut bt_tree: [Option<Huff>; 3] = [None, None, None];
    let mut bc_tree: [Option<Huff>; 3] = [None, None, None];
    let mut bc = [u32::MAX; 3];
    for c in 0..3 {
        nbl[c] = read_varlen(br)?;
        if nbl[c] >= 2 {
            bt_tree[c] = Some(read_prefix(br, nbl[c] as usize + 2)?);
            let t = read_prefix(br, 26)?;
            br.refill();
            let s = t.decode(br)? as usize;
            bc[c] = BC_BASE[s] + br.take(BC_EXTRA[s] as u32)?;
            bc_tree[c] = Some(t);
        }
    }
    let npostfix = br.take(2)?;
    let ndirect = br.take(4)? << npostfix;
    // Modos y mapas de contexto (leidos o a cero) de cada tipo de bloque.
    add_work(nbl[0] as usize * 65 + nbl[2] as usize * 4);
    let mut modes = Vec::with_capacity(nbl[0] as usize);
    for _ in 0..nbl[0] {
        modes.push(br.take(2)? as u8);
    }
    let ntl = read_varlen(br)? as usize;
    let lit_map = if ntl >= 2 { read_context_map(br, 64 * nbl[0] as usize, ntl)? } else { vec![0; 64 * nbl[0] as usize] };
    let ntd = read_varlen(br)? as usize;
    let dist_map = if ntd >= 2 { read_context_map(br, 4 * nbl[2] as usize, ntd)? } else { vec![0; 4 * nbl[2] as usize] };
    let mut lit = Vec::with_capacity(ntl);
    for _ in 0..ntl {
        lit.push(read_prefix(br, 256)?);
    }
    let mut cmd = Vec::with_capacity(nbl[1] as usize);
    for _ in 0..nbl[1] {
        cmd.push(read_prefix(br, 704)?);
    }
    let dalpha = 16 + ndirect as usize + (48usize << npostfix);
    let mut dist = Vec::with_capacity(ntd);
    for _ in 0..ntd {
        dist.push(read_prefix(br, dalpha)?);
    }
    Ok(Meta {
        cur: Cur { remaining: mlen, bt: [0; 3], btp: [1; 3], bc, rb: [16, 15, 11, 4] },
        nbl,
        bt_tree,
        bc_tree,
        modes,
        lit_map,
        dist_map,
        lit,
        cmd,
        dist,
        npostfix,
        ndirect,
    })
}

fn read_context_map(br: &mut Bits, size: usize, ntrees: usize) -> Result<Vec<u8>, Error> {
    let rle = if br.take(1)? == 1 { br.take(4)? + 1 } else { 0 };
    let h = read_prefix(br, ntrees + rle as usize)?;
    let mut map: Vec<u8> = Vec::with_capacity(size);
    while map.len() < size {
        br.refill();
        let s = h.decode(br)?;
        if s == 0 {
            map.push(0);
        } else if s <= rle {
            let n = (1usize << s) + br.take_filled(s)? as usize;
            if map.len() + n > size {
                return Err(Error::Corrupt("mapa de contexto"));
            }
            map.resize(map.len() + n, 0);
        } else {
            map.push((s - rle) as u8);
        }
    }
    add_work(size);
    if br.take(1)? == 1 {
        // Cada entrada mueve hasta 255 bytes (medido: unos 10 ns una de 255).
        add_work(size + map.iter().map(|&v| v as usize).sum::<usize>() / 64);
        let mut mtf: [u8; 256] = std::array::from_fn(|i| i as u8);
        for v in map.iter_mut() {
            let idx = *v as usize;
            let val = mtf[idx];
            *v = val;
            mtf.copy_within(0..idx, 1);
            mtf[0] = val;
        }
    }
    Ok(map)
}

fn read_prefix(br: &mut Bits, alpha: usize) -> Result<Huff, Error> {
    add_work(HEADER_WORK);
    let root = if alpha > 300 { 10 } else { 8 };
    let hskip = br.take(2)? as usize;
    if hskip == 1 {
        let nsym = br.take(2)? as usize + 1;
        let abits = (usize::BITS - (alpha - 1).leading_zeros()).max(1);
        let mut syms = [0usize; 4];
        for i in 0..nsym {
            let s = br.take(abits)? as usize;
            if s >= alpha {
                return Err(Error::Corrupt("simbolo fuera de alfabeto"));
            }
            if syms[..i].contains(&s) {
                return Err(Error::Corrupt("simbolo repetido"));
            }
            syms[i] = s;
        }
        if nsym == 1 {
            return Ok(Huff::single(syms[0] as u32));
        }
        let mut lens = vec![0u8; alpha];
        match nsym {
            2 => {
                lens[syms[0]] = 1;
                lens[syms[1]] = 1;
            }
            3 => {
                lens[syms[0]] = 1;
                lens[syms[1]] = 2;
                lens[syms[2]] = 2;
            }
            _ => {
                if br.take(1)? == 0 {
                    for &s in &syms {
                        lens[s] = 2;
                    }
                } else {
                    lens[syms[0]] = 1;
                    lens[syms[1]] = 2;
                    lens[syms[2]] = 3;
                    lens[syms[3]] = 3;
                }
            }
        }
        return Huff::build(&lens, root, true);
    }
    let mut cl = [0u8; 18];
    let mut space = 32i32;
    let mut num = 0;
    for &o in CL_ORDER.iter().skip(hskip) {
        br.refill();
        let idx = (br.peek() & 15) as usize;
        br.consume(CL_PFX_LEN[idx] as u32)?;
        let v = CL_PFX_VAL[idx];
        cl[o] = v;
        if v != 0 {
            space -= 32 >> v;
            num += 1;
            if space <= 0 {
                break;
            }
        }
    }
    if num != 1 && space != 0 {
        return Err(Error::Corrupt("codigos de longitud"));
    }
    let clh = if num == 1 { Huff::single(cl.iter().position(|&x| x != 0).unwrap_or(0) as u32) } else { Huff::build(&cl, 8, true)? };
    let mut lens = vec![0u8; alpha];
    let (mut sym, mut prev, mut rep, mut rep_len) = (0usize, 8u8, 0usize, 0u8);
    let mut space = 32768i32;
    while sym < alpha && space > 0 {
        br.refill();
        let c = clh.decode(br)?;
        if c < 16 {
            rep = 0;
            if c != 0 {
                lens[sym] = c as u8;
                prev = c as u8;
                space -= 32768 >> c;
            }
            sym += 1;
        } else {
            let extra = if c == 16 { 2 } else { 3 };
            let delta = br.take_filled(extra)? as usize;
            let new_len = if c == 16 { prev } else { 0 };
            if rep_len != new_len {
                rep = 0;
                rep_len = new_len;
            }
            let old = rep;
            if rep > 0 {
                rep = (rep - 2) << extra;
            }
            rep += delta + 3;
            let d = rep - old;
            if sym + d > alpha {
                return Err(Error::Corrupt("repeticion de longitudes"));
            }
            if rep_len != 0 {
                lens[sym..sym + d].fill(rep_len);
                space -= (d as i32) << (15 - rep_len);
            }
            sym += d;
        }
    }
    if space != 0 {
        return Err(Error::Corrupt("codigo incompleto"));
    }
    Huff::build(&lens, root, true)
}

fn switch_block(m: &mut Meta, br: &mut Bits, cat: usize) -> Result<(), Error> {
    let (Some(tt), Some(ct)) = (m.bt_tree[cat].as_ref(), m.bc_tree[cat].as_ref()) else {
        return Err(Error::Corrupt("cambio de bloque"));
    };
    br.refill();
    let t = tt.decode(br)?;
    let c = ct.decode(br)? as usize;
    let cnt = BC_BASE[c] + br.take(BC_EXTRA[c] as u32)?;
    let cur = &mut m.cur;
    let mut nt = match t {
        0 => cur.btp[cat],
        1 => cur.bt[cat] + 1,
        _ => t - 2,
    };
    if nt >= m.nbl[cat] {
        nt -= m.nbl[cat];
    }
    cur.btp[cat] = cur.bt[cat];
    cur.bt[cat] = nt;
    cur.bc[cat] = cnt;
    Ok(())
}

fn commands(m: &mut Meta, br: &mut Bits, win: &mut Window, out: &mut Vec<u8>, max: u64, window: u64) -> Result<(), Error> {
    while m.cur.remaining > 0 {
        if win.pending() >= FLUSH_AT {
            win.flush(out);
        }
        let cp = m.cur;
        let cp_br = *br;
        let cp_len = win.buf.len();
        if let Err(e) = command(m, br, win, max, window) {
            if e == Error::Truncated {
                m.cur = cp;
                *br = cp_br;
                win.buf.truncate(cp_len);
            }
            return Err(e);
        }
    }
    Ok(())
}

fn command(m: &mut Meta, br: &mut Bits, win: &mut Window, max: u64, window: u64) -> Result<(), Error> {
    br.refill();
    if m.cur.bc[1] == 0 {
        switch_block(m, br, 1)?;
    }
    m.cur.bc[1] -= 1;
    let cmd = m.cmd[m.cur.bt[1] as usize].decode(br)? as usize;
    let cell = cmd >> 6;
    let ic = CELL_INS[cell] as usize + ((cmd >> 3) & 7);
    let cc = CELL_COPY[cell] as usize + (cmd & 7);
    let ins = INS_BASE[ic] + br.take(INS_EXTRA[ic] as u32)?;
    let copy = COPY_BASE[cc] + br.take(COPY_EXTRA[cc] as u32)?;
    if ins > m.cur.remaining {
        return Err(Error::Corrupt("insercion excede el meta-bloque"));
    }
    if win.total() + ins as u64 > max {
        return Err(Error::OutputLimit);
    }
    win.buf.reserve(ins as usize);
    for _ in 0..ins {
        br.refill();
        if m.cur.bc[0] == 0 {
            switch_block(m, br, 0)?;
        }
        m.cur.bc[0] -= 1;
        let n = win.buf.len();
        let p1 = if n >= 1 { win.buf[n - 1] as usize } else { 0 };
        let p2 = if n >= 2 { win.buf[n - 2] as usize } else { 0 };
        let bt = m.cur.bt[0] as usize;
        let ctx = match m.modes[bt] {
            0 => p1 & 63,
            1 => p1 >> 2,
            2 => (LUT0[p1] | LUT1[p2]) as usize,
            _ => ((LUT2[p1] << 3) | LUT2[p2]) as usize,
        };
        let tree = m.lit_map[bt * 64 + ctx] as usize;
        let b = m.lit[tree].decode(br)?;
        win.buf.push(b as u8);
    }
    m.cur.remaining -= ins;
    if m.cur.remaining == 0 {
        return Ok(());
    }
    let dcode = if cmd < 128 {
        0
    } else {
        br.refill();
        if m.cur.bc[2] == 0 {
            switch_block(m, br, 2)?;
        }
        m.cur.bc[2] -= 1;
        let ctx = match copy {
            2 => 0,
            3 => 1,
            4 => 2,
            _ => 3,
        };
        let tree = m.dist_map[m.cur.bt[2] as usize * 4 + ctx] as usize;
        m.dist[tree].decode(br)?
    };
    let rb = m.cur.rb;
    let (dist, push): (i64, bool) = if dcode < 16 {
        let (base, delta): (i64, i64) = match dcode {
            0 => (rb[3] as i64, 0),
            1 => (rb[2] as i64, 0),
            2 => (rb[1] as i64, 0),
            3 => (rb[0] as i64, 0),
            4..=9 => (rb[3] as i64, [-1, 1, -2, 2, -3, 3][(dcode - 4) as usize]),
            _ => (rb[2] as i64, [-1, 1, -2, 2, -3, 3][(dcode - 10) as usize]),
        };
        (base + delta, dcode != 0)
    } else if dcode < 16 + m.ndirect {
        ((dcode - 15) as i64, true)
    } else {
        let dc = dcode - 16 - m.ndirect;
        let nb = 1 + (dc >> (m.npostfix + 1));
        let h = dc >> m.npostfix;
        let l = dc & ((1 << m.npostfix) - 1);
        let off = ((2 + (h & 1)) << nb) - 4;
        let extra = br.take(nb)?;
        ((((off + extra) as i64) << m.npostfix) + l as i64 + m.ndirect as i64 + 1, true)
    };
    if dist <= 0 {
        return Err(Error::Corrupt("distancia no positiva"));
    }
    let max_dist = window.min(win.total()) as i64;
    if dist <= max_dist {
        if copy > m.cur.remaining {
            return Err(Error::Corrupt("copia excede el meta-bloque"));
        }
        if win.total() + copy as u64 > max {
            return Err(Error::OutputLimit);
        }
        win.copy(dist as usize, copy as usize);
        m.cur.remaining -= copy;
        if push {
            m.cur.rb = [rb[1], rb[2], rb[3], dist as u32];
        }
    } else {
        if !(4..=24).contains(&copy) {
            return Err(Error::Corrupt("longitud de diccionario"));
        }
        let word_id = (dist - max_dist - 1) as u64;
        let sh = NDBITS[copy as usize] as u32;
        let idx = (word_id & ((1u64 << sh) - 1)) as usize;
        let ti = (word_id >> sh) as usize;
        if ti >= TRANSFORMS.len() {
            return Err(Error::Corrupt("transformacion de diccionario"));
        }
        let mut off = 0usize;
        for l in 4..copy as usize {
            off += l << NDBITS[l];
        }
        off += idx * copy as usize;
        let word = &DICT[off..off + copy as usize];
        let start = win.buf.len();
        apply_transform(&mut win.buf, word, ti);
        let added = (win.buf.len() - start) as u32;
        if added > m.cur.remaining {
            return Err(Error::Corrupt("palabra excede el meta-bloque"));
        }
        if win.total() > max {
            return Err(Error::OutputLimit);
        }
        m.cur.remaining -= added;
    }
    Ok(())
}

fn upper_at(b: &mut [u8]) -> usize {
    if b[0] < 0xc0 {
        if b[0].is_ascii_lowercase() {
            b[0] ^= 32;
        }
        1
    } else if b[0] < 0xe0 {
        if b.len() > 1 {
            b[1] ^= 32;
        }
        2
    } else {
        if b.len() > 2 {
            b[2] ^= 5;
        }
        3
    }
}

fn apply_transform(buf: &mut Vec<u8>, word: &[u8], ti: usize) {
    let (prefix, kind, suffix) = TRANSFORMS[ti];
    buf.extend_from_slice(prefix);
    let w = match kind {
        3..=11 => &word[(kind as usize - 2).min(word.len())..],
        12..=20 => &word[..word.len().saturating_sub(kind as usize - 11)],
        _ => word,
    };
    let s = buf.len();
    buf.extend_from_slice(w);
    match kind {
        1 => {
            if !w.is_empty() {
                upper_at(&mut buf[s..]);
            }
        }
        2 => {
            let mut i = 0;
            while i < w.len() {
                i += upper_at(&mut buf[s + i..]);
            }
        }
        _ => {}
    }
    buf.extend_from_slice(suffix);
}
