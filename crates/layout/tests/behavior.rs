//! Consultas para scripts, desplazamiento, texto y pintado.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_css::NoState;
use rsm_layout::*;

#[test]
fn scrolling_moves_content_without_layout() {
    let mut p = page(
        "<div id=s style=\"overflow:auto;width:100px;height:100px\"><div style=\"height:50px\"></div>\
         <div id=k style=\"position:sticky;top:10px;height:20px\"></div><div id=a style=\"height:400px\"></div></div>\
         <div id=f style=\"position:fixed;top:0;width:5px;height:5px\"></div><div style=\"height:2000px\"></div>",
    );
    let (s, html) = (p.id("s"), p.doc.document_element().unwrap());
    assert_eq!(p.layout.scroll_metrics(s).max_top, 370.0);
    assert_eq!(p.layout.set_scroll(s, 0.0, 60.0), (0.0, 60.0));
    assert_eq!(p.rect("a").y, 10.0);
    assert_eq!(p.rect("k").y, 10.0);
    assert_eq!(p.layout.set_scroll(s, 50.0, 1e9), (0.0, 370.0));
    assert_eq!(p.layout.set_scroll(html, 0.0, 30.0), (0.0, 30.0));
    assert_eq!(p.rect("s").y, -30.0);
    assert_eq!(p.rect("f").y, 0.0);
    assert_eq!(p.update(), LayoutStats::default());
    // Al encoger el contenido, la posicion vuelve a su rango.
    let a = p.id("a");
    p.doc.set_attr(a, "style", "height:100px");
    p.styles.attribute_changed(&p.doc, a, "style", None);
    p.update();
    assert_eq!(p.layout.scroll_metrics(s).top, 70.0);
}

#[test]
fn text_positions_round_trip() {
    if !has_fonts() {
        return;
    }
    for (dir, text) in [
        ("ltr", "hola   mundo con\n varias palabras  que saltan de linea"),
        ("rtl", "שלום עולם טוב"),
        ("ltr", "uno שלום dos"),
        ("ltr", "fin con ligaduras e\u{301} y ñ 👩‍👩‍👧 x"),
    ] {
        let p = page(&format!("<div id=t dir={dir} style=\"width:150px\">{text}</div>"));
        let n = p.doc.get(p.id("t")).unwrap().first_child().unwrap();
        let mut seen = 0;
        for (i, c) in text.char_indices() {
            if !c.is_alphabetic() {
                continue;
            }
            let rects = p.layout.range_rects(n, i..i + c.len_utf8());
            let Some(r) = rects.first().filter(|r| r.w > 2.0) else {
                continue;
            };
            // Un punto cerca de cada lado de la letra da una de sus dos fronteras.
            for x in [r.x + r.w * 0.2, r.x + r.w * 0.8] {
                let at = p.layout.position_at(&p.doc, x, r.y + r.h / 2.0).unwrap();
                assert_eq!(at.node, n);
                let next = i + c.len_utf8();
                let near = at.offset == i || (next..=next + 2).contains(&at.offset);
                assert!(near, "{text}: {i} -> {at:?}");
            }
            let caret = p.layout.caret_rect(TextPosition { node: n, offset: i }).unwrap();
            // Entre dos direcciones, el cursor puede ir tambien junto al caracter anterior.
            let before = text[..i].char_indices().next_back().map_or(i, |p| p.0);
            let near = p.layout.range_rects(n, before..i);
            let edge = near.iter().chain([r]).any(|r| (caret.x - r.x).abs() < 0.1 || (caret.x - r.right()).abs() < 0.1);
            assert!(edge && caret.h > 0.0, "{text}: {i} {caret:?} {r:?}");
            seen += 1;
        }
        assert!(seen > 5);
        // Fuera del texto, la posicion mas cercana.
        assert!(p.layout.position_at(&p.doc, 149.0, 1.0).is_some());
        assert!(p.layout.caret_rect(TextPosition { node: n, offset: text.len() }).is_some());
    }
}

#[test]
fn containers_report_their_size() {
    let mut p = page(
        "<style>#c{container-type:inline-size;padding:5px}@container (min-width:300px){#x{height:50px}}\
         @container (max-width:299px){#x{height:20px}}</style><div id=w><div id=c><div id=x></div></div></div>",
    );
    let settle = |p: &mut Page| {
        for _ in 0..4 {
            let v = p.layout.take_container_changes();
            if v.is_empty() {
                return;
            }
            for (n, s) in v {
                p.styles.set_container_size(n, Some(s));
            }
            p.update();
        }
        panic!("no se estabiliza");
    };
    settle(&mut p);
    assert_eq!(p.rect("x").h, 50.0);
    let w = p.id("w");
    p.doc.set_attr(w, "style", "width:200px");
    p.styles.attribute_changed(&p.doc, w, "style", None);
    p.update();
    settle(&mut p);
    assert_eq!((p.rect("x").w, p.rect("x").h), (190.0, 20.0));
}

#[test]
fn paint_list_is_balanced_and_complete() {
    let p = page(
        "<div style=\"opacity:.5;transform:rotate(5deg);overflow:hidden;height:50px;border:1px solid\">\
         <ul><li>uno</li></ul><div style=\"overflow:hidden;width:20px\"></div></div>\
         <p id=e style=\"width:60px;overflow:hidden;white-space:nowrap;text-overflow:ellipsis\">texto largo de mas</p>\
         <table style=\"border-collapse:collapse\"><tbody><tr><td style=\"border:1px solid\">x</td></tr></tbody></table>\
         <div style=\"columns:2;column-rule:1px solid\">uno<br>dos<br>tres<br>cuatro</div>\
         <img src=\"data: width='10' height='10'\"><b style=\"visibility:hidden\">no</b>",
    );
    let (mut open, mut text) = (Vec::new(), String::new());
    let mut kinds = Vec::new();
    for i in p.layout.paint() {
        match i.kind {
            PaintKind::PushClip => open.push(PaintKind::PopClip),
            PaintKind::PushLayer => open.push(PaintKind::PopLayer),
            PaintKind::PushTransform(_) => open.push(PaintKind::PopTransform),
            PaintKind::PopClip | PaintKind::PopLayer | PaintKind::PopTransform => {
                assert_eq!(open.pop(), Some(i.kind));
            }
            PaintKind::Text => {
                let r = p.layout.glyph_run(i).unwrap();
                assert!(!r.glyphs.is_empty() && r.baseline > i.rect.y);
                assert!(r.glyphs.windows(2).all(|w| w[0].x <= w[1].x));
                let (n, _) = p.layout.paint_source(i).unwrap();
                text.push_str(p.doc.get(n).and_then(|n| n.as_text()).unwrap_or("?"));
            }
            PaintKind::CollapsedBorders => assert_eq!(p.layout.collapsed_borders(i).len(), 4),
            PaintKind::ColumnRules => assert_eq!(p.layout.column_rules(i).len(), 1),
            _ => {}
        }
        kinds.push(std::mem::discriminant(&i.kind));
    }
    assert!(open.is_empty());
    assert!(text.contains("uno") && text.contains("texto largo") && !text.contains("no<"));
    for k in [
        PaintKind::Canvas,
        PaintKind::Symbol,
        PaintKind::Replaced,
        PaintKind::CollapsedBorders,
        PaintKind::ColumnRules,
        PaintKind::PushLayer,
        PaintKind::Extra { hyphen: false },
    ] {
        assert!(kinds.contains(&std::mem::discriminant(&k)), "falta {k:?}");
    }
}

#[test]
fn viewport_change_relayouts_and_memory_is_reclaimed() {
    let mut p = page(&"<p>Parrafo con algo de texto para repartir</p>".repeat(300));
    let before = p.layout.memory_usage();
    for i in 0..60 {
        p.layout.set_viewport(300.0 + i as f32, 400.0);
        let s = p.update();
        // Cambiar el ancho no vuelve a dar forma al texto.
        assert_eq!(s.shaped, 0);
    }
    let after = p.layout.memory_usage();
    assert!(after.fragments < before.fragments * 6, "{before:?} {after:?}");
    let mut d = p.styles.device().clone();
    d.width = 300.0;
    p.styles.set_device(d);
    p.styles.restyle(&p.doc, &NoState);
    p.layout.update(&p.doc, &p.styles, StyleChange::Unknown);
}

/// La posicion estatica de una caja posicionada depende de su `display` especificado, no de
/// la etiqueta.
#[test]
fn static_position_uses_the_specified_display() {
    if !has_fonts() {
        return;
    }
    let p = page(
        "<div style=\"width:300px\">texto <div id=a style=\"display:inline;position:absolute\">x</div>\
         <span id=b style=\"display:block;position:absolute\">y</span></div>",
    );
    let (a, b) = (p.rect("a"), p.rect("b"));
    // En linea: tras el texto, en la misma linea.
    assert!(a.x > 20.0 && a.y == 0.0, "{a:?}");
    // De bloque: al principio de la linea siguiente.
    assert!(b.x == 0.0 && b.y >= 15.0, "{b:?}");
}

/// Una caja en linea posicionada sola en su bloque queda donde empezaria su linea vacia segun
/// `text-align`, como en Chrome: el video de la portada de apple.com (`position:absolute` sin
/// `left`, `translate(-50%)`) se centra asi; sin esto quedaba media pantalla a la izquierda.
#[test]
fn inline_static_position_in_an_empty_line_follows_text_align() {
    let p = page(
        "<div style=\"width:400px;text-align:center;position:relative;height:20px\"><video id=a style=\"position:absolute;width:100px;height:10px\"></video></div>\
         <div style=\"width:400px;text-align:right;position:relative;height:20px\"><img id=b style=\"position:absolute;width:30px;height:10px\"></div>\
         <div style=\"width:400px;text-align:center;text-align-last:left;position:relative;height:20px\"><span id=c style=\"position:absolute\"></span></div>\
         <div style=\"width:400px;text-align:center;position:relative;height:20px\"><div id=d style=\"position:absolute;width:10px;height:10px\"></div></div>",
    );
    assert_eq!(p.rect("a").x, 200.0);
    assert_eq!(p.rect("b").x, 400.0);
    assert_eq!(p.rect("c").x, 0.0);
    // Una caja de bloque empieza siempre al principio.
    assert_eq!(p.rect("d").x, 0.0);
}

/// Si el layout no vio una pasada de estilos, revisa todos los elementos.
#[test]
fn skipped_style_passes_are_still_applied() {
    let mut p = page(
        "<div id=a style=\"height:10px\"></div><div id=b style=\"height:10px\"></div>\
         <div id=c style=\"height:10px\"></div>",
    );
    let set = |p: &mut Page, id: &str, style: &str| {
        let n = p.id(id);
        let old = p.doc.attr(n, "style").map(str::to_string);
        p.doc.set_attr(n, "style", style);
        p.styles.attribute_changed(&p.doc, n, "style", old.as_deref());
    };
    set(&mut p, "a", "height:20px");
    p.styles.restyle(&p.doc, &NoState);
    set(&mut p, "b", "height:30px");
    p.update();
    assert_eq!((p.rect("a").h, p.rect("b").h, p.rect("c").y), (20.0, 30.0, 50.0));
    // Y con cada pasada vista, solo los recalculados.
    set(&mut p, "c", "height:5px");
    p.update();
    assert_eq!((p.rect("c").y, p.rect("c").h), (50.0, 5.0));
}

#[test]
fn optical_size_follows_font_size_unless_disabled() {
    let p = page(
        "<p id=a style='font-size:40px'>x</p><p id=b style='font-size:12px;font-optical-sizing:none'>x</p>\
         <p id=c style=\"font-size:20px;font-variation-settings:'opsz' 9\">x</p>",
    );
    let opsz = |id: &str| {
        let st = p.styles.style(p.id(id)).unwrap();
        let t = text_style(&st.font, None);
        t.variations.iter().rev().find(|v| v.0 == rsm_text::Tag(*b"opsz")).map(|v| v.1)
    };
    assert_eq!(opsz("a"), Some(40.0));
    assert_eq!(opsz("b"), None);
    // Lo explicito prevalece: va despues.
    assert_eq!(opsz("c"), Some(9.0));
}

#[test]
fn overflow_clip_spares_descendants_it_does_not_contain() {
    // Un fijo dentro de una caja absoluta con `overflow: hidden` no lo recorta ella (su bloque
    // contenedor es el viewport); a un absoluto que si contiene, si.
    let p = page(
        "<div id=m style=\"position:absolute;top:0;left:0;width:100px;height:100px;overflow:hidden;z-index:1\">\
         <div id=f style=\"position:fixed;bottom:0;left:0;width:50px;height:20px;background:red;z-index:2\"></div>\
         <div id=a style=\"position:absolute;top:150px;width:50px;height:20px;background:blue;z-index:2\"></div></div>",
    );
    let (f, a) = (p.id("f"), p.id("a"));
    let mut depth = 0;
    let mut seen = Vec::new();
    for i in p.layout.paint() {
        match i.kind {
            PaintKind::PushClip => depth += 1,
            PaintKind::PopClip => depth -= 1,
            PaintKind::Box { .. } => {
                if let Some((n, _)) = p.layout.paint_source(i)
                    && (n == f || n == a)
                {
                    seen.push((n == f, depth));
                }
            }
            _ => {}
        }
    }
    assert_eq!(seen, vec![(true, 0), (false, 1)]);
}

#[test]
fn stacking_contexts_isolate_blended_children() {
    // Un contexto de apilamiento es un grupo aislado: el `mix-blend-mode` de dentro se mezcla
    // con el y no con lo de detras (los mosaicos de Leaflet llevan `plus-lighter`).
    let p = page(
        "<div id=s style=\"position:absolute;z-index:1;width:100px;height:100px\">\
         <img id=t src=\"data: width='10' height='10'\" style=\"position:absolute;mix-blend-mode:plus-lighter\"></div>\
         <div id=n style=\"position:absolute;top:200px;z-index:1;width:10px;height:10px\"></div>",
    );
    let s = p.id("s");
    let (mut layers, mut plain) = (0, 0);
    for i in p.layout.paint() {
        if i.kind == PaintKind::PushLayer {
            match p.layout.paint_source(i) {
                Some((n, _)) if n == s => layers += 1,
                _ => plain += 1,
            }
        }
    }
    assert_eq!(layers, 1, "el contexto con un hijo mezclado abre un grupo");
    assert_eq!(plain, 1, "el propio hijo mezclado; el contexto sin mezclas no");
}

/// En un contenedor flex o grid, un tramo de texto que solo tiene espacios en blanco no se pinta
/// aunque `white-space: pre` los conserve. Las plantillas de YouTube dejan saltos de linea dentro
/// de elementos `inline-flex` con `white-space: pre`: antes cada salto era una linea mas y la fila
/// de visualizaciones de un video media 100 px en vez de una linea.
#[test]
fn white_space_only_runs_are_not_flex_or_grid_items() {
    let p = page(
        "<div id=f style=\"display:inline-flex;white-space:pre;line-height:20px\">\n    <span style=\"display:flex\"></span>\n    \n  </div>\
         <div id=g style=\"display:grid;white-space:pre-wrap;line-height:20px\">\n\n  </div>\
         <div id=b style=\"white-space:pre;line-height:20px\">\n\n</div>",
    );
    assert_eq!(p.rect("f").h, 0.0);
    assert_eq!(p.rect("g").h, 0.0);
    // Fuera de flex y grid se siguen conservando.
    assert_eq!(p.rect("b").h, 40.0);
}

/// Pagina en modo estandar (con `<!DOCTYPE html>`): ahi un alto con porcentaje sobre un alto
/// automatico cuenta como `auto`.
fn standards_page(body: &str) -> Page {
    let doc = dom(&format!("<!DOCTYPE html><html><head><style>body {{ margin: 0 }}</style></head><body>{body}</body></html>"));
    let (mut layout, device) = new_layout();
    let mut styles = engine_for(&doc, device);
    styles.restyle(&doc, &NoState);
    layout.update(&doc, &styles, StyleChange::Unknown);
    Page { doc, styles, layout }
}

/// `height: 10%` con el contenedor sin alto definido es `auto` (10.5), asi que la caja sigue
/// vacia y sus margenes se atraviesan (8.3.1), como en Acid2. Con el alto definido, no.
#[test]
fn percentage_height_on_auto_container_keeps_a_box_empty() {
    let body = |h: &str| {
        format!(
            "<div style=\"{h}\"><div id=a style=\"height:12px\"></div>\
             <div id=e style=\"margin:75px;height:10%\"><div style=\"margin:0 0 -72px\"></div></div>\
             <div id=s style=\"margin:60px 0;height:10px\"></div></div>"
        )
    };
    let p = standards_page(&body(""));
    assert_eq!(p.rect("e").h, 0.0);
    // Margenes 75, 75, -72 y 60 juntos: 75 - 72 = 3 tras el primero.
    assert_eq!(p.rect("s").y, 15.0);
    let p = standards_page(&body("height:500px"));
    assert_eq!(p.rect("e").h, 50.0);
    // El margen -72 del hijo vacio sube a juntarse con el de arriba: 12 + 3 + 50 + 75.
    assert_eq!(p.rect("s").y, 140.0);
}

/// Acid2: `clear` con margenes que atraviesan una caja vacia y un flotado con margen inferior
/// negativo; la holgura resulta negativa y la caja sube por encima de su posicion sin `clear`.
#[test]
fn clearance_after_empty_box_with_percentage_height() {
    let p = standards_page(
        "<div style=\"font:12px Arial;border:12px solid transparent\"><div style=\"margin:48px;height:12px\"></div>\
         <div style=\"float:left;margin:-24px 24px -12px;border:solid 12px;border-top:0;max-height:36px;width:144px\">\
         <div style=\"padding:12px 12px 36px;height:0\"></div></div>\
         <div style=\"margin:75px;height:10%\"><div style=\"margin:0 24px -72px 48px\"></div></div>\
         <div id=s style=\"margin:60px 36px;clear:both;height:10px\"></div></div>",
    );
    // Lo mismo que Chrome: el flotado acaba en 144 - 12 = 132.
    assert_eq!(p.rect("s").y, 132.0);
}

/// Una caja vacia cuyos margenes se atraviesan se coloca sin su margen inferior (8.3.1): con
/// `margin-bottom` negativo no sube. Es el `<strong>` de la sonrisa de Acid2.
#[test]
fn collapsed_through_box_is_placed_without_its_bottom_margin() {
    let p = standards_page(
        "<div style=\"border-top:12px solid;border-bottom:12px solid;width:72px\">\
         <div id=s style=\"display:block;width:72px;margin-bottom:-12px\"></div></div>\
         <div id=a style=\"height:5px\"></div>",
    );
    assert_eq!(p.rect("s").y, 12.0);
    assert_eq!(p.rect("a").y, 24.0);
}

/// Se atraviesa lo que acaba midiendo cero, tambien si es `max-height` quien lo deja asi. Como
/// Chrome (margin-collapse-through-for-various-height-values de WPT).
#[test]
fn a_box_that_max_height_leaves_at_zero_is_collapsed_through() {
    for (height, between) in [
        ("max-height:0", 50.0),
        ("max-height:0%", 101.0),
        ("max-height:calc(0px + 0%)", 50.0),
        ("max-height:1px", 101.0),
        ("max-height:0;min-height:1px", 101.0),
    ] {
        let p = standards_page(&format!(
            "<div style=\"display:flow-root\"><div id=a style=\"height:10px;margin-bottom:50px\"></div>\
             <div style=\"height:1px;margin:50px 0;{height}\"></div><div id=b style=\"height:10px;margin-top:50px\"></div></div>",
        ));
        assert_eq!(p.rect("b").y - 10.0, between, "{height}");
    }
}

/// Regresion (aviso de cookies de CNN): una linea con un `inline-block` alto esquiva los flotados
/// que alcanza con toda su altura, no solo los de su primer pixel. Valores de Chrome.
#[test]
fn tall_inline_block_avoids_every_float_it_reaches() {
    let p = standards_page(
        "<div style=\"width:1000px;font:16px Arial\"><div style=\"float:left;width:490px;height:25px;margin-bottom:10px\"></div>\
         <div style=\"float:left;clear:both;width:490px;height:171px;padding-right:16px;border-right:1px solid\"></div>\
         <div id=d style=\"display:inline-block;width:441px;height:166px\"></div></div>\
         <div style=\"width:1000px;height:300px;font:16px Arial;clear:both\"><div style=\"float:left;width:100px;height:20px\"></div>\
         <div style=\"float:left;clear:left;width:900px;height:180px\"></div><span id=a style=\"display:inline-block;width:200px;height:100px\"></span></div>",
    );
    assert_eq!((p.rect("d").x, p.rect("d").y), (507.0, 0.0));
    // Junto al flotado ancho no cabe: baja hasta que no queda ninguno.
    assert_eq!((p.rect("a").x, p.rect("a").y), (0.0, 406.0));
}

/// Regresion (centro de ayuda de WhatsApp): con `line-height` menor que la fuente, el puntal queda
/// entero por encima de la linea base y la linea no mide lo que va de el a la linea base. Valores
/// de Chrome (Arial 16px).
#[test]
fn tiny_line_height_does_not_reach_down_to_the_baseline() {
    let p = standards_page(
        "<div style=\"font:16px Arial\"><div id=a style=\"line-height:0\">x</div>\
         <div id=b style=\"line-height:0\"><span style=\"display:inline-block;vertical-align:bottom\"></span></div>\
         <div id=c style=\"line-height:0\"><span style=\"display:inline-block;vertical-align:baseline\"></span></div>\
         <div id=f style=\"line-height:2px\">x</div>\
         <div id=e style=\"line-height:0;font-size:30px\">x<span style=\"display:inline-block;vertical-align:top;height:10px;width:5px\"></span></div></div>",
    );
    assert_eq!(p.rect("a").h, 0.0);
    assert_eq!(p.rect("b").h, 0.0);
    assert_eq!(p.rect("c").h, 5.0, "la caja en la linea base sigue bajando hasta ella");
    assert_eq!(p.rect("f").h, 2.0);
    assert_eq!(p.rect("e").h, 10.0);
}

/// `scrollbar-gutter: stable` reserva el canal de la barra aunque no haya nada que desplazar, en
/// cajas que pueden desplazarse (no con `overflow: visible`), tambien en flex, grid y anchos
/// intrinsecos. Valores de Chrome con barras de 15 px.
#[test]
fn stable_scrollbar_gutter_is_reserved_without_overflow() {
    let p = standards_page(
        "<div style=\"font:16px Arial\">\
         <div style=\"overflow:auto;width:200px;height:100px;scrollbar-gutter:stable\"><div id=a>x</div></div>\
         <div style=\"overflow:hidden;width:200px;height:100px;scrollbar-gutter:stable\"><div id=b>x</div></div>\
         <div style=\"width:200px;scrollbar-gutter:stable\"><div id=c>x</div></div>\
         <div style=\"display:flex;overflow:auto;width:200px;scrollbar-gutter:stable\"><div id=d style=\"flex:1\">x</div></div>\
         <div style=\"display:grid;overflow:auto;width:200px;scrollbar-gutter:stable\"><div id=e>x</div></div>\
         <div id=f style=\"overflow:auto;float:left;height:50px;scrollbar-gutter:stable\"><div style=\"width:100px\">x</div></div></div>",
    );
    for id in ["a", "b", "d", "e"] {
        assert_eq!(p.rect(id).w, 185.0, "{id}");
    }
    assert_eq!(p.rect("c").w, 200.0, "con overflow visible no hay canal");
    assert_eq!(p.rect("f").w, 115.0);
}

/// Un boton con `width: auto` mide lo que su contenido aunque sea una caja de bloque, flex o
/// rejilla; con las dos posiciones de un absoluto o estirado en una columna flex, ocupa el hueco.
#[test]
fn buttons_shrink_to_their_content() {
    let inner = "<div style=\"width:40px;height:10px\"></div>";
    let kinds = ["display:block", "display:flex", "display:grid"];
    let buttons: String =
        kinds.iter().enumerate().map(|(i, d)| format!("<button id=b{i} style=\"{d};margin:0 auto;padding:0;border:0\">{inner}</button>")).collect();
    let p = page(&format!(
        "<div style=\"width:300px\">{buttons}<input id=i type=button value=\"\" style=\"display:block;padding:0;border:0;width:auto\">\
         <div style=\"position:relative;height:20px\"><button id=abs style=\"position:absolute;left:10px;right:10px;padding:0;border:0\">{inner}</button></div>\
         <div style=\"display:flex;flex-direction:column\"><button id=col style=\"padding:0;border:0\">{inner}</button></div></div>"
    ));
    for (i, kind) in kinds.iter().enumerate() {
        let r = p.rect(&format!("b{i}"));
        assert_eq!((r.x, r.w), (130.0, 40.0), "{kind}");
    }
    assert!(p.rect("i").w < 300.0);
    assert_eq!(p.rect("abs").w, 280.0);
    assert_eq!(p.rect("col").w, 300.0);
}

/// Una caja posicionada o descendiente sin ancho o sin alto no amplia el desplazamiento, ni
/// aunque una transformacion la mande lejos; un hijo en flujo vacio de la propia caja, si.
#[test]
fn empty_boxes_do_not_make_scrollbars() {
    let scroller = |id: &str, inner: &str| format!("<div id={id} style=\"overflow:auto;position:relative;width:200px;height:100px\">{inner}</div>");
    let p = page(
        &[
            scroller("abs", "<div style=\"position:absolute;left:500px;width:10px;height:0\"></div>"),
            scroller("turned", "<div style=\"transform:rotate(180deg);width:20px;height:20px\"><span style=\"position:absolute;left:-100000px\"></span></div>"),
            scroller("nested", "<div><div style=\"width:500px;height:0\"></div></div>"),
            scroller("child", "<div style=\"width:500px;height:0\"></div>"),
            scroller("full", "<div style=\"position:absolute;left:500px;width:10px;height:1px\"></div>"),
        ]
        .concat(),
    );
    let width = |id: &str| p.layout.scroll_metrics(p.id(id)).width;
    assert_eq!((width("abs"), width("turned"), width("nested")), (200.0, 200.0, 200.0));
    assert_eq!((width("child"), width("full")), (500.0, 510.0));
}

#[test]
fn changing_text_wrap_style_relays_out_like_a_fresh_page() {
    let body =
        |style: &str| format!("<div id=b style=\"width:200px;font-size:16px;{style}\">uno dos tres cuatro cinco seis siete ocho nueve diez once doce</div>");
    let mut p = page(&body(""));
    let plain = p.dump();
    let b = p.id("b");
    for style in ["text-wrap:balance", "text-wrap:pretty", "text-wrap:stable", ""] {
        let old = p.doc.attr(b, "style").map(str::to_string);
        p.doc.set_attr(b, "style", &format!("width:200px;font-size:16px;{style}"));
        p.styles.attribute_changed(&p.doc, b, "style", old.as_deref());
        p.update();
        assert_eq!(p.dump(), page(&body(style)).dump(), "{style}");
    }
    assert_eq!(p.dump(), plain);
    assert_ne!(page(&body("text-wrap:balance")).dump(), plain);
}

/// Un hijo en flujo sin ancho alarga el desplazamiento de una caja que lo tiene, pero no el de
/// una sin area propia: ahi `overflow` no cambia lo que miden `scrollWidth` y `scrollHeight`.
/// Las medidas son las de Chrome.
#[test]
fn an_empty_child_of_a_box_without_area_scrolls_nothing() {
    let child = "<div style=\"height:2000px;width:0\"></div>";
    let cases = [
        ("flat", "overflow:hidden;width:0;height:0"),
        ("flex", "overflow:hidden;width:0;height:0;display:flex"),
        ("grid", "overflow:auto;width:0;height:0;display:grid"),
        ("root", "overflow:scroll;width:0;height:0;display:flow-root;scrollbar-width:none"),
        ("seen", "width:0;height:0"),
        ("sized", "overflow:hidden;width:50px;height:10px"),
        ("padded", "overflow:hidden;width:0;height:0;padding:2px"),
    ];
    let p = page(&cases.iter().map(|(id, style)| format!("<div id={id} style=\"{style}\">{child}</div>")).collect::<String>());
    let area = |id: &str| {
        let m = p.layout.scroll_metrics(p.id(id));
        (m.width, m.height)
    };
    for id in ["flat", "flex", "grid", "root"] {
        assert_eq!(area(id), (0.0, 0.0), "{id}");
    }
    assert_eq!(area("seen"), (0.0, 0.0));
    assert_eq!(area("sized"), (50.0, 2000.0));
    assert_eq!(area("padded"), (4.0, 2004.0));
}

/// El `<summary>` que pone el navegador no es un elemento: el contorno de su `<details>` (el del
/// foco) lo rodea solo a el.
#[test]
fn the_outline_of_a_bare_details_surrounds_its_summary() {
    let p = page("<div style=\"width:200px\"><details open style=\"outline:2px solid\">uno<br>dos</details></div>");
    let rings: Vec<Rect> = p.layout.paint().iter().filter(|i| matches!(i.kind, PaintKind::Outline)).map(|i| i.rect).collect();
    assert_eq!((rings.len(), rings[0].w, rings[0].y), (1, 200.0, 0.0));
    assert!(rings[0].h < 30.0, "solo la linea del summary: {rings:?}");
}
