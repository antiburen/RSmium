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
/// Simbolos del alfabeto mayor (las ordenes de brotli).
const MAX_ALPHABET: usize = 704;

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
    debug_assert!(lengths.len() <= MAX_ALPHABET);
    let mut count = [0u32; 16];
    let mut longest = 0u8;
    each_used(lengths, |_, l| {
        longest = longest.max(l);
        count[usize::from(l & 15)] += 1;
    });
    if longest > 15 {
        return Err(Error::Corrupt("longitud de codigo"));
    }
    check(&count, complete)?;
    let mut at = first_of(&count);
    let mut sorted = [0u16; MAX_ALPHABET];
    each_used(lengths, |sym, l| {
        let k = &mut at[usize::from(l & 15)];
        sorted[*k as usize] = sym as u16;
        *k += 1;
    });
    place(table, base, &sorted, &count, u32::from(longest), root);
    Ok(())
}

/// El codigo no puede estar sobresuscrito ni, si `complete`, incompleto.
fn check(count: &[u32; 16], complete: bool) -> Result<(), Error> {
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
    Ok(())
}

/// Donde empiezan los simbolos de cada longitud al ordenarlos por ella.
fn first_of(count: &[u32; 16]) -> [u32; 16] {
    let mut at = [0u32; 16];
    for l in 2..16 {
        at[l] = at[l - 1] + count[l - 1];
    }
    at
}

/// Escribe la tabla desde `table[base..]` con los simbolos ordenados por longitud y, dentro de
/// ella, por valor (el orden de los codigos canonicos). El codigo ya esta comprobado.
fn place(table: &mut Vec<u32>, base: usize, sorted: &[u16], count: &[u32; 16], longest: u32, root: u32) {
    let size = 1usize << root;
    table.resize(base + size, INVALID);
    // La raiz, longitud a longitud doblando lo ya escrito: cada simbolo se escribe una vez y el
    // resto son copias de bloques (como la referencia de brotli). Lo libre queda invalido.
    let mut code = 0u32;
    let mut used = 0usize;
    let t = &mut table[base..];
    for l in 1..=root {
        code <<= 1;
        let half = 1usize << (l - 1);
        t.copy_within(..half, half);
        let n = count[l as usize] as usize;
        for &sym in &sorted[used..used + n] {
            t[(code.reverse_bits() >> (32 - l)) as usize] = u32::from(sym) << 8 | l;
            code += 1;
        }
        used += n;
    }
    // Los mas largos, en subtablas: los de un mismo prefijo van seguidos.
    let rmask = size - 1;
    let (mut prefix, mut off, mut sub, mut sub_end) = (usize::MAX, size, 0usize, 0usize);
    for l in root + 1..=longest {
        code <<= 1;
        let n = count[l as usize];
        for k in 0..n {
            let rev = (code.reverse_bits() >> (32 - l)) as usize;
            if rev & rmask != prefix {
                prefix = rev & rmask;
                let sb = sub_bits(count, code, l, n - k, root);
                table[base + prefix] = LINK | sb | ((off as u32) << 8);
                sub = base + off;
                off += 1 << sb;
                sub_end = base + off;
                table.resize(sub_end, INVALID);
            }
            let e = u32::from(sorted[used]) << 8 | l;
            let mut i = sub + (rev >> root);
            while i < sub_end {
                table[i] = e;
                i += 1 << (l - root);
            }
            used += 1;
            code += 1;
        }
    }
    add_work(table.len() - base);
}

/// Bits de la subtabla del prefijo (los `root` primeros bits) de `code`, de longitud `l`, del que
/// quedan `n` codigos de esa longitud por colocar: la longitud del ultimo codigo que cae en el.
fn sub_bits(count: &[u32; 16], code: u32, mut l: u32, mut n: u32, root: u32) -> u32 {
    // Huecos de longitud `l` que quedan bajo el prefijo.
    let mut space = (((code >> (l - root)) + 1) << (l - root)) - code;
    let mut last = l;
    loop {
        if n > 0 {
            last = l;
        }
        if n >= space || l == 15 {
            return last - root;
        }
        space -= n;
        space <<= 1;
        l += 1;
        n = count[l as usize];
    }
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

/// Los simbolos con codigo de un codigo de prefijo, en orden creciente, con sus longitudes: los
/// apunta quien las lee (brotli), y asi construir la tabla no recorre el alfabeto entero.
#[derive(Default)]
pub(crate) struct Lengths {
    /// `simbolo << 8 | longitud` (de 1 a 15).
    used: Vec<u32>,
    count: [u32; 16],
    /// Espacio para ordenarlos por longitud.
    sorted: Vec<u16>,
}

impl Lengths {
    pub fn clear(&mut self) {
        self.used.clear();
        self.count = [0; 16];
    }

    /// Los simbolos `sym..sym + n` (mayores que los anteriores) miden `len` (de 1 a 15).
    #[inline(always)]
    pub fn push(&mut self, sym: usize, n: usize, len: u8) {
        self.count[usize::from(len & 15)] += n as u32;
        for s in sym..sym + n {
            self.used.push((s as u32) << 8 | u32::from(len & 15));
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

    /// Codigo de un solo simbolo con la raiz entera (`1 << root` entradas de longitud 0), para
    /// leerlo con la misma raiz fija que los demas. Se cobran las entradas escritas.
    pub fn single_root(table: &mut Vec<u32>, sym: u32, root: u32) -> Tree {
        let off = table.len() as u32;
        add_work(1 << root);
        table.resize(table.len() + (1 << root), sym << 8);
        Tree { off, root }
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

    /// Como [`Tree::build`] con un codigo completo dado por sus simbolos (de un alfabeto de
    /// `alpha`).
    pub fn build_list(table: &mut Vec<u32>, lengths: &mut Lengths, alpha: usize, root: u32) -> Result<Tree, Error> {
        debug_assert!((5..=11).contains(&root));
        add_work(alpha);
        let Lengths { used, count, sorted } = lengths;
        check(count, true)?;
        let longest = (1..16).rev().find(|&l| count[l] != 0).unwrap_or(0) as u32;
        let mut at = first_of(count);
        sorted.clear();
        sorted.resize(used.len(), 0);
        for &u in used.iter() {
            let k = &mut at[(u & 15) as usize];
            sorted[*k as usize] = (u >> 8) as u16;
            *k += 1;
        }
        let off = table.len();
        place(table, off, sorted, count, longest, root);
        Ok(Tree { off: off as u32, root })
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

    /// Como [`Tree::decode`] con la raiz de 8 bits de todos los codigos de brotli (sin
    /// desplazamientos variables). Sin `CHECKED`, el llamador garantiza 15 bits en el acumulador.
    #[inline(always)]
    pub fn decode8<const CHECKED: bool>(self, table: &[u32], b: &mut Bits) -> Result<u32, Error> {
        debug_assert!(self.root == 8 && (CHECKED || b.avail() >= 15));
        let v = b.peek();
        let base = self.off as usize;
        let mut e = table[base + (v as usize & 0xff)];
        if e & LINK != 0 {
            if e & 0xff == INVALID {
                return Err(if CHECKED { bad(b) } else { Error::Corrupt("codigo huffman invalido") });
            }
            let sb = e & 0x7f;
            e = table[base + (e >> 8) as usize + ((v >> 8) as usize & ((1usize << sb) - 1))];
            if e & LINK != 0 {
                return Err(if CHECKED { bad(b) } else { Error::Corrupt("codigo huffman invalido") });
            }
        }
        if CHECKED {
            b.consume(e & 0xff)?;
        } else {
            b.consume_unchecked(e & 0xff);
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Lo que debe decodificar cada patron de 15 bits (LSB primero) segun el codigo canonico de
    /// `lengths`: (simbolo, longitud) o nada.
    fn canonical(lengths: &[u8]) -> Vec<Option<(u32, u32)>> {
        let mut want = vec![None; 1 << 15];
        let mut code = 0u32;
        for l in 1..=15u32 {
            code <<= 1;
            for (sym, _) in lengths.iter().enumerate().filter(|&(_, &x)| u32::from(x) == l) {
                let rev = code.reverse_bits() >> (32 - l);
                for high in 0..1u32 << (15 - l) {
                    want[(rev | high << l) as usize] = Some((sym as u32, l));
                }
                code += 1;
            }
        }
        want
    }

    /// Entradas de la tabla: la raiz y, por cada prefijo con codigos mas largos, una subtabla
    /// hasta el mayor.
    fn entries(want: &[Option<(u32, u32)>], root: u32) -> u64 {
        let mut n = 1u64 << root;
        for prefix in 0..1usize << root {
            let longest = (0..1usize << (15 - root)).filter_map(|h| want[prefix | h << root]).map(|(_, l)| l).max();
            if let Some(l) = longest.filter(|&l| l > root) {
                n += 1 << (l - root);
            }
        }
        n
    }

    /// Longitudes al azar, completas e incompletas, con todas las raices: la tabla decodifica
    /// cada patron como el codigo canonico y mide (y cobra) lo justo.
    #[test]
    fn random_codes_decode_like_the_canonical_code() {
        let mut x = 0x0123_4567_89ab_cdefu64;
        let mut rng = move |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n as u64) as usize
        };
        for n in 0..240 {
            let root = 5 + (n % 7) as u32;
            // Un arbol completo partiendo hojas al azar (a menudo la mas honda).
            let mut lens = vec![1u8, 1];
            let want = 2 + rng(if n % 3 == 0 { 700 } else { 30 });
            for _ in 2..want {
                let mut i = rng(lens.len());
                if rng(2) == 0 {
                    i = (0..lens.len()).filter(|&j| lens[j] < 15).max_by_key(|&j| lens[j]).unwrap_or(i);
                }
                if lens[i] < 15 {
                    lens[i] += 1;
                    lens.push(lens[i]);
                }
            }
            // Repartidas entre simbolos al azar; en uno de cada cuatro faltan algunas.
            let complete = n % 4 != 3;
            if !complete {
                let drop = 1 + rng(lens.len() - 1);
                lens.truncate(drop);
            }
            let mut lengths = vec![0u8; lens.len() + rng(MAX_ALPHABET - lens.len() + 1)];
            for l in lens {
                let mut at = rng(lengths.len());
                while lengths[at] != 0 {
                    at = (at + 1) % lengths.len();
                }
                lengths[at] = l;
            }
            let want = canonical(&lengths);
            let before = table_work();
            let huff = Huff::build(&lengths, root, complete).unwrap();
            let work = table_work() - before;
            assert_eq!(huff.table.len() as u64, entries(&want, root), "{n}");
            assert_eq!(work, lengths.len() as u64 + huff.table.len() as u64, "{n}");
            for (bits, w) in want.iter().enumerate() {
                // Con relleno detras de los 15 bits.
                let data = (bits as u64 | 0xaaaa_aaaa_aaaa_8000 & !0x7fff).to_le_bytes();
                let mut b = Bits::new(&data, 0).unwrap();
                b.refill();
                let avail = b.avail();
                match (huff.decode(&mut b), w) {
                    (Ok(sym), &Some((s, l))) => assert!(sym == s && avail - b.avail() == l, "{n} {bits:x}: {sym} frente a {s}"),
                    (Err(_), None) => {}
                    (got, w) => panic!("{n} {bits:x}: {got:?} frente a {w:?}"),
                }
            }
        }
    }
}
