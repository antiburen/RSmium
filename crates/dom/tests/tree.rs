#![forbid(unsafe_code)]
use rsm_dom::{Atom, DEP_CLASS, DEP_HREF, DEP_NAME, DEP_OWNER, Document, DomError, Element, MAX_ATOMS, Namespace, NodeData, NodeId, ShadowMode, ShadowRoot};

fn tree() -> (Document, NodeId, [NodeId; 3]) {
    let mut d = Document::new();
    let p = d.create_element("div");
    d.append(d.root(), p).unwrap();
    let kids = ["a", "b", "c"].map(|t| {
        let n = d.create_element(t);
        d.append(p, n).unwrap();
        n
    });
    (d, p, kids)
}

fn kids(d: &Document, p: NodeId) -> Vec<NodeId> {
    let forward: Vec<_> = d.children(p).collect();
    let mut back = Vec::new();
    let mut n = d.get(p).unwrap().last_child();
    while let Some(id) = n {
        back.push(id);
        n = d.get(id).unwrap().prev_sibling();
    }
    back.reverse();
    assert_eq!(forward, back, "enlaces en ambos sentidos");
    forward
}

#[test]
fn insert_and_move() {
    let (mut d, p, [a, b, c]) = tree();
    assert_eq!(kids(&d, p), [a, b, c]);
    d.insert_before(p, c, Some(a)).unwrap();
    assert_eq!(kids(&d, p), [c, a, b]);
    d.insert_before(p, a, Some(a)).unwrap();
    assert_eq!(kids(&d, p), [c, a, b]);
    d.detach(a);
    assert_eq!(kids(&d, p), [c, b]);
    assert!(!d.is_connected(a) && d.is_connected(b));
}

#[test]
fn rejects_cycles_and_bad_references() {
    let (mut d, p, [a, b, _]) = tree();
    assert_eq!(d.append(a, p), Err(DomError::HierarchyRequest));
    assert_eq!(d.append(a, a), Err(DomError::HierarchyRequest));
    assert_eq!(d.insert_before(a, b, Some(b)), Err(DomError::NotFound));
    let t = d.create_text("x");
    assert_eq!(d.append(t, a), Err(DomError::HierarchyRequest));
}

#[test]
fn fragment_moves_its_children() {
    let (mut d, p, [a, b, c]) = tree();
    let f = d.create(NodeData::DocumentFragment);
    let (x, y) = (d.create_text("x"), d.create_text("y"));
    d.append(f, x).unwrap();
    d.append(f, y).unwrap();
    d.insert_before(p, f, Some(b)).unwrap();
    assert_eq!(kids(&d, p), [a, x, y, b, c]);
    assert_eq!(kids(&d, f), []);
    assert_eq!(d.text_content(p), "xy");
}

#[test]
fn stale_ids_do_not_resolve_after_reuse() {
    let (mut d, p, [a, b, c]) = tree();
    let before = d.len();
    d.free_subtree(a);
    let n = d.create_text("nuevo");
    assert_eq!(d.len(), before);
    assert!(d.get(a).is_none() && d.get(n).is_some());
    assert_eq!(d.append(p, a), Err(DomError::StaleNode));
    assert_eq!(kids(&d, p), [b, c]);
}

#[test]
fn descendants_stay_inside_subtree() {
    let (mut d, p, [a, b, c]) = tree();
    let deep = d.create_text("t");
    d.append(a, deep).unwrap();
    assert_eq!(d.descendants(p).collect::<Vec<_>>(), [a, deep, b, c]);
    assert_eq!(d.descendants(a).collect::<Vec<_>>(), [deep]);
    assert_eq!(d.descendants(b).count(), 0);
}

#[test]
fn very_deep_tree_is_safe() {
    let mut d = Document::new();
    let top = d.create_element("div");
    d.append(d.root(), top).unwrap();
    let mut cur = top;
    for _ in 0..200_000 {
        let n = d.create_element("div");
        d.append(cur, n).unwrap();
        cur = n;
    }
    assert_eq!(d.descendants(d.root()).count(), 200_001);
    d.free_subtree(top);
    assert_eq!(d.len(), 1);
}

#[test]
fn attributes() {
    let mut d = Document::new();
    let e = d.create_element("p");
    d.append(d.root(), e).unwrap();
    d.set_attr(e, "id", "uno");
    d.set_attr(e, "class", " x  y ");
    assert_eq!(d.element_by_id("uno"), Some(e));
    assert_eq!(d.element(e).unwrap().classes().collect::<Vec<_>>(), ["x", "y"]);
    d.remove_attr(e, "id");
    assert_eq!(d.element_by_id("uno"), None);
}

#[test]
fn atom_table_is_bounded() {
    // En un hilo propio: la tabla es por hilo y esta prueba la llena.
    std::thread::spawn(|| {
        let div = Atom::new("div");
        for i in 0..MAX_ATOMS + 1000 {
            Atom::new(&format!("x-{i}"));
        }
        assert_eq!(Atom::new("otro-nombre"), Atom::OVERFLOW);
        assert_eq!(Atom::new("div"), div);
        assert_eq!(Atom::OVERFLOW.as_str(), Atom::new("y").as_str());
        assert!(div == "div" && Atom::OVERFLOW != "div");
    })
    .join()
    .unwrap();
}

#[test]
fn form_owner_does_not_outlive_nodes() {
    let mut d = Document::new();
    let (form, input) = (d.create_element("form"), d.create_element("input"));
    d.set_parser_form_owner(input, Some(form));
    assert_eq!(d.parser_form_owner(input), Some(form));
    d.free_subtree(form);
    assert_eq!(d.parser_form_owner(input), None);
}

/// La URL base solo puede depender del arbol si alguna vez se creo un `<base>` HTML.
#[test]
fn may_have_base_only_after_creating_one() {
    let mut d = Document::new();
    let html = d.create_element("html");
    d.append(d.root(), html).unwrap();
    let p = d.create_element("p");
    d.append(html, p).unwrap();
    d.create(NodeData::Element(Element::new(Namespace::Svg, "base")));
    assert!(!d.may_have_base());
    let b = d.create_element("base");
    assert!(d.may_have_base());
    d.append(html, b).unwrap();
    d.detach(b);
    assert!(d.may_have_base(), "sigue siendo posible: no se cuentan los que salen");
}

/// `element_by_id` con el indice: primero en orden de arbol con ids repetidos, al dia con cada
/// cambio de atributo, de arbol o de nodos liberados, y sin ver lo que no esta en el documento
/// (separado, en una sombra o en el contenido de una plantilla).
#[test]
fn element_by_id_follows_every_change() {
    let mut d = Document::new();
    let html = d.create_element("html");
    d.append(d.root(), html).unwrap();
    let mk = |d: &mut Document, parent: NodeId, id: &str| {
        let e = d.create_element("p");
        d.set_attr(e, "id", id);
        d.append(parent, e).unwrap();
        e
    };
    let a = mk(&mut d, html, "x");
    let wrap = d.create_element("div");
    d.append(html, wrap).unwrap();
    let b = mk(&mut d, wrap, "x");
    assert_eq!(d.element_by_id("x"), Some(a));
    // Un elemento que llega por delante gana; uno que se va deja al siguiente.
    let c = d.create_element("p");
    d.set_attr(c, "id", "x");
    d.insert_before(html, c, Some(a)).unwrap();
    assert_eq!(d.element_by_id("x"), Some(c));
    d.detach(c);
    assert_eq!(d.element_by_id("x"), Some(a));
    d.set_attr(a, "id", "y");
    assert_eq!(d.element_by_id("x"), Some(b));
    assert_eq!(d.element_by_id("y"), Some(a));
    d.remove_attr(b, "id");
    assert_eq!(d.element_by_id("x"), None);
    d.set_attr(b, "id", "");
    assert_eq!(d.element_by_id(""), None);
    // Cambios por `element_mut` directo tambien cuentan.
    d.element_mut(b).unwrap().attributes.push(rsm_dom::Attribute::new("id", "z"));
    assert_eq!(d.element_by_id("z"), None, "el id vacio va primero y es el que vale");
    d.element_mut(b).unwrap().attributes.retain(|a| a.name != *"id");
    d.element_mut(b).unwrap().attributes.push(rsm_dom::Attribute::new("id", "z"));
    assert_eq!(d.element_by_id("z"), Some(b));
    // Liberado, deja de estar aunque su hueco se reutilice con otro id.
    d.free_subtree(wrap);
    assert_eq!(d.element_by_id("z"), None);
    let e = d.create(NodeData::Element({
        let mut e = Element::new(Namespace::Html, "p");
        e.attributes.push(rsm_dom::Attribute::new("id", "z"));
        e
    }));
    assert_eq!(d.element_by_id("z"), None, "separado");
    d.append(html, e).unwrap();
    assert_eq!(d.element_by_id("z"), Some(e));
    // Dentro de una sombra solo se ve desde su raiz.
    let host = d.create_element("div");
    d.append(html, host).unwrap();
    let sr = d.attach_shadow(host, ShadowRoot::new(host, ShadowMode::Open)).unwrap();
    let s = mk(&mut d, sr, "s");
    assert_eq!(d.element_by_id("s"), None);
    assert_eq!(d.element_by_id_in(sr, "s"), Some(s));
}

#[test]
fn child_counts_and_cursor_steps() {
    let mut d = Document::new();
    let root = d.create_element("div");
    let kids: Vec<_> = (0..100)
        .map(|i| {
            let n = if i % 2 == 0 { d.create_element("i") } else { d.create_text("t") };
            d.append(root, n).unwrap();
            n
        })
        .collect();
    assert_eq!((d.child_count(root, false), d.child_count(root, true)), (100, 50));
    let cursor = Default::default();
    let before = d.walked();
    for (i, &n) in kids.iter().enumerate() {
        assert_eq!(d.child_at(root, false, i as u32, &cursor), Some(n));
    }
    for (i, &n) in kids.iter().enumerate().rev() {
        assert_eq!(d.child_at(root, false, i as u32, &cursor), Some(n));
    }
    // Un paso por elemento, hacia delante y hacia atras.
    assert!(d.walked() - before <= 200, "{}", d.walked() - before);
    assert_eq!(d.child_at(root, true, 10, &cursor), Some(kids[20]));
    assert_eq!(d.child_at(root, true, 50, &cursor), None);
    d.detach(kids[0]);
    assert_eq!(d.child_at(root, true, 10, &cursor), Some(kids[22]));
    assert_eq!((d.child_count(root, false), d.child_count(root, true)), (99, 49));
}

#[test]
fn change_stamps_tell_what_a_cache_depends_on() {
    let mut d = Document::new();
    let (a, b, c) = (d.create_element("div"), d.create_element("div"), d.create_element("div"));
    d.append(d.root(), a).unwrap();
    d.append(a, b).unwrap();
    let at = d.version();
    d.mark_read();
    assert!(!d.subtree_changed_since(a, at) && !d.children_changed_since(a, at));
    d.append(b, c).unwrap();
    assert!(d.subtree_changed_since(a, at) && d.subtree_changed_since(d.root(), at));
    assert!(!d.children_changed_since(a, at) && d.children_changed_since(b, at));
    let at = d.version();
    d.mark_read();
    d.set_attr(c, "style", "x");
    assert!(!d.subtree_changed_since(a, at));
    assert!(!d.attrs_changed_since(DEP_CLASS | DEP_HREF | DEP_NAME | DEP_OWNER, at));
    d.set_attr(c, "class", "x");
    assert!(d.attrs_changed_since(DEP_CLASS, at) && !d.attrs_changed_since(DEP_HREF, at));
}

#[test]
fn window_names_follow_the_tree() {
    let mut d = Document::new();
    let body = d.create_element("body");
    let root = d.root();
    d.append(root, body).unwrap();
    let mk = |d: &mut Document, tag: &str, name: &str| {
        let n = d.create_element(tag);
        d.set_attr(n, "name", name);
        d.append(body, n).unwrap();
        n
    };
    let first = mk(&mut d, "img", "x");
    let form = mk(&mut d, "form", "x");
    let div = mk(&mut d, "div", "x");
    assert_eq!(d.window_named_in(root, "x", false), Some(first));
    assert_eq!(d.window_named_in(root, "x", true), None);
    let frame = mk(&mut d, "iframe", "x");
    assert_eq!(d.window_named_in(root, "x", true), Some(frame));
    assert_eq!(d.earlier(div, form), form);
    d.set_attr(first, "name", "y");
    assert_eq!(d.window_named_in(root, "x", false), Some(form), "`name` de un div no nombra");
    assert_eq!(d.window_named_in(root, "y", false), Some(first));
    d.free_subtree(form);
    assert_eq!(d.window_named_in(root, "x", false), None);
}

/// Miles de elementos con el mismo `id` y el mismo `name`: el trabajo de cada consulta (nodos y
/// candidatos mirados, no tiempo) no crece con los repetidos cuando el primero esta al principio,
/// y sin cambios no se repite.
#[test]
fn repeated_ids_and_names_stay_cheap() {
    const N: u64 = 5000;
    let mut d = Document::new();
    let root = d.root();
    let body = d.create_element("body");
    d.append(root, body).unwrap();
    let mk = |d: &mut Document, parent| {
        let n = d.create_element("img");
        d.set_attr(n, "name", "x");
        d.set_attr(n, "id", "y");
        d.append(parent, n).unwrap();
        n
    };
    let first = mk(&mut d, body);
    let imgs: Vec<_> = (1..N).map(|_| mk(&mut d, body)).collect();
    let ask = |d: &Document| {
        assert_eq!(d.element_by_id("y"), Some(first));
        assert_eq!(d.window_named_in(root, "x", false), Some(first));
        assert_eq!(d.window_named_in(root, "x", true), None);
    };
    ask(&d);
    // Con un cambio entre consulta y consulta.
    let text = d.create_text("t");
    let before = d.walked();
    for _ in 0..1000 {
        d.append(body, text).unwrap();
        ask(&d);
        d.detach(text);
    }
    assert!(d.walked() - before <= 1000 * 10, "{}", d.walked() - before);

    // Sin ninguno en el arbol (todos separados): se miran una vez por version del documento.
    let apart = d.create_element("div");
    for &n in imgs.iter().chain([&first]) {
        d.detach(n);
        d.append(apart, n).unwrap();
    }
    assert_eq!(d.element_by_id("y"), None);
    let before = d.walked();
    for _ in 0..1000 {
        assert_eq!(d.element_by_id("y"), None);
    }
    assert_eq!(d.walked(), before);

    // Los mismos `id` en muchas raices de sombra: cada una se resuelve en su arbol.
    let shadows: Vec<_> = (0..N)
        .map(|_| {
            let host = d.create_element("div");
            d.append(body, host).unwrap();
            let sr = d.attach_shadow(host, ShadowRoot::new(host, ShadowMode::Open)).unwrap();
            let inner = d.create_element("p");
            d.set_attr(inner, "id", "y");
            d.append(sr, inner).unwrap();
            (sr, inner)
        })
        .collect();
    let before = d.walked();
    for &(sr, inner) in &shadows {
        d.append(body, text).unwrap();
        assert_eq!(d.element_by_id_in(sr, "y"), Some(inner));
        d.detach(text);
    }
    assert!(d.walked() - before <= N * 10, "{}", d.walked() - before);

    // Los liberados salen del indice sin esperar a que alguien pregunte.
    for _ in 0..N {
        let n = mk(&mut d, body);
        d.free_subtree(n);
    }
    d.free_subtree(apart);
    for &(sr, _) in &shadows {
        d.free_subtree(sr);
    }
    let last = mk(&mut d, body);
    let before = d.walked();
    assert_eq!(d.element_by_id("y"), Some(last));
    assert!(d.walked() - before <= 10, "{}", d.walked() - before);
}

#[test]
fn subtree_walk_reaches_templates_and_shadows() {
    let mut d = Document::new();
    let host = d.create_element("div");
    assert!(d.is_alone(host));
    let child = d.create_element("p");
    d.append(host, child).unwrap();
    assert!(!d.is_alone(host) && d.is_alone(child));
    let sr = d.attach_shadow(child, ShadowRoot::new(child, ShadowMode::Open)).unwrap();
    assert!(!d.is_alone(child), "con sombra");
    let inside = d.create_element("i");
    d.append(sr, inside).unwrap();
    let content = d.create(NodeData::DocumentFragment);
    let mut template = Element::new(Namespace::Html, "template");
    template.template_contents = Some(content);
    let template = d.create(NodeData::Element(template));
    assert!(!d.is_alone(template), "con contenido");
    let kept = d.create_element("b");
    d.append(content, kept).unwrap();
    d.append(inside, template).unwrap();
    let mut seen = Vec::new();
    assert!(!d.any_in_subtree(host, |n| {
        seen.push(n);
        false
    }));
    for n in [host, child, sr, inside, template, content, kept] {
        assert_eq!(seen.iter().filter(|&&x| x == n).count(), 1);
    }
    assert_eq!(seen.len(), 7);
    assert!(d.any_in_subtree(host, |n| n == kept));
    d.free_subtree(host);
    for n in seen {
        assert!(d.get(n).is_none());
    }
}
