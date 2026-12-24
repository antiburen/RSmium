//! Atributos de presentacion de HTML (`width`, `bgcolor`, `align`...) traducidos a CSS.
//!
//! Se generan como texto y pasan por el mismo analizador y la misma cache que los atributos
//! `style`. En la cascada cuentan como reglas de autor de especificidad cero.

use crate::color::named_color;
use crate::device::Device;
use crate::media::MediaList;
use crate::registered::UrlResolver;
use rsm_dom::{Document, Element, Namespace, NodeId};
use std::fmt::Write;

/// Dimension de HTML: entero o decimal no negativo, con `%` opcional. Empieza por una cifra: ni
/// `+200` ni `.5`.
fn dimension(v: &str, allow_zero: bool) -> Option<String> {
    let v = v.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let run = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let mut digits = run(v);
    if digits == 0 {
        return None;
    }
    if let Some(fraction) = v[digits..].strip_prefix('.') {
        digits += 1 + run(fraction);
    }
    let n: f32 = v[..digits].parse().ok()?;
    if !n.is_finite() || (n == 0.0 && !allow_zero) {
        return None;
    }
    let unit = if v[digits..].starts_with('%') { "%" } else { "px" };
    Some(format!("{n}{unit}"))
}

/// Longitud de un atributo de SVG: numero (en px), porcentaje o numero con unidad absoluta o
/// relativa a la fuente. Lo demas (`auto`, negativos, basura) no genera nada.
fn svg_length(v: &str) -> Option<String> {
    let v = v.trim();
    // `calc()` y compania los comprueba despues el analizador de CSS.
    let math = ["calc(", "min(", "max(", "clamp("].iter().any(|f| v.get(..f.len()).is_some_and(|s| s.eq_ignore_ascii_case(f)));
    if math && v.ends_with(')') && !v.contains([';', '{', '}', '!']) {
        return Some(v.to_string());
    }
    let v = v.strip_prefix('+').unwrap_or(v);
    let mut digits = v.bytes().take_while(|b| b.is_ascii_digit() || *b == b'.').count();
    // Con exponente (`1e2`); la `e` de `em` y `ex` es de la unidad.
    if let [b'e' | b'E', tail @ ..] = &v.as_bytes()[digits..] {
        let sign = usize::from(matches!(tail.first(), Some(b'+' | b'-')));
        let exponent = tail[sign..].iter().take_while(|b| b.is_ascii_digit()).count();
        if exponent > 0 {
            digits += 1 + sign + exponent;
        }
    }
    let n: f32 = v.get(..digits)?.parse().ok()?;
    if !n.is_finite() {
        return None;
    }
    let unit = v[digits..].to_ascii_lowercase();
    match unit.as_str() {
        "" => Some(format!("{n}px")),
        "%" | "px" | "em" | "rem" | "ex" | "ch" | "pt" | "pc" | "in" | "cm" | "mm" | "q" | "vw" | "vh" | "vmin" | "vmax" => Some(format!("{n}{unit}")),
        _ => None,
    }
}

fn integer(v: &str) -> Option<i32> {
    let v = v.trim();
    let end = v.bytes().enumerate().take_while(|(i, b)| b.is_ascii_digit() || (*i == 0 && matches!(b, b'+' | b'-'))).count();
    v[..end].parse().ok()
}

/// "Rules for parsing a legacy colour value" de HTML.
fn legacy_color(v: &str) -> Option<String> {
    let v = v.trim();
    if v.is_empty() || v.eq_ignore_ascii_case("transparent") {
        return None;
    }
    if named_color(&v.to_ascii_lowercase()).is_some() {
        return Some(v.to_ascii_lowercase());
    }
    let hex = |c: char| c.is_ascii_hexdigit();
    if let Some(h) = v.strip_prefix('#')
        && h.len() == 3
        && h.chars().all(hex)
    {
        return Some(v.into());
    }
    // Lo que no es hexadecimal cuenta como 0; se rellena y se parte en tres componentes.
    let mut s: String = v.chars().take(128).map(|c| if c as u32 > 0xffff { "00".into() } else { c.to_string() }).collect();
    if let Some(r) = s.strip_prefix('#') {
        s = r.into();
    }
    let mut s: String = s.chars().map(|c| if hex(c) { c } else { '0' }).collect();
    while s.is_empty() || !s.len().is_multiple_of(3) {
        s.push('0');
    }
    let len = s.len() / 3;
    let mut parts: Vec<&str> = (0..3).map(|i| &s[i * len..(i + 1) * len]).collect();
    if len > 8 {
        parts = parts.iter().map(|p| &p[len - 8..]).collect();
    }
    let mut len = parts[0].len();
    while len > 2 && parts.iter().all(|p| p.starts_with('0')) {
        parts = parts.iter().map(|p| &p[1..]).collect();
        len -= 1;
    }
    let two: Vec<&str> = parts.iter().map(|p| &p[..len.min(2)]).collect();
    Some(format!("#{:0>2}{:0>2}{:0>2}", two[0], two[1], two[2]))
}

/// URL como token `url("...")` con los escapes necesarios.
fn url(v: &str) -> String {
    let mut s = String::from("url(");
    crate::util::write_string(v.trim(), &mut s);
    s.push(')');
    s
}

/// Atributos de presentacion de SVG que son propiedades CSS con el mismo valor. `d` no: puede
/// ser enorme y cambiar a cada fotograma, y quien lo dibuja ya lee el atributo.
const SVG_PRESENTATION: [&str; 38] = [
    "clip-rule",
    "color",
    "color-interpolation-filters",
    "direction",
    "dominant-baseline",
    "fill",
    "fill-opacity",
    "fill-rule",
    "filter",
    "flood-color",
    "flood-opacity",
    "font-family",
    "font-size",
    "font-stretch",
    "font-style",
    "font-variant",
    "font-weight",
    "letter-spacing",
    "marker-end",
    "marker-mid",
    "marker-start",
    "mask-type",
    "paint-order",
    "stop-color",
    "stop-opacity",
    "stroke",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-opacity",
    "stroke-width",
    "text-anchor",
    "transform-origin",
    "vector-effect",
    "visibility",
    "word-spacing",
];

/// Los de geometria, que solo lo son en los elementos que la tienen.
fn svg_geometry(element: &str) -> &'static [&'static str] {
    match element {
        "rect" => &["x", "y", "rx", "ry"],
        "circle" => &["cx", "cy", "r"],
        "ellipse" => &["cx", "cy", "rx", "ry"],
        "image" | "foreignObject" | "svg" => &["x", "y"],
        _ => &[],
    }
}

fn svg_hints(e: &Element, css: &mut String) {
    let name = e.name.as_str();
    // En los de animacion, `fill` y los demas quieren decir otra cosa.
    if name.starts_with("animate") || &*name == "set" {
        return;
    }
    let geometry = svg_geometry(&name);
    for a in &e.attributes {
        let n = a.name.as_str();
        let v = a.value.trim();
        // Un `;` o una llave abririan otra declaracion.
        if (SVG_PRESENTATION.contains(&&*n) || geometry.contains(&&*n)) && !v.is_empty() && !v.contains([';', '{', '}', '!']) {
            // En los atributos, las longitudes del texto admiten un numero suelto, en px.
            let px = matches!(&*n, "font-size" | "letter-spacing" | "word-spacing") && v.parse::<f32>().is_ok();
            // Un parentesis o unas comillas sin cerrar valen hasta el final del atributo: no se
            // tragan las declaraciones siguientes.
            let v = crate::token::close_open_constructs(v);
            if &*n == "transform-origin" {
                let part = |p: &str| if p.parse::<f32>().is_ok() { format!("{p}px") } else { p.to_string() };
                let v = v.split_ascii_whitespace().map(part).collect::<Vec<_>>().join(" ");
                let _ = write!(css, "{}:{v};", &*n);
            } else {
                let _ = write!(css, "{}:{v}{};", &*n, if px { "px" } else { "" });
            }
        }
    }
}

fn svg_size_hints(e: &Element, css: &mut String) {
    for prop in ["width", "height"] {
        if let Some(v) = e.attr(prop).and_then(svg_length) {
            let _ = write!(css, "{prop}:{v};");
        }
    }
}

/// Si un `<source>` de un `<picture>` cuenta para su `<img>`: trae `srcset` y su medio y su tipo
/// se admiten.
#[doc(hidden)] // interno de rsm-engine
pub fn source_admitted(source: &Element, device: &Device) -> bool {
    // Como Chrome, el tipo cuenta sin parametros (`image/avif; foo=1`) y sin distinguir mayusculas.
    let known = |t: &str| {
        let t = t.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        matches!(
            &*t,
            "" | "image/png"
                | "image/x-png"
                | "image/apng"
                | "image/jpeg"
                | "image/jpg"
                | "image/pjpeg"
                | "image/gif"
                | "image/webp"
                | "image/avif"
                | "image/bmp"
                | "image/x-icon"
                | "image/vnd.microsoft.icon"
                | "image/svg+xml"
        )
    };
    source.attr("srcset").is_some() && source.attr("media").is_none_or(|m| MediaList::parse_str(m).matches(device)) && source.attr("type").is_none_or(known)
}

/// El `<picture>` del que es hijo `img`.
pub(crate) fn picture_of(doc: &Document, img: NodeId) -> Option<NodeId> {
    doc.get(img)?.parent().filter(|p| doc.element(*p).is_some_and(|p| p.is_html("picture")))
}

/// Algun `<source>` del `<picture>` de `img` depende de `media`.
#[doc(hidden)]
pub fn picks_by_media(doc: &Document, img: NodeId) -> bool {
    picture_of(doc, img).is_some_and(|p| doc.children(p).filter_map(|c| doc.element(c)).any(|s| s.is_html("source") && s.attr("media").is_some()))
}

/// El `<source>` del que un `<img>` toma ancho y alto: el que le toca de su `<picture>`, si trae
/// alguno de los dos.
fn sizing_source<'a>(doc: &'a Document, img: NodeId, device: &Device) -> Option<&'a Element> {
    let parent = picture_of(doc, img)?;
    let chosen = doc
        .children(parent)
        .take_while(|c| *c != img)
        .filter_map(|c| doc.element(c))
        .find(|s| s.is_html("source") && s.attr("srcset").is_some_and(|v| !v.trim().is_empty()) && source_admitted(s, device))?;
    let given = |n: &str| chosen.attr(n).is_some_and(|v| !v.is_empty());
    (given("width") || given("height")).then_some(chosen)
}

/// Declaraciones equivalentes a los atributos de presentacion del elemento, o cadena vacia.
pub(crate) fn presentational_hints(doc: &Document, node: NodeId, e: &Element, device: &Device, urls: Option<&UrlResolver>) -> String {
    let mut css = String::new();
    // `lang` es el idioma de las fuentes del elemento y de lo que lo hereda; vacio, ninguno.
    if let Some(l) = e.attr("lang").map(str::trim) {
        if l.is_empty() {
            css.push_str("-webkit-locale:auto;");
        } else if l.len() <= 35 && l.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
            let _ = write!(css, "-webkit-locale:\"{l}\";");
        }
    }
    if e.namespace == Namespace::Svg && &*e.name.as_str() == "svg" {
        // En SVG 2, `width` y `height` de `<svg>` son atributos de presentacion de las propiedades
        // CSS: el CSS del autor les gana, pero lo que no toque sigue valiendo (como en Chrome).
        svg_size_hints(e, &mut css);
        svg_hints(e, &mut css);
        return css;
    }
    if e.namespace == Namespace::Svg {
        // Lo mismo en `<rect>` y `<image>`.
        if matches!(&*e.name.as_str(), "rect" | "image") {
            svg_size_hints(e, &mut css);
        }
        svg_hints(e, &mut css);
        return css;
    }
    if e.namespace != Namespace::Html {
        return css;
    }
    let name = e.name.as_str();
    let name = &*name;
    let attr = |n: &str| e.attr(n);
    let mut put = |prop: &str, value: Option<String>| {
        if let Some(v) = value {
            let _ = write!(css, "{prop}:{v};");
        }
    };
    let dim = |n: &str| attr(n).and_then(|v| dimension(v, true));
    let nonzero = |n: &str| attr(n).and_then(|v| dimension(v, false));
    let color = |n: &str| attr(n).and_then(legacy_color);
    let px = |n: &str| attr(n).and_then(integer).filter(|v| *v >= 0).map(|v| format!("{v}px"));
    let lower = |n: &str| attr(n).map(|v| v.trim().to_ascii_lowercase());
    // `background`, ya contra la URL del documento: asi lo dan tambien los valores computados.
    let background = || {
        let v = attr("background").map(str::trim).filter(|v| !v.is_empty())?;
        Some(url(&urls.and_then(|r| (r.0)(v, None)).unwrap_or_else(|| v.to_string())))
    };
    let cell = matches!(name, "td" | "th");
    let row_group = matches!(name, "tr" | "thead" | "tbody" | "tfoot");
    match name {
        "body" => {
            put("background-color", color("bgcolor"));
            put("color", color("text"));
            put("background-image", background());
            for (side, names) in [
                ("top", ["marginheight", "topmargin"]),
                ("bottom", ["marginheight", "bottommargin"]),
                ("left", ["marginwidth", "leftmargin"]),
                ("right", ["marginwidth", "rightmargin"]),
            ] {
                put(&format!("margin-{side}"), names.iter().find_map(|n| px(n)));
            }
        }
        "table" => {
            put("width", nonzero("width"));
            put("height", dim("height"));
            put("background-color", color("bgcolor"));
            put("border-color", color("bordercolor"));
            put("background-image", background());
            put("border-spacing", px("cellspacing"));
            if let Some(b) = attr("border") {
                // Un valor no numerico equivale a 1.
                let w = integer(b).filter(|v| *v >= 0).unwrap_or(1);
                put("border-width", Some(format!("{w}px")));
                put("border-style", Some("outset".into()));
            }
            match lower("align").as_deref() {
                Some("center") => put("margin-inline", Some("auto".into())),
                Some(a @ ("left" | "right")) => put("float", Some(a.into())),
                _ => {}
            }
        }
        _ if cell || row_group || matches!(name, "col" | "colgroup" | "caption") => {
            if cell || matches!(name, "col" | "colgroup") {
                put("width", nonzero("width"));
            }
            if cell || name == "tr" {
                // La fila admite cero; la celda, no.
                put("height", if name == "tr" { dim("height") } else { nonzero("height") });
            }
            // La celda, la fila, sus grupos y las columnas, como en Chrome; el titulo, no.
            if name != "caption" {
                put("background-image", background());
            }
            put("background-color", color("bgcolor"));
            if cell && attr("nowrap").is_some() {
                put("white-space", Some("nowrap".into()));
            }
            match lower("align").as_deref() {
                Some(a @ ("left" | "right" | "justify")) => put("text-align", Some(a.into())),
                Some("center" | "middle") => put("text-align", Some("-webkit-center".into())),
                Some("top" | "bottom") if name == "caption" => put("caption-side", lower("align")),
                _ => {}
            }
            if let Some(v @ ("top" | "middle" | "bottom" | "baseline")) = lower("valign").as_deref() {
                put("vertical-align", Some(v.into()));
            }
            if cell {
                // `cellpadding` de la tabla que contiene a la celda.
                let table = doc.ancestors(node).take(3).find_map(|a| doc.element(a).filter(|a| a.is_html("table")));
                put("padding", table.and_then(|t| t.attr("cellpadding")).and_then(integer).filter(|v| *v >= 0).map(|v| format!("{v}px")));
            }
        }
        "img" | "object" | "embed" | "video" | "canvas" | "iframe" | "input" | "marquee" | "source" => {
            // De los campos, solo el de imagen tiene los atributos de una imagen.
            let image = name != "input" || lower("type").as_deref() == Some("image");
            let sized = if name == "img" { sizing_source(doc, node, device).unwrap_or(e) } else { e };
            let dim = |n: &str| sized.attr(n).and_then(|v| dimension(v, true));
            if image {
                put("width", dim("width"));
                put("height", dim("height"));
            }
            if image && matches!(name, "img" | "video" | "canvas" | "input") {
                // Como Chrome: valen el cero y los decimales; el lienzo solo entiende enteros.
                let side = |n: &str| match name {
                    "canvas" => attr(n).and_then(integer).filter(|v| *v >= 0).map(|v| v.to_string()),
                    _ => dim(n).and_then(|v| v.strip_suffix("px").map(String::from)),
                };
                if let (Some(w), Some(h)) = (side("width"), side("height")) {
                    put("aspect-ratio", Some(format!("auto {w} / {h}")));
                }
            }
            if image && matches!(name, "img" | "object" | "embed" | "input" | "marquee") {
                put("margin-inline", dim("hspace"));
                put("margin-block", dim("vspace"));
            }
            if image
                && matches!(name, "img" | "object" | "input")
                && let Some(b) = attr("border").and_then(integer).filter(|v| *v > 0)
            {
                put("border", Some(format!("{b}px solid")));
            }
            // Como Chrome, todo lo que no sea un numero distinto de cero lo deja sin ancho.
            if name == "iframe" && attr("frameborder").is_some_and(|v| integer(v).is_none_or(|n| n == 0)) {
                put("border-width", Some("0px".into()));
            }
            match lower("align").as_deref() {
                Some(a @ ("left" | "right")) => put("float", Some(a.into())),
                Some(a @ ("top" | "middle" | "bottom" | "baseline")) => {
                    put("vertical-align", Some(a.into()));
                }
                Some("texttop") => put("vertical-align", Some("text-top".into())),
                Some("absmiddle" | "abscenter") => put("vertical-align", Some("middle".into())),
                Some("absbottom") => put("vertical-align", Some("bottom".into())),
                _ => {}
            }
        }
        "font" => {
            put("color", color("color"));
            if let Some(face) = attr("face").filter(|f| !f.trim().is_empty()) {
                // Solo nombres que no rompan la declaracion.
                let safe = face.chars().all(|c| c.is_alphanumeric() || " ,-_'\"".contains(c));
                put("font-family", safe.then(|| face.into()));
            }
            if let Some(size) = attr("size") {
                let s = size.trim();
                let relative = s.starts_with(['+', '-']);
                if let Some(n) = integer(s) {
                    let n = if relative { n.saturating_add(3) } else { n }.clamp(1, 7);
                    let kw = ["x-small", "small", "medium", "large", "x-large", "xx-large", "xxx-large"];
                    put("font-size", Some(kw[(n - 1) as usize].into()));
                }
            }
        }
        "hr" => {
            put("width", dim("width"));
            put("color", color("color"));
            match lower("align").as_deref() {
                Some("left") => put("margin-left", Some("0".into())),
                Some("right") => put("margin-right", Some("0".into())),
                _ => {}
            }
            if let Some(size) = attr("size").and_then(integer).filter(|v| *v >= 0) {
                // Con borde de 1px por lado, la altura es el resto.
                put("height", Some(format!("{}px", (size - 2).max(0))));
                if size <= 1 {
                    put("border-bottom-width", Some("0".into()));
                }
            }
            if attr("noshade").is_some() || attr("color").is_some() {
                put("border-style", Some("solid".into()));
            }
        }
        "ul" | "ol" | "li" => {
            let ty = attr("type").map(str::trim).and_then(|t| {
                Some(match t {
                    "1" => "decimal",
                    "a" => "lower-alpha",
                    "A" => "upper-alpha",
                    "i" => "lower-roman",
                    "I" => "upper-roman",
                    _ => match t.to_ascii_lowercase().as_str() {
                        "disc" => "disc",
                        "circle" => "circle",
                        "square" => "square",
                        "none" => "none",
                        _ => return None,
                    },
                })
            });
            put("list-style-type", ty.map(Into::into));
        }
        "br" => {
            if let Some(c @ ("left" | "right" | "both" | "all")) = lower("clear").as_deref() {
                put("clear", Some(if c == "all" { "both" } else { c }.into()));
            }
        }
        "pre" if attr("wrap").is_some() => put("white-space", Some("pre-wrap".into())),
        "frameset" => {
            let gap = frameset_border(doc, node);
            put("grid-template-rows", attr("rows").map(|l| frameset_template(&frameset_tracks(l), gap)));
            put("grid-template-columns", attr("cols").map(|l| frameset_template(&frameset_tracks(l), gap)));
            put("gap", Some(format!("{gap}px")));
            put("background-color", color("bordercolor"));
            // El de nivel superior ocupa la ventana entera.
            if doc.ancestors(node).next().and_then(|p| doc.element(p)).is_some_and(|p| p.is_html("html")) {
                put("position", Some("fixed".into()));
                put("inset", Some("0".into()));
            }
        }
        _ => {}
    }
    css
}

/// Ancho del borde entre los marcos de un `<frameset>`: `border`, o 0 con `frameborder=0|no`; sin
/// ninguno, el del `<frameset>` que lo contiene, o 6px.
fn frameset_border(doc: &Document, node: NodeId) -> u32 {
    for n in std::iter::once(node).chain(doc.ancestors(node)) {
        let Some(e) = doc.element(n).filter(|e| e.is_html("frameset")) else { break };
        if let Some(b) = e.attr("border").and_then(integer).filter(|v| *v >= 0) {
            return (b as u32).min(10_000);
        }
        if e.attr("frameborder").is_some_and(|v| matches!(v.trim(), "0") || v.trim().eq_ignore_ascii_case("no")) {
            return 0;
        }
    }
    6
}

/// Pista de `rows`/`cols` de un `<frameset>`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FrameTrack {
    Px(f64),
    Percent(f64),
    /// `N*`: parte de lo que queda.
    Relative(f64),
}

/// Lista de dimensiones de `rows`/`cols`: `N` pixeles, `N%` porcentaje y `N*` relativa (`*` = 1).
/// Sin ninguna relativa, lo que sobra se reparte como hace Chrome: entre los porcentajes en
/// proporcion a su valor, o si no hay, entre los pixeles.
pub fn frameset_tracks(list: &str) -> Vec<FrameTrack> {
    let number = |s: &str| s.trim_end_matches(['%', '*']).trim().parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0);
    let mut tracks: Vec<FrameTrack> = list
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(100)
        .map(|s| match s.chars().last() {
            Some('*') => FrameTrack::Relative(number(s).unwrap_or(1.0)),
            Some('%') => FrameTrack::Percent(number(s).unwrap_or(0.0)),
            _ => FrameTrack::Px(number(s).unwrap_or(0.0)),
        })
        .collect();
    if !tracks.iter().any(|t| matches!(t, FrameTrack::Relative(_))) {
        let percent = tracks.iter().any(|t| matches!(t, FrameTrack::Percent(_)));
        for t in &mut tracks {
            *t = match *t {
                FrameTrack::Percent(n) => FrameTrack::Relative(n),
                FrameTrack::Px(n) if !percent => FrameTrack::Relative(n),
                t => t,
            };
        }
    }
    tracks
}

/// Las pistas como `grid-template-*`. Los porcentajes son de lo que dejan los bordes (`gap`).
pub fn frameset_template(tracks: &[FrameTrack], gap: u32) -> String {
    if tracks.is_empty() {
        return "minmax(0,1fr)".into();
    }
    let borders = gap as usize * (tracks.len() - 1);
    let list: Vec<String> = tracks
        .iter()
        .map(|t| match *t {
            FrameTrack::Px(n) => format!("{n}px"),
            FrameTrack::Percent(n) => format!("calc((100% - {borders}px) * {})", n / 100.0),
            FrameTrack::Relative(n) => format!("minmax(0,{n}fr)"),
        })
        .collect();
    list.join(" ")
}
