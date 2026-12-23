//! Arboles de sombra, asignacion de slots, arbol aplanado y estado de elementos personalizados.
#![forbid(unsafe_code)]

use rsm_dom::*;

fn el(doc: &mut Document, name: &str, attrs: &[(&str, &str)]) -> NodeId {
    let n = doc.create_element(name);
    for (k, v) in attrs {
        doc.set_attr(n, k, v);
    }
    n
}

#[test]
fn asignacion_y_arbol_aplanado() {
    let mut doc = Document::new();
    let root = doc.root();
    let host = el(&mut doc, "div", &[]);
    doc.append(root, host).unwrap();
    let a = el(&mut doc, "b", &[("slot", "a")]);
    let t = doc.create_text("texto");
    doc.append(host, a).unwrap();
    doc.append(host, t).unwrap();
    let sr = doc.attach_shadow(host, ShadowRoot::new(host, ShadowMode::Open)).unwrap();
    assert!(doc.attach_shadow(host, ShadowRoot::new(host, ShadowMode::Open)).is_none());
    let sa = el(&mut doc, "slot", &[("name", "a")]);
    let sd = el(&mut doc, "slot", &[]);
    doc.append(sr, sa).unwrap();
    doc.append(sr, sd).unwrap();
    assert_eq!(doc.assigned_nodes(sa), &[a]);
    assert_eq!(doc.assigned_nodes(sd), &[t]);
    assert_eq!(doc.assigned_slot(t), Some(sd));
    assert_eq!(doc.flat_children(host).collect::<Vec<_>>(), vec![sa, sd]);
    assert_eq!(doc.flat_children(sd).collect::<Vec<_>>(), vec![t]);
    assert_eq!(doc.flat_parent(a), Some(sa));
    assert_eq!(doc.flat_parent(sa), Some(host));
    assert_eq!(doc.flat_first_child(sa), Some(a));
    assert_eq!(doc.flat_next_sibling(sa), Some(sd));
    assert!(doc.is_connected(sa));
    assert_eq!(doc.shadow_including_root(sa), root);
    assert!(!doc.take_slot_changes().is_empty());
    // Cambiar el atributo `slot` mueve el nodo.
    doc.set_attr(a, "slot", "");
    doc.slot_attribute_changed(a);
    assert!(doc.assigned_nodes(sa).is_empty());
    assert_eq!(doc.assigned_nodes(sd), &[a, t]);
    assert_eq!(doc.flat_next_sibling(a), Some(t));
    // Quitar el slot deja los nodos sin asignar.
    doc.detach(sd);
    assert!(doc.assigned_slot(a).is_none());
    assert_eq!(doc.flat_parent(a), None);
    // Liberar el anfitrion libera la sombra.
    let before = doc.len();
    doc.free_subtree(host);
    assert!(doc.get(sa).is_none());
    assert!(!doc.has_shadow_trees());
    assert!(doc.len() < before);
}

#[test]
fn asignacion_manual_y_recorridos() {
    let mut doc = Document::new();
    let host = el(&mut doc, "span", &[]);
    let x = el(&mut doc, "i", &[]);
    doc.append(host, x).unwrap();
    let mut info = ShadowRoot::new(host, ShadowMode::Closed);
    info.manual = true;
    let sr = doc.attach_shadow(host, info).unwrap();
    let s = el(&mut doc, "slot", &[]);
    doc.append(sr, s).unwrap();
    assert!(doc.assigned_nodes(s).is_empty());
    doc.set_manual_assignment(s, vec![x]);
    assert_eq!(doc.assigned_nodes(s), &[x]);
    let all: Vec<NodeId> = doc.shadow_including_inclusive_descendants(host).collect();
    assert_eq!(all, vec![host, sr, s, x]);
    assert!(!doc.is_connected(s));
}

#[test]
fn estado_de_elementos_personalizados() {
    let mut doc = Document::new();
    let a = el(&mut doc, "x-a", &[]);
    let d = el(&mut doc, "div", &[]);
    assert_eq!(doc.custom_state(a), CustomState::Undefined);
    assert!(!doc.is_defined(a));
    assert!(doc.is_defined(d));
    doc.set_custom_state(a, CustomState::Custom);
    assert!(doc.is_defined(a));
    for (n, ok) in [("x-a", true), ("a-", true), ("x-\u{e9}", true), ("font-face", false), ("X-a", false), ("xa", false), ("1-a", false), ("x-A", false)] {
        assert_eq!(is_valid_custom_element_name(n), ok, "{n}");
    }
}

#[test]
fn los_estilos_y_los_enlaces_mueven_la_version_de_las_hojas() {
    let mut doc = Document::new();
    let root = doc.root();
    let host = el(&mut doc, "div", &[]);
    doc.append(root, host).unwrap();
    let sr = doc.attach_shadow(host, ShadowRoot::new(host, ShadowMode::Open)).unwrap();
    for name in ["style", "link"] {
        let before = doc.shadow_sheets_version();
        let sheet = el(&mut doc, name, &[]);
        let wrapper = el(&mut doc, "div", &[]);
        doc.append(wrapper, sheet).unwrap();
        doc.append(sr, wrapper).unwrap();
        let inserted = doc.shadow_sheets_version();
        assert_ne!(inserted, before, "{name}");
        doc.set_attr(sheet, "media", "print");
        let changed = doc.shadow_sheets_version();
        assert_ne!(changed, inserted, "{name}");
        doc.detach(wrapper);
        assert_ne!(doc.shadow_sheets_version(), changed, "{name}");
    }
    // Lo demas no la mueve.
    let before = doc.shadow_sheets_version();
    let p = el(&mut doc, "p", &[]);
    doc.append(sr, p).unwrap();
    doc.set_attr(p, "class", "x");
    assert_eq!(doc.shadow_sheets_version(), before);
}
