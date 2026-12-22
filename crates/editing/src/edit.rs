//! Edicion de un campo de texto: cursor, seleccion, deshacer y composicion con IME.
//!
//! Las posiciones son bytes UTF-8 en limites de grafema.

use crate::limits::{MAX_FIELD, MAX_UNDO};
use rsm_text::unicode::segment::{grapheme_boundaries, next_grapheme_boundary, prev_grapheme_boundary, word_boundaries};
use std::ops::Range;

#[derive(Clone)]
struct Snapshot {
    text: String,
    anchor: usize,
    caret: usize,
}

/// Cambios seguidos de la misma clase se deshacen juntos.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Typing,
    Deleting,
    Other,
}

#[doc(hidden)] // interno de rsm-engine
pub struct TextEdit {
    text: String,
    pub anchor: usize,
    pub caret: usize,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last: Kind,
    /// Texto provisional de la composicion en curso.
    preedit: Option<Range<usize>>,
    /// Columna que conserva el cursor al subir o bajar de linea.
    pub goal_x: Option<f32>,
}

impl TextEdit {
    pub fn new(text: String) -> Self {
        let n = text.len();
        Self { text, anchor: n, caret: n, undo: Vec::new(), redo: Vec::new(), last: Kind::Other, preedit: None, goal_x: None }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    pub fn selected(&self) -> &str {
        self.text.get(self.selection()).unwrap_or("")
    }

    pub fn preedit(&self) -> Option<Range<usize>> {
        self.preedit.clone()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn save(&mut self, kind: Kind) {
        let joined = kind != Kind::Other && kind == self.last && self.selection().is_empty() && !self.undo.is_empty();
        self.last = kind;
        self.redo.clear();
        if joined {
            return;
        }
        // Un campo enorme no guarda cientos de copias.
        let room = (8 * MAX_FIELD / self.text.len().max(1)).clamp(1, MAX_UNDO);
        while self.undo.len() >= room {
            self.undo.remove(0);
        }
        self.undo.push(Snapshot { text: self.text.clone(), anchor: self.anchor, caret: self.caret });
    }

    fn replace(&mut self, r: Range<usize>, with: &str) {
        self.text.replace_range(r.clone(), with);
        self.caret = r.start + with.len();
        self.anchor = self.caret;
        self.goal_x = None;
    }

    /// Sustituye la seleccion. `max` es la longitud admitida en unidades UTF-16.
    pub fn insert(&mut self, s: &str, max: Option<usize>) -> bool {
        self.cancel_preedit();
        let sel = self.selection();
        let used = self.text.encode_utf16().count() - self.selected().encode_utf16().count();
        let mut left = max.map_or(usize::MAX, |m| m.saturating_sub(used));
        let bytes = MAX_FIELD.saturating_sub(self.text.len() - sel.len());
        let mut end = 0;
        for g in grapheme_boundaries(s).windows(2) {
            let n = s[g[0]..g[1]].encode_utf16().count();
            if n > left || g[1] > bytes {
                break;
            }
            left -= n;
            end = g[1];
        }
        let s = &s[..end];
        if s.is_empty() && sel.is_empty() {
            return false;
        }
        let single = s.chars().count() == 1 && !s.contains('\n');
        self.save(if single { Kind::Typing } else { Kind::Other });
        self.replace(sel, s);
        if s.ends_with(' ') {
            // La palabra siguiente se deshace aparte.
            self.last = Kind::Other;
        }
        true
    }

    /// Cambio hecho por la pagina o por un restablecimiento: no se puede deshacer.
    pub fn set(&mut self, text: String) {
        *self = Self::new(text);
    }

    fn prev(&self, at: usize, word: bool) -> usize {
        if word { word_left(&self.text, at) } else { prev_grapheme_boundary(&self.text, at) }
    }

    fn next(&self, at: usize, word: bool) -> usize {
        if word { word_right(&self.text, at) } else { next_grapheme_boundary(&self.text, at) }
    }

    pub fn backspace(&mut self, word: bool) -> bool {
        self.cancel_preedit();
        let mut r = self.selection();
        if r.is_empty() {
            r.start = self.prev(r.end, word);
        }
        self.erase(r)
    }

    pub fn delete(&mut self, word: bool) -> bool {
        self.cancel_preedit();
        let mut r = self.selection();
        if r.is_empty() {
            r.end = self.next(r.start, word);
        }
        self.erase(r)
    }

    fn erase(&mut self, r: Range<usize>) -> bool {
        if r.is_empty() {
            return false;
        }
        self.save(if self.selection().is_empty() { Kind::Deleting } else { Kind::Other });
        self.replace(r, "");
        true
    }

    pub fn move_to(&mut self, at: usize, extend: bool) {
        self.cancel_preedit();
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        self.caret = at;
        if !extend {
            self.anchor = at;
        }
        self.last = Kind::Other;
        self.goal_x = None;
    }

    pub fn left(&mut self, extend: bool, word: bool) {
        let s = self.selection();
        let to = if !extend && !s.is_empty() && !word { s.start } else { self.prev(self.caret, word) };
        self.move_to(to, extend);
    }

    pub fn right(&mut self, extend: bool, word: bool) {
        let s = self.selection();
        let to = if !extend && !s.is_empty() && !word { s.end } else { self.next(self.caret, word) };
        self.move_to(to, extend);
    }

    pub fn select(&mut self, r: Range<usize>) {
        self.move_to(r.start, false);
        self.move_to(r.end, true);
    }

    pub fn select_all(&mut self) {
        self.select(0..self.text.len());
    }

    /// Palabra (o espacios) en una posicion.
    pub fn word_at(&self, at: usize) -> Range<usize> {
        word_range(&self.text, at)
    }

    pub fn undo(&mut self) -> bool {
        self.cancel_preedit();
        let Some(s) = self.undo.pop() else { return false };
        self.redo.push(Snapshot { text: std::mem::take(&mut self.text), anchor: self.anchor, caret: self.caret });
        self.restore(s);
        true
    }

    pub fn redo(&mut self) -> bool {
        self.cancel_preedit();
        let Some(s) = self.redo.pop() else { return false };
        self.undo.push(Snapshot { text: std::mem::take(&mut self.text), anchor: self.anchor, caret: self.caret });
        self.restore(s);
        true
    }

    fn restore(&mut self, s: Snapshot) {
        (self.text, self.anchor, self.caret) = (s.text, s.anchor, s.caret);
        self.last = Kind::Other;
        self.goal_x = None;
    }

    // --- IME ---

    /// Texto de la composicion en curso; sustituye al anterior.
    pub fn set_preedit(&mut self, s: &str, cursor: Option<usize>) {
        let r = match self.preedit.take() {
            Some(r) => r,
            None => {
                if s.is_empty() {
                    return;
                }
                self.save(Kind::Other);
                self.selection()
            }
        };
        let start = r.start;
        self.replace(r, s);
        let at = start + cursor.filter(|c| s.is_char_boundary(*c)).unwrap_or(s.len());
        (self.caret, self.anchor) = (at, at);
        if s.is_empty() {
            self.undo.pop();
        } else {
            self.preedit = Some(start..start + s.len());
        }
    }

    /// Quita el texto provisional.
    pub fn cancel_preedit(&mut self) {
        if self.preedit.is_some() {
            self.set_preedit("", None);
        }
    }
}

/// Principio de la palabra que hay antes de `at` (Ctrl+izquierda, como en Windows).
#[doc(hidden)] // interno de rsm-engine
pub fn word_left(text: &str, at: usize) -> usize {
    let mut p = at;
    for w in word_boundaries(&text[..at]).windows(2).rev() {
        p = w[0];
        if text[w[0]..w[1]].chars().any(char::is_alphanumeric) {
            break;
        }
    }
    p
}

/// Principio de la palabra siguiente a `at` (Ctrl+derecha, como en Windows).
#[doc(hidden)] // interno de rsm-engine
pub fn word_right(text: &str, at: usize) -> usize {
    let rest = &text[at..];
    let mut seen = false;
    for w in word_boundaries(rest).windows(2) {
        let alnum = rest[w[0]..w[1]].chars().any(char::is_alphanumeric);
        if seen && !rest[w[0]..w[1]].chars().all(char::is_whitespace) {
            return at + w[0];
        }
        seen |= alnum || w[0] == 0;
    }
    text.len()
}

/// Palabra (o tramo entre palabras) que contiene la posicion.
#[doc(hidden)] // interno de rsm-engine
pub fn word_range(text: &str, at: usize) -> Range<usize> {
    let b = word_boundaries(text);
    let i = b.partition_point(|x| *x <= at).clamp(1, b.len().max(2) - 1);
    match (b.get(i - 1), b.get(i)) {
        (Some(&a), Some(&z)) => a..z,
        _ => 0..text.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_is_undone_by_words() {
        let mut e = TextEdit::new(String::new());
        for c in "hola que".chars() {
            e.insert(&c.to_string(), None);
        }
        assert_eq!(e.text(), "hola que");
        e.undo();
        assert_eq!(e.text(), "hola ");
        e.undo();
        assert_eq!(e.text(), "");
        assert!(!e.undo());
        e.redo();
        e.redo();
        assert_eq!(e.text(), "hola que");
    }

    #[test]
    fn graphemes_and_words() {
        let mut e = TextEdit::new("ae\u{301}\u{1F468}\u{200D}\u{1F469}".into());
        e.backspace(false);
        assert_eq!(e.text(), "ae\u{301}");
        e.backspace(false);
        assert_eq!(e.text(), "a");
        let mut e = TextEdit::new("uno dos  tres".into());
        e.backspace(true);
        assert_eq!(e.text(), "uno dos  ");
        e.left(false, true);
        assert_eq!(e.caret, 4);
        e.right(false, true);
        assert_eq!(e.caret, 9);
        e.move_to(0, false);
        e.right(false, true);
        assert_eq!(e.caret, 4);
        assert_eq!(e.word_at(5), 4..7);
        assert_eq!(word_range("", 0), 0..0);
    }

    #[test]
    fn length_limit_counts_utf16() {
        let mut e = TextEdit::new("ab".into());
        e.insert("cd\u{1F600}e", Some(5));
        assert_eq!(e.text(), "abcd");
        e.select_all();
        e.insert("12345678", Some(5));
        assert_eq!(e.text(), "12345");
    }

    #[test]
    fn composition() {
        let mut e = TextEdit::new("xy".into());
        e.move_to(1, false);
        e.set_preedit("k", None);
        e.set_preedit("か", Some(3));
        assert_eq!((e.text(), e.preedit()), ("xかy", Some(1..4)));
        e.set_preedit("", None);
        assert_eq!((e.text(), e.caret), ("xy", 1));
        assert!(!e.can_undo());
        e.set_preedit("ka", None);
        e.insert("か", None);
        assert_eq!((e.text(), e.preedit()), ("xかy", None));
        e.undo();
        assert_eq!(e.text(), "xy");
    }
}
