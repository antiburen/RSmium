//! Hojas de estilo: reglas, analisis con recuperacion de errores y anidamiento, y CSSOM.

use crate::context::Ctx;
use crate::declaration::{Declaration, DeclarationBlock, ParseOptions, descriptors, parse_declaration, parse_declarations_only};
use crate::limits::*;
use crate::media::{ContainerCondition, MediaList};
use crate::parser::Parser;
use crate::registered::{Registration, Syntax};
use crate::selector::{SelectorList, SelectorParser};
use crate::supports::condition;
use crate::token::{Token, close_open_constructs, preprocess, tokenize};
use crate::util::{lower, write_ident, write_string};
use crate::values::{CssValue, FontStretch, FontStyle, FontWeight, UrlRef};
use rsm_dom::Namespace;
use std::rc::Rc;

/// Nombre de capa con sus segmentos (`a.b.c`).
pub type LayerName = Vec<Box<str>>;

#[derive(Clone, Debug, PartialEq)]
pub enum CssRule {
    Style(StyleRule),
    /// Declaraciones sueltas dentro de una regla anidada, tras otras reglas o dentro de un
    /// grupo condicional. Se aplican a los mismos elementos que la regla que las contiene.
    NestedDeclarations(Rc<DeclarationBlock>),
    Media {
        media: MediaList,
        rules: Vec<CssRule>,
    },
    Supports {
        condition: Box<str>,
        enabled: bool,
        rules: Vec<CssRule>,
    },
    /// Bloque `@layer`; sin nombre, la capa es anonima.
    Layer {
        name: Option<LayerName>,
        rules: Vec<CssRule>,
    },
    /// `@layer a, b;`: solo fija el orden.
    LayerStatement(Vec<LayerName>),
    Container {
        condition: Rc<ContainerCondition>,
        rules: Vec<CssRule>,
    },
    Scope(ScopeRule),
    /// `@starting-style`: sus reglas de estilo solo cuentan para el estilo de partida de las
    /// transiciones de un elemento que no tenia ninguno.
    StartingStyle {
        rules: Vec<CssRule>,
    },
    Import(ImportRule),
    Namespace {
        prefix: Box<str>,
        url: Box<str>,
    },
    FontFace(Rc<FontFaceRule>),
    Property(Rc<PropertyRule>),
    Keyframes(Rc<KeyframesRule>),
    Page {
        selector: Box<str>,
        block: Rc<DeclarationBlock>,
    },
    /// Regla no soportada: se conserva su texto y no tiene efecto.
    Unknown {
        name: Box<str>,
        prelude: Box<str>,
        block: Option<Box<str>>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct StyleRule {
    pub selectors: SelectorList,
    pub block: Rc<DeclarationBlock>,
    /// Reglas anidadas.
    pub rules: Vec<CssRule>,
}

/// `@scope (<inicio>) to (<fin>)`.
#[derive(Clone, Debug, PartialEq)]
pub struct ScopeRule {
    /// `None`: la raiz es el padre del elemento que trae la hoja.
    pub start: Option<SelectorList>,
    /// Los limites, relativos a la raiz.
    pub end: Option<SelectorList>,
    pub rules: Vec<CssRule>,
}

/// Donde se escribe una regla o un selector: decide como se lee lo relativo.
#[derive(Clone, Copy)]
pub enum RuleContext<'a> {
    /// En la propia hoja.
    Sheet,
    /// En un grupo de primer nivel.
    Group,
    /// Anidada en la regla de estilo de estos selectores (o en un grupo dentro de ella).
    Nested(&'a SelectorList),
    /// En un `@scope`, sin regla de estilo en medio; `direct`, no dentro de otro grupo.
    Scope { direct: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImportRule {
    pub url: UrlRef,
    /// `Some(None)` es `layer` sin nombre (capa anonima).
    pub layer: Option<Option<LayerName>>,
    /// Resultado de `supports()`, si lo hay.
    pub supports: Option<bool>,
    /// Lo escrito dentro de `supports()`.
    pub supports_text: Option<Box<str>>,
    pub media: MediaList,
    /// Hoja importada. La carga el integrador y la entrega con
    /// [`StyleSheet::resolve_import`].
    pub sheet: Option<Rc<StyleSheet>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FontSource {
    Url { url: UrlRef, format: Option<Box<str>> },
    Local(Rc<str>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FontDisplay {
    #[default]
    Auto,
    Block,
    Swap,
    Fallback,
    Optional,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FontFaceRule {
    pub family: Rc<str>,
    pub sources: Vec<FontSource>,
    /// Rango de pesos que cubre.
    pub weight: (f32, f32),
    pub style: FontStyle,
    /// Rango de anchuras, en porcentaje.
    pub stretch: (f32, f32),
    /// Rangos de puntos de codigo, ambos extremos incluidos. Vacio: todos.
    pub unicode_range: Vec<(u32, u32)>,
    pub display: FontDisplay,
    /// Descriptores tal como se escribieron.
    pub descriptors: Vec<(Box<str>, Box<str>)>,
}

/// Una regla `@property` valida.
#[derive(Clone, Debug, PartialEq)]
pub struct PropertyRule {
    pub registration: Rc<Registration>,
    /// El descriptor `syntax` tal como se escribio.
    pub syntax: Box<str>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Keyframe {
    /// Posiciones entre 0 y 1.
    pub offsets: Vec<f32>,
    pub block: Rc<DeclarationBlock>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeyframesRule {
    pub name: Rc<str>,
    pub frames: Vec<Keyframe>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct StyleSheet {
    pub rules: Vec<CssRule>,
    pub options: ParseOptions,
    /// Consulta de medios de quien enlaza la hoja (`<link media>`).
    pub media: MediaList,
    pub disabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CssError {
    /// El texto no es una sola regla valida.
    Syntax,
    IndexSize,
    /// La regla no puede ir ahi.
    Hierarchy,
    /// `@namespace` en una hoja que ya tiene otras reglas.
    State,
}

struct SheetParser<'a> {
    opts: &'a ParseOptions,
    namespaces: Vec<(Box<str>, Option<Namespace>)>,
    depth: usize,
    /// Aun se admiten `@import` (solo antes de cualquier otra regla).
    imports_allowed: bool,
    namespaces_allowed: bool,
    /// Se lee un `@scope` sin regla de estilo en medio.
    in_scope: bool,
}

fn namespace_of(url: &str) -> Option<Namespace> {
    match url {
        "http://www.w3.org/1999/xhtml" => Some(Namespace::Html),
        "http://www.w3.org/2000/svg" => Some(Namespace::Svg),
        "http://www.w3.org/1998/Math/MathML" => Some(Namespace::MathMl),
        _ => None,
    }
}

fn layer_name(p: &mut Parser) -> Option<LayerName> {
    let mut name: LayerName = vec![p.ident()?.into()];
    // Los segmentos van pegados: `a.b`, sin espacios.
    while p.peek_raw() == Some(&Token::Delim('.')) {
        p.next_raw();
        match p.next_raw()? {
            Token::Ident(i) => name.push((&**i).into()),
            _ => return None,
        }
    }
    let reserved = |s: &str| ["initial", "inherit", "unset", "revert", "revert-layer", "default"].iter().any(|k| s.eq_ignore_ascii_case(k));
    (!name.iter().any(|s| reserved(s))).then_some(name)
}

impl SheetParser<'_> {
    /// Lista de reglas donde no caben declaraciones: nivel superior o un grupo fuera de una
    /// regla de estilo.
    fn rule_list(&mut self, p: &mut Parser, top: bool) -> Vec<CssRule> {
        let mut rules = Vec::new();
        loop {
            match p.peek() {
                None => break,
                Some(Token::Cdo | Token::Cdc) if top => {
                    p.next();
                }
                Some(Token::AtKeyword(name)) => {
                    p.next();
                    if let Some(r) = self.at_rule(name, p, None, false) {
                        rules.push(r);
                    }
                }
                Some(_) => {
                    let mut prelude = p.until(|t| *t == Token::CurlyOpen);
                    if p.next() != Some(&Token::CurlyOpen) {
                        break;
                    }
                    let mut block = p.nested();
                    self.imports_allowed = false;
                    self.namespaces_allowed = false;
                    if let Some(r) = self.style_rule(&mut prelude, &mut block, None, false) {
                        rules.push(r);
                    }
                }
            }
        }
        rules
    }

    fn style_rule(&mut self, prelude: &mut Parser, block: &mut Parser, parent: Option<&SelectorList>, nested: bool) -> Option<CssRule> {
        if self.depth >= MAX_RULE_DEPTH {
            return None;
        }
        let in_scope = self.in_scope;
        let mut sp = SelectorParser::new(parent, nested);
        sp.namespaces = &self.namespaces;
        sp.scoped = in_scope;
        let selectors = sp.parse_list(prelude)?;
        self.depth += 1;
        // Lo anidado en una regla es relativo a ella, no al alcance.
        self.in_scope = false;
        let (decls, rules) = self.block_contents(block, Some(&selectors));
        self.in_scope = in_scope;
        self.depth -= 1;
        let block = Rc::new(DeclarationBlock::from_declarations(decls));
        Some(CssRule::Style(StyleRule { selectors, block, rules }))
    }

    /// Contenido de una regla de estilo o de un grupo anidado en ella: declaraciones y reglas
    /// mezcladas. Devuelve las declaraciones iniciales y las reglas; las declaraciones que
    /// siguen a una regla van dentro de la lista, como `NestedDeclarations`.
    fn block_contents(&mut self, p: &mut Parser, parent: Option<&SelectorList>) -> (Vec<Declaration>, Vec<CssRule>) {
        let mut leading = Vec::new();
        let mut rules: Vec<CssRule> = Vec::new();
        let mut pending: Vec<Declaration> = Vec::new();
        let flush = |pending: &mut Vec<Declaration>, rules: &mut Vec<CssRule>| {
            if !pending.is_empty() {
                let block = DeclarationBlock::from_declarations(std::mem::take(pending));
                rules.push(CssRule::NestedDeclarations(block.into()));
            }
        };
        loop {
            match p.peek() {
                None => break,
                Some(Token::Semicolon) => {
                    p.next();
                }
                Some(Token::AtKeyword(name)) => {
                    p.next();
                    if let Some(r) = self.at_rule(name, p, parent, !self.in_scope) {
                        flush(&mut pending, &mut rules);
                        rules.push(r);
                    }
                }
                Some(first) => {
                    let start = p.clone();
                    if let Token::Ident(name) = first {
                        p.next();
                        if p.colon() {
                            let value = p.until(|t| *t == Token::Semicolon);
                            let target = if rules.is_empty() { &mut leading } else { &mut pending };
                            if parse_declaration(name, &value, self.opts, target) {
                                continue;
                            }
                        }
                        *p = start;
                    }
                    // No es una declaracion valida: se intenta como regla anidada.
                    let mut prelude = p.until(|t| matches!(t, Token::CurlyOpen | Token::Semicolon));
                    if p.next() != Some(&Token::CurlyOpen) {
                        continue;
                    }
                    let mut block = p.nested();
                    if let Some(r) = self.style_rule(&mut prelude, &mut block, parent, true) {
                        flush(&mut pending, &mut rules);
                        rules.push(r);
                    }
                }
            }
        }
        flush(&mut pending, &mut rules);
        (leading, rules)
    }

    /// Contenido de un grupo condicional, este o no dentro de una regla de estilo.
    fn group(&mut self, block: &mut Parser, parent: Option<&SelectorList>, in_style: bool) -> Vec<CssRule> {
        if self.depth >= MAX_RULE_DEPTH {
            return Vec::new();
        }
        self.depth += 1;
        let rules = if self.in_scope {
            // Las declaraciones sueltas solo valen directamente en `@scope`, no en sus grupos.
            let mut rules = self.block_contents(block, parent).1;
            rules.retain(|r| !matches!(r, CssRule::NestedDeclarations(_)));
            rules
        } else if in_style {
            let (decls, mut rules) = self.block_contents(block, parent);
            if !decls.is_empty() {
                let block = DeclarationBlock::from_declarations(decls);
                rules.insert(0, CssRule::NestedDeclarations(block.into()));
            }
            rules
        } else {
            self.rule_list(block, false)
        };
        self.depth -= 1;
        rules
    }

    /// Lista de selectores de un `@scope`: sin tolerancia ni pseudoelementos.
    fn scope_list(&mut self, p: &mut Parser, parent: Option<&SelectorList>, nested: bool, scoped: bool) -> Option<SelectorList> {
        let mut sp = SelectorParser::new(parent, nested);
        sp.namespaces = &self.namespaces;
        sp.scoped = scoped;
        sp.parse_list(p).filter(|l| l.0.iter().all(|s| s.pseudo_element.is_none()))
    }

    /// `@scope`: su preludio y su bloque.
    fn scope_rule(&mut self, pre: &mut Parser, block: &mut Parser, parent: Option<&SelectorList>, in_style: bool) -> Option<CssRule> {
        let anchor = SelectorList::scope_anchor();
        let start = match pre.parens() {
            // En una regla de estilo, relativo a ella; en otro `@scope`, a su raiz.
            Some(mut inner) if in_style => Some(self.scope_list(&mut inner, parent, true, false)?),
            Some(mut inner) if self.in_scope => Some(self.scope_list(&mut inner, Some(&anchor), true, true)?),
            Some(mut inner) => Some(self.scope_list(&mut inner, None, false, false)?),
            None => None,
        };
        let end = if pre.keyword("to") { Some(self.scope_list(&mut pre.parens()?, Some(&anchor), true, true)?) } else { None };
        pre.finish()?;
        if self.depth >= MAX_RULE_DEPTH {
            return None;
        }
        self.depth += 1;
        let in_scope = std::mem::replace(&mut self.in_scope, true);
        let rules = self.scope_body(block, &anchor);
        self.in_scope = in_scope;
        self.depth -= 1;
        Some(CssRule::Scope(ScopeRule { start, end, rules }))
    }

    /// Reglas y declaraciones sueltas directamente en un `@scope`.
    fn scope_body(&mut self, p: &mut Parser, anchor: &SelectorList) -> Vec<CssRule> {
        let (decls, mut rules) = self.block_contents(p, Some(anchor));
        if !decls.is_empty() {
            rules.insert(0, CssRule::NestedDeclarations(DeclarationBlock::from_declarations(decls).into()));
        }
        rules
    }

    fn at_rule(&mut self, name: &str, p: &mut Parser, parent: Option<&SelectorList>, in_style: bool) -> Option<CssRule> {
        let name = lower(name);
        let mut prelude = p.until(|t| matches!(t, Token::CurlyOpen | Token::Semicolon));
        let mut block = match p.next() {
            Some(Token::CurlyOpen) => Some(p.nested()),
            _ => None,
        };
        let (imports, namespaces) = (self.imports_allowed, self.namespaces_allowed);
        // Solo `@charset`, `@import` y `@layer a;` pueden preceder a un `@import`.
        let statement_layer = &*name == "layer" && block.is_none();
        if !matches!(&*name, "charset" | "import") && !statement_layer {
            self.imports_allowed = false;
            if &*name != "namespace" {
                self.namespaces_allowed = false;
            }
        }
        let prelude_text: Box<str> = prelude.rest().into();
        let pre = &mut prelude;
        match (&*name, block.as_mut()) {
            ("charset", _) => None,
            ("import", None) if imports && !in_style => {
                let url = match pre.next()? {
                    Token::Url(u) | Token::Str(u) => UrlRef { url: (&**u).into(), base: self.opts.base.clone() },
                    Token::Function(f) if f.eq_ignore_ascii_case("url") => {
                        let mut inner = pre.nested();
                        UrlRef { url: inner.string()?.into(), base: self.opts.base.clone() }
                    }
                    _ => return None,
                };
                let layer = if pre.keyword("layer") {
                    Some(None)
                } else if let Some(mut f) = pre.function("layer") {
                    let n = layer_name(&mut f)?;
                    f.finish()?;
                    Some(Some(n))
                } else {
                    None
                };
                let (supports, supports_text) = match pre.function("supports") {
                    Some(mut f) => {
                        let text: Box<str> = f.rest().trim().into();
                        // Admite una condicion o una declaracion suelta.
                        let mut decl = f.clone();
                        let direct = decl.ident().filter(|_| decl.colon()).map(|n| parse_declaration(n, &decl, self.opts, &mut Vec::new()));
                        (Some(direct.or_else(|| condition(&mut f, self.opts)).unwrap_or(false)), Some(text))
                    }
                    None => (None, None),
                };
                let media = MediaList::parse(pre);
                Some(CssRule::Import(ImportRule { url, layer, supports, supports_text, media, sheet: None }))
            }
            ("namespace", None) if namespaces && !in_style => {
                let prefix: Box<str> = pre.ident().unwrap_or("").into();
                let url: Box<str> = match pre.next()? {
                    Token::Url(u) | Token::Str(u) => (&**u).into(),
                    Token::Function(f) if f.eq_ignore_ascii_case("url") => pre.nested().string()?.into(),
                    _ => return None,
                };
                pre.finish()?;
                if self.namespaces.len() >= MAX_NAMESPACES {
                    return None;
                }
                self.namespaces.retain(|n| n.0 != prefix);
                self.namespaces.push((prefix.clone(), namespace_of(&url)));
                Some(CssRule::Namespace { prefix, url })
            }
            ("media", Some(b)) => {
                let media = MediaList::parse(pre);
                Some(CssRule::Media { media, rules: self.group(b, parent, in_style) })
            }
            ("supports", Some(b)) => {
                let enabled = condition(pre, self.opts).unwrap_or(false);
                let rules = self.group(b, parent, in_style);
                Some(CssRule::Supports { condition: prelude_text, enabled, rules })
            }
            ("starting-style", Some(b)) => {
                pre.finish()?;
                Some(CssRule::StartingStyle { rules: self.group(b, parent, in_style) })
            }
            ("container", Some(b)) => {
                let condition = ContainerCondition::parse(pre)?.into();
                Some(CssRule::Container { condition, rules: self.group(b, parent, in_style) })
            }
            ("layer", Some(b)) => {
                let name = if pre.at_end() { None } else { Some(layer_name(pre)?) };
                pre.finish()?;
                Some(CssRule::Layer { name, rules: self.group(b, parent, in_style) })
            }
            ("layer", None) if !in_style => {
                let names = pre.comma_list(layer_name)?;
                pre.finish()?;
                Some(CssRule::LayerStatement(names))
            }
            ("scope", Some(b)) => self.scope_rule(pre, b, parent, in_style),
            ("scope", None) => None,
            ("font-face", Some(b)) if !in_style => Some(CssRule::FontFace(font_face(b, self.opts).into())),
            ("property", Some(b)) if !in_style => property_rule(pre, b, self.opts).map(|r| CssRule::Property(r.into())),
            ("keyframes" | "-webkit-keyframes", Some(b)) if !in_style => {
                let name: Rc<str> = match pre.next()? {
                    Token::Ident(i) if !i.eq_ignore_ascii_case("none") => (&**i).into(),
                    Token::Str(s) => (&**s).into(),
                    _ => return None,
                };
                pre.finish()?;
                Some(CssRule::Keyframes(KeyframesRule { name, frames: self.keyframes(b) }.into()))
            }
            ("page", Some(b)) if !in_style => {
                let mut decls = Vec::new();
                parse_declarations_only(b, self.opts, &mut decls);
                let block = DeclarationBlock::from_declarations(decls).into();
                Some(CssRule::Page { selector: prelude_text, block })
            }
            // Dentro de una regla de estilo solo se conservan los grupos condicionales.
            _ if in_style => None,
            (_, b) => Some(CssRule::Unknown { name: (&*name).into(), prelude: prelude_text, block: b.map(|b| b.rest().into()) }),
        }
    }

    fn keyframes(&mut self, p: &mut Parser) -> Vec<Keyframe> {
        let mut frames = Vec::new();
        while !p.at_end() {
            let mut prelude = p.until(|t| *t == Token::CurlyOpen);
            if p.next() != Some(&Token::CurlyOpen) {
                break;
            }
            let mut block = p.nested();
            let Some(offsets) = keyframe_offsets(&mut prelude) else { continue };
            let mut decls = Vec::new();
            parse_declarations_only(&mut block, self.opts, &mut decls);
            // `!important` no vale dentro de un fotograma.
            decls.retain(|d| !d.important);
            let block = DeclarationBlock::from_declarations(decls).into();
            frames.push(Keyframe { offsets, block });
        }
        frames
    }
}

/// Posiciones de un fotograma: `from`, `to` o porcentajes, separados por comas.
fn keyframe_offsets(p: &mut Parser) -> Option<Vec<f32>> {
    let offsets = p.comma_list(|p| match p.next()? {
        Token::Ident(i) if i.eq_ignore_ascii_case("from") => Some(0.0),
        Token::Ident(i) if i.eq_ignore_ascii_case("to") => Some(1.0),
        Token::Percentage(v) if (0.0..=100.0).contains(v) => Some(v / 100.0),
        _ => None,
    });
    offsets.filter(|_| p.at_end())
}

/// `keyText`, `findRule()` y `deleteRule()` de `@keyframes`.
pub fn parse_keyframe_selector(text: &str) -> Option<Vec<f32>> {
    let src = preprocess(text);
    let toks = tokenize(&src);
    keyframe_offsets(&mut Parser::new(&src, &toks))
}

fn unicode_range(text: &str) -> Option<Vec<(u32, u32)>> {
    text.split(',')
        .map(|part| {
            let part = part.trim().to_ascii_lowercase();
            let body = part.strip_prefix("u+")?;
            let hex = |s: &str| u32::from_str_radix(s, 16).ok().filter(|_| s.len() <= 6);
            let (a, b) = match body.split_once('-') {
                Some((a, b)) => (hex(a)?, hex(b)?),
                None if body.contains('?') => (hex(&body.replace('?', "0"))?, hex(&body.replace('?', "f"))?),
                None => (hex(body)?, hex(body)?),
            };
            (a <= b && b <= 0x10ffff).then_some((a, b))
        })
        .collect()
}

/// Los descriptores invalidos se ignoran; sin los obligatorios, o con un inicial que no sigue la
/// sintaxis, no hay regla.
fn property_rule(prelude: &mut Parser, block: &mut Parser, opts: &ParseOptions) -> Option<PropertyRule> {
    let name = prelude.ident()?;
    prelude.finish()?;
    let (mut syntax, mut inherits, mut initial) = (None, None, None);
    for (descriptor, mut v) in descriptors(block) {
        match &*lower(descriptor) {
            "syntax" => {
                if let Some(s) = v.string().filter(|s| v.at_end() && Syntax::parse(s).is_some()) {
                    syntax = Some(s);
                }
            }
            "inherits" => {
                let value = v.ident().filter(|_| v.at_end());
                match value.map(lower).as_deref() {
                    Some("true") => inherits = Some(true),
                    Some("false") => inherits = Some(false),
                    _ => {}
                }
            }
            "initial-value" => {
                let text = v.rest();
                if !text.contains('!') {
                    initial = Some(text);
                }
            }
            _ => {}
        }
    }
    let registration = Registration::new(name, syntax?, inherits?, initial, opts.base.as_ref()).ok()?;
    Some(PropertyRule { registration: registration.into(), syntax: syntax?.into() })
}

fn font_face(p: &mut Parser, opts: &ParseOptions) -> FontFaceRule {
    let cx = Ctx::parse_time(false, opts.base.as_ref());
    let mut face = FontFaceRule {
        family: "".into(),
        sources: Vec::new(),
        weight: (400.0, 400.0),
        style: FontStyle::Normal,
        stretch: (100.0, 100.0),
        unicode_range: Vec::new(),
        display: FontDisplay::Auto,
        descriptors: Vec::new(),
    };
    fn range<T>(p: &mut Parser, mut one: impl FnMut(&mut Parser) -> Option<T>) -> Option<(T, T)>
    where
        T: Copy + PartialOrd,
    {
        let a = one(p)?;
        let b = one(p).unwrap_or(a);
        p.finish()?;
        Some(if a <= b { (a, b) } else { (b, a) })
    }
    for (name, mut v) in descriptors(p) {
        let text: Box<str> = v.rest().into();
        let name = lower(name);
        let ok = match &*name {
            "font-family" => {
                let fam = match v.string() {
                    Some(s) => Some(s.to_string()),
                    None => {
                        let mut words = Vec::new();
                        while let Some(w) = v.ident() {
                            words.push(w);
                        }
                        (!words.is_empty()).then(|| words.join(" "))
                    }
                };
                fam.filter(|_| v.at_end()).map(|f| face.family = f.into()).is_some()
            }
            "src" => {
                // Las fuentes que no se entienden se descartan una a una.
                let mut sources = Vec::new();
                while !v.at_end() {
                    let mut item = v.until(|t| *t == Token::Comma);
                    v.comma();
                    let src = if let Some(mut f) = item.function("local") {
                        let name = f.string().map(str::to_string).or_else(|| {
                            let mut words = Vec::new();
                            while let Some(w) = f.ident() {
                                words.push(w);
                            }
                            (!words.is_empty()).then(|| words.join(" "))
                        });
                        name.map(|n| FontSource::Local(n.into()))
                    } else if let Some(url) = UrlRef::parse(&mut item, &cx) {
                        let mut format = None;
                        let mut supported = true;
                        while let Some((name, mut f)) = item.any_function() {
                            match &*lower(name) {
                                "format" => {
                                    let fmt = lower(match f.next() {
                                        Some(Token::Str(s) | Token::Ident(s)) => s,
                                        _ => "",
                                    });
                                    supported &= matches!(
                                        &*fmt,
                                        "truetype"
                                            | "opentype"
                                            | "woff"
                                            | "woff2"
                                            | "truetype-variations"
                                            | "opentype-variations"
                                            | "woff-variations"
                                            | "woff2-variations"
                                    );
                                    format = Some((&*fmt).into());
                                }
                                "tech" => {}
                                _ => supported = false,
                            }
                        }
                        (supported && item.at_end()).then_some(FontSource::Url { url, format })
                    } else {
                        None
                    };
                    sources.extend(src);
                }
                face.sources = sources;
                !face.sources.is_empty()
            }
            "font-weight" => {
                if v.keyword("auto") {
                    face.weight = (1.0, 1000.0);
                    true
                } else {
                    range(&mut v, |p| FontWeight::parse(p, &cx).map(|w| w.0)).map(|r| face.weight = r).is_some()
                }
            }
            "font-stretch" | "font-width" => {
                if v.keyword("auto") {
                    face.stretch = (50.0, 200.0);
                    true
                } else {
                    range(&mut v, |p| FontStretch::parse(p, &cx).map(|w| w.0)).map(|r| face.stretch = r).is_some()
                }
            }
            "font-style" => {
                // De un rango `oblique a b` se conserva el primer angulo.
                let style = if v.keyword("auto") { Some(FontStyle::Normal) } else { FontStyle::parse(&mut v, &cx) };
                v.exhaust();
                style.map(|s| face.style = s).is_some()
            }
            "unicode-range" => unicode_range(&text).map(|r| face.unicode_range = r).is_some(),
            "font-display" => {
                let d = match v.ident().map(lower).as_deref() {
                    Some("auto") => Some(FontDisplay::Auto),
                    Some("block") => Some(FontDisplay::Block),
                    Some("swap") => Some(FontDisplay::Swap),
                    Some("fallback") => Some(FontDisplay::Fallback),
                    Some("optional") => Some(FontDisplay::Optional),
                    _ => None,
                };
                d.map(|d| face.display = d).is_some()
            }
            // Descriptores validos que no se interpretan.
            "font-feature-settings"
            | "font-variation-settings"
            | "ascent-override"
            | "descent-override"
            | "line-gap-override"
            | "size-adjust"
            | "font-named-instance"
            | "font-language-override" => true,
            _ => false,
        };
        if ok {
            face.descriptors.retain(|d| *d.0 != *name);
            face.descriptors.push(((&*name).into(), text));
        }
    }
    face
}

impl FontFaceRule {
    /// La regla que definen los descriptores escritos en `text` (`style` de `CSSFontFaceRule`).
    pub fn parse_descriptors(text: &str, options: &ParseOptions) -> Self {
        let src = preprocess(text);
        let toks = tokenize(&src);
        font_face(&mut Parser::new(&src, &toks), options)
    }
}

impl Keyframe {
    /// Un fotograma suelto (`appendRule` de `@keyframes`).
    pub fn parse(text: &str, options: &ParseOptions) -> Option<Keyframe> {
        let src = preprocess(text);
        let toks = tokenize(&src);
        let mut parser = SheetParser { opts: options, namespaces: Vec::new(), depth: 0, imports_allowed: false, namespaces_allowed: false, in_scope: false };
        let mut frames = parser.keyframes(&mut Parser::new(&src, &toks));
        (frames.len() == 1).then(|| frames.remove(0))
    }

    pub fn key_text(&self) -> String {
        let mut out = String::new();
        for (i, o) in self.offsets.iter().enumerate() {
            out.push_str(if i > 0 { ", " } else { "" });
            crate::util::write_unit(o * 100.0, "%", &mut out);
        }
        out
    }

    pub fn css_text(&self) -> String {
        let block = self.block.css_text();
        let space = if block.is_empty() { "" } else { " " };
        format!("{} {{ {block}{space}}}", self.key_text())
    }
}

impl StyleSheet {
    pub fn parse(text: &str, options: ParseOptions) -> Self {
        let mut end = text.len().min(MAX_SHEET_BYTES);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let src = preprocess(&text[..end]);
        let toks = tokenize(&src);
        let mut parser = SheetParser { opts: &options, namespaces: Vec::new(), depth: 0, imports_allowed: true, namespaces_allowed: true, in_scope: false };
        let rules = parser.rule_list(&mut Parser::new(&src, &toks), true);
        Self { rules, options, media: MediaList::default(), disabled: false }
    }

    /// `@import` de primer nivel que aun no tienen hoja, con su indice de regla.
    pub fn pending_imports(&self) -> Vec<(usize, &ImportRule)> {
        self.rules
            .iter()
            .enumerate()
            .filter_map(|(i, r)| match r {
                CssRule::Import(imp) if imp.sheet.is_none() => Some((i, imp)),
                _ => None,
            })
            .collect()
    }

    /// Entrega la hoja cargada para el `@import` de la regla `index`.
    pub fn resolve_import(&mut self, index: usize, sheet: Rc<StyleSheet>) -> bool {
        match self.rules.get_mut(index) {
            Some(CssRule::Import(imp)) => {
                imp.sheet = Some(sheet);
                true
            }
            _ => false,
        }
    }

    /// `insertRule()`.
    pub fn insert_rule(&mut self, text: &str, index: usize) -> Result<usize, CssError> {
        if index > self.rules.len() {
            return Err(CssError::IndexSize);
        }
        let rule = self.parse_rule(text, RuleContext::Sheet, 0)?;
        self.insert(rule, index)
    }

    /// La regla que escribe `text` para insertarla en `context`. `depth` son las reglas que la
    /// contendran.
    pub fn parse_rule(&self, text: &str, context: RuleContext, depth: usize) -> Result<CssRule, CssError> {
        let mut end = text.len().min(MAX_SHEET_BYTES);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let src = preprocess(&text[..end]);
        let toks = tokenize(&src);
        let namespaces = self.rules.iter().filter_map(|r| match r {
            CssRule::Namespace { prefix, url } => Some((prefix.clone(), namespace_of(url))),
            _ => None,
        });
        let in_scope = matches!(context, RuleContext::Scope { .. });
        let mut parser =
            SheetParser { opts: &self.options, namespaces: namespaces.collect(), depth, imports_allowed: true, namespaces_allowed: true, in_scope };
        let mut p = Parser::new(&src, &toks);
        if !matches!(context, RuleContext::Sheet)
            && let Some(Token::AtKeyword(name)) = p.peek()
        {
            let name = lower(name);
            let nested = matches!(context, RuleContext::Nested(_));
            if matches!(&*name, "import" | "namespace") || nested && matches!(&*name, "font-face" | "keyframes" | "-webkit-keyframes" | "page" | "property") {
                return Err(CssError::Hierarchy);
            }
        }
        let mut rules = match context {
            RuleContext::Sheet => parser.rule_list(&mut p, true),
            RuleContext::Group => parser.rule_list(&mut p, false),
            RuleContext::Nested(parent) => parser.scope_body(&mut p, parent),
            RuleContext::Scope { direct } => {
                let rules = parser.scope_body(&mut p, &SelectorList::scope_anchor());
                if !direct && rules.iter().any(|r| matches!(r, CssRule::NestedDeclarations(_))) {
                    return Err(CssError::Syntax);
                }
                rules
            }
        };
        match rules.pop() {
            Some(rule) if rules.is_empty() && !matches!(rule, CssRule::Unknown { .. }) => Ok(rule),
            _ => Err(CssError::Syntax),
        }
    }

    /// Pone una regla ya analizada en `index`, si el orden de la hoja lo permite.
    pub fn insert(&mut self, rule: CssRule, index: usize) -> Result<usize, CssError> {
        if index > self.rules.len() {
            return Err(CssError::IndexSize);
        }
        // Primero los `@import`, luego los `@namespace` y despues lo demas; `@layer a;` puede
        // ir delante de todos.
        let order = |r: &CssRule| match r {
            CssRule::LayerStatement(_) => None,
            CssRule::Import(_) => Some(0),
            CssRule::Namespace { .. } => Some(1),
            _ => Some(2),
        };
        if let Some(rank) = order(&rule) {
            let fits = self.rules[..index].iter().all(|r| order(r).is_none_or(|o| o <= rank))
                && self.rules[index..].iter().all(|r| order(r).is_none_or(|o| o >= rank));
            if !fits {
                return Err(CssError::Hierarchy);
            }
            if rank == 1 && self.rules.iter().any(|r| order(r) == Some(2)) {
                return Err(CssError::State);
            }
        }
        self.rules.insert(index, rule);
        Ok(index)
    }

    /// `deleteRule()`.
    pub fn delete_rule(&mut self, index: usize) -> Result<(), CssError> {
        self.check_delete(index)?;
        self.rules.remove(index);
        Ok(())
    }

    /// Si la regla de `index` se puede borrar.
    pub fn check_delete(&self, index: usize) -> Result<(), CssError> {
        let Some(rule) = self.rules.get(index) else { return Err(CssError::IndexSize) };
        let preamble = |r: &CssRule| matches!(r, CssRule::Import(_) | CssRule::Namespace { .. } | CssRule::LayerStatement(_));
        if matches!(rule, CssRule::Namespace { .. }) && !self.rules.iter().all(preamble) {
            return Err(CssError::State);
        }
        Ok(())
    }

    pub fn css_text(&self) -> String {
        let mut out = String::new();
        write_rules(&self.rules, 0, &mut out);
        out
    }
}

impl StyleRule {
    /// Cambia `selectorText`. `false` si el texto no es una lista de selectores valida.
    pub fn set_selector_text(&mut self, text: &str) -> bool {
        self.set_selector_text_in(text, RuleContext::Sheet)
    }

    /// Como [`Self::set_selector_text`] en una regla escrita en `context`.
    pub fn set_selector_text_in(&mut self, text: &str, context: RuleContext) -> bool {
        let src = preprocess(text);
        let toks = tokenize(&src);
        let mut p = Parser::new(&src, &toks);
        let list = match context {
            RuleContext::Nested(outer) => SelectorParser::new(Some(outer), true).parse_list(&mut p),
            RuleContext::Scope { .. } => {
                let anchor = SelectorList::scope_anchor();
                let mut sp = SelectorParser::new(Some(&anchor), true);
                sp.scoped = true;
                sp.parse_list(&mut p)
            }
            RuleContext::Sheet | RuleContext::Group => crate::selector::parse_selector_list(text),
        };
        let Some(list) = list else { return false };
        self.selectors = list;
        reparent(&mut self.rules, &self.selectors);
        true
    }

    /// Declaraciones de la regla, para modificarlas.
    pub fn block_mut(&mut self) -> &mut DeclarationBlock {
        Rc::make_mut(&mut self.block)
    }
}

impl CssRule {
    pub fn css_text(&self) -> String {
        let mut out = String::new();
        write_rule(self, 0, &mut out);
        out
    }

    /// Reglas hijas, si es un grupo.
    pub fn child_rules(&self) -> &[CssRule] {
        match self {
            Self::Style(StyleRule { rules, .. })
            | Self::Media { rules, .. }
            | Self::Supports { rules, .. }
            | Self::Layer { rules, .. }
            | Self::Container { rules, .. }
            | Self::StartingStyle { rules }
            | Self::Scope(ScopeRule { rules, .. }) => rules,
            _ => &[],
        }
    }

    /// Reglas hijas de un grupo, para modificarlas.
    pub fn child_rules_mut(&mut self) -> Option<&mut Vec<CssRule>> {
        match self {
            Self::Style(StyleRule { rules, .. })
            | Self::Media { rules, .. }
            | Self::Supports { rules, .. }
            | Self::Layer { rules, .. }
            | Self::Container { rules, .. }
            | Self::StartingStyle { rules }
            | Self::Scope(ScopeRule { rules, .. }) => Some(rules),
            _ => None,
        }
    }
}

/// Las reglas anidadas guardan los selectores de la que las contiene (para `&`): al cambiar esos,
/// hay que dárselos de nuevo. La profundidad esta acotada al leerlas.
fn reparent(rules: &mut [CssRule], parent: &SelectorList) {
    for rule in rules {
        match rule {
            CssRule::Style(s) => {
                let text = s.selectors.to_css();
                s.set_selector_text_in(&text, RuleContext::Nested(parent));
            }
            // Solo el inicio de un `@scope` anidado depende de la regla: lo demas, de su raiz.
            CssRule::Scope(s) => {
                if let Some(start) = &s.start {
                    let text = start.to_css();
                    let src = preprocess(&text);
                    let toks = tokenize(&src);
                    if let Some(list) = SelectorParser::new(Some(parent), true).parse_list(&mut Parser::new(&src, &toks)) {
                        s.start = Some(list);
                    }
                }
            }
            other => {
                if let Some(children) = other.child_rules_mut() {
                    reparent(children, parent);
                }
            }
        }
    }
}

fn write_rules(rules: &[CssRule], indent: usize, out: &mut String) {
    for r in rules {
        // La profundidad de las reglas esta acotada al leerlas.
        write_rule(r, indent, out);
        out.push('\n');
    }
}

fn write_layer(name: &LayerName, out: &mut String) {
    for (i, part) in name.iter().enumerate() {
        out.push_str(if i > 0 { "." } else { "" });
        write_ident(part, out);
    }
}

fn write_rule(rule: &CssRule, indent: usize, out: &mut String) {
    let pad = "  ".repeat(indent.min(MAX_RULE_DEPTH));
    out.push_str(&pad);
    let group = |head: &str, rules: &[CssRule], out: &mut String| {
        out.push_str(head.trim_end());
        out.push_str(" {\n");
        write_rules(rules, indent + 1, out);
        out.push_str(&pad);
        out.push('}');
    };
    match rule {
        CssRule::Style(s) => {
            s.selectors.write(out);
            out.push_str(" { ");
            let text = s.block.css_text();
            out.push_str(&text);
            if s.rules.is_empty() {
                out.push_str(if text.is_empty() { "}" } else { " }" });
            } else {
                out.push('\n');
                write_rules(&s.rules, indent + 1, out);
                out.push_str(&pad);
                out.push('}');
            }
        }
        CssRule::NestedDeclarations(b) => out.push_str(&b.css_text()),
        CssRule::Media { media, rules } => group(&format!("@media {}", media.text), rules, out),
        CssRule::Supports { condition, rules, .. } => {
            group(&format!("@supports {condition}"), rules, out);
        }
        CssRule::Container { condition, rules } => {
            group(&format!("@container {}", condition.text), rules, out);
        }
        CssRule::StartingStyle { rules } => group("@starting-style", rules, out),
        CssRule::Scope(s) => {
            let mut head = String::from("@scope ");
            if let Some(l) = &s.start {
                head.push('(');
                l.write(&mut head);
                head.push_str(") ");
            }
            if let Some(l) = &s.end {
                head.push_str("to (");
                l.write(&mut head);
                head.push(')');
            }
            group(&head, &s.rules, out);
        }
        CssRule::Layer { name, rules } => {
            let mut head = String::from("@layer ");
            if let Some(n) = name {
                write_layer(n, &mut head);
            }
            group(&head, rules, out);
        }
        CssRule::LayerStatement(names) => {
            out.push_str("@layer ");
            for (i, n) in names.iter().enumerate() {
                out.push_str(if i > 0 { ", " } else { "" });
                write_layer(n, out);
            }
            out.push(';');
        }
        CssRule::Import(imp) => {
            out.push_str("@import ");
            imp.url.write(out);
            match &imp.layer {
                Some(Some(n)) => {
                    out.push_str(" layer(");
                    write_layer(n, out);
                    out.push(')');
                }
                Some(None) => out.push_str(" layer"),
                None => {}
            }
            if let Some(supports) = &imp.supports_text {
                out.push_str(&format!(" supports({})", close_open_constructs(supports)));
            }
            if !imp.media.text.is_empty() {
                out.push(' ');
                out.push_str(&imp.media.text);
            }
            out.push(';');
        }
        CssRule::Namespace { prefix, url } => {
            out.push_str("@namespace ");
            if !prefix.is_empty() {
                write_ident(prefix, out);
                out.push(' ');
            }
            out.push_str("url(");
            write_string(url, out);
            out.push_str(");");
        }
        CssRule::FontFace(f) => {
            out.push_str("@font-face {");
            for (name, value) in &f.descriptors {
                out.push_str(&format!(" {name}: {value};"));
            }
            out.push_str(" }");
        }
        CssRule::Property(p) => {
            out.push_str("@property ");
            write_ident(&p.registration.name, out);
            out.push_str(" { syntax: ");
            write_string(&p.syntax, out);
            out.push_str(&format!("; inherits: {};", p.registration.inherits));
            if let Some(v) = &p.registration.initial {
                out.push_str(&format!(" initial-value: {};", close_open_constructs(v)));
            }
            out.push_str(" }");
        }
        CssRule::Keyframes(k) => {
            out.push_str("@keyframes ");
            write_ident(&k.name, out);
            out.push_str(" {\n");
            for f in &k.frames {
                out.push_str(&pad);
                out.push_str("  ");
                out.push_str(&f.css_text());
                out.push('\n');
            }
            out.push_str(&pad);
            out.push('}');
        }
        CssRule::Page { selector, block } => {
            let head = format!("@page {selector}");
            out.push_str(&format!("{} {{ {} }}", head.trim_end(), block.css_text()));
        }
        CssRule::Unknown { name, prelude, block } => {
            // El preludio o el bloque pudieron quedar sin cerrar al final de la hoja.
            out.push('@');
            write_ident(name, out);
            out.push(' ');
            out.push_str(&close_open_constructs(prelude));
            match block {
                Some(b) => out.push_str(&format!(" {{ {} }}", close_open_constructs(b))),
                None => out.push(';'),
            }
        }
    }
}
