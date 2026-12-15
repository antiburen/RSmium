//! Algoritmo bidireccional Unicode (UAX 9): niveles explicitos, secuencias aisladas,
//! reglas W, N0 (corchetes), N1-N2, I1-I2, L1 y reordenacion L2.

use super::{bc, bidi_class, bracket};
use std::ops::Range;

/// Profundidad maxima de incrustacion (BD2).
pub const MAX_DEPTH: u8 = 125;
/// Pila de corchetes (BD16).
const MAX_BRACKETS: usize = 63;

/// Resultado del analisis de un texto.
#[derive(Debug, Clone, Default)]
pub struct BidiInfo {
    /// Nivel de cada byte del texto (todos los bytes de un caracter comparten nivel).
    pub levels: Vec<u8>,
    /// Parrafos (rango de bytes, nivel base).
    pub paragraphs: Vec<(Range<usize>, u8)>,
}

impl BidiInfo {
    /// Analiza `text`. `base` fija el nivel del parrafo (0 = LTR, 1 = RTL) o None para deducirlo.
    pub fn new(text: &str, base: Option<u8>) -> BidiInfo {
        let chars: Vec<(usize, u32)> = text.char_indices().map(|(i, c)| (i, c as u32)).collect();
        let classes: Vec<u8> = chars.iter().map(|&(_, c)| bidi_class(c)).collect();
        let cps: Vec<u32> = chars.iter().map(|c| c.1).collect();
        let mut char_levels = vec![0u8; chars.len()];
        let mut paragraphs = Vec::new();
        let mut start = 0;
        while start < chars.len() {
            let mut end = start;
            while end < chars.len() && classes[end] != bc::B {
                end += 1;
            }
            if end < chars.len() {
                end += 1; // el separador pertenece al parrafo
            }
            let lvl = resolve_paragraph(&cps[start..end], &classes[start..end], base, &mut char_levels[start..end]);
            let bstart = chars[start].0;
            let bend = if end < chars.len() { chars[end].0 } else { text.len() };
            paragraphs.push((bstart..bend, lvl));
            start = end;
        }
        let mut levels = vec![0u8; text.len()];
        for (k, &(i, c)) in chars.iter().enumerate() {
            let n = char::from_u32(c).map(|c| c.len_utf8()).unwrap_or(1);
            for l in &mut levels[i..i + n] {
                *l = char_levels[k];
            }
        }
        if paragraphs.is_empty() {
            paragraphs.push((0..0, base.unwrap_or(0)));
        }
        BidiInfo { levels, paragraphs }
    }

    /// True si todo el texto es LTR de nivel 0.
    pub fn is_pure_ltr(&self) -> bool {
        self.levels.iter().all(|&l| l == 0)
    }

    /// Tramos visuales de una linea (rango de bytes dentro de un parrafo), en orden visual.
    /// Aplica L1 a los espacios finales de la linea. Devuelve (rango, nivel).
    pub fn visual_runs(&self, text: &str, line: Range<usize>) -> Vec<(Range<usize>, u8)> {
        let para_level = self.paragraphs.iter().find(|p| p.0.start <= line.start && line.start < p.0.end.max(p.0.start + 1)).map(|p| p.1).unwrap_or(0);
        let Some(seg) = text.get(line.clone()) else { return Vec::new() };
        let mut lv: Vec<u8> = self.levels.get(line.clone()).map(|s| s.to_vec()).unwrap_or_default();
        // L1: espacios y aislantes al final de linea al nivel del parrafo.
        let mut trail = seg.len();
        for (i, c) in seg.char_indices().rev() {
            let cl = bidi_class(c as u32);
            if matches!(cl, bc::WS | bc::FSI | bc::LRI | bc::RLI | bc::PDI | bc::BN | bc::LRE | bc::RLE | bc::LRO | bc::RLO | bc::PDF) {
                trail = i;
            } else {
                break;
            }
        }
        for l in &mut lv[trail..] {
            *l = para_level;
        }
        // Tambien S y B con los espacios que los preceden.
        let cs: Vec<(usize, u32)> = seg.char_indices().map(|(i, c)| (i, c as u32)).collect();
        for k in 0..cs.len() {
            let cl = bidi_class(cs[k].1);
            if cl == bc::S || cl == bc::B {
                let end = if k + 1 < cs.len() { cs[k + 1].0 } else { seg.len() };
                for l in &mut lv[cs[k].0..end] {
                    *l = para_level;
                }
                let mut j = k;
                while j > 0 {
                    j -= 1;
                    let cj = bidi_class(cs[j].1);
                    if matches!(cj, bc::WS | bc::FSI | bc::LRI | bc::RLI | bc::PDI | bc::BN) {
                        for l in &mut lv[cs[j].0..cs[j + 1].0] {
                            *l = para_level;
                        }
                    } else {
                        break;
                    }
                }
            }
        }
        // Tramos de nivel constante.
        let mut runs: Vec<(Range<usize>, u8)> = Vec::new();
        let mut i = 0;
        while i < lv.len() {
            let l = lv[i];
            let mut j = i + 1;
            while j < lv.len() && lv[j] == l {
                j += 1;
            }
            runs.push((line.start + i..line.start + j, l));
            i = j;
        }
        reorder_runs(&mut runs);
        runs
    }
}

/// L2: invierte secuencias de tramos de nivel >= k, del nivel maximo al menor impar.
pub fn reorder_runs<T>(runs: &mut [(T, u8)]) {
    if runs.is_empty() {
        return;
    }
    let max = runs.iter().map(|r| r.1).max().unwrap_or(0);
    let min_odd = runs.iter().map(|r| r.1).filter(|l| l % 2 == 1).min().unwrap_or(max + 1);
    let mut lvl = max;
    while lvl >= min_odd && lvl > 0 {
        let mut i = 0;
        while i < runs.len() {
            if runs[i].1 >= lvl {
                let mut j = i;
                while j < runs.len() && runs[j].1 >= lvl {
                    j += 1;
                }
                runs[i..j].reverse();
                i = j;
            } else {
                i += 1;
            }
        }
        lvl -= 1;
    }
}

/// Orden visual de indices dados sus niveles (L2 por elemento).
pub fn visual_order(levels: &[u8]) -> Vec<usize> {
    let mut v: Vec<(usize, u8)> = levels.iter().enumerate().map(|(i, &l)| (i, l)).collect();
    reorder_runs(&mut v);
    v.into_iter().map(|x| x.0).collect()
}

fn is_isolate_init(c: u8) -> bool {
    matches!(c, bc::LRI | bc::RLI | bc::FSI)
}
fn is_removed(c: u8) -> bool {
    matches!(c, bc::RLE | bc::LRE | bc::RLO | bc::LRO | bc::PDF | bc::BN)
}

/// P2/P3 sobre un rango; se detiene en el PDI que cierra un aislante si `stop_at_pdi`.
fn first_strong(classes: &[u8], from: usize, stop_at_pdi: bool) -> Option<u8> {
    let mut depth = 0usize;
    for &c in &classes[from..] {
        match c {
            bc::L if depth == 0 => return Some(0),
            bc::R | bc::AL if depth == 0 => return Some(1),
            bc::LRI | bc::RLI | bc::FSI => depth += 1,
            bc::PDI => {
                if depth > 0 {
                    depth -= 1;
                } else if stop_at_pdi {
                    return None;
                }
            }
            bc::B => return None,
            _ => {}
        }
    }
    None
}

fn matching_pdis(classes: &[u8]) -> Vec<Option<usize>> {
    let mut m = vec![None; classes.len()];
    let mut stack: Vec<usize> = Vec::new();
    for (i, &c) in classes.iter().enumerate() {
        if is_isolate_init(c) {
            stack.push(i);
        } else if c == bc::PDI
            && let Some(o) = stack.pop()
        {
            m[o] = Some(i);
        } else if c == bc::B {
            stack.clear();
        }
    }
    m
}

#[derive(Clone, Copy)]
struct Entry {
    level: u8,
    ovr: Option<u8>,
    isolate: bool,
}

fn resolve_paragraph(cps: &[u32], orig: &[u8], base: Option<u8>, out: &mut [u8]) -> u8 {
    let n = orig.len();
    let para = base.map(|b| b & 1).unwrap_or_else(|| first_strong(orig, 0, false).unwrap_or(0));
    let pdi_of = matching_pdis(orig);
    let mut cls = orig.to_vec();
    let levels = out;
    // X1-X8.
    let mut stack: Vec<Entry> = Vec::with_capacity(MAX_DEPTH as usize + 2);
    stack.push(Entry { level: para, ovr: None, isolate: false });
    let (mut over_iso, mut over_emb, mut valid_iso) = (0usize, 0usize, 0usize);
    for i in 0..n {
        let top = *stack.last().unwrap_or(&Entry { level: para, ovr: None, isolate: false });
        let c = orig[i];
        match c {
            bc::RLE | bc::LRE | bc::RLO | bc::LRO => {
                let rtl = matches!(c, bc::RLE | bc::RLO);
                let nl = if rtl { (top.level + 1) | 1 } else { (top.level + 2) & !1 };
                levels[i] = top.level;
                if nl <= MAX_DEPTH && over_iso == 0 && over_emb == 0 {
                    let ovr = match c {
                        bc::RLO => Some(bc::R),
                        bc::LRO => Some(bc::L),
                        _ => None,
                    };
                    stack.push(Entry { level: nl, ovr, isolate: false });
                } else if over_iso == 0 {
                    over_emb += 1;
                }
            }
            bc::RLI | bc::LRI | bc::FSI => {
                levels[i] = top.level;
                if let Some(o) = top.ovr {
                    cls[i] = o;
                }
                let rtl = match c {
                    bc::RLI => true,
                    bc::LRI => false,
                    _ => first_strong(orig, i + 1, true) == Some(1),
                };
                let nl = if rtl { (top.level + 1) | 1 } else { (top.level + 2) & !1 };
                if nl <= MAX_DEPTH && over_iso == 0 && over_emb == 0 {
                    valid_iso += 1;
                    stack.push(Entry { level: nl, ovr: None, isolate: true });
                } else {
                    over_iso += 1;
                }
            }
            bc::PDI => {
                if over_iso > 0 {
                    over_iso -= 1;
                } else if valid_iso > 0 {
                    over_emb = 0;
                    while let Some(e) = stack.last() {
                        if e.isolate || stack.len() == 1 {
                            break;
                        }
                        stack.pop();
                    }
                    if stack.len() > 1 {
                        stack.pop();
                    }
                    valid_iso -= 1;
                }
                let t = *stack.last().unwrap_or(&top);
                levels[i] = t.level;
                if let Some(o) = t.ovr {
                    cls[i] = o;
                }
            }
            bc::PDF => {
                levels[i] = top.level;
                if over_iso > 0 {
                } else if over_emb > 0 {
                    over_emb -= 1;
                } else if !top.isolate && stack.len() >= 2 {
                    stack.pop();
                }
            }
            bc::B => levels[i] = para,
            bc::BN => levels[i] = top.level,
            _ => {
                levels[i] = top.level;
                if let Some(o) = top.ovr {
                    cls[i] = o;
                }
            }
        }
    }
    // X9: los eliminados se tratan aparte.
    let removed: Vec<bool> = orig.iter().map(|&c| is_removed(c)).collect();
    // X10: tramos de nivel (sin eliminados).
    let mut runs: Vec<Vec<usize>> = Vec::new();
    {
        let mut cur: Vec<usize> = Vec::new();
        let mut cur_level = None;
        for i in 0..n {
            if removed[i] {
                continue;
            }
            if Some(levels[i]) != cur_level && !cur.is_empty() {
                runs.push(std::mem::take(&mut cur));
            }
            cur_level = Some(levels[i]);
            cur.push(i);
        }
        if !cur.is_empty() {
            runs.push(cur);
        }
    }
    // Secuencias aisladas: enlaza tramos que acaban en aislante con el del PDI.
    let mut run_of = vec![usize::MAX; n];
    for (ri, r) in runs.iter().enumerate() {
        for &i in r {
            run_of[i] = ri;
        }
    }
    let mut used = vec![false; runs.len()];
    let mut seqs: Vec<Vec<usize>> = Vec::new();
    for ri in 0..runs.len() {
        if used[ri] {
            continue;
        }
        let mut seq = Vec::new();
        let mut cur = ri;
        loop {
            used[cur] = true;
            seq.extend_from_slice(&runs[cur]);
            let last = *runs[cur].last().unwrap_or(&0);
            if is_isolate_init(orig[last])
                && let Some(p) = pdi_of[last]
                && run_of[p] != usize::MAX
                && !used[run_of[p]]
            {
                cur = run_of[p];
                continue;
            }
            break;
        }
        seqs.push(seq);
    }
    for ri in 0..runs.len() {
        if !used[ri] {
            seqs.push(runs[ri].clone());
        }
    }
    let explicit = levels.to_vec();
    for seq in &seqs {
        resolve_sequence(cps, orig, &mut cls, levels, &explicit, &removed, seq, para);
    }
    // Eliminados: nivel del anterior (o del parrafo).
    let mut prev = para;
    for i in 0..n {
        if removed[i] {
            levels[i] = prev;
        } else {
            prev = levels[i];
        }
    }
    // L1 para S y B (y espacios previos); los espacios finales se tratan por linea.
    for i in 0..n {
        if orig[i] == bc::S || orig[i] == bc::B {
            levels[i] = para;
            let mut j = i;
            while j > 0 {
                j -= 1;
                if matches!(orig[j], bc::WS | bc::FSI | bc::LRI | bc::RLI | bc::PDI) || removed[j] {
                    levels[j] = para;
                } else {
                    break;
                }
            }
        }
    }
    let mut j = n;
    while j > 0 {
        j -= 1;
        if matches!(orig[j], bc::WS | bc::FSI | bc::LRI | bc::RLI | bc::PDI) || removed[j] {
            levels[j] = para;
        } else {
            break;
        }
    }
    para
}

#[allow(clippy::too_many_arguments)]
fn resolve_sequence(cps: &[u32], orig: &[u8], cls: &mut [u8], levels: &mut [u8], explicit: &[u8], removed: &[bool], seq: &[usize], para: u8) {
    if seq.is_empty() {
        return;
    }
    let level = levels[seq[0]];
    let first = seq[0];
    let last = *seq.last().unwrap_or(&first);
    // sos/eos.
    let prev_level = {
        let mut k = first;
        let mut l = para;
        while k > 0 {
            k -= 1;
            if !removed[k] {
                l = explicit[k];
                break;
            }
        }
        l
    };
    let next_level = if is_isolate_init(orig[last]) {
        para
    } else {
        let mut l = para;
        for k in last + 1..orig.len() {
            if !removed[k] {
                l = explicit[k];
                break;
            }
        }
        l
    };
    let sos = if level.max(prev_level) % 2 == 1 { bc::R } else { bc::L };
    let eos = if level.max(next_level) % 2 == 1 { bc::R } else { bc::L };
    let m = seq.len();
    let t = |k: usize, cls: &[u8]| cls[seq[k]];
    // W1.
    for k in 0..m {
        if t(k, cls) == bc::NSM {
            cls[seq[k]] = if k == 0 {
                sos
            } else {
                let p = t(k - 1, cls);
                if is_isolate_init(p) || p == bc::PDI { bc::ON } else { p }
            };
        }
    }
    // W2 y W3.
    let mut last_strong = sos;
    for k in 0..m {
        let c = t(k, cls);
        match c {
            bc::L | bc::R | bc::AL => last_strong = c,
            bc::EN if last_strong == bc::AL => cls[seq[k]] = bc::AN,
            _ => {}
        }
    }
    for k in 0..m {
        if t(k, cls) == bc::AL {
            cls[seq[k]] = bc::R;
        }
    }
    // W4.
    for k in 1..m.saturating_sub(1) {
        let (a, c, b) = (t(k - 1, cls), t(k, cls), t(k + 1, cls));
        if c == bc::ES && a == bc::EN && b == bc::EN {
            cls[seq[k]] = bc::EN;
        } else if c == bc::CS && a == b && (a == bc::EN || a == bc::AN) {
            cls[seq[k]] = a;
        }
    }
    // W5.
    let mut k = 0;
    while k < m {
        if t(k, cls) == bc::ET {
            let s = k;
            while k < m && t(k, cls) == bc::ET {
                k += 1;
            }
            let adj = (s > 0 && t(s - 1, cls) == bc::EN) || (k < m && t(k, cls) == bc::EN);
            if adj {
                for x in s..k {
                    cls[seq[x]] = bc::EN;
                }
            }
        } else {
            k += 1;
        }
    }
    // W6.
    for k in 0..m {
        if matches!(t(k, cls), bc::ES | bc::ET | bc::CS) {
            cls[seq[k]] = bc::ON;
        }
    }
    // W7.
    let mut last_strong = sos;
    for k in 0..m {
        let c = t(k, cls);
        match c {
            bc::L | bc::R => last_strong = c,
            bc::EN if last_strong == bc::L => cls[seq[k]] = bc::L,
            _ => {}
        }
    }
    // N0: parejas de corchetes.
    let e = if level % 2 == 1 { bc::R } else { bc::L };
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let mut stack: Vec<(u32, usize)> = Vec::new();
    for (k, &i) in seq.iter().enumerate() {
        if t(k, cls) != bc::ON {
            continue;
        }
        let Some((pair, open)) = bracket(cps[i]) else { continue };
        if open {
            if stack.len() >= MAX_BRACKETS {
                pairs.clear();
                stack.clear();
                break;
            }
            stack.push((canon(pair), k));
        } else {
            let me = canon(cps[i]);
            if let Some(pos) = stack.iter().rposition(|s| s.0 == me) {
                pairs.push((stack[pos].1, k));
                stack.truncate(pos);
            }
        }
    }
    pairs.sort();
    let strong = |c: u8| -> Option<u8> {
        match c {
            bc::L => Some(bc::L),
            bc::R | bc::AL | bc::EN | bc::AN => Some(bc::R),
            _ => None,
        }
    };
    for &(o, c) in &pairs {
        let mut found_e = false;
        let mut found_opp = false;
        for k in o + 1..c {
            if let Some(s) = strong(t(k, cls)) {
                if s == e {
                    found_e = true;
                    break;
                }
                found_opp = true;
            }
        }
        let newt = if found_e {
            Some(e)
        } else if found_opp {
            let mut ctx = sos;
            let mut k = o;
            while k > 0 {
                k -= 1;
                if let Some(s) = strong(t(k, cls)) {
                    ctx = s;
                    break;
                }
            }
            Some(if ctx != e { ctx } else { e })
        } else {
            None
        };
        if let Some(nt) = newt {
            for &b in &[o, c] {
                cls[seq[b]] = nt;
                // NSM originales que siguen al corchete toman su tipo.
                let mut k = b + 1;
                while k < m && orig[seq[k]] == bc::NSM {
                    cls[seq[k]] = nt;
                    k += 1;
                }
            }
        }
    }
    // N1 y N2.
    let is_ni = |c: u8| matches!(c, bc::B | bc::S | bc::WS | bc::ON | bc::LRI | bc::RLI | bc::FSI | bc::PDI);
    let mut k = 0;
    while k < m {
        if is_ni(t(k, cls)) {
            let s = k;
            while k < m && is_ni(t(k, cls)) {
                k += 1;
            }
            let before = if s == 0 { sos } else { strong(t(s - 1, cls)).unwrap_or(e) };
            let after = if k >= m { eos } else { strong(t(k, cls)).unwrap_or(e) };
            let nt = if before == after { before } else { e };
            for x in s..k {
                cls[seq[x]] = nt;
            }
        } else {
            k += 1;
        }
    }
    // I1 e I2.
    for &i in seq {
        let c = cls[i];
        let l = levels[i];
        levels[i] = if l.is_multiple_of(2) {
            match c {
                bc::R => l + 1,
                bc::AN | bc::EN => l + 2,
                _ => l,
            }
        } else {
            match c {
                bc::L | bc::EN | bc::AN => l + 1,
                _ => l,
            }
        };
    }
}

/// Equivalencia canonica de corchetes angulares (BD16).
fn canon(c: u32) -> u32 {
    match c {
        0x2329 => 0x3008,
        0x232A => 0x3009,
        _ => c,
    }
}
