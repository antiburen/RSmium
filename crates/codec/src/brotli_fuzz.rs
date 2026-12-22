//! Pruebas diferenciales del bucle de ordenes: el decodificador normal (camino rapido) frente al
//! camino lento (orden a orden y literal a literal, todo comprobado), con flujos generados que
//! llegan a sus bordes. El generador lleva la cuenta de lo que debe salir.

use super::*;
use crate::{Decoder, Format};
use std::cell::Cell;

thread_local! {
    static SLOW: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn slow_only() -> bool {
    SLOW.with(Cell::get)
}

/// El principio de una orden en el camino lento, con su punto de control.
pub(super) fn slow_command(m: &mut Meta, br: &mut Bits, win: &mut Window, max: u64) -> Result<(), Error> {
    let cp = (m.cur, *br);
    let read = |m: &mut Meta, br: &mut Bits| -> Result<(u32, u32, u32), Error> {
        br.refill();
        if m.cur.bc[1] == 0 {
            switch_block(m, br, 1)?;
        }
        m.cur.bc[1] -= 1;
        let cmd = m.t.cmd[m.cur.bt[1] as usize].decode(&m.t.ht, br)? as usize;
        let cell = cmd >> 6;
        let ic = CELL_INS[cell] as usize + ((cmd >> 3) & 7);
        let cc = CELL_COPY[cell] as usize + (cmd & 7);
        let ins = INS_BASE[ic] + br.take(INS_EXTRA[ic] as u32)?;
        let copy = COPY_BASE[cc] + br.take(COPY_EXTRA[cc] as u32)?;
        Ok((ins, copy, cmd as u32))
    };
    match read(m, br) {
        Ok((ins, copy, cmd)) => {
            if ins > m.cur.remaining {
                return Err(Error::Corrupt("insercion excede el meta-bloque"));
            }
            if win.total() + ins as u64 > max {
                return Err(Error::OutputLimit);
            }
            m.cur.remaining -= ins;
            m.step = Step::Insert { left: ins, copy, cmd };
            Ok(())
        }
        Err(e) => {
            if e == Error::Truncated {
                (m.cur, *br) = cp;
            }
            Err(e)
        }
    }
}

// --- Decodificar ---

#[derive(Clone, Copy, Debug)]
enum Split {
    All,
    At(usize),
    Every(usize),
}

type Verdict = (Vec<u8>, Option<Error>);

/// Decodifica `data` troceado como diga `split`, con piezas de `piece` y tope `max`; `slow`, por
/// el camino lento.
fn decode(data: &[u8], split: Split, piece: usize, max: usize, slow: bool) -> Verdict {
    SLOW.with(|s| s.set(slow));
    let mut d = Decoder::new(Format::Brotli, max);
    d.set_output_piece(piece);
    let mut out = Vec::new();
    let chunks: Vec<&[u8]> = match split {
        Split::All => vec![data],
        Split::At(k) => vec![&data[..k], &data[k..]],
        Split::Every(n) => data.chunks(n).collect(),
    };
    let run = || -> Result<(), Error> {
        for c in chunks {
            d.feed(c, &mut out)?;
            while d.has_more_output() {
                d.feed(&[], &mut out)?;
            }
        }
        loop {
            d.finish(&mut out)?;
            if !d.has_more_output() {
                return Ok(());
            }
        }
    };
    let r = run().err();
    SLOW.with(|s| s.set(false));
    (out, r)
}

const MAX: usize = 1 << 22;

/// El camino rapido da lo mismo que el lento (de una vez): misma salida y mismo error.
fn same_as_slow(data: &[u8], split: Split, piece: usize, max: usize, what: &str) -> Verdict {
    let slow = decode(data, Split::All, usize::MAX, max, true);
    let fast = decode(data, split, piece, max, false);
    assert!(fast == slow, "{what} {split:?} pieza {piece} tope {max}: {} bytes {:?}, lento {} bytes {:?}", fast.0.len(), fast.1, slow.0.len(), slow.1);
    assert!(fast.0.len() <= max, "{what}: {} bytes con tope {max}", fast.0.len());
    slow
}

// --- Generar ---

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
}

/// Bits en orden de flujo (LSB primero), como pares (valor, cuantos).
#[derive(Default)]
struct W(Vec<(u32, u32)>);

impl W {
    fn put(&mut self, v: u32, k: u32) {
        self.0.push((v, k));
    }

    fn bytes(&self) -> Vec<u8> {
        let (mut out, mut n) = (Vec::new(), 0usize);
        for &(v, k) in &self.0 {
            for i in 0..k {
                if n % 8 == 0 {
                    out.push(0);
                }
                *out.last_mut().unwrap() |= (((v >> i) & 1) as u8) << (n % 8);
                n += 1;
            }
        }
        out
    }

    fn len(&self) -> usize {
        self.0.iter().map(|&(_, k)| k as usize).sum()
    }

    fn align(&mut self) {
        let k = (8 - self.len() % 8) % 8;
        self.put(0, k as u32);
    }

    /// Numero de 1 a 256 como NBLTYPES y NTREES.
    fn varlen(&mut self, n: u32) {
        if n == 1 {
            return self.put(0, 1);
        }
        self.put(1, 1);
        if n == 2 {
            return self.put(0, 3);
        }
        let bits = 31 - (n - 1).leading_zeros();
        self.put(bits, 3);
        self.put(n - 1 - (1 << bits), bits);
    }
}

/// Un codigo de prefijo ya escrito: (simbolo, longitud, codigo canonico).
struct Code(Vec<(u32, u32, u32)>);

impl Code {
    fn canonical(mut syms: Vec<(u32, u32)>) -> Code {
        syms.sort_by_key(|&(s, l)| (l, s));
        let (mut code, mut len) = (0, 0);
        Code(
            syms.into_iter()
                .map(|(s, l)| {
                    code <<= l - len;
                    len = l;
                    code += 1;
                    (s, l, code - 1)
                })
                .collect(),
        )
    }

    fn emit(&self, w: &mut W, sym: u32) {
        let &(_, l, c) = self.0.iter().find(|e| e.0 == sym).unwrap();
        if l > 0 {
            w.put(c.reverse_bits() >> (32 - l), l);
        }
    }

    fn pick(&self, rng: &mut Rng) -> u32 {
        self.0[rng.below(self.0.len())].0
    }
}

/// Simbolos distintos de un alfabeto de `alpha`, sacados de `pick`.
fn distinct(rng: &mut Rng, n: usize, alpha: usize, mut pick: impl FnMut(&mut Rng) -> u32) -> Vec<u32> {
    let mut v: Vec<u32> = Vec::new();
    let mut tries = 0;
    while v.len() < n.min(alpha) {
        let s = pick(rng) % alpha as u32;
        tries += 1;
        if !v.contains(&s) {
            v.push(s);
        } else if tries > 100 {
            let free = (0..alpha as u32).find(|s| !v.contains(s));
            v.extend(free);
        }
    }
    v
}

/// Codigo simple (1 a 4 simbolos) escrito en `w`.
fn simple_code(w: &mut W, rng: &mut Rng, alpha: usize, syms: &[u32]) -> Code {
    w.put(1, 2);
    w.put(syms.len() as u32 - 1, 2);
    let abits = (usize::BITS - (alpha - 1).leading_zeros()).max(1);
    for &s in syms {
        w.put(s, abits);
    }
    let lens: &[u32] = match syms.len() {
        1 => &[0],
        2 => &[1, 1],
        3 => &[1, 2, 2],
        _ => {
            let deep = rng.one_in(2);
            w.put(u32::from(deep), 1);
            if deep { &[1, 2, 3, 3] } else { &[2, 2, 2, 2] }
        }
    };
    Code::canonical(syms.iter().copied().zip(lens.iter().copied()).collect())
}

/// Codigo complejo completo con esos simbolos (2 o mas) y longitudes al azar hasta 15 bits, para
/// llegar a las subtablas.
fn complex_code(w: &mut W, rng: &mut Rng, syms: &[u32]) -> Code {
    // Longitudes de un arbol completo: se parte una hoja al azar (a menudo la mas honda).
    let mut lens = vec![1u32, 1];
    while lens.len() < syms.len() {
        let mut i = rng.below(lens.len());
        if rng.one_in(2) {
            i = (0..lens.len()).filter(|&j| lens[j] < 15).max_by_key(|&j| lens[j]).unwrap_or(i);
        }
        if lens[i] < 15 {
            lens[i] += 1;
            lens.push(lens[i]);
        }
    }
    let mut by_sym: Vec<(u32, u32)> = syms.iter().copied().zip(lens).collect();
    by_sym.sort();
    // HSKIP 0 y el codigo de longitudes: 4 bits para cada una de 0 a 15 (16 y 17, sin usar).
    w.put(0, 2);
    for &o in CL_ORDER.iter() {
        let v = if o < 16 { 4 } else { 0 };
        let idx = (0..16).find(|&i| CL_PFX_VAL[i] == v).unwrap();
        w.put(idx as u32, CL_PFX_LEN[idx] as u32);
    }
    let last = by_sym.last().unwrap().0;
    for s in 0..=last {
        let l = by_sym.iter().find(|e| e.0 == s).map_or(0, |e| e.1);
        w.put(l.reverse_bits() >> 28, 4);
    }
    Code::canonical(by_sym)
}

fn any_code(w: &mut W, rng: &mut Rng, alpha: usize, pick: impl FnMut(&mut Rng) -> u32) -> Code {
    if rng.one_in(3) && alpha >= 2 {
        let most = if rng.one_in(4) { 40 } else { 8 };
        let n = 2 + rng.below(most);
        let syms = distinct(rng, n, alpha, pick);
        complex_code(w, rng, &syms)
    } else {
        let n = 1 + rng.below(4);
        let syms = distinct(rng, n, alpha, pick);
        simple_code(w, rng, alpha, &syms)
    }
}

/// Bloques de una categoria: los codigos de tipo y de cuenta y el estado.
struct Blocks {
    n: u32,
    codes: Option<(Code, Code)>,
    bt: u32,
    btp: u32,
    left: u32,
}

impl Blocks {
    fn header(w: &mut W, rng: &mut Rng) -> Blocks {
        let n = if rng.one_in(3) { 2 + rng.below(3) as u32 } else { 1 };
        w.varlen(n);
        let mut b = Blocks { n, codes: None, bt: 0, btp: 1, left: u32::MAX };
        if n >= 2 {
            let types = any_code(w, rng, n as usize + 2, |r| r.next() as u32);
            // Cuentas cortas (cambios frecuentes) y a veces larga, con 24 bits extra.
            let count = any_code(w, rng, 26, |r| if r.one_in(12) { 25 } else { r.below(6) as u32 });
            b.left = Self::count(w, rng, &count);
            b.codes = Some((types, count));
        }
        b
    }

    fn count(w: &mut W, rng: &mut Rng, code: &Code) -> u32 {
        let c = code.pick(rng);
        code.emit(w, c);
        let bits = BC_EXTRA[c as usize] as u32;
        let x = if bits > 12 { rng.below(3000) as u32 } else { rng.below(1 << bits) as u32 };
        w.put(x, bits);
        BC_BASE[c as usize] + x
    }

    fn state(&self) -> (u32, u32, u32) {
        (self.bt, self.btp, self.left)
    }

    fn restore(&mut self, s: (u32, u32, u32)) {
        (self.bt, self.btp, self.left) = s;
    }

    /// Antes de leer un elemento: cambia de bloque si se acabo la cuenta.
    fn next(&mut self, w: &mut W, rng: &mut Rng) {
        if self.left == 0 {
            let (types, count) = self.codes.as_ref().unwrap();
            let t = types.pick(rng);
            types.emit(w, t);
            let mut nt = match t {
                0 => self.btp,
                1 => self.bt + 1,
                _ => t - 2,
            };
            if nt >= self.n {
                nt -= self.n;
            }
            self.btp = self.bt;
            self.bt = nt;
            self.left = Self::count(w, rng, count);
        }
        self.left -= 1;
    }
}

/// Estado del flujo que se genera: sus bits y lo que debe salir.
struct Gen {
    w: W,
    out: Vec<u8>,
    window: usize,
    rb: [u32; 4],
}

/// Un meta-bloque comprimido: codigos.
struct Codes {
    modes: Vec<u8>,
    lit_map: Vec<u8>,
    dist_map: Vec<u8>,
    lit: Vec<Code>,
    cmd: Vec<Code>,
    dist: Vec<Code>,
    npostfix: u32,
    ndirect: u32,
}

impl Gen {
    fn new(wbits: u32) -> Gen {
        let mut w = W::default();
        match wbits {
            16 => w.put(0, 1),
            17 => w.put(1, 7),
            18..=24 => {
                w.put(1, 1);
                w.put(wbits - 17, 3);
            }
            _ => {
                w.put(1, 4);
                w.put(wbits - 8, 3);
            }
        }
        Gen { w, out: Vec::new(), window: (1 << wbits) - 16, rb: [16, 15, 11, 4] }
    }

    fn meta_header(w: &mut W, mlen: usize, last: bool) {
        assert!((1..=1 << 20).contains(&mlen));
        w.put(u32::from(last), 1);
        if last {
            w.put(0, 1); // no vacio
        }
        let nibbles = if mlen <= 1 << 16 { 4 } else { 5 };
        w.put(nibbles - 4, 2);
        w.put(mlen as u32 - 1, 4 * nibbles);
    }

    fn uncompressed(&mut self, rng: &mut Rng, n: usize) {
        Self::meta_header(&mut self.w, n, false);
        self.w.put(1, 1);
        self.w.align();
        for _ in 0..n {
            let b = b'a' + rng.below(8) as u8;
            self.w.put(u32::from(b), 8);
            self.out.push(b);
        }
    }

    fn metadata(&mut self, rng: &mut Rng) {
        let n = rng.below(4) as u32;
        self.w.put(0, 1);
        self.w.put(3, 2);
        self.w.put(0, 1);
        self.w.put(u32::from(n > 0), 2);
        if n > 0 {
            self.w.put(n - 1, 8);
        }
        self.w.align();
        for _ in 0..n {
            self.w.put(rng.next() as u32 & 0xff, 8);
        }
    }

    /// El flujo entero; si el ultimo meta-bloque no iba marcado (`ended`), con uno vacio detras.
    fn finish(mut self, ended: bool) -> (Vec<u8>, Vec<u8>) {
        if !ended {
            self.w.put(3, 2);
        }
        (self.w.bytes(), self.out)
    }

    /// Un meta-bloque comprimido de hasta `commands` ordenes. Con `hostile`, puede acabar en una
    /// orden o una distancia imposibles, o declarar menos de lo que sale (entonces lo que debe
    /// salir no se sabe: solo vale la comparacion con el camino lento). `last`: es el ultimo del
    /// flujo (su anillo se dimensiona justo); devuelve si quedo escrito asi.
    fn compressed(&mut self, rng: &mut Rng, commands: usize, hostile: bool, last: bool) -> bool {
        let start = self.out.len();
        let mut head = W::default();
        let h = &mut head;
        let mut lit_blocks = Blocks::header(h, rng);
        let mut cmd_blocks = Blocks::header(h, rng);
        let mut dist_blocks = Blocks::header(h, rng);
        let npostfix = rng.below(4) as u32;
        let nd = if rng.one_in(2) { 0 } else { rng.below(16) as u32 };
        h.put(npostfix, 2);
        h.put(nd, 4);
        let ndirect = nd << npostfix;
        let modes: Vec<u8> = (0..lit_blocks.n).map(|_| rng.below(4) as u8).collect();
        for &m in &modes {
            h.put(u32::from(m), 2);
        }
        let map = |h: &mut W, rng: &mut Rng, size: usize| -> (u32, Vec<u8>) {
            let n = if rng.one_in(2) { 1 } else { 2 + rng.below(3) as u32 };
            h.varlen(n);
            if n == 1 {
                return (1, vec![0; size]);
            }
            h.put(0, 1); // sin RLE
            let syms: Vec<u32> = (0..n).collect();
            let code = simple_code(h, rng, n as usize, &syms);
            let mut v: Vec<u8> = (0..size).map(|_| rng.below(n as usize) as u8).collect();
            // A veces un tipo de bloque con un solo arbol en todos sus contextos (literales sin
            // calcularlos) junto a otros que si los miran.
            for block in v.chunks_mut(64).filter(|b| b.len() == 64) {
                if rng.one_in(2) {
                    block.fill(block[0]);
                }
            }
            for &x in &v {
                code.emit(h, u32::from(x));
            }
            h.put(0, 1); // sin IMTF
            (n, v)
        };
        let (ntl, lit_map) = map(h, rng, 64 * lit_blocks.n as usize);
        let (ntd, dist_map) = map(h, rng, 4 * dist_blocks.n as usize);
        let lit = (0..ntl).map(|_| any_code(h, rng, 256, |r| if r.one_in(2) { b'a' as u32 + r.below(26) as u32 } else { r.next() as u32 })).collect();
        let cmd = (0..cmd_blocks.n)
            .map(|_| {
                any_code(h, rng, 704, |r| {
                    // Sobre todo ordenes de inserciones y copias cortas, con y sin distancia.
                    let cells = if r.one_in(5) { 13 } else { 6 };
                    let cell = [0, 2, 1, 3, 2, 3, 4, 5, 6, 7, 8, 9, 10][r.below(cells)];
                    let small = if r.one_in(4) { 8 } else { 6 };
                    (cell << 6 | r.below(small) << 3 | r.below(8)) as u32
                })
            })
            .collect();
        let dalpha = 16 + ndirect as usize + (48usize << npostfix);
        let dist = (0..ntd)
            .map(|_| {
                any_code(h, rng, dalpha, |r| {
                    if r.one_in(3) {
                        return r.below(16) as u32;
                    }
                    let codes = if r.one_in(8) { 48 << npostfix } else { 14 << npostfix };
                    (16 + r.below(ndirect as usize + codes)) as u32
                })
            })
            .collect();
        let c = Codes { modes, lit_map, dist_map, lit, cmd, dist, npostfix, ndirect };

        let mut body = W::default();
        let w = &mut body;
        for n in 0..commands {
            if self.out.len() - start > 6000 {
                break;
            }
            let mark = (w.0.len(), cmd_blocks.state(), dist_blocks.state());
            cmd_blocks.next(w, rng);
            let cmd_code = &c.cmd[cmd_blocks.bt as usize];
            let cmd = cmd_code.pick(rng) as usize;
            cmd_code.emit(w, cmd as u32);
            let cell = cmd >> 6;
            let ic = CELL_INS[cell] as usize + ((cmd >> 3) & 7);
            let cc = CELL_COPY[cell] as usize + (cmd & 7);
            let mut extra = |w: &mut W, bits: u8| {
                let bits = u32::from(bits);
                let x = if bits > 9 || (bits > 5 && !rng.one_in(6)) { rng.below(40) } else { rng.below(1 << bits) } as u32;
                w.put(x, bits);
                x
            };
            let ins = INS_BASE[ic] + extra(w, INS_EXTRA[ic]);
            let copy = COPY_BASE[cc] + extra(w, COPY_EXTRA[cc]);
            for _ in 0..ins {
                lit_blocks.next(w, rng);
                let bt = lit_blocks.bt as usize;
                let back = |k: usize| self.out.len().checked_sub(k).map_or(0, |i| self.out[i] as usize);
                let (p1, p2) = (back(1), back(2));
                let ctx = match c.modes[bt] {
                    0 => p1 & 63,
                    1 => p1 >> 2,
                    2 => (LUT0[p1] | LUT1[p2]) as usize,
                    _ => ((LUT2[p1] << 3) | LUT2[p2]) as usize,
                };
                let code = &c.lit[c.lit_map[bt * 64 + ctx] as usize];
                let v = code.pick(rng);
                code.emit(w, v);
                self.out.push(v as u8);
            }
            let final_one = n + 1 == commands || self.out.len() - start > 6000;
            // El meta-bloque puede acabar tras los literales, sin distancia.
            if ins > 0 && (final_one && rng.one_in(2)) {
                break;
            }
            let before_distance = w.0.len();
            if !self.distance(w, rng, &c, &mut dist_blocks, cmd, copy, hostile) {
                // Ninguna distancia posible: el meta-bloque acaba tras los literales (sin lo que se
                // hubiera escrito de la distancia) o, sin literales, antes de esta orden.
                if !hostile {
                    w.0.truncate(if ins == 0 { mark.0 } else { before_distance });
                    if ins == 0 {
                        cmd_blocks.restore(mark.1);
                        dist_blocks.restore(mark.2);
                    }
                }
                break;
            }
        }
        let mut mlen = self.out.len() - start;
        if hostile && mlen > 1 && rng.one_in(3) {
            mlen -= 1 + rng.below(mlen - 1);
        }
        if mlen == 0 {
            self.metadata(rng);
            return false;
        }
        Self::meta_header(&mut self.w, mlen, last);
        if !last {
            self.w.put(0, 1); // comprimido
        }
        self.w.0.extend(head.0);
        self.w.0.extend(body.0);
        last
    }

    /// Distancia de una orden y su copia. `false` si no queda ninguna posible (la orden queda a
    /// medias y el meta-bloque acaba ahi: con `hostile`, escrita).
    fn distance(&mut self, w: &mut W, rng: &mut Rng, c: &Codes, blocks: &mut Blocks, cmd: usize, copy: u32, hostile: bool) -> bool {
        let max_dist = self.window.min(self.out.len()) as i64;
        let mut tree = None;
        if cmd >= 128 {
            blocks.next(w, rng);
            let ctx = (copy.min(5) as usize).saturating_sub(2).min(3);
            tree = Some(&c.dist[c.dist_map[blocks.bt as usize * 4 + ctx] as usize]);
        }
        let mut scratch = [0u8; 64];
        for attempt in 0..30 {
            let dcode = tree.map_or(0, |t| t.pick(rng));
            let mut nbits = 0;
            let mut extra = 0;
            let (dist, push): (i64, bool) = if dcode < 16 {
                let k = dcode as usize;
                let base = [3, 2, 1, 0, 3, 3, 3, 3, 3, 3, 2, 2, 2, 2, 2, 2][k];
                let delta = [0, 0, 0, 0, -1, 1, -2, 2, -3, 3, -1, 1, -2, 2, -3, 3][k];
                (i64::from(self.rb[base]) + delta, dcode != 0)
            } else if dcode < 16 + c.ndirect {
                (i64::from(dcode - 15), true)
            } else {
                let dc = dcode - 16 - c.ndirect;
                nbits = 1 + (dc >> (c.npostfix + 1));
                let h = dc >> c.npostfix;
                let l = dc & ((1 << c.npostfix) - 1);
                let off = ((2 + (h & 1)) << nbits) - 4;
                extra = rng.below(1 << nbits.min(11)) as u32;
                (((i64::from(off + extra)) << c.npostfix) + i64::from(l + c.ndirect + 1), true)
            };
            let in_window = dist > 0 && dist <= max_dist;
            let word = if dist > max_dist && (4..=24).contains(&copy) && ((dist - max_dist - 1) >> NDBITS[copy as usize]) < 121 {
                // Una palabra vacia como ultima cosa del meta-bloque dejaria la distancia sin leer: aqui
                // no se usa (la cubre `every_dictionary_transform`).
                Some(dictionary_word(&mut scratch, dist, max_dist, copy).unwrap()).filter(|&n| n > 0)
            } else {
                None
            };
            let possible = in_window || word.is_some();
            // Sin codigo (distancia implicita) solo hay una; hostil: a veces se deja lo imposible.
            if !possible && !(hostile && (tree.is_none() || attempt == 29 || rng.one_in(6))) {
                if tree.is_none() {
                    break;
                }
                continue;
            }
            if let Some(t) = tree {
                t.emit(w, dcode);
            }
            w.put(extra, nbits);
            if in_window {
                for _ in 0..copy {
                    self.out.push(self.out[self.out.len() - dist as usize]);
                }
                if push {
                    self.rb = [self.rb[1], self.rb[2], self.rb[3], dist as u32];
                }
            } else if let Some(n) = word {
                self.out.extend_from_slice(&scratch[..n]);
            }
            return possible;
        }
        false
    }
}

/// Flujo al azar (valido salvo `hostile`) y lo que debe salir de el.
fn stream(rng: &mut Rng, hostile: bool) -> (Vec<u8>, Vec<u8>) {
    let wbits = [10, 10, 11, 12, 16, 17, 18, 22, 24][rng.below(9)];
    let mut g = Gen::new(wbits);
    let mut ended = false;
    let blocks = 1 + rng.below(3);
    for k in 0..blocks {
        match rng.below(10) {
            0 => g.metadata(rng),
            1 => {
                let n = 1 + rng.below(if wbits < 12 { 2500 } else { 300 });
                g.uncompressed(rng, n);
            }
            _ => {
                let most = if rng.one_in(3) { 120 } else { 12 };
                let n = 1 + rng.below(most);
                let last = k + 1 == blocks && rng.one_in(2);
                ended = g.compressed(rng, n, hostile, last);
            }
        }
    }
    g.finish(ended)
}

fn iterations(n: u32) -> u32 {
    std::env::var("RSM_FUZZ_ITERS").ok().and_then(|v| v.parse::<u32>().ok()).map_or(n, |k| n * k.div_ceil(400))
}

/// Flujos validos: ambos caminos dan lo que el generador dice, partidos en cualquier byte, con la
/// entrada a goteo y con piezas de salida pequenas.
#[test]
fn generated_streams_split_at_every_byte() {
    let mut rng = Rng(0x5eed_1234_abcd_0001);
    let mut bytes = 0;
    for n in 0..iterations(150) {
        let (data, want) = stream(&mut rng, false);
        let what = format!("flujo {n}");
        let (out, err) = same_as_slow(&data, Split::All, usize::MAX, MAX, &what);
        assert!(err.is_none() && out == want, "{what}: {err:?}, {} de {} bytes", out.len(), want.len());
        bytes += out.len();
        let step = 1 + data.len() / 300;
        for k in (0..=data.len()).step_by(step) {
            same_as_slow(&data, Split::At(k), usize::MAX, MAX, &what);
        }
        for k in [1, 2, 3, 7, 31, 32, 33, 64] {
            same_as_slow(&data, Split::Every(k), usize::MAX, MAX, &what);
        }
        for piece in [1, 2, 7, 16, 33, 100, 257, 1000, 1024] {
            same_as_slow(&data, Split::All, piece, MAX, &what);
            same_as_slow(&data, Split::Every(1 + rng.below(90)), piece, MAX, &what);
        }
    }
    assert!(bytes > 100_000, "{bytes}");
}

/// Entrada cortada en cada byte y tope de salida en cada punto: la falta de sitio o de entrada en
/// medio de una orden da lo mismo por los dos caminos.
#[test]
fn generated_streams_cut_and_limited_everywhere() {
    let mut rng = Rng(0x5eed_1234_abcd_0002);
    for n in 0..iterations(60) {
        let (data, want) = stream(&mut rng, false);
        let what = format!("flujo {n}");
        let step = 1 + data.len() / 500;
        for k in (0..data.len()).step_by(step) {
            let (out, err) = same_as_slow(&data[..k], Split::All, usize::MAX, MAX, &what);
            assert!(err.is_some() && want.starts_with(&out), "{what} cortado en {k}: {err:?}");
        }
        let step = 1 + want.len() / 400;
        for max in (0..want.len()).step_by(step) {
            let (_, err) = same_as_slow(&data, Split::All, usize::MAX, max, &what);
            assert_eq!(err, Some(Error::OutputLimit), "{what} tope {max}");
            same_as_slow(&data, Split::Every(1 + max % 61), 1 + max % 300, max, &what);
        }
    }
}

/// Flujos hostiles (distancias, longitudes y palabras imposibles, meta-bloques que declaran de
/// menos) y flujos danados: mismo error y misma salida parcial por los dos caminos.
#[test]
fn hostile_streams_fail_alike() {
    let mut rng = Rng(0x5eed_1234_abcd_0003);
    let mut errors = std::collections::BTreeSet::new();
    for n in 0..iterations(1500) {
        let (mut data, _) = stream(&mut rng, n % 3 != 0);
        if n % 3 == 0 || rng.one_in(8) {
            for _ in 0..1 + rng.below(3) {
                let p = rng.below(data.len());
                data[p] ^= 1 << rng.below(8);
            }
        }
        let what = format!("flujo {n}");
        let (out, err) = same_as_slow(&data, Split::All, usize::MAX, 1 << 17, &what);
        same_as_slow(&data, Split::Every(1 + rng.below(70)), usize::MAX, 1 << 17, &what);
        same_as_slow(&data, Split::At(rng.below(data.len() + 1)), 1 + rng.below(500), 1 << 17, &what);
        if !out.is_empty() {
            same_as_slow(&data, Split::All, usize::MAX, rng.below(out.len()), &what);
        }
        errors.insert(err.map(|e| e.to_string()));
    }
    for m in ["insercion excede", "copia excede", "palabra excede", "distancia no positiva", "longitud de diccionario", "transformacion de diccionario"] {
        assert!(errors.iter().flatten().any(|e| e.contains(m)), "ningun flujo llega a {m:?}: {errors:?}");
    }
}

/// Una referencia al diccionario detras de `lit` literales: transformacion `ti`, palabra `idx` de
/// longitud `len`. Con `pad`, mas ordenes detras para que la referencia la lea el camino rapido.
fn dictionary_stream(len: u32, ti: u32, idx: u32, lit: u32, pad: bool) -> (Vec<u8>, Vec<u8>) {
    let max_dist = lit as i64;
    let dist = max_dist + 1 + i64::from(ti << NDBITS[len as usize] | idx);
    let mut word = [0u8; 64];
    let n = dictionary_word(&mut word, dist, max_dist, len).unwrap();
    let mut out = vec![b'q'; lit as usize];
    out.extend_from_slice(&word[..n]);
    // Codigo de distancia sin directas ni postfijo que da `dist`.
    let d = dist as u32 + 3;
    let nbits = 30 - d.leading_zeros();
    let dcode = 16 + 2 * (nbits - 1) + ((d >> nbits) & 1);
    let extra = d - ((2 + ((d >> nbits) & 1)) << nbits);
    // Una palabra que se queda en nada (transformaciones que omiten todo) necesita algo detras:
    // si no, el meta-bloque acabaria con los literales y la referencia no se leeria.
    let tail: u32 = if pad { 1999 } else { u32::from(n == 0) };
    out.resize(out.len() + tail as usize, b'z');

    let mut w = W::default();
    w.put(0, 1); // WBITS 16
    Gen::meta_header(&mut w, out.len(), false);
    w.put(0, 1); // comprimido
    for _ in 0..3 {
        w.put(0, 1);
    }
    w.put(0, 6); // NPOSTFIX y NDIRECT
    w.put(0, 2);
    w.put(0, 2); // un arbol de literales y uno de distancias
    let mut rng = Rng(1);
    // Literales 'q' y 'z'.
    let lits = simple_code(&mut w, &mut rng, 256, &[u32::from(b'q'), u32::from(b'z')]);
    // Ordenes con distancia: la de la referencia y otra de relleno (un literal y 2 bytes).
    let ic = (0..24).rev().find(|&i| INS_BASE[i] <= lit).unwrap();
    let cc = (0..24).rev().find(|&i| COPY_BASE[i] <= len).unwrap();
    let cell = (2..11)
        .find(|&c| (CELL_INS[c] as usize..CELL_INS[c] as usize + 8).contains(&ic) && (CELL_COPY[c] as usize..CELL_COPY[c] as usize + 8).contains(&cc))
        .unwrap();
    let cmd = (cell << 6 | (ic - CELL_INS[cell] as usize) << 3 | (cc - CELL_COPY[cell] as usize)) as u32;
    let filler = 128 | 1 << 3; // inserta 1, copia 2, con distancia
    let cmds = simple_code(&mut w, &mut rng, 704, &[cmd, filler]);
    let dists = simple_code(&mut w, &mut rng, 64, &[dcode, 16]);
    cmds.emit(&mut w, cmd);
    w.put(lit - INS_BASE[ic], INS_EXTRA[ic] as u32);
    w.put(len - COPY_BASE[cc], COPY_EXTRA[cc] as u32);
    for _ in 0..lit {
        lits.emit(&mut w, u32::from(b'q'));
    }
    dists.emit(&mut w, dcode);
    w.put(extra, nbits);
    // Relleno: un literal 'z' y una copia a distancia 1 (codigo 16 con extra 0), de 3 en 3.
    let mut left = tail;
    while left > 0 {
        cmds.emit(&mut w, filler);
        lits.emit(&mut w, u32::from(b'z'));
        left -= 1;
        if left > 0 {
            dists.emit(&mut w, 16);
            w.put(0, 1);
            left = left.checked_sub(2).expect("relleno multiplo de 3 mas 1");
        }
    }
    w.put(3, 2);
    (w.bytes(), out)
}

/// Cada transformacion con cada longitud de palabra, cerca del final de la entrada y lejos.
#[test]
fn every_dictionary_transform() {
    let mut rng = Rng(9);
    for len in 4..=24u32 {
        for ti in 0..121u32 {
            let idx = rng.below(1 << NDBITS[len as usize]) as u32;
            let lit = 1 + rng.below(5) as u32;
            for pad in [false, true] {
                if pad && (ti + len) % 8 != 0 {
                    continue;
                }
                let (data, want) = dictionary_stream(len, ti, idx, lit, pad);
                let what = format!("longitud {len} transformacion {ti}");
                let (out, err) = same_as_slow(&data, Split::All, usize::MAX, MAX, &what);
                assert!(err.is_none() && out == want, "{what}: {err:?} {out:?} frente a {want:?}");
                // Sin sitio para la palabra: no sale ni un byte de mas.
                let (out, err) = same_as_slow(&data, Split::All, usize::MAX, lit as usize, &what);
                assert!(err == Some(Error::OutputLimit) && out.len() == lit as usize, "{what}: {err:?} {}", out.len());
            }
        }
    }
}

/// Tamanos de ventana no admitidos.
#[test]
fn large_window_is_rejected() {
    for split in [Split::All, Split::Every(1)] {
        let mut w = W::default();
        w.put(1, 4);
        w.put(1, 3);
        w.put(0, 32);
        let (out, err) = decode(&w.bytes(), split, usize::MAX, MAX, false);
        assert_eq!((out.len(), err), (0, Some(Error::Unsupported("ventana grande de brotli"))));
    }
}
