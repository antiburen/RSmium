//! Flujo de entrada del tokenizador: una pila de trozos de texto.
//!
//! El trozo 0 es el flujo principal (lo que llega de la red o de `feed`). Los textos de
//! `document.write` se apilan encima, en el punto de insercion. Cada punto de insercion activo
//! (uno por script en ejecucion) limita la parte visible de la pila: el tokenizador no ve los
//! trozos que quedan por debajo hasta que el script termina.
//!
//! El preproceso de fin de linea (CR LF y CR sueltos pasan a LF) se hace al leer, de modo que
//! el resultado no depende de donde se corten los trozos.

/// Por debajo de este tamano no merece la pena compactar el trozo principal.
const COMPACT_MIN: usize = 4096;

struct Chunk {
    text: String,
    pos: usize,
}

pub(crate) struct Input {
    chunks: Vec<Chunk>,
    /// Niveles de punto de insercion: cuantos trozos habia al abrirse cada uno.
    markers: Vec<usize>,
    /// El ultimo caracter leido fue CR: un LF inmediato se descarta.
    skip_lf: bool,
    /// No llegara mas texto al flujo principal.
    finished: bool,
    /// Bytes consumidos del flujo principal (para el cambio de codificacion).
    main_consumed: usize,
    /// Todo lo consumido del flujo principal era ASCII.
    main_consumed_ascii: bool,
    place: Place,
}

/// Linea y columna (UTF-16, desde 0) de lo contado del flujo principal; `at`, hasta donde del
/// trozo actual. Se cuenta solo cuando se pregunta o antes de soltar texto.
#[derive(Default)]
struct Place {
    at: usize,
    line: u32,
    column: u32,
    cr: bool,
}

impl Place {
    fn count(&mut self, text: &str) {
        crate::work::add(text.len().saturating_sub(self.at));
        for c in text.get(self.at..).unwrap_or("").chars() {
            match c {
                '\r' => (self.line, self.column) = (self.line.saturating_add(1), 0),
                '\n' if !self.cr => (self.line, self.column) = (self.line.saturating_add(1), 0),
                '\n' => {}
                _ => self.column = self.column.saturating_add(c.len_utf16() as u32),
            }
            self.cr = c == '\r';
        }
        self.at = text.len();
    }
}

impl Input {
    pub(crate) fn new() -> Self {
        Self {
            chunks: vec![Chunk { text: String::new(), pos: 0 }],
            markers: Vec::new(),
            skip_lf: false,
            finished: false,
            main_consumed: 0,
            main_consumed_ascii: true,
            place: Place::default(),
        }
    }

    pub(crate) fn push_main(&mut self, s: &str) {
        let main = &mut self.chunks[0];
        if main.pos >= COMPACT_MIN && main.pos * 2 >= main.text.len() {
            self.place.count(&main.text[..main.pos]);
            self.place.at = 0;
            main.text.drain(..main.pos);
            main.pos = 0;
        }
        main.text.push_str(s);
    }

    /// Sustituye el texto principal aun no consumido (cambio de codificacion al vuelo).
    pub(crate) fn replace_main_rest(&mut self, s: &str) {
        let main = &mut self.chunks[0];
        self.place.count(&main.text[..main.pos]);
        self.place.at = 0;
        main.text.drain(..main.pos);
        main.pos = 0;
        main.text.clear();
        main.text.push_str(s);
    }

    pub(crate) fn main_consumed(&self) -> (usize, bool) {
        (self.main_consumed, self.main_consumed_ascii)
    }

    /// Linea y columna, desde 1, del siguiente caracter del flujo principal; `None` si se esta
    /// leyendo lo escrito con `document.write`.
    pub(crate) fn position(&mut self) -> Option<(u32, u32)> {
        self.drop_empty();
        let [main] = self.chunks.as_slice() else { return None };
        self.place.count(&main.text[..main.pos]);
        // Un CR ya leido deja por leer su LF, que no cuenta.
        Some((self.place.line.saturating_add(1), self.place.column.saturating_add(1)))
    }

    pub(crate) fn finish(&mut self) {
        self.finished = true;
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.finished
    }

    /// Abre un punto de insercion justo antes del siguiente caracter.
    pub(crate) fn push_marker(&mut self) {
        self.markers.push(self.chunks.len());
    }

    pub(crate) fn pop_marker(&mut self) {
        self.markers.pop();
    }

    pub(crate) fn marker_count(&self) -> usize {
        self.markers.len()
    }

    pub(crate) fn has_marker(&self) -> bool {
        !self.markers.is_empty()
    }

    /// Inserta texto en el punto de insercion actual. Falso si no hay ninguno.
    pub(crate) fn write(&mut self, s: &str) -> bool {
        let Some(&level) = self.markers.last() else { return false };
        if s.is_empty() {
            return true;
        }
        if self.chunks.len() > level {
            // Ya hay texto escrito pendiente en este nivel: lo nuevo va detras.
            self.chunks[level].text.push_str(s);
        } else {
            self.chunks.push(Chunk { text: s.to_owned(), pos: 0 });
        }
        true
    }

    fn floor(&self) -> usize {
        self.markers.last().copied().unwrap_or(0)
    }

    /// Quita los trozos escritos ya agotados de la parte visible.
    fn drop_empty(&mut self) {
        let floor = self.floor().max(1);
        while self.chunks.len() > floor {
            crate::work::add(1);
            let top = self.chunks.last().map(|c| c.pos >= c.text.len()).unwrap_or(false);
            if !top {
                break;
            }
            self.chunks.pop();
        }
    }

    #[cfg(test)]
    /// Se ha alcanzado el punto de insercion activo (no queda texto visible).
    pub(crate) fn at_insertion_point(&mut self) -> bool {
        self.has_marker() && self.visible_empty()
    }

    fn visible_empty(&mut self) -> bool {
        self.drop_empty();
        let floor = self.floor();
        self.chunks[floor..].iter().all(|c| c.pos >= c.text.len())
    }

    /// Fin del fichero: no hay ni habra mas caracteres.
    pub(crate) fn at_eof(&mut self) -> bool {
        self.finished && !self.has_marker() && self.visible_empty() && self.chunks.len() == 1
    }

    fn top(&mut self) -> Option<&mut Chunk> {
        self.drop_empty();
        let floor = self.floor();
        let n = self.chunks.len();
        if n == 0 {
            return None;
        }
        let c = &mut self.chunks[n - 1];
        if n - 1 < floor || c.pos >= c.text.len() { None } else { Some(c) }
    }

    /// Siguiente caracter sin consumirlo (ya normalizado).
    pub(crate) fn peek(&mut self) -> Option<char> {
        loop {
            let skip = self.skip_lf;
            let c = self.top()?;
            let ch = c.text[c.pos..].chars().next()?;
            if skip && ch == '\n' {
                self.advance_raw(1);
                self.skip_lf = false;
                continue;
            }
            return Some(if ch == '\r' { '\n' } else { ch });
        }
    }

    /// Consume el caracter devuelto por el ultimo `peek`.
    pub(crate) fn advance(&mut self) {
        let Some(c) = self.top() else { return };
        let Some(ch) = c.text[c.pos..].chars().next() else { return };
        let is_cr = ch == '\r';
        self.advance_raw(ch.len_utf8());
        self.skip_lf = is_cr;
    }

    fn advance_raw(&mut self, n: usize) {
        crate::work::add(n);
        let idx = self.chunks.len() - 1;
        let c = &mut self.chunks[idx];
        if idx == 0 {
            self.main_consumed += n;
            if self.main_consumed_ascii && !c.text.as_bytes()[c.pos..c.pos + n].is_ascii() {
                self.main_consumed_ascii = false;
            }
        }
        c.pos += n;
    }

    /// Consume una tirada de caracteres que no estan en `stops` (bytes ASCII) y no son CR
    /// ni NUL, anadiendola a `out`. Devuelve si consumio algo.
    pub(crate) fn take_run(&mut self, stops: &[u8], out: &mut String) -> bool {
        // Los bytes de parada son ASCII, asi que la tirada acaba en un limite de caracter.
        self.take_while(|b| b != b'\r' && b != 0 && !stops.contains(&b), out)
    }

    /// Consume y anade a `out` la tirada de bytes que `keep` acepta. No puede aceptar CR ni NUL,
    /// y ha de aceptar todos los bytes de un caracter de varios o ninguno.
    pub(crate) fn take_while(&mut self, keep: impl Fn(u8) -> bool, out: &mut String) -> bool {
        if self.skip_lf {
            return false;
        }
        let Some(c) = self.top() else { return false };
        let bytes = &c.text.as_bytes()[c.pos..];
        let n = bytes.iter().position(|b| !keep(*b)).unwrap_or(bytes.len());
        if n == 0 {
            return false;
        }
        // Lo comun es una sola tirada por cadena: justa, pasa al DOM sin volver a reservar.
        if out.capacity() == 0 {
            out.reserve_exact(n);
        }
        out.push_str(&c.text[c.pos..c.pos + n]);
        self.advance_raw(n);
        true
    }

    /// Mira hasta `max` caracteres por delante (normalizados) sin consumirlos. Devuelve si la
    /// vista se corto por falta de texto disponible (y no por llegar a `max`).
    pub(crate) fn lookahead(&mut self, max: usize, out: &mut Vec<char>) -> bool {
        out.clear();
        self.drop_empty();
        let floor = self.floor();
        let mut skip = self.skip_lf;
        let mut pending_cr = false;
        for c in self.chunks[floor..].iter().rev() {
            crate::work::add(1);
            for ch in c.text[c.pos..].chars() {
                crate::work::add(1);
                if out.len() >= max {
                    return false;
                }
                if skip && ch == '\n' {
                    skip = false;
                    continue;
                }
                skip = false;
                if pending_cr && ch == '\n' {
                    pending_cr = false;
                    continue;
                }
                pending_cr = ch == '\r';
                out.push(if ch == '\r' { '\n' } else { ch });
            }
        }
        out.len() < max
    }

    /// Consume `n` caracteres normalizados (los vistos con `lookahead`).
    pub(crate) fn skip(&mut self, n: usize) {
        for _ in 0..n {
            crate::work::add(1);
            if self.peek().is_none() {
                return;
            }
            self.advance();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(i: &mut Input) -> String {
        let mut s = String::new();
        while let Some(c) = i.peek() {
            crate::work::add(1);
            s.push(c);
            i.advance();
        }
        s
    }

    #[test]
    fn newlines_are_normalized_across_chunks() {
        let mut i = Input::new();
        i.push_main("a\r");
        assert_eq!(drain(&mut i), "a\n");
        i.push_main("\nb\r\r\nc");
        assert_eq!(drain(&mut i), "b\n\nc");
    }

    #[test]
    fn writes_go_before_the_rest() {
        let mut i = Input::new();
        i.push_main("ab");
        i.advance();
        i.push_marker();
        assert!(i.write("X"));
        assert!(i.write("Y"));
        assert_eq!(drain(&mut i), "XY");
        assert!(i.at_insertion_point());
        i.pop_marker();
        assert_eq!(drain(&mut i), "b");
        assert!(!i.write("Z"));
    }

    #[test]
    fn lookahead_spans_chunks() {
        let mut i = Input::new();
        i.push_main("DOC");
        let mut v = Vec::new();
        assert!(i.lookahead(7, &mut v));
        assert_eq!(v.len(), 3);
        i.push_main("TYPE x");
        assert!(!i.lookahead(7, &mut v));
        assert_eq!(v.iter().collect::<String>(), "DOCTYPE");
    }
}
