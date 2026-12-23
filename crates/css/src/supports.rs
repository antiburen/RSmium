//! `@supports` y `CSS.supports()`: solo dice que si a lo que de verdad tiene efecto.

use crate::declaration::{ParseOptions, parse_declaration};
use crate::media::Condition;
use crate::parser::Parser;
use crate::selector::SelectorParser;
use crate::token::{Token, preprocess, tokenize};
use crate::util::lower;

/// Reglas `@` que se aplican.
const AT_RULES: [&str; 10] = ["media", "supports", "scope", "container", "layer", "import", "namespace", "font-face", "keyframes", "-webkit-keyframes"];

/// Evalua una condicion de `@supports`; `None` si no es una condicion.
pub(crate) fn condition(p: &mut Parser, opts: &ParseOptions) -> Option<bool> {
    let mut leaf = |p: &mut Parser| -> Option<bool> {
        let name = p.ident()?;
        p.colon().then_some(())?;
        let ok = !has_top_level(p, &[Token::Semicolon]) && parse_declaration(name, p, opts, &mut Vec::new());
        p.exhaust();
        Some(ok)
    };
    let mut function = |name: &str, p: &mut Parser| -> Option<bool> {
        Some(match name {
            "selector" => SelectorParser::supports(p),
            "font-format" => {
                let format = p.ident().map(lower);
                matches!(format.as_deref(), Some("truetype" | "opentype" | "woff" | "woff2")) && p.at_end()
            }
            "font-tech" => false,
            "at-rule" => matches!(p.next(), Some(Token::AtKeyword(n)) if AT_RULES.contains(&&*lower(n))) && p.at_end(),
            _ => return None,
        })
    };
    let c = Condition::parse(p, &mut leaf, &mut function)?;
    p.finish()?;
    Some(c.eval(&|v| Some(*v)).unwrap_or(false))
}

/// Alguno de `tokens` fuera de parentesis, corchetes y llaves.
fn has_top_level(p: &Parser, tokens: &[Token]) -> bool {
    let mut rest = p.clone();
    while let Some(t) = rest.skip_component() {
        if tokens.contains(t) {
            return true;
        }
    }
    false
}

fn evaluate(text: &str) -> Option<bool> {
    let src = preprocess(text);
    let toks = tokenize(&src);
    condition(&mut Parser::new(&src, &toks), &ParseOptions::default())
}

/// `CSS.supports(condicion)`: la condicion, o la declaracion suelta que se entiende como si
/// fuera entre parentesis.
pub fn supports_condition(text: &str) -> bool {
    evaluate(text).unwrap_or_else(|| evaluate(&format!("({text})")).unwrap_or(false))
}

/// `CSS.supports(propiedad, valor)`: el valor va sin `!important` ni `;`.
pub fn supports_declaration(name: &str, value: &str) -> bool {
    if value.trim().is_empty() {
        return false;
    }
    let src = preprocess(value);
    let toks = tokenize(&src);
    let p = Parser::new(&src, &toks);
    !has_top_level(&p, &[Token::Semicolon, Token::Delim('!')]) && parse_declaration(name, &p, &ParseOptions::default(), &mut Vec::new())
}
