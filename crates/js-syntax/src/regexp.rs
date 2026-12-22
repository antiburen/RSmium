//! Motor de expresiones regulares propio: compila a un programa y lo ejecuta
//! por backtracking con pila explicita y presupuesto de pasos.

use crate::strings::View;
use std::collections::{HashMap, HashSet};

/// Pasos maximos por busqueda: corta los patrones catastroficos.
#[doc(hidden)] // interno de rsm-js
pub const STEP_LIMIT: u64 = 12_000_000;
/// Entradas maximas en la pila de retroceso.
const STACK_LIMIT: usize = 2_000_000;
/// Anidamiento maximo de grupos y clases.
const MAX_DEPTH: u32 = 256;
/// Tamano maximo del patron en unidades.
const MAX_PATTERN: usize = 1 << 20;
const INF: u32 = u32::MAX;

type Set = Vec<(u32, u32)>;

#[derive(Debug)]
enum Node {
    Empty,
    Char(u32),
    Any,
    Class(u32, bool),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Group(Box<Node>, Option<u32>),
    /// `(?ims-ims:...)`: banderas que se ponen y que se quitan dentro.
    Modify(u8, u8, Box<Node>),
    BackRef(u32),
    NamedRef(Vec<u16>),
    Start,
    End,
    WordB(bool),
    Look(bool, bool, Box<Node>),
    /// cuerpo, min, max, voraz, primer grupo, ultimo grupo (exclusivo)
    Repeat(Box<Node>, u32, u32, bool, u32, u32),
}

#[derive(Clone, Copy, Debug)]
enum I {
    Char(u32, bool),
    CharFold(u32, bool),
    /// (hacia atras, `s`)
    Any(bool, bool),
    Class(u32, bool, bool),
    /// `^` y `$`, con `m`.
    Start(bool),
    End(bool),
    /// (negada, `i`)
    WordB(bool, bool),
    Save(u32),
    /// Prueba primero el primer destino.
    Split(u32, u32),
    Jmp(u32),
    /// (grupo, hacia atras, `i`)
    BackRef(u32, bool, bool),
    /// negado, fin
    Look(bool, u32),
    LookEnd,
    SetReg(u32, u32),
    Mark(u32),
    /// contador, min, max; seguido de Split(cuerpo, salida) o Split(salida, cuerpo)
    RepCheck(u32, u32, u32),
    /// contador, marca, min
    RepInc(u32, u32, u32),
    /// Falla si la iteracion no consumio nada.
    EmptyCheck(u32),
    ClearCaps(u32, u32),
    /// Repeticion voraz del caracter de la instruccion siguiente: (min, max).
    Run(u32, u32),
    Match,
}

#[derive(Clone, Copy, Default, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct Flags {
    pub indices: bool,
    pub global: bool,
    pub icase: bool,
    pub multiline: bool,
    pub dot_all: bool,
    pub unicode: bool,
    pub sets: bool,
    pub sticky: bool,
}

#[derive(Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct Regex {
    prog: Vec<I>,
    sets: Vec<Set>,
    pub ncaps: u32,
    pub names: Vec<(Vec<u16>, u32)>,
    pub flags: Flags,
    nregs: u32,
    /// Unidades Latin1 por las que puede empezar una coincidencia; las demas se prueban siempre.
    first: Option<Bits>,
    /// Solo puede coincidir al principio de la cadena.
    anchored: bool,
    /// Caracteres Latin1 de cada conjunto, ya con la equivalencia de mayusculas.
    bits: Vec<Bits>,
    /// Los conjuntos que se comparan sin distinguir mayusculas.
    folds: Vec<bool>,
}

/// Conjunto de unidades Latin1.
#[derive(Clone, Copy, Debug, Default)]
struct Bits([u64; 4]);
impl Bits {
    const ALL: Bits = Bits([u64::MAX; 4]);
    #[inline(always)]
    fn has(&self, c: u8) -> bool {
        self.0[c as usize / 64] >> (c % 64) & 1 != 0
    }
    fn of(f: impl Fn(u32) -> bool) -> Bits {
        let mut b = Bits::default();
        for c in (0..256u32).filter(|&c| f(c)) {
            b.0[c as usize / 64] |= 1 << (c % 64);
        }
        b
    }
    fn join(&mut self, o: Bits) {
        for (a, b) in self.0.iter_mut().zip(o.0) {
            *a |= b;
        }
    }
}

const MOD_I: u8 = 1;
const MOD_M: u8 = 2;
const MOD_S: u8 = 4;

/// Las banderas dentro de `(?add-remove:...)`.
fn modified(mut fl: Flags, add: u8, remove: u8) -> Flags {
    for (bit, flag) in [(MOD_I, &mut fl.icase), (MOD_M, &mut fl.multiline), (MOD_S, &mut fl.dot_all)] {
        *flag = (*flag || add & bit != 0) && remove & bit == 0;
    }
    fl
}

/// Anade a `out` los comienzos posibles de `n`; true si puede no consumir nada.
fn starts(n: &Node, fl: Flags, sets: &[Bits], out: &mut Bits) -> bool {
    match n {
        Node::Empty | Node::Start | Node::End | Node::WordB(_) | Node::Look(..) => true,
        &Node::Char(c) => {
            out.join(Bits::of(|x| x == c || fl.icase && canon(x, fl.unicode) == canon(c, fl.unicode)));
            false
        }
        Node::Any => {
            out.join(Bits::ALL);
            false
        }
        &Node::Modify(add, remove, ref b) => starts(b, modified(fl, add, remove), sets, out),
        &Node::Class(i, neg) => {
            let b = sets[i as usize];
            out.join(Bits(b.0.map(|w| if neg { !w } else { w })));
            false
        }
        Node::Seq(v) => v.iter().all(|x| starts(x, fl, sets, out)),
        Node::Alt(v) => v.iter().fold(false, |e, x| starts(x, fl, sets, out) | e),
        Node::Group(b, _) => starts(b, fl, sets, out),
        Node::Repeat(b, min, ..) => starts(b, fl, sets, out) | (*min == 0),
        Node::BackRef(_) | Node::NamedRef(_) => {
            out.join(Bits::ALL);
            true
        }
    }
}

/// `c` pertenece al conjunto `s`, con equivalencia de mayusculas si procede.
fn in_set(s: &Set, c: u32, fl: Flags) -> bool {
    if contains(s, c) {
        return true;
    }
    if !fl.icase {
        return false;
    }
    let u = fl.unicode;
    let k = canon(c, u);
    [k, lower(c), upper(c), lower(k), upper(k)].into_iter().any(|x| canon(x, u) == k && contains(s, x))
}

/// Memoria de trabajo que se conserva entre busquedas.
#[derive(Default)]
#[doc(hidden)] // interno de rsm-js
pub struct Scratch {
    /// Capturas de la ultima coincidencia: pares inicio/fin (`NONE` si no participan).
    pub caps: Vec<usize>,
    regs: Vec<usize>,
    stack: Vec<Bt>,
}

#[doc(hidden)] // interno de rsm-js
pub struct Limit;

struct P<'a> {
    s: &'a [u16],
    i: usize,
    u: bool,
    v: bool,
    /// Sin distinguir mayusculas en el punto que se lee.
    icase: bool,
    named: bool,
    ngroups: u32,
    caps: u32,
    names: Vec<(Vec<u16>, u32)>,
    /// Nombres de grupo que ya pueden participar junto a lo que se lee.
    seen: HashSet<Vec<u16>>,
    sets: Vec<Set>,
    depth: u32,
}

/// Une dos conjuntos de nombres; false si alguno se repite.
fn merge(into: &mut HashSet<Vec<u16>>, mut from: HashSet<Vec<u16>>) -> bool {
    if from.len() > into.len() {
        std::mem::swap(into, &mut from);
    }
    from.into_iter().all(|n| into.insert(n))
}

type R<T> = Result<T, String>;

fn e<T>(m: &str) -> R<T> {
    Err(m.into())
}

fn norm(mut s: Set) -> Set {
    s.sort_unstable();
    let mut out: Set = Vec::with_capacity(s.len());
    for (a, b) in s {
        match out.last_mut() {
            Some(l) if a <= l.1.saturating_add(1) => l.1 = l.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}
fn complement(s: &Set) -> Set {
    let mut out = Vec::new();
    let mut next = 0u32;
    for &(a, b) in s {
        if a > next {
            out.push((next, a - 1));
        }
        next = b + 1;
    }
    if next <= 0x10FFFF {
        out.push((next, 0x10FFFF));
    }
    out
}
fn intersect(a: &Set, b: &Set) -> Set {
    let mut u = complement(a);
    u.extend(complement(b));
    complement(&norm(u))
}
fn contains(s: &Set, c: u32) -> bool {
    let i = s.partition_point(|r| r.1 < c);
    i < s.len() && s[i].0 <= c
}
fn digits() -> Set {
    vec![(48, 57)]
}
fn word() -> Set {
    vec![(48, 57), (65, 90), (95, 95), (97, 122)]
}
fn space() -> Set {
    vec![
        (9, 13),
        (32, 32),
        (0xA0, 0xA0),
        (0x1680, 0x1680),
        (0x2000, 0x200A),
        (0x2028, 0x2029),
        (0x202F, 0x202F),
        (0x205F, 0x205F),
        (0x3000, 0x3000),
        (0xFEFF, 0xFEFF),
    ]
}
fn is_word(c: u32) -> bool {
    c < 128 && ((c as u8).is_ascii_alphanumeric() || c == 95)
}
fn is_nl(c: u32) -> bool {
    matches!(c, 10 | 13 | 0x2028 | 0x2029)
}
fn single(mut it: impl Iterator<Item = char>, c: u32) -> u32 {
    match (it.next(), it.next()) {
        (Some(x), None) => x as u32,
        _ => c,
    }
}
fn upper(c: u32) -> u32 {
    char::from_u32(c).map_or(c, |ch| single(ch.to_uppercase(), c))
}
fn lower(c: u32) -> u32 {
    char::from_u32(c).map_or(c, |ch| single(ch.to_lowercase(), c))
}
fn canon(c: u32, unicode: bool) -> u32 {
    if c < 128 {
        return if unicode { (c as u8).to_ascii_lowercase() as u32 } else { (c as u8).to_ascii_uppercase() as u32 };
    }
    let u = upper(c);
    if unicode {
        // Equivalencias simples que no salen de las conversiones de mayusculas.
        match c {
            0x1FD3 => 0x390,
            0x1FE3 => 0x3B0,
            0xFB05 => 0xFB06,
            0x1E9E => 0xDF,
            _ => lower(u),
        }
    } else if u < 128 {
        c
    } else {
        u
    }
}

enum ClassAtom {
    Char(u32),
    Set(Set),
}

impl P<'_> {
    fn peek(&self) -> Option<u32> {
        if self.u {
            return View::U16(self.s).code_point(self.i).map(|x| x.0);
        }
        self.s.get(self.i).map(|&c| c as u32)
    }
    fn unit(&self, k: usize) -> u32 {
        self.s.get(self.i + k).map_or(u32::MAX, |&c| c as u32)
    }
    fn bump(&mut self) -> Option<u32> {
        if self.u {
            let (c, n) = View::U16(self.s).code_point(self.i)?;
            self.i += n;
            return Some(c);
        }
        let c = *self.s.get(self.i)?;
        self.i += 1;
        Some(c as u32)
    }
    fn eat(&mut self, c: u8) -> bool {
        let r = self.unit(0) == c as u32;
        if r {
            self.i += 1;
        }
        r
    }
    fn enter(&mut self) -> R<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH { e("Regular expression too deeply nested") } else { Ok(()) }
    }
    fn add_set(&mut self, s: Set) -> u32 {
        self.sets.push(norm(s));
        self.sets.len() as u32 - 1
    }

    fn disjunction(&mut self) -> R<Node> {
        self.enter()?;
        // Un nombre puede repetirse en alternativas distintas, pero no en la misma.
        let outer = std::mem::take(&mut self.seen);
        let mut all = HashSet::new();
        let mut alts = Vec::new();
        loop {
            alts.push(self.alternative()?);
            let mine = std::mem::take(&mut self.seen);
            if all.is_empty() {
                all = mine;
            } else {
                // Repetirse entre alternativas vale.
                let (small, mut big) = if mine.len() > all.len() { (all, mine) } else { (mine, all) };
                big.extend(small);
                all = big;
            }
            if !self.eat(b'|') {
                break;
            }
        }
        self.seen = outer;
        if !merge(&mut self.seen, all) {
            return e("Duplicate capture group name");
        }
        self.depth -= 1;
        Ok(if alts.len() == 1 { alts.pop().unwrap_or(Node::Empty) } else { Node::Alt(alts) })
    }
    fn alternative(&mut self) -> R<Node> {
        let mut seq = Vec::new();
        while let Some(c) = self.peek() {
            if c == 124 || c == 41 {
                break;
            }
            seq.push(self.term()?);
        }
        Ok(match seq.len() {
            0 => Node::Empty,
            1 => seq.pop().unwrap_or(Node::Empty),
            _ => Node::Seq(seq),
        })
    }

    fn term(&mut self) -> R<Node> {
        let caps0 = self.caps;
        let c = self.peek().unwrap_or(0);
        let mut quantifiable = true;
        let atom = match c {
            94 => {
                self.i += 1;
                quantifiable = false;
                Node::Start
            }
            36 => {
                self.i += 1;
                quantifiable = false;
                Node::End
            }
            40 => {
                self.i += 1;
                if self.eat(b'?') {
                    let k = self.unit(0);
                    let k2 = self.unit(1);
                    if k == 58 {
                        self.i += 1;
                        let d = self.disjunction()?;
                        self.close()?;
                        Node::Group(Box::new(d), None)
                    } else if k == 61 || k == 33 {
                        self.i += 1;
                        let d = self.disjunction()?;
                        self.close()?;
                        quantifiable = !self.u;
                        Node::Look(true, k == 33, Box::new(d))
                    } else if k == 60 && (k2 == 61 || k2 == 33) {
                        self.i += 2;
                        let d = self.disjunction()?;
                        self.close()?;
                        quantifiable = false;
                        Node::Look(false, k2 == 33, Box::new(d))
                    } else if k == 60 {
                        self.i += 1;
                        let name = self.group_name()?;
                        if !self.seen.insert(name.clone()) {
                            return e("Duplicate capture group name");
                        }
                        self.caps += 1;
                        let idx = self.caps;
                        self.names.push((name, idx));
                        let d = self.disjunction()?;
                        self.close()?;
                        Node::Group(Box::new(d), Some(idx))
                    } else {
                        let add = self.modifiers()?;
                        let remove = if self.eat(b'-') { self.modifiers()? } else { 0 };
                        if !self.eat(b':') || add & remove != 0 || add | remove == 0 {
                            return e("Invalid group");
                        }
                        let outer = self.icase;
                        self.icase = (outer || add & MOD_I != 0) && remove & MOD_I == 0;
                        let d = self.disjunction()?;
                        self.icase = outer;
                        self.close()?;
                        Node::Modify(add, remove, Box::new(d))
                    }
                } else {
                    self.caps += 1;
                    let idx = self.caps;
                    let d = self.disjunction()?;
                    self.close()?;
                    Node::Group(Box::new(d), Some(idx))
                }
            }
            41 => return e("Unmatched ')'"),
            46 => {
                self.i += 1;
                Node::Any
            }
            91 => {
                self.i += 1;
                let (set, neg) = if self.v { self.class_v()? } else { self.class()? };
                Node::Class(self.add_set(set), neg)
            }
            42 | 43 | 63 => return e("Nothing to repeat"),
            123 => {
                if self.u {
                    return e("Nothing to repeat");
                }
                let save = self.i;
                if self.braces()?.is_some() {
                    return e("Nothing to repeat");
                }
                self.i = save + 1;
                Node::Char(c)
            }
            125 | 93 if self.u => return e("Lone quantifier brackets"),
            92 => {
                self.i += 1;
                match self.unit(0) {
                    98 => {
                        self.i += 1;
                        quantifiable = false;
                        Node::WordB(false)
                    }
                    66 => {
                        self.i += 1;
                        quantifiable = false;
                        Node::WordB(true)
                    }
                    u32::MAX => return e("\\ at end of pattern"),
                    _ => self.atom_escape()?,
                }
            }
            _ => {
                self.bump();
                Node::Char(c)
            }
        };
        let Some((min, max)) = self.quantifier()? else { return Ok(atom) };
        if !quantifiable {
            return e("Nothing to repeat");
        }
        let greedy = !self.eat(b'?');
        Ok(Node::Repeat(Box::new(atom), min, max, greedy, caps0 + 1, self.caps + 1))
    }
    /// Las letras `i`, `m` y `s` de un modificador, sin repetir.
    fn modifiers(&mut self) -> R<u8> {
        let mut set = 0;
        loop {
            let bit = match char::from_u32(self.unit(0)) {
                Some('i') => MOD_I,
                Some('m') => MOD_M,
                Some('s') => MOD_S,
                _ => return Ok(set),
            };
            if set & bit != 0 {
                return e("Repeated flag in modifiers");
            }
            set |= bit;
            self.i += 1;
        }
    }
    fn close(&mut self) -> R<()> {
        if self.eat(b')') { Ok(()) } else { e("Unterminated group") }
    }

    fn quantifier(&mut self) -> R<Option<(u32, u32)>> {
        Ok(match self.unit(0) {
            42 => {
                self.i += 1;
                Some((0, INF))
            }
            43 => {
                self.i += 1;
                Some((1, INF))
            }
            63 => {
                self.i += 1;
                Some((0, 1))
            }
            123 => {
                let save = self.i;
                let r = self.braces()?;
                if r.is_none() {
                    if self.u {
                        return e("Incomplete quantifier");
                    }
                    self.i = save;
                }
                r
            }
            _ => None,
        })
    }
    /// `{n}`, `{n,}` o `{n,m}`; None si no tiene esa forma.
    fn braces(&mut self) -> R<Option<(u32, u32)>> {
        self.i += 1;
        let Some(min) = self.decimal() else { return Ok(None) };
        let mut max = min;
        if self.eat(b',') {
            max = if self.unit(0) == 125 {
                INF
            } else {
                match self.decimal() {
                    Some(m) => m,
                    None => return Ok(None),
                }
            };
        }
        if !self.eat(b'}') {
            return Ok(None);
        }
        if min > max {
            return e("numbers out of order in {} quantifier");
        }
        Ok(Some((min, max)))
    }
    fn decimal(&mut self) -> Option<u32> {
        let st = self.i;
        let mut v = 0u32;
        while let Some(d) = char::from_u32(self.unit(0)).and_then(|c| c.to_digit(10)) {
            v = v.saturating_mul(10).saturating_add(d).min(INF - 1);
            self.i += 1;
        }
        (self.i > st).then_some(v)
    }
    fn hex(&mut self, n: usize) -> Option<u32> {
        let mut v = 0;
        for k in 0..n {
            v = v * 16 + char::from_u32(self.unit(k)).and_then(|c| c.to_digit(16))?;
        }
        self.i += n;
        Some(v)
    }

    fn group_name(&mut self) -> R<Vec<u16>> {
        let mut name: Vec<u16> = Vec::new();
        loop {
            let Some((mut c, mut n)) = View::U16(self.s).code_point(self.i) else {
                return e("Invalid capture group name");
            };
            if c == 62 {
                self.i += 1;
                break;
            }
            if c == 92 && self.unit(1) == 117 {
                self.i += 2;
                c = self.unicode_escape(true).ok_or("Invalid Unicode escape")?;
                n = 0;
            }
            let ok = if name.is_empty() { crate::lexer::is_id_start(c) } else { crate::lexer::is_id_continue(c) };
            if !ok {
                return e("Invalid capture group name");
            }
            self.i += n;
            if c >= 0x10000 {
                name.push((0xD800 + ((c - 0x10000) >> 10)) as u16);
                name.push((0xDC00 + ((c - 0x10000) & 0x3FF)) as u16);
            } else {
                name.push(c as u16);
            }
        }
        if name.is_empty() {
            return e("Invalid capture group name");
        }
        Ok(name)
    }

    /// Tras `\u`. Con `braces` admite `{...}` y pares de surrogates.
    fn unicode_escape(&mut self, braces: bool) -> Option<u32> {
        if braces && self.unit(0) == 123 {
            let save = self.i;
            self.i += 1;
            let mut v = 0u32;
            let mut n = 0;
            while let Some(d) = char::from_u32(self.unit(0)).and_then(|c| c.to_digit(16)) {
                v = (v * 16 + d).min(0x110000);
                n += 1;
                self.i += 1;
            }
            if n == 0 || v > 0x10FFFF || !self.eat(b'}') {
                self.i = save;
                return None;
            }
            return Some(v);
        }
        let a = self.hex(4)?;
        if braces && (0xD800..0xDC00).contains(&a) && self.unit(0) == 92 && self.unit(1) == 117 {
            let save = self.i;
            self.i += 2;
            match self.hex(4) {
                Some(b) if (0xDC00..0xE000).contains(&b) => {
                    return Some(0x10000 + ((a - 0xD800) << 10) + (b - 0xDC00));
                }
                _ => self.i = save,
            }
        }
        Some(a)
    }

    /// Escape de caracter comun a atomos y clases; el `\` ya se consumio.
    fn char_escape(&mut self, in_class: bool) -> R<u32> {
        let c = self.unit(0);
        let simple = match c {
            102 => 12,
            110 => 10,
            114 => 13,
            116 => 9,
            118 => 11,
            _ => 0,
        };
        if simple != 0 {
            self.i += 1;
            return Ok(simple);
        }
        match c {
            99 => {
                let l = self.unit(1);
                let letter = l < 128 && (l as u8).is_ascii_alphabetic();
                if letter || (in_class && !self.u && l < 128 && ((l as u8).is_ascii_digit() || l == 95)) {
                    self.i += 2;
                    return Ok(l & 31);
                }
                if self.u {
                    return e("Invalid unicode escape");
                }
                // Se deja la barra como literal.
                Ok(92)
            }
            48 if !(48..58).contains(&self.unit(1)) => {
                self.i += 1;
                Ok(0)
            }
            48..=55 if !self.u => {
                let mut v = 0;
                let mut n = 0;
                while n < 3 && (48..56).contains(&self.unit(0)) && v * 8 + self.unit(0) - 48 <= 255 {
                    v = v * 8 + self.unit(0) - 48;
                    self.i += 1;
                    n += 1;
                }
                Ok(v)
            }
            48..=57 if self.u => e("Invalid class escape"),
            120 => {
                self.i += 1;
                match self.hex(2) {
                    Some(v) => Ok(v),
                    None if self.u => e("Invalid escape"),
                    None => Ok(120),
                }
            }
            117 => {
                self.i += 1;
                match self.unicode_escape(self.u) {
                    Some(v) => Ok(v),
                    None if self.u => e("Invalid Unicode escape"),
                    None => Ok(117),
                }
            }
            u32::MAX => e("\\ at end of pattern"),
            _ => {
                if self.u {
                    let syntax = c < 128 && b"^$\\.*+?()[]{}|/".contains(&(c as u8));
                    // Con `v`, dentro de una clase se admiten ademas los signos de puntuacion dobles.
                    let punct = self.v && in_class && c < 128 && b"&-!#%,:;<=>@`~".contains(&(c as u8));
                    if !(syntax || punct || (c == 45 && in_class)) {
                        return e("Invalid escape");
                    }
                } else if c == 107 && self.named {
                    return e("Invalid named reference");
                }
                Ok(self.bump().unwrap_or(0))
            }
        }
    }

    /// `\d`, `\w`, `\s`, `\p{..}` y sus negados; None si no es un escape de clase.
    fn class_escape(&mut self) -> R<Option<Set>> {
        let c = self.unit(0);
        let set = match c | 32 {
            100 => digits(),
            119 => {
                let mut w = word();
                // Con `iu`, la `s` larga y el signo kelvin son letras (y `\W` no las incluye).
                if self.icase && self.u {
                    w.extend_from_slice(&[(0x17F, 0x17F), (0x212A, 0x212A)]);
                    w = norm(w);
                }
                w
            }
            115 => space(),
            112 if self.u => {
                self.i += 1;
                if !self.eat(b'{') {
                    return e("Invalid property name");
                }
                let st = self.i;
                while self.unit(0) != 125 {
                    if self.unit(0) == u32::MAX {
                        return e("Invalid property name");
                    }
                    self.i += 1;
                }
                let text = String::from_utf16_lossy(&self.s[st..self.i]);
                self.i += 1;
                let (name, value) = match text.split_once('=') {
                    Some((n, v)) => (n, Some(v)),
                    None => (text.as_str(), None),
                };
                let Some(s) = crate::unicode::property(name, value) else {
                    return e("Invalid property name");
                };
                return Ok(Some(if c == 80 { complement(&norm(s)) } else { s }));
            }
            _ => return Ok(None),
        };
        self.i += 1;
        Ok(Some(if c < 97 { complement(&set) } else { set }))
    }

    fn atom_escape(&mut self) -> R<Node> {
        let c = self.unit(0);
        if (49..58).contains(&c) {
            let save = self.i;
            let n = self.decimal().unwrap_or(0);
            if n <= self.ngroups {
                return Ok(Node::BackRef(n));
            }
            if self.u {
                return e("Invalid escape");
            }
            self.i = save;
            if c >= 56 {
                self.i += 1;
                return Ok(Node::Char(c));
            }
        }
        if c == 107 && (self.named || self.u) {
            self.i += 1;
            if !self.eat(b'<') {
                return e("Invalid named reference");
            }
            return Ok(Node::NamedRef(self.group_name()?));
        }
        if let Some(s) = self.class_escape()? {
            return Ok(Node::Class(self.add_set(s), false));
        }
        Ok(Node::Char(self.char_escape(false)?))
    }

    fn class_atom(&mut self) -> R<ClassAtom> {
        if self.eat(b'\\') {
            if let Some(s) = self.class_escape()? {
                return Ok(ClassAtom::Set(s));
            }
            if self.unit(0) == 98 {
                self.i += 1;
                return Ok(ClassAtom::Char(8));
            }
            return Ok(ClassAtom::Char(self.char_escape(true)?));
        }
        match self.bump() {
            Some(c) => Ok(ClassAtom::Char(c)),
            None => e("Unterminated character class"),
        }
    }

    fn class(&mut self) -> R<(Set, bool)> {
        let neg = self.eat(b'^');
        let mut set = Set::new();
        loop {
            if self.unit(0) == u32::MAX {
                return e("Unterminated character class");
            }
            if self.eat(b']') {
                break;
            }
            let a = self.class_atom()?;
            if self.unit(0) == 45 && self.unit(1) != 93 && self.unit(1) != u32::MAX {
                self.i += 1;
                let b = self.class_atom()?;
                match (a, b) {
                    (ClassAtom::Char(x), ClassAtom::Char(y)) => {
                        if x > y {
                            return e("Range out of order in character class");
                        }
                        set.push((x, y));
                    }
                    (a, b) => {
                        if self.u {
                            return e("Invalid character class");
                        }
                        set.push((45, 45));
                        for x in [a, b] {
                            match x {
                                ClassAtom::Char(c) => set.push((c, c)),
                                ClassAtom::Set(s) => set.extend(s),
                            }
                        }
                    }
                }
                continue;
            }
            match a {
                ClassAtom::Char(c) => set.push((c, c)),
                ClassAtom::Set(s) => set.extend(s),
            }
        }
        Ok((norm(set), neg))
    }

    fn operand_v(&mut self) -> R<Set> {
        if self.eat(b'[') {
            self.enter()?;
            let (s, neg) = self.class_v()?;
            self.depth -= 1;
            return Ok(if neg { complement(&s) } else { s });
        }
        if self.unit(0) == 92 && self.unit(1) == 113 {
            self.i += 2;
            if !self.eat(b'{') {
                return e("Invalid escape");
            }
            let mut set = Set::new();
            loop {
                let mut n = 0;
                let mut last = 0;
                while !matches!(self.unit(0), 124 | 125) {
                    last = match self.class_atom()? {
                        ClassAtom::Char(c) => c,
                        ClassAtom::Set(_) => return e("Invalid escape"),
                    };
                    n += 1;
                }
                if n > 1 {
                    return e("Multi-character class strings are not supported");
                }
                if n == 1 {
                    set.push((last, last));
                }
                if self.eat(b'}') {
                    break;
                }
                self.i += 1;
            }
            return Ok(set);
        }
        let (c0, c1) = (self.unit(0), self.unit(1));
        let in_set = |c: u32, set: &[u8]| c < 128 && set.contains(&(c as u8));
        if in_set(c0, b"()[]{}/-|") || (c0 == c1 && in_set(c0, b"&!#$%*+,.:;<=>?@^`~")) {
            return e("Invalid character in character class");
        }
        let a = self.class_atom()?;
        let ClassAtom::Char(x) = a else {
            let ClassAtom::Set(s) = a else { return e("Invalid character class") };
            return Ok(s);
        };
        if self.unit(0) == 45 && self.unit(1) != 45 {
            self.i += 1;
            if in_set(self.unit(0), b"()[]{}/-|") {
                return e("Invalid character class");
            }
            let ClassAtom::Char(y) = self.class_atom()? else { return e("Invalid character class") };
            if x > y {
                return e("Range out of order in character class");
            }
            return Ok(vec![(x, y)]);
        }
        Ok(vec![(x, x)])
    }

    fn class_v(&mut self) -> R<(Set, bool)> {
        let neg = self.eat(b'^');
        let mut set = Set::new();
        let mut op = 0u32;
        let mut first = true;
        loop {
            if self.unit(0) == u32::MAX {
                return e("Unterminated character class");
            }
            if self.eat(b']') {
                break;
            }
            let two = (self.unit(0), self.unit(1));
            if !first && (two == (45, 45) || two == (38, 38)) {
                if op != 0 && op != two.0 {
                    return e("Invalid set operation in character class");
                }
                op = two.0;
                self.i += 2;
                let r = norm(self.operand_v()?);
                set = norm(set);
                set = if op == 45 { intersect(&set, &complement(&r)) } else { intersect(&set, &r) };
                continue;
            }
            if op != 0 {
                return e("Invalid set operation in character class");
            }
            let r = self.operand_v()?;
            set.extend(r);
            first = false;
        }
        Ok((norm(set), neg))
    }
}

struct C<'a> {
    prog: Vec<I>,
    nregs: u32,
    flags: Flags,
    /// Grupos de cada nombre.
    names: HashMap<&'a [u16], Vec<u32>>,
    folds: Vec<bool>,
}

impl C<'_> {
    fn reg(&mut self) -> u32 {
        self.nregs += 1;
        self.nregs - 1
    }
    fn here(&self) -> u32 {
        self.prog.len() as u32
    }
    fn emit(&mut self, n: &Node, back: bool) -> R<()> {
        match n {
            Node::Empty => {}
            &Node::Char(c) => {
                let u = self.flags.unicode;
                self.prog.push(if self.flags.icase { I::CharFold(canon(c, u), back) } else { I::Char(c, back) });
            }
            Node::Any => self.prog.push(I::Any(back, self.flags.dot_all)),
            &Node::Class(s, neg) => {
                self.folds[s as usize] = self.flags.icase;
                self.prog.push(I::Class(s, neg, back));
            }
            &Node::Modify(add, remove, ref b) => {
                let outer = self.flags;
                self.flags = modified(outer, add, remove);
                self.emit(b, back)?;
                self.flags = outer;
            }
            Node::Seq(v) => {
                if back {
                    for x in v.iter().rev() {
                        self.emit(x, back)?;
                    }
                } else {
                    for x in v {
                        self.emit(x, back)?;
                    }
                }
            }
            Node::Alt(v) => {
                let mut jumps = Vec::new();
                for (i, x) in v.iter().enumerate() {
                    if i + 1 < v.len() {
                        let split = self.here();
                        self.prog.push(I::Split(split + 1, 0));
                        self.emit(x, back)?;
                        jumps.push(self.here());
                        self.prog.push(I::Jmp(0));
                        let next = self.here();
                        self.prog[split as usize] = I::Split(split + 1, next);
                    } else {
                        self.emit(x, back)?;
                    }
                }
                let end = self.here();
                for j in jumps {
                    self.prog[j as usize] = I::Jmp(end);
                }
            }
            Node::Group(b, None) => self.emit(b, back)?,
            Node::Group(b, Some(i)) => {
                self.prog.push(I::Save(i * 2 + back as u32));
                self.emit(b, back)?;
                self.prog.push(I::Save(i * 2 + !back as u32));
            }
            &Node::BackRef(i) => self.prog.push(I::BackRef(i, back, self.flags.icase)),
            Node::NamedRef(name) => {
                let Some(groups) = self.names.get(name.as_slice()) else {
                    return e("Invalid named capture referenced");
                };
                // Como mucho participa uno de los del mismo nombre; los demas no consumen nada.
                for &g in groups {
                    self.prog.push(I::BackRef(g, back, self.flags.icase));
                }
                if self.prog.len() > MAX_PATTERN {
                    return e("Regular expression too large");
                }
            }
            Node::Start => self.prog.push(I::Start(self.flags.multiline)),
            Node::End => self.prog.push(I::End(self.flags.multiline)),
            &Node::WordB(neg) => self.prog.push(I::WordB(neg, self.flags.icase)),
            Node::Look(ahead, neg, b) => {
                let at = self.here();
                self.prog.push(I::Look(*neg, 0));
                self.emit(b, !ahead)?;
                self.prog.push(I::LookEnd);
                self.prog[at as usize] = I::Look(*neg, self.here());
            }
            &Node::Repeat(ref b, min, max, greedy, c0, c1) => {
                if max == 0 {
                    return Ok(());
                }
                let split = |body: u32, exit: u32| if greedy { I::Split(body, exit) } else { I::Split(exit, body) };
                let one = matches!(**b, Node::Char(_) | Node::Any | Node::Class(..));
                if one && greedy && !back {
                    self.prog.push(I::Run(min, max));
                    return self.emit(b, back);
                }
                if one && min <= 1 && (max == INF || (min == 0 && max == 1)) {
                    if min == 1 {
                        self.emit(b, back)?;
                    }
                    let at = self.here();
                    self.prog.push(I::Jmp(0));
                    self.emit(b, back)?;
                    if max == INF {
                        self.prog.push(I::Jmp(at));
                    }
                    self.prog[at as usize] = split(at + 1, self.here());
                    return Ok(());
                }
                let clear = |s: &mut Self| {
                    if c1 > c0 {
                        s.prog.push(I::ClearCaps(c0, c1));
                    }
                };
                if min == 0 && (max == INF || max == 1) {
                    let mark = self.reg();
                    let at = self.here();
                    self.prog.push(I::Jmp(0));
                    clear(self);
                    self.prog.push(I::Mark(mark));
                    self.emit(b, back)?;
                    self.prog.push(I::EmptyCheck(mark));
                    if max == INF {
                        self.prog.push(I::Jmp(at));
                    }
                    self.prog[at as usize] = split(at + 1, self.here());
                    return Ok(());
                }
                let (cnt, mark) = (self.reg(), self.reg());
                self.prog.push(I::SetReg(cnt, 0));
                let at = self.here();
                self.prog.push(I::RepCheck(cnt, min, max));
                self.prog.push(I::Jmp(0));
                clear(self);
                self.prog.push(I::Mark(mark));
                self.emit(b, back)?;
                self.prog.push(I::RepInc(cnt, mark, min));
                self.prog.push(I::Jmp(at));
                self.prog[at as usize + 1] = split(at + 2, self.here());
            }
        }
        Ok(())
    }
}

#[doc(hidden)] // interno de rsm-js
pub fn parse_flags(flags: &[u16]) -> Option<Flags> {
    let mut f = Flags::default();
    for &c in flags {
        let slot = match c as u8 as char {
            _ if c > 127 => return None,
            'd' => &mut f.indices,
            'g' => &mut f.global,
            'i' => &mut f.icase,
            'm' => &mut f.multiline,
            's' => &mut f.dot_all,
            'u' => &mut f.unicode,
            'v' => &mut f.sets,
            'y' => &mut f.sticky,
            _ => return None,
        };
        if *slot {
            return None;
        }
        *slot = true;
    }
    if f.unicode && f.sets {
        return None;
    }
    Some(f)
}

#[doc(hidden)] // interno de rsm-js
pub fn compile(pattern: &[u16], flags: &[u16]) -> Result<Regex, String> {
    let Some(mut fl) = parse_flags(flags) else { return e("Invalid flags") };
    if pattern.len() > MAX_PATTERN {
        return e("Regular expression too large");
    }
    let v = fl.sets;
    fl.unicode |= v;
    // Recuento previo de grupos de captura.
    let (mut ngroups, mut named, mut in_class, mut i) = (0, false, false, 0);
    while i < pattern.len() {
        match pattern[i] {
            92 => i += 1,
            91 => in_class = true,
            93 => in_class = false,
            40 if !in_class => {
                if pattern.get(i + 1) != Some(&63) {
                    ngroups += 1;
                } else if pattern.get(i + 2) == Some(&60) && !matches!(pattern.get(i + 3), Some(61 | 33)) {
                    ngroups += 1;
                    named = true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    let (names, seen, sets) = (Vec::new(), HashSet::new(), Vec::new());
    let mut p = P { s: pattern, i: 0, u: fl.unicode, v, icase: fl.icase, named, ngroups, caps: 0, names, seen, sets, depth: 0 };
    let root = p.disjunction()?;
    if p.i < pattern.len() {
        return e("Unmatched ')'");
    }
    let mut groups: HashMap<&[u16], Vec<u32>> = HashMap::new();
    for (name, g) in &p.names {
        groups.entry(name.as_slice()).or_default().push(*g);
    }
    let mut c = C { prog: vec![I::Save(0)], nregs: 0, flags: fl, names: groups, folds: vec![false; p.sets.len()] };
    c.emit(&root, false)?;
    c.prog.push(I::Save(1));
    c.prog.push(I::Match);
    let (prog, nregs, folds) = (c.prog, c.nregs, c.folds);
    let bits: Vec<Bits> = p.sets.iter().zip(&folds).map(|(s, &icase)| Bits::of(|c| in_set(s, c, Flags { icase, ..fl }))).collect();
    let mut first = Bits::default();
    let first = if starts(&root, fl, &bits, &mut first) { None } else { Some(first) };
    let anchored = !fl.multiline
        && match &root {
            Node::Start => true,
            Node::Seq(v) => matches!(v.first(), Some(Node::Start)),
            _ => false,
        };
    Ok(Regex { prog, sets: p.sets, ncaps: p.caps + 1, names: p.names, flags: fl, nregs, first, anchored, bits, folds })
}

enum Bt {
    Branch(u32, usize),
    Cap(u32, usize),
    Reg(u32, usize),
    Caps(Vec<usize>),
    /// Repeticion voraz: (continuacion, posicion minima, posicion actual).
    Run(u32, usize, usize),
}

#[doc(hidden)] // interno de rsm-js
pub const NONE: usize = usize::MAX;

struct M<'a> {
    re: &'a Regex,
    s: View<'a>,
    caps: Vec<usize>,
    regs: Vec<usize>,
    stack: Vec<Bt>,
    steps: u64,
}

impl M<'_> {
    #[inline]
    fn fwd(&self, pos: usize) -> Option<(u32, usize)> {
        if self.re.flags.unicode {
            return self.s.code_point(pos);
        }
        self.s.at(pos).map(|c| (c as u32, 1))
    }
    #[inline]
    fn bwd(&self, pos: usize) -> Option<(u32, usize)> {
        if pos == 0 {
            return None;
        }
        let c = self.s.at(pos - 1)? as u32;
        if self.re.flags.unicode
            && (0xDC00..0xE000).contains(&c)
            && pos >= 2
            && let Some(h) = self.s.at(pos - 2)
            && (0xD800..0xDC00).contains(&h)
        {
            return Some((0x10000 + ((h as u32 - 0xD800) << 10) + (c - 0xDC00), 2));
        }
        Some((c, 1))
    }
    #[inline]
    fn read(&self, pos: usize, back: bool) -> Option<(u32, usize)> {
        if back { self.bwd(pos).map(|(c, n)| (c, pos - n)) } else { self.fwd(pos).map(|(c, n)| (c, pos + n)) }
    }
    #[inline]
    fn in_class(&self, set: u32, c: u32) -> bool {
        if c < 256 {
            return self.re.bits[set as usize].has(c as u8);
        }
        let icase = self.re.folds[set as usize];
        in_set(&self.re.sets[set as usize], c, Flags { icase, ..self.re.flags })
    }
    /// Con `i` en modo Unicode, la `s` larga y el signo kelvin cuentan como letras.
    fn word_at(&self, pos: usize, icase: bool) -> bool {
        self.s.at(pos).is_some_and(|c| is_word(c as u32) || icase && self.re.flags.unicode && matches!(c, 0x17F | 0x212A))
    }

    /// Ejecuta desde `pc`; al terminar deja la pila en su nivel inicial.
    fn run(&mut self, mut pc: u32, mut pos: usize) -> Result<Option<usize>, Limit> {
        let base = self.stack.len();
        let fl = self.re.flags;
        loop {
            self.steps += 1;
            if self.steps > STEP_LIMIT || self.stack.len() > STACK_LIMIT {
                return Err(Limit);
            }
            let ok = match self.re.prog[pc as usize] {
                I::Char(c, back) => match self.read(pos, back) {
                    Some((x, p)) if x == c => {
                        pos = p;
                        true
                    }
                    _ => false,
                },
                I::CharFold(c, back) => match self.read(pos, back) {
                    Some((x, p)) if canon(x, fl.unicode) == c => {
                        pos = p;
                        true
                    }
                    _ => false,
                },
                I::Any(back, dot_all) => match self.read(pos, back) {
                    Some((x, p)) if dot_all || !is_nl(x) => {
                        pos = p;
                        true
                    }
                    _ => false,
                },
                I::Class(set, neg, back) => match self.read(pos, back) {
                    Some((x, p)) if self.in_class(set, x) != neg => {
                        pos = p;
                        true
                    }
                    _ => false,
                },
                I::Start(m) => pos == 0 || (m && self.s.at(pos - 1).is_some_and(|c| is_nl(c as u32))),
                I::End(m) => pos == self.s.len() || (m && self.s.at(pos).is_some_and(|c| is_nl(c as u32))),
                I::WordB(neg, icase) => {
                    let a = pos > 0 && self.word_at(pos - 1, icase);
                    (a != self.word_at(pos, icase)) != neg
                }
                I::Save(slot) => {
                    self.stack.push(Bt::Cap(slot, self.caps[slot as usize]));
                    self.caps[slot as usize] = pos;
                    true
                }
                I::Split(a, b) => {
                    self.stack.push(Bt::Branch(b, pos));
                    pc = a;
                    continue;
                }
                I::Jmp(a) => {
                    pc = a;
                    continue;
                }
                I::BackRef(i, back, icase) => {
                    let (a, b) = (self.caps[i as usize * 2], self.caps[i as usize * 2 + 1]);
                    if a == NONE || b == NONE {
                        true
                    } else {
                        let n = b - a;
                        let st = if back { pos.checked_sub(n) } else { (pos + n <= self.s.len()).then_some(pos) };
                        match st {
                            Some(st)
                                if (0..n).all(|k| {
                                    let (x, y) = (self.s.at(a + k).unwrap_or(0) as u32, self.s.at(st + k).unwrap_or(0) as u32);
                                    x == y || (icase && canon(x, fl.unicode) == canon(y, fl.unicode))
                                }) =>
                            {
                                self.steps += n as u64;
                                pos = if back { st } else { pos + n };
                                true
                            }
                            _ => false,
                        }
                    }
                }
                I::Look(neg, end) => {
                    let snapshot = self.caps.clone();
                    let r = self.run(pc + 1, pos)?;
                    if r.is_some() != neg {
                        if neg {
                            self.caps = snapshot;
                        } else {
                            self.stack.push(Bt::Caps(snapshot));
                        }
                        pc = end;
                        continue;
                    }
                    if neg {
                        self.caps = snapshot;
                    }
                    false
                }
                I::LookEnd | I::Match => {
                    // Se descartan las alternativas pendientes: el resultado es atomico.
                    self.stack.truncate(base);
                    return Ok(Some(pos));
                }
                I::Run(min, max) => {
                    let atom = self.re.prog[pc as usize + 1];
                    let (mut n, mut lo) = (0u32, pos);
                    if let (View::L1(b), I::Class(set, neg, _)) = (self.s, atom)
                        && pos <= b.len()
                    {
                        // Texto Latin1 y clase: recuento directo sobre los bytes.
                        let bits = &self.re.bits[set as usize];
                        let end = b.len().min(pos.saturating_add(max as usize));
                        n = b[pos..end].iter().position(|&c| bits.has(c) == neg).unwrap_or(end - pos) as u32;
                        lo = pos + min.min(n) as usize;
                        pos += n as usize;
                    } else {
                        while n < max
                            && let Some((c, p)) = self.read(pos, false)
                        {
                            let hit = match atom {
                                I::Char(x, _) => c == x,
                                I::CharFold(x, _) => canon(c, fl.unicode) == x,
                                I::Any(_, dot_all) => dot_all || !is_nl(c),
                                I::Class(set, neg, _) => self.in_class(set, c) != neg,
                                _ => false,
                            };
                            if !hit {
                                break;
                            }
                            pos = p;
                            n += 1;
                            if n == min {
                                lo = pos;
                            }
                        }
                    }
                    self.steps += n as u64 / 4;
                    if n < min {
                        false
                    } else {
                        if pos > lo {
                            self.stack.push(Bt::Run(pc + 2, lo, pos));
                        }
                        pc += 2;
                        continue;
                    }
                }
                I::SetReg(r, v) => {
                    self.stack.push(Bt::Reg(r, self.regs[r as usize]));
                    self.regs[r as usize] = v as usize;
                    true
                }
                I::Mark(r) => {
                    self.stack.push(Bt::Reg(r, self.regs[r as usize]));
                    self.regs[r as usize] = pos;
                    true
                }
                I::RepCheck(r, min, max) => {
                    let n = self.regs[r as usize];
                    if n < min as usize {
                        pc += 2;
                        continue;
                    }
                    if max != INF && n >= max as usize {
                        // Salida: el destino que no es el cuerpo.
                        let I::Split(a, b) = self.re.prog[pc as usize + 1] else { return Err(Limit) };
                        pc = if a == pc + 2 { b } else { a };
                        continue;
                    }
                    true
                }
                I::RepInc(r, mark, min) => {
                    let n = self.regs[r as usize];
                    if self.regs[mark as usize] == pos && n >= min as usize {
                        false
                    } else {
                        self.stack.push(Bt::Reg(r, n));
                        self.regs[r as usize] = n + 1;
                        true
                    }
                }
                I::EmptyCheck(mark) => self.regs[mark as usize] != pos,
                I::ClearCaps(a, b) => {
                    for slot in a * 2..b * 2 {
                        if self.caps[slot as usize] != NONE {
                            self.stack.push(Bt::Cap(slot, self.caps[slot as usize]));
                            self.caps[slot as usize] = NONE;
                        }
                    }
                    true
                }
            };
            if ok {
                pc += 1;
                continue;
            }
            // Retroceso.
            loop {
                if self.stack.len() <= base {
                    return Ok(None);
                }
                match self.stack.pop() {
                    Some(Bt::Branch(p, s)) => {
                        pc = p;
                        pos = s;
                        break;
                    }
                    Some(Bt::Cap(i, v)) => self.caps[i as usize] = v,
                    Some(Bt::Reg(i, v)) => self.regs[i as usize] = v,
                    Some(Bt::Caps(c)) => self.caps = c,
                    Some(Bt::Run(p, lo, hi)) => {
                        // Se cede un caracter y se prueba la continuacion.
                        pos = hi - self.bwd(hi).map_or(1, |x| x.1);
                        if pos > lo {
                            self.stack.push(Bt::Run(p, lo, pos));
                        }
                        pc = p;
                        break;
                    }
                    None => return Ok(None),
                }
            }
        }
    }
}

impl Regex {
    /// Bytes ocupados por el programa.
    pub fn bytes(&self) -> usize {
        self.prog.len() * std::mem::size_of::<I>() + self.sets.iter().map(|s| s.len() * 8 + 56).sum::<usize>() + 128
    }
    /// Busca desde `start`; con `sticky` solo prueba en esa posicion. Si hay
    /// coincidencia deja las capturas en `sc.caps`.
    pub fn exec(&self, s: View<'_>, start: usize, sticky: bool, sc: &mut Scratch) -> Result<bool, Limit> {
        let mut m = M { re: self, s, caps: std::mem::take(&mut sc.caps), regs: std::mem::take(&mut sc.regs), stack: std::mem::take(&mut sc.stack), steps: 0 };
        m.caps.clear();
        m.caps.resize(self.ncaps as usize * 2, NONE);
        m.regs.clear();
        m.regs.resize(self.nregs as usize, 0);
        let r = self.search(&mut m, start, sticky);
        m.stack.clear();
        m.stack.shrink_to(256);
        (sc.caps, sc.regs, sc.stack) = (m.caps, m.regs, m.stack);
        r
    }
    fn search(&self, m: &mut M<'_>, start: usize, sticky: bool) -> Result<bool, Limit> {
        let s = m.s;
        let mut at = start;
        // En modo Unicode no se empieza en mitad de un par de surrogates.
        if self.flags.unicode && at > 0 && at < s.len() && s.code_point(at - 1).is_some_and(|c| c.1 == 2) {
            at -= 1;
        }
        while at <= s.len() {
            if let Some(f) = &self.first
                && !sticky
            {
                // Salto a la primera unidad por la que puede empezar.
                let next = match s {
                    View::L1(b) => b[at..].iter().position(|&c| f.has(c)),
                    View::U16(b) => b[at..].iter().position(|&c| c > 255 || f.has(c as u8)),
                };
                match next {
                    Some(k) => at += k,
                    None => return Ok(false),
                }
            }
            m.stack.clear();
            m.caps.fill(NONE);
            if m.run(0, at)?.is_some() {
                return Ok(true);
            }
            if sticky || self.anchored {
                break;
            }
            at += match s.code_point(at) {
                Some((_, n)) if self.flags.unicode => n,
                _ => 1,
            };
            m.steps += 1;
        }
        Ok(false)
    }
}
