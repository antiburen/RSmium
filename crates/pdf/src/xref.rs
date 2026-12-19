//! Tablas de referencias cruzadas (ISO 32000-1, 7.5.4 a 7.5.8): tablas clasicas, streams de xref,
//! archivos hibridos (`/XRefStm`) y la cadena de actualizaciones (`/Prev`). Si la tabla falta o esta
//! rota, [`repair`] la reconstruye recorriendo el archivo como hacen los lectores reales.

use crate::filters;
use crate::lexer::{Token, is_regular, is_white};
use crate::object::{Dict, Object};
use crate::parser::{Parser, find};
use crate::{Budget, Error, Limits};
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    Free,
    /// Objeto en el archivo, a `offset` bytes de la cabecera `%PDF`.
    InFile {
        offset: usize,
        generation: u16,
    },
    /// Objeto comprimido: elemento `index` del object stream `stream`.
    InStream {
        stream: u32,
        index: u32,
    },
}

#[derive(Debug, Default)]
pub struct Table {
    pub entries: HashMap<u32, Entry>,
    pub trailer: Dict,
}

impl Table {
    /// Anade una entrada si el objeto aun no tiene una mas reciente.
    fn add(&mut self, num: u32, e: Entry, limits: &Limits) -> Result<(), Error> {
        if num == 0 {
            return Ok(());
        }
        if !self.entries.contains_key(&num) {
            if self.entries.len() >= limits.max_objects {
                return Err(Error::Limit("objetos del documento"));
            }
            self.entries.insert(num, e);
        }
        Ok(())
    }

    fn merge_trailer(&mut self, d: &Dict) {
        for (k, v) in &d.0 {
            self.trailer.insert(k, v.clone());
        }
    }
}

/// Posicion que da `startxref` al final del archivo (relativa a la cabecera).
pub fn startxref(data: &[u8]) -> Option<usize> {
    // Se busca hacia atras en el ultimo trozo: tras `%%EOF` puede haber basura.
    let from = data.len().saturating_sub(64 << 10);
    let tail = &data[from..];
    let at = tail.windows(9).rposition(|w| w == b"startxref")? + 9;
    let rest = &tail[at..];
    let digits: Vec<u8> = rest.iter().copied().skip_while(|&b| is_white(b)).take_while(u8::is_ascii_digit).take(20).collect();
    std::str::from_utf8(&digits).ok()?.parse().ok()
}

/// Lee la cadena de tablas desde `start`. `base` es donde empieza la cabecera `%PDF`.
pub fn read(data: &[u8], base: usize, start: usize, limits: &Limits, budget: &mut Budget) -> Result<Table, Error> {
    let mut t = Table::default();
    let mut queue = VecDeque::from([start]);
    let mut seen = HashSet::new();
    let mut p = Parser::new(data, limits);
    while let Some(off) = queue.pop_front() {
        if !seen.insert(off) {
            continue;
        }
        if seen.len() > limits.max_xref_sections {
            return Err(Error::Limit("secciones de xref"));
        }
        let abs = base.checked_add(off).filter(|&a| a < data.len()).ok_or(Error::Syntax("posicion de xref", off))?;
        p.seek(abs);
        let section = if p.eat_keyword(b"xref", budget)? { classic(&mut p, &mut t, limits, budget)? } else { stream(&mut p, &mut t, limits, budget)? };
        let pos = |o: Option<&Object>| o.and_then(Object::as_int).and_then(|v| usize::try_from(v).ok());
        // Hibridos: el stream de `/XRefStm` va antes que la seccion anterior (7.5.8.4).
        if let Some(x) = pos(section.get("XRefStm")) {
            queue.push_front(x);
        }
        if let Some(prev) = pos(section.get("Prev")) {
            queue.push_back(prev);
        }
        t.merge_trailer(&section);
    }
    Ok(t)
}

fn int(t: Option<(usize, Token<'_>)>) -> Option<i64> {
    match t {
        Some((_, Token::Int(v))) => Some(v),
        _ => None,
    }
}

/// Tabla clasica tras la palabra `xref`; devuelve su trailer.
fn classic(p: &mut Parser<'_>, t: &mut Table, limits: &Limits, budget: &mut Budget) -> Result<Dict, Error> {
    loop {
        if p.eat_keyword(b"trailer", budget)? {
            let d = p.object(budget)?;
            return d.as_dict().cloned().ok_or(Error::Syntax("trailer", p.pos()));
        }
        let at = p.pos();
        let (Some(first), Some(count)) = (int(p.next(budget)?), int(p.next(budget)?)) else { return Err(Error::Syntax("subseccion de xref", at)) };
        if first < 0 || count < 0 || count as usize > limits.max_objects || first.saturating_add(count) > u32::MAX as i64 {
            return Err(Error::Syntax("subseccion de xref", at));
        }
        for i in 0..count {
            let at = p.pos();
            let (off, generation) = (int(p.next(budget)?), int(p.next(budget)?));
            let kind = p.next(budget)?;
            let (Some(off), Some(generation), Some((_, Token::Keyword(k)))) = (off, generation, kind) else {
                return Err(Error::Syntax("entrada de xref", at));
            };
            let num = (first + i) as u32;
            let e = match k {
                b"n" if off > 0 => Entry::InFile { offset: off as usize, generation: generation.clamp(0, 65535) as u16 },
                b"n" | b"f" => Entry::Free,
                _ => return Err(Error::Syntax("entrada de xref", at)),
            };
            t.add(num, e, limits)?;
        }
    }
}

/// Stream de xref (7.5.8); su diccionario hace de trailer.
fn stream(p: &mut Parser<'_>, t: &mut Table, limits: &Limits, budget: &mut Budget) -> Result<Dict, Error> {
    let (_, obj) = p.indirect(budget, &mut |_, _| None)?;
    let Object::Stream(s) = obj else { return Err(Error::Syntax("stream de xref", p.pos())) };
    let d = &s.dict;
    let w: Vec<usize> = d
        .get("W")
        .and_then(Object::as_array)
        .map(|a| a.iter().map(|o| o.as_int().unwrap_or(-1)).collect::<Vec<_>>())
        .unwrap_or_default()
        .iter()
        .map(|&v| if (0..=8).contains(&v) { v as usize } else { usize::MAX })
        .collect();
    if w.len() != 3 || w.contains(&usize::MAX) {
        return Err(Error::Syntax("/W de xref", s.start));
    }
    let size = d.int("Size").unwrap_or(0).clamp(0, limits.max_objects as i64);
    let index: Vec<i64> = match d.get("Index").and_then(Object::as_array) {
        Some(a) => a.iter().filter_map(Object::as_int).collect(),
        None => vec![0, size],
    };
    let chain = filters::filter_chain(d, limits)?;
    let raw = p.data().get(s.start..s.start + s.len).unwrap_or(&[]);
    let data = filters::decode(raw, &chain, limits, budget)?.data;
    let esize = w[0] + w[1] + w[2];
    if esize == 0 {
        return Err(Error::Syntax("/W de xref", s.start));
    }
    let field = |b: &[u8]| b.iter().fold(0u64, |a, &x| (a << 8) | x as u64);
    let mut rows = data.chunks_exact(esize);
    for pair in index.chunks(2) {
        let [first, count] = *pair else { break };
        if first < 0 || count < 0 || first.saturating_add(count) > u32::MAX as i64 {
            return Err(Error::Syntax("/Index de xref", s.start));
        }
        for i in 0..count {
            let Some(row) = rows.next() else { return Ok(s.dict) };
            budget.steps(1)?;
            let kind = if w[0] == 0 { 1 } else { field(&row[..w[0]]) };
            let f2 = field(&row[w[0]..w[0] + w[1]]);
            let f3 = field(&row[w[0] + w[1]..]);
            let e = match kind {
                0 => Entry::Free,
                1 if f2 > 0 => Entry::InFile { offset: f2.min(usize::MAX as u64) as usize, generation: f3.min(65535) as u16 },
                2 if f2 <= u32::MAX as u64 && f3 <= u32::MAX as u64 => Entry::InStream { stream: f2 as u32, index: f3 as u32 },
                // Tipos desconocidos: el objeto vale null (7.5.8.3).
                _ => Entry::Free,
            };
            t.add((first + i) as u32, e, limits)?;
        }
    }
    Ok(s.dict)
}

/// Reconstruye la tabla recorriendo el archivo: cada `num gen obj` (el ultimo gana, como en una
/// actualizacion) y los trailers que se encuentren. Los object streams, el catalogo y los streams
/// de xref los completa quien llama, que sabe cargar objetos.
pub fn repair(data: &[u8], base: usize, limits: &Limits, budget: &mut Budget) -> Result<Table, Error> {
    let mut t = Table::default();
    let mut pos = base;
    while let Some(i) = find(data, pos, b"obj", budget)? {
        pos = i + 3;
        if data.get(i + 3).is_some_and(|&c| is_regular(c)) || (i >= 3 && &data[i - 3..i] == b"end") {
            continue;
        }
        // Hacia atras: blancos, generacion, blancos, numero.
        let mut j = i;
        let back = |j: &mut usize, digits: bool| -> usize {
            let start = *j;
            while *j > 0 && (if digits { data[*j - 1].is_ascii_digit() } else { is_white(data[*j - 1]) }) && start - *j < 12 {
                *j -= 1;
            }
            start - *j
        };
        if back(&mut j, false) == 0 {
            continue;
        }
        let g_end = j;
        if back(&mut j, true) == 0 {
            continue;
        }
        let g_start = j;
        if back(&mut j, false) == 0 {
            continue;
        }
        let n_end = j;
        if back(&mut j, true) == 0 || (j > 0 && is_regular(data[j - 1])) || j < base {
            continue;
        }
        let num = std::str::from_utf8(&data[j..n_end]).ok().and_then(|s| s.parse::<u32>().ok());
        let generation = std::str::from_utf8(&data[g_start..g_end]).ok().and_then(|s| s.parse::<u16>().ok());
        let (Some(num), Some(generation)) = (num, generation) else { continue };
        if num == 0 {
            continue;
        }
        if !t.entries.contains_key(&num) && t.entries.len() >= limits.max_objects {
            return Err(Error::Limit("objetos del documento"));
        }
        t.entries.insert(num, Entry::InFile { offset: j - base, generation });
    }
    // Trailers: el ultimo de cada clave gana.
    let mut p = Parser::new(data, limits);
    let mut pos = base;
    let mut trailers = Vec::new();
    while let Some(i) = find(data, pos, b"trailer", budget)? {
        p.seek(i + 7);
        if let Ok(Object::Dict(d)) = p.object(budget) {
            trailers.push(d);
        }
        // Se sigue tras lo analizado: un token largo o un comentario no se vuelve a leer.
        pos = p.pos().max(i + 7);
    }
    for d in trailers.iter().rev() {
        t.merge_trailer(d);
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startxref_is_found_even_with_trailing_garbage() {
        assert_eq!(startxref(b"%PDF-1.4\n...startxref\n 1234\n%%EOF\n\0\0basura"), Some(1234));
        assert_eq!(startxref(b"%PDF-1.4 sin nada"), None);
        assert_eq!(startxref(b"startxref\n99999999999999999999999999"), None);
    }

    #[test]
    fn classic_table_newest_section_wins() {
        let l = Limits::default();
        let mut b = Budget::for_document(&l);
        // Seccion nueva (en 0) con /Prev a la vieja (en 64).
        let new = "xref\n0 2\n0000000000 65535 f \n0000000100 00000 n \ntrailer << /Size 3 /Root 1 0 R /Prev 200 >>";
        let old = "xref\n1 2\n0000000050 00000 n \n0000000077 00001 n \ntrailer << /Size 3 /Info 9 0 R >>";
        let mut doc = new.as_bytes().to_vec();
        doc.resize(200, b' ');
        doc.extend_from_slice(old.as_bytes());
        let t = read(&doc, 0, 0, &l, &mut b).unwrap();
        assert_eq!(t.entries[&1], Entry::InFile { offset: 100, generation: 0 });
        assert_eq!(t.entries[&2], Entry::InFile { offset: 77, generation: 1 });
        assert!(t.trailer.contains("Root") && t.trailer.contains("Info"));
        // Bucle de /Prev: se detecta y no se repite.
        let looped = "xref\n0 1\n0000000000 65535 f \ntrailer << /Size 1 /Prev 0 >>";
        assert!(read(looped.as_bytes(), 0, 0, &l, &mut b).is_ok());
    }

    #[test]
    fn xref_stream_entries() {
        let l = Limits::default();
        let mut b = Budget::for_document(&l);
        // W [1 2 1]: libre, en archivo (offset 0x0105 gen 0) y comprimido (stream 7, indice 2).
        let rows = [0u8, 0, 0, 0, 1, 1, 5, 0, 2, 0, 7, 2];
        let mut doc = format!("5 0 obj << /Type /XRef /W [1 2 1] /Index [3 3] /Size 6 /Root 1 0 R /Length {} >> stream\n", rows.len()).into_bytes();
        doc.extend_from_slice(&rows);
        doc.extend_from_slice(b"\nendstream endobj");
        let t = read(&doc, 0, 0, &l, &mut b).unwrap();
        assert_eq!(t.entries[&3], Entry::Free);
        assert_eq!(t.entries[&4], Entry::InFile { offset: 0x105, generation: 0 });
        assert_eq!(t.entries[&5], Entry::InStream { stream: 7, index: 2 });
        assert!(t.trailer.contains("Root"));
        let bad = b"5 0 obj << /Type /XRef /W [1 9 1] /Length 0 >> stream\n\nendstream endobj";
        assert!(read(bad, 0, 0, &l, &mut b).is_err());
    }

    #[test]
    fn repair_finds_objects_and_trailers() {
        let l = Limits::default();
        let mut b = Budget::for_document(&l);
        let doc = b"junk%PDF-1.4\n1 0 obj << /Type /Catalog >> endobj\n 12 3 obj (x) endobj 7 0 objx 4 0 obj [] endobj trailer << /Root 1 0 R >> trailer << /Root 4 0 R >>";
        let t = repair(doc, 4, &l, &mut b).unwrap();
        assert_eq!(t.entries[&1], Entry::InFile { offset: 9, generation: 0 });
        let at12 = doc.windows(8).position(|w| w == b"12 3 obj").unwrap();
        assert_eq!(t.entries[&12], Entry::InFile { offset: at12 - 4, generation: 3 });
        assert!(!t.entries.contains_key(&7));
        assert!(t.entries.contains_key(&4));
        // El ultimo trailer gana.
        assert_eq!(t.trailer.get("Root"), Some(&Object::Ref(crate::object::Ref::new(4, 0))));
    }
}
