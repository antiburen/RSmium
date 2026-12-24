//! Valores computados por area: caja, flex, grid, texto, colores, fondos, efectos y shorthands.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_css::values::*;
use rsm_css::*;

/// Comprueba `declaraciones => propiedad: valor computado` sobre un `<div>` suelto.
fn check(cases: &[(&str, &str, &str)]) {
    for (decls, property, expected) in cases {
        assert_eq!(computed(decls, property), *expected, "`{decls}` -> {property}");
    }
}

fn style_of(declarations: &str) -> std::rc::Rc<ComputedStyle> {
    let css = format!("#t {{ {declarations} }}");
    let (doc, engine) = styled("<html><body><div id=t></div></body></html>", &css);
    engine.style(by_id(&doc, "t")).unwrap()
}

#[test]
fn display_position_and_floats() {
    check(&[
        ("display: flex", "display", "flex"),
        ("display: inline flex", "display", "inline-flex"),
        ("display: block flow-root", "display", "flow-root"),
        ("display: inline flow-root", "display", "inline-block"),
        ("display: block flow", "display", "block"),
        ("display: inline grid", "display", "inline-grid"),
        ("display: list-item block", "display", "list-item"),
        ("display: table-cell", "display", "table-cell"),
        ("display: -webkit-box", "display", "-webkit-box"),
        ("display: block; display: inline block flex", "display", "block"),
        ("display: none", "display", "none"),
        ("display: contents", "display", "contents"),
        ("position: sticky", "position", "sticky"),
        ("position: -webkit-sticky", "position", "static"),
        ("float: left; clear: both", "float", "left"),
        ("float: left; clear: both", "clear", "both"),
        // Flotar o posicionar en absoluto convierte la caja en bloque.
        ("display: inline; float: right", "display", "block"),
        ("display: inline-flex; position: absolute", "display", "flex"),
        ("display: table-cell; position: fixed", "display", "block"),
        ("display: inline-grid; float: left", "display", "grid"),
        ("float: left; position: absolute", "float", "none"),
        ("float: left; position: relative", "float", "left"),
        ("z-index: 5", "z-index", "5"),
        ("z-index: -1", "z-index", "-1"),
        ("z-index: 1.5", "z-index", "auto"),
        ("top: 10%; left: -5px", "top", "10%"),
        ("inset: 1px 2px 3px", "inset", "1px 2px 3px"),
        ("inset: 1px 2px 3px", "left", "2px"),
        ("visibility: collapse", "visibility", "collapse"),
    ]);
    // Los hijos de un contenedor flex o grid tambien se convierten en bloque.
    let (doc, e) = styled(
        "<html><body><div id=f><span id=a></span><b id=b style='display: inline-table'></b></div>\
         <span id=c></span></body></html>",
        "#f { display: flex }",
    );
    assert_eq!(value(&doc, &e, "a", "display"), "block");
    assert_eq!(value(&doc, &e, "b", "display"), "table");
    assert_eq!(value(&doc, &e, "c", "display"), "inline");
    // La raiz siempre es un bloque.
    let (doc, e) = styled("<html id=h></html>", "html { display: inline }");
    assert_eq!(value(&doc, &e, "h", "display"), "block");
}

#[test]
fn box_model_and_sizes() {
    check(&[
        ("margin: 1px", "margin", "1px"),
        ("margin: 1px 2px", "margin", "1px 2px"),
        ("margin: 1px 2px 3px", "margin", "1px 2px 3px"),
        ("margin: 1px 2px 3px 4px", "margin", "1px 2px 3px 4px"),
        ("margin: 1px 2px 3px 4px", "margin-left", "4px"),
        ("margin: auto", "margin-top", "auto"),
        ("margin: -5px 10%", "margin", "-5px 10%"),
        ("margin: 1px 2px 3px 4px 5px", "margin", "0px"),
        ("padding: 1em 2px", "padding", "16px 2px"),
        ("padding: -1px", "padding", "0px"),
        ("padding: auto", "padding", "0px"),
        ("width: 50%", "width", "50%"),
        ("width: min-content", "width", "min-content"),
        // Como en Chrome, `fit-content()` solo vale en las pistas de una rejilla.
        ("width: fit-content(10em)", "width", "auto"),
        ("height: fit-content(10px)", "height", "auto"),
        ("max-width: fit-content(10px)", "max-width", "none"),
        ("width: 5px; width: fit-content(10px)", "width", "5px"),
        ("width: -webkit-fill-available", "width", "stretch"),
        ("height: 10", "height", "auto"),
        ("height: 0", "height", "0px"),
        ("min-width: auto", "min-width", "auto"),
        ("max-width: none", "max-width", "none"),
        ("max-width: auto", "max-width", "none"),
        ("max-height: 10vh", "max-height", "72px"),
        ("box-sizing: border-box", "box-sizing", "border-box"),
        ("aspect-ratio: 16 / 9", "aspect-ratio", "16 / 9"),
        ("aspect-ratio: auto 2", "aspect-ratio", "auto 2 / 1"),
        ("aspect-ratio: 1.5", "aspect-ratio", "1.5 / 1"),
        ("overflow: hidden", "overflow", "hidden"),
        ("overflow: hidden scroll", "overflow", "hidden scroll"),
        ("overflow: hidden scroll", "overflow-y", "scroll"),
        // `visible` junto a un eje con scroll pasa a `auto`.
        ("overflow-x: hidden", "overflow", "hidden auto"),
        ("overflow-x: clip; overflow-y: scroll", "overflow-x", "hidden"),
        ("overflow: clip", "overflow", "clip"),
        ("object-fit: cover; object-position: right 10px top", "object-fit", "cover"),
        ("object-position: right 10px top", "object-position", "calc(100% - 10px) 0%"),
        ("object-position: center", "object-position", "50% 50%"),
        ("vertical-align: middle", "vertical-align", "middle"),
        ("vertical-align: -2px", "vertical-align", "-2px"),
        ("vertical-align: 50%", "vertical-align", "50%"),
    ]);
    let s = style_of("width: 25%; margin-left: auto; padding-left: 10%");
    assert_eq!(s.layout.width.resolve(Some(200.0)), Some(50.0));
    assert_eq!(s.layout.width.resolve(None), None);
    assert_eq!(s.surround.margin_left.resolve(100.0), None);
    assert_eq!(s.surround.padding_left.resolve(200.0), 20.0);
}

#[test]
fn borders_outline_and_radius() {
    check(&[
        ("border: 2px solid red", "border", "2px solid rgb(255, 0, 0)"),
        ("border: 2px solid red", "border-top-width", "2px"),
        ("border: 2px solid red", "border-left-style", "solid"),
        ("border: 2px solid red", "border-bottom-color", "rgb(255, 0, 0)"),
        ("border: solid", "border-top-width", "3px"),
        ("border: solid", "border-top-color", "currentcolor"),
        ("border: thin dashed", "border-right-width", "1px"),
        ("border: thick double blue", "border-width", "5px"),
        // Sin estilo, el ancho computado es cero.
        ("border-width: 5px", "border-top-width", "0px"),
        ("border: 5px none red", "border-top-width", "0px"),
        ("border: 5px hidden", "border-width", "0px"),
        ("border-style: solid dotted", "border-style", "solid dotted"),
        ("border-color: red blue green", "border-color", "rgb(255, 0, 0) rgb(0, 0, 255) rgb(0, 128, 0)"),
        ("border-width: 1px 2px; border-style: solid", "border-width", "1px 2px"),
        ("border-top: 1px solid; border-left: 4px dotted green", "border-left", "4px dotted rgb(0, 128, 0)"),
        ("border: 1px solid red; border-left-color: blue", "border", ""),
        ("border-inline: 2px solid; border-block-end: 3px dashed", "border-width", "0px 2px 3px"),
        ("border: solid; border-width: 0.4px", "border-top-width", "1px"),
        ("border: solid; border-width: 2.7px", "border-top-width", "2px"),
        ("border-radius: 4px", "border-radius", "4px"),
        ("border-radius: 1px 2px 3px 4px / 5px 6px", "border-radius", "1px 2px 3px 4px / 5px 6px"),
        ("border-radius: 1px 2px 3px 4px / 5px 6px", "border-bottom-left-radius", "4px 6px"),
        ("border-radius: 50%", "border-top-left-radius", "50%"),
        ("border-top-right-radius: 3px 9px", "border-radius", "0px 3px 0px 0px / 0px 9px 0px 0px"),
        ("border-radius: -1px", "border-radius", "0px"),
        ("outline: 2px dashed blue; outline-offset: -3px", "outline", "2px dashed rgb(0, 0, 255)"),
        ("outline: 2px dashed blue; outline-offset: -3px", "outline-offset", "-3px"),
        ("outline: auto", "outline-style", "auto"),
        ("outline-width: 4px", "outline-width", "0px"),
        ("border-image: url(b.png) 30 fill / 10px / 2 round", "border-image-source", "url(\"b.png\")"),
        ("border-image: url(b.png) 30 fill / 10px / 2 round", "border-image-slice", "30 fill"),
        ("border-image: url(b.png) 30 fill / 10px / 2 round", "border-image-width", "10px"),
        ("border-image: url(b.png) 30 fill / 10px / 2 round", "border-image-outset", "2"),
        ("border-image: url(b.png) 30 fill / 10px / 2 round", "border-image-repeat", "round"),
        ("border-image: linear-gradient(red, blue) 10% 20%", "border-image-slice", "10% 20%"),
        // `border` restablece border-image.
        ("border-image: url(b.png) 30; border: 1px solid", "border-image-source", "none"),
    ]);
}

#[test]
fn flexbox() {
    check(&[
        ("flex: 1", "flex", "1 1 0%"),
        ("flex: 2 3", "flex", "2 3 0%"),
        ("flex: 10px", "flex", "1 1 10px"),
        ("flex: 2 30%", "flex", "2 1 30%"),
        ("flex: 1 1 auto", "flex", "1 1 auto"),
        ("flex: auto", "flex", "1 1 auto"),
        ("flex: none", "flex", "0 0 auto"),
        ("flex: initial", "flex", "0 1 auto"),
        ("flex: 0 0 content", "flex-basis", "content"),
        ("flex: -1", "flex", "0 1 auto"),
        ("flex: 1 2 3 4", "flex", "0 1 auto"),
        ("flex-grow: 2.5; flex-shrink: 0", "flex", "2.5 0 auto"),
        ("flex-flow: column wrap", "flex-direction", "column"),
        ("flex-flow: column wrap", "flex-wrap", "wrap"),
        ("flex-flow: wrap-reverse", "flex-flow", "wrap-reverse"),
        ("flex-flow: row nowrap", "flex-flow", "row"),
        ("order: -2", "order", "-2"),
        ("gap: 10px", "gap", "10px"),
        ("gap: 10px 5%", "gap", "10px 5%"),
        ("gap: 10px 5%", "column-gap", "5%"),
        ("grid-gap: 4px", "row-gap", "4px"),
        ("gap: normal", "gap", "normal"),
        ("gap: -1px", "gap", "normal"),
        ("align-items: center; justify-content: space-between", "align-items", "center"),
        ("justify-content: space-between", "justify-content", "space-between"),
        ("align-self: flex-end", "align-self", "flex-end"),
        ("align-items: safe center", "align-items", "safe center"),
        ("align-items: last baseline", "align-items", "last baseline"),
        ("align-items: first baseline", "align-items", "baseline"),
        ("align-content: space-evenly", "align-content", "space-evenly"),
        ("justify-items: legacy center", "justify-items", "center"),
        ("place-items: center stretch", "place-items", "center stretch"),
        ("place-content: center", "justify-content", "center"),
        ("place-self: end start", "justify-self", "start"),
        // Valores que no admite cada propiedad.
        ("align-items: space-between", "align-items", "normal"),
        ("justify-content: baseline", "justify-content", "normal"),
        ("align-self: left", "align-self", "auto"),
        ("align-content: auto", "align-content", "normal"),
    ]);
}

#[test]
fn grid_templates() {
    check(&[
        ("grid-template-columns: 100px 1fr auto", "grid-template-columns", "100px 1fr auto"),
        ("grid-template-columns: repeat(3, 1fr)", "grid-template-columns", "repeat(3, 1fr)"),
        ("grid-template-columns: repeat(2, 10px [a] 20px)", "grid-template-columns", "repeat(2, 10px [a] 20px)"),
        ("grid-template-columns: repeat(auto-fill, minmax(120px, 1fr))", "grid-template-columns", "repeat(auto-fill, minmax(120px, 1fr))"),
        (
            "grid-template-columns: [full-start] 1fr [main-start] minmax(0, 60ch) [main-end] 1fr [full-end]",
            "grid-template-columns",
            "[full-start] 1fr [main-start] minmax(0px, 480px) [main-end] 1fr [full-end]",
        ),
        ("grid-template-columns: fit-content(200px) min-content max-content", "grid-template-columns", "fit-content(200px) min-content max-content"),
        ("grid-template-columns: 10px repeat(auto-fit, 50px) 20%", "grid-template-columns", "10px repeat(auto-fit, 50px) 20%"),
        ("grid-template-rows: subgrid [a] repeat(2, [b c])", "grid-template-rows", "subgrid [a] repeat(2, [b c])"),
        ("grid-template-rows: none", "grid-template-rows", "none"),
        // Invalidas: auto-fill con pistas flexibles, dos repeticiones automaticas, minmax(fr, ...).
        ("grid-template-columns: repeat(auto-fill, 1fr)", "grid-template-columns", "none"),
        ("grid-template-columns: repeat(auto-fill, 10px) repeat(auto-fit, 20px)", "grid-template-columns", "none"),
        ("grid-template-columns: 1fr repeat(auto-fill, 10px)", "grid-template-columns", "none"),
        ("grid-template-columns: minmax(1fr, 10px)", "grid-template-columns", "none"),
        ("grid-template-columns: repeat(0, 10px)", "grid-template-columns", "none"),
        ("grid-template-columns: repeat(2, repeat(2, 1px))", "grid-template-columns", "none"),
        ("grid-template-columns: -5px", "grid-template-columns", "none"),
        ("grid-template-areas: 'a a b' 'c . b'", "grid-template-areas", "\"a a b\" \"c . b\""),
        ("grid-template-areas: 'a ... b'", "grid-template-areas", "\"a . b\""),
        // Las celdas se cortan como dice Grid: un `-` o `1a` son nombres, y `.b` son dos.
        ("grid-template-areas: '- 1a' '.b'", "grid-template-areas", "\"- 1a\" \". b\""),
        ("grid-template-areas: 'a $'", "grid-template-areas", "none"),
        // Areas no rectangulares o filas desiguales.
        ("grid-template-areas: 'a a' 'a b'", "grid-template-areas", "none"),
        ("grid-template-areas: 'a b' 'c'", "grid-template-areas", "none"),
        ("grid-template-areas: 'a b a'", "grid-template-areas", "none"),
        ("grid-auto-flow: column dense", "grid-auto-flow", "column dense"),
        ("grid-auto-flow: dense", "grid-auto-flow", "row dense"),
        ("grid-auto-rows: 10px minmax(20px, auto)", "grid-auto-rows", "10px minmax(20px, auto)"),
        ("grid-auto-columns: 1fr", "grid-auto-columns", "1fr"),
    ]);
    let s = style_of("grid-template-areas: 'head head' 'side main' 'side foot'");
    let areas = s.grid.grid_template_areas.0.as_ref().unwrap();
    assert_eq!(areas.columns, 2);
    let side = areas.areas.iter().find(|a| &*a.name.0 == "side").unwrap();
    assert_eq!((side.rows.clone(), side.columns.clone()), (1..3, 0..1));
    let s = style_of("grid-template-columns: repeat(auto-fill, minmax(100px, 1fr)) 50px");
    let GridTemplate::Tracks(items) = &s.grid.grid_template_columns else { panic!() };
    assert!(matches!(&items[0], TrackItem::Repeat(RepeatCount::AutoFill, inner)
        if matches!(&inner[0], TrackItem::Size(TrackSize::MinMax(TrackBreadth::Length(_), TrackBreadth::Flex(f))) if *f == 1.0)));
}

#[test]
fn grid_placement_and_shorthands() {
    check(&[
        ("grid-column: 1 / 3", "grid-column", "1 / 3"),
        ("grid-column: 1 / 3", "grid-column-end", "3"),
        ("grid-row: span 2", "grid-row", "span 2"),
        ("grid-row: span 2 / -1", "grid-row-end", "-1"),
        ("grid-column: main", "grid-column-end", "main"),
        ("grid-column: 2", "grid-column-end", "auto"),
        ("grid-column: main-start 2 / span foo", "grid-column", "2 main-start / span foo"),
        ("grid-row: 0", "grid-row-start", "auto"),
        ("grid-row: span 0", "grid-row-start", "auto"),
        ("grid-row: span -1", "grid-row-start", "auto"),
        ("grid-area: 1 / 2 / 3 / 4", "grid-area", "1 / 2 / 3 / 4"),
        ("grid-area: 1 / 2 / 3 / 4", "grid-column-start", "2"),
        ("grid-area: header", "grid-row-end", "header"),
        ("grid-area: header", "grid-area", "header / header / header / header"),
        ("grid-area: 2 / 3", "grid-area", "2 / 3"),
        ("grid-template: 100px 1fr / 50px auto", "grid-template-rows", "100px 1fr"),
        ("grid-template: 100px 1fr / 50px auto", "grid-template-columns", "50px auto"),
        ("grid-template: 100px 1fr / 50px auto", "grid-template", "100px 1fr / 50px auto"),
        ("grid-template: [top] 'a b' 40px [mid] 'c d' / 1fr 2fr", "grid-template-rows", "[top] 40px [mid] auto"),
        ("grid-template: [top] 'a b' 40px [mid] 'c d' / 1fr 2fr", "grid-template-areas", "\"a b\" \"c d\""),
        ("grid-template: [top] 'a b' 40px [mid] 'c d' / 1fr 2fr", "grid-template-columns", "1fr 2fr"),
        ("grid-template: 'a b' 40px 'c d' / 1fr 2fr", "grid-template", "\"a b\" 40px \"c d\" / 1fr 2fr"),
        ("grid-template: none", "grid-template", "none"),
        ("grid-template: 'main side' '- side' / 1fr 2fr", "grid-template-areas", "\"main side\" \"- side\""),
        ("grid: auto-flow dense 20px / 1fr 1fr", "grid-auto-flow", "row dense"),
        ("grid: auto-flow dense 20px / 1fr 1fr", "grid-auto-rows", "20px"),
        ("grid: auto-flow dense 20px / 1fr 1fr", "grid-template-columns", "1fr 1fr"),
        ("grid: 10px 20px / auto-flow 30px", "grid-auto-flow", "column"),
        ("grid: 10px 20px / auto-flow 30px", "grid-auto-columns", "30px"),
        ("grid: 10px 20px / auto-flow 30px", "grid-template-rows", "10px 20px"),
        ("grid-auto-flow: column; grid: 10px / 20px", "grid-auto-flow", "row"),
        ("grid: 10px / 20px", "grid", "10px / 20px"),
    ]);
}

#[test]
fn tables_lists_and_counters() {
    check(&[
        ("border-collapse: collapse", "border-collapse", "collapse"),
        ("border-spacing: 2px 4px", "border-spacing", "2px 4px"),
        ("border-spacing: 3px", "border-spacing", "3px"),
        ("border-spacing: -1px", "border-spacing", "0px"),
        ("table-layout: fixed; caption-side: bottom; empty-cells: hide", "table-layout", "fixed"),
        ("caption-side: bottom", "caption-side", "bottom"),
        ("empty-cells: hide", "empty-cells", "hide"),
        ("list-style: square inside", "list-style-type", "square"),
        ("list-style: square inside", "list-style-position", "inside"),
        ("list-style: url(dot.png) outside", "list-style-image", "url(\"dot.png\")"),
        ("list-style: none", "list-style-type", "none"),
        ("list-style: none", "list-style-image", "none"),
        ("list-style: none url(x.png)", "list-style-type", "none"),
        ("list-style: none url(x.png)", "list-style-image", "url(\"x.png\")"),
        ("list-style: none none", "list-style", "none"),
        ("list-style: none none none", "list-style-type", "disc"),
        ("list-style-type: '-> '", "list-style-type", "\"-> \""),
        ("list-style-type: LOWER-ROMAN", "list-style-type", "lower-roman"),
        ("list-style-type: my-counter-style", "list-style-type", "my-counter-style"),
        ("list-style: inside lower-alpha", "list-style", "inside lower-alpha"),
        ("counter-reset: a b 5 c -2", "counter-reset", "a 0 b 5 c -2"),
        ("counter-increment: a b 2", "counter-increment", "a 1 b 2"),
        ("counter-set: x 3", "counter-set", "x 3"),
        ("counter-reset: none", "counter-reset", "none"),
        ("counter-reset: 5", "counter-reset", "none"),
        (
            "content: 'a' counter(x) counters(y, '.', upper-roman) attr(href) open-quote",
            "content",
            "\"a\" counter(x) counters(y, \".\", upper-roman) attr(href) open-quote",
        ),
        ("content: url(i.png) / 'alt'", "content", "url(\"i.png\")"),
        ("content: none", "content", "none"),
        ("content: counter()", "content", "normal"),
        ("quotes: '<' '>' '<<' '>>'", "quotes", "\"<\" \">\" \"<<\" \">>\""),
        ("quotes: none", "quotes", "none"),
        ("quotes: '<'", "quotes", "auto"),
    ]);
}

#[test]
fn fonts() {
    check(&[
        ("font-family: Arial, 'Times New Roman', sans-serif", "font-family", "Arial, \"Times New Roman\", sans-serif"),
        ("font-family: Times New Roman", "font-family", "\"Times New Roman\""),
        ("font-family: 'serif'", "font-family", "\"serif\""),
        ("font-family: SANS-SERIF", "font-family", "sans-serif"),
        ("font-family: system-ui, -apple-system", "font-family", "system-ui, -apple-system"),
        ("font-family: a, , b", "font-family", "\"Times New Roman\""),
        ("font-family: inherit, serif", "font-family", "\"Times New Roman\""),
        ("font-size: 12pt", "font-size", "16px"),
        ("font-size: 150%", "font-size", "24px"),
        ("font-size: 1.5em", "font-size", "24px"),
        ("font-size: calc(1em + 4px)", "font-size", "20px"),
        ("font-size: -1px", "font-size", "16px"),
        // Las palabras, como la tabla de Chrome con 16 px (y 13 en las de ancho fijo).
        ("font-size: xx-small", "font-size", "9px"),
        ("font-size: x-small", "font-size", "10px"),
        ("font-size: small", "font-size", "13px"),
        ("font-size: large", "font-size", "18px"),
        ("font-size: xxx-large", "font-size", "48px"),
        ("font-family: monospace; font-size: small", "font-size", "12px"),
        ("font-weight: bold", "font-weight", "700"),
        ("font-weight: 350", "font-weight", "350"),
        ("font-weight: 0", "font-weight", "400"),
        ("font-weight: 1001", "font-weight", "400"),
        ("font-style: italic", "font-style", "italic"),
        ("font-style: oblique 20deg", "font-style", "oblique 20deg"),
        ("font-style: oblique", "font-style", "oblique"),
        ("font-stretch: condensed", "font-stretch", "75%"),
        ("font-stretch: 110%", "font-stretch", "110%"),
        ("font-variant: small-caps", "font-variant-caps", "small-caps"),
        ("font-kerning: none", "font-kerning", "none"),
        ("font-feature-settings: 'liga' off, 'smcp', 'ss01' 2", "font-feature-settings", "\"liga\" 0, \"smcp\" 1, \"ss01\" 2"),
        ("font-feature-settings: 'toolong'", "font-feature-settings", "normal"),
        ("font-variation-settings: 'wght' 650, 'wdth' 80.5", "font-variation-settings", "\"wght\" 650, \"wdth\" 80.5"),
        ("line-height: 1.5", "line-height", "1.5"),
        ("line-height: 20px", "line-height", "20px"),
        ("line-height: 150%", "line-height", "24px"),
        ("font-size: 10px; line-height: 2em", "line-height", "20px"),
        ("line-height: normal", "line-height", "normal"),
        ("line-height: -1", "line-height", "normal"),
        ("letter-spacing: 0.1em; word-spacing: 2px", "letter-spacing", "1.6px"),
        ("word-spacing: 2px", "word-spacing", "2px"),
        // Shorthand `font`.
        ("font: italic small-caps bold condensed 20px/1.5 Arial, sans-serif", "font-style", "italic"),
        ("font: italic small-caps bold condensed 20px/1.5 Arial, sans-serif", "font-variant-caps", "small-caps"),
        ("font: italic small-caps bold condensed 20px/1.5 Arial, sans-serif", "font-weight", "700"),
        ("font: italic small-caps bold condensed 20px/1.5 Arial, sans-serif", "font-stretch", "75%"),
        ("font: italic small-caps bold condensed 20px/1.5 Arial, sans-serif", "font-size", "20px"),
        ("font: italic small-caps bold condensed 20px/1.5 Arial, sans-serif", "line-height", "1.5"),
        ("font: italic small-caps bold condensed 20px/1.5 Arial, sans-serif", "font-family", "Arial, sans-serif"),
        ("font: 12px serif", "font", "12px serif"),
        ("font: bold 2em/20px 'A B'", "font", "700 32px / 20px \"A B\""),
        ("font: normal normal 300 10px x", "font-weight", "300"),
        ("line-height: 3; font-weight: bold; font: 10px serif", "line-height", "normal"),
        ("line-height: 3; font-weight: bold; font: 10px serif", "font-weight", "400"),
        ("font: 10px", "font-size", "16px"),
        ("font: serif", "font-size", "16px"),
        ("font: bold italic serif", "font-weight", "400"),
        ("font: caption", "font-family", "system-ui"),
    ]);
}

#[test]
fn text() {
    check(&[
        ("text-align: center", "text-align", "center"),
        ("text-align: -webkit-center", "text-align", "-webkit-center"),
        ("text-align-last: justify", "text-align-last", "justify"),
        ("text-indent: 2em", "text-indent", "32px"),
        ("text-indent: -10%", "text-indent", "-10%"),
        ("text-transform: uppercase", "text-transform", "uppercase"),
        ("white-space: pre-wrap", "white-space", "pre-wrap"),
        ("white-space: nowrap", "text-wrap-mode", "nowrap"),
        ("white-space: nowrap", "white-space-collapse", "collapse"),
        ("white-space: pre", "white-space", "pre"),
        ("white-space: pre-line", "white-space-collapse", "preserve-breaks"),
        ("white-space-collapse: preserve; text-wrap-mode: wrap", "white-space", "pre-wrap"),
        ("white-space-collapse: preserve-spaces", "white-space", ""),
        ("text-wrap: balance", "text-wrap-style", "balance"),
        ("text-wrap: nowrap", "text-wrap-mode", "nowrap"),
        ("text-wrap: wrap pretty", "text-wrap", "pretty"),
        ("word-break: break-all; overflow-wrap: anywhere", "word-break", "break-all"),
        ("word-wrap: break-word", "overflow-wrap", "break-word"),
        ("hyphens: auto; tab-size: 4", "tab-size", "4"),
        ("tab-size: 10px", "tab-size", "10px"),
        ("direction: rtl; unicode-bidi: bidi-override", "unicode-bidi", "bidi-override"),
        ("writing-mode: vertical-rl", "writing-mode", "vertical-rl"),
        ("writing-mode: tb-rl", "writing-mode", "vertical-rl"),
        ("text-overflow: ellipsis", "text-overflow", "ellipsis"),
        ("text-overflow: '>>'", "text-overflow", "\">>\""),
        ("text-decoration: underline", "text-decoration-line", "underline"),
        ("text-decoration: underline overline dotted red 2px", "text-decoration-line", "underline overline"),
        ("text-decoration: underline overline dotted red 2px", "text-decoration-style", "dotted"),
        ("text-decoration: underline overline dotted red 2px", "text-decoration-color", "rgb(255, 0, 0)"),
        ("text-decoration: underline overline dotted red 2px", "text-decoration-thickness", "2px"),
        ("text-decoration: wavy underline", "text-decoration", "underline wavy"),
        ("text-decoration: none", "text-decoration", "none"),
        ("text-decoration: underline underline", "text-decoration-line", "none"),
        ("text-decoration-line: line-through blink", "text-decoration-line", "line-through"),
        ("text-underline-offset: 3px", "text-underline-offset", "3px"),
        ("text-shadow: 1px 2px 3px red, blue 0 0", "text-shadow", "rgb(255, 0, 0) 1px 2px 3px, rgb(0, 0, 255) 0px 0px 0px"),
        ("text-shadow: 1px 2px", "text-shadow", "currentcolor 1px 2px 0px"),
        ("text-shadow: 1px 2px 3px 4px", "text-shadow", "none"),
        ("text-shadow: 1px 2px -3px", "text-shadow", "none"),
        ("cursor: pointer", "cursor", "pointer"),
        ("cursor: url(a.cur) 2 3, url(b.png), move", "cursor", "url(\"a.cur\") 2 3, url(\"b.png\"), move"),
        ("cursor: url(a.cur)", "cursor", "auto"),
        ("user-select: none; pointer-events: none", "user-select", "none"),
        ("pointer-events: none", "pointer-events", "none"),
        ("-webkit-line-clamp: 3; -webkit-box-orient: vertical", "-webkit-line-clamp", "3"),
        ("line-clamp: 2", "-webkit-line-clamp", "none"),
        ("touch-action: pan-x pinch-zoom", "touch-action", "pan-x pinch-zoom"),
        ("touch-action: manipulation", "touch-action", "manipulation"),
        ("will-change: transform, opacity", "will-change", "transform, opacity"),
        ("columns: 3 200px", "columns", "200px 3"),
        ("columns: 3 200px", "column-count", "3"),
        ("column-rule: 2px dotted red", "column-rule", "2px dotted rgb(255, 0, 0)"),
        ("page-break-before: always; break-inside: avoid", "break-before", "page"),
        ("break-inside: avoid", "break-inside", "avoid"),
        ("appearance: none; resize: both", "resize", "both"),
        ("-webkit-appearance: button", "appearance", "auto"),
        ("color-scheme: light dark", "color-scheme", "light dark"),
        ("color-scheme: only dark", "color-scheme", "dark only"),
        ("accent-color: red; caret-color: auto", "accent-color", "rgb(255, 0, 0)"),
    ]);
}

#[test]
fn colors() {
    check(&[
        ("color: #f00", "color", "rgb(255, 0, 0)"),
        ("color: #F00A", "color", "rgba(255, 0, 0, 0.667)"),
        ("color: #00ff0080", "color", "rgba(0, 255, 0, 0.5)"),
        ("color: #12345", "color", "rgb(0, 0, 0)"),
        ("color: RebeccaPurple", "color", "rgb(102, 51, 153)"),
        ("color: transparent", "color", "rgba(0, 0, 0, 0)"),
        ("color: rgb(255, 128, 0)", "color", "rgb(255, 128, 0)"),
        ("color: rgb(100%, 50%, 0%)", "color", "rgb(255, 128, 0)"),
        ("color: rgba(255, 0, 0, 0.5)", "color", "rgba(255, 0, 0, 0.5)"),
        ("color: rgb(255 0 0 / 50%)", "color", "rgba(255, 0, 0, 0.5)"),
        ("color: rgb(300, -5, 0)", "color", "rgb(255, 0, 0)"),
        ("color: rgb(255, 0, 0, 2)", "color", "rgb(255, 0, 0)"),
        ("color: rgb(none 128 0)", "color", "rgb(0, 128, 0)"),
        ("color: rgb(1, 2)", "color", "rgb(0, 0, 0)"),
        ("color: rgb(1, 2%, 3)", "color", "rgb(0, 0, 0)"),
        ("color: rgb(1 2, 3)", "color", "rgb(0, 0, 0)"),
        ("color: rgb(calc(100 + 55), 0, 0)", "color", "rgb(155, 0, 0)"),
        ("color: hsl(120, 100%, 50%)", "color", "rgb(0, 255, 0)"),
        ("color: hsl(120deg 100% 25%)", "color", "rgb(0, 128, 0)"),
        ("color: hsla(240, 100%, 50%, 0.25)", "color", "rgba(0, 0, 255, 0.25)"),
        ("color: hsl(0.5turn 100% 50%)", "color", "rgb(0, 255, 255)"),
        ("color: hsl(-120 100% 50%)", "color", "rgb(0, 0, 255)"),
        ("color: hsl(0 0% 50%)", "color", "rgb(128, 128, 128)"),
        ("color: hwb(0 0% 0%)", "color", "rgb(255, 0, 0)"),
        ("color: hwb(120 20% 40%)", "color", "rgb(51, 153, 51)"),
        ("color: hwb(0 60% 60%)", "color", "rgb(128, 128, 128)"),
        ("color: hwb(0, 0%, 0%)", "color", "rgb(0, 0, 0)"),
        ("color: lab(50% 40 -20)", "color", "lab(50 40 -20)"),
        ("color: lab(50 50% -100% / 0.5)", "color", "lab(50 62.5 -125 / 0.5)"),
        ("color: lch(50% 30 120deg)", "color", "lch(50 30 120)"),
        ("color: oklab(0.5 0.1 -0.1)", "color", "oklab(0.5 0.1 -0.1)"),
        ("color: oklch(70% 0.15 200)", "color", "oklch(0.7 0.15 200)"),
        ("color: oklch(0.7 none 400)", "color", "oklch(0.7 none 40)"),
        ("color: color(display-p3 1 0 0)", "color", "color(display-p3 1 0 0)"),
        ("color: color(srgb 0.5 0.25 1 / 50%)", "color", "color(srgb 0.5 0.25 1 / 0.5)"),
        ("color: color(xyz 0.2 0.3 0.4)", "color", "color(xyz-d65 0.2 0.3 0.4)"),
        ("color: color(unknown 1 0 0)", "color", "rgb(0, 0, 0)"),
        ("color: color-mix(in srgb, red, blue)", "color", "color(srgb 0.5 0 0.5)"),
        ("color: color-mix(in srgb, red 25%, blue)", "color", "color(srgb 0.25 0 0.75)"),
        ("color: color-mix(in srgb, red 20%, blue 20%)", "color", "color(srgb 0.5 0 0.5 / 0.4)"),
        ("color: color-mix(in srgb, red, transparent)", "color", "color(srgb 1 0 0 / 0.5)"),
        ("color: color-mix(in hsl, red, blue)", "color", "color(srgb 1 0 1)"),
        ("color: color-mix(in hsl longer hue, red, blue)", "color", "color(srgb 0 1 0)"),
        ("color: color-mix(in oklab, white, black)", "color", "oklab(0.5 0 0)"),
        ("color: color-mix(in srgb, red 0%, blue 0%)", "color", "rgb(0, 0, 0)"),
        ("color: color-mix(in srgb, red)", "color", "rgb(0, 0, 0)"),
        ("color: color-mix(in srgb longer hue, red, blue)", "color", "rgb(0, 0, 0)"),
        ("color: light-dark(red, blue)", "color", "rgb(255, 0, 0)"),
        ("color: CanvasText", "color", "rgb(0, 0, 0)"),
        ("color: Canvas", "color", "rgb(255, 255, 255)"),
        ("color: LinkText", "color", "rgb(0, 0, 238)"),
        ("color: notacolor", "color", "rgb(0, 0, 0)"),
        ("color: ff0000", "color", "rgb(0, 0, 0)"),
        ("opacity: 0.5", "opacity", "0.5"),
        ("opacity: 150%", "opacity", "1"),
        ("opacity: -1", "opacity", "0"),
    ]);
    // Conversiones a sRGB para pintar.
    let rgba = |decl: &str| {
        let s = style_of(decl);
        s.resolve_color(&s.text.color).to_rgba8()
    };
    assert_eq!(rgba("color: lab(54.29 80.8 69.89)"), [255, 0, 0, 255]);
    assert_eq!(rgba("color: lch(54.29 106.84 40.85)"), [255, 0, 0, 255]);
    assert_eq!(rgba("color: oklab(0.628 0.2249 0.1258)"), [255, 0, 0, 255]);
    assert_eq!(rgba("color: oklch(0.628 0.2577 29.23)"), [255, 0, 0, 255]);
    assert_eq!(rgba("color: oklab(1 0 0)"), [255, 255, 255, 255]);
    assert_eq!(rgba("color: lab(0 0 0)"), [0, 0, 0, 255]);
    assert_eq!(rgba("color: color(srgb-linear 0.2159 0.2159 0.2159)"), [128, 128, 128, 255]);
    assert_eq!(rgba("color: color(xyz-d65 0.9505 1 1.089)"), [255, 255, 255, 255]);
    assert_eq!(rgba("color: color(xyz-d50 0.9642 1 0.8252)"), [255, 255, 255, 255]);
    assert_eq!(rgba("color: color(display-p3 1 1 1)"), [255, 255, 255, 255]);
    assert_eq!(rgba("color: color(display-p3 1 0 0)"), [255, 0, 0, 255]);
    assert_eq!(rgba("color: color(rec2020 0 0 0 / 0.5)"), [0, 0, 0, 128]);
    assert_eq!(rgba("color: color(a98-rgb 1 1 1)"), [255, 255, 255, 255]);
    assert_eq!(rgba("color: color(prophoto-rgb 1 1 1)"), [255, 255, 255, 255]);
    assert_eq!(rgba("color: color-mix(in oklch, red, red)"), [255, 0, 0, 255]);
    assert_eq!(rgba("color: color-mix(in lab, white 50%, black)"), [119, 119, 119, 255]);
}

#[test]
fn color_scheme_drives_system_colors_and_light_dark() {
    let doc = dom("<html><body><div id=a></div><div id=b></div><div id=c><p id=d></p></div></body></html>");
    let css = "#a, #b, #c, #d { color: light-dark(rgb(1, 1, 1), rgb(2, 2, 2)); background-color: Canvas }
               :root { color-scheme: light dark } #b { color-scheme: light } #c { color-scheme: dark }";
    let run = |prefers_dark: bool| {
        let mut e = StyleEngine::new(Device { prefers_dark, ..Device::default() });
        e.add_sheet(sheet(css), Origin::Author);
        e.restyle(&doc, &NoState);
        ["a", "b", "c", "d"].map(|id| (value(&doc, &e, id, "color"), value(&doc, &e, id, "background-color")))
    };
    let (light, dark) = (("rgb(1, 1, 1)".to_string(), "rgb(255, 255, 255)".to_string()), ("rgb(2, 2, 2)".to_string(), "rgb(18, 18, 18)".to_string()));
    assert_eq!(run(false), [light.clone(), light.clone(), dark.clone(), dark.clone()]);
    assert_eq!(run(true), [dark.clone(), light, dark.clone(), dark]);
}

/// `rgb(from origen ...)` y compania: los valores que da Chrome.
#[test]
fn relative_colors() {
    check(&[
        ("color: hsl(from white h s l)", "color", "color(srgb 1 1 1)"),
        ("color: rgb(from red r g b)", "color", "color(srgb 1 0 0)"),
        ("color: rgb(from #336699 r g b / 50%)", "color", "color(srgb 0.2 0.4 0.6 / 0.5)"),
        // Sin `/`, el alfa del origen.
        ("color: rgba(from rgb(10 20 30 / 0.4) b g r)", "color", "color(srgb 0.117647 0.078431 0.039216 / 0.4)"),
        ("color: rgb(from red calc(r * 2) g b)", "color", "color(srgb 2 0 0)"),
        ("color: rgb(from red 50% g none)", "color", "color(srgb 0.5 0 none)"),
        ("color: hsl(from #336699 calc(h + 180) s calc(l * 1.2))", "color", "color(srgb 0.72 0.48 0.24)"),
        ("color: hsl(from red h 50 50)", "color", "color(srgb 0.75 0.25 0.25)"),
        ("color: hwb(from red h w b)", "color", "color(srgb 1 0 0)"),
        ("color: color(from red srgb r g b)", "color", "color(srgb 1 0 0)"),
        ("color: rgb(from rgb(from red g r b) r g b)", "color", "color(srgb 0 1 0)"),
        ("color: rgb(from red r, g, b)", "color", "rgb(0, 0, 0)"),
        ("color: rgb(from red r g)", "color", "rgb(0, 0, 0)"),
        ("color: rgb(from red x y z)", "color", "rgb(0, 0, 0)"),
        ("color: rgb(red r g b)", "color", "rgb(0, 0, 0)"),
    ]);
    let rgba = |d: &str| {
        let s = style_of(&format!("border-top: 1px solid; border-top-{d}"));
        s.resolve_color(&s.surround.border_top_color).to_rgba8()
    };
    // Los canales de `oklch` y `lab` van en su escala: devolver los mismos da el mismo color.
    assert_eq!(rgba("color: oklch(from #336699 l c h)"), [51, 102, 153, 255]);
    assert_eq!(rgba("color: lab(from #336699 l a b)"), [51, 102, 153, 255]);
    assert_eq!(rgba("color: lch(from #336699 l c h / alpha)"), [51, 102, 153, 255]);
    assert_eq!(rgba("color: color(from #336699 display-p3 r g b)"), [51, 102, 153, 255]);
    assert_eq!(rgba("color: color(from #336699 xyz x y z)"), [51, 102, 153, 255]);
}

#[test]
fn a_relative_color_from_currentcolor_stays_symbolic() {
    let s = style_of("color: rgb(0, 0, 255); border: 1px solid rgb(from currentcolor b g r / 50%)");
    assert_eq!(s.property_value("border-top-color"), "rgb(from currentcolor b g r / 50%)");
    assert_eq!(s.resolve_color(&s.surround.border_top_color).to_rgba8(), [255, 0, 0, 128]);
}

#[test]
fn currentcolor_in_color_mix_stays_symbolic() {
    let s = style_of("color: rgb(0, 0, 255); border: 1px solid color-mix(in srgb, currentcolor 50%, red)");
    assert_eq!(s.property_value("border-top-color"), "color-mix(in srgb, currentcolor 50%, rgb(255, 0, 0) 50%)");
    assert_eq!(s.resolve_color(&s.surround.border_top_color).to_rgba8(), [128, 0, 128, 255]);
}

#[test]
fn backgrounds_and_gradients() {
    check(&[
        ("background: red", "background-color", "rgb(255, 0, 0)"),
        ("background: red", "background", "rgb(255, 0, 0)"),
        ("background: url(a.png)", "background-image", "url(\"a.png\")"),
        ("-webkit-mask: url(a.png) 1px 2px / 3px no-repeat exclude", "mask-size", "3px"),
        ("mask: url(a.png) 1px 2px / 3px no-repeat exclude, none", "mask-composite", "exclude, add"),
        ("-webkit-mask-composite: source-in", "mask-composite", "intersect"),
        ("mask: none", "mask", "none"),
        ("background: url('a b.png') no-repeat center / cover fixed content-box padding-box #fff", "background-image", "url(\"a b.png\")"),
        ("background: url(a.png) no-repeat center / cover fixed content-box padding-box #fff", "background-repeat", "no-repeat"),
        ("background: url(a.png) no-repeat center / cover fixed content-box padding-box #fff", "background-position", "50% 50%"),
        ("background: url(a.png) no-repeat center / cover fixed content-box padding-box #fff", "background-size", "cover"),
        ("background: url(a.png) no-repeat center / cover fixed content-box padding-box #fff", "background-attachment", "fixed"),
        ("background: url(a.png) no-repeat center / cover fixed content-box padding-box #fff", "background-origin", "content-box"),
        ("background: url(a.png) no-repeat center / cover fixed content-box padding-box #fff", "background-clip", "padding-box"),
        ("background: url(a.png) no-repeat center / cover fixed content-box padding-box #fff", "background-color", "rgb(255, 255, 255)"),
        (
            "background: url(a.png) no-repeat center / cover fixed content-box padding-box #fff",
            "background",
            "url(\"a.png\") 50% 50% / cover no-repeat fixed content-box padding-box rgb(255, 255, 255)",
        ),
        ("background: border-box red", "background-clip", "border-box"),
        ("background: border-box red", "background-origin", "border-box"),
        ("background: url(a.png), url(b.png) repeat-x, blue", "background-image", "url(\"a.png\"), url(\"b.png\"), none"),
        ("background: url(a.png), url(b.png) repeat-x, blue", "background-repeat", "repeat, repeat-x, repeat"),
        ("background: url(a.png), url(b.png) repeat-x, blue", "background-color", "rgb(0, 0, 255)"),
        // El color solo vale en la ultima capa; una capa vacia invalida todo.
        ("background: red, url(a.png)", "background-image", "none"),
        ("background: url(a.png),", "background-image", "none"),
        ("background-color: blue; background: url(a.png)", "background-color", "rgba(0, 0, 0, 0)"),
        ("background-position: left 10px bottom 20%", "background-position", "10px 80%"),
        ("background-position: right", "background-position", "100% 50%"),
        ("background-position: top", "background-position", "50% 0%"),
        ("background-position: 10px", "background-position", "10px 50%"),
        ("background-position: bottom right", "background-position", "100% 100%"),
        ("background-position: 25% 75%", "background-position", "25% 75%"),
        ("background-position: center right 5px", "background-position", "calc(100% - 5px) 50%"),
        ("background-position: 0 0, center", "background-position", "0px 0px, 50% 50%"),
        ("background-position: left right", "background-position", "0% 0%"),
        ("background-position: 10px left", "background-position", "0% 0%"),
        ("background-position-x: right 5px", "background-position-x", "calc(100% - 5px)"),
        ("background-size: 50% auto, contain", "background-size", "50%, contain"),
        ("background-size: 10px 20px", "background-size", "10px 20px"),
        ("background-size: -1px", "background-size", "auto"),
        ("background-repeat: space round", "background-repeat", "space round"),
        ("background-repeat: repeat-y", "background-repeat", "repeat-y"),
        ("background-clip: text", "background-clip", "text"),
        ("-webkit-background-clip: text", "background-clip", "text"),
        ("background-blend-mode: multiply, screen", "background-blend-mode", "multiply, screen"),
        ("background-image: linear-gradient(red, blue)", "background-image", "linear-gradient(rgb(255, 0, 0), rgb(0, 0, 255))"),
        (
            "background-image: linear-gradient(to right, red 0%, blue 100%)",
            "background-image",
            "linear-gradient(90deg, rgb(255, 0, 0) 0%, rgb(0, 0, 255) 100%)",
        ),
        ("background-image: linear-gradient(to top left, red, blue)", "background-image", "linear-gradient(to top left, rgb(255, 0, 0), rgb(0, 0, 255))"),
        (
            "background-image: linear-gradient(45deg, red 10px, 30%, blue 50% 60%)",
            "background-image",
            "linear-gradient(45deg, rgb(255, 0, 0) 10px, 30%, rgb(0, 0, 255) 50%, rgb(0, 0, 255) 60%)",
        ),
        ("background-image: linear-gradient(0.25turn, red, blue)", "background-image", "linear-gradient(90deg, rgb(255, 0, 0), rgb(0, 0, 255))"),
        ("background-image: repeating-linear-gradient(red, blue 20px)", "background-image", "repeating-linear-gradient(rgb(255, 0, 0), rgb(0, 0, 255) 20px)"),
        (
            "background-image: linear-gradient(in oklch longer hue, red, blue)",
            "background-image",
            "linear-gradient(in oklch longer hue, rgb(255, 0, 0), rgb(0, 0, 255))",
        ),
        ("background-image: -webkit-linear-gradient(left, red, blue)", "background-image", "linear-gradient(90deg, rgb(255, 0, 0), rgb(0, 0, 255))"),
        ("background-image: -webkit-linear-gradient(top, red, blue)", "background-image", "linear-gradient(rgb(255, 0, 0), rgb(0, 0, 255))"),
        ("background-image: radial-gradient(red, blue)", "background-image", "radial-gradient(rgb(255, 0, 0), rgb(0, 0, 255))"),
        (
            "background-image: radial-gradient(circle at top left, red, blue)",
            "background-image",
            "radial-gradient(circle at 0% 0%, rgb(255, 0, 0), rgb(0, 0, 255))",
        ),
        (
            "background-image: radial-gradient(closest-side circle at 10px 20px, red, blue)",
            "background-image",
            "radial-gradient(circle closest-side at 10px 20px, rgb(255, 0, 0), rgb(0, 0, 255))",
        ),
        ("background-image: radial-gradient(50px, red, blue)", "background-image", "radial-gradient(50px, rgb(255, 0, 0), rgb(0, 0, 255))"),
        ("background-image: radial-gradient(10px 20%, red, blue)", "background-image", "radial-gradient(10px 20%, rgb(255, 0, 0), rgb(0, 0, 255))"),
        (
            "background-image: conic-gradient(from 90deg at 25% 75%, red 0deg, blue 180deg)",
            "background-image",
            "conic-gradient(from 90deg at 25% 75%, rgb(255, 0, 0) 0%, rgb(0, 0, 255) 50%)",
        ),
        ("background-image: conic-gradient(red, blue)", "background-image", "conic-gradient(rgb(255, 0, 0), rgb(0, 0, 255))"),
        // Gradientes invalidos.
        ("background-image: linear-gradient(red)", "background-image", "none"),
        ("background-image: linear-gradient(red, 50%)", "background-image", "none"),
        ("background-image: linear-gradient(50%, red, blue)", "background-image", "none"),
        ("background-image: linear-gradient(red, 10%, 20%, blue)", "background-image", "none"),
        ("background-image: linear-gradient(to middle, red, blue)", "background-image", "none"),
        ("background-image: linear-gradient(to left right, red, blue)", "background-image", "none"),
        ("background-image: radial-gradient(circle 10px 20px, red, blue)", "background-image", "none"),
        ("background-image: radial-gradient(circle 10%, red, blue)", "background-image", "none"),
        ("background-image: linear-gradient(red blue)", "background-image", "none"),
        ("background-image: image-set('a.png' 1x, 'b.png' 2x)", "background-image", "url(\"a.png\")"),
        ("background-image: image-set(url(a.jxl) type('image/jxl'), url(a.png) type('image/png'))", "background-image", "url(\"a.png\")"),
        (
            "background-image: image-set(url(a.jxl) type('image/jxl'), url(a.avif) type('image/avif'), url(a.png) type('image/png'))",
            "background-image",
            "url(\"a.avif\")",
        ),
        // `type()` no distingue mayusculas y APNG se decodifica, como en Chrome.
        ("background-image: image-set(url(a.jxl) type('image/jxl'), url(a.webp) type('Image/WebP'))", "background-image", "url(\"a.webp\")"),
        ("background-image: image-set(url(a.jxl) type('image/jxl'), url(a.apng) type('image/apng'))", "background-image", "url(\"a.apng\")"),
        ("background-image: image-set(url(a.jxl) type('image/jxl'), url(a.jpg) type('image/jpg'))", "background-image", "url(\"a.jpg\")"),
        ("background-image: image-set(url(a.jxl) type('image/jxl'), url(b.jpg) type('image/pjpeg'))", "background-image", "url(\"b.jpg\")"),
        ("background-image: image-set(url(a.jxl) type('image/jxl'), url(a.png) type('image/x-png'))", "background-image", "url(\"a.png\")"),
    ]);
}

#[test]
fn shadows_transforms_filters() {
    check(&[
        ("box-shadow: 1px 2px red", "box-shadow", "rgb(255, 0, 0) 1px 2px 0px"),
        ("box-shadow: inset 0 0 4px 2px rgba(0,0,0,.5), 1px 1px blue", "box-shadow", "rgba(0, 0, 0, 0.5) 0px 0px 4px 2px inset, rgb(0, 0, 255) 1px 1px 0px"),
        ("box-shadow: 1px 2px 3px 4px", "box-shadow", "currentcolor 1px 2px 3px 4px"),
        ("box-shadow: none", "box-shadow", "none"),
        ("box-shadow: 1px", "box-shadow", "none"),
        ("box-shadow: 1px 2px -3px", "box-shadow", "none"),
        ("box-shadow: 1px 2px red blue", "box-shadow", "none"),
        ("transform: translate(10px, 50%) rotate(45deg) scale(2)", "transform", "translate(10px, 50%) rotate(45deg) scale(2, 2)"),
        ("transform: translateX(1em) translateY(-5%) translateZ(3px)", "transform", "translate(16px, 0px) translate(0px, -5%) translate3d(0px, 0px, 3px)"),
        ("transform: matrix(1, 0, 0, 1, 10, 20)", "transform", "matrix(1, 0, 0, 1, 10, 20)"),
        (
            "transform: rotate3d(1, 1, 0, 90deg) skew(10deg, 20deg) perspective(100px)",
            "transform",
            "rotate3d(1, 1, 0, 90deg) skew(10deg, 20deg) perspective(100px)",
        ),
        ("transform: scaleX(50%) rotate(0.5turn) rotateY(1rad)", "transform", "scale(0.5, 1) rotate(180deg) rotate3d(0, 1, 0, 57.2958deg)"),
        ("transform: rotate(0)", "transform", "rotate(0deg)"),
        ("transform: none", "transform", "none"),
        ("transform: rotate(45)", "transform", "none"),
        ("transform: translate(10px 20px)", "transform", "none"),
        ("transform: matrix(1, 2, 3)", "transform", "none"),
        ("transform: translateZ(10%)", "transform", "none"),
        ("transform-origin: left top", "transform-origin", "0% 0%"),
        ("transform-origin: 10px 20px 5px", "transform-origin", "10px 20px"),
        ("transform-origin: center", "transform-origin", "50% 50%"),
        ("transform-origin: bottom right", "transform-origin", "100% 100%"),
        ("translate: 10px 20%", "translate", "10px 20%"),
        ("translate: none", "translate", "none"),
        ("rotate: 90deg", "rotate", "90deg"),
        ("rotate: x 45deg", "rotate", "1 0 0 45deg"),
        ("scale: 2", "scale", "2"),
        ("scale: 2 50%", "scale", "2 0.5"),
        ("perspective: 500px; backface-visibility: hidden", "perspective", "500px"),
        ("perspective: none", "perspective", "none"),
        ("color: red", "-webkit-line-clamp", "none"),
        ("transform-style: preserve-3d", "transform-style", "preserve-3d"),
        ("filter: blur(4px) brightness(150%) drop-shadow(1px 2px 3px red)", "filter", "blur(4px) brightness(1.5) drop-shadow(rgb(255, 0, 0) 1px 2px 3px)"),
        (
            "filter: grayscale() hue-rotate(90deg) invert(50%) opacity(0.25) saturate(2) sepia(1) contrast(0)",
            "filter",
            "grayscale(1) hue-rotate(90deg) invert(0.5) opacity(0.25) saturate(2) sepia(1) contrast(0)",
        ),
        ("filter: grayscale(300%)", "filter", "grayscale(1)"),
        ("filter: url(#f) blur(1px)", "filter", "url(\"#f\") blur(1px)"),
        ("filter: blur(-1px)", "filter", "none"),
        ("filter: blur(10%)", "filter", "none"),
        ("backdrop-filter: blur(8px)", "backdrop-filter", "blur(8px)"),
        ("-webkit-backdrop-filter: blur(8px)", "backdrop-filter", "none"),
        ("mix-blend-mode: multiply; isolation: isolate", "mix-blend-mode", "multiply"),
        ("clip-path: circle(50% at center)", "clip-path", "circle(50% at 50% 50%)"),
        ("clip-path: inset(10px 20% round 5px)", "clip-path", "inset(10px 20% 10px 20% round 5px)"),
        ("clip-path: polygon(evenodd, 0 0, 100% 0, 50% 100%)", "clip-path", "polygon(evenodd, 0px 0px, 100% 0px, 50% 100%)"),
        ("clip-path: ellipse(10px 20px) content-box", "clip-path", "ellipse(10px 20px at 50% 50%) content-box"),
        ("clip-path: url(#c)", "clip-path", "url(\"#c\")"),
        ("clip: rect(0, 0, 0, 0)", "clip", "rect(0px, 0px, 0px, 0px)"),
        ("clip: rect(1px auto 2em 4px)", "clip", "rect(1px, auto, 32px, 4px)"),
        ("clip: rect(1px, 2px 3px, 4px)", "clip", "auto"),
        ("clip: rect(10%, 0, 0, 0)", "clip", "auto"),
        ("clip: auto", "clip", "auto"),
        ("clip-path: polygon(0 0)", "clip-path", "polygon(0px 0px)"),
        ("clip-path: circle(-1px)", "clip-path", "none"),
    ]);
    let s = style_of("transform: translate(50%, 10px) scale(2)");
    let m = s.effects.transform.to_matrix(200.0, 100.0);
    assert_eq!((m[0], m[5], m[12], m[13]), (2.0, 2.0, 100.0, 10.0));
    let s = style_of("transform: rotate(90deg) translate(10px, 0)");
    let m = s.effects.transform.to_matrix(0.0, 0.0);
    assert!((m[12]).abs() < 1e-4 && (m[13] - 10.0).abs() < 1e-4);
}

#[test]
fn transitions_and_animations() {
    check(&[
        ("transition: opacity 0.3s ease-in-out 1s", "transition-property", "opacity"),
        ("transition: opacity 0.3s ease-in-out 1s", "transition-duration", "0.3s"),
        ("transition: opacity 0.3s ease-in-out 1s", "transition-timing-function", "cubic-bezier(0.42, 0, 0.58, 1)"),
        ("transition: opacity 0.3s ease-in-out 1s", "transition-delay", "1s"),
        ("transition: all 200ms, color 1s linear", "transition-property", "all, color"),
        ("transition: all 200ms, color 1s linear", "transition-duration", "0.2s, 1s"),
        ("transition: all 200ms, color 1s linear", "transition-timing-function", "ease, linear"),
        ("transition: 1s", "transition-property", "all"),
        ("transition: none", "transition-property", "none"),
        ("transition: width 1s allow-discrete", "transition-behavior", "allow-discrete"),
        ("transition: opacity 1s 2s 3s", "transition-duration", "0s"),
        ("transition: opacity -1s", "transition-duration", "0s"),
        ("transition: BACKGROUND-COLOR 1s", "transition-property", "background-color"),
        (
            "transition: opacity 1s, transform 2s cubic-bezier(0.1, 0.7, 1, 0.1)",
            "transition",
            "opacity 1s ease 0s normal, transform 2s cubic-bezier(0.1, 0.7, 1, 0.1) 0s normal",
        ),
        (
            "transition-timing-function: steps(4, jump-start), step-end, linear(0, 0.5 25%, 1)",
            "transition-timing-function",
            "steps(4, start), steps(1), linear(0 0%, 0.5 25%, 1 100%)",
        ),
        ("transition-timing-function: cubic-bezier(2, 0, 0, 1)", "transition-timing-function", "ease"),
        ("transition-timing-function: steps(0)", "transition-timing-function", "ease"),
        ("-webkit-transition: opacity 1s", "transition-property", "opacity"),
        ("animation: spin 2s linear infinite alternate both paused", "animation-name", "spin"),
        ("animation: spin 2s linear infinite alternate both paused", "animation-duration", "2s"),
        ("animation: spin 2s linear infinite alternate both paused", "animation-timing-function", "linear"),
        ("animation: spin 2s linear infinite alternate both paused", "animation-iteration-count", "infinite"),
        ("animation: spin 2s linear infinite alternate both paused", "animation-direction", "alternate"),
        ("animation: spin 2s linear infinite alternate both paused", "animation-fill-mode", "both"),
        ("animation: spin 2s linear infinite alternate both paused", "animation-play-state", "paused"),
        ("animation: 1s 500ms ease-out 3 a, b 2s", "animation-name", "a, b"),
        ("animation: 1s 500ms ease-out 3 a, b 2s", "animation-delay", "0.5s, 0s"),
        ("animation: 1s 500ms ease-out 3 a, b 2s", "animation-iteration-count", "3, 1"),
        ("animation: none", "animation-name", "none"),
        ("animation: 1s", "animation-name", "none"),
        // El primer identificador que encaja con otra propiedad va a ella, no al nombre.
        ("animation: 1s reverse", "animation-direction", "reverse"),
        ("animation: 1s reverse", "animation-name", "none"),
        ("animation: reverse 1s reverse", "animation-name", "reverse"),
        ("animation: 1s 'my anim'", "animation-name", "my\\ anim"),
        ("animation: a 1s b", "animation-name", "none"),
        ("animation-iteration-count: -1", "animation-iteration-count", "1"),
    ]);
    // Curvas de progreso.
    let ease = |decl: &str, t: f32| style_of(decl).animation.transition_timing_function[0].eval(t);
    assert_eq!(ease("transition-timing-function: linear", 0.3), 0.3);
    assert!((ease("transition-timing-function: ease", 0.5) - 0.8024).abs() < 0.002);
    assert!((ease("transition-timing-function: ease-in", 0.5) - 0.3154).abs() < 0.002);
    assert_eq!(ease("transition-timing-function: ease", 0.0), 0.0);
    assert_eq!(ease("transition-timing-function: ease", 1.0), 1.0);
    assert_eq!(ease("transition-timing-function: steps(4)", 0.49), 0.25);
    assert_eq!(ease("transition-timing-function: steps(4, start)", 0.49), 0.5);
    assert_eq!(ease("transition-timing-function: steps(3, jump-none)", 0.5), 0.5);
    assert_eq!(ease("transition-timing-function: steps(2, jump-both)", 0.6), 2.0 / 3.0);
    assert_eq!(ease("transition-timing-function: step-end", 0.99), 0.0);
    assert_eq!(ease("transition-timing-function: linear(0, 1 50%, 0)", 0.25), 0.5);
    assert_eq!(ease("transition-timing-function: linear(0, 1 50%, 0)", 0.75), 0.5);
}

#[test]
fn interpolation() {
    let lerp = |property: &str, from: &str, to: &str, t: f32| {
        let (a, b) = (style_of(&format!("{property}: {from}")), style_of(&format!("{property}: {to}")));
        let id = LonghandId::from_name(property).unwrap();
        interpolate(&a.get(id), &b.get(id), t).to_css()
    };
    assert_eq!(lerp("width", "10px", "30px", 0.25), "15px");
    assert_eq!(lerp("width", "10%", "30%", 0.5), "20%");
    assert_eq!(lerp("width", "100px", "50%", 0.5), "calc(25% + 50px)");
    // Un redondeo de `t` no deja un `- 0px`.
    assert_eq!(lerp("margin-left", "calc(-50% - 5px)", "-10px", -0.999_999_94), "-100%");
    assert_eq!(lerp("width", "auto", "50px", 0.4), "auto");
    assert_eq!(lerp("width", "auto", "50px", 0.6), "50px");
    assert_eq!(lerp("opacity", "0", "1", 0.3), "0.3");
    assert_eq!(lerp("z-index", "1", "4", 0.5), "3");
    assert_eq!(lerp("color", "rgb(0, 0, 0)", "rgb(255, 255, 255)", 0.5), "rgb(128, 128, 128)");
    assert_eq!(lerp("color", "rgba(255, 0, 0, 1)", "rgba(255, 0, 0, 0)", 0.5), "rgba(255, 0, 0, 0.5)");
    assert_eq!(lerp("color", "red", "transparent", 0.5), "rgba(255, 0, 0, 0.5)");
    assert_eq!(lerp("font-weight", "400", "700", 0.5), "550");
    assert_eq!(lerp("line-height", "1", "2", 0.5), "1.5");
    assert_eq!(lerp("line-height", "normal", "2", 0.5), "2");
    assert_eq!(lerp("margin-left", "0px", "auto", 0.2), "0px");
    assert_eq!(lerp("transform", "translate(0px, 0px)", "translate(100px, 50%)", 0.5), "translate(50px, 25%)");
    assert_eq!(lerp("transform", "rotate(0deg) scale(1)", "rotate(90deg) scale(3)", 0.5), "rotate(45deg) scale(2, 2)");
    assert_eq!(lerp("transform", "scale(1)", "translate(10px, 20px)", 0.5), "matrix(1, 0, 0, 1, 5, 10)");
    assert_eq!(lerp("transform", "rotate(0deg)", "matrix(0, 1, -1, 0, 0, 0)", 0.5), "matrix(0.707107, 0.707107, -0.707107, 0.707107, 0, 0)");
    // Como Chrome: a `none` o a la lista mas corta se le completan las funciones que faltan.
    assert_eq!(lerp("transform", "none", "rotateX(90deg)", 0.25), "rotate3d(1, 0, 0, 22.5deg)");
    assert_eq!(lerp("transform", "none", "rotate(360deg)", 0.5), "rotate(180deg)");
    assert_eq!(lerp("transform", "translateX(0px)", "translateX(10px) rotate(90deg)", 0.5), "translate(5px, 0px) rotate(45deg)");
    // Funciones que no casan y no son planas: se descomponen las matrices.
    assert_eq!(lerp("transform", "scale(1)", "rotateX(90deg)", 0.25), "matrix3d(1, 0, 0, 0, 0, 0.92388, 0.382683, 0, 0, -0.382683, 0.92388, 0, 0, 0, 0, 1)");
    assert_eq!(lerp("box-shadow", "0 0 0 red", "10px 20px 30px blue", 0.5), "rgb(128, 0, 128) 5px 10px 15px");
    assert_eq!(lerp("box-shadow", "0 0 red", "inset 0 0 red", 0.5), "rgb(255, 0, 0) 0px 0px 0px inset");
    assert_eq!(lerp("filter", "blur(0px) opacity(1)", "blur(10px) opacity(0)", 0.5), "blur(5px) opacity(0.5)");
    assert_eq!(lerp("border-top-left-radius", "0px", "10px 20px", 0.5), "5px 10px");
    assert_eq!(lerp("background-position-x", "0%", "100%", 0.25), "25%");
    assert_eq!(lerp("background-size", "10px 20px", "30px 40px", 0.5), "20px 30px");
    assert_eq!(lerp("flex-grow", "1", "2", 0.5), "1.5");
    assert_eq!(lerp("letter-spacing", "normal", "4px", 0.5), "2px");
    assert_eq!(lerp("aspect-ratio", "1 / 1", "4 / 1", 0.5), "2 / 1");
    assert_eq!(lerp("display", "block", "none", 0.9), "none");
    assert_eq!(lerp("visibility", "visible", "hidden", 0.99), "visible");
    assert_eq!(lerp("visibility", "hidden", "visible", 0.01), "visible");
    assert_eq!(lerp("visibility", "hidden", "collapse", 0.4), "hidden");
    assert_eq!(lerp("translate", "0px", "100px 50px", 0.5), "50px 25px");
    assert_eq!(lerp("scale", "1", "3 5", 0.5), "2 3");
    // A `none` le vale la funcion del otro extremo sin efecto.
    assert_eq!(lerp("translate", "none", "100px", 0.5), "50px");
    assert_eq!(lerp("translate", "none", "100px", -1.0), "-100px");
    assert_eq!(lerp("rotate", "30deg", "none", 0.25), "22.5deg");
    assert_eq!(lerp("scale", "2", "none", 0.5), "1.5");
    assert_eq!(lerp("rotate", "none", "none", 0.5), "none");
    // Ejes distintos: con un giro nulo manda el eje del otro; si no, el arco entre los dos, con
    // los valores que da WPT (`rotate-interpolation.html`).
    assert_eq!(lerp("rotate", "0 1 0 100deg", "0 1 0 -100deg", 0.25), "0 1 0 50deg");
    assert_eq!(lerp("rotate", "1 0 0 0deg", "0 1 0 10deg", 0.25), "0 1 0 2.5deg");
    assert_eq!(lerp("rotate", "1 1 0 90deg", "0 1 1 135deg", 0.25), "0.544172 0.799255 0.255083 94.834deg");
    assert_eq!(lerp("rotate", "1 1 0 90deg", "0 1 1 135deg", -1.0), "0.673392 -0.063189 -0.73658 124.975deg");
    assert_eq!(lerp("transform", "rotateX(90deg)", "rotateY(90deg)", 0.5), "rotate3d(0.707107, 0.707107, 0, 70.5288deg)");
}

#[test]
fn composition() {
    let over = |property: &str, below: &str, value: &str, accumulate: bool| {
        let (a, b) = (style_of(&format!("{property}: {below}")), style_of(&format!("{property}: {value}")));
        let id = LonghandId::from_name(property).unwrap();
        a.get(id).composite(&b.get(id), accumulate).map_or_else(|| "discreto".to_string(), |v| v.to_css())
    };
    for accumulate in [false, true] {
        assert_eq!(over("width", "10px", "5px", accumulate), "15px");
        assert_eq!(over("width", "10%", "5px", accumulate), "calc(10% + 5px)");
        assert_eq!(over("width", "auto", "5px", accumulate), "discreto");
        assert_eq!(over("display", "block", "none", accumulate), "discreto");
        assert_eq!(over("translate", "10px", "1px 2px", accumulate), "11px 2px");
        assert_eq!(over("rotate", "30deg", "15deg", accumulate), "45deg");
        assert_eq!(over("color", "rgb(10, 20, 30)", "rgb(1, 2, 3)", accumulate), "rgb(11, 22, 33)");
    }
    // `scale` multiplica al sumar; al acumular suma lo que se aparta de 1.
    assert_eq!(over("scale", "2 1", "3 1", false), "6 1");
    assert_eq!(over("scale", "2 1", "3 1", true), "4 1");
    // Las listas de `transform`, `filter` y sombras van una detras de otra; al acumular, a pares.
    assert_eq!(over("transform", "translateX(10px)", "translateX(5px)", false), "translate(10px, 0px) translate(5px, 0px)");
    assert_eq!(over("transform", "translateX(10px)", "translateX(5px)", true), "translate(15px, 0px)");
    assert_eq!(over("filter", "blur(1px)", "blur(2px)", false), "blur(1px) blur(2px)");
    assert_eq!(over("filter", "blur(1px) brightness(2)", "blur(2px)", true), "blur(3px) brightness(2)");
}

#[test]
fn transform_matrices_interpolate_by_decomposition() {
    let lerp = |from: &str, to: &str, t: f32| {
        let (a, b) = (style_of(&format!("transform: {from}")), style_of(&format!("transform: {to}")));
        let id = LonghandId::transform;
        interpolate(&a.get(id), &b.get(id), t).to_css()
    };
    // En el espacio: el giro sobre X se deshace por el arco mientras aparece el de Z.
    assert_eq!(
        lerp("matrix3d(1, 0, 0, 0, 0, 0, 1, 0, 0, -1, 0, 0, 0, 0, 0, 1)", "matrix(0, 1, -1, 0, 0, 0)", 0.5),
        "matrix3d(0.666667, 0.666667, 0.333333, 0, -0.666667, 0.333333, 0.666667, 0, 0.333333, -0.666667, 0.666667, 0, 0, 0, 0, 1)"
    );
    // Funciones distintas: desde ellas, matrices; las anteriores siguen siendo funciones.
    assert_eq!(
        lerp("translateX(10px) rotateX(90deg)", "translateX(30px) scale(3)", 0.5),
        "translate(20px, 0px) matrix3d(2, 0, 0, 0, 0, 1.41421, 1.41421, 0, 0, -0.707107, 0.707107, 0, 0, 0, 0, 1)"
    );
    assert_eq!(lerp("perspective(100px)", "translateZ(10px)", 0.5), "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, -0.005, 0, 0, 5, 0.975)");
    // Una que no se puede invertir cambia de golpe.
    assert_eq!(lerp("scale(0)", "matrix(1, 0, 0, 1, 10, 0)", 0.25), "scale(0, 0)");
}

#[test]
fn filter_and_shadow_lists_of_different_length_interpolate() {
    let lerp = |property: &str, from: &str, to: &str| {
        let (a, b) = (style_of(&format!("{property}: {from}")), style_of(&format!("{property}: {to}")));
        let id = LonghandId::from_name(property).unwrap();
        interpolate(&a.get(id), &b.get(id), 0.5).to_css()
    };
    assert_eq!(lerp("filter", "none", "blur(10px) brightness(3)"), "blur(5px) brightness(2)");
    assert_eq!(lerp("box-shadow", "none", "10px 20px 30px red"), "rgba(255, 0, 0, 0.5) 5px 10px 15px");
    assert_eq!(lerp("text-shadow", "2px 2px red", "2px 2px red, 4px 4px blue"), "rgb(255, 0, 0) 2px 2px 0px, rgba(0, 0, 255, 0.5) 2px 2px 0px");
}

#[test]
fn basic_shapes_interpolate_piece_by_piece() {
    let lerp = |from: &str, to: &str, t: f32| {
        let (a, b) = (style_of(&format!("clip-path: {from}")), style_of(&format!("clip-path: {to}")));
        let id = LonghandId::from_name("clip-path").unwrap();
        interpolate(&a.get(id), &b.get(id), t).to_css()
    };
    assert_eq!(lerp("circle(10px at 0px 0px)", "circle(30px at 100% 50%)", 0.5), "circle(20px at 50% 25%)");
    assert_eq!(lerp("inset(0px)", "inset(10px 20px round 8px)", 0.5), "inset(5px 10px 5px 10px round 4px)");
    assert_eq!(lerp("polygon(0px 0px, 10px 0px, 0px 10px)", "polygon(10px 0px, 30px 0px, 0px 50px)", 0.5), "polygon(5px 0px, 20px 0px, 0px 30px)");
    assert_eq!(lerp("ellipse(10px 20px at 0px 0px)", "ellipse(20px 40px at 0px 0px)", -2.0), "ellipse(0px 0px at 0px 0px)");
    // Formas, cajas o numeros de puntos distintos y radios con palabra cambian de golpe.
    for (from, to) in [
        ("circle(10px)", "ellipse(10px 10px)"),
        ("circle(10px) content-box", "circle(20px) padding-box"),
        ("polygon(0px 0px, 10px 0px)", "polygon(0px 0px)"),
        ("circle(closest-side)", "circle(20px)"),
    ] {
        assert_eq!(lerp(from, to, 0.25), style_of(&format!("clip-path: {from}")).get(LonghandId::clip_path).to_css(), "{from} -> {to}");
    }
}

#[test]
fn motion_paths_interpolate_within_the_same_function() {
    let lerp = |from: &str, to: &str, t: f32| {
        let (a, b) = (style_of(&format!("offset-path: {from}")), style_of(&format!("offset-path: {to}")));
        let id = LonghandId::from_name("offset-path").unwrap();
        interpolate(&a.get(id), &b.get(id), t).to_css()
    };
    assert_eq!(lerp("ray(10deg sides contain)", "ray(50deg sides contain)", 0.25), "ray(20deg sides contain)");
    assert_eq!(lerp("ray(0deg at 0px 0px)", "ray(90deg at 10% 20px)", 0.5), "ray(45deg at 5% 10px)");
    assert_eq!(lerp("path('M 0 0 H 10')", "path('M 10 10 H 30')", 0.5), "path(\"M 5 5 H 20\")");
    // `stroke-dasharray`: las listas se repiten hasta el comun multiplo y no bajan de cero.
    let dashes = |a: &str, b: &str, t: f32| {
        let (a, b) = (style_of(&format!("stroke-dasharray: {a}")), style_of(&format!("stroke-dasharray: {b}")));
        let id = LonghandId::stroke_dasharray;
        interpolate(&a.get(id), &b.get(id), t).to_css()
    };
    assert_eq!(dashes("5 10", "15 0 25", 0.5), "10px, 5px, 15px, 12.5px, 2.5px, 17.5px");
    assert_eq!(dashes("5 5", "10 15", -2.0), "0px, 0px");
    assert_eq!(dashes("none", "10", 0.4), "none");
    // La esquina que falta es cero en las unidades de la otra, y solo se calla en `0px`.
    assert_eq!(lerp("inset(10px)", "inset(20px round 50%)", 0.0), "inset(10px round 0%)");
    assert_eq!(lerp("inset(10px)", "inset(20px round 8px)", 0.0), "inset(10px)");
    // Las marcas de un arco no se quedan a medias.
    assert_eq!(lerp("path('M 0 0 A 10 10 0 1 0 20 0')", "path('M 0 0 A 30 30 0 0 1 40 0')", 0.25), "path(\"M 0 0 A 15 15 0 1 1 25 0\")");
    assert_eq!(lerp("inset(0px) content-box", "inset(10px) content-box", 0.5), "inset(5px) content-box");
    // Funciones, tamanos, cajas u ordenes distintas cambian de golpe.
    for (from, to) in [
        ("ray(10deg)", "ray(20deg closest-corner)"),
        ("ray(10deg contain)", "ray(20deg)"),
        ("ray(10deg)", "circle(10px)"),
        ("circle(10px)", "circle(20px) content-box"),
        ("circle(10px)", "circle(20px at 0px 0px)"),
        ("path(\"M 0 0 H 10\")", "path(\"M 0 0 V 10\")"),
        ("none", "ray(20deg)"),
    ] {
        assert_eq!(lerp(from, to, 0.25), style_of(&format!("offset-path: {from}")).get(LonghandId::offset_path).to_css(), "{from} -> {to}");
    }
}

#[test]
fn computed_shorthand_serialization() {
    let s = style_of(
        "margin: 1px 2px; padding: 3px; border: 1px solid red; outline: 2px dotted; flex: 2 1 10px; gap: 4px 8px; overflow: hidden; inset: 0; transition: opacity 1s; list-style: square inside; columns: 2; font: bold 20px/2 serif; place-items: center",
    );
    for (name, expected) in [
        ("margin", "1px 2px"),
        ("padding", "3px"),
        ("border", "1px solid rgb(255, 0, 0)"),
        ("border-top", "1px solid rgb(255, 0, 0)"),
        ("border-width", "1px"),
        ("outline", "2px dotted"),
        ("flex", "2 1 10px"),
        ("gap", "4px 8px"),
        ("overflow", "hidden"),
        ("inset", "0px"),
        ("transition", "opacity 1s ease 0s normal"),
        ("list-style", "inside square"),
        ("columns", "2"),
        ("font", "700 20px / 2 serif"),
        ("place-items", "center"),
        ("margin-inline", "2px"),
        ("border-block-color", "rgb(255, 0, 0)"),
        ("all", ""),
        ("not-a-property", ""),
    ] {
        assert_eq!(s.property_value(name), expected, "{name}");
    }
}

#[test]
fn quirks_mode_values() {
    let mut doc = dom("<html><body><div id=t></div></body></html>");
    doc.quirks_mode = rsm_dom::QuirksMode::Quirks;
    let css = "#t { width: 100; margin: 5 10; color: ff0000; background-color: 0f0; border: 3 solid; border-color: 123456; font-size: 20; top: 7; line-height: 2; z-index: 3; box-shadow: 0 0 5 red; border-radius: 4 }";
    let run = |quirks: bool| {
        let mut e = StyleEngine::new(Device::default());
        let s = StyleSheet::parse(css, ParseOptions { quirks, base: None });
        e.add_sheet(std::rc::Rc::new(s), Origin::Author);
        e.restyle(&doc, &NoState);
        [
            "width",
            "margin",
            "color",
            "background-color",
            "border-top-width",
            "border-top-color",
            "font-size",
            "top",
            "line-height",
            "box-shadow",
            "border-radius",
        ]
        .map(|p| value(&doc, &e, "t", p))
    };
    assert_eq!(run(true), ["100px", "5px 10px", "rgb(255, 0, 0)", "rgb(0, 255, 0)", "0px", "rgb(18, 52, 86)", "20px", "7px", "2", "none", "0px"]);
    assert_eq!(run(false), ["auto", "0px", "rgb(0, 0, 0)", "rgba(0, 0, 0, 0)", "0px", "currentcolor", "16px", "auto", "2", "none", "0px"]);
}

#[test]
fn urls_keep_their_base_and_images_are_listed() {
    let doc = dom("<html><body><div id=a></div><div id=b></div><ul><li id=c></li></ul></body></html>");
    let mut e = StyleEngine::new(Device::default());
    let s = StyleSheet::parse(
        "#a { background: url(img/a.png), linear-gradient(red, blue), url('b.png') } #b { background-image: url(img/a.png); cursor: url(c.cur), auto }
         #c { list-style-image: url(d.png) } #c::before { content: url(e.png) } #zzz { background: url(unused.png) }
         @font-face { font-family: F; src: url(f.woff2) }",
        ParseOptions { quirks: false, base: Some("https://example.test/css/s.css".into()) },
    );
    e.add_sheet(std::rc::Rc::new(s), Origin::Author);
    e.restyle(&doc, &NoState);
    let mut urls: Vec<String> = e.referenced_images().iter().map(|u| u.url.to_string()).collect();
    urls.sort();
    assert_eq!(urls, ["b.png", "c.cur", "d.png", "e.png", "img/a.png"]);
    assert!(e.referenced_images().iter().all(|u| u.base.as_deref() == Some("https://example.test/css/s.css")));
    let fonts = e.font_faces();
    assert_eq!(fonts.len(), 1);
    assert!(matches!(&fonts[0].sources[0], FontSource::Url { url, .. } if &*url.url == "f.woff2" && url.base.is_some()));
    // Las URL de un atributo `style` se resuelven contra el documento: no llevan base.
    let (doc, e) = styled("<html><body><div id=t style='background: url(x.png)'></div></body></html>", "");
    let s = e.style(by_id(&doc, "t")).unwrap();
    assert_eq!(s.background.background_image[0].url().unwrap().base, None);
}

#[test]
fn resolved_values_replace_currentcolor() {
    let s = style_of("color: red; border: 1px solid; outline: 2px solid");
    assert_eq!(s.property_value("border-top-color"), "currentcolor");
    assert_eq!(s.resolved_value("border-top-color"), "rgb(255, 0, 0)");
    assert_eq!(s.resolved_value("border-inline-end-color"), "rgb(255, 0, 0)");
    assert_eq!(s.resolved_value("border"), "1px solid rgb(255, 0, 0)");
    assert_eq!(s.resolved_value("outline-color"), "rgb(255, 0, 0)");
    assert_eq!(s.resolved_value("width"), "auto");
}

/// `scrollbar-gutter` se analiza y se escribe como en Chrome (`getComputedStyle`).
#[test]
fn scrollbar_gutter() {
    check(&[
        ("", "scrollbar-gutter", "auto"),
        ("scrollbar-gutter: stable", "scrollbar-gutter", "stable"),
        ("scrollbar-gutter: stable both-edges", "scrollbar-gutter", "stable both-edges"),
        ("scrollbar-gutter: both-edges stable", "scrollbar-gutter", "stable both-edges"),
        ("scrollbar-gutter: stable; scrollbar-gutter: both-edges", "scrollbar-gutter", "stable"),
        ("scrollbar-gutter: stable stable", "scrollbar-gutter", "auto"),
    ]);
}
