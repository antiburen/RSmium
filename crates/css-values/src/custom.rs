//! Propiedades personalizadas y sustitucion de `var()` y `env()`.

use crate::limits::*;
use crate::token::{Tok, Token, tokenize};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Valores computados de las propiedades personalizadas de un elemento. Quien no declara
/// ninguna comparte el mapa de su padre; quien declara alguna solo guarda las suyas.
#[derive(Default, Debug)]
pub struct CustomMap {
    parent: Option<Rc<CustomMap>>,
    /// `None` oculta el valor heredado: la propiedad es invalida en este elemento.
    own: HashMap<Rc<str>, Option<Rc<str>>>,
    depth: u16,
}

impl PartialEq for CustomMap {
    /// Lo barato primero: comparar a fondo el mapa de la raiz por cada elemento que lo hereda
    /// sale carisimo en paginas con cientos de variables.
    fn eq(&self, o: &Self) -> bool {
        if std::ptr::eq(self, o) {
            return true;
        }
        if self.depth != o.depth || self.own.len() != o.own.len() {
            return false;
        }
        let parents = match (&self.parent, &o.parent) {
            (None, None) => true,
            (Some(a), Some(b)) => Rc::ptr_eq(a, b) || a == b,
            _ => false,
        };
        let same = |a: &Option<Rc<str>>, b: &Option<Rc<str>>| match (a, b) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b) || a == b,
            (None, None) => true,
            _ => false,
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

    /// Mapa hijo con las entradas indicadas. Las cadenas largas de herencia se aplanan.
    #[doc(hidden)] // interno de rsm-css
    pub fn child(parent: &Rc<CustomMap>, own: HashMap<Rc<str>, Option<Rc<str>>>) -> Self {
        if parent.depth < MAX_CUSTOM_CHAIN {
            let parent = (!parent.is_empty()).then(|| parent.clone());
            let depth = parent.as_ref().map_or(0, |p| p.depth + 1);
            return Self { parent, own, depth };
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
        Self { parent: None, own: flat, depth: 0 }
    }

    fn is_empty(&self) -> bool {
        self.parent.is_none() && self.own.is_empty()
    }

    /// Variables ([`var_hash`], ordenadas) con distinto valor en los dos mapas. Solo pueden
    /// diferir las que aparecen en los tramos de cada cadena de herencia que no comparten (lo
    /// comun, como el mapa de la raiz con cientos de variables, da lo mismo a los dos).
    #[doc(hidden)] // interno de rsm-css
    pub fn changed_vars(&self, o: &CustomMap) -> Vec<u32> {
        let chain = |m: &CustomMap| {
            let mut v: Vec<*const CustomMap> = Vec::new();
            let mut c = Some(m);
            while let Some(x) = c {
                v.push(x);
                c = x.parent.as_deref();
            }
            v
        };
        let (mine, theirs) = (chain(self), chain(o));
        let mut names: Vec<&Rc<str>> = Vec::new();
        for (m, other) in [(self, &theirs), (o, &mine)] {
            let mut c = Some(m);
            while let Some(x) = c.filter(|x| !other.iter().any(|p| std::ptr::eq(*p, *x))) {
                names.extend(x.own.keys());
                c = x.parent.as_deref();
            }
        }
        let mut out: Vec<u32> = names.into_iter().filter(|n| self.get(n) != o.get(n)).map(|n| var_hash(n)).collect();
        out.sort_unstable();
        out.dedup();
        out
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

    fn range(
        &self,
        src: &str,
        toks: &[Tok],
        mut i: usize,
        end: usize,
        depth: u8,
        out: &mut String,
    ) -> Option<()> {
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
            let Some(Token::Ident(name)) = toks.get(j).filter(|_| j < close).map(|t| &t.token)
            else {
                return None;
            };
            j += 1;
            let value: Option<Rc<str>> = if var {
                name.starts_with("--").then(|| (self.lookup)(name))?
            } else {
                // Los indices de env() se aceptan; ninguna variable conocida los usa.
                skip_ws(&mut j);
                while matches!(toks.get(j).map(|t| &t.token), Some(Token::Number { .. }))
                    && j < close
                {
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
            None => CustomMap { parent: None, own, depth: 0 },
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
        for (x, y) in [(&b1, &b2), (&a1, &a2), (&b1, &a1), (&root, &b2), (&c, &b1), (&root, &root)] {
            assert_eq!(x.changed_vars(y), naive(x, y));
        }
        let mut want = vec![var_hash("--x"), var_hash("--v3"), var_hash("--v7")];
        want.sort_unstable();
        assert_eq!(b1.changed_vars(&b2), want);
    }
}
