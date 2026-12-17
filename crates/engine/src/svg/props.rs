//! Propiedades de SVG que `rsm-css` no conoce, colores sueltos y longitudes.

use crate::util;
use rsm_css::{AbsColor, ComputedStyle, DeclarationBlock, ParseOptions, PropertyValue, Value};
use rsm_gfx::Color;
use std::borrow::Cow;
use std::rc::Rc;

/// Prefijo de las propiedades renombradas.
const PREFIX: &str = "--rsm-";

/// Propiedades de SVG que se renombran en las hojas.
pub(super) const PROPS: &[&str] = &[
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stop-color",
    "stop-opacity",
    "clip-rule",
    "text-anchor",
];

/// Renombra las declaraciones de propiedades que `rsm-css` no conoce. Solo toca nombres en
/// posicion de declaracion: tras `{` o `;` y seguidos de `:`.
pub(crate) fn preprocess(css: &str) -> Cow<'_, str> {
    if !["fill", "stroke", "stop-", "clip-rule", "text-anchor"].iter().any(|w| css.contains(w)) {
        return css.into();
    }
    let b = css.as_bytes();
    let mut out = String::with_capacity(css.len() + 256);
    let (mut i, mut copied) = (0, 0);
    let mut at_decl = false;
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = css.get(i + 2..).and_then(|r| r.find("*/")).map_or(b.len(), |e| i + e + 4);
                continue;
            }
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < b.len() && b[i] != q && b[i] != b'\n' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                at_decl = false;
            }
            // Tambien las condiciones de `@supports`, que van entre parentesis.
            b'{' | b';' | b'}' | b'(' => at_decl = true,
            c if c.is_ascii_whitespace() => {}
            c if at_decl && (c.is_ascii_alphabetic() || c == b'-') => {
                let start = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'-') {
                    i += 1;
                }
                let mut colon = i;
                while b.get(colon).is_some_and(u8::is_ascii_whitespace) {
                    colon += 1;
                }
                if b.get(colon) == Some(&b':') {
                    let name = css[start..i].to_ascii_lowercase();
                    if PROPS.contains(&&*name) {
                        out.push_str(&css[copied..start]);
                        out.push_str(PREFIX);
                        out.push_str(&name);
                        copied = i;
                    }
                }
                at_decl = false;
                continue;
            }
            _ => at_decl = false,
        }
        i += 1;
    }
    if copied == 0 {
        return css.into();
    }
    out.push_str(css.get(copied..).unwrap_or(""));
    out.into()
}

/// Valor propio (no heredado) de una propiedad renombrada.
pub(crate) fn own_custom(st: &ComputedStyle, parent: Option<&ComputedStyle>, name: &str) -> Option<Rc<str>> {
    let key = format!("{PREFIX}{name}");
    let v = st.custom.get(&key)?;
    let inherited = parent.and_then(|p| p.custom.get(&key)).is_some_and(|p| p == v);
    (!inherited).then(|| v.clone())
}

/// Color CSS suelto; `currentColor` se resuelve con `current`.
pub(crate) fn parse_color(s: &str, current: Color) -> Option<Color> {
    parse_color_in(s, current, false)
}

/// Como [`parse_color`], con `light-dark()` resuelto para el esquema de color del elemento.
pub(crate) fn parse_color_in(s: &str, current: Color, dark: bool) -> Option<Color> {
    let s = scheme(s, dark);
    let s = util::trim(&s);
    if s.is_empty() || s.contains([';', '}']) {
        return None;
    }
    if s.eq_ignore_ascii_case("currentcolor") {
        return Some(current);
    }
    let block = DeclarationBlock::parse(&format!("color:{s}"), &ParseOptions::default());
    match &block.declarations().first()?.value {
        Value::Parsed(PropertyValue::color(c)) => Some(util::color(c.resolve(AbsColor::BLACK))),
        // Los colores del sistema dependen del elemento.
        _ => None,
    }
}

/// Sustituye cada `light-dark(a, b)` por `a` o `b`: sin elemento, la hoja no puede resolverlo.
fn scheme(s: &str, dark: bool) -> Cow<'_, str> {
    const NAME: &str = "light-dark(";
    let find = |t: &str| t.as_bytes().windows(NAME.len()).position(|w| w.eq_ignore_ascii_case(NAME.as_bytes()));
    if find(s).is_none() {
        return Cow::Borrowed(s);
    }
    let mut out = s.to_string();
    // Cada vuelta quita una funcion; las anidadas quedan para las siguientes.
    for _ in 0..16 {
        let Some(at) = find(&out) else { break };
        let args = at + NAME.len();
        let (mut depth, mut comma, mut end) = (0usize, None, None);
        for (i, c) in out[args..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' if depth == 0 => {
                    end = Some(args + i);
                    break;
                }
                ')' => depth -= 1,
                ',' if depth == 0 && comma.is_none() => comma = Some(args + i),
                _ => {}
            }
        }
        let (Some(comma), Some(end)) = (comma, end) else { return Cow::Owned(String::new()) };
        let pick = if dark { out[comma + 1..end].trim().to_string() } else { out[args..comma].trim().to_string() };
        out.replace_range(at..=end, &pick);
    }
    Cow::Owned(out)
}

/// Longitud en px; los porcentajes se refieren a `base`.
pub(crate) fn length(s: &str, base: f32, em: f32) -> Option<f32> {
    let s = util::trim(s);
    let end = s.find(|c: char| (c.is_ascii_alphabetic() && !matches!(c, 'e' | 'E')) || c == '%').unwrap_or(s.len());
    let (mut num, mut unit) = (&s[..end], &s[end..]);
    if num.ends_with(['e', 'E']) {
        // `1em` y `1ex`: la `e` es de la unidad.
        (num, unit) = (&s[..end - 1], &s[end - 1..]);
    }
    let v: f32 = num.trim().parse().ok()?;
    let k = match unit.to_ascii_lowercase().as_str() {
        "" | "px" => 1.0,
        "%" => base / 100.0,
        "em" | "rem" => em,
        "ex" | "ch" => em * 0.5,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        "in" => 96.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        _ => return None,
    };
    let v = v * k;
    v.is_finite().then(|| v.clamp(-1e7, 1e7))
}

/// Numero entre 0 y 1, o porcentaje.
pub(super) fn opacity(s: &str) -> Option<f32> {
    let s = util::trim(s);
    let v = match s.strip_suffix('%') {
        Some(p) => p.trim().parse::<f32>().ok()? / 100.0,
        None => s.parse::<f32>().ok()?,
    };
    v.is_finite().then(|| v.clamp(0.0, 1.0))
}

/// Identificador de `url(#id)`.
pub(super) fn reference_id(s: &str) -> Option<Rc<str>> {
    let inner = util::trim(s).strip_prefix("url(")?;
    let inner = &inner[..inner.find(')')?];
    Some(util::trim(inner).trim_matches(['"', '\'']).strip_prefix('#')?.into())
}

/// Valor de una propiedad en el texto de un atributo `style`.
pub(super) fn inline_value(style: &str, name: &str) -> Option<String> {
    let mut found = None;
    let mut depth = 0usize;
    let mut start = 0;
    let mut part = |d: &str| {
        if let Some((k, v)) = d.split_once(':')
            && k.trim().eq_ignore_ascii_case(name)
        {
            let v = v.trim();
            let cut = v.to_ascii_lowercase().find("!important").unwrap_or(v.len());
            found = Some(v.get(..cut).unwrap_or(v).trim().to_string());
        }
    };
    for (i, c) in style.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ';' if depth == 0 => {
                part(&style[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    part(&style[start..]);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renames_only_declarations() {
        assert_eq!(preprocess("a{fill:red;stroke : blue}"), "a{--rsm-fill:red;--rsm-stroke : blue}");
        assert_eq!(preprocess(".fill:hover{color:red}"), ".fill:hover{color:red}");
        assert_eq!(preprocess("a{width:fill;background:url('x;fill:red')}"), "a{width:fill;background:url('x;fill:red')}");
        assert_eq!(preprocess("/* {fill:red} */ a{FILL:red}"), "/* {fill:red} */ a{--rsm-fill:red}");
        assert_eq!(preprocess("a{object-fit:fill}"), "a{object-fit:fill}");
        // Las condiciones de `@supports` preguntan por lo mismo que luego se declara.
        assert_eq!(preprocess("@supports (fill:red){a{color:red}}"), "@supports (--rsm-fill:red){a{color:red}}");
        assert_eq!(preprocess("a:not(.mask){color:red} @media (min-width:1px){a{top:0}}"), "a:not(.mask){color:red} @media (min-width:1px){a{top:0}}");
        // No se sale del texto con una cadena o un comentario sin cerrar.
        preprocess("a{fill:'\\");
        preprocess("a{fill:x}/*");
    }

    #[test]
    fn inline_values() {
        assert_eq!(inline_value("fill:#fff;stroke:url(a;b)", "stroke").as_deref(), Some("url(a;b)"));
        assert_eq!(inline_value("fill-opacity:1", "fill"), None);
        assert_eq!(inline_value("fill: red !important", "fill").as_deref(), Some("red"));
    }

    #[test]
    fn lengths() {
        assert_eq!(length("1em", 0.0, 10.0), Some(10.0));
        assert_eq!(length("1e2", 0.0, 10.0), Some(100.0));
        assert_eq!(length("50%", 10.0, 0.0), Some(5.0));
        assert_eq!(length("x", 10.0, 0.0), None);
        assert_eq!(length("", 10.0, 0.0), None);
    }

    #[test]
    fn colors() {
        assert_eq!(parse_color("#f00", Color::BLACK), Some(Color::rgb(255, 0, 0)));
        assert_eq!(parse_color("currentColor", Color::WHITE), Some(Color::WHITE));
        assert_eq!(parse_color("red;x:1", Color::WHITE), None);
        assert_eq!(parse_color_in("light-dark(red, color-mix(in srgb, blue, blue))", Color::WHITE, true), Some(Color::rgb(0, 0, 255)));
        assert_eq!(parse_color_in("light-dark(rgb(1, 2, 3), red)", Color::WHITE, false), Some(Color::rgb(1, 2, 3)));
        assert_eq!(parse_color_in("light-dark(red", Color::WHITE, false), None);
    }
}
