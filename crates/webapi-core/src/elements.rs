//! Clases `HTML*Element`, `SVGElement` y `MathMLElement` con sus atributos
//! reflejados, enlaces (`HyperlinkElementUtils`), tablas, `innerText` y el
//! resto de miembros de `HTMLElement`.

use crate::bind::*;
use crate::csp::{Trusted, trusted_text};
use crate::cx::{Cx, Res, UNDEF};
use crate::domcore::{self, get_attr, has_attr};
use crate::element::{find_attr, this_element};
use crate::exc::dom_err;
use rsm_dom::{Document, Namespace, NodeData, NodeId};
use rsm_js::{CallInfo, ClassId, HostResult, Runtime, Value};
use std::collections::HashMap;
use std::rc::Rc;

/// Forma de reflejar un atributo de contenido.
#[derive(Clone, Copy)]
pub(crate) enum R {
    /// Cadena.
    S(&'static str),
    /// URL resuelta contra la base.
    U(&'static str),
    /// Booleano (presencia).
    B(&'static str),
    /// Entero con valor por defecto.
    L(&'static str, i32),
    /// Entero no negativo con valor por defecto.
    Ul(&'static str, u32),
    /// Entero positivo (mayor que cero) con valor por defecto.
    Up(&'static str, u32),
    /// Enumerado: valores, valor si falta, valor si no es valido.
    E(&'static str, &'static [&'static str], &'static str, &'static str),
    /// `DOMTokenList`.
    T(&'static str),
    /// `crossOrigin`/`referrerPolicy` nulables enumerados.
    Cors(&'static str),
    /// Cadena que entra por Trusted Types como `TrustedHTML`, con el nombre del sumidero.
    Markup(&'static str, &'static str),
    /// URL que entra por Trusted Types como `TrustedScriptURL`, con el nombre del sumidero.
    ScriptUrl(&'static str, &'static str),
}

const FORM_ENCTYPES: &[&str] = &["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"];
const HYPERLINK: &[(&str, R)] = &[
    ("target", R::S("target")),
    ("download", R::S("download")),
    ("ping", R::S("ping")),
    ("rel", R::S("rel")),
    ("relList", R::T("rel")),
    ("referrerPolicy", R::S("referrerpolicy")),
];

/// (clase, padre, etiquetas, atributos reflejados).
type ClassDef = (&'static str, &'static str, &'static [&'static str], &'static [(&'static str, R)]);
pub(crate) const HTML_CLASSES: &[ClassDef] = &[
    (
        "HTMLAnchorElement",
        "HTMLElement",
        &["a"],
        &[
            ("hreflang", R::S("hreflang")),
            ("type", R::S("type")),
            ("name", R::S("name")),
            ("charset", R::S("charset")),
            ("coords", R::S("coords")),
            ("rev", R::S("rev")),
            ("shape", R::S("shape")),
        ],
    ),
    ("HTMLAreaElement", "HTMLElement", &["area"], &[("alt", R::S("alt")), ("coords", R::S("coords")), ("shape", R::S("shape")), ("noHref", R::B("nohref"))]),
    (
        "HTMLMediaElement",
        "HTMLElement",
        &[],
        &[
            ("src", R::U("src")),
            ("crossOrigin", R::Cors("crossorigin")),
            ("preload", R::E("preload", &["none", "metadata", "auto"], "auto", "auto")),
            ("autoplay", R::B("autoplay")),
            ("loop", R::B("loop")),
            ("controls", R::B("controls")),
            ("defaultMuted", R::B("muted")),
        ],
    ),
    ("HTMLAudioElement", "HTMLMediaElement", &["audio"], &[]),
    (
        "HTMLVideoElement",
        "HTMLMediaElement",
        &["video"],
        &[("width", R::Ul("width", 0)), ("height", R::Ul("height", 0)), ("poster", R::U("poster")), ("playsInline", R::B("playsinline"))],
    ),
    ("HTMLBRElement", "HTMLElement", &["br"], &[("clear", R::S("clear"))]),
    ("HTMLBaseElement", "HTMLElement", &["base"], &[("target", R::S("target"))]),
    (
        "HTMLBodyElement",
        "HTMLElement",
        &["body"],
        &[
            ("text", R::S("text")),
            ("link", R::S("link")),
            ("vLink", R::S("vlink")),
            ("aLink", R::S("alink")),
            ("bgColor", R::S("bgcolor")),
            ("background", R::S("background")),
        ],
    ),
    (
        "HTMLButtonElement",
        "HTMLElement",
        &["button"],
        &[
            ("disabled", R::B("disabled")),
            ("formEnctype", R::E("formenctype", FORM_ENCTYPES, "", "application/x-www-form-urlencoded")),
            ("formMethod", R::E("formmethod", &["get", "post", "dialog"], "", "get")),
            ("formNoValidate", R::B("formnovalidate")),
            ("formTarget", R::S("formtarget")),
            ("name", R::S("name")),
            ("type", R::E("type", &["submit", "reset", "button"], "submit", "submit")),
            ("value", R::S("value")),
            ("popoverTargetAction", R::E("popovertargetaction", &["toggle", "show", "hide"], "toggle", "toggle")),
        ],
    ),
    ("HTMLCanvasElement", "HTMLElement", &["canvas"], &[("width", R::Ul("width", 300)), ("height", R::Ul("height", 150))]),
    ("HTMLDataElement", "HTMLElement", &["data"], &[("value", R::S("value"))]),
    ("HTMLDataListElement", "HTMLElement", &["datalist"], &[]),
    ("HTMLDetailsElement", "HTMLElement", &["details"], &[("open", R::B("open")), ("name", R::S("name"))]),
    ("HTMLDialogElement", "HTMLElement", &["dialog"], &[("open", R::B("open"))]),
    ("HTMLDirectoryElement", "HTMLElement", &["dir"], &[("compact", R::B("compact"))]),
    ("HTMLDivElement", "HTMLElement", &["div"], &[("align", R::S("align"))]),
    ("HTMLDListElement", "HTMLElement", &["dl"], &[("compact", R::B("compact"))]),
    (
        "HTMLEmbedElement",
        "HTMLElement",
        &["embed"],
        &[("src", R::U("src")), ("type", R::S("type")), ("width", R::S("width")), ("height", R::S("height")), ("align", R::S("align")), ("name", R::S("name"))],
    ),
    ("HTMLFieldSetElement", "HTMLElement", &["fieldset"], &[("disabled", R::B("disabled")), ("name", R::S("name"))]),
    ("HTMLFontElement", "HTMLElement", &["font"], &[("color", R::S("color")), ("face", R::S("face")), ("size", R::S("size"))]),
    (
        "HTMLFormElement",
        "HTMLElement",
        &["form"],
        &[
            ("acceptCharset", R::S("accept-charset")),
            ("autocomplete", R::E("autocomplete", &["on", "off"], "on", "on")),
            ("enctype", R::E("enctype", FORM_ENCTYPES, "application/x-www-form-urlencoded", "application/x-www-form-urlencoded")),
            ("encoding", R::E("enctype", FORM_ENCTYPES, "application/x-www-form-urlencoded", "application/x-www-form-urlencoded")),
            ("method", R::E("method", &["get", "post", "dialog"], "get", "get")),
            ("name", R::S("name")),
            ("noValidate", R::B("novalidate")),
            ("target", R::S("target")),
            ("rel", R::S("rel")),
            ("relList", R::T("rel")),
        ],
    ),
    ("HTMLFrameSetElement", "HTMLElement", &["frameset"], &[("cols", R::S("cols")), ("rows", R::S("rows"))]),
    (
        "HTMLFrameElement",
        "HTMLElement",
        &["frame"],
        &[
            ("name", R::S("name")),
            ("scrolling", R::S("scrolling")),
            ("src", R::U("src")),
            ("frameBorder", R::S("frameborder")),
            ("longDesc", R::U("longdesc")),
            ("noResize", R::B("noresize")),
            ("marginHeight", R::S("marginheight")),
            ("marginWidth", R::S("marginwidth")),
        ],
    ),
    ("HTMLHeadingElement", "HTMLElement", &["h1", "h2", "h3", "h4", "h5", "h6"], &[("align", R::S("align"))]),
    ("HTMLHeadElement", "HTMLElement", &["head"], &[]),
    (
        "HTMLHRElement",
        "HTMLElement",
        &["hr"],
        &[("align", R::S("align")), ("color", R::S("color")), ("noShade", R::B("noshade")), ("size", R::S("size")), ("width", R::S("width"))],
    ),
    ("HTMLHtmlElement", "HTMLElement", &["html"], &[("version", R::S("version"))]),
    (
        "HTMLIFrameElement",
        "HTMLElement",
        &["iframe"],
        &[
            ("src", R::U("src")),
            ("srcdoc", R::Markup("srcdoc", "HTMLIFrameElement srcdoc")),
            ("name", R::S("name")),
            ("sandbox", R::T("sandbox")),
            ("allow", R::S("allow")),
            ("allowFullscreen", R::B("allowfullscreen")),
            ("width", R::S("width")),
            ("height", R::S("height")),
            ("referrerPolicy", R::S("referrerpolicy")),
            ("loading", R::E("loading", &["lazy", "eager"], "eager", "eager")),
            ("align", R::S("align")),
            ("scrolling", R::S("scrolling")),
            ("longDesc", R::U("longdesc")),
            ("marginHeight", R::S("marginheight")),
            ("marginWidth", R::S("marginwidth")),
            ("frameBorder", R::S("frameborder")),
        ],
    ),
    (
        "HTMLImageElement",
        "HTMLElement",
        &["img"],
        &[
            ("alt", R::S("alt")),
            ("src", R::U("src")),
            ("srcset", R::S("srcset")),
            ("sizes", R::S("sizes")),
            ("crossOrigin", R::Cors("crossorigin")),
            ("useMap", R::S("usemap")),
            ("isMap", R::B("ismap")),
            ("referrerPolicy", R::S("referrerpolicy")),
            ("decoding", R::E("decoding", &["sync", "async", "auto"], "auto", "auto")),
            ("loading", R::E("loading", &["lazy", "eager"], "eager", "eager")),
            ("fetchPriority", R::E("fetchpriority", &["high", "low", "auto"], "auto", "auto")),
            ("name", R::S("name")),
            ("align", R::S("align")),
            ("hspace", R::Ul("hspace", 0)),
            ("vspace", R::Ul("vspace", 0)),
            ("longDesc", R::U("longdesc")),
            ("border", R::S("border")),
            ("lowsrc", R::U("lowsrc")),
        ],
    ),
    (
        "HTMLInputElement",
        "HTMLElement",
        &["input"],
        &[
            ("accept", R::S("accept")),
            ("alt", R::S("alt")),
            ("autocomplete", R::S("autocomplete")),
            ("defaultChecked", R::B("checked")),
            ("dirName", R::S("dirname")),
            ("disabled", R::B("disabled")),
            ("formEnctype", R::E("formenctype", FORM_ENCTYPES, "", "application/x-www-form-urlencoded")),
            ("formMethod", R::E("formmethod", &["get", "post", "dialog"], "", "get")),
            ("formNoValidate", R::B("formnovalidate")),
            ("formTarget", R::S("formtarget")),
            ("webkitdirectory", R::B("webkitdirectory")),
            ("height", R::Ul("height", 0)),
            ("max", R::S("max")),
            ("maxLength", R::L("maxlength", -1)),
            ("min", R::S("min")),
            ("minLength", R::L("minlength", -1)),
            ("multiple", R::B("multiple")),
            ("name", R::S("name")),
            ("pattern", R::S("pattern")),
            ("placeholder", R::S("placeholder")),
            ("readOnly", R::B("readonly")),
            ("required", R::B("required")),
            ("size", R::Up("size", 20)),
            ("src", R::U("src")),
            ("step", R::S("step")),
            ("defaultValue", R::S("value")),
            ("width", R::Ul("width", 0)),
            ("align", R::S("align")),
            ("useMap", R::S("usemap")),
        ],
    ),
    ("HTMLLabelElement", "HTMLElement", &["label"], &[("htmlFor", R::S("for"))]),
    ("HTMLLegendElement", "HTMLElement", &["legend"], &[("align", R::S("align"))]),
    ("HTMLLIElement", "HTMLElement", &["li"], &[("value", R::L("value", 0)), ("type", R::S("type"))]),
    (
        "HTMLLinkElement",
        "HTMLElement",
        &["link"],
        &[
            ("href", R::U("href")),
            ("crossOrigin", R::Cors("crossorigin")),
            ("rel", R::S("rel")),
            ("relList", R::T("rel")),
            ("as", R::S("as")),
            ("media", R::S("media")),
            ("integrity", R::S("integrity")),
            ("hreflang", R::S("hreflang")),
            ("type", R::S("type")),
            ("referrerPolicy", R::S("referrerpolicy")),
            ("sizes", R::T("sizes")),
            ("imageSrcset", R::S("imagesrcset")),
            ("imageSizes", R::S("imagesizes")),
            ("disabled", R::B("disabled")),
            ("fetchPriority", R::E("fetchpriority", &["high", "low", "auto"], "auto", "auto")),
            ("blocking", R::T("blocking")),
            ("charset", R::S("charset")),
            ("rev", R::S("rev")),
            ("target", R::S("target")),
        ],
    ),
    ("HTMLMapElement", "HTMLElement", &["map"], &[("name", R::S("name"))]),
    ("HTMLMenuElement", "HTMLElement", &["menu"], &[("compact", R::B("compact"))]),
    (
        "HTMLMetaElement",
        "HTMLElement",
        &["meta"],
        &[("name", R::S("name")), ("httpEquiv", R::S("http-equiv")), ("content", R::S("content")), ("media", R::S("media")), ("scheme", R::S("scheme"))],
    ),
    ("HTMLMeterElement", "HTMLElement", &["meter"], &[]),
    ("HTMLModElement", "HTMLElement", &["ins", "del"], &[("cite", R::U("cite")), ("dateTime", R::S("datetime"))]),
    (
        "HTMLObjectElement",
        "HTMLElement",
        &["object"],
        &[
            ("data", R::U("data")),
            ("type", R::S("type")),
            ("name", R::S("name")),
            ("useMap", R::S("usemap")),
            ("width", R::S("width")),
            ("height", R::S("height")),
            ("align", R::S("align")),
            ("border", R::S("border")),
            ("archive", R::S("archive")),
            ("code", R::S("code")),
            ("declare", R::B("declare")),
            ("hspace", R::Ul("hspace", 0)),
            ("standby", R::S("standby")),
            ("vspace", R::Ul("vspace", 0)),
            ("codeBase", R::U("codebase")),
            ("codeType", R::S("codetype")),
        ],
    ),
    (
        "HTMLOListElement",
        "HTMLElement",
        &["ol"],
        &[("reversed", R::B("reversed")), ("start", R::L("start", 1)), ("type", R::S("type")), ("compact", R::B("compact"))],
    ),
    ("HTMLOptGroupElement", "HTMLElement", &["optgroup"], &[("disabled", R::B("disabled")), ("label", R::S("label"))]),
    ("HTMLOptionElement", "HTMLElement", &["option"], &[("disabled", R::B("disabled")), ("defaultSelected", R::B("selected"))]),
    ("HTMLOutputElement", "HTMLElement", &["output"], &[("htmlFor", R::T("for")), ("name", R::S("name"))]),
    ("HTMLParagraphElement", "HTMLElement", &["p"], &[("align", R::S("align"))]),
    (
        "HTMLParamElement",
        "HTMLElement",
        &["param"],
        &[("name", R::S("name")), ("value", R::S("value")), ("type", R::S("type")), ("valueType", R::S("valuetype"))],
    ),
    ("HTMLPictureElement", "HTMLElement", &["picture"], &[]),
    ("HTMLPreElement", "HTMLElement", &["pre", "listing", "xmp"], &[("width", R::L("width", 0))]),
    ("HTMLProgressElement", "HTMLElement", &["progress"], &[]),
    ("HTMLQuoteElement", "HTMLElement", &["q", "blockquote"], &[("cite", R::U("cite"))]),
    (
        "HTMLScriptElement",
        "HTMLElement",
        &["script"],
        &[
            ("src", R::ScriptUrl("src", "HTMLScriptElement src")),
            ("type", R::S("type")),
            ("noModule", R::B("nomodule")),
            ("defer", R::B("defer")),
            ("crossOrigin", R::Cors("crossorigin")),
            ("integrity", R::S("integrity")),
            ("referrerPolicy", R::S("referrerpolicy")),
            ("charset", R::S("charset")),
            ("event", R::S("event")),
            ("htmlFor", R::S("for")),
            ("fetchPriority", R::E("fetchpriority", &["high", "low", "auto"], "auto", "auto")),
            ("blocking", R::T("blocking")),
        ],
    ),
    (
        "HTMLSelectElement",
        "HTMLElement",
        &["select"],
        &[
            ("autocomplete", R::S("autocomplete")),
            ("disabled", R::B("disabled")),
            ("multiple", R::B("multiple")),
            ("name", R::S("name")),
            ("required", R::B("required")),
            ("size", R::Ul("size", 0)),
        ],
    ),
    (
        "HTMLSourceElement",
        "HTMLElement",
        &["source"],
        &[
            ("src", R::U("src")),
            ("type", R::S("type")),
            ("srcset", R::S("srcset")),
            ("sizes", R::S("sizes")),
            ("media", R::S("media")),
            ("width", R::Ul("width", 0)),
            ("height", R::Ul("height", 0)),
        ],
    ),
    ("HTMLSpanElement", "HTMLElement", &["span"], &[]),
    ("HTMLStyleElement", "HTMLElement", &["style"], &[("media", R::S("media")), ("type", R::S("type")), ("blocking", R::T("blocking"))]),
    ("HTMLTableCaptionElement", "HTMLElement", &["caption"], &[("align", R::S("align"))]),
    (
        "HTMLTableCellElement",
        "HTMLElement",
        &["td", "th"],
        &[
            ("headers", R::S("headers")),
            ("scope", R::E("scope", &["row", "col", "rowgroup", "colgroup"], "", "")),
            ("abbr", R::S("abbr")),
            ("align", R::S("align")),
            ("axis", R::S("axis")),
            ("height", R::S("height")),
            ("width", R::S("width")),
            ("ch", R::S("char")),
            ("chOff", R::S("charoff")),
            ("noWrap", R::B("nowrap")),
            ("vAlign", R::S("valign")),
            ("bgColor", R::S("bgcolor")),
        ],
    ),
    (
        "HTMLTableColElement",
        "HTMLElement",
        &["col", "colgroup"],
        &[("align", R::S("align")), ("ch", R::S("char")), ("chOff", R::S("charoff")), ("vAlign", R::S("valign")), ("width", R::S("width"))],
    ),
    (
        "HTMLTableElement",
        "HTMLElement",
        &["table"],
        &[
            ("align", R::S("align")),
            ("border", R::S("border")),
            ("frame", R::S("frame")),
            ("rules", R::S("rules")),
            ("summary", R::S("summary")),
            ("width", R::S("width")),
            ("bgColor", R::S("bgcolor")),
            ("cellPadding", R::S("cellpadding")),
            ("cellSpacing", R::S("cellspacing")),
        ],
    ),
    (
        "HTMLTableRowElement",
        "HTMLElement",
        &["tr"],
        &[("align", R::S("align")), ("ch", R::S("char")), ("chOff", R::S("charoff")), ("vAlign", R::S("valign")), ("bgColor", R::S("bgcolor"))],
    ),
    (
        "HTMLTableSectionElement",
        "HTMLElement",
        &["thead", "tbody", "tfoot"],
        &[("align", R::S("align")), ("ch", R::S("char")), ("chOff", R::S("charoff")), ("vAlign", R::S("valign"))],
    ),
    (
        "HTMLTemplateElement",
        "HTMLElement",
        &["template"],
        &[
            ("shadowRootMode", R::E("shadowrootmode", &["open", "closed"], "", "")),
            ("shadowRootDelegatesFocus", R::B("shadowrootdelegatesfocus")),
            ("shadowRootClonable", R::B("shadowrootclonable")),
            ("shadowRootSerializable", R::B("shadowrootserializable")),
            ("shadowRootSlotAssignment", R::E("shadowrootslotassignment", &["named", "manual"], "named", "named")),
        ],
    ),
    (
        "HTMLTextAreaElement",
        "HTMLElement",
        &["textarea"],
        &[
            ("autocomplete", R::S("autocomplete")),
            ("cols", R::Up("cols", 20)),
            ("dirName", R::S("dirname")),
            ("disabled", R::B("disabled")),
            ("maxLength", R::L("maxlength", -1)),
            ("minLength", R::L("minlength", -1)),
            ("name", R::S("name")),
            ("placeholder", R::S("placeholder")),
            ("readOnly", R::B("readonly")),
            ("required", R::B("required")),
            ("rows", R::Up("rows", 2)),
            ("wrap", R::S("wrap")),
        ],
    ),
    ("HTMLTimeElement", "HTMLElement", &["time"], &[("dateTime", R::S("datetime"))]),
    ("HTMLTitleElement", "HTMLElement", &["title"], &[]),
    (
        "HTMLTrackElement",
        "HTMLElement",
        &["track"],
        &[
            ("kind", R::E("kind", &["subtitles", "captions", "descriptions", "chapters", "metadata"], "subtitles", "metadata")),
            ("src", R::U("src")),
            ("srclang", R::S("srclang")),
            ("label", R::S("label")),
            ("default", R::B("default")),
        ],
    ),
    ("HTMLUListElement", "HTMLElement", &["ul"], &[("compact", R::B("compact")), ("type", R::S("type"))]),
    ("HTMLUnknownElement", "HTMLElement", &[], &[]),
];

/// "rules for parsing integers".
pub(crate) fn parse_int(s: &str) -> Option<i64> {
    let s = s.trim_start_matches(['\t', '\n', '\u{c}', '\r', ' ']);
    let (neg, rest) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let digits: &str = &rest[..rest.bytes().take_while(u8::is_ascii_digit).count()];
    if digits.is_empty() {
        return None;
    }
    let mut v: i64 = 0;
    for b in digits.bytes() {
        v = v.saturating_mul(10).saturating_add((b - b'0') as i64);
        if v > 1 << 40 {
            break;
        }
    }
    Some(if neg { -v } else { v })
}
/// "rules for parsing floating-point number values".
pub(crate) fn parse_float(s: &str) -> Option<f64> {
    let s = s.trim_start_matches(['\t', '\n', '\u{c}', '\r', ' ']);
    let end = s
        .char_indices()
        .take_while(|&(i, c)| c.is_ascii_digit() || c == '.' || c == 'e' || c == 'E' || ((c == '-' || c == '+') && (i == 0 || s[..i].ends_with(['e', 'E']))))
        .count();
    let mut t = &s[..end];
    while !t.is_empty() {
        if let Ok(v) = t.parse::<f64>()
            && v.is_finite()
        {
            return Some(if v == 0.0 { 0.0 } else { v });
        }
        t = &t[..t.len() - 1];
    }
    None
}

/// El lector de un atributo que es una URL: resuelta contra la base.
fn url_getter(a: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let Some(v) = get_attr(&cx.doc(), n, a) else { return sv(rt, "") };
        let out = match crate::page::resolve(cx, &v) {
            Some(u) => u.as_str().to_string(),
            None => v,
        };
        sv(rt, &out)
    }
}

/// El escritor de un atributo que es un sumidero de Trusted Types.
fn trusted_setter(a: &'static str, kind: Trusted, sink: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let v = trusted_text(cx, rt, call.arg(0), kind, sink)?;
        domcore::set_attribute(cx, rt, n, None, None, a, &v)?;
        UNDEF
    }
}

pub(crate) fn reflect(c: Cls, prop: &'static str, r: R) -> Cls {
    match r {
        R::S(a) => {
            let (g, s) = crate::element::reflect_str(a);
            c.accessor(prop, g, s)
        }
        R::Markup(a, sink) => {
            let (g, _) = crate::element::reflect_str(a);
            c.accessor(prop, g, trusted_setter(a, Trusted::Html, sink))
        }
        R::ScriptUrl(a, sink) => c.accessor(prop, url_getter(a), trusted_setter(a, Trusted::ScriptUrl, sink)),
        R::U(a) => c.accessor(prop, url_getter(a), move |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            let v = arg_str(cx, rt, call, 0)?;
            domcore::set_attribute(cx, rt, n, None, None, a, &v)?;
            UNDEF
        }),
        R::B(a) => c.accessor(
            prop,
            move |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                boolean(has_attr(&cx.doc(), n, a))
            },
            move |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                if to_bool(rt, call.arg(0)) {
                    domcore::set_attribute(cx, rt, n, None, None, a, "")?;
                } else {
                    domcore::remove_attribute(cx, rt, n, None, a)?;
                }
                UNDEF
            },
        ),
        R::L(a, def) => c.accessor(
            prop,
            move |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = get_attr(&cx.doc(), n, a).and_then(|s| parse_int(&s)).filter(|v| *v >= i32::MIN as i64 && *v <= i32::MAX as i64);
                let v = match v {
                    Some(v) if def == -1 && v < 0 => -1,
                    Some(v) => v,
                    None => def as i64,
                };
                num(v as f64)
            },
            move |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = to_i32(cx, rt, call.arg(0))?;
                if def == -1 && v < 0 {
                    return Err(dom_err(cx, rt, "IndexSizeError", "The value provided is negative."));
                }
                domcore::set_attribute(cx, rt, n, None, None, a, &v.to_string())?;
                UNDEF
            },
        ),
        R::Ul(a, def) | R::Up(a, def) => {
            let positive = matches!(r, R::Up(..));
            c.accessor(
                prop,
                move |cx, rt, call| {
                    let n = this_element(cx, rt, call)?;
                    let v = get_attr(&cx.doc(), n, a).and_then(|s| parse_int(&s)).filter(|v| *v >= if positive { 1 } else { 0 } && *v <= i32::MAX as i64);
                    num(v.unwrap_or(def as i64) as f64)
                },
                move |cx, rt, call| {
                    let n = this_element(cx, rt, call)?;
                    let v = to_u32(cx, rt, call.arg(0))?;
                    if positive && v == 0 {
                        return Err(dom_err(cx, rt, "IndexSizeError", "The value provided is 0, which is an invalid size."));
                    }
                    let v = if v > i32::MAX as u32 { def } else { v };
                    domcore::set_attribute(cx, rt, n, None, None, a, &v.to_string())?;
                    UNDEF
                },
            )
        }
        R::E(a, values, missing, invalid) => c.accessor(
            prop,
            move |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = get_attr(&cx.doc(), n, a);
                let out = match v {
                    None => missing,
                    Some(s) => values.iter().find(|x| x.eq_ignore_ascii_case(&s)).copied().unwrap_or(invalid),
                };
                sv(rt, out)
            },
            move |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                domcore::set_attribute(cx, rt, n, None, None, a, &v)?;
                UNDEF
            },
        ),
        R::T(a) => c.accessor(
            prop,
            move |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                crate::attrs::token_list(cx, rt, n, a, prop)
            },
            move |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                domcore::set_attribute(cx, rt, n, None, None, a, &v)?;
                UNDEF
            },
        ),
        R::Cors(a) => c.accessor(
            prop,
            move |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                match get_attr(&cx.doc(), n, a) {
                    None => Ok(Value::NULL),
                    Some(s) if s.eq_ignore_ascii_case("use-credentials") => sv(rt, "use-credentials"),
                    Some(_) => sv(rt, "anonymous"),
                }
            },
            move |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                if call.arg(0).is_null() {
                    domcore::remove_attribute(cx, rt, n, None, a)?;
                } else {
                    let v = arg_str(cx, rt, call, 0)?;
                    domcore::set_attribute(cx, rt, n, None, None, a, &v)?;
                }
                UNDEF
            },
        ),
    }
}

// ---- HyperlinkElementUtils ----

fn link_url(cx: &Cx, n: NodeId) -> Option<rsm_url::Url> {
    let href = get_attr(&cx.doc(), n, "href")?;
    crate::page::resolve(cx, &href)
}
fn link_part(which: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let u = link_url(cx, n);
        let v = match (&u, which) {
            (None, "href") => get_attr(&cx.doc(), n, "href").unwrap_or_default(),
            (None, "origin") => String::new(),
            (None, _) => String::new(),
            (Some(u), "href") => u.as_str().to_string(),
            (Some(u), "origin") => u.origin().serialize(),
            (Some(u), "protocol") => u.protocol().to_string(),
            (Some(u), "username") => u.username().to_string(),
            (Some(u), "password") => u.password().to_string(),
            (Some(u), "host") => u.host_port(),
            (Some(u), "hostname") => u.hostname().to_string(),
            (Some(u), "port") => u.port_str(),
            (Some(u), "pathname") => u.pathname().to_string(),
            (Some(u), "search") => u.search().to_string(),
            (Some(u), "hash") => u.hash().to_string(),
            _ => String::new(),
        };
        sv(rt, &v)
    }
}
fn link_set(which: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let v = arg_str(cx, rt, call, 0)?;
        if which == "href" {
            domcore::set_attribute(cx, rt, n, None, None, "href", &v)?;
            return UNDEF;
        }
        let Some(mut u) = link_url(cx, n) else { return UNDEF };
        if u.has_opaque_path() && matches!(which, "host" | "hostname" | "port" | "pathname") {
            return UNDEF;
        }
        match which {
            "protocol" => u.set_protocol(&v),
            "username" => u.set_username(&v),
            "password" => u.set_password(&v),
            "host" => u.set_host(&v),
            "hostname" => u.set_hostname(&v),
            "port" => u.set_port_str(&v),
            "pathname" => u.set_pathname(&v),
            "search" => u.set_search(&v),
            "hash" => u.set_hash(&v),
            _ => {}
        }
        let s = u.as_str().to_string();
        domcore::set_attribute(cx, rt, n, None, None, "href", &s)?;
        UNDEF
    }
}
fn hyperlink(mut c: Cls) -> Cls {
    for p in ["href", "protocol", "username", "password", "host", "hostname", "port", "pathname", "search", "hash"] {
        c = c.accessor(p, link_part(p), link_set(p));
    }
    c = c.getter("origin", link_part("origin")).method("toString", 0, link_part("href"));
    for &(p, r) in HYPERLINK {
        c = reflect(c, p, r);
    }
    c
}

// ---- HTMLElement ----

/// Elementos enfocables por defecto (tabIndex 0).
pub(crate) fn default_focusable(d: &Document, n: NodeId) -> bool {
    let Some(e) = d.element(n) else { return false };
    if e.namespace != Namespace::Html {
        return e.namespace == Namespace::Svg && *e.name.as_str() == *"a" && e.attributes.iter().any(|a| *a.name.as_str() == *"href");
    }
    match &*e.name.as_str() {
        "a" | "area" => e.attr("href").is_some(),
        "button" | "select" | "textarea" | "iframe" => true,
        "input" => !e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("hidden")),
        "summary" => d.get(n).and_then(|x| x.parent()).is_some_and(|p| {
            d.element(p).is_some_and(|pe| pe.is_html("details")) && d.children(p).find(|&c| d.element(c).is_some_and(|x| x.is_html("summary"))) == Some(n)
        }),
        _ => e.attr("contenteditable").is_some_and(|v| !v.eq_ignore_ascii_case("false")),
    }
}
pub(crate) fn tab_index(d: &Document, n: NodeId) -> i32 {
    match get_attr(d, n, "tabindex").and_then(|s| parse_int(&s)) {
        Some(v) if v >= i32::MIN as i64 && v <= i32::MAX as i64 => v as i32,
        _ => {
            if default_focusable(d, n) {
                0
            } else {
                -1
            }
        }
    }
}

const BLOCKISH: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "details",
    "dialog",
    "dd",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "tr",
    "ul",
    "summary",
    "caption",
];

/// `innerText` sin estilos: omite contenido no renderizado y pone saltos de linea en `<br>` y
/// alrededor de bloques, segun las etiquetas. Con estilos manda [`crate::inner_text`].
pub(crate) fn approximate_text(d: &Document, n: NodeId) -> String {
    let mut out = String::new();
    let mut stack: Vec<(NodeId, bool)> = d.children(n).collect::<Vec<_>>().into_iter().rev().map(|c| (c, false)).collect();
    while let Some((c, closing)) = stack.pop() {
        if closing {
            if !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
            }
            continue;
        }
        match d.get(c).map(|x| &x.data) {
            Some(NodeData::Text(t)) => {
                let pre = d.ancestors(c).any(|a| d.element(a).is_some_and(|e| e.is_html("pre") || e.is_html("textarea")));
                if pre {
                    out.push_str(t);
                } else {
                    let mut last_space = out.ends_with(' ') || out.ends_with('\n') || out.is_empty();
                    for ch in t.chars() {
                        if ch.is_ascii_whitespace() {
                            if !last_space {
                                out.push(' ');
                                last_space = true;
                            }
                        } else {
                            out.push(ch);
                            last_space = false;
                        }
                    }
                }
            }
            Some(NodeData::Element(e)) => {
                let name = e.name.as_str();
                if e.namespace == Namespace::Html && matches!(&*name, "script" | "style" | "template" | "noscript" | "head" | "title")
                    || e.namespace == Namespace::Svg && matches!(&*name, "title" | "desc" | "metadata" | "style" | "script")
                    || e.attr("hidden").is_some()
                {
                    continue;
                }
                if e.is_html("br") {
                    while out.ends_with(' ') {
                        out.pop();
                    }
                    out.push('\n');
                    continue;
                }
                let block = match e.namespace {
                    Namespace::Html => BLOCKISH.contains(&&*name),
                    // Chrome separa el texto de SVG en su propia linea.
                    Namespace::Svg => &*name == "text",
                    Namespace::MathMl | Namespace::Other => false,
                };
                if block {
                    while out.ends_with(' ') {
                        out.pop();
                    }
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    stack.push((c, true));
                } else if (e.is_html("td") || e.is_html("th")) && !out.is_empty() && !out.ends_with('\n') && !out.ends_with('\t') {
                    out.push('\t');
                }
                let kids: Vec<NodeId> = d.children(c).collect();
                for k in kids.into_iter().rev() {
                    stack.push((k, false));
                }
            }
            _ => {}
        }
    }
    let t = out.trim_end_matches([' ', '\n']).trim_start_matches(' ');
    t.to_string()
}

fn inner_text_set(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let v = if call.arg(0).is_null() { String::new() } else { arg_str(cx, rt, call, 0)? };
    set_inner_text(cx, rt, n, &v)
}

pub(crate) fn set_inner_text(cx: &Cx, rt: &mut Runtime, n: NodeId, v: &str) -> HostResult {
    domcore::check_capacity(cx, rt, v.len() / 2 + 2)?;
    let frag = cx.doc_mut().create(NodeData::DocumentFragment);
    cx.s.borrow_mut().pending_free.push(frag);
    let mut first = true;
    for line in v.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if !first {
            let br = domcore::create_element(cx, rt, Namespace::Html, "br")?;
            domcore::append(cx, rt, br, frag)?;
        }
        first = false;
        if !line.is_empty() {
            let t = cx.doc_mut().create_text(line);
            domcore::append(cx, rt, t, frag)?;
        }
    }
    domcore::replace_all(cx, rt, Some(frag), n)?;
    UNDEF
}

fn html_element_class(cx: &Rc<Cx>, reg: &Reg) -> Cls {
    let mut c = crate::popover::element_members(Cls::new(cx, "HTMLElement").parent(reg.get("Element")));
    for (p, r) in [
        ("title", R::S("title")),
        ("lang", R::S("lang")),
        ("dir", R::E("dir", &["ltr", "rtl", "auto"], "", "")),
        ("hidden", R::B("hidden")),
        ("accessKey", R::S("accesskey")),
        ("inert", R::B("inert")),
        ("autofocus", R::B("autofocus")),
        ("nonce", R::S("nonce")),
        ("enterKeyHint", R::E("enterkeyhint", &["enter", "done", "go", "next", "previous", "search", "send"], "", "")),
        ("inputMode", R::E("inputmode", &["none", "text", "tel", "url", "email", "numeric", "decimal", "search"], "", "")),
        ("autocapitalize", R::S("autocapitalize")),
    ] {
        c = reflect(c, p, r);
    }
    c = c
        .accessor(
            "translate",
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let d = cx.doc();
                let mut cur = Some(n);
                while let Some(x) = cur {
                    if let Some(v) = get_attr(&d, x, "translate") {
                        if v.eq_ignore_ascii_case("no") {
                            return boolean(false);
                        }
                        if v.is_empty() || v.eq_ignore_ascii_case("yes") {
                            return boolean(true);
                        }
                    }
                    cur = d.get(x).and_then(|y| y.parent()).filter(|&p| d.element(p).is_some());
                }
                boolean(true)
            },
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = if to_bool(rt, call.arg(0)) { "yes" } else { "no" };
                domcore::set_attribute(cx, rt, n, None, None, "translate", v)?;
                UNDEF
            },
        )
        .accessor(
            "spellcheck",
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = get_attr(&cx.doc(), n, "spellcheck");
                boolean(!v.is_some_and(|s| s.eq_ignore_ascii_case("false")))
            },
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = if to_bool(rt, call.arg(0)) { "true" } else { "false" };
                domcore::set_attribute(cx, rt, n, None, None, "spellcheck", v)?;
                UNDEF
            },
        )
        .accessor(
            "draggable",
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let d = cx.doc();
                let v = get_attr(&d, n, "draggable");
                let def = d.element(n).is_some_and(|e| e.is_html("img") || (e.is_html("a") && e.attr("href").is_some()));
                boolean(match v.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    Some("true") => true,
                    Some("false") => false,
                    _ => def,
                })
            },
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = if to_bool(rt, call.arg(0)) { "true" } else { "false" };
                domcore::set_attribute(cx, rt, n, None, None, "draggable", v)?;
                UNDEF
            },
        )
        .accessor(
            "tabIndex",
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                num(tab_index(&cx.doc(), n) as f64)
            },
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = to_i32(cx, rt, call.arg(0))?;
                domcore::set_attribute(cx, rt, n, None, None, "tabindex", &v.to_string())?;
                UNDEF
            },
        )
        .accessor(
            "contentEditable",
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = get_attr(&cx.doc(), n, "contenteditable").map(|s| s.to_ascii_lowercase());
                let out = match v.as_deref() {
                    Some("" | "true") => "true",
                    Some("false") => "false",
                    Some("plaintext-only") => "plaintext-only",
                    _ => "inherit",
                };
                sv(rt, out)
            },
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?.to_ascii_lowercase();
                match v.as_str() {
                    "inherit" => {
                        domcore::remove_attribute(cx, rt, n, None, "contenteditable")?;
                    }
                    "true" | "false" | "plaintext-only" => domcore::set_attribute(cx, rt, n, None, None, "contenteditable", &v)?,
                    _ => return Err(dom_err(cx, rt, "SyntaxError", "The value provided is not 'true', 'false', 'plaintext-only', or 'inherit'.")),
                }
                UNDEF
            },
        )
        .getter("isContentEditable", |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            boolean(is_editable(&cx.doc(), n))
        })
        .accessor(
            "innerText",
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let t = crate::inner_text::inner_text(cx, n);
                sv(rt, &t)
            },
            inner_text_set,
        )
        .accessor(
            "outerText",
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let t = crate::inner_text::inner_text(cx, n);
                sv(rt, &t)
            },
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                let Some(p) = domcore::parent(&cx.doc(), n) else {
                    return Err(dom_err(cx, rt, "NoModificationAllowedError", "The element has no parent."));
                };
                domcore::check_capacity(cx, rt, 1)?;
                let t = cx.doc_mut().create_text(v);
                domcore::replace(cx, rt, n, t, p)?;
                UNDEF
            },
        )
        .getter("dataset", crate::attrs::dataset_get)
        .method("click", 0, crate::forms::click_method)
        .method("focus", 0, crate::focus::focus_method)
        .method("blur", 0, crate::focus::blur_method);
    c = (crate::areas::areas().style_mixin)(c);
    c = crate::geometry::offset_mixin(c);
    crate::events::handler_props(c, crate::events::GLOBAL_HANDLERS)
}

/// El elemento es editable (`contenteditable` heredado o `designMode`).
pub(crate) fn is_editable(d: &Document, n: NodeId) -> bool {
    let mut cur = Some(n);
    while let Some(x) = cur {
        if let Some(v) = get_attr(d, x, "contenteditable") {
            let v = v.to_ascii_lowercase();
            if v.is_empty() || v == "true" || v == "plaintext-only" {
                return true;
            }
            if v == "false" {
                return false;
            }
        }
        cur = d.get(x).and_then(|y| y.parent()).filter(|&p| d.element(p).is_some());
    }
    d.design_mode && d.is_connected(n) && !d.is_shadow_root(d.root_of(n))
}

/// La raiz de una zona editable por `contenteditable`: su padre no lo es.
pub(crate) fn is_editing_host(d: &Document, n: NodeId) -> bool {
    let parent = d.get(n).and_then(|x| x.parent()).filter(|&p| d.element(p).is_some());
    get_attr(d, n, "contenteditable").is_some() && is_editable(d, n) && !parent.is_some_and(|p| is_editable(d, p))
}

/// La raiz editable que contiene a `n`, sin contar `designMode`.
pub(crate) fn editing_host_of(d: &Document, n: NodeId) -> Option<NodeId> {
    let start = if d.element(n).is_some() { n } else { d.get(n)?.parent()? };
    std::iter::once(start).chain(d.ancestors(start)).find(|&e| is_editing_host(d, e))
}

// ---- tablas ----

fn table_child(d: &Document, t: NodeId, name: &str) -> Option<NodeId> {
    d.children(t).find(|&c| d.element(c).is_some_and(|e| e.is_html(name)))
}
fn table_get(name: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let r = table_child(&cx.doc(), n, name);
        cx.wrap_opt(rt, r)
    }
}
fn table_set(name: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let new = if call.arg(0).is_null() { None } else { Some(crate::node::arg_node(cx, rt, call, 0, name)?) };
        if let Some(x) = new
            && !cx.doc().element(x).is_some_and(|e| e.is_html(name))
        {
            return Err(dom_err(cx, rt, "HierarchyRequestError", "Not the right element type."));
        }
        let old = table_child(&cx.doc(), n, name);
        if let Some(old) = old {
            domcore::remove(cx, rt, old, false)?;
        }
        if let Some(x) = new {
            let before = {
                let d = cx.doc();
                match name {
                    "caption" => d.get(n).and_then(|y| y.first_child()),
                    "thead" => d.children(n).find(|&c| d.element(c).is_some_and(|e| !(e.is_html("caption") || e.is_html("colgroup")))),
                    _ => None,
                }
            };
            domcore::pre_insert(cx, rt, x, n, before)?;
        }
        UNDEF
    }
}
fn table_create(name: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let existing = table_child(&cx.doc(), n, name);
        if let Some(x) = existing {
            return cx.wrap(rt, x);
        }
        let x = domcore::create_element(cx, rt, Namespace::Html, name)?;
        let before = {
            let d = cx.doc();
            match name {
                "caption" => d.get(n).and_then(|y| y.first_child()),
                "thead" => d.children(n).find(|&c| d.element(c).is_some_and(|e| !(e.is_html("caption") || e.is_html("colgroup")))),
                _ => None,
            }
        };
        domcore::pre_insert(cx, rt, x, n, before)?;
        cx.wrap(rt, x)
    }
}
fn table_delete(name: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let existing = table_child(&cx.doc(), n, name);
        if let Some(x) = existing {
            domcore::remove(cx, rt, x, false)?;
        }
        UNDEF
    }
}
fn insert_row(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let idx = if call.arg(0).is_undefined() { -1 } else { to_i32(cx, rt, call.arg(0))? };
    let is_table = cx.doc().element(n).is_some_and(|e| e.is_html("table"));
    let rows: Vec<NodeId> = if is_table {
        crate::forms::table_rows(&cx.doc(), n)
    } else {
        cx.doc().children(n).filter(|&c| cx.doc().element(c).is_some_and(|e| e.is_html("tr"))).collect()
    };
    if idx < -1 || idx > rows.len() as i32 {
        return Err(dom_err(cx, rt, "IndexSizeError", "The index provided is out of range."));
    }
    let tr = domcore::create_element(cx, rt, Namespace::Html, "tr")?;
    if !is_table {
        let before = if idx == -1 || idx as usize == rows.len() { None } else { Some(rows[idx as usize]) };
        domcore::pre_insert(cx, rt, tr, n, before)?;
    } else if rows.is_empty() {
        let last_body = {
            let d = cx.doc();
            d.children(n).filter(|&c| d.element(c).is_some_and(|e| e.is_html("tbody"))).last()
        };
        match last_body {
            Some(b) => domcore::pre_insert(cx, rt, tr, b, None)?,
            None => {
                let b = domcore::create_element(cx, rt, Namespace::Html, "tbody")?;
                domcore::append(cx, rt, tr, b)?;
                domcore::pre_insert(cx, rt, b, n, None)?;
            }
        }
    } else if idx == -1 || idx as usize == rows.len() {
        let last = rows[rows.len() - 1];
        let p = domcore::parent(&cx.doc(), last).unwrap_or(n);
        domcore::pre_insert(cx, rt, tr, p, None)?;
    } else {
        let r = rows[idx as usize];
        let p = domcore::parent(&cx.doc(), r).unwrap_or(n);
        domcore::pre_insert(cx, rt, tr, p, Some(r))?;
    }
    cx.wrap(rt, tr)
}
fn delete_row(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let idx = to_i32(cx, rt, call.arg(0))?;
    let is_table = cx.doc().element(n).is_some_and(|e| e.is_html("table"));
    let rows: Vec<NodeId> = if is_table {
        crate::forms::table_rows(&cx.doc(), n)
    } else {
        cx.doc().children(n).filter(|&c| cx.doc().element(c).is_some_and(|e| e.is_html("tr"))).collect()
    };
    let target = if idx == -1 {
        rows.last().copied()
    } else if idx < 0 || idx as usize >= rows.len() {
        return Err(dom_err(cx, rt, "IndexSizeError", "The index provided is out of range."));
    } else {
        Some(rows[idx as usize])
    };
    if let Some(t) = target {
        domcore::remove(cx, rt, t, false)?;
    }
    UNDEF
}
fn cells(d: &Document, tr: NodeId) -> Vec<NodeId> {
    d.children(tr).filter(|&c| d.element(c).is_some_and(|e| e.is_html("td") || e.is_html("th"))).collect()
}

fn class_extras(cx: &Rc<Cx>, name: &str, c: Cls) -> Cls {
    match name {
        "HTMLAnchorElement" => hyperlink(c).accessor(
            "text",
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let t = cx.doc().text_content(n);
                sv(rt, &t)
            },
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                domcore::string_replace_all(cx, rt, n, &v)?;
                UNDEF
            },
        ),
        "HTMLAreaElement" => hyperlink(c),
        "HTMLMediaElement" => (crate::areas::areas().media_element)(c),
        "HTMLVideoElement" => (crate::areas::areas().fullscreen_video)((crate::areas::areas().media_video)(c)),
        "HTMLTrackElement" => (crate::areas::areas().media_track_element)(c),
        "HTMLBaseElement" => c.accessor(
            "href",
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = get_attr(&cx.doc(), n, "href").unwrap_or_default();
                let u = crate::page::doc_url(cx);
                let out = rsm_url::Url::parse_with_base(&v, Some(&u)).map(|x| x.as_str().to_string()).unwrap_or(v);
                sv(rt, &out)
            },
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                domcore::set_attribute(cx, rt, n, None, None, "href", &v)?;
                UNDEF
            },
        ),
        "HTMLBodyElement" | "HTMLFrameSetElement" => crate::events::handler_props(c, crate::events::WINDOW_HANDLERS),
        "HTMLCanvasElement" => c.method("getContext", 1, |cx, rt, call| {
            this_element(cx, rt, call)?;
            need(cx, rt, call, 1, "getContext")?;
            arg_str(cx, rt, call, 0)?;
            // No hay contextos de dibujo: el estandar devuelve null para tipos no soportados.
            Ok(Value::NULL)
        }),
        "HTMLTemplateElement" => c.getter("content", |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            let existing = cx.doc().element(n).and_then(|e| e.template_contents);
            let frag = match existing {
                Some(f) => f,
                None => {
                    domcore::check_capacity(cx, rt, 1)?;
                    let f = cx.doc_mut().create(NodeData::DocumentFragment);
                    if let Some(e) = cx.doc_mut().element_mut(n) {
                        e.template_contents = Some(f);
                    }
                    f
                }
            };
            cx.s.borrow_mut().template_of.insert(frag, n);
            cx.wrap(rt, frag)
        }),
        "HTMLTitleElement" => c.accessor(
            "text",
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let t = domcore::child_text(&cx.doc(), n);
                sv(rt, &t)
            },
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                domcore::string_replace_all(cx, rt, n, &v)?;
                UNDEF
            },
        ),
        "HTMLMapElement" => c.getter("areas", |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            crate::collections::cached_collection(cx, rt, n, "areas", crate::collections::CollKind::Areas)
        }),
        "HTMLDataListElement" => c.getter("options", |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            crate::collections::cached_collection(cx, rt, n, "options", crate::collections::CollKind::DatalistOptions)
        }),
        "HTMLTableElement" => c
            .accessor("caption", table_get("caption"), table_set("caption"))
            .accessor("tHead", table_get("thead"), table_set("thead"))
            .accessor("tFoot", table_get("tfoot"), table_set("tfoot"))
            .method("createCaption", 0, table_create("caption"))
            .method("deleteCaption", 0, table_delete("caption"))
            .method("createTHead", 0, table_create("thead"))
            .method("deleteTHead", 0, table_delete("thead"))
            .method("createTFoot", 0, table_create("tfoot"))
            .method("deleteTFoot", 0, table_delete("tfoot"))
            .method("createTBody", 0, |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let b = domcore::create_element(cx, rt, Namespace::Html, "tbody")?;
                let after = {
                    let d = cx.doc();
                    d.children(n).filter(|&c| d.element(c).is_some_and(|e| e.is_html("tbody"))).last().and_then(|l| d.get(l).and_then(|x| x.next_sibling()))
                };
                let has_body = cx.doc().children(n).any(|c| cx.doc().element(c).is_some_and(|e| e.is_html("tbody")));
                domcore::pre_insert(cx, rt, b, n, if has_body { after } else { None })?;
                cx.wrap(rt, b)
            })
            .getter("tBodies", |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                crate::collections::cached_collection(cx, rt, n, "tBodies", crate::collections::CollKind::Bodies)
            })
            .getter("rows", |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                crate::collections::cached_collection(cx, rt, n, "rows", crate::collections::CollKind::Rows)
            })
            .method("insertRow", 0, insert_row)
            .method("deleteRow", 1, delete_row),
        "HTMLTableSectionElement" => c
            .getter("rows", |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                crate::collections::cached_collection(cx, rt, n, "rows", crate::collections::CollKind::Rows)
            })
            .method("insertRow", 0, insert_row)
            .method("deleteRow", 1, delete_row),
        "HTMLTableRowElement" => c
            .getter("cells", |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                crate::collections::cached_collection(cx, rt, n, "cells", crate::collections::CollKind::Cells)
            })
            .getter("rowIndex", |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let d = cx.doc();
                let table = d.ancestors(n).find(|&a| d.element(a).is_some_and(|e| e.is_html("table")));
                let i = table.and_then(|t| crate::forms::table_rows(&d, t).iter().position(|&r| r == n));
                num(i.map_or(-1.0, |i| i as f64))
            })
            .getter("sectionRowIndex", |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let d = cx.doc();
                let p = d.get(n).and_then(|x| x.parent());
                let i = p.and_then(|p| d.children(p).filter(|&c| d.element(c).is_some_and(|e| e.is_html("tr"))).position(|r| r == n));
                num(i.map_or(-1.0, |i| i as f64))
            })
            .method("insertCell", 0, |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let idx = if call.arg(0).is_undefined() { -1 } else { to_i32(cx, rt, call.arg(0))? };
                let cs = cells(&cx.doc(), n);
                if idx < -1 || idx > cs.len() as i32 {
                    return Err(dom_err(cx, rt, "IndexSizeError", "The index provided is out of range."));
                }
                let td = domcore::create_element(cx, rt, Namespace::Html, "td")?;
                let before = if idx == -1 || idx as usize == cs.len() { None } else { Some(cs[idx as usize]) };
                domcore::pre_insert(cx, rt, td, n, before)?;
                cx.wrap(rt, td)
            })
            .method("deleteCell", 1, |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let idx = to_i32(cx, rt, call.arg(0))?;
                let cs = cells(&cx.doc(), n);
                let t = if idx == -1 {
                    cs.last().copied()
                } else if idx < 0 || idx as usize >= cs.len() {
                    return Err(dom_err(cx, rt, "IndexSizeError", "The index provided is out of range."));
                } else {
                    Some(cs[idx as usize])
                };
                if let Some(t) = t {
                    domcore::remove(cx, rt, t, false)?;
                }
                UNDEF
            }),
        "HTMLTableCellElement" => c
            .accessor(
                "colSpan",
                |cx, rt, call| {
                    let n = this_element(cx, rt, call)?;
                    let v = get_attr(&cx.doc(), n, "colspan").and_then(|s| parse_int(&s)).filter(|&v| v > 0).map_or(1, |v| v.min(1000));
                    num(v as f64)
                },
                |cx, rt, call| {
                    let n = this_element(cx, rt, call)?;
                    let v = to_u32(cx, rt, call.arg(0))?;
                    let v = if v == 0 || v > i32::MAX as u32 { 1 } else { v };
                    domcore::set_attribute(cx, rt, n, None, None, "colspan", &v.to_string())?;
                    UNDEF
                },
            )
            .accessor(
                "rowSpan",
                |cx, rt, call| {
                    let n = this_element(cx, rt, call)?;
                    let v = get_attr(&cx.doc(), n, "rowspan").and_then(|s| parse_int(&s)).filter(|&v| v >= 0).map_or(1, |v| v.min(65534));
                    num(v as f64)
                },
                |cx, rt, call| {
                    let n = this_element(cx, rt, call)?;
                    let v = to_u32(cx, rt, call.arg(0))?;
                    let v = if v > i32::MAX as u32 { 1 } else { v };
                    domcore::set_attribute(cx, rt, n, None, None, "rowspan", &v.to_string())?;
                    UNDEF
                },
            )
            .getter("cellIndex", |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let d = cx.doc();
                let p = d.get(n).and_then(|x| x.parent()).filter(|&p| d.element(p).is_some_and(|e| e.is_html("tr")));
                let i = p.and_then(|p| cells(&d, p).iter().position(|&c| c == n));
                num(i.map_or(-1.0, |i| i as f64))
            }),
        "HTMLTableColElement" => c.accessor(
            "span",
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = get_attr(&cx.doc(), n, "span").and_then(|s| parse_int(&s)).filter(|&v| v > 0).map_or(1, |v| v.min(1000));
                num(v as f64)
            },
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = to_u32(cx, rt, call.arg(0))?;
                let v = if v == 0 || v > i32::MAX as u32 { 1 } else { v };
                domcore::set_attribute(cx, rt, n, None, None, "span", &v.to_string())?;
                UNDEF
            },
        ),
        "HTMLImageElement" => crate::forms::image_extras(c),
        "HTMLLinkElement" | "HTMLStyleElement" => (crate::areas::areas().sheet_owner_mixin)(c),
        "HTMLScriptElement" => crate::scripts::script_mixin(c),
        "HTMLDialogElement" | "HTMLDetailsElement" => crate::forms::dialog_details_extras(name, c),
        "HTMLButtonElement" => crate::popover::invoker_members(crate::forms::form_extras(name, c)),
        "HTMLInputElement" => (crate::areas::areas().files_input)(crate::popover::invoker_members(crate::forms::form_extras(name, c))),
        _ => {
            let _ = cx;
            crate::forms::form_extras(name, c)
        }
    }
}

/// Interfaces intermedias y de elementos de SVG, cada una tras su padre.
const SVG_INTERFACES: &[(&str, &str)] = &[
    ("SVGGeometryElement", "SVGGraphicsElement"),
    ("SVGPathElement", "SVGGeometryElement"),
    ("SVGRectElement", "SVGGeometryElement"),
    ("SVGCircleElement", "SVGGeometryElement"),
    ("SVGEllipseElement", "SVGGeometryElement"),
    ("SVGLineElement", "SVGGeometryElement"),
    ("SVGPolylineElement", "SVGGeometryElement"),
    ("SVGPolygonElement", "SVGGeometryElement"),
    ("SVGGElement", "SVGGraphicsElement"),
    ("SVGDefsElement", "SVGGraphicsElement"),
    ("SVGUseElement", "SVGGraphicsElement"),
    ("SVGImageElement", "SVGGraphicsElement"),
    ("SVGForeignObjectElement", "SVGGraphicsElement"),
    ("SVGSwitchElement", "SVGGraphicsElement"),
    ("SVGAElement", "SVGGraphicsElement"),
    ("SVGSymbolElement", "SVGGraphicsElement"),
    ("SVGTextContentElement", "SVGGraphicsElement"),
    ("SVGTextPositioningElement", "SVGTextContentElement"),
    ("SVGTextElement", "SVGTextPositioningElement"),
    ("SVGTSpanElement", "SVGTextPositioningElement"),
    ("SVGTextPathElement", "SVGTextContentElement"),
    ("SVGClipPathElement", "SVGElement"),
    ("SVGMaskElement", "SVGElement"),
    ("SVGPatternElement", "SVGElement"),
    ("SVGMarkerElement", "SVGElement"),
    ("SVGGradientElement", "SVGElement"),
    ("SVGLinearGradientElement", "SVGGradientElement"),
    ("SVGRadialGradientElement", "SVGGradientElement"),
    ("SVGStopElement", "SVGElement"),
    ("SVGTitleElement", "SVGElement"),
    ("SVGDescElement", "SVGElement"),
    ("SVGMetadataElement", "SVGElement"),
    ("SVGStyleElement", "SVGElement"),
    ("SVGScriptElement", "SVGElement"),
    ("SVGFilterElement", "SVGElement"),
    ("SVGFEImageElement", "SVGElement"),
    ("SVGViewElement", "SVGElement"),
    ("SVGMPathElement", "SVGElement"),
    ("SVGAnimationElement", "SVGElement"),
    ("SVGAnimateElement", "SVGAnimationElement"),
    ("SVGSetElement", "SVGAnimationElement"),
    ("SVGAnimateMotionElement", "SVGAnimationElement"),
    ("SVGAnimateTransformElement", "SVGAnimationElement"),
];

/// Interfaz de un elemento de SVG por su nombre.
pub(crate) fn svg_interface(tag: &str) -> Option<&'static str> {
    Some(match tag {
        "svg" => "SVGSVGElement",
        "path" => "SVGPathElement",
        "rect" => "SVGRectElement",
        "circle" => "SVGCircleElement",
        "ellipse" => "SVGEllipseElement",
        "line" => "SVGLineElement",
        "polyline" => "SVGPolylineElement",
        "polygon" => "SVGPolygonElement",
        "g" => "SVGGElement",
        "defs" => "SVGDefsElement",
        "use" => "SVGUseElement",
        "image" => "SVGImageElement",
        "foreignObject" => "SVGForeignObjectElement",
        "switch" => "SVGSwitchElement",
        "a" => "SVGAElement",
        "symbol" => "SVGSymbolElement",
        "text" => "SVGTextElement",
        "tspan" => "SVGTSpanElement",
        "textPath" => "SVGTextPathElement",
        "clipPath" => "SVGClipPathElement",
        "mask" => "SVGMaskElement",
        "pattern" => "SVGPatternElement",
        "marker" => "SVGMarkerElement",
        "linearGradient" => "SVGLinearGradientElement",
        "radialGradient" => "SVGRadialGradientElement",
        "stop" => "SVGStopElement",
        "title" => "SVGTitleElement",
        "desc" => "SVGDescElement",
        "metadata" => "SVGMetadataElement",
        "style" => "SVGStyleElement",
        "script" => "SVGScriptElement",
        "filter" => "SVGFilterElement",
        "feImage" => "SVGFEImageElement",
        "view" => "SVGViewElement",
        "mpath" => "SVGMPathElement",
        "animate" => "SVGAnimateElement",
        "set" => "SVGSetElement",
        "animateMotion" => "SVGAnimateMotionElement",
        "animateTransform" => "SVGAnimateTransformElement",
        _ => return None,
    })
}

/// Registra `HTMLElement` y todas sus subclases. Devuelve etiqueta -> clase.
pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<HashMap<&'static str, ClassId>> {
    html_element_class(cx, reg).ctor(crate::custom::html_ctor).node(rt, reg);
    let mut tags = HashMap::new();
    for &(name, parent, tag_list, attrs) in HTML_CLASSES {
        let mut c = Cls::new(cx, name).parent(reg.get(parent));
        for &(p, r) in attrs {
            c = reflect(c, p, r);
        }
        c = class_extras(cx, name, c);
        if name != "HTMLUnknownElement" && !tag_list.is_empty() {
            c = c.ctor(crate::custom::html_ctor);
        }
        let id = c.node(rt, reg);
        for &t in tag_list {
            tags.insert(t, id);
        }
    }
    // SVG y MathML basicos.
    let svg = Cls::new(cx, "SVGElement")
        .parent(reg.get("Element"))
        .getter("dataset", crate::attrs::dataset_get)
        .method("focus", 0, crate::focus::focus_method)
        .method("blur", 0, crate::focus::blur_method);
    let svg = (crate::areas::areas().style_mixin)(svg);
    let svg = svg
        .accessor(
            "tabIndex",
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                num(tab_index(&cx.doc(), n) as f64)
            },
            |cx, rt, call| {
                let n = this_element(cx, rt, call)?;
                let v = to_i32(cx, rt, call.arg(0))?;
                domcore::set_attribute(cx, rt, n, None, None, "tabindex", &v.to_string())?;
                UNDEF
            },
        )
        .getter("ownerSVGElement", |cx, rt, call| {
            let n = this_element(cx, rt, call)?;
            let r = {
                let d = cx.doc();
                d.ancestors(n).find(|&a| d.element(a).is_some_and(|e| e.namespace == Namespace::Svg && *e.name.as_str() == *"svg"))
            };
            cx.wrap_opt(rt, r)
        })
        .getter("className", |cx, rt, call| {
            this_element(cx, rt, call)?;
            let v = cx.slot_get(rt, call.this, "classNameObj")?;
            if v.is_object() {
                return Ok(v);
            }
            let c = cx.c().get("SVGAnimatedString");
            let o = cx.new_obj(rt, c, crate::obj::ObjData::Plain)?;
            cx.slot_set(rt, o, "el", call.this)?;
            cx.slot_set(rt, call.this, "classNameObj", o)?;
            Ok(o)
        });
    let svg = crate::events::handler_props(svg, crate::events::GLOBAL_HANDLERS);
    let svg_id = svg.node(rt, reg);
    let gfx = (crate::areas::areas().svg_graphics)(Cls::new(cx, "SVGGraphicsElement").parent(svg_id)).node(rt, reg);
    Cls::new(cx, "SVGSVGElement").parent(gfx).node(rt, reg);
    // Interfaces de cada elemento de SVG (las bibliotecas preguntan `instanceof SVGPathElement`).
    // De sus miembros propios hay pocos: ver docs/estado/webapi.md.
    for (name, parent) in SVG_INTERFACES {
        let p = reg.get(parent);
        let c = Cls::new(cx, name).parent(p);
        let c = match *name {
            "SVGStyleElement" => {
                let c = reflect(reflect(reflect(c, "type", R::S("type")), "media", R::S("media")), "title", R::S("title"));
                (crate::areas::areas().sheet_owner_mixin)(c)
            }
            "SVGGeometryElement" => (crate::areas::areas().svg_geometry)(c),
            "SVGTextContentElement" => (crate::areas::areas().svg_text_content)(c),
            "SVGImageElement" => c.method("decode", 0, crate::eventloop::image_decode),
            _ => c,
        };
        c.node(rt, reg);
    }
    // `SVGAnimatedString` refleja `class` o el atributo que diga su hueco `attr` (`href`).
    let anim = |cx: &Cx, rt: &mut Runtime, call: &CallInfo| -> Res<(NodeId, String)> {
        let el = cx.slot_get(rt, call.this, "el")?;
        let Some(n) = cx.node_of(rt, el) else { return Err(cx.type_error(rt, "Illegal invocation")) };
        let attr = cx.slot_get(rt, call.this, "attr")?;
        let attr = if attr == Value::UNDEFINED { "class".to_string() } else { crate::bind::to_str(cx, rt, attr)? };
        Ok((n, attr))
    };
    // `href` sin prefijo manda sobre `xlink:href`, y se escribe donde estuviera.
    let found = |cx: &Cx, n: NodeId, attr: &str| {
        let d = cx.doc();
        let xlink = || (attr == "href").then(|| find_attr(&d, n, "xlink:href")).flatten();
        find_attr(&d, n, attr).or_else(xlink).map(|a| (a.namespace, a.prefix, a.name, a.value.to_string()))
    };
    let read = move |cx: &Cx, rt: &mut Runtime, call: &CallInfo| {
        let (n, attr) = anim(cx, rt, call)?;
        sv(rt, &found(cx, n, &attr).map_or_else(String::new, |a| a.3))
    };
    Cls::new(cx, "SVGAnimatedString")
        .accessor("baseVal", read, move |cx, rt, call| {
            let (n, attr) = anim(cx, rt, call)?;
            let at = found(cx, n, &attr);
            let (ns, prefix, local) = at.map_or((None, None, rsm_dom::Atom::new(&attr)), |a| (a.0, a.1, a.2));
            // El `href` de un `<script>` de SVG es un sumidero.
            let v = match crate::csp::trusted_attr(cx, rt, n, ns.map(rsm_dom::Atom::as_str).as_deref(), &local.as_str(), call.arg(0))? {
                Some(v) => v,
                None => arg_str(cx, rt, call, 0)?,
            };
            domcore::set_attribute(cx, rt, n, ns, prefix, &local.as_str(), &v)?;
            UNDEF
        })
        .getter("animVal", read)
        .obj(rt, reg);
    let math = Cls::new(cx, "MathMLElement")
        .parent(reg.get("Element"))
        .getter("dataset", crate::attrs::dataset_get)
        .method("focus", 0, crate::focus::focus_method)
        .method("blur", 0, crate::focus::blur_method);
    let math = (crate::areas::areas().style_mixin)(math);
    crate::events::handler_props(math, crate::events::GLOBAL_HANDLERS).node(rt, reg);
    Ok(tags)
}
