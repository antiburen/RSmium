//! Tablas de Huffman canonicas de dos niveles, validas para deflate y brotli.

use crate::Error;
use crate::bits::Bits;

const LINK: u32 = 0x80;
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
        let mut h = Huff { table: Vec::new(), root };
        h.rebuild(lengths, root, complete)?;
        Ok(h)
    }

    /// Como [`Huff::build`] pero reutilizando la tabla (inflate, un juego por bloque): sin
    /// reservas salvo que la tabla crezca, y sin arreglos auxiliares.
    pub fn rebuild(&mut self, lengths: &[u8], root: u32, complete: bool) -> Result<(), Error> {
        debug_assert!((7..=11).contains(&root));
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
        let rmask = (size - 1) as u32;
        let table = &mut self.table;
        table.clear();
        // Primera pasada: en cada entrada raiz, los bits de la subtabla que cuelga de ella (0 si
        // ninguna). Sin arreglos aparte: brotli construye decenas de tablas pequenas por flujo.
        table.resize(size, 0);
        let first = next;
        let mut any_long = false;
        for &l in lengths {
            if l as u32 > root {
                let c = next[l as usize];
                next[l as usize] += 1;
                let rev = c.reverse_bits() >> (32 - l as u32);
                let p = (rev & rmask) as usize;
                table[p] = table[p].max(u32::from(l) - root);
                any_long = true;
            }
        }
        let mut off = size;
        for e in table.iter_mut() {
            if *e > 0 {
                let sb = *e;
                *e = LINK | sb | ((off as u32) << 8);
                off += 1 << sb;
            } else {
                *e = INVALID;
            }
        }
        if any_long {
            table.resize(off, INVALID);
        }
        self.root = root;
        let mut next = first;
        for (sym, &l) in lengths.iter().enumerate() {
            if l == 0 {
                continue;
            }
            let l = l as u32;
            let c = next[l as usize];
            next[l as usize] += 1;
            let rev = c.reverse_bits() >> (32 - l);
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

    #[cold]
    fn bad(&self, b: &Bits) -> Error {
        if b.avail() < 15 { Error::Truncated } else { Error::Corrupt("codigo huffman invalido") }
    }
}
