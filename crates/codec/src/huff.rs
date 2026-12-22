//! Tablas de Huffman canonicas de dos niveles, validas para deflate y brotli.

use crate::Error;
use crate::bits::Bits;

const LINK: u32 = 0x80;

thread_local! {
    /// Trabajo de construir tablas en este hilo: longitudes leidas mas entradas de tabla escritas.
    static TABLE_WORK: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Trabajo fijo de leer la cabecera de un bloque o meta-bloque, o un codigo de prefijo aunque
/// no haya tabla que construir.
pub(crate) const HEADER_WORK: usize = 16;

/// Trabajo acumulado de construir tablas en este hilo (ver [`crate::Decoder::table_work`]).
pub(crate) fn table_work() -> u64 {
    TABLE_WORK.with(std::cell::Cell::get)
}

/// Anota trabajo de cabeceras y tablas que no pasa por [`Huff::build`].
pub(crate) fn add_work(n: usize) {
    TABLE_WORK.with(|w| w.set(w.get().wrapping_add(n as u64)));
}
const INVALID: u32 = 0xff;

pub(crate) struct Huff {
    table: Vec<u32>,
    root: u32,
}

impl Huff {
    /// Construye desde longitudes por simbolo. `complete` exige codigo completo;
    /// si no, se admite incompleto (las entradas libres fallan al decodificar).
    pub fn build(lengths: &[u8], root: u32, complete: bool) -> Result<Huff, Error> {
        let mut h = Huff { table: Vec::new(), root };
        h.rebuild(lengths, root, complete)?;
        Ok(h)
    }

    /// Como [`Huff::build`] pero reutilizando la tabla (inflate, un juego por bloque): sin
    /// reservas salvo que la tabla crezca, y sin arreglos auxiliares.
    pub fn rebuild(&mut self, lengths: &[u8], root: u32, complete: bool) -> Result<(), Error> {
        self.table.clear();
        fill(&mut self.table, lengths, root, complete)?;
        self.root = root;
        Ok(())
    }

    /// Decodifica un simbolo. Requiere `refill` previo para tener bits.
    #[inline(always)]
    pub fn decode(&self, b: &mut Bits) -> Result<u32, Error> {
        let v = b.peek();
        let mut e = self.table[(v as usize) & ((1usize << self.root) - 1)];
        if e & LINK != 0 {
            if e & 0xff == INVALID {
                return Err(self.bad(b));
            }
            let sb = e & 0x7f;
            let idx = (e >> 8) as usize + (((v >> self.root) as usize) & ((1usize << sb) - 1));
            e = self.table[idx];
        }
        let len = e & 0xff;
        if len > 15 {
            return Err(self.bad(b));
        }
        b.consume(len)?;
        Ok(e >> 8)
    }

    /// Como [`Huff::decode`] con al menos 15 bits ya en el acumulador (bucles rapidos): ni falta
    /// de bits que mirar ni longitud que comprobar aparte (una entrada invalida tiene `LINK`).
    #[inline(always)]
    pub fn decode_filled(&self, b: &mut Bits) -> Result<u32, Error> {
        debug_assert!(b.avail() >= 15);
        let v = b.peek();
        let mut e = self.table[(v as usize) & ((1usize << self.root) - 1)];
        if e & LINK != 0 {
            if e & 0xff == INVALID {
                return Err(Error::Corrupt("codigo huffman invalido"));
            }
            let sb = e & 0x7f;
            let idx = (e >> 8) as usize + (((v >> self.root) as usize) & ((1usize << sb) - 1));
            e = self.table[idx];
            if e & LINK != 0 {
                return Err(Error::Corrupt("codigo huffman invalido"));
            }
        }
        b.consume_unchecked(e & 0xff);
        Ok(e >> 8)
    }

    #[cold]
    fn bad(&self, b: &Bits) -> Error {
        if b.avail() < 15 { Error::Truncated } else { Error::Corrupt("codigo huffman invalido") }
    }
}

/// Escribe la tabla de un codigo al final de `table` (desde `base = table.len()`). Los enlaces a
/// subtablas son relativos a `base`, asi que varias tablas comparten un mismo bufer.
fn fill(table: &mut Vec<u32>, lengths: &[u8], root: u32, complete: bool) -> Result<(), Error> {
    debug_assert!((5..=11).contains(&root));
    add_work(lengths.len());
    let base = table.len();
    let mut count = [0u32; 16];
    let mut longest = 0u8;
    each_used(lengths, |_, l| {
        longest = longest.max(l);
        count[usize::from(l & 15)] += 1;
    });
    if longest > 15 {
        return Err(Error::Corrupt("longitud de codigo"));
    }
    let mut left: i64 = 1;
    for c in &count[1..] {
        left = (left << 1) - *c as i64;
        if left < 0 {
            return Err(Error::Corrupt("codigo sobresuscrito"));
        }
    }
    if complete && left != 0 {
        return Err(Error::Corrupt("codigo incompleto"));
    }
    let mut next = [0u32; 16];
    let mut code = 0u32;
    for l in 1..16 {
        code = (code + count[l - 1]) << 1;
        next[l] = code;
    }
    let size = 1usize << root;
    let rmask = (size - 1) as u32;
    let first = next;
    if count[root as usize + 1..].iter().all(|&c| c == 0) {
        // Sin codigos mas largos que la raiz: ni subtablas ni segunda pasada.
        table.resize(base + size, INVALID);
    } else {
        // Primera pasada: en cada entrada raiz, los bits de la subtabla que cuelga de ella (0 si
        // ninguna). Sin arreglos aparte: brotli construye decenas de tablas pequenas por flujo.
        table.resize(base + size, 0);
        each_used(lengths, |_, l| {
            if l as u32 > root {
                let c = next[l as usize];
                next[l as usize] += 1;
                let rev = c.reverse_bits() >> (32 - l as u32);
                let p = (rev & rmask) as usize;
                table[base + p] = table[base + p].max(u32::from(l) - root);
            }
        });
        let mut off = size;
        for e in table[base..].iter_mut() {
            if *e > 0 {
                let sb = *e;
                *e = LINK | sb | ((off as u32) << 8);
                off += 1 << sb;
            } else {
                *e = INVALID;
            }
        }
        table.resize(base + off, INVALID);
    }
    let mut next = first;
    each_used(lengths, |sym, l| {
        let l = l as u32;
        let c = next[l as usize];
        next[l as usize] += 1;
        let rev = c.reverse_bits() >> (32 - l);
        let e = ((sym as u32) << 8) | l;
        if l <= root {
            let mut i = rev as usize;
            while i < size {
                table[base + i] = e;
                i += 1 << l;
            }
        } else {
            let link = table[base + (rev & rmask) as usize];
            let sb = link & 0x7f;
            let off = (link >> 8) as usize;
            let step = 1usize << (l - root);
            let mut i = (rev >> root) as usize;
            while i < (1usize << sb) {
                table[base + off + i] = e;
                i += step;
            }
        }
    });
    add_work(table.len() - base);
    Ok(())
}

/// Llama a `f(simbolo, longitud)` con cada simbolo de longitud no nula. Los alfabetos grandes de
/// brotli (704 ordenes) tienen casi todas a cero: se saltan de 8 en 8.
#[inline(always)]
fn each_used(lengths: &[u8], mut f: impl FnMut(usize, u8)) {
    let mut chunks = lengths.chunks_exact(8);
    let mut at = 0;
    for c in &mut chunks {
        if c.iter().any(|&l| l != 0) {
            for (i, &l) in c.iter().enumerate() {
                if l != 0 {
                    f(at + i, l);
                }
            }
        }
        at += 8;
    }
    for (i, &l) in chunks.remainder().iter().enumerate() {
        if l != 0 {
            f(at + i, l);
        }
    }
}

/// Un codigo dentro de un bufer compartido ([`Tree::build`]): donde empieza su tabla y sus bits
/// de raiz. Brotli lee decenas o cientos de codigos por meta-bloque: con un bufer por
/// meta-bloque, reutilizado, no hay una reserva por codigo.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tree {
    off: u32,
    root: u32,
}

impl Tree {
    /// Codigo de un unico simbolo que ocupa 0 bits.
    pub fn single(table: &mut Vec<u32>, sym: u32) -> Tree {
        let off = table.len() as u32;
        table.push(sym << 8);
        Tree { off, root: 0 }
    }

    /// Como [`Huff::build`], al final de `table`. Si falla, `table` queda como estaba.
    pub fn build(table: &mut Vec<u32>, lengths: &[u8], root: u32, complete: bool) -> Result<Tree, Error> {
        let off = table.len();
        match fill(table, lengths, root, complete) {
            Ok(()) => Ok(Tree { off: off as u32, root }),
            Err(e) => {
                table.truncate(off);
                Err(e)
            }
        }
    }

    /// Decodifica un simbolo con la tabla en `table`. Requiere `refill` previo.
    #[inline(always)]
    pub fn decode(self, table: &[u32], b: &mut Bits) -> Result<u32, Error> {
        let v = b.peek();
        let base = self.off as usize;
        let mut e = table[base + ((v as usize) & ((1usize << self.root) - 1))];
        if e & LINK != 0 {
            if e & 0xff == INVALID {
                return Err(bad(b));
            }
            let sb = e & 0x7f;
            let idx = base + (e >> 8) as usize + (((v >> self.root) as usize) & ((1usize << sb) - 1));
            e = table[idx];
        }
        let len = e & 0xff;
        if len > 15 {
            return Err(bad(b));
        }
        b.consume(len)?;
        Ok(e >> 8)
    }

    /// Como [`Tree::decode`] con al menos 15 bits ya en el acumulador (bucles rapidos): una sola
    /// comprobacion de entrada invalida por nivel.
    #[inline(always)]
    pub fn decode_filled(self, table: &[u32], b: &mut Bits) -> Result<u32, Error> {
        debug_assert!(b.avail() >= 15);
        let v = b.peek();
        let base = self.off as usize;
        let mut e = table[base + ((v as usize) & ((1usize << self.root) - 1))];
        if e & LINK != 0 {
            if e & 0xff == INVALID {
                return Err(Error::Corrupt("codigo huffman invalido"));
            }
            let sb = e & 0x7f;
            let idx = base + (e >> 8) as usize + (((v >> self.root) as usize) & ((1usize << sb) - 1));
            e = table[idx];
            if e & LINK != 0 {
                return Err(Error::Corrupt("codigo huffman invalido"));
            }
        }
        b.consume_unchecked(e & 0xff);
        Ok(e >> 8)
    }
}

#[cold]
fn bad(b: &Bits) -> Error {
    if b.avail() < 15 { Error::Truncated } else { Error::Corrupt("codigo huffman invalido") }
}
