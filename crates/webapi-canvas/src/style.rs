//! Valores de texto del contexto 2D: colores, `font` y `filter`.

use crate::canvas_api::{CanvasFilter, FontSpec};

/// Color CSS a RGBA sin premultiplicar. `currentcolor` es negro (no hay estilo del lienzo).
pub fn parse_color(s: &str) -> Option<[u8; 4]> {
    let t = s.trim();
    if t.is_empty() || t.contains([';', '{', '}', '!']) || t.len() > 4096 {
        return None;
    }
    let block = rsm_css::DeclarationBlock::parse(&format!("color:{t}"), &rsm_css::ParseOptions::default());
    let d = block.declarations().first()?;
    match &d.value {
        rsm_css::Value::Parsed(rsm_css::PropertyValue::color(c)) => Some(c.resolve(rsm_css::AbsColor::BLACK).to_rgba8()),
        _ => None,
    }
}

/// Serializacion de un color como la de los navegadores para `fillStyle`.
pub fn color_string(c: [u8; 4]) -> String {
    if c[3] == 255 {
        format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
    } else {
        let a = c[3] as f64 / 255.0;
        let two = (a * 100.0).round() / 100.0;
        let a = if (two * 255.0).round() as u8 == c[3] { two } else { (a * 1000.0).round() / 1000.0 };
        format!("rgba({}, {}, {}, {})", c[0], c[1], c[2], crate::window_api::fmt_num(a))
    }
}

const SIZE_KEYWORDS: [(&str, f32); 8] =
    [("xx-small", 9.0), ("x-small", 10.0), ("small", 13.0), ("medium", 16.0), ("large", 18.0), ("x-large", 24.0), ("xx-large", 32.0), ("xxx-large", 48.0)];

/// Interpreta el atajo `font` de CSS. `base` es el tamano de referencia para `em` y `%`.
/// Devuelve la fuente y su serializacion (sin `line-height`), o `None` si no es valido.
pub fn parse_font(s: &str, base: f32) -> Option<(FontSpec, String)> {
    let s = s.trim();
    if s.is_empty() || s.len() > 4096 || s.contains([';', '{', '}', '!']) {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    if matches!(lower.as_str(), "inherit" | "initial" | "unset" | "revert" | "revert-layer") {
        return None;
    }
    // Las fuentes del sistema (`caption`, `menu`...) son las de la interfaz.
    if matches!(lower.as_str(), "caption" | "icon" | "menu" | "message-box" | "small-caption" | "status-bar") {
        let f = FontSpec {
            families: vec!["system-ui".into()],
            size: 13.0,
            weight: 400.0,
            italic: false,
            stretch: 100.0,
            small_caps: false,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            lang: None,
        };
        return Some((f, "13px system-ui".into()));
    }
    let mut italic = false;
    let mut oblique = false;
    let mut small_caps = false;
    let mut weight: Option<(f32, String)> = None;
    let mut stretch: Option<(f32, String)> = None;
    let mut rest = s;
    let mut size: Option<(f32, String)> = None;
    // Prefijos opcionales (estilo, variante, peso, anchura) y despues el tamano.
    for _ in 0..5 {
        let tok_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let tok = &rest[..tok_end];
        let tl = tok.to_ascii_lowercase();
        let next = rest[tok_end..].trim_start();
        match tl.as_str() {
            "normal" => {}
            "italic" => italic = true,
            "oblique" => oblique = true,
            "small-caps" => small_caps = true,
            "bold" | "bolder" => weight = Some((700.0, tl.clone())),
            "lighter" => weight = Some((100.0, tl.clone())),
            "ultra-condensed" | "extra-condensed" | "condensed" | "semi-condensed" | "semi-expanded" | "expanded" | "extra-expanded" | "ultra-expanded" => {
                let v = match tl.as_str() {
                    "ultra-condensed" => 50.0,
                    "extra-condensed" => 62.5,
                    "condensed" => 75.0,
                    "semi-condensed" => 87.5,
                    "semi-expanded" => 112.5,
                    "expanded" => 125.0,
                    "extra-expanded" => 150.0,
                    _ => 200.0,
                };
                stretch = Some((v, tl.clone()));
            }
            _ => {
                if let Ok(w) = tl.parse::<f32>()
                    && (1.0..=1000.0).contains(&w)
                    && weight.is_none()
                    && !next.is_empty()
                    && !tl.ends_with('%')
                {
                    weight = Some((w, tl.clone()));
                } else {
                    break;
                }
            }
        }
        rest = next;
    }
    // Tamano, con `/line-height` opcional.
    let tok_end = rest.find(|c: char| c.is_whitespace() || c == '/').unwrap_or(rest.len());
    let tok = rest[..tok_end].to_ascii_lowercase();
    let px = |v: &str, unit: &str| -> Option<f32> {
        let n: f32 = v.parse().ok()?;
        if !n.is_finite() || n < 0.0 {
            return None;
        }
        Some(match unit {
            "px" => n,
            "pt" => n * 4.0 / 3.0,
            "pc" => n * 16.0,
            "in" => n * 96.0,
            "cm" => n * 96.0 / 2.54,
            "mm" => n * 96.0 / 25.4,
            "q" => n * 96.0 / 101.6,
            "em" | "rem" => n * base,
            "%" => n * base / 100.0,
            "ex" => n * base / 2.0,
            "ch" => n * base / 2.0,
            "" if n == 0.0 => 0.0,
            _ => return None,
        })
    };
    if let Some(k) = SIZE_KEYWORDS.iter().find(|k| k.0 == tok) {
        size = Some((k.1, format!("{}px", k.1)));
    } else if tok == "smaller" || tok == "larger" {
        let v = if tok == "smaller" { base / 1.2 } else { base * 1.2 };
        size = Some((v, format!("{}px", crate::window_api::fmt_num(v as f64))));
    } else {
        let split = tok.find(|c: char| c.is_ascii_alphabetic() || c == '%').unwrap_or(tok.len());
        let (n, u) = tok.split_at(split);
        if let Some(v) = px(n, u) {
            size = Some((v, format!("{}px", crate::window_api::fmt_num(v as f64))));
        }
    }
    let (size_px, size_text) = size?;
    rest = rest[tok_end..].trim_start();
    if let Some(r) = rest.strip_prefix('/') {
        let r = r.trim_start();
        let e = r.find(char::is_whitespace).unwrap_or(r.len());
        rest = r[e..].trim_start();
    }
    // Familias.
    let mut families = Vec::new();
    for f in split_families(rest)? {
        families.push(f);
    }
    if families.is_empty() {
        return None;
    }
    let mut text = String::new();
    if italic {
        text.push_str("italic ");
    } else if oblique {
        text.push_str("oblique ");
    }
    if small_caps {
        text.push_str("small-caps ");
    }
    if let Some((_, w)) = &weight
        && w != "400"
    {
        text.push_str(w);
        text.push(' ');
    }
    if let Some((_, st)) = &stretch {
        text.push_str(st);
        text.push(' ');
    }
    text.push_str(&size_text);
    text.push(' ');
    text.push_str(&families.iter().map(|f| quote_family(f)).collect::<Vec<_>>().join(", "));
    let spec = FontSpec {
        families,
        size: size_px,
        weight: weight.map_or(400.0, |w| w.0),
        italic: italic || oblique,
        stretch: stretch.map_or(100.0, |s| s.0),
        small_caps,
        letter_spacing: 0.0,
        word_spacing: 0.0,
        lang: None,
    };
    Some((spec, text))
}

fn quote_family(f: &str) -> String {
    let generic = matches!(
        f,
        "serif" | "sans-serif" | "monospace" | "cursive" | "fantasy" | "system-ui" | "emoji" | "math" | "ui-serif" | "ui-sans-serif" | "ui-monospace"
    );
    // Como Chrome: sin comillas solo si es un identificador.
    if generic || !f.is_empty() && f.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') && !f.starts_with(|c: char| c.is_ascii_digit()) {
        f.to_string()
    } else {
        format!("\"{}\"", f.replace('"', "\\\""))
    }
}

fn split_families(s: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for part in s.split(',') {
        let p = part.trim();
        if p.is_empty() {
            return None;
        }
        if (p.starts_with('"') && p.ends_with('"') || p.starts_with('\'') && p.ends_with('\'')) && p.len() >= 2 {
            out.push(p[1..p.len() - 1].to_string());
        } else {
            let words: Vec<&str> = p.split_whitespace().collect();
            if words.iter().any(|w| w.starts_with(|c: char| c.is_ascii_digit()) || w.contains(['"', '\''])) {
                return None;
            }
            let joined = words.join(" ");
            let l = joined.to_ascii_lowercase();
            let generic = matches!(
                l.as_str(),
                "serif" | "sans-serif" | "monospace" | "cursive" | "fantasy" | "system-ui" | "emoji" | "math" | "ui-serif" | "ui-sans-serif" | "ui-monospace"
            );
            out.push(if generic { l } else { joined });
        }
    }
    Some(out)
}

/// `ctx.filter`: `none` o una lista de funciones de filtro CSS. `None` si no es valido.
pub fn parse_filter(s: &str) -> Option<Vec<CanvasFilter>> {
    let t = s.trim();
    if t.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }
    if t.len() > 4096 || t.contains([';', '{', '}']) {
        return None;
    }
    let mut out = Vec::new();
    let mut rest = t;
    while !rest.is_empty() {
        let open = rest.find('(')?;
        let name = rest[..open].trim().to_ascii_lowercase();
        // Busca el parentesis de cierre equilibrado.
        let mut depth = 0;
        let mut close = None;
        for (i, c) in rest[open..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(open + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let close = close?;
        let arg = rest[open + 1..close].trim();
        let amount = |a: &str, default: f32| -> Option<f32> {
            if a.is_empty() {
                return Some(default);
            }
            if let Some(p) = a.strip_suffix('%') {
                return p.trim().parse::<f32>().ok().filter(|v| v.is_finite() && *v >= 0.0).map(|v| v / 100.0);
            }
            a.parse::<f32>().ok().filter(|v| v.is_finite() && *v >= 0.0)
        };
        let length = |a: &str| -> Option<f32> {
            let a = a.trim();
            if a == "0" {
                return Some(0.0);
            }
            let v: f32 = a.strip_suffix("px")?.trim().parse().ok()?;
            v.is_finite().then_some(v)
        };
        let f = match name.as_str() {
            "blur" => CanvasFilter::Blur(if arg.is_empty() { 0.0 } else { length(arg).filter(|v| *v >= 0.0)? }),
            "brightness" => CanvasFilter::Brightness(amount(arg, 1.0)?),
            "contrast" => CanvasFilter::Contrast(amount(arg, 1.0)?),
            "grayscale" => CanvasFilter::Grayscale(amount(arg, 1.0)?.min(1.0)),
            "invert" => CanvasFilter::Invert(amount(arg, 1.0)?.min(1.0)),
            "opacity" => CanvasFilter::Opacity(amount(arg, 1.0)?.min(1.0)),
            "saturate" => CanvasFilter::Saturate(amount(arg, 1.0)?),
            "sepia" => CanvasFilter::Sepia(amount(arg, 1.0)?.min(1.0)),
            "hue-rotate" => {
                let a = arg.to_ascii_lowercase();
                let deg = if a.is_empty() || a == "0" {
                    0.0
                } else if let Some(v) = a.strip_suffix("deg") {
                    v.trim().parse::<f32>().ok()?
                } else if let Some(v) = a.strip_suffix("grad") {
                    v.trim().parse::<f32>().ok()? * 0.9
                } else if let Some(v) = a.strip_suffix("rad") {
                    v.trim().parse::<f32>().ok()?.to_degrees()
                } else {
                    a.strip_suffix("turn")?.trim().parse::<f32>().ok()? * 360.0
                };
                CanvasFilter::HueRotate(deg)
            }
            "drop-shadow" => {
                // Longitudes y un color en cualquier orden.
                let mut lens = Vec::new();
                let mut color = [0, 0, 0, 255];
                let mut depth = 0;
                let mut start = 0;
                let mut parts = Vec::new();
                for (i, c) in arg.char_indices() {
                    match c {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        c if c.is_whitespace() && depth == 0 => {
                            parts.push(&arg[start..i]);
                            start = i + 1;
                        }
                        _ => {}
                    }
                }
                parts.push(&arg[start..]);
                for p in parts.into_iter().filter(|p| !p.is_empty()) {
                    match length(p) {
                        Some(v) => lens.push(v),
                        None => color = parse_color(p)?,
                    }
                }
                if !(2..=3).contains(&lens.len()) {
                    return None;
                }
                CanvasFilter::DropShadow { dx: lens[0], dy: lens[1], blur: lens.get(2).copied().unwrap_or(0.0).max(0.0), color }
            }
            _ => return None,
        };
        out.push(f);
        rest = rest[close + 1..].trim_start();
    }
    Some(out)
}
