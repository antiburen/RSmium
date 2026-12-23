//! Evaluacion de XPath 1.0 sobre el arbol, como Chrome: en un documento HTML las pruebas sin
//! prefijo encuentran los elementos HTML sin distinguir mayusculas. El coste lo vigila quien llama
//! (`Tree::stopped`) y las cadenas que se construyen estan acotadas.

use super::parser::{Axis, Expr, Function, Op, Step, Test};
use rsm_dom::{Document, Namespace, NodeData, NodeId, XMLNS_NAMESPACE};
use rsm_js_base::numconv::to_precision;
use rsm_webapi_core::element::{HTML_NS, MATHML_NS, SVG_NS};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

/// Bytes de cadenas que puede llegar a construir una evaluacion.
const MAX_BYTES: usize = 64 << 20;
/// Pasos entre dos consultas al presupuesto de tiempo.
const POLL_EVERY: u32 = 1024;

#[derive(Debug, PartialEq)]
pub(crate) enum Error {
    /// El presupuesto de tiempo se agoto (o se interrumpio la pagina).
    Stopped,
    /// Construye demasiado texto.
    TooBig,
    /// Se esperaba un conjunto de nodos.
    Type,
}

/// Un nodo de XPath: del arbol, o un atributo por su posicion en el elemento.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum XNode {
    Tree(NodeId),
    Attr(NodeId, u32),
}

#[derive(Debug)]
pub(crate) enum XValue {
    /// Sin repetidos; `true` si estan en orden del documento. Si no, en el que salen (el del eje o
    /// el de los operandos de `|`), que es el que da Chrome en los resultados sin orden.
    Nodes(Vec<XNode>, bool),
    Str(String),
    Num(f64),
    Bool(bool),
}

/// Lo que la evaluacion necesita saber ademas del arbol.
pub(crate) struct Tree<'a> {
    pub doc: &'a Document,
    /// El nodo de contexto es de un documento HTML.
    pub html: bool,
    /// Espacio de nombres (vacio: ninguno) y prefijo de los elementos que no lo dicen en el arbol.
    pub foreign: &'a dyn Fn(NodeId) -> Option<(Option<String>, Option<String>)>,
    /// Consulta el presupuesto: `true` para dejarlo.
    pub stopped: &'a mut dyn FnMut() -> bool,
}

struct Eval<'a> {
    t: Tree<'a>,
    steps: u32,
    bytes: usize,
    /// Orden en el documento de los nodos del arbol del contexto, cuando hace falta.
    order: Option<HashMap<NodeId, u32>>,
    ids: Option<HashMap<String, NodeId>>,
    /// Raiz del arbol del contexto (`None` al convertir un resultado, que no recorre caminos).
    root: Option<NodeId>,
}

#[derive(Clone, Copy)]
struct Context {
    node: XNode,
    position: usize,
    size: usize,
}

pub(crate) fn evaluate(t: Tree, context: XNode, e: &Expr) -> Result<XValue, Error> {
    let start = match context {
        XNode::Tree(n) | XNode::Attr(n, _) => n,
    };
    let root = t.doc.ancestors(start).last().unwrap_or(start);
    let mut ev = Eval { t, steps: 0, bytes: 0, order: None, ids: None, root: Some(root) };
    ev.eval(e, Context { node: context, position: 1, size: 1 })
}

/// Pone en orden del documento unos nodos que vienen sin el.
pub(crate) fn order(t: Tree, nodes: &mut Vec<XNode>) -> Result<(), Error> {
    let start = nodes.first().map(|&(XNode::Tree(n) | XNode::Attr(n, _))| n);
    let root = start.map(|n| t.doc.ancestors(n).last().unwrap_or(n));
    let mut ev = Eval { t, steps: 0, bytes: 0, order: None, ids: None, root };
    ev.sort(nodes)
}

/// `number()`, `boolean()` o `string()` de un resultado, para el tipo que pide el script.
pub(crate) fn convert(t: Tree, v: XValue, number: bool, boolean: bool) -> Result<XValue, Error> {
    let root = match &v {
        XValue::Nodes(n, false) => n.first().map(|&(XNode::Tree(n) | XNode::Attr(n, _))| t.doc.ancestors(n).last().unwrap_or(n)),
        _ => None,
    };
    let mut ev = Eval { t, steps: 0, bytes: 0, order: None, ids: None, root };
    Ok(if boolean {
        XValue::Bool(truth(&v))
    } else if number {
        XValue::Num(ev.number(v)?)
    } else {
        XValue::Str(ev.string(v)?)
    })
}

fn parse_number(s: &str) -> f64 {
    let s = s.trim_matches([' ', '\t', '\r', '\n']);
    let digits = s.strip_prefix('-').unwrap_or(s);
    let valid = digits.chars().all(|c| c.is_ascii_digit() || c == '.')
        && digits.chars().filter(|&c| c == '.').count() <= 1
        && digits.chars().any(|c| c.is_ascii_digit());
    if valid { s.parse().unwrap_or(f64::NAN) } else { f64::NAN }
}

/// Como Chrome: seis cifras significativas (`toPrecision(6)`), sin ceros de mas.
pub(crate) fn format_number(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if n == 0.0 {
        return "0".into();
    }
    let s = to_precision(n, 6);
    if s.contains('.') && !s.contains('e') { s.trim_end_matches('0').trim_end_matches('.').into() } else { s }
}

fn round(n: f64) -> f64 {
    if n.is_finite() && (-0.5..0.0).contains(&n) { -0.0 } else { (n + 0.5).floor() }
}

impl<'a> Eval<'a> {
    fn tick(&mut self) -> Result<(), Error> {
        self.steps += 1;
        if self.steps.is_multiple_of(POLL_EVERY) && (self.t.stopped)() {
            return Err(Error::Stopped);
        }
        Ok(())
    }

    /// Anota texto construido (y lo que costo recorrerlo).
    fn charge(&mut self, n: usize) -> Result<(), Error> {
        self.bytes = self.bytes.saturating_add(n);
        if self.bytes > MAX_BYTES {
            return Err(Error::TooBig);
        }
        if n > 4096 && (self.t.stopped)() {
            return Err(Error::Stopped);
        }
        self.tick()
    }

    fn string_value(&mut self, n: XNode) -> Result<String, Error> {
        let doc = self.t.doc;
        let s = match n {
            XNode::Attr(el, i) => doc.element(el).and_then(|e| e.attributes.get(i as usize)).map(|a| a.value.to_string()).unwrap_or_default(),
            XNode::Tree(n) => match doc.get(n).map(|x| &x.data) {
                Some(NodeData::Text(t) | NodeData::Comment(t)) => t.clone(),
                Some(NodeData::ProcessingInstruction { data, .. }) => data.to_string(),
                Some(NodeData::Doctype { .. }) | None => String::new(),
                Some(_) => {
                    let mut out = String::new();
                    for c in doc.descendants(n) {
                        self.tick()?;
                        if let Some(t) = doc.get(c).and_then(|c| c.as_text()) {
                            out.push_str(t);
                            if out.len() > MAX_BYTES {
                                return Err(Error::TooBig);
                            }
                        }
                    }
                    out
                }
            },
        };
        self.charge(s.len())?;
        Ok(s)
    }

    fn string(&mut self, v: XValue) -> Result<String, Error> {
        Ok(match v {
            XValue::Str(s) => s,
            XValue::Num(n) => format_number(n),
            XValue::Bool(b) => if b { "true" } else { "false" }.into(),
            XValue::Nodes(n, sorted) => match self.first(n, sorted)? {
                Some(n) => self.string_value(n)?,
                None => String::new(),
            },
        })
    }

    fn number(&mut self, v: XValue) -> Result<f64, Error> {
        Ok(match v {
            XValue::Num(n) => n,
            XValue::Bool(b) => f64::from(u8::from(b)),
            other => parse_number(&self.string(other)?),
        })
    }

    fn eval_number(&mut self, e: &Expr, c: Context) -> Result<f64, Error> {
        let v = self.eval(e, c)?;
        self.number(v)
    }

    fn eval_string(&mut self, e: &Expr, c: Context) -> Result<String, Error> {
        let v = self.eval(e, c)?;
        self.string(v)
    }

    fn eval_nodes(&mut self, e: &Expr, c: Context) -> Result<(Vec<XNode>, bool), Error> {
        match self.eval(e, c)? {
            XValue::Nodes(n, sorted) => Ok((n, sorted)),
            _ => Err(Error::Type),
        }
    }

    /// El primero en el orden del documento.
    fn first(&mut self, mut nodes: Vec<XNode>, sorted: bool) -> Result<Option<XNode>, Error> {
        if !sorted {
            self.sort(&mut nodes)?;
        }
        Ok(nodes.first().copied())
    }

    fn eval(&mut self, e: &Expr, c: Context) -> Result<XValue, Error> {
        self.tick()?;
        Ok(match e {
            Expr::Literal(s) => {
                self.charge(s.len())?;
                XValue::Str(s.clone())
            }
            Expr::Number(n) => XValue::Num(*n),
            Expr::Variable => XValue::Str(String::new()),
            Expr::Negate(x, odd) => {
                let n = self.eval_number(x, c)?;
                XValue::Num(if *odd { -n } else { n })
            }
            Expr::Chain(first, rest) => {
                let mut value = self.eval(first, c)?;
                for (op, rhs) in rest {
                    value = self.operate(*op, value, rhs, c)?;
                }
                value
            }
            Expr::Union(parts) => {
                let (mut all, mut seen) = (Vec::new(), HashSet::new());
                for p in parts {
                    let (nodes, _) = self.eval_nodes(p, c)?;
                    all.extend(nodes.into_iter().filter(|&n| seen.insert(n)));
                    self.tick()?;
                }
                let sorted = all.len() < 2;
                XValue::Nodes(all, sorted)
            }
            Expr::Path(absolute, steps) => {
                let start = match self.root {
                    Some(root) if *absolute => XNode::Tree(root),
                    _ => c.node,
                };
                let (nodes, sorted) = self.walk(vec![start], true, steps)?;
                XValue::Nodes(nodes, sorted)
            }
            Expr::Filter(primary, predicates, steps) => {
                let (mut nodes, mut sorted) = self.eval_nodes(primary, c)?;
                // Las posiciones de sus predicados cuentan en el orden del documento.
                if !predicates.is_empty() && !sorted {
                    self.sort(&mut nodes)?;
                    sorted = true;
                }
                for p in predicates {
                    nodes = self.filter(nodes, p)?;
                }
                let (nodes, sorted) = self.walk(nodes, sorted, steps)?;
                XValue::Nodes(nodes, sorted)
            }
            Expr::Call(f, args) => self.call(*f, args, c)?,
        })
    }

    fn operate(&mut self, op: Op, left: XValue, rhs: &Expr, c: Context) -> Result<XValue, Error> {
        match op {
            Op::Or | Op::And => {
                let l = truth(&left);
                if l == (op == Op::Or) {
                    return Ok(XValue::Bool(l));
                }
                let r = self.eval(rhs, c)?;
                Ok(XValue::Bool(truth(&r)))
            }
            Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Mod => {
                let a = self.number(left)?;
                let b = self.eval_number(rhs, c)?;
                Ok(XValue::Num(match op {
                    Op::Add => a + b,
                    Op::Sub => a - b,
                    Op::Mul => a * b,
                    Op::Div => a / b,
                    _ => a % b,
                }))
            }
            _ => {
                let right = self.eval(rhs, c)?;
                Ok(XValue::Bool(self.compare(op, left, right)?))
            }
        }
    }

    fn strings(&mut self, nodes: &[XNode]) -> Result<Vec<String>, Error> {
        nodes.iter().map(|&n| self.string_value(n)).collect()
    }

    /// Menor y mayor de los numeros de unos nodos (los `NaN` no cumplen ninguna relacion).
    fn range(&mut self, nodes: &[XNode]) -> Result<Option<(f64, f64)>, Error> {
        let mut range: Option<(f64, f64)> = None;
        for &n in nodes {
            let v = parse_number(&self.string_value(n)?);
            if !v.is_nan() {
                range = Some(range.map_or((v, v), |(a, b)| (a.min(v), b.max(v))));
            }
        }
        Ok(range)
    }

    fn compare(&mut self, op: Op, a: XValue, b: XValue) -> Result<bool, Error> {
        let equality = matches!(op, Op::Eq | Op::Ne);
        Ok(match (a, b) {
            (XValue::Nodes(a, _), XValue::Nodes(b, _)) => {
                if equality {
                    let (a, b) = (self.strings(&a)?, self.strings(&b)?);
                    if a.is_empty() || b.is_empty() {
                        false
                    } else if op == Op::Eq {
                        let a: HashSet<&str> = a.iter().map(String::as_str).collect();
                        b.iter().any(|s| a.contains(s.as_str()))
                    } else {
                        // Solo son todos iguales si las dos listas repiten una misma cadena.
                        a.iter().chain(&b).any(|s| *s != a[0])
                    }
                } else {
                    match (self.range(&a)?, self.range(&b)?) {
                        (Some(a), Some(b)) => match op {
                            Op::Lt => a.0 < b.1,
                            Op::Le => a.0 <= b.1,
                            Op::Gt => a.1 > b.0,
                            _ => a.1 >= b.0,
                        },
                        _ => false,
                    }
                }
            }
            (XValue::Nodes(n, _), XValue::Bool(b)) => numbers_or_bools(op, !n.is_empty(), b),
            (XValue::Bool(a), XValue::Nodes(n, _)) => numbers_or_bools(op, a, !n.is_empty()),
            (XValue::Nodes(n, _), other) => self.any(op, &n, other, false)?,
            (other, XValue::Nodes(n, _)) => self.any(op, &n, other, true)?,
            (a, b) if equality => {
                if matches!(a, XValue::Bool(_)) || matches!(b, XValue::Bool(_)) {
                    (truth(&a) == truth(&b)) == (op == Op::Eq)
                } else if matches!(a, XValue::Num(_)) || matches!(b, XValue::Num(_)) {
                    relation(op, self.number(a)?, self.number(b)?)
                } else {
                    (self.string(a)? == self.string(b)?) == (op == Op::Eq)
                }
            }
            (a, b) => relation(op, self.number(a)?, self.number(b)?),
        })
    }

    /// Algun nodo cumple la relacion con `other` (`flipped`: `other` va a la izquierda).
    fn any(&mut self, op: Op, nodes: &[XNode], other: XValue, flipped: bool) -> Result<bool, Error> {
        let as_text = match &other {
            XValue::Str(s) if matches!(op, Op::Eq | Op::Ne) => Some(s.clone()),
            _ => None,
        };
        let n = self.number(other)?;
        for &node in nodes {
            let v = self.string_value(node)?;
            let found = match &as_text {
                Some(s) => (v == *s) == (op == Op::Eq),
                None if flipped => relation(op, n, parse_number(&v)),
                None => relation(op, parse_number(&v), n),
            };
            if found {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn index(&mut self) -> Result<&HashMap<NodeId, u32>, Error> {
        if self.order.is_none() {
            let root = self.root.unwrap_or_else(|| self.t.doc.root());
            let mut order = HashMap::from([(root, 0)]);
            for (i, n) in self.t.doc.descendants(root).enumerate() {
                self.tick()?;
                order.insert(n, i as u32 + 1);
            }
            self.order = Some(order);
        }
        Ok(self.order.get_or_insert_default())
    }

    /// Orden del documento, sin repetidos.
    fn sort(&mut self, nodes: &mut Vec<XNode>) -> Result<(), Error> {
        if nodes.len() < 2 {
            return Ok(());
        }
        let order = self.index()?;
        nodes.sort_by_key(|n| match *n {
            XNode::Tree(n) => (order.get(&n).copied().unwrap_or(u32::MAX), 0),
            XNode::Attr(el, i) => (order.get(&el).copied().unwrap_or(u32::MAX), i + 1),
        });
        nodes.dedup();
        self.tick()
    }

    /// Los que cumplen `predicate`, contando las posiciones en el orden en que vienen.
    fn filter(&mut self, nodes: Vec<XNode>, predicate: &Expr) -> Result<Vec<XNode>, Error> {
        let size = nodes.len();
        let mut out = Vec::new();
        for (i, node) in nodes.into_iter().enumerate() {
            let position = i + 1;
            let keep = match self.eval(predicate, Context { node, position, size })? {
                XValue::Num(n) => n == position as f64,
                v => truth(&v),
            };
            if keep {
                out.push(node);
            }
        }
        Ok(out)
    }

    /// Aplica los pasos a `set`; devuelve los nodos y si estan en orden del documento.
    fn walk(&mut self, mut set: Vec<XNode>, mut sorted: bool, steps: &[Step]) -> Result<(Vec<XNode>, bool), Error> {
        for step in steps {
            let mut next = Vec::new();
            let one = set.len() == 1;
            for node in set {
                let mut found = self.axis(node, step)?;
                for p in &step.predicates {
                    found = self.filter(found, p)?;
                }
                next.append(&mut found);
                if next.len() > 4 << 20 {
                    return Err(Error::TooBig);
                }
            }
            if one {
                let reverse = matches!(step.axis, Axis::Ancestor | Axis::AncestorOrSelf | Axis::Preceding | Axis::PrecedingSibling);
                sorted = !reverse || next.len() < 2;
            } else {
                self.sort(&mut next)?;
                sorted = true;
            }
            set = next;
        }
        Ok((set, sorted))
    }

    /// Los nodos del eje de `step` que pasan su prueba, en el orden del eje.
    fn axis(&mut self, from: XNode, step: &Step) -> Result<Vec<XNode>, Error> {
        let doc = self.t.doc;
        let mut out = Vec::new();
        let parent = |n: NodeId| doc.get(n).and_then(|x| x.parent());
        // El nodo de arbol del que parten los ejes, y si se parte de un atributo suyo.
        let (at, attribute) = match from {
            XNode::Tree(n) => (n, false),
            XNode::Attr(el, _) => (el, true),
        };
        macro_rules! add {
            ($n:expr) => {{
                self.tick()?;
                let n = $n;
                if self.matches(n, step) {
                    out.push(n);
                }
            }};
        }
        match step.axis {
            Axis::Namespace => {}
            Axis::Itself => add!(from),
            Axis::Attribute => {
                if !attribute && let Some(e) = doc.element(at) {
                    for (i, a) in e.attributes.iter().enumerate() {
                        // Las declaraciones de espacios de nombres no son atributos.
                        if a.namespace.is_none_or(|ns| ns != *XMLNS_NAMESPACE) {
                            add!(XNode::Attr(at, i as u32));
                        }
                    }
                }
            }
            Axis::Child => {
                if !attribute {
                    for n in doc.children(at) {
                        add!(XNode::Tree(n));
                    }
                }
            }
            Axis::Descendant | Axis::DescendantOrSelf => {
                if step.axis == Axis::DescendantOrSelf {
                    add!(from);
                }
                if !attribute {
                    for n in doc.descendants(at) {
                        add!(XNode::Tree(n));
                    }
                }
            }
            Axis::Parent => {
                if attribute {
                    add!(XNode::Tree(at));
                } else if let Some(p) = parent(at) {
                    add!(XNode::Tree(p));
                }
            }
            Axis::Ancestor | Axis::AncestorOrSelf => {
                if step.axis == Axis::AncestorOrSelf {
                    add!(from);
                }
                let mut n = if attribute { Some(at) } else { parent(at) };
                while let Some(p) = n {
                    add!(XNode::Tree(p));
                    n = parent(p);
                }
            }
            Axis::FollowingSibling => {
                let mut n = if attribute { None } else { doc.get(at).and_then(|x| x.next_sibling()) };
                while let Some(s) = n {
                    add!(XNode::Tree(s));
                    n = doc.get(s).and_then(|x| x.next_sibling());
                }
            }
            Axis::PrecedingSibling => {
                let mut n = if attribute { None } else { doc.get(at).and_then(|x| x.prev_sibling()) };
                while let Some(s) = n {
                    add!(XNode::Tree(s));
                    n = doc.get(s).and_then(|x| x.prev_sibling());
                }
            }
            Axis::Following => {
                // Desde un atributo, tambien lo que hay dentro de su elemento.
                if attribute {
                    for n in doc.descendants(at) {
                        add!(XNode::Tree(n));
                    }
                }
                let mut up = Some(at);
                while let Some(u) = up {
                    let mut s = doc.get(u).and_then(|x| x.next_sibling());
                    while let Some(n) = s {
                        add!(XNode::Tree(n));
                        for d in doc.descendants(n) {
                            add!(XNode::Tree(d));
                        }
                        s = doc.get(n).and_then(|x| x.next_sibling());
                    }
                    up = parent(u);
                }
            }
            Axis::Preceding => {
                let mut up = Some(at);
                while let Some(u) = up {
                    let mut s = doc.get(u).and_then(|x| x.prev_sibling());
                    while let Some(n) = s {
                        let subtree: Vec<NodeId> = doc.descendants(n).collect();
                        for &d in subtree.iter().rev() {
                            add!(XNode::Tree(d));
                        }
                        add!(XNode::Tree(n));
                        s = doc.get(n).and_then(|x| x.prev_sibling());
                    }
                    up = parent(u);
                }
            }
        }
        Ok(out)
    }

    /// Espacio de nombres, prefijo y nombre local de un elemento o atributo.
    fn names(&self, n: XNode) -> Option<(Option<Cow<'a, str>>, Option<String>, Cow<'a, str>)> {
        let doc: &'a Document = self.t.doc;
        match n {
            XNode::Tree(n) => {
                let e = doc.element(n)?;
                let local = Cow::Owned(e.name.as_str().to_string());
                if let Some((ns, prefix)) = (self.t.foreign)(n) {
                    return Some((ns.map(Cow::Owned), prefix, local));
                }
                let ns = match e.namespace {
                    Namespace::Html => HTML_NS,
                    Namespace::Svg => SVG_NS,
                    Namespace::MathMl => MATHML_NS,
                    Namespace::Other => return Some((None, None, local)),
                };
                Some((Some(Cow::Borrowed(ns)), None, local))
            }
            XNode::Attr(el, i) => {
                let a = doc.element(el)?.attributes.get(i as usize)?;
                let ns = a.namespace.map(|ns| Cow::Owned(ns.as_str().to_string()));
                Some((ns, a.prefix.map(|p| p.as_str().to_string()), Cow::Owned(a.name.as_str().to_string())))
            }
        }
    }

    fn qualified(&self, n: XNode) -> String {
        if let XNode::Tree(t) = n
            && let Some(NodeData::ProcessingInstruction { target, .. }) = self.t.doc.get(t).map(|x| &x.data)
        {
            return target.to_string();
        }
        self.names(n).map_or_else(String::new, |(_, prefix, local)| prefix.map_or_else(|| local.to_string(), |p| format!("{p}:{local}")))
    }

    fn matches(&self, n: XNode, step: &Step) -> bool {
        let data = match n {
            XNode::Tree(t) => self.t.doc.get(t).map(|x| &x.data),
            XNode::Attr(..) => None,
        };
        // El tipo principal del eje: atributos en `attribute`, elementos en los demas.
        let principal = if step.axis == Axis::Attribute { matches!(n, XNode::Attr(..)) } else { matches!(data, Some(NodeData::Element(_))) };
        match &step.test {
            Test::Node => !matches!(data, Some(NodeData::DocumentFragment)),
            Test::Text => matches!(data, Some(NodeData::Text(_))),
            Test::Comment => matches!(data, Some(NodeData::Comment(_))),
            Test::Instruction(target) => matches!(data, Some(NodeData::ProcessingInstruction { target: t, .. }) if target.as_deref().is_none_or(|w| w == &**t)),
            Test::Any => principal,
            Test::Namespace(uri) => principal && self.names(n).is_some_and(|x| x.0.as_deref() == Some(uri)),
            Test::Name(uri, name) => {
                if !principal {
                    return false;
                }
                let Some((ns, _, local)) = self.names(n) else { return false };
                if let Some(uri) = uri {
                    return ns.as_deref() == Some(uri) && *local == **name;
                }
                // Sin prefijo: en HTML, los elementos HTML y sus atributos sin mayusculas.
                let html_element = |el: NodeId| {
                    self.t.doc.element(el).is_some_and(|e| e.namespace == Namespace::Html)
                        && (self.t.foreign)(el).is_none_or(|f| f.0.as_deref() == Some(HTML_NS))
                };
                match n {
                    XNode::Tree(el) if self.t.html && html_element(el) => *local == *name.to_ascii_lowercase(),
                    XNode::Tree(_) => ns.is_none() && *local == **name,
                    XNode::Attr(el, _) if self.t.html && html_element(el) => ns.is_none() && *local == *name.to_ascii_lowercase(),
                    XNode::Attr(..) => ns.is_none() && *local == **name,
                }
            }
        }
    }

    fn element_by_id(&mut self, id: &str) -> Result<Option<NodeId>, Error> {
        if self.ids.is_none() {
            let mut ids = HashMap::new();
            let doc = self.t.doc;
            let root = self.root.unwrap_or_else(|| doc.root());
            for n in std::iter::once(root).chain(doc.descendants(root)) {
                self.tick()?;
                if let Some(id) = doc.element(n).and_then(|e| e.id()) {
                    ids.entry(id.to_string()).or_insert(n);
                }
            }
            self.ids = Some(ids);
        }
        Ok(self.ids.as_ref().and_then(|m| m.get(id).copied()))
    }

    /// El primer nodo del argumento, o el de contexto si no hay argumento.
    fn subject(&mut self, args: &[Expr], c: Context) -> Result<Option<XNode>, Error> {
        match args.first() {
            Some(a) => {
                let (nodes, sorted) = self.eval_nodes(a, c)?;
                self.first(nodes, sorted)
            }
            None => Ok(Some(c.node)),
        }
    }

    /// `string(arg)`, o el valor del nodo de contexto.
    fn text(&mut self, args: &[Expr], c: Context) -> Result<String, Error> {
        match args.first() {
            Some(a) => self.eval_string(a, c),
            None => self.string_value(c.node),
        }
    }

    fn call(&mut self, f: Function, args: &[Expr], c: Context) -> Result<XValue, Error> {
        use Function as F;
        // Los que toman cadenas obligatorias las reciben ya convertidas.
        let strings = match f {
            F::StartsWith | F::Contains | F::SubstringBefore | F::SubstringAfter | F::Translate | F::Concat => {
                args.iter().map(|a| self.eval_string(a, c)).collect::<Result<Vec<_>, _>>()?
            }
            _ => Vec::new(),
        };
        let arg = |i: usize| strings.get(i).map_or("", String::as_str);
        Ok(match f {
            F::Last => XValue::Num(c.size as f64),
            F::Position => XValue::Num(c.position as f64),
            F::True => XValue::Bool(true),
            F::False => XValue::Bool(false),
            F::Count => XValue::Num(self.eval_nodes(&args[0], c)?.0.len() as f64),
            F::Id => {
                let v = self.eval(&args[0], c)?;
                let texts = match v {
                    XValue::Nodes(n, _) => self.strings(&n)?,
                    other => vec![self.string(other)?],
                };
                let mut found = Vec::new();
                for id in texts.iter().flat_map(|t| t.split_ascii_whitespace()) {
                    found.extend(self.element_by_id(id)?.map(XNode::Tree));
                }
                self.sort(&mut found)?;
                XValue::Nodes(found, true)
            }
            F::LocalName => XValue::Str(match self.subject(args, c)? {
                Some(n) => self.names(n).map_or_else(|| self.qualified(n), |x| x.2.to_string()),
                None => String::new(),
            }),
            F::NamespaceUri => XValue::Str(self.subject(args, c)?.and_then(|n| self.names(n)).and_then(|x| x.0).unwrap_or_default().into_owned()),
            F::Name => XValue::Str(self.subject(args, c)?.map(|n| self.qualified(n)).unwrap_or_default()),
            F::String => XValue::Str(self.text(args, c)?),
            F::Concat => {
                self.charge(strings.iter().map(String::len).sum())?;
                XValue::Str(strings.concat())
            }
            F::StartsWith => XValue::Bool(arg(0).starts_with(arg(1))),
            F::Contains => XValue::Bool(arg(0).contains(arg(1))),
            F::SubstringBefore => XValue::Str(arg(0).split_once(arg(1)).map_or("", |x| x.0).into()),
            F::SubstringAfter => XValue::Str(arg(0).split_once(arg(1)).map_or("", |x| x.1).into()),
            F::Translate => {
                let mut map: HashMap<char, Option<char>> = HashMap::new();
                let mut to = arg(2).chars();
                for from in arg(1).chars() {
                    let with = to.next();
                    map.entry(from).or_insert(with);
                }
                XValue::Str(arg(0).chars().filter_map(|ch| map.get(&ch).copied().unwrap_or(Some(ch))).collect())
            }
            F::Substring => {
                let s = self.eval_string(&args[0], c)?;
                let start = round(self.eval_number(&args[1], c)?);
                let end = match args.get(2) {
                    Some(n) => start + round(self.eval_number(n, c)?),
                    None => f64::INFINITY,
                };
                // Las posiciones cuentan desde 1; con `NaN` no entra ninguna.
                // Como Chrome, en unidades UTF-16.
                let mut at = 0;
                let inside = s.chars().filter(|ch| {
                    let position = f64::from(at + 1);
                    at += ch.len_utf16() as u32;
                    position >= start && position < end
                });
                XValue::Str(inside.collect())
            }
            F::StringLength => XValue::Num(self.text(args, c)?.encode_utf16().count() as f64),
            F::NormalizeSpace => XValue::Str(self.text(args, c)?.split([' ', '\t', '\r', '\n']).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")),
            F::Boolean => XValue::Bool(truth(&self.eval(&args[0], c)?)),
            F::Not => XValue::Bool(!truth(&self.eval(&args[0], c)?)),
            F::Lang => {
                let want = self.eval_string(&args[0], c)?.to_ascii_lowercase();
                let doc = self.t.doc;
                let start = match c.node {
                    XNode::Tree(n) | XNode::Attr(n, _) => n,
                };
                // El `xml:lang` mas cercano (el `lang` de HTML no cuenta, como en Chrome).
                let lang = std::iter::once(start).chain(doc.ancestors(start)).find_map(|n| {
                    doc.element(n)?.attributes.iter().find(|a| a.name == *"lang" && a.prefix.is_some_and(|p| p == *"xml")).map(|a| a.value.to_ascii_lowercase())
                });
                XValue::Bool(lang.is_some_and(|l| l == want || l.strip_prefix(&want).is_some_and(|r| r.starts_with('-'))))
            }
            F::Number => XValue::Num(match args.first() {
                Some(a) => self.eval_number(a, c)?,
                None => parse_number(&self.string_value(c.node)?),
            }),
            F::Sum => {
                let mut sum = 0.0;
                for n in self.eval_nodes(&args[0], c)?.0 {
                    sum += parse_number(&self.string_value(n)?);
                }
                XValue::Num(sum)
            }
            F::Floor => XValue::Num(self.eval_number(&args[0], c)?.floor()),
            F::Ceiling => XValue::Num(self.eval_number(&args[0], c)?.ceil()),
            F::Round => XValue::Num(round(self.eval_number(&args[0], c)?)),
        })
    }
}

/// `boolean()`.
pub(crate) fn truth(v: &XValue) -> bool {
    match v {
        XValue::Bool(b) => *b,
        XValue::Num(n) => *n != 0.0 && !n.is_nan(),
        XValue::Str(s) => !s.is_empty(),
        XValue::Nodes(n, _) => !n.is_empty(),
    }
}

fn relation(op: Op, a: f64, b: f64) -> bool {
    match op {
        Op::Eq => a == b,
        Op::Ne => a != b,
        Op::Lt => a < b,
        Op::Le => a <= b,
        Op::Gt => a > b,
        _ => a >= b,
    }
}

fn numbers_or_bools(op: Op, a: bool, b: bool) -> bool {
    relation(op, f64::from(u8::from(a)), f64::from(u8::from(b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_print_like_chrome() {
        for (n, s) in [
            (1e6, "1.00000e+6"),
            (999999.0, "999999"),
            (1234567.0, "1.23457e+6"),
            (999999.5, "1.00000e+6"),
            (1e-7, "1.00000e-7"),
            (0.00000123456789, "0.00000123457"),
            (100.0, "100"),
            (100.25, "100.25"),
            (-1e6, "-1.00000e+6"),
            (123456.5, "123457"),
            (-0.5, "-0.5"),
            (1.0 / 3.0, "0.333333"),
            (-0.0, "0"),
            (f64::INFINITY, "Infinity"),
            (f64::NAN, "NaN"),
            (1.5e21, "1.50000e+21"),
        ] {
            assert_eq!(format_number(n), s, "{n}");
        }
    }
}
