//! Cascada: origenes, importancia, especificidad, capas, condiciones, herencia, palabras clave
//! globales, propiedades personalizadas y funciones matematicas.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_css::values::*;
use rsm_css::*;
use std::rc::Rc;

const PAGE: &str = "<html id=html><body id=body><div id=d class=c><p id=p class=c><b id=b></b></p></div></body></html>";

fn one(css: &str, id: &str, property: &str) -> String {
    let (doc, e) = styled(PAGE, css);
    value(&doc, &e, id, property)
}

#[test]
fn specificity_and_order() {
    assert_eq!(one("#p { top: 1px } .c { top: 2px } p { top: 3px }", "p", "top"), "1px");
    assert_eq!(one("p { top: 1px } p { top: 2px }", "p", "top"), "2px");
    assert_eq!(one("div p { top: 1px } p { top: 2px }", "p", "top"), "1px");
    assert_eq!(one("p.c { top: 1px } .c { top: 2px }", "p", "top"), "1px");
    assert_eq!(one(":where(#p) { top: 1px } p { top: 2px }", "p", "top"), "2px");
    assert_eq!(one(":is(#p, p) { top: 1px } .c.c { top: 2px }", "p", "top"), "1px");
    // Dentro de un bloque gana la ultima declaracion valida.
    assert_eq!(one("p { top: 1px; top: 2px }", "p", "top"), "2px");
    assert_eq!(one("p { top: 1px; top: zzz }", "p", "top"), "1px");
}

#[test]
fn important() {
    assert_eq!(one("p { top: 1px !important } #p { top: 2px }", "p", "top"), "1px");
    assert_eq!(one("p { top: 1px !important } #p { top: 2px !important }", "p", "top"), "2px");
    assert_eq!(one("p { top: 1px !important; top: 2px }", "p", "top"), "1px");
}

#[test]
fn inline_style_and_presentational_hints() {
    let page = "<html><body><p id=p style='top: 5px; left: 6px !important'></p></body></html>";
    let (doc, e) = styled(page, "#p { top: 1px; left: 2px !important; right: 3px !important }");
    assert_eq!(value(&doc, &e, "p", "top"), "5px");
    assert_eq!(value(&doc, &e, "p", "left"), "6px");
    assert_eq!(value(&doc, &e, "p", "right"), "3px");
    let (doc, e) = styled(page, "#p { top: 1px !important }");
    assert_eq!(value(&doc, &e, "p", "top"), "1px");
    // Los atributos de presentacion pierden ante cualquier regla de autor, incluso `*`.
    let table = "<html><body><table id=t width=40 bgcolor=red></table></body></html>";
    let (doc, e) = styled(table, "");
    assert_eq!(value(&doc, &e, "t", "width"), "40px");
    assert_eq!(value(&doc, &e, "t", "background-color"), "rgb(255, 0, 0)");
    let (doc, e) = styled(table, "* { width: 7px }");
    assert_eq!(value(&doc, &e, "t", "width"), "7px");
}

#[test]
fn origins() {
    let doc = dom(PAGE);
    let mut e = StyleEngine::new(Device::default());
    e.add_sheet(sheet("p { top: 1px; left: 1px !important; right: 1px; bottom: 1px !important }"), Origin::User);
    e.add_sheet(sheet("p { top: 2px; left: 2px !important; right: 2px !important }"), Origin::Author);
    e.add_sheet(sheet("#p { bottom: 3px !important }"), Origin::Author);
    e.restyle(&doc, &NoState);
    // Autor gana a usuario en lo normal; usuario gana a autor en lo importante.
    assert_eq!(value(&doc, &e, "p", "top"), "2px");
    assert_eq!(value(&doc, &e, "p", "left"), "1px");
    assert_eq!(value(&doc, &e, "p", "right"), "2px");
    assert_eq!(value(&doc, &e, "p", "bottom"), "1px");
    // La hoja del agente de usuario queda por debajo de ambas.
    assert_eq!(value(&doc, &e, "p", "display"), "block");
    assert_eq!(one("p { display: inline }", "p", "display"), "inline");
}

#[test]
fn layers() {
    // Las capas posteriores ganan; lo que no esta en capa gana a todas.
    assert_eq!(one("@layer a { #p { top: 1px } } @layer b { p { top: 2px } }", "p", "top"), "2px");
    assert_eq!(one("@layer a { #p { top: 1px } } p { top: 2px }", "p", "top"), "2px");
    assert_eq!(one("p { top: 2px } @layer a { #p { top: 1px } }", "p", "top"), "2px");
    // El orden lo fija la primera aparicion del nombre.
    assert_eq!(one("@layer b, a; @layer a { p { top: 1px } } @layer b { #p { top: 2px } }", "p", "top"), "1px");
    assert_eq!(one("@layer a { p { top: 1px } } @layer b { p { top: 2px } } @layer a { #p { top: 3px } }", "p", "top"), "2px");
    // Con `!important` el orden se invierte.
    assert_eq!(
        one(
            "@layer a { p { top: 1px !important } } @layer b { #p { top: 2px !important } }
             #p { top: 3px !important }",
            "p",
            "top"
        ),
        "1px"
    );
    // Capas anidadas: las hijas pierden ante las reglas propias de su madre.
    assert_eq!(one("@layer a { p { top: 1px } @layer x { #p { top: 2px } } }", "p", "top"), "1px");
    assert_eq!(one("@layer a.x { #p { top: 2px } } @layer a { p { top: 1px } }", "p", "top"), "1px");
    assert_eq!(one("@layer a { @layer x { #p { top: 1px } } @layer y { p { top: 2px } } }", "p", "top"), "2px");
    // Dos capas anonimas son distintas y siguen el orden de aparicion.
    assert_eq!(one("@layer { #p { top: 1px } } @layer { p { top: 2px } }", "p", "top"), "2px");
}

#[test]
fn revert_and_revert_layer() {
    assert_eq!(one("p { display: inline } #p { display: revert }", "p", "display"), "block");
    assert_eq!(one("b { font-weight: revert }", "b", "font-weight"), "700");
    assert_eq!(one("#d { display: revert !important; display: flex }", "d", "display"), "block");
    // `revert` sobre algo que el agente de usuario no define equivale a `unset`.
    assert_eq!(one("p { top: 1px } #p { top: revert }", "p", "top"), "auto");
    assert_eq!(one("#d { color: red } p { color: blue } #p { color: revert }", "p", "color"), "rgb(255, 0, 0)");
    assert_eq!(one("@layer a { p { top: 1px } } @layer b { p { top: 2px } #p { top: revert-layer } }", "p", "top"), "1px");
    assert_eq!(one("@layer a { p { top: 1px } } #p { top: revert-layer }", "p", "top"), "1px");
    assert_eq!(one("p { top: 1px } #p { top: revert-layer }", "p", "top"), "auto");
    let (doc, e) = styled("<html><body><p id=p style='display: revert-layer'></p></body></html>", "p { display: flex }");
    assert_eq!(value(&doc, &e, "p", "display"), "flex");
}

#[test]
fn inheritance_and_global_keywords() {
    let css = "#d { color: rgb(1, 2, 3); top: 4px; font-size: 20px; border: 2px solid; }";
    assert_eq!(one(css, "p", "color"), "rgb(1, 2, 3)");
    assert_eq!(one(css, "p", "top"), "auto");
    assert_eq!(one(css, "b", "font-size"), "20px");
    assert_eq!(one(&format!("{css} p {{ top: inherit }}"), "p", "top"), "4px");
    assert_eq!(one(&format!("{css} p {{ border: inherit }}"), "p", "border-top-width"), "2px");
    assert_eq!(one(&format!("{css} p {{ color: initial }}"), "p", "color"), "rgb(0, 0, 0)");
    assert_eq!(one(&format!("{css} p {{ color: unset }}"), "p", "color"), "rgb(1, 2, 3)");
    assert_eq!(one(&format!("{css} p {{ top: 9px }} #p {{ top: unset }}"), "p", "top"), "auto");
    assert_eq!(one(&format!("{css} p {{ font-size: initial }}"), "p", "font-size"), "16px");
    assert_eq!(one("p { display: initial }", "p", "display"), "inline");
    // `all` restablece todo menos direction y unicode-bidi (y las personalizadas).
    let css = "#d { color: red; direction: rtl }
               p { top: 1px; --x: 1; direction: rtl; all: initial }";
    assert_eq!(one(css, "p", "top"), "auto");
    assert_eq!(one(css, "p", "display"), "inline");
    assert_eq!(one(css, "p", "color"), "rgb(0, 0, 0)");
    assert_eq!(one(css, "p", "direction"), "rtl");
    assert_eq!(one(css, "p", "--x"), "1");
    assert_eq!(one("#d { color: red } p { color: blue; all: unset }", "p", "color"), "rgb(255, 0, 0)");
    assert_eq!(one("p { all: revert; display: flex }", "p", "display"), "flex");
    assert_eq!(one("p { display: flex; all: revert }", "p", "display"), "block");
}

#[test]
fn current_color() {
    let css = "#d { color: rgb(10, 20, 30) }
               p { color: currentcolor; border: 1px solid; background-color: currentColor }";
    let (doc, e) = styled(PAGE, css);
    assert_eq!(value(&doc, &e, "p", "color"), "rgb(10, 20, 30)");
    assert_eq!(value(&doc, &e, "p", "border-top-color"), "currentcolor");
    let style = e.style(by_id(&doc, "p")).unwrap();
    let rgba = |c: &Color| style.resolve_color(c).to_rgba8();
    assert_eq!(rgba(&style.surround.border_top_color), [10, 20, 30, 255]);
    assert_eq!(rgba(&style.background.background_color), [10, 20, 30, 255]);
}

#[test]
fn media_queries() {
    let on = |query: &str, device: &Device| MediaList::parse_str(query).matches(device);
    let d = Device { width: 800.0, height: 600.0, ..Device::default() };
    for q in [
        "",
        "all",
        "screen",
        "screen and (min-width: 800px)",
        "(max-width: 800px)",
        "(width: 800px)",
        "(width >= 800px)",
        "(700px < width <= 800px)",
        "(height < 601px)",
        "(600px = height)",
        "(orientation: landscape)",
        "(min-aspect-ratio: 4/3)",
        "(aspect-ratio: 4 / 3)",
        "not print",
        "print, screen",
        "(min-width: 50em)",
        "(width) and (height)",
        "(color)",
        "not (width < 800px)",
        "(width > 900px) or (height > 500px)",
        "((width > 1px) and (not (height > 700px)))",
        "(prefers-color-scheme: light)",
        "(prefers-reduced-motion: no-preference)",
        "(hover: hover)",
        "(pointer: fine)",
        "(min-resolution: 1dppx)",
        "(resolution: 96dpi)",
        "only screen",
        "(-webkit-min-device-pixel-ratio: 1)",
        "screen and (min-width: 1px) and (max-width: 9999px)",
        "(scripting: enabled)",
        "(update: fast)",
        "(any-hover)",
        "(display-mode: browser)",
    ] {
        assert!(on(q, &d), "deberia cumplirse: {q}");
    }
    for q in [
        "print",
        "(min-width: 801px)",
        "(width < 800px)",
        "(800px < width)",
        "(orientation: portrait)",
        "not screen",
        "not all",
        "tv",
        "(prefers-color-scheme: dark)",
        "(monochrome)",
        "(prefers-reduced-motion)",
        "(prefers-contrast)",
        "(width: 801px)",
        "screen and (max-width: 799px)",
        "(min-width: 60em)",
        "(hover: none)",
        "not (color)",
        // Mal formadas o desconocidas: nunca se cumplen, ni negadas.
        "(unknown-feature)",
        "not (unknown-feature)",
        "(width: red)",
        "screen and",
        "and (color)",
        "(min-width: 1px) or (color) and (hover)",
        "screen or (color)",
        "(width > 1px > 0px)",
        "(min-orientation: landscape)",
        "not screen and (unknown-feature)",
        "()",
    ] {
        assert!(!on(q, &d), "no deberia cumplirse: {q}");
    }
    // Una consulta mal formada no estropea las demas de la lista.
    assert!(on("bad$query, screen", &d));
    assert!(!on("bad$query, print", &d));
    let other = Device { prefers_dark: true, prefers_reduced_motion: true, hover: false, fine_pointer: false, dppx: 2.0, media: MediaType::Print, ..d.clone() };
    for q in [
        "(prefers-color-scheme: dark)",
        "(prefers-reduced-motion)",
        "(prefers-reduced-motion: reduce)",
        "(hover: none)",
        "(pointer: coarse)",
        "(resolution >= 2x)",
        "print",
        "(min-resolution: 192dpi)",
    ] {
        assert!(on(q, &other), "deberia cumplirse: {q}");
    }
}

#[test]
fn media_rules_follow_the_device() {
    let doc = dom(PAGE);
    let mut e = StyleEngine::new(Device { width: 500.0, ..Device::default() });
    e.add_sheet(
        sheet(
            "p { top: 1px } @media (min-width: 600px) { p { top: 2px } }
             @media (prefers-color-scheme: dark) { p { left: 3px } } p { width: 50vw }",
        ),
        Origin::Author,
    );
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p", "top"), "1px");
    assert_eq!(value(&doc, &e, "p", "width"), "250px");
    e.set_device(Device { width: 700.0, ..Device::default() });
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p", "top"), "2px");
    assert_eq!(value(&doc, &e, "p", "width"), "350px");
    assert_eq!(value(&doc, &e, "p", "left"), "auto");
    e.set_device(Device { width: 700.0, prefers_dark: true, ..Device::default() });
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p", "left"), "3px");
    // La hoja enlazada con `media` y la desactivada no cuentan.
    let mut s = StyleSheet::parse("p { right: 4px }", ParseOptions::default());
    s.media = MediaList::parse_str("print");
    let id = e.add_sheet(Rc::new(s), Origin::Author);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p", "right"), "auto");
    e.sheet_mut(id).unwrap().media = MediaList::default();
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p", "right"), "4px");
    e.sheet_mut(id).unwrap().disabled = true;
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p", "right"), "auto");
}

/// Con la barra de la raiz siempre presente, `vw` y `vh` no la cuentan; las consultas de medios si.
#[test]
fn viewport_units_leave_out_the_root_scrollbar() {
    let doc = dom(PAGE);
    let mut e = StyleEngine::new(Device { width: 800.0, height: 600.0, scrollbar_width: 15.0, ..Device::default() });
    e.add_sheet(sheet("p { width: 100vw; height: 100vh; top: 1px } @media (min-width: 800px) { p { top: 2px } }"), Origin::Author);
    let mut sizes = |root: &str| {
        let extra = e.add_sheet(sheet(&format!("html {{ {root} }}")), Origin::Author);
        e.restyle(&doc, &NoState);
        let v = |property: &str| value(&doc, &e, "p", property);
        let all = [v("width"), v("height"), v("top")].join(" ");
        e.remove_sheet(extra);
        all
    };
    assert_eq!(sizes(""), "800px 600px 2px");
    assert_eq!(sizes("overflow-y: scroll"), "785px 600px 2px");
    assert_eq!(sizes("overflow-x: scroll"), "800px 585px 2px");
    assert_eq!(sizes("overflow: auto"), "800px 600px 2px");
    assert_eq!(sizes("scrollbar-gutter: stable"), "785px 600px 2px");
    assert_eq!(sizes("scrollbar-gutter: stable both-edges"), "770px 600px 2px");
    assert_eq!(sizes(""), "800px 600px 2px");
}

#[test]
fn resize_without_dependencies_restyles_nothing() {
    let doc = dom(PAGE);
    let mut e = StyleEngine::new(Device { width: 500.0, ..Device::default() });
    e.add_sheet(sheet("p { top: 1px } @media (min-width: 600px) { p { top: 2px } }"), Origin::Author);
    assert!(e.restyle(&doc, &NoState).elements > 0);
    e.set_device(Device { width: 550.0, ..Device::default() });
    assert_eq!(e.restyle(&doc, &NoState).elements, 0);
    e.set_device(Device { width: 650.0, ..Device::default() });
    assert!(e.restyle(&doc, &NoState).elements > 0);
    assert_eq!(value(&doc, &e, "p", "top"), "2px");
}

#[test]
fn supports_rules() {
    let css = "@supports (display: grid) { p { top: 1px } }
               @supports (display: zzz) { p { left: 2px } }
               @supports not (display: zzz) { p { right: 3px } }";
    assert_eq!(one(css, "p", "top"), "1px");
    assert_eq!(one(css, "p", "left"), "auto");
    assert_eq!(one(css, "p", "right"), "3px");
}

#[test]
fn imports_are_loaded_by_the_integrator() {
    let mut main = StyleSheet::parse(
        "@import 'a.css'; @import url(b.css) layer(base); @import 'c.css' print;
         @import 'd.css' supports(display: zzz); p { top: 1px }",
        ParseOptions { quirks: false, base: Some("https://example.test/css/main.css".into()) },
    );
    let pending = main.pending_imports();
    assert_eq!(pending.len(), 4);
    assert_eq!(&*pending[1].1.url.url, "b.css");
    assert_eq!(pending[1].1.url.base.as_deref(), Some("https://example.test/css/main.css"));
    assert!(main.resolve_import(0, sheet("#p { left: 2px } p { top: 9px }")));
    assert!(main.resolve_import(1, sheet("#p { top: 3px; right: 4px }")));
    assert!(main.resolve_import(2, sheet("p { bottom: 5px }")));
    assert!(main.resolve_import(3, sheet("p { bottom: 6px }")));
    assert!(!main.resolve_import(4, sheet("")));
    assert_eq!(main.pending_imports().len(), 0);
    let doc = dom(PAGE);
    let mut e = StyleEngine::new(Device::default());
    e.add_sheet(Rc::new(main), Origin::Author);
    e.restyle(&doc, &NoState);
    // Lo importado va antes que las reglas de la hoja; lo importado en capa pierde ante el
    // resto, y lo condicionado solo cuenta si se cumple la condicion.
    assert_eq!(value(&doc, &e, "p", "top"), "1px");
    assert_eq!(value(&doc, &e, "p", "left"), "2px");
    assert_eq!(value(&doc, &e, "p", "right"), "4px");
    assert_eq!(value(&doc, &e, "p", "bottom"), "auto");
}

#[test]
fn custom_properties_and_var() {
    let css = ":root { --a: 10px; --b: var(--a); --c: calc(var(--b) * 2); --empty:; --color: red }
               p { top: var(--a); left: var(--c); margin: var(--a) var(--c);
                   right: var(--missing, 7px);
                   bottom: var(--missing, var(--also-missing, var(--a)));
                   color: var(--color); width: var(--empty) 3px }";
    assert_eq!(one(css, "p", "top"), "10px");
    assert_eq!(one(css, "p", "left"), "20px");
    assert_eq!(one(css, "p", "margin"), "10px 20px");
    assert_eq!(one(css, "p", "right"), "7px");
    assert_eq!(one(css, "p", "bottom"), "10px");
    assert_eq!(one(css, "p", "color"), "rgb(255, 0, 0)");
    assert_eq!(one(css, "p", "width"), "3px");
    assert_eq!(one(css, "b", "--c"), "calc(10px * 2)");
    assert_eq!(one(css, "p", "--b"), "10px");
    // Los nombres distinguen mayusculas y los valores se guardan tal cual.
    assert_eq!(one("p { --X: 1px; --x:  { a: b }  ; top: var(--X) }", "p", "--x"), "{ a: b }");
    assert_eq!(one("p { --X: 1px; --x: 2px; top: var(--X) }", "p", "top"), "1px");
}

#[test]
fn var_is_resolved_per_element_and_inherited() {
    let css = "#d { --size: 5px } #p { --size: 8px } div, p, b { top: var(--size) }";
    assert_eq!(one(css, "d", "top"), "5px");
    assert_eq!(one(css, "p", "top"), "8px");
    assert_eq!(one(css, "b", "top"), "8px");
    assert_eq!(one("#d { --x: 1px } #p { --x: initial } b { top: var(--x, 9px) }", "b", "top"), "9px");
    assert_eq!(one("#d { --x: 1px } #p { --x: inherit } b { top: var(--x, 9px) }", "b", "top"), "1px");
    // Lo heredado es el valor ya sustituido, no la expresion.
    assert_eq!(one("#d { --a: 1px; --b: var(--a) } #p { --a: 2px } p { top: var(--b) }", "p", "top"), "1px");
}

#[test]
fn invalid_var_makes_the_declaration_invalid_at_computed_time() {
    // No se recupera la declaracion anterior: se comporta como `unset`.
    assert_eq!(one("p { top: 5px; top: var(--nope) }", "p", "top"), "auto");
    assert_eq!(one("#d { color: red } p { color: blue; color: var(--nope) }", "p", "color"), "rgb(255, 0, 0)");
    assert_eq!(one("p { --w: red; top: 5px; top: var(--w) }", "p", "top"), "auto");
    assert_eq!(one("p { --w: 1px 2px; margin: 9px; margin-top: var(--w) }", "p", "margin-top"), "0px");
    // Sintaxis invalida de var(): tampoco aqui queda la declaracion anterior.
    assert_eq!(one("p { top: 5px; top: var(nope) }", "p", "top"), "auto");
    assert_eq!(one("p { top: 5px; top: var(--a b) }", "p", "top"), "auto");
    assert_eq!(one("p { top: 5px; top: var() }", "p", "top"), "auto");
}

#[test]
fn var_cycles() {
    let css = "p { --a: var(--b); --b: var(--c); --c: var(--a); --d: var(--a, 4px);
                   --self: var(--self); --ok: 3px; top: var(--a, 1px); left: var(--d);
                   right: var(--self, 2px); bottom: var(--ok) }";
    assert_eq!(one(css, "p", "top"), "1px");
    assert_eq!(one(css, "p", "left"), "4px");
    assert_eq!(one(css, "p", "right"), "2px");
    assert_eq!(one(css, "p", "bottom"), "3px");
    assert_eq!(one(css, "p", "--a"), "");
    // Un ciclo en el hijo oculta el valor heredado.
    assert_eq!(one("#d { --a: 5px } p { --a: var(--a); top: var(--a, 9px) }", "p", "top"), "9px");
    // La alternativa tambien cuenta para detectar el ciclo.
    assert_eq!(one("p { --a: var(--zz, var(--b)); --b: var(--a); top: var(--b, 6px) }", "p", "top"), "6px");
}

#[test]
fn var_in_shorthands_and_tokens_do_not_glue() {
    let css = "p { --w: 2px; --s: solid; --c: red; border: var(--w) var(--s) var(--c); --n: 5;
                   top: calc(var(--n)px + 1px); left: calc(var(--n) * 1px) }
               b { --a: 1; --b: 2; z-index: var(--a)var(--b) }";
    assert_eq!(one(css, "p", "border-top-width"), "2px");
    assert_eq!(one(css, "p", "border-left-style"), "solid");
    assert_eq!(one(css, "p", "border-bottom-color"), "rgb(255, 0, 0)");
    // `5` seguido de `px` son dos tokens: no forman `5px`.
    assert_eq!(one(css, "p", "top"), "auto");
    assert_eq!(one(css, "p", "left"), "5px");
    assert_eq!(one(css, "b", "z-index"), "auto");
}

#[test]
fn env_function() {
    let css = "p { top: env(safe-area-inset-top); left: env(unknown-thing, 3px);
                   right: 1px; right: env(unknown-thing) }";
    assert_eq!(one(css, "p", "top"), "0px");
    assert_eq!(one(css, "p", "left"), "3px");
    assert_eq!(one(css, "p", "right"), "auto");
}

#[test]
fn math_functions() {
    let t = |v: &str| computed(&format!("width: {v}"), "width");
    assert_eq!(t("calc(1px + 2px * 3)"), "7px");
    assert_eq!(t("calc((1px + 2px) * 3)"), "9px");
    assert_eq!(t("calc(10px / 4)"), "2.5px");
    assert_eq!(t("calc(1in + 4px)"), "100px");
    assert_eq!(t("calc(100% - 10px)"), "calc(100% - 10px)");
    assert_eq!(t("calc(50% + 25%)"), "75%");
    assert_eq!(t("calc(2 * (5px + 10%))"), "calc(20% + 10px)");
    assert_eq!(t("min(10px, 20px, 5px)"), "5px");
    assert_eq!(t("max(10px, 2em)"), "32px");
    assert_eq!(t("clamp(10px, 50px, 20px)"), "20px");
    assert_eq!(t("clamp(10px, 5px, 20px)"), "10px");
    assert_eq!(t("clamp(none, 5px, 2px)"), "2px");
    assert_eq!(t("min(50%, 100px)"), "min(50%, 100px)");
    assert_eq!(t("clamp(10px, 50%, 200px)"), "clamp(10px, 50%, 200px)");
    assert_eq!(t("calc(min(10px, 5px) + max(1px, 2px))"), "7px");
    assert_eq!(t("round(17px, 5px)"), "15px");
    assert_eq!(t("round(up, 11px, 5px)"), "15px");
    assert_eq!(t("round(down, 19px, 5px)"), "15px");
    assert_eq!(t("round(to-zero, 19px, 5px)"), "15px");
    assert_eq!(t("mod(18px, 5px)"), "3px");
    assert_eq!(t("rem(18px, 5px)"), "3px");
    assert_eq!(t("abs(10px - 30px)"), "20px");
    assert_eq!(t("calc(sign(-3) * -4px)"), "4px");
    assert_eq!(t("hypot(3px, 4px)"), "5px");
    assert_eq!(t("calc(pow(2, 3) * 1px)"), "8px");
    assert_eq!(t("calc(sqrt(16) * 1px)"), "4px");
    assert_eq!(t("calc(sin(90deg) * 10px)"), "10px");
    assert_eq!(t("calc(cos(0) * 10px)"), "10px");
    // Infinito y NaN se recortan a valores utiles en vez de propagarse.
    assert_eq!(t("calc(1px * infinity)"), "33554428px");
    assert_eq!(t("calc(1px * NaN)"), "0px");
    assert_eq!(t("calc(1px / 0)"), "33554428px");
    // Fuera de rango: lo calculado se recorta, lo literal se rechaza.
    assert_eq!(t("calc(-5px)"), "0px");
    assert_eq!(t("-5px"), "auto");
    // Invalidas: unidades incompatibles, falta de espacios, division por algo con unidad.
    for bad in [
        "calc(1px + 2)",
        "calc(1px+2px)",
        "calc(1px * 2px)",
        "calc(1 / 2px)",
        "calc()",
        "calc(1px 2px)",
        "min()",
        "clamp(1px, 2px)",
        "calc(1px + )",
        "calc(1s + 1px)",
    ] {
        assert_eq!(t(bad), "auto", "deberia ser invalido: {bad}");
    }
    assert_eq!(computed("z-index: calc(2.6 + 1)", "z-index"), "4");
    assert_eq!(computed("opacity: calc(1 / 4)", "opacity"), "0.25");
    assert_eq!(computed("line-height: calc(1 + 0.5)", "line-height"), "1.5");
    assert_eq!(computed("transition-duration: calc(1s + 500ms)", "transition-duration"), "1.5s");
    assert_eq!(computed("rotate: calc(1turn / 4)", "rotate"), "90deg");
    // Lo que depende de porcentajes lo resuelve quien conoce la referencia.
    let (doc, e) = styled("<html><body><div id=t></div></body></html>", "#t { width: calc(50% - 10px); height: min(50%, 80px) }");
    let s = e.style(by_id(&doc, "t")).unwrap();
    let Size::Length(w) = &s.layout.width else { panic!() };
    assert_eq!(w.resolve(200.0), 90.0);
    let Size::Length(h) = &s.layout.height else { panic!() };
    assert_eq!((h.resolve(100.0), h.resolve(400.0)), (50.0, 80.0));
}

#[test]
fn relative_units() {
    let css = "html { font-size: 20px } #d { font-size: 2em }
               p { font-size: 50%; width: 2em; height: 2rem; top: 1ex; left: 10vw; right: 10vh;
                   bottom: 1vmin; margin-left: 1ch; line-height: 3; padding-top: 1lh }
               b { font-size: 1.5rem; width: 1in; height: 1cm; top: 10mm; left: 12pt;
                   right: 1pc; bottom: 4Q }";
    let (doc, e) = styled(PAGE, css);
    let v = |id: &str, p: &str| value(&doc, &e, id, p);
    assert_eq!(v("d", "font-size"), "40px");
    assert_eq!(v("p", "font-size"), "20px");
    assert_eq!(v("p", "width"), "40px");
    assert_eq!(v("p", "height"), "40px");
    assert_eq!(v("p", "top"), "10px");
    assert_eq!(v("p", "left"), "128px");
    assert_eq!(v("p", "right"), "72px");
    assert_eq!(v("p", "bottom"), "7.2px");
    assert_eq!(v("p", "margin-left"), "10px");
    assert_eq!(v("p", "padding-top"), "60px");
    assert_eq!(v("b", "font-size"), "30px");
    assert_eq!(v("b", "width"), "96px");
    assert_eq!(v("b", "height"), "37.7953px");
    assert_eq!(v("b", "top"), "37.7953px");
    assert_eq!(v("b", "left"), "16px");
    assert_eq!(v("b", "right"), "16px");
    assert_eq!(v("b", "bottom"), "3.77953px");
    // En la raiz, `rem` y `em` se refieren al tamano inicial.
    assert_eq!(one("html { font-size: 2rem }", "html", "font-size"), "32px");
    assert_eq!(one("html { font-size: 2em }", "html", "font-size"), "32px");
}

#[test]
fn font_size_keywords_and_monospace() {
    assert_eq!(computed("font-size: medium", "font-size"), "16px");
    assert_eq!(computed("font-size: xx-large", "font-size"), "32px");
    assert_eq!(computed("font-size: small", "font-size"), "14.2222px");
    assert_eq!(computed("font-size: larger", "font-size"), "19.2px");
    assert_eq!(computed("font-size: smaller", "font-size"), "13.3333px");
    assert_eq!(computed("font-weight: bolder", "font-weight"), "700");
    assert_eq!(computed("font-weight: lighter", "font-weight"), "100");
    // `monospace` usa su propio tamano predeterminado, sin acumularse al anidar.
    let (doc, e) = styled(
        "<html><body><pre id=a><code id=b><span id=c style='font-family: serif'></span></code></pre>\
         <p id=d style='font-size: 20px'><code id=f></code></p></body></html>",
        "",
    );
    assert_eq!(value(&doc, &e, "a", "font-size"), "13px");
    assert_eq!(value(&doc, &e, "b", "font-size"), "13px");
    assert_eq!(value(&doc, &e, "c", "font-size"), "16px");
    // Con un tamano explicito en un ancestro no se escala, como en Chrome.
    assert_eq!(value(&doc, &e, "f", "font-size"), "20px");
    // Los `em` del propio elemento usan ya el tamano escalado: el margen de `<pre>` es 13px.
    assert_eq!(value(&doc, &e, "a", "margin-top"), "13px");
}

#[test]
fn monospace_scaling_follows_how_size_was_given() {
    let (doc, e) = styled(
        "<html><body>\
         <div id=em style='font-size: 2em'><code id=a></code></div>\
         <div id=pc style='font-size: 150%'><code id=b></code></div>\
         <div id=px style='font-size: 10px'><span style='font-size: 2em'><code id=d></code></span></div>\
         <code id=e style='font-size: 1em'></code>\
         <code id=f style='font-size: 16px'></code>\
         <code id=g style='font-size: medium; line-height: 2em'></code>\
         <pre id=h style='font-family: monospace, serif'></pre>\
         <textarea id=t></textarea><button id=u></button>\
         </body></html>",
        "#e, #g { margin-left: 1em }",
    );
    let v = |id: &str, p: &str| value(&doc, &e, id, p);
    // Relativo a un tamano por palabra clave: se escala.
    assert_eq!(v("a", "font-size"), "26px");
    assert_eq!(v("b", "font-size"), "19.5px");
    // Relativo a uno explicito: no.
    assert_eq!(v("d", "font-size"), "20px");
    assert_eq!(v("e", "font-size"), "13px");
    assert_eq!(v("e", "margin-left"), "13px");
    assert_eq!(v("f", "font-size"), "16px");
    // La palabra clave del propio elemento ya da el tamano monoespaciado.
    assert_eq!(v("g", "font-size"), "13px");
    assert_eq!(v("g", "line-height"), "26px");
    assert_eq!(v("g", "margin-left"), "13px");
    // Con otra familia en la lista no es monoespaciada.
    assert_eq!(v("h", "font-size"), "16px");
    // Los controles de formulario fijan Arial de 13.333px; el `<textarea>` no se escala.
    assert_eq!(v("t", "font-size"), "13.3333px");
    assert_eq!(v("u", "font-size"), "13.3333px");
    assert_eq!(v("u", "font-family"), "\"Arial\"");
}

#[test]
fn match_parent_resolves_against_the_parent() {
    let (doc, e) = styled(
        "<html><body><ul id=a><li id=b><span id=c></span></li></ul>\
         <ul dir=rtl><li id=d></li></ul>\
         <div style='text-align: end'><p id=f style='text-align: match-parent'></p></div>\
         <div style='text-align: center'><p id=g style='text-align: -webkit-match-parent'></p></div>\
         </body></html>",
        "",
    );
    let v = |id: &str| value(&doc, &e, id, "text-align");
    assert_eq!(v("a"), "start");
    assert_eq!(v("b"), "left");
    // Los hijos heredan el valor ya resuelto.
    assert_eq!(v("c"), "left");
    assert_eq!(v("d"), "right");
    assert_eq!(v("f"), "right");
    assert_eq!(v("g"), "center");
}

#[test]
fn logical_properties_follow_writing_mode() {
    let css = "div, p, b { margin-inline-start: 1px; margin-block-start: 2px; inline-size: 30px;
                           block-size: 40px; inset-inline-end: 5px;
                           border-start-start-radius: 6px; padding-inline: 7px 8px }
               #p { direction: rtl } #b { writing-mode: vertical-rl; direction: ltr }";
    let (doc, e) = styled(PAGE, css);
    let v = |id: &str, props: &[&str]| -> Vec<String> { props.iter().map(|p| value(&doc, &e, id, p)).collect() };
    assert_eq!(v("d", &["margin-left", "margin-top", "width", "height", "right"]), ["1px", "2px", "30px", "40px", "5px"]);
    assert_eq!(v("d", &["border-top-left-radius", "padding-left", "padding-right"]), ["6px", "7px", "8px"]);
    assert_eq!(v("p", &["margin-right", "margin-left", "left", "border-top-right-radius"]), ["1px", "0px", "5px", "6px"]);
    assert_eq!(v("p", &["padding-right", "padding-left"]), ["7px", "8px"]);
    assert_eq!(v("b", &["margin-top", "margin-right", "width", "height", "bottom"]), ["1px", "2px", "40px", "30px", "5px"]);
    assert_eq!(v("b", &["border-top-right-radius"]), ["6px"]);
    // Las logicas tambien pueden leerse.
    assert_eq!(v("p", &["margin-inline-start"]), ["1px"]);
    assert_eq!(v("b", &["block-size", "margin-block"]), ["40px", "2px 0px"]);
}

#[test]
fn logical_and_physical_compete_by_cascade_order() {
    let margin_left = |css: &str| one(css, "p", "margin-left");
    assert_eq!(margin_left("p { margin-left: 1px; margin-inline-start: 2px }"), "2px");
    assert_eq!(margin_left("p { margin-inline-start: 2px; margin-left: 1px }"), "1px");
    assert_eq!(margin_left("#p { margin-left: 1px } p { margin-inline-start: 2px }"), "1px");
    assert_eq!(margin_left("p { margin-left: 1px !important; margin-inline-start: 2px }"), "1px");
    assert_eq!(one("p { margin: 5px; margin-inline: 2px }", "p", "margin"), "5px 2px");
    // La hoja del agente usa logicas (`margin-block`): el autor las pisa con fisicas.
    assert_eq!(one("p { margin-top: 3px }", "p", "margin"), "3px 0px 16px");
}

#[test]
fn container_queries() {
    let doc = dom("<html><body><div id=c><p id=p></p></div><p id=out></p></body></html>");
    let mut e = StyleEngine::new(Device::default());
    e.add_sheet(
        sheet(
            "#c { container: card / inline-size }
             @container (min-width: 400px) { p { top: 1px } }
             @container card (width < 400px) { p { left: 2px } }
             @container other (width > 0px) { p { right: 3px } }
             @container (height > 10px) { p { bottom: 4px } }
             p { width: 10cqw }",
        ),
        Origin::Author,
    );
    e.restyle(&doc, &NoState);
    // Sin tamano conocido no se cumple ninguna consulta.
    assert_eq!(value(&doc, &e, "p", "top"), "auto");
    assert_eq!(value(&doc, &e, "p", "left"), "auto");
    e.set_container_size(by_id(&doc, "c"), Some((500.0, 300.0)));
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p", "top"), "1px");
    assert_eq!(value(&doc, &e, "p", "left"), "auto");
    assert_eq!(value(&doc, &e, "p", "right"), "auto");
    // `inline-size` no permite consultar la altura.
    assert_eq!(value(&doc, &e, "p", "bottom"), "auto");
    assert_eq!(value(&doc, &e, "p", "width"), "50px");
    assert_eq!(value(&doc, &e, "out", "top"), "auto");
    e.set_container_size(by_id(&doc, "c"), Some((300.0, 300.0)));
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p", "top"), "auto");
    assert_eq!(value(&doc, &e, "p", "left"), "2px");
    assert_eq!(value(&doc, &e, "p", "width"), "30px");
}

#[test]
fn keyframes_and_animated_values() {
    let doc = dom(PAGE);
    let mut e = StyleEngine::new(Device::default());
    e.add_sheet(
        sheet(
            "p { font-size: 10px; width: 10px; animation: grow 2s ease-in infinite;
                 top: 5px !important }
             @keyframes grow { from { width: 2em; opacity: 0 }
                               to { width: 10em; opacity: 1 } }",
        ),
        Origin::Author,
    );
    e.restyle(&doc, &NoState);
    let p = by_id(&doc, "p");
    let frames = e.keyframes("grow").unwrap();
    assert_eq!(frames.frames.len(), 2);
    assert!(e.keyframes("nope").is_none());
    // Los valores de cada fotograma se computan sobre el elemento.
    let from = e.computed_style(&doc, &NoState, p, Some(&frames.frames[0].block)).unwrap();
    let to = e.computed_style(&doc, &NoState, p, Some(&frames.frames[1].block)).unwrap();
    assert_eq!(from.property_value("width"), "20px");
    assert_eq!(to.property_value("width"), "100px");
    assert_eq!(from.diff(&to), [LonghandId::width, LonghandId::opacity]);
    let mid: Vec<PropertyValue> = [LonghandId::width, LonghandId::opacity].iter().map(|id| interpolate(&from.get(*id), &to.get(*id), 0.25)).collect();
    e.set_animated(p, Some(mid.into()));
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p", "width"), "40px");
    assert_eq!(value(&doc, &e, "p", "opacity"), "0.25");
    // Una animacion no puede con `!important`.
    let top = PropertyValue::top(AutoLength::Length(LengthPercentage::Px(50.0)));
    e.set_animated(p, Some(vec![top].into()));
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p", "top"), "5px");
    assert_eq!(value(&doc, &e, "p", "width"), "10px");
    e.set_animated(p, None);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p", "opacity"), "1");
}

#[test]
fn original_display_survives_blockification() {
    let (doc, e) = styled(
        "<html><body><span id=a style='position: absolute'></span>\
         <span id=b style='float: left; display: inline-flex'></span>\
         <div id=c style='position: fixed'></div><span id=d></span>\
         <div style='display: flex'><span id=f></span></div></body></html>",
        "",
    );
    let s = |id: &str| e.style(by_id(&doc, id)).unwrap();
    assert_eq!((s("a").layout.display, s("a").original_display), (Display::Block, Display::Inline));
    assert_eq!((s("b").layout.display, s("b").original_display), (Display::Flex, Display::InlineFlex));
    assert_eq!(s("c").original_display, Display::Block);
    assert_eq!(s("d").original_display, Display::Inline);
    assert_eq!((s("f").layout.display, s("f").original_display), (Display::Block, Display::Inline));
}

#[test]
fn rules_are_indexed_by_their_rarest_class() {
    // CSS atomico: miles de reglas `.dir.atm_N` comparten `.dir`. Indexadas por `.dir`, cada
    // elemento con esa clase compararia todas; por la clase rara, solo la suya.
    let mut css = String::new();
    for i in 0..2000 {
        css.push_str(&format!(".dir.atm_{i} {{ order: {i} }}\n"));
    }
    let doc = dom("<html><body><div id=a class='dir atm_7'></div><div id=b class='dir atm_1999'></div></body></html>");
    let mut engine = StyleEngine::new(Device::default());
    engine.add_sheet(sheet(&css), Origin::Author);
    let stats = engine.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &engine, "a", "order"), "7");
    assert_eq!(value(&doc, &engine, "b", "order"), "1999");
    assert!(stats.selectors_tested < 100, "selectores comparados: {}", stats.selectors_tested);
}

/// Los hijos de un `-webkit-box` vertical con `line-clamp` no se convierten en bloques (Chrome lo
/// trata como `flow-root`); los de un `-webkit-box` sin recorte, si (como los de un flex).
#[test]
fn clamped_webkit_box_keeps_inline_children() {
    let (doc, e) = styled(
        "<html><body><div style='display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:1'><span id=a>1</span><span id=b> comentarios</span></div>\
         <div style='display:-webkit-box;-webkit-box-orient:vertical'><span id=c></span></div>\
         <div style='display:-webkit-box;-webkit-line-clamp:2'><span id=d></span></div></body></html>",
        "",
    );
    let d = |id: &str| e.style(by_id(&doc, id)).unwrap().layout.display;
    assert_eq!((d("a"), d("b")), (Display::Inline, Display::Inline));
    assert_eq!(d("c"), Display::Block);
    assert_eq!(d("d"), Display::Block);
}

#[test]
fn cue_rules_reach_the_whole_cue_and_its_parts() {
    let doc = dom("<html><body><video id=v></video></body></html>");
    let video = doc.descendants(doc.root()).find(|&n| doc.element(n).is_some_and(|e| e.is_html("video"))).unwrap();
    let mut engine = StyleEngine::new(Device::default());
    let css = "video::cue { color: red; font-size: 200% } video::cue(b) { color: blue } \
               ::cue(c.lime, v[voice=\"Ana\"]) { color: lime } ::cue(#uno) { font-style: italic }";
    engine.add_sheet(sheet(css), Origin::Author);
    engine.restyle(&doc, &NoState);
    let base = engine.computed_style(&doc, &NoState, video, None).unwrap();
    let lime = ["lime".to_string()];
    let of = |tag: &str, classes: &[String], annotation: &str, id: &str, parent: &Rc<ComputedStyle>| {
        engine.cue_style(&doc, &NoState, video, &CueTarget { tag, classes, annotation, id, ..CueTarget::default() }, parent)
    };
    let color = |s: &ComputedStyle| s.resolve_color(&s.text.color).to_rgba8();
    let root = of("", &[], "", "uno", &base);
    assert_eq!(color(&root), [255, 0, 0, 255]);
    assert_eq!(root.font.font_size.0, 2.0 * base.font.font_size.0);
    assert_eq!(root.font.font_style, FontStyle::Italic);
    // La hoja del agente de usuario pone el fondo.
    assert_eq!(root.resolve_color(&root.background.background_color).to_rgba8(), [0, 0, 0, 204]);
    assert_eq!(color(&of("b", &[], "", "", &root)), [0, 0, 255, 255]);
    assert_eq!(color(&of("c", &lime, "", "", &root)), [0, 255, 0, 255]);
    assert_eq!(color(&of("v", &[], "Ana", "", &root)), [0, 255, 0, 255]);
    // `<b>`, `<i>` y `<u>` traen su letra de la hoja del agente de usuario.
    let part = |tag: &str| of(tag, &[], "", "", &base);
    assert_eq!(part("b").font.font_weight, FontWeight(700.0));
    assert_eq!(part("i").font.font_style, FontStyle::Italic);
    assert!(part("u").misc.text_decoration_line.underline);
    assert!(!part("b").misc.text_decoration_line.underline);
    // Lo que no casa hereda del padre, sin su fondo.
    let other = of("v", &[], "Eva", "", &root);
    assert_eq!(color(&other), [255, 0, 0, 255]);
    assert_eq!(other.resolve_color(&other.background.background_color).to_rgba8()[3], 0);
}

/// `:past` y `:future` casan con los trozos segun el momento del video, y no cambian la letra.
#[test]
fn cue_past_and_future_change_the_look_but_not_the_font() {
    let doc = dom("<html><body><video id=v></video></body></html>");
    let video = doc.descendants(doc.root()).find(|&n| doc.element(n).is_some_and(|e| e.is_html("video"))).unwrap();
    let mut engine = StyleEngine::new(Device::default());
    let css = "video::cue(:past) { color: red; font-size: 300% } video::cue(c:future) { color: lime; font-weight: bold }";
    engine.add_sheet(sheet(css), Origin::Author);
    engine.restyle(&doc, &NoState);
    let base = engine.computed_style(&doc, &NoState, video, None).unwrap();
    let of = |past: bool, future: bool| engine.cue_style(&doc, &NoState, video, &CueTarget { tag: "c", past, future, ..CueTarget::default() }, &base);
    let color = |s: &ComputedStyle| s.resolve_color(&s.text.color).to_rgba8();
    assert_eq!(color(&of(true, false)), [255, 0, 0, 255]);
    assert_eq!(color(&of(false, true)), [0, 255, 0, 255]);
    assert_eq!(color(&of(false, false)), color(&base));
    for s in [of(true, false), of(false, true)] {
        assert_eq!((s.font.font_size.0, s.font.font_weight), (base.font.font_size.0, base.font.font_weight));
    }
}

#[test]
fn cue_selectors_parse_and_serialize_as_in_chrome() {
    for (text, out) in [
        ("::cue", "::cue"),
        ("video::cue(v)", "video::cue(v)"),
        ("::cue(*)", "::cue(*)"),
        ("::cue(.loud, b)", "::cue(.loud, b)"),
        ("*::before", "::before"),
        ("::cue(:past)", "::cue(:past)"),
        ("::cue(b:future)", "::cue(b:future)"),
    ] {
        assert_eq!(parse_selector_list(text).map(|l| l.to_css()).as_deref(), Some(out), "{text}");
    }
    for bad in [":cue", ":cue(v)", "::cue(v w)", "::cue()", "::cue(v)::before", ":past", "i:future", "::cue(v):past"] {
        assert!(parse_selector_list(bad).is_none(), "{bad}");
    }
}
