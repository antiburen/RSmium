//! Reflejo de ARIA (`ARIAMixin`) en `Element` y `ElementInternals`, como en Chrome. En un elemento
//! las cadenas son sus atributos `aria-*` y las referencias salen de los id del atributo o de los
//! elementos que puso el script; en `ElementInternals` son valores propios del objeto.
//!
//! Los elementos puestos por el script se guardan en el envoltorio del que los cita (`aria!` y el
//! atributo); el nucleo los olvida cuando el atributo cambia.

use rsm_dom::{Document, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::{Cls, call, list_from, to_str};
use rsm_webapi_core::custom::internals_el;
use rsm_webapi_core::cx::{Cx, Res, UNDEF};
use rsm_webapi_core::domcore::{get_attr, remove_attribute, set_attribute};
use rsm_webapi_core::element::this_element;
use std::collections::{HashMap, HashSet};

/// Propiedad y atributo de contenido, en el orden del prototipo de Chrome.
const STRINGS: [(&str, &str); 44] = [
    ("role", "role"),
    ("ariaAtomic", "aria-atomic"),
    ("ariaAutoComplete", "aria-autocomplete"),
    ("ariaBusy", "aria-busy"),
    ("ariaBrailleLabel", "aria-braillelabel"),
    ("ariaBrailleRoleDescription", "aria-brailleroledescription"),
    ("ariaChecked", "aria-checked"),
    ("ariaColCount", "aria-colcount"),
    ("ariaColIndex", "aria-colindex"),
    ("ariaColSpan", "aria-colspan"),
    ("ariaCurrent", "aria-current"),
    ("ariaDescription", "aria-description"),
    ("ariaDisabled", "aria-disabled"),
    ("ariaExpanded", "aria-expanded"),
    ("ariaHasPopup", "aria-haspopup"),
    ("ariaHidden", "aria-hidden"),
    ("ariaInvalid", "aria-invalid"),
    ("ariaKeyShortcuts", "aria-keyshortcuts"),
    ("ariaLabel", "aria-label"),
    ("ariaLevel", "aria-level"),
    ("ariaLive", "aria-live"),
    ("ariaModal", "aria-modal"),
    ("ariaMultiLine", "aria-multiline"),
    ("ariaMultiSelectable", "aria-multiselectable"),
    ("ariaOrientation", "aria-orientation"),
    ("ariaPlaceholder", "aria-placeholder"),
    ("ariaPosInSet", "aria-posinset"),
    ("ariaPressed", "aria-pressed"),
    ("ariaReadOnly", "aria-readonly"),
    ("ariaRelevant", "aria-relevant"),
    ("ariaRequired", "aria-required"),
    ("ariaRoleDescription", "aria-roledescription"),
    ("ariaRowCount", "aria-rowcount"),
    ("ariaRowIndex", "aria-rowindex"),
    ("ariaRowSpan", "aria-rowspan"),
    ("ariaSelected", "aria-selected"),
    ("ariaSetSize", "aria-setsize"),
    ("ariaSort", "aria-sort"),
    ("ariaValueMax", "aria-valuemax"),
    ("ariaValueMin", "aria-valuemin"),
    ("ariaValueNow", "aria-valuenow"),
    ("ariaValueText", "aria-valuetext"),
    ("ariaColIndexText", "aria-colindextext"),
    ("ariaRowIndexText", "aria-rowindextext"),
];

/// Referencia a uno o a varios elementos.
#[derive(Clone, Copy)]
struct Reference {
    prop: &'static str,
    attr: &'static str,
    one: bool,
}

const fn reference(prop: &'static str, attr: &'static str, one: bool) -> Reference {
    Reference { prop, attr, one }
}

const REFERENCES: [Reference; 8] = [
    reference("ariaActionsElements", "aria-actions", false),
    reference("ariaActiveDescendantElement", "aria-activedescendant", true),
    reference("ariaControlsElements", "aria-controls", false),
    reference("ariaDescribedByElements", "aria-describedby", false),
    reference("ariaDetailsElements", "aria-details", false),
    reference("ariaErrorMessageElements", "aria-errormessage", false),
    reference("ariaFlowToElements", "aria-flowto", false),
    reference("ariaLabelledByElements", "aria-labelledby", false),
];

/// Elementos que admite una lista.
const MAX_REFERENCES: usize = 100_000;

/// Los miembros de `ARIAMixin` en `Element`.
pub(crate) fn element_members(mut c: Cls) -> Cls {
    for (prop, attr) in STRINGS {
        c = c.accessor(
            prop,
            move |cx, rt, call| {
                let el = this_element(cx, rt, call)?;
                let v = get_attr(&cx.doc(), el, attr);
                match v {
                    Some(v) => rt.string(&v).map_err(|e| cx.jerr(e)),
                    None => Ok(Value::NULL),
                }
            },
            move |cx, rt, call| {
                let el = this_element(cx, rt, call)?;
                let v = call.arg(0);
                if v.is_nullish() {
                    remove_attribute(cx, rt, el, None, attr)?;
                } else {
                    let v = to_str(cx, rt, v)?;
                    set_attribute(cx, rt, el, None, None, attr, &v)?;
                }
                UNDEF
            },
        );
    }
    for r in REFERENCES {
        c = c.accessor(r.prop, move |cx, rt, call| element_get(cx, rt, call, r), move |cx, rt, call| element_set(cx, rt, call, r));
    }
    c
}

/// El elemento de `v`, sea de esta ventana o de otra del mismo runtime.
fn is_element(cx: &Cx, rt: &Runtime, v: Value) -> bool {
    let here = |cx: &Cx| cx.node_of(rt, v).is_some_and(|n| cx.doc().element(n).is_some());
    here(cx) || rsm_webapi_core::blank::owner_of(cx, rt, v).is_some_and(|(other, _)| here(&other))
}

fn failed(cx: &Cx, rt: &mut Runtime, prop: &str, interface: &str, why: &str) -> Value {
    cx.type_error(rt, &format!("Failed to set the '{prop}' property on '{interface}': {why}"))
}

/// Lo que se asigna a una referencia: el elemento, o los de la secuencia.
fn assigned(cx: &Cx, rt: &mut Runtime, v: Value, r: Reference, interface: &str) -> Res<Vec<Value>> {
    let items = if r.one {
        vec![v]
    } else {
        let iterable = v.is_object() && {
            let has = cx.misc(rt, "hasIterator");
            call(cx, rt, has, Value::UNDEFINED, &[v])? == Value::TRUE
        };
        if !iterable {
            return Err(failed(cx, rt, r.prop, interface, "The provided value cannot be converted to a sequence."));
        }
        list_from(cx, rt, v, MAX_REFERENCES)?
    };
    if items.iter().any(|&x| !is_element(cx, rt, x)) {
        return Err(failed(cx, rt, r.prop, interface, "Failed to convert value to 'Element'."));
    }
    Ok(items)
}

fn element_set(cx: &Cx, rt: &mut Runtime, c: &CallInfo, r: Reference) -> HostResult {
    let el = this_element(cx, rt, c)?;
    let v = c.arg(0);
    if v.is_nullish() {
        remove_attribute(cx, rt, el, None, r.attr)?;
        return UNDEF;
    }
    let mut items = assigned(cx, rt, v, r, "Element")?;
    // Como Chrome, cada elemento puesto por el script cuenta una vez.
    let mut seen = HashSet::new();
    items.retain(|&x| cx.node_of(rt, x).is_none_or(|n| seen.insert(n)));
    // Primero el atributo vacio (que olvida lo anterior) y despues los elementos.
    set_attribute(cx, rt, el, None, None, r.attr, "")?;
    let list = rt.array(&items).map_err(|e| cx.jerr(e))?;
    cx.slot_set(rt, c.this, &format!("aria!{}", r.attr), list)?;
    UNDEF
}

/// Las raices del arbol de `el` y de los que lo contienen a traves de sus sombras.
fn roots(d: &Document, el: NodeId) -> Vec<NodeId> {
    let mut out = vec![d.root_of(el)];
    while let Some(host) = out.last().and_then(|&root| d.shadow_host(root)) {
        out.push(d.root_of(host));
    }
    out
}

/// Los elementos que cita `el` por la referencia `r`; `None` si no cita ninguno (ni atributo).
fn referenced(cx: &Cx, rt: &mut Runtime, this: Value, el: NodeId, r: Reference) -> Res<Option<Vec<NodeId>>> {
    let explicit = cx.slot_get(rt, this, &format!("aria!{}", r.attr))?;
    if explicit.is_object() {
        // Solo los que estan en el arbol del elemento o en uno que lo contiene.
        let values = list_from(cx, rt, explicit, MAX_REFERENCES)?;
        let nodes: Vec<NodeId> = values.into_iter().filter_map(|v| cx.node_of(rt, v)).collect();
        let d = cx.doc();
        let scope = roots(&d, el);
        return Ok(Some(nodes.into_iter().filter(|&n| d.element(n).is_some() && scope.contains(&d.root_of(n))).collect()));
    }
    let d = cx.doc();
    let Some(value) = get_attr(&d, el, r.attr) else { return Ok(None) };
    let root = d.root_of(el);
    if r.one {
        return Ok(Some(d.element_by_id_in(root, &value).into_iter().collect()));
    }
    // Cada id se busca una vez aunque el atributo lo repita.
    let mut found: HashMap<&str, Option<NodeId>> = HashMap::new();
    let ids = value.split_ascii_whitespace().take(MAX_REFERENCES);
    Ok(Some(ids.filter_map(|id| *found.entry(id).or_insert_with(|| d.element_by_id_in(root, id))).collect()))
}

fn frozen(cx: &Cx, rt: &mut Runtime, items: &[Value]) -> HostResult {
    let a = rt.array(items).map_err(|e| cx.jerr(e))?;
    let freeze = cx.misc(rt, "freeze");
    call(cx, rt, freeze, Value::UNDEFINED, &[a])
}

fn element_get(cx: &Cx, rt: &mut Runtime, c: &CallInfo, r: Reference) -> HostResult {
    let el = this_element(cx, rt, c)?;
    let nodes = referenced(cx, rt, c.this, el, r)?;
    if r.one {
        return cx.wrap_opt(rt, nodes.and_then(|n| n.first().copied()));
    }
    let Some(nodes) = nodes else { return Ok(Value::NULL) };
    let items = nodes.into_iter().map(|n| cx.wrap(rt, n)).collect::<Res<Vec<_>>>()?;
    // Mientras cite lo mismo, el mismo array.
    let key = format!("aria?{}", r.attr);
    let last = cx.slot_get(rt, c.this, &key)?;
    if last.is_object() && list_from(cx, rt, last, MAX_REFERENCES)? == items {
        return Ok(last);
    }
    let a = frozen(cx, rt, &items)?;
    cx.slot_set(rt, c.this, &key, a)?;
    Ok(a)
}

/// Los miembros de `ARIAMixin` en `ElementInternals`: valores guardados en el propio objeto.
#[doc(hidden)] // interno de rsm-webapi
pub fn internals_members(mut c: Cls) -> Cls {
    for (prop, _) in STRINGS {
        c = c.accessor(
            prop,
            move |cx, rt, call| stored(cx, rt, call, prop),
            move |cx, rt, call| {
                internals_el(cx, rt, call)?;
                let v = call.arg(0);
                let v = if v.is_nullish() {
                    Value::NULL
                } else {
                    let s = to_str(cx, rt, v)?;
                    rt.string(&s).map_err(|e| cx.jerr(e))?
                };
                cx.slot_set(rt, call.this, prop, v)?;
                UNDEF
            },
        );
    }
    for r in REFERENCES {
        c = c.accessor(
            r.prop,
            move |cx, rt, call| stored(cx, rt, call, r.prop),
            move |cx, rt, call| {
                internals_el(cx, rt, call)?;
                let v = call.arg(0);
                let v = if v.is_nullish() {
                    Value::NULL
                } else {
                    let items = assigned(cx, rt, v, r, "ElementInternals")?;
                    if r.one { items[0] } else { frozen(cx, rt, &items)? }
                };
                cx.slot_set(rt, call.this, r.prop, v)?;
                UNDEF
            },
        );
    }
    c
}

fn stored(cx: &Cx, rt: &mut Runtime, c: &CallInfo, prop: &str) -> HostResult {
    internals_el(cx, rt, c)?;
    let v = cx.slot_get(rt, c.this, prop)?;
    Ok(if v.is_undefined() { Value::NULL } else { v })
}
