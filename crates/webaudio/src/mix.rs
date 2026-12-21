//! Buses de audio de un cuanto y reglas de mezcla de canales (subida y bajada) de la especificacion.

use crate::QUANTUM;
use std::cell::Cell;

thread_local! {
    /// Bytes que el cuanto en curso puede anadir a buses y lineas de retardo (lo fija
    /// `Graph::render_quantum` con su margen; fuera de un calculo no hay tope).
    static GROWTH: Cell<usize> = const { Cell::new(usize::MAX) };
}

/// Pide `bytes` mas al margen del cuanto; sin margen no se crece (y eso suena a silencio).
pub(crate) fn grow(bytes: usize) -> bool {
    GROWTH.with(|g| {
        let left = g.get();
        let ok = left >= bytes;
        if ok {
            g.set(left - bytes);
        }
        ok
    })
}

/// Lleva `v` a `n` elementos (o lo recorta) si hay margen para lo que tenga que reservar;
/// devuelve cuantos tiene de los `n`. Estado por canal de los nodos: los canales que no caben
/// suenan a silencio, como en los buses.
pub(crate) fn grow_vec<T: Clone>(v: &mut Vec<T>, n: usize, fill: T) -> usize {
    if n <= v.len() {
        v.truncate(n);
    } else {
        let extra = n.saturating_sub(v.capacity()) * std::mem::size_of::<T>();
        if extra == 0 || grow(extra) {
            v.reserve_exact(n - v.len());
            v.resize(n, fill);
        }
    }
    v.len()
}

/// Margen que no gastan las lineas de retardo al crecer: queda para los buses (si no, unas
/// lineas largas se lo comerian todo y el destino se quedaria sin canales).
pub(crate) const BUS_RESERVE: usize = 8 << 20;

/// Como `grow`, para bloques grandes: solo si despues quedan `BUS_RESERVE` bytes.
pub(crate) fn grow_big(bytes: usize) -> bool {
    GROWTH.with(|g| {
        let left = g.get();
        let ok = left >= bytes.saturating_add(BUS_RESERVE);
        if ok {
            g.set(left - bytes);
        }
        ok
    })
}

/// Ejecuta `f` con `budget` bytes de margen; devuelve lo que sobra.
pub(crate) fn with_growth<R>(budget: usize, f: impl FnOnce() -> R) -> (R, usize) {
    let old = GROWTH.with(|g| g.replace(budget));
    let r = f();
    let left = GROWTH.with(|g| g.replace(old));
    (r, left)
}

static ZERO: [f32; QUANTUM] = [0.0; QUANTUM];

/// Bloque de `n` canales de `QUANTUM` muestras, contiguos. Si al crecer no hay margen, los
/// canales que no caben leen silencio y lo que se escribe en ellos se pierde.
#[derive(Clone, Debug)]
pub(crate) struct Bus {
    n: usize,
    data: Vec<f32>,
    /// Destino de lo que se escribe en canales sin memoria (dos, por `pair_mut`).
    spare: Vec<f32>,
}

impl Default for Bus {
    fn default() -> Bus {
        Bus::new()
    }
}

impl Bus {
    /// Un canal de silencio.
    pub(crate) fn new() -> Bus {
        Bus { n: 1, data: vec![0.0; QUANTUM], spare: Vec::new() }
    }

    pub(crate) fn channels(&self) -> usize {
        self.n
    }

    /// Bytes propios (capacidad reservada).
    pub(crate) fn bytes(&self) -> usize {
        // El canal de sobra (`spare`) cuenta desde el principio: se crea en pleno calculo, sin margen.
        std::mem::size_of::<Bus>() + (self.data.capacity() + self.spare.capacity().max(2 * QUANTUM)) * 4
    }

    /// Canales con memoria.
    fn have(&self) -> usize {
        self.data.len() / QUANTUM
    }

    /// Asegura capacidad para `want` muestras si hay margen; devuelve las que caben.
    fn room(&mut self, want: usize) -> usize {
        let cap = self.data.capacity();
        if want > cap && grow((want - cap) * 4) {
            self.data.reserve_exact(want - self.data.len());
        }
        want.min(self.data.capacity() / QUANTUM * QUANTUM)
    }

    /// Cambia el numero de canales sin limpiar los que ya existian.
    pub(crate) fn set_channels(&mut self, n: usize) {
        let n = n.max(1);
        self.n = n;
        let len = self.room(n * QUANTUM);
        self.data.resize(len, 0.0);
    }

    /// `n` canales de silencio.
    pub(crate) fn silence(&mut self, n: usize) {
        self.set_channels(n);
        self.data.fill(0.0);
    }

    pub(crate) fn ch(&self, c: usize) -> &[f32] {
        let c = c.min(self.n - 1);
        if c >= self.have() {
            return &ZERO;
        }
        &self.data[c * QUANTUM..(c + 1) * QUANTUM]
    }

    fn spare(&mut self) -> &mut [f32] {
        if self.spare.len() < 2 * QUANTUM {
            self.spare = vec![0.0; 2 * QUANTUM];
        }
        &mut self.spare
    }

    pub(crate) fn ch_mut(&mut self, c: usize) -> &mut [f32] {
        let c = c.min(self.n - 1);
        if c >= self.have() {
            return &mut self.spare()[..QUANTUM];
        }
        &mut self.data[c * QUANTUM..(c + 1) * QUANTUM]
    }

    /// Dos canales distintos a la vez (`a != b`).
    pub(crate) fn pair_mut(&mut self, a: usize, b: usize) -> (&mut [f32], &mut [f32]) {
        let (lo, hi, swap) = if a < b { (a, b, false) } else { (b, a, true) };
        let have = self.have();
        let (x, y) = if hi < have {
            let (x, y) = self.data.split_at_mut(hi * QUANTUM);
            (&mut x[lo * QUANTUM..(lo + 1) * QUANTUM], &mut y[..QUANTUM])
        } else if lo < have {
            if self.spare.len() < 2 * QUANTUM {
                self.spare = vec![0.0; 2 * QUANTUM];
            }
            (&mut self.data[lo * QUANTUM..(lo + 1) * QUANTUM], &mut self.spare[..QUANTUM])
        } else {
            let (x, y) = self.spare().split_at_mut(QUANTUM);
            (x, y)
        };
        if swap { (y, x) } else { (x, y) }
    }

    pub(crate) fn copy_from(&mut self, other: &Bus) {
        self.n = other.n;
        let len = self.room(other.data.len());
        self.data.clear();
        self.data.extend_from_slice(&other.data[..len]);
    }
}

const SQRT_HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;

fn add(dst: &mut [f32], src: &[f32], k: f32) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d += k * s;
    }
}

fn add1(dst: &mut [f32], src: &[f32]) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d += s;
    }
}

/// Suma `src` en `dst`, adaptando los canales de `src` a los de `dst`.
/// `speakers` aplica las reglas de altavoces para 1, 2, 4 y 6 canales; si no, discretas.
pub(crate) fn mix_into(dst: &mut Bus, src: &Bus, speakers: bool) {
    let (a, b) = (src.n, dst.n);
    if a == b {
        add1(&mut dst.data, &src.data);
        return;
    }
    if speakers && mix_speakers(dst, src) {
        return;
    }
    // Discreto: se copian los canales comunes; los que sobran se descartan y los que faltan quedan en silencio.
    for c in 0..a.min(b) {
        add1(dst.ch_mut(c), src.ch(c));
    }
}

fn mix_speakers(dst: &mut Bus, src: &Bus) -> bool {
    let s = |c: usize| src.ch(c);
    match (src.n, dst.n) {
        (1, 2) | (1, 4) => {
            add1(dst.ch_mut(0), s(0));
            add1(dst.ch_mut(1), s(0));
        }
        (1, 6) => add1(dst.ch_mut(2), s(0)),
        (2, 4) | (2, 6) => {
            add1(dst.ch_mut(0), s(0));
            add1(dst.ch_mut(1), s(1));
        }
        (4, 6) => {
            add1(dst.ch_mut(0), s(0));
            add1(dst.ch_mut(1), s(1));
            add1(dst.ch_mut(4), s(2));
            add1(dst.ch_mut(5), s(3));
        }
        (2, 1) => {
            let d = dst.ch_mut(0);
            add(d, s(0), 0.5);
            add(d, s(1), 0.5);
        }
        (4, 1) => {
            let d = dst.ch_mut(0);
            for c in 0..4 {
                add(d, s(c), 0.25);
            }
        }
        (6, 1) => {
            let d = dst.ch_mut(0);
            for i in 0..QUANTUM {
                d[i] += SQRT_HALF * (s(0)[i] + s(1)[i]) + s(2)[i] + 0.5 * (s(4)[i] + s(5)[i]);
            }
        }
        (4, 2) => {
            for (o, (x, y)) in [(0, (0, 2)), (1, (1, 3))] {
                let d = dst.ch_mut(o);
                for i in 0..QUANTUM {
                    d[i] += 0.5 * (s(x)[i] + s(y)[i]);
                }
            }
        }
        (6, 2) => {
            for (o, (x, y)) in [(0, (0, 4)), (1, (1, 5))] {
                let d = dst.ch_mut(o);
                for i in 0..QUANTUM {
                    d[i] += s(x)[i] + SQRT_HALF * (s(2)[i] + s(y)[i]);
                }
            }
        }
        (6, 4) => {
            for o in 0..2 {
                let d = dst.ch_mut(o);
                for i in 0..QUANTUM {
                    d[i] += s(o)[i] + SQRT_HALF * s(2)[i];
                }
            }
            add1(dst.ch_mut(2), s(4));
            add1(dst.ch_mut(3), s(5));
        }
        _ => return false,
    }
    true
}

/// Baja `src` a mono (reglas de altavoces) y lo suma en `dst`.
pub(crate) fn add_mono(dst: &mut [f32], src: &Bus) {
    let mut tmp = Bus::new();
    tmp.silence(1);
    mix_into(&mut tmp, src, true);
    add1(dst, tmp.ch(0));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bus(vals: &[f32]) -> Bus {
        let mut b = Bus::new();
        b.silence(vals.len());
        for (c, v) in vals.iter().enumerate() {
            b.ch_mut(c).fill(*v);
        }
        b
    }

    #[test]
    fn same_count_adds() {
        let mut d = bus(&[1.0, 2.0]);
        mix_into(&mut d, &bus(&[0.5, 0.25]), true);
        assert_eq!((d.ch(0)[5], d.ch(1)[5]), (1.5, 2.25));
    }

    #[test]
    fn pair_mut_order() {
        let mut b = bus(&[1.0, 2.0, 3.0]);
        let (x, y) = b.pair_mut(2, 0);
        assert_eq!((x[0], y[0]), (3.0, 1.0));
    }
}
