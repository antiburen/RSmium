//! Decodificador DEFLATE (RFC 1951) reanudable: cada paso es atomico y, si
//! falta entrada, se deshace hasta el ultimo punto de control.

use crate::Error;
use crate::bits::Bits;
use crate::huff::Huff;
use crate::window::{Window, copy_at};

pub(crate) const WINDOW: usize = 32768;

const LBASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DBASE: [u16; 30] =
    [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DEXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
const CL_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

enum St {
    Header,
    Stored(usize),
    Codes,
    Done,
}

pub(crate) struct Inflater {
    st: St,
    last: bool,
    lit: Option<Huff>,
    dist: Option<Huff>,
    /// Codigo de las longitudes del bloque dinamico (se reutiliza de bloque en bloque).
    clh: Option<Huff>,
}

impl Inflater {
    pub fn new() -> Inflater {
        Inflater { st: St::Header, last: false, lit: None, dist: None, clh: None }
    }

    /// Avanza hasta fin de flujo o falta de entrada (`Err(Truncated)`, con `br`
    /// en un punto de reanudacion). La salida pendiente la vuelca en `out`.
    pub fn run(&mut self, br: &mut Bits, win: &mut Window, out: &mut Vec<u8>, max: u64) -> Result<(), Error> {
        loop {
            match self.st {
                St::Done => return Ok(()),
                St::Header => {
                    let cp = *br;
                    match self.read_header(br) {
                        Ok(()) => {}
                        Err(e) => {
                            if e == Error::Truncated {
                                *br = cp;
                            }
                            return Err(e);
                        }
                    }
                }
                St::Stored(rem) => {
                    let rest = br.rest_bytes();
                    let n = rest.len().min(rem);
                    if win.total() + n as u64 > max {
                        return Err(Error::OutputLimit);
                    }
                    // Hasta el fin de la pieza; lo demas en la llamada siguiente.
                    let n = n.min(usize::try_from(win.budget()).unwrap_or(usize::MAX));
                    win.extend(&rest[..n], out);
                    br.skip_bytes(n);
                    if n < rem && win.budget() == 0 {
                        win.paused = true;
                        self.st = St::Stored(rem - n);
                        return Err(Error::Truncated);
                    }
                    if n == rem {
                        self.end_block();
                    } else {
                        self.st = St::Stored(rem - n);
                        return Err(Error::Truncated);
                    }
                }
                St::Codes => {
                    self.codes(br, win, out, max)?;
                    self.end_block();
                }
            }
        }
    }

    fn end_block(&mut self) {
        self.st = if self.last { St::Done } else { St::Header };
    }

    fn read_header(&mut self, br: &mut Bits) -> Result<(), Error> {
        // Un bloque guardado vacio no produce nada ni construye tablas, pero cuesta leerlo.
        crate::huff::add_work(crate::huff::HEADER_WORK);
        let h = br.take(3)?;
        self.last = h & 1 != 0;
        match h >> 1 {
            0 => {
                br.align();
                let len = br.take(16)?;
                let nlen = br.take(16)?;
                if len ^ nlen != 0xffff {
                    return Err(Error::Corrupt("bloque almacenado: LEN/NLEN"));
                }
                self.st = St::Stored(len as usize);
            }
            1 => {
                let mut l = [0u8; 288];
                l[..144].fill(8);
                l[144..256].fill(9);
                l[256..280].fill(7);
                l[280..].fill(8);
                set_table(&mut self.lit, &l, 9)?;
                set_table(&mut self.dist, &[5u8; 30], 6)?;
                self.st = St::Codes;
            }
            2 => {
                br.refill();
                let hlit = br.take_filled(5)? as usize + 257;
                let hdist = br.take_filled(5)? as usize + 1;
                let hclen = br.take_filled(4)? as usize + 4;
                if hlit > 286 || hdist > 30 {
                    return Err(Error::Corrupt("demasiados codigos"));
                }
                let mut cl = [0u8; 19];
                for &o in CL_ORDER.iter().take(hclen) {
                    cl[o] = br.take(3)? as u8;
                }
                set_table(&mut self.clh, &cl, 7)?;
                let Some(clh) = self.clh.as_ref() else { return Err(Error::Corrupt("estado")) };
                let mut lens = [0u8; 286 + 30];
                let total = hlit + hdist;
                let mut i = 0;
                while i < total {
                    br.refill();
                    let s = clh.decode(br)?;
                    if s < 16 {
                        lens[i] = s as u8;
                        i += 1;
                        continue;
                    }
                    let (val, rep) = match s {
                        16 => {
                            if i == 0 {
                                return Err(Error::Corrupt("repeticion sin previo"));
                            }
                            (lens[i - 1], 3 + br.take_filled(2)? as usize)
                        }
                        17 => (0, 3 + br.take_filled(3)? as usize),
                        _ => (0, 11 + br.take_filled(7)? as usize),
                    };
                    if i + rep > total {
                        return Err(Error::Corrupt("repeticion excede tabla"));
                    }
                    lens[i..i + rep].fill(val);
                    i += rep;
                }
                if lens[256] == 0 {
                    return Err(Error::Corrupt("sin fin de bloque"));
                }
                set_table(&mut self.lit, &lens[..hlit], 9)?;
                set_table(&mut self.dist, &lens[hlit..total], 6)?;
                self.st = St::Codes;
            }
            _ => return Err(Error::Corrupt("tipo de bloque")),
        }
        Ok(())
    }

    fn codes(&mut self, br: &mut Bits, win: &mut Window, out: &mut Vec<u8>, max: u64) -> Result<(), Error> {
        let (Some(lit), Some(dist)) = (self.lit.as_ref(), self.dist.as_ref()) else {
            return Err(Error::Corrupt("estado"));
        };
        loop {
            // El simbolo cabe entero en la holgura del anillo (258 bytes como mucho). Con la pieza
            // llena se para aqui, entre simbolos, como si faltara entrada.
            if win.room(out) {
                return Err(Error::Truncated);
            }
            if br.bytes_left() >= FAST_IN {
                if fast(lit, dist, br, win, max)? {
                    return Ok(());
                }
                continue;
            }
            let cp = *br;
            let r = (|| -> Result<bool, Error> {
                br.refill();
                let sym = lit.decode(br)?;
                if sym < 256 {
                    if win.total() >= max {
                        return Err(Error::OutputLimit);
                    }
                    win.data[win.idx] = sym as u8;
                    win.idx += 1;
                    return Ok(false);
                }
                if sym == 256 {
                    return Ok(true);
                }
                let li = (sym - 257) as usize;
                if li >= 29 {
                    return Err(Error::Corrupt("simbolo de longitud"));
                }
                let len = LBASE[li] as usize + br.take_filled(LEXTRA[li] as u32)? as usize;
                let ds = dist.decode(br)? as usize;
                if ds >= 30 {
                    return Err(Error::Corrupt("simbolo de distancia"));
                }
                let d = DBASE[ds] as usize + br.take_filled(DEXTRA[ds] as u32)? as usize;
                if d > win.hist() {
                    return Err(Error::Corrupt("distancia fuera de ventana"));
                }
                if win.total() + len as u64 > max {
                    return Err(Error::OutputLimit);
                }
                win.copy(d, len);
                Ok(false)
            })();
            match r {
                Ok(false) => {}
                Ok(true) => return Ok(()),
                Err(e) => {
                    if e == Error::Truncated {
                        *br = cp;
                    }
                    return Err(e);
                }
            }
        }
    }
}

/// Entrada que garantiza un simbolo entero tras `refill`: 56 bits o mas en el acumulador (un
/// literal o longitud de 15 bits, 5 extra, distancia de 15 y 13 extra suman 48).
const FAST_IN: usize = 8;

/// Bucle rapido, como `inflate_fast` de zlib: mientras sobren entrada (`FAST_IN`) y sitio en el
/// anillo, sin puntos de control (no puede faltar entrada a medias) y con varios literales por
/// recarga. El anillo, prestado una vez, y la posicion, en una variable local. Devuelve `true` al
/// fin de bloque; `false` si hay que volver al bucle con comprobaciones.
#[inline(always)]
fn fast(lit: &Huff, dist: &Huff, br: &mut Bits, win: &mut Window, max: u64) -> Result<bool, Error> {
    let mut idx = win.idx;
    let lim = idx + win.free();
    let total = win.total();
    let ring = Ring {
        lap: total - idx as u64,
        lim,
        // Literales hasta aqui sin mirar el limite de salida.
        lit_stop: lim.min(idx.saturating_add(usize::try_from(max.saturating_sub(total)).unwrap_or(usize::MAX))),
        size: win.size(),
        // Con una vuelta anterior, el historial es toda la ventana; si no, lo escrito.
        full: if win.wrapped() { win.hist() } else { 0 },
    };
    let mut b = *br;
    let r = fast_loop(lit, dist, &mut b, &mut win.data, &mut idx, ring, max);
    *br = b;
    win.idx = idx;
    r
}

/// Lo que el bucle rapido necesita del anillo, leido una vez.
#[derive(Clone, Copy)]
struct Ring {
    lap: u64,
    lim: usize,
    lit_stop: usize,
    size: usize,
    full: usize,
}

#[inline(never)]
fn fast_loop(lit: &Huff, dist: &Huff, b: &mut Bits, data: &mut [u8], at: &mut usize, ring: Ring, max: u64) -> Result<bool, Error> {
    let mut br = *b;
    let mut idx = *at;
    let r = 'run: loop {
        if idx >= ring.lim || br.bytes_left() < FAST_IN {
            break Ok(false);
        }
        br.refill();
        let mut sym = match lit.decode_filled(&mut br) {
            Ok(s) => s,
            Err(e) => break Err(e),
        };
        // Literales seguidos mientras quede un codigo entero en el acumulador.
        while sym < 256 {
            if idx >= ring.lit_stop {
                break 'run Err(Error::OutputLimit);
            }
            data[idx] = sym as u8;
            idx += 1;
            if br.avail() < 15 || idx >= ring.lim {
                break;
            }
            sym = match lit.decode_filled(&mut br) {
                Ok(s) => s,
                Err(e) => break 'run Err(e),
            };
        }
        if sym < 256 {
            continue;
        }
        if sym == 256 {
            break Ok(true);
        }
        if br.avail() < 33 {
            br.refill();
        }
        let li = (sym - 257) as usize;
        if li >= 29 {
            break Err(Error::Corrupt("simbolo de longitud"));
        }
        let len = LBASE[li] as usize + br.take_unchecked(LEXTRA[li] as u32) as usize;
        let ds = match dist.decode_filled(&mut br) {
            Ok(s) => s as usize,
            Err(e) => break Err(e),
        };
        if ds >= 30 {
            break Err(Error::Corrupt("simbolo de distancia"));
        }
        let d = DBASE[ds] as usize + br.take_unchecked(DEXTRA[ds] as u32) as usize;
        if d > if ring.full != 0 { ring.full } else { idx } {
            break Err(Error::Corrupt("distancia fuera de ventana"));
        }
        if ring.lap + (idx + len) as u64 > max {
            break Err(Error::OutputLimit);
        }
        copy_at(data, ring.size, idx, d, len);
        idx += len;
    };
    (*b, *at) = (br, idx);
    r
}

/// Construye la tabla del bloque sobre la del anterior (sin reservar si cabe).
fn set_table(slot: &mut Option<Huff>, lengths: &[u8], root: u32) -> Result<(), Error> {
    match slot {
        Some(h) => h.rebuild(lengths, root, false),
        None => {
            *slot = Some(Huff::build(lengths, root, false)?);
            Ok(())
        }
    }
}
