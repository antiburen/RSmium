//! Ventana de salida: historial para las copias hacia atras y cola pendiente de entregar.

pub(crate) struct Window {
    pub buf: Vec<u8>,
    flushed: usize,
    base: u64,
    keep: usize,
}

impl Window {
    pub fn new(keep: usize) -> Window {
        Window { buf: Vec::new(), flushed: 0, base: 0, keep }
    }

    /// Total de bytes producidos desde el inicio.
    #[inline(always)]
    pub fn total(&self) -> u64 {
        self.base + self.buf.len() as u64
    }

    #[inline(always)]
    pub fn pending(&self) -> usize {
        self.buf.len() - self.flushed
    }

    pub fn flush(&mut self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.buf[self.flushed..]);
        self.flushed = self.buf.len();
        let limit = self.keep + (self.keep / 2).max(1 << 18);
        if self.buf.len() > limit {
            let drop = self.buf.len() - self.keep;
            self.buf.drain(..drop);
            self.base += drop as u64;
            self.flushed = self.buf.len();
        }
    }

    /// Olvida el historial (nuevo miembro gzip); el total sigue contando.
    pub fn clear_history(&mut self, out: &mut Vec<u8>) {
        self.flush(out);
        self.base += self.buf.len() as u64;
        self.buf.clear();
        self.flushed = 0;
    }

    /// Copia `len` bytes desde `dist` atras (permite solapamiento).
    #[inline(always)]
    pub fn copy(&mut self, dist: usize, len: usize) {
        let start = self.buf.len() - dist;
        if dist >= len {
            self.buf.extend_from_within(start..start + len);
        } else if dist == 1 {
            let b = self.buf[start];
            self.buf.resize(self.buf.len() + len, b);
        } else {
            // Solapada: la salida repite el patron de `dist` bytes; cada copia puede leer
            // todo lo ya escrito desde `start`, asi que el trozo se dobla en cada vuelta.
            self.buf.reserve(len);
            let mut left = len;
            while left > 0 {
                let n = left.min(self.buf.len() - start);
                self.buf.extend_from_within(start..start + n);
                left -= n;
            }
        }
    }
}

impl Window {
    pub fn set_keep(&mut self, keep: usize) {
        self.keep = keep;
    }
}
