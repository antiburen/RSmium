//! Decodificador Brotli (RFC 7932) reanudable. Las cabeceras de meta-bloque y cada
//! comando son unidades atomicas: si falta entrada se restauran el lector de bits,
//! el estado del bloque y la salida al punto de control anterior.

use crate::Error;
use crate::bits::Bits;
use crate::brotli_tables::{LUT0, LUT1, LUT2, TRANSFORMS};
use crate::huff::{HEADER_WORK, Lengths, Tree, add_work};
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
    t: Bufs,
    bt_tree: [Option<Tree>; 3],
    bc_tree: [Option<Tree>; 3],
    npostfix: u32,
    ndirect: u32,
    step: Step,
}

/// Bufers de un meta-bloque, que se reutilizan en el siguiente y en los flujos siguientes del
/// hilo (se vacian y se vuelven a llenar).
#[derive(Default)]
struct Bufs {
    ht: Vec<u32>,
    modes: Vec<u8>,
    lit_map: Vec<u8>,
    /// Por tipo de bloque de literales: el arbol si sus 64 contextos usan el mismo (no hace falta
    /// calcular el contexto), o `u32::MAX`.
    lit_one: Vec<u32>,
    dist_map: Vec<u8>,
    lit: Vec<Tree>,
    cmd: Vec<Tree>,
    dist: Vec<Tree>,
    /// Las longitudes del codigo que se esta leyendo.
    lens: Lengths,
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
    /// Bufers del meta-bloque anterior (o de un intento de cabecera que pidio mas entrada), para
    /// no reservarlos de nuevo.
    bufs: Bufs,
}

#[allow(clippy::large_enum_variant)]
enum Hdr {
    End,
    Uncompressed(usize),
    Metadata(usize),
    Compressed(Meta),
}

/// Los bufers que deja un flujo terminado, para el siguiente de este hilo (sin reservar de
/// nuevo). Acotado: un juego por hilo, con hasta `POOLED_TABLE` entradas de tablas (256 KiB; el
/// resto ya lo acota el formato a unos 20 KiB).
const POOLED_TABLE: usize = 64 << 10;

thread_local! {
    static SPARE: std::cell::Cell<Option<Bufs>> = const { std::cell::Cell::new(None) };
}

impl Drop for State {
    fn drop(&mut self) {
        let mut bufs = std::mem::take(&mut self.bufs);
        if let Some(m) = self.meta.take() {
            if m.t.ht.capacity() > bufs.ht.capacity() {
                bufs = m.t;
            }
        }
        if bufs.ht.capacity() == 0 || bufs.ht.capacity() > POOLED_TABLE {
            return;
        }
        // Todo se vacia y se reescribe antes de leerse: no hace falta borrar el contenido.
        let _ = SPARE.try_with(|s| s.set(Some(bufs)));
    }
}

impl State {
    pub fn new() -> State {
        let bufs = SPARE.with(std::cell::Cell::take).unwrap_or_default();
        State { ph: Ph::Stream, last: false, window: 0, rb: [16, 15, 11, 4], meta: None, bufs }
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
                    match read_meta_header(br, &mut self.last, &mut self.bufs) {
                        Ok(Hdr::End) => self.ph = Ph::Done,
                        Ok(Hdr::Uncompressed(n)) => {
                            win.expect(n, false);
                            self.ph = Ph::Uncompressed(n);
                        }
                        Ok(Hdr::Metadata(n)) => self.ph = Ph::Metadata(n),
                        Ok(Hdr::Compressed(mut m)) => {
                            win.expect(m.cur.remaining as usize, self.last);
                            m.cur.rb = self.rb;
                            self.meta = Some(m);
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
                        // Hasta el tope y ni un byte mas, llegue la entrada como llegue.
                        let room = max - win.total();
                        if n as u64 > room {
                            win.extend(&rest[..room as usize], out);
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
                        self.bufs = m.t;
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

fn read_meta_header(br: &mut Bits, last_out: &mut bool, bufs: &mut Bufs) -> Result<Hdr, Error> {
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
    read_compressed_header(br, mlen, bufs).map(Hdr::Compressed)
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

/// Cabecera de un meta-bloque comprimido. Si sale bien, `bufs` pasa al `Meta`; si falla (falta
/// entrada), sigue en su sitio para el reintento.
fn read_compressed_header(br: &mut Bits, mlen: u32, bufs: &mut Bufs) -> Result<Meta, Error> {
    let Bufs { ht, modes, lit_map, lit_one, dist_map, lit, cmd, dist, lens } = bufs;
    ht.clear();
    modes.clear();
    lit_map.clear();
    lit_one.clear();
    dist_map.clear();
    lit.clear();
    cmd.clear();
    dist.clear();
    let mut nbl = [1u32; 3];
    let mut bt_tree: [Option<Tree>; 3] = [None, None, None];
    let mut bc_tree: [Option<Tree>; 3] = [None, None, None];
    let mut bc = [u32::MAX; 3];
    for c in 0..3 {
        nbl[c] = read_varlen(br)?;
        if nbl[c] >= 2 {
            bt_tree[c] = Some(read_prefix(br, nbl[c] as usize + 2, ht, lens)?);
            let t = read_prefix(br, 26, ht, lens)?;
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
    modes.reserve(nbl[0] as usize);
    for _ in 0..nbl[0] {
        modes.push(br.take(2)? as u8);
    }
    let ntl = read_varlen(br)? as usize;
    if ntl >= 2 {
        read_context_map(br, 64 * nbl[0] as usize, ntl, ht, lit_map, lens)?;
    } else {
        lit_map.resize(64 * nbl[0] as usize, 0);
    }
    lit_one.extend(lit_map.chunks_exact(64).map(|c| if c.iter().all(|&t| t == c[0]) { c[0] as u32 } else { u32::MAX }));
    let ntd = read_varlen(br)? as usize;
    if ntd >= 2 {
        read_context_map(br, 4 * nbl[2] as usize, ntd, ht, dist_map, lens)?;
    } else {
        dist_map.resize(4 * nbl[2] as usize, 0);
    }
    // Las raices de todos los codigos que faltan, mas un poco por subtablas: casi nunca crece.
    let dalpha = 16 + ndirect as usize + (48usize << npostfix);
    let droot = if dalpha > 300 { 1024 } else { 256 };
    ht.reserve(ntl * 320 + nbl[1] as usize * 1280 + ntd * (droot + 64));
    lit.reserve(ntl);
    for _ in 0..ntl {
        lit.push(read_prefix(br, 256, ht, lens)?);
    }
    cmd.reserve(nbl[1] as usize);
    for _ in 0..nbl[1] {
        cmd.push(read_prefix(br, 704, ht, lens)?);
    }
    dist.reserve(ntd);
    for _ in 0..ntd {
        dist.push(read_prefix(br, dalpha, ht, lens)?);
    }
    Ok(Meta {
        cur: Cur { remaining: mlen, bt: [0; 3], btp: [1; 3], bc, rb: [16, 15, 11, 4] },
        nbl,
        t: std::mem::take(bufs),
        bt_tree,
        bc_tree,
        npostfix,
        ndirect,
        step: Step::Start,
    })
}

fn read_context_map(br: &mut Bits, size: usize, ntrees: usize, ht: &mut Vec<u32>, map: &mut Vec<u8>, lens: &mut Lengths) -> Result<(), Error> {
    let rle = if br.take(1)? == 1 { br.take(4)? + 1 } else { 0 };
    // El codigo del mapa solo hace falta aqui: su tabla se quita al acabar.
    let mark = ht.len();
    let h = read_prefix(br, ntrees + rle as usize, ht, lens)?;
    let r = context_map_body(br, size, rle, h, ht, map);
    ht.truncate(mark);
    r
}

fn context_map_body(br: &mut Bits, size: usize, rle: u32, h: Tree, ht: &[u32], map: &mut Vec<u8>) -> Result<(), Error> {
    map.reserve(size);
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
    Ok(())
}

fn read_prefix(br: &mut Bits, alpha: usize, ht: &mut Vec<u32>, lens: &mut Lengths) -> Result<Tree, Error> {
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
            return Ok(Tree::single_root(ht, syms[0] as u32, root));
        }
        // Los simbolos con sus longitudes, en orden de simbolo (el de los codigos canonicos).
        let mut len_of = match nsym {
            2 => [(syms[0], 1), (syms[1], 1), (0, 0), (0, 0)],
            3 => [(syms[0], 1), (syms[1], 2), (syms[2], 2), (0, 0)],
            _ => {
                if br.take(1)? == 0 {
                    [(syms[0], 2), (syms[1], 2), (syms[2], 2), (syms[3], 2)]
                } else {
                    [(syms[0], 1), (syms[1], 2), (syms[2], 3), (syms[3], 3)]
                }
            }
        };
        len_of[..nsym].sort_unstable();
        lens.clear();
        for &(s, l) in &len_of[..nsym] {
            lens.push(s, 1, l);
        }
        return Tree::build_list(ht, lens, alpha, root);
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
    lens.clear();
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
                lens.push(sym, 1, c as u8);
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
                lens.push(sym, d, rep_len);
                space -= (d as i32) << (15 - rep_len);
            }
            sym += d;
        }
    }
    ht.truncate(mark);
    if space != 0 {
        return Err(Error::Corrupt("codigo incompleto"));
    }
    Tree::build_list(ht, lens, alpha, root)
}

/// Cambio de bloque de la categoria `cat` (literales, ordenes, distancias).
#[cold]
#[inline(never)]
fn switch_block(m: &mut Meta, br: &mut Bits, cat: usize) -> Result<(), Error> {
    let mut c = m.cur;
    let r = switch_cur(m, &mut c, br, cat);
    m.cur = c;
    r
}

fn switch_cur(m: &Meta, cur: &mut Cur, br: &mut Bits, cat: usize) -> Result<(), Error> {
    let (Some(tt), Some(ct)) = (m.bt_tree[cat], m.bc_tree[cat]) else {
        return Err(Error::Corrupt("cambio de bloque"));
    };
    br.refill();
    let t = tt.decode(&m.t.ht, br)?;
    let c = ct.decode(&m.t.ht, br)? as usize;
    let cnt = BC_BASE[c] + br.take(BC_EXTRA[c] as u32)?;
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

/// `true` en las pruebas que comparan con el camino lento (orden a orden, literal a literal,
/// todo comprobado); siempre `false` fuera de ellas.
#[inline(always)]
fn slow_only() -> bool {
    #[cfg(test)]
    {
        fuzz::slow_only()
    }
    #[cfg(not(test))]
    {
        false
    }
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
                #[cfg(test)]
                if fuzz::slow_only() {
                    fuzz::slow_command(m, br, win, max)?;
                    continue;
                }
                // Ordenes seguidas. Cerca del final de la entrada, con las comprobaciones que dejan
                // cada orden a medias donde falte.
                if br.bytes_left() >= SAFE_BYTES {
                    fast_commands::<false>(m, br, win, max, window)?;
                } else {
                    fast_commands::<true>(m, br, win, max, window)?;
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

/// Codigo de orden ya desglosado: bases y bits extra de insercion y copia, y contexto de la
/// distancia. Se calcula al compilar a partir de las tablas del RFC.
#[derive(Clone, Copy)]
struct CmdCode {
    ins_base: u16,
    copy_base: u16,
    ins_extra: u8,
    copy_extra: u8,
    dctx: u8,
}

static CMD: [CmdCode; 704] = cmd_lut();

const fn cmd_lut() -> [CmdCode; 704] {
    let mut t = [CmdCode { ins_base: 0, copy_base: 0, ins_extra: 0, copy_extra: 0, dctx: 0 }; 704];
    let mut cmd = 0;
    while cmd < 704 {
        let cell = cmd >> 6;
        let ic = CELL_INS[cell] as usize + ((cmd >> 3) & 7);
        let cc = CELL_COPY[cell] as usize + (cmd & 7);
        let copy_base = COPY_BASE[cc];
        let dctx = if COPY_EXTRA[cc] == 0 && copy_base <= 4 { copy_base - 2 } else { 3 };
        t[cmd] = CmdCode { ins_base: INS_BASE[ic] as u16, copy_base: copy_base as u16, ins_extra: INS_EXTRA[ic], copy_extra: COPY_EXTRA[cc], dctx: dctx as u8 };
        cmd += 1;
    }
    t
}

/// Lo que el camino rapido necesita del anillo, leido una vez.
#[derive(Clone, Copy)]
struct Ring {
    /// Salida antes de `data[0]`.
    lap: u64,
    /// `idx` a partir del cual se sale (fin del anillo o de la pieza).
    lim: usize,
    line: usize,
    size: usize,
    wrapped: bool,
}

/// Ordenes seguidas mientras haya sitio (`idx` antes de `lim`: lo que escribe una orden, insercion
/// y copia de hasta `line` cada una, cabe en la holgura). El estado caliente va en variables
/// locales y el anillo prestado una vez; al salir lo deja todo en `m`, `br` y `win`. Si una orden
/// no cabe, deja el paso que toque.
///
/// Sin `CHECKED`, mientras sobre entrada (`SAFE_BYTES`) y sin puntos de control. Con `CHECKED`
/// (el final de la entrada), cada lectura se comprueba: si la entrada se acaba a media orden,
/// deshace hasta su punto de control, deja el paso y devuelve `Truncated`.
fn fast_commands<const CHECKED: bool>(m: &mut Meta, br: &mut Bits, win: &mut Window, max: u64, window: u64) -> Result<(), Error> {
    let mut cur = m.cur;
    let mut step = Step::Start;
    let mut b = *br;
    let mut idx = win.idx;
    let ring = Ring { lap: win.total() - idx as u64, lim: idx + win.free(), line: win.line(), size: win.size(), wrapped: win.wrapped() };
    let r = fast_loop::<CHECKED>(m, &mut cur, &mut step, &mut b, &mut win.data, &mut idx, ring, max, window);
    m.cur = cur;
    m.step = step;
    *br = b;
    win.idx = idx;
    r
}

/// Cambio de bloque desde el camino rapido: por copias, para que el lector y el estado del
/// bucle no salgan de sus registros.
#[cold]
#[inline(never)]
fn fast_switch(m: &Meta, cur: &mut Cur, b: &mut Bits, cat: usize) -> Result<(), Error> {
    let mut t = *b;
    let mut c = *cur;
    switch_cur(m, &mut c, &mut t, cat)?;
    *b = t;
    *cur = c;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn fast_loop<const CHECKED: bool>(
    m: &Meta,
    cur: &mut Cur,
    step: &mut Step,
    b: &mut Bits,
    data: &mut [u8],
    idx: &mut usize,
    ring: Ring,
    max: u64,
    window: u64,
) -> Result<(), Error> {
    loop {
        // Codigo de orden y extras: con la entrada justa, o salen enteros o no se consume nada.
        let (ins, copy, cmd, dctx) = if CHECKED {
            let cp = (*cur, *b);
            match fast_command_code::<true>(m, cur, b) {
                Ok(x) => x,
                Err(e) => {
                    if e == Error::Truncated {
                        (*cur, *b) = cp;
                    }
                    return Err(e);
                }
            }
        } else {
            fast_command_code::<false>(m, cur, b)?
        };
        if ins > cur.remaining {
            return Err(Error::Corrupt("insercion excede el meta-bloque"));
        }
        if ring.lap + (*idx + ins as usize) as u64 > max {
            return Err(Error::OutputLimit);
        }
        cur.remaining -= ins;
        // Una insercion larga sigue aqui si cabe antes de `lim` (anillo justo de un flujo corto);
        // la copia que venga detras empieza como mucho en `lim`, con su linea de holgura.
        if ins as usize > ring.line && *idx + ins as usize > ring.lim {
            *step = Step::Insert { left: ins, copy, cmd };
            return Ok(());
        }
        if ins > 0 {
            if let Err((done, e)) = fast_literals(m, cur, b, data, *idx, ins as usize, ring) {
                *idx += done;
                *step = Step::Insert { left: ins - done as u32, copy, cmd };
                return Err(e);
            }
            *idx += ins as usize;
        }
        if cur.remaining == 0 {
            return Ok(());
        }
        if !CHECKED && b.bytes_left() < SAFE_BYTES {
            *step = Step::Dist { copy, cmd };
            return Ok(());
        }
        // Distancia.
        let (dist, push) = if CHECKED {
            let cp = (*cur, *b);
            match fast_distance::<true>(m, cur, b, cmd, dctx) {
                Ok(x) => x,
                Err(e) => {
                    if e == Error::Truncated {
                        (*cur, *b) = cp;
                        *step = Step::Dist { copy, cmd };
                    }
                    return Err(e);
                }
            }
        } else {
            fast_distance::<false>(m, cur, b, cmd, dctx)?
        };
        let total = ring.lap + *idx as u64;
        let max_dist = window.min(total) as i64;
        if dist <= max_dist {
            if copy > cur.remaining {
                return Err(Error::Corrupt("copia excede el meta-bloque"));
            }
            if total + copy as u64 > max {
                return Err(Error::OutputLimit);
            }
            cur.remaining -= copy;
            if push {
                cur.rb = [cur.rb[1], cur.rb[2], cur.rb[3], dist as u32];
            }
            let (d, len) = (dist as usize, copy as usize);
            if len > ring.line {
                *step = Step::Copy { dist: dist as u32, left: copy };
                return Ok(());
            }
            if d <= *idx && d >= CHUNK && len <= 2 * CHUNK {
                // Lo mas comun: uno o dos trozos fijos (con distancia de un trozo o mas, el
                // segundo solo lee bytes ya escritos).
                let s = *idx - d;
                crate::window::chunk(data, s, *idx);
                if len > CHUNK {
                    crate::window::chunk(data, s + CHUNK, *idx + CHUNK);
                }
            } else {
                crate::window::copy_at(data, ring.size, *idx, d, len);
            }
            *idx += len;
        } else {
            let added = dictionary_word(&mut data[*idx..], dist, max_dist, copy)?;
            // Una palabra que pasa del tope de salida no llega a salir.
            let fits = total + added as u64 <= max;
            if fits {
                *idx += added;
            }
            let added = added as u32;
            if added > cur.remaining {
                return Err(Error::Corrupt("palabra excede el meta-bloque"));
            }
            if !fits {
                return Err(Error::OutputLimit);
            }
            cur.remaining -= added;
        }
        if cur.remaining == 0 || *idx >= ring.lim || (!CHECKED && b.bytes_left() < SAFE_BYTES) {
            return Ok(());
        }
    }
}

/// Codigo de orden y extras: (insercion, copia, codigo, contexto de la distancia).
#[inline(always)]
fn fast_command_code<const CHECKED: bool>(m: &Meta, cur: &mut Cur, b: &mut Bits) -> Result<(u32, u32, u32, u8), Error> {
    b.refill();
    if cur.bc[1] == 0 {
        fast_switch(m, cur, b, 1)?;
    }
    cur.bc[1] -= 1;
    let cmd = m.t.cmd[cur.bt[1] as usize].decode8::<CHECKED>(&m.t.ht, b)?;
    let c = CMD[cmd as usize];
    let ins = c.ins_base as u32 + b.take(c.ins_extra as u32)?;
    let copy = c.copy_base as u32 + b.take(c.copy_extra as u32)?;
    Ok((ins, copy, cmd, c.dctx))
}

/// Distancia de la orden y si entra en las ultimas distancias.
#[inline(always)]
fn fast_distance<const CHECKED: bool>(m: &Meta, cur: &mut Cur, b: &mut Bits, cmd: u32, dctx: u8) -> Result<(i64, bool), Error> {
    let dcode = if cmd < 128 {
        0
    } else {
        b.refill();
        if cur.bc[2] == 0 {
            fast_switch(m, cur, b, 2)?;
        }
        cur.bc[2] -= 1;
        let tree = m.t.dist_map[cur.bt[2] as usize * 4 + dctx as usize] as usize;
        m.t.dist[tree].decode8::<CHECKED>(&m.t.ht, b)?
    };
    distance_value(m, cur.rb, b, dcode)
}

/// Trozo fijo de las copias del anillo.
const CHUNK: usize = 16;

/// Los `n` literales de una orden en `data[at..at + n]` (una comprobacion de limites), a rachas
/// entre cambios de bloque: en cada racha el arbol (o el mapa y el modo de contexto) es fijo.
/// Si no salen todos, devuelve cuantos quedan escritos y por que: cada literal es atomico.
#[inline(always)]
fn fast_literals(m: &Meta, cur: &mut Cur, b: &mut Bits, data: &mut [u8], at: usize, n: usize, ring: Ring) -> Result<(), (usize, Error)> {
    let back = |k: usize, data: &[u8]| -> usize {
        if k <= at {
            data[at - k] as usize
        } else if ring.wrapped {
            data[at + ring.size - k] as usize
        } else {
            0
        }
    };
    let (mut p1, mut p2) = (back(1, data), back(2, data));
    let mut out = &mut data[at..at + n];
    while !out.is_empty() {
        if cur.bc[0] == 0 {
            b.refill();
            if let Err(e) = fast_switch(m, cur, b, 0) {
                return Err((n - out.len(), e));
            }
        }
        let run = out.len().min(cur.bc[0] as usize);
        cur.bc[0] -= run as u32;
        let bt = cur.bt[0] as usize;
        let (now, rest) = std::mem::take(&mut out).split_at_mut(run);
        out = rest;
        // Con entrada de sobra para toda la racha (un codigo mide 15 bits como mucho) no hace
        // falta mirar si se acaba.
        let r = if b.bytes_left() >= 2 * run + 8 {
            literal_run::<false>(m, b, now, bt, &mut p1, &mut p2)
        } else {
            // Por copias, como `fast_switch`: el lector no sale de sus registros.
            let (mut t, mut q1, mut q2) = (*b, p1, p2);
            let r = literal_tail(m, &mut t, now, bt, &mut q1, &mut q2);
            (*b, p1, p2) = (t, q1, q2);
            r
        };
        if let Err((got, e)) = r {
            cur.bc[0] += (run - got) as u32;
            return Err((n - out.len() - run + got, e));
        }
    }
    Ok(())
}

/// Una racha con la entrada cerca del final (poco frecuente).
#[cold]
#[inline(never)]
fn literal_tail(m: &Meta, b: &mut Bits, now: &mut [u8], bt: usize, p1: &mut usize, p2: &mut usize) -> Result<(), (usize, Error)> {
    literal_run::<true>(m, b, now, bt, p1, p2)
}

/// Racha de literales de un mismo tipo de bloque. Con `CHECKED` la entrada puede acabarse; si
/// falla, devuelve cuantos quedan escritos.
#[inline(always)]
fn literal_run<const CHECKED: bool>(m: &Meta, b: &mut Bits, now: &mut [u8], bt: usize, p1: &mut usize, p2: &mut usize) -> Result<(), (usize, Error)> {
    let (ht, trees) = (&m.t.ht[..], &m.t.lit[..]);
    let one = m.t.lit_one[bt];
    let n = now.len();
    if one != u32::MAX {
        // Un solo arbol: ni contexto.
        let tree = trees[one as usize];
        let mut it = now.iter_mut();
        while let Some(d) = it.next() {
            // Un codigo mide 15 bits como mucho: con menos hay que recargar (uno de cada tres o
            // mas literales).
            if CHECKED || b.avail() < 15 {
                b.refill();
            }
            match tree.decode8::<CHECKED>(ht, b) {
                Ok(v) => *d = v as u8,
                Err(e) => return Err((n - it.len() - 1, e)),
            }
        }
        if let [.., x, y] = now {
            (*p2, *p1) = (*x as usize, *y as usize);
        } else if let [y] = now {
            (*p2, *p1) = (*p1, *y as usize);
        }
    } else {
        let Ok(map) = <&[u8; 64]>::try_from(&m.t.lit_map[bt * 64..bt * 64 + 64]) else {
            return Err((0, Error::Corrupt("estado")));
        };
        let lut = &CTX[m.t.modes[bt] as usize & 3];
        let (mut a, mut c) = (*p1, *p2);
        let mut it = now.iter_mut();
        while let Some(d) = it.next() {
            if CHECKED || b.avail() < 15 {
                b.refill();
            }
            let ctx = (lut[a] | lut[256 + c]) as usize & 63;
            match trees[map[ctx] as usize].decode8::<CHECKED>(ht, b) {
                Ok(v) => {
                    *d = v as u8;
                    c = a;
                    a = v as usize & 0xff;
                }
                Err(e) => return Err((n - it.len() - 1, e)),
            }
        }
        (*p1, *p2) = (a, c);
    }
    Ok(())
}

/// Literales de la orden; cada uno es atomico.
fn insert(m: &mut Meta, br: &mut Bits, win: &mut Window, out: &mut Vec<u8>, mut left: u32) -> Result<(), Error> {
    let (mut p1, mut p2) = (win.back(1) as usize, win.back(2) as usize);
    // Sin puntos de control mientras sobren entrada y sitio: un literal con cambio de bloque
    // lee menos de 16 bytes, asi que no puede faltar entrada a medias.
    let mut fast = (left as usize).min(win.free()).min(br.bytes_left() / 16);
    if slow_only() {
        fast = 0;
    }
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
    let ctx = match m.t.modes[bt] {
        0 => p1 & 63,
        1 => p1 >> 2,
        2 => (LUT0[p1] | LUT1[p2]) as usize,
        _ => ((LUT2[p1] << 3) | LUT2[p2]) as usize,
    };
    let tree = m.t.lit_map[bt * 64 + ctx] as usize;
    Ok(m.t.lit[tree].decode_filled(&m.t.ht, br)? as u8)
}

#[inline(always)]
fn literal(m: &mut Meta, br: &mut Bits, p1: usize, p2: usize) -> Result<u8, Error> {
    br.refill();
    if m.cur.bc[0] == 0 {
        switch_block(m, br, 0)?;
    }
    m.cur.bc[0] -= 1;
    let bt = m.cur.bt[0] as usize;
    let ctx = match m.t.modes[bt] {
        0 => p1 & 63,
        1 => p1 >> 2,
        2 => (LUT0[p1] | LUT1[p2]) as usize,
        _ => ((LUT2[p1] << 3) | LUT2[p2]) as usize,
    };
    let tree = m.t.lit_map[bt * 64 + ctx] as usize;
    Ok(m.t.lit[tree].decode(&m.t.ht, br)? as u8)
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
        let tree = m.t.dist_map[m.cur.bt[2] as usize * 4 + ctx] as usize;
        m.t.dist[tree].decode(&m.t.ht, br)?
    };
    let (dist, push) = distance_value(m, m.cur.rb, br, dcode)?;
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
            let rb = m.cur.rb;
            m.cur.rb = [rb[1], rb[2], rb[3], dist as u32];
        }
        return Ok(Step::Copy { dist: dist as u32, left: copy });
    }
    let added = dictionary_word(&mut win.data[win.idx..], dist, max_dist, copy)?;
    let fits = win.total() + added as u64 <= max;
    if fits {
        win.idx += added;
    }
    let added = added as u32;
    if added > m.cur.remaining {
        return Err(Error::Corrupt("palabra excede el meta-bloque"));
    }
    if !fits {
        return Err(Error::OutputLimit);
    }
    m.cur.remaining -= added;
    Ok(Step::Start)
}

/// Distancia del codigo `dcode` (con sus bits extra) y si entra en las ultimas distancias.
#[inline(always)]
fn distance_value(m: &Meta, rb: [u32; 4], br: &mut Bits, dcode: u32) -> Result<(i64, bool), Error> {
    // Codigos cortos (RFC 7932, 4): una de las ultimas cuatro distancias, quiza con un ajuste.
    const SHORT_RB: [u8; 16] = [3, 2, 1, 0, 3, 3, 3, 3, 3, 3, 2, 2, 2, 2, 2, 2];
    const SHORT_DELTA: [i8; 16] = [0, 0, 0, 0, -1, 1, -2, 2, -3, 3, -1, 1, -2, 2, -3, 3];
    let (dist, push): (i64, bool) = if dcode < 16 {
        let k = dcode as usize;
        (rb[SHORT_RB[k] as usize & 3] as i64 + SHORT_DELTA[k] as i64, dcode != 0)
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
    Ok((dist, push))
}

/// Palabra del diccionario (distancia mas alla de la ventana) escrita al principio de `buf`;
/// devuelve cuantos bytes ocupa.
#[cold]
fn dictionary_word(buf: &mut [u8], dist: i64, max_dist: i64, copy: u32) -> Result<usize, Error> {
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
    let off = DICT_OFFSETS[copy as usize] + idx * copy as usize;
    let word = &DICT[off..off + copy as usize];
    Ok(apply_transform(buf, word, ti))
}

/// Donde empiezan en el diccionario las palabras de cada longitud.
const DICT_OFFSETS: [usize; 25] = {
    let mut t = [0; 25];
    let mut l = 4;
    while l < 24 {
        t[l + 1] = t[l] + (l << NDBITS[l]);
        l += 1;
    }
    t
};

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
            t: Bufs { ht, ..Bufs::default() },
            bt_tree: [Some(bt), None, None],
            bc_tree: [Some(bcount), None, None],
            npostfix: 0,
            ndirect: 0,
            step: Step::Start,
        };
        let data = [0xff; 32];
        let mut br = Bits::new(&data, 0).unwrap();
        switch_block(&mut m, &mut br, 0).unwrap();
        assert_eq!((m.cur.bt[0], m.cur.bc[0]), (13, BC_BASE[25] + (1 << 24) - 1));
        assert_eq!(lit.decode(&m.t.ht, &mut br), Ok(15));
    }
}

#[cfg(test)]
#[path = "brotli_fuzz.rs"]
mod fuzz;
