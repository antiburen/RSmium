//! Campo de texto de una linea: cursor, seleccion, palabras, deshacer y composicion IME.

/// Longitud maxima del contenido.
pub const MAX_TEXT: usize = 64 << 10;

#[derive(Default, Clone, Debug)]
pub struct TextEdit {
    pub text: String,
    /// Cursor (byte).
    pub cursor: usize,
    /// Otro extremo de la seleccion.
    pub anchor: usize,
    /// Composicion IME en curso y su cursor.
    pub preedit: Option<(String, Option<usize>)>,
    /// Desplazamiento horizontal de la vista (pixeles).
    pub scroll: f32,
    undo: Vec<(String, usize)>,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl TextEdit {
    pub fn new(text: &str) -> TextEdit {
        let mut e = TextEdit::default();
        e.set(text);
        e
    }

    /// Sustituye el texto y lo selecciona entero.
    pub fn set(&mut self, text: &str) {
        self.text = text.chars().filter(|c| !c.is_control()).take(MAX_TEXT).collect();
        self.anchor = 0;
        self.cursor = self.text.len();
        self.preedit = None;
        self.scroll = 0.0;
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    pub fn selection(&self) -> (usize, usize) {
        (self.cursor.min(self.anchor), self.cursor.max(self.anchor))
    }

    pub fn has_selection(&self) -> bool {
        self.cursor != self.anchor
    }

    pub fn selected(&self) -> &str {
        let (a, b) = self.selection();
        &self.text[a..b]
    }

    fn save_undo(&mut self) {
        if self.undo.last().is_none_or(|u| u.0 != self.text) {
            self.undo.push((self.text.clone(), self.cursor));
            if self.undo.len() > 100 {
                self.undo.remove(0);
            }
        }
    }

    pub fn undo(&mut self) {
        if let Some((t, c)) = self.undo.pop() {
            self.text = t;
            self.cursor = c.min(self.text.len());
            self.anchor = self.cursor;
        }
    }

    fn delete_selection(&mut self) -> bool {
        let (a, b) = self.selection();
        if a == b {
            return false;
        }
        self.text.replace_range(a..b, "");
        self.cursor = a;
        self.anchor = a;
        true
    }

    pub fn insert(&mut self, s: &str) {
        let s: String = s.chars().map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c }).filter(|c| !c.is_control()).collect();
        if s.is_empty() && !self.has_selection() {
            return;
        }
        self.save_undo();
        self.delete_selection();
        let room = MAX_TEXT.saturating_sub(self.text.len());
        let mut end = s.len().min(room);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        self.text.insert_str(self.cursor, &s[..end]);
        self.cursor += end;
        self.anchor = self.cursor;
    }

    fn prev(&self, i: usize) -> usize {
        self.text[..i].char_indices().next_back().map_or(0, |(j, _)| j)
    }

    fn next(&self, i: usize) -> usize {
        self.text[i..].chars().next().map_or(i, |c| i + c.len_utf8())
    }

    fn word_left(&self, mut i: usize) -> usize {
        while i > 0 && !is_word(self.text[..i].chars().next_back().unwrap_or(' ')) {
            i = self.prev(i);
        }
        while i > 0 && is_word(self.text[..i].chars().next_back().unwrap_or(' ')) {
            i = self.prev(i);
        }
        i
    }

    fn word_right(&self, mut i: usize) -> usize {
        let n = self.text.len();
        while i < n && is_word(self.text[i..].chars().next().unwrap_or(' ')) {
            i = self.next(i);
        }
        while i < n && !is_word(self.text[i..].chars().next().unwrap_or('a')) {
            i = self.next(i);
        }
        i
    }

    pub fn backspace(&mut self, word: bool) {
        self.save_undo();
        if self.delete_selection() {
            return;
        }
        let to = if word { self.word_left(self.cursor) } else { self.prev(self.cursor) };
        self.text.replace_range(to..self.cursor, "");
        self.cursor = to;
        self.anchor = to;
    }

    pub fn delete(&mut self, word: bool) {
        self.save_undo();
        if self.delete_selection() {
            return;
        }
        let to = if word { self.word_right(self.cursor) } else { self.next(self.cursor) };
        self.text.replace_range(self.cursor..to, "");
        self.anchor = self.cursor;
    }

    pub fn left(&mut self, shift: bool, word: bool) {
        if !shift && self.has_selection() {
            self.cursor = self.selection().0;
        } else {
            self.cursor = if word { self.word_left(self.cursor) } else { self.prev(self.cursor) };
        }
        if !shift {
            self.anchor = self.cursor;
        }
    }

    pub fn right(&mut self, shift: bool, word: bool) {
        if !shift && self.has_selection() {
            self.cursor = self.selection().1;
        } else {
            self.cursor = if word { self.word_right(self.cursor) } else { self.next(self.cursor) };
        }
        if !shift {
            self.anchor = self.cursor;
        }
    }

    pub fn home(&mut self, shift: bool) {
        self.cursor = 0;
        if !shift {
            self.anchor = 0;
        }
    }

    pub fn end(&mut self, shift: bool) {
        self.cursor = self.text.len();
        if !shift {
            self.anchor = self.cursor;
        }
    }

    /// Coloca el cursor en `byte` (ajustado a un limite de caracter).
    pub fn click(&mut self, byte: usize, shift: bool) {
        let mut b = byte.min(self.text.len());
        while !self.text.is_char_boundary(b) {
            b -= 1;
        }
        self.cursor = b;
        if !shift {
            self.anchor = b;
        }
    }

    pub fn select_word(&mut self, byte: usize) {
        self.click(byte, false);
        let a = if self.cursor > 0 && is_word(self.text[..self.cursor].chars().next_back().unwrap_or(' ')) { self.word_left(self.cursor) } else { self.cursor };
        let mut b = self.cursor;
        while b < self.text.len() && is_word(self.text[b..].chars().next().unwrap_or(' ')) {
            b = self.next(b);
        }
        self.anchor = a;
        self.cursor = b;
    }

    /// Texto visible con la composicion IME insertada en el cursor.
    pub fn display(&self) -> (String, usize) {
        match &self.preedit {
            Some((p, _)) if !p.is_empty() => {
                let (a, b) = self.selection();
                let mut s = String::with_capacity(self.text.len() + p.len());
                s.push_str(&self.text[..a]);
                s.push_str(p);
                s.push_str(&self.text[b..]);
                (s, a)
            }
            _ => (self.text.clone(), self.cursor),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing() {
        let mut e = TextEdit::new("hola mundo");
        assert_eq!(e.selected(), "hola mundo");
        e.end(false);
        e.backspace(true);
        assert_eq!(e.text, "hola ");
        e.insert("señor");
        assert_eq!(e.text, "hola señor");
        e.left(true, true);
        assert_eq!(e.selected(), "señor");
        e.insert("ñ\n");
        assert_eq!(e.text, "hola ñ ");
        e.undo();
        assert_eq!(e.text, "hola señor");
        e.home(false);
        e.delete(true);
        assert_eq!(e.text, "señor");
        e.select_word(3);
        assert_eq!(e.selected(), "señor");
    }
}
