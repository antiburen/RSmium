#![forbid(unsafe_code)]
//! La mascara de clases y el recorrido de solo elementos frente a mirar atributos y enlaces, tras
//! miles de cambios al azar.

use rsm_dom::{Attribute, Document, Element, Namespace, NodeData, NodeId, class_bit};

/// Generador determinista.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

const NAMES: [&str; 12] = ["a", "b", "c", "d", "A", "B", "uno", "Uno", "dos", "card", "x-1", "ñ"];

fn class_list(r: &mut Rng) -> String {
    let n = r.below(4);
    (0..n).map(|_| NAMES[r.below(NAMES.len())]).collect::<Vec<_>>().join([" ", "  ", "\t", "\n"][r.below(4)])
}

/// Lo que dice la mascara de cada nombre tiene que ser lo que sale de mirar el atributo.
fn check_element(d: &Document, e: &Element) {
    let mut all = 0;
    for name in NAMES {
        let bit = class_bit(name);
        let expected = e.classes().any(|c| class_bit(c) == bit);
        assert_eq!(d.may_have_classes(e, bit), expected, "{name} en {:?}", e.attributes);
        if e.classes().any(|c| c.eq_ignore_ascii_case(name)) {
            assert!(d.may_have_classes(e, bit), "descarta una clase que esta: {name}");
            all |= bit;
        }
    }
    assert!(d.may_have_classes(e, all));
}

fn check_walk(d: &Document, top: NodeId) {
    let slow: Vec<NodeId> = d.descendants(top).filter(|&n| d.element(n).is_some()).collect();
    let fast: Vec<NodeId> = d.descendant_elements(top).map(|(n, _)| n).collect();
    assert_eq!(fast, slow);
}

#[test]
fn class_mask_and_element_walk_after_random_changes() {
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    let mut d = Document::new();
    let mut other = Document::new();
    let root = d.create_element("html");
    d.append(d.root(), root).unwrap();
    let mut nodes = vec![root];
    for step in 0..20_000 {
        let n = nodes[r.below(nodes.len())];
        if d.get(n).is_none() {
            nodes.retain(|&x| d.get(x).is_some());
            continue;
        }
        // Consultar antes de cambiar: es la mascara guardada la que puede quedarse vieja.
        if let Some(e) = d.element(n) {
            check_element(&d, e);
        }
        match r.below(12) {
            0 if nodes.len() < 300 => {
                let c = d.create_element(["div", "p", "span"][r.below(3)]);
                let v = class_list(&mut r);
                d.set_attr(c, "class", &v);
                nodes.push(c);
                if d.element(n).is_some() {
                    d.append(n, c).unwrap();
                }
            }
            1 if nodes.len() < 300 => {
                let t = d.create_text("t");
                nodes.push(t);
                if d.element(n).is_some() {
                    d.append(n, t).unwrap();
                }
            }
            2 => {
                let p = nodes[r.below(nodes.len())];
                if d.element(p).is_some() && n != root {
                    let _ = d.append(p, n);
                }
            }
            3 => {
                if n != root {
                    d.detach(n);
                }
            }
            4 => {
                let v = class_list(&mut r);
                d.set_attr(n, "class", &v);
            }
            5 => d.remove_attr(n, "class"),
            6 => {
                let v = class_list(&mut r);
                if let Some(e) = d.element_attr_mut(n, "class") {
                    e.attributes.retain(|a| a.name != *"class");
                    e.attributes.insert(0, Attribute::new("class", &v));
                }
            }
            7 => {
                // Una escritura que dice ser de otro atributo, o de ninguno.
                let v = class_list(&mut r);
                let named = r.below(2) == 0;
                let e = if named { d.element_attr_mut(n, "title") } else { d.element_mut(n) };
                if let Some(e) = e {
                    for a in &mut e.attributes {
                        a.value = v.as_str().into();
                    }
                }
            }
            8 => {
                if let Some(NodeData::Element(e)) = d.data_mut(n) {
                    e.attributes.clear();
                }
            }
            9 if nodes.len() < 300 => {
                // Copiar, cambiar la copia y meterla: en este documento o en otro.
                if let Some(mut e) = d.element(n).cloned() {
                    let v = class_list(&mut r);
                    e.attributes.clear();
                    e.attributes.push(Attribute::new("class", &v));
                    let c = d.create(NodeData::Element(e));
                    d.append(root, c).unwrap();
                    nodes.push(c);
                }
            }
            10 => {
                if let Some(mut e) = d.element(n).cloned() {
                    let first = other.create(NodeData::Element(e.clone()));
                    check_element(&other, other.element(first).unwrap());
                    // Uno consultado, cambiado fuera y vuelto a meter.
                    let v = class_list(&mut r);
                    e.attributes.clear();
                    e.attributes.push(Attribute::new("class", &v));
                    let second = other.create(NodeData::Element(e));
                    check_element(&other, other.element(second).unwrap());
                }
            }
            _ => {
                if let Some(e) = d.element_mut(n) {
                    *e = Element::new(Namespace::Html, "i");
                }
            }
        }
        if let Some(e) = d.get(n).and_then(|x| x.as_element()) {
            check_element(&d, e);
        }
        if step % 50 == 0 {
            check_walk(&d, d.root());
            let top = nodes[r.below(nodes.len())];
            if d.get(top).is_some() {
                check_walk(&d, top);
            }
        }
    }
}

/// Un elemento consultado fuera de su documento, cambiado y metido en el.
#[test]
fn owned_element_asked_before_being_changed() {
    let d = Document::new();
    let mut e = Element::new(Namespace::Html, "div");
    assert!(!d.may_have_classes(&e, class_bit("tarde")));
    e.attributes.push(Attribute::new("class", "tarde"));
    let mut d = Document::new();
    let n = d.create(NodeData::Element(e));
    assert!(d.may_have_classes(d.element(n).unwrap(), class_bit("tarde")));
}
