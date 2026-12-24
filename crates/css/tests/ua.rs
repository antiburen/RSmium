//! Hoja de estilos del agente de usuario, modo quirks y atributos de presentacion.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_css::*;
use rsm_dom::QuirksMode;

fn ua(markup: &str) -> (rsm_dom::Document, StyleEngine) {
    styled(markup, "")
}

#[test]
fn ua_sheets_parse_without_losing_rules() {
    let (ua, quirks) = ua_stylesheets();
    // Nada de la hoja debe acabar como regla desconocida o vacia por un error de sintaxis.
    fn walk(rules: &[CssRule], count: &mut usize) {
        for r in rules {
            match r {
                CssRule::Unknown { name, .. } => panic!("regla no reconocida: @{name}"),
                CssRule::Style(s) => {
                    assert!(!s.block.is_empty(), "regla sin declaraciones: {}", s.selectors.to_css());
                    *count += 1;
                }
                _ => {}
            }
            walk(r.child_rules(), count);
        }
    }
    let mut n = 0;
    walk(&ua.rules, &mut n);
    assert!(n > 120, "solo {n} reglas");
    let mut q = 0;
    walk(&quirks.rules, &mut q);
    assert!(q >= 6);
}

#[test]
fn hidden_elements() {
    let (doc, e) = ua("<html><head id=head><title id=title>t</title><style id=style></style><script id=script></script></head>\
         <body><div id=h hidden></div><div id=u hidden=until-found></div><template id=tpl></template>\
         <noscript id=ns></noscript><input id=ih type=hidden><datalist id=dl></datalist></body></html>");
    for id in ["head", "h", "tpl", "ns", "ih", "dl"] {
        assert_eq!(value(&doc, &e, id, "display"), "none", "{id}");
    }
    // Dentro de un subarbol sin caja no se calculan estilos.
    assert!(e.style(by_id(&doc, "title")).is_none());
    assert_eq!(value(&doc, &e, "u", "display"), "block");
    assert_eq!(value(&doc, &e, "u", "content-visibility"), "hidden");
    // Sin scripts, `<noscript>` se muestra.
    let mut e = StyleEngine::new(Device { scripting: false, ..Device::default() });
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "ns", "display"), "inline");
}

#[test]
fn computed_style_is_available_inside_display_none() {
    let (doc, mut e) = styled(
        "<html><body><div id=a style='display: none; color: red'><p id=b><span id=c></span></p></div></body></html>",
        "p { font-size: 2em } span { width: 1em }",
    );
    let c = by_id(&doc, "c");
    assert!(e.style(c).is_none());
    let style = e.computed_style(&doc, &NoState, c, None).unwrap();
    assert_eq!(style.property_value("color"), "rgb(255, 0, 0)");
    assert_eq!(style.property_value("width"), "32px");
    // No se guarda: el elemento sigue sin caja.
    assert!(e.style(c).is_none());
    let text = doc.get(c).unwrap().parent().unwrap();
    assert!(e.computed_style(&doc, &NoState, doc.root(), None).is_none());
    assert!(e.computed_style(&doc, &NoState, text, None).is_some());
}

#[test]
fn block_and_text_defaults() {
    let (doc, e) = ua("<html id=html><body id=body><div id=div></div><p id=p></p><blockquote id=bq></blockquote>\
         <pre id=pre></pre><h1 id=h1></h1><h3 id=h3></h3><h6 id=h6></h6><address id=addr></address>\
         <b id=b></b><em id=em></em><code id=code></code><small id=small></small><sub id=sub></sub>\
         <a id=a href=x></a><a id=nolink></a><u id=u></u><s id=s></s><mark id=mark></mark>\
         <center id=center></center><hr id=hr><span id=span></span><unknown id=unk></unknown>\
         <section id=sec><h1 id=sh1></h1></section></body></html>");
    let v = |id: &str, p: &str| value(&doc, &e, id, p);
    assert_eq!(v("html", "display"), "block");
    assert_eq!(v("body", "margin"), "8px");
    for id in ["div", "p", "bq", "pre", "h1", "addr", "center", "hr", "sec"] {
        assert_eq!(v(id, "display"), "block", "{id}");
    }
    for id in ["b", "em", "code", "a", "span", "unk"] {
        assert_eq!(v(id, "display"), "inline", "{id}");
    }
    assert_eq!(v("p", "margin"), "16px 0px");
    assert_eq!(v("bq", "margin"), "16px 40px");
    assert_eq!(v("pre", "white-space"), "pre");
    assert_eq!(v("pre", "font-family"), "monospace");
    assert_eq!((v("h1", "font-size"), v("h1", "font-weight"), v("h1", "margin-top")), ("32px".into(), "700".into(), "21.44px".into()));
    assert_eq!((v("h3", "font-size"), v("h3", "margin-bottom")), ("18.72px".into(), "18.72px".into()));
    assert_eq!((v("h6", "font-size"), v("h6", "margin-top")), ("10.72px".into(), "24.9776px".into()));
    // Los encabezados ya no cambian de tamano dentro de secciones.
    assert_eq!(v("sh1", "font-size"), "32px");
    assert_eq!(v("addr", "font-style"), "italic");
    assert_eq!(v("b", "font-weight"), "700");
    assert_eq!(v("em", "font-style"), "italic");
    assert_eq!(v("small", "font-size"), "13.3333px");
    assert_eq!((v("sub", "vertical-align"), v("sub", "font-size")), ("sub".into(), "13.3333px".into()));
    assert_eq!(v("a", "color"), "rgb(0, 0, 238)");
    assert_eq!(v("a", "text-decoration-line"), "underline");
    assert_eq!(v("a", "cursor"), "pointer");
    assert_eq!(v("nolink", "color"), "rgb(0, 0, 0)");
    assert_eq!(v("nolink", "text-decoration-line"), "none");
    assert_eq!(v("u", "text-decoration-line"), "underline");
    assert_eq!(v("s", "text-decoration-line"), "line-through");
    assert_eq!(v("mark", "background-color"), "rgb(255, 255, 0)");
    assert_eq!(v("center", "text-align"), "-webkit-center");
    assert_eq!(v("hr", "border-top-style"), "inset");
    assert_eq!(v("hr", "border-top-width"), "1px");
    assert_eq!(v("hr", "color"), "rgb(128, 128, 128)");
    assert_eq!(v("hr", "margin-left"), "auto");
    assert_eq!(v("html", "color"), "rgb(0, 0, 0)");
}

#[test]
fn lists() {
    let (doc, e) = ua("<html><body><ul id=ul><li id=li><ul id=ul2><li><ul id=ul3></ul></li></ul></li></ul>\
         <ol id=ol><li id=oli></li></ol><dl id=dl><dt id=dt></dt><dd id=dd></dd></dl><menu id=menu></menu></body></html>");
    let v = |id: &str, p: &str| value(&doc, &e, id, p);
    assert_eq!(v("li", "display"), "list-item");
    assert_eq!((v("ul", "list-style-type"), v("ul2", "list-style-type"), v("ul3", "list-style-type")), ("disc".into(), "circle".into(), "square".into()));
    assert_eq!(v("ol", "list-style-type"), "decimal");
    assert_eq!(v("oli", "list-style-type"), "decimal");
    assert_eq!((v("ul", "padding-left"), v("ul", "margin-top")), ("40px".into(), "16px".into()));
    assert_eq!(v("ul2", "margin-top"), "0px");
    assert_eq!(v("dd", "margin-left"), "40px");
    assert_eq!(v("menu", "padding-left"), "40px");
    assert_eq!(v("ul", "counter-reset"), "list-item 0");
    // En escritura de derecha a izquierda, la sangria va al otro lado.
    let (doc, e) = ua("<html><body dir=rtl><ul id=ul><li></li></ul><dl><dd id=dd></dd></dl></body></html>");
    assert_eq!(value(&doc, &e, "ul", "direction"), "rtl");
    assert_eq!(value(&doc, &e, "ul", "padding-right"), "40px");
    assert_eq!(value(&doc, &e, "ul", "padding-left"), "0px");
    assert_eq!(value(&doc, &e, "dd", "margin-right"), "40px");
}

#[test]
fn tables() {
    let (doc, e) = ua("<html><body style='font-size: 30px; text-align: right; line-height: 3'>\
         <table id=t><caption id=cap></caption><colgroup id=cg><col id=col></colgroup>\
         <thead id=thead><tr id=tr><th id=th></th></tr></thead><tbody id=tbody><tr><td id=td></td></tr></tbody>\
         <tfoot id=tfoot></tfoot></table></body></html>");
    let v = |id: &str, p: &str| value(&doc, &e, id, p);
    for (id, display) in [
        ("t", "table"),
        ("cap", "table-caption"),
        ("cg", "table-column-group"),
        ("col", "table-column"),
        ("thead", "table-header-group"),
        ("tbody", "table-row-group"),
        ("tfoot", "table-footer-group"),
        ("tr", "table-row"),
        ("th", "table-cell"),
        ("td", "table-cell"),
    ] {
        assert_eq!(v(id, "display"), display, "{id}");
    }
    assert_eq!(v("t", "border-spacing"), "2px");
    assert_eq!(v("t", "box-sizing"), "border-box");
    assert_eq!(v("t", "border-top-color"), "rgb(128, 128, 128)");
    assert_eq!(v("td", "padding"), "1px");
    assert_eq!(v("th", "font-weight"), "700");
    assert_eq!(v("th", "text-align"), "-webkit-center");
    assert_eq!(v("cap", "text-align"), "center");
    assert_eq!(v("thead", "vertical-align"), "middle");
    assert_eq!(v("td", "vertical-align"), "middle");
    // Fuera de quirks, la tabla hereda el texto con normalidad.
    assert_eq!(v("td", "font-size"), "30px");
    assert_eq!(v("td", "text-align"), "right");
}

#[test]
fn quirks_mode_rules() {
    let markup = "<html><body style='font-size: 30px; text-align: right; line-height: 3; font-weight: bold'>\
         <table id=t><tr><td id=td></td></tr></table><form id=f></form><li id=li></li><ul><li id=uli></li></ul>\
         <img id=img align=left><input id=in></body></html>";
    let mut doc = dom(markup);
    doc.quirks_mode = QuirksMode::Quirks;
    let mut e = StyleEngine::new(Device::default());
    e.restyle(&doc, &NoState);
    let v = |id: &str, p: &str| value(&doc, &e, id, p);
    assert_eq!(v("td", "font-size"), "16px");
    assert_eq!(v("td", "text-align"), "start");
    assert_eq!(v("td", "line-height"), "normal");
    assert_eq!(v("td", "font-weight"), "400");
    assert_eq!(v("f", "margin-bottom"), "30px");
    assert_eq!(v("li", "list-style-position"), "inside");
    assert_eq!(v("uli", "list-style-position"), "outside");
    assert_eq!(v("img", "margin-right"), "3px");
    // Al pasar a modo normal, las reglas de quirks dejan de aplicarse.
    doc.quirks_mode = QuirksMode::NoQuirks;
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "td", "font-size"), "30px");
    assert_eq!(value(&doc, &e, "f", "margin-bottom"), "0px");
    assert_eq!(value(&doc, &e, "li", "list-style-position"), "outside");
}

#[test]
fn forms() {
    let (doc, e) = ua("<html><body style='font-size: 30px; letter-spacing: 3px; text-transform: uppercase; color: red'>\
         <input id=text><input id=cb type=checkbox><input id=radio type=radio><input id=btn type=submit>\
         <button id=button></button><textarea id=ta></textarea><select id=sel><option id=opt></option></select>\
         <fieldset id=fs><legend id=lg></legend></fieldset><input id=dis disabled><label id=label></label>\
         <progress id=prog></progress><details id=det><summary id=sum></summary><p id=dp></p></details>\
         <details id=det2 open><summary></summary><p id=dp2></p></details><dialog id=dlg></dialog><dialog id=dlg2 open></dialog>\
         <div id=pop popover></div></body></html>");
    let v = |id: &str, p: &str| value(&doc, &e, id, p);
    assert_eq!(v("text", "display"), "inline-block");
    assert_eq!(v("text", "font-size"), "13.3333px");
    assert_eq!(v("text", "letter-spacing"), "normal");
    assert_eq!(v("text", "text-transform"), "none");
    assert_eq!(v("text", "color"), "rgb(0, 0, 0)");
    assert_eq!(v("text", "border-top-width"), "2px");
    assert_eq!(v("text", "border-top-style"), "inset");
    assert_eq!(v("text", "background-color"), "rgb(255, 255, 255)");
    assert_eq!(v("text", "cursor"), "text");
    // Como Chrome: un campo de texto mide su contenido.
    assert_eq!(v("text", "box-sizing"), "content-box");
    // Los 13 px son el tamano propio del control, no de la hoja (ver engine/tests/check_sizes.rs).
    assert_eq!((v("cb", "width"), v("cb", "border-top-width")), ("auto".into(), "0px".into()));
    assert_eq!(v("radio", "border-top-left-radius"), "50%");
    assert_eq!(v("btn", "background-color"), "rgb(239, 239, 239)");
    assert_eq!(v("btn", "text-align"), "center");
    assert_eq!(v("button", "padding"), "1px 6px");
    assert_eq!(v("button", "border-top-style"), "outset");
    assert_eq!(v("ta", "font-family"), "monospace");
    assert_eq!(v("ta", "white-space"), "pre-wrap");
    assert_eq!(v("ta", "resize"), "both");
    assert_eq!(v("sel", "border-top-width"), "1px");
    assert_eq!(v("opt", "display"), "block");
    assert_eq!(v("fs", "border-top-style"), "groove");
    assert_eq!(v("fs", "padding"), "10.5px 22.5px 18.75px");
    assert_eq!(v("fs", "min-width"), "min-content");
    assert_eq!(v("lg", "padding-left"), "2px");
    assert_eq!(v("dis", "color"), "rgb(128, 128, 128)");
    assert_eq!(v("label", "cursor"), "default");
    assert_eq!(v("prog", "display"), "inline-block");
    assert_eq!(v("sum", "display"), "list-item");
    assert_eq!(v("sum", "list-style-type"), "disclosure-closed");
    assert_eq!(v("dp", "display"), "none");
    assert_eq!(v("dp2", "display"), "block");
    assert_eq!(v("dlg", "display"), "none");
    assert_eq!(v("dlg2", "display"), "block");
    assert_eq!(v("dlg2", "position"), "absolute");
    assert_eq!(v("pop", "display"), "none");
    let ph = e.pseudo_style(by_id(&doc, "text"), PseudoElement::Placeholder).unwrap();
    assert_eq!(ph.property_value("color"), "rgb(128, 128, 128)");
    assert!(e.pseudo_style(by_id(&doc, "label"), PseudoElement::Placeholder).is_some());
}

#[test]
fn direction_attribute_and_bidi() {
    let (doc, e) =
        ua("<html><body><div id=a dir=rtl><p id=b></p><p id=c dir=ltr></p><bdo id=d dir=rtl></bdo></div><bdi id=e></bdi><span id=f></span></body></html>");
    let v = |id: &str, p: &str| value(&doc, &e, id, p);
    assert_eq!((v("a", "direction"), v("b", "direction"), v("c", "direction")), ("rtl".into(), "rtl".into(), "ltr".into()));
    assert_eq!(v("a", "unicode-bidi"), "isolate");
    assert_eq!(v("d", "unicode-bidi"), "isolate-override");
    assert_eq!(v("e", "unicode-bidi"), "isolate");
    assert_eq!(v("f", "unicode-bidi"), "normal");
}

#[test]
fn presentational_attributes() {
    let (doc, e) = ua("<html><body id=body bgcolor=#102030 text=white marginwidth=5 topmargin=7 background='bg (1).png'>\
         <table id=t width=50% height=200 border=3 cellspacing=4 cellpadding=6 bgcolor=silver align=center>\
           <tr id=tr bgcolor=#abc valign=top><td id=td width=120 height=30 nowrap align=right></td><th id=th align=center valign=bottom></th></tr>\
         </table>\
         <table id=t2 border><tr><td id=td2></td></tr></table><table id=t3 border=0 align=right><tr><td id=td3></td></tr></table>\
         <img id=img width=100 height=50 hspace=3 vspace=4 border=2 align=middle><img id=img2 width=50% align=left>\
         <font id=font color=red size=5 face='Arial, Helvetica'></font><font id=font2 size=+2></font><font id=font3 size=-9></font>\
         <hr id=hr width=80% size=5 color=blue align=left noshade>\
         <div id=div align=center></div><p id=p align=right></p><h2 id=h2 align=justify></h2>\
         <ul id=ul type=square><li id=li type=a></li></ul><ol id=ol type=I></ol><br id=br clear=all>\
         <iframe id=ifr width=300 height=150 frameborder=0></iframe><canvas id=cv width=300 height=150></canvas>\
         <col id=col width=40><div id=notable width=100 bgcolor=red></div></body></html>");
    let v = |id: &str, p: &str| value(&doc, &e, id, p);
    assert_eq!(v("body", "background-color"), "rgb(16, 32, 48)");
    assert_eq!(v("body", "color"), "rgb(255, 255, 255)");
    assert_eq!(v("body", "margin"), "7px 5px 8px");
    assert_eq!(v("body", "background-image"), "url(\"bg (1).png\")");
    assert_eq!((v("t", "width"), v("t", "height")), ("50%".into(), "200px".into()));
    assert_eq!((v("t", "border-top-width"), v("t", "border-top-style")), ("3px".into(), "outset".into()));
    assert_eq!(v("t", "border-spacing"), "4px");
    assert_eq!(v("t", "background-color"), "rgb(192, 192, 192)");
    assert_eq!((v("t", "margin-left"), v("t", "margin-right")), ("auto".into(), "auto".into()));
    assert_eq!(v("tr", "background-color"), "rgb(170, 187, 204)");
    assert_eq!(v("tr", "vertical-align"), "top");
    assert_eq!((v("td", "width"), v("td", "height")), ("120px".into(), "30px".into()));
    assert_eq!(v("td", "white-space"), "nowrap");
    assert_eq!(v("td", "text-align"), "right");
    assert_eq!(v("td", "padding"), "6px");
    assert_eq!((v("td", "border-top-width"), v("td", "border-top-style")), ("1px".into(), "inset".into()));
    assert_eq!(v("td", "vertical-align"), "top");
    assert_eq!(v("th", "text-align"), "-webkit-center");
    assert_eq!(v("th", "vertical-align"), "bottom");
    assert_eq!(v("t2", "border-top-width"), "1px");
    assert_eq!(v("td2", "border-top-width"), "1px");
    assert_eq!(v("t3", "border-top-width"), "0px");
    assert_eq!(v("td3", "border-top-width"), "0px");
    assert_eq!(v("t3", "float"), "right");
    assert_eq!((v("img", "width"), v("img", "height")), ("100px".into(), "50px".into()));
    assert_eq!(v("img", "aspect-ratio"), "auto 100 / 50");
    assert_eq!(v("img", "margin"), "4px 3px");
    assert_eq!((v("img", "border-top-width"), v("img", "border-top-style")), ("2px".into(), "solid".into()));
    assert_eq!(v("img", "vertical-align"), "middle");
    assert_eq!((v("img2", "width"), v("img2", "float")), ("50%".into(), "left".into()));
    assert_eq!(v("font", "color"), "rgb(255, 0, 0)");
    assert_eq!(v("font", "font-size"), "24px");
    assert_eq!(v("font", "font-family"), "Arial, Helvetica");
    assert_eq!(v("font2", "font-size"), "24px");
    assert_eq!(v("font3", "font-size"), "10px");
    assert_eq!((v("hr", "width"), v("hr", "height")), ("80%".into(), "3px".into()));
    assert_eq!(v("hr", "color"), "rgb(0, 0, 255)");
    assert_eq!((v("hr", "margin-left"), v("hr", "margin-right")), ("0px".into(), "auto".into()));
    assert_eq!(v("hr", "border-top-style"), "solid");
    assert_eq!(v("div", "text-align"), "-webkit-center");
    assert_eq!(v("p", "text-align"), "right");
    assert_eq!(v("h2", "text-align"), "justify");
    assert_eq!(v("ul", "list-style-type"), "square");
    assert_eq!(v("li", "list-style-type"), "lower-alpha");
    assert_eq!(v("ol", "list-style-type"), "upper-roman");
    assert_eq!(v("br", "clear"), "both");
    // Como Chrome, `frameborder=0` deja el borde sin ancho, no sin estilo.
    assert_eq!((v("ifr", "width"), v("ifr", "border-top-style"), v("ifr", "border-top-width")), ("300px".into(), "inset".into(), "0px".into()));
    assert_eq!(v("cv", "aspect-ratio"), "auto 300 / 150");
    // Los atributos solo valen en los elementos que los definen.
    assert_eq!(v("notable", "width"), "auto");
    assert_eq!(v("notable", "background-color"), "rgba(0, 0, 0, 0)");
}

#[test]
fn legacy_colors_and_hostile_attribute_values() {
    let (doc, e) = ua("<html><body><table><tr>\
         <td id=a bgcolor=chucknorris></td><td id=b bgcolor=#f0f></td><td id=c bgcolor='red; width: 999px'></td>\
         <td id=d bgcolor=transparent width='10px; color: red'></td><td id=e bgcolor=FF8000 width=-5 height='  12.5abc'></td>\
         <td id=f bgcolor='' width=1e9999 height='50 %'></td></tr></table>\
         <font id=g face='x; color: red } * { display: none'></font>\
         <body id=h background='a\") ; color: red; x: url(\"'></body></body></html>");
    let v = |id: &str, p: &str| value(&doc, &e, id, p);
    assert_eq!(v("a", "background-color"), "rgb(192, 0, 0)");
    assert_eq!(v("b", "background-color"), "rgb(255, 0, 255)");
    // El valor no puede colar otras declaraciones.
    assert_eq!(v("c", "width"), "auto");
    assert_eq!(v("c", "background-color"), "rgb(14, 13, 153)");
    assert_eq!(v("d", "background-color"), "rgba(0, 0, 0, 0)");
    assert_eq!(v("d", "width"), "10px");
    assert_eq!(v("d", "color"), "rgb(0, 0, 0)");
    assert_eq!(v("e", "background-color"), "rgb(255, 128, 0)");
    assert_eq!(v("e", "width"), "auto");
    assert_eq!(v("e", "height"), "12.5px");
    assert_eq!(v("f", "background-color"), "rgba(0, 0, 0, 0)");
    // Una dimension de HTML se lee hasta el primer caracter que no es cifra.
    assert_eq!(v("f", "width"), "1px");
    assert_eq!(v("f", "height"), "50px");
    assert_eq!(v("g", "font-family"), "\"Times New Roman\"");
    assert_eq!(v("g", "color"), "rgb(0, 0, 0)");
    assert_eq!(v("g", "display"), "inline");
    assert_eq!(v("h", "color"), "rgb(0, 0, 0)");
    assert_eq!(v("h", "background-image"), "url(\"a\\\") ; color: red; x: url(\\\"\")");
}

#[test]
fn svg_and_mathml_defaults() {
    let (doc, e) = ua("<html><body><svg:svg id=svg><svg:defs id=defs></svg:defs><svg:title id=title></svg:title>\
         <svg:g id=g></svg:g><svg:a id=a href=x></svg:a></svg:svg><math:math id=math display=block></math:math></body></html>");
    let v = |id: &str, p: &str| value(&doc, &e, id, p);
    assert_eq!(v("svg", "overflow"), "hidden");
    assert_eq!(v("defs", "display"), "none");
    assert_eq!(v("title", "display"), "none");
    assert_eq!(v("g", "display"), "inline");
    assert_eq!(v("a", "cursor"), "pointer");
    assert_eq!(v("math", "display"), "block");
    assert_eq!(v("math", "font-family"), "math");
}

/// `lang` pone el idioma de las fuentes (`-webkit-locale`, como en Chrome): se hereda, uno vacio
/// lo quita y lo que no parece una etiqueta de idioma no cuenta.
#[test]
fn lang_sets_the_font_locale() {
    let (doc, e) = ua("<!DOCTYPE html><div id=a lang=' zh-CN '><p id=b>x</p><p id=c lang=''>y</p><p id=d lang='x;color:red'>z</p></div>\
         <p id=f>w</p><svg><text id=g lang=ja>t</text></svg>");
    let v = |id: &str, p: &str| value(&doc, &e, id, p);
    assert_eq!(v("a", "-webkit-locale"), "\"zh-CN\"");
    assert_eq!(v("b", "-webkit-locale"), "\"zh-CN\"");
    assert_eq!(v("c", "-webkit-locale"), "auto");
    assert_eq!(v("d", "-webkit-locale"), "\"zh-CN\"");
    assert_eq!(v("d", "color"), "rgb(0, 0, 0)");
    assert_eq!(v("f", "-webkit-locale"), "auto");
    assert_eq!(v("g", "-webkit-locale"), "\"ja\"");
    // La de por defecto no es `serif`, aunque las dos den Times New Roman sin idioma.
    assert_eq!(v("f", "font-family"), "\"Times New Roman\"");
}
