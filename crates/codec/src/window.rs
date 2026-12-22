//! Ventana de salida: historial para las copias hacia atras y cola pendiente de entregar.
//!
//! Inflate y brotli usan un anillo con holgura detras (como el `ringbuffer` de brotli): se
//! escribe en linea recta desde `idx`, y cuando `idx` pasa del final se entrega lo pendiente y lo
//! escrito en la holgura vuelve al principio. El bufer esta siempre inicializado, asi que las
//! copias van a trozos fijos de 16 bytes aunque se pasen hasta 15 del final de lo que copian. Por
//! eso el anillo mide la ventana mas 16: lo que pisa ese exceso ya esta fuera de la ventana (en
//! brotli, ventana `2^w - 16` y anillo `2^w`, como en la referencia). Crece por duplicacion hasta
//! ese tamano: un flujo pequeno ocupa poco.
//!
//! Zstd usa el modo de dos mitades (`prev` y `buf`), que maneja el mismo.

/// Copia maxima de una vez sin dar la vuelta con un anillo grande (ver [`Window::line`]).
const LINE: usize = 8192;
/// Holgura fija: un simbolo de inflate (258 bytes), una palabra del diccionario de brotli (48) y
/// el exceso de un trozo de 16, con margen.
const BASE_SLOP: usize = 1024;
/// Tamano inicial del anillo.
const FIRST: usize = 16 << 10;
/// Desde aqui una copia con distancia de un trozo o mas va por `copy_from_slice` (`memcpy`);
/// antes, a trozos de 16 bytes, sin llamada (las de inflate, de 258 como mucho, todas).
const LONG: usize = 512;
/// Tamano inicial del anillo de una ventana pequena.
const SMALL_FIRST: usize = 4 << 10;
/// Anillo minimo cuando se sabe cuanto falta.
const LAST_MIN: usize = 1 << 10;
/// Hasta aqui el anillo empieza en `SMALL_FIRST` (si no, en `FIRST`).
const SMALL_WINDOW: usize = (64 << 10) + CHUNK;
/// Holgura tras un anillo de `size` bytes: la fija mas dos lineas (insercion y copia de brotli)
/// de hasta `LINE`, proporcionales al anillo para que uno pequeno no pague 17 KiB de mas.
fn slop(size: usize) -> usize {
    BASE_SLOP + 2 * (size / 8).clamp(256, LINE)
}

/// Trozo fijo de las copias.
const CHUNK: usize = 16;

/// Anillos guardados por hilo como mucho (inflate y brotli de ventana pequena; uno por flujo a
/// la vez, dos para una codificacion anidada).
const POOL: usize = 2;

/// Anillos de ventanas pequenas que dejan los flujos terminados de este hilo, ya a ceros: el
/// siguiente no reserva ni estrena paginas. Acotado a [`POOL`] de como mucho `SMALL_WINDOW` mas su
/// holgura (unos 150 KiB por hilo).
#[derive(Default)]
struct Rings(Vec<Vec<u8>>);

impl Rings {
    fn take(&mut self, len: usize) -> Option<Vec<u8>> {
        let i = self.0.iter().position(|d| d.len() >= len)?;
        Some(self.0.swap_remove(i))
    }
}

thread_local! {
    static RINGS: std::cell::RefCell<Rings> = std::cell::RefCell::new(Rings::default());
}

impl Drop for Window {
    fn drop(&mut self) {
        let full = SMALL_WINDOW + slop(SMALL_WINDOW);
        if self.halves || self.data.len() > full || self.data.len() < (SMALL_FIRST << 3) {
            return;
        }
        let mut d = std::mem::take(&mut self.data);
        // A ceros lo que se haya podido escribir: nada de un flujo pasa a otro.
        let used = if self.wrapped || self.lap > 0 { d.len() } else { (self.idx + slop(self.size)).min(d.len()) };
        d[..used].fill(0);
        let _ = RINGS.try_with(|r| {
            let mut r = r.borrow_mut();
            if r.0.len() < POOL {
                r.0.push(d);
            }
        });
    }
}

pub(crate) struct Window {
    /// Anillo: `size` bytes (como mucho la ventana mas un trozo) mas la holgura. `data[..idx]` es la vuelta actual y, si ya dio la
    /// vuelta, `data[idx..size]` el final de la anterior.
    pub data: Vec<u8>,
    /// Posicion de escritura en `data`.
    pub idx: usize,
    size: usize,
    max_size: usize,
    /// Salida total antes de `data[0]` en la vuelta actual.
    lap: u64,
    /// Ya hay una vuelta anterior completa en `data[idx..size]`.
    wrapped: bool,
    /// Hasta donde de la vuelta actual se ha entregado.
    fidx: usize,
    /// `idx` a partir del cual hay que mirar: fin del anillo o fin de la pieza.
    lim: usize,
    /// Total de salida en el que los decodificadores se paran (fin de la pieza de esta llamada).
    stop: u64,
    /// Un decodificador se paro en `stop`: le queda salida sin necesitar mas entrada.
    pub paused: bool,

    /// Modo de dos mitades (zstd): bufer actual.
    pub buf: Vec<u8>,
    /// En modo de dos mitades: la mitad anterior, ya entregada, que precede a `buf` en el
    /// historial.
    pub prev: Vec<u8>,
    flushed: usize,
    base: u64,
    keep: usize,
    halves: bool,
}

impl Window {
    pub fn new(keep: usize) -> Window {
        Window {
            data: Vec::new(),
            idx: 0,
            size: 0,
            max_size: keep + CHUNK,
            lap: 0,
            wrapped: false,
            fidx: 0,
            lim: 0,
            stop: u64::MAX,
            paused: false,
            buf: Vec::new(),
            prev: Vec::new(),
            flushed: 0,
            base: 0,
            keep,
            halves: false,
        }
    }

    /// Total de bytes producidos desde el inicio.
    #[inline(always)]
    pub fn total(&self) -> u64 {
        if self.halves { self.base + self.buf.len() as u64 } else { self.lap + self.idx as u64 }
    }

    #[inline(always)]
    pub fn pending(&self) -> usize {
        if self.halves { self.buf.len() - self.flushed } else { self.idx - self.fidx }
    }

    /// Bytes de historial a los que puede llegar una copia (desde el ultimo `clear_history`).
    #[inline(always)]
    pub fn hist(&self) -> usize {
        if self.wrapped { self.keep } else { self.idx }
    }

    /// `true` si hay que llamar a [`Window::wrap`] antes de escribir.
    #[inline(always)]
    pub fn full(&self) -> bool {
        self.idx >= self.size
    }

    /// Bytes que se pueden escribir sin pasar por [`Window::room`].
    #[inline(always)]
    pub fn free(&self) -> usize {
        self.lim.saturating_sub(self.idx)
    }

    /// Fin de la pieza de salida de esta llamada (ver [`Window::room`]).
    pub fn set_stop(&mut self, stop: u64) {
        self.stop = stop;
        self.paused = false;
        self.set_lim();
    }

    fn set_lim(&mut self) {
        let left = self.stop.saturating_sub(self.lap);
        self.lim = if left < self.size as u64 { left as usize } else { self.size };
    }

    /// Bytes que faltan para el fin de la pieza.
    #[inline(always)]
    pub fn budget(&self) -> u64 {
        self.stop.saturating_sub(self.total())
    }

    /// Antes de escribir un simbolo u orden: da la vuelta al anillo si hace falta y devuelve
    /// `true` (y marca `paused`) si la pieza ya esta llena. Comprobar es una sola comparacion.
    #[inline(always)]
    pub fn room(&mut self, out: &mut Vec<u8>) -> bool {
        self.idx >= self.lim && self.room_slow(out)
    }

    #[cold]
    fn room_slow(&mut self, out: &mut Vec<u8>) -> bool {
        if self.full() {
            self.wrap(out);
        }
        if self.total() >= self.stop {
            self.paused = true;
            return true;
        }
        false
    }

    /// Para decodificadores sin anillo (zstd): marca la pausa si la pieza ya esta llena.
    pub fn pause_if_done(&mut self) -> bool {
        if self.total() >= self.stop {
            self.paused = true;
        }
        self.paused
    }

    pub fn flush(&mut self, out: &mut Vec<u8>) {
        if !self.halves {
            out.extend_from_slice(&self.data[self.fidx..self.idx]);
            self.fidx = self.idx;
            return;
        }
        out.extend_from_slice(&self.buf[self.flushed..]);
        self.flushed = self.buf.len();
        // Como un bufer circular: cuando `buf` ya guarda toda la ventana pasa a ser la mitad
        // anterior y se escribe sobre la otra. El historial nunca se mueve de sitio.
        if self.buf.len() >= self.keep.max(1) {
            self.base += self.buf.len() as u64;
            std::mem::swap(&mut self.buf, &mut self.prev);
            self.buf.clear();
            self.flushed = 0;
        }
    }

    /// Con `idx` al final del anillo: entrega lo pendiente y deja `idx` dentro. Mientras no ha
    /// dado la vuelta el anillo crece; despues, lo escrito en la holgura pasa al principio.
    #[cold]
    pub fn wrap(&mut self, out: &mut Vec<u8>) {
        self.flush(out);
        if !self.wrapped && self.size < self.max_size {
            self.grow((self.idx + 1).next_power_of_two().max(self.size * 2), self.first());
            if self.idx < self.size {
                return;
            }
        }
        let (size, idx) = (self.size, self.idx);
        let new_idx = if idx - size < size {
            self.data.copy_within(size..idx, 0);
            idx - size
        } else {
            // Anillo mas pequeno que la holgura (brotli con ventana de 1 KiB): los ultimos `size`
            // bytes pasan a ser la vuelta anterior entera.
            self.data.copy_within(idx - size..idx, 0);
            0
        };
        self.lap += (idx - new_idx) as u64;
        self.idx = new_idx;
        self.fidx = new_idx;
        self.wrapped = true;
        self.set_lim();
    }

    /// Salida que se espera en breve (brotli: el meta-bloque que empieza). Antes de dar la
    /// primera vuelta, el anillo crece de una vez hasta cubrirla, como el `ringbuffer` de la
    /// referencia: un flujo pequeno reserva una sola vez.
    pub fn expect(&mut self, more: usize, last: bool) {
        if !self.wrapped && self.size < self.max_size && self.idx + more > self.size {
            // Tras el ultimo meta-bloque no viene mas: el anillo justo (con uno de sobra, para no
            // dar la vuelta al llegar al final), como la referencia. Reservar y poner a cero
            // `FIRST` costaba mas que decodificar una respuesta de cientos de bytes.
            let (want, least) = if last { (self.idx + more + 1, LAST_MIN) } else { (self.idx + more, self.first()) };
            self.grow(want.next_power_of_two(), least);
        }
    }

    /// Crece hasta `want` (sin pasar de la ventana y sin bajar de `FIRST`) antes de la primera
    /// vuelta. Bufer nuevo a ceros (el sistema da las paginas grandes a cero sin tocarlas) y solo
    /// se copia lo escrito: `resize` rellenaba y tocaba entero el anillo nuevo.
    #[cold]
    fn grow(&mut self, want: usize, first: usize) {
        // Si doblar otra vez ya pasaria de la ventana, de una vez hasta ella (inflate: 32 KiB mas
        // un trozo; si no, otra reserva entera solo por esos 16 bytes).
        let want = want.max(first);
        self.size = if want.saturating_mul(2) > self.max_size { self.max_size } else { want };
        let n = self.size + slop(self.size);
        if self.data.len() < n && self.idx == 0 && self.max_size <= SMALL_WINDOW {
            // Uno entero que dejo otro flujo de este hilo, ya a ceros.
            let full = self.max_size + slop(self.max_size);
            if let Some(d) = RINGS.with(|r| r.borrow_mut().take(full)) {
                self.data = d;
                self.size = self.max_size;
                self.set_lim();
                return;
            }
        }
        if self.data.len() < n {
            let mut d = vec![0; n];
            d[..self.idx].copy_from_slice(&self.data[..self.idx]);
            self.data = d;
        }
        self.set_lim();
    }

    /// Tamano minimo del anillo. Una ventana pequena (inflate: 32 KiB) empieza en `SMALL_FIRST`:
    /// la mayoria de las respuestas caben y no pagan las paginas nuevas de un anillo entero en
    /// cada flujo.
    fn first(&self) -> usize {
        if self.max_size <= SMALL_WINDOW { SMALL_FIRST } else { FIRST }
    }

    /// Copia o insercion maxima de una vez desde antes de `lim`: caben dos en la holgura.
    #[inline(always)]
    pub fn line(&self) -> usize {
        (slop(self.size) - BASE_SLOP) / 2
    }

    /// Byte `n` (>= 1) posiciones atras, o 0 si no hay historial tan largo.
    #[inline(always)]
    pub fn back(&self, n: usize) -> u8 {
        if n <= self.idx {
            self.data[self.idx - n]
        } else if self.wrapped {
            self.data[self.idx + self.size - n]
        } else {
            0
        }
    }

    /// Anade `s` dando las vueltas que hagan falta (bloques sin comprimir).
    pub fn extend(&mut self, mut s: &[u8], out: &mut Vec<u8>) {
        while !s.is_empty() {
            if self.full() {
                self.wrap(out);
            }
            let n = s.len().min(self.size - self.idx);
            self.data[self.idx..self.idx + n].copy_from_slice(&s[..n]);
            self.idx += n;
            s = &s[n..];
        }
    }

    /// Olvida el historial (nuevo miembro gzip); el total sigue contando.
    pub fn clear_history(&mut self, out: &mut Vec<u8>) {
        self.flush(out);
        if self.halves {
            self.base += self.buf.len() as u64;
            self.buf.clear();
            self.flushed = 0;
            return;
        }
        self.lap += self.idx as u64;
        self.idx = 0;
        self.fidx = 0;
        self.wrapped = false;
        self.set_lim();
    }

    /// Copia `len` bytes desde `dist` atras (permite solapamiento). Requiere `!full()`,
    /// `1 <= dist <= hist()` y `len <= line()` (inflate: 258).
    #[inline(always)]
    pub fn copy(&mut self, dist: usize, len: usize) {
        let d = self.idx;
        copy_at(&mut self.data, self.size, d, dist, len);
        self.idx = d + len;
    }

    /// Tamano del anillo (sin la holgura).
    #[inline(always)]
    pub fn size(&self) -> usize {
        self.size
    }

    /// Ya hay una vuelta anterior completa detras de `idx`.
    #[inline(always)]
    pub fn wrapped(&self) -> bool {
        self.wrapped
    }
}

/// [`Window::copy`] sobre el anillo `data` de `size` bytes, escribiendo en `d` (para los bucles
/// rapidos, que tienen el anillo prestado).
#[inline(always)]
pub(crate) fn copy_at(data: &mut [u8], size: usize, d: usize, dist: usize, len: usize) {
    if dist <= d {
        copy_line(data, d - dist, d, len);
    } else {
        copy_lap(data, size, d, dist, len);
    }
}

/// Copia dentro de la vuelta actual, de `s` a `d` (`s < d`).
#[inline(always)]
fn copy_line(data: &mut [u8], s: usize, d: usize, len: usize) {
    let dist = d - s;
    if len > 4 * CHUNK && (dist < CHUNK || len > LONG) {
        // Larga: copias sin solaparse que doblan el patron. Lo copiado mide siempre un
        // multiplo de `dist`, asi que copiar desde `s` sigue el periodo.
        let mut k = 0;
        while k < len {
            let n = (len - k).min(d + k - s);
            let (a, b) = data.split_at_mut(d + k);
            b[..n].copy_from_slice(&a[s..s + n]);
            k += n;
        }
    } else if dist >= CHUNK {
        // Cada trozo lee solo bytes ya definitivos: acaban antes de donde escribe.
        let mut k = 0;
        while k < len {
            let (a, b) = data.split_at_mut(d + k);
            b[..CHUNK].copy_from_slice(&a[s + k..s + k + CHUNK]);
            k += CHUNK;
        }
    } else {
        copy_short(data, s, d, len);
    }
}

/// Distancia menor que un trozo: el patron de `dist` bytes se repite. Se escribe un trozo
/// con el patron y el resto se copia desde un multiplo de `dist` que no baja de 16.
#[inline(always)]
fn copy_short(data: &mut [u8], s: usize, d: usize, len: usize) {
    let dist = d - s;
    let mut pat = [0u8; CHUNK];
    pat[..dist].copy_from_slice(&data[s..d]);
    let mut have = dist;
    while have < CHUNK {
        let n = have.min(CHUNK - have);
        pat.copy_within(..n, have);
        have += n;
    }
    data[d..d + CHUNK].copy_from_slice(&pat);
    let step = CHUNK - CHUNK % dist;
    let step = if step == CHUNK { CHUNK } else { step + dist };
    let mut k = CHUNK;
    while k < len {
        chunk(data, d + k - step, d + k);
        k += CHUNK;
    }
}

/// El origen empieza en la vuelta anterior, en `data[idx + size - dist..]`.
#[cold]
fn copy_lap(data: &mut [u8], size: usize, d: usize, dist: usize, len: usize) {
    let s = d + size - dist;
    let first = (size - s).min(len);
    // El origen va por delante del destino (o coincide): copiar hacia delante a trozos solo
    // lee bytes que aun no ha pisado. Lo que se pase de `size` es basura que se pisa luego.
    let mut k = 0;
    while k < first {
        chunk(data, s + k, d + k);
        k += CHUNK;
    }
    if first < len {
        // El resto sale del principio de la vuelta actual, ya a distancia `dist`.
        copy_line(data, 0, d + first, len - first);
    }
}

/// Copia un trozo de 16 bytes de `s` a `d` (sin solaparse o con `s < d` a distancia de al
/// menos un trozo). Con un arreglo intermedio de tamano fijo queda en una carga y un
/// almacenamiento; `copy_within` con un rango variable llamaba a `memmove` en cada trozo.
#[inline(always)]
pub(crate) fn chunk(data: &mut [u8], s: usize, d: usize) {
    let c: [u8; CHUNK] = data[s..s + CHUNK].try_into().expect("trozo");
    data[d..d + CHUNK].copy_from_slice(&c);
}

impl Window {
    /// Distancia maxima de las copias. En el anillo, antes de escribir nada.
    pub fn set_keep(&mut self, keep: usize) {
        self.keep = keep;
        if !self.halves {
            debug_assert!(self.total() == 0);
            self.max_size = keep + CHUNK;
        }
    }

    /// Modo de dos mitades (`prev` y `buf`) en vez del anillo: lo usa zstd, que lee las copias
    /// de ambas.
    pub fn set_two_halves(&mut self) {
        self.halves = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pooled() -> usize {
        RINGS.with(|r| r.borrow().0.len())
    }

    /// Lo que escribio un flujo (tambien lo que una copia a trozos deja pasado su final) no le
    /// llega al siguiente del hilo: el anillo vuelve del pool a ceros.
    #[test]
    fn pooled_ring_comes_back_zeroed() {
        for total in [20_000usize, 100_000] {
            RINGS.with(|r| r.borrow_mut().0.clear());
            let mut out = Vec::new();
            let mut w = Window::new(WINDOW_FOR_TEST);
            w.extend(&vec![0xAA; total], &mut out);
            w.copy(1, 3);
            let len = w.data.len();
            drop(w);
            assert_eq!(pooled(), 1, "{total}");
            let mut w = Window::new(WINDOW_FOR_TEST);
            w.extend(&[1], &mut out);
            assert_eq!(w.data.len(), len, "{total}: el del pool");
            assert!(w.data[1..].iter().all(|&b| b == 0), "{total}");
        }
    }

    /// El pool guarda como mucho `POOL` anillos, y ninguno de una ventana grande.
    #[test]
    fn pool_is_bounded() {
        RINGS.with(|r| r.borrow_mut().0.clear());
        let mut out = Vec::new();
        let ws: Vec<Window> = (0..5)
            .map(|_| {
                let mut w = Window::new(WINDOW_FOR_TEST);
                w.extend(&vec![7; 50_000], &mut out);
                w
            })
            .collect();
        drop(ws);
        assert_eq!(pooled(), POOL);
        RINGS.with(|r| r.borrow_mut().0.clear());
        let mut w = Window::new(1 << 20);
        w.extend(&vec![7; 300_000], &mut out);
        drop(w);
        assert_eq!(pooled(), 0);
    }

    const WINDOW_FOR_TEST: usize = 32768;
}
