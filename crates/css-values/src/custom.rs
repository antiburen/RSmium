//! Propiedades personalizadas y sustitucion de `var()` y `env()`.

use crate::limits::*;
use crate::token::{Tok, Token, tokenize};
use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

/// Valores computados de las propiedades personalizadas de un elemento. Quien no declara
/// ninguna comparte el mapa de su padre; quien declara alguna solo guarda las suyas.
#[derive(Default, Debug)]
pub struct CustomMap {
    parent: Option<Rc<CustomMap>>,
    /// `None` oculta el valor heredado: la propiedad es invalida en este elemento.
    own: HashMap<Rc<str>, Option<Rc<str>>>,
    depth: u16,
    /// Resumen de todo lo anterior: dos mapas iguales tienen el mismo, asi que dos distintos
    /// se distinguen sin recorrerlos.
    digest: u64,
    /// Capa de propiedades registradas que no se heredan: solo la ve este elemento.
    local: bool,
}

impl PartialEq for CustomMap {
    /// Lo barato primero: comparar a fondo el mapa de la raiz por cada elemento que lo hereda
    /// sale carisimo en paginas con cientos de variables.
    fn eq(&self, o: &Self) -> bool {
        if std::ptr::eq(self, o) {
            return true;
        }
        if self.digest != o.digest || self.depth != o.depth || self.own.len() != o.own.len() {
            return false;
        }
        let parents = match (&self.parent, &o.parent) {
            (None, None) => true,
            (Some(a), Some(b)) => Rc::ptr_eq(a, b) || a == b,
            _ => false,
        };
        let same = |a: &Option<Rc<str>>, b: &Option<Rc<str>>| {
            count_comparison();
            match (a, b) {
                (Some(a), Some(b)) => Rc::ptr_eq(a, b) || a == b,
                (None, None) => true,
                _ => false,
            }
        };
        parents && self.own.iter().all(|(k, v)| o.own.get(k).is_some_and(|w| same(v, w)))
    }
}

impl CustomMap {
    pub fn get(&self, name: &str) -> Option<&Rc<str>> {
        let mut map = self;
        loop {
            if let Some(v) = map.own.get(name) {
                return v.as_ref();
            }
            map = map.parent.as_deref()?;
        }
    }

    /// Nombres con valor, sin orden definido.
    pub fn names(&self) -> Vec<Rc<str>> {
        let mut seen: HashMap<&Rc<str>, bool> = HashMap::new();
        let mut map = Some(self);
        while let Some(m) = map {
            for (k, v) in &m.own {
                seen.entry(k).or_insert(v.is_some());
            }
            map = m.parent.as_deref();
        }
        seen.into_iter().filter(|e| e.1).map(|e| e.0.clone()).collect()
    }

    fn new(parent: Option<Rc<CustomMap>>, own: HashMap<Rc<str>, Option<Rc<str>>>, depth: u16, local: bool) -> Self {
        // Sumando los resumenes de cada entrada no importa el orden en que salen del mapa.
        let hash = |v: &dyn Fn(&mut DefaultHasher)| {
            let mut h = DefaultHasher::new();
            v(&mut h);
            h.finish()
        };
        let entries = own.iter().fold(0u64, |sum, e| sum.wrapping_add(hash(&|h| e.hash(h))));
        let above = parent.as_ref().map(|p| p.digest);
        let digest = hash(&|h| (above, depth, own.len(), entries, local).hash(h));
        Self { parent, own, depth, digest, local }
    }

    /// Mapa sin padre.
    pub(crate) fn root(own: HashMap<Rc<str>, Option<Rc<str>>>) -> Self {
        Self::new(None, own, 0, false)
    }

    /// Mapa de un elemento con las propiedades `own` que sus hijos no heredan.
    #[doc(hidden)] // interno de rsm-css
    pub fn layer(parent: &Rc<CustomMap>, own: HashMap<Rc<str>, Option<Rc<str>>>) -> Self {
        let above = Self::heritable(parent);
        let depth = above.depth.saturating_add(1);
        Self::new((!above.is_empty()).then_some(above), own, depth, true)
    }

    /// Los valores que sus hijos no heredan, si tiene alguno.
    #[doc(hidden)] // interno de rsm-css
    pub fn locals(&self) -> Option<&HashMap<Rc<str>, Option<Rc<str>>>> {
        self.local.then_some(&self.own)
    }

    /// La parte del mapa que heredan los hijos.
    #[doc(hidden)] // interno de rsm-css
    pub fn heritable(map: &Rc<CustomMap>) -> Rc<CustomMap> {
        if map.local { map.parent.clone().unwrap_or_default() } else { map.clone() }
    }

    /// Mapa hijo con las entradas indicadas. Las cadenas largas de herencia se aplanan.
    #[doc(hidden)] // interno de rsm-css
    pub fn child(parent: &Rc<CustomMap>, own: HashMap<Rc<str>, Option<Rc<str>>>) -> Self {
        let parent = &Self::heritable(parent);
        if parent.depth < MAX_CUSTOM_CHAIN {
            let parent = (!parent.is_empty()).then(|| parent.clone());
            let depth = parent.as_ref().map_or(0, |p| p.depth + 1);
            return Self::new(parent, own, depth, false);
        }
        let mut flat: HashMap<Rc<str>, Option<Rc<str>>> = HashMap::new();
        let mut chain = Vec::new();
        let mut map = Some(&**parent);
        while let Some(m) = map {
            chain.push(m);
            map = m.parent.as_deref();
        }
        for m in chain.into_iter().rev() {
            flat.extend(m.own.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        flat.extend(own);
        flat.retain(|_, v| v.is_some());
        Self::new(None, flat, 0, false)
    }

    fn is_empty(&self) -> bool {
        self.parent.is_none() && self.own.is_empty()
    }

    /// Variables ([`var_hash`], ordenadas) con distinto valor en los dos mapas. `seen` recuerda
    /// lo que difieren los antepasados: sin el, cada elemento con variables propias volveria a
    /// comparar entero el mapa de la raiz, que puede tener miles.
    #[doc(hidden)] // interno de rsm-css
    pub fn changed_vars(&self, o: &CustomMap, seen: &mut VarDiffs) -> Vec<u32> {
        let mut out: Vec<u32> = self.differing(o, seen).iter().map(|n| var_hash(n)).collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Nombres con distinto valor en los dos mapas, quiza repetidos.
    fn differing(&self, o: &CustomMap, seen: &mut VarDiffs) -> Vec<Rc<str>> {
        // Solo pueden diferir los que difieren entre los padres y los propios de cada uno.
        let below = match (&self.parent, &o.parent) {
            (Some(a), Some(b)) if Rc::ptr_eq(a, b) => Some(Rc::from([])),
            (Some(a), Some(b)) => Some(seen.between(a, b)),
            (None, None) => Some(Rc::from([])),
            _ => None,
        };
        let mut names: Vec<&Rc<str>> = Vec::new();
        if let Some(below) = &below {
            names.extend(below.iter());
            names.extend(self.own.keys());
            names.extend(o.own.keys().filter(|n| !self.own.contains_key(*n)));
        } else {
            // Cadenas de distinta forma: todos los tramos que no comparten (lo comun da lo
            // mismo a los dos).
            let chain = |m: &CustomMap| {
                let mut v: Vec<*const CustomMap> = Vec::new();
                let mut c = Some(m);
                while let Some(x) = c {
                    v.push(x);
                    c = x.parent.as_deref();
                }
                v
            };
            for (m, other) in [(self, chain(o)), (o, chain(self))] {
                let mut c = Some(m);
                while let Some(x) = c.filter(|x| !other.iter().any(|p| std::ptr::eq(*p, *x))) {
                    names.extend(x.own.keys());
                    c = x.parent.as_deref();
                }
            }
        }
        let differs = |n: &&Rc<str>| {
            count_comparison();
            self.get(n) != o.get(n)
        };
        names.into_iter().filter(differs).cloned().collect()
    }
}

#[cfg(test)]
thread_local!(static COMPARISONS: Cell<usize> = const { Cell::new(0) });

/// Cuenta una comparacion de valores, para que las pruebas midan trabajo y no tiempo.
fn count_comparison() {
    #[cfg(test)]
    COMPARISONS.with(|c| c.set(c.get() + 1));
}

/// Diferencias ya calculadas entre mapas de antepasados (ver [`CustomMap::changed_vars`]). Guarda
/// los mapas, asi que sus direcciones no pasan a otros mientras viva.
#[derive(Default)]
#[doc(hidden)] // interno de rsm-css
pub struct VarDiffs(HashMap<(*const CustomMap, *const CustomMap), Diff>);

struct Diff {
    _maps: (Rc<CustomMap>, Rc<CustomMap>),
    names: Rc<[Rc<str>]>,
}

impl VarDiffs {
    fn between(&mut self, a: &Rc<CustomMap>, b: &Rc<CustomMap>) -> Rc<[Rc<str>]> {
        let key = (Rc::as_ptr(a), Rc::as_ptr(b));
        if let Some(d) = self.0.get(&key) {
            return d.names.clone();
        }
        let mut names = a.differing(b, self);
        names.sort_unstable();
        names.dedup();
        let names: Rc<[Rc<str>]> = names.into();
        self.0.insert(key, Diff { _maps: (a.clone(), b.clone()), names: names.clone() });
        names
    }
}

/// Resumen de 32 bits del nombre de una variable.
#[doc(hidden)] // interno de rsm-css
pub fn var_hash(name: &str) -> u32 {
    name.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

/// Variables heredadas de las que depende un estilo.
#[derive(Clone, Debug, Default, PartialEq)]
#[doc(hidden)] // interno de rsm-css
pub enum VarRefs {
    #[default]
    None,
    /// Declara propiedades personalizadas, o usa `env()`: depende de todas.
    All,
    /// Estas ([`var_hash`], ordenadas).
    Some(Rc<[u32]>),
}

impl VarRefs {
    #[doc(hidden)] // interno de rsm-css
    pub fn from_hashes(mut v: Vec<u32>) -> Self {
        if v.is_empty() {
            return VarRefs::None;
        }
        v.sort_unstable();
        v.dedup();
        VarRefs::Some(v.into())
    }

    #[doc(hidden)] // interno de rsm-css
    pub fn union(&self, o: &VarRefs) -> VarRefs {
        match (self, o) {
            (VarRefs::All, _) | (_, VarRefs::All) => VarRefs::All,
            (VarRefs::None, x) | (x, VarRefs::None) => x.clone(),
            (VarRefs::Some(a), VarRefs::Some(b)) => VarRefs::from_hashes(a.iter().chain(b.iter()).copied().collect()),
        }
    }

    /// Usa alguna de `changed` (ordenadas).
    #[doc(hidden)] // interno de rsm-css
    pub fn intersects(&self, changed: &[u32]) -> bool {
        match self {
            VarRefs::None => false,
            VarRefs::All => !changed.is_empty(),
            VarRefs::Some(a) => a.iter().any(|h| changed.binary_search(h).is_ok()),
        }
    }
}

/// Valores de `env()`. No se exponen datos del dispositivo: las zonas seguras son nulas.
fn env_value(name: &str) -> Option<&'static str> {
    match name {
        "safe-area-inset-top"
        | "safe-area-inset-right"
        | "safe-area-inset-bottom"
        | "safe-area-inset-left"
        | "keyboard-inset-top"
        | "keyboard-inset-right"
        | "keyboard-inset-bottom"
        | "keyboard-inset-left"
        | "keyboard-inset-width"
        | "keyboard-inset-height" => Some("0px"),
        _ => None,
    }
}

fn is_reference(t: &Token) -> Option<bool> {
    match t {
        Token::Function(f) if f.eq_ignore_ascii_case("var") => Some(true),
        Token::Function(f) if f.eq_ignore_ascii_case("env") => Some(false),
        _ => None,
    }
}

/// Indica si el valor contiene `var()` o `env()` y, de paso, que propiedades nombra.
pub(crate) fn references(toks: &[Tok]) -> (bool, Vec<Box<str>>) {
    let (mut any, mut names) = (false, Vec::new());
    let mut seen: HashSet<&str> = HashSet::new();
    for (i, t) in toks.iter().enumerate() {
        let Some(var) = is_reference(&t.token) else { continue };
        any = true;
        if !var {
            continue;
        }
        let name = toks[i + 1..].iter().find(|t| t.token != Token::Whitespace);
        if let Some(Tok { token: Token::Ident(n), .. }) = name
            && seen.insert(n)
        {
            names.push((&**n).into());
        }
    }
    (any, names)
}

/// Estado de una pasada de sustituciones: de donde salen los valores y cuanto puede crecer.
#[doc(hidden)] // interno de rsm-css
pub struct Substitution<'a> {
    pub lookup: &'a dyn Fn(&str) -> Option<Rc<str>>,
    /// Bytes que aun pueden generar las expansiones grandes de esta pasada.
    pub budget: &'a Cell<usize>,
}

impl Substitution<'_> {
    /// Sustituye las referencias de `text`. `None` si alguna no tiene valor ni alternativa,
    /// o si el resultado supera los limites.
    pub fn run(&self, text: &str) -> Option<String> {
        let toks = tokenize(text);
        let mut out = String::with_capacity(text.len());
        self.range(text, &toks, 0, toks.len(), 0, &mut out)?;
        if out.len() > VAR_FREE_BYTES {
            let left = self.budget.get().checked_sub(out.len())?;
            self.budget.set(left);
        }
        Some(out)
    }

    fn range(&self, src: &str, toks: &[Tok], mut i: usize, end: usize, depth: u8, out: &mut String) -> Option<()> {
        if depth > MAX_VALUE_DEPTH {
            return None;
        }
        let mut last_end = None;
        // Tras una sustitucion, lo siguiente no debe fundirse con ella en un solo token.
        let mut boundary = false;
        while i < end {
            let t = &toks[i];
            // Un comentario entre dos tokens los separaba: se conserva la separacion.
            if last_end.is_some_and(|e| e != t.start) {
                out.push_str("/**/");
            }
            last_end = Some(t.end);
            let Some(var) = is_reference(&t.token) else {
                push(out, &src[t.start as usize..t.end as usize], boundary);
                boundary = false;
                i += 1;
                continue;
            };
            let close = (t.close as usize).min(end);
            let mut j = i + 1;
            let skip_ws = |j: &mut usize| {
                while *j < close && toks[*j].token == Token::Whitespace {
                    *j += 1;
                }
            };
            skip_ws(&mut j);
            let Some(Token::Ident(name)) = toks.get(j).filter(|_| j < close).map(|t| &t.token) else {
                return None;
            };
            j += 1;
            let value: Option<Rc<str>> = if var {
                name.starts_with("--").then(|| (self.lookup)(name))?
            } else {
                // Los indices de env() se aceptan; ninguna variable conocida los usa.
                skip_ws(&mut j);
                while matches!(toks.get(j).map(|t| &t.token), Some(Token::Number { .. })) && j < close {
                    j += 1;
                    skip_ws(&mut j);
                }
                env_value(&name.to_ascii_lowercase()).map(Into::into)
            };
            skip_ws(&mut j);
            let fallback = match toks.get(j).filter(|_| j < close).map(|t| &t.token) {
                None => None,
                Some(Token::Comma) => Some(j + 1),
                Some(_) => return None,
            };
            match (value, fallback) {
                (Some(v), _) => push(out, &v, true),
                (None, Some(start)) => {
                    let mut inner = String::new();
                    self.range(src, toks, start, close, depth + 1, &mut inner)?;
                    push(out, &inner, true);
                }
                (None, None) => return None,
            }
            boundary = true;
            if out.len() > MAX_VAR_BYTES {
                return None;
            }
            i = close + 1;
            last_end = toks.get(close).map(|t| t.end);
        }
        Some(())
    }
}

/// Anade `s`; en la frontera de una sustitucion separa con un comentario lo que podria
/// leerse como un unico token.
fn push(out: &mut String, s: &str, boundary: bool) {
    let safe = |c: char| c.is_ascii_whitespace() || "(),;:[]{}\"'".contains(c);
    if boundary
        && let (Some(a), Some(b)) = (out.chars().next_back(), s.chars().next())
        && !safe(a)
        && !safe(b)
    {
        out.push_str("/**/");
    }
    out.push_str(s);
}

#[cfg(test)]
mod changed_tests {
    use super::*;

    fn map(parent: Option<&Rc<CustomMap>>, own: &[(&str, Option<&str>)]) -> Rc<CustomMap> {
        let own: HashMap<Rc<str>, Option<Rc<str>>> = own.iter().map(|(k, v)| (Rc::from(*k), v.map(Rc::from))).collect();
        Rc::new(match parent {
            Some(p) => CustomMap::child(p, own),
            None => CustomMap::new(None, own, 0, false),
        })
    }

    /// Lo que deberia dar: todas las variables de los dos mapas, una a una.
    fn naive(a: &CustomMap, b: &CustomMap) -> Vec<u32> {
        let mut v: Vec<u32> = a.names().into_iter().chain(b.names()).filter(|n| a.get(n) != b.get(n)).map(|n| var_hash(&n)).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Con la raiz compartida solo se miran los tramos propios, y el resultado es el mismo que
    /// comparando todo (tambien con variables invalidadas, tapadas o sin nada en comun).
    #[test]
    fn changed_vars_only_walks_what_differs() {
        let many: Vec<(String, String)> = (0..300).map(|i| (format!("--v{i}"), format!("{i}px"))).collect();
        let root_own: Vec<(&str, Option<&str>)> = many.iter().map(|(k, v)| (k.as_str(), Some(v.as_str()))).collect();
        let root = map(None, &root_own);
        let a1 = map(Some(&root), &[("--x", Some("1")), ("--v3", Some("tapada"))]);
        let a2 = map(Some(&root), &[("--x", Some("2")), ("--v7", None)]);
        let b1 = map(Some(&a1), &[("--y", Some("a"))]);
        let b2 = map(Some(&a2), &[("--y", Some("a"))]);
        let other_root = map(None, &root_own[..10]);
        let c = map(Some(&other_root), &[("--x", Some("1"))]);
        // Con lo ya calculado de unas parejas, las demas dan lo mismo.
        let mut seen = VarDiffs::default();
        for (x, y) in [(&b1, &b2), (&a1, &a2), (&b1, &a1), (&root, &b2), (&c, &b1), (&root, &root), (&b2, &b1), (&b1, &b2)] {
            assert_eq!(x.changed_vars(y, &mut seen), naive(x, y));
        }
        let mut want = vec![var_hash("--x"), var_hash("--v3"), var_hash("--v7")];
        want.sort_unstable();
        assert_eq!(b1.changed_vars(&b2, &mut seen), want);
    }

    /// Cambiar una variable de una raiz con miles cuesta comparar la raiz una vez, no una vez
    /// por cada elemento que declara las suyas.
    #[test]
    fn comparing_maps_does_not_walk_the_root_once_per_element() {
        const VARS: usize = 3000;
        const ELEMENTS: usize = 200;
        let names: Vec<(String, String)> = (0..VARS).map(|i| (format!("--v{i}"), format!("{i}px"))).collect();
        let mut root: Vec<(&str, Option<&str>)> = names.iter().map(|(k, v)| (k.as_str(), Some(v.as_str()))).collect();
        let before = map(None, &root);
        root[7].1 = Some("otro");
        let after = map(None, &root);
        let pairs: Vec<_> = (0..ELEMENTS)
            .map(|_| {
                let own = [("--own", Some("1px"))];
                (map(Some(&before), &own), map(Some(&after), &own))
            })
            .collect();
        COMPARISONS.with(|c| c.set(0));
        let mut seen = VarDiffs::default();
        for (old, new) in &pairs {
            assert!(old != new);
            assert_eq!(new.changed_vars(old, &mut seen), [var_hash("--v7")]);
        }
        let comparisons = COMPARISONS.with(Cell::get);
        assert!(comparisons <= VARS + 4 * ELEMENTS, "{comparisons} comparaciones");
        // Mismo contenido por otro camino: mismo resumen, e iguales.
        root[7].1 = Some("7px");
        assert!(map(None, &root) == before);
    }
}
