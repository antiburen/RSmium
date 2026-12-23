//! Interaccion: estados, enlaces, desplazamiento, seleccion, busqueda, foco y formularios.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_engine::host::*;
use rsm_gfx::Color;

const CTRL: Modifiers = Modifiers { ctrl: true, shift: false, alt: false, meta: false };
const SHIFT: Modifiers = Modifiers { ctrl: false, shift: true, alt: false, meta: false };

#[test]
fn hover_active_and_cursor() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><style>a{color:blue} a:hover{color:red} a:active{color:green} p{margin:0}</style><p><a id=a href='/x'>enlace largo</a></p><p id=p style='margin-top:100px'>texto</p>");
    assert_eq!(t.style("a", "color"), "rgb(0, 0, 255)");
    t.move_to(20, 14);
    assert_eq!(t.style("a", "color"), "rgb(255, 0, 0)");
    assert_eq!(t.host.cursors.last(), Some(&Cursor::Hand));
    assert_eq!(t.host.links.last(), Some(&Some("https://example.test/x".to_string())));
    t.input(InputEvent::MouseDown { button: MouseButton::Left, x: 20, y: 14, clicks: 1, mods: Modifiers::default() });
    assert_eq!(t.style("a", "color"), "rgb(0, 128, 0)");
    t.move_to(20, 130);
    t.input(InputEvent::MouseUp { button: MouseButton::Left, x: 20, y: 130, mods: Modifiers::default() });
    // Se solto fuera: no hay clic ni navegacion.
    assert!(t.host.navigations.is_empty());
    t.move_to(20, 130);
    assert_eq!(t.style("a", "color"), "rgb(0, 0, 255)");
    assert_eq!(t.host.cursors.last(), Some(&Cursor::Text));
    assert_eq!(t.host.links.last(), Some(&None));
    // Mover sin cambiar de elemento no envia nada mas.
    let n = t.host.cursors.len() + t.host.links.len();
    t.move_to(22, 131).move_to(24, 132);
    assert_eq!(t.host.cursors.len() + t.host.links.len(), n);
}

#[test]
fn links_navigate_with_the_right_disposition() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><style>a{display:block;height:30px}</style><a id=a href='uno'>a</a><a id=b href='dos' target=_blank>b</a><a id=c href='javascript:alert(1)'>c</a><a id=d href='#fin'>d</a><div style='height:2000px'></div><p id=fin>fin</p>");
    t.click_on("a");
    t.click_with(20, 20, MouseButton::Left, CTRL);
    t.click_with(20, 20, MouseButton::Middle, Modifiers::default());
    t.click_with(20, 20, MouseButton::Left, SHIFT);
    t.click_on("b");
    t.click_on("c");
    let got: Vec<(&str, Disposition)> = t.host.navigations.iter().map(|n| (n.url.as_str(), n.disposition)).collect();
    assert_eq!(
        got,
        [
            ("https://example.test/dir/uno", Disposition::CurrentTab),
            ("https://example.test/dir/uno", Disposition::BackgroundTab),
            ("https://example.test/dir/uno", Disposition::BackgroundTab),
            ("https://example.test/dir/uno", Disposition::NewWindow),
            ("https://example.test/dir/dos", Disposition::ForegroundTab),
        ]
    );
    assert!(t.host.navigations.iter().all(|n| n.user_gesture && n.method == "GET"));
    // Un fragmento no navega: desplaza y lo anota en el historial.
    t.click_on("d");
    assert_eq!(t.host.navigations.len(), 5);
    assert_eq!(t.host.same_document, ["https://example.test/dir/page.html#fin"]);
    assert!(t.page.scroll_position().1 > 1000.0);
    assert!(t.rect("fin")[1] < 600.0);
    t.page.restore_same_document(&mut t.host, "https://example.test/dir/page.html", 0);
    assert_eq!(t.page.scroll_position().1, 0.0);
}

#[test]
fn target_pseudo_class_and_initial_fragment() {
    let mut t = Test::new();
    t.load_as(
        "https://example.test/p#b",
        "text/html; charset=utf-8",
        b"<!DOCTYPE html><style>:target{color:red}</style><div style='height:3000px'></div><p id=b>b</p><div style='height:3000px'></div>",
    );
    t.tick(20);
    assert_eq!(t.style("b", "color"), "rgb(255, 0, 0)");
    assert_eq!(t.rect("b")[1], 0.0);
}

/// Regresion (Acid2 en vivo, a veces sin desplazar): si la carga acaba antes del primer pintado,
/// ese pintado pide un `tick` para saltar al fragmento; antes esperaba al siguiente suceso.
#[test]
fn first_paint_after_load_still_jumps_to_the_fragment() {
    let mut t = Test::new();
    let url = "https://example.test/p#b";
    let h = head(url, "text/html; charset=utf-8");
    t.host.doc_url = url.into();
    t.page.load_document(&mut t.host, &h, t.script.clone());
    t.page.document_data(&mut t.host, b"<!DOCTYPE html><div style='height:3000px'></div><p id=b>b</p><div style='height:3000px'></div>");
    t.page.document_end(&mut t.host, false);
    t.tick(0);
    assert_eq!(t.host.states.last(), Some(&LoadState::Complete));
    let before = t.host.frames;
    t.paint();
    assert!(t.host.frames > before, "el primer pintado pide el tick del fragmento");
    t.tick(0);
    assert_eq!(t.rect("b")[1], 0.0);
}

/// Lo mismo por el camino del compositor: el primer `commit` tambien pide el `tick` del salto.
#[test]
fn first_commit_after_load_still_jumps_to_the_fragment() {
    let mut t = Test::new();
    let url = "https://example.test/p#b";
    let h = head(url, "text/html; charset=utf-8");
    t.host.doc_url = url.into();
    t.page.load_document(&mut t.host, &h, t.script.clone());
    t.page.document_data(&mut t.host, b"<!DOCTYPE html><div style='height:3000px'></div><p id=b>b</p><div style='height:3000px'></div>");
    t.page.document_end(&mut t.host, false);
    t.tick(0);
    assert_eq!(t.host.states.last(), Some(&LoadState::Complete));
    let before = t.host.frames;
    assert!(t.page.commit(&mut t.host).is_some());
    assert!(t.host.frames > before, "el primer commit pide el tick del fragmento");
    t.tick(0);
    assert_eq!(t.rect("b")[1], 0.0);
}

#[test]
fn scroll_padding_and_margin_keep_the_target_clear_of_a_fixed_bar() {
    let mut t = Test::new();
    t.load_as("https://example.test/p#b", "text/html; charset=utf-8", b"<!DOCTYPE html><style>html{scroll-padding:60px 0 0} p{scroll-margin-block-start:15px}</style><div style='height:3000px'></div><p id=b>b</p><div style='height:3000px'></div>");
    t.tick(20);
    assert_eq!(t.rect("b")[1], 75.0);
    assert_eq!(t.style("b", "scroll-margin"), "15px 0px 0px");
}

#[test]
fn wheel_keyboard_and_nested_scrolling() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><body style='margin:0'><div id=s style='height:200px;overflow:auto'><div style='height:1000px'></div></div><div style='height:3000px'></div>");
    let wheel = |t: &mut Test, y: i32, dy: f32, precise: bool| {
        t.input(InputEvent::Wheel { x: 100, y, dx: 0.0, dy, precise, mods: Modifiers::default() });
    };
    // Con precision el desplazamiento es inmediato; sobre la caja, se mueve la caja.
    wheel(&mut t, 100, -1.0, true);
    assert_eq!(t.page.scroll_position().1, 0.0);
    assert_eq!(t.rect("s")[1], 0.0);
    wheel(&mut t, 400, -1.0, true);
    assert_eq!(t.page.scroll_position().1, 100.0);
    // Una muesca normal se anima.
    wheel(&mut t, 400, -1.0, false);
    assert_eq!(t.page.scroll_position().1, 100.0);
    assert!(t.host.frames > 0);
    t.tick(60);
    let mid = t.page.scroll_position().1;
    assert!(mid > 100.0 && mid < 200.0, "{mid}");
    t.tick(200);
    assert_eq!(t.page.scroll_position().1, 200.0);
    // Agotada la caja interior, la rueda pasa al documento.
    for _ in 0..12 {
        wheel(&mut t, 50, -1.0, true);
    }
    assert!(t.page.scroll_position().1 > 200.0);
    t.key(Key::End).tick(400);
    assert_eq!(t.page.scroll_position().1, 3200.0 - 600.0);
    t.key(Key::Home).tick(400);
    t.key(Key::PageDown).tick(400);
    assert_eq!(t.page.scroll_position().1, 525.0);
    t.key_with(Key::Space, SHIFT).tick(400);
    t.key(Key::Down).tick(400);
    assert_eq!(t.page.scroll_position().1, 40.0);
}

#[test]
fn scrollbar_drag_and_sticky() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><body style='margin:0'><div id=k style='position:sticky;top:0;height:20px;background:red'></div><div style='height:3000px'></div>");
    // El tirador ocupa la parte alta de la barra, pegada al borde derecho.
    t.input(InputEvent::MouseDown { button: MouseButton::Left, x: 792, y: 10, clicks: 1, mods: Modifiers::default() });
    t.input(InputEvent::MouseMove { x: 792, y: 110, left: true, mods: Modifiers::default() });
    let y = t.page.scroll_position().1;
    assert!((y - 100.0 * 3020.0 / 600.0).abs() < 8.0, "{y}");
    t.input(InputEvent::MouseUp { button: MouseButton::Left, x: 792, y: 110, mods: Modifiers::default() });
    assert_eq!(t.rect("k")[1], 0.0);
    // Clic en la pista, por debajo del tirador: una pagina.
    t.click(792, 590).tick(400);
    assert!((t.page.scroll_position().1 - y - 525.0).abs() < 1.0);
}

#[test]
fn scrolling_reuses_pixels() {
    let mut t = Test::new();
    let mut html =
        String::from("<!DOCTYPE html><body style='margin:0'><div style='position:fixed;right:20px;top:0;width:50px;height:50px;background:red'></div>");
    for i in 0..200 {
        html.push_str(&format!("<p style='margin:0;height:30px'>linea {i}</p>"));
    }
    t.load(&html);
    t.paint();
    t.input(InputEvent::Wheel { x: 10, y: 10, dx: 0.0, dy: -1.0, precise: true, mods: Modifiers::default() });
    // Solo se danan la franja que asoma, la caja fija (donde estaba y donde esta) y la barra.
    let damage: Vec<_> = t.host.damage.iter().map(|d| d.expect("no se repinta todo")).collect();
    let area: i64 = damage.iter().map(|r| i64::from(r.w) * i64::from(r.h)).sum();
    assert!(area < 800 * 600 / 3, "{damage:?}");
    assert!(damage.iter().any(|r| r.y + r.h == 600 && r.h <= 110 && r.w > 700), "{damage:?}");
    let out = t.page.paint(&mut t.host);
    let (dx, dy, zone) = out.scroll.expect("desplazamiento de pixeles");
    assert_eq!((dx, dy), (0, -100));
    assert_eq!((zone.w, zone.h), (785, 600));
    // Sin cambios, el siguiente fotograma no pide nada.
    t.host.damage.clear();
    t.tick(5);
    assert!(t.host.damage.is_empty() && t.page.paint(&mut t.host).scroll.is_none());
}

#[test]
fn hover_damage_is_local() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><style>div{width:100px;height:40px;margin:10px;background:#ccc} div:hover{background:#000}</style><div id=a></div><div id=b></div><p>texto</p>");
    t.paint();
    t.move_to(60, 40);
    let d: Vec<_> = t.host.damage.iter().map(|d| d.expect("dano parcial")).collect();
    assert!(!d.is_empty() && d.iter().all(|r| r.w <= 104 && r.h <= 44), "{d:?}");
    assert!(has_fill(&t.paint(), Color::BLACK));
}

#[test]
fn text_selection_copy_and_select_all() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><body style='margin:0;font:20px/30px monospace'><p id=p style='margin:0'>alfa beta gamma</p><p style='margin:0'>segunda linea</p><p style='user-select:none;margin:0'>no</p>");
    // Arrastre dentro de la primera linea: cada letra mide 11 px.
    t.input(InputEvent::MouseDown { button: MouseButton::Left, x: 1, y: 15, clicks: 1, mods: Modifiers::default() });
    t.input(InputEvent::MouseMove { x: 100, y: 15, left: true, mods: Modifiers::default() });
    t.input(InputEvent::MouseUp { button: MouseButton::Left, x: 100, y: 15, mods: Modifiers::default() });
    assert_eq!(t.page.selected_text(), "alfa beta");
    let marks = fills(&t.paint(), Color::rgba(0, 120, 215, 90));
    assert!(marks.len() == 1 && marks[0].x == 0.0 && (marks[0].w - 99.0).abs() < 1.5, "{marks:?}");
    t.key_with(Key::Right, SHIFT).key_with(Key::Right, SHIFT);
    assert_eq!(t.page.selected_text(), "alfa beta g");
    t.key_with(Key::Down, SHIFT);
    assert!(t.page.selected_text().starts_with("alfa beta gamma\n\nsegunda li"), "{:?}", t.page.selected_text());
    t.page.edit(&mut t.host, EditCommand::Copy, 7, None);
    assert_eq!(t.host.clipboard.len(), 1);
    // Doble clic: una palabra. Triple: todo el nodo.
    t.input(InputEvent::MouseDown { button: MouseButton::Left, x: 70, y: 15, clicks: 2, mods: Modifiers::default() });
    t.input(InputEvent::MouseUp { button: MouseButton::Left, x: 70, y: 15, mods: Modifiers::default() });
    assert_eq!(t.page.selected_text(), "beta");
    t.page.edit(&mut t.host, EditCommand::SelectAll, 8, None);
    assert_eq!(t.page.selected_text(), "alfa beta gamma\n\nsegunda linea");
    t.page.edit(&mut t.host, EditCommand::Unselect, 9, None);
    assert_eq!(t.page.selected_text(), "");
    t.click(5, 15);
    t.page.edit(&mut t.host, EditCommand::Copy, 10, None);
    assert_eq!(t.host.clipboard.len(), 1);
}

#[test]
fn find_in_page() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><p>Uno dos</p><div style='height:2000px'></div><p id=z>dos <b>UNO</b> dos</p>");
    t.page.find(&mut t.host, 1, "uno", true, false, false);
    assert_eq!(t.host.finds.last(), Some(&(1, 2, 1)));
    assert_eq!(t.page.scroll_position().1, 0.0);
    let list = t.paint();
    assert_eq!(fills(&list, Color::rgb(255, 150, 50)).len(), 1);
    t.page.find(&mut t.host, 1, "uno", true, false, true);
    assert_eq!(t.host.finds.last(), Some(&(1, 2, 2)));
    assert!(t.page.scroll_position().1 > 1000.0);
    assert!(t.rect("z")[1] < 600.0);
    t.page.find(&mut t.host, 1, "uno", true, false, true);
    assert_eq!(t.host.finds.last(), Some(&(1, 2, 1)));
    t.page.find(&mut t.host, 2, "Uno", true, true, false);
    assert_eq!(t.host.finds.last(), Some(&(2, 1, 1)));
    t.page.find(&mut t.host, 3, "nada de esto", true, false, false);
    assert_eq!(t.host.finds.last(), Some(&(3, 0, 0)));
    t.page.find(&mut t.host, 4, "dos", false, false, false);
    t.page.stop_find(&mut t.host, StopFind::KeepSelection);
    assert_eq!(t.page.selected_text(), "dos");
    assert!(fills(&t.paint(), Color::rgb(255, 255, 0)).is_empty());
}

#[test]
fn tab_order_and_focus_styles() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><style>:focus{color:red} :focus-visible{background:lime}</style><a id=a href=x>a</a> <button id=b tabindex=2>b</button> <input id=i disabled> <span id=s tabindex=0>s</span> <a id=n>sin href</a><div style='height:3000px'></div><a id=z href=y>z</a>");
    let order = ["b", "a", "s", "z", "b"];
    for id in order {
        t.key(Key::Tab);
        assert_eq!(t.style(id, "color"), "rgb(255, 0, 0)", "#{id}");
        assert_eq!(t.style(id, "background-color"), "rgb(0, 255, 0)");
    }
    t.key_with(Key::Tab, SHIFT);
    // El foco lleva el elemento a la vista.
    assert!(t.page.scroll_position().1 > 2000.0);
    assert_eq!(t.style("z", "color"), "rgb(255, 0, 0)");
    t.key(Key::Enter);
    assert_eq!(t.host.navigations.last().unwrap().url, "https://example.test/dir/y");
    // Con el raton el foco no se marca como visible, y un clic fuera lo quita.
    t.key(Key::Home).tick(400);
    t.click_on("a");
    assert_eq!(t.style("a", "background-color"), "rgba(0, 0, 0, 0)");
    assert_eq!(t.style("a", "color"), "rgb(255, 0, 0)");
    t.click(700, 300);
    assert_eq!(t.style("a", "color"), "rgb(0, 0, 238)");
}

#[test]
fn context_menu_describes_what_is_under_the_pointer() {
    let mut t = Test::new();
    t.resource("https://example.test/i.png", "image/png", png(50, 50, [1, 2, 3, 255]));
    t.load("<!DOCTYPE html><body style='margin:0'><a href=/dest><img id=i src=/i.png style='display:block'></a><p style='margin:0;height:40px'>parrafo</p><input id=f value=hola style='display:block'>");
    t.click_with(10, 10, MouseButton::Right, Modifiers::default());
    let m = t.host.menus.last().unwrap();
    assert_eq!((m.link_url.as_deref(), m.image_url.as_deref(), m.editable), (Some("https://example.test/dest"), Some("https://example.test/i.png"), false));
    t.click_with(10, 60, MouseButton::Right, Modifiers::default());
    let m = t.host.menus.last().unwrap();
    assert!(m.link_url.is_none() && m.image_url.is_none() && m.flags.select_all && !m.flags.copy);
    t.click_on("f");
    t.page.edit(&mut t.host, EditCommand::SelectAll, 1, None);
    let r = t.rect("f");
    t.click_with(r[0] as i32 + 5, r[1] as i32 + 5, MouseButton::Right, Modifiers::default());
    let m = t.host.menus.last().unwrap();
    assert!(m.editable && m.flags.paste && m.flags.cut && m.flags.copy && !m.flags.undo);
    assert_eq!(m.selection, "hola");
}

#[test]
fn zoom_and_resize_relayout() {
    let mut t = Test::new();
    t.load("<!DOCTYPE html><body style='margin:0'><div id=d style='width:50%;height:10px'></div><p id=p>x</p>");
    assert_eq!(t.rect("d")[2], 400.0);
    t.page.set_zoom(&mut t.host, 2.0);
    // Con zoom 2 el viewport mide la mitad en px CSS y las letras el doble en pixeles.
    assert_eq!(t.rect("d")[2], 200.0);
    let list = t.paint();
    assert!(list.items.iter().any(|i| matches!(i, rsm_gfx::Item::Glyphs { size, .. } if *size == 32.0)));
    t.page.resize(&mut t.host, 400, 300, 1.0);
    assert_eq!(t.rect("d")[2], 100.0);
    assert_eq!(t.host.damage.last(), Some(&None));
}

/// Los clics, el cursor y `elementFromPoint` llegan a las formas de un `<svg>` en linea, no al
/// `<svg>` entero: un circulo con relleno `transparent` dentro de un grupo transformado recibe
/// `pointerup` (un tablero de juego que escucha en cada ficha), `fill: none` y
/// `pointer-events: none` dejan pasar el puntero, el trazo cuenta y lo que muestra un `<use>`
/// va al propio `<use>`.
#[test]
fn pointer_reaches_inline_svg_shapes() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><style>body{margin:0} svg{display:block;width:200px;height:200px;padding:10px;border:5px solid black}
         .hit{fill:transparent} .pieza{cursor:pointer} .tapa{pointer-events:none}</style>
         <svg id=s viewBox='0 0 20 20'><defs><circle id=forma r='1'/></defs>
         <rect id=fondo x='10' y='0' width='10' height='10' fill='#eee'/>
         <g id=capa><g id=pieza class=pieza transform='translate(5 5) scale(2)'>
           <circle id=cara r='0.5' fill='red'/><circle id=zona class=hit r='1'/></g></g>
         <circle id=tapa class=tapa cx='15' cy='5' r='2' fill='blue'/>
         <circle id=hueco cx='15' cy='15' r='2' fill='none' stroke='green' stroke-width='1'/>
         <use id=uso href='#forma' x='5' y='15'/></svg>
         <script>window.vistos = []; document.getElementById('pieza').addEventListener('pointerup', e => vistos.push(e.target.id + ':' + e.pointerType));
         window.en = (x, y) => { const e = document.elementFromPoint(x, y); return e.id || e.nodeName; };</script>",
    );
    // Caja de contenido en (15, 15); 10 px por unidad. El centro de la ficha cae en (65, 65)
    // y su zona transparente, pintada encima de la cara, llega a 20 px de el. Fuera de toda
    // forma (o en el borde y el relleno de la caja) el destino es el propio `<svg>`.
    assert_eq!(t.js("[en(65, 65), en(82, 65), en(90, 65), en(5, 5), en(12, 65)].join()"), "zona,zona,s,s,s");
    // `pointer-events: none` deja ver el fondo; dentro del aro sin relleno no hay nada, en el trazo si.
    assert_eq!(t.js("[en(165, 65), en(165, 165), en(165, 182), en(65, 165)].join()"), "fondo,s,hueco,uso");
    t.click(82, 65);
    assert_eq!(t.js("vistos.join()"), "zona:mouse");
    assert_eq!(t.host.cursors.last(), Some(&Cursor::Hand));
}

/// `clientWidth`/`clientHeight` de la raiz son el viewport sin sus barras de desplazamiento (los
/// scripts que se fian de ellos para medir dejaban la pagina 15 px mas ancha que la ventana).
#[test]
fn root_client_size_excludes_scrollbars() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><body style='margin:0'><div id=d style='height:3000px'></div>");
    let v = t.js("var e = document.documentElement; [e.clientWidth, innerWidth, document.getElementById('d').offsetWidth, e.scrollWidth].join()");
    let n: Vec<f32> = v.split(',').map(|x| x.parse().unwrap()).collect();
    assert!(n[0] < n[1], "con barra vertical: {v}");
    assert_eq!((n[0], n[3]), (n[2], n[2]), "{v}");
    t.js("document.getElementById('d').style.cssText = 'height:3000px;width:5000px'");
    let v = t.js("var e = document.documentElement; [e.clientHeight, innerHeight].join()");
    let n: Vec<f32> = v.split(',').map(|x| x.parse().unwrap()).collect();
    assert!(n[0] < n[1], "con barra horizontal: {v}");
    t.js("document.getElementById('d').style.cssText = 'height:10px'");
    assert_eq!(t.js("document.documentElement.clientWidth == innerWidth"), "true");
}

/// Regresion (Wikipedia en arabe): de derecha a izquierda, lo que sobresale por la derecha (el
/// principio) no da desplazamiento horizontal al documento.
#[test]
fn rtl_document_does_not_scroll_towards_its_start() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><html dir=rtl><body style='margin:0'><a style='position:absolute;width:1px;height:1px;margin:-1px'>x</a><p style='margin:0 -50px 0 0'>y</p><div style='height:3000px'></div>");
    assert_eq!(t.js("var e = document.documentElement; e.scrollWidth == e.clientWidth"), "true");
    // De izquierda a derecha, lo mismo si da desplazamiento.
    t.js("document.documentElement.dir = 'ltr'");
    assert_eq!(t.js("var e = document.documentElement; e.scrollWidth > e.clientWidth"), "true");
}

/// La direccion que cuenta para el documento es la del `<body>`, como en Chrome: `<html dir=rtl>`
/// con `<body dir=ltr>` se desplaza, y `<body dir=rtl>` en un `<html>` sin direccion no.
#[test]
fn document_direction_comes_from_the_body() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><html dir=rtl><body dir=ltr style='margin:0'><div style='width:3000px;height:10px'></div>");
    assert_eq!(t.js("scrollTo(100, 0); [document.documentElement.scrollWidth, scrollX].join()"), "3000,100");
    t.js("document.documentElement.dir = ''; document.body.dir = 'rtl'; document.body.innerHTML = \"<p style='margin:0 -50px 0 0'>y</p>\"");
    assert_eq!(t.js("scrollTo(100, 0); var e = document.documentElement; [e.scrollWidth == e.clientWidth, scrollX].join()"), "true,0");
}

/// Una caja vacia al final cuyos margenes se atraviesan no suma su margen inferior otra vez al
/// area desplazable (el `<body>` con `overflow-x: hidden` sacaba una barra que Chrome no saca).
/// Valores de Chrome.
#[test]
fn collapsed_through_box_adds_its_margin_once_to_the_scroll_area() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body style='margin:0'><div id=s style='overflow:auto;height:50px;width:100px'><div style='height:100px'></div><p style='margin:13px 0'></p></div>\
         <div id=t style='overflow:auto;height:50px;width:100px'><div style='height:100px'></div><p style='margin:13px 0;overflow:hidden'></p></div>",
    );
    assert_eq!(t.js("[s.scrollHeight, t.scrollHeight].join()"), "113,126");
}

/// `Range.getClientRects()` da las lineas de texto elegidas y las cajas de los elementos elegidos
/// enteros, no la caja del contenedor (Mozilla medía asi su titular). Valores de Chrome.
#[test]
fn range_rects_list_the_selected_text_lines() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body style='margin:0'><div id=d style='width:60px;font:20px/25px Arial'>aa bb <b id=b style='display:inline-block;width:10px;height:10px'></b> cc</div>",
    );
    t.js("window.f = r => [...r.getClientRects()].map(x => [x.x, x.y, x.width, x.height].map(Math.round).join(' ')).join(';')");
    assert_eq!(t.js("var r = document.createRange(); r.selectNodeContents(d); f(r)"), "0 1 50 22;0 34 10 10;10 26 26 22");
    assert_eq!(t.js("var r = document.createRange(); r.selectNode(d); f(r)"), "0 0 60 50;0 1 50 22;10 26 26 22");
    assert_eq!(t.js("var r = document.createRange(); r.setStart(d, 1); r.setEnd(d, 1); f(r)"), "");
    assert_eq!(t.js("var r = document.createRange(); r.setStart(d.firstChild, 1); r.setEnd(d, 2); f(r)"), "11 1 39 22;0 34 10 10");
}

/// La rueda como la ven los guiones antiguos: `wheelDelta` (120 por muesca, con el signo al
/// reves) y `mousewheel` donde no hay oyentes de `wheel`.
#[test]
fn wheel_legacy_delta_and_mousewheel() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><style>body{margin:0}div{height:200px}</style><body><div id=a></div><script>
         const f = e => console.log([e.type, e.currentTarget.id || e.currentTarget.nodeName, e.deltaY, e.wheelDelta, e.wheelDeltaX, e.wheelDeltaY].join(' '));
         a.addEventListener('mousewheel', f);
         document.body.addEventListener('wheel', f);
         document.body.addEventListener('mousewheel', f);
         document.onmousewheel = f;
         </script>",
    );
    t.tick(10).paint();
    t.input(InputEvent::Wheel { x: 10, y: 10, dx: 0.0, dy: -1.0, precise: false, mods: Modifiers::default() });
    assert_eq!(t.logs(), ["mousewheel a 100 -120 0 -120", "wheel BODY 100 -120 0 -120", "mousewheel #document 100 -120 0 -120"]);
    // Uno construido no tiene `mousewheel`, y sus antiguos son los nuevos (como Chrome).
    let made = "const e = new WheelEvent('wheel', { deltaY: 100, deltaX: -40 }); a.dispatchEvent(e); [e.wheelDelta, e.wheelDeltaX, e.wheelDeltaY, 'onmousewheel' in window].join(',')";
    assert_eq!(t.js(made), "100,-40,100,true");
    assert_eq!(t.logs().len(), 3);
}

/// Texto cuyo tramo de derecha a izquierda no tiene ningun glifo: solo controles de direccion.
#[test]
fn bidi_controls_without_glyphs_are_laid_out() {
    for text in [
        "&#x202e;",
        "a&#x202e;<b>&#x202c;</b>b",
        "&#x2067;&#x2069;",
        "<bdo dir=rtl>&#x202e;</bdo>x",
        "<span dir=rtl>&#x200f;</span> <i>&#x202e;</i>",
        "&#x202e;&#x200b;",
    ] {
        for style in ["", "width:0", "white-space:pre-wrap", "direction:rtl", "text-align:justify"] {
            let mut t = Test::scripted();
            t.load(&format!("<!DOCTYPE html><p id=p style='{style}'>{text}</p><p id=q>fin</p>")).paint();
            assert_eq!(t.js("document.getElementById('q').textContent"), "fin", "{text} {style}");
        }
    }
}

/// Un campo mas pequeno que el cursor se puede enfocar y escribir.
#[test]
fn a_field_smaller_than_its_caret_takes_text() {
    for tag in ["input", "textarea"] {
        for size in ["width:0;height:0", "width:.5px;height:1px", "width:1px;height:3px;line-height:20px"] {
            let mut t = Test::scripted();
            t.load(&format!("<!DOCTYPE html><{tag} id=f style='{size};padding:0;border:0'></{tag}>")).paint();
            t.js("document.getElementById('f').focus()");
            t.text("hola").key(Key::Left).key_with(Key::Home, Modifiers { ctrl: true, ..Modifiers::default() }).text("y ").key(Key::End);
            t.paint();
            assert_eq!(t.js("document.getElementById('f').value"), "y hola", "{tag} {size}");
        }
    }
}

#[test]
fn ctrl_wheel_reaches_the_page_before_it_zooms() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body style='margin:0'><div id=k style='width:200px;height:200px'></div><div style='height:3000px'></div><script>
        const log = [];
        k.addEventListener('wheel', e => e.preventDefault(), { passive: false });
        addEventListener('wheel', e => { log.push([e.ctrlKey, e.deltaY > 0, e.defaultPrevented].join()); e.preventDefault(); });
        </script>",
    );
    let ctrl = Modifiers { ctrl: true, ..Modifiers::default() };
    let turn = |t: &mut Test, y: i32, dy: f32, precise: bool| {
        t.input(InputEvent::Wheel { x: 100, y, dx: 0.0, dy, precise, mods: ctrl });
    };
    turn(&mut t, 400, 1.0, false);
    turn(&mut t, 400, -1.0, false);
    turn(&mut t, 100, 1.0, false);
    turn(&mut t, 400, 0.3, true);
    // El oyente de la ventana es pasivo y no impide el zoom; el de la caja si. El gesto fino de un
    // panel tactil solo lo ve la pagina.
    assert_eq!(t.host.zooms, [true, false]);
    assert_eq!(t.js("log.join(';')"), "true,false,false;true,true,false;true,false,true;true,false,false");
    assert_eq!(t.js("scrollY"), "0");
}

/// El documento tambien recibe el entrar y el salir del raton de la ventana, como en Chrome 159.
#[test]
fn el_documento_recibe_el_entrar_y_salir_de_la_ventana() {
    let mut t = Test::scripted();
    t.load(
        r#"<!DOCTYPE html><style>body{margin:0}p{margin:0;height:40px}</style><body><p id=o>x</p><script>
var L = [];
for (const [n, w] of [[document, 'D'], [document.documentElement, 'html'], [document.body, 'body'], [o, 'o']])
  for (const t of ['mouseenter', 'mouseleave', 'pointerenter', 'pointerleave'])
    n.addEventListener(t, e => L.push(e.type.replace('mouse', 'm-').replace('pointer', 'p-') + '@' + w + (e.target === n ? '' : ' ajeno')));
var toma = () => L.splice(0).join(' ');
</script>"#,
    );
    t.move_to(100, 20);
    assert_eq!(t.js("toma()"), "p-enter@D p-enter@html p-enter@body p-enter@o m-enter@D m-enter@html m-enter@body m-enter@o");
    t.input(InputEvent::MouseLeave);
    assert_eq!(t.js("toma()"), "p-leave@o p-leave@body p-leave@html p-leave@D m-leave@o m-leave@body m-leave@html m-leave@D");
    t.move_to(100, 300);
    assert_eq!(t.js("toma()"), "p-enter@D p-enter@html m-enter@D m-enter@html");
    t.input(InputEvent::MouseLeave);
    assert_eq!(t.js("toma()"), "p-leave@html p-leave@D m-leave@html m-leave@D");
}
