//! Propiedades de SVG (`fill`, `stroke`...) que la cascada aun no conoce: las de las hojas y las del
//! CSSOM de los scripts (también en el atributo `style`) se guardan como propiedades personalizadas con [`PREFIX`], que heredan como
//! ellas. Las usan el pintado de SVG del motor y el CSSOM de los scripts.

use std::borrow::Cow;

/// Prefijo de las propiedades renombradas.
pub const PREFIX: &str = "--rsm-";

/// Propiedades de SVG que se renombran en las hojas.
pub const PROPS: &[&str] = &[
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
pub fn preprocess(css: &str) -> Cow<'_, str> {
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


/// Nombre con el que se guarda una propiedad: el renombrado si es de SVG.
pub fn storage_name(name: &str) -> Cow<'_, str> {
    if PROPS.contains(&name) { format!("{PREFIX}{name}").into() } else { name.into() }
}

/// Nombre que ven los scripts para uno guardado: deshace [`storage_name`].
pub fn public_name(name: &str) -> &str {
    match name.strip_prefix(PREFIX) {
        Some(n) if PROPS.contains(&n) => n,
        _ => name,
    }
}
