//! Decodificador Brotli (RFC 7932) reanudable. Las cabeceras de meta-bloque y cada
//! comando son unidades atomicas: si falta entrada se restauran el lector de bits,
//! el estado del bloque y la salida al punto de control anterior.

use crate::Error;
use crate::bits::Bits;
use crate::brotli_tables::{LUT0, LUT1, LUT2, TRANSFORMS};
use crate::huff::{HEADER_WORK, Tree, add_work};
use crate::window::Window;

static DICT: &[u8; 122784] = include_bytes!("brotli_dict.bin");
const NDBITS: [u8; 25] = [0, 0, 0, 0, 10, 10, 11, 11, 10, 10, 10, 10, 10, 9, 9, 8, 7, 7, 8, 7, 7, 6, 6, 5, 5];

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
    /// Tablas de todos los codigos del meta-bloque (ver [`Tree`]).
    ht: Vec<u32>,
    bt_tree: [Option<Tree>; 3],
    bc_tree: [Option<Tree>; 3],
    modes: Vec<u8>,
    lit_map: Vec<u8>,
    /// Por tipo de bloque de literales: el arbol si sus 64 contextos usan el mismo (no hace falta
    /// calcular el contexto), o `u32::MAX`.
    lit_one: Vec<u32>,
    dist_map: Vec<u8>,
    lit: Vec<Tree>,
    cmd: Vec<Tree>,
    dist: Vec<Tree>,
    npostfix: u32,
    ndirect: u32,
    step: Step,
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
    /// Bufer de tablas del meta-bloque anterior (o de un intento de cabecera que pidio mas
    /// entrada), para no reservarlo de nuevo.
    ht: Vec<u32>,
}

enum Hdr {
    End,
    Uncompressed(usize),
    Metadata(usize),
    Compressed(Box<Meta>),
}

/// Bufer de tablas de Huffman que deja un flujo terminado, para el siguiente de este hilo (sin
/// reservar de nuevo). Acotado: uno por hilo y hasta `POOLED_TABLE` entradas (256 KiB).
const POOLED_TABLE: usize = 64 << 10;

thread_local! {
    static TABLES: std::cell::RefCell<Vec<Vec<u32>>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl Drop for State {
    fn drop(&mut self) {
        let mut ht = std::mem::take(&mut self.ht);
        if let Some(m) = self.meta.take() {
            if m.ht.capacity() > ht.capacity() {
                ht = m.ht;
            }
        }
        if ht.capacity() == 0 || ht.capacity() > POOLED_TABLE {
            return;
        }
        // Las tablas se reescriben enteras al construirlas: no hace falta borrar su contenido.
        ht.clear();
        let _ = TABLES.try_with(|t| {
            let mut t = t.borrow_mut();
            if t.is_empty() {
                t.push(ht);
            }
        });
    }
}

impl State {
    pub fn new() -> State {
        let ht = TABLES.with(|t| t.borrow_mut().pop()).unwrap_or_default();
        State { ph: Ph::Stream, last: false, window: 0, rb: [16, 15, 11, 4], meta: None, ht }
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
                    match read_meta_header(br, &mut self.last, &mut self.ht) {
                        Ok(Hdr::End) => self.ph = Ph::Done,
                        Ok(Hdr::Uncompressed(n)) => {
                            win.expect(n);
                            self.ph = Ph::Uncompressed(n);
                        }
                        Ok(Hdr::Metadata(n)) => self.ph = Ph::Metadata(n),
                        Ok(Hdr::Compressed(mut m)) => {
                            win.expect(m.cur.remaining as usize);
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
                    let mut n = rest.len().min(rem);
                    if keep_out {
                        if win.total() + n as u64 > max {
                            return Err(Error::OutputLimit);
                        }
                        // Hasta el fin de la pieza; lo demas en la llamada siguiente.
                        n = n.min(usize::try_from(win.budget()).unwrap_or(usize::MAX));
                        win.extend(&rest[..n], out);
                        if n < rem && win.budget() == 0 {
                            win.paused = true;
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
                    if let Some(m) = self.meta.take() {
                        self.ht = m.ht;
                    }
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

fn read_meta_header(br: &mut Bits, last_out: &mut bool, ht: &mut Vec<u32>) -> Result<Hdr, Error> {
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
    let mut t = std::mem::take(ht);
    t.clear();
    match read_compressed_header(br, mlen, &mut t) {
        Ok(mut m) => {
            m.ht = t;
            Ok(Hdr::Compressed(Box::new(m)))
        }
        Err(e) => {
            *ht = t;
            Err(e)
        }
    }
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

fn read_compressed_header(br: &mut Bits, mlen: u32, ht: &mut Vec<u32>) -> Result<Meta, Error> {
    let mut nbl = [1u32; 3];
    let mut bt_tree: [Option<Tree>; 3] = [None, None, None];
    let mut bc_tree: [Option<Tree>; 3] = [None, None, None];
    let mut bc = [u32::MAX; 3];
    for c in 0..3 {
        nbl[c] = read_varlen(br)?;
        if nbl[c] >= 2 {
            bt_tree[c] = Some(read_prefix(br, nbl[c] as usize + 2, ht)?);
            let t = read_prefix(br, 26, ht)?;
            br.refill();
            let s = t.decode(ht, br)? as usize;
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
    let lit_map = if ntl >= 2 { read_context_map(br, 64 * nbl[0] as usize, ntl, ht)? } else { vec![0; 64 * nbl[0] as usize] };
    let lit_one = lit_map.chunks_exact(64).map(|c| if c.iter().all(|&t| t == c[0]) { c[0] as u32 } else { u32::MAX }).collect();
    let ntd = read_varlen(br)? as usize;
    let dist_map = if ntd >= 2 { read_context_map(br, 4 * nbl[2] as usize, ntd, ht)? } else { vec![0; 4 * nbl[2] as usize] };
    // Las raices de todos los codigos que faltan, mas un poco por subtablas: casi nunca crece.
    let dalpha = 16 + ndirect as usize + (48usize << npostfix);
    let droot = if dalpha > 300 { 1024 } else { 256 };
    ht.reserve(ntl * 320 + nbl[1] as usize * 1280 + ntd * (droot + 64));
    let mut lit = Vec::with_capacity(ntl);
    for _ in 0..ntl {
        lit.push(read_prefix(br, 256, ht)?);
    }
    let mut cmd = Vec::with_capacity(nbl[1] as usize);
    for _ in 0..nbl[1] {
        cmd.push(read_prefix(br, 704, ht)?);
    }
    let mut dist = Vec::with_capacity(ntd);
    for _ in 0..ntd {
        dist.push(read_prefix(br, dalpha, ht)?);
    }
    Ok(Meta {
        cur: Cur { remaining: mlen, bt: [0; 3], btp: [1; 3], bc, rb: [16, 15, 11, 4] },
        nbl,
        ht: Vec::new(),
        bt_tree,
        bc_tree,
        modes,
        lit_map,
        lit_one,
        dist_map,
        lit,
        cmd,
        dist,
        npostfix,
        ndirect,
        step: Step::Start,
    })
}

fn read_context_map(br: &mut Bits, size: usize, ntrees: usize, ht: &mut Vec<u32>) -> Result<Vec<u8>, Error> {
    let rle = if br.take(1)? == 1 { br.take(4)? + 1 } else { 0 };
    // El codigo del mapa solo hace falta aqui: su tabla se quita al acabar.
    let mark = ht.len();
    let h = read_prefix(br, ntrees + rle as usize, ht)?;
    let r = context_map_body(br, size, rle, h, ht);
    ht.truncate(mark);
    r
}

fn context_map_body(br: &mut Bits, size: usize, rle: u32, h: Tree, ht: &[u32]) -> Result<Vec<u8>, Error> {
    let mut map: Vec<u8> = Vec::with_capacity(size);
    while map.len() < size {
        br.refill();
        let s = h.decode(ht, br)?;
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

fn read_prefix(br: &mut Bits, alpha: usize, ht: &mut Vec<u32>) -> Result<Tree, Error> {
    debug_assert!(alpha <= 704);
    add_work(HEADER_WORK);
    // Raiz de 8 bits para todos los alfabetos, como la referencia: menos entradas que llenar por
    // codigo; los de mas de 8 bits van a una subtabla.
    let root = 8;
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
            return Ok(Tree::single(ht, syms[0] as u32));
        }
        let mut lens = [0u8; 704];
        let lens = &mut lens[..alpha];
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
        return Tree::build(ht, lens, root, true);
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
    // El codigo de longitudes es temporal: su tabla se quita antes de escribir la del codigo.
    let mark = ht.len();
    let clh = if num == 1 { Tree::single(ht, cl.iter().position(|&x| x != 0).unwrap_or(0) as u32) } else { Tree::build(ht, &cl, 5, true)? };
    let mut lens = [0u8; 704];
    let lens = &mut lens[..alpha];
    let (mut sym, mut prev, mut rep, mut rep_len) = (0usize, 8u8, 0usize, 0u8);
    let mut space = 32768i32;
    while sym < alpha && space > 0 {
        br.refill();
        let c = match clh.decode(ht, br) {
            Ok(c) => c,
            Err(e) => {
                ht.truncate(mark);
                return Err(e);
            }
        };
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
    ht.truncate(mark);
    if space != 0 {
        return Err(Error::Corrupt("codigo incompleto"));
    }
    Tree::build(ht, lens, root, true)
}

/// Cambio de bloque. Toma y devuelve el lector por valor: asi el de los bucles rapidos no sale de
/// sus registros (solo este camino, poco frecuente, lo pasa por memoria).
#[cold]
#[inline(never)]
fn switch_block(m: &mut Meta, br: &mut Bits, cat: usize) -> Result<(), Error> {
    let (Some(tt), Some(ct)) = (m.bt_tree[cat], m.bc_tree[cat]) else {
        return Err(Error::Corrupt("cambio de bloque"));
    };
    br.refill();
    let t = tt.decode(&m.ht, br)?;
    let c = ct.decode(&m.ht, br)? as usize;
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
    // El cambio puede gastar casi todo el acumulador (dos codigos y 24 bits extra): el simbolo
    // que sigue no debe quedarse sin bits mientras queda entrada.
    br.refill();
    Ok(())
}

/// Entrada que basta para leer una orden o una distancia entera, con sus cambios de bloque.
const SAFE_BYTES: usize = 32;

/// Orden a medias. Cada paso se puede dejar (por falta de entrada o con la pieza de salida
/// llena) y seguir despues sin deshacer lo ya escrito: asi una orden de 16 MiB sale a trozos.
#[derive(Clone, Copy)]
enum Step {
    /// Entre ordenes.
    Start,
    /// Quedan `left` literales; luego la distancia.
    Insert { left: u32, copy: u32, cmd: u32 },
    /// Falta leer la distancia.
    Dist { copy: u32, cmd: u32 },
    /// Quedan `left` bytes de la copia.
    Copy { dist: u32, left: u32 },
}

fn commands(m: &mut Meta, br: &mut Bits, win: &mut Window, out: &mut Vec<u8>, max: u64, window: u64) -> Result<(), Error> {
    loop {
        match m.step {
            Step::Start => {
                if m.cur.remaining == 0 {
                    return Ok(());
                }
                if win.room(out) {
                    return Err(Error::Truncated);
                }
                if br.bytes_left() >= SAFE_BYTES {
                    // Ordenes seguidas con el lector en una copia local (en registros), mientras
                    // sobren entrada y sitio.
                    let mut b = *br;
                    let r = loop {
                        if let Err(e) = fast_command(m, &mut b, win, max, window) {
                            break Err(e);
                        }
                        if m.cur.remaining == 0 || !matches!(m.step, Step::Start) || win.free() == 0 || b.bytes_left() < SAFE_BYTES {
                            break Ok(());
                        }
                    };
                    *br = b;
                    r?;
                    continue;
                }
                // Con entrada de sobra no hace falta punto de control: una orden con sus cambios
                // de bloque lee menos de 32 bytes.
                let safe = br.bytes_left() >= SAFE_BYTES;
                let cp = if safe { None } else { Some((m.cur, *br)) };
                match read_command(m, br) {
                    Ok((ins, copy, cmd)) => {
                        if ins > m.cur.remaining {
                            return Err(Error::Corrupt("insercion excede el meta-bloque"));
                        }
                        if win.total() + ins as u64 > max {
                            return Err(Error::OutputLimit);
                        }
                        m.cur.remaining -= ins;
                        m.step = Step::Insert { left: ins, copy, cmd };
                    }
                    Err(e) => {
                        if let (Error::Truncated, Some((c, b))) = (e, cp) {
                            m.cur = c;
                            *br = b;
                        }
                        return Err(e);
                    }
                }
            }
            Step::Insert { left, copy, cmd } => {
                if left > 0 {
                    insert(m, br, win, out, left)?;
                }
                m.step = if m.cur.remaining == 0 { Step::Start } else { Step::Dist { copy, cmd } };
            }
            Step::Dist { copy, cmd } => {
                if win.room(out) {
                    return Err(Error::Truncated);
                }
                let cp = if br.bytes_left() >= SAFE_BYTES { None } else { Some((m.cur, *br)) };
                match distance(m, br, win, max, window, copy, cmd) {
                    Ok(Step::Copy { dist, left }) if (left as usize) < win.free().min(win.line()) => {
                        // Corta y con sitio: sin pasar por el paso de copia.
                        win.copy(dist as usize, left as usize);
                        m.step = Step::Start;
                    }
                    Ok(next) => m.step = next,
                    Err(e) => {
                        if let (Error::Truncated, Some((c, b))) = (e, cp) {
                            m.cur = c;
                            *br = b;
                        }
                        return Err(e);
                    }
                }
            }
            Step::Copy { dist, mut left } => {
                while left > 0 {
                    if win.room(out) {
                        m.step = Step::Copy { dist, left };
                        return Err(Error::Truncated);
                    }
                    let n = left.min(win.line() as u32);
                    win.copy(dist as usize, n as usize);
                    left -= n;
                }
                m.step = Step::Start;
            }
        }
    }
}

/// Una orden de un tiron, sin puntos de control ni pasos, si su insercion y su copia miden
/// `win.line()` como mucho (caben en la holgura: `idx` esta antes del final del anillo); si no, deja el
/// paso que toque. Requiere al menos `SAFE_BYTES` de entrada.
#[inline(always)]
fn fast_command(m: &mut Meta, br: &mut Bits, win: &mut Window, max: u64, window: u64) -> Result<(), Error> {
    let (ins, copy, cmd) = read_command(m, br)?;
    if ins > m.cur.remaining {
        return Err(Error::Corrupt("insercion excede el meta-bloque"));
    }
    if win.total() + ins as u64 > max {
        return Err(Error::OutputLimit);
    }
    m.cur.remaining -= ins;
    if ins as usize > win.line() || ins as usize > br.bytes_left() / 16 {
        m.step = Step::Insert { left: ins, copy, cmd };
        return Ok(());
    }
    if ins > 0 {
        let bt = m.cur.bt[0] as usize;
        if m.cur.bc[0] >= ins {
            // Sin cambio de bloque: el mapa, el modo y la salida se fijan una vez por orden.
            m.cur.bc[0] -= ins;
            let at = win.idx;
            let one = m.lit_one[bt];
            let (mut p1, mut p2) = if one == u32::MAX { (win.back(1) as usize, win.back(2) as usize) } else { (0, 0) };
            let dst = &mut win.data[at..at + ins as usize];
            let (ht, trees) = (&m.ht[..], &m.lit[..]);
            if one != u32::MAX {
                // Un solo arbol: ni contexto.
                let tree = trees[one as usize];
                for d in dst {
                    br.refill();
                    *d = tree.decode_filled(ht, br)? as u8;
                }
            } else {
                let map: &[u8; 64] = m.lit_map[bt * 64..bt * 64 + 64].try_into().map_err(|_| Error::Corrupt("estado"))?;
                let lut = &CTX[m.modes[bt] as usize & 3];
                for d in dst {
                    br.refill();
                    let ctx = (lut[p1] | lut[256 + p2]) as usize & 63;
                    let v = trees[map[ctx] as usize].decode_filled(ht, br)? as u8;
                    *d = v;
                    p2 = p1;
                    p1 = v as usize;
                }
            }
            win.idx = at + ins as usize;
        } else {
            let (mut p1, mut p2) = (win.back(1) as usize, win.back(2) as usize);
            for _ in 0..ins {
                let b = literal_filled(m, br, p1, p2)?;
                win.data[win.idx] = b;
                win.idx += 1;
                p2 = p1;
                p1 = b as usize;
            }
        }
    }
    if m.cur.remaining == 0 {
        return Ok(());
    }
    if br.bytes_left() < SAFE_BYTES {
        m.step = Step::Dist { copy, cmd };
        return Ok(());
    }
    match distance(m, br, win, max, window, copy, cmd)? {
        Step::Copy { dist, left } if (left as usize) <= win.line() => win.copy(dist as usize, left as usize),
        next => m.step = next,
    }
    Ok(())
}

/// Codigo de orden y extras: (insercion, copia, codigo).
#[inline(always)]
fn read_command(m: &mut Meta, br: &mut Bits) -> Result<(u32, u32, u32), Error> {
    br.refill();
    if m.cur.bc[1] == 0 {
        switch_block(m, br, 1)?;
    }
    m.cur.bc[1] -= 1;
    let cmd = m.cmd[m.cur.bt[1] as usize].decode(&m.ht, br)? as usize;
    let cell = cmd >> 6;
    let ic = CELL_INS[cell] as usize + ((cmd >> 3) & 7);
    let cc = CELL_COPY[cell] as usize + (cmd & 7);
    let ins = INS_BASE[ic] + br.take(INS_EXTRA[ic] as u32)?;
    let copy = COPY_BASE[cc] + br.take(COPY_EXTRA[cc] as u32)?;
    Ok((ins, copy, cmd as u32))
}

/// Literales de la orden; cada uno es atomico.
fn insert(m: &mut Meta, br: &mut Bits, win: &mut Window, out: &mut Vec<u8>, mut left: u32) -> Result<(), Error> {
    let (mut p1, mut p2) = (win.back(1) as usize, win.back(2) as usize);
    // Sin puntos de control mientras sobren entrada y sitio: un literal con cambio de bloque
    // lee menos de 16 bytes, asi que no puede faltar entrada a medias.
    let fast = (left as usize).min(win.free()).min(br.bytes_left() / 16);
    for i in 0..fast {
        let b = match literal_filled(m, br, p1, p2) {
            Ok(b) => b,
            Err(e) => {
                // Solo un error de datos: la entrada no puede faltar aqui.
                if let Step::Insert { copy, cmd, .. } = m.step {
                    m.step = Step::Insert { left: left - i as u32, copy, cmd };
                }
                return Err(e);
            }
        };
        win.data[win.idx] = b;
        win.idx += 1;
        p2 = p1;
        p1 = b as usize;
    }
    left -= fast as u32;
    while left > 0 {
        let stop = if win.room(out) {
            Err(Error::Truncated)
        } else {
            let cp = (m.cur.bt[0], m.cur.btp[0], m.cur.bc[0]);
            let cp_br = *br;
            let r = literal(m, br, p1, p2);
            if r == Err(Error::Truncated) {
                (m.cur.bt[0], m.cur.btp[0], m.cur.bc[0]) = cp;
                *br = cp_br;
            }
            r
        };
        let b = match stop {
            Ok(b) => b,
            Err(e) => {
                if let Step::Insert { copy, cmd, .. } = m.step {
                    m.step = Step::Insert { left, copy, cmd };
                }
                return Err(e);
            }
        };
        win.data[win.idx] = b;
        win.idx += 1;
        p2 = p1;
        p1 = b as usize;
        left -= 1;
    }
    Ok(())
}

/// Contexto de literal por modo (LSB6, MSB6, UTF8, con signo) en una sola consulta:
/// `CTX[modo][p1] | CTX[modo][256 + p2]`. Se calcula al compilar a partir de las tablas del RFC.
static CTX: [[u8; 512]; 4] = ctx_lut();

const fn ctx_lut() -> [[u8; 512]; 4] {
    let mut t = [[0u8; 512]; 4];
    let mut i = 0;
    while i < 256 {
        t[0][i] = (i & 63) as u8;
        t[1][i] = (i >> 2) as u8;
        t[2][i] = LUT0[i];
        t[2][256 + i] = LUT1[i];
        t[3][i] = LUT2[i] << 3;
        t[3][256 + i] = LUT2[i];
        i += 1;
    }
    t
}

/// Como [`literal`] con al menos 16 bytes de entrada por delante: tras `refill` hay 56 bits.
#[inline(always)]
fn literal_filled(m: &mut Meta, br: &mut Bits, p1: usize, p2: usize) -> Result<u8, Error> {
    br.refill();
    if m.cur.bc[0] == 0 {
        switch_block(m, br, 0)?;
    }
    m.cur.bc[0] -= 1;
    let bt = m.cur.bt[0] as usize;
    let ctx = match m.modes[bt] {
        0 => p1 & 63,
        1 => p1 >> 2,
        2 => (LUT0[p1] | LUT1[p2]) as usize,
        _ => ((LUT2[p1] << 3) | LUT2[p2]) as usize,
    };
    let tree = m.lit_map[bt * 64 + ctx] as usize;
    Ok(m.lit[tree].decode_filled(&m.ht, br)? as u8)
}

#[inline(always)]
fn literal(m: &mut Meta, br: &mut Bits, p1: usize, p2: usize) -> Result<u8, Error> {
    br.refill();
    if m.cur.bc[0] == 0 {
        switch_block(m, br, 0)?;
    }
    m.cur.bc[0] -= 1;
    let bt = m.cur.bt[0] as usize;
    let ctx = match m.modes[bt] {
        0 => p1 & 63,
        1 => p1 >> 2,
        2 => (LUT0[p1] | LUT1[p2]) as usize,
        _ => ((LUT2[p1] << 3) | LUT2[p2]) as usize,
    };
    let tree = m.lit_map[bt * 64 + ctx] as usize;
    Ok(m.lit[tree].decode(&m.ht, br)? as u8)
}

/// Distancia de la orden: deja la copia lista (`Step::Copy`) o escribe la palabra del
/// diccionario.
#[inline(always)]
fn distance(m: &mut Meta, br: &mut Bits, win: &mut Window, max: u64, window: u64, copy: u32, cmd: u32) -> Result<Step, Error> {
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
        m.dist[tree].decode(&m.ht, br)?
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
        m.cur.remaining -= copy;
        if push {
            m.cur.rb = [rb[1], rb[2], rb[3], dist as u32];
        }
        return Ok(Step::Copy { dist: dist as u32, left: copy });
    }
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
    let added = apply_transform(&mut win.data[win.idx..], word, ti);
    win.idx += added;
    let added = added as u32;
    if added > m.cur.remaining {
        return Err(Error::Corrupt("palabra excede el meta-bloque"));
    }
    if win.total() > max {
        return Err(Error::OutputLimit);
    }
    m.cur.remaining -= added;
    Ok(Step::Start)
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

/// Escribe la palabra transformada al principio de `buf`; devuelve cuantos bytes ocupa.
fn apply_transform(buf: &mut [u8], word: &[u8], ti: usize) -> usize {
    let (prefix, kind, suffix) = TRANSFORMS[ti];
    buf[..prefix.len()].copy_from_slice(prefix);
    let w = match kind {
        3..=11 => &word[(kind as usize - 2).min(word.len())..],
        12..=20 => &word[..word.len().saturating_sub(kind as usize - 11)],
        _ => word,
    };
    let s = prefix.len();
    buf[s..s + w.len()].copy_from_slice(w);
    let end = s + w.len();
    match kind {
        1 => {
            if !w.is_empty() {
                upper_at(&mut buf[s..end]);
            }
        }
        2 => {
            let mut i = 0;
            while i < w.len() {
                i += upper_at(&mut buf[s + i..end]);
            }
        }
        _ => {}
    }
    buf[end..end + suffix.len()].copy_from_slice(suffix);
    end + suffix.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regresion: un cambio de bloque con codigos de 15 bits y 24 bits extra deja el acumulador
    /// con 2 bits; sin recargar al final, el literal de 15 bits que sigue daba `Truncated` con
    /// entrada de sobra.
    #[test]
    fn block_switch_leaves_bits_for_the_next_symbol() {
        // Codigos canonicos con un simbolo de 15 bits que es todo unos.
        let mut types = vec![0u8; 16];
        let mut counts = vec![0u8; 26];
        for i in 0..14 {
            types[i] = i as u8 + 1;
            counts[i] = i as u8 + 1;
        }
        types[14] = 15;
        types[15] = 15;
        counts[24] = 15;
        counts[25] = 15;
        let mut ht = Vec::new();
        let bt = Tree::build(&mut ht, &types, 8, true).unwrap();
        let bcount = Tree::build(&mut ht, &counts, 8, true).unwrap();
        let lit = Tree::build(&mut ht, &types, 8, true).unwrap();
        let mut m = Meta {
            cur: Cur { remaining: 1, bt: [0; 3], btp: [0; 3], bc: [0; 3], rb: [4, 11, 15, 16] },
            nbl: [14, 1, 1],
            ht,
            bt_tree: [Some(bt), None, None],
            bc_tree: [Some(bcount), None, None],
            modes: Vec::new(),
            lit_map: Vec::new(),
            lit_one: Vec::new(),
            dist_map: Vec::new(),
            lit: Vec::new(),
            cmd: Vec::new(),
            dist: Vec::new(),
            npostfix: 0,
            ndirect: 0,
            step: Step::Start,
        };
        let data = [0xff; 32];
        let mut br = Bits::new(&data, 0).unwrap();
        switch_block(&mut m, &mut br, 0).unwrap();
        assert_eq!((m.cur.bt[0], m.cur.bc[0]), (13, BC_BASE[25] + (1 << 24) - 1));
        assert_eq!(lit.decode(&m.ht, &mut br), Ok(15));
    }
}
