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
    /// Codigo de un unico simbolo que ocupa 0 bits (brotli).
    pub fn single(sym: u32) -> Huff {
        Huff { table: vec![sym << 8], root: 0 }
    }

    /// Construye desde longitudes por simbolo. `complete` exige codigo completo;
    /// si no, se admite incompleto (las entradas libres fallan al decodificar).
    pub fn build(lengths: &[u8], root: u32, complete: bool) -> Result<Huff, Error> {
        debug_assert!((7..=11).contains(&root));
        add_work(lengths.len());
        let mut count = [0u32; 16];
        for &l in lengths {
            if l > 15 {
                return Err(Error::Corrupt("longitud de codigo"));
            }
            count[l as usize] += 1;
        }
        count[0] = 0;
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
        let mut table = vec![INVALID; size];
        let rmask = (size - 1) as u32;
        // Codigos invertidos.
        let mut revs: Vec<u32> = Vec::with_capacity(lengths.len());
        let mut maxsub = vec![0u8; size];
        let mut any_long = false;
        for &l in lengths {
            if l == 0 {
                revs.push(0);
                continue;
            }
            let c = next[l as usize];
            next[l as usize] += 1;
            let rev = c.reverse_bits() >> (32 - l as u32);
            revs.push(rev);
            if l as u32 > root {
                any_long = true;
                let p = (rev & rmask) as usize;
                maxsub[p] = maxsub[p].max(l - root as u8);
            }
        }
        if any_long {
            for p in 0..size {
                let sb = maxsub[p] as u32;
                if sb > 0 {
                    let off = table.len() as u32;
                    table.resize(table.len() + (1usize << sb), INVALID);
                    table[p] = LINK | sb | (off << 8);
                }
            }
        }
        for (sym, &l) in lengths.iter().enumerate() {
            if l == 0 {
                continue;
            }
            let l = l as u32;
            let rev = revs[sym];
            let e = ((sym as u32) << 8) | l;
            if l <= root {
                let mut i = rev as usize;
                while i < size {
                    table[i] = e;
                    i += 1 << l;
                }
            } else {
                let link = table[(rev & rmask) as usize];
                let sb = link & 0x7f;
                let off = (link >> 8) as usize;
                let step = 1usize << (l - root);
                let mut i = (rev >> root) as usize;
                while i < (1usize << sb) {
                    table[off + i] = e;
                    i += step;
                }
            }
        }
        add_work(table.len());
        Ok(Huff { table, root })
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

    #[cold]
    fn bad(&self, b: &Bits) -> Error {
        if b.avail() < 15 { Error::Truncated } else { Error::Corrupt("codigo huffman invalido") }
    }
}
