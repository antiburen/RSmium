//! Las hojas y sus reglas vistas por los scripts: `CSSStyleSheet`, las clases de cada regla,
//! `CSSRuleList` y `MediaList`.
//!
//! Las hojas las guarda el integrador (o `shadow.rs`, las construidas). Un objeto de regla no
//! copia la regla: recuerda donde esta (hoja y camino de indices) y, al quitarla, se queda con
//! una copia, como en Chrome: el objeto sigue sirviendo y ya no pertenece a ninguna hoja. Las
//! listas son vivas y cada regla tiene un solo objeto.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::exc::dom_err;
use crate::obj::ObjData;
use crate::style::{StyleData, style_object};
use rsm_css::{CssError, CssRule, Keyframe, MediaList, ParseOptions, RuleContext, StyleSheet};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::cell::RefCell;
use std::rc::Rc;

/// Hoja tal como la ven los scripts.
#[doc(hidden)] // interno de rsm-webapi
pub struct SheetRec {
    source: Source,
    /// Lo ultimo visto: lo que sigue mostrando una hoja que ya no esta en el documento.
    last: RefCell<Option<Rc<StyleSheet>>>,
}

enum Source {
    /// Hoja del documento o construida, por su identificador.
    Id(u64),
    /// Hoja de una regla `@import`.
    Import(Rc<RuleNode>),
}

/// Una regla (o un fotograma) y donde esta.
#[doc(hidden)] // interno de rsm-webapi
pub struct RuleNode {
    sheet: Rc<SheetRec>,
    place: RefCell<Place>,
}

enum Place {
    /// `index` en las reglas (o fotogramas) del padre, o de la hoja si no tiene.
    At { parent: Option<Rc<RuleNode>>, index: usize },
    /// Quitada de donde estaba: se queda con su copia.
    Removed(Box<Item>),
}

#[derive(Clone)]
enum Item {
    Rule(CssRule),
    Frame(Keyframe),
}

/// Lo que hay en el sitio de una regla.
#[derive(Clone, Copy)]
pub(crate) enum ItemRef<'a> {
    Rule(&'a CssRule),
    Frame(&'a Keyframe),
}

pub(crate) enum ItemMut<'a> {
    Rule(&'a mut CssRule),
    Frame(&'a mut Keyframe),
}

impl Item {
    fn view(&self) -> ItemRef<'_> {
        match self {
            Self::Rule(r) => ItemRef::Rule(r),
            Self::Frame(f) => ItemRef::Frame(f),
        }
    }
    fn view_mut(&mut self) -> ItemMut<'_> {
        match self {
            Self::Rule(r) => ItemMut::Rule(r),
            Self::Frame(f) => ItemMut::Frame(f),
        }
    }
}

/// La regla del camino `path` a partir de `root`. La profundidad esta acotada al leer las hojas.
fn follow<'a>(root: ItemRef<'a>, path: &[usize]) -> Option<ItemRef<'a>> {
    let Some((&i, rest)) = path.split_first() else { return Some(root) };
    match root {
        ItemRef::Rule(CssRule::Keyframes(k)) => follow(ItemRef::Frame(k.frames.get(i)?), rest),
        ItemRef::Rule(r) => follow(ItemRef::Rule(r.child_rules().get(i)?), rest),
        ItemRef::Frame(_) => None,
    }
}

fn follow_mut<'a>(root: ItemMut<'a>, path: &[usize]) -> Option<ItemMut<'a>> {
    let Some((&i, rest)) = path.split_first() else { return Some(root) };
    match root {
        ItemMut::Rule(CssRule::Keyframes(k)) => follow_mut(ItemMut::Frame(Rc::make_mut(k).frames.get_mut(i)?), rest),
        ItemMut::Rule(r) => follow_mut(ItemMut::Rule(r.child_rules_mut()?.get_mut(i)?), rest),
        ItemMut::Frame(_) => None,
    }
}

impl SheetRec {
    pub(crate) fn by_id(id: u64) -> Rc<SheetRec> {
        Rc::new(SheetRec { source: Source::Id(id), last: RefCell::new(None) })
    }

    pub(crate) fn id(&self) -> Option<u64> {
        match self.source {
            Source::Id(id) => Some(id),
            Source::Import(_) => None,
        }
    }

    pub(crate) fn read<R>(&self, cx: &Cx, f: impl FnOnce(&StyleSheet) -> R) -> Option<R> {
        let (mut f, mut out) = (Some(f), None);
        self.read_with(cx, &mut |s| out = f.take().map(|f| f(s)));
        out
    }

    pub(crate) fn write<R>(&self, cx: &Cx, f: impl FnOnce(&mut StyleSheet) -> R) -> Option<R> {
        let (mut f, mut out) = (Some(f), None);
        self.write_with(cx, &mut |s| out = f.take().map(|f| f(s)));
        out
    }

    // Sin genericos: las hojas de `@import` se alcanzan a traves de su regla, que esta en otra
    // hoja, y con genericos la instanciacion no acabaria.
    fn read_with(&self, cx: &Cx, f: &mut dyn FnMut(&StyleSheet)) {
        match &self.source {
            Source::Id(id) => match crate::shadow::style_sheet(cx, *id) {
                Some(s) => {
                    f(&s);
                    *self.last.borrow_mut() = Some(s);
                }
                None => {
                    let last = self.last.borrow().clone();
                    if let Some(s) = last {
                        f(&s);
                    }
                }
            },
            Source::Import(node) => node.read_with(cx, &mut |i| {
                if let ItemRef::Rule(CssRule::Import(imp)) = i
                    && let Some(s) = &imp.sheet
                {
                    f(s);
                }
            }),
        }
    }

    fn write_with(&self, cx: &Cx, f: &mut dyn FnMut(&mut StyleSheet)) {
        match &self.source {
            Source::Id(id) => {
                // Sin la copia propia, el integrador modifica la hoja en su sitio.
                let held = self.last.borrow_mut().take();
                if crate::shadow::modify_style_sheet(cx, *id, f) {
                    let now = crate::shadow::style_sheet(cx, *id);
                    *self.last.borrow_mut() = now;
                } else if let Some(mut rc) = held {
                    f(Rc::make_mut(&mut rc));
                    *self.last.borrow_mut() = Some(rc);
                }
            }
            Source::Import(node) => node.write_with(cx, &mut |i| {
                if let ItemMut::Rule(CssRule::Import(imp)) = i
                    && let Some(s) = &mut imp.sheet
                {
                    f(Rc::make_mut(s));
                }
            }),
        }
    }
}

impl RuleNode {
    fn at(sheet: Rc<SheetRec>, parent: Option<Rc<RuleNode>>, index: usize) -> Rc<RuleNode> {
        Rc::new(RuleNode { sheet, place: RefCell::new(Place::At { parent, index }) })
    }

    fn parent(&self) -> Option<Rc<RuleNode>> {
        match &*self.place.borrow() {
            Place::At { parent, .. } => parent.clone(),
            Place::Removed(_) => None,
        }
    }

    fn index(&self) -> Option<usize> {
        match &*self.place.borrow() {
            Place::At { index, .. } => Some(*index),
            Place::Removed(_) => None,
        }
    }

    fn shift(&self, from: usize, delta: isize) {
        if let Place::At { index, .. } = &mut *self.place.borrow_mut()
            && *index >= from
        {
            *index = index.saturating_add_signed(delta);
        }
    }

    /// El antepasado quitado (o ella misma), y el camino desde el; sin ninguno, el camino desde
    /// la hoja.
    fn locate(self: &Rc<Self>) -> (Option<Rc<RuleNode>>, Vec<usize>) {
        let mut path = Vec::new();
        let mut node = self.clone();
        loop {
            let Some(index) = node.index() else {
                path.reverse();
                return (Some(node), path);
            };
            path.push(index);
            match node.parent() {
                Some(p) => node = p,
                None => {
                    path.reverse();
                    return (None, path);
                }
            }
        }
    }

    /// Cuantas reglas hay desde la hoja hasta ella (incluida).
    fn depth(self: &Rc<Self>) -> usize {
        std::iter::successors(Some(self.clone()), |n| n.parent()).count()
    }

    /// Las opciones con las que se leyo su hoja.
    pub(crate) fn options(&self, cx: &Cx) -> ParseOptions {
        self.sheet.read(cx, |s| s.options.clone()).unwrap_or_default()
    }

    /// Sigue perteneciendo a una hoja.
    fn attached(self: &Rc<Self>) -> bool {
        self.locate().0.is_none()
    }

    pub(crate) fn read<R>(self: &Rc<Self>, cx: &Cx, f: impl FnOnce(ItemRef<'_>) -> R) -> Option<R> {
        let (mut f, mut out) = (Some(f), None);
        self.read_with(cx, &mut |i| out = f.take().map(|f| f(i)));
        out
    }

    pub(crate) fn write<R>(self: &Rc<Self>, cx: &Cx, f: impl FnOnce(ItemMut<'_>) -> R) -> Option<R> {
        let (mut f, mut out) = (Some(f), None);
        self.write_with(cx, &mut |i| out = f.take().map(|f| f(i)));
        out
    }

    fn read_with(self: &Rc<Self>, cx: &Cx, f: &mut dyn FnMut(ItemRef<'_>)) {
        let (removed, path) = self.locate();
        match removed {
            Some(root) => {
                if let Place::Removed(item) = &*root.place.borrow()
                    && let Some(i) = follow(item.view(), &path)
                {
                    f(i);
                }
            }
            None => {
                let Some((&first, rest)) = path.split_first() else { return };
                self.sheet.read_with(cx, &mut |s| {
                    if let Some(i) = s.rules.get(first).and_then(|r| follow(ItemRef::Rule(r), rest)) {
                        f(i);
                    }
                });
            }
        }
    }

    fn write_with(self: &Rc<Self>, cx: &Cx, f: &mut dyn FnMut(ItemMut<'_>)) {
        let (removed, path) = self.locate();
        match removed {
            Some(root) => {
                if let Place::Removed(item) = &mut *root.place.borrow_mut()
                    && let Some(i) = follow_mut(item.view_mut(), &path)
                {
                    f(i);
                }
            }
            None => {
                let Some((&first, rest)) = path.split_first() else { return };
                self.sheet.write_with(cx, &mut |s| {
                    if let Some(i) = s.rules.get_mut(first).and_then(|r| follow_mut(ItemMut::Rule(r), rest)) {
                        f(i);
                    }
                });
            }
        }
    }

    /// Copia de lo que hay ahora, para quedarsela al quitarla.
    fn snapshot(self: &Rc<Self>, cx: &Cx) -> Option<Item> {
        self.read(cx, |i| match i {
            ItemRef::Rule(r) => Item::Rule(r.clone()),
            ItemRef::Frame(f) => Item::Frame(f.clone()),
        })
    }

    fn remove(&self, item: Option<Item>) {
        if let Some(item) = item {
            *self.place.borrow_mut() = Place::Removed(Box::new(item));
        }
    }

    /// Como se lee lo que se escriba dentro de ella: anidado en la regla de estilo que la
    /// contiene (o que es), en su `@scope`, o sin nada de eso.
    fn context_inside(self: &Rc<Self>, cx: &Cx) -> Inside {
        let mut node = Some(self.clone());
        let mut direct = true;
        while let Some(n) = node {
            let found = n.read(cx, |i| match i {
                ItemRef::Rule(CssRule::Style(s)) => Some(Inside::Style(s.selectors.clone())),
                ItemRef::Rule(CssRule::Scope(_)) => Some(Inside::Scope { direct }),
                _ => None,
            });
            if let Some(Some(inside)) = found {
                return inside;
            }
            direct = false;
            node = n.parent();
        }
        Inside::Group
    }
}

/// [`RuleContext`] con sus selectores.
enum Inside {
    Group,
    Style(rsm_css::SelectorList),
    Scope { direct: bool },
}

impl Inside {
    fn context(&self) -> RuleContext<'_> {
        match self {
            Self::Group => RuleContext::Group,
            Self::Style(s) => RuleContext::Nested(s),
            Self::Scope { direct } => RuleContext::Scope { direct: *direct },
        }
    }
}

// ---- envoltorios ----

pub(crate) fn rule_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<Rc<RuleNode>> {
    let d = cx.obj_data(rt, v)?;
    cx.s.borrow().objs.get(d)?.area::<Rc<RuleNode>>().cloned()
}

fn this_rule(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<Rc<RuleNode>> {
    match rule_of(cx, rt, call.this) {
        Some(r) => Ok(r),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

/// Lee la regla de `this` con `f`; `default` si ya no se puede.
fn of_rule<R>(cx: &Cx, rt: &mut Runtime, call: &CallInfo, default: R, f: impl FnOnce(&CssRule) -> Option<R>) -> Res<R> {
    let node = this_rule(cx, rt, call)?;
    let r = node.read(cx, |i| match i {
        ItemRef::Rule(r) => f(r),
        ItemRef::Frame(_) => None,
    });
    Ok(r.flatten().unwrap_or(default))
}

fn class_of(item: ItemRef<'_>) -> (&'static str, u16) {
    let ItemRef::Rule(r) = item else { return ("CSSKeyframeRule", 8) };
    match r {
        CssRule::Style(_) => ("CSSStyleRule", 1),
        CssRule::NestedDeclarations(_) => ("CSSNestedDeclarations", 0),
        CssRule::Media { .. } => ("CSSMediaRule", 4),
        CssRule::Supports { .. } => ("CSSSupportsRule", 12),
        CssRule::Container { .. } => ("CSSContainerRule", 0),
        CssRule::Scope(_) => ("CSSScopeRule", 0),
        CssRule::StartingStyle { .. } => ("CSSStartingStyleRule", 0),
        CssRule::Layer { .. } => ("CSSLayerBlockRule", 0),
        CssRule::LayerStatement(_) => ("CSSLayerStatementRule", 0),
        CssRule::Import(_) => ("CSSImportRule", 3),
        CssRule::Namespace { .. } => ("CSSNamespaceRule", 10),
        CssRule::FontFace(_) => ("CSSFontFaceRule", 5),
        CssRule::Property(_) => ("CSSPropertyRule", 0),
        CssRule::Keyframes(_) => ("CSSKeyframesRule", 7),
        // `@page` no tiene efecto (no se imprime): una regla sin mas.
        CssRule::Page { .. } => ("CSSRule", 6),
        CssRule::Unknown { .. } => ("CSSRule", 0),
    }
}

/// Las reglas desconocidas no aparecen en el CSSOM.
fn shown(r: &CssRule) -> bool {
    !matches!(r, CssRule::Unknown { .. })
}

/// Objeto nuevo de la regla en `node`.
fn wrap_rule(cx: &Cx, rt: &mut Runtime, node: Rc<RuleNode>, sheet: Value, parent: Value) -> Res<Value> {
    let (class, _) = node.read(cx, class_of).unwrap_or(("CSSRule", 0));
    let c = cx.c().get(class);
    let v = cx.new_obj(rt, c, ObjData::area_new(node))?;
    cx.slot_set(rt, v, "sheet", sheet)?;
    cx.slot_set(rt, v, "parent", parent)?;
    if class == "CSSKeyframesRule" {
        // `regla[i]`: sus fotogramas se ven tambien en ella.
        rule_list(cx, rt, v)?;
    }
    Ok(v)
}

/// Cuantos hijos (reglas o fotogramas) hay en `node` y cuales se ven.
fn children(cx: &Cx, node: &Rc<RuleNode>) -> Vec<usize> {
    node.read(cx, |i| match i {
        ItemRef::Rule(CssRule::Keyframes(k)) => (0..k.frames.len()).collect(),
        ItemRef::Rule(r) => r.child_rules().iter().enumerate().filter(|(_, r)| shown(r)).map(|(i, _)| i).collect(),
        ItemRef::Frame(_) => Vec::new(),
    })
    .unwrap_or_default()
}

/// La hoja, la regla (si no es la propia hoja), el objeto de la hoja y el de la regla.
type Owner = (Rc<SheetRec>, Option<Rc<RuleNode>>, Value, Value);

/// La hoja de `this` (hoja) o la suya (regla), y sus objetos para los hijos nuevos.
fn owner_context(cx: &Cx, rt: &mut Runtime, owner: Value) -> Res<Owner> {
    if let Some(rec) = sheet_rec(cx, rt, owner) {
        return Ok((rec, None, owner, Value::NULL));
    }
    match rule_of(cx, rt, owner) {
        Some(node) => {
            let sheet = cx.slot_get(rt, owner, "sheet")?;
            Ok((node.sheet.clone(), Some(node), sheet, owner))
        }
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

/// Indices reales (en `rules`) de las reglas visibles de `owner`.
fn visible(cx: &Cx, sheet: &SheetRec, node: Option<&Rc<RuleNode>>) -> Vec<usize> {
    match node {
        Some(n) => children(cx, n),
        None => sheet.read(cx, |s| s.rules.iter().enumerate().filter(|(_, r)| shown(r)).map(|(i, _)| i).collect()).unwrap_or_default(),
    }
}

/// Crea los objetos de todos los hijos de `owner` y los pone en el array `a`.
fn fill(cx: &Cx, rt: &mut Runtime, owner: Value, list: Value, a: Value) -> Res<()> {
    let (sheet, node, sheet_v, parent_v) = owner_context(cx, rt, owner)?;
    for (k, real) in visible(cx, &sheet, node.as_ref()).into_iter().enumerate() {
        let child = RuleNode::at(sheet.clone(), node.clone(), real);
        let v = wrap_rule(cx, rt, child, sheet_v, parent_v)?;
        rt.define_property(a, &(k as u32).to_string(), v, true).map_err(|e| cx.jerr(e))?;
        mirror(cx, rt, owner, list, k as u32, v)?;
    }
    Ok(())
}

/// `lista[i]` (y `regla[i]` en `@keyframes`).
fn mirror(cx: &Cx, rt: &mut Runtime, owner: Value, list: Value, i: u32, v: Value) -> Res<()> {
    rt.define_property(list, &i.to_string(), v, true).map_err(|e| cx.jerr(e))?;
    if is_keyframes(cx, rt, owner) {
        rt.define_property(owner, &i.to_string(), v, true).map_err(|e| cx.jerr(e))?;
    }
    Ok(())
}

fn is_keyframes(cx: &Cx, rt: &Runtime, v: Value) -> bool {
    rule_of(cx, rt, v).is_some_and(|n| n.read(cx, |i| matches!(i, ItemRef::Rule(CssRule::Keyframes(_)))) == Some(true))
}

/// La `CSSRuleList` viva de una hoja o de una regla: siempre el mismo objeto.
fn rule_list(cx: &Cx, rt: &mut Runtime, owner: Value) -> Res<Value> {
    let cached = cx.slot_get(rt, owner, "cssRules")?;
    if cached.is_object() {
        return Ok(cached);
    }
    let a = array(rt, &[])?;
    let c = cx.c().get("CSSRuleList");
    let list = cx.new_obj(rt, c, ObjData::Plain)?;
    cx.slot_set(rt, list, "a", a)?;
    cx.slot_set(rt, owner, "cssRules", list)?;
    fill(cx, rt, owner, list, a)?;
    Ok(list)
}

/// La lista de `owner`, si ya se pidio: la lista y su array.
fn cached_list(cx: &Cx, rt: &mut Runtime, owner: Value) -> Res<Option<(Value, Value)>> {
    let list = cx.slot_get(rt, owner, "cssRules")?;
    if !list.is_object() {
        return Ok(None);
    }
    let a = cx.slot_get(rt, list, "a")?;
    Ok(Some((list, a)))
}

fn list_size(cx: &Cx, rt: &mut Runtime, a: Value) -> Res<usize> {
    Ok(get(cx, rt, a, "length")?.as_number().unwrap_or(0.0) as usize)
}

/// Los objetos de la lista a partir de `from`.
fn items(cx: &Cx, rt: &mut Runtime, a: Value, from: usize) -> Res<Vec<Value>> {
    (from..list_size(cx, rt, a)?).map(|i| rt.get_index(a, i as u32).map_err(|e| cx.jerr(e))).collect()
}

/// Pone `v` en la posicion `i` del array y de la lista.
fn put(cx: &Cx, rt: &mut Runtime, owner: Value, (list, a): (Value, Value), i: usize, v: Value) -> Res<()> {
    rt.define_property(a, &(i as u32).to_string(), v, true).map_err(|e| cx.jerr(e))?;
    mirror(cx, rt, owner, list, i as u32, v)
}

/// Acorta de `old` a `new` elementos.
fn truncate(cx: &Cx, rt: &mut Runtime, owner: Value, (list, a): (Value, Value), new: usize, old: usize) -> Res<()> {
    rt.set_property(a, "length", Value::number(new as f64)).map_err(|e| cx.jerr(e))?;
    let owners = [Some(list), is_keyframes(cx, rt, owner).then_some(owner)];
    for o in owners.into_iter().flatten() {
        for i in new..old {
            rt.delete_property(o, &i.to_string()).map_err(|e| cx.jerr(e))?;
        }
    }
    Ok(())
}

/// Tras insertar la regla en el indice real `real`, posicion visible `at`, pone su objeto en la
/// lista y corre los indices de las siguientes. Anadir al final (lo habitual) no toca las demas.
fn inserted(cx: &Cx, rt: &mut Runtime, owner: Value, at: usize, real: usize) -> Res<()> {
    let Some(lists) = cached_list(cx, rt, owner)? else { return Ok(()) };
    let (sheet, node, sheet_v, parent_v) = owner_context(cx, rt, owner)?;
    let at = at.min(list_size(cx, rt, lists.1)?);
    let tail = items(cx, rt, lists.1, at)?;
    for v in &tail {
        if let Some(n) = rule_of(cx, rt, *v) {
            n.shift(real, 1);
        }
    }
    let v = wrap_rule(cx, rt, RuleNode::at(sheet, node, real), sheet_v, parent_v)?;
    for (k, v) in std::iter::once(v).chain(tail).enumerate() {
        put(cx, rt, owner, lists, at + k, v)?;
    }
    Ok(())
}

/// Antes de quitar la regla de la posicion visible `at` (indice real `real`): su objeto se queda
/// con la copia y los siguientes se corren.
fn removing(cx: &Cx, rt: &mut Runtime, owner: Value, at: usize, real: usize) -> Res<()> {
    let Some(lists) = cached_list(cx, rt, owner)? else { return Ok(()) };
    let mut tail = items(cx, rt, lists.1, at)?;
    if tail.is_empty() {
        return Ok(());
    }
    let old = at + tail.len();
    if let Some(n) = rule_of(cx, rt, tail.remove(0)) {
        let copy = n.snapshot(cx);
        n.remove(copy);
    }
    for (k, v) in tail.into_iter().enumerate() {
        if let Some(n) = rule_of(cx, rt, v) {
            n.shift(real + 1, -1);
        }
        put(cx, rt, owner, lists, at + k, v)?;
    }
    truncate(cx, rt, owner, lists, old - 1, old)
}

/// Todas las reglas de la hoja dejan de estar (antes de sustituir su contenido).
pub(crate) fn detach_all(cx: &Cx, rt: &mut Runtime, sheet: Value) -> Res<()> {
    let Some(lists) = cached_list(cx, rt, sheet)? else { return Ok(()) };
    let all = items(cx, rt, lists.1, 0)?;
    for v in &all {
        if let Some(n) = rule_of(cx, rt, *v) {
            let copy = n.snapshot(cx);
            n.remove(copy);
        }
    }
    truncate(cx, rt, sheet, lists, 0, all.len())
}

/// Vuelve a llenar la lista de la hoja (tras sustituir su contenido).
pub(crate) fn refill(cx: &Cx, rt: &mut Runtime, sheet: Value) -> Res<()> {
    if let Some((list, a)) = cached_list(cx, rt, sheet)? {
        fill(cx, rt, sheet, list, a)?;
    }
    Ok(())
}

// ---- insertRule / deleteRule ----

fn css_error(cx: &Cx, rt: &mut Runtime, e: CssError, text: &str) -> Value {
    match e {
        CssError::IndexSize => dom_err(cx, rt, "IndexSizeError", "The index provided is larger than the number of rules."),
        CssError::Hierarchy => dom_err(cx, rt, "HierarchyRequestError", &format!("The rule '{text}' may not be inserted here.")),
        CssError::State => dom_err(cx, rt, "InvalidStateError", "Failed to insert the rule."),
        CssError::Syntax => dom_err(cx, rt, "SyntaxError", &format!("Failed to parse the rule '{text}'.")),
    }
}

/// `insertRule` de una hoja o de una regla de grupo.
fn insert_rule(cx: &Cx, rt: &mut Runtime, owner: Value, text: &str, index: usize) -> HostResult {
    let (sheet, node, ..) = owner_context(cx, rt, owner)?;
    let seen = visible(cx, &sheet, node.as_ref());
    if index > seen.len() {
        return Err(css_error(cx, rt, CssError::IndexSize, text));
    }
    let constructed = sheet.id().is_some_and(|id| id & crate::shadow::CONSTRUCTED != 0);
    let res: Result<usize, CssError> = match &node {
        None => {
            let real = match seen.get(index) {
                Some(r) => *r,
                None => sheet.read(cx, |s| s.rules.len()).unwrap_or(0),
            };
            sheet
                .write(cx, |s| {
                    let rule = s.parse_rule(text, RuleContext::Sheet, 0)?;
                    if constructed && matches!(rule, CssRule::Import(_)) {
                        return Err(CssError::Syntax);
                    }
                    s.insert(rule, real)
                })
                .unwrap_or(Err(CssError::State))
        }
        // Las reglas anidadas no pasan de lo que admite el analisis: recorrerlas es recursivo.
        Some(n) if n.depth() >= rsm_css::limits::MAX_RULE_DEPTH => Err(CssError::Hierarchy),
        Some(n) => {
            let inside = n.context_inside(cx);
            let depth = n.depth();
            let rule = sheet.read(cx, |s| s.parse_rule(text, inside.context(), depth)).unwrap_or(Err(CssError::State));
            match rule {
                Ok(rule) => {
                    let end = n.read(cx, |i| match i {
                        ItemRef::Rule(r) => r.child_rules().len(),
                        ItemRef::Frame(_) => 0,
                    });
                    let real = seen.get(index).copied().or(end).unwrap_or(0);
                    let done = n.write(cx, |i| match i {
                        ItemMut::Rule(r) => r.child_rules_mut().map(|c| c.insert(real.min(c.len()), rule)),
                        ItemMut::Frame(_) => None,
                    });
                    done.flatten().map(|()| real).ok_or(CssError::State)
                }
                Err(e) => Err(e),
            }
        }
    };
    match res {
        Ok(real) => {
            inserted(cx, rt, owner, index, real)?;
            num(index as f64)
        }
        Err(e) => Err(css_error(cx, rt, e, text)),
    }
}

/// `deleteRule` de una hoja o de una regla de grupo.
fn delete_rule(cx: &Cx, rt: &mut Runtime, owner: Value, index: usize) -> HostResult {
    let (sheet, node, ..) = owner_context(cx, rt, owner)?;
    let Some(&real) = visible(cx, &sheet, node.as_ref()).get(index) else {
        return Err(css_error(cx, rt, CssError::IndexSize, ""));
    };
    if node.is_none()
        && let Some(Err(e)) = sheet.read(cx, |s| s.check_delete(real))
    {
        return Err(css_error(cx, rt, e, ""));
    }
    removing(cx, rt, owner, index, real)?;
    let Some(node) = &node else {
        sheet.write(cx, |s| s.delete_rule(real));
        return UNDEF;
    };
    node.write(cx, |i| match i {
        ItemMut::Rule(CssRule::Keyframes(k)) => {
            let frames = &mut Rc::make_mut(k).frames;
            if real < frames.len() {
                frames.remove(real);
            }
        }
        ItemMut::Rule(r) => {
            if let Some(children) = r.child_rules_mut().filter(|c| real < c.len()) {
                children.remove(real);
            }
        }
        ItemMut::Frame(_) => {}
    });
    UNDEF
}

/// `appendRule` de `@keyframes`: lo que no sea un fotograma se ignora.
fn append_frame(cx: &Cx, rt: &mut Runtime, owner: Value, text: &str) -> HostResult {
    let node = match rule_of(cx, rt, owner) {
        Some(n) => n,
        None => return Err(cx.type_error(rt, "Illegal invocation")),
    };
    let Some(frame) = Keyframe::parse(text, &node.options(cx)) else { return UNDEF };
    let added = node.write(cx, |i| match i {
        ItemMut::Rule(CssRule::Keyframes(k)) => {
            let k = Rc::make_mut(k);
            k.frames.push(frame);
            Some(k.frames.len() - 1)
        }
        _ => None,
    });
    if let Some(real) = added.flatten() {
        inserted(cx, rt, owner, real, real)?;
    }
    UNDEF
}

/// El ultimo fotograma con exactamente esas posiciones.
fn find_frame(cx: &Cx, node: &Rc<RuleNode>, key: &str) -> Option<usize> {
    let key = rsm_css::parse_keyframe_selector(key)?;
    node.read(cx, |i| match i {
        ItemRef::Rule(CssRule::Keyframes(k)) => k.frames.iter().rposition(|f| f.offsets == key),
        _ => None,
    })
    .flatten()
}

// ---- hojas ----

#[doc(hidden)] // interno de rsm-webapi
pub struct SheetData {
    pub(crate) rec: Rc<SheetRec>,
    pub href: Option<String>,
    pub title: Option<String>,
}

pub(crate) fn sheet_rec(cx: &Cx, rt: &Runtime, v: Value) -> Option<Rc<SheetRec>> {
    let d = cx.obj_data(rt, v)?;
    cx.s.borrow().objs.get(d)?.area::<SheetData>().map(|s| s.rec.clone())
}

/// Identificador de la hoja de `v`, si es una hoja del documento o construida.
pub fn sheet_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    sheet_rec(cx, rt, v)?.id()
}

pub(crate) fn this_sheet(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<Rc<SheetRec>> {
    match sheet_rec(cx, rt, call.this) {
        Some(s) => Ok(s),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

fn sheet_field(cx: &Cx, rt: &Runtime, v: Value, f: impl FnOnce(&SheetData) -> Option<String>) -> Option<String> {
    let d = cx.obj_data(rt, v)?;
    cx.s.borrow().objs.get(d)?.area::<SheetData>().and_then(f)
}

fn sheet_object(cx: &Cx, rt: &mut Runtime, info: &rsm_webapi_host::host::SheetInfo) -> HostResult {
    let g = rt.global_object();
    let cache = cx.slot_obj(rt, g, "sheets")?;
    let key = info.id.to_string();
    let v = get(cx, rt, cache, &key)?;
    if v.is_object() {
        return Ok(v);
    }
    let rec = SheetRec::by_id(info.id);
    // Lo que seguira mostrando si la quitan.
    rec.read(cx, |_| ());
    let c = cx.c().get("CSSStyleSheet");
    let v = cx.new_obj(rt, c, ObjData::area_new(SheetData { rec, href: info.href.clone(), title: info.title.clone() }))?;
    if let Some(o) = info.owner {
        let w = cx.wrap(rt, o)?;
        cx.slot_set(rt, v, "owner", w)?;
    }
    define(cx, rt, cache, &key, v)?;
    Ok(v)
}

/// La hoja de un `@import` cargado.
fn imported_sheet(cx: &Cx, rt: &mut Runtime, rule: Value) -> HostResult {
    let cached = cx.slot_get(rt, rule, "styleSheet")?;
    if cached.is_object() {
        return Ok(cached);
    }
    let Some(node) = rule_of(cx, rt, rule) else { return Err(cx.type_error(rt, "Illegal invocation")) };
    let href = node.read(cx, |i| match i {
        ItemRef::Rule(CssRule::Import(imp)) if imp.sheet.is_some() => Some(imp.url.url.to_string()),
        _ => None,
    });
    let Some(Some(href)) = href else { return Ok(Value::NULL) };
    let rec = Rc::new(SheetRec { source: Source::Import(node), last: RefCell::new(None) });
    let c = cx.c().get("CSSStyleSheet");
    let v = cx.new_obj(rt, c, ObjData::area_new(SheetData { rec, href: Some(href), title: None }))?;
    cx.slot_set(rt, v, "ownerRule", rule)?;
    let parent = cx.slot_get(rt, rule, "sheet")?;
    cx.slot_set(rt, v, "parentSheet", parent)?;
    cx.slot_set(rt, rule, "styleSheet", v)?;
    Ok(v)
}

pub fn style_sheets(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = crate::node::this_node(cx, rt, call)?;
    if doc != cx.doc().root() {
        return array(rt, &[]);
    }
    let mut infos = cx.with_host(|h, d| h.style_sheets(d));
    // Las hojas de los arboles de sombra no son del documento (CSSOM).
    infos.retain(|i| i.owner.is_none_or(|o| cx.doc().containing_shadow_root(o).is_none()));
    let mut all = Vec::new();
    for i in &infos {
        all.push(sheet_object(cx, rt, i)?);
    }
    let a = array(rt, &all)?;
    let c = cx.c().get("StyleSheetList");
    let l = cx.new_obj(rt, c, ObjData::Plain)?;
    for (i, v) in all.iter().enumerate() {
        rt.define_property(l, &(i as u32).to_string(), *v, true).map_err(|e| cx.jerr(e))?;
    }
    cx.slot_set(rt, l, "a", a)?;
    Ok(l)
}

/// `sheet` de `<style>` y `<link>`.
pub fn sheet_owner_mixin(c: Cls) -> Cls {
    c.getter("sheet", |cx, rt, call| {
        let n = crate::element::this_element(cx, rt, call)?;
        let infos = cx.with_host(|h, d| h.style_sheets(d));
        match infos.iter().find(|i| i.owner == Some(n)) {
            Some(i) => sheet_object(cx, rt, i),
            None => Ok(Value::NULL),
        }
    })
}

// ---- MediaList ----

/// De donde es una `MediaList`.
#[doc(hidden)] // interno de rsm-webapi
pub enum MediaOf {
    Sheet(Rc<SheetRec>),
    /// `@media` o `@import`.
    Rule(Rc<RuleNode>),
}

fn media_text(cx: &Cx, of: &MediaOf) -> String {
    let text = match of {
        MediaOf::Sheet(s) => s.read(cx, |s| s.media.text.clone()),
        MediaOf::Rule(r) => r
            .read(cx, |i| match i {
                ItemRef::Rule(CssRule::Media { media, .. }) => Some(media.text.clone()),
                ItemRef::Rule(CssRule::Import(imp)) => Some(imp.media.text.clone()),
                _ => None,
            })
            .flatten(),
    };
    media_items(text.as_deref().unwrap_or("")).join(", ")
}

/// Las consultas de una lista, separadas por las comas que no van entre parentesis.
fn media_items(text: &str) -> Vec<String> {
    let (mut out, mut depth, mut current) = (Vec::new(), 0i32, String::new());
    for c in text.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    out.push(current);
    out.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

fn set_media(cx: &Cx, of: &MediaOf, text: &str) {
    let media = MediaList::parse_str(text);
    match of {
        MediaOf::Sheet(s) => {
            s.write(cx, |s| s.media = media);
        }
        MediaOf::Rule(r) => {
            r.write(cx, |i| match i {
                ItemMut::Rule(CssRule::Media { media: m, .. }) => *m = media,
                ItemMut::Rule(CssRule::Import(imp)) => imp.media = media,
                _ => {}
            });
        }
    }
}

fn media_of(cx: &Cx, d: u64) -> Option<Rc<MediaOf>> {
    cx.s.borrow().objs.get(d)?.area::<Rc<MediaOf>>().cloned()
}

fn this_media(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<Rc<MediaOf>> {
    match cx.obj_data(rt, call.this).and_then(|d| media_of(cx, d)) {
        Some(m) => Ok(m),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

/// La `MediaList` de `owner`, siempre la misma.
fn media_object(cx: &Cx, rt: &mut Runtime, owner: Value, of: MediaOf) -> HostResult {
    let v = cx.slot_get(rt, owner, "media")?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("MediaList");
    let v = cx.new_obj(rt, c, ObjData::area_new(Rc::new(of)))?;
    cx.slot_set(rt, owner, "media", v)?;
    Ok(v)
}

// ---- clases ----

fn string_or_null(rt: &mut Runtime, v: Option<String>) -> HostResult {
    match v {
        Some(s) => sv(rt, &s),
        None => Ok(Value::NULL),
    }
}

fn layer_text(name: &[Box<str>]) -> String {
    name.iter().map(|p| crate::style::escape_ident(p)).collect::<Vec<_>>().join(".")
}

fn rule_text(cx: &Cx, node: &Rc<RuleNode>) -> String {
    let t = node.read(cx, |i| match i {
        ItemRef::Rule(r) => r.css_text(),
        ItemRef::Frame(f) => f.css_text(),
    });
    t.unwrap_or_default()
}

/// `style` de las reglas con declaraciones (con `descriptors`, `@font-face`).
fn rule_style(cx: &Cx, rt: &mut Runtime, call: &CallInfo, descriptors: bool) -> HostResult {
    let node = this_rule(cx, rt, call)?;
    let data = if descriptors { StyleData::Descriptors(node) } else { StyleData::Rule(node) };
    style_object(cx, rt, data, call.this, Some("style"))
}

/// Accesor `style`: el objeto es siempre el mismo y asignarlo escribe su `cssText`.
fn style_accessor(c: Cls) -> Cls {
    c.accessor(
        "style",
        |cx, rt, call| rule_style(cx, rt, call, false),
        |cx, rt, call| {
            let style = rule_style(cx, rt, call, false)?;
            let text = arg_str(cx, rt, call, 0)?;
            set_property_value(cx, rt, style, "cssText", &text)
        },
    )
}

/// `objeto.nombre = texto`.
fn set_property_value(cx: &Cx, rt: &mut Runtime, o: Value, name: &str, text: &str) -> HostResult {
    let v = rt.string(text)?;
    rt.set_property(o, name, v).map_err(|e| cx.jerr(e))?;
    UNDEF
}

/// `cssRules`, `insertRule` y `deleteRule` de una hoja o de una regla de grupo.
fn grouping(c: Cls) -> Cls {
    c.getter("cssRules", |cx, rt, call| {
        owner_context(cx, rt, call.this)?;
        rule_list(cx, rt, call.this)
    })
    .method("insertRule", 1, |cx, rt, call| {
        owner_context(cx, rt, call.this)?;
        need(cx, rt, call, 1, "insertRule")?;
        let text = arg_str(cx, rt, call, 0)?;
        let index = if call.arg(1).is_undefined() { 0 } else { to_u32(cx, rt, call.arg(1))? as usize };
        insert_rule(cx, rt, call.this, &text, index)
    })
    .method("deleteRule", 1, |cx, rt, call| {
        owner_context(cx, rt, call.this)?;
        need(cx, rt, call, 1, "deleteRule")?;
        let index = to_u32(cx, rt, call.arg(0))? as usize;
        delete_rule(cx, rt, call.this, index)
    })
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    register_lists(cx, rt, reg);
    register_sheets(cx, rt, reg);
    register_rules(cx, rt, reg)
}

fn list_length(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<f64> {
    let a = cx.slot_get(rt, v, "a")?;
    if !a.is_object() {
        return Ok(0.0);
    }
    Ok(get(cx, rt, a, "length")?.as_number().unwrap_or(0.0))
}

fn list_item(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let i = to_u32(cx, rt, call.arg(0))?;
    let a = cx.slot_get(rt, call.this, "a")?;
    if !a.is_object() {
        return Ok(Value::NULL);
    }
    let x = rt.get_index(a, i).map_err(|e| cx.jerr(e))?;
    Ok(if x.is_undefined() { Value::NULL } else { x })
}

fn register_lists(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) {
    for name in ["StyleSheetList", "CSSRuleList"] {
        Cls::new(cx, name).own_indices().getter("length", |cx, rt, call| num(list_length(cx, rt, call.this)?)).method("item", 1, list_item).obj(rt, reg);
    }
    Cls::new(cx, "MediaList")
        .accessor(
            "mediaText",
            |cx, rt, call| {
                let m = this_media(cx, rt, call)?;
                let t = media_text(cx, &m);
                sv(rt, &t)
            },
            |cx, rt, call| {
                let m = this_media(cx, rt, call)?;
                let t = if call.arg(0).is_null() { String::new() } else { arg_str(cx, rt, call, 0)? };
                set_media(cx, &m, &t);
                UNDEF
            },
        )
        .getter("length", |cx, rt, call| {
            let m = this_media(cx, rt, call)?;
            num(media_items(&media_text(cx, &m)).len() as f64)
        })
        .method("item", 1, |cx, rt, call| {
            let m = this_media(cx, rt, call)?;
            let i = to_u32(cx, rt, call.arg(0))? as usize;
            let v = media_items(&media_text(cx, &m)).into_iter().nth(i);
            string_or_null(rt, v)
        })
        .method("appendMedium", 1, |cx, rt, call| {
            let m = this_media(cx, rt, call)?;
            need(cx, rt, call, 1, "appendMedium")?;
            let new = arg_str(cx, rt, call, 0)?;
            let mut all = media_items(&media_text(cx, &m));
            let new = media_items(&new);
            if let [one] = &new[..]
                && !all.contains(one)
            {
                all.push(one.clone());
                set_media(cx, &m, &all.join(", "));
            }
            UNDEF
        })
        .method("deleteMedium", 1, |cx, rt, call| {
            let m = this_media(cx, rt, call)?;
            need(cx, rt, call, 1, "deleteMedium")?;
            let gone = arg_str(cx, rt, call, 0)?.trim().to_string();
            let mut all = media_items(&media_text(cx, &m));
            let before = all.len();
            all.retain(|x| *x != gone);
            if all.len() == before {
                return Err(dom_err(cx, rt, "NotFoundError", &format!("Failed to delete '{gone}'.")));
            }
            set_media(cx, &m, &all.join(", "));
            UNDEF
        })
        .method("toString", 0, |cx, rt, call| {
            let m = this_media(cx, rt, call)?;
            let t = media_text(cx, &m);
            sv(rt, &t)
        })
        .indexed(
            |cx, rt, d, i| {
                let Some(m) = media_of(cx, d) else { return Ok(None) };
                Ok(media_items(&media_text(cx, &m)).get(i as usize).map(|v| rt.string(v)).transpose()?)
            },
            |cx, _, d| media_of(cx, d).map_or(0, |m| media_items(&media_text(cx, &m)).len() as u32),
        )
        .obj(rt, reg);
}

fn register_sheets(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) {
    let ss = Cls::new(cx, "StyleSheet")
        .getter("type", |_, rt, _| sv(rt, "text/css"))
        .getter("href", |cx, rt, call| {
            let v = sheet_field(cx, rt, call.this, |s| s.href.clone());
            string_or_null(rt, v)
        })
        .getter("title", |cx, rt, call| {
            let v = sheet_field(cx, rt, call.this, |s| s.title.clone());
            string_or_null(rt, v)
        })
        .getter("ownerNode", |cx, rt, call| {
            let v = cx.slot_get(rt, call.this, "owner")?;
            Ok(if v.is_undefined() { Value::NULL } else { v })
        })
        .getter("parentStyleSheet", |cx, rt, call| {
            let v = cx.slot_get(rt, call.this, "parentSheet")?;
            Ok(if v.is_undefined() { Value::NULL } else { v })
        })
        .accessor(
            "media",
            |cx, rt, call| {
                let rec = this_sheet(cx, rt, call)?;
                media_object(cx, rt, call.this, MediaOf::Sheet(rec))
            },
            |cx, rt, call| {
                let rec = this_sheet(cx, rt, call)?;
                let t = arg_str(cx, rt, call, 0)?;
                set_media(cx, &MediaOf::Sheet(rec), &t);
                UNDEF
            },
        )
        .accessor(
            "disabled",
            |cx, rt, call| {
                let rec = this_sheet(cx, rt, call)?;
                boolean(rec.read(cx, |s| s.disabled).unwrap_or(false))
            },
            |cx, rt, call| {
                let rec = this_sheet(cx, rt, call)?;
                let v = to_bool(rt, call.arg(0));
                rec.write(cx, |s| s.disabled = v);
                UNDEF
            },
        )
        .plain(rt, reg);
    let sheet = Cls::new(cx, "CSSStyleSheet")
        .parent(ss)
        .ctor(crate::constructed::sheet_ctor)
        .method("replaceSync", 1, |cx, rt, call| crate::constructed::sheet_replace(cx, rt, call, false))
        .method("replace", 1, |cx, rt, call| crate::constructed::sheet_replace(cx, rt, call, true))
        .getter("rules", |cx, rt, call| {
            this_sheet(cx, rt, call)?;
            rule_list(cx, rt, call.this)
        })
        .getter("ownerRule", |cx, rt, call| {
            let v = cx.slot_get(rt, call.this, "ownerRule")?;
            Ok(if v.is_undefined() { Value::NULL } else { v })
        })
        .method("addRule", 0, |cx, rt, call| {
            this_sheet(cx, rt, call)?;
            let part = |cx: &Cx, rt: &mut Runtime, i: usize| if call.arg(i).is_undefined() { Ok("undefined".to_string()) } else { arg_str(cx, rt, call, i) };
            let (selector, style) = (part(cx, rt, 0)?, part(cx, rt, 1)?);
            let index = if call.arg(2).is_undefined() {
                let list = rule_list(cx, rt, call.this)?;
                list_length(cx, rt, list)? as usize
            } else {
                to_u32(cx, rt, call.arg(2))? as usize
            };
            let block = if style.is_empty() { String::from("{ }") } else { format!("{{ {style} }}") };
            insert_rule(cx, rt, call.this, &format!("{selector} {block}"), index)?;
            num(-1.0)
        })
        .method("removeRule", 0, |cx, rt, call| {
            this_sheet(cx, rt, call)?;
            let index = if call.arg(0).is_undefined() { 0 } else { to_u32(cx, rt, call.arg(0))? as usize };
            delete_rule(cx, rt, call.this, index)
        });
    grouping(sheet).obj(rt, reg);
}

fn register_rules(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let rule = Cls::new(cx, "CSSRule")
        .getter("type", |cx, rt, call| {
            let node = this_rule(cx, rt, call)?;
            num(f64::from(node.read(cx, |i| class_of(i).1).unwrap_or(0)))
        })
        .accessor(
            "cssText",
            |cx, rt, call| {
                let node = this_rule(cx, rt, call)?;
                let t = rule_text(cx, &node);
                sv(rt, &t)
            },
            // Asignarlo no hace nada (CSSOM).
            |cx, rt, call| {
                this_rule(cx, rt, call)?;
                UNDEF
            },
        )
        .getter("parentStyleSheet", |cx, rt, call| {
            let node = this_rule(cx, rt, call)?;
            if node.attached() { cx.slot_get(rt, call.this, "sheet") } else { Ok(Value::NULL) }
        })
        .getter("parentRule", |cx, rt, call| {
            let node = this_rule(cx, rt, call)?;
            if node.parent().is_some() { cx.slot_get(rt, call.this, "parent") } else { Ok(Value::NULL) }
        })
        .obj(rt, reg);
    crate::classes::constants(
        rt,
        rule,
        &[
            ("STYLE_RULE", 1),
            ("CHARSET_RULE", 2),
            ("IMPORT_RULE", 3),
            ("MEDIA_RULE", 4),
            ("FONT_FACE_RULE", 5),
            ("PAGE_RULE", 6),
            ("MARGIN_RULE", 9),
            ("NAMESPACE_RULE", 10),
            ("KEYFRAMES_RULE", 7),
            ("KEYFRAME_RULE", 8),
            ("COUNTER_STYLE_RULE", 11),
            ("FONT_FEATURE_VALUES_RULE", 14),
            ("SUPPORTS_RULE", 12),
        ],
    )?;
    let style = Cls::new(cx, "CSSStyleRule").parent(rule).accessor(
        "selectorText",
        |cx, rt, call| {
            let t = of_rule(cx, rt, call, String::new(), |r| match r {
                CssRule::Style(s) => Some(s.selectors.to_css()),
                _ => None,
            })?;
            sv(rt, &t)
        },
        |cx, rt, call| {
            let node = this_rule(cx, rt, call)?;
            let v = arg_str(cx, rt, call, 0)?;
            // Anidada, el selector nuevo tambien es relativo a la regla que la contiene.
            let outer = node.parent().map(|p| p.context_inside(cx));
            node.write(cx, |i| {
                if let ItemMut::Rule(CssRule::Style(s)) = i {
                    s.set_selector_text_in(&v, outer.as_ref().map_or(RuleContext::Sheet, Inside::context));
                }
            });
            UNDEF
        },
    );
    grouping(style_accessor(style)).obj(rt, reg);
    let nested = Cls::new(cx, "CSSNestedDeclarations").parent(rule);
    style_accessor(nested).obj(rt, reg);
    let group = grouping(Cls::new(cx, "CSSGroupingRule").parent(rule)).obj(rt, reg);
    let condition = Cls::new(cx, "CSSConditionRule")
        .parent(group)
        .getter("conditionText", |cx, rt, call| {
            let t = of_rule(cx, rt, call, String::new(), |r| match r {
                CssRule::Media { media, .. } => Some(media_items(&media.text).join(", ")),
                CssRule::Supports { condition, .. } => Some(condition.trim().to_string()),
                CssRule::Container { condition, .. } => Some(condition.text.trim().to_string()),
                _ => None,
            })?;
            sv(rt, &t)
        })
        .obj(rt, reg);
    Cls::new(cx, "CSSMediaRule")
        .parent(condition)
        .accessor(
            "media",
            |cx, rt, call| {
                let node = this_rule(cx, rt, call)?;
                media_object(cx, rt, call.this, MediaOf::Rule(node))
            },
            |cx, rt, call| {
                let node = this_rule(cx, rt, call)?;
                let t = arg_str(cx, rt, call, 0)?;
                set_media(cx, &MediaOf::Rule(node), &t);
                UNDEF
            },
        )
        .obj(rt, reg);
    Cls::new(cx, "CSSSupportsRule").parent(condition).obj(rt, reg);
    Cls::new(cx, "CSSContainerRule")
        .parent(condition)
        .getter("containerName", |cx, rt, call| {
            let t = of_rule(cx, rt, call, String::new(), |r| match r {
                CssRule::Container { condition, .. } => Some(condition.name.as_deref().map(crate::style::escape_ident).unwrap_or_default()),
                _ => None,
            })?;
            sv(rt, &t)
        })
        .getter("containerQuery", |cx, rt, call| {
            let t = of_rule(cx, rt, call, String::new(), |r| match r {
                CssRule::Container { condition, .. } => Some(condition.query_text().to_string()),
                _ => None,
            })?;
            sv(rt, &t)
        })
        .obj(rt, reg);
    Cls::new(cx, "CSSScopeRule")
        .parent(group)
        .getter("start", |cx, rt, call| scope_limit(cx, rt, call, false))
        .getter("end", |cx, rt, call| scope_limit(cx, rt, call, true))
        .obj(rt, reg);
    Cls::new(cx, "CSSStartingStyleRule").parent(group).obj(rt, reg);
    Cls::new(cx, "CSSLayerBlockRule")
        .parent(group)
        .getter("name", |cx, rt, call| {
            let t = of_rule(cx, rt, call, String::new(), |r| match r {
                CssRule::Layer { name, .. } => Some(name.as_ref().map(|n| layer_text(n)).unwrap_or_default()),
                _ => None,
            })?;
            sv(rt, &t)
        })
        .obj(rt, reg);
    register_statements(cx, rt, reg, rule);
    register_descriptors(cx, rt, reg, rule);
    Ok(())
}

/// `start` y `end` de `CSSScopeRule`: su lista de selectores, o `null` si no la lleva.
fn scope_limit(cx: &Cx, rt: &mut Runtime, call: &CallInfo, end: bool) -> HostResult {
    let text = of_rule(cx, rt, call, None, |r| match r {
        CssRule::Scope(s) => Some(if end { &s.end } else { &s.start }.as_ref().map(rsm_css::SelectorList::to_css)),
        _ => None,
    })?;
    match text {
        Some(t) => sv(rt, &t),
        None => Ok(Value::NULL),
    }
}

/// `@layer a, b;`, `@import` y `@namespace`.
fn register_statements(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg, rule: rsm_js::ClassId) {
    Cls::new(cx, "CSSLayerStatementRule")
        .parent(rule)
        .getter("nameList", |cx, rt, call| {
            let v = cx.slot_get(rt, call.this, "nameList")?;
            if v.is_object() {
                return Ok(v);
            }
            let names = of_rule(cx, rt, call, Vec::new(), |r| match r {
                CssRule::LayerStatement(names) => Some(names.iter().map(|n| layer_text(n)).collect()),
                _ => None,
            })?;
            let mut values = Vec::with_capacity(names.len());
            for n in &names {
                values.push(rt.string(n)?);
            }
            let a = array(rt, &values)?;
            // El de antes de la pagina: el de la ventana puede ser suyo y veria la lista.
            let freeze = cx.misc(rt, "freeze");
            crate::bind::call(cx, rt, freeze, Value::UNDEFINED, &[a])?;
            cx.slot_set(rt, call.this, "nameList", a)?;
            Ok(a)
        })
        .obj(rt, reg);
    Cls::new(cx, "CSSImportRule")
        .parent(rule)
        .getter("href", |cx, rt, call| {
            let t = of_rule(cx, rt, call, String::new(), |r| match r {
                CssRule::Import(imp) => Some(imp.url.url.to_string()),
                _ => None,
            })?;
            sv(rt, &t)
        })
        .accessor(
            "media",
            |cx, rt, call| {
                let node = this_rule(cx, rt, call)?;
                media_object(cx, rt, call.this, MediaOf::Rule(node))
            },
            |cx, rt, call| {
                let node = this_rule(cx, rt, call)?;
                let t = arg_str(cx, rt, call, 0)?;
                set_media(cx, &MediaOf::Rule(node), &t);
                UNDEF
            },
        )
        .getter("layerName", |cx, rt, call| {
            let v = of_rule(cx, rt, call, None, |r| match r {
                CssRule::Import(imp) => imp.layer.as_ref().map(|l| Some(l.as_ref().map(|n| layer_text(n)).unwrap_or_default())),
                _ => None,
            })?;
            string_or_null(rt, v)
        })
        .getter("supportsText", |cx, rt, call| {
            let v = of_rule(cx, rt, call, None, |r| match r {
                CssRule::Import(imp) => imp.supports_text.as_ref().map(|t| Some(t.to_string())),
                _ => None,
            })?;
            string_or_null(rt, v)
        })
        .getter("styleSheet", |cx, rt, call| {
            this_rule(cx, rt, call)?;
            imported_sheet(cx, rt, call.this)
        })
        .obj(rt, reg);
    Cls::new(cx, "CSSNamespaceRule")
        .parent(rule)
        .getter("namespaceURI", |cx, rt, call| {
            let t = of_rule(cx, rt, call, String::new(), |r| match r {
                CssRule::Namespace { url, .. } => Some(url.to_string()),
                _ => None,
            })?;
            sv(rt, &t)
        })
        .getter("prefix", |cx, rt, call| {
            let t = of_rule(cx, rt, call, String::new(), |r| match r {
                CssRule::Namespace { prefix, .. } => Some(prefix.to_string()),
                _ => None,
            })?;
            sv(rt, &t)
        })
        .obj(rt, reg);
}

/// `@font-face`, `@property`, `@keyframes` y sus fotogramas.
fn register_descriptors(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg, rule: rsm_js::ClassId) {
    let face = Cls::new(cx, "CSSFontFaceRule").parent(rule);
    // Como en Chrome, sin `PutForwards`: se lee y no se asigna.
    face.getter("style", |cx, rt, call| rule_style(cx, rt, call, true)).obj(rt, reg);
    Cls::new(cx, "CSSPropertyRule")
        .parent(rule)
        .getter("name", |cx, rt, call| {
            let t = of_rule(cx, rt, call, String::new(), |r| match r {
                CssRule::Property(p) => Some(p.registration.name.to_string()),
                _ => None,
            })?;
            sv(rt, &t)
        })
        .getter("syntax", |cx, rt, call| {
            let t = of_rule(cx, rt, call, String::new(), |r| match r {
                CssRule::Property(p) => Some(p.syntax.to_string()),
                _ => None,
            })?;
            sv(rt, &t)
        })
        .getter("inherits", |cx, rt, call| {
            let v = of_rule(cx, rt, call, false, |r| match r {
                CssRule::Property(p) => Some(p.registration.inherits),
                _ => None,
            })?;
            boolean(v)
        })
        .getter("initialValue", |cx, rt, call| {
            let t = of_rule(cx, rt, call, None, |r| match r {
                CssRule::Property(p) => Some(p.registration.initial.clone()),
                _ => None,
            })?;
            match t {
                Some(v) => sv(rt, &v),
                None => Ok(Value::NULL),
            }
        })
        .obj(rt, reg);
    Cls::new(cx, "CSSKeyframesRule")
        .parent(rule)
        .own_indices()
        .accessor(
            "name",
            |cx, rt, call| {
                let t = of_rule(cx, rt, call, String::new(), |r| match r {
                    CssRule::Keyframes(k) => Some(k.name.to_string()),
                    _ => None,
                })?;
                sv(rt, &t)
            },
            |cx, rt, call| {
                let node = this_rule(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                node.write(cx, |i| {
                    if let ItemMut::Rule(CssRule::Keyframes(k)) = i {
                        Rc::make_mut(k).name = v.as_str().into();
                    }
                });
                UNDEF
            },
        )
        .getter("cssRules", |cx, rt, call| {
            this_rule(cx, rt, call)?;
            rule_list(cx, rt, call.this)
        })
        .getter("length", |cx, rt, call| {
            let node = this_rule(cx, rt, call)?;
            num(children(cx, &node).len() as f64)
        })
        .method("appendRule", 1, |cx, rt, call| {
            this_rule(cx, rt, call)?;
            need(cx, rt, call, 1, "appendRule")?;
            let text = arg_str(cx, rt, call, 0)?;
            append_frame(cx, rt, call.this, &text)
        })
        .method("deleteRule", 1, |cx, rt, call| {
            let node = this_rule(cx, rt, call)?;
            need(cx, rt, call, 1, "deleteRule")?;
            let key = arg_str(cx, rt, call, 0)?;
            match find_frame(cx, &node, &key) {
                Some(i) => delete_rule(cx, rt, call.this, i),
                None => UNDEF,
            }
        })
        .method("findRule", 1, |cx, rt, call| {
            let node = this_rule(cx, rt, call)?;
            need(cx, rt, call, 1, "findRule")?;
            let key = arg_str(cx, rt, call, 0)?;
            let Some(i) = find_frame(cx, &node, &key) else { return Ok(Value::NULL) };
            let list = rule_list(cx, rt, call.this)?;
            let a = cx.slot_get(rt, list, "a")?;
            rt.get_index(a, i as u32).map_err(|e| cx.jerr(e))
        })
        .obj(rt, reg);
    let frame = Cls::new(cx, "CSSKeyframeRule").parent(rule).accessor(
        "keyText",
        |cx, rt, call| {
            let node = this_rule(cx, rt, call)?;
            let t = node.read(cx, |i| match i {
                ItemRef::Frame(f) => f.key_text(),
                ItemRef::Rule(_) => String::new(),
            });
            sv(rt, &t.unwrap_or_default())
        },
        |cx, rt, call| {
            let node = this_rule(cx, rt, call)?;
            let v = arg_str(cx, rt, call, 0)?;
            let Some(offsets) = rsm_css::parse_keyframe_selector(&v) else {
                return Err(dom_err(cx, rt, "SyntaxError", &format!("The key '{v}' is invalid and cannot be parsed")));
            };
            node.write(cx, |i| {
                if let ItemMut::Frame(f) = i {
                    f.offsets = offsets;
                }
            });
            UNDEF
        },
    );
    style_accessor(frame).obj(rt, reg);
}
