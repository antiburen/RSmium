//! Libros de codigos de Vorbis (seccion 3): longitudes de Huffman, asignacion de palabras y tabla de
//! valores para la cuantizacion vectorial.

use super::Error;
use super::bits::{Bits, ilog};

/// Bits que se resuelven de una vez con la tabla rapida.
const FAST: u32 = 10;

pub(super) struct Codebook {
    pub(super) dims: usize,
    pub(super) entries: usize,
    /// Por indice `peek & (2^FAST - 1)`: `entrada << 6 | longitud`, o `u32::MAX` si la palabra
    /// es mas larga (o no existe).
    fast: Vec<u32>,
    /// Palabras de mas de `FAST` bits: (palabra alineada a la izquierda con el primer bit en el
    /// bit 31, longitud, entrada), en orden creciente de palabra: se buscan por biseccion.
    long: Vec<(u32, u8, u32)>,
    /// Un libro de una sola entrada usada: siempre da esa y consume un bit (seccion 3.2.1).
    single: Option<u32>,
    lookup: Option<Lookup>,
    /// Los vectores de todas las entradas, seguidos, si caben ([`Codebook::build_table`]): se
    /// calculan una vez en lugar de en cada palabra leida. Vacia si no.
    table: Vec<f32>,
}

struct Lookup {
    /// Tipo 1 (producto cartesiano de `values` valores) o 2 (un valor por dimension y entrada).
    kind: u8,
    minimum: f32,
    delta: f32,
    sequence: bool,
    values: usize,
    multiplicands: Vec<u16>,
}

/// `float32_unpack` (seccion 9.2.2).
pub(super) fn float32_unpack(x: u32) -> f32 {
    let mantissa = (x & 0x1f_ffff) as f64;
    let exponent = ((x & 0x7fe0_0000) >> 21) as i32;
    let m = if x & 0x8000_0000 != 0 { -mantissa } else { mantissa };
    (m * 2f64.powi(exponent - 788)) as f32
}

/// `lookup1_values` (seccion 9.2.3): el mayor `r` con `r^dims <= entries`. Cuesta unos pasos por
/// valor probado aunque `dims` llegue a 65 535: `0^dims` y `1^dims` no se multiplican, y con
/// `r >= 2` se pasa de `entries` (menos de `2^24`) en 25 vueltas.
pub(super) fn lookup1_values(entries: usize, dims: usize) -> usize {
    let fits = |r: usize| {
        if r <= 1 || dims == 0 {
            let pow = if dims == 0 { 1 } else { r };
            return pow <= entries;
        }
        let mut acc: u128 = 1;
        for _ in 0..dims {
            super::tick(1);
            acc = acc.saturating_mul(r as u128);
            if acc > entries as u128 {
                return false;
            }
        }
        true
    };
    let mut r = (entries as f64).powf(1.0 / dims as f64).floor() as usize;
    while r > 0 && !fits(r) {
        r -= 1;
    }
    while fits(r + 1) {
        r += 1;
    }
    r
}

impl Codebook {
    /// Lee un libro, descontando su memoria de `budget`.
    pub(super) fn parse(r: &mut Bits, budget: &mut usize) -> Result<Codebook, Error> {
        if r.read(24) != 0x56_4342 {
            return Err(Error::InvalidSetup);
        }
        let dims = r.read(16) as usize;
        let entries = r.read(24) as usize;
        if dims == 0 || entries == 0 || r.eop() {
            return Err(Error::InvalidSetup);
        }
        take(budget, entries)?;
        let mut lengths = vec![0u8; entries];
        if !r.bit() {
            let sparse = r.bit();
            // Cada entrada lleva al menos un bit: no se lee mas de lo que hay.
            if r.left() < entries {
                return Err(Error::InvalidSetup);
            }
            for l in &mut lengths {
                if !sparse || r.bit() {
                    *l = r.read(5) as u8 + 1;
                }
            }
        } else {
            let mut current = 0usize;
            let mut length = r.read(5) + 1;
            while current < entries {
                if length > 32 {
                    return Err(Error::InvalidSetup);
                }
                let number = r.read(ilog((entries - current) as u32)) as usize;
                if current + number > entries {
                    return Err(Error::InvalidSetup);
                }
                lengths[current..current + number].fill(length as u8);
                current += number;
                length += 1;
                if r.eop() {
                    return Err(Error::InvalidSetup);
                }
            }
        }
        let lookup = match r.read(4) {
            0 => None,
            kind @ (1 | 2) => {
                let minimum = float32_unpack(r.read(32));
                let delta = float32_unpack(r.read(32));
                let bits = r.read(4) + 1;
                let sequence = r.bit();
                let values = if kind == 1 { lookup1_values(entries, dims) } else { entries.checked_mul(dims).ok_or(Error::InvalidSetup)? };
                if values == 0 || values.saturating_mul(bits as usize) > r.left() {
                    return Err(Error::InvalidSetup);
                }
                take(budget, values * 2)?;
                let multiplicands = (0..values).map(|_| r.read(bits) as u16).collect();
                Some(Lookup { kind: kind as u8, minimum, delta, sequence, values, multiplicands })
            }
            _ => return Err(Error::InvalidSetup),
        };
        if r.eop() {
            return Err(Error::InvalidSetup);
        }
        let mut book = Codebook { dims, entries, fast: Vec::new(), long: Vec::new(), single: None, lookup, table: Vec::new() };
        book.build(&lengths, budget)?;
        Ok(book)
    }

    /// Asigna las palabras (seccion 3.2.1): cada entrada toma la palabra libre mas baja de su
    /// longitud. Como Chrome, el arbol tiene que quedar completo, salvo un libro de una sola
    /// entrada usada, que tiene que ser de longitud 1 (la norma admite arboles incompletos).
    /// Dos pasadas por las longitudes (contar y asignar): no se reserva nada por entrada antes de
    /// descontarlo.
    fn build(&mut self, lengths: &[u8], budget: &mut usize) -> Result<(), Error> {
        let used = || lengths.iter().enumerate().filter(|(_, l)| **l > 0).map(|(i, &l)| (i, l));
        let (mut count, mut kraft, mut max_len, mut first) = (0usize, 0u64, 0u32, (0usize, 0u8));
        for (i, l) in used() {
            if count == 0 {
                first = (i, l);
            }
            count += 1;
            kraft += 1u64 << (32 - u32::from(l));
            max_len = max_len.max(u32::from(l));
        }
        match count {
            0 => return Ok(()),
            // Una sola entrada: como Chrome, solo con longitud 1 (la norma admite cualquiera).
            1 if first.1 == 1 => {
                self.single = Some(first.0 as u32);
                return Ok(());
            }
            1 => return Err(Error::InvalidSetup),
            _ => {}
        }
        // Como Chrome, el arbol tiene que estar completo (la norma admite que sobren palabras).
        if kraft != 1 << 32 {
            return Err(Error::InvalidSetup);
        }
        let fast_bits = max_len.min(FAST);
        let long = used().filter(|u| u32::from(u.1) > fast_bits).count();
        take(budget, (4usize << fast_bits) + long * 12)?;
        self.fast = vec![u32::MAX; 1 << fast_bits];
        self.long = Vec::with_capacity(long);
        // Siguiente palabra libre de cada longitud, alineada al bit 31 (0: ninguna).
        let mut available = [0u32; 33];
        for (n, (entry, len)) in used().enumerate() {
            let len = u32::from(len);
            let code = if n == 0 {
                for (i, a) in available.iter_mut().enumerate().take(len as usize + 1).skip(1) {
                    *a = 1u32 << (32 - i);
                }
                0
            } else {
                let mut z = len;
                while z > 0 && available[z as usize] == 0 {
                    z -= 1;
                }
                if z == 0 {
                    return Err(Error::InvalidSetup);
                }
                let res = available[z as usize];
                available[z as usize] = 0;
                for y in (z + 1..=len).rev() {
                    available[y as usize] = res + (1u32 << (32 - y));
                }
                res
            };
            let rev = code.reverse_bits();
            if len <= fast_bits {
                for j in 0..1u32 << (fast_bits - len) {
                    self.fast[(rev | (j << len)) as usize] = (entry as u32) << 6 | len;
                }
            } else {
                self.long.push((code, len as u8, entry as u32));
            }
        }
        self.long.sort_unstable_by_key(|l| l.0);
        Ok(())
    }

    /// Lee una entrada; `None` en fin de paquete (o con una palabra que no existe, que se toma
    /// como fin de paquete).
    #[inline]
    pub(super) fn decode(&self, r: &mut Bits) -> Option<usize> {
        super::tick(1);
        if let Some(e) = self.single {
            r.read(1);
            return (!r.eop()).then_some(e as usize);
        }
        if self.fast.is_empty() {
            r.end();
            return None;
        }
        let peek = r.peek();
        let left = r.left();
        let f = self.fast[(peek as usize) & (self.fast.len() - 1)];
        if f != u32::MAX {
            let len = (f & 63) as usize;
            if len > left {
                r.end();
                return None;
            }
            r.skip(len);
            return Some((f >> 6) as usize);
        }
        // La palabra es la mayor de la lista que no pasa de los bits siguientes leidos de izquierda
        // a derecha, si es prefijo de ellos (con el arbol completo siempre lo es).
        let p = (peek as u32).reverse_bits();
        let (mut lo, mut hi) = (0, self.long.len());
        while hi - lo > 1 {
            super::tick(1);
            let mid = lo + (hi - lo) / 2;
            if self.long[mid].0 <= p {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        if let Some(&(code, len, entry)) = self.long.get(lo) {
            let len = u32::from(len);
            let prefix = if len == 32 { p == code } else { (p ^ code) >> (32 - len) == 0 };
            if prefix && len as usize <= left {
                r.skip(len as usize);
                return Some(entry as usize);
            }
        }
        r.end();
        None
    }

    /// Si tiene valores (sirve para cuantizacion vectorial).
    pub(super) fn has_values(&self) -> bool {
        self.lookup.is_some()
    }

    /// Calcula los vectores de todas las entradas si el libro tiene valores y la tabla cabe en
    /// `room` bytes, que descuenta.
    pub(super) fn build_table(&mut self, room: &mut usize) {
        if self.lookup.is_none() || !self.table.is_empty() {
            return;
        }
        let Some(len) = self.entries.checked_mul(self.dims).filter(|&n| n <= *room / 4) else { return };
        *room -= len * 4;
        let mut table = vec![0.0; len];
        for (e, row) in table.chunks_exact_mut(self.dims).enumerate() {
            self.vector(e, row);
        }
        self.table = table;
    }

    pub(super) fn has_table(&self) -> bool {
        !self.table.is_empty()
    }

    /// El vector de `entry` en la tabla; `None` sin tabla.
    #[inline]
    pub(super) fn row(&self, entry: usize) -> Option<&[f32]> {
        self.table.get(entry * self.dims..(entry + 1) * self.dims)
    }

    /// El vector de la entrada `entry` (seccion 3.2.1), en `out` (`dims` valores).
    #[inline]
    pub(super) fn vector(&self, entry: usize, out: &mut [f32]) {
        let Some(l) = &self.lookup else {
            out.fill(0.0);
            return;
        };
        super::tick(out.len());
        let mut last = 0.0f32;
        let mut put = |o: &mut f32, m: u16| {
            let v = f32::from(m) * l.delta + l.minimum + last;
            if l.sequence {
                last = v;
            }
            *o = v;
        };
        if l.kind == 1 {
            // La cifra `i` de `entry` en base `values`: `(entry / values^i) % values`, dividiendo
            // una vez por dimension (con `values^i` mayor que `entry` sale 0, como con la potencia).
            let mut e = entry;
            for o in out.iter_mut() {
                let q = e / l.values;
                put(o, l.multiplicands[e - q * l.values]);
                e = q;
            }
        } else {
            let at = entry * self.dims;
            let len = out.len();
            for (o, &m) in out.iter_mut().zip(&l.multiplicands[at..at + len]) {
                put(o, m);
            }
        }
    }
}

/// Descuenta `n` bytes del presupuesto.
pub(super) fn take(budget: &mut usize, n: usize) -> Result<(), Error> {
    *budget = budget.checked_sub(n).ok_or(Error::TooLarge)?;
    Ok(())
}
