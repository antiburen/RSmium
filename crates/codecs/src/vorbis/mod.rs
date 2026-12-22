//! Decodificador Vorbis I, escrito desde la especificacion de Xiph: sin tablas de terceros (la de
//! dB del suelo 1, las ventanas y los giros de la transformada se calculan).
//!
//! Decodifica paquetes sueltos: las cabeceras ([`Ident`], comentarios y [`Setup`]) y los de audio
//! los separa quien llama (Ogg o Matroska). Toda entrada es hostil: la lectura de bits nunca pasa
//! del final, la memoria de la configuracion se descuenta de un presupuesto antes de reservarla y
//! los indices que vienen del flujo se comprueban.

mod bits;
mod codebook;
mod floor;
mod mdct;
mod residue;

use bits::{Bits, ilog};
use codebook::{Codebook, take};
use floor::{Decoded, Floor};
use mdct::{Block, Mdct};
use residue::Residue;
use rsm_arch::simd::Avx2;

/// Canales como mucho.
pub const MAX_CHANNELS: usize = 8;
/// Bloque mas largo (seccion 4.2.2).
pub const MAX_BLOCK: usize = 8192;
/// Muestras por canal que da un paquete como mucho.
pub const MAX_PACKET_SAMPLES: usize = MAX_BLOCK / 2;
/// Memoria de una configuracion como mucho (libros, suelos, residuos).
pub const MAX_SETUP_BYTES: usize = 32 << 20;
/// Frecuencia mas alta, como FLAC y Chrome.
pub const MAX_RATE: u32 = 655_350;

#[cfg(test)]
thread_local! {
    /// Pasos de los bucles internos (palabras, cifras, valores), para comprobar en las pruebas que
    /// el trabajo contado los acota.
    pub(crate) static STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Anota `n` pasos internos (solo en pruebas).
#[inline]
fn tick(n: usize) {
    #[cfg(test)]
    STEPS.with(|s| s.set(s.get() + n));
    let _ = n;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// La cabecera de identificacion no es valida.
    InvalidHeader,
    /// La cabecera de configuracion no es valida.
    InvalidSetup,
    /// La configuracion necesita mas memoria de la que se admite.
    TooLarge,
    /// El paquete de audio no se puede decodificar.
    InvalidPacket,
    /// No es un paquete de audio (se ignora).
    NotAudio,
}

/// La cabecera de identificacion (seccion 4.2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ident {
    pub channels: usize,
    pub sample_rate: u32,
    /// Bloque corto y largo.
    pub blocksize: [usize; 2],
}

impl Ident {
    pub fn parse(p: &[u8]) -> Option<Ident> {
        let b = p.strip_prefix(b"\x01vorbis")?;
        if b.len() < 23 || b[..4] != [0; 4] {
            return None;
        }
        let channels = usize::from(b[4]);
        let sample_rate = u32::from_le_bytes(b[5..9].try_into().ok()?);
        let (b0, b1) = (b[21] & 15, b[21] >> 4);
        let ok = (1..=MAX_CHANNELS).contains(&channels)
            && (1..=MAX_RATE).contains(&sample_rate)
            && (6..=13).contains(&b0)
            && (6..=13).contains(&b1)
            && b0 <= b1
            && b[22] & 1 == 1;
        ok.then_some(Ident { channels, sample_rate, blocksize: [1 << b0, 1 << b1] })
    }
}

/// Si `p` es la cabecera de comentarios.
pub fn is_comment(p: &[u8]) -> bool {
    p.starts_with(b"\x03vorbis")
}

struct Mapping {
    /// (suelo, residuo) de cada submapa.
    submaps: Vec<(usize, usize)>,
    /// Submapa de cada canal.
    mux: Vec<u8>,
    /// (magnitud, angulo) de cada paso de acoplamiento.
    coupling: Vec<(usize, usize)>,
}

struct Mode {
    long: bool,
    mapping: usize,
}

/// La cabecera de configuracion (seccion 4.2.4).
pub struct Setup {
    books: Vec<Codebook>,
    floors: Vec<Floor>,
    residues: Vec<Residue>,
    mappings: Vec<Mapping>,
    modes: Vec<Mode>,
    max_dims: usize,
    bytes: usize,
}

/// Memoria de un suelo, un residuo y un mapeo (sin los pasos de acoplamiento) como mucho.
const FLOOR_BYTES: usize = 1024;
const RESIDUE_BYTES: usize = 1024;
const MAPPING_BYTES: usize = 256;
/// Memoria de las tablas de vectores de una configuracion como mucho.
const TABLE_BYTES: usize = 256 << 10;

impl Setup {
    pub fn parse(ident: &Ident, p: &[u8]) -> Result<Setup, Error> {
        Setup::parse_within(ident, p, MAX_SETUP_BYTES)
    }

    /// Como [`Setup::parse`], con `max_bytes` de memoria como mucho ([`Error::TooLarge`] si hace
    /// falta mas).
    pub fn parse_within(ident: &Ident, p: &[u8], max_bytes: usize) -> Result<Setup, Error> {
        let b = p.strip_prefix(b"\x05vorbis").ok_or(Error::InvalidSetup)?;
        let mut r = Bits::new(b);
        let max = max_bytes.min(MAX_SETUP_BYTES);
        let mut budget = max;
        let count = r.read(8) as usize + 1;
        let mut books = Vec::with_capacity(count);
        for _ in 0..count {
            books.push(Codebook::parse(&mut r, &mut budget)?);
        }
        // Transformadas de tiempo: reservadas, a cero.
        for _ in 0..r.read(6) + 1 {
            if r.read(16) != 0 {
                return Err(Error::InvalidSetup);
            }
        }
        // Suelos (65 puntos como mucho) y residuos (64 clases): poco y acotado, pero se descuenta
        // antes de crearlos, como lo demas.
        let mut floors = Vec::new();
        for _ in 0..r.read(6) + 1 {
            take(&mut budget, FLOOR_BYTES)?;
            floors.push(Floor::parse(&mut r, &books)?);
        }
        let mut residues = Vec::new();
        for _ in 0..r.read(6) + 1 {
            take(&mut budget, RESIDUE_BYTES)?;
            residues.push(Residue::parse(&mut r, &books)?);
        }
        let ch = ident.channels;
        let mut mappings = Vec::new();
        for _ in 0..r.read(6) + 1 {
            if r.read(16) != 0 {
                return Err(Error::InvalidSetup);
            }
            take(&mut budget, MAPPING_BYTES)?;
            let submaps = if r.bit() { r.read(4) as usize + 1 } else { 1 };
            let mut coupling = Vec::new();
            if r.bit() {
                let bits = ilog(ch as u32 - 1);
                let steps = r.read(8) as usize + 1;
                take(&mut budget, steps * std::mem::size_of::<(usize, usize)>())?;
                for _ in 0..steps {
                    let (m, a) = (r.read(bits) as usize, r.read(bits) as usize);
                    if m == a || m >= ch || a >= ch {
                        return Err(Error::InvalidSetup);
                    }
                    coupling.push((m, a));
                }
            }
            if r.read(2) != 0 {
                return Err(Error::InvalidSetup);
            }
            let mux = if submaps > 1 { (0..ch).map(|_| r.read(4) as u8).collect() } else { vec![0; ch] };
            if mux.iter().any(|&m| m as usize >= submaps) {
                return Err(Error::InvalidSetup);
            }
            let mut list = Vec::with_capacity(submaps);
            for _ in 0..submaps {
                r.read(8);
                let (f, res) = (r.read(8) as usize, r.read(8) as usize);
                if f >= floors.len() || res >= residues.len() {
                    return Err(Error::InvalidSetup);
                }
                list.push((f, res));
            }
            mappings.push(Mapping { submaps: list, mux, coupling });
        }
        let mut modes = Vec::new();
        for _ in 0..r.read(6) + 1 {
            take(&mut budget, std::mem::size_of::<Mode>())?;
            let long = r.bit();
            let (window, transform, mapping) = (r.read(16), r.read(16), r.read(8) as usize);
            if window != 0 || transform != 0 || mapping >= mappings.len() {
                return Err(Error::InvalidSetup);
            }
            modes.push(Mode { long, mapping });
        }
        if !r.bit() || r.eop() {
            return Err(Error::InvalidSetup);
        }
        // El vector mas largo de los libros con valores, que el decodificador reserva una vez.
        let max_dims = books.iter().filter(|b| b.has_values()).map(|b| b.dims).max().unwrap_or(0);
        take(&mut budget, max_dims * 4)?;
        Ok(Setup { books, floors, residues, mappings, modes, max_dims, bytes: max - budget })
    }

    /// Memoria que ocupa: lo que se ha descontado del presupuesto y las tablas.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Calcula de una vez los vectores de los libros de residuo, con `max_bytes` de memoria como
    /// mucho (y [`TABLE_BYTES`]): se decodifica lo mismo sin recalcularlos en cada palabra. Los
    /// libros que no caben se calculan al leer. Da los bytes que ocupan, ya en
    /// [`Setup::bytes`].
    pub fn precompute_vectors(&mut self, max_bytes: usize) -> usize {
        let room = TABLE_BYTES.min(max_bytes);
        let mut left = room;
        for b in self.residues.iter().flat_map(Residue::books) {
            self.books[b].build_table(&mut left);
        }
        self.bytes += room - left;
        room - left
    }
}

/// Un decodificador en marcha.
pub struct Decoder {
    ident: Ident,
    setup: Setup,
    mdct: [Mdct; 2],
    /// Pendientes de las ventanas corta y larga (la mitad que sube).
    slopes: [Vec<f32>; 2],
    /// Bloque anterior ya con su ventana, por canal; `prev_n` 0 si no hay.
    prev: Vec<Vec<f32>>,
    prev_n: usize,
    cur: Vec<Vec<f32>>,
    out: Vec<Vec<f32>>,
    scratch: Vec<f32>,
    /// El vector de un libro (contado en la configuracion).
    tmp: Vec<f32>,
    work: usize,
    /// Con que se sintetiza: AVX2 si la CPU lo tiene.
    simd: Option<Avx2>,
}

impl Decoder {
    /// Memoria de un decodificador (sin la configuracion).
    pub fn bytes_for(ident: &Ident) -> usize {
        let n = ident.blocksize[1];
        // Bloque anterior, actual y salida por canal, transformadas, ventanas y residuo de tipo 2.
        (ident.channels * (2 * n + n / 2) + 4 * n + n + ident.channels * n / 2) * 4
    }

    pub fn new(ident: Ident, setup: Setup) -> Decoder {
        let ch = ident.channels;
        let slope = |len: usize| -> Vec<f32> {
            (0..len)
                .map(|x| {
                    let s = ((x as f64 + 0.5) / len as f64 * std::f64::consts::FRAC_PI_2).sin();
                    (std::f64::consts::FRAC_PI_2 * s * s).sin() as f32
                })
                .collect()
        };
        Decoder {
            mdct: [Mdct::new(ident.blocksize[0]), Mdct::new(ident.blocksize[1])],
            slopes: [slope(ident.blocksize[0] / 2), slope(ident.blocksize[1] / 2)],
            prev: vec![vec![0.0; ident.blocksize[1]]; ch],
            prev_n: 0,
            cur: vec![vec![0.0; ident.blocksize[1]]; ch],
            out: vec![vec![0.0; ident.blocksize[1] / 2]; ch],
            scratch: Vec::new(),
            tmp: vec![0.0; setup.max_dims],
            work: 0,
            simd: Avx2::detect(),
            ident,
            setup,
        }
    }

    pub fn ident(&self) -> &Ident {
        &self.ident
    }

    /// Memoria que ocupa, con la configuracion.
    pub fn bytes(&self) -> usize {
        Decoder::bytes_for(&self.ident) + self.setup.bytes
    }

    /// Trabajo del ultimo [`Decoder::decode`], salga bien o no: unidades de unos 30 ns (las
    /// del bloque, mas las de suelos y residuos, que dependen de la configuracion).
    pub fn work(&self) -> usize {
        self.work
    }

    /// Olvida el bloque anterior (tras un salto).
    pub fn reset(&mut self) {
        self.prev_n = 0;
    }

    /// Las muestras del canal `c` del ultimo paquete.
    pub fn channel(&self, c: usize) -> &[f32] {
        &self.out[c]
    }

    /// Decodifica un paquete de audio: muestras por canal que da, en [`Decoder::channel`] (el
    /// primero no da ninguna, seccion 4.3.8). Un paquete que no se puede decodificar no cambia el
    /// estado.
    pub fn decode(&mut self, packet: &[u8]) -> Result<usize, Error> {
        self.work = packet.len();
        let mut r = Bits::new(packet);
        if r.bit() {
            return Err(Error::NotAudio);
        }
        let s = &self.setup;
        let mode = r.read(ilog(s.modes.len() as u32 - 1)) as usize;
        if r.eop() || mode >= s.modes.len() {
            return Err(Error::InvalidPacket);
        }
        let long = s.modes[mode].long;
        let n = self.ident.blocksize[usize::from(long)];
        let (prev_long, next_long) = if long { (r.bit(), r.bit()) } else { (false, false) };
        let map = &s.mappings[s.modes[mode].mapping];
        let ch = self.ident.channels;
        let half = n / 2;
        // Transformada, ventana y solape de cada canal.
        self.work += ch * half;
        // Suelos.
        let mut floors = Vec::with_capacity(ch);
        for c in 0..ch {
            let f = map.submaps[map.mux[c] as usize].0;
            floors.push(s.floors[f].decode(&mut r, &s.books, &mut self.work)?);
        }
        let mut used: Vec<bool> = floors.iter().map(|f| !matches!(f, Decoded::Unused)).collect();
        for &(m, a) in &map.coupling {
            if used[m] || used[a] {
                used[m] = true;
                used[a] = true;
            }
        }
        // Residuos, en `cur[c][..half]`.
        for v in &mut self.cur {
            v[..half].fill(0.0);
        }
        for (i, &(_, res)) in map.submaps.iter().enumerate() {
            let members: Vec<usize> = (0..ch).filter(|&c| map.mux[c] as usize == i).collect();
            if members.is_empty() {
                continue;
            }
            let skip: Vec<bool> = members.iter().map(|&c| !used[c]).collect();
            let mut vs: Vec<&mut [f32]> = Vec::with_capacity(members.len());
            let mut rest: &mut [Vec<f32>] = &mut self.cur;
            let mut base = 0;
            for &c in &members {
                let (_, tail) = rest.split_at_mut(c - base);
                let (one, tail) = tail.split_at_mut(1);
                vs.push(&mut one[0][..half]);
                rest = tail;
                base = c + 1;
            }
            s.residues[res].decode(&mut r, &s.books, &mut vs, &skip, &mut self.scratch, &mut self.tmp, &mut self.work)?;
        }
        self.work += decouple(&map.coupling, &mut self.cur, half, &used);
        // Suelo por residuo, transformada y ventana.
        let mut curve = vec![0.0f32; half];
        let mdct = &self.mdct[usize::from(long)];
        let short = self.ident.blocksize[0];
        let left = if long && prev_long { half } else { short / 2 };
        let right = if long && next_long { half } else { short / 2 };
        let left_start = n / 4 - left / 2;
        let right_start = 3 * n / 4 - right / 2;
        // Cada pendiente mide `left` o `right`: la del bloque largo (`half`) o la del corto.
        let rise_l = &self.slopes[usize::from(left == half && long)][..left];
        let rise_r = &self.slopes[usize::from(right == half && long)][..right];
        for c in 0..ch {
            if used[c] {
                s.floors[map.submaps[map.mux[c] as usize].0].curve(&floors[c], &mut curve, &mut self.work);
            }
            tick(n);
            let block = Block { curve: used[c].then_some(&curve[..]), rise: (left_start, rise_l), fall: (right_start, rise_r) };
            mdct.synthesize(&mut self.cur[c], &block, &mut self.scratch, self.simd);
        }
        // Solape con el bloque anterior: del centro del anterior al centro de este.
        let pn = self.prev_n;
        self.prev_n = n;
        std::mem::swap(&mut self.prev, &mut self.cur);
        if pn == 0 {
            return Ok(0);
        }
        let count = pn / 4 + n / 4;
        // `out[t] = a + b`, con `a = prev[pn/2 + t]` y `b = cur[t + n/4 - pn/4]` donde existen y
        // 0 donde no (sumado igual: `x + 0.0` no es siempre `x`).
        let a_len = (pn - pn / 2).min(count);
        let b_from = (pn / 4).saturating_sub(n / 4).min(count);
        let b_to = (n + pn / 4).saturating_sub(n / 4).min(count).max(b_from);
        let b_at = b_from + n / 4 - pn / 4;
        for c in 0..ch {
            let (prev, cur, out) = (&self.cur[c], &self.prev[c], &mut self.out[c]);
            let o = &mut out[..count];
            o[..a_len].copy_from_slice(&prev[pn / 2..pn / 2 + a_len]);
            o[a_len..].fill(0.0);
            for x in &mut o[..b_from] {
                *x += 0.0;
            }
            for (x, y) in o[b_from..b_to].iter_mut().zip(&cur[b_at..b_at + (b_to - b_from)]) {
                *x += y;
            }
            for x in &mut o[b_to..] {
                *x += 0.0;
            }
        }
        Ok(count)
    }
}

/// Magnitud y angulo a dos canales, sin saltos: con `t = av` si `mv > 0` y `-av` si no, sale
/// `(mv, mv - t)` si `av > 0` y `(mv + t, mv)` si no (lo mismo que los cuatro casos de la norma).
#[inline]
fn couple(mv: f32, av: f32) -> (f32, f32) {
    let t = if mv > 0.0 { av } else { -av };
    if av > 0.0 { (mv, mv - t) } else { (mv + t, mv) }
}

/// Deshace el acoplamiento de los `half` primeros valores (seccion 4.3.5). Como Chrome, del primer
/// paso al ultimo: la norma dice del ultimo al primero, y solo cambia algo si dos pasos comparten
/// canal (libvorbis no lo hace). Los pasos con los dos canales sin usar (a cero) se saltan: darian
/// cero. Da el trabajo: un paso es como un canal del bloque.
fn decouple(coupling: &[(usize, usize)], cur: &mut [Vec<f32>], half: usize, used: &[bool]) -> usize {
    let mut work = 0;
    for &(m, a) in coupling {
        work += 1;
        if !used[m] && !used[a] {
            continue;
        }
        work += half;
        tick(half);
        if m == a {
            // Ningun archivo valido (la configuracion lo rechaza), pero se hace como dice.
            for j in 0..half {
                let (nm, na) = couple(cur[m][j], cur[a][j]);
                cur[m][j] = nm;
                cur[a][j] = na;
            }
            continue;
        }
        let (lo, hi) = cur.split_at_mut(m.max(a));
        let (mc, ac) = if m < a { (&mut lo[m], &mut hi[0]) } else { (&mut hi[0], &mut lo[a]) };
        for (x, y) in mc[..half].iter_mut().zip(&mut ac[..half]) {
            (*x, *y) = couple(*x, *y);
        }
    }
    work
}

#[cfg(test)]
pub(crate) mod synthetic;
#[cfg(test)]
mod tests;
