//! Invalidacion incremental y uso compartido de estilos.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_css::*;
use rsm_dom::{Document, NodeId};
use std::rc::Rc;

fn engine_with(doc: &Document, css: &str) -> StyleEngine {
    let mut e = StyleEngine::new(Device::default());
    e.add_sheet(sheet(css), Origin::Author);
    e.restyle(doc, &NoState);
    e
}

/// Compara el resultado incremental con el de recalcular todo desde cero.
fn assert_matches_full_restyle(doc: &Document, e: &StyleEngine, css: &str, state: &dyn ElementState) {
    let mut fresh = StyleEngine::new(Device::default());
    fresh.add_sheet(sheet(css), Origin::Author);
    fresh.restyle(doc, state);
    for n in doc.descendants(doc.root()) {
        if doc.element(n).is_none() {
            continue;
        }
        let (a, b) = (e.style(n), fresh.style(n));
        assert_eq!(a.is_some(), b.is_some(), "presencia de estilo en {:?}", doc.attr(n, "id"));
        if let (Some(a), Some(b)) = (a, b) {
            assert!(*a == *b, "estilo distinto en {:?}: {:?}", doc.attr(n, "id"), a.diff(&b));
        }
    }
}

/// Separa un nodo y avisa al motor con sus antiguos hermanos.
fn remove(doc: &mut Document, e: &mut StyleEngine, node: NodeId, free: bool) {
    let n = doc.get(node).unwrap();
    let (parent, prev, next) = (n.parent().unwrap(), n.prev_sibling(), n.next_sibling());
    if free {
        doc.free_subtree(node);
    } else {
        doc.detach(node);
    }
    e.node_removed(doc, parent, node, prev, next);
}

fn set_attr(doc: &mut Document, e: &mut StyleEngine, node: NodeId, name: &str, value: &str) {
    let old = doc.attr(node, name).map(str::to_string);
    doc.set_attr(node, name, value);
    e.attribute_changed(doc, node, name, old.as_deref());
}

const LIST: &str = "<html><body id=body><div id=box class=box><p id=p1 class=item>a</p><p id=p2 class=item>b</p>\
    <p id=p3 class=item><span id=s>c</span></p></div><div id=other><i id=i></i></div></body></html>";

#[test]
fn nothing_dirty_means_no_work() {
    let doc = dom(LIST);
    let mut e = engine_with(&doc, ".item { top: 1px }");
    assert_eq!(e.restyle(&doc, &NoState), RestyleStats::default());
}

#[test]
fn class_change_restyles_only_the_element() {
    let css = ".item { top: 1px } .on { top: 2px; color: red } .unrelated .x { left: 1px }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let (p2, s) = (by_id(&doc, "p2"), by_id(&doc, "s"));
    let before_s = e.style(s).unwrap();
    let before_p1 = e.style(by_id(&doc, "p1")).unwrap();
    set_attr(&mut doc, &mut e, p2, "class", "item on");
    let stats = e.restyle(&doc, &NoState);
    assert_eq!(stats.elements, 1);
    assert_eq!(value(&doc, &e, "p2", "top"), "2px");
    // Los estilos no afectados conservan el mismo `Rc`.
    assert!(Rc::ptr_eq(&before_s, &e.style(s).unwrap()));
    assert!(Rc::ptr_eq(&before_p1, &e.style(by_id(&doc, "p1")).unwrap()));
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

/// Cambiar una variable de la raiz solo recalcula la raiz y lo que usa esa variable, tambien
/// cuando hay elementos que declaran las suyas.
#[test]
fn changing_a_variable_restyles_only_what_uses_it() {
    let css = "html { --a: 1px; --b: 2px } .item { --own: 3px; left: var(--own) } #s { top: var(--a) } #i { top: var(--b) }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let root = doc.document_element().unwrap();
    set_attr(&mut doc, &mut e, root, "style", "--a: 7px");
    let stats = e.restyle(&doc, &NoState);
    assert_eq!(stats.elements, 2);
    assert_eq!(value(&doc, &e, "s", "top"), "7px");
    assert_eq!(value(&doc, &e, "i", "top"), "2px");
    assert_eq!(value(&doc, &e, "p3", "left"), "3px");
    assert_eq!(value(&doc, &e, "p3", "--a"), "7px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

#[test]
fn inherited_change_propagates_to_descendants() {
    let css = ".on { color: red } span { width: 1em } .big { font-size: 40px }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let p3 = by_id(&doc, "p3");
    set_attr(&mut doc, &mut e, p3, "class", "item on");
    assert_eq!(e.restyle(&doc, &NoState).elements, 2);
    assert_eq!(value(&doc, &e, "s", "color"), "rgb(255, 0, 0)");
    set_attr(&mut doc, &mut e, p3, "class", "item big");
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "s", "width"), "40px");
    assert_eq!(value(&doc, &e, "s", "color"), "rgb(0, 0, 0)");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

#[test]
fn ancestor_class_restyles_matching_descendants() {
    let css = ".dark span { color: white } .dark .item { top: 9px }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let (bx, i) = (by_id(&doc, "box"), by_id(&doc, "i"));
    let other = e.style(i).unwrap();
    set_attr(&mut doc, &mut e, bx, "class", "box dark");
    let stats = e.restyle(&doc, &NoState);
    assert_eq!(stats.elements, 5);
    assert_eq!(value(&doc, &e, "s", "color"), "rgb(255, 255, 255)");
    assert_eq!(value(&doc, &e, "p1", "top"), "9px");
    assert!(Rc::ptr_eq(&other, &e.style(i).unwrap()));
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    // Una clase que ningun selector menciona solo cuesta recalcular el propio elemento.
    set_attr(&mut doc, &mut e, bx, "class", "box dark whatever");
    assert_eq!(e.restyle(&doc, &NoState).elements, 1);
}

/// apple.com cambia variables en `<html>` al abrir su menu: solo se recalculan los elementos
/// que las usan; los demas toman el mapa nuevo sin pasar por la cascada.
#[test]
fn variable_change_skips_elements_without_var() {
    let css = ":root { --tono: blue; --otra: 3px } [data-open] { --tono: red } #s { color: var(--tono) } #i { left: var(--otra) } .item { top: 1px } p::before { content: 'x' }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let root = doc.document_element().unwrap();
    set_attr(&mut doc, &mut e, root, "data-open", "");
    let stats = e.restyle(&doc, &NoState);
    // `<html>` y `#s`, que usa la variable; `#i` usa otra que no cambio.
    assert_eq!(stats.elements, 2);
    assert_eq!(value(&doc, &e, "s", "color"), "rgb(255, 0, 0)");
    let other = e.style(by_id(&doc, "i")).unwrap();
    assert_eq!(other.custom.get("--tono").map(|v| v.to_string()), Some("red".to_string()));
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    doc.remove_attr(root, "data-open");
    e.attribute_changed(&doc, root, "data-open", Some(""));
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "s", "color"), "rgb(0, 0, 255)");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

/// Con cientos de variables (como apple.com), cambiar una solo recalcula a quien usa esa: la
/// dependencia se guarda por nombre, sin resumenes que colisionen.
#[test]
fn variable_change_reaches_only_users_of_that_variable() {
    let mut css = String::from(":root {");
    for i in 0..200 {
        css.push_str(&format!(" --v{i}: {i}px;"));
    }
    css.push_str(" } [data-open] { --v0: 99px }");
    let mut html = String::from("<html><body id=body>");
    for i in 0..200 {
        css.push_str(&format!(" .u{i} {{ left: var(--v{i}) }}"));
        html.push_str(&format!("<p id=p{i} class=u{i}>x</p>"));
    }
    html.push_str("</body></html>");
    let mut doc = dom(&html);
    let mut e = engine_with(&doc, &css);
    let root = doc.document_element().unwrap();
    set_attr(&mut doc, &mut e, root, "data-open", "");
    // `<html>` y `p0`, el unico que usa `--v0`.
    assert_eq!(e.restyle(&doc, &NoState).elements, 2);
    assert_eq!(value(&doc, &e, "p0", "left"), "99px");
    assert_eq!(value(&doc, &e, "p7", "left"), "7px");
    assert_matches_full_restyle(&doc, &e, &css, &NoState);
}

/// Un hijo que pide con `inherit` algo que no se hereda tambien toma sin cascada un cambio de
/// variables del padre, si al padre no le cambio nada mas.
#[test]
fn explicit_inherit_children_take_variable_changes() {
    let css = ":root { --a: 1px } [data-open] { --a: 5px } #box { width: 10px } #box.w { width: var(--a) } .item { width: inherit }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let root = doc.document_element().unwrap();
    set_attr(&mut doc, &mut e, root, "data-open", "");
    // Solo `<html>`: nadie usa `--a` y el ancho de `#box` no cambia.
    assert_eq!(e.restyle(&doc, &NoState).elements, 1);
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    // Con el ancho de `#box` hecho de `--a`, sus hijos con `inherit` si se recalculan.
    let bx = by_id(&doc, "box");
    set_attr(&mut doc, &mut e, bx, "class", "box w");
    e.restyle(&doc, &NoState);
    doc.remove_attr(root, "data-open");
    e.attribute_changed(&doc, root, "data-open", Some(""));
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p1", "width"), "1px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

/// Un elemento que declara sus propias variables tambien toma las nuevas de su padre sin pasar por
/// la cascada, si no usa las que cambian.
#[test]
fn elements_with_own_variables_take_new_inherited_ones() {
    let css = ":root { --a: 1px; --b: 2px } [data-open] { --a: 5px } #box { --c: var(--b) } #other { --a: 9px } #s { left: var(--a) } .item { top: var(--c) } i { left: var(--a) }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let root = doc.document_element().unwrap();
    set_attr(&mut doc, &mut e, root, "data-open", "");
    // `<html>` y `#s` (usa `--a`); `#box` declara `--c` con `--b`, que no cambio; `#other` tapa `--a`.
    assert_eq!(e.restyle(&doc, &NoState).elements, 2);
    assert_eq!(value(&doc, &e, "s", "left"), "5px");
    assert_eq!(value(&doc, &e, "p1", "top"), "2px");
    assert_eq!(value(&doc, &e, "i", "left"), "9px");
    assert_eq!(e.style(by_id(&doc, "p1")).unwrap().custom.get("--a").map(|v| v.to_string()), Some("5px".to_string()));
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

/// El menu de apple.com muestra su desplegable con `visibility`: los descendientes que no la
/// declaran la copian del padre sin pasar por la cascada.
#[test]
fn visibility_change_is_copied_to_descendants() {
    let css = "#box { visibility: hidden } #box.on { visibility: visible } #p2 { visibility: visible } .item { top: 1px }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let bx = by_id(&doc, "box");
    set_attr(&mut doc, &mut e, bx, "class", "box on");
    // `#box`, y `#p2` porque declara la suya; `p1`, `p3` y `s` la copian.
    assert_eq!(e.restyle(&doc, &NoState).elements, 2);
    assert_eq!(value(&doc, &e, "s", "visibility"), "visible");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    set_attr(&mut doc, &mut e, bx, "class", "box");
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p1", "visibility"), "hidden");
    assert_eq!(value(&doc, &e, "p2", "visibility"), "visible");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

/// Un cambio en un hermano recalcula a los siguientes, no sus subarboles, salvo los que pueden
/// ser sujeto de un selector que baje desde ellos (`.on ~ div .x`: los `.x`).
#[test]
fn sibling_changes_do_not_drag_whole_subtrees() {
    let css = ".on ~ div { left: 1px } .on ~ div .x { top: 1px } i { right: 1px }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let bx = by_id(&doc, "box");
    set_attr(&mut doc, &mut e, bx, "class", "box on");
    // `#box` y `#other`; `i` no es `.x`.
    assert_eq!(e.restyle(&doc, &NoState).elements, 2);
    assert_eq!(value(&doc, &e, "other", "left"), "1px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    let i = by_id(&doc, "i");
    set_attr(&mut doc, &mut e, i, "class", "x");
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "i", "top"), "1px");
    set_attr(&mut doc, &mut e, bx, "class", "box");
    assert_eq!(e.restyle(&doc, &NoState).elements, 3);
    assert_eq!(value(&doc, &e, "i", "top"), "auto");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

#[test]
fn sibling_combinators() {
    let css = ".sel + p { top: 1px } .sel ~ p span { left: 2px } p:first-child { right: 3px }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let p1 = by_id(&doc, "p1");
    set_attr(&mut doc, &mut e, p1, "class", "item sel");
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p2", "top"), "1px");
    assert_eq!(value(&doc, &e, "p3", "top"), "auto");
    assert_eq!(value(&doc, &e, "s", "left"), "2px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

#[test]
fn id_and_attribute_changes() {
    let css = "#hot { top: 1px } [data-x=y] > span { left: 2px } [title] { right: 3px } #hot span { bottom: 4px }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let p3 = by_id(&doc, "p3");
    set_attr(&mut doc, &mut e, p3, "data-x", "y");
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "s", "left"), "2px");
    set_attr(&mut doc, &mut e, p3, "id", "hot");
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "hot", "top"), "1px");
    assert_eq!(value(&doc, &e, "s", "bottom"), "4px");
    let old = doc.attr(p3, "data-x").map(str::to_string);
    doc.remove_attr(p3, "data-x");
    e.attribute_changed(&doc, p3, "data-x", old.as_deref());
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "s", "left"), "auto");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

#[test]
fn inline_style_and_presentational_attribute_changes() {
    let mut doc = dom("<html><body><table id=t><tr><td id=td></td><td></td></tr></table><p id=p></p></body></html>");
    let mut e = engine_with(&doc, "");
    let (p, t) = (by_id(&doc, "p"), by_id(&doc, "t"));
    set_attr(&mut doc, &mut e, p, "style", "top: 4px");
    assert_eq!(e.restyle(&doc, &NoState).elements, 1);
    assert_eq!(value(&doc, &e, "p", "top"), "4px");
    set_attr(&mut doc, &mut e, t, "width", "300");
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "t", "width"), "300px");
    // `cellpadding` de la tabla llega a sus celdas.
    set_attr(&mut doc, &mut e, t, "cellpadding", "9");
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "td", "padding"), "9px");
    // Tambien a las que no tienen ningun atributo.
    let bare = doc.get(by_id(&doc, "td")).unwrap().next_sibling().unwrap();
    assert_eq!(e.style(bare).unwrap().property_value("padding"), "9px");
    assert_matches_full_restyle(&doc, &e, "", &NoState);
}

#[test]
fn state_changes() {
    let css = "p:hover { top: 1px } div:hover span { left: 2px } :focus-within > p { right: 3px } input:checked + i { bottom: 4px }";
    let doc = dom("<html><body><div id=d><p id=p><span id=s></span></p></div><input id=c type=checkbox><i id=i></i></body></html>");
    let mut e = engine_with(&doc, css);
    let mut st = States::default();
    let (d, p, c) = (by_id(&doc, "d"), by_id(&doc, "p"), by_id(&doc, "c"));
    // Un estado que ningun selector consulta no provoca nada.
    e.state_changed(&doc, p, StateFlags::TARGET);
    assert_eq!(e.restyle(&doc, &st).elements, 0);
    st.0.insert(p, StateFlags::HOVER);
    st.0.insert(d, StateFlags::HOVER | StateFlags::FOCUS_WITHIN);
    e.state_changed(&doc, p, StateFlags::HOVER);
    e.state_changed(&doc, d, StateFlags::HOVER | StateFlags::FOCUS_WITHIN);
    e.restyle(&doc, &st);
    assert_eq!(value(&doc, &e, "p", "top"), "1px");
    assert_eq!(value(&doc, &e, "s", "left"), "2px");
    assert_eq!(value(&doc, &e, "p", "right"), "3px");
    assert_matches_full_restyle(&doc, &e, css, &st);
    st.0.clear();
    e.state_changed(&doc, p, StateFlags::HOVER);
    e.state_changed(&doc, d, StateFlags::HOVER | StateFlags::FOCUS_WITHIN);
    st.0.insert(c, StateFlags::CHECKED | StateFlags::CHECKED_DIRTY);
    e.state_changed(&doc, c, StateFlags::CHECKED | StateFlags::CHECKED_DIRTY);
    e.restyle(&doc, &st);
    assert_eq!(value(&doc, &e, "p", "top"), "auto");
    assert_eq!(value(&doc, &e, "i", "bottom"), "4px");
    assert_matches_full_restyle(&doc, &e, css, &st);
}

/// Un estado pedido junto a un nombre solo afecta a quien tiene ese nombre: pasar el raton por
/// `<body>` no recalcula todo el documento por culpa de `.menu:hover .x`.
#[test]
fn state_changes_follow_the_compound_name() {
    let css = ".menu:hover .x { left: 1px } :is(.b:hover) span { top: 2px } .c:has(:hover) { right: 3px } li:hover { bottom: 4px }";
    let mut html = String::from("<html><body id=body><div id=menu class=menu><span id=x class=x></span></div><div id=c class=c><p id=deep></p></div><ul>");
    for i in 0..200 {
        html.push_str(&format!("<li id=l{i}><span></span></li>"));
    }
    html.push_str("</ul></body></html>");
    let doc = dom(&html);
    let mut e = engine_with(&doc, css);
    let mut st = States::default();
    let root = doc.document_element().unwrap();
    let body = by_id(&doc, "body");
    for n in [root, body] {
        st.0.insert(n, StateFlags::HOVER);
        e.state_changed(&doc, n, StateFlags::HOVER);
    }
    assert!(e.restyle(&doc, &st).elements <= 2, "solo los propios elementos");
    assert_matches_full_restyle(&doc, &e, css, &st);
    // Los que si tienen el nombre siguen recalculando su subarbol.
    let (menu, deep, l3) = (by_id(&doc, "menu"), by_id(&doc, "deep"), by_id(&doc, "l3"));
    for n in [menu, deep, l3] {
        st.0.insert(n, StateFlags::HOVER);
        e.state_changed(&doc, n, StateFlags::HOVER);
    }
    e.restyle(&doc, &st);
    assert_eq!(value(&doc, &e, "x", "left"), "1px");
    assert_eq!(value(&doc, &e, "c", "right"), "3px");
    assert_eq!(value(&doc, &e, "l3", "bottom"), "4px");
    assert_matches_full_restyle(&doc, &e, css, &st);
}

/// Cambiar una clase de `<html>` que piden los ancestros de unos pocos sujetos solo recalcula
/// esos sujetos.
#[test]
fn class_changes_follow_invalidation_sets() {
    let css = ".abierto .menu { color: red } .oscuro p.nota { top: 1px }";
    let mut html = String::from("<html id=root><body><div class=menu id=m><span id=s>x</span></div><p class=nota id=n></p>");
    for _ in 0..300 {
        html.push_str("<div><p>texto</p></div>");
    }
    html.push_str("</body></html>");
    let mut doc = dom(&html);
    let mut e = engine_with(&doc, css);
    let root = by_id(&doc, "root");
    set_attr(&mut doc, &mut e, root, "class", "abierto oscuro");
    let n = e.restyle(&doc, &NoState).elements;
    assert!(n <= 4, "recalculados {n}");
    assert_eq!(value(&doc, &e, "s", "color"), "rgb(255, 0, 0)", "la herencia llega a los hijos del sujeto");
    assert_eq!(value(&doc, &e, "n", "top"), "1px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

/// Una hoja nueva cuyas reglas exigen nombres solo recalcula los elementos que los tienen; una
/// que puede tocar a cualquiera, todo. Y al retirarla, lo mismo.
#[test]
fn added_and_removed_sheets_restyle_only_their_subjects() {
    let base = "p { top: 1px }";
    let extra = ".box { color: red } #s, .item span { left: 2px } @media (min-width: 1px) { .item { right: 3px } }";
    let mut html = String::from("<html><body id=body><div id=box class=box><p id=p1 class=item>a</p><p id=p3 class=item><span id=s>c</span></p></div>");
    for _ in 0..300 {
        html.push_str("<section><i>x</i></section>");
    }
    html.push_str("</body></html>");
    let doc = dom(&html);
    let mut e = engine_with(&doc, base);
    let id = e.add_sheet(sheet(extra), Origin::Author);
    let n = e.restyle(&doc, &NoState).elements;
    assert!(n < 20, "recalculados {n}");
    assert_eq!(value(&doc, &e, "s", "left"), "2px");
    assert_eq!(value(&doc, &e, "s", "color"), "rgb(255, 0, 0)", "lo heredado llega a los descendientes");
    let mut both = StyleEngine::new(Device::default());
    both.add_sheet(sheet(base), Origin::Author);
    both.add_sheet(sheet(extra), Origin::Author);
    both.restyle(&doc, &NoState);
    for n in doc.descendants(doc.root()).filter(|n| doc.element(*n).is_some()) {
        assert!(*e.style(n).unwrap() == *both.style(n).unwrap());
    }
    e.remove_sheet(id);
    assert!(e.restyle(&doc, &NoState).elements < 20);
    assert_matches_full_restyle(&doc, &e, base, &NoState);
    // `:root` no exige nombre: todo, si cambia algo que se hereda y se usa al calcular.
    let red = e.add_sheet(sheet(":root { color: red }"), Origin::Author);
    assert!(e.restyle(&doc, &NoState).elements > 300);
    e.remove_sheet(red);
    e.restyle(&doc, &NoState);
    // Una variable que nadie usa llega a todos sin recalcularlos.
    e.add_sheet(sheet(":root { --x: 1 }"), Origin::Author);
    assert!(e.restyle(&doc, &NoState).elements < 20);
    assert_eq!(e.style(by_id(&doc, "s")).unwrap().custom.get("--x").map(|v| v.to_string()), Some("1".to_string()));
    assert_matches_full_restyle(&doc, &e, &format!("{base} :root {{ --x: 1 }}"), &NoState);
}

#[test]
fn tree_changes() {
    let css = "p { top: 1px } p:first-child { left: 2px } p:last-child { right: 3px } p:nth-child(even) { bottom: 4px } div:empty { width: 5px } .box > p > b { height: 6px }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let bx = by_id(&doc, "box");
    // Insercion al principio: cambian las posiciones de todos los hermanos.
    let new = doc.create_element("p");
    doc.set_attr(new, "id", "new");
    let b = doc.create_element("b");
    doc.set_attr(b, "id", "b");
    doc.append(new, b).unwrap();
    let first = doc.get(bx).unwrap().first_child();
    doc.insert_before(bx, new, first).unwrap();
    e.node_inserted(&doc, new);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "new", "left"), "2px");
    assert_eq!(value(&doc, &e, "p1", "left"), "auto");
    assert_eq!(value(&doc, &e, "p1", "bottom"), "4px");
    assert_eq!(value(&doc, &e, "b", "height"), "6px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    // Retirada del ultimo.
    let p3 = by_id(&doc, "p3");
    let s = by_id(&doc, "s");
    remove(&mut doc, &mut e, p3, false);
    e.restyle(&doc, &NoState);
    assert!(e.style(p3).is_none() && e.style(s).is_none());
    assert_eq!(value(&doc, &e, "p2", "right"), "3px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    // Vaciar un elemento activa `:empty`.
    let other = by_id(&doc, "other");
    let i = by_id(&doc, "i");
    remove(&mut doc, &mut e, i, true);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "other", "width"), "5px");
    let t = doc.create_text("x");
    doc.append(other, t).unwrap();
    e.text_changed(&doc, other);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "other", "width"), "auto");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

#[test]
fn nodes_freed_before_the_notification_are_swept() {
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, "p { top: 1px }");
    let (bx, p3) = (by_id(&doc, "box"), by_id(&doc, "p3"));
    let before = e.memory_usage().0;
    remove(&mut doc, &mut e, p3, true);
    e.restyle(&doc, &NoState);
    e.invalidate_subtree(bx);
    e.restyle(&doc, &NoState);
    assert_eq!(e.memory_usage().0, before - 2);
    // Un id reutilizado por otro nodo no hereda el estilo del anterior.
    let n = doc.create_element("p");
    assert!(e.style(n).is_none());
}

#[test]
fn has_dependencies_fall_back_to_a_full_restyle() {
    let css = "div:has(.on) { top: 1px } body:has(> div > p:hover) i { left: 2px }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let p2 = by_id(&doc, "p2");
    set_attr(&mut doc, &mut e, p2, "class", "item on");
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "box", "top"), "1px");
    let mut st = States::default();
    st.0.insert(p2, StateFlags::HOVER);
    e.state_changed(&doc, p2, StateFlags::HOVER);
    e.restyle(&doc, &st);
    assert_eq!(value(&doc, &e, "i", "left"), "2px");
    assert_matches_full_restyle(&doc, &e, css, &st);
}

#[test]
fn display_none_toggles_drop_and_rebuild_subtrees() {
    let css = ".hide { display: none } span { top: 1px }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let (bx, s) = (by_id(&doc, "box"), by_id(&doc, "s"));
    let all = e.memory_usage().0;
    set_attr(&mut doc, &mut e, bx, "class", "box hide");
    e.restyle(&doc, &NoState);
    assert!(e.style(s).is_none());
    assert_eq!(value(&doc, &e, "box", "display"), "none");
    assert_eq!(e.memory_usage().0, all - 4);
    // Cambios dentro del subarbol oculto no cuestan nada.
    set_attr(&mut doc, &mut e, s, "class", "x");
    assert_eq!(e.restyle(&doc, &NoState).elements, 0);
    set_attr(&mut doc, &mut e, bx, "class", "box");
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "s", "top"), "1px");
    assert_eq!(e.memory_usage().0, all);
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

#[test]
fn sheet_changes_restyle_everything() {
    let mut doc = dom(LIST);
    let mut e = StyleEngine::new(Device::default());
    let id = e.add_sheet(sheet("p { top: 1px }"), Origin::Author);
    e.restyle(&doc, &NoState);
    let extra = e.add_sheet(sheet("#p1 { top: 2px }"), Origin::Author);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p1", "top"), "2px");
    assert!(e.remove_sheet(extra).is_some());
    assert!(e.remove_sheet(extra).is_none());
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p1", "top"), "1px");
    // Edicion por CSSOM de una regla ya registrada.
    let s = e.sheet_mut(id).unwrap();
    s.insert_rule(".item { left: 7px }", 1).unwrap();
    let CssRule::Style(rule) = &mut s.rules[0] else { panic!() };
    assert!(rule.block_mut().set_property("top", "9px", false, &ParseOptions::default()));
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p2", "top"), "9px");
    assert_eq!(value(&doc, &e, "p2", "left"), "7px");
    // Las hojas pueden insertarse antes de otra para respetar el orden del documento.
    let first = e.insert_sheet_before(sheet("p { top: 100px; right: 5px }"), Origin::Author, id);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p2", "top"), "9px");
    assert_eq!(value(&doc, &e, "p2", "right"), "5px");
    assert!(e.sheet(first).is_some());
    let p1 = by_id(&doc, "p1");
    set_attr(&mut doc, &mut e, p1, "class", "");
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p1", "left"), "auto");
}

#[test]
fn equal_elements_share_one_style() {
    let mut markup = String::from("<html><body><ul id=ul>");
    for i in 0..200 {
        markup.push_str(&format!("<li class='row {}'><a href=x><b>t</b></a></li>", if i % 2 == 0 { "even" } else { "odd" }));
    }
    markup.push_str("</ul></body></html>");
    let doc = dom(&markup);
    let mut e = StyleEngine::new(Device::default());
    e.add_sheet(sheet(".row { padding: 4px } .even { background: #eee } .row a { color: navy } b { font-weight: 600 }"), Origin::Author);
    let stats = e.restyle(&doc, &NoState);
    assert_eq!(stats.elements, 603);
    // Solo se calculan desde cero unos pocos estilos; el resto se reutiliza.
    assert!(stats.shared >= 590, "compartidos: {}", stats.shared);
    let ul = by_id(&doc, "ul");
    let items: Vec<NodeId> = doc.children(ul).collect();
    let style = |n: NodeId| e.style(n).unwrap();
    assert!(Rc::ptr_eq(&style(items[0]), &style(items[2])));
    assert!(Rc::ptr_eq(&style(items[1]), &style(items[199])));
    assert!(!Rc::ptr_eq(&style(items[0]), &style(items[1])));
    // Pares e impares difieren solo en el fondo: comparten los demas grupos.
    let (even, odd) = (style(items[0]), style(items[1]));
    assert!(Rc::ptr_eq(&even.surround, &odd.surround));
    assert!(Rc::ptr_eq(&even.font, &odd.font));
    assert!(!Rc::ptr_eq(&even.background, &odd.background));
    // Lo heredado se comparte con el padre, y lo no tocado con el estilo inicial.
    let link = doc.children(items[0]).next().unwrap();
    assert!(Rc::ptr_eq(&style(link).font, &even.font));
    assert!(Rc::ptr_eq(&style(link).effects, &ComputedStyle::initial().effects));
    let (count, bytes) = e.memory_usage();
    assert_eq!(count, 603);
    assert!(bytes / count < 200, "{} bytes por elemento", bytes / count);
}

#[test]
fn stable_styles_keep_their_identity_across_full_restyles() {
    let doc = dom(LIST);
    let mut e = engine_with(&doc, ".item { top: 1px }");
    let before = e.style(by_id(&doc, "s")).unwrap();
    e.invalidate_all();
    assert!(e.restyle(&doc, &NoState).elements > 0);
    assert!(Rc::ptr_eq(&before, &e.style(by_id(&doc, "s")).unwrap()));
}

#[test]
fn root_font_change_reaches_rem_users() {
    // `body` fija su tamano, asi que nada cambia en el; pero sus hijos usan `rem`.
    let css = "body { font-size: 10px } span { width: 2rem } i { height: 1rem }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let html = doc.document_element().unwrap();
    set_attr(&mut doc, &mut e, html, "style", "font-size: 30px");
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "s", "width"), "60px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

#[test]
fn attribute_selectors_on_class_and_id_are_indexed() {
    let (doc, e) = styled(LIST, "[class] { top: 1px } [id=s] { left: 2px } [class~=item] { right: 3px }");
    assert_eq!(value(&doc, &e, "box", "top"), "1px");
    assert_eq!(value(&doc, &e, "s", "left"), "2px");
    assert_eq!(value(&doc, &e, "p1", "right"), "3px");
}

#[test]
fn many_sibling_changes_in_one_batch() {
    let css = "p:last-child { top: 1px } p:first-child { left: 2px } .on ~ p { right: 3px }";
    let mut doc = dom("<html><body id=body></body></html>");
    let mut e = engine_with(&doc, css);
    let body = by_id(&doc, "body");
    let mut nodes = Vec::new();
    for _ in 0..20_000 {
        let n = doc.create_element("p");
        doc.append(body, n).unwrap();
        e.node_inserted(&doc, n);
        nodes.push(n);
    }
    let first = doc.create_element("p");
    doc.insert_before(body, first, Some(nodes[0])).unwrap();
    e.node_inserted(&doc, first);
    e.restyle(&doc, &NoState);
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    for n in &nodes {
        set_attr(&mut doc, &mut e, *n, "class", "on");
    }
    for n in &nodes[10_000..] {
        remove(&mut doc, &mut e, *n, false);
    }
    e.restyle(&doc, &NoState);
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

#[test]
fn random_mutations_match_a_full_restyle() {
    // Contraste general: tras cada lote de cambios al azar, lo incremental debe coincidir
    // con calcularlo todo de nuevo.
    let css = ".a { color: red } .b > .c { margin: 1em } .a .c { font-size: 1.2em } .c + .b { top: 1px }
        .a ~ .b .c { left: 1px } p:first-child { right: 1px } p:last-of-type .a { bottom: 1px }
        p:nth-child(2n+1) { width: 2rem } div:empty { height: 3px } .d { display: none }
        .b:not(.a) > p { z-index: 2 } p:nth-child(2 of .a .c) { left: 8px } :nth-last-child(1 of .a + p) b { top: 9px } :is(.a, .d) + p { order: 3 } p:nth-last-child(2 of .b) { opacity: 0.5 }
        p:hover .b { flex-grow: 2 } .c:hover + p { flex-shrink: 3 } [title] > p { float: left }
        .b::before { content: 'x' } .e { display: flex } :only-child.c { cursor: help }";
    for seed in [1, 2, 3, 4] {
        random_round(css, 0x1234_5678_9abc_def1_u64.wrapping_mul(2 * seed + 1));
    }
    // Solo dependencias del hermano contiguo: no se recorren los demas hermanos.
    let near = ".a + .b { top: 1px } p:first-child { left: 1px } div:last-child span { right: 1px } :only-child.c { bottom: 1px }
        .b + p .c { color: red } :is(.c) + div { order: 2 } .d { display: none }";
    // Y mezclas en las que un paso no basta.
    let far = ".a + .b + .c { top: 1px } :first-child + .b { left: 1px } :is(.a + .b) + p { right: 1px } div:last-child ~ .c { bottom: 1px }
        :only-child + .a span { color: red } p:first-of-type { order: 2 }";
    // Junto con lo no heredado que algun hijo pide con `inherit` y `:has()` con `:empty`.
    let mixed = ".a + .b { width: 7px } .c { width: inherit; height: inherit } div:last-child > .b { height: 3px }
        .b:has(> :empty) + p { top: 1px } :root { --v: 1 } .e { display: flex }";
    for seed in [5, 6, 7] {
        random_round(near, 0x1234_5678_9abc_def1_u64.wrapping_mul(2 * seed + 1));
        random_round(far, 0x2234_5678_9abc_def1_u64.wrapping_mul(2 * seed + 1));
        random_round(mixed, 0x3234_5678_9abc_def1_u64.wrapping_mul(2 * seed + 1));
    }
}

#[test]
fn random_mutations_with_has_match_a_full_restyle() {
    // Cada hoja pone a prueba una forma distinta de acotar lo que depende de `:has()`.
    let sheets = [
        "div:has(.a) { top: 1px } .b:has(> .c) span { left: 1px } p:has(~ .d) { right: 1px }",
        "div:has(+ .a) { top: 1px } .b:has(.c + p) { left: 1px } .c + .b:has(span) { right: 1px }",
        "p:has(:hover) { top: 1px } body:has([title]) .a { left: 1px } div:has(:is(.a, .b.c)) { right: 1px }",
        "p:has(:last-child) { top: 1px } p:has(:not(.a)) { left: 1px }",
        // Conjuntos de invalidacion: el sujeto exige un nombre, o ninguno, y hay herencia.
        ".a .b { color: red } .c span { left: 1px } .a > p.c { top: 1px } .d * { right: 1px } .e :is(.b, p) { bottom: 1px }",
        // Como en es.wikipedia.org: anclas con nombre que miran a hermanos y a descendientes.
        "span:has(+ .b + .c:last-of-type) { top: 1px } .client .a:not(.x):has(.b, .e) p { left: 1px } .d:has(.c:empty) { right: 1px } .a:hover span { bottom: 1px }",
        ".a:has(> :not(.d):nth-of-type(2)) { top: 1px } .b:not(:has(.c)) span { left: 1px } :is(.c, .e):has(:hover) { right: 1px }",
        ".a { &:has(> .b) { top: 1px } } .b:has(> p:has(~ .c)) { left: 1px } :not(:has(.d)) > .c { right: 1px }",
        "div:has(.a:not(.b > *)) { top: 1px } div:has(:empty) { left: 1px } p:has(p:has(+ .e)) { right: 1px }",
        // Anclas seguidas de un combinador de hermanos.
        ".a:has(.b) + p { top: 1px } .c:has(> .d) ~ div span { left: 1px } :is(.e:has(.a) + .b) .c { right: 1px }",
        // Variables propias y heredadas, y propiedades independientes.
        ".a { --x: 1px; visibility: hidden } .b { --y: var(--x) } .c { left: var(--y) } .d { top: var(--x); visibility: visible } [title] { --x: 3px } .e { pointer-events: none }",
        ".a { --x: 1px } [title] { --x: 4px } .b { width: var(--x); visibility: hidden } .c { width: inherit } .d { height: inherit } .e { --y: 2px }",
        // Dependencias de hermanos que bajan hasta un sujeto sin nombre (como apple.com).
        ".a:first-child .b + * { top: 1px } .c ~ div .d ~ * { left: 1px } p:last-child .e > * { right: 1px } .b:nth-child(2) .c * { bottom: 1px }",
        // Atributos dentro de `:has()` con un nombre (como apple.com) y sin el.
        ".d:has(.a[style=\"top: 1px\"]) { top: 1px } div:has(> [style]) p { left: 1px } :not(.b:has(.c[title])) { right: 1px }",
    ];
    for (i, css) in sheets.iter().enumerate() {
        for seed in [1, 2] {
            random_round(css, 0x9abc_def1_1234_5679_u64.wrapping_mul(2 * (seed + 7 * i as u64) + 1));
        }
    }
}

/// apple.com tiene `:has(.precio[style="display: none;"])`: cambiar el `style` de un elemento que
/// no puede ser `.precio` no busca anclas de `:has()`; el de uno que si, si.
#[test]
fn style_changes_reach_has_only_from_elements_that_can_match() {
    let css = ".box:has(.p[style=\"display: none;\"]) { left: 1px } span { top: 1px }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let (p1, p3) = (by_id(&doc, "p1"), by_id(&doc, "p3"));
    set_attr(&mut doc, &mut e, p1, "style", "display: none;");
    // Solo `p1`: no es `.p`, no puede cambiar el `:has()`.
    assert_eq!(e.restyle(&doc, &NoState).elements, 1);
    assert_eq!(value(&doc, &e, "box", "left"), "auto");
    set_attr(&mut doc, &mut e, p3, "class", "item p");
    e.restyle(&doc, &NoState);
    set_attr(&mut doc, &mut e, p3, "style", "display: none;");
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "box", "left"), "1px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    // Quitar el atributo tambien llega, aunque ya no lo tenga.
    doc.remove_attr(p3, "style");
    e.attribute_changed(&doc, p3, "style", Some("display: none;"));
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "box", "left"), "auto");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

/// Un `:has()` seguido de un combinador de hermanos (`.a:has(.x) + div .t`) recalcula, de los
/// hermanos posteriores del ancla, a los posibles sujetos, no sus subarboles enteros.
#[test]
fn has_before_a_sibling_combinator_restyles_only_its_subjects() {
    let css = ".box:has(.x) + div .t { left: 1px } i { top: 1px }";
    let mut html = String::from("<html><body id=body><div id=box class=box><p id=p1>a</p></div><div id=other><span id=t class=t>t</span>");
    for _ in 0..50 {
        html.push_str("<i>x</i>");
    }
    html.push_str("</div></body></html>");
    let mut doc = dom(&html);
    let mut e = engine_with(&doc, css);
    let p1 = by_id(&doc, "p1");
    set_attr(&mut doc, &mut e, p1, "class", "x");
    // `#box`, `p1`, `#other` y `.t`; no los cincuenta `i`.
    let n = e.restyle(&doc, &NoState).elements;
    assert!(n < 10, "recalculados {n}");
    assert_eq!(value(&doc, &e, "t", "left"), "1px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    set_attr(&mut doc, &mut e, p1, "class", "");
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "t", "left"), "auto");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

/// `.icon-card:first-child .headline + *` (apple.com): el sujeto no tiene nombre; un cambio entre
/// hermanos recalcula de sus subarboles los que siguen a un `.headline`, no todo.
#[test]
fn sibling_changes_with_a_nameless_subject_stay_narrow() {
    let css = ".card:first-child .head + * { left: 1px } .card .box > * { top: 1px }";
    let mut html = String::from("<html><body id=body><div id=list>");
    for i in 0..2 {
        html.push_str(&format!("<div class=card id=c{i}><h2 class=head>t</h2><p id=p{i}>x</p>"));
        for _ in 0..40 {
            html.push_str("<i>y</i>");
        }
        html.push_str("</div>");
    }
    html.push_str("</div></body></html>");
    let mut doc = dom(&html);
    let mut e = engine_with(&doc, css);
    assert_eq!(value(&doc, &e, "p0", "left"), "1px");
    // Un elemento nuevo delante: `#c0` deja de ser el primero.
    let list = by_id(&doc, "list");
    let first = doc.children(list).next();
    let n = doc.create_element("div");
    doc.insert_before(list, n, first).unwrap();
    e.node_inserted(&doc, n);
    let count = e.restyle(&doc, &NoState).elements;
    assert!(count < 20, "recalculados {count}");
    assert_eq!(value(&doc, &e, "p0", "left"), "auto");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

/// apple.com: `.b:not(:has(> .v:only-child))`. La dependencia de hermanos de dentro del `:has()` la
/// atienden sus anclas; no obliga a recalcular el subarbol de cada hermano que cambia.
#[test]
fn sibling_dependencies_inside_has_do_not_drag_subtrees() {
    let css = ".t:not(:has(> .v:only-child)) { left: 1px } i { top: 1px }";
    let mut html = String::from("<html><body id=body><div id=t class=t><p id=v class=v>v</p></div><div id=list><div id=first>a</div><div id=big>");
    for _ in 0..60 {
        html.push_str("<i>x</i>");
    }
    html.push_str("</div></div></body></html>");
    let mut doc = dom(&html);
    let mut e = engine_with(&doc, css);
    assert_eq!(value(&doc, &e, "t", "left"), "auto");
    // Quitar un hermano de `#big`: no hace falta su subarbol.
    let first = by_id(&doc, "first");
    remove(&mut doc, &mut e, first, false);
    let n = e.restyle(&doc, &NoState).elements;
    assert!(n < 20, "recalculados {n}");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    // Un hermano junto a `.v` si cambia el `:has()`.
    let t = by_id(&doc, "t");
    let x = doc.create_element("span");
    doc.insert_before(t, x, None).unwrap();
    e.node_inserted(&doc, x);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "t", "left"), "1px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

#[test]
fn has_ignores_nodes_that_cannot_match() {
    let css = "html:has(dialog[open]) { top: 1px } body:has(.abierto) p { left: 1px } form:has(:checked) { right: 1px }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let body = by_id(&doc, "body");
    let script = doc.create_element("script");
    doc.set_attr(script, "src", "x.js");
    doc.insert_before(body, script, None).unwrap();
    e.node_inserted(&doc, script);
    assert_eq!(e.restyle(&doc, &NoState).elements, 1);
    remove(&mut doc, &mut e, script, false);
    assert_eq!(e.restyle(&doc, &NoState).elements, 0);
    // Uno que si puede cumplirlo llega a todos.
    let div = doc.create_element("div");
    doc.set_attr(div, "class", "abierto");
    doc.insert_before(body, div, None).unwrap();
    e.node_inserted(&doc, div);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p1", "left"), "1px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

/// Un `:has()` fuera del sujeto (`body:has(.abierto) .item`) solo recalcula, del subarbol de sus
/// anclas, los elementos que pueden ser el sujeto (los `.item`), no el documento entero.
#[test]
fn has_outside_the_subject_restyles_only_its_subjects() {
    let css = "body:has(.abierto) .item { left: 1px } span { top: 1px }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let body = by_id(&doc, "body");
    let div = doc.create_element("div");
    doc.set_attr(div, "class", "abierto");
    doc.insert_before(body, div, None).unwrap();
    e.node_inserted(&doc, div);
    // `body` (la unica ancla posible), los tres `.item` y el nuevo; no `#box`, `#other` ni `span`.
    assert_eq!(e.restyle(&doc, &NoState).elements, 5);
    assert_eq!(value(&doc, &e, "p1", "left"), "1px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    remove(&mut doc, &mut e, div, false);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "p3", "left"), "auto");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

/// Con un sujeto sin nombre (`.a:has(.x) .b > *`) se recalcula el subarbol de los `.b`.
#[test]
fn has_with_a_nameless_subject_restyles_below_its_left_compound() {
    let css = "body:has(.abierto) .box > * { left: 1px } span { top: 1px }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let body = by_id(&doc, "body");
    let div = doc.create_element("div");
    doc.set_attr(div, "class", "abierto");
    doc.insert_before(body, div, None).unwrap();
    e.node_inserted(&doc, div);
    // `body`, `#box` con sus cuatro descendientes y el nuevo; no `#other` ni `i`.
    assert_eq!(e.restyle(&doc, &NoState).elements, 7);
    assert_eq!(value(&doc, &e, "p2", "left"), "1px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

#[test]
fn targeted_sheets_and_changes_while_pending_match_a_full_restyle() {
    // Hojas que se anaden y retiran entre cambios del documento: las que solo afectan a algunos
    // elementos (por nombre, `:root`, hijos de un nombre, animaciones, fuentes) no recalculan
    // todo, y lo que cambia mientras el indice esta por rehacer usa las dependencias anteriores.
    let base = ".a { color: red } .b > .c { margin: 1em } .a .c { left: 1px } .c + .b { top: 1px } p:hover .b { right: 1px }";
    let extras = [
        ".b .a { bottom: 2px } #x { top: 3px }",
        ":root { --v: 3px } .c { padding-left: var(--v) }",
        ".a > * { order: 2 } .d * { z-index: 4 }",
        "@keyframes k { from { top: 0 } } .e { animation-name: k }",
        "@font-face { font-family: f; src: url(f.woff) } .b { font-family: f }",
        "@media (min-width: 1px) { .c.a { opacity: 0.5 } }",
    ];
    let mut seed = 0x5151_7272_9393_a4a5_u64;
    let mut rnd = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as usize % n
    };
    let mut doc = dom("<html><body id=body></body></html>");
    let body = by_id(&doc, "body");
    let mut e = engine_with(&doc, base);
    let mut added: Vec<(usize, SheetId)> = Vec::new();
    let mut st = States::default();
    let mut partial = 0;
    for round in 0..200 {
        for _ in 0..1 + rnd(4) {
            let all: Vec<NodeId> = doc.descendants(body).filter(|n| doc.element(*n).is_some()).collect();
            let pick = if all.is_empty() { body } else { all[rnd(all.len())] };
            match rnd(8) {
                0 | 1 => {
                    let n = doc.create_element(["p", "div", "span"][rnd(3)]);
                    doc.set_attr(n, "class", ["a", "b", "c", "a c", "d", "e", ""][rnd(7)]);
                    let reference = doc.children(pick).nth(rnd(3));
                    doc.insert_before(pick, n, reference).unwrap();
                    e.node_inserted(&doc, n);
                }
                2 | 3 => set_attr(&mut doc, &mut e, pick, "class", ["a", "b", "c", "b c", "d", "e", ""][rnd(7)]),
                4 => {
                    if st.0.remove(&pick).is_none() {
                        st.0.insert(pick, StateFlags::HOVER);
                    }
                    e.state_changed(&doc, pick, StateFlags::HOVER);
                }
                5 if !added.is_empty() => {
                    let (_, id) = added.remove(rnd(added.len()));
                    e.remove_sheet(id);
                }
                _ => {
                    let i = rnd(extras.len());
                    added.push((i, e.add_sheet(sheet(extras[i]), Origin::Author)));
                }
            }
        }
        let n = e.restyle(&doc, &st).elements;
        if round > 20 && n < doc.descendants(body).count() / 2 {
            partial += 1;
        }
        let mut fresh = StyleEngine::new(Device::default());
        fresh.add_sheet(sheet(base), Origin::Author);
        for (i, _) in &added {
            fresh.add_sheet(sheet(extras[*i]), Origin::Author);
        }
        fresh.restyle(&doc, &st);
        for n in doc.descendants(doc.root()).filter(|n| doc.element(*n).is_some()) {
            let (a, b) = (e.style(n), fresh.style(n));
            assert_eq!(a.is_some(), b.is_some());
            if let (Some(a), Some(b)) = (a, b) {
                assert!(*a == *b, "ronda {round}: estilo distinto: {:?}", a.diff(&b));
            }
        }
    }
    assert!(partial > 50, "casi todo se recalculo entero ({partial})");
}

#[test]
fn non_inherited_changes_skip_children_that_do_not_ask_for_them() {
    let css = ".on { top: 5px; width: 10px } .k { width: inherit } .flex { display: flex }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let (p3, s) = (by_id(&doc, "p3"), by_id(&doc, "s"));
    let before = e.style(s).unwrap();
    set_attr(&mut doc, &mut e, p3, "class", "item on");
    assert_eq!(e.restyle(&doc, &NoState).elements, 1, "el hijo no toma nada de lo que cambio");
    assert!(Rc::ptr_eq(&before, &e.style(s).unwrap()));
    // Con `inherit` de una propiedad que no se hereda, si.
    set_attr(&mut doc, &mut e, s, "class", "k");
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "s", "width"), "10px");
    set_attr(&mut doc, &mut e, p3, "class", "item");
    assert_eq!(e.restyle(&doc, &NoState).elements, 2);
    assert_eq!(value(&doc, &e, "s", "width"), "auto");
    // Un padre flex convierte a sus hijos en bloques.
    set_attr(&mut doc, &mut e, p3, "class", "item flex");
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "s", "display"), "block");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

#[test]
fn text_only_reaches_has_through_empty() {
    // Con `:empty` fuera de `:has()`, el texto no puede cambiar ningun `:has()`.
    let css = "div:has(> p) { top: 1px } div:has(*) p { left: 1px } p:empty { right: 1px }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let p1 = by_id(&doc, "p1");
    let t = doc.create_text("mas");
    doc.insert_before(p1, t, None).unwrap();
    e.node_inserted(&doc, t);
    assert!(e.restyle(&doc, &NoState).elements <= 1);
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    // Dentro de `:has()`, si.
    let css = "div:has(p:empty) { top: 1px }";
    let mut doc = dom("<html><body><div id=d><p id=p></p></div></body></html>");
    let mut e = engine_with(&doc, css);
    assert_eq!(value(&doc, &e, "d", "top"), "1px");
    let p = by_id(&doc, "p");
    let t = doc.create_text("x");
    doc.insert_before(p, t, None).unwrap();
    e.node_inserted(&doc, t);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "d", "top"), "auto");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

fn random_round(css: &str, mut seed: u64) {
    let mut rnd = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as usize % n
    };
    let mut doc = dom("<html><body id=body></body></html>");
    let body = by_id(&doc, "body");
    let mut e = engine_with(&doc, css);
    let mut st = States::default();
    for _ in 0..250 {
        for _ in 0..1 + rnd(5) {
            let all: Vec<NodeId> = doc.descendants(body).filter(|n| doc.element(*n).is_some()).collect();
            let pick = if all.is_empty() { body } else { all[rnd(all.len())] };
            match rnd(10) {
                0..=3 => {
                    let n = doc.create_element(["p", "div", "span"][rnd(3)]);
                    let class = ["a", "b", "c", "a c", "b c", "d", "e b", ""][rnd(8)];
                    doc.set_attr(n, "class", class);
                    let reference = doc.children(pick).nth(rnd(4));
                    doc.insert_before(pick, n, reference).unwrap();
                    e.node_inserted(&doc, n);
                }
                4..=6 => {
                    let class = ["a", "b", "c", "a b", "b c", "d", "e", ""][rnd(8)];
                    set_attr(&mut doc, &mut e, pick, "class", class);
                }
                7 if pick != body => {
                    let free = rnd(2) == 0;
                    remove(&mut doc, &mut e, pick, free);
                }
                8 if rnd(2) == 0 => set_attr(&mut doc, &mut e, pick, "title", "x"),
                8 => {
                    let v = ["top: 1px", "left: 2px", ""][rnd(3)];
                    set_attr(&mut doc, &mut e, pick, "style", v);
                }
                _ => {
                    if st.0.remove(&pick).is_none() {
                        st.0.insert(pick, StateFlags::HOVER);
                    }
                    e.state_changed(&doc, pick, StateFlags::HOVER);
                }
            }
        }
        e.restyle(&doc, &st);
        assert_matches_full_restyle(&doc, &e, css, &st);
    }
}

#[test]
fn restyled_list_names_only_what_was_recalculated() {
    let css = ".item { top: 1px } .on { display: none } .x { left: 2px }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    // La primera pasada es completa: no hay lista.
    let first = e.restyle_generation();
    assert_ne!(first, 0);
    assert_eq!(e.restyled_since(0), None);

    let (p1, p3, s) = (by_id(&doc, "p1"), by_id(&doc, "p3"), by_id(&doc, "s"));
    set_attr(&mut doc, &mut e, p1, "class", "item x");
    e.restyle(&doc, &NoState);
    assert_eq!(e.restyled_since(first), Some(&[p1][..]));
    let second = e.restyle_generation();
    assert_ne!(second, first);
    // Sin cambios no hay pasada nueva, y la lista sigue siendo la de la ultima.
    e.restyle(&doc, &NoState);
    assert_eq!(e.restyle_generation(), second);
    assert_eq!(e.restyled_since(first), Some(&[p1][..]));

    // Al ocultar un elemento, sus descendientes pierden el estilo y tambien se apuntan.
    set_attr(&mut doc, &mut e, p3, "class", "item on");
    e.restyle(&doc, &NoState);
    let list = e.restyled_since(second).unwrap();
    assert!(list.contains(&p3) && list.contains(&s), "{list:?}");
    // Quien se salto una pasada debe revisarlo todo.
    assert_eq!(e.restyled_since(first), None);

    // Los elementos retirados del arbol cuentan en la pasada siguiente.
    let third = e.restyle_generation();
    let p2 = by_id(&doc, "p2");
    remove(&mut doc, &mut e, p2, false);
    let i = by_id(&doc, "i");
    set_attr(&mut doc, &mut e, i, "class", "x");
    e.restyle(&doc, &NoState);
    let list = e.restyled_since(third).unwrap();
    assert!(list.contains(&p2) && list.contains(&i), "{list:?}");

    // Una pasada completa no da lista.
    let fourth = e.restyle_generation();
    e.invalidate_all();
    e.restyle(&doc, &NoState);
    assert_eq!(e.restyled_since(fourth), None);
}

/// Hojas encapsuladas por clases, como las de Polymer con Shady CSS: cada regla de un componente
/// lleva la clase del componente (`.titulo.comp-3`) y todos sus elementos tambien. Las reglas se
/// indexan por la clase menos repetida, asi que cada elemento solo prueba las suyas y no todas las
/// de su componente; con un elemento personalizado (`x-item.comp`), por el elemento. Se cuenta
/// el trabajo, no el tiempo.
#[test]
fn shady_scoped_rules_are_indexed_by_their_rarest_class() {
    let (mut css, mut plain) = (String::new(), String::new());
    let mut html = String::new();
    for c in 0..20 {
        for k in 0..30 {
            css.push_str(&format!(".style-scope.comp-{c}.p{c}-{k} {{ margin-left: {k}px }}\n"));
            plain.push_str(&format!(".p{c}-{k} {{ margin-left: {k}px }}\n"));
            html.push_str(&format!("<b class=\"style-scope comp-{c} p{c}-{k}\" id=\"e{c}-{k}\"></b>"));
        }
        for k in 0..10 {
            css.push_str(&format!("x-item-{k}.style-scope.comp-{c} {{ margin-right: {k}px }}\n"));
            plain.push_str(&format!("x-item-{k} {{ margin-right: {k}px }}\n"));
            html.push_str(&format!("<x-item-{k} class=\"style-scope comp-{c}\" id=\"t{c}-{k}\"></x-item-{k}>"));
        }
    }
    let doc = dom(&format!("<html><body>{html}</body></html>"));
    let mut e = StyleEngine::new(Device::default());
    e.add_sheet(sheet(&css), Origin::Author);
    let s = e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "e7-12", "margin-left"), "12px");
    assert_eq!(value(&doc, &e, "t7-4", "margin-right"), "4px");
    // Prueba los mismos selectores que con una sola clase por regla; antes, cada elemento probaba
    // las 30 de su componente.
    let mut ideal = StyleEngine::new(Device::default());
    ideal.add_sheet(sheet(&plain), Origin::Author);
    let i = ideal.restyle(&doc, &NoState);
    assert!(s.elements >= 600, "{s:?}");
    assert_eq!(s.selectors_tested, i.selectors_tested, "{s:?} {i:?}");
}

/// Las hojas que se anaden al final amplian la tabla de reglas en vez de rehacerla; los estilos
/// salen identicos a los de construirla de una vez con todas las hojas, tambien con `:is()` en
/// varios indices, `@media`, `@keyframes`, `@font-face`, `!important`, una hoja con capas (que
/// obliga a rehacerla) y otra insertada en medio.
#[test]
fn appended_sheets_match_a_full_rebuild() {
    let markup = "<html><body><div id=a class='x style-scope comp'><p id=b class='y style-scope comp'>t</p></div>\
                  <span id=c class='z'></span><b id=d class='w'></b></body></html>";
    let sheets = [
        ".x { color: red } .y { margin-left: 3px } @media (min-width: 1px) { .z { margin-top: 4px } }",
        ":is(.y, .z) { padding-left: 2px } .style-scope.comp.x { color: blue } @keyframes k { to { opacity: 0 } }",
        "@font-face { font-family: F; src: url(f.woff2) } .w { margin-right: 5px !important } .w { margin-right: 9px }",
        ".comp .y, b { padding-top: 7px } @media (max-width: 1px) { .x { color: green } } p.y { color: purple }",
        "@layer base { .z { margin-bottom: 1px } } .z { margin-bottom: 2px }",
        "#c { margin-left: 8px } :is(#d, .x) { padding-right: 6px }",
    ];
    let doc = dom(markup);
    let mut e = StyleEngine::new(Device::default());
    e.restyle(&doc, &NoState);
    let mut ids = Vec::new();
    let mut used = Vec::new();
    for (i, css) in sheets.iter().enumerate() {
        ids.push(e.add_sheet(sheet(css), Origin::Author));
        used.push(*css);
        e.restyle(&doc, &NoState);
        let mut fresh = StyleEngine::new(Device::default());
        for c in &used {
            fresh.add_sheet(sheet(c), Origin::Author);
        }
        fresh.restyle(&doc, &NoState);
        for id in ["a", "b", "c", "d"] {
            let n = by_id(&doc, id);
            let (x, y) = (e.style(n).unwrap(), fresh.style(n).unwrap());
            assert!(*x == *y, "hoja {i}, #{id}: {:?}", x.diff(&y));
        }
    }
    // Todas menos la de capas ampliaron la tabla.
    assert_eq!(e.stylist_appends(), 5);
    // Una hoja en medio y otra retirada siguen dando lo mismo que construir de cero.
    e.insert_sheet_before(sheet(".x { color: orange }"), Origin::Author, ids[1]);
    e.remove_sheet(ids[3]);
    e.add_sheet(sheet(".y { color: teal }"), Origin::Author);
    e.restyle(&doc, &NoState);
    let mut fresh = StyleEngine::new(Device::default());
    for c in [sheets[0], ".x { color: orange }", sheets[1], sheets[2], sheets[4], sheets[5], ".y { color: teal }"] {
        fresh.add_sheet(sheet(c), Origin::Author);
    }
    fresh.restyle(&doc, &NoState);
    for id in ["a", "b", "c", "d"] {
        let n = by_id(&doc, id);
        assert!(*e.style(n).unwrap() == *fresh.style(n).unwrap(), "#{id}");
    }
    assert_eq!(e.stylist_appends(), 5, "tras insertar y retirar se rehace");
}

/// Los atributos `style` admitidos (filtro de la CSP) de los nodos liberados se olvidan al
/// recalcular: la lista no crece sin fin. Los separados pero vivos se recuerdan (pueden volver).
#[test]
fn style_gate_forgets_freed_nodes() {
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, "");
    let (p1, p2) = (by_id(&doc, "p1"), by_id(&doc, "p2"));
    e.set_style_gate(true, [(p1, "top: 1px"), (p2, "top: 2px")]);
    e.restyle(&doc, &NoState);
    assert_eq!(e.style_gate_len(), Some(2));
    remove(&mut doc, &mut e, p2, false);
    e.restyle(&doc, &NoState);
    assert_eq!(e.style_gate_len(), Some(2));
    remove(&mut doc, &mut e, p1, true);
    e.restyle(&doc, &NoState);
    assert_eq!(e.style_gate_len(), Some(1));
}

/// Como en Blink, insertar o quitar un hijo solo hace mirar a sus hermanos bajo un padre cuyos
/// hijos se compararon con una regla de hermanos. Con `li:last-child` en la hoja, anadir al
/// `<body>` (cientos de `<div>`, como en AliExpress) no recalcula sus hijos; en la lista, si.
#[test]
fn sibling_rules_only_walk_parents_whose_children_were_tested() {
    let css = "li:last-child { top: 1px } li:nth-last-child(2) { left: 2px } li:first-child { right: 3px } \
               .on + li { bottom: 4px } .on ~ li.far { width: 5px } li:nth-child(odd) { height: 6px }";
    let mut body_html = String::from("<html><body id=body><ul id=ul><li id=a>a</li><li id=b class=on>b</li><li id=c class=far>c</li></ul>");
    for i in 0..300 {
        body_html.push_str(&format!("<div id=d{i}>x</div>"));
    }
    body_html.push_str("</body></html>");
    let mut doc = dom(&body_html);
    let mut e = engine_with(&doc, css);
    let (body, ul) = (by_id(&doc, "body"), by_id(&doc, "ul"));
    // En el `<body>`: solo el nuevo, por mucho que la hoja tenga reglas de hermanos lejanos.
    let d = doc.create_element("div");
    let d150 = by_id(&doc, "d150");
    doc.insert_before(body, d, Some(d150)).unwrap();
    e.node_inserted(&doc, d);
    assert_eq!(e.restyle(&doc, &NoState).elements, 1);
    let first = doc.get(body).unwrap().first_child();
    let d2 = doc.create_element("div");
    doc.insert_before(body, d2, first).unwrap();
    e.node_inserted(&doc, d2);
    assert_eq!(e.restyle(&doc, &NoState).elements, 1);
    let d0 = by_id(&doc, "d0");
    remove(&mut doc, &mut e, d0, true);
    assert_eq!(e.restyle(&doc, &NoState).elements, 0);
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    // En la lista, los hermanos que dependen de la posicion cambian.
    let li = doc.create_element("li");
    doc.set_attr(li, "id", "d");
    doc.append(ul, li).unwrap();
    e.node_inserted(&doc, li);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "c", "top"), "auto");
    assert_eq!(value(&doc, &e, "c", "left"), "2px");
    assert_eq!(value(&doc, &e, "d", "top"), "1px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    let li0 = doc.create_element("li");
    doc.set_attr(li0, "id", "z");
    let a = by_id(&doc, "a");
    doc.insert_before(ul, li0, Some(a)).unwrap();
    e.node_inserted(&doc, li0);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "a", "right"), "auto");
    assert_eq!(value(&doc, &e, "a", "height"), "auto");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    let b = by_id(&doc, "b");
    remove(&mut doc, &mut e, b, true);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "c", "bottom"), "auto");
    assert_eq!(value(&doc, &e, "c", "width"), "auto");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

/// Un `+` o `~` cuyo compuesto de la izquierda esta en otro nivel (`.on ~ p span`): se apunta el
/// padre de los hermanos, no el del sujeto.
#[test]
fn sibling_flags_go_to_the_parent_of_the_siblings() {
    let css = ".on ~ p span { left: 2px } p:last-child > span { top: 1px }";
    let mut doc = dom("<html><body><div id=box><p id=p1 class=on>a</p><p id=p2><span id=s2>b</span></p></div></body></html>");
    let mut e = engine_with(&doc, css);
    let bx = by_id(&doc, "box");
    assert_eq!(value(&doc, &e, "s2", "top"), "1px");
    let p = doc.create_element("p");
    doc.append(bx, p).unwrap();
    e.node_inserted(&doc, p);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "s2", "top"), "auto");
    let p1 = by_id(&doc, "p1");
    remove(&mut doc, &mut e, p1, true);
    let q = doc.create_element("p");
    doc.set_attr(q, "class", "on");
    let p2 = by_id(&doc, "p2");
    doc.insert_before(bx, q, Some(p2)).unwrap();
    e.node_inserted(&doc, q);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "s2", "left"), "2px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

/// Como en AliExpress (`.comet-v2-checkbox-input + *`, `.top-banner-container ~ .root-sidecart`):
/// por `+` y `~`, insertar o quitar un hijo del `<body>` solo hace mirar a sus hermanos si el nodo,
/// o el elemento que queda antes de su hueco, puede cumplir el compuesto de la izquierda.
#[test]
fn adjacent_rules_only_walk_when_the_left_compound_can_match() {
    let css = ".x + * { top: 1px } .t ~ .s { left: 2px } .t ~ div span { right: 3px }";
    let mut html = String::from("<html><body id=body><div id=x class=x></div><div id=after class=s><span id=sp></span></div>");
    for i in 0..300 {
        html.push_str(&format!("<div id=d{i} class=s>x</div>"));
    }
    html.push_str("</body></html>");
    let mut doc = dom(&html);
    let mut e = engine_with(&doc, css);
    let body = by_id(&doc, "body");
    assert_eq!(value(&doc, &e, "after", "top"), "1px");
    // Un `<div>` sin `.x` ni `.t`, lejos de `.x`: solo el nuevo.
    let d = doc.create_element("div");
    let d150 = by_id(&doc, "d150");
    doc.insert_before(body, d, Some(d150)).unwrap();
    e.node_inserted(&doc, d);
    assert_eq!(e.restyle(&doc, &NoState).elements, 1);
    remove(&mut doc, &mut e, d, false);
    assert_eq!(e.restyle(&doc, &NoState).elements, 0);
    // Justo detras de `.x`: el siguiente deja de ser su hermano contiguo.
    let after = by_id(&doc, "after");
    let gap = doc.create_element("div");
    doc.set_attr(gap, "id", "gap");
    doc.insert_before(body, gap, Some(after)).unwrap();
    e.node_inserted(&doc, gap);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "after", "top"), "auto");
    assert_eq!(value(&doc, &e, "gap", "top"), "1px");
    remove(&mut doc, &mut e, gap, true);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "after", "top"), "1px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    // Un `.t`: los `.s` de detras, y lo de dentro de los `<div>`.
    let t = doc.create_element("p");
    doc.set_attr(t, "class", "t");
    let x = by_id(&doc, "x");
    doc.insert_before(body, t, Some(x)).unwrap();
    e.node_inserted(&doc, t);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "d299", "left"), "2px");
    assert_eq!(value(&doc, &e, "sp", "right"), "3px");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
    remove(&mut doc, &mut e, t, false);
    e.restyle(&doc, &NoState);
    assert_eq!(value(&doc, &e, "d299", "left"), "auto");
    assert_eq!(value(&doc, &e, "sp", "right"), "auto");
    assert_matches_full_restyle(&doc, &e, css, &NoState);
}

#[test]
fn restyled_after_joins_the_last_passes() {
    let css = ".item { top: 1px } .x { left: 2px }";
    let mut doc = dom(LIST);
    let mut e = engine_with(&doc, css);
    let (p1, p2, p3) = (by_id(&doc, "p1"), by_id(&doc, "p2"), by_id(&doc, "p3"));
    let g0 = e.restyle_generation();
    assert_eq!(e.restyled_after(g0), Some(Vec::new()));
    set_attr(&mut doc, &mut e, p1, "class", "item x");
    e.restyle(&doc, &NoState);
    let g1 = e.restyle_generation();
    set_attr(&mut doc, &mut e, p2, "class", "item x");
    set_attr(&mut doc, &mut e, p1, "class", "item");
    e.restyle(&doc, &NoState);
    let mut both = e.restyled_after(g0).unwrap();
    both.sort_unstable();
    assert_eq!(both, {
        let mut v = vec![p1, p2];
        v.sort_unstable();
        v
    });
    assert_eq!(e.restyled_after(g1).unwrap().len(), 2);
    // Una generacion que no es de este motor, o ya olvidada.
    assert_eq!(e.restyled_after(g0 + 1_000_000), None);
    for _ in 0..4 {
        set_attr(&mut doc, &mut e, p3, "class", "item x");
        e.restyle(&doc, &NoState);
        set_attr(&mut doc, &mut e, p3, "class", "item");
        e.restyle(&doc, &NoState);
    }
    assert_eq!(e.restyled_after(g0), None);
    // Tras una pasada completa no se sabe cuales cambiaron.
    let g = e.restyle_generation();
    e.invalidate_all();
    e.restyle(&doc, &NoState);
    assert_eq!(e.restyled_after(g), None);
}

#[test]
fn random_mutations_with_scope_match_a_full_restyle() {
    // Entrar y salir de un alcance o de sus limites por clase, atributo, estado o posicion.
    let sheets = [
        "@scope (.a) to (.b) { :scope { top: 1px } .c { left: 1px } p span { right: 1px } }",
        "@scope (.d) { .c { order: 1 } > span { left: 1px } } @scope (.a) to (> .e) { .c { order: 2 } :scope > p { bottom: 1px } }",
        "@scope (.a:hover) { p { top: 1px } } @scope ([title]) to (:scope .b) { * { z-index: 3 } }",
        "@scope (.a) { @scope (.b) to (.c) { .d { color: red } span { left: 2px } } @scope (:scope > .e) { p { top: 2px } } }",
        "@scope (.a + .b) { .c { top: 1px } } @scope (p:first-child) to (div:last-child) { span { left: 1px } }",
        "@scope (.a:has(.c)) to (.d:has(> .b)) { span { left: 1px; --v: 1 } p { top: 1px } }",
        ".e { @scope (.a) to (& .b) { .c { top: 1px } :scope { left: 1px } } } .d { color: blue }",
        "@scope (.a) { width: 7px; @media (min-width: 1px) { .c ~ .d { top: 1px } } } .b { width: inherit }",
    ];
    for (i, css) in sheets.iter().enumerate() {
        for seed in [1, 2, 3] {
            random_round(css, 0x5abc_def1_1234_5679_u64.wrapping_mul(2 * (seed + 11 * i as u64) + 1));
        }
    }
}
