//! Lo que se dejo en los controles sin enviar, para devolverlo al volver atras o al restaurar la
//! sesion, como el `FormController` de Chrome: cada control se guarda con la firma de su
//! formulario (la direccion a la que envia, sin consulta, y los nombres de sus dos primeros
//! controles), su nombre, su tipo y cual es de los que comparten los tres.
//!
//! No se guarda nunca: contrasenas (ni un campo que alguna vez lo fue), campos ocultos y de
//! archivo, botones, `autocomplete=off` en el control o en su formulario, los datos de pago
//! (`cc-*`), `one-time-code`, `current-password`, `new-password`, ni lo que el usuario no puede
//! escribir (desactivado o de solo lectura). `contenteditable` tampoco: Chrome no lo guarda.

use crate::forms::{self, Forms, Kind};
use rsm_dom::{Document, NodeId};
use rsm_url::Url;
use std::collections::HashMap;

/// Longitud en bytes de un valor; uno mayor no se guarda (recortarlo lo cambiaria).
pub const MAX_VALUE: usize = 64 * 1024;
/// Suma de lo guardado de un documento; lo que no cabe se deja fuera.
pub const MAX_TOTAL: usize = 256 * 1024;
/// Controles guardados de un documento.
pub const MAX_CONTROLS: usize = 512;
/// Controles con el valor por omision o no que se recorren como mucho.
const MAX_SCANNED: usize = 10_000;
/// Nombres de controles que entran en la firma de un formulario (`kNamedControlsToBeRecorded`).
const NAMED_IN_SIGNATURE: usize = 2;
/// Anfitriones que entran en la identidad de un control dentro de arboles en sombra.
const MAX_DEPTH: usize = 8;

/// El estado de un control.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedControl {
    /// Firma de su formulario; la de los que no tienen es `No owner`.
    pub form: String,
    pub name: String,
    pub kind: String,
    /// Cual es entre los de la misma firma, nombre y tipo, en orden de documento.
    pub nth: u32,
    /// Texto, `on`/`off`, o por cada opcion elegida su valor y su posicion.
    pub values: Vec<String>,
    /// Su `name` o su `id` dicen que es un codigo de tarjeta o un IBAN: a disco no va.
    pub card_code: bool,
}

impl SavedControl {
    fn size(&self) -> usize {
        self.form.len() + self.name.len() + self.kind.len() + self.values.iter().map(String::len).sum::<usize>()
    }
}

/// Lo que hay que hacerle a un control para devolverle lo guardado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Restore {
    Value(String),
    Checked(bool),
    /// Posiciones en `forms::choices`.
    Selected(Vec<usize>),
}

/// Un control de la pagina con la identidad con la que se guarda.
struct Slot {
    node: NodeId,
    kind: Kind,
    form: String,
    name: String,
    ty: String,
    nth: u32,
}

fn type_name(doc: &Document, n: NodeId, kind: Kind) -> String {
    match kind {
        Kind::Area => "textarea".into(),
        Kind::Select if doc.attr(n, "multiple").is_some() => "select-multiple".into(),
        Kind::Select => "select-one".into(),
        _ => {
            let ty = doc.attr(n, "type").unwrap_or("").trim().to_ascii_lowercase();
            match ty.as_str() {
                "checkbox" | "radio" | "range" | "color" | "email" | "tel" | "url" | "search" | "number" | "date" | "time" | "month" | "week"
                | "datetime-local" => ty,
                _ => "text".into(),
            }
        }
    }
}

/// La direccion a la que envia un formulario, sin consulta ni fragmento, y los nombres de sus
/// primeros controles.
fn signature(doc: &Document, base: &Url, form: NodeId, names: &[String]) -> String {
    let action = doc.attr(form, "action").map(str::trim).filter(|a| !a.is_empty());
    let mut url = action.and_then(|a| base.join(a).ok()).unwrap_or_else(|| base.clone()).to_string();
    url.truncate(url.find(['?', '#']).unwrap_or(url.len()));
    let mut out = url + " [";
    for n in names {
        out.push_str(n);
        out.push(' ');
    }
    out + "]"
}

/// Los anfitriones de los arboles en sombra que contienen a `n`, del mas cercano al de fuera.
fn hosts(doc: &Document, n: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    let up = |n: NodeId| doc.containing_shadow_root(n).and_then(|r| doc.shadow_host(r));
    std::iter::successors(up(n), move |&h| up(h))
}

/// Lo que delante de la firma dice en que arbol en sombra esta: `<x-a><x-b> `; nada fuera de ellos.
fn shadow_path(doc: &Document, n: NodeId) -> String {
    let mut names: Vec<String> = hosts(doc, n).take(MAX_DEPTH).filter_map(|h| doc.element(h).map(|e| format!("<{}>", e.name.as_str()))).collect();
    if names.is_empty() {
        return String::new();
    }
    names.reverse();
    names.concat() + " "
}

fn slots(doc: &Document, forms: &Forms, base: &Url) -> Vec<Slot> {
    // Tambien lo de los arboles en sombra, en el orden del documento con ellos (como Chrome).
    let controls: Vec<(NodeId, Kind, Option<NodeId>)> = doc
        .shadow_including_inclusive_descendants(doc.root())
        .filter_map(|n| Some((n, forms.kind(n)?)))
        .filter(|(_, k)| !k.is_button())
        .take(MAX_SCANNED)
        .map(|(n, k)| (n, k, forms::owner(doc, n)))
        .collect();
    let mut names: HashMap<NodeId, Vec<String>> = HashMap::new();
    for (n, _, form) in &controls {
        let (Some(form), Some(name)) = (form, doc.attr(*n, "name").filter(|v| !v.is_empty())) else { continue };
        let list = names.entry(*form).or_default();
        if list.len() < NAMED_IN_SIGNATURE {
            list.push(name.to_string());
        }
    }
    // Formularios iguales se distinguen por su orden.
    let mut keys: HashMap<NodeId, String> = HashMap::new();
    let mut same: HashMap<String, u32> = HashMap::new();
    for form in doc.shadow_including_inclusive_descendants(doc.root()).filter(|&n| doc.element(n).is_some_and(|e| e.is_html("form"))) {
        let sig = shadow_path(doc, form) + &signature(doc, base, form, names.get(&form).map_or(&[][..], Vec::as_slice));
        let index = same.entry(sig.clone()).or_default();
        keys.insert(form, format!("{sig} #{index}"));
        *index += 1;
    }
    let mut count: HashMap<(String, String, String), u32> = HashMap::new();
    controls
        .into_iter()
        .map(|(node, kind, owner)| {
            let form = owner.and_then(|f| keys.get(&f).cloned()).unwrap_or_else(|| shadow_path(doc, node) + "No owner");
            let name = doc.attr(node, "name").unwrap_or("").to_string();
            let ty = type_name(doc, node, kind);
            let next = count.entry((form.clone(), name.clone(), ty.clone())).or_default();
            let nth = *next;
            *next += 1;
            Slot { node, kind, form, name, ty, nth }
        })
        .collect()
}

/// Si el control es de los que no se guardan ni se rellenan.
fn excluded(doc: &Document, forms: &Forms, n: NodeId, kind: Kind) -> bool {
    let secret = |t: &str| {
        t.eq_ignore_ascii_case("off")
            || t.eq_ignore_ascii_case("one-time-code")
            || t.eq_ignore_ascii_case("current-password")
            || t.eq_ignore_ascii_case("new-password")
            || t.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("cc-"))
    };
    // Lo que diga el anfitrion de un arbol en sombra, o el formulario que lo contiene, vale para lo
    // de dentro.
    let kept_out = |x: NodeId| {
        doc.attr(x, "autocomplete").is_some_and(|a| a.split_ascii_whitespace().any(secret))
            || forms::owner(doc, x).is_some_and(|f| doc.attr(f, "autocomplete").is_some_and(|a| a.trim().eq_ignore_ascii_case("off")))
    };
    matches!(kind, Kind::Password | Kind::Hidden | Kind::File)
        || forms.was_password(n)
        || std::iter::once(n).chain(hosts(doc, n)).any(kept_out)
        || forms::disabled(doc, n)
        || doc.attr(n, "readonly").is_some() && matches!(kind, Kind::Text | Kind::Area)
}

/// Si alguna palabra del nombre (`cardCvc`, `cc_cvv2`, `IBAN`) es la de un codigo de tarjeta o
/// de una cuenta.
fn names_card_code(name: &str) -> bool {
    let mut words = String::new();
    let mut lower = false;
    for c in name.chars() {
        if !c.is_ascii_alphabetic() || lower && c.is_ascii_uppercase() {
            words.push(' ');
        }
        if c.is_ascii_alphabetic() {
            words.push(c.to_ascii_lowercase());
        }
        lower = c.is_ascii_lowercase();
    }
    words.split_whitespace().any(|w| w == "csc" || w == "iban" || w.contains("cvc") || w.contains("cvv"))
}

/// Las opciones marcadas tal como vienen en la pagina.
fn default_selection(doc: &Document, n: NodeId, list: &[forms::Choice]) -> Vec<usize> {
    let marked: Vec<usize> = (0..list.len()).filter(|&i| !list[i].header && doc.attr(list[i].node, "selected").is_some()).collect();
    if doc.attr(n, "multiple").is_some() {
        return marked;
    }
    match marked.last() {
        Some(l) => vec![*l],
        None if forms::rows(doc, n) > 1 => Vec::new(),
        None => (0..list.len()).find(|&i| !list[i].header && !list[i].disabled).into_iter().collect(),
    }
}

/// El estado del control, si no es el que trae la pagina.
fn state(doc: &Document, forms: &Forms, n: NodeId, kind: Kind) -> Option<Vec<String>> {
    match kind {
        Kind::Check | Kind::Radio => {
            let on = forms.checked(doc, n);
            (on != doc.attr(n, "checked").is_some()).then(|| vec![if on { "on" } else { "off" }.to_string()])
        }
        Kind::Select => {
            let list = forms::choices(doc, n);
            let picked = forms.selected(doc, n, &list);
            (picked != default_selection(doc, n, &list)).then(|| picked.iter().flat_map(|&i| [forms::option_value(doc, list[i].node), i.to_string()]).collect())
        }
        _ => {
            let now = forms.value(doc, n);
            (now != forms::default_value(doc, n, kind)).then(|| vec![now])
        }
    }
}

/// Lo que merece guardarse de los controles de la pagina. `base`: la direccion base del
/// documento, contra la que se resuelve `action`.
pub fn save(doc: &Document, forms: &Forms, base: &Url) -> Vec<SavedControl> {
    let mut out: Vec<SavedControl> = Vec::new();
    let mut total = 0;
    for s in slots(doc, forms, base) {
        if out.len() == MAX_CONTROLS {
            break;
        }
        if excluded(doc, forms, s.node, s.kind) {
            continue;
        }
        let Some(values) = state(doc, forms, s.node, s.kind) else { continue };
        let named_so = |x: NodeId| ["name", "id"].iter().any(|a| doc.attr(x, a).is_some_and(names_card_code));
        let card_code = std::iter::once(s.node).chain(hosts(doc, s.node)).any(named_so);
        let saved = SavedControl { form: s.form, name: s.name, kind: s.ty, nth: s.nth, values, card_code };
        if saved.values.iter().any(|v| v.len() > MAX_VALUE) || total + saved.size() > MAX_TOTAL {
            continue;
        }
        total += saved.size();
        out.push(saved);
    }
    out
}

/// Que controles de la pagina reciben que de lo guardado, y que entradas quedan sin control (aun
/// no esta en la pagina). Un control que ya no tiene lo que traia la pagina (se escribio en el, o
/// lo puso un script) no se toca, como en Chrome.
pub fn matches(doc: &Document, forms: &Forms, base: &Url, saved: Vec<SavedControl>) -> (Vec<(NodeId, Restore)>, Vec<SavedControl>) {
    let mut wanted: HashMap<(String, String, String, u32), SavedControl> =
        saved.into_iter().map(|c| ((c.form.clone(), c.name.clone(), c.kind.clone(), c.nth), c)).collect();
    let mut out = Vec::new();
    for s in slots(doc, forms, base) {
        let Some(c) = wanted.remove(&(s.form, s.name, s.ty, s.nth)) else { continue };
        if excluded(doc, forms, s.node, s.kind) || state(doc, forms, s.node, s.kind).is_some() {
            continue;
        }
        let restore = match s.kind {
            Kind::Check | Kind::Radio => Restore::Checked(c.values.first().is_some_and(|v| v == "on")),
            Kind::Select => {
                let list = forms::choices(doc, s.node);
                // Cada opcion va como su valor y, detras, su posicion.
                let at = |value: &str, index: &str| {
                    let fits = |i: usize| list.get(i).is_some_and(|c| !c.header && forms::option_value(doc, c.node) == value);
                    index.parse().ok().filter(|&i| fits(i)).or_else(|| (0..list.len()).find(|&i| fits(i)))
                };
                Restore::Selected(c.values.as_chunks::<2>().0.iter().filter_map(|[value, index]| at(value, index)).collect())
            }
            _ => Restore::Value(c.values.into_iter().next().unwrap_or_default()),
        };
        out.push((s.node, restore));
    }
    (out, wanted.into_values().collect())
}

#[cfg(test)]
mod tests;
