//! Declaraciones y bloques de declaraciones, con la parte de CSSOM que los lee y modifica.

use crate::color::{Specified, system_keyword};
use crate::context::Ctx;
use crate::custom::references;
use crate::parser::Parser;
use crate::properties::{Logical, LonghandId, PropertyValue, parse_value};
use crate::shorthand::{self, ShorthandId};
use crate::token::{Token, tokenize};
use crate::util::{lower, write_ident};
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CssWide {
    Initial,
    Inherit,
    Unset,
    Revert,
    RevertLayer,
}

impl CssWide {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Initial => "initial",
            Self::Inherit => "inherit",
            Self::Unset => "unset",
            Self::Revert => "revert",
            Self::RevertLayer => "revert-layer",
        }
    }

    fn from_keyword(s: &str) -> Option<Self> {
        [Self::Initial, Self::Inherit, Self::Unset, Self::Revert, Self::RevertLayer].into_iter().find(|k| k.as_str().eq_ignore_ascii_case(s))
    }
}

/// Valor que no puede interpretarse hasta conocer el elemento: contiene `var()` o depende de
/// su fuente, del viewport o del esquema de color.
#[derive(Debug, PartialEq)]
pub struct RawValue {
    pub text: Rc<str>,
    pub has_vars: bool,
    /// El texto es el de este shorthand y hay que expandirlo para obtener la longhand.
    pub shorthand: Option<ShorthandId>,
    /// Propiedades personalizadas a las que hace referencia (con `var()`).
    pub deps: Box<[Box<str>]>,
    pub base: Option<Rc<str>>,
    pub quirks: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Wide(CssWide),
    /// Valor ya computado. En una propiedad logica lleva la variante de su fisica de
    /// referencia.
    Parsed(PropertyValue),
    Raw(Rc<RawValue>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DeclId {
    Longhand(LonghandId),
    Custom(Rc<str>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    pub id: DeclId,
    pub value: Value,
    pub important: bool,
}

/// Nombre de propiedad tal como puede escribirse en una hoja.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PropertyId {
    Longhand(LonghandId),
    Shorthand(ShorthandId),
    Custom(Rc<str>),
}

/// Nombres antiguos o con prefijo y la propiedad a la que equivalen.
const ALIASES: [(&str, &str); 44] = [
    ("word-wrap", "overflow-wrap"),
    ("grid-gap", "gap"),
    ("grid-row-gap", "row-gap"),
    ("grid-column-gap", "column-gap"),
    ("page-break-before", "break-before"),
    ("page-break-after", "break-after"),
    ("page-break-inside", "break-inside"),
    ("-webkit-border-top-left-radius", "border-top-left-radius"),
    ("-webkit-border-top-right-radius", "border-top-right-radius"),
    ("-webkit-border-bottom-left-radius", "border-bottom-left-radius"),
    ("-webkit-border-bottom-right-radius", "border-bottom-right-radius"),
    ("-webkit-border-start", "border-inline-start"),
    ("-webkit-border-start-color", "border-inline-start-color"),
    ("-webkit-border-start-style", "border-inline-start-style"),
    ("-webkit-border-start-width", "border-inline-start-width"),
    ("-webkit-margin-start", "margin-inline-start"),
    ("-webkit-padding-start", "padding-inline-start"),
    ("-webkit-border-end", "border-inline-end"),
    ("-webkit-border-end-color", "border-inline-end-color"),
    ("-webkit-border-end-style", "border-inline-end-style"),
    ("-webkit-border-end-width", "border-inline-end-width"),
    ("-webkit-margin-end", "margin-inline-end"),
    ("-webkit-padding-end", "padding-inline-end"),
    ("-webkit-border-before", "border-block-start"),
    ("-webkit-border-before-color", "border-block-start-color"),
    ("-webkit-border-before-style", "border-block-start-style"),
    ("-webkit-border-before-width", "border-block-start-width"),
    ("-webkit-margin-before", "margin-block-start"),
    ("-webkit-padding-before", "padding-block-start"),
    ("-webkit-border-after", "border-block-end"),
    ("-webkit-border-after-color", "border-block-end-color"),
    ("-webkit-border-after-style", "border-block-end-style"),
    ("-webkit-border-after-width", "border-block-end-width"),
    ("-webkit-margin-after", "margin-block-end"),
    ("-webkit-padding-after", "padding-block-end"),
    ("-webkit-logical-width", "inline-size"),
    ("-webkit-logical-height", "block-size"),
    ("-webkit-min-logical-width", "min-inline-size"),
    ("-webkit-min-logical-height", "min-block-size"),
    ("-webkit-max-logical-width", "max-inline-size"),
    ("-webkit-max-logical-height", "max-block-size"),
    ("-webkit-column-break-inside", "break-inside"),
    ("-webkit-line-break", "line-break"),
    ("-webkit-text-size-adjust", "text-size-adjust"),
];

/// Propiedades que Chrome tambien acepta con prefijo `-webkit-`. Ninguna lo admite con `-moz-`.
const PREFIXED: [&str; 61] = [
    "align-content",
    "align-items",
    "align-self",
    "animation",
    "animation-delay",
    "animation-direction",
    "animation-duration",
    "animation-fill-mode",
    "animation-iteration-count",
    "animation-name",
    "animation-play-state",
    "animation-timing-function",
    "text-emphasis",
    "text-emphasis-color",
    "text-emphasis-position",
    "text-emphasis-style",
    "appearance",
    "backface-visibility",
    "background-clip",
    "background-origin",
    "background-size",
    "border-image",
    "border-radius",
    "box-shadow",
    "box-sizing",
    "clip-path",
    "column-count",
    "column-gap",
    "column-rule",
    "column-width",
    "columns",
    "filter",
    "flex",
    "flex-basis",
    "flex-direction",
    "flex-flow",
    "flex-grow",
    "flex-shrink",
    "flex-wrap",
    "justify-content",
    "mask",
    "mask-clip",
    "mask-composite",
    "mask-image",
    "mask-origin",
    "mask-position",
    "mask-repeat",
    "mask-size",
    "order",
    "perspective",
    "transform",
    "transition",
    "user-select",
    "column-rule-color",
    "column-rule-style",
    "column-rule-width",
    "column-span",
    "font-feature-settings",
    "opacity",
    "text-orientation",
    "writing-mode",
];

impl PropertyId {
    pub fn parse(name: &str) -> Option<Self> {
        if name.starts_with("--") {
            return Some(Self::Custom(name.into()));
        }
        let name = lower(name);
        let find = |n: &str| LonghandId::from_name(n).map(Self::Longhand).or_else(|| ShorthandId::from_name(n).map(Self::Shorthand));
        if let Some(id) = find(&name) {
            return Some(id);
        }
        if let Some(a) = ALIASES.iter().find(|a| a.0 == &*name) {
            return find(a.1);
        }
        let bare = name.strip_prefix("-webkit-")?;
        let sub = |p: &str| bare.strip_prefix(p).is_some_and(|r| r.starts_with('-'));
        let known = PREFIXED.contains(&bare)
            || sub("perspective")
            || (sub("transform") || sub("transition")) && !matches!(bare, "transform-box" | "transition-behavior");
        if known { find(bare) } else { None }
    }

    pub fn name(&self) -> Rc<str> {
        match self {
            Self::Longhand(l) => l.name().into(),
            Self::Shorthand(s) => s.name().into(),
            Self::Custom(n) => n.clone(),
        }
    }

    /// Longhands que abarca.
    pub fn longhands(&self) -> Vec<LonghandId> {
        match self {
            Self::Longhand(l) => vec![*l],
            Self::Shorthand(ShorthandId::All) => all_longhands().collect(),
            Self::Shorthand(s) => s.longhands().to_vec(),
            Self::Custom(_) => Vec::new(),
        }
    }
}

/// Longhands que restablece `all`: todas menos `direction` y `unicode-bidi`.
fn all_longhands() -> impl Iterator<Item = LonghandId> {
    LonghandId::ALL.iter().copied().filter(|id| !matches!(id, LonghandId::direction | LonghandId::unicode_bidi))
}

/// Opciones con las que se interpreta el texto de una hoja o de un atributo `style`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParseOptions {
    /// Modo quirks del documento.
    pub quirks: bool,
    /// URL de la hoja, para resolver sus `url()`.
    pub base: Option<Rc<str>>,
}

/// Separa `!important` del final del valor. Devuelve el numero de tokens que quedan.
fn split_important(p: &Parser) -> (usize, bool) {
    let toks = p.tokens();
    let mut significant = toks.iter().enumerate().rev().filter(|(_, t)| t.token != Token::Whitespace);
    match (significant.next(), significant.next()) {
        (Some((_, a)), Some((i, b))) if matches!(&a.token, Token::Ident(s) if s.eq_ignore_ascii_case("important")) && b.token == Token::Delim('!') => (i, true),
        _ => (toks.len(), false),
    }
}

/// Comprueba que un valor sin interpretar no contiene tokens que lo invaliden.
fn tokens_are_sane(p: &Parser) -> bool {
    let mut q = p.clone();
    while let Some(t) = q.skip_component() {
        if matches!(t, Token::BadString | Token::BadUrl | Token::ParenClose | Token::SquareClose | Token::CurlyClose | Token::Delim('!')) {
            return false;
        }
    }
    !p.tokens().iter().any(|t| matches!(t.token, Token::BadString | Token::BadUrl))
}

/// Interpreta una declaracion y anade sus longhands a `out`. `false` si no es valida.
#[doc(hidden)] // interno de rsm-css
pub fn parse_declaration(name: &str, value: &Parser, opts: &ParseOptions, out: &mut Vec<Declaration>) -> bool {
    let Some(id) = PropertyId::parse(name) else { return false };
    let (keep, important) = split_important(value);
    let mut p = value.clone();
    p.truncate(value.pos() + keep);
    let text = p.rest();
    let wide = {
        let mut q = p.clone();
        q.ident().and_then(CssWide::from_keyword).filter(|_| q.at_end())
    };
    let (has_vars, deps) = references(p.tokens());
    let raw = |shorthand, deps: Vec<Box<str>>| {
        Value::Raw(Rc::new(RawValue { text: text.into(), has_vars, shorthand, deps: deps.into(), base: opts.base.clone(), quirks: opts.quirks }))
    };
    let mut push = |id: LonghandId, value: Value| {
        out.push(Declaration { id: DeclId::Longhand(id), value, important });
    };
    match id {
        PropertyId::Custom(name) => {
            if !tokens_are_sane(&p) {
                return false;
            }
            let value = wide.map_or_else(|| raw(None, deps), Value::Wide);
            out.push(Declaration { id: DeclId::Custom(name), value, important });
        }
        _ if wide.is_some() || has_vars => {
            if wide.is_none() && !tokens_are_sane(&p) {
                return false;
            }
            let shorthand = match id {
                PropertyId::Shorthand(s) => Some(s),
                _ => None,
            };
            // Las variables que usa sirven para no recalcularla cuando cambian otras.
            let value = wide.map_or_else(|| raw(shorthand, deps), Value::Wide);
            for l in id.longhands() {
                push(l, value.clone());
            }
        }
        PropertyId::Longhand(l) => {
            let cx = Ctx::parse_time(opts.quirks, opts.base.as_ref());
            let Some(v) = parse_value(l, &mut p, &cx).filter(|_| p.at_end()) else {
                return false;
            };
            push(l, if cx.take_dependent() { raw(None, Vec::new()) } else { Value::Parsed(v) });
        }
        PropertyId::Shorthand(s) => {
            let cx = Ctx::parse_time(opts.quirks, opts.base.as_ref());
            let Some(expanded) = shorthand::parse(s, &mut p, &cx) else { return false };
            if cx.take_dependent() {
                let value = raw(Some(s), Vec::new());
                for l in s.longhands() {
                    push(*l, value.clone());
                }
            } else {
                for (l, v) in expanded {
                    push(l, Value::Parsed(v));
                }
            }
        }
    }
    true
}

impl Value {
    pub fn write(&self, out: &mut String) {
        match self {
            Self::Wide(k) => out.push_str(k.as_str()),
            Self::Parsed(v) => v.write(out),
            // La longhand de un shorthand pendiente no tiene texto propio.
            // Un color del sistema se guarda sin resolver, y se lee en minusculas.
            Self::Raw(r) if r.shorthand.is_none() => out.push_str(system_keyword(&r.text).unwrap_or(&r.text)),
            Self::Raw(_) => {}
        }
    }
}

impl Declaration {
    pub fn name(&self) -> Rc<str> {
        match &self.id {
            DeclId::Longhand(l) => l.name().into(),
            DeclId::Custom(n) => n.clone(),
        }
    }
}

/// Lista de declaraciones sin propiedades repetidas, en orden de aparicion.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeclarationBlock {
    decls: Vec<Declaration>,
}

impl DeclarationBlock {
    /// Interpreta el contenido de un atributo `style` o el cuerpo de una regla sin anidar.
    pub fn parse(text: &str, opts: &ParseOptions) -> Self {
        let src = crate::token::preprocess(text);
        let toks = tokenize(&src);
        let mut p = Parser::new(&src, &toks);
        let mut decls = Vec::new();
        parse_declarations_only(&mut p, opts, &mut decls);
        Self::from_declarations(decls)
    }

    /// Elimina repeticiones: gana la ultima, salvo que una anterior sea `!important` y ella no.
    #[doc(hidden)] // interno de rsm-css
    pub fn from_declarations(decls: Vec<Declaration>) -> Self {
        let mut index: HashMap<DeclId, usize> = HashMap::with_capacity(decls.len());
        let mut slots: Vec<Option<Declaration>> = Vec::with_capacity(decls.len());
        for d in decls {
            if let Some(&i) = index.get(&d.id) {
                let old_important = slots[i].as_ref().is_some_and(|o| o.important);
                if old_important && !d.important {
                    continue;
                }
                slots[i] = None;
            }
            index.insert(d.id.clone(), slots.len());
            slots.push(Some(d));
        }
        Self { decls: slots.into_iter().flatten().collect() }
    }

    pub fn declarations(&self) -> &[Declaration] {
        &self.decls
    }

    pub fn len(&self) -> usize {
        self.decls.len()
    }

    pub fn is_empty(&self) -> bool {
        self.decls.is_empty()
    }

    /// Nombre de la declaracion `i`, como `CSSStyleDeclaration.item()`.
    pub fn item(&self, i: usize) -> Option<Rc<str>> {
        self.decls.get(i).map(Declaration::name)
    }

    fn find(&self, id: &DeclId) -> Option<&Declaration> {
        self.decls.iter().find(|d| d.id == *id)
    }

    /// Declaraciones de las longhands de un shorthand, si estan todas y con igual prioridad.
    fn shorthand_parts(&self, sh: ShorthandId) -> Option<Vec<&Declaration>> {
        let ids = PropertyId::Shorthand(sh).longhands();
        let parts: Vec<&Declaration> = ids.iter().map(|l| self.find(&DeclId::Longhand(*l))).collect::<Option<_>>()?;
        let important = parts.first()?.important;
        parts.iter().all(|d| d.important == important).then_some(parts)
    }

    fn shorthand_value(&self, sh: ShorthandId) -> Option<String> {
        let _specified = Specified::begin();
        let parts = self.shorthand_parts(sh)?;
        let first = &parts[0].value;
        match first {
            Value::Wide(k) => parts.iter().all(|d| d.value == *first).then(|| k.as_str().into()),
            Value::Raw(r) => {
                let same = |d: &&Declaration| matches!(&d.value, Value::Raw(o) if Rc::ptr_eq(o, r));
                (r.shorthand == Some(sh) && parts.iter().all(same)).then(|| r.text.to_string())
            }
            Value::Parsed(_) => shorthand::serialize(sh, &|l| match &self.find(&DeclId::Longhand(l))?.value {
                Value::Parsed(v) => Some(v.clone()),
                _ => None,
            }),
        }
    }

    /// `getPropertyValue()`: cadena vacia si la propiedad no esta declarada.
    pub fn property_value(&self, name: &str) -> String {
        let _specified = Specified::begin();
        let mut out = String::new();
        match PropertyId::parse(name) {
            Some(PropertyId::Shorthand(s)) => return self.shorthand_value(s).unwrap_or_default(),
            Some(PropertyId::Longhand(l)) => {
                if let Some(d) = self.find(&DeclId::Longhand(l)) {
                    d.value.write(&mut out);
                }
            }
            Some(PropertyId::Custom(n)) => {
                if let Some(d) = self.find(&DeclId::Custom(n)) {
                    d.value.write(&mut out);
                }
            }
            None => {}
        }
        out
    }

    /// `getPropertyPriority()`.
    pub fn property_is_important(&self, name: &str) -> bool {
        match PropertyId::parse(name) {
            Some(PropertyId::Shorthand(s)) => self.shorthand_parts(s).is_some_and(|p| p[0].important),
            Some(PropertyId::Longhand(l)) => self.find(&DeclId::Longhand(l)).is_some_and(|d| d.important),
            Some(PropertyId::Custom(n)) => self.find(&DeclId::Custom(n)).is_some_and(|d| d.important),
            None => false,
        }
    }

    /// `setProperty()`: un valor vacio elimina la propiedad. Devuelve si el bloque cambio.
    /// Una declaracion que ya estaba se cambia en su sitio: los scripts recorren `style[i]`
    /// cambiando cada una (por ejemplo, para hacerlas todas importantes).
    pub fn set_property(&mut self, name: &str, value: &str, important: bool, opts: &ParseOptions) -> bool {
        if value.trim().is_empty() {
            return self.remove_property(name).is_some();
        }
        let src = crate::token::preprocess(value);
        let toks = tokenize(&src);
        let p = Parser::new(&src, &toks);
        // El valor no puede traer su propio `!important`.
        if split_important(&p).1 {
            return false;
        }
        let mut new = Vec::new();
        if !parse_declaration(name, &p, opts, &mut new) {
            return false;
        }
        for d in &mut new {
            d.important = important;
        }
        for d in new {
            match self.decls.iter().position(|old| old.id == d.id) {
                Some(i) if !self.decls[i + 1..].iter().any(|later| rivals(&later.id, &d.id)) => self.decls[i] = d,
                // Detras hay una logica que compite con esta fisica (o al reves): para que
                // gane la recien puesta tiene que ir al final, como en Chrome.
                Some(i) => {
                    self.decls.remove(i);
                    self.decls.push(d);
                }
                None => self.decls.push(d),
            }
        }
        true
    }

    /// `removeProperty()`: devuelve el valor que tenia, o `None` si no estaba.
    pub fn remove_property(&mut self, name: &str) -> Option<String> {
        let id = PropertyId::parse(name)?;
        let old = self.property_value(name);
        let before = self.decls.len();
        match &id {
            PropertyId::Custom(n) => self.decls.retain(|d| d.id != DeclId::Custom(n.clone())),
            _ => {
                let ids = id.longhands();
                self.decls.retain(|d| !matches!(&d.id, DeclId::Longhand(l) if ids.contains(l)));
            }
        }
        (self.decls.len() != before).then_some(old)
    }

    /// `cssText`: agrupa en shorthands las longhands que pueden expresarse juntas.
    pub fn css_text(&self) -> String {
        self.css_text_checked().0
    }

    /// [`Self::css_text`], y si al analizar ese texto salen las mismas declaraciones en el mismo
    /// orden: no se omitio ninguna y ninguna abreviatura las junto en otro sitio.
    pub fn css_text_checked(&self) -> (String, bool) {
        let _specified = Specified::begin();
        thread_local! {
            static CONTAINING: HashMap<LonghandId, Vec<ShorthandId>> = {
                let mut all: Vec<ShorthandId> =
                    ShorthandId::ALL.iter().copied().filter(|s| *s != ShorthandId::All).collect();
                all.sort_by_key(|s| std::cmp::Reverse(s.longhands().len()));
                let mut map: HashMap<LonghandId, Vec<ShorthandId>> = HashMap::new();
                for s in all {
                    for l in s.longhands() {
                        map.entry(*l).or_default().push(s);
                    }
                }
                map
            };
        }
        let mut out = String::new();
        let mut done: Vec<LonghandId> = Vec::new();
        // `all`: todas sus longhands con la misma palabra clave y prioridad.
        let wide = |d: &Declaration| match (&d.id, &d.value) {
            (DeclId::Longhand(l), Value::Wide(k)) => Some((*l, *k, d.important)),
            _ => None,
        };
        let all = self.decls.iter().find_map(wide).filter(|(_, k, important)| {
            // Contarlas recorre todas las propiedades: solo si hay alguna que podria ser de `all`.
            let all_count = all_longhands().count();
            let same = |d: &&Declaration| wide(d).is_some_and(|w| w.1 == *k && w.2 == *important);
            self.decls.len() >= all_count && self.decls.iter().filter(same).count() == all_count
        });
        // Cuantas declaraciones van escritas en su orden, y si siguen todas en el.
        let (mut at, mut ordered) = (0, all.is_none());
        if let Some((_, k, important)) = all {
            out.push_str(&format!("all: {}{};", k.as_str(), if important { " !important" } else { "" }));
            done.extend(self.decls.iter().filter_map(wide).filter(|w| w.1 == k).map(|w| w.0));
        }
        // Cada declaracion es `open`, su valor y `close`.
        let open = |out: &mut String, name: &str| {
            if !out.is_empty() {
                out.push(' ');
            }
            if name.starts_with("--") {
                write_ident(name, out)
            } else {
                out.push_str(name)
            }
            out.push_str(": ");
        };
        let close = |out: &mut String, important: bool| out.push_str(if important { " !important;" } else { ";" });
        for (i, d) in self.decls.iter().enumerate() {
            let l = match &d.id {
                DeclId::Custom(n) => {
                    ordered &= i == at;
                    at += 1;
                    open(&mut out, n);
                    d.value.write(&mut out);
                    close(&mut out, d.important);
                    continue;
                }
                DeclId::Longhand(l) => *l,
            };
            if done.contains(&l) {
                continue;
            }
            let group = CONTAINING.with(|c| {
                c.get(&l)?.iter().find_map(|s| {
                    // Con menos declaraciones que longhands tiene, alguna le falta.
                    if s.longhands().len() > self.decls.len() {
                        return None;
                    }
                    let v = self.shorthand_value(*s).filter(|v| !v.is_empty())?;
                    Some((*s, v))
                })
            });
            match group {
                Some((s, v)) => {
                    let parts = s.longhands();
                    ordered &= self
                        .decls
                        .get(at..at + parts.len())
                        .is_some_and(|next| next.iter().zip(parts).all(|(n, p)| n.id == DeclId::Longhand(*p) && n.important == d.important));
                    at += parts.len();
                    open(&mut out, s.name());
                    out.push_str(&v);
                    close(&mut out, d.important);
                    done.extend_from_slice(s.longhands());
                }
                None => {
                    let before = out.len();
                    open(&mut out, l.name());
                    let start = out.len();
                    d.value.write(&mut out);
                    let empty = out.len() == start;
                    ordered &= i == at && !empty;
                    at += 1;
                    if empty {
                        // Sin valor no se escribe la declaracion.
                        out.truncate(before);
                    } else {
                        close(&mut out, d.important);
                    }
                }
            }
        }
        ordered &= at == self.decls.len();
        (out, ordered)
    }
}

/// Si una es logica, la otra fisica y pueden referirse a lo mismo segun el modo de escritura.
fn rivals(a: &DeclId, b: &DeclId) -> bool {
    let (DeclId::Longhand(a), DeclId::Longhand(b)) = (a, b) else { return false };
    let (logical, physical) = match (a.logical(), b.logical()) {
        (Some(l), None) => (l, *b),
        (None, Some(l)) => (l, *a),
        _ => return false,
    };
    let (base, kind) = logical;
    let group = if matches!(kind, Logical::Axis(_)) { 2 } else { 4 };
    (base.index()..base.index() + group).contains(&physical.index())
}

/// Lee solo declaraciones, saltando cualquier otra cosa hasta el siguiente `;`.
// Interno de rsm-css: lo usa el analizador de hojas.
#[doc(hidden)]
pub fn parse_declarations_only(p: &mut Parser, opts: &ParseOptions, out: &mut Vec<Declaration>) {
    for (name, value) in descriptors(p) {
        parse_declaration(name, &value, opts, out);
    }
}

/// Pares `nombre: valor` de un bloque, sin interpretar el valor.
// Interno de rsm-css: lo usa el analizador de hojas.
#[doc(hidden)]
pub fn descriptors<'t>(p: &mut Parser<'t>) -> Vec<(&'t str, Parser<'t>)> {
    let mut out = Vec::new();
    while !p.at_end() {
        let mut item = p.until(|t| *t == Token::Semicolon);
        p.next();
        if let Some(name) = item.ident()
            && item.colon()
        {
            out.push((name, item));
        }
    }
    out
}
